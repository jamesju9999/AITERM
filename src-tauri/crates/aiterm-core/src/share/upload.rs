//! 主控端收檔。一個 `UploadReceiver` 對應一位觀看者，不碰網路。
//!
//! 用同步的 `std::fs`：每塊最多 48 KiB，跟同一個迴圈裡同步的 `pty.write`
//! 是同一個量級，不值得為它引進非同步檔案 API。

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};

use super::protocol::{ClientMessage, ServerMessage};

/// 單檔上限，跟本機貼上（`pty::commands::MAX_PASTED_FILE_BYTES`）相同。
pub const MAX_UPLOAD_BYTES: u64 = 10 * 1024 * 1024;
/// 每塊的原始位元組上限。
pub const CHUNK_BYTES: usize = 48 * 1024;
/// 多久沒有進展就放棄。兩端共用。
pub const UPLOAD_TIMEOUT: Duration = Duration::from_secs(30);

const DIR_PREFIX: &str = "aiterm_remote_";
const KEEP_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// 檔名上限用位元組算：多數檔案系統的上限是 255 bytes，一個中文字佔 3 個。
const MAX_NAME_BYTES: usize = 150;

struct Current {
    id: String,
    file: File,
    part: PathBuf,
    dest: PathBuf,
    size: u64,
    received: u64,
    next_seq: u32,
    last_activity: Instant,
}

pub struct UploadReceiver {
    /// `None` 時用整個行程共用的目錄，而且等真的收檔才建立。
    dir: Option<PathBuf>,
    current: Option<Current>,
}

impl Default for UploadReceiver {
    fn default() -> Self {
        Self { dir: None, current: None }
    }
}

impl UploadReceiver {
    pub fn with_dir(dir: PathBuf) -> Self {
        Self { dir: Some(dir), current: None }
    }

    /// 處理一則訊息，回傳要送回去的回覆。不是上傳訊息時回 `None`。
    ///
    /// `allowed` 是**這一刻**有沒有控制權，每則訊息都要重新查。
    pub fn handle(&mut self, msg: &ClientMessage, allowed: bool) -> Option<ServerMessage> {
        let id = match msg {
            ClientMessage::UploadBegin { id, .. }
            | ClientMessage::UploadChunk { id, .. }
            | ClientMessage::UploadEnd { id } => id,
            ClientMessage::UploadAbort { id } => {
                if self.is_current(id) {
                    self.discard();
                }
                return None;
            }
            ClientMessage::Join { .. } | ClientMessage::SasNonce { .. }
            | ClientMessage::Resize { .. } | ClientMessage::HistoryList { .. } | ClientMessage::HistoryTurn { .. } => return None,
        };
        if !allowed {
            self.discard();
            return Some(failed(id, "not_allowed"));
        }
        let result = match msg {
            ClientMessage::UploadBegin { name, size, .. } => {
                if self.current.is_some() {
                    // 不能動到正在傳的那一個，所以不走下面的 discard。
                    return Some(failed(id, "busy"));
                }
                self.begin(id, name, *size)
            }
            _ if !self.is_current(id) => return Some(failed(id, "bad_data")),
            ClientMessage::UploadChunk { seq, data, .. } => self.chunk(*seq, data),
            _ => self.finish(),
        };
        Some(result.unwrap_or_else(|reason| {
            self.discard();
            failed(id, reason)
        }))
    }

    /// 取消目前的檔案（例如控制權被收回）。沒有在傳就回 `None`。
    pub fn cancel(&mut self, reason: &str) -> Option<ServerMessage> {
        let id = self.current.as_ref()?.id.clone();
        self.discard();
        Some(failed(&id, reason))
    }

    /// 太久沒收到下一塊就取消。`now` 由外面傳入，測試才不用真的等。
    pub fn expire(&mut self, now: Instant) -> Option<ServerMessage> {
        let last = self.current.as_ref()?.last_activity;
        if now.saturating_duration_since(last) < UPLOAD_TIMEOUT {
            return None;
        }
        self.cancel("timeout")
    }

