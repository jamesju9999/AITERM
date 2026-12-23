//! Server 的 Teams 機器人端到端測試：憑證與設定走 API、webhook 走真的 HTTP（與 LINE 同一埠）、
//! 驗章用測試金鑰、出站打假的登入端點與假的 Connector（wiremock）。真實 Teams 的行為未驗證。
use aiterm_intake_core::api::Role;
use aiterm_intake_core::config::Config;
use aiterm_intake_core::store::IntakeItem;
use aiterm_intake_core::teams_auth::testkit::{jwk, sign, KEY_A, KEY_B};
use aiterm_intake_core::teams_auth::{StaticKeys, DEFAULT_ISSUER};
use aiterm_intake_core::teams_server::{Credentials, TeamsStatus};
use aiterm_intake_server::testkit::{free_port, TestServer};
use reqwest::Method;
use serde_json::json;
use std::sync::Arc;
use wiremock::matchers::{body_partial_json, method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

const APP: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const TENANT: &str = "tid-1";
const AAD: &str = "aad-1";
const BOT_SECRET: &str = "BOT-SECRET-do-not-leak";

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
    assert!(member.teams_forget_unknown("teams:stranger-9", None).await.is_err(), "成員不能刪");
    assert!(member.teams_set_credentials(&Credentials { app_id: "x".into(), tenant_id: "y".into(), ..Default::default() }).await.is_err());
    assert!(member.teams_clear_credentials().await.is_err());
    assert!(f.admin.teams_forget_unknown("teams:stranger-9", None).await.unwrap());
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
    assert!(f.admin.teams_forget_unknown("teams:stranger-9", None).await.unwrap());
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

// ───────── 多 Bot（每個專案接自己的 Bot）─────────

const APP2: &str = "aaaa1111-2222-3333-4444-555566667777";
const BOT2_SECRET: &str = "BOT2-SECRET-do-not-leak";

fn bearer_for(app: &str, key: &str, service_url: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    let t = sign(key, &json!({"alg":"RS256","kid":"k"}), &json!({"iss": DEFAULT_ISSUER, "aud": app, "exp": now + 600, "nbf": now - 5, "serviceurl": service_url}));
    format!("Bearer {t}")
}

async fn edit_config(api: &aiterm_intake_client::api::Api, pid: &str, f: impl FnOnce(&mut Config)) -> Result<serde_json::Value, aiterm_intake_client::ClientError> {
    let mut cfg: Config = serde_json::from_value(api.request(Method::GET, &format!("/v1/projects/{pid}/config"), None).await.unwrap()["config"].clone()).unwrap();
    f(&mut cfg);
    api.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await
}

async fn allow(api: &aiterm_intake_client::api::Api, pid: &str, who: &str) {
    api.request(Method::PUT, &format!("/v1/projects/{pid}/senders"), Some(json!({"address": format!("teams:{who}"), "level": "internal", "skip_auth": false, "label": ""}))).await.unwrap();
}

/// P1 接 default（APP）、P2 接 b2（APP2），兩邊白名單都有同一個 AAD。
async fn two_bots() -> (Fx, String) {
    let f = teams_server("internal").await;
    f.admin.teams_bot_add("b2", "第二個 Bot").await.unwrap();
    f.admin.teams_bot_set_credentials("b2", &Credentials { app_id: APP2.into(), tenant_id: TENANT.into(), secret: BOT2_SECRET.into(), public_url: String::new() }).await.unwrap();
    let p2 = f.srv.project("第二專案").await;
    let port = f.port;
    edit_config(&f.admin, &p2, |c| {
        c.teams_enabled = true;
        c.teams_bot = "b2".into();
        c.line_port = port;
    })
    .await
    .unwrap();
    allow(&f.admin, &p2, AAD).await;
    (f, p2)
}

#[tokio::test]
async fn two_bots_on_one_port_each_reach_their_own_project() {
    let (f, p2) = two_bots().await;
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer_for(APP, KEY_A, &svc)), &activity("d1", AAD, &svc)).await, 200);
    assert_eq!(post_teams(f.port, Some(&bearer_for(APP2, KEY_A, &svc)), &activity("b1", AAD, &svc)).await, 200);
    let (i1, i2) = (wait_items(&f.admin, &f.pid, 1).await, wait_items(&f.admin, &p2, 1).await);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (i1, i2) = (wait_items(&f.admin, &f.pid, 1).await.len().max(i1.len()), wait_items(&f.admin, &p2, 1).await.len().max(i2.len()));
    assert_eq!((i1, i2), (1, 1), "各專案各 1 個項目，沒有歧義丟棄");
    assert_eq!(f.admin.teams_status().await.unwrap().ambiguous_dropped, 0);
    // 認不得的 aud：401
    assert_eq!(post_teams(f.port, Some(&bearer_for("ffff0000-0000-0000-0000-000000000000", KEY_A, &svc)), &activity("x1", AAD, &svc)).await, 401);
    // 兩個 Bot 都標示在監聽
    let bots = f.admin.teams_bots().await.unwrap();
    assert!(bots.iter().all(|b| b.listening && b.configured), "{bots:?}");
}

