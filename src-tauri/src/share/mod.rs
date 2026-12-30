//! GUI 專屬的共享接線。協定與 server 住在 `aiterm-core`。

pub mod permanent;
pub mod tauri_events;
pub mod viewer_manager;

pub use aiterm_core::share::{
    ensure_crypto_provider, events, history_send, mdns, protocol, registry, server, tls, upload, upload_send, viewer,
    ShareServerState,
};
