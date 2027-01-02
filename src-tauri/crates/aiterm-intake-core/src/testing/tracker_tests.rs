//! 對著一台假的 ClickUp 跑：它記得 Task、狀態、留言與附件，也可以照指示出錯。
use super::super::tests::{hold, setup, P, T};
use super::*;
use axum::extract::{Path as P2, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
struct FakeTask {
    name: String,
    description: String,
    status: String,
    priority: Value,
    comments: Vec<String>,
    /// 最後更新的時間（毫秒）、所在的 List、指派給誰。
    updated: i64,
    list: String,
    who: Vec<&'static str>,
    files: usize,
    /// 附件的內容。
    sent: Vec<String>,
}

#[derive(Default)]
struct Cloud {
    tasks: Vec<FakeTask>,
    gone: Vec<usize>,
    statuses: Vec<(&'static str, &'static str)>,
    bad_token: bool,
    hidden_list: bool,
    /// （路徑的結尾, 回應碼, 要不要真的做, 幾次）
    fail: Option<(&'static str, u16, bool, usize)>,
    calls: Vec<String>,
    clock: i64,
    no_pdf: bool,
    /// 一頁幾個 Task。
    page: usize,
    /// 清單查詢回的是舊的狀態。
    stale: Option<&'static str>,
}

impl Cloud {
    fn touch(&mut self, n: usize) {
        self.clock += 1000;
        self.tasks[n].updated = self.clock;
    }
}

type Fake = Arc<Mutex<Cloud>>;

/// 憑證不對或照指示出錯。`Ok(true)`＝做完再回錯誤。
fn gate(c: &mut Cloud, h: &HeaderMap, m: &str, path: &str) -> std::result::Result<Option<Response>, Response> {
    c.calls.push(format!("{m} {path}"));
    assert_eq!(h["authorization"], "pk_secret");
    let err = |code: u16| (StatusCode::from_u16(code).unwrap(), [("X-RateLimit-Reset", (now() + 40).to_string())], Json(json!({"err": "nope", "ECODE": "X"}))).into_response();
    if c.bad_token || (c.hidden_list && path != "/user") {
        return Err(err(401));
    }
    if let Some((end, code, does, n)) = c.fail {
        if format!("{m} {path}").ends_with(end) {
            c.fail = (n > 1).then_some((end, code, does, n - 1));
            return if does { Ok(Some(err(code))) } else { Err(err(code)) };
        }
    }
    Ok(None)
}

macro_rules! gate {
    ($c:expr, $h:expr, $m:expr, $p:expr) => {
        match gate(&mut $c, &$h, $m, $p) {
            Ok(after) => after,
            Err(r) => return r,
        }
    };
}

fn idx(c: &Cloud, id: &str) -> Option<usize> {
    id.strip_prefix("t").and_then(|n| n.parse().ok()).filter(|n| *n < c.tasks.len() && !c.gone.contains(n))
}

fn shown(n: usize, t: &FakeTask) -> Value {
    let who: Vec<Value> = t.who.iter().map(|w| json!({"username": w})).collect();
    json!({"id": format!("t{n}"), "url": format!("https://app.clickup.com/t/t{n}"), "name": t.name, "description": t.description, "status": {"status": t.status}, "list": {"id": t.list}, "date_updated": t.updated.to_string(), "assignees": who})
}

async fn cloud() -> (Fake, String) {
    let fake: Fake = Arc::new(Mutex::new(Cloud { statuses: vec![("to do", "open"), ("in progress", "custom"), ("on hold", "custom"), ("testing", "custom"), ("complete", "closed")], clock: now() * 1000, page: 100, ..Default::default() }));
    let app = Router::new()
        .route("/user", get(|State(f): State<Fake>, h: HeaderMap| async move {
            let mut c = f.lock();
            gate!(c, h, "GET", "/user");
            Json(json!({"user": {"username": "同步帳號"}})).into_response()
        }))
        .route("/list/{id}", get(|State(f): State<Fake>, P2(id): P2<String>, h: HeaderMap| async move {
            let mut c = f.lock();
            gate!(c, h, "GET", &format!("/list/{id}"));
            let list: Vec<Value> = c.statuses.iter().map(|(s, k)| json!({"status": s, "type": k, "color": "#fff"})).collect();
            Json(json!({"id": id, "name": "客服系統", "statuses": list})).into_response()
        }))
        .route("/list/{id}/task", post(|State(f): State<Fake>, P2(id): P2<String>, h: HeaderMap, Json(b): Json<Value>| async move {
            let mut c = f.lock();
            let after = gate!(c, h, "POST", "/create");
            let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
            let n = c.tasks.len();
            c.tasks.push(FakeTask { name: s("name"), description: s("description"), status: s("status"), priority: b["priority"].clone(), list: id, ..Default::default() });
            c.touch(n);
            after.unwrap_or_else(|| Json(json!({"id": format!("t{n}"), "url": format!("https://app.clickup.com/t/t{n}")})).into_response())
        }).get(|State(f): State<Fake>, P2(id): P2<String>, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>, h: HeaderMap| async move {
            let mut c = f.lock();
            gate!(c, h, "GET", "/find");
            assert_eq!(q["include_closed"], "true");
            let (since, page): (i64, usize) = (q["date_updated_gt"].parse().unwrap(), q["page"].parse().unwrap());
            let all: Vec<Value> = c.tasks.iter().enumerate().filter(|(n, t)| t.list == id && t.updated > since && !c.gone.contains(n)).map(|(n, t)| { let mut v = shown(n, t); if let Some(s) = c.stale { v["status"]["status"] = json!(s); } v }).collect();
            let list: Vec<Value> = all.iter().skip(page * c.page).take(c.page).cloned().collect();
            Json(json!({"tasks": list, "last_page": (page + 1) * c.page >= all.len()})).into_response()
        }))
        .route("/task/{id}", put(|State(f): State<Fake>, P2(id): P2<String>, h: HeaderMap, Json(b): Json<Value>| async move {
            let mut c = f.lock();
            gate!(c, h, "PUT", "/update");
            let Some(n) = idx(&c, &id) else { return StatusCode::NOT_FOUND.into_response() };
            let t = &mut c.tasks[n];
            for (k, v) in [("name", &mut t.name), ("description", &mut t.description), ("status", &mut t.status)] {
                if let Some(x) = b[k].as_str() {
                    *v = x.into();
                }
            }
            c.touch(n);
            Json(json!({})).into_response()
        }).get(|State(f): State<Fake>, P2(id): P2<String>, h: HeaderMap| async move {
            let mut c = f.lock();
            gate!(c, h, "GET", "/task");
            let Some(n) = idx(&c, &id) else { return StatusCode::NOT_FOUND.into_response() };
            Json(shown(n, &c.tasks[n])).into_response()
        }))
        .route("/task/{id}/comment", post(|State(f): State<Fake>, P2(id): P2<String>, h: HeaderMap, Json(b): Json<Value>| async move {
            let mut c = f.lock();
            gate!(c, h, "POST", "/comment");
            assert_eq!(b["notify_all"], false);
            let Some(n) = idx(&c, &id) else { return StatusCode::NOT_FOUND.into_response() };
            let text = b["comment_text"].as_str().unwrap();
            // 每一則都要認得出是系統寫的；測試只看內容。
            c.tasks[n].comments.push(text.strip_suffix(&format!("\n{SIGN}")).expect("沒有署名").into());
            c.touch(n);
            Json(json!({})).into_response()
        }).get(|State(f): State<Fake>, P2(id): P2<String>, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>, h: HeaderMap| async move {
            let mut c = f.lock();
            gate!(c, h, "GET", "/comments");
            let Some(n) = idx(&c, &id) else { return StatusCode::NOT_FOUND.into_response() };
            let from: i64 = q.get("start_id").map_or(i64::MAX, |v| v.parse().unwrap());
            // 人寫的存成「人：…」，其他的是系統寫的。
            let list: Vec<Value> = c.tasks[n].comments.iter().enumerate().rev().filter(|(i, _)| (*i as i64) < from).take(25).map(|(i, t)| {
                let text = t.strip_prefix("人：").map_or_else(|| format!("{t}\n{SIGN}"), str::to_string);
                json!({"id": i.to_string(), "date": (1000 + i).to_string(), "comment_text": text, "user": {"username": "王小明"}})
            }).collect();
            Json(json!({"comments": list})).into_response()
        }))
        .route("/task/{id}/attachment", post(|State(f): State<Fake>, P2(id): P2<String>, h: HeaderMap, body: axum::body::Bytes| async move {
            let mut c = f.lock();
            gate!(c, h, "POST", "/attachment");
            assert!(body.windows(17).any(|w| w == b"name=\"attachment\""));
            let Some(n) = idx(&c, &id) else { return StatusCode::NOT_FOUND.into_response() };
            c.tasks[n].files += 1;
            c.tasks[n].sent.push(String::from_utf8_lossy(&body).into_owned());
            Json(json!({})).into_response()
        }))
        .with_state(fake.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (fake, base)
}

struct S {
    t: T,
    fake: Fake,
    base: String,
    root: tempfile::TempDir,
}

impl S {
    async fn new() -> Self {
        let (fake, base) = cloud().await;
        let s = Self { t: setup().await, fake, base, root: tempfile::tempdir().unwrap() };
        save_global(&s.t.pool, true, "同步帳號").await.unwrap();
        s.save(s.cfg().await).await;
        s
    }
    fn api(&self, budget: i64) -> Client {
        Client::new(&self.base, "pk_secret", budget)
    }
    async fn cfg(&self) -> Config {
        let list = self.api(9).list("901").await.unwrap();
        Config { enabled: true, list_id: "901".into(), list_name: list.name, auto: true, statuses: suggest(&list.statuses).into_iter().map(|(k, v)| (k.to_string(), v)).collect(), ..Default::default() }
    }
    async fn save(&self, c: Config) {
        save_config(&self.t.pool, P, &c, &self.api(9).list("901").await.unwrap().statuses).await.unwrap();
    }
    async fn tick_with(&self, budget: i64) -> bool {
        // 附件就是報告的 JSON；這台「server」沒有瀏覽器時做不出 PDF。
        let no_pdf = self.fake.lock().no_pdf;
        let render = move |v: Value, f: &'static str| -> Pin<Box<dyn Future<Output = Made> + Send>> {
            Box::pin(async move { if f == "pdf" && no_pdf { Err("沒有瀏覽器".into()) } else { Ok((format!("r.{f}"), "text/html".into(), v.to_string().into_bytes())) } })
        };
        tick(&self.t.pool, &self.api(budget), self.root.path(), &[(P.to_string(), "範例系統".to_string())].into(), &render).await.unwrap()
    }
    async fn tick(&self) -> bool {
        self.tick_with(50).await
    }
    fn tasks(&self) -> Vec<FakeTask> {
        self.fake.lock().tasks.clone()
    }
    fn fail(&self, end: &'static str, code: u16, does: bool, n: usize) {
        self.fake.lock().fail = Some((end, code, does, n));
    }
    async fn sql(&self, sql: &str) {
        sqlx::query(sql).execute(&self.t.pool).await.unwrap();
    }
    async fn later(&self) {
        self.sql("UPDATE test_tracker_links SET next_at = 0").await;
        self.sql("UPDATE test_tracker_reports SET next_at = 0").await;
        self.sql("UPDATE test_trackers SET next_at = 0").await;
    }
    /// 一輪測試，第一項不通過；回傳輪次。
    async fn failed_round(&self) -> String {
        let r = self.t.round(&["輸入 -100", "開首頁"]).await;
        self.t.judge(&r, 0, "fail", &self.t.amy).await.unwrap();
        self.t.judge(&r, 1, "pass", &self.t.amy).await.unwrap();
        r
    }
    async fn problem(&self) -> String {
        let r = self.failed_round().await;
        self.t.submit(&r).await.unwrap();
        self.t.defect(0).await.id
    }
    /// 開啟「讀回 ClickUp 的狀態」。
    async fn pulling() -> Self {
        let s = Self::new().await;
        let list = s.api(9).list("901").await.unwrap();
        s.save(Config { pull: true, receive: suggest_receive(&list.statuses), ..s.cfg().await }).await;
        s
    }
    /// 工程師在 ClickUp 改狀態。
    fn moves(&self, n: usize, status: &str) {
        let mut c = self.fake.lock();
        c.tasks[n].status = status.into();
        c.touch(n);
    }
    fn says(&self, n: usize, text: &str) {
        let mut c = self.fake.lock();
        c.tasks[n].comments.push(format!("人：{text}"));
        c.touch(n);
    }
    /// 到了下一次查詢的時間。
    async fn poll(&self) {
        self.sql("UPDATE test_tracker_polls SET next_at = 0").await;
        self.tick().await;
        self.tick().await; // 留言由下一輪送出
    }
    async fn status(&self, id: &str) -> String {
        defects::find(&self.t.pool, id).await.unwrap().status
    }
    async fn reminder(&self, id: &str) -> Value {
        self.link(id).await["reminder"].clone()
    }
    async fn view(&self) -> Value {
        project_view(&self.t.pool, P).await.unwrap()
    }
    async fn link(&self, id: &str) -> Value {
        self.view().await["links"][id].clone()
    }
}

fn png(c: u8) -> Vec<u8> {
    let mut b = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([c, 0, 0])).write_to(&mut b, image::ImageFormat::Png).unwrap();
    b.into_inner()
}

#[tokio::test]
async fn a_problem_becomes_a_task_and_follows_it_to_the_end() {
    let s = S::new().await;
    let r = s.failed_round().await;
    let item = s.t.view(&r).await.items[0].item.id.clone();
    shots::add(&s.t.pool, s.root.path(), "item", &item, "a.png", png(9), &s.t.amy).await.unwrap();
    s.tick().await;
    assert!(s.tasks().is_empty(), "整輪送出前不送");
    s.t.submit(&r).await.unwrap();
    assert!(s.tick().await);
    let t = s.tasks();
    assert_eq!((t.len(), t[0].status.as_str(), t[0].files), (1, "to do", 1));
    assert_eq!(t[0].name, "[D-001] 輸入 -100");
    for x in ["專案：範例系統", "第 1 輪 r1", "小美", "輸入 -100的結果", "畫面空白"] {
        assert!(t[0].description.contains(x), "{x}：{}", t[0].description);
    }
    assert!(t[0].comments.is_empty(), "剛建立，內文就是最新的");
    let id = s.t.defect(0).await.id;
    assert_eq!(s.link(&id).await, json!({"state": "linked", "url": "https://app.clickup.com/t/t0", "error": null, "bad_files": [], "reminder": null}));
    let before = s.fake.lock().calls.len();
    assert!(!s.tick().await);
    assert_eq!(s.fake.lock().calls.len(), before, "沒有變動就不呼叫");

    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap();
    s.tick().await;
    assert_eq!(s.tasks()[0].status, "in progress");
    s.t.fix(&id).await;
    s.tick().await;
    assert_eq!(s.tasks()[0].status, "testing");
    let c = s.tasks()[0].comments.clone();
    assert_eq!(c[0], "工程師 開始處理");
    assert!(c[1].contains("已修正（版本 r2）") && c[1].contains("原因：沒檢查負數"), "{}", c[1]);

    let r2 = s.t.retest(&r).await;
    s.t.open(&r2, "r2").await;
    s.t.judge(&r2, 0, "fail", &s.t.amy).await.unwrap();
    s.t.submit(&r2).await.unwrap();
    s.tick().await;
    assert_eq!(s.tasks()[0].status, "to do");
    assert!(s.tasks()[0].comments[2].starts_with("第 2 輪重測不通過") && s.tasks()[0].description.contains("第 2 輪 r2"));

    s.t.fix(&id).await;
    let r3 = s.t.retest(&r2).await;
    s.t.open(&r3, "r3").await;
    s.t.judge(&r3, 0, "pass", &s.t.amy).await.unwrap();
    s.t.submit(&r3).await.unwrap();
    s.tick().await;
    let t = s.tasks();
    assert_eq!((t.len(), t[0].status.as_str()), (1, "complete"));
    assert_eq!(t[0].comments.last().unwrap(), "第 3 輪重測通過，已結案（已修正）");
}

#[tokio::test]
async fn a_lost_reply_never_makes_two_tasks() {
    let s = S::new().await;
    let id = s.problem().await;
    s.fail("/create", 502, true, 1); // 建好了，但回應是錯誤
    s.tick().await;
    assert_eq!((s.tasks().len(), s.link(&id).await["state"].clone()), (1, json!("waiting")));
    s.later().await;
    s.tick().await;
    assert_eq!(s.tasks().len(), 1, "找到剛才那一個");
    assert_eq!(s.link(&id).await["state"], "linked");

    // 真的沒建立：等夠久才重建。
    let s = S::new().await;
    s.problem().await;
    s.fail("/create", 502, false, 1);
    s.tick().await;
    s.later().await;
    s.tick().await;
    assert_eq!(s.tasks().len(), 0, "可能只是還查不到");
    s.sql("UPDATE test_tracker_links SET attempt = attempt - 200").await;
    s.later().await;
    s.tick().await;
    assert_eq!(s.tasks().len(), 1);
}

#[tokio::test]
async fn limits_and_short_budgets_pause_and_then_pick_up_where_they_stopped() {
    let s = S::new().await;
    let id = s.problem().await;
    s.fail("/create", 429, false, 1);
    s.tick().await;
    assert!(global(&s.t.pool).await.wait_until > now() + 20);
    let n = s.fake.lock().calls.len();
    s.tick().await;
    assert_eq!(s.fake.lock().calls.len(), n, "等到時間到才再送");
    put_global(&s.t.pool, &Global { wait_until: 0, ..global(&s.t.pool).await }).await.unwrap();
    // 每輪只給很少的次數，最後還是會完成，而且只有一個 Task。
    for _ in 0..4 {
        s.tick_with(2).await;
    }
    assert_eq!((s.tasks().len(), s.link(&id).await["state"].clone()), (1, json!("linked")));
    assert_eq!(s.link(&id).await["error"], Value::Null, "只是排隊，不算失敗");
}

#[tokio::test]
async fn a_dead_token_stops_everything_but_a_hidden_list_only_stops_its_project() {
    let s = S::new().await;
    let id = s.problem().await;
    s.fake.lock().bad_token = true;
    s.tick().await;
    assert!(s.view().await["problem"].as_str().unwrap().contains("token 失效"));
    let n = s.fake.lock().calls.len();
    s.later().await;
    s.tick().await;
    assert_eq!(s.fake.lock().calls.len(), n);
    s.fake.lock().bad_token = false;
    save_global(&s.t.pool, true, "新帳號").await.unwrap();
    s.tick().await;
    assert_eq!(s.link(&id).await["state"], "linked", "換好 token 從停下的地方繼續");
    assert_eq!(s.view().await["problem"], Value::Null);

    s.fake.lock().hidden_list = true;
    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap();
    s.tick().await;
    assert!(s.view().await["problem"].as_str().unwrap().contains("客服系統"));
    assert!(global(&s.t.pool).await.problem.is_none());
    s.fake.lock().hidden_list = false;
    s.later().await;
    s.tick().await;
    assert_eq!((s.tasks()[0].status.as_str(), s.view().await["problem"].clone()), ("in progress", Value::Null), "恢復後自己好");
}

#[tokio::test]
async fn a_renamed_status_is_reported_while_comments_still_go_out() {
    let s = S::new().await;
    let id = s.problem().await;
    s.tick().await;
    s.fake.lock().statuses[1].0 = "doing";
    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks()[0].status.as_str(), s.tasks()[0].comments.len()), ("to do", 1));
    assert!(s.view().await["problem"].as_str().unwrap().contains("in progress"));
    s.save(s.cfg().await).await;
    s.later().await;
    s.tick().await;
    assert_eq!((s.tasks()[0].status.as_str(), s.view().await["problem"].clone()), ("doing", Value::Null));
    assert_eq!(s.tasks()[0].comments.len(), 1, "留言不重送");
}

