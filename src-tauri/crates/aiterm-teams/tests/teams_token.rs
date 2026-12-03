//! refresh 的錯誤分類（依 JSON `error`）、TokenProvider 與 GraphClient 的換 token 重試。
use std::sync::{Arc, Mutex};

use aiterm_teams::auth::{refresh, scopes, Endpoints};
use aiterm_teams::graph::{GraphClient, GraphError};
use aiterm_teams::token::{AuthError, RefreshTokenStore, RefreshingTokenProvider, TokenProvider};
use serde_json::json;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod logcap {
    use std::sync::{Mutex, OnceLock};
    static LINES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    struct Cap;
    impl log::Log for Cap {
        fn enabled(&self, _: &log::Metadata) -> bool { true }
        fn log(&self, r: &log::Record) {
            LINES.get_or_init(Default::default).lock().unwrap().push(format!("{}", r.args()));
        }
        fn flush(&self) {}
    }
    static CAP: Cap = Cap;
    pub fn install() {
        LINES.get_or_init(Default::default);
        if log::set_logger(&CAP).is_ok() {
            log::set_max_level(log::LevelFilter::Trace);
        }
    }
    pub fn all() -> String {
        LINES.get_or_init(Default::default).lock().unwrap().join("\n")
    }
}

async fn token_error(server: &MockServer, status: u16, body: serde_json::Value) {
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server).await;
}

fn ep(server: &MockServer) -> Endpoints {
    Endpoints { authority: server.uri() }
}

#[tokio::test]
async fn revoked_or_expired_refresh_token_needs_login() {
    for (code, err) in [(50173, "invalid_grant"), (700082, "invalid_grant"), (70043, "invalid_grant"), (50076, "interaction_required"), (65001, "consent_required")] {
        let server = MockServer::start().await;
        token_error(&server, 400, json!({"error": err, "error_description": format!("AADSTS{code}: nope"), "error_codes": [code]})).await;
        let e = refresh(&ep(&server), "ten", "cid", "RT-SECRET-1", &scopes(false)).await.unwrap_err();
        match &e {
            AuthError::NeedsLogin(d) => {
                assert_eq!(d.error, err);
                assert_eq!(d.error_codes, vec![code]);
            }
            other => panic!("{code} 應為 NeedsLogin，得到 {other:?}"),
        }
        assert!(e.clears_stored_token(), "{code}");
        assert!(e.to_string().contains(&format!("AADSTS{code}")), "{e}");
    }
}

#[tokio::test]
async fn classification_uses_the_error_field_not_the_description() {
    // description 看起來像暫時性，但 error 說 invalid_grant：要依 error 判斷。
    let server = MockServer::start().await;
    token_error(&server, 400, json!({"error": "invalid_grant", "error_description": "temporarily_unavailable server_error"})).await;
    let e = refresh(&ep(&server), "ten", "cid", "RT", &scopes(false)).await.unwrap_err();
    assert!(matches!(e, AuthError::NeedsLogin(_)), "{e:?}");
}

#[tokio::test]
async fn bad_client_registration_is_a_config_error() {
    for err in ["invalid_client", "unauthorized_client"] {
        let server = MockServer::start().await;
        token_error(&server, 401, json!({"error": err, "error_description": "AADSTS7000218: client_assertion", "error_codes": [7000218]})).await;
        let e = refresh(&ep(&server), "ten", "cid", "RT", &scopes(false)).await.unwrap_err();
        assert!(matches!(e, AuthError::Config(_)), "{err}: {e:?}");
        assert!(!e.clears_stored_token());
    }
}

#[tokio::test]
async fn server_side_and_throttling_failures_are_transient_and_keep_the_token() {
    for (status, body) in [
        (503, json!({"error": "temporarily_unavailable"})),
        (500, json!({"error": "server_error"})),
        (502, json!("<html>bad gateway</html>")),
        (500, json!("<html>oops</html>")),
        (429, json!({})),
    ] {
        let server = MockServer::start().await;
        token_error(&server, status, body).await;
        let e = refresh(&ep(&server), "ten", "cid", "RT", &scopes(false)).await.unwrap_err();
        assert!(matches!(e, AuthError::Transient(_)), "HTTP {status}: {e:?}");
        assert!(!e.clears_stored_token());
    }
}

#[tokio::test]
async fn unreachable_endpoint_is_transient() {
    let ep = Endpoints { authority: "http://127.0.0.1:9".into() };
    let e = refresh(&ep, "ten", "cid", "RT", &scopes(false)).await.unwrap_err();
    assert!(matches!(e, AuthError::Transient(_)), "{e:?}");
}

#[tokio::test]
async fn errors_and_logs_never_contain_the_refresh_token() {
    logcap::install();
    let server = MockServer::start().await;
    token_error(&server, 400, json!({"error": "invalid_grant", "error_description": "AADSTS50173: revoked", "error_codes": [50173]})).await;
    let e = refresh(&ep(&server), "ten", "cid", "RT-SECRET-XYZ", &scopes(false)).await.unwrap_err();
    let down = Endpoints { authority: "http://127.0.0.1:9".into() };
    let e2 = refresh(&down, "ten", "cid", "RT-SECRET-XYZ", &scopes(false)).await.unwrap_err();
    for s in [e.to_string(), format!("{e:?}"), e2.to_string(), format!("{e2:?}"), logcap::all()] {
        assert!(!s.contains("RT-SECRET-XYZ"), "{s}");
    }
}

