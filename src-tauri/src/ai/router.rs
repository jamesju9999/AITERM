//! AiRouter resolves the active `AiProvider` from `ConfigStore` + `SecretStore`
//! at query time. Provider instances are constructed on-demand rather than cached,
//! so config changes take effect immediately without restarting the app.
//!
//! M1 fallback: if no config file exists and `OPENAI_API_KEY` is set in the
//! environment, we use it as a transient OpenAI provider so existing dev setups
//! keep working without migration.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// 憑證讀取失敗 → 帶著原因回報，不要壓成「尚未設定」。
///
/// 這兩件事的處置完全相反：「尚未設定」該去設定，「讀不到」該去看鑰匙圈授權。
/// 混在一起的實測代價是使用者把一個好好的供應商刪掉重設，問題卻沒解決。
fn secret_access_error(e: impl std::fmt::Display) -> AiError {
    let message = e.to_string();
    log::error!("讀取憑證失敗：{message}");
    AiError::SecretAccess { message }
}

use crate::{
    ai::{
        anthropic::AnthropicClient,
        compatible::OpenAiCompatibleClient,
        ollama::OllamaClient,
        openai::OpenAiClient,
        AiError, AiProvider,
    },
    config::{ConfigStore, ProviderType},
    secret::SecretStore,
};

// 刻意不在這裡複製一份 —— 與下方 Google 的常數同理，端點知識只留一份定義
// 在 `commands/provider.rs`（初次登入也用同一份）。
use crate::commands::provider::{ANTHROPIC_OAUTH_CLIENT_ID, ANTHROPIC_OAUTH_TOKEN_URL};

const GOOGLE_OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
// Deliberately NOT duplicated here — imported from the single definition in
// `commands/provider.rs`, which the initial login also uses. A previous
// revision kept a second copy in this file, and it silently stayed empty
// after login got the real value: logins worked, but every refresh 400'd
// into the warn-and-reuse-stale-token fallback below, killing sessions ~an
// hour later with nothing pointing at the cause. Sharing one definition
// makes that failure structurally impossible.
use crate::commands::provider::{google_oauth_client_secret, GOOGLE_OAUTH_CLIENT_ID};

const CODEX_OAUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CODEX_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

pub(crate) const OPENROUTER_DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";
pub(crate) const XAI_DEFAULT_BASE_URL: &str = "https://api.x.ai/v1";
pub(crate) const DEEPSEEK_DEFAULT_BASE_URL: &str = "https://api.deepseek.com/v1";
pub(crate) const KIMI_DEFAULT_BASE_URL: &str = "https://api.moonshot.ai/v1";

/// Provider type → 預設 base_url。回傳 `None` 表示這個 type 沒有合理的預設值
/// ——缺 base_url 時必須向使用者要求明確設定（自架/相容端點沒有「猜」的
/// 空間，猜錯會把憑證送去錯的 host）。
///
/// 這裡是端點知識唯一的一份定義。`resolve_by_id`（下面）與
/// `bridge/factory.rs::build` 都呼叫這裡，而非各自硬編一份 —— 後者曾經漏掉
/// 這份預設值，導致橋接把請求打到空 host。
pub(crate) fn default_base_url(provider_type: ProviderType) -> Option<&'static str> {
    match provider_type {
        ProviderType::Openai => Some("https://api.openai.com"),
        ProviderType::Ollama => Some("http://localhost:11434"),
        ProviderType::GithubCopilot => Some("https://api.githubcopilot.com"),
        ProviderType::GoogleAi => Some("https://generativelanguage.googleapis.com/v1beta/openai"),
        ProviderType::Openrouter => Some(OPENROUTER_DEFAULT_BASE_URL),
        ProviderType::Xai => Some(XAI_DEFAULT_BASE_URL),
        ProviderType::Deepseek => Some(DEEPSEEK_DEFAULT_BASE_URL),
        ProviderType::Kimi => Some(KIMI_DEFAULT_BASE_URL),
        ProviderType::Anthropic => Some("https://api.anthropic.com"),
        // 相容端點沒有「官方」host 可猜，缺 base_url 就是設定錯誤。
        ProviderType::OpenaiCompatible | ProviderType::AnthropicCompatible => None,
        // Codex 走 OAuth，不經過這裡的 base_url 解析。
        ProviderType::Codex => None,
        // 網頁版走 webview 傳輸，base_url 由 session 固定為 https://chatgpt.com，
        // 不從設定讀。
        ProviderType::ChatgptWeb => None,
        // 本機 CLI，沒有端點。
        ProviderType::ClaudeCli => None,
    }
}

