use super::rounds::NewRound;
use super::rules::FixReport;
use super::*;
use people::{Team, TeamMember, TeamRole};
use sqlx::sqlite::SqlitePoolOptions;

const P: &str = "p1";

struct T {
    pool: SqlitePool,
    lead: Actor,
    amy: Actor,
    ben: Actor,
    eng: Actor,
}

fn actor(id: &str, name: &str) -> Actor {
    Actor { id: id.into(), name: name.into() }
}

fn content(steps: &str) -> Content {
    Content { title: String::new(), precondition: String::new(), steps: steps.into(), expected: format!("{steps}的結果") }
}

async fn setup() -> T {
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
    async fn round(&self, steps: &[&str]) -> String {
        let new = NewRound { items: steps.iter().map(|s| content(s)).collect(), ..Default::default() };
        let id = rounds::create(&self.pool, P, &new, None, &self.lead).await.unwrap();
        self.open(&id, "r1").await;
        id
    }
    async fn open(&self, id: &str, version: &str) {
        rounds::open(&self.pool, id, version, "https://uat.example.com", "改了金額", &self.lead).await.unwrap();
    }
    async fn view(&self, id: &str) -> rounds::View {
        rounds::view(&self.pool, id).await.unwrap()
    }
    async fn judge(&self, round: &str, n: usize, result: &str, by: &Actor) -> Result<()> {
        let i = self.view(round).await.items[n].item.clone();
        rounds::judge(&self.pool, &i.id, i.rev, result, if result == "pass" { "" } else { "畫面空白" }, by).await
    }
    async fn submit(&self, round: &str) -> Result<&'static str> {
        let rev = self.view(round).await.round.rev;
        rounds::submit(&self.pool, round, rev, "範例系統", &self.lead).await
    }
    async fn retest(&self, parent: &str) -> String {
        rounds::create(&self.pool, P, &NewRound::default(), Some(parent), &self.lead).await.unwrap()
    }
    async fn defect(&self, n: usize) -> defects::Defect {
        let mut all = defects::list(&self.pool, P).await.unwrap();
        all.reverse();
        all[n].defect.clone()
    }
    async fn fix(&self, id: &str) {
        defects::report(&self.pool, id, &FixReport { result: "fixed".into(), reason: "沒檢查負數".into(), version: "r2".into(), tests: "新增負數測試".into(), impact: "退款".into(), ..Default::default() }, &self.eng).await.unwrap();
    }
}

fn hold(result: &str) -> FixReport {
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
    assert_eq!(keys, ["schema_version", "project", "team", "complete", "conclusion", "round", "release", "testers", "counts", "items", "defects", "retested", "known_issues", "digest"]);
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
