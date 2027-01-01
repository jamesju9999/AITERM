//! 系統用的 API（`/v1/integrations/…`，以整合系統金鑰驗證）與公開確認頁（`/i/…`，以一次性連結驗證）。
//! 兩個宿主掛同一份。整合金鑰只能用在這裡，不能呼叫其他 `/v1` API。
use super::store::{Person, System};
use super::*;
use axum::extract::{DefaultBodyLimit, Form, FromRequestParts, Path, Query, State};
use axum::http::{header, request::Parts, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

type Hs = State<Arc<Hub>>;

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        (StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(json!({"error": self.msg}))).into_response()
    }
}

/// 已驗證的整合系統。
struct Caller(System);

impl FromRequestParts<Arc<Hub>> for Caller {
    type Rejection = ApiErr;
    async fn from_request_parts(p: &mut Parts, hub: &Arc<Hub>) -> Result<Self, ApiErr> {
        if !hub.gw.active() {
            return Err(err(503, "這台 AITerm 已連到 server，請改用 server 的 API"));
        }
        let key = p.headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
        store::system_by_key(&hub.pool, key).await?.map(Caller).ok_or_else(|| err(401, "unauthorized"))
    }
}

/// 給宿主另外掛的 `/v1/integrations/…` 端點用：驗證金鑰。`write`＝計入每分鐘上限。
pub async fn authorize(hub: &Hub, h: &axum::http::HeaderMap, write: bool) -> Res<System> {
    let key = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let s = store::system_by_key(&hub.pool, key).await?.ok_or_else(|| err(401, "unauthorized"))?;
    if write {
        limited(hub, &s)?;
    }
    Ok(s)
}

/// JSON 本文；格式不對時回看得懂的 400。
struct Body<T>(T);
impl<T: serde::de::DeserializeOwned> axum::extract::FromRequest<Arc<Hub>> for Body<T> {
    type Rejection = ApiErr;
    async fn from_request(req: axum::extract::Request, s: &Arc<Hub>) -> Result<Self, ApiErr> {
        match Json::<T>::from_request(req, s).await {
            Ok(Json(v)) => Ok(Body(v)),
            Err(e) => Err(err(e.status().as_u16(), e.body_text())),
        }
    }
}

fn limited(h: &Hub, s: &System) -> Res<()> {
    if h.rate_ok(&s.id, s.config.rate_per_min) { Ok(()) } else { Err(err(429, "超過這個系統每分鐘的上限，請稍後再試")) }
}

async fn send(State(h): Hs, Caller(s): Caller, Body(b): Body<outbox::MessageReq>) -> Res<Json<Value>> {
    limited(&h, &s)?;
    h.send_message(&s, b).await.map(Json)
}
async fn message(State(h): Hs, Caller(s): Caller, Path(id): Path<String>) -> Res<Json<Value>> {
    h.message(&s, &id).await.map(Json)
}
async fn ask(State(h): Hs, Caller(s): Caller, Body(b): Body<questions::QuestionReq>) -> Res<Json<Value>> {
    limited(&h, &s)?;
    h.ask(&s, b).await.map(Json)
}
async fn question(State(h): Hs, Caller(s): Caller, Path(id): Path<String>) -> Res<Json<Value>> {
    h.question(&s, &id).await.map(Json)
}
async fn cancel(State(h): Hs, Caller(s): Caller, Path(id): Path<String>) -> Res<Json<Value>> {
    h.cancel_question(&s, &id).await.map(Json)
}
async fn start(State(h): Hs, Caller(s): Caller, Body(b): Body<conversations::StartReq>) -> Res<Json<Value>> {
    limited(&h, &s)?;
    h.start_conversation(&s, b).await.map(Json)
}
async fn conversation(State(h): Hs, Caller(s): Caller, Path(id): Path<String>) -> Res<Json<Value>> {
    h.conversation(&s, &id).await.map(Json)
}
async fn say(State(h): Hs, Caller(s): Caller, Path(id): Path<String>, Body(b): Body<conversations::SayReq>) -> Res<Json<Value>> {
    limited(&h, &s)?;
    h.say_in(&s, &id, b).await.map(Json)
}
async fn end(State(h): Hs, Caller(s): Caller, Path(id): Path<String>) -> Res<Json<Value>> {
    h.end_conversation(&s, &id).await.map(Json)
}
async fn link(State(h): Hs, Caller(s): Caller, Body(b): Body<link::LinkReq>) -> Res<Json<Value>> {
    limited(&h, &s)?;
    h.request_link(&s, b).await.map(Json)
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    after: i64,
    limit: Option<i64>,
}
async fn events(State(h): Hs, Caller(s): Caller, Query(q): Query<Page>) -> Res<Json<Value>> {
    h.events_after(&s.id, q.after, q.limit.unwrap_or(50)).await.map(Json)
}

