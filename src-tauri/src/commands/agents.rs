//! Agent 協作（Agent Canvas）的 Tauri 指令。跟 `commands/tasks.rs` 同一種
//! 形狀：薄薄一層委派給 `tasks::agents`／`tasks::store`，每次變動後送
//! `tasks-updated`，前端是被動的渲染器。
//! 見 `docs/superpowers/specs/2026-10-15-agent-canvas-design.md`。

use std::sync::Arc;

use serde::Deserialize;
use tauri::{AppHandle, Manager, State};

use crate::projects::ProjectRegistry;
use crate::tasks::agents::{self, AgentRow, NewAgent};
use crate::tasks::scheduler::SchedulerHandle;
use crate::tasks::store;
use crate::vcs::git::GitClient;

use super::tasks::{emit_updated, project, BlockedReason, MergeOutcome};

fn agent_or_err(row: Option<AgentRow>) -> Result<AgentRow, String> {
    row.ok_or_else(|| "找不到這個 Agent".to_string())
}

#[tauri::command]
pub async fn agents_list(
    project_id: String,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
    reg: State<'_, ProjectRegistry>,
) -> Result<Vec<AgentRow>, String> {
    if let Some(pid) = crate::intake::board_remote::parse(&project_id) {
        let api = crate::intake::board_remote::require(&rs)?;
        let list = crate::intake::board_remote::agents(&api, &rs, pid).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
        return Ok(list.iter().map(|a| crate::intake::board_remote::to_agent(a, "")).collect());
    }
    let p = project(&reg, &project_id)?;
    agents::list_agents(&p.pool).await.map_err(|e| e.to_string())
}

#[derive(Deserialize)]
pub struct CreateAgentArgs {
    pub kind: String,
    pub name: String,
    pub role: String,
    pub prompt_prefix: String,
    pub project_dir: String,
    pub canvas_x: f64,
    pub canvas_y: f64,
    /// Coder：產出規格（見規格先行 spec）。舊前端不送就是 false。
    #[serde(default)]
    pub produces_spec: bool,
    /// 派工時的 `--model`；空字串或不送＝沿用預設。
    #[serde(default)]
    pub model: Option<String>,
    /// AI 工具（claude／codex）；不送＝claude。
    #[serde(default)]
    pub cli: Option<String>,
}

