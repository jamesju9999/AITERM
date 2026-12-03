//! 每個筆記本資料夾下的 `.teams/state.json`：記住各頻道的增量游標。
//! 放隱藏資料夾，知識庫的 scan_folder 會略過以 '.' 開頭的項目，不會被當文件索引。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChannelState {
    /// 上次成功同步看到的最大 lastModifiedDateTime（ISO 8601）。
    #[serde(default)]
    pub last_synced: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncState {
    #[serde(default)]
    pub channels: HashMap<String, ChannelState>,
}

fn state_path(root: &Path) -> PathBuf {
    root.join(".teams").join("state.json")
}

impl SyncState {
    /// 讀不到或壞掉都當成全新（結果是多做一次完整同步，不會丟資料）。
    pub fn load(root: &Path) -> Self {
        std::fs::read_to_string(state_path(root))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let path = state_path(root);
        std::fs::create_dir_all(path.parent().expect("has parent"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).expect("serializable"))?;
        std::fs::rename(&tmp, &path)
    }

    pub fn channel_mut(&mut self, team_id: &str, channel_id: &str) -> &mut ChannelState {
        self.channels.entry(format!("{team_id}/{channel_id}")).or_default()
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_file_loads_default() {
        let dir = tempdir().unwrap();
        assert!(SyncState::load(dir.path()).channels.is_empty());
    }

    #[test]
    fn save_then_load_round_trips_and_is_hidden() {
        let dir = tempdir().unwrap();
        let mut s = SyncState::default();
        s.channel_mut("t", "c").last_synced = Some("2026-11-01T00:00:00.000Z".into());
        s.save(dir.path()).unwrap();
        assert!(dir.path().join(".teams").join("state.json").exists());
        let mut back = SyncState::load(dir.path());
        assert_eq!(back.channel_mut("t", "c").last_synced.as_deref(), Some("2026-11-01T00:00:00.000Z"));
    }

    #[test]
    fn corrupt_file_falls_back_to_default() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".teams")).unwrap();
        std::fs::write(dir.path().join(".teams/state.json"), "{not json").unwrap();
        assert!(SyncState::load(dir.path()).channels.is_empty());
    }
}
