//! 測試報告的下載：JSON、HTML、PDF（用這台主機的 Chrome 或 Edge 轉）與 ZIP。
use crate::state::AppState;
use aiterm_intake_core::testing::{problems, report, shots, Error};
use base64::Engine;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 截圖都在記憶體裡：同時最多做兩份，組合也不佔用處理請求的執行緒。
static TWO: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

const LIMIT: Duration = Duration::from_secs(60);

pub fn shots_dir(st: &AppState) -> PathBuf {
    st.data_dir.join("test-shots")
}

pub struct File {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// 產生一種格式。`zh`＝中文，否則英文。
pub async fn render(st: &AppState, round: &str, project: &str, format: &str, zh: bool) -> Result<File, Error> {
    render_value(st, report::load(&st.pools.intake, round, project).await?, format, zh).await
}

/// 內容已經準備好的報告。
pub async fn render_value(st: &AppState, v: serde_json::Value, format: &str, zh: bool) -> Result<File, Error> {
    let base = report::file_name(&v);
    if format == "json" {
        return Ok(File { name: format!("{base}.json"), mime: "application/json", bytes: serde_json::to_vec_pretty(&v).unwrap_or_default() });
    }
    let _slot = TWO.acquire().await;
    let mut images: HashMap<String, Vec<u8>> = HashMap::new();
    for (id, _, _) in report::files(&v) {
        if let Ok(b) = tokio::fs::read(shots::path(&shots_dir(st), &id)).await {
            images.insert(id, b);
        }
    }
    let stopped = |_| Error::Invalid("產生報告時中斷，請再試一次".into());
    let (v, mut images, html) = tokio::task::spawn_blocking(move || {
        let html = report::html(&v, zh, crate::db::now(), &|id| images.get(id).cloned());
        (v, images, html)
    })
    .await
    .map_err(stopped)?;
    let json = || serde_json::to_vec_pretty(&v).unwrap_or_default();
    match format {
        "html" => Ok(File { name: format!("{base}.html"), mime: "text/html; charset=utf-8", bytes: html.into_bytes() }),
        "pdf" => Ok(File { name: format!("{base}.pdf"), mime: "application/pdf", bytes: pdf(&html).await.map_err(Error::Invalid)? }),
        "zip" => {
            let mut entries = vec![("report.json".to_string(), json())];
            match pdf(&html).await {
                Ok(b) => entries.push(("report.pdf".into(), b)),
                // 沒有 PDF 也要拿得到其他檔案，並說明少了什麼。
                Err(e) => entries.push(("no-pdf.txt".into(), e.into_bytes())),
            }
            entries.push(("report.html".into(), html.into_bytes()));
            entries.extend(report::files(&v).into_iter().filter_map(|(id, _, name)| images.remove(&id).map(|b| (name, b))));
            let bytes = tokio::task::spawn_blocking(move || report::zip(entries)).await.map_err(stopped)?.map_err(|e| Error::Invalid(format!("無法產生 ZIP：{e}")))?;
            Ok(File { name: format!("{base}.zip"), mime: "application/zip", bytes })
        }
        _ => Err(Error::Invalid("不支援的格式".into())),
    }
}

/// 專案目前的問題清單：JSON、內嵌截圖的 HTML，或三樣放在一起的 ZIP（截圖用相對路徑）。
pub async fn problem_list(st: &AppState, pid: &str, project: &str, format: &str) -> Result<File, Error> {
    let (v, files) = problems::collect(&st.pools.intake, pid, project, crate::db::now()).await?;
    let base = problems::file_name(&v);
    let json = serde_json::to_vec_pretty(&v).unwrap_or_default();
    if format == "json" {
        return Ok(File { name: format!("{base}.json"), mime: "application/json", bytes: json });
    }
    if !matches!(format, "html" | "zip") {
        return Err(Error::Invalid("不支援的格式".into()));
    }
    let _slot = TWO.acquire().await;
    let mut images: HashMap<String, Vec<u8>> = HashMap::new();
    for (id, path) in files {
        if let Ok(b) = tokio::fs::read(shots::path(&shots_dir(st), &id)).await {
            images.insert(path, b);
        }
    }
    let embed = format == "html";
    let bytes = tokio::task::spawn_blocking(move || {
        if embed {
            let src = |p: &str| images.get(p).map(|b| format!("data:{};base64,{}", if p.ends_with(".png") { "image/png" } else { "image/jpeg" }, base64::engine::general_purpose::STANDARD.encode(b)));
            return Ok(problems::html(&v, &src).into_bytes());
        }
        let html = problems::html(&v, &|p| images.contains_key(p).then(|| p.to_string()));
        let mut entries = vec![("問題清單.json".to_string(), json), ("問題清單.html".to_string(), html.into_bytes())];
        entries.extend(images);
        report::zip(entries)
    })
    .await
    .map_err(|_| Error::Invalid("產生問題清單時中斷，請再試一次".into()))?
    .map_err(|e| Error::Invalid(format!("無法產生 ZIP：{e}")))?;
    let (ext, mime) = if embed { ("html", "text/html; charset=utf-8") } else { ("zip", "application/zip") };
    Ok(File { name: format!("{base}.{ext}"), mime, bytes })
}

/// Chrome 優先，沒有就用 Edge（Windows 內建）。
pub fn browser() -> Option<PathBuf> {
    aiterm_systems::browser::chrome_executable().or_else(|| {
        let mut all: Vec<PathBuf> = Vec::new();
        if cfg!(target_os = "macos") {
            all.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
        } else if cfg!(windows) {
            for var in ["ProgramFiles(x86)", "ProgramFiles"] {
                if let Ok(base) = std::env::var(var) {
                    all.push(Path::new(&base).join("Microsoft/Edge/Application/msedge.exe"));
                }
            }
        } else {
            all.extend(["/usr/bin/microsoft-edge".into(), "/usr/bin/microsoft-edge-stable".into()]);
        }
        all.into_iter().find(|p| p.exists())
    })
}

pub const NO_BROWSER: &str = "這台 server 沒有安裝 Chrome 或 Edge，無法產生 PDF。可以下載 HTML，再用瀏覽器「列印 → 另存為 PDF」";

/// 同時只轉一份。暫存資料夾用完就刪。
pub async fn pdf(html: &str) -> Result<Vec<u8>, String> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let exe = browser().ok_or(NO_BROWSER)?;
    let _one = ONE.lock().await;
    let dir = tempfile::tempdir().map_err(|e| format!("無法建立暫存資料夾：{e}"))?;
    let (page, out) = (dir.path().join("report.html"), dir.path().join("report.pdf"));
    tokio::fs::write(&page, html).await.map_err(|e| format!("無法寫入暫存檔：{e}"))?;
    let url = reqwest::Url::from_file_path(&page).map_err(|()| "暫存檔的路徑不正確".to_string())?;
    let mut child = tokio::process::Command::new(exe)
        .args(["--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-background-networking", "--no-pdf-header-footer"])
        // 報告不需要連網；連出去的一律送到沒有人聽的位址。
        .arg("--proxy-server=127.0.0.1:9")
        .arg(format!("--user-data-dir={}", dir.path().join("profile").display()))
        .arg(format!("--print-to-pdf={}", out.display()))
        .arg(url.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("無法啟動瀏覽器：{e}"))?;
    let until = tokio::time::Instant::now() + LIMIT;
    // 有些版本印完不會自己結束：檔案寫完整（結尾是 %%EOF）就算完成。
    let result = loop {
        let ended = child.try_wait().ok().flatten().is_some();
        if let Ok(b) = tokio::fs::read(&out).await {
            if b.starts_with(b"%PDF") && b[b.len().saturating_sub(32)..].windows(5).any(|w| w == b"%%EOF") {
                break Ok(b);
            }
        }
        if ended {
            break Err("瀏覽器沒有產生 PDF。Linux 上常見的原因：用 root 執行 server，或安裝的是 Snap 版 Chromium（讀不到暫存檔，請改裝 Google Chrome 或 Edge）。也可以先下載 HTML".to_string());
        }
        if tokio::time::Instant::now() > until {
            break Err("產生 PDF 超過 60 秒，已停止。請下載 HTML".to_string());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let _ = child.kill().await;
    // 瀏覽器的輔助程式可能慢一點才放開檔案；報告含截圖，不能留在暫存區。
    for _ in 0..30 {
        if !dir.path().exists() || tokio::fs::remove_dir_all(dir.path()).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    result
}
