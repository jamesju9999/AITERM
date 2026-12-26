//! Teams（Bot Framework Connector）出站：取 token、回覆到原對話。
//! 協定：docs/superpowers/specs/teams-bot-protocol-notes.md「出站」。標「待實機驗證」處是依官方文件推定、未經真實 Teams 確認的行為。
//! 日誌與錯誤字串絕不含 client secret 或 access token。
use crate::host::Secrets;
use crate::teams_auth::{system_clock, Clock};
use crate::teams_source::ConvRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// client secret 在祕密庫（桌面：鑰匙圈；server：祕密檔）的鍵名。只存在那裡，不進設定 JSON。
pub const TEAMS_SECRET_ID: &str = "teams_bot_secret";
pub const LOGIN_BASE: &str = "https://login.microsoftonline.com";
pub const BOT_SCOPE: &str = "https://api.botframework.com/.default";
pub const GRAPH_SCOPE: &str = "https://graph.microsoft.com/.default";
pub const GRAPH_BASE: &str = "https://graph.microsoft.com";
/// 單則上限 100 KB（官方建議 ≤80 KB）；我們以 UTF-8 位元組 60 KB 切段。
pub const MAX_MESSAGE_BYTES: usize = 60_000;
/// 最多重試幾次（429／412／5xx）。
pub const MAX_RETRIES: u32 = 3;
/// `Retry-After` 最多等多久。
pub const MAX_RETRY_AFTER_SECS: u64 = 30;
/// token 在過期前多久就視為過期。
pub const TOKEN_EARLY_SECS: i64 = 60;

/// 從祕密庫取 client secret（空白視為沒有）。
pub fn teams_secret(secrets: &dyn Secrets) -> Option<String> {
    secrets.get(TEAMS_SECRET_ID).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamsSendError {
    NotConfigured,
    /// 取 token 失敗或憑證被拒（不含 secret／token）。
    Auth(String),
    /// 413 MessageSizeTooBig。
    TooLarge,
    /// 403：Bot 已被移除、被封鎖或不在對話中。
    Blocked(String),
    Http { status: u16, detail: String },
    Network(String),
}

impl std::fmt::Display for TeamsSendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TeamsSendError::NotConfigured => write!(f, "尚未設定 Teams Bot 的 App ID、租戶 ID 或 client secret"),
            TeamsSendError::Auth(d) => write!(f, "Teams 驗證失敗：{d}"),
            TeamsSendError::TooLarge => write!(f, "訊息太大，Teams 拒收（413）"),
            TeamsSendError::Blocked(d) => write!(f, "Bot 已被移除或封鎖，無法在這個對話送訊息（403 {d}）"),
            TeamsSendError::Http { status, detail } => write!(f, "Teams 回應 HTTP {status} {detail}"),
            TeamsSendError::Network(d) => write!(f, "連不到 Teams：{d}"),
        }
    }
}

/// 回覆要標註的人。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addressee {
    /// Entra object id；沒有就只能寫姓名，不能 @。
    pub aad: Option<String>,
    pub name: String,
}

impl Addressee {
    pub fn bold(&self) -> String {
        format!("**{}**", md_escape(&self.name))
    }
    /// 提及用的文字：要與 `entities` 裡的 `text` 完全相同，所以姓名裡的標籤字元直接拿掉。
    fn at(&self) -> Option<(String, Value)> {
        let id = self.aad.as_deref()?;
        let name: String = self.name.chars().filter(|c| !matches!(c, '<' | '>' | '&')).collect();
        let text = format!("<at>{name}</at>");
        Some((text.clone(), serde_json::json!([{"type": "mention", "text": text, "mentioned": {"id": id, "name": name}}])))
    }
}

/// 讓文字在 Markdown 裡照字面顯示。
pub fn md_escape(s: &str) -> String {
    s.chars().flat_map(|c| if matches!(c, '[' | ']' | '\\' | '*' | '_' | '`' | '<' | '>') { vec!['\\', c] } else { vec![c] }).collect()
}

/// 核准卡片要送到哪裡。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CardTarget {
    /// 在頻道開一則新貼文。
    Channel { service_url: String, channel_id: String, tenant: String },
    /// 一對一私訊：有對話 id 就直接送，沒有就用 user id（`29:…`）先開對話。
    Person { service_url: String, user_id: String, conv: Option<String>, tenant: String },
}

/// 送出的卡片在哪裡，之後用來更新它。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardRef {
    pub service_url: String,
    pub conversation_id: String,
    pub message_id: String,
}

/// 一張 Adaptive Card 的訊息附件。
pub fn card_attachment(card: &Value) -> Value {
    serde_json::json!({"contentType": "application/vnd.microsoft.card.adaptive", "content": card})
}

