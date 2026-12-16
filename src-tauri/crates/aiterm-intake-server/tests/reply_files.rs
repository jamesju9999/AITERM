//! 回覆附件 API：誰在什麼狀態能加、刪，代領者交回的檔案一律不可信，以及真的寄出。
use aiterm_intake_client::api::Api;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::reply_files::{ReplyFile, View};
use aiterm_intake_core::rules::Level;
use aiterm_intake_core::store::{self, IntakeItem, NewItem};
use aiterm_intake_core::teams_source::ConvRef;
use aiterm_intake_server::testkit::TestServer;
use base64::Engine;
use reqwest::Method;
use serde_json::{json, Value};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}
async fn add(srv: &TestServer, pid: &str, id: &str, source: &str, status: &str) -> IntakeItem {
    store::insert_item(&srv.state().pools.intake, NewItem { project_id: pid, id: Some(id), source, sender: "teams:a", level: Level::Internal, subject: "s", body: "b", message_id: id, status }).await.unwrap().unwrap()
}
async fn conv(srv: &TestServer, id: &str, channel: bool, url: &str) {
    let c = ConvRef { service_url: url.into(), conversation_id: "c1".into(), channel_id: channel.then(|| "19:c".into()), reply_chain_id: None, activity_id: "m".into(), tenant: "t".into(), team_group_id: channel.then(|| "grp".into()) };
    aiterm_intake_core::teams_store::put_conv(&srv.state().pools.intake, id, &c).await.unwrap();
}
async fn post(api: &Api, id: &str, body: Value) -> Result<Value, String> {
    api.request(Method::POST, &format!("/v1/items/{id}/reply-files"), Some(body)).await.map_err(|e| e.to_string())
}
async fn view(api: &Api, id: &str) -> View {
    api.get(&format!("/v1/items/{id}/reply-files")).await.unwrap()
}

#[tokio::test]
async fn staff_can_add_preview_and_remove_files_on_a_teams_draft() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let m = srv.paired("小明", Role::Member).await;
    add(&srv, &pid, "d", "teams", store::DRAFT).await;
    conv(&srv, "d", true, "https://x/").await;
    let img: ReplyFile = serde_json::from_value(post(&m, "d", json!({"name":"圖.png","data_b64":b64(PNG)})).await.unwrap()).unwrap();
    post(&m, "d", json!({"name":"a.csv","data_b64":b64(b"a,b")})).await.unwrap();
    let v = view(&m, "d").await;
    assert!(v.supported && !v.personal && v.files.len() == 2);
    let url: String = m.get(&format!("/v1/reply-files/{}/data", img.id)).await.unwrap();
    assert!(url.starts_with("data:image/png;base64,"));
    m.request(Method::DELETE, &format!("/v1/reply-files/{}", img.id), None).await.unwrap();
    assert_eq!(view(&m, "d").await.files.len(), 1);
    assert!(m.request(Method::DELETE, &format!("/v1/reply-files/{}", img.id), None).await.is_err());
}

#[tokio::test]
async fn a_file_just_under_twenty_megabytes_gets_through_and_one_over_is_refused() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let m = srv.paired("小明", Role::Member).await;
    add(&srv, &pid, "d", "teams", store::DRAFT).await;
    conv(&srv, "d", true, "https://x/").await;
    let max = aiterm_intake_core::attach::MAX_BYTES;
    post(&m, "d", json!({"name":"a.bin","data_b64":b64(&vec![0u8; max])})).await.unwrap();
    assert!(post(&m, "d", json!({"name":"b.bin","data_b64":b64(&vec![0u8; max + 1])})).await.is_err());
}

#[tokio::test]
async fn other_channels_other_states_and_personal_files_are_refused() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let m = srv.paired("小明", Role::Member).await;
    let body = json!({"name":"a.csv","data_b64":b64(b"a")});
    add(&srv, &pid, "line", "email", store::DRAFT).await;
    assert!(post(&m, "line", body.clone()).await.unwrap_err().contains("這個管道"));
    assert!(!view(&m, "line").await.supported);
    add(&srv, &pid, "done", "teams", store::DONE).await;
    assert!(post(&m, "done", body.clone()).await.unwrap_err().contains("草稿"));
    add(&srv, &pid, "p", "teams", store::DRAFT).await;
    conv(&srv, "p", false, "https://x/").await;
    assert!(view(&m, "p").await.personal);
    assert!(post(&m, "p", body).await.unwrap_err().contains("只能附圖片"));
    post(&m, "p", json!({"name":"a.png","data_b64":b64(PNG)})).await.unwrap();
    assert!(post(&m, "nope", json!({"name":"a","data_b64":""})).await.is_err());
}

