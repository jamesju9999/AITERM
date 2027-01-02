//! LINE webhook 的本機伺服器，與回覆用的 push API。
//! 預設只綁 127.0.0.1；要讓 LINE 連得到，由使用者自備 Cloudflare Tunnel／ngrok 指向這個埠。
//! 設計：docs/superpowers/specs/2026-11-23-intake-line-design.md
use crate::line_source::{self, GroupMsg, MAX_PER_REQUEST, SEGMENT_CHARS};
use crate::line_channels::{self, DEFAULT_CHANNEL};
use crate::line_store;
use crate::queue::Ingested;
use crate::telegram_source::Candidate;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub const LINE_SECRET_ID: &str = "line_channel_secret";
pub const LINE_TOKEN_ID: &str = "line_channel_access_token";
pub const WEBHOOK_PATH: &str = "/line/webhook";
pub const API_BASE: &str = "https://api.line.me";
/// LINE 的 webhook 本文很小；1 MB 綽綽有餘，也擋掉灌爆。
const MAX_BODY: usize = 1024 * 1024;

type Candidates = Pin<Box<dyn Future<Output = Vec<Candidate>> + Send>>;

/// 一個頻道（LINE 官方帳號）的執行期憑證與 API。「未啟用」＝宿主不把它放進 `LineState::channels`。
pub struct ChannelRuntime {
    pub id: String,
    pub secret: String,
    /// 查成員／群組名稱與回覆用的 Channel access token（沒有就只用簡短編號）。
    pub token: Option<String>,
    /// 送出用的 LINE API（沒設憑證時是永遠失敗的實作；見 `line_delivery::api_for`）。
    /// 政策不放在這裡：每次事件都從全域設定讀最新的，改設定不必重啟 webhook。
    pub api: Arc<dyn crate::line_delivery::LineApi>,
}

pub struct LineState {
    pub pool: SqlitePool,
    pub attach_root: std::path::PathBuf,
    pub api_base: String,
    /// 依頻道 id 索引（default 沿用舊路徑 `/line/webhook`）。
    pub channels: HashMap<String, ChannelRuntime>,
    pub candidates: Box<dyn Fn() -> Candidates + Send + Sync>,
    pub on_change: Box<dyn Fn() + Send + Sync>,
    /// 訊息平台：收到的訊息先問它要不要接手。
    pub integration: Option<Arc<crate::integration::Hub>>,
    /// 有專案接 LINE。只為訊息平台開監聽時是 `false`：平台不接的訊息不留存，只記下群組編號供登記收件目標。
    pub desk: bool,
}

/// 回覆圖片（每台看訊息的裝置直接來抓，沒有簽章可驗；靠長亂數代碼與期限）。
async fn public_file(State(st): State<Arc<LineState>>, Path((token, kind)): Path<(String, String)>) -> axum::response::Response {
    crate::line_public::serve(&st.pool, &st.attach_root, &token, &kind).await
}

async fn webhook_default(State(st): State<Arc<LineState>>, headers: HeaderMap, body: Bytes) -> StatusCode {
    webhook(DEFAULT_CHANNEL, st, headers, body).await
}

async fn webhook_named(State(st): State<Arc<LineState>>, Path(channel): Path<String>, headers: HeaderMap, body: Bytes) -> StatusCode {
    // 不合法的 id 與不存在的頻道一律 404，不洩漏差別。
    if !line_channels::valid_id(&channel) {
        return StatusCode::NOT_FOUND;
    }
    webhook(&channel, st, headers, body).await
}

