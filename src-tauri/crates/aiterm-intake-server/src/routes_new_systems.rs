//! 全新系統的端點：設定（管理員）與從審核台建立（管理員與指定的審核人）。
use crate::members::{Me, Role};
use crate::new_system::{self, Refusal};
use crate::order_drop;
use crate::routes::Admin;
use crate::routes_data::{bad, conflict, internal};
use crate::routes_orders::{forbidden, known, people, NewBody, Person, BODY_LIMIT};
use crate::state::AppState;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::new_projects::{self as np, Settings};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;

type St = State<Arc<AppState>>;

#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    settings: Settings,
    members: Vec<Person>,
    /// 新專案投件資料夾，或還沒準備好的新系統的問題；`None`＝正常。
    problem: Option<String>,
}

async fn view(st: &AppState) -> Response {
    Json(View { settings: np::settings(&st.pools.intake).await, members: people(st).await, problem: order_drop::problem(st, np::INBOX) }).into_response()
}

async fn get_settings(State(st): St, Admin(_): Admin) -> Response {
    view(&st).await
}

async fn put_settings(State(st): St, Admin(me): Admin, Json(mut b): Json<Settings>) -> Response {
    b.repo_root = b.repo_root.trim().into();
    b.drop_dir = b.drop_dir.trim().into();
    if b.repo_root.is_empty() && !b.drop_dir.is_empty() {
        return bad("要先填新程式庫的位置，才能使用投件資料夾");
    }
    if let Err(e) = known(&st, &b.reviewers).await {
        return bad(e);
    }
    // 路徑沒改就不檢查：磁碟離線時，仍要能改審核人。
    let old = np::settings(&st.pools.intake).await;
    if b.repo_root != old.repo_root && !b.repo_root.is_empty() {
        if let Err(e) = new_system::check_root(&st, &b.repo_root).await {
            return bad(&e);
        }
    }
    if let Err(e) = new_system::check_pair(&b.repo_root, &b.drop_dir) {
        return bad(&e);
    }
    if b.drop_dir != old.drop_dir && !b.drop_dir.is_empty() {
        if let Err(e) = order_drop::check_dir(&st, np::INBOX, &b.drop_dir).await {
            return bad(&e);
        }
    }
    if let Err(e) = np::save_settings(&st.pools.intake, &b).await {
        return internal(e);
    }
    crate::audit::record(&st.pools.server, &me.name, "new_systems.settings", "").await;
    st.events.changed();
    view(&st).await
}

async fn create(State(st): St, Extension(me): Extension<Me>, Json(b): Json<NewBody>) -> Response {
    let s = np::settings(&st.pools.intake).await;
    if !s.can_create(&me.id, me.role == Role::Admin) {
        return if s.on() { forbidden("只有管理員與指定的審核人可以建立新系統") } else { conflict("還沒設定新程式庫要放在哪個資料夾") };
    }
    let (title, requirement) = match b.texts() {
        Ok(x) => x,
        Err(e) => return bad(&e),
    };
    // 名稱會變成專案與資料夾的名稱，和投件同樣的整理方式。
    let name = order_drop::title_of(&title, true);
    let id = uuid::Uuid::new_v4().to_string();
    let refuse = |r: Refusal| match r {
        Refusal::Refuse(e) => bad(&e),
        Refusal::Later(e) => conflict(&e),
    };
    // 先檢查一次，不必等附檔都讀完才知道不行。
    if let Err(r) = new_system::check(&st, &s, &name).await {
        return refuse(r);
    }
    if let Err(e) = b.store_files(&st, &id).await {
        return bad(&e);
    }
    match new_system::create(&st, &id, &name, &requirement, (&me.name, &me.id), None).await {
        Ok(o) => {
            crate::audit::record(&st.pools.server, &me.name, "order.create", &o.id).await;
            st.events.changed();
            (StatusCode::CREATED, Json(json!({"project_id": o.project_id, "order_id": o.id}))).into_response()
        }
        Err(r) => {
            order_drop::discard(&st, &id).await;
            refuse(r)
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/board/new-projects/settings", get(get_settings).put(put_settings))
        .route("/v1/board/new-projects", post(create).layer(axum::extract::DefaultBodyLimit::max(BODY_LIMIT)))
}
