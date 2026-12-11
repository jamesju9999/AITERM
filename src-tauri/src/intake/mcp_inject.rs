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
    write_text(path, &config_json(port, token))
}

fn write_text(path: &Path, text: &str) -> std::io::Result<()> {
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
        f.write_all(text.as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, text)
    }
}

pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// 依伺服器目前狀態寫檔或刪檔：有埠又有 token 才寫；否則把檔案刪掉（伺服器停了，留著只會讓 Claude 連到死位址）。
pub fn sync(path: &Path, port: Option<u16>, token: Option<&str>) -> DbTools {
    sync_with(path, port, token, &[])
}

/// 依 AITerm 目前的 MCP 工具伺服器狀態，替一個登記中的分頁寫檔或刪檔。
pub fn sync_tab<R: tauri::Runtime>(app: &tauri::AppHandle<R>, tab_id: &str) -> DbTools {
    use tauri::Manager;
    let Some(path) = app
        .try_state::<std::sync::Arc<crate::claude_activity::ClaudeActivity>>()
        .and_then(|a| a.mcp_config_path(tab_id))
    else {
        return DbTools::ServerOff;
    };
    let server = app.try_state::<std::sync::Arc<crate::mcp_server::McpToolServerState>>();
    let port = server.as_ref().and_then(|s| s.port());
    let token = scoped_token_for(app, tab_id, server.as_deref().map(|s| s.as_ref()), port.is_some());
    let selected = selected_for(app, tab_id);
    let progress = super::progress::env_for(app, tab_id, port);
    sync_with_progress(&path, port, token.as_deref(), &selected, progress.as_ref().map(|p| &p[..]))
}

/// 作廢這個分頁舊的範圍 token；伺服器在跑就依專案的範圍簽發新的（只在記憶體，不進鑰匙圈）。
/// 登記的分頁永遠拿範圍 token，拿不到完整 token。
fn scoped_token_for<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    tab_id: &str,
    server: Option<&crate::mcp_server::McpToolServerState>,
    running: bool,
) -> Option<String> {
    use tauri::Manager;
    let (server, sel) = (server?, app.try_state::<std::sync::Arc<TabSelections>>()?);
    if let Some(old) = sel.take_token(tab_id) {
        server.revoke(&old);
    }
    if !running {
        return None;
    }
    let token = server.issue_scoped(&sel.scope(tab_id));
    sel.set_token(tab_id, &token);
    Some(token)
}

/// 這個分頁登記的專案選到、且目前啟用的第三方伺服器。
fn selected_for<R: tauri::Runtime>(app: &tauri::AppHandle<R>, tab_id: &str) -> Vec<McpServerConfig> {
    use tauri::Manager;
    let ids = app.try_state::<std::sync::Arc<TabSelections>>().map(|s| s.get(tab_id)).unwrap_or_default();
    if ids.is_empty() {
        return Vec::new();
    }
    let all = app.try_state::<std::sync::Arc<crate::config::ConfigStore>>().map(|c| c.get().mcp_servers).unwrap_or_default();
    select_local(&all, &ids)
}

/// 取消登記：刪掉這個分頁的設定檔，之後啟動的 claude 不再帶入。
pub fn unsync_tab<R: tauri::Runtime>(app: &tauri::AppHandle<R>, tab_id: &str) {
    use tauri::Manager;
    if let Some(sel) = app.try_state::<std::sync::Arc<TabSelections>>() {
        if let (Some(old), Some(server)) = (sel.take_token(tab_id), app.try_state::<std::sync::Arc<crate::mcp_server::McpToolServerState>>()) {
            server.revoke(&old);
        }
        sel.remove(tab_id);
    }
    if let Some(hub) = app.try_state::<std::sync::Arc<super::progress::ProgressHub>>() {
        hub.revoke_tab(tab_id);
    }
    if let Some(path) = app
        .try_state::<std::sync::Arc<crate::claude_activity::ClaudeActivity>>()
        .and_then(|a| a.mcp_config_path(tab_id))
    {
        remove(&path);
    }
}

