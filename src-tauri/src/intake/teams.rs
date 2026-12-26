//! Teams 機器人的 AITERM 外殼：從系統鑰匙圈取 client secret、組 webhook 狀態、寄出回覆。
//! 流程都在 aiterm-intake-core 的 `teams_server`；監聽與 LINE 共用（見 `line_server::restart`）。
use super::line_server::LineServer;
use aiterm_intake_core::teams_api::TEAMS_SECRET_ID;
use aiterm_intake_core::teams_server::{self, Credentials, TeamsState, TeamsStatus, TestResult};
use aiterm_intake_core::telegram_source::Candidate;
use std::sync::Arc;
use tauri::{AppHandle, Manager, Runtime};

/// 把系統鑰匙圈接到 core 的 `Secrets` 介面（Teams 同步的 refresh token 也用這個）。
pub(crate) struct Keyring(pub(crate) Arc<crate::secret::SecretStore>);

impl aiterm_intake_core::host::Secrets for Keyring {
    fn get(&self, id: &str) -> Option<String> {
        self.0.get(id).ok().flatten()
    }
    fn set(&self, id: &str, value: &str) -> Result<(), String> {
        self.0.set(id, value).map_err(|e| e.to_string())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.delete(id).map_err(|e| e.to_string())
    }
}

fn keyring<R: Runtime>(app: &AppHandle<R>) -> Result<Keyring, String> {
    Ok(Keyring(app.try_state::<Arc<crate::secret::SecretStore>>().ok_or("密鑰庫尚未就緒")?.inner().clone()))
}

/// 命令用的祕密庫：鑰匙圈還沒就緒時退成「讀不到、寫入報錯」（與寄信路徑同樣的說法）。
pub fn secrets<R: Runtime>(app: &AppHandle<R>) -> Arc<dyn aiterm_intake_core::host::Secrets> {
    match keyring(app) {
        Ok(k) => Arc::new(k),
        Err(_) => Arc::new(NoSecrets),
    }
}

/// 鑰匙圈裡的 client secret（空白視為沒有）。
pub fn secret<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    app.try_state::<Arc<crate::secret::SecretStore>>()?.get(TEAMS_SECRET_ID).ok().flatten().filter(|s| !s.trim().is_empty())
}

fn login_base<R: Runtime>(app: &AppHandle<R>) -> String {
    app.try_state::<Arc<LineServer>>().map(|s| s.teams_login_base.lock().clone()).unwrap_or_else(|| aiterm_intake_core::teams_api::LOGIN_BASE.to_string())
}

/// webhook 用的狀態（候選專案每次重讀，改設定不必重啟）。
pub fn state<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, server: &LineServer) -> Arc<TeamsState> {
    let (a_cands, a_change, a_api, a_pool) = (app.clone(), app.clone(), app.clone(), pool.clone());
    Arc::new(TeamsState {
        pool: pool.clone(),
        attach_root: super::attach::root(),
        keys: server.teams_keys.lock().clone(),
        stats: server.teams_stats.clone(),
        clock: aiterm_intake_core::teams_auth::system_clock(),
        approvals: Some(super::approvals::wiring(app)),
        integration: super::integration::hub(app),
        candidates: Box::new(move || {
            let app = a_cands.clone();
            Box::pin(async move {
                let Some(db) = app.try_state::<super::IntakeDb>() else { return Vec::new() };
                super::all_configs(&app, &db.pool).await.into_iter().map(|(id, name, cfg)| Candidate { id, name, cfg }).collect()
            })
        }),
        on_change: Box::new(move || {
            use tauri::Emitter;
            let _ = a_change.emit(super::CHANGED_EVENT, ());
        }),
        api: Box::new(move |bot| {
            let app = a_api.clone();
            let pool = a_pool.clone();
            Box::pin(async move { api_for_bot_id(&app, &pool, &bot).await })
        }),
    })
}

/// 某個 Bot 的 API（Bot 不存在或沒設憑證 → 永遠回「尚未設定」的實作）。
pub(super) async fn api_for_bot_id<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, bot: &str) -> Arc<dyn aiterm_intake_core::teams_api::TeamsApi> {
    let bot = if bot.is_empty() { aiterm_intake_core::teams_bots::DEFAULT_BOT } else { bot };
    let Some(b) = aiterm_intake_core::teams_bots::get(pool, bot).await else { return Arc::new(aiterm_intake_core::teams_api::NoCredentialsApi) };
    let secret = keyring(app).ok().and_then(|k| aiterm_intake_core::teams_bots::secret_of(&k, &b.id));
    teams_server::api_for_bot(&b, secret.as_deref(), &login_base(app))
}

