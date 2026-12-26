//! 跨模組的行為測試：寄送、作答、對話與 API。
use super::conversations::{no_files, Inbound, Place};
use super::outbox::MessageReq;
use super::questions::QuestionReq;
use super::store::*;
use super::testing::*;
use super::*;
use crate::line_delivery::{OutMessage, ReplyError};
use crate::teams_api::TeamsSendError;
use axum::body::Body;
use axum::http::Request;
use serde_json::{json, Value};
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn full() -> SystemConfig {
    SystemConfig { notify: true, ask: true, converse: true, link: true, channels: CHANNELS.map(String::from).to_vec(), targets: vec!["person:*".into(), "ops".into()], line_monthly_cap: 100, command: "/deploy".into(), email_answers: true, ..Default::default() }
}

struct World {
    h: Arc<Hub>,
    g: Arc<Fake>,
    sys: System,
    key: String,
    a: Person,
    b: Person,
}

async fn world() -> World {
    let (h, g) = hub_with_fake().await;
    let (sys, key) = add_system(&h.pool, "發布平台", full(), NOW).await.unwrap();
    let a = save_person(&h.pool, None, "甲", "alice", "", NOW).await.unwrap();
    let b = save_person(&h.pool, None, "乙", "bob", "", NOW).await.unwrap();
    save_settings(&h.pool, Settings { public_url: "https://desk.example.com".into(), ..Default::default() }).await.unwrap();
    World { h, g, sys, key, a, b }
}

impl World {
    async fn bind(&self, p: &Person, ch: &str, addr: &str) {
        let bot = if matches!(ch, TEAMS | LINE) { "default" } else { "" };
        store::bind(&self.h.pool, &p.id, ch, bot, addr, "code", NOW).await.unwrap();
    }
    async fn teams_person(&self, p: &Person, aad: &str) {
        crate::teams_directory::record(&self.h.pool, "default", &json!({"serviceUrl": "https://smba.example/", "channelData": {"tenant": {"id": "t"}}, "conversation": {"id": format!("a:{aad}"), "conversationType": "personal"}, "from": {"id": format!("29:{aad}"), "aadObjectId": aad, "name": p.display_name}}), NOW).await.unwrap();
        self.bind(p, TEAMS, aad).await;
    }
    async fn telegram(&self) -> MockServer {
        let s = MockServer::start().await;
        Mock::given(path("/botTOKEN/sendMessage")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {"message_id": 77}}))).mount(&s).await;
        Mock::given(path("/botTOKEN/editMessageText")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true}))).mount(&s).await;
        *self.g.telegram.lock() = Some(s.uri());
        s
    }
    async fn notify(&self, to: &str, key: &str) -> Res<Value> {
        self.h.send_message(&self.sys, msg(to, "部署完成", key)).await
    }
    async fn status(&self, v: &Value) -> String {
        self.h.message(&self.sys, v["id"].as_str().unwrap()).await.unwrap()["status"].as_str().unwrap().into()
    }
    async fn ask(&self, to: &str, answerers: &[&str], key: &str) -> Res<Value> {
        self.h.ask(&self.sys, question(to, answerers, key)).await
    }
    async fn code(&self, v: &Value) -> String {
        sqlx::query_scalar("SELECT code FROM integration_questions WHERE id = ?").bind(v["id"].as_str().unwrap()).fetch_one(&self.h.pool).await.unwrap()
    }
    async fn events(&self) -> Vec<Value> {
        self.h.events_after(&self.sys.id, 0, 200).await.unwrap()["events"].as_array().unwrap().clone()
    }
    async fn types(&self) -> Vec<String> {
        self.events().await.iter().map(|e| e["type"].as_str().unwrap().to_string()).collect()
    }
    async fn config(&mut self, f: impl FnOnce(&mut SystemConfig)) {
        let mut c = self.sys.config.clone();
        f(&mut c);
        self.sys = update_system(&self.h.pool, &self.sys.id, &self.sys.name, true, c).await.unwrap();
    }
}

fn msg(to: &str, text: &str, key: &str) -> MessageReq {
    MessageReq { to: to.into(), text: text.into(), link: None, channel: None, idempotency_key: key.into() }
}

fn question(to: &str, answerers: &[&str], key: &str) -> QuestionReq {
    serde_json::from_value(json!({"to": to, "answerers": answerers, "text": "是否核准變更 42？", "options": [{"id": "approve", "label": "核准"}, {"id": "reject", "label": "退回", "require_reason": true}], "subject_ref": "change-42", "subject_hash": "h1", "expires_in": 3600, "idempotency_key": key})).unwrap()
}

fn dm(channel: &'static str, addr: &str, id: &str, text: &str) -> Inbound {
    Inbound { channel, bot: if channel == LINE || channel == TEAMS { "default".into() } else { String::new() }, place: Place::Direct, chat: String::new(), address: addr.into(), message_id: id.into(), text: text.into(), mentioned: false, reply_to: None, reply_token: None, teams_conv: (channel == TEAMS).then(|| CardRef { service_url: "https://smba.example/".into(), conversation_id: "a:1".into(), message_id: String::new() }) }
}

fn teams_click(code: &str, aad: &str, opt: usize, reason: &str) -> Value {
    json!({"type": "invoke", "name": "adaptiveCard/action", "from": {"aadObjectId": aad}, "value": {"action": {"data": {"itg": code, "opt": opt, "reason": reason}}}})
}

// ───────── 寄送 ─────────

#[tokio::test]
async fn one_notification_reaches_each_of_the_four_channels() {
    let w = world().await;
    let tg = w.telegram().await;
    w.teams_person(&w.a, "aad-a").await;
    w.bind(&w.a, LINE, UID).await;
    w.bind(&w.a, TELEGRAM, "55").await;
    w.bind(&w.a, EMAIL, "a@example.com").await;
    for c in CHANNELS {
        let mut m = msg("person:alice", "部署完成", c);
        m.channel = Some(c.into());
        let v = w.h.send_message(&w.sys, m).await.unwrap();
        w.h.tick().await.unwrap();
        assert_eq!(w.status(&v).await, "sent", "{c}");
    }
    assert_eq!(w.g.rec.cards.lock().len(), 1);
    assert_eq!(w.g.rec.pushes.lock()[0].0, UID);
    assert_eq!(tg.received_requests().await.unwrap().len(), 1);
    assert_eq!(w.g.mails.lock()[0].0, "a@example.com");
}

