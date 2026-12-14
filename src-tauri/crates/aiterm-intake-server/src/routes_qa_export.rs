//! 服務台問答（信箱／Telegram／網頁表單）→ 知識庫資料夾的匯出（`/v1/qa-export/*`）。邏輯在 `aiterm_intake_core::qa_export`，這裡是 API。
//! 成員可讀狀態；設定、立即匯出、加入參考資料夾只限管理員。只匯出被勾選的來源、已回覆結案的題目。
use crate::routes::Admin;
use crate::routes_data::not_found;
use crate::state::AppState;
use aiterm_intake_core::qa_export::{self as le, AttachRequest, ExportConfig, ExportError, Host};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use std::sync::Arc;

type St = State<Arc<AppState>>;

/// 每個 server（以資料目錄區分）一把「正在匯出」的鎖：同一個 server 同時只跑一次匯出，
/// 同一行程裡的多個測試 server 則互不影響。
fn runtime(st: &Arc<AppState>) -> Arc<le::Runtime> {
    static RTS: std::sync::Mutex<Vec<(std::path::PathBuf, Arc<le::Runtime>)>> = std::sync::Mutex::new(Vec::new());
    let mut all = RTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, rt)) = all.iter().find(|(p, _)| *p == st.data_dir) {
        return rt.clone();
    }
    let rt = Arc::new(le::Runtime::default());
    all.push((st.data_dir.clone(), rt.clone()));
    rt
}

pub fn host(st: &Arc<AppState>) -> Host {
    Host { pool: st.pools.intake.clone(), root: st.data_dir.join(le::ROOT_DIR_NAME), rt: runtime(st), notifier: st.events.clone() }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn fail(e: ExportError) -> Response {
    let status = match &e {
        ExportError::BadRequest(_) => StatusCode::BAD_REQUEST,
        ExportError::Busy => StatusCode::CONFLICT,
        ExportError::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    crate::routes::api_error(status, &e.to_string())
}

async fn status(State(st): St) -> Response {
    Json(le::status(&host(&st)).await).into_response()
}

async fn set_config(State(st): St, Admin(me): Admin, Json(c): Json<ExportConfig>) -> Response {
    match le::save_config(&host(&st), c).await {
        Ok(c) => {
            crate::audit::record(&st.pools.server, &me.name, "qa_export.config", &c.sources.len().to_string()).await;
            Json(c).into_response()
        }
        Err(e) => fail(e),
    }
}

async fn run(State(st): St, Admin(me): Admin) -> Response {
    crate::audit::record(&st.pools.server, &me.name, "qa_export.run", "").await;
    match le::run(&host(&st), now()).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => fail(e),
    }
}

async fn attach(State(st): St, Admin(me): Admin, Json(req): Json<AttachRequest>) -> Response {
    if !crate::routes_data::project_list(&st).await.iter().any(|p| p.id == req.project_id) {
        return not_found();
    }
    match le::attach_to_project(&host(&st), &req).await {
        Ok(r) => {
            crate::audit::record(&st.pools.server, &me.name, "qa_export.attach", &req.project_id).await;
            Json(r).into_response()
        }
        Err(e) => fail(e),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/qa-export/status", get(status))
        .route("/v1/qa-export/config", put(set_config))
        .route("/v1/qa-export/run", post(run))
        .route("/v1/qa-export/attach", post(attach))
}

/// 排程掃描一次（測試可指定時間）。
pub async fn tick_at(st: &Arc<AppState>, now: i64) -> bool {
    le::tick(&host(st), now).await
}