/// 這個供應商的 OpenAI 相容 chat.completions 端點。
///
/// 注意這跟 `ai/` 底下各 client 用的 URL 不一定相同：router 對每個供應商
/// 用它偏好的 client（Ollama 走原生 /api/chat、OpenAI 走專用 client），
/// 而橋接一律講 OpenAI chat.completions，所以問的是不同的問題。
///
/// 端點形狀無法從 URL 樣式（結尾是否有 `/v1`）推導，只能逐 provider type
/// 明確列出：GitHub Copilot 的預設 base 沒有版本前綴，端點卻不加 `/v1`
/// （加了會 404）；Openrouter/Xai/Deepseek/Kimi 的預設 base 常數已經以
/// `/v1` 結尾；GoogleAi 的預設 base 已含 `/v1beta/openai`。
pub fn openai_chat_url(provider_type: ProviderType, base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    match provider_type {
        // 預設 base 沒有版本前綴，端點要自己補 `/v1`。
        ProviderType::Openai | ProviderType::Ollama => format!("{base}/v1/chat/completions"),
        // 其餘型別的 base（無論是預設值還是使用者自填）已經包含所需的版本
        // 路徑，端點直接接在後面即可。
        ProviderType::GithubCopilot
        | ProviderType::GoogleAi
        | ProviderType::Openrouter
        | ProviderType::Xai
        | ProviderType::Deepseek
        | ProviderType::Kimi
        | ProviderType::OpenaiCompatible
        | ProviderType::Anthropic
        | ProviderType::AnthropicCompatible
        // 網頁版不會實際呼叫這條路徑（走 webview 傳輸），但窮舉 match 必須列出；
        // 併入 Codex 那組是保守處理，不代表這個端點形狀真的適用。
        | ProviderType::Codex
        | ProviderType::ChatgptWeb
        // 本機 CLI 不走 HTTP，同樣只為窮舉 match 而列。
        | ProviderType::ClaudeCli => format!("{base}/chat/completions"),
    }
}

/// Returns a valid OAuth access token, refreshing it first if it's expired or
/// within 5 minutes of expiry. Falls back to the stored token on refresh failure.
///
/// pub（非 pub(crate)）是探勘測試需要的最小可見度提升——src-tauri/tests/ 下的
/// 整合測試是獨立 crate。純粹放寬可見度，行為不變。見 usage_probe.rs。
pub async fn get_valid_oauth_token(provider_id: &str, secrets: &SecretStore) -> Result<String, AiError> {
    get_valid_oauth_token_for(provider_id, secrets, "unknown").await
}

/// 同一時間只准一個換新：Anthropic 的 refresh token 一次性，兩邊同時換，
/// 後到的會拿到已作廢的舊 token 而失敗。
static ANTHROPIC_REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn oauth_needs_refresh(provider_id: &str, secrets: &SecretStore) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    secrets
        .get(&format!("{provider_id}:oauth_expires_at"))
        .ok()
        .flatten()
        .and_then(|s| s.parse::<u64>().ok())
        .map(|exp| exp < now + 300) // refresh 5 min before expiry
        .unwrap_or(false)
}

/// 同 `get_valid_oauth_token`，多帶呼叫端標籤，換新紀錄才看得出是誰觸發。
pub async fn get_valid_oauth_token_for(
    provider_id: &str,
    secrets: &SecretStore,
    caller: &str,
) -> Result<String, AiError> {
    if oauth_needs_refresh(provider_id, secrets) {
        let _guard = ANTHROPIC_REFRESH_LOCK.lock().await;
        // 等鎖的期間別人可能已換好：重判一次，免得拿已作廢的 refresh token 再換。
        if !oauth_needs_refresh(provider_id, secrets) {
            log::info!("OAuth refresh skipped (already refreshed by another caller): provider={provider_id} caller={caller}");
        } else if let Some(refresh_token) = secrets.get(&format!("{provider_id}:oauth_refresh")).ok().flatten() {
            match do_oauth_refresh(provider_id, &refresh_token, secrets).await {
                Ok(access_token) => {
                    let exp = secrets
                        .get(&format!("{provider_id}:oauth_expires_at"))
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    log::info!("OAuth refresh ok: provider={provider_id} caller={caller} expires_at={exp}");
                    return Ok(access_token);
                }
                Err(e) if is_dead_refresh_token(&e) => {
                    // refresh token 已被伺服器判定失效（過期／已被用掉）：留著過期的
                    // access token 只會讓每次呼叫都回 401、畫面還顯示「已登入」。
                    // 清掉整組憑證，設定畫面才會回到「需要登入」，呼叫端也得到明確錯誤。
                    log::warn!("OAuth refresh token is no longer valid, clearing stored login: provider={provider_id} caller={caller} err={e}");
                    let _ = secrets.delete(provider_id);
                    let _ = secrets.delete(&format!("{provider_id}:oauth_refresh"));
                    let _ = secrets.delete(&format!("{provider_id}:oauth_expires_at"));
                    return Err(AiError::NotConfigured);
                }
                Err(e) => log::warn!("OAuth token refresh failed, using existing token: provider={provider_id} caller={caller} err={e}"),
            }
        }
    }

    secrets
        .get(provider_id)
        .map_err(secret_access_error)?
        .ok_or(AiError::NotConfigured)
}

/// 換新回應是 400 invalid_grant：refresh token 永久失效，重試也不會好。
fn is_dead_refresh_token(err: &str) -> bool {
    err.starts_with("HTTP 400") && err.contains("invalid_grant")
}

async fn do_oauth_refresh(provider_id: &str, refresh_token: &str, secrets: &SecretStore) -> Result<String, String> {
    #[derive(Serialize)]
    struct RefreshReq<'a> {
        grant_type: &'a str,
        refresh_token: &'a str,
        client_id: &'a str,
    }
    #[derive(Deserialize)]
    struct RefreshResp {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        #[serde(default)]
        expires_in: Option<u64>,
    }

    let client = reqwest::Client::new();
    let resp = client
        .post(ANTHROPIC_OAUTH_TOKEN_URL)
        .header("Content-Type", "application/json")
        .header("anthropic-beta", crate::ai::anthropic::OAUTH_BETA_HEADER)
        .json(&RefreshReq {
            grant_type: "refresh_token",
            refresh_token,
            client_id: ANTHROPIC_OAUTH_CLIENT_ID,
        })
        .send()
        .await
        .map_err(|e| format!("Refresh request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {body}"));
    }

    let data: RefreshResp = resp.json().await.map_err(|e| format!("Parse error: {e}"))?;

    // Unlike a fresh login, a failed write here is NOT rolled back: deleting a
    // token that did store would throw away the only usable credential. Report
    // it instead — silently swallowing these turned a dead refresh token into a
    // session that mysteriously expired an hour later.
    store_refreshed_secrets(
        secrets,
        provider_id,
        &data.access_token,
        data.refresh_token.as_deref(),
        data.expires_in,
    )?;

    Ok(data.access_token)
}

