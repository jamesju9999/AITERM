//! LINE webhook 伺服器的 AITERM 外殼：依設定啟停、讀系統鑰匙圈。收訊邏輯與推送在 aiterm-intake-core 的 `line_server`。
pub use aiterm_intake_core::line_server::*;
use aiterm_intake_core::attach;
use aiterm_intake_core::telegram_source::Candidate;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Manager, Runtime};

/// LINE 與 Teams 共用的本機 webhook 監聽（同一埠 `line_port`）。
pub struct LineServer {
    /// 一次只做一個重新啟動：同時做兩個會互搶同一個埠，輸的那個把監聽標成停掉。
    restarting: tokio::sync::Mutex<()>,
    handle: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    listening: AtomicBool,
    /// 最近一次綁定埠失敗的說明（含占用者與建議做法）；成功綁定或停止後清掉。
    bind_error: Mutex<Option<String>>,
    /// 監聽在跑而且有專案接 Teams（`/teams/messages` 有掛上）。
    teams_on: AtomicBool,
    /// Teams 入站統計（最近入站、最近驗證失敗原因）；監聽重啟後仍保留。
    pub teams_stats: Arc<aiterm_intake_core::teams_server::TeamsStats>,
    /// Teams 入站驗章金鑰（Bot Framework openid metadata，24 小時快取；測試換成固定金鑰）。
    pub teams_keys: Mutex<Arc<dyn aiterm_intake_core::teams_auth::KeySource>>,
    /// Teams 出站取 token 的登入端點（測試指向假的 server）。
    pub teams_login_base: Mutex<String>,
}

impl Default for LineServer {
    fn default() -> Self {
        use aiterm_intake_core::teams_auth::{system_clock, HttpKeySource, OPENID_METADATA_URL};
        Self {
            restarting: Default::default(),
            handle: Mutex::new(None),
            listening: AtomicBool::new(false),
            bind_error: Mutex::new(None),
            teams_on: AtomicBool::new(false),
            teams_stats: Default::default(),
            teams_keys: Mutex::new(Arc::new(HttpKeySource::new(OPENID_METADATA_URL, system_clock()))),
            teams_login_base: Mutex::new(aiterm_intake_core::teams_api::LOGIN_BASE.to_string()),
        }
    }
}

impl LineServer {
    /// 停止本機的 webhook 伺服器（連到 server 時用）。
    pub fn stop(&self) {
        if let Some(h) = self.handle.lock().take() {
            h.abort();
        }
        self.listening.store(false, Ordering::SeqCst);
        self.teams_on.store(false, Ordering::SeqCst);
        *self.bind_error.lock() = None;
    }

    pub fn bind_error(&self) -> Option<String> {
        self.bind_error.lock().clone()
    }

    /// LINE 的 webhook 在聽。
    pub fn listening(&self) -> bool {
        self.listening.load(Ordering::SeqCst)
    }

    pub fn teams_listening(&self) -> bool {
        self.teams_on.load(Ordering::SeqCst)
    }
}

pub(super) fn secret_of<R: Runtime>(app: &AppHandle<R>, id: &str) -> Option<String> {
    app.try_state::<Arc<crate::secret::SecretStore>>()?.get(id).ok().flatten().filter(|s| !s.trim().is_empty())
}

/// 命令收到的頻道 id：空字串（舊呼叫端沒帶）＝default。
pub fn normalize_channel(channel: &str) -> &str {
    let c = channel.trim();
    if c.is_empty() { aiterm_intake_core::line_channels::DEFAULT_CHANNEL } else { c }
}

