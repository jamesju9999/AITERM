//! 工單通知：把「卡住、投件無法處理、完成、新開立」送到專案的 Teams 核准卡片設定的地方。只告知、沒有按鈕。
//!
//! 先記進佇列再送，送不出去會重試；同一輪要送的合成一則，一次丟很多份文件也不會洗版。
//! 「卡住」這種會持續的狀態，同一次只通知一次，解除後再發生才會再通知。
use crate::approval_cards as cards;
use crate::approvals::{self, Apis};
use crate::config::{self, TeamsApproval};
use crate::order_store;
use sqlx::SqlitePool;
use std::collections::BTreeMap;

const RETRY_SECS: i64 = 300;
const MAX_TRIES: i64 = 5;

/// 先後順序就是一則通知裡的排列：要人處理的在前面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, sqlx::Type)]
#[sqlx(rename_all = "lowercase")]
pub enum Kind {
    Stuck,
    Refused,
    Done,
    Created,
}

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    // `state_key` 有值＝持續中的狀態；解除時清空。
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS order_notices (id INTEGER PRIMARY KEY AUTOINCREMENT, project_id TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, state_key TEXT,
          due_at INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'pending', tries INTEGER NOT NULL DEFAULT 0, last_try_at INTEGER, created_at INTEGER NOT NULL)",
    )
    .execute(pool).await?;
    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS order_notices_state ON order_notices (project_id, state_key) WHERE state_key IS NOT NULL").execute(pool).await?;
    Ok(())
}

/// 專案有沒有要這種通知。沒開的不進佇列：之後打開也不會補送舊的事。
async fn wanted(pool: &SqlitePool, pid: &str, kind: Kind) -> bool {
    let n = order_store::settings(pool, pid).await.notify;
    let on = match kind {
        Kind::Stuck => n.stuck,
        Kind::Refused => n.refused,
        Kind::Done => n.done,
        Kind::Created => n.created,
    };
    on && config::load(pool, pid).await.teams_approval != TeamsApproval::Off
}

/// 發生了一件事。
pub async fn event(pool: &SqlitePool, pid: &str, kind: Kind, text: &str, now: i64) -> Result<(), sqlx::Error> {
    if wanted(pool, pid, kind).await {
        sqlx::query("INSERT INTO order_notices (project_id, kind, text, due_at, created_at) VALUES (?,?,?,?,?)").bind(pid).bind(kind).bind(text).bind(now).bind(now).execute(pool).await?;
    }
    Ok(())
}

/// 專案目前所有持續中的問題：（鍵, 種類, 說明, 持續多久才通知）。不在清單裡的就是解除了；
/// `unknown` 是這一輪不知道狀況的鍵，維持原狀。
pub async fn states(pool: &SqlitePool, pid: &str, current: &[(String, Kind, String, i64)], unknown: &[String], now: i64) -> Result<(), sqlx::Error> {
    let known: Vec<String> = sqlx::query_scalar("SELECT state_key FROM order_notices WHERE project_id = ? AND state_key IS NOT NULL").bind(pid).fetch_all(pool).await?;
    for k in known.iter().filter(|k| !current.iter().any(|(c, ..)| c == *k) && !unknown.contains(k)) {
        sqlx::query("UPDATE order_notices SET state_key = NULL, status = CASE WHEN status = 'pending' THEN 'dropped' ELSE status END WHERE project_id = ? AND state_key = ?").bind(pid).bind(k).execute(pool).await?;
    }
    for (key, kind, text, settle) in current {
        if known.contains(key) {
            // 還沒送出的，送的時候要是最新的原因。
            sqlx::query("UPDATE order_notices SET text = ? WHERE project_id = ? AND state_key = ? AND status = 'pending' AND text != ?").bind(text).bind(pid).bind(key).bind(text).execute(pool).await?;
        } else if wanted(pool, pid, *kind).await {
            sqlx::query("INSERT INTO order_notices (project_id, kind, text, state_key, due_at, created_at) VALUES (?,?,?,?,?,?)").bind(pid).bind(kind).bind(text).bind(key).bind(now + settle).bind(now).execute(pool).await?;
        }
    }
    Ok(())
}

