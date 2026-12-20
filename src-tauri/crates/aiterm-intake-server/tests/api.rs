//! 資料端點的端到端測試：真的 TLS、真的配對、用 Client 呼叫。
use aiterm_intake_client::ClientError;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::config::{Config, Handling};
use aiterm_intake_core::ops::{ConfigView, SenderDto};
use aiterm_intake_core::rules::Level;
use aiterm_intake_core::store::{self, IntakeItem, NewItem};
use aiterm_intake_server::testkit::TestServer;
use reqwest::Method;
use serde_json::json;
use std::time::Duration;

async fn add_item(srv: &TestServer, pid: &str, source: &str, sender: &str, subject: &str, status: &str) -> IntakeItem {
    store::insert_item(
        &srv.state().pools.intake,
        NewItem { project_id: pid, id: None, source, sender, level: Level::External, subject, body: "內容", message_id: &uuid::Uuid::new_v4().to_string(), status },
    )
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn members_can_read_but_only_admins_can_change_settings() {
    let srv = TestServer::start().await;
    let pid = srv.project("範例專案").await;
    let member = srv.paired("小明", Role::Member).await;
    let admin = srv.paired("小華", Role::Admin).await;
    let path = format!("/v1/projects/{pid}/config");
    let cfg = Config { tag: "[ABC]".into(), ..Config::default() };
    let body = json!({ "config": cfg, "telegram_default": false });
    assert_eq!(member.request(Method::PUT, &path, Some(body.clone())).await.unwrap_err(), ClientError::Forbidden);
    admin.request(Method::PUT, &path, Some(body)).await.unwrap();
    let seen: ConfigView = member.get(&path).await.unwrap();
    assert_eq!(seen.config.tag, "[ABC]", "成員看得到管理員存的設定");
    assert!(seen.saved);
}

#[tokio::test]
async fn every_config_field_survives_a_round_trip() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let admin = srv.paired("小華", Role::Admin).await;
    let path = format!("/v1/projects/{pid}/config");
    // 守門：沒有任何欄位被 serde 跳過（新增欄位時會自動納入）。
    let default_keys: Vec<String> = serde_json::to_value(Config::default()).unwrap().as_object().unwrap().keys().cloned().collect();
    let got: serde_json::Value = admin.get(&path).await.unwrap();
    for k in &default_keys {
        assert!(got["config"].get(k).is_some(), "設定欄位 {k} 沒有出現在 API 回應裡");
    }
    let mut cfg = Config { enabled: true, tag: "[T]".into(), line_enabled: true, line_test_mode: true, line_auto_open: false, line_port: 9191, line_retention_days: 3, ..Config::default() };
    cfg.reference_folders.shared = vec!["/data/faq".into()];
    cfg.reference_folders.internal = vec!["/data/internal".into()];
    cfg.channel_handling.line = Handling::Edit;
    admin.request(Method::PUT, &path, Some(json!({ "config": cfg.clone(), "telegram_default": false }))).await.unwrap();
    let back: ConfigView = admin.get(&path).await.unwrap();
    assert_eq!(serde_json::to_value(&back.config).unwrap(), serde_json::to_value(&cfg).unwrap());
}

#[tokio::test]
async fn secrets_are_write_only_and_never_appear_in_any_response() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let admin = srv.paired("小華", Role::Admin).await;
    let member = srv.paired("小明", Role::Member).await;
    assert_eq!(member.request(Method::PUT, "/v1/secrets/line_channel_secret", Some(json!({"value":"x"}))).await.unwrap_err(), ClientError::Forbidden);
    assert!(admin.request(Method::PUT, "/v1/secrets/whatever", Some(json!({"value":"x"}))).await.is_err(), "只能設定白名單裡的祕密");
    for id in ["line_channel_secret", "line_channel_access_token", "ai_api_key"] {
        admin.request(Method::PUT, &format!("/v1/secrets/{id}"), Some(json!({"value":"SECRET-XYZ-123"}))).await.unwrap();
    }
    let mut all = String::new();
    for p in ["/v1/status", "/v1/ai", &format!("/v1/projects/{pid}/config"), "/v1/projects", "/v1/audit", &format!("/v1/projects/{pid}/senders")] {
        all += &admin.request(Method::GET, p, None).await.unwrap().to_string();
    }
    assert!(!all.contains("SECRET-XYZ-123"), "祕密外洩：{all}");
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!((status["has_line_secret"].as_bool(), status["has_line_token"].as_bool()), (Some(true), Some(true)));
    admin.request(Method::DELETE, "/v1/secrets/line_channel_secret", None).await.unwrap();
    let status: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!(status["has_line_secret"].as_bool(), Some(false));
}

