//! 觀看端的 Tauri commands。
//!
//! 傳輸跑在 Rust（見 `share::viewer` 的說明），前端只負責發起連線、
//! 送按鍵、訂閱事件。

use std::sync::Arc;

use tauri::{AppHandle, State};

use crate::commands::remote_hosts::resolve_connect_key;
use crate::secret::SecretStore;
use crate::share::history_send::HistoryQuery;
use crate::share::viewer_manager::{Connected, ViewerManager};

#[tauri::command]
pub async fn share_viewer_connect(
    host: String,
    port: u16,
    code: String,
    display_name: String,
    key: Option<String>,
    // 地址簿的條目 id。帶了它就由後端自己去 keychain 取金鑰，`key` 不採用——
    // 已存的金鑰因此從頭到尾不跨 IPC。
    saved_host_id: Option<String>,
    viewers: State<'_, Arc<ViewerManager>>,
    secrets: State<'_, Arc<SecretStore>>,
    app: AppHandle,
) -> Result<Connected, String> {
    // **不要寫成 `secrets.get(k).ok().flatten()`。** SecretStore::get 回的是
    // Result<Option<String>>：Ok(None) 是「這台沒有這把金鑰」，Err 是「keychain
    // 讀不到」。壓成同一個 None 的話，keychain 鎖住會顯示成「金鑰不在這台電腦
    // 上，請重新輸入」，使用者就會去重貼一把其實好好的金鑰。
    let key = resolve_connect_key(saved_host_id.as_deref(), key, |k| {
        // 用 `{e:#}` 而不是 `.to_string()`：SecretStore 內部用 anyhow 的
        // with_context 包了一層，`.to_string()` 只會拿到最外層那句
        // 「opening keychain entry for ...」，真正的原因被吃掉。
        // （write_entry 已經為寫入路徑修過同一個問題，讀取路徑沒有。）
        secrets.get(k).map_err(|e| format!("{e:#}"))
    })?;
    viewers
        .connect(app, host, port, code, display_name, key)
        .await
        .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub async fn share_viewer_send(
    conn_id: String,
    data: String,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<(), String> {
    viewers
        .send(&conn_id, data.into_bytes())
        .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub async fn share_viewer_resize(
    conn_id: String,
    cols: u16,
    rows: u16,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<(), String> {
    viewers.resize(&conn_id, cols, rows);
    Ok(())
}

#[tauri::command]
pub async fn share_viewer_disconnect(
    conn_id: String,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<(), String> {
    viewers.disconnect(&conn_id);
    Ok(())
}

/// 前端訂閱好所有事件了，放行事件 pump。
///
/// **這不是可有可無的最佳化。** 沒有它的話，主控端瞬間核准（CLI host 的金鑰
/// 模式就是這樣）時，`Granted` 與它後面那批畫面重播會在前端掛載訂閱之前就
/// 送出去，而 Tauri 事件不重播——畫面會永遠停在「等待對方同意」。
#[tauri::command]
pub async fn share_viewer_ready(
    conn_id: String,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<(), String> {
    viewers.mark_ready(&conn_id);
    Ok(())
}

/// 遠端目前這段 Claude Code 對話的問題清單（`claude_log::QuestionList`）。
#[tauri::command]
pub async fn share_viewer_history_list(
    conn_id: String,
    known: Option<String>,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<serde_json::Value, String> {
    viewers.history(&conn_id, HistoryQuery::List { known }).await
}

/// 某個問題那一輪的內容（`claude_log::Turn`）。
#[tauri::command]
pub async fn share_viewer_history_turn(
    conn_id: String,
    log: String,
    question: String,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<serde_json::Value, String> {
    viewers.history(&conn_id, HistoryQuery::Turn { log, question }).await
}

/// 傳一個貼上的檔案給主控端，回傳它在主控端的路徑。
///
/// 錯誤是機器可讀的代碼（`too_large`、`not_allowed`、`disconnected`…），由
/// 前端翻成文字。
#[tauri::command]
pub async fn share_viewer_upload_data(
    conn_id: String,
    name: String,
    base64_data: String,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let data = STANDARD.decode(base64_data).map_err(|_| "bad_data".to_string())?;
    viewers.upload(&conn_id, name, data).await
}

/// 傳一個拖進來的檔案。系統拖放只給路徑，所以由後端讀檔。
#[tauri::command]
pub async fn share_viewer_upload_path(
    conn_id: String,
    path: String,
    max_bytes: u64,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<String, String> {
    let (name, data) = tokio::task::spawn_blocking(move || {
        read_for_upload(std::path::Path::new(&path), max_bytes)
    })
    .await
    .map_err(|_| "io_error".to_string())??;
    viewers.upload(&conn_id, name, data).await
}

fn read_for_upload(path: &std::path::Path, max_bytes: u64) -> Result<(String, Vec<u8>), String> {
    let meta = std::fs::metadata(path).map_err(|_| "io_error".to_string())?;
    if meta.is_dir() {
        return Err("is_directory".to_string());
    }
    // 管線、裝置檔之類的讀了可能永遠不會結束。
    if !meta.is_file() {
        return Err("io_error".to_string());
    }
    if meta.len() > max_bytes {
        return Err("too_large".to_string());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let data = std::fs::read(path).map_err(|_| "io_error".to_string())?;
    Ok((name, data))
}

#[cfg(test)]
mod tests {
    use super::read_for_upload;

    #[test]
    fn reads_a_regular_file_with_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a b.txt");
        std::fs::write(&p, b"hi").unwrap();
        assert_eq!(read_for_upload(&p, 2), Ok(("a b.txt".to_string(), b"hi".to_vec())));
    }

    #[test]
    fn refuses_folders_oversized_and_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("big");
        std::fs::write(&p, b"123").unwrap();
        assert_eq!(read_for_upload(tmp.path(), 99), Err("is_directory".to_string()));
        assert_eq!(read_for_upload(&p, 2), Err("too_large".to_string()));
        assert_eq!(read_for_upload(&tmp.path().join("nope"), 9), Err("io_error".to_string()));
    }
}
