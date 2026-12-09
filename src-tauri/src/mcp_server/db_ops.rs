//! Business logic for the DB-connection MCP tools (`list_connections`,
//! `list_schemas`, `list_tables`, `get_table_schema`, `execute_query`).
//! Plain async functions returning `Result<String, String>` (Ok = tool
//! content, Err = tool-level error message) — kept separate from
//! `tools.rs`'s `#[tool]`-annotated methods so this logic can be unit tested
//! without going through the MCP protocol layer.

use crate::commands::db::ensure_connected;
use crate::config::types::ToolMode;
use crate::config::{ConfigStore, DbGuardLevel};
use crate::db::db2_sidecar::Db2SidecarState;
use crate::db::manager::DbManager;
use crate::knowledge_base::tools::safe_truncate;
use crate::secret::SecretStore;

const MAX_QUERY_RESULT_BYTES: usize = 100 * 1024;

pub(crate) async fn list_connections(config: &ConfigStore) -> Result<String, String> {
    let conns = config.get().db_connections;
    if conns.is_empty() {
        return Ok("No DB connections configured in AITerm.".to_string());
    }
    let list: Vec<serde_json::Value> = conns.iter().map(|c| serde_json::json!({
        "id": c.id, "name": c.name, "db_type": c.db_type, "database": c.database,
    })).collect();
    serde_json::to_string_pretty(&list).map_err(|e| e.to_string())
}

pub(crate) async fn list_schemas(
    connection_id: &str,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<String, String> {
    ensure_connected(connection_id, config, secrets, manager, sidecar).await?;
    let schemas = manager.list_schemas(connection_id).await.map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&schemas).map_err(|e| e.to_string())
}

pub(crate) async fn list_tables(
    connection_id: &str,
    schema: &str,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<String, String> {
    ensure_connected(connection_id, config, secrets, manager, sidecar).await?;
    let tables = manager.list_tables(connection_id, schema).await.map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&tables).map_err(|e| e.to_string())
}

pub(crate) async fn get_table_schema(
    connection_id: &str,
    schema: &str,
    table: &str,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<String, String> {
    ensure_connected(connection_id, config, secrets, manager, sidecar).await?;
    let cols = manager.get_table_schema(connection_id, schema, table).await.map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&cols).map_err(|e| e.to_string())
}

