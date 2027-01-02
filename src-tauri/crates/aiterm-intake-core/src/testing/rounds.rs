//! 測試輪次與清單項目。一個專案同時只測一版。
use super::defects::{self, Defect};
use super::rules::{self, Counts};
use super::{ai, begin, cases, conflict, coverage, external, invalid, log, new_id, now, people, report, required, shots, text, Actor, Content, Error, Result};
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::HashMap;

pub const MAX_ITEMS: usize = 500;
/// 修好的問題，AI 還沒有對應的自動測試；`why` 放編號。
pub(crate) const UNCOVERED: &str = "ai_uncovered";
pub(crate) const REFS: &str = "、";
const DAY: i64 = 86_400;
const COLUMNS: &str = "id, project_id, no, source, subject_sha, version, url, summary, status, parent_id, days, deadline, rev, created_by, created_at, opened_by, opened_at, ended_by, ended_at, reason";

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Round {
    pub id: String,
    pub project_id: String,
    pub no: i64,
    pub source: String,
    pub subject_sha: String,
    pub version: String,
    pub url: String,
    pub summary: String,
    /// preparing｜testing｜passed｜failed｜known_issues｜released｜cancelled
    pub status: String,
    pub parent_id: Option<String>,
    pub days: i64,
    pub deadline: i64,
    pub rev: i64,
    pub created_by: String,
    pub created_at: i64,
    pub opened_by: Option<String>,
    pub opened_at: Option<i64>,
    pub ended_by: Option<String>,
    pub ended_at: Option<i64>,
    pub reason: String,
}

impl Round {
    pub fn active(&self) -> bool {
        matches!(self.status.as_str(), "preparing" | "testing")
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Item {
    pub id: String,
    pub round_id: String,
    pub case_id: Option<String>,
    /// 帶入時案例的版次；案例改過就要重新測。
    pub case_version: Option<i64>,
    pub sort: i64,
    pub title: String,
    pub precondition: String,
    pub steps: String,
    pub expected: String,
    pub every_round: bool,
    pub assignee_id: Option<String>,
    pub assignee: Option<String>,
    /// pending｜pass｜fail｜blocked｜known｜ai_accepted（採用 AI 結果，沒有人測）
    pub result: String,
    pub actual: String,
    pub judged_by: Option<String>,
    pub judged_by_id: Option<String>,
    pub judged_at: Option<i64>,
    /// 上一輪通過、這一輪沿用。
    pub carried: bool,
    pub added_late: bool,
    pub added_by: String,
    pub defect_id: Option<String>,
    pub rev: i64,
    /// must（一定要人測）｜suggest（建議測，可略過）｜optional（AI 已測過）
    pub level: String,
    /// 為什麼是這個級別。
    pub code: String,
    /// AI 建議人測的原因。
    pub why: String,
    /// 這一項的 AI 結果。
    #[serde(serialize_with = "raw_json")]
    pub ai: Option<String>,
    /// 從 AI 已通過的項目抽出來的。
    pub sampled: bool,
    /// AI 帶入的項目；人工加入、只是附上 AI 結果的不算。
    pub by_ai: bool,
    /// 提議不用測的人、原因與同意的人。
    pub skip_by: Option<String>,
    pub skip_reason: String,
    pub skip_ok_by: Option<String>,
}

fn raw_json<S: serde::Serializer>(v: &Option<String>, s: S) -> std::result::Result<S::Ok, S::Error> {
    v.as_deref().and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok()).serialize(s)
}

impl Item {
    fn blank(round_id: &str, content: Content, by: &Actor) -> Self {
        Self {
            id: new_id(), round_id: round_id.into(), case_id: None, case_version: None, sort: 0, title: content.title, precondition: content.precondition, steps: content.steps, expected: content.expected, every_round: false,
            assignee_id: None, assignee: None, result: "pending".into(), actual: String::new(), judged_by: None, judged_by_id: None, judged_at: None, carried: false, added_late: false,
            added_by: by.name.clone(), defect_id: None, rev: 1, level: "must".into(), code: String::new(), why: String::new(), ai: None, sampled: false, by_ai: false, skip_by: None, skip_reason: String::new(), skip_ok_by: None,
        }
    }
    fn of_case(round_id: &str, case: &cases::Case, by: &Actor) -> Self {
        Self { case_id: Some(case.id.clone()), case_version: Some(case.version), every_round: case.every_round, ..Self::blank(round_id, case.content(), by) }
    }
    fn planned(round_id: &str, p: ai::Planned, by: &Actor) -> Self {
        let result = if p.level == "optional" { "ai_accepted" } else { "pending" };
        Self { level: p.level.into(), code: p.code.into(), why: p.why, ai: p.ai.map(|v| v.to_string()), sampled: p.sampled, by_ai: true, result: result.into(), ..Self::blank(round_id, p.content, by) }
    }
    fn same(&self, c: &Content) -> bool {
        (&self.precondition, &self.steps, &self.expected) == (&c.precondition, &c.steps, &c.expected)
    }
    /// 案例庫或人工加入的已經有這一項：附上 AI 的結果。AI 有疑慮的，以前通過也要重測。
    fn merge(&mut self, p: ai::Planned) {
        self.ai = p.ai.map(|v| v.to_string());
        if p.level == "must" {
            self.reset();
            (self.code, self.why) = (p.code.into(), p.why);
        }
    }
    pub fn ai_value(&self) -> serde_json::Value {
        self.ai.as_deref().and_then(|v| serde_json::from_str(v).ok()).unwrap_or_default()
    }
    fn raise(&mut self, code: &str) {
        self.reset();
        (self.level, self.code, self.sampled) = ("must".into(), code.into(), false);
    }
    fn reset(&mut self) {
        (self.skip_by, self.skip_ok_by) = (None, None);
        self.skip_reason.clear();
        self.result = "pending".into();
        self.actual.clear();
        (self.judged_by, self.judged_by_id, self.judged_at, self.carried) = (None, None, None, false);
    }
}

pub(crate) async fn get(c: &mut SqliteConnection, id: &str) -> Result<Round> {
    sqlx::query_as(&format!("SELECT {COLUMNS} FROM test_rounds WHERE id = ?")).bind(id).fetch_optional(c).await?.ok_or(Error::NotFound)
}

pub async fn find(pool: &SqlitePool, id: &str) -> Result<Round> {
    get(&mut *pool.acquire().await?, id).await
}

pub(crate) async fn items(c: &mut SqliteConnection, round: &str) -> Result<Vec<Item>> {
    Ok(sqlx::query_as("SELECT * FROM test_items WHERE round_id = ? ORDER BY sort, id").bind(round).fetch_all(c).await?)
}

pub async fn find_item(pool: &SqlitePool, id: &str) -> Result<Item> {
    get_item(&mut *pool.acquire().await?, id).await
}

async fn get_item(c: &mut SqliteConnection, id: &str) -> Result<Item> {
    sqlx::query_as("SELECT * FROM test_items WHERE id = ?").bind(id).fetch_optional(c).await?.ok_or(Error::NotFound)
}

async fn insert_item(c: &mut SqliteConnection, i: &Item) -> Result<()> {
    sqlx::query(
        "INSERT INTO test_items(id, round_id, case_id, sort, title, precondition, steps, expected, every_round, assignee_id, assignee, result, actual, judged_by, judged_by_id, judged_at, carried, added_late, added_by, defect_id, case_version, level, code, why, ai, sampled, skip_by, skip_reason, skip_ok_by, by_ai)
         VALUES (?1,?2,?3,(SELECT COALESCE(MAX(sort),0)+1 FROM test_items WHERE round_id = ?2),?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29)",
    )
    .bind(&i.id)
    .bind(&i.round_id)
    .bind(&i.case_id)
    .bind(&i.title)
    .bind(&i.precondition)
    .bind(&i.steps)
    .bind(&i.expected)
    .bind(i.every_round)
    .bind(&i.assignee_id)
    .bind(&i.assignee)
    .bind(&i.result)
    .bind(&i.actual)
    .bind(&i.judged_by)
    .bind(&i.judged_by_id)
    .bind(i.judged_at)
    .bind(i.carried)
    .bind(i.added_late)
    .bind(&i.added_by)
    .bind(&i.defect_id)
    .bind(i.case_version)
    .bind(&i.level)
    .bind(&i.code)
    .bind(&i.why)
    .bind(&i.ai)
    .bind(i.sampled)
    .bind(&i.skip_by)
    .bind(&i.skip_reason)
    .bind(&i.skip_ok_by)
    .bind(i.by_ai)
    .execute(c)
    .await?;
    Ok(())
}

async fn save_item(c: &mut SqliteConnection, i: &Item) -> Result<()> {
    sqlx::query("UPDATE test_items SET title = ?, precondition = ?, steps = ?, expected = ?, assignee_id = ?, assignee = ?, result = ?, actual = ?, judged_by = ?, judged_by_id = ?, judged_at = ?, carried = ?, defect_id = ?, level = ?, code = ?, ai = ?, sampled = ?, skip_by = ?, skip_reason = ?, skip_ok_by = ?, rev = rev + 1 WHERE id = ?")
        .bind(&i.title)
        .bind(&i.precondition)
        .bind(&i.steps)
        .bind(&i.expected)
        .bind(&i.assignee_id)
        .bind(&i.assignee)
        .bind(&i.result)
        .bind(&i.actual)
        .bind(&i.judged_by)
        .bind(&i.judged_by_id)
        .bind(i.judged_at)
        .bind(i.carried)
        .bind(&i.defect_id)
        .bind(&i.level)
        .bind(&i.code)
        .bind(&i.ai)
        .bind(i.sampled)
        .bind(&i.skip_by)
        .bind(&i.skip_reason)
        .bind(&i.skip_ok_by)
        .bind(&i.id)
        .execute(&mut *c)
        .await?;
    touch(c, &i.round_id).await
}

pub(crate) async fn touch(c: &mut SqliteConnection, round: &str) -> Result<()> {
    sqlx::query("UPDATE test_rounds SET rev = rev + 1 WHERE id = ?").bind(round).execute(c).await?;
    Ok(())
}

fn need(round: &Round, status: &str) -> Result<()> {
    if round.status == status {
        return Ok(());
    }
    conflict(match round.status.as_str() {
        "preparing" => "測試還沒開始",
        "testing" => "測試已經開始了",
        "cancelled" => "這一輪已經取消，不用再測",
        _ => "這一輪已經送出，不能再修改",
    })
}

// ---- 建立 ----

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NewRound {
    pub version: String,
    pub url: String,
    pub summary: String,
    pub days: Option<i64>,
    pub case_ids: Vec<String>,
    pub items: Vec<Content>,
}

/// 上一個沒取消的輪次。
async fn latest(c: &mut SqliteConnection, pid: &str) -> Result<Option<Round>> {
    Ok(sqlx::query_as(&format!("SELECT {COLUMNS} FROM test_rounds WHERE project_id = ? AND status <> 'cancelled' ORDER BY no DESC LIMIT 1")).bind(pid).fetch_optional(c).await?)
}

/// 外部流程送來的 AI 測試結果。
pub(crate) struct Source<'a> {
    pub system: &'a Actor,
    pub external_ref: String,
    pub key: String,
    pub body_hash: String,
    pub subject_hash: String,
    pub ai: ai::AiReport,
}

