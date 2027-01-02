//! 測試報告：JSON 是唯一的內容來源，HTML、PDF 都由它產生。
use super::defects::{self, Defect};
use super::rounds::{self, Item};
use super::{external, shots, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::BTreeSet;
use std::fmt::Write;
use std::io::Write as _;

pub const SCHEMA_VERSION: i64 = 1;

pub fn defect_no(no: i64) -> String {
    format!("D-{no:03}")
}

fn shot_json(s: &shots::Shot) -> Value {
    json!({"id": s.id, "name": s.name, "mime": s.mime, "size": s.size, "sha256": s.sha256})
}

fn known(d: &Defect, now: i64) -> Value {
    json!({
        "no": d.label(), "title": d.title, "actual": d.actual, "status": d.status, "reason": d.reason, "wait_for": d.wait_for, "next_check": d.next_check, "target_version": d.target_version,
        "reported_at": d.created_at, "open_days": (now - d.created_at).max(0) / 86_400,
    })
}

/// 收集一輪的內容。只放 `digest`，不放產生時間：同一份內容永遠一樣。
pub(crate) async fn collect(c: &mut SqliteConnection, id: &str, project: &str, team: &str) -> Result<Value> {
    let r = rounds::get(c, id).await?;
    let list = rounds::items(c, id).await?;
    let at = r.ended_at.unwrap_or_else(super::now);
    let (mut items, mut retested, mut people) = (Vec::new(), Vec::new(), BTreeSet::new());
    for i in &list {
        if !i.carried {
            people.extend(i.judged_by.clone());
        }
        let bound = match &i.defect_id {
            Some(d) => Some(defects::get(c, d).await?),
            None => None,
        };
        if let Some(d) = bound.as_ref().filter(|d| d.fix.is_some() && i.result != "known") {
            retested.push(json!({"no": d.label(), "title": d.title, "fix": d.fix, "outcome": i.result}));
        }
        items.push(item_json(i, bound.as_ref(), shots::of_owner(c, &i.id).await?));
    }
    let mut found = Vec::new();
    for d in defects::of_round(c, id).await? {
        let mut files = shots::of_owner(c, &d.id).await?;
        if let Some(i) = &d.item_id {
            files.extend(shots::of_owner(c, i).await?);
        }
        people.insert(d.reported_by.clone());
        found.push(json!({
            "no": d.label(), "title": d.title, "steps": d.steps, "expected": d.expected, "actual": d.actual, "status": d.status, "resolution": d.resolution, "reported_by": d.reported_by,
            "in_list": d.item_id.is_some(), "files": files.iter().map(shot_json).collect::<Vec<_>>(),
        }));
    }
    let left: Vec<Value> = defects::unresolved(c, &r.project_id).await?.iter().filter(|d| d.round_id != id && !list.iter().any(|i| i.result != "known" && i.defect_id.as_ref() == Some(&d.id))).map(|d| known(d, at)).collect();
    // AI 說通過、人測不通過的：看得出 AI 的結果準不準。
    let missed: Vec<&str> = list.iter().filter(|i| !i.carried && i.result == "fail" && i.ai_value()["status"] == "pass").map(|i| i.title.as_str()).collect();
    // 失敗訊息是程式輸出，這份報告測試人員也會下載，只留測試名稱。
    let ai = external::saved(c, id).await?.map(|s| {
        let r = s.report();
        let suites: Vec<Value> = r.suites.iter().map(|s| json!({"name": s.name, "passed": s.passed, "failed": s.failed, "skipped": s.skipped, "failures": s.failures.iter().map(|f| &f.name).collect::<Vec<_>>()})).collect();
        let checks: Vec<Value> = r.checks.iter().map(|c| json!({"title": c.title, "steps": c.steps, "expected": c.expected, "actual": c.actual, "status": c.status, "reason": c.reason, "covers": c.covers})).collect();
        json!({"system": s.system, "external_ref": s.external_ref, "confirmed_by": r.confirmed_by, "checks": checks, "suites": suites, "untested": r.untested, "missed": missed})
    });
    Ok(seal(json!({
        "schema_version": SCHEMA_VERSION, "project": project, "team": team, "complete": !r.active(), "conclusion": r.status,
        "round": {"id": r.id, "no": r.no, "source": r.source, "version": r.version, "subject_sha": r.subject_sha, "url": r.url, "summary": r.summary,
            "created_by": r.created_by, "opened_at": r.opened_at, "deadline": r.deadline, "ended_at": r.ended_at, "ended_by": r.ended_by, "reason": r.reason},
        "release": null, "testers": people, "counts": rounds::count(&list), "ai": ai, "items": items, "defects": found, "retested": retested, "known_issues": left,
    })))
}

fn item_json(i: &Item, bound: Option<&Defect>, files: Vec<shots::Shot>) -> Value {
    json!({
        "title": i.title, "precondition": i.precondition, "steps": i.steps, "expected": i.expected, "result": i.result, "actual": i.actual, "assignee": i.assignee, "judged_by": i.judged_by, "judged_at": i.judged_at,
        "level": i.level, "code": i.code, "why": i.why, "skip_by": i.skip_by, "skip_reason": i.skip_reason, "skip_ok_by": i.skip_ok_by,
        "carried": i.carried, "added_late": i.added_late, "added_by": i.added_by, "defect": bound.map(|d| d.label()), "files": files.iter().map(shot_json).collect::<Vec<_>>(),
    })
}

fn seal(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.remove("digest");
    }
    let digest: String = Sha256::digest(v.to_string().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    v["digest"] = digest.into();
    v
}

/// 在送出時的內容上加註強制放行。原本的結論保留在 `submitted_conclusion`。
pub(crate) fn with_release(mut v: Value, reason: &str, impact: &str, by: &str, at: i64) -> Value {
    v["submitted_conclusion"] = v["conclusion"].clone();
    v["conclusion"] = "released".into();
    v["release"] = json!({"reason": reason, "impact": impact, "by": by, "at": at});
    seal(v)
}

/// 拿掉不能送到外部的問題（`hidden`＝D-xxx），連同它的測試項目與截圖；只留下有幾個沒有列出。
pub(crate) fn without(mut v: Value, hidden: &BTreeSet<String>) -> Value {
    // 匯入的問題寫成「對方的編號（D-xxx）」。
    let hit = |x: &Value| x.as_str().is_some_and(|l| hidden.contains(l.strip_suffix('）').and_then(|l| l.rsplit('（').next()).unwrap_or(l)));
    let mut gone = BTreeSet::new();
    // AI 的結果也會提到同一項。
    let titles: Vec<Value> = v["items"].as_array().into_iter().flatten().filter(|i| hit(&i["defect"])).map(|i| i["title"].clone()).collect();
    if let Some(a) = v.pointer_mut("/ai/missed").and_then(Value::as_array_mut) {
        a.retain(|t| !titles.contains(t));
    }
    if let Some(a) = v.pointer_mut("/ai/checks").and_then(Value::as_array_mut) {
        a.retain(|c| !titles.contains(&c["title"]));
    }
    for (list, key) in [("items", "defect"), ("defects", "no"), ("retested", "no"), ("known_issues", "no")] {
        if let Some(a) = v.get_mut(list).and_then(Value::as_array_mut) {
            a.retain(|x| {
                let out = hit(&x[key]);
                if out {
                    gone.insert(x[key].to_string());
                }
                !out
            });
        }
    }
    if gone.is_empty() {
        return v;
    }
    v["withheld"] = gone.len().into();
    seal(v)
}

/// 已送出的用當時存下的內容；還在進行的現場收集，並標示未完成。
pub async fn load(pool: &SqlitePool, id: &str, project: &str) -> Result<Value> {
    let r = rounds::find(pool, id).await?;
    let saved: Option<String> = sqlx::query_scalar("SELECT report FROM test_rounds WHERE id = ?").bind(id).fetch_one(pool).await?;
    if let Some(v) = saved.and_then(|s| serde_json::from_str(&s).ok()) {
        return Ok(v);
    }
    let team = super::people::team_name(pool, &r.project_id).await?;
    collect(&mut *pool.acquire().await?, id, project, &team).await
}

/// 報告用到的截圖：`(id, mime, 放進 ZIP 的檔名)`。
pub fn files(v: &Value) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = Vec::new();
    for list in [&v["items"], &v["defects"]] {
        for f in list.as_array().into_iter().flatten().flat_map(|x| x["files"].as_array().into_iter().flatten()) {
            let (id, mime) = (f["id"].as_str().unwrap_or(""), f["mime"].as_str().unwrap_or(""));
            if !id.is_empty() && !out.iter().any(|o| o.0 == id) {
                let n = out.len() + 1;
                out.push((id.into(), mime.into(), format!("images/{n:03}.{}", if mime == "image/png" { "png" } else { "jpg" })));
            }
        }
    }
    out
}