#[tokio::test]
async fn a_deleted_task_can_be_made_again_and_refusals_wait_for_a_person() {
    let s = S::new().await;
    let id = s.problem().await;
    s.tick().await;
    s.fake.lock().gone.push(0);
    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap();
    s.tick().await;
    assert_eq!(s.link(&id).await["state"], "gone");
    send(&s.t.pool, P, &[id.clone()]).await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks().len(), s.tasks()[1].status.as_str(), s.tasks()[1].comments.len()), (2, "in progress", 0));

    s.fail("/comment", 400, false, 1);
    defects::report(&s.t.pool, &id, &hold("on_hold"), &s.t.eng).await.unwrap();
    s.tick().await;
    assert_eq!(s.link(&id).await["state"], "failed");
    assert!(s.link(&id).await["error"].as_str().unwrap().contains("nope"));
    s.later().await;
    assert!(!s.tick().await, "不會一直重送");
    send(&s.t.pool, P, &[id.clone()]).await.unwrap();
    s.tick().await;
    assert!(s.tasks()[1].comments[0].contains("提議暫緩") && s.tasks()[1].comments[0].contains("等誰：客戶"));
    defects::decide(&s.t.pool, &id, true, "", &s.t.lead).await.unwrap();
    s.tick().await;
    assert_eq!(s.tasks()[1].status, "on hold");
}

