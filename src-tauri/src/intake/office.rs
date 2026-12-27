//! 桌面版的 Office 檔文字副本：位置、備用引擎，以及各入口共用的呼叫。規則都在核心 `office_copies`。
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aiterm_intake_core::config::RefDir;
use aiterm_intake_core::office_copies::{self as oc, Area, Fallback, Source};
use tauri::AppHandle;

use super::store::AttachmentRow;
use crate::python_env::{self, profiles::Profile};

/// 派送時其他分頁與 LINE 都在等，不能像 server 那樣等一分鐘；沒轉完的在背景繼續，下一題就有。
const WAIT: Duration = Duration::from_secs(15);

static FALLBACK: OnceLock<Arc<dyn Fallback>> = OnceLock::new();

/// 副本的位置，與附件資料夾同一層。測試用暫存目錄，不碰使用者的資料。
pub fn root() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("aiterm-office-test-{}", std::process::id()));
    }
    super::attach::root().with_file_name("intake-office")
}

struct MarkItDown(AppHandle);

impl Fallback for MarkItDown {
    fn convert(&self, path: &Path) -> Option<Result<String, String>> {
        // 沒裝好就不用：不可為了一題觸發一兩分鐘的安裝。
        if !python_env::ready(&self.0, Profile::DocCore) {
            return None;
        }
        let job = crate::document_convert::markitdown_only(self.0.clone(), path);
        Some(tauri::async_runtime::block_on(async { tokio::time::timeout(Duration::from_secs(30), job).await.unwrap_or_else(|_| Err("轉換逾時".into())) }))
    }
}

/// 啟動時呼叫一次：接上備用引擎，並清掉很久沒用到的副本。
pub fn install(app: &AppHandle) {
    let _ = FALLBACK.set(Arc::new(MarkItDown(app.clone())));
    tauri::async_runtime::spawn_blocking(|| oc::sweep(&root(), std::time::SystemTime::now()));
}

/// 接在參考資料夾提示後面的說明；沒有 Office 檔就是空字串。
pub async fn note(refs: &[RefDir], base: Option<&Path>, files: &[AttachmentRow]) -> String {
    oc::prepare(&root(), oc::sources(refs, base, files), FALLBACK.get().cloned(), WAIT).await.note
}

/// 儲存設定後先在背景轉一次，第一題就不用等。
pub fn warm(refs: Vec<RefDir>, base: Option<PathBuf>) {
    tauri::async_runtime::spawn(async move {
        note(&refs, base.as_deref(), &[]).await;
    });
}

/// 題目刪除時一併刪掉附件的副本。要在刪附件資料夾**之前**呼叫。
pub async fn forget_item(attach_root: PathBuf, id: String) {
    let _ = tauri::async_runtime::spawn_blocking(move || oc::forget(&Source { folder: attach_root.join(id), area: Area::Item }, &root())).await;
}