/// 依目前設定（重新）啟動 webhook 伺服器：至少一個專案啟用 LINE，且它接的頻道存在、啟用並已設 Channel secret 才開。
/// 同一個埠、每個頻道自己的路徑與 secret。
pub async fn restart<R: Runtime>(app: &AppHandle<R>) {
    use aiterm_intake_core::line_channels as lc;
    let Some(server) = app.try_state::<Arc<LineServer>>() else { return };
    let _one_at_a_time = server.restarting.lock().await;
    if super::remote::is_remote(app) {
        server.stop();
        return;
    }
    // abort 只是要求停止：等它真的結束、放掉埠，才綁得到同一個埠。
    let old = server.handle.lock().take();
    if let Some(h) = old {
        h.abort();
        let _ = h.await;
    }
    server.listening.store(false, Ordering::SeqCst);
    server.teams_on.store(false, Ordering::SeqCst);
    *server.bind_error.lock() = None;
    let Some(db) = app.try_state::<super::IntakeDb>() else { return };
    let mut runtimes = std::collections::HashMap::new();
    for c in lc::list(&db.pool).await {
        if !c.enabled {
            continue;
        }
        let Some(secret) = secret_of(app, &lc::secret_id(&c.id)) else { continue };
        let token = secret_of(app, &lc::token_id(&c.id));
        runtimes.insert(c.id.clone(), ChannelRuntime { id: c.id, secret, api: aiterm_intake_core::line_delivery::api_for(API_BASE, token.as_deref()), token });
    }
    // LINE 與 Teams 共用同一個監聽（同一埠，使用者既有的隧道不必改）：任何一個要用就開。
    let configs: Vec<super::config::Config> = super::all_configs(app, &db.pool).await.into_iter().map(|(_, _, c)| c).collect();
    let global = super::config::load_global(&db.pool).await;
    let desk = configs.iter().any(|c| c.line_enabled && runtimes.contains_key(lc::channel_of(c)));
    let platform = super::integration::hub(app);
    let line_wanted = desk || (!runtimes.is_empty() && aiterm_intake_core::integration::wants(&db.pool, aiterm_intake_core::integration::LINE).await);
    let teams_wanted = aiterm_intake_core::teams_server::wanted(&aiterm_intake_core::teams_bots::list(&db.pool).await, &configs.iter().collect::<Vec<_>>())
        || aiterm_intake_core::integration::wants_teams(&db.pool).await;
    if !line_wanted && !teams_wanted && !aiterm_intake_core::integration::wants_pages(&db.pool).await {
        return;
    }
    if !line_wanted {
        // 只為 Teams 開：LINE 路徑一律 404（與沒開監聽時一樣不收）。
        runtimes.clear();
    }
    let port = global.line_port;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            let msg = aiterm_intake_core::port_diag::explain_bind_failure(aiterm_intake_core::port_diag::Kind::Desktop, addr, &e).await;
            log::error!("intake line: 無法綁定 {addr}：{e}。{msg}");
            *server.bind_error.lock() = Some(msg);
            return;
        }
    };
    let (a_cands, a_change) = (app.clone(), app.clone());
    let st = Arc::new(LineState {
        pool: db.pool.clone(),
        attach_root: attach::root(),
        channels: runtimes,
        api_base: API_BASE.to_string(),
        candidates: Box::new(move || {
            let app = a_cands.clone();
            Box::pin(async move {
                let Some(db) = app.try_state::<super::IntakeDb>() else { return Vec::new() };
                super::all_configs(&app, &db.pool).await.into_iter().map(|(id, name, cfg)| Candidate { id, name, cfg }).collect()
            })
        }),
        on_change: Box::new(move || {
            use tauri::Emitter;
            let _ = a_change.emit(super::CHANGED_EVENT, ());
        }),
        integration: platform.clone(),
        desk,
    });
    let mut routes = router(st).merge(aiterm_intake_core::port_diag::ping_router(aiterm_intake_core::port_diag::Kind::Desktop));
    if let Some(hub) = platform {
        // 公開確認頁：LINE／Teams 需要的公開網址通常就是指到這個埠。
        routes = routes.merge(aiterm_intake_core::integration::http::public(hub));
    }
    if teams_wanted {
        routes = routes.merge(aiterm_intake_core::teams_server::router(super::teams::state(app, &db.pool, &server)));
    }
    let flag: Arc<LineServer> = server.inner().clone();
    let task = tauri::async_runtime::spawn(async move {
        if let Err(e) = axum::serve(listener, routes).await {
            log::warn!("intake line/teams: 伺服器結束：{e}");
        }
        flag.listening.store(false, Ordering::SeqCst);
        flag.teams_on.store(false, Ordering::SeqCst);
    });
    server.listening.store(line_wanted, Ordering::SeqCst);
    server.teams_on.store(teams_wanted, Ordering::SeqCst);
    *server.handle.lock() = Some(task);
}