#[async_trait::async_trait]
pub trait TeamsApi: Send + Sync {
    /// 回覆到 `conv`；超過 [`MAX_MESSAGE_BYTES`] 會切成多則依序送出。內容以 Markdown 送。
    async fn send_reply(&self, conv: &ConvRef, text: &str) -> Result<(), TeamsSendError>;
    /// 同 `send_reply`，另回傳送出那則訊息的 id（之後可用 `update_message` 改內容）；對方沒給 id 就是 `None`。
    /// 預設只送出、不回 id（測試用的假實作不必處理）。
    async fn send_reply_tracked(&self, conv: &ConvRef, text: &str) -> Result<Option<String>, TeamsSendError> {
        self.send_reply(conv, text).await.map(|_| None)
    }
    /// 同 `send_reply`，開頭標註這則是回給誰。預設（與提及被拒時）用粗體姓名。
    async fn send_reply_to(&self, conv: &ConvRef, who: &Addressee, text: &str) -> Result<(), TeamsSendError> {
        self.send_reply(conv, &format!("{}\n\n{text}", who.bold())).await
    }
    /// 頻道討論串裡比 `m` 早的一般發言（含根貼文，由舊到新），不含機器人、系統訊息與已刪除的。
    /// 需要 Graph 應用程式權限 `ChannelMessage.Read.All`（管理員同意）。預設不支援。
    async fn thread_messages(&self, _m: &crate::teams_source::ChannelMsg) -> Result<Vec<crate::teams_source::ThreadMsg>, TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 把先前送出的訊息（`send_reply_tracked` 回的 id）改成新內容。預設不支援。
    async fn update_message(&self, _conv: &ConvRef, _message_id: &str, _text: &str) -> Result<(), TeamsSendError> {
        Err(TeamsSendError::Http { status: 0, detail: "不支援更新訊息".into() })
    }
    /// 顯示「正在輸入…」（幾秒後自動消失）。預設什麼都不做。
    async fn send_typing(&self, _conv: &ConvRef) -> Result<(), TeamsSendError> {
        Ok(())
    }
    /// 用 client credentials 取一次 token（不送訊息），成功＝憑證有效。
    async fn test_credentials(&self) -> Result<(), TeamsSendError>;
    /// 下載訊息附的圖片／檔案（上限 [`crate::attach::MAX_BYTES`]）。預設不支援（測試用的假實作不必處理）。
    async fn download(&self, _a: &crate::teams_source::TeamsAttachment, _service_url: &str) -> Result<Vec<u8>, TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 頻道訊息附的檔案（存在 SharePoint）：用 Graph 讀訊息、再下載每個檔案。
    /// 需要 Bot 的 Entra 應用程式有 Graph 應用程式權限 `ChannelMessage.Read.All` 與 `Files.Read.All`（管理員同意）。
    /// 預設不支援。
    async fn channel_files(&self, _m: &crate::teams_source::ChannelMsg) -> Result<ChannelFiles, TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 送一則只有一張圖片的訊息到 `conv`（圖片要先用 `inline_image::prepare` 處理過）。預設不支援。
    async fn send_image(&self, _conv: &ConvRef, _name: &str, _img: &crate::inline_image::Inline) -> Result<(), TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 上傳檔案到頻道的 SharePoint 資料夾，回傳可以點開的連結。同名檔案會被覆蓋，檔名由呼叫端保證不同。
    /// 需要 Bot 的 Entra 應用程式有 Graph 應用程式權限 `Files.ReadWrite.All`（管理員同意）。預設不支援。
    async fn upload_channel_file(&self, _group_id: &str, _channel_id: &str, _name: &str, _bytes: Vec<u8>) -> Result<String, TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 主動送一張 Adaptive Card（不是回覆某則訊息）。預設不支援。
    async fn post_card(&self, _target: &CardTarget, _card: &Value) -> Result<CardRef, TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 在卡片所在的對話送一則文字（頻道是回覆在那則貼文底下）；`mentions` 是要 @ 的人（Entra object id, 姓名）。預設不支援。
    async fn post_text(&self, _at: &CardRef, _text: &str, _mentions: &[(String, String)]) -> Result<(), TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 把送出的卡片換成新內容。預設不支援。
    async fn update_card(&self, _at: &CardRef, _card: &Value) -> Result<(), TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 團隊的頻道清單（頻道 id, 名稱）；預設頻道（「一般」）Teams 不給名稱，是空字串。
    /// 只要 Bot 裝在那個團隊就讀得到，不需要 Graph 權限。預設不支援。
    async fn team_channels(&self, _service_url: &str, _team_id: &str) -> Result<Vec<(String, String)>, TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 團隊的成員（最多 [`MAX_TEAM_MEMBERS`] 人）。只要 Bot 裝在那個團隊就讀得到。預設不支援。
    async fn team_members(&self, _service_url: &str, _team_id: &str) -> Result<Vec<TeamMember>, TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
}

/// 團隊成員讀取的上限（避免超大團隊拖慢設定畫面）。
pub const MAX_TEAM_MEMBERS: usize = 2000;

/// 團隊的一位成員。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMember {
    /// `29:…`，主動開一對一對話要用。
    pub user_id: String,
    /// Entra object id（小寫）。
    pub aad: String,
    pub name: String,
    /// 公司信箱；用來分辨同名的人，Teams 沒給就是空的。
    pub email: String,
    /// 來賓（Teams 標示 `userRole` 為 `guest`）。
    pub guest: bool,
}

/// 頻道訊息檔案的下載結果。
#[derive(Debug, Default)]
pub struct ChannelFiles {
    pub files: Vec<(String, Vec<u8>)>,
    pub failed: usize,
}