#[tokio::test]
async fn items_are_listed_actioned_and_scoped_to_their_project() {
    let srv = TestServer::start().await;
    let (a, b) = (srv.project("甲").await, srv.project("乙").await);
    let member = srv.paired("小明", Role::Member).await;
    let item = add_item(&srv, &a, "line", "line:u0123456789abcdef0123456789abcdef", "電腦壞了", store::PENDING).await;
    let other = add_item(&srv, &b, "line", "line:u0123456789abcdef0123456789abcdee", "別的專案", store::PENDING).await;

    let list: Vec<IntakeItem> = member.get(&format!("/v1/projects/{a}/items")).await.unwrap();
    assert_eq!(list.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec![item.id.as_str()], "只看得到自己專案的題目");
    let list_b: Vec<IntakeItem> = member.get(&format!("/v1/projects/{b}/items")).await.unwrap();
    assert_eq!(list_b.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec![other.id.as_str()]);
    // 分頁：只取最新幾筆，總數另外問。
    let newer = add_item(&srv, &a, "line", "line:u0123456789abcdef0123456789abcdef", "印表機也壞了", store::DONE).await;
    let page: Vec<IntakeItem> = member.get(&format!("/v1/projects/{a}/items?limit=1")).await.unwrap();
    assert_eq!(page.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec![newer.id.as_str()], "最新的一筆");
    let total: serde_json::Value = member.get(&format!("/v1/projects/{a}/items/count")).await.unwrap();
    assert_eq!(total, json!({"total": 2}));
    let pending: serde_json::Value = member.get(&format!("/v1/projects/{a}/items/count?status=pending")).await.unwrap();
    assert_eq!(pending, json!({"total": 1}));
    // 分頁的清單只帶摘要；點開讀單題才有完整內容。不帶 limit（舊版 Client）照舊給完整的。
    let long = "很長的內文".repeat(200);
    sqlx::query("UPDATE intake_items SET body = ? WHERE id = ?").bind(&long).bind(&newer.id).execute(&srv.state().pools.intake).await.unwrap();
    let page: Vec<IntakeItem> = member.get(&format!("/v1/projects/{a}/items?limit=1")).await.unwrap();
    assert!(page[0].body.ends_with('…') && page[0].body.chars().count() == store::SUMMARY_CHARS + 1, "清單是摘要");
    let full: IntakeItem = member.get(&format!("/v1/items/{}", newer.id)).await.unwrap();
    assert_eq!(full.body, long);
    let old_client: Vec<IntakeItem> = member.get(&format!("/v1/projects/{a}/items")).await.unwrap();
    assert_eq!(old_client.iter().find(|i| i.id == newer.id).unwrap().body, long, "舊版 Client 拿到完整內容");
    // 不存在的題目一律 404。
    let wrong = member.request(Method::POST, "/v1/items/no-such-item/approve", None).await;
    assert_eq!(wrong.unwrap_err(), ClientError::Server("not found".into()));

    member.request(Method::POST, &format!("/v1/items/{}/approve", item.id), None).await.unwrap();
    let after: IntakeItem = member.get(&format!("/v1/items/{}", item.id)).await.unwrap();
    assert_ne!(after.status, store::PENDING, "核准後不再是待核准");

    let audit: Vec<serde_json::Value> = srv.paired("管理", Role::Admin).await.get("/v1/audit").await.unwrap();
    assert!(audit.iter().any(|e| e["action"] == "item.approve" && e["member"] == "小明" && e["target"] == item.id.as_str()), "{audit:?}");
}