#[tokio::test]
async fn a_person_gets_one_copy_on_the_preferred_channel() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    w.bind(&w.a, LINE, UID).await;
    assert_eq!(w.notify("person:alice", "1").await.unwrap()["channel"], "teams");
    save_person(&w.h.pool, Some(&w.a.id), "甲", "alice", LINE, NOW).await.unwrap();
    assert_eq!(w.notify("person:alice", "2").await.unwrap()["channel"], "line");
}

#[tokio::test]
async fn the_same_idempotency_key_makes_one_message_and_refuses_other_content() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    let a = w.notify("person:alice", "k").await.unwrap();
    let b = w.notify("person:alice", "k").await.unwrap();
    assert_eq!(a["id"], b["id"]);
    assert_eq!(w.h.send_message(&w.sys, msg("person:alice", "別的內容", "k")).await.unwrap_err().status, 409);
    w.h.tick().await.unwrap();
    w.notify("person:alice", "k").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.g.rec.pushes.lock().len(), 1);
}

#[tokio::test]
async fn permissions_targets_and_channels_are_enforced() {
    let mut w = world().await;
    w.bind(&w.a, LINE, UID).await;
    save_target(&w.h.pool, "secret-room", "", LINE, "default", GID, NOW).await.unwrap();
    assert_eq!(w.notify("secret-room", "1").await.unwrap_err().status, 403, "沒有開放的群組");
    assert_eq!(w.notify(UID, "2").await.unwrap_err().status, 403, "不接受任意 LINE 編號");
    assert_eq!(w.notify("person:nobody", "3").await.unwrap_err().status, 403);
    w.config(|c| c.targets = vec!["person:bob".into()]).await;
    assert_eq!(w.notify("person:alice", "4").await.unwrap_err().status, 403);
    w.config(|c| { c.targets = vec!["person:*".into()]; c.channels = vec![TEAMS.into()] }).await;
    assert_eq!(w.notify("person:alice", "5").await.unwrap_err().status, 409, "只綁了 LINE，系統不能用");
    w.config(|c| c.notify = false).await;
    assert_eq!(w.notify("person:alice", "6").await.unwrap_err().status, 403);
}

#[tokio::test]
async fn the_line_cap_counts_group_members_and_free_replies_cost_nothing() {
    let mut w = world().await;
    save_target(&w.h.pool, "ops", "", LINE, "default", GID, NOW).await.unwrap();
    w.bind(&w.a, LINE, UID).await;
    w.config(|c| c.line_monthly_cap = 6).await;
    w.notify("ops", "1").await.unwrap(); // 5 人
    assert_eq!(w.notify("ops", "2").await.unwrap_err().status, 429);
    w.notify("person:alice", "3").await.unwrap(); // 剛好 6
    assert_eq!(w.notify("person:alice", "4").await.unwrap_err().status, 429);
    crate::line_store::put_token(&w.h.pool, "default", &crate::line_source::sender_key(UID), "tok", NOW).await.unwrap();
    let v = w.notify("person:alice", "5").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "sent", "前一則改用免費憑證送出，讓出來的額度給這則");
    assert_eq!((w.g.rec.replies.lock().len(), w.g.rec.pushes.lock().len()), (1, 2));
    // 建立時有免費憑證、送出時已經被用掉：超過上限就不推播。
    let chat = crate::line_source::sender_key(UID);
    crate::line_store::put_token(&w.h.pool, "default", &chat, "tok2", NOW).await.unwrap();
    let v = w.notify("person:alice", "6").await.unwrap();
    crate::line_store::mark_token_used(&w.h.pool, "default", &chat, "tok2").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "failed");
    assert_eq!(w.g.rec.pushes.lock().len(), 2);
}

#[tokio::test]
async fn a_missing_answer_from_the_platform_is_unknown_and_never_blindly_resent() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    *w.g.rec.teams_fail.lock() = Some(TeamsSendError::Network("逾時".into()));
    let v = w.notify("person:alice", "1").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "unknown");
    *w.g.rec.teams_fail.lock() = None;
    w.g.advance(3600);
    w.h.tick().await.unwrap();
    assert!(w.g.rec.cards.lock().is_empty());
    assert_eq!(w.types().await, ["message.failed"]);
}

#[tokio::test]
async fn line_retries_with_the_same_key_and_a_rejected_push_is_final() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    *w.g.rec.push_fail.lock() = vec!["LINE 回覆失敗：連線逾時".into()];
    let v = w.notify("person:alice", "1").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "waiting");
    w.g.advance(60);
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "sent");
    let keys: Vec<String> = w.g.rec.pushes.lock().iter().map(|p| p.2.clone()).collect();
    assert_eq!(keys[0], keys[1]);
    *w.g.rec.push_fail.lock() = vec!["LINE 回覆失敗：HTTP 400".into()];
    let v = w.notify("person:alice", "2").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "failed");
}

#[tokio::test]
async fn an_unanswered_free_reply_is_not_followed_by_a_push() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    crate::line_store::put_token(&w.h.pool, "default", &crate::line_source::sender_key(UID), "tok", NOW).await.unwrap();
    *w.g.rec.reply_fail.lock() = Some(ReplyError::Other("LINE reply 失敗：逾時".into()));
    let v = w.notify("person:alice", "1").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "unknown");
    assert!(w.g.rec.pushes.lock().is_empty());
}

#[tokio::test]
async fn after_a_crash_line_resends_safely_and_others_become_unknown() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    w.teams_person(&w.b, "aad-b").await;
    let (l, t) = (w.notify("person:alice", "1").await.unwrap(), w.notify("person:bob", "2").await.unwrap());
    sqlx::query("UPDATE integration_outbox SET state = 'sending'").execute(&w.h.pool).await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!((w.status(&l).await.as_str(), w.status(&t).await.as_str()), ("sent", "unknown"));
    assert!(w.g.rec.cards.lock().is_empty());
}