/// Graph「分享連結」的編碼：`u!` ＋ base64url（無補位）的原始網址。
pub fn share_id(url: &str) -> String {
    use base64::Engine;
    format!("u!{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(url.as_bytes()))
}

/// 檔案連結只接受 https、非 IP、非 localhost（實際下載由 Graph 代為取得，這裡只擋明顯不對的值）。
fn graph_file_url_ok(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    let Some(host) = u.host_str() else { return false };
    let literal_ip = host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[');
    u.scheme() == "https" && !literal_ip && !host.eq_ignore_ascii_case("localhost")
}

/// 下載網址的安全檢查。Bot 的 token 只能送給 Bot Framework 自己的主機（與入站 `serviceUrl` 同主機、同協定）；
/// 預先授權的連結不帶任何憑證，但只接受 https、不接受 IP 位址或 localhost（避免被指到內網）。
pub fn download_url_ok(a: &crate::teams_source::TeamsAttachment, service_url: &str, allow_insecure: bool) -> bool {
    use crate::teams_source::AttachAuth;
    let (Ok(u), Ok(svc)) = (reqwest::Url::parse(&a.url), reqwest::Url::parse(service_url.trim())) else { return false };
    let Some(host) = u.host_str() else { return false };
    match a.auth {
        AttachAuth::BotToken => u.scheme() == svc.scheme() && Some(host) == svc.host_str() && u.port_or_known_default() == svc.port_or_known_default(),
        AttachAuth::PreAuthorized => {
            if allow_insecure {
                return matches!(u.scheme(), "http" | "https");
            }
            let literal_ip = host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[');
            u.scheme() == "https" && !literal_ip && !host.eq_ignore_ascii_case("localhost")
        }
    }
}

/// 下載一個附件的內容；超過上限、HTTP 非 2xx 都算失敗。`token` 只在 `BotToken` 時才會用到。
async fn fetch_bytes(client: &reqwest::Client, url: &str, token: Option<&str>) -> Result<Vec<u8>, TeamsSendError> {
    let mut req = client.get(url).timeout(Duration::from_secs(30));
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let res = req.send().await.map_err(|e| TeamsSendError::Network(format!("下載附件連線失敗：{}", e.without_url())))?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(TeamsSendError::Http { status, detail: "下載附件失敗".into() });
    }
    if res.content_length().is_some_and(|n| n as usize > crate::attach::MAX_BYTES) {
        return Err(TeamsSendError::TooLarge);
    }
    let bytes = res.bytes().await.map_err(|e| TeamsSendError::Network(format!("下載附件中斷：{}", e.without_url())))?;
    if bytes.len() > crate::attach::MAX_BYTES {
        return Err(TeamsSendError::TooLarge);
    }
    Ok(bytes.to_vec())
}

/// 沒設憑證時用的實作：所有呼叫都回 `NotConfigured`。
pub struct NoCredentialsApi;

#[async_trait::async_trait]
impl TeamsApi for NoCredentialsApi {
    async fn send_reply(&self, _conv: &ConvRef, _text: &str) -> Result<(), TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    async fn test_credentials(&self) -> Result<(), TeamsSendError> {
        Err(TeamsSendError::NotConfigured)
    }
    /// 預先授權的連結不需要憑證；要 Bot token 的圖片沒設憑證就下載不了。
    async fn download(&self, a: &crate::teams_source::TeamsAttachment, service_url: &str) -> Result<Vec<u8>, TeamsSendError> {
        if a.auth != crate::teams_source::AttachAuth::PreAuthorized {
            return Err(TeamsSendError::NotConfigured);
        }
        if !download_url_ok(a, service_url, false) {
            return Err(TeamsSendError::Http { status: 0, detail: "附件網址不安全，略過".into() });
        }
        fetch_bytes(&reqwest::Client::new(), &a.url, None).await
    }
}

/// 依憑證有無組出 API：三個值都有才用 HTTP。
pub fn api_for(app_id: &str, tenant_id: &str, secret: Option<&str>) -> Arc<dyn TeamsApi> {
    match secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) if !app_id.trim().is_empty() && !tenant_id.trim().is_empty() => Arc::new(HttpTeamsApi::new(app_id, tenant_id, s)),
        _ => Arc::new(NoCredentialsApi),
    }
}

/// 重試前的等待。測試注入記錄用的實作，不真的睡。
#[async_trait::async_trait]
pub trait Sleeper: Send + Sync {
    async fn sleep(&self, d: Duration);
}

pub struct TokioSleeper;

#[async_trait::async_trait]
impl Sleeper for TokioSleeper {
    async fn sleep(&self, d: Duration) {
        tokio::time::sleep(d).await
    }
}

pub struct HttpTeamsApi {
    pub app_id: String,
    pub tenant_id: String,
    secret: String,
    /// 登入端點（預設 [`LOGIN_BASE`]；測試指向 wiremock）。
    pub login_base: String,
    client: reqwest::Client,
    clock: Clock,
    sleeper: Arc<dyn Sleeper>,
    /// (access token, 過期時間 Unix 秒)
    token: tokio::sync::Mutex<Option<(String, i64)>>,
    /// Graph 用的 token（另一個 scope，要分開快取）。
    graph_token: tokio::sync::Mutex<Option<(String, i64)>>,
    /// Graph 端點（預設 [`GRAPH_BASE`]；測試指向 wiremock）。
    graph_base: String,
    /// 只給測試：預先授權的下載連結允許 http／本機位址（假伺服器沒有 https）。
    allow_insecure_downloads: bool,
}

impl std::fmt::Debug for HttpTeamsApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTeamsApi").field("app_id", &self.app_id).field("tenant_id", &self.tenant_id).field("login_base", &self.login_base).finish_non_exhaustive()
    }
}

impl HttpTeamsApi {
    pub fn new(app_id: &str, tenant_id: &str, secret: &str) -> Self {
        Self {
            app_id: app_id.trim().to_string(),
            tenant_id: tenant_id.trim().to_string(),
            secret: secret.trim().to_string(),
            login_base: LOGIN_BASE.to_string(),
            client: reqwest::Client::new(),
            clock: system_clock(),
            sleeper: Arc::new(TokioSleeper),
            token: tokio::sync::Mutex::new(None),
            graph_token: tokio::sync::Mutex::new(None),
            graph_base: GRAPH_BASE.to_string(),
            allow_insecure_downloads: false,
        }
    }
    #[doc(hidden)]
    pub fn with_insecure_downloads_for_test(mut self) -> Self {
        self.allow_insecure_downloads = true;
        self
    }
    pub fn with_graph_base(mut self, base: &str) -> Self {
        self.graph_base = base.trim_end_matches('/').to_string();
        self
    }
    pub fn with_login_base(mut self, base: &str) -> Self {
        self.login_base = base.trim_end_matches('/').to_string();
        self
    }
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = sleeper;
        self
    }
}

/// 路徑段的百分比編碼（與 Bot Framework SDK 的 encodeURIComponent 一致：只保留 unreserved 字元）。
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 從錯誤回應取出可記錄的摘要（Bot Framework：`error.code`＋`error.message`；AAD：`error`）。截斷，不含請求內容。
fn detail_of(body: &str) -> String {
    let d = match serde_json::from_str::<Value>(body) {
        Ok(v) => {
            let code = v.pointer("/error/code").and_then(Value::as_str).or_else(|| v.get("error").and_then(Value::as_str)).unwrap_or_default();
            let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or_default();
            format!("{code} {msg}").trim().to_string()
        }
        Err(_) => body.trim().to_string(),
    };
    d.chars().take(200).collect()
}

enum Outcome {
    /// 成功；帶回對方回應裡的訊息 id（有的話）。
    Ok(Option<String>),
    Err(TeamsSendError),
}

impl HttpTeamsApi {
    async fn token(&self, force: bool) -> Result<String, TeamsSendError> {
        self.scoped_token(&self.token, BOT_SCOPE, force).await
    }

    async fn graph_token(&self, force: bool) -> Result<String, TeamsSendError> {
        self.scoped_token(&self.graph_token, GRAPH_SCOPE, force).await
    }

