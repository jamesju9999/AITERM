//! TOML-serializable configuration types.
//!
//! The TOML file stores provider metadata (id, type, model, base_url).
//! API keys are NEVER stored here — they live in the OS keychain under
//! "aiterm:{provider_id}".

use std::collections::HashMap;
use serde::{Deserialize, Serialize};

/// Top-level application configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// The id of the currently active provider.
    #[serde(default)]
    pub default_provider: Option<String>,

    /// All configured providers.
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,

    /// How the app handles AI-generated commands (spec §4.0).
    #[serde(default)]
    pub execution_mode: ExecutionMode,

    /// Maximum number of iterations for the autonomous agent loop (0 = unlimited).
    #[serde(default = "default_max_agent_steps")]
    pub max_agent_steps: u32,

    /// Set to true after the first-run onboarding wizard completes.
    #[serde(default)]
    pub onboarding_done: bool,

    /// Set when the user declines the AppImage menu-entry prompt, so it is
    /// asked once rather than on every launch. Settings still offers it.
    #[serde(default)]
    pub appimage_integration_declined: bool,

    /// Set when the user declines the Claude Code terminal-bell prompt, so it is
    /// asked once rather than on every `claude` run.
    #[serde(default)]
    pub claude_notif_declined: bool,

    /// Which shortcut submits the command (Enter vs Shift+Enter, etc).
    #[serde(default)]
    pub submit_shortcut: SubmitShortcut,
    /// Which key accepts the inline history suggestion (Tab, →, or off).
    #[serde(default)]
    pub suggestion_accept_key: SuggestionAcceptKey,
    /// Which engine document conversion prefers (anydoc vs MarkItDown-only).
    #[serde(default)]
    pub doc_convert_engine: DocConvertEngine,

    /// 全域快捷鍵（Tauri accelerator 字串），按下切換主視窗。空字串＝停用。
    #[serde(default = "default_global_hotkey")]
    pub global_hotkey: String,
    /// 按視窗 ✕ 時只隱藏到托盤（背景工作繼續跑），而不是結束 App。
    #[serde(default = "default_keep_in_tray")]
    pub keep_in_tray: bool,
    /// 開機自動啟動（以 `--minimized` 啟動，不顯示視窗）。
    #[serde(default)]
    pub autostart: bool,
    /// 已「永遠允許」被 computer_* 工具操作的 App（bundle id，沒有則用名稱）。
    #[serde(default)]
    pub computer_allowed_apps: Vec<String>,

    /// Saved database connections (passwords stored separately in Keychain).
    #[serde(default)]
    pub db_connections: Vec<DbConnection>,

    /// Which tab type to open automatically when the app starts.
    #[serde(default)]
    pub default_tab: DefaultTab,

    /// Telegram chat ID for remote control.
    #[serde(default)]
    pub telegram_chat_id: Option<String>,

    /// Saved VCS connections (tokens/passwords stored separately in Keychain).
    #[serde(default)]
    pub vcs_connections: Vec<VcsConnection>,

    /// Saved remote terminal hosts (keys stored separately in Keychain).
    #[serde(default)]
    pub remote_hosts: Vec<RemoteHost>,

    /// 永久分享（金鑰另外存在 Keychain）。
    #[serde(default)]
    pub permanent_shares: PermanentSharesConfig,

    /// Saved mail accounts (passwords stored separately in Keychain).
    #[serde(default)]
    pub mail_accounts: Vec<MailAccountConfig>,

    /// Teams 頻道 → 知識庫（見 docs/superpowers/specs/2026-11-30-teams-knowledge-source-design.md）。
    #[serde(default)]
    pub teams: TeamsConfig,

    /// Enterprise Management Server URL. When set, enterprise mode is active.
    #[serde(default)]
    pub enterprise_server_url: Option<String>,

    /// Unique device identifier assigned by the Management Server on registration.
    #[serde(default)]
    pub enterprise_device_id: Option<String>,

    /// Policy pushed by the Management Server. Overrides local settings when present.
    #[serde(default)]
    pub enterprise_policy: Option<EnterprisePolicy>,

    /// Whether MCP tool calling is globally enabled.
    #[serde(default = "default_true")]
    pub mcp_enabled: bool,

    /// Configured MCP server connections.
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,

    /// 系統連線（外部網頁系統）。見 systems/。
    #[serde(default)]
    pub system_connections: Vec<crate::systems::types::SystemConnection>,

    /// Interpreter the user pointed us at when uv can't fetch one (offline or
    /// behind a proxy). The venv is still created under app data — this only
    /// changes which interpreter it's based on.
    #[serde(default)]
    pub python_interpreter: Option<String>,

    /// Package index for the managed environment, for networks that block PyPI.
    /// uv reads neither pip.conf nor PIP_INDEX_URL, so a corporate mirror has
    /// no effect unless it's passed explicitly.
    #[serde(default)]
    pub python_index_url: Option<String>,

    /// Claude Code 橋接設定。舊的 config.toml 沒有這個區塊，靠 `default` 補齊。
    #[serde(default)]
    pub claude_bridge: ClaudeBridgeConfig,

    /// 對外的 OpenAI 相容 server 設定。舊的 config.toml 沒有這個區塊，靠 `default` 補齊。
    #[serde(default)]
    pub openai_server: OpenAiServerConfig,

    /// MCP tool server 設定。舊的 config.toml 沒有這個區塊，靠 `default` 補齊。
    #[serde(default)]
    pub mcp_tool_server: McpToolServerConfig,

    /// Task board settings. Absent from older config.toml — `default` fills in.
    #[serde(default)]
    pub task_board: TaskBoardConfig,
}

fn default_max_agent_steps() -> u32 { 5 }

/// 橋接 server 的預設埠。被占用時啟動失敗而非漂移 —— 環境變數只能在分頁
/// spawn 的瞬間決定，埠若會漂移，已開的分頁會指向死位址。
pub fn default_bridge_port() -> u16 { 8317 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeBridgeConfig {
    /// server 是否常駐。
    #[serde(default)]
    pub enabled: bool,

    #[serde(default = "default_bridge_port")]
    pub port: u16,

    /// 新開的終端機分頁是否預設注入橋接環境變數。
    #[serde(default)]
    pub default_on_new_tab: bool,

    #[serde(default)]
    pub opus: Option<TierMapping>,
    #[serde(default)]
    pub sonnet: Option<TierMapping>,
    #[serde(default)]
    pub haiku: Option<TierMapping>,
}

impl Default for ClaudeBridgeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: default_bridge_port(),
            default_on_new_tab: false,
            opus: None,
            sonnet: None,
            haiku: None,
        }
    }
}

