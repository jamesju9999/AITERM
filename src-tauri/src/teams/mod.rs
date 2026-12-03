//! Teams 頻道 → Markdown → 知識庫。流程與取捨見
//! docs/superpowers/specs/2026-11-30-teams-knowledge-source-design.md
//!
//! 與 Tauri 無關的核心（Graph、增量匯出、Markdown、游標、Microsoft 登入協定）在 `aiterm-teams` crate，
//! 桌面版與 aiterm-intake-server 共用；這裡只留桌面專屬的整合（keyring、設定）。
pub use aiterm_teams::{auth, export, graph, html, render, sanitize, state};
