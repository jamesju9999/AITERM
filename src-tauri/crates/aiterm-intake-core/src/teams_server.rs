//! Teams 機器人的宿主共用層：入站 webhook（`POST /teams/messages`）→ 建立問題項目，以及寄出回覆。
//! 桌面與 server 只負責「依設定啟停監聽、從祕密庫取 client secret、通知畫面」；流程都在這裡。
//! 規格：docs/superpowers/specs/2026-12-02-teams-bot-and-server-sync-design.md（子專案 A）
use crate::config::{Config, GlobalConfig};
use crate::host::Secrets;
use crate::queue::{self, Ingested};
use crate::reply_files::{self, ReplyFile};
use crate::rules::{self, Level};
use crate::teams_api::{HttpTeamsApi, NoCredentialsApi, TeamsApi, TEAMS_SECRET_ID};
use crate::teams_auth::{Clock, KeySource};
use crate::teams_inbound::{self, InboundOutcome};
use crate::teams_source::{ConvRef, TeamsInbound};
use crate::telegram_source::{subject_of, Candidate};
use crate::{config, store, teams_store};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

pub const WEBHOOK_PATH: &str = "/teams/messages";
/// Teams 的 activity 很小（附件是網址）；1 MB 綽綽有餘，也擋掉灌爆。
const MAX_BODY: usize = 1024 * 1024;

type Candidates = Pin<Box<dyn Future<Output = Vec<Candidate>> + Send>>;

/// 入站統計（只在記憶體；重啟歸零）：給狀態畫面顯示「最近入站」與「最近驗證失敗原因」。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsView {
    /// 最近一次通過驗證的入站時間（Unix 秒）。
    pub last_inbound_at: Option<i64>,
    /// 最近一次被拒的原因（不含 token）與時間。
    pub last_reject_reason: Option<String>,
    pub last_reject_at: Option<i64>,
    pub reject_count: u64,
}

#[derive(Default)]
pub struct TeamsStats(parking_lot::Mutex<StatsView>);

impl TeamsStats {
    pub fn snapshot(&self) -> StatsView {
        self.0.lock().clone()
    }
    fn inbound(&self, now: i64) {
        self.0.lock().last_inbound_at = Some(now);
    }
    fn reject(&self, reason: String, now: i64) {
        let mut s = self.0.lock();
        s.last_reject_reason = Some(reason);
        s.last_reject_at = Some(now);
        s.reject_count += 1;
    }
}

pub struct TeamsState {
    pub pool: SqlitePool,
    pub attach_root: PathBuf,
    /// 驗章金鑰（正式：`HttpKeySource::new(OPENID_METADATA_URL, …)`；測試注入固定金鑰）。
    pub keys: Arc<dyn KeySource>,
    /// 宿主持有同一份，監聽重啟後統計仍在。
    pub stats: Arc<TeamsStats>,
    pub clock: Clock,
    pub candidates: Box<dyn Fn() -> Candidates + Send + Sync>,
    pub on_change: Box<dyn Fn() + Send + Sync>,
    /// 下載附件用的 API，參數是收到訊息的 Bot id（每次重新組，改了憑證不必重啟）。
    pub api: Box<dyn Fn(String) -> ApiFuture + Send + Sync>,
    /// 核准卡片的按鈕；`None`＝這個宿主不處理（按了只回一句說明）。
    pub approvals: Option<ApprovalWiring>,
    /// 訊息平台：按鈕與訊息先問它要不要接手。
    pub integration: Option<Arc<crate::integration::Hub>>,
}

/// 核准卡片按鈕要用的宿主介面。
#[derive(Clone)]
pub struct ApprovalWiring {
    pub host: Arc<dyn crate::approvals::ApprovalHost>,
    pub apis: Arc<dyn crate::approvals::Apis>,
}

pub type ApiFuture = Pin<Box<dyn Future<Output = Arc<dyn TeamsApi>> + Send>>;

/// `POST /teams/messages`：驗證、去重後**立即**回 200，建立項目在背景做（Teams 要求 25 秒內回應）。
/// 被拒時回 `Rejection::http_status()`，原因寫日誌（`handle_inbound_multi` 已寫）並記進統計。
async fn webhook(State(st): State<Arc<TeamsState>>, headers: HeaderMap, body: Bytes) -> axum::response::Response {
    use axum::response::IntoResponse;
    let now = (st.clock)();
    // 每次請求重新載入：增刪 Bot、存憑證、改租戶／issuer 都不必重啟。
    let g = config::load_global(&st.pool).await;
    let bots: Vec<teams_inbound::BotSettings> = crate::teams_bots::active(&st.pool).await.into_iter().map(|b| teams_inbound::BotSettings { bot: b.id, app_id: b.app_id, tenant_id: b.tenant_id }).collect();
    let auth = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    match teams_inbound::handle_inbound_multi(&st.pool, auth, &body, &bots, &g.teams_allowed_tenants, &g.teams_issuers, st.keys.as_ref(), now).await {
        Ok(outcome) => {
            st.stats.inbound(now);
            // 卡片按鈕（已驗章）：要同步回應新的卡片。
            if let Some(v) = serde_json::from_slice::<serde_json::Value>(&body).ok().filter(crate::approvals::is_card_action) {
                let platform = match (&outcome, &st.integration) {
                    (InboundOutcome::Duplicate(_), _) | (_, None) => None,
                    (_, Some(hub)) => hub.teams_action(&v).await,
                };
                let reply = match (&outcome, &st.approvals) {
                    _ if platform.is_some() => platform.unwrap_or_default(),
                    (InboundOutcome::Duplicate(_), _) => crate::approvals::message_response("這個按鈕已經處理過了。"),
                    (_, Some(w)) => crate::approvals::handle_invoke(&st.pool, w.host.clone(), w.apis.clone(), &v, now).await,
                    (_, None) => crate::approvals::message_response("AITerm 目前沒有處理核准卡片。"),
                };
                (st.on_change)();
                return axum::Json(reply).into_response();
            }
            if let InboundOutcome::Accepted(m) = outcome {
                tokio::spawn(ingest(st.clone(), m, now));
            }
            StatusCode::OK.into_response()
        }
        Err(r) => {
            st.stats.reject(r.reason(), now);
            StatusCode::from_u16(r.http_status()).unwrap_or(StatusCode::UNAUTHORIZED).into_response()
        }
    }
}

/// 宿主把這個 router 併進 LINE webhook 的同一個監聽（同一埠）。
pub fn router(st: Arc<TeamsState>) -> Router {
    Router::new().route(WEBHOOK_PATH, post(webhook).layer(DefaultBodyLimit::max(MAX_BODY))).with_state(st)
}

// ───────── 回覆、憑證、狀態（桌面命令與 server 路由共用）─────────

/// 依全域設定與祕密庫的 client secret 組出 API（等同 default Bot；三個值缺一就是永遠回 `NotConfigured` 的實作）。
/// `login_base` 正式用 [`crate::teams_api::LOGIN_BASE`]；測試指向假的登入端點。
pub fn api_for(g: &GlobalConfig, secret: Option<&str>, login_base: &str) -> Arc<dyn TeamsApi> {
    let bot = crate::teams_bots::TeamsBot { id: crate::teams_bots::DEFAULT_BOT.into(), name: String::new(), enabled: true, app_id: g.teams_app_id.clone(), tenant_id: g.teams_tenant_id.clone(), ..Default::default() };
    api_for_bot(&bot, secret, login_base)
}

/// 以 Bot 的 App ID／租戶與其 secret 組出 API；缺任一項 → `NoCredentialsApi`（錯誤訊息仍是「尚未設定…」）。
pub fn api_for_bot(bot: &crate::teams_bots::TeamsBot, secret: Option<&str>, login_base: &str) -> Arc<dyn TeamsApi> {
    match secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) if !bot.app_id.trim().is_empty() && !bot.tenant_id.trim().is_empty() => Arc::new(HttpTeamsApi::new(&bot.app_id, &bot.tenant_id, s).with_login_base(login_base)),
        _ => Arc::new(NoCredentialsApi),
    }
}

/// 依項目所屬專案接的 Bot 找憑證。項目或 Bot 不存在、Bot 停用 → `Err`。
pub async fn bot_for_item(pool: &SqlitePool, item_id: &str) -> Result<crate::teams_bots::TeamsBot, String> {
    let item = store::get_item(pool, item_id).await.map_err(|e| e.to_string())?.ok_or("找不到項目")?;
    let cfg = config::load(pool, &item.project_id).await;
    crate::teams_bots::get(pool, crate::teams_bots::bot_of(&cfg)).await.filter(|b| b.enabled).ok_or_else(|| "這個專案接的 Teams Bot 已不存在或已停用".to_string())
}

/// `bot_for_item` ＋ 該 Bot 的 secret ＋ `api_for_bot`：server 與桌面寄出回覆共用。
pub async fn api_for_item(pool: &SqlitePool, secrets: &dyn Secrets, item_id: &str, login_base: &str) -> Result<Arc<dyn TeamsApi>, String> {
    let bot = bot_for_item(pool, item_id).await?;
    Ok(api_for_bot(&bot, crate::teams_bots::secret_of(secrets, &bot.id).as_deref(), login_base))
}

/// 正在寄送的題目（資料庫, 題目 id）：上傳檔案可能花一段時間，擋掉重複按寄出。
static SENDING: parking_lot::Mutex<std::collections::BTreeSet<(usize, String)>> = parking_lot::Mutex::new(std::collections::BTreeSet::new());

/// 同一個連線池的複本共用同一份選項，拿它的位址當作「哪個資料庫」。
fn sending_key(pool: &SqlitePool, item_id: &str) -> (usize, String) {
    (Arc::as_ptr(&pool.connect_options()) as usize, item_id.to_string())
}

/// 這題正在寄送（Teams 與 LINE 的人員寄送共用這個鎖）：附件清單已經定下來，不能再增刪。
pub(crate) fn is_sending(pool: &SqlitePool, item_id: &str) -> bool {
    SENDING.lock().contains(&sending_key(pool, item_id))
}

pub(crate) struct SendGuard((usize, String));
impl SendGuard {
    pub(crate) fn take(pool: &SqlitePool, item_id: &str) -> Option<Self> {
        let key = sending_key(pool, item_id);
        SENDING.lock().insert(key.clone()).then(|| Self(key))
    }
}
impl Drop for SendGuard {
    fn drop(&mut self) {
        SENDING.lock().remove(&self.0);
    }
}

/// 寄出一題 Teams 項目的回覆：用開題時存的回覆位址送（Markdown），成功才標成已寄出。
/// 失敗回 `Err`（項目維持草稿，宿主把原因寫進項目的錯誤欄位，人員可再按寄出重試）；這裡不重試、不重複送。
/// 不經 LINE 的送達階梯、不記 LINE 用量；送出的內容只有回覆本身（遮蔽祕密後）與附件，不附任何用量或額度資訊。
///
/// 有附件時的順序：先檢查、處理與上傳全部檔案（任何一個失敗就什麼都不送）→ 文字（含檔案連結）→ 圖片逐張。
/// 文字或圖片送到一半失敗時會記下進度，重試只送還沒送的；之後才加的頻道檔案另送一則只有連結的訊息。
pub async fn send_item_reply(pool: &SqlitePool, api: &dyn TeamsApi, item_id: &str, body: &str) -> Result<(), String> {
    let _guard = SendGuard::take(pool, item_id).ok_or("這題正在寄送中，請稍候")?;
    // 拿到鎖之後再看一次狀態：前一個寄送可能剛好完成，不能再送一遍。
    if store::get_item(pool, item_id).await.map_err(|e| e.to_string())?.is_none_or(|i| i.status != store::DRAFT) {
        return Err("只有草稿可以寄出".into());
    }
    let conv = teams_store::get_conv(pool, item_id).await.map_err(|e| e.to_string())?.ok_or("找不到這題的 Teams 對話位址（資料已刪除或是舊資料），無法回覆")?;
    let db = |e: sqlx::Error| e.to_string();
    let files: Vec<ReplyFile> = reply_files::list(pool, item_id).await.map_err(db)?.into_iter().filter(|f| f.rejected.is_none()).collect();
    // 比對的是本文，不含連結：連結會因為補上傳、移除附件而變，不能因此把整段回覆再送一次。
    let body = crate::filter::redact(body);
    let text_sent = reply_files::sent_text(pool, item_id).await.map_err(db)?.as_deref() == Some(body.as_str());
    let images = prepare_files(pool, api, &conv, item_id, &files, text_sent).await?;

    // 文字已經送過的話，只補「還沒告訴對方」的檔案連結。
    let links: Vec<String> = reply_files::list(pool, item_id).await.map_err(db)?.iter()
        .filter(|f| !text_sent || (f.sent_at.is_none() && !f.is_image()))
        .filter_map(|f| f.web_url.as_ref().map(|u| link(&f.display_name, u)))
        .collect();
    let mut parts: Vec<String> = Vec::new();
    if !text_sent {
        parts.push(if links.is_empty() { body.clone() } else { body.trim_end().to_string() });
    }
    if !links.is_empty() {
        parts.push(format!("附件：\n\n{}", links.join("\n")));
    }
    if !parts.is_empty() {
        let text = parts.join("\n\n");
        match addressee(pool, item_id, &conv).await {
            Some(who) => api.send_reply_to(&conv, &who, &text).await,
            None => api.send_reply(&conv, &text).await,
        }
        .map_err(|e| e.to_string())?;
        if !images.is_empty() {
            reply_files::set_sent_text(pool, item_id, &body).await.map_err(db)?;
        }
        for f in files.iter().filter(|f| f.sent_at.is_none() && !f.is_image()) {
            reply_files::mark_sent(pool, &f.id).await.map_err(db)?;
        }
    }
    let total = images.len();
    for (n, (f, img)) in images.into_iter().enumerate() {
        if let Err(e) = send_one_image(api, &conv, &f, img).await {
            return Err(format!("文字已送出，還有 {} 張圖片未送（{}：{e}）。再按一次寄出只會補送圖片", total - n, f.display_name));
        }
        reply_files::mark_sent(pool, &f.id).await.map_err(db)?;
    }
    store::mark_sent(pool, item_id).await.map_err(|e| e.to_string())?;
    reply_files::clear_sent_text(pool, item_id).await.ok();
    Ok(())
}

