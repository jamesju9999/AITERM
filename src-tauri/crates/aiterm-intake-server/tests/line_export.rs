//! LINE 群組 → 知識庫資料夾匯出（`/v1/line-export/*`）端到端：API 走 aiterm-intake-client，
//! 訊息直接寫進 server 的 intake 資料庫（等同 LINE webhook 已存下來的樣子）。
use aiterm_intake_client::ClientError;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::line_export::ExportConfig;
use aiterm_intake_core::line_store::{self, NewMessage};
use aiterm_intake_server::testkit::TestServer;

const G1: &str = "line:c1111111111111111111111111111111a";
const G2: &str = "line:c2222222222222222222222222222222b";
const T0: i64 = 1_790_000_000;

async fn say(srv: &TestServer, chat: &str, id: &str, text: &str, ts: i64) {
    let pool = &srv.state().pools.intake;
    line_store::init(pool).await.unwrap();
    line_store::insert_message(pool, &NewMessage { chat, msg_id: id, user_id: "u1", name: "客戶", text, ts, outgoing: false }).await.unwrap();
}

fn cfg(chats: &[&str]) -> ExportConfig {
    ExportConfig { enabled: true, interval_minutes: 15, chats: chats.iter().map(|s| s.to_string()).collect() }
}

fn files(srv: &TestServer) -> Vec<String> {
    let root = srv.state().data_dir.join("line-kb");
    let mut v = Vec::new();
    for d in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            v.push(std::fs::read_to_string(f.path()).unwrap());
        }
    }
    v
}

#[tokio::test]
async fn an_admin_exports_only_the_ticked_group_and_a_member_can_only_read() {
    let srv = TestServer::start().await;
    let admin = srv.paired("管理員", Role::Admin).await;
    let member = srv.paired("成員", Role::Member).await;
    say(&srv, G1, "m1", "印表機壞了", T0).await;
    say(&srv, G2, "m2", "別組的機密", T0).await;

    let st = member.line_export_status().await.unwrap();
    assert_eq!(st.chats.len(), 2, "成員看得到可勾選的群組");
    assert!(matches!(member.line_export_set_config(&cfg(&[G1])).await, Err(ClientError::Forbidden)), "成員不能改設定");
    assert!(matches!(member.line_export_run().await, Err(ClientError::Forbidden)), "成員不能匯出");

    admin.line_export_set_config(&cfg(&[G1])).await.unwrap();
    let r = admin.line_export_run().await.unwrap();
    assert_eq!(r.last_count, 1);
    let all = files(&srv);
    assert_eq!(all.len(), 1);
    assert!(all[0].contains("印表機壞了"));
    assert!(!all.iter().any(|c| c.contains("機密")), "沒勾的群組不可匯出");
    assert_eq!(member.line_export_status().await.unwrap().run.last_count, 1, "成員看得到最近結果");
}

#[tokio::test]
async fn the_scheduler_tick_exports_when_due_and_bad_settings_are_rejected() {
    let srv = TestServer::start().await;
    let admin = srv.paired("管理員", Role::Admin).await;
    say(&srv, G1, "m1", "第一句", T0).await;
    assert!(admin.line_export_set_config(&ExportConfig { interval_minutes: 5, ..cfg(&[G1]) }).await.is_err());
    assert!(admin.line_export_set_config(&cfg(&["line:u1111111111111111111111111111111a"])).await.is_err(), "個人聊天不是群組");
    admin.line_export_set_config(&cfg(&[G1])).await.unwrap();
    assert!(aiterm_intake_server::routes_line_export::tick_at(srv.state(), T0).await);
    assert!(!aiterm_intake_server::routes_line_export::tick_at(srv.state(), T0 + 60).await, "未到間隔不跑");
    assert_eq!(files(&srv).len(), 1);
}

#[tokio::test]
async fn attaching_adds_the_output_folder_to_the_project_once() {
    let srv = TestServer::start().await;
    let admin = srv.paired("管理員", Role::Admin).await;
    let project = srv.project("客服").await;
    let a = admin.line_export_attach(&project, false).await.unwrap();
    assert!(a.added && a.path.ends_with("line-kb"));
    assert!(!admin.line_export_attach(&project, false).await.unwrap().added, "重複加入不會多一筆");
    assert!(admin.line_export_attach("不存在的專案", false).await.is_err());
}
