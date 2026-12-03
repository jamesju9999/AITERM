//! Teams 頻道 → 共用知識庫同步（`/v1/teams-sync/*`）端到端：API 走 aiterm-intake-client，
//! Microsoft 登入端點與 Graph 都是 wiremock（同一台假 server），裝置代碼輪詢的等待用可控的假 sleeper。
//! 假端點的錯誤回應形狀依官方文件；真實租用戶的行為（政策封鎖時實際回的 error、slow_down 等）待實機驗證。
use aiterm_intake_client::ClientError;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::host::Secrets;
use aiterm_intake_core::teams_sync::{LoginState, LoginStatus, Source, SourceView, SyncConfig, REFRESH_TOKEN_SECRET};
use aiterm_intake_server::testkit::TestServer;
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TENANT: &str = "contoso.onmicrosoft.com";
const CLIENT: &str = "11111111-2222-3333-4444-555555555555";
const RT: &str = "RT-SECRET-zq9";
const RT2: &str = "RT2-SECRET-zq9";
const AT: &str = "AT-SECRET-zq9";
const DEV: &str = "DEVCODE-SECRET-zq9";
const LEAKS: [&str; 4] = [RT, RT2, AT, DEV];
const T: &str = "team-1";
const C: &str = "chan-1";
const T0: i64 = 1_790_000_000;

// ---------- 擷取日誌：檢查 token 從不進日誌

static LOGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Capture;
impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        LOGS.lock().unwrap().push(format!("{} {}", r.target(), r.args()));
    }
    fn flush(&self) {}
}

fn capture_logs() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        log::set_boxed_logger(Box::new(Capture)).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
    });
}

fn assert_no_leak(what: &str, text: &str) {
    for s in LEAKS {
        assert!(!text.contains(s), "{what} 洩漏了祕密 {s}：{text}");
    }
}

// ---------- 可控的等待：給幾個許可就讓輪詢走幾步

struct Gate(tokio::sync::Semaphore);

#[async_trait::async_trait]
impl aiterm_intake_core::teams_sync::Sleeper for Gate {
    async fn sleep(&self, _: Duration) {
        self.0.acquire().await.unwrap().forget();
    }
}

struct Fx {
    srv: TestServer,
    admin: aiterm_intake_client::api::Api,
    member: aiterm_intake_client::api::Api,
    ms: MockServer,
    gate: Arc<Gate>,
}

impl Fx {
    async fn new() -> Self {
        capture_logs();
        let srv = TestServer::start().await;
        let admin = srv.paired("管理員", Role::Admin).await;
        let member = srv.paired("成員", Role::Member).await;
        let ms = MockServer::start().await;
        let gate = Arc::new(Gate(tokio::sync::Semaphore::new(0)));
        let rt = &srv.state().teams_sync;
        rt.set_login_base(&ms.uri());
        rt.set_graph_base(&ms.uri());
        rt.set_sleeper(gate.clone());
        Fx { srv, admin, member, ms, gate }
    }

    async fn configure(&self) {
        self.admin.teams_sync_set_config(&SyncConfig { tenant: TENANT.into(), client_id: CLIENT.into(), include_files: false }).await.unwrap();
    }

    /// 已登入：設定好並直接放一把 refresh token（換新端點回新的一組）。
    async fn signed_in(&self) {
        self.configure().await;
        self.srv.state().secrets.set(REFRESH_TOKEN_SECRET, RT).unwrap();
        self.mount_refresh_ok().await;
    }

