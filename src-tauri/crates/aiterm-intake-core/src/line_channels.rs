//! LINE 頻道（多個官方帳號）的清單。`default` 永遠存在，沿用既有憑證名稱與 webhook 路徑，舊設定零遷移。
//! 設計：docs/superpowers/specs/2026-12-02-line-channels-design.md
use crate::config::Config;
use crate::line_delivery::{LineApi, NoCredentialsApi, Policy};
use crate::line_server::{LINE_SECRET_ID, LINE_TOKEN_ID};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::Arc;

pub const DEFAULT_CHANNEL: &str = "default";
const SETTING_KEY: &str = "line_channels";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineChannel {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

fn default_channel() -> LineChannel {
    LineChannel { id: DEFAULT_CHANNEL.into(), name: "預設".into(), enabled: true }
}

/// 新增頻道用的 id：`[a-z0-9][a-z0-9-]{0,31}`，且不可是保留字 `default`。
pub fn valid_id(id: &str) -> bool {
    if id == DEFAULT_CHANNEL || id.is_empty() || id.len() > 32 {
        return false;
    }
    let mut chars = id.chars();
    let first = chars.next().unwrap();
    (first.is_ascii_lowercase() || first.is_ascii_digit()) && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn secret_id(channel: &str) -> String {
    if channel == DEFAULT_CHANNEL { LINE_SECRET_ID.to_string() } else { format!("{LINE_SECRET_ID}:{channel}") }
}

pub fn token_id(channel: &str) -> String {
    if channel == DEFAULT_CHANNEL { LINE_TOKEN_ID.to_string() } else { format!("{LINE_TOKEN_ID}:{channel}") }
}

pub fn webhook_path(channel: &str) -> String {
    if channel == DEFAULT_CHANNEL { crate::line_server::WEBHOOK_PATH.to_string() } else { format!("/line/webhook/{channel}") }
}

/// 專案接的頻道；空字串＝default。
pub fn channel_of(cfg: &Config) -> &str {
    if cfg.line_channel.is_empty() { DEFAULT_CHANNEL } else { &cfg.line_channel }
}

async fn load_stored(pool: &SqlitePool) -> Vec<LineChannel> {
    match crate::store::get_setting(pool, SETTING_KEY).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// 完整清單：default 永遠在第一個（沒存也補上）。
pub async fn list(pool: &SqlitePool) -> Vec<LineChannel> {
    let stored = load_stored(pool).await;
    let mut out = vec![stored.iter().find(|c| c.id == DEFAULT_CHANNEL).cloned().unwrap_or_else(default_channel)];
    for c in stored {
        if c.id != DEFAULT_CHANNEL && valid_id(&c.id) && !out.iter().any(|o| o.id == c.id) {
            out.push(c);
        }
    }
    out
}

pub async fn save(pool: &SqlitePool, channels: &[LineChannel]) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for c in channels {
        if c.id != DEFAULT_CHANNEL && !valid_id(&c.id) {
            return Err(format!("頻道 id 格式不正確：{}", c.id));
        }
        if seen.contains(&c.id.as_str()) {
            return Err(format!("頻道 id 重複：{}", c.id));
        }
        seen.push(&c.id);
    }
    let json = serde_json::to_string(channels).map_err(|e| e.to_string())?;
    crate::store::set_setting(pool, SETTING_KEY, &json).await.map_err(|e| e.to_string())
}

pub async fn add(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("頻道 id 格式不正確：{id}"));
    }
    let mut all = list(pool).await;
    if all.iter().any(|c| c.id == id) {
        return Err(format!("頻道已存在：{id}"));
    }
    all.push(LineChannel { id: id.into(), name: name.into(), enabled: true });
    save(pool, &all).await
}

async fn update(pool: &SqlitePool, id: &str, f: impl FnOnce(&mut LineChannel)) -> Result<(), String> {
    let mut all = list(pool).await;
    match all.iter_mut().find(|c| c.id == id) {
        Some(c) => f(c),
        None => return Err(format!("找不到頻道：{id}")),
    }
    save(pool, &all).await
}

