//! AI 測試結果：格式檢查，以及決定哪些要人測。純函式，不讀寫資料庫。
use super::{invalid, required, text, Content, Result};
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

pub const MAX_CHECKS: usize = 400;
const MAX_FLOWS: usize = 20;
const MAX_SUITES: usize = 500;
const MAX_FAILURES: usize = 500;

/// 一項 AI 做過的檢查（通常是一條 E2E）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Check {
    /// 給 `suggest.check` 指定用；空白時自動編號。
    pub id: String,
    pub title: String,
    pub precondition: String,
    pub steps: String,
    pub expected: String,
    /// pass｜fail｜skipped｜unsure
    pub status: String,
    pub actual: String,
    /// 略過或不確定的原因。
    pub reason: String,
    /// 文字證據（命令輸出等）；只給工程師看。
    pub evidence: String,
    /// 截圖的檔名，另外上傳。
    pub shots: Vec<String>,
    /// 這項檢查對應的案例（T-001）或問題（D-001）。
    pub covers: Vec<String>,
}

/// 建議人工測：指向一個檢查，或自己寫操作與預期。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Suggest {
    pub check: String,
    pub title: String,
    pub precondition: String,
    pub steps: String,
    pub expected: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Untested {
    pub title: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Failure {
    pub name: String,
    pub message: String,
}

/// 單元測試等自動測試的數量。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Suite {
    pub name: String,
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub failures: Vec<Failure>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiReport {
    /// 預期結果由誰確認過。
    pub confirmed_by: String,
    /// 系統簡介。
    pub intro: String,
    pub checks: Vec<Check>,
    pub main_flows: Vec<Content>,
    pub suggest: Vec<Suggest>,
    pub untested: Vec<Untested>,
    pub suites: Vec<Suite>,
    /// JUnit XML 的內容；整理成 `suites` 後就不留。
    #[serde(skip_serializing)]
    pub junit: Vec<String>,
}

fn at<T>(what: &str, n: usize, r: Result<T>) -> Result<T> {
    r.map_err(|e| match e {
        super::Error::Invalid(m) => super::Error::Invalid(format!("{what}第 {} 筆：{m}", n + 1)),
        e => e,
    })
}

fn cap(what: &str, n: usize, max: usize) -> Result<()> {
    if n > max { invalid(format!("「{what}」最多 {max} 筆，收到 {n} 筆")) } else { Ok(()) }
}

fn content(title: &str, precondition: &str, steps: &str, expected: &str) -> Result<Content> {
    Content { title: title.into(), precondition: precondition.into(), steps: steps.into(), expected: expected.into() }.clean()
}

impl Check {
    fn clean(&self, n: usize) -> Result<Self> {
        let c = content(&self.title, &self.precondition, &self.steps, &self.expected)?;
        let (mut actual, mut reason) = (text("actual", &self.actual, 4000)?, text("reason", &self.reason, 2000)?);
        match self.status.as_str() {
            "pass" | "fail" => actual = required("actual（實際看到什麼）", &actual, 4000)?,
            "skipped" | "unsure" => reason = required("reason（略過或不確定的原因）", &reason, 2000)?,
            other => return invalid(format!("status 必須是 pass、fail、skipped 或 unsure，收到「{other}」")),
        }
        cap("shots", self.shots.len(), 10)?;
        let mut shots = Vec::new();
        for s in &self.shots {
            shots.push(shot_name(s)?);
        }
        cap("covers", self.covers.len(), 20)?;
        let mut covers: Vec<String> = Vec::new();
        for s in &self.covers {
            let r = reference(s)?;
            if !covers.contains(&r) {
                covers.push(r);
            }
        }
        let id = text("id", &self.id, 100)?;
        Ok(Self { id: if id.is_empty() { format!("#{}", n + 1) } else { id }, title: c.title, precondition: c.precondition, steps: c.steps, expected: c.expected, status: self.status.clone(), actual, reason, evidence: text("evidence", &self.evidence, 8000)?, shots, covers })
    }
    pub(crate) fn content(&self) -> Content {
        Content { title: self.title.clone(), precondition: self.precondition.clone(), steps: self.steps.clone(), expected: self.expected.clone() }
    }
    fn no_evidence(&self) -> bool {
        self.shots.is_empty() && self.evidence.is_empty()
    }
    /// 真的測了而且說得出依據。
    pub(crate) fn is_evidence(&self) -> bool {
        self.status == "fail" || self.status == "pass" && !self.no_evidence()
    }
    /// 放在清單項目上的摘要。文字證據不放，測試人員看不到命令輸出。
    pub fn brief(&self) -> Value {
        json!({"check": self.id, "status": self.status, "actual": self.actual, "reason": self.reason, "shots": self.shots, "covers": self.covers, "text_evidence": !self.evidence.is_empty()})
    }
}

/// 案例或問題的編號，寫法統一成 `D-004`。
fn reference(s: &str) -> Result<String> {
    let up = s.trim().to_ascii_uppercase();
    match up.split_once('-').map(|(k, n)| (k, n.parse::<u32>())) {
        Some(("D", Ok(n))) => Ok(super::report::defect_no(n.into())),
        Some(("T", Ok(n))) => Ok(super::coverage::case_no(n.into())),
        // 匯入的問題沿用對方的編號，例如 BUG-0009；存不存在之後再查。
        Some((k, Ok(_))) if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric()) => Ok(up),
        _ => invalid(format!("covers 要填案例或問題的編號，例如 T-001、D-004，收到「{}」", s.trim().chars().take(50).collect::<String>())),
    }
}

