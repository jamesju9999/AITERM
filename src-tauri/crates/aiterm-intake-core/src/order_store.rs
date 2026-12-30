//! 工單的資料：工單本體、審核記錄與專案設定。判斷邏輯在 `orders`，這裡只讀寫資料庫。
use crate::board_store::{self as bs, BoardCard, DONE, PLANNING, QUEUED, RUNNING};
use crate::orders::{Decision, Order, OrderSettings, ACTIVE, CANCELLED, QUEUED as WAITING};
use crate::store;
use sqlx::SqlitePool;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// 進行中工單的卡片由流程管理：封存、刪除、移動或改指派都會讓流程對不上，一律擋下。
pub const LOCKED: &str = "這張卡片屬於進行中的工單，請在工單上操作";

pub async fn init_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for sql in [
        "CREATE TABLE IF NOT EXISTS board_orders (
            id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, title TEXT NOT NULL, requirement TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'queued', sort_order REAL NOT NULL DEFAULT 0, spec_gate INTEGER NOT NULL DEFAULT 1,
            target_branch TEXT, base_sha TEXT, integrated_sha TEXT, integrated_main_sha TEXT, merged_sha TEXT,
            fix_rounds INTEGER NOT NULL DEFAULT 0, attention TEXT, cleaned INTEGER NOT NULL DEFAULT 0,
            created_by TEXT NOT NULL DEFAULT '', created_by_id TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, started_at INTEGER, finished_at INTEGER)",
        "CREATE INDEX IF NOT EXISTS board_orders_project ON board_orders(project_id, status)",
        "CREATE TABLE IF NOT EXISTS board_order_decisions (
            id INTEGER PRIMARY KEY AUTOINCREMENT, order_id TEXT NOT NULL, gate TEXT NOT NULL, sha TEXT NOT NULL, decision TEXT NOT NULL,
            reason TEXT NOT NULL DEFAULT '', decided_by TEXT NOT NULL, decided_at INTEGER NOT NULL, consumed INTEGER NOT NULL DEFAULT 0)",
        "CREATE INDEX IF NOT EXISTS board_order_decisions_order ON board_order_decisions(order_id)",
        "CREATE INDEX IF NOT EXISTS board_cards_order ON board_cards(order_id)",
        // 已經開成工單、但原檔還沒移走的投件；移走後就刪掉。
        "CREATE TABLE IF NOT EXISTS board_order_drops (project_id TEXT NOT NULL, name TEXT NOT NULL, stamp TEXT NOT NULL, order_id TEXT NOT NULL, PRIMARY KEY (project_id, name))",
        crate::new_projects::TABLE,
    ] {
        sqlx::query(sql).execute(pool).await?;
    }
    Ok(())
}

// ---- 設定 ----

fn key(pid: &str) -> String {
    format!("orders:{pid}")
}

pub async fn settings(pool: &SqlitePool, pid: &str) -> OrderSettings {
    store::get_setting(pool, &key(pid)).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub async fn save_settings(pool: &SqlitePool, pid: &str, s: &OrderSettings) -> Result<(), sqlx::Error> {
    store::set_setting(pool, &key(pid), &serde_json::to_string(s).unwrap_or_default()).await
}

// ---- 工單 ----

pub struct NewOrder<'a> {
    pub project_id: &'a str,
    pub title: &'a str,
    pub requirement: &'a str,
    pub spec_gate: bool,
    pub created_by: &'a str,
    pub created_by_id: &'a str,
}

pub async fn create(pool: &SqlitePool, n: NewOrder<'_>) -> Result<Order, sqlx::Error> {
    create_as(pool, &uuid::Uuid::new_v4().to_string(), n, None).await
}

