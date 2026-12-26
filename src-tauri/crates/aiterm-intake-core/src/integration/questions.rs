//! 提問與核准：指定的人才能作答，第一個有效答案成立；逾時、撤回後的按鈕一律無效。
use super::outbox::{checked_key, enqueue, safe_text, NewOut, Payload, Purpose, Sent};
use super::store::{Person, System};
use super::*;
use crate::approvals::{card_response, message_response};
use crate::line_delivery::OutMessage;
use serde_json::{json, Value};

pub const MAX_OPTIONS: usize = 6;
/// LINE 按鈕文字的上限；所有管道一致。
pub const MAX_LABEL: usize = 20;
const MAX_QUESTION: usize = 2000;
const MAX_REASON: usize = 1000;
/// 按了要填說明的選項之後，等多久。
const PENDING_SECS: i64 = 600;
/// 自由作答的選項代號。
pub const TEXT_OPTION: &str = "text";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opt {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub require_reason: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionReq {
    pub to: String,
    pub answerers: Vec<String>,
    pub text: String,
    #[serde(default)]
    pub options: Vec<Opt>,
    /// 也可以自己寫答案。
    #[serde(default)]
    pub allow_text: bool,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub subject_ref: String,
    #[serde(default)]
    pub subject_hash: String,
    /// 秒。
    pub expires_in: i64,
    /// 取代先前的提問：那一題會被撤回。
    #[serde(default)]
    pub supersedes: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QuestionRow {
    pub id: String,
    pub integration_id: String,
    pub code: String,
    pub target: String,
    pub dest: String,
    pub answerers: String,
    pub text: String,
    pub options: String,
    pub subject_ref: String,
    pub subject_hash: String,
    pub status: String,
    pub answer: Option<String>,
    pub sent_ref: Option<String>,
    pub body_hash: String,
    pub expires_at: i64,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

const COLS: &str = "id, integration_id, code, target, dest, answerers, text, options, subject_ref, subject_hash, status, answer, sent_ref, body_hash, expires_at, created_at, closed_at";
const CARD_KEY: &str = "itg";

pub(crate) fn card(title: &str, text: &str, extra: Vec<Value>, actions: Vec<Value>) -> Value {
    let mut body = vec![
        json!({"type": "TextBlock", "text": title, "weight": "Bolder", "size": "Medium", "wrap": true}),
        json!({"type": "TextBlock", "text": text, "wrap": true}),
    ];
    body.extend(extra);
    let mut c = json!({"type": "AdaptiveCard", "$schema": "http://adaptivecards.io/schemas/adaptive-card.json", "version": "1.4", "body": body, "msteams": {"width": "Full"}});
    if !actions.is_empty() {
        c["actions"] = json!(actions);
    }
    c
}

impl QuestionRow {
    pub fn opts(&self) -> Vec<Opt> {
        serde_json::from_str(&self.options).unwrap_or_default()
    }
    fn who(&self) -> Vec<String> {
        serde_json::from_str(&self.answerers).unwrap_or_default()
    }
    /// 按鈕（文字, 資料）；資料只有隨機代碼與第幾個選項。
    pub(crate) fn buttons(&self) -> Vec<(String, String)> {
        self.opts().iter().enumerate().map(|(i, o)| (o.label.clone(), format!("itg:{}:{i}", self.code))).collect()
    }

    pub(crate) fn open_card(&self, system: &str) -> Value {
        let actions = self.opts().iter().enumerate().map(|(i, o)| {
            let run = json!({"type": "Action.Execute", "title": if o.require_reason { "確認送出" } else { o.label.as_str() }, "verb": "integration", "data": {(CARD_KEY): self.code, "opt": i}, "associatedInputs": "auto"});
            if !o.require_reason {
                return run;
            }
            let label = if o.id == TEXT_OPTION { "回答（必填）" } else { "原因（必填）" };
            json!({"type": "Action.ShowCard", "title": o.label, "card": {"type": "AdaptiveCard", "body": [{"type": "Input.Text", "id": "reason", "label": label, "isMultiline": true, "isRequired": true, "errorMessage": "請填寫內容", "maxLength": MAX_REASON}], "actions": [run]}})
        }).collect();
        card(&format!("{system}｜需要你的回覆"), &self.text, vec![], actions)
    }

    fn closed_card(&self, system: &str) -> Value {
        card(system, &self.text, vec![json!({"type": "TextBlock", "text": self.outcome(), "weight": "Bolder", "wrap": true, "spacing": "Medium"})], vec![])
    }

    pub(crate) fn line_message(&self, system: &str) -> OutMessage {
        let buttons: Vec<Value> = self.buttons().into_iter().map(|(label, data)| json!({"type": "button", "style": "secondary", "height": "sm", "margin": "sm", "action": {"type": "postback", "label": label, "data": data, "displayText": label}})).collect();
        OutMessage::Raw(json!({"type": "flex", "altText": cut(&format!("【{system}】{}", self.text), 400), "contents": {"type": "bubble",
            "body": {"type": "box", "layout": "vertical", "contents": [{"type": "text", "text": format!("{system}｜需要你的回覆"), "weight": "bold", "wrap": true}, {"type": "text", "text": self.text, "wrap": true, "margin": "md"}]},
            "footer": {"type": "box", "layout": "vertical", "contents": buttons}}}))
    }

    /// 結果的一句話。
    pub(crate) fn outcome(&self) -> String {
        match self.status.as_str() {
            "answered" => {
                let a: Value = self.answer.as_deref().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
                let s = |p: &str| a.pointer(p).and_then(Value::as_str).unwrap_or_default().to_string();
                let reason = s("/reason");
                let main = if s("/option") == TEXT_OPTION { reason } else if reason.is_empty() { s("/option_label") } else { format!("{}：{reason}", s("/option_label")) };
                format!("已回答：{}（{}）", main, s("/person/name"))
            }
            "expired" => "⌛ 已逾時".into(),
            "cancelled" => "🚫 已撤回".into(),
            _ => String::new(),
        }
    }

    pub fn view(&self) -> Value {
        json!({"id": self.id, "to": self.target, "status": self.status, "subject_ref": self.subject_ref, "subject_hash": self.subject_hash, "answer": self.answer.as_deref().and_then(|a| serde_json::from_str::<Value>(a).ok()), "expires_at": self.expires_at, "created_at": self.created_at, "closed_at": self.closed_at})
    }
}

/// 作答結果；文字是要給按的人看的。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answered {
    Ok(String),
    NeedReason,
    No(String),
}

/// 按鈕資料 → （代碼, 第幾個選項）。
pub(crate) fn parse_button(data: &str) -> Option<(&str, usize)> {
    let (code, i) = data.strip_prefix("itg:")?.rsplit_once(':')?;
    Some((code, i.parse().ok()?))
}

/// 在交易裡結束還開著的提問；已經結束的回 `false`。
async fn close_in(tx: &mut sqlx::SqliteConnection, q: &QuestionRow, status: &str, reason: &str, now: i64) -> Res<bool> {
    if sqlx::query("UPDATE integration_questions SET status = ?, closed_at = ? WHERE id = ? AND status = 'open'").bind(status).bind(now).bind(&q.id).execute(&mut *tx).await?.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM integration_pending WHERE question_id = ?").bind(&q.id).execute(&mut *tx).await?;
    events::emit(&mut *tx, &q.integration_id, &format!("question.{status}"), &q.id, json!({"question_id": q.id, "reason": reason, "subject_ref": q.subject_ref, "subject_hash": q.subject_hash}), now).await?;
    store::audit(&mut *tx, now, &q.integration_id, "system", &format!("question.{status}"), &q.id, reason).await?;
    Ok(true)
}

impl Hub {
    pub(crate) async fn question_row(&self, id: &str) -> Res<Option<QuestionRow>> {
        Ok(sqlx::query_as(&format!("SELECT {COLS} FROM integration_questions WHERE id = ?")).bind(id).fetch_optional(&self.pool).await?)
    }

    async fn question_by_code(&self, code: &str) -> Res<Option<QuestionRow>> {
        Ok(sqlx::query_as(&format!("SELECT {COLS} FROM integration_questions WHERE code = ?")).bind(code).fetch_optional(&self.pool).await?)
    }

    async fn own_question(&self, sys: &System, id: &str) -> Res<QuestionRow> {
        self.question_row(id).await?.filter(|q| q.integration_id == sys.id).ok_or_else(|| err(404, "找不到這個提問"))
    }

    pub async fn question(&self, sys: &System, id: &str) -> Res<Value> {
        let mut v = self.own_question(sys, id).await?.view();
        v["delivery"] = json!(sqlx::query_scalar::<_, String>("SELECT state FROM integration_outbox WHERE integration_id = ? AND kind = 'question' AND ref_id = ?").bind(&sys.id).bind(id).fetch_optional(&self.pool).await?);
        Ok(v)
    }

    pub async fn ask(&self, sys: &System, r: QuestionReq) -> Res<Value> {
        if !sys.config.ask {
            return Err(err(403, "這個系統沒有提問權限"));
        }
        let key = checked_key(&r.idempotency_key)?.to_string();
        let body_hash = hash(&store::json(&r));
        if let Some(v) = self.same_question(sys, &key, &body_hash).await? {
            return Ok(v);
        }
        let (text, mut redacted) = safe_text(&r.text, MAX_QUESTION)?;
        let mut opts = r.options.clone();
        if r.allow_text {
            opts.push(Opt { id: TEXT_OPTION.into(), label: "寫下回答".into(), require_reason: true });
        }
        if opts.is_empty() || opts.len() > MAX_OPTIONS {
            return Err(err(400, format!("選項要在 1 到 {MAX_OPTIONS} 個之間（可以自己寫答案也算一個）")));
        }
        for (i, o) in opts.iter_mut().enumerate() {
            let (label, hidden) = safe_text(&o.label, MAX_LABEL)?;
            o.label = label;
            redacted |= hidden;
            if o.id.is_empty() || o.id.len() > 60 || (o.id == TEXT_OPTION && i < r.options.len()) {
                return Err(err(400, "選項代號要在 1 到 60 字之間，而且不能是 text"));
            }
        }
        if (1..opts.len()).any(|i| opts[..i].iter().any(|o| o.id == opts[i].id)) {
            return Err(err(400, "選項代號重複"));
        }
        if !(60..=30 * 86_400).contains(&r.expires_in) {
            return Err(err(400, "expires_in 要在 60 秒到 30 天之間"));
        }
        if r.subject_ref.len() > 500 || r.subject_hash.len() > 500 {
            return Err(err(400, "subject_ref 與 subject_hash 最多 500 字"));
        }
        let (dest, target_person) = self.resolve(sys, &r.to, r.channel.as_deref(), Purpose::Ask).await?;
        let mut answerers: Vec<String> = Vec::new();
        let mut unreachable = Vec::new();
        for a in &r.answerers {
            let p = match a.trim().strip_prefix("person:") {
                Some(x) => store::person(&self.pool, x).await?.filter(|p| p.active && sys.config.allows_person(p)),
                None => None,
            }.ok_or_else(|| err(400, format!("可作答的人「{}」不存在、已停用，或這個系統不能使用", cut(a, 80))))?;
            // 群組裡沒綁定這個管道的人按了也認不出來，先告訴系統。
            if !store::bindings(&self.pool, &p.id).await?.iter().any(|b| b.channel == dest.channel && (b.bot == dest.bot || dest.channel == TEAMS)) {
                unreachable.push(a.clone());
            }
            if !answerers.contains(&p.id) {
                answerers.push(p.id);
            }
        }
        if answerers.is_empty() {
            return Err(err(400, "必須指定可以作答的人（answerers）"));
        }
        if target_person.as_ref().is_some_and(|p| !answerers.contains(&p.id)) {
            return Err(err(400, "收件人不在可作答的人裡面，收到了也不能回答"));
        }
        if unreachable.len() == r.answerers.len() {
            return Err(err(409, "可作答的人都沒有綁定這個管道，沒有人能回答"));
        }
        let cost = self.line_cost(&dest).await?;
        let superseded = match &r.supersedes {
            Some(old) => Some(self.own_question(sys, old).await?),
            None => None,
        };
        let (id, now) = (new_id(), self.now());
        let mut tx = self.pool.begin().await?;
        let inserted = sqlx::query("INSERT INTO integration_questions (id, integration_id, code, target, dest, answerers, text, options, subject_ref, subject_hash, idem_key, body_hash, expires_at, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING")
            .bind(&id).bind(&sys.id).bind(random()).bind(r.to.trim()).bind(store::json(&dest)).bind(store::json(&answerers)).bind(&text).bind(store::json(&opts)).bind(&r.subject_ref).bind(&r.subject_hash).bind(&key).bind(&body_hash).bind(now + r.expires_in).bind(now)
            .execute(&mut *tx).await?.rows_affected();
        if inserted == 0 {
            drop(tx);
            return self.same_question(sys, &key, &body_hash).await?.ok_or_else(|| err(500, "提問建立失敗"));
        }
        let payload = Payload::Question { id: id.clone() };
        enqueue(&mut tx, &NewOut { system: sys, kind: "question", ref_id: &id, target: r.to.trim(), dest: &dest, payload: &payload, idem: None, cost }, now).await?;
        store::audit(&mut *tx, now, &sys.id, &sys.name, "question.create", r.to.trim(), &id).await?;
        // 舊的在同一次交易裡失效，不會出現兩題都能按的空檔。
        if let Some(old) = &superseded {
            close_in(&mut tx, old, "cancelled", "superseded", now).await?;
        }
        tx.commit().await?;
        if let Some(old) = &superseded {
            self.refresh(&old.id).await;
        }
        self.kick();
        let mut v = self.question(sys, &id).await?;
        v["redacted"] = json!(redacted);
        v["unreachable_answerers"] = json!(unreachable);
        Ok(v)
    }

    async fn same_question(&self, sys: &System, key: &str, body_hash: &str) -> Res<Option<Value>> {
        let old: Option<QuestionRow> = sqlx::query_as(&format!("SELECT {COLS} FROM integration_questions WHERE integration_id = ? AND idem_key = ?")).bind(&sys.id).bind(key).fetch_optional(&self.pool).await?;
        match old {
            Some(q) if q.body_hash == body_hash => Ok(Some(q.view())),
            Some(_) => Err(err(409, "同一個 idempotency_key 已經用在不同的內容")),
            None => Ok(None),
        }
    }

    pub async fn cancel_question(&self, sys: &System, id: &str) -> Res<Value> {
        let q = self.own_question(sys, id).await?;
        if !self.close_question(&q, "cancelled", "requested").await? {
            let now = self.own_question(sys, id).await?;
            return if now.status == "cancelled" { Ok(now.view()) } else { Err(err(409, format!("提問已經結束（{}）", now.status))) };
        }
        self.question(sys, id).await
    }

    /// 更新已送出的訊息；結果已經成立，更新失敗只記錄。
    pub(crate) async fn refresh(&self, id: &str) {
        if let Err(e) = self.refresh_if_closed(id).await {
            log::warn!("訊息平台：更新提問訊息失敗：{e}");
        }
    }

    /// 結束還開著的提問；已經結束的回 `false`。
    pub(crate) async fn close_question(&self, q: &QuestionRow, status: &str, reason: &str) -> Res<bool> {
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        if !close_in(&mut tx, q, status, reason, now).await? {
            return Ok(false);
        }
        tx.commit().await?;
        self.refresh(&q.id).await;
        self.gw.changed();
        Ok(true)
    }

    pub(crate) async fn expire_questions(&self) -> Res<()> {
        let due: Vec<QuestionRow> = sqlx::query_as(&format!("SELECT {COLS} FROM integration_questions WHERE status = 'open' AND expires_at <= ?")).bind(self.now()).fetch_all(&self.pool).await?;
        for q in due {
            self.close_question(&q, "expired", "expired").await?;
        }
        Ok(())
    }

    /// 停用人員：已經沒有人能回答的提問撤回並通知系統；進行中的對話也結束。回傳這個人的姓名。
    pub async fn set_person_active(&self, id: &str, active: bool, actor: &str) -> Res<String> {
        let name: Option<String> = sqlx::query_scalar("UPDATE people SET active = ? WHERE id = ? RETURNING display_name").bind(active).bind(id).fetch_optional(&self.pool).await?;
        let name = name.ok_or_else(|| err(404, "找不到這個人"))?;
        store::audit(&self.pool, self.now(), "", actor, if active { "person.enable" } else { "person.disable" }, id, &name).await?;
        if active {
            return Ok(name);
        }
        let open: Vec<QuestionRow> = sqlx::query_as(&format!("SELECT {COLS} FROM integration_questions WHERE status = 'open'")).fetch_all(&self.pool).await?;
        let actives: Vec<String> = sqlx::query_scalar("SELECT id FROM people WHERE active = 1").fetch_all(&self.pool).await?;
        for q in open {
            if !q.who().iter().any(|w| actives.contains(w)) {
                self.close_question(&q, "cancelled", "answerer_inactive").await?;
            }
        }
        self.end_all_for_person(id, "person_inactive").await?;
        Ok(name)
    }

    /// 作答。`person` 是由管道驗證過的帳號對應到的人。
    pub(crate) async fn answer(&self, q: &QuestionRow, person: Option<&Person>, opt: usize, reason: &str, channel: &str, method: &str) -> Res<Answered> {
        let Some(p) = person.filter(|p| p.active && q.who().contains(&p.id)) else {
            return Ok(Answered::No("你不在這個提問的作答名單，或帳號尚未綁定。".into()));
        };
        let now = self.now();
        if q.status != "open" {
            return Ok(Answered::No(format!("這個提問已經結束：{}", q.outcome())));
        }
        if q.expires_at <= now {
            return Ok(Answered::No("這個提問已經逾時。".into()));
        }
        let opts = q.opts();
        let Some(o) = opts.get(opt) else { return Ok(Answered::No("這個選項不存在。".into())) };
        // 送出之後權限可能被收回。
        if store::system(&self.pool, &q.integration_id).await?.is_none_or(|s| !s.enabled || !s.config.ask || !s.config.allows_channel(channel) || !s.config.allows_person(p)) {
            return Ok(Answered::No("這個系統已停用，或已經不能請你作答。".into()));
        }
        let reason: String = reason.trim().chars().take(MAX_REASON).collect();
        if o.require_reason && reason.is_empty() {
            return Ok(Answered::NeedReason);
        }
        let mut answer = json!({"option": o.id, "option_label": o.label, "reason": reason, "person": {"id": p.id, "external_ref": p.external_ref, "name": p.display_name}, "channel": channel, "method": method, "answered_at": now});
        if o.id == TEXT_OPTION {
            answer["text"] = json!(reason);
        }
        let mut tx = self.pool.begin().await?;
        // 只有一個人會成功：狀態與期限都在同一個條件裡。
        let won = sqlx::query("UPDATE integration_questions SET status = 'answered', answer = ?, closed_at = ? WHERE id = ? AND status = 'open' AND expires_at > ?").bind(answer.to_string()).bind(now).bind(&q.id).bind(now).execute(&mut *tx).await?.rows_affected() == 1;
        if !won {
            drop(tx);
            let latest = self.question_row(&q.id).await?;
            return Ok(Answered::No(format!("這個提問已經結束：{}", latest.map(|q| q.outcome()).unwrap_or_default())));
        }
        sqlx::query("DELETE FROM integration_pending WHERE question_id = ?").bind(&q.id).execute(&mut *tx).await?;
        let mut data = answer.clone();
        data["question_id"] = json!(q.id);
        data["subject_ref"] = json!(q.subject_ref);
        data["subject_hash"] = json!(q.subject_hash);
        events::emit(&mut tx, &q.integration_id, "question.answered", &q.id, data, now).await?;
        // 稽核保存當時顯示的問題與選項。
        let shown = json!({"question": q.text, "options": opts, "answer": answer, "subject_hash": q.subject_hash}).to_string();
        store::audit(&mut *tx, now, &q.integration_id, &p.display_name, "question.answered", &q.id, &shown).await?;
        tx.commit().await?;
        self.gw.changed();
        self.refresh(&q.id).await;
        let done = self.question_row(&q.id).await?.map(|q| q.outcome()).unwrap_or_default();
        Ok(Answered::Ok(done))
    }

    /// 已結束的提問：把送出去的訊息改成結果（拿掉按鈕）。LINE 與 Email 不能改，舊按鈕按了會回覆已結束。
    /// 在背景做，管道慢或失敗都不影響答案。
    pub(crate) async fn refresh_if_closed(&self, id: &str) -> Res<()> {
        let Some(q) = self.question_row(id).await?.filter(|q| q.status != "open") else { return Ok(()) };
        let (Some(at), Ok(dest)) = (q.sent_ref.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok()), serde_json::from_str::<Dest>(&q.dest)) else { return Ok(()) };
        let name = store::system(&self.pool, &q.integration_id).await?.map(|s| s.name).unwrap_or_default();
        let gw = self.gw.clone();
        match dest.channel.as_str() {
            TEAMS => {
                if let Ok(at) = serde_json::from_value::<CardRef>(at) {
                    let card = q.closed_card(&name);
                    tokio::spawn(async move {
                        if let Err(e) = gw.teams(&dest.bot).await.update_card(&at, &card).await {
                            log::warn!("訊息平台：更新 Teams 卡片失敗：{e}");
                        }
                    });
                }
            }
            TELEGRAM => {
                let body = json!({"chat_id": super::outbox::tg_chat(&dest.address), "message_id": at["message_id"], "text": format!("【{name}】\n{}\n\n{}", cut(&q.text, 3000), cut(&q.outcome(), 900)), "reply_markup": {"inline_keyboard": []}});
                if let Sent::Rejected(e) | Sent::Dropped(e) | Sent::Unknown(e) | Sent::Retry(e) = self.tg("editMessageText", body).await {
                    log::warn!("訊息平台：更新 Telegram 訊息失敗：{e}");
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ───────── 按鈕 ─────────

    /// Teams 卡片按鈕（已驗章）。不是這裡的卡片回 `None`。
    pub async fn teams_action(&self, v: &Value) -> Option<Value> {
        let code = v.pointer("/value/action/data").and_then(|d| d.get(CARD_KEY)).and_then(Value::as_str)?;
        Some(self.teams_action_inner(v, code).await.unwrap_or_else(|_| message_response("處理按鈕時發生錯誤，請稍後再試。")))
    }

    async fn teams_action_inner(&self, v: &Value, code: &str) -> Res<Value> {
        let Some(q) = self.question_by_code(code).await? else { return Ok(message_response("這張卡片已經失效。")) };
        let aad = v.pointer("/from/aadObjectId").and_then(Value::as_str).unwrap_or_default().to_lowercase();
        let person = if aad.is_empty() { None } else { store::person_by_address(&self.pool, TEAMS, "", &aad).await? };
        let data = v.pointer("/value/action/data").cloned().unwrap_or_default();
        let opt = data["opt"].as_u64().map(|n| n as usize).unwrap_or(usize::MAX);
        Ok(match self.answer(&q, person.as_ref(), opt, data["reason"].as_str().unwrap_or_default(), TEAMS, "teams_aad").await? {
            Answered::NeedReason => message_response("請填寫內容。"),
            // 已結束的題目：給按的人看最新的樣子；不在名單的人只看到一句話，卡片不變。
            Answered::Ok(msg) | Answered::No(msg) => match self.question_row(&q.id).await?.filter(|n| n.status != "open") {
                Some(n) if person.as_ref().is_some_and(|p| n.who().contains(&p.id)) => {
                    let name = store::system(&self.pool, &q.integration_id).await?.map(|s| s.name).unwrap_or_default();
                    card_response(n.closed_card(&name))
                }
                _ => message_response(&msg),
            },
        })
    }

    /// Telegram／LINE 的按鈕。不是這裡的按鈕回 `None`；否則回要告訴使用者的話。
    pub async fn button(&self, channel: &str, bot: &str, chat: &str, address: &str, data: &str) -> Option<String> {
        let (code, opt) = parse_button(data)?;
        Some(self.button_inner(channel, bot, chat, address, code, opt).await.unwrap_or_else(|_| "處理時發生錯誤，請稍後再試。".into()))
    }

    async fn button_inner(&self, channel: &str, bot: &str, chat: &str, address: &str, code: &str, opt: usize) -> Res<String> {
        let Some(q) = self.question_by_code(code).await? else { return Ok("這個按鈕已經失效。".into()) };
        if address.is_empty() {
            return Ok("認不出你的帳號，無法在群組作答。請改用與機器人的私訊。".into());
        }
        let address = store::normalize_address(channel, address);
        let person = store::person_by_address(&self.pool, channel, bot, &address).await?;
        let method = if channel == LINE { "line_user_id" } else { "telegram_user_id" };
        Ok(match self.answer(&q, person.as_ref(), opt, "", channel, method).await? {
            Answered::Ok(m) | Answered::No(m) => m,
            Answered::NeedReason => {
                let p = person.ok_or_else(|| err(500, ""))?;
                sqlx::query("INSERT INTO integration_pending (channel, bot, chat, person_id, question_id, opt, expires_at) VALUES (?,?,?,?,?,?,?) ON CONFLICT(channel, bot, chat, person_id) DO UPDATE SET question_id = excluded.question_id, opt = excluded.opt, prompt = NULL, expires_at = excluded.expires_at")
                    .bind(channel).bind(bot).bind(chat).bind(&p.id).bind(&q.id).bind(opt as i64).bind(self.now() + PENDING_SECS).execute(&self.pool).await?;
                let label = q.opts().get(opt).map(|o| o.label.clone()).unwrap_or_default();
                let how = if chat == address { "請直接輸入內容" } else if channel == LINE { "請 @ 機器人並輸入內容" } else { "請回覆這則訊息並輸入內容" };
                format!("「{label}」需要說明：{how}（10 分鐘內有效，輸入「取消」可放棄）。")
            }
        })
    }

    /// 這個人在這個聊天室是不是正要補說明；是的話把這則文字當作說明。
    pub(crate) async fn pending_reason(&self, channel: &str, bot: &str, chat: &str, p: &Person, text: &str) -> Res<Option<String>> {
        let row: Option<(String, i64)> = sqlx::query_as("SELECT question_id, opt FROM integration_pending WHERE channel = ? AND bot = ? AND chat = ? AND person_id = ? AND expires_at > ?").bind(channel).bind(bot).bind(chat).bind(&p.id).bind(self.now()).fetch_optional(&self.pool).await?;
        let Some((qid, opt)) = row else { return Ok(None) };
        if text.trim().is_empty() {
            return Ok(Some("請用文字說明。".into()));
        }
        let method = if channel == LINE { "line_user_id" } else { "telegram_user_id" };
        let reply = if matches!(text.trim(), "取消" | "cancel" | "Cancel") {
            "已放棄，可以重新按選項。".into()
        } else {
            match self.question_row(&qid).await? {
                Some(q) => match self.answer(&q, Some(p), opt as usize, text, channel, method).await? {
                    Answered::Ok(m) | Answered::No(m) => m,
                    Answered::NeedReason => return Ok(Some("請用文字說明。".into())),
                },
                None => "這個提問已經失效。".into(),
            }
        };
        // 有結果才清掉：途中出錯時重試還認得這是說明。
        sqlx::query("DELETE FROM integration_pending WHERE channel = ? AND bot = ? AND chat = ? AND person_id = ?").bind(channel).bind(bot).bind(chat).bind(&p.id).execute(&self.pool).await?;
        Ok(Some(reply))
    }

    // ───────── Email 連結 ─────────

    /// 產生作答連結的代碼（只存雜湊）；重送時舊連結失效。
    pub(crate) async fn new_answer_link(&self, q: &QuestionRow, person_id: &str, address: &str) -> Res<String> {
        let code = random();
        sqlx::query("DELETE FROM link_codes WHERE kind = 'answer' AND ref_id = ? AND person_id = ?").bind(&q.id).bind(person_id).execute(&self.pool).await?;
        sqlx::query("INSERT INTO link_codes (hash, kind, person_id, address, ref_id, integration_id, expires_at) VALUES (?, 'answer', ?, ?, ?, ?, ?)").bind(hash(&code)).bind(person_id).bind(address).bind(&q.id).bind(&q.integration_id).bind(q.expires_at).execute(&self.pool).await?;
        Ok(code)
    }

    /// 連結對應的提問與作答人；只查看，不會作答。
    pub(crate) async fn answer_link(&self, code: &str) -> Res<Option<(QuestionRow, Person)>> {
        let hit: Option<(String, String, String)> = sqlx::query_as("SELECT ref_id, person_id, address FROM link_codes WHERE hash = ? AND kind = 'answer'").bind(hash(code)).fetch_optional(&self.pool).await?;
        let Some((qid, pid, address)) = hit else { return Ok(None) };
        let (q, p) = (self.question_row(&qid).await?, store::person_by_id(&self.pool, &pid).await?);
        // 解除綁定或換信箱後，先前寄到舊信箱的連結不能再用。
        let bound = store::bindings(&self.pool, &pid).await?.iter().any(|b| b.channel == EMAIL && b.address == address);
        let allowed = bound && match &q {
            Some(q) => store::system(&self.pool, &q.integration_id).await?.is_some_and(|s| s.enabled && s.config.email_answers),
            None => false,
        };
        Ok(q.zip(p).filter(|_| allowed))
    }
}
