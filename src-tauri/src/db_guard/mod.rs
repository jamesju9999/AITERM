//! 資料庫寫入管控的閘門：連線的管控等級 × SQL 類別 → 直接跑、問使用者、或拒絕。
//! 設計見 `docs/superpowers/specs/2026-12-08-db-write-guard-design.md`。

use aiterm_db::sql_guard::{classify, SqlClass};

use crate::ai::Locale;
use crate::computer::approval::{ApprovalKind, ApprovalRequest, Approver, Decision};
use crate::config::DbGuardLevel;
use crate::terminal_tool::{Gate, GateResult};

/// SQL 從哪裡來。手動編輯器是使用者自己下的指令，AI 對話是模型產生的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Ai,
    Manual,
}

impl Source {
    /// 前端傳來的字串；沒帶或認不得都當 AI（最嚴格的一邊）。
    pub fn parse(s: Option<&str>) -> Self {
        if s == Some("manual") { Self::Manual } else { Self::Ai }
    }
}

/// 連線設定的等級與企業政策上限取較嚴的一個。
pub fn effective_level(level: DbGuardLevel, policy_max: Option<&str>) -> DbGuardLevel {
    match policy_max {
        Some(m) => level.min(DbGuardLevel::parse_policy(m)),
        None => level,
    }
}

/// 等級 × 類別 × 來源 → 要不要問。
/// 唯讀對兩種來源都擋；手動編輯器在其他等級不問。
pub fn decide(level: DbGuardLevel, class: SqlClass, source: Source) -> Gate {
    if class == SqlClass::Read {
        return Gate::Run;
    }
    match level {
        DbGuardLevel::ReadOnly => Gate::Deny,
        _ if source == Source::Manual => Gate::Run,
        DbGuardLevel::ConfirmWrites => Gate::Ask,
        DbGuardLevel::Graded if class == SqlClass::Destructive => Gate::Ask,
        DbGuardLevel::Graded | DbGuardLevel::Unrestricted => Gate::Run,
    }
}

struct Texts {
    read_only: &'static str,
    declined: &'static str,
    action: &'static str,
    risk_prefix: &'static str,
    write: &'static str,
    destructive: &'static str,
}

fn texts(locale: Locale) -> Texts {
    match locale {
        Locale::ZhTw => Texts {
            read_only: "這個資料庫連線設定為唯讀，不能執行寫入或刪除。請改用 SELECT 查詢；需要異動請請使用者自己處理。",
            declined: "使用者拒絕執行這句 SQL。請不要重試同一句，改用其他方式或說明原因。",
            action: "執行 SQL",
            risk_prefix: "風險：",
            write: "寫入資料或結構",
            destructive: "破壞性或無法判斷（DROP／TRUNCATE／ALTER、沒有 WHERE 的 UPDATE／DELETE、多語句等）",
        },
        Locale::En => Texts {
            read_only: "This database connection is read-only; writes and deletes are not allowed. Use SELECT queries, and leave changes to the user.",
            declined: "The user declined to run this SQL. Do not retry the same statement; use another approach or explain why.",
            action: "Run SQL",
            risk_prefix: "Risk: ",
            write: "writes data or schema",
            destructive: "destructive or unclassifiable (DROP/TRUNCATE/ALTER, UPDATE/DELETE without WHERE, multiple statements, …)",
        },
    }
}