/// 8317 是 Claude Code 橋接、8318 是 MCP tool server，所以取 8319。
pub fn default_openai_server_port() -> u16 { 8319 }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelAlias {
    /// 對外名稱，客戶端送在 `model` 欄位。
    pub alias: String,
    pub provider_id: String,
    pub model: String,
}

/// 對外的 OpenAI 相容 server。獨立於 `ClaudeBridgeConfig`：不同協定、不同開關、不同埠。
/// 設計見 `docs/superpowers/specs/2026-09-30-openai-compatible-server-design.md`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAiServerConfig {
    #[serde(default)]
    pub enabled: bool,

    #[serde(default = "default_openai_server_port")]
    pub port: u16,

    /// false = 只綁 127.0.0.1；true = 綁 0.0.0.0（區網可連）。
    #[serde(default)]
    pub allow_lan: bool,

    #[serde(default)]
    pub aliases: Vec<ModelAlias>,
}

impl Default for OpenAiServerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: default_openai_server_port(),
            allow_lan: false,
            aliases: Vec::new(),
        }
    }
}

pub fn default_mcp_tool_server_port() -> u16 { 8318 }

/// Settings for AITerm's MCP tool server (exposes DB connections and
/// knowledge base notebooks as MCP tools to external clients like Claude
/// Code CLI). Independent from `ClaudeBridgeConfig` — different concern,
/// different toggle, different port. See
/// `docs/superpowers/specs/2026-08-19-mcp-tool-server-design.md`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolServerConfig {
    #[serde(default)]
    pub enabled: bool,

    #[serde(default = "default_mcp_tool_server_port")]
    pub port: u16,

    /// Separately gates the 4 agent-coordination tools (spawn_tab/send_input/
    /// get_tab_status/wait_for_idle) — a strictly higher-risk capability than
    /// the DB/knowledge-base tools (it can run arbitrary commands in tabs it
    /// spawns), so it defaults off even when the server itself is enabled.
    #[serde(default)]
    pub coordination_enabled: bool,

    /// Gates the `computer_*` GUI-control / screenshot tools. Highest-risk
    /// capability (can drive any app on the machine), so default off.
    #[serde(default)]
    pub computer_enabled: bool,

    /// Gates the `canvas_*` tools that let Ask AI dispatch work to Agent-canvas roles
    /// and read results. Every dispatch also needs the user's approval. Default off.
    #[serde(default)]
    pub agent_canvas_enabled: bool,

    /// 高風險工具沒個別設定時用的模式。不可為 Disabled（見 `mcp_server::modes::validate`）。
    #[serde(default)]
    pub default_mode: ToolMode,

    /// 各工具個別的執行模式，key 是工具名（不含 `aiterm_*__` 前綴）。
    #[serde(default)]
    pub tool_modes: std::collections::BTreeMap<String, ToolMode>,
}

/// MCP 工具的執行模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolMode {
    /// 維持原本行為。
    #[default]
    Standard,
    /// 每次呼叫都問使用者。
    AlwaysConfirm,
    /// 略過詢問直接執行。
    Auto,
    /// 停用：不出現在清單、呼叫回錯。
    Disabled,
}

impl Default for McpToolServerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: default_mcp_tool_server_port(),
            coordination_enabled: false,
            computer_enabled: false,
            agent_canvas_enabled: false,
            default_mode: ToolMode::Standard,
            tool_modes: std::collections::BTreeMap::new(),
        }
    }
}

pub fn default_task_board_max_concurrent() -> u32 { 5 }
pub fn default_claude_command() -> String { "claude".to_string() }
/// 非互動卡片連續多久沒有任何終端機輸出就判定「疑似卡住」。原本寫死
/// 120 秒，但 Claude Code 自己派 subagent 在背景工作時，等待期間終端機
/// 常常整段安靜超過 2 分鐘、卻不是真的卡住——20 分鐘是更保守的預設值，
/// 使用者可以在設定裡自己調。
pub fn default_stuck_timeout_secs() -> u32 { 1200 }

/// Settings for the task board (see
/// `docs/superpowers/specs/2026-09-03-task-board-agent-dispatch-design.md`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskBoardConfig {
    /// Global cap on tasks in the `running` column at once. A per-card
    /// `parallel_ok = false` flag further restricts (a solo card waits for
    /// an empty running set and blocks others while it runs).
    #[serde(default = "default_task_board_max_concurrent")]
    pub max_concurrent: u32,
    /// The CLI launched in each dispatched tab. `claude` by default; a user
    /// could point this at another agent, but that's not a supported feature.
    #[serde(default = "default_claude_command")]
    pub claude_command: String,
    /// 已知專案資料夾的絕對路徑。只存路徑——名稱與 id 每次啟動時
    /// 從各自的 `.aitprj` 讀取，這樣使用者在 Finder 裡改了專案檔，
    /// App 下次啟動就會看到。
    #[serde(default)]
    pub project_paths: Vec<String>,
    /// 派工卡片跑完（成功／取消）後，是否自動關閉它的終端機分頁（連帶
    /// 砍掉背後的 PTY/claude 行程）。失敗的卡片一律保留分頁，不受這個
    /// 設定影響。使用者目前正在看的分頁也不會被自動關閉。
    #[serde(default = "default_true")]
    pub auto_close_finished_tabs: bool,
    /// 派工卡片跑完（成功／失敗／取消）時，是否彈出桌面系統通知。若完成
    /// 的分頁正是使用者目前正在看的分頁則不彈——由前端 hook 判斷，這裡
    /// 只是總開關。
    #[serde(default = "default_true")]
    pub notify_desktop_on_finish: bool,
    /// 派工卡片跑完時，是否發送 Telegram 訊息。跟上面那個開關互相獨立，
    /// 且不看「目前在看哪個分頁」——人不在電腦前才是 Telegram 推播存在
    /// 的意義。
    #[serde(default = "default_true")]
    pub notify_telegram_on_finish: bool,
    /// 非互動卡片連續多久沒有任何終端機輸出就判定「疑似卡住」而標記失敗
    /// （單位：秒）。見 `default_stuck_timeout_secs` 的說明。
    #[serde(default = "default_stuck_timeout_secs")]
    pub stuck_timeout_secs: u32,
    /// 派工時是否為每張卡片建立獨立的 git worktree。關掉的話 Agent 直接在
    /// 專案目錄工作——適合信任 Agent 自己操作 git 版控的使用者。單張卡片
    /// 可以用 `TaskRow::isolate_worktree` 覆寫這個預設值。
    #[serde(default = "default_true")]
    pub isolate_with_worktree: bool,
    /// Agent 協作的非互動卡片「精簡啟動」：不載入使用者的外掛、技能與自己的
    /// MCP 伺服器，每張卡的固定 token 成本少一半以上。見
    /// docs/superpowers/specs/2026-10-17-agent-lean-dispatch-design.md。
    #[serde(default = "default_true")]
    pub lean_agent_dispatch: bool,
}

