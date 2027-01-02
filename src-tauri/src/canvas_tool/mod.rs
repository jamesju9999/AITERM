//! Ask AI 的「Agent 協作」內建工具：讓 Ask AI 把工作派給 Agent 協作的角色、查看板與結果。
//! 設計見 docs/superpowers/specs/2026-11-18-ask-ai-agent-canvas-tools-design.md。
//!
//! 跟電腦操作（`computer`）一樣是內建虛擬伺服器：工具清單由 `ai_chat` 依設定組出，
//! 執行走 `execute_mcp_tool`。建卡要使用者確認；其餘只讀。

pub mod ops;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

use crate::computer::audit::AuditLog;
use crate::config::{AppConfig, ConfigStore, ToolMode};
use crate::mcp_server::modes::mode_for;
use crate::mcp::types::{decode_tool_name, encode_tool_name, McpToolInfo, McpToolResult};
use crate::projects::ProjectRegistry;
use crate::tasks::agents;
use crate::tasks::scheduler::SchedulerHandle;

pub const BUILTIN_SERVER_ID: &str = "aiterm-canvas";
const BUILTIN_SERVER_NAME: &str = "AITerm Agent Canvas";
/// 使用者沒回應多久就當作拒絕。
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(300);
pub const CONFIRM_EVENT: &str = "canvas://confirm-dispatch";

/// 附加到系統提示詞的使用規則（只在工具真的給出去時附上）。
pub const PROMPT_HINT: &str = "Agent canvas tools: use them for work that is long-running or should run in the background by a team role. \
First call aiterm_canvas__canvas_list_agents to see who has the skills needed (for example a system connection), then \
aiterm_canvas__canvas_dispatch with a clear title and a complete instruction (what to do and what output you need). \
The user must approve every dispatch; if they decline or it times out, do not retry — tell them. After dispatching, report the card id and \
do not wait for the result; when the user later asks, use aiterm_canvas__canvas_read_card.";

/// 一次只允許一個待確認的派工。
#[derive(Default)]
pub struct CanvasConfirm {
    pending: Mutex<HashMap<String, oneshot::Sender<bool>>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Approved,
    Rejected,
    TimedOut,
}

impl CanvasConfirm {
    /// 送出確認請求並等使用者決定。已有待確認的請求時直接回 `Err`。
    pub async fn ask(&self, emit: impl FnOnce(&str, Value), mut payload: Value, timeout: Duration) -> Result<Decision, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let rx = {
            let mut p = self.pending.lock();
            if !p.is_empty() {
                return Err("有另一個派工正在等使用者確認，請稍後再派。".into());
            }
            let (tx, rx) = oneshot::channel();
            p.insert(id.clone(), tx);
            rx
        };
        payload["id"] = json!(id);
        emit(CONFIRM_EVENT, payload);
        let out = tokio::time::timeout(timeout, rx).await;
        self.pending.lock().remove(&id);
        Ok(match out {
            Ok(Ok(true)) => Decision::Approved,
            Ok(_) => Decision::Rejected,
            Err(_) => Decision::TimedOut,
        })
    }

    /// 前端回覆。請求已逾時或不存在回 `false`。
    pub fn decide(&self, id: &str, approve: bool) -> bool {
        match self.pending.lock().remove(id) {
            Some(tx) => tx.send(approve).is_ok(),
            None => false,
        }
    }
}