/// 下載時的檔名（不含副檔名）。
pub fn file_name(v: &Value) -> String {
    let raw = format!("{}-{}-{}", v["project"].as_str().unwrap_or(""), v["round"]["version"].as_str().unwrap_or(""), v["round"]["no"]);
    let clean: String = raw.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).take(80).collect();
    format!("test-report-{clean}")
}

pub fn zip(entries: Vec<(String, Vec<u8>)>) -> std::io::Result<Vec<u8>> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        z.start_file(name, zip::write::SimpleFileOptions::default())?;
        z.write_all(&data)?;
    }
    Ok(z.finish()?.into_inner())
}

// ---- HTML ----

pub(super) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

struct Words(bool);

impl Words {
    fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.0 { zh } else { en }
    }
    fn code(&self, c: &str) -> String {
        match c {
            "pass" | "passed" => self.t("通過", "Passed"),
            "fail" | "failed" => self.t("不通過", "Failed"),
            "blocked" => self.t("無法測試", "Blocked"),
            "pending" => self.t("沒有測", "Not tested"),
            "known" | "known_issues" => if c == "known" { self.t("已知問題，這一輪沒測", "Known issue, not tested") } else { self.t("只剩已知問題", "Known issues remain") },
            "released" => self.t("強制放行（沒有通過測試）", "Released without passing"),
            "ai_accepted" => self.t("採用 AI 結果，沒有經過人工測試", "AI result used, not tested by a person"),
            "skipped" => self.t("略過", "Skipped"),
            "unsure" => self.t("不確定", "Unsure"),
            "carried" => self.t("沿用上一版的結果", "Carried over"),
            "cancelled" => self.t("已取消", "Cancelled"),
            "open" => self.t("待修正", "To fix"),
            "fixing" => self.t("修正中", "Being fixed"),
            "retest" => self.t("待重測", "To retest"),
            "on_hold" => self.t("暫緩", "On hold"),
            "deferred" => self.t("延後", "Deferred"),
            "wont_fix" => self.t("不修", "Won't fix"),
            "closed" => self.t("已結案", "Closed"),
            "fixed" => self.t("已修正", "Fixed"),
            "cannot_reproduce" => self.t("無法重現", "Cannot reproduce"),
            "not_a_bug" => self.t("不是問題", "Not a bug"),
            "dismissed" => self.t("駁回", "Dismissed"),
            other => return esc(other),
        }
        .to_string()
    }
}

