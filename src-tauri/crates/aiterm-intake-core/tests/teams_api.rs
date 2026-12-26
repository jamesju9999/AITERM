//! Teams Connector 出站（wiremock）。路徑與錯誤碼的行為依官方文件推定，**待實機驗證**。
use aiterm_intake_core::teams_api::{HttpTeamsApi, Sleeper, TeamsApi, TeamsSendError};
use aiterm_intake_core::teams_auth::Clock;
use aiterm_intake_core::teams_source::ConvRef;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wiremock::matchers::{body_partial_json, body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "SECRET-do-not-leak-42";
const TOKEN: &str = "TOKEN-do-not-leak-77";
const T0: i64 = 1_800_000_000;

#[derive(Default)]
struct Rec(Mutex<Vec<Duration>>);
#[async_trait::async_trait]
impl Sleeper for Rec {
    async fn sleep(&self, d: Duration) {
        self.0.lock().unwrap().push(d);
    }
}

struct Fx {
    s: MockServer,
    sleeps: Arc<Rec>,
    now: Arc<AtomicI64>,
    api: HttpTeamsApi,
}

async fn fx() -> Fx {
    let s = MockServer::start().await;
    let sleeps = Arc::new(Rec::default());
    let now = Arc::new(AtomicI64::new(T0));
    let n = now.clone();
    let clock: Clock = Arc::new(move || n.load(Ordering::SeqCst));
    let api = HttpTeamsApi::new("app-1", "tid-1", SECRET).with_login_base(&s.uri()).with_clock(clock).with_sleeper(sleeps.clone());
    Fx { s, sleeps, now, api }
}

async fn mount_token(s: &MockServer, times: u64) {
    Mock::given(method("POST"))
        .and(path("/tid-1/oauth2/v2.0/token"))
        .and(body_string_contains("grant_type=client_credentials"))
        .and(body_string_contains("client_id=app-1"))
        .and(body_string_contains("scope=https%3A%2F%2Fapi.botframework.com%2F.default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"token_type":"Bearer","expires_in":3600,"access_token":TOKEN})))
        .expect(times)
        .mount(s)
        .await;
}

fn personal(s: &MockServer) -> ConvRef {
    ConvRef {
        service_url: format!("{}/amer/", s.uri()),
        conversation_id: "a:1xyz".into(),
        channel_id: None,
        reply_chain_id: None,
        activity_id: "act-1".into(),
        tenant: "tid-1".into(),
        team_group_id: None,
    }
}
fn channel(s: &MockServer) -> ConvRef {
    ConvRef {
        service_url: format!("{}/amer", s.uri()),
        conversation_id: "19:abc@thread.skype;messageid=111".into(),
        channel_id: Some("19:abc@thread.skype".into()),
        reply_chain_id: Some("111".into()),
        activity_id: "111".into(),
        tenant: "tid-1".into(),
        team_group_id: None,
    }
}
const P_PERSONAL: &str = "/amer/v3/conversations/a%3A1xyz/activities";
const P_CHAIN: &str = "/amer/v3/conversations/19%3Aabc%40thread.skype/replyChains/111";
const P_FALLBACK: &str = "/amer/v3/conversations/19%3Aabc%40thread.skype%3Bmessageid%3D111/activities/111";

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(201).set_body_json(serde_json::json!({"id":"new"}))
}

#[tokio::test]
async fn a_personal_reply_posts_markdown_to_the_conversation_with_the_bearer_token() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST"))
        .and(path(P_PERSONAL))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .and(body_partial_json(serde_json::json!({"type":"message","text":"**答案**","textFormat":"markdown"})))
        .respond_with(ok())
        .expect(1)
        .mount(&f.s)
        .await;
    f.api.send_reply(&personal(&f.s), "**答案**").await.unwrap();
}

#[tokio::test]
async fn the_token_is_cached_until_sixty_seconds_before_it_expires() {
    let f = fx().await;
    mount_token(&f.s, 2).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ok()).expect(3).mount(&f.s).await;
    let c = personal(&f.s);
    f.api.send_reply(&c, "1").await.unwrap();
    f.now.store(T0 + 3600 - 61, Ordering::SeqCst);
    f.api.send_reply(&c, "2").await.unwrap(); // 仍用快取
    f.now.store(T0 + 3600 - 59, Ordering::SeqCst);
    f.api.send_reply(&c, "3").await.unwrap(); // 提前更新
}

