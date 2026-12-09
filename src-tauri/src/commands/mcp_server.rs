//! Tauri commands for the MCP tool server settings page. Mirrors
//! `commands/bridge.rs` exactly (same shape: status/apply/set_config).

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::bridge::auth as bridge_auth;
use crate::config::types::McpToolServerConfig;
use crate::config::ConfigStore;
use crate::mcp_server::{McpToolServerState, MCP_TOOL_SERVER_TOKEN_KEY};
use crate::pty::PtyManager;
use crate::secret::SecretStore;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolServerStatus {
    pub running: bool,
    pub port: Option<u16>,
    pub token: Option<String>,
    pub error: Option<String>,
}

fn ensure_token(secrets: &Arc<SecretStore>) -> anyhow::Result<String> {
    if let Some(t) = secrets.get(MCP_TOOL_SERVER_TOKEN_KEY)? {
        if !t.is_empty() {
            return Ok(t);
        }
    }
    let t = bridge_auth::generate_token();
    secrets.set(MCP_TOOL_SERVER_TOKEN_KEY, &t)?;
    Ok(t)
}

#[tauri::command]
pub async fn mcp_tool_server_status(
    server: State<'_, Arc<McpToolServerState>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<McpToolServerStatus, String> {
    let port = server.port();
    let token = if port.is_some() {
        secrets.get(MCP_TOOL_SERVER_TOKEN_KEY).ok().flatten()
    } else {
        None
    };
    Ok(McpToolServerStatus { running: port.is_some(), port, token, error: None })
}

/// Starts or stops the server according to the currently saved config. Called
/// after the settings page saves.
#[tauri::command]
pub async fn mcp_tool_server_apply(
    server: State<'_, Arc<McpToolServerState>>,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
    app: AppHandle,
    pty_manager: State<'_, Arc<PtyManager>>,
) -> Result<McpToolServerStatus, String> {
    let cfg = config.get().mcp_tool_server;
    if !cfg.enabled {
        server.stop();
        // 登記給問題處理的分頁：伺服器停了就把它們的設定檔刪掉，不留指向死位址的設定。
        crate::intake::mcp_inject::sync_all(&app);
        return Ok(McpToolServerStatus { running: false, port: None, token: None, error: None });
    }

    let token = ensure_token(&secrets).map_err(|e| e.to_string())?;
    let app_for_sync = app.clone();
    let started = server
        .start(
            config.inner().clone(),
            secrets.inner().clone(),
            token.clone(),
            cfg.port,
            Some(app),
            pty_manager.inner().clone(),
        )
        .await;
    // 換埠或啟動失敗之後，登記中的分頁重新同步（成功就改寫位址，失敗就刪檔）。
    crate::intake::mcp_inject::sync_all(&app_for_sync);
    match started {
        Ok(()) => Ok(McpToolServerStatus {
            running: true,
            port: Some(cfg.port),
            token: Some(token),
            error: None,
        }),
        Err(e) => Ok(McpToolServerStatus {
            running: false,
            port: None,
            token: None,
            error: Some(e.to_string()),
        }),
    }
}

/// 驗證 → 存檔 → 把模式變更寫進 `mcp_audit.jsonl`。驗證失敗什麼都不存。
pub(crate) fn save_validated(
    config: &ConfigStore,
    value: McpToolServerConfig,
    audit: &crate::computer::audit::AuditLog,
) -> Result<(), String> {
    crate::mcp_server::modes::validate(&value)?;
    let old = config.get().mcp_tool_server;
    // computer_enabled 由電腦操作設定頁（computer_set_enabled）管；這頁存檔時帶來的
    // 是它載入當下的舊值，照收會把另一頁剛改的開關蓋回去。
    config
        .update(|c| {
            let computer_enabled = c.mcp_tool_server.computer_enabled;
            c.mcp_tool_server = value.clone();
            c.mcp_tool_server.computer_enabled = computer_enabled;
        })
        .map_err(|e| e.to_string())?;
    for change in crate::mcp_server::modes::mode_changes(&old, &value) {
        audit.append("mcp.tool_modes.set", "MCP", &change, "ok");
    }
    Ok(())
}

