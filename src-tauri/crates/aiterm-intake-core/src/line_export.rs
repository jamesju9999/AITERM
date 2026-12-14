//! 把使用者勾選的 LINE 群組訊息定期匯出成 Markdown，放進資料夾當知識庫（可再加進專案的參考資料夾）。
//! 桌面版與 aiterm-intake-server 共用這份核心；來源是 `line_messages`（只有白名單內、且保留天數 > 0 的群組才有）。
//!
//! 輸出：`<root>/<群組名>-<編號末6碼>/<YYYY-MM-DD>.md`，一天一檔、只往後追加。
//! 增量靠每個群組一個「已匯出到的訊息編號」游標；匯出後即使 `line_messages` 因保留天數被清掉，檔案仍在。
//! 只匯出被勾選的群組：沒勾的群組完全不碰。沒有任何祕密、不連外網。
use crate::host::Notifier;
use crate::{line_source, line_store, store};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 輸出根目錄底下的資料夾名（server：`<data dir>/line-kb`）。
pub const ROOT_DIR_NAME: &str = "line-kb";
pub const DEFAULT_INTERVAL_MINUTES: u32 = 60;
pub const MIN_INTERVAL_MINUTES: u32 = 15;

const KEY_CONFIG: &str = "line_export.config";
const KEY_CURSORS: &str = "line_export.cursors";
const KEY_STATUS: &str = "line_export.status";
/// 一次最多讀多少則，避免第一次匯出把整張表載進記憶體。
const BATCH: i64 = 2000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_interval")]
    pub interval_minutes: u32,
    /// 要匯出的群組（`line:<小寫編號>`）。
    #[serde(default)]
    pub chats: Vec<String>,
}

