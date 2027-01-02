//! 測試中心：人工測試的案例、輪次、缺陷與報告。桌面版與測試網頁共用這一份邏輯。
//! 設計：docs/superpowers/specs/2027-01-01-test-center-phase1-design.md
pub mod ai;
pub mod ai_fix;
pub mod cases;
pub mod clickup;
pub mod coverage;
pub mod defects;
pub mod external;
pub mod next;
pub mod notify;
pub mod people;
pub mod import;
pub mod problem_file;
pub mod problems;
pub mod report;
pub mod rounds;
pub mod rules;
pub mod shots;
pub mod tracker;
#[cfg(test)]
pub(crate) mod tests;

use serde::{Deserialize, Serialize};
use sqlx::{Sqlite, SqlitePool, Transaction};

#[derive(Debug)]
pub enum Error {
    NotFound,
    Forbidden,
    /// 填的內容不對。
    Invalid(String),
    /// 狀態已經變了，要重新看過。
    Conflict(String),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        Error::Db(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(msg.into()))
}
pub(crate) fn conflict<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Conflict(msg.into()))
}

/// 誰做的。名稱直接寫進歷程，之後改名不影響舊紀錄。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Actor {
    pub id: String,
    pub name: String,
}

pub(crate) fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// 一開始就拿寫入鎖：先讀再寫的交易才不會因為別人剛好寫入而中途失敗。
pub(crate) async fn begin(pool: &SqlitePool) -> Result<Transaction<'static, Sqlite>> {
    Ok(pool.begin_with("BEGIN IMMEDIATE").await?)
}

/// 一般文字欄位：去頭尾空白、限制長度。
pub(crate) fn text(label: &str, v: &str, max: usize) -> Result<String> {
    let v = v.trim();
    if v.chars().count() > max {
        return invalid(format!("「{label}」最多 {max} 字"));
    }
    Ok(v.to_string())
}

pub(crate) fn required(label: &str, v: &str, max: usize) -> Result<String> {
    let v = text(label, v, max)?;
    if v.is_empty() {
        return invalid(format!("請填寫「{label}」"));
    }
    Ok(v)
}

/// 一項測試的內容；案例、清單項目共用。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Content {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub precondition: String,
    pub steps: String,
    pub expected: String,
}

impl Content {
    /// 同一個測試：前置條件不同就是另一個測試。
    pub(crate) fn same(&self, o: &Content) -> bool {
        (&self.precondition, &self.steps, &self.expected) == (&o.precondition, &o.steps, &o.expected)
    }

    pub fn clean(&self) -> Result<Self> {
        let steps = required("操作", &self.steps, 4000)?;
        let mut title = text("名稱", &self.title, 200)?;
        if title.is_empty() {
            title = steps.lines().next().unwrap_or("").chars().take(60).collect();
        }
        Ok(Self { title, precondition: text("前置條件", &self.precondition, 2000)?, steps, expected: required("應該看到什麼", &self.expected, 4000)? })
    }
}

/// 專案的測試設定；和工單設定分開存，舊版桌面程式存工單設定時不會蓋掉。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 測試期限（天）。
    pub days: i64,
    /// 測試網站的網址。
    pub url: String,
    /// 測試帳號說明，所有被指派的測試人員都看得到。
    pub account_note: String,
    /// 怎麼更新測試網站。
    pub update_note: String,
    /// 系統簡介：做什麼、誰在用。測試人員對系統不熟。
    pub intro: String,
    /// 每輪從 AI 已通過的項目抽幾項給人測。
    pub samples: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { days: 3, url: String::new(), account_note: String::new(), update_note: String::new(), intro: String::new(), samples: 2 }
    }
}

pub fn check_url(url: &str) -> Result<String> {
    let url = text("測試網址", url, 1000)?;
    if url.is_empty() {
        return Ok(url);
    }
    match reqwest::Url::parse(&url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => Ok(url),
        _ => invalid("測試網址要以 http:// 或 https:// 開頭"),
    }
}

pub fn check_days(days: i64) -> Result<i64> {
    if (1..=14).contains(&days) { Ok(days) } else { invalid("測試期限要在 1 到 14 天之間") }
}

