//! Server 的 Teams 機器人端到端測試：憑證與設定走 API、webhook 走真的 HTTP（與 LINE 同一埠）、
//! 驗章用測試金鑰、出站打假的登入端點與假的 Connector（wiremock）。真實 Teams 的行為未驗證。
use aiterm_intake_core::api::Role;
use aiterm_intake_core::config::Config;
use aiterm_intake_core::store::IntakeItem;
use aiterm_intake_core::teams_auth::testkit::{jwk, sign, KEY_A, KEY_B};
use aiterm_intake_core::teams_auth::{StaticKeys, DEFAULT_ISSUER};
use aiterm_intake_core::teams_server::{Credentials, TeamsStatus};
use aiterm_intake_server::testkit::TestServer;
use reqwest::Method;
use serde_json::json;
use std::sync::Arc;
use wiremock::matchers::{body_partial_json, method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

const APP: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const TENANT: &str = "tid-1";
const AAD: &str = "aad-1";
const BOT_SECRET: &str = "BOT-SECRET-do-not-leak";

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn bearer(key: &str, service_url: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    let t = sign(key, &json!({"alg":"RS256","kid":"k"}), &json!({"iss": DEFAULT_ISSUER, "aud": APP, "exp": now + 600, "nbf": now - 5, "serviceurl": service_url}));
    format!("Bearer {t}")
}

fn activity(id: &str, from: &str, service_url: &str) -> String {
    json!({
        "type": "message", "id": id, "serviceUrl": service_url, "channelId": "msteams",
        "from": { "id": "29:x", "name": "王小明", "aadObjectId": from },
        "conversation": { "conversationType": "personal", "id": "a:1xyz", "tenantId": TENANT },
        "recipient": { "id": format!("28:{APP}"), "name": "Bot" },
        "text": "VPN 連不上",
        "channelData": { "tenant": { "id": TENANT } }
    })
    .to_string()
}

async fn post_teams(port: u16, auth: Option<&str>, body: &str) -> u16 {
    // 監聽是設定存下之後非同步起來的：連不上就重試（只重試連線失敗，HTTP 狀態照實回傳）。
    let mut last = None;
    for _ in 0..400 {
        let mut req = reqwest::Client::new().post(format!("http://127.0.0.1:{port}/teams/messages")).header("content-type", "application/json").body(body.to_string());
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        match req.send().await {
            Ok(r) => return r.status().as_u16(),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("連不上 Teams 監聽埠 {port}：{:?}", last);
}

struct Fx {
    srv: TestServer,
    admin: aiterm_intake_client::api::Api,
    pid: String,
    port: u16,
    /// 假的登入端點與 Connector（serviceUrl 指向它）。
    ms: MockServer,
}

/// 起一台設好 Teams 的 server：測試金鑰、假登入端點、憑證、專案接 Teams、白名單有 AAD。
async fn teams_server(level: &str) -> Fx {
    let srv = TestServer::start().await;
    let ms = MockServer::start().await;
    *srv.state().teams_keys.lock() = Arc::new(StaticKeys(vec![jwk(KEY_A, "k")]));
    *srv.state().teams_login_base.lock() = ms.uri();
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("範例科技").await;
    let port = free_port();
    admin.teams_set_credentials(&Credentials { app_id: APP.into(), tenant_id: TENANT.into(), secret: BOT_SECRET.into(), public_url: "https://bot.example.com".into() }).await.unwrap();
    let mut cfg: Config = serde_json::from_value(admin.request(Method::GET, &format!("/v1/projects/{pid}/config"), None).await.unwrap()["config"].clone()).unwrap();
    cfg.teams_enabled = true;
    cfg.line_port = port;
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/senders"), Some(json!({"address": format!("teams:{AAD}"), "level": level, "skip_auth": false, "label": ""}))).await.unwrap();
    Fx { srv, admin, pid, port, ms }
}

async fn wait_items(api: &aiterm_intake_client::api::Api, pid: &str, n: usize) -> Vec<IntakeItem> {
    for _ in 0..200 {
        let v: Vec<IntakeItem> = api.get(&format!("/v1/projects/{pid}/items")).await.unwrap();
        if v.len() >= n {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    api.get(&format!("/v1/projects/{pid}/items")).await.unwrap()
}

#[tokio::test]
async fn a_verified_teams_message_opens_an_item_and_the_status_tells_what_happened() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    let st: TeamsStatus = f.admin.teams_status().await.unwrap();
    assert!(st.listening && st.configured && st.has_secret, "{st:?}");
    assert_eq!((st.endpoint_url.as_str(), st.port, st.app_id.as_str()), ("https://bot.example.com/teams/messages", f.port, APP));

    assert_eq!(post_teams(f.port, None, &activity("m1", AAD, &svc)).await, 401);
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_B, &svc)), &activity("m1", AAD, &svc)).await, 401);
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);

    let member = f.srv.paired("小明", Role::Member).await;
    let items = wait_items(&member, &f.pid, 1).await;
    assert_eq!(items.len(), 1, "成員也看得到");
    assert_eq!((items[0].source.as_str(), items[0].sender.as_str(), items[0].body.as_str()), ("teams", "teams:aad-1", "VPN 連不上"));

    let st: TeamsStatus = member.teams_status().await.unwrap();
    assert!(st.stats.last_inbound_at.is_some());
    assert_eq!(st.stats.reject_count, 2);
    assert!(st.stats.last_reject_reason.is_some());
    let raw = member.request(Method::GET, "/v1/teams/status", None).await.unwrap().to_string();
    assert!(!raw.contains(BOT_SECRET), "狀態不可含 secret");
    // 重送同一則：200、不重複開題
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(wait_items(&member, &f.pid, 1).await.len(), 1);
}