pub async fn rename(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String> {
    update(pool, id, |c| c.name = name.into()).await
}

pub async fn set_enabled(pool: &SqlitePool, id: &str, enabled: bool) -> Result<(), String> {
    update(pool, id, |c| c.enabled = enabled).await
}

/// 刪除頻道。default 永遠拒絕；仍有專案接著（`projects_using` 為專案名稱）時拒絕並列出名稱。
pub async fn remove(pool: &SqlitePool, id: &str, projects_using: &[String]) -> Result<(), String> {
    if id == DEFAULT_CHANNEL {
        return Err("預設頻道不可刪除（可以停用）".into());
    }
    if !projects_using.is_empty() {
        return Err(format!("仍有專案使用這個頻道：{}", projects_using.join("、")));
    }
    let mut all = list(pool).await;
    let before = all.len();
    all.retain(|c| c.id != id);
    if all.len() == before {
        return Err(format!("找不到頻道：{id}"));
    }
    save(pool, &all).await?;
    // 同名重建時不能沿用舊的收訊時間。
    sqlx::query("DELETE FROM intake_settings WHERE key = ?").bind(inbound_key(id)).execute(pool).await.map_err(|e| e.to_string())?;
    Ok(())
}

/// 設定畫面用的單一頻道狀態。只有「已設定／未設定」，不含任何憑證內容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub has_secret: bool,
    pub has_token: bool,
    /// 要貼到 LINE Developers 的 webhook 路徑（不含主機）。
    pub path: String,
    /// webhook 伺服器正在跑，而且這個頻道啟用並已設 Channel secret。
    pub listening: bool,
    pub usage: crate::line_delivery::UsageSnapshot,
    pub outbox: Vec<crate::line_delivery::OutboxView>,
    pub top_chats: Vec<crate::line_delivery::ChatUsage>,
    /// 接這個頻道、而且有勾選「接收 LINE 問題」的專案名稱（訊息真的會進這些專案）。
    pub projects: Vec<String>,
    /// 選了這個頻道、但沒勾「接收 LINE 問題」的專案名稱：這些專案不會收訊息，
    /// 如果 `projects` 是空的，傳來的訊息會被直接丟掉（也不會出現在「未加入」清單）。
    #[serde(default)]
    pub projects_off: Vec<String>,
    /// 最後一次收到 LINE 訊息（簽章驗過）的時間（Unix 秒）；0＝還沒收過，`INBOUND_UNKNOWN`＝舊版 server 沒有這個欄位。
    #[serde(default = "inbound_unknown")]
    pub last_inbound_at: i64,
}

pub const INBOUND_UNKNOWN: i64 = -1;

fn inbound_unknown() -> i64 {
    INBOUND_UNKNOWN
}

fn inbound_key(channel: &str) -> String {
    format!("line_last_inbound:{channel}")
}

/// 這個頻道收到訊息了（不管對方在不在白名單）：自動設定用它確認真的收得到。
pub async fn note_inbound(pool: &SqlitePool, channel: &str, now: i64) -> Result<(), sqlx::Error> {
    crate::store::set_setting(pool, &inbound_key(channel), &now.to_string()).await
}