/// 用事先決定的 id 建立（文件已經放在這個 id 的資料夾）。`drop` 是投件的名稱與指紋，和工單同一筆交易寫入：
/// 之後不管在哪一步中斷，同一份投件都不會開第二張。
pub async fn create_as(pool: &SqlitePool, id: &str, n: NewOrder<'_>, drop: Option<(&str, &str)>) -> Result<Order, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let inbox = n.project_id;
    // 在交易裡讀回來：提交之後就不能再失敗，否則呼叫端會以為沒建成而刪掉文件。
    let o = insert(&mut tx, id, n, drop.map(|(name, stamp)| (inbox, name, stamp))).await?;
    tx.commit().await?;
    Ok(o)
}

/// 在呼叫端的交易裡寫入工單。`drop` 是投件口（通常是專案 id）、名稱與指紋。
pub(crate) async fn insert(tx: &mut sqlx::SqliteConnection, id: &str, n: NewOrder<'_>, drop: Option<(&str, &str, &str)>) -> Result<Order, sqlx::Error> {
    if let Some((inbox, name, stamp)) = drop {
        sqlx::query("INSERT INTO board_order_drops (project_id, name, stamp, order_id) VALUES (?,?,?,?)").bind(inbox).bind(name).bind(stamp).bind(id).execute(&mut *tx).await?;
    }
    sqlx::query(
        "INSERT INTO board_orders (id, project_id, title, requirement, sort_order, spec_gate, created_by, created_by_id, created_at)
         VALUES (?,?,?,?,(SELECT COALESCE(MAX(sort_order), 0) + 1 FROM board_orders WHERE project_id = ?),?,?,?,?)",
    )
    .bind(id).bind(n.project_id).bind(n.title.trim()).bind(n.requirement.trim()).bind(n.project_id).bind(n.spec_gate).bind(n.created_by).bind(n.created_by_id).bind(now())
    .execute(&mut *tx).await?;
    sqlx::query_as("SELECT * FROM board_orders WHERE id = ?").bind(id).fetch_one(&mut *tx).await
}

/// 這個名稱的投件已經開過工單、只剩原檔還沒移走：回傳當時的指紋。
pub async fn drop_taken(pool: &SqlitePool, pid: &str, name: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT stamp FROM board_order_drops WHERE project_id = ? AND name = ?").bind(pid).bind(name).fetch_optional(pool).await
}

/// 原檔已經不在資料夾裡的記錄都可以忘掉：之後同名、同內容再投一次，是新的工單。
pub async fn keep_drops(pool: &SqlitePool, pid: &str, present: &[&str]) -> Result<(), sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM board_order_drops WHERE project_id = ?").bind(pid).fetch_all(pool).await?;
    for n in names.iter().filter(|n| !present.contains(&n.as_str())) {
        forget_drop(pool, pid, n).await?;
    }
    Ok(())
}

pub async fn forget_drop(pool: &SqlitePool, pid: &str, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM board_order_drops WHERE project_id = ? AND name = ?").bind(pid).bind(name).execute(pool).await.map(|_| ())
}

pub async fn get(pool: &SqlitePool, id: &str) -> Result<Option<Order>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM board_orders WHERE id = ?").bind(id).fetch_optional(pool).await
}

/// 專案的工單：排隊順序。
pub async fn list(pool: &SqlitePool, pid: &str) -> Result<Vec<Order>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM board_orders WHERE project_id = ? ORDER BY sort_order, created_at, id").bind(pid).fetch_all(pool).await
}

/// 還沒結束的，加上最近結束的 `ended` 張。
pub async fn open_and_recent(pool: &SqlitePool, pid: &str, ended: i64) -> Result<Vec<Order>, sqlx::Error> {
    let mut v: Vec<Order> = sqlx::query_as("SELECT * FROM board_orders WHERE project_id = ? AND finished_at IS NULL ORDER BY sort_order, created_at, id").bind(pid).fetch_all(pool).await?;
    v.extend(sqlx::query_as::<_, Order>("SELECT * FROM board_orders WHERE project_id = ? AND finished_at IS NOT NULL ORDER BY finished_at DESC LIMIT ?").bind(pid).bind(ended).fetch_all(pool).await?);
    Ok(v)
}

