//! 測試中心給桌面版的端點：成員看進度、回報修正；管理員管測試組、帳號與設定；放行由審核人或管理員。
//! 測試人員的操作在 `test_web`（獨立的埠）。
use crate::members::{Me, Role};
use crate::routes::{api_error, Admin};
use crate::routes_data::{project_list, ProjectRow};
use crate::orchestrator;
use crate::routes_board::attach_root;
use crate::state::AppState;
use crate::test_report::{self, shots_dir};
use crate::test_web::{self, download, fail, ReportQuery};
use aiterm_intake_core::attach::{self, Raw};
use aiterm_intake_core::board_store as bs;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::order_store;
use aiterm_intake_core::testing::{self, ai_fix, defects, notify, import, next, people, problems, rounds, rules::FixReport, shots, tracker, Actor, Error, Settings};
use base64::Engine;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

type St = State<Arc<AppState>>;

pub(crate) fn actor(me: &Me) -> Actor {
    Actor { id: me.id.clone(), name: me.name.clone() }
}

pub(crate) async fn done(st: &AppState, me: &Me, action: &str, id: &str) {
    crate::audit::record(&st.pools.server, &me.name, &format!("testing.{action}"), id).await;
    st.events.changed();
}

pub(crate) fn reply(r: testing::Result<Value>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => fail(e),
    }
}

pub(crate) async fn project(st: &AppState, pid: &str) -> Result<ProjectRow, Error> {
    project_list(st).await.into_iter().find(|p| p.id == pid).ok_or(Error::NotFound)
}

pub(crate) async fn can_release(st: &AppState, me: &Me, pid: &str) -> bool {
    order_store::settings(&st.pools.intake, pid).await.can_review(&me.id, me.role == Role::Admin)
}

/// 工程師的「下一步」。
async fn next_step(st: &AppState, me: &Me, pid: &str, works: &std::collections::HashMap<String, ai_fix::Work>) -> testing::Result<next::Next> {
    let n = |f: &dyn Fn(&ai_fix::Work) -> bool| works.values().filter(|w| f(w)).count() as i64;
    let unclaimed = n(&|w| w.unclaimed);
    let ai = next::AiCounts { ready: n(&|w| w.state == "ready"), unclaimed, busy: n(&|w| w.busy()) - unclaimed, failed: n(&|w| matches!(w.state, "failed" | "gone")) };
    next::of(&st.pools.intake, pid, next::Viewer::Engineer { can_release: can_release(st, me, pid).await, ai }).await
}

async fn overview(State(st): St, Extension(me): Extension<Me>) -> Response {
    let pool = &st.pools.intake;
    let admin = me.role == Role::Admin;
    let r = async {
        let teams = people::teams(pool).await?;
        let mut projects = Vec::new();
        for p in project_list(&st).await {
            let defects = defects::list(pool, &p.id).await?;
            let n = |f: &dyn Fn(&defects::Defect) -> bool| defects.iter().filter(|d| d.submitted && f(&d.defect)).count();
            let works = ai_fix::works(pool, &p.id).await?;
            let drafts = works.values().filter(|w| w.draft.is_some()).count();
            let next = next_step(&st, &me, &p.id, &works).await?;
            projects.push(json!({
                "id": p.id, "name": p.name, "team": teams.iter().find(|t| t.projects.contains(&p.id)).map(|t| &t.name), "latest": rounds::latest_one(pool, &p.id).await?,
                "to_fix": n(&|d| matches!(d.status.as_str(), "open" | "fixing")), "due": n(&|d| d.due), "ai_ready": drafts, "next": next,
            }));
        }
        let mut v = json!({"projects": projects, "is_admin": admin, "web": {"url": test_web::config(&st).await.public_url, "running": st.test_web.running(), "error": st.test_web.error()}});
        if admin {
            v["teams"] = json!(teams);
            v["testers"] = json!(people::testers(pool).await?);
            v["notify"] = notify::overview(pool).await?;
            v["notify"]["ready"] = json!(notify::bindable(&crate::integration::hub(&st)).await?);
            v["clickup"] = crate::routes_clickup::overview(&st).await?;
            v["web_config"] = json!(test_web::config(&st).await);
            v["pdf"] = json!(test_report::browser().is_some());
            let dir = shots_dir(&st);
            v["shots_bytes"] = json!(tokio::task::spawn_blocking(move || std::fs::read_dir(dir).map(|d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum::<u64>()).unwrap_or(0)).await.unwrap_or(0));
        }
        Ok(v)
    };
    reply(r.await)
}

