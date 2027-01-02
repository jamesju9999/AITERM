//! 測試人員用的網頁：自己的埠、自己的登入，和 `/v1` 完全分開。
//! 這裡只做登入、權限與轉接，規則都在 `aiterm_intake_core::testing`。
use crate::routes::api_error;
use crate::state::AppState;
use crate::test_report::{self, shots_dir};
use crate::tls::PeerAddr;
use aiterm_core::share::backoff::AuthBackoff;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::testing::{self, cases, defects, next, notify, people, rounds, rules::FixReport, shots, Actor, Content, Error};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, Query, Request, State};
use axum::http::{header, request::Parts, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use people::TeamRole;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

const KEY: &str = "testing_web";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// 要聽的網卡位址。
    pub bind: String,
    pub port: u16,
    /// 測試人員在瀏覽器看到的網址，例如 `https://test.example.com`。
    pub public_url: String,
    /// 前面有反向代理：以 HTTP 提供，只聽本機。
    pub proxy: bool,
    /// 憑證檔；空白＝沿用 server 的憑證。
    pub cert: String,
    pub key: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { enabled: false, bind: "127.0.0.1".into(), port: 8460, public_url: String::new(), proxy: false, cert: String::new(), key: String::new() }
    }
}

/// 檢查過的設定。
#[derive(Clone)]
struct Ready {
    addr: SocketAddr,
    tls: bool,
    origin: String,
    host: String,
    proxy: bool,
}

fn loopback(host: &str) -> bool {
    host == "localhost" || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|i| i.is_loopback())
}

fn check(c: &Config) -> Result<Ready, String> {
    let ip: IpAddr = c.bind.trim().parse().map_err(|_| "「要聽的位址」要填這台主機的 IP，例如 127.0.0.1".to_string())?;
    if c.port == 0 {
        return Err("請填寫埠".into());
    }
    let url = reqwest::Url::parse(c.public_url.trim()).map_err(|_| "請填寫對外網址，例如 https://test.example.com".to_string())?;
    let host = url.host_str().unwrap_or("").to_string();
    if host.is_empty() || url.path() != "/" || url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() {
        return Err("對外網址只要填到主機與埠，例如 https://test.example.com:8460".into());
    }
    let secure = match url.scheme() {
        "https" => true,
        // 只在這台電腦上試用：不會經過網路。
        "http" if loopback(&host) && ip.is_loopback() => false,
        _ => return Err("對外網址要以 https:// 開頭；只在這台主機上試用時可以填 http://127.0.0.1:埠".into()),
    };
    if c.proxy && !ip.is_loopback() {
        return Err("放在反向代理後面時，只能聽 127.0.0.1".into());
    }
    if c.cert.trim().is_empty() != c.key.trim().is_empty() {
        return Err("憑證檔與金鑰檔要一起填".into());
    }
    Ok(Ready { addr: (ip, c.port).into(), tls: secure && !c.proxy, origin: url.origin().ascii_serialization(), host: url.port().map_or(host.clone(), |p| format!("{host}:{p}")), proxy: c.proxy })
}