    async fn scoped_token(&self, slot: &tokio::sync::Mutex<Option<(String, i64)>>, scope: &str, force: bool) -> Result<String, TeamsSendError> {
        let now = (self.clock)();
        let mut cache = slot.lock().await;
        if !force {
            if let Some((t, exp)) = cache.as_ref() {
                if now < exp - TOKEN_EARLY_SECS {
                    return Ok(t.clone());
                }
            }
        }
        let body = format!(
            "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
            enc(&self.app_id),
            enc(&self.secret),
            enc(scope)
        );
        let url = format!("{}/{}/oauth2/v2.0/token", self.login_base, enc(&self.tenant_id));
        let res = self
            .client
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| TeamsSendError::Network(format!("取 token 連線失敗：{}", e.without_url())))?;
        let status = res.status().as_u16();
        let text = res.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            *cache = None;
            return Err(TeamsSendError::Auth(format!("取 token 失敗：HTTP {status} {}", detail_of(&text))));
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| TeamsSendError::Auth("token 回應不是 JSON".into()))?;
        let token = v.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()).ok_or_else(|| TeamsSendError::Auth("token 回應沒有 access_token".into()))?;
        let expires_in = v.get("expires_in").and_then(|x| x.as_i64().or_else(|| x.as_str().and_then(|s| s.parse().ok()))).unwrap_or(3600);
        *cache = Some((token.to_string(), now + expires_in));
        Ok(token.to_string())
    }

    async fn clear_token(&self) {
        *self.token.lock().await = None;
    }

    /// POST 一則 activity：429 依 Retry-After（上限 30 秒）、412／5xx 指數退避，最多重試 3 次；401 清 token 重試一次。
    /// 連線錯誤不重試（可能已送達，避免重複）。
    async fn request(&self, http_method: reqwest::Method, url: &str, body: &Value) -> Outcome {
        match self.request_json(http_method, url, body).await {
            Ok(v) => Outcome::Ok(v.get("id").and_then(Value::as_str).map(str::to_string)),
            Err(e) => Outcome::Err(e),
        }
    }

    /// 同 `request`，回傳整個回應（沒有內容時是 `Null`）。
    async fn request_json(&self, http_method: reqwest::Method, url: &str, body: &Value) -> Result<Value, TeamsSendError> {
        let mut retries = 0u32;
        let mut reauthed = false;
        loop {
            let token = match self.token(false).await {
                Ok(t) => t,
                Err(e) => return Err(e),
            };
            let req = self.client.request(http_method.clone(), url).bearer_auth(&token).timeout(Duration::from_secs(30));
            // GET 不帶內容。
            let req = if body.is_null() { req } else { req.json(body) };
            let res = match req.send().await {
                Ok(r) => r,
                Err(e) => return Err(TeamsSendError::Network(e.without_url().to_string())),
            };
            let status = res.status().as_u16();
            if (200..300).contains(&status) {
                return Ok(res.json::<Value>().await.unwrap_or(Value::Null));
            }
            let retry_after = res.headers().get("retry-after").and_then(|h| h.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok());
            let detail = detail_of(&res.text().await.unwrap_or_default());
            let wait = match status {
                429 => Some(Duration::from_secs(retry_after.unwrap_or(1).min(MAX_RETRY_AFTER_SECS))),
                412 | 500..=599 => Some(Duration::from_millis(500 * (1u64 << retries))),
                _ => None,
            };
            match (status, wait) {
                (401, _) if !reauthed => {
                    reauthed = true;
                    self.clear_token().await;
                    continue;
                }
                (401, _) => return Err(TeamsSendError::Auth(format!("Teams 拒絕 Bot 的 token（401 {detail}）"))),
                (403, _) => return Err(TeamsSendError::Blocked(detail)),
                (413, _) => return Err(TeamsSendError::TooLarge),
                (_, Some(w)) if retries < MAX_RETRIES => {
                    retries += 1;
                    log::warn!("Teams 回應 HTTP {status}，{} 毫秒後重試（第 {retries} 次）", w.as_millis());
                    self.sleeper.sleep(w).await;
                }
                _ => return Err(TeamsSendError::Http { status, detail }),
            }
        }
    }
}

fn markdown_body(text: &str) -> Value {
    serde_json::json!({"type": "message", "text": text, "textFormat": "markdown"})
}

/// 讀討論串最多幾頁回覆（每頁 50 則）。
const THREAD_PAGES: usize = 2;

/// Graph 的 chatMessage → 一般發言；機器人、系統訊息、已刪除與空白的回 `None`。
fn thread_msg_of(v: &Value) -> Option<crate::teams_source::ThreadMsg> {
    if v.get("messageType").and_then(Value::as_str).is_some_and(|t| t != "message") || v.get("deletedDateTime").is_some_and(|d| !d.is_null()) {
        return None;
    }
    let user = v.pointer("/from/user").filter(|u| !u.is_null())?;
    let content = v.pointer("/body/content").and_then(Value::as_str).unwrap_or_default();
    let text = if v.pointer("/body/contentType").and_then(Value::as_str) == Some("text") { content.trim().to_string() } else { aiterm_teams::html::html_to_text(content) };
    // 貼文的標題另外放在 subject，不在內文裡。
    let text = match v.get("subject").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => format!("{s}\n{text}").trim_end().to_string(),
        None => text,
    };
    if text.is_empty() {
        return None;
    }
    let id = v.get("id").and_then(Value::as_str)?.to_string();
    let at = id.parse::<i64>().ok()? / 1000;
    Some(crate::teams_source::ThreadMsg {
        id,
        at,
        author: user.get("displayName").and_then(Value::as_str).unwrap_or_default().to_string(),
        address: user.get("id").and_then(Value::as_str).map(|i| format!("teams:{}", i.to_lowercase())).unwrap_or_default(),
        text,
        root: v.get("_root").is_some(),
    })
}

