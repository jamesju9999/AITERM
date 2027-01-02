//! 自動設定與 App 的接線：瀏覽器用系統連線的臨時連線、AI 用使用者預設的供應商、
//! 值用服務台既有的指令存回（連 server 時那些指令自己會走 server 的 API）。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use super::engine::{Brain, BrainReply, Browser, Progress, Session, Sink, SinkCtx, SinkOutcome, Status, Timing, View};
use super::flows::{self, LineOptions, Platform, SinkAction, TeamsOptions};
use super::guard;
use crate::ai::{AiProvider, ChatMessage, GenerateChunk, GenerateRequest, GenerateWithToolsResult, McpToolDefinition, QueryMode};
use crate::intake::remote::RemoteState;
use crate::systems::state::SystemsState;
use crate::systems::types::{Mode, SystemConnection};

pub const STATE_EVENT: &str = "autosetup://state";

/// 進行中的自動設定（同一個平台＋目標只會有一個）。
#[derive(Default)]
pub struct AutoSetupState {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}

fn key(p: Platform, target: &str) -> String {
    format!("{}:{target}", p.system_id())
}

fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("AITERM")
}

/// 本機是空字串；連到共用 server 時是那台的代號（每台 server 有自己的頻道與 Bot，進度不能混用）。
fn server_scope(rs: &RemoteState) -> String {
    if rs.active().is_some() { rs.status().id } else { String::new() }
}

fn progress_path(p: Platform, server: &str, target: &str) -> PathBuf {
    let name = if server.is_empty() { target.to_string() } else { format!("server-{server}-{target}") };
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    data_dir().join("autosetup").join(format!("{}-{safe}.json", p.system_id()))
}

fn upload_dir() -> PathBuf {
    data_dir().join("autosetup").join("upload")
}

// ───────────── 瀏覽器：系統連線的臨時連線 ─────────────

struct SysBrowser {
    st: Arc<SystemsState>,
    id: &'static str,
}

#[async_trait]
impl Browser for SysBrowser {
    async fn tools(&self) -> Result<Vec<Value>, String> {
        self.st.catalog().await
    }
    async fn call(&self, tool: &str, args: Value) -> Result<Value, String> {
        self.st.call(self.id, tool, args).await
    }
    async fn label(&self, intent: &str) {
        self.st.set_intent(self.id, intent).await;
    }
    async fn eval(&self, target: Option<&str>, function: &str) -> Result<Option<String>, String> {
        let mut args = json!({ "function": function });
        if let Some(t) = target {
            args["target"] = json!(t);
            args["element"] = json!("自動設定讀取的元素");
        }
        let res = self.st.internal_call(self.id, "browser_evaluate", args).await?;
        let text = res["content"].as_array().map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
        if res["isError"] == true {
            return Err(text);
        }
        Ok(guard::parse_eval_result(&text))
    }
}

// ───────────── AI：使用者預設的供應商 ─────────────

struct ProviderBrain(Arc<dyn AiProvider>);

#[async_trait]
impl Brain for ProviderBrain {
    async fn next(&self, system_prompt: &str, messages: &[ChatMessage], tools: &[McpToolDefinition]) -> Result<BrainReply, String> {
        let req = GenerateRequest { system_prompt: system_prompt.into(), messages: messages.to_vec(), context: Default::default(), mode: QueryMode::Chat, max_tokens: None };
        let (tx, mut rx) = tokio::sync::mpsc::channel::<GenerateChunk>(64);
        let provider = self.0.clone();
        let tools = tools.to_vec();
        let job = tokio::spawn(async move { provider.generate_with_tools(req, tools, tx).await });
        let mut text = String::new();
        while let Some(c) = rx.recv().await {
            text.push_str(&c.delta);
            if c.done {
                break;
            }
        }
        match job.await.map_err(|e| e.to_string())? {
            Ok(GenerateWithToolsResult::ToolCalls { calls, raw }) => Ok(BrainReply::Calls { calls, raw }),
            Ok(GenerateWithToolsResult::Text(t)) => Ok(BrainReply::Text(if t.is_empty() { text } else { t })),
            Ok(GenerateWithToolsResult::Unsupported) => Err("目前的 AI 供應商不支援工具呼叫，請在設定換一個支援的（例如 Claude 或 OpenAI）".into()),
            Err(e) => Err(e.to_string()),
        }
    }
}

