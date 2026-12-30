//! 核准卡片：請求的建立與收尾、送卡、按鈕。用假的 Teams API 與宿主。
use super::*;
use crate::config::TeamsApprover;
use crate::rules::Level;
use crate::store::{insert_item, NewItem};
use parking_lot::Mutex;

const NOW: i64 = 1_800_000_000;
const BOSS: &str = "aad-boss";

#[derive(Default)]
struct FakeTeams {
    posted: Mutex<Vec<(CardTarget, Value)>>,
    updated: Mutex<Vec<(CardRef, Value)>>,
    texts: Mutex<Vec<(String, String, usize)>>,
    fail_post: Mutex<Option<String>>,
    fail_update: Mutex<Option<u16>>,
}

#[async_trait::async_trait]
impl TeamsApi for FakeTeams {
    async fn send_reply(&self, _c: &crate::teams_source::ConvRef, _t: &str) -> Result<(), crate::teams_api::TeamsSendError> {
        Ok(())
    }
    async fn test_credentials(&self) -> Result<(), crate::teams_api::TeamsSendError> {
        Ok(())
    }
    async fn post_card(&self, t: &CardTarget, card: &Value) -> Result<CardRef, crate::teams_api::TeamsSendError> {
        if let Some(e) = self.fail_post.lock().clone() {
            return Err(crate::teams_api::TeamsSendError::Blocked(e));
        }
        let mut p = self.posted.lock();
        p.push((t.clone(), card.clone()));
        Ok(CardRef { service_url: "https://smba/".into(), conversation_id: format!("conv-{}", p.len()), message_id: format!("msg-{}", p.len()) })
    }
    async fn post_text(&self, at: &CardRef, text: &str, mentions: &[(String, String)]) -> Result<(), crate::teams_api::TeamsSendError> {
        self.texts.lock().push((at.conversation_id.clone(), text.to_string(), mentions.len()));
        Ok(())
    }
    async fn update_card(&self, at: &CardRef, card: &Value) -> Result<(), crate::teams_api::TeamsSendError> {
        if let Some(status) = *self.fail_update.lock() {
            return Err(crate::teams_api::TeamsSendError::Http { status, detail: String::new() });
        }
        self.updated.lock().push((at.clone(), card.clone()));
        Ok(())
    }
}

type Questions = Arc<Mutex<Vec<AgentQuestion>>>;
type Gates = Arc<Mutex<Vec<Gate>>>;