/// 寄出一題 Teams 項目的回覆：用項目所屬專案接的 Bot 的憑證。`secrets` 通常是鑰匙圈（測試直接給）。
pub async fn send_for_item(pool: &sqlx::SqlitePool, secrets: &dyn aiterm_intake_core::host::Secrets, login_base: &str, item_id: &str, body: &str) -> Result<(), String> {
    let api = teams_server::api_for_item(pool, secrets, item_id, login_base).await?;
    teams_server::send_item_reply(pool, api.as_ref(), item_id, body).await
}

/// 項目所屬專案接的 Bot 的 API 客戶端（鑰匙圈沒就緒就當沒有 secret）。
pub async fn api_for_item<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, item_id: &str) -> Result<Arc<dyn aiterm_intake_core::teams_api::TeamsApi>, String> {
    match keyring(app) {
        Ok(k) => teams_server::api_for_item(pool, &k, item_id, &login_base(app)).await,
        Err(_) => teams_server::api_for_item(pool, &NoSecrets, item_id, &login_base(app)).await,
    }
}

pub async fn send<R: Runtime>(app: &AppHandle<R>, pool: &sqlx::SqlitePool, item_id: &str, body: &str) -> Result<(), String> {
    // 鑰匙圈還沒就緒＝沒有任何 secret，照「尚未設定」的說法回報（不是另一種錯誤）。
    match keyring(app) {
        Ok(k) => send_for_item(pool, &k, &login_base(app), item_id, body).await,
        Err(_) => send_for_item(pool, &NoSecrets, &login_base(app), item_id, body).await,
    }
}

struct NoSecrets;
impl aiterm_intake_core::host::Secrets for NoSecrets {
    fn get(&self, _id: &str) -> Option<String> {
        None
    }
    fn set(&self, _id: &str, _v: &str) -> Result<(), String> {
        Err("密鑰庫尚未就緒".into())
    }
    fn delete(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
}

pub async fn status<R: Runtime>(app: &AppHandle<R>) -> TeamsStatus {
    let Some(db) = app.try_state::<super::IntakeDb>() else { return TeamsStatus::default() };
    let g = super::config::load_global(&db.pool).await;
    let server = app.try_state::<Arc<LineServer>>();
    let listening = server.as_ref().is_some_and(|s| s.teams_listening());
    let stats = server.map(|s| s.teams_stats.snapshot()).unwrap_or_default();
    let mut s = teams_server::status(&g, secret(app).is_some(), listening, stats);
    s.ambiguous_dropped = teams_server::ambiguous_dropped(&db.pool).await;
    s
}

/// 命令參數的 Bot：None／空白＝default。
pub fn bot_id(bot: Option<&str>) -> &str {
    bot.map(str::trim).filter(|b| !b.is_empty()).unwrap_or(aiterm_intake_core::teams_bots::DEFAULT_BOT)
}

/// 連 server 時要不要帶 `bot`：只有非 default 才帶。default 走與舊版完全相同的請求，
/// 舊 server（不認得 `?bot=` 與 `/v1/teams/bots/*`）照常可用；非 default 的 Bot 只會出現在支援多 Bot 的 server。
pub fn remote_bot(bot: Option<&str>) -> Option<&str> {
    Some(bot_id(bot)).filter(|b| *b != aiterm_intake_core::teams_bots::DEFAULT_BOT)
}

fn remote<T>(rs: &super::remote::RemoteState, r: Result<T, aiterm_intake_client::ClientError>) -> Result<T, String> {
    r.map_err(|e| super::remote::fail(rs, e))
}

fn db<R: Runtime>(app: &AppHandle<R>) -> Result<sqlx::SqlitePool, String> {
    Ok(app.try_state::<super::IntakeDb>().ok_or("intake 未就緒")?.pool.clone())
}

/// Bot 清單與各自的狀態。連 server 時是 server 的清單。
pub async fn bots<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, secrets: &dyn aiterm_intake_core::host::Secrets) -> Result<Vec<teams_server::BotStatus>, String> {
    if let Some(api) = rs.active() {
        return remote(rs, api.teams_bots().await);
    }
    let pool = db(app)?;
    let g = super::config::load_global(&pool).await;
    let configs: Vec<super::config::Config> = super::all_configs(app, &pool).await.into_iter().map(|(_, _, c)| c).collect();
    let cfgs: Vec<&super::config::Config> = configs.iter().collect();
    let server = app.try_state::<Arc<LineServer>>();
    let on = server.as_ref().is_some_and(|s| s.teams_listening());
    let stats = server.map(|s| s.teams_stats.snapshot()).unwrap_or_default();
    let platform = aiterm_intake_core::integration::wants_teams(&pool).await;
    Ok(aiterm_intake_core::teams_bots::list(&pool).await.iter().map(|b| teams_server::bot_status(b, &g, aiterm_intake_core::teams_bots::secret_of(secrets, &b.id).is_some(), teams_server::receives(b, &cfgs, on, platform), stats.clone())).collect())
}

