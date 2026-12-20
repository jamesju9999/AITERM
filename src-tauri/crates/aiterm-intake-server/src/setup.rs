//! 網頁管理精靈：`aiterm-intake-server setup`。
//!
//! 只綁 `127.0.0.1`，用一次性 token 與 Host 檢查擋掉別的網頁與 DNS rebinding；
//! 啟動服務＝用同一個執行檔產生 `run` 子行程，精靈結束時一併停掉。
use crate::members::{self, Role};
use crate::secrets::FileSecrets;
use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

const PAGE: &str = include_str!("setup.html");
const DEFAULT_PORT: u16 = 8443;

struct Ctx {
    dir: PathBuf,
    exe: PathBuf,
    token: String,
    /// 精靈自己的埠（Host 檢查用）。
    port: parking_lot::Mutex<u16>,
    child: parking_lot::Mutex<Option<(Child, u16)>>,
}

impl Ctx {
    fn running_port(&self) -> Option<u16> {
        let mut g = self.child.lock();
        match g.as_mut() {
            Some((c, p)) => match c.try_wait() {
                Ok(None) => Some(*p),
                _ => {
                    *g = None;
                    None
                }
            },
            None => None,
        }
    }
    fn stop_child(&self) {
        if let Some((mut c, _)) = self.child.lock().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub struct Handle {
    pub addr: SocketAddr,
    pub token: String,
    ctx: Arc<Ctx>,
    task: tokio::task::JoinHandle<()>,
}

impl Handle {
    /// 等到精靈結束（正常執行時就是永遠）。
    pub async fn wait(&mut self) {
        let _ = (&mut self.task).await;
    }
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/?t={}", self.addr.port(), self.token)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.ctx.stop_child();
        self.task.abort();
    }
}

/// 啟動精靈。`port` 為 0 時由系統挑；`exe` 是啟動服務時要執行的檔案（通常是自己）。
pub async fn start(dir: PathBuf, port: u16, exe: PathBuf) -> std::io::Result<Handle> {
    use rand::distr::{Alphanumeric, SampleString};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let addr = listener.local_addr()?;
    let token = Alphanumeric.sample_string(&mut rand::rng(), 32);
    let ctx = Arc::new(Ctx { dir, exe, token: token.clone(), port: parking_lot::Mutex::new(addr.port()), child: parking_lot::Mutex::new(None) });
    let api = Router::new()
        .route("/", get(page))
        .route("/api/state", get(state))
        .route("/api/init", post(init))
        .route("/api/project", post(project))
        .route("/api/invite", post(invite))
        .route("/api/start", post(start_server))
        .route("/api/stop", post(stop_server))
        .route("/api/service", get(service))
        .route("/api/service/status", get(service_status))
        .route("/api/service/install", post(service_install))
        .route("/api/service/remove", post(service_remove))
        .layer(middleware::from_fn_with_state(ctx.clone(), guard))
        .with_state(ctx.clone());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, api).await;
    });
    Ok(Handle { addr, token, ctx, task })
}

fn err(code: StatusCode, msg: impl ToString) -> Response {
    (code, Json(json!({"error": msg.to_string()}))).into_response()
}

fn bad(msg: impl ToString) -> Response {
    err(StatusCode::BAD_REQUEST, msg)
}

fn internal(e: impl std::fmt::Display) -> Response {
    err(StatusCode::INTERNAL_SERVER_ERROR, e)
}

/// Host 必須是本機＋精靈的埠；token 從標頭或網址的 `t` 帶入。
async fn guard(State(ctx): State<Arc<Ctx>>, req: Request, next: Next) -> Response {
    let port = *ctx.port.lock();
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return err(StatusCode::FORBIDDEN, "只接受本機連線");
    }
    let from_header = req.headers().get("x-setup-token").and_then(|h| h.to_str().ok()).map(str::to_string);
    let from_query = req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("t=")).map(str::to_string));
    let given = from_header.or(from_query).unwrap_or_default();
    if given.len() != ctx.token.len() || !given.bytes().zip(ctx.token.bytes()).fold(true, |ok, (a, b)| ok & (a == b)) {
        return err(StatusCode::UNAUTHORIZED, "token 不正確：請用終端機印出的網址開啟");
    }
    next.run(req).await
}

async fn page(State(ctx): State<Arc<Ctx>>, Query(_q): Query<std::collections::HashMap<String, String>>) -> Html<String> {
    Html(PAGE.replace("__SETUP_TOKEN__", &ctx.token))
}

