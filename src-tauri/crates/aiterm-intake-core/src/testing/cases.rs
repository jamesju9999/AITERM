//! 案例庫。測試人員新增的是草稿，啟用中的案例只能提修改建議；由負責人決定。
use super::{begin, conflict, invalid, log, new_id, now, required, text, Actor, Content, Error, Result};
use serde::Serialize;
use sqlx::{SqliteConnection, SqlitePool};

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Case {
    pub id: String,
    pub project_id: String,
    pub no: i64,
    pub title: String,
    pub precondition: String,
    pub steps: String,
    pub expected: String,
    pub every_round: bool,
    /// draft｜active｜disabled
    pub status: String,
    /// manual｜defect
    pub source: String,
    pub version: i64,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Case {
    pub fn content(&self) -> Content {
        Content { title: self.title.clone(), precondition: self.precondition.clone(), steps: self.steps.clone(), expected: self.expected.clone() }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
struct ChangeRow {
    id: i64,
    case_id: String,
    kind: String,
    version: i64,
    content: String,
    reason: String,
    by_name: String,
    at: i64,
    decision: Option<String>,
    decided_by: Option<String>,
    note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub id: i64,
    pub case_id: String,
    /// suggest｜version
    pub kind: String,
    pub version: i64,
    pub content: Content,
    pub reason: String,
    pub by_name: String,
    pub at: i64,
    pub decision: Option<String>,
    pub decided_by: Option<String>,
    pub note: String,
}

pub async fn list(pool: &SqlitePool, pid: &str) -> Result<Vec<Case>> {
    Ok(sqlx::query_as("SELECT * FROM test_cases WHERE project_id = ? ORDER BY no").bind(pid).fetch_all(pool).await?)
}

pub async fn get(c: &mut SqliteConnection, id: &str) -> Result<Case> {
    sqlx::query_as("SELECT * FROM test_cases WHERE id = ?").bind(id).fetch_optional(c).await?.ok_or(Error::NotFound)
}

pub async fn find(pool: &SqlitePool, id: &str) -> Result<Case> {
    get(&mut *pool.acquire().await?, id).await
}

/// 還沒處理的修改建議，以及舊版次。
pub async fn changes(pool: &SqlitePool, pid: &str) -> Result<Vec<Change>> {
    let rows: Vec<ChangeRow> = sqlx::query_as("SELECT ch.* FROM test_case_changes ch JOIN test_cases c ON c.id = ch.case_id WHERE c.project_id = ? ORDER BY ch.id DESC").bind(pid).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|r| Change { content: serde_json::from_str(&r.content).unwrap_or_default(), id: r.id, case_id: r.case_id, kind: r.kind, version: r.version, reason: r.reason, by_name: r.by_name, at: r.at, decision: r.decision, decided_by: r.decided_by, note: r.note })
        .collect())
}

pub(crate) async fn insert(c: &mut SqliteConnection, pid: &str, content: &Content, status: &str, source: &str, every_round: bool, by: &Actor) -> Result<String> {
    let id = new_id();
    let t = now();
    sqlx::query(
        "INSERT INTO test_cases(id, project_id, no, title, precondition, steps, expected, every_round, status, source, created_by_id, created_by, created_at, updated_at)
         VALUES (?1,?2,(SELECT COALESCE(MAX(no),0)+1 FROM test_cases WHERE project_id = ?2),?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?12)",
    )
    .bind(&id)
    .bind(pid)
    .bind(&content.title)
    .bind(&content.precondition)
    .bind(&content.steps)
    .bind(&content.expected)
    .bind(every_round)
    .bind(status)
    .bind(source)
    .bind(&by.id)
    .bind(&by.name)
    .bind(t)
    .execute(&mut *c)
    .await?;
    log(c, "case", &id, by, "create", "").await?;
    Ok(id)
}

/// 負責人新增的直接啟用，測試人員的是草稿。
pub async fn create(pool: &SqlitePool, pid: &str, content: &Content, every_round: bool, lead: bool, by: &Actor) -> Result<String> {
    let content = content.clean()?;
    let mut tx = begin(pool).await?;
    let id = insert(&mut tx, pid, &content, if lead { "active" } else { "draft" }, "manual", every_round && lead, by).await?;
    tx.commit().await?;
    Ok(id)
}

async fn replace(c: &mut SqliteConnection, case: &Case, content: &Content, by: &Actor) -> Result<()> {
    sqlx::query("INSERT INTO test_case_changes(case_id, kind, version, content, by_id, by_name, at) VALUES (?,'version',?,?,?,?,?)")
        .bind(&case.id)
        .bind(case.version)
        .bind(serde_json::to_string(&case.content()).unwrap_or_default())
        .bind(&by.id)
        .bind(&by.name)
        .bind(now())
        .execute(&mut *c)
        .await?;
    sqlx::query("UPDATE test_cases SET title = ?, precondition = ?, steps = ?, expected = ?, version = version + 1, updated_at = ? WHERE id = ?")
        .bind(&content.title)
        .bind(&content.precondition)
        .bind(&content.steps)
        .bind(&content.expected)
        .bind(now())
        .bind(&case.id)
        .execute(&mut *c)
        .await?;
    log(c, "case", &case.id, by, "edit", "").await
}

/// 負責人直接修改。`version` 是畫面上看到的版次。
pub async fn update(pool: &SqlitePool, id: &str, version: i64, content: &Content, every_round: bool, status: &str, by: &Actor) -> Result<()> {
    let content = content.clean()?;
    if !matches!(status, "draft" | "active" | "disabled") {
        return invalid("案例狀態不正確");
    }
    let mut tx = begin(pool).await?;
    let case = get(&mut tx, id).await?;
    if case.version != version {
        return conflict("這個案例剛被別人改過，請重新開啟再修改");
    }
    if case.content() != content {
        replace(&mut tx, &case, &content, by).await?;
    }
    if case.status != status {
        log(&mut tx, "case", id, by, status, "").await?;
    }
    sqlx::query("UPDATE test_cases SET every_round = ?, status = ?, updated_at = ? WHERE id = ?").bind(every_round).bind(status).bind(now()).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// 對案例提修改建議；自己還沒啟用的草稿就直接改。
pub async fn suggest(pool: &SqlitePool, id: &str, content: &Content, reason: &str, by: &Actor) -> Result<()> {
    let content = content.clean()?;
    let mut tx = begin(pool).await?;
    let case = get(&mut tx, id).await?;
    let author: String = sqlx::query_scalar("SELECT created_by_id FROM test_cases WHERE id = ?").bind(id).fetch_one(&mut *tx).await?;
    if case.status == "draft" && author == by.id {
        replace(&mut tx, &case, &content, by).await?;
    } else {
        let reason = required("修改的原因", reason, 1000)?;
        if case.content() == content {
            return invalid("內容沒有改變");
        }
        sqlx::query("INSERT INTO test_case_changes(case_id, kind, version, content, reason, by_id, by_name, at) VALUES (?,'suggest',?,?,?,?,?,?)")
            .bind(id)
            .bind(case.version)
            .bind(serde_json::to_string(&content).unwrap_or_default())
            .bind(reason)
            .bind(&by.id)
            .bind(&by.name)
            .bind(now())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 負責人處理草稿（`change` 空白）或修改建議。不採用要寫理由。
pub async fn decide(pool: &SqlitePool, id: &str, change: Option<i64>, accept: bool, note: &str, by: &Actor) -> Result<()> {
    let note = if accept { text("說明", note, 1000)? } else { required("不採用的原因", note, 1000)? };
    let mut tx = begin(pool).await?;
    let case = get(&mut tx, id).await?;
    match change {
        None => {
            if case.status != "draft" {
                return conflict("這個草稿已經處理過了");
            }
            let status = if accept { "active" } else { "disabled" };
            sqlx::query("UPDATE test_cases SET status = ?, updated_at = ? WHERE id = ?").bind(status).bind(now()).bind(id).execute(&mut *tx).await?;
            log(&mut tx, "case", id, by, status, &note).await?;
        }
        Some(ch) => {
            let row: Option<(i64, String)> = sqlx::query_as("SELECT version, content FROM test_case_changes WHERE id = ? AND case_id = ? AND kind = 'suggest' AND decision IS NULL").bind(ch).bind(id).fetch_optional(&mut *tx).await?;
            let Some((version, content)) = row else { return conflict("這個建議已經處理過了") };
            if accept {
                if version != case.version {
                    return conflict("提出建議之後案例又改過了，請直接修改案例，並把這個建議退回");
                }
                let content: Content = serde_json::from_str(&content).map_err(|_| Error::Invalid("建議的內容讀不出來".into()))?;
                replace(&mut tx, &case, &content, by).await?;
            }
            sqlx::query("UPDATE test_case_changes SET decision = ?, decided_by = ?, decided_at = ?, note = ? WHERE id = ?")
                .bind(if accept { "accept" } else { "reject" })
                .bind(&by.name)
                .bind(now())
                .bind(&note)
                .bind(ch)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
