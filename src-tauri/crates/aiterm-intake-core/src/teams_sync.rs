//! 定期把 Teams 頻道同步成共用知識庫（子專案 B）。server 與桌面版共用這份核心：
//! 設定與來源存在 intake 資料庫的設定表，refresh token 存宿主的祕密（server＝加密祕密檔，桌面＝鑰匙圈），
//! 輸出在 `<root>/<子資料夾>/`，增量游標在 `<root>/<子資料夾>/.teams/state.json`（與桌面匯出相同）。
//!
//! 登入走 OAuth 裝置代碼流程（server 開不了瀏覽器）：`start_login` 取得代碼，背景工作輪詢直到完成。
//! 與 Teams 機器人收訊（`teams_server`／`teams_api`）完全分開：不讀 Bot 的 `teams_*` 設定、不共用祕密。
//! 設計見 docs/superpowers/specs/2026-12-02-teams-bot-and-server-sync-design.md「子專案 B」，
//! 協定與錯誤分類見 docs/superpowers/specs/teams-bot-protocol-notes.md「裝置代碼登入」。
//!
//! 祕密規則：refresh token、access token、device_code 不進任何回應、錯誤訊息或日誌。
use crate::host::{Notifier, Secrets};
use crate::store;
use aiterm_teams::auth::{scopes, Endpoints};
use aiterm_teams::device::{poll_device_login, start_device_login, DeviceCode};
pub use aiterm_teams::device::{Sleeper, TokioSleeper};
use aiterm_teams::export::{export_channel, ExportOptions};
use aiterm_teams::graph::{GraphClient, GraphError, GRAPH_BASE};
use aiterm_teams::state::SyncState;
use aiterm_teams::token::{AuthError, RefreshTokenStore, RefreshingTokenProvider, TokenProvider};
use aiterm_teams::ChannelSel;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 保存 refresh token 的祕密 id（與機器人的 `teams_bot_secret` 分開）。
pub const REFRESH_TOKEN_SECRET: &str = "teams_sync_refresh_token";
pub const DEFAULT_INTERVAL_MINUTES: u32 = 360;
pub const MIN_INTERVAL_MINUTES: u32 = 15;
/// 暫時性錯誤的第一次退避；之後每次加倍，最長不超過來源自己的間隔。
pub const TRANSIENT_BACKOFF_SECS: i64 = 300;
/// 輸出根目錄底下的資料夾名（server：`<data dir>/teams-kb`）。
pub const ROOT_DIR_NAME: &str = "teams-kb";

const KEY_CONFIG: &str = "teams_sync.config";
const KEY_SOURCES: &str = "teams_sync.sources";
const KEY_STATUS: &str = "teams_sync.status";
const KEY_AUTH_ERROR: &str = "teams_sync.auth_error";

// ---------------------------------------------------------------- 型別（API 形狀）

/// 登入用的 Azure 應用程式註冊（使用者自填，沒有內建值）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncConfig {
    #[serde(default)]
    pub tenant: String,
    #[serde(default)]
    pub client_id: String,
    /// 登入時一併要 `Files.Read.All`（下載附件／圖片需要）。改了要重新登入才生效。
    #[serde(default)]
    pub include_files: bool,
}

impl SyncConfig {
    pub fn is_set(&self) -> bool {
        !self.tenant.trim().is_empty() && !self.client_id.trim().is_empty()
    }
    pub fn scope(&self) -> String {
        scopes(self.include_files)
    }
}

fn default_interval() -> u32 {
    DEFAULT_INTERVAL_MINUTES
}
fn yes() -> bool {
    true
}

/// 一個同步來源：一個頻道 → 一個輸出子資料夾。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// 新增時留空，由 server 產生。
    #[serde(default)]
    pub id: String,
    pub team_id: String,
    #[serde(default)]
    pub team_name: String,
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    /// 輸出子資料夾名（單一層、不可含路徑分隔、`..` 或以 `.` 開頭）。
    pub folder: String,
    #[serde(default = "default_interval")]
    pub interval_minutes: u32,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// 比照桌面匯出：下載附件與圖片（需要登入時有 `Files.Read.All`）。
    #[serde(default)]
    pub include_attachments: bool,
}

