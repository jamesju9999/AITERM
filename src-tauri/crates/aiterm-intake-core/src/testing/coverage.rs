//! 人測結果回到 AI 測試：哪些案例與問題要有自動測試，最近一次的 AI 結果涵蓋了哪些。
//! 只看 AI 宣稱對應哪個編號，不驗證自動測試真的測到。
use super::ai::{AiReport, Check};
use super::cases::Case;
use super::defects::{self, Defect};
use super::{invalid, report, Content, Result};
use serde_json::{json, Value};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::{HashMap, HashSet};

pub fn case_no(no: i64) -> String {
    format!("T-{no:03}")
}

/// 一項該有自動測試的內容。問題有對應的啟用案例時合成一筆。
pub(crate) struct Entry {
    pub refs: Vec<String>,
    pub content: Content,
    pub case: Option<Case>,
    pub defects: Vec<Defect>,
    /// 修好的問題：AI 沒有對應時，每一版都要人測。
    pub required: bool,
    /// AI 曾經說通過、人測不通過。
    ai_missed: bool,
}

impl Entry {
    /// AI 有沒有說這項檢查就是在測它；不管測得成不成功。
    fn claimed(&self, c: &Check) -> bool {
        c.covers.iter().any(|r| self.refs.contains(r)) || self.content.same(&c.content())
    }
    fn covered_by<'a>(&self, r: &'a AiReport) -> Vec<&'a str> {
        r.checks.iter().filter(|c| self.claimed(c) && c.is_evidence()).map(|c| c.id.as_str()).collect()
    }
}

/// 修好了（等重測或已結案）。
fn fixed(d: &Defect) -> bool {
    match d.status.as_str() {
        "closed" => d.resolution.as_deref() == Some("fixed"),
        "retest" => d.fix.as_ref().is_some_and(|f| f.result == "fixed"),
        _ => false,
    }
}

pub(crate) async fn entries(c: &mut SqliteConnection, pid: &str) -> Result<Vec<Entry>> {
    let cases: Vec<Case> = sqlx::query_as("SELECT * FROM test_cases WHERE project_id = ? ORDER BY no").bind(pid).fetch_all(&mut *c).await?;
    // 在清單上發現的問題記得原本的前置條件。
    let pre: HashMap<String, String> = sqlx::query_as("SELECT d.id, i.precondition FROM test_defects d JOIN test_items i ON i.id = d.item_id WHERE d.project_id = ?").bind(pid).fetch_all(&mut *c).await?.into_iter().collect();
    let missed: HashSet<String> = sqlx::query_scalar(
        "SELECT d.id FROM test_defects d WHERE d.project_id = ? AND EXISTS (SELECT 1 FROM test_items i WHERE (i.id = d.item_id OR i.defect_id = d.id) AND i.result = 'fail' AND i.carried = 0 AND json_extract(i.ai, '$.status') = 'pass')",
    )
    .bind(pid)
    .fetch_all(&mut *c)
    .await?
    .into_iter()
    .collect();
    let active: HashSet<String> = sqlx::query_scalar("SELECT id FROM test_rounds WHERE project_id = ? AND status IN ('preparing','testing')").bind(pid).fetch_all(&mut *c).await?.into_iter().collect();
    let mut out: Vec<Entry> = cases
        .iter()
        .filter(|k| k.status == "active")
        .map(|k| Entry { refs: vec![case_no(k.no)], content: k.content(), case: Some(k.clone()), defects: Vec::new(), required: false, ai_missed: false })
        .collect();
    for d in defects::all(c, pid).await? {
        let (fixed, closed) = (fixed(&d), d.status == "closed");
        if active.contains(&d.round_id) || (closed && !fixed) {
            continue;
        }
        let case = d.case_id.as_ref().and_then(|id| cases.iter().find(|k| k.id == *id));
        // 停用案例＝不用再測了。
        if closed && case.is_some_and(|k| k.status == "disabled") {
            continue;
        }
        let missed = missed.contains(&d.id);
        let no = report::defect_no(d.no);
        let ext = d.ext_id.as_ref().map(|e| e.to_ascii_uppercase());
        match out.iter_mut().find(|e| e.case.as_ref().is_some_and(|k| Some(&k.id) == d.case_id.as_ref())) {
            Some(e) => {
                e.refs.push(no);
                e.refs.extend(ext);
                e.required |= fixed;
                e.ai_missed |= missed;
                e.defects.push(d);
            }
            None => {
                let content = Content { title: d.title.clone(), precondition: pre.get(&d.id).cloned().unwrap_or_default(), steps: d.steps.clone(), expected: d.expected.clone() };
                out.push(Entry { refs: [Some(no), ext].into_iter().flatten().collect(), content, case: None, defects: vec![d], required: fixed, ai_missed: missed });
            }
        }
    }
    Ok(out)
}