/// 最後一欄：暫時讀不到的東西（`gate` 狀態、`full` 內容）。
struct FakeApis(Arc<FakeTeams>, Questions, Gates, Mutex<Vec<&'static str>>);
#[async_trait::async_trait]
impl Apis for FakeApis {
    async fn open_questions(&self) -> Vec<AgentQuestion> {
        self.1.lock().iter().filter(|q| q.open).cloned().collect()
    }
    async fn question(&self, key: &str) -> Option<AgentQuestion> {
        self.1.lock().iter().find(|q| q.key == key).cloned()
    }
    async fn open_gates(&self) -> Vec<Gate> {
        self.2.lock().iter().filter(|g| g.open).cloned().collect()
    }
    async fn gate(&self, kind: &str, key: &str) -> Result<Option<Gate>, sqlx::Error> {
        if self.3.lock().contains(&"gate") {
            return Err(sqlx::Error::PoolTimedOut);
        }
        Ok(self.2.lock().iter().find(|g| g.kind == kind && g.key == key).cloned())
    }
    async fn gate_full(&self, kind: &str, key: &str) -> Result<Option<Gate>, sqlx::Error> {
        if self.3.lock().contains(&"full") {
            return Err(sqlx::Error::PoolTimedOut);
        }
        self.gate(kind, key).await
    }
    async fn teams(&self, _bot: &str) -> Option<Arc<dyn TeamsApi>> {
        Some(self.0.clone())
    }
    async fn project_name(&self, _p: &str) -> String {
        "範例科技".into()
    }
}

/// 宿主：直接改狀態，並記下被呼叫的動作。
struct FakeHost {
    pool: SqlitePool,
    calls: Mutex<Vec<String>>,
    send_fails: Mutex<Option<String>>,
    questions: Questions,
    gates: Gates,
}
#[async_trait::async_trait]
impl ApprovalHost for FakeHost {
    async fn approve(&self, id: &str, by: &Approver) -> Result<(), String> {
        self.calls.lock().push(format!("approve {id} {}", by.label()));
        store::approve(&self.pool, id).await.map(|_| ()).map_err(|e| e.to_string())
    }
    async fn reject(&self, id: &str, by: &Approver, reason: &str) -> Result<(), String> {
        self.calls.lock().push(format!("reject {id} {reason}"));
        store::reject_with_note(&self.pool, id, &format!("已由 {} 退回：{reason}", by.label())).await.map(|_| ()).map_err(|e| e.to_string())
    }
    async fn send_reply(&self, id: &str, _by: &Approver) -> Result<(), String> {
        let draft = store::get_item(&self.pool, id).await.unwrap().unwrap().reply_draft.unwrap_or_default();
        self.calls.lock().push(format!("send {id} {draft}"));
        if let Some(e) = self.send_fails.lock().clone() {
            return Err(e);
        }
        store::mark_sent(&self.pool, id).await.map(|_| ()).map_err(|e| e.to_string())
    }
    async fn decide_gate(&self, kind: &str, key: &str, _by: &Approver, all: &[String], approve: bool, reason: &str) -> Result<(), String> {
        self.calls.lock().push(format!("gate {kind} {key} {approve} [{}] {reason}", all.join(",")));
        let mut gs = self.gates.lock();
        let g = gs.iter_mut().find(|g| g.key == key).ok_or("沒有")?;
        g.open = false;
        Ok(())
    }
    async fn answer_question(&self, key: &str, by: &Approver, text: &str) -> Result<(), String> {
        self.calls.lock().push(format!("answer {key} {text}"));
        let mut qs = self.questions.lock();
        let q = qs.iter_mut().find(|q| q.key == key && q.open).ok_or("已回答")?;
        q.open = false;
        q.answer = Some(text.into());
        q.answered_by = Some(by.label());
        Ok(())
    }
    async fn revise(&self, id: &str, _by: &Approver, instruction: &str) -> Result<(), String> {
        self.calls.lock().push(format!("revise {id} {instruction}"));
        store::request_revision(&self.pool, id, instruction).await.map(|_| ()).map_err(|e| e.to_string())
    }
    async fn reject_reply(&self, id: &str, _by: &Approver, reason: &str) -> Result<(), String> {
        self.calls.lock().push(format!("reject_reply {id} {reason}"));
        store::reject_reply(&self.pool, id, reason).await.map(|_| ()).map_err(|e| e.to_string())
    }
}

struct Fx {
    pool: SqlitePool,
    teams: Arc<FakeTeams>,
    apis: Arc<FakeApis>,
    host: Arc<FakeHost>,
    questions: Questions,
    gates: Gates,
}

async fn fx(mode: TeamsApproval) -> Fx {
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
    store::init_schema(&pool).await.unwrap();
    let cfg = Config {
        teams_approval: mode,
        teams_approval_channel: "19:rev".into(),
        teams_approvers: vec![TeamsApprover { address: format!("teams:{BOSS}"), name: "張經理".into(), high_risk: false }, TeamsApprover { address: "teams:aad-quiet".into(), name: "李副理".into(), high_risk: false }],
        ..Config::default()
    };
    config::save(&pool, "p1", &cfg).await.unwrap();
    // 頻道與張經理都被 Bot 看過；李副理沒有。
    let seen = json!({"type":"message","serviceUrl":"https://smba/","from":{"id":"29:boss","aadObjectId":BOSS,"name":"張經理"},
        "conversation":{"id":"19:rev;messageid=1"},"channelData":{"tenant":{"id":"t1"},"channel":{"id":"19:rev","name":"審核"}}});
    teams_directory::record(&pool, "default", &seen, NOW - 100).await.unwrap();
    let teams = Arc::new(FakeTeams::default());
    let questions: Questions = Arc::default();
    let gates: Gates = Arc::default();
    let apis = Arc::new(FakeApis(teams.clone(), questions.clone(), gates.clone(), Mutex::default()));
    let host = Arc::new(FakeHost { pool: pool.clone(), calls: Mutex::default(), send_fails: Mutex::default(), questions: questions.clone(), gates: gates.clone() });
    Fx { pool, teams, apis, host, questions, gates }
}

async fn item(p: &SqlitePool, id: &str, status: &str, updated_at: i64) {
    insert_item(p, NewItem { project_id: "p1", id: Some(id), source: "email", sender: "wang@example.com", level: Level::External, subject: "VPN", body: "連不上", message_id: id, status }).await.unwrap().unwrap();
    sqlx::query("UPDATE intake_items SET updated_at = ?, reply_draft = CASE WHEN status = 'draft' THEN '請重開 VPN' ELSE reply_draft END WHERE id = ?").bind(updated_at).bind(id).execute(p).await.unwrap();
}

fn press(req: &Request, verb: &str, who: &str, extra: Value) -> Value {
    let mut data = json!({"req": req.id, "v": req.version});
    if let Value::Object(m) = extra {
        for (k, v) in m {
            data[k] = v;
        }
    }
    json!({"type":"invoke","name":"adaptiveCard/action","from":{"aadObjectId":who,"name":"張經理"},"value":{"action":{"type":"Action.Execute","verb":verb,"data":data}}})
}

async fn only_request(p: &SqlitePool) -> Request {
    let v: Vec<Request> = sqlx::query_as("SELECT * FROM approval_requests").fetch_all(p).await.unwrap();
    assert_eq!(v.len(), 1, "{v:?}");
    v.into_iter().next().unwrap()
}

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn a_new_pending_item_gets_one_card_in_the_review_channel_and_old_ones_none() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "new", store::PENDING, NOW - 10).await;
    item(&f.pool, "old", store::PENDING, NOW - RECENT_SECS - 10).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    let posted = f.teams.posted.lock().clone();
    assert_eq!(posted.len(), 1, "只送一次、只送新的");
    assert_eq!(posted[0].0, CardTarget::Channel { service_url: "https://smba/".into(), channel_id: "19:rev".into(), tenant: "t1".into() });
    assert!(posted[0].1.to_string().contains("📋 待核准｜範例科技"));
    assert_eq!(only_request(&f.pool).await.target_id, "new");
}

#[tokio::test]
async fn a_draft_waits_a_few_seconds_before_its_card() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 2).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    assert!(f.teams.posted.lock().is_empty());
    tick(&f.pool, f.apis.as_ref(), NOW + 5).await.unwrap();
    assert!(f.teams.posted.lock()[0].1.to_string().contains("✉️ 回覆待寄出"));
}

#[tokio::test]
async fn personal_mode_sends_to_each_reachable_approver_and_notes_who_is_missing() {
    let f = fx(TeamsApproval::Personal).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let posted = f.teams.posted.lock().clone();
    assert_eq!(posted.len(), 1);
    assert!(matches!(&posted[0].0, CardTarget::Person { user_id, conv: None, .. } if user_id == "29:boss"));
    assert!(delivery_error(&f.pool, "p1").await.unwrap().contains("李副理"));
}

