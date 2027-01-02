//! 整合測試用：在隨機埠起一個真的 TLS server（記憶體資料庫、暫存資料夾）。
use crate::db;
use crate::members::{self, Role};
use crate::secrets::FileSecrets;
use crate::server::{self, Running};
use crate::state::AppState;
use std::sync::Arc;

/// 給 webhook／網頁表單用的空埠。不用 `bind(":0")` 借了再放：那是系統隨機分配的範圍，放掉後到真正綁定之前，
/// 會被同時在跑的其他測試（連線的來源埠、別台測試 server）拿走，監聽就起不來。
/// 這裡避開三個平台的隨機範圍（Linux 32768 起、macOS／Windows 49152 起），同一個行程內也不重複發。
pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    for _ in 0..10_000 {
        let n = std::process::id().wrapping_mul(37).wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed));
        let port = 20_000 + (n % 10_000) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("20000–29999 找不到空埠");
}

pub struct TestServer {
    pub running: Running,
    pub dir: tempfile::TempDir,
}

impl TestServer {
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let identity = crate::tls::load_or_generate(dir.path(), vec!["127.0.0.1".into()]).unwrap();
        let pools = db::open(dir.path()).await.unwrap();
        let secrets = Arc::new(FileSecrets::open(dir.path()).unwrap());
        let state = AppState::new(pools, secrets, identity.fingerprint(), dir.path().to_path_buf());
        let running = server::start("127.0.0.1:0".parse().unwrap(), state, identity).await.unwrap();
        // 處理中提示的迴圈會自己往聊天平台送訊息，慢的機器上會混進「只送一次」之類的檢查；要測提示的直接呼叫 `notices::tick_once`。
        if let Some(h) = running.state.channels.notices.lock().take() {
            h.abort();
        }
        if let Some(h) = running.state.channels.approvals.lock().take() {
            h.abort();
        }
        // 群組掃描一啟動就會先跑一輪；慢的機器上這一輪會晚到，搶先處理掉測試剛送進來的訊息。要掃描的直接呼叫 `channels::tick_once`。
        if let Some(h) = running.state.channels.ticker.lock().take() {
            h.abort();
        }
        Self { running, dir }
    }
    pub fn addr(&self) -> String {
        format!("127.0.0.1:{}", self.running.addr.port())
    }
    pub fn state(&self) -> &Arc<AppState> {
        &self.running.state
    }
    /// 配對一位成員，回傳可呼叫 API 的 Client。
    pub async fn paired(&self, name: &str, role: Role) -> aiterm_intake_client::api::Api {
        let code = self.invite(name, role).await;
        let p = aiterm_intake_client::pair::pair(&self.addr(), &code).await.expect("配對");
        aiterm_intake_client::api::Api::new(&self.addr(), &p.token, Some(p.response.fingerprint)).unwrap()
    }
    /// 在 server 上直接建一個專案，回傳 id。
    pub async fn project(&self, name: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO projects(id, name, work_dir, created_at) VALUES (?,?,?,?)").bind(&id).bind(name).bind("").bind(db::now()).execute(&self.state().pools.server).await.unwrap();
        id
    }
    /// 直接建一個邀請，回傳邀請碼。
    pub async fn invite(&self, name: &str, role: Role) -> String {
        members::create_invite(&self.state().pools.server, name, role, db::now()).await.unwrap().code
    }
}