#[tokio::test]
async fn a_channel_reply_goes_to_the_reply_chain() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_CHAIN)).and(body_partial_json(serde_json::json!({"text":"hi"}))).respond_with(ok()).expect(1).mount(&f.s).await;
    Mock::given(method("POST")).and(path(P_FALLBACK)).respond_with(ok()).expect(0).mount(&f.s).await;
    f.api.send_reply(&channel(&f.s), "hi").await.unwrap();
}

#[tokio::test]
async fn a_reply_chain_400_or_404_falls_back_to_replying_to_the_activity() {
    for status in [400u16, 404] {
        let f = fx().await;
        mount_token(&f.s, 1).await;
        Mock::given(method("POST")).and(path(P_CHAIN)).respond_with(ResponseTemplate::new(status)).expect(1).mount(&f.s).await;
        Mock::given(method("POST")).and(path(P_FALLBACK)).and(body_partial_json(serde_json::json!({"text":"hi"}))).respond_with(ok()).expect(1).mount(&f.s).await;
        f.api.send_reply(&channel(&f.s), "hi").await.unwrap();
    }
}

#[tokio::test]
async fn a_channel_without_a_reply_chain_replies_to_the_activity_directly() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_FALLBACK)).respond_with(ok()).expect(1).mount(&f.s).await;
    let c = ConvRef { reply_chain_id: None, ..channel(&f.s) };
    f.api.send_reply(&c, "hi").await.unwrap();
}

#[tokio::test]
async fn a_429_waits_for_retry_after_capped_at_thirty_seconds() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "100")).up_to_n_times(1).mount(&f.s).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "2")).up_to_n_times(1).mount(&f.s).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ok()).expect(1).mount(&f.s).await;
    f.api.send_reply(&personal(&f.s), "x").await.unwrap();
    assert_eq!(*f.sleeps.0.lock().unwrap(), vec![Duration::from_secs(30), Duration::from_secs(2)]);
}

#[tokio::test]
async fn retries_give_up_after_three() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(429)).expect(4).mount(&f.s).await;
    let e = f.api.send_reply(&personal(&f.s), "x").await.unwrap_err();
    assert!(matches!(e, TeamsSendError::Http { status: 429, .. }), "{e:?}");
    assert_eq!(f.sleeps.0.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn server_errors_and_412_back_off_exponentially() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    for st in [503u16, 412, 502] {
        Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(st)).up_to_n_times(1).mount(&f.s).await;
    }
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ok()).expect(1).mount(&f.s).await;
    f.api.send_reply(&personal(&f.s), "x").await.unwrap();
    assert_eq!(*f.sleeps.0.lock().unwrap(), vec![Duration::from_millis(500), Duration::from_millis(1000), Duration::from_millis(2000)]);
}

#[tokio::test]
async fn a_413_is_too_large_and_is_not_retried() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(413)).expect(1).mount(&f.s).await;
    assert_eq!(f.api.send_reply(&personal(&f.s), "x").await.unwrap_err(), TeamsSendError::TooLarge);
}

#[tokio::test]
async fn a_403_means_the_bot_was_removed_or_blocked() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST"))
        .and(path(P_PERSONAL))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({"error":{"code":"ConversationBlockedByUser","message":"User blocked the conversation with the bot."}})))
        .expect(1)
        .mount(&f.s)
        .await;
    let e = f.api.send_reply(&personal(&f.s), "x").await.unwrap_err();
    assert!(matches!(&e, TeamsSendError::Blocked(d) if d.contains("ConversationBlockedByUser")), "{e:?}");
    assert!(e.to_string().contains("移除或封鎖"), "{e}");
}

