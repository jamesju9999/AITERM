//! Teams 頻道 → 知識庫的定期同步：桌面本機模式的外殼。邏輯全在 `aiterm_intake_core::teams_sync`
//! （與 aiterm-intake-server 同一份核心，所以間隔下限、NeedsLogin 暫停、同資料夾不重入等行為相同）。
//! 這裡只提供宿主：intake 資料庫、系統鑰匙圈（refresh token 不寫明文檔）、輸出根目錄
//! `<App data>/AITERM/teams-kb`，以及每 20 秒掃一次的排程（與 server 同節奏）。
//!
//! 與 `crate::teams`（使用者手動把頻道匯出到自己選的資料夾）完全分開：不共用登入、游標或輸出位置。
//! 連到 server 時本機排程暫停，畫面上的操作改走 server（見 `commands.rs` 的 `intake_teams_sync_*`）。
use super::IntakeDb;
use aiterm_intake_core::host::{Notifier, Secrets};
use aiterm_intake_core::teams_sync::{self as ts, AttachRequest, AttachResult, Host, Runtime as SyncRuntime, SyncError};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// 與 server 的 `scheduler::TICK_EVERY` 相同。
pub const TICK_EVERY: Duration = Duration::from_secs(20);

/// 桌面端的同步狀態（App 啟動時建立一份）。
pub struct TeamsSyncState {
    pub rt: Arc<SyncRuntime>,
    pub root: PathBuf,
    pub secrets: Arc<dyn Secrets>,
}

/// 預設輸出根目錄：與 intake.db 同一個 App data 資料夾。
pub fn default_root() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("AITERM").join(ts::ROOT_DIR_NAME)
}

struct Emit<R: Runtime>(AppHandle<R>);

impl<R: Runtime> Notifier for Emit<R> {
    fn changed(&self) {
        let _ = self.0.emit(super::CHANGED_EVENT, ());
    }
}

/// 組出核心要的宿主。
pub fn host<R: Runtime>(app: &AppHandle<R>) -> Result<Host, String> {
    let db = app.try_state::<IntakeDb>().ok_or("intake 未就緒")?;
    let st = app.try_state::<TeamsSyncState>().ok_or("Teams 同步未就緒")?;
    Ok(Host { pool: db.pool.clone(), secrets: st.secrets.clone(), root: st.root.clone(), rt: st.rt.clone(), notifier: Arc::new(Emit(app.clone())) })
}