#[tokio::test]
async fn a_failed_delivery_is_retried_after_five_minutes_not_every_tick() {
    let f = fx(TeamsApproval::Channel).await;
    *f.teams.fail_post.lock() = Some("not in team".into());
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    assert!(delivery_error(&f.pool, "p1").await.unwrap().contains("not in team"));
    *f.teams.fail_post.lock() = None;
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    assert!(f.teams.posted.lock().is_empty());
    tick(&f.pool, f.apis.as_ref(), NOW + RETRY_SECS).await.unwrap();
    assert_eq!(f.teams.posted.lock().len(), 1);
    assert_eq!(delivery_error(&f.pool, "p1").await, None, "成功後清掉");
}

#[tokio::test]
async fn handling_it_in_aiterm_closes_the_request_and_updates_the_card() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    store::approve(&f.pool, "a").await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    let r = only_request(&f.pool).await;
    assert_eq!((r.status.as_str(), r.outcome.as_deref(), r.synced_version), ("done", Some("elsewhere"), r.version));
    let up = f.teams.updated.lock().clone();
    assert_eq!(up.len(), 1);
    assert!(up[0].1.to_string().contains("已在 AITerm 處理（目前：待處理）") && up[0].1.get("actions").is_none());
}

#[tokio::test]
async fn editing_the_draft_in_aiterm_redraws_the_card() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 10).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    store::update_draft(&f.pool, "d", "改過的回覆").await.unwrap();
    sqlx::query("UPDATE intake_items SET updated_at = ? WHERE id = 'd'").bind(NOW + 1).execute(&f.pool).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    assert!(f.teams.updated.lock()[0].1.to_string().contains("改過的回覆"));
    assert_eq!(only_request(&f.pool).await.status, "open");
}

#[tokio::test]
async fn turning_the_feature_off_cancels_open_cards() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    config::save(&f.pool, "p1", &Config::default()).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    assert_eq!(only_request(&f.pool).await.status, "cancelled");
    assert!(f.teams.updated.lock()[0].1.to_string().contains("已關閉 Teams 核准卡片"));
}

#[tokio::test]
async fn an_approver_approves_and_every_card_shows_who_did_it() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "approve", BOSS, json!({})), NOW + 5).await;
    assert_eq!(resp["type"], "application/vnd.microsoft.card.adaptive");
    assert!(resp["value"].to_string().contains("✅ 張經理 於"), "{resp}");
    assert_eq!(store::get_item(&f.pool, "a").await.unwrap().unwrap().status, store::QUEUED);
    assert_eq!(f.host.calls.lock().clone(), vec!["approve a Teams:張經理".to_string()]);
    settle().await;
    assert!(f.teams.updated.lock().last().unwrap().1.to_string().contains("✅ 張經理"));
    // 之後的同步不會把它改回「在 AITerm 處理」。
    tick(&f.pool, f.apis.as_ref(), NOW + 9).await.unwrap();
    assert_eq!(only_request(&f.pool).await.outcome.as_deref(), Some("approved"));
}

#[tokio::test]
async fn someone_not_on_the_list_changes_nothing() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "approve", "aad-stranger", json!({})), NOW).await;
    assert_eq!(resp, message_response("你不在這個專案的核准人名單，無法處理這張卡片。"));
    assert_eq!(store::get_item(&f.pool, "a").await.unwrap().unwrap().status, store::PENDING);
    assert!(f.host.calls.lock().is_empty());
}

#[tokio::test]
async fn an_old_card_or_a_second_press_does_nothing_twice() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let first = press(&r, "approve", BOSS, json!({}));
    let (a, b) = tokio::join!(
        handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &first, NOW),
        handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &first, NOW)
    );
    assert_eq!(f.host.calls.lock().len(), 1, "同時按兩次只執行一次：{a} {b}");
    let again = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &first, NOW + 60).await;
    assert!(again["value"].to_string().contains("✅ 張經理"), "舊卡片按下去只看到最新狀態");
    assert_eq!(f.host.calls.lock().len(), 1);
}

#[tokio::test]
async fn rejecting_needs_a_reason_which_is_kept() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let none = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "reject", BOSS, json!({"reason": "  "})), NOW).await;
    assert_eq!(none, message_response("請填寫退回原因。"));
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "reject", BOSS, json!({"reason": "不是我們的服務"})), NOW).await;
    assert!(resp["value"].to_string().contains("退回：不是我們的服務"));
    let it = store::get_item(&f.pool, "a").await.unwrap().unwrap();
    assert_eq!((it.status.as_str(), it.error.as_deref()), (store::REJECTED, Some("已由 Teams:張經理 退回：不是我們的服務")));
}

#[tokio::test]
async fn sending_drops_unticked_files_saves_an_edit_and_reports_the_result_on_every_card() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 10).await;
    let dir = tempfile::tempdir().unwrap();
    let keep = reply_files::add(&f.pool, dir.path(), "d", "staff", true, "keep.txt", b"k").await.unwrap();
    let drop = reply_files::add(&f.pool, dir.path(), "d", "ai", true, "drop.txt", b"d").await.unwrap();
    sqlx::query("UPDATE intake_items SET updated_at = ? WHERE id = 'd'").bind(NOW - 10).execute(&f.pool).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let extra = json!({"draft": "改過：請重開 VPN", format!("file:{}", keep.id): "true", format!("file:{}", drop.id): "false"});
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "edit_send", BOSS, extra), NOW).await;
    assert!(resp["value"].to_string().contains("正在處理"), "先回處理中：{resp}");
    settle().await;
    assert_eq!(f.host.calls.lock().clone(), vec!["send d 改過：請重開 VPN".to_string()]);
    let left: Vec<String> = reply_files::list(&f.pool, "d").await.unwrap().into_iter().map(|x| x.display_name).collect();
    assert_eq!(left, vec!["keep.txt"]);
    let r = only_request(&f.pool).await;
    assert_eq!((r.status.as_str(), r.outcome.as_deref(), r.edited), ("done", Some("sent"), true));
    assert!(f.teams.updated.lock().last().unwrap().1.to_string().contains("寄出（修改過）"));
}