impl Default for TaskBoardConfig {
    fn default() -> Self {
        Self {
            max_concurrent: default_task_board_max_concurrent(),
            claude_command: default_claude_command(),
            project_paths: Vec::new(),
            auto_close_finished_tabs: true,
            notify_desktop_on_finish: true,
            notify_telegram_on_finish: true,
            stuck_timeout_secs: default_stuck_timeout_secs(),
            isolate_with_worktree: true,
            lean_agent_dispatch: true,
        }
    }
}

/// 一個 Claude Code 模型層級要打到哪個供應商的哪個模型。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TierMapping {
    pub provider_id: String,
    pub model: String,
}

impl AppConfig {
    /// Find a provider by id.
    pub fn find_provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.id == id)
    }

    /// Replace or insert a provider. Returns false if id not found (insert case).
    pub fn upsert_provider(&mut self, config: ProviderConfig) -> bool {
        if let Some(existing) = self.providers.iter_mut().find(|p| p.id == config.id) {
            *existing = config;
            true
        } else {
            self.providers.push(config);
            false
        }
    }

    /// Remove a provider by id. Returns true if it existed.
    pub fn remove_provider(&mut self, id: &str) -> bool {
        let before = self.providers.len();
        self.providers.retain(|p| p.id != id);
        // Clear default if it was the removed provider.
        if self.default_provider.as_deref() == Some(id) {
            self.default_provider = self.providers.first().map(|p| p.id.clone());
        }
        self.providers.len() < before
    }
}

fn default_global_hotkey() -> String {
    "Ctrl+`".to_string()
}

fn default_keep_in_tray() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            default_provider: None,
            providers: vec![],
            execution_mode: ExecutionMode::default(),
            max_agent_steps: default_max_agent_steps(),
            onboarding_done: false,
            appimage_integration_declined: false,
            claude_notif_declined: false,
            submit_shortcut: SubmitShortcut::default(),
            suggestion_accept_key: SuggestionAcceptKey::default(),
            doc_convert_engine: DocConvertEngine::default(),
            global_hotkey: default_global_hotkey(),
            keep_in_tray: default_keep_in_tray(),
            autostart: false,
            computer_allowed_apps: vec![],
            db_connections: vec![],
            default_tab: DefaultTab::default(),
            telegram_chat_id: None,
            vcs_connections: vec![],
            remote_hosts: vec![],
            permanent_shares: PermanentSharesConfig::default(),
            mail_accounts: vec![],
            teams: TeamsConfig::default(),
            enterprise_server_url: None,
            enterprise_device_id: None,
            enterprise_policy: None,
            mcp_enabled: true,
            mcp_servers: vec![],
            system_connections: vec![],
            python_interpreter: None,
            python_index_url: None,
            claude_bridge: ClaudeBridgeConfig::default(),
            openai_server: OpenAiServerConfig::default(),
            mcp_tool_server: McpToolServerConfig::default(),
            task_board: TaskBoardConfig::default(),
        }
    }
}

/// Configuration for a single AI provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Unique identifier, e.g. "claude-sonnet" or "local-llama".
    pub id: String,

    /// Human-readable name shown in the UI.
    pub display_name: String,

    /// The provider backend type.
    #[serde(rename = "type")]
    pub provider_type: ProviderType,

    /// Base URL override (required for Ollama and OpenAI-Compatible).
    #[serde(default)]
    pub base_url: Option<String>,

    /// Optional OAuth client id for providers that need device/web OAuth.
    #[serde(default)]
    pub oauth_client_id: Option<String>,

    /// Model identifier, e.g. "gpt-4o-mini" or "llama3.1:8b".
    pub model: String,

    /// Whether this provider supports JSON mode (OpenAI-compatible feature).
    /// Defaults to true for OpenAI/Anthropic/Compatible, false for Ollama.
    #[serde(default = "default_true")]
    pub supports_json_mode: bool,

    /// Auth method for Anthropic providers: None/"api_key" = API key, "oauth" = OAuth Bearer.
    #[serde(default)]
    pub auth_method: Option<String>,
}

fn default_true() -> bool { true }

/// The backend type of a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderType {
    Openai,
    Anthropic,
    Ollama,
    OpenaiCompatible,
    GithubCopilot,
    GoogleAi,
    Openrouter,
    Xai,
    Deepseek,
    Kimi,
    AnthropicCompatible,
    Codex,
    /// ChatGPT 網頁版（chatgpt.com/backend-api/conversation）。
    /// 與 `Codex` 不同：那是 Responses API + 原生 function calling，
    /// 這是網頁前端自己的後端 + prompt 模擬工具。兩者吃同一份訂閱額度。
    ChatgptWeb,
    /// 本機 `claude` CLI（Claude Code）。用 CLI 自己登入的訂閱，只做文字生成；
    /// 沒有金鑰、沒有 Base URL。
    ClaudeCli,
}

impl std::fmt::Display for ProviderType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProviderType::Openai => write!(f, "OpenAI"),
            ProviderType::Anthropic => write!(f, "Anthropic"),
            ProviderType::Ollama => write!(f, "Ollama"),
            ProviderType::OpenaiCompatible => write!(f, "OpenAI-Compatible"),
            ProviderType::GithubCopilot => write!(f, "GitHub Copilot"),
            ProviderType::GoogleAi => write!(f, "Google AI"),
            ProviderType::Openrouter => write!(f, "OpenRouter"),
            ProviderType::Xai => write!(f, "xAI (Grok)"),
            ProviderType::Deepseek => write!(f, "DeepSeek"),
            ProviderType::Kimi => write!(f, "Kimi (Moonshot)"),
            ProviderType::AnthropicCompatible => write!(f, "Anthropic-Compatible"),
            ProviderType::Codex => write!(f, "Codex"),
            ProviderType::ChatgptWeb => write!(f, "ChatGPT Web"),
            ProviderType::ClaudeCli => write!(f, "Claude Code CLI"),
        }
    }
}