async fn last_inbound(pool: &SqlitePool, channel: &str) -> i64 {
    crate::store::get_setting(pool, &inbound_key(channel)).await.ok().flatten().and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// 每個頻道一份狀態（順序同 `channels`）。
/// `has_credential` 以憑證鑰匙名稱（`secret_id`／`token_id`）查是否已存在；`apis` 是各頻道的 API（用量用）。
/// 沒有 token 的頻道不呼叫 API，`usage` 為預設值。`projects` 是 (專案名稱, 設定)。
#[allow(clippy::too_many_arguments)]
pub async fn channel_statuses(
    pool: &SqlitePool,
    channels: &[LineChannel],
    has_credential: &(dyn Fn(&str) -> bool + Sync),
    apis: &HashMap<String, Arc<dyn LineApi>>,
    server_listening: bool,
    projects: &[(String, Config)],
    policy: &Policy,
    now: i64,
) -> Vec<ChannelStatus> {
    let month = crate::line_delivery::month_prefix(now);
    let mut out = Vec::with_capacity(channels.len());
    for c in channels {
        let has_secret = has_credential(&secret_id(&c.id));
        let has_token = has_credential(&token_id(&c.id));
        let none: Arc<dyn LineApi> = Arc::new(NoCredentialsApi);
        let api = if has_token { apis.get(&c.id).unwrap_or(&none).clone() } else { none };
        let mut d = crate::line_delivery::delivery_status(pool, &c.id, api.as_ref(), policy, now, &month).await;
        if !has_token {
            d.usage = Default::default();
        }
        out.push(ChannelStatus {
            id: c.id.clone(),
            name: c.name.clone(),
            enabled: c.enabled,
            has_secret,
            has_token,
            path: webhook_path(&c.id),
            listening: server_listening && c.enabled && has_secret,
            usage: d.usage,
            outbox: d.outbox,
            top_chats: d.top_chats,
            projects: projects.iter().filter(|(_, cfg)| channel_of(cfg) == c.id && cfg.line_enabled).map(|(n, _)| n.clone()).collect(),
            projects_off: projects.iter().filter(|(_, cfg)| channel_of(cfg) == c.id && !cfg.line_enabled).map(|(n, _)| n.clone()).collect(),
            last_inbound_at: last_inbound(pool, &c.id).await,
        });
    }
    out
}

/// 驗證 Channel access token：問一次額度端點。錯誤訊息不含 token。
pub async fn test_credentials(api_base: &str, token: &str) -> Result<(), String> {
    let res = reqwest::Client::new()
        .get(format!("{api_base}/v2/bot/message/quota"))
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "連線逾時".to_string() } else { "無法連線到 LINE".to_string() })?;
    match res.status().as_u16() {
        200 => Ok(()),
        401 => Err("token 無效".into()),
        code => Err(format!("HTTP {code}")),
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

    #[tokio::test]
    async fn the_last_inbound_time_is_per_channel_and_goes_away_with_the_channel() {
        let p = pool().await;
        add(&p, "acme", "分店").await.unwrap();
        note_inbound(&p, "acme", 42).await.unwrap();
        let all = list(&p).await;
        let st = channel_statuses(&p, &all, &|_| false, &HashMap::new(), false, &[], &Policy::from(&crate::config::GlobalConfig::default()), 100).await;
        let at = |id: &str| st.iter().find(|c| c.id == id).unwrap().last_inbound_at;
        assert_eq!((at("acme"), at("default")), (42, 0));
        remove(&p, "acme", &[]).await.unwrap();
        assert_eq!(last_inbound(&p, "acme").await, 0);
        // 舊版 server 的回應沒有這個欄位。
        let mut v = serde_json::to_value(&st[0]).unwrap();
        v.as_object_mut().unwrap().remove("last_inbound_at");
        assert_eq!(serde_json::from_value::<ChannelStatus>(v).unwrap().last_inbound_at, INBOUND_UNKNOWN);
    }

    #[test]
    fn valid_id_table() {
        let long_ok = "a".repeat(32);
        let too_long = "a".repeat(33);
        for (id, ok) in [
            ("acme", true),
            ("a", true),
            ("0a-b-1", true),
            (long_ok.as_str(), true),
            ("", false),
            ("default", false),
            ("Acme", false),
            ("-a", false),
            ("a/b", false),
            ("a:b", false),
            ("..", false),
            ("a..b", false),
            ("a_b", false),
            ("a b", false),
            (too_long.as_str(), false),
        ] {
            assert_eq!(valid_id(id), ok, "id={id:?}");
        }
    }

    #[test]
    fn default_channel_keeps_the_legacy_credential_names_and_path() {
        assert_eq!(secret_id("default"), LINE_SECRET_ID);
        assert_eq!(token_id("default"), LINE_TOKEN_ID);
        assert_eq!(secret_id("a"), "line_channel_secret:a");
        assert_eq!(token_id("a"), "line_channel_access_token:a");
        assert_eq!(webhook_path("default"), "/line/webhook");
        assert_eq!(webhook_path("acme"), "/line/webhook/acme");
    }

    #[test]
    fn channel_of_empty_is_default() {
        let mut c = Config::default();
        assert_eq!(channel_of(&c), "default");
        c.line_channel = "acme".into();
        assert_eq!(channel_of(&c), "acme");
    }

    #[test]
    fn old_project_settings_json_loads_as_default_channel() {
        let c: Config = serde_json::from_str(r#"{"enabled":true,"line_enabled":true}"#).unwrap();
        assert_eq!(c.line_channel, "");
        assert_eq!(channel_of(&c), DEFAULT_CHANNEL);
        // 全域設定不含 line_channel（它是每專案欄位）
        let g = serde_json::to_value(crate::config::GlobalConfig::default()).unwrap();
        assert!(g.get("line_channel").is_none());
    }

    #[tokio::test]
    async fn list_on_empty_settings_has_only_default() {
        let p = pool().await;
        let l = list(&p).await;
        assert_eq!(l, vec![LineChannel { id: "default".into(), name: "預設".into(), enabled: true }]);
    }

    #[tokio::test]
    async fn add_rejects_duplicates_default_and_bad_ids() {
        let p = pool().await;
        add(&p, "acme", "Acme").await.unwrap();
        assert!(add(&p, "acme", "again").await.is_err());
        assert!(add(&p, "default", "x").await.is_err());
        assert!(add(&p, "Bad/Id", "x").await.is_err());
        let ids: Vec<_> = list(&p).await.into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["default", "acme"]);
    }

    #[tokio::test]
    async fn save_round_trips_and_validates() {
        let p = pool().await;
        let chans = vec![
            LineChannel { id: "default".into(), name: "主帳號".into(), enabled: false },
            LineChannel { id: "b2".into(), name: "B".into(), enabled: true },
        ];
        save(&p, &chans).await.unwrap();
        assert_eq!(list(&p).await, chans);
        // 非法 id、重複 id 都拒絕，且不改動已存的
        assert!(save(&p, &[LineChannel { id: "../x".into(), name: "x".into(), enabled: true }]).await.is_err());
        let dup = LineChannel { id: "b2".into(), name: "B".into(), enabled: true };
        assert!(save(&p, &[dup.clone(), dup]).await.is_err());
        assert_eq!(list(&p).await, chans);
    }

    #[tokio::test]
    async fn default_is_first_even_when_stored_without_it_and_can_be_renamed_or_disabled() {
        let p = pool().await;
        save(&p, &[LineChannel { id: "zz".into(), name: "Z".into(), enabled: true }]).await.unwrap();
        let l = list(&p).await;
        assert_eq!(l[0].id, "default");
        assert_eq!(l[1].id, "zz");
        rename(&p, "default", "主帳號").await.unwrap();
        set_enabled(&p, "default", false).await.unwrap();
        set_enabled(&p, "zz", false).await.unwrap();
        let l = list(&p).await;
        assert_eq!((l[0].name.as_str(), l[0].enabled), ("主帳號", false));
        assert!(!l[1].enabled);
        assert!(rename(&p, "nope", "x").await.is_err());
        assert!(set_enabled(&p, "nope", true).await.is_err());
    }

    #[tokio::test]
    async fn remove_refuses_default_and_channels_in_use_naming_the_projects() {
        let p = pool().await;
        add(&p, "acme", "Acme").await.unwrap();
        let e = remove(&p, "acme", &["專案甲".into(), "專案乙".into()]).await.unwrap_err();
        assert!(e.contains("專案甲") && e.contains("專案乙"), "{e}");
        assert!(remove(&p, "default", &[]).await.is_err());
        assert!(remove(&p, "ghost", &[]).await.is_err());
        assert_eq!(list(&p).await.len(), 2);
        remove(&p, "acme", &[]).await.unwrap();
        assert_eq!(list(&p).await.len(), 1);
    }

    // ───────── 頻道狀態與憑證測試 ─────────

    use crate::line_delivery::api_for;
    use std::collections::HashSet;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const FAKE_SECRET: &str = "SECRET-VALUE-do-not-leak-123";
    const FAKE_TOKEN: &str = "TOKEN-VALUE-do-not-leak-456";

    fn proj(name: &str, channel: &str) -> (String, Config) {
        (name.into(), Config { line_enabled: true, line_channel: channel.into(), ..Config::default() })
    }

    #[tokio::test]
    async fn statuses_cover_default_and_custom_channels_group_projects_and_leak_no_credentials() {
        let p = pool().await;
        add(&p, "acme", "ACME 客服").await.unwrap();
        let channels = list(&p).await;
        let server = MockServer::start().await;
        // 只有 default 有 token → 只有 default 會問額度；acme 打到這台就算錯。
        Mock::given(method("GET")).and(path("/v2/bot/message/quota")).and(header("authorization", format!("Bearer {FAKE_TOKEN}").as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "type": "none" }))).expect(1).mount(&server).await;
        let mut apis: HashMap<String, Arc<dyn LineApi>> = HashMap::new();
        apis.insert(DEFAULT_CHANNEL.into(), api_for(&server.uri(), Some(FAKE_TOKEN)));
        apis.insert("acme".into(), api_for(&server.uri(), None));
        let have: HashSet<String> = [secret_id(DEFAULT_CHANNEL), token_id(DEFAULT_CHANNEL), secret_id("acme")].into_iter().collect();
        let mut off = proj("p-acme-off", "acme");
        off.1.line_enabled = false;
        let projects = vec![proj("p-default", ""), proj("p-explicit", DEFAULT_CHANNEL), proj("p-acme", "acme"), proj("p-acme2", "acme"), off];
        let policy = Policy::from(&crate::config::load_global(&p).await);
        let st = channel_statuses(&p, &channels, &|k| have.contains(k), &apis, true, &projects, &policy, 1_000_000).await;
        assert_eq!(st.len(), 2);
        let (d, a) = (&st[0], &st[1]);
        assert_eq!((d.id.as_str(), d.has_secret, d.has_token, d.path.as_str(), d.listening, d.enabled), ("default", true, true, "/line/webhook", true, true));
        assert_eq!(d.projects, vec!["p-default", "p-explicit"]);
        assert!(d.usage.fetched_at > 0, "default 有 token → 有查額度");
        assert_eq!((a.id.as_str(), a.name.as_str(), a.has_secret, a.has_token, a.path.as_str(), a.listening), ("acme", "ACME 客服", true, false, "/line/webhook/acme", true));
        assert_eq!(a.projects, vec!["p-acme", "p-acme2"]);
        assert_eq!(a.projects_off, vec!["p-acme-off"], "選了頻道但沒勾接收的專案要另外列出，不算接這個頻道");
        assert!(d.projects_off.is_empty());
        assert_eq!(a.usage, Default::default(), "沒有 token 的頻道不查用量");
        // 序列化後不含任何憑證字串（也不該出現憑證相關欄位的值）。
        let json = serde_json::to_string(&st).unwrap();
        assert!(!json.contains(FAKE_SECRET) && !json.contains(FAKE_TOKEN), "{json}");
        // 停用或沒 secret 的頻道不算在監聽。
        set_enabled(&p, "acme", false).await.unwrap();
        let st = channel_statuses(&p, &list(&p).await, &|_| false, &apis, true, &projects, &policy, 1_000_000).await;
        assert!(st.iter().all(|s| !s.listening && !s.has_secret && !s.has_token));
    }

    #[tokio::test]
    async fn test_credentials_maps_status_codes_and_never_echoes_the_token() {
        for (code, want) in [(200u16, Ok(())), (401, Err("token 無效".to_string())), (500, Err("HTTP 500".to_string())), (403, Err("HTTP 403".to_string()))] {
            let server = MockServer::start().await;
            Mock::given(method("GET")).and(path("/v2/bot/message/quota")).and(header("authorization", format!("Bearer {FAKE_TOKEN}").as_str()))
                .respond_with(ResponseTemplate::new(code).set_body_string(FAKE_TOKEN)).expect(1).mount(&server).await;
            assert_eq!(test_credentials(&server.uri(), FAKE_TOKEN).await, want, "{code}");
        }
        // 連不上：回錯誤、不含 token。
        let err = test_credentials("http://127.0.0.1:1", FAKE_TOKEN).await.unwrap_err();
        assert!(!err.is_empty() && !err.contains(FAKE_TOKEN), "{err}");
    }
}
