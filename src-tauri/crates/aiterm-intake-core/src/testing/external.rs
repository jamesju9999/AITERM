//! 外部流程（CI 等）送進來的輪次：匯入 AI 測試結果、補截圖、查狀態、取消。
//! 呼叫端先確認金鑰與專案權限；這裡確認「是不是這個系統建立的」。
use super::ai::AiReport;
use super::{conflict, defects, invalid, report, required, rounds, shots, text, Actor, Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const MAX_SHOTS: i64 = 200;
pub const MAX_SHOT_BYTES: i64 = 60 * 1024 * 1024;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Import {
    pub project: String,
    pub version: String,
    /// 送測內容的雜湊或 commit；AI 的結果只對它有效。
    pub subject_hash: String,
    pub url: String,
    pub summary: String,
    pub days: Option<i64>,
    pub external_ref: String,
    pub idempotency_key: String,
    /// 上一輪；送修正後的新版本時填。
    pub parent: Option<String>,
    pub ai: AiReport,
}

/// 存著的 AI 結果。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Saved {
    pub system_id: String,
    pub system: String,
    pub external_ref: String,
    pub shots_round: String,
    content: String,
    /// 有值＝外部系統建立的；負責人建的同版重測沒有。
    idempotency_key: Option<String>,
}

impl Saved {
    pub fn report(&self) -> AiReport {
        serde_json::from_str(&self.content).unwrap_or_default()
    }
}

pub(crate) async fn saved(c: &mut SqliteConnection, round: &str) -> Result<Option<Saved>> {
    Ok(sqlx::query_as("SELECT system_id, system, external_ref, shots_round, content, idempotency_key FROM test_ai_reports WHERE round_id = ?").bind(round).fetch_optional(c).await?)
}

/// 截圖：檔名 → 檔案。
pub(crate) async fn pictures(c: &mut SqliteConnection, s: &Saved) -> Result<HashMap<String, shots::Shot>> {
    Ok(shots::of_owner(c, &s.shots_round).await?.into_iter().map(|x| (x.name.clone(), x)).collect())
}

