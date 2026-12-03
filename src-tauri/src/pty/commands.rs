use portable_pty::PtySize;
use serde::Deserialize;
use tauri::{AppHandle, State};

use super::error::PtyError;
use super::PtyManager;

#[derive(Debug, Deserialize)]
pub struct PtySizeArg {
    pub rows: u16,
    pub cols: u16,
}

impl From<PtySizeArg> for PtySize {
    fn from(s: PtySizeArg) -> Self {
        PtySize {
            rows: s.rows,
            cols: s.cols,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

#[tauri::command]
pub fn pty_create(
    app: AppHandle,
    manager: State<'_, std::sync::Arc<PtyManager>>,
    bridge: State<'_, std::sync::Arc<crate::bridge::BridgeState>>,
    secrets: State<'_, std::sync::Arc<crate::secret::SecretStore>>,
    size: PtySizeArg,
    cwd: Option<String>,
    claude_bridge: Option<bool>,
) -> Result<String, PtyError> {
    let cwd = cwd.map(std::path::PathBuf::from);
    // server 沒在跑就不注入 —— 注入指向死埠的位址比不注入更難除錯。
    let bridge_env = match (claude_bridge.unwrap_or(false), bridge.port()) {
        (true, Some(port)) => secrets
            .get(crate::bridge::auth::BRIDGE_TOKEN_KEY)
            .ok()
            .flatten()
            .map(|t| (port, t)),
        _ => None,
    };
    crate::pty::create_with_app(&manager, app, size.into(), cwd, bridge_env)
}

#[tauri::command]
pub fn pty_write(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
    data: String,
) -> Result<(), PtyError> {
    // 後端正在替這個分頁打字（派工貼提示詞）時，這裡的輸入會先暫存，等它打完才送進去。
    manager.write_user(&id, data.as_bytes())?;
    // 前端寫入就是使用者在打字（程式派工是後端直接寫，不經過這裡）：派工卡據此判斷使用者接手了。
    manager.note_user_input(&id, data.as_bytes());
    Ok(())
}

#[tauri::command]
pub fn pty_resize(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
    size: PtySizeArg,
) -> Result<(), PtyError> {
    manager.resize(&id, size.into())
}

#[tauri::command]
pub fn pty_close(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    activity: State<'_, std::sync::Arc<crate::claude_activity::ClaudeActivity>>,
    id: String,
) -> Result<(), PtyError> {
    let result = manager.close(&id);
    activity.forget(&id);
    result
}

/// Return the shell type for a PTY session ("pwsh", "cmd", "bash", or "unknown").
#[tauri::command]
pub fn pty_get_shell_type(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
) -> Option<String> {
    manager.get_shell_variant(&id).map(|v| match v {
        super::cd_parser::ShellVariant::Pwsh => "pwsh".into(),
        super::cd_parser::ShellVariant::Cmd => "cmd".into(),
        super::cd_parser::ShellVariant::Bash => "bash".into(),
        super::cd_parser::ShellVariant::Unknown => "unknown".into(),
    })
}

/// 已安裝但不在 AITerm 行程 PATH 上的 PowerShell 7 路徑。
///
/// 前端只在確認這個分頁跑的是 Windows PowerShell 5.1 之後才呼叫，所以正常
/// 情況（7.x、或非 Windows）完全不會執行到這裡。
#[tauri::command]
pub fn detect_powershell7() -> Option<String> {
    aiterm_core::pty::shell::find_powershell7().map(|p| p.to_string_lossy().into_owned())
}

/// Normalize a path to use forward slashes on all platforms.
fn norm(p: impl AsRef<std::path::Path>) -> String {
    p.as_ref().to_string_lossy().replace('\\', "/")
}

/// Get the current working directory of a PTY session.
#[tauri::command]
pub fn pty_get_cwd(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
) -> Option<String> {
    manager.get_cwd(&id).map(|p| norm(&p))
}

/// Return the last ~4 KiB of ANSI-stripped PTY output for the session.
#[tauri::command]
pub fn pty_get_recent_output(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
) -> Option<String> {
    manager.get_recent_output(&id, 4096)
}

/// 主動要求檢查目前 session 最近一次指令是否像是權限不足失敗。前端在收到
/// OSC 133 D（指令結束）時呼叫。
///
/// 兩個訊號是 OR 的關係：exit code 740（`ERROR_ELEVATION_REQUIRED`）跟語言
/// 與 shell 種類都無關，是主要防線；文字比對只認得固定的英文字串，在地化
/// 系統（例如繁體中文 Windows 上的 DISM 錯誤訊息）常常完全比對不到，只當輔
/// 助訊號。實機測試中，純文字比對在繁中系統上對 `DISM /Online
/// /Cleanup-Image /RestoreHealth`（exit 740）完全沒反應，加上 exit code 檢
/// 查後才抓到。
#[tauri::command]
pub fn pty_check_permission_denied(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
) -> bool {
    if manager
        .last_exit_code(&id)
        .is_some_and(aiterm_core::pty::detection::exit_code_indicates_permission_denied)
    {
        return true;
    }
    let Some(output) = manager.get_recent_output(&id, 4096) else { return false };
    let Some(variant) = manager.get_shell_variant(&id) else { return false };
    aiterm_core::pty::detection::looks_like_permission_denied(&output, variant)
}

/// 使用者確認要提權後呼叫。回傳 `true` 代表已經開始提權（或沿用既有的已提
/// 權 channel），`false` 代表使用者在 UAC 對話框按了取消。
///
/// **`async fn` + `spawn_blocking`，不是 plain fn**：`elevate_with_app` 一路
/// 呼叫到 `spawn_windows`，後者文件明載會無限期阻塞呼叫的執行緒（UAC 對話
/// 框等待使用者回應，可能是好幾分鐘；接著具名管線 `ConnectNamedPipe` 完全
/// 沒有逾時）。這個專案對「會阻塞、且阻塞時間不是毫秒等級」的操作，既有的
/// 一致作法是 `async fn` 包 `tokio::task::spawn_blocking`（見
/// `vcs/git.rs` 的 `git()`、`code_assistant/mod.rs`、`document_convert/mod.rs`
/// ——尤其 `git()` 那段註解，理由完全一樣：直接阻塞會佔住一條 tokio 工作執行
/// 緒直到呼叫結束，期間其他背景工作會被一起拖住）。這裡的阻塞時間比那些
/// case 更極端（無上限，取決於使用者何時回應 UAC），沒有理由退回更寬鬆的
/// 作法；不依賴「Tauri 對 plain fn 指令預設會另開執行緒」這個框架層級的隱含
/// 行為，改成顯式、跟本專案其餘阻塞操作一致的寫法。
#[tauri::command]
pub async fn pty_elevate(
    app: tauri::AppHandle,
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
) -> Result<bool, PtyError> {
    let manager = manager.inner().clone();
    let variant = manager
        .get_shell_variant(&id)
        .unwrap_or(super::cd_parser::ShellVariant::Cmd);
    #[cfg(windows)]
    super::manager::log_step("pty_elevate: spawning blocking task");
    let result = tokio::task::spawn_blocking(move || crate::pty::elevate_with_app(&manager, app, id, variant))
        .await
        .map_err(|e| PtyError::Internal(format!("pty_elevate task join error: {e}")))?;
    #[cfg(windows)]
    super::manager::log_step(&format!("pty_elevate: spawn_blocking joined, result={result:?}"));
    result
}

/// A single file/directory entry returned by pty_list_dir.
#[derive(serde::Serialize, Clone)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
}

/// List the immediate children of `path` (or the session's CWD if path is empty).
#[tauri::command]
pub fn pty_list_dir(
    manager: State<'_, std::sync::Arc<PtyManager>>,
    id: String,
    path: String,
) -> Result<Vec<DirEntry>, String> {
    let base = if path.is_empty() {
        manager.get_cwd(&id)
            .ok_or_else(|| "Session not found".to_string())?
    } else {
        std::path::PathBuf::from(&path)
    };

    let mut entries: Vec<DirEntry> = std::fs::read_dir(&base)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| {
            let meta = e.metadata().ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = if is_dir { None } else { meta.as_ref().map(|m| m.len()) };
            DirEntry {
                name: e.file_name().to_string_lossy().to_string(),
                path: norm(e.path()),
                is_dir,
                size,
            }
        })
        .filter(|e| !e.name.starts_with('.')) // hide dotfiles by default
        .collect();

    // Sort: directories first, then alphabetical
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(entries)
}

/// Returned by pty_read_file.
#[derive(serde::Serialize)]
pub struct FileContent {
    pub content: String,
    pub truncated: bool,
}

const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024; // 10 MB

/// Read a binary file and return its content as a base64-encoded string.
/// Used by the Doc Converter to read files dropped via OS drag-and-drop (tauri://drag-drop).
#[tauri::command]
pub fn read_file_as_bytes(path: String) -> Result<String, String> {
    use base64::{Engine as _, engine::general_purpose};
    let canonical = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&canonical).map_err(|e| e.to_string())?;
    Ok(general_purpose::STANDARD.encode(bytes))
}

