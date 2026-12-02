use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::config::{ConfigStore, TeamsConfig};
use crate::db::knowledge_base as kb_db;
use crate::secret::SecretStore;
use crate::teams::auth::{self, Endpoints};
use crate::teams::export::{export_channel, ChannelReport, ExportOptions, ExportProgress, RESCAN_DAYS};
use crate::teams::graph::{GraphClient, GraphError, GRAPH_BASE};
use crate::teams::state::SyncState;

const REFRESH_KEY: &str = "teams:refresh_token";

#[derive(Debug, Serialize)]
pub struct NamedItem {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default, Serialize)]
pub struct TeamsSyncSummary {
    pub channels_ok: usize,
    pub channels_failed: usize,
    pub threads_written: usize,
    pub threads_unchanged: usize,
    pub attachments_saved: usize,
    pub attachments_failed: usize,
    pub files_permission_missing: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TeamsSyncEvent {
    Progress { index: usize, total: usize, channel_name: String },
    /// 單一頻道內的討論串進度（已節流）。
    Threads { index: usize, total: usize, channel_name: String, done: usize, seen: usize },
}

/// 只在第 1 串、每 5 串、全部完成時才通知前端，避免大頻道事件洪水。
fn should_emit_threads(p: ExportProgress) -> bool {
    p.threads_done == 1 || p.threads_done % 5 == 0 || p.threads_done == p.threads_seen
}

pub const TEAMS_SYNC_EVENT: &str = "teams-sync-event";

fn require_ids(cfg: &TeamsConfig) -> Result<(), String> {
    if cfg.client_id.trim().is_empty() || cfg.tenant_id.trim().is_empty() {
        return Err("請先填寫並儲存用戶端 ID 與租用戶 ID".to_string());
    }
    Ok(())
}

#[tauri::command]
pub fn teams_get_config(config: State<'_, Arc<ConfigStore>>) -> TeamsConfig {
    config.get().teams
}

#[tauri::command]
pub fn teams_save_config(new_cfg: TeamsConfig, config: State<'_, Arc<ConfigStore>>) -> Result<(), String> {
    config.update(|c| c.teams = new_cfg).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn teams_status(secrets: State<'_, Arc<SecretStore>>) -> bool {
    secrets.has(REFRESH_KEY)
}

#[tauri::command]
pub fn teams_logout(secrets: State<'_, Arc<SecretStore>>) -> Result<(), String> {
    secrets.delete(REFRESH_KEY).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn teams_login(
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<(), String> {
    let cfg = config.get().teams;
    require_ids(&cfg)?;
    let scope = auth::scopes(cfg.include_attachments);
    let ep = Endpoints::production();
    let pkce = aiterm_ai_oauth::Pkce::new();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("無法啟動本機回呼伺服器：{e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://localhost:{port}");

    let url = auth::auth_url(&ep, cfg.tenant_id.trim(), cfg.client_id.trim(), &redirect, &pkce, &scope);
    crate::commands::provider::open_browser(&url);

    let code = auth::wait_for_callback(listener, &pkce.state, std::time::Duration::from_secs(180)).await?;
    let tokens = auth::exchange(
        &ep, cfg.tenant_id.trim(), cfg.client_id.trim(), &code, &pkce.verifier, &redirect, &scope,
    ).await?;
    let refresh = tokens.refresh.ok_or("Microsoft 沒有回傳 refresh token（請確認已授權 offline_access）")?;
    secrets.set(REFRESH_KEY, &refresh).map_err(|e| e.to_string())
}

/// 用 refresh token 換一把新的 access token，並把輪替後的 refresh token 存回 keyring。
async fn fresh_access_token(config: &ConfigStore, secrets: &SecretStore) -> Result<String, String> {
    let cfg = config.get().teams;
    require_ids(&cfg)?;
    let rt = secrets
        .get(REFRESH_KEY)
        .map_err(|e| e.to_string())?
        .ok_or("尚未登入 Microsoft，請先登入")?;
    let tokens = auth::refresh(
        &Endpoints::production(), cfg.tenant_id.trim(), cfg.client_id.trim(), &rt,
        &auth::scopes(cfg.include_attachments),
    ).await.map_err(|e| {
        if cfg.include_attachments {
            format!("{e}\n（若剛開啟「附件」，需先登出再重新登入，才會要求檔案權限）")
        } else {
            e
        }
    })?;
    if let Some(new_rt) = tokens.refresh.as_deref() {
        secrets.set(REFRESH_KEY, new_rt).map_err(|e| e.to_string())?;
    }
    Ok(tokens.access)
}

#[tauri::command]
pub async fn teams_list_teams(
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<Vec<NamedItem>, String> {
    let token = fresh_access_token(&config, &secrets).await?;
    let g = GraphClient::new(GRAPH_BASE, &token);
    let teams = g.list_teams().await.map_err(|e| e.to_string())?;
    Ok(teams.into_iter().map(|t| NamedItem { id: t.id, name: t.display_name }).collect())
}

#[tauri::command]
pub async fn teams_list_channels(
    team_id: String,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<Vec<NamedItem>, String> {
    let token = fresh_access_token(&config, &secrets).await?;
    let g = GraphClient::new(GRAPH_BASE, &token);
    let chans = g.list_channels(&team_id).await.map_err(|e| e.to_string())?;
    Ok(chans.into_iter().map(|c| NamedItem { id: c.id, name: c.display_name }).collect())
}

#[tauri::command]
pub async fn teams_sync(
    full: bool,
    app: AppHandle,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
    kb: State<'_, kb_db::KnowledgeBaseDb>,
) -> Result<TeamsSyncSummary, String> {
    let _sync_guard = try_acquire_sync().ok_or_else(|| "已有 Teams 同步正在進行中".to_string())?;
    let cfg = config.get().teams;
    let notebook_id = cfg.notebook_id.clone().ok_or("請先選擇要寫入的筆記本")?;
    if cfg.channels.is_empty() {
        return Err("請先勾選至少一個頻道".to_string());
    }
    let notebook = kb_db::get_notebook(&kb.pool, &notebook_id)
        .await
        .map_err(|_| format!("找不到筆記本: {notebook_id}"))?;
    let root = std::path::PathBuf::from(&notebook.folder_path);

    let token = fresh_access_token(&config, &secrets).await?;
    let mut graph = GraphClient::new(GRAPH_BASE, &token);
    let opts = ExportOptions {
        include_attachments: cfg.include_attachments,
        full,
        rescan_days: RESCAN_DAYS,
        since_months: cfg.since_months,
    };

    let mut state = SyncState::load(&root);
    let mut sum = TeamsSyncSummary::default();
    let total = cfg.channels.len();

    for (i, sel) in cfg.channels.iter().enumerate() {
        let _ = app.emit(TEAMS_SYNC_EVENT, TeamsSyncEvent::Progress {
            index: i + 1, total, channel_name: sel.channel_name.clone(),
        });
        let on_progress = {
            let app = app.clone();
            let channel_name = sel.channel_name.clone();
            move |p: ExportProgress| {
                if should_emit_threads(p) {
                    let _ = app.emit(TEAMS_SYNC_EVENT, TeamsSyncEvent::Threads {
                        index: i + 1, total, channel_name: channel_name.clone(),
                        done: p.threads_done, seen: p.threads_seen,
                    });
                }
            }
        };
        let mut result = export_channel(
            &graph, &root, sel, state.channel_mut(&sel.team_id, &sel.channel_id), &opts, chrono::Utc::now(), &on_progress,
        ).await;
        // 長時間同步 access token 會過期：換新 token、重建 client，該頻道只重試一次。
        if matches!(result, Err(GraphError::Unauthorized)) {
            match fresh_access_token(&config, &secrets).await {
                Ok(t) => {
                    graph = GraphClient::new(GRAPH_BASE, &t);
                    result = export_channel(
                        &graph, &root, sel, state.channel_mut(&sel.team_id, &sel.channel_id), &opts, chrono::Utc::now(), &on_progress,
                    ).await;
                }
                Err(e) => {
                    sum.channels_failed += 1;
                    sum.errors.push(format!("{}／{}：重新取得授權失敗：{e}", sel.team_name, sel.channel_name));
                    break;
                }
            }
        }
        match result {
            Ok(ChannelReport {
                threads_written, threads_unchanged, attachments_saved, attachments_failed, files_permission_missing,
            }) => {
                sum.channels_ok += 1;
                sum.threads_written += threads_written;
                sum.threads_unchanged += threads_unchanged;
                sum.attachments_saved += attachments_saved;
                sum.attachments_failed += attachments_failed;
                sum.files_permission_missing |= files_permission_missing;
            }
            Err(GraphError::Unauthorized) => {
                // 換過 token 仍未授權：保留已累積的結果，停止後面的頻道。
                sum.channels_failed += 1;
                sum.errors.push(format!("{}／{}：{}", sel.team_name, sel.channel_name, GraphError::Unauthorized));
                break;
            }
            Err(e) => {
                sum.channels_failed += 1;
                sum.errors.push(format!("{}／{}：{e}", sel.team_name, sel.channel_name));
            }
        }
        // 每個頻道做完就存游標：後面頻道失敗不會害前面白做。
        state.save(&root).map_err(|e| format!("無法寫入同步狀態：{e}"))?;
    }
    Ok(sum)
}

/// 同一時間只允許一個 Teams 同步（避免兩個同步同時寫同一份游標與檔案）。
static SYNC_RUNNING: AtomicBool = AtomicBool::new(false);

struct SyncGuard;

impl Drop for SyncGuard {
    fn drop(&mut self) {
        SYNC_RUNNING.store(false, Ordering::SeqCst);
    }
}

fn try_acquire_sync() -> Option<SyncGuard> {
    SYNC_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .ok()
        .map(|_| SyncGuard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_progress_is_throttled() {
        let p = |d, s| ExportProgress { threads_done: d, threads_seen: s };
        assert!(should_emit_threads(p(1, 100)));
        assert!(!should_emit_threads(p(2, 100)));
        assert!(should_emit_threads(p(5, 100)));
        assert!(should_emit_threads(p(7, 7)));
        assert!(!should_emit_threads(p(6, 100)));
    }

    #[test]
    fn sync_lock_is_exclusive_and_released_on_drop() {
        let g = try_acquire_sync();
        assert!(g.is_some());
        assert!(try_acquire_sync().is_none());
        drop(g);
        let again = try_acquire_sync();
        assert!(again.is_some());
    }
}