/// How AI-generated commands are handled before execution (spec §4.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionMode {
    /// Every AI command requires explicit user confirmation (default).
    #[default]
    AlwaysConfirm,
    /// Safe commands execute automatically; others need confirmation.
    Graded,
    /// Safe + NeedsConfirm execute automatically; Dangerous still requires confirmation.
    FullAuto,
}

/// Which tab the app opens on startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DefaultTab {
    /// Open a terminal session (default).
    #[default]
    Terminal,
    /// Open the database browser.
    Database,
}

/// Keyboard shortcut choice for submitting commands in the terminal block interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SubmitShortcut {
    #[default]
    Enter,
    ShiftEnter,
    CtrlEnter,
}

/// Which key accepts the inline history suggestion in the command input box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SuggestionAcceptKey {
    #[default]
    Tab,
    Right,
    Off,
}

/// Which engine document conversion prefers. `Auto` routes anydoc-covered
/// formats to anydoc (faster, better quality, no Python) and everything
/// else to MarkItDown; `MarkitdownOnly` disables anydoc entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DocConvertEngine {
    #[default]
    Auto,
    MarkitdownOnly,
}

/// Supported database backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DbType {
    Postgresql,
    Mysql,
    Sqlite,
    Mssql,
    Db2,
}

impl std::fmt::Display for DbType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DbType::Postgresql => write!(f, "PostgreSQL"),
            DbType::Mysql => write!(f, "MySQL"),
            DbType::Sqlite => write!(f, "SQLite"),
            DbType::Mssql => write!(f, "MSSQL"),
            DbType::Db2 => write!(f, "DB2"),
        }
    }
}

/// A saved database connection (no password — that lives in Keychain).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbConnection {
    pub id: String,
    pub name: String,
    pub db_type: DbType,
    /// Host or IP. For SQLite, this is the file path.
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    #[serde(default)]
    pub default_schema: Option<String>,
    /// 寫入管控等級（見 `db_guard`）。舊設定檔沒有這欄，預設「寫入需確認」。
    #[serde(default)]
    pub write_guard: DbGuardLevel,
}

/// 資料庫連線的寫入管控等級。由嚴到寬：唯讀 < 寫入需確認 < 分級 < 全開。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DbGuardLevel {
    /// 只能讀取；寫入與破壞性一律拒絕。
    ReadOnly,
    /// 一般寫入與破壞性都要問（預設）。
    #[default]
    ConfirmWrites,
    /// 一般寫入直接跑，破壞性要問。
    Graded,
    /// 全部直接跑。
    Unrestricted,
}

impl DbGuardLevel {
    /// 企業政策設定的上限字串；認不得的值當最嚴格（唯讀）。
    pub fn parse_policy(s: &str) -> Self {
        match s {
            "confirm_writes" => Self::ConfirmWrites,
            "graded" => Self::Graded,
            "unrestricted" => Self::Unrestricted,
            _ => Self::ReadOnly,
        }
    }
}

/// VCS backend type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VcsType {
    Git,
    Svn,
}

impl std::fmt::Display for VcsType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VcsType::Git => write!(f, "Git"),
            VcsType::Svn => write!(f, "SVN"),
        }
    }
}

/// Controls how write operations are gated in the VCS panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VcsWriteMode {
    /// All write operations are disabled.
    ReadOnly,
    /// Write operations require preview + user confirmation (default).
    #[default]
    Guarded,
    /// Write operations execute immediately without confirmation.
    FullAuto,
}

/// A saved VCS connection (token/password lives in Keychain under "aiterm:vcs:{id}").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VcsConnection {
    pub id: String,
    pub name: String,
    pub vcs_type: VcsType,
    /// Remote URL — GitHub repo URL for Git, SVN repo URL for SVN. Optional for local-only Git.
    #[serde(default)]
    pub url: Option<String>,
    /// Username for SVN authentication.
    #[serde(default)]
    pub username: Option<String>,
    /// Write operation gating mode.
    #[serde(default)]
    pub write_mode: VcsWriteMode,
}

/// 讓別人用固定位址＋金鑰連進這台電腦的終端機。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PermanentSharesConfig {
    pub port: u16,
    pub items: Vec<PermanentShare>,
}

impl Default for PermanentSharesConfig {
    fn default() -> Self {
        Self { port: 8023, items: vec![] }
    }
}

/// 一條永久分享。金鑰在 Keychain 的 `share:{id}`，不在這個檔案裡。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermanentShare {
    pub id: String,
    pub name: String,
    /// 連到哪個分頁；沒有就是另開新終端機。
    #[serde(default)]
    pub tab_key: Option<String>,
    #[serde(default)]
    pub control: bool,
    /// 終端機大小由操作的人決定。
    #[serde(default)]
    pub viewer_size: bool,
}

/// A saved remote terminal host. The pre-shared key lives in the OS keychain
/// under `remote:{id}`, never in this file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteHost {
    pub id: String,
    /// 使用者取的別名，顯示在清單上。
    pub name: String,
    pub host: String,
    pub port: u16,
}

/// Teams 知識庫來源的設定。refresh token 存 keyring（`teams:refresh_token`），不在這裡。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TeamsConfig {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub tenant_id: String,
    /// 匯出檔案寫進哪個筆記本的資料夾。
    #[serde(default)]
    pub notebook_id: Option<String>,
    #[serde(default)]
    pub include_attachments: bool,
    /// 完整同步只抓最近 N 個月（None = 全部歷史）。
    #[serde(default)]
    pub since_months: Option<u32>,
    #[serde(default)]
    pub channels: Vec<TeamsChannelSel>,
}

/// 型別本體在共用的 `aiterm-teams`（server 也用），欄位與序列化格式不變。
pub use aiterm_teams::ChannelSel as TeamsChannelSel;

