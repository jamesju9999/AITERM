//! axum router for the MCP tool server: mounts the `rmcp` Streamable HTTP
//! service at `/mcp` behind bearer-token auth, plus an unauthenticated
//! `/health`. Auth middleware shape follows the official `rmcp` example at
//! `https://github.com/modelcontextprotocol/rust-sdk/blob/main/examples/servers/src/simple_auth_streamhttp.rs`
//! (public routes built separately from the token-gated ones, then merged) —
//! token comparison itself reuses `bridge::auth`, which is generic bearer-token
//! logic, not bridge-specific.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use sqlx::SqlitePool;
use tauri::AppHandle;

use crate::bridge::auth as bridge_auth;
use crate::config::ConfigStore;
use crate::db::db2_sidecar::Db2SidecarState;
use crate::db::manager::DbManager;
use crate::pty::PtyManager;
use crate::secret::SecretStore;

use super::coordination_ops::CoordinationRegistry;
use super::scope::{ScopeTable, ToolScope};
use super::tools::AiTermTools;

#[derive(Clone)]
struct AuthState {
    token: Arc<String>,
    scopes: Arc<ScopeTable>,
}

async fn auth_middleware(
    State(state): State<AuthState>,
    headers: HeaderMap,
    mut request: Request<Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let authorization = headers.get("authorization").and_then(|v| v.to_str().ok());
    let Some(provided) = bridge_auth::extract_token(authorization, None) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    // 完整 token：全部工具。範圍 token：只放行表上登記的類別。範圍每個請求都由 handler 重新檢查，
    // 所以 session 是誰開的都不影響。
    let scope = if bridge_auth::token_matches(&state.token, &provided) {
        ToolScope::Full
    } else if let Some(categories) = state.scopes.lookup(&provided) {
        ToolScope::Categories(categories)
    } else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    request.extensions_mut().insert(scope);
    Ok(next.run(request).await)
}

/// 只有完整 token 的路由（沒有範圍 token 表）。
#[allow(clippy::too_many_arguments)]
pub fn router(
    token: Arc<String>,
    db_manager: Arc<DbManager>,
    config: Arc<ConfigStore>,
    secrets: Arc<SecretStore>,
    sidecar: Arc<Db2SidecarState>,
    kb_pool: SqlitePool,
    pty_manager: Arc<PtyManager>,
    app: Option<AppHandle>,
    coordination_registry: Arc<CoordinationRegistry>,
) -> Router {
    router_with_scopes(token, db_manager, config, secrets, sidecar, kb_pool, pty_manager, app, coordination_registry, Arc::new(ScopeTable::default()))
}

