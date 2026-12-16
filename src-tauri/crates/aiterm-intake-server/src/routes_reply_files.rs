//! 回覆附件：草稿上加、刪、預覽；成員用自己電腦處理題目時，把 AI 提議的檔案傳上來。
use crate::members::Me;
use crate::routes_data::{bad, conflict, internal, not_found};
use crate::state::AppState;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::{attach, reply_files, store};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Extension, Json, Router};
use base64::Engine;
use serde::Deserialize;
use std::sync::Arc;

type St = State<Arc<AppState>>;

/// 單檔 20 MB 的 base64 約 27 MB，再留一點給 JSON。
const BODY_LIMIT: usize = attach::MAX_BYTES / 3 * 4 + 64 * 1024;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/items/{id}/reply-files", get(list).post(upload).layer(DefaultBodyLimit::max(BODY_LIMIT)))
        .route("/v1/reply-files/{fid}", delete(remove))
        .route("/v1/reply-files/{fid}/data", get(data))
}

fn root(st: &AppState) -> std::path::PathBuf {
    st.data_dir.join("attachments")
}

async fn list(State(st): St, Path(id): Path<String>) -> Response {
    let Ok(Some(item)) = store::get_item(&st.pools.intake, &id).await else { return not_found() };
    match reply_files::view(&st.pools.intake, &item).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct UploadBody {
    name: String,
    #[serde(default)]
    data_b64: String,
    /// `ai`＝領取者交回 AI 提議的檔案；沒帶＝人員在草稿上加的。
    #[serde(default)]
    origin: String,
    /// 只有 `origin = ai`：檔案在領取者那邊就被擋下了，只記原因、不帶內容。
    #[serde(default)]
    rejected: Option<String>,
}

async fn upload(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Json(b): Json<UploadBody>) -> Response {
    let pool = &st.pools.intake;
    let Ok(Some(item)) = store::get_item(pool, &id).await else { return not_found() };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b.data_b64.as_bytes()) else { return bad("檔案內容不是有效的 base64") };
    let saved = if b.origin == reply_files::AI {
        if item.status != store::RUNNING || item.claimed_by.as_deref() != Some(me.name.as_str()) {
            return conflict("這題已不是你領取的（可能租約逾期被收回）");
        }
        if !aiterm_intake_core::reply_attach::supports(&item.source) {
            return bad("這個管道的回覆不能帶附件");
        }
        if let Some(why) = b.rejected {
            return match reply_files::add_rejected(pool, &id, &b.name, &why).await {
                Ok(_) => StatusCode::CREATED.into_response(),
                Err(e) => internal(e),
            };
        }
        match reply_files::view(pool, &item).await {
            Ok(v) => {
                if let Err(e) = reply_files::check_new(&item, &v, &bytes) {
                    return bad(&e);
                }
            }
            Err(e) => return internal(e),
        }
        // 檔案來自成員的電腦，server 無從驗證來源：一律不可信，要人員確認過才寄。
        reply_files::add(pool, &root(&st), &id, reply_files::AI, false, &b.name, &bytes).await
    } else {
        reply_files::add_staff(pool, &root(&st), &id, &b.name, &bytes).await
    };
    match saved {
        Ok(f) => {
            crate::audit::record(&st.pools.server, &me.name, "item.reply_file_add", &id).await;
            st.events.changed();
            (StatusCode::CREATED, Json(f)).into_response()
        }
        Err(e) => bad(&e),
    }
}

async fn remove(State(st): St, Extension(me): Extension<Me>, Path(fid): Path<String>) -> Response {
    match reply_files::remove_staff(&st.pools.intake, &fid).await {
        Ok(true) => {
            crate::audit::record(&st.pools.server, &me.name, "item.reply_file_remove", &fid).await;
            st.events.changed();
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found(),
        Err(e) => bad(&e),
    }
}

async fn data(State(st): St, Path(fid): Path<String>) -> Response {
    let Ok(Some(f)) = reply_files::get(&st.pools.intake, &fid).await else { return not_found() };
    match attach::data_url(&root(&st), &f.as_attachment()) {
        Ok(u) => Json(u).into_response(),
        Err(e) => bad(&e),
    }
}
