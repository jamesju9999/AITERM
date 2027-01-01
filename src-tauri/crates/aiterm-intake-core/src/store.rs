//! `intake.db`：問題佇列、白名單、設定、丟棄計數。自由函式 + `&SqlitePool`，與 `tasks/store.rs` 同風格。
//!
//! 狀態：`pending`（等你按派送）→ `queued`（可被接收端領取）→ `running` →
//! `done` 或 `draft`（外部回覆待寄出）→ `done`；`rejected` 為終態。
use crate::rules::{Level, Sender};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};

pub const PENDING: &str = "pending";
pub const QUEUED: &str = "queued";
pub const RUNNING: &str = "running";
pub const DONE: &str = "done";
pub const DRAFT: &str = "draft";
pub const REJECTED: &str = "rejected";
/// 已建成看板卡片，等看板處理；不佔用任何分頁。
pub const ON_BOARD: &str = "on_board";

/// 開磁碟上的 SQLite 檔（桌面版 intake.db、server 的 intake.db／server.db 共用）。
/// WAL：寫入不會被正在讀的連線卡住、讀取也不等寫入；busy_timeout 讓偶發的寫寫相撞排隊而非直接報錯。
pub fn file_options(path: &std::path::Path) -> sqlx::sqlite::SqliteConnectOptions {
    use sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
    sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        // WAL 下 NORMAL 不會損毀資料庫，只可能在斷電時遺失最後一筆尚未 checkpoint 的提交。
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(5))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, FromRow)]
pub struct IntakeItem {
    pub id: String,
    pub source: String,
    pub sender: String,
    pub sender_level: String,
    pub subject: String,
    pub body: String,
    pub message_id: String,
    pub status: String,
    pub tab_id: Option<String>,
    pub reply_draft: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// `question`／`code_change`；尚未分類為 `None`。
    pub kind: Option<String>,
    /// 派工前的 git HEAD，驗證時用來算「這次改了什麼」。
    pub snapshot_head: Option<String>,
    /// 驗證結果的文字報告（也會附在回信裡）。
    pub verification: Option<String>,
    pub verified: Option<bool>,
    /// 提問者的顯示名稱（信件的寄件人名稱、Telegram 的姓名）；沒有就是 `None`。
    pub sender_name: Option<String>,
    /// 歸屬的專案（看板專案 id）。空字串＝尚未歸屬（升級前的舊資料）。
    pub project_id: String,
    /// 原信的其他收件人／副本（一行一個地址）；回信時一併帶上。非信件來源或舊資料為 `None`。
    pub to_addrs: Option<String>,
    pub cc_addrs: Option<String>,
    /// 走看板時對應的卡片 id；沒走看板為 `None`。
    pub board_task_id: Option<String>,
    /// 走看板／桌布時卡片的種類：`board`｜`canvas_bug`｜`canvas_ask`；舊資料與沒走的為 `None`（視為 `board`）。
    pub route_kind: Option<String>,
    /// 連到 server 時，領取這題的成員名稱（server 上才會有）。
    pub claimed_by: Option<String>,
    pub claimed_at: Option<i64>,
    /// 領取的租約到期時間；過了還沒續約，server 就把題目放回 `queued`。
    pub claim_expires_at: Option<i64>,
    /// server 自動處理「可改檔案」的題目時，改動所在的分支（server 的隔離 worktree 上）；沒有就是 `None`。
    pub branch: Option<String>,
    /// 分支的合併狀態：`pending`（等人核准）｜`merging`｜`merged`｜`rejected`；沒有分支就是 `None`。
    pub merge_state: Option<String>,
    /// 對話串的鍵（見 `thread_ctx::key_for`）；沒有（例如 LINE 群組、舊資料）為 `None`。
    #[serde(default)]
    pub thread_key: Option<String>,
    /// Telegram 群組裡的發言者 id；其他情況 `None`。
    #[serde(default)]
    pub speaker_id: Option<String>,
    /// 對方引用／回覆的那則訊息的 `message_id`（Telegram 群組）；沒有為 `None`。
    #[serde(default)]
    pub ref_message_id: Option<String>,
    /// 人員要求 AI 重寫時的指示與原草稿（JSON：`{"instruction","draft"}`）；AI 交出新回覆後清掉。
    #[serde(default)]
    pub revise_note: Option<String>,
}

pub struct NewItem<'a> {
    pub project_id: &'a str,
    /// 先決定好 id（附圖要先依 id 存檔）；`None` 就自動產生。
    pub id: Option<&'a str>,
    pub source: &'a str,
    pub sender: &'a str,
    pub level: Level,
    pub subject: &'a str,
    pub body: &'a str,
    pub message_id: &'a str,
    /// 收進來時的起始狀態：自動派送的層級傳 `QUEUED`，手動的傳 `PENDING`。
    pub status: &'a str,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn level_str(l: Level) -> &'static str {
    match l {
        Level::Internal => "internal",
        Level::External => "external",
    }
}

pub async fn init_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS intake_items (
            id TEXT PRIMARY KEY NOT NULL,
            source TEXT NOT NULL,
            sender TEXT NOT NULL,
            sender_level TEXT NOT NULL,
            subject TEXT NOT NULL,
            body TEXT NOT NULL,
            message_id TEXT NOT NULL UNIQUE,
            status TEXT NOT NULL,
            tab_id TEXT,
            reply_draft TEXT,
            error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_intake_status ON intake_items(status, created_at)",
        "CREATE TABLE IF NOT EXISTS intake_attachments (
            id TEXT PRIMARY KEY NOT NULL,
            item_id TEXT NOT NULL,
            filename TEXT NOT NULL,
            path TEXT NOT NULL,
            mime TEXT NOT NULL,
            size INTEGER NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_intake_att_item ON intake_attachments(item_id)",
        "CREATE TABLE IF NOT EXISTS intake_senders (
            address TEXT PRIMARY KEY NOT NULL,
            level TEXT NOT NULL,
            skip_auth INTEGER NOT NULL DEFAULT 0
        )",
        "CREATE TABLE IF NOT EXISTS intake_settings (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS intake_dropped (reason TEXT PRIMARY KEY NOT NULL, count INTEGER NOT NULL DEFAULT 0)",
        // 依專案分流（第 5 期）：白名單與丟棄計數改成以專案為單位。舊表保留不動，只複製一次。
        "CREATE TABLE IF NOT EXISTS intake_project_senders (
            project_id TEXT NOT NULL,
            address TEXT NOT NULL,
            level TEXT NOT NULL,
            skip_auth INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (project_id, address)
        )",
        // 白名單項目的備註名稱（例如「範例科技客服群」）。LINE 取不到群組名稱時，靠它辨認是哪個群組。
        "CREATE TABLE IF NOT EXISTS intake_sender_labels (
            project_id TEXT NOT NULL,
            address TEXT NOT NULL,
            label TEXT NOT NULL,
            PRIMARY KEY (project_id, address)
        )",
        "CREATE TABLE IF NOT EXISTS intake_project_dropped (
            project_id TEXT NOT NULL,
            reason TEXT NOT NULL,
            count INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (project_id, reason)
        )",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    // 第 2 期新增的欄位。CREATE 是 IF NOT EXISTS，舊資料庫不會自動長出來，逐欄補。
    let have: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('intake_items')").fetch_all(pool).await?;
    for (col, ty) in [("kind", "TEXT"), ("snapshot_head", "TEXT"), ("verification", "TEXT"), ("verified", "INTEGER"), ("sender_name", "TEXT"), ("to_addrs", "TEXT"), ("cc_addrs", "TEXT"), ("board_task_id", "TEXT"), ("route_kind", "TEXT"), ("claimed_by", "TEXT"), ("claimed_at", "INTEGER"), ("claim_expires_at", "INTEGER"), ("branch", "TEXT"), ("merge_state", "TEXT"), ("thread_key", "TEXT"), ("speaker_id", "TEXT"), ("ref_message_id", "TEXT"), ("revise_note", "TEXT")] {
        if !have.iter().any(|c| c == col) {
            sqlx::query(&format!("ALTER TABLE intake_items ADD COLUMN {col} {ty}")).execute(pool).await?;
        }
    }
    if !have.iter().any(|c| c == "thread_key") {
        // 新長出的欄位：舊題目依同一套規則補上鍵，升級後馬上就有往來可帶。
        let rows: Vec<(String, String, String, String)> = sqlx::query_as("SELECT id, source, sender, subject FROM intake_items").fetch_all(pool).await?;
        for (id, source, sender, subject) in rows {
            if let Some(k) = crate::thread_ctx::key_for(&source, &sender, &subject) {
                sqlx::query("UPDATE intake_items SET thread_key = ? WHERE id = ?").bind(k).bind(id).execute(pool).await?;
            }
        }
    }
    if !have.iter().any(|c| c == "project_id") {
        sqlx::query("ALTER TABLE intake_items ADD COLUMN project_id TEXT NOT NULL DEFAULT ''").execute(pool).await?;
    }
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_intake_project_status ON intake_items(project_id, status, created_at)").execute(pool).await?;
    // 「全部」清單依時間取最新幾筆：沒有這個索引就得把整個專案的題目排序一遍。
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_intake_project_created ON intake_items(project_id, created_at)").execute(pool).await?;
    // 核准流程每幾秒找一次「等合併」的題目：部分索引只收這些列，題目再多也不必掃整張表。
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_intake_merge_pending ON intake_items(merge_state) WHERE merge_state = 'pending'").execute(pool).await?;
    // 舊的單一白名單／丟棄計數搬進「未歸屬」（project_id = ''），只做一次，之後使用者刪掉的不會再長回來。
    if get_setting(pool, "project_split_migrated").await?.is_none() {
        sqlx::query("INSERT OR IGNORE INTO intake_project_senders (project_id, address, level, skip_auth) SELECT '', address, level, skip_auth FROM intake_senders").execute(pool).await?;
        sqlx::query("INSERT OR IGNORE INTO intake_project_dropped (project_id, reason, count) SELECT '', reason, count FROM intake_dropped").execute(pool).await?;
        set_setting(pool, "project_split_migrated", "1").await?;
    }
    crate::line_store::init(pool).await?;
    crate::teams_store::init(pool).await?;
    crate::teams_directory::init(pool).await?;
    crate::held::init(pool).await?;
    crate::reply_files::init(pool).await?;
    crate::line_public::init(pool).await?;
    crate::notices::init(pool).await?;
    crate::approvals::init(pool).await?;
    crate::order_notices::init(pool).await?;
    crate::integration::init_schema(pool).await?;
    crate::testing::init_schema(pool).await?;
    Ok(())
}

