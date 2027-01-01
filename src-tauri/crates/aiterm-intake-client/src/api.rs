//! 配對後的 API 呼叫：HTTPS（釘住憑證指紋）帶 Bearer token，以及 WebSocket 變動推播。
use crate::pin::{client_config, PinVerifier};
use crate::ClientError;
use aiterm_intake_core::api::{Event, Hello, PROTOCOL};
use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct Api {
    base: String,
    host: String,
    token: String,
    fingerprint: Option<String>,
    http: reqwest::Client,
}

/// 網址參數／路徑段的百分比編碼。
fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn map_send_error(e: reqwest::Error) -> ClientError {
    let chain = format!("{e:?}");
    if chain.contains("fingerprint mismatch") {
        ClientError::FingerprintChanged
    } else {
        ClientError::Offline(e.to_string())
    }
}

/// 舊版 server 沒有的新路由會回 404：換成看得懂的說明，不要只丟「HTTP 404」。
fn too_old(e: ClientError) -> ClientError {
    match e {
        ClientError::Server(m) if m.starts_with("HTTP 404") => ClientError::Server("server 版本太舊，還不支援這個功能，請先升級 server".into()),
        other => other,
    }
}

impl Api {
    /// `addr` 是 `host:port` 或 `https://host:port`。`fingerprint` 有值就只信那個憑證（內網自簽）；
    /// 沒有就用一般的根憑證驗證（公開網路的正式憑證）。
    pub fn new(addr: &str, token: &str, fingerprint: Option<String>) -> Result<Self, ClientError> {
        let (host, port) = crate::pair::parse_addr(addr)?;
        let mut b = reqwest::Client::builder().timeout(Duration::from_secs(30));
        if fingerprint.is_some() {
            b = b.use_preconfigured_tls(client_config(PinVerifier::new(fingerprint.clone())));
        }
        let http = b.build().map_err(|e| ClientError::Offline(e.to_string()))?;
        Ok(Self { base: format!("https://{host}:{port}"), host: format!("{host}:{port}"), token: token.to_string(), fingerprint, http })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// 通用呼叫。成功回 JSON（沒有內容就是 `Null`）。
    pub async fn request(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, ClientError> {
        self.request_within(Duration::from_secs(30), method, path, body).await
    }

    /// 同 `request`，但可以等比較久：上傳大檔案、或 server 要先把附件傳到別處才會回應的呼叫。
    pub async fn request_within(&self, timeout: Duration, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, ClientError> {
        let mut req = self.http.request(method, format!("{}{}", self.base, path)).bearer_auth(&self.token).timeout(timeout);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.map_err(map_send_error)?;
        let status = res.status();
        match status.as_u16() {
            401 => return Err(ClientError::Revoked),
            403 => return Err(ClientError::Forbidden),
            _ => {}
        }
        let text = res.text().await.map_err(|e| ClientError::Offline(e.to_string()))?;
        if !status.is_success() {
            let msg = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["error"].as_str().map(str::to_string)).unwrap_or_else(|| format!("HTTP {status}"));
            return Err(ClientError::Server(msg));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| ClientError::Server(format!("回應不是預期的格式：{e}")))
    }

    /// 下載原始位元組（附件）。
    pub async fn download(&self, path: &str) -> Result<Vec<u8>, ClientError> {
        // 測試報告轉 PDF 最久要一分鐘，而且一次只做一份。
        let res = self.http.get(format!("{}{}", self.base, path)).bearer_auth(&self.token).timeout(Duration::from_secs(150)).send().await.map_err(map_send_error)?;
        match res.status().as_u16() {
            401 => return Err(ClientError::Revoked),
            403 => return Err(ClientError::Forbidden),
            s if !(200..300).contains(&s) => {
                let text = res.text().await.unwrap_or_default();
                return Err(ClientError::Server(serde_json::from_str::<Value>(&text).ok().and_then(|v| v["error"].as_str().map(str::to_string)).unwrap_or_else(|| format!("HTTP {s}"))));
            }
            _ => {}
        }
        res.bytes().await.map(|b| b.to_vec()).map_err(|e| ClientError::Offline(e.to_string()))
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.typed(reqwest::Method::GET, path, None).await
    }

    pub async fn typed<T: DeserializeOwned>(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<T, ClientError> {
        let v = self.request(method, path, body).await?;
        serde_json::from_value(v).map_err(|e| ClientError::Server(format!("回應不是預期的格式：{e}")))
    }

    /// LINE 頻道清單與狀態（不含憑證）。
    pub async fn line_channels(&self) -> Result<Vec<aiterm_intake_core::line_channels::ChannelStatus>, ClientError> {
        self.get("/v1/line/channels").await
    }

    pub async fn line_channel_add(&self, id: &str, name: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::POST, "/v1/line/channels", Some(serde_json::json!({ "id": id, "name": name }))).await.map(|_| ())
    }

    /// 改名與／或啟停；沒給的欄位不動。
    pub async fn line_channel_patch(&self, id: &str, name: Option<&str>, enabled: Option<bool>) -> Result<(), ClientError> {
        self.request(reqwest::Method::PATCH, &format!("/v1/line/channels/{id}"), Some(serde_json::json!({ "name": name, "enabled": enabled }))).await.map(|_| ())
    }

    /// 仍有專案使用時 server 回 409，錯誤訊息列出專案名稱。
    pub async fn line_channel_remove(&self, id: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::DELETE, &format!("/v1/line/channels/{id}"), None).await.map(|_| ())
    }

    /// 用該頻道的 token 測試；回 `(ok, message)`，不含 token。
    pub async fn line_channel_test(&self, id: &str) -> Result<(bool, String), ClientError> {
        let v = self.request(reqwest::Method::POST, &format!("/v1/line/channels/{id}/test"), None).await?;
        Ok((v["ok"].as_bool().unwrap_or(false), v["message"].as_str().unwrap_or_default().to_string()))
    }

    /// 測試圖片回覆的公開網址（不發訊息）。
    pub async fn line_image_test(&self, id: &str) -> Result<(bool, String), ClientError> {
        let v = self.request_within(Duration::from_secs(60), reqwest::Method::POST, &format!("/v1/line/channels/{id}/image-test"), None).await?;
        Ok((v["ok"].as_bool().unwrap_or(false), v["message"].as_str().unwrap_or_default().to_string()))
    }

    /// Teams 機器人的狀態（不含 client secret）。
    pub async fn teams_status(&self) -> Result<aiterm_intake_core::teams_server::TeamsStatus, ClientError> {
        self.get("/v1/teams/status").await
    }

    /// 存 Teams 憑證；`secret` 空字串＝不變。
    pub async fn teams_set_credentials(&self, c: &aiterm_intake_core::teams_server::Credentials) -> Result<(), ClientError> {
        self.request(reqwest::Method::PUT, "/v1/teams/credentials", Some(serde_json::to_value(c).unwrap_or_default())).await.map(|_| ())
    }

    pub async fn teams_clear_credentials(&self) -> Result<(), ClientError> {
        self.request(reqwest::Method::DELETE, "/v1/teams/credentials", None).await.map(|_| ())
    }

    /// 只取 token 測試憑證，不送訊息。
    pub async fn teams_test(&self) -> Result<aiterm_intake_core::teams_server::TestResult, ClientError> {
        self.typed(reqwest::Method::POST, "/v1/teams/test", None).await
    }

    /// 核准卡片設定要的清單（這個專案的 Bot 見過的頻道與人）。
    pub async fn teams_directory(&self, project_id: &str) -> Result<aiterm_intake_core::approvals::DirectoryView, ClientError> {
        self.get(&format!("/v1/projects/{project_id}/teams-directory")).await.map_err(too_old)
    }

    /// 專案所用 Bot 見過的團隊與成員（管理員限定）。
    pub async fn teams_members(&self, project_id: &str) -> Result<Vec<aiterm_intake_core::teams_members::Team>, ClientError> {
        self.get(&format!("/v1/projects/{project_id}/teams-members")).await.map_err(too_old)
    }

    pub async fn teams_unknown(&self) -> Result<Vec<aiterm_intake_core::teams_store::TeamsUnknown>, ClientError> {
        self.get("/v1/teams/unknown").await.map_err(too_old)
    }

    /// 訊息平台（內部系統整合）的管理操作，限管理員。`body` 是 `{"op": …}`。
    pub async fn integration_admin(&self, body: &serde_json::Value) -> Result<serde_json::Value, ClientError> {
        self.request(reqwest::Method::POST, "/v1/admin/integrations", Some(body.clone())).await.map_err(too_old)
    }

    // ---- 問題處理可用的第三方 MCP 伺服器（`/v1/mcp-servers`）。寫入限管理員；回應只有定義與每個 env／header 鍵「是否已設定」，永遠不含值。

    pub async fn mcp_servers(&self) -> Result<Vec<serde_json::Value>, ClientError> {
        self.get("/v1/mcp-servers").await.map_err(too_old)
    }

    pub async fn mcp_server_add(&self, def: &aiterm_intake_core::mcp_servers::McpServerDef) -> Result<serde_json::Value, ClientError> {
        self.request(reqwest::Method::POST, "/v1/mcp-servers", Some(serde_json::to_value(def).unwrap_or_default())).await.map_err(too_old)
    }

    /// `patch` 只放要改的欄位（name／enabled／command／args／env_keys／url／header_keys／tools）。
    pub async fn mcp_server_update(&self, id: &str, patch: &serde_json::Value) -> Result<serde_json::Value, ClientError> {
        self.request(reqwest::Method::PATCH, &format!("/v1/mcp-servers/{}", enc(id)), Some(patch.clone())).await.map_err(too_old)
    }

    pub async fn mcp_server_remove(&self, id: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::DELETE, &format!("/v1/mcp-servers/{}", enc(id)), None).await.map(|_| ()).map_err(too_old)
    }

