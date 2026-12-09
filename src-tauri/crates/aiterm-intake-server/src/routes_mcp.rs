//! 第三方 MCP 伺服器管理端點。寫入限管理員、讀取成員可；回應只有定義與每個 env／header 鍵「是否已設定」，永遠不含祕密值。
use crate::mcpreg;
use crate::members::Me;
use crate::routes::Admin;
use crate::routes_data::{bad, internal, not_found};
use crate::state::AppState;
use aiterm_intake_core::config::{Config, MCP_TOOL_CATEGORIES};
use aiterm_intake_core::host::{Notifier, Secrets};
use aiterm_intake_core::mcp_servers::{self as mcp, McpServerDef, Transport};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

type St = State<Arc<AppState>>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/mcp-servers", get(list).post(create))
        .route("/v1/mcp-servers/{id}", axum::routing::patch(update).delete(remove))
        .route("/v1/mcp-servers/{id}/secrets", put(set_secrets))
}

fn transport_name(t: Transport) -> &'static str {
    match t {
        Transport::Stdio => "stdio",
        Transport::Http => "http",
        Transport::Sse => "sse",
    }
}

/// 定義＋每個鍵的已設定布林。**不放值。**
fn view(st: &AppState, d: &McpServerDef) -> Value {
    let (env, header) = mcpreg::presence(st, d);
    let mut v = serde_json::to_value(d).unwrap_or_default();
    v["env_set"] = Value::Object(env.into_iter().map(|(k, b)| (k, json!(b))).collect());
    v["header_set"] = Value::Object(header.into_iter().map(|(k, b)| (k, json!(b))).collect());
    v
}

async fn list(State(st): St, Extension(_me): Extension<Me>) -> Response {
    Json(mcpreg::list(&st).await.iter().map(|d| view(&st, d)).collect::<Vec<_>>()).into_response()
}

async fn create(State(st): St, Admin(me): Admin, Json(def): Json<McpServerDef>) -> Response {
    if let Err(why) = mcp::validate(&def) {
        return bad(&why);
    }
    if let Err(why) = mcpreg::upsert(&st, def.clone(), true).await {
        return bad(&why);
    }
    crate::audit::record(&st.pools.server, &me.name, "mcp.server.add", &format!("{} {}", def.id, transport_name(def.transport))).await;
    st.events.changed();
    Json(view(&st, &def)).into_response()
}

/// 只改有給的欄位；id 不可改。
async fn update(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(patch): Json<Value>) -> Response {
    let Some(old) = mcpreg::get(&st, &id).await else { return not_found() };
    let Some(patch) = patch.as_object() else { return bad("內容必須是 JSON 物件") };
    let mut merged = serde_json::to_value(&old).unwrap_or_default();
    for (k, v) in patch {
        if matches!(k.as_str(), "name" | "enabled" | "transport" | "command" | "args" | "env_keys" | "url" | "header_keys" | "tools") {
            merged[k] = v.clone();
        }
    }
    let new: McpServerDef = match serde_json::from_value(merged) {
        Ok(d) => d,
        Err(e) => return bad(&format!("欄位格式不正確：{e}")),
    };
    if let Err(why) = mcp::validate(&new) {
        return bad(&why);
    }
    if let Err(why) = mcpreg::upsert(&st, new.clone(), false).await {
        return bad(&why);
    }
    // 不再宣告的鍵，其已存的值也一併刪除（不留孤兒祕密）。
    for k in old.env_keys.iter().filter(|k| !new.env_keys.contains(k)) {
        let _ = st.secrets.delete(&mcpreg::secret_key(&id, "env", k));
    }
    for k in old.header_keys.iter().filter(|k| !new.header_keys.contains(k)) {
        let _ = st.secrets.delete(&mcpreg::secret_key(&id, "header", k));
    }
    crate::audit::record(&st.pools.server, &me.name, "mcp.server.update", &format!("{} {}", id, transport_name(new.transport))).await;
    st.events.changed();
    Json(view(&st, &new)).into_response()
}

async fn remove(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    let Some(old) = mcpreg::get(&st, &id).await else { return not_found() };
    match mcpreg::remove(&st, &id).await {
        Ok(true) => {
            crate::audit::record(&st.pools.server, &me.name, "mcp.server.remove", &format!("{} {}", id, transport_name(old.transport))).await;
            st.events.changed();
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize, Default)]
struct SecretsBody {
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    header: HashMap<String, String>,
}

/// 設定／清除祕密：空字串＝刪除；只接受定義裡宣告的鍵，有任何不合法的鍵整個請求不生效。
async fn set_secrets(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(b): Json<SecretsBody>) -> Response {
    let Some(def) = mcpreg::get(&st, &id).await else { return not_found() };
    if let Some(k) = b.env.keys().find(|k| !def.env_keys.contains(k)) {
        return bad(&format!("這個 MCP 伺服器沒有宣告環境變數「{k}」"));
    }
    if let Some(k) = b.header.keys().find(|k| !def.header_keys.contains(k)) {
        return bad(&format!("這個 MCP 伺服器沒有宣告標頭「{k}」"));
    }
    let mut touched: Vec<String> = Vec::new();
    for (kind, map) in [("env", &b.env), ("header", &b.header)] {
        for (name, value) in map {
            let key = mcpreg::secret_key(&id, kind, name);
            let r = if value.is_empty() { st.secrets.delete(&key) } else { st.secrets.set(&key, value) };
            if let Err(e) = r {
                return internal(e);
            }
            touched.push(format!("{kind}:{name}"));
        }
    }
    touched.sort();
    crate::audit::record(&st.pools.server, &me.name, "mcp.server.secrets", &format!("{} {} {}", id, transport_name(def.transport), touched.join(","))).await;
    st.events.changed();
    Json(view(&st, &def)).into_response()
}

/// 專案設定儲存前的檢查：`mcp_servers` 每個 id 必須存在、不重複；停用的 id 只有「新勾選」時才拒絕
/// （`current` ＝ 目前已存的勾選；原本就勾著、後來被停用的可以保留，執行時 `select` 本來就不會附掛停用者）；
/// `mcp_tools_scope` 只接受已知類別。
pub async fn check_project_selection(st: &AppState, cfg: &Config, current: &[String]) -> Result<(), String> {
    let all = mcpreg::list(st).await;
    let mut seen: Vec<&String> = Vec::new();
    for id in &cfg.mcp_servers {
        if seen.contains(&id) {
            return Err(format!("MCP 伺服器「{id}」重複勾選"));
        }
        seen.push(id);
        match all.iter().find(|d| &d.id == id) {
            None => return Err(format!("找不到 MCP 伺服器「{id}」，請先到 MCP 伺服器清單新增")),
            Some(d) if !d.enabled && !current.contains(id) => return Err(format!("MCP 伺服器「{id}」已停用，請先啟用或取消勾選")),
            Some(_) => {}
        }
    }
    if let Some(c) = cfg.mcp_tools_scope.iter().find(|c| !MCP_TOOL_CATEGORIES.contains(&c.as_str())) {
        return Err(format!("aiterm-tools 範圍不認得類別「{c}」（可用：{}）", MCP_TOOL_CATEGORIES.join("、")));
    }
    Ok(())
}
