# 遠端終端機貼檔案／貼圖片／拖放 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在遠端終端機分頁貼上或拖入檔案時，把內容傳到主控端存檔，並把主控端的路徑放進輸入位置。

**Architecture:** 檔案以 JSON 文字訊息分塊走現有的 TLS WebSocket，一次一塊、收到 ack 才送下一塊。收檔與送檔各是一個不碰網路的狀態機（`upload.rs`、`upload_send.rs`），由 `server.rs` 與 `viewer.rs` 的串流迴圈驅動。前端用一個 hook 處理貼上、拖放與狀態顯示。

**Tech Stack:** Rust（tokio、axum、tokio-tungstenite、serde）、Tauri 2、React 19、Vitest

**Spec:** `docs/superpowers/specs/2026-12-22-remote-terminal-file-paste-design.md`

## 執行前須知

- 分支：`feat/remote-paste`。`docs/` 在 `.gitignore`，文件要用 `git add -f`。只加明確路徑，不要 `git add -A`。
- 工作目錄有不屬於這次的異動（`docs/superpowers/.DS_Store`、`OPDocs/*.pptx`），不要碰、不要提交。
- `PROTOCOL_VERSION` 維持 2，不新增 `EndReason` 變體。
- 主控端**只能在收到上傳訊息後**才送 `upload_*` 回覆。舊版觀看端收到看不懂的訊息會斷線。
- 部分檔案可能是 CRLF。每次提交前看 `git diff --stat`，行數暴增代表行尾被改掉了。
- 每個 commit 訊息結尾加上：`Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`

## 檔案結構

| 檔案 | 動作 | 責任 |
|---|---|---|
| `src-tauri/crates/aiterm-core/src/share/protocol.rs` | 改 | 線上格式 |
| `src-tauri/crates/aiterm-core/src/share/upload.rs` | 新增 | 主控端收檔：檢查、寫檔、清理 |
| `src-tauri/crates/aiterm-core/src/share/upload_send.rs` | 新增 | 觀看端送檔：分塊、ack、逾時 |
| `src-tauri/crates/aiterm-core/src/share/server.rs` | 改 | 把上傳訊息交給收檔狀態機 |
| `src-tauri/crates/aiterm-core/src/share/viewer.rs` | 改 | 驅動送檔狀態機 |
| `src-tauri/src/share/viewer_manager.rs` | 改 | 上傳佇列與進度事件 |
| `src-tauri/src/commands/share_viewer.rs`、`src-tauri/src/lib.rs` | 改 | 兩個 Tauri command |
| `src/ipc/shareViewer.ts` | 改 | IPC 包裝 |
| `src/lib/fileToBase64.ts` | 新增 | 讀 `File` 成 base64（從 `TerminalView.tsx` 抽出） |
| `src/components/WarpInput.tsx` | 改 | `insertText()` |
| `src/components/RemoteTerminalView/useRemoteUpload.ts` | 新增 | 貼上、拖放、狀態 |
| `src/components/RemoteTerminalView/index.tsx`、`index.css` | 改 | 接上 hook 與顯示 |
| `src/components/DocConverter/DocConverterView.tsx` | 改 | 非作用中時不處理拖放 |
| `src/lib/i18n.ts` | 改 | 文字 |

---

### Task 1: 線上格式

**Files:**
- Modify: `src-tauri/crates/aiterm-core/src/share/protocol.rs`
- Modify: `src-tauri/crates/aiterm-core/src/share/server.rs`（`Granted` 建構處）
- Modify: `src-tauri/crates/aiterm-core/src/share/viewer.rs`（串流迴圈的 `match msg`）
- Modify: `src-tauri/crates/aiterm-host/tests/cli_host.rs`、`src-tauri/tests/share_end_to_end.rs`（建構 `Granted` 的地方）

- [ ] **Step 1: 寫失敗的測試**

加在 `protocol.rs` 的 `mod tests` 內：

```rust
    #[test]
    fn upload_messages_have_a_stable_wire_shape() {
        let begin = ClientMessage::UploadBegin { id: "u1".into(), name: "a.png".into(), size: 3 };
        assert_eq!(
            serde_json::to_value(&begin).unwrap(),
            serde_json::json!({"type": "upload_begin", "id": "u1", "name": "a.png", "size": 3})
        );
        let done = ServerMessage::UploadDone { id: "u1".into(), path: "/tmp/a.png".into() };
        assert_eq!(
            serde_json::to_value(&done).unwrap(),
            serde_json::json!({"type": "upload_done", "id": "u1", "path": "/tmp/a.png"})
        );
    }

    #[test]
    fn granted_from_an_old_host_means_upload_is_unsupported() {
        let json = r#"{"type":"granted","mode":"control","cols":80,"rows":24,"host_os":"linux"}"#;
        match serde_json::from_str::<ServerMessage>(json).unwrap() {
            ServerMessage::Granted { upload_max_bytes, .. } => assert_eq!(upload_max_bytes, None),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn granted_omits_upload_max_bytes_when_absent() {
        let msg = ServerMessage::Granted {
            mode: WireAccessMode::Control,
            cols: 80,
            rows: 24,
            host_os: "linux".to_string(),
            host_auth: None,
            upload_max_bytes: None,
        };
        assert!(!serde_json::to_string(&msg).unwrap().contains("upload_max_bytes"));
    }

    #[test]
    fn an_old_viewer_can_still_parse_the_new_granted() {
        // 舊版觀看端的 Granted 形狀，原樣複製。它不認得新欄位，必須忽略而
        // 不是解析失敗——解析失敗在舊版會直接斷線。
        #[derive(serde::Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum OldServerMessage {
            Granted {
                mode: WireAccessMode,
                cols: u16,
                rows: u16,
                host_os: String,
                #[serde(default)]
                host_auth: Option<String>,
            },
        }
        let json = serde_json::to_string(&ServerMessage::Granted {
            mode: WireAccessMode::Control,
            cols: 80,
            rows: 24,
            host_os: "linux".to_string(),
            host_auth: None,
            upload_max_bytes: Some(1),
        })
        .unwrap();
        assert!(json.contains("upload_max_bytes"));
        serde_json::from_str::<OldServerMessage>(&json).expect("old viewers must accept this");
    }
```

- [ ] **Step 2: 確認測試失敗**

Run: `cd src-tauri && cargo test -p aiterm-core share::protocol`
Expected: 編譯失敗，`no variant named UploadBegin`

- [ ] **Step 3: 實作**

`ClientMessage` 的 `SasNonce` 之後加：

```rust
    /// 開始傳一個檔案。**只有在 `Granted.upload_max_bytes` 有值時才送。**
    UploadBegin { id: String, name: String, size: u64 },
    /// 一塊檔案內容，`data` 是 base64。
    ///
    /// 不走二進位 frame：viewer→server 的二進位一律是按鍵，舊版主控端會把
    /// 檔案內容直接打進 shell。
    UploadChunk { id: String, seq: u32, data: String },
    UploadEnd { id: String },
    UploadAbort { id: String },
```

`Granted` 的 `host_auth` 之後加：

```rust
        /// 主控端接受的單檔上限；有值代表支援傳檔。舊版主控端不會送。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_max_bytes: Option<u64>,
```

`ServerMessage` 的 `Ended` 之前加：

```rust
    /// 以下三則**只能回給主動傳檔的觀看端**，不可主動送出：舊版觀看端收到
    /// 看不懂的訊息會結束連線。
    UploadAck { id: String, received: u64 },
    UploadDone { id: String, path: String },
    /// `reason` 是字串而不是列舉，日後新增原因才不會弄斷舊版觀看端。
    UploadFailed { id: String, reason: String },
```

`viewer.rs` 的 `match msg`：`Granted` 的解構加上 `upload_max_bytes: _`，並在最後一個分支暫時忽略新訊息（Task 5 會取代）：

```rust
                        ServerMessage::UploadAck { .. }
                        | ServerMessage::UploadDone { .. }
                        | ServerMessage::UploadFailed { .. } => {}
```

所有建構 `ServerMessage::Granted` 的地方加上 `upload_max_bytes: None,`：`server.rs` 一處、`protocol.rs` 既有測試三處、`cli_host.rs` 一處、`share_end_to_end.rs` 五處。用 `grep -rn "ServerMessage::Granted {" src-tauri --include='*.rs'` 核對。

- [ ] **Step 4: 確認通過**