    /// `env`／`header`：鍵名 → 值；空字串＝刪除該鍵的已存值。只接受定義裡宣告的鍵。
    pub async fn mcp_server_set_secrets(&self, id: &str, env: &std::collections::BTreeMap<String, String>, header: &std::collections::BTreeMap<String, String>) -> Result<serde_json::Value, ClientError> {
        self.request(reqwest::Method::PUT, &format!("/v1/mcp-servers/{}/secrets", enc(id)), Some(serde_json::json!({ "env": env, "header": header }))).await.map_err(too_old)
    }

    // ---- Teams 多 Bot（`/v1/teams/bots`）。寫入限管理員；回應不含 client secret。

    pub async fn teams_bots(&self) -> Result<Vec<aiterm_intake_core::teams_server::BotStatus>, ClientError> {
        self.get("/v1/teams/bots").await.map_err(too_old)
    }

    pub async fn teams_bot_add(&self, id: &str, name: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::POST, "/v1/teams/bots", Some(serde_json::json!({ "id": id, "name": name }))).await.map(|_| ()).map_err(too_old)
    }

    /// 改名與／或啟用停用；沒給的欄位不變。
    pub async fn teams_bot_rename_enable(&self, id: &str, name: Option<&str>, enabled: Option<bool>) -> Result<(), ClientError> {
        self.request(reqwest::Method::PATCH, &format!("/v1/teams/bots/{}", enc(id)), Some(serde_json::json!({ "name": name, "enabled": enabled }))).await.map(|_| ()).map_err(too_old)
    }

    /// 刪除 Bot；仍有專案接著或是 default 時 server 回 400（訊息帶專案名稱）。
    pub async fn teams_bot_remove(&self, id: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::DELETE, &format!("/v1/teams/bots/{}", enc(id)), None).await.map(|_| ()).map_err(too_old)
    }

    pub async fn teams_bot_set_credentials(&self, id: &str, c: &aiterm_intake_core::teams_server::Credentials) -> Result<(), ClientError> {
        self.request(reqwest::Method::PUT, &format!("/v1/teams/bots/{}/credentials", enc(id)), Some(serde_json::to_value(c).unwrap_or_default())).await.map(|_| ()).map_err(too_old)
    }

    pub async fn teams_bot_clear_credentials(&self, id: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::DELETE, &format!("/v1/teams/bots/{}/credentials", enc(id)), None).await.map(|_| ()).map_err(too_old)
    }

    /// 記住步驟 3 的安裝包名稱與說明（管理員限定；server 會去空白並依字元數截斷）。
    pub async fn teams_bot_set_package(&self, id: &str, name: &str, description: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::PUT, &format!("/v1/teams/bots/{}/package", enc(id)), Some(serde_json::json!({ "name": name, "description": description }))).await.map(|_| ()).map_err(too_old)
    }

    pub async fn teams_bot_test(&self, id: &str) -> Result<aiterm_intake_core::teams_server::TestResult, ClientError> {
        self.typed(reqwest::Method::POST, &format!("/v1/teams/bots/{}/test", enc(id)), None).await.map_err(too_old)
    }

    /// 某個 Bot 的安裝包（zip 位元組）；`icon`（PNG）有給才走 POST。
    pub async fn teams_bot_manifest(&self, id: &str, name_short: &str, name_full: &str, description: &str, icon: Option<&[u8]>) -> Result<Vec<u8>, ClientError> {
        let base = format!("/v1/teams/bots/{}/manifest", enc(id));
        if let Some(icon) = icon {
            use base64::Engine;
            let body = serde_json::json!({ "name_short": name_short, "name_full": name_full, "description": description, "icon_base64": base64::engine::general_purpose::STANDARD.encode(icon) });
            let res = self.http.post(format!("{}{}", self.base, base)).bearer_auth(&self.token).json(&body).send().await.map_err(map_send_error)?;
            return match res.status().as_u16() {
                401 => Err(ClientError::Revoked),
                403 => Err(ClientError::Forbidden),
                400 => Err(ClientError::Server(res.text().await.unwrap_or_default())),
                s if !(200..300).contains(&s) => Err(too_old(ClientError::Server(format!("HTTP {s}")))),
                _ => res.bytes().await.map(|b| b.to_vec()).map_err(|e| ClientError::Offline(e.to_string())),
            };
        }
        self.download(&format!("{base}?name_short={}&name_full={}&description={}", enc(name_short), enc(name_full), enc(description))).await.map_err(too_old)
    }

    /// 匯出專案白名單（管理員限定）；回傳檔案內容的 base64。`format` 是 `csv` 或 `json`。
    pub async fn senders_export(&self, project_id: &str, format: &str) -> Result<String, ClientError> {
        self.get(&format!("/v1/projects/{}/senders/export?format={}", enc(project_id), enc(format))).await.map_err(too_old)
    }

    /// 預覽匯入（不寫入）。`mode` 是 `merge` 或 `replace`。
    pub async fn senders_import_preview(&self, project_id: &str, data_base64: &str, mode: &str) -> Result<Value, ClientError> {
        self.typed(reqwest::Method::POST, &format!("/v1/projects/{}/senders/import/preview", enc(project_id)), Some(serde_json::json!({ "data_base64": data_base64, "mode": mode }))).await.map_err(too_old)
    }

    /// 套用匯入，回傳 `{preview, released}`。
    pub async fn senders_import_apply(&self, project_id: &str, data_base64: &str, mode: &str, allow_loosen: bool) -> Result<Value, ClientError> {
        self.typed(reqwest::Method::POST, &format!("/v1/projects/{}/senders/import", enc(project_id)), Some(serde_json::json!({ "data_base64": data_base64, "mode": mode, "allow_loosen": allow_loosen }))).await.map_err(too_old)
    }

    /// 各位址目前暫存幾則。
    pub async fn held_counts(&self) -> Result<std::collections::HashMap<String, i64>, ClientError> {
        self.get("/v1/held/counts").await.map_err(too_old)
    }

    /// 清掉暫存的白名單外訊息（管理員限定）：給位址只清那一位，不給就全清。回傳刪除則數。
    pub async fn held_clear(&self, address: Option<&str>) -> Result<u64, ClientError> {
        self.typed(reqwest::Method::DELETE, "/v1/held", Some(serde_json::json!({ "address": address }))).await.map_err(too_old)
    }

    /// 忽略一個未知寄件者；`bot` 沒給＝default。
    pub async fn teams_forget_unknown(&self, address: &str, bot: Option<&str>) -> Result<bool, ClientError> {
        let q = bot.map(|b| format!("?bot={}", enc(b))).unwrap_or_default();
        self.typed(reqwest::Method::DELETE, &format!("/v1/teams/unknown/{}{}", enc(address), q), None).await.map_err(too_old)
    }

    /// Teams 應用程式安裝包（zip 位元組）。
    /// `icon`（PNG）有給才走 POST（圖示放 body）；沒給維持原本的 GET，舊版 server 也能用。
    pub async fn teams_manifest(&self, name_short: &str, name_full: &str, description: &str, icon: Option<&[u8]>) -> Result<Vec<u8>, ClientError> {
        if let Some(icon) = icon {
            use base64::Engine;
            let body = serde_json::json!({ "name_short": name_short, "name_full": name_full, "description": description, "icon_base64": base64::engine::general_purpose::STANDARD.encode(icon) });
            let res = self.http.post(format!("{}/v1/teams/manifest", self.base)).bearer_auth(&self.token).json(&body).send().await.map_err(map_send_error)?;
            return match res.status().as_u16() {
                401 => Err(ClientError::Revoked),
                403 => Err(ClientError::Forbidden),
                400 => Err(ClientError::Server(res.text().await.unwrap_or_default())),
                s if !(200..300).contains(&s) => Err(ClientError::Server(format!("HTTP {s}"))),
                _ => res.bytes().await.map(|b| b.to_vec()).map_err(|e| ClientError::Offline(e.to_string())),
            };
        }
        self.download(&format!("/v1/teams/manifest?name_short={}&name_full={}&description={}", enc(name_short), enc(name_full), enc(description))).await
    }

    // ---- Teams 頻道 → 共用知識庫同步（`/v1/teams-sync/*`）。成員可讀，其餘管理員專屬（成員得 `Forbidden`）。

    /// 設定、登入狀態、各來源的最後結果與下次排程。
    pub async fn teams_sync_status(&self) -> Result<aiterm_intake_core::teams_sync::SyncStatus, ClientError> {
        self.get("/v1/teams-sync/status").await
    }

    /// 存租用戶／client id／是否要附件權限。租用戶或 client id 改了會登出。
    pub async fn teams_sync_set_config(&self, c: &aiterm_intake_core::teams_sync::SyncConfig) -> Result<aiterm_intake_core::teams_sync::SyncConfig, ClientError> {
        self.typed(reqwest::Method::PUT, "/v1/teams-sync/config", Some(serde_json::to_value(c).unwrap_or_default())).await
    }

    /// 開始裝置代碼登入：回傳要給使用者輸入的代碼與網址；server 在背景輪詢，進度看 `teams_sync_login_status`。
    pub async fn teams_sync_login_start(&self) -> Result<aiterm_intake_core::teams_sync::DeviceStart, ClientError> {
        self.typed(reqwest::Method::POST, "/v1/teams-sync/login/start", None).await
    }

    pub async fn teams_sync_login_status(&self) -> Result<aiterm_intake_core::teams_sync::LoginStatus, ClientError> {
        self.get("/v1/teams-sync/login/status").await
    }

    /// 登出並刪除 server 上的 refresh token（來源與游標保留）。
    pub async fn teams_sync_logout(&self) -> Result<(), ClientError> {
        self.request(reqwest::Method::DELETE, "/v1/teams-sync/login", None).await.map(|_| ())
    }

    /// 登入者可選的團隊與頻道。
    pub async fn teams_sync_channels(&self) -> Result<Vec<aiterm_intake_core::teams_sync::TeamChoice>, ClientError> {
        self.get("/v1/teams-sync/channels").await
    }

    pub async fn teams_sync_sources(&self) -> Result<Vec<aiterm_intake_core::teams_sync::SourceView>, ClientError> {
        self.get("/v1/teams-sync/sources").await
    }

    /// 新增（`id` 空）或更新來源，回傳存下的來源（含產生的 id）。
    pub async fn teams_sync_put_source(&self, s: &aiterm_intake_core::teams_sync::Source) -> Result<aiterm_intake_core::teams_sync::Source, ClientError> {
        self.typed(reqwest::Method::PUT, "/v1/teams-sync/sources", Some(serde_json::to_value(s).unwrap_or_default())).await
    }

    pub async fn teams_sync_delete_source(&self, id: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::DELETE, &format!("/v1/teams-sync/sources/{}", enc(id)), None).await.map(|_| ())
    }

    /// 立即同步（背景執行）。正在同步或未登入時回 `Server(說明)`。
    pub async fn teams_sync_run(&self, id: &str) -> Result<(), ClientError> {
        self.request(reqwest::Method::POST, &format!("/v1/teams-sync/sources/{}/run", enc(id)), None).await.map(|_| ())
    }

    /// 把來源的輸出資料夾加進專案的參考資料夾（`internal`＝僅內部那組）。
    pub async fn teams_sync_attach(&self, id: &str, project_id: &str, internal: bool) -> Result<aiterm_intake_core::teams_sync::AttachResult, ClientError> {
        let body = serde_json::to_value(aiterm_intake_core::teams_sync::AttachRequest { project_id: project_id.to_string(), internal }).unwrap_or_default();
        self.typed(reqwest::Method::POST, &format!("/v1/teams-sync/sources/{}/attach", enc(id)), Some(body)).await
    }

    // ---- LINE 群組 → 知識庫資料夾的匯出（`/v1/line-export/*`）。成員可讀，其餘管理員專屬。

    /// 設定、可勾選的群組、最近一次匯出結果。
    pub async fn line_export_status(&self) -> Result<aiterm_intake_core::line_export::ExportStatus, ClientError> {
        self.get("/v1/line-export/status").await
    }

    pub async fn line_export_set_config(&self, c: &aiterm_intake_core::line_export::ExportConfig) -> Result<aiterm_intake_core::line_export::ExportConfig, ClientError> {
        self.typed(reqwest::Method::PUT, "/v1/line-export/config", Some(serde_json::to_value(c).unwrap_or_default())).await
    }

    /// 立即匯出（等跑完才回）。已有一次在跑時回 `Server(說明)`。
    pub async fn line_export_run(&self) -> Result<aiterm_intake_core::line_export::ExportRun, ClientError> {
        self.typed(reqwest::Method::POST, "/v1/line-export/run", None).await
    }

    /// 把輸出資料夾加進專案的參考資料夾（`internal`＝僅內部那組）。
    pub async fn line_export_attach(&self, project_id: &str, internal: bool) -> Result<aiterm_intake_core::line_export::AttachResult, ClientError> {
        let body = serde_json::to_value(aiterm_intake_core::line_export::AttachRequest { project_id: project_id.to_string(), internal }).unwrap_or_default();
        self.typed(reqwest::Method::POST, "/v1/line-export/attach", Some(body)).await
    }

    /// 匯入 LINE「儲存聊天」文字檔的內容到某個群組的匯出資料夾（管理員）。
    pub async fn line_export_import(&self, chat: &str, text: &str) -> Result<aiterm_intake_core::line_import::ImportResult, ClientError> {
        self.typed(reqwest::Method::POST, "/v1/line-export/import", Some(serde_json::json!({ "chat": chat, "text": text }))).await
    }

    // ---- 服務台問答 → 知識庫資料夾的匯出（`/v1/qa-export/*`）。成員可讀，其餘管理員專屬。

    pub async fn qa_export_status(&self) -> Result<aiterm_intake_core::qa_export::ExportStatus, ClientError> {
        self.get("/v1/qa-export/status").await
    }

    pub async fn qa_export_set_config(&self, c: &aiterm_intake_core::qa_export::ExportConfig) -> Result<aiterm_intake_core::qa_export::ExportConfig, ClientError> {
        self.typed(reqwest::Method::PUT, "/v1/qa-export/config", Some(serde_json::to_value(c).unwrap_or_default())).await
    }

    /// 立即匯出（等跑完才回）。已有一次在跑時回 `Server(說明)`。
    pub async fn qa_export_run(&self) -> Result<aiterm_intake_core::qa_export::ExportRun, ClientError> {
        self.typed(reqwest::Method::POST, "/v1/qa-export/run", None).await
    }

    /// 把這個專案自己的問答資料夾加進它的參考資料夾（`internal`＝僅內部那組）。
    pub async fn qa_export_attach(&self, project_id: &str, internal: bool) -> Result<aiterm_intake_core::qa_export::AttachResult, ClientError> {
        let body = serde_json::to_value(aiterm_intake_core::qa_export::AttachRequest { project_id: project_id.to_string(), internal }).unwrap_or_default();
        self.typed(reqwest::Method::POST, "/v1/qa-export/attach", Some(body)).await
    }

    /// 確認 server 的協定版本與此版本相容。
    pub async fn check_version(&self) -> Result<Hello, ClientError> {
        let hello: Hello = self.get("/v1/hello").await?;
        if hello.protocol != PROTOCOL {
            return Err(ClientError::Incompatible { server: hello.protocol, client: PROTOCOL });
        }
        Ok(hello)
    }

    /// 開 WebSocket 並回傳事件串流。連上後 server 會先送一則目前的 seq。
    pub async fn events(&self) -> Result<EventStream, ClientError> {
        Ok(EventStream { ws: self.ws("/v1/events").await? })
    }

    /// 開一條 WebSocket（釘住憑證指紋、帶 Bearer token）到 `path`。即時預覽與遠端操作用它。
    pub async fn ws(&self, path: &str) -> Result<WsConn, ClientError> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::http::HeaderValue;
        let verifier = PinVerifier::new(self.fingerprint.clone());
        let cfg = client_config(verifier);
        let mut req = format!("wss://{}{path}", self.host).into_client_request().map_err(|e| ClientError::Server(e.to_string()))?;
        req.headers_mut().insert("authorization", HeaderValue::from_str(&format!("Bearer {}", self.token)).map_err(|e| ClientError::Server(e.to_string()))?);
        let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
        let (host, port) = crate::pair::parse_addr(&self.host)?;
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(|e| ClientError::Offline(e.to_string()))?;
        let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| ClientError::BadAddress)?;
        let tls = connector.connect(name, tcp).await.map_err(|e| {
            let s = format!("{e:?}");
            if s.contains("fingerprint mismatch") {
                ClientError::FingerprintChanged
            } else {
                ClientError::Offline(e.to_string())
            }
        })?;
        let (ws, _) = tokio_tungstenite::client_async(req, tls).await.map_err(|e| {
            let s = format!("{e:?}");
            if s.contains("401") {
                ClientError::Revoked
            } else if s.contains("404") {
                ClientError::Server("找不到這個畫面（瀏覽器可能已經結束了）".into())
            } else if s.contains("403") {
                ClientError::Server("沒有權限".into())
            } else {
                ClientError::Offline(e.to_string())
            }
        })?;
        Ok(WsConn { ws })
    }
}

