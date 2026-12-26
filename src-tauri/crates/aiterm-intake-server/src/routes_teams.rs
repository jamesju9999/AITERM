//! Teams 機器人的管理端點。狀態、未知寄件者清單與安裝包成員可讀；憑證、測試與清單刪除只限管理員。
//! 回應一律不含 client secret。入站 webhook（`/teams/messages`）不在這裡，掛在 LINE 的同一個監聽（見 `channels`）。
use crate::routes::Admin;
use crate::routes_data::{bad, internal};
use crate::state::AppState;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::teams_bots::{self, TeamsBot, DEFAULT_BOT};
use aiterm_intake_core::teams_server::{self, BotStatus, Credentials};
use aiterm_intake_core::{config, teams_api, teams_manifest, teams_store};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::Arc;

type St = State<Arc<AppState>>;

fn api(st: &AppState, bot: &TeamsBot) -> Arc<dyn teams_api::TeamsApi> {
    teams_server::api_for_bot(bot, teams_bots::secret_of(st.secrets.as_ref(), &bot.id).as_deref(), &st.teams_login_base.lock().clone())
}

fn no_such_bot() -> Response {
    crate::routes::api_error(StatusCode::NOT_FOUND, "找不到這個 Teams Bot")
}

/// 寫入後的共同收尾：稽核（帶 Bot id）、重載監聽、通知畫面。
async fn changed(st: &Arc<AppState>, who: &str, action: &str, bot: &str) {
    crate::audit::record(&st.pools.server, who, action, bot).await;
    crate::channels::reload(st).await;
    st.events.changed();
}

async fn ambiguous_dropped(st: &AppState) -> i64 {
    teams_server::ambiguous_dropped(&st.pools.intake).await
}

async fn bot_status(st: &AppState, g: &config::GlobalConfig, b: &TeamsBot, configs: &[(String, config::Config)]) -> BotStatus {
    let cfgs: Vec<&config::Config> = configs.iter().map(|(_, c)| c).collect();
    let listening = teams_server::receives(b, &cfgs, crate::channels::teams_listening(st), aiterm_intake_core::integration::wants_teams(&st.pools.intake).await);
    teams_server::bot_status(b, g, teams_bots::secret_of(st.secrets.as_ref(), &b.id).is_some(), listening, st.teams_stats.snapshot())
}

/// 舊的 `/v1/teams/status`：等同 default Bot，另帶 `ambiguous_dropped`。
async fn status(State(st): St) -> Response {
    let g = config::load_global(&st.pools.intake).await;
    let has_secret = teams_bots::secret_of(st.secrets.as_ref(), DEFAULT_BOT).is_some();
    let mut s = teams_server::status(&g, has_secret, crate::channels::teams_listening(&st), st.teams_stats.snapshot());
    s.ambiguous_dropped = ambiguous_dropped(&st).await;
    Json(s).into_response()
}