#[derive(Default)]
struct MemStore(Mutex<Option<String>>);
impl RefreshTokenStore for MemStore {
    fn load(&self) -> Result<Option<String>, String> { Ok(self.0.lock().unwrap().clone()) }
    fn save(&self, rt: &str) -> Result<(), String> { *self.0.lock().unwrap() = Some(rt.to_string()); Ok(()) }
}

fn provider(server: &MockServer, store: Arc<MemStore>) -> RefreshingTokenProvider<Arc<MemStore>> {
    RefreshingTokenProvider::new(ep(server), "ten", "cid", &scopes(false), store)
}

#[tokio::test]
async fn provider_refreshes_once_caches_and_saves_the_rotated_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token")).and(body_string_contains("refresh_token=RT1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT1", "refresh_token": "RT2"})))
        .expect(1).mount(&server).await;
    let store = Arc::new(MemStore(Mutex::new(Some("RT1".into()))));
    let p = provider(&server, store.clone());
    assert_eq!(p.access_token().await.unwrap(), "AT1");
    assert_eq!(p.access_token().await.unwrap(), "AT1");
    assert_eq!(store.load().unwrap().as_deref(), Some("RT2"));
}

#[tokio::test]
async fn provider_without_a_refresh_token_is_not_signed_in_and_calls_nothing() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&server).await;
    let p = provider(&server, Arc::new(MemStore::default()));
    assert!(matches!(p.access_token().await, Err(AuthError::NotSignedIn)));
}

#[tokio::test]
async fn invalidating_the_rejected_token_makes_the_next_call_refresh_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token")).and(body_string_contains("refresh_token=RT1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT1", "refresh_token": "RT2"})))
        .expect(1).mount(&server).await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token")).and(body_string_contains("refresh_token=RT2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT2", "refresh_token": "RT3"})))
        .expect(1).mount(&server).await;
    let p = provider(&server, Arc::new(MemStore(Mutex::new(Some("RT1".into())))));
    assert_eq!(p.access_token().await.unwrap(), "AT1");
    // 別的請求拿著更舊的 token 來報 401：不可把剛換到的 AT1 丟掉。
    assert!(p.invalidate("AT0").await);
    assert_eq!(p.access_token().await.unwrap(), "AT1");
    assert!(p.invalidate("AT1").await);
    assert_eq!(p.access_token().await.unwrap(), "AT2");
}

#[tokio::test]
async fn graph_uses_the_provider_token_and_retries_401_once_with_a_fresh_one() {
    let login = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token")).and(body_string_contains("refresh_token=RT1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "OLD", "refresh_token": "RT2"})))
        .mount(&login).await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token")).and(body_string_contains("refresh_token=RT2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "NEW", "refresh_token": "RT3"})))
        .mount(&login).await;
    let graph = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams")).and(header("authorization", "Bearer OLD"))
        .respond_with(ResponseTemplate::new(401)).expect(1).mount(&graph).await;
    Mock::given(method("GET")).and(path("/me/joinedTeams")).and(header("authorization", "Bearer NEW"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": "t1", "displayName": "研發"}]})))
        .expect(1).mount(&graph).await;
    let p = Arc::new(provider(&login, Arc::new(MemStore(Mutex::new(Some("RT1".into()))))));
    let g = GraphClient::with_provider(&graph.uri(), p);
    assert_eq!(g.list_teams().await.unwrap().len(), 1);
}

#[tokio::test]
async fn graph_gives_up_after_one_fresh_token_still_gets_401() {
    let login = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT", "refresh_token": "RT"})))
        .expect(2).mount(&login).await;
    let graph = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(401)).expect(2).mount(&graph).await;
    let p = Arc::new(provider(&login, Arc::new(MemStore(Mutex::new(Some("RT".into()))))));
    let g = GraphClient::with_provider(&graph.uri(), p);
    assert!(matches!(g.list_teams().await, Err(GraphError::Unauthorized)));
}

#[tokio::test]
async fn graph_surfaces_provider_failures_as_structured_auth_errors() {
    let login = MockServer::start().await;
    token_error(&login, 400, json!({"error": "invalid_grant", "error_codes": [700082]})).await;
    let graph = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&graph).await;
    let p = Arc::new(provider(&login, Arc::new(MemStore(Mutex::new(Some("RT".into()))))));
    let g = GraphClient::with_provider(&graph.uri(), p);
    match g.list_teams().await {
        Err(GraphError::Auth(AuthError::NeedsLogin(d))) => assert_eq!(d.error_codes, vec![700082]),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_static_token_is_not_retried_on_401() {
    let graph = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(401)).expect(1).mount(&graph).await;
    let g = GraphClient::new(&graph.uri(), "tok");
    assert!(matches!(g.list_teams().await, Err(GraphError::Unauthorized)));
}
