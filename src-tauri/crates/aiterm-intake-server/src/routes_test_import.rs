//! 外部流程（CI 等）用的測試中心端點：`/v1/integrations/test-…`，以整合系統的金鑰驗證。
//! 只做身分、專案權限與轉接；規則在 core 的 `testing::external`。
use crate::routes_data::project_list;
use crate::state::AppState;
use crate::test_report::{self, shots_dir};
use crate::test_web::{download, fail, shot};
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::integration::{err, http::authorize, store::System, ApiErr};
use aiterm_intake_core::testing::{coverage, defects, external, rules::FixReport, shots, Actor, Error};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

type St = State<Arc<AppState>>;

/// 匯入內容的上限；截圖另外傳。
const MAX_BODY: usize = 5 * 1024 * 1024;

struct Fail(Response);
impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail(fail(e))
    }
}
impl From<ApiErr> for Fail {
    fn from(e: ApiErr) -> Self {
        Fail(e.into_response())
    }
}
impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        self.0
    }
}
type Out<T = Json<Value>> = Result<T, Fail>;

/// 這次呼叫的系統。
struct Caller {
    sys: System,
    by: Actor,
}

impl Caller {
    async fn new(st: &Arc<AppState>, h: &HeaderMap, write: bool) -> Result<Self, Fail> {
        let sys = authorize(&crate::integration::hub(st), h, write).await?;
        if !sys.config.testing {
            return Err(err(403, "這個系統沒有「測試中心」的權限，請管理員在「訊息平台 → 整合系統」開啟").into());
        }
        Ok(Self { by: Actor { id: sys.id.clone(), name: sys.name.clone() }, sys })
    }
    /// 沒有開放的專案一律當作不存在。回傳專案名稱。
    async fn project(&self, st: &AppState, pid: &str) -> Result<String, Fail> {
        if !self.sys.config.allows_project(pid) {
            return Err(err(404, "找不到這個專案，或管理員沒有開放給這個系統").into());
        }
        Ok(project_list(st).await.into_iter().find(|p| p.id == pid).ok_or(Error::NotFound)?.name)
    }
    async fn round(&self, st: &AppState, id: &str) -> Result<String, Fail> {
        let pid = external::project_of(&st.pools.intake, &self.by, id).await?;
        self.project(st, &pid).await
    }
    async fn done(&self, st: &AppState, action: &str, id: &str) {
        crate::audit::record(&st.pools.server, &format!("系統：{}", self.sys.name), &format!("testing.{action}"), id).await;
        st.events.changed();
    }
}

fn parse<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, Fail> {
    serde_json::from_slice(body).map_err(|e| err(400, format!("內容的格式不對：{e}")).into())
}

/// AI 開始測試前看的：以前的問題與案例。
async fn wanted(State(st): St, h: HeaderMap, Path(pid): Path<String>) -> Out {
    let c = Caller::new(&st, &h, false).await?;
    c.project(&st, &pid).await?;
    Ok(Json(coverage::list(&st.pools.intake, &pid).await?))
}

async fn import(State(st): St, h: HeaderMap, body: Bytes) -> Out<Response> {
    let c = Caller::new(&st, &h, true).await?;
    // 直接從原始內容解析，錯誤才有行號；另外留一份比對是不是重送。
    let req: external::Import = parse(&body)?;
    let raw: Value = parse(&body)?;
    c.project(&st, &req.project).await?;
    let (id, new) = external::import(&st.pools.intake, &c.by, &req, &raw).await?;
    if new {
        c.done(&st, "import", &id).await;
    }
    let status = external::status(&st.pools.intake, &c.by, &id).await?;
    Ok((if new { StatusCode::CREATED } else { StatusCode::OK }, Json(status)).into_response())
}

async fn status(State(st): St, h: HeaderMap, Path(id): Path<String>) -> Out {
    let c = Caller::new(&st, &h, false).await?;
    c.round(&st, &id).await?;
    Ok(Json(external::status(&st.pools.intake, &c.by, &id).await?))
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

async fn add_shot(State(st): St, h: HeaderMap, Path(id): Path<String>, Query(q): Query<Name>, body: Bytes) -> Out {
    let c = Caller::new(&st, &h, false).await?;
    c.round(&st, &id).await?;
    // 解碼圖片很吃記憶體，同時最多兩張。
    static TWO: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = TWO.acquire().await;
    external::add_shot(&st.pools.intake, &shots_dir(&st), &c.by, &id, &q.name, body.to_vec()).await?;
    st.events.changed();
    Ok(Json(json!({"ok": true, "missing_shots": external::status(&st.pools.intake, &c.by, &id).await?["missing_shots"]})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancel {
    reason: String,
}

async fn cancel(State(st): St, h: HeaderMap, Path(id): Path<String>, body: Bytes) -> Out {
    let c = Caller::new(&st, &h, true).await?;
    c.round(&st, &id).await?;
    let b: Cancel = parse(&body)?;
    external::cancel(&st.pools.intake, &c.by, &id, &b.reason).await?;
    c.done(&st, "round.cancel", &id).await;
    Ok(Json(json!({"ok": true})))
}

async fn report(State(st): St, h: HeaderMap, Path(id): Path<String>) -> Out<Response> {
    let c = Caller::new(&st, &h, false).await?;
    let name = c.round(&st, &id).await?;
    Ok(download(test_report::render(&st, &id, &name, "json", true).await?))
}

async fn fix(State(st): St, h: HeaderMap, Path(id): Path<String>, body: Bytes) -> Out {
    let c = Caller::new(&st, &h, true).await?;
    let pool = &st.pools.intake;
    c.project(&st, &defects::find(pool, &id).await?.project_id).await?;
    let f: FixReport = parse(&body)?;
    defects::report(pool, &id, &f, &c.by).await?;
    c.done(&st, "defect.report", &id).await;
    Ok(Json(json!({"ok": true})))
}

async fn file(State(st): St, h: HeaderMap, Path(id): Path<String>) -> Out<Response> {
    let c = Caller::new(&st, &h, false).await?;
    let (s, pid) = shots::find(&st.pools.intake, &id).await?;
    c.project(&st, &pid).await?;
    Ok(shot(&st, &s).await?)
}

pub fn routes(st: Arc<AppState>) -> Router {
    Router::new()
        .route("/v1/integrations/test-projects/{id}/required-tests", get(wanted))
        .route("/v1/integrations/test-rounds", post(import).layer(DefaultBodyLimit::max(MAX_BODY)))
        .route("/v1/integrations/test-rounds/{id}", get(status))
        .route("/v1/integrations/test-rounds/{id}/shots", post(add_shot).layer(DefaultBodyLimit::max(shots::MAX_BYTES)))
        .route("/v1/integrations/test-rounds/{id}/cancel", post(cancel))
        .route("/v1/integrations/test-rounds/{id}/report", get(report))
        .route("/v1/integrations/test-defects/{id}/report", post(fix))
        .route("/v1/integrations/test-files/{id}", get(file))
        .with_state(st)
}
