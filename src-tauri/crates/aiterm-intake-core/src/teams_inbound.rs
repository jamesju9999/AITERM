//! Teams 入站的組合流程：驗證 → 租戶 → 去重 → 解析。宿主（桌面／server 的 webhook）呼叫這一個函式，
//! 依結果回 HTTP 狀態碼（成功一律先回 200 再非同步建立項目）；「建立問題項目」由宿主接續處理。
use crate::config::GlobalConfig;
use crate::teams_bots::DEFAULT_BOT;
use crate::teams_auth::{self, AuthError, AuthSettings, KeySource};
use crate::teams_source::{self, Skip, TeamsInbound};
use crate::teams_store;
use serde_json::Value;
use sqlx::SqlitePool;

#[derive(Debug, Clone, Default)]
pub struct TeamsSettings {
    pub app_id: String,
    pub tenant_id: String,
    /// 空＝只允許 `tenant_id`。
    pub allowed_tenants: Vec<String>,
    pub issuers: Vec<String>,
}

impl From<&GlobalConfig> for TeamsSettings {
    fn from(g: &GlobalConfig) -> Self {
        Self {
            app_id: g.teams_app_id.trim().to_string(),
            tenant_id: g.teams_tenant_id.trim().to_string(),
            allowed_tenants: g.teams_allowed_tenants.clone(),
            issuers: g.teams_issuers.clone(),
        }
    }
}

