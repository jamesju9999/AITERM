//! 共用狀態與通知。
use crate::db::Pools;
use crate::secrets::FileSecrets;
use aiterm_core::share::backoff::AuthBackoff;
use aiterm_intake_core::host::Notifier;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::broadcast;

/// 資料變動通知：遞增 `seq` 並推播給所有 WebSocket 連線。
pub struct Broadcast {
    seq: AtomicU64,
    tx: broadcast::Sender<u64>,
}

impl Broadcast {
    pub fn new() -> Arc<Self> {
        let (tx, _) = broadcast::channel(64);
        Arc::new(Self { seq: AtomicU64::new(1), tx })
    }
    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::SeqCst)
    }
    pub fn subscribe(&self) -> broadcast::Receiver<u64> {
        self.tx.subscribe()
    }
}

impl Broadcast {
    /// 測試用：不透過 trait 直接觸發一次變動通知。
    #[doc(hidden)]
    pub fn changed_for_test(&self) {
        Notifier::changed(self);
    }
}

impl Notifier for Broadcast {
    fn changed(&self) {
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.tx.send(n);
    }
}

pub struct AppState {
    pub pools: Pools,
    pub secrets: Arc<FileSecrets>,
    pub ai: Arc<crate::ai::ServerAi>,
    pub channels: crate::channels::Channels,
    /// 收訊管道（LINE webhook）綁定的位址；預設只收本機（前面通常有反向代理或 Tunnel）。
    pub channel_bind: std::net::IpAddr,
    pub events: Arc<Broadcast>,
    /// 成員被撤銷的通知（見 `members::revocations`），第一次用到才啟動。
    pub revocations: std::sync::OnceLock<tokio::sync::watch::Receiver<u64>>,
    pub fingerprint: String,
    pub data_dir: PathBuf,
    pub backoff: AuthBackoff,
    pub version: String,
    /// LINE API 位址；測試時指向假的 server。
    pub line_api_base: parking_lot::Mutex<String>,
    /// 測試用：設了以後寄信改丟進通道，不連 SMTP。
    /// Telegram API 位址；測試時指向假的 server。
    pub telegram_api_base: parking_lot::Mutex<String>,
    /// ClickUp API 位址；測試時指向假的 server。
    pub clickup_api_base: parking_lot::Mutex<String>,
    /// Teams 入站統計（最近入站、最近驗證失敗原因）。監聽重啟後仍保留。
    pub teams_stats: Arc<aiterm_intake_core::teams_server::TeamsStats>,
    /// Teams 入站驗章金鑰（正式抓 Bot Framework 的 openid metadata，24 小時快取；測試換成固定金鑰）。
    pub teams_keys: parking_lot::Mutex<Arc<dyn aiterm_intake_core::teams_auth::KeySource>>,
    /// Teams 出站取 token 的登入端點；測試時指向假的 server。
    pub teams_login_base: parking_lot::Mutex<String>,
    pub mail_tap: parking_lot::Mutex<Option<crate::mail::MailTap>>,
    /// 自動處理題目的執行器。
    pub runner: crate::runner::Runner,
    /// 共用看板的無頭編排迴圈。
    pub orchestrator_task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 工單的投件資料夾。
    pub drops: crate::order_drop::Drops,
    /// 一次只建立一個新系統：檢查名稱與數量、改名、清暫存都要在裡面做。
    pub new_systems: tokio::sync::Mutex<()>,
    /// 共用看板的定時器掃描迴圈。
    pub scheduler_task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 資料庫連線池（依 server 連線 id 快取）。
    /// 給 Claude Code 的資料庫工具（內建 MCP 端點）。
    pub mcp: crate::dbmcp::McpState,
    /// 第三方 MCP 處理途中的進度轉回 Teams（端點掛在 `mcp` 的本機埠）。
    pub progress: crate::progress::ProgressState,
    /// 系統連線的執行階段（每張卡、每個系統一個瀏覽器）。
    pub sys: crate::syscore::SysState,
    /// DB2 的 Java sidecar（第一次連 DB2 才啟動）。位置：環境變數 `AITERM_DB2_SIDECAR_DIR`，沒設就是資料目錄下的 `db2-sidecar/`。
    pub db2: Arc<aiterm_db::db2_sidecar::Db2SidecarState>,
    pub db_pools: tokio::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<dyn aiterm_db::adapter::DbAdapter>>>,
    /// Teams 頻道 → 共用知識庫的同步（登入背景工作、正在跑的來源、可注入的端點）。與 Teams 機器人無關。
    pub teams_sync: Arc<aiterm_intake_core::teams_sync::Runtime>,
    /// Teams 同步的排程掃描迴圈。
    pub teams_sync_task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 訊息平台（內部系統經由這裡與使用者互動），第一次用到才建立。
    pub integration: std::sync::OnceLock<Arc<aiterm_intake_core::integration::Hub>>,
    /// 訊息平台的寄件與事件迴圈。
    pub integration_tasks: parking_lot::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// 測試網頁（測試人員用的獨立埠）。
    pub test_web: crate::test_web::TestWeb,
    /// server 自己的憑證；測試網頁沒有另外指定憑證時沿用。
    pub identity: std::sync::OnceLock<crate::tls::Identity>,
}

