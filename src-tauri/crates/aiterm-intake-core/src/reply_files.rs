//! 回覆要附的圖片與檔案（目前只有 Teams 用）。與收到的附件（`intake_attachments`）分開存：
//! 收到的附件會列給 AI 看，回覆附件不該混進去。純資料層，不碰網路。
use crate::attach;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};

pub const AI: &str = "ai";
pub const STAFF: &str = "staff";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct ReplyFile {
    pub id: String,
    pub item_id: String,
    /// `ai`＝AI 提議；`staff`＝人員加的。
    pub origin: String,
    /// 來源符合自動寄出的條件（見 `reply_attach::collect`）。
    pub trusted: bool,
    pub display_name: String,
    pub path: String,
    pub mime: String,
    pub size: i64,
    /// 有值＝AI 想附但被擋下，內容是原因；這種列沒有檔案，寄送時略過。
    pub rejected: Option<String>,
    pub sent_at: Option<i64>,
    /// 已上傳到頻道 SharePoint 的連結。
    pub web_url: Option<String>,
}

impl ReplyFile {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }
    pub fn as_attachment(&self) -> crate::store::AttachmentRow {
        crate::store::AttachmentRow { id: self.id.clone(), item_id: self.item_id.clone(), filename: self.display_name.clone(), path: self.path.clone(), mime: self.mime.clone(), size: self.size }
    }
}

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS intake_reply_files (
            id TEXT PRIMARY KEY NOT NULL,
            item_id TEXT NOT NULL,
            origin TEXT NOT NULL,
            trusted INTEGER NOT NULL DEFAULT 0,
            display_name TEXT NOT NULL,
            path TEXT NOT NULL DEFAULT '',
            mime TEXT NOT NULL DEFAULT '',
            size INTEGER NOT NULL DEFAULT 0,
            rejected TEXT,
            sent_at INTEGER,
            web_url TEXT
        )",
        "CREATE INDEX IF NOT EXISTS idx_intake_reply_files_item ON intake_reply_files(item_id)",
        // 文字已送出、圖片還沒送完時記下送過的文字，重試才不會重複送。
        "CREATE TABLE IF NOT EXISTS teams_send_progress (item_id TEXT PRIMARY KEY NOT NULL, text TEXT NOT NULL)",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    Ok(())
}

pub async fn list(pool: &SqlitePool, item_id: &str) -> Result<Vec<ReplyFile>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_reply_files WHERE item_id = ? ORDER BY rowid").bind(item_id).fetch_all(pool).await
}

pub async fn get(pool: &SqlitePool, id: &str) -> Result<Option<ReplyFile>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM intake_reply_files WHERE id = ?").bind(id).fetch_optional(pool).await
}

/// 顯示與上傳用的檔名：只取最後一段、去掉控制字元，保留中文；最長 120 字（保住副檔名）。
pub fn clean_name(name: &str) -> String {
    let base: String = name.rsplit(['/', '\\']).next().unwrap_or("").chars().filter(|c| !c.is_control()).collect();
    let base = base.trim().trim_matches('.').trim();
    if base.is_empty() {
        return "file".into();
    }
    if base.chars().count() <= 120 {
        return base.into();
    }
    match attach::safe_ext(base) {
        Some(e) => format!("{}.{e}", base.chars().take(119 - e.len()).collect::<String>()),
        None => base.chars().take(120).collect(),
    }
}

fn dir(root: &Path, item_id: &str) -> PathBuf {
    root.join(item_id).join("reply")
}

