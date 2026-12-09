//! The MCP protocol surface: an `rmcp` tool router exposing AITerm's DB and
//! knowledge-base capabilities. Each `#[tool]` method here is a thin
//! wrapper — the actual logic lives in `db_ops`/`kb_ops` (kept separate so
//! that logic is unit-testable without going through MCP's JSON-RPC layer).
//!
//! Code shape (macros, `Parameters<T>` extractor, `ServerHandler` via
//! `#[tool_handler]`) follows the official `rmcp` example at
//! `https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/common/counter.rs`.

use std::sync::Arc;

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    schemars, tool, tool_handler, tool_router,
};
use sqlx::SqlitePool;
use tauri::AppHandle;

use crate::config::ConfigStore;
use crate::db::db2_sidecar::Db2SidecarState;
use crate::db::manager::DbManager;
use crate::pty::PtyManager;
use crate::secret::SecretStore;

use crate::computer::tools::{
    execute_configured, Call, ComputerBatchArgs, ComputerClickArgs, ComputerClickIconArgs, ComputerClickTextArgs, ComputerFindArgs, ComputerFindIconsArgs, ComputerOpenAppArgs, ComputerOpenUrlArgs, ComputerReadScreenArgs, ComputerKeyArgs, ComputerScreenshotArgs,
    ComputerScrollArgs, ComputerSnapshotArgs, ComputerTypeArgs,
};
use crate::computer::{ComputerService, ToolOutput};
use tauri::Manager;

use super::coordination_ops::CoordinationRegistry;
use super::{coordination_ops, db_ops, kb_ops};

fn to_call_result(r: Result<String, String>) -> Result<CallToolResult, McpError> {
    match r {
        Ok(s) => Ok(CallToolResult::success(vec![ContentBlock::text(s)])),
        Err(e) => Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
    }
}