#[tokio::test]
async fn unknown_senders_are_listed_with_their_bot_and_forgotten_per_bot() {
    let (f, _p2) = two_bots().await;
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer_for(APP, KEY_A, &svc)), &activity("u1", "stranger-9", &svc)).await, 200);
    assert_eq!(post_teams(f.port, Some(&bearer_for(APP2, KEY_A, &svc)), &activity("u2", "stranger-9", &svc)).await, 200);
    let mut list = Vec::new();
    for _ in 0..400 {
        list = f.admin.teams_unknown().await.unwrap();
        if list.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let mut bots: Vec<&str> = list.iter().map(|u| u.bot.as_str()).collect();
    bots.sort();
    assert_eq!(bots, vec!["b2", "default"]);
    assert!(f.admin.teams_forget_unknown("teams:stranger-9", Some("b2")).await.unwrap());
    let left = f.admin.teams_unknown().await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].bot, "default", "只忘了 b2 那筆");
    assert!(f.admin.teams_forget_unknown("teams:stranger-9", None).await.unwrap(), "沒帶 bot＝default");
    assert!(f.admin.teams_unknown().await.unwrap().is_empty());
}

#[tokio::test]
async fn bots_api_requires_admin_for_writes_and_never_returns_secrets() {
    let (f, _p2) = two_bots().await;
    let member = f.srv.paired("小明", Role::Member).await;
    let creds = Credentials { app_id: "x".into(), tenant_id: "y".into(), ..Default::default() };
    assert!(member.teams_bot_add("b3", "三").await.is_err());
    assert!(member.teams_bot_rename_enable("b2", Some("改名"), None).await.is_err());
    assert!(member.teams_bot_rename_enable("b2", None, Some(false)).await.is_err());
    // 沒人用的 Bot：若權限擋不住，刪除會成功（用 b2 測會因「使用中」被拒而掩蓋權限問題）。
    f.admin.teams_bot_add("spare", "備用").await.unwrap();
    assert!(member.teams_bot_remove("spare").await.is_err());
    assert!(f.admin.teams_bots().await.unwrap().iter().any(|b| b.id == "spare"), "成員的刪除沒生效");
    assert!(member.teams_bot_set_credentials("b2", &creds).await.is_err());
    assert!(member.teams_bot_clear_credentials("b2").await.is_err());
    assert!(member.teams_bot_test("b2").await.is_err());
    // 成員唯讀：清單、狀態可看，而且不含任何 secret。
    let raw = member.request(Method::GET, "/v1/teams/bots", None).await.unwrap();
    let text = raw.to_string();
    assert!(!text.contains(BOT_SECRET) && !text.contains(BOT2_SECRET), "清單不可含 secret：{text}");
    let b2 = member.teams_bots().await.unwrap().into_iter().find(|b| b.id == "b2").unwrap();
    assert_eq!((b2.has_secret, b2.configured, b2.app_id.as_str(), b2.name.as_str()), (true, true, APP2, "第二個 Bot"));
    assert_eq!(b2.endpoint_url, "https://bot.example.com/teams/messages");
    // 管理員的寫入都進稽核，帶 bot id。
    f.admin.teams_bot_rename_enable("b2", Some("新名字"), None).await.unwrap();
    f.admin.teams_bot_rename_enable("b2", None, Some(false)).await.unwrap();
    f.admin.teams_bot_rename_enable("b2", None, Some(true)).await.unwrap();
    f.admin.teams_bot_rename_enable("b2", None, Some(false)).await.unwrap();
    f.admin.teams_bot_clear_credentials("b2").await.unwrap();
    let audit = f.admin.request(Method::GET, "/v1/audit", None).await.unwrap().to_string();
    for a in ["teams.bot.add", "teams.bot.rename", "teams.bot.enable", "teams.bot.disable", "teams.credentials.set", "teams.credentials.clear"] {
        assert!(audit.contains(a), "稽核缺 {a}：{audit}");
    }
    assert!(audit.contains("b2"));
    let b2 = f.admin.teams_bots().await.unwrap().into_iter().find(|b| b.id == "b2").unwrap();
    assert_eq!((b2.name.as_str(), b2.enabled, b2.has_secret, b2.app_id.as_str()), ("新名字", false, false, ""));
}