/// 一條文字訊息的 WebSocket 連線。
pub struct WsConn {
    ws: tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>,
}

impl WsConn {
    /// 下一則文字訊息；連線結束回 `None`。
    pub async fn next_text(&mut self) -> Option<String> {
        use tokio_tungstenite::tungstenite::Message;
        loop {
            match self.ws.next().await? {
                Ok(Message::Text(t)) => return Some(t.to_string()),
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    pub async fn send_text(&mut self, text: &str) -> Result<(), ClientError> {
        use tokio_tungstenite::tungstenite::Message;
        self.ws.send(Message::text(text)).await.map_err(|e| ClientError::Offline(e.to_string()))
    }

    pub async fn close(&mut self) {
        let _ = self.ws.close(None).await;
    }
}

pub struct EventStream {
    ws: WsConn,
}

impl EventStream {
    /// 下一則事件；連線結束回 `None`。
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            let t = self.ws.next_text().await?;
            if let Ok(ev) = serde_json::from_str::<Event>(&t) {
                return Some(ev);
            }
        }
    }
}

/// 配對成功後決定要不要釘住憑證指紋：先用一般根憑證試連 `/v1/hello`，
/// 通過代表 server 用的是正式憑證（公開網路），之後憑證換新也不會誤報，不釘；
/// 通不過（自簽憑證）就釘住配對時看到的指紋。
pub async fn decide_pin(addr: &str, fingerprint: &str) -> Option<String> {
    let Ok((host, port)) = crate::pair::parse_addr(addr) else { return Some(fingerprint.to_string()) };
    let plain = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().ok()?;
    match plain.get(format!("https://{host}:{port}/v1/hello")).send().await {
        Ok(r) if r.status().is_success() => None,
        _ => Some(fingerprint.to_string()),
    }
}

#[cfg(test)]
mod too_old_tests {
    use super::*;