/// 顯示名稱來自外部，清掉控制字元、截短；空白或跟地址一樣就當作沒有。
pub fn clean_name(name: &str, address: &str) -> Option<String> {
    let n: String = name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(80).collect();
    let n = n.trim().to_string();
    if n.is_empty() || n.eq_ignore_ascii_case(address) { None } else { Some(n) }
}

pub async fn set_sender_name(pool: &SqlitePool, id: &str, name: &str, address: &str) -> Result<(), sqlx::Error> {
    if let Some(n) = clean_name(name, address) {
        sqlx::query("UPDATE intake_items SET sender_name = ? WHERE id = ?").bind(n).bind(id).execute(pool).await?;
    }
    Ok(())
}

/// 記下原信的收件人與副本，之後回信「回覆全部」用。地址來自外部，濾掉含換行的，避免一行一個的格式被攪亂。
pub async fn set_recipients(pool: &SqlitePool, id: &str, to: &[String], cc: &[String]) -> Result<(), sqlx::Error> {
    let join = |v: &[String]| v.iter().filter(|a| !a.contains(['\n', '\r'])).cloned().collect::<Vec<_>>().join("\n");
    sqlx::query("UPDATE intake_items SET to_addrs = ?, cc_addrs = ? WHERE id = ?").bind(join(to)).bind(join(cc)).bind(id).execute(pool).await?;
    Ok(())
}

/// 網頁提問者自己送出的題目（新的在前），給網頁上的「處理進度」用。
pub async fn list_web_items(pool: &SqlitePool, project_id: &str, sender: &str, limit: i64) -> Result<Vec<(String, String, String, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT id, subject, status, created_at FROM intake_items WHERE project_id = ? AND source = 'web' AND sender = ? ORDER BY created_at DESC, rowid DESC LIMIT ?")
        .bind(project_id).bind(sender).bind(limit).fetch_all(pool).await
}

pub async fn set_kind(pool: &SqlitePool, id: &str, kind: &str, snapshot_head: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE intake_items SET kind = ?, snapshot_head = ?, updated_at = ? WHERE id = ?")
        .bind(kind).bind(snapshot_head).bind(now()).bind(id).execute(pool).await?;
    Ok(())
}

// ---- 看板 ----

/// 還沒分類、也還沒被領走的題目（路由階段用）。舊的先。
pub async fn list_unrouted(pool: &SqlitePool, project_id: &str) -> Result<Vec<IntakeItem>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_items WHERE project_id = ? AND status IN (?, ?) AND kind IS NULL ORDER BY created_at, rowid")
        .bind(project_id).bind(PENDING).bind(QUEUED).fetch_all(pool).await
}

/// server 路線用：還沒建卡、也還沒被領走的題目（待派送或已排隊），舊的先。不看有沒有分類過。
pub async fn list_routable(pool: &SqlitePool, project_id: &str) -> Result<Vec<IntakeItem>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_items WHERE project_id = ? AND board_task_id IS NULL AND status IN (?, ?) ORDER BY created_at, rowid")
        .bind(project_id).bind(PENDING).bind(QUEUED).fetch_all(pool).await
}

/// 桌布用：除了未分類的，還包括「已分類為提問、已放行、還沒建卡」的（手動模式的提問要等放行才建問答卡）。
pub async fn list_unrouted_canvas(pool: &SqlitePool, project_id: &str) -> Result<Vec<IntakeItem>, sqlx::Error> {
    sqlx::query_as(
        "SELECT * FROM intake_items WHERE project_id = ? AND board_task_id IS NULL
           AND ((status IN (?, ?) AND kind IS NULL) OR (status = ? AND kind = 'question'))
         ORDER BY created_at, rowid",
    )
    .bind(project_id).bind(PENDING).bind(QUEUED).bind(QUEUED).fetch_all(pool).await
}

/// 建卡成功後認領：`pending/queued → on_board` 並記卡片 id。已被別處領走（狀態變了或已有卡）就回 `false`。
pub async fn mark_on_board(pool: &SqlitePool, id: &str, task_id: &str, route_kind: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, board_task_id = ?, route_kind = ?, tab_id = NULL, error = NULL, updated_at = ? WHERE id = ? AND status IN (?, ?) AND board_task_id IS NULL")
        .bind(ON_BOARD).bind(task_id).bind(route_kind).bind(now()).bind(id).bind(PENDING).bind(QUEUED)
        .execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn list_on_board(pool: &SqlitePool) -> Result<Vec<IntakeItem>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_items WHERE status = ? ORDER BY created_at, rowid").bind(ON_BOARD).fetch_all(pool).await
}

/// 卡片不見了：退回 `pending` 並記原因，不自動重派。
pub async fn return_from_board(pool: &SqlitePool, id: &str, error: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, board_task_id = NULL, route_kind = NULL, error = ?, updated_at = ? WHERE id = ? AND status = ?")
        .bind(PENDING).bind(error).bind(now()).bind(id).bind(ON_BOARD)
        .execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

/// 卡片做完：`on_board → draft` 並存回覆。
pub async fn finish_from_board(pool: &SqlitePool, id: &str, reply: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, reply_draft = ?, revise_note = NULL, error = NULL, updated_at = ? WHERE id = ? AND status = ?")
        .bind(DRAFT).bind(reply).bind(now()).bind(id).bind(ON_BOARD)
        .execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn set_verification(pool: &SqlitePool, id: &str, report: &str, passed: bool) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE intake_items SET verification = ?, verified = ?, updated_at = ? WHERE id = ?")
        .bind(report).bind(passed).bind(now()).bind(id).execute(pool).await?;
    Ok(())
}

/// 補上群組發言者與引用（Telegram 群組）。空字串視為沒有。
pub async fn set_thread_hints(pool: &SqlitePool, id: &str, speaker_id: &str, ref_message_id: &str) -> Result<(), sqlx::Error> {
    let nz = |s: &str| if s.is_empty() { None } else { Some(s.to_string()) };
    sqlx::query("UPDATE intake_items SET speaker_id = ?, ref_message_id = ? WHERE id = ?").bind(nz(speaker_id)).bind(nz(ref_message_id)).bind(id).execute(pool).await?;
    Ok(())
}

/// 這個專案裡用 `message_id` 找題目（引用鏈用）。
pub async fn get_by_message_id(pool: &SqlitePool, project_id: &str, message_id: &str) -> Result<Option<IntakeItem>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_items WHERE project_id = ? AND message_id = ?").bind(project_id).bind(message_id).fetch_optional(pool).await
}

/// 同一串先前已處理（草稿或已寄出）的題目，新的在前。`speaker` 給了就只取同一發言者；`since` 之前的不取。
#[allow(clippy::too_many_arguments)]
pub async fn list_thread_history(pool: &SqlitePool, project_id: &str, thread_key: &str, exclude_id: &str, until: i64, since: i64, speaker: Option<&str>, limit: i64) -> Result<Vec<IntakeItem>, sqlx::Error> {
    sqlx::query_as(
        "SELECT * FROM intake_items WHERE project_id = ? AND thread_key = ? AND id != ? AND status IN (?,?) AND created_at <= ? AND created_at >= ? AND (? IS NULL OR speaker_id = ?) ORDER BY created_at DESC, rowid DESC LIMIT ?",
    )
    .bind(project_id).bind(thread_key).bind(exclude_id).bind(DRAFT).bind(DONE).bind(until).bind(since).bind(speaker).bind(speaker).bind(limit)
    .fetch_all(pool).await
}

/// 同一個 Teams 討論串裡，比 `item` 早、已交給 AI 的題目（不含待核准與已退回的），新的在前。`prefix` 是討論串的 `message_id` 開頭。
pub async fn list_teams_thread(pool: &SqlitePool, item: &IntakeItem, prefix: &str, since: i64, internal_only: bool, limit: i64) -> Result<Vec<IntakeItem>, sqlx::Error> {
    sqlx::query_as(
        // project_id、status 前的 `+` 讓 SQLite 改用 message_id 的範圍找（只讀這一串），不去掃整個專案的已完成題目。
        "SELECT * FROM intake_items WHERE +project_id = ? AND source = 'teams' AND message_id >= ? AND message_id < ? AND +status IN (?,?,?,?,?)
           AND rowid < (SELECT rowid FROM intake_items WHERE id = ?) AND created_at >= ? AND (NOT ? OR sender_level = 'internal')
         ORDER BY rowid DESC LIMIT ?",
    )
    .bind(&item.project_id).bind(prefix).bind(prefix_end(prefix)).bind(DONE).bind(DRAFT).bind(QUEUED).bind(RUNNING).bind(ON_BOARD)
    .bind(&item.id).bind(since).bind(internal_only).bind(limit)
    .fetch_all(pool).await
}

