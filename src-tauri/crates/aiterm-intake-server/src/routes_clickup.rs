//! 測試中心送到 ClickUp：設定、挑選要送的問題，以及背景送出。規則在 core 的 `testing::tracker`。
use crate::members::Me;
use crate::routes::Admin;
use crate::routes_testing::{can_release, done, project, reply};
use crate::state::AppState;
use crate::test_report::{self, shots_dir};
use aiterm_intake_core::host::{Notifier, Secrets};
use aiterm_intake_core::testing::clickup::{Client, TOKEN_ID};
use aiterm_intake_core::testing::tracker::{self, Config};
use aiterm_intake_core::testing::{defects, Error, Result};
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{post, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use std::time::Duration;

type St = State<Arc<AppState>>;

fn token(st: &AppState) -> Option<String> {
    st.secrets.get(TOKEN_ID).filter(|t| !t.trim().is_empty())
}

fn client(st: &AppState, token: &str) -> Client {
    Client::new(&st.clickup_api_base.lock().clone(), token, tracker::PER_TICK)
}

fn saved_client(st: &AppState) -> Result<Client> {
    token(st).map(|t| client(st, &t)).ok_or_else(|| Error::Invalid("還沒有設定 ClickUp 的 token，請先到「管理 → ClickUp 連線」設定".into()))
}

pub(crate) async fn overview(st: &AppState) -> Result<Value> {
    tracker::overview(&st.pools.intake, token(st).is_some()).await
}

pub async fn tick(st: &AppState) -> Result<()> {
    let Some(t) = token(st) else { return Ok(()) };
    let names = crate::routes_data::project_list(st).await.into_iter().map(|p| (p.id, p.name)).collect();
    let render = |v: Value, format: &'static str| -> std::pin::Pin<Box<dyn std::future::Future<Output = tracker::Made> + std::marker::Send + '_>> {
        Box::pin(async move { test_report::render_value(st, v, format, true).await.map(|f| (f.name, f.mime.to_string(), f.bytes)).map_err(|e| match e { Error::Invalid(m) | Error::Conflict(m) => m, _ => "產生報告失敗".into() }) })
    };
    if tracker::tick(&st.pools.intake, &client(st, &t), &shots_dir(st), &names, &render).await? {
        st.events.changed();
    }
    Ok(())
}

pub(crate) async fn run(st: Weak<AppState>) {
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let Some(st) = st.upgrade() else { return };
        if let Err(e) = tick(&st).await {
            log::warn!("ClickUp 同步：{e:?}");
        }
    }
}

#[derive(Deserialize)]
struct Connection {
    enabled: bool,
    /// 空的＝沿用原本的。
    #[serde(default)]
    token: String,
}

/// 新的 token 先確認能用才存；回傳是誰的。
async fn put_connection(State(st): St, Admin(me): Admin, Json(b): Json<Connection>) -> Response {
    let r = async {
        let new = b.token.trim();
        let old = tracker::global(&st.pools.intake).await.user;
        let user = if new.is_empty() {
            if b.enabled { saved_client(&st)?.user().await.map_err(|e| Error::Invalid(e.text()))? } else { old }
        } else {
            let user = client(&st, new).user().await.map_err(|e| Error::Invalid(e.text()))?;
            st.secrets.set(TOKEN_ID, new).map_err(Error::Invalid)?;
            user
        };
        tracker::save_global(&st.pools.intake, b.enabled, &user).await?;
        Ok(json!({"user": user}))
    }
    .await;
    if r.is_ok() {
        done(&st, &me, "clickup", if b.enabled { "on" } else { "off" }).await;
    }
    reply(r)
}

/// 移除 token，同步也停止。
async fn remove_connection(State(st): St, Admin(me): Admin) -> Response {
    let r = async {
        tracker::save_global(&st.pools.intake, false, "").await?;
        if token(&st).is_some() {
            st.secrets.delete(TOKEN_ID).map_err(Error::Invalid)?;
        }
        Ok(json!({}))
    }
    .await;
    if r.is_ok() {
        done(&st, &me, "clickup", "removed").await;
    }
    reply(r)
}

#[derive(Deserialize)]
struct ListBody {
    list: String,
}

