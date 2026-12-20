//! 服務台 LINE／Teams「自動設定」：AI 操作使用者電腦上的瀏覽器完成平台那一側的設定，
//! 登入、同意條款、管理員同意交給使用者，做完自動接手。設計見
//! `docs/superpowers/specs/2026-12-20-channel-autosetup-design.md`。

pub mod flows;
pub mod guard;
pub mod engine;
pub mod app;