#[tokio::test]
async fn the_package_text_is_saved_by_admins_only_and_every_member_sees_it() {
    let (f, _p2) = two_bots().await;
    let member = f.srv.paired("小明", Role::Member).await;
    let text = |bots: Vec<aiterm_intake_core::teams_server::BotStatus>, id: &str| {
        let b = bots.into_iter().find(|b| b.id == id).unwrap();
        (b.pkg_name, b.pkg_desc)
    };
    assert_eq!(text(f.admin.teams_bots().await.unwrap(), "b2"), (String::new(), String::new()), "沒存過是空的");
    // 成員不能存，而且真的沒存進去（只看錯誤碼會被「權限擋不住但存了」掩蓋）。
    assert!(member.teams_bot_set_package("b2", "偷改", "偷改").await.is_err());
    assert_eq!(text(f.admin.teams_bots().await.unwrap(), "b2"), (String::new(), String::new()));
    f.admin.teams_bot_set_package("b2", "乙專案客服", "找我問問題").await.unwrap();
    f.admin.teams_bot_set_package("default", "預設客服", "預設說明").await.unwrap();
    for api in [&f.admin, &member] {
        let bots = api.teams_bots().await.unwrap();
        assert_eq!(text(bots.clone(), "b2"), ("乙專案客服".to_string(), "找我問問題".to_string()));
        assert_eq!(text(bots, "default"), ("預設客服".to_string(), "預設說明".to_string()), "兩個 Bot 各存各的");
    }
    // 超長會被截（全形字以字元數計），空白清掉；不存在的 Bot 回錯。
    f.admin.teams_bot_set_package("b2", &"客".repeat(40), &"說".repeat(100)).await.unwrap();
    let (n, d) = text(f.admin.teams_bots().await.unwrap(), "b2");
    assert_eq!((n.chars().count(), d.chars().count()), (30, 80));
    f.admin.teams_bot_set_package("b2", " ", "").await.unwrap();
    assert_eq!(text(f.admin.teams_bots().await.unwrap(), "b2"), (String::new(), String::new()));
    assert!(f.admin.teams_bot_set_package("nope", "x", "y").await.is_err());
    let audit = f.admin.request(Method::GET, "/v1/audit", None).await.unwrap().to_string();
    assert!(audit.contains("teams.bot.package"), "稽核缺 teams.bot.package：{audit}");
}

#[tokio::test]
async fn deleting_a_bot_in_use_is_refused_with_project_names_and_default_cannot_be_deleted() {
    let (f, p2) = two_bots().await;
    let e = f.admin.teams_bot_remove("b2").await.unwrap_err().to_string();
    assert!(e.contains("第二專案"), "要列出使用中的專案名稱：{e}");
    assert!(f.admin.teams_bots().await.unwrap().iter().any(|b| b.id == "b2"), "沒刪掉");
    let e = f.admin.teams_bot_remove("default").await.unwrap_err().to_string();
    assert!(!e.is_empty());
    assert!(f.admin.teams_bots().await.unwrap().iter().any(|b| b.id == "default"));
    // 專案改接回 default 後就能刪。
    edit_config(&f.admin, &p2, |c| c.teams_bot = String::new()).await.unwrap();
    f.admin.teams_bot_remove("b2").await.unwrap();
    assert!(!f.admin.teams_bots().await.unwrap().iter().any(|b| b.id == "b2"));
}