#[tokio::test]
async fn only_the_claimer_can_hand_in_ai_files_and_they_are_never_trusted() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let (a, b) = (srv.paired("小明", Role::Member).await, srv.paired("小華", Role::Member).await);
    add(&srv, &pid, "q", "teams", store::QUEUED).await;
    let ai = json!({"name":"r.csv","data_b64":b64(b"a"),"origin":"ai"});
    assert!(post(&a, "q", ai.clone()).await.is_err(), "還沒領");
    a.request(Method::POST, "/v1/items/q/claim", None).await.unwrap();
    assert!(post(&b, "q", ai.clone()).await.unwrap_err().contains("不是你領取"));
    post(&a, "q", ai).await.unwrap();
    post(&a, "q", json!({"name":".env","origin":"ai","rejected":"機密"})).await.unwrap();
    let f = view(&a, "q").await.files;
    assert_eq!(f.iter().map(|x| (x.trusted, x.rejected.is_some())).collect::<Vec<_>>(), vec![(false, false), (false, true)]);
    // 放回去再被別人領走：上一輪的提議清掉。
    a.request(Method::POST, "/v1/items/q/release", None).await.unwrap();
    b.request(Method::POST, "/v1/items/q/claim", None).await.unwrap();
    assert!(view(&b, "q").await.files.is_empty());
}

/// 按寄出的人中途斷線：server 仍要把這次寄送做完並記下來，否則下次再按會重複送給對方。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_hangs_up_does_not_leave_the_send_half_done() {
    use wiremock::matchers::{method, path_regex};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let srv = TestServer::start().await;
    let ms = MockServer::start().await;
    *srv.state().teams_login_base.lock() = ms.uri();
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("甲").await;
    admin.teams_set_credentials(&aiterm_intake_core::teams_server::Credentials { app_id: "app".into(), tenant_id: "tid".into(), secret: "s".into(), public_url: String::new() }).await.unwrap();
    Mock::given(method("POST")).and(path_regex("/oauth2/")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"expires_in":3600,"access_token":"T"}))).mount(&ms).await;
    Mock::given(method("POST")).and(path_regex("/v3/conversations/")).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"1"})).set_delay(std::time::Duration::from_millis(1200))).expect(1).mount(&ms).await;
    add(&srv, &pid, "d", "teams", store::DRAFT).await;
    conv(&srv, "d", false, &ms.uri()).await;
    store::update_draft(&srv.state().pools.intake, "d", "好").await.unwrap();
    let hung_up = admin.request_within(std::time::Duration::from_millis(400), Method::POST, "/v1/items/d/reply", None).await;
    assert!(hung_up.is_err(), "這個測試要真的中途斷線");
    let mut status = String::new();
    for _ in 0..100 {
        status = store::get_item(&srv.state().pools.intake, "d").await.unwrap().unwrap().status;
        if status == store::DONE {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(status, store::DONE);
}

#[tokio::test]
async fn a_line_draft_takes_up_to_four_pictures_and_nothing_else() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let m = srv.paired("小明", Role::Member).await;
    add(&srv, &pid, "l", "line", store::DRAFT).await;
    let v = view(&m, "l").await;
    assert!(v.supported && v.images_only && !v.personal && v.max_files == 4);
    assert!(post(&m, "l", json!({"name":"a.pdf","data_b64":b64(b"%PDF")})).await.unwrap_err().contains("LINE 回覆只能附圖片"));
    for i in 0..4 {
        post(&m, "l", json!({"name":format!("{i}.png"),"data_b64":b64(PNG)})).await.unwrap();
    }
    assert!(post(&m, "l", json!({"name":"5.png","data_b64":b64(PNG)})).await.unwrap_err().contains("最多附 4"));
}
