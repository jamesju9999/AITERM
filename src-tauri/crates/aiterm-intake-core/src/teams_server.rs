//! Teams 機器人的宿主共用層：入站 webhook（`POST /teams/messages`）→ 建立問題項目，以及寄出回覆。
//! 桌面與 server 只負責「依設定啟停監聽、從祕密庫取 client secret、通知畫面」；流程都在這裡。
//! 規格：docs/superpowers/specs/2026-12-02-teams-bot-and-server-sync-design.md（子專案 A）
use crate::queue::{self, Ingested};
use crate::rules::{self, Level};
use crate::teams_auth::{Clock, KeySource};
use crate::teams_inbound::{self, InboundOutcome, TeamsSettings};
use crate::teams_source::TeamsInbound;
use crate::telegram_source::{subject_of, Candidate};
use crate::{config, store, teams_store};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

pub const WEBHOOK_PATH: &str = "/teams/messages";
/// Teams 的 activity 很小（附件是網址）；1 MB 綽綽有餘，也擋掉灌爆。
const MAX_BODY: usize = 1024 * 1024;

type Candidates = Pin<Box<dyn Future<Output = Vec<Candidate>> + Send>>;

/// 入站統計（只在記憶體；重啟歸零）：給狀態畫面顯示「最近入站」與「最近驗證失敗原因」。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsView {
    /// 最近一次通過驗證的入站時間（Unix 秒）。
    pub last_inbound_at: Option<i64>,
    /// 最近一次被拒的原因（不含 token）與時間。
    pub last_reject_reason: Option<String>,
    pub last_reject_at: Option<i64>,
    pub reject_count: u64,
}

#[derive(Default)]
pub struct TeamsStats(parking_lot::Mutex<StatsView>);

impl TeamsStats {
    pub fn snapshot(&self) -> StatsView {
        self.0.lock().clone()
    }
    fn inbound(&self, now: i64) {
        self.0.lock().last_inbound_at = Some(now);
    }
    fn reject(&self, reason: String, now: i64) {
        let mut s = self.0.lock();
        s.last_reject_reason = Some(reason);
        s.last_reject_at = Some(now);
        s.reject_count += 1;
    }
}

pub struct TeamsState {
    pub pool: SqlitePool,
    pub attach_root: PathBuf,
    /// 驗章金鑰（正式：`HttpKeySource::new(OPENID_METADATA_URL, …)`；測試注入固定金鑰）。
    pub keys: Arc<dyn KeySource>,
    /// 宿主持有同一份，監聽重啟後統計仍在。
    pub stats: Arc<TeamsStats>,
    pub clock: Clock,
    pub candidates: Box<dyn Fn() -> Candidates + Send + Sync>,
    pub on_change: Box<dyn Fn() + Send + Sync>,
}

/// `POST /teams/messages`：驗證、去重後**立即**回 200，建立項目在背景做（Teams 要求 25 秒內回應）。
/// 被拒時回 `Rejection::http_status()`，原因寫日誌（`handle_inbound` 已寫）並記進統計。
async fn webhook(State(st): State<Arc<TeamsState>>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let now = (st.clock)();
    let settings = TeamsSettings::from(&config::load_global(&st.pool).await);
    let auth = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    match teams_inbound::handle_inbound(&st.pool, auth, &body, &settings, st.keys.as_ref(), now).await {
        Ok(outcome) => {
            st.stats.inbound(now);
            if let InboundOutcome::Accepted(m) = outcome {
                tokio::spawn(ingest(st.clone(), m, now));
            }
            StatusCode::OK
        }
        Err(r) => {
            st.stats.reject(r.reason(), now);
            StatusCode::from_u16(r.http_status()).unwrap_or(StatusCode::UNAUTHORIZED)
        }
    }
}

/// 宿主把這個 router 併進 LINE webhook 的同一個監聽（同一埠）。
pub fn router(st: Arc<TeamsState>) -> Router {
    Router::new().route(WEBHOOK_PATH, post(webhook).layer(DefaultBodyLimit::max(MAX_BODY))).with_state(st)
}

/// 背景建立項目；有新題或未知寄件者清單有變動就通知畫面。
async fn ingest(st: Arc<TeamsState>, m: TeamsInbound, now: i64) {
    let cands = (st.candidates)().await;
    match route(&st.pool, &cands, &m, &st.attach_root, now).await {
        Ok(Ingested::Queued(_)) | Ok(Ingested::Dropped("not_allowed")) => (st.on_change)(),
        Ok(other) => log::debug!("Teams 訊息未開題：{other:?}"),
        Err(e) => log::warn!("Teams 訊息建立項目失敗：{e}"),
    }
}