impl HttpTeamsApi {
    /// 讀 Graph（不重試，只在 401 時換一次 token）：只用在「讀不到也沒關係」的地方。
    async fn graph_get(&self, url: &str) -> Result<Value, TeamsSendError> {
        for force in [false, true] {
            let token = self.graph_token(force).await?;
            let res = self.client.get(url).bearer_auth(&token).timeout(Duration::from_secs(10)).send().await.map_err(|e| TeamsSendError::Network(format!("讀討論串連線失敗：{}", e.without_url())))?;
            let status = res.status().as_u16();
            let text = res.text().await.unwrap_or_default();
            if (200..300).contains(&status) {
                return serde_json::from_str(&text).map_err(|_| TeamsSendError::Http { status, detail: "討論串回應不是 JSON".into() });
            }
            if status != 401 || force {
                return Err(TeamsSendError::Http { status, detail: format!("讀討論串失敗（需要 ChannelMessage.Read.All 並經管理員同意）：{}", detail_of(&text)) });
            }
        }
        unreachable!()
    }

    /// 呼叫 Graph 並取回 JSON。401 換一次 token；429／5xx 有限重試。
    async fn graph_json(&self, http_method: reqwest::Method, url: &str, body: Option<Vec<u8>>) -> Result<Value, TeamsSendError> {
        let mut retries = 0u32;
        let mut reauthed = false;
        loop {
            let token = self.graph_token(false).await?;
            let mut req = self.client.request(http_method.clone(), url).bearer_auth(&token).timeout(Duration::from_secs(180));
            if let Some(b) = &body {
                req = req.header("content-type", "application/octet-stream").body(b.clone());
            }
            let res = req.send().await.map_err(|e| TeamsSendError::Network(format!("上傳檔案連線失敗：{}", e.without_url())))?;
            let status = res.status().as_u16();
            let retry_after = res.headers().get("retry-after").and_then(|h| h.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok());
            let text = res.text().await.unwrap_or_default();
            if (200..300).contains(&status) {
                return serde_json::from_str(&text).map_err(|_| TeamsSendError::Http { status, detail: "上傳檔案的回應不是 JSON".into() });
            }
            match status {
                401 if !reauthed => {
                    reauthed = true;
                    *self.graph_token.lock().await = None;
                }
                429 | 500..=599 if retries < MAX_RETRIES => {
                    let wait = if status == 429 { Duration::from_secs(retry_after.unwrap_or(1).min(MAX_RETRY_AFTER_SECS)) } else { Duration::from_millis(500 * (1u64 << retries)) };
                    retries += 1;
                    self.sleeper.sleep(wait).await;
                }
                401 | 403 => {
                    // 權限可能剛授與：丟掉快取的 token，下次重試才拿得到新的權限。
                    *self.graph_token.lock().await = None;
                    return Err(TeamsSendError::Http { status, detail: format!("上傳檔案到頻道被拒絕（Bot 的應用程式需要 Files.ReadWrite.All 應用程式權限，並經管理員同意）：{}", detail_of(&text)) });
                }
                _ => return Err(TeamsSendError::Http { status, detail: format!("上傳檔案到頻道失敗：{}", detail_of(&text)) }),
            }
        }
    }

    /// 送出文字（超過上限會分段）；回傳第一段的訊息 id。
    async fn send_inner(&self, conv: &ConvRef, text: &str) -> Result<Option<String>, TeamsSendError> {
        let bodies: Vec<Value> = split_utf8(text, MAX_MESSAGE_BYTES).iter().map(|p| markdown_body(p)).collect();
        self.send_bodies(conv, &bodies).await
    }

    /// 依序把每個訊息本體送到 `conv`；回傳第一則的 id。
    async fn send_bodies(&self, conv: &ConvRef, bodies: &[Value]) -> Result<Option<String>, TeamsSendError> {
        let base = format!("{}/v3/conversations", conv.service_url.trim().trim_end_matches('/'));
        let to_activity = format!("{base}/{}/activities/{}", enc(&conv.conversation_id), enc(&conv.activity_id));
        let personal = conv.channel_id.is_none();
        let mut url = if personal {
            format!("{base}/{}/activities", enc(&conv.conversation_id))
        } else {
            match (&conv.channel_id, &conv.reply_chain_id) {
                (Some(ch), Some(rc)) => format!("{base}/{}/replyChains/{}", enc(ch), enc(rc)),
                _ => to_activity.clone(),
            }
        };
        let mut first_id = None;
        for (n, part) in bodies.iter().enumerate() {
            match self.request(reqwest::Method::POST, &url, part).await {
                Outcome::Ok(id) => {
                    if n == 0 {
                        first_id = id;
                    }
                }
                // replyChains 是 preview：400／404 時退回舊做法（回覆到那則 activity）。落點待實機驗證。
                Outcome::Err(TeamsSendError::Http { status: 400 | 404, detail }) if url != to_activity && !personal => {
                    log::warn!("Teams replyChains 失敗（{detail}），改用 activities/{{id}} 回覆（待實機驗證落點）");
                    url = to_activity.clone();
                    match self.request(reqwest::Method::POST, &url, part).await {
                        Outcome::Ok(id) => {
                            if n == 0 {
                                first_id = id;
                            }
                        }
                        Outcome::Err(e) => return Err(e),
                    }
                }
                Outcome::Err(e) => return Err(e),
            }
        }
        Ok(first_id)
    }
}

#[async_trait::async_trait]
impl TeamsApi for HttpTeamsApi {
    async fn send_reply(&self, conv: &ConvRef, text: &str) -> Result<(), TeamsSendError> {
        self.send_inner(conv, text).await.map(|_| ())
    }

    async fn send_reply_tracked(&self, conv: &ConvRef, text: &str) -> Result<Option<String>, TeamsSendError> {
        self.send_inner(conv, text).await
    }