pub async fn bot_add<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, id: &str, name: &str) -> Result<(), String> {
    if let Some(api) = rs.active() {
        return remote(rs, api.teams_bot_add(id, name).await);
    }
    aiterm_intake_core::teams_bots::add(&db(app)?, id, name).await?;
    super::line_server::restart(app).await;
    Ok(())
}

pub async fn bot_rename_enable<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, id: &str, name: Option<&str>, enabled: Option<bool>) -> Result<(), String> {
    if let Some(api) = rs.active() {
        return remote(rs, api.teams_bot_rename_enable(id, name, enabled).await);
    }
    let pool = db(app)?;
    if aiterm_intake_core::teams_bots::get(&pool, id).await.is_none() {
        return Err(format!("找不到 Bot：{id}"));
    }
    if let Some(n) = name {
        aiterm_intake_core::teams_bots::rename(&pool, id, n).await?;
    }
    if let Some(on) = enabled {
        aiterm_intake_core::teams_bots::set_enabled(&pool, id, on).await?;
    }
    super::line_server::restart(app).await;
    Ok(())
}

/// 記住步驟 3 的安裝包名稱與說明（只在產生安裝包時呼叫）。連 server 時只有管理員存得進去；default 也走 Bot 路徑
/// （舊 server 沒有這個端點，會回「請先升級 server」，前端把它當作「這次沒存」，不影響產生安裝包）。
pub async fn bot_set_package<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, bot: Option<&str>, name: &str, description: &str) -> Result<(), String> {
    let id = bot_id(bot);
    if let Some(api) = rs.active() {
        return remote(rs, api.teams_bot_set_package(id, name, description).await);
    }
    aiterm_intake_core::teams_bots::set_package(&db(app)?, id, name, description).await
}

pub async fn bot_remove<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, secrets: &dyn aiterm_intake_core::host::Secrets, id: &str) -> Result<(), String> {
    if let Some(api) = rs.active() {
        return remote(rs, api.teams_bot_remove(id).await);
    }
    let pool = db(app)?;
    let using: Vec<String> = super::all_configs(app, &pool).await.into_iter().filter(|(_, _, c)| (c.teams_enabled || c.teams_approval != aiterm_intake_core::config::TeamsApproval::Off) && aiterm_intake_core::teams_bots::bot_of(c) == id).map(|(_, n, _)| n).collect();
    aiterm_intake_core::teams_bots::remove(&pool, id, &using).await?;
    // 連它的 client secret 一起刪：同名 Bot 之後再建，不會撿到舊 secret。
    let _ = secrets.delete(&aiterm_intake_core::teams_bots::secret_id(id));
    super::line_server::restart(app).await;
    Ok(())
}

/// 存憑證。default（含沒給 bot）連 server 時走舊端點，舊版 server 也能用；非 default 走 Bot 端點。
pub async fn set_credentials<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, secrets: &dyn aiterm_intake_core::host::Secrets, bot: Option<&str>, c: &Credentials) -> Result<(), String> {
    if let Some(api) = rs.active() {
        return remote(rs, match remote_bot(bot) {
            Some(b) => api.teams_bot_set_credentials(b, c).await,
            None => api.teams_set_credentials(c).await,
        });
    }
    aiterm_intake_core::teams_bots::set_credentials(&db(app)?, secrets, bot_id(bot), c).await?;
    super::line_server::restart(app).await;
    Ok(())
}

pub async fn clear_credentials<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, secrets: &dyn aiterm_intake_core::host::Secrets, bot: Option<&str>) -> Result<(), String> {
    if let Some(api) = rs.active() {
        return remote(rs, match remote_bot(bot) {
            Some(b) => api.teams_bot_clear_credentials(b).await,
            None => api.teams_clear_credentials().await,
        });
    }
    aiterm_intake_core::teams_bots::clear_credentials(&db(app)?, secrets, bot_id(bot)).await?;
    super::line_server::restart(app).await;
    Ok(())
}

pub async fn test<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, bot: Option<&str>) -> Result<TestResult, String> {
    if let Some(api) = rs.active() {
        return remote(rs, match remote_bot(bot) {
            Some(b) => api.teams_bot_test(b).await,
            None => api.teams_test().await,
        });
    }
    Ok(test_credentials(app, bot).await)
}

/// 忽略一個未知寄件者（連帶清掉它被暫存的訊息）。連 server 時只有非 default 才帶 `bot`。
pub async fn forget_unknown<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, address: &str, bot: Option<&str>) -> Result<bool, String> {
    if let Some(api) = rs.active() {
        return remote(rs, api.teams_forget_unknown(address, remote_bot(bot)).await);
    }
    aiterm_intake_core::teams_store::forget_unknown(&db(app)?, bot_id(bot), &address.trim().to_lowercase()).await.map_err(|e| e.to_string())
}