#[tokio::test]
async fn secrets_in_the_text_are_hidden_and_reported() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    let key = format!("sk-ant-{}", "a1B2".repeat(12));
    let v = w.h.send_message(&w.sys, msg("person:alice", &format!("金鑰 {key}"), "1")).await.unwrap();
    assert_eq!(v["redacted"], true);
    w.h.tick().await.unwrap();
    assert!(!format!("{:?}", w.g.rec.pushes.lock()).contains(&key));
}

#[tokio::test]
async fn a_telegram_error_never_shows_the_bot_token() {
    let w = world().await;
    w.bind(&w.a, TELEGRAM, "55").await;
    *w.g.telegram.lock() = Some("http://127.0.0.1:1".into());
    w.notify("person:alice", "1").await.unwrap();
    w.h.tick().await.unwrap();
    let e: String = sqlx::query_scalar("SELECT error FROM integration_outbox").fetch_one(&w.h.pool).await.unwrap();
    assert!(e.contains("連不到") && !e.contains("TOKEN"), "{e}");
}

// ───────── 提問 ─────────

#[tokio::test]
async fn teams_only_the_named_person_can_answer_and_only_the_first_answer_counts() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    w.teams_person(&w.b, "aad-b").await;
    let q = w.ask("person:alice", &["person:alice"], "1").await.unwrap();
    w.h.tick().await.unwrap();
    let code = w.code(&q).await;
    let card = w.g.rec.cards.lock()[0].1.to_string();
    assert!(card.contains(&code) && !card.contains("alice") && !card.contains(&w.a.id), "按鈕不帶人員資料");
    let r = w.h.teams_action(&teams_click(&code, "aad-b", 0, "")).await.unwrap();
    assert!(r["value"].as_str().unwrap().contains("名單"));
    assert!(w.types().await.is_empty(), "別人按了不算");
    w.h.teams_action(&teams_click(&code, "AAD-A", 0, "")).await.unwrap();
    w.h.teams_action(&teams_click(&code, "aad-a", 1, "改變心意")).await.unwrap();
    let ev = w.events().await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["type"], "question.answered");
    let d = &ev[0]["data"];
    assert_eq!((d["option"].as_str(), d["subject_hash"].as_str(), d["person"]["external_ref"].as_str(), d["method"].as_str()), (Some("approve"), Some("h1"), Some("alice"), Some("teams_aad")));
    tokio::task::yield_now().await;
    let up = w.g.rec.updates.lock()[0].to_string();
    assert!(up.contains("核准") && !up.contains("Action."), "更新後沒有按鈕：{up}");
}

#[tokio::test]
async fn simultaneous_answers_produce_exactly_one_result() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    w.teams_person(&w.b, "aad-b").await;
    let q = w.ask("person:alice", &["person:alice", "person:bob"], "1").await.unwrap();
    let code = w.code(&q).await;
    // 兩人都先讀到「還沒回答」，再各自寫入。
    let row = w.h.question_row(q["id"].as_str().unwrap()).await.unwrap().unwrap();
    let (x, y) = tokio::join!(w.h.answer(&row, Some(&w.a), 0, "", TEAMS, "t"), w.h.answer(&row, Some(&w.b), 1, "不行", TEAMS, "t"));
    let wins = [x.unwrap(), y.unwrap()].iter().filter(|a| matches!(a, super::questions::Answered::Ok(_))).count();
    assert_eq!(wins, 1);
    assert_eq!(w.types().await, ["question.answered"]);
    let _ = code;
}

#[tokio::test]
async fn expired_cancelled_and_superseded_questions_refuse_old_buttons() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    let q1 = w.ask("person:alice", &["person:alice"], "1").await.unwrap();
    let q2 = w.ask("person:alice", &["person:alice"], "2").await.unwrap();
    let mut r3 = question("person:alice", &["person:alice"], "3");
    r3.supersedes = q2["id"].as_str().map(String::from);
    let q3 = w.h.ask(&w.sys, r3).await.unwrap();
    w.h.cancel_question(&w.sys, q1["id"].as_str().unwrap()).await.unwrap();
    let c3 = w.code(&q3).await;
    // 逾時的瞬間、排程還沒掃到之前也不能答。
    w.g.advance(3600);
    for q in [&q1, &q2, &q3] {
        w.h.teams_action(&teams_click(&w.code(q).await, "aad-a", 0, "")).await.unwrap();
    }
    assert!(!w.types().await.contains(&"question.answered".to_string()));
    w.h.tick().await.unwrap();
    assert_eq!(w.types().await, ["question.cancelled", "question.cancelled", "question.expired"]);
    w.h.teams_action(&teams_click(&c3, "aad-a", 0, "")).await.unwrap();
    assert_eq!(w.types().await.len(), 3);
    assert!(w.g.rec.cards.lock().is_empty(), "已結束的提問不再送出");
}

#[tokio::test]
async fn telegram_buttons_check_the_user_not_the_chat_and_reasons_come_from_that_person() {
    let mut w = world().await;
    w.telegram().await;
    w.bind(&w.a, TELEGRAM, "55").await;
    w.bind(&w.b, TELEGRAM, "66").await;
    save_target(&w.h.pool, "ops", "", TELEGRAM, "", "-100", NOW).await.unwrap();
    w.config(|_| {}).await;
    let q = w.ask("ops", &["person:alice"], "1").await.unwrap();
    w.h.tick().await.unwrap();
    let (yes, no) = (format!("itg:{}:0", w.code(&q).await), format!("itg:{}:1", w.code(&q).await));
    assert!(yes.len() <= 64, "Telegram 的 callback_data 上限");
    assert!(w.h.button(TELEGRAM, "", "-100", "66", &yes).await.unwrap().contains("名單"));
    assert!(w.h.button(TELEGRAM, "", "-100", "55", &no).await.unwrap().contains("需要說明"));
    let say = |id: &str, from: &str, text: &str, reply: Option<&str>| Inbound { place: Place::Group, chat: "-100".into(), reply_to: reply.map(String::from), ..dm(TELEGRAM, from, id, text) };
    assert!(!w.h.route(say("0", "55", "等一下", Some("9")), no_files()).await, "回覆別人的訊息不是說明");
    assert!(!w.h.route(say("1", "66", "別人說話", Some("9")), no_files()).await, "別人的話不是說明");
    assert!(!w.h.route(say("2", "55", "跟同事聊天", None), no_files()).await, "群組裡沒回覆機器人就不算");
    assert!(w.h.route(say("3", "55", "還沒測試", Some("77")), no_files()).await);
    let ev = w.events().await;
    assert_eq!((ev[0]["data"]["option"].as_str(), ev[0]["data"]["reason"].as_str()), (Some("reject"), Some("還沒測試")));
    // 選項由各系統自訂，結果不能帶「通過」的符號。
    let id = ev[0]["data"]["question_id"].as_str().unwrap();
    assert_eq!(w.h.question_row(id).await.unwrap().unwrap().outcome(), "已回答：退回：還沒測試（甲）");
    assert!(w.h.button(TELEGRAM, "", "55", "55", "1:2").await.is_none(), "看板提問的按鈕不歸這裡管");
}

