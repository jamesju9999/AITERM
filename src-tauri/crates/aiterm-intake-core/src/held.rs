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
    /// LINE 頻道 id；Teams 為 Bot id（舊資料的空字串視為 default）。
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

/// 各位址目前暫存幾則（設定頁「未加入」清單顯示用）。
pub async fn counts(pool: &SqlitePool) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT address, COUNT(*) FROM intake_held GROUP BY address").fetch_all(pool).await
}

/// Teams 暫存各 (Bot, 位址) 目前幾則（設定頁依 Bot 分組顯示用）。舊資料的空 channel 視為 default。
pub async fn counts_by_bot(pool: &SqlitePool) -> Result<Vec<(String, String, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT CASE WHEN channel = '' THEN 'default' ELSE channel END AS bot, address, COUNT(*) FROM intake_held WHERE source = 'teams' GROUP BY 1, 2 ORDER BY 1, 2")
        .fetch_all(pool)
        .await
}

/// 只清某個 channel（Teams 為 Bot id；空字串與 default 視為同一個）底下某位址的暫存。回傳刪除筆數。
pub async fn clear_for(pool: &SqlitePool, channel: &str, address: &str) -> Result<u64, sqlx::Error> {
    let channel = if channel.is_empty() { "default" } else { channel };
    let r = sqlx::query("DELETE FROM intake_held WHERE address = ? AND CASE WHEN channel = '' THEN 'default' ELSE channel END = ?")
        .bind(address)
        .bind(channel)
        .execute(pool)
        .await?;
    Ok(r.rows_affected())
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

/// 補開的結果：開成項目幾則、被規則擋掉（重複、頻率限制等）幾則；專案沒開該管道的留著不動。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Released {
    pub opened: usize,
    pub dropped: usize,
}

/// 內文最後附的補收說明（放最後，才不影響題目標題取自第一行）。
fn note(received_at: i64) -> String {
    let when = chrono::DateTime::from_timestamp(received_at, 0).map(|t| t.format("%m-%d %H:%M UTC").to_string()).unwrap_or_default();
    format!("\n\n（補收：加入白名單前收到的訊息，{when}）")
}

/// 這個位址剛被加進 `project_id` 的白名單：把暫存的訊息依時間先後補開成那個專案的項目。
/// 走既有的路由（規則、等級、去重、頻率限制全部照舊）；處理過的（不論開成或被擋）都從暫存刪除，
/// 專案沒開該管道（`not_for_us`）的留著，等過期。只有資料庫錯誤才回 `Err`，呼叫端應只記日誌、不讓「加入白名單」失敗。
pub async fn release(pool: &SqlitePool, project_id: &str, address: &str, attach_root: &std::path::Path, now: i64) -> Result<Released, sqlx::Error> {
    use crate::queue::Ingested;
    let rows = take(pool, address).await?;
    if rows.is_empty() {
        return Ok(Released::default());
    }
    let cfg = crate::config::load(pool, project_id).await;
    let global = crate::config::load_global(pool).await;
    let cand = [crate::telegram_source::Candidate { id: project_id.to_string(), name: project_id.to_string(), cfg }];
    let mut out = Released::default();
    let mut done = Vec::new();
    for (id, h) in rows {
        let text = format!("{}{}", h.text.trim(), note(h.received_at));
        let r = match h.source.as_str() {
            "teams" => {
                let Some(conv) = h.conv.clone() else {
                    done.push(id); // 沒有回覆位址就無法補開，留著只會堆積
                    continue;
                };
                let kind = if conv.channel_id.is_some() { crate::teams_source::TeamsKind::Channel } else { crate::teams_source::TeamsKind::Personal };
                let m = crate::teams_source::TeamsInbound {
                    activity_id: conv.activity_id.clone(), kind, sender_aad: address.trim_start_matches("teams:").to_string(),
                    sender_name: h.name.clone(), text, tenant: conv.tenant.clone(), conv, attachments: Vec::new(), channel_msg: None, thread: Vec::new(),
                    bot: if h.channel.is_empty() { crate::teams_bots::DEFAULT_BOT.to_string() } else { h.channel.clone() },
                };
                crate::teams_server::route_with_files(pool, &cand, &m, attach_root, now, Vec::new()).await?
            }
            "line" if h.chat.is_empty() => {
                crate::line_source::route_with_files(pool, &cand, &h.user_id, &h.message_id, &text, global.line_skip_chitchat, attach_root, Vec::new()).await?
            }
            "line" => {
                let group_name = crate::line_store::get_name(pool, &h.chat.to_lowercase()).await.ok().flatten().unwrap_or_default();
                let m = crate::line_source::GroupMsg { chat: &h.chat, user_id: &h.user_id, name: &h.name, message_id: &h.message_id, text: &text, ts: h.received_at, mentioned: h.mentioned };
                crate::line_source::route_group(pool, &cand, &m, &group_name, global.line_retention_days, now, global.line_skip_chitchat, attach_root).await?
            }
            _ => {
                done.push(id);
                continue;
            }
        };
        match r {
            Ingested::Queued(_) => {
                out.opened += 1;
                done.push(id);
            }
            Ingested::Dropped("not_for_us") => {}
            Ingested::Duplicate | Ingested::Dropped(_) => {
                out.dropped += 1;
                done.push(id);
            }
        }
    }
    delete(pool, &done).await?;
    Ok(out)
}