/// 這個討論串裡所有題目的 `message_id`（不分專案與狀態）。
pub async fn teams_thread_ids(pool: &SqlitePool, prefix: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT message_id FROM intake_items WHERE source = 'teams' AND message_id >= ? AND message_id < ?").bind(prefix).bind(prefix_end(prefix)).fetch_all(pool).await
}

/// 以 `prefix` 開頭的字串都落在 [`prefix`, `prefix_end(prefix)`) 之間：用範圍比對才能走 message_id 的索引
/// （`substr(...) = ?` 每次都得掃整張題目表）。
fn prefix_end(prefix: &str) -> String {
    format!("{prefix}\u{10FFFF}")
}

/// 以 `message_id` 去重：已存在回 `None`。
pub async fn insert_item(pool: &SqlitePool, n: NewItem<'_>) -> Result<Option<IntakeItem>, sqlx::Error> {
    let id = n.id.map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let t = now();
    let r = sqlx::query(
        "INSERT OR IGNORE INTO intake_items
         (id, source, sender, sender_level, subject, body, message_id, status, created_at, updated_at, project_id, thread_key)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id).bind(n.source).bind(n.sender).bind(level_str(n.level)).bind(n.subject)
    .bind(n.body).bind(n.message_id).bind(n.status).bind(t).bind(t).bind(n.project_id)
    .bind(crate::thread_ctx::key_for(n.source, n.sender, n.subject))
    .execute(pool).await?;
    if r.rows_affected() == 0 {
        return Ok(None);
    }
    get_item(pool, &id).await
}

pub async fn get_item(pool: &SqlitePool, id: &str) -> Result<Option<IntakeItem>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_items WHERE id = ?").bind(id).fetch_optional(pool).await
}

/// 這張卡是從哪一題建出來的；不是服務台的卡（或已收回）就是 `None`。
pub async fn item_of_card(pool: &SqlitePool, card_id: &str) -> Option<IntakeItem> {
    sqlx::query_as("SELECT * FROM intake_items WHERE board_task_id = ? LIMIT 1").bind(card_id).fetch_optional(pool).await.ok().flatten()
}

/// 某專案的題目（新的在前）。`project_id` 為空字串＝未歸屬。
/// 這個專案裡，這個寄件者（LINE 群組）是否還有沒結束的題目（待派送／排隊／處理中／在看板上／待寄出）。
pub async fn has_open_for_sender(pool: &SqlitePool, project_id: &str, sender: &str) -> Result<bool, sqlx::Error> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM intake_items WHERE project_id = ? AND sender = ? AND status IN (?,?,?,?,?)")
        .bind(project_id)
        .bind(sender)
        .bind(PENDING)
        .bind(QUEUED)
        .bind(RUNNING)
        .bind(ON_BOARD)
        .bind(DRAFT)
        .fetch_one(pool)
        .await?;
    Ok(n > 0)
}

/// 清單畫面用：只取最新的 `limit` 筆（排序與 `list_items` 相同），歷史再多也不必一次全讀。
pub async fn list_recent_items(pool: &SqlitePool, project_id: &str, status: Option<&str>, limit: i64) -> Result<Vec<IntakeItem>, sqlx::Error> {
    match status {
        Some(s) => sqlx::query_as("SELECT * FROM intake_items WHERE project_id = ? AND status = ? ORDER BY created_at DESC, rowid DESC LIMIT ?").bind(project_id).bind(s).bind(limit).fetch_all(pool).await,
        None => sqlx::query_as("SELECT * FROM intake_items WHERE project_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?").bind(project_id).bind(limit).fetch_all(pool).await,
    }
}

/// 清單一列需要的長度：內文、草稿、驗證結果只留開頭，點開時再讀完整的一題（`get_item`）。
pub const SUMMARY_CHARS: usize = 300;

/// 把題目縮成清單用的摘要（長欄位截短並加上「…」）。
pub fn summarize(mut item: IntakeItem) -> IntakeItem {
    fn cut(s: &mut String) {
        if let Some((i, _)) = s.char_indices().nth(SUMMARY_CHARS) {
            s.truncate(i);
            s.push('…');
        }
    }
    cut(&mut item.body);
    for f in [&mut item.reply_draft, &mut item.verification, &mut item.error] {
        if let Some(s) = f.as_mut() {
            cut(s);
        }
    }
    item
}

/// 這個專案（或其中某個狀態）一共有幾題。
pub async fn count_items(pool: &SqlitePool, project_id: &str, status: Option<&str>) -> Result<i64, sqlx::Error> {
    match status {
        Some(s) => sqlx::query_scalar("SELECT COUNT(*) FROM intake_items WHERE project_id = ? AND status = ?").bind(project_id).bind(s).fetch_one(pool).await,
        None => sqlx::query_scalar("SELECT COUNT(*) FROM intake_items WHERE project_id = ?").bind(project_id).fetch_one(pool).await,
    }
}

pub async fn list_items(pool: &SqlitePool, project_id: &str, status: Option<&str>) -> Result<Vec<IntakeItem>, sqlx::Error> {
    match status {
        Some(s) => sqlx::query_as("SELECT * FROM intake_items WHERE project_id = ? AND status = ? ORDER BY created_at DESC, rowid DESC").bind(project_id).bind(s).fetch_all(pool).await,
        None => sqlx::query_as("SELECT * FROM intake_items WHERE project_id = ? ORDER BY created_at DESC, rowid DESC").bind(project_id).fetch_all(pool).await,
    }
}

async fn transition(pool: &SqlitePool, id: &str, from: &[&str], to: &str) -> Result<bool, sqlx::Error> {
    let ph = from.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!("UPDATE intake_items SET status = ?, error = NULL, updated_at = ? WHERE id = ? AND status IN ({ph})");
    let mut q = sqlx::query(&sql).bind(to).bind(now()).bind(id);
    for f in from {
        q = q.bind(*f);
    }
    Ok(q.execute(pool).await?.rows_affected() > 0)
}

/// 使用者按「派送」：`pending → queued`。
pub async fn approve(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    transition(pool, id, &[PENDING], QUEUED).await
}

pub async fn reject(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    transition(pool, id, &[PENDING, QUEUED, ON_BOARD], REJECTED).await
}

/// 從 `from` 退回並在錯誤欄留下說明（例如誰、為什麼退回），畫面看得到。
async fn reject_noted(pool: &SqlitePool, id: &str, from: &[&str], note: &str) -> Result<bool, sqlx::Error> {
    if !transition(pool, id, from, REJECTED).await? {
        return Ok(false);
    }
    set_error(pool, id, note).await?;
    Ok(true)
}

/// 待核准的題目退回並留下說明。
pub async fn reject_with_note(pool: &SqlitePool, id: &str, note: &str) -> Result<bool, sqlx::Error> {
    reject_noted(pool, id, &[PENDING], note).await
}

/// 草稿不寄出、題目結束：`draft → rejected`，留下說明。
pub async fn reject_reply(pool: &SqlitePool, id: &str, note: &str) -> Result<bool, sqlx::Error> {
    reject_noted(pool, id, &[DRAFT], note).await
}

/// 刪除一題（含附圖紀錄）。處理中（`running`）的不能刪：Agent 正在做，刪了回覆會無處可存。
pub async fn delete_item(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("DELETE FROM intake_items WHERE id = ? AND status != ?").bind(id).bind(RUNNING).execute(pool).await?;
    if r.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM intake_attachments WHERE item_id = ?").bind(id).execute(pool).await?;
    crate::teams_store::delete_conv(pool, id).await?;
    crate::reply_files::delete_item(pool, id).await?;
    crate::line_public::revoke_item(pool, id).await?;
    crate::notices::delete_item(pool, id).await?;
    // 還在等待送出的 LINE 回覆也要取消：題目都刪了不該再送給客戶。
    crate::line_store::outbox_delete(pool, id).await?;
    Ok(true)
}

/// 原子領取最舊的 `queued`，標成 `running` 並記下分頁。
pub async fn claim_next(pool: &SqlitePool, project_id: &str, tab_id: &str) -> Result<Option<IntakeItem>, sqlx::Error> {
    let r = sqlx::query(
        "UPDATE intake_items SET status = ?, tab_id = ?, error = NULL, updated_at = ?
         WHERE id = (SELECT id FROM intake_items WHERE status = ? AND project_id = ? ORDER BY created_at, rowid LIMIT 1)
           AND status = ?",
    )
    .bind(RUNNING).bind(tab_id).bind(now()).bind(QUEUED).bind(project_id).bind(QUEUED)
    .execute(pool).await?;
    if r.rows_affected() == 0 {
        return Ok(None);
    }
    sqlx::query_as("SELECT * FROM intake_items WHERE status = ? AND tab_id = ? ORDER BY updated_at DESC, rowid DESC LIMIT 1")
        .bind(RUNNING).bind(tab_id).fetch_optional(pool).await
}

// ---- 領取（連到 server 時，成員用自己電腦處理題目）----

/// 領取的租約長度（秒）。處理中要在這段時間內續約。
pub const CLAIM_TTL_SECS: i64 = 15 * 60;