#[tokio::test]
async fn line_answers_need_a_user_id_and_free_text_works_in_a_direct_chat() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    let mut r = question("person:alice", &["person:alice"], "1");
    r.allow_text = true;
    let q = w.h.ask(&w.sys, r).await.unwrap();
    w.h.tick().await.unwrap();
    assert!(matches!(&w.g.rec.pushes.lock()[0].1[0], OutMessage::Raw(v) if v["contents"]["footer"]["contents"].as_array().unwrap().len() == 3));
    let code = w.code(&q).await;
    assert!(w.h.button(LINE, "default", GID, "", &format!("itg:{code}:0")).await.unwrap().contains("私訊"));
    assert!(w.h.button(LINE, "default", UID, UID, &format!("itg:{code}:2")).await.unwrap().contains("需要說明"));
    assert!(w.h.route(dm(LINE, UID, "m1", "週五再上"), no_files()).await);
    let ev = w.events().await;
    assert_eq!((ev[0]["data"]["option"].as_str(), ev[0]["data"]["text"].as_str()), (Some("text"), Some("週五再上")));
    assert!(!w.h.route(dm(LINE, UID, "m2", "另一句話"), no_files()).await, "說明只收一則，之後回到服務台");
}

#[tokio::test]
async fn disabling_a_person_stops_answers_and_tells_the_system_when_nobody_is_left() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    w.teams_person(&w.b, "aad-b").await;
    let only = w.ask("person:alice", &["person:alice"], "1").await.unwrap();
    let both = w.ask("person:alice", &["person:alice", "person:bob"], "2").await.unwrap();
    w.h.set_person_active(&w.a.id, false, "管理員").await.unwrap();
    assert_eq!(w.h.question(&w.sys, only["id"].as_str().unwrap()).await.unwrap()["status"], "cancelled");
    assert_eq!(w.events().await[0]["data"]["reason"], "answerer_inactive");
    let code = w.code(&both).await;
    w.h.teams_action(&teams_click(&code, "aad-a", 0, "")).await.unwrap();
    assert_eq!(w.h.question(&w.sys, both["id"].as_str().unwrap()).await.unwrap()["status"], "open");
    w.h.teams_action(&teams_click(&code, "aad-b", 0, "")).await.unwrap();
    assert_eq!(w.h.question(&w.sys, both["id"].as_str().unwrap()).await.unwrap()["status"], "answered");
}

#[tokio::test]
async fn bad_questions_are_refused_up_front() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    assert_eq!(w.ask("person:alice", &[], "1").await.unwrap_err().status, 400);
    assert_eq!(w.ask("person:alice", &["person:bob"], "2").await.unwrap_err().status, 400, "收件人自己不能答");
    let mut dup = question("person:alice", &["person:alice"], "3");
    dup.options[1].id = "approve".into();
    assert_eq!(w.h.ask(&w.sys, dup).await.unwrap_err().status, 400);
    let mut long = question("person:alice", &["person:alice"], "4");
    long.options[0].label = "字".repeat(21);
    assert_eq!(w.h.ask(&w.sys, long).await.unwrap_err().status, 400);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM integration_questions").fetch_one(&w.h.pool).await.unwrap();
    assert_eq!(n, 0);
}

// ───────── 對話 ─────────

#[tokio::test]
async fn a_command_opens_a_conversation_and_everything_else_goes_to_the_service_desk() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    assert!(!w.h.route(dm(TEAMS, "aad-a", "1", "一般問題"), no_files()).await);
    assert!(!w.h.route(dm(TEAMS, "aad-x", "2", "/deploy"), no_files()).await, "沒綁定的人");
    assert!(!w.h.route(dm(TEAMS, "aad-a", "3", "/unknown"), no_files()).await);
    assert!(w.h.route(dm(TEAMS, "aad-a", "4", "/Deploy 訂單系統"), no_files()).await);
    assert!(w.h.route(dm(TEAMS, "aad-a", "5", "正式環境"), no_files()).await);
    assert!(w.h.route(dm(TEAMS, "aad-a", "5", "正式環境"), no_files()).await, "重送也由這裡收下");
    assert!(w.h.route(dm(TEAMS, "aad-a", "6", "結束"), no_files()).await);
    assert!(!w.h.route(dm(TEAMS, "aad-a", "7", "正式環境"), no_files()).await, "結束後回到服務台");
    let ev = w.events().await;
    assert_eq!(ev.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["conversation.started", "conversation.message", "conversation.ended"]);
    assert_eq!((ev[0]["data"]["text"].as_str(), ev[1]["data"]["text"].as_str(), ev[2]["data"]["reason"].as_str()), (Some("訂單系統"), Some("正式環境"), Some("user")));
}

#[tokio::test]
async fn nothing_is_touched_when_no_system_is_registered() {
    let (h, _) = hub_with_fake().await;
    for t in ["/deploy", "AIT-ABCD-2345", "結束"] {
        assert!(!h.route(dm(LINE, UID, t, t), no_files()).await, "{t}");
    }
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM integration_seen").fetch_one(&h.pool).await.unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn a_desktop_connected_to_a_server_handles_nothing_locally() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    w.g.on.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(!w.h.route(dm(LINE, UID, "1", "/deploy"), no_files()).await);
    let r = http::api(w.h.clone()).oneshot(Request::get("/v1/integrations/events").header("authorization", format!("Bearer {}", w.key)).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(r.status(), 503);
}

#[tokio::test]
async fn a_line_group_never_becomes_a_conversation() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    let m = Inbound { place: Place::Group, chat: GID.into(), mentioned: true, ..dm(LINE, UID, "1", "/deploy") };
    assert!(!w.h.route(m, no_files()).await);
}

