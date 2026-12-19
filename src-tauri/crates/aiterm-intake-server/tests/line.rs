//! Server 收 LINE 訊息的端到端測試：設定走 API、webhook 走真的 HTTP、題目從清單 API 讀出。
use aiterm_intake_core::api::Role;
use aiterm_intake_core::config::Config;
use aiterm_intake_core::store::IntakeItem;
use aiterm_intake_server::channels;
use aiterm_intake_server::testkit::{free_port, TestServer};
use base64::Engine;
use hmac::{Hmac, Mac};
use reqwest::Method;
use serde_json::json;
use sha2::Sha256;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "s3cret";
const GROUP: &str = "Cb345e5d492c48c02a3eaa279924c52d2";
const GROUP2: &str = "Cb345e5d492c48c02a3eaa279924c52d3";
const CUSTOMER: &str = "U2222222222222222222222222222222b";

fn sign(body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

fn group_text(group: &str, id: &str, text: &str, mention: bool, age_secs: i64) -> String {
    let m = if mention { r#","mention":{"mentionees":[{"index":0,"length":3,"type":"user","isSelf":true}]}"# } else { "" };
    let ts = (chrono::Utc::now().timestamp() - age_secs) * 1000;
    format!(r#"{{"events":[{{"type":"message","timestamp":{ts},"source":{{"type":"group","groupId":"{group}","userId":"{CUSTOMER}"}},"message":{{"type":"text","id":"{id}","text":"{text}"{m}}}}}]}}"#)
}

async fn post_hook(port: u16, body: &str, sig: Option<&str>) -> u16 {
    // 監聽是設定存下之後非同步起來的：慢的機器上第一次連線可能連不上，重試到起來為止（只重試連線失敗，最多約 20 秒：Linux 慢機器上 5 秒不夠）。
    let mut last = None;
    for _ in 0..400 {
        let mut req = reqwest::Client::new().post(format!("http://127.0.0.1:{port}/line/webhook")).body(body.to_string());
        if let Some(s) = sig {
            req = req.header("x-line-signature", s);
        }
        match req.send().await {
            Ok(r) => return r.status().as_u16(),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("連不上 LINE webhook 埠 {port}：{:?}", last);
}

/// 起一台已設好 LINE 的 server，回傳（server、管理員 Client、專案 id、webhook 埠）。
async fn line_server(groups: &[&str]) -> (TestServer, aiterm_intake_client::api::Api, String, u16) {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("範例科技").await;
    let port = free_port();
    admin.request(Method::PUT, "/v1/secrets/line_channel_secret", Some(json!({"value": SECRET}))).await.unwrap();
    let cfg = Config { line_enabled: true, line_port: port, ..Config::default() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    for g in groups {
        let s = json!({"address": format!("line:{g}"), "level": "external", "skip_auth": false, "label": "客服群"});
        admin.request(Method::PUT, &format!("/v1/projects/{pid}/senders"), Some(s)).await.unwrap();
    }
    (srv, admin, pid, port)
}

async fn items(admin: &aiterm_intake_client::api::Api, pid: &str) -> Vec<IntakeItem> {
    admin.get(&format!("/v1/projects/{pid}/items")).await.unwrap()
}

#[tokio::test]
async fn a_signed_mention_in_a_whitelisted_group_opens_an_item_visible_to_every_member() {
    let (srv, admin, pid, port) = line_server(&[GROUP]).await;
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], true, "設定好祕密與啟用之後 webhook 就在聽");

    let body = group_text(GROUP, "m1", "@bot 電腦開不了機", true, 0);
    assert_eq!(post_hook(port, &body, None).await, 401, "沒有簽章不收");
    assert_eq!(post_hook(port, &body, Some("bad")).await, 401);
    assert_eq!(post_hook(port, &body, Some(&sign(&body))).await, 200);

    let member = srv.paired("小明", Role::Member).await;
    let list = items(&member, &pid).await;
    assert_eq!(list.len(), 1, "另一位成員也看得到同一題");
    assert_eq!((list[0].source.as_str(), list[0].project_id.as_str()), ("line", pid.as_str()));
    assert!(list[0].body.contains("電腦開不了機"));
}

#[tokio::test]
async fn a_group_that_is_not_whitelisted_creates_nothing() {
    let (_srv, admin, pid, port) = line_server(&[GROUP]).await;
    let body = group_text(GROUP2, "m1", "@bot 幫幫我", true, 0);
    assert_eq!(post_hook(port, &body, Some(&sign(&body))).await, 200, "LINE 要的是 2xx，不能因為沒授權就回錯誤讓它重送");
    assert!(items(&admin, &pid).await.is_empty());
    let unknown: Vec<serde_json::Value> = admin.get("/v1/line/unknown").await.unwrap();
    assert_eq!(unknown.len(), 1, "只記下群組編號，管理員可以決定要不要加入白名單");
}

#[tokio::test]
async fn recording_an_unknown_sender_tells_connected_clients_so_the_whitelist_page_can_refresh() {
    let (srv, admin, _pid, port) = line_server(&[GROUP]).await;
    let before = srv.state().events.seq();
    let body = group_text(GROUP2, "m1", "@bot 幫幫我", true, 0);
    assert_eq!(post_hook(port, &body, Some(&sign(&body))).await, 200);
    let unknown: Vec<serde_json::Value> = admin.get("/v1/line/unknown").await.unwrap();
    assert_eq!(unknown.len(), 1);
    assert!(srv.state().events.seq() > before, "新記下一個白名單外的來源也要推播變動，不然設定頁看不到");
}

#[tokio::test]
async fn a_quiet_customer_message_without_a_mention_opens_an_item_on_the_next_tick() {
    let (srv, admin, pid, port) = line_server(&[GROUP]).await;
    let body = group_text(GROUP, "m1", "印表機又卡紙了", false, 600);
    assert_eq!(post_hook(port, &body, Some(&sign(&body))).await, 200);
    assert!(items(&admin, &pid).await.is_empty(), "沒 @ 不會立刻開題");
    // AI 沒設定：照預設當成新問題，寧可多開不漏客戶。
    assert!(channels::tick_once(srv.state()).await, "安靜夠久，這一輪掃描就開題");
    let list = items(&admin, &pid).await;
    assert_eq!(list.len(), 1);
    assert!(list[0].body.contains("印表機又卡紙了"));
    assert!(!channels::tick_once(srv.state()).await, "同一批訊息不會重複開題");
}

#[tokio::test]
async fn when_the_ai_says_it_is_chit_chat_no_item_is_opened() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let ai = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices":[{"message":{"content":"{\"new_problem\": false}"}}]})))
        // 伺服器背景排程與下面手動的 tick_once 可能各問一次 AI，所以是「至少一次」。
        .expect(1..)
        .mount(&ai)
        .await;
    let (srv, admin, pid, port) = line_server(&[GROUP]).await;
    admin.request(Method::PUT, "/v1/ai", Some(json!({"provider":"openai_compat","model":"m","base_url": ai.uri()}))).await.unwrap();
    admin.request(Method::PUT, "/v1/secrets/ai_api_key", Some(json!({"value":"K"}))).await.unwrap();
    let body = group_text(GROUP, "m1", "好的謝謝", false, 600);
    post_hook(port, &body, Some(&sign(&body))).await;
    assert!(!channels::tick_once(srv.state()).await);
    assert!(items(&admin, &pid).await.is_empty(), "AI 判斷不是新問題，就不開題");
}