    #[test]
    fn a_404_from_an_old_server_becomes_an_upgrade_hint_and_other_errors_pass_through() {
        assert!(matches!(too_old(ClientError::Server("HTTP 404 Not Found".into())), ClientError::Server(m) if m.contains("升級")));
        assert!(matches!(too_old(ClientError::Server("位址不對".into())), ClientError::Server(m) if m == "位址不對"));
        assert!(matches!(too_old(ClientError::Forbidden), ClientError::Forbidden));
    }

    /// 每個新方法都要真的接上 too_old（舊 server 404 → 升級提示，而不是裸的「HTTP 404」）。
    #[tokio::test]
    async fn the_teams_bot_methods_turn_an_old_servers_404_into_the_upgrade_hint() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // 舊 server 的樣子：任何新路由都回 404（明文 HTTP，Api 的 base 改指向它）。
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else { break };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
                });
            }
        });
        let mut api = Api::new("127.0.0.1:1", "tok", None).unwrap();
        api.base = format!("http://127.0.0.1:{port}");
        let hint = |e: ClientError| matches!(e, ClientError::Server(m) if m.contains("升級"));
        let c = aiterm_intake_core::teams_server::Credentials::default();
        assert!(hint(api.teams_bots().await.unwrap_err()), "teams_bots");
        assert!(hint(api.teams_bot_add("b2", "二").await.unwrap_err()), "add");
        assert!(hint(api.teams_bot_rename_enable("b2", Some("x"), None).await.unwrap_err()), "rename");
        assert!(hint(api.teams_bot_remove("b2").await.unwrap_err()), "remove");
        assert!(hint(api.teams_bot_set_credentials("b2", &c).await.unwrap_err()), "set_credentials");
        assert!(hint(api.teams_bot_clear_credentials("b2").await.unwrap_err()), "clear_credentials");
        assert!(hint(api.teams_bot_set_package("b2", "n", "d").await.unwrap_err()), "set_package");
        assert!(hint(api.teams_bot_test("b2").await.unwrap_err()), "test");
        assert!(hint(api.teams_bot_manifest("b2", "a", "", "d", None).await.unwrap_err()), "manifest get");
        assert!(hint(api.teams_bot_manifest("b2", "a", "", "d", Some(b"png")).await.unwrap_err()), "manifest post");
        assert!(hint(api.teams_unknown().await.unwrap_err()), "unknown");
        let def: aiterm_intake_core::mcp_servers::McpServerDef = serde_json::from_value(serde_json::json!({"id": "x1", "name": "x", "transport": "stdio", "command": "c"})).unwrap();
        let none = std::collections::BTreeMap::new();
        assert!(hint(api.mcp_servers().await.unwrap_err()), "mcp_servers");
        assert!(hint(api.mcp_server_add(&def).await.unwrap_err()), "mcp add");
        assert!(hint(api.mcp_server_update("x1", &serde_json::json!({"enabled": false})).await.unwrap_err()), "mcp update");
        assert!(hint(api.mcp_server_remove("x1").await.unwrap_err()), "mcp remove");
        assert!(hint(api.mcp_server_set_secrets("x1", &none, &none).await.unwrap_err()), "mcp secrets");

        assert!(hint(api.teams_forget_unknown("teams:x", Some("b2")).await.unwrap_err()), "forget");
    }
}
