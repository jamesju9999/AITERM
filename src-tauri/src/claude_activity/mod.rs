//! 一般終端機分頁裡手動跑的 Claude：subagent 協作側欄的後端。
//!
//! 流程：`pty_create` → `prepare` 為這個 session 寫一份 hooks 設定檔、把路徑放進
//! `AITERM_CLAUDE_SETTINGS`（shell 整合腳本的 `claude` 函式會補上 `--settings`）→
//! Claude 的 HTTP hook 打到本機接收器 → `Tree` 狀態機 → emit 完整快照給前端。

pub mod commands;
pub mod transcript;
pub mod tree;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use aiterm_core::claude_log::ClaudeLogs;
use axum::extract::{Path as AxPath, State};
use axum::routing::post;
use parking_lot::Mutex;
use serde_json::Value;

use tree::{Kind, Snapshot, ToolDetail, Tree};

/// 子行程環境變數：該 session 的 hooks 設定檔路徑。
pub const SETTINGS_ENV: &str = "AITERM_CLAUDE_SETTINGS";
/// 子行程環境變數：該 session 的 MCP 設定檔路徑。檔案一開始不存在，分頁登記給問題處理時才寫出；
/// shell 的 `claude` 函式只在檔案存在時才追加 `--mcp-config`。
pub const MCP_ENV: &str = "AITERM_CLAUDE_MCP";
const MCP_SUFFIX: &str = ".mcp.json";
/// 殘留（app 當掉沒清到）的設定檔多久後清掉。
const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);

/// 狀態變更時的通知：(session id, 完整快照)。正式版 emit Tauri 事件，測試收進 Vec。
pub type Emitter = Arc<dyn Fn(&str, &Snapshot) + Send + Sync>;

/// 原始 hook 事件的觀察者：(session id, 事件名稱如 `prompt`／`turn-end`, 原始酬載)。
/// 問題收集靠它知道派出去的提問是否已送出、這一輪是否結束；不影響 Tree。
pub type HookObserver = Arc<dyn Fn(&str, &str, &Value) + Send + Sync>;

/// 交給 `claude --settings` 的設定檔內容；`base` 是 `http://127.0.0.1:<port>/activity/<secret>/<sid>`。
pub fn settings_json(base: &str) -> String {
    let hook = |path: &str| serde_json::json!([{ "hooks": [{ "type": "http", "url": format!("{base}/{path}") }] }]);
    serde_json::json!({
        "hooks": {
            "PreToolUse": hook("pre"),
            "PostToolUse": hook("post"),
            "PostToolUseFailure": hook("post-fail"),
            "SubagentStart": hook("sub-start"),
            "SubagentStop": hook("sub-stop"),
            "SessionEnd": hook("session-end"),
            "UserPromptSubmit": hook("prompt"),
            // 問題收集用：一輪回覆結束。不進 Tree，只通知觀察者。
            "Stop": hook("turn-end"),
        }
    })
    .to_string()
}