/// 建立手動輪次（準備中）。`parent`＝重測：帶入上一輪的清單，通過的沿用。
pub async fn create(pool: &SqlitePool, pid: &str, new: &NewRound, parent: Option<&str>, by: &Actor) -> Result<String> {
    create_from(pool, pid, new, parent, None, by).await
}

pub(crate) async fn create_from(pool: &SqlitePool, pid: &str, new: &NewRound, parent: Option<&str>, source: Option<&Source<'_>>, by: &Actor) -> Result<String> {
    let set = super::settings(pool, pid).await;
    let days = super::check_days(new.days.unwrap_or(set.days))?;
    let mut version = text("版本", &new.version, 100)?;
    let mut subject = source.map(|s| s.subject_hash.clone()).unwrap_or_default();
    // 沒有新的 AI 結果、又接在匯入的輪次後面：同一版重測，沿用同一份 AI 結果。
    let mut same_ai = false;
    let mut explore = true;
    let summary = text("異動摘要", &new.summary, 4000)?;
    let url = super::check_url(if new.url.trim().is_empty() { &set.url } else { &new.url })?;
    let mut tx = begin(pool).await?;
    if let Some(no) = sqlx::query_scalar::<_, i64>("SELECT no FROM test_rounds WHERE project_id = ? AND status IN ('preparing','testing')").bind(pid).fetch_optional(&mut *tx).await? {
        return conflict(format!("第 {no} 輪還沒結束；同一個專案一次只能測一版"));
    }
    let id = new_id();
    let active: Vec<cases::Case> = sqlx::query_as("SELECT * FROM test_cases WHERE project_id = ? AND status = 'active' ORDER BY no").bind(pid).fetch_all(&mut *tx).await?;
    let mut list: Vec<Item> = Vec::new();
    if let Some(parent) = parent {
        let p = get(&mut tx, parent).await?;
        if p.project_id != pid {
            return Err(Error::NotFound);
        }
        if latest(&mut tx, pid).await?.is_none_or(|l| l.id != p.id) {
            return conflict("只能從最近一輪建立重測");
        }
        let had_ai = external::saved(&mut tx, parent).await?.is_some();
        if source.is_none() && had_ai {
            (same_ai, version, subject) = (true, p.version.clone(), p.subject_sha.clone());
        }
        let before = items(&mut tx, parent).await?;
        explore = !had_ai || before.iter().any(|i| i.code == "explore" && i.result != "pass");
        for old in before {
            // AI 帶入的，以及因為 AI 沒有對應才要測的：依這次的結果重新決定。
            if source.is_some() && (old.by_ai || old.code == UNCOVERED) {
                continue;
            }
            let mut i = Item { id: new_id(), round_id: id.clone(), added_late: false, rev: 1, assignee_id: None, assignee: None, ..old };
            if source.is_some() {
                // 上一版的 AI 結果不沿用。
                i.ai = None;
                i.code.clear();
                i.why.clear();
            }
            if let Some(cid) = &i.case_id {
                // 停用的案例不再測；它還沒解決的問題由 `bind_defects` 帶進來。
                let Some(case) = active.iter().find(|a| a.id == *cid) else { continue };
                if i.case_version != Some(case.version) {
                    // 上一輪通過的是舊的內容，不能沿用。
                    i = Item { id: i.id, defect_id: i.defect_id, ..Item::of_case(&id, case, by) };
                }
                i.every_round = case.every_round;
            }
            if same_ai && i.result == "ai_accepted" {
                // 同一版：AI 的結果仍然有效。
            } else if i.result == "pass" && !i.every_round && i.code != "main_flow" {
                i.carried = true;
                i.defect_id = None;
            } else {
                i.reset();
            }
            list.push(i);
        }
    }
    if new.case_ids.iter().any(|c| !active.iter().any(|a| a.id == *c)) {
        return invalid("選到的案例不存在或已停用，請重新整理");
    }
    for case in active.iter().filter(|a| a.every_round || new.case_ids.contains(&a.id)) {
        if !list.iter().any(|i| i.case_id.as_ref() == Some(&case.id)) {
            list.push(Item::of_case(&id, case, by));
        }
    }
    for c in &new.items {
        list.push(Item::blank(&id, c.clean()?, by));
    }
    if let Some(s) = source {
        let mut pick = |n: usize| (uuid::Uuid::new_v4().as_u128() % n.max(1) as u128) as usize;
        for p in ai::plan(&s.ai, usize::try_from(set.samples).unwrap_or(0), explore, &mut pick) {
            match list.iter_mut().find(|i| i.same(&p.content)) {
                Some(i) => i.merge(p),
                None => list.push(Item::planned(&id, p, by)),
            }
        }
    }
    bind_defects(&mut tx, pid, &id, &mut list, by).await?;
    if let Some(s) = source {
        coverage::check_refs(&mut tx, pid, &s.ai).await?;
        for e in coverage::unclaimed(&mut tx, pid, &s.ai).await?.into_iter().filter(|e| e.case.is_some() || e.defects.iter().any(|d| !d.auto_check)) {
            require(&mut list, e, &id, by);
        }
    }
    let mut seen = std::collections::HashSet::new();
    list.retain(|i| i.defect_id.is_some() || seen.insert((i.precondition.clone(), i.steps.clone(), i.expected.clone())));
    if list.len() > MAX_ITEMS {
        return invalid(format!("一輪最多 {MAX_ITEMS} 項"));
    }
    sqlx::query(
        "INSERT INTO test_rounds(id, project_id, no, version, url, summary, status, parent_id, days, deadline, created_by, created_at, source, subject_sha)
         VALUES (?1,?2,(SELECT COALESCE(MAX(no),0)+1 FROM test_rounds WHERE project_id = ?2),?3,?4,?5,'preparing',?6,?7,?8,?9,?10,?11,?12)",
    )
    .bind(&id)
    .bind(pid)
    .bind(version)
    .bind(url)
    .bind(summary)
    .bind(parent)
    .bind(days)
    .bind(now() + days * DAY)
    .bind(&by.name)
    .bind(now())
    .bind(if source.is_some() || same_ai { "external" } else { "manual" })
    .bind(subject)
    .execute(&mut *tx)
    .await?;
    if let Some(s) = source {
        sqlx::query("INSERT INTO test_ai_reports(round_id, system_id, system, external_ref, idempotency_key, body_hash, shots_round, content, at) VALUES (?1,?2,?3,?4,?5,?6,?1,?7,?8)")
            .bind(&id)
            .bind(&s.system.id)
            .bind(&s.system.name)
            .bind(&s.external_ref)
            .bind(&s.key)
            .bind(&s.body_hash)
            .bind(serde_json::to_string(&s.ai).unwrap_or_default())
            .bind(now())
            .execute(&mut *tx)
            .await?;
    } else if same_ai {
        sqlx::query("INSERT INTO test_ai_reports(round_id, system_id, system, external_ref, shots_round, content, at) SELECT ?1, system_id, system, external_ref, shots_round, content, ?2 FROM test_ai_reports WHERE round_id = ?3")
            .bind(&id)
            .bind(now())
            .bind(parent)
            .execute(&mut *tx)
            .await?;
    }
    for i in &list {
        insert_item(&mut tx, i).await?;
    }
    log(&mut tx, "round", &id, by, "create", "").await?;
    tx.commit().await?;
    Ok(id)
}