#[tokio::test]
async fn temporary_trouble_is_retried_and_then_given_up_after_a_day() {
    let s = S::new().await;
    let id = s.problem().await;
    s.tick().await;
    s.fail("/update", 503, false, 2);
    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap();
    s.tick().await;
    assert_eq!(s.link(&id).await["state"], "linked");
    assert!(!s.tick().await, "隔一段時間才重試");
    s.sql("UPDATE test_tracker_links SET next_at = 0, failing = failing - 90000").await;
    s.tick().await;
    assert_eq!(s.link(&id).await["state"], "failed");
}

#[tokio::test]
async fn one_bad_picture_does_not_hold_back_the_rest() {
    let s = S::new().await;
    let r = s.failed_round().await;
    let item = s.t.view(&r).await.items[0].item.id.clone();
    for (n, name) in ["a.png", "b.png"].into_iter().enumerate() {
        shots::add(&s.t.pool, s.root.path(), "item", &item, name, png(n as u8), &s.t.amy).await.unwrap();
    }
    s.t.submit(&r).await.unwrap();
    s.fail("/attachment", 400, false, 1);
    s.tick().await;
    let id = s.t.defect(0).await.id;
    assert_eq!((s.tasks()[0].files, s.link(&id).await["bad_files"].as_array().unwrap().len()), (1, 1));
    send(&s.t.pool, P, &[id.clone()]).await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks()[0].files, s.link(&id).await["bad_files"].clone()), (2, json!([])), "重送只補沒送到的");
}