#[tokio::test]
async fn replying_to_a_line_item_pushes_plain_text_and_marks_it_sent() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v2/bot/message/push")).and(header("authorization", "Bearer TOKEN")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).expect(1).mount(&line).await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    // 預設會先等免費 reply token 十分鐘；這個測試驗的是「不等待」時的舊行為（立刻 push）。
    let mut g = aiterm_intake_core::config::load_global(&srv.state().pools.intake).await;
    g.line_push_after_secs = 0;
    aiterm_intake_core::config::save_global(&srv.state().pools.intake, &g).await.unwrap();
    let pid = srv.project("甲").await;
    let admin = srv.paired("小華", Role::Admin).await;
    admin.request(Method::PUT, "/v1/secrets/line_channel_access_token", Some(json!({"value":"TOKEN"}))).await.unwrap();
    let item = add_item(&srv, &pid, "line", "line:u0123456789abcdef0123456789abcdef", "問題", store::DRAFT).await;
    // 還沒有草稿：不能寄。
    assert!(admin.request(Method::POST, &format!("/v1/items/{}/reply", item.id), None).await.is_err());
    admin.request(Method::PUT, &format!("/v1/items/{}/draft", item.id), Some(json!({"draft":"請按 **確定**"}))).await.unwrap();
    admin.request(Method::POST, &format!("/v1/items/{}/reply", item.id), None).await.unwrap();
    let sent = &line.received_requests().await.unwrap()[0];
    let body: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(body["messages"][0]["text"], "請按 確定", "Markdown 已轉成純文字");
    let after: IntakeItem = admin.get(&format!("/v1/items/{}", item.id)).await.unwrap();
    assert_eq!(after.status, store::DONE);
}

#[tokio::test]
async fn a_websocket_client_hears_about_changes_and_is_cut_off_when_revoked() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let member = srv.paired("小明", Role::Member).await;
    let admin = srv.paired("小華", Role::Admin).await;
    let mut ws = member.events().await.expect("連上");
    let first = tokio::time::timeout(Duration::from_secs(3), ws.next()).await.unwrap().expect("連上先收到目前 seq");
    assert_eq!(first.r#type, "changed");
    admin.request(Method::POST, "/v1/projects", Some(json!({"name":"新專案"}))).await.unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), ws.next()).await.unwrap().expect("資料變動有推播");
    assert!(ev.seq > first.seq);
    let _ = pid;
    // 撤銷成員：連線在幾秒內被關掉，之後的請求也 401。
    aiterm_intake_server::members::revoke(&srv.state().pools.server, "小明", aiterm_intake_server::db::now()).await.unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(6), async { while ws.next().await.is_some() {} }).await;
    assert!(closed.is_ok(), "撤銷後 WebSocket 應該被關閉");
    assert_eq!(member.request(Method::GET, "/v1/me", None).await.unwrap_err(), ClientError::Revoked);
}

#[tokio::test]
async fn every_connection_hears_about_a_revocation_from_one_shared_watch() {
    let srv = TestServer::start().await;
    let _member = srv.paired("小明", Role::Member).await;
    let mut a = aiterm_intake_server::members::revocations(&srv.state());
    let mut b = aiterm_intake_server::members::revocations(&srv.state());
    // 沒人被撤銷就不通知，連線不必去查資料庫。
    assert!(tokio::time::timeout(Duration::from_millis(2500), a.changed()).await.is_err(), "沒有撤銷不該通知");
    // 撤銷可能來自另一個行程（命令列），所以直接改資料庫。
    aiterm_intake_server::members::revoke(&srv.state().pools.server, "小明", aiterm_intake_server::db::now()).await.unwrap();
    for rx in [&mut a, &mut b] {
        assert!(tokio::time::timeout(Duration::from_secs(4), rx.changed()).await.is_ok(), "撤銷後每條連線都要收到通知");
    }
}

#[tokio::test]
async fn a_client_refuses_a_server_whose_certificate_changed() {
    let srv = TestServer::start().await;
    let code = srv.invite("小明", Role::Member).await;
    let p = aiterm_intake_client::pair::pair(&srv.addr(), &code).await.unwrap();
    let api = aiterm_intake_client::api::Api::new(&srv.addr(), &p.token, Some("00".repeat(32))).unwrap();
    assert_eq!(api.request(Method::GET, "/v1/me", None).await.unwrap_err(), ClientError::FingerprintChanged);
}

