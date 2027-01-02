//! 匯入問題清單（格式見 `problems`）：保留對方的編號，之後匯入新的清單會更新同一筆。
//! 清單裡少掉的問題只列出來，要有人同意才結案。
use super::defects::{self, Defect};
use super::problems::{Advice, Triage, KINDS, SEVERITIES};
use super::{begin, conflict, invalid, log, new_id, now, required, shots, Actor, Content, Error, Result};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const MAX_PROBLEMS: usize = 1000;
/// 匯入的證據比人工回報的多。
const MAX_SHOTS: usize = 20;
const NOT_TESTED: &str = "本次未測";
/// 清單沒有實際結果時補的說明；再輸出時還原成沒有值。
pub(crate) const UNSEEN: &str = "（清單這次沒有測到";

/// 沒有值的欄位是 `null`，當成空字串。
fn nil<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> std::result::Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct List {
    format_version: i64,
    #[serde(deserialize_with = "nil")]
    edition: String,
    #[serde(deserialize_with = "nil")]
    run_id: String,
    #[serde(deserialize_with = "nil")]
    version: String,
    #[serde(deserialize_with = "nil")]
    report_at: String,
    problems: Vec<Problem>,
    #[serde(deserialize_with = "nil")]
    unregistered_failures: Vec<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Problem {
    #[serde(deserialize_with = "nil")]
    id: String,
    #[serde(deserialize_with = "nil")]
    state: String,
    #[serde(deserialize_with = "nil")]
    kind: String,
    #[serde(deserialize_with = "nil")]
    severity: String,
    #[serde(deserialize_with = "nil")]
    title: String,
    #[serde(deserialize_with = "nil")]
    advice: AdviceIn,
    #[serde(deserialize_with = "nil")]
    intermittent: bool,
    #[serde(deserialize_with = "nil")]
    first_seen: String,
    #[serde(deserialize_with = "nil")]
    first_version: String,
    #[serde(deserialize_with = "nil")]
    last_tested: String,
    #[serde(deserialize_with = "nil")]
    last_version: String,
    #[serde(deserialize_with = "nil")]
    tests: Vec<Test>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AdviceIn {
    #[serde(deserialize_with = "nil")]
    at: String,
    #[serde(deserialize_with = "nil")]
    how: String,
    #[serde(deserialize_with = "nil")]
    note: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Test {
    #[serde(deserialize_with = "nil")]
    id: String,
    #[serde(deserialize_with = "nil")]
    title: String,
    #[serde(deserialize_with = "nil")]
    role: String,
    #[serde(deserialize_with = "nil")]
    steps: Vec<String>,
    #[serde(deserialize_with = "nil")]
    expected: String,
    #[serde(deserialize_with = "nil")]
    actual: String,
    #[serde(deserialize_with = "nil")]
    untested_reason: String,
    #[serde(deserialize_with = "nil")]
    evidence: Vec<Evidence>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Evidence {
    #[serde(deserialize_with = "nil")]
    screenshot: String,
}

/// 清單上的原文，存在缺陷裡。再次匯入時用來分辨哪些是人改過的，再輸出時原樣還回去。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ext {
    pub id: String,
    /// 清單的來源（例如 UAT）；同一個來源的編號才算同一個問題。
    pub edition: String,
    /// 清單的產出時間。
    pub at: i64,
    pub state: String,
    pub kind: String,
    pub severity: String,
    pub first_seen: String,
    pub first_version: String,
    pub last_tested: String,
    pub last_version: String,
    pub intermittent: bool,
    pub test_id: String,
    pub test_title: String,
    /// 清單寫的沒測原因。
    pub untested: String,
    pub role: String,
    /// 清單給的嚴重度、分類與改法。
    pub triage: Triage,
    /// 目前這份清單附的截圖檔名。
    pub shots: Vec<String>,
}

pub(crate) fn time(s: &str) -> Option<i64> {
    let s = s.trim();
    let t = ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"].iter().find_map(|f| chrono::NaiveDateTime::parse_from_str(s, f).ok()).or_else(|| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))?;
    t.and_local_timezone(chrono::Local).earliest().map(|t| t.timestamp())
}

impl Ext {
    pub(crate) fn tested_at(&self) -> Option<i64> {
        time(&self.last_tested)
    }
    /// 這份清單有實際測到，而且問題還在。
    fn seen(&self) -> bool {
        self.state != NOT_TESTED
    }
}

fn code(list: &[(&str, &str)], v: &str, more: &[(&str, &str)]) -> String {
    let v = v.trim();
    list.iter().chain(more).find(|(c, l)| c.eq_ignore_ascii_case(v) || l.eq_ignore_ascii_case(v)).map_or(String::new(), |(c, _)| (*c).into())
}

/// 存檔與比對用的檔名：不同次測試的檔名常常一樣，帶上一層資料夾才分得出來。
fn shot_name(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    parts[parts.len().saturating_sub(2)..].join("_").chars().filter(|c| !c.is_control()).take(120).collect()
}

/// `(要存的內容, 實際看到, 原文, 截圖路徑)`
fn read(p: &Problem, edition: &str, at: i64) -> Result<(Content, String, Ext, Vec<String>)> {
    let many = p.tests.len() > 1;
    let join = |f: &dyn Fn(&Test) -> String| {
        p.tests.iter().filter_map(|t| Some(f(t)).filter(|s| !s.trim().is_empty()).map(|s| if many { format!("【{}】\n{s}", [t.id.as_str(), &t.title].join(" ").trim()) } else { s })).collect::<Vec<_>>().join("\n\n")
    };
    let or = |s: String, other: &str| if s.trim().is_empty() { other.to_string() } else { s };
    let steps = join(&|t| match t.steps.as_slice() {
        [one] => one.clone(),
        all => all.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect::<Vec<_>>().join("\n"),
    });
    let content = Content { title: required("標題", &p.title, 200)?, precondition: String::new(), steps: or(steps, &p.title), expected: or(join(&|t| t.expected.clone()), "（清單沒有寫）") }.clean()?;
    let why = join(&|t| t.untested_reason.clone());
    let actual = or(join(&|t| t.actual.clone()), &if why.is_empty() { "（清單沒有寫）".to_string() } else { format!("{UNSEEN}：{why}）") });
    let mut shots: Vec<String> = Vec::new();
    for e in p.tests.iter().flat_map(|t| &t.evidence).map(|e| e.screenshot.trim()).filter(|s| !s.is_empty()) {
        if shots.len() < MAX_SHOTS && !shots.iter().any(|s| s == e) {
            shots.push(e.into());
        }
    }
    let t = p.tests.first();
    let ext = Ext {
        id: required("編號", &p.id, 60)?,
        edition: edition.into(),
        at,
        state: p.state.trim().into(),
        kind: super::text("分類", &p.kind, 60)?,
        severity: super::text("嚴重度", &p.severity, 60)?,
        first_seen: p.first_seen.clone(),
        first_version: p.first_version.clone(),
        last_tested: p.last_tested.clone(),
        last_version: p.last_version.clone(),
        intermittent: p.intermittent,
        test_id: t.map(|t| t.id.clone()).unwrap_or_default(),
        test_title: t.map(|t| t.title.clone()).unwrap_or_default(),
        untested: why.clone(),
        role: t.map(|t| t.role.clone()).unwrap_or_default(),
        triage: Triage {
            severity: code(&SEVERITIES, &p.severity, &[("critical", "嚴重"), ("high", "高"), ("medium", "中"), ("low", "低")]),
            kind: code(&KINDS, &p.kind, &[]),
            advice: Advice { at: p.advice.at.trim().into(), how: p.advice.how.trim().into(), note: p.advice.note.trim().into() },
        },
        shots: shots.iter().map(|s| shot_name(s)).collect(),
    };
    Ok((content, super::required("實際看到", &actual, 4000)?, ext, shots))
}

/// 匯入後（或匯入前預覽）的結果。
#[derive(Debug, Default, Serialize)]
pub struct Outcome {
    pub edition: String,
    pub version: String,
    pub report_at: String,
    pub added: Vec<Line>,
    pub updated: Vec<Line>,
    /// 原本修好或結案了，清單說還在。
    pub reopened: Vec<Line>,
    /// 已經結案，而且沒有新的證據，不動。
    pub kept: Vec<Line>,
    /// 之前從同一個來源匯入、這份清單已經沒有的。
    pub missing: Vec<Line>,
    /// 清單裡沒有登記編號的失敗，不匯入。
    pub unregistered: usize,
    /// 還沒有的截圖。
    pub shots: Vec<Need>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub id: String,
    pub title: String,
    pub status: String,
}

#[derive(Debug, Serialize)]
pub struct Need {
    pub defect: String,
    /// 清單上寫的路徑。
    pub path: String,
    pub name: String,
}

pub(crate) fn parse(s: Option<String>) -> Option<Ext> {
    s.and_then(|s| serde_json::from_str(&s).ok())
}

/// 專案裡匯入的問題與清單原文。
pub async fn imported(pool: &SqlitePool, pid: &str) -> Result<HashMap<String, Ext>> {
    Ok(sqlx::query_as::<_, (String, Option<String>)>("SELECT id, ext FROM test_defects WHERE project_id = ? AND ext IS NOT NULL").bind(pid).fetch_all(pool).await?.into_iter().filter_map(|(id, e)| Some((id, parse(e)?))).collect())
}

/// 匯入一份清單。`dry`＝只看結果不寫入；`close`＝同意把清單裡已經沒有的結案。
pub async fn apply(pool: &SqlitePool, pid: &str, list: &List, close: bool, dry: bool, by: &Actor) -> Result<Outcome> {
    if list.format_version != 1 {
        return invalid("這不是支援的問題清單（需要 formatVersion 1）");
    }
    if list.problems.len() > MAX_PROBLEMS {
        return invalid(format!("一份清單最多 {MAX_PROBLEMS} 個問題"));
    }
    let edition = required("清單的來源（edition）", &list.edition, 100)?;
    let Some(at) = time(&list.report_at) else { return invalid("清單的產出時間（reportAt）讀不出來") };
    let mut tx = begin(pool).await?;
    if sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM test_rounds WHERE id = ?").bind(&list.run_id).fetch_one(&mut *tx).await? > 0 {
        return invalid("這份清單是從這個測試中心下載的，不用匯入");
    }
    let had: Vec<(Defect, Ext)> = {
        let rows: HashMap<String, Ext> = sqlx::query_as::<_, (String, Option<String>)>("SELECT id, ext FROM test_defects WHERE project_id = ? AND ext IS NOT NULL").bind(pid).fetch_all(&mut *tx).await?.into_iter().filter_map(|(id, e)| Some((id, parse(e)?))).collect();
        defects::all(&mut tx, pid).await?.into_iter().filter_map(|d| rows.get(&d.id).cloned().filter(|e| e.edition == edition).map(|e| (d, e))).collect()
    };
    if had.iter().any(|(_, e)| e.at > at) {
        return conflict("之前匯入過更新的清單，不能再匯入舊的");
    }
    // 正在人工重測的，結果由測試人員決定。
    let testing: HashSet<String> = sqlx::query_scalar("SELECT i.defect_id FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE r.project_id = ? AND r.status IN ('preparing','testing') AND i.defect_id IS NOT NULL AND i.result <> 'known'").bind(pid).fetch_all(&mut *tx).await?.into_iter().collect();
    let mut out = Outcome { edition: edition.clone(), version: list.version.clone(), report_at: list.report_at.clone(), unregistered: list.unregistered_failures.len(), ..Default::default() };
    let mut seen: HashSet<String> = HashSet::new();
    for (n, p) in list.problems.iter().enumerate() {
        let name = if p.id.trim().is_empty() { format!("第 {} 筆", n + 1) } else { p.id.trim().to_string() };
        let (content, actual, ext, paths) = read(p, &edition, at).map_err(|e| match e {
            Error::Invalid(m) => Error::Invalid(format!("{name}：{m}")),
            e => e,
        })?;
        if !seen.insert(ext.id.clone()) {
            return invalid(format!("清單裡有兩個 {name}"));
        }
        let line = |status: &str| Line { id: ext.id.clone(), title: content.title.clone(), status: status.into() };
        let id = match had.iter().find(|(_, e)| e.id == ext.id) {
            None => {
                let id = insert(&mut tx, pid, &content, &actual, &ext, by).await?;
                out.added.push(line("open"));
                id
            }
            Some((d, old)) => {
                let newer = |t: i64| ext.seen() && ext.tested_at().is_some_and(|at| at > t);
                let again = !testing.contains(&d.id)
                    && match d.status.as_str() {
                        // 不是問題、不修、誤報是人決定的，不因為清單還列著就翻案。
                        "closed" => matches!(d.resolution.as_deref(), Some("fixed" | "cannot_reproduce")) && newer(d.updated_at),
                        "retest" => newer(d.fix.as_ref().map_or(d.updated_at, |f| f.at)),
                        _ => false,
                    };
                if d.status == "closed" && !again {
                    out.kept.push(line("closed"));
                    continue;
                }
                update(&mut tx, d, old, &content, &actual, &ext).await?;
                if again {
                    sqlx::query("UPDATE test_defects SET status = 'open', resolution = NULL, handler = NULL, card_id = NULL WHERE id = ?").bind(&d.id).execute(&mut *tx).await?;
                    log(&mut tx, "defect", &d.id, by, "reopen", &format!("{} 的問題清單：{actual}", ext.last_version)).await?;
                    out.reopened.push(line("open"));
                } else {
                    out.updated.push(line(&d.status));
                }
                d.id.clone()
            }
        };
        let have: HashSet<String> = shots::of_owner(&mut tx, &id).await?.into_iter().map(|s| s.name).collect();
        out.shots.extend(paths.into_iter().map(|path| Need { defect: id.clone(), name: shot_name(&path), path }).filter(|n| !have.contains(&n.name)));
    }
    for (d, e) in had.iter().filter(|(d, e)| d.status != "closed" && !seen.contains(&e.id) && !testing.contains(&d.id)) {
        out.missing.push(Line { id: e.id.clone(), title: d.title.clone(), status: d.status.clone() });
        if close {
            sqlx::query("UPDATE test_defects SET status = 'closed', resolution = 'fixed', proposal = NULL, updated_at = ? WHERE id = ?").bind(now()).bind(&d.id).execute(&mut *tx).await?;
            log(&mut tx, "defect", &d.id, by, "closed", &format!("{} 的問題清單已經沒有這一項", list.version)).await?;
        }
    }
    if !dry {
        tx.commit().await?;
    }
    Ok(out)
}

async fn insert(c: &mut SqliteConnection, pid: &str, k: &Content, actual: &str, ext: &Ext, by: &Actor) -> Result<String> {
    let id = new_id();
    // 沒有對應的輪次：round_id 是空字串。
    sqlx::query(
        "INSERT INTO test_defects(id, project_id, no, round_id, title, steps, expected, actual, reported_by, created_at, updated_at, ext, ext_id, severity, kind, advice)
         VALUES (?1,?2,(SELECT COALESCE(MAX(no),0)+1 FROM test_defects WHERE project_id = ?2),'',?3,?4,?5,?6,?7,?8,?8,?9,?10,?11,?12,?13)",
    )
    .bind(&id)
    .bind(pid)
    .bind(&k.title)
    .bind(&k.steps)
    .bind(&k.expected)
    .bind(actual)
    .bind(format!("{} 問題清單", ext.edition))
    .bind(now())
    .bind(serde_json::to_string(ext).unwrap_or_default())
    .bind(&ext.id)
    .bind(&ext.triage.severity)
    .bind(&ext.triage.kind)
    .bind(serde_json::to_string(&ext.triage.advice).unwrap_or_default())
    .execute(&mut *c)
    .await?;
    log(c, "defect", &id, by, "import", &format!("{} {}", ext.last_version, ext.id)).await?;
    Ok(id)
}

/// 更新成新清單的內容；嚴重度、分類、改法有人改過的就不蓋掉。
async fn update(c: &mut SqliteConnection, d: &Defect, old: &Ext, k: &Content, actual: &str, ext: &Ext) -> Result<()> {
    let now_t = super::problems::triage_in(c, &d.id).await?;
    let pick = |mine: &String, was: &String, new: &String| if mine == was { new.clone() } else { mine.clone() };
    let advice = if now_t.advice == old.triage.advice { &ext.triage.advice } else { &now_t.advice };
    // 這次沒有測到：留著上次看到的。
    let (actual, shots) = if ext.seen() { (actual, &ext.shots) } else { (d.actual.as_str(), &old.shots) };
    let keep = Ext { shots: shots.clone(), ..ext.clone() };
    sqlx::query("UPDATE test_defects SET title = ?, steps = ?, expected = ?, actual = ?, severity = ?, kind = ?, advice = ?, ext = ?, updated_at = ? WHERE id = ?")
        .bind(&k.title)
        .bind(&k.steps)
        .bind(&k.expected)
        .bind(actual)
        .bind(pick(&now_t.severity, &old.triage.severity, &ext.triage.severity))
        .bind(pick(&now_t.kind, &old.triage.kind, &ext.triage.kind))
        .bind(serde_json::to_string(advice).unwrap_or_default())
        .bind(serde_json::to_string(&keep).unwrap_or_default())
        .bind(now())
        .bind(&d.id)
        .execute(c)
        .await?;
    Ok(())
}

/// 補上清單的截圖；同時清掉前一份清單留下的。
pub async fn add_shot(pool: &SqlitePool, root: &Path, id: &str, name: &str, bytes: Vec<u8>, by: &Actor) -> Result<()> {
    let ext = || async { Ok::<_, Error>(parse(sqlx::query_scalar("SELECT ext FROM test_defects WHERE id = ?").bind(id).fetch_optional(pool).await?.ok_or(Error::NotFound)?)) };
    if !ext().await?.is_some_and(|e| e.shots.iter().any(|s| s == name)) {
        return invalid("這張截圖不在匯入的清單裡");
    }
    let shot = shots::store(root, "defect", id, name, bytes, by).await?;
    let saved = async {
        let mut tx = begin(pool).await?;
        let list = parse(sqlx::query_scalar("SELECT ext FROM test_defects WHERE id = ?").bind(id).fetch_one(&mut *tx).await?).map(|e| e.shots).unwrap_or_default();
        let mut gone = Vec::new();
        for s in shots::of_owner(&mut tx, id).await? {
            if s.name == name || !list.contains(&s.name) {
                sqlx::query("DELETE FROM test_files WHERE id = ?").bind(&s.id).execute(&mut *tx).await?;
                gone.push(s.id);
            }
        }
        shots::insert(&mut tx, &shot).await?;
        super::tracker::touch(&mut tx, id).await?;
        tx.commit().await?;
        Ok(gone)
    };
    match saved.await {
        Ok(gone) => {
            for g in gone {
                let _ = tokio::fs::remove_file(shots::path(root, &g)).await;
            }
            Ok(())
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(shots::path(root, &shot.id)).await;
            Err(e)
        }
    }
}