#[tauri::command]
pub async fn agents_create(
    project_id: String,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
    args: CreateAgentArgs,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<String, String> {
    if let Some(pid) = crate::intake::board_remote::parse(&project_id) {
        let api = crate::intake::board_remote::require(&rs)?;
        let f = crate::intake::board_remote::AgentFields { kind: &args.kind, name: &args.name, role: &args.role, prompt_prefix: &args.prompt_prefix, canvas_x: args.canvas_x, canvas_y: args.canvas_y, produces_spec: args.produces_spec, model: args.model.as_deref().filter(|m| !m.trim().is_empty()), cli: args.cli.as_deref().unwrap_or("claude") };
        let id = crate::intake::board_remote::create_agent(&api, &rs, pid, f).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
        emit_updated(&app);
        return Ok(id);
    }
    let p = project(&reg, &project_id)?;
    // 不是 git repo 就擋下：Agent 的隔離、依序累積與合併都建立在分支上。
    // 一般卡片「不是 repo 就退回原資料夾」的做法在這裡會讓兩個 Coder 同時
    // 改同一個資料夾。
    match crate::tasks::repo_check::check_repo(&args.project_dir).await {
        crate::tasks::repo_check::RepoCheck::Ok { .. } => {}
        crate::tasks::repo_check::RepoCheck::Missing => {
            return Err(format!("資料夾不存在：{}", args.project_dir))
        }
        crate::tasks::repo_check::RepoCheck::NotRepo => {
            return Err(format!("Agent 的程式庫必須是 git repo：{}", args.project_dir))
        }
        crate::tasks::repo_check::RepoCheck::NoCommits => {
            return Err(format!("這個 git repo 還沒有任何 commit：{}", args.project_dir))
        }
        crate::tasks::repo_check::RepoCheck::BoardFolder => {
            return Err(format!("這是看板專案資料夾，不是程式碼：{}", args.project_dir))
        }
    }
    let id = agents::create_agent(
        &p.pool,
        &NewAgent {
            kind: &args.kind,
            name: &args.name,
            role: &args.role,
            prompt_prefix: &args.prompt_prefix,
            project_dir: &args.project_dir,
            canvas_x: args.canvas_x,
            canvas_y: args.canvas_y,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    if args.produces_spec && args.kind == "coder" {
        agents::set_produces_spec(&p.pool, &id, true).await.map_err(|e| e.to_string())?;
    }
    agents::set_model(&p.pool, &id, args.model.as_deref()).await.map_err(|e| e.to_string())?;
    if let Some(cli) = &args.cli {
        agents::set_cli(&p.pool, &id, cli).await.map_err(|e| e.to_string())?;
    }
    emit_updated(&app);
    Ok(id)
}

#[derive(Deserialize)]
pub struct UpdateAgentArgs {
    pub id: String,
    pub name: String,
    pub role: String,
    pub prompt_prefix: String,
    pub canvas_x: f64,
    pub canvas_y: f64,
    /// `None` = 不改（例如只是在桌布上拖動位置）。
    #[serde(default)]
    pub produces_spec: Option<bool>,
    /// `None` = 不改；空字串 = 清掉（沿用預設）。
    #[serde(default)]
    pub model: Option<String>,
    /// `None` = 不改。
    #[serde(default)]
    pub cli: Option<String>,
}

#[tauri::command]
pub async fn agents_update(
    project_id: String,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
    args: UpdateAgentArgs,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<(), String> {
    if let Some(pid) = crate::intake::board_remote::parse(&project_id) {
        // `None`＝不改：先讀目前的值補上，才能判斷內容有沒有變。
        let api = crate::intake::board_remote::require(&rs)?;
        let cur = crate::intake::board_remote::agents(&api, &rs, pid).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?.into_iter().find(|a| a.id == args.id).ok_or("找不到這個 Agent")?;
        let model = match &args.model {
            Some(m) if m.trim().is_empty() => None,
            Some(m) => Some(m.as_str()),
            None => cur.model.as_deref(),
        };
        let f = crate::intake::board_remote::AgentFields { kind: &cur.kind, name: &args.name, role: &args.role, prompt_prefix: &args.prompt_prefix, canvas_x: args.canvas_x, canvas_y: args.canvas_y, produces_spec: args.produces_spec.unwrap_or(cur.produces_spec), model, cli: args.cli.as_deref().unwrap_or(&cur.cli) };
        crate::intake::board_remote::update_agent(&api, &rs, pid, &args.id, f).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
        emit_updated(&app);
        return Ok(());
    }
    let p = project(&reg, &project_id)?;
    agents::update_agent(&p.pool, &args.id, &args.name, &args.role, &args.prompt_prefix, args.canvas_x, args.canvas_y)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(v) = args.produces_spec {
        agents::set_produces_spec(&p.pool, &args.id, v).await.map_err(|e| e.to_string())?;
    }
    if let Some(m) = &args.model {
        agents::set_model(&p.pool, &args.id, Some(m)).await.map_err(|e| e.to_string())?;
    }
    if let Some(cli) = &args.cli {
        agents::set_cli(&p.pool, &args.id, cli).await.map_err(|e| e.to_string())?;
    }
    emit_updated(&app);
    Ok(())
}

#[tauri::command]
pub async fn agents_delete(
    project_id: String,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
    id: String,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<(), String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        let api = crate::intake::board_remote::require(&rs)?;
        crate::intake::board_remote::delete_agent(&api, &id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
        emit_updated(&app);
        return Ok(());
    }
    let p = project(&reg, &project_id)?;
    agents::delete_agent(&p.pool, &id).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    Ok(())
}

/// 清空團隊：移除桌布上全部 Agent。有人在執行就整個拒絕。回傳移除了幾位。
#[tauri::command]
pub async fn agents_delete_all(project_id: String, reg: State<'_, ProjectRegistry>, app: AppHandle) -> Result<usize, String> {
    let p = project(&reg, &project_id)?;
    let n = agents::delete_all_agents(&p.pool).await?;
    emit_updated(&app);
    Ok(n)
}

/// 一個在等使用者登入的工具，與登入要執行的指令。
#[derive(serde::Serialize)]
pub struct LoginNeeded {
    pub cli: &'static str,
    pub command: String,
}

/// 哪些工具在等使用者登入（這段期間不派用它的卡片）。
#[tauri::command]
pub async fn agents_login_needed(
    app: AppHandle,
    config: State<'_, Arc<crate::config::ConfigStore>>,
) -> Result<Vec<LoginNeeded>, String> {
    // 排程器在背景初始化，剛啟動時可能還沒準備好。
    let Some(quota) = app.try_state::<Arc<crate::tasks::quota::QuotaState>>() else { return Ok(Vec::new()) };
    Ok(quota
        .login
        .needed()
        .into_iter()
        .map(|cli| LoginNeeded {
            cli,
            command: match cli {
                crate::tasks::login::CODEX => format!("{} login", crate::tasks::codex::program()),
                _ => format!("{} /login", config.get().task_board.claude_command.trim()),
            },
        })
        .collect())
}

/// 使用者說已經登入了：恢復派工。其實還沒登入的話，下一張卡會再被擋下來。
#[tauri::command]
pub async fn agents_login_done(cli: String, app: AppHandle, scheduler: State<'_, SchedulerHandle>) -> Result<(), String> {
    if let Some(quota) = app.try_state::<Arc<crate::tasks::quota::QuotaState>>() {
        quota.login.clear(&cli);
    }
    emit_updated(&app);
    scheduler.poke();
    Ok(())
}

/// 手動暫停的現況：全部暫停？哪些 Agent 個別暫停？
#[tauri::command]
pub async fn agents_manual_pause_state(
    project_id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<crate::tasks::manual_pause::ManualPause, String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        return Ok(Default::default());
    }
    let p = project(&reg, &project_id)?;
    crate::tasks::manual_pause::get(&p.pool).await.map_err(|e| e.to_string())
}

/// 手動暫停／繼續。`agent_id` 是 `None` = 全部；已經在跑的卡不受影響（要中斷用停止）。
#[tauri::command]
pub async fn agents_set_manual_pause(
    project_id: String,
    agent_id: Option<String>,
    paused: bool,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
    scheduler: State<'_, SchedulerHandle>,
) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    crate::tasks::manual_pause::set(&p.pool, agent_id.as_deref(), paused).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    if !paused {
        scheduler.poke();
    }
    Ok(())
}

#[tauri::command]
pub async fn tasks_assign_agent(
    project_id: String,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
    task_id: String,
    agent_id: Option<String>,
    fast: Option<bool>,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
    scheduler: State<'_, SchedulerHandle>,
) -> Result<(), String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        let api = crate::intake::board_remote::require(&rs)?;
        crate::intake::board_remote::assign(&api, &rs, &task_id, agent_id.as_deref()).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
        emit_updated(&app);
        return Ok(());
    }
    let p = project(&reg, &project_id)?;
    agents::assign_task_with(&p.pool, &task_id, agent_id.as_deref(), fast.unwrap_or(false))
        .await
        .map_err(|e| e.to_string())?;
    emit_updated(&app);
    scheduler.poke();
    Ok(())
}

#[derive(serde::Serialize)]
pub struct AskStarted {
    pub task_id: String,
    pub agent_name: String,
}