/// 截圖檔名只當識別用，不會拿來當路徑。
pub fn shot_name(s: &str) -> Result<String> {
    let s = required("截圖檔名", s, 120)?;
    if s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\')) {
        return invalid(format!("截圖檔名不可以包含路徑：{s}"));
    }
    Ok(s)
}

impl AiReport {
    /// 檢查並整理；有問題時說明是哪一筆。
    pub fn clean(&self) -> Result<Self> {
        cap("checks", self.checks.len(), MAX_CHECKS)?;
        cap("main_flows", self.main_flows.len(), MAX_FLOWS)?;
        cap("suggest", self.suggest.len(), 100)?;
        cap("untested", self.untested.len(), 200)?;
        let mut out = Self { confirmed_by: text("confirmed_by", &self.confirmed_by, 100)?, intro: text("intro", &self.intro, 4000)?, ..Self::default() };
        let mut ids = HashSet::new();
        for (n, c) in self.checks.iter().enumerate() {
            let c = at("checks ", n, c.clean(n))?;
            if !ids.insert(c.id.clone()) {
                return invalid(format!("checks 有重複的 id：{}", c.id));
            }
            out.checks.push(c);
        }
        for (n, f) in self.main_flows.iter().enumerate() {
            out.main_flows.push(at("main_flows ", n, f.clean())?);
        }
        for (n, s) in self.suggest.iter().enumerate() {
            let one = || -> Result<Suggest> {
                let reason = required("reason（為什麼建議人測）", &s.reason, 1000)?;
                if s.check.trim().is_empty() {
                    let c = content(&s.title, &s.precondition, &s.steps, &s.expected)?;
                    return Ok(Suggest { check: String::new(), title: c.title, precondition: c.precondition, steps: c.steps, expected: c.expected, reason });
                }
                if !ids.contains(s.check.trim()) {
                    return invalid(format!("找不到 id 是「{}」的 check", s.check.trim()));
                }
                Ok(Suggest { check: s.check.trim().into(), reason, ..Suggest::default() })
            };
            out.suggest.push(at("suggest ", n, one())?);
        }
        for (n, u) in self.untested.iter().enumerate() {
            let one = || Ok(Untested { title: required("title", &u.title, 200)?, reason: required("reason", &u.reason, 1000)? });
            out.untested.push(at("untested ", n, one())?);
        }
        let mut suites = self.suites.clone();
        for (n, x) in self.junit.iter().enumerate() {
            suites.extend(at("junit ", n, junit(x))?);
        }
        cap("suites", suites.len(), MAX_SUITES)?;
        cap("failures", suites.iter().map(|s| s.failures.len()).sum(), MAX_FAILURES)?;
        let short = |s: &str, n: usize| s.trim().chars().take(n).collect::<String>();
        out.suites = suites
            .into_iter()
            .map(|s| Suite { name: short(&s.name, 200), failures: s.failures.iter().map(|f| Failure { name: short(&f.name, 300), message: short(&f.message, 2000) }).collect(), ..s })
            .collect();
        Ok(out)
    }

    pub fn declared_shots(&self) -> HashSet<&str> {
        self.checks.iter().flat_map(|c| c.shots.iter().map(String::as_str)).collect()
    }

    /// 自動測試的 `(通過, 失敗, 略過)`。
    pub fn totals(&self) -> (u64, u64, u64) {
        self.suites.iter().fold((0, 0, 0), |t, s| (t.0 + u64::from(s.passed), t.1 + u64::from(s.failed), t.2 + u64::from(s.skipped)))
    }

