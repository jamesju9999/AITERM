//! 工單（只有共用看板專案有）：把畫面的操作轉給 server。內容原樣轉交，形狀定義在 server 的 `routes_orders`。
use crate::intake::board_remote as br;
use crate::intake::remote::RemoteState;
use aiterm_intake_client::api::Api;
use aiterm_intake_client::ClientError;
use aiterm_intake_core::order_files;
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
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

pub(super) fn supported(r: Result<Value, ClientError>) -> Result<Option<Value>, ClientError> {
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

/// 審核台：所有共用專案的工單、待回答的問題與投件問題。沒連 server 或 server 較舊時回 `None`。
#[tauri::command]
pub async fn orders_review(rs: Rs<'_>) -> Result<Option<Value>, String> {
    let Ok(api) = br::require(&rs) else { return Ok(None) };
    review(&api).await.map_err(|e| br::fail(&rs, e))
}

async fn review(api: &Api) -> Result<Option<Value>, ClientError> {
    let mut v = supported(api.request(Method::GET, "/v1/board/review", None).await)?;
    // 畫面上的共用專案都用 `remote:` 開頭的 id。
    for (list, key) in [("projects", "id"), ("orders", "project_id"), ("questions", "project_id"), ("drops", "project_id")] {
        for row in v.as_mut().and_then(|v| v[list].as_array_mut()).into_iter().flatten() {
            // 空的是新專案投件資料夾，不屬於任何專案。
            if let Some(id) = row[key].as_str().filter(|id| !id.is_empty()) {
                row[key] = br::project_id(id).into();
            }
        }
    }
    Ok(v)
}

#[tauri::command]
pub async fn orders_new_systems_get(rs: Rs<'_>) -> Result<Value, String> {
    send(&rs, Method::GET, "/v1/board/new-projects/settings", None).await
}

#[tauri::command]
pub async fn orders_new_systems_set(settings: Value, rs: Rs<'_>) -> Result<Value, String> {
    send(&rs, Method::PUT, "/v1/board/new-projects/settings", Some(settings)).await
}

/// 建立全新系統：專案、程式庫、團隊與第一張工單都由 server 準備。
#[tauri::command]
pub async fn orders_new_system_create(title: String, requirement: String, paths: Vec<String>, rs: Rs<'_>) -> Result<Value, String> {
    upload(&rs, "/v1/board/new-projects", title, requirement, paths).await
}

#[tauri::command]
pub async fn orders_create(project_id: String, title: String, requirement: String, paths: Vec<String>, rs: Rs<'_>) -> Result<Value, String> {
    upload(&rs, &project_path(shared(&project_id)?, ""), title, requirement, paths).await
}

async fn upload(rs: &RemoteState, path: &str, title: String, requirement: String, paths: Vec<String>) -> Result<Value, String> {
    let files = tokio::task::spawn_blocking(move || read_files(&paths)).await.map_err(|e| e.to_string())??;
    let body = json!({"title": title, "requirement": requirement, "files": files});
    // 附檔要上傳，Office 檔還要等 server 讀完內容才回應。
    br::require(rs)?.request_within(Duration::from_secs(900), Method::POST, path, Some(body)).await.map_err(|e| br::fail(rs, e))
}

/// 讀出要附上的檔案。格式與大小先在這裡擋，不用上傳完才知道；server 會再檢查一次。
fn read_files(paths: &[String]) -> Result<Vec<Value>, String> {
    let mut total = 0;
    let mut out = Vec::new();
    for p in paths {
        let p = Path::new(p);
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let meta = std::fs::metadata(p).map_err(|e| format!("讀不到「{name}」：{e}"))?;
        if meta.is_dir() {
            return Err(format!("「{name}」是資料夾，請選裡面的檔案"));
        }
        order_files::check_name(&name)?;
        order_files::check_size(&name, meta.len())?;
        total += meta.len();
        order_files::check_batch(paths.len(), total)?;
        let bytes = std::fs::read(p).map_err(|e| format!("讀不到「{name}」：{e}"))?;
        out.push(json!({"name": name, "data_b64": base64::engine::general_purpose::STANDARD.encode(bytes)}));
    }
    Ok(out)
}

/// 下載需求文件到這台電腦，回傳本機路徑。
async fn fetch_file(api: &Api, root: &Path, order_id: &str, name: &str) -> Result<PathBuf, ClientError> {
    // 名稱來自 server：只拿來當檔名，不能帶路徑；格式也限定是文件，不會打開程式。
    let file = order_files::clean_name(name);
    order_files::check_name(&file).map_err(ClientError::Server)?;
    let bytes = api.download(&order_path(order_id, &format!("/files/{}", br::enc(name)))).await?;
    let dir = root.join("order-files").join(aiterm_intake_core::orders::short(order_id));
    let path = dir.join(file);
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, bytes)).map_err(|e| ClientError::Server(format!("無法存下檔案：{e}")))?;
    Ok(path)
}

