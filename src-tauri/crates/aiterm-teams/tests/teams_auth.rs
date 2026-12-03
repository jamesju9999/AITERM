use std::time::Duration;

use aiterm_teams::auth::{auth_url, exchange, refresh, scopes, wait_for_callback, Endpoints};
use aiterm_ai_oauth::Pkce;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn scopes_add_files_only_when_requested() {
    assert!(!scopes(false).contains("Files.Read.All"));
    assert!(scopes(true).contains("Files.Read.All"));
    assert!(scopes(false).contains("ChannelMessage.Read.All"));
    assert!(scopes(false).contains("offline_access"));
}

#[test]
fn auth_url_carries_pkce_and_redirect() {
    let ep = Endpoints { authority: "https://login.microsoftonline.com".into() };
    let p = Pkce::new();
    let url = auth_url(&ep, "tenant-1", "client-1", "http://localhost:5555", &p, &scopes(false));
    assert!(url.starts_with("https://login.microsoftonline.com/tenant-1/oauth2/v2.0/authorize?"));
    assert!(url.contains("client_id=client-1"));
    assert!(url.contains("response_type=code"));
    assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A5555"));
    assert!(url.contains(&format!("code_challenge={}", p.challenge)));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains(&format!("state={}", p.state)));
}

async fn hit(port: u16, request_line: &str) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(format!("{request_line}\r\nHost: localhost\r\n\r\n").as_bytes()).await.unwrap();
    let _ = s.shutdown().await;
}

#[tokio::test]
async fn callback_returns_code_when_state_matches() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { hit(port, "GET /?code=abc123&state=S1 HTTP/1.1").await });
    let code = wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap();
    assert_eq!(code, "abc123");
}

#[tokio::test]
async fn callback_rejects_state_mismatch() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { hit(port, "GET /?code=abc&state=EVIL HTTP/1.1").await });
    let err = wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap_err();
    assert!(err.contains("state"), "{err}");
}

#[tokio::test]
async fn callback_surfaces_azure_error() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        hit(port, "GET /?error=access_denied&error_description=AADSTS65001%3A+admin+consent&state=S1 HTTP/1.1").await
    });
    let err = wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap_err();
    assert!(err.contains("AADSTS65001"), "{err}");
}

#[tokio::test]
async fn callback_ignores_favicon_then_accepts_real_redirect() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        hit(port, "GET /favicon.ico HTTP/1.1").await;
        hit(port, "GET /?code=ok&state=S1 HTTP/1.1").await;
    });
    assert_eq!(wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap(), "ok");
}

#[tokio::test]
async fn callback_times_out() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err = wait_for_callback(l, "S1", Duration::from_millis(100)).await.unwrap_err();
    assert!(err.contains("逾時"), "{err}");
}

#[tokio::test]
async fn exchange_posts_code_and_verifier() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=thecode"))
        .and(body_string_contains("code_verifier=ver"))
        .and(body_string_contains("client_id=cid"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"access_token": "AT", "refresh_token": "RT", "expires_in": 3600})))
        .mount(&server).await;
    let ep = Endpoints { authority: server.uri() };
    let t = exchange(&ep, "ten", "cid", "thecode", "ver", "http://localhost:1", &scopes(false)).await.unwrap();
    assert_eq!(t.access, "AT");
    assert_eq!(t.refresh.as_deref(), Some("RT"));
}

#[tokio::test]
async fn refresh_returns_new_tokens_and_error_text_on_failure() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token")).and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT2", "refresh_token": "RT2"})))
        .up_to_n_times(1).mount(&server).await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({"error": "invalid_grant", "error_description": "AADSTS70008: expired"})))
        .mount(&server).await;
    let ep = Endpoints { authority: server.uri() };
    let ok = refresh(&ep, "ten", "cid", "RT", &scopes(false)).await.unwrap();
    assert_eq!(ok.refresh.as_deref(), Some("RT2"));
    let err = refresh(&ep, "ten", "cid", "RT2", &scopes(false)).await.unwrap_err();
    assert!(err.to_string().contains("AADSTS70008"), "{err}");
}

#[tokio::test]
async fn callback_survives_idle_preconnect() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    // 瀏覽器投機預連線：連上但不送資料也不關閉
    let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tokio::spawn(async move { hit(port, "GET /?code=ok&state=S1 HTTP/1.1").await });
    let code = wait_for_callback(l, "S1", Duration::from_secs(6)).await.unwrap();
    assert_eq!(code, "ok");
}