    async fn mount_refresh_ok(&self) {
        Mock::given(method("POST"))
            .and(path(format!("/{TENANT}/oauth2/v2.0/token")))
            .and(body_string_contains("grant_type=refresh_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": AT, "refresh_token": RT2, "expires_in": 3600})))
            .mount(&self.ms)
            .await;
    }

    async fn mount_messages(&self, roots: Vec<Value>) {
        Mock::given(method("GET"))
            .and(path(format!("/teams/{T}/channels/{C}/messages")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": roots })))
            .mount(&self.ms)
            .await;
    }

    async fn add_source(&self, folder: &str, interval: u32) -> Source {
        self.admin.teams_sync_put_source(&source(folder, interval)).await.unwrap()
    }

    async fn view(&self, id: &str) -> SourceView {
        self.admin.teams_sync_status().await.unwrap().sources.into_iter().find(|s| s.source.id == id).unwrap()
    }

    async fn tick(&self, now: i64) -> usize {
        aiterm_intake_server::routes_teams_sync::tick_at(self.srv.state(), now).await
    }

    fn kb(&self, folder: &str) -> std::path::PathBuf {
        self.srv.dir.path().join("teams-kb").join(folder)
    }

    fn token(&self) -> Option<String> {
        self.srv.state().secrets.get(REFRESH_TOKEN_SECRET)
    }

    async fn requests_to(&self, p: &str) -> usize {
        self.ms.received_requests().await.unwrap_or_default().iter().filter(|r| r.url.path() == p).count()
    }

    async fn wait_login(&self, want: LoginState) -> LoginStatus {
        for _ in 0..200 {
            let s = self.member.teams_sync_login_status().await.unwrap();
            if s.state == want {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("登入狀態沒有變成 {want:?}：{:?}", self.member.teams_sync_login_status().await.unwrap());
    }
}

fn source(folder: &str, interval: u32) -> Source {
    Source { id: String::new(), team_id: T.into(), team_name: "研發".into(), channel_id: C.into(), channel_name: "一般".into(), folder: folder.into(), interval_minutes: interval, enabled: true, include_attachments: false }
}

fn root(id: &str, at: &str, text: &str) -> Value {
    json!({
        "id": id, "createdDateTime": at, "lastModifiedDateTime": at, "messageType": "message",
        "subject": null, "deletedDateTime": null, "from": {"user": {"displayName": "王小明"}},
        "body": {"contentType": "html", "content": format!("<p>{text}</p>")}, "attachments": [], "replies": []
    })
}

fn md_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let ch = dir.join("teams").join("研發").join("一般");
    let mut v: Vec<_> = std::fs::read_dir(ch).map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "md")).collect()).unwrap_or_default();
    v.sort();
    v
}

fn cursor(dir: &std::path::Path) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".teams/state.json")).ok()?).ok()?;
    v["channels"][format!("{T}/{C}")]["last_synced"].as_str().map(str::to_string)
}

async fn mount_devicecode(ms: &MockServer) {
    Mock::given(method("POST"))
        .and(path(format!("/{TENANT}/oauth2/v2.0/devicecode")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": DEV, "user_code": "ABCD-EFGH", "verification_uri": "https://microsoft.com/devicelogin",
            "expires_in": 900, "interval": 5, "message": "請到 https://microsoft.com/devicelogin 輸入 ABCD-EFGH"
        })))
        .mount(ms)
        .await;
}

fn device_grant() -> impl wiremock::Match {
    body_string_contains("device_code")
}

// ---------------------------------------------------------------- 登入

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_login_is_pending_until_the_user_finishes_then_the_token_is_stored_encrypted() {
    let fx = Fx::new().await;
    fx.configure().await;
    mount_devicecode(&fx.ms).await;
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token"))).and(device_grant())
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "authorization_pending"})))
        .up_to_n_times(1).mount(&fx.ms).await;
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token"))).and(device_grant())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": AT, "refresh_token": RT, "expires_in": 3600})))
        .mount(&fx.ms).await;

    let raw = fx.admin.request(Method::POST, "/v1/teams-sync/login/start", None).await.unwrap();
    assert_eq!(raw["user_code"], "ABCD-EFGH");
    assert_eq!(raw["verification_uri"], "https://microsoft.com/devicelogin");
    assert_eq!(raw["expires_in"], 900);
    assert_eq!(raw["interval"], 5);
    assert!(raw["message"].as_str().unwrap().contains("ABCD-EFGH"));
    assert_no_leak("login/start 回應", &raw.to_string());

    let s = fx.member.teams_sync_login_status().await.unwrap();
    assert_eq!(s.state, LoginState::Pending, "使用者還沒輸入代碼：成員也看得到等待中");
    assert_eq!(s.user_code.as_deref(), Some("ABCD-EFGH"));
    assert_eq!(fx.token(), None);

    fx.gate.0.add_permits(1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fx.member.teams_sync_login_status().await.unwrap().state, LoginState::Pending, "authorization_pending 後仍在等");

    fx.gate.0.add_permits(1);
    fx.wait_login(LoginState::SignedIn).await;
    assert_eq!(fx.token().as_deref(), Some(RT), "refresh token 存進 server 祕密");
    let on_disk = std::fs::read_to_string(fx.srv.dir.path().join("secrets.json")).unwrap();
    assert!(on_disk.contains(REFRESH_TOKEN_SECRET) && !on_disk.contains(RT), "祕密檔是加密的：{on_disk}");
    assert_eq!(fx.requests_to(&format!("/{TENANT}/oauth2/v2.0/token")).await, 2, "每次輪詢前都先等（gate 放幾次就打幾次）");
}