/// 存一個檔案（複製進題目的附件資料夾）。空檔、超過單檔／個數／總量上限回 `Err`（可直接顯示的原因）。
pub async fn add(pool: &SqlitePool, root: &Path, item_id: &str, origin: &str, trusted: bool, name: &str, bytes: &[u8]) -> Result<ReplyFile, String> {
    if bytes.is_empty() {
        return Err("檔案是空的".into());
    }
    if bytes.len() > attach::MAX_BYTES {
        return Err(format!("單一檔案不能超過 {} MB", attach::MAX_BYTES / 1024 / 1024));
    }
    let have: Vec<ReplyFile> = list(pool, item_id).await.map_err(|e| e.to_string())?.into_iter().filter(|f| f.rejected.is_none()).collect();
    if have.len() >= attach::MAX_FILES {
        return Err(format!("最多附 {} 個檔案", attach::MAX_FILES));
    }
    if have.iter().map(|f| f.size as usize).sum::<usize>() + bytes.len() > attach::MAX_TOTAL_BYTES {
        return Err(format!("附件合計不能超過 {} MB", attach::MAX_TOTAL_BYTES / 1024 / 1024));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let name = clean_name(name);
    let mime = match attach::sniff(bytes) {
        Some((m, _)) => m,
        None if attach::looks_like_text(bytes) => "text/plain",
        None => "application/octet-stream",
    };
    let d = dir(root, item_id);
    let path = d.join(format!("{id}.{}", attach::safe_ext(&name).unwrap_or_else(|| "bin".into())));
    // 在專跑阻塞工作的執行緒寫檔（最大 20 MB），不卡住同時在處理其他請求的執行緒。
    let (d2, p2, data) = (d.clone(), path.clone(), bytes.to_vec());
    tokio::task::spawn_blocking(move || std::fs::create_dir_all(&d2).and_then(|_| std::fs::write(&p2, data)))
        .await
        .map_err(|e| format!("無法儲存檔案：{e}"))?
        .map_err(|e| format!("無法儲存檔案：{e}"))?;
    let f = ReplyFile { id, item_id: item_id.into(), origin: origin.into(), trusted, display_name: name, path: path.to_string_lossy().into_owned(), mime: mime.into(), size: bytes.len() as i64, rejected: None, sent_at: None, web_url: None };
    if let Err(e) = insert(pool, &f).await {
        let _ = std::fs::remove_file(&path);
        return Err(e.to_string());
    }
    Ok(f)
}

/// 畫面要的整份資料。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    /// 這題能不能帶附件（目前只有 Teams）；舊版 server 沒有這個功能時桌面回 false。
    pub supported: bool,
    /// Teams 私訊：只能附圖片。
    pub personal: bool,
    /// 這題只能附圖片（Teams 私訊、LINE）。
    #[serde(default)]
    pub images_only: bool,
    #[serde(default)]
    pub max_files: usize,
    pub files: Vec<ReplyFile>,
}

pub async fn view(pool: &SqlitePool, item: &crate::store::IntakeItem) -> Result<View, sqlx::Error> {
    let Some(caps) = crate::reply_attach::caps(&item.source) else { return Ok(View::default()) };
    let personal = item.source == "teams" && crate::teams_store::get_conv(pool, &item.id).await?.is_some_and(|c| c.channel_id.is_none());
    Ok(View { supported: true, personal, images_only: personal || caps.images_only, max_files: caps.max_files, files: list(pool, &item.id).await? })
}

/// 人員在草稿上加檔案（桌面與 server 共用的檢查）。
pub async fn add_staff(pool: &SqlitePool, root: &Path, item_id: &str, name: &str, bytes: &[u8]) -> Result<ReplyFile, String> {
    let item = crate::store::get_item(pool, item_id).await.map_err(|e| e.to_string())?.ok_or("找不到項目")?;
    let v = view(pool, &item).await.map_err(|e| e.to_string())?;
    if !v.supported {
        return Err("這個管道的回覆不能帶附件".into());
    }
    if item.status != crate::store::DRAFT {
        return Err("只有草稿可以加附件".into());
    }
    if is_sending(pool, item_id).await {
        return Err("這題正在寄送中，不能加附件".into());
    }
    check_new(&item, &v, bytes)?;
    add(pool, root, item_id, STAFF, true, name, bytes).await
}

/// 這個管道收不收這個檔案（格式與數量）。
pub fn check_new(item: &crate::store::IntakeItem, v: &View, bytes: &[u8]) -> Result<(), String> {
    if v.images_only && attach::sniff(bytes).is_none() {
        let who = if item.source == "teams" { "Teams 私訊目前" } else { "LINE 回覆" };
        return Err(format!("{who}只能附圖片（PNG／JPEG／GIF／WebP）"));
    }
    if v.files.iter().filter(|f| f.rejected.is_none()).count() >= v.max_files {
        return Err(format!("最多附 {} 個檔案", v.max_files));
    }
    Ok(())
}

/// 正在寄送（Teams 的寄送鎖，或 LINE outbox 已被認領）：附件清單已經定下來。
async fn is_sending(pool: &SqlitePool, item_id: &str) -> bool {
    crate::teams_server::is_sending(pool, item_id) || crate::line_store::outbox_get(pool, item_id).await.ok().flatten().is_some_and(|r| r.state == "sending")
}