#[tokio::test]
async fn brief_mode_lets_nothing_but_the_number_and_title_out() {
    let s = S::new().await;
    s.save(Config { brief: true, advice: true, ..s.cfg().await }).await;
    let r = s.failed_round().await;
    let item = s.t.view(&r).await.items[0].item.id.clone();
    shots::add(&s.t.pool, s.root.path(), "item", &item, "a.png", png(1), &s.t.amy).await.unwrap();
    s.t.submit(&r).await.unwrap();
    let id = s.t.defect(0).await.id;
    problems::save_triage(&s.t.pool, &id, &problems::Triage { severity: "high".into(), advice: problems::Advice { at: "pay.rs:10".into(), ..Default::default() }, ..Default::default() }, &s.t.eng).await.unwrap();
    s.tick().await;
    s.t.fix(&id).await;
    s.tick().await;
    let t = &s.tasks()[0];
    assert_eq!((t.files, t.priority.clone()), (0, json!(2)));
    let all = format!("{}{}{}", t.name, t.description, t.comments.join(""));
    for secret in ["畫面空白", "的結果", "pay.rs", "沒檢查負數", "退款"] {
        assert!(!all.contains(secret), "{secret}：{all}");
    }
    s.save(Config { advice: true, ..s.cfg().await }).await;
    s.tick().await;
    assert!(s.tasks()[0].description.contains("pay.rs:10") && s.tasks()[0].files == 1, "改成完整內容後補上");
}

#[tokio::test]
async fn old_problems_imports_and_skipped_ones_are_left_to_people() {
    let s = S::new().await;
    save_config(&s.t.pool, P, &Config::default(), &[]).await.unwrap();
    let old = s.problem().await;
    s.save(s.cfg().await).await;
    s.tick().await;
    assert!(s.tasks().is_empty(), "開啟前就有的不自動送");
    let p = preview(&s.t.pool, P, "範例系統", &[old.clone()]).await.unwrap();
    assert_eq!(p[0]["name"], "[D-001] 輸入 -100");
    assert!(preview(&s.t.pool, "別的專案", "x", &[old.clone()]).await.is_err());
    send(&s.t.pool, P, &[old.clone()]).await.unwrap();
    s.tick().await;
    assert_eq!(s.tasks().len(), 1);

    skip(&s.t.pool, P, &old).await.unwrap();
    defects::start(&s.t.pool, &old, &s.t.eng).await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks()[0].status.as_str(), s.link(&old).await["state"].clone()), ("to do", json!("off")));
    send(&s.t.pool, P, &[old.clone()]).await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks()[0].status.as_str(), s.tasks()[0].comments.len()), ("in progress", 0), "恢復後狀態對一次，不補留言");

    // 匯入的問題。
    s.sql("INSERT INTO test_defects(id, project_id, no, round_id, title, steps, expected, actual, reported_by, created_at, updated_at, ext_id, ext) VALUES ('x1','p1',50,'','SQL 注入','a','b','c','QA',1,1,'BUG-0009','{\"last_version\":\"r36\"}')").await;
    // 人工重測過的匯入問題會掛上輪次，一樣不自動送。
    s.sql("INSERT INTO test_defects(id, project_id, no, round_id, title, steps, expected, actual, reported_by, created_at, updated_at, ext_id, ext) SELECT 'x2','p1',51,id,'XSS','a','b','c','QA',1,1,'BUG-0010','{}' FROM test_rounds LIMIT 1").await;
    s.tick().await;
    assert_eq!(s.tasks().len(), 1, "匯入的不自動送");
    send(&s.t.pool, P, &["x1".into()]).await.unwrap();
    s.tick().await;
    assert!(s.tasks()[1].name == "[BUG-0009] SQL 注入" && s.tasks()[1].description.contains("r36"));
}