/// 用這台電腦的預設程式打開需求文件。
#[tauri::command]
pub async fn orders_open_file(order_id: String, name: String, rs: Rs<'_>) -> Result<(), String> {
    let path = fetch_file(&br::require(&rs)?, &rs.attach_root(), &order_id, &name).await.map_err(|e| br::fail(&rs, e))?;
    tokio::task::spawn_blocking(move || open::that(path)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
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
pub async fn orders_decide(order_id: String, gate: String, sha: String, approve: bool, reason: String, test_command: String, rs: Rs<'_>) -> Result<(), String> {
    send(&rs, Method::POST, &order_path(&order_id, "/decision"), Some(json!({"gate": gate, "sha": sha, "approve": approve, "reason": reason, "test_command": test_command}))).await.map(|_| ())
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_review_desk_uses_the_ids_the_screens_know() {
        let srv = TestServer::start().await;
        let pid = srv.project("範例科技").await;
        let new = aiterm_intake_core::order_store::NewOrder { project_id: &pid, title: "t", requirement: "r", spec_gate: true, created_by: "x", created_by_id: "" };
        aiterm_intake_core::order_store::create(&srv.state().pools.intake, new).await.unwrap();
        let v = review(&srv.paired("小明", Role::Member).await).await.unwrap().unwrap();
        let id = format!("remote:{pid}");
        assert_eq!((v["projects"][0]["id"].as_str(), v["orders"][0]["project_id"].as_str()), (Some(id.as_str()), Some(id.as_str())));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_problem_with_the_new_project_folder_belongs_to_no_project() {
        use aiterm_intake_core::new_projects as np;
        let srv = TestServer::start().await;
        let gone = tempfile::tempdir().unwrap().path().to_string_lossy().into_owned();
        np::save_settings(&srv.state().pools.intake, &np::Settings { repo_root: gone.clone(), drop_dir: gone, reviewers: vec![] }).await.unwrap();
        let now = std::time::Instant::now();
        aiterm_intake_server::order_drop::collect(srv.state(), np::INBOX, now, Duration::ZERO, Duration::ZERO).await;
        let v = review(&srv.paired("管理員", Role::Admin).await).await.unwrap().unwrap();
        assert_eq!((v["drops"][0]["project_id"].as_str(), v["new_systems"]["can_create"].as_bool()), (Some(""), Some(true)));
        let v = review(&srv.paired("小明", Role::Member).await).await.unwrap().unwrap();
        assert_eq!(v["drops"], json!([]), "處理不了的人不用看到");
    }

    #[test]
    fn files_are_checked_before_uploading() {
        let t = tempfile::tempdir().unwrap();
        let at = |n: &str| t.path().join(n).to_string_lossy().into_owned();
        std::fs::write(at("需求.md"), "做登入").unwrap();
        std::fs::write(at("a.exe"), "MZ").unwrap();
        std::fs::create_dir(at("夾")).unwrap();
        let v = read_files(&[at("需求.md")]).unwrap();
        assert_eq!((v[0]["name"].as_str(), v[0]["data_b64"].as_str()), (Some("需求.md"), Some("5YGa55m75YWl")));
        assert!(read_files(&[at("a.exe")]).unwrap_err().contains("格式不支援"));
        assert!(read_files(&[at("夾")]).unwrap_err().contains("資料夾"));
        assert!(read_files(&[at("沒有.md")]).unwrap_err().contains("沒有.md"));
        assert!(read_files(&vec![at("需求.md"); order_files::MAX_FILES + 1]).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_requirement_file_is_fetched_by_name_and_stays_inside_the_cache() {
        let srv = TestServer::start().await;
        let admin = srv.paired("管理員", Role::Admin).await;
        let pid = srv.project("範例科技").await;
        let pool = &srv.state().pools.intake;
        let new = aiterm_intake_core::order_store::NewOrder { project_id: &pid, title: "t", requirement: "r", spec_gate: true, created_by: "x", created_by_id: "" };
        aiterm_intake_core::order_store::create_as(pool, "o1", new, None).await.unwrap();
        aiterm_intake_server::order_drop::store(srv.state(), "o1", vec![order_files::Doc { name: "需求 1.md".into(), bytes: b"hi".to_vec() }]).await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let p = fetch_file(&admin, root.path(), "o1", "需求 1.md").await.unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"hi");
        assert!(p.starts_with(root.path()));
        assert!(fetch_file(&admin, root.path(), "o1", "../../x.md").await.is_err());
        assert!(fetch_file(&admin, root.path(), "o1", "x.command").await.is_err());
    }
}