/// 原子領取指定的題目：只有 `queued` 才領得到，同一題只有一個人成功。
pub async fn claim_item(pool: &SqlitePool, id: &str, who: &str, now: i64) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "UPDATE intake_items SET status = ?, claimed_by = ?, claimed_at = ?, claim_expires_at = ?, error = NULL, updated_at = ?
         WHERE id = ? AND status = ?",
    )
    .bind(RUNNING).bind(who).bind(now).bind(now + CLAIM_TTL_SECS).bind(now).bind(id).bind(QUEUED)
    .execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 領這個專案最舊的 `queued`。兩個人同時領時各自拿到不同的題目（搶輸的重試下一題）。
pub async fn claim_next_for(pool: &SqlitePool, project_id: &str, who: &str, now: i64) -> Result<Option<IntakeItem>, sqlx::Error> {
    for _ in 0..8 {
        let id: Option<String> = sqlx::query_scalar("SELECT id FROM intake_items WHERE status = ? AND project_id = ? ORDER BY created_at, rowid LIMIT 1")
            .bind(QUEUED).bind(project_id).fetch_optional(pool).await?;
        let Some(id) = id else { return Ok(None) };
        if claim_item(pool, &id, who, now).await? {
            return get_item(pool, &id).await;
        }
    }
    Ok(None)
}

/// 交回結果時同時記下改動所在的分支，狀態是等人核准合併。
pub async fn set_branch_pending(pool: &SqlitePool, id: &str, branch: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE intake_items SET branch = ?, merge_state = 'pending', updated_at = ? WHERE id = ?").bind(branch).bind(now()).bind(id).execute(pool).await?;
    Ok(())
}

/// 原子地把 `pending` 的合併改成 `to`（`merging`／`rejected`）：兩個人同時按只有一個成功。
pub async fn begin_merge_step(pool: &SqlitePool, id: &str, to: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET merge_state = ?, updated_at = ? WHERE id = ? AND merge_state = 'pending'").bind(to).bind(now()).bind(id).execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 合併結束：`merged`，或失敗時退回 `pending`（可以修好後再核准）並記原因。
pub async fn finish_merge(pool: &SqlitePool, id: &str, merged: bool, error: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE intake_items SET merge_state = ?, error = ?, updated_at = ? WHERE id = ? AND merge_state = 'merging'")
        .bind(if merged { "merged" } else { "pending" }).bind(error).bind(now()).bind(id).execute(pool).await?;
    Ok(())
}

/// 續約：只有領取者、而且題目還在處理中。
pub async fn renew_claim(pool: &SqlitePool, id: &str, who: &str, now: i64) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET claim_expires_at = ?, updated_at = ? WHERE id = ? AND status = ? AND claimed_by = ?")
        .bind(now + CLAIM_TTL_SECS).bind(now).bind(id).bind(RUNNING).bind(who)
        .execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 放回 `queued`。`only_by` 有值時必須是該成員領的（管理員傳 `None`）。
pub async fn release_claim(pool: &SqlitePool, id: &str, only_by: Option<&str>, now: i64) -> Result<bool, sqlx::Error> {
    let mut sql = String::from("UPDATE intake_items SET status = ?, claimed_by = NULL, claimed_at = NULL, claim_expires_at = NULL, updated_at = ? WHERE id = ? AND status = ?");
    if only_by.is_some() {
        sql.push_str(" AND claimed_by = ?");
    }
    let mut q = sqlx::query(&sql).bind(QUEUED).bind(now).bind(id).bind(RUNNING);
    if let Some(w) = only_by {
        q = q.bind(w);
    }
    Ok(q.execute(pool).await?.rows_affected() == 1)
}

/// 領取者交結果：存成草稿（保留 `claimed_by` 當作「誰處理的」）。
/// `verification` 是領取者做完後跑驗證的結果（報告文字、是否通過）；沒驗證（例如只是提問）傳 `None`。
pub async fn finish_claim(pool: &SqlitePool, id: &str, who: &str, reply: &str, verification: Option<(&str, bool)>, now: i64) -> Result<bool, sqlx::Error> {
    finish_claim_with_branch(pool, id, who, reply, verification, None, now).await
}

/// 同 `finish_claim`，並在**同一個 UPDATE** 裡記下待核准合併的分支：題目一變成草稿，分支與「待合併」狀態就已經在了。
/// 分開兩步寫的話，中間那一刻別人（畫面、其他請求）會看到「已完成卻沒有分支」。
pub async fn finish_claim_with_branch(pool: &SqlitePool, id: &str, who: &str, reply: &str, verification: Option<(&str, bool)>, branch: Option<&str>, now: i64) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, reply_draft = ?, revise_note = NULL, verification = ?, verified = ?, branch = COALESCE(?, branch), merge_state = CASE WHEN ? IS NULL THEN merge_state ELSE 'pending' END, claim_expires_at = NULL, error = NULL, updated_at = ? WHERE id = ? AND status = ? AND claimed_by = ?")
        .bind(DRAFT).bind(reply).bind(verification.map(|v| v.0)).bind(verification.map(|v| v.1)).bind(branch).bind(branch).bind(now).bind(id).bind(RUNNING).bind(who)
        .execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 領取者回報失敗：回 `pending` 並記原因，不自動重派（與本機一致）。
pub async fn fail_claim(pool: &SqlitePool, id: &str, who: &str, error: &str, now: i64) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, claimed_by = NULL, claimed_at = NULL, claim_expires_at = NULL, error = ?, updated_at = ? WHERE id = ? AND status = ? AND claimed_by = ?")
        .bind(PENDING).bind(error).bind(now).bind(id).bind(RUNNING).bind(who)
        .execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 租約逾期的 `running` 放回 `queued`（領取者關機、當機或斷線）。回傳收回的題數。
pub async fn expire_claims(pool: &SqlitePool, now: i64) -> Result<u64, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, claimed_by = NULL, claimed_at = NULL, claim_expires_at = NULL, updated_at = ? WHERE status = ? AND claim_expires_at IS NOT NULL AND claim_expires_at < ?")
        .bind(QUEUED).bind(now).bind(RUNNING).bind(now)
        .execute(pool).await?;
    Ok(r.rows_affected())
}

/// server 重啟時：它自己領的處理中題目，行程已經沒了，立刻放回待處理。成員領的不動。
pub async fn release_claims_by(pool: &SqlitePool, who: &str, now: i64) -> Result<u64, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, claimed_by = NULL, claimed_at = NULL, claim_expires_at = NULL, updated_at = ? WHERE status = ? AND claimed_by = ?")
        .bind(QUEUED).bind(now).bind(RUNNING).bind(who)
        .execute(pool).await?;
    Ok(r.rows_affected())
}

/// 完成並存回覆。`auto_send` 為真→`done`（呼叫端隨後寄出）；否則→`draft`。
pub async fn finish(pool: &SqlitePool, id: &str, reply: &str, auto_send: bool) -> Result<bool, sqlx::Error> {
    let to = if auto_send { DONE } else { DRAFT };
    let r = sqlx::query("UPDATE intake_items SET status = ?, reply_draft = ?, revise_note = NULL, error = NULL, updated_at = ? WHERE id = ? AND status = ?")
        .bind(to).bind(reply).bind(now()).bind(id).bind(RUNNING)
        .execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

/// 失敗或分頁關閉：回 `pending` 並記原因，不自動重派（避免無限重試）。
pub async fn fail(pool: &SqlitePool, id: &str, error: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, tab_id = NULL, error = ?, updated_at = ? WHERE id = ? AND status = ?")
        .bind(PENDING).bind(error).bind(now()).bind(id).bind(RUNNING)
        .execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn update_draft(pool: &SqlitePool, id: &str, draft: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET reply_draft = ?, updated_at = ? WHERE id = ? AND status = ?")
        .bind(draft).bind(now()).bind(id).bind(DRAFT).execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

/// 寄信失敗等：只記原因，不改狀態。
pub async fn set_error(pool: &SqlitePool, id: &str, error: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE intake_items SET error = ?, updated_at = ? WHERE id = ?").bind(error).bind(now()).bind(id).execute(pool).await?;
    Ok(())
}

/// 人員要 AI 依指示重寫：`draft → queued`，記下指示與原草稿（派給 AI 時附在提示詞裡）。
pub async fn request_revision(pool: &SqlitePool, id: &str, instruction: &str) -> Result<bool, sqlx::Error> {
    let Some(item) = get_item(pool, id).await? else { return Ok(false) };
    // 有程式修改在等合併時不能重寫：重寫會換掉正在等人核准的改動。
    if item.status != DRAFT || item.merge_state.as_deref() == Some("pending") {
        return Ok(false);
    }
    let note = serde_json::json!({"instruction": instruction.trim(), "draft": item.reply_draft.unwrap_or_default()}).to_string();
    let r = sqlx::query("UPDATE intake_items SET status = ?, revise_note = ?, claimed_by = NULL, claimed_at = NULL, claim_expires_at = NULL, error = NULL, updated_at = ? WHERE id = ? AND status = ?")
        .bind(QUEUED).bind(note).bind(now()).bind(id).bind(DRAFT).execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 草稿寄出後：`draft → done`。
pub async fn mark_sent(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    transition(pool, id, &[DRAFT], DONE).await
}

/// 啟動時：上次中斷留下的 `running` 一律退回 `pending`。
pub async fn recover_interrupted(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let r = sqlx::query("UPDATE intake_items SET status = ?, tab_id = NULL, error = ?, updated_at = ? WHERE status = ?")
        .bind(PENDING).bind("應用程式重新啟動，工作中斷").bind(now()).bind(RUNNING)
        .execute(pool).await?;
    Ok(r.rows_affected())
}

pub async fn count_from_sender_since(pool: &SqlitePool, project_id: &str, sender: &str, since: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM intake_items WHERE project_id = ? AND sender = ? AND created_at >= ?")
        .bind(project_id).bind(sender).bind(since).fetch_one(pool).await
}

// ---- 附圖 ----

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, PartialEq, Eq)]
pub struct AttachmentRow {
    pub id: String,
    pub item_id: String,
    pub filename: String,
    pub path: String,
    pub mime: String,
    pub size: i64,
}

pub async fn add_attachment(pool: &SqlitePool, item_id: &str, a: &crate::attach::Saved) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO intake_attachments (id, item_id, filename, path, mime, size) VALUES (?,?,?,?,?,?)")
        .bind(uuid::Uuid::new_v4().to_string()).bind(item_id).bind(&a.filename).bind(&a.path).bind(a.mime).bind(a.size)
        .execute(pool).await?;
    Ok(())
}

pub async fn list_attachments(pool: &SqlitePool, item_id: &str) -> Result<Vec<AttachmentRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_attachments WHERE item_id = ? ORDER BY filename").bind(item_id).fetch_all(pool).await
}