pub fn err(e: SyncError) -> String {
    e.to_string()
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 排程掃描一次。連到 server 時不跑（本機的收訊與派送在那時都停，這裡比照）。
pub async fn tick_at<R: Runtime>(app: &AppHandle<R>, now: i64) -> usize {
    if super::remote::is_remote(app) {
        return 0;
    }
    match host(app) {
        Ok(h) => ts::tick(&h, now).await,
        Err(_) => 0,
    }
}

/// 把來源的輸出資料夾加進本機專案的參考資料夾。專案要是目前開啟中的看板專案。
pub async fn attach<R: Runtime>(app: &AppHandle<R>, source_id: &str, req: &AttachRequest) -> Result<AttachResult, String> {
    if !super::open_projects(app).iter().any(|(id, _)| *id == req.project_id) {
        return Err("找不到這個專案".into());
    }
    ts::attach_to_project(&host(app)?, source_id, req).await.map_err(err)
}

/// App 啟動時呼叫：建立狀態（refresh token 存系統鑰匙圈）並開始排程。
pub fn install<R: Runtime>(app: &AppHandle<R>) {
    let Some(store) = app.try_state::<Arc<crate::secret::SecretStore>>() else {
        log::warn!("Teams 同步：密鑰庫未就緒，不啟動排程");
        return;
    };
    let secrets: Arc<dyn Secrets> = Arc::new(super::teams::Keyring(store.inner().clone()));
    app.manage(TeamsSyncState { rt: Arc::new(SyncRuntime::default()), root: default_root(), secrets });
    let h = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(TICK_EVERY).await;
            // 每輪另開工作：長的同步不擋下一輪（同資料夾不重入由核心保證）。
            let h2 = h.clone();
            tauri::async_runtime::spawn(async move {
                tick_at(&h2, now()).await;
                // LINE 群組匯出共用這個節奏（到點才真的跑）。
                super::line_export::tick_at(&h2, now()).await;
                super::qa_export::tick_at(&h2, now()).await;
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiterm_intake_core::teams_sync::{LoginState, Source, SyncConfig, REFRESH_TOKEN_SECRET};
    use parking_lot::Mutex;
    use serde_json::json;
    use std::collections::HashMap;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TENANT: &str = "contoso.onmicrosoft.com";
    const CLIENT: &str = "11111111-2222-3333-4444-555555555555";
    const T0: i64 = 1_790_000_000;

    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, String>>);
    impl Secrets for Mem {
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

    struct NoWait;
    #[async_trait::async_trait]
    impl ts::Sleeper for NoWait {
        async fn sleep(&self, _: Duration) {}
    }

    /// 桌面本機模式整條路：設定 → 裝置代碼登入（假登入端點）→ refresh token 進宿主祕密 →
    /// 新增來源 → 桌面排程掃描 → 假 Graph 的頻道寫成 Markdown 到 `<root>/<資料夾>`。
    /// 假端點的形狀照官方文件；真實租用戶行為待實機驗證。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_desktop_host_logs_in_with_a_device_code_and_syncs_a_source_into_its_folder() {
        let ms = MockServer::start().await;
        Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/devicecode")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "device_code": "DEV", "user_code": "ABCD-EFGH", "verification_uri": "https://microsoft.com/devicelogin",
                "expires_in": 900, "interval": 5, "message": "輸入 ABCD-EFGH"
            }))).mount(&ms).await;
        Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token"))).and(body_string_contains("device_code"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT", "refresh_token": "RT", "expires_in": 3600})))
            .mount(&ms).await;
        Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token"))).and(body_string_contains("grant_type=refresh_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT2", "refresh_token": "RT2", "expires_in": 3600})))
            .mount(&ms).await;
        Mock::given(method("GET")).and(path("/teams/team-1/channels/chan-1/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [{
                "id": "100", "createdDateTime": "2026-11-20T10:00:00.000Z", "lastModifiedDateTime": "2026-11-20T10:00:00.000Z",
                "messageType": "message", "subject": null, "deletedDateTime": null, "from": {"user": {"displayName": "王小明"}},
                "body": {"contentType": "html", "content": "<p>部署流程？</p>"}, "attachments": [], "replies": []
            }]}))).mount(&ms).await;

        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        super::super::store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Mem::default());
        let rt = Arc::new(SyncRuntime::default());
        rt.set_login_base(&ms.uri());
        rt.set_graph_base(&ms.uri());
        rt.set_sleeper(Arc::new(NoWait));
        h.manage(TeamsSyncState { rt, root: dir.path().join("teams-kb"), secrets: secrets.clone() });

        let hst = host(&h).unwrap();
        ts::save_config(&hst, SyncConfig { tenant: TENANT.into(), client_id: CLIENT.into(), include_files: false }).await.unwrap();
        let start = ts::start_login(&hst).await.unwrap();
        assert_eq!(start.user_code, "ABCD-EFGH");
        let mut state = LoginState::Pending;
        for _ in 0..200 {
            state = ts::login_status(&hst, now()).await.state;
            if state != LoginState::Pending {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(state, LoginState::SignedIn);
        assert_eq!(secrets.get(REFRESH_TOKEN_SECRET).as_deref(), Some("RT"), "refresh token 進宿主祕密（桌面＝鑰匙圈）");

        let src = ts::upsert_source(&hst, Source { id: String::new(), team_id: "team-1".into(), team_name: "研發".into(), channel_id: "chan-1".into(), channel_name: "一般".into(), folder: "研發FAQ".into(), interval_minutes: 0, enabled: true, include_attachments: false }).await.unwrap();
        assert_eq!(tick_at(&h, T0).await, 1, "桌面排程掃描跑了這個來源");
        let view = ts::status(&hst, T0).await.sources.into_iter().find(|s| s.source.id == src.id).unwrap();
        assert_eq!(view.run.last_result.as_deref(), Some("ok"), "{view:?}");
        assert_eq!(view.next_run_at, Some(T0 + 360 * 60), "預設 6 小時");
        let out = dir.path().join("teams-kb").join("研發FAQ").join("teams").join("研發").join("一般");
        let md: Vec<_> = std::fs::read_dir(&out).unwrap().filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "md")).collect();
        assert_eq!(md.len(), 1, "寫進桌面的輸出根目錄");
        assert!(std::fs::read_to_string(md[0].path()).unwrap().contains("部署流程"));
        assert_eq!(tick_at(&h, T0 + 60).await, 0, "還沒到點不跑");
    }

    /// 加入參考資料夾只接受目前開啟的本機專案；加的是桌面輸出根目錄底下的實際路徑。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attach_only_accepts_an_open_local_project() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        super::super::store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        let dir = tempfile::tempdir().unwrap();
        h.manage(TeamsSyncState { rt: Arc::new(SyncRuntime::default()), root: dir.path().join("teams-kb"), secrets: Arc::new(Mem::default()) });
        let pdir = tempfile::tempdir().unwrap();
        let reg = crate::projects::ProjectRegistry::new();
        let project = reg.create(pdir.path(), "P", "").await.unwrap();
        h.manage(reg);
        let hst = host(&h).unwrap();
        let src = ts::upsert_source(&hst, Source { id: String::new(), team_id: "t".into(), team_name: String::new(), channel_id: "c".into(), channel_name: String::new(), folder: "kb".into(), interval_minutes: 0, enabled: true, include_attachments: false }).await.unwrap();

        let e = attach(&h, &src.id, &AttachRequest { project_id: "no-such".into(), internal: false }).await.unwrap_err();
        assert!(e.contains("專案"), "{e}");
        let r = attach(&h, &src.id, &AttachRequest { project_id: project.id.clone(), internal: true }).await.unwrap();
        assert!(r.added);
        let want = std::fs::canonicalize(dir.path().join("teams-kb").join("kb")).unwrap().to_string_lossy().into_owned();
        assert_eq!(r.path, want);
        let cfg = super::super::config::load(&pool, &project.id).await;
        assert_eq!(cfg.reference_folders.internal, vec![want]);
        assert!(cfg.reference_folders.shared.is_empty());
    }

    /// 連到 server 時本機排程不跑（畫面上的操作走 server）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_local_schedule_pauses_while_connected_to_a_server() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        super::super::store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Mem::default());
        // 萬一真的跑了也不打真的 Microsoft：端點指到沒人聽的埠。
        let rt = Arc::new(SyncRuntime::default());
        rt.set_login_base("http://127.0.0.1:9");
        rt.set_graph_base("http://127.0.0.1:9");
        h.manage(TeamsSyncState { rt, root: dir.path().to_path_buf(), secrets: secrets.clone() });
        h.manage(Arc::new(super::super::remote::RemoteState::default()));
        let saved = super::super::remote::Saved { addr: "127.0.0.1:1".into(), fingerprint: None, name: "甲".into(), role: aiterm_intake_core::api::Role::Admin };
        super::super::remote::install(&h, saved, aiterm_intake_client::api::Api::new("127.0.0.1:1", "tok", None).unwrap()).await;
        assert!(super::super::remote::is_remote(&h));
        let hst = host(&h).unwrap();
        ts::save_config(&hst, SyncConfig { tenant: TENANT.into(), client_id: CLIENT.into(), include_files: false }).await.unwrap();
        secrets.set(REFRESH_TOKEN_SECRET, "RT").unwrap();
        ts::upsert_source(&hst, Source { id: String::new(), team_id: "t".into(), team_name: String::new(), channel_id: "c".into(), channel_name: String::new(), folder: "kb".into(), interval_minutes: 0, enabled: true, include_attachments: false }).await.unwrap();
        assert_eq!(tick_at(&h, T0).await, 0);
        assert!(!dir.path().join("kb").exists(), "沒有動到輸出資料夾");
    }
}
