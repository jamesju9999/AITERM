//! 工單的端點：專案設定、建立與列表、詳情與差異、審核、重試、排序、取消。
//! 成員都能看與建立；審核與重試要是該專案的審核人或管理員，權限一律在這裡檢查。
use crate::members::{self, Me, Role};
use crate::{order_drop, order_flow};
use crate::routes::{api_error, Admin};
use crate::routes_data::{bad, conflict, internal, not_found};
use crate::state::AppState;
use aiterm_intake_core::board_questions::{self, BoardQuestion};
use aiterm_intake_core::board_store as bs;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::new_projects as np;
use aiterm_intake_core::order_drop::Trouble;
use aiterm_intake_core::order_files;
use aiterm_intake_core::order_store::{self, NewOrder};
use aiterm_intake_core::orders::{self, Decision, Order, OrderSettings, Readiness, Stage};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

type St = State<Arc<AppState>>;

/// 需求全文的上限（字元）：會整份放進提示詞。
const MAX_REQUIREMENT: usize = 100_000;
/// 列表最多附幾張已結束的工單（最近的）。
const MAX_ENDED: usize = 50;
/// 差異最多回傳多少字元。
const MAX_DIFF: usize = 200_000;

pub(crate) fn forbidden(msg: &str) -> Response {
    api_error(StatusCode::FORBIDDEN, msg)
}

async fn project_exists(st: &AppState, pid: &str) -> bool {
    crate::routes_data::project_list(st).await.iter().any(|p| p.id == pid)
}

async fn can_review(st: &AppState, me: &Me, pid: &str) -> bool {
    order_store::settings(&st.pools.intake, pid).await.can_review(&me.id, me.role == Role::Admin)
}

/// 建立者本人、審核人或管理員。
async fn can_manage(st: &AppState, me: &Me, o: &Order) -> bool {
    o.created_by_id == me.id || can_review(st, me, &o.project_id).await
}

async fn done(st: &AppState, me: &Me, action: &str, id: &str) {
    crate::audit::record(&st.pools.server, &me.name, action, id).await;
    st.events.changed();
}

// ---- 設定 ----

#[derive(Serialize)]
pub(crate) struct Person {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct SettingsView {
    #[serde(flatten)]
    settings: OrderSettings,
    readiness: Readiness,
    /// 可以選為審核人的成員。
    members: Vec<Person>,
    is_admin: bool,
    can_review: bool,
    /// 投件資料夾目前的問題；`None`＝正常。
    drop_problem: Option<String>,
}

/// 可以選為審核人的成員。
pub(crate) async fn people(st: &AppState) -> Vec<Person> {
    members::list(&st.pools.server).await.into_iter().filter(|m| m.revoked_at.is_none()).map(|m| Person { id: m.id, name: m.name }).collect()
}

/// 名單裡都是還在的成員。
pub(crate) async fn known(st: &AppState, ids: &[String]) -> Result<(), &'static str> {
    let all = people(st).await;
    if ids.iter().all(|r| all.iter().any(|p| p.id == *r)) { Ok(()) } else { Err("審核人名單裡有不存在或已被移除的成員") }
}

async fn settings_view(st: &AppState, me: &Me, pid: &str) -> Result<SettingsView, sqlx::Error> {
    let agents = bs::list_agents(&st.pools.intake, pid).await?;
    let settings = order_store::settings(&st.pools.intake, pid).await;
    let members = people(st).await;
    let is_admin = me.role == Role::Admin;
    Ok(SettingsView { drop_problem: crate::order_drop::problem(st, pid), can_review: settings.can_review(&me.id, is_admin), settings, readiness: order_flow::readiness(st, pid, &agents).await, members, is_admin })
}