    async fn send_reply_to(&self, conv: &ConvRef, who: &Addressee, text: &str) -> Result<(), TeamsSendError> {
        // 先切內文再把標註接在第一段前面：接好再切的話，會優先切在標註後面的換行，變成一則只有名字的訊息。
        let parts = split_utf8(text, MAX_MESSAGE_BYTES - 2_000);
        let first = |head: &str| markdown_body(&format!("{head}\n\n{}", parts[0]));
        let plain = first(&who.bold());
        match who.at() {
            None => self.send_bodies(conv, &[plain]).await?,
            Some((at, entities)) => {
                let mut b = first(&at);
                b["entities"] = entities;
                match self.send_bodies(conv, &[b]).await {
                    // 400＝這則沒有送出去（可能是提及的對象不被接受）：改用粗體姓名。
                    Err(TeamsSendError::Http { status: 400, detail }) => {
                        log::warn!("Teams 不接受提及（{detail}），改用姓名標註");
                        self.send_bodies(conv, &[plain]).await?
                    }
                    r => r?,
                }
            }
        };
        let rest: Vec<Value> = parts[1..].iter().map(|p| markdown_body(p)).collect();
        self.send_bodies(conv, &rest).await.map(|_| ())
    }

    async fn thread_messages(&self, m: &crate::teams_source::ChannelMsg) -> Result<Vec<crate::teams_source::ThreadMsg>, TeamsSendError> {
        let base = format!("{}/v1.0/teams/{}/channels/{}/messages/{}", self.graph_base, enc(&m.group_id), enc(&m.channel_id), enc(&m.root_id));
        let Some(me) = m.reply_id.as_deref().and_then(|r| r.parse::<u64>().ok()) else { return Ok(Vec::new()) };
        let mut raw = vec![self.graph_get(&base).await?];
        raw[0]["_root"] = Value::Bool(true);
        let mut next = Some(format!("{base}/replies?$top=50"));
        for _ in 0..THREAD_PAGES {
            let Some(url) = next.take() else { break };
            let mut page = self.graph_get(&url).await?;
            if let Some(v) = page.get_mut("value").and_then(Value::as_array_mut) {
                raw.append(v);
            }
            // 分頁連結要帶 token 去讀，只跟同一個 Graph 主機。
            next = page.get("@odata.nextLink").and_then(Value::as_str).filter(|u| u.starts_with(&format!("{}/", self.graph_base))).map(str::to_string);
        }
        let mut out: Vec<_> = raw.iter().filter_map(thread_msg_of).filter(|t| t.id.parse::<u64>().is_ok_and(|id| id < me)).collect();
        // 官方沒有寫回覆的排序；訊息 id 是毫秒時間戳，自己排。
        out.sort_by_key(|t| t.id.parse::<u64>().unwrap_or(0));
        out.dedup_by(|a, b| a.id == b.id);
        Ok(out)
    }

    /// `PUT /v3/conversations/{對話}/activities/{訊息 id}`。頻道串裡的對話 id 帶 `;messageid=`，原樣使用。
    async fn update_message(&self, conv: &ConvRef, message_id: &str, text: &str) -> Result<(), TeamsSendError> {
        let url = format!("{}/v3/conversations/{}/activities/{}", conv.service_url.trim().trim_end_matches('/'), enc(&conv.conversation_id), enc(message_id));
        match self.request(reqwest::Method::PUT, &url, &markdown_body(text)).await {
            Outcome::Ok(_) => Ok(()),
            Outcome::Err(e) => Err(e),
        }
    }

    async fn test_credentials(&self) -> Result<(), TeamsSendError> {
        self.token(true).await.map(|_| ())
    }

    async fn post_card(&self, target: &CardTarget, card: &Value) -> Result<CardRef, TeamsSendError> {
        let activity = serde_json::json!({"type": "message", "attachments": [card_attachment(card)]});
        match target {
            CardTarget::Channel { service_url, channel_id, tenant } => {
                let base = service_url.trim().trim_end_matches('/');
                let body = serde_json::json!({"isGroup": true, "channelData": {"channel": {"id": channel_id}, "tenant": {"id": tenant}}, "tenantId": tenant, "activity": activity});
                let v = self.request_json(reqwest::Method::POST, &format!("{base}/v3/conversations"), &body).await?;
                let conversation_id = v.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                let message_id = v.get("activityId").and_then(Value::as_str).map(str::to_string)
                    .or_else(|| conversation_id.split(";messageid=").nth(1).map(str::to_string)).unwrap_or_default();
                if conversation_id.is_empty() || message_id.is_empty() {
                    return Err(TeamsSendError::Http { status: 200, detail: "在頻道開貼文的回應缺少 id".into() });
                }
                Ok(CardRef { service_url: service_url.clone(), conversation_id, message_id })
            }
            CardTarget::Person { service_url, user_id, conv, tenant } => {
                let base = service_url.trim().trim_end_matches('/');
                let conversation_id = match conv.as_deref().filter(|c| !c.is_empty()) {
                    Some(c) => c.to_string(),
                    None => {
                        let body = serde_json::json!({"bot": {"id": format!("28:{}", self.app_id)}, "members": [{"id": user_id}], "channelData": {"tenant": {"id": tenant}}, "tenantId": tenant});
                        let v = self.request_json(reqwest::Method::POST, &format!("{base}/v3/conversations"), &body).await?;
                        v.get("id").and_then(Value::as_str).filter(|c| !c.is_empty()).ok_or_else(|| TeamsSendError::Http { status: 200, detail: "開私訊對話的回應缺少 id".into() })?.to_string()
                    }
                };
                let v = self.request_json(reqwest::Method::POST, &format!("{base}/v3/conversations/{}/activities", enc(&conversation_id)), &activity).await?;
                let message_id = v.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                if message_id.is_empty() {
                    return Err(TeamsSendError::Http { status: 200, detail: "送出卡片的回應缺少訊息 id".into() });
                }
                Ok(CardRef { service_url: service_url.clone(), conversation_id, message_id })
            }
        }
    }

    async fn post_text(&self, at: &CardRef, text: &str, mentions: &[(String, String)]) -> Result<(), TeamsSendError> {
        let url = format!("{}/v3/conversations/{}/activities", at.service_url.trim().trim_end_matches('/'), enc(&at.conversation_id));
        let mut tags = Vec::new();
        let mut entities = Vec::new();
        for (aad, name) in mentions {
            let who = Addressee { aad: Some(aad.clone()), name: name.clone() };
            if let Some((tag, e)) = who.at() {
                tags.push(tag);
                entities.extend(e.as_array().cloned().unwrap_or_default());
            }
        }
        let mut body = markdown_body(&if tags.is_empty() { text.to_string() } else { format!("{} {text}", tags.join(" ")) });
        if !entities.is_empty() {
            body["entities"] = Value::Array(entities);
        }
        match self.request_json(reqwest::Method::POST, &url, &body).await {
            // 提及被拒：改成不提及再送一次。
            Err(TeamsSendError::Http { status: 400, .. }) if !mentions.is_empty() => self.request_json(reqwest::Method::POST, &url, &markdown_body(text)).await.map(|_| ()),
            r => r.map(|_| ()),
        }
    }

