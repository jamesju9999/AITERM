//! server 的派送目標：看板／桌布／系統連線把題目建成卡片，卡片做完收回成草稿；直接處理不受影響。
//! 卡片由編排器（需要真的 claude）執行；這裡由測試端直接把卡標成完成，驗證「題目⇄卡片」這一段。
use aiterm_intake_core::api::Role;
use aiterm_intake_core::board_store as bs;
use aiterm_intake_core::config::{Config, ServerRoute};
use aiterm_intake_core::intake_route as ir;
use aiterm_intake_core::rules::Level;
use aiterm_intake_core::store::{self, IntakeItem, NewItem};
use aiterm_intake_server::testkit::TestServer;
use aiterm_intake_server::{routing, runner};
use reqwest::Method;
use serde_json::json;

struct Rig {
    srv: TestServer,
    pid: String,
}

async fn rig(route: ServerRoute, system: &str, mutate: impl FnOnce(&mut Config)) -> Rig {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("範例科技").await;
    let mut cfg = Config { enabled: true, auto_process: true, server_route: route, server_system_id: system.into(), ..Config::default() };
    mutate(&mut cfg);
    admin.request(Method::PUT, &format!("/v1/projects/{pid}/config"), Some(json!({"config": cfg, "telegram_default": false}))).await.unwrap();
    // 這些測試自己呼叫 route／settle 逐步驅動；背景執行器（設定變動會喚醒它）會搶先處理，先停掉。
    aiterm_intake_server::runner::stop(srv.state());
    Rig { srv, pid }
}

