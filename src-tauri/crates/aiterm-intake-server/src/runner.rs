//! Server 自動處理題目：為每一題啟動一個 `claude -p` 子行程（非互動），結果變成草稿。
//!
//! - **唯讀**：只給讀檔與搜尋工具；外部客戶的題目、只診斷的管道、提問類題目一律這個模式。
//! - **可改檔案**：只對內部、可改檔案的管道、要改程式的題目。在隔離的 git worktree 與專屬分支裡改，
//!   做完 commit 並跑驗證，**永不自動合併**——要管理員在 AITerm 核准（見 `merge`）。
//!
//! 認證用 server 主機上 Claude Code 自己的登入；這裡不存也不讀任何 Claude 憑證。
use crate::state::AppState;
use aiterm_intake_core::classify::{self, Kind};
use aiterm_intake_core::config::{self, Handling};
use aiterm_intake_core::dispatcher;
use aiterm_intake_core::office_copies;
use aiterm_intake_core::reply_attach::{self, Gathered};
use aiterm_intake_core::store::{self, IntakeItem};
use aiterm_intake_core::verify;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub const SETTING_KEY: &str = "server_runner";
/// 自動處理時 server 在領取紀錄上的名字。
pub const WHO: &str = "server";
/// 多久掃一次有沒有可以自動處理的題目。
pub const TICK_EVERY: Duration = Duration::from_secs(10);
/// 被「有變動」通知喚醒後，等這麼久再掃（合併連續通知）。
const WAKE_DEBOUNCE: Duration = Duration::from_millis(300);
/// 處理中每隔多久向自己續約（租約 15 分鐘，留很大的餘裕）。
const HEARTBEAT_EVERY: Duration = Duration::from_secs(120);
/// 多久重新確認一次 claude 能不能用。
const AVAILABILITY_TTL: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RunnerSettings {
    /// Claude Code 執行檔；預設 `claude`（要在 server 的 PATH 上）。
    pub claude_path: String,
    /// 同時最多處理幾題。
    pub max_concurrent: usize,
    /// 每題最久執行幾秒（必須小於領取租約）。
    pub timeout_secs: u64,
    /// Claude Code 每題最多幾個回合。
    pub max_turns: u32,
}

impl Default for RunnerSettings {
    fn default() -> Self {
        Self { claude_path: "claude".into(), max_concurrent: 1, timeout_secs: 600, max_turns: 20 }
    }
}

impl RunnerSettings {
    pub fn validate(&self) -> Result<(), String> {
        if self.claude_path.trim().is_empty() {
            return Err("請填 Claude Code 的執行檔路徑".into());
        }
        if !(1..=8).contains(&self.max_concurrent) {
            return Err("同時處理的題數要在 1～8".into());
        }
        if !(30..=800).contains(&self.timeout_secs) {
            return Err("逾時要在 30～800 秒（必須小於 15 分鐘的領取租約）".into());
        }
        if !(1..=100).contains(&self.max_turns) {
            return Err("回合上限要在 1～100".into());
        }
        Ok(())
    }
}

