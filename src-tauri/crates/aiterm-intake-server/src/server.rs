//! 啟動 server：綁埠、跑 TLS accept 迴圈。
use crate::state::AppState;
use crate::tls::Identity;
use std::net::SocketAddr;
use std::sync::Arc;

pub struct Running {
    pub addr: SocketAddr,
    pub state: Arc<AppState>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    pub async fn stop(mut self) {
        crate::channels::stop(&self.state);
        crate::runner::stop(&self.state);
        crate::orchestrator::stop(&self.state);
        crate::scheduler::stop(&self.state);
        crate::order_drop::stop(&self.state);
        crate::routes_teams_sync::stop(&self.state);
        crate::integration::stop(&self.state);
        crate::test_web::stop(&self.state).await;
        self.state.mcp.shutdown();
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = self.task.await;
    }
    /// 等到伺服器結束（正常執行時就是永遠）。
    pub async fn wait(&mut self) {
        let _ = (&mut self.task).await;
    }
}

pub async fn start(bind: SocketAddr, state: Arc<AppState>, identity: Identity) -> std::io::Result<Running> {
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let addr = listener.local_addr()?;
    let app = crate::routes::build(state.clone());
    let _ = state.identity.set(identity.duplicate());
    crate::channels::reload(&state).await;
    crate::test_web::reload(&state).await;
    crate::channels::start_ticker(&state);
    crate::channels::start_email(&state);
    crate::channels::start_telegram(&state);
    crate::notices::start(&state);
    crate::approvals::start(&state);
    crate::integration::start(&state);
    // 行程重啟後，上一個行程領的卡片／題目已經沒人在做：立刻放回，不必等租約逾期。
    // 驗收被強制結束時留下的伺服器（佔著驗收用的埠）也收掉。
    crate::verifier::cleanup_stale(&state).await;
    crate::skills::cleanup_stale(&state.data_dir);
    if let Some(office) = state.office_root() {
        tokio::task::spawn_blocking(move || aiterm_intake_core::office_copies::sweep(&office, std::time::SystemTime::now()));
    }
    // 上一個行程留下的資料庫查詢：等核准的沒執行過，記成拒絕；其餘標成中斷。
    aiterm_intake_core::board_store::close_dangling_db_queries(&state.pools.intake).await.ok();
    // 上一個行程留下的問題：沒有行程在等答案了。
    aiterm_intake_core::board_questions::close_dangling(&state.pools.intake).await.ok();
    // 系統連線的審計表（跟其他資料同一個資料庫）。
    aiterm_systems::audit::init(&state.pools.intake).await.ok();
    // 給 Claude Code 的資料庫工具：只聽本機的純 HTTP 端點。
    if let Err(e) = crate::dbmcp::start(&state) {
        log::warn!("無法啟動資料庫工具端點（資料庫技能不可用）：{e}");
    }
    // 先把上一個行程留下的孤兒 Claude 殺掉：它還在改同一個 worktree，接續的對話不能和它同時寫。
    if let Ok(ids) = aiterm_intake_core::board_store::all_session_ids(&state.pools.intake).await {
        let n = crate::runner::kill_orphans(&ids);
        if n > 0 {
            log::warn!("上一個行程留下 {n} 個還在跑的 Claude Code，已結束");
        }
    }
    let now = crate::db::now();
    aiterm_intake_core::board_store::release_claims_by(&state.pools.intake, crate::runner::WHO, now).await.ok();
    aiterm_intake_core::store::release_claims_by(&state.pools.intake, crate::runner::WHO, now).await.ok();
    crate::runner::start(&state);
    crate::orchestrator::start(&state);
    crate::scheduler::start(&state);
    crate::order_drop::start(&state);
    crate::routes_teams_sync::start(&state);
    crate::asknotify::start_reminders(&state);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(crate::tls::serve(listener, app, identity, rx));
    Ok(Running { addr, state, shutdown: Some(tx), task })
}
