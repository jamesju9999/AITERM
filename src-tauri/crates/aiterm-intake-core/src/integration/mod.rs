//! 訊息平台：讓內部系統透過服務台的 Teams／LINE／Telegram／Email 通知、詢問使用者或與使用者對話。
//! 規則全在這裡；宿主（server、桌面版）只實作 [`Gateway`]，並把收到的訊息先交給 [`Hub::route`]。
//! 設計：docs/superpowers/specs/2026-12-25-integration-messaging-design.md
pub mod admin;
pub mod conversations;
pub mod events;
pub mod http;
pub mod link;
pub mod outbox;
pub mod questions;
pub mod store;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use crate::host::Secrets;
use crate::line_delivery::LineApi;
use crate::teams_api::{CardRef, TeamsApi};
use crate::teams_auth::Clock;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const TEAMS: &str = "teams";
pub const TELEGRAM: &str = "telegram";
pub const LINE: &str = "line";
pub const EMAIL: &str = "email";
/// 沒有個人偏好時依序選用。
pub const CHANNELS: [&str; 4] = [TEAMS, TELEGRAM, LINE, EMAIL];

/// 給呼叫端的錯誤：HTTP 狀態碼＋看得懂的說明（不含金鑰、代碼）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiErr {
    pub status: u16,
    pub msg: String,
}

pub fn err(status: u16, msg: impl Into<String>) -> ApiErr {
    ApiErr { status, msg: msg.into() }
}

impl From<sqlx::Error> for ApiErr {
    fn from(e: sqlx::Error) -> Self {
        log::warn!("訊息平台：資料庫錯誤：{e}");
        err(500, "資料庫錯誤")
    }
}

impl std::fmt::Display for ApiErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

pub type Res<T> = Result<T, ApiErr>;

/// 宿主提供的連線與憑證。
#[async_trait::async_trait]
pub trait Gateway: Send + Sync {
    /// 沒設憑證時回傳永遠「尚未設定」的實作。
    async fn teams(&self, bot: &str) -> Arc<dyn TeamsApi>;
    async fn line(&self, channel: &str) -> Option<Arc<dyn LineApi>>;
    /// （API 位址, 機器人金鑰）
    async fn telegram(&self) -> Option<(String, String)>;
    async fn mail(&self, to: &str, subject: &str, body: &str) -> Result<(), String>;
    async fn mail_ready(&self) -> bool;
    fn secrets(&self) -> Arc<dyn Secrets>;
    /// 桌面版連到 server 時回 `false`：本機不收、不送、不開 API。
    fn active(&self) -> bool {
        true
    }
    /// 畫面要重讀。
    fn changed(&self);
}

/// 一個可以送訊息過去的地方。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dest {
    pub channel: String,
    /// Teams 的 Bot id 或 LINE 的官方帳號 id；其他管道是空字串。
    #[serde(default)]
    pub bot: String,
    /// Teams：aad 或頻道 id；LINE：U／C／R 編號；Telegram：chat id；Email：信箱。
    pub address: String,
    #[serde(default)]
    pub group: bool,
    /// Teams 對話中回覆用的位置（私訊或討論串）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teams_conv: Option<CardRef>,
    /// Email 對話的識別碼（放在主旨，回信時用來對回對話）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_token: Option<String>,
}

impl Dest {
    /// 同一個地方的訊息要依序送。
    pub fn lane(&self) -> String {
        let at = self.teams_conv.as_ref().map(|c| c.conversation_id.as_str()).unwrap_or(&self.address);
        format!("{}|{}|{at}", self.channel, self.bot)
    }
}

pub struct Hub {
    pub pool: SqlitePool,
    pub gw: Arc<dyn Gateway>,
    /// 使用者傳來的附件放這裡。
    pub files_root: PathBuf,
    pub clock: Clock,
    http: reqwest::Client,
    rate: parking_lot::Mutex<HashMap<String, (i64, i64)>>,
    wake: tokio::sync::Notify,
    sending: tokio::sync::Mutex<()>,
    posting: tokio::sync::Mutex<()>,
    /// 這次執行的識別碼：分辨「正在處理」與「上次執行中斷、沒做完」的訊息。
    boot: String,
}