    /// 給測試人員看的部分：用不懂程式的人看得懂的內容。
    pub fn for_testers(&self) -> Value {
        let (passed, failed, skipped) = self.totals();
        json!({"confirmed_by": self.confirmed_by, "intro": self.intro, "untested": self.untested, "auto": {"passed": passed, "failed": failed, "skipped": skipped, "any": !self.suites.is_empty()}, "checks": self.checks.len()})
    }
}

/// 讀 JUnit XML：每個直接含有 testcase 的 testsuite 一筆。
fn junit(xml: &str) -> Result<Vec<Suite>> {
    let bad = |m: String| super::Error::Invalid(format!("JUnit XML 讀不出來：{m}"));
    let attr = |e: &BytesStart, key: &[u8]| -> Result<String> {
        match e.try_get_attribute(key).map_err(|x| bad(x.to_string()))? {
            Some(a) => {
                let raw = std::str::from_utf8(&a.value).map_err(|x| bad(x.to_string()))?;
                Ok(quick_xml::escape::unescape(raw).map_err(|x| bad(x.to_string()))?.into_owned())
            }
            None => Ok(String::new()),
        }
    };
    let mut r = quick_xml::Reader::from_str(xml);
    let (mut out, mut open): (Vec<Suite>, Vec<Suite>) = (Vec::new(), Vec::new());
    // 目前的 testcase：（名稱, 結果, 訊息）
    let mut case: Option<(String, u8, String)> = None;
    let mut root = false;
    loop {
        let (e, empty) = match r.read_event().map_err(|x| bad(x.to_string()))? {
            Event::Eof => break,
            Event::DocType(_) => return Err(bad("不接受 DOCTYPE".into())),
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(e) => {
                match e.local_name().as_ref() {
                    b"testcase" => finish(&mut open, case.take()),
                    b"testsuite" => out.extend(open.pop()),
                    _ => {}
                }
                continue;
            }
            _ => continue,
        };
        match e.local_name().as_ref() {
            b"testsuites" => root = true,
            b"testsuite" => {
                root = true;
                let s = Suite { name: attr(&e, b"name")?, ..Suite::default() };
                if empty { out.push(s) } else { open.push(s) }
            }
            b"testcase" => {
                let (class, name) = (attr(&e, b"classname")?, attr(&e, b"name")?);
                let c = Some((if class.is_empty() || name.starts_with(&class) { name } else { format!("{class} › {name}") }, 0, String::new()));
                if empty { finish(&mut open, c) } else { case = c }
            }
            k @ (b"failure" | b"error" | b"skipped") => {
                if let Some(c) = case.as_mut() {
                    let level = if k == b"skipped" { 1 } else { 2 };
                    if level > c.1 {
                        (c.1, c.2) = (level, attr(&e, b"message")?);
                    }
                }
            }
            _ => {}
        }
    }
    if !root || !open.is_empty() {
        return Err(bad("不是完整的 JUnit 報告".into()));
    }
    out.retain(|s| s.passed + s.failed + s.skipped > 0);
    Ok(out)
}

fn finish(open: &mut [Suite], case: Option<(String, u8, String)>) {
    let (Some(s), Some((name, level, message))) = (open.last_mut(), case) else { return };
    match level {
        0 => s.passed += 1,
        1 => s.skipped += 1,
        _ => {
            s.failed += 1;
            s.failures.push(Failure { name, message });
        }
    }
}

/// 排進清單的一項。
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub content: Content,
    /// must｜suggest｜optional
    pub level: &'static str,
    /// 為什麼是這個級別；畫面依代碼顯示文字。
    pub code: &'static str,
    /// AI 寫的原因。
    pub why: String,
    pub ai: Option<Value>,
    pub sampled: bool,
}

