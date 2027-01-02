//! 收訊管道的啟停：LINE webhook、網頁表單與「新問題自動開題」的定時掃描。
//! 設定或祕密變動後呼叫 `reload`。Email 與 Telegram 各有獨立的輪詢（見 `imap`、`telegram`）。
use crate::state::AppState;
use aiterm_intake_core::host::{Notifier, Secrets};
use aiterm_intake_core::line_server::{self, ChannelRuntime, LineState};
use aiterm_intake_core::{line_channels, line_delivery, teams_server};
use aiterm_intake_core::telegram_source::Candidate;
use aiterm_intake_core::web;
use aiterm_intake_core::{config, pipeline};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 多久掃一次「該不該把群組訊息開成題目」。
pub const TICK_EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Channels {
    /// 一次只做一個重新載入：同時做兩個會互搶同一個埠，輸的那個把監聽標成停掉。
    reloading: tokio::sync::Mutex<()>,
    line: Mutex<Option<tokio::task::JoinHandle<()>>>,
    line_on: AtomicBool,
    /// 最近一次綁定埠失敗的說明（含占用者與建議做法）；重新載入時清掉。
    line_bind_error: Mutex<Option<String>>,
    /// 監聽在跑而且有專案接 Teams（`/teams/messages` 有掛上）。
    teams_on: AtomicBool,
    pub(crate) ticker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    web: Mutex<Option<tokio::task::JoinHandle<()>>>,
    email: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub email_health: Mutex<crate::imap::Health>,
    telegram: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 處理中提示的迴圈。
    pub notices: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Teams 核准卡片的迴圈。
    pub approvals: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub telegram_health: Mutex<crate::telegram::Health>,
    /// 「偵測聊天室」的偵測窗結束時間（unix 秒）；窗內即使沒人需要輪詢也輪詢，並記下出現過的聊天室。
    pub telegram_detect_until: Mutex<i64>,
    /// 偵測窗內最近出現的聊天室（只放記憶體，重啟就沒了）。
    pub telegram_seen: Mutex<Vec<crate::telegram::SeenChat>>,
    web_on: AtomicBool,
    /// 網頁表單網址的短代碼要對回專案；表單路由是同步查詢，所以這裡放一份快照（重載與每次掃描時更新）。
    web_projects: Arc<Mutex<Vec<(String, String)>>>,
}

pub fn web_listening(st: &AppState) -> bool {
    st.channels.web_on.load(Ordering::SeqCst)
}

pub fn line_bind_error(st: &AppState) -> Option<String> {
    st.channels.line_bind_error.lock().clone()
}

pub fn line_listening(st: &AppState) -> bool {
    st.channels.line_on.load(Ordering::SeqCst)
}

pub fn teams_listening(st: &AppState) -> bool {
    st.channels.teams_on.load(Ordering::SeqCst)
}

/// 每個專案目前的設定（歸屬判斷用）。
pub(crate) async fn candidates(st: &AppState) -> Vec<Candidate> {
    let mut out = Vec::new();
    for p in crate::routes_data::project_list(st).await {
        let cfg = config::load(&st.pools.intake, &p.id).await;
        out.push(Candidate { id: p.id, name: p.name, cfg });
    }
    out
}

fn secret(st: &AppState, id: &str) -> Option<String> {
    st.secrets.get(id).filter(|s| !s.trim().is_empty())
}

async fn refresh_projects(st: &AppState) {
    let list = crate::routes_data::project_list(st).await.into_iter().map(|p| (p.id, p.name)).collect();
    *st.channels.web_projects.lock() = list;
}

