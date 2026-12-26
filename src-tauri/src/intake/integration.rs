//! 訊息平台的桌面接線：憑證從鑰匙圈取、寄信用設定裡選的郵件帳號，以及本機的整合 API（預設關閉，一律 HTTPS）。
//! 連到 server 時本機不收、不送、不開 API，設定畫面轉呼叫 server。
use super::IntakeDb;
use aiterm_intake_core::host::Secrets;
use aiterm_intake_core::integration::{self as itg, admin::Op, store::Settings, ApiErr, Gateway, Hub};
use aiterm_intake_core::teams_api::{NoCredentialsApi, TeamsApi};
use aiterm_intake_core::{line_channels, line_delivery::{self, LineApi}};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio_rustls::rustls;

/// 第二欄：已經確定這台是不是連著 server。確定之前不收也不送。
struct Host<R: Runtime>(AppHandle<R>, Arc<AtomicBool>);

#[async_trait::async_trait]
impl<R: Runtime> Gateway for Host<R> {
    async fn teams(&self, bot: &str) -> Arc<dyn TeamsApi> {
        match self.0.try_state::<IntakeDb>().map(|d| d.pool.clone()) {
            Some(pool) => super::teams::api_for_bot_id(&self.0, &pool, bot).await,
            None => Arc::new(NoCredentialsApi),
        }
    }
    async fn line(&self, channel: &str) -> Option<Arc<dyn LineApi>> {
        let token = super::line_server::secret_of(&self.0, &line_channels::token_id(channel))?;
        Some(line_delivery::api_for(super::line_server::API_BASE, Some(&token)))
    }
    async fn telegram(&self) -> Option<(String, String)> {
        Some(("https://api.telegram.org".into(), super::line_server::secret_of(&self.0, crate::telegram::TELEGRAM_SECRET_ID)?))
    }
    async fn mail(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        super::runtime::send_mail_from(&self.0, &self.account().await, to, subject, body).await
    }
    async fn mail_ready(&self) -> bool {
        super::runtime::mail_creds(&self.0, &self.account().await).is_ok()
    }
    fn secrets(&self) -> Arc<dyn Secrets> {
        super::teams::secrets(&self.0)
    }
    fn active(&self) -> bool {
        self.1.load(Ordering::SeqCst) && !super::remote::is_remote(&self.0)
    }
    fn changed(&self) {
        let _ = self.0.emit(super::CHANGED_EVENT, ());
    }
}

impl<R: Runtime> Host<R> {
    async fn account(&self) -> String {
        match self.0.try_state::<IntakeDb>().map(|d| d.pool.clone()) {
            Some(pool) => itg::store::settings(&pool).await.mail_account,
            None => String::new(),
        }
    }
}

/// 桌面版的訊息平台：核心、本機 API 的監聽，以及要不要為它收 Telegram。
pub struct Platform {
    pub hub: Arc<Hub>,
    applying: tokio::sync::Mutex<()>,
    api: parking_lot::Mutex<Option<Listening>>,
    error: parking_lot::Mutex<Option<String>>,
    ready: Arc<AtomicBool>,
    telegram: AtomicBool,
    /// Telegram 要重新決定收不收訊。
    pub telegram_changed: tokio::sync::Notify,
}

struct Listening {
    addr: SocketAddr,
    fingerprint: String,
    /// 關閉後，還連著的連線也不再受理。
    open: Arc<AtomicBool>,
    tasks: Vec<tauri::async_runtime::JoinHandle<()>>,
}

pub fn install<R: Runtime>(app: &AppHandle<R>) {
    let Some(pool) = app.try_state::<IntakeDb>().map(|d| d.pool.clone()) else { return };
    let ready = Arc::new(AtomicBool::new(false));
    let hub = Hub::new(pool, Arc::new(Host(app.clone(), ready.clone())), data_dir().join("integration-files"), Arc::new(|| chrono::Utc::now().timestamp()));
    app.manage(Arc::new(Platform { hub: hub.clone(), applying: Default::default(), api: Default::default(), error: Default::default(), ready, telegram: AtomicBool::new(false), telegram_changed: Default::default() }));
    tauri::async_runtime::spawn(async move {
        hub.start();
    });
}