impl Hub {
    pub fn new(pool: SqlitePool, gw: Arc<dyn Gateway>, files_root: PathBuf, clock: Clock) -> Arc<Self> {
        // webhook 不跟隨轉址：避免被用來探測其他內部服務。
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(10)).build().unwrap_or_default();
        Arc::new(Self { pool, gw, files_root, clock, http, rate: Default::default(), wake: Default::default(), sending: Default::default(), posting: Default::default(), boot: new_id() })
    }

    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    /// 有東西要送，不必等下一次掃描。
    pub fn kick(&self) {
        self.wake.notify_one();
    }

    /// 每分鐘則數。
    pub(crate) fn rate_ok(&self, system: &str, per_min: i64) -> bool {
        let minute = self.now() / 60;
        let mut m = self.rate.lock();
        let e = m.entry(system.to_string()).or_insert((minute, 0));
        if e.0 != minute {
            *e = (minute, 0);
        }
        if e.1 >= per_min {
            return false;
        }
        e.1 += 1;
        true
    }

    /// 背景迴圈：寄件、webhook、逾時與清理。
    pub fn start(self: &Arc<Self>) -> Vec<tokio::task::JoinHandle<()>> {
        let (a, b) = (self.clone(), self.clone());
        vec![
            tokio::spawn(async move {
                let mut cleaned = 0;
                loop {
                    if a.gw.active() {
                        if let Err(e) = a.tick().await {
                            log::warn!("訊息平台：{e}");
                        }
                        if a.now() - cleaned > 3600 {
                            cleaned = a.now();
                            if let Err(e) = a.housekeeping().await {
                                log::warn!("訊息平台清理：{e}");
                            }
                        }
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(2), a.wake.notified()).await;
                }
            }),
            // webhook 獨立一條：對方很慢時不拖住寄件。
            tokio::spawn(async move {
                loop {
                    if b.gw.active() {
                        if let Err(e) = b.tick_webhooks().await {
                            log::warn!("訊息平台 webhook：{e}");
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }),
        ]
    }

    /// 掃一次：送出等待中的訊息、處理逾時。
    pub async fn tick(&self) -> Res<()> {
        self.expire_questions().await?;
        self.conversation_timeouts().await?;
        self.tick_outbox().await
    }

    /// 清掉過期的內容。
    pub async fn housekeeping(&self) -> Res<()> {
        let now = self.now();
        let s = store::settings(&self.pool).await;
        let day = 86_400;
        let keep = now - s.keep_days.max(1) * day;
        sqlx::query("DELETE FROM integration_events WHERE created_at < ? AND state != 'pending'").bind(now - 7 * day).execute(&self.pool).await?;
        sqlx::query("UPDATE integration_outbox SET payload = '' WHERE created_at < ? AND state NOT IN ('waiting','sending')").bind(keep).execute(&self.pool).await?;
        // 這個月的 LINE 用量要留著算上限。
        sqlx::query("DELETE FROM integration_outbox WHERE created_at < ? AND state NOT IN ('waiting','sending')").bind(keep.min(now - 62 * day)).execute(&self.pool).await?;
        sqlx::query("DELETE FROM integration_conversations WHERE status = 'ended' AND last_at < ?").bind(keep).execute(&self.pool).await?;
        let audit = now - s.audit_keep_days.max(1) * day;
        sqlx::query("DELETE FROM integration_questions WHERE status != 'open' AND created_at < ?").bind(audit).execute(&self.pool).await?;
        sqlx::query("DELETE FROM integration_audit WHERE ts < ?").bind(audit).execute(&self.pool).await?;
        sqlx::query("DELETE FROM integration_seen WHERE at < ?").bind(now - 2 * day).execute(&self.pool).await?;
        sqlx::query("DELETE FROM integration_pending WHERE expires_at < ?").bind(now).execute(&self.pool).await?;
        sqlx::query("DELETE FROM link_codes WHERE expires_at < ?").bind(now - day).execute(&self.pool).await?;
        sqlx::query("DELETE FROM link_attempts WHERE at < ?").bind(now - day).execute(&self.pool).await?;
        for (id, path) in sqlx::query_as::<_, (String, String)>("SELECT id, path FROM integration_files WHERE expires_at < ?").bind(now).fetch_all(&self.pool).await? {
            if let Err(e) = std::fs::remove_file(&path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("訊息平台：刪除過期附件失敗：{e}");
                    continue;
                }
            }
            sqlx::query("DELETE FROM integration_files WHERE id = ?").bind(id).execute(&self.pool).await?;
        }
        Ok(())
    }
}

/// 任一啟用中的整合系統用得到這個管道（決定要不要開監聽或輪詢）。
pub async fn uses(pool: &SqlitePool, channel: &str) -> bool {
    store::systems(pool).await.unwrap_or_default().iter().any(|s| s.enabled && s.config.channels.iter().any(|c| c == channel))
}

/// 要不要為訊息平台收這個管道的訊息：有系統在用，或管理者已經開始綁定人員、找群組（那時通常還沒有系統）。
pub async fn wants(pool: &SqlitePool, channel: &str) -> bool {
    uses(pool, channel).await || (channel != EMAIL && store::receiving(pool).await)
}

/// 要為訊息平台開 Teams 的入站監聽：需要收 Teams，而且有啟用、設好 App ID 的 Bot。
pub async fn wants_teams(pool: &SqlitePool) -> bool {
    wants(pool, TEAMS).await && crate::teams_bots::list(pool).await.iter().any(|b| b.enabled && !b.app_id.trim().is_empty())
}

/// 只用 Email 時也要把確認頁開在公開網址指到的那個埠。
pub async fn wants_pages(pool: &SqlitePool) -> bool {
    let test_center = store::system(pool, store::TEST_CENTER).await.ok().flatten().is_some_and(|s| s.enabled && s.config.allows_channel(EMAIL));
    (test_center || uses(pool, EMAIL).await) && !store::settings(pool).await.public_url.is_empty()
}

/// 這個整合需要哪些入站監聽（LINE, Teams, 確認頁）；宿主比對前後有沒有變，決定要不要重開。
pub async fn wants_listeners(pool: &SqlitePool) -> (bool, bool, bool) {
    (wants(pool, LINE).await, wants_teams(pool).await, wants_pages(pool).await)
}

/// 32 bytes 系統亂數，URL 安全。
pub(crate) fn random() -> String {
    let mut b = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("系統亂數不可用");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub(crate) fn hash(s: &str) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(s.as_bytes()))
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(crate) fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>()) }
}