/// 依目前設定（重新）啟動網頁表單：任一專案啟用就開；任一專案設為區網就綁 0.0.0.0，否則只收本機。
async fn reload_web(st: &Arc<AppState>) {
    // abort 只是要求停止：等它真的結束、放掉埠，才綁得到同一個埠。
    let old = st.channels.web.lock().take();
    if let Some(h) = old {
        h.abort();
        let _ = h.await;
    }
    st.channels.web_on.store(false, Ordering::SeqCst);
    refresh_projects(st).await;
    let cands = candidates(st).await;
    let host: std::net::IpAddr = if cands.iter().any(|c| c.cfg.web_mode == config::WebMode::Lan) {
        std::net::Ipv4Addr::UNSPECIFIED.into()
    } else if cands.iter().any(|c| c.cfg.web_mode == config::WebMode::Local) {
        std::net::Ipv4Addr::LOCALHOST.into()
    } else {
        return;
    };
    let port = config::load_global(&st.pools.intake).await.web_port;
    let addr = std::net::SocketAddr::from((host, port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            log::warn!("網頁表單無法綁定 {addr}：{e}");
            return;
        }
    };
    let (for_change, for_mail) = (st.clone(), st.clone());
    let projects = st.channels.web_projects.clone();
    let state = Arc::new(web::WebState {
        pool: st.pools.intake.clone(),
        otps: web::Otps::default(),
        attach_root: st.data_dir.join("attachments"),
        on_change: Box::new(move || for_change.events.changed()),
        projects: Box::new(move || projects.lock().clone()),
        send_mail: Box::new(move |_project, to, subject, body| {
            let st = for_mail.clone();
            tokio::spawn(async move {
                match crate::mail::send_plain(&st, &to, &subject, &body).await {
                    Ok(()) => log::info!("網頁表單：已寄出驗證碼"),
                    Err(e) => log::warn!("網頁表單：寄驗證碼失敗：{e}"),
                }
            });
        }),
    });
    let flag = st.clone();
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, web::router(state)).await {
            log::warn!("網頁表單結束：{e}");
        }
        flag.channels.web_on.store(false, Ordering::SeqCst);
    });
    st.channels.web_on.store(true, Ordering::SeqCst);
    *st.channels.web.lock() = Some(task);
}