Run: `cd src-tauri && cargo test -p aiterm-core share:: && cargo test -p app --test share_end_to_end && cargo test -p aiterm-host`
Expected: 全部 PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/crates/aiterm-core/src/share src-tauri/crates/aiterm-host/tests/cli_host.rs src-tauri/tests/share_end_to_end.rs
git commit -m "feat(share): 傳檔的線上格式"
```

---

### Task 2: 主控端收檔狀態機

**Files:**
- Create: `src-tauri/crates/aiterm-core/src/share/upload.rs`
- Modify: `src-tauri/crates/aiterm-core/src/share/mod.rs`（加 `pub mod upload;`）
- Modify: `src-tauri/src/share/mod.rs`（re-export 清單加 `upload`）

- [ ] **Step 1: 寫失敗的測試**

建立 `upload.rs`，先只放測試：

```rust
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
```

- [ ] **Step 2: 確認測試失敗**

在 `aiterm-core/src/share/mod.rs` 加 `pub mod upload;`。
Run: `cd src-tauri && cargo test -p aiterm-core share::upload`
Expected: 編譯失敗，`cannot find type UploadReceiver`

- [ ] **Step 3: 實作**

放在 `upload.rs` 測試之前：

```rust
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
            ClientMessage::Join { .. } | ClientMessage::SasNonce { .. } => return None,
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
```

在 `src-tauri/src/share/mod.rs` 的 re-export 清單加入 `upload`。

- [ ] **Step 4: 確認通過**

Run: `cd src-tauri && cargo test -p aiterm-core share::upload`
Expected: 11 個測試 PASS（macOS／Linux；Windows 為 10 個）

- [ ] **Step 5: Commit**

```bash
git add src-tauri/crates/aiterm-core/src/share/upload.rs src-tauri/crates/aiterm-core/src/share/mod.rs src-tauri/src/share/mod.rs
git commit -m "feat(share): 主控端收檔狀態機"
```

---

### Task 3: 主控端接線

**Files:**
- Modify: `src-tauri/crates/aiterm-core/src/share/server.rs`（`handle_share` 的 `Granted` 與串流迴圈）
- Test: `src-tauri/tests/share_end_to_end.rs`

- [ ] **Step 1: 寫失敗的測試**

加在 `share_end_to_end.rs` 結尾。先加共用 helper：

```rust
type TestWs = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

/// 開一個分享、連進去並核准，消費掉 `Granted`。
async fn approved_viewer(mode: AccessMode) -> (TestWs, Arc<ShareRegistry>, String, ServerMessage) {
    let pty = Arc::new(PtyManager::new());
    let tab_id = pty.create_with_callback(SIZE, |_| {}).expect("spawn pty");
    let registry = Arc::new(ShareRegistry::new());
    let code = registry.start_share(tab_id.clone());
    let port = start_test_server(Arc::clone(&pty), Arc::clone(&registry)).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/share"))
        .await
        .expect("connect");
    join_and_do_sas_handshake(&mut ws, &code, "Alice").await;
    let request_id = registry.pending(&tab_id)[0].request_id.clone();
    registry.approve(&request_id, mode).expect("approve");
    let granted = next_control(&mut ws).await;
    (ws, registry, tab_id, granted)
}

async fn send_msg(ws: &mut TestWs, msg: &ClientMessage) {
    ws.send(Message::Text(serde_json::to_string(msg).unwrap().into())).await.unwrap();
}

/// 收檔目錄裡檔名含 `needle` 的檔案數。測試平行跑、共用同一個目錄，所以
/// 每個測試用自己的檔名。
fn uploaded(needle: &str) -> usize {
    std::fs::read_dir(aiterm_lib::share::upload::process_dir())
        .map(|d| {
            d.flatten().filter(|e| e.file_name().to_string_lossy().contains(needle)).count()
        })
        .unwrap_or(0)
}

#[tokio::test]
async fn a_controlling_viewer_can_upload_without_the_content_reaching_the_shell() {
    use base64::Engine;
    let (mut ws, _registry, _tab, granted) = approved_viewer(AccessMode::Control).await;
    assert!(
        matches!(granted, ServerMessage::Granted { upload_max_bytes: Some(n), .. } if n > 0),
        "got {granted:?}"
    );

    let content = b"UPLOADSECRET";
    let id = "u1".to_string();
    send_msg(&mut ws, &ClientMessage::UploadBegin {
        id: id.clone(), name: "ctl-upload.txt".into(), size: content.len() as u64,
    }).await;
    assert_eq!(next_control(&mut ws).await, ServerMessage::UploadAck { id: id.clone(), received: 0 });
    send_msg(&mut ws, &ClientMessage::UploadChunk {
        id: id.clone(), seq: 0,
        data: base64::engine::general_purpose::STANDARD.encode(content),
    }).await;
    assert_eq!(
        next_control(&mut ws).await,
        ServerMessage::UploadAck { id: id.clone(), received: content.len() as u64 }
    );

    // 傳到一半仍然可以打字，而且檔案內容沒有出現在畫面上。
    #[cfg(windows)]
    ws.send(Message::Binary(b"echo STILLALIVE\r\n".to_vec().into())).await.unwrap();
    #[cfg(not(windows))]
    ws.send(Message::Binary(b"printf 'STILLALIVE\\n'\n".to_vec().into())).await.unwrap();
    let screen = collect_binary_until(&mut ws, b"STILLALIVE").await;
    let has = |needle: &[u8]| screen.windows(needle.len()).any(|w| w == needle);
    assert!(has(b"STILLALIVE"), "typing must keep working during an upload");
    assert!(!has(content), "file content must never be typed into the shell");

    send_msg(&mut ws, &ClientMessage::UploadEnd { id }).await;
    let ServerMessage::UploadDone { path, .. } = next_control(&mut ws).await else {
        panic!("expected UploadDone")
    };
    assert_eq!(std::fs::read(&path).unwrap(), content);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn a_read_only_viewer_cannot_upload() {
    let (mut ws, _registry, _tab, _) = approved_viewer(AccessMode::ReadOnly).await;
    send_msg(&mut ws, &ClientMessage::UploadBegin {
        id: "u1".into(), name: "readonly-upload.txt".into(), size: 1,
    }).await;
    assert_eq!(
        next_control(&mut ws).await,
        ServerMessage::UploadFailed { id: "u1".into(), reason: "not_allowed".into() }
    );
    assert_eq!(uploaded("readonly-upload"), 0);
}

#[tokio::test]
async fn revoking_control_cancels_an_upload_in_progress() {
    let (mut ws, registry, tab_id, _) = approved_viewer(AccessMode::Control).await;
    send_msg(&mut ws, &ClientMessage::UploadBegin {
        id: "u1".into(), name: "revoked-upload.txt".into(), size: 9,
    }).await;
    next_control(&mut ws).await;
    assert_eq!(uploaded("revoked-upload"), 1);

    registry.revoke_control(&tab_id);
    assert_eq!(
        next_control(&mut ws).await,
        ServerMessage::ControlChanged { mode: WireAccessMode::ReadOnly }
    );
    assert_eq!(
        next_control(&mut ws).await,
        ServerMessage::UploadFailed { id: "u1".into(), reason: "not_allowed".into() }
    );
    assert_eq!(uploaded("revoked-upload"), 0);
}
```

既有測試裡比對 `ServerMessage::Granted` 的五處，把 Task 1 加的 `upload_max_bytes: None` 改成 `upload_max_bytes: Some(aiterm_lib::share::upload::MAX_UPLOAD_BYTES)`。

- [ ] **Step 2: 確認測試失敗**

Run: `cd src-tauri && cargo test -p app --test share_end_to_end`
Expected: 新測試 FAIL（主控端沒有回覆），既有的 `Granted` 比對也 FAIL

- [ ] **Step 3: 實作**

`server.rs` 的 `use super::tls;` 之後加：

```rust
use super::upload::{UploadReceiver, MAX_UPLOAD_BYTES};
```

`Granted` 的 `upload_max_bytes: None` 改成 `upload_max_bytes: Some(MAX_UPLOAD_BYTES)`。

`let mut share_watch = ...` 之後加：

```rust
    // 離開迴圈時由 Drop 刪掉沒傳完的檔案。
    let mut uploads = UploadReceiver::default();
```

`incoming` 的 `Some(Ok(Message::Binary(keys)))` 分支之後、`Some(Ok(_)) => {}` 之前加：

```rust
                Some(Ok(Message::Text(t))) => {
                    // 解析不了就忽略，跟加入傳檔之前的行為一樣。
                    if let Ok(msg) = serde_json::from_str::<ClientMessage>(&t) {
                        let allowed = state.registry.may_send_input(&tab_id, &viewer_id);
                        if let Some(reply) = uploads.handle(&msg, allowed) {
                            if !send_control(&mut ws, &reply).await {
                                break;
                            }
                        }
                    }
                }
```

`share_watch.tick()` 分支裡，送出 `ControlChanged` 的 `if current != announced_mode { ... }` 區塊之後加：

```rust
                let stopped = if current == WireAccessMode::Control {
                    uploads.expire(std::time::Instant::now())
                } else {
                    uploads.cancel("not_allowed")
                };
                if let Some(reply) = stopped {
                    if !send_control(&mut ws, &reply).await {
                        break;
                    }
                }
```

- [ ] **Step 4: 確認通過**

Run: `cd src-tauri && cargo test -p app --test share_end_to_end && cargo test -p aiterm-core share::`
Expected: 全部 PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/crates/aiterm-core/src/share/server.rs src-tauri/tests/share_end_to_end.rs
git commit -m "feat(share): 主控端接受有控制權的觀看者傳檔"
```

---

### Task 4: 觀看端送檔狀態機

**Files:**
- Create: `src-tauri/crates/aiterm-core/src/share/upload_send.rs`
- Modify: `src-tauri/crates/aiterm-core/src/share/mod.rs`、`src-tauri/src/share/mod.rs`

- [ ] **Step 1: 寫失敗的測試**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::upload::UploadReceiver;

    fn request(data: Vec<u8>) -> (UploadRequest, oneshot::Receiver<Result<String, String>>) {
        let (done, rx) = oneshot::channel();
        (UploadRequest { name: "a.bin".into(), data, done }, rx)
    }

    /// 直接接到真的收檔端，兩邊對協定的理解不同就會在這裡露餡。
    fn run(data: Vec<u8>) -> Vec<u8> {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = UploadReceiver::with_dir(tmp.path().join("up"));
        let mut sender = UploadSender::default();
        let (req, mut done) = request(data);
        let mut next = Some(sender.start(req));
        while let Some(msg) = next {
            let reply = host.handle(&msg, true).expect("host must reply");
            next = sender.on_reply(&reply);
        }
        assert!(sender.is_idle());
        let path = done.try_recv().expect("finished").expect("succeeded");
        std::fs::read(path).unwrap()
    }

    #[test]
    fn files_of_every_awkward_size_survive_the_round_trip() {
        for len in [0, 1, CHUNK_BYTES - 1, CHUNK_BYTES, CHUNK_BYTES + 1, CHUNK_BYTES * 2] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            assert_eq!(run(data.clone()), data, "length {len}");
        }
    }

    #[test]
    fn progress_follows_what_the_host_confirmed() {
        let mut s = UploadSender::default();
        assert_eq!(s.progress(), None);
        let (req, _done) = request(vec![0; CHUNK_BYTES + 1]);
        let ClientMessage::UploadBegin { id, .. } = s.start(req) else { panic!() };
        s.on_reply(&ServerMessage::UploadAck { id: id.clone(), received: 0 });
        assert_eq!(s.progress().unwrap().sent, 0);
        s.on_reply(&ServerMessage::UploadAck { id, received: CHUNK_BYTES as u64 });
        assert_eq!(s.progress().unwrap().sent, CHUNK_BYTES as u64);
    }

    #[test]
    fn a_host_refusal_reaches_the_caller() {
        let mut s = UploadSender::default();
        let (req, mut done) = request(vec![1]);
        let ClientMessage::UploadBegin { id, .. } = s.start(req) else { panic!() };
        assert_eq!(s.on_reply(&ServerMessage::UploadFailed { id, reason: "too_large".into() }), None);
        assert_eq!(done.try_recv().unwrap(), Err("too_large".to_string()));
        assert!(s.is_idle());
    }

    #[test]
    fn replies_for_another_upload_are_ignored() {
        let mut s = UploadSender::default();
        let (req, mut done) = request(vec![1]);
        s.start(req);
        s.on_reply(&ServerMessage::UploadFailed { id: "stale".into(), reason: "x".into() });
        assert!(!s.is_idle());
        assert!(done.try_recv().is_err());
    }

    #[test]
    fn timing_out_tells_both_sides() {
        let mut s = UploadSender::default();
        let (req, mut done) = request(vec![1]);
        s.start(req);
        assert!(s.deadline().is_some());
        assert!(matches!(s.time_out(), Some(ClientMessage::UploadAbort { .. })));
        assert_eq!(done.try_recv().unwrap(), Err("timeout".to_string()));
        assert_eq!(s.deadline(), None);
    }
}
```

- [ ] **Step 2: 確認測試失敗**

在 `aiterm-core/src/share/mod.rs` 加 `pub mod upload_send;`。
Run: `cd src-tauri && cargo test -p aiterm-core share::upload_send`
Expected: 編譯失敗，`cannot find type UploadSender`

- [ ] **Step 3: 實作**

```rust
//! 觀看端送檔。一次一塊、收到 ack 才送下一塊，不碰網路。
//!
//! 停等而不是一次排進佇列：連線上最多只有一塊檔案排在按鍵前面，傳大檔時
//! 打字與 Ctrl+C 才不會卡住。

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::protocol::{ClientMessage, ServerMessage};
use super::upload::{CHUNK_BYTES, UPLOAD_TIMEOUT};

