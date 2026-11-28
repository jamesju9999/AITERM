//! 成員管理（管理員）：列出、發邀請碼、撤銷。原本只有命令列的 `pair` 與 `members` 做得到。
use crate::members::{self, Role};
use crate::routes::Admin;
use crate::routes_data::{bad, internal, not_found};
use crate::state::AppState;
use aiterm_intake_core::host::Notifier;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

type St = State<Arc<AppState>>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/v1/members", get(list)).route("/v1/members/invite", post(invite)).route("/v1/members/{id}", delete(revoke))
}

async fn list(State(st): St, Admin(_): Admin) -> Response {
    Json(members::list(&st.pools.server).await).into_response()
}

#[derive(Deserialize)]
struct InviteBody {
    name: String,
    role: String,
}

async fn invite(State(st): St, Admin(me): Admin, Json(b): Json<InviteBody>) -> Response {
    let name = b.name.trim();
    if name.is_empty() {
        return bad("名稱不能是空的");
    }
    let Some(role) = Role::parse(&b.role) else { return bad("角色必須是 member 或 admin") };
    match members::create_invite(&st.pools.server, name, role, crate::db::now()).await {
        Ok(inv) => {
            crate::audit::record(&st.pools.server, &me.name, "member.invite", name).await;
            Json(json!({ "code": inv.code, "expires_at": inv.expires_at })).into_response()
        }
        Err(e) => internal(e),
    }
}

async fn revoke(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    if id == me.id {
        return bad("不能撤銷自己：請另一位管理員來做，避免把所有管理員都鎖在外面");
    }
    // 只依 id 撤銷（命令列的 revoke 也吃名稱，名稱重複會一次撤銷多人，這裡不要）。
    match sqlx::query("UPDATE members SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL").bind(crate::db::now()).bind(&id).execute(&st.pools.server).await {
        Ok(r) if r.rows_affected() == 1 => {
            crate::audit::record(&st.pools.server, &me.name, "member.revoke", &id).await;
            st.events.changed();
            axum::http::StatusCode::NO_CONTENT.into_response()
        }
        Ok(_) => not_found(),
        Err(e) => internal(e),
    }
}