/// 決定 Teams 訊息屬於哪個專案再入列：`teams:<aad>` 在哪個（已啟用 Teams 的）專案白名單就進哪個。
/// 不在任何白名單：記到「未知寄件者」（只有有啟用專案時才記），不開題也不回覆（不洩漏 Bot 在聽）。
/// 同時在多個專案：不開題，記 `ambiguous_project`（與 LINE 相同）。私訊與頻道 @Bot 一律視為提問。
pub async fn route(pool: &SqlitePool, cands: &[Candidate], m: &TeamsInbound, attach_root: &Path, now: i64) -> Result<Ingested, sqlx::Error> {
    let text = m.text.trim();
    let enabled: Vec<&Candidate> = cands.iter().filter(|c| c.cfg.teams_enabled).collect();
    if enabled.is_empty() || text.is_empty() {
        return Ok(Ingested::Dropped("not_for_us"));
    }
    let key = m.address();
    let mut allowed: Vec<(&Candidate, Level)> = Vec::new();
    for c in &enabled {
        if let Some(s) = store::list_senders(pool, &c.id).await?.iter().find(|s| rules::normalize(&s.address) == key) {
            allowed.push((c, s.level));
        }
    }
    match allowed.as_slice() {
        [] => {
            let pid = if enabled.len() == 1 { enabled[0].id.as_str() } else { "" };
            store::bump_dropped(pool, pid, "not_allowed").await?;
            teams_store::note_unknown(pool, &key, &m.sender_name, text, now).await?;
            Ok(Ingested::Dropped("not_allowed"))
        }
        [(c, level)] => {
            // activity id 只在對話內唯一（頻道裡是毫秒時間戳），項目層的去重鍵要帶上對話。
            let mid = format!("teams:{}:{}", m.conv.conversation_id, m.activity_id);
            let r = queue::enqueue(pool, &c.cfg, &c.id, *level, "teams", &key, &subject_of(text), text, &mid, attach_root, Vec::new()).await?;
            if let Ingested::Queued(id) = &r {
                teams_store::put_conv(pool, id, &m.conv).await?;
                store::set_sender_name(pool, id, &m.sender_name, &key).await?;
            }
            Ok(r)
        }
        _ => {
            store::bump_dropped(pool, "", "ambiguous_project").await?;
            Ok(Ingested::Dropped("ambiguous_project"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::rules::Sender;
    use crate::teams_source::{ConvRef, TeamsKind};
    use sqlx::sqlite::SqlitePoolOptions;

    const AAD: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
    const NOW: i64 = 1_800_000_000;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        p
    }
    fn cand(id: &str, enabled: bool) -> Candidate {
        Candidate { id: id.into(), name: id.into(), cfg: Config { teams_enabled: enabled, ..Config::default() } }
    }
    async fn allow(p: &SqlitePool, project: &str, level: Level) {
        store::upsert_sender(p, project, &Sender { address: format!("teams:{}", AAD.to_uppercase()), level, skip_auth: false }).await.unwrap();
    }
    fn msg(activity: &str, kind: TeamsKind) -> TeamsInbound {
        let channel = kind == TeamsKind::Channel;
        TeamsInbound {
            activity_id: activity.into(),
            kind,
            sender_aad: AAD.into(),
            sender_name: "王小明".into(),
            text: "印表機卡紙\n第二行細節".into(),
            tenant: "tid-1".into(),
            conv: ConvRef {
                service_url: "https://smba.trafficmanager.net/amer/".into(),
                conversation_id: if channel { "19:c@thread.tacv2;messageid=1".into() } else { "a:1xyz".into() },
                channel_id: channel.then(|| "19:c@thread.tacv2".into()),
                reply_chain_id: channel.then(|| "1".into()),
                activity_id: activity.into(),
                tenant: "tid-1".into(),
            },
        }
    }
    async fn go(p: &SqlitePool, cands: &[Candidate], m: &TeamsInbound) -> Ingested {
        let tmp = tempfile::tempdir().unwrap();
        route(p, cands, m, tmp.path(), NOW).await.unwrap()
    }

    #[tokio::test]
    async fn an_allowlisted_internal_user_opens_an_item_that_dispatches_and_keeps_the_reply_address() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        let m = msg("a1", TeamsKind::Channel);
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &m).await else { panic!("應開題") };
        let it = store::get_item(&p, &id).await.unwrap().unwrap();
        assert_eq!((it.source.as_str(), it.sender.as_str(), it.sender_level.as_str()), ("teams", format!("teams:{AAD}").as_str(), "internal"));
        assert_eq!((it.subject.as_str(), it.body.as_str(), it.project_id.as_str()), ("印表機卡紙", "印表機卡紙\n第二行細節", "p1"));
        assert_eq!(it.sender_name.as_deref(), Some("王小明"));
        assert_eq!(it.status, store::QUEUED, "內部預設自動派送");
        assert_eq!(teams_store::get_conv(&p, &id).await.unwrap(), Some(m.conv.clone()), "回覆要用的位址整份存起來");
    }

    #[tokio::test]
    async fn an_allowlisted_external_user_opens_an_item_that_waits_for_approval() {
        let p = pool().await;
        allow(&p, "p1", Level::External).await;
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await else { panic!() };
        let it = store::get_item(&p, &id).await.unwrap().unwrap();
        assert_eq!((it.sender_level.as_str(), it.status.as_str()), ("external", store::PENDING));
    }

    #[tokio::test]
    async fn a_personal_chat_is_a_question_too() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        let m = msg("d1", TeamsKind::Personal);
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &m).await else { panic!("私訊一律是提問") };
        assert_eq!(teams_store::get_conv(&p, &id).await.unwrap().unwrap().reply_chain_id, None);
    }

    #[tokio::test]
    async fn a_stranger_opens_nothing_but_is_listed_as_unknown_and_counted() {
        let p = pool().await;
        assert_eq!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("not_allowed"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty());
        let u = teams_store::list_unknown(&p).await.unwrap();
        assert_eq!(u.len(), 1);
        assert_eq!((u[0].address.as_str(), u[0].name.as_str(), u[0].last_at), (format!("teams:{AAD}").as_str(), "王小明", NOW));
        assert_eq!(store::dropped_counts(&p, "p1").await.unwrap(), vec![("not_allowed".to_string(), 1)]);
    }

    #[tokio::test]
    async fn projects_without_teams_are_ignored_and_strangers_are_not_recorded_then() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert_eq!(go(&p, &[cand("p1", false)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("not_for_us"));
        assert_eq!(go(&p, &[], &msg("a2", TeamsKind::Channel)).await, Ingested::Dropped("not_for_us"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty());
        assert!(teams_store::list_unknown(&p).await.unwrap().is_empty(), "沒有專案接 Teams 時不記未知寄件者");
    }

    #[tokio::test]
    async fn a_user_goes_only_to_the_teams_project_whose_allowlist_has_them() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::Internal).await;
        // p2 沒啟用 Teams：只剩 p1 是候選
        let Ingested::Queued(id) = go(&p, &[cand("p1", true), cand("p2", false), cand("p3", true)], &msg("a1", TeamsKind::Channel)).await else { panic!() };
        assert_eq!(store::get_item(&p, &id).await.unwrap().unwrap().project_id, "p1");
    }

    #[tokio::test]
    async fn being_on_two_teams_projects_allowlists_is_ambiguous_and_opens_nothing() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::External).await;
        assert_eq!(go(&p, &[cand("p1", true), cand("p2", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("ambiguous_project"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty() && store::list_items(&p, "p2", None).await.unwrap().is_empty());
        assert_eq!(store::dropped_counts(&p, "").await.unwrap(), vec![("ambiguous_project".to_string(), 1)]);
        assert!(teams_store::list_unknown(&p).await.unwrap().is_empty(), "在白名單裡就不是未知");
    }

    #[tokio::test]
    async fn the_same_activity_routed_twice_opens_one_item() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Queued(_)));
        assert_eq!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Duplicate);
        assert_eq!(store::list_items(&p, "p1", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_same_activity_id_in_another_conversation_is_a_different_message() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("1700000000000", TeamsKind::Channel)).await, Ingested::Queued(_)));
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("1700000000000", TeamsKind::Personal)).await, Ingested::Queued(_)), "activity id 只在對話內唯一");
    }
}

