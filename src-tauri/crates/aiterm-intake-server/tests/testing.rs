//! 測試中心：真的起 server，從測試網頁與 `/v1/testing` 兩個入口走完「不通過 → 修正 → 重測 → 通過」，
//! 並確認兩邊的登入互不相通。
use aiterm_intake_client::api::Api;
use aiterm_intake_client::ClientError;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::board_store as bs;
use aiterm_intake_server::test_report;
use aiterm_intake_server::testkit::{free_port, TestServer};
use base64::Engine;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

struct Setup {
    srv: TestServer,
    admin: Api,
    pid: String,
    port: u16,
}

/// 一台瀏覽器。
struct Browser {
    http: reqwest::Client,
    origin: String,
    cookie: String,
}

impl Browser {
    async fn send(&self, method: Method, path: &str, body: Option<Value>, tweak: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> reqwest::Response {
        let mut r = self.http.request(method, format!("{}{path}", self.origin)).header("Cookie", &self.cookie).header("Origin", &self.origin);
        if let Some(b) = body {
            r = r.json(&b);
        }
        tweak(r).send().await.unwrap()
    }
    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let r = self.send(Method::GET, path, None, |r| r).await;
        (r.status(), r.json().await.unwrap_or_default())
    }
    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let r = self.send(Method::POST, path, Some(body), |r| r).await;
        (r.status(), r.json().await.unwrap_or_default())
    }
    async fn ok(&self, path: &str, body: Value) -> Value {
        let (s, v) = self.post(path, body).await;
        assert_eq!(s, 200, "{path}: {v}");
        v
    }
}

fn png() -> Vec<u8> {
    let mut b = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(300, 120, image::Rgb([40, 120, 200])).write_to(&mut b, image::ImageFormat::Png).unwrap();
    b.into_inner()
}

impl Setup {
    async fn new() -> Self {
        let srv = TestServer::start().await;
        let pid = srv.project("範例系統").await;
        let admin = srv.paired("管理員", Role::Admin).await;
        let port = free_port();
        let s = Self { srv, admin, pid, port };
        let v = s.web(&format!("http://127.0.0.1:{port}"), json!({})).await.unwrap();
        assert_eq!(v["error"], Value::Null);
        s
    }
    async fn web(&self, url: &str, extra: Value) -> Result<Value, ClientError> {
        let mut c = json!({"enabled": true, "bind": "127.0.0.1", "port": self.port, "public_url": url});
        c.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.v1(Method::PUT, "/v1/testing/web", c).await
    }
    async fn v1(&self, m: Method, path: &str, body: Value) -> Result<Value, ClientError> {
        self.admin.request(m, path, if body.is_null() { None } else { Some(body) }).await
    }
    async fn tester(&self, name: &str) -> String {
        self.v1(Method::POST, "/v1/testing/testers", json!({"name": name})).await.unwrap()["id"].as_str().unwrap().to_string()
    }
    async fn team(&self, lead: &str, testers: &[&str], projects: &[&str]) -> String {
        let members: Vec<Value> = std::iter::once(json!({"id": lead, "role": "lead"})).chain(testers.iter().map(|t| json!({"id": t, "role": "tester"}))).collect();
        self.v1(Method::POST, "/v1/testing/teams", json!({"name": "一組", "members": members, "projects": projects})).await.unwrap()["id"].as_str().unwrap().to_string()
    }
    fn blank(&self) -> Browser {
        Browser { http: reqwest::Client::new(), origin: format!("http://127.0.0.1:{}", self.port), cookie: String::new() }
    }
    async fn login(&self, id: &str) -> Browser {
        let url = self.v1(Method::POST, &format!("/v1/testing/testers/{id}/link"), Value::Null).await.unwrap()["url"].as_str().unwrap().to_string();
        let (origin, token) = url.split_once("/#login=").unwrap();
        let mut b = self.blank();
        assert_eq!(origin, b.origin);
        assert!(b.post("/api/login", json!({"token": token, "peek": true})).await.1["name"].is_string());
        let r = b.send(Method::POST, "/api/login", Some(json!({"token": token})), |r| r).await;
        assert_eq!(r.status(), 200);
        let c = r.headers()["set-cookie"].to_str().unwrap().to_string();
        assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict"));
        b.cookie = c.split(';').next().unwrap().to_string();
        assert_eq!(b.post("/api/login", json!({"token": token})).await.0, 401, "連結只能用一次");
        b
    }
}