/// Read a text file's content. Caps at 10 MB; binary files return an error.
#[tauri::command]
pub fn pty_read_file(path: String) -> Result<FileContent, String> {
    use std::io::Read;

    // Resolve to a canonical absolute path (follows symlinks, eliminates ../)
    let canonical = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;

    // Open the file first, then get metadata from the handle (avoids TOCTOU race)
    let mut file = std::fs::File::open(&canonical).map_err(|e| e.to_string())?;
    let file_size = file.metadata().map_err(|e| e.to_string())?.len();
    let truncated = file_size > MAX_FILE_BYTES;

    let read_size = MAX_FILE_BYTES.min(file_size) as usize;
    let mut buf = vec![0u8; read_size];
    if read_size > 0 {
        file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    }

    let content = String::from_utf8(buf)
        .map_err(|_| "file contains non-UTF-8 bytes and cannot be read as text".to_string())?;

    Ok(FileContent { content, truncated })
}

/// Overwrite (or create) a text file with the given UTF-8 content.
#[tauri::command]
pub fn write_text_file(path: String, content: String) -> Result<(), String> {
    write_bytes_to(&path, content.as_bytes())
}

/// Overwrite (or create) a binary file, e.g. a zip the user picked a location
/// for in a save dialog (the Teams app package).
#[tauri::command]
pub fn write_binary_file(path: String, bytes: Vec<u8>) -> Result<(), String> {
    write_bytes_to(&path, &bytes)
}