#[cfg(test)]
mod webhook_tests {
    use super::*;
    use crate::config::{Config, GlobalConfig};
    use crate::rules::Sender;
    use crate::teams_auth::testkit::{jwk, sign, KEY_A, KEY_B};
    use crate::teams_auth::{StaticKeys, DEFAULT_ISSUER};
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    const APP: &str = "app-1";
    const SVC: &str = "https://smba.trafficmanager.net/amer/";
    const AAD: &str = "aad-1";
    const NOW: i64 = 1_800_000_000;

    struct Fx {
        r: Router,
        pool: SqlitePool,
        stats: Arc<TeamsStats>,
        changes: Arc<AtomicUsize>,
        /// 背景開題要等這個放行（用來證明 200 不等開題）。
        gate: Arc<tokio::sync::Semaphore>,
    }

    async fn fx(app_id: &str) -> Fx {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        config::save_global(&pool, &GlobalConfig { teams_app_id: app_id.into(), teams_tenant_id: "tid-1".into(), ..GlobalConfig::default() }).await.unwrap();
        store::upsert_sender(&pool, "p1", &Sender { address: format!("teams:{AAD}"), level: Level::Internal, skip_auth: false }).await.unwrap();
        let changes = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let stats = Arc::new(TeamsStats::default());
        let (c, g) = (changes.clone(), gate.clone());
        let st = Arc::new(TeamsState {
            pool: pool.clone(),
            attach_root: std::env::temp_dir().join("aiterm-teams-test"),
            keys: Arc::new(StaticKeys(vec![jwk(KEY_A, "k")])),
            stats: stats.clone(),
            clock: Arc::new(|| NOW),
            candidates: Box::new(move || {
                let g = g.clone();
                Box::pin(async move {
                    g.acquire().await.unwrap().forget();
                    vec![Candidate { id: "p1".into(), name: "甲".into(), cfg: Config { teams_enabled: true, ..Config::default() } }]
                })
            }),
            on_change: Box::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            }),
        });
        Fx { r: router(st), pool, stats, changes, gate }
    }

    fn bearer(key: &str) -> String {
        let t = sign(key, &json!({"alg":"RS256","kid":"k"}), &json!({"iss": DEFAULT_ISSUER, "aud": APP, "exp": NOW + 600, "nbf": NOW - 5, "serviceurl": SVC}));
        format!("Bearer {t}")
    }
    fn activity(id: &str, from: &str, tenant: &str) -> String {
        json!({
            "type": "message", "id": id, "serviceUrl": SVC, "channelId": "msteams",
            "from": { "id": "29:x", "name": "王小明", "aadObjectId": from },
            "conversation": { "conversationType": "personal", "id": "a:1xyz", "tenantId": tenant },
            "recipient": { "id": format!("28:{APP}"), "name": "Bot" },
            "text": "VPN 連不上",
            "channelData": { "tenant": { "id": tenant } }
        })
        .to_string()
    }
    async fn post(r: &Router, auth: Option<&str>, body: &str) -> StatusCode {
        let mut req = Request::post(WEBHOOK_PATH).header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        r.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap().status()
    }
    async fn wait_items(p: &SqlitePool, n: usize) -> Vec<store::IntakeItem> {
        for _ in 0..200 {
            let v = store::list_items(p, "p1", None).await.unwrap();
            if v.len() >= n {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        store::list_items(p, "p1", None).await.unwrap()
    }

    #[tokio::test]
    async fn a_verified_message_gets_200_before_the_item_is_created_then_the_item_appears() {
        let f = fx(APP).await;
        let status = tokio::time::timeout(std::time::Duration::from_secs(3), post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1"))).await.expect("開題被卡住時仍要立即回應");
        assert_eq!(status, StatusCode::OK);
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty(), "開題在背景，還沒放行");
        f.gate.add_permits(10);
        let items = wait_items(&f.pool, 1).await;
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].source.as_str(), items[0].body.as_str()), ("teams", "VPN 連不上"));
        assert_eq!(f.changes.load(Ordering::SeqCst), 1);
        assert_eq!(f.stats.snapshot().last_inbound_at, Some(NOW));
        assert_eq!(f.stats.snapshot().reject_count, 0);
    }

    #[tokio::test]
    async fn a_redelivery_gets_200_and_opens_nothing_new() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1")).await, StatusCode::OK);
        assert_eq!(wait_items(&f.pool, 1).await.len(), 1);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1")).await, StatusCode::OK);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(store::list_items(&f.pool, "p1", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_forged_or_unsigned_request_is_401_counted_with_its_reason_and_opens_nothing() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_B)), &activity("m1", AAD, "tid-1")).await, StatusCode::UNAUTHORIZED);
        assert_eq!(post(&f.r, None, &activity("m2", AAD, "tid-1")).await, StatusCode::UNAUTHORIZED);
        let s = f.stats.snapshot();
        assert_eq!((s.reject_count, s.last_reject_at, s.last_inbound_at), (2, Some(NOW), None));
        let reason = s.last_reject_reason.unwrap();
        assert!(reason.contains("Authorization") || reason.contains("缺"), "原因要說得出來：{reason}");
        assert!(!reason.contains("Bearer ") && !reason.contains("eyJ"), "原因不可含 token");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn another_tenant_is_refused_and_opens_nothing() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "evil-tenant")).await, StatusCode::FORBIDDEN);
        assert!(f.stats.snapshot().last_reject_reason.unwrap().contains("evil-tenant"));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn without_an_app_id_the_endpoint_is_unavailable_and_bad_bodies_are_400() {
        let f = fx("").await;
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1")).await, StatusCode::SERVICE_UNAVAILABLE);
        let f = fx(APP).await;
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), "not json").await, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_stranger_gets_200_is_listed_as_unknown_and_nothing_is_sent_back() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", "stranger", "tid-1")).await, StatusCode::OK);
        for _ in 0..200 {
            if !teams_store::list_unknown(&f.pool).await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(teams_store::list_unknown(&f.pool).await.unwrap()[0].address, "teams:stranger");
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());
    }
}
