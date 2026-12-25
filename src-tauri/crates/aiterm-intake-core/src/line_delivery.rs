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

/// 一個要送出的訊息物件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutMessage {
    Text(String),
    /// 兩個公開的 HTTPS 網址（原圖、預覽圖）。
    Image { original: String, preview: String },
    /// 已組好的 LINE 訊息物件（訊息平台的按鈕訊息）。
    Raw(serde_json::Value),
}

impl OutMessage {
    fn json(&self) -> serde_json::Value {
        match self {
            OutMessage::Text(t) => serde_json::json!({ "type": "text", "text": t }),
            OutMessage::Raw(v) => v.clone(),
            OutMessage::Image { original, preview } => serde_json::json!({ "type": "image", "originalContentUrl": original, "previewImageUrl": preview }),
        }
    }
}

/// 全部是文字時取出文字；有圖片就回 `None`。
fn only_texts(msgs: &[OutMessage]) -> Option<Vec<String>> {
    msgs.iter().map(|m| if let OutMessage::Text(t) = m { Some(t.clone()) } else { None }).collect()
}

const NO_IMAGES: &str = "這個 LINE 連線不支援圖片";

#[async_trait::async_trait]
pub trait LineApi: Send + Sync {
    /// 同 `reply`，但可以含圖片。預設只會送文字。
    async fn reply_messages(&self, token: &str, msgs: &[OutMessage]) -> Result<(), ReplyError> {
        match only_texts(msgs) {
            Some(t) => self.reply(token, &t).await,
            None => Err(ReplyError::Other(NO_IMAGES.into())),
        }
    }
    /// 同 `push`，但可以含圖片。`key` 是重試用的固定值：同一份內容重送時 LINE 不會重複送給對方。
    async fn push_messages(&self, to: &str, msgs: &[OutMessage], _key: &str) -> Result<(), String> {
        match only_texts(msgs) {
            Some(t) => self.push(to, &t).await,
            None => Err(NO_IMAGES.into()),
        }
    }
    /// 圖片公開網址的開頭（由 LINE 後台登記的 webhook 網址推出）。
    async fn public_base(&self, _channel: &str) -> Result<String, String> {
        Err("查不到 LINE 的 webhook 網址，無法傳圖片".into())
    }
    /// 一對一聊天顯示載入動畫（`secs` 是 5 的倍數，5～60）。不是訊息，不計費。預設什麼都不做。
    async fn show_loading(&self, _user: &str, _secs: u32) -> Result<(), String> {
        Ok(())
    }
    /// 忘掉查過的公開網址（抓不到圖時：網址可能換了）。
    fn forget_base(&self, _channel: &str) {}
    /// 從公開網址抓一次圖，確認 LINE 抓得到。
    async fn check_image(&self, url: &str, expected: &[u8], timeout: std::time::Duration) -> Result<(), String> {
        crate::line_public::fetch_matches(url, expected, timeout).await
    }
    /// 用 replyToken 送最多 5 個文字物件（呼叫端已切段／合併）。400「Invalid reply token」要回 `InvalidToken`。
    async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError>;
    /// 用 replyToken 送一則文字，附一個 quick reply 的 postback 按鈕（`data` 上限 300、`label` 上限 20 字元）。
    async fn reply_with_button(&self, token: &str, text: &str, button_label: &str, postback_data: &str) -> Result<(), ReplyError>;
    /// 用 replyToken 送最多 5 個文字物件，最後一個附 quick reply 的 postback 按鈕（用在「還有後續」）。
    async fn reply_texts_with_button(&self, token: &str, texts: &[String], button_label: &str, postback_data: &str) -> Result<(), ReplyError>;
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

/// 沒設憑證時用的實作：所有呼叫都失敗（不 panic）。
pub struct NoCredentialsApi;

const NO_CREDENTIALS: &str = "尚未設定 LINE 的 Channel access token";

#[async_trait::async_trait]
impl LineApi for NoCredentialsApi {
    async fn reply(&self, _token: &str, _texts: &[String]) -> Result<(), ReplyError> {
        Err(ReplyError::Other(NO_CREDENTIALS.into()))
    }
    async fn reply_with_button(&self, _token: &str, _text: &str, _label: &str, _data: &str) -> Result<(), ReplyError> {
        Err(ReplyError::Other(NO_CREDENTIALS.into()))
    }
    async fn reply_texts_with_button(&self, _token: &str, _texts: &[String], _label: &str, _data: &str) -> Result<(), ReplyError> {
        Err(ReplyError::Other(NO_CREDENTIALS.into()))
    }
    async fn push(&self, _to: &str, _texts: &[String]) -> Result<(), String> {
        Err(NO_CREDENTIALS.into())
    }
    async fn member_count(&self, _chat_id: &str) -> Option<u32> {
        None
    }
    async fn quota(&self) -> Option<Quota> {
        None
    }
    async fn consumption(&self) -> Option<u64> {
        None
    }
}

/// 依憑證有無組出 API：有憑證用 HTTP，沒有就用永遠失敗的實作。
pub fn api_for(base: &str, token: Option<&str>) -> std::sync::Arc<dyn LineApi> {
    match token.filter(|t| !t.trim().is_empty()) {
        Some(t) => std::sync::Arc::new(HttpLineApi { base: base.to_string(), token: t.to_string() }),
        None => std::sync::Arc::new(NoCredentialsApi),
    }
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
        self.post_reply(token, messages).await
    }

    async fn reply_with_button(&self, token: &str, text: &str, button_label: &str, postback_data: &str) -> Result<(), ReplyError> {
        self.reply_texts_with_button(token, &[text.to_string()], button_label, postback_data).await
    }

    async fn reply_texts_with_button(&self, token: &str, texts: &[String], button_label: &str, postback_data: &str) -> Result<(), ReplyError> {
        if button_label.chars().count() > BUTTON_LABEL_MAX {
            return Err(ReplyError::Other(format!("按鈕文字超過 {BUTTON_LABEL_MAX} 字元")));
        }
        if postback_data.chars().count() > POSTBACK_DATA_MAX {
            return Err(ReplyError::Other(format!("postback data 超過 {POSTBACK_DATA_MAX} 字元")));
        }
        if texts.is_empty() || texts.len() > MAX_PER_REQUEST {
            return Err(ReplyError::Other("一次 reply 要 1 到 5 個訊息物件".into()));
        }
        // quick reply 要掛在最後一個訊息物件上。
        let mut messages: Vec<_> = texts.iter().map(|t| serde_json::json!({ "type": "text", "text": t })).collect();
        if let Some(last) = messages.last_mut() {
            last["quickReply"] = serde_json::json!({ "items": [{ "type": "action", "action": { "type": "postback", "label": button_label, "data": postback_data, "displayText": button_label } }] });
        }
        self.post_reply(token, messages).await
    }

    async fn push(&self, to: &str, texts: &[String]) -> Result<(), String> {
        line_server::push_segments(&self.base, &self.token, to, texts).await
    }

    async fn reply_messages(&self, token: &str, msgs: &[OutMessage]) -> Result<(), ReplyError> {
        self.post_reply(token, msgs.iter().map(OutMessage::json).collect()).await
    }

    async fn push_messages(&self, to: &str, msgs: &[OutMessage], key: &str) -> Result<(), String> {
        for (n, batch) in msgs.chunks(MAX_PER_REQUEST).enumerate() {
            let messages: Vec<_> = batch.iter().map(OutMessage::json).collect();
            line_server::push_batch(&self.base, &self.token, to, messages, Some(&retry_key(key, n))).await?;
        }
        Ok(())
    }

    async fn public_base(&self, channel: &str) -> Result<String, String> {
        let key = self.base_key(channel);
        if let Some((b, at)) = BASES.lock().get(&key) {
            if at.elapsed() < BASE_TTL {
                return Ok(b.clone());
            }
        }
        let v = self.get_json("/v2/bot/channel/webhook/endpoint").await.ok_or("查不到 LINE 的 webhook 網址（token 無效或連不上 LINE），無法傳圖片")?;
        let b = crate::line_public::base_from_endpoint(v.get("endpoint").and_then(|e| e.as_str()).unwrap_or_default(), channel)?;
        BASES.lock().insert(key, (b.clone(), std::time::Instant::now()));
        Ok(b)
    }

    async fn show_loading(&self, user: &str, secs: u32) -> Result<(), String> {
        let res = reqwest::Client::new().post(format!("{}/v2/bot/chat/loading/start", self.base)).bearer_auth(&self.token).timeout(QUERY_TIMEOUT)
            .json(&serde_json::json!({ "chatId": user, "loadingSeconds": secs })).send().await.map_err(|e| e.to_string())?;
        if res.status().is_success() { Ok(()) } else { Err(format!("HTTP {}", res.status())) }
    }

