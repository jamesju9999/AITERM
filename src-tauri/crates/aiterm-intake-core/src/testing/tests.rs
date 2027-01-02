use super::rounds::NewRound;
use super::rules::FixReport;
use super::*;
use people::{Team, TeamMember, TeamRole};
use sqlx::sqlite::SqlitePoolOptions;

pub(super) const P: &str = "p1";

pub(super) struct T {
    pub pool: SqlitePool,
    pub lead: Actor,
    pub amy: Actor,
    ben: Actor,
    pub eng: Actor,
}

fn actor(id: &str, name: &str) -> Actor {
    Actor { id: id.into(), name: name.into() }
}

fn content(steps: &str) -> Content {
    Content { title: String::new(), precondition: String::new(), steps: steps.into(), expected: format!("{steps}的結果") }
}

pub(super) async fn setup() -> T {
    let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
    crate::store::init_schema(&pool).await.unwrap();
    init_schema(&pool).await.unwrap(); // 冪等
    let mut ids = Vec::new();
    for n in ["組長", "小美", "阿斌"] {
        ids.push(people::add_tester(&pool, n).await.unwrap());
    }
    let m = |i: usize, role| TeamMember { id: ids[i].clone(), role };
    people::save_team(&pool, &Team { id: String::new(), name: "測試一組".into(), members: vec![m(0, TeamRole::Lead), m(1, TeamRole::Tester), m(2, TeamRole::Tester)], projects: vec![P.into()] }).await.unwrap();
    T { lead: actor(&ids[0], "組長"), amy: actor(&ids[1], "小美"), ben: actor(&ids[2], "阿斌"), eng: actor("m1", "工程師"), pool }
}

impl T {
    pub async fn round(&self, steps: &[&str]) -> String {
        let new = NewRound { items: steps.iter().map(|s| content(s)).collect(), ..Default::default() };
        let id = rounds::create(&self.pool, P, &new, None, &self.lead).await.unwrap();
        self.open(&id, "r1").await;
        id
    }
    pub async fn open(&self, id: &str, version: &str) {
        rounds::open(&self.pool, id, version, "https://uat.example.com", "改了金額", &self.lead).await.unwrap();
    }
    pub async fn view(&self, id: &str) -> rounds::View {
        rounds::view(&self.pool, id).await.unwrap()
    }
    pub async fn judge(&self, round: &str, n: usize, result: &str, by: &Actor) -> Result<()> {
        let i = self.view(round).await.items[n].item.clone();
        rounds::judge(&self.pool, &i.id, i.rev, result, if result == "pass" { "" } else { "畫面空白" }, by).await
    }
    pub async fn submit(&self, round: &str) -> Result<&'static str> {
        let rev = self.view(round).await.round.rev;
        rounds::submit(&self.pool, round, rev, "範例系統", &self.lead).await
    }
    pub async fn retest(&self, parent: &str) -> String {
        rounds::create(&self.pool, P, &NewRound::default(), Some(parent), &self.lead).await.unwrap()
    }
    pub async fn defect(&self, n: usize) -> defects::Defect {
        let mut all = defects::list(&self.pool, P).await.unwrap();
        all.reverse();
        all[n].defect.clone()
    }
    pub async fn fix(&self, id: &str) {
        defects::report(&self.pool, id, &FixReport { result: "fixed".into(), reason: "沒檢查負數".into(), version: "r2".into(), tests: "新增負數測試".into(), impact: "退款".into(), ..Default::default() }, &self.eng).await.unwrap();
    }
}

pub(super) fn hold(result: &str) -> FixReport {
    FixReport { result: result.into(), reason: "等規則".into(), wait_for: "客戶".into(), next_check: "2020-01-01".into(), target_version: "r9".into(), ..Default::default() }
}

fn message<T: std::fmt::Debug>(r: Result<T>) -> String {
    match r.unwrap_err() {
        Error::Conflict(m) | Error::Invalid(m) => m,
        e => format!("{e:?}"),
    }
}

// ---- 帳號 ----

#[tokio::test]
async fn a_login_link_works_once_and_a_new_one_replaces_it() {
    let t = setup().await;
    let (old, _) = people::create_link(&t.pool, &t.amy.id).await.unwrap();
    let (new, _) = people::create_link(&t.pool, &t.amy.id).await.unwrap();
    assert!(people::redeem(&t.pool, &old, "ip").await.unwrap().is_none(), "舊連結要失效");
    assert_eq!(people::link_owner(&t.pool, &new).await.unwrap().as_deref(), Some("小美"), "看是誰的不會用掉連結");
    let (who, session) = people::redeem(&t.pool, &new, "10.0.0.8").await.unwrap().unwrap();
    assert_eq!(who, t.amy);
    assert!(people::redeem(&t.pool, &new, "ip").await.unwrap().is_none());
    assert_eq!(people::session(&t.pool, &session).await.unwrap(), Some(t.amy.clone()));
    let row = people::testers(&t.pool).await.unwrap().into_iter().find(|x| x.id == t.amy.id).unwrap();
    assert_eq!(row.login_ip.as_deref(), Some("10.0.0.8"));
    let stored: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM tester_sessions UNION SELECT token_hash FROM tester_logins").fetch_all(&t.pool).await.unwrap();
    assert!(!stored.contains(&session) && !stored.contains(&new), "資料庫只存雜湊");
    people::set_disabled(&t.pool, &t.amy.id, true).await.unwrap();
    assert!(people::session(&t.pool, &session).await.unwrap().is_none(), "停用立即失效");
    assert!(people::create_link(&t.pool, &t.amy.id).await.is_err());
}

#[tokio::test]
async fn links_and_sessions_expire() {
    let t = setup().await;
    let (token, _) = people::create_link(&t.pool, &t.amy.id).await.unwrap();
    sqlx::query("UPDATE tester_logins SET expires_at = ?").bind(now() - 1).execute(&t.pool).await.unwrap();
    assert!(people::redeem(&t.pool, &token, "").await.unwrap().is_none());
    let (token, _) = people::create_link(&t.pool, &t.amy.id).await.unwrap();
    let (_, session) = people::redeem(&t.pool, &token, "").await.unwrap().unwrap();
    sqlx::query("UPDATE tester_sessions SET last_seen = ?").bind(now() - people::IDLE - 1).execute(&t.pool).await.unwrap();
    assert!(people::session(&t.pool, &session).await.unwrap().is_none());
}

#[tokio::test]
async fn leaving_the_team_ends_access_and_frees_untested_items() {
    let t = setup().await;
    let r = t.round(&["甲", "乙"]).await;
    t.judge(&r, 0, "pass", &t.amy).await.unwrap();
    let v = t.view(&r).await;
    rounds::claim(&t.pool, &v.items[1].item.id, v.items[1].item.rev, &t.amy).await.unwrap();
    let mut team = people::teams(&t.pool).await.unwrap().remove(0);
    team.members.retain(|m| m.id != t.amy.id);
    people::save_team(&t.pool, &team).await.unwrap();
    assert_eq!(people::role(&t.pool, P, &t.amy.id).await.unwrap(), None);
    let v = t.view(&r).await;
    assert_eq!((v.items[0].item.result.as_str(), v.items[1].item.assignee_id.as_ref()), ("pass", None));
    team.members.retain(|m| m.role != TeamRole::Lead);
    assert!(message(people::save_team(&t.pool, &team).await).contains("負責人"));
}

// ---- 案例 ----

#[tokio::test]
async fn testers_propose_and_the_lead_decides() {
    let t = setup().await;
    let id = cases::create(&t.pool, P, &content("甲"), true, false, &t.amy).await.unwrap();
    let c = cases::find(&t.pool, &id).await.unwrap();
    assert_eq!((c.status.as_str(), c.every_round, c.no), ("draft", false, 1), "每次都測由負責人決定");
    cases::decide(&t.pool, &id, None, true, "", &t.lead).await.unwrap();
    assert!(cases::decide(&t.pool, &id, None, true, "", &t.lead).await.is_err(), "不能處理兩次");
    cases::suggest(&t.pool, &id, &content("甲改"), "寫錯了", &t.amy).await.unwrap();
    assert_eq!(cases::find(&t.pool, &id).await.unwrap().steps, "甲", "還沒採用");
    let ch = cases::changes(&t.pool, P).await.unwrap()[0].clone();
    cases::decide(&t.pool, &id, Some(ch.id), true, "", &t.lead).await.unwrap();
    let c = cases::find(&t.pool, &id).await.unwrap();
    assert_eq!((c.steps.as_str(), c.version), ("甲改", 2));
    let old = cases::changes(&t.pool, P).await.unwrap().into_iter().find(|c| c.kind == "version").unwrap();
    assert_eq!((old.content.steps.as_str(), old.version), ("甲", 1), "舊版次要留著");
    assert!(message(cases::update(&t.pool, &id, 1, &content("乙"), false, "active", &t.lead).await).contains("重新開啟"));
}

// ---- 輪次 ----

