//! LINE 群組 → 知識庫資料夾的匯出：桌面本機模式的外殼。邏輯全在 `aiterm_intake_core::line_export`
//! （與 aiterm-intake-server 同一份核心）。這裡只提供宿主：intake 資料庫、輸出根目錄
//! `<App data>/AITERM/line-kb`。排程由 `teams_sync::install` 的掃描迴圈順便帶動（同為 20 秒一次，到點才真的跑）。
//! 連到 server 時本機不跑，畫面上的操作改走 server（見 `commands.rs` 的 `intake_line_export_*`）。
use super::IntakeDb;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::line_export::{self as le, AttachRequest, AttachResult, Host, Runtime as ExportRuntime};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub fn default_root() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("AITERM").join(le::ROOT_DIR_NAME)
}

fn runtime() -> Arc<ExportRuntime> {
    static RT: OnceLock<Arc<ExportRuntime>> = OnceLock::new();
    RT.get_or_init(|| Arc::new(ExportRuntime::default())).clone()
}

struct Emit<R: Runtime>(AppHandle<R>);

impl<R: Runtime> Notifier for Emit<R> {
    fn changed(&self) {
        let _ = self.0.emit(super::CHANGED_EVENT, ());
    }
}

pub fn host<R: Runtime>(app: &AppHandle<R>) -> Result<Host, String> {
    let db = app.try_state::<IntakeDb>().ok_or("intake 未就緒")?;
    Ok(Host { pool: db.pool.clone(), root: default_root(), rt: runtime(), notifier: Arc::new(Emit(app.clone())) })
}

pub fn err(e: le::ExportError) -> String {
    e.to_string()
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 排程掃描一次。連到 server 時不跑。
pub async fn tick_at<R: Runtime>(app: &AppHandle<R>, now: i64) -> bool {
    if super::remote::is_remote(app) {
        return false;
    }
    match host(app) {
        Ok(h) => le::tick(&h, now).await,
        Err(_) => false,
    }
}

/// 把輸出資料夾加進本機專案的參考資料夾。專案要是目前開啟中的看板專案。
pub async fn attach<R: Runtime>(app: &AppHandle<R>, req: &AttachRequest) -> Result<AttachResult, String> {
    if !super::open_projects(app).iter().any(|(id, _)| *id == req.project_id) {
        return Err("找不到這個專案".into());
    }
    le::attach_to_project(&host(app)?, req).await.map_err(err)
}