pub fn tool_infos(cfg: &AppConfig) -> Vec<McpToolInfo> {
    if !cfg.mcp_tool_server.agent_canvas_enabled {
        return Vec::new();
    }
    let mk = |name: &str, description: &str, schema: Value| McpToolInfo {
        server_id: BUILTIN_SERVER_ID.to_string(),
        server_name: BUILTIN_SERVER_NAME.to_string(),
        name: encode_tool_name(BUILTIN_SERVER_ID, name),
        description: description.to_string(),
        input_schema: schema,
    };
    let project = json!({ "type": "string", "description": "專案名稱或 id；只有一個專案開著時可省略" });
    let all = vec![
        mk(
            "canvas_list_projects",
            "List the projects currently open in AITerm's Agent canvas (name, id, folder).",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        mk(
            "canvas_list_agents",
            "List the roles (agents) of a project: name, id, kind (coder/verifier/reviewer/…), skills (system connections, database…) and whether it is busy. Only coders and verifiers can be dispatched to.",
            json!({ "type": "object", "properties": { "project": project }, "additionalProperties": false }),
        ),
        mk(
            "canvas_dispatch",
            "Dispatch a job to a coder or verifier role: creates a card that the role works on in the background. The user is asked to approve before anything is created. Returns the card id. Fails if the role is busy.",
            json!({
                "type": "object",
                "properties": {
                    "project": project,
                    "agent": { "type": "string", "description": "角色名稱或 id" },
                    "title": { "type": "string", "description": "卡片標題（80 字內）" },
                    "instruction": { "type": "string", "description": "完整指示：要做什麼、輸出要求（4000 字內）" }
                },
                "required": ["agent", "title", "instruction"],
                "additionalProperties": false
            }),
        ),
        mk(
            "canvas_list_cards",
            "List the cards on a project's board (title, id, status, role, kind), newest first. Optional status filter: planning, queued, running or done.",
            json!({ "type": "object", "properties": { "project": project, "status": { "type": "string" } }, "additionalProperties": false }),
        ),
        mk(
            "canvas_read_card",
            "Read a card's result: status, error, summary and the end of its conversation log. Says so when the card is not finished yet.",
            json!({ "type": "object", "properties": { "project": project, "card_id": { "type": "string" } }, "required": ["card_id"], "additionalProperties": false }),
        ),
    ];
    // 個別設為「停用」的工具不給模型看。
    all.into_iter()
        .filter(|t| {
            let name = builtin_tool_name(&t.name).unwrap_or("");
            mode_for(&cfg.mcp_tool_server, name) != ToolMode::Disabled
        })
        .collect()
}

/// 若 `encoded_name` 屬於這個內建伺服器，回傳原始工具名。
pub fn builtin_tool_name(encoded_name: &str) -> Option<&str> {
    let (server, tool) = decode_tool_name(encoded_name)?;
    (format!("{server}__") == encode_tool_name(BUILTIN_SERVER_ID, "")).then_some(tool)
}

fn arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("")
}

/// Ask AI 的入口。錯誤一律包成 `is_error` 的結果，讓模型讀得到原因。
pub async fn call<R: tauri::Runtime>(app: &AppHandle<R>, tool: &str, args: Value) -> McpToolResult {
    call_with_audit(app, tool, args, &crate::mcp_server::audit::open()).await
}

/// 同 `call`，稽核寫到指定的紀錄（測試用）。
pub async fn call_with_audit<R: tauri::Runtime>(app: &AppHandle<R>, tool: &str, args: Value, audit: &AuditLog) -> McpToolResult {
    let server_cfg = app.state::<Arc<ConfigStore>>().get().mcp_tool_server;
    // 分類總開關優先於工具模式。
    if !server_cfg.agent_canvas_enabled {
        return McpToolResult { content: "Agent 協作工具已停用，請使用者到設定 → MCP 工具伺服器開啟。".into(), is_error: true };
    }
    let mode = mode_for(&server_cfg, tool);
    if mode == ToolMode::Disabled {
        audit.append(tool, "MCP", "", "disabled");
        return McpToolResult { content: format!("工具 {tool} 已被停用。可到 AITerm 設定頁的「MCP 工具」調整它的執行模式。"), is_error: true };
    }
    match run(app, tool, &args, mode, audit).await {
        Ok(content) => McpToolResult { content, is_error: false },
        Err(content) => McpToolResult { content, is_error: true },
    }
}