#[tokio::test]
async fn switching_off_sends_nothing_and_catches_up_only_the_status() {
    let s = S::new().await;
    let id = s.problem().await;
    s.tick().await;
    save_global(&s.t.pool, false, "同步帳號").await.unwrap();
    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap();
    assert!(!s.tick().await);
    save_global(&s.t.pool, true, "同步帳號").await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks()[0].status.as_str(), s.tasks()[0].comments.len()), ("in progress", 0));
    super::super::purge_project(&s.t.pool, P).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM test_trackers) + (SELECT COUNT(*) FROM test_tracker_links) + (SELECT COUNT(*) FROM test_tracker_comments)").fetch_one(&s.t.pool).await.unwrap();
    assert_eq!(left, 0);
}

#[test]
fn list_links_and_status_guesses() {
    for (input, id) in [("901234", "901234"), ("https://app.clickup.com/12/v/li/901234", "901234"), ("https://app.clickup.com/12/v/l/li/901234?pr=5", "901234"), ("https://app.clickup.com/12/v/l/6-901234-1", "901234")] {
        assert_eq!(list_id(input).unwrap(), id, "{input}");
    }
    for bad in ["", "https://app.clickup.com/t/86abc", "https://app.clickup.com/12/v/li/../user", "1/../2"] {
        assert!(list_id(bad).is_err(), "{bad}");
    }
    let st = |v: &[(&str, &str)]| v.iter().map(|(n, k)| Status { name: n.to_string(), kind: k.to_string() }).collect::<Vec<_>>();
    let g = suggest(&st(&[("to do", "open"), ("in progress", "custom"), ("complete", "closed")]));
    assert_eq!((g["retest"].as_str(), g["closed"].as_str(), g.get("hold")), ("complete", "complete", None));
    let g = suggest(&st(&[("待辦", "open"), ("暫緩", "custom"), ("驗收中", "custom"), ("開發", "custom"), ("完成", "done"), ("封存", "closed")]));
    assert_eq!((g["fixing"].as_str(), g["retest"].as_str(), g["hold"].as_str(), g["closed"].as_str()), ("開發", "驗收中", "暫緩", "封存"));
}

#[tokio::test]
async fn settings_need_every_status_and_ones_that_exist() {
    let s = S::new().await;
    let st = s.api(9).list("901").await.unwrap().statuses;
    let mut c = s.cfg().await;
    c.statuses.insert("fixing".into(), String::new());
    assert!(save_config(&s.t.pool, P, &c, &st).await.is_err());
    c.statuses.insert("fixing".into(), "不存在".into());
    assert!(save_config(&s.t.pool, P, &c, &st).await.is_err());
    assert!(!format!("{:?}", Client::new("http://127.0.0.1:1", "pk_secret", 3).user().await).contains("pk_secret"));
}

// ---- 第 2 步：ClickUp → 測試中心 ----

#[tokio::test]
async fn an_engineer_can_do_everything_in_clickup_but_only_testers_close() {
    let s = S::pulling().await;
    let id = s.problem().await;
    s.tick().await;
    assert!(s.tasks()[0].description.contains("把狀態改成「testing」"), "{}", s.tasks()[0].description);
    s.fake.lock().tasks[0].who = vec!["王小明"];
    s.moves(0, "In Progress");
    s.poll().await;
    let d = defects::find(&s.t.pool, &id).await.unwrap();
    assert_eq!((d.status.as_str(), d.handler.as_deref()), ("fixing", Some("ClickUp（王小明）")));
    assert!(s.tasks()[0].comments.is_empty(), "自己改的不用再留言告訴他");

    s.says(0, "版本: UAT r48\n原因：沒有檢查負數\n第二行\n影響：報價單\n測試：已補單元測試");
    s.says(0, "大家辛苦了，原因我再查");
    s.moves(0, "testing");
    s.poll().await;
    let f = defects::find(&s.t.pool, &id).await.unwrap().fix.unwrap();
    assert_eq!((f.result.as_str(), f.version.as_str(), f.reason.as_str(), f.impact.as_str(), f.tests.as_str(), f.source.as_str()), ("fixed", "UAT r48", "沒有檢查負數\n第二行", "報價單", "已補單元測試", "clickup"));
    assert_eq!(s.status(&id).await, "retest");
    assert_eq!(s.tasks()[0].status, "testing");
    assert!(s.tasks()[0].comments.last().unwrap().contains("已收到"), "告訴工程師讀到什麼");

    // 改成 complete 不會結案。
    s.moves(0, "complete");
    s.poll().await;
    assert_eq!(s.status(&id).await, "retest");
    let n = s.fake.lock().calls.len();
    s.tick().await;
    assert_eq!(s.fake.lock().calls.len(), n, "還沒到時間就不查");
}

#[tokio::test]
async fn a_missing_note_never_blocks_and_can_be_added_later() {
    let s = S::pulling().await;
    let id = s.problem().await;
    s.tick().await;
    s.moves(0, "complete");
    s.poll().await;
    let fix = || async { defects::find(&s.t.pool, &id).await.unwrap().fix.unwrap() };
    assert_eq!((s.status(&id).await.as_str(), fix().await.version.as_str(), fix().await.reason.as_str()), ("retest", "", "ClickUp 上沒有填"));
    assert_eq!(s.tasks()[0].status, "testing", "Task 停在完成會讓人以為結案了");
    assert!(s.tasks()[0].comments.last().unwrap().contains("版本："), "說明還缺什麼：{:?}", s.tasks()[0].comments);
    s.says(0, "版本：r49\n原因：漏了檢查");
    s.poll().await;
    assert_eq!((fix().await.version.as_str(), fix().await.reason.as_str(), fix().await.tests.as_str()), ("r49", "漏了檢查", "ClickUp 上沒有填"));
    let n = s.tasks()[0].comments.len();
    s.poll().await;
    assert_eq!(s.tasks()[0].comments.len(), n, "補一次就好");
}