pub fn digest(v: &Value) -> String {
    Sha256::digest(v.to_string().as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// 匯入並建立準備中的輪次。同一個 `idempotency_key` 重送同樣內容時回傳原本那一輪。
/// `body`＝收到的原始內容，用來分辨是不是同一份。
pub async fn import(pool: &SqlitePool, system: &Actor, r: &Import, body: &Value) -> Result<(String, bool)> {
    let key = required("idempotency_key", &r.idempotency_key, 200)?;
    let hash = digest(body);
    let before = |c: Option<(String, String)>| match c {
        Some((id, h)) if h == hash => Ok(Some(id)),
        Some(_) => conflict("這個 idempotency_key 已經用過，而且內容不同"),
        None => Ok(None),
    };
    let find = || sqlx::query_as::<_, (String, String)>("SELECT round_id, body_hash FROM test_ai_reports WHERE system_id = ? AND idempotency_key = ?").bind(&system.id).bind(&key);
    if let Some(id) = before(find().fetch_optional(pool).await?)? {
        return Ok((id, false));
    }
    let (version, subject_hash) = (required("version", &r.version, 100)?, required("subject_hash", &r.subject_hash, 200)?);
    let source = rounds::Source { system, external_ref: text("external_ref", &r.external_ref, 200)?, key: key.clone(), body_hash: hash.clone(), subject_hash, ai: r.ai.clean()? };
    let new = rounds::NewRound { version, url: r.url.clone(), summary: r.summary.clone(), days: r.days, ..Default::default() };
    match rounds::create_from(pool, &r.project, &new, r.parent.as_deref(), Some(&source), system).await {
        Ok(id) => Ok((id, true)),
        // 同時送兩次：另一個先建立了。
        Err(e) => match before(find().fetch_optional(pool).await?)? {
            Some(id) => Ok((id, false)),
            None => Err(e),
        },
    }
}

async fn mine(c: &mut SqliteConnection, system: &Actor, id: &str) -> Result<(rounds::Round, Saved)> {
    let r = rounds::get(c, id).await?;
    let s = saved(c, id).await?.filter(|s| s.system_id == system.id).ok_or(Error::NotFound)?;
    Ok((r, s))
}

pub async fn project_of(pool: &SqlitePool, system: &Actor, id: &str) -> Result<String> {
    Ok(mine(&mut *pool.acquire().await?, system, id).await?.0.project_id)
}

/// 補上 AI 的截圖。同名的會取代。
pub async fn add_shot(pool: &SqlitePool, root: &Path, system: &Actor, id: &str, name: &str, bytes: Vec<u8>) -> Result<()> {
    let name = super::ai::shot_name(name)?;
    let check = |r: &rounds::Round, s: &Saved| -> Result<()> {
        if r.status != "preparing" {
            return conflict("測試已經開始或結束，不能再補截圖");
        }
        if !s.report().declared_shots().contains(name.as_str()) {
            return invalid(format!("checks 的 shots 沒有列出「{name}」"));
        }
        Ok(())
    };
    let (r, s) = mine(&mut *pool.acquire().await?, system, id).await?;
    check(&r, &s)?;
    let shot = shots::store(root, "ai", id, &name, bytes, system).await?;
    let saved = async {
        let mut tx = super::begin(pool).await?;
        let (r, s) = mine(&mut tx, system, id).await?;
        check(&r, &s)?;
        let old: Vec<String> = sqlx::query_scalar("SELECT id FROM test_files WHERE owner_id = ? AND name = ?").bind(id).bind(&name).fetch_all(&mut *tx).await?;
        sqlx::query("DELETE FROM test_files WHERE owner_id = ? AND name = ?").bind(id).bind(&name).execute(&mut *tx).await?;
        let (n, size): (i64, i64) = sqlx::query_as("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM test_files WHERE owner_id = ?").bind(id).fetch_one(&mut *tx).await?;
        if n >= MAX_SHOTS || size + shot.size > MAX_SHOT_BYTES {
            return invalid(format!("一輪的 AI 截圖最多 {MAX_SHOTS} 張、共 {} MB", MAX_SHOT_BYTES / 1024 / 1024));
        }
        shots::insert(&mut tx, &shot).await?;
        rounds::touch(&mut tx, id).await?;
        tx.commit().await?;
        Ok(old)
    }
    .await;
    match saved {
        Ok(old) => {
            for f in old {
                let _ = tokio::fs::remove_file(shots::path(root, &f)).await;
            }
            Ok(())
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(shots::path(root, &shot.id)).await;
            Err(e)
        }
    }
}

/// 只能取消自己建立、還沒開始測試的。
pub async fn cancel(pool: &SqlitePool, system: &Actor, id: &str, reason: &str) -> Result<()> {
    let (r, s) = mine(&mut *pool.acquire().await?, system, id).await?;
    if s.idempotency_key.is_none() {
        return conflict("這一輪是測試負責人建立的，請由負責人取消");
    }
    if r.status == "testing" {
        return conflict("測試已經開始，要由測試負責人決定是否取消");
    }
    rounds::cancel_if(pool, id, reason, Some("preparing"), system).await
}

/// 給外部流程看的狀態。結論分開回傳，不合併成一個「可以過」。
pub async fn status(pool: &SqlitePool, system: &Actor, id: &str) -> Result<Value> {
    let mut c = pool.acquire().await?;
    let (r, s) = mine(&mut c, system, id).await?;
    let list = rounds::items(&mut c, id).await?;
    let (ai, have) = (s.report(), pictures(&mut c, &s).await?);
    let mut missing: Vec<&str> = ai.declared_shots().into_iter().filter(|n| !have.contains_key(*n)).collect();
    missing.sort_unstable();
    let bound: HashSet<&String> = list.iter().filter_map(|i| i.defect_id.as_ref()).collect();
    let next: Option<String> = sqlx::query_scalar("SELECT id FROM test_rounds WHERE parent_id = ? AND status <> 'cancelled' ORDER BY no DESC LIMIT 1").bind(id).fetch_optional(&mut *c).await?;
    drop(c);
    let uncovered: Vec<Value> = list.iter().filter(|i| i.code == rounds::UNCOVERED).map(|i| json!({"refs": i.why.split(rounds::REFS).collect::<Vec<_>>(), "title": i.title})).collect();
    let found: Vec<Value> = defects::list(pool, &r.project_id)
        .await?
        .iter()
        .filter(|d| d.defect.round_id == id || bound.contains(&d.defect.id))
        .map(|v| {
            let d = &v.defect;
            json!({
                "id": d.id, "no": report::defect_no(d.no), "ext_id": d.ext_id, "title": d.title, "steps": d.steps, "expected": d.expected, "actual": d.actual, "status": d.status, "resolution": d.resolution, "reported_by": d.reported_by,
                "ready": v.submitted, "fix": d.fix, "files": v.files.iter().map(|f| json!({"id": f.id, "name": f.name, "mime": f.mime})).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(json!({
        "id": r.id, "no": r.no, "project": r.project_id, "status": r.status, "version": r.version, "subject_hash": r.subject_sha, "external_ref": s.external_ref, "parent": r.parent_id, "next_round": next,
        "deadline": r.deadline, "overdue": r.active() && r.deadline < super::now(), "opened_at": r.opened_at, "ended_at": r.ended_at, "decided_by": r.ended_by, "reason": r.reason,
        "counts": rounds::count(&list), "missing_shots": missing, "uncovered": uncovered, "defects": found,
    }))
}

/// 桌面版看的完整內容（含文字證據）。沒有 AI 結果時是 null。
pub async fn full(pool: &SqlitePool, id: &str) -> Result<Value> {
    let mut c = pool.acquire().await?;
    rounds::get(&mut c, id).await?;
    let Some(s) = saved(&mut c, id).await? else { return Ok(Value::Null) };
    let have = pictures(&mut c, &s).await?;
    Ok(json!({"system": s.system, "external_ref": s.external_ref, "report": s.report(), "files": have.values().map(|f| json!({"id": f.id, "name": f.name})).collect::<Vec<_>>()}))
}