#[tokio::test]
async fn the_version_handshake_accepts_this_protocol() {
    let srv = TestServer::start().await;
    let m = srv.paired("小明", Role::Member).await;
    let hello = m.check_version().await.unwrap();
    assert_eq!(hello.protocol, aiterm_intake_core::api::PROTOCOL);
}

#[tokio::test]
async fn senders_labels_and_project_management_round_trip() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let created: serde_json::Value = admin.typed(Method::POST, "/v1/projects", Some(json!({"name":"範例科技","work_dir":""}))).await.unwrap();
    let pid = created["id"].as_str().unwrap().to_string();
    let s = SenderDto { address: "line:c0123456789abcdef0123456789abcdef".into(), level: Level::External, skip_auth: false, label: "客服群".into() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/senders"), Some(serde_json::to_value(&s).unwrap())).await.unwrap();
    let list: Vec<SenderDto> = admin.get(&format!("/v1/projects/{pid}/senders")).await.unwrap();
    assert_eq!(list, vec![s.clone()]);
    let del: bool = admin.typed(Method::DELETE, &format!("/v1/projects/{pid}/senders"), Some(json!({"address": s.address}))).await.unwrap();
    assert!(del);
    admin.request(Method::PUT, &format!("/v1/projects/{pid}"), Some(json!({"name":"改名","work_dir":"/srv/x"}))).await.unwrap();
    let projects: Vec<serde_json::Value> = admin.get("/v1/projects").await.unwrap();
    assert_eq!((projects[0]["name"].as_str(), projects[0]["work_dir"].as_str()), (Some("改名"), Some("/srv/x")));
    admin.request(Method::DELETE, &format!("/v1/projects/{pid}"), None).await.unwrap();
    assert_eq!(admin.get::<Vec<serde_json::Value>>("/v1/projects").await.unwrap().len(), 0);
}

#[tokio::test]
async fn retention_days_are_readable_by_everyone_and_changeable_by_admins_only() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let member = srv.paired("小明", Role::Member).await;
    assert_eq!(member.get::<serde_json::Value>("/v1/retention").await.unwrap(), json!({"audit_days": 365, "system_days": 30}), "預設值");
    let body = json!({"audit_days": 90, "system_days": 0});
    assert_eq!(member.request(Method::PUT, "/v1/retention", Some(body.clone())).await.unwrap_err(), ClientError::Forbidden);
    assert_eq!(admin.request(Method::PUT, "/v1/retention", Some(body)).await.unwrap(), json!({"audit_days": 90, "system_days": 0}));
    assert_eq!(member.get::<serde_json::Value>("/v1/retention").await.unwrap(), json!({"audit_days": 90, "system_days": 0}));
    assert!(admin.request(Method::PUT, "/v1/retention", Some(json!({"audit_days": -1, "system_days": 30}))).await.is_err(), "負數不接受");
    assert!(admin.request(Method::PUT, "/v1/retention", Some(json!({"audit_days": 40000, "system_days": 30}))).await.is_err(), "超過上限不接受");
    let audit: Vec<serde_json::Value> = admin.get("/v1/audit").await.unwrap();
    assert!(audit.iter().any(|e| e["action"] == "settings.retention" && e["member"] == "小華"), "改設定要留紀錄");
}

#[tokio::test]
async fn ai_settings_are_admin_only_and_report_whether_ai_is_usable() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let member = srv.paired("小明", Role::Member).await;
    let body = json!({"provider":"openai","model":"gpt-x","base_url":""});
    assert_eq!(member.request(Method::PUT, "/v1/ai", Some(body.clone())).await.unwrap_err(), ClientError::Forbidden);
    admin.request(Method::PUT, "/v1/ai", Some(body)).await.unwrap();
    assert_eq!(member.get::<serde_json::Value>("/v1/ai").await.unwrap()["configured"], false, "有供應商但沒金鑰仍是未設定");
    admin.request(Method::PUT, "/v1/secrets/ai_api_key", Some(json!({"value":"K"}))).await.unwrap();
    assert_eq!(member.get::<serde_json::Value>("/v1/ai").await.unwrap()["configured"], true);
    assert_eq!(member.get::<serde_json::Value>("/v1/status").await.unwrap()["ai_configured"], true);
    assert!(admin.request(Method::PUT, "/v1/ai", Some(json!({"provider":"banana","model":"m"}))).await.is_err());
}