pub async fn settings(pool: &SqlitePool, pid: &str) -> Settings {
    crate::store::get_setting(pool, &format!("testing:{pid}")).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub async fn save_settings(pool: &SqlitePool, pid: &str, s: &Settings) -> Result<Settings> {
    if !(0..=10).contains(&s.samples) {
        return invalid("抽測數量要在 0 到 10 之間");
    }
    let s = Settings { intro: text("系統簡介", &s.intro, 4000)?, samples: s.samples, days: check_days(s.days)?, url: check_url(&s.url)?, account_note: text("測試帳號說明", &s.account_note, 2000)?, update_note: text("更新步驟說明", &s.update_note, 4000)? };
    crate::store::set_setting(pool, &format!("testing:{pid}"), &serde_json::to_string(&s).unwrap_or_default()).await?;
    Ok(s)
}

pub async fn init_schema(pool: &SqlitePool) -> std::result::Result<(), sqlx::Error> {
    for sql in [
        "CREATE TABLE IF NOT EXISTS testers (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL, disabled_at INTEGER)",
        "CREATE TABLE IF NOT EXISTS tester_logins (token_hash TEXT PRIMARY KEY NOT NULL, tester_id TEXT NOT NULL, expires_at INTEGER NOT NULL, used_at INTEGER, used_ip TEXT)",
        "CREATE TABLE IF NOT EXISTS tester_sessions (token_hash TEXT PRIMARY KEY NOT NULL, tester_id TEXT NOT NULL, created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL, ip TEXT NOT NULL DEFAULT '')",
        "CREATE TABLE IF NOT EXISTS test_teams (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS test_team_members (team_id TEXT NOT NULL, tester_id TEXT NOT NULL, role TEXT NOT NULL, PRIMARY KEY (team_id, tester_id))",
        "CREATE TABLE IF NOT EXISTS test_team_projects (project_id TEXT PRIMARY KEY NOT NULL, team_id TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS test_cases (
            id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, no INTEGER NOT NULL, title TEXT NOT NULL, precondition TEXT NOT NULL DEFAULT '',
            steps TEXT NOT NULL, expected TEXT NOT NULL, every_round INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL, source TEXT NOT NULL,
            version INTEGER NOT NULL DEFAULT 1, created_by_id TEXT NOT NULL, created_by TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
            UNIQUE (project_id, no))",
        // kind：suggest＝修改建議（decision 空＝等負責人處理）；version＝被取代的舊版次。
        "CREATE TABLE IF NOT EXISTS test_case_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT, case_id TEXT NOT NULL, kind TEXT NOT NULL, version INTEGER NOT NULL, content TEXT NOT NULL,
            reason TEXT NOT NULL DEFAULT '', by_id TEXT NOT NULL, by_name TEXT NOT NULL, at INTEGER NOT NULL,
            decision TEXT, decided_by TEXT, decided_at INTEGER, note TEXT NOT NULL DEFAULT '')",
        "CREATE INDEX IF NOT EXISTS test_case_changes_case ON test_case_changes(case_id)",
        "CREATE TABLE IF NOT EXISTS test_rounds (
            id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, no INTEGER NOT NULL, source TEXT NOT NULL DEFAULT 'manual', order_id TEXT,
            subject_sha TEXT NOT NULL DEFAULT '', version TEXT NOT NULL DEFAULT '', url TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL, parent_id TEXT, days INTEGER NOT NULL, deadline INTEGER NOT NULL, rev INTEGER NOT NULL DEFAULT 1,
            created_by TEXT NOT NULL, created_at INTEGER NOT NULL, opened_by TEXT, opened_at INTEGER, ended_by TEXT, ended_at INTEGER,
            reason TEXT NOT NULL DEFAULT '', report TEXT, consumed INTEGER NOT NULL DEFAULT 0, UNIQUE (project_id, no))",
        // 一個專案同時只有一個沒結束的輪次。
        "CREATE UNIQUE INDEX IF NOT EXISTS test_rounds_active ON test_rounds(project_id) WHERE status IN ('preparing','testing')",
        "CREATE TABLE IF NOT EXISTS test_items (
            id TEXT PRIMARY KEY NOT NULL, round_id TEXT NOT NULL, case_id TEXT, case_version INTEGER, sort INTEGER NOT NULL, title TEXT NOT NULL, precondition TEXT NOT NULL DEFAULT '',
            steps TEXT NOT NULL, expected TEXT NOT NULL, every_round INTEGER NOT NULL DEFAULT 0, assignee_id TEXT, assignee TEXT,
            result TEXT NOT NULL DEFAULT 'pending', actual TEXT NOT NULL DEFAULT '', judged_by TEXT, judged_by_id TEXT, judged_at INTEGER,
            carried INTEGER NOT NULL DEFAULT 0, added_late INTEGER NOT NULL DEFAULT 0, added_by TEXT NOT NULL DEFAULT '', defect_id TEXT, rev INTEGER NOT NULL DEFAULT 1)",
        // 外部流程送來的 AI 測試結果。shots_round：截圖掛在哪一輪（同一版重測時沿用）。
        "CREATE TABLE IF NOT EXISTS test_ai_reports (
            round_id TEXT PRIMARY KEY NOT NULL, system_id TEXT NOT NULL, system TEXT NOT NULL, external_ref TEXT NOT NULL DEFAULT '', idempotency_key TEXT, body_hash TEXT NOT NULL DEFAULT '',
            shots_round TEXT NOT NULL, content TEXT NOT NULL, at INTEGER NOT NULL, UNIQUE (system_id, idempotency_key))",
        "CREATE INDEX IF NOT EXISTS test_items_round ON test_items(round_id)",
        // 從問題找測過它的項目；沒有這個索引，打開專案時每個問題都要把所有專案的項目掃一遍。
        "CREATE INDEX IF NOT EXISTS test_items_defect ON test_items(defect_id)",
        "CREATE TABLE IF NOT EXISTS test_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, target_id TEXT NOT NULL, at INTEGER NOT NULL, by_name TEXT NOT NULL, action TEXT NOT NULL, note TEXT NOT NULL DEFAULT '')",
        "CREATE INDEX IF NOT EXISTS test_log_target ON test_log(target_id)",
        // 要發的通知。recipient：`person:<id>`、群組代號，空白＝這個人還沒有通知帳號。state：new｜queued｜failed
        "CREATE TABLE IF NOT EXISTS test_notices (
            seq INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT NOT NULL UNIQUE, project_id TEXT NOT NULL, event TEXT NOT NULL, recipient TEXT NOT NULL, name TEXT NOT NULL,
            text TEXT NOT NULL, url TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'new', message_id TEXT, error TEXT, at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS test_round_done (round_id TEXT NOT NULL, tester_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (round_id, tester_id))",
        "CREATE TABLE IF NOT EXISTS test_defects (
            id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, no INTEGER NOT NULL, round_id TEXT NOT NULL, item_id TEXT, case_id TEXT,
            title TEXT NOT NULL, steps TEXT NOT NULL, expected TEXT NOT NULL, actual TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open', resolution TEXT,
            reported_by TEXT NOT NULL, reported_by_id TEXT NOT NULL DEFAULT '', handler TEXT, reason TEXT NOT NULL DEFAULT '', wait_for TEXT NOT NULL DEFAULT '', next_check TEXT NOT NULL DEFAULT '',
            target_version TEXT NOT NULL DEFAULT '', proposal TEXT, fix TEXT, order_id TEXT, previous_id TEXT,
            created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, held_at INTEGER, UNIQUE (project_id, no))",
        "CREATE TABLE IF NOT EXISTS test_files (
            id TEXT PRIMARY KEY NOT NULL, owner TEXT NOT NULL, owner_id TEXT NOT NULL, name TEXT NOT NULL, mime TEXT NOT NULL, size INTEGER NOT NULL,
            sha256 TEXT NOT NULL, by_name TEXT NOT NULL, at INTEGER NOT NULL)",
        "CREATE INDEX IF NOT EXISTS test_files_owner ON test_files(owner_id)",
    ] {
        sqlx::query(sql).execute(pool).await?;
    }
    for sql in tracker::SCHEMA {
        sqlx::query(sql).execute(pool).await?;
    }
    // 之後才加的欄位；已經有的會失敗，略過即可。
    for col in [
        "level TEXT NOT NULL DEFAULT 'must'", "code TEXT NOT NULL DEFAULT ''", "why TEXT NOT NULL DEFAULT ''", "ai TEXT", "sampled INTEGER NOT NULL DEFAULT 0", "by_ai INTEGER NOT NULL DEFAULT 0",
        "skip_by TEXT", "skip_reason TEXT NOT NULL DEFAULT ''", "skip_ok_by TEXT",
    ] {
        let _ = sqlx::query(&format!("ALTER TABLE test_items ADD COLUMN {col}")).execute(pool).await;
    }
    // person_own：這個人員是測試帳號自己建立的，本人才可以改綁定。
    for (table, col) in [("test_log", "by_id TEXT NOT NULL DEFAULT ''"), ("testers", "person_id TEXT"), ("testers", "person_own INTEGER NOT NULL DEFAULT 0"), ("test_defects", "card_id TEXT"), ("test_defects", "first_round TEXT"),
        ("test_defects", "severity TEXT NOT NULL DEFAULT ''"), ("test_defects", "kind TEXT NOT NULL DEFAULT ''"), ("test_defects", "advice TEXT"), ("test_defects", "ext TEXT"), ("test_defects", "ext_id TEXT"),
        ("test_tracker_links", "remote TEXT NOT NULL DEFAULT ''"), ("test_tracker_links", "look INTEGER NOT NULL DEFAULT 0"), ("test_tracker_links", "looked_at INTEGER NOT NULL DEFAULT 0"), ("test_tracker_links", "reminder TEXT")] {
        let _ = sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN {col}")).execute(pool).await;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct LogEntry {
    pub at: i64,
    pub by_name: String,
    pub action: String,
    pub note: String,
}