#[tokio::test]
async fn disabling_line_or_removing_the_secret_stops_the_webhook() {
    let (_srv, admin, pid, port) = line_server(&[GROUP]).await;
    let body = group_text(GROUP, "m1", "@bot x", true, 0);
    assert_eq!(post_hook(port, &body, Some(&sign(&body))).await, 200);
    admin.request(Method::DELETE, "/v1/secrets/line_channel_secret", None).await.unwrap();
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], false);
    assert!(reqwest::Client::new().post(format!("http://127.0.0.1:{port}/line/webhook")).body(body).send().await.is_err(), "埠已關閉");
    let _ = pid;
}

// ───────── 省費：回覆優先用免費 token，等不到才依政策兜底 push ─────────

/// 一個已在待寄出狀態、帶著草稿的 LINE 一對一項目。
async fn line_draft(srv: &TestServer, admin: &aiterm_intake_client::api::Api) -> (String, String) {
    use aiterm_intake_core::rules::Level;
    use aiterm_intake_core::store::{self, NewItem};
    let pid = srv.project("甲").await;
    let sender = "line:u0123456789abcdef0123456789abcdef";
    let item = store::insert_item(&srv.state().pools.intake, NewItem { project_id: &pid, id: None, source: "line", sender, level: Level::External, subject: "問題", body: "內容", message_id: "m-1", status: store::DRAFT }).await.unwrap().unwrap();
    admin.request(Method::PUT, "/v1/secrets/line_channel_access_token", Some(json!({"value":"TOKEN"}))).await.unwrap();
    admin.request(Method::PUT, &format!("/v1/items/{}/draft", item.id), Some(json!({"draft":"請按 **確定**"}))).await.unwrap();
    (item.id, sender.to_string())
}

