//! 測試中心：把畫面的操作轉給 server。內容原樣轉交，形狀定義在 server 的 `routes_testing`。
use crate::intake::board_remote as br;
use crate::intake::remote::RemoteState;
use aiterm_intake_client::api::Api;
use aiterm_intake_client::ClientError;
use base64::Engine;
use reqwest::Method;
use serde_json::Value;
use std::sync::Arc;
use tauri::State;

type Rs<'a> = State<'a, Arc<RemoteState>>;
const ROOT: &str = "/v1/testing/";

/// 只轉交測試中心的路徑。
fn route(method: &str, path: &str) -> Result<(Method, String), String> {
    let method = match method {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "DELETE" => Method::DELETE,
        _ => return Err("不支援的動作".into()),
    };
    if path.is_empty() || path.split(['/', '?']).any(|p| p.contains("..")) || path.contains(['%', '\\', '#', ' ']) {
        return Err("路徑不正確".into());
    }
    Ok((method, format!("{ROOT}{path}")))
}

/// 沒連 server 或 server 較舊（沒有測試中心）時回 `None`。
#[tauri::command]
pub async fn testing_overview(rs: Rs<'_>) -> Result<Option<Value>, String> {
    let Ok(api) = br::require(&rs) else { return Ok(None) };
    overview(&api).await.map_err(|e| br::fail(&rs, e))
}

async fn overview(api: &Api) -> Result<Option<Value>, ClientError> {
    super::orders::supported(api.request(Method::GET, "/v1/testing/overview", None).await)
}

#[tauri::command]
pub async fn testing_call(method: String, path: String, body: Option<Value>, rs: Rs<'_>) -> Result<Value, String> {
    let (method, path) = route(&method, &path)?;
    br::require(&rs)?.request(method, &path, body).await.map_err(|e| br::fail(&rs, e))
}

/// 下載報告，存到使用者選的位置。
#[tauri::command]
pub async fn testing_download(path: String, dest: String, rs: Rs<'_>) -> Result<(), String> {
    let (_, path) = route("GET", &path)?;
    let bytes = br::require(&rs)?.download(&path).await.map_err(|e| br::fail(&rs, e))?;
    tokio::fs::write(&dest, bytes).await.map_err(|e| format!("無法存到 {dest}：{e}"))
}

/// 缺陷的截圖，給畫面直接顯示。
#[tauri::command]
pub async fn testing_shot(id: String, rs: Rs<'_>) -> Result<String, String> {
    let (_, path) = route("GET", &format!("files/{id}"))?;
    let bytes = br::require(&rs)?.download(&path).await.map_err(|e| br::fail(&rs, e))?;
    let (mime, _) = aiterm_intake_core::attach::sniff(&bytes).ok_or("這不是圖片")?;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiterm_intake_core::api::Role;
    use aiterm_intake_server::testkit::TestServer;
    use serde_json::json;

    #[test]
    fn only_test_center_paths_are_forwarded() {
        assert_eq!(route("GET", "rounds/a/report?format=pdf&lang=zh").unwrap().1, "/v1/testing/rounds/a/report?format=pdf&lang=zh");
        for bad in ["", "../projects/x", "a/../../projects", "%2e%2e/projects", "a b", "a\\b"] {
            assert!(route("DELETE", bad).is_err(), "{bad}");
        }
        assert!(route("PATCH", "a").is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_overview_loads_and_download_errors_say_why() {
        let srv = TestServer::start().await;
        srv.project("範例科技").await;
        let admin = srv.paired("管理員", Role::Admin).await;
        let v = overview(&admin).await.unwrap().unwrap();
        assert_eq!((v["projects"][0]["name"].as_str(), v["is_admin"].as_bool()), (Some("範例科技"), Some(true)));
        let e = admin.download("/v1/testing/rounds/x/report?format=pdf").await.unwrap_err();
        assert!(e.to_string().contains("找不到"), "{e}");
        let e = admin.request(Method::POST, "/v1/testing/testers", Some(json!({"name": " "}))).await.unwrap_err();
        assert!(e.to_string().contains("名稱"), "{e}");
    }
}