#[tokio::test]
async fn the_system_replies_free_on_line_while_the_token_is_fresh() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    let mut m = dm(LINE, UID, "1", "/deploy");
    m.reply_token = Some("tok".into());
    assert!(w.h.route(m, no_files()).await);
    let id = w.events().await[0]["data"]["conversation_id"].as_str().unwrap().to_string();
    let say = |k: &str| super::conversations::SayReq { text: "要上哪個環境？".into(), link: None, idempotency_key: k.into() };
    w.h.say_in(&w.sys, &id, say("a")).await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!((w.g.rec.replies.lock().len(), w.g.rec.pushes.lock().len()), (1, 0));
    w.h.say_in(&w.sys, &id, say("b")).await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!((w.g.rec.replies.lock().len(), w.g.rec.pushes.lock().len()), (1, 1), "憑證只能用一次");
    w.h.end_conversation(&w.sys, &id).await.unwrap();
    assert_eq!(w.h.say_in(&w.sys, &id, say("c")).await.unwrap_err().status, 409);
}

#[tokio::test]
async fn silence_from_the_system_is_reported_once_and_idle_conversations_end() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    w.h.route(dm(TEAMS, "aad-a", "1", "/deploy"), no_files()).await;
    let texts = || w.g.rec.texts.lock().iter().filter(|t| t.contains("沒有回應")).count();
    w.g.advance(121);
    w.h.tick().await.unwrap();
    w.g.advance(200);
    w.h.tick().await.unwrap();
    assert_eq!(texts(), 1);
    w.g.advance(1800);
    w.h.tick().await.unwrap();
    assert_eq!(w.events().await.last().unwrap()["data"]["reason"], "idle");
    assert!(w.g.rec.texts.lock().last().unwrap().contains("自動結束"));
}

#[tokio::test]
async fn email_conversations_match_the_token_and_the_bound_address_and_are_marked_low_trust() {
    let w = world().await;
    w.bind(&w.a, EMAIL, "a@example.com").await;
    let r = super::conversations::StartReq { to: "person:alice".into(), text: "請問版本號？".into(), channel: None, idempotency_key: "1".into() };
    let c = w.h.start_conversation(&w.sys, r).await.unwrap();
    w.h.tick().await.unwrap();
    let subject = w.g.mails.lock()[0].1.clone();
    let mail = |from: &str, id: &str, body: &str| format!("From: {from}\r\nTo: desk@example.com\r\nSubject: =?utf-8?B?{}?=\r\nMessage-ID: <{id}>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}", base64::engine::general_purpose::STANDARD.encode(format!("Re: {subject}"))).into_bytes();
    assert!(w.h.route_mail(&mail("evil@example.com", "x@1", "核准")).await.unwrap(), "收下但不轉交");
    assert!(w.h.route_mail(&mail("a@example.com", "x@2", "1.2.3\r\n\r\nOn Mon, desk wrote:\r\n> 請問版本號？")).await.unwrap());
    assert!(!w.h.route_mail(b"From: a@example.com\r\nSubject: hello\r\n\r\nhi").await.unwrap());
    let ev = w.events().await;
    assert_eq!(ev.len(), 2);
    assert_eq!((ev[1]["data"]["text"].as_str(), ev[1]["data"]["trust"].as_str(), &ev[1]["data"]["conversation_id"]), (Some("1.2.3"), Some("low"), &c["id"]));
}

#[tokio::test]
async fn attachments_are_kept_for_the_owning_system_until_they_expire() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    let fetch: super::conversations::Fetch = Arc::new(|| Box::pin(async { (vec![crate::attach::Raw { name: "log.txt".into(), bytes: b"hello".to_vec() }], 1) }));
    w.h.route(dm(TEAMS, "aad-a", "1", "/deploy"), fetch).await;
    let f = w.events().await[0]["data"]["files"][0].clone();
    let id = f["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    assert_eq!(w.h.file(&w.sys, &id).await.unwrap(), ("log.txt".into(), b"hello".to_vec()));
    let (other, _) = add_system(&w.h.pool, "other", Default::default(), NOW).await.unwrap();
    assert_eq!(w.h.file(&other, &id).await.unwrap_err().status, 404);
    w.g.advance(86_400);
    assert_eq!(w.h.file(&w.sys, &id).await.unwrap_err().status, 404);
    w.g.advance(1);
    w.h.housekeeping().await.unwrap();
    assert!(std::fs::read_dir(&w.h.files_root).unwrap().next().is_none(), "過期的檔案要刪掉");
    std::fs::remove_dir(&w.h.files_root).ok();
}

// ───────── HTTP ─────────

async fn call(r: axum::Router, m: &str, url: &str, key: &str, body: Value) -> (u16, Value) {
    let req = Request::builder().method(m).uri(url).header("authorization", format!("Bearer {key}")).header("content-type", "application/json").body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap();
    let res = r.oneshot(req).await.unwrap();
    let s = res.status().as_u16();
    let b = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (s, serde_json::from_slice(&b).unwrap_or_else(|_| json!(String::from_utf8_lossy(&b))))
}

#[tokio::test]
async fn the_api_needs_a_key_hides_other_systems_and_limits_the_rate() {
    let mut w = world().await;
    w.bind(&w.a, LINE, UID).await;
    let api = || http::api(w.h.clone());
    let body = json!({"to": "person:alice", "text": "hi", "idempotency_key": "1"});
    assert_eq!(call(api(), "POST", "/v1/integrations/messages", "aitk_wrong", body.clone()).await.0, 401);
    let (s, v) = call(api(), "POST", "/v1/integrations/messages", &w.key, body.clone()).await;
    assert_eq!((s, v["status"].as_str()), (200, Some("waiting")));
    let (_, other) = add_system(&w.h.pool, "other", Default::default(), NOW).await.unwrap();
    let url = format!("/v1/integrations/messages/{}", v["id"].as_str().unwrap());
    assert_eq!(call(api(), "GET", &url, &other, Value::Null).await.0, 404);
    let (s, v) = call(api(), "POST", "/v1/integrations/messages", &w.key, json!({"to": "person:alice", "text": "hi", "idempotency_key": "2", "typo": 1})).await;
    assert!((400..500).contains(&s) && v["error"].as_str().unwrap().contains("typo"));
    let key = w.key.clone();
    w.config(|c| c.rate_per_min = 1).await;
    w.g.advance(60);
    let api = http::api(w.h.clone());
    assert_eq!(call(api.clone(), "POST", "/v1/integrations/messages", &key, body.clone()).await.0, 200);
    assert_eq!(call(api, "POST", "/v1/integrations/messages", &key, body).await.0, 429);
}