/// 設定畫面用的工具目錄（名稱、類別、風險、可選模式）。
#[tauri::command]
pub fn mcp_tool_catalog() -> Vec<crate::mcp_server::modes::CatalogEntry> {
    crate::mcp_server::modes::catalog()
}

/// Saves the config and immediately applies it (starts/stops as needed).
#[tauri::command]
pub async fn mcp_tool_server_set_config(
    server: State<'_, Arc<McpToolServerState>>,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
    value: McpToolServerConfig,
    app: AppHandle,
    pty_manager: State<'_, Arc<PtyManager>>,
) -> Result<McpToolServerStatus, String> {
    // computer_enabled 由電腦操作設定頁（computer_set_enabled）管；這頁存檔時帶來的
    // 是它載入當下的舊值，照收會把另一頁剛改的開關蓋回去。
    save_validated(&config, value, &crate::mcp_server::audit::open())?;
    mcp_tool_server_apply(server, config, secrets, app, pty_manager).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer::audit::AuditLog;
    use crate::config::types::ToolMode;

    fn setup() -> (tempfile::TempDir, ConfigStore, AuditLog) {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new_at(dir.path().join("config.toml"));
        let log = AuditLog::new(dir.path().join("mcp_audit.jsonl"));
        (dir, store, log)
    }

    #[test]
    fn a_low_risk_tool_set_to_auto_is_rejected_with_its_name_and_nothing_is_saved() {
        let (_d, store, log) = setup();
        let mut v = McpToolServerConfig::default();
        v.tool_modes.insert("list_notebooks".into(), ToolMode::Auto);
        let e = save_validated(&store, v, &log).unwrap_err();
        assert!(e.contains("list_notebooks"), "{e}");
        assert!(store.get().mcp_tool_server.tool_modes.is_empty());
        assert!(log.tail(10).is_empty());
    }

    #[test]
    fn a_disabled_default_is_rejected() {
        let (_d, store, log) = setup();
        let mut v = McpToolServerConfig::default();
        v.default_mode = ToolMode::Disabled;
        assert!(save_validated(&store, v, &log).is_err());
    }

    #[test]
    fn unknown_tool_names_are_accepted() {
        let (_d, store, log) = setup();
        let mut v = McpToolServerConfig::default();
        v.tool_modes.insert("future_tool".into(), ToolMode::Auto);
        save_validated(&store, v, &log).unwrap();
        assert_eq!(store.get().mcp_tool_server.tool_modes.len(), 1);
    }

    #[test]
    fn mode_changes_are_audited_one_line_each_and_unchanged_saves_write_nothing() {
        let (_d, store, log) = setup();
        let mut v = McpToolServerConfig::default();
        v.default_mode = ToolMode::Auto;
        v.tool_modes.insert("spawn_tab".into(), ToolMode::Disabled);
        save_validated(&store, v.clone(), &log).unwrap();
        let got = log.tail(10);
        assert_eq!(got.len(), 2, "{got:?}");
        for e in &got {
            assert_eq!(e.tool, "mcp.tool_modes.set");
            assert_eq!(e.app, "MCP");
            assert_eq!(e.outcome, "ok");
        }
        assert!(got.iter().any(|e| e.detail == "default: Standard → Auto"), "{got:?}");
        assert!(got.iter().any(|e| e.detail == "spawn_tab: Standard → Disabled"), "{got:?}");
        // 再存一次同樣的設定（改了別的欄位）：不寫
        v.port = 9999;
        save_validated(&store, v, &log).unwrap();
        assert_eq!(log.tail(10).len(), 2);
    }

    #[test]
    fn computer_enabled_is_preserved_on_save() {
        let (_d, store, log) = setup();
        store.update(|c| c.mcp_tool_server.computer_enabled = true).unwrap();
        let mut v = McpToolServerConfig::default();
        v.computer_enabled = false;
        save_validated(&store, v, &log).unwrap();
        assert!(store.get().mcp_tool_server.computer_enabled);
    }
}
