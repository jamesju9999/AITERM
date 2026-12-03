//! 裝置代碼登入的協定層（wiremock 假登入端點＋假等待，不真的等）。
//! Entra 是否真的回 slow_down、錯誤的 HTTP 狀態碼等仍待實機驗證（見 protocol-notes）。
use std::sync::Mutex;
use std::time::Duration;

use aiterm_teams::auth::{scopes, Endpoints};
use aiterm_teams::device::{poll_device_login, start_device_login, DeviceCode, Sleeper};
use aiterm_teams::token::AuthError;
use async_trait::async_trait;
use serde_json::json;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "/ten/oauth2/v2.0/token";

#[derive(Default)]
struct FakeSleep(Mutex<Vec<u64>>);
#[async_trait]
impl Sleeper for FakeSleep {
    async fn sleep(&self, d: Duration) {
        self.0.lock().unwrap().push(d.as_secs());
    }
}
impl FakeSleep {
    fn waits(&self) -> Vec<u64> {
        self.0.lock().unwrap().clone()
    }
}

fn ep(s: &MockServer) -> Endpoints {
    Endpoints { authority: s.uri() }
}

fn code(expires_in: u64) -> DeviceCode {
    DeviceCode {
        device_code: "DC-SECRET".into(),
        user_code: "ABCD-EFGH".into(),
        verification_uri: "https://microsoft.com/devicelogin".into(),
        expires_in,
        interval: 5,
        message: String::new(),
    }
}

async fn reply_n(s: &MockServer, n: u64, status: u16, body: serde_json::Value) {
    Mock::given(method("POST")).and(path(TOKEN))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .up_to_n_times(n).mount(s).await;
}

fn pending() -> serde_json::Value {
    json!({"error": "authorization_pending", "error_description": "AADSTS70016: pending", "error_codes": [70016]})
}

fn ok_tokens() -> serde_json::Value {
    json!({"token_type": "Bearer", "access_token": "AT-SECRET", "refresh_token": "RT-SECRET", "expires_in": 3600})
}

#[tokio::test]
async fn start_posts_client_and_scope_and_parses_the_code() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/devicecode"))
        .and(body_string_contains("client_id=cid"))
        .and(body_string_contains("offline_access"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": "DC-SECRET", "user_code": "ABCD-EFGH",
            "verification_uri": "https://microsoft.com/devicelogin",
            "expires_in": 900, "interval": 5, "message": "To sign in…"
        })))
        .expect(1).mount(&s).await;
    let dc = start_device_login(&ep(&s), "ten", "cid", &scopes(false)).await.unwrap();
    assert_eq!(dc.user_code, "ABCD-EFGH");
    assert_eq!(dc.verification_uri, "https://microsoft.com/devicelogin");
    assert_eq!((dc.expires_in, dc.interval), (900, 5));
    assert_eq!(dc.device_code, "DC-SECRET");
    assert!(!format!("{dc:?}").contains("DC-SECRET"), "{dc:?}");
}

