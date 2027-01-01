//! Tauri 指令：設定、白名單、清單、派送、分頁接收端。
use super::config::{self, Config};
use super::rules::{Level, Sender};
use super::remote::RemoteState;
use super::runtime::{self, IntakeRuntime};
use super::store::{self, IntakeItem};
use super::{IntakeDb, CHANGED_EVENT};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

/// 連到 server 時，指令改走 Remote（回傳形狀與本機相同）；沒連線就繼續往下走本機路徑。
macro_rules! remote_or {
    ($rs:expr, $api:ident => $call:expr) => {
        if let Some($api) = $rs.active() {
            return $call.await.map_err(|e| super::remote::fail(&$rs, e));
        }
    };
}

fn local_only(rs: &RemoteState) -> Result<(), String> {
    if rs.active().is_some() {
        Err(super::remote::LOCAL_ONLY.to_string())
    } else {
        Ok(())
    }
}

fn e(err: sqlx::Error) -> String {
    err.to_string()
}

fn changed(app: &AppHandle) {
    let _ = app.emit(CHANGED_EVENT, ());
}

pub use aiterm_intake_core::ops::{ConfigView, SenderDto};

#[tauri::command]
pub async fn intake_get_config(db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<ConfigView, String> {
    remote_or!(rs, api => super::remote::get_config(&api, &project_id));
    Ok(aiterm_intake_core::ops::get_config(&db.pool, &project_id).await)
}

#[tauri::command]
pub async fn intake_set_config(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, config: Config, telegram_default: bool, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => super::remote::set_config(&api, &project_id, &config, telegram_default));
    let refs = config.ref_dirs_for(true);
    aiterm_intake_core::ops::set_config(&db.pool, &project_id, config, telegram_default, &super::open_projects(&app)).await?;
    super::office::warm(refs, repo_base(&app, &project_id).await);
    // 專案改選第三方 MCP 伺服器：已登記的分頁重寫設定檔（已在跑的 claude 要重啟才會生效）。
    super::mcp_inject::resync_project(&app, &project_id).await;
    // 網頁表單的開關／埠號可能變了。
    super::web::restart(&app).await;
    super::line_server::restart(&app).await;
    changed(&app);
    Ok(())
}

/// 「未歸屬」的舊設定與白名單複製到這個專案（不刪除舊的）。
#[tauri::command]
pub async fn intake_copy_legacy_config(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    local_only(&rs)?;
    if project_id.is_empty() {
        return Err("請先選一個專案".into());
    }
    let mut cfg = config::load(&db.pool, "").await;
    cfg.enabled = false; // 複製來的設定先停用，免得跟舊設定的別名／標籤衝突
    config::save(&db.pool, &project_id, &cfg).await.map_err(e)?;
    for s in store::list_senders(&db.pool, "").await.map_err(e)? {
        store::upsert_sender(&db.pool, &project_id, &s).await.map_err(e)?;
    }
    changed(&app);
    Ok(())
}

#[derive(Serialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    /// 專案固定的程式庫目錄（看板設定的 `repo_dir`）；沒設定為 `None`。
    pub repo_dir: Option<String>,
    /// 需要你處理的題數（待派送＋待寄出草稿）與總數。
    pub open_count: i64,
    pub total: i64,
    pub enabled: bool,
}

#[derive(Serialize)]
pub struct ProjectsView {
    pub projects: Vec<ProjectSummary>,
    /// 尚未歸屬的題數（升級前的舊資料）。為 0 就不顯示「未歸屬」。
    pub unassigned: i64,
    /// 「未歸屬」底下還留著升級前的設定或白名單（可複製到專案）。
    pub legacy_settings: bool,
}

#[tauri::command]
pub async fn intake_projects(app: AppHandle, db: State<'_, IntakeDb>, reg: State<'_, crate::projects::ProjectRegistry>, rs: State<'_, Arc<RemoteState>>) -> Result<ProjectsView, String> {
    remote_or!(rs, api => super::remote::projects(&api));
    let counts = store::project_counts(&db.pool).await.map_err(e)?;
    let count_of = |id: &str| counts.iter().find(|(p, _, _)| p == id).map(|(_, o, t)| (*o, *t)).unwrap_or((0, 0));
    let mut handles = reg.all();
    handles.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));

    // 升級後只有一個專案：把舊資料直接歸給它，使用者不用做任何事。
    let (legacy_open, legacy_total) = count_of("");
    let _ = legacy_open;
    if handles.len() == 1 && (legacy_total > 0 || config::exists(&db.pool, "").await) {
        let id = handles[0].id.clone();
        adopt(&db.pool, &id).await.map_err(e)?;
        changed(&app);
    }
    let counts = store::project_counts(&db.pool).await.map_err(e)?;
    let count_of = |id: &str| counts.iter().find(|(p, _, _)| p == id).map(|(_, o, t)| (*o, *t)).unwrap_or((0, 0));

    let mut projects = Vec::new();
    for h in handles {
        let (open_count, total) = count_of(&h.id);
        let repo_dir = crate::tasks::repo_check::saved_project_repo(&h.pool).await.ok().flatten();
        projects.push(ProjectSummary { enabled: config::load(&db.pool, &h.id).await.enabled, id: h.id, name: h.name, repo_dir, open_count, total });
    }
    let legacy_settings = config::exists(&db.pool, "").await || !store::list_senders(&db.pool, "").await.map_err(e)?.is_empty();
    Ok(ProjectsView { projects, unassigned: count_of("").1, legacy_settings })
}

/// 舊設定（若新專案還沒有自己的）、白名單、題目與丟棄計數歸給專案。
async fn adopt(pool: &sqlx::SqlitePool, project_id: &str) -> Result<(), sqlx::Error> {
    if !config::exists(pool, project_id).await && config::exists(pool, "").await {
        let cfg = config::load(pool, "").await;
        config::save(pool, project_id, &cfg).await?;
    }
    store::adopt_legacy(pool, project_id).await?;
    Ok(())
}

/// 把所有「未歸屬」的舊資料歸給這個專案。
#[tauri::command]
pub async fn intake_adopt_legacy(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    local_only(&rs)?;
    if project_id.is_empty() {
        return Err("請先選一個專案".into());
    }
    adopt(&db.pool, &project_id).await.map_err(e)?;
    changed(&app);
    Ok(())
}

/// 把單一未歸屬的題目指派到專案。
#[tauri::command]
pub async fn intake_assign(app: AppHandle, db: State<'_, IntakeDb>, id: String, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    local_only(&rs)?;
    let r = store::assign_item(&db.pool, &id, &project_id).await.map_err(e)?;
    changed(&app);
    Ok(r)
}

#[tauri::command]
pub async fn intake_list(db: State<'_, IntakeDb>, project_id: String, status: Option<String>, limit: Option<i64>, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<IntakeItem>, String> {
    remote_or!(rs, api => super::remote::list(&api, &project_id, status.as_deref(), limit));
    match limit {
        Some(n) => store::list_recent_items(&db.pool, &project_id, status.as_deref(), n.clamp(1, 5000)).await.map(|v| v.into_iter().map(store::summarize).collect()).map_err(e),
        None => store::list_items(&db.pool, &project_id, status.as_deref()).await.map_err(e),
    }
}

