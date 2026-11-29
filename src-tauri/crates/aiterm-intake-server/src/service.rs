//! 使用者層級的常駐服務註冊（不需要管理員權限）。
//!
//! - macOS：`~/Library/LaunchAgents/com.aiterm.intake.plist`，用 `launchctl bootstrap gui/<uid>`。
//! - Linux：`~/.config/systemd/user/aiterm-intake.service`，用 `systemctl --user`。
//! - Windows：`HKCU\...\Run` 的登入自動執行項目（`reg`）。
//!
//! 這裡只負責「算出要寫什麼、要跑哪些指令」（`plan`），以及照計畫執行（`install`／`remove`）。
//! 計畫是純資料，測試可以不碰真的系統。
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LABEL: &str = "com.aiterm.intake";
pub const UNIT: &str = "aiterm-intake";
pub const WIN_NAME: &str = "AITerm Intake Server";
const WIN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub kind: &'static str,
    /// 要寫入的定義檔（Windows 沒有）。
    pub file: Option<PathBuf>,
    pub content: String,
    /// 寫檔之後依序執行；失敗的就停下來。
    pub enable: Vec<Vec<String>>,
    /// 移除時依序執行，失敗不中斷（可能本來就沒載入）。
    pub disable: Vec<Vec<String>>,
    /// 沒辦法替使用者做到、但使用者該知道的事。
    pub note: Option<String>,
}

pub fn current_kind() -> &'static str {
    if cfg!(target_os = "macos") {
        "launchd"
    } else if cfg!(windows) {
        "windows"
    } else {
        "systemd"
    }
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// `home` 是使用者家目錄（測試可傳暫存資料夾）；`uid` 只有 launchd 用到。
pub fn plan(kind: &str, exe: &Path, dir: &Path, port: u16, home: &Path, uid: &str) -> Option<Plan> {
    let (exes, dirs) = (exe.display().to_string(), dir.display().to_string());
    let log = dir.join("server.log").display().to_string();
    match kind {
        "launchd" => {
            let file = home.join("Library/LaunchAgents").join(format!("{LABEL}.plist"));
            let content = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{LABEL}</string>\n  <key>ProgramArguments</key><array>\n    <string>{}</string>\n    <string>--data-dir</string><string>{}</string>\n    <string>run</string>\n    <string>--bind</string><string>0.0.0.0:{port}</string>\n  </array>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><true/>\n  <key>StandardOutPath</key><string>{}</string>\n  <key>StandardErrorPath</key><string>{}</string>\n</dict></plist>\n",
                xml(&exes),
                xml(&dirs),
                xml(&log),
                xml(&log)
            );
            let target = format!("gui/{uid}/{LABEL}");
            let domain = format!("gui/{uid}");
            Some(Plan {
                kind: "launchd",
                enable: vec![vec!["launchctl".into(), "bootout".into(), target.clone()], vec!["launchctl".into(), "bootstrap".into(), domain, file.display().to_string()]],
                disable: vec![vec!["launchctl".into(), "bootout".into(), target]],
                file: Some(file),
                content,
                note: None,
            })
        }
        "systemd" => {
            let file = home.join(".config/systemd/user").join(format!("{UNIT}.service"));
            let q = |p: &str| format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""));
            let content = format!(
                "[Unit]\nDescription=AITerm Intake Server\nAfter=network-online.target\n\n[Service]\nExecStart={} --data-dir {} run --bind 0.0.0.0:{port}\nRestart=always\nRestartSec=5\nStandardOutput=append:{log}\nStandardError=append:{log}\n\n[Install]\nWantedBy=default.target\n",
                q(&exes),
                q(&dirs)
            );
            Some(Plan {
                kind: "systemd",
                file: Some(file),
                content,
                enable: vec![s(&["systemctl", "--user", "daemon-reload"]), s(&["systemctl", "--user", "enable", "--now", UNIT])],
                disable: vec![s(&["systemctl", "--user", "disable", "--now", UNIT]), s(&["systemctl", "--user", "daemon-reload"])],
                note: Some("要在登出後、開機後不用登入就持續執行，需要管理員執行一次：sudo loginctl enable-linger <你的帳號>".into()),
            })
        }
        "windows" => {
            let value = format!("cmd /c \"\"{exes}\" --data-dir \"{dirs}\" run --bind 0.0.0.0:{port} >> \"{log}\" 2>&1\"");
            Some(Plan {
                kind: "windows",
                file: None,
                content: value.clone(),
                enable: vec![s(&["reg", "add", WIN_KEY, "/v", WIN_NAME, "/t", "REG_SZ", "/d", &value, "/f"])],
                disable: vec![s(&["reg", "delete", WIN_KEY, "/v", WIN_NAME, "/f"])],
                note: Some("Windows 版是「登入後自動執行」，不是系統服務；移除時，目前已在執行的那一份要重新開機或在工作管理員結束。".into()),
            })
        }
        _ => None,
    }
}

fn run(cmd: &[String]) -> Result<String, String> {
    let out = Command::new(&cmd[0]).args(&cmd[1..]).output().map_err(|e| format!("無法執行 {}：{e}", cmd[0]))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{} 失敗：{}", cmd.join(" "), text.trim()))
    }
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

pub fn uid() -> String {
    Command::new("id").arg("-u").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "501".into())
}

pub fn install(p: &Plan) -> Result<(), String> {
    if let Some(f) = &p.file {
        if let Some(parent) = f.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("無法建立 {}：{e}", parent.display()))?;
        }
        std::fs::write(f, &p.content).map_err(|e| format!("無法寫入 {}：{e}", f.display()))?;
    }
    for (i, c) in p.enable.iter().enumerate() {
        // launchd 的第一步是先卸載舊的，沒載入過會失敗，這是正常的。
        let r = run(c);
        if r.is_err() && !(p.kind == "launchd" && i == 0) {
            return r.map(|_| ());
        }
    }
    Ok(())
}

pub fn remove(p: &Plan) -> Result<(), String> {
    for c in &p.disable {
        let _ = run(c);
    }
    if let Some(f) = &p.file {
        match std::fs::remove_file(f) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("無法刪除 {}：{e}", f.display())),
        }
    }
    Ok(())
}

/// 已安裝的定義內容（沒安裝回 None）。
pub fn installed_content(p: &Plan) -> Option<String> {
    match &p.file {
        Some(f) => std::fs::read_to_string(f).ok(),
        None => run(&s(&["reg", "query", WIN_KEY, "/v", WIN_NAME])).ok(),
    }
}

/// 從定義內容讀回它綁的埠。
pub fn port_in(content: &str) -> Option<u16> {
    let i = content.find("0.0.0.0:")? + "0.0.0.0:".len();
    let digits: String = content[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}