#[tokio::test]
async fn a_401_clears_the_cached_token_and_retries_once() {
    let f = fx().await;
    mount_token(&f.s, 2).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(401)).up_to_n_times(1).mount(&f.s).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ok()).expect(1).mount(&f.s).await;
    f.api.send_reply(&personal(&f.s), "x").await.unwrap();

    let g = fx().await;
    mount_token(&g.s, 2).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(401)).expect(2).mount(&g.s).await;
    assert!(matches!(g.api.send_reply(&personal(&g.s), "x").await.unwrap_err(), TeamsSendError::Auth(_)));
}

#[tokio::test]
async fn long_text_is_sent_as_several_messages() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ok()).expect(3).mount(&f.s).await;
    f.api.send_reply(&personal(&f.s), &"字".repeat(50_000)).await.unwrap(); // 150 KB
}

#[tokio::test]
async fn test_credentials_fetches_a_token_and_reports_rejection_without_leaking_secrets() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    f.api.test_credentials().await.unwrap();

    let g = fx().await;
    Mock::given(method("POST"))
        .and(path("/tid-1/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({"error":"invalid_client","error_description":"AADSTS7000215: Invalid client secret provided."})))
        .mount(&g.s)
        .await;
    let e = g.api.test_credentials().await.unwrap_err();
    assert!(matches!(&e, TeamsSendError::Auth(d) if d.contains("invalid_client")), "{e:?}");
    assert!(!e.to_string().contains(SECRET));
    assert!(matches!(g.api.send_reply(&personal(&g.s), "x").await.unwrap_err(), TeamsSendError::Auth(_)));
}

#[tokio::test]
async fn no_error_message_contains_the_secret_or_the_token() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).respond_with(ResponseTemplate::new(400).set_body_string("bad")).mount(&f.s).await;
    let e = f.api.send_reply(&personal(&f.s), "x").await.unwrap_err();
    let msg = format!("{e} {e:?}");
    assert!(matches!(e, TeamsSendError::Http { status: 400, .. }));
    assert!(!msg.contains(SECRET) && !msg.contains(TOKEN), "{msg}");
}

#[tokio::test]
async fn channel_files_are_read_through_graph_with_a_separate_token_and_downloaded_via_the_share_id() {
    use aiterm_intake_core::teams_source::ChannelMsg;
    let f = fx().await;
    // Graph token：scope 不同，必須是獨立的一次取得。
    Mock::given(method("POST"))
        .and(path("/tid-1/oauth2/v2.0/token"))
        .and(body_string_contains("scope=https%3A%2F%2Fgraph.microsoft.com%2F.default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"expires_in":3600,"access_token":"GRAPH-TOKEN"})))
        .expect(1)
        .mount(&f.s)
        .await;
    let file_url = "https://contoso.sharepoint.com/sites/t/Shared%20Documents/Log_1.txt";
    Mock::given(method("GET"))
        .and(path("/v1.0/teams/grp-1/channels/19%3Ac%40thread.tacv2/messages/100"))
        .and(header("authorization", "Bearer GRAPH-TOKEN"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"attachments":[
            {"contentType":"reference","contentUrl":file_url,"name":"Log_1.txt"},
            {"contentType":"reference","contentUrl":"http://127.0.0.1/evil","name":"evil.txt"},
            {"contentType":"messageReference","name":"引用"}
        ]})))
        .expect(1)
        .mount(&f.s)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/v1.0/shares/{}/driveItem/content", aiterm_intake_core::teams_api::share_id(file_url))))
        .and(header("authorization", "Bearer GRAPH-TOKEN"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"log body".to_vec()))
        .expect(1)
        .mount(&f.s)
        .await;
    let api = f.api.with_graph_base(&f.s.uri());
    let m = ChannelMsg { group_id: "grp-1".into(), channel_id: "19:c@thread.tacv2".into(), root_id: "100".into(), reply_id: None, hinted: true, seen_types: vec![] };
    let got = api.channel_files(&m).await.unwrap();
    assert_eq!(got.files, vec![("Log_1.txt".to_string(), b"log body".to_vec())], "只下載 SharePoint 的 reference；http／IP 與其他類型略過");
    assert_eq!(got.failed, 0);
}