#[tokio::test]
async fn notes_from_before_the_last_failure_and_our_own_are_not_used() {
    let s = S::pulling().await;
    let r = s.failed_round().await;
    s.t.submit(&r).await.unwrap();
    let id = s.t.defect(0).await.id;
    s.tick().await;
    s.says(0, "版本：r2\n原因：第一次");
    s.moves(0, "testing");
    s.poll().await;
    let r2 = s.t.retest(&r).await;
    s.t.open(&r2, "r2").await;
    s.t.judge(&r2, 0, "fail", &s.t.amy).await.unwrap();
    s.t.submit(&r2).await.unwrap();
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.tasks()[0].status.as_str()), ("open", "to do"));
    // 討論很長，格式的留言在第二頁。
    s.says(0, "版本：r3\n原因：第二次");
    for n in 0..30 {
        s.says(0, &format!("討論 {n}"));
    }
    s.moves(0, "testing");
    s.poll().await;
    assert_eq!(defects::find(&s.t.pool, &id).await.unwrap().fix.unwrap().version, "r3");

    let s = S::pulling().await;
    let r = s.failed_round().await;
    s.t.submit(&r).await.unwrap();
    let id = s.t.defect(0).await.id;
    s.tick().await;
    s.says(0, "版本：r2\n原因：第一次");
    s.moves(0, "testing");
    s.poll().await;
    let r2 = s.t.retest(&r).await;
    s.t.open(&r2, "r2").await;
    s.t.judge(&r2, 0, "fail", &s.t.amy).await.unwrap();
    s.t.submit(&r2).await.unwrap();
    s.poll().await;
    s.moves(0, "testing");
    s.poll().await;
    assert_eq!(defects::find(&s.t.pool, &id).await.unwrap().fix.unwrap().version, "", "上一次的版本不能拿來用");
}

#[tokio::test]
async fn moves_that_need_a_person_change_nothing_and_only_remind() {
    let s = S::pulling().await;
    let id = s.problem().await;
    s.tick().await;
    // 修正中 → 待修正：放掉。
    s.moves(0, "in progress");
    s.poll().await;
    s.moves(0, "to do");
    s.poll().await;
    let d = defects::find(&s.t.pool, &id).await.unwrap();
    assert_eq!((d.status.as_str(), d.handler), ("open", None));
    // AI 正在處理時不動。
    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap();
    s.sql("UPDATE test_defects SET card_id = 'c1'").await;
    s.poll().await;
    assert_eq!(s.tasks()[0].status, "in progress");
    s.moves(0, "to do");
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.reminder(&id).await), ("fixing", json!({"code": "ai", "status": "to do"})));
    // 待重測改回處理中：只提醒，改回來就消失。
    s.t.fix(&id).await;
    s.poll().await;
    assert_eq!((s.tasks()[0].status.as_str(), s.reminder(&id).await), ("testing", Value::Null));
    s.moves(0, "in progress");
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.reminder(&id).await), ("retest", json!({"code": "reopened", "status": "in progress"})));
    assert_eq!(s.tasks()[0].status, "in progress", "不和工程師搶");
    s.moves(0, "testing");
    s.poll().await;
    assert_eq!(s.reminder(&id).await, Value::Null);
    let log: Vec<String> = sqlx::query_scalar("SELECT by_name FROM test_log WHERE target_id = ? AND action = 'clash'").bind(&id).fetch_all(&s.t.pool).await.unwrap();
    assert_eq!(log.len(), 2, "歷程看得到");
}

#[tokio::test]
async fn parked_and_closed_problems_stay_as_they_are() {
    let s = S::pulling().await;
    let id = s.problem().await;
    s.tick().await;
    defects::hold(&s.t.pool, &id, &hold("on_hold"), &s.t.lead).await.unwrap();
    s.poll().await;
    assert_eq!(s.tasks()[0].status, "on hold");
    s.moves(0, "testing");
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.reminder(&id).await["code"].clone()), ("on_hold", json!("held")));
    defects::resume(&s.t.pool, &id, "可以做了", &s.t.lead).await.unwrap();
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.tasks()[0].status.as_str(), s.reminder(&id).await), ("open", "to do", Value::Null));
    // 在 ClickUp 改成暫緩：由負責人決定。
    s.moves(0, "on hold");
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.reminder(&id).await["code"].clone()), ("open", json!("asked")));

    s.sql("UPDATE test_defects SET status = 'closed', resolution = 'fixed', updated_at = updated_at + 1").await;
    s.poll().await;
    assert_eq!(s.tasks()[0].status, "complete");
    s.moves(0, "to do");
    s.poll().await;
    s.poll().await;
    let told = s.tasks()[0].comments.iter().filter(|c| c.contains("已經結案")).count();
    assert_eq!((s.status(&id).await.as_str(), told), ("closed", 1));
}

#[tokio::test]
async fn changes_during_a_test_wait_until_the_result_is_in() {
    let s = S::pulling().await;
    let r = s.failed_round().await;
    s.t.submit(&r).await.unwrap();
    let id = s.t.defect(0).await.id;
    s.tick().await;
    s.t.fix(&id).await;
    s.poll().await;
    let r2 = s.t.retest(&r).await;
    s.t.open(&r2, "r2").await;
    s.moves(0, "in progress");
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.reminder(&id).await), ("retest", Value::Null));
    s.t.judge(&r2, 0, "fail", &s.t.amy).await.unwrap();
    s.t.submit(&r2).await.unwrap();
    s.poll().await;
    assert_eq!((s.status(&id).await.as_str(), s.tasks()[0].status.as_str()), ("fixing", "in progress"), "不通過，而工程師已經在處理");
}

#[tokio::test]
async fn both_sides_moving_at_once_respects_the_engineer() {
    let s = S::pulling().await;
    let id = s.problem().await;
    s.tick().await;
    s.tick().await; // 剛查過，下一次要等兩分鐘
    s.says(0, "版本：r5\n原因：改好了");
    s.moves(0, "testing");
    defects::start(&s.t.pool, &id, &s.t.eng).await.unwrap(); // 還沒查詢，這邊也改了
    s.tick().await;
    assert_eq!((s.status(&id).await.as_str(), s.tasks()[0].status.as_str()), ("retest", "testing"), "送出前先看對方改了什麼");
}