pub async fn manifest<R: Runtime>(app: &AppHandle<R>, rs: &super::remote::RemoteState, bot: Option<&str>, name_short: &str, name_full: &str, description: &str, icon: Option<&[u8]>) -> Result<Vec<u8>, String> {
    if let Some(api) = rs.active() {
        return remote(rs, match remote_bot(bot) {
            Some(b) => api.teams_bot_manifest(b, name_short, name_full, description, icon).await,
            None => api.teams_manifest(name_short, name_full, description, icon).await,
        });
    }
    let id = bot_id(bot);
    let b = aiterm_intake_core::teams_bots::get(&db(app)?, id).await.ok_or_else(|| format!("找不到 Bot：{id}"))?;
    aiterm_intake_core::teams_manifest::build_package(&b.app_id, name_short, name_full, description, icon)
}

/// 測試某個 Bot 的憑證；`bot` 為 None＝default。
pub async fn test_credentials<R: Runtime>(app: &AppHandle<R>, bot: Option<&str>) -> TestResult {
    let Some(db) = app.try_state::<super::IntakeDb>() else { return TestResult { ok: false, message: "intake 未就緒".into() } };
    let id = bot.filter(|b| !b.is_empty()).unwrap_or(aiterm_intake_core::teams_bots::DEFAULT_BOT);
    if aiterm_intake_core::teams_bots::get(&db.pool, id).await.is_none() {
        return TestResult { ok: false, message: format!("找不到 Bot：{id}") };
    }
    teams_server::test_credentials(api_for_bot_id(app, &db.pool, id).await.as_ref()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intake::rules::Level;
    use crate::intake::store::{self, insert_item, NewItem};
    use aiterm_intake_core::teams_source::ConvRef;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 不管問哪個鍵都回同一個值（桌面測試只有一個 Bot）。
    struct OneSecret(Option<&'static str>);
    impl aiterm_intake_core::host::Secrets for OneSecret {
        fn get(&self, _id: &str) -> Option<String> {
            self.0.map(str::to_string)
        }
        fn set(&self, _id: &str, _v: &str) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, _id: &str) -> Result<(), String> {
            Ok(())
        }
    }

    async fn pool_with_draft(ms: &MockServer) -> sqlx::SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        let mut g = super::super::config::load_global(&pool).await;
        (g.teams_app_id, g.teams_tenant_id) = ("app-1".into(), "tid-1".into());
        super::super::config::save_global(&pool, &g).await.unwrap();
        insert_item(&pool, NewItem { project_id: "", id: Some("t1"), source: "teams", sender: "teams:aad-1", level: Level::External, subject: "s", body: "b", message_id: "teams:a:1:m1", status: store::PENDING }).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::DRAFT).bind("t1").execute(&pool).await.unwrap();
        let conv = ConvRef { service_url: ms.uri(), conversation_id: "a:1".into(), channel_id: None, reply_chain_id: None, activity_id: "m1".into(), tenant: "tid-1".into(), team_group_id: None };
        aiterm_intake_core::teams_store::put_conv(&pool, "t1", &conv).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn a_teams_reply_is_posted_to_the_connector_and_completes_the_item() {
        let ms = MockServer::start().await;
        Mock::given(method("POST")).and(path("/tid-1/oauth2/v2.0/token")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "T", "expires_in": 3600}))).mount(&ms).await;
        Mock::given(method("POST")).and(path("/v3/conversations/a%3A1/activities")).and(body_partial_json(json!({"text": "答案", "textFormat": "markdown"}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "r"}))).expect(1).mount(&ms).await;
        let pool = pool_with_draft(&ms).await;
        send_for_item(&pool, &OneSecret(Some("sec")), &ms.uri(), "t1", "答案").await.unwrap();
        assert_eq!(store::get_item(&pool, "t1").await.unwrap().unwrap().status, store::DONE);
    }

    /// Agent 做完：內部寄件者預設自動寄出，走 Teams（測試環境沒有鑰匙圈 → 「尚未設定 Teams」），
    /// 外部寄件者預設不自動寄出（照 reply_external_auto），保持草稿、沒有錯誤。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn automatic_sending_follows_the_level_rules_and_goes_through_teams() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(super::super::IntakeDb { pool: pool.clone() });
        for (id, level) in [("int", Level::Internal), ("ext", Level::External)] {
            insert_item(&pool, NewItem { project_id: "", id: Some(id), source: "teams", sender: "teams:aad-1", level, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
            sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::RUNNING).bind(id).execute(&pool).await.unwrap();
            super::super::runtime::complete(&h, "tab", id, Some("答案".into())).await;
        }
        let int = store::get_item(&pool, "int").await.unwrap().unwrap();
        assert_eq!(int.status, store::DRAFT);
        let err = int.error.unwrap_or_default();
        assert!(err.starts_with("自動寄出失敗") && err.contains("Teams"), "內部自動寄出要走 Teams：{err}");
        let ext = store::get_item(&pool, "ext").await.unwrap().unwrap();
        assert_eq!((ext.status.as_str(), ext.error), (store::DRAFT, None), "外部預設不自動寄出");
    }

    /// 本機流程：標記從回覆拿掉；有附件（這裡是被擋下的）就不自動寄，草稿說明原因。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answer_with_an_attachment_is_kept_for_confirmation_instead_of_being_sent() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(super::super::IntakeDb { pool: pool.clone() });
        insert_item(&pool, NewItem { project_id: "", id: Some("a"), source: "teams", sender: "teams:aad-1", level: Level::Internal, subject: "s", body: "b", message_id: "a", status: store::PENDING }).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET status = ?").bind(store::RUNNING).execute(&pool).await.unwrap();
        super::super::runtime::complete(&h, "tab", "a", Some("答案\n[[attach:/nope/x.png]]".into())).await;
        let it = store::get_item(&pool, "a").await.unwrap().unwrap();
        assert_eq!((it.status.as_str(), it.reply_draft.as_deref()), (store::DRAFT, Some("答案")));
        assert!(it.error.as_deref().is_some_and(|e| e.contains("沒有通過檢查")), "{:?}", it.error);
        assert_eq!(aiterm_intake_core::reply_files::list(&pool, "a").await.unwrap().len(), 1);
    }

    /// 本機流程：AI 從參考資料夾附的檔案存進題目；「先確認」留草稿，「自動」才往下寄（這裡沒設 Bot，所以寄送本身失敗）；
    /// 外部提問者的附件在桌面一律要確認（分頁裡的唯讀只是提示詞）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_project_setting_decides_whether_a_reply_with_files_is_sent_automatically() {
        use aiterm_intake_core::config::{Config, RefFolders, TeamsAttachMode::{self, Auto, Confirm}};
        let refs = tempfile::tempdir().unwrap();
        std::fs::write(refs.path().join("faq.txt"), "hello").unwrap();
        for (n, mode, level, want) in [(0, Confirm, Level::Internal, "回覆有附件"), (1, Auto, Level::Internal, "自動寄出失敗"), (2, Auto, Level::External, "需要人員確認")] {
            let mode: TeamsAttachMode = mode;
            let app = tauri::test::mock_app();
            let h = app.handle().clone();
            let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
            store::init_schema(&pool).await.unwrap();
            h.manage(super::super::IntakeDb { pool: pool.clone() });
            let cfg = Config { teams_attach_mode: mode, reply_internal_auto: true, reply_external_auto: true, reference_folders: RefFolders { shared: vec![refs.path().to_string_lossy().into()], internal: vec![] }, ..Default::default() };
            super::super::config::save(&pool, "p", &cfg).await.unwrap();
            let id = format!("test-reply-files-{}-{n}", uuid::Uuid::new_v4());
            insert_item(&pool, NewItem { project_id: "p", id: Some(&id), source: "teams", sender: "teams:aad-1", level, subject: "s", body: "b", message_id: &id, status: store::PENDING }).await.unwrap().unwrap();
            sqlx::query("UPDATE intake_items SET status = ?").bind(store::RUNNING).execute(&pool).await.unwrap();
            super::super::runtime::complete(&h, "tab", &id, Some(format!("答案\n[[attach:{}]]", refs.path().join("faq.txt").display()))).await;
            let it = store::get_item(&pool, &id).await.unwrap().unwrap();
            let files = aiterm_intake_core::reply_files::list(&pool, &id).await.unwrap();
            super::super::attach::remove_dir(&super::super::attach::root(), &id);
            assert_eq!((it.status.as_str(), it.reply_draft.as_deref(), files.len()), (store::DRAFT, Some("答案"), 1));
            assert!(it.error.as_deref().is_some_and(|e| e.contains(want)), "{mode:?} {level:?}: {:?}", it.error);
        }
    }

    /// 有專案接 Teams、設了 App ID：LINE 的監聽（line_port）開起來並掛上 `/teams/messages`（沒簽章 401）；
    /// 關掉 Teams 後監聽不為 Teams 開。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_teams_endpoint_is_served_on_the_line_port_only_when_a_project_uses_teams() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut g = super::super::config::load_global(&pool).await;
        (g.teams_app_id, g.line_port) = ("app-1".into(), port);
        super::super::config::save_global(&pool, &g).await.unwrap();
        super::super::config::save(&pool, "", &super::super::config::Config { teams_enabled: true, ..Default::default() }).await.unwrap();
        h.manage(super::super::IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(LineServer::default()));
        super::super::line_server::restart(&h).await;
        let server = h.state::<Arc<LineServer>>().inner().clone();
        assert!(server.teams_listening() && !server.listening(), "只為 Teams 開；LINE 沒啟用");
        let st = reqwest::Client::new().post(format!("http://127.0.0.1:{port}/teams/messages")).body(r#"{"type":"message","serviceUrl":"https://smba.trafficmanager.net/amer/"}"#).send().await.unwrap().status().as_u16();
        assert_eq!(st, 401, "Teams 路徑掛在 line_port，沒簽章被拒");
        let line = reqwest::Client::new().post(format!("http://127.0.0.1:{port}/line/webhook")).body("{}").send().await.unwrap().status().as_u16();
        assert_eq!(line, 404, "LINE 沒啟用時 LINE 路徑不收");
        assert!(status(&h).await.listening);

        super::super::config::save(&pool, "", &super::super::config::Config::default()).await.unwrap();
        super::super::line_server::restart(&h).await;
        assert!(!server.teams_listening());
        server.stop();
    }

    /// 存設定、存憑證都會重開監聽：舊的還沒放掉埠就去綁，或兩次重開互搶，都會讓 webhook／網頁表單停掉。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn restarting_repeatedly_or_at_the_same_time_always_leaves_the_webhook_and_the_form_listening() {
        use super::super::{config, line_server, web};
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        // 兩個一起占著再放，才不會拿到同一個。
        let ports = {
            let (a, b) = (std::net::TcpListener::bind("127.0.0.1:0").unwrap(), std::net::TcpListener::bind("127.0.0.1:0").unwrap());
            [a.local_addr().unwrap().port(), b.local_addr().unwrap().port()]
        };
        let mut g = config::load_global(&pool).await;
        (g.teams_app_id, g.line_port, g.web_port) = ("app-1".into(), ports[0], ports[1]);
        config::save_global(&pool, &g).await.unwrap();
        config::save(&pool, "", &config::Config { teams_enabled: true, web_mode: config::WebMode::Local, ..Default::default() }).await.unwrap();
        h.manage(super::super::IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(LineServer::default()));
        h.manage(Arc::new(web::WebServer::default()));
        let server = h.state::<Arc<LineServer>>().inner().clone();
        for round in 0..60 {
            let at_once = if round % 2 == 0 { 1 } else { 4 };
            let tasks: Vec<_> = (0..at_once)
                .map(|_| {
                    let h = h.clone();
                    tokio::spawn(async move {
                        web::restart(&h).await;
                        line_server::restart(&h).await;
                    })
                })
                .collect();
            for t in tasks {
                t.await.unwrap();
            }
            assert_eq!(server.bind_error(), None, "第 {round} 輪（同時 {at_once} 次）");
            assert!(server.teams_listening(), "第 {round} 輪（同時 {at_once} 次）");
            for p in ports {
                assert!(tokio::net::TcpStream::connect(("127.0.0.1", p)).await.is_ok(), "第 {round} 輪（同時 {at_once} 次）：埠 {p} 沒在聽");
            }
        }
        server.stop();
        h.state::<Arc<web::WebServer>>().stop();
    }

    #[tokio::test]
    async fn without_a_secret_nothing_is_sent_and_the_draft_stays() {
        let ms = MockServer::start().await;
        let pool = pool_with_draft(&ms).await;
        let e = send_for_item(&pool, &OneSecret(None), &ms.uri(), "t1", "答案").await.unwrap_err();
        assert!(e.contains("尚未設定"), "{e}");
        assert!(ms.received_requests().await.unwrap().is_empty());
        assert_eq!(store::get_item(&pool, "t1").await.unwrap().unwrap().status, store::DRAFT);
    }
}

