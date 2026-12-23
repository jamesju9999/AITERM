//! `aiterm-host` 用的 hook 接收器：Claude Code 送出提問時告訴我們記錄檔在哪裡。
//!
//! 桌面版不用這個，它的 `claude_activity` 已經收得到同樣的通知。

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path as AxPath, State};
use axum::routing::post;
use serde_json::{json, Value};

use super::ClaudeLogs;

/// shell 整合腳本的 `claude` 函式讀這個變數，補上 `--settings`。
const SETTINGS_ENV: &str = "AITERM_CLAUDE_SETTINGS";

/// 丟掉時刪除設定檔。
pub struct HookReceiver {
    dir: PathBuf,
    /// 要加進 shell 的環境變數。
    pub envs: Vec<(String, String)>,
}

impl Drop for HookReceiver {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Ctx {
    logs: Arc<ClaudeLogs>,
    tab: String,
    secret: String,
}

/// 為 `tab` 啟動接收器並寫好設定檔。只聽 127.0.0.1，網址帶密鑰。
pub async fn start(logs: Arc<ClaudeLogs>, tab: &str) -> std::io::Result<HookReceiver> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let secret = uuid::Uuid::new_v4().simple().to_string();

    let dir = std::env::temp_dir().join(format!("aiterm-host-{}", uuid::Uuid::new_v4()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir)?;
    let path = dir.join("claude-settings.json");
    let envs = vec![(SETTINGS_ENV.to_string(), path.to_string_lossy().into_owned())];
    let receiver = HookReceiver { dir, envs };

    let url = format!("http://127.0.0.1:{port}/{secret}");
    let settings = json!({"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "http", "url": url}]}]}});
    std::fs::write(&path, settings.to_string())?;

    let ctx = Arc::new(Ctx { logs, tab: tab.to_string(), secret });
    let app = axum::Router::new().route("/{secret}", post(receive)).with_state(ctx);
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            log::warn!("提問通知接收器停止：{e}");
        }
    });
    Ok(receiver)
}

async fn receive(State(ctx): State<Arc<Ctx>>, AxPath(secret): AxPath<String>, body: axum::body::Bytes) -> &'static str {
    if secret == ctx.secret {
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        if let Some(p) = body.get("transcript_path").and_then(Value::as_str) {
            ctx.logs.note(&ctx.tab, p);
        }
    }
    // Claude Code 會把回應當成 hook 輸出解析；空物件＝沒有意見。
    "{}"
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn hit(url: &str, body: &str) {
        let rest = url.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
        let req = format!("POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200") && out.ends_with("{}"), "{out}");
    }

    #[tokio::test]
    async fn a_prompt_notification_tells_us_the_transcript() {
        let tmp = tempfile::tempdir().unwrap();
        let logs = Arc::new(ClaudeLogs::default());
        let r = start(Arc::clone(&logs), "cli").await.unwrap();
        let settings = PathBuf::from(&r.envs[0].1);
        let v: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
        let url = v.pointer("/hooks/UserPromptSubmit/0/hooks/0/url").unwrap().as_str().unwrap().to_string();
        let transcript = tmp.path().join("projects/x/a.jsonl");
        let body = json!({"transcript_path": transcript}).to_string();

        hit(&format!("{url}x"), &body).await;
        assert!(logs.current("cli").is_none(), "密鑰不對要忽略");
        hit(&url, &body).await;
        assert_eq!(logs.current("cli"), Some(transcript));

        drop(r);
        assert!(!settings.exists());
    }
}