/// 依目前設定（重新）啟動 LINE webhook：至少一個專案啟用 LINE，且它接的頻道存在、啟用並已設 Channel secret 才開。
/// 同一個埠、每個頻道自己的路徑與 secret。
pub async fn reload(st: &Arc<AppState>) {
    let _one_at_a_time = st.channels.reloading.lock().await;
    reload_web(st).await;
    // abort 只是要求停止：等它真的結束、放掉埠，才綁得到同一個埠。
    let old = st.channels.line.lock().take();
    if let Some(h) = old {
        h.abort();
        let _ = h.await;
    }
    st.channels.line_on.store(false, Ordering::SeqCst);
    st.channels.teams_on.store(false, Ordering::SeqCst);
    *st.channels.line_bind_error.lock() = None;
    let cands = candidates(st).await;
    let line_base = st.line_api_base.lock().clone();
    let mut runtimes = std::collections::HashMap::new();
    for c in line_channels::list(&st.pools.intake).await {
        if !c.enabled {
            continue;
        }
        let Some(secret_value) = secret(st, &line_channels::secret_id(&c.id)) else { continue };
        let token = secret(st, &line_channels::token_id(&c.id));
        runtimes.insert(c.id.clone(), ChannelRuntime { id: c.id, secret: secret_value, api: line_delivery::api_for(&line_base, token.as_deref()), token });
    }
    // LINE 與 Teams 共用同一個監聽（同一埠，使用者既有的隧道不必改）：任何一個要用就開。
    let global = config::load_global(&st.pools.intake).await;
    let platform_line = !runtimes.is_empty() && aiterm_intake_core::integration::wants(&st.pools.intake, aiterm_intake_core::integration::LINE).await;
    let desk = cands.iter().any(|c| c.cfg.line_enabled && runtimes.contains_key(line_channels::channel_of(&c.cfg)));
    let line_wanted = desk || platform_line;
    let teams_wanted = teams_server::wanted(&aiterm_intake_core::teams_bots::list(&st.pools.intake).await, &cands.iter().map(|c| &c.cfg).collect::<Vec<_>>())
        || aiterm_intake_core::integration::wants_teams(&st.pools.intake).await;
    if !line_wanted && !teams_wanted && !aiterm_intake_core::integration::wants_pages(&st.pools.intake).await {
        return;
    }
    if !line_wanted {
        // 只為 Teams 開：LINE 路徑一律 404（與沒開監聽時一樣不收）。
        runtimes.clear();
    }
    let port = global.line_port;
    let addr = std::net::SocketAddr::from((st.channel_bind, port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            let msg = aiterm_intake_core::port_diag::explain_bind_failure(aiterm_intake_core::port_diag::Kind::Server, addr, &e).await;
            log::error!("LINE／Teams webhook 無法綁定 {addr}：{e}。{msg}");
            *st.channels.line_bind_error.lock() = Some(msg);
            return;
        }
    };
    let (for_cands, for_change) = (st.clone(), st.clone());
    let state = Arc::new(LineState {
        pool: st.pools.intake.clone(),
        attach_root: st.data_dir.join("attachments"),
        channels: runtimes,
        api_base: line_base,
        candidates: Box::new(move || {
            let st = for_cands.clone();
            Box::pin(async move { candidates(&st).await })
        }),
        on_change: Box::new(move || for_change.events.changed()),
        integration: Some(crate::integration::hub(st)),
        desk,
    });
    // 公開確認頁也掛在這裡：LINE／Teams 需要的公開網址通常就是指到這個埠。
    let mut app = line_server::router(state).merge(aiterm_intake_core::integration::http::public(crate::integration::hub(st))).merge(aiterm_intake_core::port_diag::ping_router(aiterm_intake_core::port_diag::Kind::Server));
    if teams_wanted {
        let (for_cands, for_change, for_api) = (st.clone(), st.clone(), st.clone());
        let teams = Arc::new(teams_server::TeamsState {
            pool: st.pools.intake.clone(),
            attach_root: st.data_dir.join("attachments"),
            keys: st.teams_keys.lock().clone(),
            stats: st.teams_stats.clone(),
            clock: aiterm_intake_core::teams_auth::system_clock(),
            approvals: Some(crate::approvals::wiring(st)),
            integration: Some(crate::integration::hub(st)),
            candidates: Box::new(move || {
                let st = for_cands.clone();
                Box::pin(async move { candidates(&st).await })
            }),
            on_change: Box::new(move || for_change.events.changed()),
            api: Box::new(move |bot| {
                let st = for_api.clone();
                Box::pin(async move {
                    let base = st.teams_login_base.lock().clone();
                    match aiterm_intake_core::teams_bots::get(&st.pools.intake, &bot).await {
                        Some(b) => aiterm_intake_core::teams_server::api_for_bot(&b, aiterm_intake_core::teams_bots::secret_of(st.secrets.as_ref(), &b.id).as_deref(), &base),
                        None => std::sync::Arc::new(aiterm_intake_core::teams_api::NoCredentialsApi),
                    }
                })
            }),
        });
        app = app.merge(teams_server::router(teams));
    }
    let flag = st.clone();
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            log::warn!("LINE／Teams webhook 結束：{e}");
        }
        flag.channels.line_on.store(false, Ordering::SeqCst);
        flag.channels.teams_on.store(false, Ordering::SeqCst);
    });
    st.channels.line_on.store(line_wanted, Ordering::SeqCst);
    st.channels.teams_on.store(teams_wanted, Ordering::SeqCst);
    *st.channels.line.lock() = Some(task);
}

/// 定時沖刷等待中的 LINE 回覆（拿到新 token 或到了兜底時間）。每個頻道各自的 outbox、各自的 token；
/// 沒設憑證的頻道不動。回傳有沒有項目狀態變動。
async fn line_tick(st: &Arc<AppState>) -> bool {
    use aiterm_intake_core::line_delivery as ld;
    let policy = ld::Policy::from(&config::load_global(&st.pools.intake).await);
    let base = st.line_api_base.lock().clone();
    let mut any = false;
    for c in line_channels::list(&st.pools.intake).await {
        let Some(token) = secret(st, &line_channels::token_id(&c.id)) else { continue };
        let api = ld::HttpLineApi { base: base.clone(), token };
        let now = crate::db::now();
        // 沒有等待中的回覆就不必問 LINE 用量（tick 要廉價）。
        let waiting = !aiterm_intake_core::line_store::outbox_waiting(&st.pools.intake, &c.id).await.unwrap_or_default().is_empty();
        let usage_pct = if waiting { ld::refresh_usage(&st.pools.intake, &c.id, &api, &policy, now, false).await.pct } else { None };
        let ctx = ld::Ctx { pool: &st.pools.intake, channel: &c.id, api: &api, policy: &policy, usage_pct, now };
        match ld::tick(&ctx).await {
            Ok(n) => any |= n > 0,
            Err(e) => log::warn!("LINE 送達定時作業失敗（頻道 {}）：{e}", c.id),
        }
    }
    any
}