/// 回覆用憑證（該頻道的 Channel access token）；沒設定時回人看得懂的錯誤。
pub fn token<R: Runtime>(app: &AppHandle<R>, channel: &str) -> Result<String, String> {
    secret_of(app, &aiterm_intake_core::line_channels::token_id(channel)).ok_or_else(|| "尚未設定 LINE 的 Channel access token".to_string())
}

/// 每個頻道目前有 token 的（頻道 id, token），定時沖刷用。
pub async fn tokens<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool) -> Vec<(String, String)> {
    aiterm_intake_core::line_channels::list(pool).await.into_iter().filter_map(|c| secret_of(app, &aiterm_intake_core::line_channels::token_id(&c.id)).map(|t| (c.id, t))).collect()
}

/// 供設定頁顯示：憑證是否已設定（憑證本身不外傳）與監聽狀態。
#[derive(serde::Serialize)]
pub struct Status {
    pub has_secret: bool,
    pub has_token: bool,
    pub port: u16,
    pub listening: bool,
    /// 埠綁不上時的說明與建議做法；沒問題時為 null。
    pub bind_error: Option<String>,
    /// 本月用量、等待中的回覆、花費最多的聊天室（不含憑證）。上面的舊欄位與這些都對應 default 頻道。
    #[serde(flatten)]
    pub delivery: aiterm_intake_core::line_delivery::DeliveryStatus,
    /// 每個頻道的狀態（不含憑證）。
    pub line_channels: Vec<aiterm_intake_core::line_channels::ChannelStatus>,
}

/// 所有頻道的狀態。
pub async fn channel_statuses<R: Runtime>(app: &AppHandle<R>) -> Vec<aiterm_intake_core::line_channels::ChannelStatus> {
    use aiterm_intake_core::{line_channels as lc, line_delivery as ld};
    let Some(db) = app.try_state::<super::IntakeDb>() else { return Vec::new() };
    let channels = lc::list(&db.pool).await;
    let mut apis: std::collections::HashMap<String, Arc<dyn ld::LineApi>> = std::collections::HashMap::new();
    for c in &channels {
        apis.insert(c.id.clone(), ld::api_for(API_BASE, secret_of(app, &lc::token_id(&c.id)).as_deref()));
    }
    let policy = ld::Policy::from(&super::config::load_global(&db.pool).await);
    let projects: Vec<(String, super::config::Config)> = super::all_configs(app, &db.pool).await.into_iter().map(|(_, name, cfg)| (name, cfg)).collect();
    let listening = app.try_state::<Arc<LineServer>>().is_some_and(|s| s.listening());
    lc::channel_statuses(&db.pool, &channels, &|k| secret_of(app, k).is_some(), &apis, listening, &projects, &policy, chrono::Utc::now().timestamp()).await
}