// ───────────── 存回 AITerm：服務台既有的指令 ─────────────

struct AppSink {
    app: AppHandle,
    line: Option<LineOptions>,
    teams: Option<TeamsOptions>,
    started_at: i64,
    /// 等訊息時檢查一次公開網址的結果（有問題才有文字）。
    url_warning: tokio::sync::OnceCell<String>,
}

fn need<'a>(ctx: &'a SinkCtx, k: &str) -> Result<&'a str, String> {
    ctx.secrets.get(k).or_else(|| ctx.facts.get(k)).map(String::as_str).ok_or_else(|| format!("還沒讀到 {k}"))
}

impl AppSink {
    async fn url_warning(&self, platform: Platform, public_url: &str) -> String {
        self.url_warning
            .get_or_init(|| async {
                let c = check_url(platform, public_url).await;
                if c.state == UrlState::Ok { String::new() } else { format!("提醒：{}", c.message) }
            })
            .await
            .clone()
    }
}

fn not_listening(platform: &str, bind_error: Option<&str>) -> String {
    match bind_error {
        Some(e) => format!("憑證沒問題，但 AITerm 沒有在收 {platform} 訊息：{e}"),
        None => format!("憑證沒問題，但 AITerm 還沒有在收 {platform} 訊息。請確認這個帳號是啟用的，而且有專案勾選「接收 {platform} 問題」並選用它"),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Inbound {
    Got,
    NotYet,
    /// 舊版 server 不記錄收訊時間。
    Unknown,
}

fn line_inbound(channels: &[aiterm_intake_core::line_channels::ChannelStatus], channel: &str, since: i64) -> Inbound {
    match channels.iter().find(|c| c.id == channel).map(|c| c.last_inbound_at) {
        None | Some(aiterm_intake_core::line_channels::INBOUND_UNKNOWN) => Inbound::Unknown,
        Some(t) if t >= since => Inbound::Got,
        Some(_) => Inbound::NotYet,
    }
}

#[async_trait]
impl Sink for AppSink {
    async fn run(&self, a: &SinkAction, ctx: &SinkCtx) -> Result<SinkOutcome, String> {
        use crate::intake::commands as c;
        let app = self.app.clone();
        let done = |note: Option<String>| Ok(SinkOutcome { facts: vec![], note });
        match a {
            SinkAction::SaveLine => {
                let o = self.line.as_ref().ok_or("缺少 LINE 設定")?;
                c::intake_line_set_credentials(app.clone(), app.state(), Some(o.channel.clone()), need(ctx, "channel_secret")?.into(), need(ctx, "access_token")?.into(), app.state()).await?;
                done(None)
            }
            SinkAction::TestLine => {
                let o = self.line.as_ref().ok_or("缺少 LINE 設定")?;
                let r = c::intake_line_test_credentials(app.clone(), Some(o.channel.clone()), app.state()).await?;
                if !r.ok {
                    return Err(r.message);
                }
                let st = c::intake_line_status(app.clone(), app.state()).await?;
                // 沒有在收訊的話，接下來 LINE 的驗證一定失敗：先停在這裡講清楚。舊版 server 不回個別帳號的狀態，略過。
                if st.line_channels.iter().any(|x| x.id == o.channel && !x.listening) {
                    return Err(not_listening("LINE", st.bind_error.as_deref()));
                }
                done(Some(r.message))
            }
            SinkAction::SaveTeams => {
                let o = self.teams.as_ref().ok_or("缺少 Teams 設定")?;
                c::intake_teams_set_credentials(app.clone(), Some(o.bot.clone()), need(ctx, "app_id")?.into(), need(ctx, "tenant_id")?.into(), need(ctx, "client_secret")?.into(), o.public_url.trim_end_matches('/').into(), app.state()).await?;
                done(None)
            }
            SinkAction::TestTeams => {
                let o = self.teams.as_ref().ok_or("缺少 Teams 設定")?;
                let r = c::intake_teams_test(app.clone(), Some(o.bot.clone()), app.state()).await?;
                if !r.ok {
                    return Err(r.message);
                }
                if c::intake_teams_bots(app.clone(), app.state()).await?.iter().any(|b| b.id == o.bot && !b.listening) {
                    let st = c::intake_line_status(app.clone(), app.state()).await.ok(); // LINE 與 Teams 共用同一個監聽
                    return Err(not_listening("Teams", st.and_then(|s| s.bind_error).as_deref()));
                }
                done(Some(r.message))
            }
            SinkAction::TeamsPackage => {
                let o = self.teams.as_ref().ok_or("缺少 Teams 設定")?;
                let rs = app.state::<Arc<RemoteState>>();
                let name = o.shown_name();
                let zip = crate::intake::teams::manifest(&app, &rs, Some(&o.bot), name, name, aiterm_intake_core::teams_manifest::DEFAULT_DESCRIPTION, None).await?;
                let dir = upload_dir();
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let path = dir.join("AITerm-Teams.zip");
                std::fs::write(&path, zip).map_err(|e| e.to_string())?;
                Ok(SinkOutcome { facts: vec![("package_path".into(), path.to_string_lossy().into_owned())], note: None })
            }
            SinkAction::WaitTeamsMessage => {
                let o = self.teams.as_ref().ok_or("缺少 Teams 設定")?;
                let bots = c::intake_teams_bots(app.clone(), app.state()).await?;
                let got = bots.iter().find(|b| b.id == o.bot).and_then(|b| b.stats.last_inbound_at).is_some_and(|t| t >= self.started_at);
                if got {
                    done(Some("已收到 Teams 訊息".into()))
                } else {
                    Err(self.url_warning(Platform::Teams, &o.public_url).await)
                }
            }
            SinkAction::WaitLineMessage => {
                let o = self.line.as_ref().ok_or("缺少 LINE 設定")?;
                let st = c::intake_line_status(app.clone(), app.state()).await?;
                match line_inbound(&st.line_channels, &o.channel, self.started_at) {
                    Inbound::Got => done(Some("已收到 LINE 訊息".into())),
                    Inbound::Unknown => done(Some("這台 server 的版本較舊，沒辦法確認有沒有收到 LINE 訊息；請自己用 LINE 傳一句話試試。".into())),
                    Inbound::NotYet => Err(self.url_warning(Platform::Line, &o.public_url).await),
                }
            }
        }
    }
}

// ───────────── 指令 ─────────────

fn ensure_allowed(rs: &RemoteState) -> Result<(), String> {
    if rs.active().is_some() && rs.status().role != Some(aiterm_intake_core::api::Role::Admin) {
        return Err("連到 server 時只有管理員能使用自動設定".into());
    }
    Ok(())
}

fn check_public_url(u: &str) -> Result<(), String> {
    let u = u.trim();
    if u.is_empty() {
        return Err("請先準備好公開的 HTTPS 網址（例如反向代理或 Tunnel 給的網址），LINE 與 Teams 才送得進訊息".into());
    }
    if !u.starts_with("https://") {
        return Err("公開網址必須是 https:// 開頭".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UrlState {
    Ok,
    /// 有回應，但不確定是不是 AITerm（還沒有頻道時 AITerm 不收訊，也會這樣）。
    Unsure,
    Unreachable,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UrlCheck {
    pub state: UrlState,
    pub message: String,
}

/// 公開網址連不連得到 AITerm：訊息端點只收 POST，用 GET 問會回 405。
async fn check_url(platform: Platform, public_url: &str) -> UrlCheck {
    use aiterm_intake_core::{line_server, teams_server};
    let base = public_url.trim().trim_end_matches('/');
    let paths = match platform {
        Platform::Line => [line_server::WEBHOOK_PATH, teams_server::WEBHOOK_PATH],
        Platform::Teams => [teams_server::WEBHOOK_PATH, line_server::WEBHOOK_PATH],
    };
    let client = match reqwest::Client::builder().timeout(std::time::Duration::from_secs(8)).redirect(reqwest::redirect::Policy::none()).build() {
        Ok(c) => c,
        Err(e) => return UrlCheck { state: UrlState::Unreachable, message: e.to_string() },
    };
    let mut first = None;
    for p in paths {
        match client.get(format!("{base}{p}")).send().await {
            Ok(r) if r.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED => return UrlCheck { state: UrlState::Ok, message: "公開網址連得到 AITerm".into() },
            Ok(r) => {
                first.get_or_insert(r.status().as_u16());
            }
            Err(e) => {
                let why = if e.is_timeout() { "逾時沒有回應" } else { "連不上" };
                return UrlCheck { state: UrlState::Unreachable, message: format!("公開網址{why}。請確認網址沒有打錯、Tunnel 或反向代理有開著。") };
            }
        }
    }
    UrlCheck {
        state: UrlState::Unsure,
        message: format!("公開網址有回應（{}），但還確認不了後面是不是 AITerm。第一次設定時這是正常的（AITerm 還沒開始收訊息）；請確認 Tunnel 或反向代理指向 AITerm 的收訊埠。", first.unwrap_or_default()),
    }
}

#[derive(Debug, serde::Serialize)]
pub struct ReadyItem {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, serde::Serialize)]
pub struct Preflight {
    pub ai: ReadyItem,
    pub browser: ReadyItem,
}

/// 開始前的檢查：AI 供應商設定好了沒、瀏覽器元件啟不啟動得了。
#[tauri::command]
pub async fn autosetup_preflight(systems: State<'_, Arc<SystemsState>>, router: State<'_, crate::ai::router::AiRouter>) -> Result<Preflight, String> {
    let item = |r: Result<(), String>| match r {
        Ok(()) => ReadyItem { ok: true, message: String::new() },
        Err(message) => ReadyItem { ok: false, message },
    };
    let (ai, browser) = tokio::join!(router.resolve(), systems.catalog());
    Ok(Preflight { ai: item(ai.map(|_| ()).map_err(|e| e.to_string())), browser: item(browser.map(|_| ())) })
}

#[tauri::command]
pub async fn autosetup_check_url(platform: Platform, public_url: String) -> Result<UrlCheck, String> {
    check_public_url(&public_url)?;
    Ok(check_url(platform, &public_url).await)
}

/// 開始（或續做）一次自動設定。同一個目標已經在跑就直接回傳它的狀態。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn autosetup_start(
    app: AppHandle,
    platform: Platform,
    line: Option<LineOptions>,
    teams: Option<TeamsOptions>,
    resume: bool,
    state: State<'_, AutoSetupState>,
    systems: State<'_, Arc<SystemsState>>,
    router: State<'_, crate::ai::router::AiRouter>,
    rs: State<'_, Arc<RemoteState>>,
) -> Result<View, String> {
    ensure_allowed(&rs)?;
    let (target, steps, public_url, mut facts) = match platform {
        Platform::Line => {
            let o = line.clone().ok_or("缺少 LINE 設定")?;
            check_public_url(&o.public_url)?;
            if let flows::LineMode::New { name, .. } = &o.mode {
                if name.trim().is_empty() {
                    return Err("請填新官方帳號的名稱".into());
                }
            }
            let mut f = BTreeMap::new();
            f.insert("webhook_url".to_string(), flows::line_webhook_url(&o));
            (o.channel.clone(), flows::line_steps(&o), o.public_url.clone(), f)
        }
        Platform::Teams => {
            let o = teams.clone().ok_or("缺少 Teams 設定")?;
            check_public_url(&o.public_url)?;
            if o.bot_name.trim().is_empty() || o.resource_group.trim().is_empty() {
                return Err("請填 Bot 名稱與資源群組".into());
            }
            let mut f = BTreeMap::new();
            f.insert("messaging_endpoint".to_string(), flows::teams_endpoint(&o));
            f.insert("display_name".to_string(), o.shown_name().to_string());
            let perms = flows::graph_permissions(o.features);
            if !perms.is_empty() {
                f.insert("graph_permissions".to_string(), perms.join(", "));
            }
            (o.bot.clone(), flows::teams_steps(&o), o.public_url.clone(), f)
        }
    };
    facts.insert("public_url".into(), public_url.trim_end_matches('/').into());
    let k = key(platform, &target);
    if let Some(s) = state.sessions.lock().get(&k) {
        if matches!(s.view().status, Status::Running | Status::Paused) {
            return Ok(s.view());
        }
    }
    let provider = router.resolve().await.map_err(|e| format!("還沒有可用的 AI 供應商：{e}"))?;

    let id = platform.system_id();
    let upload_dirs = if platform == Platform::Teams { vec![upload_dir().to_string_lossy().into_owned()] } else { vec![] };
    if platform == Platform::Teams {
        std::fs::create_dir_all(upload_dir()).ok();
    }
    systems.register_ephemeral(SystemConnection {
        id: id.into(),
        name: match platform { Platform::Line => "自動設定（LINE）".into(), Platform::Teams => "自動設定（Teams）".into() },
        start_url: platform.start_url().into(),
        allowed_hosts: platform.allowed_hosts(),
        mode: Mode::Autonomous,
        rules: vec![],
        enabled: true,
        model: None,
        upload_dirs,
        ..Default::default()
    });

    let path = progress_path(platform, &server_scope(&rs), &target);
    let previous: Option<Progress> = if resume { std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()) } else { None };
    if !resume {
        let _ = std::fs::remove_file(&path);
    }
    let emitter = app.clone();
    let on_change: Arc<dyn Fn(&View) + Send + Sync> = Arc::new(move |v: &View| {
        let _ = emitter.emit(STATE_EVENT, v);
    });
    // 續做時從第一次開始的時間算：中間已經收到的訊息也算數。
    let started_at = previous.as_ref().and_then(|p| p.started_at).unwrap_or_else(|| chrono::Utc::now().timestamp());
    let options = match platform {
        Platform::Line => serde_json::to_value(&line),
        Platform::Teams => serde_json::to_value(&teams),
    }
    .unwrap_or_default();
    let sink = AppSink { app: app.clone(), line, teams, started_at, url_warning: Default::default() };
    let session = Session::new(
        platform,
        target,
        steps,
        Arc::new(SysBrowser { st: systems.inner().clone(), id }),
        Arc::new(ProviderBrain(provider)),
        Arc::new(sink),
        on_change,
        Some(path),
        Timing::default(),
        facts,
    );
    session.set_meta(options, started_at);
    if let Some(p) = &previous {
        session.restore(p);
    }
    state.sessions.lock().insert(k, session.clone());
    let view = session.view();
    // 瀏覽器輸出檔可能含有畫面上的金鑰：開始前清掉上次的，結束（完成或取消）再清一次。
    let sys = systems.inner().clone();
    sys.clear_output(id);
    tauri::async_runtime::spawn(async move {
        session.run().await;
        sys.clear_output(id);
    });
    Ok(view)
}

fn session(state: &AutoSetupState, platform: Platform, target: &str) -> Result<Arc<Session>, String> {
    state.sessions.lock().get(&key(platform, target)).cloned().ok_or_else(|| "這個自動設定沒有在進行".into())
}

/// 目前的狀態；沒有在進行時回 None。`has_progress`：磁碟上有上次沒做完的進度（可以續做），`options` 是那次填的內容。
#[tauri::command]
pub fn autosetup_status(platform: Platform, target: String, state: State<'_, AutoSetupState>, rs: State<'_, Arc<RemoteState>>) -> Result<serde_json::Value, String> {
    let view = state.sessions.lock().get(&key(platform, &target)).map(|s| s.view());
    let saved: Option<Progress> = std::fs::read_to_string(progress_path(platform, &server_scope(&rs), &target)).ok().and_then(|s| serde_json::from_str(&s).ok()).filter(|p: &Progress| !p.finished());
    Ok(json!({ "view": view, "has_progress": saved.is_some(), "options": saved.map(|p| p.options) }))
}

/// 「我完成了」／「繼續」。
#[tauri::command]
pub fn autosetup_resume(platform: Platform, target: String, state: State<'_, AutoSetupState>) -> Result<(), String> {
    session(&state, platform, &target)?.control.resume();
    Ok(())
}

/// 「交給管理員，先往下做」／「先結束，之後再確認」。
#[tauri::command]
pub fn autosetup_hand_over(platform: Platform, target: String, state: State<'_, AutoSetupState>) -> Result<(), String> {
    let s = session(&state, platform, &target)?;
    if !s.view().pause.is_some_and(|p| p.can_hand_over) {
        return Err("這一步不能跳過".into());
    }
    s.control.hand_over();
    Ok(())
}

/// 「我來操作」。
#[tauri::command]
pub fn autosetup_take_over(platform: Platform, target: String, state: State<'_, AutoSetupState>) -> Result<(), String> {
    session(&state, platform, &target)?.control.take_over();
    Ok(())
}

/// 「交給 AI」。
#[tauri::command]
pub fn autosetup_hand_back(platform: Platform, target: String, state: State<'_, AutoSetupState>) -> Result<(), String> {
    session(&state, platform, &target)?.control.hand_back();
    Ok(())
}

#[tauri::command]
pub fn autosetup_cancel(platform: Platform, target: String, state: State<'_, AutoSetupState>) -> Result<(), String> {
    session(&state, platform, &target)?.control.cancel();
    Ok(())
}

/// 清除自動設定用的瀏覽器（關掉並刪除它的設定檔，含 LINE／Microsoft 的登入狀態）。
#[tauri::command]
pub async fn autosetup_clear_browser(platform: Platform, state: State<'_, AutoSetupState>, systems: State<'_, Arc<SystemsState>>) -> Result<(), String> {
    let busy = state.sessions.lock().iter().any(|(k, s)| k.starts_with(platform.system_id()) && matches!(s.view().status, Status::Running | Status::Paused));
    if busy {
        return Err("自動設定還在進行，請先取消".into());
    }
    let id = platform.system_id();
    systems.close(id).await;
    systems.clear_output(id);
    let dir = systems.profile_dir(id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("無法刪除瀏覽器資料：{e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 需要真的 Chrome 與 Playwright MCP：`cargo test -p app --lib -- --ignored real_browser_reads`。
    /// 驗證自動設定讀網址、讀元素資訊與值的格式（Playwright `browser_evaluate` 的輸出解析）真的對。
    #[tokio::test]
    #[ignore]
    async fn real_browser_reads_the_url_element_info_and_values() {
        use crate::autosetup::engine::{FOCUS_FN, INFO_FN, READ_FN, URL_FN};
        let (port, _) = crate::systems::testsite::fake_site().await;
        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(crate::config::ConfigStore::new_at(dir.path().join("config.json")));
        let st = Arc::new(SystemsState::with_pool(cfg, crate::systems::audit::open_in_memory().await));
        let id = "autosetup-real-browser-test";
        st.register_ephemeral(SystemConnection { id: id.into(), name: "t".into(), start_url: format!("http://127.0.0.1:{port}/"), allowed_hosts: vec!["127.0.0.1".into()], mode: Mode::Autonomous, enabled: true, ..Default::default() });
        st.clear_output(id); // 前幾次測試留下的
        let b = SysBrowser { st: st.clone(), id };
        let url = format!("http://127.0.0.1:{port}/");
        st.call(id, "sys_navigate", json!({"system": id, "url": url, "intent": "讀：開首頁"})).await.unwrap();
        let here = b.eval(None, URL_FN).await.unwrap().unwrap();
        assert!(here.starts_with(&url), "{here}");
        let snap = st.call(id, "sys_snapshot", json!({"system": id})).await.unwrap();
        let text = snap["content"].as_array().unwrap().iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
        let line = text.lines().find(|l| l.contains("button \"Save\"")).unwrap_or_else(|| panic!("{text}"));
        let r = line.split("[ref=").nth(1).unwrap().split(']').next().unwrap().to_string();
        let info: crate::autosetup::guard::ElementInfo = serde_json::from_str(&b.eval(Some(&r), INFO_FN).await.unwrap().unwrap()).unwrap();
        assert_eq!((info.tag.as_str(), info.text.as_str()), ("BUTTON", "Save"));
        assert_eq!(b.eval(Some(&r), READ_FN).await.unwrap().as_deref(), Some("Save"));
        let input = text.lines().find(|l| l.contains("textbox")).unwrap_or_else(|| panic!("{text}"));
        let ir = input.split("[ref=").nth(1).unwrap().split(']').next().unwrap().to_string();
        st.call(id, "sys_type", json!({"system": id, "target": ir, "text": "hello-123", "intent": "寫：測試"})).await.unwrap();
        assert_eq!(b.eval(Some(&ir), READ_FN).await.unwrap().as_deref(), Some("hello-123"));
        // 剛打完字，焦點在輸入框：按鍵前的檢查要讀得到它。
        let f: crate::autosetup::guard::ElementInfo = serde_json::from_str(&b.eval(None, FOCUS_FN).await.unwrap().unwrap()).unwrap();
        assert_eq!((f.tag.as_str(), f.text.starts_with("hello-123")), ("INPUT", true), "{f:?}");
        // 開關讀得到目前狀態（包含只用樣式畫、藏著 checkbox 的）。
        let add = r#"() => { document.body.insertAdjacentHTML('beforeend', '<label id=sw><input type=checkbox checked style="position:absolute;opacity:0"><span>Use webhook</span></label><button role=switch aria-checked=false>Auto reply</button>'); return 'ok'; }"#;
        b.eval(None, add).await.unwrap();
        let snap = st.call(id, "sys_snapshot", json!({"system": id})).await.unwrap();
        let text = snap["content"].as_array().unwrap().iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
        for (needle, on) in [("Use webhook", Some(true)), ("Auto reply", Some(false)), ("button \"Save\"", None)] {
            let line = text.lines().find(|l| l.contains(needle) && l.contains("[ref=")).unwrap_or_else(|| panic!("{needle}: {text}"));
            let r = line.split("[ref=").nth(1).unwrap().split(']').next().unwrap();
            let e: crate::autosetup::guard::ElementInfo = serde_json::from_str(&b.eval(Some(r), INFO_FN).await.unwrap().unwrap()).unwrap();
            assert_eq!(e.on, on, "{needle}: {line}");
        }
        // 頁面快照不能寫到磁碟（畫面上會有金鑰）。
        let out = st.output_dir(id);
        let pages: Vec<_> = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".yml")).collect();
        assert!(pages.is_empty(), "{pages:?}");
        st.close(id).await;
        let _ = std::fs::remove_dir_all(st.profile_dir(id));
        let _ = std::fs::remove_dir_all(out);
    }

    #[test]
    fn the_public_url_must_be_https() {
        assert!(check_public_url("").unwrap_err().contains("公開"));
        assert!(check_public_url("http://x.example.com").unwrap_err().contains("https"));
        assert!(check_public_url("https://x.example.com/").is_ok());
    }

    #[tokio::test]
    async fn the_url_check_tells_aiterm_apart_from_something_else_and_from_nothing() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let s = MockServer::start().await;
        // 只設定過 LINE：Teams 端點 404，但 LINE 端點是 AITerm。
        Mock::given(path("/line/webhook")).respond_with(ResponseTemplate::new(405)).mount(&s).await;
        assert_eq!(check_url(Platform::Teams, &format!("{}/", s.uri())).await.state, UrlState::Ok);
        let other = MockServer::start().await;
        let c = check_url(Platform::Teams, &other.uri()).await;
        assert_eq!(c.state, UrlState::Unsure);
        assert!(c.message.contains("404"), "{}", c.message);
        assert_eq!(check_url(Platform::Teams, "http://127.0.0.1:1").await.state, UrlState::Unreachable);
    }

    #[test]
    fn a_line_message_counts_from_the_start_and_an_old_server_is_not_waited_for() {
        let ch = |at| aiterm_intake_core::line_channels::ChannelStatus {
            id: "acme".into(), name: "a".into(), enabled: true, has_secret: true, has_token: true, path: "/".into(), listening: true,
            usage: Default::default(), outbox: vec![], top_chats: vec![], projects: vec![], projects_off: vec![], last_inbound_at: at,
        };
        assert_eq!(line_inbound(&[ch(0)], "acme", 100), Inbound::NotYet);
        assert_eq!(line_inbound(&[ch(99)], "acme", 100), Inbound::NotYet);
        assert_eq!(line_inbound(&[ch(100)], "acme", 100), Inbound::Got);
        assert_eq!(line_inbound(&[ch(-1)], "acme", 100), Inbound::Unknown);
        assert_eq!(line_inbound(&[], "acme", 100), Inbound::Unknown);
        assert!(not_listening("LINE", Some("埠被占用")).contains("埠被占用") && not_listening("LINE", None).contains("接收 LINE 問題"));
    }

    #[test]
    fn progress_files_are_per_platform_and_target_and_safe_to_name() {
        let a = progress_path(Platform::Line, "", "acme");
        let b = progress_path(Platform::Teams, "", "acme");
        assert_ne!(a, b);
        let on = |server| progress_path(Platform::Line, server, "acme");
        assert!(on("s1") != a && on("s1") != on("s2"), "每台 server 分開，本機沿用原本的檔名");
        assert!(a.ends_with("autosetup-line-acme.json"));
        assert!(progress_path(Platform::Line, "", "../x").file_name().unwrap().to_string_lossy().ends_with("autosetup-line-___x.json"));
    }
}