pub async fn config(st: &AppState) -> Config {
    aiterm_intake_core::store::get_setting(&st.pools.intake, KEY).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// 停用時可以先存沒填完的內容。
pub async fn save(st: &Arc<AppState>, c: &Config) -> Result<(), String> {
    if c.enabled {
        check(c)?;
        identity(st, c)?;
    }
    aiterm_intake_core::store::set_setting(&st.pools.intake, KEY, &serde_json::to_string(c).unwrap_or_default()).await.map_err(|e| e.to_string())?;
    reload(st).await;
    Ok(())
}

/// 通知裡附的網址；沒有開啟就是空的。
pub async fn address(st: &AppState) -> String {
    let c = config(st).await;
    if c.enabled { check(&c).map(|r| r.origin).unwrap_or_default() } else { String::new() }
}

/// 測試人員的登入網址。密碼放在 `#` 後面，不會進到任何 server 的紀錄。
pub async fn link(st: &AppState, token: &str) -> Result<String, String> {
    let c = config(st).await;
    if !c.enabled {
        return Err("請先啟用測試網頁".into());
    }
    Ok(format!("{}/#login={token}", check(&c)?.origin))
}

fn identity(st: &AppState, c: &Config) -> Result<crate::tls::Identity, String> {
    if c.cert.trim().is_empty() {
        return st.identity.get().map(|i| i.duplicate()).ok_or_else(|| "server 還沒有憑證".into());
    }
    let id = crate::tls::from_files(c.cert.trim().as_ref(), c.key.trim().as_ref()).map_err(|e| format!("憑證讀不到：{e}"))?;
    id.server_config().map_err(|e| format!("憑證和金鑰無法使用，請確認兩個檔案是同一組：{e}"))?;
    Ok(id)
}

#[derive(Default)]
pub struct TestWeb {
    running: parking_lot::Mutex<Option<(tokio::task::JoinHandle<()>, tokio::sync::oneshot::Sender<()>, Arc<AtomicBool>)>>,
    error: parking_lot::Mutex<Option<String>>,
    reloading: tokio::sync::Mutex<()>,
}

impl TestWeb {
    /// 開不起來的原因。
    pub fn error(&self) -> Option<String> {
        self.error.lock().clone()
    }
    pub fn running(&self) -> bool {
        self.running.lock().as_ref().is_some_and(|r| !r.0.is_finished())
    }
}

pub async fn stop(st: &AppState) {
    let old = st.test_web.running.lock().take();
    if let Some((task, tx, on)) = old {
        // 已經連上的連線不會跟著斷：先讓它們一律被拒絕。
        on.store(false, Ordering::SeqCst);
        drop(tx);
        task.abort();
        let _ = task.await;
    }
}

/// 依設定（重新）啟動；失敗只記下原因，不影響 server 其他功能。
pub async fn reload(st: &Arc<AppState>) {
    let _one = st.test_web.reloading.lock().await;
    stop(st).await;
    *st.test_web.error.lock() = None;
    let c = config(st).await;
    if !c.enabled {
        return;
    }
    if let Err(e) = start(st, &c).await {
        log::error!("測試網頁無法啟動：{e}");
        *st.test_web.error.lock() = Some(e);
    }
}

async fn start(st: &Arc<AppState>, c: &Config) -> Result<(), String> {
    let ready = check(c)?;
    let id = if ready.tls { Some(identity(st, c)?) } else { None };
    let listener = tokio::net::TcpListener::bind(ready.addr).await.map_err(|e| format!("無法使用 {}：{e}", ready.addr))?;
    let on = Arc::new(AtomicBool::new(true));
    let app = router(Arc::new(Web { st: st.clone(), at: ready, on: on.clone(), backoff: AuthBackoff::new() }));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        match id {
            Some(id) => crate::tls::serve(listener, app, id, rx).await,
            None => {
                let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(async { rx.await.unwrap_or(()) }).await;
            }
        }
    });
    *st.test_web.running.lock() = Some((task, tx, on));
    Ok(())
}

// ---- 每個請求 ----

struct Web {
    st: Arc<AppState>,
    at: Ready,
    on: Arc<AtomicBool>,
    backoff: AuthBackoff,
}

impl Web {
    fn secure(&self) -> bool {
        self.at.origin.starts_with("https:")
    }
    fn cookie_name(&self) -> &'static str {
        if self.secure() { "__Host-aiterm-test" } else { "aiterm-test" }
    }
    fn cookie(&self, value: &str, age: i64) -> HeaderValue {
        let secure = if self.secure() { "; Secure" } else { "" };
        HeaderValue::from_str(&format!("{}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={age}{secure}", self.cookie_name())).unwrap_or(HeaderValue::from_static(""))
    }
    fn token<'a>(&self, h: &'a HeaderMap) -> Option<&'a str> {
        h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).filter_map(|p| p.trim().split_once('=')).find(|(k, _)| *k == self.cookie_name()).map(|(_, v)| v)
    }
    async fn done(&self, me: &Actor, action: &str, id: &str) {
        crate::audit::record(&self.st.pools.server, &format!("測試：{}", me.name), &format!("testing.{action}"), id).await;
        self.st.events.changed();
    }
}

