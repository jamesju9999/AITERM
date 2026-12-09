//! MCP 工具的執行模式：風險分類與純邏輯（不碰 I/O）。
//! 設計見 docs/superpowers/specs/2026-12-09-mcp-tool-modes-design.md。

use crate::computer::approval::{ApprovalKind, ApprovalRequest, Approver, Decision};
use crate::computer::audit::AuditLog;
use crate::config::types::{McpToolServerConfig, ToolMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Danger {
    Low,
    High,
}

pub const HIGH_RISK: &[&str] = &[
    "computer_click",
    "computer_click_text",
    "computer_click_icon",
    "computer_type",
    "computer_key",
    "computer_batch",
    "computer_open_app",
    "computer_open_url",
    "execute_query",
    "spawn_tab",
    "send_input",
    "canvas_dispatch",
];

pub const LOW_RISK: &[&str] = &[
    "computer_list_apps",
    "computer_snapshot",
    "computer_find",
    "computer_read_screen",
    "computer_find_icons",
    "computer_screenshot",
    "computer_scroll",
    "list_connections",
    "list_schemas",
    "list_tables",
    "get_table_schema",
    "list_notebooks",
    "search_documents",
    "read_document",
    "get_tab_status",
    "wait_for_idle",
    "canvas_list_projects",
    "canvas_list_agents",
    "canvas_list_cards",
    "canvas_read_card",
];

pub fn danger(tool: &str) -> Danger {
    if LOW_RISK.contains(&tool) {
        Danger::Low
    } else {
        // 不在低風險表的一律當高風險（未知工具保守）。
        Danger::High
    }
}

pub fn allowed_modes(tool: &str) -> &'static [ToolMode] {
    match danger(tool) {
        Danger::High => &[
            ToolMode::Standard,
            ToolMode::AlwaysConfirm,
            ToolMode::Auto,
            ToolMode::Disabled,
        ],
        Danger::Low => &[ToolMode::Standard, ToolMode::Disabled],
    }
}

/// 有效模式：個別設定（合法才算）→ 高風險工具用 default_mode → 低風險 Standard。
pub fn mode_for(cfg: &McpToolServerConfig, tool: &str) -> ToolMode {
    if let Some(m) = cfg.tool_modes.get(tool) {
        if allowed_modes(tool).contains(m) {
            return *m;
        }
        // 低風險工具寫了不合法的模式 → 視為 Standard（忽略）。
        return ToolMode::Standard;
    }
    match danger(tool) {
        Danger::High => cfg.default_mode,
        Danger::Low => ToolMode::Standard,
    }
}

/// 儲存設定前的檢查。未知工具名不報錯（舊設定留著的名字不應擋住儲存）。
pub fn validate(cfg: &McpToolServerConfig) -> Result<(), String> {
    if cfg.default_mode == ToolMode::Disabled {
        return Err("預設模式不可為「停用」，請改為個別工具停用".to_string());
    }
    for (tool, mode) in &cfg.tool_modes {
        let known = HIGH_RISK.contains(&tool.as_str()) || LOW_RISK.contains(&tool.as_str());
        if known && !allowed_modes(tool).contains(mode) {
            return Err(format!("工具 {tool} 不支援模式 {mode:?}"));
        }
    }
    Ok(())
}

