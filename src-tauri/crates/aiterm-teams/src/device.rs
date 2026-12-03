//! OAuth 2.0 裝置代碼登入（RFC 8628／Microsoft identity platform）的純協定層。
//! server 開不了瀏覽器：取得 `user_code` 與驗證網址給管理員，背景輪詢 token 端點直到完成。
//! 端點、參數、錯誤處理的出處見 docs/superpowers/specs/teams-bot-protocol-notes.md「裝置代碼登入」。
//! 只依 JSON `error` 分流；AADSTS 碼只記錄。`device_code` 與 token 不進錯誤訊息、不進日誌、不進 Debug。
use std::fmt;
use std::time::Duration;

use aiterm_ai_oauth::Tokens;
use async_trait::async_trait;
use serde::Deserialize;

use crate::auth::{parse_tokens, post_form, token_url, Endpoints};
use crate::token::{classify, parse_error, AuthError, OAuthDetail};

pub const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// RFC 8628 §3.5：收到 `slow_down` 後，之後每次間隔都加 5 秒。
pub const SLOW_DOWN_STEP_SECS: u64 = 5;

fn default_interval() -> u64 {
    5
}

/// `/devicecode` 的回應。`device_code` 只給輪詢用，不可回傳給前端或寫進日誌。
#[derive(Clone, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    /// 使用者要開的網址（以回應值為準，不寫死）。Microsoft 不提供 `verification_uri_complete`。
    pub verification_uri: String,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
    #[serde(default)]
    pub message: String,
}

impl fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceCode")
            .field("device_code", &"<redacted>")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

/// 單次輪詢的結果。
pub enum PollStep {
    /// `authorization_pending`：使用者還沒完成。
    Pending,
    /// `slow_down`：之後的間隔要加 5 秒。
    SlowDown,
    /// 登入完成（保證帶 refresh token）。
    Done(Tokens),
}

impl fmt::Debug for PollStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PollStep::Pending => f.write_str("Pending"),
            PollStep::SlowDown => f.write_str("SlowDown"),
            PollStep::Done(_) => f.write_str("Done(<tokens redacted>)"),
        }
    }
}

/// 可注入的等待（測試用假的，不真的等）。
#[async_trait]
pub trait Sleeper: Send + Sync {
    async fn sleep(&self, d: Duration);
}

pub struct TokioSleeper;

#[async_trait]
impl Sleeper for TokioSleeper {
    async fn sleep(&self, d: Duration) {
        tokio::time::sleep(d).await
    }
}

/// 取得裝置代碼。只在使用者表示要登入時呼叫。
pub async fn start_device_login(ep: &Endpoints, tenant: &str, client_id: &str, scope: &str) -> Result<DeviceCode, AuthError> {
    let url = format!("{}/{tenant}/oauth2/v2.0/devicecode", ep.authority);
    let (status, body) = post_form(&url, &[("client_id", client_id), ("scope", scope)]).await?;
    if !(200..300).contains(&status) {
        let detail = parse_error(status, &body);
        log::warn!("Microsoft devicecode 端點回 HTTP {status}，error={}，AADSTS={:?}", detail.error, detail.error_codes);
        return Err(classify(detail));
    }
    serde_json::from_str(&body).map_err(|e| AuthError::Other(format!("裝置代碼回應格式錯誤：{e}")))
}

/// 輪詢 token 端點一次。
pub async fn poll_device_login_once(ep: &Endpoints, tenant: &str, client_id: &str, device_code: &str) -> Result<PollStep, AuthError> {
    let (status, body) = post_form(
        &token_url(ep, tenant),
        &[("grant_type", DEVICE_CODE_GRANT), ("client_id", client_id), ("device_code", device_code)],
    )
    .await?;
    if (200..300).contains(&status) {
        let tokens = parse_tokens(&body)?;
        if tokens.refresh.is_none() {
            return Err(AuthError::Other(
                "Microsoft 沒有回傳 refresh token（請確認 scope 含 offline_access）".to_string(),
            ));
        }
        return Ok(PollStep::Done(tokens));
    }
    // 錯誤的 HTTP 狀態碼官方未寫明，只看 body 的 `error`。
    let detail = parse_error(status, &body);
    match detail.error.as_str() {
        "authorization_pending" => Ok(PollStep::Pending),
        "slow_down" => Ok(PollStep::SlowDown),
        other => {
            log::warn!("裝置代碼登入輪詢失敗：HTTP {status}，error={other}，AADSTS={:?}", detail.error_codes);
            Err(match other {
                "authorization_declined" => AuthError::Declined(detail),
                "expired_token" => AuthError::Expired(detail),
                "bad_verification_code" => AuthError::BadVerificationCode(detail),
                _ => classify(detail),
            })
        }
    }
}

/// 輪詢直到完成、被拒、過期或遇到非暫時性錯誤。
/// 每次輪詢前先等 `interval`（含累加的 slow_down）；累計等待超過 `expires_in` 就主動停止，不再打端點。
/// 暫時性錯誤（網路、5xx）在期限內繼續輪詢，不放棄這次登入。
pub async fn poll_device_login(
    ep: &Endpoints,
    tenant: &str,
    client_id: &str,
    code: &DeviceCode,
    sleeper: &dyn Sleeper,
) -> Result<Tokens, AuthError> {
    let mut interval = code.interval.max(1);
    let mut waited = 0u64;
    loop {
        if waited + interval > code.expires_in {
            return Err(AuthError::Expired(OAuthDetail {
                status: 0,
                error: "expired_token".to_string(),
                error_codes: Vec::new(),
                description: "裝置代碼已過期，請重新取得代碼".to_string(),
            }));
        }
        sleeper.sleep(Duration::from_secs(interval)).await;
        waited += interval;
        match poll_device_login_once(ep, tenant, client_id, &code.device_code).await {
            Ok(PollStep::Done(t)) => return Ok(t),
            Ok(PollStep::Pending) => {}
            Ok(PollStep::SlowDown) => interval += SLOW_DOWN_STEP_SECS,
            Err(AuthError::Transient(e)) => log::warn!("裝置代碼登入輪詢暫時失敗，稍後再試：{e}"),
            Err(e) => return Err(e),
        }
    }
}