/// 桌面多 Bot 命令的本機路徑測試（連 server 的轉發測試在 `remote.rs`，用真的 TestServer）。
#[cfg(test)]
pub(crate) mod bot_tests {
    use super::*;
    use crate::intake::remote::RemoteState;
    use aiterm_intake_core::host::Secrets as _;
    use aiterm_intake_core::teams_bots;

    /// 以鍵名區分的記憶體祕密庫（像真的鑰匙圈：每個 Bot 一把）。
    #[derive(Default)]
    pub(crate) struct MemSecrets(pub parking_lot::Mutex<std::collections::HashMap<String, String>>);
    impl aiterm_intake_core::host::Secrets for MemSecrets {
        fn get(&self, id: &str) -> Option<String> {
            self.0.lock().get(id).cloned()
        }
        fn set(&self, id: &str, v: &str) -> Result<(), String> {
            self.0.lock().insert(id.into(), v.into());
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.0.lock().remove(id);
            Ok(())
        }
    }

    pub(crate) fn creds(app_id: &str) -> Credentials {
        Credentials { app_id: app_id.into(), tenant_id: "tid".into(), secret: "sec".into(), public_url: String::new() }
    }

    async fn setup() -> (tauri::App<tauri::test::MockRuntime>, sqlx::SqlitePool, Arc<LineServer>, u16) {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::intake::store::init_schema(&pool).await.unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut g = crate::intake::config::load_global(&pool).await;
        g.line_port = port;
        crate::intake::config::save_global(&pool, &g).await.unwrap();
        h.manage(crate::intake::IntakeDb { pool: pool.clone() });
        h.manage(Arc::new(LineServer::default()));
        let server = h.state::<Arc<LineServer>>().inner().clone();
        (app, pool, server, port)
    }

