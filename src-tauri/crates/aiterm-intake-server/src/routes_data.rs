//! 資料端點：專案、設定、白名單、問題清單與動作、附件、祕密、AI、稽核。
//! 處理邏輯盡量呼叫 core 的 `ops` 與 `store`（與 AITERM 的 Tauri 指令同一份），這裡只做收請求、權限與通知。
use crate::members::Me;
use crate::routes::{api_error, Admin};
use crate::state::AppState;
use aiterm_intake_core::host::{Notifier, Secrets};
use aiterm_intake_core::ops::{self, ConfigView, SenderDto};
use aiterm_intake_core::{attach, config, line_store, office_copies, store};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

type St = State<Arc<AppState>>;

pub(crate) fn internal(e: impl ToString) -> Response {
    api_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string())
}

pub(crate) fn bad(msg: &str) -> Response {
    api_error(StatusCode::BAD_REQUEST, msg)
}

/// 把磁碟上的檔案邊讀邊送（不整個讀進記憶體，也不卡住處理其他請求的執行緒）。打不開就回 404。
pub(crate) async fn file_response(path: &std::path::Path, content_type: &'static str, nosniff: bool) -> Response {
    let Ok(file) = tokio::fs::File::open(path).await else { return not_found() };
    let len = file.metadata().await.map(|m| m.len()).ok();
    let mut resp = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(file)).into_response();
    let h = resp.headers_mut();
    h.insert(axum::http::header::CONTENT_TYPE, axum::http::HeaderValue::from_static(content_type));
    if let Some(n) = len {
        h.insert(axum::http::header::CONTENT_LENGTH, n.into());
    }
    if nosniff {
        h.insert(axum::http::header::X_CONTENT_TYPE_OPTIONS, axum::http::HeaderValue::from_static("nosniff"));
    }
    resp
}

pub(crate) fn not_found() -> Response {
    api_error(StatusCode::NOT_FOUND, "not found")
}

// ---- 專案 ----

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub work_dir: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub work_dir: String,
    pub open_count: i64,
    pub total: i64,
    pub enabled: bool,
}

#[derive(Deserialize)]
pub struct ProjectBody {
    pub name: String,
    #[serde(default)]
    pub work_dir: String,
}

pub async fn project_list(st: &AppState) -> Vec<ProjectRow> {
    sqlx::query_as("SELECT id, name, work_dir FROM projects ORDER BY name, id").fetch_all(&st.pools.server).await.unwrap_or_default()
}

async fn project_exists(st: &AppState, pid: &str) -> bool {
    project_list(st).await.iter().any(|p| p.id == pid)
}

async fn list_projects(State(st): St) -> Response {
    let counts = store::project_counts(&st.pools.intake).await.unwrap_or_default();
    let mut out = Vec::new();
    for p in project_list(&st).await {
        let (open_count, total) = counts.iter().find(|(id, _, _)| *id == p.id).map(|(_, o, t)| (*o, *t)).unwrap_or((0, 0));
        let enabled = config::load(&st.pools.intake, &p.id).await.enabled;
        out.push(ProjectSummary { id: p.id, name: p.name, work_dir: p.work_dir, open_count, total, enabled });
    }
    Json(out).into_response()
}

async fn create_project(State(st): St, Admin(me): Admin, Json(b): Json<ProjectBody>) -> Response {
    let name = b.name.trim();
    if name.is_empty() {
        return bad("專案名稱不能是空的");
    }
    let id = uuid::Uuid::new_v4().to_string();
    let r = sqlx::query("INSERT INTO projects(id, name, work_dir, created_at) VALUES (?,?,?,?)").bind(&id).bind(name).bind(b.work_dir.trim()).bind(crate::db::now()).execute(&st.pools.server).await;
    if let Err(e) = r {
        return internal(e);
    }
    crate::audit::record(&st.pools.server, &me.name, "project.create", &id).await;
    crate::channels::reload(&st).await;
    st.events.changed();
    (StatusCode::CREATED, Json(ProjectRow { id, name: name.to_string(), work_dir: b.work_dir.trim().to_string() })).into_response()
}

