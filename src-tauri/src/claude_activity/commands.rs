use std::path::PathBuf;
use std::sync::Arc;

use aiterm_core::claude_log::{QuestionList, Session, Turn, IO_ERROR};
use tauri::State;

use super::tree::{Snapshot, ToolDetail};
use super::ClaudeActivity;

/// 側欄掛載時先取一次快照（事件可能在它訂閱之前就送出了）。
#[tauri::command]
pub fn claude_activity_snapshot(activity: State<'_, Arc<ClaudeActivity>>, session_id: String) -> Snapshot {
    activity.snapshot(&session_id)
}

/// 點選工具節點時取完整輸入與輸出（不放進每次事件，避免事件變大）。
#[tauri::command]
pub fn claude_activity_tool_detail(
    activity: State<'_, Arc<ClaudeActivity>>,
    session_id: String,
    tool_id: String,
) -> Option<ToolDetail> {
    activity.tool_detail(&session_id, &tool_id)
}

/// 讀檔放到別的執行緒，不卡住畫面。
async fn read<T: Send + 'static>(
    activity: State<'_, Arc<ClaudeActivity>>,
    f: impl FnOnce(&aiterm_core::claude_log::ClaudeLogs) -> Result<T, &'static str> + Send + 'static,
) -> Result<T, String> {
    let logs = Arc::clone(&activity.logs);
    tauri::async_runtime::spawn_blocking(move || f(&logs))
        .await
        .unwrap_or(Err(IO_ERROR))
        .map_err(str::to_string)
}

/// 問題清單。`log` 有值時讀同一個專案的那段過去對話，否則是這個分頁目前的對話。
#[tauri::command]
pub async fn claude_history_list(
    activity: State<'_, Arc<ClaudeActivity>>,
    session_id: String,
    cwd: Option<PathBuf>,
    log: Option<String>,
    known: Option<String>,
) -> Result<QuestionList, String> {
    read(activity, move |l| match log {
        Some(log) => l.past_list(&session_id, cwd.as_deref(), &log, known.as_deref()),
        None => l.current_list(&session_id, known.as_deref()),
    })
    .await
}

/// 某個問題那一輪的內容。`past` 決定 `log` 是過去的對話還是目前的。
#[tauri::command]
pub async fn claude_history_turn(
    activity: State<'_, Arc<ClaudeActivity>>,
    session_id: String,
    cwd: Option<PathBuf>,
    log: String,
    question: String,
    past: bool,
) -> Result<Turn, String> {
    read(activity, move |l| {
        if past {
            l.past_turn(&session_id, cwd.as_deref(), &log, &question)
        } else {
            l.current_turn(&session_id, &log, &question)
        }
    })
    .await
}

/// 同一個專案資料夾的對話，新的在前。
#[tauri::command]
pub async fn claude_history_sessions(
    activity: State<'_, Arc<ClaudeActivity>>,
    session_id: String,
    cwd: Option<PathBuf>,
) -> Result<Vec<Session>, String> {
    read(activity, move |l| Ok(l.sessions(&session_id, cwd.as_deref()))).await
}