#[tokio::test]
async fn opening_an_email_link_never_answers_only_the_form_does() {
    let mut w = world().await;
    w.bind(&w.a, EMAIL, "a@example.com").await;
    let mut r = question("person:alice", &["person:alice"], "1");
    r.text = "<script>alert(1)</script>".into();
    let q = w.h.ask(&w.sys, r).await.unwrap();
    w.h.tick().await.unwrap();
    let mail = w.g.mails.lock()[0].2.clone();
    let code = mail.split("/i/q/").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    let url = format!("/i/q/{code}");
    let post = |b: &str| Request::post(url.clone()).header("content-type", "application/x-www-form-urlencoded").body(Body::from(b.to_string())).unwrap();
    let status = || async { w.h.question(&w.sys, q["id"].as_str().unwrap()).await.unwrap()["status"].as_str().unwrap().to_string() };
    for _ in 0..3 {
        let (s, html) = call(http::public(w.h.clone()), "GET", &url, "", Value::Null).await;
        assert_eq!(s, 200);
        assert!(!html.as_str().unwrap().contains("<script>"));
    }
    assert_eq!(status().await, "open");
    http::public(w.h.clone()).oneshot(post("opt=1&reason=")).await.unwrap();
    assert_eq!(status().await, "open", "退回要填原因");
    http::public(w.h.clone()).oneshot(post("opt=0")).await.unwrap();
    assert_eq!(status().await, "answered");
    assert_eq!(w.events().await[0]["data"]["method"], "email_link");
    assert_eq!(call(http::public(w.h.clone()), "GET", "/i/q/guess", "", Value::Null).await.0, 404);
    // 關掉 Email 作答後，已寄出的連結也不能用；也不能再用 Email 提問。
    w.config(|c| c.email_answers = false).await;
    assert_eq!(call(http::public(w.h.clone()), "GET", &url, "", Value::Null).await.0, 404);
    assert_eq!(w.ask("person:alice", &["person:alice"], "2").await.unwrap_err().status, 409);
}

// ───────── 管理 ─────────

#[tokio::test]
async fn the_log_still_names_a_person_after_they_are_removed() {
    let w = world().await;
    for op in [json!({"op": "person_active", "id": w.a.id, "active": false}), json!({"op": "person_active", "id": w.a.id, "active": true}), json!({"op": "person_remove", "id": w.a.id})] {
        w.h.admin("管理員", serde_json::from_value(op).unwrap()).await.unwrap();
    }
    let log = audit_recent(&w.h.pool, 10).await.unwrap();
    let got: Vec<_> = log.iter().filter(|r| r.action.starts_with("person.")).take(4).map(|r| (r.action.as_str(), r.target.as_str(), r.detail.as_str())).collect();
    let id = w.a.id.as_str();
    assert_eq!(got, [("person.remove", id, "甲"), ("person.disable", id, "甲"), ("person.enable", id, "甲"), ("person.disable", id, "甲")]);
}

#[tokio::test]
async fn admin_shows_keys_once_and_removing_a_system_cleans_up() {
    let (h, g) = hub_with_fake().await;
    let op = |v: Value| serde_json::from_value::<admin::Op>(v).unwrap();
    let made = h.admin("管理員", op(json!({"op": "system_add", "name": "s", "config": {"notify": true}}))).await.unwrap();
    let (key, secret, id) = (made["key"].as_str().unwrap(), made["webhook_secret"].as_str().unwrap(), made["system"]["id"].as_str().unwrap());
    assert_eq!(g.secrets.get(&webhook_secret_id(id)).as_deref(), Some(secret));
    let seen = h.admin("管理員", op(json!({"op": "overview"}))).await.unwrap().to_string() + &h.admin("管理員", op(json!({"op": "audit"}))).await.unwrap().to_string();
    assert!(!seen.contains(key) && !seen.contains(secret) && !seen.contains(&hash(key)));
    h.admin("管理員", op(json!({"op": "system_remove", "id": id}))).await.unwrap();
    assert!(g.secrets.get(&webhook_secret_id(id)).is_none());
    assert!(system_by_key(&h.pool, key).await.unwrap().is_none());
}

use crate::host::Secrets;
use base64::Engine;

#[tokio::test]
async fn webhooks_carry_the_answer_end_to_end() {
    let mut w = world().await;
    let srv = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&srv).await;
    w.g.secrets.set(&webhook_secret_id(&w.sys.id), "k").unwrap();
    w.config(|c| c.webhook_url = srv.uri()).await;
    w.teams_person(&w.a, "aad-a").await;
    let q = w.ask("person:alice", &["person:alice"], "1").await.unwrap();
    w.h.teams_action(&teams_click(&w.code(&q).await, "aad-a", 1, "先不要")).await.unwrap();
    w.h.tick_webhooks().await.unwrap();
    let r = &srv.received_requests().await.unwrap()[0];
    let v: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!((v["type"].as_str(), v["data"]["reason"].as_str(), v["data"]["question_id"].as_str()), (Some("question.answered"), Some("先不要"), q["id"].as_str()));
}

// ───────── 審查後補上的邊界 ─────────

/// 讓寫入事件失敗，模擬資料庫暫時出錯。
async fn break_events(w: &World) {
    sqlx::query("CREATE TRIGGER broken BEFORE INSERT ON integration_events BEGIN SELECT RAISE(ABORT, 'broken'); END").execute(&w.h.pool).await.unwrap();
}

fn link(ext: &str) -> super::link::LinkReq {
    serde_json::from_value(json!({"external_ref": ext, "display_name": "丙"})).unwrap()
}

