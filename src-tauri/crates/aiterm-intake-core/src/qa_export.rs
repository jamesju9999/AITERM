//! 把「已回覆結案」的服務台題目（信箱、Telegram、網頁表單）定期匯出成問答 Markdown，當知識庫用。
//! 桌面版與 aiterm-intake-server 共用這份核心；來源是 `intake_items`。
//!
//! 匯出條件（三條都要成立，寧缺勿濫）：
//! - 狀態是 `done`（已回覆並寄出／結案），而且回覆內容不是空的；
//! - 分支合併狀態不是 `rejected`（被人工退回的修改不算答案）；
//! - 來源在使用者勾選的清單內，而且屬於某個專案（沒歸屬的舊資料不匯出）。
//!
//! 輸出：`<root>/<專案 id>/<來源>-<YYYY-MM>.md`，每題一段，只往後追加。每個專案一個資料夾，
//! 「加入參考資料夾」只加那個專案自己的資料夾，專案之間不會互相看到對方的問答。
//! 隱私：只寫來源、時間、「內部／外部」，**不寫寄件者地址、名稱或帳號**；內文照原樣寫入，無法保證不含個資。
//! 已匯出的題目 id 記在 `qa_export_done` 表，重跑不會重複追加。
use crate::host::Notifier;
use crate::store;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// 輸出根目錄底下的資料夾名（server：`<data dir>/qa-kb`）。
pub const ROOT_DIR_NAME: &str = "qa-kb";
pub const DEFAULT_INTERVAL_MINUTES: u32 = 60;
pub const MIN_INTERVAL_MINUTES: u32 = 15;
/// 可以匯出的來源。LINE、Teams 各有自己的機制，不在這裡。
pub const SOURCES: [&str; 3] = ["email", "telegram", "web"];

const KEY_CONFIG: &str = "qa_export.config";
const KEY_STATUS: &str = "qa_export.status";
const MAX_BODY_CHARS: usize = 4000;
const MAX_REPLY_CHARS: usize = 8000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_interval")]
    pub interval_minutes: u32,
    /// 要匯出的來源（`email`／`telegram`／`web`）。
    #[serde(default)]
    pub sources: Vec<String>,
}