/// 一題的完整內容（清單只帶摘要，點開時讀這個）。不存在回 None。
#[tauri::command]
pub async fn intake_item(db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<Option<IntakeItem>, String> {
    remote_or!(rs, api => super::remote::item(&api, &id));
    store::get_item(&db.pool, &id).await.map_err(e)
}

/// 題目總數（清單只載入最新幾筆時，標題要顯示全部有幾筆）。連到舊版 server 時可能是 None。
#[tauri::command]
pub async fn intake_count(db: State<'_, IntakeDb>, project_id: String, status: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<Option<i64>, String> {
    remote_or!(rs, api => super::remote::count(&api, &project_id, status.as_deref()));
    store::count_items(&db.pool, &project_id, status.as_deref()).await.map(Some).map_err(e)
}

#[tauri::command]
pub async fn intake_senders(db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<SenderDto>, String> {
    remote_or!(rs, api => super::remote::senders(&api, &project_id));
    aiterm_intake_core::ops::list_senders(&db.pool, &project_id).await
}

#[tauri::command]
pub async fn intake_upsert_sender(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, sender: SenderDto, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => super::remote::upsert_sender(&api, &project_id, &sender));
    let address = sender.address.clone();
    aiterm_intake_core::ops::upsert_sender(&db.pool, &project_id, sender).await?;
    // 這個人之前傳過、被暫存的訊息，現在補開成項目（連到 server 時由 server 做，不會走到這裡）。
    if aiterm_intake_core::held::release_logged(&db.pool, &project_id, &address, &super::attach::root()).await > 0 {
        changed(&app);
    }
    Ok(())
}

/// 設定（或清除）白名單項目的備註名稱。
#[tauri::command]
pub async fn intake_set_sender_label(db: State<'_, IntakeDb>, project_id: String, address: String, label: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => super::remote::set_sender_label(&api, &project_id, &address, &label));
    store::set_sender_label(&db.pool, &project_id, &address, &label).await.map_err(e)
}

#[tauri::command]
pub async fn intake_delete_sender(db: State<'_, IntakeDb>, project_id: String, address: String, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    remote_or!(rs, api => super::remote::delete_sender(&api, &project_id, &address));
    store::delete_sender(&db.pool, &project_id, &address).await.map_err(e)
}

#[tauri::command]
pub async fn intake_dropped(db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<(String, i64)>, String> {
    remote_or!(rs, api => super::remote::dropped(&api, &project_id));
    store::dropped_counts(&db.pool, &project_id).await.map_err(e)
}

#[derive(Serialize)]
pub struct RefreshResult {
    /// 有去信箱收信（這個專案有設定收信帳號才會）。
    pub polled: bool,
    /// 收信是否成功；沒去收信時為 true。
    pub ok: bool,
    /// 這次重新整理新增的題目數（這個專案）。
    pub new_items: i64,
    pub error: Option<String>,
}

/// 「重新整理」：立刻去這個專案設定的信箱收一次信，收完再通知畫面重新載入。
/// 做法是重啟該信箱的背景任務——它連上線後一定先同步一次——並等同步結束的訊號。
#[tauri::command]
pub async fn intake_refresh(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<RefreshResult, String> {
    if rs.active().is_some() {
        return Ok(super::remote::refresh_result());
    }
    let cfg = config::load(&db.pool, &project_id).await;
    let before = store::count_items(&db.pool, &project_id, None).await.map_err(e)?;
    let mut out = RefreshResult { polled: false, ok: true, new_items: 0, error: None };
    if cfg.enabled && !cfg.account_id.is_empty() {
        use tauri::Manager;
        out.polled = true;
        let mut rx = app.state::<crate::mail::manager::MailSyncSignals>().0.subscribe();
        // 先訂閱再重啟，才不會漏掉很快就結束的同步。
        crate::mail::poller::restart_account(&app, &cfg.account_id).await;
        let wait = async {
            loop {
                match rx.recv().await {
                    Ok((id, ok)) if id == cfg.account_id => return Some(ok),
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return None,
                }
            }
        };
        match tokio::time::timeout(std::time::Duration::from_secs(45), wait).await {
            Ok(Some(true)) => {}
            Ok(Some(false)) => {
                out.ok = false;
                out.error = Some("信箱連線或收信失敗，請檢查信箱帳號設定".into());
            }
            _ => {
                out.ok = false;
                out.error = Some("等了 45 秒還沒收完，會在背景繼續收".into());
            }
        }
    }
    out.new_items = store::count_items(&db.pool, &project_id, None).await.map_err(e)? - before;
    changed(&app);
    Ok(out)
}

#[tauri::command]
pub async fn intake_approve(app: AppHandle, db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    remote_or!(rs, api => super::remote::item_action(&api, &id, "approve"));
    let r = store::approve(&db.pool, &id).await.map_err(e)?;
    changed(&app);
    Ok(r)
}

#[tauri::command]
pub async fn intake_reject(app: AppHandle, db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    remote_or!(rs, api => super::remote::item_action(&api, &id, "reject"));
    let r = store::reject(&db.pool, &id).await.map_err(e)?;
    changed(&app);
    Ok(r)
}

#[tauri::command]
pub async fn intake_delete(app: AppHandle, db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    if rs.active().is_some() {
        // 領到這台電腦處理過的題目，附件的文字副本也留在這裡。
        super::office::forget_item(rs.attach_root(), id.clone()).await;
    }
    remote_or!(rs, api => super::remote::item_action(&api, &id, "delete"));
    let r = store::delete_item(&db.pool, &id).await.map_err(e)?;
    if r {
        super::office::forget_item(super::attach::root(), id.clone()).await;
        super::attach::remove_dir(&super::attach::root(), &id);
    }
    changed(&app);
    Ok(r)
}

#[tauri::command]
pub async fn intake_update_draft(app: AppHandle, db: State<'_, IntakeDb>, id: String, draft: String, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    remote_or!(rs, api => super::remote::update_draft(&api, &id, &draft));
    let r = store::update_draft(&db.pool, &id, &draft).await.map_err(e)?;
    changed(&app);
    Ok(r)
}

#[tauri::command]
pub async fn intake_send_reply(app: AppHandle, db: State<'_, IntakeDb>, id: String, force: Option<bool>, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    let force = force == Some(true);
    remote_or!(rs, api => super::remote::send_reply(&api, &id, force));
    let r = if force { runtime::send_reply_forced(&app, &id).await } else { runtime::send_reply(&app, &id).await };
    if let Err(msg) = &r {
        store::set_error(&db.pool, &id, &format!("寄出失敗：{msg}")).await.ok();
        changed(&app);
    }
    r
}

/// 訊息平台（內部系統整合）的所有管理操作；連到 server 時轉給 server（限管理員）。
#[tauri::command]
pub async fn intake_integration(body: serde_json::Value, app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<serde_json::Value, String> {
    remote_or!(rs, api => api.integration_admin(&body));
    super::integration::admin(&app, body).await
}

/// 問題處理可用的第三方 MCP 伺服器清單（定義＋每個 env／header 鍵是否已設定，不含值）。
/// 連 server 時是 server 的清單；本機模式是「設定 → MCP 伺服器」那份。
#[tauri::command]
pub async fn intake_mcp_servers(config: State<'_, Arc<crate::config::ConfigStore>>, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<serde_json::Value>, String> {
    remote_or!(rs, api => api.mcp_servers());
    Ok(super::mcp_inject::local_views(&config.get().mcp_servers))
}

const MCP_LOCAL_HINT: &str = "本機模式請到「設定 → MCP 伺服器」編輯；這裡只在連線到 server 時管理 server 的伺服器清單。";

/// 連 server 時才能用的管理命令：本機模式回提示，避免兩個編輯入口。
fn mcp_admin_api(rs: &RemoteState) -> Result<aiterm_intake_client::api::Api, String> {
    rs.active().ok_or_else(|| MCP_LOCAL_HINT.to_string())
}

/// 新增（`create`＝true）或修改一個 server 上的 MCP 伺服器定義（管理員）。回傳含 `env_set`／`header_set` 的清單形狀。
#[tauri::command]
pub async fn intake_mcp_server_upsert(def: aiterm_intake_core::mcp_servers::McpServerDef, create: bool, rs: State<'_, Arc<RemoteState>>) -> Result<serde_json::Value, String> {
    let api = mcp_admin_api(&rs)?;
    if create {
        api.mcp_server_add(&def).await
    } else {
        let mut patch = serde_json::to_value(&def).unwrap_or_default();
        if let Some(o) = patch.as_object_mut() {
            o.remove("id");
        }
        api.mcp_server_update(&def.id, &patch).await
    }
    .map_err(|e| super::remote::fail(&rs, e))
}

#[tauri::command]
pub async fn intake_mcp_server_remove(id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    mcp_admin_api(&rs)?.mcp_server_remove(&id).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 設定 env／header 的祕密值：鍵名 → 值，空字串＝清除。值只送往 server，不會回傳。
#[tauri::command]
pub async fn intake_mcp_server_secrets(id: String, env: std::collections::BTreeMap<String, String>, header: std::collections::BTreeMap<String, String>, rs: State<'_, Arc<RemoteState>>) -> Result<serde_json::Value, String> {
    mcp_admin_api(&rs)?.mcp_server_set_secrets(&id, &env, &header).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 這個分頁開始接收問題。
#[tauri::command]
pub async fn intake_tab_start(app: AppHandle, rt: State<'_, Arc<IntakeRuntime>>, tab_id: String, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<TabStartInfo, String> {
    // 連到 server 時也能登錄：這個分頁成為該 server 專案的接收端，閒置時自動向 server 領題目。
    let _ = &rs;
    rt.registry.register(&tab_id, &project_id);
    // 讓這個分頁之後啟動的 claude 帶入 aiterm-tools（資料庫工具）。已經在跑的 claude 要重啟才會生效。
    super::mcp_inject::load_selection(&app, &tab_id, &project_id).await;
    let db_tools = super::mcp_inject::sync_tab(&app, &tab_id);
    let claude_running = rt.registry.claude_up(&tab_id);
    changed(&app);
    runtime::tick(&app).await;
    Ok(TabStartInfo { db_tools, claude_running })
}

/// 登記分頁的結果：資料庫工具有沒有帶入、Claude 是不是已經在跑（在跑要重啟才會生效）。
#[derive(Serialize)]
pub struct TabStartInfo {
    pub db_tools: super::mcp_inject::DbTools,
    pub claude_running: bool,
}

/// 這個分頁停止接收；進行中的問題退回 pending。
#[tauri::command]
pub async fn intake_tab_stop(app: AppHandle, db: State<'_, IntakeDb>, rt: State<'_, Arc<IntakeRuntime>>, tab_id: String) -> Result<(), String> {
    super::mcp_inject::unsync_tab(&app, &tab_id);
    if let Some(id) = rt.registry.unregister(&tab_id) {
        // 從 server 領來的題目放回待派送讓別人可以領；本機的題目照舊退回。
        if !super::remote_work::abandon(&app, &id, "", true).await {
            store::fail(&db.pool, &id, "已停止服務台").await.map_err(e)?;
        }
    }
    changed(&app);
    Ok(())
}

#[derive(Serialize)]
pub struct TabDto {
    pub tab_id: String,
    pub project_id: String,
    /// 這個分頁現在能收提問（有 Claude Code 在跑）。false 時畫面提示使用者先啟動 claude。
    pub claude_ready: bool,
}

/// 把這個分頁切換到專案的專案目錄。只在分頁閒置在 shell 提示字元時才送。
/// 路徑從專案設定讀，不接受前端傳來的路徑，避免被拿去在終端機裡執行任意字串。
#[tauri::command]
pub async fn intake_tab_cd(
    reg: State<'_, crate::projects::ProjectRegistry>,
    pty: State<'_, Arc<crate::pty::PtyManager>>,
    tab_id: String,
    project_id: String,
    rs: State<'_, Arc<RemoteState>>,
) -> Result<String, String> {
    local_only(&rs)?;
    let handle = reg.get(&project_id).ok_or("找不到這個專案")?;
    let dir = crate::tasks::repo_check::saved_project_repo(&handle.pool)
        .await
        .map_err(e)?
        .ok_or("這個專案還沒有設定專案目錄（請在 Agent 協作設定）")?;
    if !std::path::Path::new(&dir).is_dir() {
        return Err(format!("專案目錄不存在：{dir}"));
    }
    super::tabcd::cd_tab(&pty, &tab_id, &dir).await?;
    Ok(dir)
}

#[tauri::command]
pub fn intake_tabs(rt: State<'_, Arc<IntakeRuntime>>, pty: State<'_, Arc<crate::pty::PtyManager>>, rs: State<'_, Arc<RemoteState>>) -> Vec<TabDto> {
    let _ = &rs; // 連到 server 時分頁也照常列出：領取的題目就是派給這些分頁
    rt.registry
        .tabs()
        .into_iter()
        .map(|t| TabDto {
            project_id: rt.registry.project_of(&t).unwrap_or_default(),
            claude_ready: runtime::can_type_prompt(&rt.registry, &pty, &t).is_ok(),
            tab_id: t,
        })
        .collect()
}

#[tauri::command]
pub async fn intake_attachments(db: State<'_, IntakeDb>, item_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<store::AttachmentRow>, String> {
    remote_or!(rs, api => super::remote::attachments(&api, &item_id));
    store::list_attachments(&db.pool, &item_id).await.map_err(e)
}

/// 讀出附圖內容，回傳 `data:` URL 給前端顯示。只讀我們自己存放目錄底下的檔案。
#[tauri::command]
pub async fn intake_attachment_data(db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<String, String> {
    remote_or!(rs, api => super::remote::attachment(&api, &id, "data"));
    let row = store::get_attachment(&db.pool, &id).await.map_err(e)?.ok_or("找不到附圖")?;
    data_url(&super::attach::root(), &row)
}

/// 純文字附件（log、txt、json…）的前 64KB，給畫面預覽。只讀我們自己存放目錄底下的檔案。
#[tauri::command]
pub async fn intake_attachment_text(db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<String, String> {
    remote_or!(rs, api => super::remote::attachment(&api, &id, "text"));
    let row = store::get_attachment(&db.pool, &id).await.map_err(e)?.ok_or("找不到附件")?;
    text_preview(&super::attach::root(), &row)
}

// ---- 回覆附件 ----

#[tauri::command]
pub async fn intake_reply_files(db: State<'_, IntakeDb>, item_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<aiterm_intake_core::reply_files::View, String> {
    remote_or!(rs, api => super::remote::reply_files(&api, &item_id));
    let item = store::get_item(&db.pool, &item_id).await.map_err(e)?.ok_or("找不到項目")?;
    aiterm_intake_core::reply_files::view(&db.pool, &item).await.map_err(e)
}

#[tauri::command]
pub async fn intake_reply_file_add(app: AppHandle, db: State<'_, IntakeDb>, item_id: String, name: String, data_base64: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => super::remote::reply_file_add(&api, &item_id, &name, &data_base64));
    aiterm_intake_core::reply_files::add_staff(&db.pool, &super::attach::root(), &item_id, &name, &b64_decode(&data_base64)?).await?;
    changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn intake_reply_file_remove(app: AppHandle, db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => super::remote::reply_file_remove(&api, &id));
    aiterm_intake_core::reply_files::remove_staff(&db.pool, &id).await?;
    changed(&app);
    Ok(())
}

/// 圖片的 `data:` URL（縮圖用）。
#[tauri::command]
pub async fn intake_reply_file_data(db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<String, String> {
    remote_or!(rs, api => super::remote::reply_file_data(&api, &id));
    let f = aiterm_intake_core::reply_files::get(&db.pool, &id).await.map_err(e)?.ok_or("找不到附件")?;
    data_url(&super::attach::root(), &f.as_attachment())
}

pub use aiterm_intake_core::attach::{data_url, text_preview, PREVIEW_BYTES};

#[cfg(test)]
mod conflict_tests {
    use super::*;
    use crate::intake::rules::MatchMode;
    use aiterm_intake_core::ops::resolve_conflicts;
    use sqlx::sqlite::SqlitePoolOptions;

    fn cfg(tag: &str) -> Config {
        Config { enabled: true, account_id: "acc".into(), mode: MatchMode::SubjectTag, tag: tag.into(), ..Config::default() }
    }
    async fn pool() -> sqlx::SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        p
    }

    #[tokio::test]
    async fn a_leftover_unassigned_config_is_switched_off_instead_of_blocking_the_save() {
        let p = pool().await;
        config::save(&p, "", &cfg("[AITerm]")).await.unwrap();
        let projects = vec![("a".to_string(), "專案A".to_string())];
        resolve_conflicts(&p, "a", &cfg("[AITerm]"), &projects).await.expect("舊的未歸屬設定不該擋住新專案");
        assert!(!config::load(&p, "").await.enabled, "衝突的舊設定被停用，否則同一封信會有兩個接收者");
    }

    #[tokio::test]
    async fn a_non_conflicting_leftover_is_left_alone_and_a_real_project_conflict_still_blocks() {
        let p = pool().await;
        config::save(&p, "", &cfg("[Old]")).await.unwrap();
        config::save(&p, "b", &cfg("[Same]")).await.unwrap();
        let projects = vec![("a".to_string(), "專案A".to_string()), ("b".to_string(), "專案B".to_string())];
        resolve_conflicts(&p, "a", &cfg("[New]"), &projects).await.unwrap();
        assert!(config::load(&p, "").await.enabled, "沒有衝突就不動舊設定");
        let err = resolve_conflicts(&p, "a", &cfg("[same]"), &projects).await.unwrap_err();
        assert!(err.contains("專案B") && err.contains("主旨標籤"), "{err}");
        assert!(config::load(&p, "").await.enabled, "被擋下的這次不能順便動到舊設定");
    }
}

#[cfg(test)]
mod adopt_tests {
    use super::*;
    use crate::intake::store::NewItem;
    use sqlx::sqlite::SqlitePoolOptions;

    #[tokio::test]
    async fn adopting_moves_config_senders_items_and_drops_together() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        config::save(&p, "", &Config { enabled: true, tag: "[OLD]".into(), ..Config::default() }).await.unwrap();
        store::upsert_sender(&p, "", &Sender { address: "a@b.co".into(), level: Level::Internal, skip_auth: false }).await.unwrap();
        store::bump_dropped(&p, "", "not_allowed").await.unwrap();
        store::insert_item(&p, NewItem { project_id: "", id: None, source: "email", sender: "a@b.co", level: Level::Internal, subject: "s", body: "b", message_id: "m", status: store::PENDING }).await.unwrap();

        adopt(&p, "proj").await.unwrap();

        assert_eq!(config::load(&p, "proj").await.tag, "[OLD]");
        assert!(config::exists(&p, "proj").await);
        assert_eq!(store::list_senders(&p, "proj").await.unwrap().len(), 1);
        assert!(store::list_senders(&p, "").await.unwrap().is_empty());
        assert_eq!(store::list_items(&p, "proj", None).await.unwrap().len(), 1);
        assert_eq!(store::dropped_counts(&p, "proj").await.unwrap().len(), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &std::path::Path) -> store::AttachmentRow {
        store::AttachmentRow { id: "a".into(), item_id: "i".into(), filename: "f".into(), path: path.to_string_lossy().into(), mime: "image/png".into(), size: 1 }
    }

    #[test]
    fn serves_images_under_the_root_and_refuses_anything_else() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1];
        let inside = root.path().join("i.png");
        std::fs::write(&inside, png).unwrap();
        assert!(data_url(root.path(), &row(&inside)).unwrap().starts_with("data:image/png;base64,"));

        let elsewhere = outside.path().join("secret.png");
        std::fs::write(&elsewhere, png).unwrap();
        assert!(data_url(root.path(), &row(&elsewhere)).is_err(), "資料庫被竄改也不能讀到目錄外的檔案");

        let sneaky = root.path().join("..").join(outside.path().file_name().unwrap()).join("secret.png");
        assert!(data_url(root.path(), &row(&sneaky)).is_err(), "用 .. 繞出去也不行");

        let text = root.path().join("n.png");
        std::fs::write(&text, b"not an image").unwrap();
        assert!(data_url(root.path(), &row(&text)).is_err(), "副檔名是 png 但內容不是圖片");
    }

    #[test]
    fn text_preview_reads_only_text_under_the_root_and_cuts_long_files() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let log = root.path().join("a.log");
        std::fs::write(&log, "ERROR boom\n中文也行\n").unwrap();
        assert_eq!(text_preview(root.path(), &row(&log)).unwrap(), "ERROR boom\n中文也行\n");

        let big = root.path().join("big.log");
        std::fs::write(&big, "x".repeat(PREVIEW_BYTES + 100)).unwrap();
        let t = text_preview(root.path(), &row(&big)).unwrap();
        assert!(t.starts_with("xxx") && t.ends_with("只顯示前 64KB）") && t.len() < PREVIEW_BYTES + 100, "{}", t.len());

        let bin = root.path().join("b.bin");
        std::fs::write(&bin, b"\0\x01\x02binary").unwrap();
        assert!(text_preview(root.path(), &row(&bin)).is_err(), "二進位不預覽");

        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "密碼").unwrap();
        assert!(text_preview(root.path(), &row(&secret)).is_err(), "目錄外的檔案不能讀");
    }
}

/// 專案的程式庫資料夾（相對路徑的起點）；沒設就是 `None`。
async fn repo_base(app: &AppHandle, project_id: &str) -> Option<std::path::PathBuf> {
    use tauri::Manager;
    let h = app.try_state::<crate::projects::ProjectRegistry>().and_then(|r| r.get(project_id))?;
    crate::tasks::formations::repo_path(&h.pool).await.ok().flatten().map(std::path::PathBuf::from)
}

/// 檢查參考資料夾：存不存在、是不是資料夾、Claude Code 讀得到／讀不了的檔案有多少。
/// 相對路徑接在這個專案的程式庫資料夾後面（沒有就對不上）。
#[tauri::command]
pub async fn intake_check_folders(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, paths: Vec<String>, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<super::refs::FolderCheck>, String> {
    remote_or!(rs, api => super::remote::check_folders(&api, &project_id, &paths));
    let base = repo_base(&app, &project_id).await;
    let shared = config::load(&db.pool, &project_id).await.ref_dirs_for(false);
    tauri::async_runtime::spawn_blocking(move || {
        let is_shared = |p: &String| shared.iter().any(|s| s.path == *p);
        paths.iter().map(|p| aiterm_intake_core::office_copies::folder_check(p, base.as_deref(), is_shared(p), Some(&super::office::root()))).collect()
    })
        .await
        .map_err(|e| e.to_string())
}

/// 最近出現、但還沒加入白名單的 LINE 來源（群組／使用者），給設定頁一鍵加入。
#[tauri::command]
pub async fn intake_line_unknown(db: State<'_, IntakeDb>, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<super::line_store::Unknown>, String> {
    remote_or!(rs, api => super::remote::line_unknown(&api));
    super::line_store::list_unknown(&db.pool).await.map_err(e)
}

/// 從「未加入白名單」清單移除一筆（加入白名單後，或使用者選擇忽略）。
#[tauri::command]
pub async fn intake_line_forget_unknown(db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    remote_or!(rs, api => super::remote::forget_unknown(&api, &id));
    super::line_store::forget_unknown(&db.pool, &id.to_lowercase()).await.map_err(e)
}

/// LINE 設定頁要的狀態：憑證是否已設定（憑證本身不外傳）、埠號、伺服器是否在聽。
#[tauri::command]
pub async fn intake_line_status(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<super::line_server::Status, String> {
    remote_or!(rs, api => super::remote::line_status(&api));
    Ok(super::line_server::status(&app).await)
}

/// 儲存 LINE 憑證。空字串代表「不變」（畫面不會回填已存的憑證）。存完重啟 webhook 伺服器。
/// `channel` 沒帶或空字串＝default（舊呼叫端相容）。
#[tauri::command]
pub async fn intake_line_set_credentials(app: AppHandle, secrets: State<'_, Arc<crate::secret::SecretStore>>, channel: Option<String>, channel_secret: String, access_token: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    use aiterm_intake_core::line_channels::{secret_id, token_id};
    let channel = super::line_server::normalize_channel(channel.as_deref().unwrap_or("")).to_string();
    let pairs = [(secret_id(&channel), channel_secret), (token_id(&channel), access_token)];
    if let Some(api) = rs.active() {
        for (id, value) in &pairs {
            let v = value.trim();
            if !v.is_empty() {
                super::remote::set_secret(&api, id, v).await.map_err(|e| super::remote::fail(&rs, e))?;
            }
        }
        return Ok(());
    }
    for (id, value) in &pairs {
        let v = value.trim();
        if !v.is_empty() {
            secrets.set(id, v).map_err(|e| e.to_string())?;
        }
    }
    super::line_server::restart(&app).await;
    Ok(())
}

#[tauri::command]
pub async fn intake_line_clear_credentials(app: AppHandle, secrets: State<'_, Arc<crate::secret::SecretStore>>, channel: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    use aiterm_intake_core::line_channels::{secret_id, token_id};
    let channel = super::line_server::normalize_channel(channel.as_deref().unwrap_or("")).to_string();
    let ids = [secret_id(&channel), token_id(&channel)];
    if let Some(api) = rs.active() {
        for id in &ids {
            super::remote::clear_secret(&api, id).await.map_err(|e| super::remote::fail(&rs, e))?;
        }
        return Ok(());
    }
    for id in &ids {
        secrets.delete(id).map_err(|e| e.to_string())?;
    }
    super::line_server::restart(&app).await;
    Ok(())
}

/// 所有 LINE 頻道的狀態（不含憑證）。
#[tauri::command]
pub async fn intake_line_channels(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<aiterm_intake_core::line_channels::ChannelStatus>, String> {
    remote_or!(rs, api => api.line_channels());
    Ok(super::line_server::channel_statuses(&app).await)
}

#[tauri::command]
pub async fn intake_line_channel_add(app: AppHandle, db: State<'_, IntakeDb>, id: String, name: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => api.line_channel_add(&id, &name));
    aiterm_intake_core::line_channels::add(&db.pool, &id, &name).await?;
    super::line_server::restart(&app).await;
    changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn intake_line_channel_rename(app: AppHandle, db: State<'_, IntakeDb>, id: String, name: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => api.line_channel_patch(&id, Some(&name), None));
    aiterm_intake_core::line_channels::rename(&db.pool, &id, &name).await?;
    changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn intake_line_channel_set_enabled(app: AppHandle, db: State<'_, IntakeDb>, id: String, enabled: bool, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => api.line_channel_patch(&id, None, Some(enabled)));
    aiterm_intake_core::line_channels::set_enabled(&db.pool, &id, enabled).await?;
    super::line_server::restart(&app).await;
    changed(&app);
    Ok(())
}

/// 刪除頻道；仍有專案接著它就拒絕並列出專案名稱。
#[tauri::command]
pub async fn intake_line_channel_remove(app: AppHandle, db: State<'_, IntakeDb>, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => api.line_channel_remove(&id));
    let using: Vec<String> = super::all_configs(&app, &db.pool).await.into_iter().filter(|(_, _, c)| aiterm_intake_core::line_channels::channel_of(c) == id).map(|(_, name, _)| name).collect();
    aiterm_intake_core::line_channels::remove(&db.pool, &id, &using).await?;
    super::line_server::restart(&app).await;
    changed(&app);
    Ok(())
}

/// 用該頻道的 token 測試憑證；不回傳 token。
#[tauri::command]
pub async fn intake_line_test_credentials(app: AppHandle, channel: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<super::line_server::TestResult, String> {
    let channel = super::line_server::normalize_channel(channel.as_deref().unwrap_or("")).to_string();
    if let Some(api) = rs.active() {
        return api.line_channel_test(&channel).await.map(|(ok, message)| super::line_server::TestResult { ok, message }).map_err(|e| super::remote::fail(&rs, e));
    }
    Ok(super::line_server::test_credentials(&app, &channel).await)
}

/// 測試該頻道的圖片回覆：從公開網址抓一張臨時小圖，確認 LINE 抓得到。不發任何訊息。
#[tauri::command]
pub async fn intake_line_image_test(app: AppHandle, db: State<'_, IntakeDb>, channel: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<super::line_server::TestResult, String> {
    let channel = super::line_server::normalize_channel(channel.as_deref().unwrap_or("")).to_string();
    if let Some(api) = rs.active() {
        return api.line_image_test(&channel).await.map(|(ok, message)| super::line_server::TestResult { ok, message }).map_err(|e| super::remote::fail(&rs, e));
    }
    Ok(super::line_server::test_images(&app, &db.pool, &channel).await)
}

// ───────── Teams 機器人 ─────────

/// Teams 設定頁要的狀態：憑證是否已設定（client secret 本身不外傳）、訊息端點網址、監聽與最近入站／驗證失敗。
#[tauri::command]
pub async fn intake_teams_status(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<aiterm_intake_core::teams_server::TeamsStatus, String> {
    remote_or!(rs, api => api.teams_status());
    Ok(super::teams::status(&app).await)
}

/// Teams Bot 清單與各自的狀態（憑證是否已設定、是否在聽；client secret 不外傳）。
#[tauri::command]
pub async fn intake_teams_bots(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<aiterm_intake_core::teams_server::BotStatus>, String> {
    super::teams::bots(&app, &rs, &*super::teams::secrets(&app)).await
}

#[tauri::command]
pub async fn intake_teams_bot_add(app: AppHandle, id: String, name: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    super::teams::bot_add(&app, &rs, &id, &name).await?;
    changed(&app);
    Ok(())
}

/// 改名與（或）啟用／停用；沒給的欄位不變。
#[tauri::command]
pub async fn intake_teams_bot_rename_enable(app: AppHandle, id: String, name: Option<String>, enabled: Option<bool>, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    super::teams::bot_rename_enable(&app, &rs, &id, name.as_deref(), enabled).await?;
    changed(&app);
    Ok(())
}

/// 記住步驟 3 的安裝包名稱與說明（產生安裝包時呼叫）；`bot` 沒給＝default。連 server 時只有管理員存得進去。
#[tauri::command]
pub async fn intake_teams_bot_package(app: AppHandle, bot: Option<String>, name: String, description: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    super::teams::bot_set_package(&app, &rs, bot.as_deref(), &name, &description).await?;
    changed(&app);
    Ok(())
}

/// 刪除 Bot：default 不可刪；仍有專案接著就拒絕並列出專案名稱。
#[tauri::command]
pub async fn intake_teams_bot_remove(app: AppHandle, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    super::teams::bot_remove(&app, &rs, &*super::teams::secrets(&app), &id).await?;
    changed(&app);
    Ok(())
}

/// 儲存 Teams 憑證：App ID／租戶 ID／公開網址進設定，client secret 進鑰匙圈（`secret` 空字串＝不變）。存完重啟監聽。
/// `bot` 沒給或空字串＝default（舊呼叫端相容）。
#[tauri::command]
pub async fn intake_teams_set_credentials(app: AppHandle, bot: Option<String>, app_id: String, tenant_id: String, secret: String, public_url: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    let c = aiterm_intake_core::teams_server::Credentials { app_id, tenant_id, secret, public_url };
    super::teams::set_credentials(&app, &rs, &*super::teams::secrets(&app), bot.as_deref(), &c).await?;
    changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn intake_teams_clear_credentials(app: AppHandle, bot: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    super::teams::clear_credentials(&app, &rs, &*super::teams::secrets(&app), bot.as_deref()).await?;
    changed(&app);
    Ok(())
}

/// 用 client credentials 取一次 token（不送訊息）。
#[tauri::command]
pub async fn intake_teams_test(app: AppHandle, bot: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<aiterm_intake_core::teams_server::TestResult, String> {
    super::teams::test(&app, &rs, bot.as_deref()).await
}

/// 核准卡片設定要的清單：這個專案的 Bot 見過的頻道與人、最近一次送卡的問題。連 server 時讀 server 的。
#[tauri::command]
pub async fn intake_teams_directory(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<aiterm_intake_core::approvals::DirectoryView, String> {
    remote_or!(rs, api => api.teams_directory(&project_id));
    aiterm_intake_core::approvals::directory_view(&db.pool, &project_id, Some(&super::approvals::Apis(app.clone()))).await.map_err(e)
}

/// 「從 Teams 團隊加入」白名單用的成員清單。連 server 時讀 server 的。
#[tauri::command]
pub async fn intake_teams_members(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<aiterm_intake_core::teams_members::Team>, String> {
    remote_or!(rs, api => api.teams_members(&project_id));
    let cands: Vec<_> = super::all_configs(&app, &db.pool).await.into_iter().map(|(id, name, cfg)| super::telegram_source::Candidate { id, name, cfg }).collect();
    aiterm_intake_core::teams_members::view(&db.pool, &project_id, &cands, &super::approvals::Apis(app.clone())).await.map_err(e)
}

/// 最近傳訊、但還沒加入白名單的 Teams 使用者（每筆帶 `bot`；加入白名單走既有的白名單命令，位址 `teams:<id>`）。

#[tauri::command]
pub async fn intake_teams_unknown(db: State<'_, IntakeDb>, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<aiterm_intake_core::teams_store::TeamsUnknown>, String> {
    remote_or!(rs, api => api.teams_unknown());
    aiterm_intake_core::teams_store::list_unknown(&db.pool).await.map_err(e)
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s.trim().as_bytes()).map_err(|_| "檔案內容不是有效的 base64".to_string())
}

fn mode_str(m: aiterm_intake_core::sender_io::Mode) -> &'static str {
    match m {
        aiterm_intake_core::sender_io::Mode::Merge => "merge",
        aiterm_intake_core::sender_io::Mode::Replace => "replace",
    }
}

/// 匯出專案白名單；回傳檔案內容的 base64（前端用存檔對話框選位置後寫檔）。
#[tauri::command]
pub async fn intake_senders_export(db: State<'_, IntakeDb>, project_id: String, format: aiterm_intake_core::sender_io::Format, rs: State<'_, Arc<RemoteState>>) -> Result<String, String> {
    use base64::Engine;
    let fmt = if format == aiterm_intake_core::sender_io::Format::Json { "json" } else { "csv" };
    remote_or!(rs, api => api.senders_export(&project_id, fmt));
    let bytes = aiterm_intake_core::sender_io::export(&db.pool, &project_id, format).await?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// 預覽匯入白名單（不寫入）。
#[tauri::command]
pub async fn intake_senders_import_preview(db: State<'_, IntakeDb>, project_id: String, data_base64: String, mode: aiterm_intake_core::sender_io::Mode, rs: State<'_, Arc<RemoteState>>) -> Result<aiterm_intake_core::sender_io::Preview, String> {
    remote_or!(rs, api => async { api.senders_import_preview(&project_id, &data_base64, mode_str(mode)).await.and_then(|v| serde_json::from_value(v).map_err(|e| aiterm_intake_client::ClientError::Server(e.to_string()))) });
    aiterm_intake_core::sender_io::preview(&db.pool, &project_id, &b64_decode(&data_base64)?, mode).await
}

#[derive(Serialize)]
pub struct ImportApplied {
    pub preview: aiterm_intake_core::sender_io::Preview,
    pub released: usize,
}

/// 套用匯入白名單；新增的位址之前被暫存的訊息一併補開成項目。
#[tauri::command]
pub async fn intake_senders_import_apply(app: AppHandle, db: State<'_, IntakeDb>, project_id: String, data_base64: String, mode: aiterm_intake_core::sender_io::Mode, allow_loosen: bool, rs: State<'_, Arc<RemoteState>>) -> Result<ImportApplied, String> {
    remote_or!(rs, api => async {
        let v = api.senders_import_apply(&project_id, &data_base64, mode_str(mode), allow_loosen).await?;
        let preview = serde_json::from_value(v["preview"].clone()).map_err(|e| aiterm_intake_client::ClientError::Server(e.to_string()))?;
        Ok(ImportApplied { preview, released: v["released"].as_u64().unwrap_or(0) as usize })
    });
    let (preview, released) = aiterm_intake_core::sender_io::apply_and_release(&db.pool, &project_id, &b64_decode(&data_base64)?, mode, allow_loosen, &super::attach::root()).await?;
    if released > 0 || !preview.added.is_empty() || !preview.updated.is_empty() || !preview.removed.is_empty() {
        changed(&app);
    }
    Ok(ImportApplied { preview, released })
}

/// 各位址目前暫存幾則（設定頁「未加入」清單顯示用）。
#[tauri::command]
pub async fn intake_held_counts(db: State<'_, IntakeDb>, rs: State<'_, Arc<RemoteState>>) -> Result<std::collections::HashMap<String, i64>, String> {
    remote_or!(rs, api => api.held_counts());
    Ok(aiterm_intake_core::held::counts(&db.pool).await.map_err(e)?.into_iter().collect())
}

/// 清掉暫存的白名單外訊息：給位址只清那一位，不給就全清。回傳刪除則數。
#[tauri::command]
pub async fn intake_held_clear(db: State<'_, IntakeDb>, address: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<u64, String> {
    remote_or!(rs, api => api.held_clear(address.as_deref()));
    let address = address.map(|a| aiterm_intake_core::rules::normalize(&a));
    aiterm_intake_core::held::clear(&db.pool, address.as_deref()).await.map_err(e)
}

#[tauri::command]
pub async fn intake_teams_forget_unknown(app: AppHandle, address: String, bot: Option<String>, rs: State<'_, Arc<RemoteState>>) -> Result<bool, String> {
    let r = super::teams::forget_unknown(&app, &rs, &address, bot.as_deref()).await?;
    changed(&app);
    Ok(r)
}

/// Teams 應用程式安裝包（zip 位元組；前端用存檔對話框存檔）。`bot` 沒給＝default。
#[tauri::command]
pub async fn intake_teams_manifest(app: AppHandle, bot: Option<String>, name_short: String, name_full: String, description: String, icon: Option<Vec<u8>>, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<u8>, String> {
    super::teams::manifest(&app, &rs, bot.as_deref(), &name_short, &name_full, &description, icon.as_deref()).await
}

// ───────── Teams 頻道 → 知識庫定期同步（核心：aiterm_intake_core::teams_sync）─────────
// 本機走 `super::teams_sync`（鑰匙圈＋App data 的 teams-kb）；連 server 時操作 server 的同步（管理員才能改）。

use aiterm_intake_core::teams_sync as tsync;

fn sync_host(app: &AppHandle) -> Result<tsync::Host, String> {
    super::teams_sync::host(app)
}

#[tauri::command]
pub async fn intake_teams_sync_status(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<tsync::SyncStatus, String> {
    remote_or!(rs, api => api.teams_sync_status());
    Ok(tsync::status(&sync_host(&app)?, super::teams_sync::now()).await)
}

/// 存租用戶／client id／是否要附件權限。租用戶或 client id 改了會登出。
#[tauri::command]
pub async fn intake_teams_sync_set_config(app: AppHandle, config: tsync::SyncConfig, rs: State<'_, Arc<RemoteState>>) -> Result<tsync::SyncConfig, String> {
    remote_or!(rs, api => api.teams_sync_set_config(&config));
    tsync::save_config(&sync_host(&app)?, config).await.map_err(super::teams_sync::err)
}

/// 開始裝置代碼登入：回傳代碼與網址（device_code 不外傳），背景輪詢；進度看 `intake_teams_sync_login_status`。
#[tauri::command]
pub async fn intake_teams_sync_login_start(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<tsync::DeviceStart, String> {
    remote_or!(rs, api => api.teams_sync_login_start());
    tsync::start_login(&sync_host(&app)?).await.map_err(super::teams_sync::err)
}

#[tauri::command]
pub async fn intake_teams_sync_login_status(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<tsync::LoginStatus, String> {
    remote_or!(rs, api => api.teams_sync_login_status());
    Ok(tsync::login_status(&sync_host(&app)?, super::teams_sync::now()).await)
}

#[tauri::command]
pub async fn intake_teams_sync_logout(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => api.teams_sync_logout());
    tsync::logout(&sync_host(&app)?).await.map_err(super::teams_sync::err)
}

#[tauri::command]
pub async fn intake_teams_sync_channels(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<tsync::TeamChoice>, String> {
    remote_or!(rs, api => api.teams_sync_channels());
    tsync::list_channels(&sync_host(&app)?).await.map_err(super::teams_sync::err)
}

#[tauri::command]
pub async fn intake_teams_sync_sources(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<Vec<tsync::SourceView>, String> {
    remote_or!(rs, api => api.teams_sync_sources());
    Ok(tsync::status(&sync_host(&app)?, super::teams_sync::now()).await.sources)
}

/// 新增（`id` 空）或更新來源；間隔 0＝預設 6 小時，低於 15 分鐘拒絕。
#[tauri::command]
pub async fn intake_teams_sync_put_source(app: AppHandle, source: tsync::Source, rs: State<'_, Arc<RemoteState>>) -> Result<tsync::Source, String> {
    remote_or!(rs, api => api.teams_sync_put_source(&source));
    tsync::upsert_source(&sync_host(&app)?, source).await.map_err(super::teams_sync::err)
}

/// 刪來源設定與執行紀錄；已輸出的 Markdown 保留。
#[tauri::command]
pub async fn intake_teams_sync_delete_source(app: AppHandle, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => api.teams_sync_delete_source(&id));
    tsync::delete_source(&sync_host(&app)?, &id).await.map_err(super::teams_sync::err)
}

/// 立即同步（背景執行，結果看狀態）。同資料夾正在同步或未登入時回錯誤。
#[tauri::command]
pub async fn intake_teams_sync_run(app: AppHandle, id: String, rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    remote_or!(rs, api => api.teams_sync_run(&id));
    tsync::spawn_run(&sync_host(&app)?, &id).await.map_err(super::teams_sync::err)
}

/// 把來源的輸出資料夾加進專案的參考資料夾（`internal`＝僅內部那組）。
#[tauri::command]
pub async fn intake_teams_sync_attach(app: AppHandle, id: String, project_id: String, internal: bool, rs: State<'_, Arc<RemoteState>>) -> Result<tsync::AttachResult, String> {
    remote_or!(rs, api => api.teams_sync_attach(&id, &project_id, internal));
    super::teams_sync::attach(&app, &id, &tsync::AttachRequest { project_id, internal }).await
}

// ───────── LINE 群組 → 知識庫資料夾匯出（核心：aiterm_intake_core::line_export）─────────
// 本機走 `super::line_export`（App data 的 line-kb）；連 server 時操作 server 的匯出（管理員才能改）。
use aiterm_intake_core::line_export as lexp;

#[tauri::command]
pub async fn intake_line_export_status(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<lexp::ExportStatus, String> {
    remote_or!(rs, api => api.line_export_status());
    Ok(lexp::status(&super::line_export::host(&app)?).await)
}

#[tauri::command]
pub async fn intake_line_export_set_config(app: AppHandle, config: lexp::ExportConfig, rs: State<'_, Arc<RemoteState>>) -> Result<lexp::ExportConfig, String> {
    remote_or!(rs, api => api.line_export_set_config(&config));
    lexp::save_config(&super::line_export::host(&app)?, config).await.map_err(super::line_export::err)
}

/// 立即匯出（等跑完才回）。
#[tauri::command]
pub async fn intake_line_export_run(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<lexp::ExportRun, String> {
    remote_or!(rs, api => api.line_export_run());
    lexp::run(&super::line_export::host(&app)?, super::line_export::now()).await.map_err(super::line_export::err)
}

/// 把輸出資料夾加進專案的參考資料夾（`internal`＝僅內部那組）。
#[tauri::command]
pub async fn intake_line_export_attach(app: AppHandle, project_id: String, internal: bool, rs: State<'_, Arc<RemoteState>>) -> Result<lexp::AttachResult, String> {
    remote_or!(rs, api => api.line_export_attach(&project_id, internal));
    super::line_export::attach(&app, &lexp::AttachRequest { project_id, internal }).await
}

/// 匯入 LINE「儲存聊天」文字檔（前端讀檔後把內容送來）。
#[tauri::command]
pub async fn intake_line_export_import(app: AppHandle, chat: String, text: String, rs: State<'_, Arc<RemoteState>>) -> Result<aiterm_intake_core::line_import::ImportResult, String> {
    remote_or!(rs, api => api.line_export_import(&chat, &text));
    aiterm_intake_core::line_import::import_text(&super::line_export::host(&app)?, &chat, &text).await.map_err(super::line_export::err)
}

// ───────── 服務台問答 → 知識庫資料夾匯出（核心：aiterm_intake_core::qa_export）─────────
// 本機走 `super::qa_export`（App data 的 qa-kb）；連 server 時操作 server 的匯出（管理員才能改）。
use aiterm_intake_core::qa_export as qexp;

#[tauri::command]
pub async fn intake_qa_export_status(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<qexp::ExportStatus, String> {
    remote_or!(rs, api => api.qa_export_status());
    Ok(qexp::status(&super::qa_export::host(&app)?).await)
}

#[tauri::command]
pub async fn intake_qa_export_set_config(app: AppHandle, config: qexp::ExportConfig, rs: State<'_, Arc<RemoteState>>) -> Result<qexp::ExportConfig, String> {
    remote_or!(rs, api => api.qa_export_set_config(&config));
    qexp::save_config(&super::qa_export::host(&app)?, config).await.map_err(super::qa_export::err)
}

/// 立即匯出（等跑完才回）。
#[tauri::command]
pub async fn intake_qa_export_run(app: AppHandle, rs: State<'_, Arc<RemoteState>>) -> Result<qexp::ExportRun, String> {
    remote_or!(rs, api => api.qa_export_run());
    qexp::run(&super::qa_export::host(&app)?, super::qa_export::now()).await.map_err(super::qa_export::err)
}

/// 把這個專案自己的問答資料夾加進它的參考資料夾（`internal`＝僅內部那組）。
#[tauri::command]
pub async fn intake_qa_export_attach(app: AppHandle, project_id: String, internal: bool, rs: State<'_, Arc<RemoteState>>) -> Result<qexp::AttachResult, String> {
    remote_or!(rs, api => api.qa_export_attach(&project_id, internal));
    super::qa_export::attach(&app, &qexp::AttachRequest { project_id, internal }).await
}

// ───────── 連到 server（Client 模式）─────────

#[tauri::command]
pub fn intake_remote_status(rs: State<'_, Arc<RemoteState>>) -> super::remote::RemoteStatus {
    rs.status()
}

/// 用邀請碼配對並連到 server；成功後本機的收訊與派送停止。
#[tauri::command]
pub async fn intake_remote_pair(app: AppHandle, addr: String, code: String) -> Result<super::remote::RemoteStatus, String> {
    super::remote::connect(&app, &addr, &code).await
}

/// 中斷連線並切回本機。
#[tauri::command]
pub async fn intake_remote_disconnect(app: AppHandle) -> Result<(), String> {
    super::remote::disconnect(&app).await
}

/// 已記錄的 server 清單（每組有自己的 token；目前連著的標 active）。
#[tauri::command]
pub async fn intake_remote_connections(app: AppHandle) -> Vec<super::conn_store::ConnView> {
    super::remote::connections(&app).await
}

/// 切換到已記錄的另一組 server，不用再輸入邀請碼；有領來的工作在處理時會被擋下。對方連不上時回傳 `UNREACHABLE:原因`，`force` 為真才硬切。
#[tauri::command]
pub async fn intake_remote_switch(app: AppHandle, id: String, force: Option<bool>) -> Result<super::remote::RemoteStatus, String> {
    super::remote::switch(&app, &id, force.unwrap_or(false)).await
}

/// 從記錄刪掉一組（連同它的 token）。
#[tauri::command]
pub async fn intake_remote_forget(app: AppHandle, id: String) -> Result<(), String> {
    super::remote::forget(&app, &id).await
}

/// server 目前的寄信帳號（要先連到 server）。
#[tauri::command]
pub async fn intake_server_mail_status(rs: State<'_, Arc<RemoteState>>) -> Result<super::remote::ServerMail, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::mail_status(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 把 AITerm 裡某個郵件帳號的 SMTP 設定與密碼套用到 server（管理員）。
#[tauri::command]
pub async fn intake_server_mail_apply(app: AppHandle, rs: State<'_, Arc<RemoteState>>, account_id: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let (account, password) = super::runtime::mail_creds(&app, &account_id)?;
    let settings = super::remote::ServerMailSettings { smtp_host: account.smtp_host.clone(), smtp_port: account.smtp_port, imap_host: account.imap_host.clone(), imap_port: account.imap_port, username: account.username.clone(), from: account.email.clone() };
    super::remote::mail_apply(&api, &settings, &password).await.map_err(|e| super::remote::fail(&rs, e))
}

/// server 目前的 AI 設定（要先連到 server）。
#[tauri::command]
pub async fn intake_server_ai_status(rs: State<'_, Arc<RemoteState>>) -> Result<super::remote::ServerAi, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::ai_status(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 設定 server 的 AI 供應商、模型與金鑰（管理員）。金鑰空字串＝不變。
#[tauri::command]
pub async fn intake_server_ai_apply(rs: State<'_, Arc<RemoteState>>, provider: String, model: String, base_url: String, api_key: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let settings = super::remote::ServerAiSettings { provider, model, base_url };
    super::remote::ai_apply(&api, &settings, &api_key).await.map_err(|e| super::remote::fail(&rs, e))
}

/// server 自動處理題目的執行器設定與 claude 可用狀態（要先連到 server）。
#[tauri::command]
pub async fn intake_server_runner_status(rs: State<'_, Arc<RemoteState>>) -> Result<super::remote::ServerRunner, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::runner_status(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 設定 server 的執行器（管理員）；回傳存好後的設定與重新檢查的 claude 狀態。
#[tauri::command]
pub async fn intake_server_runner_apply(rs: State<'_, Arc<RemoteState>>, claude_path: String, max_concurrent: usize, timeout_secs: u64, max_turns: u32) -> Result<super::remote::ServerRunner, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let s = super::remote::ServerRunnerSettings { claude_path, max_concurrent, timeout_secs, max_turns };
    super::remote::runner_apply(&api, &s).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 核准（合併進專案）或駁回 server 自動處理的改動（管理員）。
#[tauri::command]
pub async fn intake_remote_merge(rs: State<'_, Arc<RemoteState>>, item_id: String, approve: bool) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::merge_item(&api, &item_id, approve).await.map_err(|e| super::remote::fail(&rs, e))
}

/// server 的紀錄保留天數（要先連到 server）。舊版 server 不支援時是 None。
#[tauri::command]
pub async fn intake_server_retention_status(rs: State<'_, Arc<RemoteState>>) -> Result<Option<aiterm_intake_core::api::Retention>, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::retention_status(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 改 server 的紀錄保留天數（管理員）；0＝永久保留。
#[tauri::command]
pub async fn intake_server_retention_apply(rs: State<'_, Arc<RemoteState>>, audit_days: i64, system_days: i64) -> Result<aiterm_intake_core::api::Retention, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::retention_apply(&api, aiterm_intake_core::api::Retention { audit_days, system_days }).await.map_err(|e| super::remote::fail(&rs, e))
}

/// server 的 Telegram 狀態（要先連到 server）。
#[tauri::command]
pub async fn intake_server_telegram_status(rs: State<'_, Arc<RemoteState>>) -> Result<super::remote::ServerTelegram, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::telegram_status(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 設定 server 的 Telegram 機器人（管理員）。金鑰空字串＝不變。
#[tauri::command]
pub async fn intake_server_telegram_apply(rs: State<'_, Arc<RemoteState>>, owner_chat_id: String, bot_token: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::telegram_apply(&api, &owner_chat_id, &bot_token).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 新增 server 專案（管理員）。
#[tauri::command]
pub async fn intake_server_project_create(rs: State<'_, Arc<RemoteState>>, name: String, work_dir: String) -> Result<super::remote::ServerProjectRow, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::project_create(&api, name.trim(), &work_dir).await.map_err(|e| super::remote::fail(&rs, e))
}

#[tauri::command]
pub async fn intake_server_project_rename(rs: State<'_, Arc<RemoteState>>, project_id: String, name: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::project_rename(&api, &project_id, name.trim()).await.map_err(|e| super::remote::fail(&rs, e))
}

#[tauri::command]
pub async fn intake_server_project_work_dir(rs: State<'_, Arc<RemoteState>>, project_id: String) -> Result<String, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::project_work_dir(&api, &project_id).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 設定既有專案的工作資料夾（管理員）。回傳存好了但還不能讓 Agent 開工的原因。
#[tauri::command]
pub async fn intake_server_project_set_work_dir(rs: State<'_, Arc<RemoteState>>, project_id: String, work_dir: String) -> Result<Option<String>, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::project_set_work_dir(&api, &project_id, &work_dir).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 刪除 server 專案：該專案的題目一併消失，畫面要先確認。
#[tauri::command]
pub async fn intake_server_project_delete(rs: State<'_, Arc<RemoteState>>, project_id: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::project_delete(&api, &project_id).await.map_err(|e| super::remote::fail(&rs, e))
}

#[tauri::command]
pub async fn intake_server_members(rs: State<'_, Arc<RemoteState>>) -> Result<Vec<super::remote::ServerMember>, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::members_list(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 發邀請碼；回傳時一併帶上目前連線的位址，新成員在「連線」輸入這兩樣。
#[derive(serde::Serialize)]
pub struct MemberInviteView {
    pub code: String,
    pub expires_at: i64,
    pub address: String,
}

#[tauri::command]
pub async fn intake_server_member_invite(rs: State<'_, Arc<RemoteState>>, name: String, role: String) -> Result<MemberInviteView, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let inv = super::remote::member_invite(&api, name.trim(), &role).await.map_err(|e| super::remote::fail(&rs, e))?;
    Ok(MemberInviteView { code: inv.code, expires_at: inv.expires_at, address: rs.status().addr })
}

#[tauri::command]
pub async fn intake_server_member_revoke(rs: State<'_, Arc<RemoteState>>, id: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::member_revoke(&api, &id).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 開 Telegram 聊天室偵測窗（5 分鐘）：之後對機器人傳訊息的聊天室會出現在清單。
#[tauri::command]
pub async fn intake_server_telegram_detect(rs: State<'_, Arc<RemoteState>>) -> Result<super::remote::ServerTelegramChats, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::telegram_detect(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

#[tauri::command]
pub async fn intake_server_telegram_chats(rs: State<'_, Arc<RemoteState>>) -> Result<super::remote::ServerTelegramChats, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::telegram_chats(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 問 server 的供應商有哪些模型（可用畫面上還沒儲存的值）。
#[tauri::command]
pub async fn intake_server_ai_models(rs: State<'_, Arc<RemoteState>>, provider: String, base_url: String, api_key: String) -> Result<Vec<String>, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let settings = super::remote::ServerAiSettings { provider, model: String::new(), base_url };
    super::remote::ai_models(&api, &settings, &api_key).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 測試 server 的 AI 連線（可用畫面上還沒儲存的值）。
#[tauri::command]
pub async fn intake_server_ai_test(rs: State<'_, Arc<RemoteState>>, provider: String, model: String, base_url: String, api_key: String) -> Result<super::remote::ServerAiTest, String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let settings = super::remote::ServerAiSettings { provider, model, base_url };
    super::remote::ai_test(&api, &settings, &api_key).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 為 server 登入 Claude 訂閱：開瀏覽器走授權，之後請使用者貼回授權碼（`intake_server_ai_login_complete`）。
/// 回傳授權網址，瀏覽器沒自動開時畫面可以讓使用者自己開。
#[tauri::command]
pub async fn intake_server_ai_login_start(rs: State<'_, Arc<RemoteState>>, pending: State<'_, ServerAiLogin>, provider: String) -> Result<String, String> {
    rs.active().ok_or("尚未連到 server")?;
    if provider != "anthropic_oauth" {
        return Err("這個供應商不用訂閱登入".into());
    }
    let pkce = aiterm_ai_oauth::anthropic::Pkce::new();
    let url = aiterm_ai_oauth::anthropic::auth_url(&pkce);
    *pending.0.lock().await = Some(pkce);
    crate::commands::provider::open_browser(&url);
    Ok(url)
}

/// 完成為 server 登入：用貼回的授權碼換憑證，**只交給 server，不存進這台電腦的鑰匙圈**
/// （這台電腦自己的登入是另一組憑證，互不影響）。
#[tauri::command]
pub async fn intake_server_ai_login_complete(rs: State<'_, Arc<RemoteState>>, pending: State<'_, ServerAiLogin>, provider: String, code_and_state: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let (code, state) = aiterm_ai_oauth::anthropic::parse_pasted(&code_and_state)?;
    let pkce = pending.0.lock().await.take().ok_or("沒有進行中的登入：請先按「為 server 登入」")?;
    if pkce.state != state {
        return Err("授權碼與這次登入不符（可能已過期或貼錯）：請重新按「為 server 登入」".into());
    }
    let tokens = aiterm_ai_oauth::anthropic::exchange(&Default::default(), &code, &state, &pkce.verifier).await?;
    let refresh = tokens.refresh.ok_or("供應商沒有回傳續期憑證，無法交給 server")?;
    let login = super::ai_login::Login { access: tokens.access, refresh, expires_in: tokens.expires_in, account_id: None, project_id: None };
    super::remote::ai_login_upload(&api, &provider, &login).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 為 server 登入 ChatGPT／Gemini 訂閱：開瀏覽器授權，本機收下回呼、換成憑證後只交給 server。
/// 會等到使用者在瀏覽器完成（最久 2 分鐘）才回傳。
#[tauri::command]
pub async fn intake_server_ai_login_browser(rs: State<'_, Arc<RemoteState>>, provider: String) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    let open = |url: &str| crate::commands::provider::open_browser(url);
    let login = match provider.as_str() {
        "codex_oauth" => super::ai_login::login_codex(open).await?,
        "antigravity_oauth" => super::ai_login::login_google(open).await?,
        _ => return Err("這個供應商不是用瀏覽器回呼登入".into()),
    };
    super::remote::ai_login_upload(&api, &provider, &login).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 登出 server 的 AI 訂閱（刪除 server 上的憑證）。
#[tauri::command]
pub async fn intake_server_ai_logout(rs: State<'_, Arc<RemoteState>>) -> Result<(), String> {
    let api = rs.active().ok_or("尚未連到 server")?;
    super::remote::ai_logout(&api).await.map_err(|e| super::remote::fail(&rs, e))
}

/// 為 server 登入進行到一半的 PKCE 資料（只存記憶體）。
#[derive(Default)]
pub struct ServerAiLogin(pub tokio::sync::Mutex<Option<aiterm_ai_oauth::anthropic::Pkce>>);

/// 這位成員為某個 server 專案設定的「我電腦上的專案」（要處理卡片時用哪個本機專案：影子卡片放在那裡、在它的資料夾執行）。
#[tauri::command]
pub async fn intake_board_map_get(db: State<'_, IntakeDb>, server_project_id: String) -> Result<Option<super::board_work::BoardMap>, String> {
    Ok(super::board_work::load_map(&db.pool, &server_project_id).await)
}

#[tauri::command]
pub async fn intake_board_map_set(db: State<'_, IntakeDb>, reg: State<'_, crate::projects::ProjectRegistry>, server_project_id: String, board_project_id: String) -> Result<(), String> {
    super::board_work::save_map(&db.pool, &reg, &server_project_id, &board_project_id).await
}

/// 領取 server 看板上的一張待派送卡片，在自己電腦處理。
#[tauri::command]
pub async fn intake_board_claim(app: AppHandle, card_id: String) -> Result<(), String> {
    super::board_work::claim(&app, &card_id).await
}

/// 不做了：把領取的卡片放回 server。
#[tauri::command]
pub async fn intake_board_release(app: AppHandle, card_id: String) -> Result<(), String> {
    super::board_work::release(&app, &card_id).await
}

/// 這台電腦上、某個 server 專案的參考資料夾（領取處理時帶給 Claude Code；只存在本機）。
#[tauri::command]
pub async fn intake_remote_refs_get(db: State<'_, IntakeDb>, project_id: String) -> Result<aiterm_intake_core::config::RefFolders, String> {
    Ok(super::remote_work::load_local_refs(&db.pool, &project_id).await)
}

#[tauri::command]
pub async fn intake_remote_refs_set(db: State<'_, IntakeDb>, project_id: String, shared: Vec<String>, internal: Vec<String>) -> Result<aiterm_intake_core::config::RefFolders, String> {
    let saved = super::remote_work::save_local_refs(&db.pool, &project_id, &aiterm_intake_core::config::RefFolders { shared, internal }).await?;
    super::office::warm(Config { reference_folders: saved.clone(), ..Config::default() }.ref_dirs_for(true), None);
    Ok(saved)
}

/// 手動「我來處理」：領 server 上這一題，派進你「收集中」且閒置的分頁。
#[tauri::command]
pub async fn intake_remote_claim(app: AppHandle, item_id: String) -> Result<(), String> {
    super::remote_work::claim_manual(&app, &item_id).await
}