fn computer_result(r: Result<ToolOutput, String>) -> Result<CallToolResult, McpError> {
    match r {
        Ok(ToolOutput::Text(t)) => Ok(CallToolResult::success(vec![ContentBlock::text(t)])),
        Ok(ToolOutput::Image { png, text }) => {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(png);
            Ok(CallToolResult::success(vec![ContentBlock::text(text), ContentBlock::image(b64, "image/png")]))
        }
        Err(e) => Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
    }
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ConnectionIdArgs {
    /// Connection id as returned by `list_connections`.
    pub connection_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListTablesArgs {
    /// Connection id as returned by `list_connections`.
    pub connection_id: String,
    /// Schema name as returned by `list_schemas`.
    pub schema: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct TableSchemaArgs {
    /// Connection id as returned by `list_connections`.
    pub connection_id: String,
    /// Schema name as returned by `list_schemas`.
    pub schema: String,
    /// Table name as returned by `list_tables`.
    pub table: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ExecuteQueryArgs {
    /// Connection id as returned by `list_connections`.
    pub connection_id: String,
    /// Arbitrary SQL. Not restricted to read-only.
    pub sql: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchDocumentsArgs {
    /// Notebook id as returned by `list_notebooks`.
    pub notebook_id: String,
    /// Natural-language description of what you're looking for — not just keywords.
    pub query: String,
    /// Number of results to return (default 8, max 20).
    #[serde(default)]
    pub top_k: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReadDocumentArgs {
    /// Notebook id as returned by `list_notebooks`.
    pub notebook_id: String,
    /// Document path exactly as returned by `search_documents`.
    pub path: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SpawnTabArgs {
    /// Working directory for the new tab. Defaults to the user's home directory if
    /// omitted. Recommended: pass your OWN current working directory (e.g. the
    /// output of `pwd`) rather than omitting this — spawning in a directory the
    /// initial command hasn't seen before can trigger that program's own
    /// first-run trust/permission prompt (e.g. Claude Code CLI's "Do you trust
    /// this folder?"), which blocks the new tab until a human answers it. Reusing
    /// your own directory, which the same tool has very likely already been
    /// trusted in, avoids that.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Initial command to run in the new tab once it's ready (e.g. "claude" or "codex").
    #[serde(default)]
    pub command: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SendInputArgs {
    /// Tab id as returned by `spawn_tab`. Must be a tab this server spawned — never one the user opened by hand.
    pub tab_id: String,
    /// Text to send, as if typed into the tab followed by Enter.
    pub text: String,
    /// Optional: if true, and the agent inside the target tab cooperates,
    /// wait_for_idle can return sooner than it otherwise would. Once the
    /// target signals (via a bell) that it has finished processing `text`,
    /// sends a short follow-up message asking it to print a specific
    /// marker when fully done. Not required — if the target never prints
    /// it, this has no effect and idle detection falls back to the
    /// terminal bell exactly as if this were false.
    ///
    /// Important: when true, this call blocks (up to 15 seconds) until the
    /// target becomes idle from `text` before returning — it is NOT instant
    /// like a plain send_input call. If the target never bells within that
    /// window, the follow-up message is simply not sent (noted in this
    /// call's own response) rather than erroring. Defaults to false.
    #[serde(default)]
    pub request_done_marker: bool,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct TabIdArgs {
    /// Tab id as returned by `spawn_tab`.
    pub tab_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct WaitForIdleArgs {
    /// Tab id as returned by `spawn_tab`.
    pub tab_id: String,
    /// Max seconds to wait (default 300, capped at 1800).
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

#[derive(Clone)]
pub struct AiTermTools {
    db_manager: Arc<DbManager>,
    config: Arc<ConfigStore>,
    secrets: Arc<SecretStore>,
    sidecar: Arc<Db2SidecarState>,
    kb_pool: SqlitePool,
    pty_manager: Arc<PtyManager>,
    app: Option<AppHandle>,
    coordination_registry: Arc<CoordinationRegistry>,
    /// 工具模式的稽核紀錄（`mcp_audit.jsonl`）。
    audit: Arc<crate::computer::audit::AuditLog>,
    /// 測試用：取代從 Tauri 狀態取得的核准介面。
    #[cfg(test)]
    approver_override: Option<Arc<dyn crate::computer::approval::Approver>>,
    tool_router: ToolRouter<AiTermTools>,
}

#[tool_router(vis = "pub(crate)")]
impl AiTermTools {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db_manager: Arc<DbManager>,
        config: Arc<ConfigStore>,
        secrets: Arc<SecretStore>,
        sidecar: Arc<Db2SidecarState>,
        kb_pool: SqlitePool,
        pty_manager: Arc<PtyManager>,
        app: Option<AppHandle>,
        coordination_registry: Arc<CoordinationRegistry>,
    ) -> Self {
        Self {
            db_manager,
            config,
            secrets,
            sidecar,
            kb_pool,
            pty_manager,
            app,
            coordination_registry,
            audit: Arc::new(super::audit::open()),
            #[cfg(test)]
            approver_override: None,
            tool_router: Self::tool_router(),
        }
    }

    /// Every coordination tool calls this first. `Ok(())` means proceed;
    /// `Err` is a ready-to-return tool-level error explaining the toggle is
    /// off. Kept as one shared check (not duplicated per tool) so the wording
    /// can't drift between the 4 call sites.
    fn require_coordination_enabled(&self) -> Result<(), String> {
        if self.config.get().mcp_tool_server.coordination_enabled {
            Ok(())
        } else {
            Err("Agent coordination tools are disabled. Enable them in AITerm's Settings → MCP Tool Server page.".to_string())
        }
    }

    /// 每個（非 computer_*、非 execute_query）工具的第一步：依該工具的有效模式把關。
    /// 核准介面取自 Tauri 狀態；沒有 GUI（headless）時傳 None，「每次詢問」一律拒絕。
    async fn gate(&self, tool: &str, summary: &str) -> Result<(), String> {
        let cfg = self.config.get().mcp_tool_server;
        #[cfg(test)]
        if let Some(a) = &self.approver_override {
            return super::modes::pre_gate(Some(a.as_ref()), &cfg, tool, summary, &self.audit).await.map(|_| ());
        }
        use tauri::Manager;
        let approver = self.app.as_ref().and_then(|a| a.try_state::<Arc<crate::computer::approval::TauriApprover>>());
        let approver_ref: Option<&dyn crate::computer::approval::Approver> =
            approver.as_ref().map(|s| s.inner().as_ref() as &dyn crate::computer::approval::Approver);
        super::modes::pre_gate(approver_ref, &cfg, tool, summary, &self.audit).await.map(|_| ())
    }

    /// 對外公布的工具清單：個別設為「停用」的工具不列出。
    fn visible_tools(&self) -> Vec<Tool> {
        self.visible_tools_for(&super::scope::ToolScope::Full)
    }

    /// 同上，再依範圍 token 的類別過濾（範圍決定看得到什麼、模式決定停用／詢問，兩者疊加）。
    fn visible_tools_for(&self, scope: &super::scope::ToolScope) -> Vec<Tool> {
        let cfg = self.config.get().mcp_tool_server;
        self.tool_router
            .list_all()
            .into_iter()
            .filter(|t| scope.allows(&t.name))
            .filter(|t| super::modes::mode_for(&cfg, &t.name) != crate::config::types::ToolMode::Disabled)
            .collect()
    }

    /// 取得 ComputerService（總開關與授權都在它裡面檢查）。
    fn computer(&self) -> Result<Arc<ComputerService>, String> {
        let app = self.app.as_ref().ok_or("電腦操作需要執行中的 AITerm 實例")?;
        app.try_state::<Arc<ComputerService>>()
            .map(|s| s.inner().clone())
            .ok_or_else(|| "電腦操作服務尚未就緒".to_string())
    }

    /// 所有 computer_* 工具的共同出口：交給 `computer::tools::execute`（授權、確認、稽核都在裡面）。
    async fn run_computer(&self, call: Call) -> Result<CallToolResult, McpError> {
        match self.computer() {
            Ok(c) => computer_result(execute_configured(&c, call).await),
            Err(e) => computer_result(Err(e)),
        }
    }

    #[tool(description = "List the desktop apps with visible windows that can be controlled (name, bundle id, pid, frontmost). Part of the computer-use tools; disabled by default and must be enabled in AITerm Settings → Computer Use.")]
    async fn computer_list_apps(&self) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::ListApps).await
    }

    #[tool(description = "Read an app's UI as an accessibility tree: one line per element with an id (e.g. 0.3.1), role, title and frame (x,y,w,h in screen points). Prefer computer_find when you know what you are looking for. The user is asked to approve the first use of each app.")]
    async fn computer_snapshot(
        &self,
        Parameters(a): Parameters<ComputerSnapshotArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Snapshot(a)).await
    }

    #[tool(description = "Find elements in an app by text (title/role) or role and get their ids directly — much cheaper than a full snapshot. Example: query=\"search\", or role=\"AXTextField\". The returned ids can be used immediately with computer_click / computer_type.")]
    async fn computer_find(
        &self,
        Parameters(a): Parameters<ComputerFindArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Find(a)).await
    }

    #[tool(description = "Read the text visible on screen in an app's front window (OCR) with the position of each piece of text. Use this for apps that expose no accessibility info (Chromium/Qt apps such as LINE), where snapshot/find come back almost empty. Then click with computer_click_text.")]
    async fn computer_read_screen(
        &self,
        Parameters(a): Parameters<ComputerReadScreenArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::ReadScreen(a)).await
    }

    #[tool(description = "Find a piece of text on screen (OCR) and click its centre — the way to click things in apps without accessibility info (e.g. a contact name or a search box placeholder in LINE). If several places match, pass index. The reply includes the resulting screen text.")]
    async fn computer_click_text(
        &self,
        Parameters(a): Parameters<ComputerClickTextArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::ClickText(a)).await
    }

    #[tool(description = "Launch an app by name (or bring it to the front), e.g. \"Safari\" or \"LINE\". The user is asked to approve the app the first time.")]
    async fn computer_open_app(
        &self,
        Parameters(a): Parameters<ComputerOpenAppArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::OpenApp(a)).await
    }

    #[tool(description = "Open an http/https web page in the default browser or in a named app (e.g. Safari). Other URL schemes are refused.")]
    async fn computer_open_url(
        &self,
        Parameters(a): Parameters<ComputerOpenUrlArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::OpenUrl(a)).await
    }

    #[tool(description = "List the icon-only buttons (glyphs with no text and no accessibility info, e.g. the phone/search icons in a chat header) in a region of the app window, left to right, with their positions. It cannot tell what each icon means — use the app's known layout. Then click one with computer_click_icon.")]
    async fn computer_find_icons(
        &self,
        Parameters(a): Parameters<ComputerFindIconsArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::FindIcons(a)).await
    }

    #[tool(description = "Click the Nth icon-only button in a window region (index 1-based; from=\"right\" counts from the right end). Always asks the user to confirm, because an unlabelled icon's purpose cannot be verified. The reply includes the resulting screen text.")]
    async fn computer_click_icon(
        &self,
        Parameters(a): Parameters<ComputerClickIconArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::ClickIcon(a)).await
    }

    #[tool(description = "Take a screenshot of one app's front window, or the whole main screen when app is omitted. Returns a PNG scaled to screen points, so coordinates in the image plus the stated origin are valid click coordinates.")]
    async fn computer_screenshot(
        &self,
        Parameters(a): Parameters<ComputerScreenshotArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Screenshot(a)).await
    }

    #[tool(description = "Click an element (by id from the latest snapshot/find/action result) or a screen coordinate. The reply includes the resulting screen, so you usually do not need another snapshot (set observe=false to skip). Clicking something labelled like Delete/Send/Pay always asks the user for confirmation first. Element ids go stale when the screen changes; use the ids from the newest result.")]
    async fn computer_click(
        &self,
        Parameters(a): Parameters<ComputerClickArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Click(a)).await
    }

    #[tool(description = "Type text into an app. Optionally pass an element id to focus a field first; otherwise the text goes to whatever currently has focus. Set replace=true to overwrite existing text. The reply reports the field's current content and the resulting screen — check it.")]
    async fn computer_type(
        &self,
        Parameters(a): Parameters<ComputerTypeArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Type(a)).await
    }

    #[tool(description = "Press a key or key combination in an app, e.g. \"return\", \"escape\", \"cmd+s\", \"cmd+shift+left\" (\"cmd\" is Command on macOS and Ctrl on Windows/Linux). To clear a field send \"cmd+a\" then \"delete\" as two calls (a bare delete removes one character). The reply reports the focused field's current content and the resulting screen. Cmd+Delete always asks the user for confirmation.")]
    async fn computer_key(
        &self,
        Parameters(a): Parameters<ComputerKeyArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Key(a)).await
    }

    #[tool(description = "Scroll in an app by lines (dy positive = up, dx positive = right), optionally at a screen coordinate. The reply includes the resulting screen.")]
    async fn computer_scroll(
        &self,
        Parameters(a): Parameters<ComputerScrollArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Scroll(a)).await
    }

    #[tool(description = "Run up to 10 click/type/key/scroll steps in order in ONE call and get the final screen back — use it when you already know the sequence (e.g. click the search box, type a name, press return). Stops at the first failure and reports progress. Every step still goes through the usual permission and confirmation checks.")]
    async fn computer_batch(
        &self,
        Parameters(a): Parameters<ComputerBatchArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.run_computer(Call::Batch(a)).await
    }

    #[tool(description = "List AITerm's configured database connections (id, name, type, database — no credentials).")]
    async fn list_connections(&self) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.gate("list_connections", "list_connections").await {
            return to_call_result(Err(e));
        }
        to_call_result(db_ops::list_connections(&self.config).await)
    }

    #[tool(description = "List schema names visible on a database connection. Connects automatically if not already connected.")]
    async fn list_schemas(
        &self,
        Parameters(ConnectionIdArgs { connection_id }): Parameters<ConnectionIdArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.gate("list_schemas", &format!("list_schemas connection_id={connection_id}")).await {
            return to_call_result(Err(e));
        }
        to_call_result(db_ops::list_schemas(&connection_id, &self.config, &self.secrets, &self.db_manager, &self.sidecar).await)
    }

    #[tool(description = "List tables and views in a schema on a database connection. Connects automatically if not already connected.")]
    async fn list_tables(
        &self,
        Parameters(ListTablesArgs { connection_id, schema }): Parameters<ListTablesArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.gate("list_tables", &format!("list_tables connection_id={connection_id} schema={schema}")).await {
            return to_call_result(Err(e));
        }
        to_call_result(db_ops::list_tables(&connection_id, &schema, &self.config, &self.secrets, &self.db_manager, &self.sidecar).await)
    }

    #[tool(description = "Get column metadata (name, type, nullable, default) for a table. Connects automatically if not already connected.")]
    async fn get_table_schema(
        &self,
        Parameters(TableSchemaArgs { connection_id, schema, table }): Parameters<TableSchemaArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.gate("get_table_schema", &format!("get_table_schema connection_id={connection_id} schema={schema} table={table}")).await {
            return to_call_result(Err(e));
        }
        to_call_result(db_ops::get_table_schema(&connection_id, &schema, &table, &self.config, &self.secrets, &self.db_manager, &self.sidecar).await)
    }

    #[tool(description = "Execute SQL on a database connection and return the result as JSON. Reads always run; writes follow the connection's write-guard level set in AITerm (read-only connections refuse writes, others may ask the user to approve first). Connects automatically if not already connected.")]
    async fn execute_query(
        &self,
        Parameters(ExecuteQueryArgs { connection_id, sql }): Parameters<ExecuteQueryArgs>,
    ) -> Result<CallToolResult, McpError> {
        use tauri::Manager;
        // 取得 GUI 核准介面；沒有（headless）就傳 None，由 db_ops 只拒絕「本來要問」的情況。
        let approver = self.app.as_ref().and_then(|a| a.try_state::<Arc<crate::computer::approval::TauriApprover>>());
        let approver_ref: Option<&dyn crate::computer::approval::Approver> = approver.as_ref().map(|s| s.inner().as_ref() as &dyn crate::computer::approval::Approver);
        to_call_result(db_ops::mcp_execute_query(&connection_id, &sql, approver_ref, &self.audit, &self.config, &self.secrets, &self.db_manager, &self.sidecar).await)
    }

    #[tool(description = "List notebooks in AITerm's knowledge base.")]
    async fn list_notebooks(&self) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.gate("list_notebooks", "list_notebooks").await {
            return to_call_result(Err(e));
        }
        to_call_result(kb_ops::list_notebooks(&self.kb_pool).await)
    }

    #[tool(description = "Semantic search over a knowledge base notebook's indexed documents. Returns the most relevant text chunks, each tagged with its source file path, location hint, and similarity score. Call list_notebooks first if you don't know the notebook_id.")]
    async fn search_documents(
        &self,
        Parameters(SearchDocumentsArgs { notebook_id, query, top_k }): Parameters<SearchDocumentsArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.gate("search_documents", &format!("search_documents notebook_id={notebook_id} query={query}")).await {
            return to_call_result(Err(e));
        }
        to_call_result(kb_ops::search_documents(&self.kb_pool, &self.config, &self.secrets, &notebook_id, &query, top_k).await)
    }

    #[tool(description = "Read a knowledge base document's full converted content by its exact path (as shown in search_documents results).")]
    async fn read_document(
        &self,
        Parameters(ReadDocumentArgs { notebook_id, path }): Parameters<ReadDocumentArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.gate("read_document", &format!("read_document notebook_id={notebook_id} path={path}")).await {
            return to_call_result(Err(e));
        }
        to_call_result(kb_ops::read_document(&self.kb_pool, &notebook_id, &path).await)
    }

    #[tool(description = "Spawn a new AITerm terminal tab, visible to the user, optionally running an initial command (e.g. 'claude' or 'codex') to start another coding agent in it. Pass cwd as your own current directory to avoid the spawned command's first-run trust prompt in an unfamiliar folder. Returns the new tab's id. Disabled by default — must be enabled in Settings.")]
    async fn spawn_tab(
        &self,
        Parameters(SpawnTabArgs { cwd, command }): Parameters<SpawnTabArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.require_coordination_enabled() {
            return to_call_result(Err(e));
        }
        if let Err(e) = self.gate("spawn_tab", &format!("spawn_tab cwd={} command={}", cwd.as_deref().unwrap_or("(預設)"), command.as_deref().unwrap_or("(無)"))).await {
            return to_call_result(Err(e));
        }
        let Some(app) = &self.app else {
            return to_call_result(Err(
                "spawn_tab requires a running AITerm app instance (not available in this context)".to_string(),
            ));
        };
        to_call_result(coordination_ops::spawn_tab(app, &self.pty_manager, &self.coordination_registry, cwd, command).await)
    }

    #[tool(description = "Send text (as if typed, followed by Enter) to a tab previously created by spawn_tab. Cannot target a tab the user opened by hand. If request_done_marker is true, this call blocks (up to 15s) waiting for the target to finish processing the text before sending a completion-marker request — it is not instant in that case. Disabled by default — must be enabled in Settings.")]
    async fn send_input(
        &self,
        Parameters(SendInputArgs { tab_id, text, request_done_marker }): Parameters<SendInputArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.require_coordination_enabled() {
            return to_call_result(Err(e));
        }
        if let Err(e) = self.gate("send_input", &format!("send_input tab_id={tab_id} text={}", text.chars().take(200).collect::<String>())).await {
            return to_call_result(Err(e));
        }
        to_call_result(coordination_ops::send_input(
            &self.pty_manager,
            &self.coordination_registry,
            &tab_id,
            &text,
            request_done_marker,
        ).await)
    }

    #[tool(description = "Check whether a spawn_tab-created tab is idle — either a terminal bell was observed since the last send_input (meaning the agent inside replied and is waiting for more input), or, if send_input was called with request_done_marker: true, the agent printed the requested completion marker — and get its recent output. Disabled by default — must be enabled in Settings.")]
    async fn get_tab_status(
        &self,
        Parameters(TabIdArgs { tab_id }): Parameters<TabIdArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.require_coordination_enabled() {
            return to_call_result(Err(e));
        }
        if let Err(e) = self.gate("get_tab_status", &format!("get_tab_status tab_id={tab_id}")).await {
            return to_call_result(Err(e));
        }
        to_call_result(coordination_ops::get_tab_status(&self.pty_manager, &self.coordination_registry, &tab_id))
    }

    #[tool(description = "Block until a spawn_tab-created tab becomes idle (see get_tab_status) or the timeout elapses, then return its status. Disabled by default — must be enabled in Settings.")]
    async fn wait_for_idle(
        &self,
        Parameters(WaitForIdleArgs { tab_id, timeout_seconds }): Parameters<WaitForIdleArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(e) = self.require_coordination_enabled() {
            return to_call_result(Err(e));
        }
        if let Err(e) = self.gate("wait_for_idle", &format!("wait_for_idle tab_id={tab_id}")).await {
            return to_call_result(Err(e));
        }
        to_call_result(coordination_ops::wait_for_idle(&self.pty_manager, &self.coordination_registry, &tab_id, timeout_seconds).await)
    }
}