/// A saved mail account (IMAP/SMTP). Password lives in Keychain under "mail:{id}".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailAccountConfig {
    pub id: String,
    pub email: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub username: String,
    /// How often to poll while the app is open. Defaults to 5 minutes.
    #[serde(default = "default_mail_poll_interval_secs")]
    pub poll_interval_secs: u32,
    /// 關閉後不會連線收信（也不會有 Intake 的郵件來源）；帳號與密碼仍保留。
    /// 舊設定檔沒有這個欄位，一律視為啟用。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_mail_poll_interval_secs() -> u32 { 300 }

/// Policy pushed from the Management Server. Fields present here override local AppConfig.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EnterprisePolicy {
    /// Version number — AITERM applies when this increases.
    pub version: i64,
    /// Override default AI provider id.
    pub ai_provider_id: Option<String>,
    /// Override execution mode.
    pub execution_mode: Option<ExecutionMode>,
    /// Max agent steps override.
    pub max_agent_steps: Option<u32>,
    /// VCS push branch pattern (informational, enforced by server).
    pub vcs_push_pattern: Option<String>,
    /// 資料庫連線寫入管控的最寬鬆上限（`read_only`／`confirm_writes`／`graded`／`unrestricted`）。
    /// 連線設得比上限寬時，執行時降到上限。
    #[serde(default)]
    pub db_write_guard_max: Option<String>,
}

/// Transport protocol for an MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    /// Launch a subprocess and communicate over stdin/stdout (most common).
    #[default]
    Stdio,
    /// HTTP request/response transport.
    Http,
    /// Server-Sent Events transport.
    Sse,
}

