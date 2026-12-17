//! Teams 管道的資料：去重、回覆位址、未知寄件者。純資料層，不碰網路與 Tauri。
use crate::teams_source::{ConvRef, ThreadMsg};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

/// 去重紀錄保留多久（Teams 重送行為官方無明文，7 天足夠）。
pub const SEEN_KEEP_SECS: i64 = 7 * 24 * 3600;

/// 建立 Teams 的表（不存在才建；可重複執行，不動其他表）。
pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS teams_seen (activity_id TEXT PRIMARY KEY NOT NULL, seen_at INTEGER NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_teams_seen_at ON teams_seen(seen_at)",
        "CREATE TABLE IF NOT EXISTS teams_conv (item_id TEXT PRIMARY KEY NOT NULL, conv TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS teams_thread (message_id TEXT PRIMARY KEY NOT NULL, msgs TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS teams_unknown (bot TEXT NOT NULL DEFAULT 'default', address TEXT NOT NULL, name TEXT NOT NULL DEFAULT '', last_text TEXT NOT NULL DEFAULT '', last_at INTEGER NOT NULL, PRIMARY KEY (bot, address))",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    migrate_unknown_to_per_bot(pool).await
}

/// 舊表沒有 `bot` 欄（主鍵只有 address）：重建成 `(bot, address)` 主鍵，舊資料歸 `default`。已是新表就什麼都不做。
async fn migrate_unknown_to_per_bot(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let has_bot: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('teams_unknown') WHERE name = 'bot'").fetch_one(pool).await?;
    if has_bot > 0 {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    for q in [
        "CREATE TABLE teams_unknown_new (bot TEXT NOT NULL DEFAULT 'default', address TEXT NOT NULL, name TEXT NOT NULL DEFAULT '', last_text TEXT NOT NULL DEFAULT '', last_at INTEGER NOT NULL, PRIMARY KEY (bot, address))",
        "INSERT INTO teams_unknown_new (bot, address, name, last_text, last_at) SELECT 'default', address, name, last_text, last_at FROM teams_unknown",
        "DROP TABLE teams_unknown",
        "ALTER TABLE teams_unknown_new RENAME TO teams_unknown",
    ] {
        sqlx::query(q).execute(&mut *tx).await?;
    }
    tx.commit().await
}

/// 空字串（舊資料、尚未設定）視為 default。
fn bot_id(bot: &str) -> &str {
    let b = bot.trim();
    if b.is_empty() { crate::teams_bots::DEFAULT_BOT } else { b }
}

/// 記下這個 activity id；第一次看到回 `true`，重送回 `false`。
pub async fn mark_seen(pool: &SqlitePool, activity_id: &str, now: i64) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("INSERT OR IGNORE INTO teams_seen (activity_id, seen_at) VALUES (?, ?)").bind(activity_id).bind(now).execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

/// 刪掉 `now - keep_secs` 之前的去重紀錄，回傳刪除筆數。
pub async fn purge_seen(pool: &SqlitePool, now: i64, keep_secs: i64) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM teams_seen WHERE seen_at < ?").bind(now - keep_secs).execute(pool).await?.rows_affected())
}

/// 定時清理（宿主的定時作業呼叫）：過期的去重紀錄，以及項目已不存在的回覆位址。
pub async fn housekeeping(pool: &SqlitePool, now: i64) -> Result<(), sqlx::Error> {
    purge_seen(pool, now, SEEN_KEEP_SECS).await?;
    sqlx::query("DELETE FROM teams_conv WHERE item_id NOT IN (SELECT id FROM intake_items)").execute(pool).await?;
    // 討論串快照含其他人的發言：題目結束或刪除後就不留。
    sqlx::query("DELETE FROM teams_thread WHERE message_id NOT IN (SELECT message_id FROM intake_items WHERE status NOT IN ('done','rejected'))").execute(pool).await?;
    Ok(())
}

/// 項目刪除時一併刪掉它的回覆位址。
pub async fn delete_conv(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM teams_conv WHERE item_id = ?").bind(item_id).execute(pool).await?;
    Ok(())
}

/// 存這題收到當下的討論串快照；重送時保留第一次的。
pub async fn put_thread(pool: &SqlitePool, message_id: &str, msgs: &[ThreadMsg]) -> Result<(), sqlx::Error> {
    let json = serde_json::to_string(msgs).unwrap_or_default();
    sqlx::query("INSERT OR IGNORE INTO teams_thread (message_id, msgs) VALUES (?, ?)").bind(message_id).bind(json).execute(pool).await?;
    Ok(())
}

