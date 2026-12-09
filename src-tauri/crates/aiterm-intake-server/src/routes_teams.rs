//! Teams 機器人的管理端點。狀態、未知寄件者清單與安裝包成員可讀；憑證、測試與清單刪除只限管理員。
//! 回應一律不含 client secret。入站 webhook（`/teams/messages`）不在這裡，掛在 LINE 的同一個監聽（見 `channels`）。
use crate::routes::Admin;
use crate::routes_data::{bad, internal};
use crate::state::AppState;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::teams_server::{self, Credentials};
use aiterm_intake_core::{config, teams_api, teams_manifest, teams_store};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::Arc;

type St = State<Arc<AppState>>;

fn api(st: &AppState, g: &config::GlobalConfig) -> Arc<dyn teams_api::TeamsApi> {
    teams_server::api_for(g, teams_api::teams_secret(st.secrets.as_ref()).as_deref(), &st.teams_login_base.lock().clone())
}

async fn status(State(st): St) -> Response {
    let g = config::load_global(&st.pools.intake).await;
    let has_secret = teams_api::teams_secret(st.secrets.as_ref()).is_some();
    Json(teams_server::status(&g, has_secret, crate::channels::teams_listening(&st), st.teams_stats.snapshot())).into_response()
}

async fn set_credentials(State(st): St, Admin(me): Admin, Json(c): Json<Credentials>) -> Response {
    if let Err(e) = teams_server::set_credentials(&st.pools.intake, st.secrets.as_ref(), &c).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "teams.credentials.set", "").await;
    crate::channels::reload(&st).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

async fn clear_credentials(State(st): St, Admin(me): Admin) -> Response {
    if let Err(e) = teams_server::clear_credentials(&st.pools.intake, st.secrets.as_ref()).await {
        return internal(e);
    }
    crate::audit::record(&st.pools.server, &me.name, "teams.credentials.clear", "").await;
    crate::channels::reload(&st).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

async fn test(State(st): St, Admin(_): Admin) -> Response {
    let g = config::load_global(&st.pools.intake).await;
    Json(teams_server::test_credentials(api(&st, &g).as_ref()).await).into_response()
}

async fn unknown(State(st): St) -> Response {
    match teams_store::list_unknown(&st.pools.intake).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn forget_unknown(State(st): St, Admin(_): Admin, Path(address): Path<String>) -> Response {
    match teams_store::forget_unknown(&st.pools.intake, "default", &address.trim().to_lowercase()).await {
        Ok(r) => {
            st.events.changed();
            Json(r).into_response()
        }
        Err(e) => internal(e),
    }
}

#[derive(Deserialize, Default)]
struct ManifestQuery {
    #[serde(default)]
    name_short: String,
    #[serde(default)]
    name_full: String,
    #[serde(default)]
    description: String,
}

/// 安裝包（zip）。內容只有 App ID 與名稱，沒有任何祕密。
async fn manifest(State(st): St, Query(q): Query<ManifestQuery>) -> Response {
    let g = config::load_global(&st.pools.intake).await;
    match teams_manifest::build_package(&g.teams_app_id, &q.name_short, &q.name_full, &q.description, None) {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/zip"), (header::CONTENT_DISPOSITION, "attachment; filename=\"aiterm-teams-app.zip\"")], bytes).into_response(),
        Err(e) => bad(&e),
    }
}

#[derive(Deserialize)]
struct ManifestBody {
    #[serde(default)]
    name_short: String,
    #[serde(default)]
    name_full: String,
    #[serde(default)]
    description: String,
    /// 自訂圖示（PNG 位元組的 base64）。
    #[serde(default)]
    icon_base64: Option<String>,
}

/// 帶自訂圖示的安裝包（圖示走 body，不放網址）。
async fn manifest_with_icon(State(st): St, Json(b): Json<ManifestBody>) -> Response {
    use base64::Engine;
    let icon = match b.icon_base64.as_deref().filter(|s| !s.is_empty()).map(|s| base64::engine::general_purpose::STANDARD.decode(s)) {
        Some(Ok(v)) => Some(v),
        Some(Err(_)) => return bad("圖示資料不是合法的 base64"),
        None => None,
    };
    let g = config::load_global(&st.pools.intake).await;
    match teams_manifest::build_package(&g.teams_app_id, &b.name_short, &b.name_full, &b.description, icon.as_deref()) {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/zip"), (header::CONTENT_DISPOSITION, "attachment; filename=\"aiterm-teams-app.zip\"")], bytes).into_response(),
        Err(e) => bad(&e),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/teams/status", get(status))
        .route("/v1/teams/credentials", axum::routing::put(set_credentials).delete(clear_credentials))
        .route("/v1/teams/test", post(test))
        .route("/v1/teams/unknown", get(unknown))
        .route("/v1/teams/unknown/{address}", delete(forget_unknown))
        .route("/v1/teams/manifest", get(manifest).post(manifest_with_icon).layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024)))
}
