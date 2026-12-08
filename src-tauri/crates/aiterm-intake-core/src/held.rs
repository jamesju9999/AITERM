//! 白名單外訊息的暫存與補開。
//! LINE／Teams 的陌生人傳訊息時，內容先留一小段時間；寄件者之後被加進白名單，就把這些訊息補開成項目，
//! 不必請對方重傳。純資料層（`release` 另外走既有的路由，不重寫規則）。
use crate::teams_source::ConvRef;
use sqlx::{Row, SqlitePool};

/// 單則訊息保留的字數上限。
pub const MAX_TEXT_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// `"line"` 或 `"teams"`。
    pub source: String,
    /// 已 normalize 的寄件者位址，與白名單同一格式。
    pub address: String,
    /// LINE 頻道 id；Teams 為空。
    pub channel: String,
    pub message_id: String,
    pub name: String,
    pub text: String,
    /// LINE 群組編號；私訊為空。
    pub chat: String,
    pub user_id: String,
    pub mentioned: bool,
    /// Teams 的回覆位址。
    pub conv: Option<ConvRef>,
    pub received_at: i64,
}

/// 建立暫存表（不存在才建；可重複執行）。
pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS intake_held (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source TEXT NOT NULL,
            address TEXT NOT NULL,
            channel TEXT NOT NULL DEFAULT '',
            message_id TEXT NOT NULL,
            name TEXT NOT NULL DEFAULT '',
            text TEXT NOT NULL,
            chat TEXT NOT NULL DEFAULT '',
            user_id TEXT NOT NULL DEFAULT '',
            mentioned INTEGER NOT NULL DEFAULT 0,
            conv TEXT,
            received_at INTEGER NOT NULL,
            UNIQUE (source, message_id)
        )",
        "CREATE INDEX IF NOT EXISTS idx_intake_held_address ON intake_held(address, received_at)",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    Ok(())
}

/// 暫存一則。開關關閉時什麼都不做；同一則重送不重複；超過每人上限就刪最舊的。
pub async fn hold(pool: &SqlitePool, h: &Held) -> Result<(), sqlx::Error> {
    let g = crate::config::load_global(pool).await;
    if !g.held_enabled {
        return Ok(());
    }
    let text: String = h.text.chars().take(MAX_TEXT_CHARS).collect();
    let conv = h.conv.as_ref().and_then(|c| serde_json::to_string(c).ok());
    let r = sqlx::query(
        "INSERT OR IGNORE INTO intake_held (source, address, channel, message_id, name, text, chat, user_id, mentioned, conv, received_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&h.source).bind(&h.address).bind(&h.channel).bind(&h.message_id).bind(&h.name).bind(text)
    .bind(&h.chat).bind(&h.user_id).bind(h.mentioned).bind(conv).bind(h.received_at)
    .execute(pool)
    .await?;
    if r.rows_affected() == 0 {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM intake_held WHERE address = ? AND id NOT IN
           (SELECT id FROM intake_held WHERE address = ? ORDER BY received_at DESC, id DESC LIMIT ?)",
    )
    .bind(&h.address).bind(&h.address).bind(g.held_max_per_sender.max(1) as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// 取出某位址的暫存（時間先後；不刪）。回傳 `(id, 內容)`，處理完用 `delete` 清掉。
pub async fn take(pool: &SqlitePool, address: &str) -> Result<Vec<(i64, Held)>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, source, address, channel, message_id, name, text, chat, user_id, mentioned, conv, received_at
         FROM intake_held WHERE address = ? ORDER BY received_at, id",
    )
    .bind(address)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let conv: Option<String> = r.get("conv");
            (
                r.get::<i64, _>("id"),
                Held {
                    source: r.get("source"),
                    address: r.get("address"),
                    channel: r.get("channel"),
                    message_id: r.get("message_id"),
                    name: r.get("name"),
                    text: r.get("text"),
                    chat: r.get("chat"),
                    user_id: r.get("user_id"),
                    mentioned: r.get::<i64, _>("mentioned") != 0,
                    conv: conv.and_then(|c| serde_json::from_str(&c).ok()),
                    received_at: r.get("received_at"),
                },
            )
        })
        .collect())
}

pub async fn delete(pool: &SqlitePool, ids: &[i64]) -> Result<(), sqlx::Error> {
    for id in ids {
        sqlx::query("DELETE FROM intake_held WHERE id = ?").bind(id).execute(pool).await?;
    }
    Ok(())
}

/// 某位址目前暫存幾則（設定頁「未加入」清單顯示用）。
pub async fn count_for(pool: &SqlitePool, address: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM intake_held WHERE address = ?").bind(address).fetch_one(pool).await
}

/// 清掉暫存：給位址就只清那一位，否則全部。回傳刪除筆數。
pub async fn clear(pool: &SqlitePool, address: Option<&str>) -> Result<u64, sqlx::Error> {
    let r = match address {
        Some(a) => sqlx::query("DELETE FROM intake_held WHERE address = ?").bind(a).execute(pool).await?,
        None => sqlx::query("DELETE FROM intake_held").execute(pool).await?,
    };
    Ok(r.rows_affected())
}