/// LINE 與 Teams 同一個埠：使用者既有的 ngrok 隧道不必改。
#[tokio::test]
async fn line_and_teams_share_one_port() {
    let f = teams_server("internal").await;
    f.admin.request(Method::PUT, "/v1/secrets/line_channel_secret", Some(json!({"value": "s3cret"}))).await.unwrap();
    let mut cfg: Config = serde_json::from_value(f.admin.request(Method::GET, &format!("/v1/projects/{}/config", f.pid), None).await.unwrap()["config"].clone()).unwrap();
    cfg.line_enabled = true;
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/config", f.pid), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    // 監聽是設定存下之後非同步起來的：慢的機器（Linux arm64 CI）上 5 秒都可能還連不上，重試最多 20 秒。
    let mut line = 0;
    for _ in 0..400 {
        if let Ok(r) = reqwest::Client::new().post(format!("http://127.0.0.1:{}/line/webhook", f.port)).body("{}").send().await {
            line = r.status().as_u16();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(line, 401, "LINE 路徑在同一埠（沒簽章被拒）");
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200, "Teams 路徑也在同一埠");
    let status: serde_json::Value = f.admin.get("/v1/status").await.unwrap();
    assert_eq!(status["line_listening"], true);
}

/// 沒有專案接 Teams：監聽不為 Teams 開（Teams 路徑不在）。
#[tokio::test]
async fn without_a_project_using_teams_the_endpoint_is_not_served() {
    let f = teams_server("internal").await;
    let mut cfg: Config = serde_json::from_value(f.admin.request(Method::GET, &format!("/v1/projects/{}/config", f.pid), None).await.unwrap()["config"].clone()).unwrap();
    cfg.teams_enabled = false;
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/config", f.pid), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    assert!(!f.admin.teams_status().await.unwrap().listening);
    let r = reqwest::Client::new().post(format!("http://127.0.0.1:{}/teams/messages", f.port)).body("{}").send().await;
    assert!(r.is_err(), "沒有任何管道時不監聽");
}

async fn draft_from_teams(f: &Fx) -> IntakeItem {
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);
    let it = wait_items(&f.admin, &f.pid, 1).await.remove(0);
    sqlx::query("UPDATE intake_items SET status = 'draft', reply_draft = ? WHERE id = ?").bind("請重開 **VPN**").bind(&it.id).execute(&f.srv.state().pools.intake).await.unwrap();
    it
}

async fn mock_token(ms: &MockServer) {
    Mock::given(method("POST")).and(path(format!("/{TENANT}/oauth2/v2.0/token"))).respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "TOKEN-x", "expires_in": 3600}))).mount(ms).await;
}

#[tokio::test]
async fn sending_a_reply_posts_markdown_to_the_saved_conversation_and_completes_the_item() {
    let f = teams_server("external").await;
    mock_token(&f.ms).await;
    Mock::given(method("POST"))
        .and(path_regex(r"^/v3/conversations/a%3A1xyz/activities$"))
        .and(body_partial_json(json!({"type": "message", "text": "請重開 **VPN**", "textFormat": "markdown"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "r1"})))
        .expect(1)
        .mount(&f.ms)
        .await;
    let it = draft_from_teams(&f).await;
    f.admin.request(Method::POST, &format!("/v1/items/{}/reply", it.id), None).await.unwrap();
    let got: IntakeItem = f.admin.get(&format!("/v1/items/{}", it.id)).await.unwrap();
    assert_eq!(got.status, "done");
    // 不經 LINE 送達階梯
    let outbox: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_outbox").fetch_one(&f.srv.state().pools.intake).await.unwrap();
    let usage: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_usage").fetch_one(&f.srv.state().pools.intake).await.unwrap();
    assert_eq!((outbox, usage), (0, 0), "不進 LINE outbox、不記 LINE 用量");
}