pub async fn by_status(pool: &SqlitePool, pid: &str, status: &str) -> Result<Vec<Order>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM board_orders WHERE project_id = ? AND status = ? ORDER BY sort_order, created_at, id").bind(pid).bind(status).fetch_all(pool).await
}

/// 結束了但分支與工作資料夾還沒清掉的工單。
pub async fn to_clean(pool: &SqlitePool, pid: &str) -> Result<Vec<Order>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM board_orders WHERE project_id = ? AND status IN ('done', 'cancelled') AND cleaned = 0").bind(pid).fetch_all(pool).await
}

pub async fn has_active(pool: &SqlitePool, pid: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM board_orders WHERE project_id = ? AND status = ?").bind(pid).bind(ACTIVE).fetch_one(pool).await? > 0)
}

pub async fn start(pool: &SqlitePool, id: &str, branch: &str, base: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE board_orders SET status = ?, target_branch = ?, base_sha = ?, attention = NULL, started_at = ? WHERE id = ? AND status = ?").bind(ACTIVE).bind(branch).bind(base).bind(now()).bind(id).bind(WAITING).execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

pub async fn set_integrated(pool: &SqlitePool, id: &str, sha: &str, main_sha: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_orders SET integrated_sha = ?, integrated_main_sha = ? WHERE id = ?").bind(sha).bind(main_sha).bind(id).execute(pool).await?;
    Ok(())
}

pub async fn set_attention(pool: &SqlitePool, id: &str, why: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_orders SET attention = ? WHERE id = ?").bind(why).bind(id).execute(pool).await?;
    Ok(())
}

/// 自動修正次數：`None` 歸零（人退回、重試），否則加一。
pub async fn bump_rounds(pool: &SqlitePool, id: &str, reset: bool) -> Result<(), sqlx::Error> {
    sqlx::query(if reset { "UPDATE board_orders SET fix_rounds = 0 WHERE id = ?" } else { "UPDATE board_orders SET fix_rounds = fix_rounds + 1 WHERE id = ?" }).bind(id).execute(pool).await?;
    Ok(())
}

pub async fn finish(pool: &SqlitePool, id: &str, merged_sha: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE board_orders SET status = ?, merged_sha = ?, attention = NULL, finished_at = ? WHERE id = ? AND status = ?").bind(DONE).bind(merged_sha).bind(now()).bind(id).bind(ACTIVE).execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 取消：還沒開工的卡一起結案；正在跑的那張讓它跑完。已完成或已取消回 `false`。
pub async fn cancel(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("UPDATE board_orders SET status = ?, attention = NULL, finished_at = ? WHERE id = ? AND status IN (?, ?)").bind(CANCELLED).bind(now()).bind(id).bind(WAITING).bind(ACTIVE).execute(pool).await?;
    if r.rows_affected() == 0 {
        return Ok(false);
    }
    close_waiting_cards(pool, id).await?;
    Ok(true)
}

/// 已取消工單裡還沒開工的卡（含重啟後被放回佇列的）全部結案。
pub async fn close_waiting_cards(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_cards SET status = ?, outcome = 'failed', error_message = '工單已取消', finished_at = ?, updated_at = ?, version = version + 1 WHERE order_id = ? AND status IN (?, ?)")
        .bind(DONE).bind(now()).bind(now()).bind(id).bind(QUEUED).bind(PLANNING).execute(pool).await?;
    Ok(())
}

pub async fn has_running_card(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM board_cards WHERE order_id = ? AND status = ?").bind(id).bind(RUNNING).fetch_one(pool).await? > 0)
}

pub async fn mark_cleaned(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_orders SET cleaned = 1 WHERE id = ?").bind(id).execute(pool).await?;
    Ok(())
}

/// 排隊中的工單往前或往後挪一位（和相鄰的排隊工單交換）。沒得挪回 `false`。
pub async fn shift(pool: &SqlitePool, o: &Order, up: bool) -> Result<bool, sqlx::Error> {
    let waiting = by_status(pool, &o.project_id, WAITING).await?;
    let Some(i) = waiting.iter().position(|x| x.id == o.id) else { return Ok(false) };
    let Some(other) = (if up { i.checked_sub(1) } else { Some(i + 1) }).and_then(|j| waiting.get(j)) else { return Ok(false) };
    let mut tx = pool.begin().await?;
    for (id, order) in [(&o.id, other.sort_order), (&other.id, waiting[i].sort_order)] {
        sqlx::query("UPDATE board_orders SET sort_order = ? WHERE id = ?").bind(order).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}

// ---- 卡片 ----

/// 工單的所有卡片，依建立先後（同一秒建的靠 rowid 分先後）。
pub async fn cards(pool: &SqlitePool, order_id: &str) -> Result<Vec<BoardCard>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM board_cards WHERE order_id = ? ORDER BY rowid").bind(order_id).fetch_all(pool).await
}

/// 卡片是否屬於進行中的工單。
pub async fn locked(pool: &SqlitePool, card: &BoardCard) -> Result<bool, sqlx::Error> {
    let Some(oid) = card.order_id.as_deref() else { return Ok(false) };
    Ok(get(pool, oid).await?.is_some_and(|o| o.status == ACTIVE))
}

/// 失敗的卡原地放回待派送，重做一次。
pub async fn requeue_failed(pool: &SqlitePool, card_id: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "UPDATE board_cards SET status = ?, outcome = NULL, verdict = NULL, review_reasons = NULL, error_message = NULL, finished_at = NULL, claimed_by = NULL, claimed_at = NULL,
         claim_expires_at = NULL, updated_at = ?, version = version + 1 WHERE id = ? AND status = ?",
    )
    .bind(QUEUED).bind(now()).bind(card_id).bind(DONE).execute(pool).await?;
    bs::clear_card_wait(pool, card_id).await?;
    bs::clear_session(pool, card_id).await?;
    Ok(r.rows_affected() == 1)
}

pub async fn set_label(pool: &SqlitePool, card_id: &str, label: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_cards SET label = ?, updated_at = ?, version = version + 1 WHERE id = ?").bind(label).bind(now()).bind(card_id).execute(pool).await?;
    Ok(())
}

pub async fn mark_spec(pool: &SqlitePool, card_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_cards SET is_spec = 1 WHERE id = ?").bind(card_id).execute(pool).await?;
    Ok(())
}

// ---- 審核記錄 ----

pub async fn decisions(pool: &SqlitePool, order_id: &str) -> Result<Vec<Decision>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM board_order_decisions WHERE order_id = ? ORDER BY id").bind(order_id).fetch_all(pool).await
}