fn write_bytes_to(path: &str, bytes: &[u8]) -> Result<(), String> {
    // Expand ~ to home directory
    let expanded = if path.starts_with("~/") {
        if let Some(home) = dirs::home_dir() {
            home.join(&path[2..])
        } else {
            std::path::PathBuf::from(path)
        }
    } else {
        std::path::PathBuf::from(path)
    };

    // Create parent directories if needed
    if let Some(parent) = expanded.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    std::fs::write(&expanded, bytes).map_err(|e| e.to_string())
}

const MAX_PASTED_FILE_BYTES: usize = MAX_FILE_BYTES as usize;

/// Writes a pasted/copied file's bytes to a real file on disk and returns its
/// path. Needed because a `File` obtained from a clipboard paste (as opposed
/// to an OS drag-and-drop) never carries a usable filesystem path on Windows
/// — there is nothing for the PTY's program to open unless we materialize
/// the bytes ourselves.
#[tauri::command]
pub fn write_pasted_file(name: String, base64_data: String) -> Result<String, String> {
    use base64::{Engine as _, engine::general_purpose};

    let bytes = general_purpose::STANDARD
        .decode(base64_data)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_PASTED_FILE_BYTES {
        return Err(format!(
            "pasted file is {} bytes, exceeds the {} byte limit",
            bytes.len(),
            MAX_PASTED_FILE_BYTES
        ));
    }

    // Keep only the base name — the browser-supplied name is untrusted and
    // must not be interpreted as a path (no "../", no drive letters, etc).
    let safe_name = std::path::Path::new(&name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "pasted-file".to_string());

    let dir = std::env::temp_dir().join("aiterm_pasted");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let path = dir.join(format!("{}_{}", uuid::Uuid::new_v4(), safe_name));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;

    Ok(path.to_string_lossy().into_owned())
}

/// A drive root plus what sort of device it is, for the file panel's switcher.
#[derive(serde::Serialize)]
pub struct DriveInfo {
    /// Root path, forward-slashed to match `norm()` — e.g. "C:/".
    pub path: String,
    /// "fixed" | "removable" | "network" | "cdrom" | "ramdisk" | "unknown".
    pub kind: String,
}

/// Maps a `GetDriveTypeW` result to a stable string the frontend can label.
///
/// Deliberately pure: the numeric values are a fixed Win32 ABI, so the mapping
/// can be verified on any platform even though the call that produces them
/// cannot be.
#[cfg(any(windows, test))]
fn drive_kind(drive_type: u32) -> &'static str {
    match drive_type {
        2 => "removable",
        3 => "fixed",
        4 => "network",
        5 => "cdrom",
        6 => "ramdisk",
        _ => "unknown", // DRIVE_UNKNOWN (0) and DRIVE_NO_ROOT_DIR (1)
    }
}