async fn put_web(State(st): St, Admin(me): Admin, Json(c): Json<test_web::Config>) -> Response {
    if let Err(e) = test_web::save(&st, &c).await {
        return api_error(StatusCode::BAD_REQUEST, &e);
    }
    done(&st, &me, "web", if c.enabled { "on" } else { "off" }).await;
    Json(json!({"error": st.test_web.error()})).into_response()
}

async fn put_notify(State(st): St, Admin(me): Admin, Json(g): Json<notify::Global>) -> Response {
    let r = crate::integration::relisten(&st, notify::save_global(&st.pools.intake, &g)).await;
    if r.is_ok() {
        done(&st, &me, "notify", if g.enabled { "on" } else { "off" }).await;
    }
    reply(r.map(|()| json!({})))
}

async fn put_project_notify(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(p): Json<notify::Project>) -> Response {
    let r = async {
        project(&st, &pid).await?;
        notify::save_project(&st.pools.intake, &pid, &p).await
    }
    .await;
    if r.is_ok() {
        done(&st, &me, "notify.project", &pid).await;
    }
    reply(r.map(|()| json!({})))
}

#[derive(Deserialize)]
struct PersonBody {
    person: Option<String>,
}

async fn put_person(State(st): St, Admin(me): Admin, Path(id): Path<String>, Json(b): Json<PersonBody>) -> Response {
    let r = notify::set_person(&st.pools.intake, &id, b.person.as_deref()).await;
    if r.is_ok() {
        done(&st, &me, "tester.person", &id).await;
    }
    reply(r.map(|()| json!({})))
}

/// 試產一份 PDF：看得出有沒有瀏覽器、中文字型對不對。
async fn sample_pdf(Admin(_): Admin) -> Response {
    let html = "<!doctype html><meta charset=\"utf-8\"><style>body{font:20px 'PingFang TC','Microsoft JhengHei','Noto Sans TC','Noto Sans CJK TC',sans-serif}</style><h1>測試報告試產</h1><p>這一行看得到中文，就表示這台 server 可以產生中文報告。</p>";
    match test_report::pdf(html).await {
        Ok(bytes) => download(test_report::File { name: "sample.pdf".into(), mime: "application/pdf", bytes }),
        Err(e) => api_error(StatusCode::BAD_REQUEST, &e),
    }
}

// ---- 測試組與帳號 ----

async fn save_team(State(st): St, Admin(me): Admin, Json(t): Json<people::Team>) -> Response {
    for p in &t.projects {
        if let Err(e) = project(&st, p).await {
            return fail(e);
        }
    }
    let r = people::save_team(&st.pools.intake, &t).await;
    if let Ok(id) = &r {
        done(&st, &me, "team.save", id).await;
    }
    reply(r.map(|id| json!({"id": id})))
}

async fn remove_team(State(st): St, Admin(me): Admin, Path(id): Path<String>) -> Response {
    let r = people::remove_team(&st.pools.intake, &id).await;
    done(&st, &me, "team.remove", &id).await;
    reply(r.map(|()| json!({})))
}

#[derive(Deserialize)]
struct NewTester {
    name: String,
}

async fn add_tester(State(st): St, Admin(me): Admin, Json(b): Json<NewTester>) -> Response {
    let r = people::add_tester(&st.pools.intake, &b.name).await;
    if let Ok(id) = &r {
        done(&st, &me, "tester.add", id).await;
    }
    reply(r.map(|id| json!({"id": id})))
}