/// 問一個問題：交給最閒的 Agent 讀程式庫回答（唯讀、不進審查合併驗收）。
/// 答案在卡片完成後出現在 `ai_summary`。
#[tauri::command]
pub async fn agents_ask(
    project_id: String,
    question: String,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
    scheduler: State<'_, SchedulerHandle>,
) -> Result<AskStarted, String> {
    if question.trim().is_empty() {
        return Err("問題是空的".to_string());
    }
    let p = project(&reg, &project_id)?;
    let all = agents::list_agents(&p.pool).await.map_err(|e| e.to_string())?;
    let agent = crate::tasks::workflow::pick_ask_agent(&p.pool, &all)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "還沒有 Agent 可以回答".to_string())?;
    let task_id = crate::tasks::workflow::create_ask_card(&p.pool, &p.path, &agent, &question)
        .await
        .map_err(|e| e.to_string())?;
    emit_updated(&app);
    scheduler.poke();
    Ok(AskStarted { task_id, agent_name: agent.name })
}

/// 處理暫停中的 Agent：`retry` 或 `skip`。
///
/// - `retry`：把失敗的那張卡原地排回這個 Agent 佇列的最前面。worktree 原樣
///   保留，新的那次在半成品上繼續。
/// - `skip`：worktree 有未提交改動就 `git stash`（訊息標記卡片 id，不會
///   遺失），從乾淨狀態接著做下一張。
#[tauri::command]
pub async fn agents_resolve(
    project_id: String,
    id: String,
    action: String,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
    scheduler: State<'_, SchedulerHandle>,
) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    let agent = agent_or_err(agents::get_agent(&p.pool, &id).await.map_err(|e| e.to_string())?)?;
    let failed_id = agent.paused_task_id.clone().ok_or_else(|| "這個 Agent 沒有暫停".to_string())?;
    match action.as_str() {
        "retry" => {
            // 原地排回這個 Agent 佇列的最前面（不複製新卡，見 store::requeue_failed）。
            let order = match agents::first_queued_order(&p.pool, &agent.id).await.map_err(|e| e.to_string())? {
                Some(first) => first - 1.0,
                None => 0.0,
            };
            store::requeue_failed(&p.pool, &failed_id, order).await.map_err(|e| e.to_string())?;
        }
        "skip" => {
            if let Some(wt) = &agent.worktree_path {
                if std::path::Path::new(wt).is_dir() {
                    let client = GitClient::new(wt.clone(), None);
                    if client.has_uncommitted_changes().await? {
                        client.stash_push(&format!("aiterm skipped {failed_id}")).await?;
                    }
                }
            }
        }
        other => return Err(format!("未知的動作：{other}")),
    }
    agents::resume_after_resolve(&p.pool, &agent.id).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    scheduler.poke();
    Ok(())
}

/// 把 Agent 的分支合併回 `agent.project_dir` 目前的分支。
///
/// 跟每卡的「合併回原分支」不同：**不刪 worktree、不刪分支**——Agent 之後
/// 還要繼續在上面工作。前置檢查與衝突處理沿用同一套 `MergeOutcome`。
#[tauri::command]
pub async fn agents_merge(
    project_id: String,
    id: String,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<MergeOutcome, String> {
    let p = project(&reg, &project_id)?;
    let agent = agent_or_err(agents::get_agent(&p.pool, &id).await.map_err(|e| e.to_string())?)?;
    if agent.paused_task_id.is_some() {
        return Err("Agent 暫停中，請先重試或跳過".to_string());
    }
    let running = store::list_by_status(&p.pool, store::STATUS_RUNNING)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .any(|t| t.agent_id.as_deref() == Some(agent.id.as_str()));
    if running {
        return Err("Agent 還有工作在執行，等它做完再合併".to_string());
    }
    let branch = agent.branch.clone().ok_or_else(|| "這個 Agent 還沒有分支（尚未派過工）".to_string())?;

    // 看板專案資料夾在程式庫裡面時先排除，免得它讓程式庫變成「有未提交的改動」而合不回去。
    if let Err(e) = crate::tasks::repo_check::exclude_inside(std::path::Path::new(&agent.project_dir), &p.path) {
        eprintln!("exclude board folder: {e}");
    }
    let base = GitClient::new(agent.project_dir.clone(), None);
    if base.is_merge_in_progress().await {
        return Ok(MergeOutcome::Blocked {
            reason: BlockedReason::MergeInProgress,
            files: base.conflicted_files().await.unwrap_or_default(),
        });
    }
    if base.has_uncommitted_changes().await? {
        return Ok(MergeOutcome::Blocked {
            reason: BlockedReason::DirtyBase,
            files: base.dirty_files().await.unwrap_or_default(),
        });
    }
    // 正常情況每張成功的卡片都已經自動 commit，這裡只是保險。
    if let Some(wt) = &agent.worktree_path {
        if std::path::Path::new(wt).is_dir() {
            let client = GitClient::new(wt.clone(), None);
            if client.has_uncommitted_changes().await? {
                client.commit_all(&format!("Agent: {}", agent.name)).await?;
            }
        }
    }
    if let Err(merge_err) = base.merge_branch(&branch).await {
        let files = base.conflicted_files().await.unwrap_or_default();
        if !files.is_empty() {
            return Ok(MergeOutcome::Conflict { files });
        }
        if base.is_merge_in_progress().await {
            let _ = base.merge_abort().await;
        }
        return Err(merge_err);
    }
    if agent.kind == "orchestrator" {
        // 合併卡上「還沒合回程式庫」的提示到此解除。
        sqlx::query(
            "UPDATE tasks SET verdict = ? WHERE id = (
                 SELECT id FROM tasks WHERE agent_id = ? AND card_kind = 'merge' AND outcome = 'success'
                 ORDER BY finished_at DESC LIMIT 1)",
        )
        .bind(crate::tasks::workflow::REPO_MERGED)
        .bind(&agent.id)
        .execute(&p.pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    emit_updated(&app);
    Ok(MergeOutcome::Merged)
}

#[tauri::command]
pub async fn agents_abort_merge(
    project_id: String,
    id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    let agent = agent_or_err(agents::get_agent(&p.pool, &id).await.map_err(|e| e.to_string())?)?;
    GitClient::new(agent.project_dir, None).merge_abort().await?;
    Ok(())
}

/// 重試一個失敗的模組（做的那張卡沒成功、Agent 也沒有暫停可按「重試」時的出口）。
#[tauri::command]
pub async fn agents_retry_module(
    project_id: String,
    task_id: String,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
    scheduler: State<'_, SchedulerHandle>,
) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    crate::tasks::workflow::retry_module(&p.pool, &task_id).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    scheduler.poke();
    Ok(())
}

/// 手動放行一個卡住的模組（審查不通過超過上限，或審查卡本身失敗）。放行後
/// 若所有模組都通過，會立即替 Orchestrator 建合併卡。
#[tauri::command]
pub async fn agents_override_module(
    project_id: String,
    task_id: String,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
    scheduler: State<'_, SchedulerHandle>,
) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    crate::tasks::workflow::override_module(&p.pool, &task_id).await.map_err(|e| e.to_string())?;
    crate::tasks::workflow::maybe_enqueue_merge(&p.pool).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    scheduler.poke();
    Ok(())
}