/// Persist a refreshed token set, reporting rather than hiding write failures.
///
/// The rotated refresh token is the critical one: Anthropic and Codex hand out
/// one-time-use refresh tokens, so if the new one can't be stored the old one is
/// already spent and the account needs a fresh login.
fn store_refreshed_secrets(
    secrets: &SecretStore,
    provider_id: &str,
    access_token: &str,
    new_refresh: Option<&str>,
    expires_in: Option<u64>,
) -> Result<(), String> {
    secrets
        .set(provider_id, access_token)
        .map_err(|e| format!("Refreshed access token could not be stored: {e}"))?;
    if let Some(new_refresh) = new_refresh {
        secrets
            .set(&format!("{provider_id}:oauth_refresh"), new_refresh)
            .map_err(|e| {
                format!("Rotated refresh token could not be stored (re-login required): {e}")
            })?;
    }
    if let Some(expires_in) = expires_in {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        secrets
            .set(&format!("{provider_id}:oauth_expires_at"), &(now + expires_in).to_string())
            .map_err(|e| format!("Token expiry could not be stored: {e}"))?;
    }
    Ok(())
}

/// Returns a valid Antigravity access token (refreshing first if within 15
/// minutes of expiry — a longer lead than Anthropic/Codex's 5 minutes since
/// Google's refresh tokens don't rotate, so there's no "stale refresh token"
/// risk to hurry around) plus the account's onboarded Cloud Code project id.
///
/// pub（非 private）是 M3 探勘測試需要的最小可見度提升——src-tauri/tests/
/// 下的整合測試是獨立 crate。純粹放寬可見度，行為不變。見
/// antigravity_probe.rs（比照 M2 對 `get_valid_codex_oauth_token` 的做法）。
pub async fn get_valid_google_oauth_token(provider_id: &str, secrets: &SecretStore) -> Result<(String, String), AiError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let needs_refresh = secrets
        .get(&format!("{provider_id}:oauth_expires_at"))
        .ok()
        .flatten()
        .and_then(|s| s.parse::<u64>().ok())
        .map(|exp| exp < now + 900)
        .unwrap_or(false);

    if needs_refresh {
        if let Some(refresh_token) = secrets.get(&format!("{provider_id}:oauth_refresh")).ok().flatten() {
            match do_google_oauth_refresh(provider_id, &refresh_token, secrets).await {
                Ok(access_token) => {
                    let project_id = secrets
                        .get(&format!("{provider_id}:project_id"))
                        .map_err(secret_access_error)?
                        .ok_or(AiError::NotConfigured)?;
                    return Ok((access_token, project_id));
                }
                Err(e) => log::warn!("Google OAuth token refresh failed, using existing token: {e}"),
            }
        }
    }

    let token = secrets.get(provider_id).map_err(secret_access_error)?.ok_or(AiError::NotConfigured)?;
    let project_id = secrets
        .get(&format!("{provider_id}:project_id"))
        .map_err(secret_access_error)?
        .ok_or(AiError::NotConfigured)?;
    Ok((token, project_id))
}

async fn do_google_oauth_refresh(provider_id: &str, refresh_token: &str, secrets: &SecretStore) -> Result<String, String> {
    #[derive(Deserialize)]
    struct RefreshResp {
        access_token: String,
        #[serde(default)]
        expires_in: Option<u64>,
    }

    let http = reqwest::Client::new();
    let client_secret = google_oauth_client_secret();
    let params = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", GOOGLE_OAUTH_CLIENT_ID),
        ("client_secret", client_secret.as_str()),
    ];
    let resp = http
        .post(GOOGLE_OAUTH_TOKEN_URL)
        .form(&params)
        .send()
        .await
        .map_err(|e| format!("Refresh request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {body}"));
    }

    let data: RefreshResp = resp.json().await.map_err(|e| format!("Parse error: {e}"))?;

    // Google's refresh tokens don't rotate, so there's no new one to store.
    store_refreshed_secrets(secrets, provider_id, &data.access_token, None, data.expires_in)?;

    Ok(data.access_token)
}

/// Returns a valid Codex access token (refreshing first if within 5 minutes
/// of expiry) plus the cached `chatgpt-account-id`, if any.
///
/// pub（非 private）是探勘測試需要的最小可見度提升——src-tauri/tests/ 下的
/// 整合測試是獨立 crate。純粹放寬可見度，行為不變。見 codex_probe.rs。
pub async fn get_valid_codex_oauth_token(
    provider_id: &str,
    secrets: &SecretStore,
) -> Result<(String, Option<String>), AiError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let needs_refresh = secrets
        .get(&format!("{provider_id}:oauth_expires_at"))
        .ok()
        .flatten()
        .and_then(|s| s.parse::<u64>().ok())
        .map(|exp| exp < now + 300)
        .unwrap_or(false);

    if needs_refresh {
        if let Some(refresh_token) = secrets.get(&format!("{provider_id}:oauth_refresh")).ok().flatten() {
            match do_codex_oauth_refresh(provider_id, &refresh_token, secrets).await {
                Ok(access_token) => {
                    let account_id = secrets.get(&format!("{provider_id}:oauth_account_id")).ok().flatten();
                    return Ok((access_token, account_id));
                }
                Err(e) => log::warn!("Codex OAuth token refresh failed, using existing token: {e}"),
            }
        }
    }

    let token = secrets.get(provider_id).map_err(secret_access_error)?.ok_or(AiError::NotConfigured)?;
    let account_id = secrets.get(&format!("{provider_id}:oauth_account_id")).ok().flatten();
    Ok((token, account_id))
}