/// 上層交下來的一個檔案。`done` 收到遠端路徑，或失敗原因的代碼。
#[derive(Debug)]
pub struct UploadRequest {
    pub name: String,
    pub data: Vec<u8>,
    pub done: oneshot::Sender<Result<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadProgress {
    pub name: String,
    pub sent: u64,
    pub total: u64,
}

struct Active {
    id: String,
    req: UploadRequest,
    /// 已經送出的位元組。
    offset: usize,
    /// 主控端確認收到的位元組。
    acked: u64,
    next_seq: u32,
    deadline: Instant,
}

#[derive(Default)]
pub struct UploadSender {
    active: Option<Active>,
}

impl UploadSender {
    pub fn is_idle(&self) -> bool {
        self.active.is_none()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.active.as_ref().map(|a| a.deadline)
    }

    pub fn progress(&self) -> Option<UploadProgress> {
        self.active.as_ref().map(|a| UploadProgress {
            name: a.req.name.clone(),
            sent: a.acked,
            total: a.req.data.len() as u64,
        })
    }

    /// 開始一個檔案，回傳要送出的第一則訊息。呼叫前要先確認 `is_idle()`。
    pub fn start(&mut self, req: UploadRequest) -> ClientMessage {
        let id = uuid::Uuid::new_v4().to_string();
        let msg = ClientMessage::UploadBegin {
            id: id.clone(),
            name: req.name.clone(),
            size: req.data.len() as u64,
        };
        self.active = Some(Active {
            id,
            req,
            offset: 0,
            acked: 0,
            next_seq: 0,
            deadline: Instant::now() + UPLOAD_TIMEOUT,
        });
        msg
    }

    /// 處理主控端的回覆，回傳下一則要送的訊息。不是這個檔案的回覆會忽略。
    pub fn on_reply(&mut self, reply: &ServerMessage) -> Option<ClientMessage> {
        let id = match reply {
            ServerMessage::UploadAck { id, .. }
            | ServerMessage::UploadDone { id, .. }
            | ServerMessage::UploadFailed { id, .. } => id,
            _ => return None,
        };
        if self.active.as_ref().is_none_or(|a| a.id != *id) {
            return None;
        }
        match reply {
            ServerMessage::UploadAck { received, .. } => self.next(*received),
            ServerMessage::UploadDone { path, .. } => {
                self.finish(Ok(path.clone()));
                None
            }
            ServerMessage::UploadFailed { reason, .. } => {
                self.finish(Err(reason.clone()));
                None
            }
            _ => None,
        }
    }

    /// 等太久了：通知呼叫端，並回傳要送給主控端的中止訊息。
    pub fn time_out(&mut self) -> Option<ClientMessage> {
        self.abort("timeout")
    }

    fn next(&mut self, received: u64) -> Option<ClientMessage> {
        let a = self.active.as_mut()?;
        if received != a.offset as u64 {
            return self.abort("bad_data");
        }
        a.acked = received;
        a.deadline = Instant::now() + UPLOAD_TIMEOUT;
        if a.offset == a.req.data.len() {
            return Some(ClientMessage::UploadEnd { id: a.id.clone() });
        }
        let end = (a.offset + CHUNK_BYTES).min(a.req.data.len());
        let msg = ClientMessage::UploadChunk {
            id: a.id.clone(),
            seq: a.next_seq,
            data: BASE64.encode(&a.req.data[a.offset..end]),
        };
        a.offset = end;
        a.next_seq += 1;
        Some(msg)
    }

    fn abort(&mut self, reason: &str) -> Option<ClientMessage> {
        let id = self.active.as_ref()?.id.clone();
        self.finish(Err(reason.to_string()));
        Some(ClientMessage::UploadAbort { id })
    }