#[tokio::test]
async fn one_version_at_a_time_and_cases_marked_every_round_are_included() {
    let t = setup().await;
    let a = cases::create(&t.pool, P, &content("每次"), true, true, &t.lead).await.unwrap();
    let b = cases::create(&t.pool, P, &content("挑的"), false, true, &t.lead).await.unwrap();
    cases::create(&t.pool, P, &content("沒挑的"), false, true, &t.lead).await.unwrap();
    let new = NewRound { case_ids: vec![b.clone()], items: vec![content("臨時"), content("每次")], ..Default::default() };
    let id = rounds::create(&t.pool, P, &new, None, &t.lead).await.unwrap();
    let steps: Vec<_> = t.view(&id).await.items.iter().map(|i| i.item.steps.clone()).collect();
    assert_eq!(steps, ["每次", "挑的", "臨時"], "相同的只留一筆");
    assert!(message(rounds::create(&t.pool, P, &new, None, &t.lead).await).contains("一次只能測一版"));
    assert!(message(rounds::judge(&t.pool, &t.view(&id).await.items[0].item.id, 1, "pass", "", &t.amy).await).contains("還沒開始"));
    assert!(matches!(rounds::add_items(&t.pool, &id, &[], &[content("x")], false, &t.amy).await, Err(Error::Forbidden)));
    // 之後改案例不影響進行中的輪次。
    cases::update(&t.pool, &a, 1, &content("改過"), true, "active", &t.lead).await.unwrap();
    assert_eq!(t.view(&id).await.items[0].item.steps, "每次");
    rounds::cancel(&t.pool, &id, "版本錯了", &t.lead).await.unwrap();
    assert!(rounds::create(&t.pool, P, &new, None, &t.lead).await.is_ok());
}

#[tokio::test]
async fn two_people_never_overwrite_each_other() {
    let t = setup().await;
    let r = t.round(&["甲", "乙"]).await;
    let i = t.view(&r).await.items[0].item.clone();
    rounds::judge(&t.pool, &i.id, i.rev, "fail", "空白", &t.amy).await.unwrap();
    assert!(message(rounds::judge(&t.pool, &i.id, i.rev, "pass", "", &t.ben).await).contains("小美"));
    // 重新整理過也不能蓋掉，負責人也一樣。
    assert!(message(t.judge(&r, 0, "pass", &t.ben).await).contains("小美"));
    assert!(message(t.judge(&r, 0, "pass", &t.lead).await).contains("小美"));
    t.judge(&r, 0, "blocked", &t.amy).await.unwrap();
    assert!(matches!(rounds::judge(&t.pool, &t.view(&r).await.items[1].item.id, 1, "fail", " ", &t.amy).await, Err(Error::Invalid(_))), "不通過要寫看到什麼");
}

#[tokio::test]
async fn the_lead_can_only_ask_for_another_look() {
    let t = setup().await;
    let r = t.round(&["甲"]).await;
    t.judge(&r, 0, "fail", &t.amy).await.unwrap();
    let i = t.view(&r).await.items[0].item.clone();
    assert!(message(rounds::retest(&t.pool, &i.id, i.rev, "", &t.lead).await).contains("重測的原因"));
    rounds::retest(&t.pool, &i.id, i.rev, "網站剛好在更新", &t.lead).await.unwrap();
    let v = &t.view(&r).await.items[0];
    assert_eq!((v.item.result.as_str(), v.item.assignee.as_deref()), ("pending", Some("小美")));
    assert!(v.history.iter().any(|h| h.note.contains("畫面空白")), "原本的判定要留下");
    t.judge(&r, 0, "fail", &t.amy).await.unwrap();
    assert!(rounds::assign(&t.pool, &r, std::slice::from_ref(&i.id), Some(&t.ben.id), "", &t.lead).await.is_err(), "改派已判定的要寫原因");
    rounds::assign(&t.pool, &r, std::slice::from_ref(&i.id), Some(&t.ben.id), "換人看", &t.lead).await.unwrap();
    t.judge(&r, 0, "pass", &t.ben).await.unwrap();
    assert!(rounds::assign(&t.pool, &r, &[i.id], Some("別組的人"), "x", &t.lead).await.is_err());
}

#[tokio::test]
async fn a_round_is_sent_only_as_it_was_last_seen() {
    let t = setup().await;
    let r = t.round(&["甲"]).await;
    t.judge(&r, 0, "pass", &t.amy).await.unwrap();
    let seen = t.view(&r).await.round.rev;
    rounds::add_items(&t.pool, &r, &[], &[content("補一項")], false, &t.ben).await.unwrap();
    assert!(message(rounds::submit(&t.pool, &r, seen, "x", &t.lead).await).contains("重新看過"));
    let late = t.view(&r).await.items[1].item.clone();
    assert!(late.added_late && late.assignee.as_deref() == Some("阿斌"));
    assert!(message(t.submit(&r).await).contains("還有 1 項沒測"));
    assert!(message(rounds::done(&t.pool, &r, &t.ben).await).contains("還有 1 項"));
    t.judge(&r, 1, "pass", &t.ben).await.unwrap();
    rounds::done(&t.pool, &r, &t.ben).await.unwrap();
    assert_eq!(t.submit(&r).await.unwrap(), "passed");
    assert!(message(t.judge(&r, 0, "fail", &t.amy).await).contains("已經送出"));
}

// ---- 缺陷 ----

#[tokio::test]
async fn a_problem_is_closed_only_after_it_is_retested() {
    let t = setup().await;
    let r1 = t.round(&["甲", "乙", "丙"]).await;
    t.judge(&r1, 0, "fail", &t.amy).await.unwrap();
    t.judge(&r1, 1, "pass", &t.ben).await.unwrap();
    let extra = defects::report_extra(&t.pool, &r1, &content("別的頁"), "當掉", &t.ben).await.unwrap();
    assert!(message(defects::start(&t.pool, &extra, &t.eng).await).contains("還在進行"));
    assert_eq!(t.submit(&r1).await.unwrap(), "failed", "有不通過可以提前送出");
    let (d2, d1) = (t.defect(0).await, t.defect(1).await);
    assert_eq!((d2.id.as_str(), d1.title.as_str(), d1.actual.as_str(), d1.reported_by.as_str()), (extra.as_str(), "甲", "畫面空白", "小美"));
    t.fix(&d1.id).await;
    assert_eq!(t.defect(1).await.status, "retest", "工程師不能結案");

    let r2 = t.retest(&r1).await;
    let of = |v: &rounds::View, s: &str| v.items.iter().find(|i| i.item.steps == s).unwrap().item.clone();
    let v = t.view(&r2).await;
    assert_eq!(of(&v, "甲").result, "pending");
    assert!(of(&v, "乙").carried && of(&v, "乙").result == "pass");
    assert_eq!(of(&v, "丙").result, "pending", "上次沒測的");
    assert_eq!(of(&v, "別的頁").result, "known", "還沒修的不用測，但要看得到");
    // 準備中剛好修好：改成要重測。
    t.fix(&d2.id).await;
    assert_eq!(of(&t.view(&r2).await, "別的頁").result, "pending");
    t.open(&r2, "r2").await;
    for s in ["甲", "丙", "別的頁"] {
        let i = of(&t.view(&r2).await, s);
        rounds::judge(&t.pool, &i.id, i.rev, if s == "別的頁" { "fail" } else { "pass" }, "還是當掉", &t.amy).await.unwrap();
    }
    assert_eq!(t.submit(&r2).await.unwrap(), "failed");
    let (d2, d1) = (t.defect(0).await, t.defect(1).await);
    assert_eq!((d1.status.as_str(), d1.resolution.as_deref()), ("closed", Some("fixed")));
    assert_eq!((d2.status.as_str(), d2.actual.as_str()), ("open", "還是當掉"), "同一個缺陷回到待修正");
    assert_eq!(defects::list(&t.pool, P).await.unwrap().len(), 2, "不能多開一個");

    t.fix(&d2.id).await;
    let r3 = t.retest(&r2).await;
    t.open(&r3, "r3").await;
    let i = of(&t.view(&r3).await, "別的頁");
    rounds::judge(&t.pool, &i.id, i.rev, "pass", "", &t.amy).await.unwrap();
    assert_eq!(t.submit(&r3).await.unwrap(), "passed");
    let case = defects::to_case(&t.pool, &d2.id, &t.lead).await.unwrap();
    assert_eq!(cases::find(&t.pool, &case).await.unwrap().status, "draft");
}

/// 工程師沒有改程式，重測的還是上一輪那一版；有一個改過就不能當成同一版。
#[tokio::test]
async fn a_retest_without_code_changes_keeps_the_version() {
    let t = setup().await;
    let r1 = t.round(&["甲", "乙"]).await;
    for n in 0..2 {
        t.judge(&r1, n, "fail", &t.amy).await.unwrap();
    }
    assert_eq!(t.view(&r1).await.base, None, "開始以後就不用參考");
    t.submit(&r1).await.unwrap();
    let report = |id: String, result: &'static str| {
        let t = &t;
        async move { defects::report(&t.pool, &id, &FixReport { result: result.into(), reason: "網址開錯".into(), version: if result == "fixed" { "r2".into() } else { String::new() }, impact: "無".into(), tests: "無".into(), ..Default::default() }, &t.eng).await.unwrap() }
    };
    report(t.defect(0).await.id, "not_a_bug").await;
    let base = |same| Some(rounds::Base { no: 1, version: "r1".into(), same });
    let code = || async { next::of(&t.pool, P, next::Viewer::Tester { id: &t.lead.id, lead: true }).await.unwrap().code };
    let r2 = t.retest(&r1).await;
    assert_eq!((t.view(&r2).await.base, code().await), (base(true), "start_same"));
    rounds::cancel(&t.pool, &r2, "一起測", &t.lead).await.unwrap();
    report(t.defect(1).await.id, "fixed").await;
    let r3 = t.retest(&r1).await;
    assert_eq!((t.view(&r3).await.base, code().await), (base(false), "start"));
    rounds::cancel(&t.pool, &r3, "換一輪", &t.lead).await.unwrap();
    let r4 = rounds::create(&t.pool, P, &NewRound { items: vec![content("丙")], ..Default::default() }, None, &t.lead).await.unwrap();
    assert_eq!(t.view(&r4).await.base, base(false), "全新的一輪只提示上一次的版本");
}

