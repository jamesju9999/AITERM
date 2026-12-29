//! 工單（只有共用看板專案有）：把畫面的操作轉給 server。內容原樣轉交，形狀定義在 server 的 `routes_orders`。
use crate::intake::board_remote as br;
use crate::intake::remote::RemoteState;
use aiterm_intake_client::api::Api;
use aiterm_intake_client::ClientError;
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::State;

type Rs<'a> = State<'a, Arc<RemoteState>>;

fn project_path(pid: &str, tail: &str) -> String {
    format!("/v1/board/projects/{}/orders{tail}", br::enc(pid))
}

fn order_path(id: &str, tail: &str) -> String {
    format!("/v1/board/orders/{}{tail}", br::enc(id))
}

/// 舊版 server 沒有工單的路由（404）：回 `None`，畫面就不顯示工單，不當成錯誤。
pub(crate) async fn settings(api: &Api, pid: &str) -> Result<Option<Value>, ClientError> {
    supported(api.request(Method::GET, &project_path(pid, "/settings"), None).await)
}

fn supported(r: Result<Value, ClientError>) -> Result<Option<Value>, ClientError> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(ClientError::Server(m)) if m.starts_with("HTTP 404") => Ok(None),
        Err(e) => Err(e),
    }
}

async fn send(rs: &RemoteState, method: Method, path: &str, body: Option<Value>) -> Result<Value, String> {
    br::require(rs)?.request(method, path, body).await.map_err(|e| br::fail(rs, e))
}

fn shared(project_id: &str) -> Result<&str, String> {
    br::parse(project_id).ok_or_else(|| "只有共用看板專案能使用工單".to_string())
}

/// 本機專案或舊版 server 回 `None`。
#[tauri::command]
pub async fn orders_settings_get(project_id: String, rs: Rs<'_>) -> Result<Option<Value>, String> {
    let Some(pid) = br::parse(&project_id) else { return Ok(None) };
    settings(&br::require(&rs)?, pid).await.map_err(|e| br::fail(&rs, e))
}

#[tauri::command]
pub async fn orders_settings_set(project_id: String, settings: Value, rs: Rs<'_>) -> Result<Value, String> {
    send(&rs, Method::PUT, &project_path(shared(&project_id)?, "/settings"), Some(settings)).await
}

#[tauri::command]
pub async fn orders_list(project_id: String, rs: Rs<'_>) -> Result<Value, String> {
    send(&rs, Method::GET, &project_path(shared(&project_id)?, ""), None).await
}

#[tauri::command]
pub async fn orders_create(project_id: String, title: String, requirement: String, rs: Rs<'_>) -> Result<Value, String> {
    send(&rs, Method::POST, &project_path(shared(&project_id)?, ""), Some(json!({"title": title, "requirement": requirement}))).await
}

#[tauri::command]
pub async fn orders_get(order_id: String, rs: Rs<'_>) -> Result<Value, String> {
    send(&rs, Method::GET, &order_path(&order_id, ""), None).await
}

#[tauri::command]
pub async fn orders_diff(order_id: String, rs: Rs<'_>) -> Result<Value, String> {
    send(&rs, Method::GET, &order_path(&order_id, "/diff"), None).await
}

/// `sha` 是審核人畫面上看到的版本；已經換了新版本時 server 會拒絕。
#[tauri::command]
pub async fn orders_decide(order_id: String, gate: String, sha: String, approve: bool, reason: String, rs: Rs<'_>) -> Result<(), String> {
    send(&rs, Method::POST, &order_path(&order_id, "/decision"), Some(json!({"gate": gate, "sha": sha, "approve": approve, "reason": reason}))).await.map(|_| ())
}

#[tauri::command]
pub async fn orders_retry(order_id: String, rs: Rs<'_>) -> Result<(), String> {
    send(&rs, Method::POST, &order_path(&order_id, "/retry"), None).await.map(|_| ())
}

#[tauri::command]
pub async fn orders_move(order_id: String, up: bool, rs: Rs<'_>) -> Result<(), String> {
    send(&rs, Method::POST, &order_path(&order_id, "/move"), Some(json!({"up": up}))).await.map(|_| ())
}

#[tauri::command]
pub async fn orders_cancel(order_id: String, rs: Rs<'_>) -> Result<(), String> {
    send(&rs, Method::POST, &order_path(&order_id, "/cancel"), None).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiterm_intake_core::api::Role;
    use aiterm_intake_server::testkit::TestServer;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn settings_roundtrip_and_a_server_without_orders_reads_as_unsupported() {
        let srv = TestServer::start().await;
        let pid = srv.project("範例科技").await;
        let admin = srv.paired("管理員", Role::Admin).await;
        let v = settings(&admin, &pid).await.unwrap().unwrap();
        assert_eq!((v["enabled"].as_bool(), v["is_admin"].as_bool()), (Some(false), Some(true)));
        // 沒有這個路由（舊版 server 的樣子）＝不支援；專案不存在則是真的錯誤。
        assert_eq!(supported(admin.request(Method::GET, "/v1/board/no-such-route", None).await).unwrap(), None);
        assert!(settings(&admin, "沒有這個專案").await.is_err());
        let e = admin.request(Method::POST, &project_path(&pid, ""), Some(json!({"title": "a", "requirement": "b"}))).await.unwrap_err();
        assert!(e.to_string().contains("還沒啟用"), "server 的原因要原樣回來：{e}");
    }
}