    fn finish(&mut self, result: Result<String, String>) {
        if let Some(a) = self.active.take() {
            // 呼叫端可能已經不等了，忽略即可。
            let _ = a.req.done.send(result);
        }
    }
}
```

在 `src-tauri/src/share/mod.rs` 的 re-export 清單加入 `upload_send`。

- [ ] **Step 4: 確認通過**

Run: `cd src-tauri && cargo test -p aiterm-core share::upload_send`
Expected: 5 個測試 PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/crates/aiterm-core/src/share/upload_send.rs src-tauri/crates/aiterm-core/src/share/mod.rs src-tauri/src/share/mod.rs
git commit -m "feat(share): 觀看端送檔狀態機"
```

---

### Task 5: 觀看端串流迴圈接線

**Files:**
- Modify: `src-tauri/crates/aiterm-core/src/share/viewer.rs`
- Modify: `src-tauri/src/share/viewer_manager.rs`（只補參數與欄位，讓它能編譯）
- Test: `src-tauri/tests/share_viewer.rs`、`src-tauri/crates/aiterm-host/tests/cli_host.rs`

- [ ] **Step 1: 寫失敗的測試**

`cli_host.rs` 的 `connect` helper 改成也回傳上傳通道。簽名與內容：

```rust
async fn connect_with_uploads(
    port: u16,
    key: Option<&[u8]>,
) -> (
    tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    tokio::sync::mpsc::Sender<UploadRequest>,
    tokio::sync::mpsc::UnboundedReceiver<ViewerEvent>,
) {
    let (keys_tx, keys_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let (uploads_tx, uploads_rx) = tokio::sync::mpsc::channel::<UploadRequest>(4);
    let (events_tx, events_rx) = tokio::sync::mpsc::unbounded_channel::<ViewerEvent>();

    match connect_and_handshake("127.0.0.1", port, "", "TestViewer", key).await {
        Ok(handshake) => {
            tokio::spawn(run_viewer_stream(
                handshake.ws,
                events_tx,
                keys_rx,
                uploads_rx,
                handshake.key,
                handshake.auth_exporter,
            ));
        }
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("Denied") {
                let _ = events_tx.send(ViewerEvent::Ended { reason: "denied".to_string() });
            } else {
                panic!("connect_and_handshake failed for an unexpected reason: {msg}");
            }
        }
    }

    (keys_tx, uploads_tx, events_rx)
}

async fn connect(
    port: u16,
    key: Option<&[u8]>,
) -> (
    tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    tokio::sync::mpsc::UnboundedReceiver<ViewerEvent>,
) {
    let (keys_tx, _uploads_tx, events_rx) = connect_with_uploads(port, key).await;
    (keys_tx, events_rx)
}
```

原本 `connect` 上方的說明註解移到 `connect_with_uploads`。檔案開頭加 `use aiterm_core::share::upload_send::UploadRequest;`，並加測試：

```rust
#[tokio::test]
async fn a_file_sent_by_the_viewer_lands_on_the_cli_host() {
    let (_pty, _state, _tab_id, port, key) = start_host(AccessMode::Control).await;
    let (_keys_tx, uploads_tx, mut events_rx) = connect_with_uploads(port, Some(&key)).await;
    match tokio::time::timeout(Duration::from_secs(5), events_rx.recv()).await.unwrap().unwrap() {
        ViewerEvent::Granted { upload_max_bytes, .. } => assert!(upload_max_bytes.is_some()),
        other => panic!("expected Granted, got {other:?}"),
    }

    // 超過一塊，確認分塊真的有接起來。
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let (done, result) = tokio::sync::oneshot::channel();
    uploads_tx
        .send(UploadRequest { name: "shot.png".into(), data: data.clone(), done })
        .await
        .unwrap();
    let path = tokio::time::timeout(Duration::from_secs(10), result)
        .await
        .expect("timed out")
        .expect("stream ended early")
        .expect("upload refused");
    assert_eq!(std::fs::read(&path).unwrap(), data);
    let _ = std::fs::remove_file(path);

    let mut saw_progress = false;
    while let Ok(ev) = events_rx.try_recv() {
        saw_progress |= matches!(ev, ViewerEvent::UploadProgress(_));
    }
    assert!(saw_progress);
}

#[tokio::test]
async fn an_upload_waiting_when_the_connection_closes_does_not_hang() {
    let (_pty, _state, _tab_id, port, key) = start_host(AccessMode::Control).await;
    let (keys_tx, uploads_tx, _events_rx) = connect_with_uploads(port, Some(&key)).await;
    drop(keys_tx); // 上層斷線的方式
    let (done, result) = tokio::sync::oneshot::channel();
    let _ = uploads_tx.send(UploadRequest { name: "a".into(), data: vec![1], done }).await;
    // 重點是一定會有結果：不論剛好傳完或中斷，都不能一直等下去。
    tokio::time::timeout(Duration::from_secs(5), result).await.expect("must not hang").ok();
}
```

`share_viewer.rs` 兩處 `run_viewer_stream(` 呼叫，在 `keys_rx,` 之後加一行：

```rust
        tokio::sync::mpsc::channel(1).1,
```

- [ ] **Step 2: 確認測試失敗**

Run: `cd src-tauri && cargo test -p aiterm-host --test cli_host`
Expected: 編譯失敗，`run_viewer_stream` 參數數量不符

- [ ] **Step 3: 實作 `viewer.rs`**

加入 import：

```rust
use super::upload_send::{UploadProgress, UploadRequest, UploadSender};
```

`ViewerEvent::Granted` 加欄位、`Ended` 之前加變體：

```rust
    Granted {
        mode: String,
        cols: u16,
        rows: u16,
        host_os: String,
        /// 對方接受的單檔上限；`None` 代表對方是不支援傳檔的舊版。
        /// 後續的 resize 通知（`mode` 為空）沒有這個資訊，一律 `None`。
        upload_max_bytes: Option<u64>,
    },
    /// 傳檔進度。結果走 `UploadRequest::done`，不走事件。
    UploadProgress(UploadProgress),
```

`run_viewer_stream` 在 `keys` 之後加參數，迴圈開頭改成：

```rust
    mut uploads: tokio::sync::mpsc::Receiver<UploadRequest>,
```

```rust
    let mut sender = UploadSender::default();
    loop {
        // 沒有在傳檔時這個時間不會被用到（下面的分支有條件）。
        let deadline = sender
            .deadline()
            .unwrap_or_else(|| tokio::time::Instant::now() + super::upload::UPLOAD_TIMEOUT);
        tokio::select! {
```

`Granted` 分支把 `upload_max_bytes: _` 改成 `upload_max_bytes` 並放進事件；`Resize` 送出的 `Granted` 加 `upload_max_bytes: None`。

Task 1 暫時忽略的分支改成：

```rust
                        reply @ (ServerMessage::UploadAck { .. }
                        | ServerMessage::UploadDone { .. }
                        | ServerMessage::UploadFailed { .. }) => {
                            let next = sender.on_reply(&reply);
                            if let Some(p) = sender.progress() {
                                let _ = events.send(ViewerEvent::UploadProgress(p));
                            }
                            if let Some(msg) = next {
                                if send_json(&mut ws, &msg).await.is_err() {
                                    break;
                                }
                            }
                        }
```

`maybe = keys.recv()` 分支之後加兩個分支：

```rust
            // 上層丟掉 sender 時 pattern 不成立，這個分支只是停用——斷線由
            // 上面的 `keys` 負責判斷。
            Some(req) = uploads.recv(), if sender.is_idle() => {
                let msg = sender.start(req);
                if send_json(&mut ws, &msg).await.is_err() {
                    break;
                }
            },
            _ = tokio::time::sleep_until(deadline), if !sender.is_idle() => {
                if let Some(msg) = sender.time_out() {
                    if send_json(&mut ws, &msg).await.is_err() {
                        break;
                    }
                }
            }
```

`viewer_manager.rs` 先補到能編譯：`run_viewer_stream(` 的 `keys_rx,` 後加 `tokio::sync::mpsc::channel(1).1,`；`ViewerEvent::Granted` 的解構加 `, ..`；`match ev` 加 `ViewerEvent::UploadProgress(_) => {}`。Task 6 會取代。

- [ ] **Step 4: 確認通過**

Run: `cd src-tauri && cargo test -p aiterm-host && cargo test -p app --test share_viewer`
Expected: 全部 PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/crates/aiterm-core/src/share/viewer.rs src-tauri/src/share/viewer_manager.rs src-tauri/tests/share_viewer.rs src-tauri/crates/aiterm-host/tests/cli_host.rs
git commit -m "feat(share): 觀看端串流迴圈支援傳檔"
```

---

### Task 6: Tauri command 與事件

**Files:**
- Modify: `src-tauri/src/share/viewer_manager.rs`
- Modify: `src-tauri/src/commands/share_viewer.rs`
- Modify: `src-tauri/src/lib.rs:131`、`src-tauri/src/lib.rs:876`

- [ ] **Step 1: 寫失敗的測試**

加在 `commands/share_viewer.rs` 結尾：

```rust
#[cfg(test)]
mod tests {
    use super::read_for_upload;

