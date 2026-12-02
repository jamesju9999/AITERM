//! LINE 送達：token 池優先（免費 reply）、等不到再依政策兜底 push。
use crate::line_server;

pub const TOKEN_TTL_SECS: i64 = 55;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    ReplyPool,
    ReplyButton,
    Push,
}
impl Channel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::ReplyPool => "reply_pool",
            Channel::ReplyButton => "reply_button",
            Channel::Push => "push",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Delivered(Channel),
    Queued,
    NeedsStaff(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError {
    InvalidToken,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quota {
    pub limited: bool,
    pub value: Option<u64>,
}

#[async_trait::async_trait]
pub trait LineApi: Send + Sync {
    /// 用 replyToken 送最多 5 個文字物件（呼叫端已切段／合併）。400「Invalid reply token」要回 `InvalidToken`。
    async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError>;
    /// push 到 `to`（已切段，≤5 個物件）。
    async fn push(&self, to: &str, texts: &[String]) -> Result<(), String>;
    /// group 或 room（依 id 開頭 C／R）。
    async fn member_count(&self, chat_id: &str) -> Option<u32>;
    async fn quota(&self) -> Option<Quota>;
    async fn consumption(&self) -> Option<u64>;
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub push_after_secs: u32,
    pub group_push_max_members: u32,
    pub warn_pct: u32,
    pub stop_group_push_pct: u32,
    pub daily_cap_per_chat: u32,
    pub ack_with_button: bool,
}

impl From<&crate::config::GlobalConfig> for Policy {
    fn from(g: &crate::config::GlobalConfig) -> Self {
        Policy {
            push_after_secs: g.line_push_after_secs,
            group_push_max_members: g.line_group_push_max_members,
            warn_pct: g.line_warn_pct,
            stop_group_push_pct: g.line_stop_group_push_pct,
            daily_cap_per_chat: g.line_daily_cap_per_chat,
            ack_with_button: g.line_ack_with_button,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushDecision {
    Wait,
    Push,
    NeedsStaff(String),
}

pub struct HttpLineApi {
    pub base: String,
    pub token: String,
}

const QUERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

impl HttpLineApi {
    async fn get_json(&self, path: &str) -> Option<serde_json::Value> {
        let res = reqwest::Client::new().get(format!("{}{path}", self.base)).bearer_auth(&self.token).timeout(QUERY_TIMEOUT).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        res.json().await.ok()
    }
}

#[async_trait::async_trait]
impl LineApi for HttpLineApi {
    async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError> {
        let messages: Vec<_> = texts.iter().map(|t| serde_json::json!({ "type": "text", "text": t })).collect();
        let res = reqwest::Client::new()
            .post(format!("{}/v2/bot/message/reply", self.base))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "replyToken": token, "messages": messages }))
            .send()
            .await
            .map_err(|e| ReplyError::Other(format!("LINE reply 失敗：{e}")))?;
        let status = res.status();
        if status.is_success() {
            return Ok(());
        }
        let detail = res.json::<serde_json::Value>().await.ok().and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_string)).unwrap_or_default();
        if status.as_u16() == 400 && detail.to_lowercase().contains("invalid reply token") {
            return Err(ReplyError::InvalidToken);
        }
        Err(ReplyError::Other(format!("LINE reply 失敗：HTTP {status} {detail}").trim_end().to_string()))
    }

    async fn push(&self, to: &str, texts: &[String]) -> Result<(), String> {
        line_server::push_segments(&self.base, &self.token, to, texts).await
    }

    async fn member_count(&self, chat_id: &str) -> Option<u32> {
        let kind = match chat_id.chars().next()? {
            'C' | 'c' => "group",
            'R' | 'r' => "room",
            _ => return None,
        };
        let v = self.get_json(&format!("/v2/bot/{kind}/{chat_id}/members/count")).await?;
        v.get("count")?.as_u64().map(|n| n as u32)
    }

    async fn quota(&self) -> Option<Quota> {
        let v = self.get_json("/v2/bot/message/quota").await?;
        match v.get("type")?.as_str()? {
            "limited" => Some(Quota { limited: true, value: v.get("value").and_then(|x| x.as_u64()) }),
            "none" => Some(Quota { limited: false, value: None }),
            _ => None,
        }
    }

    async fn consumption(&self) -> Option<u64> {
        self.get_json("/v2/bot/message/quota/consumption").await?.get("totalUsage")?.as_u64()
    }
}