pub async fn load(pool: &sqlx::SqlitePool) -> RunnerSettings {
    store::get_setting(pool, SETTING_KEY).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub async fn save(pool: &sqlx::SqlitePool, s: &RunnerSettings) -> Result<(), String> {
    s.validate()?;
    store::set_setting(pool, SETTING_KEY, &serde_json::to_string(s).map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())
}

/// claude 能不能用（最近一次檢查的結果）。
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct Availability {
    pub checked: bool,
    pub available: bool,
    pub version: Option<String>,
    pub error: Option<String>,
    /// 裝得好好的，但要有人在 server 上登入。
    #[serde(default)]
    pub login_needed: bool,
}

/// 需要登入時，多久自己再試一題看看（登入後沒人按「重新檢查」也會恢復）。
const LOGIN_RETRY: Duration = Duration::from_secs(10 * 60);
const LOGIN_HINT: &str = "server 上的 Claude Code 需要登入，題目與卡片先留在佇列。請在 server 主機用執行 server 的帳號執行 claude /login，再按「重新檢查」；沒按的話每 10 分鐘會自己再試一次。";

/// Claude Code 的錯誤是不是「要登入」（claude 2.1.358 實測：登出、憑證失效各一種說法）。
/// 只認執行 Claude Code 失敗的訊息：git 等其他步驟也會有驗證失敗，那不是同一件事。
pub fn needs_login(err: &str) -> bool {
    let low = err.to_lowercase();
    err.contains("Claude Code 失敗") && ["please run /login", "failed to authenticate", "invalid api key"].iter().any(|k| low.contains(k))
}

#[derive(Default)]
pub struct Runner {
    pub(crate) running: AtomicUsize,
    avail: parking_lot::Mutex<Option<(std::time::Instant, String, Availability)>>,
    task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 什麼時候發現需要登入的；有值的期間不領新的題目與卡片。
    login: parking_lot::Mutex<Option<std::time::Instant>>,
}

impl Runner {
    pub fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// Claude Code 需要登入：先不領新的工作。
    pub fn require_login(&self) {
        *self.login.lock() = Some(std::time::Instant::now());
    }
}

/// 執行 `claude --version` 確認能用。
pub async fn check_claude(path: &str) -> Availability {
    let run = Command::new(path).arg("--version").stdin(Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(Duration::from_secs(15), run).await {
        Err(_) => Availability { checked: true, available: false, version: None, error: Some("執行 claude --version 逾時".into()), ..Default::default() },
        Ok(Err(e)) => Availability { checked: true, available: false, version: None, error: Some(format!("找不到或無法執行 {path}：{e}")), ..Default::default() },
        Ok(Ok(o)) if o.status.success() => Availability { checked: true, available: true, version: Some(String::from_utf8_lossy(&o.stdout).trim().to_string()), error: None, ..Default::default() },
        Ok(Ok(o)) => Availability { checked: true, available: false, version: None, error: Some(format!("claude --version 失敗：{}", String::from_utf8_lossy(&o.stderr).trim().chars().take(200).collect::<String>())), ..Default::default() },
    }
}

/// 目前的可用狀態；`force` 或快取過期就重新檢查。
pub async fn availability(st: &AppState, force: bool) -> Availability {
    {
        let mut login = st.runner.login.lock();
        if !force && login.is_some_and(|at| at.elapsed() < LOGIN_RETRY) {
            return Availability { checked: true, error: Some(LOGIN_HINT.into()), login_needed: true, ..Default::default() };
        }
        *login = None;
    }
    let path = load(&st.pools.intake).await.claude_path;
    {
        let g = st.runner.avail.lock();
        if let Some((at, p, a)) = g.as_ref() {
            if !force && *p == path && at.elapsed() < AVAILABILITY_TTL {
                return a.clone();
            }
        }
    }
    let a = check_claude(&path).await;
    *st.runner.avail.lock() = Some((std::time::Instant::now(), path, a.clone()));
    a
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    ReadOnly,
    /// 可改檔案；`verify_command` 是唯一額外開放的指令（可為空）。
    Edit { verify_command: String },
    /// 驗收：開放 Bash 與（有的話）瀏覽器，但不給編輯工具；`deny` 是禁止清單（每條 `Bash(...)`）。
    /// `mcp_config` 是只含瀏覽器的 MCP 設定檔路徑（沒有 Node 就沒有）。
    Verify { deny: Vec<String>, browser: bool, mcp_config: Option<String> },
}

/// 子行程只拿到它需要的環境變數：不要把 server 的其他祕密環境帶進去。
fn minimal_env() -> Vec<(String, String)> {
    std::env::vars().filter(|(k, _)| env_passes(k)).collect()
}

/// Windows 的環境變數名稱不分大小寫（常見的是 `Path`、`SystemRoot`），而且 Claude Code（Bun）沒有
/// `SystemRoot` 連網路都不能用，沒有 `USERPROFILE` 找不到登入憑證，所以這幾個一定要帶。
fn env_passes(name: &str) -> bool {
    const WINDOWS: &[&str] = &[
        "PATH", "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "USERPROFILE", "USERNAME", "USERDOMAIN", "HOMEDRIVE", "HOMEPATH",
        "APPDATA", "LOCALAPPDATA", "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES", "ALLUSERSPROFILE",
        "TEMP", "TMP", "COMPUTERNAME", "OS", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS",
    ];
    matches!(name, "PATH" | "HOME" | "USER" | "LOGNAME" | "LANG" | "SHELL" | "TMPDIR" | "TZ" | "SSL_CERT_FILE" | "SSL_CERT_DIR")
        || name.starts_with("LC_")
        || name.starts_with("XDG_")
        || name.starts_with("ANTHROPIC_")
        || name.starts_with("CLAUDE_")
        || WINDOWS.contains(&name.to_ascii_uppercase().as_str())
}

/// 這次呼叫要不要保留對話：預設不留（`--no-session-persistence`）；
/// 要能中途接續的長任務（Coder 做卡片）用固定的對話 id，被打斷後下一次用 `--resume` 接回去。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SessionUse {
    #[default]
    None,
    /// 開一段新的對話並指定 id（`--session-id`；id 已經用過會被 Claude Code 拒絕）。
    New(String),
    /// 接續上次的對話（`--resume`）；找不到會失敗，見 `is_session_missing`。
    Resume(String),
}

/// `--resume` 找不到那段對話（對話檔被刪、換了機器）：這種失敗不是任務本身的問題，改開新的就好。
pub fn is_session_missing(err: &str) -> bool {
    err.contains("No conversation found")
}

/// 對話 id 要能安全當檔名與參數：只收 UUID 的字元與長度。
pub fn valid_session_id(id: &str) -> bool {
    id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// 刪掉磁碟上那段對話的檔案（`<Claude 設定資料夾>/projects/*/<id>.jsonl`）。
/// server 通常裝在使用者自己的桌面電腦上、用同一個帳號，不清的話每張卡都會在使用者平常的對話清單裡多一筆。
pub fn remove_session_file(id: &str) {
    if !valid_session_id(id) {
        return;
    }
    let base = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".claude")));
    let Some(projects) = base.map(|b| b.join("projects")) else { return };
    let Ok(dirs) = std::fs::read_dir(projects) else { return };
    for d in dirs.flatten() {
        let file = d.path().join(format!("{id}.jsonl"));
        if file.is_file() && std::fs::remove_file(&file).is_ok() {
            // 這張卡的 worktree 專屬的資料夾，空了就一起收掉（非空刪不掉，不會動到別的東西）。
            let _ = std::fs::remove_dir(d.path());
        }
    }
}

/// 殺掉上一個 server 行程留下的孤兒 Claude Code：server 被強制結束（當機、斷電、`kill -9`）時，
/// 它啟動的 `claude` 子行程不會跟著結束，還在改同一個 worktree；這時接續（`--resume`）會和它同時寫同一批檔案。
/// 靠命令列裡的對話 id（`--session-id <id>` 或 `--resume <id>`）認人，只動我們自己記過的對話；回傳殺掉幾個。
pub fn kill_orphans(session_ids: &[String]) -> usize {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    if session_ids.is_empty() {
        return 0;
    }
    let mut sys = System::new();
    // 預設不抓命令列；認人要靠它。
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
    let mut killed = 0;
    for p in sys.processes().values() {
        let cmd: Vec<String> = p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let ours = cmd.windows(2).any(|w| matches!(w[0].as_str(), "--session-id" | "--resume") && session_ids.iter().any(|id| *id == w[1]));
        if ours && p.pid().as_u32() != std::process::id() && p.kill() {
            killed += 1;
        }
    }
    killed
}

/// 組出 `claude -p` 的參數（提示詞走標準輸入，不放在參數裡）。
pub fn claude_args(s: &RunnerSettings, mode: &Mode, extra_dirs: &[String]) -> Vec<String> {
    claude_args_with(s, mode, extra_dirs, &SessionUse::None)
}

/// 一次執行額外附掛的東西：技能資料夾、MCP 設定、額外允許的工具、環境變數（資料庫技能用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attach {
    pub dirs: Vec<String>,
    pub mcp_configs: Vec<String>,
    /// 追加到 `--allowedTools` 的項目（例如 `mcp__aiterm-db`）。
    pub allow: Vec<String>,
    /// 追加到 `--disallowedTools` 的項目（例如第三方 MCP 伺服器 `deny` 模式排除的工具）。
    pub disallow: Vec<String>,
    pub env: Vec<(String, String)>,
    /// 唯讀模式下唯一可以寫入的資料夾（`reply_attach::outbox_rule` 的規則）；`None`＝完全不能寫。
    pub write_rule: Option<String>,
}

impl Attach {
    pub fn dirs(dirs: &[String]) -> Self {
        Self { dirs: dirs.to_vec(), ..Self::default() }
    }
}

pub fn claude_args_with(s: &RunnerSettings, mode: &Mode, extra_dirs: &[String], session: &SessionUse) -> Vec<String> {
    claude_args_attached(s, mode, &Attach::dirs(extra_dirs), session)
}