fn default_interval() -> u32 {
    DEFAULT_INTERVAL_MINUTES
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self { enabled: false, interval_minutes: DEFAULT_INTERVAL_MINUTES, sources: Vec::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportRun {
    pub last_run_at: Option<i64>,
    /// `ok`／`error`。
    pub last_result: Option<String>,
    pub last_error: Option<String>,
    /// 上一次匯出了幾題。
    pub last_count: i64,
}

/// 各來源目前有多少題符合匯出條件、其中多少已匯出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceCount {
    pub source: String,
    pub eligible: i64,
    pub exported: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportStatus {
    pub config: ExportConfig,
    pub sources: Vec<SourceCount>,
    pub root: String,
    pub run: ExportRun,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachRequest {
    pub project_id: String,
    pub internal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachResult {
    pub path: String,
    pub added: bool,
}

#[derive(Debug)]
pub enum ExportError {
    BadRequest(String),
    Busy,
    Failed(String),
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExportError::BadRequest(m) | ExportError::Failed(m) => f.write_str(m),
            ExportError::Busy => f.write_str("正在匯出中"),
        }
    }
}

/// 每個宿主一份：同時只跑一次匯出。
#[derive(Default)]
pub struct Runtime {
    running: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub struct Host {
    pub pool: SqlitePool,
    pub root: PathBuf,
    pub rt: Arc<Runtime>,
    pub notifier: Arc<dyn Notifier>,
}

async fn get_json<T: serde::de::DeserializeOwned + Default>(pool: &SqlitePool, key: &str) -> T {
    store::get_setting(pool, key).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

async fn put_json<T: Serialize>(pool: &SqlitePool, key: &str, v: &T) -> Result<(), String> {
    store::set_setting(pool, key, &serde_json::to_string(v).map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())
}

async fn ensure_table(pool: &SqlitePool) -> Result<(), String> {
    sqlx::query("CREATE TABLE IF NOT EXISTS qa_export_done (item_id TEXT PRIMARY KEY NOT NULL, exported_at INTEGER NOT NULL)")
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub async fn load_config(pool: &SqlitePool) -> ExportConfig {
    get_json(pool, KEY_CONFIG).await
}

/// 存設定。間隔低於下限拒絕（0 視為預設）；來源必須在白名單內。
pub async fn save_config(h: &Host, mut cfg: ExportConfig) -> Result<ExportConfig, ExportError> {
    if cfg.interval_minutes == 0 {
        cfg.interval_minutes = DEFAULT_INTERVAL_MINUTES;
    }
    if cfg.interval_minutes < MIN_INTERVAL_MINUTES {
        return Err(ExportError::BadRequest(format!("間隔不可少於 {MIN_INTERVAL_MINUTES} 分鐘")));
    }
    let mut sources: Vec<String> = cfg.sources.iter().map(|s| s.trim().to_lowercase()).collect();
    if let Some(bad) = sources.iter().find(|s| !SOURCES.contains(&s.as_str())) {
        return Err(ExportError::BadRequest(format!("不支援的來源：{bad}")));
    }
    sources.sort();
    sources.dedup();
    cfg.sources = sources;
    put_json(&h.pool, KEY_CONFIG, &cfg).await.map_err(ExportError::Failed)?;
    h.notifier.changed();
    Ok(cfg)
}

/// 符合匯出條件的 SQL 片段（不含來源與已匯出的過濾）。
const ELIGIBLE: &str = "status = 'done' AND TRIM(COALESCE(reply_draft, '')) != '' AND COALESCE(merge_state, '') != 'rejected' AND project_id != ''";

pub async fn status(h: &Host) -> ExportStatus {
    let config = load_config(&h.pool).await;
    let _ = ensure_table(&h.pool).await;
    let mut sources = Vec::new();
    for s in SOURCES {
        let eligible: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM intake_items WHERE source = ? AND {ELIGIBLE}")).bind(s).fetch_one(&h.pool).await.unwrap_or(0);
        let exported: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM intake_items WHERE source = ? AND {ELIGIBLE} AND id IN (SELECT item_id FROM qa_export_done)")).bind(s).fetch_one(&h.pool).await.unwrap_or(0);
        sources.push(SourceCount { source: s.to_string(), eligible, exported });
    }
    ExportStatus { config, sources, root: h.root.to_string_lossy().into_owned(), run: get_json(&h.pool, KEY_STATUS).await }
}

fn local(ts: i64) -> chrono::DateTime<chrono::Local> {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(ts, 0).single().unwrap_or_else(|| chrono::Local.timestamp_opt(0, 0).unwrap())
}

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…（以下省略）", s.chars().take(max).collect::<String>())
    }
}

/// 一題的 Markdown。只寫來源、時間、內部／外部，不寫寄件者。
fn render(it: &store::IntakeItem) -> String {
    let who = if it.sender_level == "internal" { "內部" } else { "外部" };
    let subject = it.subject.replace('\n', " ");
    let subject = if subject.trim().is_empty() { "（無主旨）".to_string() } else { subject.trim().to_string() };
    format!(
        "## {} · {} · {}\n\n**提問**\n\n{}\n\n**回覆**\n\n{}\n\n---\n\n",
        local(it.created_at).format("%Y-%m-%d %H:%M"),
        who,
        subject,
        clip(&it.body, MAX_BODY_CHARS),
        clip(it.reply_draft.as_deref().unwrap_or(""), MAX_REPLY_CHARS),
    )
}

/// 專案資料夾名：只留英數與 `-_`，其餘換成 `_`（專案 id 通常是 UUID，這是防禦）。
fn project_dir(root: &std::path::Path, project_id: &str) -> PathBuf {
    let safe: String = project_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    root.join(if safe.is_empty() { "_".to_string() } else { safe })
}

/// 立即匯出。已有一次在跑就回 `Busy`。
pub async fn run(h: &Host, now: i64) -> Result<ExportRun, ExportError> {
    use std::io::Write;
    let _g = h.rt.running.try_lock().map_err(|_| ExportError::Busy)?;
    ensure_table(&h.pool).await.map_err(ExportError::Failed)?;
    let cfg = load_config(&h.pool).await;
    let mut run = ExportRun { last_run_at: Some(now), last_result: Some("ok".into()), ..Default::default() };
    'sources: for source in &cfg.sources {
        let items: Vec<store::IntakeItem> = sqlx::query_as(&format!(
            "SELECT * FROM intake_items WHERE source = ? AND {ELIGIBLE} AND id NOT IN (SELECT item_id FROM qa_export_done) ORDER BY created_at, rowid"
        ))
        .bind(source)
        .fetch_all(&h.pool)
        .await
        .map_err(|e| ExportError::Failed(e.to_string()))?;
        // (專案, 月份) → 這個檔案要追加的內容與題目 id。
        let mut files: BTreeMap<(String, String), (String, Vec<String>)> = BTreeMap::new();
        for it in &items {
            let month = local(it.created_at).format("%Y-%m").to_string();
            let e = files.entry((it.project_id.clone(), month)).or_default();
            e.0.push_str(&render(it));
            e.1.push(it.id.clone());
        }
        for ((project, month), (body, ids)) in files {
            let dir = project_dir(&h.root, &project);
            let file = dir.join(format!("{source}-{month}.md"));
            let written = (|| -> Result<(), String> {
                std::fs::create_dir_all(&dir).map_err(|e| format!("建立資料夾失敗：{e}"))?;
                let fresh = !file.exists();
                let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&file).map_err(|e| format!("寫入 {} 失敗：{e}", file.display()))?;
                if fresh {
                    writeln!(f, "# 服務台問答 · {source} · {month}\n").map_err(|e| e.to_string())?;
                }
                f.write_all(body.as_bytes()).map_err(|e| e.to_string())
            })();
            match written {
                // 檔案寫成功才記「已匯出」；失敗的下次重來。
                Ok(()) => {
                    for id in &ids {
                        sqlx::query("INSERT OR IGNORE INTO qa_export_done (item_id, exported_at) VALUES (?, ?)").bind(id).bind(now).execute(&h.pool).await.map_err(|e| ExportError::Failed(e.to_string()))?;
                    }
                    run.last_count += ids.len() as i64;
                }
                Err(e) => {
                    run.last_result = Some("error".into());
                    run.last_error = Some(e);
                    break 'sources;
                }
            }
        }
    }
    put_json(&h.pool, KEY_STATUS, &run).await.map_err(ExportError::Failed)?;
    h.notifier.changed();
    Ok(run)
}

pub fn is_due(cfg: &ExportConfig, run: &ExportRun, now: i64) -> bool {
    cfg.enabled && !cfg.sources.is_empty() && run.last_run_at.map_or(true, |t| now >= t + i64::from(cfg.interval_minutes) * 60)
}

/// 排程掃描：到點才跑。回傳這次有沒有跑。
pub async fn tick(h: &Host, now: i64) -> bool {
    let cfg = load_config(&h.pool).await;
    let last: ExportRun = get_json(&h.pool, KEY_STATUS).await;
    if !is_due(&cfg, &last, now) {
        return false;
    }
    run(h, now).await.is_ok()
}

/// 把**這個專案自己**的問答資料夾加進它的參考資料夾（共用或僅內部）。專案是否存在由宿主先檢查。
pub async fn attach_to_project(h: &Host, req: &AttachRequest) -> Result<AttachResult, ExportError> {
    let dir = project_dir(&h.root, &req.project_id);
    std::fs::create_dir_all(&dir).map_err(|e| ExportError::Failed(format!("建立資料夾失敗：{e}")))?;
    let path = dir.to_string_lossy().into_owned();
    let mut cfg = crate::config::load(&h.pool, &req.project_id).await;
    let list = if req.internal { &mut cfg.reference_folders.internal } else { &mut cfg.reference_folders.shared };
    if list.iter().any(|p| p.trim() == path) {
        return Ok(AttachResult { path, added: false });
    }
    list.push(path.clone());
    crate::config::save(&h.pool, &req.project_id, &cfg).await.map_err(|e| ExportError::Failed(e.to_string()))?;
    h.notifier.changed();
    Ok(AttachResult { path, added: true })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Level;

    struct Quiet;
    impl Notifier for Quiet {
        fn changed(&self) {}
    }

    const T0: i64 = 1_790_000_000;

    async fn host() -> (Host, tempfile::TempDir) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        (Host { pool, root: dir.path().join("qa-kb"), rt: Arc::new(Runtime::default()), notifier: Arc::new(Quiet) }, dir)
    }

    /// 建一題並直接設成想要的狀態與回覆。
    async fn item(h: &Host, project: &str, source: &str, mid: &str, status: &str, reply: Option<&str>, ts: i64) -> String {
        let it = store::insert_item(&h.pool, store::NewItem { project_id: project, id: None, source, sender: "secret.person@corp.com", level: Level::External, subject: "印表機", body: "印表機卡紙", message_id: mid, status: store::PENDING })
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE intake_items SET status = ?, reply_draft = ?, created_at = ? WHERE id = ?").bind(status).bind(reply).bind(ts).bind(&it.id).execute(&h.pool).await.unwrap();
        it.id
    }

    fn cfg(sources: &[&str]) -> ExportConfig {
        ExportConfig { enabled: true, interval_minutes: 60, sources: sources.iter().map(|s| s.to_string()).collect() }
    }

    fn all_md(root: &std::path::Path) -> Vec<(String, String)> {
        let mut v = Vec::new();
        for d in std::fs::read_dir(root).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                v.push((format!("{}/{}", d.file_name().to_string_lossy(), f.file_name().to_string_lossy()), std::fs::read_to_string(f.path()).unwrap()));
            }
        }
        v.sort();
        v
    }

    #[tokio::test]
    async fn only_answered_and_closed_items_are_exported() {
        let (h, _d) = host().await;
        item(&h, "p1", "email", "m1", store::DONE, Some("請先關機再取出紙張"), T0).await;
        item(&h, "p1", "email", "m2", store::DRAFT, Some("草稿還沒寄出"), T0).await;
        item(&h, "p1", "email", "m3", store::PENDING, None, T0).await;
        item(&h, "p1", "email", "m4", store::REJECTED, Some("被退回"), T0).await;
        item(&h, "p1", "email", "m5", store::DONE, Some("   "), T0).await;
        save_config(&h, cfg(&["email"])).await.unwrap();
        assert_eq!(run(&h, T0).await.unwrap().last_count, 1);
        let files = all_md(&h.root);
        assert_eq!(files.len(), 1);
        let body = &files[0].1;
        assert!(body.contains("請先關機再取出紙張"));
        for no in ["草稿還沒寄出", "被退回"] {
            assert!(!body.contains(no), "{no} 不該匯出：{body}");
        }
    }

    #[tokio::test]
    async fn a_rejected_merge_is_not_an_answer() {
        let (h, _d) = host().await;
        let id = item(&h, "p1", "email", "m1", store::DONE, Some("已修改"), T0).await;
        sqlx::query("UPDATE intake_items SET merge_state = 'rejected' WHERE id = ?").bind(&id).execute(&h.pool).await.unwrap();
        save_config(&h, cfg(&["email"])).await.unwrap();
        assert_eq!(run(&h, T0).await.unwrap().last_count, 0);
    }

    #[tokio::test]
    async fn only_ticked_sources_and_never_the_sender() {
        let (h, _d) = host().await;
        item(&h, "p1", "email", "m1", store::DONE, Some("信箱的回答"), T0).await;
        item(&h, "p1", "telegram", "m2", store::DONE, Some("Telegram 的回答"), T0).await;
        item(&h, "p1", "web", "m3", store::DONE, Some("網頁的回答"), T0).await;
        save_config(&h, cfg(&["email", "web"])).await.unwrap();
        run(&h, T0).await.unwrap();
        let files = all_md(&h.root);
        let all: String = files.iter().map(|(_, c)| c.as_str()).collect();
        assert!(all.contains("信箱的回答") && all.contains("網頁的回答"));
        assert!(!all.contains("Telegram 的回答"), "沒勾的來源不可匯出");
        assert!(!all.contains("secret.person"), "不可寫出寄件者：{all}");
        assert!(all.contains("外部"));
    }

    #[tokio::test]
    async fn projects_are_kept_apart_and_unassigned_items_are_skipped() {
        let (h, _d) = host().await;
        item(&h, "proj-a", "email", "m1", store::DONE, Some("A 專案的答案"), T0).await;
        item(&h, "proj-b", "email", "m2", store::DONE, Some("B 專案的答案"), T0).await;
        item(&h, "", "email", "m3", store::DONE, Some("沒歸屬的答案"), T0).await;
        save_config(&h, cfg(&["email"])).await.unwrap();
        run(&h, T0).await.unwrap();
        let files = all_md(&h.root);
        assert_eq!(files.len(), 2, "{files:?}");
        let a = files.iter().find(|(p, _)| p.starts_with("proj-a/")).unwrap();
        assert!(a.1.contains("A 專案") && !a.1.contains("B 專案"));
        assert!(!files.iter().any(|(_, c)| c.contains("沒歸屬")));
    }

    #[tokio::test]
    async fn a_second_run_appends_only_new_answers() {
        let (h, _d) = host().await;
        item(&h, "p1", "email", "m1", store::DONE, Some("第一個答案"), T0).await;
        save_config(&h, cfg(&["email"])).await.unwrap();
        run(&h, T0).await.unwrap();
        assert_eq!(run(&h, T0 + 1).await.unwrap().last_count, 0);
        item(&h, "p1", "email", "m2", store::DONE, Some("第二個答案"), T0 + 60).await;
        assert_eq!(run(&h, T0 + 100).await.unwrap().last_count, 1);
        let body = &all_md(&h.root)[0].1;
        assert_eq!(body.matches("第一個答案").count(), 1, "{body}");
        assert!(body.contains("第二個答案"));
        assert_eq!(body.matches("# 服務台問答").count(), 1);
    }

    #[tokio::test]
    async fn an_item_answered_later_is_picked_up_by_the_next_run() {
        let (h, _d) = host().await;
        let id = item(&h, "p1", "email", "m1", store::DRAFT, Some("待確認"), T0).await;
        save_config(&h, cfg(&["email"])).await.unwrap();
        assert_eq!(run(&h, T0).await.unwrap().last_count, 0);
        sqlx::query("UPDATE intake_items SET status = 'done' WHERE id = ?").bind(&id).execute(&h.pool).await.unwrap();
        assert_eq!(run(&h, T0 + 10).await.unwrap().last_count, 1);
    }

    #[tokio::test]
    async fn long_bodies_are_clipped() {
        let (h, _d) = host().await;
        let id = item(&h, "p1", "email", "m1", store::DONE, Some("答"), T0).await;
        sqlx::query("UPDATE intake_items SET body = ? WHERE id = ?").bind("長".repeat(10_000)).bind(&id).execute(&h.pool).await.unwrap();
        save_config(&h, cfg(&["email"])).await.unwrap();
        run(&h, T0).await.unwrap();
        let body = &all_md(&h.root)[0].1;
        assert!(body.contains("（以下省略）") && body.chars().count() < 6000);
    }

    #[tokio::test]
    async fn settings_reject_unknown_sources_and_short_intervals() {
        let (h, _d) = host().await;
        assert!(save_config(&h, cfg(&["line"])).await.is_err());
        assert!(save_config(&h, ExportConfig { interval_minutes: 5, ..cfg(&["email"]) }).await.is_err());
        assert_eq!(save_config(&h, ExportConfig { interval_minutes: 0, ..cfg(&["email"]) }).await.unwrap().interval_minutes, DEFAULT_INTERVAL_MINUTES);
    }

    #[tokio::test]
    async fn the_schedule_waits_one_interval_and_status_counts_are_right() {
        let (h, _d) = host().await;
        item(&h, "p1", "email", "m1", store::DONE, Some("答"), T0).await;
        item(&h, "p1", "email", "m2", store::DONE, Some("答2"), T0).await;
        save_config(&h, ExportConfig { enabled: true, interval_minutes: 15, sources: vec![] }).await.unwrap();
        assert!(!tick(&h, T0).await, "沒勾來源不跑");
        save_config(&h, ExportConfig { enabled: true, interval_minutes: 15, sources: vec!["email".into()] }).await.unwrap();
        assert!(tick(&h, T0).await);
        assert!(!tick(&h, T0 + 15 * 60 - 1).await);
        let st = status(&h).await;
        let email = st.sources.iter().find(|s| s.source == "email").unwrap();
        assert_eq!((email.eligible, email.exported), (2, 2));
    }

    #[tokio::test]
    async fn attach_adds_only_that_projects_own_folder_once() {
        let (h, _d) = host().await;
        let a = attach_to_project(&h, &AttachRequest { project_id: "proj-a".into(), internal: false }).await.unwrap();
        assert!(a.added && a.path.ends_with("proj-a"), "{}", a.path);
        assert!(!attach_to_project(&h, &AttachRequest { project_id: "proj-a".into(), internal: false }).await.unwrap().added);
        let cfg = crate::config::load(&h.pool, "proj-a").await;
        assert_eq!(cfg.reference_folders.shared, vec![a.path]);
    }
}
