//! 問題處理的第三方 MCP 伺服器（server）：清單／祕密／管理 API、權限、稽核、專案選擇驗證。
use aiterm_intake_client::api::Api;
use aiterm_intake_client::ClientError;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::config;
use aiterm_intake_core::host::Secrets;
use aiterm_intake_server::audit;
use aiterm_intake_server::testkit::TestServer;
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const SECRET: &str = "sk-特徵祕密字串-9f8e7d";
const HSECRET: &str = "Bearer-特徵標頭祕密-1a2b3c";

struct R {
    srv: TestServer,
    admin: Api,
    member: Api,
    pid: String,
}

async fn rig() -> R {
    let srv = TestServer::start().await;
    let (admin, member) = (srv.paired("小華", Role::Admin).await, srv.paired("小明", Role::Member).await);
    let pid = srv.project("範例科技").await;
    R { srv, admin, member, pid }
}

fn stdio(id: &str) -> Value {
    json!({"id": id, "name": format!("伺服器 {id}"), "transport": "stdio", "command": "npx", "args": ["-y", "some-mcp"], "env_keys": ["API_KEY", "OTHER"]})
}
fn http(id: &str) -> Value {
    json!({"id": id, "name": "遠端", "transport": "http", "url": "https://mcp.example.com/mcp", "header_keys": ["Authorization"]})
}

/// 400：server 帶說明訊息（不是裸的「HTTP xxx」）。
fn is_400(e: &ClientError) -> bool {
    matches!(e, ClientError::Server(m) if !m.starts_with("HTTP"))
}