async fn update_project(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(b): Json<ProjectBody>) -> Response {
    let name = b.name.trim();
    if name.is_empty() {
        return bad("專案名稱不能是空的");
    }
    match sqlx::query("UPDATE projects SET name = ?, work_dir = ? WHERE id = ?").bind(name).bind(b.work_dir.trim()).bind(&pid).execute(&st.pools.server).await {
        Ok(r) if r.rows_affected() == 1 => {
            crate::audit::record(&st.pools.server, &me.name, "project.update", &pid).await;
            crate::channels::reload(&st).await;
            st.events.changed();
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(_) => not_found(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct WorkDirBody {
    work_dir: String,
}

/// 設定既有專案的工作資料夾。資料夾要存在；回傳 `problem`＝存好了，但還不能讓 Agent 開工的原因（例如不是 git）。
async fn set_work_dir(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(b): Json<WorkDirBody>) -> Response {
    let old = match sqlx::query_scalar::<_, String>("SELECT work_dir FROM projects WHERE id = ?").bind(&pid).fetch_optional(&st.pools.server).await {
        Ok(Some(d)) => d,
        Ok(None) => return not_found(),
        Err(e) => return internal(e),
    };
    let new = b.work_dir.trim();
    let path = std::path::Path::new(new);
    if !path.is_absolute() {
        return bad("請填 server 上的完整路徑");
    }
    if !path.is_dir() {
        return bad("server 上找不到這個資料夾，請確認路徑");
    }
    if old.trim() != new {
        if !old.trim().is_empty() && crate::orchestrator::has_worktrees(&st, &pid).await {
            return bad("Agent 已經在原本的工作資料夾開工，不能更換。要用別的資料夾請建立新專案。");
        }
        if let Err(e) = sqlx::query("UPDATE projects SET work_dir = ? WHERE id = ?").bind(new).bind(&pid).execute(&st.pools.server).await {
            return internal(e);
        }
        crate::audit::record(&st.pools.server, &me.name, "project.work_dir", &pid).await;
        crate::channels::reload(&st).await;
        st.events.changed();
    }
    Json(serde_json::json!({"problem": crate::orchestrator::work_dir_ready(&st, &pid).await.err()})).into_response()
}

async fn delete_project(State(st): St, Admin(me): Admin, Path(pid): Path<String>) -> Response {
    match sqlx::query("DELETE FROM projects WHERE id = ?").bind(&pid).execute(&st.pools.server).await {
        Ok(r) if r.rows_affected() == 1 => {
            crate::audit::record(&st.pools.server, &me.name, "project.delete", &pid).await;
            crate::routes_testing::purge(&st, &pid).await;
            crate::channels::reload(&st).await;
            st.events.changed();
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(_) => not_found(),
        Err(e) => internal(e),
    }
}

// ---- 設定與白名單 ----

async fn get_config(State(st): St, Path(pid): Path<String>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    Json(ops::get_config(&st.pools.intake, &pid).await).into_response()
}

#[derive(Deserialize)]
pub struct SetConfig {
    pub config: config::Config,
    #[serde(default)]
    pub telegram_default: bool,
}

async fn set_config(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(b): Json<SetConfig>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    let before = config::load(&st.pools.intake, &pid).await.mcp_servers;
    if let Err(e) = crate::routes_mcp::check_project_selection(&st, &b.config, &before).await {
        return bad(&e);
    }
    let after = b.config.mcp_servers.clone();
    let refs = b.config.ref_dirs_for(true);
    let projects: Vec<(String, String)> = project_list(&st).await.into_iter().map(|p| (p.id, p.name)).collect();
    if let Err(e) = ops::set_config(&st.pools.intake, &pid, b.config, b.telegram_default, &projects).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "config.set", &pid).await;
    if before != after {
        crate::audit::record(&st.pools.server, &me.name, "mcp.project.select", &format!("{pid} [{}]", after.join(","))).await;
    }
    crate::channels::reload(&st).await;
    // 先在背景把 Office 檔轉好，第一題就不用等。
    let base = crate::runner::project_work_dir(&st, &pid).await;
    if let Some(root) = st.office_root() {
        tokio::spawn(async move {
            let base = Some(std::path::PathBuf::from(base)).filter(|b| !b.as_os_str().is_empty());
            office_copies::prepare(&root, office_copies::sources(&refs, base.as_deref(), &[]), None, office_copies::WAIT).await;
        });
    }
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

async fn list_senders(State(st): St, Path(pid): Path<String>) -> Response {
    match ops::list_senders(&st.pools.intake, &pid).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn upsert_sender(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(s): Json<SenderDto>) -> Response {
    let addr = s.address.clone();
    if let Err(e) = ops::upsert_sender(&st.pools.intake, &pid, s).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "sender.upsert", &addr).await;
    // 這個人之前傳過、被暫存的訊息，現在補開成項目。
    let opened = aiterm_intake_core::held::release_logged(&st.pools.intake, &pid, &addr, &st.data_dir.join("attachments")).await;
    if opened > 0 {
        crate::audit::record(&st.pools.server, &me.name, "sender.release", &format!("{addr}（補開 {opened} 則）")).await;
    }
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Deserialize)]
pub struct ImportBody {
    pub data_base64: String,
    pub mode: aiterm_intake_core::sender_io::Mode,
    #[serde(default)]
    pub allow_loosen: bool,
}

fn decode_b64(s: &str) -> Result<Vec<u8>, Response> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s.trim().as_bytes()).map_err(|_| bad("檔案內容不是有效的 base64"))
}

/// 匯出這個專案的白名單（base64；CSV 或 JSON）。
async fn senders_export(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Query(q): Query<ExportQuery>) -> Response {
    use base64::Engine;
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    let format = if q.format.as_deref() == Some("json") { aiterm_intake_core::sender_io::Format::Json } else { aiterm_intake_core::sender_io::Format::Csv };
    match aiterm_intake_core::sender_io::export(&st.pools.intake, &pid, format).await {
        Ok(bytes) => {
            crate::audit::record(&st.pools.server, &me.name, "sender.export", &pid).await;
            Json(base64::engine::general_purpose::STANDARD.encode(bytes)).into_response()
        }
        Err(e) => internal(e),
    }
}

/// 預覽匯入（不寫入）。
async fn senders_import_preview(State(st): St, Admin(_): Admin, Path(pid): Path<String>, Json(b): Json<ImportBody>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    let bytes = match decode_b64(&b.data_base64) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match aiterm_intake_core::sender_io::preview(&st.pools.intake, &pid, &bytes, b.mode).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => bad(&e),
    }
}

/// 套用匯入；新增的位址之前被暫存的訊息一併補開。
async fn senders_import(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(b): Json<ImportBody>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    let bytes = match decode_b64(&b.data_base64) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match aiterm_intake_core::sender_io::apply_and_release(&st.pools.intake, &pid, &bytes, b.mode, b.allow_loosen, &st.data_dir.join("attachments")).await {
        Ok((p, released)) => {
            crate::audit::record(&st.pools.server, &me.name, "sender.import", &format!("{pid}：新增 {}、更新 {}、刪除 {}、補開 {released}", p.added.len(), p.updated.len(), p.removed.len())).await;
            st.events.changed();
            Json(serde_json::json!({ "preview": p, "released": released })).into_response()
        }
        Err(e) => bad(&e),
    }
}

/// 各位址暫存幾則（成員也能看，只有數字；內容看不到）。
async fn held_counts(State(st): St) -> Response {
    match aiterm_intake_core::held::counts(&st.pools.intake).await {
        Ok(v) => Json(v.into_iter().collect::<std::collections::HashMap<String, i64>>()).into_response(),
        Err(e) => internal(e.to_string()),
    }
}

#[derive(Deserialize, Default)]
pub struct HeldClearBody {
    #[serde(default)]
    pub address: Option<String>,
}

/// 清掉暫存的白名單外訊息：給位址只清那一位，不給就全清。
async fn held_clear(State(st): St, Admin(me): Admin, body: Option<Json<HeldClearBody>>) -> Response {
    let address = body.and_then(|b| b.0.address).map(|a| aiterm_intake_core::rules::normalize(&a));
    match aiterm_intake_core::held::clear(&st.pools.intake, address.as_deref()).await {
        Ok(n) => {
            crate::audit::record(&st.pools.server, &me.name, "held.clear", &format!("{}（{n} 則）", address.as_deref().unwrap_or("全部"))).await;
            Json(n).into_response()
        }
        Err(e) => internal(e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct AddressBody {
    pub address: String,
    #[serde(default)]
    pub label: String,
}

async fn set_label(State(st): St, Admin(_): Admin, Path(pid): Path<String>, Json(b): Json<AddressBody>) -> Response {
    match store::set_sender_label(&st.pools.intake, &pid, &b.address, &b.label).await {
        Ok(()) => {
            st.events.changed();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => internal(e),
    }
}

async fn delete_sender(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(b): Json<AddressBody>) -> Response {
    match store::delete_sender(&st.pools.intake, &pid, &b.address).await {
        Ok(r) => {
            crate::audit::record(&st.pools.server, &me.name, "sender.delete", &b.address).await;
            st.events.changed();
            Json(r).into_response()
        }
        Err(e) => internal(e),
    }
}

async fn dropped(State(st): St, Path(pid): Path<String>) -> Response {
    match store::dropped_counts(&st.pools.intake, &pid).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
pub struct Paths {
    pub paths: Vec<String>,
}

/// 參考資料夾檢查：路徑是 server 檔案系統上的路徑，所以在 server 上檢查。
async fn check_folders(State(st): St, Path(pid): Path<String>, Json(b): Json<Paths>) -> Response {
    let base = project_list(&st).await.into_iter().find(|p| p.id == pid).map(|p| p.work_dir).filter(|d| !d.is_empty());
    let base = base.map(std::path::PathBuf::from);
    let shared = config::load(&st.pools.intake, &pid).await.ref_dirs_for(false);
    let root = st.office_root();
    let job = tokio::task::spawn_blocking(move || b.paths.iter().map(|p| office_copies::folder_check(p, base.as_deref(), shared.iter().any(|s| s.path == *p), root.as_deref())).collect::<Vec<_>>());
    match job.await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn line_unknown(State(st): St) -> Response {
    match line_store::list_unknown(&st.pools.intake).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn forget_unknown(State(st): St, Admin(_): Admin, Path(id): Path<String>) -> Response {
    match line_store::forget_unknown(&st.pools.intake, &id).await {
        Ok(r) => {
            st.events.changed();
            Json(r).into_response()
        }
        Err(e) => internal(e),
    }
}

// ---- 問題清單與動作 ----

#[derive(Deserialize)]
pub struct ListQuery {
    pub status: Option<String>,
    /// 只要最新的幾筆；沒帶就是全部（舊版 Client 不帶）。
    pub limit: Option<i64>,
}

async fn list_items(State(st): St, Path(pid): Path<String>, Query(q): Query<ListQuery>) -> Response {
    // 帶 limit 的是新版 Client：給摘要（點開時再讀 /v1/items/{id}）。舊版不帶，照舊給完整內容。
    let r = match q.limit {
        Some(n) => store::list_recent_items(&st.pools.intake, &pid, q.status.as_deref(), n.clamp(1, 5000)).await.map(|v| v.into_iter().map(store::summarize).collect()),
        None => store::list_items(&st.pools.intake, &pid, q.status.as_deref()).await,
    };
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn count_items(State(st): St, Path(pid): Path<String>, Query(q): Query<ListQuery>) -> Response {
    match store::count_items(&st.pools.intake, &pid, q.status.as_deref()).await {
        Ok(n) => Json(serde_json::json!({ "total": n })).into_response(),
        Err(e) => internal(e),
    }
}

/// 題目以 id 定址（UUID）；所有成員看得到所有專案，所以不再要求網址帶專案。
async fn item_of(st: &AppState, id: &str) -> Option<store::IntakeItem> {
    store::get_item(&st.pools.intake, id).await.ok().flatten()
}

async fn get_item(State(st): St, Path(id): Path<String>) -> Response {
    match item_of(&st, &id).await {
        Some(i) => Json(i).into_response(),
        None => not_found(),
    }
}

async fn act(st: &AppState, me: &Me, id: &str, action: &str, r: impl std::future::Future<Output = Result<bool, sqlx::Error>>) -> Response {
    if item_of(st, id).await.is_none() {
        return not_found();
    }
    match r.await {
        Ok(done) => {
            crate::audit::record(&st.pools.server, &me.name, action, id).await;
            st.events.changed();
            Json(done).into_response()
        }
        Err(e) => internal(e),
    }
}

async fn approve(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    act(&st, &me, &id, "item.approve", store::approve(&st.pools.intake, &id)).await
}

async fn reject(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    act(&st, &me, &id, "item.reject", store::reject(&st.pools.intake, &id)).await
}

async fn delete_item(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    let r = act(&st, &me, &id, "item.delete", store::delete_item(&st.pools.intake, &id)).await;
    // 要在刪附件資料夾之前：副本目錄的名稱是從還存在的資料夾算出來的。
    // 可能要等正在轉的檔案，放到背景執行緒。
    let (dir, office) = (st.data_dir.join("attachments"), st.office_root());
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(office) = office {
            office_copies::forget(&office_copies::Source { folder: dir.join(&id), area: office_copies::Area::Item }, &office);
        }
        attach::remove_dir(&dir, &id);
    })
    .await;
    r
}

#[derive(Deserialize)]
pub struct DraftBody {
    pub draft: String,
}

async fn update_draft(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Json(b): Json<DraftBody>) -> Response {
    act(&st, &me, &id, "item.draft", store::update_draft(&st.pools.intake, &id, &b.draft)).await
}

#[derive(Deserialize, Default)]
pub struct ReplyQuery {
    /// 人員明確要求立即用 push 送出（沒帶＝false＝一般寄出）。
    #[serde(default)]
    pub force: bool,
}

async fn reply(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Query(q): Query<ReplyQuery>) -> Response {
    if item_of(&st, &id).await.is_none() {
        return not_found();
    }
    // 放到獨立的工作裡：對方斷線時這個處理函式會被丟掉，寄送不能跟著中斷在「Teams 已收下、我們還沒記下」的地方，
    // 否則下次按寄出會重複送。
    let sending = tokio::spawn(async move {
        match crate::reply::send_with(&st, &id, q.force).await {
            Ok(()) => {
                crate::audit::record(&st.pools.server, &me.name, "item.reply", &id).await;
                StatusCode::NO_CONTENT.into_response()
            }
            Err(msg) => {
                store::set_error(&st.pools.intake, &id, &format!("寄出失敗：{msg}")).await.ok();
                st.events.changed();
                bad(&msg)
            }
        }
    });
    sending.await.unwrap_or_else(internal)
}

// ---- 領取處理（成員用自己的電腦處理題目）----

pub(crate) fn conflict(msg: &str) -> Response {
    api_error(StatusCode::CONFLICT, msg)
}

/// 領這一題：只有「待派送」的題目領得到；已被領走、還沒核准都回 409。
async fn claim(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    if item_of(&st, &id).await.is_none() {
        return not_found();
    }
    match store::claim_item(&st.pools.intake, &id, &me.name, crate::db::now()).await {
        Ok(true) => {
            crate::audit::record(&st.pools.server, &me.name, "item.claim", &id).await;
            aiterm_intake_core::reply_files::clear_ai(&st.pools.intake, &id).await.ok(); // 上一輪留下的提議不算數
            st.events.changed();
            match item_of(&st, &id).await {
                Some(i) => Json(i).into_response(),
                None => not_found(),
            }
        }
        Ok(false) => conflict("這題已被領取，或還不能領取（要先核准、排進待派送）"),
        Err(e) => internal(e),
    }
}

/// 領這個專案最舊的待派送題目；沒有就回 `null`。
async fn claim_next(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>) -> Response {
    match store::claim_next_for(&st.pools.intake, &pid, &me.name, crate::db::now()).await {
        Ok(Some(i)) => {
            crate::audit::record(&st.pools.server, &me.name, "item.claim", &i.id).await;
            aiterm_intake_core::reply_files::clear_ai(&st.pools.intake, &i.id).await.ok();
            st.events.changed();
            Json(Some(i)).into_response()
        }
        Ok(None) => Json(Option::<store::IntakeItem>::None).into_response(),
        Err(e) => internal(e),
    }
}

async fn heartbeat(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    match store::renew_claim(&st.pools.intake, &id, &me.name, crate::db::now()).await {
        Ok(ok) => Json(ok).into_response(),
        Err(e) => internal(e),
    }
}

/// 放回待派送：領取者本人，或管理員。
async fn release(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    let only_by = if me.role == crate::members::Role::Admin { None } else { Some(me.name.as_str()) };
    match store::release_claim(&st.pools.intake, &id, only_by, crate::db::now()).await {
        Ok(ok) => {
            if ok {
                crate::audit::record(&st.pools.server, &me.name, "item.release", &id).await;
                st.events.changed();
            }
            Json(ok).into_response()
        }
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
pub struct ResultBody {
    pub reply: Option<String>,
    pub error: Option<String>,
    /// 領取者做完後跑驗證的報告（選填；舊版 AITerm 不會帶）。
    #[serde(default)]
    pub verification: Option<String>,
    /// 驗證是否通過；有 `verification` 才有意義，沒帶時視為沒通過（保守）。
    #[serde(default)]
    pub verified: Option<bool>,
}

/// 領取者交結果：`reply` → 草稿（先去敏）；`error` → 回待核准並記原因。
async fn claim_result(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Json(b): Json<ResultBody>) -> Response {
    let now = crate::db::now();
    let (done, action) = match (b.reply, b.error) {
        (Some(reply), _) if !reply.trim().is_empty() => {
            // 報告也先去敏：驗證指令的輸出可能帶出路徑、金鑰之類。
            let report = b.verification.as_deref().filter(|r| !r.trim().is_empty()).map(aiterm_intake_core::filter::redact);
            let verification = report.as_deref().map(|r| (r, b.verified.unwrap_or(false)));
            (store::finish_claim(&st.pools.intake, &id, &me.name, &aiterm_intake_core::filter::redact(&reply), verification, now).await, "item.result")
        }
        (_, Some(error)) => (store::fail_claim(&st.pools.intake, &id, &me.name, &error, now).await, "item.fail"),
        _ => return bad("要帶 reply 或 error"),
    };
    match done {
        Ok(true) => {
            crate::audit::record(&st.pools.server, &me.name, action, &id).await;
            st.events.changed();
            Json(true).into_response()
        }
        Ok(false) => conflict("這題已不是你領取的（可能租約逾期被收回）"),
        Err(e) => internal(e),
    }
}

/// 附件原始內容：領取者要下載到自己的電腦。只讀 server 的附件目錄底下的檔案。
async fn attachment_file(State(st): St, Path(att): Path<String>) -> Response {
    let Some(row) = attachment_row(&st, &att).await else { return not_found() };
    let root = st.data_dir.join("attachments");
    let (Ok(root), Ok(path)) = (root.canonicalize(), std::path::Path::new(&row.path).canonicalize()) else { return not_found() };
    if !path.starts_with(&root) {
        return bad("附件路徑不在允許的目錄內");
    }
    file_response(&path, "application/octet-stream", false).await
}

// ---- 對話串記憶 ----

/// 這題要帶進提示詞的「先前往來」（成員用自己電腦處理題目時，歷史在 server 上，所以由 server 組好給他）。
async fn history(State(st): St, Path(id): Path<String>) -> Response {
    let Some(item) = item_of(&st, &id).await else { return not_found() };
    Json(aiterm_intake_core::thread_ctx::build_for(&st.pools.intake, &item).await).into_response()
}

// ---- 附件 ----

async fn attachments(State(st): St, Path(id): Path<String>) -> Response {
    if item_of(&st, &id).await.is_none() {
        return not_found();
    }
    match store::list_attachments(&st.pools.intake, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn attachment_row(st: &AppState, att: &str) -> Option<store::AttachmentRow> {
    store::get_attachment(&st.pools.intake, att).await.ok().flatten()
}

async fn attachment_data(State(st): St, Path(att): Path<String>) -> Response {
    let Some(row) = attachment_row(&st, &att).await else { return not_found() };
    match attach::data_url(&st.data_dir.join("attachments"), &row) {
        Ok(u) => Json(u).into_response(),
        Err(e) => bad(&e),
    }
}

async fn attachment_text(State(st): St, Path(att): Path<String>) -> Response {
    let Some(row) = attachment_row(&st, &att).await else { return not_found() };
    match attach::text_preview(&st.data_dir.join("attachments"), &row) {
        Ok(t) => Json(t).into_response(),
        Err(e) => bad(&e),
    }
}

// ---- 祕密、AI、狀態、稽核 ----

/// 可以經由 API 設定的祕密（白名單，避免任意寫入）。
pub const SETTABLE_SECRETS: [&str; 5] = [aiterm_intake_core::line_server::LINE_SECRET_ID, aiterm_intake_core::line_server::LINE_TOKEN_ID, crate::ai::API_KEY_SECRET, crate::mail::PASSWORD_SECRET, crate::telegram::TOKEN_SECRET];

/// 固定清單，加上「已存在頻道」的憑證（`line_channel_secret:<id>`、`line_channel_access_token:<id>`）。
async fn settable_secret(st: &AppState, id: &str) -> bool {
    SETTABLE_SECRETS.contains(&id) || crate::routes_line::is_channel_secret(st, id).await
}

#[derive(Deserialize)]
pub struct SecretBody {
    pub value: String,
}

async fn set_secret(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(b): Json<SecretBody>) -> Response {
    if !settable_secret(&st, &id).await {
        return bad("不認得這個祕密");
    }
    if b.value.trim().is_empty() {
        return bad("內容不能是空的");
    }
    if let Err(e) = st.secrets.set(&id, b.value.trim()) {
        return internal(e);
    }
    crate::audit::record(&st.pools.server, &me.name, "secret.set", &id).await;
    crate::channels::reload(&st).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

async fn clear_secret(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    if !settable_secret(&st, &id).await {
        return bad("不認得這個祕密");
    }
    if let Err(e) = st.secrets.delete(&id) {
        return internal(e);
    }
    crate::audit::record(&st.pools.server, &me.name, "secret.clear", &id).await;
    crate::channels::reload(&st).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AiView {
    pub settings: crate::ai::AiSettings,
    pub configured: bool,
    /// 最近一次實際呼叫的結果（重啟後清空）。
    #[serde(default)]
    pub health: crate::ai::Health,
    /// 訂閱登入狀態：`none`｜`ok`｜`needs_login`（金鑰型供應商一律 `none`）。
    #[serde(default)]
    pub login: String,
    #[serde(default)]
    pub login_error: Option<String>,
}

async fn get_ai(State(st): St) -> Response {
    let settings = crate::ai::load(&st.pools.intake).await;
    let configured = crate::ai::configured(&settings, st.secrets.as_ref());
    let (login, login_error) = if crate::ai::is_oauth(&settings.provider) { st.ai.login_state(&settings.provider) } else { ("none", None) };
    Json(AiView { settings, configured, health: st.ai.health(), login: login.to_string(), login_error }).into_response()
}

/// 模型清單與測試連線共用的輸入：畫面上還沒儲存的值也能先測；`api_key` 空白就用已存的。
#[derive(Deserialize)]
pub struct AiProbe {
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
}

impl AiProbe {
    fn resolve(self, st: &AppState) -> (crate::ai::AiSettings, String) {
        let key = if self.api_key.trim().is_empty() { st.secrets.get(crate::ai::API_KEY_SECRET).unwrap_or_default() } else { self.api_key.trim().to_string() };
        (crate::ai::AiSettings { provider: self.provider, model: self.model, base_url: self.base_url }, key)
    }
}

async fn ai_models(State(st): St, Admin(_): Admin, Json(p): Json<AiProbe>) -> Response {
    let (settings, key) = p.resolve(&st);
    match st.ai.list_models(&settings, &key).await {
        Ok(models) => Json(models).into_response(),
        Err(e) => bad(&e),
    }
}

async fn ai_test(State(st): St, Admin(me): Admin, Json(p): Json<AiProbe>) -> Response {
    let (settings, key) = p.resolve(&st);
    let result = st.ai.test(&settings, &key).await;
    crate::audit::record(&st.pools.server, &me.name, "ai.test", if result.ok { "ok" } else { "failed" }).await;
    Json(result).into_response()
}

#[derive(Deserialize)]
pub struct OauthLogin {
    pub provider: String,
    pub access: String,
    pub refresh: String,
    #[serde(default)]
    pub expires_in: Option<u64>,
    /// Codex：ChatGPT 帳號 id。
    #[serde(default)]
    pub account_id: Option<String>,
    /// Antigravity：Cloud Code 專案 id。
    #[serde(default)]
    pub project_id: Option<String>,
}

/// 管理員的 AITerm 完成瀏覽器登入後，把憑證交給 server 存放與續期。
async fn put_oauth(State(st): St, Admin(me): Admin, Json(b): Json<OauthLogin>) -> Response {
    if !crate::ai::is_oauth(&b.provider) {
        return bad("這個供應商不用訂閱登入");
    }
    if let Err(e) = st.ai.store_login(&b.provider, &crate::ai::LoginTokens { access: b.access.clone(), refresh: b.refresh.clone(), expires_in: b.expires_in, account_id: b.account_id.clone(), project_id: b.project_id.clone() }) {
        return bad(&e);
    }
    // 切到這個供應商。換了家，原本的模型與位址是別家的，不能沿用（留空，由畫面讓使用者選）；同一家重新登入則不動。
    let mut settings = crate::ai::load(&st.pools.intake).await;
    if settings.provider != b.provider {
        settings.model.clear();
        settings.base_url.clear();
    }
    settings.provider = b.provider.clone();
    if let Err(e) = crate::ai::save(&st.pools.intake, &settings).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "ai.login", &b.provider).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

async fn delete_oauth(State(st): St, Admin(me): Admin) -> Response {
    st.ai.clear_login();
    crate::audit::record(&st.pools.server, &me.name, "ai.logout", "").await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

async fn set_ai(State(st): St, Admin(me): Admin, Json(s): Json<crate::ai::AiSettings>) -> Response {
    if let Err(e) = crate::ai::save(&st.pools.intake, &s).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "ai.set", &s.provider).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

// ---- 自動處理（server 用 Claude Code 處理題目）----

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RunnerView {
    pub settings: crate::runner::RunnerSettings,
    pub availability: crate::runner::Availability,
    /// 目前正在處理的題數。
    pub running: usize,
}

async fn get_runner(State(st): St) -> Response {
    Json(RunnerView { settings: crate::runner::load(&st.pools.intake).await, availability: crate::runner::availability(&st, false).await, running: st.runner.running() }).into_response()
}

async fn set_runner(State(st): St, Admin(me): Admin, Json(s): Json<crate::runner::RunnerSettings>) -> Response {
    if let Err(e) = crate::runner::save(&st.pools.intake, &s).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "runner.set", &s.claude_path).await;
    // 換了執行檔路徑，馬上重新確認能不能用，讓畫面立刻看到結果。
    let availability = crate::runner::availability(&st, true).await;
    st.events.changed();
    Json(RunnerView { settings: s, availability, running: st.runner.running() }).into_response()
}

async fn get_retention(State(st): St) -> Response {
    let (audit_days, system_days) = crate::audit::keep_days(&st.pools.server).await;
    Json(aiterm_intake_core::api::Retention { audit_days, system_days }).into_response()
}

async fn set_retention(State(st): St, Admin(me): Admin, Json(r): Json<aiterm_intake_core::api::Retention>) -> Response {
    if let Err(e) = crate::audit::set_keep_days(&st.pools.server, Some(r.audit_days), Some(r.system_days)).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "settings.retention", &format!("{}/{}", r.audit_days, r.system_days)).await;
    get_retention(State(st)).await
}

#[derive(Deserialize)]
pub struct MergeBody {
    pub approve: bool,
}

/// 管理員核准或駁回 server 自動處理的改動：核准＝合併進專案目前的分支（衝突就還原並回報），駁回＝丟掉分支。
async fn merge_item(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(b): Json<MergeBody>) -> Response {
    if item_of(&st, &id).await.is_none() {
        return not_found();
    }
    match decide_merge(&st, &id, b.approve, &me.name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(MergeError::Bad(m)) => bad(&m),
        Err(MergeError::Conflict(m)) => conflict(&m),
    }
}

pub(crate) enum MergeError {
    Bad(String),
    Conflict(String),
}

impl MergeError {
    pub(crate) fn text(self) -> String {
        match self {
            MergeError::Bad(m) | MergeError::Conflict(m) => m,
        }
    }
}

/// 核准（合併）或退回（丟棄）一題待合併的改動。管理畫面與 Teams 卡片共用。
pub(crate) async fn decide_merge(st: &Arc<AppState>, id: &str, approve: bool, who: &str) -> Result<(), MergeError> {
    let Some(item) = item_of(st, id).await else { return Err(MergeError::Conflict("找不到這題".into())) };
    let (Some(branch), Some("pending")) = (item.branch.clone(), item.merge_state.as_deref()) else { return Err(MergeError::Conflict("這題沒有等待核准的改動".into())) };
    let work_dir: String = sqlx::query_scalar("SELECT work_dir FROM projects WHERE id = ?").bind(&item.project_id).fetch_optional(&st.pools.server).await.ok().flatten().unwrap_or_default();
    let work_dir = std::path::PathBuf::from(work_dir.trim());
    if !work_dir.is_dir() {
        return Err(MergeError::Bad("專案的工作資料夾不存在".into()));
    }
    if approve {
        if !matches!(store::begin_merge_step(&st.pools.intake, id, "merging").await, Ok(true)) {
            return Err(MergeError::Conflict("這題已經有人在處理合併".into()));
        }
        match crate::runner::merge(st, &work_dir, id, &branch, &item.subject).await {
            Ok(()) => {
                store::finish_merge(&st.pools.intake, id, true, None).await.ok();
                crate::audit::record(&st.pools.server, who, "item.merge", id).await;
            }
            Err(e) => {
                store::finish_merge(&st.pools.intake, id, false, Some(&e)).await.ok();
                st.events.changed();
                return Err(MergeError::Conflict(e));
            }
        }
    } else {
        if !matches!(store::begin_merge_step(&st.pools.intake, id, "rejected").await, Ok(true)) {
            return Err(MergeError::Conflict("這題已經有人在處理合併".into()));
        }
        crate::runner::discard(st, &work_dir, id, &branch).await;
        crate::audit::record(&st.pools.server, who, "item.merge_reject", id).await;
    }
    st.events.changed();
    Ok(())
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TelegramView {
    pub settings: crate::telegram::TelegramSettings,
    /// 已設定機器人金鑰。
    pub has_token: bool,
    pub listening: bool,
    /// 有金鑰、但沒有任何專案啟用 Telegram：server 沒在收訊（要到專案的 Telegram 分頁開啟）。
    #[serde(default)]
    pub idle: bool,
    pub error: Option<String>,
}

async fn telegram_view(st: &AppState) -> TelegramView {
    let health = st.channels.telegram_health.lock().clone();
    let has_token = st.secrets.get(crate::telegram::TOKEN_SECRET).is_some();
    let idle = has_token && !crate::telegram::has_enabled_project(st).await;
    TelegramView { settings: crate::telegram::load(&st.pools.intake).await, has_token, listening: has_token && !idle && health.last_ok.is_some() && health.error.is_none(), idle, error: health.error }
}

async fn get_telegram(State(st): St) -> Response {
    Json(telegram_view(&st).await).into_response()
}

/// 開偵測窗：請管理員對機器人傳一則訊息，出現的聊天室會列在 `chats`。
async fn detect_telegram(State(st): St, Admin(me): Admin) -> Response {
    if st.secrets.get(crate::telegram::TOKEN_SECRET).is_none() {
        return bad("請先設定機器人金鑰");
    }
    crate::telegram::start_detect(&st);
    crate::audit::record(&st.pools.server, &me.name, "telegram.detect", "").await;
    Json(serde_json::json!({ "remaining_secs": crate::telegram::DETECT_WINDOW_SECS })).into_response()
}

async fn telegram_chats(State(st): St, Admin(_): Admin) -> Response {
    let remaining = (*st.channels.telegram_detect_until.lock() - crate::db::now()).max(0);
    let chats = st.channels.telegram_seen.lock().clone();
    Json(serde_json::json!({ "remaining_secs": remaining, "chats": chats })).into_response()
}

async fn set_telegram(State(st): St, Admin(me): Admin, Json(s): Json<crate::telegram::TelegramSettings>) -> Response {
    if let Err(e) = crate::telegram::save(&st.pools.intake, &s).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "telegram.set", "").await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MailView {
    pub settings: crate::mail::MailSettings,
    pub configured: bool,
}

async fn get_mail(State(st): St) -> Response {
    let settings = crate::mail::load(&st.pools.intake).await;
    let configured = crate::mail::configured(&settings, st.secrets.as_ref());
    Json(MailView { settings, configured }).into_response()
}

async fn set_mail(State(st): St, Admin(me): Admin, Json(s): Json<crate::mail::MailSettings>) -> Response {
    if let Err(e) = crate::mail::save(&st.pools.intake, &s).await {
        return bad(&e);
    }
    crate::audit::record(&st.pools.server, &me.name, "mail.set", &s.smtp_host).await;
    st.events.changed();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct StatusView {
    pub has_line_secret: bool,
    pub has_line_token: bool,
    pub line_listening: bool,
    pub line_port: u16,
    /// 埠綁不上時的說明與建議做法；舊版 server 沒有這個欄位。
    #[serde(default)]
    pub line_bind_error: Option<String>,
    #[serde(default)]
    pub web_listening: bool,
    #[serde(default)]
    pub web_port: u16,
    #[serde(default)]
    pub mail_configured: bool,
    /// 有設定 IMAP 且會收信。
    #[serde(default)]
    pub email_receiving: bool,
    #[serde(default)]
    pub email_last_ok: Option<i64>,
    #[serde(default)]
    pub email_error: Option<String>,
    pub ai_configured: bool,
    pub projects: usize,
    /// LINE 本月用量、等待中的回覆、花費最多的聊天室（不含任何憑證）。
    #[serde(flatten)]
    pub line_delivery: aiterm_intake_core::line_delivery::DeliveryStatus,
    /// 每個 LINE 頻道的狀態（舊版 server 沒有這個欄位）。上面的舊欄位對應 default。
    #[serde(default)]
    pub line_channels: Vec<aiterm_intake_core::line_channels::ChannelStatus>,
}

async fn status(State(st): St) -> Response {
    let health = st.channels.email_health.lock().clone();
    let settings = crate::ai::load(&st.pools.intake).await;
    let now = crate::db::now();
    let line_token = st.secrets.get(aiterm_intake_core::line_server::LINE_TOKEN_ID);
    let line_api = aiterm_intake_core::line_delivery::api_for(&st.line_api_base.lock().clone(), line_token.as_deref());
    let line_policy = aiterm_intake_core::line_delivery::Policy::from(&config::load_global(&st.pools.intake).await);
    let line_delivery = aiterm_intake_core::line_delivery::delivery_status(&st.pools.intake, aiterm_intake_core::line_channels::DEFAULT_CHANNEL, line_api.as_ref(), &line_policy, now, &aiterm_intake_core::line_delivery::month_prefix(now)).await;
    Json(StatusView {
        line_delivery,
        line_channels: crate::routes_line::channel_statuses(&st).await,
        has_line_secret: st.secrets.get(aiterm_intake_core::line_server::LINE_SECRET_ID).is_some(),
        has_line_token: st.secrets.get(aiterm_intake_core::line_server::LINE_TOKEN_ID).is_some(),
        line_listening: crate::channels::line_listening(&st),
        line_port: config::load_global(&st.pools.intake).await.line_port,
        line_bind_error: crate::channels::line_bind_error(&st),
        web_listening: crate::channels::web_listening(&st),
        web_port: config::load_global(&st.pools.intake).await.web_port,
        mail_configured: crate::mail::configured(&crate::mail::load(&st.pools.intake).await, st.secrets.as_ref()),
        email_receiving: crate::imap::receiving(&crate::mail::load(&st.pools.intake).await, st.secrets.as_ref()),
        email_last_ok: health.last_ok,
        email_error: health.error,
        ai_configured: crate::ai::configured(&settings, st.secrets.as_ref()),
        projects: project_list(&st).await.len(),
    })
    .into_response()
}

async fn audit_log(State(st): St, Admin(_): Admin) -> Response {
    Json(crate::audit::recent(&st.pools.server, 200).await).into_response()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/projects", get(list_projects).post(create_project))
        .route("/v1/projects/{pid}", put(update_project).delete(delete_project))
        .route("/v1/projects/{pid}/work-dir", put(set_work_dir))
        .route("/v1/projects/{pid}/config", get(get_config).put(set_config))
        .route("/v1/projects/{pid}/senders", get(list_senders).put(upsert_sender).delete(delete_sender))
        .route("/v1/projects/{pid}/senders/label", put(set_label))
        .route("/v1/held", delete(held_clear))
        .route("/v1/held/counts", get(held_counts))
        .route("/v1/projects/{pid}/senders/export", get(senders_export))
        .route("/v1/projects/{pid}/senders/import/preview", post(senders_import_preview))
        .route("/v1/projects/{pid}/senders/import", post(senders_import))
        .route("/v1/projects/{pid}/dropped", get(dropped))
        .route("/v1/projects/{pid}/check-folders", post(check_folders))
        .route("/v1/projects/{pid}/items", get(list_items))
        .route("/v1/projects/{pid}/items/count", get(count_items))
        .route("/v1/items/{id}", get(get_item).delete(delete_item))
        .route("/v1/items/{id}/approve", post(approve))
        .route("/v1/items/{id}/reject", post(reject))
        .route("/v1/items/{id}/draft", put(update_draft))
        .route("/v1/items/{id}/reply", post(reply))
        .route("/v1/items/{id}/claim", post(claim))
        .route("/v1/items/{id}/release", post(release))
        .route("/v1/items/{id}/heartbeat", post(heartbeat))
        .route("/v1/items/{id}/result", post(claim_result))
        .route("/v1/projects/{pid}/claim-next", post(claim_next))
        .route("/v1/items/{id}/attachments", get(attachments))
        .route("/v1/items/{id}/history", get(history))
        .route("/v1/attachments/{att}/data", get(attachment_data))
        .route("/v1/attachments/{att}/text", get(attachment_text))
        .route("/v1/attachments/{att}/file", get(attachment_file))
        .route("/v1/line/unknown", get(line_unknown))
        .route("/v1/line/unknown/{id}", delete(forget_unknown))
        .route("/v1/secrets/{id}", put(set_secret).delete(clear_secret))
        .route("/v1/ai", get(get_ai).put(set_ai))
        .route("/v1/ai/oauth", put(put_oauth).delete(delete_oauth))
        .route("/v1/runner", get(get_runner).put(set_runner))
        .route("/v1/retention", get(get_retention).put(set_retention))
        .route("/v1/items/{id}/merge", post(merge_item))
        .route("/v1/ai/models", post(ai_models))
        .route("/v1/ai/test", post(ai_test))
        .route("/v1/mail", get(get_mail).put(set_mail))
        .route("/v1/telegram", get(get_telegram).put(set_telegram))
        .route("/v1/telegram/detect", post(detect_telegram))
        .route("/v1/telegram/chats", get(telegram_chats))
        .route("/v1/status", get(status))
        .route("/v1/audit", get(audit_log))
}

#[cfg(test)]
mod file_response_tests {
    use super::*;

    #[tokio::test]
    async fn a_large_file_is_streamed_whole_with_its_length_and_a_missing_one_is_404() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        let data: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let resp = file_response(&path, "application/octet-stream", true).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let h = resp.headers();
        assert_eq!((h["content-length"].to_str().unwrap(), h["content-type"].to_str().unwrap(), h["x-content-type-options"].to_str().unwrap()), ("3145728", "application/octet-stream", "nosniff"));
        let got = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert!(got.as_ref() == data.as_slice(), "內容要完全一樣");
        assert_eq!(file_response(&dir.path().join("nope"), "text/plain", false).await.status(), StatusCode::NOT_FOUND);
    }
}