/// 已還原上次的 server 連線：從這時起才收送。
pub async fn ready<R: Runtime>(app: &AppHandle<R>) {
    if let Some(p) = platform(app) {
        p.ready.store(true, Ordering::SeqCst);
        p.hub.kick();
    }
    apply(app).await;
}

/// 等到確定這台是不是連著 server；最多 30 秒，不讓異常卡住既有的收訊。
pub async fn wait_ready<R: Runtime>(app: &AppHandle<R>) {
    let Some(p) = platform(app) else { return };
    for _ in 0..300 {
        if p.ready.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

fn data_dir() -> std::path::PathBuf {
    dirs::data_dir().unwrap_or_else(|| std::path::PathBuf::from(".")).join("AITERM")
}

pub fn platform<R: Runtime>(app: &AppHandle<R>) -> Option<Arc<Platform>> {
    app.try_state::<Arc<Platform>>().map(|p| p.inner().clone())
}

pub fn hub<R: Runtime>(app: &AppHandle<R>) -> Option<Arc<Hub>> {
    platform(app).map(|p| p.hub.clone())
}

/// 有系統用 Telegram，而且由本機負責（沒連到 server）。
pub async fn wants_telegram<R: Runtime>(app: &AppHandle<R>) -> bool {
    match app.try_state::<IntakeDb>().map(|d| d.pool.clone()) {
        Some(pool) => platform(app).is_some_and(|p| p.ready.load(Ordering::SeqCst)) && !super::remote::is_remote(app) && itg::wants(&pool, itg::TELEGRAM).await,
        None => false,
    }
}

/// 收到的信是不是訊息平台的對話；只看設定用來寄送的那個帳號。
pub async fn on_mail<R: Runtime>(app: &AppHandle<R>, account_id: &str, raw: &[u8]) -> bool {
    let Some(hub) = hub(app) else { return false };
    if itg::store::settings(&hub.pool).await.mail_account != account_id {
        return false;
    }
    wait_ready(app).await;
    // 這裡不能重取同一封信：多試幾次，仍失敗就只記錄，不可以交給服務台的 AI。
    for wait in [300, 1000, 0] {
        match hub.route_mail(raw).await {
            Ok(v) => return v,
            Err(e) => log::warn!("訊息平台：處理信件失敗：{e}"),
        }
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
    }
    true
}

/// 依設定開關本機 API 與 Telegram 收訊。設定變更、連上或離開 server 時呼叫；沒變就什麼都不做。
pub async fn apply<R: Runtime>(app: &AppHandle<R>) {
    let Some(p) = platform(app) else { return };
    let _one = p.applying.lock().await;
    let tg = wants_telegram(app).await;
    if p.telegram.swap(tg, Ordering::SeqCst) != tg {
        p.telegram_changed.notify_one();
    }
    let s = itg::store::settings(&p.hub.pool).await;
    let want = (s.desktop_enabled && !super::remote::is_remote(app)).then(|| bind_addr(&s));
    if p.api.lock().as_ref().map(|a| a.addr) == want {
        return;
    }
    let old = p.api.lock().take();
    if let Some(l) = old {
        l.open.store(false, Ordering::SeqCst);
        for t in l.tasks {
            t.abort();
            let _ = t.await;
        }
    }
    *p.error.lock() = None;
    let Some(addr) = want else { return };
    match serve(p.hub.clone(), addr, &data_dir().join("integration-tls")).await {
        Ok(l) => *p.api.lock() = Some(l),
        Err(e) => {
            log::error!("訊息平台 API 無法在 {addr} 啟動：{e}");
            *p.error.lock() = Some(format!("無法在 {addr} 啟動：{e}"));
        }
    }
}

fn bind_addr(s: &Settings) -> SocketAddr {
    SocketAddr::from((if s.desktop_lan { [0, 0, 0, 0] } else { [127, 0, 0, 1] }, s.desktop_port))
}

/// 開 HTTPS 監聽。每條連線各自握手，慢的或不講 TLS 的連線不會擋住別人。
async fn serve(hub: Arc<Hub>, addr: SocketAddr, tls_dir: &Path) -> Result<Listening, String> {
    let (cert, key) = identity(tls_dir)?;
    let fingerprint = aiterm_core::share::tls::hex_of(&<sha2::Sha256 as sha2::Digest>::digest(&cert));
    aiterm_core::share::ensure_crypto_provider();
    let cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert.into()], rustls::pki_types::PrivatePkcs8KeyDer::from(key).into())
        .map_err(|e| format!("憑證無法使用：{e}"))?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let tcp = tokio::net::TcpListener::bind(addr).await.map_err(|e| e.to_string())?;
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    let accept = tauri::async_runtime::spawn(async move {
        loop {
            let (stream, peer) = match tcp.accept().await {
                Ok(v) => v,
                Err(_) => {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                }
            };
            let (acceptor, tx) = (acceptor.clone(), tx.clone());
            tokio::spawn(async move {
                if let Ok(Ok(tls)) = tokio::time::timeout(std::time::Duration::from_secs(10), acceptor.accept(stream)).await {
                    let _ = tx.send((tls, peer)).await;
                }
            });
        }
    });
    let open = Arc::new(AtomicBool::new(true));
    let gate = open.clone();
    let routes = itg::http::api(hub.clone()).merge(itg::http::public(hub)).layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
        let open = gate.load(Ordering::SeqCst);
        async move {
            if open {
                return next.run(req).await;
            }
            axum::response::IntoResponse::into_response((axum::http::StatusCode::SERVICE_UNAVAILABLE, [(axum::http::header::CONNECTION, "close")], "closed"))
        }
    }));
    let web = tauri::async_runtime::spawn(async move {
        if let Err(e) = axum::serve(TlsListener { rx, addr }, routes).await {
            log::warn!("訊息平台 API 結束：{e}");
        }
    });
    Ok(Listening { addr, fingerprint, open, tasks: vec![accept, web] })
}

