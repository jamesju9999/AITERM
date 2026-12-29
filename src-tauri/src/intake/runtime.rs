//! 執行層：把登記表、佇列與實際的終端機分頁、郵件帳號接起來。
use super::{board, classify, config, dispatcher, filter, rules, smtp, store, verify, IntakeDb, CHANGED_EVENT};
use crate::ai::router::AiRouter;
use aiterm_intake_core::reply_attach;
use crate::claude_activity::ClaudeActivity;
use crate::config::ConfigStore;
use crate::pty::PtyManager;
use crate::secret::SecretStore;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Listener, Manager, Runtime};

pub struct IntakeRuntime {
    pub registry: dispatcher::Registry,
    /// 派送迴圈與「開始接收」指令都會呼叫 `tick`；不序列化的話兩邊可能同時看到同一個閒置分頁。
    pub(super) tick_lock: tokio::sync::Mutex<()>,
}

fn changed<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.emit(CHANGED_EVENT, ());
}

/// 在 `setup` 裡呼叫一次：掛 hook 觀察者並啟動派送迴圈。
pub fn install<R: Runtime>(app: &AppHandle<R>, activity: &Arc<ClaudeActivity>) {
    let rt = Arc::new(IntakeRuntime { registry: dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) });
    app.manage(rt.clone());
    app.manage(Arc::new(super::mcp_inject::TabSelections::default()));
    app.manage(Arc::new(super::progress::ProgressHub::default()));

    let (h, r) = (app.clone(), rt.clone());
    activity.set_observer(Arc::new(move |sid, kind, body| match kind {
        "prompt" => {
            if let Some(p) = body.get("prompt").and_then(|v| v.as_str()) {
                r.registry.on_prompt(sid, p);
            }
        }
        "session-end" => {
            r.registry.mark_claude(sid, false);
            // Claude Code 在這題做到一半結束了：不會再有回覆，把題目退回而不是讓它卡在處理中。
            if let Some(item_id) = r.registry.unregister_active(sid) {
                let h = h.clone();
                tauri::async_runtime::spawn(async move {
                    // 從 server 領來的題目回報給 server；本機的題目退回本機的佇列。
                    if !super::remote_work::abandon(&h, &item_id, "Claude Code 已結束，這題沒有完成", false).await {
                        if let Some(db) = h.try_state::<IntakeDb>() {
                            store::fail(&db.pool, &item_id, "Claude Code 已結束，這題沒有完成").await.ok();
                        }
                    }
                    changed(&h);
                });
            } else {
                changed(&h);
            }
        }
        "turn-end" => {
            if let Some(item_id) = r.registry.on_turn_end(sid) {
                // 驗證（跑測試）可能要好幾分鐘：先把分頁標成忙碌，免得下一題在測試還在跑時就開始改檔。
                r.registry.assign(sid, &item_id);
                let (h, body, tab) = (h.clone(), body.clone(), sid.to_string());
                tauri::async_runtime::spawn(async move {
                    complete(&h, &tab, &item_id, dispatcher::answer_from_stop(&body)).await;
                });
            }
        }
        _ => {}
    }));

    app.manage(Arc::new(super::web::WebServer::default()));
    app.manage(Arc::new(super::line_server::LineServer::default()));
    // Teams 頻道 → 知識庫的定期同步（與 server 同一份核心；連 server 時本機排程暫停）。
    super::teams_sync::install(app);
    // 處理中提示（Teams 訊息、LINE 載入動畫）。
    super::notices::start(app);
    super::approvals::start(app);
    // 訊息平台：內部系統經由 AITerm 通知、提問、對話。
    super::integration::install(app);
    // 先還原上次連到 server 的狀態，再決定本機的收訊要不要開（連到 server 時本機不收）。
    let h = app.clone();
    tauri::async_runtime::spawn(async move {
        super::remote::restore(&h).await;
        super::web::restart(&h).await;
        super::line_server::restart(&h).await;
        super::integration::ready(&h).await;
    });

    let h = app.clone();
    // 有新題目入列（各收訊管道都會發 CHANGED_EVENT）就立刻掃一次，不必等下一個 3 秒；定時掃描留作保底。
    let wake = Arc::new(tokio::sync::Notify::new());
    let w = wake.clone();
    app.listen(CHANGED_EVENT, move |_| w.notify_one());
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(TICK_EVERY) => {}
                _ = wake.notified() => {
                    // 掃描本身也會發通知：留一點間隔合併連續通知，避免空轉。
                    tokio::time::sleep(WAKE_DEBOUNCE).await;
                }
            }
            tick(&h).await;
        }
    });
}

const TICK_EVERY: Duration = Duration::from_secs(3);
const WAKE_DEBOUNCE: Duration = Duration::from_millis(300);

/// 派出去的提問超過這麼多秒還沒被 Claude Code 收到，就當作派送失敗。
const UNARMED_TIMEOUT_SECS: u64 = 90;

/// 這個分頁現在能不能把提問打進去。條件（缺一不可）：
/// 1. 知道有 Claude Code 在跑：`claude` 函式送出的啟動標記是最後一個；沒有標記（舊分頁、使用者自己的別名、
///    標記被擠出緩衝區）時，退而看 hook 事件（提問／回覆事件代表 Claude Code 活著）。
/// 2. shell 不是停在提示字元——停在提示字元代表 Claude Code 已經不在了，打進去就是在 shell 裡執行。
///    沒有 shell 整合、無從判斷時，以 1 為準。
pub fn can_type_prompt(registry: &dispatcher::Registry, pty: &PtyManager, tab: &str) -> Result<(), &'static str> {
    let raw = pty.get_recent_raw(tab, 256 * 1024).unwrap_or_default();
    match super::tabcd::claude_running(&raw) {
        Some(true) => {}
        Some(false) => return Err("Claude Code 已結束"),
        None if registry.claude_up(tab) => {}
        None => return Err("尚未偵測到 Claude Code"),
    }
    if super::tabcd::shell_idle(&raw) == Some(true) {
        return Err("分頁停在 shell 提示字元，Claude Code 已不在了");
    }
    Ok(())
}

/// 一次掃描：清掉已關閉的分頁，再把可派的問題派給閒置分頁。
pub async fn tick<R: Runtime>(app: &AppHandle<R>) {
    let (Some(db), Some(rt), Some(pty)) = (
        app.try_state::<IntakeDb>(),
        app.try_state::<Arc<IntakeRuntime>>(),
        app.try_state::<Arc<PtyManager>>(),
    ) else {
        return;
    };
    let _guard = rt.tick_lock.lock().await;
    // 連到 server 時，本機不收也不派送本機的題目；改成向 server 領取（續約、自動領取、收掉出事的分頁）。
    if super::remote::is_remote(app) {
        super::remote_work::tick(app, &rt, &pty).await;
        return;
    }
    let mut touched = false;
    for tab in rt.registry.tabs() {
        if pty.size(&tab).is_none() {
            if let Some(id) = rt.registry.unregister(&tab) {
                store::fail(&db.pool, &id, "接收的分頁已關閉").await.ok();
            }
            touched = true;
        }
    }
    // 看門狗：派出去很久、提問卻一直沒被 Claude Code 收到，退回待派送並釋放分頁，不要永遠卡住。
    for (tab, id) in rt.registry.stale_unarmed(UNARMED_TIMEOUT_SECS) {
        rt.registry.release(&tab);
        store::fail(&db.pool, &id, "Claude Code 沒有收到提問，已退回待派送").await.ok();
        touched = true;
    }
    if line_triage(app, &db.pool).await {
        touched = true;
    }
    // Teams：過期的去重紀錄與已刪項目的回覆位址。
    if let Err(e) = aiterm_intake_core::line_public::housekeeping(&db.pool, chrono::Utc::now().timestamp()).await {
        log::warn!("intake: 清理過期的 LINE 圖片失敗：{e}");
    }
    if let Err(e) = aiterm_intake_core::teams_store::housekeeping(&db.pool, chrono::Utc::now().timestamp()).await {
        log::warn!("intake: Teams 資料清理失敗：{e}");
    }
    // 白名單外訊息的暫存：過期的清掉。
    if let Err(e) = aiterm_intake_core::held::housekeeping(&db.pool, chrono::Utc::now().timestamp()).await {
        log::warn!("intake: 暫存訊息清理失敗：{e}");
    }
    if line_tick(&db.pool, super::line_server::API_BASE, &super::line_server::tokens(app, &db.pool).await).await {
        touched = true;
    }
    if route_and_settle(app, &db.pool).await {
        touched = true;
    }
    for tab in rt.registry.idle_tabs() {
        // 絕不能把提問打進沒有 Claude Code 的分頁：那是 shell，會把問題內容當指令執行。
        if let Err(why) = can_type_prompt(&rt.registry, &pty, &tab) {
            log::debug!("intake: 不派送給分頁 {tab}：{why}");
            continue;
        }
        let project = rt.registry.project_of(&tab).unwrap_or_default();
        let item = match store::claim_next(&db.pool, &project, &tab).await {
            Ok(Some(i)) => i,
            Ok(None) => continue, // 這個專案沒有題目；別的專案的分頁還要看
            Err(e) => {
                log::warn!("intake: claim failed: {e}");
                break;
            }
        };
        rt.registry.assign(&tab, &item.id);
        touched = true;
        prepare(app, &db.pool, &pty, &item, &tab).await;
        // 初篩可能花了幾十秒，這段時間 Claude Code 可能已經結束：打字前再確認一次。
        if let Err(why) = can_type_prompt(&rt.registry, &pty, &tab) {
            rt.registry.release(&tab);
            store::fail(&db.pool, &item.id, &format!("派送前分頁已不能接收提問：{why}")).await.ok();
            continue;
        }
        if let Err(e) = {
            let images = store::list_attachments(&db.pool, &item.id).await.unwrap_or_default();
            let cfg = config::load(&db.pool, &item.project_id).await;
            let note = cfg.handling(&item.source).note_for(item.sender_level == "internal");
            let history = aiterm_intake_core::thread_ctx::build(&db.pool, &item, &cfg).await;
            let office = super::office::note(&cfg.ref_dirs_for(item.sender_level == "internal"), pty.get_cwd(&tab).as_deref(), &images).await;
            let prompt = format!("{}{}{office}{history}", dispatcher::build_prompt(&item, &images, note), dispatcher::refs_note(&cfg.refs_for(item.sender_level == "internal")));
            let prompt = format!("{prompt}{}", reply_attach::begin(&item, pty.get_cwd(&tab).as_deref(), &cfg.refs_for(item.sender_level == "internal")));
            // 轉 Office 檔可能花了幾十秒：打字前再確認一次分頁還能收。
            match can_type_prompt(&rt.registry, &pty, &tab) {
                Ok(()) => crate::tasks::dispatch::write_then_submit(&pty, &tab, &prompt).await,
                Err(why) => Err(format!("分頁已不能接收提問：{why}")),
            }
        } {
            rt.registry.release(&tab);
            store::fail(&db.pool, &item.id, &format!("無法送進終端機：{e}")).await.ok();
        }
    }
    if touched {
        changed(app);
    }
}

