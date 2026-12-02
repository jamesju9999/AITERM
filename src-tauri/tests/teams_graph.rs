use aiterm_lib::teams::graph::{GraphClient, GraphError, MessageFilter};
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
    let roots = g.list_root_messages("t", "c", MessageFilter::All).await.unwrap();
    assert_eq!(roots.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["1", "2"]);
}

#[tokio::test]
async fn modified_since_sends_filter_and_orderby() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages"))
        .and(query_param("$filter", "lastModifiedDateTime gt 2026-11-01T00:00:00.000Z"))
        .and(query_param("$orderby", "lastModifiedDateTime desc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .expect(1).mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    g.list_root_messages("t", "c", MessageFilter::ModifiedSince("2026-11-01T00:00:00.000Z")).await.unwrap();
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
    let mut pager = g.root_pager("t", "c", MessageFilter::All);
    let ids = |p: Vec<aiterm_lib::teams::graph::GraphMessage>| p.into_iter().map(|m| m.id).collect::<Vec<_>>();
    assert_eq!(ids(pager.next_page().await.unwrap().unwrap()), vec!["1"]);
    assert_eq!(ids(pager.next_page().await.unwrap().unwrap()), vec!["2"]);
    assert!(pager.next_page().await.unwrap().is_none());
    assert!(pager.next_page().await.unwrap().is_none());
}