#[tokio::test]
async fn a_reply_is_read_from_the_replies_endpoint_and_graph_errors_name_the_missing_permission() {
    use aiterm_intake_core::teams_source::ChannelMsg;
    let f = fx().await;
    Mock::given(method("POST")).and(path("/tid-1/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"expires_in":3600,"access_token":"GRAPH-TOKEN"})))
        .mount(&f.s).await;
    Mock::given(method("GET")).and(path("/v1.0/teams/g/channels/c/messages/100/replies/200"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({"error":{"code":"Forbidden","message":"nope"}})))
        .expect(1).mount(&f.s).await;
    let api = f.api.with_graph_base(&f.s.uri());
    let m = ChannelMsg { group_id: "g".into(), channel_id: "c".into(), root_id: "100".into(), reply_id: Some("200".into()), hinted: true, seen_types: vec![] };
    let e = api.channel_files(&m).await.unwrap_err().to_string();
    assert!(e.contains("403") && e.contains("ChannelMessage.Read.All"), "{e}");
    assert!(!e.contains("GRAPH-TOKEN") && !e.contains(SECRET));
}

fn inline() -> aiterm_intake_core::inline_image::Inline {
    aiterm_intake_core::inline_image::Inline { mime: "image/png", data_url: "data:image/png;base64,AAAA".into(), transformed: false }
}

#[tokio::test]
async fn a_picture_is_posted_as_an_attachment_in_the_same_thread_with_the_same_fallback() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    let want = serde_json::json!({"type":"message","attachments":[{"contentType":"image/png","contentUrl":"data:image/png;base64,AAAA","name":"圖.png"}]});
    Mock::given(method("POST")).and(path(P_CHAIN)).respond_with(ResponseTemplate::new(404)).expect(1).mount(&f.s).await;
    Mock::given(method("POST")).and(path(P_FALLBACK)).and(body_partial_json(want.clone())).respond_with(ok()).expect(1).mount(&f.s).await;
    Mock::given(method("POST")).and(path(P_PERSONAL)).and(body_partial_json(want)).respond_with(ok()).expect(1).mount(&f.s).await;
    f.api.send_image(&channel(&f.s), "圖.png", &inline()).await.unwrap();
    f.api.send_image(&personal(&f.s), "圖.png", &inline()).await.unwrap();
}

async fn mount_graph_token(s: &MockServer, times: u64) {
    Mock::given(method("POST")).and(path("/tid-1/oauth2/v2.0/token")).and(body_string_contains("graph.microsoft.com"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"expires_in":3600,"access_token":"GRAPH-TOKEN"})))
        .expect(times).mount(s).await;
}

#[tokio::test]
async fn a_channel_file_is_put_into_the_channels_folder_and_its_link_comes_back() {
    let f = fx().await;
    mount_graph_token(&f.s, 1).await;
    Mock::given(method("GET")).and(path("/v1.0/teams/g-1/channels/19%3Ac%40thread.tacv2/filesFolder")).and(header("authorization", "Bearer GRAPH-TOKEN"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id":"FOLDER","parentReference":{"driveId":"b!D"}}))).expect(1).mount(&f.s).await;
    // 第一次 503：要重試。
    Mock::given(method("PUT")).and(path("/v1.0/drives/b%21D/items/FOLDER:/%E5%A0%B1%E8%A1%A8.csv:/content")).respond_with(ResponseTemplate::new(503)).up_to_n_times(1).expect(1).mount(&f.s).await;
    Mock::given(method("PUT")).and(path("/v1.0/drives/b%21D/items/FOLDER:/%E5%A0%B1%E8%A1%A8.csv:/content")).and(wiremock::matchers::body_bytes(b"a,b".to_vec()))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"webUrl":"https://c.sharepoint.com/x.csv"}))).expect(1).mount(&f.s).await;
    let api = f.api.with_graph_base(&f.s.uri());
    assert_eq!(api.upload_channel_file("g-1", "19:c@thread.tacv2", "報表.csv", b"a,b".to_vec()).await.unwrap(), "https://c.sharepoint.com/x.csv");
}