/// 送出到期的通知。
pub async fn flush(pool: &SqlitePool, apis: &dyn Apis, now: i64) -> Result<(), sqlx::Error> {
    let due: Vec<(i64, String, Kind, String)> = sqlx::query_as("SELECT id, project_id, kind, text FROM order_notices WHERE status = 'pending' AND due_at <= ? AND (last_try_at IS NULL OR last_try_at <= ?) ORDER BY id")
        .bind(now).bind(now - RETRY_SECS).fetch_all(pool).await?;
    let mut by_project: BTreeMap<String, Vec<(Kind, i64, String)>> = BTreeMap::new();
    for (id, pid, kind, text) in due {
        if wanted(pool, &pid, kind).await {
            by_project.entry(pid).or_default().push((kind, id, text));
        } else {
            // 等待期間被關掉：不送，也不再追蹤這一次（再打開時還沒解決的會重新通知）。
            sqlx::query("UPDATE order_notices SET status = 'dropped', state_key = NULL WHERE id = ?").bind(id).execute(pool).await?;
        }
    }
    for (pid, mut rows) in by_project {
        rows.sort();
        let cfg = config::load(pool, &pid).await;
        let lines: Vec<String> = rows.iter().map(|r| r.2.clone()).collect();
        let (sent, error) = send(pool, apis, &pid, &cfg, &lines).await?;
        if let Some(e) = &error {
            log::warn!("工單通知送出失敗：{e}");
        }
        approvals::set_delivery_error(pool, &pid, error.as_deref()).await?;
        for (_, id, _) in rows {
            match sent {
                true => sqlx::query("UPDATE order_notices SET status = 'sent' WHERE id = ?").bind(id).execute(pool).await?,
                false => sqlx::query("UPDATE order_notices SET tries = tries + 1, last_try_at = ?, status = CASE WHEN tries + 1 >= ? THEN 'dropped' ELSE status END WHERE id = ?").bind(now).bind(MAX_TRIES).bind(id).execute(pool).await?,
            };
        }
    }
    // 已結束的留一個月供查詢；持續中的狀態不能刪，否則會再通知一次。
    sqlx::query("DELETE FROM order_notices WHERE status != 'pending' AND state_key IS NULL AND created_at < ?").bind(now - 30 * 24 * 3600).execute(pool).await?;
    Ok(())
}