fn when(v: &Value) -> String {
    v.as_i64().and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| "—".into())
}

pub(super) const CSS: &str = "*{box-sizing:border-box}body{margin:0 auto;max-width:900px;padding:32px 24px;color:#1f2328;background:#fff;font:14px/1.6 system-ui,-apple-system,'Segoe UI','PingFang TC','Microsoft JhengHei','Noto Sans TC','Noto Sans CJK TC',sans-serif}\
h1{font-size:24px;margin:0 0 4px}h3{font-size:14px;margin:14px 0 6px}h2{font-size:17px;margin:28px 0 10px;padding-bottom:4px;border-bottom:1px solid #d8dce2;break-after:avoid-page}.muted{color:#6b7280}.end{margin:16px 0;padding:12px 16px;border-radius:8px;border:1px solid;font-size:18px;font-weight:700}\
.end p{margin:6px 0 0;font-size:14px;font-weight:400;white-space:pre-wrap}.ok{color:#15803d;background:#ecfdf3}.bad{color:#b91c1c;background:#fef2f2}.warn{color:#92400e;background:#fffbeb}\
table{width:100%;border-collapse:collapse}th,td{padding:5px 8px;border:1px solid #d8dce2;text-align:left;vertical-align:top;overflow-wrap:anywhere}th{background:#f4f5f7;font-weight:600;white-space:nowrap}\
.it{margin:0 0 12px;padding:12px 14px;border:1px solid #d8dce2;border-radius:8px;break-inside:avoid-page}.it h3{margin:0 0 6px;font-size:15px}.tag{display:inline-block;margin-right:6px;padding:0 8px;border-radius:999px;border:1px solid;font-size:12px;font-weight:600}\
dl{display:grid;grid-template-columns:auto 1fr;gap:2px 12px;margin:0}dt{color:#6b7280;white-space:nowrap}dd{margin:0;white-space:pre-wrap;overflow-wrap:anywhere}img{display:block;max-width:100%;max-height:420px;margin-top:8px;border:1px solid #d8dce2;border-radius:6px}\
footer{margin-top:28px;font-size:12px;color:#6b7280;overflow-wrap:anywhere}@page{margin:14mm}@media print{body{padding:0;max-width:none}}@media(max-width:600px){body{padding:16px}dl{grid-template-columns:1fr}}";