impl R {
    async fn post(&self, body: Value) -> Result<Value, ClientError> {
        self.admin.request(Method::POST, "/v1/mcp-servers", Some(body)).await
    }
    async fn list(&self) -> Value {
        self.admin.request(Method::GET, "/v1/mcp-servers", None).await.unwrap()
    }
    async fn secrets(&self, id: &str, body: Value) -> Result<Value, ClientError> {
        self.admin.request(Method::PUT, &format!("/v1/mcp-servers/{id}/secrets"), Some(body)).await
    }
    async fn select(&self, servers: &[&str], scope: &[&str]) -> Result<Value, ClientError> {
        let path = format!("/v1/projects/{}/config", self.pid);
        let mut got = self.admin.request(Method::GET, &path, None).await.unwrap();
        let cfg = &mut got["config"];
        cfg["mcp_servers"] = json!(servers);
        cfg["mcp_tools_scope"] = json!(scope);
        self.admin.request(Method::PUT, &path, Some(json!({"config": cfg.clone(), "telegram_default": false}))).await
    }
    async fn audit(&self) -> Vec<audit::Entry> {
        audit::recent(&self.srv.state().pools.server, 200).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn members_can_read_but_only_admins_can_write() {
    let r = rig().await;
    r.post(stdio("fs")).await.unwrap();
    let m = &r.member;
    assert_eq!(m.request(Method::GET, "/v1/mcp-servers", None).await.unwrap().as_array().unwrap().len(), 1, "成員可讀清單");
    assert!(matches!(m.request(Method::POST, "/v1/mcp-servers", Some(stdio("x1"))).await, Err(ClientError::Forbidden)));
    assert!(matches!(m.request(Method::PATCH, "/v1/mcp-servers/fs", Some(json!({"enabled": false}))).await, Err(ClientError::Forbidden)));
    assert!(matches!(m.request(Method::DELETE, "/v1/mcp-servers/fs", None).await, Err(ClientError::Forbidden)));
    assert!(matches!(m.request(Method::PUT, "/v1/mcp-servers/fs/secrets", Some(json!({"env": {"API_KEY": SECRET}}))).await, Err(ClientError::Forbidden)), "成員不能寫祕密");
    assert!(r.srv.state().secrets.get("mcp_server:fs:env:API_KEY").is_none(), "被擋的請求不能寫進祕密庫");
    assert_eq!(r.list().await.as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_update_secrets_delete_flow_never_leaks_values() {
    let r = rig().await;
    let created = r.post(stdio("fs")).await.unwrap();
    assert_eq!((created["id"].clone(), created["enabled"].clone()), (json!("fs"), json!(true)));
    assert_eq!(created["env_set"], json!({"API_KEY": false, "OTHER": false}));

    let mut all = vec![created.to_string()];
    // 祕密：存進祕密庫，回應只有布林。
    let s = r.secrets("fs", json!({"env": {"API_KEY": SECRET}})).await.unwrap();
    all.push(s.to_string());
    assert_eq!(s["env_set"], json!({"API_KEY": true, "OTHER": false}));
    assert_eq!(r.srv.state().secrets.get("mcp_server:fs:env:API_KEY").as_deref(), Some(SECRET));
    // 另一個 http 伺服器的 header 祕密。
    all.push(r.post(http("remote")).await.unwrap().to_string());
    all.push(r.secrets("remote", json!({"header": {"Authorization": HSECRET}})).await.unwrap().to_string());
    assert_eq!(r.srv.state().secrets.get("mcp_server:remote:header:Authorization").as_deref(), Some(HSECRET));

    // 清單（管理員與成員）、PATCH 回應都不含值。
    all.push(r.list().await.to_string());
    all.push(r.member.request(Method::GET, "/v1/mcp-servers", None).await.unwrap().to_string());
    let patched = r.admin.request(Method::PATCH, "/v1/mcp-servers/fs", Some(json!({"name": "檔案系統", "enabled": false, "tools": {"mode": "deny", "names": ["write_file"]}}))).await.unwrap();
    all.push(patched.to_string());
    assert_eq!((patched["name"].clone(), patched["enabled"].clone()), (json!("檔案系統"), json!(false)));
    assert_eq!(patched["tools"], json!({"mode": "deny", "names": ["write_file"]}));
    assert_eq!(patched["command"], json!("npx"), "沒給的欄位不變");
    assert_eq!(patched["env_set"]["API_KEY"], json!(true), "改定義不會清掉祕密");
    for body in &all {
        assert!(!body.contains(SECRET) && !body.contains(HSECRET), "回應不能含祕密值：{body}");
    }
    // 設定檔（intake.db）裡也沒有值。
    let stored = aiterm_intake_core::store::get_setting(&r.srv.state().pools.intake, "mcp_servers").await.unwrap().unwrap();
    assert!(!stored.contains(SECRET) && !stored.contains(HSECRET));

    // 刪除：定義、祕密都消失。
    r.admin.request(Method::DELETE, "/v1/mcp-servers/fs", None).await.unwrap();
    assert_eq!(r.list().await.as_array().unwrap().len(), 1);
    assert!(r.srv.state().secrets.get("mcp_server:fs:env:API_KEY").is_none(), "刪除要連祕密一起刪");
    assert!(r.srv.state().secrets.get("mcp_server:remote:header:Authorization").is_some(), "別的伺服器不受影響");
    assert!(r.admin.request(Method::DELETE, "/v1/mcp-servers/fs", None).await.is_err(), "再刪一次是 404");
    assert!(r.admin.request(Method::PATCH, "/v1/mcp-servers/nope", Some(json!({"enabled": true}))).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_definitions_duplicates_and_the_cap_are_400() {
    let r = rig().await;
    r.post(stdio("fs")).await.unwrap();
    let e = r.post(stdio("fs")).await.unwrap_err();
    assert!(is_400(&e), "id 重複：{e:?}");
    for (why, body) in [
        ("保留名", json!({"id": "aiterm-tools", "name": "x", "transport": "stdio", "command": "c"})),
        ("id 格式", json!({"id": "Bad_ID", "name": "x", "transport": "stdio", "command": "c"})),
        ("stdio 缺 command", json!({"id": "a1", "name": "x", "transport": "stdio", "command": "  "})),
        ("http 網址非 http(s)", json!({"id": "a2", "name": "x", "transport": "http", "url": "ftp://h/x"})),
        ("sse 沒網址", json!({"id": "a3", "name": "x", "transport": "sse"})),
        ("工具名格式", json!({"id": "a4", "name": "x", "transport": "stdio", "command": "c", "tools": {"mode": "allow", "names": ["bad name"]}})),
    ] {
        let e = r.post(body).await.unwrap_err();
        assert!(is_400(&e), "{why}：{e:?}");
    }
    // PATCH 改成不合法也要 400，且原定義不變。
    let e = r.admin.request(Method::PATCH, "/v1/mcp-servers/fs", Some(json!({"command": ""}))).await.unwrap_err();
    assert!(is_400(&e), "{e:?}");
    assert_eq!(r.list().await[0]["command"], json!("npx"));
    // 上限 30 個（已有 1 個）。
    for i in 1..30 {
        r.post(stdio(&format!("s{i}"))).await.unwrap();
    }
    assert_eq!(r.list().await.as_array().unwrap().len(), 30);
    let e = r.post(stdio("overflow")).await.unwrap_err();
    assert!(is_400(&e), "超過上限：{e:?}");
    assert_eq!(r.list().await.as_array().unwrap().len(), 30);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secrets_accept_only_declared_keys_and_empty_string_deletes() {
    let r = rig().await;
    r.post(stdio("fs")).await.unwrap();
    let e = r.secrets("fs", json!({"env": {"NOT_DECLARED": SECRET}})).await.unwrap_err();
    assert!(is_400(&e), "{e:?}");
    let e = r.secrets("fs", json!({"header": {"Authorization": SECRET}})).await.unwrap_err();
    assert!(is_400(&e), "stdio 沒宣告 header 鍵：{e:?}");
    assert!(r.srv.state().secrets.get("mcp_server:fs:env:NOT_DECLARED").is_none());
    // 混合：有一個鍵不合法時整個請求不生效。
    assert!(r.secrets("fs", json!({"env": {"API_KEY": SECRET, "ZZZ": "x"}})).await.is_err());
    assert!(r.srv.state().secrets.get("mcp_server:fs:env:API_KEY").is_none(), "整個請求要不生效");
    // 設定後再用空字串刪除。
    r.secrets("fs", json!({"env": {"API_KEY": SECRET}})).await.unwrap();
    assert!(r.srv.state().secrets.get("mcp_server:fs:env:API_KEY").is_some());
    let s = r.secrets("fs", json!({"env": {"API_KEY": ""}})).await.unwrap();
    assert_eq!(s["env_set"]["API_KEY"], json!(false));
    assert!(r.srv.state().secrets.get("mcp_server:fs:env:API_KEY").is_none());
    assert!(r.secrets("nope", json!({"env": {}})).await.is_err(), "不存在的伺服器");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_selection_must_name_existing_enabled_unique_servers_and_known_scopes() {
    let r = rig().await;
    r.post(stdio("fs")).await.unwrap();
    r.post(http("remote")).await.unwrap();
    r.admin.request(Method::PATCH, "/v1/mcp-servers/remote", Some(json!({"enabled": false}))).await.unwrap();
    for (why, servers, scope) in [
        ("不存在", vec!["ghost"], vec![]),
        ("停用", vec!["remote"], vec![]),
        ("重複", vec!["fs", "fs"], vec![]),
        ("範圍不認得", vec!["fs"], vec!["database", "root"]),
    ] {
        let e = r.select(&servers, &scope).await.unwrap_err();
        assert!(is_400(&e), "{why}：{e:?}");
        assert!(config::load(&r.srv.state().pools.intake, &r.pid).await.mcp_servers.is_empty(), "{why}：400 不能存進去");
    }
    // 成員不能存專案設定（沿用既有授權）。
    let path = format!("/v1/projects/{}/config", r.pid);
    let cfg = r.member.request(Method::GET, &path, None).await.unwrap();
    assert!(matches!(r.member.request(Method::PUT, &path, Some(json!({"config": cfg["config"].clone(), "telegram_default": false}))).await, Err(ClientError::Forbidden)));
    // 合法的選擇存得進去，並寫稽核。
    r.select(&["fs"], &["database", "coordination"]).await.unwrap();
    let c = config::load(&r.srv.state().pools.intake, &r.pid).await;
    assert_eq!((c.mcp_servers, c.mcp_tools_scope), (vec!["fs".to_string()], vec!["database".to_string(), "coordination".to_string()]));
    let a = r.audit().await;
    let pick = a.iter().find(|e| e.action == "mcp.project.select").expect("專案勾選變更要有稽核");
    assert!(pick.target.contains("fs") && pick.target.contains(&r.pid));
    // 沒改勾選時不重複記。
    let n = a.iter().filter(|e| e.action == "mcp.project.select").count();
    r.select(&["fs"], &["database", "coordination"]).await.unwrap();
    assert_eq!(r.audit().await.iter().filter(|e| e.action == "mcp.project.select").count(), n);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_server_removes_it_from_project_selections_and_audits_without_values() {
    let r = rig().await;
    r.post(stdio("fs")).await.unwrap();
    r.post(http("remote")).await.unwrap();
    r.secrets("fs", json!({"env": {"API_KEY": SECRET}})).await.unwrap();
    r.secrets("remote", json!({"header": {"Authorization": HSECRET}})).await.unwrap();
    r.select(&["fs", "remote"], &[]).await.unwrap();
    r.admin.request(Method::PATCH, "/v1/mcp-servers/remote", Some(json!({"enabled": false}))).await.unwrap();
    r.admin.request(Method::DELETE, "/v1/mcp-servers/fs", None).await.unwrap();
    assert_eq!(config::load(&r.srv.state().pools.intake, &r.pid).await.mcp_servers, vec!["remote".to_string()], "刪掉的伺服器要從專案選擇移除");

    let a = r.audit().await;
    for action in ["mcp.server.add", "mcp.server.update", "mcp.server.remove", "mcp.server.secrets"] {
        assert!(a.iter().any(|e| e.action == action), "缺稽核 {action}");
    }
    let add = a.iter().find(|e| e.action == "mcp.server.add" && e.target.contains("remote")).unwrap();
    assert!(add.target.contains("http"), "稽核帶 transport：{}", add.target);
    let rm = a.iter().find(|e| e.action == "mcp.server.remove").unwrap();
    assert!(rm.target.contains("fs") && rm.target.contains("stdio"));
    let sec = a.iter().find(|e| e.action == "mcp.server.secrets" && e.target.contains("fs")).unwrap();
    assert!(sec.target.contains("API_KEY"), "稽核可帶鍵名：{}", sec.target);
    for e in &a {
        assert!(!format!("{} {} {}", e.member, e.action, e.target).contains(SECRET) && !e.target.contains(HSECRET), "稽核不能含祕密值：{e:?}");
        let _ = BTreeMap::<String, String>::new();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_disabled_after_it_was_selected_can_stay_selected_but_cannot_be_newly_selected() {
    let r = rig().await;
    r.post(stdio("fs")).await.unwrap();
    r.post(http("remote")).await.unwrap();
    r.post(http("other")).await.unwrap();
    r.select(&["fs", "remote"], &[]).await.unwrap();
    r.admin.request(Method::PATCH, "/v1/mcp-servers/remote", Some(json!({"enabled": false}))).await.unwrap();
    r.admin.request(Method::PATCH, "/v1/mcp-servers/other", Some(json!({"enabled": false}))).await.unwrap();
    let pools = &r.srv.state().pools.intake;
    // 原本勾選的停用伺服器保留：專案其他設定照常存得進去。
    r.select(&["fs", "remote"], &["database"]).await.expect("保留已勾選的停用 id 不能擋住儲存");
    let c = config::load(pools, &r.pid).await;
    assert_eq!((c.mcp_servers, c.mcp_tools_scope), (vec!["fs".to_string(), "remote".to_string()], vec!["database".to_string()]));
    // 新勾選一個停用的仍然拒絕，且沒存進去。
    let e = r.select(&["fs", "remote", "other"], &["database"]).await.unwrap_err();
    assert!(is_400(&e), "{e:?}");
    assert_eq!(config::load(pools, &r.pid).await.mcp_servers, vec!["fs".to_string(), "remote".to_string()]);
    // 不存在的 id 一律拒絕，即使它「原本」就在設定裡（例如舊資料）。
    let mut c = config::load(pools, &r.pid).await;
    c.mcp_servers.push("ghost".into());
    config::save(pools, &r.pid, &c).await.unwrap();
    let e = r.select(&["fs", "remote", "ghost"], &[]).await.unwrap_err();
    assert!(is_400(&e), "{e:?}");
    // 取消勾選後（拿掉停用的）可以存。
    c.mcp_servers = vec!["fs".into()];
    config::save(pools, &r.pid, &c).await.unwrap();
    r.select(&["fs"], &[]).await.unwrap();
}
