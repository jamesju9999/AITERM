use aiterm_lib::config::TeamsChannelSel;
use aiterm_lib::teams::export::{export_channel, ExportOptions};
use aiterm_lib::teams::graph::GraphClient;
use aiterm_lib::teams::state::ChannelState;
use serde_json::json;
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const T: &str = "t1";
const C: &str = "c1";

fn sel() -> TeamsChannelSel {
    TeamsChannelSel { team_id: T.into(), team_name: "研發".into(), channel_id: C.into(), channel_name: "一般".into() }
}

fn root_with_attachment() -> serde_json::Value {
    json!({
        "id": "100", "createdDateTime": "2026-11-20T10:00:00.000Z",
        "lastModifiedDateTime": "2026-11-20T10:00:00.000Z", "messageType": "message",
        "subject": null, "deletedDateTime": null,
        "from": {"user": {"displayName": "王小明"}},
        "body": {"contentType": "html", "content": "<p>部署流程？</p>"},
        "attachments": [{"id": "a1", "name": "spec.pdf", "contentUrl": "https://contoso.sharepoint.com/a.pdf"}],
        "webUrl": "https://teams/100"
    })
}

fn reply() -> serde_json::Value {
    json!({
        "id": "101", "createdDateTime": "2026-11-20T11:00:00.000Z",
        "lastModifiedDateTime": "2026-11-20T11:00:00.000Z", "messageType": "message",
        "deletedDateTime": null, "from": {"user": {"displayName": "李小華"}},
        "body": {"contentType": "html", "content": "<p>先跑 CI</p>"}, "attachments": []
    })
}

async fn mount_all(server: &MockServer, with_file: bool) {
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [root_with_attachment()]})))
        .mount(server).await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages/100/replies")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [reply()]})))
        .mount(server).await;
    let file = Mock::given(method("GET"))
        .and(path("/shares/u!aHR0cHM6Ly9jb250b3NvLnNoYXJlcG9pbnQuY29tL2EucGRm/driveItem/content"));
    if with_file {
        file.respond_with(ResponseTemplate::new(200).set_body_bytes(b"PDFDATA".to_vec())).mount(server).await;
    } else {
        file.respond_with(ResponseTemplate::new(403).set_body_string("no Files.Read.All")).mount(server).await;
    }
}

fn opts(att: bool, full: bool) -> ExportOptions {
    ExportOptions { include_attachments: att, full, rescan_days: 14, since_months: None }
}

fn now() -> chrono::DateTime<chrono::Utc> {
    "2026-11-30T00:00:00Z".parse().unwrap()
}

#[tokio::test]
async fn first_sync_writes_thread_markdown_and_attachment() {
    let server = MockServer::start().await;
    mount_all(&server, true).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now(), &|_| {}).await.unwrap();

    assert_eq!(rep.threads_written, 1);
    assert_eq!(rep.attachments_saved, 1);
    let ch = dir.path().join("teams").join("研發").join("一般");
    let md_file = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok())
        .map(|e| e.path()).find(|p| p.extension().map(|e| e == "md").unwrap_or(false)).unwrap();
    let md = std::fs::read_to_string(&md_file).unwrap();
    assert!(md.contains("部署流程？") && md.contains("先跑 CI"));
    assert!(md.contains("spec.pdf"));
    let stem = md_file.file_stem().unwrap().to_string_lossy().to_string();
    let att = ch.join(format!("{stem}.attachments")).join("spec.pdf");
    assert_eq!(std::fs::read(att).unwrap(), b"PDFDATA");
    assert_eq!(st.last_synced.as_deref(), Some("2026-11-20T10:00:00.000Z"));
    assert!(md_file.file_name().unwrap().to_string_lossy().ends_with("-100.md"));
}

#[tokio::test]
async fn second_sync_leaves_unchanged_file_untouched() {
    let server = MockServer::start().await;
    mount_all(&server, true).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now(), &|_| {}).await.unwrap();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now(), &|_| {}).await.unwrap();
    assert_eq!(rep.threads_written, 0);
    assert_eq!(rep.threads_unchanged, 1);
}

#[tokio::test]
async fn attachment_403_is_reported_and_text_still_written() {
    let server = MockServer::start().await;
    mount_all(&server, false).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now(), &|_| {}).await.unwrap();
    assert_eq!(rep.threads_written, 1);
    assert_eq!(rep.attachments_failed, 1);
    assert!(rep.files_permission_missing);
    let ch = dir.path().join("teams").join("研發").join("一般");
    let md = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
        .find(|p| p.extension().map(|e| e == "md").unwrap_or(false)).unwrap();
    assert!(std::fs::read_to_string(md).unwrap().contains("spec.pdf（下載失敗）"));
}

#[tokio::test]
async fn attachments_off_skips_download_entirely() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [root_with_attachment()]})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages/100/replies")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .mount(&server).await;
    // 沒有掛 /shares：若實作去下載就會得到 404 並被算成 failed。
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(false, false), now(), &|_| {}).await.unwrap();
    assert_eq!(rep.attachments_saved + rep.attachments_failed, 0);
}

