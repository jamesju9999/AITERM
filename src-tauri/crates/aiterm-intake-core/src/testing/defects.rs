//! 缺陷：測試人員回報、工程師回報修正、重測通過才結案。
use super::rounds::{Item, Round};
use super::rules::{self, FixReport, UNRESOLVED};
use super::{begin, cases, conflict, log, new_id, now, required, rounds, shots, Actor, Content, Error, Result};
use serde::Serialize;
use sqlx::{SqliteConnection, SqlitePool};

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    project_id: String,
    no: i64,
    round_id: String,
    item_id: Option<String>,
    case_id: Option<String>,
    title: String,
    steps: String,
    expected: String,
    actual: String,
    status: String,
    resolution: Option<String>,
    reported_by: String,
    handler: Option<String>,
    reason: String,
    wait_for: String,
    next_check: String,
    target_version: String,
    proposal: Option<String>,
    fix: Option<String>,
    previous_id: Option<String>,
    created_at: i64,
    updated_at: i64,
    held_at: Option<i64>,
    card_id: Option<String>,
    ext_id: Option<String>,
    kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Defect {
    pub id: String,
    pub project_id: String,
    pub no: i64,
    pub round_id: String,
    /// 清單外的問題沒有對應的項目。
    pub item_id: Option<String>,
    pub case_id: Option<String>,
    pub title: String,
    pub steps: String,
    pub expected: String,
    pub actual: String,
    /// open｜fixing｜retest｜on_hold｜deferred｜wont_fix｜closed
    pub status: String,
    /// fixed｜cannot_reproduce｜not_a_bug｜wont_fix｜dismissed
    pub resolution: Option<String>,
    pub reported_by: String,
    pub handler: Option<String>,
    pub reason: String,
    pub wait_for: String,
    pub next_check: String,
    pub target_version: String,
    /// 等負責人同意的暫緩／延後／不修。
    pub proposal: Option<FixReport>,
    /// 最近一次修正回報。
    pub fix: Option<FixReport>,
    pub previous_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// 什麼時候開始暫緩。
    pub held_at: Option<i64>,
    /// 暫緩到了該檢查的日子。
    pub due: bool,
    /// 派給 AI 修正的看板卡片。
    pub card_id: Option<String>,
    /// 從問題清單匯入的：對方的編號。沒有對應的輪次，`round_id` 是空字串。
    pub ext_id: Option<String>,
    /// 匯入的後端、資料庫、腳本問題：畫面上測不出來，不排進人工清單，由新的清單確認。
    pub auto_check: bool,
}

impl Defect {
    /// 給人看的編號。
    pub fn label(&self) -> String {
        let no = super::report::defect_no(self.no);
        self.ext_id.as_ref().map_or(no.clone(), |e| format!("{e}（{no}）"))
    }
}

impl From<Row> for Defect {
    fn from(r: Row) -> Self {
        let parse = |s: Option<String>| s.and_then(|s| serde_json::from_str(&s).ok());
        Self {
            due: rules::hold_due(&r.status, &r.next_check, chrono::Local::now().date_naive()), id: r.id, project_id: r.project_id, no: r.no, round_id: r.round_id, item_id: r.item_id, case_id: r.case_id, title: r.title,
            steps: r.steps, expected: r.expected, actual: r.actual, status: r.status, resolution: r.resolution, reported_by: r.reported_by, handler: r.handler, reason: r.reason, wait_for: r.wait_for,
            next_check: r.next_check, target_version: r.target_version, proposal: parse(r.proposal), fix: parse(r.fix), previous_id: r.previous_id, created_at: r.created_at, updated_at: r.updated_at, held_at: r.held_at, card_id: r.card_id,
            auto_check: r.ext_id.is_some() && matches!(r.kind.as_str(), "api" | "db" | "script"), ext_id: r.ext_id,
        }
    }
}

pub(crate) async fn get(c: &mut SqliteConnection, id: &str) -> Result<Defect> {
    Ok(sqlx::query_as::<_, Row>("SELECT * FROM test_defects WHERE id = ?").bind(id).fetch_optional(c).await?.ok_or(Error::NotFound)?.into())
}