    fn forget_base(&self, channel: &str) {
        BASES.lock().remove(&self.base_key(channel));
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

/// 查過的公開網址：（API 位址＋token 的雜湊＋頻道）→（網址開頭, 何時查的）。延後送出時只有幾秒可用，不能每次都問 LINE。
static BASES: parking_lot::Mutex<std::collections::BTreeMap<String, (String, std::time::Instant)>> = parking_lot::Mutex::new(std::collections::BTreeMap::new());
const BASE_TTL: std::time::Duration = std::time::Duration::from_secs(600);

impl HttpLineApi {
    fn base_key(&self, channel: &str) -> String {
        use sha2::Digest;
        format!("{:x}|{channel}", sha2::Sha256::digest(format!("{}|{}", self.base, self.token).as_bytes()))
    }
}

/// 由內容算出固定的 UUID（`X-Line-Retry-Key` 的格式要求）。
fn retry_key(key: &str, batch: usize) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(format!("{key}#{batch}").as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h[..16]);
    uuid::Builder::from_random_bytes(b).into_uuid().to_string()
}

const BUTTON_LABEL_MAX: usize = 20;
const POSTBACK_DATA_MAX: usize = 300;

impl HttpLineApi {
    async fn post_reply(&self, token: &str, messages: Vec<serde_json::Value>) -> Result<(), ReplyError> {
        let res = reqwest::Client::new()
            .post(format!("{}/v2/bot/message/reply", self.base))
            .bearer_auth(&self.token)
            .timeout(std::time::Duration::from_secs(30))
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
}

use crate::line_source::{self, MAX_PER_REQUEST, SEGMENT_CHARS};
use crate::line_store::{self, OutboxRow};
use crate::store;
use sqlx::SqlitePool;

#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub pool: &'a SqlitePool,
    /// LINE 頻道（官方帳號）id；預設頻道是 `line_channels::DEFAULT_CHANNEL`。
    pub channel: &'a str,
    pub api: &'a dyn LineApi,
    pub policy: &'a Policy,
    pub usage_pct: Option<u32>,
    pub now: i64,
}

const MEMBER_CACHE_TTL: i64 = 3600;
const MAX_TRIES: i64 = 5;
const STALE_CLAIM_SECS: i64 = 120;
const TOKEN_KEEP_SECS: i64 = 300;

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

/// 切段並濾掉只剩空白的段落（LINE 會以 400 拒收）。
fn segments(text: &str) -> Vec<String> {
    line_source::split_message(text, SEGMENT_CHARS).into_iter().filter(|p| !p.trim().is_empty()).collect()
}

fn day_of(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().format("%Y-%m-%d").to_string()
}

/// 今天 00:00（UTC）的秒數；每日上限以 UTC 日界線計算。
fn day_start(now: i64) -> i64 {
    now - now.rem_euclid(86_400)
}

/// 純函式：到 push_after 前 Wait；群組依門檻與用量決定 Push 或 NeedsStaff；私訊一律 Push。
pub fn decide_push(row: &OutboxRow, now: i64, is_group: bool, members: Option<u32>, policy: &Policy, usage_pct: Option<u32>) -> PushDecision {
    if now < row.push_after {
        return PushDecision::Wait;
    }
    if !is_group {
        return PushDecision::Push;
    }
    if policy.group_push_max_members == 0 {
        return PushDecision::NeedsStaff("群組不 push（設定）".into());
    }
    if let Some(p) = usage_pct {
        if p >= policy.stop_group_push_pct {
            return PushDecision::NeedsStaff(format!("本月額度已達 {p}%，群組不 push"));
        }
    }
    match members {
        None => PushDecision::NeedsStaff("查不到群組人數".into()),
        Some(n) if n > policy.group_push_max_members => PushDecision::NeedsStaff(format!("群組 {n} 人，超過門檻 {}", policy.group_push_max_members)),
        Some(_) => PushDecision::Push,
    }
}

/// 送出成功後的收尾：項目標為已寄出、群組記前情、記用量、清 outbox。
async fn finalize(ctx: &Ctx<'_>, row: &OutboxRow, channel: Channel, msgs: &[OutMessage], est_cost: i64) -> Result<(), String> {
    let images = msgs.iter().filter(|m| matches!(m, OutMessage::Image { .. })).count();
    // 先把題目標成已寄出：之後任何一步出錯，都不會再送一次給客戶。
    store::mark_sent(ctx.pool, &row.item_id).await.map_err(db)?;
    if images > 0 {
        crate::line_public::mark_sent(ctx.pool, &row.image_tokens()).await.ok();
    }
    if line_source::is_chat_key(&row.chat) {
        let text = if images > 0 { format!("{}\n（附 {images} 張圖片）", row.text) } else { row.text.clone() };
        let new = line_store::NewMessage { chat: &row.chat, msg_id: &format!("ai-{}", row.item_id), user_id: "", name: "AI 助理", text: &text, ts: ctx.now, outgoing: true };
        line_store::insert_message(ctx.pool, &new).await.ok();
    }
    line_store::usage_add(ctx.pool, ctx.channel, &day_of(ctx.now), &row.chat, channel.as_str(), msgs.len() as i64, est_cost).await.map_err(db)?;
    line_store::outbox_delete(ctx.pool, &row.item_id).await.map_err(db)
}

/// 這一筆要送的全部物件：文字在前、圖片在後。有圖片時先確認外面抓得到（LINE 對無效網址照樣回成功，客戶只會看到破圖）。
/// 人員等待期間移除的圖片會略過。
/// `check`＝檢查最多花多久；`None`＝剛剛才檢查過，不再檢查。
async fn messages_of(ctx: &Ctx<'_>, row: &OutboxRow, check: Option<std::time::Duration>) -> Result<Vec<OutMessage>, String> {
    let mut out: Vec<OutMessage> = segments(&row.text).into_iter().map(OutMessage::Text).collect();
    let mut files = Vec::new();
    for t in row.image_tokens() {
        files.extend(crate::line_public::get(ctx.pool, &t, ctx.now).await.map_err(db)?);
    }
    if !files.is_empty() {
        let base = match check {
            Some(t) => crate::line_public::verify(ctx.api, ctx.channel, &files, t).await?,
            None => ctx.api.public_base(ctx.channel).await?,
        };
        out.extend(files.iter().map(|f| OutMessage::Image { original: f.url(&base, "original"), preview: f.url(&base, "preview") }));
    }
    Ok(out)
}

/// 延後送出時，取用 token 之前的快速檢查（token 只有一分鐘）。
const QUICK_CHECK: std::time::Duration = std::time::Duration::from_secs(4);
/// 人員按寄出時的檢查，可以等久一點。
const FULL_CHECK: std::time::Duration = std::time::Duration::from_secs(20);

/// push 的估計成本：LINE 以「每次請求、每個收訊人」算 1 則，與請求裡有幾個物件無關。
fn push_cost(msgs: &[OutMessage], per: i64) -> i64 {
    msgs.len().div_ceil(MAX_PER_REQUEST) as i64 * per
}

/// 同一題、同一份內容（文字＋圖片）的重試用同一個值，不論是定時重試還是人員再按一次：
/// 上次其實已經送到、只是我們沒收到回應時，LINE 會擋下第二份。內容不同就是新的。
fn push_key(row: &OutboxRow) -> String {
    format!("{}|{}|{}", row.item_id, row.images, row.text)
}

/// 失敗一次：tries + 1，達上限轉人工。
async fn fail_once(ctx: &Ctx<'_>, item_id: &str, note: &str) -> Result<(), String> {
    let tries = line_store::outbox_bump_tries(ctx.pool, item_id).await.map_err(db)?;
    if tries >= MAX_TRIES {
        line_store::outbox_set_state(ctx.pool, item_id, "needs_staff", "", 0, note).await.map_err(db)?;
    }
    Ok(())
}

enum ReplySend {
    Sent,
    NoToken,
    Failed(String),
}

async fn send_reply(ctx: &Ctx<'_>, chat: &str, msgs: &[OutMessage]) -> Result<ReplySend, String> {
    for _ in 0..5 {
        let Some(token) = line_store::take_fresh_token(ctx.pool, ctx.channel, chat, ctx.now, TOKEN_TTL_SECS).await.map_err(db)? else {
            return Ok(ReplySend::NoToken);
        };
        match ctx.api.reply_messages(&token, msgs).await {
            Ok(()) => return Ok(ReplySend::Sent),
            Err(ReplyError::InvalidToken) => continue,
            Err(ReplyError::Other(m)) => return Ok(ReplySend::Failed(m)),
        }
    }
    Ok(ReplySend::NoToken)
}

/// 用免費 token 送出某聊天室 waiting 的項目。只送「整則能在一次 reply（≤5 物件）內送完」的項目。
///
/// 人員正在寄送的項目略過（它馬上會換成新內容）；`own` 是呼叫端自己正在寄的那一題。
/// 先認領再檢查圖片：檢查要花幾秒，期間內容不能被改、也不能被別的路徑送出。
async fn deliver_free(ctx: &Ctx<'_>, chat: &str, own: Option<&str>) -> Result<Vec<(String, Channel)>, String> {
    let rows = line_store::outbox_waiting_for_chat(ctx.pool, ctx.channel, chat).await.map_err(db)?;
    let mut items: Vec<(OutboxRow, Vec<OutMessage>)> = Vec::new();
    for r in rows {
        let n = segments(&r.text).len();
        if n == 0 || n + r.image_tokens().len() > MAX_PER_REQUEST || busy(ctx, &r.item_id, own) {
            continue;
        }
        // 有圖片的要先連外檢查：沒有免費 token 可用就別白忙。
        if !r.image_tokens().is_empty() && !line_store::has_fresh_token(ctx.pool, ctx.channel, chat, ctx.now, TOKEN_TTL_SECS).await.map_err(db)? {
            continue;
        }
        // 每一個都要先認領成功才納入；認領不到＝別人正在送，跳過。
        let Some(r) = line_store::outbox_claim_row(ctx.pool, &r.item_id, ctx.now, false).await.map_err(db)? else { continue };
        let why = match messages_of(ctx, &r, Some(QUICK_CHECK)).await {
            Ok(m) if !m.is_empty() && m.len() <= MAX_PER_REQUEST => {
                items.push((r, m));
                continue;
            }
            Ok(_) => None,
            Err(e) => Some(e),
        };
        // 圖片現在抓不到：放回去繼續等，不消耗 token。
        line_store::outbox_release(ctx.pool, &r.item_id).await.map_err(db)?;
        if let Some(e) = why {
            log::warn!("intake: LINE 圖片暫時無法送出：{e}");
        }
    }
    if items.is_empty() {
        return Ok(vec![]);
    }
    let result = deliver_claimed(ctx, chat, &items).await;
    // 沒送出（沒 token／失敗／沒輪到／中途出錯）的放回 waiting；已刪除或已轉人工的不受影響（只動 sending）。
    for (r, _) in &items {
        line_store::outbox_release(ctx.pool, &r.item_id).await.map_err(db)?;
    }
    result
}

async fn deliver_claimed(ctx: &Ctx<'_>, chat: &str, items: &[(OutboxRow, Vec<OutMessage>)]) -> Result<Vec<(String, Channel)>, String> {
    let total: usize = items.iter().map(|(_, s)| s.len()).sum();
    let groups: Vec<Vec<usize>> = if total <= MAX_PER_REQUEST { vec![(0..items.len()).collect()] } else { (0..items.len()).map(|i| vec![i]).collect() };
    let mut done = vec![];
    for g in groups {
        let msgs: Vec<OutMessage> = g.iter().flat_map(|&i| items[i].1.clone()).collect();
        match send_reply(ctx, chat, &msgs).await? {
            ReplySend::Sent => {
                for &i in &g {
                    finalize(ctx, &items[i].0, Channel::ReplyPool, &items[i].1, 0).await?;
                    done.push((items[i].0.item_id.clone(), Channel::ReplyPool));
                }
            }
            ReplySend::NoToken => break,
            ReplySend::Failed(m) => {
                for &i in &g {
                    fail_once(ctx, &items[i].0.item_id, &m).await?;
                }
                break;
            }
        }
    }
    Ok(done)
}

/// 人員正在寄送這一題（`own` 除外）。
fn busy(ctx: &Ctx<'_>, item_id: &str, own: Option<&str>) -> bool {
    own != Some(item_id) && crate::teams_server::is_sending(ctx.pool, item_id)
}

/// 圖片的公開網址連不上時，多久後再試 push；從排入起超過「等待時間＋這個上限」還不行才轉人工。
const IMAGE_RETRY_SECS: i64 = 60;
const IMAGE_GIVE_UP_SECS: i64 = 1800;

/// 兜底：到時間才問人數、依 `decide_push` 決定 push 或轉人工。回傳是否改變了狀態。
async fn push_row(ctx: &Ctx<'_>, row: &OutboxRow, own: Option<&str>) -> Result<bool, String> {
    if ctx.now < row.push_after || busy(ctx, &row.item_id, own) {
        return Ok(false);
    }
    let Some(row) = &line_store::outbox_claim_row(ctx.pool, &row.item_id, ctx.now, false).await.map_err(db)? else { return Ok(false) };
    let result = push_row_claimed(ctx, row).await;
    // 還在 sending（等待中／失敗／出錯）就放回 waiting；已刪除或轉人工的不受影響。
    line_store::outbox_release(ctx.pool, &row.item_id).await.map_err(db)?;
    result
}

async fn push_row_claimed(ctx: &Ctx<'_>, row: &OutboxRow) -> Result<bool, String> {
    let is_group = line_source::is_chat_key(&row.chat);
    let to = line_source::reply_target(&row.chat).ok_or("無法判斷要回覆的 LINE 聊天室")?;
    let mut members = None;
    if is_group && ctx.policy.group_push_max_members > 0 && ctx.usage_pct.map_or(true, |p| p < ctx.policy.stop_group_push_pct) {
        members = line_store::member_count_cached(ctx.pool, ctx.channel, &row.chat, ctx.now, MEMBER_CACHE_TTL).await.map_err(db)?;
        if members.is_none() {
            members = ctx.api.member_count(&to).await;
            if let Some(n) = members {
                line_store::member_count_put(ctx.pool, ctx.channel, &row.chat, n, ctx.now).await.map_err(db)?;
            }
        }
    }
    match decide_push(row, ctx.now, is_group, members, ctx.policy, ctx.usage_pct) {
        PushDecision::Wait => Ok(false),
        PushDecision::NeedsStaff(why) => {
            line_store::outbox_set_state(ctx.pool, &row.item_id, "needs_staff", "", 0, &why).await.map_err(db)?;
            Ok(true)
        }
        PushDecision::Push => {
            let msgs = match messages_of(ctx, row, Some(FULL_CHECK)).await {
                Ok(m) => m,
                // 通道短暫中斷不該讓客戶的回覆馬上轉人工（轉了就不能再用免費 token）。
                Err(e) if ctx.now < row.created_at + i64::from(ctx.policy.push_after_secs) + IMAGE_GIVE_UP_SECS => {
                    line_store::outbox_delay(ctx.pool, &row.item_id, ctx.now + IMAGE_RETRY_SECS, &e).await.map_err(db)?;
                    return Ok(false);
                }
                Err(e) => {
                    line_store::outbox_set_state(ctx.pool, &row.item_id, "needs_staff", "", 0, &e).await.map_err(db)?;
                    return Ok(true);
                }
            };
            if msgs.is_empty() {
                line_store::outbox_set_state(ctx.pool, &row.item_id, "needs_staff", "", 0, "回覆內容是空的").await.map_err(db)?;
                return Ok(true);
            }
            match ctx.api.push_messages(&to, &msgs, &push_key(row)).await {
                Ok(()) => {
                    let per = if is_group { members.unwrap_or(0) as i64 } else { 1 };
                    finalize(ctx, row, Channel::Push, &msgs, push_cost(&msgs, per)).await?;
                }
                Err(e) if e.contains("額度已用完") => {
                    line_store::outbox_set_state(ctx.pool, &row.item_id, "needs_staff", "", 0, &e).await.map_err(db)?;
                }
                Err(e) => fail_once(ctx, &row.item_id, &e).await?,
            }
            Ok(true)
        }
    }
}

/// 項目要送出時呼叫。先試免費 token；沒有就寫入 outbox（push_after = now + push_after_secs）。
/// 成功送出時在這裡完成：mark_sent、群組的 outgoing 前情訊息、usage_add、outbox 刪除。
pub async fn enqueue(ctx: &Ctx<'_>, item_id: &str, chat: &str, text: &str) -> Result<Outcome, String> {
    enqueue_with(ctx, item_id, chat, text, "").await
}

/// 人員按寄出（或自動寄出）時的入口，桌面與 server 共用：帶上草稿的圖片，再交給 [`enqueue`]。
/// 已經轉人工、或 `force` 且還在等待的：用人員最新的內容直接 push。
/// 圖片處理或檢查失敗就回 `Err`，什麼都不送，原本排著的也不動。
///
/// 整段期間持有這題的寄送鎖：處理與檢查圖片要花幾秒，期間不能有第二個人寄同一題、增刪圖片，
/// 定時送出與「查看回覆」也會略過這題（否則客戶會收到兩份）。
pub async fn send_item(ctx: &Ctx<'_>, root: &std::path::Path, item_id: &str, chat: &str, text: &str, force: bool) -> Result<Outcome, String> {
    let _guard = crate::teams_server::SendGuard::take(ctx.pool, item_id).ok_or("這題正在寄送中，請稍候")?;
    let started = std::time::Instant::now();
    let n = segments(text).len();
    if n == 0 {
        return Err("回覆內容是空的".into());
    }
    let files: Vec<_> = crate::reply_files::list(ctx.pool, item_id).await.map_err(db)?.into_iter().filter(|f| f.rejected.is_none() && f.sent_at.is_none()).collect();
    if !files.is_empty() && n + files.len() > MAX_PER_REQUEST {
        return Err(format!("LINE 一次最多送 {MAX_PER_REQUEST} 則：文字占 {n} 則、圖片 {} 張，請減少圖片或縮短文字", files.len()));
    }
    // 同一張圖沿用之前發佈的網址：重試時內容才會和上次一樣，LINE 才擋得下重複的。
    let (published, fresh) = crate::line_public::publish_all(ctx.pool, root, item_id, &files, ctx.now).await?;
    let r = send_published(ctx, started, item_id, chat, text, force, &published).await;
    // 這次新發佈、最後沒用到的立刻撤銷；已經排入 outbox 或已經送給客戶的要留著。
    let queued = line_store::outbox_get(ctx.pool, item_id).await.map_err(db)?.map(|o| o.image_tokens()).unwrap_or_default();
    let sent = store::get_item(ctx.pool, item_id).await.map_err(db)?.is_some_and(|i| i.status == store::DONE);
    if !sent {
        let unused: Vec<String> = fresh.into_iter().filter(|t| !queued.contains(t)).collect();
        crate::line_public::revoke(ctx.pool, &unused).await.map_err(db)?;
    }
    r
}

async fn send_published(ctx: &Ctx<'_>, started: std::time::Instant, item_id: &str, chat: &str, text: &str, force: bool, published: &[crate::line_public::Public]) -> Result<Outcome, String> {
    let mut images = String::new();
    if !published.is_empty() {
        crate::line_public::verify(ctx.api, ctx.channel, published, FULL_CHECK).await?;
        images = serde_json::to_string(&published.iter().map(|p| &p.token).collect::<Vec<_>>()).map_err(|e| e.to_string())?;
    }
    // 檢查可能花了幾十秒：認領時間要用現在，否則會被當成失聯的認領而放回去重送。
    let ctx = &Ctx { now: ctx.now + started.elapsed().as_secs() as i64, ..*ctx };
    let state = line_store::outbox_get(ctx.pool, item_id).await.map_err(db)?.map(|r| r.state).unwrap_or_default();
    if state == "needs_staff" || (force && state == "waiting") {
        if !line_store::outbox_set_content(ctx.pool, item_id, text, &images).await.map_err(db)? {
            return Err("這題正在送出中，或剛剛已經送出".into());
        }
        return force_push_with(ctx, item_id, None).await.map(|_| Outcome::Delivered(Channel::Push));
    }
    enqueue_with(ctx, item_id, chat, text, &images).await
}

async fn enqueue_with(ctx: &Ctx<'_>, item_id: &str, chat: &str, text: &str, images: &str) -> Result<Outcome, String> {
    if segments(text).is_empty() {
        return Err("回覆內容是空的".into());
    }
    let cap = ctx.policy.daily_cap_per_chat as i64;
    if cap > 0 && line_store::count_outgoing_today(ctx.pool, chat, day_start(ctx.now)).await.map_err(db)? >= cap {
        return Ok(Outcome::NeedsStaff(format!("今日已達回覆上限 {cap} 則")));
    }
    let row = OutboxRow { item_id: item_id.into(), chat: chat.into(), text: text.into(), created_at: ctx.now, state: "waiting".into(), channel: String::new(), push_after: ctx.now + ctx.policy.push_after_secs as i64, ack_sent: 0, cost_estimate: 0, tries: 0, note: String::new(), line_channel: ctx.channel.into(), images: images.into() };
    if !line_store::outbox_enqueue(ctx.pool, &row).await.map_err(db)? {
        return Err("這題正在送出中，或剛剛已經送出".into());
    }
    let mut delivered = deliver_free(ctx, chat, Some(item_id)).await?;
    if !delivered.iter().any(|(id, _)| id == item_id) && ctx.policy.push_after_secs == 0 {
        if let Some(r) = line_store::outbox_get(ctx.pool, item_id).await.map_err(db)?.filter(|r| r.state == "waiting") {
            if push_row(ctx, &r, Some(item_id)).await? && line_store::outbox_get(ctx.pool, item_id).await.map_err(db)?.is_none() {
                delivered.push((item_id.into(), Channel::Push));
            }
        }
    }
    if let Some((_, ch)) = delivered.into_iter().find(|(id, _)| id == item_id) {
        return Ok(Outcome::Delivered(ch));
    }
    Ok(match line_store::outbox_get(ctx.pool, item_id).await.map_err(db)? {
        Some(r) if r.state == "needs_staff" => Outcome::NeedsStaff(r.note),
        _ => Outcome::Queued,
    })
}

/// 人員決定「立即用 push 送出」：無視等待時間、群組人數門檻與用量停止門檻。
/// 失敗（含 429）時 outbox 與狀態都維持原樣並回 `Err`。人數查得到就記群組成本，查不到記 0。
pub async fn force_push(ctx: &Ctx<'_>, item_id: &str) -> Result<(), String> {
    force_push_with(ctx, item_id, Some(FULL_CHECK)).await
}

async fn force_push_with(ctx: &Ctx<'_>, item_id: &str, check: Option<std::time::Duration>) -> Result<(), String> {
    let before = line_store::outbox_get(ctx.pool, item_id)
        .await
        .map_err(db)?
        .filter(|r| r.state == "waiting" || r.state == "needs_staff")
        .ok_or("這題沒有等待送出的 LINE 回覆")?;
    let is_group = line_source::is_chat_key(&before.chat);
    let to = line_source::reply_target(&before.chat).ok_or("無法判斷要回覆的 LINE 聊天室")?;
    // 先認領再檢查圖片：檢查要花幾秒，期間不能被別的路徑送出，圖片也不能被移除。
    let Some(row) = line_store::outbox_claim_row(ctx.pool, item_id, ctx.now, true).await.map_err(db)? else {
        return Err("這題正在送出中，或剛剛已經送出".into());
    };
    let result = match messages_of(ctx, &row, check).await {
        Ok(m) if m.is_empty() => Err("回覆內容是空的".into()),
        Ok(m) => force_push_claimed(ctx, &row, &to, &m, is_group).await,
        Err(e) => Err(e),
    };
    if result.is_err() {
        // 失敗要「狀態維持原樣」：還原成認領前的狀態（可能是 needs_staff，不能一律放回 waiting）。
        line_store::outbox_restore(ctx.pool, &before).await.map_err(db)?;
    }
    result
}

async fn force_push_claimed(ctx: &Ctx<'_>, row: &OutboxRow, to: &str, msgs: &[OutMessage], is_group: bool) -> Result<(), String> {
    let mut members = None;
    if is_group {
        members = line_store::member_count_cached(ctx.pool, ctx.channel, &row.chat, ctx.now, MEMBER_CACHE_TTL).await.map_err(db)?;
        if members.is_none() {
            members = ctx.api.member_count(to).await;
            if let Some(n) = members {
                line_store::member_count_put(ctx.pool, ctx.channel, &row.chat, n, ctx.now).await.map_err(db)?;
            }
        }
    }
    ctx.api.push_messages(to, msgs, &push_key(row)).await?;
    let per = if is_group { members.unwrap_or(0) as i64 } else { 1 };
    finalize(ctx, row, Channel::Push, msgs, push_cost(msgs, per)).await
}

/// 某聊天室剛有新 token（webhook 呼叫）：沖刷該聊天室所有 waiting。回傳實際送出的 item_id 清單。
pub async fn flush_chat(ctx: &Ctx<'_>, chat: &str) -> Result<Vec<String>, String> {
    Ok(deliver_free(ctx, chat, None).await?.into_iter().map(|(id, _)| id).collect())
}

/// 第二期按鈕上的文字與 postback 資料格式。這幾句是唯一會出現在 LINE 的系統文字；不含任何用量／額度資訊。
pub const ACK_TEXT: &str = "收到了，我正在處理您的問題。請稍等一下，再點下方「查看回覆」，我就把答案傳給您。";
pub const BUTTON_LABEL: &str = "查看回覆";
pub const BUTTON_DATA_PREFIX: &str = "p=";

pub fn button_data(item_id: &str) -> String {
    format!("{BUTTON_DATA_PREFIX}{item_id}")
}

/// 新題目入列後呼叫：開關開啟且這題還沒送過，就用這則事件的 token 免費 reply「已收到」＋按鈕。
/// 回傳 `true`＝這個 token 已被使用（成功或失敗都不重試），呼叫端不可再把它放進 token 池。
pub async fn ack_if_needed(ctx: &Ctx<'_>, item_id: &str, chat: &str, reply_token: &str) -> Result<bool, String> {
    if !ctx.policy.ack_with_button {
        return Ok(false);
    }
    if !line_store::ack_mark(ctx.pool, ctx.channel, item_id, ctx.now).await.map_err(db)? {
        return Ok(false);
    }
    // 即使它碰巧在池裡也先標成已用，避免被 `take_fresh_token` 重複取走。
    line_store::mark_token_used(ctx.pool, ctx.channel, chat, reply_token).await.map_err(db)?;
    if let Err(e) = ctx.api.reply_with_button(reply_token, ACK_TEXT, BUTTON_LABEL, &button_data(item_id)).await {
        log::debug!("intake: LINE 「已收到」按鈕送出失敗（不重試）：{e:?}");
    }
    Ok(true)
}

pub const WORKING_TEXT: &str = "還在處理中，請稍等一下再點「查看回覆」。";
pub const ALREADY_SENT_TEXT: &str = "這題的回覆已送出";
pub const MORE_TEXT: &str = "後面還有內容，請再點一次「查看回覆」。";
/// postback 資料裡項目編號的長度上限（編號是 UUID；官方 data 上限 300）。
const MAX_ITEM_ID_LEN: usize = 64;

/// 從 `p=<item_id>` 取出項目編號；格式不對回 `None`。
pub fn parse_button_data(data: &str) -> Option<&str> {
    let id = data.strip_prefix(BUTTON_DATA_PREFIX)?;
    (!id.is_empty() && id.len() <= MAX_ITEM_ID_LEN && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then_some(id)
}

/// 客戶點了【查看回覆】（或傳「查看回覆」）。用這個事件的新 token 免費回覆；任何情況 token 只用一次、不重試。
/// 回傳 `true`＝token 已被使用；`false`＝整個事件被忽略（格式不對、找不到項目、不是這個聊天室的題目），沒有回任何訊息。
pub async fn on_postback(ctx: &Ctx<'_>, pb: &line_source::Postback) -> Result<bool, String> {
    let Some(item_id) = parse_button_data(&pb.data) else { return Ok(false) };
    let Some(item) = store::get_item(ctx.pool, item_id).await.map_err(db)? else { return Ok(false) };
    if item.source != "line" {
        return Ok(false);
    }
    // 只有原本提問的聊天室可以取得答案：群組比群組編號、一對一比使用者編號。
    let from = match &pb.chat {
        Some(c) => line_source::sender_key(c),
        None if !pb.user_id.is_empty() => line_source::sender_key(&pb.user_id),
        None => return Ok(false),
    };
    if from != item.sender {
        return Ok(false);
    }
    let token = pb.reply_token.as_str();
    let data = button_data(item_id);
    let log_err = |what: &str, r: Result<(), ReplyError>| {
        if let Err(e) = r {
            log::debug!("intake: LINE {what}失敗（token 只用一次，不重試）：{e:?}");
        }
    };
    if let Some(row) = line_store::outbox_get(ctx.pool, item_id).await.map_err(db)? {
        let segs = segments(&row.text);
        if row.state == "waiting" && segs.is_empty() {
            return Ok(false);
        }
        // 先原子認領；認領不到（別人正在送）就當作「還在處理中」往下走，不重複送。
        let claimed = if row.state == "waiting" && !busy(ctx, item_id, None) { line_store::outbox_claim_row(ctx.pool, item_id, ctx.now, false).await.map_err(db)? } else { None };
        if let Some(row) = claimed {
            let segs = segments(&row.text);
            let msgs = match messages_of(ctx, &row, Some(QUICK_CHECK)).await {
                Ok(m) if !m.is_empty() => m,
                // 圖片現在抓不到：先請對方稍後再點，別送出破圖。
                r => {
                    line_store::outbox_release(ctx.pool, item_id).await.map_err(db)?;
                    log::warn!("intake: LINE 圖片暫時無法送出：{}", r.err().unwrap_or_default());
                    log_err("回覆「還在處理中」", ctx.api.reply_with_button(token, WORKING_TEXT, BUTTON_LABEL, &data).await);
                    return Ok(true);
                }
            };
            let sent: Result<(), String> = async {
            if msgs.len() <= MAX_PER_REQUEST {
                match ctx.api.reply_messages(token, &msgs).await {
                    Ok(()) => finalize(ctx, &row, Channel::ReplyButton, &msgs, 0).await?,
                    Err(e) => log_err("點按鈕回覆", Err(e)),
                }
            } else {
                // 一個 token 最多 5 個物件：4 段答案＋「還有後續」（附按鈕），剩下的留在 outbox。
                let take = MAX_PER_REQUEST - 1;
                let mut texts: Vec<String> = segs[..take].to_vec();
                texts.push(MORE_TEXT.into());
                match ctx.api.reply_texts_with_button(token, &texts, BUTTON_LABEL, &data).await {
                    Ok(()) => {
                        let rest = OutboxRow { text: segs[take..].concat(), ..row.clone() };
                        line_store::outbox_put(ctx.pool, &rest).await.map_err(db)?;
                        line_store::usage_add(ctx.pool, ctx.channel, &day_of(ctx.now), &row.chat, Channel::ReplyButton.as_str(), take as i64, 0).await.map_err(db)?;
                    }
                    Err(e) => log_err("點按鈕回覆", Err(e)),
                }
            }
            Ok(())
            }
            .await;
            // 已完成的項目已刪除；還有後續的已用 outbox_put 放回 waiting；其餘（失敗）在這裡放回。
            line_store::outbox_release(ctx.pool, item_id).await.map_err(db)?;
            sent?;
            return Ok(true);
        }
    }
    if item.status == store::DONE {
        log_err("回覆「已送出」", ctx.api.reply(token, &[ALREADY_SENT_TEXT.to_string()]).await);
        return Ok(true);
    }
    if item.status == store::REJECTED {
        return Ok(false);
    }
    log_err("回覆「還在處理中」", ctx.api.reply_with_button(token, WORKING_TEXT, BUTTON_LABEL, &data).await);
    Ok(true)
}

/// 定時：對所有 waiting 嘗試免費 token → 到時間的依 decide_push 兜底；清舊 token。回傳狀態有變的 item_id 數。
pub async fn tick(ctx: &Ctx<'_>) -> Result<usize, String> {
    // 認領超過 STALE_CLAIM_SECS 視為失聯（程式當掉等），放回 waiting 讓它能再送。
    line_store::outbox_reclaim_stale(ctx.pool, ctx.now, STALE_CLAIM_SECS).await.map_err(db)?;
    let started = std::time::Instant::now();
    let mut changed = 0;
    let mut chats: Vec<String> = vec![];
    for r in line_store::outbox_waiting(ctx.pool, ctx.channel).await.map_err(db)? {
        if !chats.contains(&r.chat) {
            chats.push(r.chat);
        }
    }
    for chat in chats {
        // 前面的聊天室檢查圖片可能花了一些時間：認領時間要用現在。
        let ctx = &Ctx { now: ctx.now + started.elapsed().as_secs() as i64, ..*ctx };
        changed += deliver_free(ctx, &chat, None).await?.len();
        for r in line_store::outbox_waiting_for_chat(ctx.pool, ctx.channel, &chat).await.map_err(db)? {
            if push_row(ctx, &r, None).await? {
                changed += 1;
            }
        }
    }
    line_store::purge_tokens(ctx.pool, ctx.now, TOKEN_KEEP_SECS).await.map_err(db)?;
    Ok(changed)
}

// ───────── 用量與額度 ─────────

const USAGE_CACHE_KEY: &str = "line_usage_cache";
const USAGE_CACHE_SECS: i64 = 600;

/// 用量快取鍵：預設頻道沿用舊鍵，其他頻道各一份。
fn usage_cache_key(channel: &str) -> String {
    if channel == crate::line_channels::DEFAULT_CHANNEL { USAGE_CACHE_KEY.to_string() } else { format!("{USAGE_CACHE_KEY}:{channel}") }
}

/// 本月額度用量。`limited=false`（不限額度的帳號）時 `pct` 為 `None`，兩個旗標都是 false。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UsageSnapshot {
    pub limited: bool,
    pub limit: Option<u64>,
    pub used: Option<u64>,
    pub pct: Option<u32>,
    pub fetched_at: i64,
    pub warn: bool,
    pub stop_group_push: bool,
}

/// 四捨五入的百分比；`limit == 0` 回 0。
pub fn pct_of(used: u64, limit: u64) -> u32 {
    if limit == 0 {
        return 0;
    }
    ((used as u128 * 100 + limit as u128 / 2) / limit as u128) as u32
}

/// 旗標依「目前」的政策算（快取只存原始數字，改了門檻立刻生效）。
fn with_flags(mut s: UsageSnapshot, policy: &Policy) -> UsageSnapshot {
    match (s.limited, s.pct) {
        (true, Some(p)) => {
            s.warn = p >= policy.warn_pct;
            s.stop_group_push = p >= policy.stop_group_push_pct;
        }
        _ => {
            s.warn = false;
            s.stop_group_push = false;
        }
    }
    s
}

/// 取本月額度用量，10 分鐘快取（`force` 略過快取）。API 失敗就回上一次的快取（`fetched_at` 不變）；從來沒成功過回預設值。
pub async fn refresh_usage(pool: &SqlitePool, channel: &str, api: &dyn LineApi, policy: &Policy, now: i64, force: bool) -> UsageSnapshot {
    let key = usage_cache_key(channel);
    let cached: Option<UsageSnapshot> = store::get_setting(pool, &key).await.ok().flatten().and_then(|j| serde_json::from_str(&j).ok());
    if let Some(c) = &cached {
        if !force && now - c.fetched_at < USAGE_CACHE_SECS {
            return with_flags(c.clone(), policy);
        }
    }
    let fresh = async {
        let q = api.quota().await?;
        if !q.limited {
            return Some(UsageSnapshot { limited: false, fetched_at: now, ..Default::default() });
        }
        let limit = q.value?;
        let used = api.consumption().await?;
        Some(UsageSnapshot { limited: true, limit: Some(limit), used: Some(used), pct: Some(pct_of(used, limit)), fetched_at: now, ..Default::default() })
    }
    .await;
    match fresh {
        Some(s) => {
            if let Ok(j) = serde_json::to_string(&s) {
                store::set_setting(pool, &key, &j).await.ok();
            }
            with_flags(s, policy)
        }
        None => with_flags(cached.unwrap_or_default(), policy),
    }
}

/// 某個聊天室本月的用量彙總。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChatUsage {
    pub chat: String,
    pub name: String,
    /// 免費 reply 的則數。
    pub reply: i64,
    /// push 的則數。
    pub push: i64,
    pub est_cost: i64,
}

