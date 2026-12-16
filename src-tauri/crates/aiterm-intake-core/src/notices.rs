//! 處理中提示：讓 Teams／LINE 的提問者知道「有收到、現在是誰在處理」。桌面與 server 共用。
//! 依題目**目前的狀態**決定該顯示什麼，不在各個改狀態的地方分別發送。
//! 設計：docs/superpowers/specs/2026-12-17-processing-notice-design.md
use crate::config::{self, Config};
use crate::line_delivery::LineApi;
use crate::store::{self, IntakeItem};
use crate::teams_api::TeamsApi;
use crate::{line_source, teams_server, teams_store};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::Arc;

/// 兩邊的迴圈多久跑一次。
pub const TICK_EVERY: std::time::Duration = std::time::Duration::from_secs(3);
/// 題目建立超過這麼久就不再發第一則（升級、重新開機後不對舊題目補發）。
const FIRST_WITHIN_SECS: i64 = 600;
/// 草稿產生後先等一下：可能馬上就自動寄出，不要閃過「由人員確認」。
const DRAFT_SETTLE_SECS: i64 = 6;
/// 「正在輸入」與載入動畫每題最多持續多久。
const PULSE_MAX_SECS: i64 = 900;
/// LINE 載入動畫：每次顯示幾秒、多久續一次。
const LOADING_SECS: u32 = 20;
const LOADING_EVERY: i64 = 15;

pub const RECEIVED: &str = "已收到，處理完會在這裡回覆你。";
pub const WORKING: &str = "已收到，AI 正在處理，完成後會在這裡回覆你。";
pub const REVIEW: &str = "已收到，會由人員確認後回覆你。";
pub const FINISHED: &str = "✅ 已回覆";
const MAX_TEXT: usize = 300;

/// 宿主提供的連線：憑證在各自的祕密庫。沒設憑證回 `None`。
#[async_trait::async_trait]
pub trait Apis: Send + Sync {
    async fn teams(&self, item_id: &str) -> Option<Arc<dyn TeamsApi>>;
    async fn line(&self, channel: &str) -> Option<Arc<dyn LineApi>>;
}

/// 跨輪次的記憶（只在記憶體）：每題沿用同一個 API 物件（裡面有 token 快取），以及「正在處理」的訊號何時開始、上次何時送。
#[derive(Default)]
pub struct Pulse {
    teams: HashMap<String, Arc<dyn TeamsApi>>,
    /// 題目 → （開始時間, 上次送出時間）
    beat: HashMap<String, (i64, i64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Received,
    Working,
    Review,
    Finished,
}

impl State {
    fn key(self) -> &'static str {
        match self {
            State::Received => "received",
            State::Working => "working",
            State::Review => "review",
            State::Finished => "finished",
        }
    }
    fn text(self, cfg: &Config) -> String {
        let (custom, default) = match self {
            State::Received => (cfg.notice_received.as_str(), RECEIVED),
            State::Working => (cfg.notice_working.as_str(), WORKING),
            State::Review => (cfg.notice_review.as_str(), REVIEW),
            State::Finished => ("", FINISHED),
        };
        let t = custom.trim();
        if t.is_empty() { default.into() } else { t.chars().take(MAX_TEXT).collect() }
    }
}

/// 這個狀態該顯示什麼；`None`＝維持原樣。
fn wanted(item: &IntakeItem, now: i64) -> Option<State> {
    match item.status.as_str() {
        store::QUEUED => Some(State::Received),
        store::RUNNING | store::ON_BOARD => Some(State::Working),
        store::PENDING => Some(State::Review),
        store::DRAFT if now - item.updated_at >= DRAFT_SETTLE_SECS => Some(State::Review),
        store::DONE => Some(State::Finished),
        _ => None,
    }
}

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS intake_notices (item_id TEXT PRIMARY KEY NOT NULL, state TEXT NOT NULL, msg_id TEXT)").execute(pool).await?;
    Ok(())
}