    fn is_current(&self, id: &str) -> bool {
        self.current.as_ref().is_some_and(|c| c.id == id)
    }

    fn begin(&mut self, id: &str, name: &str, size: u64) -> Result<ServerMessage, &'static str> {
        if size > MAX_UPLOAD_BYTES {
            return Err("too_large");
        }
        let dir = self.dir.as_deref().unwrap_or_else(|| process_dir());
        create_private_dir(dir).map_err(io_error)?;
        let prefix = uuid::Uuid::new_v4().simple().to_string();
        let file_name = format!("{}-{}", &prefix[..8], safe_name(name));
        let dest = dir.join(&file_name);
        let part = dir.join(format!("{file_name}.part"));
        let file = create_private_file(&part).map_err(io_error)?;
        self.current = Some(Current {
            id: id.to_string(),
            file,
            part,
            dest,
            size,
            received: 0,
            next_seq: 0,
            last_activity: Instant::now(),
        });
        Ok(ServerMessage::UploadAck { id: id.to_string(), received: 0 })
    }

    fn chunk(&mut self, seq: u32, data: &str) -> Result<ServerMessage, &'static str> {
        let cur = self.current.as_mut().ok_or("bad_data")?;
        let bytes = BASE64.decode(data).map_err(|_| "bad_data")?;
        if seq != cur.next_seq || bytes.len() > CHUNK_BYTES {
            return Err("bad_data");
        }
        // 以實際收到的為準，不相信對方宣稱的 size。
        if cur.received + bytes.len() as u64 > MAX_UPLOAD_BYTES {
            return Err("too_large");
        }
        cur.file.write_all(&bytes).map_err(io_error)?;
        cur.received += bytes.len() as u64;
        cur.next_seq += 1;
        cur.last_activity = Instant::now();
        Ok(ServerMessage::UploadAck { id: cur.id.clone(), received: cur.received })
    }

    fn finish(&mut self) -> Result<ServerMessage, &'static str> {
        let cur = self.current.as_ref().ok_or("bad_data")?;
        if cur.received != cur.size {
            return Err("bad_data");
        }
        let cur = self.current.take().ok_or("bad_data")?;
        // Windows 不能改名一個還開著的檔案。
        drop(cur.file);
        if let Err(e) = std::fs::rename(&cur.part, &cur.dest) {
            let _ = std::fs::remove_file(&cur.part);
            return Err(io_error(e));
        }
        Ok(ServerMessage::UploadDone {
            id: cur.id,
            path: cur.dest.to_string_lossy().into_owned(),
        })
    }

    fn discard(&mut self) {
        if let Some(cur) = self.current.take() {
            drop(cur.file);
            let _ = std::fs::remove_file(&cur.part);
        }
    }
}

impl Drop for UploadReceiver {
    /// 串流迴圈有很多個 `break`；靠 Drop 清理，新增離開路徑時才不會漏掉。
    fn drop(&mut self) {
        self.discard();
    }
}

fn failed(id: &str, reason: &str) -> ServerMessage {
    ServerMessage::UploadFailed { id: id.to_string(), reason: reason.to_string() }
}

fn io_error(e: std::io::Error) -> &'static str {
    log::warn!("收檔寫入失敗：{e}");
    "io_error"
}

/// 只留檔名本身，並把 shell 會特別解讀的字元換掉——這個路徑會被放到遠端的
/// 提示字元上。
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    // Windows 會默默去掉結尾的點，回報的路徑就會跟實際檔案不同。
    let mut out = cleaned.trim_end_matches('.');
    // 從前面截，保留副檔名。
    while out.len() > MAX_NAME_BYTES {
        let first = out.chars().next().map_or(1, char::len_utf8);
        out = &out[first..];
    }
    if out.is_empty() { "pasted-file".to_string() } else { out.to_string() }
}

/// 這個行程的收檔目錄。名稱帶亂數，共用機器上的其他人無法事先佔用。
pub fn process_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::temp_dir();
        sweep_stale(&base, SystemTime::now());
        base.join(format!("{DIR_PREFIX}{}", uuid::Uuid::new_v4()))
    })
}

