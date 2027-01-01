//! 測試輪次與清單項目。一個專案同時只測一版。
use super::defects::{self, Defect};
use super::rules::{self, Counts};
use super::{begin, cases, conflict, invalid, log, new_id, now, people, report, required, shots, text, Actor, Content, Error, Result};
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::HashMap;

pub const MAX_ITEMS: usize = 500;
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
    /// pending｜pass｜fail｜blocked｜known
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
}

impl Item {
    fn blank(round_id: &str, content: Content, by: &Actor) -> Self {
        Self {
            id: new_id(), round_id: round_id.into(), case_id: None, case_version: None, sort: 0, title: content.title, precondition: content.precondition, steps: content.steps, expected: content.expected, every_round: false,
            assignee_id: None, assignee: None, result: "pending".into(), actual: String::new(), judged_by: None, judged_by_id: None, judged_at: None, carried: false, added_late: false,
            added_by: by.name.clone(), defect_id: None, rev: 1,
        }
    }
    fn of_case(round_id: &str, case: &cases::Case, by: &Actor) -> Self {
        Self { case_id: Some(case.id.clone()), case_version: Some(case.version), every_round: case.every_round, ..Self::blank(round_id, case.content(), by) }
    }
    fn reset(&mut self) {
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
        "INSERT INTO test_items(id, round_id, case_id, sort, title, precondition, steps, expected, every_round, assignee_id, assignee, result, actual, judged_by, judged_by_id, judged_at, carried, added_late, added_by, defect_id, case_version)
         VALUES (?1,?2,?3,(SELECT COALESCE(MAX(sort),0)+1 FROM test_items WHERE round_id = ?2),?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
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
    .execute(c)
    .await?;
    Ok(())
}

async fn save_item(c: &mut SqliteConnection, i: &Item) -> Result<()> {
    sqlx::query("UPDATE test_items SET title = ?, precondition = ?, steps = ?, expected = ?, assignee_id = ?, assignee = ?, result = ?, actual = ?, judged_by = ?, judged_by_id = ?, judged_at = ?, carried = ?, defect_id = ?, rev = rev + 1 WHERE id = ?")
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

/// 建立手動輪次（準備中）。`parent`＝重測：帶入上一輪的清單，通過的沿用。
pub async fn create(pool: &SqlitePool, pid: &str, new: &NewRound, parent: Option<&str>, by: &Actor) -> Result<String> {
    let set = super::settings(pool, pid).await;
    let days = super::check_days(new.days.unwrap_or(set.days))?;
    let version = text("版本", &new.version, 100)?;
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
        for old in items(&mut tx, parent).await? {
            let mut i = Item { id: new_id(), round_id: id.clone(), added_late: false, rev: 1, assignee_id: None, assignee: None, ..old };
            if let Some(cid) = &i.case_id {
                // 停用的案例不再測；它還沒解決的問題由 `bind_defects` 帶進來。
                let Some(case) = active.iter().find(|a| a.id == *cid) else { continue };
                if i.case_version != Some(case.version) {
                    // 上一輪通過的是舊的內容，不能沿用。
                    i = Item { id: i.id, defect_id: i.defect_id, ..Item::of_case(&id, case, by) };
                }
                i.every_round = case.every_round;
            }
            if i.result == "pass" && !i.every_round {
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
    bind_defects(&mut tx, pid, &id, &mut list, by).await?;
    let mut seen = std::collections::HashSet::new();
    list.retain(|i| i.defect_id.is_some() || seen.insert((i.steps.clone(), i.expected.clone())));
    if list.len() > MAX_ITEMS {
        return invalid(format!("一輪最多 {MAX_ITEMS} 項"));
    }
    sqlx::query(
        "INSERT INTO test_rounds(id, project_id, no, version, url, summary, status, parent_id, days, deadline, created_by, created_at)
         VALUES (?1,?2,(SELECT COALESCE(MAX(no),0)+1 FROM test_rounds WHERE project_id = ?2),?3,?4,?5,'preparing',?6,?7,?8,?9,?10)",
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
    .execute(&mut *tx)
    .await?;
    for i in &list {
        insert_item(&mut tx, i).await?;
    }
    log(&mut tx, "round", &id, by, "create", "").await?;
    tx.commit().await?;
    Ok(id)
}

/// 專案裡還沒解決的缺陷都要出現在清單上：已回報修正的要重測，其他的標成已知，這一版就不會被當成通過。
async fn bind_defects(c: &mut SqliteConnection, pid: &str, round: &str, list: &mut Vec<Item>, by: &Actor) -> Result<()> {
    let open = defects::unresolved(c, pid).await?;
    for i in list.iter_mut() {
        if i.defect_id.as_ref().is_some_and(|d| !open.iter().any(|o| o.id == *d)) {
            i.defect_id = None;
        }
    }
    for d in &open {
        let result = if d.status == "retest" { "pending" } else { "known" };
        let at = list.iter().position(|i| i.defect_id.as_ref() == Some(&d.id)).or_else(|| list.iter().position(|i| i.defect_id.is_none() && (i.case_id.is_some() && i.case_id == d.case_id || i.steps == d.steps && i.expected == d.expected)));
        match at {
            Some(n) => {
                list[n].reset();
                list[n].result = result.into();
                list[n].defect_id = Some(d.id.clone());
            }
            None => {
                let content = Content { title: d.title.clone(), precondition: String::new(), steps: d.steps.clone(), expected: d.expected.clone() };
                list.push(Item { result: result.into(), defect_id: Some(d.id.clone()), ..Item::blank(round, content, by) });
            }
        }
    }
    Ok(())
}

/// 測試網站已更新：通知測試組、開始計算期限。
pub async fn open(pool: &SqlitePool, id: &str, version: &str, url: &str, summary: &str, by: &Actor) -> Result<()> {
    let version = required("版本", version, 100)?;
    let url = super::check_url(&required("測試網址", url, 1000)?)?;
    let summary = text("異動摘要", summary, 4000)?;
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    need(&r, "preparing")?;
    if items(&mut tx, id).await?.is_empty() {
        return invalid("清單是空的，請先加入要測的項目");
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
    let reason = required("取消的原因", reason, 1000)?;
    let mut tx = begin(pool).await?;
    let r = get(&mut tx, id).await?;
    if !r.active() {
        return conflict("這一輪已經結束");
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

pub async fn claim(pool: &SqlitePool, item: &str, rev: i64, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let (mut i, r) = fresh(&mut tx, item, rev).await?;
    need(&r, "testing")?;
    if i.result != "pending" || i.assignee_id.is_some() {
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
            if !i.carried {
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
    let note = if i.carried { String::new() } else { format!("{}｜原判定：{} {} {}", required("重測的原因", reason, 1000)?, i.judged_by.as_deref().unwrap_or(""), i.result, i.actual) };
    i.reset();
    save_item(&mut tx, &i).await?;
    // 原本的人已經停用或離開測試組時，放回沒人負責。
    people::free_items(&mut tx).await?;
    log(&mut tx, "item", item, by, "retest", &note).await?;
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
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM test_items WHERE round_id = ? AND assignee_id = ? AND result = 'pending'").bind(round).bind(&by.id).fetch_one(&mut *tx).await?;
    if left > 0 {
        return invalid(format!("你還有 {left} 項沒測"));
    }
    sqlx::query("INSERT OR REPLACE INTO test_round_done(round_id, tester_id, at) VALUES (?,?,?)").bind(round).bind(&by.id).bind(now()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

// ---- 結果 ----

pub(crate) fn count(items: &[Item]) -> Counts {
    let n = |r: &str| items.iter().filter(|i| i.result == r).count() as i64;
    Counts { total: items.len() as i64, pass: n("pass"), fail: n("fail"), blocked: n("blocked"), pending: n("pending"), known: n("known") }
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

pub async fn list(pool: &SqlitePool, pid: &str) -> Result<Vec<Summary>> {
    let rounds: Vec<Round> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM test_rounds WHERE project_id = ? ORDER BY no DESC LIMIT 200")).bind(pid).fetch_all(pool).await?;
    let mut counts: HashMap<String, Counts> = HashMap::new();
    for (round, result, n) in sqlx::query_as::<_, (String, String, i64)>("SELECT i.round_id, i.result, COUNT(*) FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE r.project_id = ? GROUP BY i.round_id, i.result").bind(pid).fetch_all(pool).await? {
        let c = counts.entry(round).or_default();
        c.total += n;
        match result.as_str() {
            "pass" => c.pass = n,
            "fail" => c.fail = n,
            "blocked" => c.blocked = n,
            "known" => c.known = n,
            _ => c.pending = n,
        }
    }
    Ok(rounds.into_iter().map(|round| Summary { counts: counts.remove(&round.id).unwrap_or_default(), round }).collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemView {
    #[serde(flatten)]
    pub item: Item,
    pub files: Vec<shots::Shot>,
    /// 這一項在重測的問題，或還沒處理完的已知問題。
    pub defect: Option<Defect>,
    pub history: Vec<super::LogEntry>,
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
}

pub async fn view(pool: &SqlitePool, id: &str) -> Result<View> {
    let mut c = pool.acquire().await?;
    let round = get(&mut c, id).await?;
    let list = items(&mut c, id).await?;
    let counts = count(&list);
    let open = defects::unresolved(&mut c, &round.project_id).await?;
    drop(c);
    let unresolved = open.iter().filter(|d| !list.iter().any(|i| i.result == "pass" && i.defect_id.as_ref() == Some(&d.id))).count() as i64;
    let all = defects::list(pool, &round.project_id).await?;
    let mut files = shots::of_round(pool, id).await?;
    let mut history: HashMap<String, Vec<super::LogEntry>> = HashMap::new();
    for (target, at, by_name, action, note) in sqlx::query_as::<_, (String, i64, String, String, String)>("SELECT l.target_id, l.at, l.by_name, l.action, l.note FROM test_log l JOIN test_items i ON i.id = l.target_id WHERE i.round_id = ? ORDER BY l.id").bind(id).fetch_all(pool).await? {
        history.entry(target).or_default().push(super::LogEntry { at, by_name, action, note });
    }
    let items = list.into_iter().map(|item| ItemView { files: files.remove(&item.id).unwrap_or_default(), history: history.remove(&item.id).unwrap_or_default(), defect: item.defect_id.as_ref().and_then(|d| all.iter().find(|x| x.defect.id == *d)).map(|x| x.defect.clone()), item }).collect();
    Ok(View {
        counts,
        items,
        defects: all.into_iter().filter(|d| d.defect.round_id == id).collect(),
        unresolved,
        crew: people::crew(pool, &round.project_id).await?,
        done: sqlx::query_scalar("SELECT tester_id FROM test_round_done d WHERE round_id = ? AND NOT EXISTS (SELECT 1 FROM test_items i WHERE i.round_id = d.round_id AND i.assignee_id = d.tester_id AND i.result = 'pending')").bind(id).fetch_all(pool).await?,
        round,
    })
}
