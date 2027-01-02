//! `tasks.db` CRUD. Free functions over `&SqlitePool`, same style as
//! `db/loop_sessions.rs`. Status is a plain string column with four values:
//! `planning` → `queued` → `running` → `done`. `outcome` is NULL until
//! `done`, then one of `success` | `failed` | `cancelled`.

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};

pub const STATUS_PLANNING: &str = "planning";
pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_RUNNING: &str = "running";
pub const STATUS_DONE: &str = "done";

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct TaskRow {
    pub id: String,
    pub title: String,
    pub body: String,
    pub project_dir: String,
    pub status: String,
    // INTEGER column mapped straight to `bool` — the sqlite driver's native
    // Decode<bool> reads 0/1. Same pattern as `db/mail.rs` (`is_important` etc.).
    pub parallel_ok: bool,
    // Set at creation time, editable only while `planning` (same rule as
    // `parallel_ok`) — see docs/superpowers/specs/2026-09-03-task-board-interactive-mode-design.md.
    pub interactive: bool,
    pub sort_order: f64,
    pub outcome: Option<String>,
    pub tab_id: Option<String>,
    pub transcript_path: Option<String>,
    pub error_message: Option<String>,
    pub created_at: String,
    pub dispatched_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// 這張卡片的 AI 履行摘要（工作報告用）。只有 `done` 的卡片會有，
    /// 由前端在產生報告時補上。已完成的卡片不可變，所以這是永久快取；
    /// 重新派工時 `claim_for_dispatch` 會清掉它。
    pub ai_summary: Option<String>,
    /// 封存時間（Unix 秒）。有值代表這張卡已經從看板上收起來——資料完整
    /// 保留，只是不再出現在四欄裡，也不會被排程器或工作報告撿到。
    pub archived_at: Option<i64>,
    /// 這次派工給 `claude --session-id` 的 UUID。只有指令看起來是 claude
    /// 時才會有（見 `dispatch::looks_like_claude`）。
    pub session_id: Option<String>,
    /// 複製進卡片資料夾的 `session.jsonl` 路徑。有值代表這張卡片有完整的
    /// 逐輪記錄；沒有就退回 `transcript_path`。
    pub session_path: Option<String>,
    /// 這張卡派工時要不要走 Claude Bridge。預設 `false`＝直連 Anthropic。
    pub use_bridge: bool,
    /// 選了帳號組合時，存檔當下解析出的 `{opus,sonnet,haiku}` JSON 快照
    /// （形狀對齊 `ClaudeBridgeConfig` 的 tier 子集）。`None` 且
    /// `use_bridge=true` 代表「沿用當下的全域橋接設定」，不覆寫任何 tier。
    pub bridge_tiers: Option<String>,
    /// 使用者自由輸入的分類文字，用來在同一狀態欄內把卡片分組顯示。
    /// `None` 代表未分類。
    pub label: Option<String>,
    /// 這張卡片專屬 git worktree 的路徑。有值代表派工時偵測到
    /// `project_dir` 是 git repo，Claude Code 實際是在這個路徑跑的，
    /// 不是 `project_dir` 本身。`None` 代表沒有隔離（非 git 專案，或
    /// worktree 建立失敗退回原本行為），或已經合併回原分支並清理過。
    pub worktree_path: Option<String>,
    /// 上面那個 worktree 所在的分支名稱（`aiterm-task/<task_id>`）。
    /// 這張卡片要不要用獨立的 git worktree。`None` 代表沿用
    /// `TaskBoardConfig::isolate_with_worktree`；**派工當下才解析**，所以
    /// 調整全域設定會影響所有還在等待、又沒有個別覆寫的卡片。
    pub isolate_worktree: Option<bool>,
    /// 跟 `worktree_path` 同進退——一個有值另一個必然也有值。
    pub worktree_branch: Option<String>,
    /// 指派給哪個 Agent（`agents.id`）。`None` = 一般卡片，排程與派工完全照舊。
    pub agent_id: Option<String>,
    /// Agent 卡片派工當下 Agent worktree 的 HEAD。與 `end_sha` 構成這個模組
    /// 在 Agent 分支上的 commit 範圍（第二期審查用 `start..end` 取 diff）。
    /// 只記 `end_sha` 不夠：Claude 執行期間可能自己 commit。
    pub start_sha: Option<String>,
    /// 成功結束、自動 commit 之後的 HEAD。沒有任何改動時等於 `start_sha`。
    pub end_sha: Option<String>,
    /// `work`（使用者的模組／一般卡片）| `review` | `fix` | `merge`。後三種由
    /// `tasks::workflow` 自動建立。
    pub card_kind: String,
    /// review／fix 卡指向它所屬的模組（一張 work 卡）。
    pub module_id: Option<String>,
    /// review 卡：被審的那張 work／fix 卡。
    pub review_of: Option<String>,
    /// review 卡：`pass` | `fail`，由 review.json 寫入。
    pub verdict: Option<String>,
    /// review 卡：reasons 的 JSON 陣列字串。
    pub review_reasons: Option<String>,
    /// 模組卡：使用者手動放行（審查不通過超過上限之後）。
    pub module_override: bool,
    /// 模組卡：這是一份規格（指派時從 Agent 的 `produces_spec` 複製）。審查
    /// 通過後交給 Orchestrator 拆成實作卡。
    pub is_spec: bool,
    /// 實作卡：由哪一份規格模組拆出來的。
    pub from_spec: Option<String>,
    /// 共用看板的卡：屬於哪張工單。本機資料庫沒有這個欄位。
    #[sqlx(default)]
    pub order_id: Option<String>,
    /// 派出去的 claude 撞到用量上限、正在等額度的起始時間（unix 秒）。見
    /// docs/superpowers/specs/2026-10-16-agent-quota-resume-design.md。
    pub quota_wait_at: Option<i64>,
    /// 規格拆出的實作卡：依賴的前置卡 id（JSON 陣列）。見
    /// docs/superpowers/specs/2026-10-16-agent-task-dependencies-design.md。
    pub depends_on: Option<String>,
    /// 閒置工程師接走這張卡時，原本的負責人（活動記錄用）。
    pub assigned_from: Option<String>,
    /// 上面那次重新分配的時間（unix 秒）。
    pub assigned_at: Option<i64>,
    /// 開工前合併進來的前置卡 id（JSON 陣列）。
    pub premerged: Option<String>,
    /// 派出去的 claude 結束一輪回覆後停下來等人的起始時間（unix 秒）。見
    /// docs/superpowers/specs/2026-10-16-agent-reply-wait-and-followups-design.md。
    pub reply_wait_at: Option<i64>,
    /// App 重啟時被中斷、下次派工要用 `claude --resume` 接回原本的對話。
    pub resume_session: bool,
    /// 一般卡片用哪個 AI 工具：`codex`，或 `None`＝Claude Code。Agent 卡看 Agent 的設定，不看這裡。
    #[sqlx(default)]
    pub cli: Option<String>,
    /// 一般卡片選 Codex 時的模型（Codex 一定要指定，見 `codex::launch_command`）。
    #[sqlx(default)]
    pub model: Option<String>,
    /// 模組卡：審核通過時審核者寫的交件摘要（對外提供了什麼）。見 `workflow::set_verdict`。
    #[sqlx(default)]
    pub provides: Option<String>,
    /// 模組卡：小修改快速路徑，做完跳過審查直接算通過（改動太大會自動關掉，見 `workflow::FAST_MAX_FILES`）。
    #[sqlx(default)]
    pub fast: bool,
    /// 連到 server 的共用看板時，這張卡正由誰領取處理（只有從 server 來的卡片會有）。
    #[sqlx(default)]
    #[serde(default)]
    pub claimed_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AttachmentRow {
    pub id: String,
    pub task_id: String,
    pub filename: String,
    pub stored_path: String,
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Insert a `planning` card at the bottom of the planning column
/// (`sort_order` = current max + 1). Returns the new id.
pub async fn create_task(
    pool: &SqlitePool,
    title: &str,
    body: &str,
    project_dir: &str,
    parallel_ok: bool,
    interactive: bool,
) -> Result<String, sqlx::Error> {
    let id = uuid::Uuid::new_v4().to_string();
    // CAST to REAL: with an empty table the expression is otherwise typed
    // INTEGER and query_scalar::<f64> fails to decode it.
    let next_order: f64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(MAX(sort_order), 0) + 1 AS REAL) FROM tasks WHERE status = ?",
    )
    .bind(STATUS_PLANNING)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO tasks (id, title, body, project_dir, status, parallel_ok, interactive, sort_order)
         VALUES (?, ?, ?, ?, 'planning', ?, ?, ?)",
    )
    .bind(&id)
    .bind(title)
    .bind(body)
    .bind(project_dir)
    .bind(parallel_ok as i64)
    .bind(interactive as i64)
    .bind(next_order)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Create a fresh `planning` card copying `src`'s title/body/project_dir/