/// 修好的問題，AI 沒有對應的自動測試：這一版由人測。
fn require(list: &mut Vec<Item>, e: coverage::Entry, round: &str, by: &Actor) {
    let refs = e.refs.join(REFS);
    let at = list.iter().position(|i| i.defect_id.as_ref().is_some_and(|d| e.defects.iter().any(|x| x.id == *d)) || e.case.as_ref().is_some_and(|k| i.case_id.as_ref() == Some(&k.id)) || i.same(&e.content));
    let Some(n) = at else {
        let item = match &e.case {
            Some(k) => Item::of_case(round, k, by),
            None => Item::blank(round, e.content, by),
        };
        // 算 AI 帶入的：下一版依新的結果重新決定。
        return list.push(Item { code: UNCOVERED.into(), why: refs, by_ai: true, ..item });
    };
    let i = &mut list[n];
    if i.result == "known" {
        return;
    }
    if i.carried || i.level != "must" {
        i.raise(UNCOVERED);
    }
    if i.code == UNCOVERED && !i.why.is_empty() {
        i.why = format!("{}{REFS}{refs}", i.why);
    } else if i.code.is_empty() || i.code == UNCOVERED {
        (i.code, i.why) = (UNCOVERED.into(), refs);
    }
}

/// 專案裡還沒解決的缺陷都要出現在清單上：已回報修正的要重測，其他的標成已知，這一版就不會被當成通過。
async fn bind_defects(c: &mut SqliteConnection, pid: &str, round: &str, list: &mut Vec<Item>, by: &Actor) -> Result<()> {
    let open = defects::unresolved(c, pid).await?;
    for i in list.iter_mut() {
        if i.defect_id.as_ref().is_some_and(|d| !open.iter().any(|o| o.id == *d)) {
            i.defect_id = None;
        }
    }
    for d in open.iter().filter(|d| !d.auto_check) {
        let result = if d.status == "retest" { "pending" } else { "known" };
        // 在清單上發現的問題記得原本的前置條件；清單外回報的沒有。
        let pre: Option<String> = sqlx::query_scalar("SELECT precondition FROM test_items WHERE id = ?").bind(&d.item_id).fetch_optional(&mut *c).await?;
        let at = list.iter().position(|i| i.defect_id.as_ref() == Some(&d.id)).or_else(|| list.iter().position(|i| i.defect_id.is_none() && (i.case_id.is_some() && i.case_id == d.case_id || i.steps == d.steps && i.expected == d.expected && pre.as_ref().is_none_or(|p| *p == i.precondition))));
        match at {
            Some(n) => {
                list[n].reset();
                list[n].level = "must".into();
                list[n].result = result.into();
                list[n].defect_id = Some(d.id.clone());
            }
            None => {
                let content = Content { title: d.title.clone(), precondition: pre.unwrap_or_default(), steps: d.steps.clone(), expected: d.expected.clone() };
                list.push(Item { result: result.into(), defect_id: Some(d.id.clone()), ..Item::blank(round, content, by) });
            }
        }
    }
    Ok(())
}

