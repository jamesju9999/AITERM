//! 系統連線的審計：核心在共用的 aiterm-systems；桌面版的 `systems.db` 另外有配方與定時任務的表。

use std::path::PathBuf;

use sqlx::SqlitePool;

pub use aiterm_systems::audit::*;

/// 應用層的 `systems.db`（跟 knowledge_base.db 同一個資料夾）：審計＋配方＋定時任務。
pub async fn open() -> Result<SqlitePool, sqlx::Error> {
    let dir = dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("AITERM");
    let pool = aiterm_systems::audit::open_at(&dir.join("systems.db")).await?;
    super::recipes::init(&pool).await?;
    super::jobs::init(&pool).await?;
    init_settings(&pool).await?;
    Ok(pool)
}

/// 操作記錄與輸出檔預設保留天數。
pub const DEFAULT_RETENTION_DAYS: u64 = 30;
/// 天數上限（100 年）：再長就該用 0（永久保留）。
pub const MAX_RETENTION_DAYS: u64 = 36_500;

async fn init_settings(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS systems_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)").execute(pool).await?;
    Ok(())
}

/// 操作記錄保留天數；0＝永久保留。沒設過就是預設值。
pub async fn retention_days(pool: &SqlitePool) -> u64 {
    sqlx::query_scalar::<_, String>("SELECT value FROM systems_settings WHERE key = 'retention_days'")
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_RETENTION_DAYS)
}

pub async fn set_retention_days(pool: &SqlitePool, days: u64) -> Result<(), String> {
    if days > MAX_RETENTION_DAYS {
        return Err(format!("最多 {MAX_RETENTION_DAYS} 天；要一直留著請填 0（永久保留）"));
    }
    sqlx::query("INSERT INTO systems_settings (key, value) VALUES ('retention_days', ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(days.to_string())
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 測試用：全新的記憶體資料庫，建好 systems.db 的所有表。
#[cfg(test)]
pub async fn open_in_memory() -> SqlitePool {
    let pool = aiterm_systems::audit::open_in_memory().await;
    super::recipes::init(&pool).await.unwrap();
    super::jobs::init(&pool).await.unwrap();
    init_settings(&pool).await.unwrap();
    pool
}

#[cfg(test)]
mod retention_tests {
    use super::*;

    #[tokio::test]
    async fn retention_defaults_to_30_days_can_be_changed_and_has_a_ceiling() {
        let pool = open_in_memory().await;
        assert_eq!(retention_days(&pool).await, DEFAULT_RETENTION_DAYS);
        set_retention_days(&pool, 0).await.unwrap();
        assert_eq!(retention_days(&pool).await, 0, "0＝永久保留");
        set_retention_days(&pool, 90).await.unwrap();
        assert_eq!(retention_days(&pool).await, 90);
        assert!(set_retention_days(&pool, MAX_RETENTION_DAYS + 1).await.is_err());
        assert_eq!(retention_days(&pool).await, 90, "被拒絕的不會改到");
    }
}