async fn status_of(admin: &aiterm_intake_client::api::Api, id: &str) -> String {
    admin.get::<IntakeItem>(&format!("/v1/items/{id}")).await.unwrap().status
}

#[tokio::test]
async fn a_reply_without_a_free_token_waits_and_the_next_tick_sends_it_with_a_fresh_token() {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).and(body_partial_json(json!({"replyToken": "rt-1", "messages": [{"type": "text", "text": "請按 確定"}]})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&line).await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    let admin = srv.paired("小華", Role::Admin).await;
    let (id, sender) = line_draft(&srv, &admin).await;
    admin.request(Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap();
    assert_eq!(status_of(&admin, &id).await, "draft", "排隊中，項目仍是草稿");
    assert!(aiterm_intake_core::line_store::outbox_get(&srv.state().pools.intake, &id).await.unwrap().is_some());

    aiterm_intake_core::line_store::put_token(&srv.state().pools.intake, "default", &sender, "rt-1", chrono::Utc::now().timestamp()).await.unwrap();
    channels::tick_once(srv.state()).await;
    assert_eq!(status_of(&admin, &id).await, "done");
    assert!(aiterm_intake_core::line_store::outbox_get(&srv.state().pools.intake, &id).await.unwrap().is_none());
}

#[tokio::test]
async fn with_no_waiting_time_the_reply_is_pushed_immediately_like_before() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    let mut g = aiterm_intake_core::config::load_global(&srv.state().pools.intake).await;
    g.line_push_after_secs = 0;
    aiterm_intake_core::config::save_global(&srv.state().pools.intake, &g).await.unwrap();
    let admin = srv.paired("小華", Role::Admin).await;
    let (id, _) = line_draft(&srv, &admin).await;
    admin.request(Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap();
    assert_eq!(status_of(&admin, &id).await, "done");
}

#[tokio::test]
async fn a_group_reply_that_needs_staff_is_flagged_without_failing_the_request() {
    use aiterm_intake_core::rules::Level;
    use aiterm_intake_core::store::{self, NewItem};
    let srv = TestServer::start().await;
    let mut g = aiterm_intake_core::config::load_global(&srv.state().pools.intake).await;
    g.line_push_after_secs = 0;
    g.line_group_push_max_members = 0;
    aiterm_intake_core::config::save_global(&srv.state().pools.intake, &g).await.unwrap();
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("甲").await;
    let sender = format!("line:{}", GROUP.to_lowercase());
    let item = store::insert_item(&srv.state().pools.intake, NewItem { project_id: &pid, id: None, source: "line", sender: &sender, level: Level::External, subject: "問題", body: "內容", message_id: "m-g", status: store::DRAFT }).await.unwrap().unwrap();
    admin.request(Method::PUT, "/v1/secrets/line_channel_access_token", Some(json!({"value":"TOKEN"}))).await.unwrap();
    admin.request(Method::PUT, &format!("/v1/items/{}/draft", item.id), Some(json!({"draft":"答案"}))).await.unwrap();
    admin.request(Method::POST, &format!("/v1/items/{}/reply", item.id), None).await.unwrap();
    let after: IntakeItem = admin.get(&format!("/v1/items/{}", item.id)).await.unwrap();
    assert_eq!(after.status, "draft");
    assert!(after.error.unwrap_or_default().contains("需人員處理"));
}

#[tokio::test]
async fn the_status_shows_usage_waiting_replies_and_top_chats_without_leaking_credentials() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/message/quota")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"type": "limited", "value": 200}))).mount(&line).await;
    Mock::given(method("GET")).and(path("/v2/bot/message/quota/consumption")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"totalUsage": 190}))).mount(&line).await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    let admin = srv.paired("小華", Role::Admin).await;
    let (id, sender) = line_draft(&srv, &admin).await; // 已設 access token（TOKEN）
    admin.request(Method::PUT, "/v1/secrets/line_channel_secret", Some(json!({"value": "SECRET-VALUE-XYZ"}))).await.unwrap();
    admin.request(Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap(); // 沒有免費 token → 等待中
    let day = chrono::Utc::now().format("%Y-%m-%d").to_string();
    aiterm_intake_core::line_store::usage_add(&srv.state().pools.intake, "default", &day, &sender, "push", 2, 2).await.unwrap();

    let raw = admin.request(Method::GET, "/v1/status", None).await.unwrap();
    let text = raw.to_string();
    assert!(!text.contains("SECRET-VALUE-XYZ") && !text.contains("TOKEN\""), "憑證不外傳：{text}");
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!((status["usage"]["pct"].as_u64(), status["usage"]["warn"].as_bool(), status["usage"]["stop_group_push"].as_bool()), (Some(95), Some(true), Some(true)));
    assert_eq!(status["outbox"][0]["item_id"], id.as_str());
    assert_eq!(status["outbox"][0]["state"], "waiting");
    assert_eq!(status["top_chats"][0]["chat"], sender.as_str());
    assert_eq!(status["top_chats"][0]["push"], 2);
}