/// 執行 SQL 前呼叫。`level` 要是已套用企業政策上限的有效等級。
pub async fn gate(
    approver: &dyn Approver,
    level: DbGuardLevel,
    source: Source,
    connection_name: &str,
    sql: &str,
    locale: Locale,
) -> GateResult {
    let class = classify(sql);
    let tx = texts(locale);
    match decide(level, class, source) {
        Gate::Run => GateResult { allowed: true, reason: None },
        Gate::Deny => GateResult { allowed: false, reason: Some(tx.read_only.to_string()) },
        Gate::Ask => {
            let label = if class == SqlClass::Destructive { tx.destructive } else { tx.write };
            let req = ApprovalRequest {
                kind: ApprovalKind::DbWrite,
                app: connection_name.to_string(),
                action: tx.action.to_string(),
                detail: format!("{}\n{}{}", sql.trim(), tx.risk_prefix, label),
            };
            match approver.ask(&req).await {
                Decision::Deny => GateResult { allowed: false, reason: Some(tx.declined.to_string()) },
                // 這個對話框沒有「永遠允許」；萬一收到也只當作這一次。
                Decision::AllowOnce | Decision::AllowAlways => GateResult { allowed: true, reason: None },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use parking_lot::Mutex;

    struct Scripted {
        answer: Decision,
        asked: Mutex<Vec<ApprovalRequest>>,
    }

    impl Scripted {
        fn new(answer: Decision) -> Self {
            Self { answer, asked: Mutex::new(vec![]) }
        }
    }

    #[async_trait]
    impl Approver for Scripted {
        async fn ask(&self, req: &ApprovalRequest) -> Decision {
            self.asked.lock().push(req.clone());
            self.answer
        }
    }

    #[test]
    fn decision_matrix_for_ai_sql_matches_the_spec_table() {
        use DbGuardLevel::*;
        use Gate::*;
        use SqlClass::*;
        let cases = [
            (ReadOnly, Read, Run), (ReadOnly, Write, Deny), (ReadOnly, Destructive, Deny),
            (ConfirmWrites, Read, Run), (ConfirmWrites, Write, Ask), (ConfirmWrites, Destructive, Ask),
            (Graded, Read, Run), (Graded, Write, Run), (Graded, Destructive, Ask),
            (Unrestricted, Read, Run), (Unrestricted, Write, Run), (Unrestricted, Destructive, Run),
        ];
        for (level, class, want) in cases {
            assert_eq!(decide(level, class, Source::Ai), want, "{level:?} × {class:?}");
        }
    }

    #[test]
    fn manual_sql_is_never_asked_but_read_only_still_blocks_it() {
        use DbGuardLevel::*;
        for level in [ConfirmWrites, Graded, Unrestricted] {
            for class in [SqlClass::Read, SqlClass::Write, SqlClass::Destructive] {
                assert_eq!(decide(level, class, Source::Manual), Gate::Run, "{level:?} × {class:?}");
            }
        }
        assert_eq!(decide(ReadOnly, SqlClass::Write, Source::Manual), Gate::Deny);
        assert_eq!(decide(ReadOnly, SqlClass::Read, Source::Manual), Gate::Run);
    }

    #[test]
    fn the_policy_cap_lowers_but_never_raises_the_level() {
        use DbGuardLevel::*;
        assert_eq!(effective_level(Unrestricted, Some("graded")), Graded);
        assert_eq!(effective_level(ReadOnly, Some("unrestricted")), ReadOnly);
        assert_eq!(effective_level(Graded, None), Graded);
        // 認不得的上限字串當最嚴格。
        assert_eq!(effective_level(Unrestricted, Some("???")), ReadOnly);
    }

    #[test]
    fn source_defaults_to_the_strict_side() {
        assert_eq!(Source::parse(Some("manual")), Source::Manual);
        assert_eq!(Source::parse(Some("ai")), Source::Ai);
        assert_eq!(Source::parse(None), Source::Ai);
        assert_eq!(Source::parse(Some("whatever")), Source::Ai);
    }

    #[tokio::test]
    async fn a_read_never_asks() {
        let a = Scripted::new(Decision::Deny);
        let r = gate(&a, DbGuardLevel::ConfirmWrites, Source::Ai, "prod", "SELECT 1", Locale::ZhTw).await;
        assert!(r.allowed);
        assert!(a.asked.lock().is_empty());
    }

    #[tokio::test]
    async fn a_write_asks_with_the_connection_name_and_the_full_sql() {
        let a = Scripted::new(Decision::AllowOnce);
        let r = gate(&a, DbGuardLevel::ConfirmWrites, Source::Ai, "正式庫", "DELETE FROM t", Locale::ZhTw).await;
        assert!(r.allowed);
        let asked = a.asked.lock();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].kind, ApprovalKind::DbWrite);
        assert_eq!(asked[0].app, "正式庫");
        assert!(asked[0].detail.starts_with("DELETE FROM t"));
        assert!(asked[0].detail.contains("破壞性"), "沒有 WHERE 的 DELETE 要標成破壞性：{}", asked[0].detail);
    }

    #[tokio::test]
    async fn a_declined_write_is_refused_and_tells_the_model_not_to_retry() {
        let a = Scripted::new(Decision::Deny);
        let r = gate(&a, DbGuardLevel::Graded, Source::Ai, "c", "DROP TABLE t", Locale::ZhTw).await;
        assert!(!r.allowed);
        assert!(r.reason.unwrap().contains("不要重試"));
    }

    #[tokio::test]
    async fn read_only_refuses_without_asking() {
        let a = Scripted::new(Decision::AllowOnce);
        let r = gate(&a, DbGuardLevel::ReadOnly, Source::Ai, "c", "INSERT INTO t VALUES (1)", Locale::En).await;
        assert!(!r.allowed);
        assert!(r.reason.unwrap().contains("read-only"));
        assert!(a.asked.lock().is_empty());
    }

    #[tokio::test]
    async fn unrestricted_runs_a_drop_without_asking() {
        let a = Scripted::new(Decision::Deny);
        let r = gate(&a, DbGuardLevel::Unrestricted, Source::Ai, "c", "DROP TABLE t", Locale::ZhTw).await;
        assert!(r.allowed);
        assert!(a.asked.lock().is_empty());
    }
}