#[tokio::test]
async fn a_blocked_reply_keeps_the_draft_with_the_reason_and_is_sent_once() {
    let f = teams_server("external").await;
    mock_token(&f.ms).await;
    Mock::given(method("POST")).and(path_regex(r"^/v3/conversations/.*/activities$")).respond_with(ResponseTemplate::new(403).set_body_json(json!({"error": {"code": "ConversationBlockedByUser"}}))).expect(1).mount(&f.ms).await;
    let it = draft_from_teams(&f).await;
    let e = f.admin.request(Method::POST, &format!("/v1/items/{}/reply", it.id), None).await.unwrap_err();
    assert!(e.to_string().contains("封鎖"), "{e}");
    let got: IntakeItem = f.admin.get(&format!("/v1/items/{}", it.id)).await.unwrap();
    assert_eq!(got.status, "draft", "可再按寄出重試");
    assert!(got.error.unwrap_or_default().contains("封鎖"));
}

#[tokio::test]
async fn without_a_secret_a_reply_says_teams_is_not_configured() {
    let f = teams_server("external").await;
    let it = draft_from_teams(&f).await;
    f.admin.teams_clear_credentials().await.unwrap();
    let e = f.admin.request(Method::POST, &format!("/v1/items/{}/reply", it.id), None).await.unwrap_err();
    assert!(e.to_string().contains("尚未設定"), "{e}");
    assert!(aiterm_intake_core::host::Secrets::get(f.srv.state().secrets.as_ref(), "teams_bot_secret").is_none(), "secret 已刪");
}

#[tokio::test]
async fn testing_credentials_only_fetches_a_token() {
    let f = teams_server("internal").await;
    mock_token(&f.ms).await;
    let r = f.admin.teams_test().await.unwrap();
    assert!(r.ok, "{r:?}");
    let reqs = f.ms.received_requests().await.unwrap();
    assert!(reqs.iter().all(|r| r.url.path().ends_with("/oauth2/v2.0/token")), "不送任何訊息");
}

#[tokio::test]
async fn strangers_are_listed_for_review_and_only_admins_manage_credentials() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", "stranger-9", &svc)).await, 200);
    let member = f.srv.paired("小明", Role::Member).await;
    let mut unknown = Vec::new();
    for _ in 0..400 {
        unknown = member.teams_unknown().await.unwrap();
        if !unknown.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!((unknown[0].address.as_str(), unknown[0].name.as_str()), ("teams:stranger-9", "王小明"));
    assert!(member.teams_forget_unknown("teams:stranger-9").await.is_err(), "成員不能刪");
    assert!(member.teams_set_credentials(&Credentials { app_id: "x".into(), tenant_id: "y".into(), ..Default::default() }).await.is_err());
    assert!(member.teams_clear_credentials().await.is_err());
    assert!(f.admin.teams_forget_unknown("teams:stranger-9").await.unwrap());
    assert!(member.teams_unknown().await.unwrap().is_empty());
}

/// 陌生人先傳了訊息被擋下；管理員之後把他加進白名單，那則訊息就補開成項目（不必請對方重傳）。
#[tokio::test]
async fn a_stranger_s_earlier_message_opens_an_item_once_an_admin_allows_them() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", "stranger-9", &svc)).await, 200);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let member = f.srv.paired("小明", Role::Member).await;
    assert!(member.get::<Vec<IntakeItem>>(&format!("/v1/projects/{}/items", f.pid)).await.unwrap().is_empty(), "加入之前不開題");
    assert_eq!(member.held_counts().await.unwrap().get("teams:stranger-9"), Some(&1), "成員看得到暫存了幾則（只有數字）");
    assert!(member.request(Method::PUT, &format!("/v1/projects/{}/senders", f.pid), Some(json!({"address": "teams:stranger-9", "level": "external", "skip_auth": false, "label": ""}))).await.is_err(), "成員不能加白名單");
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/senders", f.pid), Some(json!({"address": "teams:stranger-9", "level": "external", "skip_auth": false, "label": ""}))).await.unwrap();
    let items = wait_items(&member, &f.pid, 1).await;
    assert_eq!(items.len(), 1);
    assert_eq!((items[0].sender.as_str(), items[0].source.as_str()), ("teams:stranger-9", "teams"));
    assert!(items[0].body.contains("VPN 連不上") && items[0].body.contains("補收"), "{}", items[0].body);
}