/// 上次說沒辦法測的，改判通過前看得到原因；通過以後就不再提醒。
#[tokio::test]
async fn an_item_that_could_not_be_tested_keeps_saying_why() {
    let t = setup().await;
    let r1 = t.round(&["寄信", "別的"]).await;
    let of = |r: String, steps: &'static str| {
        let t = &t;
        async move { t.view(&r).await.items.into_iter().find(|i| i.item.steps == steps).unwrap().stuck }
    };
    assert_eq!(of(r1.clone(), "寄信").await, None);
    t.judge(&r1, 0, "blocked", &t.amy).await.unwrap();
    let stuck = |no| Some(rounds::Stuck { no, by: "小美".into(), reason: "畫面空白".into() });
    assert_eq!(of(r1.clone(), "寄信").await, stuck(1));
    let i = t.view(&r1).await.items[0].item.clone();
    rounds::judge(&t.pool, &i.id, i.rev, "pending", "", &t.amy).await.unwrap();
    assert_eq!(of(r1.clone(), "寄信").await, stuck(1), "清除判定後也要記得");
    t.judge(&r1, 0, "blocked", &t.amy).await.unwrap();
    t.judge(&r1, 1, "fail", &t.amy).await.unwrap();
    t.submit(&r1).await.unwrap();
    t.fix(&t.defect(0).await.id).await;
    let r2 = t.retest(&r1).await;
    t.open(&r2, "r2").await;
    assert_eq!(of(r2.clone(), "寄信").await, stuck(1), "下一輪也要看得到");
    assert_eq!(of(r2.clone(), "別的").await, None);
    let n = t.view(&r2).await.items.iter().position(|i| i.item.steps == "寄信").unwrap();
    t.judge(&r2, n, "pass", &t.ben).await.unwrap();
    assert_eq!(of(r2, "寄信").await, None);
}

/// 從第一輪走到放行，每一步三個角色各看到什麼。
#[tokio::test]
async fn everyone_sees_whose_turn_it_is_at_every_step() {
    let t = setup().await;
    let see = |release: bool| {
        let t = &t;
        async move {
            let of = |v| async { let n = next::of(&t.pool, P, v).await.unwrap(); format!("{}{}{}", if n.mine { "*" } else { "" }, n.code, if n.n > 0 { format!(" {}", n.n) } else { String::new() }) };
            [
                of(next::Viewer::Tester { id: &t.lead.id, lead: true }).await,
                of(next::Viewer::Tester { id: &t.amy.id, lead: false }).await,
                of(next::Viewer::Engineer { can_release: release, ai: Default::default() }).await,
            ]
        }
    };
    assert_eq!(see(true).await, ["*first", "none", "none"]);
    let empty = rounds::create(&t.pool, P, &NewRound::default(), None, &t.lead).await.unwrap();
    assert_eq!(see(true).await, ["*fill", "wait_start", "wait_start"], "清單是空的，還不能說準備好了");
    rounds::cancel(&t.pool, &empty, "重建", &t.lead).await.unwrap();
    let r1 = rounds::create(&t.pool, P, &NewRound { items: ["甲", "乙"].map(content).into(), ..Default::default() }, None, &t.lead).await.unwrap();
    assert_eq!(see(true).await, ["*start", "wait_start", "wait_start"]);
    t.open(&r1, "r1").await;
    assert_eq!(see(true).await, ["*assign 2", "*free 2", "wait_testers 2"]);
    let ids: Vec<String> = t.view(&r1).await.items.iter().map(|i| i.item.id.clone()).collect();
    rounds::assign(&t.pool, &r1, &ids, Some(&t.amy.id), "", &t.lead).await.unwrap();
    assert_eq!(see(true).await, ["wait_testers 2", "*test 2", "wait_testers 2"]);
    t.judge(&r1, 0, "blocked", &t.amy).await.unwrap();
    t.judge(&r1, 1, "pass", &t.amy).await.unwrap();
    assert_eq!(see(true).await, ["*blocked 1", "*done", "wait_submit"]);
    t.judge(&r1, 0, "fail", &t.amy).await.unwrap();
    rounds::done(&t.pool, &r1, &t.amy).await.unwrap();
    assert_eq!(see(true).await, ["*submit", "wait_submit", "wait_submit"]);
    t.submit(&r1).await.unwrap();
    assert_eq!(see(true).await, ["wait_fix 1", "wait_fix 1", "*fix 1"]);
    let d = t.defect(0).await;
    defects::start(&t.pool, &d.id, &t.eng).await.unwrap();
    assert_eq!(see(true).await, ["wait_fix 1", "wait_fix 1", "*report 1"]);
    let ai = |ai| next::of(&t.pool, P, next::Viewer::Engineer { can_release: false, ai });
    assert_eq!(ai(next::AiCounts { ready: 1, ..Default::default() }).await.unwrap().code, "ai_ready");
    assert_eq!(ai(next::AiCounts { busy: 1, ..Default::default() }).await.unwrap().code, "ai_busy");
    assert_eq!(ai(next::AiCounts { unclaimed: 1, ..Default::default() }).await.unwrap().code, "ai_claim");
    t.fix(&d.id).await;
    assert_eq!(see(true).await, ["*retest 1", "wait_retest 1", "wait_retest 1"]);
    let r2 = t.retest(&r1).await;
    t.open(&r2, "r2").await;
    t.judge(&r2, 0, "fail", &t.amy).await.unwrap();
    t.submit(&r2).await.unwrap();
    defects::report(&t.pool, &d.id, &hold("on_hold"), &t.eng).await.unwrap();
    assert_eq!(see(true).await, ["*decide 1", "wait_decide 1", "wait_decide 1"]);
    defects::decide(&t.pool, &d.id, true, "", &t.lead).await.unwrap();
    assert_eq!(see(true).await, ["*again", "wait_again", "wait_again"], "問題都有交代了，但上一輪沒通過");
    let r3 = t.retest(&r2).await;
    t.open(&r3, "r3").await;
    for n in 0..t.view(&r3).await.items.len() {
        if t.view(&r3).await.items[n].item.result == "pending" {
            t.judge(&r3, n, "pass", &t.amy).await.unwrap();
        }
    }
    assert_eq!(t.submit(&r3).await.unwrap(), "known_issues");
    assert_eq!(see(true).await, ["wait_release", "wait_release", "*release"]);
    assert_eq!(see(false).await[2], "wait_release");
}

#[tokio::test]
async fn problems_on_hold_still_block_until_someone_releases_them() {
    let t = setup().await;
    let r1 = t.round(&["甲", "乙"]).await;
    t.judge(&r1, 0, "fail", &t.amy).await.unwrap();
    t.judge(&r1, 1, "fail", &t.amy).await.unwrap();
    t.submit(&r1).await.unwrap();
    let (a, b) = (t.defect(0).await.id, t.defect(1).await.id);
    defects::report(&t.pool, &a, &hold("on_hold"), &t.eng).await.unwrap();
    assert_eq!(t.defect(0).await.status, "open", "要負責人同意才生效");
    assert!(defects::decide(&t.pool, &a, false, "", &t.lead).await.is_err());
    defects::decide(&t.pool, &a, true, "", &t.lead).await.unwrap();
    let d = t.defect(0).await;
    assert!(d.status == "on_hold" && d.due && d.proposal.is_none());
    defects::hold(&t.pool, &b, &hold("wont_fix"), &t.lead).await.unwrap();

    let r2 = t.retest(&r1).await;
    t.open(&r2, "r2").await;
    let v = t.view(&r2).await;
    assert!(v.items.iter().all(|i| i.item.result == "known"));
    assert!(message(rounds::judge(&t.pool, &v.items[0].item.id, 1, "pass", "", &t.amy).await).contains("已知問題"));
    assert_eq!(t.submit(&r2).await.unwrap(), "known_issues");
    assert!(rounds::release(&t.pool, &r2, "趕上線", "", &t.eng).await.is_err(), "要寫已知影響");
    rounds::release(&t.pool, &r2, "趕上線", "報表少一欄", &t.eng).await.unwrap();
    assert!(rounds::release(&t.pool, &r2, "a", "b", &t.eng).await.is_err());
    assert_eq!((t.defect(0).await.status.as_str(), t.defect(1).await.status.as_str()), ("on_hold", "closed"), "不修放行過就結案，暫緩的還在");
    let rep = report::load(&t.pool, &r2, "x").await.unwrap();
    assert_eq!((rep["conclusion"].as_str(), rep["submitted_conclusion"].as_str(), rep["release"]["by"].as_str()), (Some("released"), Some("known_issues"), Some("工程師")));
    assert_eq!(rep["known_issues"].as_array().unwrap().len(), 2);

    // 下一版從頭建立，暫緩的仍然擋住；改回處理並修好後才要重測。
    let new = NewRound { items: vec![content("丙")], ..Default::default() };
    let r3 = rounds::create(&t.pool, P, &new, None, &t.lead).await.unwrap();
    t.open(&r3, "r3").await;
    let i = t.view(&r3).await.items.iter().find(|i| i.item.steps == "丙").unwrap().item.clone();
    rounds::judge(&t.pool, &i.id, i.rev, "pass", "", &t.amy).await.unwrap();
    assert_eq!(t.submit(&r3).await.unwrap(), "known_issues");
    defects::resume(&t.pool, &a, "客戶回覆了", &t.eng).await.unwrap();
    t.fix(&a).await;
    let r4 = t.retest(&r3).await;
    assert_eq!(t.view(&r4).await.items.iter().find(|i| i.item.steps == "甲").unwrap().item.result, "pending");
}