fn item<'a>(v: &'a Value, steps: &str) -> &'a Value {
    v["round"]["items"].as_array().unwrap().iter().find(|i| i["steps"] == steps).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_problem_goes_to_the_engineer_and_comes_back_for_a_retest() {
    let s = Setup::new().await;
    let (lead, amy) = (s.tester("組長").await, s.tester("小美").await);
    s.team(&lead, &[&amy], &[&s.pid]).await;
    let (lead, amy) = (s.login(&lead).await, s.login(&amy).await);
    let eng = s.srv.paired("工程師", Role::Member).await;

    let new = json!({"version": "r1", "url": "https://uat.example.com", "summary": "金額檢查"});
    assert_eq!(amy.post(&format!("/api/projects/{}/rounds", s.pid), new.clone()).await.0, 403);
    let r1 = lead.ok(&format!("/api/projects/{}/rounds", s.pid), new).await["id"].as_str().unwrap().to_string();
    let items = json!({"items": [{"title": "", "steps": "輸入 -100 按儲存", "expected": "顯示金額不可為負數"}, {"title": "", "steps": "開首頁", "expected": "有畫面"}]});
    lead.ok(&format!("/api/rounds/{r1}/items"), items).await;
    lead.ok(&format!("/api/rounds/{r1}/open"), json!({"version": "r1", "url": "https://uat.example.com", "summary": "金額檢查"})).await;

    let v = amy.get(&format!("/api/rounds/{r1}")).await.1;
    let neg = item(&v, "輸入 -100 按儲存").clone();
    let id = neg["id"].as_str().unwrap();
    amy.ok(&format!("/api/items/{id}/judge"), json!({"rev": neg["rev"], "result": "fail", "actual": "直接存進去了"})).await;
    let files = format!("/api/files?owner=item&id={id}&name=a.png");
    let up = |body: Vec<u8>| amy.send(Method::POST, &files, None, move |r| r.header("Content-Type", "image/png").body(body));
    assert_eq!(up(png()).await.status(), 200);
    assert_eq!(up(b"<svg onload=alert(1)>".to_vec()).await.status(), 400);
    for act in ["submit", "assign", "cancel", "extend", "open", "retest-round"] {
        assert_eq!(amy.post(&format!("/api/rounds/{r1}/{act}"), json!({"rev": 1, "reason": "x"})).await.0, 403, "{act}");
    }
    assert_eq!(amy.post(&format!("/api/items/{id}/retest"), json!({"reason": "x"})).await.0, 403);
    let rev = lead.get(&format!("/api/rounds/{r1}")).await.1["round"]["rev"].clone();
    assert_eq!(lead.ok(&format!("/api/rounds/{r1}/submit"), json!({"rev": rev})).await["conclusion"], "failed");
    let h = lead.get("/api/me").await.1["projects"][0].clone();
    assert_eq!((h["active"].clone(), h["latest"]["status"].clone(), h["next"]["code"].clone(), h["next"]["n"].clone()), (Value::Null, json!("failed"), json!("wait_fix"), json!(1)), "首頁要能說明卡在哪一步");
    let seen = lead.get(&format!("/api/rounds/{r1}")).await.1["next"].clone();
    assert_eq!(seen, h["next"], "每一頁說的都一樣");
    assert_eq!(lead.get(&format!("/api/projects/{}", s.pid)).await.1["next"], h["next"]);

    // 工程師在桌面版看得到缺陷與截圖，逐項回報。
    let p = eng.request(Method::GET, &format!("/v1/testing/projects/{}", s.pid), None).await.unwrap();
    assert_eq!((p["next"]["code"].as_str(), p["next"]["mine"].as_bool()), (Some("fix"), Some(true)), "工程師看到輪到自己");
    let d = &p["defects"][0];
    assert_eq!((d["actual"].as_str(), d["status"].as_str()), (Some("直接存進去了"), Some("open")));
    let shot = eng.download(&format!("/v1/testing/files/{}", d["files"][0]["id"].as_str().unwrap())).await.unwrap();
    assert!(shot.starts_with(&[0x89, b'P', b'N', b'G']));
    let did = d["id"].as_str().unwrap();

    // 問題清單：嚴重度與改法由工程師補；ZIP 裡的路徑和 JSON 寫的一致。
    eng.request(Method::POST, &format!("/v1/testing/defects/{did}/triage"), Some(json!({"triage": {"severity": "high", "kind": "ui", "advice": {"at": "a.js:3"}}}))).await.unwrap();
    let get = |f: &str| {
        let (eng, url) = (&eng, format!("/v1/testing/projects/{}/problems?format={f}", s.pid));
        async move { eng.download(&url).await.unwrap() }
    };
    let list: Value = serde_json::from_slice(&get("json").await).unwrap();
    assert_eq!((&list["problems"][0]["severity"], &list["problems"][0]["advice"]["at"], &list["problems"][0]["source"]), (&json!("High"), &json!("a.js:3"), &json!("人工測試")));
    let image = list["problems"][0]["tests"][0]["evidence"][0]["screenshot"].as_str().unwrap().to_string();
    let zip = get("zip").await;
    for name in ["問題清單.json", "問題清單.html", &image] {
        assert!(zip.windows(name.len()).any(|w| w == name.as_bytes()), "{name}");
    }
    assert!(String::from_utf8(get("html").await).unwrap().contains("data:image/png;base64,"));
    assert!(!lead.get(&format!("/api/projects/{}", s.pid)).await.1.to_string().contains("a.js:3"), "測試網頁看不到程式位置");

    // 派給 AI：沒開 server 執行就放共用看板，截圖跟著過去；做完只有草稿，不會自己回報。
    let send = |b: Value| {
        let (eng, url) = (&eng, format!("/v1/testing/defects/{did}/dispatch"));
        async move { eng.request(Method::POST, &url, Some(b)).await }
    };
    assert_eq!(p["ai"]["server_runs"], false);
    assert!(send(json!({"agent": "x"})).await.is_err());
    send(json!({"note": "只改後端"})).await.unwrap();
    assert!(send(json!({})).await.is_err(), "還在做不能再派");
    let pool = &s.srv.state().pools.intake;
    let cards = bs::project_cards(pool, &s.pid).await.unwrap();
    assert_eq!(cards.len(), 1, "派不出去的不留卡片");
    assert!(cards[0].body.contains("直接存進去了") && cards[0].body.contains("只改後端") && cards[0].status == "queued");
    assert_eq!(bs::list_attachments(pool, &cards[0].id).await.unwrap().len(), 1);
    bs::claim_card(pool, &cards[0].id, "w", 10).await.unwrap();
    bs::finish_claim(pool, &cards[0].id, "w", "success", Some("結果：已修正\n原因：沒檢查負數\n自動測試：有"), None, 20).await.unwrap();
    let after = eng.request(Method::GET, &format!("/v1/testing/projects/{}", s.pid), None).await.unwrap();
    assert_eq!((&after["ai"]["work"][did]["draft"]["reason"], &after["defects"][0]["status"]), (&json!("沒檢查負數"), &json!("fixing")));
    assert_eq!(eng.request(Method::GET, "/v1/testing/overview", None).await.unwrap()["projects"][0]["ai_ready"], 1);

    let fix = json!({"fix": {"result": "fixed", "reason": "沒檢查負數", "version": "r2", "tests": "新增負數測試"}});
    eng.request(Method::POST, &format!("/v1/testing/defects/{did}/start"), Some(json!({}))).await.unwrap();
    eng.request(Method::POST, &format!("/v1/testing/defects/{did}/report"), Some(fix)).await.unwrap();
    assert!(eng.request(Method::POST, &format!("/v1/testing/defects/{did}/close"), Some(json!({}))).await.is_err(), "工程師不能結案");
    assert!(matches!(eng.request(Method::POST, &format!("/v1/testing/rounds/{r1}/release"), Some(json!({"reason": "a", "impact": "b"}))).await, Err(ClientError::Forbidden)));

    let waits = amy.get(&format!("/api/rounds/{r1}")).await.1["retest"].clone();
    assert_eq!((waits["round"].clone(), waits["latest"].as_str(), waits["auto"].clone()), (Value::Null, Some(r1.as_str()), json!(false)), "還沒建立重測：畫面要能說在等負責人");
    let r2 = lead.ok(&format!("/api/rounds/{r1}/retest-round"), json!({"summary": "修負數"})).await["id"].as_str().unwrap().to_string();
    let now = amy.get(&format!("/api/projects/{}", s.pid)).await.1["retest"].clone();
    assert_eq!((now["round"]["id"].as_str(), now["round"]["status"].as_str()), (Some(r2.as_str()), Some("preparing")));
    assert!(now["defects"].as_array().unwrap().contains(&json!(did)), "{now}");
    lead.ok(&format!("/api/rounds/{r2}/open"), json!({"version": "r2", "url": "https://uat.example.com"})).await;
    for steps in ["輸入 -100 按儲存", "開首頁"] {
        let v = amy.get(&format!("/api/rounds/{r2}")).await.1;
        let i = item(&v, steps);
        if steps.starts_with("輸入") {
            assert_eq!(i["defect"]["fix"]["reason"], "沒檢查負數", "測試人員看得到工程師的說明");
        }
        amy.ok(&format!("/api/items/{}/judge", i["id"].as_str().unwrap()), json!({"rev": i["rev"], "result": "pass"})).await;
        // 重按同一個結果不會在歷程多一筆。
        let v = amy.get(&format!("/api/rounds/{r2}")).await.1;
        let (again, url) = (item(&v, steps), format!("/api/items/{}", i["id"].as_str().unwrap()));
        amy.ok(&format!("{url}/judge"), json!({"rev": again["rev"], "result": "pass"})).await;
        let v = amy.get(&format!("/api/rounds/{r2}")).await.1;
        assert_eq!(item(&v, steps)["history"].as_array().unwrap().iter().filter(|l| l["action"] == "pass").count(), 1);
    }
    let rev = lead.get(&format!("/api/rounds/{r2}")).await.1["round"]["rev"].clone();
    assert_eq!(lead.ok(&format!("/api/rounds/{r2}/submit"), json!({"rev": rev})).await["conclusion"], "passed");

    // 報告：兩個入口、每種格式。
    let r = amy.send(Method::GET, &format!("/api/rounds/{r1}/report?format=html"), None, |r| r).await;
    assert!(r.headers()["content-disposition"].to_str().unwrap().starts_with("attachment"));
    let html = r.text().await.unwrap();
    assert!(html.contains("直接存進去了") && html.contains("data:image/png;base64,") && !html.contains("<script"));
    let j: Value = serde_json::from_slice(&eng.download(&format!("/v1/testing/rounds/{r1}/report?format=json")).await.unwrap()).unwrap();
    assert_eq!((j["conclusion"].as_str(), j["project"].as_str(), j["defects"][0]["status"].as_str()), (Some("failed"), Some("範例系統"), Some("open")));
    let zip = eng.download(&format!("/v1/testing/rounds/{r1}/report?format=zip")).await.unwrap();
    for name in ["report.json", "report.html", "images/001.png"] {
        assert!(zip.windows(name.len()).any(|w| w == name.as_bytes()), "{name}");
    }

    // 匯入別人的清單：只有能放行的人可以；截圖要在清單上才收。
    let url = format!("/v1/testing/projects/{}/problems", s.pid);
    let body = |dry: bool| Some(json!({"dry_run": dry, "list": {"formatVersion": 1, "edition": "UAT", "runId": "x", "version": "r9", "reportAt": "2026-12-30 18:00:00", "problems": [{"id": "BUG-0007", "state": "仍存在", "kind": "API 後端", "severity": "High", "title": "可空白", "tests": [{"steps": ["a"], "expected": "b", "actual": "c", "evidence": [{"screenshot": "images/s.png"}]}]}]}}));
    assert!(eng.request(Method::POST, &url, body(false)).await.is_err());
    assert_eq!(s.admin.request(Method::POST, &url, body(true)).await.unwrap()["added"][0]["id"], "BUG-0007");
    let out = s.admin.request(Method::POST, &url, body(false)).await.unwrap();
    let shot = |name: &str| (format!("/v1/testing/imported/{}/shot", out["shots"][0]["defect"].as_str().unwrap()), Some(json!({"name": name, "data_b64": base64::engine::general_purpose::STANDARD.encode(png())})));
    for (name, ok) in [("images_s.png", true), ("other.png", false)] {
        let (u, b) = shot(name);
        assert_eq!(s.admin.request(Method::POST, &u, b).await.is_ok(), ok, "{name}");
    }
    let p: Value = s.admin.request(Method::GET, &format!("/v1/testing/projects/{}", s.pid), None).await.unwrap();
    let got = p["defects"].as_array().unwrap().iter().find(|d| d["ext_id"] == "BUG-0007").unwrap();
    assert_eq!((got["files"].as_array().unwrap().len(), &got["auto_check"]), (1, &json!(true)));
    let list: Value = serde_json::from_slice(&s.admin.download(&format!("{url}?format=json")).await.unwrap()).unwrap();
    let bug = list["problems"].as_array().unwrap().iter().find(|p| p["id"] == "BUG-0007").unwrap();
    assert_eq!(bug["tests"][0]["evidence"][0]["screenshot"], "images/BUG-0007_01.png");
    s.admin.request(Method::POST, &url, Some(json!({"close": true, "list": {"formatVersion": 1, "edition": "UAT", "reportAt": "2026-12-31", "problems": []}}))).await.unwrap();

    // 刪專案：測試資料與截圖一併清掉。
    assert_eq!(std::fs::read_dir(test_report::shots_dir(s.srv.state())).unwrap().count(), 2);
    s.v1(Method::DELETE, &format!("/v1/projects/{}", s.pid), Value::Null).await.unwrap();
    assert_eq!(std::fs::read_dir(test_report::shots_dir(s.srv.state())).unwrap().count(), 0);
    assert_eq!(amy.get(&format!("/api/rounds/{r1}")).await.0, 404);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_two_doors_do_not_open_each_other() {
    let s = Setup::new().await;
    let other = s.srv.project("別組的").await;
    let (amy, ben) = (s.tester("小美").await, s.tester("阿斌").await);
    s.team(&amy, &[], &[&s.pid]).await;
    s.team(&ben, &[], &[&other]).await;
    let (a, b) = (s.login(&amy).await, s.login(&ben).await);
    let rid = b.ok(&format!("/api/projects/{other}/rounds"), json!({"items": [{"title": "", "steps": "a", "expected": "b"}]})).await["id"].as_str().unwrap().to_string();
    // 別組的東西當作不存在。
    for path in [format!("/api/projects/{other}"), format!("/api/rounds/{rid}"), format!("/api/rounds/{rid}/report?format=json")] {
        assert_eq!(a.get(&path).await.0, 404, "{path}");
    }
    assert_eq!(a.post(&format!("/api/rounds/{rid}/cancel"), json!({"reason": "x"})).await.0, 404);
    assert_eq!(a.get("/api/me").await.1["projects"].as_array().unwrap().len(), 1);
    let again = a.send(Method::GET, "/api/me", None, |r| r).await;
    assert!(again.headers()["set-cookie"].to_str().unwrap().starts_with(&a.cookie), "有在使用就延長登入");

    // 內容沒變就不重送；變了、或拿別人的標記來問，都給完整內容。
    let tag = again.headers()["etag"].clone();
    let same = a.send(Method::GET, "/api/me", None, |r| r.header("If-None-Match", &tag)).await;
    assert!(same.status() == 304 && same.headers().contains_key("set-cookie"), "沒變也要延長登入");
    assert!(same.bytes().await.unwrap().is_empty());
    assert_eq!(b.send(Method::GET, "/api/me", None, |r| r.header("If-None-Match", &tag)).await.status(), 200);
    a.ok(&format!("/api/projects/{}/rounds", s.pid), json!({"items": [{"title": "", "steps": "a", "expected": "b"}]})).await;
    assert_eq!(a.send(Method::GET, "/api/me", None, |r| r.header("If-None-Match", &tag)).await.status(), 200);

    // 沒登入、別的網站、別的主機名稱、成員的金鑰都進不來；這個埠也沒有 /v1。
    assert_eq!(s.blank().get("/api/me").await.0, 401);
    let evil = a.http.post(format!("{}/api/rounds/{rid}/cancel", a.origin)).header("Cookie", &a.cookie).header("Origin", "https://evil.example").json(&json!({})).send().await.unwrap();
    assert_eq!(evil.status(), 403);
    assert_eq!(a.http.post(format!("{}/api/logout", a.origin)).header("Cookie", &a.cookie).send().await.unwrap().status(), 403, "沒帶來源也不行");
    assert_eq!(a.send(Method::GET, "/api/me", None, |r| r.header("Host", "evil.example")).await.status(), 421);
    assert_eq!(a.get("/v1/hello").await.0, 404);
    let token = a.cookie.split_once('=').unwrap().1;
    let insecure = reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap();
    assert_eq!(insecure.get(format!("https://{}/v1/testing/overview", s.srv.addr())).bearer_auth(token).send().await.unwrap().status(), 401);

    let page = a.send(Method::GET, "/", None, |r| r).await;
    assert!(page.headers()["content-security-policy"].to_str().unwrap().contains("script-src 'self'"));

    // 一般成員看不到帳號，也不能管理。
    let member = s.srv.paired("工程師", Role::Member).await;
    let v = member.request(Method::GET, "/v1/testing/overview", None).await.unwrap();
    assert!(v.get("testers").is_none() && v.get("web_config").is_none() && v["projects"].as_array().unwrap().len() == 2);
    assert!(matches!(member.request(Method::POST, &format!("/v1/testing/testers/{amy}/link"), None).await, Err(ClientError::Forbidden)));

    s.v1(Method::POST, &format!("/v1/testing/testers/{amy}/disable"), Value::Null).await.unwrap();
    assert_eq!(a.get("/api/me").await.0, 401, "停用後下一個請求就失效");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_can_be_moved_or_closed_without_touching_the_server() {
    let s = Setup::new().await;
    let amy = s.tester("小美").await;
    s.team(&amy, &[], &[&s.pid]).await;
    let b = s.login(&amy).await;
    // HTTPS：沿用 server 的憑證。Cookie 帶 Secure。
    s.web(&format!("https://localhost:{}", s.port), json!({})).await.unwrap();
    assert!(b.http.get(format!("{}/api/me", b.origin)).header("Cookie", &b.cookie).send().await.map(|r| r.status() != 200).unwrap_or(true), "舊網址不能再用");
    let url = s.v1(Method::POST, &format!("/v1/testing/testers/{amy}/link"), Value::Null).await.unwrap()["url"].as_str().unwrap().to_string();
    let (origin, token) = url.split_once("/#login=").unwrap();
    let http = reqwest::Client::builder().danger_accept_invalid_certs(true).resolve("localhost", format!("127.0.0.1:{}", s.port).parse().unwrap()).build().unwrap();
    let r = http.post(format!("{origin}/api/login")).header("Origin", origin).json(&json!({"token": token})).send().await.unwrap();
    assert!(r.status() == 200 && r.headers()["set-cookie"].to_str().unwrap().starts_with("__Host-aiterm-test=") && r.headers()["set-cookie"].to_str().unwrap().contains("Secure"));

    // 埠被占用：說明原因，server 其他功能照常。
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let v = s.v1(Method::PUT, "/v1/testing/web", json!({"enabled": true, "bind": "127.0.0.1", "port": taken.local_addr().unwrap().port(), "public_url": "https://localhost"})).await.unwrap();
    assert!(v["error"].as_str().unwrap().contains("無法使用"));
    assert!(s.v1(Method::GET, "/v1/testing/overview", Value::Null).await.unwrap()["web"]["error"].is_string());
    assert!(s.web("http://test.example.com", json!({})).await.is_err(), "不安全的設定存不進去");
    // 憑證與金鑰不是一對：存的時候就說明，不會看起來成功卻打不開。
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (dir.path().join("1"), dir.path().join("2"));
    for d in [&one, &two] {
        aiterm_intake_server::tls::load_or_generate(d, vec![]).unwrap();
    }
    let e = s.web("https://localhost", json!({"cert": one.join("tls/cert.pem"), "key": two.join("tls/key.pem")})).await.unwrap_err().to_string();
    assert!(e.contains("同一組"), "{e}");
    s.v1(Method::PUT, "/v1/testing/web", json!({"enabled": false})).await.unwrap();
    assert!(s.v1(Method::POST, &format!("/v1/testing/testers/{amy}/link"), Value::Null).await.unwrap_err().to_string().contains("啟用"));
}

/// 真的用這台電腦的瀏覽器轉；沒有安裝時跳過（CI 的主機不一定有）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_installed_browser_prints_a_pdf() {
    if test_report::browser().is_none() {
        eprintln!("沒有 Chrome 或 Edge，跳過");
        return;
    }
    match test_report::pdf("<!doctype html><meta charset=utf-8><h1>中文報告</h1>").await {
        Ok(b) => assert!(b.starts_with(b"%PDF") && b.len() > 1000),
        // CI 的沙箱可能不讓 Chrome 啟動；那種情況要有說明，不能卡住。
        Err(e) if std::env::var_os("CI").is_some() => eprintln!("CI 上無法啟動瀏覽器：{e}"),
        Err(e) => panic!("{e}"),
    }
}

/// 外部流程：只有自己的金鑰。
struct Ci<'a> {
    s: &'a Setup,
    http: reqwest::Client,
    key: String,
}

