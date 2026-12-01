//! Microsoft Graph 客戶端（只讀 Teams 頻道需要的端點）。
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::de::DeserializeOwned;
use serde::Deserialize;

pub const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0";
const MAX_RETRIES: u32 = 5;
/// 單一附件下載的大小上限。
pub const MAX_DOWNLOAD_BYTES: usize = 100 * 1024 * 1024;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum GraphError {
    #[error("權限不足（403）：{0}")]
    Forbidden(String),
    #[error("登入已失效（401），請重新登入")]
    Unauthorized,
    #[error("找不到資源（404）")]
    NotFound,
    #[error("Graph 請求失敗：{0}")]
    Other(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphTeam {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphChannel {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphIdentity {
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GraphFrom {
    #[serde(default)]
    pub user: Option<GraphIdentity>,
    #[serde(default)]
    pub application: Option<GraphIdentity>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphBody {
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphAttachment {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub content_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphMessage {
    pub id: String,
    #[serde(default)]
    pub message_type: Option<String>,
    pub created_date_time: String,
    #[serde(default)]
    pub last_modified_date_time: Option<String>,
    #[serde(default)]
    pub deleted_date_time: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub from: Option<GraphFrom>,
    #[serde(default)]
    pub body: GraphBody,
    #[serde(default)]
    pub attachments: Vec<GraphAttachment>,
    #[serde(default)]
    pub web_url: Option<String>,
}

impl GraphMessage {
    pub fn is_user_message(&self) -> bool {
        matches!(self.message_type.as_deref(), None | Some("message"))
    }
    pub fn is_deleted(&self) -> bool {
        self.deleted_date_time.is_some()
    }
    pub fn author(&self) -> String {
        self.from
            .as_ref()
            .and_then(|f| f.user.as_ref().or(f.application.as_ref()))
            .and_then(|i| i.display_name.clone())
            .unwrap_or_else(|| "未知".to_string())
    }
}

#[derive(Debug, Deserialize)]
struct Page<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink", default)]
    next_link: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum MessageFilter<'a> {
    All,
    ModifiedSince(&'a str),
    CreatedSince(&'a str),
}

pub struct GraphClient {
    http: reqwest::Client,
    /// 下載專用：不設總逾時（大檔／慢網路），只限連線與「兩次讀取之間」的靜默時間。
    download_http: reqwest::Client,
    base: String,
    token: String,
}

fn short(s: &str) -> String {
    s.chars().take(200).collect()
}

impl GraphClient {
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .expect("reqwest client"),
            download_http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(60))
                .build()
                .expect("reqwest download client"),
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
        }
    }

    async fn send(&self, url: &str) -> Result<reqwest::Response, GraphError> {
        self.send_with(&self.http, url).await
    }

    async fn send_with(&self, client: &reqwest::Client, url: &str) -> Result<reqwest::Response, GraphError> {
        let mut attempt = 0;
        loop {
            let resp = client
                .get(url)
                .bearer_auth(&self.token)
                .send()
                .await
                .map_err(|e| GraphError::Other(e.to_string()))?;
            let status = resp.status();
            if status.as_u16() == 429 && attempt < MAX_RETRIES {
                let secs = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(2)
                    .min(60);
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(secs)).await;
                continue;
            }
            if status.is_success() {
                return Ok(resp);
            }
            let body = resp.text().await.unwrap_or_default();
            return Err(match status.as_u16() {
                401 => GraphError::Unauthorized,
                403 => GraphError::Forbidden(short(&body)),
                404 => GraphError::NotFound,
                s => GraphError::Other(format!("HTTP {s}: {}", short(&body))),
            });
        }
    }

    async fn get_paged<T: DeserializeOwned>(&self, first: String) -> Result<Vec<T>, GraphError> {
        let mut out = Vec::new();
        let mut url = first;
        loop {
            let page: Page<T> = self
                .send(&url)
                .await?
                .json()
                .await
                .map_err(|e| GraphError::Other(format!("回應格式錯誤：{e}")))?;
            out.extend(page.value);
            match page.next_link {
                Some(next) => {
                    self.check_same_origin(&next)?;
                    url = next;
                }
                None => return Ok(out),
            }
        }
    }

    /// @odata.nextLink 會被帶著 bearer token 再請求一次，所以必須與 base 同 scheme／host／port。
    fn check_same_origin(&self, link: &str) -> Result<(), GraphError> {
        let reject = || GraphError::Other("分頁連結指向非預期網域，已拒絕".to_string());
        let a = url::Url::parse(link).map_err(|_| reject())?;
        let b = url::Url::parse(&self.base).map_err(|_| reject())?;
        if a.scheme() == b.scheme()
            && a.host_str() == b.host_str()
            && a.port_or_known_default() == b.port_or_known_default()
        {
            Ok(())
        } else {
            Err(reject())
        }
    }

    pub async fn list_teams(&self) -> Result<Vec<GraphTeam>, GraphError> {
        self.get_paged(format!("{}/me/joinedTeams", self.base)).await
    }

    pub async fn list_channels(&self, team_id: &str) -> Result<Vec<GraphChannel>, GraphError> {
        self.get_paged(format!("{}/teams/{team_id}/channels", self.base)).await
    }

    pub async fn list_root_messages(
        &self,
        team_id: &str,
        channel_id: &str,
        filter: MessageFilter<'_>,
    ) -> Result<Vec<GraphMessage>, GraphError> {
        let mut url = format!("{}/teams/{team_id}/channels/{channel_id}/messages?$top=50", self.base);
        match filter {
            MessageFilter::All => {}
            MessageFilter::ModifiedSince(ts) => url.push_str(&format!(
                "&$orderby=lastModifiedDateTime%20desc&$filter=lastModifiedDateTime%20gt%20{ts}"
            )),
            MessageFilter::CreatedSince(ts) => url.push_str(&format!(
                "&$orderby=createdDateTime%20desc&$filter=createdDateTime%20gt%20{ts}"
            )),
        }
        self.get_paged(url).await
    }

    pub async fn list_replies(
        &self,
        team_id: &str,
        channel_id: &str,
        message_id: &str,
    ) -> Result<Vec<GraphMessage>, GraphError> {
        self.get_paged(format!(
            "{}/teams/{team_id}/channels/{channel_id}/messages/{message_id}/replies?$top=50",
            self.base
        ))
        .await
    }

    /// 下載附件（SharePoint／OneDrive 連結）。需要 Files.Read.All。
    pub async fn download_shared_file(&self, content_url: &str) -> Result<Vec<u8>, GraphError> {
        self.download_shared_file_limited(content_url, MAX_DOWNLOAD_BYTES).await
    }

    /// 串流下載，累積超過 `max_bytes` 就中止（不讀完整個 body）。
    pub async fn download_shared_file_limited(&self, content_url: &str, max_bytes: usize) -> Result<Vec<u8>, GraphError> {
        use futures_util::StreamExt;
        let too_big = || GraphError::Other(format!("附件超過大小上限（{} MB）", max_bytes / (1024 * 1024)));
        let encoded = format!("u!{}", URL_SAFE_NO_PAD.encode(content_url));
        let url = format!("{}/shares/{encoded}/driveItem/content", self.base);
        let resp = self.send_with(&self.download_http, &url).await?;
        if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
            return Err(too_big());
        }
        let mut out: Vec<u8> = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| GraphError::Other(e.to_string()))?;
            if out.len() + chunk.len() > max_bytes {
                return Err(too_big());
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}