pub(super) fn dl(rows: &[(&str, String)]) -> String {
    let body: String = rows.iter().filter(|(_, v)| !v.trim().is_empty() && v != "—").map(|(k, v)| format!("<dt>{k}</dt><dd>{v}</dd>")).collect();
    if body.is_empty() { String::new() } else { format!("<dl>{body}</dl>") }
}

/// AI 與自動測試的摘要。逐項結果只放在 JSON，這裡列出人要知道的。
fn ai_part(w: &Words, a: &Value, items: &[Value]) -> String {
    let s = |v: &Value| esc(v.as_str().unwrap_or(""));
    if a.is_null() {
        return format!("<p>{}</p>", w.t("這一輪沒有收到 AI 或自動測試的結果。", "No AI or automated test results were received for this round."));
    }
    let rows = |k: &str| a[k].as_array().cloned().unwrap_or_default();
    let (checks, suites) = (rows("checks"), rows("suites"));
    let n = |k: &str| checks.iter().filter(|c| c["status"] == k).count();
    let sum = |k: &str| suites.iter().filter_map(|x| x[k].as_u64()).sum::<u64>();
    let line = |p: u64, f: u64, k: u64| format!("{} {p}・{} {f}・{} {k}", w.code("pass"), w.code("fail"), w.code("skipped"));
    let unsure = if n("unsure") > 0 { format!("・{} {}", w.code("unsure"), n("unsure")) } else { String::new() };
    let confirmed = s(&a["confirmed_by"]);
    let mut h = dl(&[
        (w.t("來源", "Source"), [s(&a["system"]), s(&a["external_ref"])].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("　")),
        (w.t("AI 逐項檢查", "AI checks"), if checks.is_empty() { w.t("沒有", "None").into() } else { line(n("pass") as u64, n("fail") as u64, n("skipped") as u64) + &unsure }),
        (w.t("自動測試", "Automated tests"), if suites.is_empty() { w.t("沒有", "None").into() } else { line(sum("passed"), sum("failed"), sum("skipped")) }),
        (w.t("預期結果的確認", "Expected results confirmed by"), if confirmed.is_empty() { w.t("沒有經過需求方確認", "Not confirmed by the requester").into() } else { confirmed }),
    ]);
    let mut table = |name: &str, head: [&str; 2], rows: Vec<[String; 2]>| {
        if !rows.is_empty() {
            let _ = write!(h, "<h3>{name}</h3><table><tr><th>{}</th><th>{}</th></tr>{}</table>", head[0], head[1], rows.iter().map(|r| format!("<tr><td>{}</td><td>{}</td></tr>", r[0], r[1])).collect::<String>());
        }
    };
    let (item, why) = (w.t("項目", "Item"), w.t("原因", "Reason"));
    table(w.t("AI 說通過，但人工測試不通過", "Passed by AI but failed by a person"), [item, ""], rows("missed").iter().map(|m| [s(m), String::new()]).collect());
    table(w.t("沒有測到的範圍", "Not covered"), [item, why], rows("untested").iter().map(|u| [s(&u["title"]), s(&u["reason"])]).collect());
    table(&w.code("ai_accepted"), [item, w.t("略過的原因與同意的人", "Reason and who agreed")], items.iter().filter(|i| i["result"] == "ai_accepted").map(|i| {
        [s(&i["title"]), [s(&i["skip_reason"]), s(&i["skip_ok_by"])].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("　")]
    }).collect());
    h
}

fn tone(code: &str) -> &'static str {
    match code {
        "pass" | "passed" | "closed" => "ok",
        "fail" | "failed" | "open" | "released" => "bad",
        _ => "warn",
    }
}

