//! 第三方 MCP（Bifrost）處理途中的進度，轉回提問者的 Teams 對話：桌面版與 server 共用的部分。
//!
//! 第一則進度送新訊息，之後把新的一行接在後面、改同一則訊息，避免一次過版洗版；
//! 改不了（被刪、Teams 不給改）就把那一行改成新訊息，之後改新的那則。
//! 收件對話只由呼叫端依 token 決定的題目決定，這裡只收文字。

use sqlx::SqlitePool;

use crate::teams_api::TeamsApi;

/// 注入 MCP 的環境變數名稱與要注入的 MCP 伺服器 id。
pub const ENV_URL: &str = "BIFROST_PROGRESS_URL";
pub const ENV_TOKEN: &str = "BIFROST_PROGRESS_TOKEN";
pub const SERVER_ID: &str = "bifrost";
/// 端點路徑。
pub const PATH: &str = "/internal/progress";
/// 每個題目最多轉發幾則、單則最長幾字。
pub const MAX_MESSAGES: usize = 50;
pub const MAX_CHARS: usize = 1000;
/// 一則 Teams 訊息最多放多少字：超過就丟掉最舊的幾行。
const MAX_BODY_CHARS: usize = 4000;

/// 這題在 Teams 上那則進度訊息的狀態。
#[derive(Default)]
pub struct Thread {
    /// 已送出的那則訊息 id；`None` ＝ 還沒送過，或對方沒回 id（此時每則各發一則）。
    msg_id: Option<String>,
    lines: Vec<String>,
}

impl Thread {
    fn body(&self) -> String {
        let mut from = 0;
        let mut total: usize = self.lines.iter().map(|l| l.chars().count() + 1).sum();
        while total > MAX_BODY_CHARS && from + 1 < self.lines.len() {
            total -= self.lines[from].chars().count() + 1;
            from += 1;
        }
        self.lines[from..].join("\n\n")
    }
}

/// 把一行進度轉到這題的原對話。失敗回 `Err`（這一行不留在累積內容裡）。
pub async fn relay(pool: &SqlitePool, api: &dyn TeamsApi, item_id: &str, th: &mut Thread, text: &str) -> Result<(), String> {
    use crate::teams_server::send_item_progress as send;
    th.lines.push(text.to_string());
    let replace = th.msg_id.clone();
    let mut result = send(pool, api, item_id, &th.body(), replace.as_deref()).await;
    if result.is_err() && replace.is_some() {
        log::warn!("進度轉發：題目 {item_id} 更新原訊息失敗，改發新訊息");
        th.lines = vec![text.to_string()];
        th.msg_id = None;
        result = send(pool, api, item_id, &th.body(), None).await;
    }
    match result {
        Ok(id) => {
            if id.is_none() {
                th.lines.clear();
            }
            th.msg_id = id;
            Ok(())
        }
        Err(e) => {
            th.lines.pop();
            Err(e)
        }
    }
}

/// 在 `mcpServers.<id>.env` 加環境變數（只對有 `env` 欄的 stdio 伺服器；沒有該伺服器就原樣回傳）。
pub fn inject_env(json: &str, server_id: &str, vars: &[(&str, String)]) -> String {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(json) else { return json.to_string() };
    if let Some(env) = v.pointer_mut(&format!("/mcpServers/{server_id}/env")).and_then(|e| e.as_object_mut()) {
        for (k, val) in vars {
            env.insert((*k).to_string(), serde_json::Value::String(val.clone()));
        }
    }
    v.to_string()
}

/// 本機接收端點的網址。
pub fn endpoint_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{PATH}")
}

/// 兩個 UUIDv4 ＝ 244 位元隨機（要求至少 128）。
pub fn new_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_named_stdio_server_gets_the_vars() {
        let src = json!({"mcpServers": {"bifrost": {"command": "node", "env": {"A": "1"}}, "other": {"command": "x", "env": {}}, "remote": {"type": "http", "url": "u", "headers": {}}}}).to_string();
        let out: serde_json::Value = serde_json::from_str(&inject_env(&src, "bifrost", &[(ENV_URL, "http://127.0.0.1:1/p".into()), (ENV_TOKEN, "t".into())])).unwrap();
        assert_eq!(out["mcpServers"]["bifrost"]["env"], json!({"A": "1", ENV_URL: "http://127.0.0.1:1/p", ENV_TOKEN: "t"}));
        assert_eq!(out["mcpServers"]["other"]["env"], json!({}), "其他伺服器不注入");
        assert!(out["mcpServers"]["remote"].get("env").is_none());
        let same: serde_json::Value = serde_json::from_str(&inject_env(&src, "missing", &[("K", "v".into())])).unwrap();
        assert_eq!(same, serde_json::from_str::<serde_json::Value>(&src).unwrap(), "沒有該伺服器就不動");
    }

    #[test]
    fn an_over_long_thread_drops_the_oldest_lines_but_keeps_the_newest() {
        let th = Thread { msg_id: None, lines: (0..10).map(|i| format!("{i}{}", "字".repeat(900))).collect() };
        let b = th.body();
        assert!(b.chars().count() <= MAX_BODY_CHARS + 2, "{}", b.chars().count());
        assert!(b.starts_with('6') && b.contains(&format!("9{}", "字".repeat(900))), "只丟最舊的");
    }

    #[test]
    fn tokens_are_long_and_never_repeat() {
        let (a, b) = (new_token(), new_token());
        assert!(a.len() >= 32 && a != b);
    }
}