fn default_interval() -> u32 {
    DEFAULT_INTERVAL_MINUTES
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self { enabled: false, interval_minutes: DEFAULT_INTERVAL_MINUTES, chats: Vec::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportRun {
    pub last_run_at: Option<i64>,
    /// `ok`／`error`。
    pub last_result: Option<String>,
    pub last_error: Option<String>,
    /// 上一次匯出了幾則訊息。
    pub last_count: i64,
}

/// 可勾選的群組。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatChoice {
    pub chat: String,
    pub name: String,
    /// 資料庫裡目前存了幾則。
    pub messages: i64,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportStatus {
    pub config: ExportConfig,
    pub chats: Vec<ChatChoice>,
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

/// 每個宿主一份：同時只跑一次匯出（游標與檔案追加才不會互相踩）。
#[derive(Default)]
pub struct Runtime {
    pub(crate) running: tokio::sync::Mutex<()>,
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

pub async fn load_config(pool: &SqlitePool) -> ExportConfig {
    get_json(pool, KEY_CONFIG).await
}

/// 存設定。間隔低於下限拒絕（0 視為預設）；勾選的必須是群組。
pub async fn save_config(h: &Host, mut cfg: ExportConfig) -> Result<ExportConfig, ExportError> {
    if cfg.interval_minutes == 0 {
        cfg.interval_minutes = DEFAULT_INTERVAL_MINUTES;
    }
    if cfg.interval_minutes < MIN_INTERVAL_MINUTES {
        return Err(ExportError::BadRequest(format!("間隔不可少於 {MIN_INTERVAL_MINUTES} 分鐘")));
    }
    let mut chats: Vec<String> = cfg.chats.iter().map(|c| c.trim().to_lowercase()).collect();
    if let Some(bad) = chats.iter().find(|c| !line_source::is_chat_key(c)) {
        return Err(ExportError::BadRequest(format!("不是群組：{bad}")));
    }
    chats.sort();
    chats.dedup();
    cfg.chats = chats;
    put_json(&h.pool, KEY_CONFIG, &cfg).await.map_err(ExportError::Failed)?;
    h.notifier.changed();
    Ok(cfg)
}

/// 資料庫裡有訊息的群組（含名稱），已勾選的排前面。
pub async fn list_chats(pool: &SqlitePool, selected: &[String]) -> Vec<ChatChoice> {
    let rows: Vec<(String, i64)> = sqlx::query_as("SELECT chat, COUNT(*) FROM line_messages GROUP BY chat ORDER BY chat").fetch_all(pool).await.unwrap_or_default();
    let mut out = Vec::new();
    for (chat, messages) in rows {
        if !line_source::is_chat_key(&chat) {
            continue;
        }
        out.push(ChatChoice { name: chat_name(pool, &chat).await, selected: selected.contains(&chat), chat, messages });
    }
    out.sort_by(|a, b| b.selected.cmp(&a.selected).then_with(|| a.name.cmp(&b.name)));
    out
}

/// 群組名稱：LINE 取得的名稱，其次白名單上的備註，都沒有就用編號。
pub(crate) async fn chat_name(pool: &SqlitePool, chat: &str) -> String {
    let id = chat.strip_prefix("line:").unwrap_or(chat);
    if let Ok(Some(n)) = line_store::get_name(pool, id).await {
        if !n.trim().is_empty() {
            return n;
        }
    }
    let label: Option<String> = sqlx::query_scalar("SELECT label FROM intake_sender_labels WHERE address = ? AND label != '' LIMIT 1").bind(chat).fetch_optional(pool).await.ok().flatten();
    label.unwrap_or_else(|| id.to_string())
}

pub async fn status(h: &Host) -> ExportStatus {
    let config = load_config(&h.pool).await;
    let chats = list_chats(&h.pool, &config.chats).await;
    ExportStatus { config, chats, root: h.root.to_string_lossy().into_owned(), run: get_json(&h.pool, KEY_STATUS).await }
}

/// 檔名安全：換掉路徑與保留字元、去頭尾空白與點、限長。
pub fn safe_name(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let cleaned: String = cleaned.trim().trim_matches('.').trim().chars().take(40).collect();
    if cleaned.is_empty() { "group".into() } else { cleaned }
}

/// 群組的輸出資料夾名：名稱＋編號末 6 碼（同名群組不會混在一起）。
pub(crate) fn chat_dir(root: &Path, chat: &str, name: &str) -> PathBuf {
    let id = chat.strip_prefix("line:").unwrap_or(chat);
    let tail: String = id.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    root.join(format!("{}-{tail}", safe_name(name)))
}

fn local(ts: i64) -> chrono::DateTime<chrono::Local> {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(ts, 0).single().unwrap_or_else(|| chrono::Local.timestamp_opt(0, 0).unwrap())
}

/// 一則訊息的 Markdown：`- HH:MM 發話者：內容`；多行內容後面的行縮排，仍屬同一則。
/// `who` 是已經組好的「發話者：」或「（我方回覆）」。匯入 LINE 聊天記錄也用這個，兩邊的格式才一致、才能互相去重。
pub(crate) fn entry(hm: &str, who: &str, text: &str) -> String {
    let mut lines = text.trim_end().lines();
    let first = lines.next().unwrap_or("");
    let mut s = format!("- {hm} {who}{first}");
    for l in lines {
        s.push_str("\n  ");
        s.push_str(l);
    }
    s.push('\n');
    s
}

fn render(m: &line_store::LineMessage) -> String {
    let who = if m.outgoing != 0 { "（我方回覆）".to_string() } else { format!("{}：", if m.name.trim().is_empty() { "未具名" } else { m.name.trim() }) };
    entry(&local(m.ts).format("%H:%M").to_string(), &who, &m.text)
}

/// 匯出一個群組；回傳匯出幾則。游標只在檔案寫成功後前進。
async fn export_chat(h: &Host, chat: &str, cursors: &mut BTreeMap<String, i64>) -> Result<i64, String> {
    use std::io::Write;
    let name = chat_name(&h.pool, chat).await;
    let dir = chat_dir(&h.root, chat, &name);
    let mut total = 0;
    loop {
        let after = cursors.get(chat).copied().unwrap_or(0);
        let batch: Vec<line_store::LineMessage> = sqlx::query_as("SELECT * FROM line_messages WHERE chat = ? AND id > ? ORDER BY id LIMIT ?")
            .bind(chat).bind(after).bind(BATCH).fetch_all(&h.pool).await.map_err(|e| e.to_string())?;
        let Some(last) = batch.last().map(|m| m.id) else { break };
        std::fs::create_dir_all(&dir).map_err(|e| format!("建立資料夾失敗：{e}"))?;
        let mut by_day: BTreeMap<String, String> = BTreeMap::new();
        for m in &batch {
            by_day.entry(local(m.ts).format("%Y-%m-%d").to_string()).or_default().push_str(&render(m));
        }
        for (day, body) in by_day {
            let file = dir.join(format!("{day}.md"));
            let fresh = !file.exists();
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&file).map_err(|e| format!("寫入 {} 失敗：{e}", file.display()))?;
            if fresh {
                writeln!(f, "# {name} · {day}\n").map_err(|e| e.to_string())?;
            }
            f.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
        }
        cursors.insert(chat.to_string(), last);
        total += batch.len() as i64;
        if (batch.len() as i64) < BATCH {
            break;
        }
    }
    Ok(total)
}

/// 立即匯出所有勾選的群組。已有一次在跑就回 `Busy`。
pub async fn run(h: &Host, now: i64) -> Result<ExportRun, ExportError> {
    let _g = h.rt.running.try_lock().map_err(|_| ExportError::Busy)?;
    let cfg = load_config(&h.pool).await;
    let mut cursors: BTreeMap<String, i64> = get_json(&h.pool, KEY_CURSORS).await;
    let mut run = ExportRun { last_run_at: Some(now), last_result: Some("ok".into()), ..Default::default() };
    for chat in &cfg.chats {
        match export_chat(h, chat, &mut cursors).await {
            Ok(n) => run.last_count += n,
            Err(e) => {
                run.last_result = Some("error".into());
                run.last_error = Some(e);
                break;
            }
        }
    }
    // 已推進的游標一定要存（部分成功也算數），否則下次會重複追加。
    put_json(&h.pool, KEY_CURSORS, &cursors).await.map_err(ExportError::Failed)?;
    put_json(&h.pool, KEY_STATUS, &run).await.map_err(ExportError::Failed)?;
    h.notifier.changed();
    Ok(run)
}

pub fn is_due(cfg: &ExportConfig, run: &ExportRun, now: i64) -> bool {
    cfg.enabled && !cfg.chats.is_empty() && run.last_run_at.map_or(true, |t| now >= t + i64::from(cfg.interval_minutes) * 60)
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

/// 把輸出根目錄加進某專案的參考資料夾（共用或僅內部）。專案是否存在由宿主先檢查。
pub async fn attach_to_project(h: &Host, req: &AttachRequest) -> Result<AttachResult, ExportError> {
    std::fs::create_dir_all(&h.root).map_err(|e| ExportError::Failed(format!("建立資料夾失敗：{e}")))?;
    let path = h.root.to_string_lossy().into_owned();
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
    use crate::line_store::NewMessage;

    struct Quiet;
    impl Notifier for Quiet {
        fn changed(&self) {}
    }

    const G1: &str = "line:c1111111111111111111111111111111a";
    const G2: &str = "line:c2222222222222222222222222222222b";
    const T0: i64 = 1_790_000_000;

    async fn host() -> (Host, tempfile::TempDir) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        line_store::init(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        (Host { pool, root: dir.path().join("line-kb"), rt: Arc::new(Runtime::default()), notifier: Arc::new(Quiet) }, dir)
    }

    async fn say(h: &Host, chat: &str, id: &str, name: &str, text: &str, ts: i64, outgoing: bool) {
        line_store::insert_message(&h.pool, &NewMessage { chat, msg_id: id, user_id: "u1", name, text, ts, outgoing }).await.unwrap();
    }

    fn cfg(chats: &[&str]) -> ExportConfig {
        ExportConfig { enabled: true, interval_minutes: 60, chats: chats.iter().map(|s| s.to_string()).collect() }
    }

    fn all_md(root: &Path) -> Vec<(String, String)> {
        let mut v = Vec::new();
        if let Ok(dirs) = std::fs::read_dir(root) {
            for d in dirs.flatten() {
                for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                    v.push((format!("{}/{}", d.file_name().to_string_lossy(), f.file_name().to_string_lossy()), std::fs::read_to_string(f.path()).unwrap()));
                }
            }
        }
        v.sort();
        v
    }

    #[tokio::test]
    async fn only_selected_groups_are_exported_and_unselected_ones_leave_no_trace() {
        let (h, _d) = host().await;
        say(&h, G1, "m1", "王小明", "印表機壞了", T0, false).await;
        say(&h, G2, "m2", "李小華", "別的客戶的事", T0, false).await;
        save_config(&h, cfg(&[G1])).await.unwrap();
        let r = run(&h, T0).await.unwrap();
        assert_eq!(r.last_count, 1);
        let files = all_md(&h.root);
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(files[0].1.contains("印表機壞了") && files[0].1.contains("王小明"));
        assert!(!files.iter().any(|(_, c)| c.contains("別的客戶")), "沒勾的群組不能出現");
    }

    #[tokio::test]
    async fn a_second_run_appends_only_new_messages_and_never_duplicates() {
        let (h, _d) = host().await;
        say(&h, G1, "m1", "甲", "第一句", T0, false).await;
        save_config(&h, cfg(&[G1])).await.unwrap();
        run(&h, T0).await.unwrap();
        assert_eq!(run(&h, T0 + 1).await.unwrap().last_count, 0, "沒有新訊息就不寫");
        say(&h, G1, "m2", "乙", "第二句", T0 + 60, false).await;
        assert_eq!(run(&h, T0 + 100).await.unwrap().last_count, 1);
        let body = &all_md(&h.root)[0].1;
        assert_eq!(body.matches("第一句").count(), 1, "{body}");
        assert!(body.contains("第二句"));
        assert_eq!(body.matches("# ").count(), 1, "同一天只有一個標題");
    }

    #[tokio::test]
    async fn exported_files_survive_the_retention_purge() {
        let (h, _d) = host().await;
        say(&h, G1, "m1", "甲", "要留下來的", T0, false).await;
        save_config(&h, cfg(&[G1])).await.unwrap();
        run(&h, T0).await.unwrap();
        line_store::purge(&h.pool, T0 + 10_000).await.unwrap();
        assert_eq!(line_store::message_count(&h.pool, G1).await.unwrap(), 0);
        assert!(all_md(&h.root)[0].1.contains("要留下來的"));
    }

    #[tokio::test]
    async fn our_replies_are_marked_and_multiline_text_stays_in_one_entry() {
        let (h, _d) = host().await;
        say(&h, G1, "m1", "客戶", "第一行\n第二行", T0, false).await;
        say(&h, G1, "m2", "", "已處理", T0 + 5, true).await;
        save_config(&h, cfg(&[G1])).await.unwrap();
        run(&h, T0).await.unwrap();
        let body = &all_md(&h.root)[0].1;
        assert!(body.contains("客戶：第一行\n  第二行\n"), "{body}");
        assert!(body.contains("（我方回覆）已處理"), "{body}");
    }

    #[tokio::test]
    async fn messages_on_different_days_go_to_different_files() {
        let (h, _d) = host().await;
        say(&h, G1, "m1", "甲", "昨天", T0, false).await;
        say(&h, G1, "m2", "甲", "三天後", T0 + 3 * 86_400, false).await;
        save_config(&h, cfg(&[G1])).await.unwrap();
        run(&h, T0).await.unwrap();
        assert_eq!(all_md(&h.root).len(), 2);
    }

    #[tokio::test]
    async fn group_names_become_safe_folder_names_with_the_id_tail() {
        assert_eq!(safe_name("客服/群:A*"), "客服_群_A_");
        assert_eq!(safe_name("  .. "), "group");
        assert_eq!(safe_name(&"長".repeat(100)).chars().count(), 40);
        let (h, _d) = host().await;
        line_store::set_name(&h.pool, &G1["line:".len()..], "../../逃出去").await.unwrap();
        say(&h, G1, "m1", "甲", "x", T0, false).await;
        save_config(&h, cfg(&[G1])).await.unwrap();
        run(&h, T0).await.unwrap();
        let (rel, _) = &all_md(&h.root)[0];
        assert_eq!(rel.matches('/').count(), 1, "名稱裡的斜線不可變成子目錄：{rel}");
        assert!(rel.contains("111a-") || rel.contains("1111a"), "{rel}");
    }

    #[tokio::test]
    async fn settings_reject_non_groups_and_too_short_intervals() {
        let (h, _d) = host().await;
        assert!(save_config(&h, cfg(&["line:u1111111111111111111111111111111a"])).await.is_err(), "個人聊天不是群組");
        assert!(save_config(&h, ExportConfig { interval_minutes: 5, ..cfg(&[G1]) }).await.is_err());
        assert_eq!(save_config(&h, ExportConfig { interval_minutes: 0, ..cfg(&[G1]) }).await.unwrap().interval_minutes, DEFAULT_INTERVAL_MINUTES);
    }

    #[tokio::test]
    async fn the_schedule_waits_one_interval_and_does_nothing_when_nothing_is_selected() {
        let (h, _d) = host().await;
        say(&h, G1, "m1", "甲", "x", T0, false).await;
        save_config(&h, ExportConfig { enabled: true, interval_minutes: 15, chats: vec![] }).await.unwrap();
        assert!(!tick(&h, T0).await, "沒勾群組不跑");
        save_config(&h, ExportConfig { enabled: true, interval_minutes: 15, chats: vec![G1.into()] }).await.unwrap();
        assert!(tick(&h, T0).await);
        assert!(!tick(&h, T0 + 15 * 60 - 1).await);
        assert!(tick(&h, T0 + 15 * 60).await);
        let off = ExportConfig { enabled: false, ..cfg(&[G1]) };
        save_config(&h, off).await.unwrap();
        assert!(!tick(&h, T0 + 10_000).await, "停用不跑");
    }

    #[tokio::test]
    async fn the_chat_list_shows_names_counts_and_selection() {
        let (h, _d) = host().await;
        say(&h, G1, "m1", "甲", "x", T0, false).await;
        say(&h, G1, "m2", "甲", "y", T0 + 1, false).await;
        say(&h, G2, "m3", "乙", "z", T0, false).await;
        line_store::set_name(&h.pool, &G2["line:".len()..], "B 公司").await.unwrap();
        let v = list_chats(&h.pool, &[G2.to_string()]).await;
        assert_eq!(v[0], ChatChoice { chat: G2.into(), name: "B 公司".into(), messages: 1, selected: true });
        assert_eq!(v[1].messages, 2);
        assert!(!v[1].selected);
    }
}