#[tokio::test]
async fn a_false_alarm_outside_the_list_can_be_dismissed_before_sending() {
    let t = setup().await;
    let r = t.round(&["甲"]).await;
    t.judge(&r, 0, "pass", &t.amy).await.unwrap();
    let d = defects::report_extra(&t.pool, &r, &content("別的"), "怪怪的", &t.ben).await.unwrap();
    assert!(defects::dismiss(&t.pool, &d, "", &t.lead).await.is_err());
    defects::dismiss(&t.pool, &d, "本來就這樣", &t.lead).await.unwrap();
    assert_eq!(t.submit(&r).await.unwrap(), "passed");
}

#[tokio::test]
async fn a_case_that_breaks_again_points_to_the_old_problem() {
    let t = setup().await;
    let case = cases::create(&t.pool, P, &content("甲"), true, true, &t.lead).await.unwrap();
    let r1 = t.round(&[]).await;
    t.judge(&r1, 0, "fail", &t.amy).await.unwrap();
    t.submit(&r1).await.unwrap();
    t.fix(&t.defect(0).await.id).await;
    for want in ["pass", "fail"] {
        let r = rounds::create(&t.pool, P, &NewRound { case_ids: vec![case.clone()], ..Default::default() }, None, &t.lead).await.unwrap();
        assert_eq!(t.view(&r).await.items.len(), 1, "同一個案例的問題不要重複列");
        t.open(&r, "r").await;
        t.judge(&r, 0, want, &t.amy).await.unwrap();
        t.submit(&r).await.unwrap();
    }
    assert_eq!(t.defect(1).await.previous_id, Some(t.defect(0).await.id));
}

// ---- 截圖與報告 ----

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9])).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[tokio::test]
async fn screenshots_belong_to_the_person_testing_and_are_limited() {
    let t = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let r = t.round(&["甲"]).await;
    t.judge(&r, 0, "fail", &t.amy).await.unwrap();
    let item = t.view(&r).await.items[0].item.id.clone();
    let add = |by: Actor| shots_add(&t.pool, dir.path(), item.clone(), by);
    assert!(matches!(add(t.ben.clone()).await, Err(Error::Forbidden)));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "沒記錄的檔案要刪掉");
    let first = add(t.amy.clone()).await.unwrap();
    for _ in 1..shots::MAX_PER_OWNER {
        add(t.amy.clone()).await.unwrap();
    }
    assert!(message(add(t.amy.clone()).await).contains("最多 5 張"));
    shots::remove(&t.pool, dir.path(), &first.id, &t.amy).await.unwrap();
    assert!(!shots::path(dir.path(), &first.id).exists());
    t.submit(&r).await.unwrap();
    assert!(add(t.amy.clone()).await.is_err(), "送出後不能再改");
    assert_eq!(defects::list(&t.pool, P).await.unwrap()[0].files.len(), 4, "缺陷看得到項目的截圖");
    assert_eq!(purge_project(&t.pool, P).await.unwrap().len(), 4);
    for table in ["test_rounds", "test_items", "test_defects", "test_files", "test_cases", "test_team_projects", "test_log"] {
        let n: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(&t.pool).await.unwrap();
        assert_eq!(n, 0, "{table}");
    }
}

async fn shots_add(pool: &SqlitePool, root: &std::path::Path, item: String, by: Actor) -> Result<shots::Shot> {
    shots::add(pool, root, "item", &item, "a/b.png", png(), &by).await
}

#[tokio::test]
async fn the_report_is_frozen_when_sent_and_shows_user_text_as_text() {
    let t = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let r = t.round(&["<script>alert(1)</script>"]).await;
    let live = report::load(&t.pool, &r, "系統").await.unwrap();
    assert!(report::html(&live, true, 0, &|_| None).contains("測試尚未完成"));
    t.judge(&r, 0, "fail", &t.amy).await.unwrap();
    let item = t.view(&r).await.items[0].item.id.clone();
    shots_add(&t.pool, dir.path(), item, t.amy.clone()).await.unwrap();
    t.submit(&r).await.unwrap();
    let a = report::load(&t.pool, &r, "系統").await.unwrap();
    let keys: Vec<_> = a.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["schema_version", "project", "team", "complete", "conclusion", "round", "release", "testers", "counts", "ai", "items", "defects", "retested", "known_issues", "digest"]);
    assert_eq!((a["project"].as_str(), a["team"].as_str(), a["items"][0]["judged_by"].as_str(), a["defects"][0]["no"].as_str()), (Some("範例系統"), Some("測試一組"), Some("小美"), Some("D-001")));
    t.fix(&t.defect(0).await.id).await;
    sqlx::query("UPDATE testers SET name = '改名'").execute(&t.pool).await.unwrap();
    assert_eq!(report::load(&t.pool, &r, "別的名字").await.unwrap(), a, "送出後的事不影響報告");
    let files = report::files(&a);
    assert_eq!(files.len(), 1, "項目與缺陷共用的截圖只算一張");
    let image = |id: &str| std::fs::read(shots::path(dir.path(), id)).ok();
    for zh in [true, false] {
        let h = report::html(&a, zh, 0, &image);
        assert!(!h.contains("<script") && h.contains("&lt;script&gt;") && h.contains("data:image/png;base64,"));
        assert!(!h.contains("http-equiv=\"refresh\"") && h.contains(if zh { "不通過" } else { "Failed" }));
    }
}

// ---- 審查後補上 ----

#[tokio::test]
async fn nobody_judges_an_item_that_belongs_to_someone_else() {
    let t = setup().await;
    let r = t.round(&["一"]).await;
    let i = t.view(&r).await.items[0].item.clone();
    rounds::assign(&t.pool, &r, &[i.id.clone()], Some(&t.amy.id), "", &t.lead).await.unwrap();
    for other in [&t.ben, &t.lead] {
        assert!(message(t.judge(&r, 0, "pass", other).await).contains("小美"));
    }
    t.judge(&r, 0, "pass", &t.amy).await.unwrap();
}

#[tokio::test]
async fn a_case_changed_after_it_passed_is_tested_again() {
    let t = setup().await;
    let mut ids = Vec::new();
    for s in ["改內容", "改成每次都測", "停用", "不變"] {
        ids.push(cases::create(&t.pool, P, &content(s), false, true, &t.lead).await.unwrap());
    }
    let r1 = rounds::create(&t.pool, P, &NewRound { case_ids: ids.clone(), items: vec![content("壞的")], ..Default::default() }, None, &t.lead).await.unwrap();
    t.open(&r1, "r1").await;
    for n in 0..4 {
        t.judge(&r1, n, "pass", &t.amy).await.unwrap();
    }
    t.judge(&r1, 4, "fail", &t.amy).await.unwrap();
    assert_eq!(t.submit(&r1).await.unwrap(), "failed");
    t.fix(&t.defect(0).await.id).await;
    cases::update(&t.pool, &ids[0], 1, &content("新內容"), false, "active", &t.lead).await.unwrap();
    cases::update(&t.pool, &ids[1], 1, &content("改成每次都測"), true, "active", &t.lead).await.unwrap();
    cases::update(&t.pool, &ids[2], 1, &content("停用"), false, "disabled", &t.lead).await.unwrap();
    let r2 = t.retest(&r1).await;
    let now: Vec<(String, String)> = t.view(&r2).await.items.iter().map(|i| (i.item.steps.clone(), i.item.result.clone())).collect();
    let want = [("新內容", "pending"), ("改成每次都測", "pending"), ("不變", "pass"), ("壞的", "pending")];
    assert_eq!(now, want.map(|(a, b)| (a.to_string(), b.to_string())));
}

#[tokio::test]
async fn cancelling_a_round_keeps_the_problems_it_found() {
    let t = setup().await;
    let r1 = t.round(&["甲", "乙"]).await;
    t.judge(&r1, 0, "pass", &t.amy).await.unwrap();
    t.judge(&r1, 1, "fail", &t.amy).await.unwrap();
    t.submit(&r1).await.unwrap();
    t.fix(&t.defect(0).await.id).await;
    let r2 = t.retest(&r1).await;
    t.open(&r2, "r2").await;
    t.judge(&r2, 0, "fail", &t.amy).await.unwrap();
    t.judge(&r2, 1, "fail", &t.amy).await.unwrap();
    rounds::cancel(&t.pool, &r2, "裝錯版本", &t.lead).await.unwrap();
    assert_eq!(t.defect(0).await.status, "open", "重測不通過的要回到待修正");
    assert_eq!(t.defect(1).await.steps, "甲");
    let r3 = t.retest(&r1).await;
    let v = t.view(&r3).await;
    assert_eq!(v.items.iter().map(|i| i.item.result.as_str()).collect::<Vec<_>>(), ["known", "known"], "沿用的「通過」要換成已知問題");
    t.open(&r3, "r3").await;
    assert_eq!(t.submit(&r3).await.unwrap(), "known_issues");
}

