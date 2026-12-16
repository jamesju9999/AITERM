//! 處理中提示的桌面接線：憑證從鑰匙圈取。連到 server 時本機不發，由 server 負責。
use super::IntakeDb;
use aiterm_intake_core::notices::{self, Pulse};
use aiterm_intake_core::{line_channels, line_delivery, teams_api};
use std::sync::Arc;
use tauri::{AppHandle, Manager, Runtime};

struct Apis<'a, R: Runtime>(&'a AppHandle<R>, &'a sqlx::SqlitePool);

#[async_trait::async_trait]
impl<R: Runtime> notices::Apis for Apis<'_, R> {
    async fn teams(&self, item_id: &str) -> Option<Arc<dyn teams_api::TeamsApi>> {
        super::teams::api_for_item(self.0, self.1, item_id).await.ok()
    }
    async fn line(&self, channel: &str) -> Option<Arc<dyn line_delivery::LineApi>> {
        let token = super::line_server::secret_of(self.0, &line_channels::token_id(channel))?;
        Some(line_delivery::api_for(super::line_server::API_BASE, Some(&token)))
    }
}

pub fn start<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut pulse = Pulse::default();
        loop {
            tokio::time::sleep(notices::TICK_EVERY).await;
            if super::remote::is_remote(&app) {
                continue;
            }
            let Some(pool) = app.try_state::<IntakeDb>().map(|d| d.pool.clone()) else { continue };
            if let Err(e) = notices::tick(&pool, &Apis(&app, &pool), &mut pulse, chrono::Utc::now().timestamp()).await {
                log::warn!("intake: 處理中提示：{e}");
            }
        }
    });
}