impl TeamsSettings {
    /// 實際允許的租戶（去空白）；清單空時用自己的租戶。
    pub fn allowed(&self) -> Vec<String> {
        let v: Vec<String> = self.allowed_tenants.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        if v.is_empty() && !self.tenant_id.trim().is_empty() { vec![self.tenant_id.trim().to_string()] } else { v }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundOutcome {
    /// 新的提問：宿主接著建立項目（白名單、未知寄件者、前情等）。
    Accepted(TeamsInbound),
    /// 同一個 activity id 已處理過（Teams 重送）。
    Duplicate(String),
    /// 驗證通過但不開題（非 message、空文字、群組聊天…）。
    Ignored(Skip),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    NotConfigured,
    BadRequest(String),
    Unauthorized(AuthError),
    TenantNotAllowed(String),
    Storage(String),
}

impl Rejection {
    /// 宿主要回的 HTTP 狀態碼。
    pub fn http_status(&self) -> u16 {
        match self {
            Rejection::NotConfigured => 503,
            Rejection::BadRequest(_) => 400,
            Rejection::Unauthorized(_) => 401,
            Rejection::TenantNotAllowed(_) => 403,
            Rejection::Storage(_) => 500,
        }
    }
    /// 可寫進日誌與狀態畫面的原因（不含 token）。
    pub fn reason(&self) -> String {
        match self {
            Rejection::NotConfigured => "尚未設定 Teams Bot 的 App ID".into(),
            Rejection::BadRequest(d) => format!("請求格式錯誤：{d}"),
            Rejection::Unauthorized(e) => e.reason(),
            Rejection::TenantNotAllowed(t) => format!("租戶 {t} 不在允許清單"),
            Rejection::Storage(d) => format!("資料庫錯誤：{d}"),
        }
    }
}

/// 單一 Bot 的舊入口：等同 `handle_inbound_multi` 只有 default 一個 Bot。
pub async fn handle_inbound(
    pool: &SqlitePool,
    auth_header: Option<&str>,
    body: &[u8],
    s: &TeamsSettings,
    keys: &dyn KeySource,
    now: i64,
) -> Result<InboundOutcome, Rejection> {
    let bots = if s.app_id.trim().is_empty() {
        Vec::new()
    } else {
        vec![BotSettings { bot: DEFAULT_BOT.into(), app_id: s.app_id.clone(), tenant_id: s.tenant_id.clone() }]
    };
    handle_inbound_multi(pool, auth_header, body, &bots, &s.allowed_tenants, &s.issuers, keys, now).await
}

/// 一個 Bot 在入站時用到的設定（來自 `teams_bots::active`）。
#[derive(Debug, Clone, Default)]
pub struct BotSettings {
    pub bot: String,
    pub app_id: String,
    pub tenant_id: String,
}

/// 取代 `handle_inbound` 的宿主入口：依 aud 找 Bot → 用該 Bot 的 App ID 驗證 → 租戶 → 去重 → 解析。
/// 找 Bot 用的 aud 是未驗簽讀出的，只用來挑人；真正的驗證（簽章、issuer、audience…）仍完整跑一遍。
/// aud 對不到任何 Bot → 401 `BadAudience`（只帶請求自己的 aud，不洩漏有哪些 Bot）。
/// 租戶：允許清單空時只允許該 Bot 自己的租戶。去重鍵：default 為 "<conv>|<id>"（舊資料相容），其他為 "<bot>|<conv>|<id>"。
pub async fn handle_inbound_multi(
    pool: &SqlitePool,
    auth_header: Option<&str>,
    body: &[u8],
    bots: &[BotSettings],
    allowed_tenants: &[String],
    issuers: &[String],
    keys: &dyn KeySource,
    now: i64,
) -> Result<InboundOutcome, Rejection> {
    let reject = |r: Rejection| {
        log::warn!("Teams 入站被拒（HTTP {}）：{}", r.http_status(), r.reason());
        r
    };
    let usable: Vec<&BotSettings> = bots.iter().filter(|b| !b.app_id.trim().is_empty()).collect();
    if usable.is_empty() {
        return Err(reject(Rejection::NotConfigured));
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| reject(Rejection::BadRequest("不是 JSON".into())))?;
    let service_url = v.get("serviceUrl").and_then(Value::as_str).filter(|u| !u.trim().is_empty()).ok_or_else(|| reject(Rejection::BadRequest("缺少 serviceUrl".into())))?;

    let auds = teams_auth::peek_audience(auth_header);
    let bot = match auds.iter().find_map(|a| usable.iter().find(|b| b.app_id.trim().eq_ignore_ascii_case(a.trim()))) {
        Some(b) => *b,
        // 沒讀到 aud（沒標頭、不是 Bearer、壞 JWT）：照單 Bot 的老路驗一次，拿到精確的錯誤原因。
        None if auds.is_empty() => usable[0],
        None => return Err(reject(Rejection::Unauthorized(AuthError::BadAudience(auds.join(","))))),
    };
    teams_auth::verify(auth_header, service_url, &AuthSettings::new(&bot.app_id, issuers), keys, now).await.map_err(|e| reject(Rejection::Unauthorized(e)))?;

    let tenant = v
        .pointer("/channelData/tenant/id")
        .or_else(|| v.pointer("/conversation/tenantId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let allowed = TeamsSettings { tenant_id: bot.tenant_id.clone(), allowed_tenants: allowed_tenants.to_vec(), ..TeamsSettings::default() }.allowed();
    if !allowed.iter().any(|t| t.eq_ignore_ascii_case(tenant)) {
        return Err(reject(Rejection::TenantNotAllowed(tenant.to_string())));
    }

    // 驗證通過才記（核准卡片要知道送到哪個頻道、私訊誰）；記不到不影響收訊。
    let bot_key = if bot.bot.trim().is_empty() { DEFAULT_BOT } else { bot.bot.trim() };
    if let Err(e) = crate::teams_directory::record(pool, bot_key, &v, now).await {
        log::warn!("Teams 頻道／人員紀錄失敗：{e}");
    }
    if let Some(id) = v.get("id").and_then(Value::as_str).map(str::trim).filter(|i| !i.is_empty()) {
        // activity id 只在對話內唯一（頻道裡是毫秒時間戳），去重鍵帶上對話 id；非 default 的 Bot 再加 Bot id 前綴。
        let conv = v.pointer("/conversation/id").and_then(Value::as_str).unwrap_or_default().trim();
        let bot_id = if bot.bot.trim().is_empty() { DEFAULT_BOT } else { bot.bot.trim() };
        let key = if bot_id == DEFAULT_BOT { format!("{conv}|{id}") } else { format!("{bot_id}|{conv}|{id}") };
        let first = teams_store::mark_seen(pool, &key, now).await.map_err(|e| reject(Rejection::Storage(e.to_string())))?;
        if !first {
            log::info!("Teams activity {id} 重送，略過");
            return Ok(InboundOutcome::Duplicate(id.to_string()));
        }
    }
    match teams_source::parse_activity(&v, &bot.app_id) {
        Ok(mut m) => {
            m.bot = if bot.bot.trim().is_empty() { DEFAULT_BOT.into() } else { bot.bot.trim().to_string() };
            Ok(InboundOutcome::Accepted(m))
        }
        Err(skip) => {
            log::debug!("Teams activity 不開題：{}", skip.reason());
            Ok(InboundOutcome::Ignored(skip))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams_auth::testkit::{jwk, sign, KEY_A, KEY_B};
    use crate::teams_auth::{StaticKeys, DEFAULT_ISSUER};
    use crate::teams_source::TeamsKind;
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;

    const APP: &str = "app-1";
    const SVC: &str = "https://smba.trafficmanager.net/amer/";
    const NOW: i64 = 1_800_000_000;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        teams_store::init(&p).await.unwrap();
        p
    }
    fn settings() -> TeamsSettings {
        TeamsSettings::from(&GlobalConfig { teams_app_id: APP.into(), teams_tenant_id: "tid-1".into(), ..GlobalConfig::default() })
    }
    fn keys() -> StaticKeys {
        StaticKeys(vec![jwk(KEY_A, "k")])
    }
    fn auth(key: &str, svc: &str) -> String {
        let t = sign(key, &json!({"alg":"RS256","kid":"k"}), &json!({"iss": DEFAULT_ISSUER, "aud": APP, "exp": NOW + 600, "nbf": NOW - 5, "serviceurl": svc}));
        format!("Bearer {t}")
    }
    fn activity(id: &str, tenant: &str) -> Vec<u8> {
        json!({
            "type": "message", "id": id, "serviceUrl": SVC, "channelId": "msteams",
            "from": { "id": "29:x", "name": "Larry", "aadObjectId": "aad-1" },
            "conversation": { "conversationType": "channel", "id": "19:c@thread.skype;messageid=1", "tenantId": tenant },
            "recipient": { "id": format!("28:{APP}"), "name": "Bot" },
            "text": "<at>Bot</at> 打不開",
            "entities": [{ "type": "mention", "mentioned": { "id": format!("28:{APP}") }, "text": "<at>Bot</at>" }],
            "channelData": { "channel": { "id": "19:c@thread.skype" }, "team": { "id": "19:t@thread.skype" }, "tenant": { "id": tenant } }
        })
        .to_string()
        .into_bytes()
    }

    #[tokio::test]
    async fn a_verified_message_is_accepted_once_and_a_redelivery_is_a_duplicate() {
        let p = pool().await;
        let h = auth(KEY_A, SVC);
        let got = handle_inbound(&p, Some(&h), &activity("a1", "tid-1"), &settings(), &keys(), NOW).await.unwrap();
        let InboundOutcome::Accepted(m) = got else { panic!("{got:?}") };
        assert_eq!((m.kind, m.text.as_str(), m.address().as_str()), (TeamsKind::Channel, "打不開", "teams:aad-1"));
        assert_eq!(
            handle_inbound(&p, Some(&h), &activity("a1", "tid-1"), &settings(), &keys(), NOW).await.unwrap(),
            InboundOutcome::Duplicate("a1".into())
        );
    }

    /// 頻道的 activity id 是毫秒時間戳，只在對話內唯一：別的對話同一個 id 不是重送。
    #[tokio::test]
    async fn the_same_activity_id_in_another_conversation_is_not_a_duplicate() {
        let p = pool().await;
        let h = auth(KEY_A, SVC);
        assert!(matches!(handle_inbound(&p, Some(&h), &activity("1700000000000", "tid-1"), &settings(), &keys(), NOW).await.unwrap(), InboundOutcome::Accepted(_)));
        let mut other: Value = serde_json::from_slice(&activity("1700000000000", "tid-1")).unwrap();
        other["conversation"]["id"] = json!("19:other@thread.skype;messageid=9");
        let got = handle_inbound(&p, Some(&h), other.to_string().as_bytes(), &settings(), &keys(), NOW).await.unwrap();
        assert!(matches!(got, InboundOutcome::Accepted(_)), "{got:?}");
    }

    #[tokio::test]
    async fn an_unauthenticated_request_is_rejected_with_401_and_does_not_consume_the_activity_id() {
        let p = pool().await;
        let r = handle_inbound(&p, Some(&auth(KEY_B, SVC)), &activity("a1", "tid-1"), &settings(), &keys(), NOW).await.unwrap_err();
        assert_eq!((r.http_status(), r.clone()), (401, Rejection::Unauthorized(AuthError::BadSignature)));
        let r = handle_inbound(&p, None, &activity("a1", "tid-1"), &settings(), &keys(), NOW).await.unwrap_err();
        assert_eq!(r, Rejection::Unauthorized(AuthError::MissingHeader));
        let ok = handle_inbound(&p, Some(&auth(KEY_A, SVC)), &activity("a1", "tid-1"), &settings(), &keys(), NOW).await.unwrap();
        assert!(matches!(ok, InboundOutcome::Accepted(_)), "被拒的偽造請求不可佔用 activity id：{ok:?}");
    }

    #[tokio::test]
    async fn the_token_service_url_is_checked_against_the_body() {
        let p = pool().await;
        let r = handle_inbound(&p, Some(&auth(KEY_A, "https://evil.example.com/")), &activity("a1", "tid-1"), &settings(), &keys(), NOW).await.unwrap_err();
        assert!(matches!(r, Rejection::Unauthorized(AuthError::ServiceUrlMismatch { .. })), "{r:?}");
    }

    #[tokio::test]
    async fn only_allowed_tenants_get_through() {
        let p = pool().await;
        let h = auth(KEY_A, SVC);
        let r = handle_inbound(&p, Some(&h), &activity("a1", "other-tenant"), &settings(), &keys(), NOW).await.unwrap_err();
        assert_eq!((r.http_status(), r), (403, Rejection::TenantNotAllowed("other-tenant".into())));
        let s = TeamsSettings { allowed_tenants: vec!["tid-1".into(), " other-tenant ".into()], ..settings() };
        assert!(matches!(handle_inbound(&p, Some(&h), &activity("a2", "other-tenant"), &s, &keys(), NOW).await.unwrap(), InboundOutcome::Accepted(_)));
    }

    #[tokio::test]
    async fn non_messages_are_ignored_after_verification() {
        let p = pool().await;
        let mut v: Value = serde_json::from_slice(&activity("u1", "tid-1")).unwrap();
        v["type"] = json!("conversationUpdate");
        let got = handle_inbound(&p, Some(&auth(KEY_A, SVC)), v.to_string().as_bytes(), &settings(), &keys(), NOW).await.unwrap();
        assert_eq!(got, InboundOutcome::Ignored(Skip::NotMessage("conversationUpdate".into())));
    }

    #[tokio::test]
    async fn a_bad_body_or_missing_configuration_is_rejected_before_anything_else() {
        let p = pool().await;
        let h = auth(KEY_A, SVC);
        let r = handle_inbound(&p, Some(&h), b"not json", &settings(), &keys(), NOW).await.unwrap_err();
        assert_eq!(r.http_status(), 400);
        let r = handle_inbound(&p, Some(&h), b"{\"type\":\"message\"}", &settings(), &keys(), NOW).await.unwrap_err();
        assert_eq!(r.http_status(), 400, "缺 serviceUrl");
        let r = handle_inbound(&p, Some(&h), &activity("a1", "tid-1"), &TeamsSettings::default(), &keys(), NOW).await.unwrap_err();
        assert_eq!((r.http_status(), r), (503, Rejection::NotConfigured));
    }

    // ───────── 多 Bot ─────────

    fn bots() -> Vec<BotSettings> {
        vec![
            BotSettings { bot: "default".into(), app_id: "app-a".into(), tenant_id: "tid-a".into() },
            BotSettings { bot: "b2".into(), app_id: "app-b".into(), tenant_id: "tid-b".into() },
        ]
    }
    fn auth_aud(key: &str, aud: &str) -> String {
        let t = sign(key, &json!({"alg":"RS256","kid":"k"}), &json!({"iss": DEFAULT_ISSUER, "aud": aud, "exp": NOW + 600, "nbf": NOW - 5, "serviceurl": SVC}));
        format!("Bearer {t}")
    }
    /// 收件人（recipient／mention）是 `app` 的活動。
    fn activity_to(app: &str, id: &str, tenant: &str) -> Vec<u8> {
        let mut v: Value = serde_json::from_slice(&activity(id, tenant)).unwrap();
        v["recipient"]["id"] = json!(format!("28:{app}"));
        v["entities"][0]["mentioned"]["id"] = json!(format!("28:{app}"));
        v.to_string().into_bytes()
    }
    async fn multi(p: &SqlitePool, h: Option<&str>, body: &[u8], bots: &[BotSettings], keys: &StaticKeys) -> Result<InboundOutcome, Rejection> {
        handle_inbound_multi(p, h, body, bots, &[], &[], keys, NOW).await
    }

    #[tokio::test]
    async fn two_bots_each_get_their_own_messages() {
        let p = pool().await;
        let k = keys();
        let a = multi(&p, Some(&auth_aud(KEY_A, "app-a")), &activity_to("app-a", "m1", "tid-a"), &bots(), &k).await.unwrap();
        let InboundOutcome::Accepted(ma) = a else { panic!("{a:?}") };
        assert_eq!((ma.bot.as_str(), ma.text.as_str()), ("default", "打不開"));
        let b = multi(&p, Some(&auth_aud(KEY_A, "app-b")), &activity_to("app-b", "m2", "tid-b"), &bots(), &k).await.unwrap();
        let InboundOutcome::Accepted(mb) = b else { panic!("{b:?}") };
        assert_eq!((mb.bot.as_str(), mb.text.as_str()), ("b2", "打不開"), "recipient 是 28:app-b 時 mention 才算在叫這個 Bot");
        // 反例：發給 app-b 的活動卻 mention 了別人（28:app-a）→ 用 app-b 解析時那不是在叫自己，@ 要保留。
        let mut v: Value = serde_json::from_slice(&activity_to("app-b", "m3", "tid-b")).unwrap();
        v["entities"][0]["mentioned"]["id"] = json!("28:app-a");
        let other = multi(&p, Some(&auth_aud(KEY_A, "app-b")), v.to_string().as_bytes(), &bots(), &k).await.unwrap();
        let InboundOutcome::Accepted(mo) = other else { panic!("{other:?}") };
        assert!(mo.text.contains("Bot"), "{:?}", mo.text);
    }

    #[tokio::test]
    async fn an_audience_that_is_no_bot_is_401_and_does_not_reveal_the_bots() {
        let p = pool().await;
        let r = multi(&p, Some(&auth_aud(KEY_A, "app-x")), &activity_to("app-x", "m1", "tid-a"), &bots(), &keys()).await.unwrap_err();
        assert_eq!((r.http_status(), matches!(r, Rejection::Unauthorized(AuthError::BadAudience(_)))), (401, true), "{r:?}");
        let text = format!("{} {r:?}", r.reason());
        assert!(!text.contains("app-a") && !text.contains("app-b"), "不可洩漏 Bot 的 App ID：{text}");
        // 沒有 Authorization 標頭 → 也是 401（沒有 aud 可挑）。
        let r = multi(&p, None, &activity_to("app-a", "m1", "tid-a"), &bots(), &keys()).await.unwrap_err();
        assert_eq!(r.http_status(), 401);
    }

    #[tokio::test]
    async fn the_audience_picks_the_bot_but_the_signature_must_still_verify() {
        let p = pool().await;
        // aud 是 app-b，但用 KEY_B 簽，金鑰集只有 KEY_A。
        let r = multi(&p, Some(&auth_aud(KEY_B, "app-b")), &activity_to("app-b", "m1", "tid-b"), &bots(), &keys()).await.unwrap_err();
        assert_eq!(r, Rejection::Unauthorized(AuthError::BadSignature));
        // 同一個偽造請求沒有佔用 activity id。
        let ok = multi(&p, Some(&auth_aud(KEY_A, "app-b")), &activity_to("app-b", "m1", "tid-b"), &bots(), &keys()).await.unwrap();
        assert!(matches!(ok, InboundOutcome::Accepted(_)), "{ok:?}");
    }

    #[tokio::test]
    async fn a_disabled_or_unconfigured_bot_gets_401() {
        let p = pool().await;
        let only_a = &bots()[..1];
        let r = multi(&p, Some(&auth_aud(KEY_A, "app-b")), &activity_to("app-b", "m1", "tid-b"), only_a, &keys()).await.unwrap_err();
        assert_eq!(r.http_status(), 401, "{r:?}");
        // bots 空 → 未設定。
        let r = multi(&p, Some(&auth_aud(KEY_A, "app-a")), &activity_to("app-a", "m1", "tid-a"), &[], &keys()).await.unwrap_err();
        assert_eq!(r, Rejection::NotConfigured);
    }

    #[tokio::test]
    async fn tenant_rules_follow_each_bot() {
        let p = pool().await;
        let k = keys();
        let ok_a = multi(&p, Some(&auth_aud(KEY_A, "app-a")), &activity_to("app-a", "t1", "tid-a"), &bots(), &k).await.unwrap();
        assert!(matches!(ok_a, InboundOutcome::Accepted(_)), "{ok_a:?}");
        let ok_b = multi(&p, Some(&auth_aud(KEY_A, "app-b")), &activity_to("app-b", "t2", "tid-b"), &bots(), &k).await.unwrap();
        assert!(matches!(ok_b, InboundOutcome::Accepted(_)), "{ok_b:?}");
        // A 的 token 帶 B 的租戶 → 403（允許清單空時只允許 Bot 自己的租戶）。
        let r = multi(&p, Some(&auth_aud(KEY_A, "app-a")), &activity_to("app-a", "t3", "tid-b"), &bots(), &k).await.unwrap_err();
        assert_eq!((r.http_status(), r), (403, Rejection::TenantNotAllowed("tid-b".into())));
        // 有明確允許清單時，照清單（全域一份）。
        let allow = vec!["tid-b".to_string()];
        let ok = handle_inbound_multi(&p, Some(&auth_aud(KEY_A, "app-a")), &activity_to("app-a", "t4", "tid-b"), &bots(), &allow, &[], &k, NOW).await.unwrap();
        assert!(matches!(ok, InboundOutcome::Accepted(_)), "{ok:?}");
    }

    #[tokio::test]
    async fn the_same_activity_id_in_two_bots_is_not_a_duplicate() {
        let p = pool().await;
        let k = keys();
        let ha = auth_aud(KEY_A, "app-a");
        let hb = auth_aud(KEY_A, "app-b");
        assert!(matches!(multi(&p, Some(&ha), &activity_to("app-a", "same", "tid-a"), &bots(), &k).await.unwrap(), InboundOutcome::Accepted(_)));
        assert!(matches!(multi(&p, Some(&hb), &activity_to("app-b", "same", "tid-b"), &bots(), &k).await.unwrap(), InboundOutcome::Accepted(_)), "不同 Bot 的同一個 id 不互相擋");
        // 同一個 Bot 重送仍是重複。
        assert_eq!(multi(&p, Some(&hb), &activity_to("app-b", "same", "tid-b"), &bots(), &k).await.unwrap(), InboundOutcome::Duplicate("same".into()));
        // 去重鍵格式：default 是舊的 "<conv>|<id>"，其他是 "<bot>|<conv>|<id>"。
        let conv = "19:c@thread.skype;messageid=1";
        for key in [format!("{conv}|same"), format!("b2|{conv}|same")] {
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM teams_seen WHERE activity_id = ?").bind(&key).fetch_one(&p).await.unwrap();
            assert_eq!(n, 1, "{key}");
        }
    }

    /// 舊資料庫的 teams_seen 只有 "<conv>|<id>"：升級後 default 的重送仍要擋得住。
    #[tokio::test]
    async fn the_default_bot_dedups_against_rows_written_by_the_old_version() {
        let p = pool().await;
        let conv = "19:c@thread.skype;messageid=1";
        assert!(teams_store::mark_seen(&p, &format!("{conv}|old1"), NOW).await.unwrap());
        let got = multi(&p, Some(&auth_aud(KEY_A, "app-a")), &activity_to("app-a", "old1", "tid-a"), &bots(), &keys()).await.unwrap();
        assert_eq!(got, InboundOutcome::Duplicate("old1".into()));
    }

    #[tokio::test]
    async fn the_single_bot_wrapper_still_tags_the_message_as_default() {
        let p = pool().await;
        let got = handle_inbound(&p, Some(&auth(KEY_A, SVC)), &activity("w1", "tid-1"), &settings(), &keys(), NOW).await.unwrap();
        let InboundOutcome::Accepted(m) = got else { panic!("{got:?}") };
        assert_eq!(m.bot, "default");
    }
}