async fn file(State(h): Hs, Caller(s): Caller, Path(id): Path<String>) -> Res<Response> {
    let (_, bytes) = h.file(&s, &id).await?;
    // 檔名在事件裡；內容來自使用者，一律當成下載，不讓瀏覽器解讀。
    Ok(([(header::CONTENT_TYPE, "application/octet-stream"), (header::CONTENT_DISPOSITION, "attachment"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response())
}

/// 系統用的 API。
pub fn api(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/v1/integrations/messages", post(send))
        .route("/v1/integrations/messages/{id}", get(message))
        .route("/v1/integrations/questions", post(ask))
        .route("/v1/integrations/questions/{id}", get(question).delete(cancel))
        .route("/v1/integrations/conversations", post(start))
        .route("/v1/integrations/conversations/{id}", get(conversation))
        .route("/v1/integrations/conversations/{id}/messages", post(say))
        .route("/v1/integrations/conversations/{id}/end", post(end))
        .route("/v1/integrations/identity-links", post(link))
        .route("/v1/integrations/events", get(events))
        .route("/v1/integrations/files/{id}", get(file))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(hub)
}

// ───────── 公開確認頁 ─────────

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn page(title: &str, body: &str) -> Response {
    let html = format!("<!DOCTYPE html><html lang=\"zh-Hant\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>{t}</title><style>body{{font-family:-apple-system,'Segoe UI','PingFang TC','Microsoft JhengHei',sans-serif;max-width:560px;margin:8vh auto;padding:0 20px;line-height:1.6;color:#1a2333;background:#fff}}h1{{font-size:1.25rem}}.q{{white-space:pre-wrap;overflow-wrap:anywhere;background:#f3f5f8;border-radius:8px;padding:14px;margin:16px 0}}label{{display:block;margin:10px 0}}textarea{{width:100%;min-height:90px;box-sizing:border-box;font:inherit;padding:8px}}button{{font:inherit;padding:10px 22px;border:0;border-radius:8px;background:#1f5fd0;color:#fff;cursor:pointer}}@media(prefers-color-scheme:dark){{body{{background:#14181f;color:#e6eaf0}}.q{{background:#222a35}}textarea{{background:#1b212a;color:inherit;border:1px solid #445}}}}</style></head><body><h1>{t}</h1>{body}</body></html>", t = esc(title));
    ([
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ], Html(html)).into_response()
}

fn gone() -> Response {
    let mut r = page("連結無效", "<p>這個連結不存在、已經用過，或已經過期。</p>");
    *r.status_mut() = StatusCode::NOT_FOUND;
    r
}

fn question_page(name: &str, q: &questions::QuestionRow, p: &Person, warn: &str) -> Response {
    let opts = q.opts();
    let single = opts.len() == 1;
    let radios: String = opts.iter().enumerate().map(|(i, o)| format!("<label><input type=\"radio\" name=\"opt\" value=\"{i}\" required{}> {}{}</label>", if single { " checked" } else { "" }, esc(&o.label), if o.require_reason { "（需填寫說明）" } else { "" })).collect();
    let warn = if warn.is_empty() { String::new() } else { format!("<p><strong>{}</strong></p>", esc(warn)) };
    page(&format!("{name}：需要你的回覆"), &format!("<p>作答人：{}</p><div class=\"q\">{}</div>{warn}<form method=\"post\">{radios}<label>說明<textarea name=\"reason\" maxlength=\"1000\"></textarea></label><button type=\"submit\">確認送出</button></form><p>{} 前有效。</p>", esc(&p.display_name), esc(&q.text), esc(&outbox::local_time(q.expires_at))))
}

async fn system_name(h: &Hub, id: &str) -> Res<String> {
    Ok(store::system(&h.pool, id).await?.map(|s| s.name).unwrap_or_default())
}

/// 只顯示，不作答：郵件掃描程式會自動打開連結。
async fn show_question(State(h): Hs, Path(code): Path<String>) -> Res<Response> {
    let Some((q, p)) = h.answer_link(&code).await?.filter(|_| h.gw.active()) else { return Ok(gone()) };
    let name = system_name(&h, &q.integration_id).await?;
    if q.status != "open" {
        return Ok(page(&name, &format!("<div class=\"q\">{}</div><p>{}</p>", esc(&q.text), esc(&q.outcome()))));
    }
    Ok(question_page(&name, &q, &p, ""))
}

#[derive(Deserialize)]
struct AnswerForm {
    opt: usize,
    #[serde(default)]
    reason: String,
}

async fn post_answer(State(h): Hs, Path(code): Path<String>, Form(f): Form<AnswerForm>) -> Res<Response> {
    let Some((q, p)) = h.answer_link(&code).await?.filter(|_| h.gw.active()) else { return Ok(gone()) };
    let name = system_name(&h, &q.integration_id).await?;
    Ok(match h.answer(&q, Some(&p), f.opt, &f.reason, EMAIL, "email_link").await? {
        questions::Answered::Ok(m) => page("已送出", &format!("<p>{}</p><p>可以關閉這個頁面。</p>", esc(&m))),
        questions::Answered::NeedReason => question_page(&name, &q, &p, "這個選項需要填寫說明。"),
        questions::Answered::No(m) => page("沒有送出", &format!("<p>{}</p>", esc(&m))),
    })
}

async fn show_link(State(h): Hs, Path(code): Path<String>) -> Res<Response> {
    let Some((name, mail)) = h.mail_link_info(&code).await?.filter(|_| h.gw.active()) else { return Ok(gone()) };
    Ok(page("確認綁定信箱", &format!("<p>{} 你好，之後系統通知會寄到：</p><div class=\"q\">{}</div><form method=\"post\"><button type=\"submit\">確認綁定</button></form>", esc(&name), esc(&mail))))
}

async fn post_link(State(h): Hs, Path(code): Path<String>) -> Res<Response> {
    if !h.gw.active() {
        return Ok(gone());
    }
    match h.confirm_mail_link(&code).await {
        Ok(true) => Ok(page("已完成綁定", "<p>可以關閉這個頁面。</p>")),
        Ok(false) => Ok(gone()),
        Err(e) if e.status == 409 => Ok(page("無法綁定", &format!("<p>{}，請聯絡管理員。</p>", esc(&e.msg)))),
        Err(e) => Err(e),
    }
}

/// 使用者用瀏覽器開的頁面；要掛在使用者連得到的監聽上。
pub fn public(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/i/q/{code}", get(show_question).post(post_answer))
        .route("/i/l/{code}", get(show_link).post(post_link))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(hub)
}