pub async fn init_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS integrations (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, key_hash TEXT NOT NULL UNIQUE, command TEXT UNIQUE, config TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS people (id TEXT PRIMARY KEY NOT NULL, display_name TEXT NOT NULL, external_ref TEXT UNIQUE, preferred TEXT NOT NULL DEFAULT '', active INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL)",
        // 一個帳號只屬於一個人；一個人在同一個 Bot 只有一個帳號。
        "CREATE TABLE IF NOT EXISTS person_channels (person_id TEXT NOT NULL, channel TEXT NOT NULL, bot TEXT NOT NULL DEFAULT '', address TEXT NOT NULL, verified_at INTEGER NOT NULL, method TEXT NOT NULL, PRIMARY KEY (channel, bot, address), UNIQUE (person_id, channel, bot))",
        "CREATE TABLE IF NOT EXISTS link_codes (hash TEXT PRIMARY KEY NOT NULL, kind TEXT NOT NULL, person_id TEXT NOT NULL, ref_id TEXT NOT NULL DEFAULT '', channel TEXT NOT NULL DEFAULT '', address TEXT NOT NULL DEFAULT '', integration_id TEXT NOT NULL DEFAULT '', expires_at INTEGER NOT NULL, used_at INTEGER)",
        "CREATE TABLE IF NOT EXISTS link_attempts (sender TEXT NOT NULL, at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS message_targets (alias TEXT PRIMARY KEY NOT NULL, label TEXT NOT NULL DEFAULT '', dest TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS integration_outbox (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, integration_id TEXT NOT NULL, kind TEXT NOT NULL, ref_id TEXT NOT NULL DEFAULT '', target TEXT NOT NULL, channel TEXT NOT NULL, lane TEXT NOT NULL, dest TEXT NOT NULL, payload TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'waiting', error TEXT, idem_key TEXT, body_hash TEXT NOT NULL DEFAULT '', cost INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL DEFAULT 0, first_at INTEGER, via_reply INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, sent_at INTEGER, UNIQUE (integration_id, idem_key))",
        "CREATE INDEX IF NOT EXISTS idx_integration_outbox_state ON integration_outbox(state, next_at)",
        "CREATE INDEX IF NOT EXISTS idx_integration_outbox_cost ON integration_outbox(integration_id, channel, created_at)",
        "CREATE TABLE IF NOT EXISTS integration_questions (id TEXT PRIMARY KEY NOT NULL, integration_id TEXT NOT NULL, code TEXT NOT NULL UNIQUE, target TEXT NOT NULL, dest TEXT NOT NULL, answerers TEXT NOT NULL, text TEXT NOT NULL, options TEXT NOT NULL, subject_ref TEXT NOT NULL DEFAULT '', subject_hash TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'open', answer TEXT, sent_ref TEXT, idem_key TEXT, body_hash TEXT NOT NULL DEFAULT '', expires_at INTEGER NOT NULL, created_at INTEGER NOT NULL, closed_at INTEGER, UNIQUE (integration_id, idem_key))",
        "CREATE INDEX IF NOT EXISTS idx_integration_questions_open ON integration_questions(status, expires_at)",
        // 按了需要說明的選項之後，等這個人的下一則訊息。
        "CREATE TABLE IF NOT EXISTS integration_pending (channel TEXT NOT NULL, bot TEXT NOT NULL, chat TEXT NOT NULL, person_id TEXT NOT NULL, question_id TEXT NOT NULL, opt INTEGER NOT NULL, prompt TEXT, expires_at INTEGER NOT NULL, PRIMARY KEY (channel, bot, chat, person_id))",
        "CREATE TABLE IF NOT EXISTS integration_conversations (id TEXT PRIMARY KEY NOT NULL, integration_id TEXT NOT NULL, person_id TEXT NOT NULL, channel TEXT NOT NULL, bot TEXT NOT NULL, chat TEXT NOT NULL, dest TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open', started_by TEXT NOT NULL, started_at INTEGER NOT NULL, last_at INTEGER NOT NULL, waiting_since INTEGER, ended_at INTEGER, end_reason TEXT)",
        // 同一人在同一聊天室同時只有一段。
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_integration_conv_open ON integration_conversations(channel, bot, chat, person_id) WHERE status = 'open'",
        "CREATE TABLE IF NOT EXISTS integration_files (id TEXT PRIMARY KEY NOT NULL, integration_id TEXT NOT NULL, name TEXT NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL, expires_at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS integration_events (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, integration_id TEXT NOT NULL, type TEXT NOT NULL, lane TEXT NOT NULL, body TEXT NOT NULL, state TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL DEFAULT 0, retry_from INTEGER NOT NULL, last_error TEXT, created_at INTEGER NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_integration_events_state ON integration_events(state, next_at)",
        "CREATE INDEX IF NOT EXISTS idx_integration_events_system ON integration_events(integration_id, seq)",
        "CREATE TABLE IF NOT EXISTS integration_seen (channel TEXT NOT NULL, bot TEXT NOT NULL, message_id TEXT NOT NULL, at INTEGER NOT NULL, owner TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (channel, bot, message_id))",
        "CREATE TABLE IF NOT EXISTS integration_audit (id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, integration_id TEXT NOT NULL DEFAULT '', actor TEXT NOT NULL, action TEXT NOT NULL, target TEXT NOT NULL DEFAULT '', detail TEXT NOT NULL DEFAULT '')",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    Ok(())
}