pub async fn find(pool: &SqlitePool, id: &str) -> Result<Defect> {
    get(&mut *pool.acquire().await?, id).await
}

/// 還沒解決的。還沒送出的那一輪剛回報的也算。
pub(crate) async fn unresolved(c: &mut SqliteConnection, pid: &str) -> Result<Vec<Defect>> {
    Ok(sqlx::query_as::<_, Row>(&format!("SELECT * FROM test_defects WHERE project_id = ? AND status IN {UNRESOLVED} ORDER BY no")).bind(pid).fetch_all(c).await?.into_iter().map(Into::into).collect())
}

pub(crate) async fn all(c: &mut SqliteConnection, pid: &str) -> Result<Vec<Defect>> {
    Ok(sqlx::query_as::<_, Row>("SELECT * FROM test_defects WHERE project_id = ? ORDER BY no").bind(pid).fetch_all(c).await?.into_iter().map(Into::into).collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct DefectView {
    #[serde(flatten)]
    pub defect: Defect,
    pub files: Vec<shots::Shot>,
    /// 回報這個問題的輪次送出了沒；還沒送出前工程師不能處理。
    pub submitted: bool,
    /// 工程師在 ClickUp 改了狀態、但這裡沒有照改，要人看一下：{code, status}。
    pub reminder: Option<serde_json::Value>,
}

pub async fn list(pool: &SqlitePool, pid: &str) -> Result<Vec<DefectView>> {
    let rows: Vec<Row> = sqlx::query_as("SELECT * FROM test_defects WHERE project_id = ? ORDER BY no DESC").bind(pid).fetch_all(pool).await?;
    let active: Option<String> = sqlx::query_scalar("SELECT id FROM test_rounds WHERE project_id = ? AND status IN ('preparing','testing')").bind(pid).fetch_optional(pool).await?;
    let files = shots::of_defects(pool, pid).await?;
    let mut reminders = super::tracker::reminders(pool, pid).await?;
    Ok(rows
        .into_iter()
        .map(Defect::from)
        .map(|defect| {
            let of = |id: &str| files.get(id).cloned().unwrap_or_default();
            let mut shots = of(&defect.id);
            if let Some(i) = &defect.item_id {
                shots.extend(of(i));
            }
            DefectView { reminder: reminders.remove(&defect.id), files: shots, submitted: active.as_ref() != Some(&defect.round_id), defect }
        })
        .collect())
}

struct NewDefect<'a> {
    round: &'a Round,
    item: Option<&'a Item>,
    content: Content,
    actual: String,
}

async fn insert(c: &mut SqliteConnection, n: NewDefect<'_>, by: &Actor) -> Result<String> {
    let id = new_id();
    let case = n.item.and_then(|i| i.case_id.clone());
    // 同一個案例以前結案過又發生：連到舊的。
    let previous: Option<String> = match &case {
        Some(case) => sqlx::query_scalar("SELECT id FROM test_defects WHERE case_id = ? AND status = 'closed' ORDER BY no DESC LIMIT 1").bind(case).fetch_optional(&mut *c).await?,
        None => None,
    };
    sqlx::query(
        "INSERT INTO test_defects(id, project_id, no, round_id, item_id, case_id, title, steps, expected, actual, reported_by, previous_id, created_at, updated_at, reported_by_id, first_round)
         VALUES (?1,?2,(SELECT COALESCE(MAX(no),0)+1 FROM test_defects WHERE project_id = ?2),?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?12,?13,?3)",
    )
    .bind(&id)
    .bind(&n.round.project_id)
    .bind(&n.round.id)
    .bind(n.item.map(|i| &i.id))
    .bind(case)
    .bind(&n.content.title)
    .bind(&n.content.steps)
    .bind(&n.content.expected)
    .bind(&n.actual)
    .bind(&by.name)
    .bind(previous)
    .bind(now())
    .bind(&by.id)
    .execute(&mut *c)
    .await?;
    log(c, "defect", &id, by, "open", &n.actual).await?;
    Ok(id)
}

/// 回報清單以外的問題。
pub async fn report_extra(pool: &SqlitePool, round: &str, content: &Content, actual: &str, by: &Actor) -> Result<String> {
    let content = content.clean()?;
    let actual = required("實際看到什麼", actual, 4000)?;
    let mut tx = begin(pool).await?;
    let r = rounds::get(&mut tx, round).await?;
    if r.status != "testing" {
        return conflict("這一輪不在測試中，不能回報問題");
    }
    let id = insert(&mut tx, NewDefect { round: &r, item: None, content, actual }, by).await?;
    rounds::touch(&mut tx, round).await?;
    tx.commit().await?;
    Ok(id)
}

async fn set(c: &mut SqliteConnection, id: &str, status: &str, resolution: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE test_defects SET status = ?, resolution = ?, updated_at = ? WHERE id = ?").bind(status).bind(resolution).bind(now()).bind(id).execute(c).await?;
    Ok(())
}

/// 送出結果時，依每一項的判定處理缺陷。
pub(crate) async fn settle(c: &mut SqliteConnection, round: &Round, item: &Item, by: &Actor) -> Result<()> {
    let who = Actor { id: item.judged_by_id.clone().unwrap_or_default(), name: item.judged_by.clone().unwrap_or_else(|| by.name.clone()) };
    let bound = match &item.defect_id {
        Some(d) => Some(get(c, d).await?).filter(|d| d.status == "retest"),
        None => None,
    };
    match (item.result.as_str(), bound) {
        ("pass", Some(d)) => {
            let resolution = d.fix.as_ref().map_or("fixed", |f| f.result.as_str()).to_string();
            set(c, &d.id, "closed", Some(&resolution)).await?;
            log(c, "defect", &d.id, &who, "closed", &resolution).await
        }
        ("fail", Some(d)) => {
            set(c, &d.id, "open", None).await?;
            sqlx::query("UPDATE test_defects SET actual = ?, round_id = ?, item_id = ?, handler = NULL, card_id = NULL WHERE id = ?").bind(&item.actual).bind(&round.id).bind(&item.id).bind(&d.id).execute(&mut *c).await?;
            log(c, "defect", &d.id, &who, "reopen", &item.actual).await
        }
        ("fail", None) => {
            let content = Content { title: item.title.clone(), precondition: item.precondition.clone(), steps: item.steps.clone(), expected: item.expected.clone() };
            let id = insert(c, NewDefect { round, item: Some(item), content, actual: item.actual.clone() }, &who).await?;
            sqlx::query("UPDATE test_items SET defect_id = ? WHERE id = ?").bind(id).bind(&item.id).execute(c).await?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// 負責人駁回誤報；只限還沒送出的這一輪、清單外的問題（清單內的請對方重測）。
pub async fn dismiss(pool: &SqlitePool, id: &str, reason: &str, by: &Actor) -> Result<()> {
    let reason = required("駁回的原因", reason, 1000)?;
    let mut tx = begin(pool).await?;
    let d = get(&mut tx, id).await?;
    if d.ext_id.is_some() && d.round_id.is_empty() {
        return conflict("匯入的問題不能用這裡駁回");
    }
    let r = rounds::get(&mut tx, &d.round_id).await?;
    if r.status != "testing" || d.item_id.is_some() || d.status != "open" {
        return conflict("只有還沒送出的清單外問題可以駁回");
    }
    set(&mut tx, id, "closed", Some("dismissed")).await?;
    log(&mut tx, "defect", id, by, "dismissed", &reason).await?;
    rounds::touch(&mut tx, &r.id).await?;
    tx.commit().await?;
    Ok(())
}

// ---- 修正 ----

/// 工程師可以處理的：輪次已送出，狀態是待修正或修正中。
async fn workable(c: &mut SqliteConnection, id: &str) -> Result<Defect> {
    let d = get(c, id).await?;
    if !d.round_id.is_empty() && rounds::get(c, &d.round_id).await?.active() {
        return conflict("測試還在進行，結果送出後才能處理");
    }
    if !matches!(d.status.as_str(), "open" | "fixing") {
        return conflict("這個缺陷目前不在「待修正」或「修正中」，請重新整理");
    }
    Ok(d)
}

/// 可以處理，而且沒有別人在處理。
pub(crate) async fn takeable(c: &mut SqliteConnection, id: &str, by: &Actor) -> Result<Defect> {
    let d = workable(c, id).await?;
    if d.status == "fixing" && d.handler.as_ref().is_some_and(|h| *h != by.name) {
        return conflict(format!("{} 已經在處理", d.handler.unwrap_or_default()));
    }
    Ok(d)
}

pub async fn start(pool: &SqlitePool, id: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    takeable(&mut tx, id, by).await?;
    set(&mut tx, id, "fixing", None).await?;
    sqlx::query("UPDATE test_defects SET handler = ? WHERE id = ?").bind(&by.name).bind(id).execute(&mut *tx).await?;
    log(&mut tx, "defect", id, by, "fixing", "").await?;
    tx.commit().await?;
    Ok(())
}

fn stamp(f: &FixReport, by: &Actor) -> Result<FixReport> {
    Ok(FixReport { by: by.name.clone(), at: now(), ..f.clean()? })
}

/// 工程師在外部的任務系統放掉：變回待修正。
pub(crate) async fn let_go(pool: &SqlitePool, id: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let d = workable(&mut tx, id).await?;
    if d.status != "fixing" || d.card_id.is_some() {
        return conflict("這個缺陷目前不能放掉");
    }
    set(&mut tx, id, "open", None).await?;
    sqlx::query("UPDATE test_defects SET handler = NULL WHERE id = ?").bind(id).execute(&mut *tx).await?;
    log(&mut tx, "defect", id, by, "let_go", "").await?;
    tx.commit().await?;
    Ok(())
}

/// 補上回報時沒填的內容。
pub(crate) async fn fill(pool: &SqlitePool, id: &str, fix: &FixReport, by: &Actor) -> Result<()> {
    let json = serde_json::to_string(fix).unwrap_or_default();
    let mut tx = begin(pool).await?;
    if get(&mut tx, id).await?.status != "retest" {
        return conflict("這個缺陷已經不在待重測");
    }
    sqlx::query("UPDATE test_defects SET fix = ?, updated_at = ? WHERE id = ?").bind(&json).bind(now()).bind(id).execute(&mut *tx).await?;
    log(&mut tx, "defect", id, by, "fix_note", &json).await?;
    tx.commit().await?;
    Ok(())
}

/// 工程師回報。已修正、無法重現、不是問題 → 等重測；暫緩、延後、不修 → 等負責人同意。
pub async fn report(pool: &SqlitePool, id: &str, fix: &FixReport, by: &Actor) -> Result<()> {
    accept(pool, id, stamp(fix, by)?, by).await
}

/// `fix` 已經檢查過；從外部系統來的可以缺內容。
pub(crate) async fn accept(pool: &SqlitePool, id: &str, fix: FixReport, by: &Actor) -> Result<()> {
    let json = serde_json::to_string(&fix).unwrap_or_default();
    let mut tx = begin(pool).await?;
    workable(&mut tx, id).await?;
    if rules::is_hold(&fix.result) {
        sqlx::query("UPDATE test_defects SET proposal = ?, updated_at = ? WHERE id = ?").bind(&json).bind(now()).bind(id).execute(&mut *tx).await?;
        log(&mut tx, "defect", id, by, "propose", &json).await?;
    } else {
        set(&mut tx, id, "retest", None).await?;
        sqlx::query("UPDATE test_defects SET fix = ?, proposal = NULL, handler = ? WHERE id = ?").bind(&json).bind(&by.name).bind(id).execute(&mut *tx).await?;
        log(&mut tx, "defect", id, by, "report", &json).await?;
        // 下一輪還在準備時剛好修好：直接改成要重測。
        let rounds: Vec<String> = sqlx::query_scalar("SELECT i.round_id FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE i.defect_id = ? AND i.result = 'known' AND r.status = 'preparing'").bind(id).fetch_all(&mut *tx).await?;
        for r in rounds {
            sqlx::query("UPDATE test_items SET result = 'pending', rev = rev + 1 WHERE defect_id = ? AND round_id = ?").bind(id).bind(&r).execute(&mut *tx).await?;
            rounds::touch(&mut tx, &r).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn apply_hold(c: &mut SqliteConnection, id: &str, f: &FixReport) -> Result<()> {
    set(c, id, &f.result, None).await?;
    sqlx::query("UPDATE test_defects SET reason = ?, wait_for = ?, next_check = ?, target_version = ?, proposal = NULL, held_at = COALESCE(held_at, ?) WHERE id = ?")
        .bind(&f.reason)
        .bind(&f.wait_for)
        .bind(&f.next_check)
        .bind(&f.target_version)
        .bind(now())
        .bind(id)
        .execute(c)
        .await?;
    Ok(())
}

/// 負責人同意或退回暫緩、延後、不修。
pub async fn decide(pool: &SqlitePool, id: &str, accept: bool, note: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let d = get(&mut tx, id).await?;
    let Some(p) = d.proposal else { return conflict("沒有等你決定的提議") };
    if accept {
        apply_hold(&mut tx, id, &p).await?;
        log(&mut tx, "defect", id, by, &p.result, &p.reason).await?;
    } else {
        let note = required("退回的原因", note, 1000)?;
        set(&mut tx, id, "open", None).await?;
        sqlx::query("UPDATE test_defects SET proposal = NULL WHERE id = ?").bind(id).execute(&mut *tx).await?;
        log(&mut tx, "defect", id, by, "refuse", &note).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 負責人直接設定暫緩、延後、不修；已經暫緩的可以再改日期。
pub async fn hold(pool: &SqlitePool, id: &str, f: &FixReport, by: &Actor) -> Result<()> {
    let f = stamp(f, by)?;
    if !rules::is_hold(&f.result) {
        return super::invalid("請選擇暫緩、延後或不修");
    }
    let mut tx = begin(pool).await?;
    if !rules::is_hold(&get(&mut tx, id).await?.status) {
        workable(&mut tx, id).await?;
    }
    apply_hold(&mut tx, id, &f).await?;
    log(&mut tx, "defect", id, by, &f.result, &f.reason).await?;
    tx.commit().await?;
    Ok(())
}

/// 等的事情有結果了，改回待修正。
pub async fn resume(pool: &SqlitePool, id: &str, reason: &str, by: &Actor) -> Result<()> {
    let reason = required("說明", reason, 1000)?;
    let mut tx = begin(pool).await?;
    if !rules::is_hold(&get(&mut tx, id).await?.status) {
        return conflict("這個缺陷沒有暫緩或延後");
    }
    set(&mut tx, id, "open", None).await?;
    sqlx::query("UPDATE test_defects SET reason = '', wait_for = '', next_check = '', target_version = '', held_at = NULL, handler = NULL, card_id = NULL WHERE id = ?").bind(id).execute(&mut *tx).await?;
    log(&mut tx, "defect", id, by, "resume", &reason).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn close_wont_fix(c: &mut SqliteConnection, pid: &str, by: &Actor) -> Result<()> {
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM test_defects WHERE project_id = ? AND status = 'wont_fix'").bind(pid).fetch_all(&mut *c).await?;
    for id in ids {
        set(c, &id, "closed", Some("wont_fix")).await?;
        log(c, "defect", &id, by, "closed", "wont_fix").await?;
    }
    Ok(())
}

/// 結案的缺陷加進案例庫（草稿）。
pub async fn to_case(pool: &SqlitePool, id: &str, by: &Actor) -> Result<String> {
    let mut tx = begin(pool).await?;
    let d = get(&mut tx, id).await?;
    if d.status != "closed" || d.case_id.is_some() {
        return conflict("只有已結案、還沒有對應案例的缺陷可以加入案例庫");
    }
    let content = Content { title: d.title, precondition: String::new(), steps: d.steps, expected: d.expected };
    let case = cases::insert(&mut tx, &d.project_id, &content, "draft", "defect", false, by).await?;
    sqlx::query("UPDATE test_defects SET case_id = ? WHERE id = ?").bind(&case).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(case)
}

/// 這一輪回報的（含重測後仍不通過的）。
pub(crate) async fn of_round(c: &mut SqliteConnection, round: &str) -> Result<Vec<Defect>> {
    Ok(sqlx::query_as::<_, Row>("SELECT * FROM test_defects WHERE round_id = ? ORDER BY no").bind(round).fetch_all(c).await?.into_iter().map(Into::into).collect())
}
