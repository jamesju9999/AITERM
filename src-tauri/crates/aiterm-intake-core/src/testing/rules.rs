//! 純判斷：不讀寫資料庫。
use super::{invalid, required, text, Result};
use serde::{Deserialize, Serialize};

/// 一輪清單的數量。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    pub total: i64,
    pub pass: i64,
    pub fail: i64,
    pub blocked: i64,
    pub pending: i64,
    pub known: i64,
    /// 採用 AI 結果，沒有經過人測。
    #[serde(default)]
    pub ai: i64,
}

/// 送出後的結論。`extra`＝這一輪回報、清單以外的問題數；`unresolved`＝專案裡還沒解決的缺陷數。
pub fn conclude(c: &Counts, extra: i64, unresolved: i64) -> Result<&'static str> {
    if c.total == 0 {
        return invalid("清單是空的，請先加入要測的項目");
    }
    // 有不通過就可以提前送出，沒測的留到下一輪。
    if c.fail + extra > 0 {
        return Ok("failed");
    }
    if c.blocked > 0 {
        return invalid(format!("還有 {} 項「無法測試」，請先處理", c.blocked));
    }
    if c.pending > 0 {
        return invalid(format!("還有 {} 項沒測", c.pending));
    }
    if c.ai > 0 && c.pass == 0 {
        return invalid("至少要有一項由人測過，不能全部採用 AI 的結果");
    }
    Ok(if c.known + unresolved > 0 { "known_issues" } else { "passed" })
}

/// 還沒解決的缺陷狀態。
pub const UNRESOLVED: &str = "('open','fixing','retest','on_hold','deferred','wont_fix')";

pub fn is_hold(status: &str) -> bool {
    matches!(status, "on_hold" | "deferred" | "wont_fix")
}

/// 修正回報，或暫緩／延後／不修的內容。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FixReport {
    /// fixed｜cannot_reproduce｜not_a_bug｜on_hold｜deferred｜wont_fix
    pub result: String,
    pub reason: String,
    /// 修正的版本。
    pub version: String,
    /// 可能影響的地方。
    pub impact: String,
    /// 補了什麼自動測試，沒補的原因也寫在這裡。
    pub tests: String,
    pub wait_for: String,
    /// YYYY-MM-DD
    pub next_check: String,
    pub target_version: String,
    /// 誰回報的；由 server 填。
    pub by: String,
    pub at: i64,
    /// 從哪裡來的：空白＝AITerm；`clickup`＝工程師在 ClickUp 回報，內容可能不齊。由 server 填。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
}

impl FixReport {
    /// 檢查必填欄位；不相干的欄位清掉，免得報告上出現沒意義的內容。
    pub fn clean(&self) -> Result<Self> {
        let mut out = Self { result: self.result.clone(), reason: required("原因", &self.reason, 4000)?, ..Self::default() };
        match self.result.as_str() {
            "fixed" => {
                out.version = required("修正的版本", &self.version, 100)?;
                out.impact = text("可能影響的地方", &self.impact, 2000)?;
                out.tests = required("補了什麼自動測試（沒有補請寫原因）", &self.tests, 2000)?;
            }
            "cannot_reproduce" | "not_a_bug" | "wont_fix" => {}
            "on_hold" => {
                out.wait_for = required("等誰", &self.wait_for, 200)?;
                out.next_check = self.next_check.trim().to_string();
                if chrono::NaiveDate::parse_from_str(&out.next_check, "%Y-%m-%d").is_err() {
                    return invalid("請選擇「下次檢查日期」");
                }
            }
            "deferred" => out.target_version = required("預計哪一版處理", &self.target_version, 100)?,
            _ => return invalid("請選擇處理結果"),
        }
        Ok(out)
    }
}

/// 暫緩的問題到了該檢查的日子。
pub fn hold_due(status: &str, next_check: &str, today: chrono::NaiveDate) -> bool {
    status == "on_hold" && chrono::NaiveDate::parse_from_str(next_check, "%Y-%m-%d").is_ok_and(|d| d <= today)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(pass: i64, fail: i64, blocked: i64, pending: i64, known: i64) -> Counts {
        Counts { total: pass + fail + blocked + pending + known, pass, fail, blocked, pending, known, ai: 0 }
    }

    #[test]
    fn a_round_passes_only_when_everything_was_tested_and_nothing_is_left() {
        assert_eq!(conclude(&c(3, 0, 0, 0, 0), 0, 0).unwrap(), "passed");
        assert_eq!(conclude(&c(2, 0, 0, 0, 1), 0, 1).unwrap(), "known_issues");
        assert_eq!(conclude(&c(3, 0, 0, 0, 0), 0, 1).unwrap(), "known_issues", "清單外還有沒解決的問題");
        assert!(conclude(&c(0, 0, 0, 0, 0), 0, 0).is_err(), "空清單不算通過");
        assert!(conclude(&c(2, 0, 0, 1, 0), 0, 0).is_err());
        assert!(conclude(&c(2, 0, 1, 0, 0), 0, 0).is_err());
        let ai = |pass| Counts { total: pass + 5, pass, ai: 5, ..Default::default() };
        assert_eq!(conclude(&ai(1), 0, 0).unwrap(), "passed");
        assert!(conclude(&ai(0), 0, 0).is_err(), "沒有人測過就不能通過");
    }

    #[test]
    fn a_failure_can_be_sent_before_everything_is_tested() {
        assert_eq!(conclude(&c(1, 1, 1, 5, 0), 0, 0).unwrap(), "failed");
        assert_eq!(conclude(&c(3, 0, 0, 2, 0), 1, 1).unwrap(), "failed", "清單外的問題也算不通過");
    }

    #[test]
    fn each_kind_of_report_has_its_own_required_fields() {
        let base = FixReport { reason: "沒檢查負數".into(), ..Default::default() };
        let ok = |r: FixReport| r.clean().is_ok();
        assert!(!ok(FixReport { result: "fixed".into(), ..base.clone() }));
        assert!(ok(FixReport { result: "fixed".into(), version: "r41".into(), tests: "新增負數測試".into(), ..base.clone() }));
        assert!(!ok(FixReport { result: "on_hold".into(), wait_for: "客戶".into(), ..base.clone() }));
        assert!(!ok(FixReport { result: "on_hold".into(), wait_for: "客戶".into(), next_check: "2027-02-30".into(), ..base.clone() }));
        assert!(ok(FixReport { result: "on_hold".into(), wait_for: "客戶".into(), next_check: "2027-02-03".into(), ..base.clone() }));
        assert!(!ok(FixReport { result: "deferred".into(), ..base.clone() }));
        assert!(ok(FixReport { result: "not_a_bug".into(), ..base.clone() }));
        assert!(!ok(FixReport { result: "closed".into(), ..base.clone() }), "工程師不能直接結案");
        assert!(!ok(FixReport { result: "not_a_bug".into(), reason: " ".into(), ..base }));
    }

    #[test]
    fn a_hold_is_due_on_its_date() {
        let d = |s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        assert!(!hold_due("on_hold", "2027-02-03", d("2027-02-02")));
        assert!(hold_due("on_hold", "2027-02-03", d("2027-02-03")));
        assert!(!hold_due("deferred", "2027-02-03", d("2027-03-03")));
    }
}