/// 讀 List 的名稱與狀態，附上建議的對應。
async fn read_list(State(st): St, Admin(_): Admin, Path(pid): Path<String>, Json(b): Json<ListBody>) -> Response {
    let r = async {
        project(&st, &pid).await?;
        let id = tracker::list_id(&b.list)?;
        let l = saved_client(&st)?.list(&id).await.map_err(|e| Error::Invalid(e.text()))?;
        Ok(json!({"id": l.id, "name": l.name, "statuses": l.statuses, "suggest": tracker::suggest(&l.statuses), "suggest_receive": tracker::suggest_receive(&l.statuses)}))
    };
    reply(r.await)
}

async fn put_project(State(st): St, Admin(me): Admin, Path(pid): Path<String>, Json(mut c): Json<Config>) -> Response {
    let r = async {
        project(&st, &pid).await?;
        let mut statuses = Vec::new();
        if c.enabled {
            c.list_id = tracker::list_id(&c.list_id)?;
            let l = saved_client(&st)?.list(&c.list_id).await.map_err(|e| Error::Invalid(e.text()))?;
            (c.list_name, statuses) = (l.name, l.statuses);
        }
        tracker::save_config(&st.pools.intake, &pid, &c, &statuses).await?;
        Ok(json!({}))
    }
    .await;
    if r.is_ok() {
        done(&st, &me, "clickup.project", &pid).await;
    }
    reply(r)
}

#[derive(Deserialize)]
struct Send {
    ids: Vec<String>,
    /// 只看會送出什麼。
    #[serde(default)]
    dry_run: bool,
}

/// 內容會離開公司，和匯入、放行同一個權限。
async fn send(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>, Json(b): Json<Send>) -> Response {
    let r = async {
        let p = project(&st, &pid).await?;
        if !can_release(&st, &me, &pid).await {
            return Err(Error::Forbidden);
        }
        if b.ids.is_empty() || b.ids.len() > 500 {
            return Err(Error::Invalid("請選擇要送的問題（一次最多 500 個）".into()));
        }
        if b.dry_run {
            return Ok(json!({"items": tracker::preview(&st.pools.intake, &pid, &p.name, &b.ids).await?}));
        }
        tracker::send(&st.pools.intake, &pid, &b.ids).await?;
        Ok(json!({}))
    }
    .await;
    if r.is_ok() && !b.dry_run {
        done(&st, &me, "clickup.send", &format!("{pid} {}", b.ids.len())).await;
    }
    reply(r)
}

#[derive(Deserialize)]
struct SendReport {
    round: String,
    #[serde(default)]
    dry_run: bool,
}

async fn send_report(State(st): St, Extension(me): Extension<Me>, Path(pid): Path<String>, Json(b): Json<SendReport>) -> Response {
    let r = async {
        let p = project(&st, &pid).await?;
        if !can_release(&st, &me, &pid).await {
            return Err(Error::Forbidden);
        }
        if b.dry_run {
            return tracker::preview_report(&st.pools.intake, &pid, &p.name, &b.round).await;
        }
        tracker::send_report(&st.pools.intake, &pid, &b.round).await?;
        Ok(json!({}))
    }
    .await;
    if r.is_ok() && !b.dry_run {
        done(&st, &me, "clickup.report", &b.round).await;
    }
    reply(r)
}

async fn skip(State(st): St, Extension(me): Extension<Me>, Path(id): Path<String>) -> Response {
    let r = async {
        let d = defects::find(&st.pools.intake, &id).await?;
        if !can_release(&st, &me, &d.project_id).await {
            return Err(Error::Forbidden);
        }
        tracker::skip(&st.pools.intake, &d.project_id, &id).await?;
        Ok(json!({}))
    }
    .await;
    if r.is_ok() {
        done(&st, &me, "clickup.skip", &id).await;
    }
    reply(r)
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/testing/clickup", put(put_connection).delete(remove_connection))
        .route("/v1/testing/projects/{pid}/clickup", put(put_project))
        .route("/v1/testing/projects/{pid}/clickup/list", post(read_list))
        .route("/v1/testing/projects/{pid}/clickup/send", post(send))
        .route("/v1/testing/projects/{pid}/clickup/report", post(send_report))
        .route("/v1/testing/defects/{id}/clickup/skip", post(skip))
}