    #[test]
    fn reads_a_regular_file_with_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a b.txt");
        std::fs::write(&p, b"hi").unwrap();
        assert_eq!(read_for_upload(&p, 2), Ok(("a b.txt".to_string(), b"hi".to_vec())));
    }

    #[test]
    fn refuses_folders_oversized_and_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("big");
        std::fs::write(&p, b"123").unwrap();
        assert_eq!(read_for_upload(tmp.path(), 99), Err("is_directory".to_string()));
        assert_eq!(read_for_upload(&p, 2), Err("too_large".to_string()));
        assert_eq!(read_for_upload(&tmp.path().join("nope"), 9), Err("io_error".to_string()));
    }
}
```

- [ ] **Step 2: 確認測試失敗**

Run: `cd src-tauri && cargo test -p app --lib commands::share_viewer`
Expected: 編譯失敗，`cannot find function read_for_upload`

- [ ] **Step 3: 實作 command**

`commands/share_viewer.rs`：

```rust
/// 傳一個貼上的檔案給主控端，回傳它在主控端的路徑。
///
/// 錯誤是機器可讀的代碼（`too_large`、`not_allowed`、`disconnected`…），由
/// 前端翻成文字。
#[tauri::command]
pub async fn share_viewer_upload_data(
    conn_id: String,
    name: String,
    base64_data: String,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let data = STANDARD.decode(base64_data).map_err(|_| "bad_data".to_string())?;
    viewers.upload(&conn_id, name, data).await
}

/// 傳一個拖進來的檔案。系統拖放只給路徑，所以由後端讀檔。
#[tauri::command]
pub async fn share_viewer_upload_path(
    conn_id: String,
    path: String,
    max_bytes: u64,
    viewers: State<'_, Arc<ViewerManager>>,
) -> Result<String, String> {
    let (name, data) = tokio::task::spawn_blocking(move || {
        read_for_upload(std::path::Path::new(&path), max_bytes)
    })
    .await
    .map_err(|_| "io_error".to_string())??;
    viewers.upload(&conn_id, name, data).await
}

fn read_for_upload(path: &std::path::Path, max_bytes: u64) -> Result<(String, Vec<u8>), String> {
    let meta = std::fs::metadata(path).map_err(|_| "io_error".to_string())?;
    if meta.is_dir() {
        return Err("is_directory".to_string());
    }
    // 管線、裝置檔之類的讀了可能永遠不會結束。
    if !meta.is_file() {
        return Err("io_error".to_string());
    }
    if meta.len() > max_bytes {
        return Err("too_large".to_string());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let data = std::fs::read(path).map_err(|_| "io_error".to_string())?;
    Ok((name, data))
}
```

`lib.rs`：第 131 行的 import 與第 876 行附近的 handler 清單都加上 `share_viewer_upload_data, share_viewer_upload_path,`。

- [ ] **Step 4: 實作 `viewer_manager.rs`**

`GrantedPayload` 加 `upload_max_bytes: Option<u64>,`，並新增：

```rust
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct UploadPayload {
    name: String,
    sent: u64,
    total: u64,
}
```

`Connection` 加欄位：

```rust
    /// 檔案走自己的佇列。排進 `keys` 的話，按鍵要等整個檔案傳完。
    uploads: tokio::sync::mpsc::Sender<UploadRequest>,
```

`connect` 裡建立通道、存進 `Connection`，並取代 Task 5 的暫時參數：

```rust
        let (uploads_tx, uploads_rx) = tokio::sync::mpsc::channel::<UploadRequest>(4);
```

事件 pump 的兩個分支：

```rust
                    ViewerEvent::Granted { mode, cols, rows, host_os, upload_max_bytes } => {
                        let _ = app.emit(
                            &format!("share-viewer://granted/{id}"),
                            GrantedPayload { mode, cols, rows, host_os, upload_max_bytes },
                        );
                    }
                    ViewerEvent::UploadProgress(p) => {
                        let _ = app.emit(
                            &format!("share-viewer://upload/{id}"),
                            UploadPayload { name: p.name, sent: p.sent, total: p.total },
                        );
                    }
```

`impl ViewerManager` 加：

```rust
    /// 傳一個檔案，回傳它在主控端的路徑。同一條連線的檔案會依序傳。
    pub async fn upload(&self, id: &str, name: String, data: Vec<u8>) -> Result<String, String> {
        let gone = || "disconnected".to_string();
        // 鎖不能跨 await，先把 sender 複製出來。
        let tx = self.connections.lock().get(id).map(|c| c.uploads.clone()).ok_or_else(gone)?;
        let (done, result) = tokio::sync::oneshot::channel();
        tx.send(UploadRequest { name, data, done }).await.map_err(|_| gone())?;
        // 串流迴圈結束時 `done` 會被丟掉，這裡就會收到 Err，不會一直等。
        result.await.map_err(|_| gone())?
    }
```

檔案開頭加 `use super::upload_send::UploadRequest;`。

- [ ] **Step 5: 確認通過**

Run: `cd src-tauri && cargo test -p app --lib share_viewer && cargo check --workspace --all-targets`
Expected: 2 個測試 PASS，檢查沒有錯誤

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/share/viewer_manager.rs src-tauri/src/commands/share_viewer.rs src-tauri/src/lib.rs
git commit -m "feat(share): 傳檔的 Tauri command 與進度事件"
```

---

### Task 7: 前端 IPC、共用讀檔函式、WarpInput.insertText

**Files:**
- Modify: `src/ipc/shareViewer.ts`、`src/ipc/shareViewer.test.ts`
- Create: `src/lib/fileToBase64.ts`
- Modify: `src/components/TerminalView.tsx:92-104`
- Modify: `src/components/WarpInput.tsx`、`src/components/WarpInput.test.tsx`

- [ ] **Step 1: 寫失敗的測試**

`shareViewer.test.ts` 的 import 加 `shareViewerUploadData, shareViewerUploadPath`，並加：

```ts
  it("uploads pasted bytes and dropped paths through separate commands", async () => {
    invokeMock.mockResolvedValue("/tmp/a.png");
    await expect(shareViewerUploadData("c1", "a.png", "QUJD")).resolves.toBe("/tmp/a.png");
    expect(invokeMock).toHaveBeenCalledWith("share_viewer_upload_data", {
      connId: "c1", name: "a.png", base64Data: "QUJD",
    });
    await shareViewerUploadPath("c1", "/home/me/a.png", 10);
    expect(invokeMock).toHaveBeenCalledWith("share_viewer_upload_path", {
      connId: "c1", path: "/home/me/a.png", maxBytes: 10,
    });
  });
```

`WarpInput.test.tsx` 加（沿用檔案既有的 import；`createRef`、`act` 從 `react` 匯入，型別 `WarpInputHandle` 從 `./WarpInput` 匯入）：

```tsx
describe("WarpInput — insertText", () => {
  it("插在游標位置，不送出", async () => {
    const onSubmit = vi.fn();
    const ref = createRef<WarpInputHandle>();
    render(<WarpInput ref={ref} onSubmit={onSubmit} />);
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "cat  | wc" } });
    box.setSelectionRange(4, 4);
    act(() => ref.current!.insertText("/tmp/a.png"));
    expect(box.value).toBe("cat /tmp/a.png | wc");
    expect(onSubmit).not.toHaveBeenCalled();
  });
});
```

- [ ] **Step 2: 確認測試失敗**

Run: `npx vitest run src/ipc/shareViewer.test.ts src/components/WarpInput.test.tsx`
Expected: 兩個新測試 FAIL

- [ ] **Step 3: 實作**

`shareViewer.ts`：`ViewerGranted` 加欄位，檔案結尾加函式：

```ts
  /** 對方接受的單檔上限；沒有值代表對方是不支援傳檔的舊版。
   *  後續 resize 通知（`mode` 為空字串）沒有這個資訊，不可拿來更新。 */
  uploadMaxBytes?: number | null;
```

```ts
/** 傳一個貼上的檔案，回傳它在主控端的路徑。失敗時 reject 一個代碼字串。 */
export function shareViewerUploadData(
  connId: string,
  name: string,
  base64Data: string,
): Promise<string> {
  return invoke<string>("share_viewer_upload_data", { connId, name, base64Data });
}

/** 傳一個拖進來的檔案，由後端讀取。 */
export function shareViewerUploadPath(
  connId: string,
  path: string,
  maxBytes: number,
): Promise<string> {
  return invoke<string>("share_viewer_upload_path", { connId, path, maxBytes });
}

export interface UploadProgress {
  name: string;
  sent: number;
  total: number;
}

export function onShareViewerUpload(
  connId: string,
  cb: (p: UploadProgress) => void,
): Promise<UnlistenFn> {
  return listen<UploadProgress>(`share-viewer://upload/${connId}`, (e) => cb(e.payload));
}