/// 核准卡片設定要的清單：這個專案的 Bot 見過的頻道與人、最近一次送卡的問題。
async fn directory(State(st): St, Path(pid): Path<String>) -> Response {
    match aiterm_intake_core::approvals::directory_view(&st.pools.intake, &pid, Some(&crate::approvals::Apis(st.clone()))).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// 「從 Teams 團隊加入」白名單用的成員清單。限管理員：寫白名單本來就限管理員。
async fn members(State(st): St, Admin(_): Admin, Path(pid): Path<String>) -> Response {
    let cands = crate::channels::candidates(&st).await;
    match aiterm_intake_core::teams_members::view(&st.pools.intake, &pid, &cands, &crate::approvals::Apis(st.clone())).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn bots(State(st): St) -> Response {
    let g = config::load_global(&st.pools.intake).await;
    let configs = crate::routes_line::project_configs(&st).await;
    let mut out = Vec::new();
    for b in teams_bots::list(&st.pools.intake).await {
        out.push(bot_status(&st, &g, &b, &configs).await);
    }
    Json(out).into_response()
}

#[derive(Deserialize)]
struct AddBody {
    id: String,
    #[serde(default)]
    name: String,
}

async fn add_bot(State(st): St, Admin(me): Admin, Json(b): Json<AddBody>) -> Response {
    if let Err(e) = teams_bots::add(&st.pools.intake, &b.id, &b.name).await {
        return bad(&e);
    }
    changed(&st, &me.name, "teams.bot.add", &b.id).await;
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct PatchBody {
    name: Option<String>,
    enabled: Option<bool>,
}

async fn patch_bot(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(b): Json<PatchBody>) -> Response {
    if teams_bots::get(&st.pools.intake, &id).await.is_none() {
        return no_such_bot();
    }
    if let Some(n) = &b.name {
        if let Err(e) = teams_bots::rename(&st.pools.intake, &id, n).await {
            return bad(&e);
        }
        changed(&st, &me.name, "teams.bot.rename", &id).await;
    }
    if let Some(on) = b.enabled {
        if let Err(e) = teams_bots::set_enabled(&st.pools.intake, &id, on).await {
            return bad(&e);
        }
        changed(&st, &me.name, if on { "teams.bot.enable" } else { "teams.bot.disable" }, &id).await;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn remove_bot(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    let using: Vec<String> = crate::routes_line::project_configs(&st).await.into_iter().filter(|(_, c)| (c.teams_enabled || c.teams_approval != aiterm_intake_core::config::TeamsApproval::Off) && teams_bots::bot_of(c) == id).map(|(n, _)| n).collect();
    if let Err(e) = teams_bots::remove(&st.pools.intake, &id, &using).await {
        return bad(&e);
    }
    // 連它的 client secret 一起刪：同名 Bot 之後再建，不會撿到舊 secret。
    let _ = aiterm_intake_core::host::Secrets::delete(st.secrets.as_ref(), &teams_bots::secret_id(&id));
    changed(&st, &me.name, "teams.bot.remove", &id).await;
    StatusCode::NO_CONTENT.into_response()
}

async fn set_bot_credentials(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(c): Json<Credentials>) -> Response {
    if let Err(e) = teams_bots::set_credentials(&st.pools.intake, st.secrets.as_ref(), &id, &c).await {
        return bad(&e);
    }
    changed(&st, &me.name, "teams.credentials.set", &id).await;
    StatusCode::NO_CONTENT.into_response()
}

async fn clear_bot_credentials(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    if let Err(e) = teams_bots::clear_credentials(&st.pools.intake, st.secrets.as_ref(), &id).await {
        return bad(&e);
    }
    changed(&st, &me.name, "teams.credentials.clear", &id).await;
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct PackageBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
}

/// 記住步驟 3 的安裝包名稱與說明（非機密，成員的清單看得到；只有管理員能改）。
async fn set_bot_package(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(b): Json<PackageBody>) -> Response {
    if teams_bots::get(&st.pools.intake, &id).await.is_none() {
        return no_such_bot();
    }
    if let Err(e) = teams_bots::set_package(&st.pools.intake, &id, &b.name, &b.description).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "teams.bot.package", &id).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

async fn test_bot(State(st): St, Admin(_): Admin, Path(id): Path<String>) -> Response {
    let Some(bot) = teams_bots::get(&st.pools.intake, &id).await else { return no_such_bot() };
    Json(teams_server::test_credentials(api(&st, &bot).as_ref()).await).into_response()
}

// 舊端點（沒有 Bot 路徑）：等同 default。
async fn set_credentials(st: St, me: Admin, c: Json<Credentials>) -> Response {
    set_bot_credentials(st, me, Path(DEFAULT_BOT.into()), c).await
}

async fn clear_credentials(st: St, me: Admin) -> Response {
    clear_bot_credentials(st, me, Path(DEFAULT_BOT.into())).await
}

async fn test(st: St, me: Admin) -> Response {
    test_bot(st, me, Path(DEFAULT_BOT.into())).await
}

async fn unknown(State(st): St) -> Response {
    match teams_store::list_unknown(&st.pools.intake).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize, Default)]
struct ForgetQuery {
    /// 沒帶＝default。
    #[serde(default)]
    bot: String,
}

async fn forget_unknown(State(st): St, Admin(_): Admin, Path(address): Path<String>, Query(q): Query<ForgetQuery>) -> Response {
    let bot = if q.bot.trim().is_empty() { DEFAULT_BOT } else { q.bot.trim() };
    match teams_store::forget_unknown(&st.pools.intake, bot, &address.trim().to_lowercase()).await {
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
async fn bot_manifest(State(st): St, Path(id): Path<String>, Query(q): Query<ManifestQuery>) -> Response {
    let Some(bot) = teams_bots::get(&st.pools.intake, &id).await else { return no_such_bot() };
    match teams_manifest::build_package(&bot.app_id, &q.name_short, &q.name_full, &q.description, None) {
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
async fn bot_manifest_with_icon(State(st): St, Path(id): Path<String>, Json(b): Json<ManifestBody>) -> Response {
    use base64::Engine;
    let icon = match b.icon_base64.as_deref().filter(|s| !s.is_empty()).map(|s| base64::engine::general_purpose::STANDARD.decode(s)) {
        Some(Ok(v)) => Some(v),
        Some(Err(_)) => return bad("圖示資料不是合法的 base64"),
        None => None,
    };
    let Some(bot) = teams_bots::get(&st.pools.intake, &id).await else { return no_such_bot() };
    match teams_manifest::build_package(&bot.app_id, &b.name_short, &b.name_full, &b.description, icon.as_deref()) {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/zip"), (header::CONTENT_DISPOSITION, "attachment; filename=\"aiterm-teams-app.zip\"")], bytes).into_response(),
        Err(e) => bad(&e),
    }
}

async fn manifest(st: St, q: Query<ManifestQuery>) -> Response {
    bot_manifest(st, Path(DEFAULT_BOT.into()), q).await
}

async fn manifest_with_icon(st: St, b: Json<ManifestBody>) -> Response {
    bot_manifest_with_icon(st, Path(DEFAULT_BOT.into()), b).await
}

pub fn routes() -> Router<Arc<AppState>> {
    let body_limit = || axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024);
    Router::new()
        .route("/v1/teams/status", get(status))
        .route("/v1/projects/{pid}/teams-directory", get(directory))
        .route("/v1/projects/{pid}/teams-members", get(members))
        .route("/v1/teams/credentials", axum::routing::put(set_credentials).delete(clear_credentials))
        .route("/v1/teams/test", post(test))
        .route("/v1/teams/unknown", get(unknown))
        .route("/v1/teams/unknown/{address}", delete(forget_unknown))
        .route("/v1/teams/manifest", get(manifest).post(manifest_with_icon).layer(body_limit()))
        .route("/v1/teams/bots", get(bots).post(add_bot))
        .route("/v1/teams/bots/{id}", axum::routing::patch(patch_bot).delete(remove_bot))
        .route("/v1/teams/bots/{id}/credentials", axum::routing::put(set_bot_credentials).delete(clear_bot_credentials))
        .route("/v1/teams/bots/{id}/package", axum::routing::put(set_bot_package))
        .route("/v1/teams/bots/{id}/test", post(test_bot))
        .route("/v1/teams/bots/{id}/manifest", get(bot_manifest).post(bot_manifest_with_icon).layer(body_limit()))
}
