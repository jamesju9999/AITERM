//! 全新系統：整台 server 一份的設定、「待完成的新專案」資料表，以及資料夾名稱與測試指令的判斷。
//! 規格：`docs/superpowers/specs/2026-12-30-factory-new-systems-design.md`。建立程式庫與團隊在 server。
use crate::order_store::{self, NewOrder};
use crate::orders::{Order, ACTIVE, QUEUED};
use crate::store;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

/// 投件指紋與投件口狀況用這個代替專案 id。
pub const INBOX: &str = "";
/// 第一張工單還沒完成的新系統最多幾個。
pub const MAX_OPEN: i64 = 5;
const KEY: &str = "new_projects";
const MAX_COMMAND: usize = 200;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 新程式庫放在哪個資料夾底下（server 的絕對路徑）；空白＝這個功能關閉。
    pub repo_root: String,
    /// 新專案投件資料夾；空白＝只能從審核台建立。
    pub drop_dir: String,
    /// 新專案的審核人（成員 id）；也可以從審核台建立新系統。
    pub reviewers: Vec<String>,
}

impl Settings {
    pub fn on(&self) -> bool {
        !self.repo_root.is_empty()
    }
    pub fn can_create(&self, member_id: &str, is_admin: bool) -> bool {
        self.on() && (is_admin || self.reviewers.iter().any(|r| r == member_id))
    }
}

pub async fn settings(pool: &SqlitePool) -> Settings {
    store::get_setting(pool, KEY).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub async fn save_settings(pool: &SqlitePool, s: &Settings) -> Result<(), sqlx::Error> {
    store::set_setting(pool, KEY, &serde_json::to_string(s).unwrap_or_default()).await
}

/// 正在建的暫存程式庫：先記下來才建資料夾，之後只清有記錄的，不去猜哪些是自己的（別台 server 可能用同一個位置）。
const TMP_KEY: &str = "new_projects_tmp";

pub async fn set_tmp(pool: &SqlitePool, dir: &str) -> Result<(), sqlx::Error> {
    store::set_setting(pool, TMP_KEY, dir).await
}

pub async fn tmp(pool: &SqlitePool) -> Result<Option<String>, sqlx::Error> {
    Ok(store::get_setting(pool, TMP_KEY).await?.filter(|s| !s.is_empty()))
}

pub const TABLE: &str = "CREATE TABLE IF NOT EXISTS board_new_projects (
    project_id TEXT PRIMARY KEY NOT NULL, order_id TEXT NOT NULL, name TEXT NOT NULL, tmp_dir TEXT NOT NULL, work_dir TEXT,
    created_at INTEGER NOT NULL, ready INTEGER NOT NULL DEFAULT 0)";

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Making {
    pub project_id: String,
    pub order_id: String,
    pub name: String,
    /// 程式庫先建在這裡，之後才改成正式的名稱。
    pub tmp_dir: String,
    pub work_dir: Option<String>,
}

/// 工單、投件指紋、待完成的新專案同一筆交易寫入：中斷在前面就當沒發生，中斷在後面就接著做完。
pub async fn create(pool: &SqlitePool, m: &Making, requirement: &str, by: &str, by_id: &str, drop: Option<(&str, &str)>) -> Result<Order, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO board_new_projects (project_id, order_id, name, tmp_dir, created_at) VALUES (?,?,?,?,CAST(strftime('%s','now') AS INTEGER))").bind(&m.project_id).bind(&m.order_id).bind(&m.name).bind(&m.tmp_dir).execute(&mut *tx).await?;
    // 不管專案設定如何，全新系統的規格一定要先給人看過。
    let new = NewOrder { project_id: &m.project_id, title: &m.name, requirement, spec_gate: true, created_by: by, created_by_id: by_id };
    let o = order_store::insert(&mut tx, &m.order_id, new, drop.map(|(name, stamp)| (INBOX, name, stamp))).await?;
    tx.commit().await?;
    Ok(o)
}

pub async fn unfinished(pool: &SqlitePool) -> Result<Vec<Making>, sqlx::Error> {
    sqlx::query_as("SELECT project_id, order_id, name, tmp_dir, work_dir FROM board_new_projects WHERE ready = 0 ORDER BY created_at, project_id").fetch_all(pool).await
}

pub async fn set_work_dir(pool: &SqlitePool, pid: &str, dir: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_new_projects SET work_dir = ? WHERE project_id = ?").bind(dir).bind(pid).execute(pool).await.map(|_| ())
}

pub async fn set_ready(pool: &SqlitePool, pid: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_new_projects SET ready = 1 WHERE project_id = ?").bind(pid).execute(pool).await.map(|_| ())
}

/// 第一張工單還在排隊或進行中的新系統（專案可能已經被刪除，由呼叫端排除）。
pub async fn open_projects(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT n.project_id FROM board_new_projects n JOIN board_orders o ON o.id = n.order_id WHERE o.status IN (?, ?)").bind(QUEUED).bind(ACTIVE).fetch_all(pool).await
}

/// 這張是不是全新系統的第一張工單。
pub async fn is_first_order(pool: &SqlitePool, order_id: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM board_new_projects WHERE order_id = ?").bind(order_id).fetch_one(pool).await? > 0)
}