/// 每個來源的執行結果（持久化）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceRun {
    #[serde(default)]
    pub last_run_at: Option<i64>,
    /// `ok`／`error`／`transient`／`needs_login`。
    #[serde(default)]
    pub last_result: Option<String>,
    #[serde(default)]
    pub last_success_at: Option<i64>,
    #[serde(default)]
    pub threads_written: usize,
    #[serde(default)]
    pub threads_unchanged: usize,
    #[serde(default)]
    pub attachments_saved: usize,
    #[serde(default)]
    pub attachments_failed: usize,
    #[serde(default)]
    pub files_permission_missing: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub consecutive_failures: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceView {
    #[serde(flatten)]
    pub source: Source,
    /// 輸出資料夾的絕對路徑（要加進專案參考資料夾就用這個）。
    pub path: String,
    #[serde(flatten)]
    pub run: SourceRun,
    /// 下一次排程（unix 秒）；停用或未登入時為 null。
    pub next_run_at: Option<i64>,
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    /// 已取得裝置代碼，等使用者到驗證網址輸入。
    Pending,
    SignedIn,
    /// 沒有可用的 refresh token（從沒登入、登出、或被 Microsoft 判定失效）。
    NeedsLogin,
    Declined,
    Expired,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginStatus {
    pub state: LoginState,
    #[serde(default)]
    pub user_code: Option<String>,
    #[serde(default)]
    pub verification_uri: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub message: Option<String>,
    /// 失敗原因（Microsoft 的 error_description 前段；不含任何 token）。
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_codes: Vec<i64>,
    /// 給人看的處理建議（例如「允許公用用戶端流程」未開、組織政策封鎖裝置代碼）。
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub at: Option<i64>,
}

impl LoginStatus {
    fn bare(state: LoginState) -> Self {
        Self { state, user_code: None, verification_uri: None, expires_at: None, message: None, error: None, error_codes: Vec::new(), hint: None, at: None }
    }
}

/// `POST login/start` 的回應（沒有 device_code）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceStart {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncStatus {
    pub config: SyncConfig,
    pub login: LoginStatus,
    /// 輸出根目錄（絕對路徑）。
    pub root: String,
    pub sources: Vec<SourceView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelChoice {
    pub channel_id: String,
    pub channel_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamChoice {
    pub team_id: String,
    pub team_name: String,
    pub channels: Vec<ChannelChoice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachRequest {
    pub project_id: String,
    /// true＝加到「僅內部」那組；預設加到共用那組。
    #[serde(default)]
    pub internal: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachResult {
    pub path: String,
    /// false＝本來就在清單裡。
    pub added: bool,
}

/// 操作失敗的種類（宿主依此決定 HTTP 狀態碼）。
#[derive(Debug, Clone, PartialEq)]
pub enum SyncError {
    BadRequest(String),
    NotFound,
    /// 同一個輸出資料夾正在同步。
    Busy,
    /// 沒有可用的登入（要先做裝置代碼登入）。
    NeedsLogin(String),
    /// Microsoft／Graph／磁碟等失敗。
    Failed(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::BadRequest(s) | SyncError::NeedsLogin(s) | SyncError::Failed(s) => f.write_str(s),
            SyncError::NotFound => f.write_str("找不到這個同步來源"),
            SyncError::Busy => f.write_str("這個來源的資料夾正在同步，請稍後再試"),
        }
    }
}

// ---------------------------------------------------------------- 錯誤說明

/// 依 AADSTS 碼與 `error` 給處理建議。分流靠 `error`／錯誤碼，不靠 description 文字（只在沒有錯誤碼時找 `AADSTS<n>`）。
pub fn hint_for(error: &str, codes: &[i64], description: &str) -> Option<String> {
    let has = |c: i64| codes.contains(&c) || (codes.is_empty() && description.contains(&format!("AADSTS{c}:")));
    if has(7000218) {
        return Some("Azure 應用程式註冊沒有開啟「允許公用用戶端流程」：到 Entra 系統管理中心 → 應用程式註冊 → 這個 App → 驗證 → 進階設定，把「允許公用用戶端流程（Allow public client flows）」設為「是」後再登入一次。".into());
    }
    if has(530035) {
        return Some("租用戶啟用了「安全性預設值」，封鎖了裝置代碼登入（AADSTS530035）。請租用戶管理員停用安全性預設值，或改用條件式存取並排除這個流程。".into());
    }
    if has(53003) {
        return Some("組織的條件式存取原則封鎖了這次登入（AADSTS53003，可能封鎖了裝置代碼流程）。請洽租用戶管理員放行。".into());
    }
    if has(700016) {
        return Some("找不到這個 client id 的應用程式：請確認 client id 與租用戶 ID 是同一個租用戶裡的應用程式註冊。".into());
    }
    if has(7000112) {
        return Some("這個應用程式已被停用，請洽租用戶管理員。".into());
    }
    if has(65001) || error == "consent_required" || error == "invalid_scope" {
        return Some("權限尚未同意（或剛改了要不要下載附件）：可能需要租用戶管理員同意，同意後再重新登入。".into());
    }
    if has(50173) || has(700082) || has(70043) {
        return Some("Microsoft 的登入已失效（被撤銷、太久沒用或組織要求定期重新登入），請重新登入。".into());
    }
    if error == "invalid_client" || error == "unauthorized_client" {
        return Some("應用程式註冊設定有誤：請檢查 client id、租用戶 ID，以及「允許公用用戶端流程」是否已開啟。".into());
    }
    None
}

/// 錯誤 → (說明, AADSTS 碼, 建議)。不含 token。
pub fn describe(e: &AuthError) -> (String, Vec<i64>, Option<String>) {
    match e {
        AuthError::NeedsLogin(d) | AuthError::Config(d) | AuthError::Declined(d) | AuthError::Expired(d) | AuthError::BadVerificationCode(d) => {
            (d.to_string(), d.error_codes.clone(), hint_for(&d.error, &d.error_codes, &d.description))
        }
        other => {
            let s = other.to_string();
            let h = hint_for("", &[], &s);
            (s, Vec::new(), h)
        }
    }
}

// ---------------------------------------------------------------- 路徑

/// 輸出子資料夾名的檢查：一層、非空、不含分隔字元與 `..`、不以 `.` 開頭（隱藏資料夾會被知識庫略過）。
pub fn validate_folder(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("輸出資料夾名不能是空的".into());
    }
    if n.chars().count() > 80 {
        return Err("輸出資料夾名太長（最多 80 字）".into());
    }
    if n.starts_with('.') || n.contains("..") {
        return Err("輸出資料夾名不能以「.」開頭或含「..」".into());
    }
    if n.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()) {
        return Err("輸出資料夾名只能是單一層名稱，不能含路徑分隔或 \\ / : * ? \" < > |".into());
    }
    if Path::new(n).is_absolute() {
        return Err("輸出資料夾名不能是絕對路徑".into());
    }
    Ok(n.to_string())
}

/// 實際要寫的資料夾：`<root>/<folder>`。建立根目錄；資料夾若已存在不可是符號連結，
/// 解析後也必須仍在根目錄底下（擋掉事後被換成連結的情況）。
pub fn source_dir(root: &Path, folder: &str) -> Result<PathBuf, String> {
    let folder = validate_folder(folder)?;
    std::fs::create_dir_all(root).map_err(|e| format!("無法建立輸出根目錄：{e}"))?;
    let root_real = std::fs::canonicalize(root).map_err(|e| format!("無法解析輸出根目錄：{e}"))?;
    let dir = root.join(&folder);
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.file_type().is_symlink() => return Err("輸出資料夾是符號連結，為避免寫到根目錄以外已拒絕".into()),
        Ok(m) if !m.is_dir() => return Err("輸出資料夾的位置已有同名檔案".into()),
        Ok(_) => {}
        Err(_) => std::fs::create_dir_all(&dir).map_err(|e| format!("無法建立輸出資料夾：{e}"))?,
    }
    let real = std::fs::canonicalize(&dir).map_err(|e| format!("無法解析輸出資料夾：{e}"))?;
    if !real.starts_with(&root_real) || real == root_real {
        return Err("輸出資料夾不在輸出根目錄底下，已拒絕".into());
    }
    Ok(real)
}