#[tokio::test]
async fn a_problem_reported_fixed_too_late_still_shows_as_known() {
    let t = setup().await;
    let r1 = t.round(&["甲"]).await;
    t.judge(&r1, 0, "fail", &t.amy).await.unwrap();
    t.submit(&r1).await.unwrap();
    let r2 = t.retest(&r1).await;
    t.open(&r2, "r2").await;
    t.fix(&t.defect(0).await.id).await;
    assert_eq!(t.submit(&r2).await.unwrap(), "known_issues");
    let rep = report::load(&t.pool, &r2, "x").await.unwrap();
    assert_eq!(rep["known_issues"][0]["no"], "D-001");
}

// ---- 匯入 AI 測試結果 ----

fn bot() -> Actor {
    actor("s1", "建置流程")
}

fn import(key: &str, version: &str, ai: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"project": P, "version": version, "subject_hash": format!("sha-{version}"), "url": "https://uat.example.com", "idempotency_key": key, "ai": ai})
}

/// 一條主要流程、一項 AI 失敗、三項 AI 通過（其中一項建議人測）。
fn ai_body() -> serde_json::Value {
    let ok = |id: &str| serde_json::json!({"id": id, "steps": format!("{id} 操作"), "expected": "成功", "status": "pass", "actual": "看到成功", "evidence": "SECRET-LOG"});
    serde_json::json!({
        "intro": "報價系統", "main_flows": [{"steps": "登入後報價", "expected": "看到報價單"}],
        "checks": [ok("a"), ok("b"), ok("c"), {"id": "d", "steps": "d 操作", "expected": "成功", "status": "fail", "actual": "轉圈"}],
        "suggest": [{"check": "b", "reason": "金額很重要"}], "untested": [{"title": "寄信", "reason": "沒有信箱"}],
        "suites": [{"name": "單元測試", "passed": 120, "failed": 1, "failures": [{"name": "t1", "message": "boom"}]}],
    })
}

impl T {
    async fn samples(&self, n: i64) {
        save_settings(&self.pool, P, &Settings { samples: n, ..Default::default() }).await.unwrap();
    }
    async fn import(&self, body: &serde_json::Value) -> Result<(String, bool)> {
        external::import(&self.pool, &bot(), &serde_json::from_value(body.clone()).unwrap(), body).await
    }
    async fn step(&self, round: &str, steps: &str) -> rounds::Item {
        self.view(round).await.items.into_iter().find(|i| i.item.steps.starts_with(steps)).unwrap_or_else(|| panic!("沒有 {steps}")).item
    }
    async fn mark(&self, round: &str, steps: &str, result: &str) {
        let i = self.step(round, steps).await;
        rounds::judge(&self.pool, &i.id, i.rev, result, if result == "pass" { "" } else { "壞了" }, &self.amy).await.unwrap();
    }
}

#[tokio::test]
async fn an_import_lists_what_people_must_test() {
    let t = setup().await;
    t.samples(0).await;
    let body = import("k1", "r1", ai_body());
    let (id, new) = t.import(&body).await.unwrap();
    assert!(new);
    assert_eq!(t.import(&body).await.unwrap(), (id.clone(), false), "重送不會多建一輪");
    assert!(matches!(t.import(&import("k1", "r2", ai_body())).await, Err(Error::Conflict(_))));
    assert!(matches!(t.import(&import("k2", "r2", ai_body())).await, Err(Error::Conflict(_))), "一次只測一版");
    let want = [("登入後報價", "must", "pending"), ("d ", "must", "pending"), ("不照步驟", "must", "pending"), ("b ", "suggest", "pending"), ("a ", "optional", "ai_accepted"), ("c ", "optional", "ai_accepted")];
    for (steps, level, result) in want {
        let i = t.step(&id, steps).await;
        assert_eq!((i.level.as_str(), i.result.as_str()), (level, result), "{steps}");
    }
    let v = t.view(&id).await;
    assert_eq!((v.counts.total, v.counts.pending, v.counts.ai), (6, 4, 2));
    let shown = serde_json::to_string(&v).unwrap();
    assert!(shown.contains("報價系統") && shown.contains("寄信") && !shown.contains("SECRET-LOG") && !shown.contains("boom"), "測試人員看不到命令輸出");
    assert!(external::full(&t.pool, &id).await.unwrap().to_string().contains("SECRET-LOG"));

    assert!(message(rounds::open(&t.pool, &id, "r9", "https://x.example", "", &t.lead).await).contains("版本不能改"));
    let must = t.step(&id, "d ").await;
    assert!(message(rounds::remove_item(&t.pool, &must.id).await).contains("不能移除"));
    let suggested = t.step(&id, "b ").await;
    assert!(message(rounds::remove_item(&t.pool, &suggested.id).await).contains("不用測"), "不能用移除繞過原因");
    t.open(&id, "r1").await;
    for s in ["登入後報價", "d ", "不照步驟", "b "] {
        t.mark(&id, s, "pass").await;
    }
    assert_eq!(t.submit(&id).await.unwrap(), "passed");
    let rep = report::load(&t.pool, &id, "x").await.unwrap();
    assert_eq!((rep["counts"]["pass"].as_i64(), rep["counts"]["ai"].as_i64()), (Some(4), Some(2)), "分開計算");
    let html = report::html(&rep, true, 0, &|_| None);
    assert!(html.contains("AI 與自動測試") && html.contains("沒有經過人工測試") && html.contains("120") && !html.contains("SECRET-LOG"));
}

#[tokio::test]
async fn skipping_needs_a_reason_and_the_lead() {
    let t = setup().await;
    t.samples(0).await;
    let (id, _) = t.import(&import("k", "r1", ai_body())).await.unwrap();
    t.open(&id, "r1").await;
    let must = t.step(&id, "d ").await;
    for lead in [true, false] {
        assert!(message(rounds::skip(&t.pool, &must.id, must.rev, "不想測", lead, &t.lead).await).contains("必須由人測"));
    }
    let b = t.step(&id, "b ").await;
    assert!(rounds::skip(&t.pool, &b.id, b.rev, " ", false, &t.amy).await.is_err());
    rounds::skip(&t.pool, &b.id, b.rev, "上週測過", false, &t.amy).await.unwrap();
    let b = t.step(&id, "b ").await;
    assert_eq!((b.result.as_str(), b.skip_by.as_deref()), ("pending", Some("小美")), "同意前仍然算沒測");
    assert!(rounds::decide_skip(&t.pool, &b.id, b.rev, false, "", &t.lead).await.is_err(), "退回要說明");
    rounds::decide_skip(&t.pool, &b.id, b.rev, false, "金額要看", &t.lead).await.unwrap();
    let b = t.step(&id, "b ").await;
    assert_eq!(b.skip_by, None);
    rounds::skip(&t.pool, &b.id, b.rev, "上週測過", false, &t.amy).await.unwrap();
    let b = t.step(&id, "b ").await;
    rounds::decide_skip(&t.pool, &b.id, b.rev, true, "", &t.lead).await.unwrap();
    let b = t.step(&id, "b ").await;
    assert_eq!((b.result.as_str(), b.skip_ok_by.as_deref()), ("ai_accepted", Some("組長")));
    // 任何人都可以把 AI 測過的加回來測。
    rounds::claim(&t.pool, &b.id, b.rev, &t.ben).await.unwrap();
    let b = t.step(&id, "b ").await;
    assert_eq!((b.result.as_str(), b.assignee.as_deref(), b.skip_ok_by), ("pending", Some("阿斌"), None));
    // 人測不通過就是不通過；AI 說通過的記下來。
    rounds::judge(&t.pool, &b.id, b.rev, "fail", "金額錯了", &t.ben).await.unwrap();
    assert_eq!(t.submit(&id).await.unwrap(), "failed");
    let (missed, all) = rounds::ai_missed(&t.pool, P).await.unwrap();
    assert_eq!((missed.len(), all), (1, 1));
}

#[tokio::test]
async fn a_new_version_uses_its_own_ai_results() {
    let t = setup().await;
    t.samples(0).await;
    let (r1, _) = t.import(&import("k1", "r1", ai_body())).await.unwrap();
    rounds::add_items(&t.pool, &r1, &[], &[content("人工加的")], true, &t.lead).await.unwrap();
    t.open(&r1, "r1").await;
    for s in ["登入後報價", "不照步驟", "人工加的"] {
        t.mark(&r1, s, "pass").await;
    }
    t.mark(&r1, "b ", "fail").await;
    t.submit(&r1).await.unwrap();
    t.fix(&t.defect(0).await.id).await;

    // 同一版重測：沿用同一份 AI 結果，版本仍然固定。
    let same = t.retest(&r1).await;
    let v = t.view(&same).await;
    assert_eq!((v.round.version.as_str(), v.round.subject_sha.as_str(), v.round.source.as_str()), ("r1", "sha-r1", "external"));
    assert_eq!(t.step(&same, "a ").await.result, "ai_accepted");
    assert!(rounds::open(&t.pool, &same, "r2", "https://x.example", "", &t.lead).await.is_err());
    assert!(matches!(external::status(&t.pool, &actor("s2", "別人"), &same).await, Err(Error::NotFound)));
    rounds::cancel(&t.pool, &same, "有新版本", &t.lead).await.unwrap();

    // 新版本：AI 這次說 a 壞了；修正過的問題一定重測；自由操作做過就不再列。
    let mut ai = ai_body();
    ai["checks"][0]["status"] = "fail".into();
    let mut body = import("k2", "r2", ai);
    body["parent"] = r1.clone().into();
    let (r2, _) = t.import(&body).await.unwrap();
    let v = t.view(&r2).await;
    assert_eq!(v.items.iter().filter(|i| i.item.steps.starts_with("b ")).count(), 1);
    let b = t.step(&r2, "b ").await;
    assert_eq!((b.level.as_str(), b.result.as_str(), b.defect_id.is_some()), ("must", "pending", true));
    assert_eq!(t.step(&r2, "a ").await.level, "must");
    assert_eq!(t.step(&r2, "登入後報價").await.result, "pending", "主要流程每一版都要走");
    assert!(t.step(&r2, "人工加的").await.carried);
    assert!(!v.items.iter().any(|i| i.item.code == "explore"));
    let s = external::status(&t.pool, &bot(), &r2).await.unwrap();
    assert_eq!((s["status"].as_str(), s["parent"].as_str(), s["defects"][0]["no"].as_str()), (Some("preparing"), Some(r1.as_str()), Some("D-001")));
}

