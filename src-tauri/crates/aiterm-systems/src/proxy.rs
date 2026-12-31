//! 代理 Playwright MCP：對 AI 暴露 `sys_*` 工具（加上 `system`、`intent` 參數），
//! 把閘門的結果翻成 AI 看得懂的話。探勘結果（逾時、錯誤頁）見規格文件。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use super::approvals::{Approvals, APPROVAL_TIMEOUT};

/// 會動作的工具：一定要帶 `intent`。
const ACTING: &[&str] =
    &["click", "type", "fill_form", "press_key", "select_option", "drag", "navigate", "handle_dialog", "file_upload", "drop"];
/// 只讀取畫面或調整檢視的工具。
const READONLY: &[&str] = &[
    "snapshot", "take_screenshot", "find", "wait_for", "tabs", "navigate_back", "hover", "console_messages",
    "network_requests", "network_request", "resize",
];

fn base_name(upstream: &str) -> Option<&str> {
    upstream.strip_prefix("browser_")
}

pub fn is_acting(base: &str) -> bool {
    ACTING.contains(&base)
}

/// 把 Playwright MCP 的工具清單改成對外的清單：只留白名單、改名 `sys_*`、加參數。
pub fn expose_tools(upstream: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for t in upstream {
        let Some(base) = t["name"].as_str().and_then(base_name) else { continue };
        let acting = is_acting(base);
        if !acting && !READONLY.contains(&base) {
            continue;
        }
        let mut schema = t["inputSchema"].clone();
        if !schema.is_object() {
            schema = json!({ "type": "object", "properties": {} });
        }
        let props = schema["properties"].as_object().cloned().unwrap_or_default();
        let mut props = props;
        props.insert("system".into(), json!({ "type": "string", "description": "系統連線的 id" }));
        let mut required: Vec<Value> = schema["required"].as_array().cloned().unwrap_or_default();
        required.push(json!("system"));
        if acting {
            props.insert(
                "intent".into(),
                json!({ "type": "string", "description": "一句話說明這個動作要做什麼，並以「讀：」或「寫：」開頭表明是讀取還是寫入" }),
            );
            required.push(json!("intent"));
        }
        schema["properties"] = Value::Object(props);
        schema["required"] = Value::Array(required);
        let description = if base == "drop" {
            json!("把檔案拖放到網頁的某個區塊（沒有「選擇檔案」按鈕、只能拖曳的上傳區塊用這個）：target 是區塊的參照，paths 是檔案完整路徑。只能放這個系統設定的「可上傳資料夾」裡的檔案，其他路徑會被拒絕。這是寫入動作，intent 要以「寫：」開頭。")
        } else if base == "file_upload" {
            json!("把檔案上傳到網頁：先點網頁上的「選擇檔案」按鈕讓檔案選擇視窗出現，再呼叫這個工具並在 paths 給檔案的完整路徑。只能上傳這個系統設定的「可上傳資料夾」裡的檔案，其他路徑會被拒絕。這是寫入動作，intent 要以「寫：」開頭。")
        } else {
            t["description"].clone()
        };
        out.push(json!({
            "name": format!("sys_{base}"),
            "description": description,
            "inputSchema": schema,
        }));
    }
    out
}

/// 動作類工具沒有 `intent`（或是空白）就拒絕。
pub fn check_intent(tool: &str, args: &Value) -> Result<(), String> {
    let base = tool.strip_prefix("sys_").unwrap_or(tool);
    if !is_acting(base) {
        return Ok(());
    }
    match args["intent"].as_str() {
        Some(i) if !i.trim().is_empty() => Ok(()),
        _ => Err(format!("{tool} 必須帶 intent：一句話說明要做什麼，並以「讀：」或「寫：」開頭。")),
    }
}

pub fn is_playwright_timeout(result: &Value) -> bool {
    result["isError"] == true && result.to_string().contains("TimeoutError")
}

pub fn is_blocked_page(result: &Value) -> bool {
    result.to_string().contains("chrome-error://")
}