/// 伺服器啟停或換埠之後，所有登記中的分頁重新同步。
pub fn sync_all<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;
    let Some(rt) = app.try_state::<std::sync::Arc<super::runtime::IntakeRuntime>>() else { return };
    for tab in rt.registry.tabs() {
        sync_tab(app, &tab);
    }
}

// ---- 專案選到的第三方 MCP 伺服器（桌面版：值直接取自本機 `McpServerConfig`）。

use crate::config::types::{McpServerConfig, McpTransport};
use aiterm_intake_core::mcp_servers::{self as mcp, McpServerDef, Transport};

/// 本機設定 → 核心定義；env／header 只留鍵名（值由 resolver 從 `McpServerConfig` 取）。
pub fn to_def(c: &McpServerConfig) -> McpServerDef {
    let sorted = |m: &std::collections::HashMap<String, String>| {
        let mut k: Vec<String> = m.keys().cloned().collect();
        k.sort();
        k
    };
    McpServerDef {
        id: c.id.clone(),
        name: c.name.clone(),
        enabled: c.enabled,
        transport: match c.transport {
            McpTransport::Stdio => Transport::Stdio,
            McpTransport::Http => Transport::Http,
            McpTransport::Sse => Transport::Sse,
        },
        command: c.command.clone().unwrap_or_default(),
        args: c.args.clone(),
        env_keys: sorted(&c.env),
        url: c.url.clone().unwrap_or_default(),
        header_keys: sorted(&c.headers),
        tools: c.tools.clone(),
    }
}

/// 專案選到的 id → 實際要附掛的本機設定：存在、啟用、id 合法（不可蓋掉 `aiterm-tools`）、不重複，依選擇順序。
pub fn select_local(all: &[McpServerConfig], ids: &[String]) -> Vec<McpServerConfig> {
    let mut out: Vec<McpServerConfig> = Vec::new();
    for id in ids {
        if !mcp::valid_id(id) || out.iter().any(|c| &c.id == id) {
            continue;
        }
        if let Some(c) = all.iter().find(|c| &c.id == id && c.enabled) {
            out.push(c.clone());
        }
    }
    out
}

/// 同 `sync`，另外附掛選到的第三方伺服器。
/// 工具伺服器沒開但有選第三方伺服器時，仍寫出只含第三方的檔案（它們跟 AITerm 的工具伺服器無關）。
pub fn sync_with(path: &Path, port: Option<u16>, token: Option<&str>, selected: &[McpServerConfig]) -> DbTools {
    sync_with_progress(path, port, token, selected, None)
}

/// 同 `sync_with`；`progress` 有值時，把進度端點與 token 寫進 id 為 `bifrost` 的 stdio 伺服器的 env（其他不給）。
pub fn sync_with_progress(path: &Path, port: Option<u16>, token: Option<&str>, selected: &[McpServerConfig], progress: Option<&[(&str, String)]>) -> DbTools {
    let tools = match (port, token.filter(|t| !t.is_empty())) {
        (Some(port), Some(token)) => Some((port, token)),
        _ => None,
    };
    let text = match (tools, selected.is_empty()) {
        (Some((port, token)), _) => config_json_with(port, token, selected),
        (None, false) => {
            let mut v = serde_json::json!({ "mcpServers": {} });
            merge_selected(&mut v, selected);
            v.to_string()
        }
        (None, true) => {
            remove(path);
            return DbTools::ServerOff;
        }
    };
    let text = match progress {
        Some(vars) => aiterm_intake_core::progress::inject_env(&text, aiterm_intake_core::progress::SERVER_ID, vars),
        None => text,
    };
    match write_text(path, &text) {
        Ok(()) if tools.is_some() => DbTools::On,
        Ok(()) => DbTools::ServerOff,
        Err(e) => {
            log::warn!("寫入 MCP 設定檔失敗：{e}");
            remove(path);
            DbTools::ServerOff
        }
    }
}

/// `config_json` 加上選到的第三方伺服器。
pub fn config_json_with(port: u16, token: &str, selected: &[McpServerConfig]) -> String {
    let mut v: serde_json::Value = serde_json::from_str(&config_json(port, token)).unwrap_or_default();
    merge_selected(&mut v, selected);
    v.to_string()
}