async fn tester_act(State(st): St, Admin(me): Admin, Path((id, act)): Path<(String, String)>) -> Response {
    let pool = &st.pools.intake;
    let r = match act.as_str() {
        "link" => {
            // 先確認網頁有開，不然會產生一個打不開的連結。
            if let Err(e) = test_web::link(&st, "").await {
                return api_error(StatusCode::BAD_REQUEST, &e);
            }
            match people::create_link(pool, &id).await {
                Ok((token, expires)) => test_web::link(&st, &token).await.map(|url| json!({"url": url, "expires_at": expires})).map_err(Error::Invalid),
                Err(e) => Err(e),
            }
        }
        "disable" | "enable" => people::set_disabled(pool, &id, act == "disable").await.map(|()| json!({})),
        "logout" => people::logout_all(pool, &id).await.map(|()| json!({})),
        _ => Err(Error::NotFound),
    };
    if r.is_ok() {
        done(&st, &me, &format!("tester.{act}"), &id).await;
    }
    reply(r)
}

// ---- 專案 ----

async fn one_project(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>) -> Response {
    let pool = &st.pools.intake;
    let r = async {
        let p = project(&st, &pid).await?;
        let (missed, people_tested) = rounds::ai_missed(pool, &pid).await?;
        let mut v = json!({
            "triage": problems::triages(pool, &pid).await?, "imported": import::imported(pool, &pid).await?,
            "ai": ai_state(&st, &pid).await?,
            "ai_missed": {"items": missed, "total": people_tested}, "coverage": testing::coverage::list(pool, &pid).await?,
            "id": pid, "name": p.name, "settings": testing::settings(pool, &pid).await, "rounds": rounds::list(pool, &pid).await?, "defects": defects::list(pool, &pid).await?,
            "can_release": can_release(&st, &me, &pid).await, "retest": rounds::retest_state(pool, &pid).await?, "next": next_step(&st, &me, &pid, &ai_fix::works(pool, &pid).await?).await?,
        });
        if me.role == Role::Admin {
            v["notify"] = json!(notify::project(pool, &pid).await);
        }
        v["clickup"] = tracker::project_view(pool, &pid).await?;
        if me.role != Role::Admin {
            v["clickup"]["config"] = Value::Null;
        }
        Ok(v)
    };
    reply(r.await)
}

/// 派給 AI 修正：誰可以做，以及派出去的進度。
async fn ai_state(st: &AppState, pid: &str) -> Result<Value, Error> {
    let pool = &st.pools.intake;
    let on = orchestrator::enabled(pool, pid).await;
    let dir = orchestrator::work_dir_ready(st, pid).await.err();
    let coders = ai_fix::coders(pool, pid).await?;
    let problem = if on { dir.clone() } else { None };
    let agents: Vec<Value> = if on && problem.is_none() { coders.iter().map(|a| json!({"id": a.id, "name": a.name})).collect() } else { Vec::new() };
    // server 直接執行要具備的條件，畫面列出還缺哪些。
    let tests = !aiterm_intake_core::config::load(pool, pid).await.verify_command.trim().is_empty();
    let setup = json!({"work_dir": dir, "server_runs": on, "coder": !coders.is_empty(), "tests": tests});
    Ok(json!({"server_runs": on, "problem": problem, "agents": agents, "setup": setup, "work": ai_fix::works(pool, pid).await?}))
}

async fn put_settings(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(s): Json<Settings>) -> Response {
    let r = async {
        project(&st, &pid).await?;
        testing::save_settings(&st.pools.intake, &pid, &s).await
    }
    .await;
    if r.is_ok() {
        done(&st, &me, "settings", &pid).await;
    }
    reply(r.map(|s| json!(s)))
}

async fn round(State(st): St, Path(id): Path<String>) -> Response {
    reply(rounds::view(&st.pools.intake, &id).await.map(|v| json!(v)))
}

/// AI 測試的完整內容，含給工程師看的文字證據。
async fn ai(State(st): St, Path(id): Path<String>) -> Response {
    reply(testing::external::full(&st.pools.intake, &id).await)
}

