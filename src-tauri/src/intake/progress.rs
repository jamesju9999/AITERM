//! 桌面版：第三方 MCP（Bifrost）處理途中的進度轉回 Teams。流程與 server 版相同（共用 `aiterm_intake_core::progress`）。
//!
//! 與 server 的差別：桌面版的 Claude Code 是分頁裡一直開著的對話，MCP 設定檔只在 `claude` 啟動時讀一次，
//! 沒辦法每題換一個 token。所以 token 綁「分頁」，收到進度時再查這個分頁**現在正在處理的題目**，
//! 收件對話仍然只由題目決定（AI 與 MCP 都不能指定）。分頁沒有在處理 Teams 題目時一律拒絕。
//! 端點掛在 AITerm 的 MCP 工具伺服器（127.0.0.1）上，所以工具伺服器沒開就沒有進度轉發。

use std::collections::HashMap;
use std::sync::Arc;

use aiterm_intake_core::teams_api::TeamsApi;
use aiterm_intake_core::progress::{endpoint_url, new_token, relay, Thread, ENV_TOKEN, ENV_URL, MAX_CHARS, MAX_MESSAGES};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;
use tauri::{AppHandle, Manager};

/// 一個分頁目前這題的進度訊息狀態；換題就重來。
#[derive(Default)]
struct TabThread {
    item_id: Option<String>,
    sent: usize,
    thread: Thread,
}

#[derive(Default)]
pub struct ProgressHub {
    /// token → 分頁。
    by_token: parking_lot::Mutex<HashMap<String, String>>,
    by_tab: parking_lot::Mutex<HashMap<String, String>>,
    threads: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<TabThread>>>>,
}

impl ProgressHub {
    /// 這個分頁的 token（沒有就發一個）。同一個分頁的 `claude` 重啟、重新同步都拿到同一個。
    pub fn token_for(&self, tab: &str) -> String {
        let mut by_tab = self.by_tab.lock();
        if let Some(t) = by_tab.get(tab) {
            return t.clone();
        }
        let t = new_token();
        by_tab.insert(tab.to_string(), t.clone());
        self.by_token.lock().insert(t.clone(), tab.to_string());
        t
    }

    /// 取消登記：token 立即失效。
    pub fn revoke_tab(&self, tab: &str) {
        if let Some(t) = self.by_tab.lock().remove(tab) {
            self.by_token.lock().remove(&t);
        }
        self.threads.lock().remove(tab);
    }

    fn tab_of(&self, token: &str) -> Option<String> {
        self.by_token.lock().get(token).cloned()
    }

    fn thread_of(&self, tab: &str) -> Arc<tokio::sync::Mutex<TabThread>> {
        self.threads.lock().entry(tab.to_string()).or_default().clone()
    }
}

