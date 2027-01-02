//! 訊息平台的 server 接線：憑證從祕密庫取，寄信用 server 的寄件帳號，管理操作限管理員。
use crate::routes::Admin;
use crate::state::AppState;
use aiterm_intake_core::host::Secrets;
use aiterm_intake_core::integration::{admin::Op, wants_listeners, ApiErr, Gateway, Hub};
use aiterm_intake_core::teams_api::{NoCredentialsApi, TeamsApi};
use aiterm_intake_core::{approvals::Apis as _, line_channels, line_delivery::{self, LineApi}};
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::Value;
use std::sync::{Arc, Weak};

/// 只留弱參照：`AppState` 本身持有 Hub。
struct Host {
    st: Weak<AppState>,
    secrets: Arc<dyn Secrets>,
}

#[async_trait::async_trait]
impl Gateway for Host {
    async fn teams(&self, bot: &str) -> Arc<dyn TeamsApi> {
        let api = match self.st.upgrade() {
            Some(st) => crate::approvals::Apis(st).teams(bot).await,
            None => None,
        };
        api.unwrap_or_else(|| Arc::new(NoCredentialsApi))
    }
    async fn line(&self, channel: &str) -> Option<Arc<dyn LineApi>> {
        let token = self.secrets.get(&line_channels::token_id(channel)).filter(|t| !t.trim().is_empty())?;
        let base = self.st.upgrade()?.line_api_base.lock().clone();
        Some(line_delivery::api_for(&base, Some(&token)))
    }
    async fn telegram(&self) -> Option<(String, String)> {
        let token = self.secrets.get(crate::telegram::TOKEN_SECRET).filter(|t| !t.trim().is_empty())?;
        Some((self.st.upgrade()?.telegram_api_base.lock().clone(), token))
    }
    async fn mail(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        crate::mail::send_plain(&*self.st.upgrade().ok_or("server 正在關閉")?, to, subject, body).await
    }
    async fn mail_ready(&self) -> bool {
        match self.st.upgrade() {
            Some(st) => crate::mail::configured(&crate::mail::load(&st.pools.intake).await, self.secrets.as_ref()),
            None => false,
        }
    }
    fn secrets(&self) -> Arc<dyn Secrets> {
        self.secrets.clone()
    }
    fn changed(&self) {
        if let Some(st) = self.st.upgrade() {
            use aiterm_intake_core::host::Notifier;
            st.events.changed();
        }
    }
}

pub fn hub(st: &Arc<AppState>) -> Arc<Hub> {
    st.integration
        .get_or_init(|| Hub::new(st.pools.intake.clone(), Arc::new(Host { st: Arc::downgrade(st), secrets: st.secrets.clone() }), st.data_dir.join("integration-files"), Arc::new(crate::db::now)))
        .clone()
}

pub fn start(st: &Arc<AppState>) {
    stop(st);
    let mut tasks = hub(st).start();
    tasks.push(tokio::spawn(test_notices(Arc::downgrade(st))));
    tasks.push(tokio::spawn(crate::routes_clickup::run(Arc::downgrade(st))));
    *st.integration_tasks.lock() = tasks;
}

/// 測試中心的通知：把新發生的事交給訊息平台。
async fn test_notices(st: Weak<AppState>) {
    loop {
        {
            let Some(st) = st.upgrade() else { return };
            let names = crate::routes_data::project_list(&st).await.into_iter().map(|p| (p.id, p.name)).collect();
            let web = crate::test_web::address(&st).await;
            if let Err(e) = aiterm_intake_core::testing::notify::tick(&hub(&st), &names, &web).await {
                log::warn!("測試中心通知：{e:?}");
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
}

/// 執行會影響收訊的設定；有變才重開，重開會短暫中斷收訊。
pub async fn relisten<T>(st: &Arc<AppState>, f: impl std::future::Future<Output = T>) -> T {
    let before = wants_listeners(&st.pools.intake).await;
    let out = f.await;
    if wants_listeners(&st.pools.intake).await != before {
        crate::channels::reload(st).await;
    }
    out
}

pub fn stop(st: &AppState) {
    for t in st.integration_tasks.lock().drain(..) {
        t.abort();
    }
}

async fn admin(State(st): State<Arc<AppState>>, Admin(me): Admin, Json(body): Json<Value>) -> Result<Json<Value>, ApiErr> {
    let op: Op = serde_json::from_value(body).map_err(|e| ApiErr { status: 400, msg: format!("看不懂的操作：{e}") })?;
    let hub = hub(&st);
    Ok(Json(relisten(&st, hub.admin(&me.name, op)).await?))
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/v1/admin/integrations", post(admin))
}