impl Ci<'_> {
    async fn raw(&self, m: Method, path: &str, body: Vec<u8>) -> reqwest::Response {
        self.http.request(m, format!("https://{}/v1/integrations/{path}", self.s.srv.addr())).bearer_auth(&self.key).body(body).send().await.unwrap()
    }
    async fn call(&self, m: Method, path: &str, body: Value) -> (u16, Value) {
        let r = self.raw(m, path, if body.is_null() { vec![] } else { body.to_string().into_bytes() }).await;
        (r.status().as_u16(), r.json().await.unwrap_or_default())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_pipeline_sends_ai_results_and_gets_the_verdict_back() {
    let s = Setup::new().await;
    let other = s.srv.project("沒開放的").await;
    let (lead, amy) = (s.tester("組長").await, s.tester("小美").await);
    s.team(&lead, &[&amy], &[&s.pid, &other]).await;
    let (lead, amy) = (s.login(&lead).await, s.login(&amy).await);
    let system = |name: &'static str, cfg: Value| async move { (name, cfg) };
    let mut keys = Vec::new();
    for (name, cfg) in [system("建置流程", json!({"testing": true, "projects": [s.pid], "rate_per_min": 100})).await, system("只發通知", json!({"notify": true, "projects": [s.pid]})).await] {
        keys.push(s.v1(Method::POST, "/v1/admin/integrations", json!({"op": "system_add", "name": name, "config": cfg})).await.unwrap()["key"].as_str().unwrap().to_string());
    }
    let http = reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap();
    let ci = Ci { s: &s, http: http.clone(), key: keys[0].clone() };
    let mute = Ci { s: &s, http, key: keys[1].clone() };

    s.v1(Method::PUT, &format!("/v1/testing/projects/{}/settings", s.pid), json!({"samples": 0})).await.unwrap();
    let body = |key: &str, project: &str| json!({
        "project": project, "version": "r1", "subject_hash": "abc123", "url": "https://uat.example.com", "idempotency_key": key,
        "ai": {
            "main_flows": [{"steps": "登入後報價", "expected": "看到報價單"}],
            "checks": [{"id": "a", "steps": "開首頁", "expected": "有畫面", "status": "pass", "actual": "有畫面", "shots": ["home.png"]}, {"id": "b", "steps": "輸入 -100", "expected": "顯示錯誤", "status": "unsure", "reason": "看不出來", "evidence": "SECRET-LOG"}],
            "junit": ["<testsuite name=\"u\"><testcase name=\"t\"/></testsuite>"],
        },
    });
    assert_eq!(mute.call(Method::POST, "test-rounds", body("k", &s.pid)).await.0, 403, "沒開權限");
    assert_eq!(ci.call(Method::POST, "test-rounds", body("k", &other)).await.0, 404, "沒開放的專案");
    let mut typo = body("k", &s.pid);
    typo["ai"]["check"] = json!([]);
    let (code, v) = ci.call(Method::POST, "test-rounds", typo).await;
    assert!(code == 400 && v["error"].as_str().unwrap().contains("`check`"), "{v}");

    let (code, v) = ci.call(Method::POST, "test-rounds", body("k", &s.pid)).await;
    assert_eq!((code, v["missing_shots"].clone()), (201, json!(["home.png"])), "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(ci.call(Method::POST, "test-rounds", body("k", &s.pid)).await.0, 200);
    assert_eq!(ci.raw(Method::POST, &format!("test-rounds/{id}/shots?name=home.png"), png()).await.status(), 200);
    assert_eq!(ci.call(Method::GET, &format!("test-rounds/{id}"), Value::Null).await.1["missing_shots"], json!([]));
    assert_eq!(mute.call(Method::GET, &format!("test-rounds/{id}"), Value::Null).await.0, 403);

    // 工程師看得到命令輸出，測試人員看不到；截圖兩邊都看得到。
    lead.ok(&format!("/api/projects/{}/intro", s.pid), json!({"intro": "給業務用的報價系統"})).await;
    assert_eq!(amy.post(&format!("/api/projects/{}/intro", s.pid), json!({"intro": "x"})).await.0, 403);
    let v = amy.get(&format!("/api/rounds/{id}")).await.1;
    assert!(v["round"]["ai"]["intro"] == "給業務用的報價系統" && !v.to_string().contains("SECRET-LOG"));
    let shot = item(&v, "開首頁")["ai_files"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(amy.get(&format!("/api/files/{shot}")).await.0, 200);
    assert!(s.v1(Method::GET, &format!("/v1/testing/rounds/{id}/ai"), Value::Null).await.unwrap().to_string().contains("SECRET-LOG"));

    lead.ok(&format!("/api/rounds/{id}/open"), json!({"version": "r1", "url": "https://uat.example.com"})).await;
    let must = item(&lead.get(&format!("/api/rounds/{id}")).await.1, "登入後報價").clone();
    assert_eq!(lead.post(&format!("/api/items/{}/skip", must["id"].as_str().unwrap()), json!({"rev": must["rev"], "reason": "x"})).await.0, 400);
    assert_eq!(amy.post(&format!("/api/items/{}/skip-decide", must["id"].as_str().unwrap()), json!({"rev": must["rev"], "accept": true})).await.0, 403);
    let bad = item(&amy.get(&format!("/api/rounds/{id}")).await.1, "輸入 -100").clone();
    amy.ok(&format!("/api/items/{}/judge", bad["id"].as_str().unwrap()), json!({"rev": bad["rev"], "result": "fail", "actual": "存進去了"})).await;
    assert_eq!(ci.call(Method::POST, &format!("test-rounds/{id}/cancel"), json!({"reason": "x"})).await.0, 409, "開始後不能由外部取消");
    let rev = lead.get(&format!("/api/rounds/{id}")).await.1["round"]["rev"].clone();
    lead.ok(&format!("/api/rounds/{id}/submit"), json!({"rev": rev})).await;

    let v = ci.call(Method::GET, &format!("test-rounds/{id}"), Value::Null).await.1;
    assert_eq!((v["status"].as_str(), v["decided_by"].as_str(), v["counts"]["ai"].as_i64()), (Some("failed"), Some("組長"), Some(1)));
    let d = v["defects"][0]["id"].as_str().unwrap();
    let fix = json!({"result": "fixed", "reason": "沒檢查負數", "version": "r2", "tests": "新增負數測試"});
    assert_eq!(mute.call(Method::POST, &format!("test-defects/{d}/report"), fix.clone()).await.0, 403);
    assert_eq!(ci.call(Method::POST, &format!("test-defects/{d}/report"), fix).await.0, 200);
    let rep = ci.call(Method::GET, &format!("test-rounds/{id}/report"), Value::Null).await.1;
    assert_eq!((rep["conclusion"].as_str(), rep["ai"]["suites"][0]["passed"].as_i64()), (Some("failed"), Some(1)));
    assert_eq!(ci.raw(Method::GET, &format!("test-files/{shot}"), vec![]).await.status(), 200);

    // 下一次測試前先看清單：這個問題要有自動測試。
    let want = format!("test-projects/{}/required-tests", s.pid);
    assert_eq!(mute.call(Method::GET, &want, Value::Null).await.0, 403);
    assert_eq!(ci.call(Method::GET, &format!("test-projects/{other}/required-tests"), Value::Null).await.0, 404);
    let v = ci.call(Method::GET, &want, Value::Null).await.1;
    assert_eq!((v["items"][0]["refs"].clone(), v["items"][0]["required"].as_bool(), v["items"][0]["defects"][0]["actual"].as_str()), (json!(["D-001"]), Some(true), Some("存進去了")), "{v}");

    let mut next = body("k2", &s.pid);
    (next["version"], next["parent"]) = (json!("r2"), json!(id));
    next["ai"]["checks"][0]["covers"] = json!(["D-099"]);
    let (code, v) = ci.call(Method::POST, "test-rounds", next.clone()).await;
    assert!(code == 400 && v["error"].as_str().unwrap().contains("D-099"), "{v}");
    next["ai"]["checks"][0]["covers"] = json!(["D-001"]);
    let (code, v) = ci.call(Method::POST, "test-rounds", next).await;
    assert_eq!((code, v["defects"][0]["status"].as_str()), (201, Some("retest")), "{v}");
    let v = s.v1(Method::GET, &format!("/v1/testing/projects/{}", s.pid), Value::Null).await.unwrap();
    assert_eq!((v["coverage"]["based_on"]["version"].as_str(), v["coverage"]["items"][0]["covered_by"].clone()), (Some("r2"), json!(["a"])));
    // 管理員收回專案後馬上失效。
    let sys = s.v1(Method::POST, "/v1/admin/integrations", json!({"op": "overview"})).await.unwrap()["systems"].as_array().unwrap().iter().find(|x| x["name"] == "建置流程").unwrap().clone();
    s.v1(Method::POST, "/v1/admin/integrations", json!({"op": "system_update", "id": sys["id"], "name": "建置流程", "enabled": true, "config": {"testing": true, "projects": []}})).await.unwrap();
    assert_eq!(ci.call(Method::GET, &format!("test-rounds/{id}"), Value::Null).await.0, 404);
}

/// 通知走訊息平台送出；測試人員自己綁定，別人看不到也改不了。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notices_go_out_through_the_messaging_platform() {
    use aiterm_intake_core::host::Secrets;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let tg = MockServer::start().await;
    Mock::given(path("/bot1:x/sendMessage")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {"message_id": 1}}))).mount(&tg).await;
    let s = Setup::new().await;
    *s.srv.state().telegram_api_base.lock() = tg.uri();
    s.srv.state().secrets.set(aiterm_intake_server::telegram::TOKEN_SECRET, "1:x").unwrap();
    let (lead_id, amy_id) = (s.tester("組長").await, s.tester("小美").await);
    s.team(&lead_id, &[&amy_id], &[&s.pid]).await;
    let (lead, amy) = (s.login(&lead_id).await, s.login(&amy_id).await);

    // 每個人看得到自己是誰、在哪一組、什麼角色。
    let me = amy.get("/api/me").await.1;
    assert_eq!((me["me"]["name"].as_str(), me["projects"][0]["role"].as_str(), me["projects"][0]["team"].as_str()), (Some("小美"), Some("tester"), Some("一組")));
    assert!(me["since"].as_i64().is_some_and(|t| t > 0));

    assert_eq!((me["unreachable"].clone(), amy.get("/api/notify").await.1["enabled"].clone()), (json!(false), json!(false)));
    assert_eq!(amy.post("/api/notify", json!({"act": "code"})).await.0, 400, "還沒開啟");
    let member = s.srv.paired("工程師", Role::Member).await;
    let on = json!({"enabled": true, "channels": ["telegram"], "line_monthly_cap": 0});
    // 開放的管道還沒有機器人：本人處理不了，只提醒管理員。
    s.v1(Method::PUT, "/v1/testing/notify", json!({"enabled": true, "channels": ["teams"], "line_monthly_cap": 0})).await.unwrap();
    assert_eq!(amy.get("/api/me").await.1["unreachable"], false);
    assert_eq!(s.v1(Method::GET, "/v1/testing/overview", Value::Null).await.unwrap()["notify"]["ready"], false);
    assert!(member.request(Method::PUT, "/v1/testing/notify", Some(on.clone())).await.is_err(), "只有管理員可以改");
    s.v1(Method::PUT, "/v1/testing/notify", on).await.unwrap();
    assert_eq!(amy.get("/api/me").await.1["unreachable"], true, "開啟後提醒還沒設定的人");
    let code = amy.ok("/api/notify", json!({"act": "code"})).await;
    assert!(code["code"].as_str().unwrap().starts_with("AIT-"));
    let over = s.v1(Method::GET, "/v1/testing/overview", Value::Null).await.unwrap();
    assert_eq!(over["notify"]["ready"], true);
    let person = over["testers"].as_array().unwrap().iter().find(|t| t["name"] == "小美").unwrap()["person_id"].as_str().unwrap().to_string();
    aiterm_intake_core::integration::store::bind(&s.srv.state().pools.intake, &person, "telegram", "", "55", "code", 1).await.unwrap();
    assert!(member.request(Method::GET, "/v1/testing/overview", None).await.unwrap()["notify"].is_null());

    let r = lead.ok(&format!("/api/projects/{}/rounds", s.pid), json!({"version": "r1", "url": "https://uat.example.com", "summary": "金額檢查"})).await["id"].as_str().unwrap().to_string();
    lead.ok(&format!("/api/rounds/{r}/items"), json!({"items": [{"steps": "開首頁", "expected": "有畫面"}]})).await;
    lead.ok(&format!("/api/rounds/{r}/open"), json!({"version": "r1", "url": "https://uat.example.com", "summary": "金額檢查"})).await;
    assert_eq!(lead.get(&format!("/api/rounds/{r}")).await.1["unreachable"], json!([lead_id]));
    let sent = async {
        loop {
            let got = tg.received_requests().await.unwrap_or_default();
            if let Some(q) = got.iter().find(|q| q.url.path().ends_with("sendMessage")) {
                break q.body_json::<Value>().unwrap();
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    let m = tokio::time::timeout(std::time::Duration::from_secs(20), sent).await.expect("20 秒內要送出");
    assert_eq!(m["chat_id"], 55);
    let text = m["text"].as_str().unwrap();
    assert!(text.contains("範例系統 r1：可以開始測試") && text.contains(&format!("{}/#/r/{r}", amy.origin)) && !text.contains("login"), "{text}");

    s.v1(Method::PUT, &format!("/v1/testing/projects/{}/notify", s.pid), json!({"off": ["done"]})).await.unwrap();
    assert_eq!(s.v1(Method::GET, &format!("/v1/testing/projects/{}", s.pid), Value::Null).await.unwrap()["notify"]["off"], json!(["done"]));
    s.v1(Method::PUT, &format!("/v1/testing/testers/{lead_id}/person"), json!({"person": person})).await.unwrap_err();
    s.v1(Method::PUT, &format!("/v1/testing/testers/{amy_id}/person"), json!({"person": null})).await.unwrap();
    assert_eq!(s.blank().get("/api/notify").await.0, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_problem_reaches_clickup_and_only_the_right_people_can_send() {
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let cloud = MockServer::start().await;
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    let key = || header("authorization", "pk_good");
    Mock::given(path("/user")).and(key()).respond_with(ok(json!({"user": {"username": "同步帳號"}}))).mount(&cloud).await;
    Mock::given(path("/list/901")).and(key()).respond_with(ok(json!({"id": "901", "name": "客服", "statuses": [{"status": "to do", "type": "open"}, {"status": "in progress", "type": "custom"}, {"status": "complete", "type": "closed"}]}))).mount(&cloud).await;
    Mock::given(method("POST")).and(path("/list/901/task")).and(key()).and(body_string_contains("直接存進去了")).respond_with(ok(json!({"id": "abc", "url": "https://app.clickup.com/t/abc"}))).expect(1).mount(&cloud).await;
    Mock::given(method("POST")).and(path("/list/901/task")).and(key()).and(body_string_contains("[測試報告]")).respond_with(ok(json!({"id": "rep", "url": "https://app.clickup.com/t/rep"}))).with_priority(1).expect(1).mount(&cloud).await;
    Mock::given(path("/task/rep/attachment")).and(key()).respond_with(ok(json!({}))).mount(&cloud).await;
    Mock::given(path("/task/abc/comment")).respond_with(ok(json!({}))).mount(&cloud).await;
    Mock::given(path("/task/abc")).respond_with(ok(json!({}))).mount(&cloud).await;

    let s = Setup::new().await;
    *s.srv.state().clickup_api_base.lock() = cloud.uri();
    let eng = s.srv.paired("工程師", Role::Member).await;
    let (conn, conf) = ("/v1/testing/clickup", format!("/v1/testing/projects/{}/clickup", s.pid));
    let on = json!({"enabled": true, "token": "pk_good"});
    for (m, p) in [(Method::PUT, conn.to_string()), (Method::DELETE, conn.to_string()), (Method::PUT, conf.clone()), (Method::POST, format!("{conf}/list"))] {
        assert!(matches!(eng.request(m, &p, Some(on.clone())).await, Err(ClientError::Forbidden | ClientError::Server(_))), "{p}");
    }
    assert!(s.v1(Method::PUT, conn, json!({"enabled": true})).await.is_err(), "沒有 token");
    assert!(s.v1(Method::PUT, conn, json!({"enabled": true, "token": "pk_bad"})).await.is_err(), "不能用的不存");
    assert_eq!(s.v1(Method::GET, "/v1/testing/overview", Value::Null).await.unwrap()["clickup"]["token"], false);
    assert_eq!(s.v1(Method::PUT, conn, on).await.unwrap()["user"], "同步帳號");
    let list = s.v1(Method::POST, &format!("{conf}/list"), json!({"list": "https://app.clickup.com/1/v/li/901"})).await.unwrap();
    assert_eq!((list["name"].as_str(), list["suggest"]["retest"].as_str()), (Some("客服"), Some("complete")));
    s.v1(Method::PUT, &conf, json!({"enabled": true, "list_id": "901", "auto": false, "statuses": list["suggest"]})).await.unwrap();

    let lead = s.tester("組長").await;
    s.team(&lead, &[], &[&s.pid]).await;
    let lead = s.login(&lead).await;
    let new = json!({"version": "r1", "url": "https://uat.example.com", "summary": ""});
    let r1 = lead.ok(&format!("/api/projects/{}/rounds", s.pid), new.clone()).await["id"].as_str().unwrap().to_string();
    lead.ok(&format!("/api/rounds/{r1}/items"), json!({"items": [{"title": "", "steps": "輸入 -100", "expected": "不能存"}]})).await;
    lead.ok(&format!("/api/rounds/{r1}/open"), new).await;
    let v = lead.get(&format!("/api/rounds/{r1}")).await.1;
    let i = item(&v, "輸入 -100").clone();
    lead.ok(&format!("/api/items/{}/judge", i["id"].as_str().unwrap()), json!({"rev": i["rev"], "result": "fail", "actual": "直接存進去了"})).await;
    let rev = lead.get(&format!("/api/rounds/{r1}")).await.1["round"]["round"]["rev"].clone();
    let rev = if rev.is_null() { lead.get(&format!("/api/rounds/{r1}")).await.1["round"]["rev"].clone() } else { rev };
    lead.ok(&format!("/api/rounds/{r1}/submit"), json!({"rev": rev})).await;

    let one = format!("/v1/testing/projects/{}", s.pid);
    let d = s.v1(Method::GET, &one, Value::Null).await.unwrap()["defects"][0]["id"].as_str().unwrap().to_string();
    let body = |dry: bool| json!({"ids": [d], "dry_run": dry});
    assert!(eng.request(Method::POST, &format!("{conf}/send"), Some(body(true))).await.is_err(), "一般成員不能送");
    let p = s.v1(Method::POST, &format!("{conf}/send"), body(true)).await.unwrap();
    assert!(p["items"][0]["description"].as_str().unwrap().contains("直接存進去了"));
    s.v1(Method::POST, &format!("{conf}/send"), body(false)).await.unwrap();
    aiterm_intake_server::routes_clickup::tick(s.srv.state()).await.unwrap();
    let v = eng.request(Method::GET, &one, None).await.unwrap();
    assert_eq!(v["clickup"]["links"][&d]["url"], "https://app.clickup.com/t/abc", "成員看得到連結");
    assert_eq!(v["clickup"]["config"], Value::Null);
    let all = format!("{v}{}", s.v1(Method::GET, "/v1/testing/overview", Value::Null).await.unwrap());
    assert!(!all.contains("pk_good"), "token 不回傳");

    let body = |dry: bool| json!({"round": r1, "dry_run": dry});
    assert!(eng.request(Method::POST, &format!("{conf}/report"), Some(body(true))).await.is_err(), "一般成員不能送報告");
    let p = s.v1(Method::POST, &format!("{conf}/report"), body(true)).await.unwrap();
    assert!(p["name"].as_str().unwrap().contains("[測試報告]") && p["files"][0].as_str().unwrap().ends_with(".html"), "{p}");
    s.v1(Method::POST, &format!("{conf}/report"), body(false)).await.unwrap();
    aiterm_intake_server::routes_clickup::tick(s.srv.state()).await.unwrap();
    let v = eng.request(Method::GET, &one, None).await.unwrap();
    assert_eq!(v["clickup"]["reports"][&r1]["url"], "https://app.clickup.com/t/rep", "{v}");
    let sent = cloud.received_requests().await.unwrap();
    assert!(sent.iter().any(|q| q.url.path() == "/task/rep/attachment" && q.body.windows(9).any(|w| w == b"<!doctype")), "附上真的報告");

    s.v1(Method::POST, &format!("/v1/testing/defects/{d}/clickup/skip"), json!({})).await.unwrap();
    s.v1(Method::DELETE, conn, Value::Null).await.unwrap();
    assert_eq!(s.v1(Method::GET, "/v1/testing/overview", Value::Null).await.unwrap()["clickup"]["token"], false);
}