fn display_path(root: &Path, folder: &str) -> String {
    root.join(folder).to_string_lossy().into_owned()
}

// ---------------------------------------------------------------- 排程

/// 下一次該跑的時間（unix 秒）。從沒跑過＝馬上；暫時性失敗＝退避（5 分起每次加倍，最長一個間隔）；其他＝一個間隔後。
pub fn next_run_at(src: &Source, run: &SourceRun) -> i64 {
    let Some(last) = run.last_run_at else { return 0 };
    let interval = i64::from(src.interval_minutes.max(MIN_INTERVAL_MINUTES)) * 60;
    let wait = if run.last_result.as_deref() == Some("transient") {
        let exp = run.consecutive_failures.saturating_sub(1).min(16);
        (TRANSIENT_BACKOFF_SECS.saturating_mul(1i64 << exp)).min(interval)
    } else {
        interval
    };
    last + wait
}

pub fn is_due(src: &Source, run: &SourceRun, now: i64) -> bool {
    src.enabled && now >= next_run_at(src, run)
}

// ---------------------------------------------------------------- 執行階段

enum Phase {
    Idle,
    Pending { gen: u64, info: DeviceStart, expires_at: i64, task: tokio::task::JoinHandle<()> },
    Finished { gen: u64, status: LoginStatus },
}

/// 每個宿主一份的執行階段狀態：登入背景工作、正在同步的資料夾、可注入的端點與等待。
pub struct Runtime {
    login_base: Mutex<String>,
    graph_base: Mutex<String>,
    sleeper: Mutex<Arc<dyn Sleeper>>,
    phase: Mutex<Phase>,
    gen: Mutex<u64>,
    /// 資料夾（小寫）→ 正在跑的來源 id。同一資料夾同時只跑一個（游標檔與 Markdown 才不會互相覆蓋）。
    running: Mutex<HashMap<String, String>>,
    /// 設定與狀態的讀改寫序列化。
    write: tokio::sync::Mutex<()>,
    /// 共用的 token 提供者（快取 access token，避免每個來源都換一次）。設定或登入變動就清掉。
    provider: Mutex<Option<Arc<dyn TokenProvider>>>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            login_base: Mutex::new(Endpoints::production().authority),
            graph_base: Mutex::new(GRAPH_BASE.to_string()),
            sleeper: Mutex::new(Arc::new(TokioSleeper)),
            phase: Mutex::new(Phase::Idle),
            gen: Mutex::new(0),
            running: Mutex::new(HashMap::new()),
            write: tokio::sync::Mutex::new(()),
            provider: Mutex::new(None),
        }
    }
}

impl Runtime {
    /// 測試用：登入端點（預設 `https://login.microsoftonline.com`）。
    pub fn set_login_base(&self, base: &str) {
        *self.login_base.lock() = base.trim_end_matches('/').to_string();
        self.provider.lock().take();
    }
    /// 測試用：Graph 位址（預設正式的 v1.0）。
    pub fn set_graph_base(&self, base: &str) {
        *self.graph_base.lock() = base.trim_end_matches('/').to_string();
    }
    /// 測試用：裝置代碼輪詢的等待。
    pub fn set_sleeper(&self, s: Arc<dyn Sleeper>) {
        *self.sleeper.lock() = s;
    }
    fn endpoints(&self) -> Endpoints {
        Endpoints { authority: self.login_base.lock().clone() }
    }
    fn next_gen(&self) -> u64 {
        let mut g = self.gen.lock();
        *g += 1;
        *g
    }
    fn cancel_pending(&self) {
        let old = std::mem::replace(&mut *self.phase.lock(), Phase::Idle);
        if let Phase::Pending { task, .. } = old {
            task.abort();
        }
    }
    fn running_source(&self, folder: &str) -> Option<String> {
        self.running.lock().get(&folder.to_lowercase()).cloned()
    }
}