pub async fn decide(pool: &SqlitePool, order_id: &str, gate: &str, sha: &str, approve: bool, reason: &str, by: &str) -> Result<i64, sqlx::Error> {
    let mut c = pool.acquire().await?;
    record(&mut c, order_id, gate, sha, approve, reason, by).await
}

/// 核准規格，同時改專案設定：兩件事要嘛都成立、要嘛都沒有，不會留下沒人核准卻已生效的指令。
pub async fn approve_spec_with(pool: &SqlitePool, o: &Order, sha: &str, reason: &str, by: &str, cfg: &crate::config::Config) -> Result<i64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    crate::config::save_in(&mut tx, &o.project_id, cfg).await?;
    let id = record(&mut tx, &o.id, crate::orders::GATE_SPEC, sha, true, reason, by).await?;
    tx.commit().await?;
    Ok(id)
}

async fn record(c: &mut sqlx::SqliteConnection, order_id: &str, gate: &str, sha: &str, approve: bool, reason: &str, by: &str) -> Result<i64, sqlx::Error> {
    let r = sqlx::query("INSERT INTO board_order_decisions (order_id, gate, sha, decision, reason, decided_by, decided_at) VALUES (?,?,?,?,?,?,?)")
        .bind(order_id).bind(gate).bind(sha).bind(if approve { "approve" } else { "reject" }).bind(reason.trim()).bind(by).bind(now()).execute(&mut *c).await?;
    Ok(r.last_insert_rowid())
}

