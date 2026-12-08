//! Business logic for the DB-connection MCP tools (`list_connections`,
//! `list_schemas`, `list_tables`, `get_table_schema`, `execute_query`).
//! Plain async functions returning `Result<String, String>` (Ok = tool
//! content, Err = tool-level error message) — kept separate from
//! `tools.rs`'s `#[tool]`-annotated methods so this logic can be unit tested
//! without going through the MCP protocol layer.

use crate::commands::db::ensure_connected;
use crate::config::ConfigStore;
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
    let none = NoApprover(std::sync::atomic::AtomicBool::new(false));
    let ap: &dyn crate::computer::approval::Approver = approver.unwrap_or(&none);
    let verdict = crate::commands::db::guard_sql(&config.get(), ap, connection_id, crate::db_guard::Source::Ai, sql, crate::ai::Locale::ZhTw).await;
    if let Err(msg) = verdict {
        let asked_without_ui = none.0.load(std::sync::atomic::Ordering::SeqCst);
        return Err(if asked_without_ui { HEADLESS_DENIED.to_string() } else { msg });
    }
    execute_query(connection_id, sql, config, secrets, manager, sidecar).await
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
}
