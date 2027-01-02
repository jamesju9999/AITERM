//! 測試中心的通知：從歷程（`test_log`）產生，交給訊息平台的寄件佇列送出。
//! 先和「讀到哪一筆」一起寫進 `test_notices` 再送：當掉不會漏，也不會重複。
use super::defects::{self, Defect};
use super::people::{self, TeamRole};
use super::rounds::{self, Item, Round};
use super::rules::FixReport;
use super::{begin, invalid, now, Actor, Error, Result};
use crate::integration::outbox::{Link, MessageReq};
use crate::integration::store::{self as hub_store, System, SystemConfig, TEST_CENTER};
use crate::integration::{self, ApiErr, Hub, CHANNELS, EMAIL, LINE, TEAMS, TELEGRAM};
use crate::store::{get_setting, set_setting, set_setting_in};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const CURSOR: &str = "testing_notify_cursor";
const DAY: i64 = 86_400;
/// 訊息平台暫時不能收時，最久等這麼久。
const GIVE_UP: i64 = 3600;
const KEEP: i64 = 90 * DAY;

/// 每個專案可以各自關掉的通知。
pub const EVENTS: [&str; 6] = ["ready", "assigned", "done", "result", "handled", "due"];

impl From<ApiErr> for Error {
    fn from(e: ApiErr) -> Self {
        match e.status {
            403 => Error::Forbidden,
            404 => Error::NotFound,
            409 => Error::Conflict(e.msg),
            _ => Error::Invalid(e.msg),
        }
    }
}

// ---- 設定 ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Global {
    pub enabled: bool,
    pub channels: Vec<String>,
    /// LINE 每月最多用掉幾則。
    pub line_monthly_cap: i64,
}

impl Default for Global {
    fn default() -> Self {
        Self { enabled: false, channels: vec![TEAMS.into(), TELEGRAM.into(), EMAIL.into()], line_monthly_cap: 200 }
    }
}

pub async fn global(pool: &SqlitePool) -> Result<Global> {
    Ok(hub_store::system(pool, TEST_CENTER).await?.map(|s| Global { enabled: s.enabled, channels: s.config.channels, line_monthly_cap: s.config.line_monthly_cap }).unwrap_or_default())
}