    async fn update_card(&self, at: &CardRef, card: &Value) -> Result<(), TeamsSendError> {
        let url = format!("{}/v3/conversations/{}/activities/{}", at.service_url.trim().trim_end_matches('/'), enc(&at.conversation_id), enc(&at.message_id));
        let activity = serde_json::json!({"type": "message", "id": at.message_id, "attachments": [card_attachment(card)]});
        self.request_json(reqwest::Method::PUT, &url, &activity).await.map(|_| ())
    }

    async fn team_channels(&self, service_url: &str, team_id: &str) -> Result<Vec<(String, String)>, TeamsSendError> {
        let url = format!("{}/v3/teams/{}/conversations", service_url.trim().trim_end_matches('/'), enc(team_id));
        let v = self.request_json(reqwest::Method::GET, &url, &Value::Null).await?;
        let list = v.get("conversations").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(list
            .iter()
            .filter_map(|c| {
                let id = c.get("id").and_then(Value::as_str).filter(|i| !i.is_empty())?;
                Some((id.to_string(), c.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_string()))
            })
            .collect())
    }

    async fn team_members(&self, service_url: &str, team_id: &str) -> Result<Vec<TeamMember>, TeamsSendError> {
        let base = format!("{}/v3/conversations/{}/pagedmembers?pageSize=500", service_url.trim().trim_end_matches('/'), enc(team_id));
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let url = match &token {
                Some(t) => format!("{base}&continuationToken={}", enc(t)),
                None => base.clone(),
            };
            let v = self.request_json(reqwest::Method::GET, &url, &Value::Null).await?;
            for m in v.get("members").and_then(Value::as_array).into_iter().flatten() {
                let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string();
                let (user_id, aad) = (s("id"), s("aadObjectId").to_lowercase());
                if user_id.is_empty() || aad.is_empty() {
                    continue;
                }
                let email = Some(s("email")).filter(|e| !e.is_empty()).unwrap_or_else(|| s("userPrincipalName"));
                out.push(TeamMember { user_id, aad, name: s("name"), email, guest: s("userRole").eq_ignore_ascii_case("guest") });
            }
            token = v.get("continuationToken").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string);
            if token.is_none() || out.len() >= MAX_TEAM_MEMBERS {
                break;
            }
        }
        out.truncate(MAX_TEAM_MEMBERS);
        Ok(out)
    }

    async fn send_typing(&self, conv: &ConvRef) -> Result<(), TeamsSendError> {
        self.send_bodies(conv, &[serde_json::json!({"type": "typing"})]).await.map(|_| ())
    }

    async fn send_image(&self, conv: &ConvRef, name: &str, img: &crate::inline_image::Inline) -> Result<(), TeamsSendError> {
        let body = serde_json::json!({"type": "message", "attachments": [{"contentType": img.mime, "contentUrl": img.data_url, "name": name}]});
        self.send_bodies(conv, &[body]).await.map(|_| ())
    }

    async fn upload_channel_file(&self, group_id: &str, channel_id: &str, name: &str, bytes: Vec<u8>) -> Result<String, TeamsSendError> {
        let folder = self.graph_json(reqwest::Method::GET, &format!("{}/v1.0/teams/{}/channels/{}/filesFolder", self.graph_base, enc(group_id), enc(channel_id)), None).await?;
        let (Some(drive), Some(id)) = (folder.pointer("/parentReference/driveId").and_then(Value::as_str), folder.get("id").and_then(Value::as_str)) else {
            return Err(TeamsSendError::Http { status: 200, detail: "頻道檔案資料夾的回應缺少 id".into() });
        };
        // 單檔上限 20 MB，簡單上傳（上限 250 MB）就夠；upload session 的應用程式權限要 Sites.ReadWrite.All，不用。
        let url = format!("{}/v1.0/drives/{}/items/{}:/{}:/content", self.graph_base, enc(drive), enc(id), enc(name));
        let item = self.graph_json(reqwest::Method::PUT, &url, Some(bytes)).await?;
        item.get("webUrl").and_then(Value::as_str).filter(|u| graph_file_url_ok(u)).map(str::to_string).ok_or_else(|| TeamsSendError::Http { status: 200, detail: "上傳後沒有拿到檔案連結".into() })
    }

    async fn channel_files(&self, m: &crate::teams_source::ChannelMsg) -> Result<ChannelFiles, TeamsSendError> {
        let base = format!("{}/v1.0/teams/{}/channels/{}/messages/{}", self.graph_base, enc(&m.group_id), enc(&m.channel_id), enc(&m.root_id));
        let url = match &m.reply_id {
            Some(r) => format!("{base}/replies/{}", enc(r)),
            None => base,
        };
        let token = self.graph_token(false).await?;
        let res = self
            .client
            .get(&url)
            .bearer_auth(&token)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| TeamsSendError::Network(format!("讀頻道訊息連線失敗：{}", e.without_url())))?;
        let status = res.status().as_u16();
        let text = res.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(TeamsSendError::Http { status, detail: format!("讀頻道訊息失敗（需要 ChannelMessage.Read.All 並經管理員同意）：{}", detail_of(&text)) });
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| TeamsSendError::Http { status, detail: "頻道訊息回應不是 JSON".into() })?;
        let mut out = ChannelFiles::default();
        let types: Vec<&str> = v.get("attachments").and_then(Value::as_array).into_iter().flatten().map(|a| a.get("contentType").and_then(Value::as_str).unwrap_or("?")).collect();
        log::info!("Teams Graph 訊息的附件類型：{types:?}");
        for a in v.get("attachments").and_then(Value::as_array).into_iter().flatten() {
            if a.get("contentType").and_then(Value::as_str) != Some("reference") {
                continue;
            }
            let Some(file_url) = a.get("contentUrl").and_then(Value::as_str).filter(|u| graph_file_url_ok(u)) else { continue };
            if out.files.len() + out.failed >= crate::attach::MAX_FILES {
                break;
            }
            let name = a.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_string();
            let dl = format!("{}/v1.0/shares/{}/driveItem/content", self.graph_base, share_id(file_url));
            let gtoken = self.graph_token(false).await?;
            match fetch_bytes(&self.client, &dl, Some(&gtoken)).await {
                Ok(bytes) => out.files.push((name, bytes)),
                Err(e) => {
                    log::warn!("Teams 頻道檔案下載失敗：{e}");
                    out.failed += 1;
                }
            }
        }
        Ok(out)
    }

    async fn download(&self, a: &crate::teams_source::TeamsAttachment, service_url: &str) -> Result<Vec<u8>, TeamsSendError> {
        if !download_url_ok(a, service_url, self.allow_insecure_downloads) {
            return Err(TeamsSendError::Http { status: 0, detail: "附件網址不安全，略過".into() });
        }
        let token = match a.auth {
            crate::teams_source::AttachAuth::BotToken => Some(self.token(false).await?),
            crate::teams_source::AttachAuth::PreAuthorized => None,
        };
        fetch_bytes(&self.client, &a.url, token.as_deref()).await
    }
}

