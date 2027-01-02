//! 把問題同步到外部的任務系統（目前是 ClickUp）。設計：docs/superpowers/specs/2027-01-02-test-center-clickup-design.md
//! 狀態、內文、截圖比對「現在」與「上次送出的」來決定要不要送；留言從歷程（`test_log`）產生後排隊。中途斷掉，下一輪接著做。
use super::clickup::{ApiError, Client, Note, Remote, Status};
use super::defects::{self, Defect};
use super::problems;
use super::report::defect_no;
use super::rules::FixReport;
use super::{begin, conflict, invalid, log, now, report, rounds, shots, Actor, Error, Result};
use crate::store::{get_setting, set_setting, set_setting_in};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

const GLOBAL: &str = "testing_tracker";
const CURSOR: &str = "testing_tracker_cursor";
/// 每一輪最多送幾個請求。ClickUp 每分鐘 100 次，每 10 秒一輪，留一半給其他用途。
pub const PER_TICK: i64 = 8;
/// 建立沒收到回應：等這麼久還找不到，才當作沒建立。
const LOST: i64 = 120;
const GIVE_UP: i64 = 86_400;
/// List 有問題時隔多久再看一次。
const RECHECK: i64 = 300;
/// 一定要對應的狀態；暫緩（hold）可以留空，只留言。
const MUST: [(&str, &str); 4] = [("open", "待修正"), ("fixing", "修正中"), ("retest", "待重測"), ("closed", "已結案")];

/// 多久查一次工程師改了什麼；往前重疊一段，免得剛好漏掉。
const POLL: i64 = 120;
const OVERLAP: i64 = 300;
/// 沒有動靜的 Task 也每小時看一次：可能搬到別的 List，或被刪除。
const AGE: i64 = 3600;
/// 系統留言的署名：讀留言時用它分辨不是人寫的。
const SIGN: &str = "— AITerm 測試中心";
/// 每一次改回待修正的留言都有這一句；再往前的留言是上一次的。
const REOPENED: &str = "改回待修正";
const MISSING: &str = "ClickUp 上沒有填";
const NO_LIST: &str = "讀不到 ClickUp 的 List";
const DEAD: &str = "ClickUp 的 token 失效了，同步已經停止。請管理員到「ClickUp 連線」換一組";
const CLICKUP: &str = "clickup";
/// 工程師改成某個狀態代表什麼；沒有對應的不處理。
const MEANS: [&str; 6] = ["open", "fixing", "fixed", "cannot_reproduce", "not_a_bug", "remind"];

pub(crate) const SCHEMA: [&str; 5] = [
    // since：這個編號以前的問題不自動送。
    "CREATE TABLE IF NOT EXISTS test_trackers (project_id TEXT PRIMARY KEY NOT NULL, config TEXT NOT NULL, since INTEGER NOT NULL DEFAULT 0, problem TEXT, next_at INTEGER NOT NULL DEFAULT 0)",
    // state：new｜creating｜linked｜gone。off＝不送；stuck＝要人處理；dirty＝有變動，處理完且中途沒再變才歸零。
    "CREATE TABLE IF NOT EXISTS test_tracker_links (
        defect_id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'new', list_id TEXT NOT NULL DEFAULT '', task_id TEXT NOT NULL DEFAULT '', url TEXT NOT NULL DEFAULT '',
        off INTEGER NOT NULL DEFAULT 0, stuck INTEGER NOT NULL DEFAULT 0, dirty INTEGER NOT NULL DEFAULT 1, seen INTEGER NOT NULL DEFAULT 0, pushed TEXT NOT NULL DEFAULT '', body TEXT NOT NULL DEFAULT '',
        files TEXT NOT NULL DEFAULT '[]', bad_files TEXT NOT NULL DEFAULT '[]', error TEXT, tries INTEGER NOT NULL DEFAULT 0, failing INTEGER, attempt INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE IF NOT EXISTS test_tracker_comments (id INTEGER PRIMARY KEY AUTOINCREMENT, defect_id TEXT NOT NULL, head TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '')",
    // 測試報告：一輪一個 Task。files＝已經附上的格式；bad_files＝附不上的格式與原因；released＝放行已經寫在上面。
    "CREATE TABLE IF NOT EXISTS test_tracker_reports (
        round_id TEXT PRIMARY KEY NOT NULL, project_id TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'new', list_id TEXT NOT NULL DEFAULT '', task_id TEXT NOT NULL DEFAULT '', url TEXT NOT NULL DEFAULT '',
        stuck INTEGER NOT NULL DEFAULT 0, dirty INTEGER NOT NULL DEFAULT 1, released INTEGER NOT NULL DEFAULT 0,
        files TEXT NOT NULL DEFAULT '[]', bad_files TEXT NOT NULL DEFAULT '[]', error TEXT, tries INTEGER NOT NULL DEFAULT 0, failing INTEGER, attempt INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL DEFAULT 0)",
    // cursor、high 是 ClickUp 的時間（毫秒）：查到哪裡、這一次看到最新的；page＝還沒查完的下一頁。
    "CREATE TABLE IF NOT EXISTS test_tracker_polls (list_id TEXT PRIMARY KEY NOT NULL, cursor INTEGER NOT NULL DEFAULT 0, high INTEGER NOT NULL DEFAULT 0, page INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL DEFAULT 0, done_at INTEGER NOT NULL DEFAULT 0)",
];

// ---- 設定 ----

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Global {
    pub enabled: bool,
    /// token 是誰的。
    pub user: String,
    /// 所有同步都停下來的原因。
    pub problem: Option<String>,
    /// 超過次數限制，到這個時間再送。
    pub wait_until: i64,
}