/// Configuration for a single MCP server connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Unique identifier, e.g. "filesystem" or "brave-search".
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether this server is active (connected on startup).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Transport protocol.
    #[serde(default)]
    pub transport: McpTransport,
    /// Executable to launch (e.g. "npx", "python3", "uvx"). stdio only.
    #[serde(default)]
    pub command: Option<String>,
    /// Arguments for the subprocess. stdio only.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables injected into the subprocess. stdio only.
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Base URL for http/sse transport. http/sse only.
    #[serde(default)]
    pub url: Option<String>,
    /// 額外標頭（例如 `Authorization`）。http/sse only。
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// 問題處理 server 端的工具允許／排除。桌面版互動式 Claude 不套用（見 intake 規格）。
    #[serde(default)]
    pub tools: aiterm_intake_core::mcp_servers::ToolsPolicy,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_configs_without_system_connections_still_parse_and_default_empty() {
        let cfg: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(cfg.system_connections.is_empty());
    }

    #[test]
    fn suggestion_accept_key_defaults_to_tab_and_old_configs_without_it_still_parse() {
        assert_eq!(AppConfig::default().suggestion_accept_key, SuggestionAcceptKey::Tab);
        // 舊版 config.toml 沒有這個欄位
        let parsed: AppConfig = toml::from_str("onboarding_done = true\n").unwrap();
        assert_eq!(parsed.suggestion_accept_key, SuggestionAcceptKey::Tab);
    }

    #[test]
    fn suggestion_accept_key_round_trips_through_toml_in_kebab_case() {
        for (key, text) in [
            (SuggestionAcceptKey::Tab, "tab"),
            (SuggestionAcceptKey::Right, "right"),
            (SuggestionAcceptKey::Off, "off"),
        ] {
            let cfg = AppConfig { suggestion_accept_key: key, ..AppConfig::default() };
            let s = toml::to_string_pretty(&cfg).unwrap();
            assert!(s.contains(&format!("suggestion_accept_key = \"{text}\"")), "{s}");
            let back: AppConfig = toml::from_str(&s).unwrap();
            assert_eq!(back.suggestion_accept_key, key);
        }
    }

    #[test]
    fn app_config_default_is_empty() {
        let cfg = AppConfig::default();
        assert!(cfg.providers.is_empty());
        assert!(cfg.default_provider.is_none());
        assert!(!cfg.onboarding_done);
        assert_eq!(cfg.execution_mode, ExecutionMode::AlwaysConfirm);
        assert_eq!(cfg.submit_shortcut, SubmitShortcut::Enter);
    }

    #[test]
    fn provider_type_roundtrips_toml() {
        // TOML requires a struct at the top level, so we wrap the enum.
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W { ty: ProviderType }
        for (ty, expected_str) in [
            (ProviderType::Openai, "openai"),
            (ProviderType::Anthropic, "anthropic"),
            (ProviderType::Ollama, "ollama"),
            (ProviderType::OpenaiCompatible, "openai-compatible"),
            (ProviderType::GithubCopilot, "github-copilot"),
            (ProviderType::GoogleAi, "google-ai"),
            (ProviderType::Openrouter, "openrouter"),
            (ProviderType::Xai, "xai"),
            (ProviderType::Deepseek, "deepseek"),
            (ProviderType::Kimi, "kimi"),
            (ProviderType::AnthropicCompatible, "anthropic-compatible"),
            (ProviderType::Codex, "codex"),
            (ProviderType::ChatgptWeb, "chatgpt-web"),
            (ProviderType::ClaudeCli, "claude-cli"),
        ] {
            let w = W { ty };
            let serialized = toml::to_string(&w).unwrap();
            assert!(serialized.contains(expected_str), "got: {serialized}");
            let deserialized: W = toml::from_str(&serialized).unwrap();
            assert_eq!(deserialized.ty, w.ty);
        }
    }

    #[test]
    fn chatgpt_web_provider_type_round_trips() {
        let json = serde_json::to_string(&ProviderType::ChatgptWeb).unwrap();
        assert_eq!(json, r#""chatgpt-web""#);
        let back: ProviderType = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ProviderType::ChatgptWeb);
        assert_eq!(ProviderType::ChatgptWeb.to_string(), "ChatGPT Web");
    }

    #[test]
    fn execution_mode_roundtrips_toml() {
        // TOML requires a struct at the top level, so we wrap the enum.
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W { mode: ExecutionMode }
        for mode in [ExecutionMode::AlwaysConfirm, ExecutionMode::Graded, ExecutionMode::FullAuto] {
            let w = W { mode };
            let s = toml::to_string(&w).unwrap();
            let d: W = toml::from_str(&s).unwrap();
            assert_eq!(d.mode, w.mode);
        }
    }

    #[test]
    fn doc_convert_engine_defaults_to_auto() {
        let cfg: AppConfig = toml::from_str("").expect("empty config should parse");
        assert_eq!(cfg.doc_convert_engine, DocConvertEngine::Auto);
    }

    #[test]
    fn doc_convert_engine_roundtrips_toml() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W { e: DocConvertEngine }
        for (engine, expected) in [
            (DocConvertEngine::Auto, "auto"),
            (DocConvertEngine::MarkitdownOnly, "markitdown_only"),
        ] {
            let w = W { e: engine };
            let s = toml::to_string(&w).unwrap();
            assert!(s.contains(expected), "got: {s}");
            let d: W = toml::from_str(&s).unwrap();
            assert_eq!(d.e, w.e);
        }
    }

    #[test]
    fn app_config_full_roundtrip() {
        let mut cfg = AppConfig {
            default_provider: Some("gpt".into()),
            providers: vec![ProviderConfig {
                id: "gpt".into(),
                display_name: "GPT-4o".into(),
                provider_type: ProviderType::Openai,
                base_url: None,
                oauth_client_id: None,
                model: "gpt-4o-mini".into(),
                supports_json_mode: true,
                auth_method: None,
            }],
            execution_mode: ExecutionMode::Graded,
            max_agent_steps: 5,
            submit_shortcut: SubmitShortcut::ShiftEnter,
            onboarding_done: true,
            db_connections: vec![],
            default_tab: DefaultTab::default(),
            telegram_chat_id: None,
            vcs_connections: vec![],
            remote_hosts: vec![],
            permanent_shares: PermanentSharesConfig::default(),
            ..AppConfig::default()
        };
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.default_provider, cfg.default_provider);
        assert_eq!(parsed.providers.len(), 1);
        assert_eq!(parsed.providers[0].id, "gpt");
        assert_eq!(parsed.execution_mode, ExecutionMode::Graded);
        assert_eq!(parsed.submit_shortcut, SubmitShortcut::ShiftEnter);
        assert!(parsed.onboarding_done);

        // Test remove_provider clears default
        cfg.remove_provider("gpt");
        assert!(cfg.providers.is_empty());
        assert!(cfg.default_provider.is_none());
    }

    #[test]
    fn db_type_roundtrips_toml() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W { t: DbType }
        for (ty, expected) in [
            (DbType::Postgresql, "postgresql"),
            (DbType::Mysql, "mysql"),
            (DbType::Sqlite, "sqlite"),
            (DbType::Mssql, "mssql"),
            (DbType::Db2, "db2"),
        ] {
            let w = W { t: ty };
            let s = toml::to_string(&w).unwrap();
            assert!(s.contains(expected), "got: {s}");
            let d: W = toml::from_str(&s).unwrap();
            assert_eq!(d.t, w.t);
        }
    }

    #[test]
    fn app_config_has_db_connections_default() {
        let cfg = AppConfig::default();
        assert!(cfg.db_connections.is_empty());
    }

    #[test]
    fn upsert_updates_existing() {
        let mut cfg = AppConfig::default();
        let p = ProviderConfig {
            id: "x".into(),
            display_name: "Old".into(),
            provider_type: ProviderType::Ollama,
            base_url: None,
            oauth_client_id: None,
            model: "llama3".into(),
            supports_json_mode: false,
            auth_method: None,
        };
        cfg.upsert_provider(p);
        assert_eq!(cfg.providers.len(), 1);

        let updated = ProviderConfig {
            id: "x".into(),
            display_name: "New".into(),
            provider_type: ProviderType::Ollama,
            base_url: None,
            oauth_client_id: None,
            model: "llama3.1".into(),
            supports_json_mode: false,
            auth_method: None,
        };
        cfg.upsert_provider(updated);
        assert_eq!(cfg.providers.len(), 1);
        assert_eq!(cfg.providers[0].display_name, "New");
    }

    #[test]
    fn vcs_type_roundtrips_toml() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W { t: VcsType }
        for (ty, expected) in [(VcsType::Git, "git"), (VcsType::Svn, "svn")] {
            let w = W { t: ty };
            let s = toml::to_string(&w).unwrap();
            assert!(s.contains(expected), "got: {s}");
            let d: W = toml::from_str(&s).unwrap();
            assert_eq!(d.t, w.t);
        }
    }

    #[test]
    fn vcs_write_mode_roundtrips_toml() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W { m: VcsWriteMode }
        for (mode, expected) in [
            (VcsWriteMode::ReadOnly, "read_only"),
            (VcsWriteMode::Guarded, "guarded"),
            (VcsWriteMode::FullAuto, "full_auto"),
        ] {
            let w = W { m: mode };
            let s = toml::to_string(&w).unwrap();
            assert!(s.contains(expected), "got: {s}");
            let d: W = toml::from_str(&s).unwrap();
            assert_eq!(d.m, w.m);
        }
    }

    #[test]
    fn vcs_connection_roundtrips_toml() {
        #[derive(Serialize, Deserialize, Debug)]
        struct W { c: VcsConnection }
        let w = W {
            c: VcsConnection {
                id: "my-repo".into(),
                name: "My Repo".into(),
                vcs_type: VcsType::Git,
                url: Some("https://github.com/org/repo".into()),
                username: None,
                write_mode: VcsWriteMode::Guarded,
            },
        };
        let s = toml::to_string(&w).unwrap();
        let d: W = toml::from_str(&s).unwrap();
        assert_eq!(d.c.id, "my-repo");
        assert_eq!(d.c.vcs_type, VcsType::Git);
        assert_eq!(d.c.write_mode, VcsWriteMode::Guarded);
        assert_eq!(d.c.url.as_deref(), Some("https://github.com/org/repo"));
    }

    #[test]
    fn app_config_has_vcs_connections_default() {
        let cfg = AppConfig::default();
        assert!(cfg.vcs_connections.is_empty());
    }

    #[test]
    fn app_config_has_remote_hosts_default() {
        let cfg = AppConfig::default();
        assert!(cfg.remote_hosts.is_empty());
    }

    #[test]
    fn a_config_without_remote_hosts_still_loads() {
        // 舊版設定檔沒有這個欄位。少了 #[serde(default)] 的話整份設定會解析
        // 失敗，使用者的所有設定一次全部消失——症狀跟「地址簿」完全無關。
        //
        // toml 會把空的 Vec 寫成 `remote_hosts = []`（vcs_connections 也一樣），
        // 所以要先把那一行拿掉，才是真正「舊設定檔」的樣子。
        let serialized = toml::to_string_pretty(&AppConfig::default()).unwrap();
        let without: String = serialized
            .lines()
            .filter(|l| !l.trim_start().starts_with("remote_hosts"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !without.contains("remote_hosts"),
            "沒把欄位拿乾淨的話，這個測試證明不了任何事"
        );
        let cfg: AppConfig = toml::from_str(&without).expect("舊設定檔應該仍然載入得了");
        assert!(cfg.remote_hosts.is_empty());
    }

    #[test]
    fn remote_host_roundtrips_toml() {
        // 走完整的 AppConfig 而不是包一層 struct：真正會壞的是 AppConfig 裡
        // 好幾個 Vec<Struct> 相鄰時的 array-of-tables 排序，那只有這樣才測得到。
        let mut cfg = AppConfig::default();
        cfg.remote_hosts.push(RemoteHost {
            id: "abc".into(),
            name: "辦公室 NAS".into(),
            host: "192.168.1.50".into(),
            port: 8022,
        });
        let s = toml::to_string_pretty(&cfg).unwrap();
        let back: AppConfig = toml::from_str(&s).unwrap();
        assert_eq!(back.remote_hosts.len(), 1);
        assert_eq!(back.remote_hosts[0].name, "辦公室 NAS");
        assert_eq!(back.remote_hosts[0].port, 8022);
    }

    #[test]
    fn mcp_server_config_roundtrips_toml() {
        #[derive(Serialize, Deserialize, Debug)]
        struct W { s: McpServerConfig }

        let w = W {
            s: McpServerConfig {
                id: "fs".into(),
                name: "Filesystem".into(),
                enabled: true,
                transport: McpTransport::Stdio,
                command: Some("npx".into()),
                args: vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into()],
                env: {
                    let mut m = HashMap::new();
                    m.insert("FOO".into(), "bar".into());
                    m
                },
                url: None,
                headers: Default::default(),
                tools: Default::default(),
            },
        };
        let s = toml::to_string(&w).unwrap();
        let d: W = toml::from_str(&s).unwrap();
        assert_eq!(d.s.id, "fs");
        assert_eq!(d.s.transport, McpTransport::Stdio);
        assert_eq!(d.s.command.as_deref(), Some("npx"));
        assert_eq!(d.s.args.len(), 2);
        assert_eq!(d.s.env["FOO"], "bar");
    }

    #[test]
    fn mcp_server_config_without_tools_in_old_toml_loads_with_default_policy() {
        #[derive(Serialize, Deserialize, Debug)]
        struct W { s: McpServerConfig }
        let old = "[s]\nid = \"fs\"\nname = \"Filesystem\"\ncommand = \"npx\"\n";
        let w: W = toml::from_str(old).unwrap();
        assert_eq!(w.s.tools, aiterm_intake_core::mcp_servers::ToolsPolicy::default());
        let with: W = toml::from_str(&format!("{old}[s.tools]\nmode = \"deny\"\nnames = [\"rm\"]\n")).unwrap();
        assert_eq!(with.s.tools.names, ["rm"]);
    }

    #[test]
    fn mcp_transport_all_variants_roundtrip() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W { t: McpTransport }
        for (t, expected) in [
            (McpTransport::Stdio, "stdio"),
            (McpTransport::Http, "http"),
            (McpTransport::Sse, "sse"),
        ] {
            let w = W { t };
            let s = toml::to_string(&w).unwrap();
            assert!(s.contains(expected), "got: {s}");
            let d: W = toml::from_str(&s).unwrap();
            assert_eq!(d.t, w.t);
        }
    }

    #[test]
    fn app_config_mcp_defaults_to_enabled_empty() {
        let cfg = AppConfig::default();
        assert!(cfg.mcp_enabled);
        assert!(cfg.mcp_servers.is_empty());
    }

    #[test]
    fn python_interpreter_defaults_to_none_for_existing_configs() {
        let cfg: AppConfig = toml::from_str("").expect("empty config should parse");
        assert_eq!(cfg.python_interpreter, None);
    }

    #[test]
    fn python_interpreter_round_trips() {
        let cfg: AppConfig =
            toml::from_str("python_interpreter = \"/usr/local/bin/python3.12\"").unwrap();
        assert_eq!(cfg.python_interpreter.as_deref(), Some("/usr/local/bin/python3.12"));
    }

    #[test]
    fn python_index_url_defaults_to_none_for_existing_configs() {
        let cfg: AppConfig = toml::from_str("").expect("empty config should parse");
        assert_eq!(cfg.python_index_url, None);
    }

    #[test]
    fn python_index_url_round_trips() {
        let cfg: AppConfig =
            toml::from_str("python_index_url = \"https://pypi.mycompany.com/simple\"").unwrap();
        assert_eq!(cfg.python_index_url.as_deref(), Some("https://pypi.mycompany.com/simple"));
    }

    #[test]
    fn task_board_config_has_sane_defaults() {
        let c = TaskBoardConfig::default();
        assert_eq!(c.max_concurrent, 5);
        assert_eq!(c.claude_command, "claude");
    }

    #[test]
    fn task_board_config_notify_flags_default_to_true() {
        let c = TaskBoardConfig::default();
        assert!(c.notify_desktop_on_finish);
        assert!(c.notify_telegram_on_finish);
    }

    #[test]
    fn a_config_written_before_notify_flags_existed_still_parses() {
        // 舊設定檔沒有這兩個欄位——必須不報錯，補成 true（維持原本「有通知」的行為）。
        let json = r#"{"max_concurrent":3,"claude_command":"claude"}"#;
        let c: TaskBoardConfig = serde_json::from_str(json).unwrap();
        assert!(c.notify_desktop_on_finish);
        assert!(c.notify_telegram_on_finish);
    }

    #[test]
    fn worktree_isolation_defaults_to_on_and_survives_old_config_files() {
        // 預設必須是 true——這個功能只是多一個選項，不是改變既有行為。
        assert!(TaskBoardConfig::default().isolate_with_worktree);

        // 舊的 config.json 沒有這個欄位，反序列化後也要是 true，否則升級 App
        // 會讓所有既有使用者突然失去隔離。
        let c: TaskBoardConfig = serde_json::from_str(r#"{"max_concurrent":3}"#).unwrap();
        assert!(c.isolate_with_worktree, "舊設定檔缺欄位時必須落到 true");
    }

    #[test]
    fn task_board_config_stuck_timeout_defaults_to_1200_seconds() {
        let c = TaskBoardConfig::default();
        assert_eq!(c.stuck_timeout_secs, 1200);
    }

    #[test]
    fn a_config_written_before_stuck_timeout_secs_existed_still_parses() {
        // 舊設定檔沒有這個欄位——必須不報錯，補成新的預設值（20 分鐘），
        // 不是舊行為的 120 秒，因為 120 秒本身就是這個欄位存在的理由。
        let json = r#"{"max_concurrent":3,"claude_command":"claude"}"#;
        let c: TaskBoardConfig = serde_json::from_str(json).unwrap();
        assert_eq!(c.stuck_timeout_secs, 1200);
    }

    #[test]
    fn app_config_default_includes_task_board() {
        let c = AppConfig::default();
        assert_eq!(c.task_board.max_concurrent, 5);
    }

    #[test]
    fn task_board_config_deserialises_from_empty_table() {
        // Old config with no [task_board] section must still parse.
        let c: AppConfig = toml::from_str("").unwrap();
        assert_eq!(c.task_board.max_concurrent, 5);
    }

    #[test]
    fn task_board_defaults_to_five_concurrent() {
        let c = TaskBoardConfig::default();
        assert_eq!(c.max_concurrent, 5);
    }

    #[test]
    fn task_board_project_paths_defaults_to_empty() {
        let c = TaskBoardConfig::default();
        assert!(c.project_paths.is_empty());
    }

    #[test]
    fn a_config_written_before_project_paths_existed_still_parses() {
        // 舊設定檔沒有 project_paths 欄位——必須不報錯，補成空陣列
        let json = r#"{"max_concurrent":3,"claude_command":"claude"}"#;
        let c: TaskBoardConfig = serde_json::from_str(json).unwrap();
        assert_eq!(c.max_concurrent, 3);
        assert!(c.project_paths.is_empty());
    }
}