/// 這題的回覆要標註誰：只有頻道、專案沒關掉、而且知道姓名時才有。
async fn addressee(pool: &SqlitePool, item_id: &str, conv: &ConvRef) -> Option<crate::teams_api::Addressee> {
    conv.channel_id.as_ref()?;
    let item = store::get_item(pool, item_id).await.ok()??;
    let name = item.sender_name.filter(|n| !n.trim().is_empty())?;
    if !config::load(pool, &item.project_id).await.teams_mention {
        return None;
    }
    // 地址存的是小寫；Entra object id（GUID）不分大小寫，其他格式的 id 分大小寫，不能拿來提及。
    let aad = item.sender.strip_prefix("teams:").filter(|a| uuid::Uuid::parse_str(a).is_ok()).map(str::to_string);
    Some(crate::teams_api::Addressee { aad, name })
}

/// Markdown 連結；檔名與網址裡會弄壞語法的字元先處理掉。
fn link(name: &str, url: &str) -> String {
    format!("- [{}]({})", crate::teams_api::md_escape(name), url.replace('(', "%28").replace(')', "%29").replace(' ', "%20"))
}

/// 上傳到 SharePoint 的檔名：加上題目與檔案的短 id，不會蓋到別人的檔案；重試時固定同名，不會多出一份。
fn upload_name(item_id: &str, f: &ReplyFile) -> String {
    let short = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let clean: String = f.display_name.chars().map(|c| if "\"*:<>?/\\|#%~&{}".contains(c) { '_' } else { c }).collect();
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, format!(".{}", e.trim())),
        _ => (clean.as_str(), String::new()),
    };
    format!("{}-{}-{}{ext}", stem.trim().trim_matches('.'), short(item_id, 8), short(&f.id, 4))
}

fn read_stored(f: &ReplyFile) -> Result<Vec<u8>, String> {
    std::fs::read(&f.path).map_err(|e| format!("讀不到附件「{}」：{e}", f.display_name))
}

/// 檢查並處理還沒送的附件：圖片轉成能直接顯示的大小，頻道檔案（與被縮小的圖片原檔）上傳並記下連結。
/// 回傳要逐張送的圖片。全部處理好才回 `Ok`，呼叫端在這之前什麼都不能送。
async fn prepare_files(pool: &SqlitePool, api: &dyn TeamsApi, conv: &ConvRef, item_id: &str, files: &[ReplyFile], text_sent: bool) -> Result<Vec<(ReplyFile, crate::inline_image::Inline)>, String> {
    let channel = conv.channel_id.as_deref();
    if channel.is_none() {
        if let Some(f) = files.iter().find(|f| f.sent_at.is_none() && !f.is_image()) {
            return Err(format!("Teams 私訊目前只能附圖片，請先移除「{}」再寄出", f.display_name));
        }
    }
    let mut images = Vec::new();
    let mut uploads = Vec::new();
    for f in files.iter().filter(|f| f.sent_at.is_none()) {
        if f.is_image() {
            let bytes = read_stored(f)?;
            let img = tokio::task::spawn_blocking(move || crate::inline_image::prepare(&bytes, crate::inline_image::MAX_CHARS)).await.map_err(|e| e.to_string())?.map_err(|e| format!("「{}」{e}", f.display_name))?;
            // 原檔連結只跟著文字一起送；文字已經送過就不再補傳。
            if img.transformed && !text_sent && channel.is_some() && conv.team_group_id.is_some() {
                uploads.push(f);
            }
            images.push((f.clone(), img));
        } else {
            uploads.push(f);
        }
    }
    for f in uploads.into_iter().filter(|f| f.web_url.is_none()) {
        let (Some(ch), Some(group)) = (channel, conv.team_group_id.as_deref()) else {
            return Err("這是舊題目，缺少團隊識別碼，無法上傳檔案到頻道；請移除檔案後再寄出".into());
        };
        let url = match api.upload_channel_file(group, ch, &upload_name(item_id, f), read_stored(f)?).await {
            Ok(u) => u,
            // 圖片本身仍會直接顯示，只是少了原尺寸的連結；不要為此擋住回覆。
            Err(e) if f.is_image() => {
                log::warn!("Teams 圖片原檔上傳失敗，只送縮小版：{e}");
                continue;
            }
            Err(e) => return Err(format!("「{}」{e}", f.display_name)),
        };
        reply_files::set_url(pool, &f.id, &url).await.map_err(|e| e.to_string())?;
    }
    Ok(images)
}

/// 送一張圖片；Teams 說訊息太大（413）就改用更小的版本再送一次。
async fn send_one_image(api: &dyn TeamsApi, conv: &ConvRef, f: &ReplyFile, img: crate::inline_image::Inline) -> Result<(), String> {
    match api.send_image(conv, &f.display_name, &img).await {
        Err(crate::teams_api::TeamsSendError::TooLarge) if img.data_url.len() > crate::inline_image::SMALL_CHARS => {
            let bytes = read_stored(f)?;
            let small = tokio::task::spawn_blocking(move || crate::inline_image::prepare(&bytes, crate::inline_image::SMALL_CHARS)).await.map_err(|e| e.to_string())??;
            api.send_image(conv, &f.display_name, &small).await.map_err(|e| e.to_string())
        }
        r => r.map_err(|e| e.to_string()),
    }
}

/// 處理途中把進度送回這題的原對話（頻道回在同一串）。與 `send_item_reply` 不同：不標已寄出、不影響題目狀態；
/// 文字先遮蔽祕密。`replace` 是先前送出的那則的 id：有就改那則的內容，沒有就送新的並回傳新訊息 id。
/// 找不到回覆位址回 `Err`。
pub async fn send_item_progress(pool: &SqlitePool, api: &dyn TeamsApi, item_id: &str, text: &str, replace: Option<&str>) -> Result<Option<String>, String> {
    let conv = teams_store::get_conv(pool, item_id).await.map_err(|e| e.to_string())?.ok_or("找不到這題的 Teams 對話位址")?;
    let mut text = crate::filter::redact(text);
    if let Some(who) = addressee(pool, item_id, &conv).await {
        text = format!("{}：{text}", who.bold()); // 同一串可能有好幾個人在等；只寫姓名、不 @，免得多一次通知
    }
    match replace {
        Some(id) => api.update_message(&conv, id, &text).await.map(|_| Some(id.to_string())).map_err(|e| e.to_string()),
        None => api.send_reply_tracked(&conv, &text).await.map_err(|e| e.to_string()),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub app_id: String,
    pub tenant_id: String,
    /// 空字串＝不變（畫面不回填已存的 secret）。
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub public_url: String,
}

/// 存憑證：App ID／租戶 ID／公開網址進全域設定，client secret 進祕密庫（鍵 `teams_bot_secret`）。
pub async fn set_credentials(pool: &SqlitePool, secrets: &dyn Secrets, c: &Credentials) -> Result<(), String> {
    let (app_id, tenant_id, public_url) = (c.app_id.trim(), c.tenant_id.trim(), c.public_url.trim().trim_end_matches('/'));
    if app_id.is_empty() || tenant_id.is_empty() {
        return Err("請填入 Bot 的 App ID 與租戶 ID".into());
    }
    if !public_url.is_empty() && !public_url.starts_with("https://") {
        return Err("公開網址必須是 https:// 開頭（Teams 只送到 HTTPS）".into());
    }
    let secret = c.secret.trim();
    if !secret.is_empty() {
        secrets.set(TEAMS_SECRET_ID, secret)?;
    }
    let mut g = config::load_global(pool).await;
    g.teams_app_id = app_id.to_string();
    g.teams_tenant_id = tenant_id.to_string();
    g.teams_public_url = public_url.to_string();
    config::save_global(pool, &g).await.map_err(|e| e.to_string())
}

/// 清除憑證：刪 client secret、清掉 App ID 與租戶 ID（公開網址、租戶允許清單與 issuer 保留）。
pub async fn clear_credentials(pool: &SqlitePool, secrets: &dyn Secrets) -> Result<(), String> {
    secrets.delete(TEAMS_SECRET_ID)?;
    let mut g = config::load_global(pool).await;
    g.teams_app_id.clear();
    g.teams_tenant_id.clear();
    config::save_global(pool, &g).await.map_err(|e| e.to_string())
}

/// 「測試憑證」的結果（不含 token）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

/// 用 client credentials 取一次 token（不送訊息）。
pub async fn test_credentials(api: &dyn TeamsApi) -> TestResult {
    match api.test_credentials().await {
        Ok(()) => TestResult { ok: true, message: "憑證有效".into() },
        Err(e) => TestResult { ok: false, message: e.to_string() },
    }
}

/// 設定頁要的狀態。不含 client secret（只有 `has_secret`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsStatus {
    /// App ID、租戶 ID、client secret 都有。
    pub configured: bool,
    pub has_secret: bool,
    pub app_id: String,
    pub tenant_id: String,
    pub public_url: String,
    /// 要貼到 Bot「訊息端點」的完整網址（`<公開網址>/teams/messages`）；沒填公開網址時是空字串。
    pub endpoint_url: String,
    /// 本機監聽的埠（與 LINE 共用）。
    pub port: u16,
    /// webhook 正在聽，而且有專案接 Teams。
    pub listening: bool,
    #[serde(flatten)]
    pub stats: StatsView,
    /// 同一個 Bot 下多個專案的白名單都有同一個人、訊息被擋下的累計數（`ambiguous_project`）。舊 server 的回應沒有這欄。
    #[serde(default)]
    pub ambiguous_dropped: i64,
}

/// 管理畫面的單一 Bot 狀態。不含 client secret（只有 `has_secret`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub app_id: String,
    pub tenant_id: String,
    pub has_secret: bool,
    /// App ID、租戶 ID、client secret 都有。
    pub configured: bool,
    pub public_url: String,
    /// 公開網址是全域的，所有 Bot 的端點相同。
    pub endpoint_url: String,
    pub port: u16,
    /// 這個 Bot 此刻收得到訊息：監聽在跑、Bot 已啟用有 App ID，而且有專案接它。
    pub listening: bool,
    #[serde(flatten)]
    pub stats: StatsView,
    /// 步驟 3 上次填的安裝包名稱與說明（空字串＝沒存過）。舊 server 的回應沒有這兩欄。
    #[serde(default)]
    pub pkg_name: String,
    #[serde(default)]
    pub pkg_desc: String,
}

pub fn bot_status(b: &crate::teams_bots::TeamsBot, g: &GlobalConfig, has_secret: bool, listening: bool, stats: StatsView) -> BotStatus {
    let public_url = g.teams_public_url.trim().trim_end_matches('/').to_string();
    BotStatus {
        id: b.id.clone(),
        name: b.name.clone(),
        enabled: b.enabled,
        app_id: b.app_id.trim().to_string(),
        tenant_id: b.tenant_id.trim().to_string(),
        has_secret,
        configured: !b.app_id.trim().is_empty() && !b.tenant_id.trim().is_empty() && has_secret,
        endpoint_url: if public_url.is_empty() { String::new() } else { format!("{public_url}{WEBHOOK_PATH}") },
        public_url,
        port: g.line_port,
        listening,
        stats,
        pkg_name: b.pkg_name.clone(),
        pkg_desc: b.pkg_desc.clone(),
    }
}

