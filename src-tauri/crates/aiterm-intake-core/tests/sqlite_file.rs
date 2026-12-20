//! 磁碟上的 SQLite：有人正在讀的時候，寫入仍要能在短時間內完成。
use aiterm_intake_core::store::file_options;
use sqlx::sqlite::SqlitePoolOptions;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_write_commits_while_another_connection_holds_a_read_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let pool = SqlitePoolOptions::new().max_connections(3).connect_with(file_options(&dir.path().join("t.db"))).await.unwrap();
    sqlx::query("CREATE TABLE t (v INTEGER)").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO t VALUES (1)").execute(&pool).await.unwrap();

    // 讀的一方開著交易（例如畫面正在列清單、或長查詢）。
    let mut reader = pool.acquire().await.unwrap();
    sqlx::query("BEGIN").execute(&mut *reader).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t").fetch_one(&mut *reader).await.unwrap();
    assert_eq!(n, 1);

    // 同時另一條連線寫入並提交。
    let started = Instant::now();
    let wrote = sqlx::query("INSERT INTO t VALUES (2)").execute(&pool).await;
    assert!(wrote.is_ok(), "寫入被讀取擋住：{:?}", wrote.err());
    assert!(started.elapsed() < Duration::from_secs(1), "寫入等了 {:?}", started.elapsed());

    // 讀的一方仍看到自己交易開始時的資料，結束後看到新資料。
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t").fetch_one(&mut *reader).await.unwrap();
    assert_eq!(n, 1);
    sqlx::query("COMMIT").execute(&mut *reader).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t").fetch_one(&mut *reader).await.unwrap();
    assert_eq!(n, 2);
}
