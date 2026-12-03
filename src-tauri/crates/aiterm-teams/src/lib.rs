//! Teams 頻道 → Markdown 的共用核心（桌面版與 aiterm-intake-server 共用，不依賴 Tauri／keyring）。
//! 流程與取捨見 docs/superpowers/specs/2026-11-30-teams-knowledge-source-design.md
//! 與 docs/superpowers/specs/2026-12-02-teams-bot-and-server-sync-design.md（子專案 B）。
pub mod auth;
pub mod device;
pub mod export;
pub mod graph;
pub mod html;
pub mod render;
pub mod sanitize;
pub mod state;
pub mod token;

use serde::{Deserialize, Serialize};

/// 一個要匯出的頻道（團隊／頻道的 id 與顯示名稱）。桌面設定檔的 `TeamsChannelSel` 就是這個型別。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChannelSel {
    pub team_id: String,
    pub team_name: String,
    pub channel_id: String,
    pub channel_name: String,
}