#[tokio::test]
async fn ai_screenshots_must_arrive_before_testing_starts() {
    let t = setup().await;
    t.samples(0).await;
    let dir = tempfile::tempdir().unwrap();
    let mut ai = ai_body();
    ai["checks"][0]["shots"] = serde_json::json!(["a1.png", "a2.png"]);
    ai["checks"][2]["shots"] = serde_json::json!(["c.png"]);
    let (id, _) = t.import(&import("k", "r1", ai)).await.unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(20, 20).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let add = |who: Actor, name: &'static str| external::add_shot(&t.pool, dir.path(), Box::leak(Box::new(who)), &id, name, png.get_ref().clone());
    assert!(matches!(add(actor("s2", "別人"), "a1.png").await, Err(Error::NotFound)));
    assert!(message(add(bot(), "other.png").await).contains("沒有列出"));
    for n in ["a1.png", "a1.png", "c.png"] {
        add(bot(), n).await.unwrap();
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2, "同名的取代，不留舊檔");
    assert_eq!(external::status(&t.pool, &bot(), &id).await.unwrap()["missing_shots"], serde_json::json!(["a2.png"]));
    t.open(&id, "r1").await;
    let a = t.step(&id, "a ").await;
    assert_eq!((a.level.as_str(), a.code.as_str(), a.result.as_str()), ("must", "ai_missing_shots", "pending"));
    let v = t.view(&id).await;
    let c = v.items.iter().find(|i| i.item.steps.starts_with("c ")).unwrap();
    assert_eq!((c.item.result.as_str(), c.ai_files.len()), ("ai_accepted", 1));
    assert!(matches!(add(bot(), "a2.png").await, Err(Error::Conflict(_))), "開始後不能再補");
    assert!(matches!(external::cancel(&t.pool, &bot(), &id, "x").await, Err(Error::Conflict(_))));
    assert_eq!(purge_project(&t.pool, P).await.unwrap().len(), 2);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM test_ai_reports").fetch_one(&t.pool).await.unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_version_needs_a_main_flow_walked_by_a_person() {
    let t = setup().await;
    t.samples(0).await;
    let mut ai = ai_body();
    ai["main_flows"] = serde_json::json!([]);
    let (id, _) = t.import(&import("k", "r1", ai)).await.unwrap();
    assert!(message(rounds::open(&t.pool, &id, "r1", "https://x.example", "", &t.lead).await).contains("主要流程"));
    let code = || async { next::of(&t.pool, P, next::Viewer::Tester { id: &t.lead.id, lead: true }).await.unwrap().code };
    assert_eq!(code().await, "fill_main");
    rounds::add_items(&t.pool, &id, &[], &[content("走一次報價")], true, &t.lead).await.unwrap();
    assert_eq!(code().await, "start");
    t.open(&id, "r1").await;
    // 負責人改了內容，原本的 AI 結果就不算數。
    let b = t.step(&id, "b ").await;
    rounds::edit_item(&t.pool, &b.id, b.rev, &content("b 新操作"), "講清楚", &t.lead).await.unwrap();
    let b = t.step(&id, "b ").await;
    assert_eq!((b.level.as_str(), b.ai), ("must", None));
    let a = t.step(&id, "a ").await;
    rounds::edit_item(&t.pool, &a.id, a.rev, &content("a 新操作"), "講清楚", &t.lead).await.unwrap();
    assert_eq!(t.step(&id, "a ").await.result, "pending");
}

fn check(id: &str, pre: &str, steps: &str, status: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "precondition": pre, "steps": steps, "expected": format!("{steps}的結果"), "status": status, "actual": "看到", "evidence": "log"})
}

fn next(key: &str, version: &str, parent: &str, ai: serde_json::Value) -> serde_json::Value {
    let mut b = import(key, version, ai);
    b["parent"] = parent.into();
    b
}

#[tokio::test]
async fn an_old_pass_does_not_hide_a_new_ai_failure() {
    let t = setup().await;
    t.samples(0).await;
    let (r1, _) = t.import(&import("k1", "r1", ai_body())).await.unwrap();
    rounds::add_items(&t.pool, &r1, &[], &[content("甲"), content("乙"), content("走一遍")], true, &t.lead).await.unwrap();
    t.open(&r1, "r1").await;
    for s in ["甲", "走一遍"] {
        t.mark(&r1, s, "pass").await;
    }
    t.mark(&r1, "b ", "fail").await;
    t.submit(&r1).await.unwrap();
    // 甲：人測過，但 AI 這一版說壞了；乙：上一輪沒測到，AI 說通過；走一遍：這一版的主要流程。
    let ai = serde_json::json!({"main_flows": [{"steps": "走一遍", "expected": "走一遍的結果"}], "checks": [check("a", "", "甲", "fail"), check("b", "", "乙", "pass")]});
    let (r2, _) = t.import(&next("k2", "r2", &r1, ai)).await.unwrap();
    for s in ["甲", "乙", "走一遍"] {
        let i = t.step(&r2, s).await;
        assert_eq!((i.level.as_str(), i.result.as_str(), i.carried), ("must", "pending", false), "{s}");
    }
    t.open(&r2, "r2").await;
    t.mark(&r2, "甲", "fail").await;
    t.submit(&r2).await.unwrap();
    // 乙還是沒測：人工加入的不會因為附上過 AI 結果，就變成 AI 的項目。
    let (r3, _) = t.import(&next("k3", "r3", &r2, serde_json::json!({"checks": [check("b", "", "乙", "pass")]}))).await.unwrap();
    let i = t.step(&r3, "乙").await;
    assert_eq!((i.level.as_str(), i.result.as_str()), ("must", "pending"));
}

#[tokio::test]
async fn the_same_steps_under_another_condition_are_another_test() {
    let t = setup().await;
    t.samples(0).await;
    let both = |a: &str, b: &str| serde_json::json!({"main_flows": [{"steps": "首頁", "expected": "有"}], "checks": [check("a", "一般帳號", "甲", a), check("b", "主管帳號", "甲", b)]});
    let (r1, _) = t.import(&import("k1", "r1", both("fail", "fail"))).await.unwrap();
    let pre = |v: rounds::View| v.items.into_iter().filter(|i| i.item.steps == "甲").map(|i| (i.item.precondition, i.item.result)).collect::<Vec<_>>();
    assert_eq!(pre(t.view(&r1).await).len(), 2);
    t.open(&r1, "r1").await;
    for i in t.view(&r1).await.items.into_iter().filter(|i| i.item.steps == "甲") {
        let bad = i.item.precondition == "主管帳號";
        rounds::judge(&t.pool, &i.item.id, i.item.rev, if bad { "fail" } else { "pass" }, if bad { "壞了" } else { "" }, &t.amy).await.unwrap();
    }
    t.submit(&r1).await.unwrap();
    t.fix(&t.defect(0).await.id).await;
    let (r2, _) = t.import(&next("k2", "r2", &r1, both("pass", "pass"))).await.unwrap();
    assert_eq!(pre(t.view(&r2).await), [("主管帳號".to_string(), "pending".to_string()), ("一般帳號".into(), "ai_accepted".into())].into_iter().rev().collect::<Vec<_>>(), "重測的是出問題的那個條件");
}

#[tokio::test]
async fn a_fixed_main_flow_can_be_tested_again_and_the_next_round_is_findable() {
    let t = setup().await;
    t.samples(0).await;
    let ai = serde_json::json!({"main_flows": [{"steps": "下單", "expected": "看到訂單"}]});
    let (r1, _) = t.import(&import("k1", "r1", ai.clone())).await.unwrap();
    t.open(&r1, "r1").await;
    t.mark(&r1, "下單", "fail").await;
    t.submit(&r1).await.unwrap();
    t.fix(&t.defect(0).await.id).await;
    let same = t.retest(&r1).await;
    assert_eq!(external::status(&t.pool, &bot(), &r1).await.unwrap()["next_round"], serde_json::json!(same));
    assert!(matches!(external::cancel(&t.pool, &bot(), &same, "x").await, Err(Error::Conflict(_))), "負責人建的由負責人取消");
    t.open(&same, "r1").await;
    t.mark(&same, "下單", "fail").await;
    t.submit(&same).await.unwrap();
    t.fix(&t.defect(0).await.id).await;
    let (r2, _) = t.import(&next("k2", "r2", &same, ai)).await.unwrap();
    t.open(&r2, "r2").await;
    t.mark(&r2, "下單", "pass").await;
}

