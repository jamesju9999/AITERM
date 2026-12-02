use aiterm_lib::teams::graph::{GraphClient, GraphError};
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn msg(id: &str) -> serde_json::Value {
    json!({
        "id": id, "createdDateTime": "2026-11-01T10:00:00.000Z",
        "lastModifiedDateTime": "2026-11-01T10:00:00.000Z",
        "messageType": "message", "subject": null, "deletedDateTime": null,
        "from": {"user": {"displayName": "王小明"}},
        "body": {"contentType": "html", "content": "<p>hi</p>"},
        "attachments": [], "webUrl": "https://teams/x"
    })
}

#[tokio::test]
async fn lists_joined_teams_with_bearer_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams")).and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": "t1", "displayName": "研發"}]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let teams = g.list_teams().await.unwrap();
    assert_eq!(teams.len(), 1);
    assert_eq!(teams[0].display_name, "研發");
}

#[tokio::test]
async fn follows_next_link_for_root_messages() {
    let server = MockServer::start().await;
    let next = format!("{}/page2", server.uri());
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages")).and(query_param("$top", "50"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"value": [msg("1")], "@odata.nextLink": next})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path("/page2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [msg("2")]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let mut pager = g.root_pager("t", "c");
    let mut ids = vec![];
    while let Some(p) = pager.next_page().await.unwrap() {
        ids.extend(p.into_iter().map(|m| m.id));
    }
    assert_eq!(ids, vec!["1", "2"]);
}

#[tokio::test]
async fn root_pager_requests_top_and_expand_only() {
    let server = MockServer::start().await;
    let next = format!("{}/page2", server.uri());
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages"))
        .and(query_param("$top", "50")).and(query_param("$expand", "replies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"value": [msg("1")], "@odata.nextLink": next})))
        .expect(1).mount(&server).await;
    Mock::given(method("GET")).and(path("/page2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [msg("2")]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let mut pager = g.root_pager("t", "c");
    while pager.next_page().await.unwrap().is_some() {}
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    for r in &reqs {
        let q = r.url.query().unwrap_or("");
        assert!(!q.contains("filter") && !q.contains("orderby"), "不支援的參數：{q}");
    }
}

#[tokio::test]
async fn message_deserializes_inline_replies_and_overflow_link() {
    let server = MockServer::start().await;
    let mut m = msg("1");
    let mut r1 = msg("r1");
    r1["lastModifiedDateTime"] = json!("2026-11-02T10:00:00Z");
    let mut r2 = msg("r2");
    r2["lastModifiedDateTime"] = json!("2026-11-02T10:00:00.500Z");
    m["replies"] = json!([r1, r2]);
    m["replies@odata.nextLink"] = json!(format!("{}/more", server.uri()));
    let parsed: aiterm_lib::teams::graph::GraphMessage = serde_json::from_value(m).unwrap();
    assert_eq!(parsed.replies.len(), 2);
    assert!(parsed.replies_next_link.is_some());
    let want: chrono::DateTime<chrono::Utc> = "2026-11-02T10:00:00.500Z".parse().unwrap();
    assert_eq!(parsed.chain_last_modified(), want);
    // 無回覆時用自己的時間
    let plain: aiterm_lib::teams::graph::GraphMessage = serde_json::from_value(msg("9")).unwrap();
    assert!(plain.replies.is_empty() && plain.replies_next_link.is_none());
    let own: chrono::DateTime<chrono::Utc> = "2026-11-01T10:00:00Z".parse().unwrap();
    assert_eq!(plain.chain_last_modified(), own);
}

#[tokio::test]
async fn fetch_remaining_replies_follows_pages_and_rejects_foreign_host() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/more"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [msg("r1"), msg("r2")]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let got = g.fetch_remaining_replies(&format!("{}/more", server.uri())).await.unwrap();
    assert_eq!(got.len(), 2);
    assert!(g.fetch_remaining_replies("http://evil.example.invalid/x").await.is_err());
}

#[tokio::test]
async fn replies_endpoint_is_per_message() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages/9/replies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [msg("r1")]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    assert_eq!(g.list_replies("t", "c", "9").await.unwrap().len(), 1);
}

#[tokio::test]
async fn retries_on_429_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1).mount(&server).await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    assert!(g.list_teams().await.unwrap().is_empty());
}

#[tokio::test]
async fn classifies_errors() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/teams/t/channels")).respond_with(ResponseTemplate::new(403).set_body_string("denied")).mount(&server).await;
    Mock::given(method("GET")).and(path("/me/joinedTeams")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
    Mock::given(method("GET")).and(path("/teams/gone/channels")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    assert!(matches!(g.list_channels("t").await, Err(GraphError::Forbidden(_))));
    assert!(matches!(g.list_teams().await, Err(GraphError::Unauthorized)));
    assert!(matches!(g.list_channels("gone").await, Err(GraphError::NotFound)));
}

#[tokio::test]
async fn downloads_shared_file_via_shares_endpoint() {
    let server = MockServer::start().await;
    // "https://contoso.sharepoint.com/a.pdf" → u!aHR0cHM6Ly9jb250b3NvLnNoYXJlcG9pbnQuY29tL2EucGRm
    Mock::given(method("GET"))
        .and(path("/shares/u!aHR0cHM6Ly9jb250b3NvLnNoYXJlcG9pbnQuY29tL2EucGRm/driveItem/content"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PDFDATA".to_vec()))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let bytes = g.download_shared_file("https://contoso.sharepoint.com/a.pdf").await.unwrap();
    assert_eq!(bytes, b"PDFDATA");
}

const A_PDF: &str = "https://contoso.sharepoint.com/a.pdf";
const A_PDF_PATH: &str = "/shares/u!aHR0cHM6Ly9jb250b3NvLnNoYXJlcG9pbnQuY29tL2EucGRm/driveItem/content";

#[tokio::test]
async fn download_over_limit_is_rejected() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path(A_PDF_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"1234567".to_vec()))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    match g.download_shared_file_limited(A_PDF, 3).await {
        Err(GraphError::Other(msg)) => assert!(msg.contains("超過"), "{msg}"),
        other => panic!("expected size-limit error, got {other:?}"),
    }
}

#[tokio::test]
async fn download_within_limit_ok() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path(A_PDF_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"1234567".to_vec()))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    assert_eq!(g.download_shared_file_limited(A_PDF, 7).await.unwrap(), b"1234567");
}

#[tokio::test]
async fn rejects_next_link_to_foreign_host() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"value": [], "@odata.nextLink": "http://evil.example.invalid/steal"})))
        .expect(1)
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let err = g.list_teams().await.unwrap_err();
    assert!(err.to_string().contains("非預期網域"), "{err}");
}

#[tokio::test]
async fn root_pager_yields_pages_in_order_then_none() {
    let server = MockServer::start().await;
    let next = format!("{}/page2", server.uri());
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"value": [msg("1")], "@odata.nextLink": next})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path("/page2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [msg("2")]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let mut pager = g.root_pager("t", "c");
    let ids = |p: Vec<aiterm_lib::teams::graph::GraphMessage>| p.into_iter().map(|m| m.id).collect::<Vec<_>>();
    assert_eq!(ids(pager.next_page().await.unwrap().unwrap()), vec!["1"]);
    assert_eq!(ids(pager.next_page().await.unwrap().unwrap()), vec!["2"]);
    assert!(pager.next_page().await.unwrap().is_none());
    assert!(pager.next_page().await.unwrap().is_none());
}