pub fn blocked_message(what: &str) -> String {
    format!("這個動作被閘門拒絕（{what}），請求沒有送出。不可重試同一個動作；請改用其他做法，或回報使用者需要開放寫入權限。")
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn result_text(result: &Value) -> String {
    result["content"]
        .as_array()
        .map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

/// 第一次使用時 `npx` 要先下載 Playwright MCP，網路慢的電腦一分鐘不夠。
const START_TIMEOUT: Duration = Duration::from_secs(180);
/// 只留錯誤輸出的最後這麼多，夠看出原因就好。
const STDERR_KEEP: usize = 4096;

/// 還沒回應的請求；`None`＝子行程的輸出已經結束，不會再有回應。
type Waiters = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Value>>>>>;

/// 工具沒能啟動時，從它的錯誤輸出說明原因與該怎麼做。
/// 找不到指令的訊息跟著系統語言走（而且編碼不一定是 UTF-8），所以只認指令名稱，不認句子。
fn explain_start_failure(stderr: &str, exit_code: Option<i32>) -> String {
    let low = stderr.to_lowercase();
    let from_npm = low.contains("npm err");
    let missing = ["'npx'", "\"npx\"", "'node'", "\"node\"", "command not found: npx", "npx: command not found", "npx: not found", "node: no such file"];
    if !from_npm && (exit_code == Some(127) || missing.iter().any(|m| low.contains(m))) {
        return "找不到 Node.js（npx），操作瀏覽器需要它。請到 nodejs.org 安裝 LTS 版，再完全關閉並重新開啟 AITerm。".into();
    }
    let tail = stderr.trim();
    let network = ["etimedout", "econnrefused", "econnreset", "enotfound", "eai_again", "network", "certificate", "self_signed", "e403", "e407"];
    let hint = if from_npm && network.iter().any(|m| low.contains(m)) {
        "下載瀏覽器操作工具失敗，請確認這台電腦連得到 registry.npmjs.org（公司網路可能要設定代理伺服器）。"
    } else {
        "瀏覽器操作工具（Playwright MCP）啟動失敗。"
    };
    if tail.is_empty() {
        hint.into()
    } else {
        format!("{hint}\n{tail}")
    }
}

/// 與 Playwright MCP 子行程的 stdio JSON-RPC 連線（一行一則訊息）。
pub struct Upstream {
    tx: mpsc::UnboundedSender<String>,
    next_id: AtomicU64,
    waiters: Waiters,
    child: tokio::sync::Mutex<tokio::process::Child>,
}

impl Upstream {
    /// `cdp_http` 為 `None` 時不連瀏覽器（只用來取得工具清單）。
    pub async fn spawn(cdp_http: Option<&str>, output_dir: &std::path::Path) -> Result<Self, String> {
        Self::spawn_with(cdp_http, output_dir, false, true).await
    }

    /// `allow_files`：讓 Playwright 讀工作區以外的檔案（上傳用）。只有設了可上傳資料夾的系統才開；
    /// 能上傳哪些路徑由 AITerm 自己在 `sys_file_upload` 前檢查。
    /// `snapshot_files`：每個動作後把頁面快照存進 `output_dir`。畫面上會出現金鑰的用途（自動設定）要關掉；
    /// `browser_snapshot` 直接回在結果裡，不受影響。
    pub async fn spawn_with(cdp_http: Option<&str>, output_dir: &std::path::Path, allow_files: bool, snapshot_files: bool) -> Result<Self, String> {
        let mut args = vec!["-y".to_string(), crate::PLAYWRIGHT_MCP.to_string()];
        if allow_files {
            args.push("--allow-unrestricted-file-access".to_string());
        }
        if !snapshot_files {
            args.extend(["--snapshot-mode".to_string(), "none".to_string()]);
        }
        if let Some(c) = cdp_http {
            args.extend(["--cdp-endpoint".to_string(), c.to_string()]);
        }
        args.extend(["--output-dir".to_string(), output_dir.to_string_lossy().into_owned()]);
        Self::connect(crate::launch::build_command("npx", &args), START_TIMEOUT).await
    }

    async fn connect(mut cmd: tokio::process::Command, timeout: Duration) -> Result<Self, String> {
        cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => explain_start_failure("", Some(127)),
            _ => format!("無法啟動 Playwright MCP：{e}"),
        })?;
        let mut stdin = child.stdin.take().ok_or("沒有 stdin")?;
        let stdout = child.stdout.take().ok_or("沒有 stdout")?;
        let mut stderr = child.stderr.take().ok_or("沒有 stderr")?;
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let waiters: Waiters = Arc::new(Mutex::new(Some(HashMap::new())));
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        // 要一直讀到底：沒人讀的話管線會塞滿，子行程就卡住了。
        let errors: Arc<Mutex<Vec<u8>>> = Arc::default();
        let e = errors.clone();
        let stderr_done = tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            while let Ok(n @ 1..) = stderr.read(&mut buf).await {
                let mut kept = e.lock();
                kept.extend_from_slice(&buf[..n]);
                let extra = kept.len().saturating_sub(STDERR_KEEP);
                kept.drain(..extra);
            }
        });
        let w = waiters.clone();
        tokio::spawn(async move {
            let mut out = BufReader::new(stdout);
            let mut line = Vec::new();
            while let Ok(1..) = out.read_until(b'\n', &mut line).await {
                let parsed = serde_json::from_slice::<Value>(&line);
                line.clear();
                let Ok(v) = parsed else { continue };
                if let Some(id) = v["id"].as_u64() {
                    if let Some(tx) = w.lock().as_mut().and_then(|m| m.remove(&id)) {
                        let _ = tx.send(v);
                    }
                }
            }
            // 子行程結束：等回應的人立刻得到錯誤，不要等到逾時。
            w.lock().take();
        });
        let up = Self { tx, next_id: AtomicU64::new(1), waiters, child: tokio::sync::Mutex::new(child) };
        if let Err(e) = up.request("initialize", crate::launch::initialize_params(), timeout).await {
            if up.waiters.lock().is_some() {
                let said = String::from_utf8_lossy(&errors.lock()).trim().to_string();
                return Err(format!(
                    "{e}（等了 {} 秒）。第一次使用要下載瀏覽器操作工具：請確認這台電腦連得到 registry.npmjs.org，再試一次。{}{said}",
                    timeout.as_secs(),
                    if said.is_empty() { "" } else { "\n" }
                ));
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), stderr_done).await;
            let code = tokio::time::timeout(Duration::from_secs(2), up.child.lock().await.wait()).await.ok().and_then(Result::ok).and_then(|s| s.code());
            let said = String::from_utf8_lossy(&errors.lock()).into_owned();
            return Err(explain_start_failure(&said, code));
        }
        let _ = up.tx.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string());
        Ok(up)
    }

    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.waiters.lock().as_mut().ok_or("Playwright MCP 已結束")?.insert(id, tx);
        self.tx
            .send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string())
            .map_err(|_| "Playwright MCP 已結束".to_string())?;
        let v = tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| format!("Playwright MCP {method} 逾時"))?
            .map_err(|_| "Playwright MCP 已結束".to_string())?;
        if let Some(e) = v.get("error") {
            return Err(format!("Playwright MCP {method} 失敗：{e}"));
        }
        Ok(v["result"].clone())
    }

    pub async fn kill(&self) {
        let _ = self.child.lock().await.kill().await;
    }
}