/// 人員從草稿移除檔案（或清掉「被擋下」的提示）。
pub async fn remove_staff(pool: &SqlitePool, id: &str) -> Result<bool, String> {
    let Some(f) = get(pool, id).await.map_err(|e| e.to_string())? else { return Ok(false) };
    let item = crate::store::get_item(pool, &f.item_id).await.map_err(|e| e.to_string())?;
    if item.is_some_and(|i| i.status != crate::store::DRAFT) {
        return Err("只有草稿可以移除附件".into());
    }
    if is_sending(pool, &f.item_id).await {
        return Err("這題正在寄送中，不能移除附件".into());
    }
    if !delete(pool, id).await.map_err(|e| e.to_string())? {
        return Err("這個檔案已經送出，不能移除".into());
    }
    Ok(true)
}

/// 記下 AI 想附、但被擋下的檔案與原因（畫面要告訴人員）。
pub async fn add_rejected(pool: &SqlitePool, item_id: &str, name: &str, reason: &str) -> Result<String, sqlx::Error> {
    let f = ReplyFile {
        id: uuid::Uuid::new_v4().to_string(), item_id: item_id.into(), origin: AI.into(), trusted: false, display_name: clean_name(name), path: String::new(), mime: String::new(), size: 0,
        rejected: Some(reason.chars().take(200).collect()), sent_at: None, web_url: None,
    };
    insert(pool, &f).await.map(|_| f.id)
}

async fn insert(pool: &SqlitePool, f: &ReplyFile) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO intake_reply_files (id, item_id, origin, trusted, display_name, path, mime, size, rejected) VALUES (?,?,?,?,?,?,?,?,?)")
        .bind(&f.id).bind(&f.item_id).bind(&f.origin).bind(f.trusted).bind(&f.display_name).bind(&f.path).bind(&f.mime).bind(f.size).bind(&f.rejected)
        .execute(pool).await?;
    Ok(())
}

/// 刪一個還沒送出的檔案。已送出的不能刪（對方已經收到，紀錄要留著）。
pub async fn delete(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let Some(f) = get(pool, id).await? else { return Ok(false) };
    let r = sqlx::query("DELETE FROM intake_reply_files WHERE id = ? AND sent_at IS NULL").bind(id).execute(pool).await?;
    if r.rows_affected() == 0 {
        return Ok(false);
    }
    if !f.path.is_empty() {
        let _ = std::fs::remove_file(&f.path);
    }
    // 等待送出的 LINE 回覆若含這張圖，網址失效後就不會再送。
    crate::line_public::revoke_file(pool, id).await?;
    Ok(true)
}

/// 重新處理一題時：清掉上一輪 AI 提議（含被擋下的），人員加的與已送出的保留。
pub async fn clear_ai(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    for f in list(pool, item_id).await?.into_iter().filter(|f| f.origin == AI) {
        delete(pool, &f.id).await?;
    }
    Ok(())
}

/// 題目刪除時的資料列；檔案由 `attach::remove_dir` 一併清掉。
pub async fn delete_item(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM intake_reply_files WHERE item_id = ?").bind(item_id).execute(pool).await?;
    sqlx::query("DELETE FROM teams_send_progress WHERE item_id = ?").bind(item_id).execute(pool).await?;
    Ok(())
}

pub async fn set_url(pool: &SqlitePool, id: &str, url: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE intake_reply_files SET web_url = ? WHERE id = ?").bind(url).bind(id).execute(pool).await?;
    Ok(())
}

pub async fn mark_sent(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE intake_reply_files SET sent_at = ? WHERE id = ?").bind(chrono::Utc::now().timestamp()).bind(id).execute(pool).await?;
    Ok(())
}

/// 上次寄送中途失敗時已經送出去的文字；沒有就 `None`。
pub async fn sent_text(pool: &SqlitePool, item_id: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT text FROM teams_send_progress WHERE item_id = ?").bind(item_id).fetch_optional(pool).await
}

pub async fn set_sent_text(pool: &SqlitePool, item_id: &str, text: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO teams_send_progress (item_id, text) VALUES (?, ?) ON CONFLICT(item_id) DO UPDATE SET text = excluded.text").bind(item_id).bind(text).execute(pool).await?;
    Ok(())
}