#[tokio::test]
async fn only_admins_can_clear_held_messages_and_ignoring_a_stranger_clears_theirs() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", "stranger-9", &svc)).await, 200);
    for _ in 0..200 {
        if !f.admin.teams_unknown().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let member = f.srv.paired("小明", Role::Member).await;
    assert!(member.held_clear(None).await.is_err(), "成員不能清暫存");
    // 忽略（forget）之後，再加入白名單就不會補開出舊訊息。
    assert!(f.admin.teams_forget_unknown("teams:stranger-9").await.unwrap());
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/senders", f.pid), Some(json!({"address": "teams:stranger-9", "level": "external", "skip_auth": false, "label": ""}))).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(member.get::<Vec<IntakeItem>>(&format!("/v1/projects/{}/items", f.pid)).await.unwrap().is_empty(), "忽略時暫存已清掉，不會補開");
    assert_eq!(f.admin.held_clear(None).await.unwrap(), 0);
}

/// 白名單匯出匯入：只有管理員；預覽不寫入；放寬權限要確認；匯入後新位址之前被暫存的訊息補開。
#[tokio::test]
async fn admins_can_export_and_import_the_allowlist_and_import_re_opens_held_messages() {
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    let member = f.srv.paired("小明", Role::Member).await;
    let pid = &f.pid;
    assert!(member.senders_export(pid, "csv").await.is_err(), "成員不能匯出");
    assert!(member.senders_import_preview(pid, &b64(b"address,level\n"), "merge").await.is_err(), "成員不能預覽匯入");

    let exported = base64::engine::general_purpose::STANDARD.decode(f.admin.senders_export(pid, "csv").await.unwrap()).unwrap();
    assert!(String::from_utf8(exported.clone()).unwrap().contains(&format!("teams:{AAD}")), "匯出含現有白名單");

    // 陌生人先傳一則被暫存；匯入把他加進來。
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", "stranger-9", &svc)).await, 200);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let csv = format!("address,level,label,skip_auth\nteams:{AAD},internal,,false\nteams:stranger-9,external,新同事,false\n");
    let p = f.admin.senders_import_preview(pid, &b64(csv.as_bytes()), "merge").await.unwrap();
    assert_eq!((p["added"].as_array().unwrap().len(), p["unchanged"].as_u64().unwrap()), (1, 1));
    assert!(member.get::<Vec<IntakeItem>>(&format!("/v1/projects/{pid}/items")).await.unwrap().is_empty(), "預覽不寫入也不補開");
    let r = f.admin.senders_import_apply(pid, &b64(csv.as_bytes()), "merge", false).await.unwrap();
    assert_eq!(r["released"].as_u64(), Some(1));
    assert_eq!(wait_items(&member, pid, 1).await.len(), 1);

    // 放寬權限（外部改內部）沒確認時被拒，確認後才寫入。
    let up = format!("address,level,label,skip_auth\nteams:stranger-9,internal,新同事,false\n");
    assert!(f.admin.senders_import_apply(pid, &b64(up.as_bytes()), "merge", false).await.is_err());
    f.admin.senders_import_apply(pid, &b64(up.as_bytes()), "merge", true).await.unwrap();
}

#[tokio::test]
async fn the_install_package_can_be_downloaded_by_members() {
    let f = teams_server("internal").await;
    let member = f.srv.paired("小明", Role::Member).await;
    let zip = member.teams_manifest("客服小幫手", "", "問問題", None).await.unwrap();
    assert_eq!(&zip[..2], b"PK");
    let text = String::from_utf8_lossy(&zip);
    assert!(text.contains(APP) && text.contains("客服小幫手"), "manifest 用設定的 App ID 與名稱（stored zip 可直接看到內容）");
    assert!(!text.contains(BOT_SECRET));
}

