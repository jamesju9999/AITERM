//! 問題清單：給其他組員與系統的交接檔，格式沿用團隊現有的 JSON（`formatVersion` 1），多的欄位只增加不改名。
//! 也管嚴重度、分類與建議改法；這些只給工程師看，不放進 `Defect`（測試網頁也會拿到它）。
use super::defects::{self, Defect};
use super::report::{defect_no, dl, esc, CSS};
use super::rounds::{self, Item, Round};
use super::{begin, conflict, coverage, import, invalid, log, text, Actor, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::fmt::Write;

pub const SEVERITIES: [(&str, &str); 4] = [("critical", "Critical"), ("high", "High"), ("medium", "Medium"), ("low", "Low")];
pub const KINDS: [(&str, &str); 5] = [("ui", "UI 畫面"), ("api", "API 後端"), ("db", "資料庫資料"), ("script", "過版腳本與設定"), ("other", "其他")];
const STATES: [&str; 4] = ["新問題", "再次發生", "仍存在", "本次未測"];
const NO_SEVERITY: &str = "未評估";
const NO_KIND: &str = "未分類";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Advice {
    /// 程式位置。
    pub at: String,
    pub how: String,
    /// 修改前要先確認的事。
    pub note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Triage {
    pub severity: String,
    pub kind: String,
    pub advice: Advice,
}

fn label(list: &[(&'static str, &'static str)], code: &str) -> Option<&'static str> {
    list.iter().find(|(c, _)| *c == code).map(|(_, l)| *l)
}

type Row = (String, String, String, Option<String>);
const TRIAGE: &str = "SELECT id, severity, kind, advice FROM test_defects WHERE ";

fn triage_of((id, severity, kind, advice): Row) -> (String, Triage) {
    (id, Triage { severity, kind, advice: advice.and_then(|a| serde_json::from_str(&a).ok()).unwrap_or_default() })
}

/// 專案裡每個缺陷的嚴重度、分類與建議改法。
pub async fn triages(pool: &SqlitePool, pid: &str) -> Result<HashMap<String, Triage>> {
    Ok(sqlx::query_as::<_, Row>(&format!("{TRIAGE}project_id = ?")).bind(pid).fetch_all(pool).await?.into_iter().map(triage_of).collect())
}

pub async fn triage(pool: &SqlitePool, id: &str) -> Result<Triage> {
    Ok(triage_of(sqlx::query_as::<_, Row>(&format!("{TRIAGE}id = ?")).bind(id).fetch_optional(pool).await?.ok_or(Error::NotFound)?).1)
}

pub(crate) async fn triage_in(c: &mut sqlx::SqliteConnection, id: &str) -> Result<Triage> {
    Ok(triage_of(sqlx::query_as::<_, Row>(&format!("{TRIAGE}id = ?")).bind(id).fetch_optional(c).await?.ok_or(Error::NotFound)?).1)
}

/// 匯入的：沒有人改過就用清單的原文（例如「友善度 高」）。
fn original(code: &str, was: Option<(&str, &str)>, list: &[(&'static str, &'static str)], none: &str) -> String {
    match was {
        Some((c, raw)) if c == code && !raw.is_empty() => raw.into(),
        _ => label(list, code).unwrap_or(none).into(),
    }
}

pub async fn save_triage(pool: &SqlitePool, id: &str, t: &Triage, by: &Actor) -> Result<()> {
    for (list, code, name) in [(&SEVERITIES[..], &t.severity, "嚴重度"), (&KINDS[..], &t.kind, "分類")] {
        if !code.is_empty() && label(list, code).is_none() {
            return invalid(format!("「{name}」的值不正確"));
        }
    }
    let a = Advice { at: text("程式位置", &t.advice.at, 500)?, how: text("建議改法", &t.advice.how, 4000)?, note: text("修改前注意", &t.advice.note, 2000)? };
    let mut tx = begin(pool).await?;
    if defects::get(&mut tx, id).await?.status == "closed" {
        return conflict("已經結案，不能再修改");
    }
    sqlx::query("UPDATE test_defects SET severity = ?, kind = ?, advice = ? WHERE id = ?").bind(&t.severity).bind(&t.kind).bind(serde_json::to_string(&a).unwrap_or_default()).bind(id).execute(&mut *tx).await?;
    // 歷程測試人員也看得到，不寫內容。
    log(&mut tx, "defect", id, by, "triage", "").await?;
    tx.commit().await?;
    Ok(())
}

fn time(t: Option<i64>) -> Option<String> {
    t.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
}

fn progress(d: &Defect) -> &'static str {
    match d.status.as_str() {
        "open" | "fixing" if d.proposal.is_some() => "等負責人決定",
        "open" => "待修正",
        "fixing" => "修正中",
        "retest" => "待重測",
        "on_hold" => "暫緩",
        "deferred" => "延後",
        "wont_fix" => "不修（等放行）",
        _ => "已結案",
    }
}