#[tokio::test]
async fn no_data_endpoint_answers_without_a_token() {
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let verifier = aiterm_intake_client::pin::PinVerifier::new(None);
    let http = reqwest::Client::builder().use_preconfigured_tls(aiterm_intake_client::pin::client_config(verifier)).build().unwrap();
    let base = format!("https://{}", srv.addr());
    let routes = [
        ("GET", "/v1/me".to_string()),
        ("GET", "/v1/status".into()),
        ("GET", "/v1/audit".into()),
        ("GET", "/v1/ai".into()),
        ("PUT", "/v1/ai".into()),
        ("PUT", "/v1/secrets/ai_api_key".into()),
        ("GET", "/v1/projects".into()),
        ("POST", "/v1/projects".into()),
        ("GET", format!("/v1/projects/{pid}/config")),
        ("PUT", format!("/v1/projects/{pid}/config")),
        ("GET", format!("/v1/projects/{pid}/senders")),
        ("GET", format!("/v1/projects/{pid}/items")),
        ("GET", format!("/v1/projects/{pid}/items/count")),
        ("GET", "/v1/retention".into()),
        ("PUT", "/v1/retention".into()),
        ("GET", "/v1/items/x".to_string()),
        ("POST", "/v1/items/x/approve".to_string()),
        ("POST", "/v1/items/x/reply".to_string()),
        ("POST", "/v1/items/x/claim".to_string()),
        ("GET", "/v1/line/unknown".into()),
        ("GET", "/v1/events".into()),
    ];
    for (m, p) in routes {
        let res = http.request(m.parse().unwrap(), format!("{base}{p}")).json(&json!({})).send().await.unwrap();
        assert_eq!(res.status(), 401, "{m} {p} 沒有 token 也回應了");
    }
}

#[tokio::test]
async fn attachments_are_read_by_id_only_from_the_servers_attachment_folder() {
    use aiterm_intake_core::attach::{save_all, Raw};
    let srv = TestServer::start().await;
    let pid = srv.project("甲").await;
    let m = srv.paired("小明", Role::Member).await;
    let item = add_item(&srv, &pid, "line", "line:u0123456789abcdef0123456789abcdef", "附檔", store::PENDING).await;
    let root = srv.dir.path().join("attachments");
    let (saved, _) = save_all(&root, &item.id, vec![Raw { name: "err.log".into(), bytes: "ERROR boom\n".as_bytes().to_vec() }]);
    store::add_attachment(&srv.state().pools.intake, &item.id, &saved[0]).await.unwrap();

    let rows: Vec<store::AttachmentRow> = m.get(&format!("/v1/items/{}/attachments", item.id)).await.unwrap();
    assert_eq!(rows.len(), 1);
    let text: String = m.get(&format!("/v1/attachments/{}/text", rows[0].id)).await.unwrap();
    assert_eq!(text, "ERROR boom\n");
    assert_eq!(m.request(Method::GET, "/v1/attachments/nope/text", None).await.unwrap_err(), ClientError::Server("not found".into()));

    // 資料庫被竄改、指到目錄外的檔案：不能讀。
    let outside = srv.dir.path().join("secrets.key");
    sqlx::query("UPDATE intake_attachments SET path = ? WHERE id = ?").bind(outside.to_string_lossy().as_ref()).bind(&rows[0].id).execute(&srv.state().pools.intake).await.unwrap();
    assert!(m.request(Method::GET, &format!("/v1/attachments/{}/text", rows[0].id), None).await.is_err(), "目錄外的檔案不能讀");
}