pub(crate) async fn log(c: &mut sqlx::SqliteConnection, kind: &str, id: &str, by: &Actor, action: &str, note: &str) -> Result<()> {
    sqlx::query("INSERT INTO test_log(kind, target_id, at, by_id, by_name, action, note) VALUES (?,?,?,?,?,?,?)").bind(kind).bind(id).bind(now()).bind(&by.id).bind(&by.name).bind(action).bind(note).execute(c).await?;
    Ok(())
}

pub async fn history(pool: &SqlitePool, id: &str) -> Result<Vec<LogEntry>> {
    Ok(sqlx::query_as("SELECT at, by_name, action, note FROM test_log WHERE target_id = ? ORDER BY id").bind(id).fetch_all(pool).await?)
}

/// 刪除專案的所有測試資料，回傳要一併刪掉的截圖 id。
pub async fn purge_project(pool: &SqlitePool, pid: &str) -> Result<Vec<String>> {
    let mut tx = begin(pool).await?;
    const ITEMS: &str = "SELECT i.id FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE r.project_id = ?1";
    const DEFECTS: &str = "SELECT id FROM test_defects WHERE project_id = ?1";
    let owned = format!("owner_id IN ({ITEMS}) OR owner_id IN ({DEFECTS}) OR owner_id IN (SELECT id FROM test_rounds WHERE project_id = ?1)");
    let files = sqlx::query_scalar(&format!("SELECT id FROM test_files WHERE {owned}")).bind(pid).fetch_all(&mut *tx).await?;
    tracker::purge(&mut tx, pid).await?;
    for sql in [
        format!("DELETE FROM test_files WHERE {owned}"),
        format!("DELETE FROM test_log WHERE target_id IN ({ITEMS}) OR target_id IN ({DEFECTS}) OR target_id IN (SELECT id FROM test_rounds WHERE project_id = ?1) OR target_id IN (SELECT id FROM test_cases WHERE project_id = ?1)"),
        "DELETE FROM test_items WHERE round_id IN (SELECT id FROM test_rounds WHERE project_id = ?1)".into(),
        "DELETE FROM test_round_done WHERE round_id IN (SELECT id FROM test_rounds WHERE project_id = ?1)".into(),
        "DELETE FROM test_ai_reports WHERE round_id IN (SELECT id FROM test_rounds WHERE project_id = ?1)".into(),
        "DELETE FROM test_case_changes WHERE case_id IN (SELECT id FROM test_cases WHERE project_id = ?1)".into(),
        "DELETE FROM test_rounds WHERE project_id = ?1".into(),
        "DELETE FROM test_defects WHERE project_id = ?1".into(),
        "DELETE FROM test_cases WHERE project_id = ?1".into(),
        "DELETE FROM test_team_projects WHERE project_id = ?1".into(),
        "DELETE FROM test_notices WHERE project_id = ?1".into(),
        "DELETE FROM intake_settings WHERE key IN ('testing:' || ?1, 'testing_notify:' || ?1)".into(),
    ] {
        sqlx::query(&sql).bind(pid).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(files)
}
