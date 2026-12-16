use aiterm_intake_core::line_delivery::{HttpLineApi, LineApi, OutMessage, Quota, ReplyError};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn api(server: &MockServer) -> HttpLineApi {
    HttpLineApi { base: server.uri(), token: "tok".into() }
}
fn texts(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("t{i}")).collect()
}

#[tokio::test]
async fn reply_posts_token_and_messages_with_bearer() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/bot/message/reply"))
        .and(header("authorization", "Bearer tok"))
        .and(body_partial_json(serde_json::json!({"replyToken":"rt","messages":[{"type":"text","text":"a"},{"type":"text","text":"b"}]})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"sentMessages":[{"id":"1","quoteToken":"q"}]})))
        .expect(1)
        .mount(&s)
        .await;
    api(&s).reply("rt", &["a".into(), "b".into()]).await.unwrap();
}

#[tokio::test]
async fn reply_400_invalid_token_is_distinguished() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({"message":"Invalid reply token"}))).mount(&s).await;
    assert_eq!(api(&s).reply("rt", &texts(1)).await, Err(ReplyError::InvalidToken));
}

#[tokio::test]
async fn reply_other_400_and_500_are_other() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).respond_with(ResponseTemplate::new(500).set_body_json(serde_json::json!({"message":"boom"}))).mount(&s).await;
    assert!(matches!(api(&s).reply("rt", &texts(1)).await, Err(ReplyError::Other(m)) if m.contains("500")));
    let s2 = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({"message":"The request body has 1 error(s)"}))).mount(&s2).await;
    assert!(matches!(api(&s2).reply("rt", &texts(1)).await, Err(ReplyError::Other(_))));
}

#[tokio::test]
async fn push_sends_five_objects_in_one_request() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/bot/message/push"))
        .and(header("authorization", "Bearer tok"))
        .and(body_partial_json(serde_json::json!({"to":"U1"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&s)
        .await;
    api(&s).push("U1", &texts(5)).await.unwrap();
    let reqs = s.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body["messages"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn push_429_mentions_quota_exhausted() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).respond_with(ResponseTemplate::new(429).set_body_json(serde_json::json!({"message":"limit"}))).mount(&s).await;
    let e = api(&s).push("U1", &texts(1)).await.unwrap_err();
    assert!(e.contains("額度已用完"), "{e}");
}

#[tokio::test]
async fn member_count_for_group_room_and_failure() {
    let s = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/group/Cabc/members/count")).and(header("authorization", "Bearer tok")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"count":3}))).mount(&s).await;
    Mock::given(method("GET")).and(path("/v2/bot/room/Rabc/members/count")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"count":7}))).mount(&s).await;
    Mock::given(method("GET")).and(path("/v2/bot/group/Cmissing/members/count")).respond_with(ResponseTemplate::new(404)).mount(&s).await;
    let a = api(&s);
    assert_eq!(a.member_count("Cabc").await, Some(3));
    assert_eq!(a.member_count("Rabc").await, Some(7));
    assert_eq!(a.member_count("Cmissing").await, None);
}

#[tokio::test]
async fn quota_limited_and_none() {
    let s = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/message/quota")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"type":"limited","value":1000}))).mount(&s).await;
    assert_eq!(api(&s).quota().await, Some(Quota { limited: true, value: Some(1000) }));
    let s2 = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/message/quota")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"type":"none"}))).mount(&s2).await;
    assert_eq!(api(&s2).quota().await, Some(Quota { limited: false, value: None }));
}

#[tokio::test]
async fn consumption_total_usage() {
    let s = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/message/quota/consumption")).and(header("authorization", "Bearer tok")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"totalUsage":500}))).mount(&s).await;
    assert_eq!(api(&s).consumption().await, Some(500));
}