export interface FileDrop {
  paths: string[];
  /** 實體像素。跟 DOM 座標比較前要除以 `devicePixelRatio`。 */
  position: { x: number; y: number };
}

/** 系統拖放。Tauri 會在網頁的 `drop` 事件之前攔下它，所以只能聽這個。 */
export function onFileDrop(cb: (d: FileDrop) => void): Promise<UnlistenFn> {
  return listen<FileDrop>("tauri://drag-drop", (e) => cb(e.payload));
}
```

`src/lib/fileToBase64.ts`：

```ts
/** 讀出檔案內容，回傳不含 `data:` 前綴的 base64。 */
export async function fileToBase64(file: File): Promise<string> {
  const dataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
  return dataUrl.slice(dataUrl.indexOf(",") + 1);
}
```

`TerminalView.tsx` 的 `resolvePastedFilePath` 改用它，並加 `import { fileToBase64 } from "../lib/fileToBase64";`：

```ts
async function resolvePastedFilePath(file: File): Promise<string> {
  const existingPath = (file as File & { path?: string }).path;
  if (existingPath) return existingPath;
  return writePastedFile(file.name, await fileToBase64(file));
}
```

`WarpInput.tsx`：

```ts
export interface WarpInputHandle {
  focus: () => void;
  /** 插在目前游標位置（有選取就取代），不送出。 */
  insertText: (text: string) => void;
}
```

`useImperativeHandle` 改成：

```ts
  useImperativeHandle(ref, () => ({
    focus: () => textareaRef.current?.focus(),
    insertText: (text) => {
      const el = textareaRef.current;
      const start = el?.selectionStart ?? value.length;
      const end = el?.selectionEnd ?? value.length;
      fillInput(value.slice(0, start) + text + value.slice(end));
      requestAnimationFrame(() => {
        if (!el) return;
        el.focus();
        el.selectionStart = el.selectionEnd = start + text.length;
        syncCaret();
      });
    },
  }));
```

- [ ] **Step 4: 確認通過**

Run: `npx vitest run src/ipc/shareViewer.test.ts src/components/WarpInput src/components/TerminalView && npx tsc -b`
Expected: 全部 PASS，`tsc` 沒有輸出

- [ ] **Step 5: Commit**

```bash
git add src/ipc/shareViewer.ts src/ipc/shareViewer.test.ts src/lib/fileToBase64.ts src/components/TerminalView.tsx src/components/WarpInput.tsx src/components/WarpInput.test.tsx
git commit -m "feat(remote): 傳檔的前端 IPC 與輸入框插入文字"
```

---

### Task 8: 貼上與拖放

**Files:**
- Create: `src/components/RemoteTerminalView/useRemoteUpload.ts`
- Modify: `src/components/RemoteTerminalView/index.tsx`、`index.css`、`index.test.tsx`
- Modify: `src/lib/i18n.ts`

- [ ] **Step 1: 加文字**

`i18n.ts` 繁中的 `remote_agent_stopped_ended` 之後：

```ts
    remote_upload_progress: "正在傳送 {name}（{percent}%）",
    remote_upload_err_read_only: "你目前只能觀看，取得控制權後才能傳檔案",
    remote_upload_err_unsupported: "對方的 AITerm 版本不支援傳檔案，請對方更新",
    remote_upload_err_too_large: "檔案超過 {mb} MB，無法傳送",
    remote_upload_err_directory: "不支援傳送資料夾",
    remote_upload_err_control_lost: "控制權已被收回，檔案沒有傳完",
    remote_upload_err_generic: "檔案傳送失敗，請再試一次",
```

英文的同一個位置：

```ts
    remote_upload_progress: "Sending {name} ({percent}%)",
    remote_upload_err_read_only: "You can only watch right now. You need control to send files.",
    remote_upload_err_unsupported: "The other side's AITerm version can't receive files. Ask them to update.",
    remote_upload_err_too_large: "The file is larger than {mb} MB and can't be sent",
    remote_upload_err_directory: "Folders can't be sent",
    remote_upload_err_control_lost: "Control was taken back before the file finished sending",
    remote_upload_err_generic: "The file couldn't be sent. Please try again.",
```

- [ ] **Step 2: 寫失敗的測試**

`index.test.tsx`：`disconnectMock` 附近加

```ts
const uploadDataMock = vi.fn();
const uploadPathMock = vi.fn();
let dropHandler: ((d: { paths: string[]; position: { x: number; y: number } }) => void) | null = null;
```

`vi.mock("../../ipc/shareViewer", ...)` 的物件加

```ts
  onShareViewerUpload: captureHandler("upload"),
  shareViewerUploadData: (...a: unknown[]) => uploadDataMock(...a),
  shareViewerUploadPath: (...a: unknown[]) => uploadPathMock(...a),
  onFileDrop: (cb: typeof dropHandler) => {
    dropHandler = cb;
    return Promise.resolve(() => { dropHandler = null; });
  },
```

假的 `Terminal` class 加 `modes = { bracketedPasteMode: true };`。`beforeEach` 加

```ts
  uploadDataMock.mockReset().mockResolvedValue("/tmp/r/shot.png");
  uploadPathMock.mockReset().mockResolvedValue("/tmp/r/dropped.txt");
  dropHandler = null;
