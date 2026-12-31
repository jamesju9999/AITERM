//! 永久分享的 Tauri commands。邏輯都在 `share::permanent`。

use std::sync::Arc;

use serde::Serialize;
use tauri::State;

use crate::commands::share::{lan_address, ViewerView};
use crate::share::permanent::{OpenRequest, PermanentShares, ShareInput, ShareState};
use crate::share::tauri_events::ViewerSizes;

/// 一條連線。**沒有金鑰**——要複製時另外用 `permanent_share_key` 拿。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareView {
    pub id: String,
    pub name: String,
    /// `null`＝另開新終端機。
    pub tab_key: Option<String>,
    pub control: bool,
    pub viewer_size: bool,
    pub has_key: bool,
    /// 鑰匙圈打不開，不知道有沒有金鑰。
    pub key_error: Option<String>,
    /// 指定的分頁現在沒有開著的終端機。
    pub offline: bool,
    /// 觀看者所在的 PTY，中斷與收回控制權時要用。
    pub session_id: Option<String>,
    pub viewers: Vec<ViewerView>,
}

impl From<ShareState> for ShareView {
    fn from(s: ShareState) -> Self {
        Self {
            id: s.item.id,
            name: s.item.name,
            tab_key: s.item.tab_key,
            control: s.item.control,
            viewer_size: s.item.viewer_size,
            has_key: s.has_key,
            key_error: s.key_error,
            offline: s.offline,
            session_id: s.session_id,
            viewers: s.viewers.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermanentStatus {
    pub items: Vec<ShareView>,
    pub port: u16,
    pub lan_address: Option<String>,
    /// 監聽不起來的原因，例如埠被占用。
    pub error: Option<String>,
}

type Shares<'a> = State<'a, Arc<PermanentShares>>;

fn text(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[tauri::command]
pub async fn permanent_share_list(retry: bool, shares: Shares<'_>) -> Result<PermanentStatus, String> {
    // 上次埠被占用或鑰匙圈打不開的話，打開面板時再試一次。只在打開時試——鑰匙圈
    // 可能會跳視窗問使用者，不能每次有人進出都問。
    if retry && shares.keys_unread() {
        shares.restore().await;
    } else if retry && shares.error().is_some() {
        shares.sync().await;
    }
    Ok(PermanentStatus {
        items: shares.list().into_iter().map(Into::into).collect(),
        port: shares.port(),
        lan_address: lan_address(),
        error: shares.error(),
    })
}

#[tauri::command]
pub async fn permanent_share_save(input: ShareInput, shares: Shares<'_>) -> Result<String, String> {
    shares.save(input).await.map_err(text)
}

#[tauri::command]
pub async fn permanent_share_remove(id: String, shares: Shares<'_>) -> Result<(), String> {
    shares.remove(&id).await.map_err(text)
}

#[tauri::command]
pub async fn permanent_share_rotate(id: String, shares: Shares<'_>) -> Result<(), String> {
    shares.rotate(&id).await.map_err(text)
}

#[tauri::command]
pub async fn permanent_share_set_port(port: u16, shares: Shares<'_>) -> Result<(), String> {
    shares.set_port(port).await.map_err(text)
}

/// 使用者按了「複製金鑰」。只有這裡會把金鑰送到前端。
#[tauri::command]
pub async fn permanent_share_key(id: String, shares: Shares<'_>) -> Result<String, String> {
    shares.key(&id).ok_or_else(|| "no_key".to_string())
}

#[tauri::command]
pub async fn permanent_share_bind(tab_key: String, session_id: String, shares: Shares<'_>) -> Result<(), String> {
    shares.bind(&tab_key, &session_id);
    Ok(())
}

#[tauri::command]
pub async fn permanent_share_take_opens(shares: Shares<'_>) -> Result<Vec<OpenRequest>, String> {
    Ok(shares.take_opens())
}

/// 觀看端要求的終端機大小 `[cols, rows]`；沒有人在決定時是 `null`。
#[tauri::command]
pub async fn permanent_share_viewer_size(
    session_id: String,
    sizes: State<'_, Arc<ViewerSizes>>,
) -> Result<Option<(u16, u16)>, String> {
    Ok(sizes.get(&session_id))
}