/// 讓裝置代碼輪詢第一次就得到 `body`，回傳最後的登入狀態。
async fn login_ends_with(body: Value) -> (Fx, LoginStatus) {
    let fx = Fx::new().await;
    fx.configure().await;
    mount_devicecode(&fx.ms).await;
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token"))).and(device_grant())
        .respond_with(ResponseTemplate::new(400).set_body_json(body)).mount(&fx.ms).await;
    fx.admin.teams_sync_login_start().await.unwrap();
    fx.gate.0.add_permits(5);
    for _ in 0..200 {
        let s = fx.member.teams_sync_login_status().await.unwrap();
        if s.state != LoginState::Pending {
            return (fx, s);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("登入一直停在等待中");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declined_and_expired_device_logins_are_reported_and_store_nothing() {
    let (fx, s) = login_ends_with(json!({"error": "authorization_declined", "error_description": "AADSTS70000: declined", "error_codes": [70000]})).await;
    assert_eq!(s.state, LoginState::Declined);
    assert_eq!(fx.token(), None);
    let (fx, s) = login_ends_with(json!({"error": "expired_token", "error_description": "AADSTS70020: expired", "error_codes": [70020]})).await;
    assert_eq!(s.state, LoginState::Expired);
    assert_eq!(fx.token(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn org_policy_blocks_get_a_clear_hint() {
    let cases = [
        (json!({"error": "invalid_client", "error_description": "AADSTS7000218: The request body must contain client_assertion", "error_codes": [7000218]}), "允許公用用戶端流程"),
        (json!({"error": "interaction_required", "error_description": "AADSTS530035: Access has been blocked by security defaults", "error_codes": [530035]}), "安全性預設值"),
        (json!({"error": "invalid_grant", "error_description": "AADSTS53003: Access has been blocked by Conditional Access policies", "error_codes": [53003]}), "條件式存取"),
    ];
    for (body, want) in cases {
        let (fx, s) = login_ends_with(body).await;
        assert_eq!(s.state, LoginState::Error);
        assert!(s.hint.as_deref().unwrap_or("").contains(want), "{want}：{s:?}");
        assert!(s.error.as_deref().unwrap_or("").contains("AADSTS"), "顯示 Microsoft 的說明：{s:?}");
        assert!(!s.error_codes.is_empty());
        assert_eq!(fx.token(), None);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocked_devicecode_request_fails_start_with_the_hint() {
    let fx = Fx::new().await;
    fx.configure().await;
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/devicecode")))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_request", "error_description": "AADSTS530035: blocked by security defaults", "error_codes": [530035]})))
        .mount(&fx.ms).await;
    let err = fx.admin.teams_sync_login_start().await.unwrap_err();
    assert!(matches!(&err, ClientError::Server(m) if m.contains("安全性預設值")), "{err:?}");
    let s = fx.member.teams_sync_login_status().await.unwrap();
    assert_eq!(s.state, LoginState::Error);
    assert!(s.hint.unwrap().contains("安全性預設值"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starting_a_login_needs_the_app_registration_first() {
    let fx = Fx::new().await;
    let err = fx.admin.teams_sync_login_start().await.unwrap_err();
    assert!(matches!(&err, ClientError::Server(m) if m.contains("client id")), "{err:?}");
    assert_eq!(fx.member.teams_sync_login_status().await.unwrap().state, LoginState::NeedsLogin);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logout_deletes_the_token_and_changing_the_app_signs_out() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    assert_eq!(fx.member.teams_sync_login_status().await.unwrap().state, LoginState::SignedIn);
    fx.admin.teams_sync_logout().await.unwrap();
    assert_eq!(fx.token(), None);
    assert_eq!(fx.member.teams_sync_login_status().await.unwrap().state, LoginState::NeedsLogin);

    fx.srv.state().secrets.set(REFRESH_TOKEN_SECRET, RT).unwrap();
    fx.admin.teams_sync_set_config(&SyncConfig { tenant: TENANT.into(), client_id: CLIENT.into(), include_files: true }).await.unwrap();
    assert_eq!(fx.token().as_deref(), Some(RT), "只改附件權限不登出（下次換新時由 Microsoft 決定要不要重新同意）");
    fx.admin.teams_sync_set_config(&SyncConfig { tenant: "other-tenant".into(), client_id: CLIENT.into(), include_files: true }).await.unwrap();
    assert_eq!(fx.token(), None, "換租用戶＝舊 token 屬於別的 App，刪掉");
}

// ---------------------------------------------------------------- 來源與權限

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sources_crud_with_default_and_minimum_interval_and_safe_folder_names() {
    let fx = Fx::new().await;
    let a = fx.admin.teams_sync_put_source(&source("研發FAQ", 0)).await.unwrap();
    assert!(!a.id.is_empty());
    assert_eq!(a.interval_minutes, 360, "沒給間隔＝預設 6 小時");
    let raw = fx.admin.request(Method::PUT, "/v1/teams-sync/sources", Some(json!({"team_id": T, "channel_id": C, "folder": "kb2"}))).await.unwrap();
    assert_eq!(raw["interval_minutes"], 360);
    assert_eq!(raw["enabled"], true);
    assert_eq!(raw["include_attachments"], false);

    let err = fx.admin.teams_sync_put_source(&source("kb", 14)).await.unwrap_err();
    assert!(matches!(&err, ClientError::Server(m) if m.contains("15")), "{err:?}");
    assert!(fx.admin.teams_sync_put_source(&source("kb", 15)).await.is_ok(), "15 分鐘剛好可以");

    for bad in ["../escape", "..", "/etc", "a/b", "a\\b", ".hidden", "", "C:\\x"] {
        assert!(matches!(fx.admin.teams_sync_put_source(&source(bad, 60)).await, Err(ClientError::Server(_))), "{bad:?} 應被拒絕");
    }

    let mut upd = a.clone();
    upd.interval_minutes = 30;
    upd.enabled = false;
    upd.include_attachments = true;
    fx.admin.teams_sync_put_source(&upd).await.unwrap();
    let list = fx.member.teams_sync_sources().await.unwrap();
    assert_eq!(list.len(), 3, "成員可讀來源清單");
    let got = list.iter().find(|s| s.source.id == a.id).unwrap();
    assert_eq!((got.source.interval_minutes, got.source.enabled, got.source.include_attachments), (30, false, true));
    assert_eq!(got.path, fx.kb("研發FAQ").to_string_lossy());
    assert_eq!(got.next_run_at, None, "停用／未登入沒有下次排程");

    let mut ghost = a.clone();
    ghost.id = "no-such".into();
    assert!(fx.admin.teams_sync_put_source(&ghost).await.is_err());
    fx.admin.teams_sync_delete_source(&a.id).await.unwrap();
    assert_eq!(fx.member.teams_sync_sources().await.unwrap().len(), 2);
    assert!(fx.admin.teams_sync_delete_source(&a.id).await.is_err(), "刪過了就 404");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn members_can_read_but_not_change_anything() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    let s = fx.add_source("kb", 60).await;
    let pid = fx.srv.project("P").await;
    let m = &fx.member;
    assert!(m.teams_sync_status().await.is_ok());
    assert!(m.teams_sync_sources().await.is_ok());
    assert!(m.teams_sync_login_status().await.is_ok());
    let forbidden = |r: Result<(), ClientError>, what: &str| assert_eq!(r, Err(ClientError::Forbidden), "{what}");
    forbidden(m.teams_sync_set_config(&SyncConfig::default()).await.map(|_| ()), "改設定");
    forbidden(m.teams_sync_login_start().await.map(|_| ()), "登入");
    forbidden(m.teams_sync_logout().await, "登出");
    forbidden(m.teams_sync_channels().await.map(|_| ()), "列頻道");
    forbidden(m.teams_sync_put_source(&source("x", 60)).await.map(|_| ()), "新增來源");
    forbidden(m.teams_sync_delete_source(&s.id).await, "刪來源");
    forbidden(m.teams_sync_run(&s.id).await, "立即同步");
    forbidden(m.teams_sync_attach(&s.id, &pid, false).await.map(|_| ()), "加入參考資料夾");
    assert_eq!(fx.token().as_deref(), Some(RT), "成員的請求沒有動到登入");
    assert_eq!(fx.member.teams_sync_sources().await.unwrap().len(), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_output_folder_swapped_for_a_symlink_is_never_written_through() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    fx.mount_messages(vec![root("100", "2026-11-20T10:00:00.000Z", "部署流程？")]).await;
    let s = fx.add_source("kb", 60).await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(fx.kb("")).unwrap();
    std::os::unix::fs::symlink(outside.path(), fx.kb("kb")).unwrap();

    assert_eq!(fx.tick(T0).await, 1);
    let v = fx.view(&s.id).await;
    assert_eq!(v.run.last_result.as_deref(), Some("error"));
    assert!(v.run.error.unwrap().contains("符號連結"));
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0, "連結的目標沒被寫入");
    assert_eq!(fx.requests_to(&format!("/teams/{T}/channels/{C}/messages")).await, 0);

    let err = fx.admin.teams_sync_put_source(&source("kb", 60)).await.unwrap_err();
    assert!(matches!(&err, ClientError::Server(m) if m.contains("符號連結")), "存的時候也擋：{err:?}");
}

// ---------------------------------------------------------------- 排程

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_scheduler_runs_only_when_due_and_only_fetches_new_threads() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    fx.mount_messages(vec![root("100", "2026-11-20T10:00:00.000Z", "部署流程？")]).await;
    let s = fx.add_source("kb", 15).await;
    let msgs = format!("/teams/{T}/channels/{C}/messages");
    let first = fx.view(&s.id).await.next_run_at.expect("已登入、啟用：有下次排程");
    assert!((first - chrono::Utc::now().timestamp()).abs() < 60, "從沒跑過＝現在（不是 1970）：{first}");

    assert_eq!(fx.tick(T0).await, 1, "從沒跑過：第一輪就跑");
    let v = fx.view(&s.id).await;
    assert_eq!(v.run.last_result.as_deref(), Some("ok"), "{v:?}");
    assert_eq!((v.run.threads_written, v.run.last_run_at), (1, Some(T0)));
    assert_eq!(v.next_run_at, Some(T0 + 15 * 60));
    assert_eq!(md_files(&fx.kb("kb")).len(), 1);
    let c1 = cursor(&fx.kb("kb")).expect("游標存在輸出資料夾的 .teams/state.json");
    assert_eq!(fx.token().as_deref(), Some(RT2), "換新後的 refresh token 覆寫保存");

    assert_eq!(fx.tick(T0 + 15 * 60 - 1).await, 0, "還沒到點");
    assert_eq!(fx.requests_to(&msgs).await, 1);

    fx.ms.reset().await;
    fx.mount_refresh_ok().await;
    fx.mount_messages(vec![root("200", "2026-11-25T10:00:00.000Z", "新的問題"), root("100", "2026-11-20T10:00:00.000Z", "部署流程？")]).await;
    assert_eq!(fx.tick(T0 + 15 * 60).await, 1, "到點了");
    let v = fx.view(&s.id).await;
    assert_eq!((v.run.threads_written, v.run.threads_unchanged), (1, 0), "增量：只處理比游標新的那串，舊的不再重抓：{v:?}");
    assert_eq!(md_files(&fx.kb("kb")).len(), 2);
    assert!(cursor(&fx.kb("kb")).unwrap() > c1, "游標前進");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_now_happens_in_the_background_and_the_same_source_never_runs_twice_at_once() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(800)).set_body_json(json!({"value": [root("100", "2026-11-20T10:00:00.000Z", "慢")]})))
        .mount(&fx.ms).await;
    let s = fx.add_source("kb", 60).await;

    fx.admin.teams_sync_run(&s.id).await.unwrap();
    assert!(fx.view(&s.id).await.running, "背景執行中");
    let again = fx.admin.teams_sync_run(&s.id).await;
    assert!(matches!(&again, Err(ClientError::Server(m)) if m.contains("正在同步")), "{again:?}");
    assert_eq!(fx.tick(T0).await, 0, "排程也不重入");

    for _ in 0..200 {
        if fx.view(&s.id).await.run.last_result.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let v = fx.view(&s.id).await;
    assert_eq!(v.run.last_result.as_deref(), Some("ok"), "{v:?}");
    assert!(!v.running);
    assert_eq!(fx.requests_to(&format!("/teams/{T}/channels/{C}/messages")).await, 1, "只跑了一次");
    assert!(fx.admin.teams_sync_run("no-such").await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_now_without_a_login_is_refused() {
    let fx = Fx::new().await;
    fx.configure().await;
    let s = fx.add_source("kb", 60).await;
    let r = fx.admin.teams_sync_run(&s.id).await;
    assert!(matches!(&r, Err(ClientError::Server(m)) if m.contains("登入")), "{r:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn needs_login_deletes_the_token_pauses_the_schedule_and_keeps_sources_and_cursor() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    fx.mount_messages(vec![root("100", "2026-11-20T10:00:00.000Z", "部署流程？")]).await;
    let s = fx.add_source("kb", 15).await;
    assert_eq!(fx.tick(T0).await, 1);
    let c1 = cursor(&fx.kb("kb")).unwrap();
    let md_before = md_files(&fx.kb("kb"));

    fx.ms.reset().await;
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token")))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant", "error_description": "AADSTS50173: The provided grant has expired due to it being revoked", "error_codes": [50173]})))
        .mount(&fx.ms).await;
    // 新的 provider 才會去換 token（快取的 access token 被丟掉）：用 401 讓 Graph 要求換新。
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(401)).mount(&fx.ms).await;

    assert_eq!(fx.tick(T0 + 900).await, 1);
    let v = fx.view(&s.id).await;
    assert_eq!(v.run.last_result.as_deref(), Some("needs_login"), "{v:?}");
    assert_eq!(fx.token(), None, "失效的 refresh token 刪掉");
    let login = fx.member.teams_sync_login_status().await.unwrap();
    assert_eq!(login.state, LoginState::NeedsLogin);
    assert!(login.error.unwrap().contains("AADSTS50173") && login.error_codes == vec![50173], "說明為什麼要重新登入");
    assert!(login.hint.is_some());
    assert_eq!(v.next_run_at, None, "暫停排程");

    let hits = fx.ms.received_requests().await.unwrap().len();
    assert_eq!(fx.tick(T0 + 10 * 900).await, 0, "沒登入就整個跳過");
    assert_eq!(fx.ms.received_requests().await.unwrap().len(), hits, "不再打 Microsoft");
    assert_eq!(fx.member.teams_sync_sources().await.unwrap().len(), 1, "來源保留");
    assert_eq!(cursor(&fx.kb("kb")).unwrap(), c1, "游標保留，重新登入後從這裡續跑");
    assert_eq!(md_files(&fx.kb("kb")), md_before, "既有輸出保留");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_failures_keep_the_token_and_retry_with_backoff() {
    let fx = Fx::new().await;
    fx.configure().await;
    fx.srv.state().secrets.set(REFRESH_TOKEN_SECRET, RT).unwrap();
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token")))
        .respond_with(ResponseTemplate::new(503).set_body_json(json!({"error": "temporarily_unavailable", "error_description": "AADSTS90033: busy"})))
        .mount(&fx.ms).await;
    let s = fx.add_source("kb", 60).await;

    assert_eq!(fx.tick(T0).await, 1);
    let v = fx.view(&s.id).await;
    assert_eq!(v.run.last_result.as_deref(), Some("transient"), "{v:?}");
    assert_eq!(fx.token().as_deref(), Some(RT), "暫時性錯誤不清 token");
    assert_eq!(fx.member.teams_sync_login_status().await.unwrap().state, LoginState::SignedIn);
    assert_eq!(v.next_run_at, Some(T0 + 300), "5 分鐘後重試，不必等一小時");
    assert_eq!(fx.tick(T0 + 299).await, 0);
    assert_eq!(fx.tick(T0 + 300).await, 1);
    let v = fx.view(&s.id).await;
    assert_eq!((v.run.consecutive_failures, v.next_run_at), (2, Some(T0 + 300 + 600)), "再失敗就加倍");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_sync_leaves_existing_markdown_and_cursor_alone() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    fx.mount_messages(vec![root("100", "2026-11-20T10:00:00.000Z", "部署流程？")]).await;
    let s = fx.add_source("kb", 15).await;
    assert_eq!(fx.tick(T0).await, 1);
    let files = md_files(&fx.kb("kb"));
    let content = std::fs::read_to_string(&files[0]).unwrap();
    let c1 = cursor(&fx.kb("kb")).unwrap();

    fx.ms.reset().await;
    fx.mount_refresh_ok().await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom")).mount(&fx.ms).await;
    assert_eq!(fx.tick(T0 + 900).await, 1);
    let v = fx.view(&s.id).await;
    assert_eq!(v.run.last_result.as_deref(), Some("transient"), "{v:?}");
    assert!(v.run.error.unwrap().contains("500"));
    assert_eq!(v.run.last_success_at, Some(T0), "上次成功的時間保留");
    assert_eq!(md_files(&fx.kb("kb")), files);
    assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), content);
    assert_eq!(cursor(&fx.kb("kb")).unwrap(), c1);
    assert!(fx.token().is_some());
}

// ---------------------------------------------------------------- 頻道清單、參考資料夾、獨立性、祕密

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channels_lists_joined_teams_with_their_channels() {
    let fx = Fx::new().await;
    fx.signed_in().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": T, "displayName": "研發"}]}))).mount(&fx.ms).await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": C, "displayName": "一般"}, {"id": "c2", "displayName": "公告"}]}))).mount(&fx.ms).await;
    let v = fx.admin.teams_sync_channels().await.unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!((v[0].team_id.as_str(), v[0].team_name.as_str()), (T, "研發"));
    assert_eq!(v[0].channels.iter().map(|c| c.channel_name.as_str()).collect::<Vec<_>>(), ["一般", "公告"]);

    fx.admin.teams_sync_logout().await.unwrap();
    assert!(matches!(fx.admin.teams_sync_channels().await, Err(ClientError::Server(m)) if m.contains("登入")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_adds_the_output_folder_to_a_projects_reference_folders_once() {
    let fx = Fx::new().await;
    let s = fx.add_source("研發FAQ", 60).await;
    let pid = fx.srv.project("P").await;
    let r = fx.admin.teams_sync_attach(&s.id, &pid, false).await.unwrap();
    assert!(r.added);
    let want = std::fs::canonicalize(fx.kb("研發FAQ")).unwrap().to_string_lossy().to_string();
    assert_eq!(r.path, want);
    assert!(!fx.admin.teams_sync_attach(&s.id, &pid, false).await.unwrap().added, "已在清單裡就不重複加");
    assert!(fx.admin.teams_sync_attach(&s.id, &pid, true).await.unwrap().added);
    let cfg: Value = fx.admin.request(Method::GET, &format!("/v1/projects/{pid}/config"), None).await.unwrap();
    assert_eq!(cfg["config"]["reference_folders"]["shared"], json!([want.clone()]));
    assert_eq!(cfg["config"]["reference_folders"]["internal"], json!([want]));
    assert!(fx.admin.teams_sync_attach(&s.id, "no-such-project", false).await.is_err());
    assert!(fx.admin.teams_sync_attach("no-such-source", &pid, false).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sync_is_independent_from_the_teams_bot() {
    let fx = Fx::new().await;
    // 機器人的登入端點指到不存在的地方：同步不能用到它。
    *fx.srv.state().teams_login_base.lock() = "http://127.0.0.1:9".into();
    fx.signed_in().await;
    fx.mount_messages(vec![root("100", "2026-11-20T10:00:00.000Z", "部署流程？")]).await;
    let s = fx.add_source("kb", 60).await;
    assert_eq!(fx.tick(T0).await, 1);
    assert_eq!(fx.view(&s.id).await.run.last_result.as_deref(), Some("ok"));
    let bot = fx.admin.teams_status().await.unwrap();
    assert!(!bot.configured && !bot.has_secret && bot.tenant_id.is_empty(), "同步的租用戶／token 不會變成機器人設定：{bot:?}");

    fx.admin.teams_set_credentials(&aiterm_intake_core::teams_server::Credentials { app_id: "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0".into(), tenant_id: "bot-tenant".into(), secret: "BOT-SECRET".into(), public_url: String::new() }).await.unwrap();
    let st = fx.admin.teams_sync_status().await.unwrap();
    assert_eq!(st.config.tenant, TENANT, "機器人設定不影響同步");
    assert_eq!(st.login.state, LoginState::SignedIn);
    fx.admin.teams_clear_credentials().await.unwrap();
    assert!(fx.token().is_some(), "清機器人憑證不動同步的 token");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_token_or_device_code_ever_appears_in_responses_or_logs() {
    let fx = Fx::new().await;
    fx.configure().await;
    mount_devicecode(&fx.ms).await;
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token"))).and(device_grant())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": AT, "refresh_token": RT, "expires_in": 3600})))
        .mount(&fx.ms).await;
    fx.mount_refresh_ok().await;
    fx.mount_messages(vec![root("100", "2026-11-20T10:00:00.000Z", "部署流程？")]).await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []}))).mount(&fx.ms).await;

    let mut seen = vec![fx.admin.request(Method::POST, "/v1/teams-sync/login/start", None).await.unwrap()];
    seen.push(fx.admin.request(Method::GET, "/v1/teams-sync/login/status", None).await.unwrap());
    fx.gate.0.add_permits(5);
    fx.wait_login(LoginState::SignedIn).await;
    let s = fx.add_source("kb", 60).await;
    fx.tick(T0).await;
    // 失敗路徑的錯誤訊息也看一次。
    fx.ms.reset().await;
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token")))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant", "error_description": "AADSTS50173: revoked", "error_codes": [50173]})))
        .mount(&fx.ms).await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages"))).respond_with(ResponseTemplate::new(401)).mount(&fx.ms).await;
    fx.tick(T0 + 3600).await;
    for p in ["/v1/teams-sync/status", "/v1/teams-sync/login/status", "/v1/teams-sync/sources"] {
        seen.push(fx.admin.request(Method::GET, p, None).await.unwrap());
        seen.push(fx.member.request(Method::GET, p, None).await.unwrap());
    }
    seen.push(json!(format!("{:?}", fx.admin.teams_sync_channels().await)));
    seen.push(json!(format!("{:?}", fx.admin.teams_sync_run(&s.id).await)));
    for v in &seen {
        assert_no_leak("API 回應", &v.to_string());
    }
    let logs = LOGS.lock().unwrap().join("\n");
    assert!(logs.contains("Teams 同步"), "確實有擷取到同步的日誌（否則這個檢查是空的）");
    assert_no_leak("日誌", &logs);
}