pub fn status(g: &GlobalConfig, has_secret: bool, listening: bool, stats: StatsView) -> TeamsStatus {
    let public_url = g.teams_public_url.trim().trim_end_matches('/').to_string();
    TeamsStatus {
        configured: !g.teams_app_id.trim().is_empty() && !g.teams_tenant_id.trim().is_empty() && has_secret,
        has_secret,
        app_id: g.teams_app_id.trim().to_string(),
        tenant_id: g.teams_tenant_id.trim().to_string(),
        endpoint_url: if public_url.is_empty() { String::new() } else { format!("{public_url}{WEBHOOK_PATH}") },
        public_url,
        port: g.line_port,
        listening,
        stats,
        ambiguous_dropped: 0,
    }
}

/// 因為「同一個人在同一個 Bot 下多個專案的白名單」而被擋下的累計訊息數（`ambiguous_project`）。桌面本機與 server 共用同一個查詢。
pub async fn ambiguous_dropped(pool: &sqlx::SqlitePool) -> i64 {
    crate::store::dropped_counts(pool, "").await.unwrap_or_default().into_iter().find(|(k, _)| k == "ambiguous_project").map(|(_, n)| n).unwrap_or(0)
}

/// 監聽要不要為 Teams 開：有已啟用、設了 App ID 的 Bot，且有專案接 Teams 並選了這個 Bot（入站驗證只需要 App ID；回覆才需要 secret）。
pub fn wanted(bots: &[crate::teams_bots::TeamsBot], configs: &[&Config]) -> bool {
    bots.iter().any(|b| b.enabled && !b.app_id.trim().is_empty() && configs.iter().any(|c| (c.teams_enabled || c.teams_approval != config::TeamsApproval::Off) && crate::teams_bots::bot_of(c) == b.id))
}

/// 這個 Bot 現在收不收得到：監聽開著（`on`），而且有專案接它，或訊息平台要收 Teams（`platform`，見 `integration::wants_teams`）。
pub fn receives(bot: &crate::teams_bots::TeamsBot, configs: &[&Config], on: bool, platform: bool) -> bool {
    on && (wanted(std::slice::from_ref(bot), configs) || (platform && bot.enabled && !bot.app_id.trim().is_empty()))
}

/// 背景建立項目；有新題或未知寄件者清單有變動就通知畫面。
async fn ingest(st: Arc<TeamsState>, m: TeamsInbound, now: i64) {
    if let Some(hub) = &st.integration {
        let (msg, fetch) = platform_message(&st, &m);
        if hub.route(msg, fetch).await {
            return;
        }
    }
    let cands = (st.candidates)().await;
    let (mut m, files) = fetch_attachments(&st, &cands, m).await;
    m.thread = fetch_thread(&st, &cands, &m).await;
    match route_with_files(&st.pool, &cands, &m, &st.attach_root, now, files).await {
        Ok(Ingested::Queued(_)) | Ok(Ingested::Dropped("not_allowed")) => (st.on_change)(),
        Ok(other) => log::debug!("Teams 訊息未開題：{other:?}"),
        Err(e) => log::warn!("Teams 訊息建立項目失敗：{e}"),
    }
}

/// 這個寄件者在不在任何接這個 Bot 且已啟用 Teams 的專案白名單（不在的人不下載任何附件）。
async fn sender_allowed(pool: &SqlitePool, cands: &[Candidate], bot: &str, key: &str) -> Result<bool, sqlx::Error> {
    let bot = if bot.is_empty() { crate::teams_bots::DEFAULT_BOT } else { bot };
    for c in cands.iter().filter(|c| c.cfg.teams_enabled && crate::teams_bots::bot_of(&c.cfg) == bot) {
        if store::list_senders(pool, &c.id).await?.iter().any(|s| rules::normalize(&s.address) == key) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 讀討論串最多花多久；逾時就不帶，不拖住收題。
const THREAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// 專案選「整個討論串」時，讀這則之前的一般發言。不需要、讀不到都回空的（退回只帶問過 AI 的往來）。
async fn fetch_thread(st: &TeamsState, cands: &[Candidate], m: &TeamsInbound) -> Vec<crate::teams_source::ThreadMsg> {
    let Some(cm) = m.channel_msg.as_ref().filter(|c| c.reply_id.is_some()) else { return Vec::new() };
    let want: Vec<Candidate> = cands.iter().filter(|c| c.cfg.thread_context && c.cfg.teams_thread == config::TeamsThread::All).cloned().collect();
    if !sender_allowed(&st.pool, &want, &m.bot, &m.address()).await.unwrap_or(false) {
        return Vec::new();
    }
    let bot = if m.bot.is_empty() { crate::teams_bots::DEFAULT_BOT.to_string() } else { m.bot.clone() };
    let api = (st.api)(bot).await;
    match tokio::time::timeout(THREAD_TIMEOUT, api.thread_messages(cm)).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            log::warn!("Teams 討論串讀取失敗，只帶問過 AI 的往來：{e}");
            Vec::new()
        }
        Err(_) => {
            log::warn!("Teams 討論串讀取逾時，只帶問過 AI 的往來");
            Vec::new()
        }
    }
}

/// 交給訊息平台的樣子；附件等它決定接手才下載。
fn platform_message(st: &Arc<TeamsState>, m: &TeamsInbound) -> (crate::integration::conversations::Inbound, crate::integration::conversations::Fetch) {
    use crate::integration::{conversations as c, TEAMS};
    let msg = c::Inbound {
        channel: TEAMS,
        bot: if m.bot.is_empty() { crate::teams_bots::DEFAULT_BOT.to_string() } else { m.bot.clone() },
        place: if m.kind == crate::teams_source::TeamsKind::Personal { c::Place::Direct } else { c::Place::Thread },
        chat: m.conv.conversation_id.clone(),
        address: m.sender_aad.clone(),
        // activity id 只在對話內唯一。
        message_id: format!("{}:{}", m.conv.conversation_id, m.activity_id),
        text: m.text.clone(),
        mentioned: true,
        reply_to: None,
        reply_token: None,
        teams_conv: Some(crate::teams_api::CardRef { service_url: m.conv.service_url.clone(), conversation_id: m.conv.conversation_id.clone(), message_id: m.activity_id.clone() }),
    };
    let (st, m) = (st.clone(), m.clone());
    (msg, Arc::new(move || {
        let (st, m) = (st.clone(), m.clone());
        Box::pin(async move { download_all(&st, &m).await })
    }))
}

/// 白名單內的寄件者：下載訊息附的圖片與檔案，並把結果寫進題目文字（成功幾個、失敗幾個）。
/// 沒有附件、或寄件者不在白名單時原樣回傳，什麼都不下載。
async fn fetch_attachments(st: &TeamsState, cands: &[Candidate], mut m: TeamsInbound) -> (TeamsInbound, Vec<crate::attach::Raw>) {
    if m.attachments.is_empty() && m.channel_msg.is_none() {
        return (m, Vec::new());
    }
    if !sender_allowed(&st.pool, cands, &m.bot, &m.address()).await.unwrap_or(false) {
        if m.text.is_empty() {
            m.text = "（傳來圖片／檔案）".into(); // 只有附件也要走一般流程，才會被記成未知寄件者
        }
        return (m, Vec::new());
    }
    let (files, failed) = download_all(st, &m).await;
    if files.is_empty() && failed == 0 {
        return (m, files); // 只有訊號、實際沒有可下載的檔案：不加說明
    }
    let note = match (files.len(), failed) {
        (n, 0) => format!("（附 {n} 個圖片／檔案，請看附件）"),
        (0, f) => format!("（有 {f} 個圖片／檔案，但下載失敗，沒有附件）"),
        (n, f) => format!("（附 {n} 個圖片／檔案，另有 {f} 個下載失敗）"),
    };
    m.text = if m.text.is_empty() { note } else { format!("{}\n\n{note}", m.text) };
    (m, files)
}

/// 下載訊息附的所有圖片與檔案；回傳（檔案, 失敗幾個）。
async fn download_all(st: &TeamsState, m: &TeamsInbound) -> (Vec<crate::attach::Raw>, usize) {
    let mut files = Vec::new();
    let mut failed = 0usize;
    if m.attachments.is_empty() && m.channel_msg.is_none() {
        return (files, failed);
    }
    let bot = if m.bot.is_empty() { crate::teams_bots::DEFAULT_BOT.to_string() } else { m.bot.clone() };
    let api = (st.api)(bot).await;
    for (i, a) in m.attachments.iter().enumerate() {
        match api.download(a, &m.conv.service_url).await {
            Ok(bytes) => {
                let name = if a.name.is_empty() { format!("teams-{}-{}", m.activity_id, i + 1) } else { a.name.clone() };
                files.push(crate::attach::Raw { name, bytes });
            }
            Err(e) => {
                log::warn!("Teams 附件下載失敗：{e}");
                failed += 1;
            }
        }
    }
    if let Some(cm) = m.channel_msg.clone() {
        log::info!("Teams 頻道貼文 {}：activity 附件類型 {:?}、檔案訊號 {}，向 Graph 查檔案", m.activity_id, cm.seen_types, cm.hinted);
        match api.channel_files(&cm).await {
            Ok(cf) => {
                log::info!("Teams 頻道貼文 {}：Graph 找到 {} 個檔案、{} 個失敗", m.activity_id, cf.files.len(), cf.failed);
                for (i, (name, bytes)) in cf.files.into_iter().enumerate() {
                    let name = if name.is_empty() { format!("teams-{}-file{}", m.activity_id, i + 1) } else { name };
                    files.push(crate::attach::Raw { name, bytes });
                }
                failed += cf.failed;
            }
            Err(e) => {
                log::warn!("Teams 頻道檔案讀取失敗：{e}");
                if cm.hinted {
                    failed += 1; // activity 明明有檔案訊號才算「下載失敗」；沒訊號只是順便問一次
                }
            }
        }
    }
    (files, failed)
}

/// 決定 Teams 訊息屬於哪個專案再入列：`teams:<aad>` 在哪個（已啟用 Teams 的）專案白名單就進哪個。
/// 不在任何白名單：記到「未知寄件者」（只有有啟用專案時才記），不開題也不回覆（不洩漏 Bot 在聽）。
/// 同時在多個專案：不開題，記 `ambiguous_project`（與 LINE 相同）。私訊與頻道 @Bot 一律視為提問。
pub async fn route(pool: &SqlitePool, cands: &[Candidate], m: &TeamsInbound, attach_root: &Path, now: i64) -> Result<Ingested, sqlx::Error> {
    route_with_files(pool, cands, m, attach_root, now, Vec::new()).await
}