#[tokio::test]
async fn existing_file_name_is_reused_when_title_changes() {
    let server = MockServer::start().await;
    mount_all(&server, true).await;
    let dir = tempdir().unwrap();
    let ch = dir.path().join("teams").join("研發").join("一般");
    std::fs::create_dir_all(&ch).unwrap();
    std::fs::write(ch.join("2026-11-20-舊標題-100.md"), "old").unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    export_channel(&g, dir.path(), &sel(), &mut st, &opts(false, false), now(), &|_| {}).await.unwrap();
    let md_count = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok())
        .filter(|e| e.path().extension().map(|x| x == "md").unwrap_or(false)).count();
    assert_eq!(md_count, 1, "不能因為標題變了就多出一份");
    assert!(std::fs::read_to_string(ch.join("2026-11-20-舊標題-100.md")).unwrap().contains("先跑 CI"));
}

#[tokio::test]
async fn attachment_io_failure_does_not_abort_channel() {
    let server = MockServer::start().await;
    mount_all(&server, true).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now(), &|_| {}).await.unwrap();

    // 取得實際檔名後，把 md 與附件資料夾換成「同名的一般檔案」，讓 create_dir_all 失敗。
    let ch = dir.path().join("teams").join("研發").join("一般");
    let md_file = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
        .find(|p| p.extension().map(|e| e == "md").unwrap_or(false)).unwrap();
    let stem = md_file.file_stem().unwrap().to_string_lossy().to_string();
    let att_dir = ch.join(format!("{stem}.attachments"));
    std::fs::remove_dir_all(&att_dir).unwrap();
    std::fs::remove_file(&md_file).unwrap();
    std::fs::write(&att_dir, b"i am a file").unwrap();

    let mut st2 = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st2, &opts(true, false), now(), &|_| {}).await.unwrap();
    assert_eq!(rep.threads_written, 1);
    assert_eq!(rep.attachments_failed, 1);
    assert_eq!(st2.last_synced.as_deref(), Some("2026-11-20T10:00:00.000Z"));
    assert!(std::fs::read_to_string(&md_file).unwrap().contains("spec.pdf（下載失敗）"));
}

#[tokio::test]
async fn same_named_attachments_in_one_thread_get_distinct_files() {
    use base64::Engine;
    let server = MockServer::start().await;
    let mut root = root_with_attachment();
    root["attachments"] = json!([
        {"id": "a1", "name": "image.png", "contentUrl": "https://contoso.sharepoint.com/a.pdf"},
        {"id": "a2", "name": "image.png", "contentUrl": "https://contoso.sharepoint.com/b.pdf"},
    ]);
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [root]})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages/100/replies")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .mount(&server).await;
    for (url, body) in [("https://contoso.sharepoint.com/a.pdf", "AAA"), ("https://contoso.sharepoint.com/b.pdf", "BBB")] {
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(url);
        Mock::given(method("GET")).and(path(format!("/shares/u!{enc}/driveItem/content")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.as_bytes().to_vec()))
            .mount(&server).await;
    }
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, true), now(), &|_| {}).await.unwrap();
    assert_eq!(rep.attachments_saved, 2);

    let ch = dir.path().join("teams").join("研發").join("一般");
    let md_file = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
        .find(|p| p.extension().map(|e| e == "md").unwrap_or(false)).unwrap();
    let stem = md_file.file_stem().unwrap().to_string_lossy().to_string();
    let att_dir = ch.join(format!("{stem}.attachments"));
    let mut contents: Vec<Vec<u8>> = std::fs::read_dir(&att_dir).unwrap().filter_map(|e| e.ok())
        .map(|e| std::fs::read(e.path()).unwrap()).collect();
    contents.sort();
    assert_eq!(contents, vec![b"AAA".to_vec(), b"BBB".to_vec()]);

    let md = std::fs::read_to_string(&md_file).unwrap();
    let links: Vec<&str> = md.split("](").skip(1).filter_map(|s| s.split(')').next())
        .filter(|l| l.contains(".attachments/")).collect();
    assert_eq!(links.len(), 2, "{md}");
    assert_ne!(links[0], links[1]);

    // 重新同步：檔名穩定，不新增檔案、不重寫 md
    let rep2 = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, true), now(), &|_| {}).await.unwrap();
    assert_eq!(rep2.threads_unchanged, 1);
    assert_eq!(std::fs::read_dir(&att_dir).unwrap().count(), 2);
}

// ---------- 分頁串流／並行／進度／時間範圍 ----------

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use aiterm_lib::teams::export::ExportProgress;
use wiremock::matchers::query_param;

fn plain_root(id: &str) -> serde_json::Value {
    json!({
        "id": id, "createdDateTime": "2026-11-20T10:00:00.000Z",
        "lastModifiedDateTime": "2026-11-20T10:00:00.000Z", "messageType": "message",
        "subject": null, "deletedDateTime": null,
        "from": {"user": {"displayName": "王小明"}},
        "body": {"contentType": "html", "content": format!("<p>問題 {id}</p>")},
        "attachments": [], "webUrl": "https://teams/x"
    })
}