#[cfg(test)]
mod bridge_config_tests {
    use super::*;

    #[test]
    fn missing_section_gets_defaults() {
        // 舊的 config.toml 沒有 [claude_bridge] 區塊，必須照常載入。
        let cfg: AppConfig = toml::from_str("").expect("空 config 應可載入");
        assert!(!cfg.claude_bridge.enabled);
        assert_eq!(cfg.claude_bridge.port, 8317);
        assert!(cfg.claude_bridge.opus.is_none());
    }

    #[test]
    fn openai_server_config_defaults_when_section_absent() {
        // 舊的 config.toml 沒有 [openai_server] 區塊，必須照常載入。
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert!(!cfg.openai_server.enabled);
        assert_eq!(cfg.openai_server.port, 8319);
        assert!(!cfg.openai_server.allow_lan);
        assert!(cfg.openai_server.aliases.is_empty());
    }

    #[test]
    fn openai_server_config_parses_aliases() {
        let cfg: AppConfig = toml::from_str(
            r#"
[openai_server]
enabled = true
port = 9100
allow_lan = true

[[openai_server.aliases]]
alias = "gpt-4o"
provider_id = "gemini"
model = "gemini-2.5-pro"
"#,
        )
        .unwrap();
        assert_eq!(cfg.openai_server.port, 9100);
        assert!(cfg.openai_server.allow_lan);
        assert_eq!(cfg.openai_server.aliases[0].alias, "gpt-4o");
        assert_eq!(cfg.openai_server.aliases[0].model, "gemini-2.5-pro");
    }