struct TlsListener {
    rx: tokio::sync::mpsc::Receiver<(tokio_rustls::server::TlsStream<tokio::net::TcpStream>, SocketAddr)>,
    addr: SocketAddr,
}

impl axum::serve::Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(v) => v,
            // 收連線的工作已停止：等著被一起收掉。
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(self.addr)
    }
}

/// 自簽憑證（DER）；第一次產生後沿用，內部系統才能信任同一張。
fn identity(dir: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (c, k) = (dir.join("cert.der"), dir.join("key.der"));
    if let (Ok(cert), Ok(key)) = (std::fs::read(&c), std::fs::read(&k)) {
        return Ok((cert, key));
    }
    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    names.extend(aiterm_core::share::mdns::local_ipv4_for_mdns().map(|ip| ip.to_string()));
    let made = rcgen::generate_simple_self_signed(names).map_err(|e| e.to_string())?;
    let (cert, key) = (made.cert.der().to_vec(), made.key_pair.serialize_der());
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        std::fs::write(&k, &key)?;
        std::fs::write(dir.join("cert.pem"), made.cert.pem())?;
        std::fs::write(&c, &cert)
    };
    write().map_err(|e| format!("無法儲存憑證：{e}"))?;
    Ok((cert, key))
}

/// 設定畫面的單一入口。
pub async fn admin<R: Runtime>(app: &AppHandle<R>, body: Value) -> Result<Value, String> {
    let p = platform(app).ok_or("訊息平台尚未就緒")?;
    let overview = body["op"] == "overview";
    let op: Op = serde_json::from_value(body).map_err(|e| format!("看不懂的操作：{e}"))?;
    let before = itg::wants_listeners(&p.hub.pool).await;
    let mut out = p.hub.admin("本機", op).await.map_err(|ApiErr { msg, .. }| msg)?;
    if overview {
        let api = p.api.lock();
        out["desktop"] = json!({
            "listening": api.is_some(),
            "error": *p.error.lock(),
            "fingerprint": api.as_ref().map(|a| a.fingerprint.clone()),
            "cert_path": api.as_ref().map(|_| data_dir().join("integration-tls").join("cert.pem")),
        });
        return Ok(out);
    }
    if itg::wants_listeners(&p.hub.pool).await != before {
        super::line_server::restart(app).await;
    }
    apply(app).await;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiterm_intake_core::integration::store;

    async fn app() -> tauri::App<tauri::test::MockRuntime> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        aiterm_intake_core::store::init_schema(&pool).await.unwrap();
        let app = tauri::test::mock_app();
        app.manage(IntakeDb { pool });
        app.manage(Arc::new(super::super::remote::RemoteState::default()));
        install(app.handle());
        app
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_local_api_is_https_only_and_keeps_its_certificate() {
        let app = app().await;
        ready(app.handle()).await;
        let hub = hub(app.handle()).unwrap();
        let (_, key) = store::add_system(&hub.pool, "s", Default::default(), 1).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let l = serve(hub.clone(), "127.0.0.1:0".parse().unwrap(), dir.path()).await;
        // 埠 0 的實際埠號不會回報，改用挑好的空埠。
        for t in l.unwrap().tasks {
            t.abort();
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let first = serve(hub, SocketAddr::from(([127, 0, 0, 1], port)), dir.path()).await.unwrap();
        // 不講 TLS 的連線掛著，不影響別人。
        let _stuck = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let cert = reqwest::Certificate::from_pem(&std::fs::read(dir.path().join("cert.pem")).unwrap()).unwrap();
        let http = reqwest::Client::builder().add_root_certificate(cert).build().unwrap();
        let url = format!("https://localhost:{port}/v1/integrations/events");
        assert_eq!(http.get(&url).bearer_auth(&key).send().await.unwrap().status(), 200);
        assert_eq!(http.get(&url).send().await.unwrap().status(), 401);
        assert!(reqwest::get(format!("http://127.0.0.1:{port}/v1/integrations/events")).await.is_err());
        let (again, _) = identity(dir.path()).unwrap();
        assert_eq!(aiterm_core::share::tls::hex_of(&<sha2::Sha256 as sha2::Digest>::digest(&again)), first.fingerprint);
        // 關閉之後，已經連著的連線也不能再用。
        first.open.store(false, Ordering::SeqCst);
        assert_eq!(http.get(&url).bearer_auth(&key).send().await.unwrap().status(), 503);
        for t in first.tasks {
            t.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_api_is_off_by_default_and_telegram_is_polled_only_when_a_system_uses_it() {
        let app = app().await;
        let h = app.handle();
        apply(h).await;
        assert!(platform(h).unwrap().api.lock().is_none());
        assert!(!wants_telegram(h).await);
        admin(h, json!({"op": "overview"})).await.unwrap();
        let pool = hub(h).unwrap().pool.clone();
        store::add_system(&pool, "s", store::SystemConfig { channels: vec!["telegram".into()], ..Default::default() }, 1).await.unwrap();
        assert!(!wants_telegram(h).await, "還沒確定是不是連著 server");
        assert!(!hub(h).unwrap().gw.active());
        ready(h).await;
        assert!(wants_telegram(h).await && hub(h).unwrap().gw.active());
        // 之前沒有人在等也收得到通知。
        tokio::time::timeout(std::time::Duration::from_secs(1), platform(h).unwrap().telegram_changed.notified()).await.unwrap();
        assert_eq!(bind_addr(&Settings::default()).to_string(), "127.0.0.1:8322");
        assert_eq!(admin(h, json!({"op": "nope"})).await.unwrap_err().contains("看不懂"), true);
    }

    /// 沒有專案、也還沒有整合系統：管理者開始找人，Teams 的入站就要開著，這個 Bot 也顯示監聽中。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bot_no_project_uses_starts_listening_once_the_admin_looks_for_people() {
        let app = app().await;
        let h = app.handle();
        ready(h).await;
        let server = Arc::new(super::super::line_server::LineServer::default());
        app.manage(server.clone());
        let pool = hub(h).unwrap().pool.clone();
        let mut g = aiterm_intake_core::config::load_global(&pool).await;
        g.line_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        aiterm_intake_core::config::save_global(&pool, &g).await.unwrap();
        let (rs, sec) = (super::super::remote::RemoteState::default(), super::super::teams::bot_tests::MemSecrets::default());
        super::super::teams::bot_add(h, &rs, "notices", "公司通知").await.unwrap();
        let creds = aiterm_intake_core::teams_server::Credentials { app_id: "app-1".into(), tenant_id: "t".into(), secret: "s".into(), public_url: String::new() };
        super::super::teams::set_credentials(h, &rs, &sec, Some("notices"), &creds).await.unwrap();
        assert!(!server.teams_listening());
        admin(h, json!({"op": "candidates", "refresh": true})).await.unwrap();
        assert!(server.teams_listening());
        let on: Vec<_> = super::super::teams::bots(h, &rs, &sec).await.unwrap().into_iter().filter(|b| b.listening).map(|b| b.id).collect();
        assert_eq!(on, ["notices"], "沒填憑證的預設 Bot 不算");
        server.stop();
    }
}
