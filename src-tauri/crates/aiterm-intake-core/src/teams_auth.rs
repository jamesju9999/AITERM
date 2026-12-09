//! Teams（Bot Framework）入站請求的 JWT 驗證。
//! 協定：docs/superpowers/specs/teams-bot-protocol-notes.md「入站驗證」。
//! 只做 RS256（`kid` 對應 JWKS 的 n／e，用 ring 驗章），不接受 none／HS256 等任何其他演算法。
//! 單租戶 Bot 的真實 `iss` 官方未列：issuer 可設定，失敗原因（含實際 iss）可寫進日誌；原因字串絕不含 token。
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// 現在時間（Unix 秒）。測試注入固定時鐘。
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| chrono::Utc::now().timestamp())
}

pub const DEFAULT_ISSUER: &str = "https://api.botframework.com";
pub const OPENID_METADATA_URL: &str = "https://login.botframework.com/v1/.well-known/openidconfiguration";
/// 有效期允許的時鐘偏差（官方：5 分鐘）。
pub const CLOCK_SKEW_SECS: i64 = 300;
/// 金鑰至少每 24 小時重抓。
pub const KEYS_TTL_SECS: i64 = 24 * 3600;
/// 遇到不認得的 kid 時強制重抓，但兩次強制重抓至少隔這麼久（避免被亂送 kid 的請求放大成對外請求）。
pub const FORCED_REFRESH_MIN_SECS: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Jwk {
    pub kty: String,
    pub kid: String,
    pub n: String,
    pub e: String,
    pub endorsements: Vec<String>,
}

/// 驗章用的金鑰集合。真實實作抓 openid metadata 的 `jwks_uri`；測試注入固定金鑰。
#[async_trait::async_trait]
pub trait KeySource: Send + Sync {
    async fn keys(&self) -> Result<Vec<Jwk>, String>;
    /// 遇到不認得的 kid 時呼叫（金鑰可能剛輪替）。預設等同 `keys`。
    async fn refresh(&self) -> Result<Vec<Jwk>, String> {
        self.keys().await
    }
}

/// 固定金鑰（測試與離線用）。
pub struct StaticKeys(pub Vec<Jwk>);

#[async_trait::async_trait]
impl KeySource for StaticKeys {
    async fn keys(&self) -> Result<Vec<Jwk>, String> {
        Ok(self.0.clone())
    }
}

#[derive(Debug, Clone)]
pub struct AuthSettings {
    /// Bot 的 App ID（`aud` 必須等於它）。
    pub app_id: String,
    /// 允許的 `iss`；空的話用 [`DEFAULT_ISSUER`]。
    pub issuers: Vec<String>,
    pub skew_secs: i64,
}