#[tokio::test]
async fn a_refused_upload_names_the_permission_and_asks_for_a_fresh_token_next_time() {
    let f = fx().await;
    mount_graph_token(&f.s, 2).await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({"error":{"code":"accessDenied","message":"no"}}))).expect(2).mount(&f.s).await;
    let api = f.api.with_graph_base(&f.s.uri());
    for _ in 0..2 {
        let e = api.upload_channel_file("g", "c", "a.csv", b"a".to_vec()).await.unwrap_err().to_string();
        assert!(e.contains("Files.ReadWrite.All") && !e.contains("GRAPH-TOKEN"), "{e}");
    }
}

fn who(aad: Option<&str>) -> aiterm_intake_core::teams_api::Addressee {
    aiterm_intake_core::teams_api::Addressee { aad: aad.map(str::to_string), name: "王<小>_明".into() }
}

#[tokio::test]
async fn a_mention_carries_a_matching_entity_only_on_the_first_part() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(path(P_CHAIN)).respond_with(ok()).expect(2).mount(&f.s).await;
    f.api.send_reply_to(&channel(&f.s), &who(Some("g-1")), &"字".repeat(25_000)).await.unwrap();
    let sent: Vec<serde_json::Value> = f.s.received_requests().await.unwrap().iter().filter(|r| r.url.path() == P_CHAIN).map(|r| r.body_json().unwrap()).collect();
    assert!(sent[0]["text"].as_str().unwrap().starts_with("<at>王小_明</at>\n\n字"));
    assert_eq!(sent[0]["entities"], serde_json::json!([{"type":"mention","text":"<at>王小_明</at>","mentioned":{"id":"g-1","name":"王小_明"}}]));
    assert!(sent[1].get("entities").is_none() && !sent[1]["text"].as_str().unwrap().contains("<at>"));
}

#[tokio::test]
async fn a_rejected_mention_is_sent_once_more_with_the_name_only_and_other_errors_are_not_retried() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST")).and(body_string_contains("<at>")).respond_with(ResponseTemplate::new(400)).expect(2).mount(&f.s).await; // replyChains 與退回路徑各一次
    Mock::given(method("POST")).and(path(P_CHAIN)).and(body_partial_json(serde_json::json!({"text":"**王\\<小\\>\\_明**\n\n答案"}))).respond_with(ok()).expect(1).mount(&f.s).await;
    f.api.send_reply_to(&channel(&f.s), &who(Some("g-1")), "答案").await.unwrap();
    let g = fx().await;
    mount_token(&g.s, 1).await;
    Mock::given(method("POST")).and(path(P_CHAIN)).respond_with(ResponseTemplate::new(403)).expect(1).mount(&g.s).await;
    assert!(g.api.send_reply_to(&channel(&g.s), &who(Some("g-1")), "答案").await.is_err());
}

