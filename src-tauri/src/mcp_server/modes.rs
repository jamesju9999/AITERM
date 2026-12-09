//! MCP 工具的執行模式：風險分類與純邏輯（不碰 I/O）。
//! 設計見 docs/superpowers/specs/2026-12-09-mcp-tool-modes-design.md。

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
}