#[tokio::test]
async fn a_self_signed_server_gets_its_fingerprint_pinned() {
    let srv = TestServer::start().await;
    let fp = srv.state().fingerprint.clone();
    assert_eq!(aiterm_intake_client::api::decide_pin(&srv.addr(), &fp).await, Some(fp), "自簽憑證過不了一般驗證，所以要釘指紋");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ai_models_and_connection_test_work_on_unsaved_values_and_only_for_admins() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let up = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v1/models")).and(header("authorization", "Bearer typed-key")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data":[{"id":"m2"},{"id":"m1"}]}))).mount(&up).await;
    Mock::given(method("POST")).and(path("/v1/chat/completions")).and(header("authorization", "Bearer saved-key")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"choices":[{"message":{"content":"OK"}}]}))).mount(&up).await;
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let member = srv.paired("小明", Role::Member).await;
    let probe = |key: &str| serde_json::json!({"provider": "openai", "model": "m1", "base_url": up.uri(), "api_key": key});

    let models: Vec<String> = admin.typed(Method::POST, "/v1/ai/models", Some(probe("typed-key"))).await.unwrap();
    assert_eq!(models, vec!["m1", "m2"], "畫面上剛輸入、還沒儲存的金鑰也能拿來列模型");
    assert!(admin.request(Method::POST, "/v1/ai/models", Some(probe("wrong"))).await.is_err(), "金鑰錯誤要回錯誤");

    admin.request(Method::PUT, "/v1/secrets/ai_api_key", Some(serde_json::json!({"value": "saved-key"}))).await.unwrap();
    let r: serde_json::Value = admin.typed(Method::POST, "/v1/ai/test", Some(probe(""))).await.unwrap();
    assert_eq!((r["ok"].as_bool(), r["message"].as_str()), (Some(true), Some("OK")), "金鑰留空就用已存的");
    let bad: serde_json::Value = admin.typed(Method::POST, "/v1/ai/test", Some(probe("nope"))).await.unwrap();
    assert_eq!(bad["ok"], false);

    assert!(member.request(Method::POST, "/v1/ai/test", Some(probe(""))).await.is_err());
    assert!(member.request(Method::POST, "/v1/ai/models", Some(probe(""))).await.is_err());
    let view: serde_json::Value = admin.get("/v1/ai").await.unwrap();
    assert!(view["health"].is_object());
}

// ───────── LINE 頻道管理 API 與頻道憑證 ─────────

#[tokio::test]
async fn channel_credentials_are_settable_only_for_existing_valid_channels() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    // 頻道不存在 → 拒絕
    assert!(admin.request(Method::PUT, "/v1/secrets/line_channel_secret:acme", Some(json!({"value":"x"}))).await.is_err());
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id":"acme","name":"A"}))).await.unwrap();
    for id in ["line_channel_secret:acme", "line_channel_access_token:acme", "line_channel_secret", "line_channel_access_token"] {
        admin.request(Method::PUT, &format!("/v1/secrets/{id}"), Some(json!({"value":"V"}))).await.unwrap();
    }
    admin.request(Method::DELETE, "/v1/secrets/line_channel_secret:acme", None).await.unwrap();
    // 不合法或不存在的頻道 id、其他前綴一律拒絕
    for id in ["line_channel_secret:ghost", "line_channel_secret:", "line_channel_secret:Acme", "line_channel_secret:default", "line_channel_secret:a/b", "line_channel_secret:..", "line_channel_access_token:ghost", "line_channel_secretx:acme", "ai_api_key:acme", "whatever:acme", "smtp_password:acme"] {
        assert!(admin.request(Method::PUT, &format!("/v1/secrets/{id}"), Some(json!({"value":"V"}))).await.is_err(), "{id} 應被拒絕");
        assert!(admin.request(Method::DELETE, &format!("/v1/secrets/{id}"), None).await.is_err(), "{id} 清除也應被拒絕");
    }
    assert!(admin.request(Method::PUT, "/v1/secrets/whatever", Some(json!({"value":"x"}))).await.is_err());
}