pub async fn route_with_files(pool: &SqlitePool, cands: &[Candidate], m: &TeamsInbound, attach_root: &Path, now: i64, files: Vec<crate::attach::Raw>) -> Result<Ingested, sqlx::Error> {
    let text = m.text.trim();
    let bot = if m.bot.is_empty() { crate::teams_bots::DEFAULT_BOT } else { m.bot.as_str() };
    // 只看接這個 Bot 的專案：同一個人在兩個專案、兩個 Bot 時各進各的，不算歧義。
    let enabled: Vec<&Candidate> = cands.iter().filter(|c| c.cfg.teams_enabled && crate::teams_bots::bot_of(&c.cfg) == bot).collect();
    if enabled.is_empty() || text.is_empty() {
        return Ok(Ingested::Dropped("not_for_us"));
    }
    let key = m.address();
    let mut allowed: Vec<(&Candidate, Level)> = Vec::new();
    for c in &enabled {
        if let Some(s) = store::list_senders(pool, &c.id).await?.iter().find(|s| rules::normalize(&s.address) == key) {
            allowed.push((c, s.level));
        }
    }
    match allowed.as_slice() {
        [] => {
            let pid = if enabled.len() == 1 { enabled[0].id.as_str() } else { "" };
            store::bump_dropped(pool, pid, "not_allowed").await?;
            teams_store::note_unknown(pool, bot, &key, &m.sender_name, text, now).await?;
            // 先留著：之後這個人被加進白名單時，把這些訊息補開成項目（暫存失敗不影響原流程）。
            let h = crate::held::Held {
                source: "teams".into(), address: key.clone(), channel: bot.to_string(),
                message_id: format!("teams:{}:{}", m.conv.conversation_id, m.activity_id),
                name: m.sender_name.clone(), text: text.to_string(), chat: String::new(), user_id: String::new(),
                mentioned: false, conv: Some(m.conv.clone()), received_at: now,
            };
            if let Err(e) = crate::held::hold(pool, &h).await {
                log::warn!("intake: 暫存白名單外的 Teams 訊息失敗：{e}");
            }
            Ok(Ingested::Dropped("not_allowed"))
        }
        [(c, level)] => {
            // activity id 只在對話內唯一（頻道裡是毫秒時間戳），項目層的去重鍵要帶上對話。
            let mid = format!("teams:{}:{}", m.conv.conversation_id, m.activity_id);
            // 入列後可能立刻被領走，快照要先存好。
            if !m.thread.is_empty() {
                teams_store::put_thread(pool, &mid, &m.thread).await?;
            }
            let r = queue::enqueue(pool, &c.cfg, &c.id, *level, "teams", &key, &subject_of(text), text, &mid, attach_root, files).await?;
            if let Ingested::Queued(id) = &r {
                teams_store::put_conv(pool, id, &m.conv).await?;
                store::set_sender_name(pool, id, &m.sender_name, &key).await?;
            }
            Ok(r)
        }
        _ => {
            store::bump_dropped(pool, "", "ambiguous_project").await?;
            Ok(Ingested::Dropped("ambiguous_project"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::rules::Sender;
    use crate::teams_source::{ConvRef, TeamsKind};
    use sqlx::sqlite::SqlitePoolOptions;

    const AAD: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
    const NOW: i64 = 1_800_000_000;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        p
    }
    fn cand(id: &str, enabled: bool) -> Candidate {
        Candidate { id: id.into(), name: id.into(), cfg: Config { teams_enabled: enabled, ..Config::default() } }
    }
    async fn allow(p: &SqlitePool, project: &str, level: Level) {
        store::upsert_sender(p, project, &Sender { address: format!("teams:{}", AAD.to_uppercase()), level, skip_auth: false }).await.unwrap();
    }
    fn msg(activity: &str, kind: TeamsKind) -> TeamsInbound {
        let channel = kind == TeamsKind::Channel;
        TeamsInbound {
            activity_id: activity.into(),
            kind,
            sender_aad: AAD.into(),
            sender_name: "王小明".into(),
            text: "印表機卡紙\n第二行細節".into(),
            tenant: "tid-1".into(),
            conv: ConvRef {
                service_url: "https://smba.trafficmanager.net/amer/".into(),
                conversation_id: if channel { "19:c@thread.tacv2;messageid=1".into() } else { "a:1xyz".into() },
                channel_id: channel.then(|| "19:c@thread.tacv2".into()),
                reply_chain_id: channel.then(|| "1".into()),
                activity_id: activity.into(),
                tenant: "tid-1".into(),
                team_group_id: None,
            },
            attachments: vec![],
            bot: String::new(),
            channel_msg: None,
            thread: vec![],
        }
    }
    async fn go(p: &SqlitePool, cands: &[Candidate], m: &TeamsInbound) -> Ingested {
        let tmp = tempfile::tempdir().unwrap();
        route(p, cands, m, tmp.path(), NOW).await.unwrap()
    }

    #[tokio::test]
    async fn an_allowlisted_internal_user_opens_an_item_that_dispatches_and_keeps_the_reply_address() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        let m = msg("a1", TeamsKind::Channel);
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &m).await else { panic!("應開題") };
        let it = store::get_item(&p, &id).await.unwrap().unwrap();
        assert_eq!((it.source.as_str(), it.sender.as_str(), it.sender_level.as_str()), ("teams", format!("teams:{AAD}").as_str(), "internal"));
        assert_eq!((it.subject.as_str(), it.body.as_str(), it.project_id.as_str()), ("印表機卡紙", "印表機卡紙\n第二行細節", "p1"));
        assert_eq!(it.sender_name.as_deref(), Some("王小明"));
        assert_eq!(it.status, store::QUEUED, "內部預設自動派送");
        assert_eq!(teams_store::get_conv(&p, &id).await.unwrap(), Some(m.conv.clone()), "回覆要用的位址整份存起來");
    }

    #[tokio::test]
    async fn an_allowlisted_external_user_opens_an_item_that_waits_for_approval() {
        let p = pool().await;
        allow(&p, "p1", Level::External).await;
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await else { panic!() };
        let it = store::get_item(&p, &id).await.unwrap().unwrap();
        assert_eq!((it.sender_level.as_str(), it.status.as_str()), ("external", store::PENDING));
    }

    #[tokio::test]
    async fn a_personal_chat_is_a_question_too() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        let m = msg("d1", TeamsKind::Personal);
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &m).await else { panic!("私訊一律是提問") };
        assert_eq!(teams_store::get_conv(&p, &id).await.unwrap().unwrap().reply_chain_id, None);
    }

    #[tokio::test]
    async fn a_stranger_opens_nothing_but_is_listed_as_unknown_and_counted() {
        let p = pool().await;
        assert_eq!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("not_allowed"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty());
        let u = teams_store::list_unknown(&p).await.unwrap();
        assert_eq!(u.len(), 1);
        assert_eq!((u[0].address.as_str(), u[0].name.as_str(), u[0].last_at), (format!("teams:{AAD}").as_str(), "王小明", NOW));
        assert_eq!(store::dropped_counts(&p, "p1").await.unwrap(), vec![("not_allowed".to_string(), 1)]);
    }

    #[tokio::test]
    async fn a_stranger_message_is_held_with_its_reply_address_and_an_allowed_one_is_not() {
        let p = pool().await;
        let m = msg("a1", TeamsKind::Channel);
        assert_eq!(go(&p, &[cand("p1", true)], &m).await, Ingested::Dropped("not_allowed"));
        let key = format!("teams:{}", AAD.to_lowercase());
        let held = crate::held::take(&p, &key).await.unwrap();
        assert_eq!(held.len(), 1, "陌生人的訊息被暫存");
        assert_eq!((held[0].1.text.as_str(), held[0].1.name.as_str(), held[0].1.conv.clone()), (m.text.trim(), "王小明", Some(m.conv.clone())));
        allow(&p, "p1", Level::Internal).await;
        go(&p, &[cand("p1", true)], &msg("a2", TeamsKind::Channel)).await;
        assert_eq!(crate::held::count_for(&p, &key).await.unwrap(), 1, "白名單內的訊息不暫存");
    }

    #[tokio::test]
    async fn projects_without_teams_are_ignored_and_strangers_are_not_recorded_then() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert_eq!(go(&p, &[cand("p1", false)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("not_for_us"));
        assert_eq!(go(&p, &[], &msg("a2", TeamsKind::Channel)).await, Ingested::Dropped("not_for_us"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty());
        assert!(teams_store::list_unknown(&p).await.unwrap().is_empty(), "沒有專案接 Teams 時不記未知寄件者");
    }

    #[tokio::test]
    async fn a_user_goes_only_to_the_teams_project_whose_allowlist_has_them() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::Internal).await;
        // p2 沒啟用 Teams：只剩 p1 是候選
        let Ingested::Queued(id) = go(&p, &[cand("p1", true), cand("p2", false), cand("p3", true)], &msg("a1", TeamsKind::Channel)).await else { panic!() };
        assert_eq!(store::get_item(&p, &id).await.unwrap().unwrap().project_id, "p1");
    }

    #[tokio::test]
    async fn being_on_two_teams_projects_allowlists_is_ambiguous_and_opens_nothing() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::External).await;
        assert_eq!(go(&p, &[cand("p1", true), cand("p2", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("ambiguous_project"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty() && store::list_items(&p, "p2", None).await.unwrap().is_empty());
        assert_eq!(store::dropped_counts(&p, "").await.unwrap(), vec![("ambiguous_project".to_string(), 1)]);
        assert!(teams_store::list_unknown(&p).await.unwrap().is_empty(), "在白名單裡就不是未知");
    }

    #[tokio::test]
    async fn the_ambiguous_drop_count_comes_from_the_dropped_counter() {
        let p = pool().await;
        assert_eq!(ambiguous_dropped(&p).await, 0);
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::External).await;
        for id in ["a1", "a2"] {
            go(&p, &[cand("p1", true), cand("p2", true)], &msg(id, TeamsKind::Channel)).await;
        }
        store::bump_dropped(&p, "", "aaa_other").await.unwrap();
        assert_eq!(ambiguous_dropped(&p).await, 2, "只算 ambiguous_project，不含其他原因");
    }

    #[tokio::test]
    async fn the_same_activity_routed_twice_opens_one_item() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Queued(_)));
        assert_eq!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Duplicate);
        assert_eq!(store::list_items(&p, "p1", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_same_activity_id_in_another_conversation_is_a_different_message() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("1700000000000", TeamsKind::Channel)).await, Ingested::Queued(_)));
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("1700000000000", TeamsKind::Personal)).await, Ingested::Queued(_)), "activity id 只在對話內唯一");
    }

    fn cand_on(id: &str, bot: &str) -> Candidate {
        Candidate { id: id.into(), name: id.into(), cfg: Config { teams_enabled: true, teams_bot: bot.into(), ..Config::default() } }
    }
    fn msg_on(activity: &str, bot: &str) -> TeamsInbound {
        TeamsInbound { bot: bot.into(), ..msg(activity, TeamsKind::Channel) }
    }

    #[tokio::test]
    async fn the_same_person_in_two_projects_on_two_bots_goes_to_each_projects_own_bot() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::Internal).await;
        let cands = [cand_on("p1", ""), cand_on("p2", "b2")];
        let Ingested::Queued(a) = go(&p, &cands, &msg_on("a1", "default")).await else { panic!("default 的訊息應開在 p1") };
        let Ingested::Queued(b) = go(&p, &cands, &msg_on("a2", "b2")).await else { panic!("b2 的訊息應開在 p2") };
        assert_eq!(store::get_item(&p, &a).await.unwrap().unwrap().project_id, "p1");
        assert_eq!(store::get_item(&p, &b).await.unwrap().unwrap().project_id, "p2");
        assert!(store::dropped_counts(&p, "").await.unwrap().is_empty(), "不是 ambiguous_project");
        let c = go(&p, &cands, &msg_on("a3", "")).await;
        assert!(matches!(c, Ingested::Queued(_)), "空 bot 視為 default：{c:?}");
    }

    #[tokio::test]
    async fn two_projects_on_the_same_bot_with_the_same_person_are_still_ambiguous() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::Internal).await;
        let cands = [cand_on("p1", "b2"), cand_on("p2", "b2")];
        assert_eq!(go(&p, &cands, &msg_on("a1", "b2")).await, Ingested::Dropped("ambiguous_project"));
    }

    #[tokio::test]
    async fn a_bot_with_no_project_drops_as_not_for_us_and_notes_nothing() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert_eq!(go(&p, &[cand_on("p1", "")], &msg_on("a1", "b9")).await, Ingested::Dropped("not_for_us"));
        assert!(teams_store::list_unknown(&p).await.unwrap().is_empty());
        assert!(crate::held::counts_by_bot(&p).await.unwrap().is_empty(), "也不暫存");
        assert!(store::dropped_counts(&p, "p1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_stranger_is_noted_and_held_under_the_bot_that_received_them() {
        let p = pool().await;
        let cands = [cand_on("p1", ""), cand_on("p2", "b2")];
        go(&p, &cands, &msg_on("a1", "b2")).await;
        let u = teams_store::list_unknown(&p).await.unwrap();
        assert_eq!(u.iter().map(|x| x.bot.as_str()).collect::<Vec<_>>(), vec!["b2"]);
        let key = format!("teams:{}", AAD.to_lowercase());
        assert_eq!(crate::held::counts_by_bot(&p).await.unwrap(), vec![("b2".to_string(), key, 1)]);
    }
}

#[cfg(test)]
mod webhook_tests {
    use super::*;
    use crate::config::{Config, GlobalConfig};
    use crate::rules::Sender;
    use crate::teams_auth::testkit::{jwk, sign, KEY_A, KEY_B};
    use crate::teams_auth::{StaticKeys, DEFAULT_ISSUER};
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    const APP: &str = "app-1";
    const SVC: &str = "https://smba.trafficmanager.net/amer/";
    const AAD: &str = "aad-1";
    const NOW: i64 = 1_800_000_000;

    struct Fx {
        r: Router,
        pool: SqlitePool,
        stats: Arc<TeamsStats>,
        changes: Arc<AtomicUsize>,
        /// 背景開題要等這個放行（用來證明 200 不等開題）。
        gate: Arc<tokio::sync::Semaphore>,
    }