/// AI 帶入的項目。`samples`＝抽測幾項；`pick(n)` 回傳 0..n 的一個數。
/// 必測的排在前面；操作與預期相同的只留最嚴的一筆。
pub fn plan(r: &AiReport, samples: usize, explore: bool, pick: &mut dyn FnMut(usize) -> usize) -> Vec<Planned> {
    let mut out: Vec<Planned> = r.main_flows.iter().map(|c| Planned { content: c.clone(), level: "must", code: "main_flow", why: String::new(), ai: None, sampled: false }).collect();
    for c in &r.checks {
        let asked = r.suggest.iter().find(|s| s.check == c.id);
        let (level, code) = match c.status.as_str() {
            "fail" => ("must", "ai_fail"),
            "skipped" => ("must", "ai_skipped"),
            "unsure" => ("must", "ai_unsure"),
            _ if c.no_evidence() => ("must", "ai_no_evidence"),
            _ if asked.is_some() => ("suggest", "suggest"),
            _ => ("optional", ""),
        };
        out.push(Planned { content: c.content(), level, code, why: asked.map(|s| s.reason.clone()).unwrap_or_default(), ai: Some(c.brief()), sampled: false });
    }
    // 沒有 AI 結果可以依據的建議，不能略過。
    out.extend(r.suggest.iter().filter(|s| s.check.is_empty()).map(|s| Planned {
        content: Content { title: s.title.clone(), precondition: s.precondition.clone(), steps: s.steps.clone(), expected: s.expected.clone() },
        level: "must", code: "suggest", why: s.reason.clone(), ai: None, sampled: false,
    }));
    if explore {
        out.push(Planned {
            content: Content {
                title: "自由操作 10～15 分鐘".into(), precondition: String::new(),
                steps: "不照步驟，自己使用系統 10～15 分鐘，試試不同的輸入和順序。".into(),
                expected: "每個畫面都看得懂、用得順。有問題就按「回報清單以外的問題」；做完後按「通過」。".into(),
            },
            level: "must", code: "explore", why: String::new(), ai: None, sampled: false,
        });
    }
    // 先去重再抽測，才不會抽到已經要測的項目。
    out.sort_by_key(|p| rank(p.level));
    let mut kept: Vec<Planned> = Vec::new();
    for p in out {
        match kept.iter_mut().find(|k| k.content.same(&p.content)) {
            Some(k) => k.ai = k.ai.take().or(p.ai),
            None => kept.push(p),
        }
    }
    let mut pool: Vec<usize> = (0..kept.len()).filter(|i| kept[*i].level == "optional").collect();
    for _ in 0..samples.min(pool.len()) {
        let i = pool.swap_remove(pick(pool.len()) % pool.len());
        (kept[i].level, kept[i].code, kept[i].sampled) = ("suggest", "sampled", true);
    }
    kept.sort_by_key(|p| rank(p.level));
    kept
}

