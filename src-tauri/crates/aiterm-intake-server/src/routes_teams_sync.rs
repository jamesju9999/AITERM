//! Teams 頻道 → 共用知識庫的同步（`/v1/teams-sync/*`）。邏輯在 `aiterm_intake_core::teams_sync`，這裡是 API 與排程迴圈。
//! 成員可讀狀態、來源與登入狀態；設定、登入、來源增刪改、立即同步、加入參考資料夾只限管理員。
//! 回應一律不含 refresh token、access token、device_code。與 Teams 機器人（`/v1/teams/*`）完全分開。
use crate::routes::Admin;
use crate::routes_data::{bad, not_found};
use crate::state::AppState;
use aiterm_intake_core::teams_sync::{self as ts, AttachRequest, Host, Source, SyncConfig, SyncError};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use std::sync::Arc;

type St = State<Arc<AppState>>;

pub fn host(st: &Arc<AppState>) -> Host {
    Host {
        pool: st.pools.intake.clone(),
        secrets: st.secrets.clone(),
        root: st.data_dir.join(ts::ROOT_DIR_NAME),
        rt: st.teams_sync.clone(),
        notifier: st.events.clone(),
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn fail(e: SyncError) -> Response {
    let status = match &e {
        SyncError::BadRequest(_) => StatusCode::BAD_REQUEST,
        SyncError::NotFound => return not_found(),
        SyncError::Busy | SyncError::NeedsLogin(_) => StatusCode::CONFLICT,
        SyncError::Failed(_) => StatusCode::BAD_GATEWAY,
    };
    crate::routes::api_error(status, &e.to_string())
}

async fn status(State(st): St) -> Response {
    Json(ts::status(&host(&st), now()).await).into_response()
}

async fn set_config(State(st): St, Admin(me): Admin, Json(c): Json<SyncConfig>) -> Response {
    match ts::save_config(&host(&st), c).await {
        Ok(c) => {
            crate::audit::record(&st.pools.server, &me.name, "teams_sync.config", "").await;
            Json(c).into_response()
        }
        Err(e) => fail(e),
    }
}

async fn login_start(State(st): St, Admin(me): Admin) -> Response {
    crate::audit::record(&st.pools.server, &me.name, "teams_sync.login", "").await;
    match ts::start_login(&host(&st)).await {
        Ok(v) => Json(v).into_response(),
        Err(SyncError::Failed(m)) => bad(&m),
        Err(e) => fail(e),
    }
}

async fn login_status(State(st): St) -> Response {
    Json(ts::login_status(&host(&st), now()).await).into_response()
}

async fn logout(State(st): St, Admin(me): Admin) -> Response {
    match ts::logout(&host(&st)).await {
        Ok(()) => {
            crate::audit::record(&st.pools.server, &me.name, "teams_sync.logout", "").await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => fail(e),
    }
}

async fn channels(State(st): St, Admin(_): Admin) -> Response {
    match ts::list_channels(&host(&st)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => fail(e),
    }
}

async fn sources(State(st): St) -> Response {
    Json(ts::status(&host(&st), now()).await.sources).into_response()
}

async fn put_source(State(st): St, Admin(me): Admin, Json(s): Json<Source>) -> Response {
    match ts::upsert_source(&host(&st), s).await {
        Ok(s) => {
            crate::audit::record(&st.pools.server, &me.name, "teams_sync.source.put", &s.id).await;
            Json(s).into_response()
        }
        Err(e) => fail(e),
    }
}

async fn delete_source(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    match ts::delete_source(&host(&st), &id).await {
        Ok(()) => {
            crate::audit::record(&st.pools.server, &me.name, "teams_sync.source.delete", &id).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => fail(e),
    }
}

/// 立即同步：拿到執行權就回 202，背景跑完（結果看 `GET status`）。
async fn run(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    match ts::spawn_run(&host(&st), &id).await {
        Ok(()) => {
            crate::audit::record(&st.pools.server, &me.name, "teams_sync.run", &id).await;
            (StatusCode::ACCEPTED, Json(serde_json::json!({ "started": true }))).into_response()
        }
        Err(e) => fail(e),
    }
}

/// 把來源的輸出資料夾加進專案的參考資料夾（server 執行題目時的 Claude Code 會讀到）。
async fn attach(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(req): Json<AttachRequest>) -> Response {
    if !crate::routes_data::project_list(&st).await.iter().any(|p| p.id == req.project_id) {
        return not_found();
    }
    match ts::attach_to_project(&host(&st), &id, &req).await {
        Ok(r) => {
            crate::audit::record(&st.pools.server, &me.name, "teams_sync.attach", &req.project_id).await;
            Json(r).into_response()
        }
        Err(e) => fail(e),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/teams-sync/status", get(status))
        .route("/v1/teams-sync/config", put(set_config))
        .route("/v1/teams-sync/login/start", post(login_start))
        .route("/v1/teams-sync/login/status", get(login_status))
        .route("/v1/teams-sync/login", axum::routing::delete(logout))
        .route("/v1/teams-sync/channels", get(channels))
        .route("/v1/teams-sync/sources", get(sources).put(put_source))
        .route("/v1/teams-sync/sources/{id}", axum::routing::delete(delete_source))
        .route("/v1/teams-sync/sources/{id}/run", post(run))
        .route("/v1/teams-sync/sources/{id}/attach", post(attach))
}

/// 排程掃描一次（測試可指定時間）。
pub async fn tick_at(st: &Arc<AppState>, now: i64) -> usize {
    ts::tick(&host(st), now).await
}

/// 與看板定時器同一個節奏掃描；每輪另開工作，長的同步不會擋住下一輪（同資料夾不重入由核心保證）。
pub fn start(st: &Arc<AppState>) {
    let st2 = st.clone();
    let h = tokio::spawn(async move {
        loop {
            tokio::time::sleep(crate::scheduler::TICK_EVERY).await;
            let st3 = st2.clone();
            tokio::spawn(async move {
                tick_at(&st3, now()).await;
                // LINE 群組匯出共用這個節奏（到點才真的跑，見 `line_export::tick`）。
                crate::routes_line_export::tick_at(&st3, now()).await;
                crate::routes_qa_export::tick_at(&st3, now()).await;
            });
        }
    });
    *st.teams_sync_task.lock() = Some(h);
}

pub fn stop(st: &AppState) {
    if let Some(h) = st.teams_sync_task.lock().take() {
        h.abort();
    }
}