/// 設定畫面的分組。
pub fn category(tool: &str) -> &'static str {
    match tool {
        t if t.starts_with("computer_") => "computer",
        t if t.starts_with("canvas_") => "canvas",
        "execute_query" | "list_connections" | "list_schemas" | "list_tables"
        | "get_table_schema" => "database",
        "list_notebooks" | "search_documents" | "read_document" => "knowledge",
        "spawn_tab" | "send_input" | "get_tab_status" | "wait_for_idle" => "coordination",
        _ => "other",
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CatalogEntry {
    pub name: &'static str,
    pub category: &'static str,
    /// "low" | "high"
    pub danger: &'static str,
    pub allowed_modes: Vec<ToolMode>,
}

/// 設定畫面用的工具目錄：依類別（電腦操作、資料庫、知識庫、協作、Canvas）排序。
pub fn catalog() -> Vec<CatalogEntry> {
    const ORDER: [&str; 5] = ["computer", "database", "knowledge", "coordination", "canvas"];
    let mut v: Vec<CatalogEntry> = HIGH_RISK
        .iter()
        .chain(LOW_RISK)
        .map(|&name| CatalogEntry {
            name,
            category: category(name),
            danger: match danger(name) {
                Danger::High => "high",
                Danger::Low => "low",
            },
            allowed_modes: allowed_modes(name).to_vec(),
        })
        .collect();
    // 穩定排序：類別順序優先，同類別維持高風險在前、表內順序。
    v.sort_by_key(|e| ORDER.iter().position(|c| *c == e.category).unwrap_or(ORDER.len()));
    v
}

/// 新舊設定的模式差異，每項一行 `<工具或default>: 舊 → 新`。
pub fn mode_changes(old: &McpToolServerConfig, new: &McpToolServerConfig) -> Vec<String> {
    let mut out = Vec::new();
    if old.default_mode != new.default_mode {
        out.push(format!("default: {:?} → {:?}", old.default_mode, new.default_mode));
    }
    let names: std::collections::BTreeSet<&String> =
        old.tool_modes.keys().chain(new.tool_modes.keys()).collect();
    for n in names {
        let (a, b) = (mode_for(old, n), mode_for(new, n));
        if a != b {
            out.push(format!("{n}: {a:?} → {b:?}"));
        }
    }
    out
}

/// 每個工具方法的第一步。disabled → Err；always_confirm → 用 approver 問
/// （允許這次或「一律允許」都只當這次；拒絕／逾時／沒有 approver → Err）；standard／auto → Ok。
/// 回傳有效模式。非電腦工具在非 standard 時記一行 `mcp_audit.jsonl`（`computer_*` 由電腦操作自己記）。
pub async fn pre_gate(
    approver: Option<&dyn Approver>,
    cfg: &McpToolServerConfig,
    tool: &str,
    summary: &str,
    audit: &AuditLog,
) -> Result<ToolMode, String> {
    let mode = mode_for(cfg, tool);
    let audited = !tool.starts_with("computer_");
    let record = |outcome: &str| {
        if audited {
            audit.append(tool, "MCP", summary, outcome);
        }
    };
    match mode {
        ToolMode::Standard => Ok(mode),
        ToolMode::Auto => {
            record("auto");
            Ok(mode)
        }
        ToolMode::Disabled => {
            record("disabled");
            Err(format!("工具 {tool} 已被停用。可到 AITerm 設定頁的「MCP 工具」調整它的執行模式。"))
        }
        ToolMode::AlwaysConfirm => {
            let decision = match approver {
                Some(a) => {
                    a.ask(&ApprovalRequest {
                        kind: ApprovalKind::Tool,
                        app: "MCP".to_string(),
                        action: tool.to_string(),
                        detail: summary.to_string(),
                    })
                    .await
                }
                None => Decision::Deny,
            };
            match decision {
                // 「一律允許」在這裡只當這次：每次詢問就是每次都問。
                Decision::AllowOnce | Decision::AllowAlways => {
                    record("confirmed");
                    Ok(mode)
                }
                Decision::Deny => {
                    record("denied");
                    Err(format!("使用者拒絕了工具 {tool} 的這次呼叫（或沒有可以詢問使用者的介面、逾時）。"))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas_tool;
    use crate::computer;
    use crate::config::types::AppConfig;
    use crate::mcp::types::decode_tool_name;
    use crate::mcp_server::tools::AiTermTools;

    fn cfg_with(default: ToolMode, pairs: &[(&str, ToolMode)]) -> McpToolServerConfig {
        let mut c = McpToolServerConfig::default();
        c.default_mode = default;
        for (k, v) in pairs {
            c.tool_modes.insert((*k).to_string(), *v);
        }
        c
    }

    #[test]
    fn old_config_without_the_new_fields_deserializes_to_all_standard() {
        let c: McpToolServerConfig =
            serde_json::from_str(r#"{"enabled":true,"port":8318}"#).unwrap();
        assert_eq!(c.default_mode, ToolMode::Standard);
        assert!(c.tool_modes.is_empty());
        for t in HIGH_RISK.iter().chain(LOW_RISK) {
            assert_eq!(mode_for(&c, t), ToolMode::Standard, "{t}");
        }
        assert!(validate(&c).is_ok());
    }

    /// 手改 config.toml 會繞過 `validate`（載入路徑不驗證），所以 `mode_for` 本身必須安全。
    #[test]
    fn hand_edited_toml_with_invalid_tool_modes_is_handled_safely_by_mode_for() {
        let toml_src = r#"
[mcp_tool_server]
enabled = true
default_mode = "disabled"

[mcp_tool_server.tool_modes]
list_notebooks = "auto"
read_document = "always_confirm"
spawn_tab = "auto"
"#;
        let cfg: AppConfig = toml::from_str(toml_src).unwrap();
        let c = &cfg.mcp_tool_server;
        // 低風險工具的不合法模式一律忽略，視為 standard（不會被放寬成 auto／每次詢問）。
        assert_eq!(mode_for(c, "list_notebooks"), ToolMode::Standard);
        assert_eq!(mode_for(c, "read_document"), ToolMode::Standard);
        // 合法的個別設定照用。
        assert_eq!(mode_for(c, "spawn_tab"), ToolMode::Auto);
        // 全域預設被手改成 disabled：載入不擋；沒個別設定的高風險工具會是 disabled（較嚴，fail-closed），
        // 低風險工具不吃全域預設，仍是 standard。
        assert_eq!(mode_for(c, "send_input"), ToolMode::Disabled);
        assert_eq!(mode_for(c, "get_tab_status"), ToolMode::Standard);
        // 儲存路徑的 validate 仍會擋這份設定。
        assert!(validate(c).is_err());
    }

    #[test]
    fn tool_mode_serializes_as_snake_case() {
        assert_eq!(serde_json::to_string(&ToolMode::AlwaysConfirm).unwrap(), "\"always_confirm\"");
        assert_eq!(serde_json::from_str::<ToolMode>("\"auto\"").unwrap(), ToolMode::Auto);
    }

    #[test]
    fn mode_for_prefers_the_tool_setting_then_the_default_for_high_risk_only() {
        let c = cfg_with(ToolMode::Auto, &[("spawn_tab", ToolMode::AlwaysConfirm)]);
        assert_eq!(mode_for(&c, "spawn_tab"), ToolMode::AlwaysConfirm);
        assert_eq!(mode_for(&c, "send_input"), ToolMode::Auto); // 高風險沒設 → default
        assert_eq!(mode_for(&c, "list_notebooks"), ToolMode::Standard); // 低風險不吃 default
        let c = cfg_with(ToolMode::Standard, &[("list_notebooks", ToolMode::Disabled)]);
        assert_eq!(mode_for(&c, "list_notebooks"), ToolMode::Disabled);
    }

    #[test]
    fn a_low_risk_tool_never_gets_always_confirm_or_auto() {
        for m in [ToolMode::AlwaysConfirm, ToolMode::Auto] {
            let c = cfg_with(ToolMode::Standard, &[("list_notebooks", m)]);
            assert_eq!(mode_for(&c, "list_notebooks"), ToolMode::Standard);
            let e = validate(&c).unwrap_err();
            assert!(e.contains("list_notebooks"), "{e}");
        }
    }

    #[test]
    fn the_default_mode_cannot_be_disabled() {
        assert!(validate(&cfg_with(ToolMode::Disabled, &[])).is_err());
        assert!(validate(&cfg_with(ToolMode::Auto, &[])).is_ok());
    }

    #[test]
    fn unknown_tool_names_are_ignored_and_treated_as_high_risk() {
        let c = cfg_with(ToolMode::Standard, &[("nope", ToolMode::Auto)]);
        assert!(validate(&c).is_ok());
        assert_eq!(danger("nope"), Danger::High);
        assert_eq!(allowed_modes("nope").len(), 4);
        // 不認得的工具沒有個別設定時用 default_mode（保守＝視為高風險）
        let c = cfg_with(ToolMode::AlwaysConfirm, &[]);
        assert_eq!(mode_for(&c, "nope"), ToolMode::AlwaysConfirm);
    }

    #[test]
    fn allowed_modes_match_the_risk() {
        assert_eq!(
            allowed_modes("spawn_tab"),
            &[ToolMode::Standard, ToolMode::AlwaysConfirm, ToolMode::Auto, ToolMode::Disabled]
        );
        assert_eq!(allowed_modes("list_notebooks"), &[ToolMode::Standard, ToolMode::Disabled]);
    }

    #[test]
    fn categories_are_assigned() {
        assert_eq!(category("computer_click"), "computer");
        assert_eq!(category("execute_query"), "database");
        assert_eq!(category("list_tables"), "database");
        assert_eq!(category("read_document"), "knowledge");
        assert_eq!(category("spawn_tab"), "coordination");
        assert_eq!(category("canvas_dispatch"), "canvas");
    }

    /// 目錄不漂移：實際註冊的每個工具都必須有風險分類與類別。
    #[test]
    fn every_registered_tool_has_a_category_and_a_risk() {
        let mut names: Vec<String> = AiTermTools::tool_router()
            .list_all()
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        let server_count = names.len();
        assert_eq!(server_count, 27, "MCP server 工具數變了：{names:?}");
        for info in computer::tools::tool_infos() {
            let (_, n) = decode_tool_name(&info.name).unwrap();
            names.push(n.to_string());
        }
        let mut cfg = AppConfig::default();
        cfg.mcp_tool_server.agent_canvas_enabled = true;
        let canvas = canvas_tool::tool_infos(&cfg);
        assert!(!canvas.is_empty());
        for info in canvas {
            let (_, n) = decode_tool_name(&info.name).unwrap();
            names.push(n.to_string());
        }
        assert_eq!(HIGH_RISK.len(), 12);
        for h in HIGH_RISK {
            assert!(!LOW_RISK.contains(h), "兩表重疊：{h}");
        }
        for n in &names {
            assert!(
                HIGH_RISK.contains(&n.as_str()) || LOW_RISK.contains(&n.as_str()),
                "工具 {n} 沒有風險分類"
            );
            assert_ne!(category(n), "other", "工具 {n} 沒有類別");
        }
        // 反向：表裡每個名字都真的存在（避免表裡有幽靈工具）
        for t in HIGH_RISK.iter().chain(LOW_RISK) {
            assert!(names.iter().any(|n| n == t), "分類表有不存在的工具 {t}");
        }
    }

    #[test]
    fn catalog_lists_every_tool_once_with_risk_and_allowed_modes() {
        let c = catalog();
        assert_eq!(c.len(), HIGH_RISK.len() + LOW_RISK.len());
        let spawn = c.iter().find(|e| e.name == "spawn_tab").unwrap();
        assert_eq!(spawn.category, "coordination");
        assert_eq!(spawn.danger, "high");
        assert_eq!(spawn.allowed_modes.len(), 4);
        let kb = c.iter().find(|e| e.name == "list_notebooks").unwrap();
        assert_eq!(kb.danger, "low");
        assert_eq!(kb.allowed_modes, vec![ToolMode::Standard, ToolMode::Disabled]);
        let json = serde_json::to_value(spawn).unwrap();
        assert_eq!(json["allowed_modes"][1], "always_confirm");
        // 類別順序：電腦操作、資料庫、知識庫、協作、Canvas
        let order: Vec<&str> = {
            let mut v: Vec<&str> = Vec::new();
            for e in &c {
                if v.last() != Some(&e.category) {
                    v.push(e.category);
                }
            }
            v
        };
        assert_eq!(order, ["computer", "database", "knowledge", "coordination", "canvas"]);
    }

    #[test]
    fn mode_changes_reports_each_difference_and_nothing_when_equal() {
        let a = cfg_with(ToolMode::Standard, &[("spawn_tab", ToolMode::AlwaysConfirm)]);
        assert!(mode_changes(&a, &a.clone()).is_empty());
        let b = cfg_with(
            ToolMode::Auto,
            &[("spawn_tab", ToolMode::Disabled), ("list_tables", ToolMode::Disabled)],
        );
        let ch = mode_changes(&a, &b);
        assert_eq!(ch.len(), 3, "{ch:?}");
        assert!(ch.contains(&"default: Standard → Auto".to_string()), "{ch:?}");
        assert!(ch.contains(&"spawn_tab: AlwaysConfirm → Disabled".to_string()), "{ch:?}");
        assert!(ch.contains(&"list_tables: Standard → Disabled".to_string()), "{ch:?}");
        // 移除個別設定 = 回到預設（有效模式沒變時不算變更）
        let c = cfg_with(ToolMode::Standard, &[]);
        let ch = mode_changes(&a, &c);
        assert_eq!(ch, vec!["spawn_tab: AlwaysConfirm → Standard".to_string()]);
    }

    // ── pre_gate ──

    struct Scripted(Decision, parking_lot::Mutex<Vec<ApprovalRequest>>);
    impl Scripted {
        fn new(d: Decision) -> Self {
            Self(d, Default::default())
        }
        fn asked(&self) -> Vec<ApprovalRequest> {
            self.1.lock().clone()
        }
    }
    #[async_trait::async_trait]
    impl Approver for Scripted {
        async fn ask(&self, req: &ApprovalRequest) -> Decision {
            self.1.lock().push(req.clone());
            self.0
        }
    }

    fn audit() -> (tempfile::TempDir, AuditLog) {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("mcp_audit.jsonl"));
        (dir, log)
    }

    #[tokio::test]
    async fn disabled_is_refused_without_asking_and_audited() {
        let (_d, log) = audit();
        let ap = Scripted::new(Decision::AllowOnce);
        let c = cfg_with(ToolMode::Standard, &[("spawn_tab", ToolMode::Disabled)]);
        let e = pre_gate(Some(&ap), &c, "spawn_tab", "s", &log).await.unwrap_err();
        assert!(e.contains("停用") && e.contains("設定"), "{e}");
        assert!(ap.asked().is_empty());
        let rows = log.tail(10);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].tool.as_str(), rows[0].outcome.as_str()), ("spawn_tab", "disabled"));
    }

    #[tokio::test]
    async fn always_confirm_asks_once_with_the_tool_request_shape() {
        let (_d, log) = audit();
        let ap = Scripted::new(Decision::AllowOnce);
        let c = cfg_with(ToolMode::Standard, &[("send_input", ToolMode::AlwaysConfirm)]);
        let m = pre_gate(Some(&ap), &c, "send_input", "tab=1 text=ls", &log).await.unwrap();
        assert_eq!(m, ToolMode::AlwaysConfirm);
        let asked = ap.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].kind, ApprovalKind::Tool);
        assert_eq!(asked[0].app, "MCP");
        assert_eq!(asked[0].action, "send_input");
        assert_eq!(asked[0].detail, "tab=1 text=ls");
        assert_eq!(log.tail(10)[0].outcome, "confirmed");
    }

    #[tokio::test]
    async fn always_confirm_allow_always_counts_as_this_time_only() {
        let (_d, log) = audit();
        let ap = Scripted::new(Decision::AllowAlways);
        let c = cfg_with(ToolMode::AlwaysConfirm, &[]);
        assert!(pre_gate(Some(&ap), &c, "spawn_tab", "s", &log).await.is_ok());
        assert!(pre_gate(Some(&ap), &c, "spawn_tab", "s", &log).await.is_ok());
        assert_eq!(ap.asked().len(), 2, "每次都要問");
    }

    #[tokio::test]
    async fn always_confirm_deny_and_missing_approver_are_refused_and_audited_as_denied() {
        let (_d, log) = audit();
        let ap = Scripted::new(Decision::Deny);
        let c = cfg_with(ToolMode::AlwaysConfirm, &[]);
        assert!(pre_gate(Some(&ap), &c, "spawn_tab", "s", &log).await.is_err());
        assert!(pre_gate(None, &c, "spawn_tab", "s", &log).await.is_err());
        let rows = log.tail(10);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.outcome == "denied"));
    }

    #[tokio::test]
    async fn standard_and_auto_never_ask_and_only_auto_is_audited() {
        let (_d, log) = audit();
        let ap = Scripted::new(Decision::Deny);
        let std_cfg = cfg_with(ToolMode::Standard, &[]);
        assert_eq!(pre_gate(Some(&ap), &std_cfg, "spawn_tab", "s", &log).await.unwrap(), ToolMode::Standard);
        assert!(log.tail(10).is_empty(), "standard 不記稽核");
        let auto_cfg = cfg_with(ToolMode::Auto, &[]);
        assert_eq!(pre_gate(Some(&ap), &auto_cfg, "spawn_tab", "s", &log).await.unwrap(), ToolMode::Auto);
        assert!(ap.asked().is_empty());
        let rows = log.tail(10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].outcome, "auto");
        assert_eq!(rows[0].tool, "spawn_tab");
    }

    #[tokio::test]
    async fn computer_tools_are_not_audited_here() {
        let (_d, log) = audit();
        let ap = Scripted::new(Decision::AllowOnce);
        for mode in [ToolMode::Auto, ToolMode::AlwaysConfirm, ToolMode::Disabled] {
            let c = cfg_with(ToolMode::Standard, &[("computer_click", mode)]);
            let _ = pre_gate(Some(&ap), &c, "computer_click", "s", &log).await;
        }
        assert!(log.tail(10).is_empty());
    }
}