pub fn claude_args_attached(s: &RunnerSettings, mode: &Mode, attach: &Attach, session: &SessionUse) -> Vec<String> {
    let extra_dirs = &attach.dirs;
    let (mut allowed, mut disallowed) = match mode {
        // 禁止清單優先於允許清單：要放行單一資料夾，Edit／Write 就不能列在禁止清單裡；
        // `dontAsk` 下沒列進允許清單的位置仍然一律被擋（2026-12-16 以 claude 2.1.346 實測）。
        Mode::ReadOnly if attach.write_rule.is_some() => (format!("Read,Grep,Glob,{}", attach.write_rule.as_deref().unwrap_or_default()), "Bash,MultiEdit,NotebookEdit,WebFetch,WebSearch,Task".to_string()),
        Mode::ReadOnly => ("Read,Grep,Glob".to_string(), "Bash,Edit,Write,MultiEdit,NotebookEdit,WebFetch,WebSearch,Task".to_string()),
        Mode::Edit { verify_command } => {
            let mut a = "Read,Grep,Glob,Edit,Write,MultiEdit".to_string();
            let cmd = verify_command.trim();
            // 括號和逗號會把清單切成別的規則（例如變成放行所有指令）；結尾的 `:*` 是「開頭相同就放行」。
            // 這種指令不給 AI 自己跑，做完後 server 一樣會執行它來檢查。
            if !cmd.is_empty() && !cmd.contains(['(', ')', ',']) && !cmd.ends_with(":*") {
                a.push_str(&format!(",Bash({cmd})"));
            }
            (a, "WebFetch,WebSearch,NotebookEdit".to_string())
        }
        Mode::Verify { deny, browser, .. } => {
            let allowed = if *browser { "Read,Grep,Glob,Bash,mcp__playwright".to_string() } else { "Read,Grep,Glob,Bash".to_string() };
            let mut dis: Vec<String> = ["Edit", "Write", "MultiEdit", "NotebookEdit", "WebFetch", "WebSearch"].iter().map(|x| x.to_string()).collect();
            dis.extend(deny.iter().cloned());
            (allowed, dis.join(","))
        }
    };
    let mut args: Vec<String> = ["-p", "--output-format", "json"].iter().map(|x| x.to_string()).collect();
    match session {
        SessionUse::None => args.push("--no-session-persistence".into()),
        SessionUse::New(id) => args.extend(["--session-id".into(), id.clone()]),
        SessionUse::Resume(id) => args.extend(["--resume".into(), id.clone()]),
    }
    args.extend(["--permission-mode".into(), "dontAsk".into()]);
    for a in &attach.allow {
        allowed.push(',');
        allowed.push_str(a);
    }
    for d in &attach.disallow {
        disallowed.push(',');
        disallowed.push_str(d);
    }
    args.extend(["--max-turns".into(), s.max_turns.to_string(), "--allowedTools".into(), allowed, "--disallowedTools".into(), disallowed]);
    for d in extra_dirs {
        args.extend(["--add-dir".into(), d.clone()]);
    }
    let mut mcp: Vec<String> = Vec::new();
    if let Mode::Verify { mcp_config: Some(path), .. } = mode {
        mcp.push(path.clone());
    }
    mcp.extend(attach.mcp_configs.iter().cloned());
    for path in &mcp {
        args.extend(["--mcp-config".into(), path.clone()]);
    }
    // 一律嚴格：只載入上面明列的伺服器。否則工作資料夾的 `.mcp.json` 與 server 主機使用者設定裡的 MCP 伺服器會被載入，
    // Claude 看得到工具，但 `dontAsk` 下沒列進 `--allowedTools` 的都被擋（「工具看得到、呼叫被擋」）。
    args.push("--strict-mcp-config".into());
    args
}

/// 執行一次 `claude -p`，回傳最終回答的文字。逾時會終止子行程。
pub async fn exec_claude(s: &RunnerSettings, cwd: &Path, mode: &Mode, extra_dirs: &[String], prompt: &str) -> Result<String, String> {
    exec_claude_as(s, cwd, mode, extra_dirs, prompt, None).await
}

/// `--model` 的值要能安全放進參數：只收英數與 `. _ - [ ] :`，而且不能以 `-` 開頭（會被當成另一個旗標）。
pub fn valid_model(m: &str) -> bool {
    !m.is_empty() && m.len() <= 80 && !m.starts_with('-') && m.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '[' | ']' | ':'))
}

/// 同 `exec_claude`，可指定這次用的模型（Agent 設定的 `model`；空白或不合法就沿用預設）。
pub async fn exec_claude_as(s: &RunnerSettings, cwd: &Path, mode: &Mode, extra_dirs: &[String], prompt: &str, model: Option<&str>) -> Result<String, String> {
    exec_claude_session(s, cwd, mode, extra_dirs, prompt, model, &SessionUse::None).await
}

/// 同 `exec_claude_as`，另外可指定這次對話要不要保留、或接續上一段。
pub async fn exec_claude_session(s: &RunnerSettings, cwd: &Path, mode: &Mode, extra_dirs: &[String], prompt: &str, model: Option<&str>, session: &SessionUse) -> Result<String, String> {
    exec_claude_full(s, cwd, mode, extra_dirs, prompt, model, session).await.map(|r| r.text)
}

/// 一次 `claude -p` 的結果：最終回答，以及被權限規則（禁止清單）擋下的 Bash 命令。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClaudeRun {
    pub text: String,
    pub denied: Vec<String>,
    /// 被權限規則拒絕的所有工具名稱（不含參數）。
    pub denied_tools: Vec<String>,
}