pub async fn delete_item(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM intake_notices WHERE item_id = ?").bind(item_id).execute(pool).await?;
    Ok(())
}

async fn set(pool: &SqlitePool, item_id: &str, state: &str, msg_id: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO intake_notices (item_id, state, msg_id) VALUES (?,?,?) ON CONFLICT(item_id) DO UPDATE SET state = excluded.state, msg_id = excluded.msg_id").bind(item_id).bind(state).bind(msg_id).execute(pool).await?;
    Ok(())
}

/// 跑一輪。任何一題失敗都只記錄，不影響其他題，更不影響處理與回覆。
pub async fn tick(pool: &SqlitePool, apis: &dyn Apis, pulse: &mut Pulse, now: i64) -> Result<(), sqlx::Error> {
    // 還沒結束的，加上已經結束但提示還沒改成「已回覆」的。
    let items: Vec<IntakeItem> = sqlx::query_as(
        "SELECT i.* FROM intake_items i LEFT JOIN intake_notices n ON n.item_id = i.id
         WHERE i.source IN ('teams','line') AND (
           (i.status IN ('pending','queued','running','on_board','draft') AND (n.item_id IS NOT NULL OR i.created_at > ? OR i.status IN ('running','on_board')))
           OR (i.status = 'done' AND n.msg_id IS NOT NULL AND n.state != 'finished'))",
    )
    .bind(now - FIRST_WITHIN_SECS)
    .fetch_all(pool)
    .await?;
    let alive: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    pulse.teams.retain(|k, _| alive.contains(k.as_str()));
    pulse.beat.retain(|k, _| alive.contains(k.as_str()));
    let mut cfgs: HashMap<String, Config> = HashMap::new();
    for item in &items {
        if !cfgs.contains_key(&item.project_id) {
            cfgs.insert(item.project_id.clone(), config::load(pool, &item.project_id).await);
        }
        let cfg = &cfgs[&item.project_id];
        let working = wanted(item, now) == Some(State::Working);
        if item.source == "line" {
            if cfg.line_notice && working && !line_source::is_chat_key(&item.sender) && due(pulse, &item.id, now, LOADING_EVERY) {
                line_loading(apis, item, cfg).await;
            }
            continue;
        }
        let Some(api) = teams_api(apis, pulse, &item.id).await else { continue };
        sync_teams(pool, api.as_ref(), item, cfg, now).await?;
        if cfg.teams_notice && working && due(pulse, &item.id, now, 0) {
            if let Some(conv) = teams_store::get_conv(pool, &item.id).await?.filter(|c| c.channel_id.is_none()) {
                if let Err(e) = api.send_typing(&conv).await {
                    log::debug!("Teams「正在輸入」送出失敗：{e}");
                }
            }
        }
    }
    Ok(())
}

async fn teams_api(apis: &dyn Apis, pulse: &mut Pulse, item_id: &str) -> Option<Arc<dyn TeamsApi>> {
    if let Some(a) = pulse.teams.get(item_id) {
        return Some(a.clone());
    }
    let a = apis.teams(item_id).await?;
    pulse.teams.insert(item_id.to_string(), a.clone());
    Some(a)
}

/// 「正在處理」的訊號現在該不該送；會記下這次的時間。
fn due(pulse: &mut Pulse, item_id: &str, now: i64, every: i64) -> bool {
    match pulse.beat.get_mut(item_id) {
        None => {
            pulse.beat.insert(item_id.to_string(), (now, now));
            true
        }
        Some((start, last)) if now - *start <= PULSE_MAX_SECS && now - *last >= every => {
            *last = now;
            true
        }
        Some(_) => false,
    }
}

async fn line_loading(apis: &dyn Apis, item: &IntakeItem, cfg: &Config) {
    let Some(to) = line_source::reply_target(&item.sender) else { return };
    let Some(api) = apis.line(crate::line_channels::channel_of(cfg)).await else { return };
    if let Err(e) = api.show_loading(&to, LOADING_SECS).await {
        log::debug!("LINE 載入動畫失敗：{e}");
    }
}

