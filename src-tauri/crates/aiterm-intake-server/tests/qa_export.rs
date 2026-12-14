//! 服務台問答 → 知識庫資料夾匯出（`/v1/qa-export/*`）端到端：API 走 aiterm-intake-client，
//! 題目直接寫進 server 的 intake 資料庫（等同已回覆結案的樣子）。
use aiterm_intake_client::ClientError;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::qa_export::ExportConfig;
use aiterm_intake_core::rules::Level;
use aiterm_intake_core::store::{self, NewItem};
use aiterm_intake_server::testkit::TestServer;

async fn answered(srv: &TestServer, project: &str, source: &str, mid: &str, reply: &str) {
    let pool = &srv.state().pools.intake;
    let it = store::insert_item(pool, NewItem { project_id: project, id: None, source, sender: "private.person@corp.com", level: Level::External, subject: "問題", body: "怎麼辦", message_id: mid, status: store::PENDING })
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE intake_items SET status = 'done', reply_draft = ? WHERE id = ?").bind(reply).bind(&it.id).execute(pool).await.unwrap();
}

fn cfg(sources: &[&str]) -> ExportConfig {
    ExportConfig { enabled: true, interval_minutes: 15, sources: sources.iter().map(|s| s.to_string()).collect() }
}

fn files(srv: &TestServer) -> Vec<String> {
    let root = srv.state().data_dir.join("qa-kb");
    let mut v = Vec::new();
    for d in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            v.push(std::fs::read_to_string(f.path()).unwrap());
        }
    }
    v
}

#[tokio::test]
async fn an_admin_exports_ticked_sources_only_and_a_member_can_only_read() {
    let srv = TestServer::start().await;
    let admin = srv.paired("管理員", Role::Admin).await;
    let member = srv.paired("成員", Role::Member).await;
    let project = srv.project("客服").await;
    answered(&srv, &project, "email", "m1", "關機再取紙").await;
    answered(&srv, &project, "telegram", "m2", "Telegram 的答案").await;

    let st = member.qa_export_status().await.unwrap();
    assert_eq!(st.sources.iter().find(|s| s.source == "email").unwrap().eligible, 1, "成員看得到各來源的題數");
    assert!(matches!(member.qa_export_set_config(&cfg(&["email"])).await, Err(ClientError::Forbidden)));
    assert!(matches!(member.qa_export_run().await, Err(ClientError::Forbidden)));

    admin.qa_export_set_config(&cfg(&["email"])).await.unwrap();
    assert_eq!(admin.qa_export_run().await.unwrap().last_count, 1);
    let all = files(&srv);
    assert_eq!(all.len(), 1);
    assert!(all[0].contains("關機再取紙") && !all[0].contains("private.person"), "{}", all[0]);
    assert!(!all.iter().any(|c| c.contains("Telegram 的答案")));
}

#[tokio::test]
async fn the_scheduler_tick_exports_when_due_and_bad_settings_are_rejected() {
    let srv = TestServer::start().await;
    let admin = srv.paired("管理員", Role::Admin).await;
    let project = srv.project("客服").await;
    answered(&srv, &project, "web", "m1", "網頁的答案").await;
    assert!(admin.qa_export_set_config(&ExportConfig { interval_minutes: 5, ..cfg(&["web"]) }).await.is_err());
    assert!(admin.qa_export_set_config(&cfg(&["line"])).await.is_err(), "LINE 不在這裡");
    admin.qa_export_set_config(&cfg(&["web"])).await.unwrap();
    let t0 = 1_790_000_000;
    assert!(aiterm_intake_server::routes_qa_export::tick_at(srv.state(), t0).await);
    assert!(!aiterm_intake_server::routes_qa_export::tick_at(srv.state(), t0 + 60).await, "未到間隔不跑");
    assert_eq!(files(&srv).len(), 1);
}

#[tokio::test]
async fn attaching_adds_only_that_projects_folder_once() {
    let srv = TestServer::start().await;
    let admin = srv.paired("管理員", Role::Admin).await;
    let project = srv.project("客服").await;
    let a = admin.qa_export_attach(&project, false).await.unwrap();
    assert!(a.added && a.path.ends_with(&project), "{}", a.path);
    assert!(!admin.qa_export_attach(&project, false).await.unwrap().added);
    assert!(admin.qa_export_attach("不存在的專案", false).await.is_err());
}