#[tokio::test]
async fn the_thread_is_read_root_first_sorted_and_without_bots_deleted_or_later_posts() {
    use aiterm_intake_core::teams_source::ChannelMsg;
    let f = fx().await;
    mount_graph_token(&f.s, 1).await;
    let m = |id: &str, who: &str, html: &str| serde_json::json!({"id":id,"messageType":"message","deletedDateTime":null,"from":{"application":null,"user":{"id":"AAD-X","displayName":who}},"body":{"contentType":"html","content":html}});
    let root = "/v1.0/teams/g/channels/c/messages/100000";
    let mut first = m("100000", "李四", "<p>主題 &amp; 說明</p>");
    first["subject"] = "標題".into();
    Mock::given(method("GET")).and(path(root)).respond_with(ResponseTemplate::new(200).set_body_json(first)).expect(1).mount(&f.s).await;
    let mut bot = m("102000", "x", "機器人");
    bot["from"] = serde_json::json!({"application":{"displayName":"Bot"},"user":null});
    let mut gone = m("103000", "x", "刪掉的");
    gone["deletedDateTime"] = "2026-01-01T00:00:00Z".into();
    Mock::given(method("GET")).and(path(format!("{root}/replies"))).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "value": [m("109000", "x", "更晚"), m("105000", "x", "這題本身"), m("104000", "乙", "第二"), gone, bot, m("101000", "甲", "第一")],
        "@odata.nextLink": "https://evil.example/steal"
    }))).expect(1).mount(&f.s).await;
    let api = f.api.with_graph_base(&f.s.uri());
    let cm = ChannelMsg { group_id: "g".into(), channel_id: "c".into(), root_id: "100000".into(), reply_id: Some("105000".into()), hinted: false, seen_types: vec![] };
    let got = api.thread_messages(&cm).await.unwrap();
    assert_eq!(got.iter().map(|t| (t.author.as_str(), t.text.as_str(), t.root, t.at)).collect::<Vec<_>>(), vec![("李四", "標題\n主題 & 說明", true, 100), ("甲", "第一", false, 101), ("乙", "第二", false, 104)]);
    assert_eq!(got[0].address, "teams:aad-x", "與白名單同樣小寫");
}

// ───────── 核准卡片：主動送出與更新 ─────────

fn card() -> serde_json::Value {
    serde_json::json!({"type":"AdaptiveCard","version":"1.4","body":[{"type":"TextBlock","text":"待核准"}]})
}

#[tokio::test]
async fn a_card_to_a_channel_opens_a_new_post_and_returns_where_it_is() {
    use aiterm_intake_core::teams_api::{CardRef, CardTarget};
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST"))
        .and(path("/amer/v3/conversations"))
        .and(body_partial_json(serde_json::json!({"isGroup": true, "channelData": {"channel": {"id": "19:rev@thread.tacv2"}, "tenant": {"id": "tid-1"}},
            "activity": {"type": "message", "attachments": [{"contentType": "application/vnd.microsoft.card.adaptive", "content": card()}]}})))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": "19:rev@thread.tacv2;messageid=555", "activityId": "555"})))
        .expect(1)
        .mount(&f.s)
        .await;
    let t = CardTarget::Channel { service_url: format!("{}/amer/", f.s.uri()), channel_id: "19:rev@thread.tacv2".into(), tenant: "tid-1".into() };
    let at = f.api.post_card(&t, &card()).await.unwrap();
    assert_eq!(at, CardRef { service_url: format!("{}/amer/", f.s.uri()), conversation_id: "19:rev@thread.tacv2;messageid=555".into(), message_id: "555".into() });
}

#[tokio::test]
async fn a_card_to_a_person_uses_their_chat_or_opens_one_with_their_user_id() {
    use aiterm_intake_core::teams_api::CardTarget;
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("POST"))
        .and(path("/amer/v3/conversations"))
        .and(body_partial_json(serde_json::json!({"bot": {"id": "28:app-1"}, "members": [{"id": "29:u-2"}], "tenantId": "tid-1"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": "a:new-chat"})))
        .expect(1)
        .mount(&f.s)
        .await;
    for chat in ["a:1xyz", "a:new-chat"] {
        Mock::given(method("POST"))
            .and(path(format!("/amer/v3/conversations/{}/activities", chat.replace(':', "%3A"))))
            .and(body_partial_json(serde_json::json!({"attachments": [{"contentType": "application/vnd.microsoft.card.adaptive"}]})))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": format!("m-{chat}")})))
            .expect(1)
            .mount(&f.s)
            .await;
    }
    let svc = format!("{}/amer", f.s.uri());
    let known = f.api.post_card(&CardTarget::Person { service_url: svc.clone(), user_id: "29:u-1".into(), conv: Some("a:1xyz".into()), tenant: "tid-1".into() }, &card()).await.unwrap();
    assert_eq!((known.conversation_id.as_str(), known.message_id.as_str()), ("a:1xyz", "m-a:1xyz"));
    let opened = f.api.post_card(&CardTarget::Person { service_url: svc, user_id: "29:u-2".into(), conv: None, tenant: "tid-1".into() }, &card()).await.unwrap();
    assert_eq!((opened.conversation_id.as_str(), opened.message_id.as_str()), ("a:new-chat", "m-a:new-chat"));
}

#[tokio::test]
async fn updating_a_card_puts_the_new_card_on_the_same_message() {
    use aiterm_intake_core::teams_api::CardRef;
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("PUT"))
        .and(path("/amer/v3/conversations/19%3Arev%40thread.tacv2%3Bmessageid%3D555/activities/555"))
        .and(body_partial_json(serde_json::json!({"type": "message", "id": "555", "attachments": [{"content": card()}]})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "555"})))
        .expect(1)
        .mount(&f.s)
        .await;
    let at = CardRef { service_url: format!("{}/amer", f.s.uri()), conversation_id: "19:rev@thread.tacv2;messageid=555".into(), message_id: "555".into() };
    f.api.update_card(&at, &card()).await.unwrap();
    let _ = (&f.sleeps, &f.now);
}

