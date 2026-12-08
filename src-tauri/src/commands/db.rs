//! Tauri commands for database connection management and query execution.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::time::timeout;

use crate::config::{
    types::{DbConnection, DbGuardLevel, DbType},
    ConfigStore,
};
use crate::db::{
    adapter::{ColumnInfo, QueryResult, TableInfo},
    db2::Db2Adapter,
    db2_sidecar::Db2SidecarState,
    manager::DbManager,
    mssql::MssqlAdapter,
    mysql::MySqlAdapter,
    postgres::PostgresAdapter,
    sqlite::SqliteAdapter,
};
use crate::secret::SecretStore;

/// Connection config sent from the frontend for add/update/test operations.
#[derive(Debug, Deserialize)]
pub struct DbConnectionInput {
    pub id: Option<String>,
    pub name: String,
    pub db_type: DbType,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: String,
    pub default_schema: Option<String>,
    /// 寫入管控等級；舊前端沒帶時用預設（寫入需確認）。
    #[serde(default)]
    pub write_guard: Option<DbGuardLevel>,
}

/// Connection info returned to the frontend (no password).
#[derive(Debug, Serialize)]
pub struct DbConnectionInfo {
    pub id: String,
    pub name: String,
    pub db_type: DbType,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub default_schema: Option<String>,
    pub write_guard: DbGuardLevel,
    pub is_connected: bool,
}

pub(crate) fn secret_key(id: &str) -> String {
    format!("db:{id}")
}