/// 驗收報告：verify.json 的內容，加上證據圖片（證據路徑 → data URL）。
/// 驗收卡還沒寫出 verify.json 時 `report` 是 `None`。
#[derive(serde::Serialize)]
pub struct VerifyReportView {
    pub report: Option<crate::tasks::workflow::VerifyReport>,
    pub images: std::collections::HashMap<String, String>,
    /// 被禁止清單擋下的命令（只有 server 驗收有）。
    pub denied: Vec<String>,
    /// 驗收卡自己失敗的原因（只有 server 驗收有；本機為 `None`）。
    pub error: Option<String>,
}

#[tauri::command]
pub async fn agents_verify_report(
    project_id: String,
    task_id: String,
    reg: State<'_, ProjectRegistry>,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
) -> Result<VerifyReportView, String> {
    // 共用看板專案：報告與證據在 server 上。
    if crate::intake::board_remote::parse(&project_id).is_some() {
        let api = crate::intake::board_remote::require(&rs)?;
        return crate::intake::board_remote::verify_report_view(&api, &task_id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e));
    }
    let p = project(&reg, &project_id)?;
    let path = p.path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let report = std::fs::read_to_string(crate::tasks::workflow::verify_json_path(&path, &task_id))
            .ok()
            .and_then(|t| crate::tasks::workflow::parse_verify_json(&t).ok());
        let images = report
            .as_ref()
            .map(|r| crate::tasks::workflow::evidence_images(&crate::tasks::task_dir(&path, &task_id), r))
            .unwrap_or_default();
        VerifyReportView { report, images, denied: Vec::new(), error: None }
    })
    .await
    .map_err(|e| e.to_string())
}

/// 放行一張沒通過的驗收：當成通過，程式庫更新到受驗版本。
#[tauri::command]
pub async fn agents_accept_verification(
    project_id: String,
    task_id: String,
    reg: State<'_, ProjectRegistry>,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
    app: AppHandle,
) -> Result<(), String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        let api = crate::intake::board_remote::require(&rs)?;
        crate::intake::board_remote::verify_override(&api, &task_id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
        emit_updated(&app);
        return Ok(());
    }
    let p = project(&reg, &project_id)?;
    crate::tasks::workflow::accept_verification(&p.pool, &p.path, &task_id).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    Ok(())
}