#[tokio::test]
async fn saving_credentials_reloads_the_listener_without_restart() {
    let srv = TestServer::start().await;
    *srv.state().teams_keys.lock() = Arc::new(StaticKeys(vec![jwk(KEY_A, "k")]));
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("範例科技").await;
    let port = free_port();
    admin.teams_bot_add("b2", "二").await.unwrap();
    edit_config(&admin, &pid, |c| {
        c.teams_enabled = true;
        c.teams_bot = "b2".into();
        c.line_port = port;
    })
    .await
    .unwrap();
    allow(&admin, &pid, AAD).await;
    let svc = "https://smba.example.com";
    // b2 還沒有 App ID：Teams 路徑不在。
    let r = reqwest::Client::new().post(format!("http://127.0.0.1:{port}/teams/messages")).body("{}").send().await;
    assert!(r.is_err(), "沒有可用的 Bot 時不監聽");
    assert!(!admin.teams_bots().await.unwrap().iter().any(|b| b.listening));
    // 存憑證：不重啟，監聽就起來、而且認得這個 Bot 的 aud。
    admin.teams_bot_set_credentials("b2", &Credentials { app_id: APP2.into(), tenant_id: TENANT.into(), secret: BOT2_SECRET.into(), public_url: String::new() }).await.unwrap();
    assert_eq!(post_teams(port, Some(&bearer_for(APP2, KEY_A, svc)), &activity("r1", AAD, svc)).await, 200);
    assert_eq!(wait_items(&admin, &pid, 1).await.len(), 1);
    assert!(admin.teams_bots().await.unwrap().iter().any(|b| b.id == "b2" && b.listening));
    // 停用：不重啟，立刻不收。
    admin.teams_bot_rename_enable("b2", None, Some(false)).await.unwrap();
    for _ in 0..200 {
        if reqwest::Client::new().post(format!("http://127.0.0.1:{port}/teams/messages")).body("{}").send().await.is_err() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("停用 Bot 後監聽應該關掉");
}

#[tokio::test]
async fn the_legacy_credentials_endpoints_still_work_as_default() {
    let f = teams_server("internal").await;
    let bots = f.admin.teams_bots().await.unwrap();
    let d = bots.iter().find(|b| b.id == "default").unwrap();
    assert_eq!((d.app_id.as_str(), d.has_secret, d.configured), (APP, true, true), "舊端點存的憑證就是 default");
    let st = f.admin.teams_status().await.unwrap();
    assert_eq!((st.app_id.as_str(), st.has_secret), (APP, true));
    // 新端點對 default 寫入，舊端點讀得到。
    f.admin.teams_bot_set_credentials("default", &Credentials { app_id: "dddd0000-0000-0000-0000-000000000000".into(), tenant_id: TENANT.into(), secret: String::new(), public_url: "https://bot.example.com".into() }).await.unwrap();
    assert_eq!(f.admin.teams_status().await.unwrap().app_id, "dddd0000-0000-0000-0000-000000000000");
    f.admin.teams_clear_credentials().await.unwrap();
    let d = f.admin.teams_bots().await.unwrap().into_iter().find(|b| b.id == "default").unwrap();
    assert_eq!((d.has_secret, d.app_id.as_str()), (false, ""));
}

#[tokio::test]
async fn a_duplicate_app_id_is_refused_with_the_message() {
    let (f, _p2) = two_bots().await;
    f.admin.teams_bot_add("b3", "三").await.unwrap();
    let e = f.admin.teams_bot_set_credentials("b3", &Credentials { app_id: APP2.into(), tenant_id: TENANT.into(), ..Default::default() }).await.unwrap_err().to_string();
    assert!(e.contains("第二個 Bot"), "{e}");
}

#[tokio::test]
async fn a_project_pointing_at_a_missing_bot_is_rejected() {
    let f = teams_server("internal").await;
    let e = edit_config(&f.admin, &f.pid, |c| c.teams_bot = "ghost".into()).await.unwrap_err().to_string();
    assert!(e.contains("ghost") || e.contains("Bot"), "{e}");
    edit_config(&f.admin, &f.pid, |c| c.teams_bot = String::new()).await.expect("空字串＝default 合法");
    edit_config(&f.admin, &f.pid, |c| c.teams_bot = "default".into()).await.expect("明寫 default 也合法");
}

#[tokio::test]
async fn status_reports_ambiguous_drops() {
    let f = teams_server("internal").await;
    let p2 = f.srv.project("第二專案").await;
    let port = f.port;
    edit_config(&f.admin, &p2, |c| {
        c.teams_enabled = true;
        c.line_port = port;
    })
    .await
    .unwrap();
    allow(&f.admin, &p2, AAD).await;
    let svc = f.ms.uri();
    assert_eq!(f.admin.teams_status().await.unwrap().ambiguous_dropped, 0);
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("a1", AAD, &svc)).await, 200);
    for _ in 0..200 {
        if f.admin.teams_status().await.unwrap().ambiguous_dropped == 1 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("同一個 Bot 下兩個專案白名單都有這個人：要記一筆 ambiguous 丟棄，got {:?}", f.admin.teams_status().await.unwrap());
}

#[tokio::test]
async fn each_bot_has_its_own_install_package_and_test() {
    let (f, _p2) = two_bots().await;
    let member = f.srv.paired("小明", Role::Member).await;
    let zip = member.teams_bot_manifest("b2", "客服二號", "", "問問題", None).await.unwrap();
    let text = String::from_utf8_lossy(&zip);
    assert!(text.contains(APP2) && !text.contains(APP), "b2 的安裝包用 b2 的 App ID");
    assert!(member.teams_bot_manifest("ghost", "x", "", "d", None).await.is_err());
    // 測試連線用 b2 的 client_id 取 token（只取 token）。
    mock_token(&f.ms).await;
    assert!(f.admin.teams_bot_test("b2").await.unwrap().ok);
    let bodies: Vec<String> = f.ms.received_requests().await.unwrap().iter().map(|r| String::from_utf8_lossy(&r.body).to_string()).collect();
    assert!(bodies.iter().any(|b| b.contains(APP2)), "{bodies:?}");
    assert!(f.admin.teams_bot_test("ghost").await.is_err());
}

/// Bifrost 過版進度：MCP 拿到的一次性 token 只能把 `text` 發回這題的原對話。
mod progress {
    use super::*;
    use aiterm_intake_server::progress;

    async fn post(url: &str, token: Option<&str>, body: serde_json::Value) -> u16 {
        let mut req = reqwest::Client::new().post(url).json(&body);
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        req.send().await.unwrap().status().as_u16()
    }