#[tokio::test]
async fn sending_again_an_item_that_needs_staff_pushes_it_right_away() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    let mut g = aiterm_intake_core::config::load_global(&srv.state().pools.intake).await;
    g.line_push_after_secs = 0;
    g.line_group_push_max_members = 0; // 群組不 push → 第一次寄出會轉人員處理
    aiterm_intake_core::config::save_global(&srv.state().pools.intake, &g).await.unwrap();
    let admin = srv.paired("小華", Role::Admin).await;
    let (id, _) = group_draft(&srv, &admin).await;
    admin.request(Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap();
    assert_eq!(status_of(&admin, &id).await, "draft");
    assert_eq!(aiterm_intake_core::line_store::outbox_get(&srv.state().pools.intake, &id).await.unwrap().unwrap().state, "needs_staff");
    admin.request(Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap();
    assert_eq!(status_of(&admin, &id).await, "done");
    assert!(aiterm_intake_core::line_store::outbox_get(&srv.state().pools.intake, &id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_forced_send_pushes_a_waiting_reply_but_a_normal_send_never_does() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    let admin = srv.paired("小華", Role::Admin).await;
    let (id, _) = line_draft(&srv, &admin).await;
    admin.request(Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap();
    // 一般寄出（含明說 force=false）不可變成 push：維持等待。
    admin.request(Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap();
    admin.request(Method::POST, &format!("/v1/items/{id}/reply?force=false"), None).await.unwrap();
    assert_eq!(status_of(&admin, &id).await, "draft");
    assert_eq!(aiterm_intake_core::line_store::outbox_get(&srv.state().pools.intake, &id).await.unwrap().unwrap().state, "waiting");
    assert!(line.received_requests().await.unwrap().is_empty());
    // 人員強制：立刻 push 並完成。
    admin.request(Method::POST, &format!("/v1/items/{id}/reply?force=true"), None).await.unwrap();
    assert_eq!(status_of(&admin, &id).await, "done");
    assert!(aiterm_intake_core::line_store::outbox_get(&srv.state().pools.intake, &id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_forced_send_without_an_outbox_row_just_waits_like_a_normal_send() {
    let line = wiremock::MockServer::start().await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    let admin = srv.paired("小華", Role::Admin).await;
    let (id, _) = line_draft(&srv, &admin).await;
    admin.request(Method::POST, &format!("/v1/items/{id}/reply?force=true"), None).await.unwrap();
    assert!(line.received_requests().await.unwrap().is_empty());
    assert_eq!(aiterm_intake_core::line_store::outbox_get(&srv.state().pools.intake, &id).await.unwrap().unwrap().state, "waiting");
}

async fn group_draft(srv: &TestServer, admin: &aiterm_intake_client::api::Api) -> (String, String) {
    use aiterm_intake_core::rules::Level;
    use aiterm_intake_core::store::{self, NewItem};
    let pid = srv.project("甲").await;
    let sender = format!("line:{}", GROUP.to_lowercase());
    let item = store::insert_item(&srv.state().pools.intake, NewItem { project_id: &pid, id: None, source: "line", sender: &sender, level: Level::External, subject: "問題", body: "內容", message_id: "m-g2", status: store::DRAFT }).await.unwrap().unwrap();
    admin.request(Method::PUT, "/v1/secrets/line_channel_access_token", Some(json!({"value":"TOKEN"}))).await.unwrap();
    admin.request(Method::PUT, &format!("/v1/items/{}/draft", item.id), Some(json!({"draft":"答案"}))).await.unwrap();
    (item.id, sender)
}

#[tokio::test]
async fn a_quiet_chitchat_message_in_a_group_never_becomes_an_auto_opened_item_unless_the_switch_is_off() {
    let (srv, admin, pid, port) = line_server(&[GROUP]).await;
    let body = group_text(GROUP, "m1", "謝謝", false, 600);
    assert_eq!(post_hook(port, &body, Some(&sign(&body))).await, 200);
    assert!(!channels::tick_once(srv.state()).await, "閒聊不當作開題候選");
    assert!(items(&admin, &pid).await.is_empty());
    // 關閉過濾後，同樣的閒聊會被當成新問題（沒設 AI 時寧可多開）。
    let mut g = aiterm_intake_core::config::load_global(&srv.state().pools.intake).await;
    g.line_skip_chitchat = false;
    aiterm_intake_core::config::save_global(&srv.state().pools.intake, &g).await.unwrap();
    let body = group_text(GROUP, "m2", "好的", false, 600);
    assert_eq!(post_hook(port, &body, Some(&sign(&body))).await, 200);
    // server 一啟動就有背景的定時掃描；慢的機器上它可能晚一點才跑，剛好先把這則開成題目，
    // 這裡的 tick 就會回「沒有新題」。要驗的是題目有開出來，不是誰開的。
    channels::tick_once(srv.state()).await;
    assert_eq!(items(&admin, &pid).await.len(), 1);
}

// ───────── 多頻道（多個官方帳號） ─────────

const SECRET2: &str = "s3cret-acme";

fn sign_with(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

async fn post_to(port: u16, path: &str, body: &str, sig: Option<&str>) -> u16 {
    let mut req = reqwest::Client::new().post(format!("http://127.0.0.1:{port}{path}")).body(body.to_string());
    if let Some(s) = sig {
        req = req.header("x-line-signature", s);
    }
    req.send().await.unwrap().status().as_u16()
}

async fn put_secret(admin: &aiterm_intake_client::api::Api, id: &str, value: &str) {
    admin.request(Method::PUT, &format!("/v1/secrets/{id}"), Some(json!({ "value": value }))).await.unwrap();
}

async fn set_project(admin: &aiterm_intake_client::api::Api, pid: &str, port: u16, channel: &str, group: &str) {
    let cfg = Config { line_enabled: true, line_port: port, line_channel: channel.into(), ..Config::default() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    let s = json!({"address": format!("line:{group}"), "level": "external", "skip_auth": false, "label": "客服群"});
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/senders"), Some(s)).await.unwrap();
}

/// 兩個頻道：default（專案甲、GROUP、SECRET）與 acme（專案乙、GROUP2、SECRET2）。
async fn two_channel_server() -> (TestServer, aiterm_intake_client::api::Api, String, String, u16) {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let (a, b) = (srv.project("甲").await, srv.project("乙").await);
    let port = free_port();
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id": "acme", "name": "ACME 客服"}))).await.unwrap();
    put_secret(&admin, "line_channel_secret", SECRET).await;
    put_secret(&admin, "line_channel_secret:acme", SECRET2).await;
    set_project(&admin, &a, port, "", GROUP).await;
    set_project(&admin, &b, port, "acme", GROUP2).await;
    (srv, admin, a, b, port)
}

#[tokio::test]
async fn two_channels_each_verify_with_their_own_secret_and_route_to_their_own_project() {
    let (_srv, admin, a, b, port) = two_channel_server().await;
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], true);

    let to_default = group_text(GROUP, "d1", "@bot 甲的問題", true, 0);
    let to_acme = group_text(GROUP2, "a1", "@bot 乙的問題", true, 0);
    // 簽章用錯頻道的 secret → 401。
    assert_eq!(post_to(port, "/line/webhook", &to_default, Some(&sign_with(SECRET2, &to_default))).await, 401);
    assert_eq!(post_to(port, "/line/webhook/acme", &to_acme, Some(&sign_with(SECRET, &to_acme))).await, 401);
    assert_eq!(post_to(port, "/line/webhook/acme", &to_acme, None).await, 401);
    // 各用各的 secret → 各進各的專案。
    assert_eq!(post_to(port, "/line/webhook", &to_default, Some(&sign_with(SECRET, &to_default))).await, 200);
    assert_eq!(post_to(port, "/line/webhook/acme", &to_acme, Some(&sign_with(SECRET2, &to_acme))).await, 200);
    let (la, lb) = (items(&admin, &a).await, items(&admin, &b).await);
    assert_eq!((la.len(), lb.len()), (1, 1));
    assert!(la[0].body.contains("甲的問題") && lb[0].body.contains("乙的問題"));
    // 乙的群組丟到 default 頻道：default 的候選專案只有甲，白名單沒有它 → 不開題。
    let cross = group_text(GROUP2, "x1", "@bot 走錯路", true, 0);
    assert_eq!(post_to(port, "/line/webhook", &cross, Some(&sign_with(SECRET, &cross))).await, 200);
    assert_eq!((items(&admin, &a).await.len(), items(&admin, &b).await.len()), (1, 1));
    // 不存在的頻道 → 404。
    assert_eq!(post_to(port, "/line/webhook/ghost", &cross, Some(&sign_with(SECRET, &cross))).await, 404);
}

#[tokio::test]
async fn replies_go_out_with_the_token_of_the_channel_the_project_is_bound_to() {
    use aiterm_intake_core::rules::Level;
    use aiterm_intake_core::store::{self, NewItem};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).and(header("authorization", "Bearer TOKEN-DEF")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).and(header("authorization", "Bearer TOKEN-ACME")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    let (srv, admin, a, b, _port) = two_channel_server().await;
    *srv.state().line_api_base.lock() = line.uri();
    let mut g = aiterm_intake_core::config::load_global(&srv.state().pools.intake).await;
    g.line_push_after_secs = 0;
    aiterm_intake_core::config::save_global(&srv.state().pools.intake, &g).await.unwrap();
    put_secret(&admin, "line_channel_access_token", "TOKEN-DEF").await;
    put_secret(&admin, "line_channel_access_token:acme", "TOKEN-ACME").await;
    for (pid, sender, mid) in [(&a, "line:u0123456789abcdef0123456789abcdef", "m-a"), (&b, "line:u1123456789abcdef0123456789abcdef", "m-b")] {
        let item = store::insert_item(&srv.state().pools.intake, NewItem { project_id: pid, id: None, source: "line", sender, level: Level::External, subject: "問題", body: "內容", message_id: mid, status: store::DRAFT }).await.unwrap().unwrap();
        admin.request(Method::PUT, &format!("/v1/items/{}/draft", item.id), Some(json!({"draft":"答案"}))).await.unwrap();
        admin.request(Method::POST, &format!("/v1/items/{}/reply", item.id), None).await.unwrap();
        assert_eq!(status_of(&admin, &item.id).await, "done");
    }
}

#[tokio::test]
async fn the_tick_flushes_each_channels_waiting_reply_with_that_channels_token() {
    use aiterm_intake_core::rules::Level;
    use aiterm_intake_core::store::{self, NewItem};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).and(header("authorization", "Bearer TOKEN-ACME")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&line).await;
    let (srv, admin, _a, b, _port) = two_channel_server().await;
    *srv.state().line_api_base.lock() = line.uri();
    put_secret(&admin, "line_channel_access_token", "TOKEN-DEF").await;
    put_secret(&admin, "line_channel_access_token:acme", "TOKEN-ACME").await;
    let sender = "line:u1123456789abcdef0123456789abcdef";
    let item = store::insert_item(&srv.state().pools.intake, NewItem { project_id: &b, id: None, source: "line", sender, level: Level::External, subject: "問題", body: "內容", message_id: "m-b", status: store::DRAFT }).await.unwrap().unwrap();
    admin.request(Method::PUT, &format!("/v1/items/{}/draft", item.id), Some(json!({"draft":"答案"}))).await.unwrap();
    admin.request(Method::POST, &format!("/v1/items/{}/reply", item.id), None).await.unwrap();
    assert_eq!(status_of(&admin, &item.id).await, "draft", "沒有免費 token → 排隊");
    let pool = &srv.state().pools.intake;
    assert!(aiterm_intake_core::line_store::outbox_waiting(pool, "acme").await.unwrap().len() == 1);
    assert!(aiterm_intake_core::line_store::outbox_waiting(pool, "default").await.unwrap().is_empty(), "排在 acme 的 outbox，不是 default");
    aiterm_intake_core::line_store::put_token(pool, "acme", sender, "rt-acme", chrono::Utc::now().timestamp()).await.unwrap();
    channels::tick_once(srv.state()).await;
    assert_eq!(status_of(&admin, &item.id).await, "done");
}

#[tokio::test]
async fn a_reply_for_a_channel_without_a_token_fails_with_the_usual_message() {
    use aiterm_intake_core::rules::Level;
    use aiterm_intake_core::store::{self, NewItem};
    let (srv, admin, _a, b, _port) = two_channel_server().await;
    put_secret(&admin, "line_channel_access_token", "TOKEN-DEF").await; // 只有 default 有 token
    let item = store::insert_item(&srv.state().pools.intake, NewItem { project_id: &b, id: None, source: "line", sender: "line:u1123456789abcdef0123456789abcdef", level: Level::External, subject: "問題", body: "內容", message_id: "m-b", status: store::DRAFT }).await.unwrap().unwrap();
    admin.request(Method::PUT, &format!("/v1/items/{}/draft", item.id), Some(json!({"draft":"答案"}))).await.unwrap();
    let err = admin.request(Method::POST, &format!("/v1/items/{}/reply", item.id), None).await.unwrap_err();
    assert!(format!("{err:?}").contains("尚未設定 LINE 的 Channel access token"), "{err:?}");
}

#[tokio::test]
async fn a_disabled_channel_answers_404_and_enabling_it_again_restores_it() {
    let (_srv, admin, _a, b, port) = two_channel_server().await;
    let body = group_text(GROUP2, "a1", "@bot 乙", true, 0);
    let sig = sign_with(SECRET2, &body);
    assert_eq!(post_to(port, "/line/webhook/acme", &body, Some(&sig)).await, 200);
    admin.request(Method::PATCH, "/v1/line/channels/acme", Some(json!({"enabled": false}))).await.unwrap();
    assert_eq!(post_to(port, "/line/webhook/acme", &body, Some(&sig)).await, 404, "停用＝不存在，不洩漏差別");
    // default 仍然正常。
    let d = group_text(GROUP, "d1", "@bot 甲", true, 0);
    assert_eq!(post_to(port, "/line/webhook", &d, Some(&sign_with(SECRET, &d))).await, 200);
    admin.request(Method::PATCH, "/v1/line/channels/acme", Some(json!({"enabled": true}))).await.unwrap();
    assert_eq!(post_to(port, "/line/webhook/acme", &body, Some(&sig)).await, 200);
    let _ = b;
}

#[tokio::test]
async fn a_project_alone_on_a_secretless_channel_does_not_start_the_webhook() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("乙").await;
    let port = free_port();
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id": "acme", "name": "ACME"}))).await.unwrap();
    put_secret(&admin, "line_channel_secret", SECRET).await; // 只有 default 有 secret，但專案接的是 acme
    set_project(&admin, &pid, port, "acme", GROUP2).await;
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], false);
    put_secret(&admin, "line_channel_secret:acme", SECRET2).await;
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], true);
}

/// 這台機器上桌面版已經占住埠：server 的狀態要說出「綁不上」、占用者是桌面版、該怎麼處理，而不是只在 log 裡寫一行。
#[tokio::test]
async fn a_port_held_by_the_desktop_app_is_reported_in_the_status_with_advice() {
    use aiterm_intake_core::port_diag::{ping_router, Kind};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, ping_router(Kind::Desktop)).await.unwrap() });

    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("範例科技").await;
    admin.request(Method::PUT, "/v1/secrets/line_channel_secret", Some(json!({"value": SECRET}))).await.unwrap();
    let cfg = Config { line_enabled: true, line_port: port, ..Config::default() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();

    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], false);
    let msg = status["line_bind_error"].as_str().expect("綁不上要有說明");
    assert!(msg.contains(&port.to_string()) && msg.contains("桌面版") && msg.contains("連線到 server"), "{msg}");

    // 換到空的埠重新儲存後，錯誤要清掉、監聽恢復。
    let cfg = Config { line_enabled: true, line_port: free_port(), ..Config::default() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], true);
    assert!(status["line_bind_error"].is_null(), "{status}");
}