/// 讀快照；沒有或壞掉就是空的。
pub async fn get_thread(pool: &SqlitePool, message_id: &str) -> Result<Vec<ThreadMsg>, sqlx::Error> {
    let s: Option<String> = sqlx::query_scalar("SELECT msgs FROM teams_thread WHERE message_id = ?").bind(message_id).fetch_optional(pool).await?;
    Ok(s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

pub async fn put_conv(pool: &SqlitePool, item_id: &str, conv: &ConvRef) -> Result<(), sqlx::Error> {
    let json = serde_json::to_string(conv).unwrap_or_default();
    sqlx::query("INSERT INTO teams_conv (item_id, conv) VALUES (?, ?) ON CONFLICT(item_id) DO UPDATE SET conv = excluded.conv").bind(item_id).bind(json).execute(pool).await?;
    Ok(())
}

/// 讀回回覆位址；內容壞掉（無法解析）視為沒有。
pub async fn get_conv(pool: &SqlitePool, item_id: &str) -> Result<Option<ConvRef>, sqlx::Error> {
    let s: Option<String> = sqlx::query_scalar("SELECT conv FROM teams_conv WHERE item_id = ?").bind(item_id).fetch_optional(pool).await?;
    Ok(s.and_then(|s| serde_json::from_str(&s).ok()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct TeamsUnknown {
    /// 哪個 Bot 收到的（`teams_bots` 的 id）；舊版 server 的回應沒有這欄，視為 default。
    #[serde(default = "default_bot_id")]
    pub bot: String,
    pub address: String,
    pub name: String,
    pub last_text: String,
    pub last_at: i64,
}

fn default_bot_id() -> String {
    crate::teams_bots::DEFAULT_BOT.to_string()
}

/// 記下（或更新）一個還沒在白名單的寄件者。空白名稱不覆蓋已知名稱。
pub async fn note_unknown(pool: &SqlitePool, bot: &str, address: &str, name: &str, text: &str, now: i64) -> Result<(), sqlx::Error> {
    let text: String = text.chars().take(500).collect();
    sqlx::query(
        "INSERT INTO teams_unknown (bot, address, name, last_text, last_at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(bot, address) DO UPDATE SET
           name = CASE WHEN TRIM(excluded.name) = '' THEN teams_unknown.name ELSE excluded.name END,
           last_text = excluded.last_text,
           last_at = excluded.last_at",
    )
    .bind(bot_id(bot))
    .bind(address)
    .bind(name.trim())
    .bind(text)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// 最近出現的在前。
pub async fn list_unknown(pool: &SqlitePool) -> Result<Vec<TeamsUnknown>, sqlx::Error> {
    sqlx::query_as("SELECT bot, address, name, last_text, last_at FROM teams_unknown ORDER BY last_at DESC, address, bot").fetch_all(pool).await
}

/// 未知寄件者記下的顯示名稱（空白視為沒有）。
pub async fn unknown_name(pool: &SqlitePool, bot: &str, address: &str) -> Result<Option<String>, sqlx::Error> {
    let n: Option<String> = sqlx::query_scalar("SELECT name FROM teams_unknown WHERE bot = ? AND address = ?").bind(bot_id(bot)).bind(address).fetch_optional(pool).await?;
    Ok(n.filter(|n| !n.trim().is_empty()))
}

pub async fn forget_unknown(pool: &SqlitePool, bot: &str, address: &str) -> Result<bool, sqlx::Error> {
    // 忽略這個人，也把他被暫存的訊息一起清掉（表不存在的單元測試環境忽略錯誤）。
    let _ = crate::held::clear_for(pool, bot_id(bot), address).await;
    Ok(sqlx::query("DELETE FROM teams_unknown WHERE bot = ? AND address = ?").bind(bot_id(bot)).bind(address).execute(pool).await?.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        init(&p).await.unwrap();
        p
    }
    fn conv() -> ConvRef {
        ConvRef {
            service_url: "https://smba.trafficmanager.net/amer/".into(),
            conversation_id: "19:abc@thread.skype;messageid=1".into(),
            channel_id: Some("19:abc@thread.skype".into()),
            reply_chain_id: Some("1".into()),
            activity_id: "1".into(),
            tenant: "tid".into(),
            team_group_id: None,
        }
    }

    #[tokio::test]
    async fn an_activity_is_new_only_the_first_time() {
        let p = pool().await;
        assert!(mark_seen(&p, "a1", 100).await.unwrap());
        assert!(!mark_seen(&p, "a1", 105).await.unwrap(), "重送");
        assert!(mark_seen(&p, "a2", 105).await.unwrap());
    }

    #[tokio::test]
    async fn seen_records_older_than_the_window_are_purged() {
        let p = pool().await;
        mark_seen(&p, "old", 1_000).await.unwrap();
        mark_seen(&p, "new", 1_000 + SEEN_KEEP_SECS).await.unwrap();
        assert_eq!(purge_seen(&p, 1_000 + SEEN_KEEP_SECS + 1, SEEN_KEEP_SECS).await.unwrap(), 1);
        assert!(mark_seen(&p, "old", 1_000 + SEEN_KEEP_SECS + 2).await.unwrap(), "清掉後視為新的");
        assert!(!mark_seen(&p, "new", 1_000 + SEEN_KEEP_SECS + 2).await.unwrap(), "窗內的保留");
    }

    #[tokio::test]
    async fn a_conversation_reference_round_trips_and_is_replaced_per_item() {
        let p = pool().await;
        assert_eq!(get_conv(&p, "item-1").await.unwrap(), None);
        put_conv(&p, "item-1", &conv()).await.unwrap();
        assert_eq!(get_conv(&p, "item-1").await.unwrap(), Some(conv()));
        let other = ConvRef { reply_chain_id: None, ..conv() };
        put_conv(&p, "item-1", &other).await.unwrap();
        assert_eq!(get_conv(&p, "item-1").await.unwrap(), Some(other));
    }

    #[tokio::test]
    async fn unknown_senders_are_upserted_listed_newest_first_and_forgotten() {
        let p = pool().await;
        note_unknown(&p, "default", "teams:a", "Alice", "第一則", 10).await.unwrap();
        note_unknown(&p, "default", "teams:b", "Bob", "嗨", 20).await.unwrap();
        note_unknown(&p, "default", "teams:a", "", "第二則", 30).await.unwrap();
        let l = list_unknown(&p).await.unwrap();
        assert_eq!(
            l,
            vec![
                TeamsUnknown { bot: "default".into(), address: "teams:a".into(), name: "Alice".into(), last_text: "第二則".into(), last_at: 30 },
                TeamsUnknown { bot: "default".into(), address: "teams:b".into(), name: "Bob".into(), last_text: "嗨".into(), last_at: 20 },
            ],
            "空白名稱不覆蓋已知名稱；最近的在前"
        );
        assert!(forget_unknown(&p, "default", "teams:a").await.unwrap());
        assert!(!forget_unknown(&p, "default", "teams:a").await.unwrap());
        assert_eq!(list_unknown(&p).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn ignoring_an_unknown_sender_also_drops_what_was_held_for_them() {
        let p = full_pool().await;
        note_unknown(&p, "default", "teams:a", "A", "hi", 1).await.unwrap();
        let h = crate::held::Held { source: "teams".into(), address: "teams:a".into(), channel: String::new(), message_id: "m".into(), name: "A".into(), text: "hi".into(), chat: String::new(), user_id: String::new(), mentioned: false, conv: Some(conv()), received_at: 1 };
        crate::held::hold(&p, &h).await.unwrap();
        crate::held::hold(&p, &crate::held::Held { address: "teams:b".into(), message_id: "n".into(), ..h.clone() }).await.unwrap();
        assert!(forget_unknown(&p, "default", "teams:a").await.unwrap());
        assert_eq!(crate::held::count_for(&p, "teams:a").await.unwrap(), 0);
        assert_eq!(crate::held::count_for(&p, "teams:b").await.unwrap(), 1, "別人的不受影響");
    }

    #[tokio::test]
    async fn unknown_senders_are_kept_per_bot() {
        let p = full_pool().await;
        note_unknown(&p, "default", "teams:a", "A", "d", 1).await.unwrap();
        note_unknown(&p, "b2", "teams:a", "A", "b", 2).await.unwrap();
        let l = list_unknown(&p).await.unwrap();
        assert_eq!(l.iter().map(|u| (u.bot.as_str(), u.last_text.as_str())).collect::<Vec<_>>(), vec![("b2", "b"), ("default", "d")]);
        assert_eq!(unknown_name(&p, "b2", "teams:a").await.unwrap().as_deref(), Some("A"));
        assert_eq!(unknown_name(&p, "b3", "teams:a").await.unwrap(), None);
        let h = crate::held::Held { source: "teams".into(), address: "teams:a".into(), channel: "b2".into(), message_id: "m1".into(), name: "A".into(), text: "hi".into(), chat: String::new(), user_id: String::new(), mentioned: false, conv: Some(conv()), received_at: 1 };
        crate::held::hold(&p, &h).await.unwrap();
        crate::held::hold(&p, &crate::held::Held { channel: "default".into(), message_id: "m2".into(), ..h.clone() }).await.unwrap();
        assert!(forget_unknown(&p, "b2", "teams:a").await.unwrap());
        let l = list_unknown(&p).await.unwrap();
        assert_eq!(l.iter().map(|u| u.bot.as_str()).collect::<Vec<_>>(), vec!["default"], "只刪 b2 那筆");
        assert_eq!(crate::held::counts_by_bot(&p).await.unwrap(), vec![("default".to_string(), "teams:a".to_string(), 1)], "只清 b2 的暫存");
    }

    #[tokio::test]
    async fn the_old_unknown_table_migrates_keeping_rows_under_default() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE teams_unknown (address TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL DEFAULT '', last_text TEXT NOT NULL DEFAULT '', last_at INTEGER NOT NULL)").execute(&p).await.unwrap();
        sqlx::query("INSERT INTO teams_unknown VALUES ('teams:a','Alice','x',10), ('teams:b','Bob','y',20)").execute(&p).await.unwrap();
        init(&p).await.unwrap();
        let l = list_unknown(&p).await.unwrap();
        assert_eq!(l.iter().map(|u| (u.bot.as_str(), u.address.as_str(), u.name.as_str(), u.last_at)).collect::<Vec<_>>(), vec![("default", "teams:b", "Bob", 20), ("default", "teams:a", "Alice", 10)]);
        init(&p).await.unwrap();
        assert_eq!(list_unknown(&p).await.unwrap().len(), 2, "再跑一次不壞");
        note_unknown(&p, "b2", "teams:a", "A", "z", 30).await.unwrap();
        assert_eq!(list_unknown(&p).await.unwrap().len(), 3, "遷移後主鍵是 (bot, address)");
    }

    async fn full_pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        p
    }
    async fn item(p: &SqlitePool, id: &str) {
        use crate::store::{insert_item, NewItem, DRAFT};
        insert_item(p, NewItem { project_id: "", id: Some(id), source: "teams", sender: "teams:a", level: crate::rules::Level::External, subject: "s", body: "b", message_id: &format!("teams:{id}"), status: DRAFT }).await.unwrap().unwrap();
    }

    /// 問題收集的資料庫一初始化就有 Teams 的表（宿主不必另外呼叫）。
    #[tokio::test]
    async fn the_intake_schema_includes_the_teams_tables() {
        let p = full_pool().await;
        assert!(mark_seen(&p, "x", 1).await.unwrap());
        put_conv(&p, "i", &conv()).await.unwrap();
        note_unknown(&p, "default", "teams:a", "A", "hi", 1).await.unwrap();
    }

    #[tokio::test]
    async fn deleting_an_item_also_deletes_its_teams_reply_address() {
        let p = full_pool().await;
        item(&p, "i1").await;
        item(&p, "i2").await;
        put_conv(&p, "i1", &conv()).await.unwrap();
        put_conv(&p, "i2", &conv()).await.unwrap();
        assert!(crate::store::delete_item(&p, "i1").await.unwrap());
        assert_eq!(get_conv(&p, "i1").await.unwrap(), None);
        assert_eq!(get_conv(&p, "i2").await.unwrap(), Some(conv()), "別的項目不受影響");
    }

    /// 定時清理：過期的去重紀錄，以及項目已不存在的回覆位址。
    #[tokio::test]
    async fn housekeeping_purges_old_seen_records_and_orphaned_reply_addresses() {
        let p = full_pool().await;
        item(&p, "alive").await;
        put_conv(&p, "alive", &conv()).await.unwrap();
        put_conv(&p, "gone", &conv()).await.unwrap();
        mark_seen(&p, "old", 1_000).await.unwrap();
        mark_seen(&p, "new", 1_000 + SEEN_KEEP_SECS).await.unwrap();
        housekeeping(&p, 1_000 + SEEN_KEEP_SECS + 1).await.unwrap();
        assert_eq!(get_conv(&p, "gone").await.unwrap(), None);
        assert_eq!(get_conv(&p, "alive").await.unwrap(), Some(conv()));
        assert!(mark_seen(&p, "old", 1).await.unwrap(), "過期的去重紀錄已清");
        assert!(!mark_seen(&p, "new", 1).await.unwrap());
    }

    /// 既有資料庫（已有問題收集與 LINE 的表與資料）：init 建立 Teams 的表、不動其他表，可重複執行。
    #[tokio::test]
    async fn init_on_an_existing_database_adds_the_tables_and_leaves_others_alone() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        crate::line_store::init(&p).await.unwrap();
        crate::line_store::note_unknown(&p, "Uabc", "user", "老客戶", 5).await.unwrap();
        crate::store::set_setting(&p, "global", "{\"line_port\":9000}").await.unwrap();
        init(&p).await.unwrap();
        init(&p).await.unwrap();
        for t in ["teams_seen", "teams_conv", "teams_unknown"] {
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?").bind(t).fetch_one(&p).await.unwrap();
            assert_eq!(n, 1, "{t}");
        }
        assert_eq!(crate::line_store::list_unknown(&p).await.unwrap().len(), 1);
        assert_eq!(crate::store::get_setting(&p, "global").await.unwrap().as_deref(), Some("{\"line_port\":9000}"));
        assert!(mark_seen(&p, "x", 1).await.unwrap());
    }
}