#[tokio::test]
async fn a_failed_send_reopens_the_card_with_the_error_and_buttons() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 10).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    *f.host.send_fails.lock() = Some("Bot 被封鎖".into());
    let r = only_request(&f.pool).await;
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "send", BOSS, json!({})), NOW).await;
    settle().await;
    let r2 = only_request(&f.pool).await;
    assert_eq!((r2.status.as_str(), r2.last_error.as_deref()), ("open", Some("Bot 被封鎖")));
    assert!(r2.version > r.version, "舊卡片的按鈕不再有效");
    let last = f.teams.updated.lock().last().unwrap().1.clone();
    assert!(last.to_string().contains("⚠️ Bot 被封鎖") && last.get("actions").is_some());
    // 修好後用新卡片再按一次就寄出。
    *f.host.send_fails.lock() = None;
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r2, "send", BOSS, json!({})), NOW + 10).await;
    settle().await;
    assert_eq!(only_request(&f.pool).await.outcome.as_deref(), Some("sent"));
}

#[tokio::test]
async fn a_reply_can_be_rejected_without_sending() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 10).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let wrong = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "approve", BOSS, json!({})), NOW).await;
    assert_eq!(wrong, message_response("這張卡片不支援這個動作。"));
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "reject_reply", BOSS, json!({"reason": "答錯了"})), NOW).await;
    assert_eq!(store::get_item(&f.pool, "d").await.unwrap().unwrap().status, store::REJECTED);
    assert_eq!(f.host.calls.lock().clone(), vec!["reject_reply d 答錯了".to_string()]);
}

#[tokio::test]
async fn a_send_cut_off_by_a_restart_is_reopened_later() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 10).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    sqlx::query("UPDATE approval_requests SET status = 'busy', decided_at = ?").bind(NOW).execute(&f.pool).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 60).await.unwrap();
    assert_eq!(only_request(&f.pool).await.status, "busy", "還在時限內");
    tick(&f.pool, f.apis.as_ref(), NOW + BUSY_STALE_SECS + 1).await.unwrap();
    let r = only_request(&f.pool).await;
    assert_eq!(r.status, "open");
    assert!(r.last_error.unwrap().contains("沒有完成"));
}

// ───────── 第二階段 ─────────

#[tokio::test]
async fn asking_ai_to_rewrite_requeues_the_draft_and_a_new_draft_gets_a_new_card() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 10).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let none = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "rewrite", BOSS, json!({"instruction": " "})), NOW).await;
    assert_eq!(none, message_response("請說明要怎麼改。"));
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "rewrite", BOSS, json!({"instruction": "加上重開機步驟"})), NOW).await;
    assert!(resp["value"].to_string().contains("要求 AI 重寫：加上重開機步驟"), "{resp}");
    let it = store::get_item(&f.pool, "d").await.unwrap().unwrap();
    assert_eq!(it.status, store::QUEUED);
    assert!(it.revise_note.unwrap().contains("加上重開機步驟"));
    // AI 交出新草稿：出一張新卡片。
    sqlx::query("UPDATE intake_items SET status = 'draft', reply_draft = '新的回覆', revise_note = NULL, updated_at = ? WHERE id = 'd'").bind(NOW + 100).execute(&f.pool).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 110).await.unwrap();
    let posted = f.teams.posted.lock().clone();
    assert_eq!(posted.len(), 2);
    assert!(posted[1].1.to_string().contains("新的回覆"));
}

#[tokio::test]
async fn an_unhandled_card_is_reminded_at_most_three_times() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 59 * 60).await.unwrap();
    assert!(f.teams.texts.lock().is_empty());
    for k in 1..=5 {
        tick(&f.pool, f.apis.as_ref(), NOW + k * 3600 + 1).await.unwrap();
    }
    let texts = f.teams.texts.lock().clone();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[0].1.contains("已經等了 60 分鐘") && texts[0].0 == "conv-1");
}

#[tokio::test]
async fn escalation_sends_the_card_to_the_escalation_list_once_and_they_can_press_it() {
    let f = fx(TeamsApproval::Channel).await;
    let mut cfg = config::load(&f.pool, "p1").await;
    cfg.teams_approval_escalate_mins = 30;
    cfg.teams_approval_escalate_to = vec![TeamsApprover { address: "teams:aad-vp".into(), name: "陳協理".into(), high_risk: false }];
    config::save(&f.pool, "p1", &cfg).await.unwrap();
    let dm = json!({"type":"message","serviceUrl":"https://smba/","from":{"id":"29:vp","aadObjectId":"aad-vp","name":"陳協理"},"conversation":{"id":"a:vp","conversationType":"personal","tenantId":"t1"}});
    teams_directory::record(&f.pool, "default", &dm, NOW).await.unwrap();
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 30 * 60).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 40 * 60).await.unwrap();
    let posted = f.teams.posted.lock().clone();
    assert_eq!(posted.len(), 2, "頻道一張＋升級一張，只升級一次");
    assert!(matches!(&posted[1].0, CardTarget::Person { conv: Some(c), .. } if c == "a:vp"));
    let r = only_request(&f.pool).await;
    let mut p = press(&r, "approve", "aad-vp", json!({}));
    p["from"]["name"] = json!("陳協理");
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &p, NOW + 41 * 60).await;
    assert_eq!(store::get_item(&f.pool, "a").await.unwrap().unwrap().status, store::QUEUED, "升級名單的人也能按");
}