async fn report(State(st): St, Path(id): Path<String>, Query(q): Query<ReportQuery>) -> Response {
    let r = async {
        let r = rounds::find(&st.pools.intake, &id).await?;
        let p = project(&st, &r.project_id).await?;
        test_report::render(&st, &id, &p.name, &q.format, q.lang != "en").await
    };
    match r.await {
        Ok(f) => download(f),
        Err(e) => fail(e),
    }
}

async fn problem_list(State(st): St, Path(pid): Path<String>, Query(q): Query<ReportQuery>) -> Response {
    let r = async {
        let p = project(&st, &pid).await?;
        test_report::problem_list(&st, &pid, &p.name, &q.format).await
    };
    match r.await {
        Ok(f) => download(f),
        Err(e) => fail(e),
    }
}

#[derive(Deserialize)]
struct Import {
    list: Value,
    /// 同意把清單裡已經沒有的結案。
    #[serde(default)]
    close: bool,
    /// 只看會發生什麼事。
    #[serde(default)]
    dry_run: bool,
}

/// 匯入會影響之後能不能上版，也能結案，所以和放行同一個權限。
async fn import_list(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>, Json(b): Json<Import>) -> Response {
    let r = async {
        project(&st, &pid).await?;
        if !can_release(&st, &me, &pid).await {
            return Err(Error::Forbidden);
        }
        let list: import::List = serde_json::from_value(b.list).map_err(|e| Error::Invalid(format!("問題清單的格式不正確：{e}")))?;
        import::apply(&st.pools.intake, &pid, &list, b.close, b.dry_run, &actor(&me)).await
    }
    .await;
    if r.is_ok() && !b.dry_run {
        done(&st, &me, "problems.import", &pid).await;
    }
    reply(r.map(|o| json!(o)))
}

#[derive(Deserialize)]
struct ImportShot {
    name: String,
    data_b64: String,
}