/// `month_prefix` 如 `2026-12`。依預估花費由高到低（同分比 push 則數、再依聊天室編號）。
pub async fn usage_by_chat(pool: &SqlitePool, channel: &str, month_prefix: &str) -> Vec<ChatUsage> {
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT chat,
                COALESCE(SUM(CASE WHEN channel LIKE 'reply%' THEN messages ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN channel = 'push' THEN messages ELSE 0 END), 0),
                COALESCE(SUM(est_cost), 0)
         FROM line_usage WHERE line_channel = ? AND day LIKE ? GROUP BY chat",
    )
    .bind(channel)
    .bind(format!("{month_prefix}%"))
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let mut out = vec![];
    for (chat, reply, push, est_cost) in rows {
        let id = chat.strip_prefix("line:").unwrap_or(&chat);
        let name = match line_store::get_name(pool, id).await.ok().flatten() {
            Some(n) => n,
            None => match line_store::unknown_name(pool, id).await.ok().flatten().filter(|n| !n.is_empty()) {
                Some(n) => n,
                None => id.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect(),
            },
        };
        out.push(ChatUsage { chat, name, reply, push, est_cost });
    }
    out.sort_by(|a, b| b.est_cost.cmp(&a.est_cost).then(b.push.cmp(&a.push)).then(a.chat.cmp(&b.chat)));
    out
}

