//! 電腦操作工具的「定義與分派」，與傳輸方式無關：
//! MCP server（外部客戶端）與內建 Ask AI（虛擬 MCP 伺服器，不經 HTTP）共用同一個 [`execute`]。
//!
//! 內建 Ask AI 的 MCP client 只保留文字，所以影像在這邊會被換成一段說明。

use rmcp::schemars;
use serde_json::Value;

use super::backend::MouseButton;
use super::approval::{ApprovalKind, ApprovalRequest, Decision};
use super::{ClickTarget, ComputerService, ToolOutput};
use crate::config::types::ToolMode;
use crate::mcp::types::{decode_tool_name, encode_tool_name, McpToolInfo, McpToolResult};

/// 內建虛擬伺服器的 id／顯示名稱（工具名編碼成 `aiterm_computer__computer_click`）。
pub const BUILTIN_SERVER_ID: &str = "aiterm-computer";
pub const BUILTIN_SERVER_NAME: &str = "AITerm Computer Use";

/// 一批動作最多幾步：夠把「點搜尋欄 → 輸入 → 送出」做完，又不會變成失控的腳本。
pub const MAX_BATCH_STEPS: usize = 10;

/// 有電腦操作工具時附加到 Ask AI 系統提示詞的操作心法（弱一點的模型靠這個少走很多彎路）。
pub const PROMPT_HINT: &str = "Computer-use tips: (0) To launch an app or open a web page use computer_open_app / \
computer_open_url — NEVER write shell commands such as `open -a Safari ...`: shell commands are not executed in \
this chat, the user would have to click them manually. (1) Call computer_list_apps once to get exact app names. \
(2) To find a button or field, use computer_find with a word from its label — it is much cheaper than \
computer_snapshot. (3) Actions (click/type/key/scroll) already return the screen afterwards, so do not call \
snapshot again just to look. (4) When you know several steps in advance (click the search box, type, press \
return), send them together with computer_batch. (5) To replace a field's text use computer_type with \
replace=true; to clear it send cmd+a then delete (\"cmd\" means Ctrl on Windows/Linux). (6) Always read the result text to confirm the action \
really worked before telling the user it is done. (7) Element ids come from the latest snapshot/find/action \
result; if told an id is stale, use the ids from the newest result. (8) Some apps (Chromium/Qt, e.g. LINE) expose \
almost no accessibility info: when snapshot/find come back nearly empty, use computer_read_screen to read the \
on-screen text and computer_click_text to click it — never guess pixel coordinates blindly. (9) Icon-only buttons \
(no text, e.g. a phone icon) are invisible to OCR and accessibility: use computer_find_icons for the window region \
(\"top\" for a header) and computer_click_icon to click the Nth one — it always asks the user to confirm. \
Known layouts: LINE — to open a chat, click the search box (text \"以姓名搜尋\" / \"Search\"), type the name, then \
double-click the contact's name from the results with computer_click_text (index = the match in the results list, \
not the search box); in the chat header (region top), counting from the right, icon 1 = menu, 2 = notes, 3 = voice \
call (phone), 4 = search. After clicking, read the result text to confirm what happened.";

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerSnapshotArgs {
    /// App name or bundle id, as returned by `computer_list_apps`.
    pub app: String,
    /// How many levels of the accessibility tree to read (default 6, max 12).
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// Default true: omit empty layout containers and invisible elements (ids are unchanged).
    /// Set false to see every element.
    #[serde(default)]
    pub compact: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerFindArgs {
    /// App name or bundle id.
    pub app: String,
    /// Text to look for in element titles/roles (case-insensitive), e.g. "search" or "Send".
    #[serde(default)]
    pub query: Option<String>,
    /// Only elements with this accessibility role, e.g. "AXButton", "AXTextField".
    #[serde(default)]
    pub role: Option<String>,
    /// Maximum results (default 20, max 100).
    #[serde(default)]
    pub max_results: Option<usize>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerReadScreenArgs {
    /// App name or bundle id.
    pub app: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerClickTextArgs {
    /// App name or bundle id.
    pub app: String,
    /// The text to click, as it appears on screen (case-insensitive; an exact match is preferred over a partial one).
    pub text: String,
    /// When several places match, which one (1-based, top-to-bottom, left-to-right).
    #[serde(default)]
    pub index: Option<usize>,
    /// "left" (default) or "right".
    #[serde(default)]
    pub button: Option<String>,
    /// Double-click.
    #[serde(default)]
    pub double: Option<bool>,
    /// Default true: append the resulting screen to the reply. Set false to skip it.
    #[serde(default)]
    pub observe: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerOpenAppArgs {
    /// App name as shown in the Applications folder / Dock, e.g. "Safari", "LINE", "Notes".
    pub app: String,
    /// Default true: append the resulting screen to the reply. Set false to skip it.
    #[serde(default)]
    pub observe: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerOpenUrlArgs {
    /// A full http:// or https:// URL. Other schemes are refused.
    pub url: String,
    /// Open it in this app (e.g. "Safari"); omit to use the default browser.
    #[serde(default)]
    pub app: Option<String>,
    /// Default true: append the resulting screen to the reply (only when `app` is given).
    #[serde(default)]
    pub observe: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerFindIconsArgs {
    /// App name or bundle id.
    pub app: String,
    /// Where in the window to look: "top" (header/toolbar, default), "bottom", "left", "right" or "all".
    #[serde(default)]
    pub region: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerClickIconArgs {
    /// App name or bundle id.
    pub app: String,
    /// Where in the window: "top" (default), "bottom", "left", "right" or "all".
    #[serde(default)]
    pub region: Option<String>,
    /// Which icon, 1-based, counted in the order shown by computer_find_icons.
    pub index: usize,
    /// "left" (default) or "right": which end to count from.
    #[serde(default)]
    pub from: Option<String>,
    /// Double-click.
    #[serde(default)]
    pub double: Option<bool>,
    /// Default true: append the resulting screen to the reply. Set false to skip it.
    #[serde(default)]
    pub observe: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerScreenshotArgs {
    /// App name or bundle id. Omit to capture the whole main screen.
    #[serde(default)]
    pub app: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerClickArgs {
    /// App name or bundle id, as returned by `computer_list_apps`.
    pub app: String,
    /// Element id from the latest `computer_snapshot`/`computer_find` (e.g. "0.3.1"). Preferred over x/y.
    #[serde(default)]
    pub element: Option<String>,
    /// Screen x coordinate (use with y when no element id is available).
    #[serde(default)]
    pub x: Option<f64>,
    /// Screen y coordinate.
    #[serde(default)]
    pub y: Option<f64>,
    /// "left" (default) or "right".
    #[serde(default)]
    pub button: Option<String>,
    /// Double-click.
    #[serde(default)]
    pub double: Option<bool>,
    /// Default true: append the resulting screen to the reply. Set false to skip it.
    #[serde(default)]
    pub observe: Option<bool>,
}

impl ComputerClickArgs {
    pub fn into_parts(self) -> Result<(String, ClickTarget, MouseButton, bool), String> {
        let target = match (self.element, self.x, self.y) {
            (Some(id), _, _) => ClickTarget::Element(id),
            (None, Some(x), Some(y)) => ClickTarget::Point(x, y),
            _ => return Err("請提供 element，或同時提供 x 與 y".to_string()),
        };
        let button = match self.button.as_deref() {
            None | Some("left") => MouseButton::Left,
            Some("right") => MouseButton::Right,
            Some(other) => return Err(format!("button 只能是 left 或 right，收到「{other}」")),
        };
        Ok((self.app, target, button, self.double.unwrap_or(false)))
    }
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerTypeArgs {
    /// App name or bundle id.
    pub app: String,
    /// Text to type into the focused field.
    pub text: String,
    /// Optional element id (from `computer_snapshot`) to focus before typing.
    #[serde(default)]
    pub element: Option<String>,
    /// If true, select all existing text first so the typed text REPLACES it
    /// (use this to overwrite or clear-and-fill a field).
    #[serde(default)]
    pub replace: Option<bool>,
    /// Default true: append the resulting screen to the reply. Set false to skip it.
    #[serde(default)]
    pub observe: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerKeyArgs {
    /// App name or bundle id.
    pub app: String,
    /// Key or combo, e.g. "return", "cmd+s", "cmd+shift+left".
    pub key: String,
    /// Default true: append the resulting screen to the reply. Set false to skip it.
    #[serde(default)]
    pub observe: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerScrollArgs {
    /// App name or bundle id.
    pub app: String,
    /// Horizontal scroll in lines (positive = right).
    #[serde(default)]
    pub dx: Option<i32>,
    /// Vertical scroll in lines (positive = up).
    #[serde(default)]
    pub dy: Option<i32>,
    /// Optional screen x to scroll at.
    #[serde(default)]
    pub x: Option<f64>,
    /// Optional screen y to scroll at.
    #[serde(default)]
    pub y: Option<f64>,
    /// Default true: append the resulting screen to the reply. Set false to skip it.
    #[serde(default)]
    pub observe: Option<bool>,
}

impl ComputerScrollArgs {
    pub fn at(&self) -> Option<(f64, f64)> {
        match (self.x, self.y) {
            (Some(x), Some(y)) => Some((x, y)),
            _ => None,
        }
    }
}

/// `computer_batch` 的一步。`action` 決定要填哪些欄位：
/// click(element 或 x+y，可選 button/double)、type(text，可選 element/replace)、
/// key(key)、scroll(dx/dy，可選 x/y)。
#[derive(Debug, Clone, serde::Deserialize, schemars::JsonSchema)]
pub struct BatchStep {
    /// "click", "click_text", "click_icon", "type", "key" or "scroll".
    pub action: String,
    #[serde(default)]
    pub element: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub button: Option<String>,
    #[serde(default)]
    pub double: Option<bool>,
    /// For "type".
    #[serde(default)]
    pub text: Option<String>,
    /// For "type": select all first so the text replaces the existing content.
    #[serde(default)]
    pub replace: Option<bool>,
    /// For "click_text": which match when several (1-based). For "click_icon": which icon (1-based).
    #[serde(default)]
    pub index: Option<usize>,
    /// For "click_icon": "top" (default), "bottom", "left", "right" or "all".
    #[serde(default)]
    pub region: Option<String>,
    /// For "click_icon": "left" (default) or "right" — which end to count from.
    #[serde(default)]
    pub from: Option<String>,
    /// For "key", e.g. "return" or "cmd+a".
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub dx: Option<i32>,
    #[serde(default)]
    pub dy: Option<i32>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ComputerBatchArgs {
    /// App name or bundle id.
    pub app: String,
    /// Up to 10 steps, run in order; stops at the first failure. Every step still goes through the same
    /// permission and confirmation checks as a single call. Element ids must come from the latest result;
    /// if a step changes the UI so that later ids go stale, use computer_find between batches instead.
    pub steps: Vec<BatchStep>,
    /// Default true: append the final screen to the reply.
    #[serde(default)]
    pub observe: Option<bool>,
}

/// 一次工具呼叫。MCP server 與 Ask AI 都先轉成它，再交給 [`execute`]。
pub enum Call {
    ListApps,
    Snapshot(ComputerSnapshotArgs),
    Find(ComputerFindArgs),
    ReadScreen(ComputerReadScreenArgs),
    ClickText(ComputerClickTextArgs),
    OpenApp(ComputerOpenAppArgs),
    OpenUrl(ComputerOpenUrlArgs),
    FindIcons(ComputerFindIconsArgs),
    ClickIcon(ComputerClickIconArgs),
    Screenshot(ComputerScreenshotArgs),
    Click(ComputerClickArgs),
    Type(ComputerTypeArgs),
    Key(ComputerKeyArgs),
    Scroll(ComputerScrollArgs),
    Batch(ComputerBatchArgs),
}

/// 動作成功後，依 `observe`（預設 true）附上畫面現況；失敗的動作不附。
async fn with_observation(
    service: &ComputerService,
    app: &str,
    observe: Option<bool>,
    r: Result<ToolOutput, String>,
) -> Result<ToolOutput, String> {
    match r {
        Ok(ToolOutput::Text(text)) if observe.unwrap_or(true) => match service.observe(app).await {
            Some(screen) => Ok(ToolOutput::Text(format!("{text}\n\n畫面現況：\n{screen}"))),
            None => Ok(ToolOutput::Text(text)),
        },
        other => other,
    }
}

fn first_line(out: &ToolOutput) -> String {
    match out {
        ToolOutput::Text(t) => t.lines().next().unwrap_or("").to_string(),
        ToolOutput::Image { text, .. } => text.clone(),
    }
}

fn need<T>(v: Option<T>, step: usize, field: &str, action: &str) -> Result<T, String> {
    v.ok_or_else(|| format!("步驟 {step}：「{action}」需要欄位 {field}"))
}

/// 批次執行前先驗證每一步的形狀：任何一步有問題，整批都不動手。
fn validate_batch(steps: &[BatchStep]) -> Result<(), String> {
    if steps.is_empty() {
        return Err("steps 至少要有一步".to_string());
    }
    if steps.len() > MAX_BATCH_STEPS {
        return Err(format!("一批最多 {MAX_BATCH_STEPS} 步，收到 {} 步；請拆成多批", steps.len()));
    }
    for (i, s) in steps.iter().enumerate() {
        let n = i + 1;
        match s.action.as_str() {
            "click" => {
                if s.element.is_none() && !(s.x.is_some() && s.y.is_some()) {
                    return Err(format!("步驟 {n}：「click」需要 element，或同時需要 x 與 y"));
                }
            }
            "click_text" => {
                need(s.text.as_ref(), n, "text", "click_text")?;
            }
            "click_icon" => {
                need(s.index, n, "index", "click_icon")?;
                if let Some(f) = s.from.as_deref() {
                    if !matches!(f, "left" | "right") {
                        return Err(format!("步驟 {n}：from 只能是 left 或 right，收到「{f}」"));
                    }
                }
            }
            "type" => {
                need(s.text.as_ref(), n, "text", "type")?;
            }
            "key" => {
                need(s.key.as_ref(), n, "key", "key")?;
            }
            "scroll" => {}
            other => return Err(format!("步驟 {n}：未知的動作「{other}」（可用：click、click_text、click_icon、type、key、scroll）")),
        }
    }
    Ok(())
}

async fn run_batch(service: &ComputerService, a: ComputerBatchArgs) -> Result<ToolOutput, String> {
    validate_batch(&a.steps)?;
    let total = a.steps.len();
    let mut lines: Vec<String> = Vec::new();
    for (i, s) in a.steps.iter().enumerate() {
        let n = i + 1;
        if i > 0 {
            let d = service.settle();
            if !d.is_zero() {
                tokio::time::sleep(d).await; // 讓上一步的 UI 反應完再做下一步
            }
        }
        let result = match s.action.as_str() {
            "click" => {
                let args = ComputerClickArgs {
                    app: a.app.clone(),
                    element: s.element.clone(),
                    x: s.x,
                    y: s.y,
                    button: s.button.clone(),
                    double: s.double,
                    observe: Some(false),
                };
                match args.into_parts() {
                    Ok((app, target, button, double)) => service.click(&app, target, button, double).await,
                    Err(e) => Err(e),
                }
            }
            "click_text" => {
                let button = match s.button.as_deref() {
                    None | Some("left") => Ok(MouseButton::Left),
                    Some("right") => Ok(MouseButton::Right),
                    Some(other) => Err(format!("button 只能是 left 或 right，收到「{other}」")),
                };
                match button {
                    Ok(b) => {
                        service
                            .click_text(&a.app, s.text.as_deref().unwrap_or(""), s.index, b, s.double.unwrap_or(false))
                            .await
                    }
                    Err(e) => Err(e),
                }
            }
            "click_icon" => {
                service
                    .click_icon(
                        &a.app,
                        s.region.as_deref().unwrap_or("top"),
                        s.index.unwrap_or(0),
                        s.from.as_deref() == Some("right"),
                        s.double.unwrap_or(false),
                    )
                    .await
            }
            "type" => {
                service
                    .type_text(&a.app, s.text.as_deref().unwrap_or(""), s.element.as_deref(), s.replace.unwrap_or(false))
                    .await
            }
            "key" => service.key(&a.app, s.key.as_deref().unwrap_or("")).await,
            _ => {
                let at = match (s.x, s.y) {
                    (Some(x), Some(y)) => Some((x, y)),
                    _ => None,
                };
                service.scroll(&a.app, s.dx.unwrap_or(0), s.dy.unwrap_or(0), at).await
            }
        };
        match result {
            Ok(out) => lines.push(format!("步驟 {n}/{total} {}：{}", s.action, first_line(&out))),
            Err(e) => {
                lines.push(format!("步驟 {n} 失敗（{}）：{e}", s.action));
                return Err(lines.join("\n"));
            }
        }
    }
    with_observation(service, &a.app, a.observe, Ok(ToolOutput::Text(lines.join("\n")))).await
}

/// 所有入口的唯一執行點：授權、危險確認、稽核都在 `ComputerService` 裡。
pub async fn execute(service: &ComputerService, call: Call) -> Result<ToolOutput, String> {
    match call {
        Call::ListApps => service.list_apps().await,
        Call::Snapshot(a) => service.snapshot_opts(&a.app, a.max_depth, a.compact.unwrap_or(true)).await,
        Call::Find(a) => {
            service
                .find(&a.app, a.query.as_deref().unwrap_or(""), a.role.as_deref(), a.max_results.unwrap_or(20))
                .await
        }
        Call::ReadScreen(a) => service.read_screen(&a.app).await,
        Call::ClickText(a) => {
            let button = match a.button.as_deref() {
                None | Some("left") => MouseButton::Left,
                Some("right") => MouseButton::Right,
                Some(other) => return Err(format!("button 只能是 left 或 right，收到「{other}」")),
            };
            let r = service.click_text(&a.app, &a.text, a.index, button, a.double.unwrap_or(false)).await;
            with_observation(service, &a.app, a.observe, r).await
        }
        Call::OpenApp(a) => {
            let r = service.open_app(&a.app).await;
            with_observation(service, &a.app, a.observe, r).await
        }
        Call::OpenUrl(a) => {
            let r = service.open_url(&a.url, a.app.as_deref()).await;
            match a.app.as_deref() {
                Some(app) => with_observation(service, app, a.observe, r).await,
                None => r,
            }
        }
        Call::FindIcons(a) => service.find_icons(&a.app, a.region.as_deref().unwrap_or("top")).await,
        Call::ClickIcon(a) => {
            let from_right = match a.from.as_deref() {
                None | Some("left") => false,
                Some("right") => true,
                Some(other) => return Err(format!("from 只能是 left 或 right，收到「{other}」")),
            };
            let r = service
                .click_icon(&a.app, a.region.as_deref().unwrap_or("top"), a.index, from_right, a.double.unwrap_or(false))
                .await;
            with_observation(service, &a.app, a.observe, r).await
        }
        Call::Screenshot(a) => service.screenshot(a.app.as_deref()).await,
        Call::Click(a) => {
            let observe = a.observe;
            let (app, target, button, double) = a.into_parts()?;
            let r = service.click(&app, target, button, double).await;
            with_observation(service, &app, observe, r).await
        }
        Call::Type(a) => {
            let r = service.type_text(&a.app, &a.text, a.element.as_deref(), a.replace.unwrap_or(false)).await;
            with_observation(service, &a.app, a.observe, r).await
        }
        Call::Key(a) => {
            let r = service.key(&a.app, &a.key).await;
            with_observation(service, &a.app, a.observe, r).await
        }
        Call::Scroll(a) => {
            let at = a.at();
            let r = service.scroll(&a.app, a.dx.unwrap_or(0), a.dy.unwrap_or(0), at).await;
            with_observation(service, &a.app, a.observe, r).await
        }
        Call::Batch(a) => run_batch(service, a).await,
    }
}

impl Call {
    /// 對應 MCP 工具名（`computer_click`…），模式設定與稽核都用這個名字。
    pub fn tool_name(&self) -> &'static str {
        match self {
            Call::ListApps => "computer_list_apps",
            Call::Snapshot(_) => "computer_snapshot",
            Call::Find(_) => "computer_find",
            Call::ReadScreen(_) => "computer_read_screen",
            Call::ClickText(_) => "computer_click_text",
            Call::OpenApp(_) => "computer_open_app",
            Call::OpenUrl(_) => "computer_open_url",
            Call::FindIcons(_) => "computer_find_icons",
            Call::ClickIcon(_) => "computer_click_icon",
            Call::Screenshot(_) => "computer_screenshot",
            Call::Click(_) => "computer_click",
            Call::Type(_) => "computer_type",
            Call::Key(_) => "computer_key",
            Call::Scroll(_) => "computer_scroll",
            Call::Batch(_) => "computer_batch",
        }
    }
}

/// 詢問用的摘要：(目標 App, 說明)。打字內容截短；`computer_batch` 列出每一步，使用者一次看全。
fn summarize(call: &Call) -> (String, String) {
    fn short(t: &str) -> String {
        let head: String = t.chars().take(200).collect();
        if t.chars().count() > 200 { format!("{head}…") } else { head }
    }
    fn step_line(i: usize, s: &BatchStep) -> String {
        let what = match s.action.as_str() {
            "click" => match (&s.element, s.x, s.y) {
                (Some(e), _, _) => format!("click 元件 {e}"),
                (None, Some(x), Some(y)) => format!("click 座標 ({x:.0},{y:.0})"),
                _ => "click".to_string(),
            },
            "click_text" => format!("click_text「{}」", short(s.text.as_deref().unwrap_or(""))),
            "click_icon" => format!(
                "click_icon {} #{}{}",
                s.region.as_deref().unwrap_or("top"),
                s.index.unwrap_or(0),
                if s.from.as_deref() == Some("right") { "（從右數）" } else { "" }
            ),
            "type" => format!("type「{}」", short(s.text.as_deref().unwrap_or(""))),
            "key" => format!("key {}", s.key.as_deref().unwrap_or("")),
            other => other.to_string(),
        };
        format!("{}. {what}", i + 1)
    }
    match call {
        Call::Click(a) => {
            let target = match (&a.element, a.x, a.y) {
                (Some(e), _, _) => format!("元件 {e}"),
                (None, Some(x), Some(y)) => format!("座標 ({x:.0},{y:.0})"),
                _ => "?".to_string(),
            };
            (a.app.clone(), format!("在 {} 點擊 {target}", a.app))
        }
        Call::ClickText(a) => (a.app.clone(), format!("在 {} 點擊文字「{}」", a.app, short(&a.text))),
        Call::ClickIcon(a) => (
            a.app.clone(),
            format!("在 {} 點擊 {} 區域第 {} 個圖示", a.app, a.region.as_deref().unwrap_or("top"), a.index),
        ),
        Call::Type(a) => (a.app.clone(), format!("在 {} 輸入「{}」", a.app, short(&a.text))),
        Call::Key(a) => (a.app.clone(), format!("在 {} 按鍵 {}", a.app, a.key)),
        Call::OpenApp(a) => (a.app.clone(), format!("開啟 App {}", a.app)),
        Call::OpenUrl(a) => (a.app.clone().unwrap_or_default(), format!("開啟網址 {}", short(&a.url))),
        Call::Batch(a) => {
            let lines: Vec<String> = a.steps.iter().enumerate().map(|(i, s)| step_line(i, s)).collect();
            (a.app.clone(), format!("在 {} 依序執行 {} 步：{}", a.app, a.steps.len(), lines.join("；")))
        }
        _ => (String::new(), call.tool_name().to_string()),
    }
}

/// 依有效模式執行。低風險工具只認 `Disabled`，其餘一律視為 Standard（防止設定被寫成 auto 時放寬）。
/// - `Disabled`：回錯。
/// - `AlwaysConfirm`：總開關開著才問；每次呼叫問一次（批次也只問一次），拒絕就不執行。
/// - `Auto`：略過首次授權與破壞性確認（在 `ComputerService` 內以 task-local 判斷，併發呼叫互不影響）。
///
/// 不可操作 AITerm 自己的視窗、密碼欄位不回傳等底線與模式無關，照舊在 `ComputerService` 內執行。
pub async fn execute_with_mode(service: &ComputerService, call: Call, mode: ToolMode) -> Result<ToolOutput, String> {
    let tool = call.tool_name();
    let mode = if mode != ToolMode::Disabled && crate::mcp_server::modes::danger(tool) == crate::mcp_server::modes::Danger::Low {
        ToolMode::Standard
    } else {
        mode
    };
    let tag = format!("mode={}", super::mode_label(mode));
    match mode {
        ToolMode::Disabled => {
            let e = format!("工具 {tool} 已被停用。可到 AITerm 設定頁的「MCP 工具」調整它的執行模式。");
            service.audit().append(tool, "", &tag, &format!("error: {e}"));
            return Err(e);
        }
        ToolMode::AlwaysConfirm => {
            service.require_enabled()?;
            let (app, summary) = summarize(&call);
            let req = ApprovalRequest {
                kind: ApprovalKind::Tool,
                app: "MCP".to_string(),
                action: tool.to_string(),
                detail: summary,
            };
            if service.approver.ask(&req).await == Decision::Deny {
                service.audit().append(tool, &app, &tag, "denied");
                return Err(format!("使用者拒絕了工具 {tool} 的這次呼叫（或沒有可以詢問使用者的介面、逾時）。"));
            }
        }
        ToolMode::Standard | ToolMode::Auto => {}
    }
    super::with_tool_mode(mode, execute(service, call)).await
}

/// 兩個對外呼叫端（外部 MCP 與內建 Ask AI）共用：有效模式取自 `mcp_tool_server` 設定。
pub async fn execute_configured(service: &ComputerService, call: Call) -> Result<ToolOutput, String> {
    let mode = crate::mcp_server::modes::mode_for(&service.config.get().mcp_tool_server, call.tool_name());
    execute_with_mode(service, call, mode).await
}

const NO_ARGS: &str = r#"{"type":"object","properties":{}}"#;

fn schema<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or_else(|_| serde_json::from_str(NO_ARGS).unwrap())
}

/// 內建虛擬伺服器提供的工具（已套用 `aiterm_computer__` 前綴）。
pub fn tool_infos() -> Vec<McpToolInfo> {
    let mk = |name: &str, description: &str, input_schema: Value| McpToolInfo {
        server_id: BUILTIN_SERVER_ID.to_string(),
        server_name: BUILTIN_SERVER_NAME.to_string(),
        name: encode_tool_name(BUILTIN_SERVER_ID, name),
        description: description.to_string(),
        input_schema,
    };
    vec![
        mk(
            "computer_list_apps",
            "List the desktop apps with visible windows that can be controlled (name, bundle id, pid, frontmost). Call this first to get exact app names.",
            serde_json::from_str(NO_ARGS).unwrap(),
        ),
        mk(
            "computer_snapshot",
            "Read an app's UI as an accessibility tree: one line per element with an id (e.g. 0.3.1), role, title and frame. Prefer computer_find when you know what you are looking for. The user is asked to approve the first use of each app.",
            schema::<ComputerSnapshotArgs>(),
        ),
        mk(
            "computer_find",
            "Find elements in an app by text (title/role) or role and get their ids directly — much cheaper than a full snapshot. Example: query=\"search\", or role=\"AXTextField\". The returned ids can be used immediately with computer_click / computer_type.",
            schema::<ComputerFindArgs>(),
        ),
        mk(
            "computer_read_screen",
            "Read the text visible on screen in an app's front window (OCR) with the position of each piece of text. Use this for apps that expose no accessibility info (Chromium/Qt apps such as LINE), where snapshot/find come back almost empty. Then click with computer_click_text.",
            schema::<ComputerReadScreenArgs>(),
        ),
        mk(
            "computer_click_text",
            "Find a piece of text on screen (OCR) and click its centre — the way to click things in apps without accessibility info (e.g. a contact name or a search box placeholder in LINE). If several places match, pass index. The reply includes the resulting screen text.",
            schema::<ComputerClickTextArgs>(),
        ),
        mk(
            "computer_open_app",
            "Launch an app by name (or bring it to the front) — e.g. \"Safari\", \"LINE\". Use this instead of writing a shell command: shell commands in this chat are NOT executed. The user is asked to approve the app the first time.",
            schema::<ComputerOpenAppArgs>(),
        ),
        mk(
            "computer_open_url",
            "Open an http/https web page in the default browser or in a named app (e.g. Safari). Other URL schemes are refused. Use this instead of `open -a Safari <url>` shell commands, which are NOT executed in this chat.",
            schema::<ComputerOpenUrlArgs>(),
        ),
        mk(
            "computer_find_icons",
            "List the icon-only buttons (glyphs with no text and no accessibility info, e.g. the phone/search icons in a chat header) in a region of the app window, left to right, with their positions. It cannot tell what each icon means — use the app's known layout. Then click one with computer_click_icon.",
            schema::<ComputerFindIconsArgs>(),
        ),
        mk(
            "computer_click_icon",
            "Click the Nth icon-only button in a window region (index 1-based; from=\"right\" counts from the right end). Always asks the user to confirm, because an unlabelled icon's purpose cannot be verified. The reply includes the resulting screen text.",
            schema::<ComputerClickIconArgs>(),
        ),
        mk(
            "computer_screenshot",
            "Take a screenshot of an app window. In this chat the image itself cannot be shown to you — only its size is returned — so prefer computer_find / computer_snapshot to see what is on screen.",
            schema::<ComputerScreenshotArgs>(),
        ),
        mk(
            "computer_click",
            "Click an element (by id from the latest snapshot/find/action result) or a screen coordinate. The reply includes the resulting screen, so you usually do not need another snapshot. Clicking something labelled like Delete/Send/Pay always asks the user for confirmation first.",
            schema::<ComputerClickArgs>(),
        ),
        mk(
            "computer_type",
            "Type text into an app. Pass an element id to focus a field first; otherwise the text goes to whatever has focus. Set replace=true to overwrite the field's existing text. The reply reports the field's current content and the resulting screen — check it.",
            schema::<ComputerTypeArgs>(),
        ),
        mk(
            "computer_key",
            "Press ONE key or combination in an app, e.g. \"return\", \"escape\", \"cmd+s\", \"cmd+a\" (\"cmd\" is Command on macOS and Ctrl on Windows/Linux). To clear a field send \"cmd+a\" then \"delete\" (a bare \"delete\" removes one character). The reply reports the field's current content and the resulting screen. Cmd+Delete always asks the user for confirmation.",
            schema::<ComputerKeyArgs>(),
        ),
        mk(
            "computer_scroll",
            "Scroll in an app by lines (dy positive = up, dx positive = right). The reply includes the resulting screen.",
            schema::<ComputerScrollArgs>(),
        ),
        mk(
            "computer_batch",
            "Run up to 10 click/click_text/type/key/scroll steps in order in ONE call and get the final screen back — use it when you already know the sequence (e.g. click the search box, type a name, press return). Stops at the first failure and reports progress. Every step still goes through the usual permission and confirmation checks.",
            schema::<ComputerBatchArgs>(),
        ),
    ]
}

/// 若 `encoded_name` 屬於內建虛擬伺服器，回傳原始工具名（`computer_click`…）。
pub fn builtin_tool_name(encoded_name: &str) -> Option<&str> {
    let (server, tool) = decode_tool_name(encoded_name)?;
    let wanted = encode_tool_name(BUILTIN_SERVER_ID, "");
    (format!("{server}__") == wanted).then_some(tool)
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("參數錯誤：{e}"))
}

fn to_result(r: Result<ToolOutput, String>) -> McpToolResult {
    match r {
        Ok(ToolOutput::Text(content)) => McpToolResult { content, is_error: false },
        Ok(ToolOutput::Image { png, text }) => McpToolResult {
            content: format!(
                "{text}\n（影像 {} KB 已截取，但這個對話看不到影像；請改用 computer_find 或 computer_snapshot 讀畫面元件。）",
                png.len() / 1024
            ),
            is_error: false,
        },
        Err(content) => McpToolResult { content, is_error: true },
    }
}

/// Ask AI 的入口：把工具名與 JSON 參數轉成 [`Call`] 並執行。錯誤一律包成 `is_error` 的結果，
/// 讓模型讀得到原因（授權被拒、權限缺少、參數錯誤…）。
pub async fn call(service: &ComputerService, tool: &str, args: Value) -> McpToolResult {
    call_inner(service, tool, args, false).await
}

/// 內建 Ask AI 對外的入口：同 [`call`]，但有效模式取自設定。
pub async fn call_configured(service: &ComputerService, tool: &str, args: Value) -> McpToolResult {
    call_inner(service, tool, args, true).await
}

async fn call_inner(service: &ComputerService, tool: &str, args: Value, configured: bool) -> McpToolResult {
    let r: Result<ToolOutput, String> = async {
        let call = match tool {
            "computer_list_apps" => Call::ListApps,
            "computer_snapshot" => Call::Snapshot(parse(args)?),
            "computer_find" => Call::Find(parse(args)?),
            "computer_read_screen" => Call::ReadScreen(parse(args)?),
            "computer_click_text" => Call::ClickText(parse(args)?),
            "computer_open_app" => Call::OpenApp(parse(args)?),
            "computer_open_url" => Call::OpenUrl(parse(args)?),
            "computer_find_icons" => Call::FindIcons(parse(args)?),
            "computer_click_icon" => Call::ClickIcon(parse(args)?),
            "computer_screenshot" => Call::Screenshot(parse(args)?),
            "computer_click" => Call::Click(parse(args)?),
            "computer_type" => Call::Type(parse(args)?),
            "computer_key" => Call::Key(parse(args)?),
            "computer_scroll" => Call::Scroll(parse(args)?),
            "computer_batch" => Call::Batch(parse(args)?),
            other => return Err(format!("未知的電腦操作工具「{other}」")),
        };
        if configured { execute_configured(service, call).await } else { execute(service, call).await }
    }
    .await;
    to_result(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_the_fifteen_tools_with_object_schemas_and_encoded_names() {
        let tools = tool_infos();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "aiterm_computer__computer_list_apps",
                "aiterm_computer__computer_snapshot",
                "aiterm_computer__computer_find",
                "aiterm_computer__computer_read_screen",
                "aiterm_computer__computer_click_text",
                "aiterm_computer__computer_open_app",
                "aiterm_computer__computer_open_url",
                "aiterm_computer__computer_find_icons",
                "aiterm_computer__computer_click_icon",
                "aiterm_computer__computer_screenshot",
                "aiterm_computer__computer_click",
                "aiterm_computer__computer_type",
                "aiterm_computer__computer_key",
                "aiterm_computer__computer_scroll",
                "aiterm_computer__computer_batch",
            ]
        );
        for t in &tools {
            assert_eq!(t.input_schema["type"], "object", "{}", t.name);
            assert_eq!(t.server_id, BUILTIN_SERVER_ID);
        }
        let click = tools.iter().find(|t| t.name.ends_with("computer_click")).unwrap();
        assert!(click.input_schema["required"].as_array().unwrap().iter().any(|v| v == "app"));
        let batch = tools.iter().find(|t| t.name.ends_with("computer_batch")).unwrap();
        assert!(batch.input_schema["required"].as_array().unwrap().iter().any(|v| v == "steps"));
    }

    #[test]
    fn builtin_name_detection_matches_only_our_prefix() {
        assert_eq!(builtin_tool_name("aiterm_computer__computer_click"), Some("computer_click"));
        assert_eq!(builtin_tool_name("filesystem__read_file"), None);
        assert_eq!(builtin_tool_name("aiterm_computer_x__computer_click"), None);
        assert_eq!(builtin_tool_name("noseparator"), None);
    }

    #[test]
    fn click_parts_validate_target_and_button() {
        let ok = |v: Value| parse::<ComputerClickArgs>(v).unwrap().into_parts();
        let (app, t, b, d) = ok(serde_json::json!({"app":"Notes","element":"0.1","double":true})).unwrap();
        assert_eq!((app.as_str(), b, d), ("Notes", MouseButton::Left, true));
        assert!(matches!(t, ClickTarget::Element(ref id) if id == "0.1"));
        assert!(matches!(ok(serde_json::json!({"app":"Notes","x":1,"y":2})).unwrap().1, ClickTarget::Point(..)));
        assert!(ok(serde_json::json!({"app":"Notes","x":1})).is_err());
        assert!(ok(serde_json::json!({"app":"Notes","element":"0","button":"middle"})).is_err());
    }

    #[test]
    fn image_output_becomes_text_the_chat_can_carry() {
        let r = to_result(Ok(ToolOutput::Image { png: vec![0; 4096], text: "截圖 10x10".into() }));
        assert!(!r.is_error);
        assert!(r.content.contains("截圖 10x10") && r.content.contains("computer_snapshot"));
        let e = to_result(Err("使用者拒絕".into()));
        assert!(e.is_error && e.content == "使用者拒絕");
    }

    #[test]
    fn scroll_position_needs_both_coordinates() {
        let a: ComputerScrollArgs = parse(serde_json::json!({"app":"x","x":5})).unwrap();
        assert_eq!(a.at(), None);
        let b: ComputerScrollArgs = parse(serde_json::json!({"app":"x","x":5,"y":6})).unwrap();
        assert_eq!(b.at(), Some((5.0, 6.0)));
    }

    #[test]
    fn the_prompt_hint_mentions_every_efficiency_tool() {
        assert!(PROMPT_HINT.contains("Ctrl on Windows/Linux"));
        for w in ["computer_find", "computer_batch", "replace=true", "cmd+a", "computer_read_screen", "computer_click_text", "computer_find_icons", "computer_click_icon", "computer_open_app", "computer_open_url"] {
            assert!(PROMPT_HINT.contains(w), "{w}");
        }
    }
}
