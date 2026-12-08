//! Manages the db2-sidecar child process and provides JSON line I/O.

use anyhow::Result;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};

/// 用哪個 java：sidecar 資料夾裡附的 JRE 優先；沒附（例如 server 上自己裝了 Java）就用 PATH 上的 `java`。
pub fn java_bin_for(bundled: PathBuf) -> PathBuf {
    if bundled.exists() {
        bundled
    } else {
        PathBuf::from(if cfg!(windows) { "java.exe" } else { "java" })
    }
}

struct SidecarIo {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

pub struct Db2SidecarClient {
    io: Mutex<SidecarIo>,
    _child: Mutex<Child>,
}

impl Db2SidecarClient {
    /// Spawn the sidecar. `sidecar_dir` must contain `db2sidecar.jar` and `jre/bin/java[.exe]`.
    /// Returns Err with "db2_sidecar_not_found:" prefix if the jar is missing.
    pub fn spawn(sidecar_dir: PathBuf) -> Result<Self> {
        #[cfg(target_os = "windows")]
        let java_bin = sidecar_dir.join("jre").join("bin").join("java.exe");
        #[cfg(not(target_os = "windows"))]
        let java_bin = sidecar_dir.join("jre").join("bin").join("java");

        let jar = sidecar_dir.join("db2sidecar.jar");
        let java_bin = java_bin_for(java_bin);

        if !jar.exists() {
            return Err(anyhow::anyhow!(
                "db2_sidecar_not_found: {}",
                jar.display()
            ));
        }

        let mut cmd = tokio::process::Command::new(&java_bin);
        cmd.arg("-jar")
            .arg(&jar)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .current_dir(&sidecar_dir);

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(
                    "db2_sidecar_not_found: java not found (no bundled jre and no `java` on PATH): {}",
                    java_bin.display()
                )
            } else {
                anyhow::anyhow!("failed to spawn db2-sidecar: {e}")
            }
        })?;

        let stdin = child.stdin.take().expect("stdin piped");
        let stdout = BufReader::new(child.stdout.take().expect("stdout piped"));

        Ok(Self {
            io: Mutex::new(SidecarIo { stdin, stdout }),
            _child: Mutex::new(child),
        })
    }

    /// Send one JSON request, receive one JSON response.
    /// The Mutex ensures serial (one-at-a-time) request/response pairs.
    pub async fn send(&self, req: Value) -> Result<Value> {
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');

        let mut io = self.io.lock().await;
        io.stdin.write_all(line.as_bytes()).await?;
        io.stdin.flush().await?;

        for _ in 0..8 {
            let mut resp_bytes = Vec::new();
            timeout(
                Duration::from_secs(20),
                io.stdout.read_until(b'\n', &mut resp_bytes),
            )
            .await
            .map_err(|_| anyhow::anyhow!("db2_sidecar_timeout: no response in 20s"))??;

            if resp_bytes.is_empty() {
                return Err(anyhow::anyhow!("db2_sidecar_died: EOF on stdout"));
            }

            let resp_line = match String::from_utf8(resp_bytes) {
                Ok(s) => s,
                Err(e) => String::from_utf8_lossy(&e.into_bytes()).into_owned(),
            };
            let cleaned = resp_line.trim().trim_start_matches('\u{feff}');
            if cleaned.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(cleaned) {
                return Ok(v);
            }
        }

        Err(anyhow::anyhow!(
            "db2_sidecar_invalid_json: did not receive parseable JSON line"
        ))
    }
}

pub struct Db2SidecarState {
    client: Mutex<Option<Arc<Db2SidecarClient>>>,
    sidecar_dir: PathBuf,
}

impl Db2SidecarState {
    pub fn new(sidecar_dir: PathBuf) -> Self {
        Self {
            client: Mutex::new(None),
            sidecar_dir,
        }
    }

    /// Clears the cached client so the next `get_client` call re-spawns the sidecar.
    pub async fn reset(&self) {
        *self.client.lock().await = None;
    }

    /// Returns the shared sidecar client, spawning it on first call.
    pub async fn get_client(&self) -> Result<Arc<Db2SidecarClient>> {
        let mut guard = self.client.lock().await;
        if let Some(ref c) = *guard {
            return Ok(c.clone());
        }
        let c = Arc::new(Db2SidecarClient::spawn(self.sidecar_dir.clone())?);
        *guard = Some(c.clone());
        Ok(c)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_bundled_jre_wins_and_a_missing_one_falls_back_to_java_on_the_path() {
        let dir = std::env::temp_dir().join(format!("aiterm-java-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let bundled = dir.join("java");
        assert_eq!(java_bin_for(bundled.clone()), PathBuf::from(if cfg!(windows) { "java.exe" } else { "java" }), "沒附 JRE 就用系統的 java");
        std::fs::write(&bundled, "x").unwrap();
        assert_eq!(java_bin_for(bundled.clone()), bundled, "有附就用附的");
    }

    #[test]
    fn a_missing_jar_is_reported_with_its_path() {
        let dir = std::env::temp_dir().join(format!("aiterm-nojar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let e = Db2SidecarClient::spawn(dir.clone()).err().expect("沒有 jar 要失敗").to_string();
        assert!(e.starts_with("db2_sidecar_not_found:") && e.contains("db2sidecar.jar"), "{e}");
    }

    /// 假的 JVM：一個會照協定回 `{"ok":true}` 的 shell 腳本，放在 sidecar 資料夾附的 `jre/bin/java`。
    #[cfg(unix)]
    pub(crate) fn fake_sidecar_dir() -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("aiterm-fake-db2-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("jre/bin")).unwrap();
        std::fs::write(dir.join("db2sidecar.jar"), "jar").unwrap();
        let java = dir.join("jre/bin/java");
        std::fs::write(&java, "#!/bin/sh\nwhile IFS= read -r line; do echo '{\"ok\":true}'; done\n").unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_state_spawns_once_shares_the_client_and_respawns_after_a_reset() {
        let st = Db2SidecarState::new(fake_sidecar_dir());
        let a = st.get_client().await.unwrap();
        let b = st.get_client().await.unwrap();
        assert!(Arc::ptr_eq(&a, &b), "同一個行程共用");
        let r = a.send(serde_json::json!({"cmd": "ping"})).await.unwrap();
        assert_eq!(r["ok"], true);
        st.reset().await;
        let c = st.get_client().await.unwrap();
        assert!(!Arc::ptr_eq(&a, &c), "reset 之後下次要重新啟動");
    }
}