#[tokio::test]
async fn channel_management_endpoints_are_admin_only() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let member = srv.paired("小明", Role::Member).await;
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id":"acme","name":"A"}))).await.unwrap();
    for (m, p, b) in [
        (Method::GET, "/v1/line/channels", None),
        (Method::POST, "/v1/line/channels", Some(json!({"id":"b2","name":"B"}))),
        (Method::PATCH, "/v1/line/channels/acme", Some(json!({"name":"X"}))),
        (Method::DELETE, "/v1/line/channels/acme", None),
        (Method::POST, "/v1/line/channels/acme/test", None),
    ] {
        assert_eq!(member.request(m.clone(), p, b).await.unwrap_err(), ClientError::Forbidden, "{m} {p}");
    }
    // 沒被動到
    let list: Vec<serde_json::Value> = admin.get("/v1/line/channels").await.unwrap();
    assert_eq!(list.len(), 2);
}

#[tokio::test]
async fn channels_can_be_added_renamed_disabled_and_deleted() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let list: Vec<serde_json::Value> = admin.get("/v1/line/channels").await.unwrap();
    assert_eq!((list.len(), list[0]["id"].as_str(), list[0]["path"].as_str()), (1, Some("default"), Some("/line/webhook")));
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id":"acme","name":"ACME"}))).await.unwrap();
    admin.request(Method::PATCH, "/v1/line/channels/acme", Some(json!({"name":"ACME 客服"}))).await.unwrap();
    admin.request(Method::PATCH, "/v1/line/channels/acme", Some(json!({"enabled": false}))).await.unwrap();
    let list: Vec<serde_json::Value> = admin.get("/v1/line/channels").await.unwrap();
    assert_eq!((list[1]["name"].as_str(), list[1]["enabled"].as_bool(), list[1]["path"].as_str()), (Some("ACME 客服"), Some(false), Some("/line/webhook/acme")));
    // 重複、保留字、不合法 id → 400
    for id in ["acme", "default", "Bad/Id", "", "a b"] {
        let e = admin.request(Method::POST, "/v1/line/channels", Some(json!({"id": id, "name":"x"}))).await.unwrap_err();
        assert!(matches!(e, ClientError::Server(_)), "{id}: {e:?}");
    }
    assert!(admin.request(Method::PATCH, "/v1/line/channels/ghost", Some(json!({"name":"x"}))).await.is_err());
    assert!(admin.request(Method::DELETE, "/v1/line/channels/default", None).await.is_err(), "default 不可刪");
    admin.request(Method::DELETE, "/v1/line/channels/acme", None).await.unwrap();
    let list: Vec<serde_json::Value> = admin.get("/v1/line/channels").await.unwrap();
    assert_eq!(list.len(), 1);
}

#[tokio::test]
async fn deleting_a_channel_in_use_is_refused_with_409_naming_the_projects() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("專案甲").await;
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id":"acme","name":"A"}))).await.unwrap();
    let cfg = aiterm_intake_core::config::Config { line_channel: "acme".into(), line_enabled: true, ..Default::default() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    // 用原始 HTTP 看狀態碼（client 會把 409 包成 Server(msg)）。
    let code = srv.invite("原始", Role::Admin).await;
    let p = aiterm_intake_client::pair::pair(&srv.addr(), &code).await.unwrap();
    let raw = reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap();
    let url = format!("https://{}/v1/line/channels", srv.addr());
    let r = raw.delete(format!("{url}/acme")).bearer_auth(&p.token).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 409);
    assert!(r.text().await.unwrap().contains("專案甲"));
    let r = raw.post(&url).bearer_auth(&p.token).json(&json!({"id":"Bad/Id","name":"x"})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 400, "不合法 id");
    let e = admin.request(Method::DELETE, "/v1/line/channels/acme", None).await.unwrap_err();
    match e {
        ClientError::Server(m) => assert!(m.contains("專案甲"), "{m}"),
        other => panic!("{other:?}"),
    }
    let list: Vec<serde_json::Value> = admin.get("/v1/line/channels").await.unwrap();
    assert_eq!(list.len(), 2, "沒被刪");
    assert_eq!(list[1]["projects"][0], "專案甲");
    // 選了頻道但沒勾「接收 LINE 問題」：不算接這個頻道，改列在 projects_off（刪頻道仍要擋，因為設定還指著它）。
    let off = aiterm_intake_core::config::Config { line_channel: "acme".into(), line_enabled: false, ..Default::default() };
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": off, "telegram_default": false}))).await.unwrap();
    let list: Vec<serde_json::Value> = admin.get("/v1/line/channels").await.unwrap();
    assert_eq!((list[1]["projects"].as_array().map(|a| a.len()), list[1]["projects_off"][0].as_str()), (Some(0), Some("專案甲")));
    let cfg = aiterm_intake_core::config::Config::default();
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    admin.request(Method::DELETE, "/v1/line/channels/acme", None).await.unwrap();
}