/// 在系統的檔案管理員（Finder／檔案總管／Linux 預設）打開程式庫資料夾。
#[tauri::command]
pub fn agents_open_repo(path: String) -> Result<(), String> {
    if !std::path::Path::new(&path).is_dir() {
        return Err(format!("找不到資料夾：{path}"));
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut cmd = std::process::Command::new(program);
    cmd.arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // 被打開的是使用者的檔案管理員，不能繼承 AppImage 的函式庫路徑。
    crate::appimage_env::strip_appimage_env(&mut cmd);
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// 專案資料夾複製到別台電腦後，把 Agent 記的程式庫路徑換成這台電腦上的位置（見 `agents::relocate_repo`）。
#[tauri::command]
pub async fn agents_relocate_repo(
    project_id: String,
    old_dir: String,
    new_dir: String,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<agents::RelocateReport, String> {
    let p = project(&reg, &project_id)?;
    match crate::tasks::repo_check::check_repo(&new_dir).await {
        crate::tasks::repo_check::RepoCheck::Ok { .. } => {}
        crate::tasks::repo_check::RepoCheck::Missing => return Err(format!("資料夾不存在：{new_dir}")),
        crate::tasks::repo_check::RepoCheck::NotRepo => return Err(format!("Agent 的程式庫必須是 git repo：{new_dir}")),
        crate::tasks::repo_check::RepoCheck::NoCommits => return Err(format!("這個 git repo 還沒有任何 commit：{new_dir}")),
        crate::tasks::repo_check::RepoCheck::BoardFolder => return Err(format!("這是看板專案資料夾，不是程式碼：{new_dir}")),
    }
    let report = agents::relocate_repo(&p.pool, &p.path, &old_dir, &new_dir).await?;
    emit_updated(&app);
    Ok(report)
}

/// 對話框選資料夾時呼叫：是不是可以用的 git repo。
#[tauri::command]
pub async fn agents_check_repo(path: String) -> Result<crate::tasks::repo_check::RepoCheck, String> {
    Ok(crate::tasks::repo_check::check_repo(&path).await)
}

/// 裝上、修改或移除（`None`）Agent 的資料庫技能。下一張派出去的卡才生效。
#[tauri::command]
pub async fn agents_set_db_skill(
    project_id: String,
    agent_id: String,
    skill: Option<crate::tasks::db_skill::DbSkill>,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    crate::tasks::db_skill::set_agent_skill(&p.pool, &agent_id, skill.as_ref()).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    Ok(())
}

/// 設定 Agent 能用哪些系統連線（空清單＝移除）。下一張派出去的卡才生效。
#[tauri::command]
pub async fn agents_set_systems(
    project_id: String,
    agent_id: String,
    systems: Vec<String>,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    crate::systems::skill::set_agent_systems(&p.pool, &agent_id, &systems).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    Ok(())
}

/// 專案最近的資料庫查詢（活動記錄與「使用中」用）。
#[tauri::command]
pub async fn agents_db_queries(
    project_id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<Vec<crate::tasks::db_skill::DbQueryRow>, String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        return Ok(Vec::new());
    }
    let p = project(&reg, &project_id)?;
    crate::tasks::db_skill::recent_queries(&p.pool, 100).await.map_err(|e| e.to_string())
}

/// 專案的參考資料夾（整個團隊都能讀、不能寫）。
#[tauri::command]
pub async fn agents_get_references(
    project_id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<Vec<crate::tasks::references::Reference>, String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        return Ok(Vec::new());
    }
    let p = project(&reg, &project_id)?;
    crate::tasks::references::get(&p.pool).await.map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
pub struct MethodDiscussionStarted {
    pub discussion_id: String,
    pub tab_id: String,
}

/// 建團隊前的方法討論：開一個真的 Claude Code 分頁（工作目錄是程式庫，參考資料夾唯讀掛進去）。
/// `prompt` 內的 `{{DECISION_PATH}}` 會換成決定檔的路徑；AI 寫了那個檔，`agents_method_discussion_read` 就讀得到。
#[tauri::command]
pub async fn agents_method_discussion_start(
    project_id: String,
    repo_dir: String,
    prompt: String,
    reg: State<'_, ProjectRegistry>,
    config: State<'_, std::sync::Arc<crate::config::ConfigStore>>,
    pty: State<'_, std::sync::Arc<crate::pty::PtyManager>>,
    app: AppHandle,
) -> Result<MethodDiscussionStarted, String> {
    let p = project(&reg, &project_id)?;
    let claude_cmd = config.get().task_board.claude_command;
    if !crate::tasks::dispatch::looks_like_claude(&claude_cmd) {
        return Err(format!("方法討論需要 Claude Code：目前的派工指令是 `{claude_cmd}`。請到設定把派工指令改成 claude。"));
    }
    let refs = crate::tasks::references::get(&p.pool).await.map_err(|e| e.to_string())?;
    // 順手清掉一週前的舊討論資料夾（討論只是暫存的決定檔與設定檔）。
    crate::tasks::method_discussion::prune_old(&p.path, std::time::Duration::from_secs(7 * 86_400));
    let id = uuid::Uuid::new_v4().to_string();
    let dir = crate::tasks::method_discussion::discussion_dir(&p.path, &id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = crate::tasks::method_discussion::decision_path(&p.path, &id);
    let mut full = crate::tasks::method_discussion::fill_prompt(&prompt, &path);
    full.push_str(&crate::tasks::references::prompt_note(&refs));
    let settings = dir.join("claude-settings.json");
    std::fs::write(&settings, crate::tasks::method_discussion::settings_json(&refs)).map_err(|e| e.to_string())?;
    let extra = crate::tasks::method_discussion::extra_args(&settings, &refs, &dir)?;
    let session_id = uuid::Uuid::new_v4().to_string();
    let (tab_id, _) = crate::tasks::dispatch::spawn_and_run(
        &app,
        &pty,
        &repo_dir,
        &claude_cmd,
        Some(&session_id),
        &full,
        false,
        None,
        (!extra.is_empty()).then_some(extra.as_str()),
        false,
        |_| {},
    )
    .await?;
    Ok(MethodDiscussionStarted { discussion_id: id, tab_id })
}

/// 決定檔的文字；AI 還沒寫就是 `None`。
#[tauri::command]
pub async fn agents_method_discussion_read(
    project_id: String,
    discussion_id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<Option<String>, String> {
    let p = project(&reg, &project_id)?;
    Ok(crate::tasks::method_discussion::read_decision(&p.path, &discussion_id))
}

/// 存參考資料夾清單（整份取代）。資料夾必須存在；下一張派出去的卡才生效。
#[tauri::command]
pub async fn agents_set_references(
    project_id: String,
    references: Vec<crate::tasks::references::Reference>,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<Vec<crate::tasks::references::Reference>, String> {
    let p = project(&reg, &project_id)?;
    let refs = crate::tasks::references::normalize(references)?;
    crate::tasks::references::set(&p.pool, &refs).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    Ok(refs)
}

/// 可以給 Agent 的技能：它的程式庫 `.claude/skills` 與使用者的 `~/.claude/skills`。
#[tauri::command]
pub async fn agents_list_skills(repo_dir: String) -> Vec<crate::tasks::custom_skills::SkillInfo> {
    let home = dirs::home_dir();
    crate::tasks::custom_skills::discover(Some(std::path::Path::new(&repo_dir)), home.as_deref())
}

/// 使用者自己選的資料夾裡的技能（它本身、它底下、或它的 `.claude/skills`）。
#[tauri::command]
pub fn agents_read_skill(path: String) -> Result<Vec<crate::tasks::custom_skills::SkillInfo>, String> {
    let found = crate::tasks::custom_skills::find_in(std::path::Path::new(&path));
    if found.is_empty() {
        return Err(format!("這個資料夾裡找不到技能（SKILL.md），也沒有 .claude/skills：{path}"));
    }
    Ok(found)
}

/// 這些已存的技能路徑裡，哪些已經讀不到 SKILL.md（資料夾搬走或刪了）。
#[tauri::command]
pub fn agents_missing_skills(paths: Vec<String>) -> Vec<String> {
    crate::tasks::custom_skills::missing(&paths)
}

/// 設定 Agent 的自訂技能（技能資料夾路徑，整份取代）。下一張派出去的卡才生效。
#[tauri::command]
pub async fn agents_set_custom_skills(
    project_id: String,
    agent_id: String,
    paths: Vec<String>,
    reg: State<'_, ProjectRegistry>,
    app: AppHandle,
) -> Result<(), String> {
    let mut clean: Vec<String> = Vec::new();
    for p in paths {
        let p = p.trim().to_string();
        if p.is_empty() || clean.contains(&p) {
            continue;
        }
        if !std::path::Path::new(&p).join(crate::tasks::custom_skills::SKILL_FILE).is_file() {
            return Err(format!("這個資料夾裡沒有 SKILL.md：{p}"));
        }
        clean.push(p);
    }
    if clean.len() > crate::tasks::custom_skills::MAX_SKILLS {
        return Err(format!("一位 Agent 最多 {} 個自訂技能", crate::tasks::custom_skills::MAX_SKILLS));
    }
    let p = project(&reg, &project_id)?;
    crate::tasks::custom_skills::set_agent_skills(&p.pool, &agent_id, &clean).await.map_err(|e| e.to_string())?;
    emit_updated(&app);
    Ok(())
}

/// 專案最近的技能使用（技能列亮起來、活動記錄用）。
#[tauri::command]
pub async fn agents_skill_uses(
    project_id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<Vec<crate::tasks::custom_skills::SkillUseRow>, String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        return Ok(Vec::new());
    }
    let p = project(&reg, &project_id)?;
    crate::tasks::custom_skills::recent_uses(&p.pool, 100).await.map_err(|e| e.to_string())
}

/// 讀了參考資料的記錄（桌布上「讀取中」的線與活動記錄）。
#[tauri::command]
pub async fn agents_reference_reads(
    project_id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<Vec<crate::tasks::references::ReferenceReadRow>, String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        return Ok(Vec::new());
    }
    let p = project(&reg, &project_id)?;
    crate::tasks::references::recent_reads(&p.pool, 100).await.map_err(|e| e.to_string())
}

/// 這個專案的程式庫（套用團隊範本用）：桌布上 Agent 的 → 這個專案記住的。都沒有是 None，由使用者選。
#[tauri::command]
pub async fn agents_project_repo(
    project_id: String,
    reg: State<'_, ProjectRegistry>,
) -> Result<Option<crate::tasks::repo_check::ProjectRepo>, String> {
    if crate::intake::board_remote::parse(&project_id).is_some() {
        return Ok(None);
    }
    let p = project(&reg, &project_id)?;
    let dirs: Vec<String> = agents::list_agents(&p.pool).await.map_err(|e| e.to_string())?.into_iter().map(|a| a.project_dir).collect();
    let saved = crate::tasks::repo_check::saved_project_repo(&p.pool).await.map_err(|e| e.to_string())?;
    Ok(crate::tasks::repo_check::project_repo(&dirs, saved))
}

/// 記住這個專案的程式庫。
#[tauri::command]
pub async fn agents_set_project_repo(project_id: String, path: String, reg: State<'_, ProjectRegistry>) -> Result<(), String> {
    let p = project(&reg, &project_id)?;
    crate::projects::folders::check_code_dir(path.trim())?;
    crate::tasks::repo_check::save_project_repo(&p.pool, path.trim()).await.map_err(|e| e.to_string())
}

/// 協作頁檢查 Claude Code／Codex／git 有沒有裝（用派工分頁同一個 shell 環境找）。
#[tauri::command]
pub async fn agents_check_tools(
    config: State<'_, std::sync::Arc<crate::config::ConfigStore>>,
) -> Result<crate::tasks::tools_check::ToolsCheck, String> {
    let command = config.get().task_board.claude_command;
    crate::tasks::tools_check::check(&command).await
}

/// 把預設位置的 claude（~/.local/bin）加進使用者層 PATH（只有使用者在橫幅按下按鈕才會呼叫）。
#[tauri::command]
pub async fn agents_add_claude_to_path() -> Result<String, String> {
    crate::tasks::tools_check::add_claude_dir_to_user_path().await
}

/// 一鍵把資料夾變成可用的 git repo（git init＋第一個 commit）。
#[tauri::command]
pub async fn agents_init_repo(
    path: String,
    project_id: Option<String>,
    reg: State<'_, ProjectRegistry>,
) -> Result<(), String> {
    // 看板專案資料夾在這個程式庫裡面時，第一個 commit 不能把它收進去。
    let board = project_id.and_then(|id| project(&reg, &id).ok()).map(|p| p.path.clone());
    crate::tasks::repo_check::init_repo(&path, board.as_deref()).await
}

// ---- server 技能庫（共用看板專案的自訂技能） ----

/// server 技能庫的清單（所有成員可讀）。
#[tauri::command]
pub async fn server_skills_list(rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<Vec<crate::intake::board_remote::ServerSkill>, String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::skills_list(&api).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 把本機的技能資料夾上傳到 server 的技能庫（管理員限定；同名取代）。
#[tauri::command]
pub async fn server_skills_upload(path: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<crate::intake::board_remote::ServerSkill, String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::skill_upload(&api, std::path::Path::new(&path)).await
}

/// 刪除 server 技能庫裡的一個技能（管理員限定）。
#[tauri::command]
pub async fn server_skills_delete(id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::skill_delete(&api, &id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 設定共用看板專案裡某位 Agent 的自訂技能（server 技能 id，整份取代；管理員限定）。
#[tauri::command]
pub async fn agents_set_server_skills(agent_id: String, ids: Vec<String>, rs: State<'_, Arc<crate::intake::remote::RemoteState>>, app: AppHandle) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::agent_set_skills(&api, &agent_id, &ids).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    emit_updated(&app);
    Ok(())
}

// ---- 資料庫技能（共用看板專案） ----

/// server 上分享的資料庫連線清單（所有成員可讀）。
#[tauri::command]
pub async fn server_db_conns_list(rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<Vec<crate::intake::board_remote::ServerDbConn>, String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::db_conns_list(&api).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 把這台電腦上設定好的資料庫連線分享到 server（管理員限定）：帳密由 server 加密保存。
/// server 支援 PostgreSQL、MySQL、SQLite、SQL Server、DB2（DB2 要 server 上裝了 Java sidecar）；ODBC 只在桌面版。SQLite 的檔案路徑是 **server 主機上的**路徑。
#[tauri::command]
pub async fn server_db_conn_share(
    connection_id: String,
    config: State<'_, Arc<crate::config::ConfigStore>>,
    secrets: State<'_, Arc<crate::secret::SecretStore>>,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
) -> Result<crate::intake::board_remote::ServerDbConn, String> {
    use crate::config::types::DbType;
    let conn = config.get().db_connections.into_iter().find(|c| c.id == connection_id).ok_or("找不到這個資料庫連線")?;
    let db_type = match conn.db_type {
        DbType::Postgresql => "postgresql",
        DbType::Mysql => "mysql",
        DbType::Sqlite => "sqlite",
        DbType::Mssql => "mssql",
        DbType::Db2 => "db2",
        _ => return Err("server 只支援 PostgreSQL、MySQL、SQLite、SQL Server、DB2".into()),
    };
    let password = secrets.get(&super::db::secret_key(&connection_id)).ok().flatten();
    let api = crate::intake::board_remote::require(&rs)?;
    let shared = crate::intake::board_remote::ServerDbConn { id: String::new(), name: conn.name.clone(), db_type: db_type.into(), database: conn.database.clone(), host: conn.host.clone(), port: conn.port as i64, username: conn.username.clone(), warning: None };
    crate::intake::board_remote::db_conn_share(&api, &shared, conn.default_schema.as_deref(), password.as_deref()).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

#[tauri::command]
pub async fn server_db_conn_delete(id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::db_conn_delete(&api, &id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 讓 server 實際連一次這個連線（管理員限定），回傳成功或原因。
#[tauri::command]
pub async fn server_db_conn_test(id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::db_conn_test(&api, &id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 設定共用專案裡某位 Agent 的資料庫技能（`None`＝移除；管理員限定）。
#[tauri::command]
pub async fn agents_set_server_db_skill(agent_id: String, skill: Option<serde_json::Value>, rs: State<'_, Arc<crate::intake::remote::RemoteState>>, app: AppHandle) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::agent_set_db_skill(&api, &agent_id, skill.as_ref()).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    emit_updated(&app);
    Ok(())
}

/// 共用專案裡等管理員核准的寫入。
#[tauri::command]
pub async fn server_db_approvals(project_id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<Vec<crate::intake::board_remote::ServerDbQuery>, String> {
    let Some(pid) = crate::intake::board_remote::parse(&project_id) else { return Ok(Vec::new()) };
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::db_approvals(&api, pid).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 共用專案的資料庫查詢記錄（新的在前）。
#[tauri::command]
pub async fn server_db_queries(project_id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<Vec<crate::intake::board_remote::ServerDbQuery>, String> {
    let Some(pid) = crate::intake::board_remote::parse(&project_id) else { return Ok(Vec::new()) };
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::db_queries(&api, pid, 100).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 核准或拒絕一筆等核准的寫入（管理員限定）。
#[tauri::command]
pub async fn server_db_decide(id: i64, approve: bool, rs: State<'_, Arc<crate::intake::remote::RemoteState>>, app: AppHandle) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::db_decide(&api, id, approve).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    emit_updated(&app);
    Ok(())
}

// ---- 中途問人（共用看板專案） ----

/// 共用專案裡 Agent 提出、還沒人回答的問題（加上最近結束的）。
#[tauri::command]
pub async fn server_questions(project_id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<crate::intake::board_remote::ServerQuestions, String> {
    let Some(pid) = crate::intake::board_remote::parse(&project_id) else { return Ok(Default::default()) };
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::questions(&api, pid).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 回答一個問題（任何成員）。
#[tauri::command]
pub async fn server_question_answer(id: i64, answer: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>, app: AppHandle) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::question_answer(&api, id, &answer).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    emit_updated(&app);
    Ok(())
}

/// 取消一個問題（管理員限定）。
#[tauri::command]
pub async fn server_question_cancel(id: i64, rs: State<'_, Arc<crate::intake::remote::RemoteState>>, app: AppHandle) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::question_cancel(&api, id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    emit_updated(&app);
    Ok(())
}

/// 問題的通知設定（管理員限定）：目前只有通知信箱。
#[tauri::command]
pub async fn server_ask_settings(rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<String, String> {
    let api = crate::intake::board_remote::require(&rs)?;
    let v = crate::intake::board_remote::ask_settings(&api).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    Ok(v["notify_email"].as_str().unwrap_or("").to_string())
}

#[tauri::command]
pub async fn server_ask_settings_set(notify_email: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::ask_settings_set(&api, &notify_email).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

// ---- 系統連線技能（共用看板專案） ----

#[tauri::command]
pub async fn server_systems_list(rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<Vec<crate::intake::board_remote::ServerSystem>, String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::systems_list(&api).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 把這台電腦上設定好的網頁系統（名稱、起始網址、白名單、權限模式）分享到 server（管理員限定）。
/// 只分享設定；登入 session 另外用「分享 session」。server 支援唯讀、每次核准、直接放行；規則模式與桌面 App 型連線不支援。
#[tauri::command]
pub async fn server_system_share(
    system_id: String,
    config: State<'_, Arc<crate::config::ConfigStore>>,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
) -> Result<crate::intake::board_remote::ServerSystem, String> {
    use crate::systems::types::Mode;
    let conn = config.get().system_connections.into_iter().find(|c| c.id == system_id).ok_or("找不到這個系統連線")?;
    if conn.is_desktop() {
        return Err("桌面 App 型的系統連線只能在桌面版使用，不能分享到 server".into());
    }
    let mode = match conn.mode {
        Mode::ReadOnly => "read_only",
        Mode::ApproveEach => "approve_each",
        Mode::Autonomous => "autonomous",
        Mode::Rules => return Err("server 不支援規則模式，請先把這個系統改成唯讀、每次核准或直接放行".into()),
    };
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::system_share(&api, &conn.name, &conn.start_url, &conn.allowed_hosts, mode, conn.enabled).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 把這個系統目前登入的 session（cookie）分享給 server（管理員限定）：要先在這個系統的瀏覽器視窗登入完成。
/// 只送屬於白名單網域的 cookie，server 加密保存；帳號密碼不會經過 server。
#[tauri::command]
pub async fn server_system_share_session(
    system_id: String,
    config: State<'_, Arc<crate::config::ConfigStore>>,
    systems: State<'_, Arc<crate::systems::state::SystemsState>>,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
) -> Result<i64, String> {
    let conn = config.get().system_connections.into_iter().find(|c| c.id == system_id).ok_or("找不到這個系統連線")?;
    let api = crate::intake::board_remote::require(&rs)?;
    let remote = crate::intake::board_remote::systems_list(&api).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    let target = remote.iter().find(|s| s.name == conn.name).ok_or("這個系統還沒有分享到 server，請先分享設定")?;
    let cookies = systems.export_cookies(&system_id).await?;
    if cookies.is_empty() {
        return Err("這個系統的瀏覽器裡沒有任何 cookie，請先在它的瀏覽器視窗登入再分享".into());
    }
    crate::intake::board_remote::system_put_session(&api, &target.id, &cookies).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

#[tauri::command]
pub async fn server_system_delete(id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::system_delete(&api, &id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

#[tauri::command]
pub async fn server_system_session_delete(id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::system_delete_session(&api, &id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 設定共用專案裡某位 Agent 能用的系統（server 系統 id；管理員限定）。
#[tauri::command]
pub async fn agents_set_server_systems(agent_id: String, ids: Vec<String>, rs: State<'_, Arc<crate::intake::remote::RemoteState>>, app: AppHandle) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::agent_set_systems(&api, &agent_id, &ids).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    emit_updated(&app);
    Ok(())
}

/// 共用專案裡等管理員核准的系統請求。
#[tauri::command]
pub async fn server_sys_approvals(project_id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<Vec<crate::intake::board_remote::ServerSysApproval>, String> {
    let Some(pid) = crate::intake::board_remote::parse(&project_id) else { return Ok(Vec::new()) };
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::sys_approvals(&api, pid).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

#[tauri::command]
pub async fn server_sys_decide(id: String, approve: bool, rs: State<'_, Arc<crate::intake::remote::RemoteState>>, app: AppHandle) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::sys_decide(&api, &id, approve).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))?;
    emit_updated(&app);
    Ok(())
}

// ---- 即時預覽、接手與遠端登入 ----

/// 目前有瀏覽器在跑、可以觀看的系統（共用專案）。
#[tauri::command]
pub async fn server_live_runs(project_id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<Vec<crate::intake::board_remote::LiveRun>, String> {
    let Some(pid) = crate::intake::board_remote::parse(&project_id) else { return Ok(Vec::new()) };
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::live_runs(&api, pid).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 開始遠端登入（管理員限定）：在 server 開一個瀏覽器。已經有人在登入時回「已經有人在遠端登入」。
#[tauri::command]
pub async fn server_live_login_start(system_id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::login_start(&api, &system_id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

#[tauri::command]
pub async fn server_live_login_cancel(system_id: String, rs: State<'_, Arc<crate::intake::remote::RemoteState>>) -> Result<(), String> {
    let api = crate::intake::board_remote::require(&rs)?;
    crate::intake::board_remote::login_cancel(&api, &system_id).await.map_err(|e| crate::intake::board_remote::fail(&rs, e))
}

/// 連上一個瀏覽器的畫面串流。`kind`：`agent`（要帶 card_id）或 `login`。回傳 handle；
/// server 的訊息以 `live://msg/<handle>` 事件送給前端，連線結束送 `live://end/<handle>`。
#[tauri::command]
pub async fn server_live_open(
    kind: String,
    system_id: String,
    card_id: Option<String>,
    rs: State<'_, Arc<crate::intake::remote::RemoteState>>,
    live: State<'_, crate::intake::live::LiveState>,
    app: AppHandle,
) -> Result<u64, String> {
    let api = crate::intake::board_remote::require(&rs)?;
    let path = crate::intake::board_remote::live_path(&kind, card_id.as_deref(), &system_id)?;
    live.open(&api, &path, app).await
}

/// 把前端的輸入訊息（JSON 字串）轉給 server。
#[tauri::command]
pub fn server_live_send(handle: u64, message: String, live: State<'_, crate::intake::live::LiveState>) -> Result<(), String> {
    live.send(handle, message)
}

/// 前端註冊好 `live://msg/<handle>` 的監聽之後呼叫：server 的訊息這時才開始轉送。
#[tauri::command]
pub fn server_live_start(handle: u64, live: State<'_, crate::intake::live::LiveState>) {
    live.start(handle);
}

#[tauri::command]
pub fn server_live_close(handle: u64, live: State<'_, crate::intake::live::LiveState>) {
    live.close(handle);
}