/// 依 UTF-8 位元組切段：每段 ≤ `max_bytes`、不拆字元、優先在換行處切（換行留在前一段）。
/// 各段依序接起來等於原文。
pub fn split_utf8(text: &str, max_bytes: usize) -> Vec<String> {
    let max = max_bytes.max(4); // 至少放得下一個 UTF-8 字元
    let mut out = Vec::new();
    let mut rest = text;
    while rest.len() > max {
        let mut cut = max;
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        if let Some(nl) = rest[..cut].rfind('\n') {
            cut = nl + 1;
        }
        out.push(rest[..cut].to_string());
        rest = &rest[cut..];
    }
    if !rest.is_empty() || out.is_empty() {
        out.push(rest.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(parts: &[String], original: &str, max: usize) {
        assert_eq!(parts.concat(), original, "接回去要等於原文");
        for p in parts {
            assert!(p.len() <= max, "段落 {} 位元組超過 {max}", p.len());
            assert!(!p.is_empty());
        }
    }

    #[test]
    fn short_text_and_text_exactly_at_the_limit_stay_in_one_piece() {
        assert_eq!(split_utf8("hello", 10), vec!["hello".to_string()]);
        let exact = "a".repeat(10);
        assert_eq!(split_utf8(&exact, 10), vec![exact.clone()]);
        assert_eq!(split_utf8(&"a".repeat(11), 10), vec!["a".repeat(10), "a".to_string()]);
    }

    #[test]
    fn splits_prefer_the_last_newline_within_the_limit() {
        let t = "line one\nline two\nline three";
        let parts = split_utf8(t, 20);
        assert_eq!(parts, vec!["line one\nline two\n".to_string(), "line three".to_string()]);
        check(&parts, t, 20);
    }

    #[test]
    fn full_width_characters_are_never_cut_in_half() {
        let t = "中文字".repeat(10); // 每字 3 位元組，共 90
        let parts = split_utf8(&t, 10);
        check(&parts, &t, 10);
        assert!(parts.iter().all(|p| p.chars().count() == 3), "10 位元組只放得下 3 個全形字：{parts:?}");
    }

    #[test]
    fn a_very_long_line_without_newlines_is_cut_at_the_limit() {
        let t = format!("{}\n{}", "短", "長".repeat(50_000));
        let parts = split_utf8(&t, MAX_MESSAGE_BYTES);
        check(&parts, &t, MAX_MESSAGE_BYTES);
        assert_eq!(parts[0], "短\n", "第一段在換行處切");
        assert!(parts.len() >= 3);
    }

    #[test]
    fn the_secret_never_appears_in_debug_output() {
        let api = HttpTeamsApi::new("app", "tenant", "SUPER-SECRET-VALUE");
        assert!(!format!("{api:?}").contains("SUPER-SECRET-VALUE"));
    }

    fn att(url: &str, auth: crate::teams_source::AttachAuth) -> crate::teams_source::TeamsAttachment {
        crate::teams_source::TeamsAttachment { name: "a".into(), url: url.into(), auth, is_image: true }
    }

    #[test]
    fn the_bot_token_only_goes_to_the_bot_framework_host_that_sent_the_message() {
        use crate::teams_source::AttachAuth::BotToken;
        let svc = "https://smba.trafficmanager.net/amer/";
        assert!(download_url_ok(&att("https://smba.trafficmanager.net/amer/v3/attachments/1/views/original", BotToken), svc, false));
        assert!(!download_url_ok(&att("https://evil.example.com/x", BotToken), svc, false), "別的主機絕不能收到 token");
        assert!(!download_url_ok(&att("https://smba.trafficmanager.net.evil.com/x", BotToken), svc, false), "只是前綴相同的主機不算");
        assert!(!download_url_ok(&att("http://smba.trafficmanager.net/x", BotToken), svc, false), "降成 http 不行");
        assert!(!download_url_ok(&att("https://smba.trafficmanager.net:8443/x", BotToken), svc, false), "不同埠不行");
        assert!(!download_url_ok(&att("not a url", BotToken), svc, false));
    }

    #[test]
    fn pre_authorized_links_must_be_https_and_never_point_at_an_address_or_localhost() {
        use crate::teams_source::AttachAuth::PreAuthorized;
        let svc = "https://smba.trafficmanager.net/amer/";
        assert!(download_url_ok(&att("https://contoso.sharepoint.com/dl?tempauth=1", PreAuthorized), svc, false));
        for bad in ["http://contoso.sharepoint.com/x", "https://127.0.0.1/x", "https://10.0.0.5/x", "https://[::1]/x", "https://localhost/x", "file:///etc/passwd"] {
            assert!(!download_url_ok(&att(bad, PreAuthorized), svc, false), "{bad} 要擋下");
        }
    }
}