/// 單一檔案、離線可看、沒有程式碼。`image` 取截圖內容。
pub fn html(v: &Value, zh: bool, made_at: i64, image: &dyn Fn(&str) -> Option<Vec<u8>>) -> String {
    use base64::Engine;
    let w = Words(zh);
    let s = |v: &Value| esc(v.as_str().unwrap_or(""));
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    let pictures = |x: &Value| -> String {
        x["files"].as_array().into_iter().flatten().map(|f| match image(f["id"].as_str().unwrap_or("")) {
            Some(b) => format!("<img alt=\"{}\" src=\"data:{};base64,{}\">", s(&f["name"]), s(&f["mime"]), base64::engine::general_purpose::STANDARD.encode(b)),
            None => format!("<p class=muted>{}：{}</p>", w.t("截圖遺失", "Screenshot missing"), s(&f["name"])),
        }).collect()
    };
    let r = &v["round"];
    let title = format!("{} {}", s(&v["project"]), w.t("測試報告", "test report"));
    let mut h = format!(
        "<!doctype html><html lang=\"{}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'\"><title>{title}</title><style>{CSS}</style></head><body><h1>{title}</h1><div class=muted>{} {}　{}</div>",
        w.t("zh-Hant", "en"), w.t("版本", "Version"), s(&r["version"]), if zh { format!("第 {} 輪", r["no"]) } else { format!("Round {}", r["no"]) },
    );
    let end = v["conclusion"].as_str().unwrap_or("");
    if v["complete"].as_bool() == Some(true) {
        let _ = write!(h, "<div class=\"end {}\">{}", tone(end), w.code(end));
        if !v["release"].is_null() {
            let _ = write!(h, "<p>{}：{}\n{}：{}\n{}：{}　{}</p>", w.t("放行理由", "Reason"), s(&v["release"]["reason"]), w.t("已知影響", "Known impact"), s(&v["release"]["impact"]), w.t("放行人", "Released by"), s(&v["release"]["by"]), when(&v["release"]["at"]));
        } else if !s(&r["reason"]).is_empty() {
            let _ = write!(h, "<p>{}</p>", s(&r["reason"]));
        }
        h.push_str("</div>");
    } else {
        let _ = write!(h, "<div class=\"end warn\">{}</div>", w.t("測試尚未完成", "Testing is not finished"));
    }
    h.push_str(&dl(&[
        (w.t("異動摘要", "Changes"), s(&r["summary"])),
        (w.t("測試網址", "Tested at"), s(&r["url"])),
        ("Commit", s(&r["subject_sha"])),
        (w.t("測試期間", "Period"), format!("{} – {}", when(&r["opened_at"]), when(&r["ended_at"]))),
        (w.t("測試組", "Team"), s(&v["team"])),
        (w.t("測試人員", "Testers"), list("testers").iter().map(s).collect::<Vec<_>>().join(w.t("、", ", "))),
        (w.t("送出結果", "Submitted by"), s(&r["ended_by"])),
    ]));
    let c = &v["counts"];
    let _ = write!(h, "<h2>{}</h2><table><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr><tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr></table>",
        w.t("統計", "Summary"), w.t("總數", "Total"), w.t("人工測試通過", "Passed by people"), w.code("fail"), w.code("blocked"), w.code("pending"), w.t("已知問題", "Known issues"), w.t("採用 AI 結果", "AI result used"), c["total"], c["pass"], c["fail"], c["blocked"], c["pending"], c["known"], c["ai"].as_i64().unwrap_or(0));
    if let Some(n) = v["withheld"].as_i64() {
        let _ = write!(h, "<p class=muted>{}</p>", if zh { format!("另有 {n} 個問題沒有列在這份報告裡，請到測試中心查看。") } else { format!("{n} problem(s) are not listed in this report; see the Test Center.") });
    }
    let card = |code: &str, head: String, extra: &str, body: String, pics: String| format!("<div class=it><h3><span class=\"tag {}\">{}</span>{head}</h3>{extra}{body}{pics}</div>", tone(code), w.code(code));
    let section = |h: &mut String, name: &str, body: String| {
        if !body.is_empty() {
            let _ = write!(h, "<h2>{name}</h2>{body}");
        }
    };
    section(&mut h, w.t("這一輪發現的問題", "Problems found"), list("defects").iter().map(|d| {
        let code = d["resolution"].as_str().filter(|r| *r == "dismissed").unwrap_or("fail");
        card(code, format!("{} {}", s(&d["no"]), s(&d["title"])), "", dl(&[(w.t("操作", "Steps"), s(&d["steps"])), (w.t("應該看到", "Expected"), s(&d["expected"])), (w.t("實際看到", "Actual"), s(&d["actual"])), (w.t("回報人", "Reported by"), s(&d["reported_by"]))]), pictures(d))
    }).collect());
    section(&mut h, w.t("上一輪問題的處理結果", "Earlier problems retested"), list("retested").iter().map(|d| {
        let f = &d["fix"];
        card(d["outcome"].as_str().unwrap_or(""), format!("{} {}", s(&d["no"]), s(&d["title"])), "", dl(&[(w.t("工程師回報", "Engineer's report"), w.code(f["result"].as_str().unwrap_or(""))), (w.t("原因", "Cause"), s(&f["reason"])), (w.t("修正的版本", "Fixed in"), s(&f["version"])), (w.t("可能影響的地方", "Possible impact"), s(&f["impact"])), (w.t("自動測試", "Automated test"), s(&f["tests"])), (w.t("回報人", "Reported by"), s(&f["by"]))]), String::new())
    }).collect());
    section(&mut h, w.t("已知問題", "Known issues"), list("known_issues").iter().map(|d| {
        card(d["status"].as_str().unwrap_or(""), format!("{} {}", s(&d["no"]), s(&d["title"])), "", dl(&[(w.t("現象", "Problem"), s(&d["actual"])), (w.t("原因", "Reason"), s(&d["reason"])), (w.t("等誰", "Waiting for"), s(&d["wait_for"])), (w.t("下次檢查", "Next check"), s(&d["next_check"])), (w.t("預計版本", "Planned for"), s(&d["target_version"])), (w.t("已經多久", "Open for"), if zh { format!("{} 天", d["open_days"]) } else { format!("{} days", d["open_days"]) })]), String::new())
    }).collect());
    section(&mut h, w.t("AI 與自動測試", "AI and automated tests"), ai_part(&w, &v["ai"], &list("items")));
    section(&mut h, w.t("測試項目", "Test items"), list("items").iter().filter(|i| i["result"] != "ai_accepted").map(|i| {
        let mut extra = String::new();
        for (on, text) in [(i["carried"].as_bool() == Some(true), w.t("上一輪通過，這一輪沒有重測", "Passed last round, not retested")), (i["added_late"].as_bool() == Some(true), w.t("測試中新增", "Added during testing"))] {
            if on {
                let _ = write!(extra, "<div class=muted>{text}</div>");
            }
        }
        card(i["result"].as_str().unwrap_or(""), s(&i["title"]), &extra, dl(&[(w.t("前置條件", "Precondition"), s(&i["precondition"])), (w.t("操作", "Steps"), s(&i["steps"])), (w.t("應該看到", "Expected"), s(&i["expected"])), (w.t("實際看到", "Actual"), s(&i["actual"])), (w.t("相關問題", "Related problem"), s(&i["defect"])), (w.t("測試人員", "Tester"), s(&i["judged_by"])), (w.t("時間", "Time"), when(&i["judged_at"]))]), pictures(i))
    }).collect());
    let _ = write!(h, "<footer>{} {}<br>{} {}</footer></body></html>", w.t("報告產生時間", "Generated"), when(&json!(made_at)), w.t("內容雜湊", "Content SHA-256"), s(&v["digest"]));
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_problems_leave_no_trace_but_a_number() {
        let v = json!({
            "items": [{"title": "機密", "defect": "D-002"}, {"title": "一般", "defect": "D-012"}, {"title": "通過", "defect": null}],
            "defects": [{"no": "D-002"}, {"no": "D-012"}], "retested": [], "known_issues": [{"no": "SEC-1（D-003）", "title": "機密二"}],
            "ai": {"missed": ["機密", "一般"], "checks": [{"title": "機密", "actual": "x"}, {"title": "通過"}]},
        });
        let out = without(v.clone(), &["D-002".to_string(), "D-003".to_string()].into());
        assert!(!out.to_string().contains("機密") && out["withheld"] == 2 && out["items"].as_array().unwrap().len() == 2, "{out}");
        assert_eq!((out["ai"]["missed"].clone(), out["defects"].clone()), (json!(["一般"]), json!([{"no": "D-012"}])));
        assert_eq!(without(json!({"ai": null, "items": []}), &BTreeSet::new()), json!({"ai": null, "items": []}), "沒有 AI 結果也不會多出東西");
    }
}