pub(crate) fn fail(e: Error) -> Response {
    match e {
        Error::NotFound => api_error(StatusCode::NOT_FOUND, "找不到，可能已經刪除"),
        Error::Forbidden => api_error(StatusCode::FORBIDDEN, "你沒有權限做這件事"),
        Error::Invalid(m) => api_error(StatusCode::BAD_REQUEST, &m),
        Error::Conflict(m) => api_error(StatusCode::CONFLICT, &m),
        Error::Db(e) => {
            log::error!("測試中心的資料庫錯誤：{e}");
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "資料庫暫時無法使用，請稍後再試")
        }
    }
}

struct Fail(Error);
impl<E: Into<Error>> From<E> for Fail {
    fn from(e: E) -> Self {
        Fail(e.into())
    }
}
impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        fail(self.0)
    }
}
type Out = Result<Json<Value>, Fail>;
type W = State<Arc<Web>>;

fn ok() -> Out {
    Ok(Json(json!({"ok": true})))
}

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'";

/// 網址不對、別的網站送來的寫入一律拒絕；每個回應都加上安全標頭。
async fn guard(State(w): W, req: Request, next: Next) -> Response {
    let (host, origin) = {
        let text = |k: header::HeaderName| req.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        (text(header::HOST), text(header::ORIGIN))
    };
    let mut res = if !w.on.load(Ordering::SeqCst) {
        api_error(StatusCode::SERVICE_UNAVAILABLE, "測試網頁已關閉")
    } else if !host.eq_ignore_ascii_case(&w.at.host) {
        api_error(StatusCode::MISDIRECTED_REQUEST, "請使用管理員提供的網址開啟")
    } else if req.method() != Method::GET && origin != w.at.origin {
        api_error(StatusCode::FORBIDDEN, "請求的來源不正確")
    } else {
        let seen = (req.method() == Method::GET && ["/api/me", "/api/projects/", "/api/rounds/"].iter().any(|p| req.uri().path().starts_with(p))).then(|| req.headers().get(header::IF_NONE_MATCH).cloned());
        let res = next.run(req).await;
        match seen {
            Some(seen) if res.status() == StatusCode::OK && res.headers().get(header::CONTENT_TYPE).is_some_and(|t| t == "application/json") => unchanged(res, seen).await,
            _ => res,
        }
    };
    let out = res.headers_mut();
    for (k, v) in [(header::CACHE_CONTROL, "no-store"), (header::X_FRAME_OPTIONS, "DENY"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"), (header::REFERRER_POLICY, "no-referrer"), (header::CONTENT_SECURITY_POLICY, CSP)] {
        out.insert(k, HeaderValue::from_static(v));
    }
    res
}

/// 畫面每 10 秒重讀一次；內容沒變就只回 304，不重送整份。
async fn unchanged(res: Response, seen: Option<HeaderValue>) -> Response {
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else { return api_error(StatusCode::INTERNAL_SERVER_ERROR, "讀取失敗，請再試一次") };
    let tag = HeaderValue::from_str(&format!("\"{:x}\"", Sha256::digest(&bytes))).expect("十六進位");
    let same = seen.is_some_and(|s| s == tag);
    parts.headers.insert(header::ETAG, tag);
    if !same {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    }
    parts.status = StatusCode::NOT_MODIFIED;
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::empty())
}

/// 已登入的測試帳號。
struct Me(Actor);

impl FromRequestParts<Arc<Web>> for Me {
    type Rejection = Response;
    async fn from_request_parts(p: &mut Parts, w: &Arc<Web>) -> Result<Self, Response> {
        let no = || api_error(StatusCode::UNAUTHORIZED, "請重新登入");
        let token = w.token(&p.headers).ok_or_else(no)?;
        people::session(&w.st.pools.intake, token).await.map_err(fail)?.map(Me).ok_or_else(no)
    }
}

/// 來源 IP。有反向代理時看它加的最後一筆；前面幾筆是對方自己能寫的。
struct Ip(IpAddr);

