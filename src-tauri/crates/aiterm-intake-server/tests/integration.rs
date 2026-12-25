//! Server 的訊息平台：管理權限、系統 API、Telegram 的完整一輪、Email 對話與入站監聽。
use aiterm_intake_client::ClientError;
use aiterm_intake_core::api::Role;
use aiterm_intake_server::testkit::{free_port, TestServer};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "123:ABC";

struct Rig {
    srv: TestServer,
    admin: aiterm_intake_client::api::Api,
    http: reqwest::Client,
}

async fn rig() -> Rig {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    Rig { srv, admin, http: reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap() }
}

impl Rig {
    async fn op(&self, body: Value) -> Value {
        self.admin.request(Method::POST, "/v1/admin/integrations", Some(body)).await.unwrap()
    }
    /// 以整合系統的金鑰呼叫。
    async fn api(&self, m: Method, p: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("https://{}{p}", self.srv.addr())).bearer_auth(key);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let r = r.send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or_default())
    }
    async fn system(&self, extra: Value) -> String {
        let mut cfg = json!({"notify": true, "ask": true, "converse": true, "channels": ["telegram", "email", "line", "teams"], "targets": ["person:*"], "command": "/deploy", "line_monthly_cap": 10});
        for (k, v) in extra.as_object().unwrap() {
            cfg[k] = v.clone();
        }
        self.op(json!({"op": "system_add", "name": "發布平台", "config": cfg})).await["key"].as_str().unwrap().to_string()
    }
    async fn person(&self) -> String {
        self.op(json!({"op": "person_save", "id": null, "display_name": "甲", "external_ref": "alice", "preferred": ""})).await["person"]["id"].as_str().unwrap().to_string()
    }
    async fn events(&self, key: &str, n: usize) -> Vec<Value> {
        for _ in 0..200 {
            let (_, v) = self.api(Method::GET, "/v1/integrations/events?after=0", key, None).await;
            let e = v["events"].as_array().unwrap().clone();
            if e.len() >= n {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("等不到 {n} 個事件");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_admins_manage_and_a_system_key_opens_nothing_else() {
    let r = rig().await;
    let member = r.srv.paired("小明", Role::Member).await;
    assert!(matches!(member.request(Method::POST, "/v1/admin/integrations", Some(json!({"op": "overview"}))).await, Err(ClientError::Forbidden)));
    let key = r.system(json!({})).await;
    assert_eq!(r.api(Method::GET, "/v1/integrations/events", &key, None).await.0, 200);
    for p in ["/v1/me", "/v1/projects", "/v1/mcp-servers"] {
        assert_eq!(r.api(Method::GET, p, &key, None).await.0, 401, "{p}");
    }
    assert_eq!(r.api(Method::POST, "/v1/admin/integrations", &key, Some(json!({"op": "overview"}))).await.0, 401);
    assert_eq!(r.api(Method::GET, "/v1/integrations/events", "aitk_x", None).await.0, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_link_then_question_then_answer_then_conversation_without_any_project() {
    let r = rig().await;
    let tg = MockServer::start().await;
    *r.srv.state().telegram_api_base.lock() = tg.uri();
    let key = r.system(json!({})).await;
    let pid = r.person().await;
    let code = r.op(json!({"op": "person_code", "id": pid})).await["code"].as_str().unwrap().to_string();
    Mock::given(path(format!("/bot{TOKEN}/sendMessage"))).respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {"message_id": 900}}))).mount(&tg).await;
    for m in ["answerCallbackQuery", "editMessageText"] {
        Mock::given(path(format!("/bot{TOKEN}/{m}"))).respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true}))).mount(&tg).await;
    }
    let up = |list: Value| ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": list}));
    let get = || Mock::given(method("GET")).and(path(format!("/bot{TOKEN}/getUpdates")));
    let msg = |id: i64, text: &str| json!({"update_id": id, "message": {"message_id": id, "chat": {"id": 55, "type": "private"}, "from": {"id": 55, "first_name": "甲"}, "text": text}});
    get().respond_with(up(json!([msg(1, &code)]))).up_to_n_times(1).with_priority(1).mount(&tg).await;
    get().respond_with(up(json!([]))).with_priority(9).mount(&tg).await;
    r.admin.request(Method::PUT, "/v1/secrets/telegram_bot_token", Some(json!({"value": TOKEN}))).await.unwrap();
    for _ in 0..200 {
        if r.op(json!({"op": "overview"})).await["people"][0]["bindings"].as_array().unwrap().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ask = json!({"to": "person:alice", "answerers": ["person:alice"], "text": "核准嗎", "options": [{"id": "yes", "label": "核准"}], "expires_in": 3600, "idempotency_key": "1"});
    let (s, q) = r.api(Method::POST, "/v1/integrations/questions", &key, Some(ask)).await;
    assert_eq!(s, 200, "{q}");
    let mut button = None;
    for _ in 0..200 {
        button = tg.received_requests().await.unwrap().iter().filter(|x| x.url.path().ends_with("sendMessage")).find_map(|x| serde_json::from_slice::<Value>(&x.body).unwrap()["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str().map(String::from));
        if button.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let cb = json!({"update_id": 2, "callback_query": {"id": "c1", "data": button.unwrap(), "from": {"id": 55}, "message": {"message_id": 900, "chat": {"id": 55}}}});
    get().respond_with(up(json!([cb, msg(3, "/deploy 訂單")]))).up_to_n_times(1).with_priority(1).mount(&tg).await;
    let e = r.events(&key, 2).await;
    assert_eq!((e[0]["type"].as_str(), e[0]["data"]["option"].as_str(), e[0]["data"]["person"]["external_ref"].as_str()), (Some("question.answered"), Some("yes"), Some("alice")));
    assert_eq!((e[1]["type"].as_str(), e[1]["data"]["text"].as_str()), (Some("conversation.started"), Some("訂單")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_webhook_port_opens_for_the_platform_alone_and_closes_again() {
    let r = rig().await;
    let port = free_port();
    let mut g = aiterm_intake_core::config::load_global(&r.srv.state().pools.intake).await;
    g.line_port = port;
    aiterm_intake_core::config::save_global(&r.srv.state().pools.intake, &g).await.unwrap();
    let sec = r.srv.state().secrets.clone();
    use aiterm_intake_core::host::Secrets;
    sec.set(aiterm_intake_core::line_server::LINE_SECRET_ID, "s").unwrap();
    let up = || async { reqwest::get(format!("http://127.0.0.1:{port}/i/q/none")).await.map(|x| x.status().as_u16()).ok() };
    assert_eq!(up().await, None);
    r.system(json!({"channels": ["line"]})).await;
    let mut got = up().await;
    for _ in 0..50 {
        if got.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        got = up().await;
    }
    assert_eq!(got, Some(404), "確認頁也在這個埠（這個連結不存在）");
    let id = r.op(json!({"op": "overview"})).await["systems"][0]["id"].as_str().unwrap().to_string();
    r.op(json!({"op": "system_remove", "id": id})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(up().await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_email_only_setup_opens_the_port_for_the_confirmation_pages() {
    let r = rig().await;
    let port = free_port();
    let mut g = aiterm_intake_core::config::load_global(&r.srv.state().pools.intake).await;
    g.line_port = port;
    aiterm_intake_core::config::save_global(&r.srv.state().pools.intake, &g).await.unwrap();
    r.system(json!({"channels": ["email"]})).await;
    let up = || async { reqwest::get(format!("http://127.0.0.1:{port}/i/q/none")).await.map(|x| x.status().as_u16()).ok() };
    assert_eq!(up().await, None, "還沒設公開網址");
    let mut set = r.op(json!({"op": "overview"})).await["settings"].clone();
    set["public_url"] = json!("https://desk.example.com");
    r.op(json!({"op": "settings_save", "settings": set})).await;
    for _ in 0..50 {
        if up().await == Some(404) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("公開頁面的埠沒有打開");
}