/// 輸出裡被拒絕的 Bash 命令（`permission_denials` 裡 `tool_name` 是 Bash 的 `tool_input.command`）。
pub fn denied_commands(stdout: &str) -> Vec<String> {
    let t = stdout.trim();
    let Some(v) = serde_json::from_str::<serde_json::Value>(t).ok().or_else(|| serde_json::from_str(t.lines().last().unwrap_or("")).ok()) else { return Vec::new() };
    v["permission_denials"]
        .as_array()
        .map(|a| a.iter().filter(|d| d["tool_name"] == "Bash").filter_map(|d| d["tool_input"]["command"].as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// 輸出裡所有被權限規則拒絕的工具名稱（去重、保持出現順序）；只有名稱，不含參數（參數可能有機密）。
pub fn denied_tool_names(stdout: &str) -> Vec<String> {
    let t = stdout.trim();
    let Some(v) = serde_json::from_str::<serde_json::Value>(t).ok().or_else(|| serde_json::from_str(t.lines().last().unwrap_or("")).ok()) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for name in v["permission_denials"].as_array().into_iter().flatten().filter_map(|d| d["tool_name"].as_str()) {
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    out
}

pub async fn exec_claude_full(s: &RunnerSettings, cwd: &Path, mode: &Mode, extra_dirs: &[String], prompt: &str, model: Option<&str>, session: &SessionUse) -> Result<ClaudeRun, String> {
    exec_claude_attached(s, cwd, mode, &Attach::dirs(extra_dirs), prompt, model, session).await
}

/// 同 `exec_claude_full`，另外附掛 MCP 設定、額外允許的工具與環境變數。
pub async fn exec_claude_attached(s: &RunnerSettings, cwd: &Path, mode: &Mode, attach: &Attach, prompt: &str, model: Option<&str>, session: &SessionUse) -> Result<ClaudeRun, String> {
    let mut args = claude_args_attached(s, mode, attach, session);
    if let Some(m) = model.map(str::trim).filter(|m| valid_model(m)) {
        args.extend(["--model".to_string(), m.to_string()]);
    }
    let mut cmd = Command::new(&s.claude_path);
    cmd.args(args).current_dir(cwd).env_clear().envs(minimal_env()).envs(attach.env.iter().map(|(k, v)| (k.as_str(), v.as_str()))).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("無法啟動 {}：{e}", s.claude_path))?;
    let mut stdin = child.stdin.take().ok_or("無法開啟標準輸入")?;
    let prompt = prompt.to_string();
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(prompt.as_bytes()).await;
        let _ = stdin.shutdown().await;
    });
    let out = match tokio::time::timeout(Duration::from_secs(s.timeout_secs), child.wait_with_output()).await {
        Err(_) => {
            writer.abort();
            return Err(format!("處理逾時（超過 {} 秒），已終止", s.timeout_secs));
        }
        Ok(Err(e)) => return Err(format!("等待 Claude Code 失敗：{e}")),
        Ok(Ok(o)) => o,
    };
    let _ = writer.await;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let parsed = parse_output(&stdout);
    if !out.status.success() {
        // 標準輸出是空的時候，真正的原因在標準錯誤（例如 `--resume` 找不到對話只寫在 stderr）；不能只回「輸出不是預期的格式」把它吞掉。
        let stderr: String = String::from_utf8_lossy(&out.stderr).trim().chars().take(300).collect();
        let why = if stdout.trim().is_empty() && !stderr.is_empty() { stderr } else { parsed.err().unwrap_or(stderr) };
        return Err(format!("Claude Code 失敗（{}）：{why}", out.status));
    }
    let denied_tools = denied_tool_names(&stdout);
    if !denied_tools.is_empty() {
        // 診斷用：AI 回「沒有使用權限」時，這裡看得到實際被擋的是哪個工具（只有名稱）。
        log::warn!("Claude Code 拒絕了這些工具：{}", denied_tools.join(", "));
    }
    Ok(ClaudeRun { text: parsed?, denied: denied_commands(&stdout), denied_tools })
}

/// Claude Code 的錯誤是不是「額度或速率限制」（不是這張卡本身的問題，等一等就會好）。
/// 回傳該等到什麼時候（unix 秒）：錯誤裡帶了重置時間（`…limit reached|<unix 秒>`）就用它，否則等 20 分鐘。
pub fn quota_wait(err: &str, now: i64) -> Option<i64> {
    let low = err.to_lowercase();
    // 「429」要單獨成詞：提交雜湊、埠號、時間戳裡常含這三個字元，不能當成 HTTP 429。
    let http_429 = low.match_indices("429").any(|(i, m)| {
        let before = low[..i].chars().next_back();
        let after = low[i + m.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric()) && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    });
    let hit = http_429 || ["usage limit", "limit reached", "rate limit", "rate_limit", "too many requests", "quota", "overloaded"].iter().any(|k| low.contains(k));
    if !hit {
        return None;
    }
    // 形如「Claude AI usage limit reached|1760000000」。
    let stamp = err.split('|').skip(1).filter_map(|p| p.trim().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<i64>().ok()).find(|t| (1_000_000_000..10_000_000_000).contains(t));
    Some(match stamp {
        Some(t) if t > now => t.min(now + 12 * 3600) + 5, // 重置後多等幾秒；最多等 12 小時
        Some(_) => now + 60,                               // 時間已過：很快再試
        None => now + 20 * 60,
    })
}

/// 解析 `--output-format json` 的輸出：取 `result`；`is_error` 當錯誤。
pub fn parse_output(stdout: &str) -> Result<String, String> {
    let t = stdout.trim();
    let v: serde_json::Value = serde_json::from_str(t).or_else(|_| serde_json::from_str(t.lines().last().unwrap_or(""))).map_err(|_| format!("Claude Code 的輸出不是預期的格式：{}", t.chars().take(200).collect::<String>()))?;
    let text = v["result"].as_str().unwrap_or("").to_string();
    if v["is_error"].as_bool().unwrap_or(false) {
        return Err(if text.is_empty() { "Claude Code 回報錯誤".into() } else { text.chars().take(300).collect() });
    }
    if text.trim().is_empty() {
        return Err("Claude Code 沒有給出回答".into());
    }
    Ok(text)
}

pub(crate) async fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let o = Command::new("git")
        .args(["-c", "user.name=AITerm Server", "-c", "user.email=aiterm-server@localhost"])
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("無法執行 git：{e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    } else {
        Err(format!("git {} 失敗：{}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim().chars().take(300).collect::<String>()))
    }
}

/// 這題的 worktree 與分支。
pub fn worktree_path(st: &AppState, item_id: &str) -> PathBuf {
    st.data_dir.join("worktrees").join(item_id)
}

pub fn branch_name(item_id: &str) -> String {
    format!("intake/{}", item_id.chars().take(12).collect::<String>())
}

/// 移除 worktree 與分支（找不到就算了，不報錯）。
pub async fn discard(st: &AppState, work_dir: &Path, item_id: &str, branch: &str) {
    let wt = worktree_path(st, item_id);
    let _ = git(work_dir, &["worktree", "remove", "--force", &wt.to_string_lossy()]).await;
    let _ = std::fs::remove_dir_all(&wt);
    let _ = git(work_dir, &["worktree", "prune"]).await;
    let _ = git(work_dir, &["branch", "-D", branch]).await;
}

/// 把分支以 `--no-ff` 合併進 `work_dir` 目前的分支；衝突就中止，不留半套。成功後清掉 worktree 與分支。
pub async fn merge(st: &AppState, work_dir: &Path, item_id: &str, branch: &str, subject: &str) -> Result<(), String> {
    let msg = format!("合併問題處理：{}", subject.chars().take(60).collect::<String>());
    if let Err(e) = git(work_dir, &["merge", "--no-ff", "-m", &msg, branch]).await {
        let _ = git(work_dir, &["merge", "--abort"]).await;
        return Err(format!("合併失敗（已還原，什麼都沒有改）：{e}"));
    }
    discard(st, work_dir, item_id, branch).await;
    Ok(())
}

pub(crate) async fn project_work_dir(st: &AppState, project_id: &str) -> String {
    sqlx::query_scalar::<_, String>("SELECT work_dir FROM projects WHERE id = ?").bind(project_id).fetch_optional(&st.pools.server).await.ok().flatten().unwrap_or_default()
}

/// 這題要用哪個模式：外部客戶一律唯讀；可改檔案只給「內部、管道可改檔案、種類是要改程式」。
/// 沒標種類時問 server 的 AI 分類；沒設 AI 或分類失敗就保守用唯讀。
pub async fn decide_mode(st: &AppState, item: &IntakeItem, cfg: &config::Config) -> Mode {
    if item.sender_level != "internal" || cfg.handling(&item.source) != Handling::Edit {
        return Mode::ReadOnly;
    }
    let kind = match item.kind.as_deref() {
        Some("question") => Kind::Question,
        Some(_) => Kind::CodeChange,
        None => match classify::classify(st.ai.as_ref(), &item.subject, &item.body).await {
            Ok(k) => k,
            Err(_) => return Mode::ReadOnly,
        },
    };
    if kind == Kind::CodeChange {
        Mode::Edit { verify_command: cfg.verify_command.clone() }
    } else {
        Mode::ReadOnly
    }
}

/// 處理一題（已經領取）。不管成敗都會把題目交回（草稿或失敗），不會留在處理中。
async fn process(st: Arc<AppState>, item: IntakeItem) {
    let beat = {
        let (pool, id) = (st.pools.intake.clone(), item.id.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(HEARTBEAT_EVERY).await;
                if !matches!(store::renew_claim(&pool, &id, WHO, crate::db::now()).await, Ok(true)) {
                    break;
                }
            }
        })
    };
    let outcome = process_inner(&st, &item).await;
    beat.abort();
    let now = crate::db::now();
    let pool = &st.pools.intake;
    let mut send_reply = false;
    match outcome {
        Ok(done) => {
            let v = done.verification.as_ref().map(|(t, ok)| (t.as_str(), *ok));
            // 附件要在變成草稿之前就存好（畫面與自動寄出馬上會看）；租約已被收回就不存，免得混進別人的結果。
            let mut saved = Vec::new();
            if let Some(g) = &done.files {
                // 領取時間也要一樣：被放回後又由 server 自己重領，是另一輪。
                if store::get_item(pool, &item.id).await.ok().flatten().is_some_and(|i| i.status == store::RUNNING && i.claimed_by.as_deref() == Some(WHO) && i.claimed_at == item.claimed_at) {
                    saved = reply_attach::save(pool, &st.data_dir.join("attachments"), &item.id, g).await;
                }
            }
            // 分支與「待合併」要跟著變成草稿一起寫入（同一個 UPDATE），不然別人會看到「已完成卻沒有分支」。
            match store::finish_claim_with_branch(pool, &item.id, WHO, &done.reply, v, done.branch.as_deref(), now).await {
                Ok(true) => {
                    crate::audit::record(&st.pools.server, WHO, "item.auto", &item.id).await;
                    // 畫面上的「自動寄出回覆」：成功才寄。有改動分支等人核准合併時不自動寄（回覆會說已修好，卻還沒合併）。
                    send_reply = done.branch.is_none();
                }
                _ => {
                    // 只刪這一輪存的；別人那一輪的附件不能動。
                    for id in &saved {
                        aiterm_intake_core::reply_files::delete(pool, id).await.ok();
                    }
                    // 租約已被收回：結果不採用，別留下沒人管的分支。
                    if let (Some(branch), Some(wd)) = (&done.branch, done.work_dir.as_ref()) {
                        discard(&st, wd, &item.id, branch).await;
                    }
                }
            }
        }
        // 要登入不是這一題的錯：放回待處理，登入後再做。
        Err(e) if needs_login(&e) => {
            st.runner.require_login();
            store::release_claim(pool, &item.id, Some(WHO), now).await.ok();
            crate::audit::record(&st.pools.server, WHO, "item.auto_wait", &item.id).await;
        }
        Err(e) => {
            store::fail_claim(pool, &item.id, WHO, &e, now).await.ok();
            crate::audit::record(&st.pools.server, WHO, "item.auto_fail", &item.id).await;
        }
    }
    // 先放掉名額再寄回覆：寄信不是 Claude Code 的工作，不該讓下一題多等一輪（也避免結案後名額還被占著）。
    st.runner.running.fetch_sub(1, Ordering::SeqCst);
    if send_reply {
        crate::routing::auto_reply(&st, &item.id, true).await;
    }
    use aiterm_intake_core::host::Notifier;
    st.events.changed();
}