fn on_path(names: &[&str]) -> bool {
    let Some(paths) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&paths).any(|d| names.iter().any(|n| d.join(n).is_file()))
}

fn local_ip() -> Option<String> {
    // UDP connect 不會送封包，只是讓系統挑出對外的網卡位址。
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

fn initialized(dir: &Path) -> bool {
    ["intake.db", "server.db", "secrets.key", "tls/cert.pem"].iter().all(|f| dir.join(f).exists())
}

async fn state(State(ctx): State<Arc<Ctx>>) -> Response {
    let mut out = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "dir": ctx.dir.display().to_string(),
        "exe": ctx.exe.display().to_string(),
        "initialized": false,
        "running": false,
        "listen_port": null,
        "default_port": DEFAULT_PORT,
        "local_ip": local_ip(),
        "claude": on_path(&["claude", "claude.exe", "claude.cmd"]),
        "node": crate::verify_env::node_available(),
        "projects": [],
        "members": {"active": 0, "admins": 0},
    });
    if let Some(p) = ctx.running_port() {
        out["running"] = json!(true);
        out["listen_port"] = json!(p);
    }
    if initialized(&ctx.dir) {
        out["initialized"] = json!(true);
        if let Ok(id) = crate::tls::load_or_generate(&ctx.dir, vec![]) {
            out["fingerprint"] = json!(id.fingerprint());
        }
        if let Ok(pools) = crate::db::open(&ctx.dir).await {
            let rows: Vec<(String, String, String)> = sqlx::query_as("SELECT id, name, work_dir FROM projects ORDER BY name").fetch_all(&pools.server).await.unwrap_or_default();
            out["projects"] = json!(rows.into_iter().map(|(id, name, work_dir)| json!({"id": id, "name": name, "work_dir": work_dir})).collect::<Vec<_>>());
            let ms = members::list(&pools.server).await;
            let active: Vec<_> = ms.iter().filter(|m| m.revoked_at.is_none()).collect();
            out["members"] = json!({"active": active.len(), "admins": active.iter().filter(|m| m.role == "admin").count()});
        }
    }
    Json(out).into_response()
}

#[derive(Deserialize)]
struct InitBody {
    #[serde(default)]
    sans: Vec<String>,
}

async fn init(State(ctx): State<Arc<Ctx>>, Json(b): Json<InitBody>) -> Response {
    let sans: Vec<String> = b.sans.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let run = || -> anyhow::Result<String> {
        let identity = crate::tls::load_or_generate(&ctx.dir, sans)?;
        FileSecrets::open(&ctx.dir)?;
        Ok(identity.fingerprint())
    };
    let fp = match run() {
        Ok(fp) => fp,
        Err(e) => return internal(e),
    };
    if let Err(e) = crate::db::open(&ctx.dir).await {
        return internal(e);
    }
    Json(json!({"fingerprint": fp})).into_response()
}

#[derive(Deserialize)]
struct ProjectBody {
    name: String,
    #[serde(default)]
    work_dir: String,
}