pub async fn get_attachment(pool: &SqlitePool, id: &str) -> Result<Option<AttachmentRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_attachments WHERE id = ?").bind(id).fetch_optional(pool).await
}

// ---- 白名單 ----

#[derive(Debug, Clone, FromRow)]
struct SenderRow {
    address: String,
    level: String,
    skip_auth: bool,
}

pub async fn upsert_sender(pool: &SqlitePool, project_id: &str, s: &Sender) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO intake_project_senders (project_id, address, level, skip_auth) VALUES (?,?,?,?)
                 ON CONFLICT(project_id, address) DO UPDATE SET level = excluded.level, skip_auth = excluded.skip_auth")
        .bind(project_id).bind(crate::rules::normalize(&s.address)).bind(level_str(s.level)).bind(s.skip_auth)
        .execute(pool).await?;
    Ok(())
}

pub async fn delete_sender(pool: &SqlitePool, project_id: &str, address: &str) -> Result<bool, sqlx::Error> {
    let address = crate::rules::normalize(address);
    sqlx::query("DELETE FROM intake_sender_labels WHERE project_id = ? AND address = ?").bind(project_id).bind(&address).execute(pool).await?;
    Ok(sqlx::query("DELETE FROM intake_project_senders WHERE project_id = ? AND address = ?").bind(project_id).bind(&address)
        .execute(pool).await?.rows_affected() > 0)
}

/// 備註名稱來自使用者輸入，清掉控制字元、截短。
pub fn clean_label(label: &str) -> String {
    label.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(60).collect::<String>().trim().to_string()
}

/// 設定白名單項目的備註；空白＝清掉。
pub async fn set_sender_label(pool: &SqlitePool, project_id: &str, address: &str, label: &str) -> Result<(), sqlx::Error> {
    let (address, label) = (crate::rules::normalize(address), clean_label(label));
    if label.is_empty() {
        sqlx::query("DELETE FROM intake_sender_labels WHERE project_id = ? AND address = ?").bind(project_id).bind(address).execute(pool).await?;
    } else {
        sqlx::query("INSERT INTO intake_sender_labels (project_id, address, label) VALUES (?,?,?) ON CONFLICT(project_id, address) DO UPDATE SET label = excluded.label")
            .bind(project_id).bind(address).bind(label).execute(pool).await?;
    }
    Ok(())
}

pub async fn sender_label(pool: &SqlitePool, project_id: &str, address: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT label FROM intake_sender_labels WHERE project_id = ? AND address = ?").bind(project_id).bind(crate::rules::normalize(address)).fetch_optional(pool).await
}

pub async fn sender_labels(pool: &SqlitePool, project_id: &str) -> Result<std::collections::HashMap<String, String>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT address, label FROM intake_sender_labels WHERE project_id = ?").bind(project_id).fetch_all(pool).await?;
    Ok(rows.into_iter().collect())
}

pub async fn list_senders(pool: &SqlitePool, project_id: &str) -> Result<Vec<Sender>, sqlx::Error> {
    let rows: Vec<SenderRow> = sqlx::query_as("SELECT address, level, skip_auth FROM intake_project_senders WHERE project_id = ? ORDER BY address").bind(project_id).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|r| Sender {
        address: r.address,
        level: if r.level == "internal" { Level::Internal } else { Level::External },
        skip_auth: r.skip_auth,
    }).collect())
}

// ---- 設定與丟棄計數 ----

pub async fn get_setting(pool: &SqlitePool, key: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT value FROM intake_settings WHERE key = ?").bind(key).fetch_optional(pool).await
}

pub async fn set_setting(pool: &SqlitePool, key: &str, value: &str) -> Result<(), sqlx::Error> {
    let mut c = pool.acquire().await?;
    set_setting_in(&mut c, key, value).await
}

/// 在呼叫端的交易裡寫入設定。
pub(crate) async fn set_setting_in(c: &mut sqlx::SqliteConnection, key: &str, value: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO intake_settings (key, value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key).bind(value).execute(&mut *c).await?;
    Ok(())
}

pub async fn bump_dropped(pool: &SqlitePool, project_id: &str, reason: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO intake_project_dropped (project_id, reason, count) VALUES (?,?,1) ON CONFLICT(project_id, reason) DO UPDATE SET count = count + 1")
        .bind(project_id).bind(reason).execute(pool).await?;
    Ok(())
}

pub async fn dropped_counts(pool: &SqlitePool, project_id: &str) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT reason, count FROM intake_project_dropped WHERE project_id = ? ORDER BY reason").bind(project_id).fetch_all(pool).await
}

// ---- 專案歸屬 ----

/// 各專案「需要你處理」的題數（待派送＋待寄出的草稿）與總數。`project_id` 空字串＝未歸屬。
pub async fn project_counts(pool: &SqlitePool) -> Result<Vec<(String, i64, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT project_id,
                SUM(CASE WHEN status IN ('pending','draft') THEN 1 ELSE 0 END),
                COUNT(*)
         FROM intake_items GROUP BY project_id",
    )
    .fetch_all(pool)
    .await
}

/// 把單一題目指派到專案（只限未歸屬的，避免誤把別的專案的題目搬走）。
pub async fn assign_item(pool: &SqlitePool, id: &str, project_id: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("UPDATE intake_items SET project_id = ?, updated_at = ? WHERE id = ? AND project_id = ''")
        .bind(project_id).bind(now()).bind(id).execute(pool).await?.rows_affected() > 0)
}