/// parallel_ok/interactive. Does NOT copy attachments (the command layer
/// does the file copy). Returns the new id. Err if `src_id` doesn't exist.
pub async fn clone_task_fields(pool: &SqlitePool, src_id: &str) -> Result<String, sqlx::Error> {
    let src = get_task(pool, src_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    let new_id =
        create_task(pool, &src.title, &src.body, &src.project_dir, src.parallel_ok, src.interactive)
            .await?;
    set_label(pool, &new_id, src.label.as_deref()).await?;
    set_cli_model(pool, &new_id, src.cli.as_deref(), src.model.as_deref()).await?;
    Ok(new_id)
}

/// 所有卡片，依欄位分組後排序。
///
/// 已完成的卡片依 `finished_at` 由新到舊——`finish_task` 不碰 `sort_order`，
/// 所以完成的卡片留著的是它還在佇列時的值，實機上那些值常常一模一樣，
/// 「已完成」欄的順序等於未定義。
///
/// 沒完成的卡片 `finished_at` 是 NULL，`COALESCE` 一律給 0，所以它們在
/// 第二個排序鍵上全部同分、順序仍然由使用者拖出來的 `sort_order` 決定。
pub async fn list_tasks(pool: &SqlitePool) -> Result<Vec<TaskRow>, sqlx::Error> {
    sqlx::query_as::<_, TaskRow>(
        "SELECT * FROM tasks WHERE archived_at IS NULL
         ORDER BY status, COALESCE(finished_at, 0) DESC, sort_order",
    )
        .fetch_all(pool)
        .await
}

pub async fn list_attachments(
    pool: &SqlitePool,
    task_id: &str,
) -> Result<Vec<AttachmentRow>, sqlx::Error> {
    sqlx::query_as::<_, AttachmentRow>(
        "SELECT * FROM task_attachments WHERE task_id = ? ORDER BY filename",
    )
    .bind(task_id)
    .fetch_all(pool)
    .await
}

pub async fn get_task(pool: &SqlitePool, id: &str) -> Result<Option<TaskRow>, sqlx::Error> {
    sqlx::query_as::<_, TaskRow>("SELECT * FROM tasks WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Whether `from → to` is a legal user-driven column move. The scheduler and
/// monitor use `claim_for_dispatch`/`finish_task` for `queued→running` and
/// `→done`; the only moves a user makes by hand are among
/// planning/queued (either direction).
fn transition_ok(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        (STATUS_PLANNING, STATUS_QUEUED)
            | (STATUS_QUEUED, STATUS_PLANNING)
            | (STATUS_PLANNING, STATUS_PLANNING)
            | (STATUS_QUEUED, STATUS_QUEUED)
    )
}

/// Move a card to `to_status` at `sort_order`. Rejects illegal transitions.
/// `queued→running` / `→done` are NOT done through here — use
/// `claim_for_dispatch` / `finish_task`.
pub async fn move_task(
    pool: &SqlitePool,
    id: &str,
    to_status: &str,
    sort_order: f64,
) -> Result<(), sqlx::Error> {
    let current: Option<String> = sqlx::query_scalar("SELECT status FROM tasks WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let from = current.ok_or(sqlx::Error::RowNotFound)?;
    if !transition_ok(&from, to_status) {
        return Err(sqlx::Error::Protocol(format!(
            "illegal transition {from} → {to_status}"
        )));
    }
    sqlx::query("UPDATE tasks SET status = ?, sort_order = ? WHERE id = ?")
        .bind(to_status)
        .bind(sort_order)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The `sort_order` value that drops a card between `before` and `after`
/// (either may be `None` = top/bottom of the column).
pub async fn midpoint_between(
    pool: &SqlitePool,
    status: &str,
    before_id: Option<&str>,
    after_id: Option<&str>,
) -> Result<f64, sqlx::Error> {
    async fn order_of(pool: &SqlitePool, id: &str) -> Result<f64, sqlx::Error> {
        sqlx::query_scalar("SELECT CAST(sort_order AS REAL) FROM tasks WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await
    }
    let lo = match before_id {
        Some(id) => order_of(pool, id).await?,
        None => {
            let min: Option<f64> = sqlx::query_scalar(
                "SELECT CAST(MIN(sort_order) AS REAL) FROM tasks WHERE status = ?",
            )
            .bind(status)
            .fetch_one(pool)
            .await?;
            min.unwrap_or(1.0) - 1.0
        }
    };
    let hi = match after_id {
        Some(id) => order_of(pool, id).await?,
        None => {
            let max: Option<f64> = sqlx::query_scalar(
                "SELECT CAST(MAX(sort_order) AS REAL) FROM tasks WHERE status = ?",
            )
            .bind(status)
            .fetch_one(pool)
            .await?;
            max.unwrap_or(0.0) + 2.0
        }
    };
    Ok((lo + hi) / 2.0)
}

pub async fn set_parallel_ok(
    pool: &SqlitePool,
    id: &str,
    parallel_ok: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET parallel_ok = ? WHERE id = ?")
        .bind(parallel_ok as i64)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_interactive(
    pool: &SqlitePool,
    id: &str,
    interactive: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET interactive = ? WHERE id = ?")
        .bind(interactive as i64)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 設定卡片的 Label（分類用自由文字，`None` 代表清空）。跟
/// `set_parallel_ok`/`set_interactive`/`set_bridge_config` 同一種「建立後
/// 另外設定的欄位」模式，不擠進 `create_task` 的必要參數清單——`create_task`
/// 有六十幾個呼叫點，加必填參數會波及跟 Label 完全無關的檔案。
pub async fn set_label(pool: &SqlitePool, id: &str, label: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET label = ? WHERE id = ?")
        .bind(label)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 派工方式：要不要走橋接，以及（可選的）凍結的帳號組合快照。跟
/// `parallel_ok`/`interactive` 一樣隨時可改，不受 `edit_allowed` 限制。
pub async fn set_bridge_config(
    pool: &SqlitePool,
    id: &str,
    use_bridge: bool,
    bridge_tiers: Option<String>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET use_bridge = ?, bridge_tiers = ? WHERE id = ?")
        .bind(use_bridge as i64)
        .bind(bridge_tiers)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 寫入這張卡片的 AI 履行摘要（工作報告的第一階段產物）。
/// `done → 已封存`。只有已完成的卡片能封存：把計畫中或執行中的卡片
/// 藏起來等於讓工作憑空消失，而執行中的那張背後還有一個真的在跑的
/// Agent。`WHERE status = 'done'` 就是那道守門，沒有更新到任何列時
/// 回報錯誤而不是默默成功。
pub async fn archive_task(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks SET archived_at = ? WHERE id = ? AND status = 'done' AND archived_at IS NULL",
    )
    .bind(now_secs())
    .bind(id)
    .execute(pool)
    .await?;
    if res.rows_affected() == 0 {
        return Err(sqlx::Error::Protocol(format!(
            "只有已完成且尚未封存的卡片可以封存：{id}"
        )));
    }
    Ok(())
}

/// 把封存的卡片放回看板。它回到 `done` 欄——狀態從來沒有變過，封存只是
/// 一層可見性。
pub async fn unarchive_task(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET archived_at = NULL WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 一次收走整個「已完成」欄，回傳實際封存了幾張。
///
/// `archived_at IS NULL` 讓已經封存的不被重複計數，封存時間也不會被刷成
/// 新的——那會打亂封存清單的排序。
pub async fn archive_all_done(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks SET archived_at = ? WHERE status = 'done' AND archived_at IS NULL",
    )
    .bind(now_secs())
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// 封存清單的關鍵字條件。空字串代表不過濾。
///
/// `%` 和 `_` 是 LIKE 的萬用字元，使用者打「50%」時要找的是字面上的
/// 「50%」而不是「以 50 開頭的任何東西」，所以連同跳脫字元本身一起跳脫，
/// 再用 `ESCAPE '\'` 告訴 SQLite 怎麼讀。
const ARCHIVED_WHERE: &str = "archived_at IS NOT NULL AND (
        ?1 = ''
        OR title       LIKE ?2 ESCAPE '\\'
        OR body        LIKE ?2 ESCAPE '\\'
        OR project_dir LIKE ?2 ESCAPE '\\'
        OR label       LIKE ?2 ESCAPE '\\'
    )";

fn like_pattern(query: &str) -> String {
    let escaped = query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    format!("%{escaped}%")
}

/// 封存的卡片，新封存的在前。`query` 空字串代表不過濾。
///
/// 分頁在 SQL 做而不是全部撈回來再切：封存清單是唯一被設計成會無限成長
/// 的地方，一次撈全部遲早會變成打開視窗就卡住。
pub async fn search_archived(
    pool: &SqlitePool,
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<TaskRow>, sqlx::Error> {
    sqlx::query_as::<_, TaskRow>(&format!(
        "SELECT * FROM tasks WHERE {ARCHIVED_WHERE}
         ORDER BY archived_at DESC LIMIT ?3 OFFSET ?4"
    ))
    .bind(query)
    .bind(like_pattern(query))
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
}

/// 符合搜尋條件的封存卡片總數。跟 `search_archived` 共用同一個 WHERE，
/// 兩邊的條件不可以各寫一份——分頁會算出不存在的頁數。
pub async fn count_archived(pool: &SqlitePool, query: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!("SELECT COUNT(*) FROM tasks WHERE {ARCHIVED_WHERE}"))
        .bind(query)
        .bind(like_pattern(query))
        .fetch_one(pool)
        .await
}

pub async fn set_summary(pool: &SqlitePool, id: &str, summary: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET ai_summary = ? WHERE id = ?")
        .bind(summary)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Edit title/body/project_dir/label. Caller (command layer) restricts this to `planning` cards.
pub async fn update_task_fields(
    pool: &SqlitePool,
    id: &str,
    title: &str,
    body: &str,
    project_dir: &str,
    label: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET title = ?, body = ?, project_dir = ?, label = ? WHERE id = ?")
        .bind(title)
        .bind(body)
        .bind(project_dir)
        .bind(label)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// `queued → running`: record the spawned tab and dispatch time.
/// 原子地把一張 `queued` 卡片認領下來準備派工：標成 `running`、記下
/// 派工時間、清掉上一次執行留下的摘要與 session 記錄路徑。回傳是否真的
/// 認領到。
///
/// **必須在真正去 spawn 之前呼叫。** `dispatch::spawn_and_run` 要等
/// `claude` 的 TUI 起來，最久 30 秒；如果等到那之後才標記，卡片在整段
/// 期間都還是 `queued`，任何第二次派工掃描都會再派一次同一張卡——實機
/// 出現過同一張卡開出兩個 claude 行程。
///
/// `WHERE status = 'queued'` 讓這件事由資料庫保證：第二次呼叫影響 0 列，
/// 回傳 false。
pub async fn claim_for_dispatch(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks SET status = 'running', dispatched_at = ?, ai_summary = NULL,
             session_path = NULL
         WHERE id = ? AND status = 'queued'",
    )
    .bind(now_secs())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// 記下這張卡片跑在哪個分頁。`claim_for_dispatch` 之後、PTY 開起來才知道
/// 分頁 id，所以分兩步。
pub async fn set_tab_id(pool: &SqlitePool, id: &str, tab_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET tab_id = ? WHERE id = ?")
        .bind(tab_id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 記下這次派工用的 `--session-id`。在 `spawn_and_run` 之後、與
/// `set_tab_id` 同一個時機呼叫。
pub async fn set_session_id(pool: &SqlitePool, id: &str, session_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET session_id = ? WHERE id = ?")
        .bind(session_id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 標記／解除「等待額度」（`Some(unix 秒)`／`None`）。只影響畫面，續跑邏輯看記憶體裡的等待表。
pub async fn set_quota_wait(pool: &SqlitePool, id: &str, at: Option<i64>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET quota_wait_at = ? WHERE id = ?").bind(at).bind(id).execute(pool).await?;
    Ok(())
}

/// 派出去的 claude 結束一輪回覆後停下來等人（見 `tasks::quota`）。`None` = 解除。
pub async fn set_reply_wait(pool: &SqlitePool, id: &str, at: Option<i64>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET reply_wait_at = ? WHERE id = ?").bind(at).bind(id).execute(pool).await?;
    Ok(())
}

/// 記下複製進卡片資料夾的 session.jsonl 路徑。在 `finish_task` 之前呼叫，
/// 這樣 `tasks-updated` 送出時該列已經是完整的。
pub async fn set_session_path(pool: &SqlitePool, id: &str, path: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET session_path = ? WHERE id = ?")
        .bind(path)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 記下派工時建立的 worktree 路徑與分支。在 `spawn_and_run` 之後、
/// 與 `set_tab_id` 同一個時機呼叫，只有偵測到隔離成功時才呼叫。
pub async fn set_worktree(pool: &SqlitePool, id: &str, path: &str, branch: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET worktree_path = ?, worktree_branch = ? WHERE id = ?")
        .bind(path)
        .bind(branch)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_start_sha(pool: &SqlitePool, id: &str, sha: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET start_sha = ?, end_sha = NULL WHERE id = ?")
        .bind(sha)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_end_sha(pool: &SqlitePool, id: &str, sha: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET end_sha = ? WHERE id = ?")
        .bind(sha)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 設定單張卡片的 worktree 隔離覆寫值。`None` 寫回 NULL＝沿用全域設定。
/// 一般卡片的 AI 工具與模型。`cli` 不是 `codex` 一律存 NULL（Claude Code），模型也跟著清掉。
pub async fn set_cli_model(pool: &SqlitePool, id: &str, cli: Option<&str>, model: Option<&str>) -> Result<(), sqlx::Error> {
    let codex = cli == Some(crate::tasks::agents::CLI_CODEX);
    let model = model.map(str::trim).filter(|m| codex && !m.is_empty());
    sqlx::query("UPDATE tasks SET cli = ?, model = ? WHERE id = ?")
        .bind(codex.then_some(crate::tasks::agents::CLI_CODEX))
        .bind(model)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_isolate_worktree(
    pool: &SqlitePool,
    id: &str,
    value: Option<bool>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET isolate_worktree = ? WHERE id = ?")
        .bind(value)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 合併成功、worktree 已經被 `git worktree remove` 之後呼叫，把這兩個
/// 欄位清空，讓「合併回原分支」按鈕在前端自然消失。
pub async fn clear_worktree(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET worktree_path = NULL, worktree_branch = NULL WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 測試專用：把 production 分成兩步的派工（先 `claim_for_dispatch`，
/// spawn 完再 `set_tab_id`）合成一步，讓不關心競態的測試好寫。
///
/// production **沒有**這樣的單一函式是刻意的：認領一定要發生在 spawn
/// 之前，兩者中間隔著最久 30 秒的等待。
#[cfg(test)]
pub(crate) async fn dispatch_for_test(pool: &SqlitePool, id: &str, tab_id: &str) {
    assert!(claim_for_dispatch(pool, id).await.unwrap(), "認領失敗：{id}");
    set_tab_id(pool, id, tab_id).await.unwrap();
}

/// `running → done` with an outcome. `outcome` ∈ success | failed | cancelled.
pub async fn finish_task(
    pool: &SqlitePool,
    id: &str,
    outcome: &str,
    error_message: Option<&str>,
    transcript_path: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE tasks SET status = 'done', outcome = ?, error_message = ?, transcript_path = ?, finished_at = ?, quota_wait_at = NULL, reply_wait_at = NULL WHERE id = ?",
    )
    .bind(outcome)
    .bind(error_message)
    .bind(transcript_path)
    .bind(now_secs())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Agent 的「重試」：把一張失敗／取消的卡片原地排回佇列（`sort_order` 由
/// 呼叫端給，通常是該 Agent 佇列的最前面）。
///
/// 刻意不複製成新卡：審查／修正鏈靠 `review_of` 串成一條直線（見
/// `tasks::workflow`），複製會讓同一個節點出現兩個後繼。上一次的執行紀錄
/// 欄位一併清掉，結案後會重新寫入。例外是審查卡／拆解卡的 `end_sha`：
/// 那是建卡時寫入的受審版本，不是執行結果，清掉就再也派不出去。
pub async fn requeue_failed(pool: &SqlitePool, id: &str, sort_order: f64) -> Result<(), sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks SET status = 'queued', outcome = NULL, error_message = NULL, tab_id = NULL,
             transcript_path = NULL, session_id = NULL, session_path = NULL, dispatched_at = NULL,
             finished_at = NULL, verdict = NULL, review_reasons = NULL,
             end_sha = CASE WHEN card_kind IN ('review', 'plan') THEN end_sha ELSE NULL END, sort_order = ?
         WHERE id = ? AND status = 'done' AND COALESCE(outcome, '') <> 'success'",
    )
    .bind(sort_order)
    .bind(id)
    .execute(pool)
    .await?;
    if res.rows_affected() == 0 {
        return Err(sqlx::Error::Protocol(format!("只有失敗或已取消的卡片可以重試：{id}")));
    }
    Ok(())
}

/// Startup recovery: any card still `running` was orphaned when the app last
/// exited (its PTY died with the process). Returns how many were recovered.
pub async fn recover_orphaned_running(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE tasks SET status = 'done', outcome = 'cancelled',
             error_message = 'app 重啟，工作已中斷', finished_at = ?
         WHERE status = 'running'",
    )
    .bind(now_secs())
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// 派工時用掉「接回原本的對話」這個標記：之後再被中斷就重新判斷。
pub async fn clear_resume(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET resume_session = 0 WHERE id = ?").bind(id).execute(pool).await?;
    Ok(())
}

pub async fn add_attachment(
    pool: &SqlitePool,
    task_id: &str,
    filename: &str,
    stored_path: &str,
) -> Result<String, sqlx::Error> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO task_attachments (id, task_id, filename, stored_path) VALUES (?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(task_id)
    .bind(filename)
    .bind(stored_path)
    .execute(pool)
    .await?;
    Ok(id)
}

pub async fn remove_attachment(pool: &SqlitePool, attachment_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM task_attachments WHERE id = ?")
        .bind(attachment_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_attachment(
    pool: &SqlitePool,
    attachment_id: &str,
) -> Result<Option<AttachmentRow>, sqlx::Error> {
    sqlx::query_as::<_, AttachmentRow>("SELECT * FROM task_attachments WHERE id = ?")
        .bind(attachment_id)
        .fetch_optional(pool)
        .await
}

pub async fn delete_task(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM task_attachments WHERE task_id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM tasks WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    // 讓某個 Agent 暫停的那張卡被刪掉：暫停要跟著解除。留著的話 UI 找不到失敗的卡，
    // 就沒有「重試／跳過」可按，Agent 永遠卡在「需處理」。
    sqlx::query("UPDATE agents SET paused_task_id = NULL WHERE paused_task_id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Rows the scheduler needs: everything of one status, oldest first.
/// 排程器用的查詢。跟看板的 `list_tasks` 一樣要排除封存的卡片——兩者是
/// 不同的查詢，各自都得擋。
pub async fn list_by_status(pool: &SqlitePool, status: &str) -> Result<Vec<TaskRow>, sqlx::Error> {
    sqlx::query_as::<_, TaskRow>(
        "SELECT * FROM tasks WHERE status = ? AND archived_at IS NULL ORDER BY sort_order",
    )
        .bind(status)
        .fetch_all(pool)
        .await
}

/// 某個 status 目前有幾張卡片。供 `projects_list` 產生專案總覽的計數。
pub async fn count_by_status(pool: &SqlitePool, status: &str) -> Result<i64, sqlx::Error> {
    // 排除封存：專案總覽的計數要跟看板上看得到的張數一致。
    sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE status = ? AND archived_at IS NULL")
        .bind(status)
        .fetch_one(pool)
        .await
}

/// 全部卡片數，不分 status。搬遷時用來判斷舊資料庫是否值得搬。
pub async fn count_all(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM tasks").fetch_one(pool).await
}

/// 這個專案的卡片用過的工作目錄，去重後依字母排序。
/// 供新增工作時的目錄快捷選項——專案不綁資料夾，工作可散布在多個 repo，
/// 沒有這個的話使用者每次都得重新瀏覽選取。
pub async fn distinct_project_dirs(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT project_dir FROM tasks WHERE project_dir <> '' ORDER BY project_dir",
    )
    .fetch_all(pool)
    .await
}

/// 這個專案的卡片用過的 Label，去重複＋排序。跟 `distinct_project_dirs`
/// 同一個用途——新增/編輯卡片時給一鍵選取，不必每次重新手打。
pub async fn distinct_labels(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT label FROM tasks WHERE label IS NOT NULL AND label <> '' ORDER BY label",
    )
    .fetch_all(pool)
    .await
}

/// 把 `transcript_path`、`session_path` 與附件的 `stored_path` 中的
/// `old_prefix` 換成 `new_prefix`。搬遷舊資料時用——那些欄位存的是絕對
/// 路徑，複製資料夾之後若不改寫，新的專案資料夾就不是自成一體的（複製
/// 到別台機器會掉附件，或是讀到指向舊路徑的 session 記錄）。只換開頭
/// 相符的，其他路徑不動。
pub async fn rewrite_stored_paths(
    pool: &SqlitePool,
    old_prefix: &str,
    new_prefix: &str,
) -> Result<(), sqlx::Error> {
    // 用「開頭幾個字」比對，不用 LIKE：路徑裡的 `_`、`%` 會被當成萬用字元。
    // 長度交給 SQLite 算：SUBSTR 數的是字元，Rust 的 `len()` 是位元組，路徑有中文就會切錯。
    for (table, col) in [("tasks", "transcript_path"), ("tasks", "session_path"), ("task_attachments", "stored_path")] {
        sqlx::query(&format!("UPDATE {table} SET {col} = ?2 || SUBSTR({col}, LENGTH(?1) + 1) WHERE SUBSTR({col}, 1, LENGTH(?1)) = ?1"))
            .bind(old_prefix)
            .bind(new_prefix)
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod archive_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        pool
    }

    async fn finished(pool: &SqlitePool, title: &str) -> String {
        let id = create_task(pool, title, "", "/r", true, false).await.unwrap();
        move_task(pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(pool, &id, "tab").await;
        finish_task(pool, &id, "success", None, None).await.unwrap();
        id
    }

    #[tokio::test]
    async fn archiving_hides_a_card_from_the_board_but_keeps_the_row() {
        let pool = mem_pool().await;
        let id = finished(&pool, "收工").await;

        archive_task(&pool, &id).await.unwrap();

        assert!(list_tasks(&pool).await.unwrap().is_empty(), "封存的卡片不該還在看板上");
        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert!(row.archived_at.is_some());
        assert_eq!(row.title, "收工", "資料必須原封不動地留著");
    }

    /// 只有已完成的卡片能封存。把計畫中或執行中的卡片藏起來，等於讓工作
    /// 憑空消失——而執行中的那張背後還有一個真的在跑的 Agent。
    #[tokio::test]
    async fn only_done_cards_can_be_archived() {
        let pool = mem_pool().await;
        let planning = create_task(&pool, "還在想", "", "/r", true, false).await.unwrap();
        assert!(archive_task(&pool, &planning).await.is_err());

        let running = create_task(&pool, "跑著", "", "/r", true, false).await.unwrap();
        move_task(&pool, &running, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &running, "tab").await;
        assert!(archive_task(&pool, &running).await.is_err());

        assert_eq!(list_tasks(&pool).await.unwrap().len(), 2, "兩張都該還在看板上");
    }

    #[tokio::test]
    async fn unarchiving_puts_the_card_back_on_the_board() {
        let pool = mem_pool().await;
        let id = finished(&pool, "回來").await;
        archive_task(&pool, &id).await.unwrap();

        unarchive_task(&pool, &id).await.unwrap();

        assert_eq!(list_tasks(&pool).await.unwrap().len(), 1);
        assert!(get_task(&pool, &id).await.unwrap().unwrap().archived_at.is_none());
    }

    #[tokio::test]
    async fn archive_all_done_takes_the_whole_column_and_reports_how_many() {
        let pool = mem_pool().await;
        finished(&pool, "一").await;
        finished(&pool, "二").await;
        let planning = create_task(&pool, "留下", "", "/r", true, false).await.unwrap();

        let n = archive_all_done(&pool).await.unwrap();

        assert_eq!(n, 2);
        let left: Vec<String> =
            list_tasks(&pool).await.unwrap().into_iter().map(|t| t.title).collect();
        assert_eq!(left, vec!["留下"], "只有已完成的那一欄該被收走");
        assert!(get_task(&pool, &planning).await.unwrap().unwrap().archived_at.is_none());
    }

    /// 已經封存的不該被重複計數，也不該把封存時間刷成新的——那會打亂
    /// 封存清單的排序。
    #[tokio::test]
    async fn archive_all_done_skips_cards_that_are_already_archived() {
        let pool = mem_pool().await;
        let first = finished(&pool, "早就收了").await;
        archive_task(&pool, &first).await.unwrap();
        let stamp = get_task(&pool, &first).await.unwrap().unwrap().archived_at;
        finished(&pool, "剛完成").await;

        assert_eq!(archive_all_done(&pool).await.unwrap(), 1);
        assert_eq!(get_task(&pool, &first).await.unwrap().unwrap().archived_at, stamp);
    }

    #[tokio::test]
    async fn archived_cards_are_listed_newest_archived_first() {
        let pool = mem_pool().await;
        for (title, stamp) in [("早", 1_000_i64), ("晚", 3_000), ("中", 2_000)] {
            let id = finished(&pool, title).await;
            archive_task(&pool, &id).await.unwrap();
            sqlx::query("UPDATE tasks SET archived_at = ? WHERE id = ?")
                .bind(stamp)
                .bind(&id)
                .execute(&pool)
                .await
                .unwrap();
        }

        let titles: Vec<String> =
            search_archived(&pool, "", 50, 0).await.unwrap().into_iter().map(|t| t.title).collect();
        assert_eq!(titles, vec!["晚", "中", "早"]);
    }

    /// 排程器絕不能撿到封存的卡片。它查的是 `list_by_status`，跟看板用的
    /// 不是同一個查詢，所以要各自釘住。
    #[tokio::test]
    async fn search_matches_title_body_or_folder() {
        let pool = mem_pool().await;
        for (title, body, dir) in [
            ("整理打卡 API", "產出 OpenAPI 規格", "/repo/hcp"),
            ("修 CI", "Windows 上的編譯錯誤", "/repo/aiterm"),
        ] {
            let id = create_task(&pool, title, body, dir, true, false).await.unwrap();
            move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
            dispatch_for_test(&pool, &id, "tab").await;
            finish_task(&pool, &id, "success", None, None).await.unwrap();
            archive_task(&pool, &id).await.unwrap();
        }

        let titles = |rows: Vec<TaskRow>| -> Vec<String> {
            rows.into_iter().map(|r| r.title).collect()
        };
        assert_eq!(titles(search_archived(&pool, "打卡", 50, 0).await.unwrap()), vec!["整理打卡 API"]);
        assert_eq!(titles(search_archived(&pool, "Windows", 50, 0).await.unwrap()), vec!["修 CI"]);
        assert_eq!(titles(search_archived(&pool, "hcp", 50, 0).await.unwrap()), vec!["整理打卡 API"]);
        assert_eq!(search_archived(&pool, "", 50, 0).await.unwrap().len(), 2, "空字串代表不過濾");
        assert!(search_archived(&pool, "不存在的字", 50, 0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn search_matches_label() {
        let pool = mem_pool().await;
        let labeled = create_task(&pool, "修登入 bug", "", "/r", true, false).await.unwrap();
        set_label(&pool, &labeled, Some("緊急")).await.unwrap();
        move_task(&pool, &labeled, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &labeled, "tab").await;
        finish_task(&pool, &labeled, "success", None, None).await.unwrap();
        archive_task(&pool, &labeled).await.unwrap();

        let unlabeled = create_task(&pool, "沒有分類的卡", "", "/r", true, false).await.unwrap();
        move_task(&pool, &unlabeled, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &unlabeled, "tab").await;
        finish_task(&pool, &unlabeled, "success", None, None).await.unwrap();
        archive_task(&pool, &unlabeled).await.unwrap();

        let titles = |rows: Vec<TaskRow>| -> Vec<String> { rows.into_iter().map(|r| r.title).collect() };
        assert_eq!(titles(search_archived(&pool, "緊急", 50, 0).await.unwrap()), vec!["修登入 bug"]);
        // NULL label 不該被任何關鍵字誤配到。
        assert!(!titles(search_archived(&pool, "緊急", 50, 0).await.unwrap()).contains(&"沒有分類的卡".to_string()));
    }

    /// `%` 和 `_` 是 LIKE 的萬用字元。使用者打「50%」時要找的是字面上的
    /// 「50%」，不是「以 50 開頭的任何東西」。
    #[tokio::test]
    async fn search_treats_like_wildcards_as_literal_text() {
        let pool = mem_pool().await;
        // 「折扣 50 元」是關鍵：不跳脫時 "50%" 會變成 LIKE '%50%%'，
        // 也就是「包含 50」，這一筆就會被誤中。少了它，跳脫與否的結果
        // 一模一樣，這個測試就白寫了。
        for title in ["折扣 50% 的頁面", "折扣 50 元", "完全無關的工作"] {
            let id = create_task(&pool, title, "", "/r", true, false).await.unwrap();
            move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
            dispatch_for_test(&pool, &id, "tab").await;
            finish_task(&pool, &id, "success", None, None).await.unwrap();
            archive_task(&pool, &id).await.unwrap();
        }

        let hits = search_archived(&pool, "50%", 50, 0).await.unwrap();
        assert_eq!(hits.len(), 1, "萬用字元被當成字面字元的話只該中一筆");
        assert_eq!(hits[0].title, "折扣 50% 的頁面");
    }

    #[tokio::test]
    async fn search_pages_through_the_results() {
        let pool = mem_pool().await;
        for i in 0..5 {
            let id = create_task(&pool, &format!("卡片 {i}"), "", "/r", true, false).await.unwrap();
            move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
            dispatch_for_test(&pool, &id, "tab").await;
            finish_task(&pool, &id, "success", None, None).await.unwrap();
            archive_task(&pool, &id).await.unwrap();
            sqlx::query("UPDATE tasks SET archived_at = ? WHERE id = ?")
                .bind(100 - i as i64) // 新到舊 = 卡片 0、1、2…
                .bind(&id)
                .execute(&pool)
                .await
                .unwrap();
        }

        let page1: Vec<String> =
            search_archived(&pool, "", 2, 0).await.unwrap().into_iter().map(|r| r.title).collect();
        let page2: Vec<String> =
            search_archived(&pool, "", 2, 2).await.unwrap().into_iter().map(|r| r.title).collect();
        assert_eq!(page1, vec!["卡片 0", "卡片 1"]);
        assert_eq!(page2, vec!["卡片 2", "卡片 3"]);
        assert_eq!(search_archived(&pool, "", 2, 4).await.unwrap().len(), 1, "最後一頁只剩一筆");
    }

    /// 總數必須跟著搜尋條件走，不然分頁會算出根本不存在的頁數。
    #[tokio::test]
    async fn count_archived_follows_the_search_filter() {
        let pool = mem_pool().await;
        for title in ["找得到我", "找不到我"] {
            let id = create_task(&pool, title, "", "/r", true, false).await.unwrap();
            move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
            dispatch_for_test(&pool, &id, "tab").await;
            finish_task(&pool, &id, "success", None, None).await.unwrap();
            archive_task(&pool, &id).await.unwrap();
        }
        // 一張沒有封存的，永遠不該被算進去。
        let live = create_task(&pool, "找得到我但沒封存", "", "/r", true, false).await.unwrap();
        move_task(&pool, &live, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &live, "tab").await;
        finish_task(&pool, &live, "success", None, None).await.unwrap();

        assert_eq!(count_archived(&pool, "").await.unwrap(), 2);
        assert_eq!(count_archived(&pool, "找得到我").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn list_by_status_ignores_archived_cards() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "封存的佇列卡", "", "/r", true, false).await.unwrap();
        move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        sqlx::query("UPDATE tasks SET archived_at = 1 WHERE id = ?")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();

        assert!(list_by_status(&pool, STATUS_QUEUED).await.unwrap().is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 已完成的卡片要新的排在前面。
    ///
    /// 原本的排序是 `ORDER BY status, sort_order`，而 `finish_task` 從來
    /// 不碰 `sort_order`——完成的卡片保留的是它還在佇列時的值。實機上那些
    /// 值常常一模一樣（各自曾是所屬狀態裡的第一張），於是「已完成」欄的
    /// 順序完全由 SQLite 的內部順序決定，既不是完成順序也不是反序。
    #[tokio::test]
    async fn done_cards_are_listed_newest_finished_first() {
        let pool = mem_pool().await;
        // 三張卡的 sort_order 刻意都設成 1.0，重現實機的狀況。
        let mut ids = Vec::new();
        for (name, finished) in [("早", 1_000_i64), ("晚", 3_000), ("中", 2_000)] {
            let id = create_task(&pool, name, "", "/r", true, false).await.unwrap();
            move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
            dispatch_for_test(&pool, &id, "tab").await;
            finish_task(&pool, &id, "success", None, None).await.unwrap();
            sqlx::query("UPDATE tasks SET finished_at = ?, sort_order = 1.0 WHERE id = ?")
                .bind(finished)
                .bind(&id)
                .execute(&pool)
                .await
                .unwrap();
            ids.push(id);
        }

        let titles: Vec<String> = list_tasks(&pool)
            .await
            .unwrap()
            .into_iter()
            .filter(|t| t.status == "done")
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, vec!["晚", "中", "早"], "已完成欄沒有依完成時間新到舊排列");
    }

    /// 還沒完成的卡片 `finished_at` 是 NULL，不可以因為新的排序規則就被
    /// 打亂——那幾欄的順序是使用者自己拖出來的。
    #[tokio::test]
    async fn unfinished_cards_still_follow_their_drag_order() {
        let pool = mem_pool().await;
        for (name, ord) in [("第三", 3.0_f64), ("第一", 1.0), ("第二", 2.0)] {
            let id = create_task(&pool, name, "", "/r", true, false).await.unwrap();
            move_task(&pool, &id, STATUS_QUEUED, ord).await.unwrap();
        }

        let titles: Vec<String> = list_tasks(&pool)
            .await
            .unwrap()
            .into_iter()
            .filter(|t| t.status == STATUS_QUEUED)
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, vec!["第一", "第二", "第三"]);
    }
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn create_then_list_roundtrips_a_planning_card() {
        let pool = mem_pool().await;
        let id =
            create_task(&pool, "Fix the flaky test", "make it deterministic", "/repo", true, false)
                .await
                .unwrap();
        let all = list_tasks(&pool).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, id);
        assert_eq!(all[0].title, "Fix the flaky test");
        assert_eq!(all[0].status, "planning");
        assert!(all[0].parallel_ok);
        assert!(all[0].outcome.is_none());
    }

    #[tokio::test]
    async fn new_card_defaults_to_no_bridge() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert!(!row.use_bridge);
        assert!(row.bridge_tiers.is_none());
    }

    #[tokio::test]
    async fn set_bridge_config_stores_use_bridge_and_snapshot() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();

        set_bridge_config(&pool, &id, true, Some(r#"{"opus":null,"sonnet":null,"haiku":null}"#.to_string()))
            .await
            .unwrap();

        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert!(row.use_bridge);
        assert_eq!(row.bridge_tiers.as_deref(), Some(r#"{"opus":null,"sonnet":null,"haiku":null}"#));
    }

    #[tokio::test]
    async fn set_bridge_config_can_clear_back_to_direct() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        set_bridge_config(&pool, &id, true, None).await.unwrap();

        set_bridge_config(&pool, &id, false, None).await.unwrap();

        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert!(!row.use_bridge);
        assert!(row.bridge_tiers.is_none());
    }

    #[tokio::test]
    async fn move_planning_to_queued_is_allowed_but_done_to_running_is_not() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().status, "queued");

        finish_task(&pool, &id, "success", None, None).await.unwrap();
        let err = move_task(&pool, &id, STATUS_RUNNING, 1.0).await.unwrap_err();
        assert!(err.to_string().contains("illegal transition"), "{err}");
    }

    #[tokio::test]
    async fn midpoint_sort_order_between_two_cards() {
        let pool = mem_pool().await;
        let a = create_task(&pool, "a", "", "/r", true, false).await.unwrap();
        let b = create_task(&pool, "b", "", "/r", true, false).await.unwrap();
        move_task(&pool, &a, STATUS_QUEUED, 1.0).await.unwrap();
        move_task(&pool, &b, STATUS_QUEUED, 2.0).await.unwrap();
        let c = create_task(&pool, "c", "", "/r", true, false).await.unwrap();
        let mid = midpoint_between(&pool, STATUS_QUEUED, Some(&a), Some(&b)).await.unwrap();
        assert!((mid - 1.5).abs() < 1e-9, "got {mid}");
        move_task(&pool, &c, STATUS_QUEUED, mid).await.unwrap();
    }

    #[tokio::test]
    async fn dispatching_and_finishing_set_the_right_columns() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &id, "tab-xyz").await;
        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.status, "running");
        assert_eq!(row.tab_id.as_deref(), Some("tab-xyz"));
        assert!(row.dispatched_at.is_some());

        finish_task(&pool, &id, "failed", Some("boom"), Some("/p/transcript.txt")).await.unwrap();
        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.status, "done");
        assert_eq!(row.outcome.as_deref(), Some("failed"));
        assert_eq!(row.error_message.as_deref(), Some("boom"));
        assert!(row.finished_at.is_some());
    }

    #[tokio::test]
    async fn recover_orphaned_running_marks_them_cancelled() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &id, "tab-1").await;
        let n = recover_orphaned_running(&pool).await.unwrap();
        assert_eq!(n, 1);
        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.status, "done");
        assert_eq!(row.outcome.as_deref(), Some("cancelled"));
    }

    #[tokio::test]
    async fn add_and_remove_attachment_rows() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        let aid = add_attachment(&pool, &id, "spec.md", "/p/spec.md").await.unwrap();
        assert_eq!(list_attachments(&pool, &id).await.unwrap().len(), 1);
        remove_attachment(&pool, &aid).await.unwrap();
        assert_eq!(list_attachments(&pool, &id).await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn update_task_fields_writes_the_label() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();

        update_task_fields(&pool, &id, "t", "", "/r", Some("文件")).await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().label.as_deref(), Some("文件"));

        update_task_fields(&pool, &id, "t", "", "/r", None).await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().label, None, "傳 None 要能清空既有的 label");
    }

    #[tokio::test]
    async fn clone_task_fields_copies_the_core_fields_into_a_new_planning_card() {
        let pool = mem_pool().await;
        let src = create_task(&pool, "Ship it", "the body", "/repo/x", false, false)
            .await
            .unwrap();
        move_task(&pool, &src, STATUS_QUEUED, 1.0).await.unwrap();
        finish_task(&pool, &src, "success", None, None).await.unwrap();

        let new_id = clone_task_fields(&pool, &src).await.unwrap();
        assert_ne!(new_id, src);
        let row = get_task(&pool, &new_id).await.unwrap().unwrap();
        assert_eq!(row.status, STATUS_PLANNING);
        assert_eq!(row.title, "Ship it");
        assert_eq!(row.body, "the body");
        assert_eq!(row.project_dir, "/repo/x");
        assert!(!row.parallel_ok);
        assert!(row.outcome.is_none());
    }

    #[tokio::test]
    async fn clone_task_fields_carries_the_label_over() {
        let pool = mem_pool().await;
        let src = create_task(&pool, "Ship it", "the body", "/repo/x", false, false)
            .await
            .unwrap();
        set_label(&pool, &src, Some("緊急")).await.unwrap();

        let new_id = clone_task_fields(&pool, &src).await.unwrap();

        assert_eq!(get_task(&pool, &new_id).await.unwrap().unwrap().label.as_deref(), Some("緊急"));
    }

    #[tokio::test]
    async fn clone_task_fields_keeps_the_ai_tool() {
        let pool = mem_pool().await;
        let src = create_task(&pool, "t", "b", "/r", true, false).await.unwrap();
        set_cli_model(&pool, &src, Some("codex"), Some("gpt-6-luna")).await.unwrap();
        let copy = get_task(&pool, &clone_task_fields(&pool, &src).await.unwrap()).await.unwrap().unwrap();
        assert_eq!((copy.cli.as_deref(), copy.model.as_deref()), (Some("codex"), Some("gpt-6-luna")));
    }

    #[tokio::test]
        async fn clone_task_fields_errors_when_source_is_missing() {
        let pool = mem_pool().await;
        assert!(clone_task_fields(&pool, "nope").await.is_err());
    }

    #[tokio::test]
    async fn delete_task_also_deletes_its_attachment_rows() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        add_attachment(&pool, &id, "a", "/p/a").await.unwrap();
        delete_task(&pool, &id).await.unwrap();
        assert!(get_task(&pool, &id).await.unwrap().is_none());
        assert_eq!(list_attachments(&pool, &id).await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn interactive_flag_defaults_false_and_is_persisted_when_true() {
        let pool = mem_pool().await;
        let auto_id = create_task(&pool, "auto one", "", "/r", true, false).await.unwrap();
        let chat_id = create_task(&pool, "chat one", "", "/r", true, true).await.unwrap();
        assert!(!get_task(&pool, &auto_id).await.unwrap().unwrap().interactive);
        assert!(get_task(&pool, &chat_id).await.unwrap().unwrap().interactive);
    }

    #[tokio::test]
    async fn clone_task_fields_copies_the_interactive_flag() {
        let pool = mem_pool().await;
        let src = create_task(&pool, "chat one", "", "/r", true, true).await.unwrap();
        let new_id = clone_task_fields(&pool, &src).await.unwrap();
        assert!(get_task(&pool, &new_id).await.unwrap().unwrap().interactive);
    }
}

#[cfg(test)]
mod project_query_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn count_by_status_counts_only_that_status() {
        let pool = mem_pool().await;
        let a = create_task(&pool, "a", "", "/r", true, false).await.unwrap();
        create_task(&pool, "b", "", "/r", true, false).await.unwrap();
        move_task(&pool, &a, STATUS_QUEUED, 1.0).await.unwrap();

        assert_eq!(count_by_status(&pool, STATUS_PLANNING).await.unwrap(), 1);
        assert_eq!(count_by_status(&pool, STATUS_QUEUED).await.unwrap(), 1);
        assert_eq!(count_by_status(&pool, STATUS_RUNNING).await.unwrap(), 0);
        assert_eq!(count_by_status(&pool, STATUS_DONE).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn distinct_project_dirs_dedupes_and_sorts() {
        let pool = mem_pool().await;
        create_task(&pool, "a", "", "/b/api", true, false).await.unwrap();
        create_task(&pool, "b", "", "/a/web", true, false).await.unwrap();
        create_task(&pool, "c", "", "/b/api", true, false).await.unwrap();

        let dirs = distinct_project_dirs(&pool).await.unwrap();
        assert_eq!(dirs, vec!["/a/web".to_string(), "/b/api".to_string()]);
    }

    #[tokio::test]
    async fn distinct_project_dirs_skips_empty_strings() {
        let pool = mem_pool().await;
        create_task(&pool, "a", "", "", true, false).await.unwrap();
        create_task(&pool, "b", "", "/real", true, false).await.unwrap();
        assert_eq!(distinct_project_dirs(&pool).await.unwrap(), vec!["/real".to_string()]);
    }

    #[tokio::test]
    async fn distinct_labels_dedupes_and_sorts() {
        let pool = mem_pool().await;
        let a = create_task(&pool, "a", "", "/r", true, false).await.unwrap();
        let b = create_task(&pool, "b", "", "/r", true, false).await.unwrap();
        let c = create_task(&pool, "c", "", "/r", true, false).await.unwrap();
        set_label(&pool, &a, Some("緊急")).await.unwrap();
        set_label(&pool, &b, Some("文件")).await.unwrap();
        set_label(&pool, &c, Some("緊急")).await.unwrap();

        assert_eq!(distinct_labels(&pool).await.unwrap(), vec!["文件".to_string(), "緊急".to_string()]);
    }

    #[tokio::test]
    async fn distinct_labels_skips_null_and_empty() {
        let pool = mem_pool().await;
        let a = create_task(&pool, "a", "", "/r", true, false).await.unwrap();
        let b = create_task(&pool, "b", "", "/r", true, false).await.unwrap();
        set_label(&pool, &a, Some("")).await.unwrap();
        set_label(&pool, &b, Some("真的有分類")).await.unwrap();
        // 第三張卡從不呼叫 set_label，label 維持 NULL。
        create_task(&pool, "c", "", "/r", true, false).await.unwrap();

        assert_eq!(distinct_labels(&pool).await.unwrap(), vec!["真的有分類".to_string()]);
    }

    #[tokio::test]
    async fn rewrite_stored_paths_repoints_attachments_and_transcripts() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "a", "", "/r", true, false).await.unwrap();
        move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &id, "tab").await;
        finish_task(&pool, &id, "success", None, Some("/old/home/tasks/x/transcript.txt"))
            .await
            .unwrap();
        add_attachment(&pool, &id, "f.png", "/old/home/tasks/x/attachments/f.png")
            .await
            .unwrap();
        set_session_path(&pool, &id, "/old/home/tasks/x/session.jsonl").await.unwrap();

        rewrite_stored_paths(&pool, "/old/home", "/new/home").await.unwrap();

        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.transcript_path.as_deref(), Some("/new/home/tasks/x/transcript.txt"));
        assert_eq!(row.session_path.as_deref(), Some("/new/home/tasks/x/session.jsonl"));
        let atts = list_attachments(&pool, &id).await.unwrap();
        assert_eq!(atts[0].stored_path, "/new/home/tasks/x/attachments/f.png");
    }

    #[tokio::test]
    async fn rewrite_stored_paths_handles_non_ascii_and_wildcard_characters() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "a", "", "/r", true, false).await.unwrap();
        add_attachment(&pool, &id, "f.png", "/使用者/我_的/tasks/x/圖.png").await.unwrap();
        add_attachment(&pool, &id, "g.png", "/使用者/我X的/tasks/x/g.png").await.unwrap();
        rewrite_stored_paths(&pool, "/使用者/我_的", "/新").await.unwrap();
        let mut got = list_attachments(&pool, &id).await.unwrap().into_iter().map(|a| a.stored_path).collect::<Vec<_>>();
        got.sort();
        assert_eq!(got, ["/使用者/我X的/tasks/x/g.png", "/新/tasks/x/圖.png"]);
    }

    #[tokio::test]
    async fn rewrite_stored_paths_leaves_unrelated_paths_alone() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "a", "", "/r", true, false).await.unwrap();
        add_attachment(&pool, &id, "f.png", "/somewhere/else/f.png").await.unwrap();

        rewrite_stored_paths(&pool, "/old/home", "/new/home").await.unwrap();

        let atts = list_attachments(&pool, &id).await.unwrap();
        assert_eq!(atts[0].stored_path, "/somewhere/else/f.png");
    }
}

#[cfg(test)]
mod session_column_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        pool
    }

    async fn a_task(pool: &SqlitePool) -> String {
        create_task(pool, "t", "b", "/work/repo", true, false).await.unwrap()
    }

    #[tokio::test]
    async fn a_new_card_has_neither_session_id_nor_session_path() {
        let pool = mem_pool().await;
        let id = a_task(&pool).await;
        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.session_id, None);
        assert_eq!(row.session_path, None);
    }

    #[tokio::test]
    async fn set_session_id_round_trips() {
        let pool = mem_pool().await;
        let id = a_task(&pool).await;
        // 先放一個值進另一欄，這樣「只動這一欄」才驗得出來——不先設的話
        // session_path 本來就是 None，正確與錯誤的實作結果相同。
        set_session_path(&pool, &id, "/keep/me.jsonl").await.unwrap();

        set_session_id(&pool, &id, "3f2a-uuid").await.unwrap();

        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.session_id.as_deref(), Some("3f2a-uuid"));
        assert_eq!(row.session_path.as_deref(), Some("/keep/me.jsonl"), "動到了不該動的欄位");
    }

    #[tokio::test]
    async fn set_session_path_round_trips() {
        let pool = mem_pool().await;
        let id = a_task(&pool).await;
        set_session_path(&pool, &id, "/proj/tasks/x/session.jsonl").await.unwrap();
        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.session_path.as_deref(), Some("/proj/tasks/x/session.jsonl"));
    }

    /// 重新派工會產生新的 UUID 與新的 session 檔，session.jsonl 直接覆蓋——
    /// 舊的 `session_path` 不可以殘留下來讓 tasks_read_transcript 讀到上一次
    /// 執行的記錄。
    ///
    /// 但 `session_id` **要留著**：下一步的 `set_session_id` 本來就會覆寫它，
    /// 而清掉它在「Task 6 的順序日後被改動」或「某條派工路徑忘了呼叫
    /// set_session_id」時會讓完成的卡片永遠找不到自己的記錄——症狀正是這個
    /// 功能要消滅的那個「莫名其妙退回 transcript.txt」。這個不對稱是刻意的，
    /// 所以兩邊都要斷言，不是只驗被清掉的那一半。
    #[tokio::test]
    async fn claiming_for_dispatch_clears_the_previous_run_s_session_path() {
        let pool = mem_pool().await;
        let id = a_task(&pool).await;
        move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        set_session_path(&pool, &id, "/old/session.jsonl").await.unwrap();
        set_session_id(&pool, &id, "old-uuid").await.unwrap();

        assert!(claim_for_dispatch(&pool, &id).await.unwrap());

        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.session_path, None, "上一次執行的 session_path 殘留了");
        assert_eq!(
            row.session_id.as_deref(),
            Some("old-uuid"),
            "session_id 被清掉了——下一步的 set_session_id 會覆寫它，清它只會在派工路徑漏呼叫時害卡片找不到記錄"
        );
    }

    /// 現有使用者的 `tasks.db` 走的是 `ALTER TABLE` 那條路，不是
    /// `CREATE TABLE`——而其他測試全都建全新的記憶體資料庫，永遠只走後者。
    ///
    /// 這條路的錯誤是被 `let _ =` 刻意吞掉的，所以語句寫錯不會有任何訊號：
    /// 欄位沒加上去，`SELECT *` 配 `FromRow` 就找不到欄位，`get_task` 直接
    /// 失敗，看板對**每一個現有使用者**壞掉，而全部測試照樣綠。
    #[tokio::test]
    async fn init_schema_migrates_a_database_that_predates_the_session_columns() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();

        // 舊 schema：完全沒有 session_id / session_path。
        sqlx::query(
            "CREATE TABLE tasks (
                id              TEXT PRIMARY KEY NOT NULL,
                title           TEXT NOT NULL,
                body            TEXT NOT NULL DEFAULT '',
                project_dir     TEXT NOT NULL,
                status          TEXT NOT NULL DEFAULT 'planning',
                parallel_ok     INTEGER NOT NULL DEFAULT 1,
                interactive     INTEGER NOT NULL DEFAULT 0,
                sort_order      REAL NOT NULL DEFAULT 0,
                outcome         TEXT,
                tab_id          TEXT,
                transcript_path TEXT,
                error_message   TEXT,
                created_at      TEXT NOT NULL DEFAULT (datetime('now')),
                dispatched_at   INTEGER,
                finished_at     INTEGER,
                ai_summary      TEXT,
                archived_at     INTEGER
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO tasks (id, title, body, project_dir) VALUES ('old1', 't', 'b', '/work/repo')")
            .execute(&pool)
            .await
            .unwrap();

        // 這一步必須把兩個新欄位補上去。
        crate::tasks::init_schema(&pool).await.unwrap();

        // 讀得回來就證明欄位真的加上去了——`SELECT *` 配 `FromRow` 在欄位
        // 缺席時會直接失敗，所以這個 unwrap 就是斷言本身。
        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.session_id, None);
        assert_eq!(row.session_path, None);
        assert_eq!(row.title, "t", "舊資料不該在遷移中掉失");

        // 遷移之後 setter 也要真的能寫。
        set_session_path(&pool, "old1", "/p/session.jsonl").await.unwrap();
        assert_eq!(
            get_task(&pool, "old1").await.unwrap().unwrap().session_path.as_deref(),
            Some("/p/session.jsonl")
        );
    }

    /// 舊資料庫沒有 `isolate_worktree` 欄位時，`init_schema` 要能補上，而且
    /// 舊資料要讀成 `None`（＝沿用全域）。`ALTER TABLE` 失敗會被 `let _ =`
    /// 刻意吞掉，所以欄位名稱打錯不會有任何訊號，只能靠這種測試抓。
    #[tokio::test]
    async fn init_schema_migrates_a_database_that_predates_isolate_worktree() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();

        // 只缺 isolate_worktree 的舊 schema。其餘欄位一定要齊全——
        // `init_schema` 的 CREATE TABLE 帶 IF NOT EXISTS，表已存在時整段跳過，
        // 只有明確寫了 ALTER TABLE 的欄位才會被補上。
        sqlx::query(
            "CREATE TABLE tasks (
                id              TEXT PRIMARY KEY NOT NULL,
                title           TEXT NOT NULL,
                body            TEXT NOT NULL DEFAULT '',
                project_dir     TEXT NOT NULL,
                status          TEXT NOT NULL DEFAULT 'planning',
                parallel_ok     INTEGER NOT NULL DEFAULT 1,
                interactive     INTEGER NOT NULL DEFAULT 0,
                sort_order      REAL NOT NULL DEFAULT 0,
                outcome         TEXT,
                tab_id          TEXT,
                transcript_path TEXT,
                error_message   TEXT,
                created_at      TEXT NOT NULL DEFAULT (datetime('now')),
                dispatched_at   INTEGER,
                finished_at     INTEGER,
                ai_summary      TEXT,
                archived_at     INTEGER,
                session_id      TEXT,
                session_path    TEXT,
                use_bridge      INTEGER NOT NULL DEFAULT 0,
                bridge_tiers    TEXT,
                label           TEXT,
                worktree_path   TEXT,
                worktree_branch TEXT
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO tasks (id, title, body, project_dir) VALUES ('old1', 't', 'b', '/work/repo')")
            .execute(&pool)
            .await
            .unwrap();

        crate::tasks::init_schema(&pool).await.unwrap();

        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.isolate_worktree, None, "舊卡片應該是沿用全域，不是被寫死成某個值");

        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        assert_eq!(
            get_task(&pool, &id).await.unwrap().unwrap().isolate_worktree,
            None,
            "新卡片預設也是沿用全域"
        );

        set_isolate_worktree(&pool, &id, Some(false)).await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().isolate_worktree, Some(false));

        set_isolate_worktree(&pool, &id, Some(true)).await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().isolate_worktree, Some(true));

        // 回到「沿用全域」也要存得回去，不能只能單向設定。
        set_isolate_worktree(&pool, &id, None).await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().isolate_worktree, None);
    }

    /// 舊資料庫沒有 worktree_path/worktree_branch 時，`init_schema` 要能
    /// 補上這兩個欄位而不報錯，且既有資料的這兩欄應該是 NULL。
    #[tokio::test]
    async fn init_schema_migrates_a_database_that_predates_the_worktree_columns() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();

        // 完整但沒有 worktree_path/worktree_branch 欄位的舊 schema。
        sqlx::query(
            "CREATE TABLE tasks (
                id              TEXT PRIMARY KEY NOT NULL,
                title           TEXT NOT NULL,
                body            TEXT NOT NULL DEFAULT '',
                project_dir     TEXT NOT NULL,
                status          TEXT NOT NULL DEFAULT 'planning',
                parallel_ok     INTEGER NOT NULL DEFAULT 1,
                interactive     INTEGER NOT NULL DEFAULT 0,
                sort_order      REAL NOT NULL DEFAULT 0,
                outcome         TEXT,
                tab_id          TEXT,
                transcript_path TEXT,
                error_message   TEXT,
                created_at      TEXT NOT NULL DEFAULT (datetime('now')),
                dispatched_at   INTEGER,
                finished_at     INTEGER,
                ai_summary      TEXT,
                archived_at     INTEGER,
                session_id      TEXT,
                session_path    TEXT,
                use_bridge      INTEGER NOT NULL DEFAULT 0,
                bridge_tiers    TEXT,
                label           TEXT
            )",
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query("INSERT INTO tasks (id, title, body, project_dir) VALUES ('old1', 't', 'b', '/work/repo')")
            .execute(&pool)
            .await
            .unwrap();

        crate::tasks::init_schema(&pool).await.unwrap();

        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.worktree_path, None, "舊資料遷移後應該是 NULL，不是欄位缺席");
        assert_eq!(row.worktree_branch, None);

        set_worktree(&pool, "old1", "/tmp/wt", "aiterm-task/old1").await.unwrap();
        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.worktree_path.as_deref(), Some("/tmp/wt"));
        assert_eq!(row.worktree_branch.as_deref(), Some("aiterm-task/old1"));

        clear_worktree(&pool, "old1").await.unwrap();
        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.worktree_path, None);
        assert_eq!(row.worktree_branch, None);
    }

    #[tokio::test]
    async fn requeue_failed_puts_the_same_card_back_and_clears_the_last_run() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        move_task(&pool, &id, STATUS_QUEUED, 5.0).await.unwrap();
        dispatch_for_test(&pool, &id, "tab").await;
        finish_task(&pool, &id, "failed", Some("boom"), Some("/x")).await.unwrap();

        requeue_failed(&pool, &id, -1.0).await.unwrap();

        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.status, STATUS_QUEUED);
        assert_eq!((row.outcome, row.error_message, row.tab_id), (None, None, None));
        assert_eq!(row.sort_order, -1.0);
        assert!(requeue_failed(&pool, &id, 0.0).await.is_err(), "不是 done 的卡片不能重試");

        let ok = create_task(&pool, "ok", "", "/r", true, false).await.unwrap();
        move_task(&pool, &ok, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &ok, "tab2").await;
        finish_task(&pool, &ok, "success", None, None).await.unwrap();
        assert!(requeue_failed(&pool, &ok, 0.0).await.is_err(), "成功的卡片不能重試");
    }

    /// 審查卡／拆解卡的 `start_sha..end_sha` 是受審範圍（建卡時寫入的輸入），
    /// 不是執行結果；重試清掉它，卡片就再也派不出去（「審查卡沒有受審版本」）。
    /// 工作卡的 `end_sha` 是上一次的產出，照舊清掉。
    #[tokio::test]
    async fn requeue_failed_keeps_the_reviewed_range_of_review_and_plan_cards() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        let mut ids = Vec::new();
        for kind in ["review", "plan", "work"] {
            let id = create_task(&pool, kind, "", "/r", true, false).await.unwrap();
            sqlx::query("UPDATE tasks SET card_kind = ? WHERE id = ?").bind(kind).bind(&id).execute(&pool).await.unwrap();
            move_task(&pool, &id, STATUS_QUEUED, 5.0).await.unwrap();
            dispatch_for_test(&pool, &id, &format!("tab-{kind}")).await;
            set_start_sha(&pool, &id, "s0").await.unwrap();
            set_end_sha(&pool, &id, "e1").await.unwrap();
            finish_task(&pool, &id, "cancelled", Some("app 重啟，工作已中斷"), None).await.unwrap();
            requeue_failed(&pool, &id, -1.0).await.unwrap();
            ids.push(id);
        }
        let end = |i: usize| {
            let pool = pool.clone();
            let id = ids[i].clone();
            async move { get_task(&pool, &id).await.unwrap().unwrap().end_sha }
        };
        assert_eq!(end(0).await.as_deref(), Some("e1"), "審查卡");
        assert_eq!(end(1).await.as_deref(), Some("e1"), "拆解卡");
        assert_eq!(end(2).await, None, "工作卡");
    }

    /// Agent 協作之前的資料庫：沒有 `agents` 表、也沒有 `agent_id`/
    /// `start_sha`/`end_sha`。`ALTER TABLE` 的失敗會被吞掉，欄位名打錯
    /// 不會有任何訊號，所以要實際讀寫一次。
    #[tokio::test]
    async fn init_schema_migrates_a_database_that_predates_agents() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE tasks (
                id              TEXT PRIMARY KEY NOT NULL,
                title           TEXT NOT NULL,
                body            TEXT NOT NULL DEFAULT '',
                project_dir     TEXT NOT NULL,
                status          TEXT NOT NULL DEFAULT 'planning',
                parallel_ok     INTEGER NOT NULL DEFAULT 1,
                interactive     INTEGER NOT NULL DEFAULT 0,
                sort_order      REAL NOT NULL DEFAULT 0,
                outcome         TEXT,
                tab_id          TEXT,
                transcript_path TEXT,
                error_message   TEXT,
                created_at      TEXT NOT NULL DEFAULT (datetime('now')),
                dispatched_at   INTEGER,
                finished_at     INTEGER,
                ai_summary      TEXT,
                archived_at     INTEGER,
                session_id      TEXT,
                session_path    TEXT,
                use_bridge      INTEGER NOT NULL DEFAULT 0,
                bridge_tiers    TEXT,
                label           TEXT,
                worktree_path   TEXT,
                worktree_branch TEXT,
                isolate_worktree INTEGER
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO tasks (id, title, body, project_dir) VALUES ('old1', 't', 'b', '/work/repo')")
            .execute(&pool)
            .await
            .unwrap();

        crate::tasks::init_schema(&pool).await.unwrap();

        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.agent_id, None);
        assert_eq!(row.start_sha, None);
        assert_eq!(row.end_sha, None);

        set_start_sha(&pool, "old1", "aaa").await.unwrap();
        set_end_sha(&pool, "old1", "bbb").await.unwrap();
        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.start_sha.as_deref(), Some("aaa"));
        assert_eq!(row.end_sha.as_deref(), Some("bbb"));

        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agents").fetch_one(&pool).await.unwrap();
        assert_eq!(n, 0);

        // 第二期欄位
        assert_eq!(row.card_kind, "work");
        assert_eq!((row.module_id, row.review_of, row.verdict), (None, None, None));
        assert!(!row.module_override);

        // 相依關係，見 docs/superpowers/specs/2026-10-16-agent-task-dependencies-design.md。
        assert_eq!((row.depends_on, row.assigned_from, row.assigned_at, row.premerged), (None, None, None, None));
        sqlx::query("UPDATE tasks SET depends_on = '[\"a\"]', assigned_from = 'x', assigned_at = 5, premerged = '[\"a\"]' WHERE id = 'old1'")
            .execute(&pool)
            .await
            .unwrap();
        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.depends_on.as_deref(), Some("[\"a\"]"));
        assert_eq!((row.assigned_from.as_deref(), row.assigned_at), (Some("x"), Some(5)));
        assert_eq!(row.premerged.as_deref(), Some("[\"a\"]"));
    }

    /// 舊資料庫（沒有 `label` 欄位）跑過 `init_schema` 之後必須能補上這個
    /// 欄位並正常讀寫——跟上面的 session 欄位遷移測試同一個理由：
    /// `ALTER TABLE` 失敗會被 `let _ =` 刻意吞掉，錯字不會有任何訊號。
    #[tokio::test]
    async fn init_schema_migrates_a_database_that_predates_the_label_column() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();

        // 完整但沒有 label 欄位的舊 schema。
        sqlx::query(
            "CREATE TABLE tasks (
                id              TEXT PRIMARY KEY NOT NULL,
                title           TEXT NOT NULL,
                body            TEXT NOT NULL DEFAULT '',
                project_dir     TEXT NOT NULL,
                status          TEXT NOT NULL DEFAULT 'planning',
                parallel_ok     INTEGER NOT NULL DEFAULT 1,
                interactive     INTEGER NOT NULL DEFAULT 0,
                sort_order      REAL NOT NULL DEFAULT 0,
                outcome         TEXT,
                tab_id          TEXT,
                transcript_path TEXT,
                error_message   TEXT,
                created_at      TEXT NOT NULL DEFAULT (datetime('now')),
                dispatched_at   INTEGER,
                finished_at     INTEGER,
                ai_summary      TEXT,
                archived_at     INTEGER,
                session_id      TEXT,
                session_path    TEXT,
                use_bridge      INTEGER NOT NULL DEFAULT 0,
                bridge_tiers    TEXT
            )",
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query("INSERT INTO tasks (id, title, body, project_dir) VALUES ('old1', 't', 'b', '/work/repo')")
            .execute(&pool)
            .await
            .unwrap();

        crate::tasks::init_schema(&pool).await.unwrap();

        let row = get_task(&pool, "old1").await.unwrap().unwrap();
        assert_eq!(row.label, None, "舊資料遷移後 label 應該是 NULL，不是欄位缺席");

        set_label(&pool, "old1", Some("緊急")).await.unwrap();
        assert_eq!(get_task(&pool, "old1").await.unwrap().unwrap().label.as_deref(), Some("緊急"));
    }
}