async fn get_settings(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    match settings_view(&st, &me, &pid).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// 沒帶 `drop_dir`、`notify`（還不認得這些設定的舊版畫面）＝不變，不會被清掉。
async fn put_settings(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(raw): Json<serde_json::Value>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    let (keeps_drop, keeps_notify) = (raw.get("drop_dir").is_none(), raw.get("notify").is_none());
    let Ok(mut b) = serde_json::from_value::<OrderSettings>(raw) else { return bad("設定的格式不正確") };
    let old = order_store::settings(&st.pools.intake, &pid).await;
    let old_drop = old.drop_dir;
    if keeps_notify {
        b.notify = old.notify;
    }
    b.drop_dir = if keeps_drop { old_drop.clone() } else { b.drop_dir.trim().to_string() };
    if !b.drop_dir.is_empty() && b.drop_dir != old_drop {
        let root = np::settings(&st.pools.intake).await.repo_root;
        if let Err(e) = crate::order_drop::check_dir(&st, &pid, &b.drop_dir).await.and_then(|()| crate::new_system::check_pair(&root, &b.drop_dir)) {
            return bad(&e);
        }
    }
    if let Err(e) = b.validate() {
        return bad(&e);
    }
    if let Err(e) = known(&st, &b.reviewers).await {
        return bad(e);
    }
    // 只在「打開」時檢查條件：開著之後條件不見了，仍要能改其他設定或關掉。
    if b.enabled && !order_store::settings(&st.pools.intake, &pid).await.enabled {
        let agents = match bs::list_agents(&st.pools.intake, &pid).await {
            Ok(a) => a,
            Err(e) => return internal(e),
        };
        if !order_flow::readiness(&st, &pid, &agents).await.missing.is_empty() {
            return bad("還不能啟用工單：請先補齊畫面上列出的條件");
        }
    }
    if let Err(e) = order_store::save_settings(&st.pools.intake, &pid, &b).await {
        return internal(e);
    }
    done(&st, &me, "order.settings", &pid).await;
    match settings_view(&st, &me, &pid).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

// ---- 列表與詳情 ----

#[derive(Serialize)]
struct Awaiting {
    gate: String,
    sha: String,
}

#[derive(Serialize)]
struct Summary {
    id: String,
    title: String,
    status: String,
    stage: Stage,
    awaiting: Option<Awaiting>,
    /// 需要人處理的原因；空的＝沒有卡住。
    problems: Vec<String>,
    passed: usize,
    total: usize,
    created_by: String,
    created_at: i64,
    finished_at: Option<i64>,
    /// 從什麼時候停在現在的狀態（等審核或卡住時顯示等了多久）。
    waiting_since: i64,
    can_review: bool,
    can_manage: bool,
}

async fn summary(st: &AppState, me: &Me, o: &Order) -> Result<(Summary, Vec<bs::BoardCard>), String> {
    let (v, cards) = order_flow::view(st, o, false).await?;
    let problems = order_flow::problems_in(o, &v);
    let s = Summary {
        id: o.id.clone(), title: o.title.clone(), status: o.status.clone(), stage: v.stage, awaiting: v.awaiting.map(|(g, sha)| Awaiting { gate: g.into(), sha }), problems,
        passed: v.progress.0, total: v.progress.1, created_by: o.created_by.clone(), created_at: o.created_at, finished_at: o.finished_at,
        waiting_since: order_flow::waiting_since(st, o, &cards).await,
        can_review: can_review(st, me, &o.project_id).await, can_manage: can_manage(st, me, o).await,
    };
    Ok((s, cards))
}

async fn list(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    let rows = match order_store::list(&st.pools.intake, &pid).await {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    let mut ended: Vec<i64> = rows.iter().filter_map(|o| o.finished_at).collect();
    ended.sort_unstable_by(|a, b| b.cmp(a));
    let oldest = ended.get(MAX_ENDED - 1).copied().unwrap_or(0);
    let mut out = Vec::new();
    for o in rows.iter().filter(|o| o.finished_at.is_none_or(|t| t >= oldest)) {
        match summary(&st, &me, o).await {
            Ok((s, _)) => out.push(s),
            Err(e) => log::warn!("讀不到工單「{}」的狀態：{e}", o.title),
        }
    }
    Json(out).into_response()
}

// ---- 審核台：所有專案 ----

#[derive(Serialize)]
struct InProject<T> {
    project_id: String,
    #[serde(flatten)]
    row: T,
}

#[derive(Serialize)]
struct AskedIn {
    #[serde(flatten)]
    question: BoardQuestion,
    card_title: String,
    agent_name: Option<String>,
}

#[derive(Serialize)]
struct ReviewView {
    /// 有啟用工單，或還有工單、問題可看的專案。
    projects: Vec<Person>,
    orders: Vec<InProject<Summary>>,
    questions: Vec<AskedIn>,
    /// `project_id` 是空字串時，是新專案投件資料夾的問題。
    drops: Vec<DropProblem>,
    new_systems: NewSystems,
}

/// 能不能從這裡建立全新系統。
#[derive(Serialize)]
struct NewSystems {
    can_create: bool,
    is_admin: bool,
}

#[derive(Serialize)]
struct DropProblem {
    project_id: String,
    problem: String,
}

/// 審核台最多附幾張已結束的工單（所有專案合計，最近的）。
const REVIEW_ENDED: usize = 20;

async fn review(State(st): St, Extension(me): Extension<Me>) -> Response {
    match review_view(&st, &me).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn review_view(st: &AppState, me: &Me) -> Result<ReviewView, sqlx::Error> {
    let pool = &st.pools.intake;
    let is_admin = me.role == Role::Admin;
    let new_systems = NewSystems { can_create: np::settings(pool).await.can_create(&me.id, is_admin), is_admin };
    let mut v = ReviewView { projects: vec![], orders: vec![], questions: vec![], drops: vec![], new_systems };
    if let Some(problem) = order_drop::problem(st, np::INBOX).filter(|_| v.new_systems.can_create || is_admin) {
        v.drops.push(DropProblem { project_id: np::INBOX.into(), problem });
    }
    let asked = board_questions::all_open(pool).await?;
    let (mut open, mut ended) = (Vec::new(), Vec::new());
    for p in crate::routes_data::project_list(st).await {
        let rows = order_store::open_and_recent(pool, &p.id, REVIEW_ENDED as i64).await?;
        let mine: Vec<&BoardQuestion> = asked.iter().filter(|q| q.project_id == p.id).collect();
        if !order_store::settings(pool, &p.id).await.enabled && rows.is_empty() && mine.is_empty() {
            continue;
        }
        for q in mine {
            let agent_name = match q.agent_id.as_deref() {
                Some(a) => bs::get_agent(pool, a).await?.map(|a| a.name),
                None => None,
            };
            v.questions.push(AskedIn { card_title: bs::get_card(pool, &q.card_id).await?.map(|c| c.title).unwrap_or_default(), agent_name, question: q.clone() });
        }
        if let Some(problem) = order_drop::problem(st, &p.id) {
            v.drops.push(DropProblem { project_id: p.id.clone(), problem });
        }
        let (done, going): (Vec<Order>, Vec<Order>) = rows.into_iter().partition(|o| o.finished_at.is_some());
        ended.extend(done);
        open.extend(going);
        v.projects.push(Person { id: p.id, name: p.name });
    }
    ended.sort_by_key(|o| std::cmp::Reverse(o.finished_at));
    ended.truncate(REVIEW_ENDED);
    for o in open.iter().chain(&ended) {
        match summary(st, me, o).await {
            Ok((row, _)) => v.orders.push(InProject { project_id: o.project_id.clone(), row }),
            Err(e) => log::warn!("讀不到工單「{}」的狀態：{e}", o.title),
        }
    }
    Ok(v)
}

#[derive(Deserialize)]
pub(crate) struct NewBody {
    title: String,
    requirement: String,
    #[serde(default)]
    files: Vec<NewFile>,
}

#[derive(Deserialize)]
struct NewFile {
    name: String,
    data_b64: String,
}

impl NewBody {
    /// 整理過的標題與內容；有附檔時兩個都可以不填。
    pub(crate) fn texts(&self) -> Result<(String, String), String> {
        let title = match self.files.first() {
            Some(f) if self.title.trim().is_empty() => order_drop::title_of(&f.name, false),
            _ => self.title.trim().to_string(),
        };
        let requirement = if self.requirement.trim().is_empty() && !self.files.is_empty() { order_drop::REQUIREMENT } else { self.requirement.trim() };
        if title.is_empty() || requirement.is_empty() {
            return Err("標題與需求內容都要填".into());
        }
        if requirement.chars().count() > MAX_REQUIREMENT {
            return Err("需求內容太長（上限 10 萬字），請拆成多張工單".into());
        }
        Ok((title, requirement.to_string()))
    }

    pub(crate) async fn store_files(&self, st: &AppState, order_id: &str) -> Result<(), String> {
        if self.files.is_empty() {
            return Ok(());
        }
        let mut docs = Vec::new();
        for f in &self.files {
            let bytes = base64::engine::general_purpose::STANDARD.decode(f.data_b64.as_bytes()).map_err(|_| "檔案內容不是有效的 base64")?;
            docs.push(order_files::Doc { name: f.name.clone(), bytes });
        }
        match order_drop::store(st, order_id, docs).await {
            Ok(_) => Ok(()),
            Err(Trouble::Refuse(e) | Trouble::Later(e)) => Err(e),
        }
    }
}

/// base64 比原檔大三分之一，再留一點給文字欄位。
pub(crate) const BODY_LIMIT: usize = (order_files::MAX_TOTAL as usize) / 3 * 4 + 2 * 1024 * 1024;

async fn create(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>, Json(b): Json<NewBody>) -> Response {
    if !project_exists(&st, &pid).await {
        return not_found();
    }
    let (title, requirement) = match b.texts() {
        Ok(x) => x,
        Err(e) => return bad(&e),
    };
    let s = order_store::settings(&st.pools.intake, &pid).await;
    if !s.enabled {
        return conflict("這個專案還沒啟用工單");
    }
    let id = uuid::Uuid::new_v4().to_string();
    if let Err(e) = b.store_files(&st, &id).await {
        return bad(&e);
    }
    let new = NewOrder { project_id: &pid, title: &title, requirement: &requirement, spec_gate: s.spec_gate, created_by: &me.name, created_by_id: &me.id };
    match order_store::create_as(&st.pools.intake, &id, new, None).await {
        Ok(o) => {
            crate::order_teams::created(&st, &o).await;
            done(&st, &me, "order.create", &o.id).await;
            match summary(&st, &me, &o).await {
                Ok((s, _)) => (StatusCode::CREATED, Json(s)).into_response(),
                Err(e) => internal(e),
            }
        }
        Err(e) => {
            order_drop::discard(&st, &id).await;
            internal(e)
        }
    }
}

/// 下載需求文件的原檔。只比對清單裡的名稱，不拿請求的字串組路徑。
async fn file(State(st): St, Path((id, name)): Path<(String, String)>) -> Response {
    let Ok(Some(o)) = order_store::get(&st.pools.intake, &id).await else { return not_found() };
    let Some(f) = order_drop::list(&st, &o.id).into_iter().find(|f| f.name == name) else { return not_found() };
    crate::routes_data::file_response(&order_drop::dir_of(&st, &o.id).join(f.name), "application/octet-stream", false).await
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    summary: Summary,
    requirement: String,
    /// 需求文件。
    files: Vec<order_files::DocInfo>,
    /// 目前這一版的規格全文；還沒寫出來就是空字串。
    spec: String,
    /// 核准這份規格後會生效的測試指令；空字串＝規格沒寫。`None`＝不適用，或現在不是在審規格。
    test_command: Option<String>,
    /// 最近一次整合與測試的結果。
    test_report: Option<String>,
    /// 最近一次驗收卡（報告從驗收的端點讀）。
    verify_card_id: Option<String>,
    decisions: Vec<Decision>,
    cards: Vec<bs::BoardCard>,
    merged_sha: Option<String>,
}

async fn detail(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    let Ok(Some(o)) = order_store::get(&st.pools.intake, &id).await else { return not_found() };
    let (summary, cards) = match summary(&st, &me, &o).await {
        Ok(x) => x,
        Err(e) => return internal(e),
    };
    let test_report = cards.iter().rev().find(|c| c.card_kind == orders::KIND_INTEGRATE && c.status == bs::DONE).and_then(|c| c.ai_summary.clone());
    let verify_card_id = cards.iter().rev().find(|c| c.card_kind == "verify").map(|c| c.id.clone());
    let spec = order_flow::spec_of(&st, &o, &cards).await;
    let test_command = match &summary.awaiting {
        Some(a) if a.gate == orders::GATE_SPEC => crate::new_system::proposed_test(&st, &o, &spec).await,
        _ => None,
    };
    Json(Detail {
        summary, requirement: o.requirement.clone(), files: order_drop::list(&st, &o.id), spec, test_command, test_report, verify_card_id,
        decisions: order_store::decisions(&st.pools.intake, &id).await.unwrap_or_default(), cards, merged_sha: o.merged_sha.clone(),
    })
    .into_response()
}

#[derive(Serialize)]
struct DiffView {
    /// `git diff --name-status` 的每一行。
    files: Vec<String>,
    patch: String,
    truncated: bool,
}

/// 整合版本相對主線的差異；還沒整合或已經結束時回 409。
async fn diff(State(st): St, Path(id): Path<String>) -> Response {
    let Ok(Some(o)) = order_store::get(&st.pools.intake, &id).await else { return not_found() };
    // 進主線之後主線已經包含這一版，要拿整合當時的主線來比。
    let (Some(sha), Some(main)) = (o.integrated_sha.as_deref(), o.integrated_main_sha.as_deref()) else { return conflict("這張工單還沒有整合好的版本") };
    let wd = match crate::orchestrator::work_dir_of(&st, &o.project_id).await {
        Ok(w) => w,
        Err(e) => return conflict(&e),
    };
    match crate::order_git::diff(&wd, main, sha, MAX_DIFF).await {
        Ok((files, patch, truncated)) => Json(DiffView { files, patch, truncated }).into_response(),
        Err(e) => conflict(&e),
    }
}

// ---- 操作 ----

#[derive(Deserialize)]
struct DecisionBody {
    gate: String,
    sha: String,
    approve: bool,
    #[serde(default)]
    reason: String,
    /// 核准規格時，畫面上列出的測試指令；沒有列就是空字串。
    #[serde(default)]
    test_command: Option<String>,
}

async fn decision(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Json(b): Json<DecisionBody>) -> Response {
    let Ok(Some(o)) = order_store::get(&st.pools.intake, &id).await else { return not_found() };
    if !can_review(&st, &me, &o.project_id).await {
        return forbidden("只有這個專案的審核人或管理員可以審核");
    }
    if !order_flow::valid_gate(&b.gate) {
        return bad("不認得的審核關卡");
    }
    if !b.approve && b.reason.trim().is_empty() {
        return bad("退回時請寫下理由，AI 會照著修改");
    }
    match order_flow::decide(&st, &id, &b.gate, &b.sha, b.approve, &b.reason, &me.name, b.test_command.as_deref()).await {
        Ok(()) => {
            done(&st, &me, &format!("order.{}.{}", b.gate, if b.approve { "approve" } else { "reject" }), &id).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => conflict(&e),
    }
}

async fn retry(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    let Ok(Some(o)) = order_store::get(&st.pools.intake, &id).await else { return not_found() };
    if !can_review(&st, &me, &o.project_id).await {
        return forbidden("只有這個專案的審核人或管理員可以重試");
    }
    match order_flow::retry(&st, &id).await {
        Ok(()) => {
            done(&st, &me, "order.retry", &id).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => conflict(&e),
    }
}

#[derive(Deserialize)]
struct MoveBody {
    up: bool,
}

async fn shift(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Json(b): Json<MoveBody>) -> Response {
    let Ok(Some(o)) = order_store::get(&st.pools.intake, &id).await else { return not_found() };
    if !can_manage(&st, &me, &o).await {
        return forbidden("只有建立者、審核人或管理員可以調整順序");
    }
    match order_store::shift(&st.pools.intake, &o, b.up).await {
        Ok(true) => {
            done(&st, &me, "order.move", &id).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => conflict("只有排隊中的工單可以調整順序，而且已經在最前面或最後面時不能再移"),
        Err(e) => internal(e),
    }
}

async fn cancel(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    let Ok(Some(o)) = order_store::get(&st.pools.intake, &id).await else { return not_found() };
    if !can_manage(&st, &me, &o).await {
        return forbidden("只有建立者、審核人或管理員可以取消");
    }
    match order_flow::cancel(&st, &id).await {
        Ok(()) => {
            done(&st, &me, "order.cancel", &id).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => conflict(&e),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/board/projects/{pid}/orders/settings", get(get_settings).put(put_settings))
        .route("/v1/board/projects/{pid}/orders", get(list).post(create).layer(axum::extract::DefaultBodyLimit::max(BODY_LIMIT)))
        .route("/v1/board/review", get(review))
        .route("/v1/board/orders/{id}", get(detail))
        .route("/v1/board/orders/{id}/diff", get(diff))
        .route("/v1/board/orders/{id}/files/{name}", get(file))
        .route("/v1/board/orders/{id}/decision", post(decision))
        .route("/v1/board/orders/{id}/retry", post(retry))
        .route("/v1/board/orders/{id}/move", post(shift))
        .route("/v1/board/orders/{id}/cancel", post(cancel))
}