/// 這筆審核已經處理過（退回已建卡、或核准後沒能合併），不再影響流程。
pub async fn consume(pool: &SqlitePool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE board_order_decisions SET consumed = 1 WHERE id = ?").bind(id).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_store::{Change, NewAgent, NewWorkflowCard};

    async fn pool() -> SqlitePool {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        bs::init_schema(&p).await.unwrap();
        p
    }
    async fn order(p: &SqlitePool, title: &str) -> Order {
        create(p, NewOrder { project_id: "P", title, requirement: "要做的事", spec_gate: true, created_by: "甲", created_by_id: "m1" }).await.unwrap()
    }
    async fn card(p: &SqlitePool, order_id: Option<&str>, agent: Option<&str>, status: &str) -> BoardCard {
        bs::create_workflow_card(p, NewWorkflowCard { project_id: "P", title: "卡", body: "", kind: "work", agent_id: agent, module_id: None, review_of: None, status, depends_on: None, from_spec: None, order_id }).await.unwrap()
    }

    #[tokio::test]
    async fn settings_default_to_off_two_parallel_and_the_spec_gate_on() {
        let p = pool().await;
        let s = settings(&p, "P").await;
        assert_eq!((s.enabled, s.max_active, s.spec_gate, s.reviewers.len()), (false, 2, true, 0));
        save_settings(&p, "P", &OrderSettings { enabled: true, max_active: 3, spec_gate: false, reviewers: vec!["m1".into()], drop_dir: "/投件".into(), ..Default::default() }).await.unwrap();
        assert_eq!(settings(&p, "P").await.max_active, 3);
        assert_eq!(settings(&p, "別的").await.max_active, 2);
    }

    #[tokio::test]
    async fn waiting_orders_can_swap_places_but_running_ones_stay_put() {
        let p = pool().await;
        let (a, b, c) = (order(&p, "a").await, order(&p, "b").await, order(&p, "c").await);
        assert!(start(&p, &a.id, "main", "s").await.unwrap());
        assert!(!start(&p, &a.id, "main", "s").await.unwrap(), "不能開工兩次");
        assert!(shift(&p, &c, true).await.unwrap());
        let c = get(&p, &c.id).await.unwrap().unwrap();
        assert!(!shift(&p, &c, true).await.unwrap(), "前面只剩進行中的");
        assert!(!shift(&p, &a, false).await.unwrap());
        assert_eq!(list(&p, "P").await.unwrap().iter().map(|o| o.title.clone()).collect::<Vec<_>>(), ["a", "c", "b"]);
        let _ = b;
    }

    #[tokio::test]
    async fn cards_of_an_active_order_cannot_be_moved_archived_deleted_or_reassigned_by_hand() {
        let p = pool().await;
        let o = order(&p, "a").await;
        start(&p, &o.id, "main", "s").await.unwrap();
        let d = card(&p, Some(&o.id), None, DONE).await;
        let q = card(&p, Some(&o.id), None, QUEUED).await;
        let free = card(&p, None, None, DONE).await;
        assert!(!bs::set_archived(&p, &d.id, true).await.unwrap());
        assert_eq!(bs::archive_all_done(&p, "P").await.unwrap(), 1, "只封存一般卡片");
        assert!(bs::get_card(&p, &free.id).await.unwrap().unwrap().archived_at.is_some());
        assert!(matches!(bs::move_card(&p, &q.id, q.version, PLANNING, None, None).await.unwrap(), Change::Refused(w) if w == LOCKED));
        assert!(matches!(bs::assign_card(&p, &q.id, q.version, None).await.unwrap(), Change::Refused(w) if w == LOCKED));
        assert!(bs::delete_card(&p, &q.id).await.unwrap().is_none());
        assert!(finish(&p, &o.id, "x").await.unwrap());
        assert!(bs::set_archived(&p, &d.id, true).await.unwrap(), "工單結束後照常封存");
    }

    #[tokio::test]
    async fn cancelling_closes_waiting_cards_and_leaves_the_running_one_and_a_finished_order_cannot_be_cancelled() {
        let p = pool().await;
        let o = order(&p, "a").await;
        start(&p, &o.id, "main", "s").await.unwrap();
        card(&p, Some(&o.id), None, QUEUED).await;
        card(&p, Some(&o.id), None, RUNNING).await;
        assert!(cancel(&p, &o.id).await.unwrap());
        assert_eq!(cards(&p, &o.id).await.unwrap().iter().map(|c| c.status.clone()).collect::<Vec<_>>(), ["done", "running"]);
        assert!(has_running_card(&p, &o.id).await.unwrap());
        assert_eq!(to_clean(&p, "P").await.unwrap().len(), 1);
        assert!(!cancel(&p, &o.id).await.unwrap());
        let b = order(&p, "b").await;
        start(&p, &b.id, "main", "s").await.unwrap();
        finish(&p, &b.id, "x").await.unwrap();
        assert!(!cancel(&p, &b.id).await.unwrap());
    }

    #[tokio::test]
    async fn an_agent_working_for_an_active_order_cannot_be_deleted_nor_the_team_switched() {
        let p = pool().await;
        let a = bs::create_agent(&p, NewAgent { project_id: "P", kind: "coder", name: "工程師", role: "", prompt_prefix: "", canvas_x: 0.0, canvas_y: 0.0, produces_spec: false, model: None, cli: "claude", created_by: "t" }).await.unwrap().unwrap();
        crate::board_formations::ensure_default(&p, "P", "預設").await.unwrap();
        let other = crate::board_formations::create(&p, "P", "另一組", &[], "t").await.unwrap().unwrap();
        let o = order(&p, "a").await;
        start(&p, &o.id, "main", "s").await.unwrap();
        card(&p, Some(&o.id), Some(&a.id), DONE).await;
        assert!(bs::delete_agent(&p, &a.id).await.unwrap().is_err());
        assert!(crate::board_formations::switch_to(&p, "P", &other, "t").await.unwrap().is_err());
        finish(&p, &o.id, "x").await.unwrap();
        assert!(crate::board_formations::switch_to(&p, "P", &other, "t").await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_drop_opens_exactly_one_order_until_it_is_filed_away() {
        let p = pool().await;
        let n = || NewOrder { project_id: "P", title: "t", requirement: "r", spec_gate: true, created_by: "投件資料夾", created_by_id: "" };
        assert_eq!(drop_taken(&p, "P", "a.md").await.unwrap(), None);
        create_as(&p, "o1", n(), Some(("a.md", "s1"))).await.unwrap();
        assert_eq!((drop_taken(&p, "P", "a.md").await.unwrap().as_deref(), drop_taken(&p, "Q", "a.md").await.unwrap()), (Some("s1"), None));
        assert!(create_as(&p, "o2", n(), Some(("a.md", "s2"))).await.is_err());
        assert_eq!(list(&p, "P").await.unwrap().len(), 1, "失敗時整筆都不留");
        keep_drops(&p, "P", &["a.md", "b.md"]).await.unwrap();
        assert!(drop_taken(&p, "P", "a.md").await.unwrap().is_some());
        keep_drops(&p, "P", &["b.md"]).await.unwrap();
        create_as(&p, "o2", n(), Some(("a.md", "s1"))).await.unwrap();
    }
}