    #[tokio::test]
    async fn progress_text_goes_to_the_original_conversation_and_bad_or_expired_tokens_send_nothing() {
        let f = teams_server("external").await;
        mock_token(&f.ms).await;
        Mock::given(method("POST"))
            .and(path_regex(r"^/v3/conversations/a%3A1xyz/activities$"))
            .and(body_partial_json(json!({"type": "message", "text": "✅ 2/7「EGL 轉 Java」完成"})))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "p1"})))
            .expect(1)
            .mount(&f.ms)
            .await;
        let it = draft_from_teams(&f).await;
        let st = f.srv.state();
        aiterm_intake_server::dbmcp::start(&st).unwrap();
        let guard = progress::register(&st, &it.id).expect("內建埠已啟動");
        let env = guard.env();
        let (url, token) = (env[0].1.clone(), env[1].1.clone());
        assert!(url.starts_with("http://127.0.0.1:") && url.ends_with("/internal/progress"), "{url}");
        assert!(token.len() >= 32, "至少 128 位元");

        assert_eq!(post(&url, None, json!({"text": "x"})).await, 401, "沒帶 token");
        assert_eq!(post(&url, Some("wrong"), json!({"text": "x"})).await, 401, "錯的 token");
        assert_eq!(post(&url, Some(&token), json!({"text": "  "})).await, 400, "空訊息");
        assert_eq!(post(&url, Some(&token), json!({"text": "字".repeat(1001)})).await, 413, "太長");
        // 收件對話只由 token 決定：請求裡帶其他欄位無效。
        assert_eq!(post(&url, Some(&token), json!({"text": "✅ 2/7「EGL 轉 Java」完成", "conversation_id": "other", "serviceUrl": "http://evil"})).await, 204);

        drop(guard);
        assert_eq!(post(&url, Some(&token), json!({"text": "再來一則"})).await, 401, "處理結束後 token 失效");
    }

    /// 第一則發新訊息，之後把新的一行接在後面、改同一則（不洗版）。
    #[tokio::test]
    async fn later_progress_lines_update_the_same_message_instead_of_posting_new_ones() {
        let f = teams_server("external").await;
        mock_token(&f.ms).await;
        Mock::given(method("POST")).and(path_regex(r"^/v3/conversations/a%3A1xyz/activities$")).and(body_partial_json(json!({"text": "⏳ 已送出"}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "p1"}))).expect(1).mount(&f.ms).await;
        Mock::given(method("PUT"))
            .and(path_regex(r"^/v3/conversations/a%3A1xyz/activities/p1$"))
            .and(body_partial_json(json!({"text": "⏳ 已送出\n\n✅ 1/7 完成"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "p1"})))
            .expect(1)
            .mount(&f.ms)
            .await;
        let it = draft_from_teams(&f).await;
        let st = f.srv.state();
        aiterm_intake_server::dbmcp::start(&st).unwrap();
        let guard = progress::register(&st, &it.id).unwrap();
        let env = guard.env();
        let (url, token) = (env[0].1.clone(), env[1].1.clone());
        assert_eq!(post(&url, Some(&token), json!({"text": "⏳ 已送出"})).await, 204);
        assert_eq!(post(&url, Some(&token), json!({"text": "✅ 1/7 完成"})).await, 204);
    }

    /// 更新被拒（訊息被刪、Teams 不給改）：這一行改成新訊息，之後改新的那則。
    #[tokio::test]
    async fn when_the_update_is_refused_the_line_goes_out_as_a_new_message() {
        let f = teams_server("external").await;
        mock_token(&f.ms).await;
        Mock::given(method("POST")).and(path_regex(r"^/v3/conversations/a%3A1xyz/activities$")).and(body_partial_json(json!({"text": "第一行"}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "p1"}))).expect(1).mount(&f.ms).await;
        Mock::given(method("PUT")).and(path_regex(r"^/v3/conversations/a%3A1xyz/activities/p1$")).respond_with(ResponseTemplate::new(404)).expect(1).mount(&f.ms).await;
        Mock::given(method("POST")).and(path_regex(r"^/v3/conversations/a%3A1xyz/activities$")).and(body_partial_json(json!({"text": "第二行"}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "p2"}))).expect(1).mount(&f.ms).await;
        let it = draft_from_teams(&f).await;
        let st = f.srv.state();
        aiterm_intake_server::dbmcp::start(&st).unwrap();
        let guard = progress::register(&st, &it.id).unwrap();
        let env = guard.env();
        let (url, token) = (env[0].1.clone(), env[1].1.clone());
        assert_eq!(post(&url, Some(&token), json!({"text": "第一行"})).await, 204);
        assert_eq!(post(&url, Some(&token), json!({"text": "第二行"})).await, 204);
    }

    #[tokio::test]
    async fn each_token_is_capped_at_fifty_messages() {
        let f = teams_server("external").await;
        mock_token(&f.ms).await;
        Mock::given(method("POST")).and(path_regex(r"^/v3/conversations/.*/activities$")).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "p"}))).mount(&f.ms).await;
        Mock::given(method("PUT")).and(path_regex(r"^/v3/conversations/.*/activities/p$")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "p"}))).mount(&f.ms).await;
        let it = draft_from_teams(&f).await;
        let st = f.srv.state();
        aiterm_intake_server::dbmcp::start(&st).unwrap();
        let guard = progress::register(&st, &it.id).unwrap();
        let env = guard.env();
        let (url, token) = (env[0].1.clone(), env[1].1.clone());
        for i in 0..50 {
            assert_eq!(post(&url, Some(&token), json!({"text": format!("第 {i} 則")})).await, 204);
        }
        assert_eq!(post(&url, Some(&token), json!({"text": "第 51 則"})).await, 429);
    }
}