impl FromRequestParts<Arc<Web>> for Ip {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(p: &mut Parts, w: &Arc<Web>) -> Result<Self, Self::Rejection> {
        let peer = p.extensions.get::<PeerAddr>().map(|a| a.0.ip()).or_else(|| p.extensions.get::<ConnectInfo<SocketAddr>>().map(|a| a.0.ip())).unwrap_or(IpAddr::from([0, 0, 0, 0]));
        let forwarded = || p.headers.get_all("x-forwarded-for").iter().next_back()?.to_str().ok()?.rsplit(',').next()?.trim().parse().ok();
        Ok(Ip(if w.at.proxy { forwarded().unwrap_or(peer) } else { peer }))
    }
}

impl Web {
    /// 這個人在專案裡的角色；不是負責的測試組就當作不存在。
    async fn role(&self, pid: &str, me: &Actor) -> Result<TeamRole, Error> {
        if !crate::routes_data::project_list(&self.st).await.iter().any(|p| p.id == pid) {
            return Err(Error::NotFound);
        }
        people::role(&self.st.pools.intake, pid, &me.id).await?.ok_or(Error::NotFound)
    }
    async fn next(&self, pid: &str, me: &Actor, lead: bool) -> Result<next::Next, Error> {
        next::of(&self.st.pools.intake, pid, next::Viewer::Tester { id: &me.id, lead }).await
    }
    async fn lead(&self, pid: &str, me: &Actor) -> Result<(), Error> {
        if self.role(pid, me).await? == TeamRole::Lead { Ok(()) } else { Err(Error::Forbidden) }
    }
    async fn project_name(&self, pid: &str) -> String {
        crate::routes_data::project_list(&self.st).await.into_iter().find(|p| p.id == pid).map(|p| p.name).unwrap_or_default()
    }
    async fn round(&self, id: &str, me: &Actor) -> Result<(rounds::Round, bool), Error> {
        let r = rounds::find(&self.st.pools.intake, id).await?;
        let lead = self.role(&r.project_id, me).await? == TeamRole::Lead;
        Ok((r, lead))
    }
    async fn item(&self, id: &str, me: &Actor) -> Result<bool, Error> {
        let i = rounds::find_item(&self.st.pools.intake, id).await?;
        Ok(self.round(&i.round_id, me).await?.1)
    }
}

// ---- 登入 ----

#[derive(Deserialize)]
struct Login {
    token: String,
    /// 只看是誰的，不使用連結。
    #[serde(default)]
    peek: bool,
}

async fn login(State(w): W, Ip(ip): Ip, Json(b): Json<Login>) -> Response {
    if !w.backoff.delay_for(ip, Instant::now()).is_zero() {
        // 真的等：連續猜的人會越來越慢。
        tokio::time::sleep(w.backoff.delay_for(ip, Instant::now())).await;
    }
    let pool = &w.st.pools.intake;
    let bad = || {
        w.backoff.record_failure(ip, Instant::now());
        api_error(StatusCode::UNAUTHORIZED, "這個登入連結已經用過、過期或被新的取代，請向管理員要一個新的")
    };
    if b.peek {
        return match people::link_owner(pool, &b.token).await {
            Ok(Some(name)) => Json(json!({"name": name})).into_response(),
            Ok(None) => bad(),
            Err(e) => fail(e),
        };
    }
    match people::redeem(pool, &b.token, &ip.to_string()).await {
        Ok(Some((me, session))) => {
            w.backoff.record_success(ip);
            w.done(&me, "login", &ip.to_string()).await;
            ([(header::SET_COOKIE, w.cookie(&session, people::IDLE))], Json(json!({"ok": true}))).into_response()
        }
        Ok(None) => bad(),
        Err(e) => fail(e),
    }
}

async fn logout(State(w): W, headers: HeaderMap) -> Response {
    if let Some(t) = w.token(&headers) {
        let _ = people::logout(&w.st.pools.intake, t).await;
    }
    ([(header::SET_COOKIE, w.cookie("", 0))], Json(json!({"ok": true}))).into_response()
}

// ---- 讀取 ----