async fn sync_teams(pool: &SqlitePool, api: &dyn TeamsApi, item: &IntakeItem, cfg: &Config, now: i64) -> Result<(), sqlx::Error> {
    let Some(want) = wanted(item, now) else { return Ok(()) };
    let have: Option<(String, Option<String>)> = sqlx::query_as("SELECT state, msg_id FROM intake_notices WHERE item_id = ?").bind(&item.id).fetch_optional(pool).await?;
    match have {
        None => {
            if !cfg.teams_notice || want == State::Finished || now - item.created_at > FIRST_WITHIN_SECS {
                return Ok(());
            }
            // 先記下再送：送到一半行程中斷或逾時，寧可少一則也不要重複。
            set(pool, &item.id, want.key(), None).await?;
            match teams_server::send_item_progress(pool, api, &item.id, &want.text(cfg), None).await {
                Ok(Some(id)) => set(pool, &item.id, want.key(), Some(&id)).await?,
                Ok(None) => {}
                Err(e) => log::warn!("Teams 處理中提示送出失敗（不重試）：{e}"),
            }
        }
        Some((state, Some(id))) if state != want.key() && (cfg.teams_notice || want == State::Finished) => {
            set(pool, &item.id, want.key(), Some(&id)).await?;
            if let Err(e) = teams_server::send_item_progress(pool, api, &item.id, &want.text(cfg), Some(&id)).await {
                log::warn!("Teams 處理中提示更新失敗（不重試）：{e}");
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Level;
    use crate::teams_api::TeamsSendError;
    use crate::teams_source::ConvRef;
    use parking_lot::Mutex;

    #[derive(Default)]
    struct Rec {
        log: Mutex<Vec<String>>,
        fail: Mutex<bool>,
        made: Mutex<usize>,
    }
    struct T(Arc<Rec>);
    #[async_trait::async_trait]
    impl TeamsApi for T {
        async fn send_reply(&self, _: &ConvRef, _: &str) -> Result<(), TeamsSendError> { unreachable!() }
        async fn test_credentials(&self) -> Result<(), TeamsSendError> { Ok(()) }
        async fn send_reply_tracked(&self, _: &ConvRef, t: &str) -> Result<Option<String>, TeamsSendError> {
            self.0.log.lock().push(format!("new:{t}"));
            if *self.0.fail.lock() { Err(TeamsSendError::Network("x".into())) } else { Ok(Some("m1".into())) }
        }
        async fn update_message(&self, _: &ConvRef, id: &str, t: &str) -> Result<(), TeamsSendError> {
            self.0.log.lock().push(format!("edit {id}:{t}"));
            Ok(())
        }
        async fn send_typing(&self, _: &ConvRef) -> Result<(), TeamsSendError> {
            self.0.log.lock().push("typing".into());
            Ok(())
        }
    }
    struct L(Arc<Rec>);
    #[async_trait::async_trait]
    impl LineApi for L {
        async fn reply(&self, _: &str, _: &[String]) -> Result<(), crate::line_delivery::ReplyError> { unreachable!() }
        async fn reply_with_button(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), crate::line_delivery::ReplyError> { unreachable!() }
        async fn reply_texts_with_button(&self, _: &str, _: &[String], _: &str, _: &str) -> Result<(), crate::line_delivery::ReplyError> { unreachable!() }
        async fn push(&self, _: &str, _: &[String]) -> Result<(), String> { unreachable!() }
        async fn member_count(&self, _: &str) -> Option<u32> { None }
        async fn quota(&self) -> Option<crate::line_delivery::Quota> { None }
        async fn consumption(&self) -> Option<u64> { None }
        async fn show_loading(&self, to: &str, secs: u32) -> Result<(), String> {
            self.0.log.lock().push(format!("loading {to} {secs}"));
            Ok(())
        }
    }
    struct A(Arc<Rec>);
    #[async_trait::async_trait]
    impl Apis for A {
        async fn teams(&self, _: &str) -> Option<Arc<dyn TeamsApi>> {
            *self.0.made.lock() += 1;
            Some(Arc::new(T(self.0.clone())))
        }
        async fn line(&self, _: &str) -> Option<Arc<dyn LineApi>> { Some(Arc::new(L(self.0.clone()))) }
    }

    const T0: i64 = 1_000_000;
    struct Fx { p: SqlitePool, r: Arc<Rec>, pulse: Pulse }
    impl Fx {
        async fn new(source: &str, sender: &str, channel: bool, cfg: Config) -> Self {
            let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
            store::init_schema(&p).await.unwrap();
            store::insert_item(&p, store::NewItem { project_id: "p", id: Some("i"), source, sender, level: Level::Internal, subject: "s", body: "b", message_id: "m", status: store::QUEUED }).await.unwrap().unwrap();
            let c = ConvRef { service_url: "https://s/".into(), conversation_id: "c".into(), channel_id: channel.then(|| "19:c".into()), reply_chain_id: None, activity_id: "a".into(), tenant: "t".into(), team_group_id: None };
            teams_store::put_conv(&p, "i", &c).await.unwrap();
            config::save(&p, "p", &cfg).await.unwrap();
            let mut f = Fx { p, r: Arc::default(), pulse: Pulse::default() };
            f.put(store::QUEUED, T0).await;
            sqlx::query("UPDATE intake_items SET created_at = ?").bind(T0).execute(&f.p).await.unwrap();
            f
        }
        async fn put(&mut self, status: &str, at: i64) {
            sqlx::query("UPDATE intake_items SET status = ?, updated_at = ?").bind(status).bind(at).execute(&self.p).await.unwrap();
        }
        async fn tick(&mut self, now: i64) -> Vec<String> {
            tick(&self.p, &A(self.r.clone()), &mut self.pulse, now).await.unwrap();
            std::mem::take(&mut *self.r.log.lock())
        }
    }

    #[tokio::test]
    async fn one_teams_message_follows_the_item_from_received_to_answered() {
        let mut f = Fx::new("teams", "teams:a", true, Config::default()).await;
        assert_eq!(f.tick(T0 + 1).await, vec![format!("new:{RECEIVED}")]);
        assert!(f.tick(T0 + 4).await.is_empty(), "沒變就不動");
        f.put(store::RUNNING, T0 + 5).await;
        assert_eq!(f.tick(T0 + 5).await, vec![format!("edit m1:{WORKING}")], "頻道沒有「正在輸入」");
        f.put(store::DRAFT, T0 + 60).await;
        assert!(f.tick(T0 + 61).await.is_empty(), "可能馬上自動寄出，先不改");
        assert_eq!(f.tick(T0 + 66).await, vec![format!("edit m1:{REVIEW}")]);
        f.put(store::DONE, T0 + 5000).await;
        assert_eq!(f.tick(T0 + 5000).await, vec![format!("edit m1:{FINISHED}")]);
        assert!(f.tick(T0 + 5003).await.is_empty());
        assert_eq!(*f.r.made.lock(), 1, "處理期間沿用同一個連線，不會每輪重新取 token");
    }

    #[tokio::test]
    async fn an_item_waiting_for_approval_never_claims_the_ai_is_working() {
        let mut f = Fx::new("teams", "teams:a", false, Config::default()).await;
        f.put(store::PENDING, T0).await;
        assert_eq!(f.tick(T0 + 1).await, vec![format!("new:{REVIEW}")]);
        let mut f = Fx::new("line", "line:u0123456789abcdef0123456789abcdef", false, Config::default()).await;
        for s in [store::PENDING, store::QUEUED, store::DRAFT, store::DONE] {
            f.put(s, T0).await;
            assert!(f.tick(T0 + 30).await.is_empty(), "{s}");
        }
    }

    #[tokio::test]
    async fn personal_chats_also_show_typing_while_working_for_at_most_fifteen_minutes() {
        let mut f = Fx::new("teams", "teams:a", false, Config::default()).await;
        f.put(store::RUNNING, T0).await;
        assert_eq!(f.tick(T0).await, vec![format!("new:{WORKING}"), "typing".into()]);
        assert_eq!(f.tick(T0 + 3).await, vec!["typing"]);
        assert!(f.tick(T0 + PULSE_MAX_SECS + 1).await.is_empty());
    }

    #[tokio::test]
    async fn line_shows_the_animation_only_one_to_one_and_renews_it_every_fifteen_seconds() {
        let mut f = Fx::new("line", "line:u0123456789abcdef0123456789abcdef", false, Config::default()).await;
        f.put(store::RUNNING, T0).await;
        let want = vec!["loading U0123456789abcdef0123456789abcdef 20".to_string()];
        assert_eq!(f.tick(T0).await, want);
        assert!(f.tick(T0 + 14).await.is_empty());
        assert_eq!(f.tick(T0 + 15).await, want);
        assert!(f.tick(T0 + PULSE_MAX_SECS + 1).await.is_empty());
        let mut g = Fx::new("line", "line:c0123456789abcdef0123456789abcdef", false, Config::default()).await;
        g.put(store::RUNNING, T0).await;
        assert!(g.tick(T0).await.is_empty(), "群組沒有這個功能");
    }

    #[tokio::test]
    async fn old_items_get_no_first_notice_and_a_failed_one_is_not_repeated() {
        let mut f = Fx::new("teams", "teams:a", true, Config::default()).await;
        f.put(store::RUNNING, T0).await;
        assert!(f.tick(T0 + FIRST_WITHIN_SECS + 1).await.is_empty());
        let mut f = Fx::new("teams", "teams:a", true, Config::default()).await;
        *f.r.fail.lock() = true;
        assert_eq!(f.tick(T0 + 1).await.len(), 1);
        *f.r.fail.lock() = false;
        f.put(store::RUNNING, T0 + 2).await;
        assert!(f.tick(T0 + 2).await.is_empty(), "可能其實已經送到：不再送第二則");
    }

    #[tokio::test]
    async fn the_project_can_turn_it_off_or_use_its_own_words_and_a_shown_notice_is_still_closed() {
        let mut f = Fx::new("teams", "teams:a", false, Config { teams_notice: false, ..Config::default() }).await;
        f.put(store::RUNNING, T0).await;
        assert!(f.tick(T0).await.is_empty());
        let mut f = Fx::new("teams", "teams:a", true, Config { notice_received: "  收到囉 ".into(), ..Config::default() }).await;
        assert_eq!(f.tick(T0).await, vec!["new:收到囉"]);
        config::save(&f.p, "p", &Config { teams_notice: false, ..Config::default() }).await.unwrap();
        f.put(store::RUNNING, T0 + 1).await;
        assert!(f.tick(T0 + 1).await.is_empty());
        f.put(store::DONE, T0 + 2).await;
        assert_eq!(f.tick(T0 + 2).await, vec![format!("edit m1:{FINISHED}")]);
        let old: Config = serde_json::from_str("{}").unwrap();
        assert!(old.teams_notice && old.line_notice, "舊設定沒有這些欄位：預設開");
    }

    #[tokio::test]
    async fn rejected_and_deleted_items_are_left_alone() {
        let mut f = Fx::new("teams", "teams:a", true, Config::default()).await;
        f.tick(T0).await;
        f.put(store::REJECTED, T0 + 1).await;
        assert!(f.tick(T0 + 1).await.is_empty());
        assert!(store::delete_item(&f.p, "i").await.unwrap());
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM intake_notices").fetch_one(&f.p).await.unwrap();
        assert_eq!(n, 0);
    }
}