async fn run<R: tauri::Runtime>(app: &AppHandle<R>, tool: &str, args: &Value, mode: ToolMode, audit: &AuditLog) -> Result<String, String> {
    let reg = app.state::<ProjectRegistry>();
    let projects = reg.all();
    if tool == "canvas_list_projects" {
        return Ok(ops::list_projects_text(&projects).await);
    }
    let project = ops::find_project(&projects, arg(args, "project"))?;
    let pool = &project.pool;
    match tool {
        "canvas_list_agents" => ops::list_agents_text(pool).await,
        "canvas_list_cards" => ops::list_cards_text(pool, args["status"].as_str()).await,
        "canvas_read_card" => ops::read_card_text(pool, &project.path, arg(args, "card_id")).await,
        "canvas_dispatch" => {
            let all = agents::list_agents(pool).await.map_err(|e| e.to_string())?;
            let agent = ops::find_agent(&all, arg(args, "agent"))?;
            let (title, instruction) = ops::validate_dispatch(agent, arg(args, "title"), arg(args, "instruction"))?;
            if ops::agent_busy(pool, &agent.id).await? {
                return Err(format!("「{}」現在有卡片在排隊或執行，請稍後再派，或改派別的角色。", agent.name));
            }
            let head_sha = if agent.kind == "verifier" { crate::tasks::scheduler::schedule_head_sha(pool).await } else { None };

            if mode == ToolMode::Auto {
                // 使用者在設定頁把派工設成「自動」：略過確認框，但留稽核。
                audit.append(tool, "MCP", &title, "auto");
            } else {
                let confirm = app.state::<Arc<CanvasConfirm>>();
                let handle = app.clone();
                let decision = confirm
                    .ask(move |name, payload| { let _ = handle.emit(name, payload); }, ops::confirm_payload(&project.name, agent, &title, &instruction), CONFIRM_TIMEOUT)
                    .await?;
                // standard 維持既有行為不寫稽核；always_confirm 的結果要記（與其他 MCP 工具一致）。
                let record = |outcome: &str| {
                    if mode == ToolMode::AlwaysConfirm {
                        audit.append(tool, "MCP", &title, outcome);
                    }
                };
                match decision {
                    Decision::Approved => record("confirmed"),
                    Decision::Rejected => {
                        record("denied");
                        return Err("使用者拒絕了這次派工。請告訴使用者，不要重試。".into());
                    }
                    Decision::TimedOut => {
                        record("denied");
                        return Err("使用者沒有在時限內回應，已取消派工。請告訴使用者，不要重試。".into());
                    }
                }
            }
            let id = ops::dispatch(pool, &project.path, agent, &title, &instruction, head_sha.as_deref()).await?;
            app.state::<SchedulerHandle>().poke();
            let _ = app.emit("tasks-updated", ());
            Ok(format!("已派工給「{}」，卡片 id：{id}。它會在背景執行；之後可用 canvas_read_card 查結果。", agent.name))
        }
        other => Err(format!("未知的工具：{other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(on: bool) -> AppConfig {
        let mut c = AppConfig::default();
        c.mcp_tool_server.agent_canvas_enabled = on;
        c
    }

    #[test]
    fn tools_are_hidden_unless_the_switch_is_on() {
        assert!(tool_infos(&cfg(false)).is_empty());
        let names: Vec<String> = tool_infos(&cfg(true)).into_iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            ["canvas_list_projects", "canvas_list_agents", "canvas_dispatch", "canvas_list_cards", "canvas_read_card"].map(|n| format!("aiterm_canvas__{n}"))
        );
    }

    #[test]
    fn only_dispatch_requires_the_content_fields() {
        let infos = tool_infos(&cfg(true));
        let d = infos.iter().find(|t| t.name.ends_with("canvas_dispatch")).unwrap();
        assert_eq!(d.input_schema["required"], json!(["agent", "title", "instruction"]));
    }

    #[test]
    fn builtin_names_are_recognised_and_others_are_not() {
        assert_eq!(builtin_tool_name("aiterm_canvas__canvas_dispatch"), Some("canvas_dispatch"));
        assert_eq!(builtin_tool_name("aiterm_computer__computer_click"), None);
        assert_eq!(builtin_tool_name("srv__x"), None);
    }

    #[tokio::test]
    async fn approval_resolves_the_waiting_request() {
        let c = Arc::new(CanvasConfirm::default());
        let seen = Arc::new(Mutex::new(None::<String>));
        let (c2, s2) = (c.clone(), seen.clone());
        let t = tokio::spawn(async move {
            c2.ask(move |_, p| { *s2.lock() = p["id"].as_str().map(String::from); }, json!({"title": "x"}), Duration::from_secs(5)).await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let id = seen.lock().clone().expect("事件應帶 id");
        assert!(c.decide(&id, true));
        assert_eq!(t.await.unwrap().unwrap(), Decision::Approved);
        assert!(!c.decide(&id, true), "同一個請求不能決定兩次");
    }

    #[tokio::test]
    async fn rejection_timeout_and_a_second_concurrent_request_are_handled() {
        let c = Arc::new(CanvasConfirm::default());
        let ids = Arc::new(Mutex::new(Vec::<String>::new()));
        let (c2, i2) = (c.clone(), ids.clone());
        let first = tokio::spawn(async move { c2.ask(move |_, p| i2.lock().push(p["id"].as_str().unwrap().into()), json!({}), Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        // 已有一個待確認時，第二個直接被擋。
        let blocked = c.ask(|_, _| {}, json!({}), Duration::from_secs(1)).await;
        assert!(blocked.unwrap_err().contains("另一個派工"));
        let id = ids.lock()[0].clone();
        c.decide(&id, false);
        assert_eq!(first.await.unwrap().unwrap(), Decision::Rejected);
        // 逾時視為沒回應，且清掉待確認，下一個請求可以進來。
        assert_eq!(c.ask(|_, _| {}, json!({}), Duration::from_millis(50)).await.unwrap(), Decision::TimedOut);
        assert!(c.pending.lock().is_empty());
    }

    // ── 接線：用 mock App 走完整條 call()（開關、專案、確認、建卡、查結果）──────────

    use crate::tasks::store;
    use tauri::Listener;

    struct Rig {
        app: tauri::App<tauri::test::MockRuntime>,
        project_pool: sqlx::SqlitePool,
        _dir: tempfile::TempDir,
    }

    /// `answer`：模擬前端對確認框的回覆（None＝不回應）。
    async fn rig(enabled: bool, answer: Option<bool>) -> Rig {
        rig_cfg(cfg(enabled), answer).await
    }

    async fn rig_cfg(config: AppConfig, answer: Option<bool>) -> Rig {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        h.manage(Arc::new(ConfigStore::from_config(config)));
        let confirm = Arc::new(CanvasConfirm::default());
        h.manage(confirm.clone());
        h.manage(SchedulerHandle { wake: Arc::new(tokio::sync::Notify::new()), cancels: Arc::new(Mutex::new(HashMap::new())) });
        let dir = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let project = reg.create(dir.path(), "請假專案", "").await.unwrap();
        agents::create_agent(
            &project.pool,
            &agents::NewAgent { kind: "coder", name: "小明", role: "coder", prompt_prefix: "", project_dir: "/tmp/repo", canvas_x: 0.0, canvas_y: 0.0 },
        )
        .await
        .unwrap();
        h.manage(reg);
        if let Some(approve) = answer {
            h.listen(CONFIRM_EVENT, move |e| {
                let v: Value = serde_json::from_str(e.payload()).unwrap();
                confirm.decide(v["id"].as_str().unwrap(), approve);
            });
        }
        Rig { app, project_pool: project.pool, _dir: dir }
    }

    fn dispatch_args() -> Value {
        json!({ "agent": "小明", "title": "查特休", "instruction": "去請假系統查剩餘特休時數" })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_approved_dispatch_creates_the_card_and_the_result_can_be_read_back() {
        let r = rig(true, Some(true)).await;
        let h = r.app.handle();
        let res = call(h, "canvas_dispatch", dispatch_args()).await;
        assert!(!res.is_error, "{}", res.content);
        let cards = store::list_tasks(&r.project_pool).await.unwrap();
        assert_eq!(cards.len(), 1);
        assert!(res.content.contains(&cards[0].id) && cards[0].body.contains("去請假系統查剩餘特休時數") && cards[0].body.starts_with(ops::MARK));
        // 看板與結果都查得到；還沒做完會說明。
        assert!(call(h, "canvas_list_cards", json!({})).await.content.contains("查特休"));
        assert!(call(h, "canvas_read_card", json!({ "card_id": cards[0].id })).await.content.contains("還沒完成"));
        let agents = call(h, "canvas_list_agents", json!({})).await;
        assert!(agents.content.contains("小明") && agents.content.contains("忙碌中"), "{}", agents.content);
        // 同一個角色忙碌時，第二次派工不會跳確認框也不會建卡。
        let again = call(h, "canvas_dispatch", dispatch_args()).await;
        assert!(again.is_error && again.content.contains("排隊或執行"), "{}", again.content);
        assert_eq!(store::list_tasks(&r.project_pool).await.unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rejected_dispatch_creates_nothing_and_tells_the_model_not_to_retry() {
        let r = rig(true, Some(false)).await;
        let res = call(r.app.handle(), "canvas_dispatch", dispatch_args()).await;
        assert!(res.is_error && res.content.contains("拒絕") && res.content.contains("不要重試"), "{}", res.content);
        assert!(store::list_tasks(&r.project_pool).await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_the_switch_off_every_tool_is_refused_and_nothing_is_asked() {
        let r = rig(false, Some(true)).await;
        for tool in ["canvas_list_projects", "canvas_list_agents", "canvas_dispatch", "canvas_list_cards", "canvas_read_card"] {
            let res = call(r.app.handle(), tool, dispatch_args()).await;
            assert!(res.is_error && res.content.contains("已停用"), "{tool}: {}", res.content);
        }
        assert!(store::list_tasks(&r.project_pool).await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bad_input_is_refused_before_any_confirmation_is_shown() {
        let r = rig(true, None).await; // 沒人回應：若真的送出確認，這個測試會卡在 5 分鐘逾時
        let h = r.app.handle();
        let no_agent = call(h, "canvas_dispatch", json!({ "agent": "ghost", "title": "t", "instruction": "i" })).await;
        assert!(no_agent.is_error && no_agent.content.contains("找不到角色"), "{}", no_agent.content);
        let no_title = call(h, "canvas_dispatch", json!({ "agent": "小明", "title": " ", "instruction": "i" })).await;
        assert!(no_title.is_error && no_title.content.contains("title"), "{}", no_title.content);
        let bad_project = call(h, "canvas_list_agents", json!({ "project": "不存在" })).await;
        assert!(bad_project.is_error && bad_project.content.contains("找不到專案"), "{}", bad_project.content);
        let projects = call(h, "canvas_list_projects", json!({})).await;
        assert!(!projects.is_error && projects.content.contains("請假專案"));
    }

    // ── 工具模式 ──

    use crate::config::ToolMode;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn cfg_mode(tool: &str, mode: ToolMode) -> AppConfig {
        let mut c = cfg(true);
        c.mcp_tool_server.tool_modes.insert(tool.into(), mode);
        c
    }

    fn audit_log() -> (tempfile::TempDir, AuditLog) {
        let d = tempfile::tempdir().unwrap();
        let l = AuditLog::new(d.path().join("mcp_audit.jsonl"));
        (d, l)
    }

    /// 統計確認事件發出幾次（與回覆用的監聽器分開）。
    fn count_confirms(r: &Rig) -> Arc<AtomicUsize> {
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        r.app.handle().listen(CONFIRM_EVENT, move |_| { n2.fetch_add(1, Ordering::SeqCst); });
        n
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn auto_dispatch_skips_the_confirmation_and_is_audited() {
        let r = rig_cfg(cfg_mode("canvas_dispatch", ToolMode::Auto), Some(false)).await; // 若真的問了，回覆是拒絕→測試會紅
        let asked = count_confirms(&r);
        let (_d, log) = audit_log();
        let res = call_with_audit(r.app.handle(), "canvas_dispatch", dispatch_args(), &log).await;
        assert!(!res.is_error, "{}", res.content);
        assert_eq!(asked.load(Ordering::SeqCst), 0, "auto 不應發出確認事件");
        assert_eq!(store::list_tasks(&r.project_pool).await.unwrap().len(), 1);
        let rows = log.tail(10);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].tool.as_str(), rows[0].outcome.as_str()), ("canvas_dispatch", "auto"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn standard_dispatch_still_asks_and_writes_no_audit() {
        let r = rig_cfg(cfg(true), Some(true)).await;
        let asked = count_confirms(&r);
        let (_d, log) = audit_log();
        let res = call_with_audit(r.app.handle(), "canvas_dispatch", dispatch_args(), &log).await;
        assert!(!res.is_error, "{}", res.content);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(log.tail(10).is_empty(), "standard 維持既有行為，不新增稽核");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn always_confirm_dispatch_asks_exactly_once_and_audits_the_outcome() {
        for (answer, outcome) in [(true, "confirmed"), (false, "denied")] {
            let r = rig_cfg(cfg_mode("canvas_dispatch", ToolMode::AlwaysConfirm), Some(answer)).await;
            let asked = count_confirms(&r);
            let (_d, log) = audit_log();
            let res = call_with_audit(r.app.handle(), "canvas_dispatch", dispatch_args(), &log).await;
            assert_eq!(res.is_error, !answer, "{}", res.content);
            assert_eq!(asked.load(Ordering::SeqCst), 1, "不可再多問第二次");
            let rows = log.tail(10);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].outcome, outcome);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disabled_tools_are_filtered_out_refused_and_audited() {
        let c = cfg_mode("canvas_dispatch", ToolMode::Disabled);
        let names: Vec<String> = tool_infos(&c).into_iter().map(|t| t.name).collect();
        assert_eq!(names.len(), 4);
        assert!(!names.iter().any(|n| n.ends_with("canvas_dispatch")));
        let r = rig_cfg(c, Some(true)).await;
        let asked = count_confirms(&r);
        let (_d, log) = audit_log();
        let res = call_with_audit(r.app.handle(), "canvas_dispatch", dispatch_args(), &log).await;
        assert!(res.is_error && res.content.contains("停用"), "{}", res.content);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert!(store::list_tasks(&r.project_pool).await.unwrap().is_empty());
        assert_eq!(log.tail(10)[0].outcome, "disabled");

        // 低風險工具也能停用。
        let c = cfg_mode("canvas_list_cards", ToolMode::Disabled);
        assert!(!tool_infos(&c).iter().any(|t| t.name.ends_with("canvas_list_cards")));
        let r = rig_cfg(c, None).await;
        let res = call_with_audit(r.app.handle(), "canvas_list_cards", json!({}), &log).await;
        assert!(res.is_error && res.content.contains("停用"), "{}", res.content);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_master_switch_wins_over_the_mode() {
        let mut c = cfg_mode("canvas_dispatch", ToolMode::Auto);
        c.mcp_tool_server.agent_canvas_enabled = false;
        assert!(tool_infos(&c).is_empty());
        let r = rig_cfg(c, Some(true)).await;
        let (_d, log) = audit_log();
        let res = call_with_audit(r.app.handle(), "canvas_dispatch", dispatch_args(), &log).await;
        assert!(res.is_error && res.content.contains("已停用") && !res.content.contains("工具 canvas_dispatch"), "{}", res.content);
        assert!(store::list_tasks(&r.project_pool).await.unwrap().is_empty());
        assert!(log.tail(10).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn low_risk_tools_set_to_auto_behave_as_standard() {
        let r = rig_cfg(cfg_mode("canvas_list_projects", ToolMode::Auto), None).await;
        let (_d, log) = audit_log();
        let res = call_with_audit(r.app.handle(), "canvas_list_projects", json!({}), &log).await;
        assert!(!res.is_error && res.content.contains("請假專案"), "{}", res.content);
        assert!(log.tail(10).is_empty());
        assert_eq!(tool_infos(&cfg_mode("canvas_list_projects", ToolMode::Auto)).len(), 5);
    }
}