async fn project(State(ctx): State<Arc<Ctx>>, Json(b): Json<ProjectBody>) -> Response {
    if !initialized(&ctx.dir) {
        return bad("請先完成初始化");
    }
    let name = b.name.trim();
    if name.is_empty() {
        return bad("專案名稱不可空白");
    }
    let pools = match crate::db::open(&ctx.dir).await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    let id = uuid::Uuid::new_v4().to_string();
    match sqlx::query("INSERT INTO projects(id, name, work_dir, created_at) VALUES (?,?,?,?)").bind(&id).bind(name).bind(b.work_dir.trim()).bind(crate::db::now()).execute(&pools.server).await {
        Ok(_) => Json(json!({"id": id, "name": name})).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct InviteBody {
    name: String,
    role: String,
    #[serde(default)]
    address: String,
}

async fn invite(State(ctx): State<Arc<Ctx>>, Json(b): Json<InviteBody>) -> Response {
    if !initialized(&ctx.dir) {
        return bad("請先完成初始化");
    }
    let Some(role) = Role::parse(&b.role) else { return bad("角色必須是 member 或 admin") };
    if b.name.trim().is_empty() {
        return bad("名稱不可空白");
    }
    let pools = match crate::db::open(&ctx.dir).await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    match members::create_invite(&pools.server, b.name.trim(), role, crate::db::now()).await {
        Ok(inv) => Json(json!({"code": inv.code, "address": b.address.trim(), "expires_at": inv.expires_at})).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct StartBody {
    port: u16,
}

async fn port_open(port: u16) -> bool {
    tokio::time::timeout(std::time::Duration::from_millis(500), tokio::net::TcpStream::connect(("127.0.0.1", port))).await.map(|r| r.is_ok()).unwrap_or(false)
}

/// 記錄檔最後 5 行。常駐服務的記錄檔會一直長，只讀檔尾 64 KB。
fn log_tail(dir: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 64 * 1024;
    let mut buf = Vec::new();
    if let Ok(mut f) = std::fs::File::open(dir.join("server.log")) {
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).is_ok() {
            let _ = f.read_to_end(&mut buf);
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().rev().take(5).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

async fn start_server(State(ctx): State<Arc<Ctx>>, Json(b): Json<StartBody>) -> Response {
    if !initialized(&ctx.dir) {
        return bad("請先完成初始化");
    }
    if b.port == 0 {
        return bad("埠號必須是 1–65535");
    }
    if ctx.running_port().is_some() {
        return err(StatusCode::CONFLICT, "服務已經在執行");
    }
    if port_open(b.port).await {
        return bad(format!("埠 {} 已被其他程式使用，請換一個埠", b.port));
    }
    let log = match std::fs::File::create(ctx.dir.join("server.log")) {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let log2 = match log.try_clone() {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let child = Command::new(&ctx.exe).arg("--data-dir").arg(&ctx.dir).args(["run", "--bind", &format!("0.0.0.0:{}", b.port)]).stdin(Stdio::null()).stdout(log).stderr(log2).spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => return internal(format!("無法啟動 {}：{e}", ctx.exe.display())),
    };
    *ctx.child.lock() = Some((child, b.port));
    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if ctx.running_port().is_none() {
            return internal(format!("服務啟動失敗：\n{}", log_tail(&ctx.dir)));
        }
        if port_open(b.port).await {
            return Json(json!({"port": b.port})).into_response();
        }
    }
    ctx.stop_child();
    internal(format!("服務 8 秒內沒有開始接受連線：\n{}", log_tail(&ctx.dir)))
}

async fn stop_server(State(ctx): State<Arc<Ctx>>) -> Response {
    ctx.stop_child();
    Json(json!({"stopped": true})).into_response()
}

#[derive(Deserialize)]
struct ServiceQuery {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    port: Option<u16>,
}

async fn service(State(ctx): State<Arc<Ctx>>, Query(q): Query<ServiceQuery>) -> Response {
    let kind = if q.kind.is_empty() { default_kind() } else { q.kind.as_str() };
    match service_text(kind, &ctx.exe, &ctx.dir, q.port.unwrap_or(DEFAULT_PORT)) {
        Some(text) => Json(json!({"kind": kind, "text": text})).into_response(),
        None => bad("kind 必須是 systemd、launchd 或 windows"),
    }
}

fn default_kind() -> &'static str {
    crate::service::current_kind()
}

fn own_plan(ctx: &Ctx, port: u16) -> Result<crate::service::Plan, Response> {
    let Some(home) = crate::service::home_dir() else { return Err(internal("找不到使用者家目錄")) };
    crate::service::plan(default_kind(), &ctx.exe, &ctx.dir, port, &home, &crate::service::uid()).ok_or_else(|| internal("不支援的系統"))
}

async fn service_status(State(ctx): State<Arc<Ctx>>) -> Response {
    let plan = match own_plan(&ctx, DEFAULT_PORT) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let content = tokio::task::spawn_blocking(move || crate::service::installed_content(&plan)).await.ok().flatten();
    let port = content.as_deref().and_then(crate::service::port_in);
    let active = match port {
        Some(p) => port_open(p).await,
        None => false,
    };
    Json(json!({"kind": default_kind(), "installed": content.is_some(), "port": port, "active": active})).into_response()
}

async fn service_install(State(ctx): State<Arc<Ctx>>, Json(b): Json<StartBody>) -> Response {
    if !initialized(&ctx.dir) {
        return bad("請先完成初始化");
    }
    if b.port == 0 {
        return bad("埠號必須是 1–65535");
    }
    // 精靈自己啟動的那一份先停掉，常駐服務要接手同一個埠。
    ctx.stop_child();
    if port_open(b.port).await {
        return bad(format!("埠 {} 已被其他程式使用，請換一個埠", b.port));
    }
    let plan = match own_plan(&ctx, b.port) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let p2 = plan.clone();
    if let Err(e) = tokio::task::spawn_blocking(move || crate::service::install(&p2)).await.unwrap_or_else(|e| Err(e.to_string())) {
        let p3 = plan.clone();
        let _ = tokio::task::spawn_blocking(move || crate::service::remove(&p3)).await;
        return internal(e);
    }
    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if port_open(b.port).await {
            return Json(json!({"port": b.port, "note": plan.note})).into_response();
        }
    }
    // 沒起來就還原，免得留下一個每次開機都失敗的項目。
    let _ = tokio::task::spawn_blocking(move || crate::service::remove(&plan)).await;
    internal(format!("常駐服務 8 秒內沒有開始接受連線，已還原：\n{}", log_tail(&ctx.dir)))
}

async fn service_remove(State(ctx): State<Arc<Ctx>>) -> Response {
    let plan = match own_plan(&ctx, DEFAULT_PORT) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let note = plan.note.clone();
    match tokio::task::spawn_blocking(move || crate::service::remove(&plan)).await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(()) => Json(json!({"removed": true, "note": note})).into_response(),
        Err(e) => internal(e),
    }
}

/// 常駐設定範例（只產生文字，不替使用者安裝）。
pub fn service_text(kind: &str, exe: &Path, dir: &Path, port: u16) -> Option<String> {
    let (exe, dir) = (exe.display(), dir.display());
    match kind {
        "systemd" => Some(format!(
            "# 存成 /etc/systemd/system/aiterm-intake.service，然後執行：\n#   sudo systemctl daemon-reload && sudo systemctl enable --now aiterm-intake\n[Unit]\nDescription=AITerm Intake Server\nAfter=network-online.target\n\n[Service]\nExecStart={exe} --data-dir {dir} run --bind 0.0.0.0:{port}\nRestart=always\nRestartSec=5\n\n[Install]\nWantedBy=multi-user.target\n"
        )),
        "launchd" => Some(format!(
            "<!-- 存成 ~/Library/LaunchAgents/com.aiterm.intake.plist，然後執行：\n     launchctl load ~/Library/LaunchAgents/com.aiterm.intake.plist -->\n<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>com.aiterm.intake</string>\n  <key>ProgramArguments</key><array>\n    <string>{exe}</string>\n    <string>--data-dir</string><string>{dir}</string>\n    <string>run</string>\n    <string>--bind</string><string>0.0.0.0:{port}</string>\n  </array>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><true/>\n</dict></plist>\n"
        )),
        "windows" => Some(format!(
            "REM 用「系統管理員」開啟命令提示字元，貼上這一行（開機時自動執行）：\nschtasks /Create /TN \"AITerm Intake Server\" /SC ONSTART /RU SYSTEM /RL HIGHEST /TR \"\\\"{exe}\\\" --data-dir \\\"{dir}\\\" run --bind 0.0.0.0:{port}\"\nREM 立刻啟動：schtasks /Run /TN \"AITerm Intake Server\"\n"
        )),
        _ => None,
    }
}

/// 命令列入口：印網址、開瀏覽器、跑到收到結束訊號。
pub async fn run_cli(dir: PathBuf, port: u16, open_browser: bool) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let mut h = start(dir.clone(), port, exe).await?;
    let url = h.url();
    println!("管理精靈已啟動（資料夾：{}）", dir.display());
    println!("請用瀏覽器開啟：{url}");
    println!("只接受本機連線；遠端主機請先用 SSH 轉埠：ssh -L {p}:127.0.0.1:{p} <主機>", p = h.addr.port());
    println!("按 Ctrl+C 結束（由精靈啟動的服務會一併停止）。");
    if open_browser {
        open_url(&url);
    }
    tokio::select! {
        _ = h.wait() => {}
        _ = tokio::signal::ctrl_c() => println!("已結束"),
    }
    Ok(())
}

fn open_url(url: &str) {
    let r = if cfg!(target_os = "macos") {
        Command::new("open").arg(url).spawn()
    } else if cfg!(windows) {
        Command::new("cmd").args(["/C", "start", "", url]).spawn()
    } else {
        Command::new("xdg-open").arg(url).spawn()
    };
    if r.is_err() {
        println!("（無法自動開啟瀏覽器，請手動貼上網址）");
    }
}

#[cfg(test)]
mod log_tail_tests {
    #[test]
    fn only_the_last_lines_of_a_long_log_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut text: String = (0..20_000).map(|i| format!("舊的第 {i} 行\n")).collect();
        text.push_str("a\nb\nc\nd\n最後一行：埠被占用\n");
        std::fs::write(dir.path().join("server.log"), text).unwrap();
        assert_eq!(super::log_tail(dir.path()), "a\nb\nc\nd\n最後一行：埠被占用");
        assert_eq!(super::log_tail(&dir.path().join("沒有這個資料夾")), "");
    }
}