/// DB2 sidecar 資料夾（內含 `db2sidecar.jar`，可附 `jre/`；沒附就用系統的 Java）。
pub fn db2_sidecar_dir(data_dir: &std::path::Path) -> PathBuf {
    match std::env::var("AITERM_DB2_SIDECAR_DIR") {
        Ok(d) if !d.trim().is_empty() => PathBuf::from(d.trim()),
        _ => data_dir.join("db2-sidecar"),
    }
}

impl AppState {
    pub fn with_channel_bind(pools: Pools, secrets: Arc<FileSecrets>, fingerprint: String, data_dir: PathBuf, channel_bind: std::net::IpAddr) -> Arc<Self> {
        let me = Self::new(pools, secrets, fingerprint, data_dir);
        // `new` 回傳 Arc；剛建立時只有一個參照，可以直接改。
        let mut me = Arc::try_unwrap(me).ok().expect("剛建立的 AppState 只有一個參照");
        me.channel_bind = channel_bind;
        Arc::new(me)
    }

    /// Office 檔文字副本的位置；`None`＝這個資料目錄擋不住別的題目來讀，不使用副本。
    pub fn office_root(&self) -> Option<PathBuf> {
        aiterm_intake_core::office_copies::usable_root(self.data_dir.join("office"))
    }

    pub fn new(pools: Pools, secrets: Arc<FileSecrets>, fingerprint: String, data_dir: PathBuf) -> Arc<Self> {
        let ai = Arc::new(crate::ai::ServerAi::new(pools.intake.clone(), secrets.clone()));
        Arc::new(Self { pools, secrets, ai, channels: Default::default(), channel_bind: std::net::Ipv4Addr::LOCALHOST.into(), events: Broadcast::new(), revocations: Default::default(), fingerprint, data_dir: data_dir.clone(), backoff: AuthBackoff::new(), version: env!("CARGO_PKG_VERSION").to_string(), line_api_base: parking_lot::Mutex::new(aiterm_intake_core::line_server::API_BASE.to_string()), telegram_api_base: parking_lot::Mutex::new(crate::telegram::API_BASE.to_string()), clickup_api_base: parking_lot::Mutex::new(aiterm_intake_core::testing::clickup::API_BASE.to_string()), teams_stats: Default::default(), teams_keys: parking_lot::Mutex::new(Arc::new(aiterm_intake_core::teams_auth::HttpKeySource::new(aiterm_intake_core::teams_auth::OPENID_METADATA_URL, aiterm_intake_core::teams_auth::system_clock()))), teams_login_base: parking_lot::Mutex::new(aiterm_intake_core::teams_api::LOGIN_BASE.to_string()), mail_tap: parking_lot::Mutex::new(None), runner: Default::default(), orchestrator_task: parking_lot::Mutex::new(None), drops: Default::default(), new_systems: Default::default(), scheduler_task: parking_lot::Mutex::new(None), mcp: Default::default(), progress: Default::default(), sys: Default::default(), db_pools: Default::default(), db2: Arc::new(aiterm_db::db2_sidecar::Db2SidecarState::new(db2_sidecar_dir(&data_dir))), teams_sync: Default::default(), teams_sync_task: parking_lot::Mutex::new(None), integration: Default::default(), integration_tasks: Default::default(), test_web: Default::default(), identity: Default::default() })
    }
}