/// 回傳（有沒有送到, 送不到的說明）。至少送到一處就算送出：重送會讓已經收到的人再收一次。
async fn send(pool: &SqlitePool, apis: &dyn Apis, pid: &str, cfg: &config::Config, lines: &[String]) -> Result<(bool, Option<String>), sqlx::Error> {
    let bot = crate::teams_bots::bot_of(cfg).to_string();
    let (to, note) = approvals::targets(pool, &bot, cfg).await?;
    let Some(api) = apis.teams(&bot).await else { return Ok((false, Some("這個專案接的 Teams Bot 沒有設定憑證".into()))) };
    let card = cards::notice_card(&apis.project_name(pid).await, lines);
    let mut errors: Vec<String> = note.into_iter().collect();
    let mut sent = false;
    for (_, t) in to {
        match api.post_card(&t, &card).await {
            Ok(_) => sent = true,
            Err(e) => errors.push(format!("送出失敗：{e}")),
        }
    }
    Ok((sent, (!errors.is_empty()).then(|| errors.join("；"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams_api::{CardRef, CardTarget, TeamsApi, TeamsSendError};
    use crate::{store, teams_directory};
    use parking_lot::Mutex;
    use serde_json::{json, Value};
    use std::sync::Arc;

    const NOW: i64 = 1_800_000_000;

    #[derive(Default)]
    struct Teams(Mutex<Vec<String>>, Mutex<bool>);
    #[async_trait::async_trait]
    impl TeamsApi for Teams {
        async fn send_reply(&self, _c: &crate::teams_source::ConvRef, _t: &str) -> Result<(), TeamsSendError> {
            Ok(())
        }
        async fn test_credentials(&self) -> Result<(), TeamsSendError> {
            Ok(())
        }
        async fn post_card(&self, _t: &CardTarget, card: &Value) -> Result<CardRef, TeamsSendError> {
            if *self.1.lock() {
                return Err(TeamsSendError::Blocked("斷線".into()));
            }
            self.0.lock().push(card.to_string());
            Ok(CardRef { service_url: String::new(), conversation_id: "c".into(), message_id: "m".into() })
        }
    }
    struct Fx(SqlitePool, Arc<Teams>);
    #[async_trait::async_trait]
    impl Apis for Fx {
        async fn teams(&self, _b: &str) -> Option<Arc<dyn TeamsApi>> {
            Some(self.1.clone())
        }
        async fn project_name(&self, _p: &str) -> String {
            "報價".into()
        }
    }
    impl Fx {
        async fn mode(&self, m: TeamsApproval) {
            config::save(&self.0, "p", &config::Config { teams_approval: m, teams_approval_channel: "19:rev".into(), ..Default::default() }).await.unwrap();
        }
        async fn event(&self, k: Kind, t: &str) {
            event(&self.0, "p", k, t, NOW).await.unwrap();
        }
        async fn stuck(&self, why: Option<&str>, now: i64) {
            let cur: Vec<_> = why.map(|w| ("order:1".to_string(), Kind::Stuck, w.to_string(), 60)).into_iter().collect();
            states(&self.0, "p", &cur, &[], now).await.unwrap();
            self.flush(now).await;
        }
        async fn flush(&self, now: i64) {
            flush(&self.0, self, now).await.unwrap();
        }
        fn sent(&self) -> Vec<String> {
            self.1 .0.lock().clone()
        }
    }
    async fn fx() -> Fx {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        let seen = json!({"type":"message","serviceUrl":"https://smba/","from":{"id":"29:b","aadObjectId":"b","name":"b"},"conversation":{"id":"19:rev;messageid=1"},"channelData":{"tenant":{"id":"t"},"channel":{"id":"19:rev","name":"審核"}}});
        teams_directory::record(&pool, "default", &seen, NOW).await.unwrap();
        let f = Fx(pool, Arc::default());
        f.mode(TeamsApproval::Channel).await;
        f
    }

    #[tokio::test]
    async fn events_of_one_round_go_out_as_a_single_message_and_only_once() {
        let f = fx().await;
        f.event(Kind::Created, "新工單甲").await;
        f.event(Kind::Done, "完成乙").await;
        f.flush(NOW).await;
        f.flush(NOW + 1000).await;
        let s = f.sent();
        assert!(s.len() == 1 && s[0].contains("新工單甲") && s[0].contains("完成乙") && s[0].contains("報價"), "{s:?}");
    }

    #[tokio::test]
    async fn a_lasting_problem_is_told_once_per_occurrence_and_not_at_all_if_it_clears_quickly() {
        let f = fx().await;
        f.stuck(Some("暫時"), NOW).await;
        f.stuck(None, NOW + 30).await;
        f.stuck(None, NOW + 100).await;
        assert!(f.sent().is_empty(), "很快就好的不通知");
        f.stuck(Some("壞了"), NOW + 200).await;
        f.stuck(Some("壞得更清楚"), NOW + 230).await;
        for t in [260, 300, 9000] {
            f.stuck(Some("壞得更清楚"), NOW + t).await;
        }
        assert_eq!(f.sent().len(), 1);
        assert!(f.sent()[0].contains("壞得更清楚"));
        f.stuck(None, NOW + 9100).await;
        f.stuck(Some("又壞了"), NOW + 9200).await;
        f.stuck(Some("又壞了"), NOW + 9300).await;
        assert_eq!(f.sent().len(), 2);
    }

    #[tokio::test]
    async fn nothing_is_sent_when_teams_or_that_kind_is_off_nor_replayed_when_turned_on_later() {
        let f = fx().await;
        order_store::save_settings(&f.0, "p", &crate::orders::OrderSettings { notify: crate::orders::Notify { created: false, ..Default::default() }, ..Default::default() }).await.unwrap();
        f.event(Kind::Created, "新").await;
        f.mode(TeamsApproval::Off).await;
        f.event(Kind::Done, "完成").await;
        f.mode(TeamsApproval::Channel).await;
        f.flush(NOW).await;
        assert!(f.sent().is_empty());
        f.event(Kind::Done, "等待時關掉這一種").await;
        let set = async |done| order_store::save_settings(&f.0, "p", &crate::orders::OrderSettings { notify: crate::orders::Notify { done, ..Default::default() }, ..Default::default() }).await.unwrap();
        set(false).await;
        f.flush(NOW).await;
        set(true).await;
        f.flush(NOW).await;
        assert!(f.sent().is_empty());
        f.event(Kind::Done, "送出前關掉").await;
        f.mode(TeamsApproval::Off).await;
        f.flush(NOW).await;
        f.mode(TeamsApproval::Channel).await;
        f.flush(NOW).await;
        assert!(f.sent().is_empty());
    }

    #[tokio::test]
    async fn a_failed_send_is_retried_and_the_reason_shows_in_settings_until_it_gives_up() {
        let f = fx().await;
        *f.1 .1.lock() = true;
        f.event(Kind::Done, "完成").await;
        f.flush(NOW).await;
        assert!(approvals::delivery_error(&f.0, "p").await.unwrap().contains("斷線"));
        *f.1 .1.lock() = false;
        f.flush(NOW + 10).await;
        assert!(f.sent().is_empty(), "還沒到重試時間");
        f.flush(NOW + RETRY_SECS).await;
        assert_eq!(f.sent().len(), 1);
        assert_eq!(approvals::delivery_error(&f.0, "p").await, None, "送到了就不再顯示舊的問題");
        *f.1 .1.lock() = true;
        f.event(Kind::Done, "送不到").await;
        for i in 0..MAX_TRIES {
            f.flush(NOW + 1000 * (i + 1)).await;
        }
        *f.1 .1.lock() = false;
        f.flush(NOW + 100_000).await;
        assert_eq!(f.sent().len(), 1, "放棄之後不再送");
    }

    #[tokio::test]
    async fn not_knowing_the_state_for_a_while_does_not_count_as_solved_and_urgent_lines_come_first() {
        let f = fx().await;
        f.event(Kind::Created, "新工單").await;
        f.stuck(Some("壞了"), NOW - 100).await;
        f.flush(NOW).await;
        let s = f.sent();
        assert!(s.len() == 1 && s[0].find("壞了") < s[0].find("新工單"), "{s:?}");
        states(&f.0, "p", &[], &["order:1".to_string()], NOW + 10).await.unwrap();
        f.stuck(Some("壞了"), NOW + 20).await;
        f.stuck(Some("壞了"), NOW + 500).await;
        assert_eq!(f.sent().len(), 1);
    }
}
