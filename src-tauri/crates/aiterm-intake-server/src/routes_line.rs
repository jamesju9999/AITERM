//! LINE 頻道（多個官方帳號）的管理端點。憑證本身走 `/v1/secrets/{id}`；這裡只管清單、狀態與測試，
//! 回應一律不含任何憑證內容。
use crate::routes::{api_error, Admin};
use crate::routes_data::{bad, project_list};
use crate::state::AppState;
use aiterm_intake_core::host::{Notifier, Secrets};
use aiterm_intake_core::line_channels::{self, ChannelStatus};
use aiterm_intake_core::{config, line_delivery};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

type St = State<Arc<AppState>>;

fn secret(st: &AppState, id: &str) -> Option<String> {
    st.secrets.get(id).filter(|s| !s.trim().is_empty())
}

/// 每個專案的（名稱, 設定）。
pub async fn project_configs(st: &AppState) -> Vec<(String, config::Config)> {
    let mut out = Vec::new();
    for p in project_list(st).await {
        out.push((p.name, config::load(&st.pools.intake, &p.id).await));
    }
    out
}

/// 所有頻道的狀態（含用量；不含憑證）。
pub async fn channel_statuses(st: &AppState) -> Vec<ChannelStatus> {
    let channels = line_channels::list(&st.pools.intake).await;
    let base = st.line_api_base.lock().clone();
    let mut apis: HashMap<String, Arc<dyn line_delivery::LineApi>> = HashMap::new();
    for c in &channels {
        apis.insert(c.id.clone(), line_delivery::api_for(&base, secret(st, &line_channels::token_id(&c.id)).as_deref()));
    }
    let policy = line_delivery::Policy::from(&config::load_global(&st.pools.intake).await);
    let projects = project_configs(st).await;
    line_channels::channel_statuses(&st.pools.intake, &channels, &|k| secret(st, k).is_some(), &apis, crate::channels::line_listening(st), &projects, &policy, crate::db::now()).await
}

/// 憑證鑰匙名稱是否可經 API 設定：既有的兩個 default 名稱，或 `…:<id>`（id 合法且頻道存在）。
pub async fn is_channel_secret(st: &AppState, id: &str) -> bool {
    use aiterm_intake_core::line_server::{LINE_SECRET_ID, LINE_TOKEN_ID};
    if id == LINE_SECRET_ID || id == LINE_TOKEN_ID {
        return true;
    }
    let rest = [LINE_SECRET_ID, LINE_TOKEN_ID].iter().find_map(|p| id.strip_prefix(&format!("{p}:")));
    match rest {
        Some(ch) if line_channels::valid_id(ch) => line_channels::list(&st.pools.intake).await.iter().any(|c| c.id == ch),
        _ => false,
    }
}

async fn changed(st: &Arc<AppState>, who: &str, action: &str, id: &str) {
    crate::audit::record(&st.pools.server, who, action, id).await;
    crate::channels::reload(st).await;
    st.events.changed();
}

async fn list(State(st): St, Admin(_): Admin) -> Response {
    Json(channel_statuses(&st).await).into_response()
}

#[derive(Deserialize)]
struct AddBody {
    id: String,
    #[serde(default)]
    name: String,
}

async fn add(State(st): St, Admin(me): Admin, Json(b): Json<AddBody>) -> Response {
    if let Err(e) = line_channels::add(&st.pools.intake, &b.id, &b.name).await {
        return bad(&e);
    }
    changed(&st, &me.name, "line.channel.add", &b.id).await;
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct PatchBody {
    name: Option<String>,
    enabled: Option<bool>,
}

async fn patch(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(b): Json<PatchBody>) -> Response {
    if let Some(n) = &b.name {
        if let Err(e) = line_channels::rename(&st.pools.intake, &id, n).await {
            return bad(&e);
        }
    }
    if let Some(on) = b.enabled {
        if let Err(e) = line_channels::set_enabled(&st.pools.intake, &id, on).await {
            return bad(&e);
        }
    }
    changed(&st, &me.name, "line.channel.patch", &id).await;
    StatusCode::NO_CONTENT.into_response()
}

async fn remove(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    let using: Vec<String> = project_configs(&st).await.into_iter().filter(|(_, c)| line_channels::channel_of(c) == id).map(|(n, _)| n).collect();
    match line_channels::remove(&st.pools.intake, &id, &using).await {
        Ok(()) => {
            changed(&st, &me.name, "line.channel.remove", &id).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) if !using.is_empty() && id != line_channels::DEFAULT_CHANNEL => api_error(StatusCode::CONFLICT, &e),
        Err(e) => bad(&e),
    }
}

#[derive(Serialize)]
struct TestResult {
    ok: bool,
    message: String,
}

async fn test(State(st): St, Admin(_): Admin, Path(id): Path<String>) -> Response {
    if !line_channels::list(&st.pools.intake).await.iter().any(|c| c.id == id) {
        return api_error(StatusCode::NOT_FOUND, "not found");
    }
    let Some(token) = secret(&st, &line_channels::token_id(&id)) else {
        return Json(TestResult { ok: false, message: "尚未設定 Channel access token".into() }).into_response();
    };
    let base = st.line_api_base.lock().clone();
    let r = match line_channels::test_credentials(&base, &token).await {
        Ok(()) => TestResult { ok: true, message: "token 有效".into() },
        Err(m) => TestResult { ok: false, message: m },
    };
    Json(r).into_response()
}

/// 測試圖片回覆：從公開網址抓一張臨時小圖，確認 LINE 抓得到。不發訊息。
async fn image_test(State(st): St, Admin(_): Admin, Path(id): Path<String>) -> Response {
    if !line_channels::list(&st.pools.intake).await.iter().any(|c| c.id == id) {
        return api_error(StatusCode::NOT_FOUND, "not found");
    }
    let api = line_delivery::api_for(&st.line_api_base.lock().clone(), secret(&st, &line_channels::token_id(&id)).as_deref());
    let r = match aiterm_intake_core::line_public::test_channel(&st.pools.intake, &st.data_dir.join("attachments"), api.as_ref(), &id).await {
        Ok(()) => TestResult { ok: true, message: "圖片可以從外面讀取".into() },
        Err(m) => TestResult { ok: false, message: m },
    };
    Json(r).into_response()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/v1/line/channels", get(list).post(add)).route("/v1/line/channels/{id}", axum::routing::patch(patch).delete(remove)).route("/v1/line/channels/{id}/test", post(test)).route("/v1/line/channels/{id}/image-test", post(image_test))
}