pub async fn status<R: Runtime>(app: &AppHandle<R>) -> Status {
    use aiterm_intake_core::line_delivery as ld;
    let (port, delivery) = match app.try_state::<super::IntakeDb>() {
        Some(db) => {
            let g = super::config::load_global(&db.pool).await;
            let api = ld::api_for(API_BASE, secret_of(app, LINE_TOKEN_ID).as_deref());
            let now = chrono::Utc::now().timestamp();
            (g.line_port, ld::delivery_status(&db.pool, aiterm_intake_core::line_channels::DEFAULT_CHANNEL, api.as_ref(), &ld::Policy::from(&g), now, &ld::month_prefix(now)).await)
        }
        None => (super::config::GlobalConfig::default().line_port, ld::DeliveryStatus::default()),
    };
    Status {
        delivery,
        has_secret: secret_of(app, LINE_SECRET_ID).is_some(),
        has_token: secret_of(app, LINE_TOKEN_ID).is_some(),
        port,
        listening: app.try_state::<Arc<LineServer>>().is_some_and(|s| s.listening()),
        bind_error: app.try_state::<Arc<LineServer>>().and_then(|s| s.bind_error()),
        line_channels: channel_statuses(app).await,
    }
}

/// 「測試憑證」的結果（不含 token）。
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

pub async fn test_credentials<R: Runtime>(app: &AppHandle<R>, channel: &str) -> TestResult {
    let Some(token) = secret_of(app, &aiterm_intake_core::line_channels::token_id(channel)) else {
        return TestResult { ok: false, message: "尚未設定 Channel access token".into() };
    };
    match aiterm_intake_core::line_channels::test_credentials(API_BASE, &token).await {
        Ok(()) => TestResult { ok: true, message: "token 有效".into() },
        Err(m) => TestResult { ok: false, message: m },
    }
}

pub async fn test_images<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, channel: &str) -> TestResult {
    let api = aiterm_intake_core::line_delivery::api_for(API_BASE, secret_of(app, &aiterm_intake_core::line_channels::token_id(channel)).as_deref());
    match aiterm_intake_core::line_public::test_channel(pool, &super::attach::root(), api.as_ref(), channel).await {
        Ok(()) => TestResult { ok: true, message: "圖片可以從外面讀取".into() },
        Err(m) => TestResult { ok: false, message: m },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiterm_intake_core::line_channels as lc;

    #[test]
    fn commands_map_an_empty_channel_to_default_and_build_credential_names_per_channel() {
        assert_eq!(normalize_channel(""), "default");
        assert_eq!(normalize_channel("  "), "default");
        assert_eq!(normalize_channel("acme"), "acme");
        assert_eq!(lc::secret_id(normalize_channel("")), LINE_SECRET_ID);
        assert_eq!(lc::token_id(normalize_channel("")), LINE_TOKEN_ID);
        assert_eq!(lc::secret_id("acme"), "line_channel_secret:acme");
        assert_eq!(lc::token_id("acme"), "line_channel_access_token:acme");
    }

    #[test]
    fn the_status_serialization_has_no_credentials_and_keeps_the_legacy_fields() {
        let st = Status {
            has_secret: true,
            has_token: true,
            port: 8317,
            listening: true,
            bind_error: None,
            delivery: Default::default(),
            line_channels: vec![aiterm_intake_core::line_channels::ChannelStatus {
                id: "default".into(),
                name: "預設".into(),
                enabled: true,
                has_secret: true,
                has_token: true,
                path: "/line/webhook".into(),
                listening: true,
                usage: Default::default(),
                outbox: vec![],
                top_chats: vec![],
                projects: vec!["甲".into()],
                projects_off: vec![],
                last_inbound_at: 0,
            }],
        };
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!((v["has_secret"].as_bool(), v["port"].as_u64()), (Some(true), Some(8317)));
        assert!(v["usage"].is_object() && v["outbox"].is_array(), "舊欄位仍在最上層");
        assert_eq!(v["line_channels"][0]["id"], "default");
        let s = v.to_string();
        assert!(!s.contains("secret_value") && !s.contains("token_value"));
        // 只有布林，沒有任何字串型憑證欄位
        assert!(v["line_channels"][0].as_object().unwrap().keys().all(|k| !["secret", "token", "access_token", "channel_secret"].contains(&k.as_str())));
    }
}