impl AuthSettings {
    pub fn new(app_id: &str, issuers: &[String]) -> Self {
        Self { app_id: app_id.trim().to_string(), issuers: issuers.to_vec(), skew_secs: CLOCK_SKEW_SECS }
    }
    fn effective_issuers(&self) -> Vec<String> {
        let v: Vec<String> = self.issuers.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if v.is_empty() { vec![DEFAULT_ISSUER.to_string()] } else { v }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    pub iss: String,
    pub aud: String,
    pub exp: i64,
    pub nbf: Option<i64>,
    pub service_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    MissingHeader,
    NotBearer,
    Malformed(&'static str),
    UnsupportedAlg(String),
    MissingKid,
    UnknownKid(String),
    BadSignature,
    BadIssuer(String),
    BadAudience(String),
    Expired { exp: i64, now: i64 },
    NotYetValid { nbf: i64, now: i64 },
    MissingServiceUrl,
    ServiceUrlMismatch { token: String, activity: String },
    KeysUnavailable(String),
}

impl AuthError {
    /// 可寫進日誌與狀態畫面的原因。絕不含 token 本身。
    pub fn reason(&self) -> String {
        match self {
            AuthError::MissingHeader => "缺少 Authorization 標頭".into(),
            AuthError::NotBearer => "Authorization 不是 Bearer 格式".into(),
            AuthError::Malformed(w) => format!("JWT 格式錯誤（{w}）"),
            AuthError::UnsupportedAlg(a) => format!("不接受的簽章演算法 {a}（只接受 RS256）"),
            AuthError::MissingKid => "JWT 標頭缺少 kid".into(),
            AuthError::UnknownKid(k) => format!("找不到 kid={k} 的金鑰"),
            AuthError::BadSignature => "簽章驗證失敗".into(),
            AuthError::BadIssuer(i) => format!("iss 不在允許清單：{i}（若這是單租戶 Bot 的真實 issuer，請加入設定 teams_issuers）"),
            AuthError::BadAudience(a) => format!("aud 不是本 Bot 的 App ID：{a}"),
            AuthError::Expired { exp, now } => format!("token 已過期（exp={exp}, now={now}）"),
            AuthError::NotYetValid { nbf, now } => format!("token 尚未生效（nbf={nbf}, now={now}）"),
            AuthError::MissingServiceUrl => "token 沒有 serviceUrl claim".into(),
            AuthError::ServiceUrlMismatch { token, activity } => format!("token 的 serviceUrl（{token}）與 activity 的 serviceUrl（{activity}）不符"),
            AuthError::KeysUnavailable(e) => format!("取不到驗章金鑰：{e}"),
        }
    }
}

/// 驗證入站請求。`auth_header` 是 `Authorization` 標頭原值；`activity_service_url` 是 activity 根層的 `serviceUrl`。
pub async fn verify(auth_header: Option<&str>, activity_service_url: &str, s: &AuthSettings, keys: &dyn KeySource, now: i64) -> Result<Claims, AuthError> {
    let h = auth_header.map(str::trim).filter(|h| !h.is_empty()).ok_or(AuthError::MissingHeader)?;
    let token = match h.split_once(' ') {
        Some((scheme, t)) if scheme.eq_ignore_ascii_case("bearer") && !t.trim().is_empty() => t.trim(),
        _ => return Err(AuthError::NotBearer),
    };
    let parts: Vec<&str> = token.split('.').collect();
    let [h64, p64, s64] = parts[..] else { return Err(AuthError::Malformed("不是三段")) };
    let header: Value = decode_json(h64).ok_or(AuthError::Malformed("標頭"))?;
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or_default();
    if alg != "RS256" {
        return Err(AuthError::UnsupportedAlg(alg.to_string()));
    }
    let kid = header.get("kid").and_then(Value::as_str).filter(|k| !k.is_empty()).ok_or(AuthError::MissingKid)?;
    let sig = b64u_decode(s64).ok_or(AuthError::Malformed("簽章"))?;
    let payload: Value = decode_json(p64).ok_or(AuthError::Malformed("內容"))?;

    let mut set = keys.keys().await.map_err(AuthError::KeysUnavailable)?;
    if !set.iter().any(|k| k.kid == kid) {
        set = keys.refresh().await.map_err(AuthError::KeysUnavailable)?;
    }
    let jwk = set.iter().find(|k| k.kid == kid).ok_or_else(|| AuthError::UnknownKid(kid.to_string()))?;
    let n = b64u_decode(&jwk.n).ok_or(AuthError::BadSignature)?;
    let e = b64u_decode(&jwk.e).ok_or(AuthError::BadSignature)?;
    let signing_input = &token[..h64.len() + 1 + p64.len()];
    ring::signature::RsaPublicKeyComponents { n: &n, e: &e }
        .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, signing_input.as_bytes(), &sig)
        .map_err(|_| AuthError::BadSignature)?;

    let iss = payload.get("iss").and_then(Value::as_str).unwrap_or_default().to_string();
    if !s.effective_issuers().iter().any(|i| *i == iss) {
        return Err(AuthError::BadIssuer(iss));
    }
    let aud = match payload.get("aud") {
        Some(Value::String(a)) => vec![a.clone()],
        Some(Value::Array(v)) => v.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => vec![],
    };
    let app = s.app_id.trim();
    let Some(aud_ok) = aud.iter().find(|a| !app.is_empty() && a.eq_ignore_ascii_case(app)).cloned() else {
        return Err(AuthError::BadAudience(aud.join(",")));
    };
    let exp = payload.get("exp").and_then(Value::as_i64).ok_or(AuthError::Malformed("exp"))?;
    if now > exp + s.skew_secs {
        return Err(AuthError::Expired { exp, now });
    }
    let nbf = payload.get("nbf").and_then(Value::as_i64);
    if let Some(nbf) = nbf {
        if now + s.skew_secs < nbf {
            return Err(AuthError::NotYetValid { nbf, now });
        }
    }
    // Bot Framework SDK 用的 claim 名稱是小寫 `serviceurl`；官方文件寫 `serviceUrl`，兩者都接受。
    let svc = payload.get("serviceurl").or_else(|| payload.get("serviceUrl")).and_then(Value::as_str).ok_or(AuthError::MissingServiceUrl)?;
    if !same_service_url(svc, activity_service_url) {
        return Err(AuthError::ServiceUrlMismatch { token: svc.to_string(), activity: activity_service_url.to_string() });
    }
    log::debug!("Teams 入站驗證通過（iss={iss}）");
    Ok(Claims { iss, aud: aud_ok, exp, nbf, service_url: svc.to_string() })
}

/// 去掉結尾斜線後比對（不分大小寫）。
pub fn same_service_url(a: &str, b: &str) -> bool {
    let a = a.trim().trim_end_matches('/');
    !a.is_empty() && a.eq_ignore_ascii_case(b.trim().trim_end_matches('/'))
}

/// 不驗簽地讀 JWT payload 的 aud（字串或陣列）。只用來挑 Bot，絕不當作驗證結果。壞格式回空 Vec。
pub fn peek_audience(auth_header: Option<&str>) -> Vec<String> {
    let token = match auth_header.map(str::trim).and_then(|h| h.split_once(' ')) {
        Some((scheme, t)) if scheme.eq_ignore_ascii_case("bearer") => t.trim(),
        _ => return Vec::new(),
    };
    let parts: Vec<&str> = token.split('.').collect();
    let [_, p64, _] = parts[..] else { return Vec::new() };
    match decode_json(p64).as_ref().and_then(|p| p.get("aud")) {
        Some(Value::String(a)) => vec![a.clone()],
        Some(Value::Array(v)) => v.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn b64u_decode(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
}

fn decode_json(s: &str) -> Option<Value> {
    serde_json::from_slice(&b64u_decode(s)?).ok()
}

/// 抓 Bot Framework openid metadata → `jwks_uri` → 金鑰；24 小時快取，抓取失敗時沿用舊快取。
pub struct HttpKeySource {
    metadata_url: String,
    client: reqwest::Client,
    clock: Clock,
    cache: tokio::sync::Mutex<KeyCache>,
}

#[derive(Default)]
struct KeyCache {
    keys: Vec<Jwk>,
    fetched_at: Option<i64>,
    last_forced: Option<i64>,
}

impl HttpKeySource {
    pub fn new(metadata_url: &str, clock: Clock) -> Self {
        Self { metadata_url: metadata_url.to_string(), client: reqwest::Client::new(), clock, cache: tokio::sync::Mutex::new(KeyCache::default()) }
    }

    async fn get_json(&self, url: &str) -> Result<Value, String> {
        let res = self.client.get(url).timeout(std::time::Duration::from_secs(10)).send().await.map_err(|e| format!("連線失敗：{e}"))?;
        let status = res.status();
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        res.json().await.map_err(|e| format!("回應不是 JSON：{e}"))
    }

    async fn fetch(&self) -> Result<Vec<Jwk>, String> {
        let meta = self.get_json(&self.metadata_url).await?;
        let jwks_uri = meta.get("jwks_uri").and_then(Value::as_str).ok_or("openid metadata 沒有 jwks_uri")?;
        let set = self.get_json(jwks_uri).await?;
        let keys: Vec<Jwk> = serde_json::from_value(set.get("keys").cloned().unwrap_or(Value::Null)).map_err(|e| format!("金鑰格式錯誤：{e}"))?;
        if keys.is_empty() {
            return Err("金鑰集合是空的".into());
        }
        Ok(keys)
    }

    /// 重抓並寫入快取；失敗時有舊快取就沿用（記日誌），沒有才回錯。
    async fn refetch_into(&self, c: &mut KeyCache, now: i64) -> Result<Vec<Jwk>, String> {
        match self.fetch().await {
            Ok(keys) => {
                c.keys = keys.clone();
                c.fetched_at = Some(now);
                Ok(keys)
            }
            Err(e) if !c.keys.is_empty() => {
                log::warn!("Teams 驗章金鑰重抓失敗，沿用舊快取：{e}");
                Ok(c.keys.clone())
            }
            Err(e) => Err(e),
        }
    }
}

#[async_trait::async_trait]
impl KeySource for HttpKeySource {
    async fn keys(&self) -> Result<Vec<Jwk>, String> {
        let now = (self.clock)();
        let mut c = self.cache.lock().await;
        if !c.keys.is_empty() && c.fetched_at.is_some_and(|t| now - t < KEYS_TTL_SECS) {
            return Ok(c.keys.clone());
        }
        self.refetch_into(&mut c, now).await
    }

    async fn refresh(&self) -> Result<Vec<Jwk>, String> {
        let now = (self.clock)();
        let mut c = self.cache.lock().await;
        if c.last_forced.is_some_and(|t| now - t < FORCED_REFRESH_MIN_SECS) && !c.keys.is_empty() {
            return Ok(c.keys.clone());
        }
        c.last_forced = Some(now);
        self.refetch_into(&mut c, now).await
    }
}

#[cfg(any(test, feature = "testkit"))]
#[doc(hidden)]
pub mod testkit {
    //! 測試用：以固定的測試專用 RSA 金鑰（tests/fixtures，openssl 產生，非祕密）簽 JWT。
    use super::*;
    use ring::signature::{RsaKeyPair, RsaPublicKeyComponents, RSA_PKCS1_SHA256};

    pub const KEY_A: &str = include_str!("../tests/fixtures/teams_test_key_a.pk8.b64");
    pub const KEY_B: &str = include_str!("../tests/fixtures/teams_test_key_b.pk8.b64");

    fn b64u(b: &[u8]) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
    }
    fn pair(key: &str) -> RsaKeyPair {
        let der = base64::engine::general_purpose::STANDARD.decode(key.trim()).unwrap();
        RsaKeyPair::from_pkcs8(&der).unwrap()
    }

    pub fn jwk(key: &str, kid: &str) -> Jwk {
        let c: RsaPublicKeyComponents<Vec<u8>> = pair(key).public().into();
        Jwk { kty: "RSA".into(), kid: kid.into(), n: b64u(&c.n), e: b64u(&c.e), endorsements: vec!["msteams".into()] }
    }

    /// 用 `key` 簽 RS256（標頭照給的原樣編碼，方便測 alg 被換掉）。
    pub fn sign(key: &str, header: &Value, claims: &Value) -> String {
        let input = format!("{}.{}", b64u(header.to_string().as_bytes()), b64u(claims.to_string().as_bytes()));
        let kp = pair(key);
        let mut sig = vec![0u8; kp.public().modulus_len()];
        kp.sign(&RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), input.as_bytes(), &mut sig).unwrap();
        format!("{input}.{}", b64u(&sig))
    }

    pub fn unsigned(header: &Value, claims: &Value, sig: &[u8]) -> String {
        format!("{}.{}.{}", b64u(header.to_string().as_bytes()), b64u(claims.to_string().as_bytes()), b64u(sig))
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;
    use serde_json::json;

    const APP: &str = "c9e8c047-2a74-40a2-b28a-b162d5f5327c";
    const SVC: &str = "https://smba.trafficmanager.net/amer/";
    const NOW: i64 = 1_800_000_000;

    fn settings() -> AuthSettings {
        AuthSettings::new(APP, &[])
    }
    fn keys() -> StaticKeys {
        StaticKeys(vec![jwk(KEY_A, "kid-a")])
    }
    fn header() -> Value {
        json!({"alg":"RS256","kid":"kid-a","typ":"JWT"})
    }
    fn claims() -> Value {
        json!({"iss": DEFAULT_ISSUER, "aud": APP, "exp": NOW + 3600, "nbf": NOW - 10, "serviceurl": SVC})
    }
    fn bearer(t: &str) -> String {
        format!("Bearer {t}")
    }
    async fn check(token: &str) -> Result<Claims, AuthError> {
        verify(Some(&bearer(token)), SVC, &settings(), &keys(), NOW).await
    }
    fn with(mut c: Value, k: &str, v: Value) -> Value {
        c[k] = v;
        c
    }

    #[tokio::test]
    async fn a_valid_token_passes_and_returns_its_claims() {
        let t = sign(KEY_A, &header(), &claims());
        let c = check(&t).await.unwrap();
        assert_eq!((c.iss.as_str(), c.aud.as_str(), c.exp, c.nbf), (DEFAULT_ISSUER, APP, NOW + 3600, Some(NOW - 10)));
        // activity 的 serviceUrl 少了結尾斜線也算相同；claim 名稱 `serviceUrl` 寫法也接受
        let t = sign(KEY_A, &header(), &with(claims(), "serviceurl", json!("https://smba.trafficmanager.net/amer")));
        assert!(verify(Some(&bearer(&t)), SVC, &settings(), &keys(), NOW).await.is_ok());
        let mut c2 = claims();
        c2.as_object_mut().unwrap().remove("serviceurl");
        c2["serviceUrl"] = json!(SVC);
        assert!(check(&sign(KEY_A, &header(), &c2)).await.is_ok());
        // aud 也可能是陣列
        assert!(check(&sign(KEY_A, &header(), &with(claims(), "aud", json!(["other", APP])))).await.is_ok());
    }

    #[tokio::test]
    async fn a_signature_from_another_key_or_a_tampered_payload_is_rejected() {
        let t = sign(KEY_B, &header(), &claims());
        assert_eq!(check(&t).await.unwrap_err(), AuthError::BadSignature);
        let good = sign(KEY_A, &header(), &claims());
        let parts: Vec<&str> = good.split('.').collect();
        let forged_payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(with(claims(), "aud", json!("attacker")).to_string());
        assert_eq!(check(&format!("{}.{}.{}", parts[0], forged_payload, parts[2])).await.unwrap_err(), AuthError::BadSignature);
    }

    #[tokio::test]
    async fn an_unknown_kid_is_rejected_and_a_missing_kid_too() {
        let t = sign(KEY_A, &json!({"alg":"RS256","kid":"nope"}), &claims());
        assert_eq!(check(&t).await.unwrap_err(), AuthError::UnknownKid("nope".into()));
        let t = sign(KEY_A, &json!({"alg":"RS256"}), &claims());
        assert_eq!(check(&t).await.unwrap_err(), AuthError::MissingKid);
    }

    /// 金鑰剛輪替：第一次拿到的集合沒有這個 kid，refresh 後就有。
    #[tokio::test]
    async fn an_unknown_kid_triggers_one_refresh_of_the_key_set() {
        struct Rotating;
        #[async_trait::async_trait]
        impl KeySource for Rotating {
            async fn keys(&self) -> Result<Vec<Jwk>, String> {
                Ok(vec![jwk(KEY_B, "old")])
            }
            async fn refresh(&self) -> Result<Vec<Jwk>, String> {
                Ok(vec![jwk(KEY_B, "old"), jwk(KEY_A, "kid-a")])
            }
        }
        let t = sign(KEY_A, &header(), &claims());
        assert!(verify(Some(&bearer(&t)), SVC, &settings(), &Rotating, NOW).await.is_ok());
    }

    #[tokio::test]
    async fn a_wrong_issuer_is_rejected_unless_it_is_configured() {
        let t = sign(KEY_A, &header(), &with(claims(), "iss", json!("https://sts.windows.net/tid-1/")));
        let e = check(&t).await.unwrap_err();
        assert_eq!(e, AuthError::BadIssuer("https://sts.windows.net/tid-1/".into()));
        assert!(e.reason().contains("https://sts.windows.net/tid-1/"), "日誌要記下實際的 iss：{}", e.reason());
        let s = AuthSettings::new(APP, &[DEFAULT_ISSUER.into(), "https://sts.windows.net/tid-1/".into()]);
        assert!(verify(Some(&bearer(&t)), SVC, &s, &keys(), NOW).await.is_ok(), "可設定多個 issuer");
    }

    #[test]
    fn peek_audience_reads_string_and_array_and_ignores_garbage() {
        let tok = |aud: Value| bearer(&sign(KEY_A, &header(), &with(claims(), "aud", aud)));
        assert_eq!(peek_audience(Some(&tok(json!("app-1")))), vec!["app-1"]);
        assert_eq!(peek_audience(Some(&tok(json!(["x", "y"])))), vec!["x", "y"]);
        // 不驗簽：用別把金鑰簽的、過期的 token 也讀得到（它只拿來挑 Bot）。
        let expired = sign(KEY_B, &header(), &with(claims(), "exp", json!(1)));
        assert_eq!(peek_audience(Some(&bearer(&expired))), vec![APP]);
        assert_eq!(peek_audience(Some(&format!("bearer {}", sign(KEY_A, &header(), &claims())))), vec![APP], "scheme 不分大小寫");
        let no_aud = sign(KEY_A, &header(), &json!({"iss": DEFAULT_ISSUER}));
        for bad in [None, Some(""), Some("Bearer"), Some("Bearer a.b"), Some("Bearer a.!!!.c"), Some("Basic abc.def.ghi"), Some(bearer(&no_aud).as_str()), Some("Bearer a.bm90anNvbg.c")] {
            assert!(peek_audience(bad).is_empty(), "{bad:?}");
        }
        assert_eq!(peek_audience(Some(&tok(json!(5)))), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_wrong_audience_is_rejected() {
        let t = sign(KEY_A, &header(), &with(claims(), "aud", json!("another-bot")));
        assert_eq!(check(&t).await.unwrap_err(), AuthError::BadAudience("another-bot".into()));
        let t = sign(KEY_A, &header(), &with(claims(), "aud", json!(["x", "y"])));
        assert!(matches!(check(&t).await.unwrap_err(), AuthError::BadAudience(_)));
    }

    #[tokio::test]
    async fn expiry_and_not_before_allow_five_minutes_of_skew_and_no_more() {
        let ok_exp = sign(KEY_A, &header(), &with(claims(), "exp", json!(NOW - 299)));
        assert!(check(&ok_exp).await.is_ok());
        let late = sign(KEY_A, &header(), &with(claims(), "exp", json!(NOW - 301)));
        assert_eq!(check(&late).await.unwrap_err(), AuthError::Expired { exp: NOW - 301, now: NOW });
        let ok_nbf = sign(KEY_A, &header(), &with(claims(), "nbf", json!(NOW + 299)));
        assert!(check(&ok_nbf).await.is_ok());
        let early = sign(KEY_A, &header(), &with(claims(), "nbf", json!(NOW + 301)));
        assert_eq!(check(&early).await.unwrap_err(), AuthError::NotYetValid { nbf: NOW + 301, now: NOW });
        let mut no_exp = claims();
        no_exp.as_object_mut().unwrap().remove("exp");
        assert_eq!(check(&sign(KEY_A, &header(), &no_exp)).await.unwrap_err(), AuthError::Malformed("exp"));
    }

    #[tokio::test]
    async fn the_service_url_claim_must_match_the_activity() {
        let t = sign(KEY_A, &header(), &with(claims(), "serviceurl", json!("https://evil.example.com/")));
        assert_eq!(
            check(&t).await.unwrap_err(),
            AuthError::ServiceUrlMismatch { token: "https://evil.example.com/".into(), activity: SVC.into() }
        );
        let mut c = claims();
        c.as_object_mut().unwrap().remove("serviceurl");
        assert_eq!(check(&sign(KEY_A, &header(), &c)).await.unwrap_err(), AuthError::MissingServiceUrl);
    }

    #[tokio::test]
    async fn a_missing_or_malformed_header_is_rejected() {
        let t = sign(KEY_A, &header(), &claims());
        assert_eq!(verify(None, SVC, &settings(), &keys(), NOW).await.unwrap_err(), AuthError::MissingHeader);
        assert_eq!(verify(Some("  "), SVC, &settings(), &keys(), NOW).await.unwrap_err(), AuthError::MissingHeader);
        assert_eq!(verify(Some(&format!("Basic {t}")), SVC, &settings(), &keys(), NOW).await.unwrap_err(), AuthError::NotBearer);
        assert!(matches!(check("abc.def").await.unwrap_err(), AuthError::Malformed(_)));
        assert!(matches!(check("!!!.???.###").await.unwrap_err(), AuthError::Malformed(_)));
        // 「bearer」小寫也接受
        assert!(verify(Some(&format!("bearer {t}")), SVC, &settings(), &keys(), NOW).await.is_ok());
    }

    #[tokio::test]
    async fn alg_none_and_hs256_are_rejected_even_with_a_known_kid() {
        let none = unsigned(&json!({"alg":"none","kid":"kid-a"}), &claims(), b"");
        assert_eq!(check(&none).await.unwrap_err(), AuthError::UnsupportedAlg("none".into()));
        // HS256 用公鑰的 n 當 HMAC 金鑰的經典攻擊
        let hs = unsigned(&json!({"alg":"HS256","kid":"kid-a"}), &claims(), b"whatever");
        assert_eq!(check(&hs).await.unwrap_err(), AuthError::UnsupportedAlg("HS256".into()));
        let missing = unsigned(&json!({"kid":"kid-a"}), &claims(), b"x");
        assert_eq!(check(&missing).await.unwrap_err(), AuthError::UnsupportedAlg(String::new()));
    }

    #[tokio::test]
    async fn no_failure_reason_contains_the_token() {
        let cases = [
            sign(KEY_B, &header(), &claims()),
            sign(KEY_A, &json!({"alg":"RS256","kid":"zzz"}), &claims()),
            sign(KEY_A, &header(), &with(claims(), "iss", json!("x"))),
            sign(KEY_A, &header(), &with(claims(), "aud", json!("y"))),
            sign(KEY_A, &header(), &with(claims(), "exp", json!(1))),
            sign(KEY_A, &header(), &with(claims(), "serviceurl", json!("https://e/"))),
        ];
        for t in cases {
            let r = check(&t).await.unwrap_err().reason();
            let sig = t.rsplit('.').next().unwrap();
            assert!(!r.contains(&t) && !r.contains(sig) && !r.contains(t.split('.').nth(1).unwrap()), "{r}");
        }
    }

    // ---- HttpKeySource（wiremock）----
    use std::sync::atomic::{AtomicI64, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn clock(t: &Arc<AtomicI64>) -> Clock {
        let t = t.clone();
        Arc::new(move || t.load(Ordering::SeqCst))
    }
    async fn mount_ok(s: &MockServer, kid: &str, times: u64) {
        Mock::given(method("GET"))
            .and(path("/v1/.well-known/openidconfiguration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"issuer": DEFAULT_ISSUER, "jwks_uri": format!("{}/v1/.well-known/keys", s.uri())})))
            .expect(times)
            .mount(s)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/.well-known/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys": [jwk(KEY_A, kid)]})))
            .expect(times)
            .mount(s)
            .await;
    }

    #[tokio::test]
    async fn http_keys_are_fetched_via_metadata_and_cached_for_24_hours() {
        let s = MockServer::start().await;
        mount_ok(&s, "kid-a", 2).await;
        let t = Arc::new(AtomicI64::new(NOW));
        let src = HttpKeySource::new(&format!("{}/v1/.well-known/openidconfiguration", s.uri()), clock(&t));
        assert_eq!(src.keys().await.unwrap()[0].kid, "kid-a");
        t.store(NOW + KEYS_TTL_SECS - 1, Ordering::SeqCst);
        assert_eq!(src.keys().await.unwrap().len(), 1, "24 小時內用快取");
        t.store(NOW + KEYS_TTL_SECS + 1, Ordering::SeqCst);
        assert_eq!(src.keys().await.unwrap().len(), 1, "過了 24 小時重抓（expect 2 次）");
    }

    #[tokio::test]
    async fn http_keys_fall_back_to_the_old_cache_when_a_refetch_fails() {
        let s = MockServer::start().await;
        mount_ok(&s, "kid-a", 1).await;
        let t = Arc::new(AtomicI64::new(NOW));
        let src = HttpKeySource::new(&format!("{}/v1/.well-known/openidconfiguration", s.uri()), clock(&t));
        src.keys().await.unwrap();
        s.reset().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(500)).mount(&s).await;
        t.store(NOW + KEYS_TTL_SECS + 10, Ordering::SeqCst);
        assert_eq!(src.keys().await.unwrap()[0].kid, "kid-a", "抓不到就沿用舊快取");
        let fresh = HttpKeySource::new(&format!("{}/v1/.well-known/openidconfiguration", s.uri()), clock(&t));
        assert!(fresh.keys().await.is_err(), "沒有快取又抓不到才失敗");
    }

    #[tokio::test]
    async fn forced_refresh_refetches_but_at_most_once_per_five_minutes() {
        let s = MockServer::start().await;
        mount_ok(&s, "kid-a", 3).await;
        let t = Arc::new(AtomicI64::new(NOW));
        let src = HttpKeySource::new(&format!("{}/v1/.well-known/openidconfiguration", s.uri()), clock(&t));
        src.keys().await.unwrap(); // 1
        src.refresh().await.unwrap(); // 2：強制
        t.store(NOW + FORCED_REFRESH_MIN_SECS - 1, Ordering::SeqCst);
        src.refresh().await.unwrap(); // 不重抓
        t.store(NOW + FORCED_REFRESH_MIN_SECS + 1, Ordering::SeqCst);
        src.refresh().await.unwrap(); // 3
    }
}