    async fn use_bot(pool: &sqlx::SqlitePool, project: &str, bot: &str) {
        crate::intake::config::save(pool, project, &crate::intake::config::Config { teams_enabled: true, teams_bot: bot.into(), ..Default::default() }).await.unwrap();
    }

    /// 新增 Bot、存憑證、專案接上它：本機監聽依序從「不開」變成「開」；每一步都會重載。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adding_a_bot_saving_its_credentials_and_picking_it_in_a_project_turns_the_listener_on() {
        let (app, pool, server, _port) = setup().await;
        let (h, rs, sec) = (app.handle().clone(), RemoteState::default(), MemSecrets::default());
        use_bot(&pool, "", "b2").await; // 專案先選了 b2（還不存在也不會讓監聽開）
        bot_add(&h, &rs, "b2", "第二個").await.unwrap();
        assert!(!server.teams_listening(), "Bot 還沒有 App ID：不開");
        set_credentials(&h, &rs, &sec, Some("b2"), &creds("app-2")).await.unwrap();
        assert!(server.teams_listening(), "存完憑證就重載，專案接的 b2 有 App ID 了");
        assert_eq!(sec.get(&teams_bots::secret_id("b2")).as_deref(), Some("sec"), "secret 寫在 b2 自己的鍵");
        assert_eq!(sec.get(&teams_bots::secret_id("default")), None, "不動到 default 的鍵");