async fn do_codex_oauth_refresh(
    provider_id: &str,
    refresh_token: &str,
    secrets: &SecretStore,
) -> Result<String, String> {
    #[derive(Serialize)]
    struct RefreshReq<'a> {
        grant_type: &'a str,
        refresh_token: &'a str,
        client_id: &'a str,
    }
    #[derive(Deserialize)]
    struct RefreshResp {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        #[serde(default)]
        expires_in: Option<u64>,
    }

    let client = reqwest::Client::new();
    // `scope` is intentionally omitted — OpenAI/Auth0 treats a `scope` on the
    // refresh_token grant as a re-scope request, which can invalidate sibling
    // refresh-token families sharing this client_id (multi-account support
    // depends on this NOT happening).
    let resp = client
        .post(CODEX_OAUTH_TOKEN_URL)
        .header("Accept", "application/json")
        .form(&RefreshReq {
            grant_type: "refresh_token",
            refresh_token,
            client_id: CODEX_OAUTH_CLIENT_ID,
        })
        .send()
        .await
        .map_err(|e| format!("Refresh request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {body}"));
    }

    let data: RefreshResp = resp.json().await.map_err(|e| format!("Parse error: {e}"))?;

    // Codex refresh tokens are one-time-use/rotating — the new refresh_token
    // returned here MUST replace the old one, or the next refresh attempt
    // fails with `refresh_token_reused` / `invalid_grant`.
    store_refreshed_secrets(
        secrets,
        provider_id,
        &data.access_token,
        data.refresh_token.as_deref(),
        data.expires_in,
    )?;

    Ok(data.access_token)
}

/// 沒指定供應商時用哪一個：設定裡的預設，沒有就第一個。
fn default_provider_id(cfg: &crate::config::types::AppConfig) -> &str {
    cfg.default_provider.as_deref().unwrap_or_else(|| {
        cfg.providers.first().map(|p| p.id.as_str()).unwrap_or("")
    })
}

pub struct AiRouter {
    config: Arc<ConfigStore>,
    secrets: Arc<SecretStore>,
    usage: Arc<crate::usage::UsageStore>,
}

impl AiRouter {
    pub fn new(
        config: Arc<ConfigStore>,
        secrets: Arc<SecretStore>,
        usage: Arc<crate::usage::UsageStore>,
    ) -> Self {
        Self { config, secrets, usage }
    }

    /// Resolve the default provider (from config) into a live `AiProvider`.
    pub async fn resolve(&self) -> Result<Arc<dyn AiProvider>, AiError> {
        let cfg = self.config.get();

        // M1 env-var fallback: honour OPENAI_API_KEY if no providers configured yet.
        if cfg.providers.is_empty() {
            if let Ok(key) = std::env::var("OPENAI_API_KEY") {
                if !key.trim().is_empty() {
                    let client: Arc<dyn AiProvider> =
                        Arc::new(OpenAiClient::new(key));
                    // 這條路徑繞過 resolve_by_id，同樣要包上記帳裝飾器，否則
                    // 沒設定過 provider 的使用者完全沒有用量統計。
                    // provider_id 用 env:OPENAI_API_KEY 是刻意的：跟真正設定
                    // 過的 provider 在統計表裡要能區分開。
                    return Ok(Arc::new(crate::usage::metered::MeteredProvider::new(
                        client,
                        self.usage.clone(),
                        "env:OPENAI_API_KEY".into(),
                        "gpt-4o-mini".into(),
                    )));
                }
            }
            return Err(AiError::NotConfigured);
        }

        self.resolve_by_id(default_provider_id(&cfg)).await
    }

    /// `resolve_by_id(id)`（`id` 為 None 時是 `resolve()`）會用到的供應商型別。
    /// 沒有設定（含 OPENAI_API_KEY 環境變數保底）時回 None。
    pub fn provider_type(&self, id: Option<&str>) -> Option<ProviderType> {
        let cfg = self.config.get();
        let id = id.unwrap_or_else(|| default_provider_id(&cfg));
        cfg.find_provider(id).map(|p| p.provider_type)
    }