fn purge_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > STALE_AFTER);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 啟動時清掉所有 MCP 設定檔：登記只在記憶體裡，重開之後沒有任何分頁是登記狀態，留著只會洩漏 token。
fn purge_mcp_configs(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().ends_with(MCP_SUFFIX) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct HookServer {
    port: u16,
    secret: String,
}

struct HandlerState {
    activity: Arc<ClaudeActivity>,
    secret: String,
}

pub struct ClaudeActivity {
    dir: PathBuf,
    emit: Emitter,
    sessions: Mutex<HashMap<String, Tree>>,
    /// 第一次 `prepare` 時才啟動接收器；啟動失敗＝`None`（分頁照開，只是沒有側欄）。
    server: OnceLock<Option<HookServer>>,
    observer: OnceLock<HookObserver>,
    /// 每個分頁目前的對話記錄檔，給「提問紀錄」側欄與遠端分享用。
    pub logs: Arc<ClaudeLogs>,
}

impl ClaudeActivity {
    /// 只能設定一次；之後的呼叫被忽略。
    pub fn set_observer(&self, o: HookObserver) {
        let _ = self.observer.set(o);
    }

    fn observe(&self, session_id: &str, kind: &str, body: &Value) {
        if let Some(o) = self.observer.get() {
            o(session_id, kind, body);
        }
    }

    pub fn new(dir: PathBuf, emit: Emitter) -> Arc<Self> {
        purge_stale(&dir);
        purge_mcp_configs(&dir);
        Arc::new(Self {
            dir,
            emit,
            sessions: Mutex::new(HashMap::new()),
            server: OnceLock::new(),
            observer: OnceLock::new(),
            logs: Arc::default(),
        })
    }

    /// 為新 PTY 準備：登記 session、寫設定檔，回傳要加進子行程的環境變數。
    /// 任何一步失敗都回空（不注入比注入一個壞掉的設定檔更好除錯）。
    pub fn prepare(self: &Arc<Self>, session_id: &str) -> Vec<(String, String)> {
        let Some(server) = self.server.get_or_init(|| self.start_server()).as_ref() else {
            return Vec::new();
        };
        let base = format!("http://127.0.0.1:{}/activity/{}/{}", server.port, server.secret, session_id);
        let path = self.dir.join(format!("{session_id}.json"));
        let written = std::fs::create_dir_all(&self.dir).and_then(|_| std::fs::write(&path, settings_json(&base)));
        if let Err(e) = written {
            eprintln!("claude activity: write settings failed: {e}");
            return Vec::new();
        }
        self.sessions.lock().insert(session_id.to_owned(), Tree::default());
        let mut envs = vec![(SETTINGS_ENV.to_owned(), path.to_string_lossy().into_owned())];
        if let Some(mcp) = self.mcp_config_path(session_id) {
            envs.push((MCP_ENV.to_owned(), mcp.to_string_lossy().into_owned()));
        }
        envs
    }

    /// 這個 session 的 MCP 設定檔路徑。id 只收英數與 `-`、`_`，不能拿來組出資料夾外的路徑。
    pub fn mcp_config_path(&self, session_id: &str) -> Option<PathBuf> {
        let ok = !session_id.is_empty() && session_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        ok.then(|| self.dir.join(format!("{session_id}{MCP_SUFFIX}")))
    }

    /// 套用一個 hook 事件；沒登記過的 session 一律丟棄（本機其他程式亂打也不會污染）。
    pub fn ingest(&self, session_id: &str, kind: Kind, body: &Value, now_ms: u64) {
        let snapshot = {
            let mut map = self.sessions.lock();
            let Some(tree) = map.get_mut(session_id) else { return };
            if !tree.apply(kind, body, now_ms) {
                return;
            }
            tree.snapshot()
        };
        (self.emit)(session_id, &snapshot);
    }

    /// subagent 結束後補上從 transcript 算出的 token 數。
    pub fn ingest_tokens(&self, session_id: &str, agent_id: &str, tokens: u64) {
        let snapshot = {
            let mut map = self.sessions.lock();
            let Some(tree) = map.get_mut(session_id) else { return };
            if !tree.set_tokens(agent_id, tokens) {
                return;
            }
            tree.snapshot()
        };
        (self.emit)(session_id, &snapshot);
    }

    pub fn tool_detail(&self, session_id: &str, tool_id: &str) -> Option<ToolDetail> {
        self.sessions.lock().get(session_id).and_then(|t| t.tool_detail(tool_id))
    }

    pub fn snapshot(&self, session_id: &str) -> Snapshot {
        self.sessions.lock().get(session_id).map(Tree::snapshot).unwrap_or_default()
    }

    /// PTY 關閉：丟掉狀態並刪設定檔。只處理登記過的 id，所以不能拿路徑字元亂刪檔。
    pub fn forget(&self, session_id: &str) {
        if self.sessions.lock().remove(session_id).is_some() {
            self.logs.forget(session_id);
            let _ = std::fs::remove_file(self.dir.join(format!("{session_id}.json")));
            if let Some(p) = self.mcp_config_path(session_id) {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    fn start_server(self: &Arc<Self>) -> Option<HookServer> {
        // 同步綁埠（`prepare` 從同步的 Tauri 指令呼叫，此時不在 async runtime 裡），
        // 之後交給 Tauri 的 runtime 去 serve。
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
        std_listener.set_nonblocking(true).ok()?;
        let port = std_listener.local_addr().ok()?.port();
        let secret = uuid::Uuid::new_v4().simple().to_string();
        let state = Arc::new(HandlerState { activity: self.clone(), secret: secret.clone() });
        let app = axum::Router::new()
            .route("/activity/{secret}/{sid}/{kind}", post(handle))
            .with_state(state);
        tauri::async_runtime::spawn(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(std_listener) else { return };
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("claude activity server stopped: {e}");
            }
        });
        Some(HookServer { port, secret })
    }
}

async fn handle(
    State(st): State<Arc<HandlerState>>,
    AxPath((secret, sid, kind)): AxPath<(String, String, String)>,
    body: axum::body::Bytes,
) -> &'static str {
    // 只接受自己發出去的網址；本機其他程式猜不到密鑰。
    if secret == st.secret {
        let json: Value = serde_json::from_slice(&body).unwrap_or_default();
        // 每種事件都帶主對話的路徑；`/clear` 之後會換一份。
        if let Some(p) = json.get("transcript_path").and_then(Value::as_str) {
            if st.activity.sessions.lock().contains_key(&sid) {
                st.activity.logs.note(&sid, p);
            }
        }
        st.activity.observe(&sid, &kind, &json);
        if let Some(kind) = Kind::parse(&kind) {
            st.activity.ingest(&sid, kind, &json, now_ms());
            if kind == Kind::SubStop {
                if let (Some(agent), Some(path)) = (
                    json.get("agent_id").and_then(Value::as_str),
                    json.get("agent_transcript_path").and_then(Value::as_str),
                ) {
                    let (activity, agent, path, sid) = (st.activity.clone(), agent.to_owned(), PathBuf::from(path), sid.clone());
                    // 檔案讀取放到阻塞執行緒池，不卡住接收器（hook 在等我們回應）。
                    tokio::task::spawn_blocking(move || {
                        if let Some(tokens) = transcript::transcript_tokens(&path) {
                            activity.ingest_tokens(&sid, &agent, tokens);
                        }
                    });
                }
            }
        }
    }
    // Claude Code 會把回應當成 hook 輸出解析；空物件 = 沒有意見。
    "{}"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex as StdMutex;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aiterm-claude-activity-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    type Seen = Arc<StdMutex<Vec<(String, Snapshot)>>>;
    fn activity(tag: &str) -> (Arc<ClaudeActivity>, Seen) {
        let seen: Seen = Arc::default();
        let sink = seen.clone();
        let emit: Emitter = Arc::new(move |sid, nodes| sink.lock().unwrap().push((sid.to_owned(), nodes.clone())));
        (ClaudeActivity::new(temp_dir(tag), emit), seen)
    }

    #[test]
    fn settings_json_points_every_hook_at_its_own_path() {
        let v: serde_json::Value = serde_json::from_str(&settings_json("http://h/activity/s/sid")).unwrap();
        for (event, path) in [
            ("PreToolUse", "pre"),
            ("PostToolUse", "post"),
            ("PostToolUseFailure", "post-fail"),
            ("SubagentStart", "sub-start"),
            ("SubagentStop", "sub-stop"),
            ("SessionEnd", "session-end"),
            ("UserPromptSubmit", "prompt"),
        ] {
            let h = &v["hooks"][event][0]["hooks"][0];
            assert_eq!(h["type"], "http", "{event}");
            assert_eq!(h["url"], format!("http://h/activity/s/sid/{path}"), "{event}");
        }
    }

    #[test]
    fn settings_json_also_hooks_stop_for_intake() {
        let v: serde_json::Value = serde_json::from_str(&settings_json("http://h/activity/s/sid")).unwrap();
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["url"], "http://h/activity/s/sid/turn-end");
    }

    #[tokio::test]
    async fn observer_sees_prompt_and_turn_end_through_the_real_handler() {
        let (a, _) = activity("observer");
        let seen: Arc<StdMutex<Vec<(String, String, Value)>>> = Arc::default();
        let sink = seen.clone();
        a.set_observer(Arc::new(move |sid, kind, body| {
            sink.lock().unwrap().push((sid.to_owned(), kind.to_owned(), body.clone()));
        }));
        let st = Arc::new(HandlerState { activity: a.clone(), secret: "k".into() });
        let call = |kind: &str, body: Value, secret: &str| {
            handle(
                State(st.clone()),
                AxPath((secret.to_owned(), "pty-1".to_owned(), kind.to_owned())),
                axum::body::Bytes::from(body.to_string()),
            )
        };
        assert_eq!(call("prompt", json!({"prompt": "[INTAKE#abcd1234] hi"}), "k").await, "{}");
        call("turn-end", json!({"transcript_path": "/x"}), "k").await;
        // 密鑰不對的請求（本機其他程式亂打）不可驚動觀察者。
        call("turn-end", json!({}), "wrong").await;
        let got = seen.lock().unwrap().clone();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0].1, "prompt");
        assert_eq!(got[0].2["prompt"], "[INTAKE#abcd1234] hi");
        assert_eq!((got[1].0.as_str(), got[1].1.as_str()), ("pty-1", "turn-end"));
    }

    #[test]
    fn prepare_writes_a_settings_file_and_returns_its_path_in_env() {
        let (a, _) = activity("prepare");
        let env = a.prepare("sess-1");
        assert_eq!(env.len(), 2);
        assert_eq!(env[0].0, SETTINGS_ENV);
        let text = std::fs::read_to_string(&env[0].1).unwrap();
        assert!(text.contains("/activity/"), "{text}");
        assert!(text.contains("/sess-1/pre"), "{text}");
    }

    #[test]
    fn prepare_points_the_mcp_env_at_a_file_that_does_not_exist_yet() {
        let (a, _) = activity("mcp-env");
        let env = a.prepare("sess-1");
        let (k, v) = &env[1];
        assert_eq!(k, MCP_ENV);
        assert!(v.ends_with("sess-1.mcp.json"), "{v}");
        assert!(!std::path::Path::new(v).exists(), "沒登記給問題處理之前不能有檔案，函式才不會帶入");
    }

    #[test]
    fn mcp_config_path_rejects_ids_that_could_escape_the_directory() {
        let (a, _) = activity("mcp-path");
        assert!(a.mcp_config_path("ok-1_x").is_some());
        for bad in ["", "../x", "a/b", "a\\b", "a b"] {
            assert!(a.mcp_config_path(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn forget_also_deletes_the_mcp_config() {
        let (a, _) = activity("mcp-forget");
        a.prepare("s1");
        let p = a.mcp_config_path("s1").unwrap();
        std::fs::write(&p, "{}").unwrap();
        a.forget("s1");
        assert!(!p.exists());
    }

    #[test]
    fn leftover_mcp_configs_are_removed_on_startup_even_when_fresh() {
        let dir = temp_dir("mcp-purge");
        let left = dir.join("old-tab.mcp.json");
        let keep = dir.join("other.json");
        std::fs::write(&left, "{}").unwrap();
        std::fs::write(&keep, "{}").unwrap();
        let _a = ClaudeActivity::new(dir.clone(), Arc::new(|_, _| {}));
        assert!(!left.exists(), "token 不能留在磁碟上跨重開");
        assert!(keep.exists());
    }

    #[test]
    fn ingest_updates_the_snapshot_and_emits_once_per_change() {
        let (a, seen) = activity("ingest");
        a.prepare("s1");
        let start = json!({ "agent_id": "a1", "agent_type": "general-purpose" });
        a.ingest("s1", Kind::SubStart, &start, 1);
        a.ingest("s1", Kind::SubStart, &start, 2); // 重複：不再通知
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "s1");
        assert_eq!(a.snapshot("s1").nodes.len(), 1);
    }

    #[test]
    fn ingest_tokens_updates_the_node_and_emits() {
        let (a, seen) = activity("tokens");
        a.prepare("s1");
        a.ingest("s1", Kind::SubStart, &json!({ "agent_id": "a1", "agent_type": "general-purpose" }), 1);
        a.ingest_tokens("s1", "a1", 777);
        assert_eq!(a.snapshot("s1").nodes[0].tokens, Some(777));
        assert_eq!(seen.lock().unwrap().len(), 2);
        a.ingest_tokens("s1", "a1", 777);
        assert_eq!(seen.lock().unwrap().len(), 2, "沒變就不再通知");
    }

    #[test]
    fn events_for_unregistered_sessions_are_dropped() {
        let (a, seen) = activity("unknown");
        a.ingest("ghost", Kind::SubStart, &json!({ "agent_id": "a1" }), 1);
        assert!(seen.lock().unwrap().is_empty());
        assert_eq!(a.snapshot("ghost"), Snapshot::default());
    }

    #[test]
    fn forget_drops_state_and_deletes_the_settings_file() {
        let (a, _) = activity("forget");
        let env = a.prepare("s1");
        a.forget("s1");
        assert!(!std::path::Path::new(&env[0].1).exists());
        a.ingest("s1", Kind::SubStart, &json!({ "agent_id": "a1" }), 1);
        assert!(a.snapshot("s1").nodes.is_empty(), "忘記之後的事件不再被接受");
    }

    #[test]
    fn forget_ignores_ids_that_were_never_registered() {
        let (a, _) = activity("forget-unknown");
        let victim = a.dir.join("../victim.json");
        std::fs::write(&victim, "x").ok();
        a.forget("../victim");
        assert!(victim.exists(), "沒登記過的 id 不能拿來刪檔");
        std::fs::remove_file(&victim).ok();
    }

    #[test]
    fn stale_settings_files_are_purged_on_startup_but_fresh_ones_stay() {
        let dir = temp_dir("purge");
        let old = dir.join("old.json");
        let fresh = dir.join("fresh.json");
        std::fs::write(&old, "{}").unwrap();
        std::fs::write(&fresh, "{}").unwrap();
        let f = std::fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600)).unwrap();
        purge_stale(&dir);
        assert!(!old.exists());
        assert!(fresh.exists());
    }

    /// 真的走一次 HTTP：驗證密鑰、session id、事件種類都從網址解出來，
    /// 而且錯誤的密鑰不會被接受。
    #[tokio::test]
    async fn the_http_receiver_accepts_the_real_urls_and_rejects_a_wrong_secret() {
        let (a, seen) = activity("http");
        let env = a.prepare("s1");
        let settings: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&env[0].1).unwrap()).unwrap();
        let url = settings["hooks"]["SubagentStart"][0]["hooks"][0]["url"].as_str().unwrap().to_owned();
        let client = reqwest::Client::new();

        let bad = url.replace("/activity/", "/activity/x");
        client.post(&bad).json(&json!({ "agent_id": "a1" })).send().await.unwrap();
        assert!(seen.lock().unwrap().is_empty(), "密鑰錯誤不能被接受");

        let resp = client
            .post(&url)
            .json(&json!({ "agent_id": "a1", "agent_type": "general-purpose" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.text().await.unwrap(), "{}", "Claude 會把回應當 hook 輸出解析，空物件＝沒意見");
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(a.snapshot("s1").nodes[0].id, "a1");
    }

    #[tokio::test]
    async fn a_hook_event_tells_us_the_tabs_transcript_until_the_tab_closes() {
        let (a, _) = activity("logs");
        let env = a.prepare("s1");
        let settings: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&env[0].1).unwrap()).unwrap();
        let url = settings["hooks"]["UserPromptSubmit"][0]["hooks"][0]["url"].as_str().unwrap().to_owned();
        let dir = temp_dir("projects-parent").join("projects/x");
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("a.jsonl");
        std::fs::write(&log, "{\"type\":\"user\",\"uuid\":\"q\",\"message\":{\"content\":\"一\"}}\n").unwrap();
        let body = json!({ "prompt": "一", "transcript_path": log });

        let client = reqwest::Client::new();
        client.post(url.replace("/s1/", "/unknown/")).json(&body).send().await.unwrap();
        assert!(a.logs.current_list("unknown", None).is_err(), "沒登記過的分頁不記");
        client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(a.logs.current_list("s1", None).unwrap().questions[0].text, "一");
        a.forget("s1");
        assert!(a.logs.current_list("s1", None).is_err());
    }

    /// 手動驗收（要有登入過的 `claude`，會花一點額度）：真的 claude → AITerm 的整合 shell 裡的
    /// `claude` 函式 → HTTP hook → 接收器 → 狀態機。
    /// `cargo test --lib real_claude_pipeline -- --ignored --nocapture`
    #[cfg(unix)]
    #[ignore = "needs a logged-in claude CLI and spends a little quota"]
    #[tokio::test(flavor = "multi_thread")]
    async fn real_claude_pipeline() {
        // 明細在 SessionEnd 時會跟著清空，所以每次事件都把當下看得到的明細抄一份下來。
        let seen: Seen = Arc::default();
        let details: Arc<StdMutex<HashMap<String, ToolDetail>>> = Arc::default();
        let holder: Arc<OnceLock<Arc<ClaudeActivity>>> = Arc::default();
        let (sink, det, h) = (seen.clone(), details.clone(), holder.clone());
        let emit: Emitter = Arc::new(move |sid, snap| {
            if let Some(a) = h.get() {
                for c in &snap.tools {
                    if let Some(d) = a.tool_detail(sid, &c.id) {
                        det.lock().unwrap().insert(c.id.clone(), d);
                    }
                }
            }
            sink.lock().unwrap().push((sid.to_owned(), snap.clone()));
        });
        let a = ClaudeActivity::new(temp_dir("real"), emit);
        let _ = holder.set(a.clone());
        let env = a.prepare("real-session");
        assert_eq!(env.len(), 1, "接收器沒起來");
        let spec = aiterm_core::pty::shell::default_shell().expect("a default shell");
        let mut cmd = std::process::Command::new(&spec.program);
        cmd.args(&spec.args).args([
            "-i",
            "-c",
            "claude -p --model haiku 'First use the Read tool on /nonexistent/zzz.txt (it will fail), then use Bash to run `echo hi`. Then use the Agent tool to spawn two subagents in parallel; each runs `ls` with Bash and reports the first filename. Then say done.' </dev/null",
        ]);
        for (k, v) in spec.envs.iter().chain(env.iter()) {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        println!("claude said: {}", String::from_utf8_lossy(&out.stdout));
        // claude 結束時會送 SessionEnd、圖被清空，所以看「清空前最後一份快照」。
        let last = seen.lock().unwrap().iter().map(|(_, s)| s.clone()).filter(|s| !s.nodes.is_empty()).last().unwrap_or_default();
        let (nodes, tools) = (last.nodes, last.tools);
        println!("{}", serde_json::to_string_pretty(&tools).unwrap());
        use super::tree::Status;
        assert!(tools.iter().any(|c| c.tool == "Read" && c.status == Status::Failed && c.parent.is_none()), "Read 失敗要變 failed：{tools:?}");
        assert!(tools.iter().any(|c| c.category == "shell" && c.status == Status::Done && c.parent.is_none()), "主 Claude 的 Bash：{tools:?}");
        assert!(tools.iter().any(|c| c.parent.is_some()), "subagent 的工具要掛在 subagent 底下：{tools:?}");
        assert!(tools.iter().all(|c| c.status != Status::Running), "沒有卡在 running 的：{tools:?}");
        let details = details.lock().unwrap();
        let echo = tools.iter().find(|c| c.hint == "Bash: echo hi").expect("echo hi 節點");
        assert_eq!(details[&echo.id].input, "echo hi");
        assert!(details[&echo.id].output.as_deref().is_some_and(|o| o.contains("hi")), "Bash 輸出：{:?}", details[&echo.id]);
        let read = tools.iter().find(|c| c.tool == "Read" && c.status == Status::Failed).unwrap();
        assert!(details[&read.id].input.contains("/nonexistent/zzz.txt"), "{:?}", details[&read.id]);
        assert!(details[&read.id].output.as_deref().is_some_and(|o| !o.is_empty()), "失敗要有錯誤訊息：{:?}", details[&read.id]);
        println!("echo detail: {:?}\nread detail: {:?}", details[&echo.id], details[&read.id]);
        assert!(a.snapshot("real-session").nodes.is_empty(), "claude 結束後圖要清空");
        println!("{}", serde_json::to_string_pretty(&nodes).unwrap());
        assert!(nodes.len() >= 2, "應該看到兩個 subagent：{nodes:?}");
        assert!(nodes.iter().all(|n| n.description.is_some() && n.tokens.is_some()), "{nodes:?}");
    }
}