/// 同步的宿主環境。
#[derive(Clone)]
pub struct Host {
    pub pool: SqlitePool,
    pub secrets: Arc<dyn Secrets>,
    /// 輸出根目錄（server：`<data dir>/teams-kb`）。
    pub root: PathBuf,
    pub rt: Arc<Runtime>,
    pub notifier: Arc<dyn Notifier>,
}

/// 把 refresh token 存在宿主祕密裡（server 的祕密檔是加密＋原子寫入）。
pub struct SecretsTokenStore(pub Arc<dyn Secrets>);

impl RefreshTokenStore for SecretsTokenStore {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(self.0.get(REFRESH_TOKEN_SECRET).filter(|s| !s.trim().is_empty()))
    }
    fn save(&self, refresh_token: &str) -> Result<(), String> {
        self.0.set(REFRESH_TOKEN_SECRET, refresh_token)
    }
}

/// 同一個輸出資料夾的執行權；放掉時解鎖。
pub struct RunGuard {
    rt: Arc<Runtime>,
    key: String,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.rt.running.lock().remove(&self.key);
    }
}

fn try_begin(rt: &Arc<Runtime>, src: &Source) -> Option<RunGuard> {
    let key = src.folder.trim().to_lowercase();
    let mut running = rt.running.lock();
    if running.contains_key(&key) {
        return None;
    }
    running.insert(key.clone(), src.id.clone());
    Some(RunGuard { rt: rt.clone(), key })
}

// ---------------------------------------------------------------- 存取

async fn get_json<T: serde::de::DeserializeOwned + Default>(pool: &SqlitePool, key: &str) -> T {
    match store::get_setting(pool, key).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => T::default(),
    }
}

async fn put_json<T: Serialize>(pool: &SqlitePool, key: &str, v: &T) -> Result<(), String> {
    store::set_setting(pool, key, &serde_json::to_string(v).map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())
}

pub async fn load_config(pool: &SqlitePool) -> SyncConfig {
    get_json(pool, KEY_CONFIG).await
}

pub async fn list_sources(pool: &SqlitePool) -> Vec<Source> {
    get_json(pool, KEY_SOURCES).await
}

async fn runs(pool: &SqlitePool) -> BTreeMap<String, SourceRun> {
    get_json(pool, KEY_STATUS).await
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AuthNote {
    error: Option<String>,
    error_codes: Vec<i64>,
    hint: Option<String>,
    at: Option<i64>,
}

pub fn signed_in(h: &Host) -> bool {
    SecretsTokenStore(h.secrets.clone()).load().ok().flatten().is_some()
}

/// 存登入設定。租用戶或 client id 變了，舊的 refresh token 屬於別的 App，一併刪掉並取消進行中的登入。
pub async fn save_config(h: &Host, cfg: SyncConfig) -> Result<SyncConfig, SyncError> {
    let cfg = SyncConfig { tenant: cfg.tenant.trim().to_string(), client_id: cfg.client_id.trim().to_string(), include_files: cfg.include_files };
    if cfg.tenant.chars().any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))) {
        return Err(SyncError::BadRequest("租用戶只能是 GUID 或網域名稱".into()));
    }
    if cfg.client_id.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '-')) {
        return Err(SyncError::BadRequest("client id 格式不正確（應為 GUID）".into()));
    }
    let _w = h.rt.write.lock().await;
    let old = load_config(&h.pool).await;
    put_json(&h.pool, KEY_CONFIG, &cfg).await.map_err(SyncError::Failed)?;
    if old.tenant != cfg.tenant || old.client_id != cfg.client_id {
        h.rt.cancel_pending();
        h.secrets.delete(REFRESH_TOKEN_SECRET).map_err(SyncError::Failed)?;
    }
    h.rt.provider.lock().take();
    h.notifier.changed();
    Ok(cfg)
}

/// 新增或更新來源。`id` 空＝新增。間隔 0（或沒給）＝預設 360 分鐘；低於 15 分鐘拒絕。
pub async fn upsert_source(h: &Host, mut s: Source) -> Result<Source, SyncError> {
    s.folder = validate_folder(&s.folder).map_err(SyncError::BadRequest)?;
    s.team_id = s.team_id.trim().to_string();
    s.channel_id = s.channel_id.trim().to_string();
    if s.team_id.is_empty() || s.channel_id.is_empty() {
        return Err(SyncError::BadRequest("要選團隊與頻道".into()));
    }
    if s.interval_minutes == 0 {
        s.interval_minutes = DEFAULT_INTERVAL_MINUTES;
    }
    if s.interval_minutes < MIN_INTERVAL_MINUTES {
        return Err(SyncError::BadRequest(format!("同步間隔最少 {MIN_INTERVAL_MINUTES} 分鐘")));
    }
    // 已存在的資料夾若是符號連結，現在就擋（執行時也會再檢查一次）。
    let existing = h.root.join(&s.folder);
    if std::fs::symlink_metadata(&existing).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(SyncError::BadRequest("輸出資料夾是符號連結，已拒絕".into()));
    }
    let _w = h.rt.write.lock().await;
    let mut all = list_sources(&h.pool).await;
    if s.id.trim().is_empty() {
        s.id = uuid::Uuid::new_v4().to_string();
        all.push(s.clone());
    } else {
        let Some(slot) = all.iter_mut().find(|x| x.id == s.id) else { return Err(SyncError::NotFound) };
        *slot = s.clone();
    }
    put_json(&h.pool, KEY_SOURCES, &all).await.map_err(SyncError::Failed)?;
    h.notifier.changed();
    Ok(s)
}