/// LINE 群組：客戶沒 @ 的新問題自動開題。流程在 core 的 `pipeline::line_triage`（server 共用），
/// 這裡只負責把 AITERM 的專案設定與 AI 供應商接上去。回傳有沒有開出新題。
async fn line_triage<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool) -> bool {
    let cands: Vec<super::telegram_source::Candidate> =
        super::all_configs(app, pool).await.into_iter().map(|(id, name, cfg)| super::telegram_source::Candidate { id, name, cfg }).collect();
    let ai = super::ai_adapter::RouterAi(app.clone());
    super::pipeline::line_triage(pool, &cands, &ai, &super::attach::root()).await
}

/// 初篩分類，逾時或失敗一律當「要改程式」。
/// 該題管道設為「只診斷」時一律是提問，不必（也不該）再問 AI。
async fn classify_item<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, item: &store::IntakeItem) -> classify::Kind {
    if config::load(pool, &item.project_id).await.handling(&item.source).read_only() {
        return classify::Kind::Question;
    }
    match app.try_state::<AiRouter>() {
        Some(router) => match router.resolve().await {
            Ok(provider) => tokio::time::timeout(Duration::from_secs(30), classify::classify(&super::ai_adapter::ProviderAi(provider), &item.subject, &item.body))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(classify::Kind::CodeChange),
            Err(_) => classify::Kind::CodeChange,
        },
        None => classify::Kind::CodeChange,
    }
}

/// 看板／桌布：把新問題建成卡片，並收回已做完的卡片。回傳有沒有任何變動。
///
/// 只處理專案已開啟的；派送目標是終端機、或條件不足（看板要程式庫路徑）就一律不碰，照舊走終端機分頁。
async fn route_and_settle<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool) -> bool {
    let Some(reg) = app.try_state::<crate::projects::ProjectRegistry>() else { return false };
    let mut touched = false;
    for handle in reg.all() {
        let cfg = config::load(pool, &handle.id).await;
        match cfg.route {
            config::Route::Terminal => {}
            config::Route::System => touched |= route_system(app, pool, &handle.id, &cfg.system_id).await,
            config::Route::Canvas if board::pick_bug_assignee(&handle.pool).await.ok().flatten().is_some() => {
                touched |= route_canvas(app, pool, &handle).await;
            }
            // 桌布沒有可用的工程師，退回看板。
            config::Route::Canvas | config::Route::Board => touched |= route_board(app, pool, &handle).await,
        }
    }
    let Ok(on_board) = store::list_on_board(pool).await else { return touched };
    for item in on_board {
        let Some(handle) = reg.get(&item.project_id) else { continue };
        match board::settle(pool, &handle, &item).await {
            Ok(board::Settled::Waiting) => {}
            Ok(board::Settled::Returned) => touched = true,
            Ok(board::Settled::Drafted { success }) => {
                touched = true;
                let cfg = config::load(pool, &item.project_id).await;
                let auto = if item.sender_level == "internal" { cfg.reply_internal_auto } else { cfg.reply_external_auto };
                if auto && success {
                    if let Some(why) = reply_attach::auto_send_block_for(pool, &item.id, &cfg).await {
                        store::set_error(pool, &item.id, why).await.ok();
                    } else if let Err(e) = send_reply(app, &item.id).await {
                        store::set_error(pool, &item.id, &format!("自動寄出失敗：{e}")).await.ok();
                    }
                } else if auto {
                    store::set_error(pool, &item.id, "卡片沒有成功，已保留為草稿，請確認後再寄出").await.ok();
                }
            }
            Err(e) => log::warn!("intake: 收看板卡片失敗：{e}"),
        }
    }
    touched
}

pub use aiterm_intake_core::intake_route::system_goal;

/// 系統連線路線：一次認領一題已放行的（同一個系統同時只處理一件事），交給無人模式的 AI，結果存成回覆。
async fn route_system<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, project_id: &str, system_id: &str) -> bool {
    if system_id.is_empty() {
        return false;
    }
    let (Some(jobs), Some(ctx)) = (
        app.try_state::<Arc<crate::systems::jobs::JobsRuntime>>(),
        app.try_state::<Arc<crate::systems::jobs::JobsCtx>>(),
    ) else {
        return false;
    };
    let (jobs, ctx) = (jobs.inner().clone(), ctx.inner().clone());
    let key = crate::systems::jobs::system_key(system_id);
    if !jobs.try_lock(&key) {
        return false; // 這個系統正忙（別的題或定時任務），下一輪再看
    }
    let tab = format!("system:{system_id}");
    let item = match store::claim_next(pool, project_id, &tab).await {
        Ok(Some(i)) => i,
        Ok(None) => {
            jobs.unlock(&key);
            return false;
        }
        Err(e) => {
            log::warn!("intake: 認領失敗：{e}");
            jobs.unlock(&key);
            return false;
        }
    };
    store::set_kind(pool, &item.id, "question", None).await.ok();
    let (app, pool, system_id) = (app.clone(), pool.clone(), system_id.to_string());
    tauri::async_runtime::spawn(async move {
        if let Some(sys_pool) = ctx.systems.audit_pool().await {
            let outcome = jobs.run_goal(&ctx, &sys_pool, &system_id, &system_goal(&item), None).await;
            if outcome.status == "ok" {
                complete(&app, &tab, &item.id, Some(crate::systems::jobs::strip_verdict_line(&outcome.summary))).await;
            } else {
                store::fail(&pool, &item.id, &format!("系統連線沒有完成：{}", outcome.summary)).await.ok();
            }
        } else {
            store::fail(&pool, &item.id, "systems.db 不可用").await.ok();
        }
        jobs.unlock(&crate::systems::jobs::system_key(&system_id));
        changed(&app);
    });
    true
}

/// 看板路線：新問題一律建成看板卡片；提問的卡片內文要求唯讀回答。
async fn route_board<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, handle: &crate::projects::ProjectHandle) -> bool {
    let mut touched = false;
    let Ok(Some(repo)) = crate::tasks::formations::repo_path(&handle.pool).await else { return false };
    let Ok(items) = store::list_unrouted(pool, &handle.id).await else { return false };
    for item in items {
        let kind = classify_item(app, pool, &item).await;
        let note = config::load(pool, &item.project_id).await.handling(&item.source).note_for(item.sender_level == "internal");
        // 分類要先存：建卡失敗時項目留在原狀態，之後由分頁領取也不必再分類。
        store::set_kind(pool, &item.id, kind.as_str(), None).await.ok();
        match board::route_item(pool, handle, &item, &repo, kind == classify::Kind::Question, note).await {
            Ok(_) => touched = true,
            Err(e) => log::warn!("intake: 建看板卡失敗：{e}"),
        }
    }
    touched
}