/// Expands a `GetLogicalDrives` bitmask into drive roots.
///
/// Bit 0 is `A:`, bit 1 is `B:`, through bit 25 for `Z:`; higher bits are
/// undefined and ignored. Roots use a forward slash to match `norm()`'s output
/// so the frontend never has to normalise separators.
///
/// Kept free of the Win32 call so it is testable on any platform — the bit
/// arithmetic is the part that can actually be wrong.
#[cfg(any(windows, test))]
fn drives_from_mask(mask: u32) -> Vec<String> {
    (0..26u32)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| format!("{}:/", (b'A' + bit as u8) as char))
        .collect()
}

/// Drive roots available on this machine, for the file panel's drive switcher.
///
/// Windows only — every other platform has a single rooted filesystem, so an
/// empty list is the honest answer and the frontend hides the control.
#[tauri::command]
pub fn list_drives() -> Vec<DriveInfo> {
    #[cfg(windows)]
    {
        // A single kernel32 call reading a bitmask: no per-drive filesystem
        // access, so a mapped-but-disconnected network drive cannot stall it
        // the way probing each letter with fs::metadata would.
        let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        drives_from_mask(mask)
            .into_iter()
            .map(|path| {
                // GetDriveTypeW reads the drive mapping table, so it answers
                // without touching the device. That also means it reports
                // "network" for a mapped drive whether or not it is currently
                // reachable — it labels the risk, it does not remove it.
                let wide: Vec<u16> = path
                    .replace('/', "\\")
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let t = unsafe {
                    windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr())
                };
                DriveInfo { path, kind: drive_kind(t).to_string() }
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod write_binary_tests {
    #[test]
    fn writes_exact_bytes_creating_parent_dirs_and_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("pkg.zip");
        let path = p.to_string_lossy().to_string();
        // 含 0x00 與非 UTF-8 位元組：文字版寫檔做不到的。
        super::write_binary_file(path.clone(), vec![0x50, 0x4b, 0x03, 0x04, 0x00, 0xff]).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), vec![0x50, 0x4b, 0x03, 0x04, 0x00, 0xff]);
        super::write_binary_file(path, vec![1]).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), vec![1]);
    }
}

#[cfg(test)]
mod drive_tests {
    use super::drives_from_mask;

    #[test]
    fn empty_mask_yields_no_drives() {
        assert!(drives_from_mask(0).is_empty());
    }

    #[test]
    fn bit_zero_is_drive_a() {
        assert_eq!(drives_from_mask(0b1), vec!["A:/"]);
    }

    #[test]
    fn typical_windows_machine_has_c_and_d() {
        // bits 2 and 3
        assert_eq!(drives_from_mask(0b1100), vec!["C:/", "D:/"]);
    }

    #[test]
    fn bit_twenty_five_is_drive_z() {
        assert_eq!(drives_from_mask(1 << 25), vec!["Z:/"]);
    }

    #[test]
    fn all_twenty_six_letters_are_expanded_in_order() {
        let all = drives_from_mask((1 << 26) - 1);
        assert_eq!(all.len(), 26);
        assert_eq!(all[0], "A:/");
        assert_eq!(all[25], "Z:/");
    }

    #[test]
    fn bits_above_twenty_five_are_ignored() {
        // Nothing beyond Z: exists, so the high bits must not invent entries.
        assert!(drives_from_mask(1 << 26).is_empty());
        assert_eq!(drives_from_mask((1 << 31) | 0b100), vec!["C:/"]);
    }

    #[test]
    fn drive_kinds_cover_the_win32_values() {
        assert_eq!(super::drive_kind(2), "removable");
        assert_eq!(super::drive_kind(3), "fixed");
        assert_eq!(super::drive_kind(4), "network");
        assert_eq!(super::drive_kind(5), "cdrom");
        assert_eq!(super::drive_kind(6), "ramdisk");
    }

    #[test]
    fn unknown_and_no_root_dir_fall_back_to_unknown() {
        assert_eq!(super::drive_kind(0), "unknown");
        assert_eq!(super::drive_kind(1), "unknown");
        assert_eq!(super::drive_kind(99), "unknown");
    }
}