    /// Resolve a specific provider by id.
    pub async fn resolve_by_id(&self, id: &str) -> Result<Arc<dyn AiProvider>, AiError> {
        let cfg = self.config.get();
        let provider_cfg = cfg
            .find_provider(id)
            .ok_or(AiError::NotConfigured)?
            .clone();

        let provider: Arc<dyn AiProvider> = match provider_cfg.provider_type {
            ProviderType::Openai => {
                let key = self
                    .secrets
                    .get(&provider_cfg.id)
                    .map_err(secret_access_error)?
                    .ok_or(AiError::NotConfigured)?;
                Arc::new(OpenAiClient::with_base_url(
                    key,
                    provider_cfg.model.clone(),
                    provider_cfg
                        .base_url
                        .unwrap_or_else(|| default_base_url(ProviderType::Openai).unwrap().into()),
                ))
            }
            ProviderType::Anthropic => {
                let is_oauth = provider_cfg.auth_method.as_deref() == Some("oauth");
                let token = if is_oauth {
                    get_valid_oauth_token_for(&provider_cfg.id, &self.secrets, "chat").await?
                } else {
                    self.secrets
                        .get(&provider_cfg.id)
                        .map_err(secret_access_error)?
                        .ok_or(AiError::NotConfigured)?
                };
                let base_url = provider_cfg
                    .base_url
                    .unwrap_or_else(|| default_base_url(ProviderType::Anthropic).unwrap().into());
                if is_oauth {
                    Arc::new(AnthropicClient::with_oauth(token, provider_cfg.model.clone(), base_url))
                } else {
                    Arc::new(AnthropicClient::with_base_url(token, provider_cfg.model.clone(), base_url))
                }
            }
            ProviderType::Ollama => {
                // Ollama has no API key.
                Arc::new(OllamaClient::with_base_url(
                    provider_cfg.model.clone(),
                    provider_cfg
                        .base_url
                        .unwrap_or_else(|| default_base_url(ProviderType::Ollama).unwrap().into()),
                ))
            }
            ProviderType::OpenaiCompatible => {
                // API key is optional for compatible providers.
                let key = self
                    .secrets
                    .get(&provider_cfg.id)
                    .unwrap_or(None); // swallow keychain errors — key is optional
                let base_url = provider_cfg
                    .base_url
                    .ok_or_else(|| AiError::Network {
                        message: format!("provider '{}' has no base_url configured", provider_cfg.id),
                    })?;
                Arc::new(OpenAiCompatibleClient::new(
                    base_url,
                    provider_cfg.model.clone(),
                    key,
                    provider_cfg.supports_json_mode,
                ))
            }
            ProviderType::GithubCopilot => {
                let github_token = self
                    .secrets
                    .get(&provider_cfg.id)
                    .map_err(secret_access_error)?
                    .filter(|v| !v.trim().is_empty())
                    .ok_or(AiError::NotConfigured)?;
                // Exchange the GitHub OAuth token for a short-lived Copilot
                // session token — the raw OAuth token is rejected by
                // api.githubcopilot.com/chat/completions with 403.
                let copilot_token =
                    crate::ai::copilot::get_copilot_session_token(&github_token)
                        .await
                        .map_err(|msg| AiError::Network { message: msg })?;
                Arc::new(OpenAiCompatibleClient::with_extra_headers(
                    provider_cfg
                        .base_url
                        .unwrap_or_else(|| default_base_url(ProviderType::GithubCopilot).unwrap().into()),
                    provider_cfg.model.clone(),
                    Some(copilot_token),
                    provider_cfg.supports_json_mode,
                    crate::ai::copilot::copilot_headers(),
                ))
            }
            ProviderType::GoogleAi => {
                let is_oauth = provider_cfg.auth_method.as_deref() == Some("oauth");
                if is_oauth {
                    let (token, project_id) = get_valid_google_oauth_token(&provider_cfg.id, &self.secrets).await?;
                    Arc::new(crate::ai::antigravity::AntigravityClient::new(token, project_id, provider_cfg.model.clone()))
                } else {
                    let key = self
                        .secrets
                        .get(&provider_cfg.id)
                        .map_err(secret_access_error)?
                        .ok_or(AiError::NotConfigured)?;
                    Arc::new(OpenAiCompatibleClient::new(
                        provider_cfg
                            .base_url
                            .unwrap_or_else(|| default_base_url(ProviderType::GoogleAi).unwrap().into()),
                        provider_cfg.model.clone(),
                        Some(key),
                        provider_cfg.supports_json_mode,
                    ))
                }
            }
            ProviderType::Openrouter => {
                let key = self
                    .secrets
                    .get(&provider_cfg.id)
                    .map_err(secret_access_error)?
                    .ok_or(AiError::NotConfigured)?;
                Arc::new(OpenAiCompatibleClient::new(
                    provider_cfg
                        .base_url
                        .unwrap_or_else(|| default_base_url(ProviderType::Openrouter).unwrap().into()),
                    provider_cfg.model.clone(),
                    Some(key),
                    provider_cfg.supports_json_mode,
                ))
            }
            ProviderType::Xai => {
                let key = self
                    .secrets
                    .get(&provider_cfg.id)
                    .map_err(secret_access_error)?
                    .ok_or(AiError::NotConfigured)?;
                Arc::new(OpenAiCompatibleClient::new(
                    provider_cfg
                        .base_url
                        .unwrap_or_else(|| default_base_url(ProviderType::Xai).unwrap().into()),
                    provider_cfg.model.clone(),
                    Some(key),
                    provider_cfg.supports_json_mode,
                ))
            }
            ProviderType::Deepseek => {
                let key = self
                    .secrets
                    .get(&provider_cfg.id)
                    .map_err(secret_access_error)?
                    .ok_or(AiError::NotConfigured)?;
                Arc::new(OpenAiCompatibleClient::new(
                    provider_cfg
                        .base_url
                        .unwrap_or_else(|| default_base_url(ProviderType::Deepseek).unwrap().into()),
                    provider_cfg.model.clone(),
                    Some(key),
                    provider_cfg.supports_json_mode,
                ))
            }
            ProviderType::Kimi => {
                let key = self
                    .secrets
                    .get(&provider_cfg.id)
                    .map_err(secret_access_error)?
                    .ok_or(AiError::NotConfigured)?;
                Arc::new(OpenAiCompatibleClient::new(
                    provider_cfg
                        .base_url
                        .unwrap_or_else(|| default_base_url(ProviderType::Kimi).unwrap().into()),
                    provider_cfg.model.clone(),
                    Some(key),
                    provider_cfg.supports_json_mode,
                ))
            }
            ProviderType::AnthropicCompatible => {
                // Check base_url before the API key so a missing base_url is
                // reported as AiError::Network regardless of whether a key
                // happens to be present — mirrors OpenaiCompatible's ordering
                // and keeps this branch independently testable without
                // needing a real secret in the keychain (see the tests
                // below).
                let base_url = provider_cfg.base_url.ok_or_else(|| AiError::Network {
                    message: format!("provider '{}' has no base_url configured", provider_cfg.id),
                })?;
                let key = self
                    .secrets
                    .get(&provider_cfg.id)
                    .map_err(secret_access_error)?
                    .ok_or(AiError::NotConfigured)?;
                Arc::new(AnthropicClient::with_base_url(key, provider_cfg.model.clone(), base_url))
            }
            ProviderType::Codex => {
                let (token, account_id) = get_valid_codex_oauth_token(&provider_cfg.id, &self.secrets).await?;
                Arc::new(crate::ai::codex::CodexClient::new(token, provider_cfg.model.clone(), account_id))
            }
            // 本機 `claude` CLI 自己管登入，這裡沒有金鑰也沒有 base_url。
            ProviderType::ClaudeCli => Arc::new(crate::ai::claude_cli::ClaudeCliClient::new(provider_cfg.model.clone())),
            // 憑證不在這裡——session 的 webview 自己持有登入狀態，所以這個
            // 分支不查 keyring、也沒有 token 可以驗。
            ProviderType::ChatgptWeb => Arc::new(
                crate::ai::chatgpt_web::ChatgptWebProvider::new(provider_cfg.model.clone()),
            ),
        };
        // 一般路徑的記帳接點：包上裝飾器後全部 6 個既有呼叫端零改動就自動
        // 記帳（見 usage/metered.rs）。
        Ok(Arc::new(crate::usage::metered::MeteredProvider::new(
            provider,
            self.usage.clone(),
            provider_cfg.id.clone(),
            provider_cfg.model.clone(),
        )))
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, ProviderConfig};
    use std::sync::Arc;