#[tokio::test]
async fn the_daily_digest_goes_out_once_a_day_after_its_time_when_cards_are_waiting() {
    use chrono::TimeZone;
    let f = fx(TeamsApproval::Channel).await;
    // 以宿主時區的今天 09:00 為準。
    let day = chrono::Local.timestamp_opt(NOW, 0).unwrap().date_naive();
    let nine = chrono::Local.from_local_datetime(&day.and_hms_opt(9, 0, 0).unwrap()).single().unwrap().timestamp();
    let mut cfg = config::load(&f.pool, "p1").await;
    cfg.teams_approval_digest = "09:00".into();
    cfg.teams_approval_remind_mins = 0;
    config::save(&f.pool, "p1", &cfg).await.unwrap();
    item(&f.pool, "a", store::PENDING, nine - 3600).await;
    tick(&f.pool, f.apis.as_ref(), nine - 3000).await.unwrap();
    assert_eq!(f.teams.posted.lock().len(), 1, "只有核准卡片，還沒到摘要時間");
    tick(&f.pool, f.apis.as_ref(), nine + 60).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), nine + 600).await.unwrap();
    let posted = f.teams.posted.lock().clone();
    assert_eq!(posted.len(), 2, "當天只送一次");
    let s = posted[1].1.to_string();
    assert!(s.contains("還有 1 張卡片在等") && s.contains("範例科技｜待核准｜wang@example.com：VPN"), "{s}");
}

// ───────── 第三階段：Agent 中途問人 ─────────

fn question(key: &str) -> AgentQuestion {
    AgentQuestion { key: key.into(), project_id: "p1".into(), label: "Q-7".into(), card_title: "登入頁改版".into(), agent: Some("工程師".into()), question: "要用哪個方案？".into(),
        options: vec!["A 方案".into(), "B 方案".into()], recommended: Some("A 方案".into()), context: None, open: true, answer: None, answered_by: None, created_at: NOW, high_risk: false }
}

#[tokio::test]
async fn an_agent_question_gets_a_card_and_an_option_button_answers_it() {
    let f = fx(TeamsApproval::Channel).await;
    f.questions.lock().push(question("proj:7"));
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let card = f.teams.posted.lock()[0].1.clone();
    assert!(card.to_string().contains("❓ Agent 需要你決定｜範例科技"));
    let r = only_request(&f.pool).await;
    assert_eq!((r.kind.as_str(), r.target_id.as_str()), (KIND_QUESTION, "proj:7"));
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "answer", BOSS, json!({"choice": 1})), NOW + 5).await;
    assert!(resp["value"].to_string().contains("正在回答"), "交回答案在背景做，先回處理中：{resp}");
    settle().await;
    assert!(f.teams.updated.lock().last().unwrap().1.to_string().contains("回答：B 方案"));
    assert_eq!(f.host.calls.lock().clone(), vec!["answer proj:7 B 方案".to_string()]);
    tick(&f.pool, f.apis.as_ref(), NOW + 9).await.unwrap();
    assert_eq!(only_request(&f.pool).await.outcome.as_deref(), Some("answered"), "回答後不會被改成「在 AITerm 回答」");
}

#[tokio::test]
async fn a_free_answer_needs_text_and_answering_in_aiterm_closes_the_card() {
    let f = fx(TeamsApproval::Channel).await;
    f.questions.lock().push(question("proj:7"));
    f.questions.lock().push(question("proj:8"));
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let reqs: Vec<Request> = sqlx::query_as("SELECT * FROM approval_requests ORDER BY target_id").fetch_all(&f.pool).await.unwrap();
    let empty = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&reqs[0], "answer", BOSS, json!({"answer_text": "  "})), NOW).await;
    assert_eq!(empty, message_response("請寫下回答。"));
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&reqs[0], "answer", BOSS, json!({"answer_text": "兩個都不要，先問客戶"})), NOW).await;
    settle().await;
    assert_eq!(f.questions.lock()[0].answer.as_deref(), Some("兩個都不要，先問客戶"));
    // 第二題在 AITerm 回答了。
    {
        let mut qs = f.questions.lock();
        qs[1].open = false;
        qs[1].answer = Some("A 方案".into());
        qs[1].answered_by = Some("小華".into());
    }
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    let last = f.teams.updated.lock().iter().rev().find(|(c, _)| c.conversation_id == "conv-2").unwrap().1.to_string();
    assert!(last.contains("已在 AITerm 回答：A 方案（小華）"), "{last}");
}

// ───────── 第四階段：高風險 ─────────

fn gate() -> Gate {
    Gate { kind: KIND_DB_WRITE.into(), key: "9".into(), project_id: "p1".into(), title: "資料庫寫入：ERP".into(), facts: vec![("連線".into(), "ERP".into())], detail: "UPDATE orders SET x = 1".into(), can_reject: true, open: true, closed_note: None, created_at: NOW, ..Default::default() }
}

async fn high_risk(f: &Fx, two: bool) {
    let mut cfg = config::load(&f.pool, "p1").await;
    cfg.teams_approvers = vec![
        TeamsApprover { address: format!("teams:{BOSS}"), name: "張經理".into(), high_risk: true },
        TeamsApprover { address: "teams:aad-cto".into(), name: "林技術長".into(), high_risk: true },
        TeamsApprover { address: "teams:aad-staff".into(), name: "小王".into(), high_risk: false },
    ];
    cfg.teams_approval_two_person = two;
    config::save(&f.pool, "p1", &cfg).await.unwrap();
}

