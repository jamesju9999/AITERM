//! server 上的第三方 MCP 伺服器清單：定義存 intake 設定鍵 `mcp_servers`，env／header 的值只存在祕密庫。
//! 祕密鍵：`mcp_server:<id>:env:<NAME>`、`mcp_server:<id>:header:<NAME>`。
use aiterm_intake_core::host::Secrets;
use aiterm_intake_core::mcp_servers::McpServerDef;
use aiterm_intake_core::{config, store};

use crate::state::AppState;

/// 清單上限（避免無限制堆積；每個都可能被附掛到一次 claude 執行）。
pub const MAX_SERVERS: usize = 30;
const KEY: &str = "mcp_servers";

pub fn secret_key(id: &str, kind: &str, name: &str) -> String {
    format!("mcp_server:{id}:{kind}:{name}")
}

pub async fn list(st: &AppState) -> Vec<McpServerDef> {
    match store::get_setting(&st.pools.intake, KEY).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub async fn get(st: &AppState, id: &str) -> Option<McpServerDef> {
    list(st).await.into_iter().find(|d| d.id == id)
}

async fn save(st: &AppState, defs: &[McpServerDef]) -> Result<(), String> {
    store::set_setting(&st.pools.intake, KEY, &serde_json::to_string(defs).unwrap_or_default()).await.map_err(|e| e.to_string())
}

/// 新增（`create = true`：id 不可重複、受上限限制）或取代同 id 的定義。呼叫端先 `validate`。
pub async fn upsert(st: &AppState, def: McpServerDef, create: bool) -> Result<(), String> {
    let mut defs = list(st).await;
    match defs.iter().position(|d| d.id == def.id) {
        Some(_) if create => return Err(format!("已經有 id 為「{}」的 MCP 伺服器", def.id)),
        Some(i) => defs[i] = def,
        None if !create => return Err("not found".into()),
        None => {
            if defs.len() >= MAX_SERVERS {
                return Err(format!("MCP 伺服器最多 {MAX_SERVERS} 個"));
            }
            defs.push(def);
        }
    }
    save(st, &defs).await
}

/// 刪除定義與它所有已存的祕密，並從各專案的勾選裡拿掉。回傳是否真的有這個伺服器。
pub async fn remove(st: &AppState, id: &str) -> Result<bool, String> {
    let mut defs = list(st).await;
    let Some(i) = defs.iter().position(|d| d.id == id) else { return Ok(false) };
    let gone = defs.remove(i);
    save(st, &defs).await?;
    for k in &gone.env_keys {
        let _ = st.secrets.delete(&secret_key(id, "env", k));
    }
    for k in &gone.header_keys {
        let _ = st.secrets.delete(&secret_key(id, "header", k));
    }
    if let Err(e) = config::forget_mcp_server(&st.pools.intake, id).await {
        log::warn!("清掉專案設定裡的 MCP 伺服器失敗：{e}");
    }
    Ok(true)
}

/// 該伺服器每個 env／header 鍵是否已有值（只回布林）。
pub fn presence(st: &AppState, d: &McpServerDef) -> (Vec<(String, bool)>, Vec<(String, bool)>) {
    let p = |kind: &str, keys: &[String]| keys.iter().map(|k| (k.clone(), st.secrets.get(&secret_key(&d.id, kind, k)).is_some_and(|v| !v.is_empty()))).collect::<Vec<_>>();
    (p("env", &d.env_keys), p("header", &d.header_keys))
}

/// 給 `claude_config_json` 用：`(server_id, "env"|"header", key)` → 祕密值。
pub fn resolver(st: &AppState) -> impl Fn(&str, &str, &str) -> Option<String> + '_ {
    move |id, kind, key| st.secrets.get(&secret_key(id, kind, key)).filter(|v| !v.is_empty())
}