async fn import_shot(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Json(b): Json<ImportShot>) -> Response {
    let r = async {
        let d = defects::find(&st.pools.intake, &id).await?;
        if !can_release(&st, &me, &d.project_id).await {
            return Err(Error::Forbidden);
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(&b.data_b64).map_err(|_| Error::Invalid("圖片內容不正確".into()))?;
        import::add_shot(&st.pools.intake, &shots_dir(&st), &id, &b.name, bytes, &actor(&me)).await
    };
    reply(r.await.map(|()| json!({})))
}

#[derive(Deserialize)]
struct Release {
    reason: String,
    impact: String,
}

async fn release(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>, Json(b): Json<Release>) -> Response {
    let r = async {
        let r = rounds::find(&st.pools.intake, &id).await?;
        if !can_release(&st, &me, &r.project_id).await {
            return Err(Error::Forbidden);
        }
        rounds::release(&st.pools.intake, &id, &b.reason, &b.impact, &actor(&me)).await
    }
    .await;
    if r.is_ok() {
        done(&st, &me, "round.release", &id).await;
    }
    reply(r.map(|()| json!({})))
}

// ---- 缺陷 ----

async fn defect(State(st): St, Path(id): Path<String>) -> Response {
    reply(testing::history(&st.pools.intake, &id).await.map(|h| json!(h)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DefectBody {
    fix: FixReport,
    reason: String,
    /// 派給 AI：補充說明與哪一位 Agent；沒有 Agent 就放進共用看板。
    note: String,
    agent: Option<String>,
    triage: problems::Triage,
}

async fn dispatch(st: &AppState, id: &str, b: &DefectBody, by: &Actor) -> Result<(), Error> {
    let pool = &st.pools.intake;
    let d = ai_fix::check(pool, id, by).await?;
    if b.agent.is_some() {
        if !orchestrator::enabled(pool, &d.project_id).await {
            return Err(Error::Invalid("這個專案沒有開啟「由 server 執行」，請放進共用看板".into()));
        }
        orchestrator::work_dir_of(st, &d.project_id).await.map_err(Error::Invalid)?;
    }
    let shots = shots::of_defect(pool, id).await?;
    let names: Vec<String> = shots.iter().map(|s| s.name.clone()).collect();
    let card = ai_fix::create_card(pool, &d, &b.note, &names, by).await?;
    let root = attach_root(st);
    let sent = async {
        let mut raws = Vec::new();
        for s in &shots {
            let bytes = tokio::fs::read(shots::path(&shots_dir(st), &s.id)).await.map_err(|e| Error::Invalid(format!("讀不到截圖「{}」：{e}", s.name)))?;
            raws.push(Raw { name: s.name.clone(), bytes });
        }
        for s in &attach::save_all_async(&root, &card.id, raws).await.0 {
            bs::add_attachment(pool, &card.id, s).await?;
        }
        ai_fix::launch(pool, &d, &card, b.agent.as_deref(), by).await
    }
    .await;
    if sent.is_err() {
        // 派不出去就不留沒有人要做的卡片。
        bs::delete_card(pool, &card.id).await.ok();
        attach::remove_dir(&root, &card.id);
    }
    sent
}

async fn defect_act(State(st): St, Extension(me): Extension<Me>, Path((id, act)): Path<(String, String)>, Json(b): Json<DefectBody>) -> Response {
    let (pool, by) = (&st.pools.intake, actor(&me));
    let r = match act.as_str() {
        "start" => defects::start(pool, &id, &by).await,
        "report" => defects::report(pool, &id, &b.fix, &by).await,
        "triage" => problems::save_triage(pool, &id, &b.triage, &by).await,
        "dispatch" => dispatch(&st, &id, &b, &by).await,
        "resume" => defects::resume(pool, &id, &b.reason, &by).await,
        _ => Err(Error::NotFound),
    };
    if r.is_ok() {
        done(&st, &me, &format!("defect.{act}"), &id).await;
    }
    reply(r.map(|()| json!({})))
}

async fn file(State(st): St, Path(id): Path<String>) -> Response {
    match shots::find(&st.pools.intake, &id).await {
        Ok((s, _)) => test_web::shot(&st, &s).await.unwrap_or_else(fail),
        Err(e) => fail(e),
    }
}

/// 專案刪除時一併清掉測試資料與截圖。
pub async fn purge(st: &AppState, pid: &str) {
    match testing::purge_project(&st.pools.intake, pid).await {
        Ok(files) => {
            for id in files {
                let _ = tokio::fs::remove_file(shots::path(&shots_dir(st), &id)).await;
            }
        }
        Err(e) => log::warn!("清不掉專案 {pid} 的測試資料：{e:?}"),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/testing/overview", get(overview))
        .route("/v1/testing/web", axum::routing::put(put_web))
        .route("/v1/testing/notify", axum::routing::put(put_notify))
        .route("/v1/testing/testers/{id}/person", axum::routing::put(put_person))
        .route("/v1/testing/projects/{pid}/notify", axum::routing::put(put_project_notify))
        .route("/v1/testing/sample-pdf", get(sample_pdf))
        .route("/v1/testing/teams", post(save_team))
        .route("/v1/testing/teams/{id}", axum::routing::delete(remove_team))
        .route("/v1/testing/testers", post(add_tester))
        .route("/v1/testing/testers/{id}/{act}", post(tester_act))
        .route("/v1/testing/projects/{pid}", get(one_project))
        .route("/v1/testing/projects/{pid}/settings", axum::routing::put(put_settings))
        .route("/v1/testing/projects/{pid}/problems", get(problem_list).post(import_list).layer(DefaultBodyLimit::max(10 * 1024 * 1024)))
        .route("/v1/testing/imported/{id}/shot", post(import_shot).layer(DefaultBodyLimit::max(shots::MAX_BYTES * 4 / 3 + 4096)))
        .route("/v1/testing/rounds/{id}", get(round))
        .route("/v1/testing/rounds/{id}/ai", get(ai))
        .route("/v1/testing/rounds/{id}/report", get(report))
        .route("/v1/testing/rounds/{id}/release", post(release))
        .route("/v1/testing/defects/{id}", get(defect))
        .route("/v1/testing/defects/{id}/{act}", post(defect_act))
        .route("/v1/testing/files/{id}", get(file))
        .merge(crate::routes_clickup::routes())
}
