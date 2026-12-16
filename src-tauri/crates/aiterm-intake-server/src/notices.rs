//! 處理中提示的 server 接線：憑證從祕密庫取，獨立的迴圈（不占用派送與收訊）。
use crate::state::AppState;
use aiterm_intake_core::host::Secrets;
use aiterm_intake_core::notices::{self, Pulse};
use aiterm_intake_core::{line_channels, line_delivery, teams_api, teams_server};
use std::sync::Arc;

struct Apis<'a>(&'a AppState);

#[async_trait::async_trait]
impl notices::Apis for Apis<'_> {
    async fn teams(&self, item_id: &str) -> Option<Arc<dyn teams_api::TeamsApi>> {
        let login = self.0.teams_login_base.lock().clone();
        teams_server::api_for_item(&self.0.pools.intake, self.0.secrets.as_ref(), item_id, &login).await.ok()
    }
    async fn line(&self, channel: &str) -> Option<Arc<dyn line_delivery::LineApi>> {
        let token = self.0.secrets.get(&line_channels::token_id(channel)).filter(|t| !t.trim().is_empty())?;
        let base = self.0.line_api_base.lock().clone();
        Some(line_delivery::api_for(&base, Some(&token)))
    }
}

pub async fn tick_once(st: &AppState, pulse: &mut Pulse) {
    if let Err(e) = notices::tick(&st.pools.intake, &Apis(st), pulse, crate::db::now()).await {
        log::warn!("處理中提示：{e}");
    }
}

pub fn start(st: &Arc<AppState>) {
    let me = st.clone();
    let task = tokio::spawn(async move {
        let mut pulse = Pulse::default();
        loop {
            tokio::time::sleep(notices::TICK_EVERY).await;
            tick_once(&me, &mut pulse).await;
        }
    });
    *st.channels.notices.lock() = Some(task);
}