/// 要寫進 Bifrost MCP 環境變數的 (名稱, 值)。工具伺服器沒在跑、或進度中樞還沒就緒回 `None`。
pub fn env_for<R: tauri::Runtime>(app: &AppHandle<R>, tab: &str, port: Option<u16>) -> Option<[(&'static str, String); 2]> {
    let hub = app.try_state::<Arc<ProgressHub>>()?;
    Some([(ENV_URL, endpoint_url(port?)), (ENV_TOKEN, hub.token_for(tab))])
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

type ApiFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Arc<dyn TeamsApi>, String>> + Send>>;

/// `POST /internal/progress`。
pub async fn handle<R: tauri::Runtime>(State(app): State<AppHandle<R>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let (Some(hub), Some(rt), Some(db)) = (app.try_state::<Arc<ProgressHub>>(), app.try_state::<Arc<super::runtime::IntakeRuntime>>(), app.try_state::<super::IntakeDb>()) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (app2, pool) = (app.clone(), db.pool.clone());
    let api_for = move |item: String| -> ApiFuture {
        let (app, pool) = (app2.clone(), pool.clone());
        Box::pin(async move { super::teams::api_for_item(&app, &pool, &item).await })
    };
    process(&hub, &rt.registry, &db.pool, bearer(&headers), &body, &api_for).await
}

/// 驗 token、找出這個分頁現在處理的 Teams 題目、轉發。與 Tauri 無關，方便測試。
async fn process(hub: &ProgressHub, registry: &aiterm_intake_core::dispatcher::Registry, pool: &sqlx::SqlitePool, token: Option<&str>, body: &Value, api_for: &(dyn Fn(String) -> ApiFuture + Send + Sync)) -> Response {
    let Some(tab) = token.and_then(|t| hub.tab_of(t)) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(text) = body.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "需要非空的 text").into_response();
    };
    if text.chars().count() > MAX_CHARS {
        return (StatusCode::PAYLOAD_TOO_LARGE, "text 太長").into_response();
    }
    // 這個分頁現在正在處理的題目；沒有、或不是 Teams 來的，就沒有地方可以轉發。
    let Some(item_id) = registry.running().into_iter().find(|(t, _)| *t == tab).map(|(_, i)| i) else {
        return (StatusCode::CONFLICT, "這個分頁目前沒有在處理題目").into_response();
    };
    match aiterm_intake_core::store::get_item(pool, &item_id).await {
        Ok(Some(it)) if it.source == "teams" => {}
        _ => return (StatusCode::CONFLICT, "目前的題目不是 Teams 來的").into_response(),
    }
    let gate = hub.thread_of(&tab);
    let mut th = gate.lock().await;
    if th.item_id.as_deref() != Some(item_id.as_str()) {
        *th = TabThread { item_id: Some(item_id.clone()), ..Default::default() };
    }
    if th.sent >= MAX_MESSAGES {
        return (StatusCode::TOO_MANY_REQUESTS, "進度訊息已達上限").into_response();
    }
    th.sent += 1;
    let api = match api_for(item_id.clone()).await {
        Ok(a) => a,
        Err(e) => {
            log::warn!("進度轉發：題目 {item_id} 取不到 Teams Bot：{e}");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    match relay(pool, api.as_ref(), &item_id, &mut th.thread, text).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            log::warn!("進度轉發：題目 {item_id} 送出失敗：{e}");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intake::rules::Level;
    use crate::intake::store::{self, insert_item, NewItem};
    use aiterm_intake_core::dispatcher::Registry;
    use aiterm_intake_core::teams_api::HttpTeamsApi;
    use aiterm_intake_core::teams_source::ConvRef;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct Fx {
        hub: ProgressHub,
        reg: Registry,
        pool: sqlx::SqlitePool,
        ms: MockServer,
    }

    async fn item(pool: &sqlx::SqlitePool, id: &str, source: &str, ms: &MockServer) {
        insert_item(pool, NewItem { project_id: "", id: Some(id), source, sender: "teams:aad-1", level: Level::External, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
        let conv = ConvRef { service_url: ms.uri(), conversation_id: format!("c-{id}"), channel_id: None, reply_chain_id: None, activity_id: "m1".into(), tenant: "tid".into(), team_group_id: None };
        aiterm_intake_core::teams_store::put_conv(pool, id, &conv).await.unwrap();
    }

    async fn fx() -> Fx {
        let ms = MockServer::start().await;
        Mock::given(method("POST")).and(path("/tid/oauth2/v2.0/token")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "T", "expires_in": 3600}))).mount(&ms).await;
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        item(&pool, "t1", "teams", &ms).await;
        item(&pool, "t2", "teams", &ms).await;
        item(&pool, "m1", "email", &ms).await;
        let reg = Registry::default();
        reg.register("tabA", "");
        reg.register("tabB", "");
        Fx { hub: ProgressHub::default(), reg, pool, ms }
    }

    async fn post(f: &Fx, token: Option<&str>, text: &str) -> StatusCode {
        let uri = f.ms.uri();
        let api_for = move |_item: String| -> ApiFuture {
            let uri = uri.clone();
            Box::pin(async move { Ok(Arc::new(HttpTeamsApi::new("app", "tid", "sec").with_login_base(&uri)) as Arc<dyn TeamsApi>) })
        };
        process(&f.hub, &f.reg, &f.pool, token, &json!({"text": text}), &api_for).await.status()
    }

    #[tokio::test]
    async fn each_tab_only_reaches_the_conversation_of_the_item_it_is_working_on() {
        let f = fx().await;
        let (ta, tb) = (f.hub.token_for("tabA"), f.hub.token_for("tabB"));
        assert_eq!(f.hub.token_for("tabA"), ta, "同一個分頁拿到同一個 token");
        assert_ne!(ta, tb);
        f.reg.assign("tabA", "t1");
        f.reg.assign("tabB", "t2");
        Mock::given(method("POST")).and(path("/v3/conversations/c-t1/activities")).and(body_partial_json(json!({"text": "A 的進度"}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "x"}))).expect(1).mount(&f.ms).await;
        Mock::given(method("POST")).and(path("/v3/conversations/c-t2/activities")).and(body_partial_json(json!({"text": "B 的進度"}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "y"}))).expect(1).mount(&f.ms).await;
        assert_eq!(post(&f, Some(&ta), "A 的進度").await, StatusCode::NO_CONTENT);
        assert_eq!(post(&f, Some(&tb), "B 的進度").await, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn bad_tokens_idle_tabs_and_non_teams_items_send_nothing() {
        let f = fx().await;
        let ta = f.hub.token_for("tabA");
        assert_eq!(post(&f, None, "x").await, StatusCode::UNAUTHORIZED);
        assert_eq!(post(&f, Some("wrong"), "x").await, StatusCode::UNAUTHORIZED);
        assert_eq!(post(&f, Some(&ta), "x").await, StatusCode::CONFLICT, "分頁閒置");
        f.reg.assign("tabA", "m1");
        assert_eq!(post(&f, Some(&ta), "x").await, StatusCode::CONFLICT, "不是 Teams 題目");
        f.reg.assign("tabA", "t1");
        assert_eq!(post(&f, Some(&ta), "  ").await, StatusCode::BAD_REQUEST);
        assert_eq!(post(&f, Some(&ta), &"字".repeat(1001)).await, StatusCode::PAYLOAD_TOO_LARGE);
        f.hub.revoke_tab("tabA");
        assert_eq!(post(&f, Some(&ta), "x").await, StatusCode::UNAUTHORIZED, "取消登記後 token 失效");
        assert!(f.ms.received_requests().await.unwrap().iter().all(|r| !r.url.path().contains("/activities")), "一則都沒送出");
    }

    /// 同一個分頁換下一題：進度訊息重新開始，不會去改上一題的那則。
    #[tokio::test]
    async fn a_new_item_on_the_same_tab_starts_a_new_message() {
        let f = fx().await;
        let ta = f.hub.token_for("tabA");
        Mock::given(method("POST")).and(path("/v3/conversations/c-t1/activities")).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "x1"}))).expect(1).mount(&f.ms).await;
        Mock::given(method("POST")).and(path("/v3/conversations/c-t2/activities")).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "x2"}))).expect(1).mount(&f.ms).await;
        f.reg.assign("tabA", "t1");
        assert_eq!(post(&f, Some(&ta), "第一題").await, StatusCode::NO_CONTENT);
        f.reg.assign("tabA", "t2");
        assert_eq!(post(&f, Some(&ta), "第二題").await, StatusCode::NO_CONTENT);
    }
}