/// 把所有未歸屬的題目、白名單、丟棄計數與設定歸給專案（升級後只有一個專案時自動做；多個專案由使用者決定）。
/// 已存在於該專案的白名單項目不覆蓋。回傳搬了幾題。
pub async fn adopt_legacy(pool: &SqlitePool, project_id: &str) -> Result<u64, sqlx::Error> {
    let moved = sqlx::query("UPDATE intake_items SET project_id = ?, updated_at = ? WHERE project_id = ''")
        .bind(project_id).bind(now()).execute(pool).await?.rows_affected();
    sqlx::query("INSERT OR IGNORE INTO intake_project_senders (project_id, address, level, skip_auth) SELECT ?, address, level, skip_auth FROM intake_project_senders WHERE project_id = ''")
        .bind(project_id).execute(pool).await?;
    sqlx::query("DELETE FROM intake_project_senders WHERE project_id = ''").execute(pool).await?;
    sqlx::query("INSERT OR IGNORE INTO intake_project_dropped (project_id, reason, count) SELECT ?, reason, count FROM intake_project_dropped WHERE project_id = ''")
        .bind(project_id).execute(pool).await?;
    sqlx::query("DELETE FROM intake_project_dropped WHERE project_id = ''").execute(pool).await?;
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        init_schema(&p).await.unwrap();
        p
    }
    fn new<'a>(mid: &'a str, status: &'a str) -> NewItem<'a> {
        NewItem { project_id: "", id: None, source: "email", sender: "a@corp.com", level: Level::External, subject: "s", body: "b", message_id: mid, status }
    }

    #[tokio::test]
    async fn asking_for_a_rewrite_requeues_a_draft_with_the_instruction_until_the_new_answer() {
        let p = pool().await;
        let d = insert_item(&p, new("d", DRAFT)).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET reply_draft = '舊回覆' WHERE id = ?").bind(&d.id).execute(&p).await.unwrap();
        let q = insert_item(&p, new("q", QUEUED)).await.unwrap().unwrap();
        assert!(!request_revision(&p, &q.id, "x").await.unwrap(), "只有草稿可以");
        let m = insert_item(&p, new("m", DRAFT)).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET merge_state = 'pending', branch = 'b' WHERE id = ?").bind(&m.id).execute(&p).await.unwrap();
        assert!(!request_revision(&p, &m.id, "x").await.unwrap(), "有程式修改在等合併時不能重寫");
        assert!(request_revision(&p, &d.id, "語氣客氣一點").await.unwrap());
        let got = get_item(&p, &d.id).await.unwrap().unwrap();
        assert_eq!(got.status, QUEUED);
        let note: serde_json::Value = serde_json::from_str(got.revise_note.as_deref().unwrap()).unwrap();
        assert_eq!(note, serde_json::json!({"instruction": "語氣客氣一點", "draft": "舊回覆"}));
        assert!(claim_item(&p, &d.id, "小明", 1).await.unwrap());
        assert!(finish_claim(&p, &d.id, "小明", "新回覆", None, 2).await.unwrap());
        assert_eq!(get_item(&p, &d.id).await.unwrap().unwrap().revise_note, None, "交出新回覆後清掉");
    }

    #[tokio::test]
    async fn a_draft_or_a_pending_item_can_be_rejected_with_a_note_but_nothing_else() {
        let p = pool().await;
        let d = insert_item(&p, new("d", DRAFT)).await.unwrap().unwrap();
        let q = insert_item(&p, new("q", QUEUED)).await.unwrap().unwrap();
        let pe = insert_item(&p, new("p", PENDING)).await.unwrap().unwrap();
        assert!(!reject_reply(&p, &q.id, "x").await.unwrap(), "不是草稿");
        assert!(!reject_with_note(&p, &d.id, "x").await.unwrap(), "草稿要用 reject_reply");
        assert!(reject_reply(&p, &d.id, "已由張經理退回：不回").await.unwrap());
        assert!(reject_with_note(&p, &pe.id, "已由張經理退回：範圍外").await.unwrap());
        let got = get_item(&p, &d.id).await.unwrap().unwrap();
        assert_eq!((got.status.as_str(), got.error.as_deref()), (REJECTED, Some("已由張經理退回：不回")));
        assert_eq!(get_item(&p, &pe.id).await.unwrap().unwrap().error.as_deref(), Some("已由張經理退回：範圍外"));
        assert_eq!(get_item(&p, &q.id).await.unwrap().unwrap().status, QUEUED);
    }

    // ---- 領取 ----

    #[tokio::test]
    async fn only_a_queued_item_can_be_claimed_and_only_once() {
        let p = pool().await;
        let q = insert_item(&p, new("q", QUEUED)).await.unwrap().unwrap();
        let pend = insert_item(&p, new("p", PENDING)).await.unwrap().unwrap();
        assert!(!claim_item(&p, &pend.id, "小明", 100).await.unwrap(), "還沒核准的不能領");
        assert!(claim_item(&p, &q.id, "小明", 100).await.unwrap());
        assert!(!claim_item(&p, &q.id, "小華", 101).await.unwrap(), "已被領走");
        let got = get_item(&p, &q.id).await.unwrap().unwrap();
        assert_eq!((got.status.as_str(), got.claimed_by.as_deref(), got.claimed_at, got.claim_expires_at), (RUNNING, Some("小明"), Some(100), Some(100 + CLAIM_TTL_SECS)));
    }

    #[tokio::test]
    async fn claim_next_hands_out_the_oldest_per_project_and_never_the_same_item_twice() {
        let p = pool().await;
        let mk = |project: &'static str, mid: &'static str| NewItem { project_id: project, id: None, source: "line", sender: "line:u1", level: Level::Internal, subject: mid, body: "b", message_id: mid, status: QUEUED };
        let a1 = insert_item(&p, mk("a", "a1")).await.unwrap().unwrap();
        let a2 = insert_item(&p, mk("a", "a2")).await.unwrap().unwrap();
        insert_item(&p, mk("b", "b1")).await.unwrap();
        assert_eq!(claim_next_for(&p, "a", "小明", 1).await.unwrap().unwrap().id, a1.id);
        assert_eq!(claim_next_for(&p, "a", "小華", 1).await.unwrap().unwrap().id, a2.id, "第二個人拿到下一題，不會重複");
        assert!(claim_next_for(&p, "a", "小明", 1).await.unwrap().is_none(), "這個專案沒有可領的了");
        assert_eq!(claim_next_for(&p, "b", "小明", 1).await.unwrap().unwrap().subject, "b1");
    }

    #[tokio::test]
    async fn the_lease_can_be_renewed_only_by_its_owner_and_expired_items_return_to_the_queue() {
        let p = pool().await;
        let it = insert_item(&p, new("m", QUEUED)).await.unwrap().unwrap();
        claim_item(&p, &it.id, "小明", 100).await.unwrap();
        assert!(!renew_claim(&p, &it.id, "小華", 200).await.unwrap(), "別人不能續約");
        assert!(renew_claim(&p, &it.id, "小明", 200).await.unwrap());
        assert_eq!(get_item(&p, &it.id).await.unwrap().unwrap().claim_expires_at, Some(200 + CLAIM_TTL_SECS));
        assert_eq!(expire_claims(&p, 200 + CLAIM_TTL_SECS).await.unwrap(), 0, "剛好到期那一秒還算有效");
        assert_eq!(expire_claims(&p, 200 + CLAIM_TTL_SECS + 1).await.unwrap(), 1);
        let back = get_item(&p, &it.id).await.unwrap().unwrap();
        assert_eq!((back.status.as_str(), back.claimed_by), (QUEUED, None));
        assert!(!renew_claim(&p, &it.id, "小明", 300).await.unwrap(), "被收回後原領取者不能再續約");
        assert!(claim_item(&p, &it.id, "小華", 300).await.unwrap(), "收回後別人可以領");
    }

    #[tokio::test]
    async fn release_finish_and_fail_are_limited_to_the_claimer_except_admin_release() {
        let p = pool().await;
        let it = insert_item(&p, new("m", QUEUED)).await.unwrap().unwrap();
        claim_item(&p, &it.id, "小明", 1).await.unwrap();
        assert!(!release_claim(&p, &it.id, Some("小華"), 2).await.unwrap());
        assert!(!finish_claim(&p, &it.id, "小華", "x", None, 2).await.unwrap());
        assert!(!fail_claim(&p, &it.id, "小華", "x", 2).await.unwrap());
        assert!(release_claim(&p, &it.id, None, 2).await.unwrap(), "管理員（不指定人）可以放回");
        claim_item(&p, &it.id, "小明", 3).await.unwrap();
        assert!(finish_claim(&p, &it.id, "小明", "回覆內容", Some(("驗證報告", false)), 4).await.unwrap());
        let done = get_item(&p, &it.id).await.unwrap().unwrap();
        assert_eq!((done.status.as_str(), done.reply_draft.as_deref(), done.claimed_by.as_deref()), (DRAFT, Some("回覆內容"), Some("小明")));
        assert_eq!((done.verification.as_deref(), done.verified), (Some("驗證報告"), Some(false)), "領取者交回的驗證結果跟著草稿存下來");
        assert!(!finish_claim(&p, &it.id, "小明", "again", None, 5).await.unwrap(), "交過之後不能再交");
    }

    #[tokio::test]
    async fn finishing_with_a_branch_makes_the_item_a_draft_and_pending_merge_in_one_step() {
        let p = pool().await;
        let it = insert_item(&p, new("m", QUEUED)).await.unwrap().unwrap();
        claim_item(&p, &it.id, "server", 1).await.unwrap();
        // 別人（畫面、其他請求）在任何時刻讀到草稿，就一定已經有分支與待合併狀態。
        assert!(finish_claim_with_branch(&p, &it.id, "server", "改好了", None, Some("intake/abc"), 2).await.unwrap());
        let g = get_item(&p, &it.id).await.unwrap().unwrap();
        assert_eq!((g.status.as_str(), g.branch.as_deref(), g.merge_state.as_deref()), (DRAFT, Some("intake/abc"), Some("pending")));
        // 沒有分支（唯讀處理）：不動合併相關欄位。
        let it2 = insert_item(&p, new("m2", QUEUED)).await.unwrap().unwrap();
        claim_item(&p, &it2.id, "server", 1).await.unwrap();
        assert!(finish_claim_with_branch(&p, &it2.id, "server", "答案", None, None, 2).await.unwrap());
        let g2 = get_item(&p, &it2.id).await.unwrap().unwrap();
        assert_eq!((g2.status.as_str(), g2.branch, g2.merge_state), (DRAFT, None, None));
        // 租約已被收回：兩個欄位都不寫。
        let it3 = insert_item(&p, new("m3", QUEUED)).await.unwrap().unwrap();
        claim_item(&p, &it3.id, "server", 1).await.unwrap();
        release_claim(&p, &it3.id, None, 2).await.unwrap();
        assert!(!finish_claim_with_branch(&p, &it3.id, "server", "晚了", None, Some("intake/x"), 3).await.unwrap());
        assert_eq!(get_item(&p, &it3.id).await.unwrap().unwrap().branch, None);
    }

    #[tokio::test]
    async fn a_failed_claim_goes_back_to_pending_with_the_reason() {
        let p = pool().await;
        let it = insert_item(&p, new("m", QUEUED)).await.unwrap().unwrap();
        claim_item(&p, &it.id, "小明", 1).await.unwrap();
        assert!(fail_claim(&p, &it.id, "小明", "Claude Code 已結束", 2).await.unwrap());
        let g = get_item(&p, &it.id).await.unwrap().unwrap();
        assert_eq!((g.status.as_str(), g.error.as_deref(), g.claimed_by), (PENDING, Some("Claude Code 已結束"), None));
    }

    #[tokio::test]
    async fn the_claim_columns_are_added_to_an_old_database() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE intake_items (id TEXT PRIMARY KEY NOT NULL, source TEXT NOT NULL, sender TEXT NOT NULL, sender_level TEXT NOT NULL, subject TEXT NOT NULL, body TEXT NOT NULL, message_id TEXT NOT NULL UNIQUE, status TEXT NOT NULL, tab_id TEXT, reply_draft TEXT, error TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)").execute(&p).await.unwrap();
        sqlx::query("INSERT INTO intake_items VALUES ('old','email','a','external','s','b','m','queued',NULL,NULL,NULL,1,1)").execute(&p).await.unwrap();
        init_schema(&p).await.unwrap();
        let old = get_item(&p, "old").await.unwrap().unwrap();
        assert_eq!((old.subject.as_str(), old.claimed_by), ("s", None), "舊資料不變，新欄位是空的");
    }

    #[tokio::test]
    async fn board_lifecycle_claims_once_and_returns_or_finishes() {
        let p = pool().await;
        let a = insert_item(&p, new("m1", QUEUED)).await.unwrap().unwrap();
        assert_eq!(list_unrouted(&p, "").await.unwrap().len(), 1);
        assert!(mark_on_board(&p, &a.id, "card1", "board").await.unwrap());
        assert!(!mark_on_board(&p, &a.id, "card2", "board").await.unwrap(), "已有卡不可重複認領");
        assert!(list_unrouted(&p, "").await.unwrap().is_empty());
        assert!(claim_next(&p, "", "t").await.unwrap().is_none(), "on_board 不會被分頁領走");
        let on = list_on_board(&p).await.unwrap();
        assert_eq!((on.len(), on[0].board_task_id.as_deref()), (1, Some("card1")));
        assert!(return_from_board(&p, &a.id, "沒了").await.unwrap());
        let back = get_item(&p, &a.id).await.unwrap().unwrap();
        assert_eq!((back.status.as_str(), back.board_task_id, back.error.as_deref()), (PENDING, None, Some("沒了")));
        assert!(mark_on_board(&p, &a.id, "card3", "board").await.unwrap());
        assert!(finish_from_board(&p, &a.id, "好了").await.unwrap());
        let done = get_item(&p, &a.id).await.unwrap().unwrap();
        assert_eq!((done.status.as_str(), done.reply_draft.as_deref()), (DRAFT, Some("好了")));
        assert!(!finish_from_board(&p, &a.id, "again").await.unwrap());
    }

    #[tokio::test]
    async fn classified_items_are_not_unrouted_and_on_board_can_be_rejected() {
        let p = pool().await;
        let a = insert_item(&p, new("m1", PENDING)).await.unwrap().unwrap();
        set_kind(&p, &a.id, "question", None).await.unwrap();
        assert!(list_unrouted(&p, "").await.unwrap().is_empty());
        let b = insert_item(&p, new("m2", QUEUED)).await.unwrap().unwrap();
        mark_on_board(&p, &b.id, "c", "board").await.unwrap();
        assert!(reject(&p, &b.id).await.unwrap());
    }

    #[tokio::test]
    async fn a_page_holds_only_the_newest_items_and_the_count_covers_all_of_them() {
        let p = pool().await;
        for (m, st) in [("m0", DONE), ("m1", PENDING), ("m2", DONE), ("m3", PENDING), ("m4", DONE)] {
            insert_item(&p, new(m, st)).await.unwrap();
        }
        let ids = |v: Vec<IntakeItem>| v.into_iter().map(|i| i.message_id).collect::<Vec<_>>();
        assert_eq!(ids(list_recent_items(&p, "", None, 3).await.unwrap()), ["m4", "m3", "m2"]);
        assert_eq!(ids(list_recent_items(&p, "", Some(DONE), 2).await.unwrap()), ["m4", "m2"]);
        assert_eq!(ids(list_recent_items(&p, "", None, 3).await.unwrap()), ids(list_items(&p, "", None).await.unwrap())[..3], "跟完整清單同樣的排序");
        assert_eq!(count_items(&p, "", None).await.unwrap(), 5);
        assert_eq!(count_items(&p, "", Some(PENDING)).await.unwrap(), 2);
        assert_eq!(count_items(&p, "別的專案", None).await.unwrap(), 0);
    }

    #[test]
    fn a_summary_cuts_long_text_fields_and_leaves_short_ones_alone() {
        let long = "長".repeat(SUMMARY_CHARS + 50);
        let item = IntakeItem { body: long.clone(), reply_draft: Some(long.clone()), verification: Some("短".into()), error: None, subject: long.clone(), ..Default::default() };
        let s = summarize(item);
        assert_eq!(s.body.chars().count(), SUMMARY_CHARS + 1);
        assert!(s.body.ends_with('…') && s.body.starts_with("長長"));
        assert_eq!(s.reply_draft.as_deref().map(|d| d.chars().count()), Some(SUMMARY_CHARS + 1));
        assert_eq!((s.verification.as_deref(), s.error.as_deref()), (Some("短"), None));
        assert_eq!(s.subject, long, "標題不截");
        let exact = summarize(IntakeItem { body: "剛".repeat(SUMMARY_CHARS), ..Default::default() });
        assert_eq!(exact.body, "剛".repeat(SUMMARY_CHARS), "剛好這麼長就不加…");
    }

    #[tokio::test]
    async fn duplicate_message_id_is_ignored() {
        let p = pool().await;
        assert!(insert_item(&p, new("m1", PENDING)).await.unwrap().is_some());
        assert!(insert_item(&p, new("m1", PENDING)).await.unwrap().is_none());
        assert_eq!(list_items(&p, "", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn claim_takes_oldest_queued_only_and_pending_is_never_claimed() {
        let p = pool().await;
        insert_item(&p, new("m0", PENDING)).await.unwrap();
        let a = insert_item(&p, new("m1", QUEUED)).await.unwrap().unwrap();
        insert_item(&p, new("m2", QUEUED)).await.unwrap();
        let got = claim_next(&p, "", "tab1").await.unwrap().unwrap();
        assert_eq!(got.id, a.id);
        assert_eq!(got.status, RUNNING);
        assert_eq!(got.tab_id.as_deref(), Some("tab1"));
        let second = claim_next(&p, "", "tab2").await.unwrap().unwrap();
        assert_eq!(second.message_id, "m2");
        assert!(claim_next(&p, "", "tab3").await.unwrap().is_none(), "pending 不可被領取");
    }

    #[tokio::test]
    async fn manual_approval_moves_pending_to_queued() {
        let p = pool().await;
        let i = insert_item(&p, new("m1", PENDING)).await.unwrap().unwrap();
        assert!(claim_next(&p, "", "t").await.unwrap().is_none());
        assert!(approve(&p, &i.id).await.unwrap());
        assert!(!approve(&p, &i.id).await.unwrap(), "已不是 pending");
        assert!(claim_next(&p, "", "t").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn finish_external_becomes_draft_internal_done() {
        let p = pool().await;
        let i = insert_item(&p, new("m1", QUEUED)).await.unwrap().unwrap();
        claim_next(&p, "", "t").await.unwrap();
        assert!(finish(&p, &i.id, "答案", false).await.unwrap());
        assert_eq!(get_item(&p, &i.id).await.unwrap().unwrap().status, DRAFT);
        assert!(update_draft(&p, &i.id, "改過").await.unwrap());
        assert!(mark_sent(&p, &i.id).await.unwrap());
        assert_eq!(get_item(&p, &i.id).await.unwrap().unwrap().status, DONE);

        let j = insert_item(&p, new("m2", QUEUED)).await.unwrap().unwrap();
        claim_next(&p, "", "t").await.unwrap();
        assert!(finish(&p, &j.id, "x", true).await.unwrap());
        assert_eq!(get_item(&p, &j.id).await.unwrap().unwrap().status, DONE);
        assert!(!finish(&p, &j.id, "again", true).await.unwrap(), "只有 running 能完成");
    }

    #[tokio::test]
    async fn fail_returns_to_pending_with_reason_and_never_auto_requeues() {
        let p = pool().await;
        let i = insert_item(&p, new("m1", QUEUED)).await.unwrap().unwrap();
        claim_next(&p, "", "t").await.unwrap();
        assert!(fail(&p, &i.id, "分頁關閉").await.unwrap());
        let g = get_item(&p, &i.id).await.unwrap().unwrap();
        assert_eq!((g.status.as_str(), g.error.as_deref(), g.tab_id), (PENDING, Some("分頁關閉"), None));
        assert!(claim_next(&p, "", "t").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn recover_resets_running() {
        let p = pool().await;
        insert_item(&p, new("m1", QUEUED)).await.unwrap();
        claim_next(&p, "", "t").await.unwrap();
        assert_eq!(recover_interrupted(&p).await.unwrap(), 1);
        assert_eq!(list_items(&p, "", Some(PENDING)).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn old_database_gains_phase2_columns_and_keeps_rows() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE intake_items (id TEXT PRIMARY KEY NOT NULL, source TEXT NOT NULL, sender TEXT NOT NULL, sender_level TEXT NOT NULL, subject TEXT NOT NULL, body TEXT NOT NULL, message_id TEXT NOT NULL UNIQUE, status TEXT NOT NULL, tab_id TEXT, reply_draft TEXT, error TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)")
            .execute(&p).await.unwrap();
        sqlx::query("INSERT INTO intake_items VALUES ('o','email','a@b.c','external','s','b','m','pending',NULL,NULL,NULL,1,1)").execute(&p).await.unwrap();
        init_schema(&p).await.unwrap();
        init_schema(&p).await.unwrap(); // 冪等
        let it = get_item(&p, "o").await.unwrap().unwrap();
        assert_eq!((it.kind, it.verified), (None, None));
        set_kind(&p, "o", "code_change", Some("abc")).await.unwrap();
        set_verification(&p, "o", "報告", true).await.unwrap();
        let it = get_item(&p, "o").await.unwrap().unwrap();
        assert_eq!((it.kind.as_deref(), it.snapshot_head.as_deref(), it.verified), (Some("code_change"), Some("abc"), Some(true)));
    }

    #[tokio::test]
    async fn senders_are_normalized_and_roundtrip() {
        let p = pool().await;
        upsert_sender(&p, "", &Sender { address: "Bob <BOB@Corp.com>".into(), level: Level::Internal, skip_auth: true }).await.unwrap();
        let l = list_senders(&p, "").await.unwrap();
        assert_eq!(l, vec![Sender { address: "bob@corp.com".into(), level: Level::Internal, skip_auth: true }]);
        assert!(delete_sender(&p, "", "BOB@corp.com").await.unwrap());
        assert!(list_senders(&p, "").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn rate_count_settings_and_dropped() {
        let p = pool().await;
        insert_item(&p, new("m1", PENDING)).await.unwrap();
        insert_item(&p, new("m2", PENDING)).await.unwrap();
        assert_eq!(count_from_sender_since(&p, "", "a@corp.com", 0).await.unwrap(), 2);
        assert_eq!(count_from_sender_since(&p, "", "a@corp.com", now() + 100).await.unwrap(), 0);
        set_setting(&p, "k", "v1").await.unwrap();
        set_setting(&p, "k", "v2").await.unwrap();
        assert_eq!(get_setting(&p, "k").await.unwrap().as_deref(), Some("v2"));
        bump_dropped(&p, "", "not_allowed").await.unwrap();
        bump_dropped(&p, "", "not_allowed").await.unwrap();
        assert_eq!(dropped_counts(&p, "").await.unwrap(), vec![("not_allowed".to_string(), 2)]);
    }

    #[tokio::test]
    async fn delete_removes_the_item_and_its_attachments_but_never_a_running_one() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        init_schema(&p).await.unwrap();
        let mk = |mid: &'static str| NewItem { project_id: "", id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "s", body: "b", message_id: mid, status: QUEUED };
        let a = insert_item(&p, mk("m1")).await.unwrap().unwrap();
        let b = insert_item(&p, mk("m2")).await.unwrap().unwrap();
        add_attachment(&p, &a.id, &crate::attach::Saved { filename: "x.png".into(), path: "/x/x.png".into(), mime: "image/png", size: 1 }).await.unwrap();
        claim_next(&p, "", "tab").await.unwrap(); // a 變成 running
        assert!(!delete_item(&p, &a.id).await.unwrap(), "處理中不能刪");
        assert!(delete_item(&p, &b.id).await.unwrap());
        assert!(get_item(&p, &b.id).await.unwrap().is_none());
        finish(&p, &a.id, "r", false).await.unwrap();
        assert!(delete_item(&p, &a.id).await.unwrap());
        assert!(list_attachments(&p, &a.id).await.unwrap().is_empty());
        assert!(!delete_item(&p, "nope").await.unwrap());
    }

    #[tokio::test]
    async fn items_senders_and_drops_are_isolated_per_project_and_claims_only_see_their_own() {
        let p = pool().await;
        let mk = |project: &'static str, mid: &'static str| NewItem { project_id: project, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "s", body: "b", message_id: mid, status: QUEUED };
        insert_item(&p, mk("a", "m1")).await.unwrap();
        insert_item(&p, mk("b", "m2")).await.unwrap();
        assert_eq!(list_items(&p, "a", None).await.unwrap().len(), 1);
        assert_eq!(claim_next(&p, "b", "tab").await.unwrap().unwrap().message_id, "m2");
        assert!(claim_next(&p, "b", "tab2").await.unwrap().is_none(), "b 沒有別的題目了，不能去領 a 的");
        assert_eq!(claim_next(&p, "a", "tab3").await.unwrap().unwrap().message_id, "m1");

        let s = Sender { address: "x@y.z".into(), level: Level::Internal, skip_auth: false };
        upsert_sender(&p, "a", &s).await.unwrap();
        assert_eq!(list_senders(&p, "a").await.unwrap().len(), 1);
        assert!(list_senders(&p, "b").await.unwrap().is_empty());
        assert!(!delete_sender(&p, "b", "x@y.z").await.unwrap(), "不能刪別的專案的白名單");

        bump_dropped(&p, "a", "not_allowed").await.unwrap();
        assert_eq!(dropped_counts(&p, "a").await.unwrap(), vec![("not_allowed".to_string(), 1)]);
        assert!(dropped_counts(&p, "b").await.unwrap().is_empty());
        assert_eq!(count_from_sender_since(&p, "a", "a@corp.com", 0).await.unwrap(), 1);
        assert_eq!(count_from_sender_since(&p, "zzz", "a@corp.com", 0).await.unwrap(), 0, "限流各專案獨立");
    }

    #[tokio::test]
    async fn release_claims_by_only_frees_that_claimers_running_items() {
        let p = pool().await;
        let mk = |mid: &'static str| NewItem { project_id: "a", id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "s", body: "b", message_id: mid, status: QUEUED };
        let (x, y) = (insert_item(&p, mk("m1")).await.unwrap().unwrap(), insert_item(&p, mk("m2")).await.unwrap().unwrap());
        assert!(claim_item(&p, &x.id, "server", 100).await.unwrap());
        assert!(claim_item(&p, &y.id, "小明", 100).await.unwrap());
        assert_eq!(release_claims_by(&p, "server", 101).await.unwrap(), 1);
        let rx = list_items(&p, "a", None).await.unwrap();
        let (rx_, ry_) = (rx.iter().find(|i| i.id == x.id).unwrap(), rx.iter().find(|i| i.id == y.id).unwrap());
        assert_eq!((rx_.status.as_str(), rx_.claimed_by.as_deref()), (QUEUED, None));
        assert_eq!((ry_.status.as_str(), ry_.claimed_by.as_deref()), (RUNNING, Some("小明")));
    }

    #[tokio::test]
    async fn legacy_data_is_adopted_by_a_project_without_touching_the_projects_own_rows() {
        let p = pool().await;
        let mk = |project: &'static str, mid: &'static str| NewItem { project_id: project, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "s", body: "b", message_id: mid, status: PENDING };
        insert_item(&p, mk("", "old1")).await.unwrap();
        insert_item(&p, mk("", "old2")).await.unwrap();
        insert_item(&p, mk("other", "o1")).await.unwrap();
        let s = Sender { address: "old@corp.com".into(), level: Level::External, skip_auth: false };
        upsert_sender(&p, "", &s).await.unwrap();
        bump_dropped(&p, "", "not_allowed").await.unwrap();
        assert_eq!(project_counts(&p).await.unwrap().iter().find(|c| c.0.is_empty()).unwrap().2, 2);

        assert_eq!(adopt_legacy(&p, "proj").await.unwrap(), 2);
        assert_eq!(list_items(&p, "proj", None).await.unwrap().len(), 2);
        assert!(list_items(&p, "", None).await.unwrap().is_empty());
        assert_eq!(list_items(&p, "other", None).await.unwrap().len(), 1, "別的專案的題目不動");
        assert_eq!(list_senders(&p, "proj").await.unwrap(), vec![s]);
        assert!(list_senders(&p, "").await.unwrap().is_empty());
        assert_eq!(dropped_counts(&p, "proj").await.unwrap(), vec![("not_allowed".to_string(), 1)]);
    }

    #[tokio::test]
    async fn only_unassigned_items_can_be_assigned_to_a_project() {
        let p = pool().await;
        let mk = |project: &'static str, mid: &'static str| NewItem { project_id: project, id: None, source: "email", sender: "a@corp.com", level: Level::Internal, subject: "s", body: "b", message_id: mid, status: PENDING };
        let old = insert_item(&p, mk("", "m1")).await.unwrap().unwrap();
        let owned = insert_item(&p, mk("a", "m2")).await.unwrap().unwrap();
        assert!(assign_item(&p, &old.id, "b").await.unwrap());
        assert!(!assign_item(&p, &owned.id, "b").await.unwrap(), "已歸屬的不可被搬走");
        assert_eq!(get_item(&p, &old.id).await.unwrap().unwrap().project_id, "b");
        assert_eq!(get_item(&p, &owned.id).await.unwrap().unwrap().project_id, "a");
    }

    #[tokio::test]
    async fn sender_labels_are_cleaned_scoped_to_a_project_cleared_by_blank_and_removed_with_the_sender() {
        let p = pool().await;
        let a = "line:Cb345e5d492c48c02a3eaa279924c52d2";
        upsert_sender(&p, "p1", &crate::rules::Sender { address: a.into(), level: crate::rules::Level::External, skip_auth: false }).await.unwrap();
        set_sender_label(&p, "p1", a, "  範例科技\n客服群 ").await.unwrap();
        assert_eq!(sender_label(&p, "p1", a).await.unwrap().as_deref(), Some("範例科技客服群"));
        assert_eq!(sender_label(&p, "p1", &a.to_uppercase()).await.unwrap().as_deref(), Some("範例科技客服群"), "地址大小寫不影響");
        assert_eq!(sender_label(&p, "p2", a).await.unwrap(), None, "專案之間互不相干");
        assert_eq!(sender_labels(&p, "p1").await.unwrap().len(), 1);
        set_sender_label(&p, "p1", a, "改名").await.unwrap();
        assert_eq!(sender_label(&p, "p1", a).await.unwrap().as_deref(), Some("改名"));
        assert_eq!(clean_label(&"長".repeat(100)).chars().count(), 60);
        set_sender_label(&p, "p1", a, "   ").await.unwrap();
        assert_eq!(sender_label(&p, "p1", a).await.unwrap(), None);
        set_sender_label(&p, "p1", a, "又設回來").await.unwrap();
        assert!(delete_sender(&p, "p1", a).await.unwrap());
        assert_eq!(sender_label(&p, "p1", a).await.unwrap(), None, "移除白名單項目時備註一併刪除");
    }
}