/// 處理中提示走真的 HTTP：在同一串發一則、隨狀態改同一則；私訊另外送「正在輸入」。
#[tokio::test]
async fn the_processing_notice_is_one_message_that_is_edited_until_the_answer_is_out() {
    use aiterm_intake_core::{notices, store};
    let f = teams_server("internal").await;
    if let Some(h) = f.srv.state().channels.notices.lock().take() {
        h.abort(); // 自己逐步驅動
    }
    let svc = f.ms.uri();
    Mock::given(method("POST")).and(path_regex("/oauth2/")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"expires_in":3600,"access_token":"T"}))).expect(1).mount(&f.ms).await;
    Mock::given(method("POST")).and(path("/v3/conversations/a%3A1xyz/activities")).and(body_partial_json(json!({"type":"message","text":notices::WORKING}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"n1"}))).expect(1).mount(&f.ms).await;
    Mock::given(method("POST")).and(path("/v3/conversations/a%3A1xyz/activities")).and(body_partial_json(json!({"type":"typing"}))).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":"t"}))).expect(2).mount(&f.ms).await;
    Mock::given(method("PUT")).and(path("/v3/conversations/a%3A1xyz/activities/n1")).and(body_partial_json(json!({"text":notices::FINISHED}))).respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"n1"}))).expect(1).mount(&f.ms).await;
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);
    let id = wait_items(&f.admin, &f.pid, 1).await[0].id.clone();
    let mut pulse = notices::Pulse::default();
    for status in [store::RUNNING, store::DONE] {
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(status).bind(&id).execute(&f.srv.state().pools.intake).await.unwrap();
        for _ in 0..2 {
            aiterm_intake_server::notices::tick_once(f.srv.state(), &mut pulse).await;
        }
    }
}

// ───────── 核准卡片 ─────────

/// 簽章過的卡片按鈕；回傳 invoke 的回應本體。
async fn press(f: &Fx, req: &str, version: i64, verb: &str, extra: serde_json::Value) -> serde_json::Value {
    let svc = f.ms.uri();
    let mut data = json!({"req": req, "v": version});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        data[k] = v;
    }
    let body = json!({"type": "invoke", "name": "adaptiveCard/action", "id": format!("inv-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()), "serviceUrl": svc, "channelId": "msteams",
        "from": {"id": "29:x", "name": "王小明", "aadObjectId": AAD}, "conversation": {"conversationType": "personal", "id": "a:1xyz", "tenantId": TENANT},
        "recipient": {"id": format!("28:{APP}")}, "channelData": {"tenant": {"id": TENANT}}, "replyToId": "card-1",
        "value": {"action": {"type": "Action.Execute", "verb": verb, "data": data}}});
    let r = reqwest::Client::new().post(format!("http://127.0.0.1:{}/teams/messages", f.port)).header("authorization", bearer(KEY_A, &svc)).json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    r.json().await.unwrap()
}

async fn request_row(f: &Fx) -> (String, i64, String) {
    sqlx::query_as("SELECT id, version, status FROM approval_requests").fetch_one(&f.srv.state().pools.intake).await.unwrap()
}

#[tokio::test]
async fn an_approver_approves_an_external_question_from_a_teams_card() {
    let f = teams_server("external").await;
    mock_token(&f.ms).await;
    Mock::given(method("POST")).and(path("/v3/conversations/a%3A1xyz/activities"))
        .and(body_partial_json(json!({"attachments": [{"contentType": "application/vnd.microsoft.card.adaptive"}]})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "card-1"}))).expect(1).mount(&f.ms).await;
    Mock::given(method("PUT")).and(path("/v3/conversations/a%3A1xyz/activities/card-1")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "card-1"}))).mount(&f.ms).await;
    let mut cfg: Config = serde_json::from_value(f.admin.request(Method::GET, &format!("/v1/projects/{}/config", f.pid), None).await.unwrap()["config"].clone()).unwrap();
    cfg.teams_approval = aiterm_intake_core::config::TeamsApproval::Personal;
    cfg.teams_approvers = vec![aiterm_intake_core::config::TeamsApprover { address: format!("teams:{AAD}"), name: "王小明".into(), high_risk: false }];
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/config", f.pid), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();

    // 外部提問進來（同一個人跟 Bot 私訊過，所以收得到私訊卡片）。
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);
    let it = wait_items(&f.admin, &f.pid, 1).await.remove(0);
    assert_eq!(it.status, "pending");
    let dir: serde_json::Value = f.admin.get(&format!("/v1/projects/{}/teams-directory", f.pid)).await.unwrap();
    assert_eq!(dir["people"][0]["aad"], AAD, "{dir}");
    assert_eq!(dir["people"][0]["personal_conv"], "a:1xyz");

    aiterm_intake_server::approvals::tick_once(f.srv.state()).await;
    let (req, v, status) = request_row(&f).await;
    assert_eq!(status, "open");

    let resp = press(&f, &req, v, "approve", json!({})).await;
    assert_eq!(resp["type"], "application/vnd.microsoft.card.adaptive", "{resp}");
    assert!(resp["value"].to_string().contains("核准處理"));
    let got: IntakeItem = f.admin.get(&format!("/v1/items/{}", it.id)).await.unwrap();
    assert_eq!(got.status, "queued");
    let audit: Vec<(String, String)> = sqlx::query_as("SELECT member, action FROM audit WHERE action = 'item.approve'").fetch_all(&f.srv.state().pools.server).await.unwrap();
    assert_eq!(audit, vec![("Teams:王小明".to_string(), "item.approve".to_string())]);
    // 舊版本的按鈕不再生效。
    let again = press(&f, &req, v, "approve", json!({})).await;
    assert_eq!(again["type"], "application/vnd.microsoft.card.adaptive");
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM audit WHERE action = 'item.approve'").fetch_one(&f.srv.state().pools.server).await.unwrap(), 1);
}