fn rank(level: &str) -> u8 {
    match level {
        "must" => 0,
        "suggest" => 1,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(id: &str, status: &str) -> Check {
        Check { id: id.into(), steps: format!("{id} 操作"), expected: "成功".into(), status: status.into(), actual: "看到成功".into(), reason: "沒有測試帳號".into(), shots: vec![format!("{id}.png")], ..Default::default() }
    }
    fn message<T: std::fmt::Debug>(r: Result<T>) -> String {
        match r.unwrap_err() {
            super::super::Error::Invalid(m) => m,
            e => format!("{e:?}"),
        }
    }
    fn level<'a>(p: &'a [Planned], steps: &str) -> (&'a str, &'a str) {
        let p = p.iter().find(|p| p.content.steps.starts_with(steps)).unwrap();
        (p.level, p.code)
    }

    #[test]
    fn anything_the_ai_is_not_sure_about_must_be_tested_by_a_person() {
        let r = AiReport {
            checks: vec![check("a", "pass"), check("b", "fail"), check("c", "skipped"), check("d", "unsure"), Check { shots: vec![], ..check("e", "pass") }, Check { shots: vec![], evidence: "HTTP 401".into(), ..check("f", "pass") }, check("g", "pass")],
            main_flows: vec![Content { steps: "登入後下單".into(), expected: "看到訂單".into(), ..Default::default() }],
            suggest: vec![Suggest { check: "g".into(), reason: "金額".into(), ..Default::default() }, Suggest { check: "b".into(), reason: "x".into(), ..Default::default() }, Suggest { steps: "看排版".into(), expected: "不跑版".into(), reason: "感受".into(), ..Default::default() }],
            ..Default::default()
        }
        .clean()
        .unwrap();
        let p = plan(&r, 0, true, &mut |_| 0);
        assert_eq!(level(&p, "a "), ("optional", ""));
        assert_eq!(level(&p, "b "), ("must", "ai_fail"), "AI 建議不能把必測降級");
        assert_eq!(level(&p, "c "), ("must", "ai_skipped"));
        assert_eq!(level(&p, "d "), ("must", "ai_unsure"));
        assert_eq!(level(&p, "e "), ("must", "ai_no_evidence"));
        assert_eq!(level(&p, "f "), ("optional", ""), "文字證據也算");
        assert_eq!(level(&p, "g "), ("suggest", "suggest"));
        assert_eq!(level(&p, "看排版"), ("must", "suggest"), "沒有 AI 結果可以依據");
        assert_eq!(level(&p, "登入後下單"), ("must", "main_flow"));
        assert_eq!(level(&p, "不照步驟"), ("must", "explore"));
        assert!(!plan(&r, 0, false, &mut |_| 0).iter().any(|p| p.code == "explore"));
        assert!(p.windows(2).all(|w| rank(w[0].level) <= rank(w[1].level)), "必測排前面");
        let f = p.iter().find(|p| p.content.steps.starts_with("f ")).unwrap();
        assert!(!f.ai.as_ref().unwrap().to_string().contains("401"), "命令輸出不放進清單");
    }

    #[test]
    fn samples_come_only_from_what_would_be_skipped() {
        let r = AiReport { checks: (0..5).map(|n| check(&format!("c{n}"), if n == 0 { "fail" } else { "pass" })).collect(), ..Default::default() }.clean().unwrap();
        for (want, got) in [(0, 0), (2, 2), (10, 4)] {
            let p = plan(&r, want, false, &mut |n| n - 1);
            assert_eq!(p.iter().filter(|p| p.sampled && p.level == "suggest").count(), got);
            assert_eq!(p.len(), 5);
        }
    }

    #[test]
    fn the_same_item_is_kept_once_at_the_stricter_level() {
        let same = Content { steps: "a 操作".into(), expected: "成功".into(), ..Default::default() };
        let r = AiReport { checks: vec![check("a", "pass")], main_flows: vec![same], ..Default::default() }.clean().unwrap();
        let p = plan(&r, 3, false, &mut |_| 0);
        assert_eq!((p.len(), p[0].level, p[0].code), (1, "must", "main_flow"));
        assert_eq!(p[0].ai.as_ref().unwrap()["status"], "pass", "AI 的結果留著對照");
    }

    #[test]
    fn mistakes_are_explained_with_their_position() {
        let one = |c: Check| message(AiReport { checks: vec![check("a", "pass"), c], ..Default::default() }.clean());
        assert!(one(check("b", "ok")).contains("checks 第 2 筆") && one(check("b", "ok")).contains("ok"));
        assert!(one(Check { actual: " ".into(), ..check("b", "pass") }).contains("actual"));
        assert!(one(Check { reason: String::new(), ..check("b", "unsure") }).contains("reason"));
        assert!(one(check("a", "pass")).contains("重複"));
        assert!(one(Check { covers: vec!["負數".into()], ..check("b", "pass") }).contains("負數"));
        let c = AiReport { checks: vec![Check { covers: vec![" d-4 ".into(), "D-004".into(), "T-12".into()], ..check("b", "pass") }], ..Default::default() }.clean().unwrap();
        assert_eq!(c.checks[0].covers, ["D-004", "T-012"], "寫法統一、去掉重複");
        assert!(one(Check { shots: vec!["../x.png".into()], ..check("b", "pass") }).contains("路徑"));
        assert!(message(AiReport { suggest: vec![Suggest { check: "zz".into(), reason: "r".into(), ..Default::default() }], ..Default::default() }.clean()).contains("zz"));
        assert!(message(AiReport { checks: vec![check("x", "pass"); MAX_CHECKS + 1], ..Default::default() }.clean()).contains("最多"));
        assert!(serde_json::from_value::<AiReport>(json!({"check": []})).is_err(), "欄位打錯要拒絕");
    }

    #[test]
    fn junit_from_common_tools_is_counted() {
        let x = r#"<?xml version="1.0"?><testsuites tests="5"><testsuite name="api"><testcase classname="Order" name="total"/><testcase classname="Order" name="neg"><failure message="expected &lt;0&gt;">stack</failure></testcase>
            <testcase name="later"><skipped/></testcase></testsuite><testsuite name="outer"><testsuite name="inner"><testcase name="boom"><error message="e"/></testcase><testcase name="ok"><system-out>x</system-out></testcase></testsuite></testsuite></testsuites>"#;
        let r = AiReport { junit: vec![x.into()], ..Default::default() }.clean().unwrap();
        assert_eq!(r.totals(), (2, 2, 1));
        assert_eq!(r.suites.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["api", "inner"]);
        assert_eq!(r.suites[0].failures, [Failure { name: "Order › neg".into(), message: "expected <0>".into() }]);
        assert!(!serde_json::to_string(&r).unwrap().contains("junit"), "原始 XML 不留");
        for bad in ["", "<html></html>", "<testsuite><testcase name=\"a\">", "<!DOCTYPE x [<!ENTITY a \"b\">]><testsuite/>"] {
            assert!(junit(bad).is_err(), "{bad}");
        }
    }
}