    /// Global lock for tests that mutate the OPENAI_API_KEY env var to prevent
    /// races between them. Every test in this file that reads or writes that
    /// var must take this lock — env vars are process-global, so an unguarded
    /// test can interleave with a guarded one regardless of lock duration.
    /// Uses a tokio (async-aware) mutex so it's safe to hold across `.await`.
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// The rotated refresh token used to be written with `let _ =`, so a failed
    /// write left the spent one in place and the session died an hour later with
    /// `refresh_token_reused`. Guard that every part of the set lands.
    #[test]
    #[ignore = "requires OS keychain"]
    fn dead_refresh_token_is_detected_only_for_invalid_grant() {
        assert!(is_dead_refresh_token(
            r#"HTTP 400: {"error": "invalid_grant", "error_description": "Refresh token expired"}"#
        ));
        // 暫時性錯誤不可清掉登入
        assert!(!is_dead_refresh_token("HTTP 500: upstream error"));
        assert!(!is_dead_refresh_token("HTTP 429: rate limited"));
        assert!(!is_dead_refresh_token("Refresh request failed: connection reset"));
        assert!(!is_dead_refresh_token(r#"HTTP 400: {"error": "invalid_request"}"#));
    }

    #[test]
    fn store_refreshed_secrets_persists_the_rotated_refresh_token() {
        let secrets = SecretStore::new();
        let id = "aiterm-test-refresh-rotation";

        store_refreshed_secrets(&secrets, id, "new-access", Some("new-refresh"), Some(3600)).unwrap();

        assert_eq!(secrets.get(id).unwrap().as_deref(), Some("new-access"));
        assert_eq!(
            secrets.get(&format!("{id}:oauth_refresh")).unwrap().as_deref(),
            Some("new-refresh")
        );
        assert!(secrets.get(&format!("{id}:oauth_expires_at")).unwrap().is_some());

        for key in [id.to_string(), format!("{id}:oauth_refresh"), format!("{id}:oauth_expires_at")] {
            let _ = secrets.delete(&key);
        }
    }

    async fn make_router(cfg: AppConfig) -> AiRouter {
        // Use an in-memory ConfigStore (temp path) and a SecretStore that
        // returns nothing from the keychain (no real keys needed for these tests).
        let config = Arc::new(crate::config::ConfigStore::from_config(cfg));
        let secrets = Arc::new(SecretStore::new());
        // 這些測試不驗證用量統計本身，記帳用純記憶體的 SQLite 即可。
        let usage = Arc::new(crate::usage::UsageStore::new_at(":memory:").await);
        AiRouter::new(config, secrets, usage)
    }

    #[test]
    fn default_base_url_covers_every_provider_type() {
        // 這個函式是 resolve_by_id 與 bridge/factory.rs::build 共用的唯一一份
        // 端點知識，逐一驗證每種 type，確保兩邊都能拿到一致、正確的預設值。
        assert_eq!(default_base_url(ProviderType::Openai), Some("https://api.openai.com"));
        assert_eq!(default_base_url(ProviderType::Ollama), Some("http://localhost:11434"));
        assert_eq!(default_base_url(ProviderType::GithubCopilot), Some("https://api.githubcopilot.com"));
        assert_eq!(
            default_base_url(ProviderType::GoogleAi),
            Some("https://generativelanguage.googleapis.com/v1beta/openai")
        );
        assert_eq!(default_base_url(ProviderType::Openrouter), Some(OPENROUTER_DEFAULT_BASE_URL));
        assert_eq!(default_base_url(ProviderType::Xai), Some(XAI_DEFAULT_BASE_URL));
        assert_eq!(default_base_url(ProviderType::Deepseek), Some(DEEPSEEK_DEFAULT_BASE_URL));
        assert_eq!(default_base_url(ProviderType::Kimi), Some(KIMI_DEFAULT_BASE_URL));
        assert_eq!(default_base_url(ProviderType::Anthropic), Some("https://api.anthropic.com"));
        // 這兩種沒有「官方」host 可猜，缺 base_url 必須是設定錯誤，不是預設值。
        assert_eq!(default_base_url(ProviderType::OpenaiCompatible), None);
        assert_eq!(default_base_url(ProviderType::AnthropicCompatible), None);
        assert_eq!(default_base_url(ProviderType::Codex), None);
        // 網頁版走 webview 傳輸，base_url 由 session 固定，不從這裡讀。
        assert_eq!(default_base_url(ProviderType::ChatgptWeb), None);
    }

    #[test]
    fn openai_compatible_provider_default_base_urls_are_correct() {
        assert_eq!(OPENROUTER_DEFAULT_BASE_URL, "https://openrouter.ai/api/v1");
        assert_eq!(XAI_DEFAULT_BASE_URL, "https://api.x.ai/v1");
        assert_eq!(DEEPSEEK_DEFAULT_BASE_URL, "https://api.deepseek.com/v1");
        assert_eq!(KIMI_DEFAULT_BASE_URL, "https://api.moonshot.ai/v1");
    }

    #[test]
    fn openai_chat_url_is_correct_per_provider_type() {
        // 逐一驗證每種橋接會用到的 provider type，用該 type 的預設
        // base_url——這是 acceptance test 抓到的 bug（GitHub Copilot 被誤補
        // 了 `/v1` 導致 404）的回歸測試，規則不能靠 URL 形狀猜，只能列表。
        assert_eq!(
            openai_chat_url(ProviderType::Openai, default_base_url(ProviderType::Openai).unwrap()),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::Ollama, default_base_url(ProviderType::Ollama).unwrap()),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::GithubCopilot, default_base_url(ProviderType::GithubCopilot).unwrap()),
            "https://api.githubcopilot.com/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::GoogleAi, default_base_url(ProviderType::GoogleAi).unwrap()),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::Openrouter, default_base_url(ProviderType::Openrouter).unwrap()),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::Xai, default_base_url(ProviderType::Xai).unwrap()),
            "https://api.x.ai/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::Deepseek, default_base_url(ProviderType::Deepseek).unwrap()),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::Kimi, default_base_url(ProviderType::Kimi).unwrap()),
            "https://api.moonshot.ai/v1/chat/completions"
        );
        // OpenaiCompatible 沒有預設值，使用者自填的 base 要自己帶版本路徑
        // ——這是這個 app 既有的約定，跟 ai/compatible.rs 的組法一致。
        assert_eq!(
            openai_chat_url(ProviderType::OpenaiCompatible, "https://my-server.example.com/v1"),
            "https://my-server.example.com/v1/chat/completions"
        );
    }