/// 掃一次：LINE 群組的訊息安靜夠久、我方沒回、AI 判斷是新問題，就開成題目。回傳有沒有開出新題。
pub async fn tick_once(st: &Arc<AppState>) -> bool {
    // 租約逾期（領取者關機、當機、斷線）的題目放回待派送，讓別人可以領。
    if let Ok(n) = aiterm_intake_core::store::expire_claims(&st.pools.intake, crate::db::now()).await {
        if n > 0 {
            st.events.changed();
        }
    }
    // 看板卡片也一樣：領取者失聯，卡片放回待派送。
    if let Ok(n) = aiterm_intake_core::board_store::expire_claims(&st.pools.intake, crate::db::now()).await {
        if n > 0 {
            st.events.changed();
        }
    }
    if line_tick(st).await {
        st.events.changed();
    }
    // Teams：過期的去重紀錄與已刪項目的回覆位址。
    if let Err(e) = aiterm_intake_core::teams_store::housekeeping(&st.pools.intake, crate::db::now()).await {
        log::warn!("Teams 資料清理失敗：{e}");
    }
    // 白名單外訊息的暫存：過期的清掉。
    if let Err(e) = aiterm_intake_core::line_public::housekeeping(&st.pools.intake, crate::db::now()).await {
        log::warn!("server: 清理過期的 LINE 圖片失敗：{e}");
    }
    if let Err(e) = aiterm_intake_core::held::housekeeping(&st.pools.intake, crate::db::now()).await {
        log::warn!("暫存訊息清理失敗：{e}");
    }
    crate::audit::maybe_housekeeping(&st.pools, crate::db::now()).await;
    refresh_projects(st).await;
    let cands = candidates(st).await;
    let opened = pipeline::line_triage(&st.pools.intake, &cands, st.ai.as_ref(), &st.data_dir.join("attachments")).await;
    if opened {
        st.events.changed();
    }
    opened
}

pub fn start_ticker(st: &Arc<AppState>) {
    let me = st.clone();
    let task = tokio::spawn(async move {
        let mut every = tokio::time::interval(TICK_EVERY);
        loop {
            every.tick().await;
            tick_once(&me).await;
        }
    });
    *st.channels.ticker.lock() = Some(task);
}

/// 定時收 Email（IMAP）。獨立一條，慢的信箱不會拖住群組掃描。
pub fn start_email(st: &Arc<AppState>) {
    let me = st.clone();
    let task = tokio::spawn(async move {
        let mut every = tokio::time::interval(crate::imap::POLL_EVERY);
        loop {
            every.tick().await;
            crate::imap::tick(&me).await;
        }
    });
    *st.channels.email.lock() = Some(task);
}

/// Telegram 長輪詢（沒設機器人金鑰或沒有專案啟用時會閒置）。
pub fn start_telegram(st: &Arc<AppState>) {
    let task = tokio::spawn(crate::telegram::run(st.clone()));
    *st.channels.telegram.lock() = Some(task);
}

pub fn stop(st: &AppState) {
    if let Some(h) = st.channels.notices.lock().take() {
        h.abort();
    }
    if let Some(h) = st.channels.approvals.lock().take() {
        h.abort();
    }
    if let Some(h) = st.channels.telegram.lock().take() {
        h.abort();
    }
    if let Some(h) = st.channels.email.lock().take() {
        h.abort();
    }
    if let Some(h) = st.channels.line.lock().take() {
        h.abort();
    }
    if let Some(h) = st.channels.web.lock().take() {
        h.abort();
    }
    if let Some(h) = st.channels.ticker.lock().take() {
        h.abort();
    }
    st.channels.line_on.store(false, Ordering::SeqCst);
    st.channels.teams_on.store(false, Ordering::SeqCst);
    st.channels.web_on.store(false, Ordering::SeqCst);
}
