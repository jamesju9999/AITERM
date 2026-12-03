//! Microsoft identity platform 的授權碼＋PKCE 流程（公用用戶端，無 client secret）。
//! 回呼走 loopback `http://localhost:{port}`：Azure 對 localhost 的公用用戶端重新導向 URI 會忽略埠號。
use std::collections::HashMap;
use std::time::Duration;

use aiterm_ai_oauth::{Pkce, Tokens};

use crate::token::{classify, parse_error, AuthError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct Endpoints {
    /// 例如 `https://login.microsoftonline.com`；測試時指到 wiremock。
    pub authority: String,
}

impl Endpoints {
    pub fn production() -> Self {
        Self { authority: "https://login.microsoftonline.com".into() }
    }
}

const BASE_SCOPES: &str =
    "ChannelMessage.Read.All Team.ReadBasic.All Channel.ReadBasic.All User.Read offline_access";

pub fn scopes(include_files: bool) -> String {
    if include_files {
        format!("{BASE_SCOPES} Files.Read.All")
    } else {
        BASE_SCOPES.to_string()
    }
}

pub fn auth_url(ep: &Endpoints, tenant: &str, client_id: &str, redirect_uri: &str, p: &Pkce, scope: &str) -> String {
    let mut u = url::Url::parse(&format!("{}/{tenant}/oauth2/v2.0/authorize", ep.authority))
        .expect("authority + tenant form a valid url");
    u.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_mode", "query")
        .append_pair("scope", scope)
        .append_pair("code_challenge", &p.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &p.state)
        .append_pair("prompt", "select_account");
    u.to_string()
}

const DONE_PAGE: &str = concat!(
    "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>AITerm</title></head>",
    "<body style=\"font-family:sans-serif;text-align:center;padding:60px 20px\">",
    "<h2>登入完成</h2><p>可以關閉這個視窗回到 AITerm。</p></body></html>"
);

async fn respond(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
}

/// 等瀏覽器導回 loopback，回傳授權碼。比對 state；Azure 回 error 時帶出原因；逾時回錯誤。
/// 瀏覽器順手要的 /favicon.ico 之類（沒有 code 也沒有 error）直接略過，繼續等。
pub async fn wait_for_callback(listener: TcpListener, expected_state: &str, timeout: Duration) -> Result<String, String> {
    let work = async {
        loop {
            let (mut stream, _) = listener.accept().await.map_err(|e| format!("本機回呼伺服器錯誤：{e}"))?;
            let mut buf = vec![0u8; 8192];
            // 瀏覽器可能開投機預連線（不送資料也不關閉）；每條連線只給 2 秒，否則略過看下一條。
            let n = match tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await {
                Ok(Ok(n)) => n,
                _ => continue,
            };
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let target = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
            let Ok(parsed) = url::Url::parse(&format!("http://localhost{target}")) else {
                respond(&mut stream, "400 Bad Request", "").await;
                continue;
            };
            let q: HashMap<String, String> = parsed.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();

            if let Some(err) = q.get("error") {
                respond(&mut stream, "400 Bad Request", "登入失敗，請回到 AITerm 查看原因。").await;
                let desc = q.get("error_description").cloned().unwrap_or_default();
                return Err(format!("登入被拒絕（{err}）：{desc}"));
            }
            let Some(code) = q.get("code") else {
                respond(&mut stream, "404 Not Found", "").await;
                continue;
            };
            if q.get("state").map(String::as_str) != Some(expected_state) {
                respond(&mut stream, "400 Bad Request", "state 不符，已拒絕。").await;
                return Err("state 不符：授權回應可能被竄改或已過期".to_string());
            }
            respond(&mut stream, "200 OK", DONE_PAGE).await;
            return Ok(code.clone());
        }
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| "登入逾時，請重試".to_string())?
}

fn http() -> Result<reqwest::Client, AuthError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| AuthError::Other(e.to_string()))
}

/// POST 表單到 Microsoft 登入端點，回 (HTTP 狀態, 內文)。連不上算暫時性錯誤。
/// 表單裡有 refresh token／device code，所以這裡與呼叫端都不記錄表單內容。
pub(crate) async fn post_form(url: &str, form: &[(&str, &str)]) -> Result<(u16, String), AuthError> {
    let resp = http()?
        .post(url)
        .form(form)
        .send()
        .await
        .map_err(|e| AuthError::Transient(format!("無法連線到 Microsoft：{e}")))?;
    let status = resp.status().as_u16();
    let body = resp.text().await.map_err(|e| AuthError::Transient(e.to_string()))?;
    Ok((status, body))
}

pub(crate) fn token_url(ep: &Endpoints, tenant: &str) -> String {
    format!("{}/{tenant}/oauth2/v2.0/token", ep.authority)
}

pub(crate) fn parse_tokens(body: &str) -> Result<Tokens, AuthError> {
    serde_json::from_str(body).map_err(|e| AuthError::Other(format!("token 回應格式錯誤：{e}")))
}

async fn post_token(ep: &Endpoints, tenant: &str, form: &[(&str, &str)]) -> Result<Tokens, AuthError> {
    let (status, body) = post_form(&token_url(ep, tenant), form).await?;
    if !(200..300).contains(&status) {
        let detail = parse_error(status, &body);
        log::warn!("Microsoft token 端點回 HTTP {status}，error={}，AADSTS={:?}", detail.error, detail.error_codes);
        return Err(classify(detail));
    }
    parse_tokens(&body)
}

pub async fn exchange(
    ep: &Endpoints, tenant: &str, client_id: &str, code: &str, verifier: &str, redirect_uri: &str, scope: &str,
) -> Result<Tokens, String> {
    post_token(ep, tenant, &[
        ("grant_type", "authorization_code"), ("client_id", client_id), ("code", code),
        ("redirect_uri", redirect_uri), ("code_verifier", verifier), ("scope", scope),
    ]).await.map_err(|e| e.to_string())
}

/// 用 refresh token 換新。錯誤依 JSON `error` 分類（見 `token::AuthError`）。
pub async fn refresh(ep: &Endpoints, tenant: &str, client_id: &str, refresh_token: &str, scope: &str) -> Result<Tokens, AuthError> {
    post_token(ep, tenant, &[
        ("grant_type", "refresh_token"), ("client_id", client_id),
        ("refresh_token", refresh_token), ("scope", scope),
    ]).await
}