/// 修好的問題中，這份結果完全沒有提到的。有提到但沒測成的，那項檢查本來就是必測。
pub(crate) async fn unclaimed(c: &mut SqliteConnection, pid: &str, r: &AiReport) -> Result<Vec<Entry>> {
    Ok(entries(c, pid).await?.into_iter().filter(|e| e.required && !r.checks.iter().any(|k| e.claimed(k))).collect())
}

/// `covers` 的編號都要存在；停用或結案的也可以填。
pub(crate) async fn check_refs(c: &mut SqliteConnection, pid: &str, r: &AiReport) -> Result<()> {
    if r.checks.iter().all(|k| k.covers.is_empty()) {
        return Ok(());
    }
    let mut known: HashSet<String> = HashSet::new();
    known.extend(sqlx::query_scalar::<_, i64>("SELECT no FROM test_cases WHERE project_id = ?").bind(pid).fetch_all(&mut *c).await?.into_iter().map(case_no));
    known.extend(sqlx::query_scalar::<_, i64>("SELECT no FROM test_defects WHERE project_id = ?").bind(pid).fetch_all(&mut *c).await?.into_iter().map(report::defect_no));
    known.extend(sqlx::query_scalar::<_, String>("SELECT upper(ext_id) FROM test_defects WHERE project_id = ? AND ext_id IS NOT NULL").bind(pid).fetch_all(&mut *c).await?);
    for k in &r.checks {
        if let Some(x) = k.covers.iter().find(|x| !known.contains(*x)) {
            return invalid(format!("checks 的「{}」：covers 找不到編號 {x}", k.id));
        }
    }
    Ok(())
}

/// 給 AI 開始測試前看的清單，也用在專案頁。`based_on`＝最近一次送來的 AI 結果；沒有送過是 null。
pub async fn list(pool: &SqlitePool, pid: &str) -> Result<Value> {
    let mut c = pool.acquire().await?;
    let last: Option<(String, i64, String, String)> = sqlx::query_as("SELECT r.id, r.no, r.version, a.content FROM test_ai_reports a JOIN test_rounds r ON r.id = a.round_id WHERE r.project_id = ? AND r.status <> 'cancelled' ORDER BY r.no DESC LIMIT 1").bind(pid).fetch_optional(&mut *c).await?;
    let ai: AiReport = last.as_ref().and_then(|l| serde_json::from_str(&l.3).ok()).unwrap_or_default();
    let items: Vec<Value> = entries(&mut c, pid)
        .await?
        .iter()
        .map(|e| {
            let by = e.covered_by(&ai);
            let found: Vec<Value> = e.defects.iter().map(|d| json!({"no": report::defect_no(d.no), "status": d.status, "actual": d.actual, "cause": d.fix.as_ref().map(|f| &f.reason), "tests": d.fix.as_ref().map(|f| &f.tests)})).collect();
            json!({
                "refs": e.refs, "kind": if e.case.is_some() { "case" } else { "defect" }, "title": e.content.title, "precondition": e.content.precondition, "steps": e.content.steps, "expected": e.content.expected,
                "every_round": e.case.as_ref().is_some_and(|k| k.every_round), "required": e.required, "ai_missed": e.ai_missed, "covered": !by.is_empty(), "covered_by": by, "defects": found,
            })
        })
        .collect();
    Ok(json!({"project": pid, "based_on": last.map(|l| json!({"round": l.0, "no": l.1, "version": l.2})), "items": items}))
}

#[cfg(test)]
mod tests {
    /// 打開專案時每個問題都會找一次測過它的項目；少了索引就要把所有專案的項目掃一遍，資料多時要等好幾分鐘。
    #[tokio::test]
    async fn finding_items_of_a_defect_does_not_scan_every_item() {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        super::super::init_schema(&p).await.unwrap();
        let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as("EXPLAIN QUERY PLAN SELECT 1 FROM test_items i WHERE i.id = 'a' OR i.defect_id = 'b'").fetch_all(&p).await.unwrap();
        assert!(plan.iter().any(|r| r.3.contains("test_items_defect")) && !plan.iter().any(|r| r.3.starts_with("SCAN")), "{plan:?}");
    }
}