impl Rig {
    fn pool(&self) -> &sqlx::SqlitePool {
        &self.srv.state().pools.intake
    }
    async fn item(&self, subject: &str, source: &str, level: Level, status: &str) -> IntakeItem {
        store::insert_item(self.pool(), NewItem { project_id: &self.pid, id: None, source, sender: "line:u0123456789abcdef0123456789abcdef", level, subject, body: "請幫我看", message_id: subject, status })
            .await
            .unwrap()
            .unwrap()
    }
    async fn get(&self, id: &str) -> IntakeItem {
        store::get_item(self.pool(), id).await.unwrap().unwrap()
    }
    async fn coder(&self, name: &str, systems: Option<&str>) -> bs::BoardAgent {
        let a = bs::create_agent(self.pool(), bs::NewAgent { project_id: &self.pid, kind: "coder", name, role: "", prompt_prefix: "", canvas_x: 0.0, canvas_y: 0.0, produces_spec: false, model: None, cli: "claude", created_by: "t" })
            .await
            .unwrap()
            .unwrap();
        if let Some(s) = systems {
            sqlx::query("UPDATE board_agents SET systems = ? WHERE id = ?").bind(s).bind(&a.id).execute(self.pool()).await.unwrap();
        }
        a
    }
    async fn cfg(&self) -> Config {
        aiterm_intake_core::config::load(self.pool(), &self.pid).await
    }
    async fn route(&self) -> usize {
        routing::route_project(self.srv.state(), &self.pid, &self.cfg().await).await
    }
    async fn finish(&self, card_id: &str, outcome: &str, summary: Option<&str>, err: Option<&str>) {
        assert!(bs::claim_card(self.pool(), card_id, "server", 10).await.unwrap());
        assert!(bs::finish_claim(self.pool(), card_id, "server", outcome, summary, err, 20).await.unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_board_route_turns_a_queued_question_into_a_read_only_card_for_the_least_busy_coder() {
    let r = rig(ServerRoute::Board, "", |_| {}).await;
    let a = r.coder("甲", None).await;
    let it = r.item("VPN 連不上", "line", Level::Internal, store::QUEUED).await;
    assert_eq!(r.route().await, 1);
    let got = r.get(&it.id).await;
    assert_eq!((got.status.as_str(), got.route_kind.as_deref()), ("on_board", Some("board")));
    let card = bs::get_card(r.pool(), got.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!((card.status.as_str(), card.agent_id.as_deref(), card.label.as_deref()), ("queued", Some(a.id.as_str()), Some(ir::ASK_LABEL)));
    assert!(card.title.starts_with("提問：") && card.body.contains("<<<INTAKE") && card.body.contains("請幫我看"), "{}", card.body);
    // 同一題不會被建第二張。
    assert_eq!(r.route().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_coder_the_board_route_leaves_the_card_unassigned_on_the_shared_board() {
    let r = rig(ServerRoute::Board, "", |_| {}).await;
    let it = r.item("VPN 連不上", "line", Level::Internal, store::QUEUED).await;
    assert_eq!(r.route().await, 1);
    let card = bs::get_card(r.pool(), r.get(&it.id).await.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!((card.status.as_str(), card.agent_id), ("queued", None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_canvas_route_makes_code_changes_review_chain_bug_cards_and_questions_read_only_ask_cards() {
    let r = rig(ServerRoute::Canvas, "", |c| c.channel_handling.line = aiterm_intake_core::config::Handling::Edit).await;
    let a = r.coder("甲", None).await;
    // 內部＋可改檔案＋已分類為要改程式 → bug 卡（不是唯讀）。
    let bug = r.item("登入壞了", "line", Level::Internal, store::QUEUED).await;
    store::set_kind(r.pool(), &bug.id, "code", None).await.unwrap();
    // 外部客戶一律提問。
    let ask = r.item("請問怎麼設定", "line", Level::External, store::QUEUED).await;
    assert_eq!(r.route().await, 2);
    let (b, q) = (r.get(&bug.id).await, r.get(&ask.id).await);
    assert_eq!((b.route_kind.as_deref(), q.route_kind.as_deref()), (Some("canvas_bug"), Some("canvas_ask")));
    let bc = bs::get_card(r.pool(), b.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
    let qc = bs::get_card(r.pool(), q.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!((bc.label.as_deref(), bc.agent_id.as_deref()), (Some(ir::WORK_LABEL), Some(a.id.as_str())));
    assert_eq!((qc.label.as_deref(), qc.agent_id.as_deref()), (Some(ir::ASK_LABEL), Some(a.id.as_str())));
    assert!(bc.body.contains("重現問題"), "bug 卡內文要有修法指示：{}", bc.body);
    // 唯讀卡不是模組：不審查、不進合併。
    let agents = bs::list_agents(r.pool(), &r.pid).await.unwrap();
    let cards = bs::project_cards(r.pool(), &r.pid).await.unwrap();
    let mods: Vec<&str> = aiterm_intake_core::orchestration::modules(&cards, &agents).iter().map(|c| c.id.as_str()).collect();
    assert_eq!(mods, vec![bc.id.as_str()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_system_route_needs_a_coder_with_that_system_and_says_why_when_there_is_none() {
    let r = rig(ServerRoute::System, "sys1", |_| {}).await;
    // 甲裝的是別的系統：不能被選中（只是「有裝系統」不夠，要是這一個）。
    r.coder("甲", Some("[\"other\"]")).await;
    let it = r.item("查訂單", "line", Level::Internal, store::QUEUED).await;
    assert_eq!(r.route().await, 0);
    let got = r.get(&it.id).await;
    assert_eq!(got.status, "queued", "題目不能被吃掉");
    assert!(got.error.unwrap_or_default().contains("沒有任何 Coder 裝了這個系統連線"));
    let b = r.coder("乙", Some("[\"sys1\"]")).await;
    assert_eq!(r.route().await, 1);
    let got = r.get(&it.id).await;
    assert_eq!(got.route_kind.as_deref(), Some("system"));
    let card = bs::get_card(r.pool(), got.board_task_id.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!((card.agent_id.as_deref(), card.label.as_deref()), (Some(b.id.as_str()), Some(ir::ASK_LABEL)));
    assert!(card.body.contains("請在系統上完成它") && card.body.contains("只把它當成要完成的事項"), "{}", card.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_system_route_without_a_chosen_system_leaves_the_item_alone_with_a_reason() {
    let r = rig(ServerRoute::System, "", |_| {}).await;
    r.coder("乙", Some("[\"sys1\"]")).await;
    let it = r.item("查訂單", "line", Level::Internal, store::QUEUED).await;
    assert_eq!(r.route().await, 0);
    let got = r.get(&it.id).await;
    assert!(got.status == "queued" && got.error.unwrap_or_default().contains("還沒選要用哪個系統"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_card_comes_back_as_a_draft_and_a_failed_one_is_never_auto_sent() {
    let r = rig(ServerRoute::Board, "", |c| {
        c.reply_internal_auto = true;
    })
    .await;
    r.coder("甲", None).await;
    let ok = r.item("題目一", "web", Level::Internal, store::QUEUED).await;
    let bad = r.item("題目二", "web", Level::Internal, store::QUEUED).await;
    assert_eq!(r.route().await, 2);
    // 還沒做完：什麼都不動。
    assert_eq!(routing::settle_all(r.srv.state()).await, 0);
    let (c_ok, c_bad) = (r.get(&ok.id).await.board_task_id.unwrap(), r.get(&bad.id).await.board_task_id.unwrap());
    r.finish(&c_ok, "success", Some("已重開機"), None).await;
    r.finish(&c_bad, "failed", None, Some("Claude Code 失敗")).await;
    assert_eq!(routing::settle_all(r.srv.state()).await, 2);
    let (g_ok, g_bad) = (r.get(&ok.id).await, r.get(&bad.id).await);
    // 成功：試著自動寄出（web 來源要寄信，測試環境沒設信箱所以寄不出，錯誤說明證明真的試過）。
    assert!(g_ok.reply_draft.as_deref().unwrap_or_default().starts_with("已重開機"), "{:?}", g_ok.reply_draft);
    assert!(g_ok.error.unwrap_or_default().contains("自動寄出失敗"), "成功又勾了自動寄出就要試著寄");
    // 失敗：保留草稿、說明原因、不寄。
    assert_eq!(g_bad.status, "draft");
    assert!(g_bad.reply_draft.unwrap_or_default().contains("Claude Code 失敗"));
    assert!(g_bad.error.unwrap_or_default().contains("沒有成功，已保留為草稿"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_auto_reply_a_finished_card_just_becomes_a_clean_draft() {
    let r = rig(ServerRoute::Board, "", |c| {
        c.reply_internal_auto = false;
    })
    .await;
    r.coder("甲", None).await;
    let it = r.item("題目", "web", Level::Internal, store::QUEUED).await;
    r.route().await;
    r.finish(&r.get(&it.id).await.board_task_id.unwrap(), "success", Some("好了"), None).await;
    routing::settle_all(r.srv.state()).await;
    let g = r.get(&it.id).await;
    assert_eq!((g.status.as_str(), g.error), ("draft", None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_card_deleted_by_someone_returns_the_item_to_pending_with_the_reason() {
    let r = rig(ServerRoute::Board, "", |_| {}).await;
    let it = r.item("題目", "web", Level::Internal, store::QUEUED).await;
    r.route().await;
    bs::delete_card(r.pool(), &r.get(&it.id).await.board_task_id.unwrap()).await.unwrap();
    assert_eq!(routing::settle_all(r.srv.state()).await, 1);
    let g = r.get(&it.id).await;
    assert_eq!((g.status.as_str(), g.error.as_deref()), ("pending", Some("看板卡片已不存在")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_stays_the_default_and_does_not_touch_the_board() {
    let r = rig(ServerRoute::Direct, "", |_| {}).await;
    r.coder("甲", None).await;
    let it = r.item("題目", "web", Level::Internal, store::QUEUED).await;
    assert_eq!(r.route().await, 0);
    assert_eq!(r.get(&it.id).await.status, "queued");
    let cards: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM board_cards").fetch_one(r.pool()).await.unwrap();
    assert_eq!(cards, 0);
    // 沒寫 server_route 的舊設定讀進來就是直接處理。
    let old: Config = serde_json::from_str(r#"{"enabled":true,"auto_process":true}"#).unwrap();
    assert_eq!(old.server_route, ServerRoute::Direct);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runner_tick_routes_projects_with_a_server_route_even_when_claude_is_missing() {
    let r = rig(ServerRoute::Board, "", |_| {}).await;
    r.coder("甲", None).await;
    let it = r.item("題目", "web", Level::Internal, store::QUEUED).await;
    // claude 找不到（預設路徑）：直接處理會什麼都不領，但路線掃描不需要它。
    runner::tick_once(r.srv.state()).await;
    assert_eq!(r.get(&it.id).await.status, "on_board");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cards_tell_the_agent_where_the_text_copies_of_office_files_are() {
    let docs = tempfile::tempdir().unwrap();
    std::fs::write(docs.path().join("規定.docx"), aiterm_intake_core::office_hidden::samples::docx("特休七天")).unwrap();
    let p = docs.path().to_string_lossy().to_string();
    let r = rig(ServerRoute::Board, "", |c| c.reference_folders.shared = vec![p]).await;
    let it = r.item("特休幾天", "line", Level::Internal, store::QUEUED).await;
    for _ in 0..60 {
        if r.route().await == 1 {
            break;
        }
    }
    let card = r.get(&it.id).await.board_task_id.unwrap();
    let body = bs::get_card(r.pool(), &card).await.unwrap().unwrap().body;
    assert!(body.contains("【Office 檔的文字版】") && body.contains(&*r.srv.state().office_root().unwrap().to_string_lossy()), "{body}");
}