/// 畫面上「等待中」的一筆待送回覆。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OutboxView {
    pub item_id: String,
    pub waited_secs: i64,
    /// 回覆進入送達佇列的時間（unix 秒）；減掉題目的建立時間，就是「收到訊息到產生回覆」花了多久。
    #[serde(default)]
    pub queued_at: i64,
    pub state: String,
    pub channel: String,
    pub note: String,
}

/// LINE 狀態中跟送達有關的部分（兩個宿主的 `Status` 共用）。不含任何憑證。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DeliveryStatus {
    pub usage: UsageSnapshot,
    pub outbox: Vec<OutboxView>,
    /// 本月花費最多的前 5 個聊天室。
    pub top_chats: Vec<ChatUsage>,
}

/// 本月 `YYYY-MM`（UTC，與 `line_usage` 的日界線一致）。
pub fn month_prefix(now: i64) -> String {
    chrono::DateTime::from_timestamp(now, 0).unwrap_or_default().format("%Y-%m").to_string()
}

/// 某個頻道的送達狀態（用量、等待中、花費排行都只算這個頻道）。
pub async fn delivery_status(pool: &SqlitePool, channel: &str, api: &dyn LineApi, policy: &Policy, now: i64, month_prefix: &str) -> DeliveryStatus {
    let usage = refresh_usage(pool, channel, api, policy, now, false).await;
    let outbox = line_store::outbox_all_open_for(pool, channel)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|r| OutboxView { waited_secs: (now - r.created_at).max(0), queued_at: r.created_at, item_id: r.item_id, state: r.state, channel: r.channel, note: r.note })
        .collect();
    let mut top_chats = usage_by_chat(pool, channel, month_prefix).await;
    top_chats.truncate(5);
    DeliveryStatus { usage, outbox, top_chats }
}

