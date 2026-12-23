//! 寫入這台電腦的剪貼簿。
//!
//! 網頁的 `navigator.clipboard` 只能在使用者點擊的當下寫入；遠端終端機的程式
//! 複製文字時，內容是隔了一趟網路才回來的，那時已經不算點擊，所以走原生的。

use tauri::AppHandle;
use tauri_plugin_clipboard_manager::ClipboardExt;

#[tauri::command]
pub fn clipboard_write_text(app: AppHandle, text: String) -> Result<(), String> {
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}