```

檔案結尾加：

```tsx
describe("RemoteTerminalView — 傳檔案", () => {
  async function live(over: Record<string, unknown> = {}, isActive = true) {
    const view = render(
      <RemoteTerminalView tabId="t1" connId="u1" sas="1" isActive={isActive} onConnectClick={vi.fn()} />,
    );
    await waitFor(() => expect(handlers["granted:u1"]).toBeDefined());
    act(() => {
      handlers["granted:u1"]({
        mode: "control", cols: 80, rows: 24, hostOs: "linux", uploadMaxBytes: 1024 * 1024, ...over,
      } as never);
    });
    return view;
  }
  function paste(target: EventTarget, files: File[]) {
    const e = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(e, "clipboardData", { value: { files } });
    act(() => { target.dispatchEvent(e); });
    return e;
  }
  const png = () => new File(["ABC"], "shot.png", { type: "image/png" });
  const box = () => screen.getByRole("textbox") as HTMLTextAreaElement;

  it("貼上圖片會傳給對方，並把遠端路徑插進輸入框", async () => {
    await live();
    expect(paste(box(), [png()]).defaultPrevented).toBe(true);
    await waitFor(() => expect(box().value).toBe("/tmp/r/shot.png "));
    expect(uploadDataMock).toHaveBeenCalledWith("u1", "shot.png", "QUJD");
    expect(sendMock).not.toHaveBeenCalled();
  });

  it("貼文字完全不介入", async () => {
    await live();
    expect(paste(box(), []).defaultPrevented).toBe(false);
    expect(uploadDataMock).not.toHaveBeenCalled();
  });

  it("全螢幕程式裡把路徑當成貼上內容送出", async () => {
    await live();
    act(() => {
      mockBufferActive.type = "alternate";
      capturedBufferChangeHandler!();
    });
    paste(document.body, [png()]);
    await waitFor(() =>
      expect(sendMock).toHaveBeenCalledWith("u1", "\x1b[200~/tmp/r/shot.png\x1b[201~"),
    );
  });

  it("多個檔案依序傳，合併成一次插入；路徑含空白時加引號", async () => {
    uploadDataMock.mockResolvedValueOnce("/tmp/r/a.png").mockResolvedValueOnce("C:\\Users\\A B\\b.png");
    await live();
    paste(box(), [png(), png()]);
    await waitFor(() => expect(box().value).toBe('/tmp/r/a.png "C:\\Users\\A B\\b.png" '));
  });

  it.each([
    ["唯讀", { mode: "read_only" }, () => t.remote_upload_err_read_only],
    ["對方是舊版", { uploadMaxBytes: null }, () => t.remote_upload_err_unsupported],
    ["檔案太大", { uploadMaxBytes: 2 }, () => t.remote_upload_err_too_large.replace("{mb}", "0")],
  ])("%s 時顯示原因且不送出", async (_name, over, message) => {
    await live(over);
    paste(document.body, [png()]);
    expect(await screen.findByText(message())).toBeInTheDocument();
    expect(uploadDataMock).not.toHaveBeenCalled();
  });

  it("傳完時已失去控制權就不插入路徑", async () => {
    let finish!: (p: string) => void;
    uploadDataMock.mockReturnValue(new Promise<string>((r) => { finish = r; }));
    await live();
    paste(box(), [png()]);
    await waitFor(() => expect(uploadDataMock).toHaveBeenCalled());
    act(() => handlers["control:u1"]("read_only" as never));
    await act(async () => finish("/tmp/r/shot.png"));
    expect(await screen.findByText(t.remote_upload_err_control_lost)).toBeInTheDocument();
    expect(box().value).toBe("");
  });

  it("顯示進度", async () => {
    uploadDataMock.mockReturnValue(new Promise(() => {}));
    await live();
    paste(box(), [png()]);
    await waitFor(() => expect(uploadDataMock).toHaveBeenCalled());
    act(() => handlers["upload:u1"]({ name: "shot.png", sent: 1, total: 4 } as never));
    expect(screen.getByText("正在傳送 shot.png（25%）")).toBeInTheDocument();
  });

  it("拖放只在作用中、而且落在這個分頁裡時處理", async () => {
    const { container, rerender } = await live();
    const root = container.querySelector(".aiterm-remote-terminal") as HTMLElement;
    root.getBoundingClientRect = () => ({ left: 100, top: 0, right: 200, bottom: 100 }) as DOMRect;
    act(() => dropHandler!({ paths: ["/me/x.txt"], position: { x: 10, y: 10 } }));
    expect(uploadPathMock).not.toHaveBeenCalled();
    act(() => dropHandler!({ paths: ["/me/x.txt"], position: { x: 150, y: 10 } }));
    await waitFor(() => expect(box().value).toBe("/tmp/r/dropped.txt "));
    expect(uploadPathMock).toHaveBeenCalledWith("u1", "/me/x.txt", 1024 * 1024);

    uploadPathMock.mockClear();
    rerender(<RemoteTerminalView tabId="t1" connId="u1" sas="1" isActive={false} onConnectClick={vi.fn()} />);
    act(() => dropHandler?.({ paths: ["/me/x.txt"], position: { x: 150, y: 10 } }));
    expect(uploadPathMock).not.toHaveBeenCalled();
  });
});
```

- [ ] **Step 3: 確認測試失敗**

Run: `npx vitest run src/components/RemoteTerminalView/index.test.tsx`
Expected: 「傳檔案」的測試 FAIL（「貼文字完全不介入」原本就會通過）；既有測試照舊 PASS

- [ ] **Step 4: 實作 hook**

`useRemoteUpload.ts`：

```ts
import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import {
  onFileDrop,
  onShareViewerUpload,
  shareViewerUploadData,
  shareViewerUploadPath,
  type UploadProgress,
} from "../../ipc/shareViewer";
import { fileToBase64 } from "../../lib/fileToBase64";
import type { Translations } from "../../lib/i18n";

interface Options {
  connId: string;
  rootRef: RefObject<HTMLElement | null>;
  isActive: boolean;
  /** `"control"`、`"read_only"`，或還沒連上／已結束時的 `null`。 */
  mode: string | null;
  /** 對方接受的單檔上限；`null` 代表對方不支援。 */
  maxBytes: number | null;
  /** 把遠端路徑放進輸入位置。 */
  insert: (paths: string) => void;
}

interface Item {
  size?: number;
  send: (connId: string, maxBytes: number) => Promise<string>;
}

const ERROR_VISIBLE_MS = 8000;

/** 對方回傳的路徑會被當成輸入送出，先拿掉控制字元；含空白時加引號。 */
export function quoteRemotePath(path: string): string {
  // eslint-disable-next-line no-control-regex
  const clean = path.replace(/[\x00-\x1f\x7f]/g, "");
  return /\s/.test(clean) ? `"${clean}"` : clean;
}

export function uploadErrorText(t: Translations, code: string, maxBytes: number | null): string {
  switch (code) {
    case "read_only": return t.remote_upload_err_read_only;
    case "unsupported": return t.remote_upload_err_unsupported;
    case "too_large":
      return t.remote_upload_err_too_large.replace(
        "{mb}", String(Math.floor((maxBytes ?? 0) / (1024 * 1024))),
      );
    case "is_directory": return t.remote_upload_err_directory;
    case "not_allowed": return t.remote_upload_err_control_lost;
    default: return t.remote_upload_err_generic;
  }
}

export function useRemoteUpload(options: Options) {
  const [progress, setProgress] = useState<UploadProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  // 傳檔期間控制權、連線、輸入位置都可能變，一律讀最新的值。
  const latest = useRef(options);
  latest.current = options;
  const queue = useRef<Promise<void>>(Promise.resolve());

  const { connId, rootRef, isActive } = options;

  const run = useCallback((items: Item[]) => {
    const { mode, maxBytes, connId: startedOn } = latest.current;
    if (!mode || items.length === 0) return;
    if (mode !== "control") return setError("read_only");
    if (!maxBytes) return setError("unsupported");
    if (items.some((i) => (i.size ?? 0) > maxBytes)) return setError("too_large");
    setError(null);
    queue.current = queue.current.then(async () => {
      const paths: string[] = [];
      let failure: string | null = null;
      for (const item of items) {
        try {
          paths.push(quoteRemotePath(await item.send(startedOn, maxBytes)));
        } catch (e) {
          failure = typeof e === "string" ? e : "io_error";
          break;
        }
      }
      setProgress(null);
      const now = latest.current;
      // 分頁可能已經改連別台，舊的路徑在那裡沒有意義。
      if (now.connId !== startedOn) return;
      if (paths.length > 0) {
        if (now.mode === "control") now.insert(paths.join(" "));
        else failure = "not_allowed";
      }
      if (failure) setError(failure);
    });
  }, []);

  useEffect(() => {
    if (!error) return;
    const timer = setTimeout(() => setError(null), ERROR_VISIBLE_MS);
    return () => clearTimeout(timer);
  }, [error]);

  useEffect(() => {
    if (!connId) return;
    let un: (() => void) | undefined;
    let disposed = false;
    onShareViewerUpload(connId, setProgress)
      .then((f) => { if (disposed) f(); else un = f; })
      .catch(() => {});
    return () => { disposed = true; un?.(); };
  }, [connId]);

  useEffect(() => {
    if (!isActive) return;
    const onPaste = (e: ClipboardEvent) => {
      const files = Array.from(e.clipboardData?.files ?? []);
      if (files.length === 0) return; // 貼文字維持原本的行為
      const target = e.target as Element | null;
      // 唯讀時輸入框停用，焦點會落在 body。
      const mine = target === document.body || rootRef.current?.contains(target);
      if (!mine || target?.closest("[data-remote-ai-panel]")) return;
      e.preventDefault();
      e.stopPropagation();
      run(files.map((f) => ({
        size: f.size,
        send: async (id) => shareViewerUploadData(id, f.name, await fileToBase64(f)),
      })));
    };
    // capture：xterm 自己的 paste 處理會 stopPropagation，冒泡階段收不到。
    window.addEventListener("paste", onPaste, true);

    let un: (() => void) | undefined;
    let disposed = false;
    onFileDrop(({ paths, position }) => {
      const r = rootRef.current?.getBoundingClientRect();
      if (disposed || !r) return;
      const x = position.x / window.devicePixelRatio;
      const y = position.y / window.devicePixelRatio;
      if (x < r.left || x > r.right || y < r.top || y > r.bottom) return;
      run(paths.map((p) => ({ send: (id, max) => shareViewerUploadPath(id, p, max) })));
    })
      .then((f) => { if (disposed) f(); else un = f; })
      .catch(() => {});

    return () => {
      disposed = true;
      un?.();
      window.removeEventListener("paste", onPaste, true);
    };
  }, [isActive, rootRef, run]);

  return { progress, error };
}
```

- [ ] **Step 5: 接上 `index.tsx`**

import：

```ts
import { uploadErrorText, useRemoteUpload } from "./useRemoteUpload";
```

`const [hostRows, setHostRows] = useState(24);` 之後：

```ts
  const rootRef = useRef<HTMLDivElement>(null);
  const [uploadMaxBytes, setUploadMaxBytes] = useState<number | null>(null);