fn normalize_optional_string(value: Option<String>) -> Option<String> {
    value.and_then(|v| {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Percent-encode a string for use in a URL userinfo or path component.
/// Encodes all bytes except unreserved characters: ALPHA / DIGIT / "-" / "." / "_" / "~"
fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

fn is_db2_sidecar_transport_error_message(msg: &str) -> bool {
    msg.contains("os error 232")
        || msg.contains("Broken pipe")
        || msg.contains("db2_sidecar_died")
        || msg.contains("EOF on stdout")
}

fn is_db2_sidecar_transport_error(err: &anyhow::Error) -> bool {
    is_db2_sidecar_transport_error_message(&err.to_string())
}

async fn build_adapter(
    conn: &DbConnection,
    password: &str,
    sidecar: &Db2SidecarState,
) -> anyhow::Result<Box<dyn crate::db::adapter::DbAdapter>> {
    match conn.db_type {
        DbType::Postgresql => {
            let url = format!(
                "postgresql://{}:{}@{}:{}/{}",
                pct_encode(&conn.username),
                pct_encode(password),
                conn.host,
                conn.port,
                pct_encode(&conn.database)
            );
            Ok(Box::new(PostgresAdapter::connect(&url).await?))
        }
        DbType::Mysql => {
            let url = format!(
                "mysql://{}:{}@{}:{}/{}",
                pct_encode(&conn.username),
                pct_encode(password),
                conn.host,
                conn.port,
                pct_encode(&conn.database)
            );
            Ok(Box::new(MySqlAdapter::connect(&url).await?))
        }
        DbType::Sqlite => Ok(Box::new(SqliteAdapter::connect(&conn.host).await?)),
        DbType::Mssql => Ok(Box::new(
            MssqlAdapter::connect(
                &conn.host,
                conn.port,
                &conn.database,
                &conn.username,
                password,
            )
            .await?,
        )),
        DbType::Db2 => {
            let cs = format!(
                "jdbc:db2://{}:{}/{}",
                conn.host, conn.port, conn.database
            );
            let username = conn.username.clone();
            let password = password.to_string();
            let client = sidecar.get_client().await?;

            match Db2Adapter::connect(client, cs.clone(), username.clone(), password.clone()).await {
                Ok(adapter) => Ok(Box::new(adapter)),
                Err(err) if is_db2_sidecar_transport_error(&err) => {
                    // Recover from stale/crashed sidecar instance and retry once.
                    sidecar.reset().await;
                    let client = sidecar.get_client().await?;
                    Ok(Box::new(
                        Db2Adapter::connect(client, cs, username, password).await?,
                    ))
                }
                Err(err) => Err(err),
            }
        }
    }
}

async fn run_connection_test(
    conn: &DbConnection,
    password: &str,
    sidecar: &Db2SidecarState,
) -> Result<(), String> {
    let adapter = build_adapter(conn, password, sidecar)
        .await
        .map_err(|e| e.to_string())?;
    adapter.test().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn db_list_connections(
    config: State<'_, Arc<ConfigStore>>,
    manager: State<'_, DbManager>,
) -> Result<Vec<DbConnectionInfo>, String> {
    let conns = config.get().db_connections;
    let mut result = Vec::with_capacity(conns.len());
    for c in conns {
        let is_connected = manager.is_connected(&c.id).await;
        result.push(DbConnectionInfo {
            id: c.id,
            name: c.name,
            db_type: c.db_type,
            host: c.host,
            port: c.port,
            database: c.database,
            username: c.username,
            default_schema: c.default_schema,
            write_guard: c.write_guard,
            is_connected,
        });
    }
    Ok(result)
}

#[tauri::command]
pub async fn db_add_connection(
    input: DbConnectionInput,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<String, String> {
    let id = uuid::Uuid::new_v4().to_string();
    let conn = DbConnection {
        id: id.clone(),
        name: input.name,
        db_type: input.db_type,
        host: input.host,
        port: input.port,
        database: input.database,
        username: input.username,
        default_schema: normalize_optional_string(input.default_schema),
        write_guard: input.write_guard.unwrap_or_default(),
    };
    config.add_db_connection(conn).map_err(|e| e.to_string())?;
    secrets
        .set(&secret_key(&id), &input.password)
        .map_err(|e| e.to_string())?;
    Ok(id)
}

#[tauri::command]
pub async fn db_update_connection(
    input: DbConnectionInput,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<(), String> {
    let id = input.id.clone().ok_or("missing id")?;
    let conn = DbConnection {
        id: id.clone(),
        name: input.name,
        db_type: input.db_type,
        host: input.host,
        port: input.port,
        database: input.database,
        username: input.username,
        default_schema: normalize_optional_string(input.default_schema),
        write_guard: input.write_guard.unwrap_or_default(),
    };
    config
        .update_db_connection(conn)
        .map_err(|e| e.to_string())?;
    if !input.password.is_empty() {
        secrets
            .set(&secret_key(&id), &input.password)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn db_remove_connection(
    id: String,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
    manager: State<'_, DbManager>,
) -> Result<(), String> {
    manager.remove(&id).await;
    config
        .remove_db_connection(&id)
        .map_err(|e| e.to_string())?;
    // Best-effort: config is already removed; ignore Keychain errors so
    // the command doesn't fail if the secret was never stored.
    let _ = secrets.delete(&secret_key(&id));
    Ok(())
}

#[tauri::command]
pub async fn db_test_connection(
    input: DbConnectionInput,
    secrets: State<'_, Arc<SecretStore>>,
    sidecar: State<'_, Db2SidecarState>,
) -> Result<(), String> {
    let password = if !input.password.is_empty() {
        input.password.clone()
    } else if let Some(id) = &input.id {
        secrets
            .get(&secret_key(id))
            .ok()
            .flatten()
            .unwrap_or_default()
    } else {
        String::new()
    };

    let temp_conn = DbConnection {
        id: input.id.clone().unwrap_or_default(),
        name: input.name.clone(),
        db_type: input.db_type,
        host: input.host.clone(),
        port: input.port,
        database: input.database.clone(),
        username: input.username.clone(),
        default_schema: normalize_optional_string(input.default_schema.clone()),
        write_guard: input.write_guard.unwrap_or_default(),
    };

    let first_attempt = timeout(
        Duration::from_secs(20),
        run_connection_test(&temp_conn, &password, &sidecar),
    )
    .await
    .map_err(|_| "connection test timed out after 20s".to_string())?;

    match first_attempt {
        Ok(()) => Ok(()),
        Err(err)
            if temp_conn.db_type == DbType::Db2
                && is_db2_sidecar_transport_error_message(&err) =>
        {
            sidecar.reset().await;
            timeout(
                Duration::from_secs(20),
                run_connection_test(&temp_conn, &password, &sidecar),
            )
            .await
            .map_err(|_| "connection test timed out after 20s".to_string())?
        }
        Err(err) => Err(err),
    }
}

/// Ensure a live connection exists for `id`, connecting on demand if it doesn't
/// (reads the stored password, builds the right adapter for the DB type, and
/// retries once if a dead DB2 sidecar caused the first attempt to fail).
/// Shared by the `db_connect` Tauri command (used when the user opens the DB
/// tab) and the MCP tool server's `execute_query`/`list_tables`/etc. (used
/// when an external MCP client calls a tool without the DB tab ever being
/// open) — both need identical connect-on-demand behavior.
pub(crate) async fn ensure_connected(
    id: &str,
    config: &ConfigStore,
    secrets: &SecretStore,
    manager: &DbManager,
    sidecar: &Db2SidecarState,
) -> Result<(), String> {
    if manager.is_connected(id).await {
        return Ok(());
    }
    let conn = config
        .get()
        .db_connections
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("connection not found: {id}"))?;
    let password = secrets
        .get(&secret_key(id))
        .ok()
        .flatten()
        .unwrap_or_default();
    let adapter = match build_adapter(&conn, &password, sidecar).await {
        Ok(adapter) => adapter,
        Err(err) if conn.db_type == DbType::Db2 && is_db2_sidecar_transport_error(&err) => {
            sidecar.reset().await;
            build_adapter(&conn, &password, sidecar)
                .await
                .map_err(|e| e.to_string())?
        }
        Err(err) => return Err(err.to_string()),
    };
    manager.insert(id.to_string(), adapter).await;
    Ok(())
}

#[tauri::command]
pub async fn db_connect(
    id: String,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
    manager: State<'_, DbManager>,
    sidecar: State<'_, Db2SidecarState>,
) -> Result<(), String> {
    ensure_connected(&id, &config, &secrets, &manager, &sidecar).await
}

#[tauri::command]
pub async fn db_disconnect(id: String, manager: State<'_, DbManager>) -> Result<(), String> {
    manager.remove(&id).await;
    Ok(())
}

#[tauri::command]
pub async fn db_list_schemas(
    connection_id: String,
    manager: State<'_, DbManager>,
) -> Result<Vec<String>, String> {
    manager
        .list_schemas(&connection_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn db_list_tables(
    connection_id: String,
    schema: String,
    manager: State<'_, DbManager>,
) -> Result<Vec<TableInfo>, String> {
    manager
        .list_tables(&connection_id, &schema)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn db_get_table_schema(
    connection_id: String,
    schema: String,
    table: String,
    manager: State<'_, DbManager>,
) -> Result<Vec<ColumnInfo>, String> {
    manager
        .get_table_schema(&connection_id, &schema, &table)
        .await
        .map_err(|e| e.to_string())
}

/// 執行前的寫入管控：找到連線、套用企業政策上限、過閘門。通過就回傳連線設定。
/// 找不到連線一律拒絕（不是「沒設定就放行」）。
pub(crate) async fn guard_sql(
    cfg: &crate::config::AppConfig,
    approver: &dyn crate::computer::approval::Approver,
    connection_id: &str,
    source: crate::db_guard::Source,
    sql: &str,
    locale: crate::ai::Locale,
) -> Result<DbConnection, String> {
    let conn = cfg
        .db_connections
        .iter()
        .find(|c| c.id == connection_id)
        .cloned()
        .ok_or_else(|| format!("找不到資料庫連線：{connection_id}"))?;
    let level = crate::db_guard::effective_level(
        conn.write_guard,
        cfg.enterprise_policy.as_ref().and_then(|p| p.db_write_guard_max.as_deref()),
    );
    let verdict = crate::db_guard::gate(approver, level, source, &conn.name, sql, locale).await;
    if verdict.allowed {
        Ok(conn)
    } else {
        Err(verdict.reason.unwrap_or_else(|| "SQL 未被允許執行。".to_string()))
    }
}

#[tauri::command]
pub async fn db_execute_query(
    connection_id: String,
    sql: String,
    schema: Option<String>,
    // "ai"（AI 對話產生的 SQL，預設）或 "manual"（使用者在 SQL 編輯器自己下的）。
    source: Option<String>,
    locale: Option<crate::ai::Locale>,
    config: State<'_, Arc<ConfigStore>>,
    manager: State<'_, DbManager>,
    approver: State<'_, Arc<crate::computer::approval::TauriApprover>>,
) -> Result<QueryResult, String> {
    let conn = guard_sql(
        &config.get(),
        approver.inner().as_ref(),
        &connection_id,
        crate::db_guard::Source::parse(source.as_deref()),
        &sql,
        locale.unwrap_or(crate::ai::Locale::ZhTw),
    )
    .await?;
    {
        if conn.db_type == DbType::Db2 {
            if let Some(schema_name) = schema.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                let escaped_schema = schema_name.replace('"', "\"\"");
                let set_schema_sql = format!("SET CURRENT SCHEMA \"{escaped_schema}\"");
                manager
                    .execute(&connection_id, &set_schema_sql)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
    }

    manager
        .execute(&connection_id, &sql)
        .await
        .map_err(|e| e.to_string())
}

/// Preview table data with correct paging SQL for each database dialect.
#[tauri::command]
pub async fn db_preview_table(
    connection_id: String,
    schema: String,
    table: String,
    page: u32,
    page_size: u32,
    config: State<'_, Arc<ConfigStore>>,
    manager: State<'_, DbManager>,
) -> Result<QueryResult, String> {
    let conn = config
        .get()
        .db_connections
        .into_iter()
        .find(|c| c.id == connection_id)
        .ok_or_else(|| format!("connection not found: {connection_id}"))?;

    let offset = page * page_size;

    let sql = match conn.db_type {
        DbType::Mssql => {
            // MSSQL uses bracket quoting and OFFSET/FETCH (SQL Server 2012+)
            format!(
                "SELECT * FROM [{schema}].[{table}] ORDER BY (SELECT NULL) OFFSET {offset} ROWS FETCH NEXT {page_size} ROWS ONLY"
            )
        }
        DbType::Db2 => {
            // DB2 supports OFFSET/FETCH for paging.
            format!(
                "SELECT * FROM \"{schema}\".\"{table}\" OFFSET {offset} ROWS FETCH NEXT {page_size} ROWS ONLY"
            )
        }
        // PostgreSQL, MySQL, SQLite all support LIMIT/OFFSET
        _ => {
            format!("SELECT * FROM \"{schema}\".\"{table}\" LIMIT {page_size} OFFSET {offset}")
        }
    };

    manager
        .execute(&connection_id, &sql)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod ensure_connected_tests {
    use super::*;
    use crate::config::types::{DbConnection, DbType};
    use crate::secret::SecretStore;

    fn sqlite_connection(id: &str, path: &str) -> DbConnection {
        DbConnection {
            id: id.to_string(),
            name: "test".to_string(),
            db_type: DbType::Sqlite,
            host: path.to_string(),
            port: 0,
            database: String::new(),
            username: String::new(),
            default_schema: None,
            write_guard: Default::default(),
        }
    }

    #[tokio::test]
    async fn connects_when_not_already_connected() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::new_at(dir.path().join("config.toml"));
        config
            .add_db_connection(sqlite_connection("sq1", ":memory:"))
            .unwrap();
        let secrets = SecretStore::new();
        let manager = DbManager::new();
        let sidecar = Db2SidecarState::new(dir.path().to_path_buf());

        assert!(!manager.is_connected("sq1").await);
        ensure_connected("sq1", &config, &secrets, &manager, &sidecar)
            .await
            .unwrap();
        assert!(manager.is_connected("sq1").await);
    }

    #[tokio::test]
    async fn is_a_no_op_when_already_connected() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::new_at(dir.path().join("config.toml"));
        config
            .add_db_connection(sqlite_connection("sq1", ":memory:"))
            .unwrap();
        let secrets = SecretStore::new();
        let manager = DbManager::new();
        let sidecar = Db2SidecarState::new(dir.path().to_path_buf());

        ensure_connected("sq1", &config, &secrets, &manager, &sidecar)
            .await
            .unwrap();
        // Second call must not error even though a live connection already exists.
        ensure_connected("sq1", &config, &secrets, &manager, &sidecar)
            .await
            .unwrap();
        assert!(manager.is_connected("sq1").await);
    }

    #[tokio::test]
    async fn errors_when_connection_id_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::new_at(dir.path().join("config.toml"));
        let secrets = SecretStore::new();
        let manager = DbManager::new();
        let sidecar = Db2SidecarState::new(dir.path().to_path_buf());

        let err = ensure_connected("nonexistent", &config, &secrets, &manager, &sidecar)
            .await
            .unwrap_err();
        assert!(err.contains("connection not found"), "{err}");
    }
}

#[cfg(test)]
mod write_guard_tests {
    use super::*;
    use crate::ai::Locale;
    use crate::computer::approval::{ApprovalKind, ApprovalRequest, Approver, Decision};
    use crate::db_guard::Source;
    use crate::secret::SecretStore;
    use async_trait::async_trait;
    use parking_lot::Mutex;

    struct Scripted {
        answer: Decision,
        asked: Mutex<Vec<ApprovalRequest>>,
    }

    #[async_trait]
    impl Approver for Scripted {
        async fn ask(&self, req: &ApprovalRequest) -> Decision {
            self.asked.lock().push(req.clone());
            self.answer
        }
    }

    fn approver(answer: Decision) -> Scripted {
        Scripted { answer, asked: Mutex::new(vec![]) }
    }

    struct Rig {
        _dir: tempfile::TempDir,
        config: ConfigStore,
        manager: DbManager,
    }

    /// 一個真的 SQLite 檔案，裡面有 t(id) 兩列；連線的等級由 `level` 決定。
    async fn rig(level: DbGuardLevel) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("g.db");
        std::fs::File::create(&path).unwrap();
        let config = ConfigStore::new_at(dir.path().join("config.toml"));
        config
            .add_db_connection(DbConnection {
                id: "c1".into(),
                name: "正式庫".into(),
                db_type: DbType::Sqlite,
                host: path.to_string_lossy().into_owned(),
                port: 0,
                database: String::new(),
                username: String::new(),
                default_schema: None,
                write_guard: level,
            })
            .unwrap();
        let manager = DbManager::new();
        let sidecar = Db2SidecarState::new(dir.path().to_path_buf());
        ensure_connected("c1", &config, &SecretStore::new(), &manager, &sidecar).await.unwrap();
        manager.execute("c1", "CREATE TABLE t (id INTEGER)").await.unwrap();
        manager.execute("c1", "INSERT INTO t VALUES (1), (2)").await.unwrap();
        Rig { _dir: dir, config, manager }
    }

    /// 跟 `db_execute_query` 同一段流程：先過閘門，通過才執行。
    async fn run(r: &Rig, a: &Scripted, source: Source, sql: &str) -> Result<(), String> {
        guard_sql(&r.config.get(), a, "c1", source, sql, Locale::ZhTw).await?;
        r.manager.execute("c1", sql).await.map(|_| ()).map_err(|e| e.to_string())
    }

    async fn rows(r: &Rig) -> i64 {
        let q = r.manager.execute("c1", "SELECT COUNT(*) AS n FROM t").await.unwrap();
        q.rows[0][0].to_string().trim_matches('"').parse().unwrap()
    }

    #[tokio::test]
    async fn a_new_connection_defaults_to_confirm_writes() {
        assert_eq!(DbGuardLevel::default(), DbGuardLevel::ConfirmWrites);
        let old: DbConnection = serde_json::from_str(
            r#"{"id":"x","name":"n","db_type":"sqlite","host":"h","port":0,"database":"","username":""}"#,
        )
        .unwrap();
        assert_eq!(old.write_guard, DbGuardLevel::ConfirmWrites, "舊設定檔沒有這欄也要能讀");
    }

    #[tokio::test]
    async fn a_declined_delete_leaves_the_data_untouched() {
        let r = rig(DbGuardLevel::ConfirmWrites).await;
        let a = approver(Decision::Deny);
        let err = run(&r, &a, Source::Ai, "DELETE FROM t").await.unwrap_err();
        assert!(err.contains("不要重試"), "{err}");
        assert_eq!(rows(&r).await, 2, "被拒絕的 DELETE 不可以送進資料庫");
        let asked = a.asked.lock();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].kind, ApprovalKind::DbWrite);
        assert_eq!(asked[0].app, "正式庫");
    }

    #[tokio::test]
    async fn an_approved_delete_runs() {
        let r = rig(DbGuardLevel::ConfirmWrites).await;
        run(&r, &approver(Decision::AllowOnce), Source::Ai, "DELETE FROM t").await.unwrap();
        assert_eq!(rows(&r).await, 0);
    }

    #[tokio::test]
    async fn reads_never_ask() {
        let r = rig(DbGuardLevel::ConfirmWrites).await;
        let a = approver(Decision::Deny);
        run(&r, &a, Source::Ai, "SELECT * FROM t").await.unwrap();
        assert!(a.asked.lock().is_empty());
    }

    #[tokio::test]
    async fn read_only_refuses_writes_from_both_sources() {
        let r = rig(DbGuardLevel::ReadOnly).await;
        let a = approver(Decision::AllowOnce);
        for source in [Source::Ai, Source::Manual] {
            assert!(run(&r, &a, source, "INSERT INTO t VALUES (3)").await.is_err());
        }
        assert_eq!(rows(&r).await, 2);
        assert!(a.asked.lock().is_empty(), "唯讀不問，直接拒絕");
    }

    #[tokio::test]
    async fn graded_runs_a_filtered_delete_but_asks_for_an_unfiltered_one() {
        let r = rig(DbGuardLevel::Graded).await;
        let a = approver(Decision::Deny);
        run(&r, &a, Source::Ai, "DELETE FROM t WHERE id = 1").await.unwrap();
        assert_eq!(rows(&r).await, 1);
        assert!(run(&r, &a, Source::Ai, "DELETE FROM t").await.is_err());
        assert_eq!(rows(&r).await, 1);
        assert_eq!(a.asked.lock().len(), 1);
    }

    #[tokio::test]
    async fn manual_sql_is_not_asked_even_in_confirm_writes() {
        let r = rig(DbGuardLevel::ConfirmWrites).await;
        let a = approver(Decision::Deny);
        run(&r, &a, Source::Manual, "DELETE FROM t").await.unwrap();
        assert_eq!(rows(&r).await, 0);
        assert!(a.asked.lock().is_empty());
    }

    #[tokio::test]
    async fn unrestricted_drops_without_asking() {
        let r = rig(DbGuardLevel::Unrestricted).await;
        let a = approver(Decision::Deny);
        run(&r, &a, Source::Ai, "DROP TABLE t").await.unwrap();
        assert!(a.asked.lock().is_empty());
    }

    #[tokio::test]
    async fn the_enterprise_cap_lowers_an_unrestricted_connection() {
        let r = rig(DbGuardLevel::Unrestricted).await;
        r.config
            .update(|c| {
                let p = c.enterprise_policy.get_or_insert_with(Default::default);
                p.db_write_guard_max = Some("read_only".into());
            })
            .unwrap();
        let a = approver(Decision::AllowOnce);
        assert!(run(&r, &a, Source::Ai, "INSERT INTO t VALUES (3)").await.is_err());
        assert_eq!(rows(&r).await, 2);
    }

    #[tokio::test]
    async fn an_unknown_connection_is_refused_not_waved_through() {
        let r = rig(DbGuardLevel::Unrestricted).await;
        let err = guard_sql(&r.config.get(), &approver(Decision::AllowOnce), "nope", Source::Ai, "SELECT 1", Locale::ZhTw)
            .await
            .unwrap_err();
        assert!(err.contains("nope"), "{err}");
    }
}