        bot_rename_enable(&h, &rs, "b2", None, Some(false)).await.unwrap();
        assert!(!server.teams_listening(), "停用 Bot 就重載、不再為它開");
        bot_rename_enable(&h, &rs, "b2", Some("改名"), Some(true)).await.unwrap();
        assert!(server.teams_listening());
        assert_eq!(teams_bots::get(&pool, "b2").await.unwrap().name, "改名");

        clear_credentials(&h, &rs, &sec, Some("b2")).await.unwrap();
        assert!(!server.teams_listening(), "清掉憑證（App ID 空）就不開");
        assert_eq!(sec.get(&teams_bots::secret_id("b2")), None);
        server.stop();
    }

    /// bot 沒給、空白、"default" 三種寫法都等同 default（既有前端呼叫不帶 bot 仍可用）。
    #[tokio::test]
    async fn a_missing_or_blank_bot_means_default() {
        let (app, pool, _server, _p) = setup().await;
        let (h, rs, sec) = (app.handle().clone(), RemoteState::default(), MemSecrets::default());
        for (i, bot) in [None, Some(""), Some("  "), Some("default")].into_iter().enumerate() {
            let id = format!("app-{i}");
            set_credentials(&h, &rs, &sec, bot, &creds(&id)).await.unwrap();
            assert_eq!(crate::intake::config::load_global(&pool).await.teams_app_id, id, "{bot:?}");
            assert_eq!(sec.get(&teams_bots::secret_id("default")).as_deref(), Some("sec"));
        }
        clear_credentials(&h, &rs, &sec, None).await.unwrap();
        assert_eq!(crate::intake::config::load_global(&pool).await.teams_app_id, "");
        assert_eq!(sec.get(&teams_bots::secret_id("default")), None);
        assert_eq!((bot_id(None), bot_id(Some(" ")), bot_id(Some("b2"))), ("default", "default", "b2"));
    }

    /// 安裝包名稱與說明存在 Bot 上：default 與其他 Bot 各存各的，bot 沒給＝default；清單的狀態帶得回來。
    #[tokio::test]
    async fn the_package_text_is_saved_on_the_bot_and_comes_back_in_the_list() {
        let (app, pool, _server, _p) = setup().await;
        let (h, rs, sec) = (app.handle().clone(), RemoteState::default(), MemSecrets::default());
        bot_add(&h, &rs, "b2", "二").await.unwrap();
        bot_set_package(&h, &rs, Some("b2"), "二號客服", "二號說明").await.unwrap();
        bot_set_package(&h, &rs, None, "預設客服", "預設說明").await.unwrap();
        let list = bots(&h, &rs, &sec).await.unwrap();
        let of = |id: &str| list.iter().find(|b| b.id == id).map(|b| (b.pkg_name.clone(), b.pkg_desc.clone())).unwrap();
        assert_eq!(of("b2"), ("二號客服".to_string(), "二號說明".to_string()));
        assert_eq!(of("default"), ("預設客服".to_string(), "預設說明".to_string()));
        assert_eq!(teams_bots::get(&pool, "default").await.unwrap().pkg_name, "預設客服");
        assert!(bot_set_package(&h, &rs, Some("nope"), "x", "y").await.is_err());
    }

    #[tokio::test]
    async fn a_duplicate_app_id_is_refused_and_nothing_is_written() {
        let (app, pool, _server, _p) = setup().await;
        let (h, rs, sec) = (app.handle().clone(), RemoteState::default(), MemSecrets::default());
        set_credentials(&h, &rs, &sec, None, &creds("app-1")).await.unwrap();
        bot_add(&h, &rs, "b2", "二").await.unwrap();
        let e = set_credentials(&h, &rs, &sec, Some("b2"), &creds("APP-1")).await.unwrap_err();
        assert!(e.contains("已被") && e.contains("預設"), "{e}");
        assert_eq!(teams_bots::get(&pool, "b2").await.unwrap().app_id, "");
        assert_eq!(sec.get(&teams_bots::secret_id("b2")), None, "被拒就不能先把 secret 寫進去");
    }

    /// 使用中的 Bot 不可刪（列出專案名）；default 不可刪；沒人用了才刪，並連它的 secret 一起清掉。
    #[tokio::test]
    async fn a_bot_in_use_cannot_be_removed_and_default_never_can() {
        let (app, pool, _server, _p) = setup().await;
        let (h, rs, sec) = (app.handle().clone(), RemoteState::default(), MemSecrets::default());
        bot_add(&h, &rs, "b2", "二").await.unwrap();
        set_credentials(&h, &rs, &sec, Some("b2"), &creds("app-2")).await.unwrap();
        use_bot(&pool, "", "b2").await;
        let e = bot_remove(&h, &rs, &sec, "b2").await.unwrap_err();
        assert!(e.contains("未歸屬"), "要列出使用中的專案名：{e}");
        assert!(teams_bots::get(&pool, "b2").await.is_some());
        assert!(sec.get(&teams_bots::secret_id("b2")).is_some(), "被拒不能動到 secret");

        let e = bot_remove(&h, &rs, &sec, "default").await.unwrap_err();
        assert!(e.contains("預設"), "{e}");

        use_bot(&pool, "", "").await; // 專案改回 default
        bot_remove(&h, &rs, &sec, "b2").await.unwrap();
        assert!(teams_bots::get(&pool, "b2").await.is_none());
        assert_eq!(sec.get(&teams_bots::secret_id("b2")), None, "同名 Bot 之後再建不會撿到舊 secret");
    }

    #[tokio::test]
    async fn unknown_senders_are_forgotten_per_bot_and_the_status_list_has_every_bot() {
        let (app, pool, _server, _p) = setup().await;
        let (h, rs, sec) = (app.handle().clone(), RemoteState::default(), MemSecrets::default());
        bot_add(&h, &rs, "b2", "二").await.unwrap();
        for bot in ["default", "b2"] {
            aiterm_intake_core::teams_store::note_unknown(&pool, bot, "teams:x", "小明", "hi", 1).await.unwrap();
        }
        assert!(forget_unknown(&h, &rs, "TEAMS:X", Some("b2")).await.unwrap());
        let left = aiterm_intake_core::teams_store::list_unknown(&pool).await.unwrap();
        assert_eq!(left.iter().map(|u| u.bot.as_str()).collect::<Vec<_>>(), vec!["default"], "只忽略 b2 那一筆");
        assert!(forget_unknown(&h, &rs, "teams:x", None).await.unwrap(), "None＝default");
        set_credentials(&h, &rs, &sec, Some("b2"), &creds("app-2")).await.unwrap();
        let list = bots(&h, &rs, &sec).await.unwrap();
        assert_eq!(list.iter().map(|b| (b.id.as_str(), b.has_secret, b.configured)).collect::<Vec<_>>(), vec![("default", false, false), ("b2", true, true)]);
    }

    /// 只有非 default 才帶 bot 給 server：default 的請求要與舊版完全相同。
    #[test]
    fn only_a_non_default_bot_is_sent_to_the_server() {
        assert_eq!((remote_bot(None), remote_bot(Some("")), remote_bot(Some("default")), remote_bot(Some("b2"))), (None, None, None, Some("b2")));
    }

    /// 專案設定的 teams_bot 會經 IPC 的 JSON 來回，沒帶就是空字串（舊前端不帶也能存）。
    #[test]
    fn the_project_config_json_carries_teams_bot() {
        use crate::intake::config::Config;
        let c: Config = serde_json::from_value(serde_json::json!({ "teams_enabled": true, "teams_bot": "b2" })).unwrap();
        assert_eq!(c.teams_bot, "b2");
        assert_eq!(serde_json::to_value(&c).unwrap()["teams_bot"], "b2");
        let old: Config = serde_json::from_value(serde_json::json!({ "teams_enabled": true })).unwrap();
        assert_eq!(old.teams_bot, "");
    }
}