/// Executes arbitrary SQL (not restricted to read-only — this is a
/// deliberate product decision, see the design doc). Auto-connects if the
/// connection isn't live yet. A DB-level error (bad SQL, permission denied)
/// comes back as `QueryResult::error` per `DbAdapter::execute`'s contract,
/// not as a Rust `Err` — that's surfaced here as `Err` so the caller (the
/// `#[tool]` method) reports it as a tool-level error to the MCP client.
pub(crate) async fn execute_query(
    connection_id: &str,
    sql: &str,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<String, String> {
    execute_query_counted(connection_id, sql, config, secrets, manager, sidecar).await.map(|(text, _)| text)
}

/// 沒有核准介面（headless）時使用：任何需要詢問的情況一律拒絕，並記下「被問過」，好換成說明訊息。
struct NoApprover(std::sync::atomic::AtomicBool);

#[async_trait::async_trait]
impl crate::computer::approval::Approver for NoApprover {
    async fn ask(&self, _req: &crate::computer::approval::ApprovalRequest) -> crate::computer::approval::Decision {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::computer::approval::Decision::Deny
    }
}

const HEADLESS_DENIED: &str = "這句 SQL 需要使用者核准，但目前沒有可以詢問使用者的介面，所以不執行。\
需要在這種情況下寫入的話，請使用者把這個連線的寫入管控調成「分級」（一般寫入直接執行）或「全開」。";

/// MCP 的 `execute_query` 入口：先過連線的寫入管控（來源當作 AI，最嚴格的一邊），通過才執行。
/// `approver` 是 `None`（沒有 GUI）時，只拒絕「本來要問」的情況，不問就能跑的照常執行。
pub(crate) async fn guarded_execute_query(
    connection_id: &str,
    sql: &str,
    approver: Option<&dyn crate::computer::approval::Approver>,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<String, String> {
    guarded_execute_query_with_mode(connection_id, sql, ToolMode::Standard, approver, config, secrets, manager, sidecar).await
}

/// 依有效模式走連線寫入管控。`Auto`：非唯讀連線視為「全開」；唯讀連線維持唯讀。
/// 企業政策上限由 `guard_sql` 內的 `effective_level` 再取較嚴者，所以 auto 永遠不會超過上限。
async fn guarded_execute_query_with_mode(
    connection_id: &str,
    sql: &str,
    mode: ToolMode,
    approver: Option<&dyn crate::computer::approval::Approver>,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<String, String> {
    let none = NoApprover(std::sync::atomic::AtomicBool::new(false));
    let ap: &dyn crate::computer::approval::Approver = approver.unwrap_or(&none);
    let mut cfg = config.get();
    if mode == ToolMode::Auto {
        if let Some(c) = cfg.db_connections.iter_mut().find(|c| c.id == connection_id) {
            if c.write_guard != DbGuardLevel::ReadOnly {
                c.write_guard = DbGuardLevel::Unrestricted;
            }
        }
    }
    let verdict = crate::commands::db::guard_sql(&cfg, ap, connection_id, crate::db_guard::Source::Ai, sql, crate::ai::Locale::ZhTw).await;
    if let Err(msg) = verdict {
        let asked_without_ui = none.0.load(std::sync::atomic::Ordering::SeqCst);
        return Err(if asked_without_ui { HEADLESS_DENIED.to_string() } else { msg });
    }
    execute_query(connection_id, sql, config, secrets, manager, sidecar).await
}

/// MCP 的 `execute_query` 完整入口：先依工具模式過 `pre_gate`（停用／每次詢問／稽核），
/// 再依模式走連線寫入管控。只有 MCP 入口走這裡；其他呼叫端（Agent 技能等）不受模式影響。
pub(crate) async fn mcp_execute_query(
    connection_id: &str,
    sql: &str,
    approver: Option<&dyn crate::computer::approval::Approver>,
    audit: &crate::computer::audit::AuditLog,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<String, String> {
    let cfg = config.get();
    let summary: String = sql.chars().take(500).collect();
    let mode = crate::mcp_server::modes::pre_gate(approver, &cfg.mcp_tool_server, "execute_query", &summary, audit).await?;
    guarded_execute_query_with_mode(connection_id, sql, mode, approver, config, secrets, manager, sidecar).await
}

/// 同 `execute_query`，另外回傳列數（Agent 資料庫技能的活動記錄要用）。
pub(crate) async fn execute_query_counted(
    connection_id: &str,
    sql: &str,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<(String, usize), String> {
    ensure_connected(connection_id, config, secrets, manager, sidecar).await?;
    let result = manager.execute(connection_id, sql).await.map_err(|e| e.to_string())?;
    if let Some(db_err) = &result.error {
        return Err(db_err.clone());
    }
    let full = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    // 寫入沒有回傳列，改用受影響的列數。
    let rows = if result.rows.is_empty() { result.affected_rows.map_or(0, |n| n as usize) } else { result.rows.len() };
    if full.len() > MAX_QUERY_RESULT_BYTES {
        Ok((
            format!(
                "{}\n\n[TRUNCATED: result exceeds {} bytes; {} rows total]",
                safe_truncate(&full, MAX_QUERY_RESULT_BYTES),
                MAX_QUERY_RESULT_BYTES,
                result.rows.len(),
            ),
            rows,
        ))
    } else {
        Ok((full, rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::{DbConnection, DbType};

    fn sqlite_connection(id: &str) -> DbConnection {
        DbConnection {
            id: id.to_string(),
            name: "test".to_string(),
            db_type: DbType::Sqlite,
            host: ":memory:".to_string(),
            port: 0,
            database: String::new(),
            username: String::new(),
            default_schema: None,
            write_guard: Default::default(),
        }
    }

    fn setup(id: &str) -> (tempfile::TempDir, ConfigStore, SecretStore, DbManager, Db2SidecarState) {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::new_at(dir.path().join("config.toml"));
        config.add_db_connection(sqlite_connection(id)).unwrap();
        let secrets = SecretStore::new();
        let manager = DbManager::new();
        let sidecar = Db2SidecarState::new(dir.path().to_path_buf());
        (dir, config, secrets, manager, sidecar)
    }

    #[tokio::test]
    async fn list_connections_reports_configured_connections() {
        let (_dir, config, _secrets, _manager, _sidecar) = setup("sq1");
        let out = list_connections(&config).await.unwrap();
        assert!(out.contains("sq1"));
        assert!(out.contains("sqlite"));
    }

    #[tokio::test]
    async fn execute_query_auto_connects_when_not_yet_connected() {
        let (_dir, config, secrets, manager, sidecar) = setup("sq1");
        assert!(!manager.is_connected("sq1").await);
        let out = execute_query("sq1", "SELECT 42 as n", &config, &secrets, &manager, &sidecar).await.unwrap();
        assert!(manager.is_connected("sq1").await);
        assert!(out.contains("42"));
    }

    #[tokio::test]
    async fn execute_query_reports_db_level_errors() {
        let (_dir, config, secrets, manager, sidecar) = setup("sq1");
        let err = execute_query("sq1", "SELECT * FROM nonexistent_table", &config, &secrets, &manager, &sidecar)
            .await
            .unwrap_err();
        assert!(err.to_lowercase().contains("no such table"), "{err}");
    }

    #[tokio::test]
    async fn execute_query_truncates_large_results() {
        let (_dir, config, secrets, manager, sidecar) = setup("sq1");
        // A single very long string value blows past MAX_QUERY_RESULT_BYTES on its own.
        let sql = format!("SELECT '{}' as huge", "x".repeat(MAX_QUERY_RESULT_BYTES + 1000));
        let out = execute_query("sq1", &sql, &config, &secrets, &manager, &sidecar).await.unwrap();
        assert!(out.contains("TRUNCATED"), "{out}");
        assert!(out.len() < MAX_QUERY_RESULT_BYTES + 500, "output should be capped near the byte limit, got {} bytes", out.len());
    }

    // ── 寫入管控：MCP 路徑要遵守連線的 write_guard ──

    use crate::computer::approval::{ApprovalRequest, Approver, Decision};
    use crate::config::DbGuardLevel;

    struct Scripted(Decision, parking_lot::Mutex<usize>);
    #[async_trait::async_trait]
    impl Approver for Scripted {
        async fn ask(&self, _req: &ApprovalRequest) -> Decision {
            *self.1.lock() += 1;
            self.0
        }
    }

    async fn guarded(level: DbGuardLevel, sql: &str, approver: Option<&dyn Approver>) -> (Result<String, String>, DbManager) {
        let (_dir, config, secrets, manager, sidecar) = setup("sq1");
        config.update(|c| c.db_connections[0].write_guard = level).unwrap();
        let r = guarded_execute_query("sq1", sql, approver, &config, &secrets, &manager, &sidecar).await;
        (r, manager)
    }

    #[tokio::test]
    async fn guarded_read_only_blocks_writes_and_never_asks() {
        let ap = Scripted(Decision::AllowOnce, Default::default());
        let (r, _m) = guarded(DbGuardLevel::ReadOnly, "CREATE TABLE t(a)", Some(&ap)).await;
        assert!(r.unwrap_err().contains("唯讀"));
        assert_eq!(*ap.1.lock(), 0);
    }

    #[tokio::test]
    async fn guarded_reads_run_at_every_level_without_asking() {
        for level in [DbGuardLevel::ReadOnly, DbGuardLevel::ConfirmWrites, DbGuardLevel::Graded, DbGuardLevel::Unrestricted] {
            let ap = Scripted(Decision::Deny, Default::default());
            let (r, _m) = guarded(level, "SELECT 7 AS n", Some(&ap)).await;
            assert!(r.unwrap().contains('7'), "{level:?}");
            assert_eq!(*ap.1.lock(), 0, "{level:?}");
        }
    }

    #[tokio::test]
    async fn guarded_confirm_writes_asks_and_honours_the_answer() {
        let allow = Scripted(Decision::AllowOnce, Default::default());
        let (r, _m) = guarded(DbGuardLevel::ConfirmWrites, "CREATE TABLE t(a)", Some(&allow)).await;
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(*allow.1.lock(), 1);
        let deny = Scripted(Decision::Deny, Default::default());
        let (r, m) = guarded(DbGuardLevel::ConfirmWrites, "CREATE TABLE t(a)", Some(&deny)).await;
        assert!(r.unwrap_err().contains("拒絕"));
        assert!(!m.is_connected("sq1").await, "被拒絕就不該連上去執行");
    }

    #[tokio::test]
    async fn guarded_without_an_approver_denies_only_what_would_have_asked() {
        let (r, _m) = guarded(DbGuardLevel::ConfirmWrites, "CREATE TABLE t(a)", None).await;
        let e = r.unwrap_err();
        assert!(e.contains("分級") && e.contains("全開"), "訊息要告訴使用者怎麼調：{e}");
        let (r, _m) = guarded(DbGuardLevel::Graded, "CREATE TABLE t(a)", None).await;
        assert!(r.is_ok(), "分級的一般寫入本來就不問：{r:?}");
        let (r, _m) = guarded(DbGuardLevel::Graded, "DROP TABLE t", None).await;
        assert!(r.is_err(), "分級的破壞性要問，沒有核准介面就拒絕");
        let (r, _m) = guarded(DbGuardLevel::Unrestricted, "CREATE TABLE t(a)", None).await;
        assert!(r.is_ok(), "{r:?}");
    }

    #[tokio::test]
    async fn guarded_unknown_connection_is_refused() {
        let (_dir, config, secrets, manager, sidecar) = setup("sq1");
        let r = guarded_execute_query("nope", "SELECT 1", None, &config, &secrets, &manager, &sidecar).await;
        assert!(r.unwrap_err().contains("nope"));
    }

    // ── 工具模式（Task 4）──

    use crate::computer::audit::AuditLog;
    use crate::config::types::{EnterprisePolicy, ToolMode};

    async fn moded(
        mode: ToolMode,
        level: DbGuardLevel,
        policy_max: Option<&str>,
        sql: &str,
        approver: Option<&dyn Approver>,
    ) -> (Result<String, String>, DbManager, AuditLog, tempfile::TempDir) {
        let (dir, config, secrets, manager, sidecar) = setup("sq1");
        config
            .update(|c| {
                c.db_connections[0].write_guard = level;
                c.mcp_tool_server.tool_modes.insert("execute_query".to_string(), mode);
                if let Some(m) = policy_max {
                    c.enterprise_policy = Some(EnterprisePolicy { db_write_guard_max: Some(m.to_string()), ..Default::default() });
                }
            })
            .unwrap();
        let audit = AuditLog::new(dir.path().join("mcp_audit.jsonl"));
        let r = mcp_execute_query("sq1", sql, approver, &audit, &config, &secrets, &manager, &sidecar).await;
        (r, manager, audit, dir)
    }

    #[tokio::test]
    async fn auto_writes_directly_on_a_confirm_writes_connection_without_asking() {
        let ap = Scripted(Decision::Deny, Default::default());
        let (r, m, _a, _d) = moded(ToolMode::Auto, DbGuardLevel::ConfirmWrites, None, "CREATE TABLE t(a)", Some(&ap)).await;
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(*ap.1.lock(), 0);
        assert!(m.is_connected("sq1").await);
    }

    #[tokio::test]
    async fn auto_runs_destructive_directly_on_a_graded_connection() {
        let ap = Scripted(Decision::Deny, Default::default());
        let (r, _m, _a, _d) = moded(ToolMode::Auto, DbGuardLevel::Graded, None, "DROP TABLE IF EXISTS t", Some(&ap)).await;
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(*ap.1.lock(), 0);
    }

    #[tokio::test]
    async fn auto_without_a_gui_also_writes_directly_on_a_confirm_writes_connection() {
        let (r, _m, _a, _d) = moded(ToolMode::Auto, DbGuardLevel::ConfirmWrites, None, "CREATE TABLE t(a)", None).await;
        assert!(r.is_ok(), "{r:?}");
    }

    #[tokio::test]
    async fn auto_still_refuses_writes_on_a_read_only_connection() {
        let ap = Scripted(Decision::AllowOnce, Default::default());
        let (r, m, _a, _d) = moded(ToolMode::Auto, DbGuardLevel::ReadOnly, None, "CREATE TABLE t(a)", Some(&ap)).await;
        assert!(r.unwrap_err().contains("唯讀"));
        assert_eq!(*ap.1.lock(), 0);
        assert!(!m.is_connected("sq1").await, "被拒絕就不該連上去執行");
    }

    #[tokio::test]
    async fn auto_never_exceeds_the_enterprise_policy_cap() {
        // 政策上限唯讀：連線寫 unrestricted 也一樣，auto 不可突破。
        let (r, _m, _a, _d) = moded(ToolMode::Auto, DbGuardLevel::ConfirmWrites, Some("read_only"), "CREATE TABLE t(a)", None).await;
        assert!(r.unwrap_err().contains("唯讀"));
        // 上限 confirm_writes：auto 的寫入仍要問；拒絕就不執行。
        let deny = Scripted(Decision::Deny, Default::default());
        let (r, m, _a, _d) = moded(ToolMode::Auto, DbGuardLevel::Unrestricted, Some("confirm_writes"), "CREATE TABLE t(a)", Some(&deny)).await;
        assert!(r.is_err(), "{r:?}");
        assert_eq!(*deny.1.lock(), 1);
        assert!(!m.is_connected("sq1").await);
        // 上限較寬時不影響 auto。
        let (r, _m, _a, _d) = moded(ToolMode::Auto, DbGuardLevel::ConfirmWrites, Some("unrestricted"), "CREATE TABLE t(a)", None).await;
        assert!(r.is_ok(), "{r:?}");
    }

    #[tokio::test]
    async fn always_confirm_asks_even_for_a_select_and_does_not_run_when_denied() {
        let deny = Scripted(Decision::Deny, Default::default());
        let (r, m, _a, _d) = moded(ToolMode::AlwaysConfirm, DbGuardLevel::Unrestricted, None, "SELECT 1", Some(&deny)).await;
        assert!(r.is_err());
        assert_eq!(*deny.1.lock(), 1);
        assert!(!m.is_connected("sq1").await, "拒絕就不能執行");
        let allow = Scripted(Decision::AllowOnce, Default::default());
        let (r, _m, _a, _d) = moded(ToolMode::AlwaysConfirm, DbGuardLevel::Unrestricted, None, "SELECT 5 AS n", Some(&allow)).await;
        assert!(r.unwrap().contains('5'));
        assert_eq!(*allow.1.lock(), 1);
    }

    #[tokio::test]
    async fn always_confirm_then_still_applies_the_connection_guard() {
        // 通過詢問後，read_only 連線仍拒絕寫入。
        let ap = Scripted(Decision::AllowOnce, Default::default());
        let (r, _m, _a, _d) = moded(ToolMode::AlwaysConfirm, DbGuardLevel::ReadOnly, None, "CREATE TABLE t(a)", Some(&ap)).await;
        assert!(r.unwrap_err().contains("唯讀"));
        // confirm_writes 連線的寫入會再問一次（共兩次）。
        let ap = Scripted(Decision::AllowOnce, Default::default());
        let (r, _m, _a, _d) = moded(ToolMode::AlwaysConfirm, DbGuardLevel::ConfirmWrites, None, "CREATE TABLE t(a)", Some(&ap)).await;
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(*ap.1.lock(), 2);
    }

    #[tokio::test]
    async fn always_confirm_without_a_gui_always_refuses() {
        let (r, m, _a, _d) = moded(ToolMode::AlwaysConfirm, DbGuardLevel::Unrestricted, None, "SELECT 1", None).await;
        assert!(r.is_err());
        assert!(!m.is_connected("sq1").await);
    }

    #[tokio::test]
    async fn standard_behaves_exactly_like_before() {
        let ap = Scripted(Decision::Deny, Default::default());
        let (r, _m, a, _d) = moded(ToolMode::Standard, DbGuardLevel::ConfirmWrites, None, "CREATE TABLE t(a)", Some(&ap)).await;
        assert!(r.unwrap_err().contains("拒絕"));
        assert_eq!(*ap.1.lock(), 1);
        assert!(a.tail(10).is_empty(), "standard 不寫稽核");
        let (r, _m, _a, _d) = moded(ToolMode::Standard, DbGuardLevel::ConfirmWrites, None, "CREATE TABLE t(a)", None).await;
        assert!(r.unwrap_err().contains("分級"), "沒有 GUI 時沿用 HEADLESS_DENIED");
    }

    #[tokio::test]
    async fn disabled_returns_an_error_and_never_executes() {
        let ap = Scripted(Decision::AllowOnce, Default::default());
        let (r, m, _a, _d) = moded(ToolMode::Disabled, DbGuardLevel::Unrestricted, None, "SELECT 1", Some(&ap)).await;
        assert!(r.unwrap_err().contains("停用"));
        assert_eq!(*ap.1.lock(), 0);
        assert!(!m.is_connected("sq1").await);
    }

    #[tokio::test]
    async fn modes_are_audited_with_the_shared_outcome_words() {
        let outcomes = |a: &AuditLog| a.tail(10).into_iter().map(|e| (e.tool, e.outcome, e.detail)).collect::<Vec<_>>();
        let (_r, _m, a, _d) = moded(ToolMode::Auto, DbGuardLevel::ConfirmWrites, None, "CREATE TABLE t(a)", None).await;
        assert_eq!(outcomes(&a), vec![("execute_query".to_string(), "auto".to_string(), "CREATE TABLE t(a)".to_string())]);
        let (_r, _m, a, _d) = moded(ToolMode::Disabled, DbGuardLevel::ConfirmWrites, None, "SELECT 1", None).await;
        assert_eq!(outcomes(&a)[0].1, "disabled");
        let allow = Scripted(Decision::AllowOnce, Default::default());
        let (_r, _m, a, _d) = moded(ToolMode::AlwaysConfirm, DbGuardLevel::Unrestricted, None, "SELECT 1", Some(&allow)).await;
        assert_eq!(outcomes(&a)[0].1, "confirmed");
        let deny = Scripted(Decision::Deny, Default::default());
        let (_r, _m, a, _d) = moded(ToolMode::AlwaysConfirm, DbGuardLevel::Unrestricted, None, "SELECT 1", Some(&deny)).await;
        assert_eq!(outcomes(&a)[0].1, "denied");
    }

    #[tokio::test]
    async fn the_audit_summary_is_the_first_500_chars_of_the_sql() {
        let sql = format!("SELECT '{}'", "x".repeat(600));
        let (_r, _m, a, _d) = moded(ToolMode::Auto, DbGuardLevel::Unrestricted, None, &sql, None).await;
        assert_eq!(a.tail(1)[0].detail.chars().count(), 500);
    }

    #[tokio::test]
    async fn non_mcp_callers_ignore_the_tool_mode() {
        // execute_query／execute_query_counted（Agent 資料庫技能等）不看 tool_modes，連 disabled 也照跑；
        // guarded_execute_query 沒帶模式時就是 standard。
        let (_dir, config, secrets, manager, sidecar) = setup("sq1");
        config
            .update(|c| {
                c.db_connections[0].write_guard = DbGuardLevel::ConfirmWrites;
                c.mcp_tool_server.tool_modes.insert("execute_query".to_string(), ToolMode::Disabled);
            })
            .unwrap();
        assert!(execute_query("sq1", "SELECT 1", &config, &secrets, &manager, &sidecar).await.is_ok());
        assert!(execute_query_counted("sq1", "SELECT 2", &config, &secrets, &manager, &sidecar).await.is_ok());
        config.update(|c| {
            c.mcp_tool_server.tool_modes.insert("execute_query".to_string(), ToolMode::Auto);
        }).unwrap();
        let deny = Scripted(Decision::Deny, Default::default());
        let r = guarded_execute_query("sq1", "CREATE TABLE t(a)", Some(&deny), &config, &secrets, &manager, &sidecar).await;
        assert!(r.is_err(), "沒帶模式的 guarded 入口仍依連線 guard，不吃 auto");
        assert_eq!(*deny.1.lock(), 1);
    }
}