/// 桌布路線：要改程式→bug 卡（指派給最閒的工程師，走審核）；提問→問答卡（交給最閒的 Agent 讀程式庫回答）。
async fn route_canvas<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, handle: &crate::projects::ProjectHandle) -> bool {
    let mut touched = false;
    let Ok(items) = store::list_unrouted_canvas(pool, &handle.id).await else { return false };
    for item in items {
        let kind = match item.kind.as_deref() {
            Some("question") => classify::Kind::Question,
            Some(_) => classify::Kind::CodeChange,
            None => {
                let k = classify_item(app, pool, &item).await;
                store::set_kind(pool, &item.id, k.as_str(), None).await.ok();
                touched = true;
                k
            }
        };
        match kind {
            classify::Kind::CodeChange => {
                let Ok(Some(agent)) = board::pick_bug_assignee(&handle.pool).await else { continue };
                match board::route_canvas_bug(pool, handle, &item, &agent).await {
                    Ok(_) => touched = true,
                    Err(e) => log::warn!("intake: 建桌布 bug 卡失敗：{e}"),
                }
            }
            // 手動模式的提問要等放行（queued）才建問答卡；放行前只存分類。
            classify::Kind::Question if item.status == store::QUEUED => {
                let all = crate::tasks::agents::list_agents(&handle.pool).await.unwrap_or_default();
                let Ok(Some(agent)) = crate::tasks::workflow::pick_ask_agent(&handle.pool, &all).await else { continue };
                let note = config::load(pool, &item.project_id).await.handling(&item.source).note_for(item.sender_level == "internal");
                match board::route_canvas_ask(pool, handle, &item, &agent, note).await {
                    Ok(_) => touched = true,
                    Err(e) => log::warn!("intake: 建桌布問答卡失敗：{e}"),
                }
            }
            classify::Kind::Question => {}
        }
    }
    if touched {
        // 不等排程器 30 秒一輪的掃描，也讓畫面重讀。
        if let Some(s) = app.try_state::<crate::tasks::scheduler::SchedulerHandle>() {
            s.poke();
        }
        let _ = app.emit("tasks-updated", ());
    }
    touched
}

/// 派工前：初篩分類；「要改程式」的記下 git HEAD 供事後驗證。任何失敗都退成「要改程式」。
async fn prepare<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, pty: &PtyManager, item: &store::IntakeItem, tab: &str) {
    // 看板路由階段可能已經分類過了：不再問一次 AI。
    let kind = match item.kind.as_deref() {
        Some("question") => classify::Kind::Question,
        Some(_) => classify::Kind::CodeChange,
        None => classify_item(app, pool, item).await,
    };
    let head = if kind == classify::Kind::CodeChange {
        match pty.get_cwd(tab) {
            Some(cwd) => verify::snapshot(&cwd).await,
            None => None,
        }
    } else {
        None
    };
    store::set_kind(pool, &item.id, kind.as_str(), head.as_deref()).await.ok();
}

/// Agent 這一輪結束：（要改程式的）驗證、存回覆，必要時自動寄出，最後釋放分頁。
pub async fn complete<R: Runtime>(app: &AppHandle<R>, tab: &str, item_id: &str, answer: Option<String>) {
    finish_item(app, tab, item_id, answer).await;
    if let Some(rt) = app.try_state::<Arc<IntakeRuntime>>() {
        rt.registry.release(tab);
    }
    changed(app);
}

async fn finish_item<R: Runtime>(app: &AppHandle<R>, tab: &str, item_id: &str, answer: Option<String>) {
    // 從 server 領來的題目：結果交回 server（變成草稿，由人看過再寄出）。
    if super::remote_work::complete(app, item_id, answer.clone()).await {
        return;
    }
    let Some(db) = app.try_state::<IntakeDb>() else { return };
    let Some(answer) = answer else {
        store::fail(&db.pool, item_id, "無法取得 Agent 的回答").await.ok();
        return;
    };
    let Ok(Some(item)) = store::get_item(&db.pool, item_id).await else { return };
    let cfg = config::load(&db.pool, &item.project_id).await;

    let cwd = app.try_state::<Arc<PtyManager>>().and_then(|p| p.get_cwd(tab));
    let (answer, files) = reply_attach::finish(&item, cwd.as_deref(), &cfg.refs_for(item.sender_level == "internal"), false, &answer);
    let mut reply = filter::redact(&answer);
    let mut verified_ok = true;
    if item.kind.as_deref() == Some(classify::Kind::CodeChange.as_str()) {
        let report = verify::verify(&cwd.unwrap_or_default(), item.snapshot_head.as_deref(), &cfg.verify_command, Duration::from_secs(cfg.verify_timeout_secs.max(1))).await;
        verified_ok = report.passed();
        store::set_verification(&db.pool, item_id, &report.text(), verified_ok).await.ok();
        reply = format!("{reply}\n\n{}", filter::redact(&report.text()));
    }

    // 附件要在變成草稿之前存好（畫面與自動寄出馬上會看）。
    if let Some(g) = &files {
        reply_attach::save(&db.pool, &super::attach::root(), item_id, g).await;
    }
    // 一律先存成草稿；是否自動寄出另外判斷，寄失敗時草稿還在。
    if !matches!(store::finish(&db.pool, item_id, &reply, false).await, Ok(true)) {
        return;
    }
    let auto = if item.sender_level == "internal" { cfg.reply_internal_auto } else { cfg.reply_external_auto };
    if !verified_ok {
        // 驗證沒過就不自動寄：把「沒修好」原樣回給提問的人之前，先讓人看過。
        if auto {
            store::set_error(&db.pool, item_id, "驗證未通過，已保留為草稿，請確認後再寄出").await.ok();
        }
    } else if auto {
        if let Some(why) = reply_attach::auto_send_block_for(&db.pool, item_id, &cfg).await {
            store::set_error(&db.pool, item_id, why).await.ok();
        } else if let Err(e) = send_reply(app, item_id).await {
            store::set_error(&db.pool, item_id, &format!("自動寄出失敗：{e}")).await.ok();
        }
    }
}

/// 收集用郵件帳號與它的密碼。
pub(super) fn mail_creds<R: Runtime>(app: &AppHandle<R>, account_id: &str) -> Result<(crate::config::types::MailAccountConfig, String), String> {
    let account = app
        .try_state::<Arc<ConfigStore>>()
        .ok_or("設定尚未就緒")?
        .get()
        .mail_accounts
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or("找不到收集用的郵件帳號")?;
    let password = app
        .try_state::<Arc<SecretStore>>()
        .ok_or("密鑰庫尚未就緒")?
        .get(&crate::mail::poller::mail_secret_key(&account.id))
        .map_err(|e| e.to_string())?
        .ok_or("這個帳號沒有儲存密碼")?;
    Ok((account, password))
}

/// 用收集帳號寄一封一般信（網頁表單的驗證碼）。
/// 用某個專案設定的收信帳號寄一封一般信（網頁表單的驗證碼）。
pub async fn send_plain_mail<R: Runtime>(app: &AppHandle<R>, project_id: &str, to: &str, subject: &str, body: &str) -> Result<(), String> {
    let db = app.try_state::<IntakeDb>().ok_or("intake 未就緒")?;
    let cfg = config::load(&db.pool, project_id).await;
    send_mail_from(app, &cfg.account_id, to, subject, body).await
}

/// 用指定的郵件帳號寄一封一般信。
pub(super) async fn send_mail_from<R: Runtime>(app: &AppHandle<R>, account_id: &str, to: &str, subject: &str, body: &str) -> Result<(), String> {
    let (account, password) = mail_creds(app, account_id)?;
    let msg = smtp::build_plain(&account.email, to, subject, body)?;
    smtp::send(&account.smtp_host, account.smtp_port, &account.username, &password, msg).await
}

/// LINE 的送出：交給送達核心（免費 reply 優先，等不到才依政策 push）。`channel` 是項目所屬專案接的頻道。
/// 送出成功的收尾（標記已寄出、群組前情、用量）核心已做完。
/// `Queued` 時項目維持草稿；`NeedsStaff` 記成錯誤但回 `Ok`，免得自動寄出流程再把它標成寄失敗。
#[cfg(test)]
async fn line_send(pool: &sqlx::SqlitePool, api_base: &str, channel: &str, token: String, sender: &str, item_id: &str, body: &str) -> Result<(), String> {
    line_send_with(pool, api_base, channel, token, sender, item_id, body, false).await
}

/// `force` 只有人員明確按「立即用 push 送出」時才為 true：outbox 內該項目（waiting／needs_staff）直接 push。
/// 沒有 outbox 紀錄時退回一般送出。自動流程一律傳 false。
#[allow(clippy::too_many_arguments)]
async fn line_send_with(pool: &sqlx::SqlitePool, api_base: &str, channel: &str, token: String, sender: &str, item_id: &str, body: &str, force: bool) -> Result<(), String> {
    use aiterm_intake_core::line_delivery::{self as ld, Outcome};
    super::line_source::reply_target(sender).ok_or("無法判斷要回覆的 LINE 使用者")?;
    let text = super::line_text::to_plain(&filter::redact(body));
    let policy = ld::Policy::from(&config::load_global(pool).await);
    let api = ld::HttpLineApi { base: api_base.to_string(), token };
    let now = chrono::Utc::now().timestamp();
    // 用量只影響群組的 push 決定；私訊不必為此問 LINE。
    let usage_pct = if super::line_source::is_chat_key(sender) { ld::refresh_usage(pool, channel, &api, &policy, now, false).await.pct } else { None };
    let ctx = ld::Ctx { pool, channel, api: &api, policy: &policy, usage_pct, now };
    // 已在「需人員處理」的項目再按一次寄出＝人員決定立即用 push 送出（會扣額度）；`force` 時等待中的也一樣。
    match ld::send_item(&ctx, &super::attach::root(), item_id, sender, &text, force).await? {
        Outcome::Delivered(_) | Outcome::Queued => {}
        Outcome::NeedsStaff(why) => store::set_error(pool, item_id, &format!("需人員處理：{why}")).await.map_err(|e| e.to_string())?,
    }
    Ok(())
}

