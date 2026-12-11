//! 第三方 MCP（目前是 Bifrost）處理途中的進度，轉回提問者的 Teams 對話。
//!
//! 流程：處理一題 Teams 問題時發一個一次性 token（綁這題的對話），連同接收端點寫進該 MCP 的環境變數；
//! MCP 在背景工作期間 POST `{"text": ...}` 過來，這裡依 token 找到對話、用 Bot 發回去。
//! Bot 帳密只在這裡；MCP 與 AI 都不能決定訊息發到哪個對話（請求裡只有 `text` 會被用到）。
//! 端點掛在 `dbmcp` 的 127.0.0.1 埠；token 在這題處理結束（`ProgressGuard` 被丟掉）或 15 分鐘後失效。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;

use crate::state::AppState;

pub use aiterm_intake_core::progress::{ENV_TOKEN, ENV_URL, PATH, SERVER_ID};
use aiterm_intake_core::progress::{relay, Thread, MAX_CHARS, MAX_MESSAGES};

/// token 最長壽命。
const MAX_AGE: Duration = Duration::from_secs(15 * 60);

struct Entry {
    item_id: String,
    sent: usize,
    born: Instant,
    /// 同一個 token 的請求依序送出，Teams 上的順序才不會亂；也放這題在 Teams 上那則進度訊息的狀態。
    gate: Arc<tokio::sync::Mutex<Thread>>,
}

#[derive(Default)]
pub struct ProgressState {
    tokens: parking_lot::Mutex<HashMap<String, Entry>>,
}

/// 這題處理期間的進度通道。被丟掉時 token 立即失效。
pub struct ProgressGuard {
    st: Arc<AppState>,
    token: String,
    url: String,
}

impl std::fmt::Debug for ProgressGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgressGuard").finish_non_exhaustive()
    }
}

impl ProgressGuard {
    /// 要寫進 MCP 環境變數的 (名稱, 值)。
    pub fn env(&self) -> [(&'static str, String); 2] {
        [(ENV_URL, self.url.clone()), (ENV_TOKEN, self.token.clone())]
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        self.st.progress.tokens.lock().remove(&self.token);
    }
}

/// 為一題 Teams 問題開進度通道。內建 HTTP 埠還沒啟動回 `None`。
pub fn register(st: &Arc<AppState>, item_id: &str) -> Option<ProgressGuard> {
    let addr = st.mcp.addr()?;
    let token = aiterm_intake_core::progress::new_token();
    st.progress.tokens.lock().insert(token.clone(), Entry { item_id: item_id.to_string(), sent: 0, born: Instant::now(), gate: Default::default() });
    Some(ProgressGuard { st: st.clone(), token, url: aiterm_intake_core::progress::endpoint_url(addr.port()) })
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

/// `POST /internal/progress`。回應內容不重要（MCP 不讀），只看狀態碼。
pub async fn handle(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let Some(token) = bearer(&headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(text) = body.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "需要非空的 text").into_response();
    };
    if text.chars().count() > MAX_CHARS {
        return (StatusCode::PAYLOAD_TOO_LARGE, "text 太長").into_response();
    }
    let (item_id, gate) = {
        let mut m = st.progress.tokens.lock();
        let expired = m.get(token).map(|e| e.born.elapsed() > MAX_AGE);
        match expired {
            None => return StatusCode::UNAUTHORIZED.into_response(),
            Some(true) => {
                m.remove(token);
                return StatusCode::UNAUTHORIZED.into_response();
            }
            Some(false) => {}
        }
        let e = m.get_mut(token).expect("上面確認過存在");
        if e.sent >= MAX_MESSAGES {
            return (StatusCode::TOO_MANY_REQUESTS, "進度訊息已達上限").into_response();
        }
        e.sent += 1;
        (e.item_id.clone(), e.gate.clone())
    };
    let mut th = gate.lock().await;
    let login_base = st.teams_login_base.lock().clone();
    let api = match aiterm_intake_core::teams_server::api_for_item(&st.pools.intake, st.secrets.as_ref(), &item_id, &login_base).await {
        Ok(a) => a,
        Err(e) => {
            log::warn!("進度轉發：題目 {item_id} 取不到 Teams Bot：{e}");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    match relay(&st.pools.intake, api.as_ref(), &item_id, &mut th, text).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            log::warn!("進度轉發：題目 {item_id} 送出失敗：{e}");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}