#[tokio::test]
async fn a_system_cannot_request_links_outside_its_people() {
    let mut w = world().await;
    w.config(|c| c.targets = vec!["person:alice".into()]).await;
    assert_eq!(w.h.request_link(&w.sys, link("bob")).await.unwrap_err().status, 403);
    assert_eq!(w.h.request_link(&w.sys, link("carol")).await.unwrap_err().status, 403);
    assert!(person(&w.h.pool, "carol").await.unwrap().is_none(), "被拒絕時不建立人員");
    assert!(w.h.request_link(&w.sys, link("alice")).await.is_ok());
}

#[tokio::test]
async fn a_system_requested_code_never_replaces_an_existing_account() {
    let w = world().await;
    w.bind(&w.a, TELEGRAM, "55").await;
    let v = w.h.request_link(&w.sys, link("alice")).await.unwrap();
    let said = w.h.redeem(TELEGRAM, "", "999", v["code"].as_str().unwrap()).await.unwrap();
    assert!(said.contains("無法綁定"), "{said}");
    assert_eq!(bindings(&w.h.pool, &w.a.id).await.unwrap()[0].address, "55");
    // 管理員產生的代碼可以換帳號。
    let v = w.h.link_code(&w.a, "", "admin").await.unwrap();
    assert!(w.h.redeem(TELEGRAM, "", "999", v["code"].as_str().unwrap()).await.unwrap().contains("已綁定為"));
    assert_eq!(bindings(&w.h.pool, &w.a.id).await.unwrap()[0].address, "999");
}

#[tokio::test]
async fn an_external_ref_cannot_stand_in_for_someone_elses_id() {
    let w = world().await;
    assert_eq!(save_person(&w.h.pool, None, "丙", &w.a.id, "", NOW).await.unwrap_err().status, 400);
    // 就算資料庫裡已經有這種資料，存下來的 id 仍指向原本的人。
    sqlx::query("UPDATE people SET external_ref = ? WHERE id = ?").bind(&w.a.id).bind(&w.b.id).execute(&w.h.pool).await.unwrap();
    let v = w.h.link_code(&w.a, "", "admin").await.unwrap();
    w.h.redeem(TELEGRAM, "", "55", v["code"].as_str().unwrap()).await.unwrap();
    assert_eq!(person_by_address(&w.h.pool, TELEGRAM, "", "55").await.unwrap().unwrap().id, w.a.id);
}

#[tokio::test]
async fn in_a_telegram_group_replying_to_the_prompt_is_the_reason() {
    let w = world().await;
    w.telegram().await;
    w.bind(&w.a, TELEGRAM, "55").await;
    save_target(&w.h.pool, "ops", "", TELEGRAM, "", "-100", NOW).await.unwrap();
    let q = w.ask("ops", &["person:alice"], "1").await.unwrap();
    w.h.tick().await.unwrap();
    sqlx::query("UPDATE integration_questions SET sent_ref = '{\"message_id\":5}'").execute(&w.h.pool).await.unwrap();
    assert!(w.h.telegram_callback("cb", -100, 55, &format!("itg:{}:1", w.code(&q).await)).await);
    let say = |id: &str, reply: &str| Inbound { place: Place::Group, chat: "-100".into(), reply_to: Some(reply.into()), ..dm(TELEGRAM, "55", id, "還沒測試") };
    assert!(!w.h.route(say("1", "9"), no_files()).await);
    assert!(w.h.route(say("2", "77"), no_files()).await);
    assert_eq!(w.types().await, ["question.answered"]);
}

#[tokio::test]
async fn a_brief_database_error_does_not_lose_the_message() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    break_events(&w).await;
    let pool = w.h.pool.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        sqlx::query("DROP TRIGGER broken").execute(&pool).await.unwrap();
    });
    assert!(w.h.route(dm(LINE, UID, "m1", "/deploy 查進度"), no_files()).await);
    assert_eq!(w.types().await, ["conversation.started"]);
}

#[tokio::test]
async fn when_it_keeps_failing_the_user_is_told_and_the_service_desk_never_sees_it() {
    let w = world().await;
    let tg = w.telegram().await;
    w.bind(&w.a, TELEGRAM, "55").await;
    break_events(&w).await;
    assert!(w.h.route(dm(TELEGRAM, "55", "m1", "/deploy 查進度"), no_files()).await, "不可以交給服務台");
    let sent = tg.received_requests().await.unwrap();
    assert!(sent.iter().any(|r| String::from_utf8_lossy(&r.body).contains("請再傳一次")));
}

#[tokio::test]
async fn bookkeeping_errors_do_not_leave_messages_stuck() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    w.teams_person(&w.b, "aad-b").await;
    let (l, t) = (w.notify("person:alice", "1").await.unwrap(), w.notify("person:bob", "2").await.unwrap());
    for q in ["DROP TABLE line_usage", "DROP TABLE teams_people"] {
        sqlx::query(q).execute(&w.h.pool).await.unwrap();
    }
    w.h.tick().await.unwrap();
    assert_eq!((w.status(&l).await.as_str(), w.status(&t).await.as_str()), ("sent", "unknown"));
}

#[tokio::test]
async fn line_stops_retrying_once_the_retry_key_is_too_old() {
    let w = world().await;
    w.bind(&w.a, LINE, UID).await;
    let v = w.notify("person:alice", "1").await.unwrap();
    *w.g.rec.push_fail.lock() = vec!["LINE 回覆失敗：timeout".into()];
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "waiting");
    w.g.advance(24 * 3600);
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&v).await, "unknown");
    assert_eq!(w.g.rec.pushes.lock().len(), 1, "沒有再送一次");
}

#[tokio::test]
async fn replacing_a_question_is_all_or_nothing() {
    let w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    let old = w.ask("person:alice", &["person:alice"], "1").await.unwrap();
    break_events(&w).await;
    let mut r = question("person:alice", &["person:alice"], "2");
    r.supersedes = old["id"].as_str().map(String::from);
    assert!(w.h.ask(&w.sys, r).await.is_err());
    let open: Vec<String> = sqlx::query_scalar("SELECT id FROM integration_questions WHERE status = 'open'").fetch_all(&w.h.pool).await.unwrap();
    assert_eq!(open, [old["id"].as_str().unwrap()], "失敗時只剩舊的那題");
}