#[tokio::test]
async fn an_outdated_list_answer_is_checked_before_acting() {
    let s = S::pulling().await;
    let id = s.problem().await;
    s.tick().await;
    s.fake.lock().stale = Some("testing");
    s.poll().await;
    assert_eq!(s.status(&id).await, "open");
}

#[tokio::test]
async fn long_lists_are_read_page_by_page_across_rounds() {
    let s = S::pulling().await;
    let ids: Vec<String> = {
        let r = s.t.round(&["a", "b", "c", "d", "e"]).await;
        for n in 0..5 {
            s.t.judge(&r, n, "fail", &s.t.amy).await.unwrap();
        }
        s.t.submit(&r).await.unwrap();
        defects::list(&s.t.pool, P).await.unwrap().into_iter().map(|d| d.defect.id).collect()
    };
    s.tick().await;
    s.fake.lock().page = 2;
    for n in 0..5 {
        s.moves(n, "in progress");
    }
    s.sql("UPDATE test_tracker_polls SET next_at = 0").await;
    for _ in 0..12 {
        s.tick_with(2).await;
    }
    for id in &ids {
        assert_eq!(s.status(id).await, "fixing");
    }
}

#[tokio::test]
async fn tasks_moved_to_another_list_or_deleted_are_noticed_within_the_hour() {
    let s = S::pulling().await;
    let id = s.problem().await;
    s.tick().await;
    s.fake.lock().tasks[0].list = "902".into();
    s.moves(0, "in progress");
    s.poll().await;
    assert_eq!(s.status(&id).await, "open", "清單裡已經沒有它");
    s.sql("UPDATE test_tracker_links SET looked_at = looked_at - 4000").await;
    s.tick().await;
    assert_eq!(s.status(&id).await, "fixing");
    s.moves(0, "to do");
    s.poll().await;
    assert_eq!(s.status(&id).await, "open", "之後跟著新的 List 查");
    s.fake.lock().gone.push(0);
    s.sql("UPDATE test_tracker_links SET looked_at = looked_at - 4000").await;
    s.tick().await;
    assert_eq!(s.link(&id).await["state"], "gone");
}