/// 開始測試前清單還缺什麼：`fill`＝還沒有項目；`fill_main`＝AI 送來的輪次還沒有人要走的主要流程。
pub(crate) async fn lacking(c: &mut SqliteConnection, id: &str) -> Result<Option<&'static str>> {
    let list = items(c, id).await?;
    if list.is_empty() {
        return Ok(Some("fill"));
    }
    // 每一版都要有人走過主要流程。
    let main = |i: &Item| i.result != "known" && !i.carried && (i.every_round || i.code == "main_flow" || (!i.by_ai && i.defect_id.is_none()));
    Ok((external::saved(c, id).await?.is_some() && !list.iter().any(main)).then_some("fill_main"))
}

/// 測試網站已更新：通知測試組、開始計算期限。
pub async fn open(pool: &SqlitePool, id: &str, version: &str, url: &str, summary: &str, by: &Actor) -> Result<()> {
    let version = required("版本", version, 100)?;
    let url = super::check_url(&required("測試網址", url, 1000)?)?;
    let summary = text("異動摘要", summary, 4000)?;
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    need(&r, "preparing")?;
    let lacks = lacking(&mut tx, id).await?;
    if lacks == Some("fill") {
        return invalid("清單是空的，請先加入要測的項目");
    }
    if let Some(s) = external::saved(&mut tx, id).await? {
        if version != r.version {
            return invalid(format!("這一輪的 AI 測試結果是 {} 的，版本不能改。要測別的版本，請由 {} 送新的結果", r.version, s.system));
        }
        if lacks.is_some() {
            return invalid("還沒有主要流程。請用「加一項來測」加入，或在案例庫勾選「每次都測」");
        }
        let have = external::pictures(&mut tx, &s).await?;
        for mut i in items(&mut tx, id).await?.into_iter().filter(|i| i.level != "must") {
            if i.ai_value()["shots"].as_array().into_iter().flatten().any(|n| !have.contains_key(n.as_str().unwrap_or(""))) {
                i.raise("ai_missing_shots");
                save_item(&mut tx, &i).await?;
            }
        }
    }
    sqlx::query("UPDATE test_rounds SET status = 'testing', version = ?, url = ?, summary = ?, opened_by = ?, opened_at = ?, deadline = ?, rev = rev + 1 WHERE id = ?")
        .bind(&version)
        .bind(url)
        .bind(summary)
        .bind(&by.name)
        .bind(now())
        .bind(now() + r.days * DAY)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    log(&mut tx, "round", id, by, "open", &version).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn extend(pool: &SqlitePool, id: &str, days: i64, reason: &str, by: &Actor) -> Result<()> {
    let days = super::check_days(days)?;
    let reason = required("延長的原因", reason, 1000)?;
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    if !r.active() {
        return conflict("這一輪已經結束");
    }
    // 已經逾期的從現在算起，不然延長一天可能還是逾期。
    sqlx::query("UPDATE test_rounds SET deadline = ?, rev = rev + 1 WHERE id = ?").bind(r.deadline.max(now()) + days * DAY).bind(id).execute(&mut *tx).await?;
    log(&mut tx, "round", id, by, "extend", &format!("{days}｜{reason}")).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn cancel(pool: &SqlitePool, id: &str, reason: &str, by: &Actor) -> Result<()> {
    cancel_if(pool, id, reason, None, by).await
}

/// `only`＝只有在這個狀態才取消。
pub(crate) async fn cancel_if(pool: &SqlitePool, id: &str, reason: &str, only: Option<&str>, by: &Actor) -> Result<()> {
    let reason = required("取消的原因", reason, 1000)?;
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    if !r.active() || only.is_some_and(|o| o != r.status) {
        return conflict(if r.active() { "測試已經開始" } else { "這一輪已經結束" });
    }
    // 已經測出來的問題不能跟著這一輪消失。
    for i in items(&mut tx, id).await?.iter().filter(|i| i.result == "fail") {
        defects::settle(&mut tx, &r, i, by).await?;
    }
    sqlx::query("UPDATE test_rounds SET status = 'cancelled', reason = ?, ended_by = ?, ended_at = ?, rev = rev + 1 WHERE id = ?").bind(&reason).bind(&by.name).bind(now()).bind(id).execute(&mut *tx).await?;
    log(&mut tx, "round", id, by, "cancel", &reason).await?;
    tx.commit().await?;
    Ok(())
}

// ---- 清單 ----

/// 準備中只有負責人能加；測試開始後誰都能加，會標示「測試中新增」。
pub async fn add_items(pool: &SqlitePool, id: &str, case_ids: &[String], contents: &[Content], lead: bool, by: &Actor) -> Result<()> {
    if case_ids.is_empty() && contents.is_empty() {
        return invalid("沒有要加入的項目");
    }
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    let late = match r.status.as_str() {
        "preparing" if lead => false,
        "preparing" => return Err(Error::Forbidden),
        _ => {
            need(&r, "testing")?;
            true
        }
    };
    let have = items(&mut tx, id).await?;
    let mut new = Vec::new();
    for cid in case_ids {
        let case = cases::get(&mut tx, cid).await?;
        if case.project_id != r.project_id || case.status != "active" {
            return invalid("選到的案例不存在或已停用，請重新整理");
        }
        if !have.iter().any(|i| i.case_id.as_ref() == Some(cid)) {
            new.push(Item::of_case(id, &case, by));
        }
    }
    for c in contents {
        new.push(Item::blank(id, c.clean()?, by));
    }
    if have.len() + new.len() > MAX_ITEMS {
        return invalid(format!("一輪最多 {MAX_ITEMS} 項"));
    }
    for mut i in new {
        i.added_late = late;
        if late && !lead {
            (i.assignee_id, i.assignee) = (Some(by.id.clone()), Some(by.name.clone()));
        }
        insert_item(&mut tx, &i).await?;
        log(&mut tx, "item", &i.id, by, "add", "").await?;
    }
    touch(&mut tx, id).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn remove_item(pool: &SqlitePool, item: &str) -> Result<()> {
    let mut tx = begin(pool).await?;
    let i = get_item(&mut tx, item).await?;
    need(&get(&mut tx, &i.round_id).await?, "preparing")?;
    if i.defect_id.is_some() {
        return invalid("這是還沒解決的問題，不能從清單移除");
    }
    if i.by_ai || !i.code.is_empty() {
        return invalid(if i.level == "must" { "這一項必須由人測，不能移除" } else { "AI 帶入的項目不能移除；請用「不用測」並寫原因" });
    }
    sqlx::query("DELETE FROM test_items WHERE id = ?").bind(item).execute(&mut *tx).await?;
    touch(&mut tx, &i.round_id).await?;
    tx.commit().await?;
    Ok(())
}

/// 修正寫錯的操作或預期；改完要重新判定。
pub async fn edit_item(pool: &SqlitePool, item: &str, rev: i64, content: &Content, reason: &str, by: &Actor) -> Result<()> {
    let content = content.clean()?;
    let mut tx = begin(pool).await?;
    let (mut i, r) = fresh(&mut tx, item, rev).await?;
    let reason = if r.status == "testing" { required("修改的原因", reason, 1000)? } else { text("修改的原因", reason, 1000)? };
    if i.result != "known" {
        i.reset();
    }
    if (i.by_ai || i.ai.is_some()) && !i.same(&content) {
        // 內容不同了，AI 測的不是這個。
        i.ai = None;
        let code = if i.code.is_empty() || i.sampled { "edited".to_string() } else { i.code.clone() };
        (i.level, i.code, i.sampled) = ("must".into(), code, false);
    }
    (i.title, i.precondition, i.steps, i.expected) = (content.title, content.precondition, content.steps, content.expected);
    save_item(&mut tx, &i).await?;
    log(&mut tx, "item", item, by, "edit", &reason).await?;
    tx.commit().await?;
    Ok(())
}

/// 還沒結束的輪次裡、畫面上看到的那一版。
async fn fresh(c: &mut SqliteConnection, item: &str, rev: i64) -> Result<(Item, Round)> {
    let i = get_item(c, item).await?;
    let r = get(c, &i.round_id).await?;
    if !r.active() {
        need(&r, "testing")?;
    }
    if i.rev != rev {
        return conflict(match (&i.judged_by, &i.assignee) {
            (Some(n), _) => format!("這一項剛由 {n} 判定，請重新看過再決定"),
            (_, Some(n)) => format!("這一項剛由 {n} 負責，請重新看過再決定"),
            _ => "這一項剛被改過，請重新看過再決定".into(),
        });
    }
    Ok((i, r))
}

/// 認領，或把「採用 AI 結果」的項目加回來自己測。
pub async fn claim(pool: &SqlitePool, item: &str, rev: i64, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let (mut i, r) = fresh(&mut tx, item, rev).await?;
    need(&r, "testing")?;
    if i.result == "ai_accepted" {
        i.reset();
    } else if i.result != "pending" || i.assignee_id.is_some() {
        return conflict("這一項已經有人負責或判定了");
    }
    (i.assignee_id, i.assignee) = (Some(by.id.clone()), Some(by.name.clone()));
    save_item(&mut tx, &i).await?;
    log(&mut tx, "item", item, by, "claim", "").await?;
    tx.commit().await?;
    Ok(())
}

/// 分派（`to` 空白＝取消分派）。已判定的改派給別人要寫理由，並重新判定；原本的判定留在歷程。
pub async fn assign(pool: &SqlitePool, round: &str, ids: &[String], to: Option<&str>, reason: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, round).await?;
    if !r.active() {
        need(&r, "testing")?;
    }
    let who: Option<(String, String)> = match to {
        None => None,
        Some(t) => Some(
            sqlx::query_as("SELECT t.id, t.name FROM test_team_projects p JOIN test_team_members m ON m.team_id = p.team_id JOIN testers t ON t.id = m.tester_id WHERE p.project_id = ? AND t.id = ? AND t.disabled_at IS NULL")
                .bind(&r.project_id)
                .bind(t)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::Invalid("這個人不在負責的測試組裡".into()))?,
        ),
    };
    for id in ids {
        let mut i = get_item(&mut tx, id).await?;
        if i.round_id != round {
            return Err(Error::NotFound);
        }
        if i.result == "known" {
            return invalid("已知問題這一輪不用測，不能分派");
        }
        let mut note = reason.trim().to_string();
        if i.result != "pending" && !(who.is_some() && i.judged_by_id == who.as_ref().map(|w| w.0.clone()) && !i.carried) {
            if !i.carried && i.result != "ai_accepted" {
                note = format!("{}｜原判定：{} {} {}", required("重新判定的原因", reason, 1000)?, i.judged_by.as_deref().unwrap_or(""), i.result, i.actual);
            }
            i.reset();
        }
        (i.assignee_id, i.assignee) = who.clone().unzip();
        save_item(&mut tx, &i).await?;
        log(&mut tx, "item", id, by, "assign", &format!("{}{}{note}", i.assignee.as_deref().unwrap_or("—"), if note.is_empty() { "" } else { "｜" })).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 請對方重測（或把上一輪通過的改成要測）。負責人不能直接改結果。
pub async fn retest(pool: &SqlitePool, item: &str, rev: i64, reason: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let (mut i, _) = fresh(&mut tx, item, rev).await?;
    if matches!(i.result.as_str(), "pending" | "known") {
        return conflict("這一項還沒有判定");
    }
    let note = if i.carried || i.result == "ai_accepted" { String::new() } else { format!("{}｜原判定：{} {} {}", required("重測的原因", reason, 1000)?, i.judged_by.as_deref().unwrap_or(""), i.result, i.actual) };
    i.reset();
    save_item(&mut tx, &i).await?;
    // 原本的人已經停用或離開測試組時，放回沒人負責。
    people::free_items(&mut tx).await?;
    log(&mut tx, "item", item, by, "retest", &note).await?;
    tx.commit().await?;
    Ok(())
}

/// 這一項不用人測，採用 AI 的結果。負責人直接生效，其他人要等負責人同意。
pub async fn skip(pool: &SqlitePool, item: &str, rev: i64, reason: &str, lead: bool, by: &Actor) -> Result<()> {
    let reason = required("不用測的原因", reason, 1000)?;
    let mut tx = begin(pool).await?;
    let (mut i, r) = fresh(&mut tx, item, rev).await?;
    if !lead {
        need(&r, "testing")?;
    }
    if i.level == "must" {
        return invalid("這一項必須由人測，不能略過");
    }
    if i.result != "pending" {
        return conflict("這一項已經判定了");
    }
    if !lead && i.assignee_id.as_ref().is_some_and(|a| *a != by.id) {
        return conflict(format!("這一項由 {} 負責", i.assignee.as_deref().unwrap_or("別人")));
    }
    (i.skip_by, i.skip_reason) = (Some(by.name.clone()), reason.clone());
    if lead {
        adopt(&mut i, by);
    }
    save_item(&mut tx, &i).await?;
    log(&mut tx, "item", item, by, if lead { "skip_ok" } else { "skip" }, &reason).await?;
    tx.commit().await?;
    Ok(())
}

fn adopt(i: &mut Item, by: &Actor) {
    i.result = "ai_accepted".into();
    i.skip_ok_by = Some(by.name.clone());
    (i.assignee_id, i.assignee) = (None, None);
}

/// 負責人同意或退回「不用測」的提議。
pub async fn decide_skip(pool: &SqlitePool, item: &str, rev: i64, accept: bool, note: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let (mut i, _) = fresh(&mut tx, item, rev).await?;
    if i.skip_by.is_none() || i.result != "pending" {
        return conflict("沒有等你決定的提議");
    }
    let note = if accept { text("說明", note, 1000)? } else { required("要測的原因", note, 1000)? };
    if accept {
        adopt(&mut i, by);
    } else {
        i.reset();
    }
    save_item(&mut tx, &i).await?;
    log(&mut tx, "item", item, by, if accept { "skip_ok" } else { "skip_refuse" }, &note).await?;
    tx.commit().await?;
    Ok(())
}

/// 判定一項。只有負責這一項的人（或還沒有人負責時）可以；自己判定過的可以改。
pub async fn judge(pool: &SqlitePool, item: &str, rev: i64, result: &str, actual: &str, by: &Actor) -> Result<()> {
    let actual = match result {
        "fail" => required("實際看到什麼", actual, 4000)?,
        "blocked" => required("無法測試的原因", actual, 4000)?,
        "pass" => text("備註", actual, 4000)?,
        "pending" => String::new(),
        _ => return invalid("結果不正確"),
    };
    let mut tx = begin(pool).await?;
    let (mut i, r) = fresh(&mut tx, item, rev).await?;
    need(&r, "testing")?;
    if i.result == "known" {
        return conflict("這是還沒處理完的已知問題，這一輪不用測");
    }
    if i.assignee_id.as_ref().is_some_and(|a| *a != by.id) {
        return conflict(format!("這一項由 {} 負責", i.assignee.as_deref().unwrap_or("別人")));
    }
    if !i.carried && i.judged_by_id.as_ref().is_some_and(|j| *j != by.id) {
        return conflict(format!("這一項已由 {} 判定", i.judged_by.as_deref().unwrap_or("別人")));
    }
    // 重按同一個結果：已經記錄了，不重複寫進歷程。
    if !i.carried && i.judged_by_id.as_deref() == Some(by.id.as_str()) && i.result == result && i.actual == actual {
        return Ok(());
    }
    i.reset();
    if result != "pending" {
        i.result = result.into();
        i.actual = actual.clone();
        (i.judged_by, i.judged_by_id, i.judged_at) = (Some(by.name.clone()), Some(by.id.clone()), Some(now()));
    }
    (i.assignee_id, i.assignee) = (Some(by.id.clone()), Some(by.name.clone()));
    save_item(&mut tx, &i).await?;
    log(&mut tx, "item", item, by, result, &actual).await?;
    tx.commit().await?;
    Ok(())
}

/// 「我測完了」。
pub async fn done(pool: &SqlitePool, round: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    need(&get(&mut tx, round).await?, "testing")?;
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM test_items WHERE round_id = ? AND assignee_id = ? AND result = 'pending' AND skip_by IS NULL").bind(round).bind(&by.id).fetch_one(&mut *tx).await?;
    if left > 0 {
        return invalid(format!("你還有 {left} 項沒測"));
    }
    let again: Option<i64> = sqlx::query_scalar("SELECT 1 FROM test_round_done WHERE round_id = ? AND tester_id = ?").bind(round).bind(&by.id).fetch_optional(&mut *tx).await?;
    if again.is_none() {
        log(&mut tx, "round", round, by, "done", "").await?;
    }
    sqlx::query("INSERT OR REPLACE INTO test_round_done(round_id, tester_id, at) VALUES (?,?,?)").bind(round).bind(&by.id).bind(now()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

// ---- 結果 ----

impl Counts {
    fn add(&mut self, result: &str, n: i64) {
        self.total += n;
        match result {
            "pass" => self.pass = n,
            "fail" => self.fail = n,
            "blocked" => self.blocked = n,
            "known" => self.known = n,
            "ai_accepted" => self.ai = n,
            _ => self.pending = n,
        }
    }
}

pub(crate) fn count(items: &[Item]) -> Counts {
    let n = |r: &str| items.iter().filter(|i| i.result == r).count() as i64;
    Counts { total: items.len() as i64, pass: n("pass"), fail: n("fail"), blocked: n("blocked"), pending: n("pending"), known: n("known"), ai: n("ai_accepted") }
}

/// 負責人送出整輪結果。`rev` 是摘要畫面上的版本；之後又有變動就拒絕，請他重新看一次。
/// `project`＝專案名稱，寫進報告。回傳結論。
pub async fn submit(pool: &SqlitePool, id: &str, rev: i64, project: &str, by: &Actor) -> Result<&'static str> {
    let team = people::team_name(pool, &find(pool, id).await?.project_id).await?;
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    need(&r, "testing")?;
    if r.rev != rev {
        return conflict("清單剛有變動，請重新看過摘要再送出");
    }
    let list = items(&mut tx, id).await?;
    let extra: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM test_defects WHERE round_id = ? AND item_id IS NULL AND status = 'open'").bind(id).fetch_one(&mut *tx).await?;
    let settled = |d: &Defect| list.iter().any(|i| i.result == "pass" && i.defect_id.as_ref() == Some(&d.id));
    let left = defects::unresolved(&mut tx, &r.project_id).await?.iter().filter(|d| !settled(d)).count() as i64;
    let verdict = rules::conclude(&count(&list), extra, left)?;
    for i in &list {
        defects::settle(&mut tx, &r, i, by).await?;
    }
    sqlx::query("UPDATE test_rounds SET status = ?, ended_by = ?, ended_at = ?, rev = rev + 1 WHERE id = ?").bind(verdict).bind(&by.name).bind(now()).bind(id).execute(&mut *tx).await?;
    log(&mut tx, "round", id, by, verdict, "").await?;
    // 送出當下的內容就是報告；之後改名、改案例都不影響。
    let snapshot = report::collect(&mut tx, id, project, &team).await?;
    sqlx::query("UPDATE test_rounds SET report = ? WHERE id = ?").bind(snapshot.to_string()).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(verdict)
}

/// 帶著問題放行：只限最近一輪，必填理由與已知影響。同意「不修」的缺陷就此結案。
pub async fn release(pool: &SqlitePool, id: &str, reason: &str, impact: &str, by: &Actor) -> Result<()> {
    let (reason, impact) = (required("放行的理由", reason, 2000)?, required("已知影響", impact, 2000)?);
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    if !matches!(r.status.as_str(), "failed" | "known_issues") {
        return conflict("只有「不通過」或「只剩已知問題」的輪次需要放行");
    }
    if latest(&mut tx, &r.project_id).await?.is_none_or(|l| l.id != r.id) {
        return conflict("已經有新的一輪，不能再放行這一輪");
    }
    defects::close_wont_fix(&mut tx, &r.project_id, by).await?;
    let saved: Option<String> = sqlx::query_scalar("SELECT report FROM test_rounds WHERE id = ?").bind(id).fetch_one(&mut *tx).await?;
    let snapshot = saved.and_then(|s| serde_json::from_str(&s).ok()).map(|v| report::with_release(v, &reason, &impact, &by.name, now()).to_string());
    sqlx::query("UPDATE test_rounds SET status = 'released', reason = ?, report = ?, rev = rev + 1 WHERE id = ?").bind(&reason).bind(snapshot).bind(id).execute(&mut *tx).await?;
    log(&mut tx, "round", id, by, "release", &format!("{reason}｜{impact}")).await?;
    tx.commit().await?;
    Ok(())
}

// ---- 給畫面看 ----

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    #[serde(flatten)]
    pub round: Round,
    pub counts: Counts,
}

/// 待重測的問題現在等誰：進行中的那一輪與它包含的問題；沒有進行中的就看最近一輪從哪裡來。
#[derive(Debug, Clone, Serialize)]
pub struct Retest {
    pub round: Option<RetestRound>,
    pub defects: Vec<String>,
    /// 最近一輪（不算取消的），負責人從這裡建立重測。
    pub latest: Option<String>,
    /// 最近一輪是外部流程送來的：新的一版也會由流程送來，不用人建立。
    pub auto: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct RetestRound {
    pub id: String,
    pub no: i64,
    pub status: String,
}

pub async fn retest_state(pool: &SqlitePool, pid: &str) -> Result<Retest> {
    let round: Option<RetestRound> = sqlx::query_as("SELECT id, no, status FROM test_rounds WHERE project_id = ? AND status IN ('preparing','testing')").bind(pid).fetch_optional(pool).await?;
    let defects = match &round {
        Some(r) => sqlx::query_scalar("SELECT defect_id FROM test_items WHERE round_id = ? AND defect_id IS NOT NULL AND result <> 'known'").bind(&r.id).fetch_all(pool).await?,
        None => Vec::new(),
    };
    let latest: Option<(String, String)> = sqlx::query_as("SELECT id, source FROM test_rounds WHERE project_id = ? AND status <> 'cancelled' ORDER BY no DESC LIMIT 1").bind(pid).fetch_optional(pool).await?;
    let auto = latest.as_ref().is_some_and(|(_, s)| s == "external");
    Ok(Retest { round, defects, latest: latest.map(|(id, _)| id), auto })
}

/// 最近一輪（不算取消的）；有進行中的就是它。首頁與專案清單只要這一輪，不用數完所有輪次。
pub async fn latest_one(pool: &SqlitePool, pid: &str) -> Result<Option<Summary>> {
    let Some(round) = latest(&mut *pool.acquire().await?, pid).await? else { return Ok(None) };
    let mut counts = Counts::default();
    for (result, n) in sqlx::query_as::<_, (String, i64)>("SELECT result, COUNT(*) FROM test_items WHERE round_id = ? GROUP BY result").bind(&round.id).fetch_all(pool).await? {
        counts.add(&result, n);
    }
    Ok(Some(Summary { round, counts }))
}

pub async fn list(pool: &SqlitePool, pid: &str) -> Result<Vec<Summary>> {
    let rounds: Vec<Round> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM test_rounds WHERE project_id = ? ORDER BY no DESC LIMIT 200")).bind(pid).fetch_all(pool).await?;
    let mut counts: HashMap<String, Counts> = HashMap::new();
    for (round, result, n) in sqlx::query_as::<_, (String, String, i64)>("SELECT i.round_id, i.result, COUNT(*) FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE r.project_id = ? GROUP BY i.round_id, i.result").bind(pid).fetch_all(pool).await? {
        counts.entry(round).or_default().add(&result, n);
    }
    Ok(rounds.into_iter().map(|round| Summary { counts: counts.remove(&round.id).unwrap_or_default(), round }).collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemView {
    #[serde(flatten)]
    pub item: Item,
    pub files: Vec<shots::Shot>,
    /// AI 測這一項時的截圖。
    pub ai_files: Vec<shots::Shot>,
    /// 這一項在重測的問題，或還沒處理完的已知問題。
    pub defect: Option<Defect>,
    pub history: Vec<super::LogEntry>,
    /// 上一次判定是「無法測試」：改判通過前要先確認原因排除了。
    pub stuck: Option<Stuck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stuck {
    /// 在第幾輪判定的。
    pub no: i64,
    pub by: String,
    pub reason: String,
}

/// 這個專案先前輪次的判定，新的在前；沿用的不算。
#[derive(sqlx::FromRow)]
struct Past {
    no: i64,
    case_id: Option<String>,
    precondition: String,
    steps: String,
    expected: String,
    result: String,
    judged_by: Option<String>,
    actual: String,
}

/// 先看這一輪的歷程（清除判定後也算），這一輪還沒判定過才看先前的輪次。
fn stuck(i: &Item, no: i64, history: &[super::LogEntry], past: &[Past]) -> Option<Stuck> {
    if let Some(l) = history.iter().rev().find(|l| matches!(l.action.as_str(), "pass" | "fail" | "blocked")) {
        return (l.action == "blocked").then(|| Stuck { no, by: l.by_name.clone(), reason: l.note.clone() });
    }
    let same = |p: &&Past| if i.case_id.is_some() && p.case_id.is_some() { i.case_id == p.case_id } else { (&i.precondition, &i.steps, &i.expected) == (&p.precondition, &p.steps, &p.expected) };
    past.iter().find(same).filter(|p| p.result == "blocked").map(|p| Stuck { no: p.no, by: p.judged_by.clone().unwrap_or_default(), reason: p.actual.clone() })
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    #[serde(flatten)]
    pub round: Round,
    pub counts: Counts,
    pub items: Vec<ItemView>,
    /// 這一輪回報的清單外問題，以及送出後建立的缺陷。
    pub defects: Vec<defects::DefectView>,
    /// 還沒解決的缺陷數：不是 0 就不會是「通過」。
    pub unresolved: i64,
    pub crew: Vec<people::Colleague>,
    /// 按過「我測完了」的人。
    pub done: Vec<String>,
    /// AI 測試報告給測試人員看的部分；不是匯入的輪次就沒有。
    pub ai: Option<serde_json::Value>,
    /// 準備中才有：開始測試時版本可以參考哪一輪。
    pub base: Option<Base>,
}

/// 上一次測的版本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Base {
    pub no: i64,
    pub version: String,
    /// 這一輪要重測的問題都沒有改程式（不是缺陷、無法重現），所以還是同一版。
    pub same: bool,
}

/// 外部流程送來的版本是固定的，不用參考。
pub(crate) async fn base(pool: &SqlitePool, round: &str) -> Result<Option<Base>> {
    let r = find(pool, round).await?;
    if r.status != "preparing" || r.source == "external" {
        return Ok(None);
    }
    let last: Option<(String, i64, String)> = sqlx::query_as("SELECT id, no, version FROM test_rounds WHERE project_id = ? AND no < ? AND version <> '' AND status NOT IN ('preparing','cancelled') ORDER BY id = ? DESC, no DESC LIMIT 1")
        .bind(&r.project_id).bind(r.no).bind(&r.parent_id).fetch_optional(pool).await?;
    let Some((id, no, version)) = last else { return Ok(None) };
    let fixes: Vec<Option<String>> = sqlx::query_scalar("SELECT json_extract(d.fix, '$.result') FROM test_items i JOIN test_defects d ON d.id = i.defect_id WHERE i.round_id = ? AND i.result = 'pending'").bind(round).fetch_all(pool).await?;
    let same = r.parent_id.as_deref() == Some(&id) && !fixes.is_empty() && fixes.iter().all(|f| matches!(f.as_deref(), Some("not_a_bug" | "cannot_reproduce")));
    Ok(Some(Base { no, version, same }))
}

pub async fn view(pool: &SqlitePool, id: &str) -> Result<View> {
    let mut c = pool.acquire().await?;
    let round = get(&mut c, id).await?;
    let list = items(&mut c, id).await?;
    let counts = count(&list);
    let open = defects::unresolved(&mut c, &round.project_id).await?;
    let saved = external::saved(&mut c, id).await?;
    let shots_by_name = match &saved {
        Some(s) => external::pictures(&mut c, s).await?,
        None => HashMap::new(),
    };
    drop(c);
    let ai = match saved {
        Some(s) => {
            let mut v = s.report().for_testers();
            v["system"] = s.system.into();
            let intro = super::settings(pool, &round.project_id).await.intro;
            if !intro.is_empty() {
                v["intro"] = intro.into();
            }
            Some(v)
        }
        None => None,
    };
    let ai_files = |i: &Item| i.ai_value()["shots"].as_array().into_iter().flatten().filter_map(|n| shots_by_name.get(n.as_str()?).cloned()).collect();
    let unresolved = open.iter().filter(|d| !list.iter().any(|i| i.result == "pass" && i.defect_id.as_ref() == Some(&d.id))).count() as i64;
    let all = defects::list(pool, &round.project_id).await?;
    let mut files = shots::of_round(pool, id).await?;
    let mut history: HashMap<String, Vec<super::LogEntry>> = HashMap::new();
    for (target, at, by_name, action, note) in sqlx::query_as::<_, (String, i64, String, String, String)>("SELECT l.target_id, l.at, l.by_name, l.action, l.note FROM test_log l JOIN test_items i ON i.id = l.target_id WHERE i.round_id = ? ORDER BY l.id").bind(id).fetch_all(pool).await? {
        history.entry(target).or_default().push(super::LogEntry { at, by_name, action, note });
    }
    let past: Vec<Past> = if round.status == "testing" {
        sqlx::query_as("SELECT r.no, i.case_id, i.precondition, i.steps, i.expected, i.result, i.judged_by, i.actual FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE r.project_id = ? AND r.no < ? AND i.carried = 0 AND i.result IN ('pass','fail','blocked') ORDER BY r.no DESC LIMIT 5000")
            .bind(&round.project_id).bind(round.no).fetch_all(pool).await?
    } else {
        Vec::new()
    };
    let blocked = |i: &Item, h: Option<&Vec<super::LogEntry>>| if round.status == "testing" && !i.carried { stuck(i, round.no, h.map_or(&[], Vec::as_slice), &past) } else { None };
    let items = list.into_iter().map(|item| ItemView { stuck: blocked(&item, history.get(&item.id)), ai_files: ai_files(&item), files: files.remove(&item.id).unwrap_or_default(), history: history.remove(&item.id).unwrap_or_default(), defect: item.defect_id.as_ref().and_then(|d| all.iter().find(|x| x.defect.id == *d)).map(|x| x.defect.clone()), item }).collect();
    Ok(View {
        ai,
        counts,
        items,
        defects: all.into_iter().filter(|d| d.defect.round_id == id).collect(),
        unresolved,
        crew: people::crew(pool, &round.project_id).await?,
        done: sqlx::query_scalar("SELECT tester_id FROM test_round_done d WHERE round_id = ? AND NOT EXISTS (SELECT 1 FROM test_items i WHERE i.round_id = d.round_id AND i.assignee_id = d.tester_id AND i.result = 'pending' AND i.skip_by IS NULL)").bind(id).fetch_all(pool).await?,
        base: base(pool, id).await?,
        round,
    })
}

/// AI 說通過、人測卻不通過的項目：用來判斷 AI 的結果準不準。
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Missed {
    pub no: i64,
    pub version: String,
    pub title: String,
}

/// 回傳（不通過的項目，AI 通過而且人真的測過的總數）。
pub async fn ai_missed(pool: &SqlitePool, pid: &str) -> Result<(Vec<Missed>, i64)> {
    const FROM: &str = "FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE r.project_id = ? AND r.status NOT IN ('preparing','testing') AND i.carried = 0 AND json_extract(i.ai, '$.status') = 'pass'";
    let list = sqlx::query_as(&format!("SELECT r.no, r.version, i.title {FROM} AND i.result = 'fail' ORDER BY r.no DESC, i.sort LIMIT 100")).bind(pid).fetch_all(pool).await?;
    let all = sqlx::query_scalar(&format!("SELECT COUNT(*) {FROM} AND i.result IN ('pass','fail')")).bind(pid).fetch_one(pool).await?;
    Ok((list, all))
}