#[tool_handler]
impl ServerHandler for AiTermTools {
    // 覆寫 call_tool：範圍外的工具（含被 list_tools 濾掉、客戶端直接用名字打的）一律拒絕，之後才走原本的路由與 gate。
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        if !super::scope::ToolScope::from_extensions(&context.extensions).allows(&request.name) {
            return Ok(CallToolResult::error(vec![ContentBlock::text(super::scope::NOT_AVAILABLE)]).into());
        }
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        self.tool_router.call(tcc).await
    }

    // 覆寫 `#[tool_handler]` 預設的 list_tools（巨集偵測到已存在就不再產生）：先濾掉停用的工具。
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let supports_cache_hints = context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
        Ok(ListToolsResult {
            result_type: Some(ResultType::COMPLETE),
            tools: self.visible_tools_for(&super::scope::ToolScope::from_extensions(&context.extensions)),
            meta: None,
            next_cursor: None,
            ttl_ms: supports_cache_hints.then_some(0),
            cache_scope: supports_cache_hints.then_some(CacheScope::Public),
        })
    }

    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(
            ServerCapabilities::builder().enable_tools().build(),
        )
        .with_server_info(Implementation::from_build_env())
        .with_protocol_version(ProtocolVersion::V_2024_11_05)
        .with_instructions(
            "Query AITerm's configured database connections and knowledge base notebooks. \
             Call list_connections or list_notebooks first to discover ids.".to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer::approval::{ApprovalKind, ApprovalRequest, Approver, Decision};
    use crate::computer::audit::AuditLog;
    use crate::config::types::ToolMode;

    struct Scripted(Decision, parking_lot::Mutex<Vec<ApprovalRequest>>);
    #[async_trait::async_trait]
    impl Approver for Scripted {
        async fn ask(&self, req: &ApprovalRequest) -> Decision {
            self.1.lock().push(req.clone());
            self.0
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        tools: AiTermTools,
        approver: Arc<Scripted>,
    }

    impl Fixture {
        fn new(decision: Decision, f: impl FnOnce(&mut crate::config::types::McpToolServerConfig)) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let config = Arc::new(ConfigStore::new_at(dir.path().join("config.toml")));
            config.update(|c| f(&mut c.mcp_tool_server)).unwrap();
            let approver = Arc::new(Scripted(decision, Default::default()));
            let mut tools = AiTermTools::new(
                Arc::new(DbManager::new()),
                config,
                Arc::new(SecretStore::new()),
                Arc::new(Db2SidecarState::new(dir.path().to_path_buf())),
                SqlitePool::connect_lazy("sqlite::memory:").unwrap(),
                Arc::new(PtyManager::new()),
                None,
                Arc::new(CoordinationRegistry::new()),
            );
            tools.audit = Arc::new(AuditLog::new(dir.path().join("mcp_audit.jsonl")));
            tools.approver_override = Some(approver.clone());
            Self { _dir: dir, tools, approver }
        }
        fn asked(&self) -> Vec<ApprovalRequest> {
            self.approver.1.lock().clone()
        }
        fn audit_rows(&self) -> Vec<crate::computer::audit::AuditEntry> {
            self.tools.audit.tail(50)
        }
    }

    fn text_of(r: &CallToolResult) -> String {
        serde_json::to_string(&r.content).unwrap()
    }

    #[tokio::test]
    async fn a_disabled_tool_is_missing_from_the_tool_list() {
        let all = Fixture::new(Decision::Deny, |_| {}).tools.visible_tools().len();
        assert_eq!(all, 27);
        let fx = Fixture::new(Decision::Deny, |c| {
            c.tool_modes.insert("list_notebooks".into(), ToolMode::Disabled);
        });
        let names: Vec<String> = fx.tools.visible_tools().iter().map(|t| t.name.to_string()).collect();
        assert_eq!(names.len(), all - 1);
        assert!(!names.iter().any(|n| n == "list_notebooks"));
        assert!(names.iter().any(|n| n == "search_documents"));
    }

    #[tokio::test]
    async fn a_disabled_tool_call_is_refused_and_audited() {
        let fx = Fixture::new(Decision::AllowOnce, |c| {
            c.tool_modes.insert("list_notebooks".into(), ToolMode::Disabled);
        });
        let r = fx.tools.list_notebooks().await.unwrap();
        assert_eq!(r.is_error, Some(true));
        assert!(text_of(&r).contains("停用"));
        assert_eq!(fx.audit_rows()[0].outcome, "disabled");
    }

    #[tokio::test]
    async fn the_coordination_master_switch_wins_and_never_asks() {
        let fx = Fixture::new(Decision::AllowOnce, |c| {
            c.coordination_enabled = false;
            c.tool_modes.insert("spawn_tab".into(), ToolMode::AlwaysConfirm);
        });
        let r = fx
            .tools
            .spawn_tab(Parameters(SpawnTabArgs { cwd: None, command: None }))
            .await
            .unwrap();
        assert_eq!(r.is_error, Some(true));
        assert!(text_of(&r).contains("Agent coordination tools are disabled"), "{}", text_of(&r));
        assert!(fx.asked().is_empty(), "總開關關著不應跳詢問框");
        assert!(fx.audit_rows().is_empty());
    }

    #[tokio::test]
    async fn spawn_tab_always_confirm_asks_and_a_denial_stops_it() {
        let fx = Fixture::new(Decision::Deny, |c| {
            c.coordination_enabled = true;
            c.tool_modes.insert("spawn_tab".into(), ToolMode::AlwaysConfirm);
        });
        let r = fx
            .tools
            .spawn_tab(Parameters(SpawnTabArgs { cwd: Some("/work".into()), command: Some("claude".into()) }))
            .await
            .unwrap();
        assert_eq!(r.is_error, Some(true));
        let asked = fx.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].kind, ApprovalKind::Tool);
        assert_eq!(asked[0].action, "spawn_tab");
        assert!(asked[0].detail.contains("/work") && asked[0].detail.contains("claude"), "{}", asked[0].detail);
        // 拒絕＝沒有往下執行：錯誤不是「需要執行中的 AITerm」（那是執行階段才會有的）。
        assert!(!text_of(&r).contains("requires a running AITerm"), "{}", text_of(&r));
        assert_eq!(fx.audit_rows()[0].outcome, "denied");
    }

    #[tokio::test]
    async fn spawn_tab_always_confirm_allowed_proceeds_to_execution() {
        let fx = Fixture::new(Decision::AllowOnce, |c| {
            c.coordination_enabled = true;
            c.tool_modes.insert("spawn_tab".into(), ToolMode::AlwaysConfirm);
        });
        let r = fx
            .tools
            .spawn_tab(Parameters(SpawnTabArgs { cwd: None, command: None }))
            .await
            .unwrap();
        // 測試沒有 AppHandle，所以走到執行階段會回這句。
        assert!(text_of(&r).contains("requires a running AITerm"), "{}", text_of(&r));
        assert_eq!(fx.asked().len(), 1);
        assert_eq!(fx.audit_rows()[0].outcome, "confirmed");
    }

    #[tokio::test]
    async fn send_input_summary_carries_tab_id_and_truncated_text() {
        let fx = Fixture::new(Decision::Deny, |c| {
            c.coordination_enabled = true;
            c.tool_modes.insert("send_input".into(), ToolMode::AlwaysConfirm);
        });
        let long = "Z".repeat(500);
        let _ = fx
            .tools
            .send_input(Parameters(SendInputArgs { tab_id: "tab-9".into(), text: long, request_done_marker: false }))
            .await
            .unwrap();
        let d = fx.asked()[0].detail.clone();
        assert!(d.contains("tab-9"));
        assert!(d.matches('Z').count() == 200, "{}", d.len());
    }

    #[tokio::test]
    async fn standard_default_behaves_exactly_as_before_and_does_not_audit() {
        let fx = Fixture::new(Decision::Deny, |c| c.coordination_enabled = true);
        let r = fx
            .tools
            .spawn_tab(Parameters(SpawnTabArgs { cwd: None, command: None }))
            .await
            .unwrap();
        assert!(text_of(&r).contains("requires a running AITerm"));
        assert!(fx.asked().is_empty());
        assert!(fx.audit_rows().is_empty());
    }

    #[tokio::test]
    async fn every_wired_tool_goes_through_the_gate() {
        // 把全部 11 個接線的工具設為停用 → 各自呼叫都要被擋在第一步。
        let wired = [
            "list_notebooks", "search_documents", "read_document", "spawn_tab", "send_input",
            "get_tab_status", "wait_for_idle", "list_connections", "list_schemas", "list_tables",
            "get_table_schema",
        ];
        let fx = Fixture::new(Decision::Deny, |c| {
            c.coordination_enabled = true;
            for t in wired {
                c.tool_modes.insert(t.into(), ToolMode::Disabled);
            }
        });
        let t = &fx.tools;
        let rs = vec![
            t.list_notebooks().await.unwrap(),
            t.search_documents(Parameters(SearchDocumentsArgs { notebook_id: "n".into(), query: "q".into(), top_k: None })).await.unwrap(),
            t.read_document(Parameters(ReadDocumentArgs { notebook_id: "n".into(), path: "p".into() })).await.unwrap(),
            t.spawn_tab(Parameters(SpawnTabArgs { cwd: None, command: None })).await.unwrap(),
            t.send_input(Parameters(SendInputArgs { tab_id: "t".into(), text: "x".into(), request_done_marker: false })).await.unwrap(),
            t.get_tab_status(Parameters(TabIdArgs { tab_id: "t".into() })).await.unwrap(),
            t.wait_for_idle(Parameters(WaitForIdleArgs { tab_id: "t".into(), timeout_seconds: Some(1) })).await.unwrap(),
            t.list_connections().await.unwrap(),
            t.list_schemas(Parameters(ConnectionIdArgs { connection_id: "c".into() })).await.unwrap(),
            t.list_tables(Parameters(ListTablesArgs { connection_id: "c".into(), schema: "s".into() })).await.unwrap(),
            t.get_table_schema(Parameters(TableSchemaArgs { connection_id: "c".into(), schema: "s".into(), table: "t".into() })).await.unwrap(),
        ];
        for (name, r) in wired.iter().zip(&rs) {
            assert_eq!(r.is_error, Some(true), "{name}");
            assert!(text_of(r).contains("停用"), "{name}: {}", text_of(r));
        }
        let rows = fx.audit_rows();
        assert_eq!(rows.len(), wired.len());
        for w in wired {
            assert!(rows.iter().any(|r| r.tool == w && r.outcome == "disabled"), "{w} 沒有稽核");
        }
    }
}