/// 宿主在「加入白名單」成功後呼叫：補開暫存訊息，錯誤只記日誌（不讓加入白名單失敗）。回傳開成項目的則數。
pub async fn release_logged(pool: &SqlitePool, project_id: &str, address: &str, attach_root: &std::path::Path) -> usize {
    match release(pool, project_id, &crate::rules::normalize(address), attach_root, chrono::Utc::now().timestamp()).await {
        Ok(r) => r.opened,
        Err(e) => {
            log::warn!("intake: 補開暫存訊息失敗：{e}");
            0
        }
    }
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
        let conv = ConvRef { service_url: "https://s/".into(), conversation_id: "c1".into(), channel_id: None, reply_chain_id: None, activity_id: "a1".into(), tenant: "t".into(), team_group_id: None };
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

    async fn teams_conv(p: &SqlitePool) -> ConvRef {
        let _ = p;
        ConvRef { service_url: "https://s/".into(), conversation_id: "c1".into(), channel_id: None, reply_chain_id: None, activity_id: "a1".into(), tenant: "t".into(), team_group_id: None }
    }

    #[tokio::test]
    async fn released_held_messages_only_open_for_the_same_bot() {
        let p = pool().await;
        for (id, bot) in [("p1", ""), ("p2", "b2")] {
            let mut c = crate::config::load(&p, id).await;
            c.teams_enabled = true;
            c.teams_bot = bot.into();
            crate::config::save(&p, id, &c).await.unwrap();
        }
        let mut h = held("teams:a", "1", 10);
        h.channel = "b2".into();
        h.conv = Some(teams_conv(&p).await);
        hold(&p, &h).await.unwrap();
        let d = tempfile::tempdir().unwrap();
        for id in ["p1", "p2"] {
            crate::store::upsert_sender(&p, id, &crate::rules::Sender { address: "teams:a".into(), level: crate::rules::Level::External, skip_auth: false }).await.unwrap();
        }
        let r = release(&p, "p1", "teams:a", d.path(), 100).await.unwrap();
        assert_eq!((r.opened, r.dropped), (0, 0), "p1 接 default，不補開 b2 的");
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 1, "暫存保留");
        let r = release(&p, "p2", "teams:a", d.path(), 100).await.unwrap();
        assert_eq!(r.opened, 1);
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 0);
        assert_eq!(crate::store::list_items(&p, "p2", None).await.unwrap().len(), 1);
        assert!(crate::store::list_items(&p, "p1", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_empty_channel_in_old_held_rows_means_default() {
        let p = pool().await;
        let mut c = crate::config::load(&p, "p1").await;
        c.teams_enabled = true;
        crate::config::save(&p, "p1", &c).await.unwrap();
        let mut h = held("teams:a", "1", 10);
        h.conv = Some(teams_conv(&p).await);
        hold(&p, &h).await.unwrap(); // channel 空字串＝舊資料列
        assert_eq!(counts_by_bot(&p).await.unwrap(), vec![("default".to_string(), "teams:a".to_string(), 1)]);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM intake_held WHERE channel = ''").fetch_one(&p).await.unwrap();
        assert_eq!(n, 1, "讀取時正規化，不改舊資料列");
        assert_eq!(clear_for(&p, "b2", "teams:a").await.unwrap(), 0);
        assert_eq!(clear_for(&p, "default", "teams:a").await.unwrap(), 1, "default 清得到舊的空 channel");
        hold(&p, &h).await.unwrap();
        crate::store::upsert_sender(&p, "p1", &crate::rules::Sender { address: "teams:a".into(), level: crate::rules::Level::External, skip_auth: false }).await.unwrap();
        let d = tempfile::tempdir().unwrap();
        assert_eq!(release(&p, "p1", "teams:a", d.path(), 100).await.unwrap().opened, 1, "空 channel 的舊暫存補開給接 default 的專案");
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

    #[tokio::test]
    async fn counts_groups_the_held_messages_by_address() {
        let p = pool().await;
        hold(&p, &held("teams:a", "1", 1)).await.unwrap();
        hold(&p, &held("teams:a", "2", 2)).await.unwrap();
        hold(&p, &held("teams:b", "3", 3)).await.unwrap();
        let mut c = counts(&p).await.unwrap();
        c.sort();
        assert_eq!(c, vec![("teams:a".to_string(), 2), ("teams:b".to_string(), 1)]);
    }

    // ---- release ----

    async fn allow(p: &SqlitePool, project: &str, address: &str) {
        crate::store::upsert_sender(p, project, &crate::rules::Sender { address: address.into(), level: crate::rules::Level::Internal, skip_auth: false }).await.unwrap();
    }
    async fn enable(p: &SqlitePool, project: &str, f: impl FnOnce(&mut crate::config::Config)) {
        let mut c = crate::config::load(p, project).await;
        f(&mut c);
        crate::config::save(p, project, &c).await.unwrap();
    }
    fn teams_held(addr: &str, id: &str, at: i64, channel: bool) -> Held {
        let mut h = held(addr, id, at);
        h.conv = Some(ConvRef { service_url: "https://s/".into(), conversation_id: format!("conv-{id}"), channel_id: channel.then(|| "19:c".into()), reply_chain_id: None, activity_id: id.into(), tenant: "t".into(), team_group_id: None });
        h
    }
    const NOW: i64 = 1_800_000_000;
    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[tokio::test]
    async fn releasing_teams_messages_opens_items_in_order_with_a_note_and_the_reply_address() {
        let p = pool().await;
        enable(&p, "p1", |c| c.teams_enabled = true).await;
        hold(&p, &teams_held("teams:a", "1", 100, true)).await.unwrap();
        hold(&p, &teams_held("teams:a", "2", 200, true)).await.unwrap();
        allow(&p, "p1", "teams:a").await;
        let d = tmp();
        let r = release(&p, "p1", "teams:a", d.path(), NOW).await.unwrap();
        assert_eq!(r, Released { opened: 2, dropped: 0 });
        let items = crate::store::list_items(&p, "p1", None).await.unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| i.body.contains("補收") && i.body.contains("內容")), "{:?}", items.iter().map(|i| &i.body).collect::<Vec<_>>());
        assert!(items.iter().all(|i| !i.subject.contains("補收")), "標題不受補收說明影響");
        for i in &items {
            assert!(crate::teams_store::get_conv(&p, &i.id).await.unwrap().is_some(), "有回覆位址");
        }
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 0, "處理過的從暫存刪除");
    }

    #[tokio::test]
    async fn releasing_line_direct_messages_opens_a_line_item() {
        let p = pool().await;
        enable(&p, "p1", |c| c.line_enabled = true).await;
        let addr = "line:u1111";
        let mut h = held(addr, "m1", 100);
        h.source = "line".into();
        h.user_id = "U1111".into();
        h.text = "我想問帳單".into();
        hold(&p, &h).await.unwrap();
        allow(&p, "p1", addr).await;
        let d = tmp();
        assert_eq!(release(&p, "p1", addr, d.path(), NOW).await.unwrap(), Released { opened: 1, dropped: 0 });
        let items = crate::store::list_items(&p, "p1", None).await.unwrap();
        assert_eq!((items.len(), items[0].source.as_str()), (1, "line"));
        assert!(items[0].body.contains("我想問帳單") && items[0].body.contains("補收"));
    }

    #[tokio::test]
    async fn releasing_a_mentioned_line_group_message_opens_an_item() {
        let p = pool().await;
        enable(&p, "p1", |c| c.line_enabled = true).await;
        let addr = "line:cgroup1";
        let mut h = held(addr, "g1", 100);
        h.source = "line".into();
        h.chat = "Cgroup1".into();
        h.user_id = "U2222".into();
        h.mentioned = true;
        h.text = "@AI 請幫忙看一下".into();
        hold(&p, &h).await.unwrap();
        allow(&p, "p1", addr).await;
        let d = tmp();
        assert_eq!(release(&p, "p1", addr, d.path(), NOW).await.unwrap().opened, 1);
        assert_eq!(crate::store::list_items(&p, "p1", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_message_that_already_became_an_item_is_not_opened_twice_but_is_cleared() {
        let p = pool().await;
        enable(&p, "p1", |c| c.teams_enabled = true).await;
        allow(&p, "p1", "teams:a").await;
        let d = tmp();
        // 同一則先正常收進來（白名單內），再補一次同樣的暫存列。
        let h = teams_held("teams:a", "1", 100, true);
        let m = crate::teams_source::TeamsInbound {
            activity_id: "1".into(), kind: crate::teams_source::TeamsKind::Channel, sender_aad: "a".into(), sender_name: "甲".into(),
            text: h.text.clone(), tenant: "t".into(), conv: h.conv.clone().unwrap(), attachments: vec![], bot: String::new(), channel_msg: None, thread: Vec::new(),
        };
        crate::teams_server::route(&p, &[crate::telegram_source::Candidate { id: "p1".into(), name: "p1".into(), cfg: crate::config::load(&p, "p1").await }], &m, d.path(), NOW).await.unwrap();
        hold(&p, &h).await.unwrap();
        let r = release(&p, "p1", "teams:a", d.path(), NOW).await.unwrap();
        assert_eq!(r, Released { opened: 0, dropped: 1 });
        assert_eq!(crate::store::list_items(&p, "p1", None).await.unwrap().len(), 1, "沒有重複開題");
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn messages_blocked_by_the_rate_limit_are_counted_and_cleared() {
        let p = pool().await;
        enable(&p, "p1", |c| {
            c.teams_enabled = true;
            c.rate_limit_per_hour = 1;
        })
        .await;
        hold(&p, &teams_held("teams:a", "1", 100, true)).await.unwrap();
        hold(&p, &teams_held("teams:a", "2", 200, true)).await.unwrap();
        allow(&p, "p1", "teams:a").await;
        let d = tmp();
        let r = release(&p, "p1", "teams:a", d.path(), NOW).await.unwrap();
        assert_eq!((r.opened, r.dropped), (1, 1));
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_project_without_the_channel_keeps_the_held_messages() {
        let p = pool().await;
        hold(&p, &teams_held("teams:a", "1", 100, true)).await.unwrap();
        allow(&p, "p1", "teams:a").await; // teams_enabled 預設為關
        let d = tmp();
        assert_eq!(release(&p, "p1", "teams:a", d.path(), NOW).await.unwrap(), Released::default());
        assert_eq!(count_for(&p, "teams:a").await.unwrap(), 1, "沒開 Teams 的專案不動它，等過期");
        assert!(crate::store::list_items(&p, "p1", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn releasing_with_nothing_held_is_a_quiet_no_op() {
        let p = pool().await;
        let d = tmp();
        assert_eq!(release(&p, "p1", "teams:nobody", d.path(), NOW).await.unwrap(), Released::default());
    }
}
