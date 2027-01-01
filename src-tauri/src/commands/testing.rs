//! 測試中心：把畫面的操作轉給 server。內容原樣轉交，形狀定義在 server 的 `routes_testing`。
use crate::intake::board_remote as br;
use crate::intake::remote::RemoteState;
use aiterm_intake_client::api::Api;
use aiterm_intake_client::ClientError;
use base64::Engine;
use reqwest::Method;
use aiterm_intake_core::testing::problem_file::Source;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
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

/// 匯入這台電腦上的問題清單（JSON 或 ZIP）。`folder`＝截圖資料夾；`commit`＝真的匯入，否則只預覽。
#[tauri::command]
pub async fn testing_import(project: String, path: String, folder: Option<String>, commit: bool, close: bool, rs: Rs<'_>) -> Result<Value, String> {
    let api = br::require(&rs)?;
    let src = read_list(path, folder).await?;
    import(&api, &project, src, commit, close).await.map_err(|e| br::fail(&rs, e))
}

/// 在這台電腦讀檔；讀不到、選錯檔案不是 server 的錯。
async fn read_list(path: String, folder: Option<String>) -> Result<Arc<Source>, String> {
    tokio::task::spawn_blocking(move || Source::open(&path, folder.as_deref())).await.map_err(|e| e.to_string())?.map(Arc::new)
}

async fn import(api: &Api, project: &str, src: Arc<Source>, commit: bool, close: bool) -> Result<Value, ClientError> {
    let (_, url) = route("POST", &format!("projects/{project}/problems")).map_err(ClientError::Server)?;
    let stopped = |e: tokio::task::JoinError| ClientError::Server(e.to_string());
    let mut out = api.request_within(Duration::from_secs(60), Method::POST, &url, Some(json!({"list": src.list, "close": close, "dry_run": !commit}))).await?;
    let (mut found, mut missing, mut failed) = (0, 0, Vec::new());
    for s in out["shots"].as_array().cloned().unwrap_or_default() {
        let (src, at) = (src.clone(), s["path"].as_str().unwrap_or("").to_string());
        let Some(bytes) = tokio::task::spawn_blocking(move || src.image(&at)).await.map_err(stopped)? else {
            missing += 1;
            continue;
        };
        if commit {
            let body = json!({"name": s["name"], "data_b64": base64::engine::general_purpose::STANDARD.encode(bytes)});
            let url = format!("{ROOT}imported/{}/shot", s["defect"].as_str().unwrap_or(""));
            match api.request_within(Duration::from_secs(120), Method::POST, &url, Some(body)).await {
                Ok(_) => {}
                // 一張圖有問題不影響其他的；再匯入一次會補上。
                Err(ClientError::Server(m)) => {
                    failed.push(format!("{}：{m}", s["name"].as_str().unwrap_or("")));
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        found += 1;
    }
    out["images"] = json!({"found": found, "missing": missing, "failed": failed});
    out.as_object_mut().map(|o| o.remove("shots"));
    Ok(out)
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

    /// 選了清單檔就能匯入，截圖從 ZIP 裡拿；下載後再匯入到別的專案，編號不變。
    #[tokio::test]
    async fn a_list_from_this_computer_is_previewed_then_imported_with_its_screenshots() {
        let srv = TestServer::start().await;
        let (a, b) = (srv.project("一").await, srv.project("二").await);
        let admin = srv.paired("管理員", Role::Admin).await;
        let dir = tempfile::tempdir().unwrap();
        let png = base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==").unwrap();
        let list = json!({"formatVersion": 1, "edition": "UAT", "reportAt": "2026-12-30 18:00:00", "problems": [{"id": "BUG-0001", "state": "仍存在", "kind": "UI 畫面", "title": "標題", "tests": [{"steps": ["a"], "expected": "b", "actual": "c", "evidence": [{"screenshot": "E:\\kit\\run1\\a.png"}, {"screenshot": "E:\\kit\\run1\\gone.png"}]}]}]});
        let file = dir.path().join("l.json");
        std::fs::write(&file, list.to_string()).unwrap();
        std::fs::create_dir(dir.path().join("run1")).unwrap();
        std::fs::write(dir.path().join("run1/a.png"), png).unwrap();
        let (file, folder) = (file.to_string_lossy().into_owned(), Some(dir.path().to_string_lossy().into_owned()));
        let count = |v: &Value| (v["added"].as_array().unwrap().len(), v["images"]["found"].as_i64(), v["images"]["missing"].as_i64());

        let seen = import(&admin, &a, read_list(file.clone(), folder.clone()).await.unwrap(), false, false).await.unwrap();
        assert_eq!(count(&seen), (1, Some(1), Some(1)));
        assert_eq!(count(&import(&admin, &a, read_list(file.clone(), folder.clone()).await.unwrap(), true, false).await.unwrap()), (1, Some(1), Some(1)));
        assert_eq!(count(&import(&admin, &a, read_list(file, folder).await.unwrap(), true, false).await.unwrap()), (0, Some(0), Some(1)), "已經有的截圖不重傳");

        let zip = dir.path().join("out.zip");
        std::fs::write(&zip, admin.download(&format!("/v1/testing/projects/{a}/problems?format=zip")).await.unwrap()).unwrap();
        assert_eq!(count(&import(&admin, &b, read_list(zip.to_string_lossy().into_owned(), None).await.unwrap(), true, false).await.unwrap()), (1, Some(1), Some(0)));
        let p = admin.request(Method::GET, &format!("/v1/testing/projects/{b}"), None).await.unwrap();
        assert_eq!((&p["defects"][0]["ext_id"], p["defects"][0]["files"].as_array().unwrap().len()), (&json!("BUG-0001"), 1));
    }
}
