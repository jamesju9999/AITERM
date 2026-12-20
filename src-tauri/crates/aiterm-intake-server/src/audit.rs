//! 稽核紀錄：誰、何時、對哪一題、做了什麼。
use serde::Serialize;
use sqlx::SqlitePool;

#[derive(Serialize, Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Entry {
    pub ts: i64,
    pub member: String,
    pub action: String,
    pub target: String,
}

pub async fn record(pool: &SqlitePool, member: &str, action: &str, target: &str) {
    let r = sqlx::query("INSERT INTO audit(ts, member, action, target) VALUES (?,?,?,?)")
        .bind(crate::db::now())
        .bind(member)
        .bind(action)
        .bind(target)
        .execute(pool)
        .await;
    if let Err(e) = r {
        log::warn!("audit: 寫入失敗：{e}");
    }
}

pub async fn recent(pool: &SqlitePool, limit: i64) -> Vec<Entry> {
    sqlx::query_as("SELECT ts, member, action, target FROM audit ORDER BY id DESC LIMIT ?").bind(limit).fetch_all(pool).await.unwrap_or_default()
}

/// 成員操作紀錄預設保留一年。
pub const KEEP_DAYS: i64 = 365;
/// 系統連線的操作記錄預設保留天數，與桌面版相同。
pub const SYSTEM_KEEP_DAYS: i64 = 30;
/// 天數上限（100 年）：再長就該用「永久保留」。
pub const MAX_KEEP_DAYS: i64 = 36_500;
const KEY_KEEP: &str = "audit_keep_days";
const KEY_SYSTEM_KEEP: &str = "system_audit_keep_days";

/// 保留天數（成員操作紀錄, 系統連線操作記錄）；0 表示永久保留。沒設過就是預設值。
pub async fn keep_days(server: &SqlitePool) -> (i64, i64) {
    let get = |key: &'static str, default: i64| async move {
        sqlx::query_scalar::<_, String>("SELECT value FROM server_settings WHERE key = ?").bind(key).fetch_optional(server).await.ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(default)
    };
    (get(KEY_KEEP, KEEP_DAYS).await, get(KEY_SYSTEM_KEEP, SYSTEM_KEEP_DAYS).await)
}