/// 定時清理：過期的刪掉；暫存功能關閉時整張表清空。
pub async fn housekeeping(pool: &SqlitePool, now: i64) -> Result<(), sqlx::Error> {
    let g = crate::config::load_global(pool).await;
    if !g.held_enabled {
        clear(pool, None).await?;
        return Ok(());
    }
    sqlx::query("DELETE FROM intake_held WHERE received_at < ?").bind(now - g.held_days as i64 * 86_400).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        p
    }

    fn held(addr: &str, id: &str, at: i64) -> Held {
        Held { source: "teams".into(), address: addr.into(), channel: String::new(), message_id: id.into(), name: "甲".into(), text: format!("內容{id}"), chat: String::new(), user_id: String::new(), mentioned: false, conv: None, received_at: at }
    }

    async fn set_global(p: &SqlitePool, f: impl FnOnce(&mut crate::config::GlobalConfig)) {
        let mut g = crate::config::load_global(p).await;
        f(&mut g);
        crate::config::save_global(p, &g).await.unwrap();
    }

    #[tokio::test]
    async fn held_messages_come_back_oldest_first_and_keep_their_reply_address() {
        let p = pool().await;
        let conv = ConvRef { service_url: "https://s/".into(), conversation_id: "c1".into(), channel_id: None, reply_chain_id: None, activity_id: "a1".into(), tenant: "t".into() };
        let mut b = held("teams:a", "2", 20);
        b.conv = Some(conv.clone());
        hold(&p, &b).await.unwrap();
        hold(&p, &held("teams:a", "1", 10)).await.unwrap();
        hold(&p, &held("teams:b", "9", 5)).await.unwrap();
        let got = take(&p, "teams:a").await.unwrap();
        assert_eq!(got.iter().map(|(_, h)| h.message_id.as_str()).collect::<Vec<_>>(), vec!["1", "2"]);
        assert_eq!(got[1].1.conv, Some(conv));
        assert_eq!(count_for(&p, "teams:b").await.unwrap(), 1, "別的位址互不影響");
    }

    #[tokio::test]
    async fn the_same_message_is_not_held_twice() {
        let p = pool().await;
        hold(&p, &held("teams:a", "1", 10)).await.unwrap();
        hold(&p, &held("teams:a", "1", 11)).await.unwrap();
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn only_the_newest_messages_per_sender_are_kept() {
        let p = pool().await;
        set_global(&p, |g| g.held_max_per_sender = 3).await;
        for i in 1..=5 {
            hold(&p, &held("teams:a", &i.to_string(), i * 10)).await.unwrap();
        }
        hold(&p, &held("teams:b", "x", 1)).await.unwrap();
        let ids: Vec<_> = take(&p, "teams:a").await.unwrap().into_iter().map(|(_, h)| h.message_id).collect();
        assert_eq!(ids, vec!["3", "4", "5"], "超過上限刪最舊的");
        assert_eq!(count_for(&p, "teams:b").await.unwrap(), 1, "上限是每個寄件者各自算");
    }

    #[tokio::test]
    async fn nothing_is_held_while_the_feature_is_off_and_long_text_is_cut() {
        let p = pool().await;
        let mut long = held("teams:a", "1", 10);
        long.text = "字".repeat(MAX_TEXT_CHARS + 500);
        hold(&p, &long).await.unwrap();
        assert_eq!(take(&p, "teams:a").await.unwrap()[0].1.text.chars().count(), MAX_TEXT_CHARS);
        set_global(&p, |g| g.held_enabled = false).await;
        hold(&p, &held("teams:a", "2", 11)).await.unwrap();
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 1, "關閉後不再暫存");
    }

    #[tokio::test]
    async fn housekeeping_drops_expired_rows_and_empties_the_table_when_switched_off() {
        let p = pool().await;
        let day = 86_400;
        hold(&p, &held("teams:a", "old", 1_000)).await.unwrap();
        hold(&p, &held("teams:a", "new", 1_000 + 7 * day)).await.unwrap();
        housekeeping(&p, 1_000 + 7 * day + 1).await.unwrap();
        let ids: Vec<_> = take(&p, "teams:a").await.unwrap().into_iter().map(|(_, h)| h.message_id).collect();
        assert_eq!(ids, vec!["new"], "超過 held_days 的刪掉");
        set_global(&p, |g| g.held_enabled = false).await;
        housekeeping(&p, 1_000 + 7 * day + 2).await.unwrap();
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 0, "關閉功能就清空");
    }

    #[tokio::test]
    async fn clear_removes_one_address_or_everything() {
        let p = pool().await;
        hold(&p, &held("teams:a", "1", 1)).await.unwrap();
        hold(&p, &held("teams:b", "2", 2)).await.unwrap();
        assert_eq!(clear(&p, Some("teams:a")).await.unwrap(), 1);
        assert_eq!(count_for(&p, "teams:b").await.unwrap(), 1);
        assert_eq!(clear(&p, None).await.unwrap(), 1);
    }
}