#[tokio::test]
async fn the_shared_report_has_no_program_output() {
    let t = setup().await;
    t.samples(0).await;
    let (id, _) = t.import(&import("k", "r1", ai_body())).await.unwrap();
    let rep = report::load(&t.pool, &id, "x").await.unwrap().to_string();
    assert!(rep.contains("t1") && !rep.contains("boom"), "只留測試名稱，訊息在桌面版看");
}

// ---- 人測結果回到 AI 測試 ----

fn covering(id: &str, steps: &str, status: &str, covers: &[&str]) -> serde_json::Value {
    let mut c = check(id, "", steps, status);
    c["covers"] = serde_json::json!(covers);
    c["reason"] = "沒有測試資料".into();
    c
}

fn flow(checks: Vec<serde_json::Value>) -> serde_json::Value {
    serde_json::json!({"main_flows": [{"steps": "首頁", "expected": "有"}], "checks": checks})
}

impl T {
    async fn wanted(&self, r: &str) -> serde_json::Value {
        coverage::list(&self.pool, P).await.unwrap()["items"].as_array().unwrap().iter().find(|i| i["refs"].as_array().unwrap().iter().any(|x| x == r)).cloned().unwrap_or_default()
    }
    /// 全部通過並送出。
    async fn pass_all(&self, id: &str, version: &str) {
        self.open(id, version).await;
        for i in self.view(id).await.items.into_iter().filter(|i| i.item.result == "pending") {
            rounds::judge(&self.pool, &i.item.id, i.item.rev, "pass", "", &self.amy).await.unwrap();
        }
        assert_eq!(self.submit(id).await.unwrap(), "passed");
    }
    /// 甲壞了（AI 說通過）→ 修好 → r2 重測通過結案。
    async fn fixed_problem(&self) -> String {
        self.samples(0).await;
        let (r1, _) = self.import(&import("k1", "r1", flow(vec![check("a", "", "甲", "pass")]))).await.unwrap();
        self.open(&r1, "r1").await;
        let a = self.step(&r1, "甲").await;
        rounds::claim(&self.pool, &a.id, a.rev, &self.amy).await.unwrap();
        self.mark(&r1, "甲", "fail").await;
        assert_eq!(self.wanted("D-001").await, serde_json::Value::Null, "還沒送出的不列");
        for s in ["首頁", "不照步驟"] {
            self.mark(&r1, s, "pass").await;
        }
        self.submit(&r1).await.unwrap();
        let d = self.wanted("D-001").await;
        assert_eq!((d["required"].as_bool(), d["ai_missed"].as_bool(), d["defects"][0]["actual"].as_str()), (Some(false), Some(true), Some("壞了")));
        self.fix(&self.defect(0).await.id).await;
        assert_eq!(self.wanted("D-001").await["required"], true);
        let (r2, _) = self.import(&next("k2", "r2", &r1, flow(vec![]))).await.unwrap();
        assert_eq!(self.view(&r2).await.items.iter().filter(|i| i.item.steps == "甲").count(), 1, "重測和補測是同一項");
        self.pass_all(&r2, "r2").await;
        assert_eq!(self.defect(0).await.status, "closed");
        r2
    }
}

#[tokio::test]
async fn a_fixed_problem_is_tested_by_people_until_the_ai_covers_it() {
    let t = setup().await;
    let r2 = t.fixed_problem().await;
    // AI 沒有對應：每一版都要人測，不能因為上次通過就沿用，也不能移除。
    let mut last = r2;
    for (n, v) in ["r3", "r4"].into_iter().enumerate() {
        let (id, _) = t.import(&next(v, v, &last, flow(vec![check("x", "", "別的", "pass")]))).await.unwrap();
        let i = t.step(&id, "甲").await;
        assert_eq!((i.level.as_str(), i.code.as_str(), i.why.as_str(), i.result.as_str()), ("must", "ai_uncovered", "D-001", "pending"), "第 {n} 次");
        assert!(rounds::remove_item(&t.pool, &i.id).await.is_err());
        let s = external::status(&t.pool, &bot(), &id).await.unwrap();
        assert_eq!(s["uncovered"], serde_json::json!([{"refs": ["D-001"], "title": "甲"}]));
        t.pass_all(&id, v).await;
        last = id;
    }
    // 沒有真的測：不算涵蓋，但那項檢查本來就要人測，不重複列。
    let (id, _) = t.import(&next("r5", "r5", &last, flow(vec![covering("n", "甲的自動測試", "skipped", &["D-001"])]))).await.unwrap();
    let v = t.view(&id).await;
    assert!(!v.items.iter().any(|i| i.item.steps == "甲"));
    assert_eq!(v.items.iter().find(|i| i.item.steps == "甲的自動測試").unwrap().item.level, "must");
    assert_eq!(t.wanted("D-001").await["covered"], false);
    external::cancel(&t.pool, &bot(), &id, "重送").await.unwrap();
    // 有對應也有證據：不用再人測。
    let (id, _) = t.import(&next("r6", "r6", &last, flow(vec![covering("n", "甲的自動測試", "pass", &["d-1"])]))).await.unwrap();
    assert!(!t.view(&id).await.items.iter().any(|i| i.item.steps == "甲"));
    assert_eq!(external::status(&t.pool, &bot(), &id).await.unwrap()["uncovered"], serde_json::json!([]));
    let d = t.wanted("D-001").await;
    assert_eq!((d["covered"].as_bool(), d["covered_by"].clone()), (Some(true), serde_json::json!(["n"])));
}

#[tokio::test]
async fn the_case_library_is_listed_and_a_problem_follows_its_case() {
    let t = setup().await;
    let r2 = t.fixed_problem().await;
    let plain = cases::create(&t.pool, P, &content("丙"), false, true, &t.lead).await.unwrap();
    let draft = cases::create(&t.pool, P, &content("丁"), false, false, &t.amy).await.unwrap();
    assert!(!plain.is_empty() && !draft.is_empty());
    let c = defects::to_case(&t.pool, &t.defect(0).await.id, &t.lead).await.unwrap();
    assert_eq!(t.wanted("D-001").await["kind"], "defect", "草稿還沒核准，問題照舊");
    let all = |v: serde_json::Value| v["items"].as_array().unwrap().iter().map(|i| i["refs"].clone()).collect::<Vec<_>>();
    cases::update(&t.pool, &c, 1, &content("甲改"), false, "active", &t.lead).await.unwrap();
    assert_eq!(all(coverage::list(&t.pool, P).await.unwrap()), [serde_json::json!(["T-001"]), serde_json::json!(["T-003", "D-001"])]);
    assert_eq!((t.wanted("T-001").await["required"].as_bool(), t.wanted("T-003").await["required"].as_bool()), (Some(false), Some(true)));

    // 一般案例沒有對應只提醒；修好的問題用案例目前的內容請人測。
    let (id, _) = t.import(&next("k3", "r3", &r2, flow(vec![]))).await.unwrap();
    assert!(!t.view(&id).await.items.iter().any(|i| i.item.steps == "丙"));
    assert_eq!((t.step(&id, "甲改").await.why, t.step(&id, "甲改").await.case_id), ("T-003、D-001".to_string(), Some(c.clone())));
    external::cancel(&t.pool, &bot(), &id, "重送").await.unwrap();
    // 停用案例：不再要求。用過的編號仍然可以填。
    cases::update(&t.pool, &c, 2, &content("甲改"), false, "disabled", &t.lead).await.unwrap();
    assert_eq!(all(coverage::list(&t.pool, P).await.unwrap()), [serde_json::json!(["T-001"])]);
    assert!(message(t.import(&next("k4", "r3", &r2, flow(vec![covering("n", "x", "pass", &["D-099"])]))).await).contains("D-099"));
    let (id, _) = t.import(&next("k5", "r3", &r2, flow(vec![covering("n", "x", "pass", &["D-001", "T-003"])]))).await.unwrap();
    assert!(!t.view(&id).await.items.iter().any(|i| i.item.code == "ai_uncovered"));
}

#[tokio::test]
async fn problems_that_were_not_real_are_not_asked_for() {
    let t = setup().await;
    let r1 = t.round(&["乙"]).await;
    let d = defects::report_extra(&t.pool, &r1, &content("甲"), "怪怪的", &t.amy).await.unwrap();
    assert_eq!(t.wanted("D-001").await, serde_json::Value::Null, "還沒送出的不列");
    defects::dismiss(&t.pool, &d, "看錯", &t.lead).await.unwrap();
    t.judge(&r1, 0, "fail", &t.amy).await.unwrap();
    t.submit(&r1).await.unwrap();
    defects::report(&t.pool, &t.defect(1).await.id, &FixReport { result: "not_a_bug".into(), reason: "規格如此".into(), ..Default::default() }, &t.eng).await.unwrap();
    assert_eq!(t.wanted("D-001").await, serde_json::Value::Null);
    assert_eq!(t.wanted("D-002").await["required"], false, "沒有修改，不要求補測試");
    let r2 = t.retest(&r1).await;
    t.pass_all(&r2, "r1").await;
    assert_eq!(coverage::list(&t.pool, P).await.unwrap(), serde_json::json!({"project": P, "based_on": null, "items": []}));
}