    async fn fx(app_id: &str) -> Fx {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        config::save_global(&pool, &GlobalConfig { teams_app_id: app_id.into(), teams_tenant_id: "tid-1".into(), ..GlobalConfig::default() }).await.unwrap();
        store::upsert_sender(&pool, "p1", &Sender { address: format!("teams:{AAD}"), level: Level::Internal, skip_auth: false }).await.unwrap();
        let changes = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let stats = Arc::new(TeamsStats::default());
        let (c, g) = (changes.clone(), gate.clone());
        let st = Arc::new(TeamsState {
            pool: pool.clone(),
            attach_root: std::env::temp_dir().join("aiterm-teams-test"),
            keys: Arc::new(StaticKeys(vec![jwk(KEY_A, "k")])),
            stats: stats.clone(),
            clock: Arc::new(|| NOW),
            approvals: None, integration: Some(crate::integration::testing::hub_on(pool.clone()).0),
            candidates: Box::new(move || {
                let g = g.clone();
                Box::pin(async move {
                    g.acquire().await.unwrap().forget();
                    vec![Candidate { id: "p1".into(), name: "甲".into(), cfg: Config { teams_enabled: true, ..Config::default() } }]
                })
            }),
            on_change: Box::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            }),
            api: Box::new(|_bot| Box::pin(async { Arc::new(NoCredentialsApi) as Arc<dyn TeamsApi> })),
        });
        Fx { r: router(st), pool, stats, changes, gate }
    }

    fn bearer(key: &str) -> String {
        let t = sign(key, &json!({"alg":"RS256","kid":"k"}), &json!({"iss": DEFAULT_ISSUER, "aud": APP, "exp": NOW + 600, "nbf": NOW - 5, "serviceurl": SVC}));
        format!("Bearer {t}")
    }
    fn activity(id: &str, from: &str, tenant: &str) -> String {
        json!({
            "type": "message", "id": id, "serviceUrl": SVC, "channelId": "msteams",
            "from": { "id": "29:x", "name": "王小明", "aadObjectId": from },
            "conversation": { "conversationType": "personal", "id": "a:1xyz", "tenantId": tenant },
            "recipient": { "id": format!("28:{APP}"), "name": "Bot" },
            "text": "VPN 連不上",
            "channelData": { "tenant": { "id": tenant } }
        })
        .to_string()
    }
    async fn post(r: &Router, auth: Option<&str>, body: &str) -> StatusCode {
        let mut req = Request::post(WEBHOOK_PATH).header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        r.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap().status()
    }
    async fn wait_items(p: &SqlitePool, n: usize) -> Vec<store::IntakeItem> {
        for _ in 0..200 {
            let v = store::list_items(p, "p1", None).await.unwrap();
            if v.len() >= n {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        store::list_items(p, "p1", None).await.unwrap()
    }

    #[tokio::test]
    async fn a_verified_message_gets_200_before_the_item_is_created_then_the_item_appears() {
        let f = fx(APP).await;
        let status = tokio::time::timeout(std::time::Duration::from_secs(3), post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1"))).await.expect("開題被卡住時仍要立即回應");
        assert_eq!(status, StatusCode::OK);
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty(), "開題在背景，還沒放行");
        f.gate.add_permits(10);
        let items = wait_items(&f.pool, 1).await;
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].source.as_str(), items[0].body.as_str()), ("teams", "VPN 連不上"));
        // 題目先寫進資料庫、之後才通知畫面：看到題目時通知可能還沒發。
        for _ in 0..200 {
            if f.changes.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(f.changes.load(Ordering::SeqCst), 1);
        assert_eq!(f.stats.snapshot().last_inbound_at, Some(NOW));
        assert_eq!(f.stats.snapshot().reject_count, 0);
    }

    #[tokio::test]
    async fn a_redelivery_gets_200_and_opens_nothing_new() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1")).await, StatusCode::OK);
        assert_eq!(wait_items(&f.pool, 1).await.len(), 1);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1")).await, StatusCode::OK);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(store::list_items(&f.pool, "p1", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_forged_or_unsigned_request_is_401_counted_with_its_reason_and_opens_nothing() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_B)), &activity("m1", AAD, "tid-1")).await, StatusCode::UNAUTHORIZED);
        assert_eq!(post(&f.r, None, &activity("m2", AAD, "tid-1")).await, StatusCode::UNAUTHORIZED);
        let s = f.stats.snapshot();
        assert_eq!((s.reject_count, s.last_reject_at, s.last_inbound_at), (2, Some(NOW), None));
        let reason = s.last_reject_reason.unwrap();
        assert!(reason.contains("Authorization") || reason.contains("缺"), "原因要說得出來：{reason}");
        assert!(!reason.contains("Bearer ") && !reason.contains("eyJ"), "原因不可含 token");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn another_tenant_is_refused_and_opens_nothing() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "evil-tenant")).await, StatusCode::FORBIDDEN);
        assert!(f.stats.snapshot().last_reject_reason.unwrap().contains("evil-tenant"));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn without_an_app_id_the_endpoint_is_unavailable_and_bad_bodies_are_400() {
        let f = fx("").await;
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", AAD, "tid-1")).await, StatusCode::SERVICE_UNAVAILABLE);
        let f = fx(APP).await;
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), "not json").await, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_platform_conversation_opens_no_item_and_its_buttons_are_answered_in_place() {
        use crate::integration::{questions::QuestionReq, store as is};
        let f = fx(APP).await;
        f.gate.add_permits(10);
        let cfg = is::SystemConfig { ask: true, converse: true, channels: vec!["teams".into()], targets: vec!["person:*".into()], command: "/deploy".into(), ..Default::default() };
        let (sys, _) = is::add_system(&f.pool, "s", cfg, 1).await.unwrap();
        let p = is::save_person(&f.pool, None, "甲", "e1", "", 1).await.unwrap();
        is::bind(&f.pool, &p.id, "teams", "default", AAD, "admin", 1).await.unwrap();
        let with = |id: &str, t: &str| activity(id, AAD, "tid-1").replace("VPN 連不上", t);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &with("m1", "/deploy 訂單")).await, StatusCode::OK);
        for _ in 0..200 {
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM integration_conversations").fetch_one(&f.pool).await.unwrap();
            if n == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let kinds: Vec<String> = sqlx::query_scalar("SELECT type FROM integration_events").fetch_all(&f.pool).await.unwrap();
        assert_eq!(kinds, ["conversation.started"]);
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());

        let (hub, _) = crate::integration::testing::hub_on(f.pool.clone());
        let q: QuestionReq = serde_json::from_value(json!({"to": "person:e1", "answerers": ["person:e1"], "text": "好嗎", "options": [{"id": "ok", "label": "好"}], "expires_in": 3600, "idempotency_key": "1"})).unwrap();
        hub.ask(&sys, q).await.unwrap();
        let code: String = sqlx::query_scalar("SELECT code FROM integration_questions").fetch_one(&f.pool).await.unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&activity("m2", AAD, "tid-1")).unwrap();
        v["type"] = json!("invoke");
        v["name"] = json!("adaptiveCard/action");
        v["value"] = json!({"action": {"type": "Action.Execute", "verb": "integration", "data": {"itg": code, "opt": 0}}});
        let req = Request::post(WEBHOOK_PATH).header("content-type", "application/json").header("authorization", bearer(KEY_A)).body(Body::from(v.to_string())).unwrap();
        let res = f.r.clone().oneshot(req).await.unwrap();
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("adaptive"), "回新的卡片");
        let s: String = sqlx::query_scalar("SELECT status FROM integration_questions").fetch_one(&f.pool).await.unwrap();
        assert_eq!(s, "answered");
    }

    #[tokio::test]
    async fn a_card_button_gets_an_answer_in_the_response_and_opens_nothing() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        let mut v: serde_json::Value = serde_json::from_str(&activity("m1", AAD, "tid-1")).unwrap();
        v["type"] = serde_json::json!("invoke");
        v["name"] = serde_json::json!("adaptiveCard/action");
        v["value"] = serde_json::json!({"action": {"type": "Action.Execute", "verb": "approve", "data": {"req": "x", "v": 1}}});
        let mut req = Request::post(WEBHOOK_PATH).header("content-type", "application/json").header("authorization", bearer(KEY_A));
        req = req.header("x-test", "1");
        let res = f.r.clone().oneshot(req.body(Body::from(v.to_string())).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        let got: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(got, crate::approvals::message_response("AITerm 目前沒有處理核准卡片。"));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_stranger_gets_200_is_listed_as_unknown_and_nothing_is_sent_back() {
        let f = fx(APP).await;
        f.gate.add_permits(10);
        assert_eq!(post(&f.r, Some(&bearer(KEY_A)), &activity("m1", "stranger", "tid-1")).await, StatusCode::OK);
        for _ in 0..200 {
            if !teams_store::list_unknown(&f.pool).await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(teams_store::list_unknown(&f.pool).await.unwrap()[0].address, "teams:stranger");
        assert!(store::list_items(&f.pool, "p1", None).await.unwrap().is_empty());
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;
    use crate::store::{insert_item, NewItem, DRAFT};
    use crate::teams_api::TeamsSendError;
    use crate::teams_source::ConvRef;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::collections::HashMap;

    /// 記下送了什麼；回傳預先設定的結果。
    struct FakeApi {
        result: Result<(), TeamsSendError>,
        sent: parking_lot::Mutex<Vec<(ConvRef, String)>>,
    }
    impl FakeApi {
        fn new(result: Result<(), TeamsSendError>) -> Self {
            Self { result, sent: Default::default() }
        }
    }
    #[async_trait::async_trait]
    impl TeamsApi for FakeApi {
        async fn send_reply(&self, conv: &ConvRef, text: &str) -> Result<(), TeamsSendError> {
            self.sent.lock().push((conv.clone(), text.to_string()));
            self.result.clone()
        }
        async fn test_credentials(&self) -> Result<(), TeamsSendError> {
            self.result.clone()
        }
    }

    #[derive(Default)]
    struct MemSecrets(parking_lot::Mutex<HashMap<String, String>>);
    impl Secrets for MemSecrets {
        fn get(&self, id: &str) -> Option<String> {
            self.0.lock().get(id).cloned()
        }
        fn set(&self, id: &str, value: &str) -> Result<(), String> {
            self.0.lock().insert(id.into(), value.into());
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.0.lock().remove(id);
            Ok(())
        }
    }

    fn conv() -> ConvRef {
        ConvRef { service_url: "https://smba.trafficmanager.net/amer/".into(), conversation_id: "a:1xyz".into(), channel_id: None, reply_chain_id: None, activity_id: "m1".into(), tenant: "tid-1".into(), team_group_id: None }
    }
    async fn pool_with_draft(with_conv: bool) -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        insert_item(&p, NewItem { project_id: "p1", id: Some("i1"), source: "teams", sender: "teams:aad-1", level: Level::Internal, subject: "s", body: "b", message_id: "teams:a:1xyz:m1", status: DRAFT }).await.unwrap().unwrap();
        if with_conv {
            teams_store::put_conv(&p, "i1", &conv()).await.unwrap();
        }
        p
    }

    #[tokio::test]
    async fn a_reply_goes_to_the_saved_conversation_as_is_and_completes_the_item() {
        let p = pool_with_draft(true).await;
        let api = FakeApi::new(Ok(()));
        send_item_reply(&p, &api, "i1", "請重開 **VPN**\n\n然後再試一次").await.unwrap();
        let sent = api.sent.lock().clone();
        assert_eq!(sent, vec![(conv(), "請重開 **VPN**\n\n然後再試一次".to_string())], "原樣以 Markdown 送出，不附加任何東西（包括用量）");
        assert_eq!(store::get_item(&p, "i1").await.unwrap().unwrap().status, store::DONE);
    }

    #[tokio::test]
    async fn secrets_in_the_reply_are_redacted_before_sending() {
        let p = pool_with_draft(true).await;
        let api = FakeApi::new(Ok(()));
        send_item_reply(&p, &api, "i1", "金鑰是 sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789").await.unwrap();
        assert!(!api.sent.lock()[0].1.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
    }

    #[tokio::test]
    async fn a_blocked_or_too_large_reply_keeps_the_draft_and_says_why_without_retrying() {
        for (err, needle) in [(TeamsSendError::Blocked("ConversationBlockedByUser".into()), "封鎖"), (TeamsSendError::TooLarge, "太大"), (TeamsSendError::Auth("invalid_client".into()), "驗證失敗")] {
            let p = pool_with_draft(true).await;
            let api = FakeApi::new(Err(err));
            let e = send_item_reply(&p, &api, "i1", "答案").await.unwrap_err();
            assert!(e.contains(needle), "{e}");
            assert_eq!(api.sent.lock().len(), 1, "只送一次");
            assert_eq!(store::get_item(&p, "i1").await.unwrap().unwrap().status, store::DRAFT, "可再按寄出重試");
        }
    }

    #[tokio::test]
    async fn without_a_saved_conversation_or_credentials_nothing_is_sent() {
        let p = pool_with_draft(false).await;
        let api = FakeApi::new(Ok(()));
        let e = send_item_reply(&p, &api, "i1", "答案").await.unwrap_err();
        assert!(e.contains("對話位址"), "{e}");
        assert!(api.sent.lock().is_empty());
        assert_eq!(store::get_item(&p, "i1").await.unwrap().unwrap().status, store::DRAFT);

        let p = pool_with_draft(true).await;
        let none = api_for(&GlobalConfig { teams_app_id: "app".into(), teams_tenant_id: "tid".into(), ..GlobalConfig::default() }, None, "http://127.0.0.1:1");
        let e = send_item_reply(&p, none.as_ref(), "i1", "答案").await.unwrap_err();
        assert!(e.contains("尚未設定"), "{e}");
        assert_eq!(store::get_item(&p, "i1").await.unwrap().unwrap().status, store::DRAFT);
    }

    #[tokio::test]
    async fn credentials_go_to_the_global_config_and_the_secret_store_and_can_be_cleared() {
        let p = pool_with_draft(false).await;
        let s = MemSecrets::default();
        let c = Credentials { app_id: " app-1 ".into(), tenant_id: "tid-1".into(), secret: " sec ".into(), public_url: "https://bot.example.com/".into() };
        set_credentials(&p, &s, &c).await.unwrap();
        let g = config::load_global(&p).await;
        assert_eq!((g.teams_app_id.as_str(), g.teams_tenant_id.as_str(), g.teams_public_url.as_str()), ("app-1", "tid-1", "https://bot.example.com"));
        assert_eq!(s.get(TEAMS_SECRET_ID).as_deref(), Some("sec"));
        assert!(!serde_json::to_string(&g).unwrap().contains("sec\""), "secret 不進設定 JSON");
        // 空 secret＝不變
        set_credentials(&p, &s, &Credentials { secret: String::new(), app_id: "app-2".into(), ..c.clone() }).await.unwrap();
        assert_eq!((s.get(TEAMS_SECRET_ID).as_deref(), config::load_global(&p).await.teams_app_id.as_str()), (Some("sec"), "app-2"));
        // 缺必要欄位、公開網址不是 https 都拒絕
        assert!(set_credentials(&p, &s, &Credentials { app_id: " ".into(), ..c.clone() }).await.is_err());
        assert!(set_credentials(&p, &s, &Credentials { tenant_id: "".into(), ..c.clone() }).await.is_err());
        assert!(set_credentials(&p, &s, &Credentials { public_url: "http://bot.example.com".into(), ..c.clone() }).await.is_err());
        clear_credentials(&p, &s).await.unwrap();
        let g = config::load_global(&p).await;
        assert_eq!((g.teams_app_id.as_str(), g.teams_tenant_id.as_str(), s.get(TEAMS_SECRET_ID)), ("", "", None));
        assert_eq!(g.teams_public_url, "https://bot.example.com", "公開網址保留");
    }

    #[tokio::test]
    async fn testing_credentials_reports_ok_or_the_reason() {
        assert_eq!(test_credentials(&FakeApi::new(Ok(()))).await, TestResult { ok: true, message: "憑證有效".into() });
        let r = test_credentials(&FakeApi::new(Err(TeamsSendError::Auth("AADSTS7000215".into())))).await;
        assert!(!r.ok && r.message.contains("AADSTS7000215"), "{r:?}");
        let r = test_credentials(&NoCredentialsApi).await;
        assert!(!r.ok && r.message.contains("尚未設定"), "{r:?}");
    }

    #[test]
    fn status_builds_the_endpoint_url_and_never_carries_the_secret() {
        let g = GlobalConfig { teams_app_id: "app-1".into(), teams_tenant_id: "tid-1".into(), teams_public_url: "https://bot.example.com/".into(), line_port: 8321, ..GlobalConfig::default() };
        let st = status(&g, true, true, StatsView { reject_count: 2, last_reject_reason: Some("aud 不符".into()), ..StatsView::default() });
        assert!(st.configured && st.listening);
        assert_eq!((st.endpoint_url.as_str(), st.port, st.app_id.as_str()), ("https://bot.example.com/teams/messages", 8321, "app-1"));
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!((v["reject_count"].as_u64(), v["last_reject_reason"].as_str()), (Some(2), Some("aud 不符")), "統計攤平在最上層");
        assert!(v.as_object().unwrap().keys().all(|k| !k.contains("secret") || k == "has_secret"));
        assert!(!status(&g, false, true, StatsView::default()).configured, "沒 secret 不算設定完成");
        assert_eq!(status(&GlobalConfig::default(), false, false, StatsView::default()).endpoint_url, "", "沒填公開網址");
    }

    // ───────── 出站按專案接的 Bot ─────────

    const GONE: &str = "這個專案接的 Teams Bot 已不存在或已停用";

    fn conv_at(uri: &str) -> ConvRef {
        ConvRef { service_url: format!("{uri}/amer/"), ..conv() }
    }
    async fn add_draft(p: &SqlitePool, id: &str, project: &str, uri: &str) {
        insert_item(p, NewItem { project_id: project, id: Some(id), source: "teams", sender: "teams:aad-1", level: Level::Internal, subject: "s", body: "b", message_id: &format!("teams:a:1xyz:{id}"), status: DRAFT }).await.unwrap().unwrap();
        teams_store::put_conv(p, id, &conv_at(uri)).await.unwrap();
    }
    /// default（app-1／tid-1／sec-1）與 b2（app-2／tid-2／sec-2）；p1 接 default、p2 接 b2、p3 接不存在的 ghost。
    async fn two_bots(uri: &str) -> (SqlitePool, MemSecrets) {
        let p = pool_with_draft(false).await;
        let s = MemSecrets::default();
        let c = |a: &str, t: &str, sec: &str| Credentials { app_id: a.into(), tenant_id: t.into(), secret: sec.into(), public_url: String::new() };
        crate::teams_bots::set_credentials(&p, &s, "default", &c("app-1", "tid-1", "sec-1")).await.unwrap();
        crate::teams_bots::add(&p, "b2", "乙").await.unwrap();
        crate::teams_bots::set_credentials(&p, &s, "b2", &c("app-2", "tid-2", "sec-2")).await.unwrap();
        for (proj, bot) in [("p1", ""), ("p2", "b2"), ("p3", "ghost")] {
            config::save(&p, proj, &Config { teams_enabled: true, teams_bot: bot.into(), ..Config::default() }).await.unwrap();
        }
        // pool_with_draft 已建 i1（專案 p1）；其餘自己加。
        teams_store::put_conv(&p, "i1", &conv_at(uri)).await.unwrap();
        add_draft(&p, "i2", "p2", uri).await;
        add_draft(&p, "i3", "p3", uri).await;
        (p, s)
    }
    /// 假登入端點：只認這個 Bot 的 client_id（發它自己的 token）；送訊息端點只認這個 token。
    async fn mount_bot(ms: &wiremock::MockServer, tenant: &str, client: &str, token: &str) {
        use wiremock::matchers::{body_string_contains, header, method, path};
        use wiremock::{Mock, ResponseTemplate};
        Mock::given(method("POST"))
            .and(path(format!("/{tenant}/oauth2/v2.0/token")))
            .and(body_string_contains(format!("client_id={client}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"token_type":"Bearer","expires_in":3600,"access_token":token})))
            .expect(1)
            .mount(ms)
            .await;
        Mock::given(method("POST"))
            .and(path("/amer/v3/conversations/a%3A1xyz/activities"))
            .and(header("authorization", format!("Bearer {token}").as_str()))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"new"})))
            .expect(2)
            .mount(ms)
            .await;
    }

    #[tokio::test]
    async fn the_reply_uses_the_credentials_of_the_projects_bot() {
        let ms = wiremock::MockServer::start().await;
        mount_bot(&ms, "tid-1", "app-1", "TOKEN-ONE").await;
        mount_bot(&ms, "tid-2", "app-2", "TOKEN-TWO").await;
        let (p, s) = two_bots(&ms.uri()).await;
        let a1 = api_for_item(&p, &s, "i1", &ms.uri()).await.unwrap();
        let a2 = api_for_item(&p, &s, "i2", &ms.uri()).await.unwrap();
        // 交錯送：各 Bot 只取一次 token（expect(1)＝快取生效），且送訊息時帶的是自己的 token（header 比對）。
        send_item_reply(&p, a1.as_ref(), "i1", "甲").await.unwrap();
        send_item_reply(&p, a2.as_ref(), "i2", "乙").await.unwrap();
        a1.send_reply(&conv_at(&ms.uri()), "again").await.unwrap();
        a2.send_reply(&conv_at(&ms.uri()), "again").await.unwrap();
        assert_eq!(store::get_item(&p, "i2").await.unwrap().unwrap().status, store::DONE);
        // ms 離開作用域時驗證 expect 次數
    }

    #[tokio::test]
    async fn a_bot_without_credentials_gives_the_not_configured_message() {
        let p = pool_with_draft(true).await;
        let b = |app: &str, tenant: &str| crate::teams_bots::TeamsBot { id: "b2".into(), name: "乙".into(), enabled: true, app_id: app.into(), tenant_id: tenant.into(), ..Default::default() };
        for (bot, secret) in [(b("app-2", "tid-2"), None), (b("app-2", "tid-2"), Some("  ")), (b("", "tid-2"), Some("sec")), (b("app-2", ""), Some("sec"))] {
            let api = api_for_bot(&bot, secret, "http://127.0.0.1:1");
            let e = send_item_reply(&p, api.as_ref(), "i1", "答案").await.unwrap_err();
            assert!(e.contains("尚未設定"), "{bot:?} {secret:?} → {e}");
            assert!(!test_credentials(api.as_ref()).await.ok);
        }
        // 專案接的 Bot 存在但沒存 secret：走 api_for_item 也是同一句。
        let s = MemSecrets::default();
        config::save(&p, "p1", &Config { teams_bot: "b2".into(), ..Config::default() }).await.unwrap();
        crate::teams_bots::add(&p, "b2", "乙").await.unwrap();
        let api = api_for_item(&p, &s, "i1", "http://127.0.0.1:1").await.unwrap();
        assert!(send_item_reply(&p, api.as_ref(), "i1", "答案").await.unwrap_err().contains("尚未設定"));
    }

    #[tokio::test]
    async fn a_project_switched_to_a_missing_bot_fails_with_a_readable_reason() {
        let (p, s) = two_bots("http://127.0.0.1:1").await;
        assert_eq!(bot_for_item(&p, "i1").await.unwrap().id, "default");
        assert_eq!(bot_for_item(&p, "i2").await.unwrap().id, "b2");
        assert_eq!(bot_for_item(&p, "i3").await, Err(GONE.to_string()), "專案接的 Bot 不存在");
        assert_eq!(api_for_item(&p, &s, "i3", "http://127.0.0.1:1").await.err(), Some(GONE.to_string()));
        crate::teams_bots::set_enabled(&p, "b2", false).await.unwrap();
        assert_eq!(bot_for_item(&p, "i2").await, Err(GONE.to_string()), "Bot 停用");
        assert!(bot_for_item(&p, "nope").await.is_err(), "項目不存在");
        assert_eq!(store::get_item(&p, "i3").await.unwrap().unwrap().status, DRAFT);
    }

    #[tokio::test]
    async fn attachments_are_downloaded_with_the_inbound_bots_token() {
        use crate::teams_auth::StaticKeys;
        use crate::teams_source::{AttachAuth, TeamsAttachment, TeamsInbound, TeamsKind};
        struct Dl(String);
        #[async_trait::async_trait]
        impl TeamsApi for Dl {
            async fn send_reply(&self, _c: &ConvRef, _t: &str) -> Result<(), TeamsSendError> {
                Ok(())
            }
            async fn test_credentials(&self) -> Result<(), TeamsSendError> {
                Ok(())
            }
            async fn download(&self, _a: &TeamsAttachment, _s: &str) -> Result<Vec<u8>, TeamsSendError> {
                Ok(self.0.clone().into_bytes())
            }
        }
        let p = pool_with_draft(false).await;
        config::save(&p, "p2", &Config { teams_enabled: true, teams_bot: "b2".into(), ..Config::default() }).await.unwrap();
        store::upsert_sender(&p, "p2", &crate::rules::Sender { address: "teams:aad-1".into(), level: Level::Internal, skip_auth: false }).await.unwrap();
        let asked: Arc<parking_lot::Mutex<Vec<String>>> = Default::default();
        let rec = asked.clone();
        let st = TeamsState {
            pool: p,
            attach_root: std::env::temp_dir().join("aiterm-teams-test"),
            keys: Arc::new(StaticKeys(vec![])),
            stats: Arc::new(TeamsStats::default()),
            clock: Arc::new(|| 0),
            approvals: None, integration: None,
            candidates: Box::new(|| Box::pin(async { Vec::new() })),
            on_change: Box::new(|| {}),
            api: Box::new(move |bot| {
                rec.lock().push(bot.clone());
                Box::pin(async move { Arc::new(Dl(format!("bytes-of-{bot}"))) as Arc<dyn TeamsApi> })
            }),
        };
        let m = TeamsInbound {
            activity_id: "m1".into(),
            kind: TeamsKind::Personal,
            sender_aad: "aad-1".into(),
            sender_name: "王".into(),
            text: "看圖".into(),
            tenant: "tid-2".into(),
            conv: conv(),
            attachments: vec![TeamsAttachment { name: "a.png".into(), url: "https://x/a.png".into(), auth: AttachAuth::BotToken, is_image: true }],
            bot: "b2".into(),
            channel_msg: None,
            thread: vec![],
        };
        let cands = vec![Candidate { id: "p2".into(), name: "乙".into(), cfg: Config { teams_enabled: true, teams_bot: "b2".into(), ..Config::default() } }];
        let (_m, files) = fetch_attachments(&st, &cands, m).await;
        assert_eq!(asked.lock().clone(), vec!["b2".to_string()], "用收到這則訊息的 Bot 的憑證下載");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].bytes, b"bytes-of-b2");
    }

    #[tokio::test]
    async fn channel_files_are_merged_into_the_attachments_and_the_note_counts_failures() {
        use crate::teams_api::ChannelFiles;
        use crate::teams_auth::StaticKeys;
        use crate::teams_source::{ChannelMsg, TeamsInbound, TeamsKind};
        struct Cf(Option<ChannelFiles>);
        #[async_trait::async_trait]
        impl TeamsApi for Cf {
            async fn send_reply(&self, _c: &ConvRef, _t: &str) -> Result<(), TeamsSendError> {
                Ok(())
            }
            async fn test_credentials(&self) -> Result<(), TeamsSendError> {
                Ok(())
            }
            async fn channel_files(&self, _m: &ChannelMsg) -> Result<ChannelFiles, TeamsSendError> {
                match &self.0 {
                    Some(f) => Ok(ChannelFiles { files: f.files.clone(), failed: f.failed }),
                    None => Err(TeamsSendError::Http { status: 403, detail: "x".into() }),
                }
            }
        }
        for (api_files, hinted, want_files, want_note) in [
            (Some(ChannelFiles { files: vec![("Log.txt".into(), b"abc".to_vec())], failed: 1 }), true, 1usize, "（附 1 個圖片／檔案，另有 1 個下載失敗）"),
            (None, true, 0, "（有 1 個圖片／檔案，但下載失敗，沒有附件）"),
            (None, false, 0, "請看 Log"), // 沒有檔案訊號、順便問 Graph 又失敗（例如沒權限）：不能在每則頻道訊息都寫「下載失敗」
        ] {
            let p = pool_with_draft(false).await;
            config::save(&p, "p1", &Config { teams_enabled: true, ..Config::default() }).await.unwrap();
            store::upsert_sender(&p, "p1", &crate::rules::Sender { address: "teams:aad-1".into(), level: Level::Internal, skip_auth: false }).await.unwrap();
            let api: Arc<dyn TeamsApi> = Arc::new(Cf(api_files));
            let st = TeamsState {
                pool: p,
                attach_root: std::env::temp_dir().join("aiterm-teams-test"),
                keys: Arc::new(StaticKeys(vec![])),
                stats: Arc::new(TeamsStats::default()),
                clock: Arc::new(|| 0),
                approvals: None, integration: None,
                candidates: Box::new(|| Box::pin(async { Vec::new() })),
                on_change: Box::new(|| {}),
                api: Box::new(move |_bot| {
                    let a = api.clone();
                    Box::pin(async move { a })
                }),
            };
            let m = TeamsInbound {
                activity_id: "m9".into(), kind: TeamsKind::Channel, sender_aad: "aad-1".into(), sender_name: "T".into(), text: "請看 Log".into(), tenant: "t".into(),
                conv: conv(), attachments: vec![], bot: String::new(),
                channel_msg: Some(ChannelMsg { group_id: "g".into(), channel_id: "c".into(), root_id: "m9".into(), reply_id: None, hinted, seen_types: vec![] }),
                thread: vec![],
            };
            let cands = vec![Candidate { id: "p1".into(), name: "甲".into(), cfg: Config { teams_enabled: true, ..Config::default() } }];
            let (m2, files) = fetch_attachments(&st, &cands, m).await;
            assert_eq!(files.len(), want_files);
            assert!(m2.text.ends_with(want_note), "{}", m2.text);
        }
    }

    fn bot(id: &str, enabled: bool, app_id: &str) -> crate::teams_bots::TeamsBot {
        crate::teams_bots::TeamsBot { id: id.into(), name: id.into(), enabled, app_id: app_id.into(), tenant_id: "t".into(), ..Default::default() }
    }

    #[test]
    fn the_listener_is_wanted_for_teams_only_with_an_app_id_and_a_project_using_teams() {
        let bots = [bot("default", true, "app-1")];
        let on = Config { teams_enabled: true, ..Config::default() };
        let off = Config::default();
        assert!(wanted(&bots, &[&off, &on]));
        assert!(!wanted(&bots, &[&off]));
        assert!(!wanted(&[bot("default", true, "")], &[&on]));
    }

    #[test]
    fn wanted_needs_an_enabled_bot_with_an_app_id_and_a_project_on_it() {
        let on_default = Config { teams_enabled: true, ..Config::default() };
        let on_b2 = Config { teams_enabled: true, teams_bot: "b2".into(), ..Config::default() };
        let b2_off_project = Config { teams_bot: "b2".into(), ..Config::default() };
        let bots = [bot("default", true, "app-1"), bot("b2", true, "app-2")];
        assert!(wanted(&bots, &[&on_b2]), "只有 b2 的專案也要聽");
        assert!(!wanted(&bots, &[&b2_off_project]), "專案沒啟用 Teams");
        assert!(!wanted(&[bot("default", true, "app-1"), bot("b2", false, "app-2")], &[&on_b2]), "Bot 停用");
        assert!(!wanted(&[bot("default", true, "app-1"), bot("b2", true, "")], &[&on_b2]), "Bot 沒 App ID");
        assert!(!wanted(&[bot("default", true, "app-1")], &[&on_b2]), "專案接的 Bot 不存在");
        let approvals_only = Config { teams_bot: "b2".into(), teams_approval: config::TeamsApproval::Channel, ..Config::default() };
        assert!(wanted(&bots, &[&approvals_only]), "只開核准卡片也要聽（按鈕送回同一個端點）");
        assert!(wanted(&bots, &[&on_default]));
    }

    // ───────── 回覆附件 ─────────

    /// 依序記下每個動作；可以指定第幾次送圖失敗。
    #[derive(Default)]
    struct Rec {
        log: parking_lot::Mutex<Vec<String>>,
        fail_upload: bool,
        fail_image: parking_lot::Mutex<std::collections::VecDeque<Option<TeamsSendError>>>,
    }
    #[async_trait::async_trait]
    impl TeamsApi for Rec {
        async fn send_reply(&self, _c: &ConvRef, text: &str) -> Result<(), TeamsSendError> {
            self.log.lock().push(format!("text:{text}"));
            Ok(())
        }
        async fn test_credentials(&self) -> Result<(), TeamsSendError> {
            Ok(())
        }
        async fn send_image(&self, _c: &ConvRef, name: &str, img: &crate::inline_image::Inline) -> Result<(), TeamsSendError> {
            let small = if img.data_url.len() <= crate::inline_image::SMALL_CHARS { "小" } else { "大" };
            self.log.lock().push(format!("image:{name}:{small}"));
            match self.fail_image.lock().pop_front().flatten() {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }
        async fn upload_channel_file(&self, g: &str, c: &str, name: &str, _b: Vec<u8>) -> Result<String, TeamsSendError> {
            self.log.lock().push(format!("upload:{g}:{c}:{name}"));
            if self.fail_upload { Err(TeamsSendError::Http { status: 403, detail: "需要 Files.ReadWrite.All".into() }) } else { Ok(format!("https://c.sharepoint.com/{}", name.replace(' ', "%20"))) }
        }
    }
    impl Rec {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.log.lock())
        }
    }
    async fn channel_pool(group: Option<&str>) -> SqlitePool {
        let p = pool_with_draft(false).await;
        let c = ConvRef { channel_id: Some("19:c".into()), team_group_id: group.map(str::to_string), ..conv() };
        teams_store::put_conv(&p, "i1", &c).await.unwrap();
        p
    }
    fn png(side: u32) -> Vec<u8> {
        let mut x = 7u32;
        let img = image::RgbImage::from_fn(side, side, |_, _| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let b = x.to_be_bytes();
            image::Rgb([b[0], b[1], b[2]])
        });
        let mut o = std::io::Cursor::new(Vec::new());
        img.write_to(&mut o, image::ImageFormat::Png).unwrap();
        o.into_inner()
    }
    async fn put(p: &SqlitePool, d: &Path, name: &str, b: &[u8]) -> ReplyFile {
        reply_files::add(p, d, "i1", reply_files::STAFF, true, name, b).await.unwrap()
    }
    async fn item_status(p: &SqlitePool) -> String {
        store::get_item(p, "i1").await.unwrap().unwrap().status
    }

    // ───────── 標註提問者、討論串快照 ─────────

    const GUID: &str = "aaaa1111-2222-3333-4444-555566667777";

    #[tokio::test]
    async fn a_channel_reply_names_the_asker_but_private_chats_and_switched_off_projects_do_not() {
        async fn sent(channel: bool, cfg: Config, name: &str) -> Vec<String> {
            let p = if channel { channel_pool(None).await } else { pool_with_draft(true).await };
            config::save(&p, "p1", &cfg).await.unwrap();
            store::set_sender_name(&p, "i1", name, "").await.unwrap();
            let api = Rec::default();
            send_item_progress(&p, &api, "i1", "處理中", None).await.unwrap();
            send_item_reply(&p, &api, "i1", "答案").await.unwrap();
            api.take()
        }
        assert_eq!(sent(true, Config::default(), "王_小明").await, vec!["text:**王\\_小明**：處理中", "text:**王\\_小明**\n\n答案"]);
        let plain = vec!["text:處理中", "text:答案"];
        assert_eq!(sent(false, Config::default(), "王小明").await, plain, "私訊只有一個人，不用標");
        assert_eq!(sent(true, Config { teams_mention: false, ..Config::default() }, "王小明").await, plain);
        assert_eq!(sent(true, Config::default(), "").await, plain, "不知道姓名就不標");
    }

    #[tokio::test]
    async fn only_an_entra_object_id_can_be_mentioned() {
        let p = channel_pool(None).await;
        store::set_sender_name(&p, "i1", "王小明", "").await.unwrap();
        let c = teams_store::get_conv(&p, "i1").await.unwrap().unwrap();
        assert_eq!(addressee(&p, "i1", &c).await.unwrap().aad, None, "aad-1 不是 GUID");
        sqlx::query("UPDATE intake_items SET sender = ?").bind(format!("teams:{GUID}")).execute(&p).await.unwrap();
        assert_eq!(addressee(&p, "i1", &c).await.unwrap().aad.as_deref(), Some(GUID));
    }

    #[tokio::test]
    async fn the_thread_is_read_only_for_replies_by_allowed_people_in_projects_that_want_all_of_it() {
        use crate::teams_source::{ChannelMsg, ThreadMsg};
        struct Th(bool, Arc<parking_lot::Mutex<usize>>);
        #[async_trait::async_trait]
        impl TeamsApi for Th {
            async fn send_reply(&self, _c: &ConvRef, _t: &str) -> Result<(), TeamsSendError> { Ok(()) }
            async fn test_credentials(&self) -> Result<(), TeamsSendError> { Ok(()) }
            async fn thread_messages(&self, _m: &ChannelMsg) -> Result<Vec<ThreadMsg>, TeamsSendError> {
                *self.1.lock() += 1;
                if self.0 { Ok(vec![ThreadMsg { id: "1".into(), at: 1, author: "李".into(), address: "teams:x".into(), text: "根".into(), root: true }]) } else { Err(TeamsSendError::Http { status: 403, detail: String::new() }) }
            }
        }
        let all = Config { teams_enabled: true, teams_thread: config::TeamsThread::All, ..Config::default() };
        for (cfg, reply, allowed, works, calls, got) in [
            (all.clone(), true, true, true, 1, 1),
            (all.clone(), true, true, false, 1, 0),
            (all.clone(), false, true, true, 0, 0),
            (all.clone(), true, false, true, 0, 0),
            (Config { thread_context: false, ..all.clone() }, true, true, true, 0, 0),
            (Config { teams_enabled: true, ..Config::default() }, true, true, true, 0, 0),
        ] {
            let p = pool_with_draft(false).await;
            if allowed {
                store::upsert_sender(&p, "p1", &crate::rules::Sender { address: "teams:aad-1".into(), level: Level::Internal, skip_auth: false }).await.unwrap();
            }
            let n: Arc<parking_lot::Mutex<usize>> = Arc::default();
            let api: Arc<dyn TeamsApi> = Arc::new(Th(works, n.clone()));
            let (seen, c2) = (Arc::new(tokio::sync::Notify::new()), cfg.clone());
            let s2 = seen.clone();
            let st = Arc::new(TeamsState {
                pool: p.clone(), attach_root: std::env::temp_dir().join("aiterm-teams-test"), keys: Arc::new(crate::teams_auth::StaticKeys(vec![])),
                stats: Arc::new(TeamsStats::default()), clock: Arc::new(|| 0), approvals: None, integration: None,
                candidates: Box::new(move || { let c = c2.clone(); Box::pin(async move { vec![Candidate { id: "p1".into(), name: "甲".into(), cfg: c }] }) }),
                on_change: Box::new(move || s2.notify_one()),
                api: Box::new(move |_| { let a = api.clone(); Box::pin(async move { a }) }),
            });
            let m = TeamsInbound {
                activity_id: "9".into(), kind: crate::teams_source::TeamsKind::Channel, sender_aad: "aad-1".into(), sender_name: "T".into(), text: "那這個呢".into(), tenant: "t".into(),
                conv: ConvRef { conversation_id: "19:c;messageid=1".into(), channel_id: Some("19:c".into()), ..conv() }, attachments: vec![], bot: String::new(),
                channel_msg: Some(ChannelMsg { group_id: "g".into(), channel_id: "19:c".into(), root_id: "1".into(), reply_id: reply.then(|| "9".into()), hinted: false, seen_types: vec![] }),
                thread: vec![],
            };
            ingest(st, m, 100).await;
            assert_eq!(*n.lock(), calls);
            assert_eq!(teams_store::get_thread(&p, "teams:19:c;messageid=1:9").await.unwrap().len(), got);
            assert_eq!(store::get_by_message_id(&p, "p1", "teams:19:c;messageid=1:9").await.unwrap().is_some(), allowed, "讀不到討論串也照樣收題");
            // 題目結束後快照就清掉。
            teams_store::housekeeping(&p, 100).await.unwrap();
            assert_eq!(teams_store::get_thread(&p, "teams:19:c;messageid=1:9").await.unwrap().len(), got, "還沒處理完要留著");
            sqlx::query("UPDATE intake_items SET status = 'done'").execute(&p).await.unwrap();
            teams_store::housekeeping(&p, 100).await.unwrap();
            assert!(teams_store::get_thread(&p, "teams:19:c;messageid=1:9").await.unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn channel_files_are_uploaded_first_then_the_text_with_links_then_the_pictures() {
        let (p, d, api) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap(), Rec::default());
        let img = put(&p, d.path(), "圖.png", &png(20)).await;
        let f = put(&p, d.path(), "報表 [1]#.csv", b"a,b").await;
        send_item_reply(&p, &api, "i1", "結果如下").await.unwrap();
        let up = format!("報表 [1]_-i1-{}.csv", &f.id[..4]);
        assert_eq!(api.take(), vec![
            format!("upload:grp:19:c:{up}"),
            format!("text:結果如下\n\n附件：\n\n- [報表 \\[1\\]#.csv](https://c.sharepoint.com/{})", up.replace(' ', "%20")),
            "image:圖.png:小".to_string(),
        ]);
        assert_eq!(item_status(&p).await, store::DONE);
        let after = reply_files::list(&p, "i1").await.unwrap();
        assert!(after.iter().all(|x| x.sent_at.is_some()) && after.iter().any(|x| x.id == img.id && x.web_url.is_none()));
    }

    #[tokio::test]
    async fn a_failed_upload_sends_nothing_and_keeps_the_draft() {
        let (p, d) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap());
        let api = Rec { fail_upload: true, ..Default::default() };
        put(&p, d.path(), "圖.png", &png(20)).await;
        put(&p, d.path(), "a.csv", b"a").await;
        let e = send_item_reply(&p, &api, "i1", "x").await.unwrap_err();
        assert!(e.contains("a.csv") && e.contains("Files.ReadWrite.All"), "{e}");
        assert!(api.take().iter().all(|l| l.starts_with("upload:")), "文字與圖片都不能送");
        assert_eq!(item_status(&p).await, store::DRAFT);
    }

    #[tokio::test]
    async fn retrying_after_a_picture_failed_sends_only_what_is_missing() {
        let (p, d, api) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap(), Rec::default());
        put(&p, d.path(), "1.png", &png(10)).await;
        put(&p, d.path(), "2.png", &png(11)).await;
        put(&p, d.path(), "a.csv", b"a").await;
        api.fail_image.lock().extend([None, Some(TeamsSendError::Network("斷線".into()))]);
        let e = send_item_reply(&p, &api, "i1", "x").await.unwrap_err();
        assert!(e.contains("文字已送出") && e.contains("1 張"), "{e}");
        assert_eq!(item_status(&p).await, store::DRAFT);
        api.take();
        send_item_reply(&p, &api, "i1", "x").await.unwrap();
        assert_eq!(api.take(), vec!["image:2.png:小"], "不重傳檔案、不重送文字與第一張圖");
        assert_eq!(item_status(&p).await, store::DONE);
    }

    /// 第一次：原圖上傳失敗、圖片也失敗；重試時原圖上傳變成功，也不能把整段文字再送一次。
    #[tokio::test]
    async fn a_retry_never_resends_the_text_just_because_a_link_changed() {
        let (p, d) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap());
        put(&p, d.path(), "big.png", &png(1100)).await;
        let first = Rec { fail_upload: true, ..Default::default() };
        first.fail_image.lock().push_back(Some(TeamsSendError::Network("斷線".into())));
        send_item_reply(&p, &first, "i1", "x").await.unwrap_err();
        let api = Rec::default();
        send_item_reply(&p, &api, "i1", "x").await.unwrap();
        let log = api.take();
        assert!(log.len() == 1 && log[0].starts_with("image:big.png"), "{log:?}");
    }

    #[tokio::test]
    async fn after_a_partial_send_removing_the_picture_finishes_and_a_new_file_only_sends_its_link() {
        let (p, d, api) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap(), Rec::default());
        let big = put(&p, d.path(), "big.png", &png(1100)).await;
        api.fail_image.lock().push_back(Some(TeamsSendError::Network("斷線".into())));
        send_item_reply(&p, &api, "i1", "x").await.unwrap_err();
        api.take();
        assert!(reply_files::delete(&p, &big.id).await.unwrap());
        put(&p, d.path(), "new.csv", b"n").await;
        send_item_reply(&p, &api, "i1", "x").await.unwrap();
        let log = api.take();
        assert!(log.len() == 2 && log[0].starts_with("upload:") && log[1].starts_with("text:附件：") && log[1].contains("new.csv"), "{log:?}");
        assert_eq!(item_status(&p).await, store::DONE);
        assert!(send_item_reply(&p, &api, "i1", "x").await.unwrap_err().contains("草稿"), "已經寄出的不能再寄一次");
    }

    #[tokio::test]
    async fn attachments_are_locked_while_the_reply_is_being_sent() {
        let (p, d) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap());
        let f = put(&p, d.path(), "a.csv", b"a").await;
        let g = SendGuard::take(&p, "i1").unwrap();
        assert!(reply_files::add_staff(&p, d.path(), "i1", "b.csv", b"b").await.unwrap_err().contains("寄送中"));
        assert!(reply_files::remove_staff(&p, &f.id).await.unwrap_err().contains("寄送中"));
        drop(g);
        assert!(reply_files::remove_staff(&p, &f.id).await.unwrap());
    }

    #[tokio::test]
    async fn changing_the_text_after_a_partial_send_sends_the_new_text() {
        let (p, d, api) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap(), Rec::default());
        put(&p, d.path(), "1.png", &png(10)).await;
        api.fail_image.lock().push_back(Some(TeamsSendError::Network("斷線".into())));
        send_item_reply(&p, &api, "i1", "舊").await.unwrap_err();
        api.take();
        send_item_reply(&p, &api, "i1", "新").await.unwrap();
        assert_eq!(api.take(), vec!["text:新", "image:1.png:小"]);
    }

    #[tokio::test]
    async fn personal_chats_take_pictures_but_refuse_files_before_sending_anything() {
        let (p, d, api) = (pool_with_draft(true).await, tempfile::tempdir().unwrap(), Rec::default());
        put(&p, d.path(), "圖.png", &png(10)).await;
        let f = put(&p, d.path(), "a.csv", b"a").await;
        assert!(send_item_reply(&p, &api, "i1", "x").await.unwrap_err().contains("只能附圖片"));
        assert!(api.take().is_empty());
        reply_files::delete(&p, &f.id).await.unwrap();
        send_item_reply(&p, &api, "i1", "x").await.unwrap();
        assert_eq!(api.take(), vec!["text:x", "image:圖.png:小"]);
    }

    #[tokio::test]
    async fn an_old_item_without_the_team_id_can_send_pictures_but_not_files() {
        let (p, d, api) = (channel_pool(None).await, tempfile::tempdir().unwrap(), Rec::default());
        let f = put(&p, d.path(), "a.csv", b"a").await;
        assert!(send_item_reply(&p, &api, "i1", "x").await.unwrap_err().contains("舊題目"));
        reply_files::delete(&p, &f.id).await.unwrap();
        put(&p, d.path(), "圖.png", &png(10)).await;
        send_item_reply(&p, &api, "i1", "x").await.unwrap();
    }

    #[tokio::test]
    async fn a_shrunk_picture_links_to_the_original_but_a_failed_original_does_not_block_it() {
        for fail in [false, true] {
            let (p, d) = (channel_pool(Some("grp")).await, tempfile::tempdir().unwrap());
            let api = Rec { fail_upload: fail, ..Default::default() };
            put(&p, d.path(), "big.png", &png(1100)).await;
            send_item_reply(&p, &api, "i1", "x").await.unwrap();
            let log = api.take();
            assert!(log[0].starts_with("upload:") && log[2].starts_with("image:big.png"), "{log:?}");
            assert_eq!(log[1].contains("sharepoint"), !fail, "{log:?}");
        }
    }

    #[tokio::test]
    async fn a_picture_teams_calls_too_large_is_sent_again_smaller() {
        let (p, d, api) = (pool_with_draft(true).await, tempfile::tempdir().unwrap(), Rec::default());
        put(&p, d.path(), "n.png", &png(400)).await;
        api.fail_image.lock().push_back(Some(TeamsSendError::TooLarge));
        send_item_reply(&p, &api, "i1", "x").await.unwrap();
        assert_eq!(api.take(), vec!["text:x", "image:n.png:大", "image:n.png:小"]);
    }

    #[tokio::test]
    async fn rejected_entries_are_ignored_when_sending_and_a_second_send_at_once_is_refused() {
        let (p, api) = (pool_with_draft(true).await, Rec::default());
        reply_files::add_rejected(&p, "i1", ".env", "機密").await.unwrap();
        let g = SendGuard::take(&p.clone(), "i1").unwrap();
        assert!(send_item_reply(&p, &api, "i1", "x").await.unwrap_err().contains("寄送中"));
        drop(g);
        send_item_reply(&p, &api, "i1", "x").await.unwrap();
        assert_eq!(api.take(), vec!["text:x"]);
    }
}