#[tokio::test]
async fn start_with_public_client_flows_disabled_is_a_config_error() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/devicecode"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_client", "error_description": "AADSTS7000218: client_assertion or client_secret", "error_codes": [7000218]
        })))
        .mount(&s).await;
    match start_device_login(&ep(&s), "ten", "cid", &scopes(false)).await {
        Err(AuthError::Config(d)) => assert_eq!(d.error_codes, vec![7000218]),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn pending_then_success_waits_the_interval_before_every_poll() {
    let s = MockServer::start().await;
    reply_n(&s, 2, 400, pending()).await;
    Mock::given(method("POST")).and(path(TOKEN))
        .and(body_string_contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"))
        .and(body_string_contains("device_code=DC-SECRET"))
        .and(body_string_contains("client_id=cid"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ok_tokens()))
        .expect(1).mount(&s).await;
    let sleep = FakeSleep::default();
    let t = poll_device_login(&ep(&s), "ten", "cid", &code(900), &sleep).await.unwrap();
    assert_eq!(t.refresh.as_deref(), Some("RT-SECRET"));
    assert_eq!(sleep.waits(), vec![5, 5, 5]);
}

#[tokio::test]
async fn slow_down_adds_five_seconds_to_every_later_wait() {
    let s = MockServer::start().await;
    reply_n(&s, 1, 400, json!({"error": "slow_down"})).await;
    reply_n(&s, 1, 400, pending()).await;
    reply_n(&s, 1, 200, ok_tokens()).await;
    let sleep = FakeSleep::default();
    poll_device_login(&ep(&s), "ten", "cid", &code(900), &sleep).await.unwrap();
    assert_eq!(sleep.waits(), vec![5, 10, 10]);
}

#[tokio::test]
async fn declined_expired_and_bad_code_stop_polling() {
    for (err, check) in [
        ("authorization_declined", (|e: &AuthError| matches!(e, AuthError::Declined(_))) as fn(&AuthError) -> bool),
        ("expired_token", |e| matches!(e, AuthError::Expired(_))),
        ("bad_verification_code", |e| matches!(e, AuthError::BadVerificationCode(_))),
        ("invalid_grant", |e| matches!(e, AuthError::NeedsLogin(_))),
    ] {
        let s = MockServer::start().await;
        Mock::given(method("POST")).and(path(TOKEN))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": err})))
            .expect(1).mount(&s).await;
        let sleep = FakeSleep::default();
        let e = poll_device_login(&ep(&s), "ten", "cid", &code(900), &sleep).await.unwrap_err();
        assert!(check(&e), "{err}: {e:?}");
        assert_eq!(sleep.waits().len(), 1, "{err}");
    }
}

#[tokio::test]
async fn gives_up_locally_once_the_code_would_expire_without_another_request() {
    let s = MockServer::start().await;
    Mock::given(method("POST")).and(path(TOKEN))
        .respond_with(ResponseTemplate::new(400).set_body_json(pending()))
        .expect(2).mount(&s).await;
    let sleep = FakeSleep::default();
    let e = poll_device_login(&ep(&s), "ten", "cid", &code(12), &sleep).await.unwrap_err();
    assert!(matches!(e, AuthError::Expired(_)), "{e:?}");
    assert_eq!(sleep.waits(), vec![5, 5]);
}

#[tokio::test]
async fn transient_failures_keep_polling() {
    let s = MockServer::start().await;
    reply_n(&s, 1, 503, json!({"error": "temporarily_unavailable"})).await;
    reply_n(&s, 1, 502, json!("<html>bad gateway</html>")).await;
    reply_n(&s, 1, 200, ok_tokens()).await;
    let sleep = FakeSleep::default();
    poll_device_login(&ep(&s), "ten", "cid", &code(900), &sleep).await.unwrap();
    assert_eq!(sleep.waits().len(), 3);
}

#[tokio::test]
async fn success_without_a_refresh_token_is_an_error() {
    let s = MockServer::start().await;
    reply_n(&s, 1, 200, json!({"access_token": "AT-SECRET", "expires_in": 3600})).await;
    let e = poll_device_login(&ep(&s), "ten", "cid", &code(900), &FakeSleep::default()).await.unwrap_err();
    assert!(e.to_string().contains("offline_access"), "{e}");
    assert!(!e.to_string().contains("AT-SECRET"));
}

#[tokio::test]
async fn errors_never_contain_the_device_code_or_tokens() {
    let mut out = Vec::new();
    for body in [json!({"error": "expired_token", "error_description": "AADSTS70019: expired"}), json!({"error": "invalid_client"})] {
        let s = MockServer::start().await;
        reply_n(&s, 1, 400, body).await;
        let e = poll_device_login(&ep(&s), "ten", "cid", &code(900), &FakeSleep::default()).await.unwrap_err();
        out.push(format!("{e} {e:?}"));
    }
    let down = Endpoints { authority: "http://127.0.0.1:9".into() };
    let e = poll_device_login(&down, "ten", "cid", &code(6), &FakeSleep::default()).await.unwrap_err();
    out.push(format!("{e} {e:?}"));
    for s in out {
        assert!(!s.contains("DC-SECRET") && !s.contains("RT-SECRET") && !s.contains("AT-SECRET"), "{s}");
    }
}
