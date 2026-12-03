//! 取得 Graph access token 的抽象，以及 Microsoft 登入錯誤的結構化分類。
//!
//! 分類依 token 端點回應 JSON 的 `error` 欄位（官方：`error_description` 不可拿來判斷），
//! AADSTS 數字碼（`error_codes`）只供記錄與顯示。對照表見
//! docs/superpowers/specs/teams-bot-protocol-notes.md「5. Refresh token 換新、有效期與失效」。
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;

use crate::auth::{self, Endpoints};

/// Microsoft 登入端點回的錯誤內容（不含任何 token）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OAuthDetail {
    pub status: u16,
    /// JSON `error`（例如 `invalid_grant`）；回應不是 JSON 時為空字串。
    pub error: String,
    /// AADSTS 數字碼，只供診斷。
    pub error_codes: Vec<i64>,
    /// 給人看的說明（`error_description`，沒有就用 `error` 或原始內容），已截到 300 字。
    pub description: String,
}

impl fmt::Display for OAuthDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Microsoft 登入失敗（HTTP {}）：{}", self.status, self.description)
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AuthError {
    /// 沒有保存的 refresh token。
    #[error("尚未登入 Microsoft，請先登入")]
    NotSignedIn,
    /// refresh token 不能再用（撤銷、閒置過期、登入頻率、需 MFA、未同意…），要重新登入。
    #[error("{0}")]
    NeedsLogin(OAuthDetail),
    /// App 註冊或設定錯（client id／租用戶／未開「允許公用用戶端流程」）。
    #[error("{0}")]
    Config(OAuthDetail),
    /// 裝置代碼登入：使用者拒絕。
    #[error("{0}")]
    Declined(OAuthDetail),
    /// 裝置代碼登入：代碼已過期。
    #[error("{0}")]
    Expired(OAuthDetail),
    /// 裝置代碼登入：端點不認得 device_code。
    #[error("{0}")]
    BadVerificationCode(OAuthDetail),
    /// 網路、5xx、429、temporarily_unavailable／server_error：稍後重試，**不可**清掉 token。
    #[error("{0}")]
    Transient(String),
    /// 保存 refresh token 的地方（keyring、祕密檔）讀寫失敗。
    #[error("{0}")]
    Store(String),
    /// 其他（例如成功回應格式不對）。
    #[error("{0}")]
    Other(String),
}

impl AuthError {
    /// 保存的 refresh token 已確定不能再用，應該刪掉（暫時性錯誤與設定錯誤都不刪）。
    pub fn clears_stored_token(&self) -> bool {
        matches!(self, AuthError::NeedsLogin(_))
    }
}

fn truncate(s: &str) -> String {
    s.chars().take(300).collect()
}

/// 解析 token／devicecode 端點的錯誤回應。回傳 (`error` 欄位, 細節)。
pub(crate) fn parse_error(status: u16, body: &str) -> OAuthDetail {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let error = v["error"].as_str().unwrap_or_default().to_string();
    let error_codes = v["error_codes"]
        .as_array()
        .map(|a| a.iter().filter_map(|c| c.as_i64()).collect())
        .unwrap_or_default();
    let description = v["error_description"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .map(truncate)
        .unwrap_or_else(|| truncate(body));
    OAuthDetail { status, error, error_codes, description }
}

/// 一般（非裝置代碼輪詢專屬）的錯誤分類。
pub(crate) fn classify(detail: OAuthDetail) -> AuthError {
    match detail.error.as_str() {
        "temporarily_unavailable" | "server_error" => AuthError::Transient(detail.to_string()),
        "invalid_client" | "unauthorized_client" => AuthError::Config(detail),
        "" if detail.status >= 500 || detail.status == 429 => AuthError::Transient(detail.to_string()),
        _ => AuthError::NeedsLogin(detail),
    }
}

/// 提供 Graph 用的 access token。桌面版以 keyring 保存的 refresh token 實作，server 以祕密檔實作。
#[async_trait]
pub trait TokenProvider: Send + Sync {
    async fn access_token(&self) -> Result<String, AuthError>;

    /// Graph 對 `rejected` 這把 token 回了 401。回 true 表示可能換得到新的，呼叫端會重試一次。
    async fn invalidate(&self, _rejected: &str) -> bool {
        false
    }
}

/// 固定一把 token（不會換新；401 不重試）。
pub struct StaticToken(pub String);

#[async_trait]
impl TokenProvider for StaticToken {
    async fn access_token(&self) -> Result<String, AuthError> {
        Ok(self.0.clone())
    }
}

/// 保存 refresh token 的地方。換新後 Microsoft 會給新的 refresh token，要覆寫保存。
pub trait RefreshTokenStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, String>;
    fn save(&self, refresh_token: &str) -> Result<(), String>;
}

impl<T: RefreshTokenStore + ?Sized> RefreshTokenStore for Arc<T> {
    fn load(&self) -> Result<Option<String>, String> {
        (**self).load()
    }
    fn save(&self, refresh_token: &str) -> Result<(), String> {
        (**self).save(refresh_token)
    }
}

/// 用保存的 refresh token 換 access token，並快取到被 401 為止。
/// 同時只有一個換新在跑（鎖住快取），避免並行請求同時 401 時各自換一次。
/// 換新失敗不會自動刪掉保存的 token：要不要刪由呼叫端依 `AuthError::clears_stored_token` 決定。
pub struct RefreshingTokenProvider<S> {
    endpoints: Endpoints,
    tenant: String,
    client_id: String,
    scope: String,
    store: S,
    cached: tokio::sync::Mutex<Option<String>>,
}

impl<S: RefreshTokenStore> RefreshingTokenProvider<S> {
    pub fn new(endpoints: Endpoints, tenant: &str, client_id: &str, scope: &str, store: S) -> Self {
        Self {
            endpoints,
            tenant: tenant.to_string(),
            client_id: client_id.to_string(),
            scope: scope.to_string(),
            store,
            cached: tokio::sync::Mutex::new(None),
        }
    }
}

#[async_trait]
impl<S: RefreshTokenStore> TokenProvider for RefreshingTokenProvider<S> {
    async fn access_token(&self) -> Result<String, AuthError> {
        let mut cached = self.cached.lock().await;
        if let Some(t) = cached.as_ref() {
            return Ok(t.clone());
        }
        let rt = self.store.load().map_err(AuthError::Store)?.ok_or(AuthError::NotSignedIn)?;
        let tokens = auth::refresh(&self.endpoints, &self.tenant, &self.client_id, &rt, &self.scope).await?;
        if let Some(new_rt) = tokens.refresh.as_deref() {
            self.store.save(new_rt).map_err(AuthError::Store)?;
        }
        *cached = Some(tokens.access.clone());
        Ok(tokens.access)
    }

    async fn invalidate(&self, rejected: &str) -> bool {
        let mut cached = self.cached.lock().await;
        if cached.as_deref() == Some(rejected) {
            *cached = None;
        }
        true
    }
}