pub async fn clear_sent_text(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM teams_send_progress WHERE item_id = ?").bind(item_id).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> SqlitePool {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        p
    }

    #[tokio::test]
    async fn a_file_keeps_its_chinese_name_but_is_stored_under_a_name_we_made() {
        let (p, d) = (pool().await, tempfile::tempdir().unwrap());
        let f = add(&p, d.path(), "i1", STAFF, true, "../../報表 2026.csv", b"a,b\n").await.unwrap();
        assert_eq!((f.display_name.as_str(), f.mime.as_str()), ("報表 2026.csv", "text/plain"));
        assert!(Path::new(&f.path).starts_with(d.path().join("i1").join("reply")), "{}", f.path);
        assert_eq!(std::fs::read(&f.path).unwrap(), b"a,b\n");
        assert_eq!(list(&p, "i1").await.unwrap(), vec![f]);
    }

    #[tokio::test]
    async fn count_size_and_total_limits_are_enforced() {
        let (p, d) = (pool().await, tempfile::tempdir().unwrap());
        assert!(add(&p, d.path(), "a", STAFF, true, "x", b"").await.unwrap_err().contains("空的"));
        assert!(add(&p, d.path(), "a", STAFF, true, "x", &vec![0; attach::MAX_BYTES + 1]).await.unwrap_err().contains("20 MB"));
        add_rejected(&p, "a", "secret.env", "機密").await.unwrap();
        for i in 0..attach::MAX_FILES {
            add(&p, d.path(), "a", STAFF, true, &format!("{i}.txt"), b"x").await.unwrap();
        }
        assert!(add(&p, d.path(), "a", STAFF, true, "more.txt", b"x").await.unwrap_err().contains("最多"), "被擋下的不占名額，但第 11 個要擋");
        let big = vec![1u8; attach::MAX_BYTES];
        for _ in 0..3 {
            add(&p, d.path(), "b", STAFF, true, "b.bin", &big).await.unwrap();
        }
        assert!(add(&p, d.path(), "b", STAFF, true, "b.bin", b"x").await.unwrap_err().contains("合計"));
    }

    #[tokio::test]
    async fn clearing_the_ai_round_keeps_staff_files_and_sent_ones() {
        let (p, d) = (pool().await, tempfile::tempdir().unwrap());
        let ai = add(&p, d.path(), "i", AI, true, "a.txt", b"a").await.unwrap();
        let sent = add(&p, d.path(), "i", AI, true, "s.txt", b"s").await.unwrap();
        let staff = add(&p, d.path(), "i", STAFF, true, "b.txt", b"b").await.unwrap();
        add_rejected(&p, "i", "c", "r").await.unwrap();
        mark_sent(&p, &sent.id).await.unwrap();
        clear_ai(&p, "i").await.unwrap();
        let left: Vec<String> = list(&p, "i").await.unwrap().into_iter().map(|f| f.id).collect();
        assert_eq!(left, vec![sent.id.clone(), staff.id]);
        assert!(!Path::new(&ai.path).exists());
        assert!(!delete(&p, &sent.id).await.unwrap(), "已送出的不能刪");
    }

    #[tokio::test]
    async fn deleting_the_item_removes_its_reply_files_and_progress() {
        use crate::store::{insert_item, NewItem, DRAFT};
        let (p, d) = (pool().await, tempfile::tempdir().unwrap());
        insert_item(&p, NewItem { project_id: "p", id: Some("i"), source: "teams", sender: "teams:a", level: crate::rules::Level::Internal, subject: "s", body: "b", message_id: "m", status: DRAFT }).await.unwrap();
        add(&p, d.path(), "i", STAFF, true, "b.txt", b"b").await.unwrap();
        set_sent_text(&p, "i", "t").await.unwrap();
        assert!(crate::store::delete_item(&p, "i").await.unwrap());
        assert!(list(&p, "i").await.unwrap().is_empty());
        assert_eq!(sent_text(&p, "i").await.unwrap(), None);
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("C:\\x\\報告\n.pdf"), "報告.pdf");
        assert_eq!(clean_name(".."), "file");
        let long = clean_name(&format!("{}.xlsx", "長".repeat(300)));
        assert!(long.chars().count() <= 120 && long.ends_with(".xlsx"), "{long}");
    }
}