/// 把選到的第三方伺服器併進 `mcpServers`（值直接取自本機設定；不會蓋掉已有的同名條目）。
fn merge_selected(v: &mut serde_json::Value, selected: &[McpServerConfig]) {
    if selected.is_empty() {
        return;
    }
    let defs: Vec<McpServerDef> = selected.iter().map(to_def).collect();
    let resolve = |id: &str, kind: &str, key: &str| -> Option<String> {
        let c = selected.iter().find(|c| c.id == id)?;
        match kind {
            "env" => c.env.get(key).cloned(),
            _ => c.headers.get(key).cloned(),
        }
    };
    let extra: serde_json::Value = serde_json::from_str(&mcp::claude_config_json(&defs, &resolve)).unwrap_or_default();
    if let (Some(dst), Some(src)) = (v["mcpServers"].as_object_mut(), extra["mcpServers"].as_object()) {
        for (k, e) in src {
            dst.entry(k.clone()).or_insert_with(|| e.clone());
        }
    }
}

/// 清單用的形狀（與 server 的 `/v1/mcp-servers` 相同）：定義＋`env_set`／`header_set` 布林，不含任何值。
pub fn local_views(servers: &[McpServerConfig]) -> Vec<serde_json::Value> {
    servers
        .iter()
        .map(|c| {
            let mut v = serde_json::to_value(to_def(c)).unwrap_or_default();
            let set = |m: &std::collections::HashMap<String, String>| -> serde_json::Value { m.iter().map(|(k, val)| (k.clone(), serde_json::Value::Bool(!val.is_empty()))).collect::<serde_json::Map<_, _>>().into() };
            v["env_set"] = set(&c.env);
            v["header_set"] = set(&c.headers);
            v
        })
        .collect()
}

/// 每個登記分頁目前選到的第三方伺服器 id（`sync_tab` 是同步函式，不能臨時查專案設定，先在登記／存設定時放進來）。
#[derive(Default)]
pub struct TabSelections {
    picked: parking_lot::Mutex<std::collections::HashMap<String, Vec<String>>>,
    /// `aiterm-tools` 範圍（類別）。
    scopes: parking_lot::Mutex<std::collections::HashMap<String, Vec<String>>>,
    /// 目前簽發給該分頁的範圍 token（換新或取消登記時作廢）。
    tokens: parking_lot::Mutex<std::collections::HashMap<String, String>>,
}

fn default_scope() -> Vec<String> {
    aiterm_intake_core::config::effective_tools_scope(&Default::default())
}

impl TabSelections {
    pub fn set(&self, tab: &str, ids: Vec<String>) {
        self.picked.lock().insert(tab.to_string(), ids);
    }
    pub fn get(&self, tab: &str) -> Vec<String> {
        self.picked.lock().get(tab).cloned().unwrap_or_default()
    }
    pub fn set_scope(&self, tab: &str, categories: Vec<String>) {
        self.scopes.lock().insert(tab.to_string(), categories);
    }
    /// 沒記過就是預設（資料庫＋知識庫）。
    pub fn scope(&self, tab: &str) -> Vec<String> {
        self.scopes.lock().get(tab).cloned().unwrap_or_else(default_scope)
    }
    pub fn set_token(&self, tab: &str, token: &str) {
        self.tokens.lock().insert(tab.to_string(), token.to_string());
    }
    pub fn take_token(&self, tab: &str) -> Option<String> {
        self.tokens.lock().remove(tab)
    }
    pub fn remove(&self, tab: &str) {
        self.picked.lock().remove(tab);
        self.scopes.lock().remove(tab);
    }
}

/// 讀專案設定，記下這個分頁選到的伺服器。連到 server 時專案設定在 server 上、伺服器也跑在 server，桌面分頁不附掛。
pub async fn load_selection<R: tauri::Runtime>(app: &tauri::AppHandle<R>, tab_id: &str, project_id: &str) {
    use tauri::Manager;
    let Some(sel) = app.try_state::<std::sync::Arc<TabSelections>>() else { return };
    let (picked, scope) = match (super::remote::is_remote(app), app.try_state::<super::IntakeDb>()) {
        (false, Some(db)) => {
            let cfg = super::config::load(&db.pool, project_id).await;
            (cfg.mcp_servers.clone(), super::config::effective_tools_scope(&cfg))
        }
        _ => (Vec::new(), default_scope()),
    };
    sel.set(tab_id, picked);
    sel.set_scope(tab_id, scope);
}