/// 每個頻道一份送達狀態：`channels` 是 (頻道 id, 該頻道的 API)，回傳順序同輸入。
pub async fn delivery_status_for(pool: &SqlitePool, channels: &[(&str, &dyn LineApi)], policy: &Policy, now: i64, month_prefix: &str) -> Vec<(String, DeliveryStatus)> {
    let mut out = Vec::with_capacity(channels.len());
    for (id, api) in channels {
        out.push((id.to_string(), delivery_status(pool, id, *api, policy, now, month_prefix).await));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Level;
    use parking_lot::Mutex;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::collections::VecDeque;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Reply(String, Vec<String>),
        Push(String, Vec<String>),
        /// (token, text, label, data)
        Button(String, String, String, String),
        /// (token, texts, label, data)
        TextsButton(String, Vec<String>, String, String),
    }

    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<Call>>,
        reply_results: Mutex<VecDeque<Result<(), ReplyError>>>,
        push_result: Mutex<Option<Result<(), String>>>,
        members: Mutex<Option<u32>>,
        member_calls: Mutex<u32>,
    }
    impl Fake {
        fn calls(&self) -> Vec<Call> {
            self.calls.lock().clone()
        }
        fn pushes(&self) -> usize {
            self.calls().iter().filter(|c| matches!(c, Call::Push(..))).count()
        }
    }
    #[async_trait::async_trait]
    impl LineApi for Fake {
        async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError> {
            self.calls.lock().push(Call::Reply(token.into(), texts.to_vec()));
            tokio::task::yield_now().await; // 讓併發測試在網路呼叫處真的交錯
            self.reply_results.lock().pop_front().unwrap_or(Ok(()))
        }
        async fn reply_with_button(&self, token: &str, text: &str, label: &str, data: &str) -> Result<(), ReplyError> {
            self.calls.lock().push(Call::Button(token.into(), text.into(), label.into(), data.into()));
            self.reply_results.lock().pop_front().unwrap_or(Ok(()))
        }
        async fn reply_texts_with_button(&self, token: &str, texts: &[String], label: &str, data: &str) -> Result<(), ReplyError> {
            self.calls.lock().push(Call::TextsButton(token.into(), texts.to_vec(), label.into(), data.into()));
            self.reply_results.lock().pop_front().unwrap_or(Ok(()))
        }
        async fn push(&self, to: &str, texts: &[String]) -> Result<(), String> {
            self.calls.lock().push(Call::Push(to.into(), texts.to_vec()));
            tokio::task::yield_now().await;
            self.push_result.lock().clone().unwrap_or(Ok(()))
        }
        async fn member_count(&self, _chat_id: &str) -> Option<u32> {
            *self.member_calls.lock() += 1;
            *self.members.lock()
        }
        async fn quota(&self) -> Option<Quota> {
            None
        }
        async fn consumption(&self) -> Option<u64> {
            None
        }
    }

    const USER: &str = "line:u0123456789abcdef0123456789abcdef";
    const GROUP: &str = "line:c0123456789abcdef0123456789abcdef";

    fn policy() -> Policy {
        Policy { push_after_secs: 600, group_push_max_members: 15, warn_pct: 80, stop_group_push_pct: 95, daily_cap_per_chat: 30, ack_with_button: true }
    }
    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        line_store::init(&p).await.unwrap();
        p
    }
    /// 建一個「待寄出」的項目，讓 mark_sent 有東西可轉。
    async fn draft(p: &SqlitePool, id: &str, chat: &str) {
        store::insert_item(p, store::NewItem { project_id: "", id: Some(id), source: "line", sender: chat, level: Level::External, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::DRAFT).bind(id).execute(p).await.unwrap();
    }
    async fn status(p: &SqlitePool, id: &str) -> String {
        store::get_item(p, id).await.unwrap().unwrap().status
    }
    fn row(created: i64, push_after: i64) -> OutboxRow {
        OutboxRow { item_id: "i".into(), chat: USER.into(), text: "hi".into(), created_at: created, state: "waiting".into(), channel: String::new(), push_after, ack_sent: 0, cost_estimate: 0, tries: 0, note: String::new(), line_channel: "default".into(), images: String::new() }
    }

    #[test]
    fn decide_push_table() {
        let pol = policy();
        let r = row(1000, 1600);
        assert_eq!(decide_push(&r, 1599, false, None, &pol, None), PushDecision::Wait);
        assert_eq!(decide_push(&r, 1600, false, None, &pol, None), PushDecision::Push);
        assert_eq!(decide_push(&r, 1600, true, Some(15), &pol, None), PushDecision::Push);
        assert!(matches!(decide_push(&r, 1600, true, Some(16), &pol, None), PushDecision::NeedsStaff(m) if m.contains("16") && m.contains("15")));
        let zero = Policy { group_push_max_members: 0, ..policy() };
        assert!(matches!(decide_push(&r, 1600, true, Some(2), &zero, None), PushDecision::NeedsStaff(_)));
        assert!(matches!(decide_push(&r, 1600, true, Some(2), &pol, Some(95)), PushDecision::NeedsStaff(m) if m.contains("95")));
        assert_eq!(decide_push(&r, 1600, true, Some(2), &pol, Some(94)), PushDecision::Push);
        assert_eq!(decide_push(&r, 1600, false, None, &pol, Some(99)), PushDecision::Push, "私訊不受用量影響");
        assert!(matches!(decide_push(&r, 1600, true, None, &pol, None), PushDecision::NeedsStaff(_)));
    }

    #[tokio::test]
    async fn fresh_token_delivers_for_free_and_is_consumed() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, "default", USER, "t1", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1054 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Delivered(Channel::ReplyPool));
        assert_eq!(api.calls(), vec![Call::Reply("t1".into(), vec!["答案".into()])]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
        // token 已用掉：第二則沒有免費 token，只能排隊
        draft(&p, "i2", USER).await;
        assert_eq!(enqueue(&ctx, "i2", USER, "第二則").await.unwrap(), Outcome::Queued);
        assert_eq!(api.calls().len(), 1);
        let usage = line_store::usage_since(&p, "default", "0000").await.unwrap();
        assert_eq!((usage[0].channel.as_str(), usage[0].messages), ("reply_pool", 1));
    }

    #[tokio::test]
    async fn expired_or_missing_token_queues_with_push_after() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, "default", USER, "t1", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1056 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Queued);
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.push_after, r.created_at), ("waiting", 1056 + 600, 1056));
        assert!(api.calls().is_empty());
        assert_eq!(status(&p, "i1").await, store::DRAFT);
    }

    #[tokio::test]
    async fn invalid_token_moves_on_to_the_next_one() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, "default", USER, "old", 1000).await.unwrap();
        line_store::put_token(&p, "default", USER, "new", 1010).await.unwrap();
        api.reply_results.lock().push_back(Err(ReplyError::InvalidToken));
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1020 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Delivered(Channel::ReplyPool));
        let tokens: Vec<_> = api.calls().into_iter().map(|c| match c { Call::Reply(t, _) => t, _ => unreachable!() }).collect();
        assert_eq!(tokens, vec!["new", "old"]);
    }

    #[tokio::test]
    async fn other_reply_errors_keep_waiting_then_need_staff_after_five_tries() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        for _ in 0..5 {
            api.reply_results.lock().push_back(Err(ReplyError::Other("HTTP 500".into())));
        }
        for n in 0..5i64 {
            line_store::put_token(&p, "default", USER, &format!("t{n}"), 1000 + n).await.unwrap();
            let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1010 + n };
            let out = if n == 0 { enqueue(&ctx, "i1", USER, "答案").await.unwrap() } else { flush_chat(&ctx, USER).await.unwrap(); Outcome::Queued };
            let _ = out;
            let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
            assert_eq!(r.tries, n + 1);
            assert_eq!(r.state, if n == 4 { "needs_staff" } else { "waiting" });
        }
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().note.contains("500"));
    }

    #[tokio::test]
    async fn flush_chat_sends_waiting_items_once_a_token_arrives() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Queued);
        line_store::put_token(&p, "default", USER, "t2", 1030).await.unwrap();
        let ctx = Ctx { now: 1031, ..ctx };
        assert_eq!(flush_chat(&ctx, USER).await.unwrap(), vec!["i1".to_string()]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
        assert!(flush_chat(&ctx, USER).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn tick_pushes_private_after_the_wait_and_records_usage() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "i1", USER, "答案").await.unwrap();
        assert_eq!(tick(&Ctx { now: 1599, ..ctx }).await.unwrap(), 0);
        assert_eq!(api.pushes(), 0);
        assert_eq!(tick(&Ctx { now: 1600, ..ctx }).await.unwrap(), 1);
        assert_eq!(api.calls(), vec![Call::Push("U0123456789abcdef0123456789abcdef".into(), vec!["答案".into()])]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
        let u = line_store::usage_since(&p, "default", "0000").await.unwrap();
        assert_eq!((u[0].channel.as_str(), u[0].messages, u[0].est_cost), ("push", 1, 1));
    }

    #[tokio::test]
    async fn tick_never_pushes_a_group_over_the_member_limit() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        *api.members.lock() = Some(20);
        draft(&p, "g1", GROUP).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        assert_eq!(api.pushes(), 0);
        let r = line_store::outbox_get(&p, "g1").await.unwrap().unwrap();
        assert_eq!(r.state, "needs_staff");
        assert!(r.note.contains("20"));
        // 人數有快取：再問不會再打 API
        assert_eq!(line_store::member_count_cached(&p, "default", GROUP, 1700, 3600).await.unwrap(), Some(20));
    }

    #[tokio::test]
    async fn tick_pushes_a_small_group_with_member_cost_and_a_front_message() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        *api.members.lock() = Some(4);
        draft(&p, "g1", GROUP).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        assert_eq!(api.pushes(), 1);
        let u = line_store::usage_since(&p, "default", "0000").await.unwrap();
        assert_eq!((u[0].channel.as_str(), u[0].messages, u[0].est_cost), ("push", 1, 4));
        let (name, mid, outgoing, uid): (String, String, i64, String) = sqlx::query_as("SELECT name, msg_id, outgoing, user_id FROM line_messages WHERE chat = ?").bind(GROUP).fetch_one(&p).await.unwrap();
        assert_eq!((name.as_str(), mid.as_str(), outgoing, uid.as_str()), ("AI 助理", "ai-g1", 1, ""));
    }

    #[tokio::test]
    async fn push_429_needs_staff_and_other_errors_retry() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "i1", USER, "答案").await.unwrap();
        *api.push_result.lock() = Some(Err("LINE 回覆失敗：HTTP 500".into()));
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.tries), ("waiting", 1));
        *api.push_result.lock() = Some(Err("LINE 回覆失敗：HTTP 429（LINE 官方帳號本月訊息額度已用完）".into()));
        tick(&Ctx { now: 1701, ..ctx }).await.unwrap();
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!(r.state, "needs_staff");
        assert!(r.note.contains("額度已用完"));
        assert_eq!(status(&p, "i1").await, store::DRAFT);
    }

    #[tokio::test]
    async fn force_push_sends_a_big_group_that_needed_staff_and_records_usage() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        *api.members.lock() = Some(20);
        draft(&p, "g1", GROUP).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        assert_eq!(line_store::outbox_get(&p, "g1").await.unwrap().unwrap().state, "needs_staff");
        assert_eq!(api.pushes(), 0);
        force_push(&Ctx { now: 1701, ..ctx }, "g1").await.unwrap();
        assert_eq!(api.pushes(), 1);
        assert_eq!(status(&p, "g1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "g1").await.unwrap().is_none());
        let u = line_store::usage_since(&p, "default", "0000").await.unwrap();
        assert_eq!((u[0].channel.as_str(), u[0].messages, u[0].est_cost), ("push", 1, 20));
    }

    #[tokio::test]
    async fn force_push_ignores_the_wait_and_the_usage_stop_and_unknown_members_cost_zero() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "g1", GROUP).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: Some(99), now: 1000 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        // 還在等待時間內、用量超過停止門檻、查不到人數，仍可強制
        force_push(&Ctx { now: 1001, ..ctx }, "g1").await.unwrap();
        assert_eq!(api.pushes(), 1);
        assert_eq!(status(&p, "g1").await, store::DONE);
        let u = line_store::usage_since(&p, "default", "0000").await.unwrap();
        assert_eq!((u[0].messages, u[0].est_cost), (1, 0));
    }

    #[tokio::test]
    async fn force_push_429_keeps_the_row_and_state() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        *api.members.lock() = Some(20);
        draft(&p, "g1", GROUP).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        *api.push_result.lock() = Some(Err("LINE 回覆失敗：HTTP 429（LINE 官方帳號本月訊息額度已用完）".into()));
        let e = force_push(&Ctx { now: 1701, ..ctx }, "g1").await.unwrap_err();
        assert!(e.contains("額度已用完"));
        let r = line_store::outbox_get(&p, "g1").await.unwrap().unwrap();
        assert_eq!(r.state, "needs_staff");
        assert_eq!(status(&p, "g1").await, store::DRAFT);
    }

    #[tokio::test]
    async fn force_push_without_an_outbox_row_is_an_error() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        assert_eq!(force_push(&ctx, "nope").await.unwrap_err(), "這題沒有等待送出的 LINE 回覆");
        assert_eq!(api.pushes(), 0);
    }

    #[tokio::test]
    async fn zero_wait_pushes_immediately_when_no_free_token() {
        let (p, api) = (pool().await, Fake::default());
        let pol = Policy { push_after_secs: 0, ..policy() };
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Delivered(Channel::Push));
        assert_eq!(api.pushes(), 1);
        assert_eq!(status(&p, "i1").await, store::DONE);
    }

    #[tokio::test]
    async fn two_short_replies_merge_into_one_reply_but_a_big_total_does_not() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "a", USER).await;
        draft(&p, "b", USER).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "a", USER, "甲").await.unwrap();
        enqueue(&Ctx { now: 1001, ..ctx }, "b", USER, "乙").await.unwrap();
        line_store::put_token(&p, "default", USER, "t", 1010).await.unwrap();
        assert_eq!(flush_chat(&Ctx { now: 1011, ..ctx }, USER).await.unwrap().len(), 2);
        assert_eq!(api.calls(), vec![Call::Reply("t".into(), vec!["甲".into(), "乙".into()])]);

        // 每則 3 段，合計 6 > 5：各自一個 token
        let (p, api) = (pool().await, Fake::default());
        let big = ["x".repeat(SEGMENT_CHARS - 10), "y".repeat(SEGMENT_CHARS - 10), "z".repeat(SEGMENT_CHARS - 10)].join("\n");
        draft(&p, "a", USER).await;
        draft(&p, "b", USER).await;
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "a", USER, &big).await.unwrap();
        enqueue(&Ctx { now: 1001, ..ctx }, "b", USER, &big).await.unwrap();
        line_store::put_token(&p, "default", USER, "t1", 1010).await.unwrap();
        line_store::put_token(&p, "default", USER, "t2", 1011).await.unwrap();
        assert_eq!(flush_chat(&Ctx { now: 1012, ..ctx }, USER).await.unwrap().len(), 2);
        let calls = api.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|c| matches!(c, Call::Reply(_, t) if t.len() == 3)));
        assert_ne!(calls[0], calls[1]);
    }

    #[tokio::test]
    async fn an_item_over_five_objects_skips_reply_and_goes_through_the_push_policy() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        let huge = (0..6).map(|_| "x".repeat(SEGMENT_CHARS - 10)).collect::<Vec<_>>().join("\n");
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, "default", USER, "t", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1001 };
        assert_eq!(enqueue(&ctx, "i1", USER, &huge).await.unwrap(), Outcome::Queued);
        assert!(api.calls().is_empty(), "不可只用 reply 送出一部分");
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        let calls = api.calls();
        assert_eq!(calls.len(), 1);
        assert!(matches!(&calls[0], Call::Push(_, t) if t.len() == 6));
        assert_eq!(status(&p, "i1").await, store::DONE);
    }

    #[tokio::test]
    async fn daily_cap_refuses_without_sending_or_queueing() {
        let (p, api) = (pool().await, Fake::default());
        let pol = Policy { daily_cap_per_chat: 2, ..policy() };
        let now = 1_700_000_000;
        for i in 0..2 {
            line_store::insert_message(&p, &line_store::NewMessage { chat: GROUP, msg_id: &format!("ai-{i}"), user_id: "", name: "AI 助理", text: "x", ts: now - 10, outgoing: true }).await.unwrap();
        }
        draft(&p, "g1", GROUP).await;
        line_store::put_token(&p, "default", GROUP, "t", now - 5).await.unwrap();
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now };
        assert!(matches!(enqueue(&ctx, "g1", GROUP, "答案").await.unwrap(), Outcome::NeedsStaff(m) if m.contains('2')));
        assert!(api.calls().is_empty());
        assert!(line_store::outbox_get(&p, "g1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn group_reply_records_the_outgoing_front_message() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "g1", GROUP).await;
        line_store::put_token(&p, "default", GROUP, "t", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1001 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        let (name, mid, outgoing, text, ts): (String, String, i64, String, i64) = sqlx::query_as("SELECT name, msg_id, outgoing, text, ts FROM line_messages WHERE chat = ?").bind(GROUP).fetch_one(&p).await.unwrap();
        assert_eq!((name.as_str(), mid.as_str(), outgoing, text.as_str(), ts), ("AI 助理", "ai-g1", 1, "答案", 1001));
        // 私訊不記
        draft(&p, "u1", USER).await;
        line_store::put_token(&p, "default", USER, "t", 1000).await.unwrap();
        enqueue(&ctx, "u1", USER, "答案").await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_messages WHERE chat = ?").bind(USER).fetch_one(&p).await.unwrap();
        assert_eq!(n, 0);
    }

    // ───────── 用量與額度 ─────────

    #[derive(Default)]
    struct QuotaApi {
        quota: Mutex<Option<Quota>>,
        consumption: Mutex<Option<u64>>,
        quota_calls: std::sync::atomic::AtomicUsize,
    }
    impl QuotaApi {
        fn limited(limit: u64, used: u64) -> Self {
            let a = QuotaApi::default();
            *a.quota.lock() = Some(Quota { limited: true, value: Some(limit) });
            *a.consumption.lock() = Some(used);
            a
        }
        fn calls(&self) -> usize {
            self.quota_calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    #[async_trait::async_trait]
    impl LineApi for QuotaApi {
        async fn reply(&self, _: &str, _: &[String]) -> Result<(), ReplyError> {
            Ok(())
        }
        async fn reply_with_button(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), ReplyError> {
            Ok(())
        }
        async fn reply_texts_with_button(&self, _: &str, _: &[String], _: &str, _: &str) -> Result<(), ReplyError> {
            Ok(())
        }
        async fn push(&self, _: &str, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        async fn member_count(&self, _: &str) -> Option<u32> {
            None
        }
        async fn quota(&self) -> Option<Quota> {
            self.quota_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.quota.lock().clone()
        }
        async fn consumption(&self) -> Option<u64> {
            *self.consumption.lock()
        }
    }

    #[test]
    fn pct_of_rounds_and_tolerates_zero_limit() {
        assert_eq!(pct_of(0, 0), 0);
        assert_eq!(pct_of(5, 0), 0);
        assert_eq!(pct_of(160, 200), 80);
        assert_eq!(pct_of(1, 3), 33);
        assert_eq!(pct_of(2, 3), 67);
        assert_eq!(pct_of(250, 200), 125, "超用不截斷");
    }

    #[tokio::test]
    async fn limited_quota_gives_pct_and_flags() {
        let p = pool().await;
        let pol = policy();
        let snap = refresh_usage(&p, "default", &QuotaApi::limited(200, 160), &pol, 1000, false).await;
        assert_eq!((snap.limited, snap.limit, snap.used, snap.pct, snap.fetched_at), (true, Some(200), Some(160), Some(80), 1000));
        assert!(snap.warn && !snap.stop_group_push);
        let snap = refresh_usage(&p, "default", &QuotaApi::limited(200, 190), &pol, 1000, true).await;
        assert_eq!(snap.pct, Some(95));
        assert!(snap.warn && snap.stop_group_push);
        let snap = refresh_usage(&p, "default", &QuotaApi::limited(200, 100), &pol, 1000, true).await;
        assert!(!snap.warn && !snap.stop_group_push);
    }

    #[tokio::test]
    async fn an_unlimited_account_has_no_pct_and_no_flags() {
        let p = pool().await;
        let api = QuotaApi::default();
        *api.quota.lock() = Some(Quota { limited: false, value: None });
        *api.consumption.lock() = Some(12345);
        let snap = refresh_usage(&p, "default", &api, &policy(), 1000, false).await;
        assert_eq!((snap.limited, snap.limit, snap.pct, snap.warn, snap.stop_group_push), (false, None, None, false, false));
    }

    #[tokio::test]
    async fn the_cache_spares_line_for_ten_minutes_and_force_asks_again() {
        let p = pool().await;
        let api = QuotaApi::limited(200, 100);
        let pol = policy();
        refresh_usage(&p, "default", &api, &pol, 1000, false).await;
        assert_eq!(api.calls(), 1);
        *api.consumption.lock() = Some(150);
        let again = refresh_usage(&p, "default", &api, &pol, 1599, false).await;
        assert_eq!((api.calls(), again.used, again.fetched_at), (1, Some(100), 1000), "10 分鐘內用快取");
        let later = refresh_usage(&p, "default", &api, &pol, 1600, false).await;
        assert_eq!((api.calls(), later.used, later.fetched_at), (2, Some(150), 1600), "滿 10 分鐘重抓");
        *api.consumption.lock() = Some(160);
        let forced = refresh_usage(&p, "default", &api, &pol, 1601, true).await;
        assert_eq!((api.calls(), forced.used), (3, Some(160)));
    }

    #[tokio::test]
    async fn an_api_failure_keeps_the_previous_snapshot_and_its_timestamp() {
        let p = pool().await;
        let pol = policy();
        refresh_usage(&p, "default", &QuotaApi::limited(200, 100), &pol, 1000, false).await;
        let failing = QuotaApi::default(); // quota() -> None
        let snap = refresh_usage(&p, "default", &failing, &pol, 5000, true).await;
        assert_eq!((snap.used, snap.limit, snap.fetched_at), (Some(100), Some(200), 1000));
        // 一開始就失敗：回預設值。
        let p2 = pool().await;
        assert_eq!(refresh_usage(&p2, "default", &failing, &pol, 5000, true).await, UsageSnapshot::default());
        // 額度是 limited 但查不到已用量，同樣視為失敗。
        let half = QuotaApi::default();
        *half.quota.lock() = Some(Quota { limited: true, value: Some(200) });
        assert_eq!(refresh_usage(&p2, "default", &half, &pol, 5000, true).await, UsageSnapshot::default());
    }

    #[tokio::test]
    async fn warn_flags_follow_the_current_policy_even_for_a_cached_snapshot() {
        let p = pool().await;
        refresh_usage(&p, "default", &QuotaApi::limited(200, 160), &policy(), 1000, false).await;
        let strict = Policy { warn_pct: 90, ..policy() };
        let snap = refresh_usage(&p, "default", &QuotaApi::default(), &strict, 1001, false).await;
        assert_eq!((snap.pct, snap.warn), (Some(80), false));
    }

    #[tokio::test]
    async fn usage_by_chat_sums_the_month_and_names_chats() {
        let p = pool().await;
        line_store::usage_add(&p, "default", "2026-12-01", GROUP, "push", 2, 30).await.unwrap();
        line_store::usage_add(&p, "default", "2026-12-02", GROUP, "push", 1, 15).await.unwrap();
        line_store::usage_add(&p, "default", "2026-12-02", GROUP, "reply_pool", 4, 0).await.unwrap();
        line_store::usage_add(&p, "default", "2026-12-02", USER, "reply_pool", 3, 0).await.unwrap();
        line_store::usage_add(&p, "default", "2026-12-02", USER, "reply_button", 1, 0).await.unwrap();
        line_store::usage_add(&p, "default", "2026-11-30", USER, "push", 9, 9).await.unwrap(); // 上個月不算
        line_store::set_name(&p, GROUP.strip_prefix("line:").unwrap(), "客服群").await.unwrap();
        let v = usage_by_chat(&p, "default", "2026-12").await;
        assert_eq!(v.len(), 2);
        assert_eq!(v[0], ChatUsage { chat: GROUP.into(), name: "客服群".into(), reply: 4, push: 3, est_cost: 45 });
        assert_eq!(v[1], ChatUsage { chat: USER.into(), name: "cdef".into(), reply: 4, push: 0, est_cost: 0 });
    }

    #[tokio::test]
    async fn the_status_view_lists_open_outbox_rows_with_usage() {
        let p = pool().await;
        let pol = policy();
        draft(&p, "i1", USER).await;
        let api = QuotaApi::limited(200, 100);
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "i1", USER, "答案").await.unwrap();
        let view = delivery_status(&p, "default", &api, &pol, 1090, "2026-12").await;
        assert_eq!(view.outbox, vec![OutboxView { item_id: "i1".into(), waited_secs: 90, queued_at: 1000, state: "waiting".into(), channel: String::new(), note: String::new() }]);
        assert_eq!(view.usage.pct, Some(50));
        let json = serde_json::to_string(&view).unwrap();
        // 序列化後的欄位名稱就是前端要讀的。
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(v["usage"]["pct"].is_number() && v["outbox"].is_array() && v["top_chats"].is_array());
    }

    #[tokio::test]
    async fn usage_cache_is_per_channel_and_default_keeps_the_legacy_key() {
        let p = pool().await;
        let pol = policy();
        let a = refresh_usage(&p, "default", &QuotaApi::limited(200, 100), &pol, 1000, false).await;
        let b = refresh_usage(&p, "acme", &QuotaApi::limited(1000, 900), &pol, 1000, false).await;
        assert_eq!((a.pct, b.pct), (Some(50), Some(90)), "兩個頻道各自的額度");
        // 各自快取：不強制更新時，換一個會回不同數字的 API 也讀到各自上次的值
        let a2 = refresh_usage(&p, "default", &QuotaApi::limited(200, 10), &pol, 1001, false).await;
        let b2 = refresh_usage(&p, "acme", &QuotaApi::limited(1000, 10), &pol, 1001, false).await;
        assert_eq!((a2.pct, b2.pct), (Some(50), Some(90)));
        assert!(store::get_setting(&p, "line_usage_cache").await.unwrap().is_some(), "default 沿用舊鍵");
        assert!(store::get_setting(&p, "line_usage_cache:acme").await.unwrap().is_some());
        assert!(store::get_setting(&p, "line_usage_cache:default").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_channel_only_uses_its_own_tokens_and_its_usage_is_counted_separately() {
        let (p, api_a, api_b, pol) = (pool().await, Fake::default(), Fake::default(), policy());
        draft(&p, "ia", USER).await;
        draft(&p, "ib", USER).await;
        // 同一個人（同 chat）在兩個頻道各有一個 token
        line_store::put_token(&p, "a", USER, "tok-a", 1000).await.unwrap();
        line_store::put_token(&p, "b", USER, "tok-b", 1000).await.unwrap();
        let ctx_a = Ctx { pool: &p, channel: "a", api: &api_a, policy: &pol, usage_pct: None, now: 1010 };
        let ctx_b = Ctx { pool: &p, channel: "b", api: &api_b, policy: &pol, usage_pct: None, now: 1010 };
        assert_eq!(enqueue(&ctx_a, "ia", USER, "答 A").await.unwrap(), Outcome::Delivered(Channel::ReplyPool));
        assert_eq!(api_a.calls(), vec![Call::Reply("tok-a".into(), vec!["答 A".into()])]);
        // a 的 token 用完了，不會去拿 b 的
        draft(&p, "ia2", USER).await;
        assert_eq!(enqueue(&ctx_a, "ia2", USER, "答 A2").await.unwrap(), Outcome::Queued);
        assert_eq!(api_a.calls().len(), 1);
        assert!(api_b.calls().is_empty());
        assert_eq!(enqueue(&ctx_b, "ib", USER, "答 B").await.unwrap(), Outcome::Delivered(Channel::ReplyPool));
        assert_eq!(api_b.calls(), vec![Call::Reply("tok-b".into(), vec!["答 B".into()])]);
        // 待送項目帶頻道，狀態與用量各算各的
        let queued = line_store::outbox_get(&p, "ia2").await.unwrap().unwrap();
        assert_eq!(queued.line_channel, "a");
        let (sa, sb) = (delivery_status(&p, "a", &api_a, &pol, 1020, "0000").await, delivery_status(&p, "b", &api_b, &pol, 1020, "0000").await);
        assert_eq!((sa.outbox.len(), sb.outbox.len()), (1, 0));
        async fn by_ch(p: &SqlitePool, ch: &str) -> i64 {
            line_store::usage_since(p, ch, "0000").await.unwrap().iter().map(|u| u.messages).sum()
        }
        assert_eq!((by_ch(&p, "a").await, by_ch(&p, "b").await, by_ch(&p, "default").await), (1, 1, 0));
        let all = delivery_status_for(&p, &[("a", &api_a as &dyn LineApi), ("b", &api_b as &dyn LineApi)], &pol, 1020, "0000").await;
        assert_eq!(all.iter().map(|(id, s)| (id.as_str(), s.outbox.len())).collect::<Vec<_>>(), vec![("a", 1), ("b", 0)]);
    }

    // ───────── 第二期：ack_if_needed ─────────

    fn button(token: &str, text: &str, data: &str) -> Call {
        Call::Button(token.into(), text.into(), "查看回覆".into(), data.into())
    }

    #[tokio::test]
    async fn ack_is_sent_once_per_item_and_only_when_enabled() {
        let (p, api) = (pool().await, Fake::default());
        let off = Policy { ack_with_button: false, ..policy() };
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &off, usage_pct: None, now: 1000 };
        assert!(!ack_if_needed(&ctx, "i1", USER, "t1").await.unwrap(), "關閉時不用 token");
        assert!(api.calls().is_empty());
        assert!(!line_store::ack_exists(&p, "default", "i1").await.unwrap(), "關閉時不記錄");
        let on = policy();
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &on, usage_pct: None, now: 1000 };
        assert!(ack_if_needed(&ctx, "i1", USER, "t1").await.unwrap());
        assert_eq!(api.calls(), vec![button("t1", ACK_TEXT, "p=i1")]);
        assert!(!ack_if_needed(&ctx, "i1", USER, "t2").await.unwrap(), "同一題第二次不再送、token 沒用掉");
        assert_eq!(api.calls().len(), 1);
        assert!(ack_if_needed(&ctx, "i2", USER, "t3").await.unwrap(), "別題各自送一次");
        assert_eq!(api.calls().len(), 2);
    }

    #[tokio::test]
    async fn a_failed_ack_is_not_retried_and_does_not_error() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        api.reply_results.lock().push_back(Err(ReplyError::InvalidToken));
        api.reply_results.lock().push_back(Err(ReplyError::Other("boom".into())));
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1000 };
        assert!(ack_if_needed(&ctx, "i1", USER, "t1").await.unwrap());
        assert!(ack_if_needed(&ctx, "i2", USER, "t2").await.unwrap());
        assert!(!ack_if_needed(&ctx, "i1", USER, "t3").await.unwrap());
        assert_eq!(api.calls().len(), 2);
    }

    #[tokio::test]
    async fn the_token_spent_on_an_ack_is_marked_used_in_the_pool() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        line_store::put_token(&p, "default", USER, "t1", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, channel: "default", api: &api, policy: &pol, usage_pct: None, now: 1001 };
        assert!(ack_if_needed(&ctx, "i1", USER, "t1").await.unwrap());
        assert!(line_store::take_fresh_token(&p, "default", USER, 1001, TOKEN_TTL_SECS).await.unwrap().is_none());
    }

    // ───────── 第二期：on_postback ─────────

    const RAW_GROUP: &str = "C0123456789abcdef0123456789abcdef";
    const RAW_USER: &str = "U0123456789abcdef0123456789abcdef";

    fn pb_user(token: &str, data: &str) -> line_source::Postback {
        line_source::Postback { chat: None, user_id: RAW_USER.into(), reply_token: token.into(), data: data.into(), ts: 0 }
    }
    fn pb_group(token: &str, data: &str) -> line_source::Postback {
        line_source::Postback { chat: Some(RAW_GROUP.into()), user_id: String::new(), reply_token: token.into(), data: data.into(), ts: 0 }
    }
    /// 草稿已確認、進了 outbox 等待（沒有 token → Queued）。
    async fn waiting(p: &SqlitePool, api: &Fake, id: &str, chat: &str, text: &str) {
        draft(p, id, chat).await;
        let pol = policy();
        let ctx = Ctx { pool: p, channel: "default", api, policy: &pol, usage_pct: None, now: 1000 };
        assert_eq!(enqueue(&ctx, id, chat, text).await.unwrap(), Outcome::Queued);
    }
    fn ctx<'a>(p: &'a SqlitePool, api: &'a Fake, pol: &'a Policy) -> Ctx<'a> {
        Ctx { pool: p, channel: "default", api, policy: pol, usage_pct: None, now: 1100 }
    }

    #[tokio::test]
    async fn a_postback_for_a_ready_answer_replies_with_it_and_finishes_the_item() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_user("pt", "p=i1")).await.unwrap());
        assert_eq!(api.calls(), vec![Call::Reply("pt".into(), vec!["答案".into()])]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
        let usage = line_store::usage_since(&p, "default", "0000").await.unwrap();
        assert_eq!((usage[0].chat.as_str(), usage[0].channel.as_str(), usage[0].messages, usage[0].est_cost), (USER, "reply_button", 1, 0));
    }

    #[tokio::test]
    async fn a_group_postback_without_user_id_works_and_leaves_the_prior_in_history() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", GROUP, "群組答案").await;
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_group("pt", "p=i1")).await.unwrap());
        assert_eq!(api.calls(), vec![Call::Reply("pt".into(), vec!["群組答案".into()])]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert_eq!(line_store::message_count(&p, GROUP).await.unwrap(), 1, "群組前情記下 AI 的回覆");
    }

    #[tokio::test]
    async fn a_postback_before_the_answer_is_confirmed_says_still_working_with_the_button_again() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await; // 草稿未確認，不在 outbox
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_user("pt", "p=i1")).await.unwrap());
        assert_eq!(api.calls(), vec![button("pt", WORKING_TEXT, "p=i1")]);
        assert_eq!(WORKING_TEXT, "還在處理中，請稍等一下再點「查看回覆」。");
        assert_eq!(status(&p, "i1").await, store::DRAFT, "不動項目");
    }

    #[tokio::test]
    async fn a_postback_for_a_sent_item_says_so_without_a_button() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        store::mark_sent(&p, "i1").await.unwrap();
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_user("pt", "p=i1")).await.unwrap());
        assert_eq!(api.calls(), vec![Call::Reply("pt".into(), vec!["這題的回覆已送出".into()])]);
        assert_eq!(ALREADY_SENT_TEXT, "這題的回覆已送出");
    }

    #[tokio::test]
    async fn a_postback_from_another_chat_is_ignored_and_answers_nothing() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "只給原提問者").await;
        // 別的聊天室（群組）、別的使用者，拿到同一個 item_id 也不行。
        assert!(!on_postback(&ctx(&p, &api, &pol), &pb_group("pt", "p=i1")).await.unwrap());
        let other = line_source::Postback { chat: None, user_id: "U9999999999999999999999999999999f".into(), reply_token: "pt2".into(), data: "p=i1".into(), ts: 0 };
        assert!(!on_postback(&ctx(&p, &api, &pol), &other).await.unwrap());
        assert!(api.calls().is_empty(), "不回任何訊息");
        assert_eq!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().state, "waiting");
        assert_eq!(status(&p, "i1").await, store::DRAFT);
    }

    #[tokio::test]
    async fn malformed_unknown_and_non_line_postbacks_are_ignored() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        store::insert_item(&p, store::NewItem { project_id: "", id: Some("mail1"), source: "email", sender: USER, level: Level::External, subject: "s", body: "b", message_id: "mail1", status: store::PENDING }).await.unwrap().unwrap();
        let long = format!("p={}", "a".repeat(200));
        for data in ["", "p=", "x=i1", "i1", "p=i1;DROP", "p=../i1", "p=nope", "p=mail1", long.as_str()] {
            assert!(!on_postback(&ctx(&p, &api, &pol), &pb_user("pt", data)).await.unwrap(), "{data}");
        }
        assert!(api.calls().is_empty());
        assert_eq!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().state, "waiting");
    }

    #[tokio::test]
    async fn a_failed_reply_uses_the_token_once_without_retry_and_keeps_the_answer_waiting() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        api.reply_results.lock().push_back(Err(ReplyError::InvalidToken));
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_user("pt", "p=i1")).await.unwrap());
        assert_eq!(api.calls().len(), 1, "token 只用一次");
        assert_eq!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().state, "waiting");
        assert_eq!(status(&p, "i1").await, store::DRAFT);
        // 下一次點擊（新 token）可以成功。
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_user("pt2", "p=i1")).await.unwrap());
        assert_eq!(status(&p, "i1").await, store::DONE);
    }

    #[tokio::test]
    async fn a_long_answer_is_sent_in_pieces_one_click_at_a_time() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        // 6 段（每行剛好一段）：第一次 4 段＋「還有後續」，第二次剩下 2 段。
        let segs: Vec<String> = (0..6).map(|i| format!("{}{}\n", i, "a".repeat(SEGMENT_CHARS - 100))).collect();
        waiting(&p, &api, "i1", USER, &segs.concat()).await;
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_user("pt1", "p=i1")).await.unwrap());
        let calls = api.calls();
        assert_eq!(calls.len(), 1);
        match &calls[0] {
            Call::TextsButton(t, texts, label, data) => {
                assert_eq!((t.as_str(), label.as_str(), data.as_str()), ("pt1", "查看回覆", "p=i1"));
                assert_eq!(texts.len(), MAX_PER_REQUEST, "一個 token 最多 5 個物件");
                assert_eq!(&texts[..4], &segs[..4]);
                assert_eq!(texts[4], MORE_TEXT);
            }
            c => panic!("{c:?}"),
        }
        assert_eq!(MORE_TEXT, "後面還有內容，請再點一次「查看回覆」。");
        let row = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((row.state.as_str(), row.text.as_str()), ("waiting", segs[4..].concat().as_str()));
        assert_eq!(status(&p, "i1").await, store::DRAFT);
        assert!(on_postback(&ctx(&p, &api, &pol), &pb_user("pt2", "p=i1")).await.unwrap());
        assert_eq!(api.calls().len(), 2);
        assert_eq!(api.calls()[1], Call::Reply("pt2".into(), segs[4..].to_vec()));
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
    }

    #[test]
    fn no_system_text_sent_to_line_mentions_usage_or_quota() {
        for t in [ACK_TEXT, WORKING_TEXT, ALREADY_SENT_TEXT, MORE_TEXT, BUTTON_LABEL] {
            for bad in ["額度", "用量", "費用", "花費", "quota", "%"] {
                assert!(!t.contains(bad), "{t} 含有 {bad}");
            }
        }
    }

    // ───────── 送出前原子認領：併發不重複送 ─────────

    fn answer_replies(api: &Fake) -> usize {
        api.calls().iter().filter(|c| matches!(c, Call::Reply(_, t) if t == &vec!["答案".to_string()])).count()
    }
    async fn sent_usage(p: &SqlitePool) -> i64 {
        line_store::usage_since(p, "default", "0000").await.unwrap().iter().map(|u| u.messages).sum()
    }

    #[tokio::test]
    async fn two_concurrent_flushes_send_the_same_item_only_once() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        line_store::put_token(&p, "default", USER, "t1", 1100).await.unwrap();
        line_store::put_token(&p, "default", USER, "t2", 1101).await.unwrap();
        let c = ctx(&p, &api, &pol);
        let (a, b) = tokio::join!(flush_chat(&c, USER), flush_chat(&c, USER));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.len() + b.len(), 1, "只有一邊送出");
        assert_eq!(answer_replies(&api), 1);
        assert_eq!(sent_usage(&p).await, 1, "只記一次用量");
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_flush_and_a_tick_running_together_send_only_once() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        line_store::put_token(&p, "default", USER, "t1", 1700).await.unwrap();
        let c = Ctx { now: 1700, ..ctx(&p, &api, &pol) };
        let (a, b) = tokio::join!(flush_chat(&c, USER), tick(&c));
        a.unwrap();
        b.unwrap();
        let sends = api.calls().iter().filter(|c| matches!(c, Call::Reply(..) | Call::Push(..))).count();
        assert_eq!(sends, 1, "{:?}", api.calls());
        assert_eq!(sent_usage(&p).await, 1);
        assert_eq!(status(&p, "i1").await, store::DONE);
    }

    #[tokio::test]
    async fn a_postback_and_a_flush_running_together_deliver_the_answer_once() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        line_store::put_token(&p, "default", USER, "t1", 1100).await.unwrap();
        let c = ctx(&p, &api, &pol);
        let pb = pb_user("pt", "p=i1");
        let (a, b) = tokio::join!(flush_chat(&c, USER), on_postback(&c, &pb));
        a.unwrap();
        b.unwrap();
        assert_eq!(answer_replies(&api), 1, "{:?}", api.calls());
        assert_eq!(sent_usage(&p).await, 1);
        assert_eq!(status(&p, "i1").await, store::DONE);
    }

    #[tokio::test]
    async fn two_concurrent_postbacks_deliver_the_answer_once() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        let c = ctx(&p, &api, &pol);
        let (pa, pb) = (pb_user("pa", "p=i1"), pb_user("pb", "p=i1"));
        let (a, b) = tokio::join!(on_postback(&c, &pa), on_postback(&c, &pb));
        a.unwrap();
        b.unwrap();
        assert_eq!(answer_replies(&api), 1, "{:?}", api.calls());
        assert_eq!(sent_usage(&p).await, 1);
    }

    #[tokio::test]
    async fn a_failed_free_reply_puts_the_item_back_to_waiting_not_sending() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        line_store::put_token(&p, "default", USER, "t1", 1100).await.unwrap();
        api.reply_results.lock().push_back(Err(ReplyError::Other("boom".into())));
        flush_chat(&ctx(&p, &api, &pol), USER).await.unwrap();
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.tries), ("waiting", 1));
    }

    #[tokio::test]
    async fn items_not_reached_after_a_missing_token_are_released_too() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        // 沒有 token：認領後送不出去，必須放回。
        flush_chat(&ctx(&p, &api, &pol), USER).await.unwrap();
        assert_eq!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().state, "waiting");
    }

    #[tokio::test]
    async fn a_failed_push_puts_the_item_back_to_waiting_and_a_postback_failure_too() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        *api.push_result.lock() = Some(Err("HTTP 500".into()));
        tick(&Ctx { now: 1700, ..ctx(&p, &api, &pol) }).await.unwrap();
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.tries), ("waiting", 1));
        api.reply_results.lock().push_back(Err(ReplyError::InvalidToken));
        on_postback(&ctx(&p, &api, &pol), &pb_user("pt", "p=i1")).await.unwrap();
        assert_eq!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().state, "waiting");
    }

    #[tokio::test]
    async fn a_failed_force_push_restores_a_needs_staff_row_and_a_waiting_row() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        line_store::outbox_set_state(&p, "i1", "needs_staff", "", 0, "群組太大").await.unwrap();
        *api.push_result.lock() = Some(Err("HTTP 500".into()));
        assert!(force_push(&ctx(&p, &api, &pol), "i1").await.is_err());
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.note.as_str()), ("needs_staff", "群組太大"));
        line_store::outbox_set_state(&p, "i1", "waiting", "", 0, "").await.unwrap();
        assert!(force_push(&ctx(&p, &api, &pol), "i1").await.is_err());
        assert_eq!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().state, "waiting");
    }

    #[tokio::test]
    async fn a_claimed_item_is_skipped_and_a_stale_claim_is_reclaimed_by_tick() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        waiting(&p, &api, "i1", USER, "答案").await;
        assert!(line_store::outbox_claim(&p, "i1", 1000, false).await.unwrap());
        line_store::put_token(&p, "default", USER, "t1", 1100).await.unwrap();
        // 別人認領中：不送。
        tick(&ctx(&p, &api, &pol)).await.unwrap();
        assert!(api.calls().is_empty());
        assert_eq!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().state, "sending");
        // 認領超過 120 秒：tick 放回並送出。
        tick(&Ctx { now: 1121, ..ctx(&p, &api, &pol) }).await.unwrap();
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert_eq!(answer_replies(&api), 1);
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use crate::reply_files::{self, STAFF};
    use crate::rules::Level;
    use parking_lot::Mutex;

    const USER: &str = "line:u0123456789abcdef0123456789abcdef";
    const GROUP: &str = "line:c0123456789abcdef0123456789abcdef";

    /// 記下送了什麼；`reachable`＝公開網址現在抓不抓得到。
    struct Api {
        sent: Mutex<Vec<(String, Vec<OutMessage>)>>,
        keys: Mutex<Vec<String>>,
        buttons: Mutex<Vec<String>>,
        reachable: Mutex<bool>,
        push_err: Mutex<Option<String>>,
        checks: Mutex<usize>,
        /// 有值時，檢查圖片會停住直到放行（模擬檢查花了好幾秒）。
        gate: Mutex<Option<std::sync::Arc<tokio::sync::Semaphore>>>,
    }
    impl Api {
        /// 讓之後的圖片檢查停住；回傳放行用的把手。
        fn hold(&self) -> std::sync::Arc<tokio::sync::Semaphore> {
            let g = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
            *self.gate.lock() = Some(g.clone());
            g
        }
        /// 等到有檢查正停在那裡。
        async fn checking(&self, more_than: usize) {
            while *self.checks.lock() <= more_than {
                tokio::task::yield_now().await;
            }
        }
        fn new() -> Self {
            Self { gate: Default::default(), sent: Default::default(), keys: Default::default(), buttons: Default::default(), reachable: Mutex::new(true), push_err: Default::default(), checks: Default::default() }
        }
        /// 例如 `["reply:文字,圖"]`。
        fn log(&self) -> Vec<String> {
            self.sent.lock().iter().map(|(k, m)| format!("{k}:{}", m.iter().map(|x| match x { OutMessage::Text(t) => t.clone(), OutMessage::Raw(v) => v.to_string(), OutMessage::Image { original, preview } => {
                assert!(original.starts_with("https://pub.example/line/files/") && original.ends_with("/original") && preview.ends_with("/preview"), "{original}");
                "圖".into()
            } }).collect::<Vec<_>>().join(","))).collect()
        }
    }
    #[async_trait::async_trait]
    impl LineApi for Api {
        async fn reply(&self, _: &str, _: &[String]) -> Result<(), ReplyError> { unreachable!("要走 reply_messages") }
        async fn reply_with_button(&self, _: &str, text: &str, _: &str, _: &str) -> Result<(), ReplyError> { self.buttons.lock().push(text.into()); Ok(()) }
        async fn reply_texts_with_button(&self, _: &str, _: &[String], _: &str, _: &str) -> Result<(), ReplyError> { Ok(()) }
        async fn push(&self, _: &str, _: &[String]) -> Result<(), String> { unreachable!("要走 push_messages") }
        async fn member_count(&self, _: &str) -> Option<u32> { Some(4) }
        async fn quota(&self) -> Option<Quota> { None }
        async fn consumption(&self) -> Option<u64> { None }
        async fn reply_messages(&self, _: &str, m: &[OutMessage]) -> Result<(), ReplyError> { self.sent.lock().push(("reply".into(), m.to_vec())); Ok(()) }
        async fn push_messages(&self, _: &str, m: &[OutMessage], key: &str) -> Result<(), String> {
            self.sent.lock().push(("push".into(), m.to_vec()));
            self.keys.lock().push(retry_key(key, 0));
            match self.push_err.lock().clone() { Some(e) => Err(e), None => Ok(()) }
        }
        async fn public_base(&self, _: &str) -> Result<String, String> { Ok("https://pub.example".into()) }
        async fn check_image(&self, _: &str, _: &[u8], _: std::time::Duration) -> Result<(), String> {
            *self.checks.lock() += 1;
            let g = self.gate.lock().clone();
            if let Some(g) = g {
                g.acquire().await.unwrap().forget();
            }
            if *self.reachable.lock() { Ok(()) } else { Err("LINE 抓不到圖片".into()) }
        }
    }

    struct Fx { p: SqlitePool, d: tempfile::TempDir, api: Api, pol: Policy }
    impl Fx {
        async fn new(chat: &str, images: usize) -> Self {
            let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
            store::init_schema(&p).await.unwrap();
            store::insert_item(&p, store::NewItem { project_id: "", id: Some("i"), source: "line", sender: chat, level: Level::External, subject: "s", body: "b", message_id: "i", status: store::DRAFT }).await.unwrap().unwrap();
            let f = Fx { p, d: tempfile::tempdir().unwrap(), api: Api::new(), pol: Policy { push_after_secs: 600, group_push_max_members: 15, warn_pct: 80, stop_group_push_pct: 95, daily_cap_per_chat: 30, ack_with_button: true } };
            for n in 0..images {
                f.add(n as u8).await;
            }
            f
        }
        async fn add(&self, n: u8) -> String {
            let mut o = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(20, 20, image::Rgb([n, 0, 99])).write_to(&mut o, image::ImageFormat::Png).unwrap();
            reply_files::add(&self.p, self.d.path(), "i", STAFF, true, &format!("{n}.png"), &o.into_inner()).await.unwrap().id
        }
        fn ctx(&self, now: i64) -> Ctx<'_> {
            Ctx { pool: &self.p, channel: "default", api: &self.api, policy: &self.pol, usage_pct: None, now }
        }
        async fn send(&self, now: i64, chat: &str, text: &str, force: bool) -> Result<Outcome, String> {
            send_item(&self.ctx(now), self.d.path(), "i", chat, text, force).await
        }
        async fn token(&self, chat: &str, at: i64) {
            line_store::put_token(&self.p, "default", chat, &format!("t{at}"), at).await.unwrap();
        }
        async fn status(&self) -> String {
            store::get_item(&self.p, "i").await.unwrap().unwrap().status
        }
        async fn public(&self) -> i64 {
            sqlx::query_scalar("SELECT COUNT(*) FROM line_public_files").fetch_one(&self.p).await.unwrap()
        }
    }

    #[tokio::test]
    async fn text_and_pictures_go_together_in_one_free_reply() {
        let f = Fx::new(GROUP, 2).await;
        f.token(GROUP, 1000).await;
        assert_eq!(f.send(1010, GROUP, "請看圖", false).await.unwrap(), Outcome::Delivered(Channel::ReplyPool));
        assert_eq!(f.api.log(), vec!["reply:請看圖,圖,圖"]);
        assert_eq!(f.status().await, store::DONE);
        assert!(reply_files::list(&f.p, "i").await.unwrap().iter().all(|x| x.sent_at.is_some()));
        assert_eq!(f.public().await, 2, "送出後網址還要留著給客戶看");
        let t: String = sqlx::query_scalar("SELECT text FROM line_messages WHERE msg_id = 'ai-i'").fetch_one(&f.p).await.unwrap();
        assert_eq!(t, "請看圖\n（附 2 張圖片）");
    }

    #[tokio::test]
    async fn when_the_pictures_cannot_be_reached_nothing_is_sent_or_queued() {
        let f = Fx::new(USER, 1).await;
        f.token(USER, 1000).await;
        *f.api.reachable.lock() = false;
        assert!(f.send(1010, USER, "x", false).await.unwrap_err().contains("抓不到"));
        assert!(f.api.log().is_empty() && line_store::outbox_get(&f.p, "i").await.unwrap().is_none());
        assert_eq!((f.public().await, f.status().await.as_str()), (0, store::DRAFT), "沒用到的公開複本要撤掉");
        *f.api.reachable.lock() = true;
        f.send(1011, USER, "x", false).await.unwrap();
        assert_eq!(f.api.log(), vec!["reply:x,圖"], "token 沒有被浪費");
    }

    #[tokio::test]
    async fn more_than_five_pieces_are_refused_up_front() {
        let f = Fx::new(USER, 4).await;
        let long = ["x".repeat(SEGMENT_CHARS - 10), "y".repeat(SEGMENT_CHARS - 10)].join("\n");
        assert!(f.send(1000, USER, &long, false).await.unwrap_err().contains("一次最多送 5 則"));
        assert_eq!(f.public().await, 0);
    }

    #[tokio::test]
    async fn a_queued_reply_keeps_its_pictures_and_pushes_once_per_person() {
        let f = Fx::new(GROUP, 3).await;
        assert_eq!(f.send(1000, GROUP, "x", false).await.unwrap(), Outcome::Queued);
        tick(&f.ctx(1700)).await.unwrap();
        assert_eq!(f.api.log(), vec!["push:x,圖,圖,圖"]);
        let u = line_store::usage_since(&f.p, "default", "0000").await.unwrap();
        assert_eq!((u[0].messages, u[0].est_cost), (4, 4), "4 個物件、4 個人：每人只算 1 則");
    }

    #[tokio::test]
    async fn a_later_token_is_not_spent_while_the_pictures_are_unreachable() {
        let f = Fx::new(USER, 1).await;
        f.send(1000, USER, "x", false).await.unwrap();
        let before = *f.api.checks.lock();
        tick(&f.ctx(1005)).await.unwrap();
        assert_eq!(*f.api.checks.lock(), before, "沒有 token 就不連外檢查");
        *f.api.reachable.lock() = false;
        f.token(USER, 1010).await;
        assert!(flush_chat(&f.ctx(1011), USER).await.unwrap().is_empty());
        *f.api.reachable.lock() = true;
        assert_eq!(flush_chat(&f.ctx(1012), USER).await.unwrap(), vec!["i"], "同一個 token 還能用");
        assert_eq!(f.api.log(), vec!["reply:x,圖"]);
    }

    #[tokio::test]
    async fn a_short_outage_only_delays_the_push_and_a_long_one_goes_to_staff() {
        let f = Fx::new(USER, 1).await;
        f.send(1000, USER, "x", false).await.unwrap();
        *f.api.reachable.lock() = false;
        for n in 0..10 {
            tick(&f.ctx(1700 + n * 3)).await.unwrap();
        }
        let r = line_store::outbox_get(&f.p, "i").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.tries), ("waiting", 0), "通道斷 30 秒不該轉人工");
        assert!(r.note.contains("抓不到"));
        // 通道恢復、客戶又說話：照樣能免費送。
        *f.api.reachable.lock() = true;
        f.token(USER, 1735).await;
        assert_eq!(flush_chat(&f.ctx(1736), USER).await.unwrap(), vec!["i"]);

        let f = Fx::new(USER, 1).await;
        f.send(1000, USER, "x", false).await.unwrap();
        *f.api.reachable.lock() = false;
        tick(&f.ctx(1000 + 600 + IMAGE_GIVE_UP_SECS)).await.unwrap();
        assert_eq!(line_store::outbox_get(&f.p, "i").await.unwrap().unwrap().state, "needs_staff");
        assert!(f.api.log().is_empty());
    }

    #[tokio::test]
    async fn the_view_button_waits_for_reachable_pictures_then_sends_everything() {
        let f = Fx::new(USER, 1).await;
        f.send(1000, USER, "x", false).await.unwrap();
        let pb = line_source::Postback { chat: None, user_id: "U0123456789abcdef0123456789abcdef".into(), reply_token: "b1".into(), data: button_data("i"), ts: 0 };
        *f.api.reachable.lock() = false;
        assert!(on_postback(&f.ctx(1010), &pb).await.unwrap());
        assert_eq!(*f.api.buttons.lock(), vec![WORKING_TEXT.to_string()]);
        *f.api.reachable.lock() = true;
        on_postback(&f.ctx(1020), &pb).await.unwrap();
        assert_eq!(f.api.log(), vec!["reply:x,圖"]);
        assert_eq!(f.status().await, store::DONE);
    }

    #[tokio::test]
    async fn pictures_removed_while_waiting_are_left_out_and_pressing_send_again_takes_the_latest_draft() {
        let f = Fx::new(USER, 1).await;
        let extra = f.add(50).await;
        f.send(1000, USER, "舊", false).await.unwrap();
        assert!(reply_files::remove_staff(&f.p, &extra).await.unwrap());
        assert_eq!(f.public().await, 1, "移除後網址立即失效");
        f.add(60).await;
        f.add(61).await;
        f.send(1001, USER, "新", true).await.unwrap();
        assert_eq!(f.api.log(), vec!["push:新,圖,圖,圖"]);
        assert_eq!(f.public().await, 3, "前一次排入的公開複本已被取代");
    }

    #[tokio::test]
    async fn retries_by_the_timer_or_by_a_person_share_one_key_until_the_draft_changes() {
        let f = Fx::new(USER, 1).await;
        f.send(1000, USER, "x", false).await.unwrap();
        *f.api.push_err.lock() = Some("逾時（其實 LINE 已經收下）".into());
        tick(&f.ctx(1700)).await.unwrap();
        f.send(1701, USER, "x", true).await.unwrap_err();
        f.send(1702, USER, "x", false).await.unwrap();
        f.send(1703, USER, "x", true).await.unwrap_err();
        assert_eq!(f.public().await, 1, "沿用同一個網址：先送到的那份圖片不能變破圖");
        *f.api.push_err.lock() = None;
        f.send(1704, USER, "改過", true).await.unwrap();
        let k = f.api.keys.lock().clone();
        assert!(k[0] == k[1] && k[1] == k[2] && k[2] != k[3] && uuid::Uuid::parse_str(&k[0]).is_ok(), "{k:?}");
    }

    /// 檢查圖片的那幾秒裡，客戶說話、點按鈕、定時器、第二個人按寄出，都不能讓客戶收到兩份。
    #[tokio::test]
    async fn nothing_else_sends_or_changes_the_reply_while_its_pictures_are_being_checked() {
        for force in [false, true] {
            let f = Fx::new(USER, 1).await;
            let extra = f.add(9).await;
            f.send(1000, USER, "舊", false).await.unwrap();
            let (gate, n) = (f.api.hold(), *f.api.checks.lock());
            let (r, _) = tokio::join!(f.send(1700, USER, "新", force), async {
                f.api.checking(n).await;
                f.token(USER, 1700).await;
                assert!(flush_chat(&f.ctx(1701), USER).await.unwrap().is_empty());
                tick(&f.ctx(1701)).await.unwrap();
                let pb = line_source::Postback { chat: None, user_id: "U0123456789abcdef0123456789abcdef".into(), reply_token: "b".into(), data: button_data("i"), ts: 0 };
                on_postback(&f.ctx(1701), &pb).await.unwrap();
                assert!(f.send(1701, USER, "第二個人", force).await.unwrap_err().contains("寄送中"));
                assert!(reply_files::remove_staff(&f.p, &extra).await.unwrap_err().contains("寄送中"));
                assert!(f.api.log().is_empty(), "{:?}", f.api.log());
                gate.add_permits(100);
            });
            r.unwrap();
            assert_eq!(f.api.log(), vec![if force { "push:新,圖,圖" } else { "reply:新,圖,圖" }]);
            assert_eq!((f.status().await.as_str(), f.public().await), (store::DONE, 2), "送出的圖片網址要留著");
        }
    }

    /// 反過來：定時送出正在檢查圖片時，人員不能改內容或再寄一次。
    #[tokio::test]
    async fn a_timed_send_in_progress_locks_the_row_against_staff() {
        let f = Fx::new(USER, 1).await;
        let extra = f.add(9).await;
        f.send(1000, USER, "x", false).await.unwrap();
        let (gate, n) = (f.api.hold(), *f.api.checks.lock());
        let ctx = f.ctx(1700);
        tokio::join!(async { tick(&ctx).await.unwrap() }, async {
            f.api.checking(n).await;
            assert!(reply_files::remove_staff(&f.p, &extra).await.unwrap_err().contains("寄送中"));
            *f.api.gate.lock() = None;
            assert!(f.send(1701, USER, "新", false).await.unwrap_err().contains("正在送出中"));
            gate.add_permits(100);
        });
        assert_eq!(f.api.log(), vec!["push:x,圖,圖"]);
        assert_eq!(f.public().await, 2);
    }

    #[tokio::test]
    async fn an_item_deleted_during_the_check_or_while_waiting_is_never_sent() {
        let f = Fx::new(USER, 1).await;
        let (gate, n) = (f.api.hold(), *f.api.checks.lock());
        let (r, _) = tokio::join!(f.send(1000, USER, "x", false), async {
            f.api.checking(n).await;
            assert!(store::delete_item(&f.p, "i").await.unwrap());
            gate.add_permits(100);
        });
        assert!(r.is_err());
        assert!(line_store::outbox_get(&f.p, "i").await.unwrap().is_none());

        let f = Fx::new(USER, 1).await;
        f.send(1000, USER, "x", false).await.unwrap();
        store::delete_item(&f.p, "i").await.unwrap();
        tick(&f.ctx(1700)).await.unwrap();
        assert!(f.api.log().is_empty());
    }

    #[tokio::test]
    async fn the_daily_cap_leaves_no_public_copies_and_merged_replies_keep_their_own_pictures() {
        let mut f = Fx::new(GROUP, 1).await;
        f.pol.daily_cap_per_chat = 1;
        line_store::insert_message(&f.p, &line_store::NewMessage { chat: GROUP, msg_id: "ai-z", user_id: "", name: "AI 助理", text: "x", ts: 1000, outgoing: true }).await.unwrap();
        assert!(matches!(f.send(1000, GROUP, "x", false).await.unwrap(), Outcome::NeedsStaff(_)));
        assert_eq!(f.public().await, 0);

        let f = Fx::new(USER, 1).await;
        store::insert_item(&f.p, store::NewItem { project_id: "", id: Some("j"), source: "line", sender: USER, level: Level::External, subject: "s", body: "b", message_id: "j", status: store::DRAFT }).await.unwrap().unwrap();
        f.send(1000, USER, "甲", false).await.unwrap();
        enqueue(&f.ctx(1001), "j", USER, "乙").await.unwrap();
        f.token(USER, 1005).await;
        assert_eq!(flush_chat(&f.ctx(1006), USER).await.unwrap().len(), 2);
        assert_eq!(f.api.log(), vec!["reply:甲,圖,乙"]);
    }

    #[tokio::test]
    async fn a_failed_forced_push_keeps_the_row_the_pictures_and_the_draft() {
        let f = Fx::new(USER, 1).await;
        f.send(1000, USER, "x", false).await.unwrap();
        *f.api.push_err.lock() = Some("HTTP 400".into());
        assert!(f.send(1001, USER, "x", true).await.is_err());
        let r = line_store::outbox_get(&f.p, "i").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.image_tokens().len(), f.public().await), ("waiting", 1, 1));
        assert_eq!(f.status().await, store::DRAFT);
    }
}