/// 刪掉超過保留期限的舊收檔目錄。失敗就算了，不影響這次收檔。
fn sweep_stale(base: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(base) else { return };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(DIR_PREFIX) {
            continue;
        }
        // `DirEntry::metadata` 不跟隨符號連結，連結不會被當成目錄。
        let Ok(meta) = entry.metadata() else { continue };
        let stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > KEEP_FOR);
        if meta.is_dir() && stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(id: &str, name: &str, size: u64) -> ClientMessage {
        ClientMessage::UploadBegin { id: id.into(), name: name.into(), size }
    }
    fn chunk(id: &str, seq: u32, data: &[u8]) -> ClientMessage {
        ClientMessage::UploadChunk { id: id.into(), seq, data: BASE64.encode(data) }
    }
    fn end(id: &str) -> ClientMessage {
        ClientMessage::UploadEnd { id: id.into() }
    }
    fn reason(r: Option<ServerMessage>) -> String {
        match r {
            Some(ServerMessage::UploadFailed { reason, .. }) => reason,
            other => panic!("expected UploadFailed, got {other:?}"),
        }
    }
    fn files_in(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
    }
    fn receiver() -> (tempfile::TempDir, std::path::PathBuf, UploadReceiver) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("up");
        let r = UploadReceiver::with_dir(dir.clone());
        (tmp, dir, r)
    }

    #[test]
    fn a_file_arrives_intact_and_reports_where_it_was_saved() {
        let (_tmp, dir, mut r) = receiver();
        assert_eq!(
            r.handle(&begin("u", "a.png", 5), true),
            Some(ServerMessage::UploadAck { id: "u".into(), received: 0 })
        );
        assert_eq!(
            r.handle(&chunk("u", 0, b"abc"), true),
            Some(ServerMessage::UploadAck { id: "u".into(), received: 3 })
        );
        r.handle(&chunk("u", 1, b"de"), true);
        let Some(ServerMessage::UploadDone { path, .. }) = r.handle(&end("u"), true) else {
            panic!("expected UploadDone")
        };
        assert!(path.ends_with("a.png"), "got {path}");
        assert_eq!(std::fs::read(&path).unwrap(), b"abcde");
        assert_eq!(files_in(&dir), 1, "no .part file may be left behind");
    }

    #[test]
    fn without_control_nothing_touches_the_disk() {
        let (_tmp, dir, mut r) = receiver();
        assert_eq!(reason(r.handle(&begin("u", "a", 1), false)), "not_allowed");
        assert!(!dir.exists());
    }

    #[test]
    fn losing_control_midway_deletes_the_partial_file() {
        let (_tmp, dir, mut r) = receiver();
        r.handle(&begin("u", "a", 6), true);
        r.handle(&chunk("u", 0, b"abc"), true);
        assert_eq!(files_in(&dir), 1);
        assert_eq!(reason(r.handle(&chunk("u", 1, b"def"), false)), "not_allowed");
        assert_eq!(files_in(&dir), 0);
    }

    #[test]
    fn an_oversized_claim_is_refused_up_front() {
        let (_tmp, _dir, mut r) = receiver();
        assert_eq!(reason(r.handle(&begin("u", "a", MAX_UPLOAD_BYTES + 1), true)), "too_large");
    }

    #[test]
    fn the_limit_counts_real_bytes_not_the_claimed_size() {
        let (_tmp, dir, mut r) = receiver();
        r.handle(&begin("u", "a", 1), true);
        let block = vec![0u8; CHUNK_BYTES];
        let mut seq = 0;
        let last = loop {
            let reply = r.handle(&chunk("u", seq, &block), true);
            if !matches!(reply, Some(ServerMessage::UploadAck { .. })) {
                break reply;
            }
            seq += 1;
            assert!((seq as u64) * (CHUNK_BYTES as u64) <= MAX_UPLOAD_BYTES, "never stopped");
        };
        assert_eq!(reason(last), "too_large");
        assert_eq!(files_in(&dir), 0);
    }

    #[test]
    fn a_size_that_does_not_match_is_rejected_at_the_end() {
        let (_tmp, dir, mut r) = receiver();
        r.handle(&begin("u", "a", 9), true);
        r.handle(&chunk("u", 0, b"abc"), true);
        assert_eq!(reason(r.handle(&end("u"), true)), "bad_data");
        assert_eq!(files_in(&dir), 0);
    }

    #[test]
    fn out_of_order_or_undecodable_chunks_are_rejected() {
        let (_tmp, dir, mut r) = receiver();
        r.handle(&begin("u", "a", 6), true);
        assert_eq!(reason(r.handle(&chunk("u", 1, b"abc"), true)), "bad_data");
        r.handle(&begin("v", "a", 6), true);
        let bad = ClientMessage::UploadChunk { id: "v".into(), seq: 0, data: "%%%".into() };
        assert_eq!(reason(r.handle(&bad, true)), "bad_data");
        assert_eq!(files_in(&dir), 0);
    }

    #[test]
    fn a_second_upload_is_busy_and_does_not_disturb_the_first() {
        let (_tmp, _dir, mut r) = receiver();
        r.handle(&begin("u", "a", 3), true);
        assert_eq!(reason(r.handle(&begin("v", "b", 3), true)), "busy");
        r.handle(&chunk("u", 0, b"abc"), true);
        assert!(matches!(r.handle(&end("u"), true), Some(ServerMessage::UploadDone { .. })));
    }

    #[test]
    fn abort_drop_and_timeout_all_clean_up() {
        let (_tmp, dir, mut r) = receiver();
        r.handle(&begin("u", "a", 3), true);
        assert_eq!(r.handle(&ClientMessage::UploadAbort { id: "u".into() }, true), None);
        assert_eq!(files_in(&dir), 0);

        r.handle(&begin("v", "a", 3), true);
        assert_eq!(r.expire(Instant::now()), None, "not expired yet");
        assert_eq!(reason(r.expire(Instant::now() + UPLOAD_TIMEOUT * 2)), "timeout");
        assert_eq!(files_in(&dir), 0);

        r.handle(&begin("w", "a", 3), true);
        assert_eq!(files_in(&dir), 1);
        drop(r);
        assert_eq!(files_in(&dir), 0);
    }

    #[test]
    fn hostile_names_cannot_escape_or_inject() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(r"..\..\boot.ini"), "boot.ini");
        assert_eq!(safe_name("a b;rm -rf\n\"$x\".png"), "a_b_rm_-rf___x_.png");
        assert_eq!(safe_name("截圖 1.png"), "截圖_1.png");
        for empty in ["", "..", ".", "a/"] {
            assert_eq!(safe_name(empty), "pasted-file", "input {empty:?}");
        }
        let long = safe_name(&format!("{}.png", "圖".repeat(200)));
        assert!(long.len() <= MAX_NAME_BYTES && long.ends_with(".png"), "got {long}");
    }

    #[test]
    fn only_stale_upload_directories_are_swept() {
        let tmp = tempfile::tempdir().unwrap();
        let ours = tmp.path().join(format!("{DIR_PREFIX}old"));
        let other = tmp.path().join("someone-else");
        std::fs::create_dir(&ours).unwrap();
        std::fs::create_dir(&other).unwrap();
        sweep_stale(tmp.path(), SystemTime::now());
        assert!(ours.exists(), "a fresh directory must survive");
        sweep_stale(tmp.path(), SystemTime::now() + KEEP_FOR * 2);
        assert!(!ours.exists());
        assert!(other.exists());
    }

    #[cfg(unix)]
    #[test]
    fn uploads_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, dir, mut r) = receiver();
        r.handle(&begin("u", "a", 0), true);
        let Some(ServerMessage::UploadDone { path, .. }) = r.handle(&end("u"), true) else {
            panic!("expected UploadDone")
        };
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(std::path::Path::new(&path)), 0o600);
    }
}