```

`onShareViewerGranted` 的 handler 解構加 `uploadMaxBytes: max`，`if (mode)` 那行改成：

```ts
        if (mode) {
          setPhase({ kind: "live", mode });
          setUploadMaxBytes(max ?? null);
        }
```

`handleWarpSubmit` 之後：

```ts
  // 全螢幕程式直接收鍵盤，路徑要當成一次貼上送出，Claude Code 才會認成附件；
  // 其他時候放進輸入框，讓使用者自己決定要不要送出。
  const insertRemotePaths = (paths: string) => {
    if (isAlternateBuffer || isRawKeyboardModeActive) {
      write(termRef.current?.modes?.bracketedPasteMode ? `\x1b[200~${paths}\x1b[201~` : paths);
    } else {
      warpInputRef.current?.insertText(`${paths} `);
    }
  };
  const upload = useRemoteUpload({
    connId,
    rootRef,
    isActive,
    mode: phase.kind === "live" ? phase.mode : null,
    maxBytes: uploadMaxBytes,
    insert: insertRemotePaths,
  });
```

最外層 `<div className="aiterm-remote-terminal" ...>` 加 `ref={rootRef}`。

`phase.kind === "ended"` 的 banner 之後：

```tsx
      {upload.progress && (
        <div className="aiterm-remote-terminal__banner" role="status">
          {t.remote_upload_progress
            .replace("{name}", () => upload.progress!.name)
            .replace("{percent}", String(
              upload.progress.total > 0
                ? Math.floor((upload.progress.sent / upload.progress.total) * 100)
                : 100,
            ))}
        </div>
      )}
      {upload.error && (
        <div className="aiterm-remote-terminal__banner aiterm-remote-terminal__banner--ended" role="alert">
          {uploadErrorText(t, upload.error, uploadMaxBytes)}
        </div>
      )}
```

`<RemoteAiPanel ... />` 與它後面的 `ProviderPalette` 區塊用一層不影響版面的容器包起來：

```tsx
      {/* 在 AI 面板裡貼檔案不是要傳給遠端終端機，useRemoteUpload 靠這個標記略過。 */}
      <div data-remote-ai-panel style={{ display: "contents" }}>
        {/* 原本的 RemoteAiPanel 與 paletteOpen 區塊，內容不變 */}
      </div>
```

`index.css` 不需要改，沿用既有 banner 樣式。

- [ ] **Step 6: 確認通過**

Run: `npx vitest run src/components/RemoteTerminalView src/components/TerminalApp src/lib && npx tsc -b && npx eslint src/components/RemoteTerminalView/useRemoteUpload.ts src/ipc/shareViewer.ts src/lib/fileToBase64.ts`
Expected: 測試全部 PASS，`tsc` 沒有輸出。`useRemoteUpload.ts` 若出現 `react-hooks/refs`（render 時寫入 ref），跟 `index.tsx` 既有的四個同類，可保留；不應有其他錯誤

- [ ] **Step 7: Commit**

```bash
git add src/components/RemoteTerminalView src/lib/i18n.ts
git commit -m "feat(remote): 遠端終端機可以貼檔案、貼圖片與拖放檔案"
```

---

### Task 9: 文件轉換分頁不可搶走拖放

`DocConverterView` 收到系統拖放就處理，不管自己是不是目前顯示的分頁。開著它的同時把檔案拖進遠端終端機，檔案也會被拿去轉換。

**Files:**
- Modify: `src/components/DocConverter/DocConverterView.tsx:105`、`:178-187`
- Test: `src/components/DocConverter/DocConverterView.test.tsx`

- [ ] **Step 1: 寫失敗的測試**

這個檔案的 `listen` mock 已經記錄 `tauri://drag-drop` 的註冊次數（`dragDropListenCalls`）。加測試，render 的寫法比照檔案內既有測試：

```tsx
  it("不是目前顯示的分頁時不聽系統拖放", () => {
    render(<DocConverterView isActive={false} />);
    expect(dragDropListenCalls.length).toBe(0);
  });
```

- [ ] **Step 2: 確認測試失敗**

Run: `npx vitest run src/components/DocConverter`
Expected: 新測試 FAIL，`expected 1 to be 0`

- [ ] **Step 3: 實作**

參數改成 `{ isActive }`，effect 改成：

```tsx
  // OS-level drag-drop (Tauri intercepts before the web DOM).
  // 視窗層級的事件每個分頁都收得到，只有目前顯示的分頁可以處理。
  useEffect(() => {
    if (!isActive) return;
    type DragDropPayload = { paths: string[]; position?: unknown };
    const unlisten = listen<DragDropPayload>("tauri://drag-drop", async (event) => {
      const paths = event.payload?.paths;
      if (!paths?.length) return;
      processFilePath(paths[0]);
    });
    return () => { unlisten.then((fn) => fn()); };
  }, [isActive, processFilePath]);
```

- [ ] **Step 4: 確認通過並 Commit**

Run: `npx vitest run src/components/DocConverter && npx tsc -b`
Expected: PASS

```bash
git add src/components/DocConverter
git commit -m "fix(doc-converter): 只有目前顯示的分頁才處理拖放"
```

---

### Task 10: 完整驗證

- [ ] **Step 1: 完整測試**

```bash
cd src-tauri && cargo test --workspace --no-fail-fast
npm run test
npx tsc -b
```

逐行看每一個 `test result:`，不要只看最後一行。已知的不穩定測試：`ai::claude_cli::tests::fake::dropping_the_future_kills_the_child`，失敗時單獨重跑確認。

- [ ] **Step 2: 確認測試真的抓得到錯誤**

逐一改壞、確認有測試失敗、再還原：

1. `server.rs`：`uploads.handle(&msg, allowed)` 改成 `uploads.handle(&msg, true)` → `a_read_only_viewer_cannot_upload` 應失敗。
2. `server.rs`：拿掉 `uploads.cancel("not_allowed")` 分支 → `revoking_control_cancels_an_upload_in_progress` 應失敗。
3. `upload.rs`：`safe_name` 直接回傳 `name` → `hostile_names_cannot_escape_or_inject` 應失敗。
4. `useRemoteUpload.ts`：拿掉 `now.mode === "control"` 判斷 → 「傳完時已失去控制權就不插入路徑」應失敗。

最後用 `git diff` 確認全部還原。

- [ ] **Step 3: 實機驗收**

需要使用者配合。每項記錄結果，沒做的明講沒做。

| # | 項目 | 預期 |
|---|---|---|
| 1 | Mac 連桌面版，在遠端 Claude Code 裡貼截圖 | 顯示成附件，Claude 說得出圖片內容 |
| 2 | Mac 連 `aiterm-host`，同上 | 同上 |
| 3 | 一般提示字元貼檔案 | 路徑出現在輸入框，沒有自動送出 |
| 4 | 拖入檔案，視窗在 Retina 螢幕、介面縮放不是 100% | 落點判斷正確。若偏移，檢查 `position` 是否真的是實體像素 |
| 5 | 拖入資料夾、超過 10 MB 的檔案、唯讀時貼上 | 各自顯示正確訊息 |
| 6 | 傳大檔時打字，並在中途收回控制權 | 打字不卡；顯示控制權被收回；主控端沒有殘留 `.part` |
| 7 | 新版連舊版（v1.79.x）主控端後貼檔案 | 顯示對方版本不支援，連線不中斷 |
| 8 | 舊版觀看端連新版主控端 | 照常使用，不會斷線 |
| 9 | Windows 觀看端：Ctrl+V 貼文字、貼圖片、拖放 | 都可用 |
| 10 | Windows 主控端，使用者名稱含空白 | Claude Code 認得加了引號的路徑 |
| 11 | Linux 觀看端貼圖片 | 可用；若 WebKitGTK 沒有提供剪貼簿檔案，記為已知限制 |

- [ ] **Step 4: 更新說明**

版本號由使用者決定後，在 `CHANGELOG.md` 對應段落加入以下文字，並刪掉實機沒通過的部分：

```markdown
- 新增：遠端終端機可以貼上圖片、貼上檔案或拖入檔案。檔案會傳到對方電腦的暫存資料夾，並把路徑放進輸入位置，所以可以直接把截圖貼給遠端的 Claude Code 看。需要控制權，單一檔案最大 10 MB，不能傳資料夾；兩邊都要更新到這個版本。
- 修正：在 Windows 與 Linux 上，遠端終端機執行 Claude Code、vim 這類全螢幕程式時，Ctrl+V 現在可以貼上文字。
- 修正：把檔案拖進視窗時，只有目前顯示的分頁會處理，不會同時被背景的文件轉換分頁拿去轉換。
```

`aiterm-host` 也要發新版，主控端是 CLI Host 時才會支援。推送 tag 前要先問使用者。