/// 取得對外的工具清單：啟動一個不連瀏覽器的 Playwright MCP 讀 `tools/list` 後關掉。
pub async fn fetch_catalog(output_dir: &std::path::Path) -> Result<Vec<Value>, String> {
    let up = Upstream::spawn(None, output_dir).await?;
    let list = up.request("tools/list", json!({}), Duration::from_secs(30)).await;
    up.kill().await;
    let list = list?;
    Ok(expose_tools(list["tools"].as_array().map(Vec::as_slice).unwrap_or(&[])))
}

/// 一個系統的代理：持有上游連線與閘門共享的狀態。
pub struct Proxy {
    pub system_id: String,
    upstream: Upstream,
    tools: Vec<Value>,
    approvals: Arc<Approvals>,
    intent: Arc<Mutex<String>>,
    manual: Arc<std::sync::atomic::AtomicBool>,
    last_denied: Arc<Mutex<Option<String>>>,
}

impl Proxy {
    pub async fn start(
        system_id: &str,
        upstream: Upstream,
        approvals: Arc<Approvals>,
        intent: Arc<Mutex<String>>,
        manual: Arc<std::sync::atomic::AtomicBool>,
        last_denied: Arc<Mutex<Option<String>>>,
    ) -> Result<Self, String> {
        let list = upstream.request("tools/list", json!({}), Duration::from_secs(30)).await?;
        let tools = expose_tools(list["tools"].as_array().map(Vec::as_slice).unwrap_or(&[]));
        Ok(Self { system_id: system_id.into(), upstream, tools, approvals, intent, manual, last_denied })
    }

