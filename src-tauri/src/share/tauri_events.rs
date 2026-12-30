//! `ShareEvents` 的 GUI 實作：把事件轉成 Tauri 事件送給前端。

use aiterm_core::share::events::ShareEvents;
use aiterm_core::share::protocol::PendingRequestEvent;
use tauri::{AppHandle, Emitter};

pub struct TauriShareEvents {
    pub app: AppHandle,
}

impl ShareEvents for TauriShareEvents {
    fn answers_queries(&self) -> bool {
        true
    }

    fn pending_request(&self, ev: &PendingRequestEvent) {
        let _ = self.app.emit("share://request-pending", ev.clone());
    }

    fn viewers_changed(&self) {
        let _ = self.app.emit("share://viewers-changed", ());
    }
}

/// 觀看端目前要求的終端機大小（PTY session id → 欄、列）。
///
/// 事件送出時前端可能還沒訂閱，所以同時記下來讓它查。
#[derive(Default)]
pub struct ViewerSizes(parking_lot::Mutex<std::collections::HashMap<String, (u16, u16)>>);

impl ViewerSizes {
    pub fn get(&self, session_id: &str) -> Option<(u16, u16)> {
        self.0.lock().get(session_id).copied()
    }
}

/// 永久分享的事件。
pub struct PermanentShareEvents {
    pub app: AppHandle,
    pub sizes: std::sync::Arc<ViewerSizes>,
    pub config: std::sync::Arc<crate::config::ConfigStore>,
}

#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct KeyViewerJoined {
    /// 哪一條連線。
    name: String,
    /// 對方自報的名字，**未經驗證**。
    display_name: String,
}

#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ViewerSizeChanged {
    session_id: String,
    size: Option<(u16, u16)>,
}

impl ShareEvents for PermanentShareEvents {
    fn answers_queries(&self) -> bool {
        true
    }

    fn pending_request(&self, _ev: &PendingRequestEvent) {}

    fn viewers_changed(&self) {
        let _ = self.app.emit("share://viewers-changed", ());
    }

    fn key_viewer_joined(&self, grant_id: &str, _tab_id: &str, display_name: &str) {
        let items = self.config.get().permanent_shares.items;
        let name = items.into_iter().find(|i| i.id == grant_id).map(|i| i.name).unwrap_or_default();
        let _ = self.app.emit(
            "share://key-viewer-joined",
            KeyViewerJoined { name, display_name: display_name.to_string() },
        );
    }

    fn viewer_size(&self, tab_id: &str, size: Option<(u16, u16)>) {
        {
            let mut sizes = self.sizes.0.lock();
            match size {
                Some(s) => sizes.insert(tab_id.to_string(), s),
                None => sizes.remove(tab_id),
            };
        }
        let _ = self.app.emit(
            "share://viewer-size",
            ViewerSizeChanged { session_id: tab_id.to_string(), size },
        );
    }
}