fn resolution(r: &str) -> &'static str {
    match r {
        "fixed" => "已修正",
        "cannot_reproduce" => "無法重現",
        "not_a_bug" => "不是問題",
        "wont_fix" => "不修",
        "dismissed" => "誤報",
        _ => "已結案",
    }
}

/// 一行一步；已經編號的去掉編號，讀的人會自己編。
fn steps(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| {
        let rest = l.trim_start_matches(|c: char| c.is_ascii_digit());
        match rest.strip_prefix(['.', '、', ')']) {
            // 「1.5 倍」不是編號。
            Some(r) if rest.len() < l.len() && !r.starts_with(|c: char| c.is_ascii_digit()) => r.trim().to_string(),
            _ => l.to_string(),
        }
    }).collect()
}

/// 截圖：`(id, ZIP 裡的路徑)`。
pub type Images = Vec<(String, String)>;

/// 專案目前沒解決的問題。只算已經送出結果的輪次，還在測的不列。
pub async fn collect(pool: &SqlitePool, pid: &str, project: &str, at: i64) -> Result<(Value, Images)> {
    let views = defects::list(pool, pid).await?;
    let triage = triages(pool, pid).await?;
    let first: HashMap<String, String> = sqlx::query_as::<_, (String, String)>("SELECT id, COALESCE(first_round, round_id) FROM test_defects WHERE project_id = ?").bind(pid).fetch_all(pool).await?.into_iter().collect();
    let all: Vec<Round> = rounds::list(pool, pid).await?.into_iter().map(|s| s.round).collect();
    let imported = import::imported(pool, pid).await?;
    let no = |d: &Defect| d.ext_id.clone().unwrap_or_else(|| defect_no(d.no));
    let last = all.iter().filter(|r| !r.active() && r.status != "cancelled").max_by_key(|r| r.no);
    if last.is_none() && imported.is_empty() {
        return invalid("還沒有送出過測試結果，沒有問題清單可以下載");
    }
    let (last_id, ended) = last.map_or(("", 0), |r| (r.id.as_str(), r.ended_at.unwrap_or(0)));
    let version = |id: &str| all.iter().find(|r| r.id == id).map_or("", |r| r.version.as_str());
    let mut c = pool.acquire().await?;
    let known: Vec<Item> = rounds::items(&mut c, last_id).await?;
    let (mut images, mut problems, mut resolved): (Images, Vec<Value>, Vec<Value>) = Default::default();
    // `list` 是新的在前，交接時照編號看比較順。
    for v in views.iter().rev().filter(|v| v.submitted) {
        let d = &v.defect;
        if d.status == "closed" {
            resolved.push(json!({"id": no(d), "title": d.title, "result": resolution(d.resolution.as_deref().unwrap_or("")), "version": d.fix.as_ref().map(|f| &f.version).filter(|v| !v.is_empty()), "closedAt": time(Some(d.updated_at))}));
            continue;
        }
        let t = triage.get(&d.id).cloned().unwrap_or_default();
        let item = match &d.item_id {
            Some(i) => sqlx::query_as::<_, Item>("SELECT * FROM test_items WHERE id = ?").bind(i).fetch_optional(&mut *c).await?,
            None => None,
        };
        let case = match &d.case_id {
            Some(id) => sqlx::query_scalar::<_, i64>("SELECT no FROM test_cases WHERE id = ?").bind(id).fetch_optional(&mut *c).await?,
            None => None,
        };
        let ext = imported.get(&d.id);
        let judged = item.as_ref().and_then(|i| i.judged_at);
        // 匯入的清單比最近一次人工測試新，就以清單為準。
        let from_list = ext.filter(|e| e.tested_at().unwrap_or(0) > judged.unwrap_or(0));
        let tested = match from_list {
            Some(e) => e.state != "本次未測" && e.at > ended,
            None => d.round_id == last_id,
        };
        let first_round = first.get(&d.id).map_or(d.round_id.as_str(), String::as_str);
        let state = match (tested, first_round == last_id, d.previous_id.is_some()) {
            (false, ..) => "本次未測",
            (true, true, true) => "再次發生",
            (true, true, false) => "新問題",
            (true, false, _) => "仍存在",
        };
        let state = from_list.filter(|_| tested).map_or(state, |e| e.state.as_str());
        let why = (!tested).then(|| if known.iter().any(|i| i.result == "known" && i.defect_id.as_ref() == Some(&d.id)) { "這一輪列為已知問題，沒有重測；實際結果是上次測到的" } else { "這一輪沒有測這一項；實際結果是上次測到的" });
        let untested = ext.filter(|e| !tested && !e.untested.is_empty()).map(|e| e.untested.as_str());
        let last_tested = item.as_ref().and_then(|i| i.judged_at).unwrap_or(d.created_at);
        let last_tested = from_list.and_then(|e| e.tested_at()).unwrap_or(last_tested);
        let first_version = ext.map_or_else(|| version(first_round), |e| e.first_version.as_str());
        let first_seen = ext.map(|e| e.first_seen.clone()).filter(|s| !s.is_empty()).or_else(|| time(Some(d.created_at)).map(|t| t[..10].to_string()));
        let (severity, kind) = (original(&t.severity, ext.map(|e| (e.triage.severity.as_str(), e.severity.as_str())), &SEVERITIES, NO_SEVERITY), original(&t.kind, ext.map(|e| (e.triage.kind.as_str(), e.kind.as_str())), &KINDS, NO_KIND));
        // 編號可能是別的系統給的，不能直接當檔名。
        let file: String = no(d).chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
        let evidence: Vec<Value> = v.files.iter().map(|f| {
            let path = match images.iter().find(|(id, _)| *id == f.id) {
                Some((_, p)) => p.clone(),
                None => {
                    let p = format!("images/{}_{:02}.{}", file, images.iter().filter(|(_, p)| p.starts_with(&format!("images/{}_", file))).count() + 1, if f.mime == "image/png" { "png" } else { "jpg" });
                    images.push((f.id.clone(), p.clone()));
                    p
                }
            };
            json!({"caption": f.name, "screenshot": path, "raw": null})
        }).collect();
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        problems.push(json!({
            "id": no(d), "state": state, "kind": kind, "severity": severity, "title": d.title,
            "advice": (t.advice != Advice::default()).then(|| json!({"at": some(&t.advice.at), "how": some(&t.advice.how), "note": some(&t.advice.note)})),
            "intermittent": ext.is_some_and(|e| e.intermittent), "notReproduced": d.status == "retest" && d.fix.as_ref().is_some_and(|f| f.result == "cannot_reproduce"),
            "firstSeen": first_seen, "firstVersion": first_version, "lastTested": time(Some(last_tested)), "lastVersion": from_list.map_or_else(|| version(&d.round_id), |e| e.last_version.as_str()),
            "tests": [{
                "id": ext.map(|e| e.test_id.clone()).filter(|i| !i.is_empty()).unwrap_or_else(|| case.map_or_else(|| defect_no(d.no), coverage::case_no)), "title": ext.map(|e| e.test_title.as_str()).filter(|t| !t.is_empty()).unwrap_or(&d.title), "status": if tested { "失敗" } else { "未測" }, "role": ext.and_then(|e| some(&e.role)), "precondition": item.as_ref().and_then(|i| some(&i.precondition)),
                "steps": steps(&d.steps), "expected": d.expected, "actual": Some(&d.actual).filter(|a| !a.starts_with(import::UNSEEN)), "untestedReason": untested.or(why), "testedAt": tested.then(|| time(Some(last_tested))).flatten(), "evidence": evidence,
            }],
            // 以下是原本格式沒有的。
            "source": if ext.is_some() { format!("匯入（{}）", d.reported_by) } else if item.as_ref().is_some_and(|i| i.ai_value()["status"] == "fail") { "AI 測試，人工確認".into() } else { "人工測試".into() },
            "progress": progress(d), "handler": d.handler.as_ref().filter(|_| d.status == "fixing"), "reportedBy": d.reported_by,
            "lastFix": d.fix.as_ref().map(|f| json!({"result": resolution(&f.result), "reason": f.reason, "version": some(&f.version), "tests": some(&f.tests), "impact": some(&f.impact)})),
            "hold": matches!(d.status.as_str(), "on_hold" | "deferred" | "wont_fix").then(|| json!({"reason": d.reason, "waitFor": some(&d.wait_for), "nextCheck": some(&d.next_check), "targetVersion": some(&d.target_version)})),
        }));
    }
    // 原文不在固定名單裡的（例如「友善度 高」）排在後面。
    let count = |key: &str, names: Vec<&str>| -> Value {
        let mut names: Vec<String> = names.into_iter().map(str::to_string).collect();
        for p in &problems {
            if let Some(n) = p[key].as_str().filter(|n| !names.iter().any(|x| x == n)) {
                names.push(n.into());
            }
        }
        names.into_iter().map(|n| { let found = problems.iter().filter(|p| p[key] == n.as_str()).count(); (n, json!(found)) }).collect::<serde_json::Map<_, _>>().into()
    };
    let summary = json!({
        "problems": problems.len(), "byState": count("state", STATES.to_vec()), "byKind": count("kind", KINDS.iter().map(|k| k.1).chain([NO_KIND]).collect()),
        "bySeverity": count("severity", SEVERITIES.iter().map(|k| k.1).chain([NO_SEVERITY]).collect()), "unregisteredFailures": 0,
    });
    let v = json!({
        "formatVersion": 1, "edition": project, "runId": last.map(|r| &r.id), "version": last.map(|r| r.version.as_str()).or_else(|| imported.values().max_by_key(|e| e.at).map(|e| e.last_version.as_str())), "startedAt": last.and_then(|r| time(r.opened_at)), "endedAt": last.and_then(|r| time(r.ended_at)), "reportAt": time(Some(at)), "origin": "AITerm 測試中心",
        "summary": summary, "problems": problems, "unregisteredFailures": [], "resolved": resolved,
    });
    Ok((v, images))
}