#[tokio::test]
async fn reply_with_button_sends_text_with_one_postback_quick_reply() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/bot/message/reply"))
        .and(header("authorization", "Bearer tok"))
        .and(body_partial_json(serde_json::json!({
            "replyToken": "rt",
            "messages": [{
                "type": "text",
                "text": "已收到",
                "quickReply": { "items": [{ "type": "action", "action": { "type": "postback", "label": "查看回覆", "data": "p=item1", "displayText": "查看回覆" } }] }
            }]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&s)
        .await;
    api(&s).reply_with_button("rt", "已收到", "查看回覆", "p=item1").await.unwrap();
    let reqs = s.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(body["messages"][0]["quickReply"]["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn reply_with_button_refuses_oversized_label_or_data_without_calling_line() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&s).await;
    let a = api(&s);
    assert!(matches!(a.reply_with_button("rt", "x", &"字".repeat(21), "p=1").await, Err(ReplyError::Other(_))));
    assert!(matches!(a.reply_with_button("rt", "x", &"字".repeat(20), &"d".repeat(301)).await, Err(ReplyError::Other(_))));
    // 剛好在上限內可以送（另開一個伺服器，因為上面的 expect(0)）。
    let s2 = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&s2).await;
    api(&s2).reply_with_button("rt", "x", &"字".repeat(20), &"d".repeat(300)).await.unwrap();
}

#[tokio::test]
async fn reply_with_button_400_invalid_token_is_distinguished() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({"message":"Invalid reply token"}))).mount(&s).await;
    assert_eq!(api(&s).reply_with_button("rt", "x", "查看回覆", "p=1").await, Err(ReplyError::InvalidToken));
}

#[tokio::test]
async fn reply_texts_with_button_puts_the_quick_reply_on_the_last_object_only() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&s).await;
    api(&s).reply_texts_with_button("rt", &texts(5), "查看回覆", "p=i1").await.unwrap();
    let reqs = s.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    let ms = body["messages"].as_array().unwrap();
    assert_eq!(ms.len(), 5);
    assert!(ms[..4].iter().all(|m| m.get("quickReply").is_none()));
    assert_eq!(ms[4]["quickReply"]["items"][0]["action"]["data"], "p=i1");
    // 0 個或超過 5 個物件不送。
    assert!(matches!(api(&s).reply_texts_with_button("rt", &texts(6), "查看回覆", "p=i1").await, Err(ReplyError::Other(_))));
    assert!(matches!(api(&s).reply_texts_with_button("rt", &[], "查看回覆", "p=i1").await, Err(ReplyError::Other(_))));
}

#[tokio::test]
async fn pictures_are_sent_as_two_https_addresses_and_a_409_means_line_already_has_it() {
    let s = MockServer::start().await;
    let want = serde_json::json!({"messages":[{"type":"text","text":"a"},{"type":"image","originalContentUrl":"https://x/o","previewImageUrl":"https://x/p"}]});
    let msgs = [OutMessage::Text("a".into()), OutMessage::Image { original: "https://x/o".into(), preview: "https://x/p".into() }];
    Mock::given(method("POST")).and(path("/v2/bot/message/reply")).and(body_partial_json(want.clone())).respond_with(ResponseTemplate::new(200)).expect(1).mount(&s).await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).and(body_partial_json(want)).and(wiremock::matchers::header_exists("x-line-retry-key")).respond_with(ResponseTemplate::new(409)).expect(2).mount(&s).await;
    api(&s).reply_messages("rt", &msgs).await.unwrap();
    api(&s).push_messages("U1", &msgs, "k").await.unwrap();
    api(&s).push_messages("U1", &msgs, "k").await.unwrap();
    let keys: Vec<_> = s.received_requests().await.unwrap().iter().filter_map(|r| r.headers.get("x-line-retry-key").map(|v| v.to_str().unwrap().to_string())).collect();
    assert_eq!(keys[0], keys[1]);
}

#[tokio::test]
async fn the_public_address_is_read_from_line() {
    let s = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/channel/webhook/endpoint")).and(header("authorization", "Bearer tok")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"endpoint":"https://a.b/line/webhook","active":true}))).mount(&s).await;
    assert_eq!(api(&s).public_base("default").await.as_deref(), Ok("https://a.b"));
    assert!(api(&s).public_base("shop").await.is_err(), "登記的是別的頻道的路徑");
}

#[tokio::test]
async fn the_loading_animation_names_the_user_and_the_seconds() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/chat/loading/start")).and(header("authorization", "Bearer tok")).and(body_partial_json(serde_json::json!({"chatId":"U1","loadingSeconds":20}))).respond_with(ResponseTemplate::new(202).set_body_json(serde_json::json!({}))).expect(1).mount(&s).await;
    api(&s).show_loading("U1", 20).await.unwrap();
}