/// 回覆圖片由 LINE webhook 的同一個埠提供：對的代碼拿得到圖，猜的、刪題後的都是 404；webhook 照常運作。
#[tokio::test]
async fn reply_pictures_are_served_on_the_webhook_port_until_the_item_is_deleted() {
    let (srv, admin, _pid, port) = line_server(&[GROUP]).await;
    let (id, _) = line_draft(&srv, &admin).await;
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(9, 9, image::Rgb([1, 2, 3])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let f = aiterm_intake_core::line_public::publish(&srv.state().pools.intake, &srv.state().data_dir.join("attachments"), &id, "f", png.into_inner(), chrono::Utc::now().timestamp(), 600).await.unwrap();
    let get = |t: String| async move { reqwest::get(format!("http://127.0.0.1:{port}/line/files/{t}/preview")).await.unwrap() };
    assert_eq!(post_hook(port, "{}", None).await, 401, "webhook 還在，而且先等監聽起來");
    let r = get(f.token.clone()).await;
    assert_eq!((r.status().as_u16(), r.headers()["content-type"].to_str().unwrap()), (200, "image/jpeg"));
    assert_eq!(get("A".repeat(43)).await.status().as_u16(), 404);
    admin.request(reqwest::Method::DELETE, &format!("/v1/items/{id}"), None).await.unwrap();
    assert_eq!(get(f.token).await.status().as_u16(), 404, "題目刪除後網址立即失效");
}

/// LINE 後台登記的網址不是我們的路徑時，測試與寄送都要說明原因，草稿保留、什麼都不送。
#[tokio::test]
async fn a_picture_reply_without_a_usable_public_address_says_why_and_sends_nothing() {
    let (srv, admin, _pid, _port) = line_server(&[GROUP]).await;
    let line = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/channel/webhook/endpoint")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"endpoint":"https://x.example/other","active":true}))).mount(&line).await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&line).await;
    *srv.state().line_api_base.lock() = line.uri();
    put_secret(&admin, "line_channel_access_token", "tok").await;
    let (ok, why) = admin.line_image_test("default").await.unwrap();
    assert!(!ok && why.contains("不是 AITerm 的路徑"), "{why}");
    let (id, _) = line_draft(&srv, &admin).await;
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(9, 9, image::Rgb([1, 2, 3])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    aiterm_intake_core::reply_files::add_staff(&srv.state().pools.intake, &srv.state().data_dir.join("attachments"), &id, "a.png", &png.into_inner()).await.unwrap();
    let e = admin.request(reqwest::Method::POST, &format!("/v1/items/{id}/reply"), None).await.unwrap_err().to_string();
    assert!(e.contains("不是 AITerm 的路徑"), "{e}");
    assert_eq!(status_of(&admin, &id).await, "draft");
}

/// 存設定、存祕密都會重新載入監聽：舊的還沒放掉埠就去綁，或兩次重新載入互搶，都會讓 webhook 停掉。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reloading_repeatedly_or_at_the_same_time_always_leaves_the_webhook_and_the_form_listening() {
    let (srv, admin, pid, port) = line_server(&[GROUP]).await;
    let web_port = free_port();
    let cfg = Config { line_enabled: true, line_port: port, web_mode: aiterm_intake_core::config::WebMode::Local, web_port, ..Config::default() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    for round in 0..60 {
        let at_once = if round % 2 == 0 { 1 } else { 4 };
        let tasks: Vec<_> = (0..at_once)
            .map(|_| {
                let st = srv.state().clone();
                tokio::spawn(async move { channels::reload(&st).await })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        let st = srv.state();
        assert_eq!(channels::line_bind_error(st), None, "第 {round} 輪（同時 {at_once} 次）");
        assert!(channels::line_listening(st) && channels::web_listening(st), "第 {round} 輪（同時 {at_once} 次）");
        for p in [port, web_port] {
            assert!(tokio::net::TcpStream::connect(("127.0.0.1", p)).await.is_ok(), "第 {round} 輪（同時 {at_once} 次）：埠 {p} 沒在聽");
        }
    }
}