    #[test]
    fn tier_mapping_round_trips() {
        let toml_src = r#"
[claude_bridge]
enabled = true
port = 9000

[claude_bridge.sonnet]
provider_id = "local-qwen"
model = "Qwen3.6-35B-A3B-4bit"
"#;
        let cfg: AppConfig = toml::from_str(toml_src).unwrap();
        assert_eq!(cfg.claude_bridge.port, 9000);
        let sonnet = cfg.claude_bridge.sonnet.as_ref().unwrap();
        assert_eq!(sonnet.provider_id, "local-qwen");
        assert_eq!(sonnet.model, "Qwen3.6-35B-A3B-4bit");
    }

    #[test]
    fn resident_settings_default_and_old_configs_still_parse() {
        let d = AppConfig::default();
        assert_eq!(d.global_hotkey, "Ctrl+`");
        assert!(d.keep_in_tray);
        assert!(!d.autostart);
        let parsed: AppConfig = toml::from_str("").unwrap();
        assert_eq!(parsed.global_hotkey, "Ctrl+`");
        assert!(parsed.keep_in_tray);
        assert!(!parsed.autostart);
    }

    #[test]
    fn resident_settings_round_trip_through_toml() {
        let cfg = AppConfig {
            global_hotkey: String::new(),
            keep_in_tray: false,
            autostart: true,
            ..AppConfig::default()
        };
        let s = toml::to_string(&cfg).unwrap();
        let back: AppConfig = toml::from_str(&s).unwrap();
        assert_eq!(back.global_hotkey, "");
        assert!(!back.keep_in_tray);
        assert!(back.autostart);
    }
}

#[cfg(test)]
mod teams_config_tests {
    use super::*;

    #[test]
    fn old_config_without_teams_section_still_loads() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.teams, TeamsConfig::default());
        assert!(!cfg.teams.include_attachments);
        assert!(cfg.teams.channels.is_empty());
    }

    #[test]
    fn teams_section_round_trips() {
        let mut cfg = AppConfig::default();
        cfg.teams.client_id = "cid".into();
        cfg.teams.tenant_id = "tid".into();
        cfg.teams.notebook_id = Some("nb-1".into());
        cfg.teams.include_attachments = true;
        cfg.teams.channels.push(TeamsChannelSel {
            team_id: "t".into(), team_name: "T".into(),
            channel_id: "c".into(), channel_name: "C".into(),
        });
        let text = toml::to_string(&cfg).unwrap();
        let back: AppConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.teams, cfg.teams);
    }

    #[test]
    fn since_months_defaults_to_none_and_round_trips() {
        let old: TeamsConfig = serde_json::from_str(r#"{"client_id":"c","include_attachments":true}"#).unwrap();
        assert_eq!(old.since_months, None);
        let mut cfg = AppConfig::default();
        cfg.teams.since_months = Some(6);
        let back: AppConfig = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.teams.since_months, Some(6));
    }
}