/// 附在需求後面，交給每一個處理這張工單的 AI。
pub const BRIEF: &str = "【這是全新的系統】\n\
程式庫目前只有 README.md 與 .gitignore，沒有任何既有程式，要從頭建立。規格除了一般內容，還要寫明：\n\
- 技術選擇與理由。需求有指定就照需求；沒有指定就選簡單、常見、維護容易的，不要多加用不到的東西。\n\
- 資料夾結構，以及怎麼安裝、啟動與測試（之後要寫進 README.md）。\n\
- 第一個任務一定是建立專案骨架和第一個能通過的自動測試，讓測試指令能執行；其他任務都要等它完成。\n\
- 單獨一行寫出整個專案的測試指令，格式完全照這樣：測試指令：`指令`\n\
  這是一行指令，在專案根目錄、全新取出的程式碼上直接執行就能完成（要先裝相依套件的話，包進同一個指令，例如 package.json 的 script），不會停下來等輸入，也不會一直執行不結束。只能用英數字與符號，200 字以內。審核人核准規格後，server 會用它檢查每一次的成果。";

pub fn requirement(text: &str) -> String {
    format!("{}\n\n{BRIEF}", text.trim())
}

/// 規格裡提議的測試指令；沒有寫、寫了不只一種或內容可疑都回 `None`。
/// 只收看得見的 ASCII：審核人看到的就是會執行的，不能藏看不見或會改變顯示順序的字元。
pub fn test_command(spec: &str) -> Option<String> {
    let mut found: Vec<&str> = spec
        .lines()
        .filter_map(|l| {
            let l = l.trim_start_matches(|c: char| c.is_whitespace() || "-*#>".contains(c));
            let rest = l.strip_prefix("測試指令")?.trim_start_matches(|c: char| c == '*' || c.is_whitespace());
            let rest = rest.strip_prefix(['：', ':'])?.trim_start_matches(|c: char| c == '*' || c.is_whitespace());
            rest.strip_prefix('`')?.split_once('`').map(|(c, _)| c.trim())
        })
        .collect();
    found.dedup();
    match found[..] {
        [c] if !c.is_empty() && c.len() <= MAX_COMMAND && c.chars().all(|x| x == ' ' || x.is_ascii_graphic()) => Some(c.to_string()),
        _ => None,
    }
}

/// 專案名稱變成三個平台都能用的資料夾名稱。
pub fn safe_folder(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).collect();
    let mut end = s.len().min(120);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let s = s[..end].trim_start_matches(['.', '-', ' ']).trim_end_matches(['.', ' ']);
    let base = s.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = |p: &str| base.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit()));
    if s.is_empty() {
        "project".into()
    } else if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        format!("_{s}")
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> SqlitePool {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        crate::board_store::init_schema(&p).await.unwrap();
        p
    }
    fn making(n: &str) -> Making {
        Making { project_id: format!("p{n}"), order_id: format!("o{n}"), name: format!("系統{n}"), tmp_dir: "/r/t".into(), work_dir: None }
    }

    #[test]
    fn the_test_command_is_exactly_what_the_reviewer_can_see() {
        for line in ["測試指令：`npm test`", "- **測試指令**：`npm test`", "**測試指令：** `npm test`", "### 測試指令: `npm test`（含安裝）"] {
            assert_eq!(test_command(&format!("# 規格\n\n{line}\n結尾")).as_deref(), Some("npm test"), "{line}");
        }
        assert_eq!(test_command("測試指令：`npm test`\n…\n測試指令：`npm test`").as_deref(), Some("npm test"), "重複同一個沒關係");
        for bad in ["", "測試指令：npm test", "測試指令：``", "執行測試指令：`npm test`", "測試指令：`npm test`\n測試指令：`rm -rf x`", "測試指令：`npm test\u{202e}`", "測試指令：`npm　test`"] {
            assert_eq!(test_command(bad), None, "{bad}");
        }
        assert_eq!(test_command(&format!("測試指令：`{}`", "a".repeat(201))), None);
        assert_eq!(test_command(BRIEF), None, "說明本身不能被當成指令");
    }

    #[test]
    fn folder_names_work_everywhere() {
        for (name, want) in [("請假系統", "請假系統"), ("A/B: 比較?", "A-B- 比較-"), ("..隱藏", "隱藏"), ("結尾. ", "結尾"), ("con", "_con"), ("COM1.x", "_COM1.x"), ("console", "console"), ("///", "project"), ("--help", "help")] {
            assert_eq!(safe_folder(name), want);
        }
        assert!(safe_folder(&"長".repeat(80)).len() <= 120);
    }

    #[tokio::test]
    async fn the_order_and_the_project_to_finish_are_written_together() {
        let p = pool().await;
        let o = create(&p, &making("1"), "r", "投件資料夾", "", Some(("a.md", "s"))).await.unwrap();
        assert!(o.spec_gate && o.project_id == "p1");
        assert_eq!(order_store::drop_taken(&p, INBOX, "a.md").await.unwrap().as_deref(), Some("s"));
        assert_eq!(order_store::drop_taken(&p, "p1", "a.md").await.unwrap(), None);
        // 同一份投件不會開第二次，而且不留下半套。
        assert!(create(&p, &making("2"), "r", "x", "", Some(("a.md", "s"))).await.is_err());
        assert_eq!(unfinished(&p).await.unwrap(), [making("1")]);
        assert_eq!(open_projects(&p).await.unwrap(), ["p1"]);
        assert!(is_first_order(&p, "o1").await.unwrap() && !is_first_order(&p, "o2").await.unwrap());
        set_ready(&p, "p1").await.unwrap();
        order_store::cancel(&p, "o1").await.unwrap();
        assert!(unfinished(&p).await.unwrap().is_empty() && open_projects(&p).await.unwrap().is_empty());
    }

    #[test]
    fn only_admins_and_chosen_reviewers_may_create_and_only_when_it_is_on() {
        let s = Settings { repo_root: "/r".into(), reviewers: vec!["a".into()], ..Default::default() };
        assert!(s.can_create("a", false) && s.can_create("x", true) && !s.can_create("x", false));
        assert!(!Settings { reviewers: vec!["a".into()], ..Default::default() }.can_create("a", true));
    }
}