struct Done {
    reply: String,
    verification: Option<(String, bool)>,
    branch: Option<String>,
    work_dir: Option<PathBuf>,
    /// AI 提議的回覆附件（這個來源不支援附件就是 `None`）。
    files: Option<Gathered>,
}

/// Claude Code 會讀到的設定檔裡，有沒有東西可能放行寫檔（允許規則，或能核准工具的 hook）。
/// 這些設定會和我們給的 `--allowedTools` 合併；平常靠禁止清單壓過它們，但放行輸出資料夾時禁止清單不能列 Edit／Write。
/// 讀不懂的設定檔也當成有。
fn settings_may_allow_writes(cwd: &Path) -> bool {
    let mut dirs: Vec<PathBuf> = cwd.ancestors().map(|d| d.join(".claude")).collect();
    dirs.extend(std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from));
    dirs.extend(dirs::home_dir().map(|h| h.join(".claude")));
    let mut files: Vec<PathBuf> = dirs.iter().flat_map(|d| [d.join("settings.json"), d.join("settings.local.json")]).collect();
    files.extend(["/Library/Application Support/ClaudeCode/managed-settings.json", "/etc/claude-code/managed-settings.json", r"C:\Program Files\ClaudeCode\managed-settings.json"].map(PathBuf::from));
    files.iter().any(|f| match std::fs::read_to_string(f) {
        Ok(t) => allows_writes(&t),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound && e.kind() != std::io::ErrorKind::NotADirectory,
    })
}

