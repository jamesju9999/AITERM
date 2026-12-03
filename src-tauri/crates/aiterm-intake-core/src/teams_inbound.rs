//! Teams 入站的組合流程：驗證 → 租戶 → 去重 → 解析。宿主（桌面／server 的 webhook）呼叫這一個函式，
//! 依結果回 HTTP 狀態碼（成功一律先回 200 再非同步建立項目）；「建立問題項目」由宿主接續處理。
use crate::config::GlobalConfig;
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

/// 驗證 → 租戶 → 去重 → 解析。被拒的請求（含驗證失敗）不會寫入去重表，避免偽造請求佔用 activity id。
/// 拒絕原因會寫日誌（不含 token），宿主也可以把 `reason()` 顯示在狀態畫面。
pub async fn handle_inbound(
    pool: &SqlitePool,
    auth_header: Option<&str>,
    body: &[u8],
    s: &TeamsSettings,
    keys: &dyn KeySource,
    now: i64,
) -> Result<InboundOutcome, Rejection> {
    let reject = |r: Rejection| {
        log::warn!("Teams 入站被拒（HTTP {}）：{}", r.http_status(), r.reason());
        r
    };
    if s.app_id.trim().is_empty() {
        return Err(reject(Rejection::NotConfigured));
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| reject(Rejection::BadRequest("不是 JSON".into())))?;
    let service_url = v.get("serviceUrl").and_then(Value::as_str).filter(|u| !u.trim().is_empty()).ok_or_else(|| reject(Rejection::BadRequest("缺少 serviceUrl".into())))?;
    teams_auth::verify(auth_header, service_url, &AuthSettings::new(&s.app_id, &s.issuers), keys, now).await.map_err(|e| reject(Rejection::Unauthorized(e)))?;

    let tenant = v
        .pointer("/channelData/tenant/id")
        .or_else(|| v.pointer("/conversation/tenantId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if !s.allowed().iter().any(|t| t.eq_ignore_ascii_case(tenant)) {
        return Err(reject(Rejection::TenantNotAllowed(tenant.to_string())));
    }

    if let Some(id) = v.get("id").and_then(Value::as_str).map(str::trim).filter(|i| !i.is_empty()) {
        // activity id 只在對話內唯一（頻道裡是毫秒時間戳），去重鍵帶上對話 id。
        let conv = v.pointer("/conversation/id").and_then(Value::as_str).unwrap_or_default().trim();
        let first = teams_store::mark_seen(pool, &format!("{conv}|{id}"), now).await.map_err(|e| reject(Rejection::Storage(e.to_string())))?;
        if !first {
            log::info!("Teams activity {id} 重送，略過");
            return Ok(InboundOutcome::Duplicate(id.to_string()));
        }
    }
    match teams_source::parse_activity(&v, &s.app_id) {
        Ok(m) => Ok(InboundOutcome::Accepted(m)),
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
}
