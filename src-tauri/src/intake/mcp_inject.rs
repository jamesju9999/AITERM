//! 把 `aiterm-tools`（AITerm 的 MCP 工具伺服器，含資料庫工具）帶進登記給問題處理的分頁。
//! 設計：docs/superpowers/specs/2026-12-08-intake-claude-db-access-design.md
//!
//! 每個分頁有一個專屬的 MCP 設定檔路徑（環境變數 `AITERM_CLAUDE_MCP`，建分頁時就設好，檔案不存在）。
//! 登記時寫出檔案，shell 的 `claude` 函式看到檔案才追加 `--mcp-config`；取消登記就刪檔。

use std::path::Path;

use serde::Serialize;

/// 在 Claude 設定裡的名字；跟使用者手動 `claude mcp add` 時用的名字相同，兩份指向同一個伺服器不衝突。
pub const SERVER_NAME: &str = "aiterm-tools";

/// 登記之後資料庫工具的狀態，回報給前端提示使用者。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DbTools {
    /// 設定檔已寫出，下次啟動的 `claude` 會帶入。
    On,
    /// MCP 工具伺服器沒在跑（設定裡停用或啟動失敗）：沒有寫檔。
    ServerOff,
}

pub fn config_json(port: u16, token: &str) -> String {
    serde_json::json!({
        "mcpServers": {
            SERVER_NAME: {
                "type": "http",
                "url": format!("http://127.0.0.1:{port}/mcp"),
                "headers": { "Authorization": format!("Bearer {token}") }
            }
        }
    })
    .to_string()
}

/// 寫出設定檔。檔案含 token，Unix 上只有本人可讀寫。
pub fn write(path: &Path, port: u16, token: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        // 檔案已存在時 `mode` 不會生效，補一次。
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        f.write_all(config_json(port, token).as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, config_json(port, token))
    }
}

pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// 依伺服器目前狀態寫檔或刪檔：有埠又有 token 才寫；否則把檔案刪掉（伺服器停了，留著只會讓 Claude 連到死位址）。
pub fn sync(path: &Path, port: Option<u16>, token: Option<&str>) -> DbTools {
    match (port, token.filter(|t| !t.is_empty())) {
        (Some(port), Some(token)) => match write(path, port, token) {
            Ok(()) => DbTools::On,
            Err(e) => {
                log::warn!("寫入 MCP 設定檔失敗：{e}");
                remove(path);
                DbTools::ServerOff
            }
        },
        _ => {
            remove(path);
            DbTools::ServerOff
        }
    }
}

/// 依 AITerm 目前的 MCP 工具伺服器狀態，替一個登記中的分頁寫檔或刪檔。
pub fn sync_tab(app: &tauri::AppHandle, tab_id: &str) -> DbTools {
    use tauri::Manager;
    let Some(path) = app
        .try_state::<std::sync::Arc<crate::claude_activity::ClaudeActivity>>()
        .and_then(|a| a.mcp_config_path(tab_id))
    else {
        return DbTools::ServerOff;
    };
    let port = app.try_state::<std::sync::Arc<crate::mcp_server::McpToolServerState>>().and_then(|s| s.port());
    let token = app
        .try_state::<std::sync::Arc<crate::secret::SecretStore>>()
        .and_then(|s| s.get(crate::mcp_server::MCP_TOOL_SERVER_TOKEN_KEY).ok().flatten());
    sync(&path, port, token.as_deref())
}

/// 取消登記：刪掉這個分頁的設定檔，之後啟動的 claude 不再帶入。
pub fn unsync_tab(app: &tauri::AppHandle, tab_id: &str) {
    use tauri::Manager;
    if let Some(path) = app
        .try_state::<std::sync::Arc<crate::claude_activity::ClaudeActivity>>()
        .and_then(|a| a.mcp_config_path(tab_id))
    {
        remove(&path);
    }
}

/// 伺服器啟停或換埠之後，所有登記中的分頁重新同步。
pub fn sync_all(app: &tauri::AppHandle) {
    use tauri::Manager;
    let Some(rt) = app.try_state::<std::sync::Arc<super::runtime::IntakeRuntime>>() else { return };
    for tab in rt.registry.tabs() {
        sync_tab(app, &tab);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aiterm-mcp-inject-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn config_points_at_the_local_server_with_the_bearer_token() {
        let v: serde_json::Value = serde_json::from_str(&config_json(8318, "tok")).unwrap();
        let s = &v["mcpServers"][SERVER_NAME];
        assert_eq!(s["type"], "http");
        assert_eq!(s["url"], "http://127.0.0.1:8318/mcp");
        assert_eq!(s["headers"]["Authorization"], "Bearer tok");
    }

    #[test]
    fn sync_writes_when_the_server_is_up_and_removes_when_it_is_not() {
        let p = tmp("sync").join("t.mcp.json");
        assert_eq!(sync(&p, Some(9000), Some("tok")), DbTools::On);
        assert!(std::fs::read_to_string(&p).unwrap().contains("9000"));
        assert_eq!(sync(&p, None, Some("tok")), DbTools::ServerOff);
        assert!(!p.exists(), "伺服器停了就不能留著指向死位址的設定檔");
        assert_eq!(sync(&p, Some(9000), None), DbTools::ServerOff);
        assert_eq!(sync(&p, Some(9000), Some("")), DbTools::ServerOff);
        assert!(!p.exists());
    }

    #[test]
    fn sync_rewrites_when_the_port_changes() {
        let p = tmp("rewrite").join("t.mcp.json");
        sync(&p, Some(9000), Some("a"));
        sync(&p, Some(9001), Some("b"));
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("9001") && text.contains("Bearer b") && !text.contains("9000"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_even_when_it_already_existed_with_wider_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let p = tmp("perm").join("t.mcp.json");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        write(&p, 1, "t").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn remove_of_a_missing_file_is_fine() {
        remove(&tmp("rm").join("nope.json"));
    }
}