#[tokio::test]
async fn channel_test_uses_that_channels_token_and_never_returns_credentials() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let line = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v2/bot/message/quota")).and(header("authorization", "Bearer TOKEN-ACME-XYZ")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"type":"none"}))).expect(1..).mount(&line).await;
    Mock::given(method("GET")).and(path("/v2/bot/message/quota")).and(header("authorization", "Bearer TOKEN-BAD-XYZ")).respond_with(ResponseTemplate::new(401)).expect(1..).mount(&line).await;
    let srv = TestServer::start().await;
    *srv.state().line_api_base.lock() = line.uri();
    let admin = srv.paired("小華", Role::Admin).await;
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id":"acme","name":"A"}))).await.unwrap();
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id":"bad","name":"B"}))).await.unwrap();
    // 沒有 token
    let r = admin.request(Method::POST, "/v1/line/channels/acme/test", None).await.unwrap();
    assert_eq!(r["ok"], false);
    admin.request(Method::PUT, "/v1/secrets/line_channel_access_token:acme", Some(json!({"value":"TOKEN-ACME-XYZ"}))).await.unwrap();
    admin.request(Method::PUT, "/v1/secrets/line_channel_secret:acme", Some(json!({"value":"SECRET-ACME-XYZ"}))).await.unwrap();
    admin.request(Method::PUT, "/v1/secrets/line_channel_access_token:bad", Some(json!({"value":"TOKEN-BAD-XYZ"}))).await.unwrap();
    let ok = admin.request(Method::POST, "/v1/line/channels/acme/test", None).await.unwrap();
    let bad = admin.request(Method::POST, "/v1/line/channels/bad/test", None).await.unwrap();
    assert_eq!(ok["ok"], true);
    assert_eq!((bad["ok"].as_bool(), bad["message"].as_str()), (Some(false), Some("token 無效")));
    assert!(admin.request(Method::POST, "/v1/line/channels/ghost/test", None).await.is_err());
    let all = format!("{ok}{bad}");
    assert!(!all.contains("XYZ"), "{all}");
    // 管理 API 與狀態都不含憑證
    let mut text = String::new();
    for p in ["/v1/line/channels", "/v1/status"] {
        text += &admin.request(Method::GET, p, None).await.unwrap().to_string();
    }
    assert!(!text.contains("XYZ"), "{text}");
    let list: Vec<serde_json::Value> = admin.get("/v1/line/channels").await.unwrap();
    assert_eq!((list[1]["has_secret"].as_bool(), list[1]["has_token"].as_bool()), (Some(true), Some(true)));
}

#[tokio::test]
async fn status_keeps_the_legacy_default_fields_and_adds_every_channel() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    admin.request(Method::POST, "/v1/line/channels", Some(json!({"id":"acme","name":"A"}))).await.unwrap();
    admin.request(Method::PUT, "/v1/secrets/line_channel_secret", Some(json!({"value":"S1"}))).await.unwrap();
    let st: serde_json::Value = admin.get("/v1/status").await.unwrap();
    assert_eq!((st["has_line_secret"].as_bool(), st["has_line_token"].as_bool()), (Some(true), Some(false)));
    assert!(st["usage"].is_object() && st["outbox"].is_array(), "舊欄位仍在");
    let ch = st["line_channels"].as_array().unwrap();
    assert_eq!(ch.len(), 2);
    assert_eq!((ch[0]["id"].as_str(), ch[0]["has_secret"].as_bool(), ch[1]["id"].as_str(), ch[1]["has_secret"].as_bool()), (Some("default"), Some(true), Some("acme"), Some(false)));
}