async fn me(State(w): W, Me(me): Me, headers: HeaderMap) -> Result<Response, Fail> {
    let all = crate::routes_data::project_list(&w.st).await;
    let mut projects = Vec::new();
    let mine = people::projects_of(&w.st.pools.intake, &me.id).await?;
    let unreachable = match mine.first() { Some((pid, _)) => notify::unreachable(&w.st.pools.intake, pid).await?.contains(&me.id), None => false };
    // 管理員還沒設定機器人、或由管理員指定的，本人處理不了，就不提醒。
    let unreachable = unreachable && notify::can_fix(&crate::integration::hub(&w.st), &me.id).await?;
    for (pid, role) in mine {
        let Some(p) = all.iter().find(|p| p.id == pid) else { continue };
        let latest = rounds::latest_one(&w.st.pools.intake, &pid).await?;
        let active = latest.as_ref().filter(|r| r.round.active());
        projects.push(json!({"id": pid, "name": p.name, "role": role, "team": people::team_name(&w.st.pools.intake, &pid).await?, "active": active, "latest": latest, "next": w.next(&pid, &me, role == TeamRole::Lead).await?}));
    }
    // 有在使用就重新計算 30 天，不會用到一半被登出。
    let token = w.token(&headers);
    let cookie = token.map(|t| w.cookie(t, people::IDLE));
    let since = match token { Some(t) => people::session_since(&w.st.pools.intake, t).await?, None => None };
    let mut res = Json(json!({"me": me, "since": since, "unreachable": unreachable, "projects": projects})).into_response();
    if let Some(c) = cookie {
        res.headers_mut().insert(header::SET_COOKIE, c);
    }
    Ok(res)
}

async fn my_notify(State(w): W, Me(me): Me) -> Out {
    Ok(Json(notify::mine(&crate::integration::hub(&w.st), &me.id).await?))
}

async fn change_notify(State(w): W, Me(me): Me, Json(b): Json<notify::Mine>) -> Out {
    let hub = crate::integration::hub(&w.st);
    let out = crate::integration::relisten(&w.st, notify::change(&hub, &me, b)).await?;
    w.done(&me, "notify", &me.id).await;
    Ok(Json(out))
}

async fn project(State(w): W, Me(me): Me, Path(pid): Path<String>) -> Out {
    let role = w.role(&pid, &me).await?;
    let pool = &w.st.pools.intake;
    Ok(Json(json!({
        "id": pid, "name": w.project_name(&pid).await, "role": role, "settings": testing::settings(pool, &pid).await, "rounds": rounds::list(pool, &pid).await?,
        "cases": cases::list(pool, &pid).await?, "changes": cases::changes(pool, &pid).await?, "defects": defects::list(pool, &pid).await?, "retest": rounds::retest_state(pool, &pid).await?, "next": w.next(&pid, &me, role == TeamRole::Lead).await?,
    })))
}

async fn round(State(w): W, Me(me): Me, Path(id): Path<String>) -> Out {
    let (r, lead) = w.round(&id, &me).await?;
    let pool = &w.st.pools.intake;
    let set = testing::settings(pool, &r.project_id).await;
    Ok(Json(json!({"project": w.project_name(&r.project_id).await, "lead": lead, "account_note": set.account_note, "update_note": set.update_note, "unreachable": notify::unreachable(pool, &r.project_id).await?, "round": rounds::view(pool, &id).await?, "retest": rounds::retest_state(pool, &r.project_id).await?, "next": w.next(&r.project_id, &me, lead).await?})))
}

async fn history(State(w): W, Me(me): Me, Path(id): Path<String>) -> Out {
    let pool = &w.st.pools.intake;
    w.role(&defects::find(pool, &id).await?.project_id, &me).await?;
    Ok(Json(json!(testing::history(pool, &id).await?)))
}

#[derive(Deserialize)]
pub struct ReportQuery {
    pub format: String,
    #[serde(default)]
    pub lang: String,
}