fn allows_writes(settings: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(settings) else { return !settings.trim().is_empty() };
    let rule = v.pointer("/permissions/allow").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|r| r.as_str()).any(|r| ["Edit", "Write", "MultiEdit", "NotebookEdit", "*"].iter().any(|t| r.trim().starts_with(t)));
    let hook = ["PreToolUse", "PermissionRequest"].iter().any(|h| v.pointer(&format!("/hooks/{h}")).and_then(|x| x.as_array()).is_some_and(|a| !a.is_empty()));
    rule || hook
}

/// 取出回覆附件，文字遮蔽祕密。
fn take_files(item: &IntakeItem, cwd: &Path, refs: &[String], read_only: bool, text: &str) -> (String, Option<Gathered>) {
    let (text, files) = reply_attach::finish(item, Some(cwd), refs, read_only, text);
    (aiterm_intake_core::filter::redact(&text), files)
}

/// 這題要轉成文字的 Office 檔來源。
pub(crate) fn office_sources(item: &IntakeItem, cfg: &config::Config, work_dir: &Path, files: &[store::AttachmentRow]) -> Vec<office_copies::Source> {
    office_copies::sources(&cfg.ref_dirs_for(item.sender_level == "internal"), Some(work_dir), files)
}

/// 從服務台來的卡片：只准讀這一題自己的 Office 副本。查不到是哪一題就全部不准。
pub(crate) async fn office_deny_for_card(st: &AppState, item: Option<&IntakeItem>) -> Vec<String> {
    let Some(root) = st.office_root() else { return Vec::new() };
    let mut dirs = Vec::new();
    if let Some(it) = item {
        let cfg = config::load(&st.pools.intake, &it.project_id).await;
        let wd = project_work_dir(st, &it.project_id).await;
        let files = store::list_attachments(&st.pools.intake, &it.id).await.unwrap_or_default();
        dirs = office_sources(it, &cfg, Path::new(wd.trim()), &files).iter().map(|s| s.dir(&root)).collect();
    }
    office_copies::deny_others(&root, &dirs).unwrap_or_default()
}