    /// 第一次工具呼叫會讓 Playwright MCP 連上瀏覽器，剛啟動的 Chrome（首次開啟、載入設定檔）
    /// 偶爾超過它 30 秒的連線逾時，使用者的第一個動作就會白白失敗（真機實測遇到）。
    /// 先用一個無害的呼叫把連線建好，逾時就再試。
    pub async fn warm_up(&self) {
        for _ in 0..3 {
            match self.upstream_call("browser_tabs", json!({ "action": "list" })).await {
                Ok(r) if is_playwright_timeout(&r) => continue,
                _ => return,
            }
        }
    }

    pub fn tools(&self) -> &[Value] {
        &self.tools
    }

    pub async fn close(&self) {
        self.upstream.kill().await;
    }

    async fn upstream_call(&self, name: &str, args: Value) -> Result<Value, String> {
        self.upstream.request("tools/call", json!({ "name": name, "arguments": args }), Duration::from_secs(90)).await
    }

    /// 主程式自己用的上游呼叫（例如 `browser_evaluate` 讀元素的值），不經過 AI 的工具清單與意圖檢查。
    pub async fn internal_call(&self, upstream_tool: &str, args: Value) -> Result<Value, String> {
        self.upstream_call(upstream_tool, args).await
    }

    /// 轉發一次工具呼叫，並把閘門造成的結果改寫成 AI 看得懂的話。
    pub async fn call(&self, tool: &str, mut args: Value) -> Result<Value, String> {
        let base = tool.strip_prefix("sys_").ok_or_else(|| format!("未知的工具：{tool}"))?;
        if !self.tools.iter().any(|t| t["name"] == tool) {
            return Err(format!("未知的工具：{tool}"));
        }
        check_intent(tool, &args)?;
        if self.manual.load(Ordering::SeqCst) {
            return Ok(text_result("使用者目前接手操作中，請稍候；使用者交還後再繼續。".into(), true));
        }
        if let Some(i) = args["intent"].as_str() {
            *self.intent.lock() = i.to_string();
        }
        if let Some(o) = args.as_object_mut() {
            o.remove("system");
            o.remove("intent");
        }
        let mut result = self.upstream_call(&format!("browser_{base}"), args).await?;

        if is_playwright_timeout(&result) && self.approvals.has_pending(&self.system_id) {
            // 這個動作的請求正等使用者核准。Playwright 自己的逾時不能讓 AI 看到，否則它會以為失敗而重送。
            let deadline = tokio::time::Instant::now() + APPROVAL_TIMEOUT + Duration::from_secs(5);
            while self.approvals.has_pending(&self.system_id) && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            let snap = self.upstream_call("browser_snapshot", json!({})).await?;
            if is_blocked_page(&snap) {
                result = snap;
            } else {
                return Ok(text_result(
                    format!("這個動作需要人工核准，使用者已處理。是否核准以最新畫面為準：\n{}", result_text(&snap)),
                    false,
                ));
            }
        }
        if is_blocked_page(&result) {
            let what = self.last_denied.lock().clone().unwrap_or_else(|| "寫入請求".into());
            let _ = self.upstream_call("browser_navigate_back", json!({})).await;
            return Ok(text_result(blocked_message(&what), true));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whitelisted_tools_are_exposed_and_get_system_and_intent_params() {
        let upstream = json!([
            {"name":"browser_click","description":"Click","inputSchema":{"type":"object","properties":{"target":{"type":"string"}},"required":["target"]}},
            {"name":"browser_evaluate","description":"Eval","inputSchema":{"type":"object","properties":{}}},
            {"name":"browser_snapshot","description":"Snap","inputSchema":{"type":"object","properties":{}}}
        ]);
        let tools = expose_tools(upstream.as_array().unwrap());
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["sys_click", "sys_snapshot"], "evaluate 不開放");
        assert_eq!(tools[0]["inputSchema"]["required"], json!(["target", "system", "intent"]));
        assert_eq!(tools[1]["inputSchema"]["required"], json!(["system"]), "唯讀的 snapshot 不必 intent");
        assert!(tools[0]["inputSchema"]["properties"]["target"].is_object(), "原本的參數要保留");
    }

    #[test]
    fn dangerous_tools_are_never_exposed() {
        let names = ["evaluate", "run_code_unsafe", "close", "emulate_media"];
        let upstream: Vec<Value> =
            names.iter().map(|n| json!({"name": format!("browser_{n}"), "inputSchema": {"type":"object"}})).collect();
        assert!(expose_tools(&upstream).is_empty());
    }

    #[test]
    fn acting_tools_without_intent_are_rejected() {
        let err = check_intent("sys_click", &json!({"system":"s","target":"e4"})).unwrap_err();
        assert!(err.contains("intent"));
        assert!(check_intent("sys_click", &json!({"system":"s","intent":"  "})).is_err(), "空白不算");
        assert!(check_intent("sys_click", &json!({"system":"s","target":"e4","intent":"讀：點查詢"})).is_ok());
        assert!(check_intent("sys_snapshot", &json!({"system":"s"})).is_ok());
    }

    #[test]
    fn a_timeout_is_recognised_only_when_it_is_an_error_timeout() {
        let timeout = json!({"content":[{"type":"text","text":"### Error\nTimeoutError: browserBackend.callTool: Timeout 5000ms exceeded."}],"isError":true});
        assert!(is_playwright_timeout(&timeout));
        assert!(!is_playwright_timeout(&json!({"content":[{"type":"text","text":"ok"}]})));
        assert!(!is_playwright_timeout(&json!({"content":[{"type":"text","text":"page says TimeoutError"}]})), "沒有 isError 不算");
    }

    #[test]
    fn a_gate_blocked_page_is_rewritten_for_the_ai() {
        let blocked = json!({"content":[{"type":"text","text":"### Page\n- Page URL: chrome-error://chromewebdata/\n"}]});
        assert!(is_blocked_page(&blocked));
        assert!(!is_blocked_page(&json!({"content":[{"type":"text","text":"- Page URL: https://x/"}]})));
        let msg = blocked_message("POST /orders");
        assert!(msg.contains("被閘門拒絕") && msg.contains("不可重試") && msg.contains("POST /orders"));
    }

    #[test]
    fn a_failed_start_says_what_is_wrong_and_what_to_do() {
        // 中文 Windows 的訊息是 Big5，解不開的字會變成 �，但指令名稱還在。
        for (stderr, code) in [
            ("'npx' is not recognized as an internal or external command,\r\noperable program or batch file.", Some(1)),
            ("'npx' \u{fffd}\u{fffd}\u{fffd}O\u{fffd}\u{fffd}\u{fffd}\u{fffd}", Some(1)),
            ("'\"node\"' is not recognized as an internal or external command", Some(1)),
            ("zsh:1: command not found: npx", Some(127)),
            ("env: node: No such file or directory", Some(127)),
            ("", Some(127)),
        ] {
            let m = explain_start_failure(stderr, code);
            assert!(m.contains("找不到 Node.js") && m.contains("重新開啟 AITerm"), "{stderr}：{m}");
        }
        let net = explain_start_failure("npm error code ETIMEDOUT\nnpm error network request to https://registry.npmjs.org/x failed", Some(1));
        assert!(net.contains("registry.npmjs.org") && net.contains("代理伺服器") && net.contains("code ETIMEDOUT"), "{net}");
        let other = explain_start_failure("npm error could not determine executable for 'npx'", Some(1));
        assert!(other.starts_with("瀏覽器操作工具") && other.contains("could not determine"), "{other}");
    }

    #[cfg(unix)]
    async fn start(script: &str, timeout: Duration) -> (Result<Upstream, String>, Duration) {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.args(["-c", script]);
        let t0 = std::time::Instant::now();
        let r = Upstream::connect(cmd, timeout).await;
        (r, t0.elapsed())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_tool_that_dies_at_startup_is_reported_at_once_not_after_the_timeout() {
        let (r, took) = start("echo 'npm error code ECONNREFUSED' >&2; exit 1", Duration::from_secs(60)).await;
        let e = r.err().unwrap();
        assert!(e.contains("ECONNREFUSED") && e.contains("registry.npmjs.org"), "{e}");
        assert!(took < Duration::from_secs(20), "{took:?}");
        let gone = Upstream::connect(tokio::process::Command::new("/definitely/not/here"), Duration::from_secs(60)).await.err().unwrap();
        assert!(gone.contains("找不到 Node.js"), "{gone}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_tool_that_never_answers_times_out_with_advice() {
        let (r, _) = start("echo downloading >&2; exec sleep 30", Duration::from_secs(2)).await;
        let e = r.err().unwrap();
        assert!(e.contains("initialize 逾時") && e.contains("第一次使用") && e.contains("downloading"), "{e}");
    }

    /// 大量錯誤輸出不能塞住它，雜訊與非 UTF-8 的行也不能讓連線斷掉；中途結束後的請求立刻失敗。
    #[cfg(unix)]
    #[tokio::test]
    async fn noise_does_not_break_a_working_tool_and_a_later_death_is_noticed() {
        let script = r#"head -c 300000 /dev/zero | tr '\0' 'x' >&2; printf '\261\262\n'; read a; echo '{"jsonrpc":"2.0","id":1,"result":{}}'; read b; read c; exit 0"#;
        let (r, _) = start(script, Duration::from_secs(20)).await;
        let up = r.unwrap_or_else(|e| panic!("{e}"));
        let t0 = std::time::Instant::now();
        for _ in 0..2 {
            let e = up.request("tools/list", json!({}), Duration::from_secs(60)).await.unwrap_err();
            assert!(e.contains("已結束"), "{e}");
        }
        assert!(t0.elapsed() < Duration::from_secs(20));
    }

    /// 需要真的 Chrome 與網路（npx 取 Playwright MCP）：
    /// `cargo test -p app --lib -- --ignored --test-threads=1 systems::proxy`
    #[tokio::test]
    #[ignore]
    async fn read_only_through_the_proxy_gives_the_ai_a_clear_refusal_and_the_server_sees_nothing() {
        use crate::browser;
        use crate::cdp::{run_gate, GateCtx, GateEvent};
        use crate::testsite::{conn, fake_site};
        use crate::types::Mode;

        let (port, posts) = fake_site().await;
        let dir = tempfile::tempdir().unwrap();
        let mut b = browser::launch(dir.path(), "t", "about:blank").await.unwrap();
        let approvals = Arc::new(Approvals::new());
        let last_denied: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let ld = last_denied.clone();
        let emit: Arc<dyn Fn(GateEvent) + Send + Sync> = Arc::new(move |e| {
            if let GateEvent::Denied { method, url, .. } = e {
                *ld.lock() = Some(format!("{method} {url}"));
            }
        });
        let ctx = GateCtx::new(conn(port, Mode::ReadOnly), approvals.clone(), emit);
        let (intent, manual) = (ctx.intent.clone(), ctx.manual.clone());
        let ws = b.ws_url.clone();
        let gate = tokio::spawn(async move { run_gate(&ws, ctx).await });
        tokio::time::sleep(Duration::from_millis(800)).await;

        let up = Upstream::spawn(Some(&b.cdp_http()), dir.path()).await.unwrap();
        let proxy = Proxy::start("t", up, approvals, intent, manual, last_denied).await.unwrap();
        assert!(proxy.tools().iter().any(|t| t["name"] == "sys_click"));

        let url = format!("http://127.0.0.1:{port}/");
        proxy.call("sys_navigate", json!({"system":"t","url":url,"intent":"讀：開首頁"})).await.unwrap();
        let snap = proxy.call("sys_snapshot", json!({"system":"t"})).await.unwrap();
        let text = result_text(&snap);
        let r = text.split("button \"Save\" [ref=").nth(1).and_then(|s| s.split(']').next()).expect(&text).to_string();
        let click = proxy.call("sys_click", json!({"system":"t","target":r,"intent":"寫：按儲存"})).await.unwrap();
        let said = result_text(&click);
        assert!(said.contains("被閘門拒絕") && said.contains("POST"), "{said}");
        assert_eq!(posts.load(Ordering::SeqCst), 0, "伺服器不該收到 POST");

        proxy.close().await;
        gate.abort();
        b.close().await;
    }

    /// 上傳：點「選擇檔案」→ `sys_file_upload` → 送出，伺服器要收到檔案內容。
    /// `cargo test -p app --lib -- --ignored --test-threads=1 systems::proxy::tests::a_file_can_be_uploaded`
    #[tokio::test]
    #[ignore]
    async fn a_file_can_be_uploaded_through_the_proxy() {
        use crate::browser;
        use crate::cdp::{run_gate, GateCtx, GateEvent};
        use crate::testsite::{conn, fake_site_with_bodies};
        use crate::types::Mode;

        let (port, posts, bodies) = fake_site_with_bodies().await;
        let dir = tempfile::tempdir().unwrap();
        let file = tempfile::tempdir().unwrap();
        let path = file.path().join("report.txt");
        std::fs::write(&path, "UPLOAD-MARKER-123").unwrap();
        let mut b = browser::launch(dir.path(), "t", "about:blank").await.unwrap();
        let approvals = Arc::new(Approvals::new());
        let last_denied: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let emit: Arc<dyn Fn(GateEvent) + Send + Sync> = Arc::new(|_| {});
        let ctx = GateCtx::new(conn(port, Mode::Autonomous), approvals.clone(), emit);
        let (intent, manual) = (ctx.intent.clone(), ctx.manual.clone());
        let ws = b.ws_url.clone();
        let gate = tokio::spawn(async move { run_gate(&ws, ctx).await });
        tokio::time::sleep(Duration::from_millis(800)).await;

        let up = Upstream::spawn_with(Some(&b.cdp_http()), dir.path(), true, true).await.unwrap();
        let proxy = Proxy::start("t", up, approvals, intent, manual, last_denied).await.unwrap();
        proxy.call("sys_navigate", json!({"system":"t","url":format!("http://127.0.0.1:{port}/upload"),"intent":"讀：開上傳頁"})).await.unwrap();
        let snap = result_text(&proxy.call("sys_snapshot", json!({"system":"t"})).await.unwrap());
        let r = snap.split("button \"Choose File\" [ref=").nth(1).or_else(|| snap.split("[ref=").nth(2)).and_then(|s| s.split(']').next()).expect(&snap).to_string();
        proxy.call("sys_click", json!({"system":"t","target":r,"intent":"讀：開檔案選擇"})).await.unwrap();
        let up_res = proxy.call("sys_file_upload", json!({"system":"t","paths":[path.display().to_string()],"intent":"寫：上傳報表"})).await.unwrap();
        assert!(up_res["isError"] != true, "{}", result_text(&up_res));
        let snap = result_text(&proxy.call("sys_snapshot", json!({"system":"t"})).await.unwrap());
        let send = snap.split("button \"Send\" [ref=").nth(1).and_then(|s| s.split(']').next()).expect(&snap).to_string();
        proxy.call("sys_click", json!({"system":"t","target":send,"intent":"寫：送出"})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        // 假伺服器只讀一次 socket，檔案內容可能還沒到；收到帶檔名的 multipart 部分就證明檔案被送出了。
        assert!(bodies.lock().iter().any(|b| b.contains("filename=\"report.txt\"")), "伺服器沒收到上傳的檔案：{:?}", bodies.lock());

        proxy.close().await;
        gate.abort();
        b.close().await;
    }

    /// 純拖曳區塊（沒有檔案輸入框）：`sys_drop` 放檔案 → 伺服器要收到帶檔名的檔案。
    /// `cargo test -p app --lib -- --ignored --test-threads=1 systems::proxy::tests::a_file_can_be_dropped`
    #[tokio::test]
    #[ignore]
    async fn a_file_can_be_dropped_onto_a_drop_zone() {
        use crate::browser;
        use crate::cdp::{run_gate, GateCtx, GateEvent};
        use crate::testsite::{conn, fake_site_with_bodies};
        use crate::types::Mode;

        let (port, posts, bodies) = fake_site_with_bodies().await;
        let dir = tempfile::tempdir().unwrap();
        let file = tempfile::tempdir().unwrap();
        let path = file.path().join("dropped.txt");
        std::fs::write(&path, "DROP-MARKER-456").unwrap();
        let mut b = browser::launch(dir.path(), "t", "about:blank").await.unwrap();
        let approvals = Arc::new(Approvals::new());
        let last_denied: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let emit: Arc<dyn Fn(GateEvent) + Send + Sync> = Arc::new(|_| {});
        let ctx = GateCtx::new(conn(port, Mode::Autonomous), approvals.clone(), emit);
        let (intent, manual) = (ctx.intent.clone(), ctx.manual.clone());
        let ws = b.ws_url.clone();
        let gate = tokio::spawn(async move { run_gate(&ws, ctx).await });
        tokio::time::sleep(Duration::from_millis(800)).await;

        let up = Upstream::spawn_with(Some(&b.cdp_http()), dir.path(), true, true).await.unwrap();
        let proxy = Proxy::start("t", up, approvals, intent, manual, last_denied).await.unwrap();
        assert!(proxy.tools().iter().any(|t| t["name"] == "sys_drop"), "sys_drop 要有對外");
        proxy.call("sys_navigate", json!({"system":"t","url":format!("http://127.0.0.1:{port}/drop"),"intent":"讀：開拖曳頁"})).await.unwrap();
        let snap = result_text(&proxy.call("sys_snapshot", json!({"system":"t"})).await.unwrap());
        let r = snap.split("button \"Drop here\" [ref=").nth(1).and_then(|s| s.split(']').next()).expect(&snap).to_string();
        let res = proxy.call("sys_drop", json!({"system":"t","target":r,"paths":[path.display().to_string()],"intent":"寫：拖放報表"})).await.unwrap();
        assert!(res["isError"] != true, "{}", result_text(&res));
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert_eq!(posts.load(Ordering::SeqCst), 1, "拖放後頁面應該送出一個 POST");
        assert!(bodies.lock().iter().any(|b| b.contains("filename=\"dropped.txt\"")), "伺服器沒收到拖放的檔案：{:?}", bodies.lock());

        proxy.close().await;
        gate.abort();
        b.close().await;
    }

    /// 請求被扣住等核准時 Playwright 約 5 秒後會逾時；代理不能把逾時回給 AI，要等使用者決定。
    #[tokio::test]
    #[ignore]
    async fn a_click_waiting_for_approval_does_not_surface_playwrights_timeout() {
        use crate::browser;
        use crate::cdp::{run_gate, GateCtx, GateEvent};
        use crate::testsite::{conn, fake_site};
        use crate::types::Mode;

        let (port, posts) = fake_site().await;
        let dir = tempfile::tempdir().unwrap();
        let mut b = browser::launch(dir.path(), "t", "about:blank").await.unwrap();
        let approvals = Arc::new(Approvals::new());
        let ap = approvals.clone();
        let emit: Arc<dyn Fn(GateEvent) + Send + Sync> = Arc::new(move |e| {
            if let GateEvent::NeedApproval { id, .. } = e {
                let ap = ap.clone();
                // 比 Playwright 的 5 秒逾時更晚才核准。
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(8)).await;
                    ap.decide(&id, true);
                });
            }
        });
        let ctx = GateCtx::new(conn(port, Mode::ApproveEach), approvals.clone(), emit);
        let (intent, manual) = (ctx.intent.clone(), ctx.manual.clone());
        let ws = b.ws_url.clone();
        let gate = tokio::spawn(async move { run_gate(&ws, ctx).await });
        tokio::time::sleep(Duration::from_millis(800)).await;
        let up = Upstream::spawn(Some(&b.cdp_http()), dir.path()).await.unwrap();
        let proxy = Proxy::start("t", up, approvals, intent, manual, Arc::new(Mutex::new(None))).await.unwrap();

        let url = format!("http://127.0.0.1:{port}/");
        proxy.call("sys_navigate", json!({"system":"t","url":url,"intent":"讀：開首頁"})).await.unwrap();
        let snap = proxy.call("sys_snapshot", json!({"system":"t"})).await.unwrap();
        let text = result_text(&snap);
        let r = text.split("button \"Save\" [ref=").nth(1).and_then(|s| s.split(']').next()).expect(&text).to_string();
        let click = proxy.call("sys_click", json!({"system":"t","target":r,"intent":"寫：按儲存"})).await.unwrap();
        let said = result_text(&click);
        assert!(!said.contains("TimeoutError"), "AI 不該看到 Playwright 的逾時：{said}");
        assert!(said.contains("人工核准"), "{said}");
        assert_eq!(posts.load(Ordering::SeqCst), 1, "核准後伺服器收到一次");

        proxy.close().await;
        gate.abort();
        b.close().await;
    }
}