/// 專案設定存檔後：該專案所有已登記分頁重新讀選擇並重寫設定檔。
pub async fn resync_project<R: tauri::Runtime>(app: &tauri::AppHandle<R>, project_id: &str) {
    use tauri::Manager;
    let Some(rt) = app.try_state::<std::sync::Arc<super::runtime::IntakeRuntime>>() else { return };
    for tab in rt.registry.tabs() {
        if rt.registry.project_of(&tab).as_deref() == Some(project_id) {
            load_selection(app, &tab, project_id).await;
            sync_tab(app, &tab);
        }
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

    // ---- 第三方伺服器

    fn cfg_stdio(id: &str) -> McpServerConfig {
        McpServerConfig {
            id: id.into(), name: id.into(), enabled: true, transport: McpTransport::Stdio, command: Some("npx".into()),
            args: vec!["-y".into(), "pkg".into()], env: [("API_KEY".to_string(), "sekret-env".to_string())].into_iter().collect(),
            url: None, headers: Default::default(), tools: Default::default(),
        }
    }
    fn cfg_remote(id: &str, tr: McpTransport) -> McpServerConfig {
        McpServerConfig {
            id: id.into(), name: id.into(), enabled: true, transport: tr, command: None, args: vec![], env: Default::default(),
            url: Some("https://example.com/mcp".into()), headers: [("Authorization".to_string(), "Bearer sekret-hdr".to_string())].into_iter().collect(),
            tools: Default::default(),
        }
    }
    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn config_carries_aiterm_tools_plus_the_selected_servers_in_all_three_transports() {
        let sel = [cfg_stdio("fs"), cfg_remote("web", McpTransport::Http), cfg_remote("stream", McpTransport::Sse)];
        let v: serde_json::Value = serde_json::from_str(&config_json_with(8318, "tok", &sel)).unwrap();
        let m = &v["mcpServers"];
        assert_eq!(m[SERVER_NAME]["url"], "http://127.0.0.1:8318/mcp");
        assert_eq!(m[SERVER_NAME]["headers"]["Authorization"], "Bearer tok");
        assert_eq!(m["fs"], serde_json::json!({"command": "npx", "args": ["-y", "pkg"], "env": {"API_KEY": "sekret-env"}}));
        assert_eq!(m["web"], serde_json::json!({"type": "http", "url": "https://example.com/mcp", "headers": {"Authorization": "Bearer sekret-hdr"}}));
        assert_eq!(m["stream"]["type"], "sse");
        assert_eq!(m.as_object().unwrap().len(), 4);
    }

    /// 進度端點只寫進 id 為 bifrost 的 stdio 伺服器；其他伺服器與 aiterm-tools 都不給。
    #[test]
    fn the_progress_endpoint_goes_only_to_the_bifrost_server() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("mcp.json");
        let vars = [("BIFROST_PROGRESS_URL", "http://127.0.0.1:9/internal/progress".to_string()), ("BIFROST_PROGRESS_TOKEN", "tok-1".to_string())];
        assert_eq!(sync_with_progress(&p, Some(9000), Some("tok"), &[cfg_stdio("bifrost"), cfg_stdio("fs")], Some(&vars)), DbTools::On);
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["bifrost"]["env"]["BIFROST_PROGRESS_TOKEN"], "tok-1");
        assert_eq!(v["mcpServers"]["bifrost"]["env"]["API_KEY"], "sekret-env", "原有的 env 還在");
        assert!(v["mcpServers"]["fs"]["env"].get("BIFROST_PROGRESS_TOKEN").is_none());
        assert!(v["mcpServers"][SERVER_NAME].to_string().contains("tok") && !v["mcpServers"][SERVER_NAME].to_string().contains("tok-1"));
    }

    #[test]
    fn with_nothing_selected_the_file_is_byte_for_byte_the_old_one() {
        assert_eq!(config_json_with(8318, "tok", &[]), config_json(8318, "tok"));
    }

    #[test]
    fn selection_skips_disabled_deleted_duplicate_and_reserved_ids() {
        let mut off = cfg_stdio("off");
        off.enabled = false;
        let all = [cfg_stdio("a"), off, cfg_stdio("b"), cfg_stdio("aiterm-tools"), cfg_stdio("Bad Id")];
        let got = select_local(&all, &ids(&["b", "off", "gone", "a", "b", "aiterm-tools", "Bad Id"]));
        assert_eq!(got.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "a"], "依選擇順序；停用／不存在／重複／保留名稱都不附掛");
        let json = config_json_with(1, "t", &got);
        assert!(!json.contains("off") && !json.contains("gone"));
    }

    #[test]
    fn the_written_file_has_the_selected_servers_and_stays_private() {
        let p = tmp("sel").join("t.mcp.json");
        assert_eq!(sync_with(&p, Some(9000), Some("tok"), &[cfg_stdio("fs")]), DbTools::On);
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["fs"]["command"], "npx");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn third_party_servers_still_attach_when_the_tool_server_is_off_but_nothing_selected_removes_the_file() {
        let p = tmp("off").join("t.mcp.json");
        assert_eq!(sync_with(&p, None, None, &[cfg_stdio("fs")]), DbTools::ServerOff);
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["mcpServers"].get(SERVER_NAME).is_none() && v["mcpServers"]["fs"].is_object());
        assert_eq!(sync_with(&p, None, None, &[]), DbTools::ServerOff);
        assert!(!p.exists());
    }

    #[test]
    fn local_views_report_which_secrets_are_set_but_never_the_values() {
        let mut s = cfg_stdio("fs");
        s.env.insert("EMPTY".into(), String::new());
        let views = local_views(&[s, cfg_remote("web", McpTransport::Http)]);
        let text = serde_json::to_string(&views).unwrap();
        assert!(!text.contains("sekret-env") && !text.contains("sekret-hdr"), "{text}");
        assert_eq!(views[0]["id"], "fs");
        assert_eq!(views[0]["transport"], "stdio");
        assert_eq!(views[0]["env_keys"], serde_json::json!(["API_KEY", "EMPTY"]));
        assert_eq!(views[0]["env_set"], serde_json::json!({"API_KEY": true, "EMPTY": false}));
        assert_eq!(views[1]["header_set"], serde_json::json!({"Authorization": true}));
        assert_eq!(views[1]["url"], "https://example.com/mcp");
    }

    use crate::config::ConfigStore;
    use crate::intake::runtime::IntakeRuntime;
    use std::sync::Arc;
    use tauri::Manager;

    struct Rig {
        app: tauri::App<tauri::test::MockRuntime>,
        pool: sqlx::SqlitePool,
        cfg: Arc<ConfigStore>,
        dir: std::path::PathBuf,
    }

    async fn rig(servers: Vec<McpServerConfig>) -> Rig {
        let app = tauri::test::mock_app();
        let dir = tmp("rig");
        let emit: crate::claude_activity::Emitter = Arc::new(|_, _| {});
        app.manage(crate::claude_activity::ClaudeActivity::new(dir.clone(), emit));
        let cfg = Arc::new(ConfigStore::new_at(dir.join("config.json")));
        cfg.update(|a| a.mcp_servers = servers.clone()).unwrap();
        app.manage(cfg.clone());
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::intake::store::init_schema(&pool).await.unwrap();
        app.manage(crate::intake::IntakeDb { pool: pool.clone() });
        app.manage(Arc::new(crate::intake::remote::RemoteState::default()));
        app.manage(Arc::new(TabSelections::default()));
        app.manage(Arc::new(crate::mcp_server::McpToolServerState::new()));
        app.manage(Arc::new(IntakeRuntime { registry: crate::intake::dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) }));
        Rig { app, pool, cfg, dir }
    }

    fn tab_file(r: &Rig, tab: &str) -> std::path::PathBuf {
        r.app.state::<Arc<crate::claude_activity::ClaudeActivity>>().mcp_config_path(tab).unwrap()
    }

    fn servers_in(p: &Path) -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        v["mcpServers"].as_object().unwrap().keys().cloned().collect()
    }

    async fn pick(r: &Rig, project: &str, picked: &[&str]) {
        crate::intake::config::save(&r.pool, project, &crate::intake::config::Config { mcp_servers: ids(picked), ..Default::default() }).await.unwrap();
    }

    #[tokio::test]
    async fn registering_a_tab_writes_the_projects_selection_and_changing_it_rewrites_every_tab_of_that_project() {
        let r = rig(vec![cfg_stdio("a"), cfg_stdio("b"), cfg_remote("c", McpTransport::Sse)]).await;
        let h = r.app.handle();
        let rt = h.state::<Arc<IntakeRuntime>>();
        rt.registry.register("tab1", "p1");
        rt.registry.register("tab2", "p1");
        rt.registry.register("tab3", "p2");
        pick(&r, "p1", &["a"]).await;
        pick(&r, "p2", &["c"]).await;
        for (tab, proj) in [("tab1", "p1"), ("tab2", "p1"), ("tab3", "p2")] {
            load_selection(h, tab, proj).await;
            sync_tab(h, tab);
        }
        assert_eq!(servers_in(&tab_file(&r, "tab1")), ["a"]);
        assert_eq!(servers_in(&tab_file(&r, "tab3")), ["c"]);

        pick(&r, "p1", &["b", "c"]).await;
        resync_project(h, "p1").await;
        assert_eq!(servers_in(&tab_file(&r, "tab1")), ["b", "c"]);
        assert_eq!(servers_in(&tab_file(&r, "tab2")), ["b", "c"]);
        assert_eq!(servers_in(&tab_file(&r, "tab3")), ["c"], "別的專案的分頁不動");

        // 被選的伺服器之後被停用或刪除：下次重寫就不再附掛。
        r.cfg.update(|a| {
            a.mcp_servers.retain(|s| s.id != "b");
            a.mcp_servers.iter_mut().find(|s| s.id == "c").unwrap().enabled = false;
        })
        .unwrap();
        resync_project(h, "p1").await;
        assert!(!tab_file(&r, "tab1").exists(), "選到的都不能附掛、tools 伺服器也沒開：檔案刪掉");
        let _ = &r.dir;
    }

    #[tokio::test]
    async fn unsync_removes_the_file_and_forgets_the_selection() {
        let r = rig(vec![cfg_stdio("a")]).await;
        let h = r.app.handle();
        h.state::<Arc<IntakeRuntime>>().registry.register("tab1", "p1");
        pick(&r, "p1", &["a"]).await;
        load_selection(h, "tab1", "p1").await;
        sync_tab(h, "tab1");
        assert!(tab_file(&r, "tab1").exists());
        unsync_tab(h, "tab1");
        assert!(!tab_file(&r, "tab1").exists());
        assert!(h.state::<Arc<TabSelections>>().get("tab1").is_empty());
    }

    // ---- 範圍 token

    fn state(r: &Rig) -> Arc<crate::mcp_server::McpToolServerState> {
        r.app.state::<Arc<crate::mcp_server::McpToolServerState>>().inner().clone()
    }

    fn token_in(p: &Path) -> String {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        v["mcpServers"][SERVER_NAME]["headers"]["Authorization"].as_str().unwrap().strip_prefix("Bearer ").unwrap().to_string()
    }

    async fn pick_scope(r: &Rig, project: &str, scope: &[&str]) {
        crate::intake::config::save(&r.pool, project, &crate::intake::config::Config { mcp_tools_scope: ids(scope), ..Default::default() }).await.unwrap();
    }

    fn lookup(r: &Rig, token: &str) -> Option<Vec<String>> {
        state(r).scope_of(token)
    }

    #[tokio::test]
    async fn a_registered_tab_gets_a_scoped_token_with_the_default_database_and_knowledge_scope() {
        let r = rig(vec![]).await;
        let h = r.app.handle();
        state(&r).fake_running(9100);
        h.state::<Arc<IntakeRuntime>>().registry.register("tab1", "p1");
        load_selection(h, "tab1", "p1").await;
        assert_eq!(sync_tab(h, "tab1"), DbTools::On);
        let tok = token_in(&tab_file(&r, "tab1"));
        assert_eq!(lookup(&r, &tok), Some(ids(&["database", "knowledge"])), "沒設定範圍時用預設");
        assert!(std::fs::read_to_string(tab_file(&r, "tab1")).unwrap().contains("9100"));
    }

    #[tokio::test]
    async fn two_tabs_get_different_tokens_and_a_resync_of_the_same_tab_revokes_the_old_one() {
        let r = rig(vec![]).await;
        let h = r.app.handle();
        state(&r).fake_running(9100);
        let rt = h.state::<Arc<IntakeRuntime>>();
        rt.registry.register("tab1", "p1");
        rt.registry.register("tab2", "p1");
        for t in ["tab1", "tab2"] {
            load_selection(h, t, "p1").await;
            sync_tab(h, t);
        }
        let (a, b) = (token_in(&tab_file(&r, "tab1")), token_in(&tab_file(&r, "tab2")));
        assert_ne!(a, b);
        sync_tab(h, "tab1");
        let a2 = token_in(&tab_file(&r, "tab1"));
        assert_ne!(a, a2);
        assert!(lookup(&r, &a).is_none(), "舊 token 作廢");
        assert!(lookup(&r, &a2).is_some() && lookup(&r, &b).is_some());
    }

    #[tokio::test]
    async fn changing_the_projects_scope_rewrites_its_tabs_and_revokes_the_old_tokens() {
        let r = rig(vec![]).await;
        let h = r.app.handle();
        state(&r).fake_running(9100);
        let rt = h.state::<Arc<IntakeRuntime>>();
        rt.registry.register("tab1", "p1");
        rt.registry.register("tab3", "p2");
        for (t, p) in [("tab1", "p1"), ("tab3", "p2")] {
            load_selection(h, t, p).await;
            sync_tab(h, t);
        }
        let (old1, old3) = (token_in(&tab_file(&r, "tab1")), token_in(&tab_file(&r, "tab3")));
        pick_scope(&r, "p1", &["coordination", "bogus"]).await;
        resync_project(h, "p1").await;
        let new1 = token_in(&tab_file(&r, "tab1"));
        assert_ne!(new1, old1);
        assert!(lookup(&r, &old1).is_none(), "舊 token 作廢");
        assert_eq!(lookup(&r, &new1), Some(ids(&["coordination"])));
        assert_eq!(token_in(&tab_file(&r, "tab3")), old3, "別的專案不動");
        assert!(lookup(&r, &old3).is_some());
    }

    #[tokio::test]
    async fn unsync_revokes_the_tabs_token() {
        let r = rig(vec![]).await;
        let h = r.app.handle();
        state(&r).fake_running(9100);
        h.state::<Arc<IntakeRuntime>>().registry.register("tab1", "p1");
        load_selection(h, "tab1", "p1").await;
        sync_tab(h, "tab1");
        let tok = token_in(&tab_file(&r, "tab1"));
        unsync_tab(h, "tab1");
        assert!(lookup(&r, &tok).is_none());
    }

    #[tokio::test]
    async fn after_a_server_restart_sync_all_issues_fresh_valid_tokens() {
        let r = rig(vec![]).await;
        let h = r.app.handle();
        let st = state(&r);
        st.fake_running(9100);
        h.state::<Arc<IntakeRuntime>>().registry.register("tab1", "p1");
        load_selection(h, "tab1", "p1").await;
        sync_tab(h, "tab1");
        let old = token_in(&tab_file(&r, "tab1"));
        st.stop();
        assert!(lookup(&r, &old).is_none(), "重啟／停用後舊的範圍 token 失效");
        st.fake_running(9101);
        sync_all(h);
        let fresh = token_in(&tab_file(&r, "tab1"));
        assert_ne!(fresh, old);
        assert_eq!(lookup(&r, &fresh), Some(ids(&["database", "knowledge"])));
    }
}