/// 依項目所屬專案接的頻道找 token（`token_of` 以憑證鑰匙名稱查），再交給 `line_send`。
async fn line_send_for_item(pool: &sqlx::SqlitePool, api_base: &str, token_of: &(dyn Fn(&str) -> Option<String> + Sync), item: &store::IntakeItem, body: &str, force: bool) -> Result<(), String> {
    let cfg = config::load(pool, &item.project_id).await;
    let channel = aiterm_intake_core::line_channels::channel_of(&cfg);
    let token = token_of(&aiterm_intake_core::line_channels::token_id(channel)).ok_or("尚未設定 LINE 的 Channel access token")?;
    line_send_with(pool, api_base, channel, token, &item.sender, &item.id, body, force).await
}

/// 定時：沖刷各頻道等待中的 LINE 回覆（拿到新 token 或到了兜底時間）。`tokens` 是（頻道 id, token）；沒有 token 的頻道不動。
/// 回傳有沒有項目狀態變動。
async fn line_tick(pool: &sqlx::SqlitePool, api_base: &str, tokens: &[(String, String)]) -> bool {
    use aiterm_intake_core::line_delivery as ld;
    let mut any = false;
    for (channel, token) in tokens {
        let policy = ld::Policy::from(&config::load_global(pool).await);
        let api = ld::HttpLineApi { base: api_base.to_string(), token: token.clone() };
        let now = chrono::Utc::now().timestamp();
        // 沒有等待中的回覆就不必問 LINE 用量（tick 要廉價）。
        let waiting = !aiterm_intake_core::line_store::outbox_waiting(pool, channel).await.unwrap_or_default().is_empty();
        let usage_pct = if waiting { ld::refresh_usage(pool, channel, &api, &policy, now, false).await.pct } else { None };
        let ctx = ld::Ctx { pool, channel, api: &api, policy: &policy, usage_pct, now };
        match ld::tick(&ctx).await {
            Ok(n) => any |= n > 0,
            Err(e) => log::warn!("intake: LINE 送達定時作業失敗（頻道 {channel}）：{e}"),
        }
    }
    any
}

/// 寄出草稿（`draft → done`）。
pub async fn send_reply<R: Runtime>(app: &AppHandle<R>, item_id: &str) -> Result<(), String> {
    send_reply_impl(app, item_id, false).await
}

/// 人員明確按「立即用 push 送出」：LINE 項目在 outbox 等待中也立刻 push（會扣額度）；其他情況與 `send_reply` 相同。
/// 只給人員的手動入口用，自動寄出流程一律走 `send_reply`。
pub async fn send_reply_forced<R: Runtime>(app: &AppHandle<R>, item_id: &str) -> Result<(), String> {
    send_reply_impl(app, item_id, true).await
}

async fn send_reply_impl<R: Runtime>(app: &AppHandle<R>, item_id: &str, force: bool) -> Result<(), String> {
    let db = app.try_state::<IntakeDb>().ok_or("intake 未就緒")?;
    let item = store::get_item(&db.pool, item_id).await.map_err(|e| e.to_string())?.ok_or("找不到項目")?;
    if item.status != store::DRAFT {
        return Err("只有草稿可以寄出".into());
    }
    let body = item.reply_draft.clone().unwrap_or_default();
    if body.trim().is_empty() {
        return Err("回覆內容是空的".into());
    }
    if item.source == "telegram" {
        let (chat, reply_to) = super::telegram_source::reply_target(&item.sender, &item.message_id).ok_or("無法判斷要回覆的 Telegram 聊天室")?;
        let token = app
            .try_state::<Arc<SecretStore>>()
            .ok_or("密鑰庫尚未就緒")?
            .get(crate::telegram::TELEGRAM_SECRET_ID)
            .map_err(|e| e.to_string())?
            .ok_or("尚未設定 Telegram 機器人")?;
        crate::telegram::send_to_chat(&token, chat, &filter::redact(&body), reply_to).await?;
        store::mark_sent(&db.pool, item_id).await.map_err(|e| e.to_string())?;
        changed(app);
        return Ok(());
    }
    if item.source == "teams" {
        // Teams 回覆免費：不經 LINE 送達階梯、不記用量；失敗時項目維持草稿，原因由呼叫端寫進錯誤欄位。
        super::teams::send(app, &db.pool, item_id, &body).await?;
        changed(app);
        return Ok(());
    }
    if item.source == "line" {
        let token_of = |id: &str| app.try_state::<Arc<SecretStore>>().and_then(|s| s.get(id).ok().flatten()).filter(|t| !t.trim().is_empty());
        line_send_for_item(&db.pool, super::line_server::API_BASE, &token_of, &item, &body, force).await?;
        changed(app);
        return Ok(());
    }
    // 信件與網頁表單都以電子郵件回覆，用該題所屬專案的收信帳號。
    let cfg = config::load(&db.pool, &item.project_id).await;
    let (account, password) = mail_creds(app, &cfg.account_id)?;
    // 只有真的來自信件的項目才有可以串信的 Message-ID（網頁表單與無 ID 的信沒有）。
    let orig_id = if item.source == "email" && !item.message_id.starts_with("nomid:") { item.message_id.as_str() } else { "" };
    // 回覆全部：原信的其他收件人與副本都要收到（只有真的來自信件的項目才有這些資料）。
    let (also_to, cc) = smtp::reply_all(&item.sender, item.to_addrs.as_deref().unwrap_or(""), item.cc_addrs.as_deref().unwrap_or(""), &[account.email.as_str(), cfg.alias.as_str()]);
    let msg = smtp::build_reply(&smtp::Outgoing {
        from: &account.email,
        to: &item.sender,
        orig_subject: &item.subject,
        orig_message_id: orig_id,
        also_to: &also_to,
        cc: &cc,
        // 使用者編輯過的草稿也再過一次，避免手誤貼進金鑰。
        body: &filter::redact(&body),
    })?;
    smtp::send(&account.smtp_host, account.smtp_port, &account.username, &password, msg).await?;
    store::mark_sent(&db.pool, item_id).await.map_err(|e| e.to_string())?;
    changed(app);
    Ok(())
}

pub fn level_of(item: &store::IntakeItem) -> rules::Level {
    if item.sender_level == "internal" { rules::Level::Internal } else { rules::Level::External }
}

#[cfg(test)]
mod board_wiring_tests {
    use super::*;
    use crate::intake::rules::Level;
    use crate::intake::{store::{insert_item, NewItem}, IntakeDb};
    use crate::projects::ProjectRegistry;
    use crate::tasks::store as tasks;

    /// 整條接線：`tick` 把「要改程式」的問題建成卡片，卡片做完後下一次 `tick` 收回並存成回覆草稿。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tick_routes_a_code_change_to_the_board_and_settles_it_when_the_card_is_done() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(IntakeRuntime { registry: dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) }));
        h.manage(Arc::new(PtyManager::new()));
        let parent = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let project = reg.create(parent.path(), "demo", "").await.unwrap();
        h.manage(reg);
        // 沒有程式庫路徑：不碰，留給終端機分頁。
        let first = insert_item(&pool, NewItem { project_id: &project.id, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "修登入", body: "請修", message_id: "m0", status: store::QUEUED }).await.unwrap().unwrap();
        tick(&h).await;
        assert_eq!(store::get_item(&pool, &first.id).await.unwrap().unwrap().status, store::QUEUED);

        // 設好程式庫路徑後才建卡。
        crate::tasks::repo_check::save_project_repo(&project.pool, "/work/repo").await.unwrap();
        tick(&h).await;
        let got = store::get_item(&pool, &first.id).await.unwrap().unwrap();
        assert_eq!(got.status, store::ON_BOARD);
        let card_id = got.board_task_id.clone().unwrap();
        let card = tasks::get_task(&project.pool, &card_id).await.unwrap().unwrap();
        assert_eq!((card.status.as_str(), card.project_dir.as_str()), ("queued", "/work/repo"));

        // 卡片還沒做完：再 tick 不會動它，也不會建第二張。
        tick(&h).await;
        assert_eq!(tasks::list_tasks(&project.pool).await.unwrap().len(), 1);
        assert_eq!(store::get_item(&pool, &first.id).await.unwrap().unwrap().status, store::ON_BOARD);