/// 刪除來源設定與執行紀錄。已輸出的 Markdown 與游標保留在磁碟上（不刪別人可能正在參考的資料）。
pub async fn delete_source(h: &Host, id: &str) -> Result<(), SyncError> {
    let _w = h.rt.write.lock().await;
    let mut all = list_sources(&h.pool).await;
    let before = all.len();
    all.retain(|s| s.id != id);
    if all.len() == before {
        return Err(SyncError::NotFound);
    }
    put_json(&h.pool, KEY_SOURCES, &all).await.map_err(SyncError::Failed)?;
    let mut r = runs(&h.pool).await;
    r.remove(id);
    put_json(&h.pool, KEY_STATUS, &r).await.map_err(SyncError::Failed)?;
    h.notifier.changed();
    Ok(())
}

async fn record_run(h: &Host, id: &str, run: &SourceRun) {
    let _w = h.rt.write.lock().await;
    let mut r = runs(&h.pool).await;
    r.insert(id.to_string(), run.clone());
    if let Err(e) = put_json(&h.pool, KEY_STATUS, &r).await {
        log::warn!("Teams 同步：無法記錄執行結果：{e}");
    }
}

// ---------------------------------------------------------------- 狀態

pub async fn login_status(h: &Host, now: i64) -> LoginStatus {
    {
        let phase = h.rt.phase.lock();
        match &*phase {
            Phase::Pending { info, expires_at, .. } if *expires_at > now => {
                return LoginStatus {
                    user_code: Some(info.user_code.clone()),
                    verification_uri: Some(info.verification_uri.clone()),
                    expires_at: Some(*expires_at),
                    message: Some(info.message.clone()),
                    ..LoginStatus::bare(LoginState::Pending)
                };
            }
            Phase::Finished { status, .. } => return status.clone(),
            _ => {}
        }
    }
    if signed_in(h) {
        return LoginStatus::bare(LoginState::SignedIn);
    }
    let note: AuthNote = get_json(&h.pool, KEY_AUTH_ERROR).await;
    LoginStatus { error: note.error, error_codes: note.error_codes, hint: note.hint, at: note.at, ..LoginStatus::bare(LoginState::NeedsLogin) }
}

pub async fn status(h: &Host, now: i64) -> SyncStatus {
    let login = login_status(h, now).await;
    let is_in = signed_in(h);
    let r = runs(&h.pool).await;
    let sources = list_sources(&h.pool)
        .await
        .into_iter()
        .map(|s| {
            let run = r.get(&s.id).cloned().unwrap_or_default();
            // 從沒跑過＝下一輪掃描就跑，顯示成現在。
            let next = (s.enabled && is_in).then(|| if run.last_run_at.is_none() { now } else { next_run_at(&s, &run) });
            let running = h.rt.running_source(&s.folder).as_deref() == Some(s.id.as_str());
            SourceView { path: display_path(&h.root, &s.folder), source: s, run, next_run_at: next, running }
        })
        .collect();
    SyncStatus { config: load_config(&h.pool).await, login, root: h.root.to_string_lossy().into_owned(), sources }
}

// ---------------------------------------------------------------- 登入