#[tokio::test]
async fn a_card_button_from_someone_not_on_the_list_is_refused() {
    let f = teams_server("external").await;
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);
    let it = wait_items(&f.admin, &f.pid, 1).await.remove(0);
    let mut cfg: Config = serde_json::from_value(f.admin.request(Method::GET, &format!("/v1/projects/{}/config", f.pid), None).await.unwrap()["config"].clone()).unwrap();
    cfg.teams_approval = aiterm_intake_core::config::TeamsApproval::Personal;
    cfg.teams_approvers = vec![aiterm_intake_core::config::TeamsApprover { address: "teams:someone-else".into(), name: "張".into(), high_risk: false }];
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/config", f.pid), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    aiterm_intake_server::approvals::tick_once(f.srv.state()).await;
    let (req, v, _) = request_row(&f).await;
    let resp = press(&f, &req, v, "approve", json!({})).await;
    assert_eq!(resp["type"], "application/vnd.microsoft.activity.message");
    let got: IntakeItem = f.admin.get(&format!("/v1/items/{}", it.id)).await.unwrap();
    assert_eq!(got.status, "pending");
}

#[tokio::test]
async fn an_agent_question_is_answered_from_a_teams_card() {
    use aiterm_intake_core::board_questions as bq;
    let f = teams_server("internal").await;
    mock_token(&f.ms).await;
    Mock::given(method("POST")).and(path("/v3/conversations/a%3A1xyz/activities")).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "card-1"}))).mount(&f.ms).await;
    Mock::given(method("PUT")).and(path("/v3/conversations/a%3A1xyz/activities/card-1")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "card-1"}))).mount(&f.ms).await;
    let mut cfg: Config = serde_json::from_value(f.admin.request(Method::GET, &format!("/v1/projects/{}/config", f.pid), None).await.unwrap()["config"].clone()).unwrap();
    cfg.teams_approval = aiterm_intake_core::config::TeamsApproval::Personal;
    cfg.teams_approvers = vec![aiterm_intake_core::config::TeamsApprover { address: format!("teams:{AAD}"), name: "王小明".into(), high_risk: false }];
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/config", f.pid), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    // 讓 Bot 認得這個人（私訊過）。
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);
    wait_items(&f.admin, &f.pid, 1).await;
    let pool = &f.srv.state().pools.intake;
    sqlx::query("UPDATE intake_items SET status = 'done'").execute(pool).await.unwrap();
    let opts = vec!["A 方案".to_string(), "B 方案".to_string()];
    let id = bq::ask(pool, &bq::NewQuestion { project_id: &f.pid, card_id: "c1", agent_id: None, question: "要用哪個方案？", options: &opts, recommended: None, context: None }).await.unwrap().unwrap();
    aiterm_intake_server::approvals::tick_once(f.srv.state()).await;
    let (req, v): (String, i64) = sqlx::query_as("SELECT id, version FROM approval_requests WHERE kind = 'agent_question'").fetch_one(pool).await.unwrap();
    let resp = press(&f, &req, v, "answer", json!({"choice": 0})).await;
    assert!(resp["value"].to_string().contains("正在回答"), "交回答案在背景做：{resp}");
    let mut q = bq::get(pool, id).await.unwrap().unwrap();
    for _ in 0..200 {
        if q.status == "answered" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        q = bq::get(pool, id).await.unwrap().unwrap();
    }
    assert_eq!((q.status.as_str(), q.answer.as_deref(), q.answered_by.as_deref(), q.answered_via.as_deref()), ("answered", Some("A 方案"), Some("Teams:王小明"), Some("teams")));
}