pub async fn global(pool: &SqlitePool) -> Global {
    get_setting(pool, GLOBAL).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

async fn put_global(pool: &SqlitePool, g: &Global) -> Result<()> {
    Ok(set_setting(pool, GLOBAL, &serde_json::to_string(g).unwrap_or_default()).await?)
}

/// 開關，或換了 token（`user` 是新 token 的主人）。停用期間發生的事不補留言，狀態會對一次。
pub async fn save_global(pool: &SqlitePool, enabled: bool, user: &str) -> Result<()> {
    let was = global(pool).await.enabled;
    let mut tx = begin(pool).await?;
    if enabled && !was {
        skip_past(&mut tx).await?;
        let pids: Vec<String> = sqlx::query_scalar("SELECT project_id FROM test_trackers").fetch_all(&mut *tx).await?;
        for pid in pids {
            restart(&mut tx, &pid).await?;
        }
    }
    sqlx::query("UPDATE test_trackers SET problem = NULL, next_at = 0").execute(&mut *tx).await?;
    let g = Global { enabled, user: user.into(), ..Default::default() };
    set_setting_in(&mut tx, GLOBAL, &serde_json::to_string(&g).unwrap_or_default()).await?;
    tx.commit().await?;
    Ok(())
}

async fn skip_past(c: &mut SqliteConnection) -> Result<()> {
    let last: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM test_log").fetch_one(&mut *c).await?;
    Ok(set_setting_in(c, CURSOR, &last.to_string()).await?)
}

/// 剛開始自動送：已經回報給工程師的不自動補，由人挑選；已有 Task 的對一次。
async fn restart(c: &mut SqliteConnection, pid: &str) -> Result<()> {
    sqlx::query("UPDATE test_trackers SET since = (SELECT COALESCE(MAX(no), 0) FROM test_defects WHERE project_id = ?1 AND round_id NOT IN (SELECT id FROM test_rounds WHERE status IN ('preparing','testing'))) WHERE project_id = ?1").bind(pid).execute(&mut *c).await?;
    sqlx::query("UPDATE test_tracker_links SET dirty = dirty + 1 WHERE project_id = ?").bind(pid).execute(c).await?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub list_id: String,
    pub list_name: String,
    /// 測試人員回報的問題自動送；關掉就由人逐一送。
    pub auto: bool,
    /// 只送編號和標題。
    pub brief: bool,
    /// 附上「分類與改法」（程式位置與建議）。
    pub advice: bool,
    /// open｜fixing｜retest｜hold｜closed → List 的狀態名稱。
    pub statuses: HashMap<String, String>,
    /// 讀回工程師在 ClickUp 改的狀態與留言。
    pub pull: bool,
    /// List 的狀態名稱（小寫）→ 代表什麼，見 `MEANS`。
    pub receive: HashMap<String, String>,
    /// 每一輪結果送出後，測試報告也送。
    pub report: bool,
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Config {
    fn means(&self, status: &str) -> &str {
        self.receive.get(&status.to_lowercase()).map_or("", String::as_str)
    }
}

pub async fn config(pool: &SqlitePool, pid: &str) -> Result<Option<Config>> {
    Ok(sqlx::query_scalar::<_, String>("SELECT config FROM test_trackers WHERE project_id = ?").bind(pid).fetch_optional(pool).await?.and_then(|s| serde_json::from_str(&s).ok()))
}

/// `available`＝剛從 ClickUp 讀到的狀態；停用時不用檢查。
pub async fn save_config(pool: &SqlitePool, pid: &str, c: &Config, available: &[Status]) -> Result<()> {
    if c.enabled {
        for (key, label) in MUST {
            if c.statuses.get(key).is_none_or(|s| s.is_empty()) {
                return invalid(format!("請選擇「{label}」對應的 ClickUp 狀態"));
            }
        }
        if let Some(s) = missing(c, available) {
            return invalid(format!("這個 List 沒有「{s}」這個狀態，請重新讀取後再選"));
        }
        if c.receive.iter().any(|(k, v)| *k != k.to_lowercase() || !MEANS.contains(&v.as_str())) {
            return invalid("ClickUp 狀態代表的意思不正確，請重新選擇");
        }
        if c.pull && !available.iter().any(|s| c.means(&s.name) == "fixed") {
            return invalid("請選擇工程師改成哪個狀態代表「已修正」");
        }
    }
    let old = config(pool, pid).await?;
    let on = |c: &Config| c.enabled && c.auto;
    let mut tx = begin(pool).await?;
    sqlx::query("INSERT INTO test_trackers(project_id, config) VALUES (?,?) ON CONFLICT(project_id) DO UPDATE SET config = excluded.config, problem = NULL, next_at = 0").bind(pid).bind(serde_json::to_string(c).unwrap_or_default()).execute(&mut *tx).await?;
    if c.enabled && !old.as_ref().is_some_and(|o| o.enabled && on(o) == on(c)) {
        restart(&mut tx, pid).await?;
    } else if old.as_ref() != Some(c) {
        // 內容的選項變了：已經送出的跟著更新。
        sqlx::query("UPDATE test_tracker_links SET dirty = dirty + 1 WHERE project_id = ?").bind(pid).execute(&mut *tx).await?;
    }
    if !c.report {
        // 關掉之後，還在排隊的也不送。
        sqlx::query("DELETE FROM test_tracker_reports WHERE project_id = ? AND state = 'new'").bind(pid).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

fn missing(c: &Config, available: &[Status]) -> Option<String> {
    c.statuses.values().find(|s| !s.is_empty() && !has(available, s)).cloned()
}

fn has(list: &[Status], name: &str) -> bool {
    list.iter().any(|s| s.name.eq_ignore_ascii_case(name))
}

/// 依名稱與類型猜對應；猜不出來就不填，由人選。
pub fn suggest(list: &[Status]) -> HashMap<&'static str, String> {
    let named = |words: &[&str]| list.iter().filter(|s| s.kind == "custom").find(|s| words.iter().any(|w| s.name.to_lowercase().contains(w))).map(|s| s.name.clone());
    let kind = |k: &str| list.iter().rev().find(|s| s.kind == k).map(|s| s.name.clone());
    let end = kind("closed").or_else(|| kind("done"));
    let hold = named(&["hold", "block", "暫緩", "擱置"]);
    let retest = named(&["test", "review", "qa", "verif", "測", "驗"]);
    let busy = named(&["progress", "doing", "進行", "處理", "修正"]).or_else(|| list.iter().filter(|s| s.kind == "custom").map(|s| &s.name).find(|n| hold.as_ref() != Some(n) && retest.as_ref() != Some(n)).cloned());
    [("open", list.iter().find(|s| s.kind == "open").map(|s| s.name.clone())), ("fixing", busy), ("retest", retest.or_else(|| end.clone())), ("hold", hold), ("closed", end)].into_iter().filter_map(|(k, v)| Some((k, v?))).collect()
}

/// 工程師改成每個狀態代表什麼，從送出的對應反推。
pub fn suggest_receive(list: &[Status]) -> HashMap<String, String> {
    let to = suggest(list);
    let is = |k: &str, s: &Status| to.get(k).is_some_and(|n| *n == s.name);
    list.iter()
        .filter_map(|s| {
            let m = if is("open", s) { "open" } else if is("fixing", s) { "fixing" } else if is("hold", s) { "remind" } else if is("retest", s) || matches!(s.kind.as_str(), "done" | "closed") { "fixed" } else { return None };
            Some((s.name.to_lowercase(), m.to_string()))
        })
        .collect()
}

/// 貼上的 List 網址或編號。讀到名稱後由人確認是不是對的。
pub fn list_id(input: &str) -> Result<String> {
    let s = input.trim();
    let num = |x: &str| (!x.is_empty() && x.len() <= 30 && x.chars().all(|c| c.is_ascii_digit())).then(|| x.to_string());
    if let Some(id) = num(s) {
        return Ok(id);
    }
    let path = s.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').collect();
    let after = |k: &str| parts.iter().rposition(|p| *p == k).and_then(|i| parts.get(i + 1)).copied();
    after("li")
        .and_then(num)
        // 清單檢視的網址：…/v/l/6-<List 編號>-1
        .or_else(|| after("l").and_then(|v| v.strip_prefix("6-")).and_then(|v| v.split('-').next()).and_then(num))
        .ok_or_else(|| Error::Invalid("看不出是哪一個 List。請在 ClickUp 的 List 名稱按右鍵複製連結，或直接填 List 編號".into()))
}

// ---- 送什麼 ----

fn stage(status: &str) -> &'static str {
    match status {
        "open" => "open",
        "fixing" => "fixing",
        "retest" => "retest",
        "closed" => "closed",
        _ => "hold",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Content {
    pub name: String,
    pub description: String,
    /// 1 最急；沒有評估就不填。
    pub priority: Option<i64>,
}

impl Content {
    fn hash(&self) -> String {
        Sha256::digest(serde_json::to_vec(self).unwrap_or_default()).iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn mark(id: &str) -> String {
    format!("測試中心識別碼：{id}")
}

const BACK: &str = "修好後請到 AITerm 的「測試中心」回報結果，測試人員重測通過才會結案。在這裡改狀態，測試中心目前不會知道。";

/// 教工程師怎麼回報。
fn guide(c: &Config) -> String {
    if !c.pull {
        return BACK.into();
    }
    // 優先用測試中心「待重測」的那個狀態，兩邊看起來才一樣。
    let retest = c.statuses.get("retest").filter(|s| c.means(s) == "fixed").cloned();
    let fixed = retest.or_else(|| c.receive.iter().filter(|(_, v)| *v == "fixed").map(|(k, _)| k.clone()).min()).unwrap_or_default();
    format!("修好後請在這裡留言：\n版本：\n原因：\n影響：\n測試：\n再把狀態改成「{fixed}」。測試人員重測通過才會結案。\n")
}

/// 留言裡固定格式的內容。
#[derive(Debug, Clone, Default, PartialEq)]
struct Said {
    version: String,
    reason: String,
    impact: String,
    tests: String,
}

fn ours(text: &str) -> bool {
    text.lines().any(|l| l.trim() == SIGN)
}

/// 每一行「版本：…」「原因：…」；沒有這兩項就當作一般討論。沒有標題的行接在上一項後面。
fn parse_note(text: &str) -> Option<Said> {
    if ours(text) {
        return None;
    }
    let mut v = [String::new(), String::new(), String::new(), String::new()];
    let mut at = None;
    for line in text.lines() {
        let line = line.replace('*', "");
        let line = line.trim().trim_start_matches("- ");
        let key = line.split_once([':', '：']).and_then(|(k, rest)| {
            let n = match k.trim().to_lowercase().as_str() {
                "版本" | "version" => 0,
                "原因" | "cause" | "reason" => 1,
                "影響" | "impact" => 2,
                "測試" | "tests" | "test" => 3,
                _ => return None,
            };
            Some((n, rest.trim()))
        });
        match (key, at) {
            (Some((n, rest)), _) => {
                at = Some(n);
                v[n] = rest.into();
            }
            (None, Some(n)) if !line.is_empty() => {
                if !v[n].is_empty() {
                    v[n].push('\n');
                }
                v[n].push_str(line);
            }
            _ => {}
        }
    }
    let [version, reason, impact, tests] = v;
    let cut = crate::integration::cut;
    (!version.is_empty() || !reason.is_empty()).then(|| Said { version: cut(&version, 100), reason: cut(&reason, 4000), impact: cut(&impact, 2000), tests: cut(&tests, 2000) })
}

/// 只有從 ClickUp 回報的才可能缺。
fn incomplete(f: &FixReport) -> bool {
    f.source == CLICKUP && (f.reason == MISSING || (f.result == "fixed" && (f.version.is_empty() || f.tests == MISSING)))
}

/// Task 的內容。全部是純文字：測試人員寫的字不會變成連結或標記。
pub async fn content(pool: &SqlitePool, d: &Defect, project: &str, c: &Config) -> Result<Content> {
    let t = problems::triage(pool, &d.id).await?;
    let priority = ["critical", "high", "medium", "low"].iter().position(|s| *s == t.severity).map(|n| n as i64 + 1);
    let no = d.ext_id.clone().unwrap_or_else(|| defect_no(d.no));
    let title = d.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = String::new();
    if c.brief {
        text.push_str("詳細內容請到 AITerm 的「測試中心」查看。\n\n");
    } else {
        text.push_str(&format!("專案：{project}\n"));
        let tested = if d.round_id.is_empty() {
            let ext: Option<String> = sqlx::query_scalar("SELECT ext FROM test_defects WHERE id = ?").bind(&d.id).fetch_one(pool).await?;
            ext.and_then(|e| serde_json::from_str::<Value>(&e).ok()).and_then(|e| e["last_version"].as_str().map(str::to_string)).unwrap_or_default()
        } else {
            let r = rounds::find(pool, &d.round_id).await?;
            format!("第 {} 輪 {}", r.no, r.version)
        };
        text.push_str(&format!("測試的版本：{}\n回報的人：{}\n", tested.trim(), d.reported_by));
        let mut part = |k: &str, v: &str| {
            if !v.trim().is_empty() {
                text.push_str(&format!("\n【{k}】\n{}\n", v.trim()));
            }
        };
        part("操作", &d.steps);
        part("應該看到", &d.expected);
        part("實際看到", &d.actual);
        if c.advice {
            part("程式位置", &t.advice.at);
            part("建議改法", &t.advice.how);
            part("修改前注意", &t.advice.note);
        }
        text.push('\n');
    }
    text.push_str(&format!("{}\n{}", guide(c), mark(&d.id)));
    Ok(Content { name: format!("[{no}] {title}"), description: text, priority })
}

fn result_name(code: &str) -> &str {
    match code {
        "fixed" => "已修正",
        "cannot_reproduce" => "無法重現",
        "not_a_bug" => "不是問題",
        "on_hold" => "暫緩",
        "deferred" => "延後",
        "wont_fix" => "不修",
        other => other,
    }
}

/// 一筆歷程要留什麼言：（一定會送的一行, 完整內容才送的細節）。
async fn comment(pool: &SqlitePool, l: &Log) -> Result<Option<(String, String)>> {
    let round = || async {
        let no: Option<i64> = sqlx::query_scalar("SELECT r.no FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE i.defect_id = ? AND r.status NOT IN ('preparing','testing','cancelled') ORDER BY r.no DESC LIMIT 1").bind(&l.target_id).fetch_optional(pool).await?;
        Ok::<_, Error>(no.map(|n| format!("第 {n} 輪")).unwrap_or_default())
    };
    let (by, note) = (&l.by_name, l.note.trim());
    let lines = |v: &[(&str, &str)]| v.iter().filter(|(_, t)| !t.trim().is_empty()).map(|(k, t)| format!("{k}：{}", t.trim())).collect::<Vec<_>>().join("\n");
    let fix: FixReport = if matches!(l.action.as_str(), "report" | "propose" | "fix_note") { serde_json::from_str(note).unwrap_or_default() } else { Default::default() };
    let plan = |f: &FixReport| lines(&[("原因", &f.reason), ("等誰", &f.wait_for), ("下次檢查", &f.next_check), ("預計版本", &f.target_version)]);
    if l.by_id == CLICKUP {
        // 工程師自己改的不用再告訴他；回報時說明讀到了什麼。
        if !matches!(l.action.as_str(), "report" | "fix_note") {
            return Ok(None);
        }
        let mut lack: Vec<&str> = Vec::new();
        if fix.reason == MISSING {
            lack.push("原因：");
        }
        if fix.result == "fixed" && fix.version.is_empty() {
            lack.insert(0, "版本：");
        }
        let version = if fix.version.is_empty() { String::new() } else { format!("（版本 {}）", fix.version) };
        let ask = if lack.is_empty() { String::new() } else { format!("\n還沒有讀到下面的內容，請留言補上，每一項一行：\n{}", lack.join("\n")) };
        return Ok(Some((format!("已收到：{}{version}，等測試人員重測{ask}", result_name(&fix.result)), String::new())));
    }
    Ok(Some(match l.action.as_str() {
        "fixing" => (format!("{by} 開始處理"), String::new()),
        "dispatch" => (format!("{by} 派給 AI 修正"), String::new()),
        "report" => {
            let version = if fix.version.is_empty() { String::new() } else { format!("（版本 {}）", fix.version) };
            (format!("{by} 回報：{}{version}，等測試人員重測", result_name(&fix.result)), lines(&[("原因", &fix.reason), ("影響", &fix.impact), ("測試", &fix.tests)]))
        }
        "propose" => (format!("{by} 提議{}，等測試負責人決定", result_name(&fix.result)), plan(&fix)),
        "on_hold" | "deferred" | "wont_fix" => {
            let d = defects::find(pool, &l.target_id).await?;
            let now_held = FixReport { reason: note.into(), wait_for: d.wait_for, next_check: d.next_check, target_version: d.target_version, ..Default::default() };
            (format!("{by} 決定{}", result_name(&l.action)), plan(&now_held))
        }
        "refuse" => (format!("{by} 不同意提議，改回待修正"), lines(&[("原因", note)])),
        "resume" => (format!("{by} 改回待修正"), lines(&[("原因", note)])),
        "reopen" => (format!("{}重測不通過，改回待修正", round().await?), lines(&[("實際看到", note)])),
        "closed" if note == "wont_fix" => ("決定不修，已結案".into(), String::new()),
        "closed" if result_name(note) != note => (format!("{}重測通過，已結案（{}）", round().await?, result_name(note)), String::new()),
        "closed" => ("已結案".into(), note.into()),
        _ => return Ok(None),
    }))
}

// ---- 測試報告 ----

/// 不能跟著報告送出去的問題：標示「不送」的，以及匯入後還沒有人挑選送出的（可能有還沒修的漏洞）。
async fn private(pool: &SqlitePool, pid: &str) -> Result<BTreeSet<String>> {
    let nos: Vec<i64> = sqlx::query_scalar("SELECT d.no FROM test_defects d LEFT JOIN test_tracker_links l ON l.defect_id = d.id WHERE d.project_id = ? AND (l.off = 1 OR (d.ext_id IS NOT NULL AND l.defect_id IS NULL))").bind(pid).fetch_all(pool).await?;
    Ok(nos.into_iter().map(defect_no).collect())
}

/// 一輪的報告要送什麼：報告內容（已拿掉不能送的）、Task 的名稱與內文。
async fn report_content(pool: &SqlitePool, pid: &str, round: &str, project: &str, c: &Config) -> Result<(Value, Content)> {
    let v = report::without(report::load(pool, round, project).await?, &private(pool, pid).await?);
    let text = |x: &Value| x.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let end = match v["conclusion"].as_str().unwrap_or("") {
        "passed" => "通過",
        "failed" => "不通過",
        "known_issues" => "只剩已知問題",
        _ => "帶著問題放行",
    };
    let head = format!("{project} 第 {} 輪 {}", v["round"]["no"], text(&v["round"]["version"]));
    let n = &v["counts"];
    let counts: Vec<String> = [("pass", "通過"), ("ai", "採用 AI 結果"), ("fail", "不通過"), ("blocked", "無法測試"), ("pending", "沒有測"), ("known", "已知問題")].iter().filter(|(k, _)| n[*k].as_i64().unwrap_or(0) > 0).map(|(k, l)| format!("{l} {}", n[*k])).collect();
    let wait = if v["conclusion"] == "known_issues" { "，等待決定是否放行" } else { "" };
    // 結論放在標題最前面：清單會截掉後面的字。
    let mut d = format!("結論：{end}{wait}\n共 {} 項：{}\n", n["total"], counts.join("、"));
    if c.brief {
        d.push_str("\n詳細內容請到 AITerm 的「測試中心」查看。\n");
    } else {
        for (k, x) in [("異動", &v["round"]["summary"]), ("測試組", &v["team"]), ("送出結果", &v["round"]["ended_by"])] {
            if !text(x).is_empty() {
                d.push_str(&format!("{k}：{}\n", text(x)));
            }
        }
        let urls: HashMap<i64, String> = sqlx::query_as("SELECT d.no, l.url FROM test_tracker_links l JOIN test_defects d ON d.id = l.defect_id WHERE l.project_id = ? AND l.state = 'linked' AND l.off = 0").bind(pid).fetch_all(pool).await?.into_iter().collect();
        let url = |no: &str| urls.iter().find(|(n, _)| no.contains(&defect_no(**n))).map(|(_, u)| format!(" {u}")).unwrap_or_default();
        let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        let found = list("defects").into_iter().filter(|x| x["resolution"] != "dismissed").map(|x| (x, ""));
        let again = list("retested").into_iter().filter(|x| x["outcome"] == "fail").map(|x| (x, "（重測不通過）"));
        let all: Vec<String> = found.chain(again).map(|(x, why)| { let no = text(&x["no"]); format!("・{no} {}{why}{}", text(&x["title"]), url(&no)) }).collect();
        if !all.is_empty() {
            d.push_str(&format!("\n【這一輪的問題】\n{}\n", all.iter().take(30).cloned().collect::<Vec<_>>().join("\n")));
            if all.len() > 30 {
                d.push_str(&format!("…還有 {} 個，請看附件\n", all.len() - 30));
            }
        }
        if let Some(n) = v["withheld"].as_i64() {
            d.push_str(&format!("\n另有 {n} 個問題沒有列出，請到測試中心查看。\n"));
        }
        if let Some(r) = released(&v) {
            d.push_str(&format!("\n{r}\n"));
        }
        d.push_str("\n完整內容請看附件。\n");
    }
    d.push_str(&format!("這是測試紀錄，不用修正；看過就可以改成完成。\n{}", mark(round)));
    Ok((v, Content { name: crate::integration::cut(&format!("[測試報告：{end}] {head}"), 250), description: d, priority: None }))
}

fn released(v: &Value) -> Option<String> {
    let r = &v["release"];
    let s = |k: &str| r[k].as_str().unwrap_or("").trim().to_string();
    (!r.is_null()).then(|| format!("【帶著問題放行】\n放行的人：{}\n理由：{}\n已知影響：{}", s("by"), s("reason"), s("impact")))
}

async fn finished(pool: &SqlitePool, pid: &str, round: &str) -> Result<()> {
    let r = rounds::find(pool, round).await?;
    if r.project_id != pid {
        return Err(Error::NotFound);
    }
    if r.active() || r.status == "cancelled" {
        return conflict("結果送出後才能把報告送到 ClickUp");
    }
    Ok(())
}

/// 這一輪的報告會送出什麼。
pub async fn preview_report(pool: &SqlitePool, pid: &str, project: &str, round: &str) -> Result<Value> {
    let c = ready(pool, pid).await?;
    finished(pool, pid, round).await?;
    let (v, t) = report_content(pool, pid, round, project, &c).await?;
    let base = report::file_name(&v);
    let files: Vec<String> = if c.brief { Vec::new() } else { FORMATS.iter().map(|f| format!("{base}.{f}")).collect() };
    Ok(json!({"name": t.name, "description": t.description, "files": files}))
}

/// 送出、失敗後重送、Task 不見了重建。
pub async fn send_report(pool: &SqlitePool, pid: &str, round: &str) -> Result<()> {
    ready(pool, pid).await?;
    finished(pool, pid, round).await?;
    let mut tx = begin(pool).await?;
    sqlx::query("DELETE FROM test_tracker_reports WHERE round_id = ? AND state = 'gone'").bind(round).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO test_tracker_reports(round_id, project_id) VALUES (?,?) ON CONFLICT(round_id) DO UPDATE SET stuck = 0, tries = 0, failing = NULL, error = NULL, next_at = 0, bad_files = '[]', dirty = dirty + 1").bind(round).bind(pid).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

// ---- 人的操作 ----

/// 這幾個問題會送出什麼。
pub async fn preview(pool: &SqlitePool, pid: &str, project: &str, ids: &[String]) -> Result<Vec<Value>> {
    let c = ready(pool, pid).await?;
    let mut out = Vec::new();
    for id in ids {
        let d = sendable(pool, pid, id).await?;
        let n = if c.brief { 0 } else { shots::of_defect(pool, id).await?.len() };
        let t = content(pool, &d, project, &c).await?;
        out.push(json!({"id": id, "name": t.name, "description": t.description, "shots": n}));
    }
    Ok(out)
}

async fn ready(pool: &SqlitePool, pid: &str) -> Result<Config> {
    match config(pool, pid).await?.filter(|c| c.enabled) {
        Some(c) if global(pool).await.enabled => Ok(c),
        _ => invalid("這個專案還沒有開啟 ClickUp"),
    }
}

async fn sendable(pool: &SqlitePool, pid: &str, id: &str) -> Result<Defect> {
    let d = defects::find(pool, id).await?;
    if d.project_id != pid {
        return Err(Error::NotFound);
    }
    if d.status == "closed" {
        return conflict(format!("{} 已經結案，不用送", d.label()));
    }
    if !d.round_id.is_empty() && rounds::find(pool, &d.round_id).await?.active() {
        return conflict("測試還在進行，結果送出後才能送到 ClickUp");
    }
    Ok(d)
}

/// 送出、失敗後重送、Task 不見了重建、取消「不送」，都是這個動作。
pub async fn send(pool: &SqlitePool, pid: &str, ids: &[String]) -> Result<()> {
    ready(pool, pid).await?;
    for id in ids {
        // 已經有 Task 的重送不受結案限制：可能就是結案沒送到。
        let linked: bool = sqlx::query_scalar("SELECT COUNT(*) FROM test_tracker_links WHERE defect_id = ? AND project_id = ? AND state IN ('linked','creating')").bind(id).bind(pid).fetch_one(pool).await.map(|n: i64| n > 0)?;
        if !linked {
            sendable(pool, pid, id).await?;
        }
    }
    let mut tx = begin(pool).await?;
    for id in ids {
        sqlx::query("DELETE FROM test_tracker_comments WHERE defect_id = ?1 AND EXISTS (SELECT 1 FROM test_tracker_links WHERE defect_id = ?1 AND state = 'gone')").bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM test_tracker_links WHERE defect_id = ? AND state = 'gone'").bind(id).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO test_tracker_links(defect_id, project_id) VALUES (?,?) ON CONFLICT(defect_id) DO UPDATE SET off = 0, stuck = 0, tries = 0, failing = NULL, error = NULL, next_at = 0, bad_files = '[]', dirty = dirty + 1").bind(id).bind(pid).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 這個問題不送；已經有 Task 的留著，只是不再更新。
pub async fn skip(pool: &SqlitePool, pid: &str, id: &str) -> Result<()> {
    if defects::find(pool, id).await?.project_id != pid {
        return Err(Error::NotFound);
    }
    let mut tx = begin(pool).await?;
    sqlx::query("INSERT INTO test_tracker_links(defect_id, project_id, off) VALUES (?,?,1) ON CONFLICT(defect_id) DO UPDATE SET off = 1").bind(id).bind(pid).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM test_tracker_comments WHERE defect_id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// 要人看一下的：問題 → {code, status}。
pub(crate) async fn reminders(pool: &SqlitePool, pid: &str) -> Result<HashMap<String, Value>> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT defect_id, reminder FROM test_tracker_links WHERE project_id = ? AND reminder IS NOT NULL AND off = 0").bind(pid).fetch_all(pool).await?;
    Ok(rows.into_iter().filter_map(|(id, r)| Some((id, serde_json::from_str(&r).ok()?))).collect())
}

pub(crate) async fn touch(c: &mut SqliteConnection, defect: &str) -> Result<()> {
    sqlx::query("UPDATE test_tracker_links SET dirty = dirty + 1 WHERE defect_id = ?").bind(defect).execute(c).await?;
    Ok(())
}

// ---- 給畫面看 ----

/// 專案頁需要的：有沒有開、哪裡有問題、每個問題的狀況。沒設定過是 `None`。
pub async fn project_view(pool: &SqlitePool, pid: &str) -> Result<Value> {
    let g = global(pool).await;
    let (c, problem): (Option<Config>, Option<String>) = match sqlx::query_as::<_, (String, Option<String>)>("SELECT config, problem FROM test_trackers WHERE project_id = ?").bind(pid).fetch_optional(pool).await? {
        Some((c, p)) => (serde_json::from_str(&c).ok(), p),
        None => (None, None),
    };
    let on = g.enabled && c.as_ref().is_some_and(|c| c.enabled);
    let rows: Vec<LinkRow> = sqlx::query_as("SELECT * FROM test_tracker_links WHERE project_id = ?").bind(pid).fetch_all(pool).await?;
    let links: serde_json::Map<String, Value> = rows
        .into_iter()
        .map(|l| {
            let state = if l.off { "off" } else if l.state == "gone" { "gone" } else if l.stuck { "failed" } else if l.state != "linked" { "waiting" } else { "linked" };
            let v = json!({"state": state, "url": l.url, "error": l.error, "bad_files": l.bad_files(), "reminder": l.reminder.as_ref().and_then(|r| serde_json::from_str::<Value>(r).ok())});
            (l.defect_id, v)
        })
        .collect();
    let rows: Vec<ReportRow> = sqlx::query_as("SELECT * FROM test_tracker_reports WHERE project_id = ?").bind(pid).fetch_all(pool).await?;
    let reports: serde_json::Map<String, Value> = rows
        .into_iter()
        .map(|r| {
            let state = if r.state == "gone" { "gone" } else if r.stuck { "failed" } else if r.state != "linked" { "waiting" } else { "linked" };
            (r.round_id, json!({"state": state, "url": r.url, "error": r.error, "bad_files": serde_json::from_str::<Value>(&r.bad_files).unwrap_or_default()}))
        })
        .collect();
    let checked: Option<i64> = match &c {
        Some(c) if c.pull => sqlx::query_scalar("SELECT done_at FROM test_tracker_polls WHERE list_id = ? AND done_at > 0").bind(&c.list_id).fetch_optional(pool).await?,
        _ => None,
    };
    Ok(json!({"on": on, "checked_at": checked, "global": g.enabled, "list_name": c.as_ref().map(|c| &c.list_name), "problem": if on { g.problem.or(problem) } else { None }, "links": links, "reports": reports, "config": c}))
}

pub async fn overview(pool: &SqlitePool, token: bool) -> Result<Value> {
    let g = global(pool).await;
    let n = |sql: &'static str| async move { sqlx::query_scalar::<_, i64>(sql).fetch_one(pool).await };
    let waiting = n("SELECT COUNT(*) FROM test_tracker_links WHERE off = 0 AND stuck = 0 AND state != 'gone' AND (state != 'linked' OR dirty > 0)").await?
        + n("SELECT COUNT(*) FROM test_tracker_reports WHERE stuck = 0 AND state != 'gone' AND (state != 'linked' OR dirty > 0)").await?;
    let failed = n("SELECT COUNT(*) FROM test_tracker_links WHERE off = 0 AND (stuck = 1 OR state = 'gone')").await? + n("SELECT COUNT(*) FROM test_tracker_reports WHERE stuck = 1 OR state = 'gone'").await?;
    Ok(json!({"enabled": g.enabled, "token": token, "user": g.user, "problem": g.problem, "waiting": waiting, "failed": failed}))
}

// ---- 背景送出 ----

#[derive(sqlx::FromRow)]
struct Log {
    id: i64,
    target_id: String,
    by_id: String,
    by_name: String,
    action: String,
    note: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct LinkRow {
    defect_id: String,
    state: String,
    list_id: String,
    task_id: String,
    url: String,
    off: bool,
    stuck: bool,
    dirty: i64,
    pushed: String,
    body: String,
    files: String,
    bad_files: String,
    error: Option<String>,
    tries: i64,
    failing: Option<i64>,
    attempt: i64,
    /// ClickUp 上的狀態，上次看到或改成的。
    remote: String,
    /// 有人動過，要去讀一次。
    look: bool,
    reminder: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ReportRow {
    round_id: String,
    state: String,
    list_id: String,
    task_id: String,
    url: String,
    stuck: bool,
    dirty: i64,
    released: bool,
    files: String,
    bad_files: String,
    error: Option<String>,
    tries: i64,
    failing: Option<i64>,
    attempt: i64,
}

/// 把報告做成檔案：（檔名, 類型, 內容），做不出來時說明原因。由 server 提供，因為 PDF 要用瀏覽器轉。
pub type Made = std::result::Result<(String, String, Vec<u8>), String>;
pub type Render<'a> = dyn Fn(Value, &'static str) -> Pin<Box<dyn Future<Output = Made> + Send + 'a>> + Send + std::marker::Sync + 'a;
const FORMATS: [&str; 2] = ["html", "pdf"];

/// 出錯時要記在哪一張表的哪一筆。
struct Target<'a> {
    table: &'static str,
    key: &'static str,
    id: &'a str,
    linked: bool,
    failing: Option<i64>,
    tries: i64,
}

impl LinkRow {
    fn bad_files(&self) -> Vec<String> {
        serde_json::from_str(&self.bad_files).unwrap_or_default()
    }
}

/// 把新的歷程變成留言。
async fn plan(pool: &SqlitePool) -> Result<bool> {
    let from: i64 = get_setting(pool, CURSOR).await?.and_then(|s| s.parse().ok()).unwrap_or(0);
    let Some(last) = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(id) FROM (SELECT id FROM test_log WHERE id > ? ORDER BY id LIMIT 2000)").bind(from).fetch_one(pool).await? else { return Ok(false) };
    let rows: Vec<Log> = sqlx::query_as("SELECT g.id, g.target_id, g.by_id, g.by_name, g.action, g.note FROM test_log g JOIN test_tracker_links l ON l.defect_id = g.target_id JOIN test_trackers t ON t.project_id = l.project_id AND json_extract(t.config, '$.enabled') WHERE g.id > ? AND g.id <= ? AND g.kind = 'defect' AND l.off = 0 ORDER BY g.id").bind(from).bind(last).fetch_all(pool).await?;
    let mut out = Vec::new();
    for l in &rows {
        out.push((l, comment(pool, l).await?));
    }
    let mut tx = begin(pool).await?;
    for (l, c) in out {
        debug_assert!(l.id > from);
        // 還沒建立 Task 的，內文就是最新的，不用補留言。
        if let Some((head, detail)) = c {
            sqlx::query("INSERT INTO test_tracker_comments(defect_id, head, detail) SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM test_tracker_links WHERE defect_id = ?1 AND state IN ('linked','creating'))").bind(&l.target_id).bind(head).bind(detail).execute(&mut *tx).await?;
        }
        touch(&mut tx, &l.target_id).await?;
    }
    let new = sqlx::query("INSERT OR IGNORE INTO test_tracker_reports(round_id, project_id) SELECT r.id, r.project_id FROM test_log g JOIN test_rounds r ON r.id = g.target_id JOIN test_trackers t ON t.project_id = r.project_id AND json_extract(t.config, '$.enabled') AND json_extract(t.config, '$.report') WHERE g.id > ? AND g.id <= ? AND g.kind = 'round' AND g.action IN ('passed','failed','known_issues')").bind(from).bind(last).execute(&mut *tx).await?.rows_affected();
    let freed = sqlx::query("UPDATE test_tracker_reports SET dirty = dirty + 1 WHERE round_id IN (SELECT target_id FROM test_log WHERE id > ? AND id <= ? AND kind = 'round' AND action = 'release')").bind(from).bind(last).execute(&mut *tx).await?.rows_affected();
    set_setting_in(&mut tx, CURSOR, &last.to_string()).await?;
    tx.commit().await?;
    Ok(!rows.is_empty() || new + freed > 0)
}

/// 新回報的問題排進來。
async fn enqueue(pool: &SqlitePool, pid: &str) -> Result<bool> {
    let n = sqlx::query(
        "INSERT OR IGNORE INTO test_tracker_links(defect_id, project_id)
         SELECT d.id, d.project_id FROM test_defects d JOIN test_trackers t ON t.project_id = d.project_id JOIN test_rounds r ON r.id = d.round_id
         WHERE d.project_id = ? AND d.no > t.since AND d.ext_id IS NULL AND d.status != 'closed' AND r.status NOT IN ('preparing','testing') ORDER BY d.no",
    ).bind(pid).execute(pool).await?.rows_affected();
    Ok(n > 0)
}

/// 這一輪不能再繼續送。
enum Halt {
    All,
    Project(String),
}

struct Sync<'a, 'r> {
    pool: &'a SqlitePool,
    api: &'a Client,
    root: &'a Path,
    render: &'a Render<'r>,
    /// List → 它的狀態。
    lists: HashMap<String, Vec<Status>>,
}

/// 一個 Task 同步到哪裡；出錯時說明原因。
enum Step {
    Done,
    /// 晚一點再回來看。
    Wait(i64),
}

type StepResult = std::result::Result<Step, Fail>;

enum Fail {
    Api(ApiError),
    Db(Error),
}
impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Self {
        Fail::Api(e)
    }
}
impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail::Db(e)
    }
}
impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Fail::Db(e.into())
    }
}

impl Sync<'_, '_> {
    async fn statuses(&mut self, list: &str) -> std::result::Result<Vec<Status>, ApiError> {
        if let Some(s) = self.lists.get(list) {
            return Ok(s.clone());
        }
        let s = self.api.list(list).await?.statuses;
        self.lists.insert(list.into(), s.clone());
        Ok(s)
    }

    async fn set(&self, id: &str, sql: &str) -> Result<()> {
        sqlx::query(&format!("UPDATE test_tracker_links SET {sql} WHERE defect_id = ?")).bind(id).execute(self.pool).await?;
        Ok(())
    }

    async fn link(&self, l: &mut LinkRow, t: super::clickup::Task, list: &str) -> Result<()> {
        sqlx::query("UPDATE test_tracker_links SET state = 'linked', task_id = ?, url = ?, list_id = ?, looked_at = ? WHERE defect_id = ?").bind(&t.id).bind(&t.url).bind(list).bind(now()).bind(&l.defect_id).execute(self.pool).await?;
        (l.state, l.task_id, l.url, l.list_id) = ("linked".into(), t.id, t.url, list.into());
        Ok(())
    }

    /// 送過的內容記下來，下次一樣就不再送。
    async fn sent(&self, l: &mut LinkRow, body: String, pushed: Option<&str>, status: Option<&String>) -> Result<()> {
        let pushed = pushed.map_or(l.pushed.clone(), str::to_string);
        // 問題往前走了，之前的提醒就不用再看。
        if pushed != l.pushed {
            l.reminder = None;
        }
        if let Some(s) = status {
            l.remote = s.clone();
        }
        sqlx::query("UPDATE test_tracker_links SET body = ?, pushed = ?, remote = ?, reminder = ? WHERE defect_id = ?").bind(&body).bind(&pushed).bind(&l.remote).bind(&l.reminder).bind(&l.defect_id).execute(self.pool).await?;
        (l.body, l.pushed) = (body, pushed);
        Ok(())
    }

    async fn one(&mut self, l: &mut LinkRow, d: &Defect, project: &str, c: &Config) -> StepResult {
        let want = content(self.pool, d, project, c).await?;
        let now_at = stage(&d.status);
        if l.state == "creating" {
            // 上次建立沒收到回應：先找，找不到而且夠久了才重建。
            match self.api.find(&l.list_id, l.attempt - 3600, &mark(&d.id), &want.name).await? {
                Some(t) => {
                    let list = l.list_id.clone();
                    self.link(l, t, &list).await?;
                }
                None if now() - l.attempt < LOST => return Ok(Step::Wait(30)),
                None => {
                    self.set(&d.id, "state = 'new'").await?;
                    l.state = "new".into();
                }
            }
        }
        let list = if l.state == "linked" { l.list_id.clone() } else { c.list_id.clone() };
        let available = self.statuses(&list).await?;
        let named = c.statuses.get(now_at).filter(|s| !s.is_empty());
        let name = named.filter(|s| has(&available, s));
        // 設定的狀態不見了：先不改，等管理員重新對應。換過 List 的舊 Task 沒有對應的狀態，就只留言。
        let lost = named.is_some() && name.is_none() && list == c.list_id;
        let pushed = (!lost).then_some(now_at);
        if l.state == "new" {
            if d.status == "closed" {
                sqlx::query("DELETE FROM test_tracker_links WHERE defect_id = ?").bind(&d.id).execute(self.pool).await?;
                return Ok(Step::Done);
            }
            let mut body = json!({"name": want.name, "description": want.description});
            if let Some(p) = want.priority {
                body["priority"] = json!(p);
            }
            if let Some(s) = name {
                body["status"] = json!(s);
            }
            // 先記下「正在建立」再送：中途當掉也知道要先去找。
            sqlx::query("UPDATE test_tracker_links SET state = 'creating', attempt = ?, list_id = ? WHERE defect_id = ?").bind(now()).bind(&list).bind(&d.id).execute(self.pool).await?;
            match self.api.create(&list, &body).await {
                Ok(t) => self.link(l, t, &list).await?,
                Err(e @ ApiError::Later { sent: true, .. }) => return Err(e.into()),
                Err(e) => {
                    self.set(&d.id, "state = 'new'").await?;
                    // 建立時的找不到，是 List 不見了。
                    return Err(if e == ApiError::NotFound { ApiError::Auth("找不到 List".into()) } else { e }.into());
                }
            }
            self.sent(l, want.hash(), pushed, name).await?;
        }
        let moved = !lost && l.pushed != now_at;
        if l.body != want.hash() || moved {
            let mut body = json!({});
            if l.body != want.hash() {
                body = json!({"name": want.name, "description": want.description, "priority": want.priority});
            }
            // 工程師已經改成意思一樣的狀態，就不和他搶。停在「完成」例外：還沒結案，要看得出來。
            let fits = c.pull && name.is_some_and(|n| {
                let means = match c.means(&l.remote) { "fixed" | "cannot_reproduce" | "not_a_bug" => "retest", m => m };
                let finished = c.statuses.get("closed").is_some_and(|s| same(s, &l.remote));
                same(n, &l.remote) || (means == now_at && !finished)
            });
            let status = name.filter(|_| moved && !fits);
            if let Some(s) = status {
                body["status"] = json!(s);
            }
            if body.as_object().is_some_and(|b| !b.is_empty()) {
                self.api.update(&l.task_id, &body).await?;
            }
            self.sent(l, want.hash(), pushed, status).await?;
        }
        if !c.brief {
            self.files(l).await?;
        }
        let list: Vec<(i64, String, String)> = sqlx::query_as("SELECT id, head, detail FROM test_tracker_comments WHERE defect_id = ? ORDER BY id").bind(&d.id).fetch_all(self.pool).await?;
        for (id, head, detail) in list {
            let text = if c.brief || detail.is_empty() { head } else { format!("{head}\n{detail}") };
            self.api.comment(&l.task_id, &format!("{text}\n{SIGN}")).await?;
            sqlx::query("DELETE FROM test_tracker_comments WHERE id = ?").bind(id).execute(self.pool).await?;
        }
        Ok(if lost { Step::Wait(RECHECK) } else { Step::Done })
    }

    async fn testing_now(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE i.defect_id = ? AND i.result != 'known' AND r.status = 'testing'").bind(id).fetch_one(self.pool).await? > 0)
    }

    /// 這一次修正的說明：最後一次改回待修正之後，最新的一則。
    async fn said(&self, task: &str) -> std::result::Result<Option<Said>, ApiError> {
        let mut last: Option<Note> = None;
        for _ in 0..4 {
            let list = self.api.notes(task, last.as_ref()).await?;
            for n in &list {
                if ours(&n.text) && n.text.contains(REOPENED) {
                    return Ok(None);
                }
                if let Some(s) = parse_note(&n.text) {
                    return Ok(Some(s));
                }
            }
            if list.len() < 25 {
                break;
            }
            last = list.into_iter().last();
        }
        Ok(None)
    }

    /// 讀 Task 現在的狀態；和上次不同就是工程師改的，照規則處理。
    async fn receive(&self, l: &mut LinkRow, d: &Defect, c: &Config) -> std::result::Result<(), Fail> {
        let t: Remote = self.api.task(&l.task_id).await?;
        let list = if t.list.is_empty() { l.list_id.clone() } else { t.list.clone() };
        let busy = self.testing_now(&d.id).await?;
        let by = Actor { id: CLICKUP.into(), name: if t.who.is_empty() { "ClickUp".into() } else { format!("ClickUp（{}）", crate::integration::cut(&t.who.join("、"), 60)) } };
        let known = if l.remote.is_empty() { c.statuses.get(&l.pushed).cloned().unwrap_or_else(|| t.status.clone()) } else { l.remote.clone() };
        let mut seen = known.clone();
        if !same(&known, &t.status) && !busy {
            match self.apply(l, d, c, &t, &by).await {
                // 剛好被別人改掉，或現在還不能處理：先不記，之後再看。
                Err(Fail::Db(Error::Conflict(_))) => {}
                Err(e) => return Err(e),
                Ok(reminder) => {
                    seen = t.status.clone();
                    l.reminder = reminder.map(|code| json!({"code": code, "status": t.status}).to_string());
                }
            }
        } else if let Some(f) = d.fix.as_ref().filter(|f| d.status == "retest" && !busy && incomplete(f)) {
            if let Some(s) = self.said(&l.task_id).await? {
                let take = |old: &str, new: String| if (old.is_empty() || old == MISSING) && !new.is_empty() { new } else { old.to_string() };
                let mut full = FixReport { reason: take(&f.reason, s.reason), ..f.clone() };
                if f.result == "fixed" {
                    (full.version, full.impact, full.tests) = (take(&f.version, s.version), take(&f.impact, s.impact), take(&f.tests, s.tests));
                }
                if full != *f {
                    defects::fill(self.pool, &d.id, &full, &by).await?;
                }
            }
        }
        sqlx::query("UPDATE test_tracker_links SET look = 0, looked_at = ?, remote = ?, reminder = ?, list_id = ? WHERE defect_id = ?").bind(now()).bind(&seen).bind(&l.reminder).bind(&list).bind(&d.id).execute(self.pool).await?;
        (l.look, l.remote, l.list_id) = (false, seen, list);
        Ok(())
    }

    /// 回傳要提醒人的原因。無論如何都不會結案。
    async fn apply(&self, l: &LinkRow, d: &Defect, c: &Config, t: &Remote, by: &Actor) -> std::result::Result<Option<&'static str>, Fail> {
        let means = c.means(&t.status);
        let code = match (d.status.as_str(), means) {
            (_, "") => return Ok(None),
            ("open", "fixing") => {
                defects::start(self.pool, &d.id, by).await?;
                return Ok(None);
            }
            ("open" | "fixing", "fixed" | "cannot_reproduce" | "not_a_bug") => {
                let s = self.said(&l.task_id).await?.unwrap_or_default();
                let or = |v: String| if v.is_empty() { MISSING.to_string() } else { v };
                let mut f = FixReport { result: means.into(), reason: or(s.reason), by: by.name.clone(), at: now(), source: CLICKUP.into(), ..Default::default() };
                if means == "fixed" {
                    (f.version, f.impact, f.tests) = (s.version, s.impact, or(s.tests));
                }
                defects::accept(self.pool, &d.id, f, by).await?;
                return Ok(None);
            }
            ("fixing", "open") if d.card_id.is_none() => {
                defects::let_go(self.pool, &d.id, by).await?;
                return Ok(None);
            }
            ("fixing", "open") => "ai",
            ("retest", "open" | "fixing") => "reopened",
            ("closed", "open" | "fixing") => {
                self.api.comment(&l.task_id, &format!("測試中心的這個問題已經結案，重新打開不會改變它。如果又發生，請測試人員回報新的問題。\n{SIGN}")).await?;
                return Ok(None);
            }
            ("open" | "fixing" | "retest", "remind") => "asked",
            ("open" | "fixing" | "retest" | "closed", _) => return Ok(None),
            _ => "held",
        };
        log(&mut *self.pool.acquire().await?, "defect", &d.id, by, "clash", &t.status).await?;
        Ok(Some(code))
    }

    /// 查每個 List 有哪些 Task 更新過，記下要去讀的。清單可能是舊的，所以只當作提示，不直接照做。
    async fn poll(&self) -> Result<Option<(ApiError, String)>> {
        let lists: Vec<(String, i64)> = sqlx::query_as("SELECT l.list_id, MIN(l.attempt) FROM test_tracker_links l JOIN test_trackers t ON t.project_id = l.project_id WHERE l.state = 'linked' AND l.off = 0 AND json_extract(t.config, '$.enabled') AND json_extract(t.config, '$.pull') GROUP BY l.list_id").fetch_all(self.pool).await?;
        for (list, first) in lists {
            sqlx::query("INSERT OR IGNORE INTO test_tracker_polls(list_id) VALUES (?)").bind(&list).execute(self.pool).await?;
            let (cursor, mut high, mut page, next_at): (i64, i64, i64, i64) = sqlx::query_as("SELECT cursor, high, page, next_at FROM test_tracker_polls WHERE list_id = ?").bind(&list).fetch_one(self.pool).await?;
            if next_at > now() {
                continue;
            }
            // 第一次從最早的 Task 前一天開始。
            let since = if cursor > 0 { cursor - OVERLAP * 1000 } else { (first - 86_400) * 1000 };
            loop {
                let (tasks, last) = match self.api.changed(&list, since, page).await {
                    Ok(v) => v,
                    Err(e) => {
                        if !matches!(e, ApiError::Paced | ApiError::Limited(_)) {
                            sqlx::query("UPDATE test_tracker_polls SET next_at = ? WHERE list_id = ?").bind(now() + RECHECK).bind(&list).execute(self.pool).await?;
                        }
                        return Ok(Some((e, list)));
                    }
                };
                for t in tasks {
                    high = high.max(t.updated);
                    // 狀態不同，或說明還沒補齊的，才去讀。
                    sqlx::query("UPDATE test_tracker_links SET look = 1 WHERE task_id = ?1 AND state = 'linked' AND (lower(remote) != lower(?2) OR defect_id IN (SELECT id FROM test_defects WHERE status = 'retest' AND fix LIKE '%\"source\":\"clickup\"%' AND (fix LIKE '%\"version\":\"\"%' OR fix LIKE '%' || ?3 || '%')))").bind(&t.id).bind(&t.status).bind(MISSING).execute(self.pool).await?;
                }
                page = if last { 0 } else { page + 1 };
                sqlx::query("UPDATE test_tracker_polls SET cursor = ?, high = ?, page = ?, next_at = ?, done_at = CASE WHEN ? THEN ? ELSE done_at END WHERE list_id = ?")
                    .bind(if last { high.max(cursor) } else { cursor }).bind(high).bind(page).bind(if last { now() + POLL } else { 0 }).bind(last).bind(now()).bind(&list).execute(self.pool).await?;
                if last {
                    break;
                }
            }
        }
        Ok(None)
    }

    /// 補上還沒送的截圖。用內容認，匯入時換過編號的同一張圖不會重送。
    async fn files(&self, l: &mut LinkRow) -> std::result::Result<(), Fail> {
        let mut done: Vec<String> = serde_json::from_str(&l.files).unwrap_or_default();
        let mut bad = l.bad_files();
        for s in shots::of_defect(self.pool, &l.defect_id).await? {
            if done.contains(&s.sha256) || bad.contains(&s.name) {
                continue;
            }
            let sent = match tokio::fs::read(shots::path(self.root, &s.id)).await {
                Ok(bytes) => self.api.attach(&l.task_id, &s.name, &s.mime, bytes).await,
                Err(_) => Err(ApiError::Rejected("server 上讀不到這張截圖".into())),
            };
            match sent {
                Ok(()) => done.push(s.sha256),
                // 一張圖有問題不影響其他的。
                Err(ApiError::Rejected(_)) => bad.push(s.name),
                Err(e) => return Err(e.into()),
            }
            let json = |v: &Vec<String>| serde_json::to_string(v).unwrap_or_default();
            sqlx::query("UPDATE test_tracker_links SET files = ?, bad_files = ? WHERE defect_id = ?").bind(json(&done)).bind(json(&bad)).bind(&l.defect_id).execute(self.pool).await?;
        }
        Ok(())
    }

    /// 處理一個問題並記下結果。
    async fn run(&mut self, l: &mut LinkRow, project: &str, c: &Config) -> Result<Option<Halt>> {
        let mut d = defects::find(self.pool, &l.defect_id).await?;
        // 要改對方的狀態之前也先讀：工程師可能剛改過。
        let first = if c.pull && l.state == "linked" && (l.look || stage(&d.status) != l.pushed) {
            let r = self.receive(l, &d, c).await;
            d = defects::find(self.pool, &l.defect_id).await?;
            r
        } else {
            Ok(())
        };
        let done = match first {
            Ok(()) => self.one(l, &d, project, c).await,
            Err(e) => Err(e),
        };
        let e = match done {
            Ok(step) => {
                // 途中又有變動（dirty 不同）就留著，下一輪再做。
                let (dirty, next) = match step { Step::Done => (l.dirty, 0), Step::Wait(s) => (0, now() + s) };
                sqlx::query("UPDATE test_tracker_links SET dirty = dirty - ?, seen = ?, next_at = ?, tries = 0, failing = NULL, error = NULL WHERE defect_id = ?").bind(dirty).bind(d.updated_at).bind(next).bind(&d.id).execute(self.pool).await?;
                return Ok(None);
            }
            Err(Fail::Db(e)) => return Err(e),
            Err(Fail::Api(e)) => e,
        };
        self.failed(e, Target { table: "test_tracker_links", key: "defect_id", id: &d.id, linked: l.state == "linked", failing: l.failing, tries: l.tries }, c).await
    }

    /// 一輪的報告：建立 Task、附上檔案；之後帶著問題放行時補上。
    async fn report(&self, r: &mut ReportRow, pid: &str, project: &str, c: &Config) -> std::result::Result<Step, Fail> {
        let (v, want) = report_content(self.pool, pid, &r.round_id, project, c).await?;
        let note = released(&v);
        if r.state == "creating" {
            match self.api.find(&r.list_id, r.attempt - 3600, &mark(&r.round_id), &want.name).await? {
                Some(t) => {
                    sqlx::query("UPDATE test_tracker_reports SET state = 'linked', task_id = ?, url = ? WHERE round_id = ?").bind(&t.id).bind(&t.url).bind(&r.round_id).execute(self.pool).await?;
                    (r.state, r.task_id) = ("linked".into(), t.id);
                }
                None if now() - r.attempt < LOST => return Ok(Step::Wait(30)),
                None => r.state = "new".into(),
            }
        }
        if r.state == "new" {
            sqlx::query("UPDATE test_tracker_reports SET state = 'creating', attempt = ?, list_id = ? WHERE round_id = ?").bind(now()).bind(&c.list_id).bind(&r.round_id).execute(self.pool).await?;
            match self.api.create(&c.list_id, &json!({"name": want.name, "description": want.description})).await {
                Ok(t) => {
                    sqlx::query("UPDATE test_tracker_reports SET state = 'linked', task_id = ?, url = ?, released = ? WHERE round_id = ?").bind(&t.id).bind(&t.url).bind(note.is_some()).bind(&r.round_id).execute(self.pool).await?;
                    (r.state, r.task_id, r.released) = ("linked".into(), t.id, note.is_some());
                }
                Err(e @ ApiError::Later { sent: true, .. }) => return Err(e.into()),
                Err(e) => {
                    sqlx::query("UPDATE test_tracker_reports SET state = 'new' WHERE round_id = ?").bind(&r.round_id).execute(self.pool).await?;
                    return Err(if e == ApiError::NotFound { ApiError::Auth("找不到 List".into()) } else { e }.into());
                }
            }
        }
        if let Some(text) = note.filter(|_| !r.released) {
            self.api.update(&r.task_id, &json!({"name": want.name, "description": want.description})).await?;
            let text = if c.brief { "已決定帶著問題放行".into() } else { text };
            self.api.comment(&r.task_id, &format!("{text}\n{SIGN}")).await?;
            sqlx::query("UPDATE test_tracker_reports SET released = 1 WHERE round_id = ?").bind(&r.round_id).execute(self.pool).await?;
            r.released = true;
        }
        if c.brief {
            return Ok(Step::Done);
        }
        let mut done: Vec<String> = serde_json::from_str(&r.files).unwrap_or_default();
        let mut bad: Vec<String> = serde_json::from_str(&r.bad_files).unwrap_or_default();
        for f in FORMATS {
            let label = f.to_uppercase();
            if done.iter().any(|d| d == f) || bad.iter().any(|b| b.starts_with(&label)) {
                continue;
            }
            match (self.render)(v.clone(), f).await {
                Ok((name, mime, bytes)) => match self.api.attach(&r.task_id, &name, &mime, bytes).await {
                    Ok(()) => done.push(f.into()),
                    Err(ApiError::Rejected(m)) => bad.push(format!("{label}（{m}）")),
                    Err(e) => return Err(e.into()),
                },
                // 例如沒有瀏覽器可以轉 PDF：另一種格式照送。
                Err(m) => bad.push(format!("{label}（{m}）")),
            }
            let json = |v: &Vec<String>| serde_json::to_string(v).unwrap_or_default();
            sqlx::query("UPDATE test_tracker_reports SET files = ?, bad_files = ? WHERE round_id = ?").bind(json(&done)).bind(json(&bad)).bind(&r.round_id).execute(self.pool).await?;
        }
        Ok(Step::Done)
    }

    async fn run_report(&self, r: &mut ReportRow, pid: &str, project: &str, c: &Config) -> Result<Option<Halt>> {
        let e = match self.report(r, pid, project, c).await {
            Ok(step) => {
                let (dirty, next) = match step { Step::Done => (r.dirty, 0), Step::Wait(s) => (0, now() + s) };
                sqlx::query("UPDATE test_tracker_reports SET dirty = dirty - ?, next_at = ?, tries = 0, failing = NULL, error = NULL WHERE round_id = ?").bind(dirty).bind(next).bind(&r.round_id).execute(self.pool).await?;
                return Ok(None);
            }
            Err(Fail::Db(e)) => return Err(e),
            Err(Fail::Api(e)) => e,
        };
        self.failed(e, Target { table: "test_tracker_reports", key: "round_id", id: &r.round_id, linked: r.state == "linked", failing: r.failing, tries: r.tries }, c).await
    }

    /// 記下為什麼沒送到，並決定要停到什麼程度。
    async fn failed(&self, e: ApiError, t: Target<'_>, c: &Config) -> Result<Option<Halt>> {
        let sql = |set: &str| format!("UPDATE {} SET {set} WHERE {} = ?", t.table, t.key);
        match e {
            ApiError::Paced => Ok(Some(Halt::All)),
            ApiError::Limited(at) => {
                put_global(self.pool, &Global { wait_until: at, ..global(self.pool).await }).await?;
                Ok(Some(Halt::All))
            }
            // token 整個失效，還是只有這個 List 看不到？
            ApiError::Auth(_) => match self.api.user().await {
                Err(ApiError::Auth(_)) => {
                    put_global(self.pool, &Global { problem: Some(DEAD.into()), ..global(self.pool).await }).await?;
                    Ok(Some(Halt::All))
                }
                // List 讀得到，是這一個 Task 看不到（例如搬到私人的地方）：只停它。
                Ok(_) if t.linked && self.api.list(&c.list_id).await.is_ok() => {
                    sqlx::query(&sql("stuck = 1, error = '這個 Task 讀不到，可能搬到 token 的帳號沒有權限的地方'")).bind(t.id).execute(self.pool).await?;
                    Ok(None)
                }
                Ok(_) => Ok(Some(Halt::Project(format!("讀不到 ClickUp 的 List「{}」，可能被刪除，或 token 的帳號沒有權限", c.list_name)))),
                Err(_) => Ok(Some(Halt::All)),
            },
            ApiError::NotFound if t.linked => {
                sqlx::query(&sql("state = 'gone', error = NULL")).bind(t.id).execute(self.pool).await?;
                Ok(None)
            }
            ApiError::NotFound => Ok(Some(Halt::Project(format!("ClickUp 上找不到 List「{}」", c.list_name)))),
            ApiError::Rejected(_) | ApiError::Later { .. } => {
                let since = t.failing.unwrap_or_else(now);
                let stuck = matches!(e, ApiError::Rejected(_)) || now() - since > GIVE_UP;
                let wait = (30i64 << t.tries.min(7)).min(3600);
                sqlx::query(&sql("stuck = ?, error = ?, tries = tries + 1, failing = ?, next_at = ?")).bind(stuck).bind(e.text()).bind(since).bind(now() + wait).bind(t.id).execute(self.pool).await?;
                Ok(None)
            }
        }
    }
}

/// 跑一次。回傳畫面要不要更新。`names`＝專案 id → 名稱。
pub async fn tick(pool: &SqlitePool, api: &Client, root: &Path, names: &HashMap<String, String>, render: &Render<'_>) -> Result<bool> {
    let g = global(pool).await;
    if !g.enabled {
        return Ok(false);
    }
    let mut changed = plan(pool).await?;
    let mut sync = Sync { pool, api, root, render, lists: HashMap::new() };
    let mut halted = g.problem.is_some() || g.wait_until > now();
    if !halted {
        sqlx::query("UPDATE test_tracker_links SET look = 1 WHERE defect_id IN (SELECT l.defect_id FROM test_tracker_links l JOIN test_trackers t ON t.project_id = l.project_id JOIN test_defects d ON d.id = l.defect_id WHERE l.state = 'linked' AND l.off = 0 AND l.stuck = 0 AND l.look = 0 AND l.looked_at < ? AND d.status != 'closed' AND json_extract(t.config, '$.enabled') AND json_extract(t.config, '$.pull') ORDER BY l.looked_at LIMIT 3)").bind(now() - AGE).execute(pool).await?;
        match sync.poll().await? {
            None => {}
            Some((ApiError::Limited(at), _)) => {
                put_global(pool, &Global { wait_until: at, ..g.clone() }).await?;
                halted = true;
            }
            Some((ApiError::Paced, _)) => halted = true,
            Some((ApiError::Auth(_), _)) if matches!(api.user().await, Err(ApiError::Auth(_))) => {
                put_global(pool, &Global { problem: Some(DEAD.into()), ..g.clone() }).await?;
                (halted, changed) = (true, true);
            }
            // 正在用的 List 讀不到，才是這個專案的問題；舊的 List 不見了不影響。
            Some((ApiError::Auth(_) | ApiError::NotFound, list)) => {
                let n = sqlx::query("UPDATE test_trackers SET problem = ?, next_at = ? WHERE json_extract(config, '$.list_id') = ? AND json_extract(config, '$.enabled')").bind(format!("{NO_LIST}，可能被刪除，或 token 的帳號沒有權限")).bind(now() + RECHECK).bind(&list).execute(pool).await?.rows_affected();
                changed |= n > 0;
            }
            Some(_) => {}
        }
    }
    let trackers: Vec<(String, String, i64, Option<String>)> = sqlx::query_as("SELECT project_id, config, next_at, problem FROM test_trackers").fetch_all(pool).await?;
    for (pid, config, next_at, problem) in trackers {
        let (Some(c), Some(name)) = (serde_json::from_str::<Config>(&config).ok().filter(|c| c.enabled), names.get(&pid)) else { continue };
        if c.auto {
            changed |= enqueue(pool, &pid).await?;
        }
        if halted || next_at > now() {
            continue;
        }
        let work: Vec<LinkRow> = sqlx::query_as("SELECT l.* FROM test_tracker_links l JOIN test_defects d ON d.id = l.defect_id WHERE l.project_id = ? AND l.off = 0 AND l.stuck = 0 AND l.state != 'gone' AND l.next_at <= ? AND (l.dirty > 0 OR l.look > 0 OR l.seen != d.updated_at) ORDER BY l.next_at, d.no LIMIT 50").bind(&pid).bind(now()).fetch_all(pool).await?;
        let mut trouble = None;
        // 上次讀不到 List：沒有要送的東西也再看一次，好了就不再提醒。
        if problem.as_ref().is_some_and(|p| p.starts_with(NO_LIST)) {
            let _ = sync.statuses(&c.list_id).await;
        }
        for mut l in work {
            changed = true;
            match sync.run(&mut l, name, &c).await? {
                None => {}
                Some(Halt::All) => {
                    halted = true;
                    break;
                }
                Some(Halt::Project(p)) => {
                    trouble = Some(p);
                    break;
                }
            }
        }
        if !halted && trouble.is_none() {
            // 問題先送，報告裡才有它們的連結。
            let work: Vec<ReportRow> = sqlx::query_as("SELECT p.* FROM test_tracker_reports p JOIN test_rounds r ON r.id = p.round_id WHERE p.project_id = ? AND p.stuck = 0 AND p.state != 'gone' AND p.next_at <= ? AND p.dirty > 0 ORDER BY p.next_at, r.no LIMIT 10").bind(&pid).bind(now()).fetch_all(pool).await?;
            for mut r in work {
                changed = true;
                match sync.run_report(&mut r, &pid, name, &c).await? {
                    None => {}
                    Some(Halt::All) => {
                        halted = true;
                        break;
                    }
                    Some(Halt::Project(p)) => {
                        trouble = Some(p);
                        break;
                    }
                }
            }
        }
        let stopped = trouble.is_some();
        // 這一輪有讀到 List 才知道狀態還在不在；沒讀到就維持原本的判斷。
        if trouble.is_none() {
            trouble = match sync.lists.get(&c.list_id) {
                Some(s) => missing(&c, s).map(|s| format!("ClickUp 的 List 已經沒有「{s}」這個狀態，請管理員重新對應")),
                None => problem.clone(),
            };
        }
        if trouble != problem || stopped {
            sqlx::query("UPDATE test_trackers SET problem = ?, next_at = ? WHERE project_id = ?").bind(&trouble).bind(if stopped { now() + RECHECK } else { 0 }).bind(&pid).execute(pool).await?;
            changed |= trouble != problem;
        }
    }
    Ok(changed)
}

pub(crate) async fn purge(c: &mut SqliteConnection, pid: &str) -> Result<()> {
    for sql in [
        "DELETE FROM test_tracker_comments WHERE defect_id IN (SELECT defect_id FROM test_tracker_links WHERE project_id = ?)",
        "DELETE FROM test_tracker_links WHERE project_id = ?",
        "DELETE FROM test_tracker_reports WHERE project_id = ?",
        "DELETE FROM test_trackers WHERE project_id = ?",
    ] {
        sqlx::query(sql).bind(pid).execute(&mut *c).await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "tracker_tests.rs"]
mod tests;