fn finished(state: LoginState, e: &AuthError, now: i64) -> LoginStatus {
    let (error, error_codes, hint) = describe(e);
    LoginStatus { error: Some(error), error_codes, hint, at: Some(now), ..LoginStatus::bare(state) }
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 開始裝置代碼登入：回傳使用者要輸入的代碼與網址，背景輪詢直到完成。再按一次會取消前一次。
pub async fn start_login(h: &Host) -> Result<DeviceStart, SyncError> {
    let cfg = load_config(&h.pool).await;
    if !cfg.is_set() {
        return Err(SyncError::BadRequest("請先填租用戶 ID 與 client id".into()));
    }
    h.rt.cancel_pending();
    let gen = h.rt.next_gen();
    let ep = h.rt.endpoints();
    let code: DeviceCode = match start_device_login(&ep, &cfg.tenant, &cfg.client_id, &cfg.scope()).await {
        Ok(c) => c,
        Err(e) => {
            let st = finished(LoginState::Error, &e, now_secs());
            let msg = match &st.hint {
                Some(hint) => format!("{}\n{hint}", st.error.clone().unwrap_or_default()),
                None => st.error.clone().unwrap_or_default(),
            };
            *h.rt.phase.lock() = Phase::Finished { gen, status: st };
            h.notifier.changed();
            return Err(SyncError::Failed(msg));
        }
    };
    let info = DeviceStart {
        user_code: code.user_code.clone(),
        verification_uri: code.verification_uri.clone(),
        expires_in: code.expires_in,
        interval: code.interval,
        message: code.message.clone(),
    };
    let expires_at = now_secs() + code.expires_in as i64;
    let h2 = h.clone();
    let sleeper = h.rt.sleeper.lock().clone();
    // 先持有 phase 的鎖再 spawn：背景工作完成時要改 phase，必須排在這裡寫入 Pending 之後。
    let mut phase = h.rt.phase.lock();
    let task = tokio::spawn(async move {
        let result = poll_device_login(&ep, &cfg.tenant, &cfg.client_id, &code, sleeper.as_ref()).await;
        let now = now_secs();
        let next = match result {
            Ok(tokens) => {
                let rt = tokens.refresh.unwrap_or_default();
                match SecretsTokenStore(h2.secrets.clone()).save(&rt) {
                    Ok(()) => {
                        log::info!("Teams 同步：Microsoft 裝置代碼登入完成");
                        let _ = put_json(&h2.pool, KEY_AUTH_ERROR, &AuthNote::default()).await;
                        h2.rt.provider.lock().take();
                        Phase::Idle
                    }
                    Err(e) => Phase::Finished { gen, status: finished(LoginState::Error, &AuthError::Store(format!("無法保存登入：{e}")), now) },
                }
            }
            Err(e) => {
                let state = match &e {
                    AuthError::Declined(_) => LoginState::Declined,
                    AuthError::Expired(_) => LoginState::Expired,
                    _ => LoginState::Error,
                };
                log::warn!("Teams 同步：裝置代碼登入沒有完成（{state:?}）");
                Phase::Finished { gen, status: finished(state, &e, now) }
            }
        };
        {
            let mut p = h2.rt.phase.lock();
            let current = match &*p {
                Phase::Pending { gen, .. } | Phase::Finished { gen, .. } => Some(*gen),
                Phase::Idle => None,
            };
            if current == Some(gen) {
                *p = next;
            }
        }
        h2.notifier.changed();
    });
    *phase = Phase::Pending { gen, info: info.clone(), expires_at, task };
    drop(phase);
    h.notifier.changed();
    Ok(info)
}

/// 登出：取消進行中的登入、刪掉 refresh token。來源與游標保留。
pub async fn logout(h: &Host) -> Result<(), SyncError> {
    h.rt.cancel_pending();
    h.rt.provider.lock().take();
    h.secrets.delete(REFRESH_TOKEN_SECRET).map_err(SyncError::Failed)?;
    put_json(&h.pool, KEY_AUTH_ERROR, &AuthNote::default()).await.map_err(SyncError::Failed)?;
    h.notifier.changed();
    Ok(())
}

/// Microsoft 判定登入失效：刪 token、記下原因。之後排程會跳過，直到重新登入。
async fn mark_needs_login(h: &Host, e: &AuthError, now: i64) {
    let (error, error_codes, hint) = describe(e);
    h.rt.provider.lock().take();
    if let Err(err) = h.secrets.delete(REFRESH_TOKEN_SECRET) {
        log::warn!("Teams 同步：無法刪除失效的登入：{err}");
    }
    let _ = put_json(&h.pool, KEY_AUTH_ERROR, &AuthNote { error: Some(error), error_codes, hint, at: Some(now) }).await;
    log::warn!("Teams 同步：Microsoft 登入已失效，暫停排程直到重新登入");
}

fn provider(h: &Host, cfg: &SyncConfig) -> Arc<dyn TokenProvider> {
    let mut slot = h.rt.provider.lock();
    if let Some(p) = slot.as_ref() {
        return p.clone();
    }
    let p: Arc<dyn TokenProvider> = Arc::new(RefreshingTokenProvider::new(h.rt.endpoints(), &cfg.tenant, &cfg.client_id, &cfg.scope(), SecretsTokenStore(h.secrets.clone())));
    *slot = Some(p.clone());
    p
}

fn graph(h: &Host, cfg: &SyncConfig) -> GraphClient {
    GraphClient::with_provider(&h.rt.graph_base.lock().clone(), provider(h, cfg))
}

enum Failure {
    NeedsLogin(AuthError),
    Transient(String, Option<String>),
    Error(String, Option<String>),
}

fn classify(e: GraphError) -> Failure {
    match e {
        GraphError::Auth(a @ (AuthError::NeedsLogin(_) | AuthError::NotSignedIn)) => Failure::NeedsLogin(a),
        GraphError::Unauthorized => Failure::NeedsLogin(AuthError::NeedsLogin(aiterm_teams::token::OAuthDetail {
            status: 401,
            error: String::new(),
            error_codes: Vec::new(),
            description: "Graph 換新 token 後仍回 401".into(),
        })),
        GraphError::Auth(a @ AuthError::Transient(_)) => {
            let (m, _, h) = describe(&a);
            Failure::Transient(m, h)
        }
        GraphError::Auth(a) => {
            let (m, _, h) = describe(&a);
            Failure::Error(m, h)
        }
        GraphError::Other(m) => Failure::Transient(format!("Graph 請求失敗：{m}"), None),
        other => Failure::Error(other.to_string(), None),
    }
}

/// 列出登入者加入的團隊與各自的頻道（給畫面選來源）。
pub async fn list_channels(h: &Host) -> Result<Vec<TeamChoice>, SyncError> {
    let cfg = load_config(&h.pool).await;
    if !cfg.is_set() || !signed_in(h) {
        return Err(SyncError::NeedsLogin("尚未登入 Microsoft".into()));
    }
    let g = graph(h, &cfg);
    let fail = |e: GraphError| e;
    let run = async {
        let mut out = Vec::new();
        for t in g.list_teams().await.map_err(fail)? {
            let channels = g.list_channels(&t.id).await.map_err(fail)?;
            out.push(TeamChoice {
                team_id: t.id,
                team_name: t.display_name,
                channels: channels.into_iter().map(|c| ChannelChoice { channel_id: c.id, channel_name: c.display_name }).collect(),
            });
        }
        Ok::<_, GraphError>(out)
    };
    match run.await {
        Ok(v) => Ok(v),
        Err(e) => match classify(e) {
            Failure::NeedsLogin(a) => {
                mark_needs_login(h, &a, now_secs()).await;
                h.notifier.changed();
                Err(SyncError::NeedsLogin(describe(&a).0))
            }
            Failure::Transient(m, hint) | Failure::Error(m, hint) => Err(SyncError::Failed(match hint {
                Some(x) => format!("{m}\n{x}"),
                None => m,
            })),
        },
    }
}

// ---------------------------------------------------------------- 同步

async fn find_source(h: &Host, id: &str) -> Result<Source, SyncError> {
    list_sources(&h.pool).await.into_iter().find(|s| s.id == id).ok_or(SyncError::NotFound)
}

/// 已取得執行權後跑一次。失敗不刪任何既有輸出、不推進游標。
async fn run_locked(h: &Host, src: &Source, now: i64) -> SourceRun {
    let prev = runs(&h.pool).await.get(&src.id).cloned().unwrap_or_default();
    let mut run = SourceRun { last_run_at: Some(now), last_success_at: prev.last_success_at, consecutive_failures: prev.consecutive_failures, ..Default::default() };
    let fail = |run: &mut SourceRun, kind: &str, msg: String, hint: Option<String>| {
        run.last_result = Some(kind.to_string());
        run.error = Some(msg);
        run.hint = hint;
        run.consecutive_failures += 1;
    };
    let cfg = load_config(&h.pool).await;
    let dir = match source_dir(&h.root, &src.folder) {
        Ok(d) => d,
        Err(e) => {
            fail(&mut run, "error", e, None);
            record_run(h, &src.id, &run).await;
            return run;
        }
    };
    if !cfg.is_set() || !signed_in(h) {
        fail(&mut run, "needs_login", "尚未登入 Microsoft".into(), None);
        run.consecutive_failures = prev.consecutive_failures;
        record_run(h, &src.id, &run).await;
        return run;
    }
    let g = graph(h, &cfg);
    let sel = ChannelSel { team_id: src.team_id.clone(), team_name: src.team_name.clone(), channel_id: src.channel_id.clone(), channel_name: src.channel_name.clone() };
    let mut state = SyncState::load(&dir);
    let opts = ExportOptions { include_attachments: src.include_attachments, full: false, since_months: None };
    let when = chrono::DateTime::from_timestamp(now, 0).unwrap_or_else(chrono::Utc::now);
    let result = export_channel(&g, &dir, &sel, state.channel_mut(&src.team_id, &src.channel_id), &opts, when, &|_| {}).await;
    match result {
        Ok(rep) => {
            if let Err(e) = state.save(&dir) {
                fail(&mut run, "error", format!("無法保存同步游標：{e}"), None);
            } else {
                run.last_result = Some("ok".into());
                run.last_success_at = Some(now);
                run.consecutive_failures = 0;
            }
            run.threads_written = rep.threads_written;
            run.threads_unchanged = rep.threads_unchanged;
            run.attachments_saved = rep.attachments_saved;
            run.attachments_failed = rep.attachments_failed;
            run.files_permission_missing = rep.files_permission_missing;
            log::info!("Teams 同步「{}／{}」完成：新增或更新 {} 串，沒變 {} 串", src.team_name, src.channel_name, rep.threads_written, rep.threads_unchanged);
        }
        Err(e) => match classify(e) {
            Failure::NeedsLogin(a) => {
                mark_needs_login(h, &a, now).await;
                let (m, _, hint) = describe(&a);
                fail(&mut run, "needs_login", m, hint);
            }
            Failure::Transient(m, hint) => {
                log::warn!("Teams 同步「{}／{}」暫時失敗，稍後重試：{m}", src.team_name, src.channel_name);
                fail(&mut run, "transient", m, hint);
            }
            Failure::Error(m, hint) => {
                log::warn!("Teams 同步「{}／{}」失敗：{m}", src.team_name, src.channel_name);
                fail(&mut run, "error", m, hint);
            }
        },
    }
    record_run(h, &src.id, &run).await;
    run
}

/// 立即跑一個來源（等它跑完）。同資料夾正在跑回 `Busy`。
pub async fn run_source(h: &Host, id: &str, now: i64) -> Result<SourceRun, SyncError> {
    let src = find_source(h, id).await?;
    let guard = try_begin(&h.rt, &src).ok_or(SyncError::Busy)?;
    h.notifier.changed();
    let run = run_locked(h, &src, now).await;
    drop(guard);
    h.notifier.changed();
    Ok(run)
}

/// 立即跑（背景）：先拿到執行權才回 Ok，之後在背景跑完。給「立即同步」按鈕用。
pub async fn spawn_run(h: &Host, id: &str) -> Result<(), SyncError> {
    let src = find_source(h, id).await?;
    let cfg = load_config(&h.pool).await;
    if !cfg.is_set() || !signed_in(h) {
        return Err(SyncError::NeedsLogin("尚未登入 Microsoft，請先登入".into()));
    }
    let guard = try_begin(&h.rt, &src).ok_or(SyncError::Busy)?;
    h.notifier.changed();
    let h2 = h.clone();
    tokio::spawn(async move {
        run_locked(&h2, &src, now_secs()).await;
        drop(guard);
        h2.notifier.changed();
    });
    Ok(())
}

/// 排程掃描一次：沒登入就整個跳過（不打 Microsoft）；到點且沒在跑的來源逐一執行。回傳這次跑了幾個。
pub async fn tick(h: &Host, now: i64) -> usize {
    if !load_config(&h.pool).await.is_set() || !signed_in(h) {
        return 0;
    }
    let mut n = 0;
    for src in list_sources(&h.pool).await {
        // 前一個來源可能讓登入失效：每個都重新確認。
        if !signed_in(h) {
            break;
        }
        let run = runs(&h.pool).await.get(&src.id).cloned().unwrap_or_default();
        if !is_due(&src, &run, now) {
            continue;
        }
        let Some(guard) = try_begin(&h.rt, &src) else { continue };
        h.notifier.changed();
        run_locked(h, &src, now).await;
        drop(guard);
        h.notifier.changed();
        n += 1;
    }
    n
}

/// 把來源的輸出資料夾加進某專案的參考資料夾（共用或僅內部）。專案是否存在由宿主先檢查。
pub async fn attach_to_project(h: &Host, source_id: &str, req: &AttachRequest) -> Result<AttachResult, SyncError> {
    let src = find_source(h, source_id).await?;
    let path = source_dir(&h.root, &src.folder).map_err(SyncError::BadRequest)?.to_string_lossy().into_owned();
    let mut cfg = crate::config::load(&h.pool, &req.project_id).await;
    let list = if req.internal { &mut cfg.reference_folders.internal } else { &mut cfg.reference_folders.shared };
    if list.iter().any(|p| p.trim() == path) {
        return Ok(AttachResult { path, added: false });
    }
    list.push(path.clone());
    crate::config::save(&h.pool, &req.project_id, &cfg).await.map_err(|e| SyncError::Failed(e.to_string()))?;
    h.notifier.changed();
    Ok(AttachResult { path, added: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(interval: u32) -> Source {
        Source { id: "s".into(), team_id: "t".into(), team_name: String::new(), channel_id: "c".into(), channel_name: String::new(), folder: "kb".into(), interval_minutes: interval, enabled: true, include_attachments: false }
    }

    #[test]
    fn folder_names_must_be_a_single_plain_component() {
        for bad in ["", "  ", "..", "../x", "a/b", "a\\b", "/abs", ".hidden", "x..y", "C:", "a\0b"] {
            assert!(validate_folder(bad).is_err(), "{bad:?} 應被拒絕");
        }
        assert_eq!(validate_folder(" 研發 FAQ ").unwrap(), "研發 FAQ");
    }

    #[test]
    fn a_never_run_source_is_due_now_then_waits_one_interval() {
        let s = src(15);
        assert!(is_due(&s, &SourceRun::default(), 0));
        let run = SourceRun { last_run_at: Some(1000), last_result: Some("ok".into()), ..Default::default() };
        assert!(!is_due(&s, &run, 1000 + 15 * 60 - 1));
        assert!(is_due(&s, &run, 1000 + 15 * 60));
        assert!(!is_due(&Source { enabled: false, ..s }, &SourceRun::default(), 0), "停用的不跑");
    }

    #[test]
    fn transient_failures_back_off_exponentially_up_to_the_interval() {
        let s = src(30);
        let t = |n| SourceRun { last_run_at: Some(0), last_result: Some("transient".into()), consecutive_failures: n, ..Default::default() };
        assert_eq!(next_run_at(&s, &t(1)), 300);
        assert_eq!(next_run_at(&s, &t(2)), 600);
        assert_eq!(next_run_at(&s, &t(3)), 1200);
        assert_eq!(next_run_at(&s, &t(4)), 1800, "不超過間隔");
        let e = SourceRun { last_result: Some("error".into()), ..t(1) };
        assert_eq!(next_run_at(&s, &e), 1800, "非暫時性錯誤照間隔");
    }

    #[test]
    fn org_policy_codes_get_clear_hints() {
        assert!(hint_for("invalid_client", &[7000218], "").unwrap().contains("允許公用用戶端流程"));
        assert!(hint_for("invalid_grant", &[530035], "").unwrap().contains("安全性預設值"));
        assert!(hint_for("interaction_required", &[53003], "").unwrap().contains("條件式存取"));
        assert!(hint_for("", &[], "AADSTS530035: blocked").unwrap().contains("安全性預設值"), "沒有錯誤碼時退回找 AADSTS");
        assert_eq!(hint_for("authorization_pending", &[], ""), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_output_folder_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("evil")).unwrap();
        assert!(source_dir(root.path(), "evil").is_err());
        let ok = source_dir(root.path(), "good").unwrap();
        assert!(ok.ends_with("good") && ok.is_dir());
    }
}
