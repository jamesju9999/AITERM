//! 訊息平台的 server 接線：憑證從祕密庫取，寄信用 server 的寄件帳號，管理操作限管理員。
use crate::routes::Admin;
use crate::state::AppState;
use aiterm_intake_core::host::Secrets;
use aiterm_intake_core::integration::{admin::Op, uses, wants_teams, ApiErr, Gateway, Hub, LINE};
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
    *st.integration_tasks.lock() = hub(st).start();
}

pub fn stop(st: &AppState) {
    for t in st.integration_tasks.lock().drain(..) {
        t.abort();
    }
}

/// 訊息平台需要哪些入站監聽；有變才重開（重開會短暫中斷收訊）。
async fn wants(st: &AppState) -> (bool, bool) {
    (uses(&st.pools.intake, LINE).await, wants_teams(&st.pools.intake).await)
}

async fn admin(State(st): State<Arc<AppState>>, Admin(me): Admin, Json(body): Json<Value>) -> Result<Json<Value>, ApiErr> {
    let op: Op = serde_json::from_value(body).map_err(|e| ApiErr { status: 400, msg: format!("看不懂的操作：{e}") })?;
    let before = wants(&st).await;
    let out = hub(&st).admin(&me.name, op).await?;
    if wants(&st).await != before {
        crate::channels::reload(&st).await;
    }
    Ok(Json(out))
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/v1/admin/integrations", post(admin))
}