fn press_as(r: &Request, verb: &str, who: &str, name: &str, extra: Value) -> Value {
    let mut p = press(r, verb, who, extra);
    p["from"]["name"] = json!(name);
    p
}

#[tokio::test]
async fn a_high_risk_gate_needs_a_high_risk_approver() {
    let f = fx(TeamsApproval::Channel).await;
    high_risk(&f, false).await;
    f.gates.lock().push(gate());
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    assert!(f.teams.posted.lock()[0].1.to_string().contains("🛡️ 高風險｜範例科技"));
    let r = only_request(&f.pool).await;
    let no = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press_as(&r, "gate_approve", "aad-staff", "小王", json!({})), NOW).await;
    assert_eq!(no, message_response("這是高風險動作，只有勾選「可核准高風險」的核准人能處理。"));
    let ok = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_approve", BOSS, json!({})), NOW).await;
    assert!(ok["value"].to_string().contains("正在處理"), "{ok}");
    settle().await;
    assert!(f.teams.updated.lock().last().unwrap().1.to_string().contains("✅ 張經理 於"));
    assert_eq!(f.host.calls.lock().clone(), vec!["gate db_write 9 true [張經理] ".to_string()]);
}

#[tokio::test]
async fn two_person_approval_waits_for_a_second_different_approver_even_on_an_older_card() {
    let f = fx(TeamsApproval::Channel).await;
    high_risk(&f, true).await;
    f.gates.lock().push(gate());
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let first = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_approve", BOSS, json!({})), NOW).await;
    assert!(first["value"].to_string().contains("已核准：張經理；還需要 1 位"), "{first}");
    let again = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_approve", BOSS, json!({})), NOW + 1).await;
    assert!(again["value"].to_string().contains("還需要 1 位"), "同一人按兩次不算兩票：{again}");
    assert!(f.host.calls.lock().is_empty());
    // 第二位按的是還沒更新的舊卡片（版本 1）。
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press_as(&r, "gate_approve", "aad-cto", "林技術長", json!({})), NOW + 2).await;
    settle().await;
    assert!(f.teams.updated.lock().last().unwrap().1.to_string().contains("✅ 張經理、林技術長 於"));
    assert_eq!(f.host.calls.lock().clone(), vec!["gate db_write 9 true [張經理,林技術長] ".to_string()]);
}

#[tokio::test]
async fn one_high_risk_approver_can_reject_with_a_reason_and_aiterm_handling_closes_the_card() {
    let f = fx(TeamsApproval::Channel).await;
    high_risk(&f, true).await;
    f.gates.lock().push(gate());
    let mut g2 = gate();
    g2.key = "10".into();
    f.gates.lock().push(g2);
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let reqs: Vec<Request> = sqlx::query_as("SELECT * FROM approval_requests ORDER BY target_id DESC").fetch_all(&f.pool).await.unwrap();
    assert_eq!(reqs[0].target_id, "9");
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&reqs[0], "gate_reject", BOSS, json!({"reason": "會鎖表"})), NOW).await;
    settle().await;
    assert_eq!(f.host.calls.lock().clone(), vec!["gate db_write 9 false [張經理] 會鎖表".to_string()]);
    {
        let mut gs = f.gates.lock();
        gs[1].open = false;
        gs[1].closed_note = Some("已在 AITerm 核准並執行".into());
    }
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    assert!(f.teams.updated.lock().iter().any(|(c, card)| c.conversation_id == "conv-2" && card.to_string().contains("已在 AITerm 核准並執行")));
}

#[tokio::test]
async fn a_high_risk_question_is_only_for_high_risk_approvers() {
    let f = fx(TeamsApproval::Channel).await;
    high_risk(&f, false).await;
    let mut q = question("proj:3");
    q.high_risk = true;
    f.questions.lock().push(q);
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let no = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press_as(&r, "answer", "aad-staff", "小王", json!({"choice": 0})), NOW).await;
    assert_eq!(no["type"], "application/vnd.microsoft.activity.message");
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "answer", BOSS, json!({"choice": 0})), NOW).await;
    settle().await;
    assert_eq!(f.host.calls.lock().len(), 1);
}

// ───────── 審查後補的回歸測試 ─────────

#[tokio::test]
async fn a_high_risk_question_also_needs_two_approvals_for_its_approve_option_but_one_for_reject() {
    let f = fx(TeamsApproval::Channel).await;
    high_risk(&f, true).await;
    for k in ["db:1", "db:2"] {
        let mut q = question(k);
        q.options = vec!["核准執行".into(), "拒絕".into()];
        q.high_risk = true;
        f.questions.lock().push(q);
    }
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let reqs: Vec<Request> = sqlx::query_as("SELECT * FROM approval_requests ORDER BY target_id").fetch_all(&f.pool).await.unwrap();
    let first = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&reqs[0], "answer", BOSS, json!({"choice": 0})), NOW).await;
    assert!(first["value"].to_string().contains("「核准執行」已有：張經理；還需要 1 位"), "{first}");
    assert!(f.host.calls.lock().is_empty(), "一票不夠");
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press_as(&reqs[0], "answer", "aad-cto", "林技術長", json!({"choice": 0})), NOW).await;
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&reqs[1], "answer", BOSS, json!({"choice": 1})), NOW).await;
    settle().await;
    assert_eq!(f.host.calls.lock().clone(), vec!["answer db:1 核准執行".to_string(), "answer db:2 拒絕".to_string()], "拒絕一位就夠");
}