#[tokio::test]
async fn the_problem_list_says_what_is_new_still_there_or_not_tested_and_keeps_engineering_notes_apart() {
    let t = setup().await;
    assert!(message(problems::collect(&t.pool, P, "範例系統", 0).await.map(|_| ())).contains("還沒有送出過"));
    let r1 = t.round(&["1. 填 -100\n2. 按儲存", "開首頁", "登出"]).await;
    t.judge(&r1, 0, "fail", &t.amy).await.unwrap();
    t.judge(&r1, 1, "fail", &t.amy).await.unwrap();
    t.judge(&r1, 2, "fail", &t.amy).await.unwrap();
    t.submit(&r1).await.unwrap();
    let list = || async { problems::collect(&t.pool, P, "範例系統", 0).await.unwrap().0 };
    let v = list().await;
    assert_eq!((&v["formatVersion"], &v["summary"]["byState"]["新問題"], &v["summary"]["byKind"]["未分類"]), (&serde_json::json!(1), &serde_json::json!(3), &serde_json::json!(3)));
    assert_eq!(v["problems"][0]["tests"][0]["steps"], serde_json::json!(["填 -100", "按儲存"]));

    let (a, b, c) = (t.defect(0).await, t.defect(1).await, t.defect(2).await);
    let tri = problems::Triage { severity: "high".into(), kind: "api".into(), advice: problems::Advice { at: "a.rs:3".into(), how: "加檢查".into(), note: String::new() } };
    problems::save_triage(&t.pool, &a.id, &tri, &t.eng).await.unwrap();
    assert!(problems::save_triage(&t.pool, &a.id, &problems::Triage { severity: "x".into(), ..Default::default() }, &t.eng).await.is_err());
    assert!(!serde_json::to_string(&defects::list(&t.pool, P).await.unwrap()).unwrap().contains("a.rs"), "測試網頁拿不到程式位置");
    assert!(!serde_json::to_string(&history(&t.pool, &a.id).await.unwrap()).unwrap().contains("a.rs"));

    // 下一輪：第一個重測仍不通過、第二個沒修所以沒測、第三個修好了。
    t.fix(&a.id).await;
    t.fix(&c.id).await;
    let r2 = t.retest(&r1).await;
    t.open(&r2, "r2").await;
    assert_eq!(list().await["version"], "r1", "還在測的不算");
    for (n, i) in t.view(&r2).await.items.iter().enumerate() {
        match &i.item.defect_id {
            Some(d) if *d == a.id => t.judge(&r2, n, "fail", &t.amy).await.unwrap(),
            Some(d) if *d == c.id => t.judge(&r2, n, "pass", &t.amy).await.unwrap(),
            _ => {}
        }
    }
    t.submit(&r2).await.unwrap();
    let v = list().await;
    let p = |n: usize| v["problems"][n].clone();
    assert_eq!((v["problems"].as_array().unwrap().len(), p(0)["state"].as_str(), p(0)["firstVersion"].as_str(), p(0)["lastVersion"].as_str()), (2, Some("仍存在"), Some("r1"), Some("r2")));
    assert_eq!((p(0)["severity"].as_str(), p(0)["kind"].as_str(), p(0)["advice"]["at"].as_str(), p(0)["advice"]["note"].is_null()), (Some("High"), Some("API 後端"), Some("a.rs:3"), true));
    assert_eq!((p(1)["id"].as_str(), p(1)["state"].as_str(), p(1)["tests"][0]["status"].as_str(), p(1)["tests"][0]["testedAt"].is_null()), (Some(report::defect_no(b.no).as_str()), Some("本次未測"), Some("未測"), true));
    assert_eq!((v["resolved"][0]["id"].as_str(), v["resolved"][0]["result"].as_str()), (Some("D-003"), Some("已修正")));
    let h = problems::html(&v, &|_| None);
    assert!(h.contains("加檢查") && h.contains("本次未測") && !h.contains("<script"));
    assert!(problems::save_triage(&t.pool, &c.id, &tri, &t.eng).await.is_err(), "結案的不能改");
}

fn listed(run: &str, at: &str, problems: serde_json::Value) -> import::List {
    serde_json::from_value(serde_json::json!({"formatVersion": 1, "edition": "UAT", "runId": run, "version": format!("UAT {run}"), "reportAt": at, "problems": problems, "unregisteredFailures": []})).unwrap()
}

fn bug(id: &str, kind: &str, severity: &str, tested: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "state": "仍存在", "kind": kind, "severity": severity, "title": format!("{id} 的標題"), "advice": {"at": "A.java:1", "how": "加檢查", "note": null}, "intermittent": true, "notReproduced": false,
        "firstSeen": "2026-12-22", "firstVersion": "r8", "lastTested": tested, "lastVersion": "UAT r35",
        "tests": [{"id": "TC-1", "title": "t", "status": "失敗", "role": "Administrator", "steps": ["開頁面", "按儲存"], "expected": "被拒絕", "actual": "被接受", "untestedReason": null, "testedAt": tested,
            "evidence": [{"caption": "c", "screenshot": "E:\\kit\\run1\\TC-1_02.jpg", "raw": null}]}]})
}

#[tokio::test]
async fn an_imported_list_keeps_its_numbers_and_later_lists_update_the_same_problems() {
    let t = setup().await;
    let go = |l: import::List, close: bool, dry: bool| { let (p, by) = (t.pool.clone(), t.eng.clone()); async move { import::apply(&p, P, &l, close, dry, &by).await } };
    let first = || serde_json::json!([bug("BUG-0001", "UI 畫面", "友善度 高", "2026-12-30 17:00:00"), bug("BUG-0002", "API 後端", "High", "2026-12-30 17:00:00"), bug("BUG-0003", "API 後端", "Low", "2026-12-30 17:00:00")]);
    let day = "2026-12-30 18:00:00";

    assert_eq!(go(listed("r35", day, first()), false, true).await.unwrap().added.len(), 3);
    assert!(defects::list(&t.pool, P).await.unwrap().is_empty(), "預覽不寫入");
    let o = go(listed("r35", day, first()), false, false).await.unwrap();
    assert_eq!((o.added.len(), o.shots.len(), o.shots[0].name.as_str()), (3, 3, "run1_TC-1_02.jpg"));
    let (a, b) = (t.defect(0).await, t.defect(1).await);
    assert_eq!((a.label().as_str(), a.steps.as_str(), a.auto_check, b.auto_check), ("BUG-0001（D-001）", "1. 開頁面\n2. 按儲存", false, true));

    // 再輸出：編號、原文、步驟都和匯入的一樣。
    let v = problems::collect(&t.pool, P, "範例系統", 0).await.unwrap().0;
    for (out, was) in v["problems"].as_array().unwrap().iter().zip(first().as_array().unwrap()) {
        for k in ["id", "state", "kind", "severity", "title", "advice", "intermittent", "firstSeen", "firstVersion", "lastTested", "lastVersion"] {
            assert_eq!(out[k], was[k], "{k}");
        }
        for k in ["id", "status", "role", "steps", "expected", "actual", "testedAt"] {
            assert_eq!(out["tests"][0][k], was["tests"][0][k], "{k}");
        }
    }

    // 後端問題不排進人工清單，修好了也一樣；但沒解決就不能算通過。
    t.fix(&b.id).await;
    let r1 = t.round(&["開首頁"]).await;
    let bound: Vec<_> = t.view(&r1).await.items.iter().filter_map(|i| i.item.defect_id.clone()).collect();
    assert_eq!(bound, [a.id.clone()]);
    t.judge(&r1, 0, "pass", &t.amy).await.unwrap();
    assert_eq!(t.submit(&r1).await.unwrap(), "known_issues");

    // 下一份清單：1 還在、2 測到還在（修了沒好）、3 不見了。人改過的嚴重度不蓋掉。
    let mine = problems::Triage { severity: "critical".into(), ..problems::triage(&t.pool, &a.id).await.unwrap() };
    problems::save_triage(&t.pool, &a.id, &mine, &t.eng).await.unwrap();
    let mut x = bug("BUG-0001", "UI 畫面", "Medium", "2030-01-01 10:00:00");
    x["advice"]["how"] = "改這裡".into();
    let next = || listed("r36", "2030-01-01 11:00:00", serde_json::json!([x.clone(), bug("BUG-0002", "API 後端", "High", "2030-01-01 10:00:00")]));
    let o = go(next(), false, false).await.unwrap();
    assert_eq!((o.updated.len(), o.reopened.len(), o.missing[0].id.as_str()), (1, 1, "BUG-0003"));
    assert_eq!((t.defect(1).await.status.as_str(), t.defect(2).await.status.as_str()), ("open", "open"), "沒同意就不結案");
    let now = problems::triage(&t.pool, &a.id).await.unwrap();
    assert_eq!((now.severity.as_str(), now.advice.how.as_str()), ("critical", "改這裡"));
    assert!(message(go(listed("r35", day, first()), false, false).await).contains("更新的清單"));
    go(next(), true, false).await.unwrap();
    let c = t.defect(2).await;
    assert_eq!((c.status.as_str(), c.resolution.as_deref()), ("closed", Some("fixed")));

    // 有編號重複、自己下載的清單、格式不對：整份不匯入。
    let n = |l| go(l, false, false);
    assert!(message(n(listed("x", "2031-01-01", serde_json::json!([x.clone(), x.clone()]))).await).contains("兩個"));
    assert!(message(n(listed(&r1, "2031-01-01", serde_json::json!([]))).await).contains("這個測試中心"));
    assert!(message(n(listed("x", "", serde_json::json!([]))).await).contains("reportAt"));
}