async fn webhook(channel_id: &str, st: Arc<LineState>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let Some(ch) = st.channels.get(channel_id) else { return StatusCode::NOT_FOUND };
    // 簽章是唯一的入口驗證：沒過就連 body 都不看。
    let sig = headers.get("x-line-signature").and_then(|v| v.to_str().ok());
    if ch.secret.is_empty() || !line_source::verify_signature(&ch.secret, &body, sig) {
        return StatusCode::UNAUTHORIZED;
    }
    let parsed = line_source::parse_webhook(&body);
    if parsed.messages.is_empty() && parsed.joined.is_empty() && parsed.postbacks.is_empty() {
        return StatusCode::OK;
    }
    if let Err(e) = line_channels::note_inbound(&st.pool, channel_id, chrono::Utc::now().timestamp()).await {
        log::warn!("intake: 記錄 LINE 收訊時間失敗：{e}");
    }
    // 放到獨立的工作裡：送圖片前要連外檢查，LINE 等不及斷線時這個處理函式會被丟掉，送到一半的回覆不能跟著中斷。
    let (st, channel_id) = (st.clone(), channel_id.to_string());
    tokio::spawn(async move { process(st, &channel_id, parsed).await }).await.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

async fn process(st: Arc<LineState>, channel_id: &str, parsed: line_source::Parsed) -> StatusCode {
    let Some(ch) = st.channels.get(channel_id) else { return StatusCode::NOT_FOUND };
    // 只有接這個頻道的專案才是候選：別的頻道的白名單與專案不會被牽扯進來。
    let cands: Vec<Candidate> = (st.candidates)().await.into_iter().filter(|c| line_channels::channel_of(&c.cfg) == channel_id).collect();
    // 回非 2xx 會讓 LINE 重送，所以資料庫暫時出錯時回 500 是對的；重送由去重擋下。
    match handle(&st, ch, &cands, parsed).await {
        Ok(true) => (st.on_change)(),
        Ok(false) => {}
        Err(e) => {
            log::warn!("intake: LINE ingest failed: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
    }
    StatusCode::OK
}

/// 逐則處理；有新題目或有變動（存了群組訊息）回 `true`。
async fn handle(st: &LineState, ch: &ChannelRuntime, cands: &[Candidate], parsed: line_source::Parsed) -> Result<bool, sqlx::Error> {
    let now = chrono::Utc::now().timestamp();
    let global = crate::config::load_global(&st.pool).await;
    let retention = global.line_retention_days;
    let policy = crate::line_delivery::Policy::from(&global);
    let mut changed = false;
    let mut parsed = parsed;
    if let Some(hub) = &st.integration {
        let mut rest = Vec::new();
        for pb in parsed.postbacks {
            let addr = |id: &str| crate::integration::store::normalize_address(crate::integration::LINE, id);
            let chat = addr(pb.chat.as_deref().unwrap_or(&pb.user_id));
            match hub.button(crate::integration::LINE, &ch.id, &chat, &pb.user_id, &pb.data).await {
                Some(text) => {
                    if let Err(e) = ch.api.reply(&pb.reply_token, &[text]).await {
                        log::warn!("訊息平台：LINE 回覆按鈕失敗：{e:?}");
                    }
                }
                None => rest.push(pb),
            }
        }
        parsed.postbacks = rest;
    }
    // 第二期：按鈕只有開關開啟（且有憑證）才處理；關閉時 postback 一律忽略。
    let buttons_on = policy.ack_with_button && ch.token.is_some();
    if buttons_on {
        for pb in &parsed.postbacks {
            let ctx = crate::line_delivery::Ctx { pool: &st.pool, channel: &ch.id, api: ch.api.as_ref(), policy: &policy, usage_pct: None, now };
            match crate::line_delivery::on_postback(&ctx, pb).await {
                Ok(true) => changed = true,
                // 沒用到的 token（例如資料格式不對）才進池；白名單外的來源不記。
                Ok(false) => {
                    let id = pb.chat.as_deref().unwrap_or(&pb.user_id);
                    let key = line_source::sender_key(id);
                    if !id.is_empty() && line_source::is_whitelisted(&st.pool, cands, &key).await? {
                        line_store::put_token(&st.pool, &ch.id, &key, &pb.reply_token, now).await?;
                    }
                }
                Err(e) => log::warn!("intake: LINE 處理按鈕失敗：{e}"),
            }
        }
    }
    for ev in parsed.messages {
        if let Some(hub) = &st.integration {
            let (m, fetch) = platform_message(st, ch, &ev);
            if hub.route(m, fetch).await {
                continue;
            }
        }
        if !st.desk {
            if let Some(chat) = &ev.chat {
                note_unknown(st, ch, chat, "group", now).await?;
                changed = true;
            }
            continue;
        }
        // 文字指令：傳「查看回覆」且該聊天室有等著送的答案，視同點了按鈕（按鈕在群組有人發言後會消失）。不開題。
        if buttons_on && ev.text.trim() == crate::line_delivery::BUTTON_LABEL {
            if let Some(token) = ev.reply_token.as_deref() {
                let key = line_source::sender_key(ev.chat.as_deref().unwrap_or(&ev.user_id));
                if line_source::is_whitelisted(&st.pool, cands, &key).await? {
                    if let Some(row) = line_store::outbox_waiting_for_chat(&st.pool, &ch.id, &key).await?.last() {
                        let pb = line_source::Postback { chat: ev.chat.clone(), user_id: ev.user_id.clone(), reply_token: token.to_string(), data: crate::line_delivery::button_data(&row.item_id), ts: ev.ts };
                        let ctx = crate::line_delivery::Ctx { pool: &st.pool, channel: &ch.id, api: ch.api.as_ref(), policy: &policy, usage_pct: None, now };
                        match crate::line_delivery::on_postback(&ctx, &pb).await {
                            Ok(true) => {
                                changed = true;
                                continue;
                            }
                            Ok(false) => {}
                            Err(e) => log::warn!("intake: LINE 處理「查看回覆」失敗：{e}"),
                        }
                    }
                }
            }
        }
        let mut token_chat = None;
        let result = match &ev.chat {
            Some(chat) => {
                let key = line_source::sender_key(chat);
                if !line_source::is_whitelisted(&st.pool, cands, &key).await? {
                    // 白名單外的群組：只記編號與名稱供使用者加入，不存任何訊息。
                    note_unknown(st, ch, chat, "group", now).await?;
                    // 有 @ 機器人的才暫存（群組量大，其餘不留）；之後群組加入白名單時補開。
                    if ev.mentioned {
                        hold_line(st, ch, &key, chat, &ev, now).await;
                    }
                    changed = true; // 設定頁的「未加入」清單要跟著更新
                    continue;
                }
                let name = member_name(st, ch, chat, &ev.user_id).await;
                let group_name = chat_name(st, ch, chat).await;
                token_chat = Some(key);
                let m = GroupMsg { chat, user_id: &ev.user_id, name: &name, message_id: &ev.message_id, text: &ev.text, ts: ev.ts, mentioned: ev.mentioned };
                line_source::route_group(&st.pool, cands, &m, &group_name, retention, now, global.line_skip_chitchat, &st.attach_root).await?
            }
            None => {
                // 圖片／檔案：白名單內且有憑證才下載；內容只當附件存下來，題目文字用一句說明代替。
                let (text, files) = match &ev.media {
                    Some(m) => media_item(st, ch, cands, &ev.user_id, m).await?,
                    None => (ev.text.clone(), Vec::new()),
                };
                let r = line_source::route_with_files(&st.pool, cands, &ev.user_id, &ev.message_id, &text, global.line_skip_chitchat, &st.attach_root, files).await?;
                if r == Ingested::Dropped("not_allowed") {
                    note_unknown(st, ch, &ev.user_id, "user", now).await?;
                    // 圖片／檔案不暫存（內容不留）；文字留著，使用者之後被加進白名單時補開。
                    if ev.media.is_none() {
                        hold_line(st, ch, &line_source::sender_key(&ev.user_id), "", &ev, now).await;
                    }
                    changed = true;
                } else {
                    token_chat = Some(line_source::sender_key(&ev.user_id));
                }
                r
            }
        };
        changed |= matches!(result, Ingested::Queued(_) | Ingested::Dropped("recorded"));
        // 先路由、再記 token 並沖刷：同一則事件的 token 也能送出「剛好已有草稿」的回覆。
        // 沒設憑證就只記錄不沖刷（沖刷只會白白用掉 token 與重試次數）。
        if let (Some(chat), Some(token)) = (token_chat, ev.reply_token.as_deref()) {
            let ctx = crate::line_delivery::Ctx { pool: &st.pool, channel: &ch.id, api: ch.api.as_ref(), policy: &policy, usage_pct: None, now };
            // 新題目：用這個（最新鮮的）token 免費回「已收到」＋按鈕；用掉的 token 不進池。
            let mut spent = false;
            if let (Ingested::Queued(item_id), true) = (&result, ch.token.is_some()) {
                match crate::line_delivery::ack_if_needed(&ctx, item_id, &chat, token).await {
                    Ok(s) => spent = s,
                    Err(e) => log::warn!("intake: LINE 送出「已收到」失敗：{e}"),
                }
            }
            if !spent {
                line_store::put_token(&st.pool, &ch.id, &chat, token, now).await?;
            }
            if ch.token.is_some() {
                match crate::line_delivery::flush_chat(&ctx, &chat).await {
                    Ok(sent) => changed |= !sent.is_empty(),
                    Err(e) => log::warn!("intake: LINE 沖刷待送回覆失敗：{e}"),
                }
            }
        }
    }
    for chat in parsed.joined {
        if !line_source::is_whitelisted(&st.pool, cands, &line_source::sender_key(&chat)).await? {
            note_unknown(st, ch, &chat, "group", now).await?;
            changed = true;
        }
    }
    // 保存期限到了就刪（保存天數 0＝不保存）。
    line_store::purge_expired(&st.pool, retention, now).await?;
    line_store::purge_tokens(&st.pool, now, 300).await?;
    Ok(changed)
}

/// LINE 下載訊息內容的主機與一般 API 不同（api-data.line.me）；測試用的假伺服器兩者同一個。
fn data_base(api_base: &str) -> String {
    if api_base == API_BASE { "https://api-data.line.me".to_string() } else { api_base.to_string() }
}

/// 交給訊息平台的樣子；附件等它決定接手才下載。
fn platform_message(st: &LineState, ch: &ChannelRuntime, ev: &line_source::Incoming) -> (crate::integration::conversations::Inbound, crate::integration::conversations::Fetch) {
    use crate::integration::{conversations as c, store::normalize_address, LINE};
    let m = c::Inbound {
        channel: LINE,
        bot: ch.id.clone(),
        place: if ev.chat.is_some() { c::Place::Group } else { c::Place::Direct },
        chat: ev.chat.as_deref().map(|g| normalize_address(LINE, g)).unwrap_or_default(),
        address: ev.user_id.clone(),
        message_id: ev.message_id.clone(),
        text: ev.text.clone(),
        mentioned: ev.mentioned,
        reply_to: None,
        reply_token: ev.reply_token.clone(),
        teams_conv: None,
    };
    let Some(media) = ev.media.clone() else { return (m, c::no_files()) };
    let (base, token) = (st.api_base.clone(), ch.token.clone());
    (m, Arc::new(move || {
        let (base, token, media) = (base.clone(), token.clone(), media.clone());
        Box::pin(async move {
        match download_media(&base, token.as_deref(), &media.id).await {
            Some(bytes) => {
                let name = if media.file_name.is_empty() { format!("line-{}", media.id) } else { media.file_name };
                (vec![crate::attach::Raw { name, bytes }], 0)
            }
            None => (Vec::new(), 1),
        }
        })
    }))
}

/// 下載圖片／檔案訊息的內容。失敗（沒憑證、逾時、太大、LINE 說不行）回 `None`。
async fn download_media(api_base: &str, token: Option<&str>, id: &str) -> Option<Vec<u8>> {
    let token = token?;
    let res = reqwest::Client::new().get(format!("{}/v2/bot/message/{id}/content", data_base(api_base))).bearer_auth(token).timeout(std::time::Duration::from_secs(30)).send().await.ok()?;
    if !res.status().is_success() || res.content_length().is_some_and(|n| n as usize > crate::attach::MAX_BYTES) {
        return None;
    }
    let bytes = res.bytes().await.ok()?;
    (bytes.len() <= crate::attach::MAX_BYTES).then(|| bytes.to_vec())
}

/// 圖片／檔案訊息變成「題目文字＋附件」。不在白名單的人不下載任何東西（照一般訊息走，會被記成未知寄件者）。
async fn media_item(st: &LineState, ch: &ChannelRuntime, cands: &[Candidate], user_id: &str, m: &line_source::MediaRef) -> Result<(String, Vec<crate::attach::Raw>), sqlx::Error> {
    let what = if m.is_image { "圖片".to_string() } else if m.file_name.is_empty() { "檔案".to_string() } else { format!("檔案「{}」", m.file_name) };
    if !line_source::is_whitelisted(&st.pool, cands, &line_source::sender_key(user_id)).await? {
        return Ok((format!("（傳來{what}）"), Vec::new()));
    }
    match download_media(&st.api_base, ch.token.as_deref(), &m.id).await {
        Some(bytes) => {
            let name = if m.is_image || m.file_name.is_empty() { format!("line-{}", m.id) } else { m.file_name.clone() };
            Ok((format!("（傳來{what}，請看附件）"), vec![crate::attach::Raw { name, bytes }]))
        }
        None => Ok((format!("（傳來{what}，但下載失敗，沒有附件。可能是檔案超過 20 MB、沒設定 LINE 憑證，或內容已過期）"), Vec::new())),
    }
}

/// 記下一個還沒加入白名單的來源（名稱取得失敗就只記編號）。
/// 白名單外的 LINE 文字訊息先暫存（失敗只記日誌，不影響原流程）。名稱只用已知的快取，不為暫存多打 LINE API。
async fn hold_line(st: &LineState, ch: &ChannelRuntime, address: &str, chat: &str, ev: &line_source::Incoming, now: i64) {
    let name = line_store::get_name(&st.pool, &ev.user_id).await.ok().flatten().unwrap_or_default();
    let h = crate::held::Held {
        source: "line".into(), address: address.to_string(), channel: ch.id.clone(),
        message_id: ev.message_id.clone(), name, text: ev.text.clone(), chat: chat.to_string(), user_id: ev.user_id.clone(),
        mentioned: ev.mentioned, conv: None, received_at: if ev.ts > 0 { ev.ts } else { now },
    };
    if let Err(e) = crate::held::hold(&st.pool, &h).await {
        log::warn!("intake: 暫存白名單外的 LINE 訊息失敗：{e}");
    }
}

async fn note_unknown(st: &LineState, ch: &ChannelRuntime, id: &str, kind: &str, now: i64) -> Result<(), sqlx::Error> {
    let id = id.to_lowercase();
    let name = if kind == "group" { chat_name(st, ch, &id).await } else { user_profile_name(st, ch, &id).await };
    line_store::note_unknown(&st.pool, &id, kind, &name, now).await
}

fn short_id(id: &str) -> String {
    format!("成員{}", &id[id.len().saturating_sub(4)..])
}

async fn get_json(st: &LineState, ch: &ChannelRuntime, path: &str) -> Option<serde_json::Value> {
    let token = ch.token.as_deref()?;
    let res = reqwest::Client::new().get(format!("{}{path}", st.api_base)).bearer_auth(token).timeout(std::time::Duration::from_secs(3)).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json().await.ok()
}

/// 群組成員的顯示名稱：先看快取，再問 LINE；都沒有就用簡短編號。
async fn member_name(st: &LineState, ch: &ChannelRuntime, chat: &str, user_id: &str) -> String {
    if user_id.is_empty() {
        return String::new();
    }
    if let Ok(Some(n)) = line_store::get_name(&st.pool, user_id).await {
        return n;
    }
    let kind = if chat.starts_with(['R', 'r']) { "room" } else { "group" };
    if let Some(n) = get_json(st, ch, &format!("/v2/bot/{kind}/{chat}/member/{user_id}")).await.and_then(|v| v.get("displayName")?.as_str().map(str::to_string)) {
        line_store::set_name(&st.pool, user_id, &n).await.ok();
        return line_store::get_name(&st.pool, user_id).await.ok().flatten().unwrap_or(n);
    }
    short_id(user_id)
}

/// 好友的顯示名稱（一對一）。
async fn user_profile_name(st: &LineState, ch: &ChannelRuntime, user_id: &str) -> String {
    if let Ok(Some(n)) = line_store::get_name(&st.pool, user_id).await {
        return n;
    }
    match get_json(st, ch, &format!("/v2/bot/profile/{user_id}")).await.and_then(|v| v.get("displayName")?.as_str().map(str::to_string)) {
        Some(n) => {
            line_store::set_name(&st.pool, user_id, &n).await.ok();
            n
        }
        None => String::new(),
    }
}

/// 群組名稱（聊天室沒有名稱）。查不到回空字串。
async fn chat_name(st: &LineState, ch: &ChannelRuntime, chat: &str) -> String {
    if chat.starts_with(['R', 'r']) {
        return String::new();
    }
    if let Ok(Some(n)) = line_store::get_name(&st.pool, chat).await {
        return n;
    }
    match get_json(st, ch, &format!("/v2/bot/group/{chat}/summary")).await.and_then(|v| v.get("groupName")?.as_str().map(str::to_string)) {
        Some(n) => {
            line_store::set_name(&st.pool, chat, &n).await.ok();
            n
        }
        None => String::new(),
    }
}

pub fn router(st: Arc<LineState>) -> Router {
    Router::new()
        .route(WEBHOOK_PATH, post(webhook_default).layer(DefaultBodyLimit::max(MAX_BODY)))
        .route("/line/webhook/{channel}", post(webhook_named).layer(DefaultBodyLimit::max(MAX_BODY)))
        .route("/line/files/{token}/{kind}", axum::routing::get(public_file))
        .with_state(st)
}

/// 用 LINE push API 回覆。內容切段（每則不超過 `SEGMENT_CHARS`），每次請求最多 `MAX_PER_REQUEST` 則。
pub async fn push(token: &str, to: &str, text: &str) -> Result<(), String> {
    push_to(API_BASE, token, to, text).await
}

pub async fn push_to(base: &str, token: &str, to: &str, text: &str) -> Result<(), String> {
    // 只剩空白的段落（例如被切開的換行）LINE 會以 400 拒收，直接略過。
    let parts: Vec<String> = line_source::split_message(text, SEGMENT_CHARS).into_iter().filter(|p| !p.trim().is_empty()).collect();
    if parts.is_empty() {
        return Err("回覆內容是空的".into());
    }
    push_segments(base, token, to, &parts).await
}

/// 送出一組已切好的段落（每次請求最多 `MAX_PER_REQUEST` 則）。
pub async fn push_segments(base: &str, token: &str, to: &str, parts: &[String]) -> Result<(), String> {
    for batch in parts.chunks(MAX_PER_REQUEST) {
        let messages: Vec<_> = batch.iter().map(|t| serde_json::json!({ "type": "text", "text": t })).collect();
        push_batch(base, token, to, messages, None).await?;
    }
    Ok(())
}

/// 一次 push 請求（最多 5 個訊息物件）。`retry_key` 相同的重送不會重複送給對方；LINE 回 409 代表上次已經收下，視為成功。
pub async fn push_batch(base: &str, token: &str, to: &str, messages: Vec<serde_json::Value>, retry_key: Option<&str>) -> Result<(), String> {
    let mut req = reqwest::Client::new().post(format!("{base}/v2/bot/message/push")).bearer_auth(token).timeout(std::time::Duration::from_secs(30)).json(&serde_json::json!({ "to": to, "messages": messages }));
    if let Some(k) = retry_key {
        req = req.header("X-Line-Retry-Key", k);
    }
    let res = req.send().await.map_err(|e| format!("LINE 回覆失敗：{e}"))?;
    let status = res.status();
    if status.is_success() || (retry_key.is_some() && status.as_u16() == 409) {
        return Ok(());
    }
    let detail = res.json::<serde_json::Value>().await.ok().and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_string)).unwrap_or_default();
    let hint = if status.as_u16() == 429 { "（LINE 官方帳號本月訊息額度已用完）" } else { "" };
    Err(format!("LINE 回覆失敗：HTTP {status}{hint} {detail}").trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use crate::store;
    use crate::config::Config;
    use crate::rules::{Level, Sender};
    use axum::body::Body;
    use axum::http::Request;
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;
    use wiremock::matchers::{body_partial_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const UID: &str = "U0123456789abcdef0123456789abcdef";
    const SECRET: &str = "s3cret";

    fn sign(secret: &str, body: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
    }

    async fn app() -> (Router, SqlitePool, Arc<std::sync::atomic::AtomicUsize>) {
        app_with(None, String::new()).await
    }

    async fn app_with(token: Option<String>, api_base: String) -> (Router, SqlitePool, Arc<std::sync::atomic::AtomicUsize>) {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        store::upsert_sender(&pool, "", &Sender { address: format!("line:{UID}"), level: Level::External, skip_auth: false }).await.unwrap();
        let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = changes.clone();
        let st = Arc::new(LineState {
            pool: pool.clone(),
            attach_root: std::env::temp_dir().join("aiterm-line-test"),
            channels: HashMap::from([(DEFAULT_CHANNEL.to_string(), ChannelRuntime { id: DEFAULT_CHANNEL.into(), secret: SECRET.into(), api: crate::line_delivery::api_for(&api_base, token.as_deref()), token })]),
            api_base,
            candidates: Box::new(|| Box::pin(async { vec![Candidate { id: String::new(), name: String::new(), cfg: Config { line_enabled: true, ..Config::default() } }] })),
            on_change: Box::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            }),
            // 一律接上訊息平台：沒有整合系統時，下面所有既有行為都不能變。
            integration: Some(crate::integration::testing::hub_on(pool.clone()).0),
            desk: true,
        });
        (router(st), pool, changes)
    }

    async fn post_hook(r: &Router, body: &str, sig: Option<&str>) -> StatusCode {
        let mut req = Request::post(WEBHOOK_PATH).header("content-type", "application/json");
        if let Some(s) = sig {
            req = req.header("x-line-signature", s);
        }
        r.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap().status()
    }

    fn text_event(id: &str, text: &str) -> String {
        format!(r#"{{"events":[{{"type":"message","source":{{"type":"user","userId":"{UID}"}},"message":{{"type":"text","id":"{id}","text":"{text}"}}}}]}}"#)
    }

    #[tokio::test]
    async fn a_conversation_goes_to_the_system_and_other_messages_still_open_items() {
        use crate::integration::store as is;
        let (r, pool, _) = app().await;
        let cfg = is::SystemConfig { converse: true, channels: vec!["line".into()], targets: vec!["person:*".into()], command: "/deploy".into(), ..Default::default() };
        is::add_system(&pool, "s", cfg, 1).await.unwrap();
        let p = is::save_person(&pool, None, "甲", "", "", 1).await.unwrap();
        is::bind(&pool, &p.id, "line", DEFAULT_CHANNEL, UID, "code", 1).await.unwrap();
        for (id, t) in [("1", "電腦壞了"), ("2", "/deploy 訂單"), ("3", "正式環境")] {
            let b = text_event(id, t);
            assert_eq!(post_hook(&r, &b, Some(&sign(SECRET, b.as_bytes()))).await, StatusCode::OK);
        }
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert_eq!(items.iter().map(|i| i.body.as_str()).collect::<Vec<_>>(), ["電腦壞了"]);
        let kinds: Vec<String> = sqlx::query_scalar("SELECT type FROM integration_events ORDER BY seq").fetch_all(&pool).await.unwrap();
        assert_eq!(kinds, ["conversation.started", "conversation.message"]);
    }

    #[tokio::test]
    async fn a_question_button_on_line_answers_for_the_bound_user() {
        use crate::integration::{questions::QuestionReq, store as is};
        let (r, pool, _) = app().await;
        let cfg = is::SystemConfig { ask: true, channels: vec!["line".into()], targets: vec!["person:*".into()], line_monthly_cap: 5, ..Default::default() };
        let (sys, _) = is::add_system(&pool, "s", cfg, 1).await.unwrap();
        let p = is::save_person(&pool, None, "甲", "e1", "", 1).await.unwrap();
        is::bind(&pool, &p.id, "line", DEFAULT_CHANNEL, UID, "code", 1).await.unwrap();
        let (hub, _) = crate::integration::testing::hub_on(pool.clone());
        let q: QuestionReq = serde_json::from_value(serde_json::json!({"to": "person:e1", "answerers": ["person:e1"], "text": "好嗎", "options": [{"id": "ok", "label": "好"}], "expires_in": 3600, "idempotency_key": "1"})).unwrap();
        hub.ask(&sys, q).await.unwrap();
        let code: String = sqlx::query_scalar("SELECT code FROM integration_questions").fetch_one(&pool).await.unwrap();
        let b = format!(r#"{{"events":[{{"type":"postback","replyToken":"t","source":{{"type":"user","userId":"{UID}"}},"postback":{{"data":"itg:{code}:0"}}}}]}}"#);
        assert_eq!(post_hook(&r, &b, Some(&sign(SECRET, b.as_bytes()))).await, StatusCode::OK);
        let s: String = sqlx::query_scalar("SELECT status FROM integration_questions").fetch_one(&pool).await.unwrap();
        assert_eq!(s, "answered");
    }

    #[tokio::test]
    async fn unsigned_or_wrongly_signed_requests_are_rejected_and_store_nothing() {
        let (r, pool, changes) = app().await;
        let body = text_event("1", "電腦壞了");
        assert_eq!(post_hook(&r, &body, None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(post_hook(&r, &body, Some(&sign("wrong", body.as_bytes()))).await, StatusCode::UNAUTHORIZED);
        assert_eq!(post_hook(&r, &body, Some(&sign(SECRET, b"another body"))).await, StatusCode::UNAUTHORIZED);
        assert!(store::list_items(&pool, "", None).await.unwrap().is_empty());
        assert_eq!(changes.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_signed_message_from_an_allowlisted_user_is_queued_and_announced() {
        let (r, pool, changes) = app().await;
        let body = text_event("1", "電腦壞了");
        assert_eq!(post_hook(&r, &body, Some(&sign(SECRET, body.as_bytes()))).await, StatusCode::OK);
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].source.as_str(), items[0].body.as_str()), ("line", "電腦壞了"));
        assert_eq!(changes.load(Ordering::SeqCst), 1);
        // LINE 重送同一則：仍回 200，但不重複入列、也不再通知。
        assert_eq!(post_hook(&r, &body, Some(&sign(SECRET, body.as_bytes()))).await, StatusCode::OK);
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 1);
        assert_eq!(changes.load(Ordering::SeqCst), 1);
    }

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

    fn media_event(id: &str, kind: &str, uid: &str) -> String {
        let extra = if kind == "file" { r#","fileName":"報表.xlsx","fileSize":10"# } else { "" };
        format!(r#"{{"events":[{{"type":"message","source":{{"type":"user","userId":"{uid}"}},"message":{{"type":"{kind}","id":"{id}"{extra}}}}}]}}"#)
    }

    #[tokio::test]
    async fn a_picture_from_an_allowlisted_user_is_downloaded_and_opens_an_item_with_the_attachment() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/bot/message/m1/content"))
            .and(header("authorization", "Bearer tok"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(PNG.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        let body = media_event("m1", "image", UID);
        assert_eq!(post_hook(&r, &body, Some(&sign(SECRET, body.as_bytes()))).await, StatusCode::OK);
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].body.contains("圖片") && items[0].body.contains("請看附件"), "{}", items[0].body);
        let atts = store::list_attachments(&pool, &items[0].id).await.unwrap();
        assert_eq!(atts.len(), 1);
        assert_eq!(atts[0].mime, "image/png", "圖片由檔案內容判斷");
    }

    #[tokio::test]
    async fn a_file_keeps_its_name_and_a_failed_download_still_opens_an_item_that_says_so() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/v2/bot/message/f1/content")).respond_with(ResponseTemplate::new(200).set_body_bytes(b"a,b\n1,2\n".to_vec())).mount(&server).await;
        Mock::given(method("GET")).and(path("/v2/bot/message/f2/content")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        for id in ["f1", "f2"] {
            let body = media_event(id, "file", UID);
            assert_eq!(post_hook(&r, &body, Some(&sign(SECRET, body.as_bytes()))).await, StatusCode::OK);
        }
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert_eq!(items.len(), 2);
        let ok = items.iter().find(|i| i.body.contains("請看附件")).expect("成功那題");
        let bad = items.iter().find(|i| i.body.contains("下載失敗")).expect("失敗那題");
        assert!(ok.body.contains("報表.xlsx"));
        let atts = store::list_attachments(&pool, &ok.id).await.unwrap();
        assert_eq!(atts.len(), 1);
        assert!(atts[0].filename.ends_with(".xlsx"), "副檔名要留著：{}", atts[0].filename);
        assert!(store::list_attachments(&pool, &bad.id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_picture_from_a_stranger_is_never_downloaded_and_opens_nothing() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/v2/bot/message/m9/content")).respond_with(ResponseTemplate::new(200).set_body_bytes(PNG.to_vec())).expect(0).mount(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        let body = media_event("m9", "image", "Uffffffffffffffffffffffffffffffff");
        assert_eq!(post_hook(&r, &body, Some(&sign(SECRET, body.as_bytes()))).await, StatusCode::OK);
        assert!(store::list_items(&pool, "", None).await.unwrap().is_empty());
        assert_eq!(store::dropped_counts(&pool, "").await.unwrap(), vec![("not_allowed".to_string(), 1)]);
    }

    #[tokio::test]
    async fn the_verify_button_and_unknown_senders_get_200_but_queue_nothing() {
        let (r, pool, _) = app().await;
        let empty = r#"{"events":[]}"#;
        assert_eq!(post_hook(&r, empty, Some(&sign(SECRET, empty.as_bytes()))).await, StatusCode::OK);
        let stranger = text_event("2", "hi").replace(UID, "Uffffffffffffffffffffffffffffffff");
        assert_eq!(post_hook(&r, &stranger, Some(&sign(SECRET, stranger.as_bytes()))).await, StatusCode::OK);
        assert!(store::list_items(&pool, "", None).await.unwrap().is_empty());
        assert_eq!(store::dropped_counts(&pool, "").await.unwrap(), vec![("not_allowed".to_string(), 1)]);
    }

    #[tokio::test]
    async fn oversized_bodies_are_refused_before_any_processing() {
        let (r, pool, _) = app().await;
        let big = "x".repeat(MAX_BODY + 1);
        let status = post_hook(&r, &big, Some(&sign(SECRET, big.as_bytes()))).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(store::list_items(&pool, "", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn other_paths_and_methods_are_not_found() {
        let (r, _, _) = app().await;
        let resp = r.clone().oneshot(Request::get(WEBHOOK_PATH).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
        let resp = r.oneshot(Request::post("/").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn push_sends_bearer_token_target_and_text() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2/bot/message/push"))
            .and(header("authorization", "Bearer tok"))
            .and(body_partial_json(serde_json::json!({ "to": UID, "messages": [{ "type": "text", "text": "請先重開機" }] })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .expect(1)
            .mount(&server)
            .await;
        push_to(&server.uri(), "tok", UID, "請先重開機").await.unwrap();
    }

    #[tokio::test]
    async fn a_long_reply_is_split_and_sent_in_batches_of_five() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(2).mount(&server).await;
        // 7 段（每行剛好一段）→ 5 + 2 兩次請求。
        let text = (0..7).map(|_| "a".repeat(SEGMENT_CHARS - 100)).collect::<Vec<_>>().join("\n");
        push_to(&server.uri(), "tok", UID, &text).await.unwrap();
        let reqs = server.received_requests().await.unwrap();
        let counts: Vec<usize> = reqs.iter().map(|r| serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["messages"].as_array().unwrap().len()).collect();
        assert_eq!(counts, vec![5, 2]);
    }

    #[tokio::test]
    async fn quota_exhaustion_and_other_failures_surface_as_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(429).set_body_json(serde_json::json!({ "message": "You have reached your monthly limit." }))).mount(&server).await;
        let err = push_to(&server.uri(), "tok", UID, "hi").await.unwrap_err();
        assert!(err.contains("429") && err.contains("額度") && err.contains("monthly limit"), "{err}");
        for blank in ["", "  \n "] {
            let empty = push_to(&server.uri(), "tok", UID, blank).await.unwrap_err();
            assert!(empty.contains("空"), "{empty}");
        }
    }

    // ───────── 群組 ─────────

    const GROUP: &str = "Cb345e5d492c48c02a3eaa279924c52d2";
    const MEMBER: &str = "U2222222222222222222222222222222b";

    fn group_text(id: &str, text: &str, mention_self: bool) -> String {
        let mention = if mention_self { r#","mention":{"mentionees":[{"index":0,"length":3,"type":"user","isSelf":true}]}"# } else { "" };
        let now_ms = chrono::Utc::now().timestamp_millis();
        format!(r#"{{"events":[{{"type":"message","timestamp":{now_ms},"source":{{"type":"group","groupId":"{GROUP}","userId":"{MEMBER}"}},"message":{{"type":"text","id":"{id}","text":"{text}"{mention}}}}}]}}"#)
    }
    async fn signed(r: &Router, body: &str) -> StatusCode {
        post_hook(r, body, Some(&sign(SECRET, body.as_bytes()))).await
    }
    async fn allow_group(pool: &SqlitePool) {
        store::upsert_sender(pool, "", &Sender { address: format!("line:{GROUP}"), level: Level::External, skip_auth: false }).await.unwrap();
    }
    fn gkey() -> String {
        format!("line:{}", GROUP.to_lowercase())
    }

    #[tokio::test]
    async fn a_group_that_is_not_whitelisted_is_only_noted_by_id_and_nothing_is_stored() {
        let (r, pool, _) = app().await;
        assert_eq!(signed(&r, &group_text("1", "機密的內部討論", true)).await, StatusCode::OK);
        assert_eq!(line_store::message_count(&pool, &gkey()).await.unwrap(), 0, "白名單外的群組不存訊息");
        assert!(store::list_items(&pool, "", None).await.unwrap().is_empty());
        let unknown = line_store::list_unknown(&pool).await.unwrap();
        assert_eq!((unknown.len(), unknown[0].id.as_str(), unknown[0].kind.as_str(), unknown[0].count), (1, GROUP.to_lowercase().as_str(), "group", 1));
        signed(&r, &group_text("2", "又一則", false)).await;
        assert_eq!(line_store::list_unknown(&pool).await.unwrap()[0].count, 2);
        // 被拉進群組（join）也會記下，但不會重複建立。
        let join = format!(r#"{{"events":[{{"type":"join","source":{{"type":"group","groupId":"{GROUP}"}}}}]}}"#);
        assert_eq!(signed(&r, &join).await, StatusCode::OK);
        assert_eq!(line_store::list_unknown(&pool).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stranger_texts_are_held_but_unmentioned_group_chatter_is_not() {
        let (r, pool, _) = app().await;
        // 一對一：陌生人（不在白名單）的文字被暫存。
        let dm = r#"{"events":[{"type":"message","source":{"type":"user","userId":"U99999999999999999999999999999999"},"message":{"type":"text","id":"d1","text":"我想問帳單"}}]}"#;
        assert_eq!(signed(&r, dm).await, StatusCode::OK);
        let held = crate::held::take(&pool, "line:u99999999999999999999999999999999").await.unwrap();
        assert_eq!((held.len(), held[0].1.text.as_str(), held[0].1.chat.as_str(), held[0].1.source.as_str()), (1, "我想問帳單", "", "line"));
        // 群組：沒 @ 不暫存，有 @ 才暫存。
        signed(&r, &group_text("g1", "閒聊一下", false)).await;
        assert_eq!(crate::held::count_for(&pool, &gkey()).await.unwrap(), 0, "沒 @ 的群組訊息不暫存");
        signed(&r, &group_text("g2", "@AI 請幫忙", true)).await;
        let held = crate::held::take(&pool, &gkey()).await.unwrap();
        assert_eq!((held.len(), held[0].1.mentioned, held[0].1.chat.to_lowercase()), (1, true, GROUP.to_lowercase()));
        // 白名單內的使用者不暫存。
        signed(&r, &text_event("w1", "電腦壞了")).await;
        assert_eq!(crate::held::count_for(&pool, &format!("line:{}", UID.to_lowercase())).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_whitelisted_group_is_recorded_without_opening_and_a_mention_opens_an_item() {
        let (r, pool, changes) = app().await;
        allow_group(&pool).await;
        assert_eq!(signed(&r, &group_text("1", "電腦開不了機", false)).await, StatusCode::OK);
        assert_eq!(line_store::message_count(&pool, &gkey()).await.unwrap(), 1);
        assert!(store::list_items(&pool, "", None).await.unwrap().is_empty(), "沒 @ 不會直接開題");
        assert_eq!(changes.load(Ordering::SeqCst), 1, "存了訊息也要通知畫面");
        assert!(line_store::list_unknown(&pool).await.unwrap().is_empty());
        assert_eq!(signed(&r, &group_text("2", "@AI 請看一下", true)).await, StatusCode::OK);
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].body.contains("電腦開不了機") && items[0].body.contains("請看一下"), "{}", items[0].body);
        // 重送：仍 200、不重複。
        assert_eq!(signed(&r, &group_text("2", "@AI 請看一下", true)).await, StatusCode::OK);
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn retention_zero_keeps_no_group_messages_and_old_ones_are_purged() {
        let (r, pool, _) = app().await;
        allow_group(&pool).await;
        // 一則很舊的訊息（ts=1），保存期限 30 天，下次 webhook 處理後就被清掉。
        line_store::insert_message(&pool, &line_store::NewMessage { chat: &gkey(), msg_id: "ancient", user_id: "u", name: "x", text: "古早", ts: 1, outgoing: false }).await.unwrap();
        signed(&r, &group_text("1", "新的", false)).await;
        assert!(line_store::get_by_msg_id(&pool, &gkey(), "ancient").await.unwrap().is_none());
        assert!(line_store::get_by_msg_id(&pool, &gkey(), "1").await.unwrap().is_some(), "新的留著");
        // 保存天數 0：根本不存。
        let mut g = crate::config::load_global(&pool).await;
        g.line_retention_days = 0;
        crate::config::save_global(&pool, &g).await.unwrap();
        signed(&r, &group_text("2", "不該被存", false)).await;
        assert_eq!(line_store::message_count(&pool, &gkey()).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn member_and_group_names_come_from_line_and_are_cached() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path(format!("/v2/bot/group/{GROUP}/member/{MEMBER}"))).and(header("authorization", "Bearer tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "displayName": "小明" }))).expect(1).mount(&server).await;
        Mock::given(method("GET")).and(path(format!("/v2/bot/group/{GROUP}/summary")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "groupName": "範例客服群" }))).expect(1).mount(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        allow_group(&pool).await;
        assert_eq!(signed(&r, &group_text("1", "請看", false)).await, StatusCode::OK);
        assert_eq!(signed(&r, &group_text("2", "請看", true)).await, StatusCode::OK);
        let m = line_store::get_by_msg_id(&pool, &gkey(), "1").await.unwrap().unwrap();
        assert_eq!(m.name, "小明");
        let it = &store::list_items(&pool, "", None).await.unwrap()[0];
        assert_eq!(it.sender_name.as_deref(), Some("範例客服群 / 小明"));
        assert!(it.body.contains("範例客服群"), "{}", it.body);
        // wiremock 的 expect(1)：第二則沒有再查名稱（快取生效）。
    }

    #[tokio::test]
    async fn names_fall_back_to_a_short_id_when_line_cannot_be_asked() {
        let (r, pool, _) = app().await;
        allow_group(&pool).await;
        signed(&r, &group_text("1", "請看", false)).await;
        let m = line_store::get_by_msg_id(&pool, &gkey(), "1").await.unwrap().unwrap();
        assert_eq!(m.name, "成員222b");
    }

    // ───────── 省費：記錄 replyToken 並沖刷 ─────────

    fn text_event_with_token(id: &str, text: &str, reply_token: &str) -> String {
        format!(r#"{{"events":[{{"type":"message","replyToken":"{reply_token}","source":{{"type":"user","userId":"{UID}"}},"message":{{"type":"text","id":"{id}","text":"{text}"}}}}]}}"#)
    }
    fn ukey() -> String {
        line_source::sender_key(UID)
    }
    /// 建一個待寄出的 LINE 草稿並用 enqueue 讓它進 outbox（沒有 token → Queued）。
    async fn queue_draft(pool: &SqlitePool, id: &str, chat: &str, api_base: &str) {
        store::insert_item(pool, store::NewItem { project_id: "", id: Some(id), source: "line", sender: chat, level: Level::External, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::DRAFT).bind(id).execute(pool).await.unwrap();
        let api = crate::line_delivery::api_for(api_base, Some("tok"));
        let policy = crate::line_delivery::Policy::from(&crate::config::load_global(pool).await);
        let ctx = crate::line_delivery::Ctx { pool, channel: "default", api: api.as_ref(), policy: &policy, usage_pct: None, now: chrono::Utc::now().timestamp() };
        assert_eq!(crate::line_delivery::enqueue(&ctx, id, chat, "答案").await.unwrap(), crate::line_delivery::Outcome::Queued);
    }

    /// 同 `queue_draft`，但指定頻道與 token（多頻道測試用）。
    async fn queue_draft_on(pool: &SqlitePool, channel: &str, id: &str, chat: &str, api_base: &str, token: &str) {
        store::insert_item(pool, store::NewItem { project_id: "", id: Some(id), source: "line", sender: chat, level: Level::External, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::DRAFT).bind(id).execute(pool).await.unwrap();
        let api = crate::line_delivery::api_for(api_base, Some(token));
        let policy = crate::line_delivery::Policy::from(&crate::config::load_global(pool).await);
        let ctx = crate::line_delivery::Ctx { pool, channel, api: api.as_ref(), policy: &policy, usage_pct: None, now: chrono::Utc::now().timestamp() };
        assert_eq!(crate::line_delivery::enqueue(&ctx, id, chat, "答案").await.unwrap(), crate::line_delivery::Outcome::Queued);
    }

    #[tokio::test]
    async fn a_webhook_with_a_reply_token_flushes_waiting_replies_for_free() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v2/bot/message/reply")).and(header("authorization", "Bearer tok"))
            .and(body_partial_json(serde_json::json!({ "replyToken": "rt-1", "messages": [{ "type": "text", "text": "答案" }] })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&server).await;
        let (r, pool, changes) = app_with(Some("tok".into()), server.uri()).await;
        queue_draft(&pool, "old", &ukey(), &server.uri()).await;
        let body = text_event_with_token("1", "再問一個", "rt-1");
        assert_eq!(signed(&r, &body).await, StatusCode::OK);
        assert_eq!(store::get_item(&pool, "old").await.unwrap().unwrap().status, store::DONE);
        assert!(line_store::outbox_get(&pool, "old").await.unwrap().is_none());
        assert!(changes.load(Ordering::SeqCst) >= 1);
    }

    #[tokio::test]
    async fn tokens_are_recorded_for_allowlisted_chats_only() {
        let (r, pool, _) = app().await;
        // 白名單外的群組：不記 token。
        assert_eq!(signed(&r, &group_text_with_token("1", "hi", "rt-out")).await, StatusCode::OK);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_tokens").fetch_one(&pool).await.unwrap();
        assert_eq!(n, 0);
        // 白名單內的群組與一對一：記下。
        allow_group(&pool).await;
        assert_eq!(signed(&r, &group_text_with_token("2", "hi", "rt-grp")).await, StatusCode::OK);
        assert_eq!(signed(&r, &text_event_with_token("3", "hi", "rt-dm")).await, StatusCode::OK);
        let mut chats: Vec<String> = sqlx::query_scalar("SELECT chat FROM line_tokens").fetch_all(&pool).await.unwrap();
        chats.sort();
        let mut want = vec![ukey(), gkey()];
        want.sort();
        assert_eq!(chats, want);
    }

    #[tokio::test]
    async fn a_stranger_dm_does_not_leave_a_token_and_bad_signatures_still_401() {
        let (r, pool, _) = app().await;
        let stranger = text_event_with_token("2", "hi", "rt-x").replace(UID, "Uffffffffffffffffffffffffffffffff");
        assert_eq!(signed(&r, &stranger).await, StatusCode::OK);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_tokens").fetch_one(&pool).await.unwrap();
        assert_eq!(n, 0);
        let body = text_event_with_token("1", "hi", "rt-y");
        assert_eq!(post_hook(&r, &body, Some(&sign("wrong", body.as_bytes()))).await, StatusCode::UNAUTHORIZED);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_tokens").fetch_one(&pool).await.unwrap();
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn without_credentials_the_webhook_still_answers_200_and_keeps_the_queue_intact() {
        let (r, pool, _) = app().await; // token = None
        queue_draft(&pool, "old", &ukey(), "http://127.0.0.1:1").await;
        assert_eq!(signed(&r, &text_event_with_token("1", "hi", "rt-1")).await, StatusCode::OK);
        assert_eq!(store::get_item(&pool, "old").await.unwrap().unwrap().status, store::DRAFT);
        let row = line_store::outbox_get(&pool, "old").await.unwrap().unwrap();
        assert_eq!((row.state.as_str(), row.tries), ("waiting", 0), "沒憑證不該消耗重試次數");
    }

    fn group_text_with_token(id: &str, text: &str, reply_token: &str) -> String {
        let now_ms = chrono::Utc::now().timestamp_millis();
        format!(r#"{{"events":[{{"type":"message","replyToken":"{reply_token}","timestamp":{now_ms},"source":{{"type":"group","groupId":"{GROUP}","userId":"{MEMBER}"}},"message":{{"type":"text","id":"{id}","text":"{text}"}}}}]}}"#)
    }

    // ───────── 第二期：已收到＋按鈕 ─────────

    async fn enable_ack(pool: &SqlitePool) {
        let mut g = crate::config::load_global(pool).await;
        g.line_ack_with_button = true;
        crate::config::save_global(pool, &g).await.unwrap();
    }
    async fn reply_bodies(server: &MockServer) -> Vec<serde_json::Value> {
        server.received_requests().await.unwrap().iter().filter(|r| r.url.path() == "/v2/bot/message/reply").map(|r| serde_json::from_slice(&r.body).unwrap()).collect()
    }
    async fn mount_reply_ok(server: &MockServer) {
        Mock::given(method("POST")).and(path("/v2/bot/message/reply")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).mount(server).await;
    }

    #[tokio::test]
    async fn with_the_switch_off_no_ack_is_sent_and_the_token_is_pooled() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        assert_eq!(signed(&r, &text_event_with_token("1", "電腦壞了", "rt-1")).await, StatusCode::OK);
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 1);
        assert!(reply_bodies(&server).await.is_empty());
        assert_eq!(line_store::take_fresh_token(&pool, "default", &ukey(), chrono::Utc::now().timestamp(), 55).await.unwrap().as_deref(), Some("rt-1"));
    }

    #[tokio::test]
    async fn a_new_question_gets_one_free_ack_with_a_postback_button_and_its_token_is_spent() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        enable_ack(&pool).await;
        assert_eq!(signed(&r, &text_event_with_token("1", "電腦壞了", "rt-1")).await, StatusCode::OK);
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert_eq!(items.len(), 1);
        let bodies = reply_bodies(&server).await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["replyToken"], "rt-1");
        let m = &bodies[0]["messages"][0];
        assert_eq!(m["text"], crate::line_delivery::ACK_TEXT);
        let a = &m["quickReply"]["items"][0]["action"];
        assert_eq!((a["type"].as_str(), a["label"].as_str(), a["data"].as_str()), (Some("postback"), Some("查看回覆"), Some(format!("p={}", items[0].id).as_str())));
        assert!(line_store::ack_exists(&pool, "default", &items[0].id).await.unwrap());
        assert!(line_store::take_fresh_token(&pool, "default", &ukey(), chrono::Utc::now().timestamp(), 55).await.unwrap().is_none(), "用掉的 token 不可再被取用");
        // LINE 重送同一則（新 token）：不是新題目，不再送 ack，token 照常入池。
        assert_eq!(signed(&r, &text_event_with_token("1", "電腦壞了", "rt-2")).await, StatusCode::OK);
        assert_eq!(reply_bodies(&server).await.len(), 1, "每題只送一次");
        assert_eq!(line_store::take_fresh_token(&pool, "default", &ukey(), chrono::Utc::now().timestamp(), 55).await.unwrap().as_deref(), Some("rt-2"));
    }

    #[tokio::test]
    async fn an_invalid_token_does_not_stop_the_item_from_being_queued_and_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v2/bot/message/reply")).respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({"message":"Invalid reply token"}))).mount(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        enable_ack(&pool).await;
        assert_eq!(signed(&r, &text_event_with_token("1", "電腦壞了", "rt-1")).await, StatusCode::OK);
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 1);
        assert_eq!(reply_bodies(&server).await.len(), 1);
        assert!(line_store::take_fresh_token(&pool, "default", &ukey(), chrono::Utc::now().timestamp(), 55).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_group_mention_gets_the_ack_too() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        allow_group(&pool).await;
        enable_ack(&pool).await;
        // 沒 @ 只是記錄，不送 ack、token 入池。
        assert_eq!(signed(&r, &group_text_with_token("1", "電腦開不了機", "rt-a")).await, StatusCode::OK);
        assert!(reply_bodies(&server).await.is_empty());
        let body = group_text_with_token("2", "請看一下", "rt-b").replace(r#""text":"請看一下""#, r#""text":"@AI 請看一下","mention":{"mentionees":[{"index":0,"length":3,"type":"user","isSelf":true}]}"#);
        assert_eq!(signed(&r, &body).await, StatusCode::OK);
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert_eq!(items.len(), 1);
        let bodies = reply_bodies(&server).await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["replyToken"], "rt-b");
        assert_eq!(bodies[0]["messages"][0]["quickReply"]["items"][0]["action"]["data"], format!("p={}", items[0].id));
        assert_eq!(line_store::take_fresh_token(&pool, "default", &gkey(), chrono::Utc::now().timestamp(), 55).await.unwrap().as_deref(), Some("rt-a"), "只有 rt-b 被用掉");
    }

    #[tokio::test]
    async fn without_credentials_no_ack_is_attempted_even_when_enabled() {
        let (r, pool, _) = app().await;
        enable_ack(&pool).await;
        assert_eq!(signed(&r, &text_event_with_token("1", "電腦壞了", "rt-1")).await, StatusCode::OK);
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 1);
        let items = store::list_items(&pool, "", None).await.unwrap();
        assert!(!line_store::ack_exists(&pool, "default", &items[0].id).await.unwrap());
    }

    // ───────── 第二期：postback 與「查看回覆」文字指令 ─────────

    fn postback_user(token: &str, data: &str) -> String {
        format!(r#"{{"events":[{{"type":"postback","timestamp":1462629479859,"replyToken":"{token}","source":{{"type":"user","userId":"{UID}"}},"postback":{{"data":"{data}"}}}}]}}"#)
    }
    fn postback_group(token: &str, data: &str) -> String {
        format!(r#"{{"events":[{{"type":"postback","timestamp":1462629479859,"replyToken":"{token}","source":{{"type":"group","groupId":"{GROUP}"}},"postback":{{"data":"{data}"}}}}]}}"#)
    }
    fn reply_texts(b: &serde_json::Value) -> Vec<String> {
        b["messages"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap().to_string()).collect()
    }

    #[tokio::test]
    async fn a_postback_gets_the_ready_answer_with_the_new_token() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, changes) = app_with(Some("tok".into()), server.uri()).await;
        enable_ack(&pool).await;
        queue_draft(&pool, "old", &ukey(), &server.uri()).await;
        assert_eq!(signed(&r, &postback_user("pt-1", "p=old")).await, StatusCode::OK);
        let bodies = reply_bodies(&server).await;
        assert_eq!(bodies.len(), 1);
        assert_eq!((bodies[0]["replyToken"].as_str(), reply_texts(&bodies[0])), (Some("pt-1"), vec!["答案".to_string()]));
        assert_eq!(store::get_item(&pool, "old").await.unwrap().unwrap().status, store::DONE);
        assert!(line_store::outbox_get(&pool, "old").await.unwrap().is_none());
        assert!(changes.load(Ordering::SeqCst) >= 1);
        // 沒有開出新題目、token 只用一次。
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 1);
        assert!(line_store::take_fresh_token(&pool, "default", &ukey(), chrono::Utc::now().timestamp(), 55).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_postback_before_the_answer_gets_still_working_with_the_button_and_a_sent_one_gets_sent() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        enable_ack(&pool).await;
        store::insert_item(&pool, store::NewItem { project_id: "", id: Some("busy"), source: "line", sender: &ukey(), level: Level::External, subject: "s", body: "b", message_id: "busy", status: store::RUNNING }).await.unwrap().unwrap();
        assert_eq!(signed(&r, &postback_user("pt-1", "p=busy")).await, StatusCode::OK);
        let b = reply_bodies(&server).await;
        assert_eq!(reply_texts(&b[0]), vec![crate::line_delivery::WORKING_TEXT.to_string()]);
        assert_eq!(b[0]["messages"][0]["quickReply"]["items"][0]["action"]["data"], "p=busy");
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = 'busy'").bind(store::DONE).execute(&pool).await.unwrap();
        assert_eq!(signed(&r, &postback_user("pt-2", "p=busy")).await, StatusCode::OK);
        let b = reply_bodies(&server).await;
        assert_eq!(b.len(), 2);
        assert_eq!(reply_texts(&b[1]), vec![crate::line_delivery::ALREADY_SENT_TEXT.to_string()]);
        assert!(b[1]["messages"][0].get("quickReply").is_none(), "已送出不再附按鈕");
    }

    #[tokio::test]
    async fn a_postback_from_another_chat_is_ignored_without_any_reply() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        allow_group(&pool).await;
        enable_ack(&pool).await;
        queue_draft(&pool, "old", &ukey(), &server.uri()).await;
        // 白名單內的群組拿到別人的 item_id：不回任何訊息，答案原封不動。
        assert_eq!(signed(&r, &postback_group("pt-g", "p=old")).await, StatusCode::OK);
        assert!(reply_bodies(&server).await.is_empty());
        assert_eq!(line_store::outbox_get(&pool, "old").await.unwrap().unwrap().state, "waiting");
        assert_eq!(store::get_item(&pool, "old").await.unwrap().unwrap().status, store::DRAFT);
        // 沒用到的 token 照常進該群組的池。
        assert_eq!(line_store::take_fresh_token(&pool, "default", &gkey(), chrono::Utc::now().timestamp(), 55).await.unwrap().as_deref(), Some("pt-g"));
    }

    #[tokio::test]
    async fn postbacks_are_ignored_when_the_switch_is_off() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        queue_draft(&pool, "old", &ukey(), &server.uri()).await; // 開關預設關閉
        assert_eq!(signed(&r, &postback_user("pt-1", "p=old")).await, StatusCode::OK);
        assert!(reply_bodies(&server).await.is_empty());
        assert_eq!(line_store::outbox_get(&pool, "old").await.unwrap().unwrap().state, "waiting");
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_tokens").fetch_one(&pool).await.unwrap();
        assert_eq!(n, 0, "關閉時連 token 都不記");
    }

    #[tokio::test]
    async fn the_view_reply_text_command_acts_like_the_button_and_opens_nothing() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        enable_ack(&pool).await;
        queue_draft(&pool, "old", &ukey(), &server.uri()).await;
        assert_eq!(signed(&r, &text_event_with_token("m1", " 查看回覆 ", "rt-q")).await, StatusCode::OK);
        let b = reply_bodies(&server).await;
        assert_eq!(b.len(), 1);
        assert_eq!((b[0]["replyToken"].as_str(), reply_texts(&b[0])), (Some("rt-q"), vec!["答案".to_string()]));
        assert_eq!(store::get_item(&pool, "old").await.unwrap().unwrap().status, store::DONE);
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 1, "不開題");
    }

    #[tokio::test]
    async fn the_text_command_works_in_a_whitelisted_group_for_its_own_waiting_answer() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        allow_group(&pool).await;
        enable_ack(&pool).await;
        queue_draft(&pool, "g1", &gkey(), &server.uri()).await;
        assert_eq!(signed(&r, &group_text_with_token("m1", "查看回覆", "rt-g")).await, StatusCode::OK);
        let b = reply_bodies(&server).await;
        assert_eq!((b.len(), b[0]["replyToken"].as_str(), reply_texts(&b[0])), (1, Some("rt-g"), vec!["答案".to_string()]));
        assert_eq!(store::get_item(&pool, "g1").await.unwrap().unwrap().status, store::DONE);
    }

    #[tokio::test]
    async fn the_text_command_is_an_ordinary_message_when_the_switch_is_off_or_nothing_is_waiting() {
        let server = MockServer::start().await;
        mount_reply_ok(&server).await;
        // 關閉：當一般訊息（開題）。
        let (r, pool, _) = app_with(Some("tok".into()), server.uri()).await;
        queue_draft(&pool, "old", &ukey(), &server.uri()).await;
        assert_eq!(signed(&r, &text_event_with_token("m1", "查看回覆", "rt-q")).await, StatusCode::OK);
        assert_eq!(store::list_items(&pool, "", None).await.unwrap().len(), 2, "當一般訊息開題");
        // 開啟但沒有等待中的答案：同樣當一般訊息。
        let (r2, pool2, _) = app_with(Some("tok".into()), server.uri()).await;
        enable_ack(&pool2).await;
        assert_eq!(signed(&r2, &text_event_with_token("m1", "查看回覆", "rt-q")).await, StatusCode::OK);
        assert_eq!(store::list_items(&pool2, "", None).await.unwrap().len(), 1);
    }

    // ───────── 多頻道 ─────────

    fn runtime(id: &str, secret: &str, token: Option<&str>, api_base: &str) -> ChannelRuntime {
        ChannelRuntime { id: id.into(), secret: secret.into(), token: token.map(str::to_string), api: crate::line_delivery::api_for(api_base, token) }
    }
    fn cand(id: &str, channel: &str) -> (String, String) {
        (id.into(), channel.into())
    }
    fn to_candidate((id, channel): &(String, String)) -> Candidate {
        Candidate { id: id.into(), name: id.into(), cfg: Config { line_enabled: true, line_channel: channel.into(), ..Config::default() } }
    }
    /// 自組多頻道 `LineState`：`channels` 全部放進 map，`cands` 是專案清單。
    async fn multi_app(channels: Vec<ChannelRuntime>, cands: Vec<(String, String)>) -> (Router, SqlitePool) {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        let st = Arc::new(LineState {
            pool: pool.clone(),
            attach_root: std::env::temp_dir().join("aiterm-line-test"),
            api_base: String::new(),
            channels: channels.into_iter().map(|c| (c.id.clone(), c)).collect(),
            candidates: Box::new(move || {
                let c: Vec<Candidate> = cands.iter().map(to_candidate).collect();
                Box::pin(async move { c })
            }),
            on_change: Box::new(|| {}),
            integration: None,
            desk: true,
        });
        (router(st), pool)
    }
    async fn post_to(r: &Router, path: &str, body: &str, secret: &str) -> StatusCode {
        let req = Request::post(path).header("content-type", "application/json").header("x-line-signature", sign(secret, body.as_bytes()));
        r.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap().status()
    }
    async fn allow(pool: &SqlitePool, project: &str) {
        store::upsert_sender(pool, project, &Sender { address: format!("line:{UID}"), level: Level::External, skip_auth: false }).await.unwrap();
    }

    #[tokio::test]
    async fn only_a_signed_real_message_counts_as_received_even_from_someone_not_on_the_allowlist() {
        let (r, pool) = multi_app(vec![runtime("default", SECRET, None, ""), runtime("acme", "acme-secret", None, "")], vec![cand("pa", "acme")]).await;
        let at = |id: &'static str| { let pool = pool.clone(); async move { store::get_setting(&pool, &format!("line_last_inbound:{id}")).await.unwrap() } };
        let body = text_event("1", "你好");
        post_to(&r, "/line/webhook/acme", &body, SECRET).await;
        assert_eq!(post_to(&r, "/line/webhook/acme", r#"{"events":[]}"#, "acme-secret").await, StatusCode::OK, "Verify");
        assert_eq!(at("acme").await, None);
        assert_eq!(post_to(&r, "/line/webhook/acme", &body, "acme-secret").await, StatusCode::OK);
        assert!(at("acme").await.is_some() && at("default").await.is_none());
    }

    #[tokio::test]
    async fn a_named_channel_path_verifies_with_that_channels_own_secret() {
        let (r, pool) = multi_app(vec![runtime("default", SECRET, None, ""), runtime("acme", "acme-secret", None, "")], vec![cand("pd", ""), cand("pa", "acme")]).await;
        allow(&pool, "pa").await;
        let body = text_event("1", "電腦壞了");
        assert_eq!(post_to(&r, "/line/webhook/acme", &body, SECRET).await, StatusCode::UNAUTHORIZED, "用 default 的 secret 簽 acme 的路徑");
        assert!(store::list_items(&pool, "pa", None).await.unwrap().is_empty());
        assert_eq!(post_to(&r, "/line/webhook/acme", &body, "acme-secret").await, StatusCode::OK);
        assert_eq!(store::list_items(&pool, "pa", None).await.unwrap().len(), 1);
        // 反過來：default 路徑不吃 acme 的 secret。
        assert_eq!(post_to(&r, WEBHOOK_PATH, &body, "acme-secret").await, StatusCode::UNAUTHORIZED);
        // 缺簽章 header 也是 401。
        let req = Request::post("/line/webhook/acme").body(Body::from(body.clone())).unwrap();
        assert_eq!(r.clone().oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn unknown_missing_and_invalid_channel_ids_are_404() {
        let (r, _) = multi_app(vec![runtime("default", SECRET, None, "")], vec![cand("pd", "")]).await;
        let body = text_event("1", "hi");
        for p in ["/line/webhook/nosuch", "/line/webhook/ACME", "/line/webhook/..", "/line/webhook/a:b", "/line/webhook/default", "/line/webhook/-x"] {
            assert_eq!(post_to(&r, p, &body, SECRET).await, StatusCode::NOT_FOUND, "{p}");
        }
        // 頻道存在但沒設 secret → 401。
        let (r, _) = multi_app(vec![runtime("default", SECRET, None, ""), runtime("acme", "", None, "")], vec![]).await;
        assert_eq!(post_to(&r, "/line/webhook/acme", &body, "").await, StatusCode::UNAUTHORIZED);
        // GET 到具名路徑仍是 405。
        let resp = r.oneshot(Request::get("/line/webhook/acme").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn each_channels_events_only_reach_the_projects_on_that_channel() {
        // 同一個 userId 同時在兩個專案的白名單：各走各的頻道，不算 ambiguous_project。
        let (r, pool) = multi_app(vec![runtime("default", SECRET, None, ""), runtime("acme", "acme-secret", None, "")], vec![cand("pd", ""), cand("pa", "acme")]).await;
        allow(&pool, "pd").await;
        allow(&pool, "pa").await;
        assert_eq!(post_to(&r, "/line/webhook/acme", &text_event("a1", "給 acme"), "acme-secret").await, StatusCode::OK);
        assert_eq!(post_to(&r, WEBHOOK_PATH, &text_event("d1", "給預設"), SECRET).await, StatusCode::OK);
        let pa = store::list_items(&pool, "pa", None).await.unwrap();
        let pd = store::list_items(&pool, "pd", None).await.unwrap();
        assert_eq!((pa.len(), pa[0].body.as_str()), (1, "給 acme"));
        assert_eq!((pd.len(), pd[0].body.as_str()), (1, "給預設"));
        assert!(store::dropped_counts(&pool, "").await.unwrap().iter().all(|(k, _)| k != "ambiguous_project"));
    }

    #[tokio::test]
    async fn two_projects_on_the_same_channel_with_overlapping_allowlists_stay_ambiguous() {
        let (r, pool) = multi_app(vec![runtime("default", SECRET, None, ""), runtime("acme", "acme-secret", None, "")], vec![cand("pa1", "acme"), cand("pa2", "acme")]).await;
        allow(&pool, "pa1").await;
        allow(&pool, "pa2").await;
        assert_eq!(post_to(&r, "/line/webhook/acme", &text_event("1", "誰的"), "acme-secret").await, StatusCode::OK);
        assert!(store::list_items(&pool, "pa1", None).await.unwrap().is_empty());
        assert!(store::list_items(&pool, "pa2", None).await.unwrap().is_empty());
        assert_eq!(store::dropped_counts(&pool, "").await.unwrap(), vec![("ambiguous_project".to_string(), 1)]);
    }

    #[tokio::test]
    async fn a_channels_events_never_flush_or_pool_another_channels_tokens_and_outbox() {
        let server_d = MockServer::start().await;
        let server_a = MockServer::start().await;
        mount_reply_ok(&server_d).await;
        mount_reply_ok(&server_a).await;
        let (r, pool) = multi_app(
            vec![runtime("default", SECRET, Some("tok-d"), &server_d.uri()), runtime("acme", "acme-secret", Some("tok-a"), &server_a.uri())],
            vec![cand("pd", ""), cand("pa", "acme")],
        )
        .await;
        allow(&pool, "pd").await;
        allow(&pool, "pa").await;
        // default 頻道有一筆等著送的回覆（用 default 的 api 排進 outbox）。
        queue_draft_on(&pool, "default", "old", &ukey(), &server_d.uri(), "tok-d").await;
        // acme 頻道的事件：不可沖刷 default 的 outbox，token 記在 acme 名下。
        assert_eq!(post_to(&r, "/line/webhook/acme", &text_event_with_token("1", "問", "rt-a"), "acme-secret").await, StatusCode::OK);
        assert_eq!(line_store::outbox_get(&pool, "old").await.unwrap().unwrap().state, "waiting");
        assert!(reply_bodies(&server_d).await.is_empty() && reply_bodies(&server_a).await.is_empty());
        let now = chrono::Utc::now().timestamp();
        assert!(line_store::take_fresh_token(&pool, "default", &ukey(), now, 55).await.unwrap().is_none());
        assert_eq!(line_store::take_fresh_token(&pool, "acme", &ukey(), now, 55).await.unwrap().as_deref(), Some("rt-a"));
        // default 頻道的事件才會沖刷它自己的 outbox，且用 default 的 token 打到 default 的 LINE。
        assert_eq!(post_to(&r, WEBHOOK_PATH, &text_event_with_token("2", "再問", "rt-d"), SECRET).await, StatusCode::OK);
        assert_eq!(store::get_item(&pool, "old").await.unwrap().unwrap().status, store::DONE);
        assert_eq!(reply_bodies(&server_d).await.len(), 1);
        assert!(reply_bodies(&server_a).await.is_empty());
        let reqs = server_d.received_requests().await.unwrap();
        assert!(reqs.iter().all(|q| q.headers.get("authorization").unwrap() == "Bearer tok-d"));
    }

    #[tokio::test]
    async fn acks_and_postbacks_use_the_channels_own_api() {
        let server_d = MockServer::start().await;
        let server_a = MockServer::start().await;
        mount_reply_ok(&server_d).await;
        mount_reply_ok(&server_a).await;
        let (r, pool) = multi_app(
            vec![runtime("default", SECRET, Some("tok-d"), &server_d.uri()), runtime("acme", "acme-secret", Some("tok-a"), &server_a.uri())],
            vec![cand("pd", ""), cand("pa", "acme")],
        )
        .await;
        allow(&pool, "pd").await;
        allow(&pool, "pa").await;
        enable_ack(&pool).await;
        // 新題目的「已收到」走 acme 自己的 api 與 token。
        assert_eq!(post_to(&r, "/line/webhook/acme", &text_event_with_token("1", "電腦壞了", "rt-a"), "acme-secret").await, StatusCode::OK);
        assert_eq!(reply_bodies(&server_a).await.len(), 1);
        assert!(reply_bodies(&server_d).await.is_empty());
        assert!(line_store::ack_exists(&pool, "acme", &store::list_items(&pool, "pa", None).await.unwrap()[0].id).await.unwrap());
        // postback：acme 頻道排隊的答案，用 acme 的 postback 取走，回覆打到 acme。
        queue_draft_on(&pool, "acme", "old", &ukey(), &server_a.uri(), "tok-a").await;
        assert_eq!(post_to(&r, "/line/webhook/acme", &postback_user("pt-1", "p=old"), "acme-secret").await, StatusCode::OK);
        let b = reply_bodies(&server_a).await;
        assert_eq!(b.len(), 2);
        assert_eq!((b[1]["replyToken"].as_str(), reply_texts(&b[1])), (Some("pt-1"), vec!["答案".to_string()]));
        assert!(reply_bodies(&server_d).await.is_empty());
        for q in server_a.received_requests().await.unwrap() {
            assert_eq!(q.headers.get("authorization").unwrap(), "Bearer tok-a");
        }
    }
}