#[allow(clippy::too_many_arguments)]
pub fn router_with_scopes(
    token: Arc<String>,
    db_manager: Arc<DbManager>,
    config: Arc<ConfigStore>,
    secrets: Arc<SecretStore>,
    sidecar: Arc<Db2SidecarState>,
    kb_pool: SqlitePool,
    pty_manager: Arc<PtyManager>,
    app: Option<AppHandle>,
    coordination_registry: Arc<CoordinationRegistry>,
    scopes: Arc<ScopeTable>,
) -> Router {
    let progress_app = app.clone();
    let service = StreamableHttpService::new(
        move || {
            Ok(AiTermTools::new(
                db_manager.clone(),
                config.clone(),
                secrets.clone(),
                sidecar.clone(),
                kb_pool.clone(),
                pty_manager.clone(),
                app.clone(),
                coordination_registry.clone(),
            ))
        },
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default(),
    );

    let protected = Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(AuthState { token, scopes }, auth_middleware));

    let mut router = Router::new().route("/health", get(|| async { "ok" })).merge(protected);
    // 第三方 MCP 的進度回報：不走完整 token（那是給工具用的），自己用分頁 token 驗證。
    if let Some(app) = progress_app {
        router = router.merge(Router::new().route(aiterm_intake_core::progress::PATH, axum::routing::post(crate::intake::progress::handle::<tauri::Wry>)).with_state(app));
    }
    router
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::ToolMode;
    use serde_json::{json, Value};

    struct Srv {
        addr: std::net::SocketAddr,
        full: String,
        scopes: Arc<ScopeTable>,
        _dir: tempfile::TempDir,
    }

    async fn start(f: impl FnOnce(&mut crate::config::types::McpToolServerConfig)) -> Srv {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(ConfigStore::new_at(dir.path().join("config.toml")));
        config
            .update(|c| {
                c.mcp_tool_server.coordination_enabled = true;
                c.mcp_tool_server.computer_enabled = true;
                c.mcp_tool_server.agent_canvas_enabled = true;
                f(&mut c.mcp_tool_server)
            })
            .unwrap();
        let scopes = Arc::new(ScopeTable::default());
        let full = bridge_auth::generate_token();
        let app = router_with_scopes(
            Arc::new(full.clone()),
            Arc::new(DbManager::new()),
            config,
            Arc::new(SecretStore::new()),
            Arc::new(Db2SidecarState::new(dir.path().to_path_buf())),
            SqlitePool::connect_lazy("sqlite::memory:").unwrap(),
            Arc::new(PtyManager::new()),
            None,
            Arc::new(CoordinationRegistry::new()),
            scopes.clone(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Srv { addr, full, scopes, _dir: dir }
    }

    struct Reply {
        status: u16,
        session: Option<String>,
        json: Option<Value>,
    }

    async fn rpc(s: &Srv, token: Option<&str>, session: Option<&str>, body: Value) -> Reply {
        let c = reqwest::Client::new();
        let mut r = c
            .post(format!("http://{}/mcp", s.addr))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .timeout(std::time::Duration::from_secs(10))
            .json(&body);
        if let Some(t) = token {
            r = r.header("authorization", format!("Bearer {t}"));
        }
        if let Some(sid) = session {
            r = r.header("mcp-session-id", sid);
        }
        let resp = r.send().await.unwrap();
        let status = resp.status().as_u16();
        let session = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(String::from);
        let text = resp.text().await.unwrap_or_default();
        let json = text
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .chain(std::iter::once(text.as_str()))
            .find_map(|d| serde_json::from_str::<Value>(d.trim()).ok().filter(|v| v.get("result").is_some() || v.get("error").is_some()));
        Reply { status, session, json }
    }

    async fn open(s: &Srv, token: &str) -> String {
        let r = rpc(s, Some(token), None, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"t","version":"0"}}})).await;
        assert_eq!(r.status, 200, "initialize");
        let sid = r.session.expect("session id");
        let n = rpc(s, Some(token), Some(&sid), json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
        assert!(n.status == 202 || n.status == 200, "initialized: {}", n.status);
        sid
    }

    async fn names(s: &Srv, token: &str) -> Vec<String> {
        let sid = open(s, token).await;
        let r = rpc(s, Some(token), Some(&sid), json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).await;
        r.json.unwrap()["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    async fn call(s: &Srv, token: &str, sid: &str, tool: &str) -> Value {
        rpc(s, Some(token), Some(sid), json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":tool,"arguments":{}}})).await.json.unwrap()
    }

    fn cats(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn only_categories(names: &[String], allowed: &[&str]) -> bool {
        names.iter().all(|n| allowed.contains(&crate::mcp_server::modes::category(n)))
    }

    #[tokio::test]
    async fn the_full_token_sees_every_tool() {
        let s = start(|_| {}).await;
        let all = names(&s, &s.full).await;
        assert_eq!(all.len(), 27);
        assert!(all.iter().any(|n| n == "spawn_tab") && all.iter().any(|n| n.starts_with("computer_")));
    }

    #[tokio::test]
    async fn a_scoped_token_lists_only_its_categories() {
        let s = start(|_| {}).await;
        let t = s.scopes.issue(&cats(&["database", "knowledge"]));
        let got = names(&s, &t).await;
        assert!(got.iter().any(|n| n == "list_connections") && got.iter().any(|n| n == "list_notebooks"), "{got:?}");
        assert!(only_categories(&got, &["database", "knowledge"]), "{got:?}");
        // 協作／電腦操作總開關都開著，範圍仍擋掉。
        assert!(!got.iter().any(|n| n == "spawn_tab" || n.starts_with("computer_")), "{got:?}");
    }

    #[tokio::test]
    async fn adding_coordination_to_the_scope_makes_those_tools_visible() {
        let s = start(|_| {}).await;
        let t = s.scopes.issue(&cats(&["database", "knowledge", "coordination"]));
        let got = names(&s, &t).await;
        assert!(got.iter().any(|n| n == "spawn_tab"), "{got:?}");
        assert!(only_categories(&got, &["database", "knowledge", "coordination"]), "{got:?}");
    }

    #[tokio::test]
    async fn calling_an_out_of_scope_tool_by_name_is_refused_for_every_such_tool() {
        let s = start(|_| {}).await;
        let all = names(&s, &s.full).await;
        let t = s.scopes.issue(&cats(&["knowledge"]));
        let sid = open(&s, &t).await;
        let outside: Vec<&String> = all.iter().filter(|n| crate::mcp_server::modes::category(n) != "knowledge").collect();
        assert!(outside.len() > 10);
        for tool in outside {
            let r = call(&s, &t, &sid, tool).await;
            assert_eq!(r["result"]["isError"], true, "{tool}: {r}");
            let text = r["result"]["content"][0]["text"].as_str().unwrap_or_default();
            assert_eq!(text, crate::mcp_server::scope::NOT_AVAILABLE, "{tool}");
        }
        // 範圍內的工具不被範圍擋（可能因別的原因出錯，但不是範圍訊息）。
        let r = call(&s, &t, &sid, "list_notebooks").await;
        assert_ne!(r["result"]["content"][0]["text"].as_str().unwrap_or_default(), crate::mcp_server::scope::NOT_AVAILABLE, "{r}");
        // 不存在的工具名也一樣被擋，且訊息不透露別的資訊。
        let r = call(&s, &t, &sid, "no_such_tool").await;
        assert_eq!(r["result"]["isError"], true, "{r}");
    }

    #[tokio::test]
    async fn a_session_opened_with_the_full_token_cannot_be_used_to_widen_a_scoped_token() {
        let s = start(|_| {}).await;
        let full_sid = open(&s, &s.full).await;
        let t = s.scopes.issue(&cats(&["knowledge"]));
        let r = call(&s, &t, &full_sid, "spawn_tab").await;
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert_eq!(r["result"]["content"][0]["text"], crate::mcp_server::scope::NOT_AVAILABLE);
        let l = rpc(&s, Some(&t), Some(&full_sid), json!({"jsonrpc":"2.0","id":9,"method":"tools/list"})).await.json.unwrap();
        let got: Vec<String> = l["result"]["tools"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().into()).collect();
        assert!(only_categories(&got, &["knowledge"]), "{got:?}");
    }

    #[tokio::test]
    async fn the_full_token_is_never_refused_by_scope() {
        let s = start(|_| {}).await;
        let sid = open(&s, &s.full).await;
        let r = call(&s, &s.full, &sid, "spawn_tab").await;
        assert_ne!(r["result"]["content"][0]["text"], crate::mcp_server::scope::NOT_AVAILABLE, "{r}");
    }

    #[tokio::test]
    async fn scope_and_mode_stack_a_disabled_tool_stays_hidden_even_inside_the_scope() {
        let s = start(|c| {
            c.tool_modes.insert("list_notebooks".into(), ToolMode::Disabled);
        })
        .await;
        let t = s.scopes.issue(&cats(&["database", "knowledge"]));
        let got = names(&s, &t).await;
        assert!(!got.iter().any(|n| n == "list_notebooks"), "{got:?}");
        assert!(got.iter().any(|n| n == "search_documents") && got.iter().any(|n| n == "list_connections"));
        let sid = open(&s, &t).await;
        let r = call(&s, &t, &sid, "list_notebooks").await;
        assert_eq!(r["result"]["isError"], true, "{r}");
    }

    #[tokio::test]
    async fn a_revoked_unknown_or_missing_token_is_401() {
        let s = start(|_| {}).await;
        let t = s.scopes.issue(&cats(&["knowledge"]));
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        assert_ne!(rpc(&s, Some(&t), None, body.clone()).await.status, 401, "有效的範圍 token 不該 401");
        s.scopes.revoke(&t);
        assert_eq!(rpc(&s, Some(&t), None, body.clone()).await.status, 401);
        assert_eq!(rpc(&s, Some("nope"), None, body.clone()).await.status, 401);
        assert_eq!(rpc(&s, None, None, body).await.status, 401);
    }

    #[tokio::test]
    async fn clearing_the_table_as_a_restart_does_invalidates_every_scoped_token() {
        let s = start(|_| {}).await;
        let t = s.scopes.issue(&cats(&["knowledge"]));
        assert_ne!(rpc(&s, Some(&t), None, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await.status, 401);
        s.scopes.clear();
        assert_eq!(rpc(&s, Some(&t), None, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await.status, 401);
    }
}