#[tokio::test]
async fn a_file_added_in_aiterm_redraws_the_card_and_an_old_card_cannot_send_it() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "d", store::DRAFT, NOW - 10).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let dir = tempfile::tempdir().unwrap();
    reply_files::add(&f.pool, dir.path(), "d", "staff", true, "salary.xlsx", b"x").await.unwrap();
    // 迴圈還沒跑之前就按了舊卡片：不寄，改給最新的卡片。
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "send", BOSS, json!({})), NOW + 1).await;
    assert!(resp["value"].to_string().contains("salary.xlsx"), "{resp}");
    assert!(f.host.calls.lock().is_empty());
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    assert!(only_request(&f.pool).await.version > r.version + 1, "迴圈也因為附件變動而重畫");
}

#[tokio::test]
async fn a_gate_that_waits_again_later_gets_a_new_card_and_failed_votes_do_not_carry_over() {
    let f = fx(TeamsApproval::Channel).await;
    high_risk(&f, true).await;
    f.gates.lock().push(gate());
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    *f.host.send_fails.lock() = None;
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_approve", BOSS, json!({})), NOW).await;
    let votes_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approval_votes").fetch_one(&f.pool).await.unwrap();
    assert_eq!(votes_before, 1);
    reopen(&f.pool, &r.id, "合併衝突").await.unwrap();
    let votes_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approval_votes").fetch_one(&f.pool).await.unwrap();
    assert_eq!(votes_after, 0, "沒做成就重新核准");
    // 在 AITerm 處理完，之後同一個關卡又在等（例如重做後再待合併）。
    f.gates.lock()[0].open = false;
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    {
        let mut gs = f.gates.lock();
        gs[0].open = true;
        gs[0].created_at = NOW + 100;
    }
    tick(&f.pool, f.apis.as_ref(), NOW + 103).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approval_requests WHERE status = 'open'").fetch_one(&f.pool).await.unwrap();
    assert_eq!(n, 1, "再等一次就再出一張");
    assert_eq!(f.teams.posted.lock().len(), 2);
}

#[tokio::test]
async fn card_updates_that_keep_failing_back_off_then_give_up_and_deleted_posts_are_dropped() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    *f.teams.fail_update.lock() = Some(500);
    store::approve(&f.pool, "a").await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    assert_eq!(only_request(&f.pool).await.sync_fail, 1);
    tick(&f.pool, f.apis.as_ref(), NOW + 6).await.unwrap();
    assert_eq!(only_request(&f.pool).await.sync_fail, 1, "30 秒內不再試");
    let mut t = NOW + 6;
    for _ in 0..10 {
        t += 400;
        tick(&f.pool, f.apis.as_ref(), t).await.unwrap();
    }
    let r = only_request(&f.pool).await;
    assert_eq!((r.synced_version, r.sync_fail), (r.version, 0), "失敗太多次就放棄");
    // 貼文被刪掉（404）：那張卡片不再更新。
    item(&f.pool, "b", store::PENDING, t).await;
    tick(&f.pool, f.apis.as_ref(), t).await.unwrap();
    *f.teams.fail_update.lock() = Some(404);
    store::approve(&f.pool, "b").await.unwrap();
    tick(&f.pool, f.apis.as_ref(), t + 3).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approval_cards c JOIN approval_requests r ON r.id = c.request_id WHERE r.target_id = 'b'").fetch_one(&f.pool).await.unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn the_escalation_list_can_only_act_once_the_card_was_escalated() {
    let f = fx(TeamsApproval::Channel).await;
    let mut cfg = config::load(&f.pool, "p1").await;
    cfg.teams_approval_escalate_mins = 0;
    cfg.teams_approval_escalate_to = vec![TeamsApprover { address: "teams:aad-vp".into(), name: "陳協理".into(), high_risk: false }];
    config::save(&f.pool, "p1", &cfg).await.unwrap();
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let r = only_request(&f.pool).await;
    let resp = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press_as(&r, "approve", "aad-vp", "陳協理", json!({})), NOW).await;
    assert_eq!(resp, message_response("你不在這個專案的核准人名單，無法處理這張卡片。"));
}

#[tokio::test]
async fn a_card_that_arrives_late_is_reminded_once_not_in_a_burst() {
    let f = fx(TeamsApproval::Channel).await;
    *f.teams.fail_post.lock() = Some("not yet".into());
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    *f.teams.fail_post.lock() = None;
    // 五小時後才送到。
    tick(&f.pool, f.apis.as_ref(), NOW + 5 * 3600).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 5 * 3600 + 3).await.unwrap();
    assert!(f.teams.texts.lock().is_empty(), "剛送到不提醒");
    tick(&f.pool, f.apis.as_ref(), NOW + 6 * 3600 + 5).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 6 * 3600 + 8).await.unwrap();
    assert_eq!(f.teams.texts.lock().len(), 1);
}

#[tokio::test]
async fn turning_cards_off_and_on_again_sends_a_new_card_for_items_still_waiting() {
    let f = fx(TeamsApproval::Channel).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let on = config::load(&f.pool, "p1").await;
    config::save(&f.pool, "p1", &Config::default()).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 3).await.unwrap();
    config::save(&f.pool, "p1", &on).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 6).await.unwrap();
    assert_eq!(f.teams.posted.lock().len(), 2);
}