/// 改保留天數（給了才改）；負數不接受。
pub async fn set_keep_days(server: &SqlitePool, member: Option<i64>, system: Option<i64>) -> Result<(), String> {
    for (key, v) in [(KEY_KEEP, member), (KEY_SYSTEM_KEEP, system)] {
        let Some(v) = v else { continue };
        if v < 0 {
            return Err("天數不能是負的（0 表示永久保留）".into());
        }
        if v > MAX_KEEP_DAYS {
            return Err(format!("最多 {MAX_KEEP_DAYS} 天；要一直留著請填 0（永久保留）"));
        }
        sqlx::query("INSERT INTO server_settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .bind(key)
            .bind(v.to_string())
            .execute(server)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 清掉過期的稽核資料，否則兩張表只會一直變大。
pub async fn housekeeping(pools: &crate::db::Pools, now: i64) {
    let (keep, system_keep) = keep_days(&pools.server).await;
    if keep > 0 {
        match sqlx::query("DELETE FROM audit WHERE ts < ?").bind(now - keep * 86_400).execute(&pools.server).await {
            Ok(d) if d.rows_affected() > 0 => log::info!("稽核紀錄：清掉 {} 筆超過 {keep} 天的紀錄", d.rows_affected()),
            Ok(_) => {}
            Err(e) => log::warn!("稽核紀錄清理失敗：{e}"),
        }
    }
    if system_keep > 0 {
        match aiterm_systems::audit::prune(&pools.intake, (now - system_keep * 86_400) * 1000).await {
            Ok(n) if n > 0 => log::info!("系統連線：清掉 {n} 筆超過 {system_keep} 天的操作記錄"),
            Ok(_) => {}
            Err(e) => log::warn!("系統連線操作記錄清理失敗：{e}"),
        }
    }
}

static LAST_HOUSEKEEPING: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// 由定期掃描呼叫：一小時最多清一次。
pub async fn maybe_housekeeping(pools: &crate::db::Pools, now: i64) {
    use std::sync::atomic::Ordering;
    let last = LAST_HOUSEKEEPING.load(Ordering::Relaxed);
    if now - last < 3600 || LAST_HOUSEKEEPING.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    housekeeping(pools, now).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn housekeeping_drops_member_records_after_a_year_and_system_operations_after_30_days() {
        let pools = crate::db::open_memory().await.unwrap();
        aiterm_systems::audit::init(&pools.intake).await.unwrap();
        let now = 1_000_000_000;
        let day = 86_400;
        for (ts, who) in [(now - 366 * day, "去年"), (now - 364 * day, "今年")] {
            sqlx::query("INSERT INTO audit(ts, member, action, target) VALUES (?,?,'approve','')").bind(ts).bind(who).execute(&pools.server).await.unwrap();
        }
        for (ts, sys) in [(now - 31 * day, "舊"), (now - 29 * day, "新")] {
            sqlx::query("INSERT INTO system_audit (system_id, tool, intent, verdict, source, ts_ms) VALUES (?, 't', 'i', 'allow', 'rule', ?)").bind(sys).bind(ts * 1000).execute(&pools.intake).await.unwrap();
        }
        housekeeping(&pools, now).await;
        let left: Vec<String> = sqlx::query_scalar("SELECT member FROM audit").fetch_all(&pools.server).await.unwrap();
        assert_eq!(left, ["今年"]);
        let left: Vec<String> = sqlx::query_scalar("SELECT system_id FROM system_audit").fetch_all(&pools.intake).await.unwrap();
        assert_eq!(left, ["新"]);
    }

    #[tokio::test]
    async fn retention_can_be_changed_and_zero_keeps_everything() {
        let pools = crate::db::open_memory().await.unwrap();
        aiterm_systems::audit::init(&pools.intake).await.unwrap();
        assert_eq!(keep_days(&pools.server).await, (KEEP_DAYS, SYSTEM_KEEP_DAYS), "沒設過用預設值");
        let now = 1_000_000_000;
        let day = 86_400;
        sqlx::query("INSERT INTO audit(ts, member, action, target) VALUES (?,'十天前','approve','')").bind(now - 10 * day).execute(&pools.server).await.unwrap();
        sqlx::query("INSERT INTO system_audit (system_id, tool, intent, verdict, source, ts_ms) VALUES ('十天前', 't', 'i', 'allow', 'rule', ?)").bind((now - 10 * day) * 1000).execute(&pools.intake).await.unwrap();
        // 成員紀錄改成只留 7 天；系統連線改成永久保留。
        set_keep_days(&pools.server, Some(7), Some(0)).await.unwrap();
        assert_eq!(keep_days(&pools.server).await, (7, 0));
        housekeeping(&pools, now).await;
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit").fetch_one(&pools.server).await.unwrap();
        let m: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM system_audit").fetch_one(&pools.intake).await.unwrap();
        assert_eq!((n, m), (0, 1));
        assert!(set_keep_days(&pools.server, Some(-1), None).await.is_err());
        set_keep_days(&pools.server, None, Some(5)).await.unwrap();
        assert_eq!(keep_days(&pools.server).await, (7, 5), "只改有給的那個");
    }

    #[tokio::test]
    async fn entries_are_recorded_newest_first() {
        let p = crate::db::open_memory().await.unwrap().server;
        record(&p, "小明", "approve", "item-1").await;
        record(&p, "小華", "reply", "item-2").await;
        let r = recent(&p, 10).await;
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].member.as_str(), r[0].action.as_str(), r[0].target.as_str()), ("小華", "reply", "item-2"));
    }
}
