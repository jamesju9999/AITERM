//! 網頁管理精靈：只能從本機帶 token 進入；能初始化、建專案、發邀請碼、啟動與停止真的 server。
use aiterm_intake_server::setup;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_aiterm-intake-server");

struct Wizard {
    base: String,
    token: String,
    http: Client,
    _dir: tempfile::TempDir,
    _handle: setup::Handle,
}

impl Wizard {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let handle = setup::start(dir.path().to_path_buf(), 0, BIN.into()).await.unwrap();
        Self { base: format!("http://{}", handle.addr), token: handle.token.clone(), http: Client::new(), _dir: dir, _handle: handle }
    }
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = self.http.request(method, format!("{}{}", self.base, path)).header("x-setup-token", &self.token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        (status, resp.json().await.unwrap_or(Value::Null))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_need_the_token_and_a_local_host_header() {
    let w = Wizard::start().await;
    let url = format!("{}/api/state", w.base);
    assert_eq!(w.http.get(&url).send().await.unwrap().status(), StatusCode::UNAUTHORIZED, "沒有 token");
    assert_eq!(w.http.get(&url).header("x-setup-token", "wrong").send().await.unwrap().status(), StatusCode::UNAUTHORIZED, "錯的 token");
    let rebind = w.http.get(&url).header("x-setup-token", &w.token).header("host", "evil.example.com").send().await.unwrap();
    assert_eq!(rebind.status(), StatusCode::FORBIDDEN, "Host 不是本機要擋（DNS rebinding）");
    assert_eq!(w.http.get(&url).header("x-setup-token", &w.token).send().await.unwrap().status(), StatusCode::OK);
    let page = w.http.get(format!("{}/?t={}", w.base, w.token)).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.text().await.unwrap().contains(&w.token), "網頁要帶著 token 才能呼叫 API");
    assert_eq!(w.http.get(format!("{}/?t=bad", w.base)).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn init_projects_and_invites_work_and_need_an_initialized_folder() {
    let w = Wizard::start().await;
    let (_, st) = w.call(Method::GET, "/api/state", None).await;
    assert_eq!(st["initialized"], false);
    assert_eq!(w.call(Method::POST, "/api/invite", Some(json!({"name": "管理員", "role": "admin", "address": "a:1"}))).await.0, StatusCode::BAD_REQUEST, "沒初始化不能發邀請碼");
    assert_eq!(w.call(Method::POST, "/api/project", Some(json!({"name": "範例", "work_dir": ""}))).await.0, StatusCode::BAD_REQUEST);

    let (code, init) = w.call(Method::POST, "/api/init", Some(json!({"sans": ["10.0.0.5"]}))).await;
    assert_eq!(code, StatusCode::OK, "{init}");
    let fp = init["fingerprint"].as_str().unwrap().to_string();
    let (_, again) = w.call(Method::POST, "/api/init", Some(json!({"sans": []}))).await;
    assert_eq!(again["fingerprint"], fp.as_str(), "重複初始化不可換憑證");

    assert_eq!(w.call(Method::POST, "/api/project", Some(json!({"name": "  ", "work_dir": ""}))).await.0, StatusCode::BAD_REQUEST, "名稱不可空");
    assert_eq!(w.call(Method::POST, "/api/project", Some(json!({"name": "範例科技", "work_dir": ""}))).await.0, StatusCode::OK);
    assert_eq!(w.call(Method::POST, "/api/invite", Some(json!({"name": "管理員", "role": "owner", "address": "a:1"}))).await.0, StatusCode::BAD_REQUEST, "角色只能 member／admin");
    let (code, inv) = w.call(Method::POST, "/api/invite", Some(json!({"name": "管理員", "role": "admin", "address": "10.0.0.5:8443"}))).await;
    assert_eq!(code, StatusCode::OK, "{inv}");
    assert_eq!(inv["address"], "10.0.0.5:8443");
    let c = inv["code"].as_str().unwrap();
    assert_eq!(c.split('-').count(), 6, "邀請碼格式：{c}");

    let (_, st) = w.call(Method::GET, "/api/state", None).await;
    assert_eq!(st["initialized"], true);
    assert_eq!(st["fingerprint"], fp.as_str());
    assert_eq!(st["projects"].as_array().unwrap().len(), 1);
    assert_eq!(st["running"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_runs_a_real_server_and_stop_ends_it() {
    let w = Wizard::start().await;
    assert_eq!(w.call(Method::POST, "/api/start", Some(json!({"port": 0}))).await.0, StatusCode::BAD_REQUEST, "沒初始化不能啟動");
    w.call(Method::POST, "/api/init", Some(json!({"sans": []}))).await;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (code, body) = w.call(Method::POST, "/api/start", Some(json!({"port": port}))).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok(), "server 要真的在聽");
    let (_, st) = w.call(Method::GET, "/api/state", None).await;
    assert_eq!(st["running"], true);
    assert_eq!(st["listen_port"], port);
    assert_eq!(w.call(Method::POST, "/api/start", Some(json!({"port": port}))).await.0, StatusCode::CONFLICT, "已在跑");

    assert_eq!(w.call(Method::POST, "/api/stop", None).await.0, StatusCode::OK);
    let mut closed = false;
    for _ in 0..40 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(closed, "停止後埠要關掉");
    let (_, st) = w.call(Method::GET, "/api/state", None).await;
    assert_eq!(st["running"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_reports_why_it_failed_when_the_port_is_taken() {
    let w = Wizard::start().await;
    w.call(Method::POST, "/api/init", Some(json!({"sans": []}))).await;
    let busy = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let (code, body) = w.call(Method::POST, "/api/start", Some(json!({"port": port}))).await;
    assert_ne!(code, StatusCode::OK, "埠被占用不能算成功：{body}");
    assert!(body["error"].as_str().unwrap_or("").len() > 4, "要說明原因：{body}");
    let (_, st) = w.call(Method::GET, "/api/state", None).await;
    assert_eq!(st["running"], false);
}

#[test]
fn service_text_names_the_binary_and_the_data_folder() {
    let exe = std::path::Path::new("/opt/aiterm/aiterm-intake-server");
    let dir = std::path::Path::new("/var/lib/aiterm-intake");
    let sd = setup::service_text("systemd", exe, dir, 8443).unwrap();
    assert!(sd.contains("ExecStart=/opt/aiterm/aiterm-intake-server --data-dir /var/lib/aiterm-intake run --bind 0.0.0.0:8443"), "{sd}");
    let ld = setup::service_text("launchd", exe, dir, 8443).unwrap();
    assert!(ld.contains("<string>/opt/aiterm/aiterm-intake-server</string>") && ld.contains("<string>/var/lib/aiterm-intake</string>") && ld.contains("0.0.0.0:8443"), "{ld}");
    let win = setup::service_text("windows", exe, dir, 8443).unwrap();
    assert!(win.contains("schtasks") && win.contains("aiterm-intake-server") && win.contains("8443"), "{win}");
    assert!(setup::service_text("nope", exe, dir, 8443).is_none());
}

#[test]
fn service_plans_are_per_user_and_name_the_port_and_log() {
    use aiterm_intake_server::service::{plan, port_in};
    use std::path::Path;
    let (exe, dir, home) = (Path::new("/opt/a b/aiterm-intake-server"), Path::new("/srv/it data"), Path::new("/home/u"));
    let ld = plan("launchd", exe, dir, 9443, home, "501").unwrap();
    // 預期值用同樣的方式組出來：Windows 的路徑分隔符是 `\`，寫死 `/` 會對不上。
    let plist = home.join("Library/LaunchAgents").join("com.aiterm.intake.plist");
    let log = dir.join("server.log").display().to_string();
    assert_eq!(ld.file.as_deref(), Some(plist.as_path()));
    assert!(ld.content.contains("<string>0.0.0.0:9443</string>") && ld.content.contains("KeepAlive") && ld.content.contains(&log));
    assert!(ld.enable.iter().any(|c| c.join(" ") == format!("launchctl bootstrap gui/501 {}", plist.display())));
    let sd = plan("systemd", exe, dir, 9443, home, "1000").unwrap();
    let unit = home.join(".config/systemd/user").join("aiterm-intake.service");
    assert_eq!(sd.file.as_deref(), Some(unit.as_path()));
    assert!(sd.content.contains("ExecStart=\"/opt/a b/aiterm-intake-server\" --data-dir \"/srv/it data\" run --bind 0.0.0.0:9443"), "路徑有空白要加引號");
    assert!(sd.content.contains("WantedBy=default.target") && sd.enable.iter().any(|c| c.join(" ").contains("--user enable --now")));
    let win = plan("windows", exe, dir, 9443, home, "").unwrap();
    assert!(win.file.is_none() && win.enable[0].join(" ").starts_with("reg add HKCU"));
    assert!(plan("nope", exe, dir, 1, home, "").is_none());
    for p in [&ld, &sd, &win] {
        assert_eq!(port_in(&p.content), Some(9443), "要能從定義讀回埠：{}", p.kind);
    }
}