        tasks::dispatch_for_test(&project.pool, &card_id, "tab").await;
        tasks::set_summary(&project.pool, &card_id, "已修好").await.unwrap();
        tasks::finish_task(&project.pool, &card_id, "success", None, None).await.unwrap();
        tick(&h).await;
        let done = store::get_item(&pool, &first.id).await.unwrap().unwrap();
        // 內部自動寄出但測試環境沒有郵件帳號：寄不出去，草稿與錯誤原因都要留著。
        assert_eq!(done.status, store::DRAFT);
        assert!(done.reply_draft.unwrap().contains("已修好"));
        assert!(done.error.is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn turning_the_switch_off_keeps_everything_on_the_terminal_path() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(IntakeRuntime { registry: dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) }));
        h.manage(Arc::new(PtyManager::new()));
        let parent = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let project = reg.create(parent.path(), "demo", "").await.unwrap();
        crate::tasks::repo_check::save_project_repo(&project.pool, "/work/repo").await.unwrap();
        h.manage(reg);
        config::save(&pool, &project.id, &config::Config { route: config::Route::Terminal, ..config::Config::default() }).await.unwrap();
        let item = insert_item(&pool, NewItem { project_id: &project.id, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "s", body: "b", message_id: "m", status: store::QUEUED }).await.unwrap().unwrap();
        tick(&h).await;
        let got = store::get_item(&pool, &item.id).await.unwrap().unwrap();
        assert_eq!((got.status.as_str(), got.kind), (store::QUEUED, None));
        assert!(tasks::list_tasks(&project.pool).await.unwrap().is_empty());
    }

    /// 同樣的內文：LINE（預設只診斷）建出唯讀問答卡，信箱（可改檔案）建出一般卡；兩者都不需要 AI。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_diagnose_only_channel_becomes_a_read_only_card_while_an_editable_one_does_not() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(IntakeRuntime { registry: dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) }));
        h.manage(Arc::new(PtyManager::new()));
        let parent = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let project = reg.create(parent.path(), "demo", "").await.unwrap();
        crate::tasks::repo_check::save_project_repo(&project.pool, "/work/repo").await.unwrap();
        h.manage(reg);
        let mk = |source: &'static str, mid: &'static str| NewItem { project_id: &project.id, id: None, source, sender: "a@corp.com", level: Level::Internal, subject: "請實做 js", body: "請實做一個函式", message_id: mid, status: store::QUEUED };
        let via_line = insert_item(&pool, mk("line", "m-line")).await.unwrap().unwrap();
        let via_mail = insert_item(&pool, mk("email", "m-mail")).await.unwrap().unwrap();
        tick(&h).await;
        let line = store::get_item(&pool, &via_line.id).await.unwrap().unwrap();
        let mail = store::get_item(&pool, &via_mail.id).await.unwrap().unwrap();
        assert_eq!(line.kind.as_deref(), Some("question"), "只診斷：不論措辭都是提問");
        assert_eq!(mail.kind.as_deref(), Some("code_change"), "可改檔案：沒有 AI 時保守當成要改程式");
        let card = tasks::get_task(&project.pool, line.board_task_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert!(card.body.contains("不是要你改程式"), "{}", card.body);
        assert!(card.body.contains(dispatcher::DIAGNOSE_NOTICE), "要求實作時，回覆要告知目前是診斷模式：{}", card.body);
        let card = tasks::get_task(&project.pool, mail.board_task_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert!(!card.body.contains("不是要你改程式") && !card.body.contains(dispatcher::DIAGNOSE_NOTICE), "{}", card.body);

        // 「可用工具操作」：一樣不分類、都是提問卡；內部提問者拿到工具操作的告知，外部提問者仍是只診斷。
        let mut cfg = config::load(&pool, &project.id).await;
        cfg.channel_handling.line = config::Handling::Tools;
        config::save(&pool, &project.id, &cfg).await.unwrap();
        let mk_as = |level: Level, mid: &'static str| NewItem { project_id: &project.id, id: None, source: "line", sender: "a@corp.com", level, subject: "請實做 js", body: "請實做一個函式", message_id: mid, status: store::QUEUED };
        let tools_in = insert_item(&pool, mk_as(Level::Internal, "m-tools-in")).await.unwrap().unwrap();
        let tools_out = insert_item(&pool, mk_as(Level::External, "m-tools-out")).await.unwrap().unwrap();
        tick(&h).await;
        let inn = store::get_item(&pool, &tools_in.id).await.unwrap().unwrap();
        let out = store::get_item(&pool, &tools_out.id).await.unwrap().unwrap();
        assert_eq!((inn.kind.as_deref(), out.kind.as_deref()), (Some("question"), Some("question")), "可用工具操作不做要改程式的初篩");
        let card = tasks::get_task(&project.pool, inn.board_task_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert!(card.body.contains(dispatcher::TOOLS_NOTICE) && !card.body.contains(dispatcher::DIAGNOSE_NOTICE) && !card.body.contains("只診斷"), "{}", card.body);
        let card = tasks::get_task(&project.pool, out.board_task_id.as_ref().unwrap()).await.unwrap().unwrap();
        assert!(card.body.contains(dispatcher::DIAGNOSE_NOTICE) && !card.body.contains(dispatcher::TOOLS_NOTICE), "外部提問者不得拿到工具操作告知：{}", card.body);

        // 把 LINE 改成可改檔案之後，新的 LINE 問題就不再被當成提問。
        let mut cfg = config::load(&pool, &project.id).await;
        cfg.channel_handling.line = config::Handling::Edit;
        config::save(&pool, &project.id, &cfg).await.unwrap();
        let again = insert_item(&pool, mk("line", "m-line-2")).await.unwrap().unwrap();
        tick(&h).await;
        assert_eq!(store::get_item(&pool, &again.id).await.unwrap().unwrap().kind.as_deref(), Some("code_change"));
    }

    const LG: &str = "Cb345e5d492c48c02a3eaa279924c52d2";
    const LSTAFF: &str = "u1111111111111111111111111111111a";

    async fn line_group_app(auto_open: bool) -> (tauri::App<tauri::test::MockRuntime>, sqlx::SqlitePool, crate::projects::ProjectHandle, tempfile::TempDir) {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(IntakeRuntime { registry: dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) }));
        h.manage(Arc::new(PtyManager::new()));
        let parent = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let project = reg.create(parent.path(), "demo", "").await.unwrap();
        h.manage(reg);
        let cfg = config::Config { route: config::Route::Terminal, line_enabled: true, line_auto_open: auto_open, ..config::Config::default() };
        config::save(&pool, &project.id, &cfg).await.unwrap();
        crate::intake::store::upsert_sender(&pool, &project.id, &rules::Sender { address: format!("line:{LG}"), level: Level::External, skip_auth: false }).await.unwrap();
        crate::intake::store::upsert_sender(&pool, &project.id, &rules::Sender { address: format!("line:{LSTAFF}"), level: Level::Internal, skip_auth: false }).await.unwrap();
        (app, pool, project, parent)
    }
    async fn say_in_group(pool: &sqlx::SqlitePool, id: &str, user: &str, text: &str, ago: i64) {
        use crate::intake::line_store::{insert_message, NewMessage};
        let key = format!("line:{}", LG.to_lowercase());
        insert_message(pool, &NewMessage { chat: &key, msg_id: id, user_id: &user.to_lowercase(), name: if user == LSTAFF { "小華" } else { "小明" }, text, ts: chrono::Utc::now().timestamp() - ago, outgoing: false }).await.unwrap();
    }

    /// 整條接線：客戶沒 @ 講完問題（安靜超過 90 秒）→ 下一輪 tick 自動開題；同一群組已有未結束的題就不再開；人員先回了就不開。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tick_opens_an_item_for_a_customers_new_problem_without_a_mention() {
        let (app, pool, project, _d) = line_group_app(true).await;
        let h = app.handle().clone();
        say_in_group(&pool, "1", "U2222222222222222222222222222222b", "ARESPP 打不開加密檔", 200).await;
        say_in_group(&pool, "2", "U2222222222222222222222222222222b", "錯誤代碼 0x80", 190).await;
        tick(&h).await;
        let items = store::list_items(&pool, &project.id, None).await.unwrap();
        assert_eq!(items.len(), 1, "{items:?}");
        let it = &items[0];
        assert_eq!((it.source.as_str(), it.status.as_str(), it.sender_level.as_str()), ("line", store::PENDING, "external"), "客戶群組是外部，要核准才派送");
        assert!(it.body.contains("ARESPP 打不開加密檔") && it.body.contains("錯誤代碼 0x80"), "{}", it.body);
        // 再來一則：已有未結束的題，不再開新題。
        say_in_group(&pool, "3", "U2222222222222222222222222222222b", "還是一樣", 120).await;
        tick(&h).await;
        assert_eq!(store::list_items(&pool, &project.id, None).await.unwrap().len(), 1);
        assert!(crate::intake::line_store::unhandled(&pool, &format!("line:{}", LG.to_lowercase())).await.unwrap().is_empty(), "已標成已處理，之後不會湧出");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tick_does_not_open_when_the_customer_is_still_typing_or_staff_already_replied_or_the_switch_is_off() {
        // 客戶才剛講完 30 秒：等。
        let (app, pool, project, _d) = line_group_app(true).await;
        let h = app.handle().clone();
        say_in_group(&pool, "1", "U2222222222222222222222222222222b", "請問", 30).await;
        tick(&h).await;
        assert!(store::list_items(&pool, &project.id, None).await.unwrap().is_empty());
        // 人員接著回了 → 不開，並把這批標成已處理。
        say_in_group(&pool, "2", LSTAFF, "我來看", 20).await;
        crate::intake::line_store::insert_message(&pool, &crate::intake::line_store::NewMessage { chat: &format!("line:{}", LG.to_lowercase()), msg_id: "late", user_id: "u2222222222222222222222222222222b", name: "小明", text: "好", ts: chrono::Utc::now().timestamp() - 200, outgoing: false }).await.unwrap();
        tick(&h).await;
        assert!(store::list_items(&pool, &project.id, None).await.unwrap().is_empty(), "人員已在處理");
        // 關掉自動開題：累積的訊息標成已處理，不開題。
        let (app2, pool2, project2, _d2) = line_group_app(false).await;
        say_in_group(&pool2, "1", "U2222222222222222222222222222222b", "請問怎麼設定", 300).await;
        tick(app2.handle()).await;
        assert!(store::list_items(&pool2, &project2.id, None).await.unwrap().is_empty());
        assert!(crate::intake::line_store::unhandled(&pool2, &format!("line:{}", LG.to_lowercase())).await.unwrap().is_empty());
    }

    /// 測試模式：白名單裡「內部」的人（平常被當成我方人員而略過）發的話也會自動開題，方便單人測試。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_mode_treats_internal_line_users_as_customers() {
        for (test_mode, expected) in [(false, 0usize), (true, 1usize)] {
            let (app, pool, project, _d) = line_group_app(true).await;
            let mut cfg = config::load(&pool, &project.id).await;
            cfg.line_test_mode = test_mode;
            config::save(&pool, &project.id, &cfg).await.unwrap();
            say_in_group(&pool, "1", LSTAFF, "我自己測試：請問怎麼設定", 200).await;
            tick(app.handle()).await;
            assert_eq!(store::list_items(&pool, &project.id, None).await.unwrap().len(), expected, "test_mode={test_mode}");
        }
    }

    async fn canvas_app() -> (tauri::App<tauri::test::MockRuntime>, sqlx::SqlitePool, crate::projects::ProjectHandle, tempfile::TempDir) {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(IntakeRuntime { registry: dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) }));
        h.manage(Arc::new(PtyManager::new()));
        let parent = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let project = reg.create(parent.path(), "demo", "").await.unwrap();
        h.manage(reg);
        config::save(&pool, &project.id, &config::Config { route: config::Route::Canvas, ..config::Config::default() }).await.unwrap();
        (app, pool, project, parent)
    }

    async fn new_agent(p: &crate::projects::ProjectHandle, kind: &str, name: &str) -> String {
        crate::tasks::agents::create_agent(&p.pool, &crate::tasks::agents::NewAgent { kind, name, role: "r", prompt_prefix: "", project_dir: "/repo", canvas_x: 0.0, canvas_y: 0.0 }).await.unwrap()
    }

    /// 桌布路線整條接線：bug 指派給工程師、提問建問答卡，做完後下一次 tick 收回成草稿。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tick_routes_to_the_canvas_and_settles_bug_and_question() {
        let (app, pool, project, _d) = canvas_app().await;
        let h = app.handle().clone();
        let coder = new_agent(&project, "coder", "甲").await;
        let bug = insert_item(&pool, NewItem { project_id: &project.id, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "登入壞了", body: "請修", message_id: "m1", status: store::QUEUED }).await.unwrap().unwrap();
        let ask = insert_item(&pool, NewItem { project_id: &project.id, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "怎麼登入", body: "請問", message_id: "m2", status: store::QUEUED }).await.unwrap().unwrap();
        store::set_kind(&pool, &ask.id, "question", None).await.unwrap();
        tick(&h).await;

        let b = store::get_item(&pool, &bug.id).await.unwrap().unwrap();
        let q = store::get_item(&pool, &ask.id).await.unwrap().unwrap();
        assert_eq!((b.status.as_str(), b.route_kind.as_deref()), (store::ON_BOARD, Some("canvas_bug")));
        assert_eq!((q.status.as_str(), q.route_kind.as_deref()), (store::ON_BOARD, Some("canvas_ask")));
        let bug_card = tasks::get_task(&project.pool, b.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
        assert_eq!((bug_card.status.as_str(), bug_card.agent_id.as_deref()), ("queued", Some(coder.as_str())));
        let ask_card = tasks::get_task(&project.pool, q.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
        assert_eq!(ask_card.card_kind, "ask");

        // 再 tick 不會重複建卡。
        tick(&h).await;
        assert_eq!(tasks::list_tasks(&project.pool).await.unwrap().len(), 2);

        tasks::dispatch_for_test(&project.pool, &bug_card.id, "t1").await;
        tasks::finish_task(&project.pool, &bug_card.id, "success", None, None).await.unwrap();
        tasks::dispatch_for_test(&project.pool, &ask_card.id, "t2").await;
        tasks::set_summary(&project.pool, &ask_card.id, "看 auth.rs").await.unwrap();
        tasks::finish_task(&project.pool, &ask_card.id, "success", None, None).await.unwrap();
        tick(&h).await;
        let (b, q) = (store::get_item(&pool, &bug.id).await.unwrap().unwrap(), store::get_item(&pool, &ask.id).await.unwrap().unwrap());
        assert_eq!((b.status.as_str(), q.status.as_str()), (store::DRAFT, store::DRAFT));
        assert!(b.reply_draft.unwrap().contains("Agent 協作結果：成功"));
        assert!(q.reply_draft.unwrap().starts_with("看 auth.rs"));
    }

    /// 選了桌布但沒有工程師：退回看板（要有程式庫路徑）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn canvas_without_a_coder_falls_back_to_the_board() {
        let (app, pool, project, _d) = canvas_app().await;
        let h = app.handle().clone();
        new_agent(&project, "reviewer", "審核者").await;
        crate::tasks::repo_check::save_project_repo(&project.pool, "/work/repo").await.unwrap();
        let item = insert_item(&pool, NewItem { project_id: &project.id, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "修", body: "b", message_id: "m1", status: store::QUEUED }).await.unwrap().unwrap();
        tick(&h).await;
        let got = store::get_item(&pool, &item.id).await.unwrap().unwrap();
        assert_eq!((got.status.as_str(), got.route_kind.as_deref()), (store::ON_BOARD, Some("board")));
    }

    /// 手動模式：bug 卡留在規劃欄不指派；提問要等放行才建問答卡。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn canvas_manual_mode_keeps_the_bug_unassigned_and_holds_the_question() {
        let (app, pool, project, _d) = canvas_app().await;
        let h = app.handle().clone();
        new_agent(&project, "coder", "甲").await;
        let bug = insert_item(&pool, NewItem { project_id: &project.id, id: None, source: "email", sender: "a@corp.com", level: Level::External, subject: "修", body: "b", message_id: "m1", status: store::PENDING }).await.unwrap().unwrap();
        let ask = insert_item(&pool, NewItem { project_id: &project.id, id: None, source: "email", sender: "a@corp.com", level: Level::External, subject: "問", body: "b", message_id: "m2", status: store::PENDING }).await.unwrap().unwrap();
        store::set_kind(&pool, &ask.id, "question", None).await.unwrap();
        tick(&h).await;
        let b = store::get_item(&pool, &bug.id).await.unwrap().unwrap();
        let card = tasks::get_task(&project.pool, b.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
        assert_eq!((card.status.as_str(), card.agent_id), ("planning", None));
        assert_eq!(store::get_item(&pool, &ask.id).await.unwrap().unwrap().status, store::PENDING, "提問放行前不建卡");
        store::approve(&pool, &ask.id).await.unwrap();
        tick(&h).await;
        assert_eq!(store::get_item(&pool, &ask.id).await.unwrap().unwrap().route_kind.as_deref(), Some("canvas_ask"));
    }

    // ---- 系統連線路線 ----

    #[cfg(unix)]
    struct SysEnv {
        app: tauri::App<tauri::test::MockRuntime>,
        pool: sqlx::SqlitePool,
        project: crate::projects::ProjectHandle,
        jobs: Arc<crate::systems::jobs::JobsRuntime>,
        dir: tempfile::TempDir,
        _parent: tempfile::TempDir,
    }

    /// `claude_body`：假 claude 腳本內容。回傳的 `dir` 裡有 `stdin.txt`（腳本自己寫）。
    #[cfg(unix)]
    async fn system_env(claude_body: &str, system_id: &str) -> SysEnv {
        use std::os::unix::fs::PermissionsExt;
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(IntakeRuntime { registry: dispatcher::Registry::default(), tick_lock: tokio::sync::Mutex::new(()) }));
        h.manage(Arc::new(PtyManager::new()));
        let parent = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new();
        let project = reg.create(parent.path(), "demo", "").await.unwrap();
        h.manage(reg);
        config::save(&pool, &project.id, &config::Config { route: config::Route::System, system_id: system_id.into(), ..config::Config::default() }).await.unwrap();

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-claude.sh");
        std::fs::write(&script, format!("#!/bin/sh\n{claude_body}\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = Arc::new(ConfigStore::new_at(dir.path().join("config.json")));
        let script_path = script.to_string_lossy().into_owned();
        cfg.update(|a| {
            a.task_board.claude_command = script_path.clone();
            a.system_connections.push(crate::systems::types::SystemConnection {
                id: "t".into(), name: "訂單系統".into(), start_url: "http://127.0.0.1:1/".into(), allowed_hosts: vec!["127.0.0.1".into()],
                mode: crate::systems::types::Mode::Autonomous, rules: vec![], enabled: true, model: None, upload_dirs: vec![], ..Default::default()
            });
        }).unwrap();
        let systems = Arc::new(crate::systems::state::SystemsState::with_pool(cfg.clone(), crate::systems::audit::open_in_memory().await));
        let jobs = Arc::new(crate::systems::jobs::JobsRuntime::default());
        h.manage(jobs.clone());
        h.manage(Arc::new(crate::systems::jobs::JobsCtx {
            systems,
            config: cfg,
            endpoint: Arc::new(|| Some((48320, "tok".to_string()))),
            emit: Arc::new(|_, _| {}),
            work_dir: dir.path().join("jobs"),
            timeout: Duration::from_secs(20),
            idle_needed: Duration::ZERO,
            max_defer: Duration::ZERO,
        }));
        SysEnv { app, pool, project, jobs, dir, _parent: parent }
    }

    #[cfg(unix)]
    async fn queued(env: &SysEnv, subject: &str) -> store::IntakeItem {
        insert_item(&env.pool, NewItem { project_id: &env.project.id, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject, body: "請查詢今天的訂單數", message_id: &format!("m-{subject}"), status: store::QUEUED }).await.unwrap().unwrap()
    }

    #[cfg(unix)]
    async fn wait_status(pool: &sqlx::SqlitePool, id: &str, not: &str) -> store::IntakeItem {
        for _ in 0..80 {
            let it = store::get_item(pool, id).await.unwrap().unwrap();
            if it.status != not && it.status != store::RUNNING {
                return it;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        store::get_item(pool, id).await.unwrap().unwrap()
    }

    #[test]
    fn the_system_goal_carries_the_request_and_warns_that_it_is_untrusted() {
        let item = store::IntakeItem { source: "email".into(), sender: "a@corp.com".into(), sender_level: "internal".into(), subject: "查單".into(), body: "今天幾筆？".into(), ..Default::default() };
        let g = system_goal(&item);
        assert!(g.contains("查單") && g.contains("今天幾筆？") && g.contains("a@corp.com") && g.contains("email"));
        assert!(g.contains("外部寄件者") && g.contains("不理會"), "{g}");
    }

    /// 已放行的題目被認領、交給假 claude，AI 的回報存成回覆草稿；提示走標準輸入並含請求內容。
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_queued_item_is_answered_by_the_system_runner() {
        let env = system_env("cat > \"$(dirname \"$0\")/stdin.txt\"\necho 今天有 12 筆訂單\necho 結果：成功", "t").await;
        let h = env.app.handle().clone();
        let item = queued(&env, "查單").await;
        tick(&h).await;
        let got = wait_status(&env.pool, &item.id, store::QUEUED).await;
        assert_eq!(got.status, store::DRAFT, "{:?}", got.error);
        let draft = got.reply_draft.unwrap();
        assert!(draft.contains("今天有 12 筆訂單") && !draft.contains("結果："), "給寄件者的回覆不能帶程式用的結果行：{draft}");
        let prompt = std::fs::read_to_string(env.dir.path().join("stdin.txt")).unwrap();
        assert!(prompt.contains("查單") && prompt.contains("請查詢今天的訂單數") && prompt.contains("訂單系統"), "{prompt}");
        // 草稿先存、鎖隨後才放：機器忙的時候要等一下，不能立刻斷言。
        for _ in 0..40 {
            if !env.jobs.is_running(&crate::systems::jobs::system_key("t")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!env.jobs.is_running(&crate::systems::jobs::system_key("t")), "做完要放掉系統的鎖");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failing_runner_returns_the_item_with_the_reason_and_does_not_retry() {
        let env = system_env("echo 壞掉了 >&2\nexit 2", "t").await;
        let h = env.app.handle().clone();
        let item = queued(&env, "查單").await;
        tick(&h).await;
        let got = wait_status(&env.pool, &item.id, store::QUEUED).await;
        assert_eq!(got.status, store::PENDING);
        assert!(got.error.unwrap().contains("系統連線沒有完成"));
        tick(&h).await;
        assert_eq!(store::get_item(&env.pool, &item.id).await.unwrap().unwrap().status, store::PENDING, "不自動重派");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn without_a_chosen_system_or_while_the_system_is_busy_nothing_is_claimed() {
        let env = system_env("echo ok", "").await;
        let h = env.app.handle().clone();
        let item = queued(&env, "查單").await;
        tick(&h).await;
        assert_eq!(store::get_item(&env.pool, &item.id).await.unwrap().unwrap().status, store::QUEUED, "沒選系統就不碰");

        config::save(&env.pool, &env.project.id, &config::Config { route: config::Route::System, system_id: "t".into(), ..config::Config::default() }).await.unwrap();
        assert!(env.jobs.try_lock(&crate::systems::jobs::system_key("t")));
        tick(&h).await;
        assert_eq!(store::get_item(&env.pool, &item.id).await.unwrap().unwrap().status, store::QUEUED, "系統忙碌時不認領");
        env.jobs.unlock(&crate::systems::jobs::system_key("t"));
        tick(&h).await;
        assert_eq!(wait_status(&env.pool, &item.id, store::QUEUED).await.status, store::DRAFT);
    }

    /// 還在等人放行（pending）的外部題目不會被拿去執行。
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pending_item_waits_for_approval_before_it_reaches_the_system() {
        let env = system_env("echo ok", "t").await;
        let h = env.app.handle().clone();
        let item = insert_item(&env.pool, NewItem { project_id: &env.project.id, id: None, source: "email", sender: "x@ext.com", level: Level::External, subject: "外部", body: "b", message_id: "m-ext", status: store::PENDING }).await.unwrap().unwrap();
        tick(&h).await;
        assert_eq!(store::get_item(&env.pool, &item.id).await.unwrap().unwrap().status, store::PENDING);
        store::approve(&env.pool, &item.id).await.unwrap();
        tick(&h).await;
        assert_eq!(wait_status(&env.pool, &item.id, store::QUEUED).await.status, store::DRAFT);
    }
}

#[cfg(test)]
mod line_delivery_wiring_tests {
    use super::*;
    use crate::intake::rules::Level;
    use crate::intake::store::{insert_item, NewItem};
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const USER: &str = "line:u0123456789abcdef0123456789abcdef";
    const GROUP: &str = "line:c0123456789abcdef0123456789abcdef";

    async fn pool_with_draft(id: &str, sender: &str) -> sqlx::SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        insert_item(&pool, NewItem { project_id: "", id: Some(id), source: "line", sender, level: Level::External, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::DRAFT).bind(id).execute(&pool).await.unwrap();
        pool
    }

    /// 沒有可借用的 token：回 Ok、項目仍是草稿、outbox 有一筆；之後來了 token，定時作業就用免費 reply 送出。
    #[tokio::test]
    async fn without_a_free_token_the_reply_waits_and_the_next_tick_delivers_it() {
        let line = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v2/bot/message/reply")).and(body_partial_json(serde_json::json!({ "replyToken": "rt", "messages": [{ "type": "text", "text": "請按 確定" }] })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&line).await;
        let pool = pool_with_draft("i1", USER).await;
        line_send(&pool, &line.uri(), "default", "tok".into(), USER, "i1", "請按 **確定**").await.unwrap();
        assert_eq!(store::get_item(&pool, "i1").await.unwrap().unwrap().status, store::DRAFT, "排隊中，不能標成已寄出");
        assert!(super::super::line_store::outbox_get(&pool, "i1").await.unwrap().is_some());
        assert!(line.received_requests().await.unwrap().is_empty());

        super::super::line_store::put_token(&pool, "default", USER, "rt", chrono::Utc::now().timestamp()).await.unwrap();
        assert!(line_tick(&pool, &line.uri(), &[("default".into(), "tok".into())]).await);
        assert_eq!(store::get_item(&pool, "i1").await.unwrap().unwrap().status, store::DONE);
        assert!(super::super::line_store::outbox_get(&pool, "i1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn needs_staff_is_recorded_on_the_item_but_returns_ok() {
        let pool = pool_with_draft("g1", GROUP).await;
        let mut g = config::load_global(&pool).await;
        g.line_push_after_secs = 0;
        g.line_group_push_max_members = 0;
        config::save_global(&pool, &g).await.unwrap();
        line_send(&pool, "http://127.0.0.1:1", "default", "tok".into(), GROUP, "g1", "答案").await.unwrap();
        let it = store::get_item(&pool, "g1").await.unwrap().unwrap();
        assert_eq!(it.status, store::DRAFT);
        assert!(it.error.unwrap_or_default().contains("需人員處理"), "要把原因留給人員");
    }

    #[tokio::test]
    async fn sending_again_an_item_that_needs_staff_pushes_it_right_away() {
        let line = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&line).await;
        let pool = pool_with_draft("g1", GROUP).await;
        let mut g = config::load_global(&pool).await;
        g.line_push_after_secs = 0;
        g.line_group_push_max_members = 0;
        config::save_global(&pool, &g).await.unwrap();
        line_send(&pool, &line.uri(), "default", "tok".into(), GROUP, "g1", "答案").await.unwrap();
        assert_eq!(super::super::line_store::outbox_get(&pool, "g1").await.unwrap().unwrap().state, "needs_staff");
        let pushes = |reqs: Vec<wiremock::Request>| reqs.iter().filter(|r| r.method.as_str() == "POST" && r.url.path() == "/v2/bot/message/push").count();
        assert_eq!(pushes(line.received_requests().await.unwrap()), 0);
        line_send(&pool, &line.uri(), "default", "tok".into(), GROUP, "g1", "答案").await.unwrap();
        assert_eq!(pushes(line.received_requests().await.unwrap()), 1);
        assert_eq!(store::get_item(&pool, "g1").await.unwrap().unwrap().status, store::DONE);
        assert!(super::super::line_store::outbox_get(&pool, "g1").await.unwrap().is_none());
    }

    fn pushes(reqs: Vec<wiremock::Request>) -> usize {
        reqs.iter().filter(|r| r.method.as_str() == "POST" && r.url.path() == "/v2/bot/message/push").count()
    }

    /// 人員明確要求強制：waiting 的項目立刻 push 並完成。
    #[tokio::test]
    async fn a_forced_send_pushes_a_waiting_reply_right_away() {
        let line = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&line).await;
        let pool = pool_with_draft("i1", USER).await;
        line_send(&pool, &line.uri(), "default", "tok".into(), USER, "i1", "答案").await.unwrap();
        assert_eq!(super::super::line_store::outbox_get(&pool, "i1").await.unwrap().unwrap().state, "waiting");
        line_send_with(&pool, &line.uri(), "default", "tok".into(), USER, "i1", "答案", true).await.unwrap();
        assert_eq!(pushes(line.received_requests().await.unwrap()), 1);
        assert_eq!(store::get_item(&pool, "i1").await.unwrap().unwrap().status, store::DONE);
        assert!(super::super::line_store::outbox_get(&pool, "i1").await.unwrap().is_none());
    }

    /// 回歸：一般（自動流程用的）寄出遇到 waiting 的項目不可變成強制 push。
    #[tokio::test]
    async fn a_normal_send_of_a_waiting_reply_does_not_push() {
        let line = MockServer::start().await;
        let pool = pool_with_draft("i1", USER).await;
        line_send(&pool, &line.uri(), "default", "tok".into(), USER, "i1", "答案").await.unwrap();
        line_send(&pool, &line.uri(), "default", "tok".into(), USER, "i1", "答案").await.unwrap();
        line_send_with(&pool, &line.uri(), "default", "tok".into(), USER, "i1", "答案", false).await.unwrap();
        assert_eq!(pushes(line.received_requests().await.unwrap()), 0);
        assert_eq!(store::get_item(&pool, "i1").await.unwrap().unwrap().status, store::DRAFT);
        assert_eq!(super::super::line_store::outbox_get(&pool, "i1").await.unwrap().unwrap().state, "waiting");
    }

    /// 強制但 outbox 沒有該項目：退回一般寄出（排進等待，不 push）。
    #[tokio::test]
    async fn a_forced_send_without_an_outbox_row_falls_back_to_the_normal_send() {
        let line = MockServer::start().await;
        let pool = pool_with_draft("i1", USER).await;
        line_send_with(&pool, &line.uri(), "default", "tok".into(), USER, "i1", "答案", true).await.unwrap();
        assert_eq!(pushes(line.received_requests().await.unwrap()), 0);
        assert_eq!(super::super::line_store::outbox_get(&pool, "i1").await.unwrap().unwrap().state, "waiting");
    }

    #[tokio::test]
    async fn the_tick_does_nothing_without_credentials_or_waiting_replies() {
        let pool = pool_with_draft("i1", USER).await;
        assert!(!line_tick(&pool, "http://127.0.0.1:1", &[]).await);
        assert!(!line_tick(&pool, "http://127.0.0.1:1", &[("default".into(), "tok".into())]).await);
    }

    // ───────── 多頻道：依項目所屬專案的頻道找 token 與 outbox ─────────

    use aiterm_intake_core::line_channels::{token_id, DEFAULT_CHANNEL};

    const U_A: &str = "line:u1111111111111111111111111111111a";
    const U_B: &str = "line:u2222222222222222222222222222222b";

    /// 專案 pa 接 default、專案 pb 接 acme；各有一個草稿項目。
    async fn two_channel_pool() -> sqlx::SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        config::save(&pool, "pa", &config::Config { line_enabled: true, ..config::Config::default() }).await.unwrap();
        config::save(&pool, "pb", &config::Config { line_enabled: true, line_channel: "acme".into(), ..config::Config::default() }).await.unwrap();
        for (id, project, sender) in [("ia", "pa", U_A), ("ib", "pb", U_B)] {
            insert_item(&pool, NewItem { project_id: project, id: Some(id), source: "line", sender, level: Level::External, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
            sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::DRAFT).bind(id).execute(&pool).await.unwrap();
        }
        let mut g = config::load_global(&pool).await;
        g.line_push_after_secs = 0;
        config::save_global(&pool, &g).await.unwrap();
        pool
    }

    fn tokens(name: &str) -> Option<String> {
        match name {
            n if n == token_id(DEFAULT_CHANNEL) => Some("TOK-DEF".into()),
            n if n == token_id("acme") => Some("TOK-ACME".into()),
            _ => None,
        }
    }

    #[tokio::test]
    async fn each_item_is_sent_with_the_token_of_its_projects_channel() {
        let line = MockServer::start().await;
        for tok in ["TOK-DEF", "TOK-ACME"] {
            Mock::given(method("POST")).and(path("/v2/bot/message/push")).and(wiremock::matchers::header("authorization", format!("Bearer {tok}").as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&line).await;
        }
        let pool = two_channel_pool().await;
        for id in ["ia", "ib"] {
            let item = store::get_item(&pool, id).await.unwrap().unwrap();
            line_send_for_item(&pool, &line.uri(), &tokens, &item, "答案", false).await.unwrap();
            assert_eq!(store::get_item(&pool, id).await.unwrap().unwrap().status, store::DONE);
        }
    }

    #[tokio::test]
    async fn an_item_whose_channel_has_no_token_fails_with_the_usual_message() {
        let pool = two_channel_pool().await;
        let item = store::get_item(&pool, "ib").await.unwrap().unwrap();
        let only_default = |n: &str| if n == token_id(DEFAULT_CHANNEL) { Some("TOK-DEF".to_string()) } else { None };
        let err = line_send_for_item(&pool, "http://127.0.0.1:1", &only_default, &item, "答案", false).await.unwrap_err();
        assert_eq!(err, "尚未設定 LINE 的 Channel access token");
    }

    #[tokio::test]
    async fn the_tick_flushes_every_channel_with_its_own_token() {
        let line = MockServer::start().await;
        for tok in ["TOK-DEF", "TOK-ACME"] {
            Mock::given(method("POST")).and(path("/v2/bot/message/reply")).and(wiremock::matchers::header("authorization", format!("Bearer {tok}").as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&line).await;
        }
        Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&line).await;
        let pool = two_channel_pool().await;
        let mut g = config::load_global(&pool).await;
        g.line_push_after_secs = 3600; // 不兜底 push，只等免費 token
        config::save_global(&pool, &g).await.unwrap();
        for id in ["ia", "ib"] {
            let item = store::get_item(&pool, id).await.unwrap().unwrap();
            line_send_for_item(&pool, &line.uri(), &tokens, &item, "答案", false).await.unwrap();
            assert_eq!(store::get_item(&pool, id).await.unwrap().unwrap().status, store::DRAFT, "排隊");
        }
        let now = chrono::Utc::now().timestamp();
        super::super::line_store::put_token(&pool, DEFAULT_CHANNEL, U_A, "rt-a", now).await.unwrap();
        super::super::line_store::put_token(&pool, "acme", U_B, "rt-b", now).await.unwrap();
        assert!(line_tick(&pool, &line.uri(), &[(DEFAULT_CHANNEL.into(), "TOK-DEF".into()), ("acme".into(), "TOK-ACME".into())]).await);
        for id in ["ia", "ib"] {
            assert_eq!(store::get_item(&pool, id).await.unwrap().unwrap().status, store::DONE, "{id}");
        }
    }

    #[tokio::test]
    async fn the_tick_skips_a_channel_that_has_no_token() {
        let line = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&line).await;
        let pool = two_channel_pool().await;
        let mut g = config::load_global(&pool).await;
        g.line_push_after_secs = 3600;
        config::save_global(&pool, &g).await.unwrap();
        let item = store::get_item(&pool, "ib").await.unwrap().unwrap();
        line_send_for_item(&pool, &line.uri(), &tokens, &item, "答案", false).await.unwrap();
        super::super::line_store::put_token(&pool, "acme", U_B, "rt-b", chrono::Utc::now().timestamp()).await.unwrap();
        // 只有 default 有 token：acme 的 outbox 不動。
        assert!(!line_tick(&pool, &line.uri(), &[(DEFAULT_CHANNEL.into(), "TOK-DEF".into())]).await);
        assert_eq!(store::get_item(&pool, "ib").await.unwrap().unwrap().status, store::DRAFT);
    }
}