#[tokio::test]
async fn a_custom_icon_travels_in_the_body_and_a_bad_one_is_refused_with_the_reason() {
    let f = teams_server("internal").await;
    let member = f.srv.paired("小明", Role::Member).await;
    // 64x64 純綠 PNG（有圖樣的預設圖示 vs 純綠，兩份 zip 必不同）
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 64, 64);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&[0u8, 200, 0, 255].repeat(64 * 64)).unwrap();
    }
    let with_icon = member.teams_manifest("客服小幫手", "", "問問題", Some(&png_bytes)).await.unwrap();
    let without = member.teams_manifest("客服小幫手", "", "問問題", None).await.unwrap();
    assert_eq!(&with_icon[..2], b"PK");
    assert_ne!(with_icon, without, "自訂圖示讓 color.png 不同");
    let err = member.teams_manifest("客服小幫手", "", "問問題", Some(b"not a png")).await.unwrap_err().to_string();
    assert!(err.contains("PNG"), "{err}");
}

#[tokio::test]
async fn a_new_teams_item_tells_connected_clients_so_the_list_refreshes_without_a_manual_reload() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    // 連著的 client 是靠這條 WebSocket 通知才重抓清單；先連上，確認真的收得到。
    let mut stream = f.admin.events().await.unwrap();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await; // 連上先送目前序號
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m9", AAD, &svc)).await, 200);
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next()).await;
    assert!(matches!(got, Ok(Some(_))), "Teams 開了新題，client 要在幾秒內收到變動通知：{got:?}");
    assert_eq!(wait_items(&f.admin, &f.pid, 1).await.len(), 1);
}

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

fn activity_with(id: &str, text: &str, attachments: serde_json::Value, svc: &str) -> String {
    let mut v: serde_json::Value = serde_json::from_str(&activity(id, AAD, svc)).unwrap();
    v["text"] = json!(text);
    v["attachments"] = attachments;
    v.to_string()
}

#[tokio::test]
async fn a_pasted_picture_is_downloaded_with_the_bot_token_and_attached_to_the_item() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    mock_token(&f.ms).await;
    Mock::given(method("GET"))
        .and(path("/v3/attachments/a1/views/original"))
        .and(wiremock::matchers::header("authorization", "Bearer TOKEN-x"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(PNG.to_vec()))
        .expect(1)
        .mount(&f.ms)
        .await;
    let body = activity_with("p1", "", json!([{ "contentType": "image/png", "contentUrl": format!("{svc}/v3/attachments/a1/views/original"), "name": "image.png" }]), &svc);
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &body).await, 200);
    let items = wait_items(&f.admin, &f.pid, 1).await;
    assert_eq!(items.len(), 1, "只有圖片、沒有文字也要開題");
    assert!(items[0].body.contains("請看附件"), "{}", items[0].body);
    let atts = aiterm_intake_core::store::list_attachments(&f.srv.state().pools.intake, &items[0].id).await.unwrap();
    assert_eq!((atts.len(), atts[0].mime.as_str()), (1, "image/png"));
}

#[tokio::test]
async fn a_picture_hosted_anywhere_but_the_bot_framework_host_never_gets_the_bot_token() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    mock_token(&f.ms).await;
    let evil = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_bytes(PNG.to_vec())).expect(0).mount(&evil).await;
    let body = activity_with("p2", "看一下這張", json!([{ "contentType": "image/png", "contentUrl": format!("{}/steal", evil.uri()) }]), &svc);
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &body).await, 200);
    let items = wait_items(&f.admin, &f.pid, 1).await;
    assert_eq!(items.len(), 1);
    assert!(items[0].body.starts_with("看一下這張") && items[0].body.contains("下載失敗"), "題目照開、說明下載失敗：{}", items[0].body);
    assert!(aiterm_intake_core::store::list_attachments(&f.srv.state().pools.intake, &items[0].id).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_stranger_s_attachment_is_never_downloaded() {
    let f = teams_server("internal").await;
    let svc = f.ms.uri();
    mock_token(&f.ms).await;
    Mock::given(method("GET")).and(path("/v3/attachments/s1/views/original")).respond_with(ResponseTemplate::new(200).set_body_bytes(PNG.to_vec())).expect(0).mount(&f.ms).await;
    let stranger = "99999999-4b5a-6978-8796-a5b4c3d2e1f0";
    let mut v: serde_json::Value = serde_json::from_str(&activity_with("s1", "", json!([{ "contentType": "image/png", "contentUrl": format!("{svc}/v3/attachments/s1/views/original") }]), &svc)).unwrap();
    v["from"]["aadObjectId"] = json!(stranger);
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &v.to_string()).await, 200);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(wait_items(&f.admin, &f.pid, 1).await.is_empty(), "不在白名單：不開題");
}