#[tokio::test]
async fn reading_back_is_optional_and_needs_a_status_that_means_fixed() {
    let s = S::new().await;
    let id = s.problem().await;
    s.tick().await;
    s.moves(0, "testing");
    s.sql("UPDATE test_tracker_links SET looked_at = 0").await;
    let n = s.fake.lock().calls.len();
    s.tick().await;
    assert_eq!((s.fake.lock().calls.len(), s.status(&id).await.as_str()), (n, "open"), "沒開就不讀");
    let st = s.api(9).list("901").await.unwrap().statuses;
    let c = Config { pull: true, receive: [("in progress".to_string(), "fixing".to_string())].into(), ..s.cfg().await };
    assert!(save_config(&s.t.pool, P, &c, &st).await.is_err());
    let c = Config { pull: true, receive: [("complete".to_string(), "closed".to_string())].into(), ..s.cfg().await };
    assert!(save_config(&s.t.pool, P, &c, &st).await.is_err(), "沒有「結案」這個選項");
    let g = suggest_receive(&st);
    let want = [("to do", "open"), ("in progress", "fixing"), ("testing", "fixed"), ("on hold", "remind"), ("complete", "fixed")];
    assert_eq!(g, want.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
}

#[test]
fn only_notes_in_the_agreed_form_are_read() {
    let n = parse_note("**版本**：r1\n\n  原因 : 甲\n續\n測試：有").unwrap();
    assert_eq!((n.version.as_str(), n.reason.as_str(), n.tests.as_str(), n.impact.as_str()), ("r1", "甲\n續", "有", ""));
    assert_eq!(parse_note("Version: 2.0\nCause: typo").unwrap().version, "2.0");
    for t in ["這一版：還沒好", "測試：等一下", "版本：\n原因：", "我覺得原因：是快取"] {
        assert!(parse_note(t).is_none(), "{t}");
    }
    assert!(parse_note(&format!("版本：r1\n{SIGN}")).is_none(), "系統自己的");
}

#[tokio::test]
async fn an_unreadable_list_is_reported_and_clears_by_itself() {
    let s = S::pulling().await;
    s.problem().await;
    s.tick().await;
    s.fake.lock().hidden_list = true;
    s.poll().await;
    assert!(s.view().await["problem"].as_str().unwrap().contains("讀不到"));
    assert!(global(&s.t.pool).await.problem.is_none());
    s.fake.lock().hidden_list = false;
    s.later().await;
    s.poll().await;
    assert_eq!(s.view().await["problem"], Value::Null);
    assert!(s.view().await["checked_at"].as_i64().unwrap() > 0);
    s.fake.lock().bad_token = true;
    s.poll().await;
    assert!(global(&s.t.pool).await.problem.is_some(), "沒有要送的東西也要發現 token 失效");
}

#[tokio::test]
async fn problems_waiting_for_a_person_do_not_block_the_hourly_check() {
    let s = S::pulling().await;
    let r = s.t.round(&["a", "b", "c", "d"]).await;
    for n in 0..4 {
        s.t.judge(&r, n, "fail", &s.t.amy).await.unwrap();
    }
    s.t.submit(&r).await.unwrap();
    s.tick().await;
    let id = s.t.defect(3).await.id;
    s.sql("UPDATE test_tracker_links SET looked_at = 0, stuck = 1").await;
    sqlx::query("UPDATE test_tracker_links SET stuck = 0, looked_at = 5 WHERE defect_id = ?").bind(&id).execute(&s.t.pool).await.unwrap();
    s.fake.lock().gone = vec![0, 1, 2, 3];
    s.tick().await;
    assert_eq!(s.link(&id).await["state"], "gone");
}

// ---- 測試報告 ----

impl S {
    async fn reporting() -> Self {
        let s = Self::new().await;
        s.save(Config { report: true, ..s.cfg().await }).await;
        s
    }
    async fn report(&self, r: &str) -> Value {
        self.view().await["reports"][r].clone()
    }
    async fn off(&self, id: &str) {
        skip(&self.t.pool, P, id).await.unwrap();
    }
}

#[tokio::test]
async fn each_finished_round_becomes_one_report_task() {
    let s = S::reporting().await;
    let r = s.failed_round().await;
    s.tick().await;
    assert!(s.tasks().is_empty(), "還沒送出結果");
    s.t.submit(&r).await.unwrap();
    s.tick().await;
    let t = s.tasks();
    assert_eq!(t.len(), 2, "一個問題、一份報告");
    assert_eq!((t[1].name.as_str(), t[1].status.as_str(), t[1].files), ("[測試報告：不通過] 範例系統 第 1 輪 r1", "", 2));
    for x in ["共 2 項：通過 1、不通過 1", "・D-001 輸入 -100 https://app.clickup.com/t/t0", "不用修正"] {
        assert!(t[1].description.contains(x), "{x}：{}", t[1].description);
    }
    assert_eq!(s.report(&r).await, json!({"state": "linked", "url": "https://app.clickup.com/t/t1", "error": null, "bad_files": []}));
    assert!(!s.tick().await, "送過就不再動");

    release_now(&s, &r).await;
    s.tick().await;
    let t = s.tasks();
    assert_eq!((t.len(), t[1].name.as_str(), t[1].comments.len()), (2, "[測試報告：帶著問題放行] 範例系統 第 1 輪 r1", 1));
    assert!(t[1].comments[0].contains("理由：趕上線") && t[1].comments[0].contains("已知影響：負數"));
}

async fn release_now(s: &S, r: &str) {
    rounds::release(&s.t.pool, r, "趕上線", "負數", &s.t.lead).await.unwrap();
}

#[tokio::test]
async fn reports_are_optional_and_old_rounds_are_sent_by_hand() {
    let s = S::new().await;
    let r = s.failed_round().await;
    assert!(send_report(&s.t.pool, P, &r).await.is_err(), "還在測");
    s.t.submit(&r).await.unwrap();
    s.tick().await;
    s.save(Config { report: true, ..s.cfg().await }).await;
    s.tick().await;
    assert_eq!(s.tasks().len(), 1, "沒開就不送，打開以前的也不自動補");
    release_now(&s, &r).await;
    let p = preview_report(&s.t.pool, P, "範例系統", &r).await.unwrap();
    assert!(p["name"].as_str().unwrap().contains("放行]") && p["files"].as_array().unwrap().len() == 2);
    assert!(preview_report(&s.t.pool, "other", "x", &r).await.is_err());
    send_report(&s.t.pool, P, &r).await.unwrap();
    s.tick().await;
    let t = s.tasks();
    assert!(t[1].description.contains("理由：趕上線") && t[1].comments.is_empty(), "內文已經寫了，不用再留言");
    // 關掉後，還在排隊的不送。
    let r2 = s.t.round(&["別的"]).await;
    s.t.judge(&r2, 0, "pass", &s.t.amy).await.unwrap();
    s.t.submit(&r2).await.unwrap();
    s.fake.lock().bad_token = true;
    s.tick().await;
    s.fake.lock().bad_token = false;
    s.save(s.cfg().await).await;
    save_global(&s.t.pool, true, "同步帳號").await.unwrap();
    s.tick().await;
    assert_eq!(s.tasks().len(), 2);
}

#[tokio::test]
async fn problems_kept_private_never_leave_with_the_report() {
    let s = S::reporting().await;
    let r = s.t.round(&["機密甲", "機密乙", "可以送"]).await;
    for n in 0..3 {
        s.t.judge(&r, n, "fail", &s.t.amy).await.unwrap();
    }
    s.t.submit(&r).await.unwrap();
    let ids = (s.t.defect(0).await.id, s.t.defect(1).await.id);
    s.off(&ids.0).await;
    sqlx::query("UPDATE test_defects SET ext_id = 'SEC-1' WHERE id = ?").bind(&ids.1).execute(&s.t.pool).await.unwrap();
    s.tick().await;
    let t = s.tasks();
    let report = t.last().unwrap();
    assert_eq!((t.len(), report.sent.len()), (2, 2));
    for text in report.sent.iter().chain([&report.description]) {
        assert!(!text.contains("機密") && text.contains("可以送"), "{text}");
    }
    assert!(report.description.contains("另有 2 個問題沒有列出") && report.description.contains("共 3 項"));
    // 下一輪只剩「已知問題」那一段會提到它。
    let r2 = s.t.round(&["別的"]).await;
    s.t.judge(&r2, 0, "pass", &s.t.amy).await.unwrap();
    s.t.submit(&r2).await.unwrap();
    s.tick().await;
    let report = s.tasks().last().unwrap().clone();
    assert!(report.name.contains("第 2 輪") && report.sent.iter().all(|x| !x.contains("機密") && x.contains("可以送")), "{report:?}");
    assert!(s.report(&r).await["url"].is_string());
    let whole = report::load(&s.t.pool, &r, "x").await.unwrap().to_string();
    assert!(whole.contains("機密甲"), "測試中心自己的報告不變");
}

#[tokio::test]
async fn brief_reports_have_numbers_only() {
    let s = S::new().await;
    s.save(Config { report: true, brief: true, ..s.cfg().await }).await;
    let r = s.failed_round().await;
    s.t.submit(&r).await.unwrap();
    s.tick().await;
    let t = s.tasks()[1].clone();
    assert!(t.files == 0 && t.description.contains("不通過 1") && !t.description.contains("-100"), "{}", t.description);
}

#[tokio::test]
async fn a_report_survives_lost_replies_missing_pdf_and_deleted_tasks() {
    let s = S::new().await;
    s.save(Config { report: true, auto: false, ..s.cfg().await }).await;
    let r = s.failed_round().await;
    s.t.submit(&r).await.unwrap();
    s.fake.lock().no_pdf = true;
    s.fail("/create", 502, true, 1);
    s.tick().await;
    s.later().await;
    s.tick().await;
    assert_eq!((s.tasks().len(), s.tasks()[0].files), (1, 1), "找回原本的，HTML 照送");
    assert_eq!(s.report(&r).await["bad_files"], json!(["PDF（沒有瀏覽器）"]));
    s.fake.lock().no_pdf = false;
    send_report(&s.t.pool, P, &r).await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks()[0].files, s.report(&r).await["bad_files"].clone()), (2, json!([])), "重送只補少的");
    s.fake.lock().gone.push(0);
    release_now(&s, &r).await;
    s.tick().await;
    assert_eq!(s.report(&r).await["state"], "gone");
    send_report(&s.t.pool, P, &r).await.unwrap();
    s.tick().await;
    assert_eq!((s.tasks().len(), s.report(&r).await["state"].clone()), (2, json!("linked")));
}