async fn mount_replies(server: &MockServer, id: &str, delay: Option<Duration>) {
    let mut r = ResponseTemplate::new(200).set_body_json(json!({"value": []}));
    if let Some(d) = delay {
        r = r.set_delay(d);
    }
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages/{id}/replies")))
        .respond_with(r).mount(server).await;
}

fn md_count(dir: &std::path::Path) -> usize {
    let ch = dir.join("teams").join("研發").join("一般");
    std::fs::read_dir(&ch).map(|rd| rd.filter_map(|e| e.ok())
        .filter(|e| e.path().extension().map(|x| x == "md").unwrap_or(false)).count()).unwrap_or(0)
}

#[tokio::test]
async fn multi_page_channel_writes_every_thread() {
    let server = MockServer::start().await;
    let msgs = format!("/teams/{T}/channels/{C}/messages");
    Mock::given(method("GET")).and(path(msgs.clone())).and(query_param("page", "3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [plain_root("m5"), plain_root("m6")]})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path(msgs.clone())).and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [plain_root("m3"), plain_root("m4")],
            "@odata.nextLink": format!("{}{msgs}?page=3", server.uri())})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path(msgs.clone())).and(query_param("$top", "50"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [plain_root("m1"), plain_root("m2")],
            "@odata.nextLink": format!("{}{msgs}?page=2", server.uri())})))
        .mount(&server).await;
    for i in 1..=6 {
        mount_replies(&server, &format!("m{i}"), None).await;
    }
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let seen: Arc<Mutex<Vec<ExportProgress>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let cb = move |p: ExportProgress| s2.lock().unwrap().push(p);
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(false, false), now(), &cb).await.unwrap();
    assert_eq!(rep.threads_written, 6);
    assert_eq!(md_count(dir.path()), 6);
    let v = seen.lock().unwrap();
    let last = v.last().unwrap();
    assert_eq!((last.threads_done, last.threads_seen), (6, 6));
    assert!(v.windows(2).all(|w| w[0].threads_done <= w[1].threads_done));
}

#[tokio::test]
async fn replies_are_fetched_concurrently() {
    let server = MockServer::start().await;
    let roots: Vec<_> = (1..=8).map(|i| plain_root(&format!("r{i}"))).collect();
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": roots})))
        .mount(&server).await;
    for i in 1..=8 {
        mount_replies(&server, &format!("r{i}"), Some(Duration::from_millis(300))).await;
    }
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let t0 = Instant::now();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(false, false), now(), &|_| {}).await.unwrap();
    let el = t0.elapsed();
    assert_eq!(rep.threads_written, 8);
    assert!(el < Duration::from_millis(1400), "應並行抓回覆，實際 {el:?}（序列需 ≥2400ms）");
}

#[tokio::test]
async fn first_page_is_written_before_the_second_page_is_requested() {
    let server = MockServer::start().await;
    let msgs = format!("/teams/{T}/channels/{C}/messages");
    Mock::given(method("GET")).and(path(msgs.clone())).and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(800))
            .set_body_json(json!({"value": [plain_root("p2")]})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path(msgs.clone())).and(query_param("$top", "50"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [plain_root("p1")],
            "@odata.nextLink": format!("{}{msgs}?page=2", server.uri())})))
        .mount(&server).await;
    mount_replies(&server, "p1", None).await;
    mount_replies(&server, "p2", None).await;
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let uri = server.uri();
    let task = tokio::spawn(async move {
        let g = GraphClient::new(&uri, "tok");
        let mut st = ChannelState::default();
        export_channel(&g, &root, &sel(), &mut st, &opts(false, false), now(), &|_| {}).await.unwrap()
    });
    let t0 = Instant::now();
    let mut first_seen = None;
    while t0.elapsed() < Duration::from_millis(2500) {
        if md_count(dir.path()) >= 1 && first_seen.is_none() {
            first_seen = Some(t0.elapsed());
            assert!(!task.is_finished(), "第一頁寫出時第二頁尚未回應，匯出不該已結束");
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let seen_at = first_seen.expect("第一頁的檔案一直沒出現");
    assert!(seen_at < Duration::from_millis(700), "第一頁應在第二頁回應(800ms)前寫出，實際 {seen_at:?}");
    let rep = task.await.unwrap();
    assert_eq!(rep.threads_written, 2);
}

#[tokio::test]
async fn since_months_full_sync_uses_created_filter() {
    let server = MockServer::start().await;
    let msgs = format!("/teams/{T}/channels/{C}/messages");
    // now = 2026-11-30，減 30 天 = 2026-10-31。
    Mock::given(method("GET")).and(path(msgs.clone()))
        .and(query_param("$filter", "createdDateTime gt 2026-10-31T00:00:00.000Z"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [plain_root("s1")]})))
        .expect(1).mount(&server).await;
    Mock::given(method("GET")).and(path(msgs.clone()))
        .respond_with(ResponseTemplate::new(500))
        .expect(0).mount(&server).await;
    mount_replies(&server, "s1", None).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let mut o = opts(false, true);
    o.since_months = Some(1);
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &o, now(), &|_| {}).await.unwrap();
    assert_eq!(rep.threads_written, 1);
}