#[tokio::test]
async fn team_channels_reads_the_team_channel_list_without_a_body() {
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("GET"))
        .and(path("/amer/v3/teams/19%3Ateam%40thread.tacv2/conversations"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"conversations": [
            {"id": "19:team@thread.tacv2"},
            {"id": "19:rev@thread.tacv2", "name": "審核頻道"},
            {"name": "沒有 id"}
        ]})))
        .expect(1)
        .mount(&f.s)
        .await;
    let list = f.api.team_channels(&format!("{}/amer/", f.s.uri()), "19:team@thread.tacv2").await.unwrap();
    assert_eq!(list, vec![("19:team@thread.tacv2".to_string(), String::new()), ("19:rev@thread.tacv2".to_string(), "審核頻道".to_string())]);
    let reqs = f.s.received_requests().await.unwrap();
    let get = reqs.iter().find(|r| r.method.as_str() == "GET").unwrap();
    assert!(get.body.is_empty(), "GET 不帶內容");
    let _ = (&f.sleeps, &f.now);
}

#[tokio::test]
async fn team_members_follows_the_continuation_token_and_skips_members_without_ids() {
    use aiterm_intake_core::teams_api::TeamMember;
    use wiremock::matchers::query_param;
    let f = fx().await;
    mount_token(&f.s, 1).await;
    Mock::given(method("GET"))
        .and(path("/amer/v3/conversations/19%3Ateam%40thread.tacv2/pagedmembers"))
        .and(query_param("continuationToken", "next/1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"members": [
            {"id": "29:u-2", "aadObjectId": "AAD-2", "name": "李副理", "userRole": "guest", "userPrincipalName": "li@x.example"}
        ]})))
        .expect(1)
        .mount(&f.s)
        .await;
    Mock::given(method("GET"))
        .and(path("/amer/v3/conversations/19%3Ateam%40thread.tacv2/pagedmembers"))
        .and(query_param("pageSize", "500"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"continuationToken": "next/1", "members": [
            {"id": "29:u-1", "aadObjectId": "aad-1", "name": "張經理", "email": "Chang@x.example", "userPrincipalName": "other@x.example"},
            {"id": "29:guest", "name": "沒有 Entra id"}
        ]})))
        .up_to_n_times(1)
        .mount(&f.s)
        .await;
    let list = f.api.team_members(&format!("{}/amer/", f.s.uri()), "19:team@thread.tacv2").await.unwrap();
    assert_eq!(list, vec![
        TeamMember { user_id: "29:u-1".into(), aad: "aad-1".into(), name: "張經理".into(), email: "Chang@x.example".into(), guest: false },
        TeamMember { user_id: "29:u-2".into(), aad: "aad-2".into(), name: "李副理".into(), email: "li@x.example".into(), guest: true },
    ]);
    let _ = (&f.sleeps, &f.now);
}