/// 下載時的檔名（不含副檔名）。
pub fn file_name(v: &Value) -> String {
    let clean = |s: &str| s.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).take(60).collect::<String>();
    let at: String = v["reportAt"].as_str().unwrap_or("").replace(' ', "_").chars().filter(|c| c.is_ascii_digit() || *c == '_').collect();
    format!("{}_問題清單_{at}", clean(v["edition"].as_str().unwrap_or("")))
}

/// 給人看的版本。`image` 回傳圖片的網址（ZIP 用相對路徑，單一檔案用內嵌）；`None`＝檔案不見了。
pub fn html(v: &Value, image: &dyn Fn(&str) -> Option<String>) -> String {
    let s = |v: &Value| esc(v.as_str().unwrap_or(""));
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let title = format!("{} 問題清單", s(&v["edition"]));
    let mut h = format!(
        "<!doctype html><html lang=\"zh-Hant\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: 'self' file:; style-src 'unsafe-inline'\"><title>{title}</title><style>{CSS}</style></head><body><h1>{title}</h1><div class=muted>版本 {}　測試時間 {} ～ {}　產出時間 {}</div>",
        s(&v["version"]), s(&v["startedAt"]), s(&v["endedAt"]), s(&v["reportAt"]),
    );
    let problems = list(&v["problems"]);
    let _ = write!(h, "<h2>統計</h2><p>沒有解決的問題共 {} 個。</p>", problems.len());
    for (key, name) in [("byState", "狀態"), ("byKind", "分類"), ("bySeverity", "嚴重度")] {
        let on: Vec<(String, u64)> = v["summary"][key].as_object().into_iter().flatten().filter_map(|(k, n)| n.as_u64().filter(|n| *n > 0).map(|n| (k.clone(), n))).collect();
        if !on.is_empty() {
            let _ = write!(h, "<p>{name}：{}</p>", on.iter().map(|(k, n)| format!("{} {n}", esc(k))).collect::<Vec<_>>().join("、"));
        }
    }
    if !problems.is_empty() {
        let rows: String = problems.iter().map(|p| format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", s(&p["id"]), s(&p["title"]), s(&p["severity"]), s(&p["kind"]), s(&p["state"]), s(&p["progress"]))).collect();
        let _ = write!(h, "<h2>總表</h2><table><tr><th>編號</th><th>問題</th><th>嚴重度</th><th>分類</th><th>狀態</th><th>進度</th></tr>{rows}</table><h2>明細</h2>");
    }
    for p in &problems {
        let t = &p["tests"][0];
        let steps = list(&t["steps"]).iter().enumerate().map(|(i, x)| format!("{}. {}", i + 1, s(x))).collect::<Vec<_>>().join("\n");
        let (a, f, k) = (&p["advice"], &p["lastFix"], &p["hold"]);
        let fix = [s(&f["result"]), s(&f["version"]), s(&f["reason"])].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("　");
        let hold = [("", s(&k["reason"])), ("等 ", s(&k["waitFor"])), ("下次檢查 ", s(&k["nextCheck"])), ("預計 ", s(&k["targetVersion"]))].into_iter().filter(|x| !x.1.is_empty()).map(|(n, x)| format!("{n}{x}")).collect::<Vec<_>>().join("　");
        let pics: String = list(&t["evidence"]).iter().map(|e| match image(e["screenshot"].as_str().unwrap_or("")) {
            Some(src) => format!("<img alt=\"{}\" src=\"{}\">", s(&e["caption"]), esc(&src)),
            None => format!("<p class=muted>截圖遺失：{}</p>", s(&e["caption"])),
        }).collect();
        let _ = write!(h, "<div class=it id=\"{0}\"><h3><span class=\"tag bad\">{1}</span>{0} {2}</h3>{3}{pics}</div>", s(&p["id"]), s(&p["state"]), s(&p["title"]), dl(&[
            ("嚴重度", s(&p["severity"])), ("分類", s(&p["kind"])), ("進度", s(&p["progress"])), ("處理人", s(&p["handler"])), ("來源", s(&p["source"])), ("前置條件", s(&t["precondition"])), ("操作", steps), ("應該看到", s(&t["expected"])), ("實際看到", s(&t["actual"])),
            ("沒測的原因", s(&t["untestedReason"])), ("程式位置", s(&a["at"])), ("建議改法", s(&a["how"])), ("修改前注意", s(&a["note"])), ("上次修正", fix), ("暫緩說明", hold),
            ("首次發現", format!("{} {}", s(&p["firstSeen"]), s(&p["firstVersion"]))), ("最近測試", format!("{} {}", s(&p["lastTested"]), s(&p["lastVersion"]))),
        ]));
    }
    let done = list(&v["resolved"]);
    if !done.is_empty() {
        let rows: String = done.iter().map(|p| format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", s(&p["id"]), s(&p["title"]), s(&p["result"]), s(&p["version"]), s(&p["closedAt"]))).collect();
        let _ = write!(h, "<h2>已結案</h2><table><tr><th>編號</th><th>問題</th><th>結果</th><th>修正版本</th><th>結案時間</th></tr>{rows}</table>");
    }
    h.push_str("<footer>由 AITerm 測試中心產生。內容可能包含程式位置與尚未修正的問題，只供內部使用。</footer></body></html>");
    h
}