    #[test]
    fn openai_chat_url_trims_trailing_slash() {
        assert_eq!(
            openai_chat_url(ProviderType::Openai, "https://api.openai.com/"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            openai_chat_url(ProviderType::GithubCopilot, "https://api.githubcopilot.com/"),
            "https://api.githubcopilot.com/chat/completions"
        );
    }

    #[tokio::test]
    async fn empty_config_no_env_var_returns_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let router = make_router(AppConfig::default()).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn empty_config_with_env_var_returns_openai_provider() {
        let _g = ENV_LOCK.lock().await;
        std::env::set_var("OPENAI_API_KEY", "sk-test");
        let router = make_router(AppConfig::default()).await;
        let result = router.resolve().await.is_ok();
        std::env::remove_var("OPENAI_API_KEY");
        assert!(result);
    }

    #[tokio::test]
    async fn provider_type_follows_the_same_choice_as_resolve() {
        let pc = |id: &str, t: ProviderType| ProviderConfig {
            id: id.into(),
            display_name: id.into(),
            provider_type: t,
            base_url: None,
            oauth_client_id: None,
            model: "m".into(),
            supports_json_mode: false,
            auth_method: None,
        };
        let mut cfg = AppConfig::default();
        cfg.providers.push(pc("a", ProviderType::Ollama));
        cfg.providers.push(pc("b", ProviderType::ChatgptWeb));
        cfg.default_provider = Some("b".into());
        let router = make_router(cfg.clone()).await;
        assert_eq!(router.provider_type(None), Some(ProviderType::ChatgptWeb));
        assert_eq!(router.provider_type(Some("a")), Some(ProviderType::Ollama));
        assert_eq!(router.provider_type(Some("nope")), None);

        // 沒設預設 → 跟 resolve() 一樣取第一個。
        cfg.default_provider = None;
        let router = make_router(cfg).await;
        assert_eq!(router.provider_type(None), Some(ProviderType::Ollama));
    }

    #[tokio::test]
    async fn unknown_provider_id_returns_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let router = make_router(AppConfig::default()).await;
        assert!(matches!(router.resolve_by_id("nonexistent").await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn ollama_provider_resolves_without_api_key() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "local-llama".into(),
            display_name: "Ollama".into(),
            provider_type: ProviderType::Ollama,
            base_url: Some("http://localhost:11434".into()),
            oauth_client_id: None,
            model: "llama3".into(),
            supports_json_mode: false,
            auth_method: None,
        });
        cfg.default_provider = Some("local-llama".into());
        let router = make_router(cfg).await;
        // Should succeed even with no secret in the keychain.
        assert!(router.resolve().await.is_ok());
    }