async fn process_inner(st: &Arc<AppState>, item: &IntakeItem) -> Result<Done, String> {
    let settings = load(&st.pools.intake).await;
    let cfg = config::load(&st.pools.intake, &item.project_id).await;
    let wd = project_work_dir(st, &item.project_id).await;
    if wd.trim().is_empty() {
        return Err("這個專案沒有設定工作資料夾（work_dir），server 不知道要在哪裡處理".into());
    }
    let work_dir = PathBuf::from(wd.trim());
    if !work_dir.is_dir() {
        return Err(format!("工作資料夾不存在：{}", work_dir.display()));
    }
    let internal = item.sender_level == "internal";
    let mode = decide_mode(st, item, &cfg).await;
    let attachments = store::list_attachments(&st.pools.intake, &item.id).await.unwrap_or_default();
    let refs: Vec<String> = cfg.refs_for(internal).iter().map(|p| aiterm_intake_core::refs::expand(p, Some(&work_dir))).filter(|p| p.is_dir()).map(|p| p.to_string_lossy().into_owned()).collect();
    let mut extra: Vec<String> = refs.clone();
    if let Some(dir) = attachments.first().and_then(|a| Path::new(&a.path).parent()) {
        extra.push(dir.to_string_lossy().to_string());
    }
    let office = match st.office_root() {
        Some(root) => office_copies::prepare(&root, office_sources(item, &cfg, &work_dir, &attachments), None, office_copies::WAIT).await,
        None => Default::default(),
    };
    extra.extend(office.dirs.iter().map(|d| d.to_string_lossy().into_owned()));
    let history = aiterm_intake_core::thread_ctx::build(&st.pools.intake, item, &cfg).await;
    // 專案預設的資料庫連線（沒設就是沒有）；題目處理完這個值被丟掉，MCP token 跟著作廢。
    let skills = crate::skills::SkillCtx::for_intake(st, item, &cfg).await;
    let mut attach = skills.attach();
    attach.dirs.extend(extra.iter().cloned());
    attach.disallow.extend(aiterm_intake_core::confidential::deny_read_rules());
    if let Some(root) = st.office_root() {
        attach.disallow.extend(office_copies::deny_others(&root, &office.dirs).unwrap_or_default());
    }
    let prompt = format!("{}{}{}{history}{}", dispatcher::build_prompt(item, &attachments, cfg.handling(&item.source).run_note(internal, matches!(mode, Mode::ReadOnly))), dispatcher::refs_note(&refs), office.note, skills.note());

    let files_on = reply_attach::can_attach(item, &refs);

    match mode {
        // 驗收只由編排（`verifier::run_verify`）使用，問題收集的題目不會走到這裡。
        Mode::Verify { .. } => Err("內部錯誤：題目不應該用驗收模式處理".to_string()),
        Mode::ReadOnly => {
            let mut prompt = prompt;
            if files_on {
                // 外部提問者不能產生新檔案；規則組不出來（路徑含特殊字元）也一樣，只能附既有檔案。
                // 主機上的 Claude 設定若自己放行了寫入，拿掉禁止清單就等於整個專案都能寫：這時也不給。
                // 只能附圖片的管道（LINE）也不開放：這個模式只寫得出文字檔，產不出圖片。
                let writable = internal && reply_attach::caps(&item.source).is_some_and(|c| !c.images_only) && !settings_may_allow_writes(&work_dir);
                let outbox = if writable { reply_attach::prepare_outbox(&work_dir, &reply_attach::outbox_key(item)).ok() } else { None };
                attach.write_rule = outbox.as_deref().and_then(reply_attach::outbox_rule);
                if let Some(caps) = reply_attach::caps(&item.source) {
                    prompt.push_str(&reply_attach::prompt_note(internal, outbox.as_deref().filter(|_| attach.write_rule.is_some()), caps));
                }
            }
            let run = exec_claude_attached(&settings, &work_dir, &mode, &attach, &prompt, None, &SessionUse::None).await;
            if run.is_err() && files_on {
                reply_attach::clear_outbox(&work_dir, &reply_attach::outbox_key(item));
            }
            let (reply, files) = take_files(item, &work_dir, &refs, true, &run?.text);
            Ok(Done { reply, verification: None, branch: None, work_dir: None, files })
        }
        Mode::Edit { .. } => {
            let branch = branch_name(&item.id);
            let wt = worktree_path(st, &item.id);
            std::fs::create_dir_all(wt.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
            git(&work_dir, &["rev-parse", "--verify", "HEAD"]).await.map_err(|_| "工作資料夾不是有提交紀錄的 git 專案，無法開隔離的 worktree".to_string())?;
            git(&work_dir, &["worktree", "add", "-b", &branch, &wt.to_string_lossy(), "HEAD"]).await?;
            let prompt = format!("{prompt}{}", reply_attach::begin(item, Some(&wt), &refs));
            let result = edit_in_worktree(st, item, &settings, &cfg, &mode, &wt, &attach, &prompt).await;
            match result {
                Ok((reply, report, changed)) => {
                    let verification = Some((aiterm_intake_core::filter::redact(&report.text()), report.passed()));
                    // 沒有改動時 worktree 馬上會被刪：要先把檔案取出來。
                    let (reply, files) = take_files(item, &wt, &refs, false, &reply);
                    let reply = format!("{reply}\n\n{}", verification.as_ref().map(|v| v.0.clone()).unwrap_or_default());
                    if changed {
                        Ok(Done { reply, verification, branch: Some(branch), work_dir: Some(work_dir), files })
                    } else {
                        discard(st, &work_dir, &item.id, &branch).await;
                        Ok(Done { reply, verification, branch: None, work_dir: None, files })
                    }
                }
                Err(e) => {
                    discard(st, &work_dir, &item.id, &branch).await;
                    Err(e)
                }
            }
        }
    }
}

/// 在 worktree 裡跑 Claude Code、驗證、commit；回傳（回答、驗證報告、是否有改動）。
async fn edit_in_worktree(_st: &AppState, item: &IntakeItem, s: &RunnerSettings, cfg: &config::Config, mode: &Mode, wt: &Path, attach: &Attach, prompt: &str) -> Result<(String, verify::Report, bool), String> {
    let base = verify::snapshot(wt).await;
    let text = exec_claude_attached(s, wt, mode, attach, prompt, None, &SessionUse::None).await?.text;
    let report = verify::verify(wt, base.as_deref(), &cfg.verify_command, Duration::from_secs(cfg.verify_timeout_secs.clamp(1, 600))).await;
    let changed = !report.files.is_empty();
    if changed {
        git(wt, &["add", "-A"]).await?;
        git(wt, &["commit", "-q", "-m", &format!("問題處理：{}", item.subject.chars().take(60).collect::<String>())]).await?;
    }
    Ok((text, report, changed))
}

/// 掃一次：對開了自動處理的專案，在並行上限內領題目並開始處理。回傳這次開始處理的題數。
pub async fn tick_once(st: &Arc<AppState>) -> usize {
    // 已建成卡片的題目：卡片做完就收回成回覆草稿（不論專案現在的派送目標是什麼）。
    crate::routing::settle_all(st).await;
    let settings = load(&st.pools.intake).await;
    if settings.validate().is_err() {
        return 0;
    }
    let mut started = 0;
    let mut checked = false;
    for p in crate::routes_data::project_list(st).await {
        let cfg = config::load(&st.pools.intake, &p.id).await;
        if !cfg.auto_process || !cfg.enabled {
            continue;
        }
        // 派送目標不是「直接處理」：建成卡片交給編排器（不需要 Claude Code 在這裡可用）。
        if cfg.server_route != config::ServerRoute::Direct {
            crate::routing::route_project(st, &p.id, &cfg).await;
            continue;
        }
        if !checked {
            checked = true;
            if !availability(st, false).await.available {
                return 0; // claude 不能用：不領任何題目，題目留在待派送讓成員處理
            }
        }
        while st.runner.running() < settings.max_concurrent {
            let Ok(Some(item)) = store::claim_next_for(&st.pools.intake, &p.id, WHO, crate::db::now()).await else { break };
            st.runner.running.fetch_add(1, Ordering::SeqCst);
            started += 1;
            let st2 = st.clone();
            tokio::spawn(process(st2, item));
        }
    }
    started
}

pub fn start(st: &Arc<AppState>) {
    let st2 = st.clone();
    // 訂閱「有變動」通知：新題目入列（LINE／Telegram／Teams／網頁／信件）會發出，這時立刻掃一次，
    // 不必等下一個 10 秒（那段時間也算在 LINE 免費回覆憑證的 55 秒裡）。10 秒定時掃描留作保底。
    let mut rx = st.events.subscribe();
    let h = tokio::spawn(async move {
        loop {
            tick_once(&st2).await;
            tokio::select! {
                _ = tokio::time::sleep(TICK_EVERY) => {}
                _ = rx.recv() => {
                    // 處理本身也會發通知：留一點間隔合併連續通知，避免空轉。
                    tokio::time::sleep(WAKE_DEBOUNCE).await;
                    while rx.try_recv().is_ok() {}
                }
            }
        }
    });
    *st.runner.task.lock() = Some(h);
}

pub fn stop(st: &AppState) {
    if let Some(h) = st.runner.task.lock().take() {
        h.abort();
    }
}

#[cfg(test)]
mod env_tests {
    use super::env_passes;

    #[test]
    fn windows_variables_claude_code_needs_are_passed_whatever_their_case() {
        // 這就是使用者在 Windows 上看到「The %SystemRoot% environment variable is not set」的原因。
        for k in ["SystemRoot", "SYSTEMROOT", "Path", "PATHEXT", "USERPROFILE", "APPDATA", "LocalAppData", "ComSpec", "TEMP", "ProgramFiles(x86)"] {
            assert!(env_passes(k), "{k} 要帶給子行程");
        }
        for k in ["PATH", "HOME", "ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR", "LC_ALL", "XDG_CONFIG_HOME"] {
            assert!(env_passes(k), "{k} 原本就帶");
        }
    }

    #[test]
    fn other_environment_stays_out_of_the_child() {
        for k in ["AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN", "AITERM_SERVER_KEY", "OPENAI_API_KEY", "DATABASE_URL", "SSH_AUTH_SOCK"] {
            assert!(!env_passes(k), "{k} 不能帶給子行程");
        }
    }
}

#[cfg(test)]
mod third_party_args_tests {
    use super::*;
    use aiterm_intake_core::mcp_servers::{allow_args, McpServerDef, ToolsMode, ToolsPolicy, Transport};

    fn def(id: &str, mode: ToolsMode, names: &[&str]) -> McpServerDef {
        McpServerDef {
            id: id.into(), name: id.into(), enabled: true, transport: Transport::Http, command: String::new(), args: vec![], env_keys: vec![],
            url: "https://x.example/mcp".into(), header_keys: vec![], tools: ToolsPolicy { mode, names: names.iter().map(|s| s.to_string()).collect() },
        }
    }

    #[test]
    fn host_settings_that_could_let_claude_write_turn_the_output_folder_off() {
        for t in [r#"{"permissions":{"allow":["Edit(src/**)"]}}"#, r#"{"permissions":{"allow":["Bash(ls)","Write"]}}"#, r#"{"hooks":{"PreToolUse":[{"matcher":"Edit"}]}}"#, "{壞掉的"] {
            assert!(allows_writes(t), "{t}");
        }
        for t in ["", "{}", r#"{"permissions":{"allow":["Read","Bash(git status)"],"deny":["Write"]},"hooks":{"Stop":[{}]}}"#] {
            assert!(!allows_writes(t), "{t}");
        }
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("a/b");
        std::fs::create_dir_all(sub.join(".claude")).unwrap();
        std::fs::write(sub.join(".claude/settings.local.json"), r#"{"permissions":{"allow":["Write"]}}"#).unwrap();
        assert!(settings_may_allow_writes(&sub));
    }

    fn attach_for(defs: &[McpServerDef]) -> Attach {
        let (allow, disallow) = allow_args(defs);
        Attach { mcp_configs: vec!["/run/x/mcp-3p.json".into()], allow, disallow, ..Attach::default() }
    }

    fn value_after(args: &[String], flag: &str) -> String {
        args[args.iter().position(|a| a == flag).unwrap() + 1].clone()
    }

    #[test]
    fn without_any_attachment_the_read_only_arguments_are_exactly_the_old_ones() {
        let s = RunnerSettings::default();
        let got = claude_args_attached(&s, &Mode::ReadOnly, &Attach::default(), &SessionUse::None);
        let want: Vec<String> = [
            "-p", "--output-format", "json", "--no-session-persistence", "--permission-mode", "dontAsk", "--max-turns", &s.max_turns.to_string(),
            "--allowedTools", "Read,Grep,Glob", "--disallowedTools", "Bash,Edit,Write,MultiEdit,NotebookEdit,WebFetch,WebSearch,Task",
            "--strict-mcp-config",
        ].iter().map(|x| x.to_string()).collect();
        assert_eq!(got, want);
    }

    /// 實測（真 claude 2.1.337）：沒有 `--strict-mcp-config` 時，工作資料夾的 `.mcp.json`、使用者層級設定裡的 MCP 伺服器
    /// 會被載入——Claude 看得到工具，但 `dontAsk` 下沒列進 `--allowedTools` 的一律被擋，回「Permission to use … has been denied」。
    /// 症狀就是「工具看得到、呼叫被擋」，而且外部提問者（不附掛第三方伺服器）也能看到。所以不管有沒有附掛都要嚴格模式，
    /// 只載入 `--mcp-config` 明列的伺服器。
    #[test]
    fn every_mode_loads_only_the_listed_mcp_servers_even_when_nothing_is_attached() {
        let s = RunnerSettings::default();
        let modes = [
            Mode::ReadOnly,
            Mode::Edit { verify_command: String::new() },
            Mode::Verify { deny: Vec::new(), browser: false, mcp_config: None },
        ];
        for m in &modes {
            let args = claude_args_attached(&s, m, &Attach::default(), &SessionUse::None);
            assert!(args.contains(&"--strict-mcp-config".to_string()), "{m:?}：{args:?}");
            assert!(!args.contains(&"--mcp-config".to_string()), "沒附掛就不該有 --mcp-config：{args:?}");
        }
    }

    #[test]
    fn denied_tool_names_lists_every_tool_not_just_bash_without_their_arguments() {
        let out = r#"{"result":"x","permission_denials":[
            {"tool_name":"Bash","tool_input":{"command":"git push"}},
            {"tool_name":"mcp__bifrost__bifrost_user_query","tool_input":{"password":"secret"}},
            {"tool_name":"mcp__bifrost__bifrost_user_query","tool_input":{}}]}"#;
        assert_eq!(denied_tool_names(out), vec!["Bash".to_string(), "mcp__bifrost__bifrost_user_query".to_string()]);
        assert!(denied_tool_names("not json").is_empty());
        assert!(denied_tool_names(r#"{"result":"ok"}"#).is_empty());
    }

    #[test]
    fn all_mode_allows_the_whole_server_and_disallows_nothing_extra() {
        let s = RunnerSettings::default();
        let a = attach_for(&[def("gh", ToolsMode::All, &[])]);
        let args = claude_args_attached(&s, &Mode::ReadOnly, &a, &SessionUse::None);
        assert_eq!(value_after(&args, "--allowedTools"), "Read,Grep,Glob,mcp__gh");
        assert_eq!(value_after(&args, "--disallowedTools"), "Bash,Edit,Write,MultiEdit,NotebookEdit,WebFetch,WebSearch,Task");
        assert!(args.windows(2).any(|w| w[0] == "--mcp-config" && w[1] == "/run/x/mcp-3p.json") && args.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn allow_mode_lists_only_the_named_tools() {
        let s = RunnerSettings::default();
        let a = attach_for(&[def("gh", ToolsMode::Allow, &["list_issues", "get_issue"])]);
        let args = claude_args_attached(&s, &Mode::ReadOnly, &a, &SessionUse::None);
        assert_eq!(value_after(&args, "--allowedTools"), "Read,Grep,Glob,mcp__gh__list_issues,mcp__gh__get_issue");
        assert!(!value_after(&args, "--disallowedTools").contains("mcp__"));
    }

    #[test]
    fn a_test_command_cannot_smuggle_other_permissions_into_the_allow_list() {
        let allowed = |cmd: &str| value_after(&claude_args_attached(&RunnerSettings::default(), &Mode::Edit { verify_command: cmd.into() }, &Attach::default(), &SessionUse::None), "--allowedTools").to_string();
        assert!(allowed(" npm test ").ends_with(",Bash(npm test)"));
        for bad in ["npm test #),Bash(*", "a,b", "npm:*"] {
            assert_eq!(allowed(bad), "Read,Grep,Glob,Edit,Write,MultiEdit", "{bad}");
        }
    }

    #[test]
    fn deny_mode_allows_the_server_and_disallows_the_named_tools() {
        let s = RunnerSettings::default();
        let a = attach_for(&[def("gh", ToolsMode::Deny, &["delete_repo", "push"])]);
        let args = claude_args_attached(&s, &Mode::Edit { verify_command: String::new() }, &a, &SessionUse::None);
        assert_eq!(value_after(&args, "--allowedTools"), "Read,Grep,Glob,Edit,Write,MultiEdit,mcp__gh");
        assert_eq!(value_after(&args, "--disallowedTools"), "WebFetch,WebSearch,NotebookEdit,mcp__gh__delete_repo,mcp__gh__push");
    }
}