#[tokio::test]
async fn an_approver_who_becomes_reachable_later_still_gets_the_card() {
    let f = fx(TeamsApproval::Personal).await;
    item(&f.pool, "a", store::PENDING, NOW).await;
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    assert_eq!(f.teams.posted.lock().len(), 1, "只有張經理收得到");
    let dm = json!({"type":"message","serviceUrl":"https://smba/","from":{"id":"29:quiet","aadObjectId":"aad-quiet","name":"李副理"},"conversation":{"id":"a:quiet","conversationType":"personal","tenantId":"t1"}});
    teams_directory::record(&f.pool, "default", &dm, NOW + 10).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 20).await.unwrap();
    assert_eq!(f.teams.posted.lock().len(), 1, "5 分鐘內不重試");
    tick(&f.pool, f.apis.as_ref(), NOW + RETRY_SECS + 1).await.unwrap();
    let posted = f.teams.posted.lock().clone();
    assert_eq!(posted.len(), 2);
    assert!(matches!(&posted[1].0, CardTarget::Person { conv: Some(c), .. } if c == "a:quiet"));
    tick(&f.pool, f.apis.as_ref(), NOW + 2 * RETRY_SECS + 2).await.unwrap();
    assert_eq!(f.teams.posted.lock().len(), 2, "已經有的不重送");
}

// ───────── 工單 ─────────

fn order_gate(kind: &str) -> Gate {
    Gate { kind: kind.into(), key: "o1@sha1".into(), project_id: "p1".into(), title: "工單：加上運費".into(), detail: "# 目標\n加上運費".into(), can_reject: true, open: true, created_at: NOW - 3 * 24 * 3600, no_approve: (kind == KIND_ORDER_MERGE).then(|| "請回 AITerm 看過差異".to_string()), ..Default::default() }
}

#[tokio::test]
async fn any_listed_approver_can_approve_a_spec_that_has_waited_for_days_even_with_two_person_approval_on() {
    let f = fx(TeamsApproval::Channel).await;
    high_risk(&f, true).await;
    f.gates.lock().push(order_gate(KIND_ORDER_SPEC));
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let card = f.teams.posted.lock()[0].1.to_string();
    assert!(card.contains("📋 規格待核准｜範例科技") && card.contains("**目標**") && !card.contains("高風險"), "{card}");
    let r = only_request(&f.pool).await;
    let ok = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press_as(&r, "gate_approve", "aad-staff", "小王", json!({})), NOW).await;
    assert!(ok["value"].to_string().contains("正在處理"), "{ok}");
    settle().await;
    assert_eq!(f.host.calls.lock().clone(), vec!["gate order_spec o1@sha1 true [小王] ".to_string()]);
}

#[tokio::test]
async fn a_merge_card_has_no_approve_button_and_a_forged_press_is_refused_but_it_can_be_sent_back() {
    let f = fx(TeamsApproval::Channel).await;
    f.gates.lock().push(order_gate(KIND_ORDER_MERGE));
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let card = f.teams.posted.lock()[0].1.to_string();
    assert!(!card.contains("gate_approve") && card.contains("gate_reject") && card.contains("請回 AITerm 看過差異"), "{card}");
    let r = only_request(&f.pool).await;
    let no = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_approve", BOSS, json!({})), NOW).await;
    assert_eq!(no, message_response("請回 AITerm 看過差異"));
    assert!(f.host.calls.lock().is_empty());
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_reject", BOSS, json!({"reason": "少了離島"})), NOW).await;
    settle().await;
    assert_eq!(f.host.calls.lock().clone(), vec!["gate order_merge o1@sha1 false [張經理] 少了離島".to_string()]);
}

#[tokio::test]
async fn a_moment_of_unreadable_state_neither_closes_the_card_nor_posts_one_that_cannot_be_approved() {
    let f = fx(TeamsApproval::Channel).await;
    f.gates.lock().push(order_gate(KIND_ORDER_SPEC));
    f.apis.3.lock().push("full");
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    assert!(f.teams.posted.lock().is_empty(), "讀不到內容就先不送");
    assert!(delivery_error(&f.pool, "p1").await.unwrap().contains("讀不到"));
    f.apis.3.lock().clear();
    tick(&f.pool, f.apis.as_ref(), NOW + RETRY_SECS).await.unwrap();
    assert!(f.teams.posted.lock()[0].1.to_string().contains("gate_approve"));
    assert_eq!(delivery_error(&f.pool, "p1").await, None);

    f.apis.3.lock().push("gate");
    tick(&f.pool, f.apis.as_ref(), NOW + 400).await.unwrap();
    let r = only_request(&f.pool).await;
    assert_eq!(r.status, OPEN, "讀不到不等於已刪除");
    let no = handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_approve", BOSS, json!({})), NOW + 400).await;
    assert!(no["value"].as_str().unwrap().contains("讀不到") && f.host.calls.lock().is_empty(), "{no}");
    f.apis.3.lock().clear();
    handle_invoke(&f.pool, f.host.clone(), f.apis.clone(), &press(&r, "gate_approve", BOSS, json!({})), NOW + 401).await;
    settle().await;
    assert_eq!(f.host.calls.lock().len(), 1);
}

#[tokio::test]
async fn turning_teams_off_and_on_again_sends_a_fresh_card_for_an_order_still_waiting() {
    let f = fx(TeamsApproval::Channel).await;
    f.gates.lock().push(order_gate(KIND_ORDER_SPEC));
    tick(&f.pool, f.apis.as_ref(), NOW).await.unwrap();
    let mut cfg = config::load(&f.pool, "p1").await;
    cfg.teams_approval = TeamsApproval::Off;
    config::save(&f.pool, "p1", &cfg).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 10).await.unwrap();
    cfg.teams_approval = TeamsApproval::Channel;
    config::save(&f.pool, "p1", &cfg).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 20).await.unwrap();
    tick(&f.pool, f.apis.as_ref(), NOW + 30).await.unwrap();
    assert_eq!(f.teams.posted.lock().len(), 2);
}