pub(crate) fn download(f: test_report::File) -> Response {
    // 檔名可能有中文：用 RFC 5987 的寫法，另附只有英數的備用名稱。
    let plain: String = f.name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    let full: String = f.name.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let name = HeaderValue::from_str(&format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{full}")).unwrap_or(HeaderValue::from_static("attachment"));
    ([(header::CONTENT_TYPE, HeaderValue::from_static(f.mime)), (header::CONTENT_DISPOSITION, name)], f.bytes).into_response()
}

async fn report(State(w): W, Me(me): Me, Path(id): Path<String>, Query(q): Query<ReportQuery>) -> Result<Response, Fail> {
    let (r, _) = w.round(&id, &me).await?;
    Ok(download(test_report::render(&w.st, &id, &w.project_name(&r.project_id).await, &q.format, q.lang != "en").await?))
}

pub(crate) async fn shot(st: &AppState, s: &shots::Shot) -> Result<Response, Error> {
    let bytes = tokio::fs::read(shots::path(&shots_dir(st), &s.id)).await.map_err(|_| Error::NotFound)?;
    let mime = if s.mime == "image/png" { "image/png" } else { "image/jpeg" };
    Ok(([(header::CONTENT_TYPE, mime), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response())
}

async fn file(State(w): W, Me(me): Me, Path(id): Path<String>) -> Result<Response, Fail> {
    let (s, pid) = shots::find(&w.st.pools.intake, &id).await?;
    w.role(&pid, &me).await?;
    Ok(shot(&w.st, &s).await?)
}

// ---- 輪次 ----

async fn new_round(State(w): W, Me(me): Me, Path(pid): Path<String>, Json(b): Json<rounds::NewRound>) -> Out {
    w.lead(&pid, &me).await?;
    let id = rounds::create(&w.st.pools.intake, &pid, &b, None, &me).await?;
    w.done(&me, "round.create", &id).await;
    Ok(Json(json!({"id": id})))
}

#[derive(Deserialize)]
struct Intro {
    intro: String,
}

/// 負責人修改系統簡介；其他設定只有管理員能改。
async fn put_intro(State(w): W, Me(me): Me, Path(pid): Path<String>, Json(b): Json<Intro>) -> Out {
    w.lead(&pid, &me).await?;
    let pool = &w.st.pools.intake;
    let set = testing::Settings { intro: b.intro, ..testing::settings(pool, &pid).await };
    testing::save_settings(pool, &pid, &set).await?;
    w.done(&me, "intro", &pid).await;
    ok()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RoundBody {
    version: String,
    url: String,
    summary: String,
    days: i64,
    reason: String,
    rev: i64,
    items: Vec<Content>,
    case_ids: Vec<String>,
    item_ids: Vec<String>,
    to: Option<String>,
    actual: String,
    content: Content,
}

async fn round_act(State(w): W, Me(me): Me, Path((id, act)): Path<(String, String)>, Json(b): Json<RoundBody>) -> Out {
    let (r, lead) = w.round(&id, &me).await?;
    let pool = &w.st.pools.intake;
    if !lead && !matches!(act.as_str(), "items" | "done" | "defects") {
        return Err(Fail(Error::Forbidden));
    }
    let mut out = json!({"ok": true});
    match act.as_str() {
        "open" => rounds::open(pool, &id, &b.version, &b.url, &b.summary, &me).await?,
        "extend" => rounds::extend(pool, &id, b.days, &b.reason, &me).await?,
        "cancel" => rounds::cancel(pool, &id, &b.reason, &me).await?,
        "submit" => out = json!({"conclusion": rounds::submit(pool, &id, b.rev, &w.project_name(&r.project_id).await, &me).await?}),
        "assign" => rounds::assign(pool, &id, &b.item_ids, b.to.as_deref(), &b.reason, &me).await?,
        "items" => rounds::add_items(pool, &id, &b.case_ids, &b.items, lead, &me).await?,
        "done" => rounds::done(pool, &id, &me).await?,
        "defects" => out = json!({"id": defects::report_extra(pool, &id, &b.content, &b.actual, &me).await?}),
        "retest-round" => {
            let new = rounds::NewRound { summary: b.summary, url: r.url.clone(), ..Default::default() };
            out = json!({"id": rounds::create(pool, &r.project_id, &new, Some(&id), &me).await?});
        }
        _ => return Err(Fail(Error::NotFound)),
    }
    w.done(&me, &format!("round.{act}"), &id).await;
    Ok(Json(out))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ItemBody {
    accept: bool,
    rev: i64,
    result: String,
    actual: String,
    reason: String,
    content: Content,
}

async fn item_act(State(w): W, Me(me): Me, Path((id, act)): Path<(String, String)>, Json(b): Json<ItemBody>) -> Out {
    let lead = w.item(&id, &me).await?;
    let pool = &w.st.pools.intake;
    match act.as_str() {
        "judge" => rounds::judge(pool, &id, b.rev, &b.result, &b.actual, &me).await?,
        "skip" => rounds::skip(pool, &id, b.rev, &b.reason, lead, &me).await?,
        "claim" => rounds::claim(pool, &id, b.rev, &me).await?,
        "retest" | "edit" | "remove" | "skip-decide" if !lead => return Err(Fail(Error::Forbidden)),
        "retest" => rounds::retest(pool, &id, b.rev, &b.reason, &me).await?,
        "edit" => rounds::edit_item(pool, &id, b.rev, &b.content, &b.reason, &me).await?,
        "skip-decide" => rounds::decide_skip(pool, &id, b.rev, b.accept, &b.reason, &me).await?,
        "remove" => rounds::remove_item(pool, &id).await?,
        _ => return Err(Fail(Error::NotFound)),
    }
    w.done(&me, &format!("item.{act}"), &id).await;
    ok()
}

// ---- 缺陷與案例 ----

#[derive(Deserialize, Default)]
#[serde(default)]
struct DefectBody {
    accept: bool,
    reason: String,
    hold: FixReport,
}

async fn defect_act(State(w): W, Me(me): Me, Path((id, act)): Path<(String, String)>, Json(b): Json<DefectBody>) -> Out {
    let pool = &w.st.pools.intake;
    w.lead(&defects::find(pool, &id).await?.project_id, &me).await?;
    match act.as_str() {
        "dismiss" => defects::dismiss(pool, &id, &b.reason, &me).await?,
        "decide" => defects::decide(pool, &id, b.accept, &b.reason, &me).await?,
        "hold" => defects::hold(pool, &id, &b.hold, &me).await?,
        "resume" => defects::resume(pool, &id, &b.reason, &me).await?,
        "to-case" => {
            defects::to_case(pool, &id, &me).await?;
        }
        _ => return Err(Fail(Error::NotFound)),
    }
    w.done(&me, &format!("defect.{act}"), &id).await;
    ok()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CaseBody {
    content: Content,
    every_round: bool,
    version: i64,
    status: String,
    reason: String,
    accept: bool,
    change: Option<i64>,
}

async fn new_case(State(w): W, Me(me): Me, Path(pid): Path<String>, Json(b): Json<CaseBody>) -> Out {
    let lead = w.role(&pid, &me).await? == TeamRole::Lead;
    let id = cases::create(&w.st.pools.intake, &pid, &b.content, b.every_round, lead, &me).await?;
    w.done(&me, "case.create", &id).await;
    Ok(Json(json!({"id": id})))
}

async fn case_act(State(w): W, Me(me): Me, Path((id, act)): Path<(String, String)>, Json(b): Json<CaseBody>) -> Out {
    let pool = &w.st.pools.intake;
    let lead = w.role(&cases::find(pool, &id).await?.project_id, &me).await? == TeamRole::Lead;
    match act.as_str() {
        "suggest" => cases::suggest(pool, &id, &b.content, &b.reason, &me).await?,
        "update" | "decide" if !lead => return Err(Fail(Error::Forbidden)),
        "update" => cases::update(pool, &id, b.version, &b.content, b.every_round, &b.status, &me).await?,
        "decide" => cases::decide(pool, &id, b.change, b.accept, &b.reason, &me).await?,
        _ => return Err(Fail(Error::NotFound)),
    }
    w.done(&me, &format!("case.{act}"), &id).await;
    ok()
}

// ---- 截圖 ----

#[derive(Deserialize)]
struct Upload {
    owner: String,
    id: String,
    #[serde(default)]
    name: String,
}

async fn upload(State(w): W, Me(me): Me, Query(q): Query<Upload>, body: Bytes) -> Out {
    let pool = &w.st.pools.intake;
    match q.owner.as_str() {
        "item" => {
            w.item(&q.id, &me).await?;
        }
        "defect" => {
            w.role(&defects::find(pool, &q.id).await?.project_id, &me).await?;
        }
        _ => return Err(Fail(Error::NotFound)),
    }
    let s = shots::add(pool, &shots_dir(&w.st), &q.owner, &q.id, &q.name, body.to_vec(), &me).await?;
    w.done(&me, "file.add", &s.id).await;
    Ok(Json(json!(s)))
}

async fn remove_file(State(w): W, Me(me): Me, Path(id): Path<String>) -> Out {
    let (_, pid) = shots::find(&w.st.pools.intake, &id).await?;
    w.role(&pid, &me).await?;
    shots::remove(&w.st.pools.intake, &shots_dir(&w.st), &id, &me).await?;
    w.done(&me, "file.remove", &id).await;
    ok()
}

fn asset(mime: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime)], body).into_response()
}

fn router(w: Arc<Web>) -> Router {
    Router::new()
        .route("/", get(|| async { asset("text/html; charset=utf-8", include_str!("test_web/index.html")) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", include_str!("test_web/app.js")) }))
        .route("/words.js", get(|| async { asset("text/javascript; charset=utf-8", include_str!("test_web/words.js")) }))
        .route("/icon.png", get(|| async { ([(header::CONTENT_TYPE, "image/png")], include_bytes!("test_web/icon.png").as_slice()) }))
        .route("/app.css", get(|| async { asset("text/css; charset=utf-8", include_str!("test_web/app.css")) }))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me))
        .route("/api/notify", get(my_notify).post(change_notify))
        .route("/api/projects/{pid}", get(project))
        .route("/api/projects/{pid}/rounds", post(new_round))
        .route("/api/projects/{pid}/intro", post(put_intro))
        .route("/api/projects/{pid}/cases", post(new_case))
        .route("/api/rounds/{id}", get(round))
        .route("/api/rounds/{id}/report", get(report))
        .route("/api/rounds/{id}/{act}", post(round_act))
        .route("/api/items/{id}/{act}", post(item_act))
        .route("/api/defects/{id}", get(history))
        .route("/api/defects/{id}/{act}", post(defect_act))
        .route("/api/cases/{id}/{act}", post(case_act))
        .route("/api/files", post(upload).layer(DefaultBodyLimit::max(shots::MAX_BYTES + 1)))
        .route("/api/files/{id}", get(file))
        .route("/api/files/{id}/remove", post(remove_file))
        .fallback(|| async { api_error(StatusCode::NOT_FOUND, "找不到這個頁面") })
        .layer(middleware::from_fn_with_state(w.clone(), guard))
        .with_state(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(bind: &str, url: &str, proxy: bool) -> Config {
        Config { enabled: true, bind: bind.into(), public_url: url.into(), proxy, ..Default::default() }
    }

    #[test]
    fn plain_http_never_leaves_this_machine() {
        assert!(check(&cfg("127.0.0.1", "http://127.0.0.1:8460", false)).is_ok_and(|r| !r.tls));
        assert!(check(&cfg("10.0.0.5", "http://127.0.0.1:8460", false)).is_err());
        assert!(check(&cfg("127.0.0.1", "http://test.example.com", false)).is_err());
        assert!(check(&cfg("10.0.0.5", "https://test.example.com", true)).is_err(), "反向代理後面只聽本機");
        let r = check(&cfg("127.0.0.1", "https://test.example.com/", true)).unwrap();
        assert_eq!((r.tls, r.origin.as_str(), r.host.as_str()), (false, "https://test.example.com", "test.example.com"));
        let r = check(&cfg("10.0.0.5", "https://test.example.com:8460", false)).unwrap();
        assert_eq!((r.tls, r.host.as_str()), (true, "test.example.com:8460"));
        for bad in ["", "test.example.com", "https://a.b/path", "ftp://a.b", "https://u@a.b"] {
            assert!(check(&cfg("127.0.0.1", bad, false)).is_err(), "{bad}");
        }
        assert!(check(&Config { cert: "/a.pem".into(), ..cfg("127.0.0.1", "https://a.b", false) }).is_err());
    }
}