#[tokio::test]
async fn a_database_write_is_approved_from_a_teams_card_by_a_high_risk_approver() {
    use aiterm_intake_core::board_store as bs;
    let f = teams_server("internal").await;
    mock_token(&f.ms).await;
    Mock::given(method("POST")).and(path("/v3/conversations/a%3A1xyz/activities")).respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "card-1"}))).mount(&f.ms).await;
    Mock::given(method("PUT")).and(path("/v3/conversations/a%3A1xyz/activities/card-1")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "card-1"}))).mount(&f.ms).await;
    let mut cfg: Config = serde_json::from_value(f.admin.request(Method::GET, &format!("/v1/projects/{}/config", f.pid), None).await.unwrap()["config"].clone()).unwrap();
    cfg.teams_approval = aiterm_intake_core::config::TeamsApproval::Personal;
    cfg.teams_approvers = vec![aiterm_intake_core::config::TeamsApprover { address: format!("teams:{AAD}"), name: "王小明".into(), high_risk: true }];
    f.admin.request(Method::PUT, &format!("/v1/projects/{}/config", f.pid), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    let svc = f.ms.uri();
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m1", AAD, &svc)).await, 200);
    wait_items(&f.admin, &f.pid, 1).await;
    let pool = &f.srv.state().pools.intake;
    sqlx::query("UPDATE intake_items SET status = 'done'").execute(pool).await.unwrap();
    let id = bs::start_db_query(pool, &bs::NewDbQuery { project_id: &f.pid, card_id: "c1", agent_id: None, connection_id: "erp", connection_name: "ERP", sql: "UPDATE orders SET x = 1", decision: "pending" }).await.unwrap();
    aiterm_intake_server::approvals::tick_once(f.srv.state()).await;
    let (req, v): (String, i64) = sqlx::query_as("SELECT id, version FROM approval_requests WHERE kind = 'db_write'").fetch_one(pool).await.unwrap();
    let resp = press(&f, &req, v, "gate_approve", json!({})).await;
    assert!(resp["value"].to_string().contains("正在處理"), "{resp}");
    let mut row: (String, Option<String>) = (String::new(), None);
    for _ in 0..200 {
        row = sqlx::query_as("SELECT decision, decided_by FROM board_db_queries WHERE id = ?").bind(id).fetch_one(pool).await.unwrap();
        if row.0 != "pending" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (decision, by) = row;
    assert_eq!((decision.as_str(), by.as_deref()), ("approved", Some("Teams:王小明")));
    let mut audit = 0i64;
    for _ in 0..200 {
        audit = sqlx::query_scalar("SELECT COUNT(*) FROM audit WHERE action = 'db.query.approve'").fetch_one(&f.srv.state().pools.server).await.unwrap();
        if audit > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(audit, 1);
}

#[tokio::test]
async fn admins_pick_team_members_who_never_wrote_and_their_questions_then_open_items() {
    use base64::Engine;
    let f = teams_server("external").await;
    let svc = f.ms.uri();
    mock_token(&f.ms).await;
    let url = format!("/v1/projects/{}/teams-members", f.pid);
    assert_eq!(f.admin.request(Method::GET, &url, None).await.unwrap(), json!([]), "還沒有人在團隊用過 Bot");

    // 有人在團隊的頻道 @Bot 一次，AITerm 才認得這個團隊。
    let mut v: serde_json::Value = serde_json::from_str(&activity("m1", AAD, &svc)).unwrap();
    v["conversation"] = json!({"conversationType": "channel", "id": "19:c@thread.tacv2;messageid=m1", "tenantId": TENANT});
    v["channelData"] = json!({"tenant": {"id": TENANT}, "team": {"id": "19:team", "name": "業務團隊"}, "channel": {"id": "19:c@thread.tacv2"}});
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &v.to_string()).await, 200);
    wait_items(&f.admin, &f.pid, 1).await;
    Mock::given(method("GET"))
        .and(path("/v3/conversations/19%3Ateam/pagedmembers"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"members": [
            {"id": "29:x", "aadObjectId": AAD, "name": "王小明"},
            {"id": "29:y", "aadObjectId": "AAD-2", "name": "李大華"}
        ]})))
        .mount(&f.ms)
        .await;

    let member = f.srv.paired("小明", Role::Member).await;
    assert!(member.request(Method::GET, &url, None).await.is_err(), "一般成員不能讀團隊名單");
    let teams = f.admin.teams_members(&f.pid).await.unwrap();
    assert_eq!((teams.len(), teams[0].name.as_str(), teams[0].error.as_deref()), (1, "業務團隊", None));
    let got: Vec<_> = teams[0].members.iter().map(|m| (m.address.as_str(), m.name.as_str(), m.added)).collect();
    assert_eq!(got, [("teams:aad-2", "李大華", false), ("teams:aad-1", "王小明", true)]);

    let rows = json!({"version": 1, "senders": [{"address": teams[0].members[0].address, "level": "external", "label": "李大華", "skip_auth": false}]});
    let body = json!({"data_base64": base64::engine::general_purpose::STANDARD.encode(rows.to_string()), "mode": "merge", "allow_loosen": false});
    f.admin.request(Method::POST, &format!("/v1/projects/{}/senders/import", f.pid), Some(body)).await.unwrap();
    assert!(f.admin.teams_members(&f.pid).await.unwrap()[0].members.iter().all(|m| m.added));
    assert_eq!(post_teams(f.port, Some(&bearer(KEY_A, &svc)), &activity("m2", "aad-2", &svc)).await, 200);
    let items = wait_items(&f.admin, &f.pid, 2).await;
    assert!(items.iter().any(|i| i.sender == "teams:aad-2"), "加入後第一則訊息就開題");
}
