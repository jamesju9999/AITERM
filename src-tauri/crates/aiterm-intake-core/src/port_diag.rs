//! webhook 埠綁不上時的診斷：問占住的是誰，並給使用者下一步該怎麼做。
//!
//! 桌面版（本機模式）與 server 共用同一個 `line_port`。同一台機器上兩個都開時，
//! 後啟動的那個綁定會失敗；以前只寫一行 log，使用者完全不知道 LINE／Teams 已經收不到訊息。
//! 這裡讓每個監聽多一條 `GET /aiterm/ping`（回自己是桌面版還是 server），
//! 綁定失敗時去敲那個埠，就能指名占用者並給對應的處理方式。

use axum::{routing::get, Json, Router};
use std::net::SocketAddr;
use std::time::Duration;

pub const PING_PATH: &str = "/aiterm/ping";
const MARKER: &str = "aiterm-intake-webhook";
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

/// 是哪一種監聽：桌面版或 server。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Desktop,
    Server,
}

impl Kind {
    fn tag(self) -> &'static str {
        match self {
            Kind::Desktop => "desktop",
            Kind::Server => "server",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Kind::Desktop => "AITerm 桌面版（本機模式）",
            Kind::Server => "AITerm 服務台 server",
        }
    }
}

/// 掛在 webhook 監聽上的 ping 路由。不含任何設定或憑證，只說「我是誰」。
pub fn ping_router(kind: Kind) -> Router {
    Router::new().route(PING_PATH, get(move || async move { Json(serde_json::json!({ "service": MARKER, "kind": kind.tag(), "version": env!("CARGO_PKG_VERSION") })) }))
}

/// 去敲那個埠，看占用者是不是 AITerm。敲不到、不是 AITerm、版本太舊都回 None。
pub async fn probe(port: u16) -> Option<Kind> {
    probe_at(&format!("http://127.0.0.1:{port}{PING_PATH}")).await
}

async fn probe_at(url: &str) -> Option<Kind> {
    let client = reqwest::Client::builder().timeout(PROBE_TIMEOUT).build().ok()?;
    let v: serde_json::Value = client.get(url).send().await.ok()?.json().await.ok()?;
    if v.get("service")?.as_str()? != MARKER {
        return None;
    }
    match v.get("kind")?.as_str()? {
        "desktop" => Some(Kind::Desktop),
        "server" => Some(Kind::Server),
        _ => None,
    }
}

/// 綁定失敗時給使用者看的完整說明（含建議做法）。`me` 是自己，`holder` 是探測到的占用者。
pub fn compose(me: Kind, holder: Option<Kind>, addr: SocketAddr, err: &std::io::Error) -> String {
    let port = addr.port();
    let head = format!("LINE／Teams 的 webhook 埠 {port} 綁不上，目前收不到任何訊息。");
    if err.kind() != std::io::ErrorKind::AddrInUse {
        return format!("{head}原因：{err}。建議：在「LINE」設定頁換一個埠號（1024～65535）再儲存；Tunnel 與 LINE 後台的 Webhook URL 也要跟著改。");
    }
    let tail = "處理後在設定頁按一次「儲存設定」（server 則重新儲存或重啟），就會重新綁定。";
    match (me, holder) {
        (Kind::Server, Some(Kind::Desktop)) => format!(
            "{head}占用者：這台電腦上的{}。建議：把桌面版切到「連線到 server」（連上後桌面版會自動放掉這個埠）；\
             或在桌面版取消專案的 LINE／Teams 接收；或把兩邊其中一個的埠號改掉。{tail}",
            Kind::Desktop.label()
        ),
        (Kind::Desktop, Some(Kind::Server)) => format!(
            "{head}占用者：這台電腦上的{}。建議：讓桌面版連線到該 server（設定頁選連線到 server），不要兩邊同時收；\
             只想在桌面版收的話，先停掉 server。{tail}",
            Kind::Server.label()
        ),
        (_, Some(same)) => format!(
            "{head}占用者：這台電腦上已有另一個{}在跑。建議：關掉多餘的那個，同一個埠只能有一個接收。{tail}",
            same.label()
        ),
        (_, None) => {
            let find = if cfg!(windows) { format!("netstat -ano | findstr :{port}") } else { format!("lsof -nP -iTCP:{port} -sTCP:LISTEN") };
            format!(
                "{head}占用者不是（這個版本的）AITerm，可能是其他程式或舊版 AITerm。建議：先用 `{find}` 找出是哪個程式並關掉它；\
                 不能關的話，改用別的埠號（Tunnel 與 LINE 後台的 Webhook URL 也要跟著改）。{tail}"
            )
        }
    }
}

/// 綁定失敗時呼叫：探測占用者並組出說明。
pub async fn explain_bind_failure(me: Kind, addr: SocketAddr, err: &std::io::Error) -> String {
    let holder = if err.kind() == std::io::ErrorKind::AddrInUse { probe(addr.port()).await } else { None };
    compose(me, holder, addr, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_use() -> std::io::Error {
        std::io::Error::from(std::io::ErrorKind::AddrInUse)
    }
    fn addr() -> SocketAddr {
        "127.0.0.1:8321".parse().unwrap()
    }

    #[test]
    fn a_desktop_holding_the_port_is_named_and_the_server_is_told_what_to_do() {
        let m = compose(Kind::Server, Some(Kind::Desktop), addr(), &in_use());
        assert!(m.contains("8321") && m.contains("桌面版") && m.contains("連線到 server"), "{m}");
    }

    #[test]
    fn a_server_holding_the_port_tells_the_desktop_to_connect_to_it() {
        let m = compose(Kind::Desktop, Some(Kind::Server), addr(), &in_use());
        assert!(m.contains("服務台 server") && m.contains("連線到該 server"), "{m}");
    }

    #[test]
    fn an_unknown_holder_gets_a_command_to_find_it() {
        let m = compose(Kind::Server, None, addr(), &in_use());
        assert!(m.contains("8321") && (m.contains("lsof") || m.contains("netstat")), "{m}");
    }

    #[test]
    fn a_non_in_use_error_is_reported_with_its_reason() {
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let m = compose(Kind::Server, None, addr(), &e);
        assert!(m.contains("換一個埠號") && !m.contains("占用者"), "{m}");
    }

    #[tokio::test]
    async fn the_ping_route_identifies_the_listener_and_a_stranger_is_not_aiterm() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, ping_router(Kind::Desktop)).await.unwrap() });
        assert_eq!(probe(port).await, Some(Kind::Desktop));

        // 回 JSON 但不是我們的標記 → 不是 AITerm。
        let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port2 = l2.local_addr().unwrap().port();
        let other = Router::new().route(PING_PATH, get(|| async { Json(serde_json::json!({ "service": "something-else", "kind": "desktop" })) }));
        tokio::spawn(async move { axum::serve(l2, other).await.unwrap() });
        assert_eq!(probe(port2).await, None);
    }

    #[tokio::test]
    async fn a_dead_port_probes_to_none_quickly() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        assert_eq!(probe(port).await, None);
    }
}