#[tokio::test]
async fn an_answer_link_dies_when_the_mailbox_changes() {
    let w = world().await;
    w.bind(&w.a, EMAIL, "a@example.com").await;
    w.ask("person:alice", &["person:alice"], "1").await.unwrap();
    w.h.tick().await.unwrap();
    let body = w.g.mails.lock()[0].2.clone();
    let code = body.split("/i/q/").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    assert!(w.h.answer_link(&code).await.unwrap().is_some());
    w.bind(&w.a, EMAIL, "new@example.com").await;
    assert!(w.h.answer_link(&code).await.unwrap().is_none());
}

#[tokio::test]
async fn email_only_setups_still_need_the_public_pages() {
    let mut w = world().await;
    w.config(|c| c.channels = vec![EMAIL.into()]).await;
    assert_eq!(wants_listeners(&w.h.pool).await, (false, false, true));
    save_settings(&w.h.pool, Settings::default()).await.unwrap();
    assert_eq!(wants_listeners(&w.h.pool).await, (false, false, false));
}

#[tokio::test]
async fn taking_permissions_away_applies_to_open_questions_and_conversations() {
    let mut w = world().await;
    w.teams_person(&w.a, "aad-a").await;
    let q = w.ask("person:alice", &["person:alice"], "1").await.unwrap();
    assert!(w.h.route(dm(TEAMS, "aad-a", "m1", "/deploy 你好"), no_files()).await);
    w.config(|c| c.targets = vec!["person:bob".into()]).await;
    w.h.teams_action(&teams_click(&w.code(&q).await, "aad-a", 0, "")).await.unwrap();
    assert!(w.h.route(dm(TEAMS, "aad-a", "m2", "機密內容"), no_files()).await);
    assert_eq!(w.types().await, ["conversation.started", "conversation.ended"]);
    assert_eq!(w.h.question(&w.sys, q["id"].as_str().unwrap()).await.unwrap()["status"], "open");
}

#[test]
fn the_desktop_api_port_does_not_clash_with_the_other_intake_ports() {
    let (s, g) = (Settings::default(), crate::config::GlobalConfig::default());
    assert!(s.desktop_port != g.line_port && s.desktop_port != g.web_port);
}

/// 要 @機器人 說過話才讀得到團隊成員，綁定代碼也要私訊才生效：都發生在新增整合系統之前，不能等到那時才開始收訊。
#[tokio::test]
async fn receiving_starts_when_the_admin_begins_linking_people_not_when_a_system_exists() {
    for start in ["candidates", "person_code"] {
        let (h, _) = hub_with_fake().await;
        let mut g = crate::config::load_global(&h.pool).await;
        g.teams_app_id = "app-1".into();
        crate::config::save_global(&h.pool, &g).await.unwrap();
        let p = save_person(&h.pool, None, "甲", "alice", "", NOW).await.unwrap();
        h.admin("管理員", serde_json::from_value(json!({"op": "candidates"})).unwrap()).await.unwrap();
        assert_eq!(wants_listeners(&h.pool).await, (false, false, false), "只是打開設定頁不開監聽");
        assert!(!wants(&h.pool, TELEGRAM).await);

        h.admin("管理員", serde_json::from_value(json!({"op": start, "refresh": true, "id": p.id})).unwrap()).await.unwrap();
        assert_eq!(wants_listeners(&h.pool).await, (true, true, false), "{start}");
        assert!(wants(&h.pool, TELEGRAM).await, "{start}");
        assert!(!wants(&h.pool, EMAIL).await, "{start}：Email 靠確認連結，不必收信");
    }
}

/// 管理者一個人就能設定：從沒跟 Bot 說過話的團隊成員，選了就綁定，也收得到私訊。
#[tokio::test]
async fn an_admin_can_link_a_team_member_who_never_talked_to_the_bot() {
    let w = world().await;
    let op = |v: Value| serde_json::from_value::<admin::Op>(v).unwrap();
    let mut g = crate::config::load_global(&w.h.pool).await;
    g.teams_app_id = "app-1".into();
    crate::config::save_global(&w.h.pool, &g).await.unwrap();
    crate::teams_directory::record(&w.h.pool, "default", &json!({"serviceUrl": "https://smba.example/", "channelData": {"tenant": {"id": "t"}, "team": {"id": "19:team", "name": "資訊部"}, "channel": {"id": "19:c"}}, "from": {"id": "29:admin", "aadObjectId": "aad-admin", "name": "管理者"}}), NOW).await.unwrap();
    *w.g.rec.members.lock() = vec![crate::teams_api::TeamMember { user_id: "29:new".into(), aad: "aad-new".into(), name: "新同事".into(), email: "new@x.example".into(), guest: false }];

    let quick = w.h.admin("管理員", op(json!({"op": "candidates"}))).await.unwrap();
    assert_eq!(quick["teams_people"].as_array().unwrap().len(), 1, "沒要求就不向 Teams 讀");
    let all = w.h.admin("管理員", op(json!({"op": "candidates", "refresh": true}))).await.unwrap();
    assert!(all["teams_people"].as_array().unwrap().contains(&json!({"bot": "default", "aad": "aad-new", "name": "新同事", "email": "new@x.example"})), "{all}");
    assert_eq!(all["teams_errors"], json!([]));

    w.h.admin("管理員", op(json!({"op": "person_teams", "id": w.a.id, "bot": "default", "aad": "aad-new"}))).await.unwrap();
    let sent = w.notify("person:alice", "k1").await.unwrap();
    w.h.tick().await.unwrap();
    assert_eq!(w.status(&sent).await, "sent");
    assert!(matches!(&w.g.rec.cards.lock()[0].0, crate::teams_api::CardTarget::Person { user_id, conv: None, .. } if user_id == "29:new"));

    *w.g.rec.teams_fail.lock() = Some(TeamsSendError::Http { status: 403, detail: "not in team".into() });
    let bad = w.h.admin("管理員", op(json!({"op": "candidates", "refresh": true}))).await.unwrap();
    assert!(bad["teams_errors"].to_string().contains("資訊部"), "讀不到要說得出來：{bad}");
    assert_eq!(bad["teams_people"].as_array().unwrap().len(), 2, "之前讀到的還在");
}