#[cfg(test)]
mod claim_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        pool
    }

    async fn queued_card(pool: &SqlitePool) -> String {
        let id = create_task(pool, "t", "", "/r", true, false).await.unwrap();
        move_task(pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        id
    }

    #[tokio::test]
    async fn claiming_a_queued_card_marks_it_running() {
        let pool = mem_pool().await;
        let id = queued_card(&pool).await;
        assert!(claim_for_dispatch(&pool, &id).await.unwrap());

        let row = get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!(row.status, STATUS_RUNNING);
        assert!(row.dispatched_at.is_some());
    }

    /// 這是整個修正的重點：派工要等 claude 的 TUI 起來，最久 30 秒。
    /// 在那之前卡片若還留在 queued，第二次掃描就會再派一次同一張卡——
    /// 實機出現過同一張卡開出兩個 claude 行程。先原子地認領就不可能。
    #[tokio::test]
    async fn a_card_can_only_be_claimed_once() {
        let pool = mem_pool().await;
        let id = queued_card(&pool).await;
        assert!(claim_for_dispatch(&pool, &id).await.unwrap());
        assert!(
            !claim_for_dispatch(&pool, &id).await.unwrap(),
            "已經被認領的卡片不可以再被認領一次"
        );
    }

    #[tokio::test]
    async fn a_card_that_is_not_queued_cannot_be_claimed() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        // 還在 planning
        assert!(!claim_for_dispatch(&pool, &id).await.unwrap());
    }

    /// 認領時就清掉上一次執行的摘要：舊摘要描述的是上一次的執行。
    #[tokio::test]
    async fn claiming_clears_a_stale_summary() {
        let pool = mem_pool().await;
        let id = queued_card(&pool).await;
        set_summary(&pool, &id, "上一次執行的摘要").await.unwrap();
        assert!(claim_for_dispatch(&pool, &id).await.unwrap());
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().ai_summary, None);
    }

    #[tokio::test]
    async fn set_tab_id_records_which_tab_the_card_is_running_in() {
        let pool = mem_pool().await;
        let id = queued_card(&pool).await;
        claim_for_dispatch(&pool, &id).await.unwrap();
        set_tab_id(&pool, &id, "tab-9").await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().tab_id.as_deref(), Some("tab-9"));
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn a_new_task_has_no_summary() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        assert_eq!(get_task(&pool, &id).await.unwrap().unwrap().ai_summary, None);
    }

    #[tokio::test]
    async fn set_summary_round_trips() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        set_summary(&pool, &id, "做了 A 和 B，結果成功").await.unwrap();
        assert_eq!(
            get_task(&pool, &id).await.unwrap().unwrap().ai_summary.as_deref(),
            Some("做了 A 和 B，結果成功")
        );
    }

    #[tokio::test]
    async fn re_dispatching_clears_a_stale_summary() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        move_task(&pool, &id, STATUS_QUEUED, 1.0).await.unwrap();
        dispatch_for_test(&pool, &id, "tab-1").await;
        finish_task(&pool, &id, "success", None, None).await.unwrap();
        set_summary(&pool, &id, "第一次執行的摘要").await.unwrap();

        sqlx::query("UPDATE tasks SET status = 'queued' WHERE id = ?")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        dispatch_for_test(&pool, &id, "tab-2").await;

        assert_eq!(
            get_task(&pool, &id).await.unwrap().unwrap().ai_summary,
            None,
            "重新派工後不可留著上一次執行的摘要"
        );
    }

    #[tokio::test]
    async fn a_cloned_task_does_not_inherit_the_summary() {
        let pool = mem_pool().await;
        let id = create_task(&pool, "t", "", "/r", true, false).await.unwrap();
        set_summary(&pool, &id, "原卡片的摘要").await.unwrap();
        let clone_id = clone_task_fields(&pool, &id).await.unwrap();
        assert_eq!(get_task(&pool, &clone_id).await.unwrap().unwrap().ai_summary, None);
    }
}