pub async fn save_global(pool: &SqlitePool, g: &Global) -> Result<()> {
    if g.enabled && !g.channels.iter().any(|c| CHANNELS.contains(&c.as_str())) {
        return invalid("至少要選一個管道");
    }
    if g.channels.iter().any(|c| c == LINE) && g.line_monthly_cap < 1 {
        return invalid("開放 LINE 時要設定每月上限（至少 1 則）");
    }
    let was = global(pool).await?.enabled;
    let config = SystemConfig { notify: true, channels: g.channels.clone(), line_monthly_cap: g.line_monthly_cap, ..Default::default() };
    let mut tx = begin(pool).await?;
    hub_store::save_test_center(&mut tx, g.enabled, config, now()).await?;
    if g.enabled && !was {
        // 剛開啟：之前的事不補發。
        let last: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM test_log").fetch_one(&mut *tx).await?;
        set_setting_in(&mut tx, CURSOR, &last.to_string()).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    /// 訊息平台登記的群組代號。
    pub groups: Vec<String>,
    /// 要通知的工程師（訊息平台的人員 id）。
    pub engineers: Vec<String>,
    /// 關掉的通知。
    pub off: Vec<String>,
}

pub async fn project(pool: &SqlitePool, pid: &str) -> Project {
    get_setting(pool, &format!("testing_notify:{pid}")).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub async fn save_project(pool: &SqlitePool, pid: &str, p: &Project) -> Result<()> {
    if p.off.iter().any(|e| !EVENTS.contains(&e.as_str())) {
        return invalid("通知的種類不正確");
    }
    for g in &p.groups {
        if hub_store::target(pool, g).await?.is_none() {
            return invalid(format!("訊息平台裡沒有「{g}」這個群組"));
        }
    }
    for id in &p.engineers {
        if hub_store::person_by_id(pool, id).await?.is_none() {
            return invalid("訊息平台裡沒有這個人，請重新選擇");
        }
    }
    Ok(set_setting(pool, &format!("testing_notify:{pid}"), &serde_json::to_string(p).unwrap_or_default()).await?)
}

// ---- 產生通知 ----

/// 收件人：代號與顯示名稱。沒有通知帳號的人代號是空的，留下紀錄讓管理員看得到。
type To = (String, String);

struct Draft {
    key: String,
    project: String,
    event: &'static str,
    /// 收件人 → 內容。
    people: BTreeMap<To, String>,
    group: Option<String>,
    url: String,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    kind: String,
    target_id: String,
    by_id: String,
    by_name: String,
    action: String,
    note: String,
}

struct Crew(Vec<(String, String, TeamRole, Option<String>)>);

impl Crew {
    async fn load(pool: &SqlitePool, pid: &str) -> Result<Self> {
        let mut out = Vec::new();
        let list = people::testers(pool).await?;
        for c in people::crew(pool, pid).await? {
            let person = list.iter().find(|t| t.id == c.id).and_then(|t| t.person_id.clone());
            out.push((c.id, c.name, if c.role == "lead" { TeamRole::Lead } else { TeamRole::Tester }, person));
        }
        Ok(Self(out))
    }
    fn to(&self, pick: impl Fn(&str, TeamRole) -> bool) -> Vec<To> {
        self.0.iter().filter(|(id, _, role, _)| pick(id, *role)).map(|(_, name, _, p)| (p.as_ref().map(|p| format!("person:{p}")).unwrap_or_default(), name.clone())).collect()
    }
    fn leads(&self, except: &str) -> Vec<To> {
        self.to(|id, role| role == TeamRole::Lead && id != except)
    }
}

fn clock(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(ts, 0).single().map(|t| t.format("%m/%d %H:%M").to_string()).unwrap_or_default()
}

fn cut(s: &str) -> String {
    integration::cut(s.trim(), 300)
}

fn same(list: Vec<To>, text: &str) -> BTreeMap<To, String> {
    list.into_iter().map(|t| (t, text.to_string())).collect()
}

/// 名稱後面接版本；還沒填版本時用輪次。
fn title(name: &str, r: &Round) -> String {
    if r.version.is_empty() { format!("{name} 第 {} 輪", r.no) } else { format!("{name} {}", r.version) }
}

async fn engineers(pool: &SqlitePool, p: &Project) -> Result<Vec<To>> {
    let mut out = Vec::new();
    for id in &p.engineers {
        if let Some(x) = hub_store::person_by_id(pool, id).await? {
            out.push((format!("person:{}", x.id), x.display_name));
        }
    }
    Ok(out)
}

/// 這一輪目前的內容；已經刪掉就是 `None`。
async fn load(pool: &SqlitePool, id: &str) -> Result<Option<(Round, Vec<Item>)>> {
    let mut c = pool.acquire().await?;
    match rounds::get(&mut c, id).await {
        Ok(r) => {
            let items = rounds::items(&mut c, id).await?;
            Ok(Some((r, items)))
        }
        Err(Error::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

fn round_url(web: &str, id: &str) -> String {
    if web.is_empty() { String::new() } else { format!("{web}/#/r/{id}") }
}

fn ready(key: String, name: &str, web: &str, r: &Round, items: &[Item], crew: &Crew, by: &str) -> Draft {
    let mine = |id: &str| items.iter().filter(|i| i.result == "pending" && i.assignee_id.as_deref() == Some(id)).count();
    let free = items.iter().filter(|i| i.result == "pending" && i.assignee_id.is_none()).count();
    let mut base = format!("{}：可以開始測試", title(name, r));
    if !r.summary.is_empty() {
        base.push_str(&format!("\n異動：{}", cut(&r.summary)));
    }
    base.push_str(&format!("\n期限：{}", clock(r.deadline)));
    let mut people = BTreeMap::new();
    for (id, ..) in crew.0.iter().filter(|(id, ..)| id != by) {
        let n = mine(id);
        if n == 0 && free == 0 {
            continue;
        }
        let mut text = base.clone();
        if n > 0 {
            text.push_str(&format!("\n你負責 {n} 項"));
        }
        if free > 0 {
            text.push_str(&format!("\n還有 {free} 項沒有人負責"));
        }
        for t in crew.to(|x, _| x == id) {
            people.insert(t, text.clone());
        }
    }
    Draft { key, project: r.project_id.clone(), event: "ready", people, group: Some(base), url: round_url(web, &r.id) }
}

async fn from_log(pool: &SqlitePool, rows: &[Row], names: &HashMap<String, String>, web: &str) -> Result<Vec<Draft>> {
    let mut out = Vec::new();
    // （輪次, 被分派的人, 誰分派的）→ 第一筆的編號；一次分派多項只發一則。
    let mut assigned: BTreeMap<(String, String), (i64, String)> = BTreeMap::new();
    let mut opened = BTreeSet::new();
    for l in rows {
        let key = format!("log-{}", l.id);
        match (l.kind.as_str(), l.action.as_str()) {
            ("round", "create" | "open" | "done" | "passed" | "failed" | "known_issues" | "release") => {
                let Some((r, items)) = load(pool, &l.target_id).await? else { continue };
                let Some(name) = names.get(&r.project_id) else { continue };
                let crew = Crew::load(pool, &r.project_id).await?;
                let (head, pid, url) = (title(name, &r), r.project_id.clone(), round_url(web, &r.id));
                match l.action.as_str() {
                    "create" if r.source == "external" && r.status == "preparing" => {
                        let text = format!("{head}：{} 送來新的一版，AI 已經測過\n請更新測試網站，確認後按「開始測試」", l.by_name);
                        out.push(Draft { key, project: pid, event: "ready", people: same(crew.leads(""), &text), group: Some(text), url });
                    }
                    "open" if r.status == "testing" => {
                        opened.insert(r.id.clone());
                        out.push(ready(key, name, web, &r, &items, &crew, &l.by_id));
                    }
                    "done" => {
                        let left = items.iter().filter(|i| i.result == "pending").count();
                        let text = format!("{head}：{} 測完了{}", l.by_name, if left > 0 { format!("\n整輪還有 {left} 項沒測") } else { "\n全部都測完了，可以送出整輪結果".into() });
                        out.push(Draft { key, project: pid, event: "done", people: same(crew.leads(&l.by_id), &text), group: Some(text), url });
                    }
                    "passed" | "failed" | "known_issues" | "release" => {
                        let n = rounds::count(&items);
                        let verdict = match l.action.as_str() { "passed" => "通過", "failed" => "不通過", "known_issues" => "只剩已知問題，等審核人決定是否放行", _ => "帶著問題放行" };
                        let mut text = format!("{head}：{verdict}\n通過 {}、不通過 {}", n.pass, n.fail);
                        if l.action == "release" {
                            text = format!("{head}：{verdict}\n{} 放行，理由：{}", l.by_name, cut(&r.reason));
                        } else {
                            if n.ai > 0 {
                                text.push_str(&format!("、採用 AI 結果 {}", n.ai));
                            }
                            let mut c = pool.acquire().await?;
                            let found = defects::of_round(&mut c, &r.id).await?;
                            for d in found.iter().filter(|d| d.status == "open").take(5) {
                                text.push_str(&format!("\n・{} {}", dno(d), cut(&d.title)));
                            }
                        }
                        let mut people = same(crew.leads(&l.by_id), &text);
                        // 工程師沒有測試網頁的帳號。
                        for t in engineers(pool, &self::project(pool, &r.project_id).await).await? {
                            people.entry(t).or_insert_with(|| format!("{text}{ENGINEER}"));
                        }
                        out.push(Draft { key, project: pid, event: "result", people, group: Some(text), url });
                    }
                    _ => {}
                }
            }
            ("item", "assign") => {
                let i = match rounds::find_item(pool, &l.target_id).await { Ok(i) => i, Err(Error::NotFound) => continue, Err(e) => return Err(e) };
                if let Some(who) = i.assignee_id.filter(|w| *w != l.by_id && i.result == "pending") {
                    assigned.entry((i.round_id, who)).or_insert((l.id, l.by_name.clone()));
                }
            }
            // 工程師在 ClickUp 改了狀態，但要人決定。
            ("defect", "clash") => {
                let d = match defects::find(pool, &l.target_id).await { Ok(d) => d, Err(Error::NotFound) => continue, Err(e) => return Err(e) };
                let Some(name) = names.get(&d.project_id) else { continue };
                let crew = Crew::load(pool, &d.project_id).await?;
                let text = format!("{name} {} {}：工程師在 ClickUp 改成「{}」，測試中心沒有跟著改，請確認", dno(&d), cut(&d.title), cut(&l.note));
                let url = if web.is_empty() { String::new() } else { format!("{web}/#/p/{}/problems", d.project_id) };
                out.push(Draft { key, people: same(crew.leads(&l.by_id), &text), project: d.project_id, event: "handled", group: None, url });
            }
            ("defect", "report" | "propose") => {
                let d = match defects::find(pool, &l.target_id).await { Ok(d) => d, Err(Error::NotFound) => continue, Err(e) => return Err(e) };
                let Some(name) = names.get(&d.project_id) else { continue };
                let f: FixReport = serde_json::from_str(&l.note).unwrap_or_default();
                let what = match f.result.as_str() { "fixed" => "已修正", "cannot_reproduce" => "無法重現", "not_a_bug" => "不是問題", "on_hold" => "提議暫緩", "deferred" => "提議延後", _ => "提議不修" };
                let mut text = format!("{name} {} {}：{what}", dno(&d), cut(&d.title));
                if !f.version.is_empty() {
                    text.push_str(&format!("（{}）", f.version));
                }
                if !f.reason.is_empty() {
                    text.push_str(&format!("\n{}：{}", l.by_name, cut(&f.reason)));
                }
                text.push_str(if l.action == "propose" { "\n等負責人同意或不同意" } else { "\n等重測" });
                let crew = Crew::load(pool, &d.project_id).await?;
                let url = if web.is_empty() { String::new() } else { format!("{web}/#/p/{}/problems", d.project_id) };
                out.push(Draft { key, people: same(crew.leads(&l.by_id), &text), project: d.project_id, event: "handled", group: Some(text), url });
            }
            _ => {}
        }
    }
    for ((round, who), (id, by)) in assigned {
        let Some((r, items)) = load(pool, &round).await? else { continue };
        let Some(name) = names.get(&r.project_id) else { continue };
        // 還沒開始的輪次，開始時會一起通知。
        if r.status != "testing" || opened.contains(&round) {
            continue;
        }
        let mine: Vec<&Item> = items.iter().filter(|i| i.result == "pending" && i.assignee_id.as_deref() == Some(&who)).collect();
        let mut text = format!("{}：{by} 分派給你，目前你有 {} 項要測", title(name, &r), mine.len());
        for i in mine.iter().take(5) {
            text.push_str(&format!("\n・{}", cut(&i.title)));
        }
        text.push_str(&format!("\n期限：{}", clock(r.deadline)));
        let crew = Crew::load(pool, &r.project_id).await?;
        out.push(Draft { key: format!("log-{id}"), project: r.project_id.clone(), event: "assigned", people: same(crew.to(|x, _| x == who), &text), group: None, url: round_url(web, &r.id) });
    }
    Ok(out)
}

const ENGINEER: &str = "\n請到 AITerm 的「測試中心」查看";

fn dno(d: &Defect) -> String {
    d.label()
}

async fn due(pool: &SqlitePool, names: &HashMap<String, String>, web: &str) -> Result<Vec<Draft>> {
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM test_rounds WHERE status IN ('preparing','testing') AND deadline < ?").bind(now() + DAY).fetch_all(pool).await?;
    let mut out = Vec::new();
    for id in ids {
        let Some((r, items)) = load(pool, &id).await? else { continue };
        let Some(name) = names.get(&r.project_id) else { continue };
        let left = r.deadline - now();
        let late = left <= 0;
        let preparing = r.status == "preparing";
        if !late && (preparing || left > DAY.min(r.days * DAY / 3)) {
            continue;
        }
        let pending: Vec<&Item> = items.iter().filter(|i| i.result == "pending").collect();
        let crew = Crew::load(pool, &r.project_id).await?;
        let rest = if preparing { "測試網站還沒更新，測試還沒開始".to_string() } else if pending.is_empty() { "都測完了，還沒送出整輪結果".into() } else { format!("還有 {} 項沒測", pending.len()) };
        let text = format!("{}：{}（{}）\n{rest}", title(name, &r), if late { "已經逾期" } else { "期限快到了" }, clock(r.deadline));
        let busy = |x: &str| !preparing && pending.iter().any(|i| i.assignee_id.as_deref() == Some(x));
        out.push(Draft { key: format!("{}-{}-{}", if late { "late" } else { "soon" }, r.id, r.deadline), project: r.project_id.clone(), event: "due", people: same(crew.to(|x, role| role == TeamRole::Lead || busy(x)), &text), group: Some(text), url: round_url(web, &r.id) });
    }
    Ok(out)
}

async fn insert(c: &mut SqliteConnection, d: &Draft, to: &str, name: &str, text: &str, url: &str) -> Result<()> {
    let who = if to.is_empty() { name } else { to };
    // 沒有通知帳號的直接記成失敗，管理員才看得出誰收不到。
    let error = to.is_empty().then_some("還沒有設定通知帳號");
    sqlx::query("INSERT OR IGNORE INTO test_notices(key, project_id, event, recipient, name, text, url, state, error, at) VALUES (?,?,?,?,?,?,?,?,?,?)")
        .bind(format!("{}|{who}", d.key)).bind(&d.project).bind(d.event).bind(to).bind(name).bind(text).bind(url)
        .bind(if error.is_some() { "failed" } else { "new" }).bind(error).bind(now()).execute(c).await?;
    Ok(())
}

/// 把還沒處理的歷程變成通知。`names`＝專案 id → 名稱；`web`＝測試網頁的網址，沒開就是空的。
async fn plan(pool: &SqlitePool, names: &HashMap<String, String>, web: &str) -> Result<()> {
    let from: i64 = get_setting(pool, CURSOR).await?.and_then(|s| s.parse().ok()).unwrap_or(0);
    let rows: Vec<Row> = sqlx::query_as("SELECT id, kind, target_id, by_id, by_name, action, note FROM test_log WHERE id > ? ORDER BY id LIMIT 2000").bind(from).fetch_all(pool).await?;
    let mut drafts = from_log(pool, &rows, names, web).await?;
    drafts.extend(due(pool, names, web).await?);
    if rows.is_empty() && drafts.is_empty() {
        return Ok(());
    }
    let mut settings: HashMap<String, Project> = HashMap::new();
    for d in &drafts {
        if !settings.contains_key(&d.project) {
            settings.insert(d.project.clone(), project(pool, &d.project).await);
        }
    }
    let mut tx = begin(pool).await?;
    for d in &drafts {
        let s = &settings[&d.project];
        if s.off.iter().any(|e| e == d.event) {
            continue;
        }
        for ((to, name), text) in &d.people {
            insert(&mut tx, d, to, name, text, if text.ends_with(ENGINEER) { "" } else { &d.url }).await?;
        }
        if let Some(text) = &d.group {
            for g in &s.groups {
                insert(&mut tx, d, g, g, text, &d.url).await?;
            }
        }
    }
    if let Some(last) = rows.last() {
        set_setting_in(&mut tx, CURSOR, &last.id.to_string()).await?;
    }
    sqlx::query("DELETE FROM test_notices WHERE at < ?").bind(now() - KEEP).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Waiting {
    seq: i64,
    recipient: String,
    text: String,
    url: String,
    at: i64,
}

async fn deliver(hub: &Hub, sys: &System) -> Result<()> {
    let list: Vec<Waiting> = sqlx::query_as("SELECT seq, recipient, text, url, at FROM test_notices WHERE state = 'new' ORDER BY seq LIMIT 100").fetch_all(&hub.pool).await?;
    for w in list {
        let mut sys = sys.clone();
        sys.config.targets = vec![w.recipient.clone()];
        let link = (!w.url.is_empty()).then(|| Link { title: "打開測試網頁".into(), url: w.url.clone() });
        let sent = hub.send_message(&sys, MessageReq { to: w.recipient, text: w.text, link, channel: None, idempotency_key: format!("notice-{}", w.seq) }).await;
        match sent {
            Ok(v) => sqlx::query("UPDATE test_notices SET state = 'queued', message_id = ? WHERE seq = ?").bind(v["id"].as_str()).bind(w.seq).execute(&hub.pool).await?,
            // 暫時的問題（例如查不到 LINE 群組人數）：下次再試。
            Err(e) if e.status >= 500 && now() - w.at < GIVE_UP => continue,
            Err(e) => sqlx::query("UPDATE test_notices SET state = 'failed', error = ? WHERE seq = ?").bind(e.msg).bind(w.seq).execute(&hub.pool).await?,
        };
    }
    Ok(())
}

/// 跑一次：產生、送出。沒開啟時什麼都不做。
pub async fn tick(hub: &Hub, names: &HashMap<String, String>, web: &str) -> Result<()> {
    let Some(sys) = hub_store::system(&hub.pool, TEST_CENTER).await?.filter(|s| s.enabled) else { return Ok(()) };
    plan(&hub.pool, names, web).await?;
    deliver(hub, &sys).await
}

// ---- 給管理員看 ----

/// 已經綁定、而且管道有開放的人員 id。
async fn reachable(pool: &SqlitePool, g: &Global) -> Result<BTreeSet<String>> {
    let active: BTreeSet<String> = hub_store::people(pool).await?.into_iter().filter(|p| p.active).map(|p| p.id).collect();
    Ok(hub_store::all_bindings(pool).await?.into_iter().filter(|b| g.channels.contains(&b.channel) && active.contains(&b.person_id)).map(|b| b.person_id).collect())
}

/// 這個專案的測試組裡，收不到通知的人。沒開啟通知時是空的。
pub async fn unreachable(pool: &SqlitePool, pid: &str) -> Result<Vec<String>> {
    let g = global(pool).await?;
    if !g.enabled {
        return Ok(vec![]);
    }
    let ok = reachable(pool, &g).await?;
    Ok(Crew::load(pool, pid).await?.0.into_iter().filter(|(.., p)| p.as_ref().is_none_or(|p| !ok.contains(p))).map(|(id, ..)| id).collect())
}

/// 設定畫面需要的：可以選的人員與群組、最近的通知。
pub async fn overview(pool: &SqlitePool) -> Result<Value> {
    let g = global(pool).await?;
    let ok = reachable(pool, &g).await?;
    let people: Vec<Value> = hub_store::people(pool).await?.into_iter().filter(|p| p.active).map(|p| json!({"id": p.id, "name": p.display_name, "reachable": ok.contains(&p.id)})).collect();
    let targets = hub_store::targets(pool).await?;
    let labels: HashMap<String, String> = targets.iter().filter(|t| !t.label.is_empty()).map(|t| (t.alias.clone(), t.label.clone())).collect();
    let groups: Vec<Value> = targets.into_iter().map(|t| json!({"alias": t.alias, "label": t.label, "channel": t.dest.channel})).collect();
    let recent: Vec<Value> = sqlx::query_as::<_, (i64, String, String, String, String, String, String, Option<String>, Option<String>, Option<String>, Option<String>)>(
        "SELECT n.at, n.project_id, n.event, n.recipient, n.name, n.text, n.state, n.error, o.state, o.error, o.channel FROM test_notices n LEFT JOIN integration_outbox o ON o.id = n.message_id ORDER BY n.seq DESC LIMIT 50",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(at, project, event, recipient, name, text, state, error, sent, sent_error, channel)| {
        let status = match (state.as_str(), sent.as_deref()) {
            ("failed", _) | (_, Some("failed")) => "failed",
            (_, Some("sent")) => "sent",
            (_, Some("unknown")) => "unknown",
            _ => "waiting",
        };
        json!({"at": at, "project": project, "event": event, "to": labels.get(&recipient).unwrap_or(&name), "text": text, "status": status, "error": error.or(sent_error), "channel": channel})
    })
    .collect();
    Ok(json!({"config": g, "people": people, "groups": groups, "recent": recent}))
}

// ---- 測試帳號對應到人 ----

/// 管理員指定這個測試帳號是訊息平台的哪個人；`None`＝取消對應。
pub async fn set_person(pool: &SqlitePool, tester: &str, person: Option<&str>) -> Result<()> {
    if let Some(p) = person {
        if hub_store::person_by_id(pool, p).await?.is_none() {
            return invalid("訊息平台裡沒有這個人，請重新選擇");
        }
        let taken: Option<String> = sqlx::query_scalar("SELECT name FROM testers WHERE person_id = ? AND id != ?").bind(p).bind(tester).fetch_optional(pool).await?;
        if let Some(n) = taken {
            return invalid(format!("這個人已經對應到測試帳號「{n}」"));
        }
    }
    // 沒有換人就不動：本人自己建立的，仍然可以自己改。
    let n = sqlx::query("UPDATE testers SET person_own = CASE WHEN person_id IS ?1 THEN person_own ELSE 0 END, person_id = ?1 WHERE id = ?2").bind(person).bind(tester).execute(pool).await?.rows_affected();
    if n == 0 { Err(Error::NotFound) } else { Ok(()) }
}

/// （人員, 本人可不可以自己改綁定）
async fn person_of(pool: &SqlitePool, tester: &str) -> Result<(Option<hub_store::Person>, bool)> {
    let row: Option<(Option<String>, bool)> = sqlx::query_as("SELECT person_id, person_own FROM testers WHERE id = ?").bind(tester).fetch_optional(pool).await?;
    let (id, own) = row.ok_or(Error::NotFound)?;
    let p = match id { Some(id) => hub_store::person_by_id(pool, &id).await?, None => None };
    // 管理員對應的既有人員、後來有員工識別碼的人員，可能在別的系統有核准權：不能從測試網頁換成別的帳號。
    let free = p.as_ref().is_none_or(|p| own && p.external_ref.is_none() && p.active);
    Ok((p, free))
}

/// 現在可以用來綁定的機器人，以及能不能寄確認信。
async fn ways(hub: &Hub, g: &Global) -> (Vec<Value>, bool) {
    let pool = &hub.pool;
    let mut bots = Vec::new();
    let allowed = |c: &str| g.channels.iter().any(|x| x == c);
    if allowed(TEAMS) {
        bots.extend(crate::teams_bots::active(pool).await.into_iter().filter(|b| !b.app_id.trim().is_empty()).map(|b| json!({"channel": TEAMS, "name": b.name})));
    }
    if allowed(LINE) {
        for c in crate::line_channels::list(pool).await {
            if hub.gw.line(&c.id).await.is_some() {
                bots.push(json!({"channel": LINE, "name": c.name}));
            }
        }
    }
    if allowed(TELEGRAM) && hub.gw.telegram().await.is_some() {
        bots.push(json!({"channel": TELEGRAM, "name": ""}));
    }
    let email = allowed(EMAIL) && hub.gw.mail_ready().await && !hub_store::settings(pool).await.public_url.is_empty();
    (bots, email)
}

/// 有沒有任何一種收通知的方式可以綁定。沒有時只有管理員能處理，不必提醒測試人員。
pub async fn bindable(hub: &Hub) -> Result<bool> {
    let (bots, email) = ways(hub, &global(&hub.pool).await?).await;
    Ok(email || !bots.is_empty())
}

/// 收不到通知，而且本人可以自己綁定。
pub async fn can_fix(hub: &Hub, tester: &str) -> Result<bool> {
    Ok(person_of(&hub.pool, tester).await?.1 && bindable(hub).await?)
}

/// 「我的帳號」裡的通知狀態。
pub async fn mine(hub: &Hub, tester: &str) -> Result<Value> {
    let pool = &hub.pool;
    let g = global(pool).await?;
    let (p, editable) = person_of(pool, tester).await?;
    let bindings: Vec<Value> = match &p {
        Some(p) => hub_store::bindings(pool, &p.id).await?.into_iter().map(|b| json!({"channel": b.channel, "bot": b.bot, "at": b.verified_at, "usable": g.channels.contains(&b.channel), "address": if b.channel == EMAIL { b.address } else { String::new() }})).collect(),
        None => vec![],
    };
    let (bots, email) = ways(hub, &g).await;
    Ok(json!({"enabled": g.enabled, "editable": editable, "person": p.as_ref().map(|p| &p.display_name), "preferred": p.as_ref().map(|p| p.preferred.as_str()).unwrap_or(""), "bindings": bindings, "bots": bots, "email": email}))
}

#[derive(Debug, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum Mine {
    /// 取得要私訊給機器人的代碼。
    Code,
    Email { email: String },
    Prefer { channel: String },
    Unbind { channel: String, bot: String },
}

/// 測試人員自己改通知帳號。
pub async fn change(hub: &Hub, by: &Actor, m: Mine) -> Result<Value> {
    let pool = &hub.pool;
    if !global(pool).await?.enabled {
        return invalid("管理員還沒有開啟通知");
    }
    let (p, editable) = person_of(pool, &by.id).await?;
    if !editable {
        return invalid("這個通知帳號由管理員設定，要更改請找管理員");
    }
    let p = match p {
        Some(p) => p,
        None if matches!(m, Mine::Code | Mine::Email { .. }) => {
            let p = hub_store::save_person(pool, None, &by.name, "", "", now()).await?;
            sqlx::query("UPDATE testers SET person_id = ?, person_own = 1 WHERE id = ?").bind(&p.id).bind(&by.id).execute(pool).await?;
            p
        }
        None => return Err(Error::NotFound),
    };
    // 帶著系統代號：兌換時不能取代別人或自己原本的綁定。
    match m {
        Mine::Code => {
            hub_store::start_receiving(pool).await?;
            Ok(hub.link_code(&p, TEST_CENTER, &by.name).await?)
        }
        Mine::Email { email } => {
            if !hub.rate_ok(&format!("test-mail-{}", by.id), 3) {
                return invalid("寄得太頻繁，請一分鐘後再試");
            }
            Ok(hub.mail_link(&p, &email, TEST_CENTER, &by.name).await?)
        }
        Mine::Prefer { channel } => {
            hub_store::save_person(pool, Some(&p.id), &p.display_name, "", &channel, now()).await?;
            Ok(json!({}))
        }
        Mine::Unbind { channel, bot } => {
            hub_store::unbind(pool, &p.id, &channel, &bot).await?;
            hub_store::audit(pool, now(), TEST_CENTER, &by.name, "link.removed", &p.id, &channel).await?;
            Ok(json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::rounds::NewRound;
    use super::super::{defects, Content};
    use super::*;
    use crate::integration::testing::{hub_with_fake, Fake, UID};
    use people::{Team, TeamMember};
    use std::sync::Arc;

    const P: &str = "p1";
    const WEB: &str = "https://test.example.com";

    struct T {
        hub: Arc<Hub>,
        gw: Arc<Fake>,
        lead: Actor,
        amy: Actor,
        ben: Actor,
    }

    impl T {
        /// 三個人都綁了信箱；通知已經開啟。
        async fn new() -> Self {
            let (hub, gw) = hub_with_fake().await;
            let mut who = Vec::new();
            for (name, mail) in [("組長", "lead@t.co"), ("小美", "amy@t.co"), ("阿斌", "ben@t.co")] {
                let id = people::add_tester(&hub.pool, name).await.unwrap();
                let p = hub_store::save_person(&hub.pool, None, name, "", "", 1).await.unwrap();
                hub_store::bind(&hub.pool, &p.id, EMAIL, "", mail, "x", 1).await.unwrap();
                set_person(&hub.pool, &id, Some(&p.id)).await.unwrap();
                who.push(Actor { id, name: name.into() });
            }
            let m = |i: usize, role| TeamMember { id: who[i].id.clone(), role };
            people::save_team(&hub.pool, &Team { id: String::new(), name: "一組".into(), members: vec![m(0, TeamRole::Lead), m(1, TeamRole::Tester), m(2, TeamRole::Tester)], projects: vec![P.into()] }).await.unwrap();
            save_global(&hub.pool, &Global { enabled: true, ..Default::default() }).await.unwrap();
            let [lead, amy, ben] = who.try_into().unwrap();
            Self { hub, gw, lead, amy, ben }
        }
        fn pool(&self) -> &SqlitePool {
            &self.hub.pool
        }
        /// 跑一次，回傳新寄出的（收件人, 內容），依收件人排序。
        async fn mails(&self) -> Vec<(String, String)> {
            tick(&self.hub, &[(P.to_string(), "範例系統".to_string())].into(), WEB).await.unwrap();
            self.hub.tick().await.unwrap();
            let mut v: Vec<_> = self.gw.mails.lock().drain(..).map(|(to, _, body)| (to.split('@').next().unwrap().to_string(), body)).collect();
            v.sort();
            v
        }
        async fn create(&self, n: usize) -> String {
            let items = (0..n).map(|i| Content { title: format!("項目{i}"), steps: format!("步驟{i}"), expected: "好".into(), ..Default::default() }).collect();
            rounds::create(self.pool(), P, &NewRound { items, ..Default::default() }, None, &self.lead).await.unwrap()
        }
        async fn open(&self, id: &str) {
            rounds::open(self.pool(), id, "r1", "https://uat.example.com", "改了金額", &self.lead).await.unwrap();
        }
        async fn items(&self, id: &str) -> Vec<Item> {
            rounds::view(self.pool(), id).await.unwrap().items.into_iter().map(|i| i.item).collect()
        }
        async fn assign(&self, id: &str, n: &[usize], to: &Actor) {
            let list = self.items(id).await;
            let ids: Vec<String> = n.iter().map(|i| list[*i].id.clone()).collect();
            rounds::assign(self.pool(), id, &ids, Some(&to.id), "", &self.lead).await.unwrap();
        }
        async fn judge(&self, id: &str, n: usize, result: &str, by: &Actor) {
            let i = &self.items(id).await[n];
            rounds::judge(self.pool(), &i.id, i.rev, result, if result == "pass" { "" } else { "畫面空白" }, by).await.unwrap();
        }
        async fn submit(&self, id: &str) {
            let rev = rounds::find(self.pool(), id).await.unwrap().rev;
            rounds::submit(self.pool(), id, rev, "範例系統", &self.lead).await.unwrap();
        }
    }

    fn names(v: &[(String, String)]) -> Vec<&str> {
        v.iter().map(|m| m.0.as_str()).collect()
    }

    #[tokio::test]
    async fn each_step_reaches_the_people_who_act_next_and_only_once() {
        let t = T::new().await;
        let r = t.create(3).await;
        t.assign(&r, &[0, 1], &t.amy).await;
        assert!(t.mails().await.is_empty(), "還沒開始，不用通知");
        t.open(&r).await;
        let m = t.mails().await;
        assert_eq!(names(&m), ["amy", "ben"], "有一項沒人負責就通知整組，自己開始的不通知自己");
        assert!(m[0].1.contains("範例系統 r1：可以開始測試") && m[0].1.contains("你負責 2 項") && m[0].1.contains(&format!("{WEB}/#/r/{r}")), "{}", m[0].1);
        assert!(m[1].1.contains("還有 1 項沒有人負責") && !m[1].1.contains("你負責"));
        assert!(t.mails().await.is_empty(), "不重複");

        t.assign(&r, &[1, 2], &t.ben).await;
        let m = t.mails().await;
        assert_eq!(names(&m), ["ben"], "一次分派兩項只發一則");
        assert!(m[0].1.contains("目前你有 2 項"));

        t.judge(&r, 0, "fail", &t.amy).await;
        rounds::done(t.pool(), &r, &t.amy).await.unwrap();
        rounds::done(t.pool(), &r, &t.amy).await.unwrap();
        let m = t.mails().await;
        assert_eq!(names(&m), ["lead"]);
        assert!(m[0].1.contains("小美 測完了") && m[0].1.contains("還有 2 項沒測"));

        let eng = hub_store::save_person(t.pool(), None, "工程師", "", "", 1).await.unwrap();
        hub_store::bind(t.pool(), &eng.id, EMAIL, "", "eng@t.co", "x", 1).await.unwrap();
        save_project(t.pool(), P, &Project { engineers: vec![eng.id], ..Default::default() }).await.unwrap();
        t.submit(&r).await;
        let m = t.mails().await;
        assert_eq!(names(&m), ["eng"]);
        assert!(m[0].1.contains("不通過") && m[0].1.contains("D-001") && m[0].1.contains("AITerm") && !m[0].1.contains(WEB), "工程師沒有測試網頁的帳號：{}", m[0].1);

        let d = defects::list(t.pool(), P).await.unwrap()[0].defect.id.clone();
        defects::report(t.pool(), &d, &FixReport { result: "fixed".into(), reason: "漏了檢查".into(), version: "r2".into(), tests: "補了一條".into(), ..Default::default() }, &Actor { id: "m1".into(), name: "工程師".into() }).await.unwrap();
        let m = t.mails().await;
        assert_eq!(names(&m), ["lead"]);
        assert!(m[0].1.contains("D-001") && m[0].1.contains("已修正（r2）") && m[0].1.contains("漏了檢查"));
    }

    #[tokio::test]
    async fn deadlines_remind_once_and_again_after_an_extension() {
        let t = T::new().await;
        let r = t.create(1).await;
        t.assign(&r, &[0], &t.amy).await;
        t.open(&r).await;
        t.mails().await;
        let at = |s: i64| sqlx::query("UPDATE test_rounds SET deadline = ?").bind(now() + s).execute(t.pool());
        at(2 * DAY).await.unwrap();
        assert!(t.mails().await.is_empty());
        at(3600).await.unwrap();
        let m = t.mails().await;
        assert_eq!(names(&m), ["amy", "lead"]);
        assert!(m[0].1.contains("期限快到了") && m[0].1.contains("還有 1 項沒測"));
        assert!(t.mails().await.is_empty());
        at(-5).await.unwrap();
        assert!(t.mails().await[0].1.contains("已經逾期"));
        assert!(t.mails().await.is_empty());
        rounds::extend(t.pool(), &r, 1, "等資料", &t.lead).await.unwrap();
        assert!(t.mails().await.is_empty(), "一天的期限剩 8 小時才提醒");
        at(-3).await.unwrap();
        assert_eq!(t.mails().await.len(), 2, "新的期限重新提醒");
    }

    #[tokio::test]
    async fn off_means_nothing_is_sent_and_nothing_is_caught_up_later() {
        let t = T::new().await;
        let off = Global { enabled: false, ..Default::default() };
        save_global(t.pool(), &off).await.unwrap();
        let r = t.create(1).await;
        t.open(&r).await;
        assert!(t.mails().await.is_empty());
        save_global(t.pool(), &Global { enabled: true, ..off }).await.unwrap();
        assert!(t.mails().await.is_empty(), "之前的事不補發");
        save_project(t.pool(), P, &Project { off: vec!["assigned".into()], ..Default::default() }).await.unwrap();
        t.assign(&r, &[0], &t.amy).await;
        assert!(t.mails().await.is_empty(), "這種通知關掉了");
        assert!(save_project(t.pool(), P, &Project { off: vec!["nope".into()], ..Default::default() }).await.is_err());
        assert!(save_project(t.pool(), P, &Project { groups: vec!["nope".into()], ..Default::default() }).await.is_err());
    }

    #[tokio::test]
    async fn groups_get_everything_but_personal_assignments_and_failures_are_visible() {
        let t = T::new().await;
        hub_store::save_target(t.pool(), "qa", "測試群", EMAIL, "", "qa@t.co", 1).await.unwrap();
        save_project(t.pool(), P, &Project { groups: vec!["qa".into()], ..Default::default() }).await.unwrap();
        set_person(t.pool(), &t.ben.id, None).await.unwrap();
        assert_eq!(unreachable(t.pool(), P).await.unwrap(), [t.ben.id.clone()]);
        let r = t.create(1).await;
        t.open(&r).await;
        assert_eq!(names(&t.mails().await), ["amy", "qa"]);
        let recent = overview(t.pool()).await.unwrap()["recent"].clone();
        let of = |n: &str| recent.as_array().unwrap().iter().find(|x| x["to"] == n).unwrap().clone();
        assert_eq!((of("小美")["status"].clone(), of("小美")["channel"].clone()), (json!("sent"), json!("email")));
        assert_eq!(of("測試群")["status"], "sent", "群組要顯示名稱，不是代號");
        assert_eq!((of("阿斌")["status"].clone(), of("阿斌")["error"].clone()), (json!("failed"), json!("還沒有設定通知帳號")));
        t.assign(&r, &[0], &t.amy).await;
        assert_eq!(names(&t.mails().await), ["amy"], "個人的分派不發到群組");
    }

    #[tokio::test]
    async fn the_built_in_system_is_hidden_and_has_no_way_in() {
        use crate::integration::admin::Op;
        let t = T::new().await;
        assert!(hub_store::systems(t.pool()).await.unwrap().is_empty());
        for op in [Op::SystemRemove { id: TEST_CENTER.into() }, Op::SystemRotateKey { id: TEST_CENTER.into() }] {
            assert_eq!(t.hub.admin("x", op).await.unwrap_err().status, 404);
        }
        *t.gw.mail_fail.lock() = Some("尚未設定".into());
        let r = t.create(1).await;
        t.open(&r).await;
        t.mails().await;
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM integration_events").fetch_one(t.pool()).await.unwrap();
        assert_eq!(n, 0, "沒有人會來收這些事件");
        let line = Global { enabled: true, channels: vec![LINE.into()], line_monthly_cap: 0 };
        assert!(save_global(t.pool(), &line).await.is_err(), "LINE 要有上限");
    }

    #[tokio::test]
    async fn testers_bind_their_own_account_but_never_someone_elses() {
        let t = T::new().await;
        let code = |v: Value| v["code"].as_str().unwrap().to_string();
        // 管理員對應的人員：可能有別的權限，本人不能在測試網頁改。
        assert!(change(&t.hub, &t.amy, Mine::Code).await.is_err());
        assert_eq!(mine(&t.hub, &t.amy.id).await.unwrap()["editable"], false);

        let id = people::add_tester(t.pool(), "新人").await.unwrap();
        let me = Actor { id: id.clone(), name: "新人".into() };
        assert!(change(&t.hub, &me, Mine::Prefer { channel: TELEGRAM.into() }).await.is_err());
        let c = code(change(&t.hub, &me, Mine::Code).await.unwrap());
        assert!(t.hub.redeem(TELEGRAM, "", "55", &c).await.unwrap().contains("已綁定為「新人」"));
        change(&t.hub, &me, Mine::Prefer { channel: TELEGRAM.into() }).await.unwrap();
        let v = mine(&t.hub, &id).await.unwrap();
        assert_eq!((v["editable"].clone(), v["preferred"].clone(), v["bindings"][0]["channel"].clone()), (json!(true), json!("telegram"), json!("telegram")));
        let c = code(change(&t.hub, &me, Mine::Code).await.unwrap());
        assert!(t.hub.redeem(TELEGRAM, "", "66", &c).await.unwrap().contains("無法綁定"), "要先自己解除原本的");

        // 別人已經綁定的帳號搶不走。
        let other = hub_store::save_person(t.pool(), None, "主管", "e1", "", 1).await.unwrap();
        hub_store::bind(t.pool(), &other.id, LINE, "default", UID, "x", 1).await.unwrap();
        let c = code(change(&t.hub, &me, Mine::Code).await.unwrap());
        assert!(t.hub.redeem(LINE, "default", UID, &c).await.unwrap().contains("無法綁定"));

        // 管理員給了員工識別碼，或改成對應別人：不能再自己改。
        let pid = hub_store::people(t.pool()).await.unwrap().into_iter().find(|p| p.display_name == "新人").unwrap().id;
        set_person(t.pool(), &id, Some(&pid)).await.unwrap();
        assert!(mine(&t.hub, &id).await.unwrap()["editable"] == true, "沒有換人，維持原狀");
        hub_store::save_person(t.pool(), Some(&pid), "新人", "e9", "", 1).await.unwrap();
        assert!(change(&t.hub, &me, Mine::Code).await.is_err());
        set_person(t.pool(), &id, Some(&other.id)).await.unwrap();
        assert!(change(&t.hub, &me, Mine::Unbind { channel: LINE.into(), bot: "default".into() }).await.is_err());
        assert!(set_person(t.pool(), &t.ben.id, Some(&other.id)).await.is_err(), "一個人只對應一個測試帳號");
    }
}