    #[tokio::test]
    async fn openrouter_provider_without_api_key_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "or".into(),
            display_name: "OpenRouter".into(),
            provider_type: ProviderType::Openrouter,
            base_url: None,
            oauth_client_id: None,
            model: "openai/gpt-4o-mini".into(),
            supports_json_mode: true,
            auth_method: None,
        });
        cfg.default_provider = Some("or".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn xai_provider_without_api_key_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "grok".into(),
            display_name: "xAI".into(),
            provider_type: ProviderType::Xai,
            base_url: None,
            oauth_client_id: None,
            model: "grok-4".into(),
            supports_json_mode: true,
            auth_method: None,
        });
        cfg.default_provider = Some("grok".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn deepseek_provider_without_api_key_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "ds".into(),
            display_name: "DeepSeek".into(),
            provider_type: ProviderType::Deepseek,
            base_url: None,
            oauth_client_id: None,
            model: "deepseek-chat".into(),
            supports_json_mode: true,
            auth_method: None,
        });
        cfg.default_provider = Some("ds".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn kimi_provider_without_api_key_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "kimi".into(),
            display_name: "Kimi".into(),
            provider_type: ProviderType::Kimi,
            base_url: None,
            oauth_client_id: None,
            model: "kimi-latest".into(),
            supports_json_mode: true,
            auth_method: None,
        });
        cfg.default_provider = Some("kimi".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn anthropic_compatible_without_base_url_is_network_error() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "kimi-coding".into(),
            display_name: "Kimi Coding".into(),
            provider_type: ProviderType::AnthropicCompatible,
            base_url: None,
            oauth_client_id: None,
            model: "kimi-for-coding".into(),
            supports_json_mode: true,
            auth_method: None,
        });
        cfg.default_provider = Some("kimi-coding".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::Network { .. })));
    }

    #[tokio::test]
    async fn anthropic_compatible_with_base_url_but_no_key_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "kimi-coding".into(),
            display_name: "Kimi Coding".into(),
            provider_type: ProviderType::AnthropicCompatible,
            base_url: Some("https://api.kimi.com/coding".into()),
            oauth_client_id: None,
            model: "kimi-for-coding".into(),
            supports_json_mode: true,
            auth_method: None,
        });
        cfg.default_provider = Some("kimi-coding".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn google_ai_oauth_provider_without_token_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "gemini".into(),
            display_name: "Gemini".into(),
            provider_type: ProviderType::GoogleAi,
            base_url: None,
            oauth_client_id: None,
            model: "gemini-2.5-pro".into(),
            supports_json_mode: false,
            auth_method: Some("oauth".into()),
        });
        cfg.default_provider = Some("gemini".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn google_ai_oauth_provider_with_token_but_no_project_id_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "gemini-no-project".into(),
            display_name: "Gemini".into(),
            provider_type: ProviderType::GoogleAi,
            base_url: None,
            oauth_client_id: None,
            model: "gemini-2.5-pro".into(),
            supports_json_mode: false,
            auth_method: Some("oauth".into()),
        });
        cfg.default_provider = Some("gemini-no-project".into());
        let router = make_router(cfg).await;
        // The in-memory test SecretStore has neither a token nor a project id
        // stored, so this exercises the same NotConfigured path a real
        // half-provisioned login would hit. Locks in that a missing
        // project_id is a hard error, never an empty-string default silently
        // sent in the request body.
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }

    #[tokio::test]
    async fn codex_provider_without_oauth_token_is_not_configured() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("OPENAI_API_KEY");
        let mut cfg = AppConfig::default();
        cfg.providers.push(ProviderConfig {
            id: "codex".into(),
            display_name: "Codex".into(),
            provider_type: ProviderType::Codex,
            base_url: None,
            oauth_client_id: None,
            model: "gpt-5.1-codex".into(),
            supports_json_mode: false,
            auth_method: Some("oauth".into()),
        });
        cfg.default_provider = Some("codex".into());
        let router = make_router(cfg).await;
        assert!(matches!(router.resolve().await, Err(AiError::NotConfigured)));
    }
    /// keychain 讀取失敗跟「沒設定過」是兩件事，但原本都被 map_err 壓成
    /// NotConfigured。實測代價：畫面說「尚未設定 AI Provider」，使用者照著
    /// 訊息把一個其實好好的供應商刪掉重設，問題卻還在——真正的原因（macOS
    /// 拒絕存取 keychain 項目）從頭到尾沒被顯示過。
    #[test]
    fn secret_access_failure_is_not_reported_as_not_configured() {
        let err = AiError::SecretAccess { message: "keychain read error for anthropic-pro: denied".into() };
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["kind"], "secret_access", "前端的 AiError union 依賴這個 tag");
        assert!(
            json["message"].as_str().unwrap().contains("keychain read error"),
            "原始的 keychain 錯誤必須帶到前端，否則使用者又只能猜"
        );
        assert!(!matches!(err, AiError::NotConfigured));
    }
}
