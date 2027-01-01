//! 寄件佇列：先記下來再送。送出時逾時就是「結果不明」，不盲目重送（LINE 有固定重試鍵，可以安全重試）。
use super::store::{Person, System};
use super::*;
use crate::line_delivery::{OutMessage, ReplyError};
use crate::line_source::{self, sender_key};
use crate::line_store;
use crate::teams_api::{CardTarget, TeamsSendError};
use serde_json::{json, Value};
use sqlx::SqliteConnection;

/// reply token 收到後多久內還能用（官方約 1 分鐘，留餘裕）。
const TOKEN_TTL: i64 = 50;
/// LINE 的重試鍵有效 24 小時，留一點餘裕。
const RETRY_KEY_SECS: i64 = 23 * 3600;
const MAX_ATTEMPTS: i64 = 6;
pub const MAX_TEXT: usize = 8000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Payload {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<Link>,
    },
    Question {
        id: String,
    },
}

/// 送出結果。
pub(crate) enum Sent {
    /// 送出了；`Value` 是之後更新訊息要用的位置。
    Ok(Value),
    /// 確定沒送出。
    Rejected(String),
    /// 不必送了（提問已經結束），不用通知系統。
    Dropped(String),
    /// 不知道有沒有送到。
    Unknown(String),
    /// 確定沒送出（或可以安全重送），稍後再試。
    Retry(String),
}

pub struct NewOut<'a> {
    pub system: &'a System,
    pub kind: &'a str,
    pub ref_id: &'a str,
    pub target: &'a str,
    pub dest: &'a Dest,
    pub payload: &'a Payload,
    pub idem: Option<(&'a str, &'a str)>,
    /// LINE 預估計費則數；有免費 token 時是 0。
    pub cost: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Row {
    pub id: String,
    pub integration_id: String,
    pub kind: String,
    pub ref_id: String,
    pub target: String,
    pub channel: String,
    pub dest: String,
    pub payload: String,
    pub state: String,
    pub error: Option<String>,
    pub body_hash: String,
    pub cost: i64,
    pub attempts: i64,
    pub first_at: Option<i64>,
    pub via_reply: bool,
    pub created_at: i64,
    pub sent_at: Option<i64>,
}

const COLS: &str = "id, integration_id, kind, ref_id, target, channel, dest, payload, state, error, body_hash, cost, attempts, first_at, via_reply, created_at, sent_at";

impl Row {
    pub fn view(&self) -> Value {
        json!({"id": self.id, "to": self.target, "channel": self.channel, "status": self.state, "error": self.error, "created_at": self.created_at, "sent_at": self.sent_at})
    }
}

/// 保留 LINE 額度：這個月已用的加上這則不超過上限才成立（單一語句，同時送也不會超過）。
async fn reserve(c: &mut SqliteConnection, id: &str, system: &System, cost: i64, now: i64) -> Result<bool, sqlx::Error> {
    let month = month_start(now);
    Ok(sqlx::query(
        "UPDATE integration_outbox SET cost = ?1 WHERE id = ?2 AND ?1 + (SELECT COALESCE(SUM(cost), 0) FROM integration_outbox WHERE integration_id = ?3 AND channel = 'line' AND state != 'failed' AND created_at >= ?4 AND id != ?2) <= ?5",
    ).bind(cost).bind(id).bind(&system.id).bind(month).bind(system.config.line_monthly_cap).execute(c).await?.rows_affected() == 1)
}

fn month_start(now: i64) -> i64 {
    use chrono::{Datelike, TimeZone};
    let d = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default();
    chrono::Utc.with_ymd_and_hms(d.year(), d.month(), 1, 0, 0, 0).single().map(|t| t.timestamp()).unwrap_or(0)
}

fn over_cap() -> ApiErr {
    err(429, "超過這個系統本月的 LINE 計費則數上限")
}

/// 寫進佇列。額度不夠時回錯（呼叫端的交易要一起放棄）。
pub async fn enqueue(c: &mut SqliteConnection, n: &NewOut<'_>, now: i64) -> Res<String> {
    let id = new_id();
    sqlx::query("INSERT INTO integration_outbox (id, integration_id, kind, ref_id, target, channel, lane, dest, payload, idem_key, body_hash, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)")
        .bind(&id).bind(&n.system.id).bind(n.kind).bind(n.ref_id).bind(n.target).bind(&n.dest.channel).bind(n.dest.lane()).bind(store::json(n.dest)).bind(store::json(n.payload)).bind(n.idem.map(|i| i.0)).bind(n.idem.map(|i| i.1).unwrap_or("")).bind(now)
        .execute(&mut *c).await?;
    if n.cost > 0 && !reserve(c, &id, n.system, n.cost, now).await? {
        return Err(over_cap());
    }
    Ok(id)
}

/// 通知 API 的內容。
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MessageReq {
    pub to: String,
    pub text: String,
    #[serde(default)]
    pub link: Option<Link>,
    /// 指定管道；沒給就依個人偏好。
    #[serde(default)]
    pub channel: Option<String>,
    pub idempotency_key: String,
}

/// 檢查並遮蔽文字；回傳（文字, 有沒有遮蔽）。
pub(crate) fn safe_text(text: &str, max: usize) -> Res<(String, bool)> {
    let t = text.trim();
    if t.is_empty() {
        return Err(err(400, "內容不能是空的"));
    }
    if t.chars().count() > max {
        return Err(err(400, format!("內容最多 {max} 字")));
    }
    let r = crate::filter::redact(t);
    let hidden = r != t;
    Ok((r, hidden))
}

pub(crate) fn checked_key(k: &str) -> Res<&str> {
    let k = k.trim();
    if k.is_empty() || k.chars().count() > 200 { Err(err(400, "idempotency_key 要在 1 到 200 字之間")) } else { Ok(k) }
}

pub(crate) fn checked_link(l: &Option<Link>) -> Res<()> {
    let Some(l) = l else { return Ok(()) };
    let ok = reqwest::Url::parse(&l.url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) && l.url.len() <= 1000;
    if !ok || l.title.trim().is_empty() || l.title.chars().count() > 60 {
        return Err(err(400, "連結要有標題（60 字內）與 http(s) 網址"));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Notify,
    Ask,
    Converse,
}

impl Hub {
    /// 收件者代號 → 送去哪裡，同時檢查這個系統能不能送。人員回傳 `Some(Person)`。
    pub(crate) async fn resolve(&self, sys: &System, to: &str, only: Option<&str>, purpose: Purpose) -> Res<(Dest, Option<Person>)> {
        let to = to.trim();
        let denied = || err(403, format!("這個系統不能送給「{}」，或沒有這個收件目標", cut(to, 80)));
        if let Some(c) = only {
            if !sys.config.allows_channel(c) {
                return Err(err(403, "這個系統不能使用指定的管道"));
            }
        }
        let Some(reference) = to.strip_prefix("person:") else {
            if !sys.config.allows_alias(to) {
                return Err(denied());
            }
            let t = store::target(&self.pool, to).await?.ok_or_else(denied)?;
            if !sys.config.allows_channel(&t.dest.channel) || only.is_some_and(|c| c != t.dest.channel) {
                return Err(err(403, "這個系統不能使用收件目標所在的管道"));
            }
            if purpose == Purpose::Ask && t.dest.channel == EMAIL {
                return Err(err(400, "群組信箱不能用來提問，請指定人員"));
            }
            if purpose == Purpose::Converse {
                return Err(err(400, "只能對人員開始對話"));
            }
            return Ok((t.dest, None));
        };
        let p = store::person(&self.pool, reference).await?.filter(|p| sys.config.allows_person(p)).ok_or_else(denied)?;
        if !p.active {
            return Err(err(409, "這個人已停用"));
        }
        let mail_ok = self.gw.mail_ready().await && (purpose != Purpose::Ask || (sys.config.email_answers && !store::settings(&self.pool).await.public_url.is_empty()));
        let mut found = store::bindings(&self.pool, &p.id).await?;
        found.retain(|b| sys.config.allows_channel(&b.channel) && only.is_none_or(|c| c == b.channel) && (b.channel != EMAIL || mail_ok));
        found.sort_by_key(|b| (b.channel != p.preferred, CHANNELS.iter().position(|c| *c == b.channel)));
        let b = found.into_iter().next().ok_or_else(|| err(409, "這個人沒有可用的管道（尚未綁定，或這個系統不能使用）"))?;
        Ok((Dest { channel: b.channel, bot: b.bot, address: b.address, group: false, teams_conv: None, mail_token: None }, Some(p)))
    }

    /// LINE 預估計費則數：有免費 token 是 0；個人 1；群組＝人數。其他管道 0。
    pub(crate) async fn line_cost(&self, d: &Dest) -> Res<i64> {
        if d.channel != LINE || line_store::has_fresh_token(&self.pool, &d.bot, &sender_key(&d.address), self.now(), TOKEN_TTL).await? {
            return Ok(0);
        }
        self.push_cost(d).await
    }

    async fn push_cost(&self, d: &Dest) -> Res<i64> {
        if !d.group {
            return Ok(1);
        }
        let api = self.gw.line(&d.bot).await.ok_or_else(|| err(409, "LINE 官方帳號尚未設定憑證"))?;
        api.member_count(&d.address).await.map(|n| n as i64).ok_or_else(|| err(503, "查不到 LINE 群組人數，無法估算費用，請稍後再試"))
    }

    /// 發通知。
    pub async fn send_message(&self, sys: &System, r: MessageReq) -> Res<Value> {
        if !sys.config.notify {
            return Err(err(403, "這個系統沒有通知權限"));
        }
        let key = checked_key(&r.idempotency_key)?.to_string();
        let body_hash = hash(&store::json(&r));
        if let Some(old) = self.by_idem(&sys.id, &key).await? {
            return same_or_conflict(old, &body_hash);
        }
        let (text, redacted) = safe_text(&r.text, MAX_TEXT)?;
        checked_link(&r.link)?;
        let (dest, _) = self.resolve(sys, &r.to, r.channel.as_deref(), Purpose::Notify).await?;
        let cost = self.line_cost(&dest).await?;
        let payload = Payload::Text { text, link: r.link };
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        let n = NewOut { system: sys, kind: "message", ref_id: "", target: r.to.trim(), dest: &dest, payload: &payload, idem: Some((&key, &body_hash)), cost };
        let id = match enqueue(&mut tx, &n, now).await {
            Ok(id) => id,
            Err(e) => {
                drop(tx);
                // 同一把鍵同時送來兩次：另一個先寫進去了。
                return match self.by_idem(&sys.id, &key).await? {
                    Some(old) => same_or_conflict(old, &body_hash),
                    None => Err(e),
                };
            }
        };
        store::audit(&mut *tx, now, &sys.id, &sys.name, "message.create", r.to.trim(), &id).await?;
        tx.commit().await?;
        self.kick();
        let mut v = self.message(sys, &id).await?;
        v["redacted"] = json!(redacted);
        Ok(v)
    }

    async fn by_idem(&self, sys: &str, key: &str) -> Res<Option<Row>> {
        Ok(sqlx::query_as(&format!("SELECT {COLS} FROM integration_outbox WHERE integration_id = ? AND idem_key = ?")).bind(sys).bind(key).fetch_optional(&self.pool).await?)
    }

    pub async fn message(&self, sys: &System, id: &str) -> Res<Value> {
        let r: Option<Row> = sqlx::query_as(&format!("SELECT {COLS} FROM integration_outbox WHERE id = ? AND integration_id = ?")).bind(id).bind(&sys.id).fetch_optional(&self.pool).await?;
        r.map(|r| r.view()).ok_or_else(|| err(404, "找不到這則訊息"))
    }

    /// 送到一半就中斷的（程式結束，或記錄結果時資料庫出錯）。呼叫時沒有人在送，所以留在 `sending` 的都是。
    /// LINE push 用同一把重試鍵可以再送；其他一律標成結果不明。
    async fn recover(&self) -> Res<()> {
        let rows: Vec<Row> = sqlx::query_as(&format!("SELECT {COLS} FROM integration_outbox WHERE state = 'sending'")).fetch_all(&self.pool).await?;
        for r in rows {
            if r.channel == LINE && !r.via_reply {
                sqlx::query("UPDATE integration_outbox SET state = 'waiting' WHERE id = ?").bind(&r.id).execute(&self.pool).await?;
            } else {
                self.finish(&r, Sent::Unknown("送出途中中斷".into())).await?;
            }
        }
        Ok(())
    }

    /// 送出等待中的訊息：不同地方同時送，同一個地方依序送。
    pub(crate) async fn tick_outbox(&self) -> Res<()> {
        let _one = self.sending.lock().await;
        self.recover().await?;
        for _ in 0..50 {
            let rows: Vec<Row> = sqlx::query_as(&format!(
                "SELECT {COLS} FROM integration_outbox o WHERE state = 'waiting' AND next_at <= ? AND NOT EXISTS (SELECT 1 FROM integration_outbox p WHERE p.lane = o.lane AND p.state = 'waiting' AND p.seq < o.seq) ORDER BY seq LIMIT 20"
            )).bind(self.now()).fetch_all(&self.pool).await?;
            if rows.is_empty() {
                break;
            }
            for r in futures_util::future::join_all(rows.iter().map(|r| self.send_row(r))).await {
                r?;
            }
        }
        Ok(())
    }

    async fn send_row(&self, r: &Row) -> Res<()> {
        let claimed = sqlx::query("UPDATE integration_outbox SET state = 'sending', attempts = attempts + 1, first_at = COALESCE(first_at, ?) WHERE id = ? AND state = 'waiting'").bind(self.now()).bind(&r.id).execute(&self.pool).await?.rows_affected() == 1;
        if !claimed {
            return Ok(());
        }
        // 途中資料庫出錯：不確定送到哪一步，不能留在寄送中。
        let sent = self.dispatch(r).await.unwrap_or_else(|e| Sent::Unknown(format!("送出途中發生錯誤：{e}")));
        self.finish(r, sent).await
    }

    async fn dispatch(&self, r: &Row) -> Res<Sent> {
        let (Ok(dest), Ok(payload)) = (serde_json::from_str::<Dest>(&r.dest), serde_json::from_str::<Payload>(&r.payload)) else {
            return Ok(Sent::Rejected("內容損毀".into()));
        };
        let Some(sys) = store::system(&self.pool, &r.integration_id).await?.filter(|s| s.enabled) else {
            return Ok(Sent::Rejected("整合系統已停用或刪除".into()));
        };
        let q = match &payload {
            Payload::Question { id } => match self.question_row(id).await? {
                Some(q) if q.status == "open" && q.expires_at > self.now() => Some(q),
                _ => return Ok(Sent::Dropped("提問已經結束，不再送出".into())),
            },
            _ => None,
        };
        Ok(match dest.channel.as_str() {
            TEAMS => self.send_teams(&sys, &dest, &payload, q.as_ref()).await?,
            TELEGRAM => self.send_telegram(&sys, &dest, &payload, q.as_ref()).await,
            LINE => self.send_line(r, &sys, &dest, &payload, q.as_ref()).await?,
            EMAIL => self.send_email(&sys, &dest, &payload, q.as_ref()).await?,
            _ => Sent::Rejected("管道不存在".into()),
        })
    }

    async fn finish(&self, r: &Row, sent: Sent) -> Res<()> {
        let now = self.now();
        let quiet = matches!(sent, Sent::Dropped(_));
        let (state, error, sent_ref) = match sent {
            Sent::Ok(v) => ("sent", None, Some(v)),
            Sent::Rejected(e) | Sent::Dropped(e) => ("failed", Some(e), None),
            Sent::Unknown(e) => ("unknown", Some(e), None),
            Sent::Retry(e) if r.attempts + 1 < MAX_ATTEMPTS => {
                let wait = 5 << r.attempts.min(6);
                sqlx::query("UPDATE integration_outbox SET state = 'waiting', error = ?, next_at = ? WHERE id = ?").bind(e).bind(now + wait).bind(&r.id).execute(&self.pool).await?;
                return Ok(());
            }
            // LINE 重試到最後仍不確定前幾次有沒有送到。
            Sent::Retry(e) => (if r.channel == LINE { "unknown" } else { "failed" }, Some(e), None),
        };
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE integration_outbox SET state = ?, error = ?, sent_at = ? WHERE id = ?").bind(state).bind(&error).bind((state == "sent").then_some(now)).bind(&r.id).execute(&mut *tx).await?;
        if let Some(v) = sent_ref.filter(|_| r.kind == "question") {
            sqlx::query("UPDATE integration_questions SET sent_ref = ? WHERE id = ?").bind(v.to_string()).bind(&r.ref_id).execute(&mut *tx).await?;
        }
        if let Some(e) = &error {
            let mut data = json!({"message_id": r.id, "to": r.target, "channel": r.channel, "status": state, "error": e});
            match r.kind.as_str() {
                "question" => data["question_id"] = json!(r.ref_id),
                "conversation" | "notice" => data["conversation_id"] = json!(r.ref_id),
                _ => {}
            }
            // 平台自己發的提示（例如閒置通知）送不到，不必打擾系統。
            if r.kind != "notice" && !quiet && r.integration_id != store::TEST_CENTER {
                events::emit(&mut tx, &r.integration_id, "message.failed", if r.ref_id.is_empty() { &r.id } else { &r.ref_id }, data, now).await?;
            }
        }
        store::audit(&mut *tx, now, &r.integration_id, "system", &format!("message.{state}"), &r.target, &r.id).await?;
        tx.commit().await?;
        // 送出期間剛好被作答或撤回：補上更新，不留可以按的舊按鈕。
        if r.kind == "question" && state == "sent" {
            self.refresh(&r.ref_id).await;
        }
        if error.is_some() {
            self.gw.changed();
        }
        Ok(())
    }

    // ───────── 各管道 ─────────

    async fn send_teams(&self, sys: &System, d: &Dest, p: &Payload, q: Option<&questions::QuestionRow>) -> Res<Sent> {
        let api = self.gw.teams(&d.bot).await;
        if let (Some(at), Payload::Text { text, link }) = (&d.teams_conv, p) {
            let t = match link { Some(l) => format!("{text}\n\n[{}]({})", crate::teams_api::md_escape(&l.title), l.url), None => text.clone() };
            return Ok(match api.post_text(at, &t, &[]).await { Ok(()) => Sent::Ok(Value::Null), Err(e) => teams_err(e) });
        }
        let target = if d.group {
            match crate::teams_directory::channel(&self.pool, &d.bot, &d.address).await? {
                Some(c) => CardTarget::Channel { service_url: c.service_url, channel_id: c.channel_id, tenant: c.tenant },
                None => return Ok(Sent::Rejected("Bot 不在這個 Teams 頻道".into())),
            }
        } else {
            match crate::teams_directory::person(&self.pool, &d.bot, &d.address).await?.filter(|p| p.reachable()) {
                Some(p) => CardTarget::Person { service_url: p.service_url, user_id: p.user_id, conv: p.personal_conv, tenant: p.tenant },
                None => return Ok(Sent::Rejected("還不能私訊這個人：請他先傳一則訊息給 Bot".into())),
            }
        };
        let card = match (p, q) {
            (Payload::Text { text, link }, _) => {
                let actions = link.iter().map(|l| json!({"type": "Action.OpenUrl", "title": l.title, "url": l.url})).collect();
                questions::card(&sys.name, text, vec![], actions)
            }
            (_, Some(q)) => q.open_card(&sys.name),
            _ => return Ok(Sent::Rejected("內容損毀".into())),
        };
        Ok(match api.post_card(&target, &card).await { Ok(at) => Sent::Ok(serde_json::to_value(at).unwrap_or_default()), Err(e) => teams_err(e) })
    }

    async fn send_telegram(&self, sys: &System, d: &Dest, p: &Payload, q: Option<&questions::QuestionRow>) -> Sent {
        let mut parts = line_source::split_message(&plain(sys, p, q), 4000);
        let last = parts.pop().unwrap_or_default();
        for (i, part) in parts.iter().enumerate() {
            match self.tg("sendMessage", json!({"chat_id": tg_chat(&d.address), "text": part})).await {
                Sent::Ok(_) => {}
                // 前面已經送出一部分：重送會重複。
                Sent::Retry(e) | Sent::Rejected(e) if i > 0 => return Sent::Unknown(format!("只送出一部分：{e}")),
                other => return other,
            }
        }
        let mut body = json!({"chat_id": tg_chat(&d.address), "text": last});
        if let Some(q) = q {
            body["reply_markup"] = json!({"inline_keyboard": q.buttons().iter().map(|(label, data)| json!([{"text": label, "callback_data": data}])).collect::<Vec<_>>()});
        }
        match self.tg("sendMessage", body).await {
            Sent::Ok(v) => Sent::Ok(json!({"chat": d.address, "message_id": v.pointer("/result/message_id").cloned().unwrap_or_default()})),
            Sent::Retry(e) | Sent::Rejected(e) if !parts.is_empty() => Sent::Unknown(format!("只送出一部分：{e}")),
            other => other,
        }
    }

    /// 呼叫 Telegram。
    pub(crate) async fn tg(&self, method: &str, body: Value) -> Sent {
        let Some((base, token)) = self.gw.telegram().await else { return Sent::Rejected("尚未設定 Telegram 機器人".into()) };
        let res = match self.http.post(format!("{base}/bot{token}/{method}")).timeout(Duration::from_secs(30)).json(&body).send().await {
            Ok(r) => r,
            // 錯誤訊息裡的網址含機器人金鑰，一定要拿掉。
            Err(e) if e.is_connect() => return Sent::Retry(format!("連不到 Telegram：{}", e.without_url())),
            Err(e) => return Sent::Unknown(format!("Telegram 沒有回應：{}", e.without_url())),
        };
        let status = res.status();
        let v: Value = res.json().await.unwrap_or_default();
        if status.is_success() {
            return Sent::Ok(v);
        }
        let e = format!("Telegram 回應 HTTP {} {}", status.as_u16(), v["description"].as_str().unwrap_or_default());
        match status.as_u16() {
            429 => Sent::Retry(e),
            s if s >= 500 => Sent::Unknown(e),
            _ => Sent::Rejected(e),
        }
    }

    async fn send_line(&self, r: &Row, sys: &System, d: &Dest, p: &Payload, q: Option<&questions::QuestionRow>) -> Res<Sent> {
        let Some(api) = self.gw.line(&d.bot).await else { return Ok(Sent::Rejected("LINE 官方帳號尚未設定憑證".into())) };
        let msgs: Vec<OutMessage> = match q {
            Some(q) => vec![q.line_message(&sys.name)],
            None => line_source::split_message(&plain(sys, p, q), line_source::SEGMENT_CHARS).into_iter().map(OutMessage::Text).collect(),
        };
        let chat = sender_key(&d.address);
        let now = self.now();
        let day = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default().format("%Y-%m-%d").to_string();
        // LINE 只在 24 小時內認得同一把重試鍵；更久以前送過的再送可能重複。
        if r.attempts > 0 && r.first_at.is_some_and(|t| now - t > RETRY_KEY_SECS) {
            return Ok(Sent::Unknown("距離第一次送出太久，無法確認是否已送達".into()));
        }
        // 之前 push 過（可能已送到）就不能改用 reply，否則會重複。
        if r.attempts == 0 && msgs.len() <= line_source::MAX_PER_REQUEST {
            if let Some(token) = line_store::take_fresh_token(&self.pool, &d.bot, &chat, now, TOKEN_TTL).await? {
                sqlx::query("UPDATE integration_outbox SET via_reply = 1 WHERE id = ?").bind(&r.id).execute(&self.pool).await?;
                match api.reply_messages(&token, &msgs).await {
                    Ok(()) => {
                        // 已經送出：記帳失敗不能改變結果。
                        if let Err(e) = sqlx::query("UPDATE integration_outbox SET cost = 0 WHERE id = ?").bind(&r.id).execute(&self.pool).await {
                            log::warn!("訊息平台：記錄 LINE 用量失敗：{e}");
                        }
                        self.count_usage(&d.bot, &day, &chat, "reply", 0).await;
                        return Ok(Sent::Ok(Value::Null));
                    }
                    Err(ReplyError::InvalidToken) => {}
                    // LINE 明確拒絕（HTTP 4xx）才改用推播；沒有回應的話可能已經送到。
                    Err(ReplyError::Other(e)) if e.contains("HTTP 4") => log::info!("訊息平台：LINE 免費回覆被拒，改用推播：{e}"),
                    Err(ReplyError::Other(e)) => return Ok(Sent::Unknown(e)),
                }
                sqlx::query("UPDATE integration_outbox SET via_reply = 0 WHERE id = ?").bind(&r.id).execute(&self.pool).await?;
            }
        }
        // 建立時以為有免費 token：現在要付費，補保留額度。
        let mut cost = r.cost;
        if cost == 0 {
            cost = match self.push_cost(d).await {
                Ok(c) => c,
                Err(e) if e.status == 503 => return Ok(Sent::Retry(e.msg)),
                Err(e) => return Ok(Sent::Rejected(e.msg)),
            };
            if !reserve(&mut *self.pool.acquire().await?, &r.id, sys, cost, now).await? {
                return Ok(Sent::Rejected(over_cap().msg));
            }
        }
        match api.push_messages(&d.address, &msgs, &r.id).await {
            Ok(()) => {
                self.count_usage(&d.bot, &day, &chat, "push", cost).await;
                Ok(Sent::Ok(Value::Null))
            }
            Err(e) if e.contains("HTTP 4") || e.contains("尚未設定") => Ok(Sent::Rejected(e)),
            Err(e) => Ok(Sent::Retry(e)),
        }
    }

    async fn count_usage(&self, bot: &str, day: &str, chat: &str, kind: &str, cost: i64) {
        if let Err(e) = line_store::usage_add(&self.pool, bot, day, chat, kind, 1, cost).await {
            log::warn!("訊息平台：記錄 LINE 用量失敗：{e}");
        }
    }

    async fn send_email(&self, sys: &System, d: &Dest, p: &Payload, q: Option<&questions::QuestionRow>) -> Res<Sent> {
        let mut body = plain(sys, p, q);
        let mut subject = format!("[{}] {}", sys.name, cut(first_line(match (p, q) { (Payload::Text { text, .. }, _) => text, (_, Some(q)) => &q.text, _ => "" }), 80));
        if let Some(q) = q {
            let base = store::settings(&self.pool).await.public_url;
            if base.is_empty() || !sys.config.email_answers {
                return Ok(Sent::Rejected("Email 作答已停用".into()));
            }
            let Some(person) = store::person_by_address(&self.pool, EMAIL, "", &d.address).await? else { return Ok(Sent::Rejected("信箱已解除綁定".into())) };
            let code = self.new_answer_link(q, &person.id, &d.address).await?;
            body.push_str(&format!("\n\n請開啟以下連結作答（{} 前有效，請勿轉寄）：\n{base}/i/q/{code}\n\n直接回覆這封信不會算作答案。", local_time(q.expires_at)));
        }
        if let Some(t) = &d.mail_token {
            subject.push_str(&format!(" [#{t}]"));
            body.push_str("\n\n——\n直接回覆這封信即可繼續對話（請保留主旨中的編號）；回覆「結束」可結束對話。");
        }
        // 寄信函式只給文字錯誤，分不出信有沒有被收下：除了「沒設定」都算結果不明。
        Ok(match self.gw.mail(&d.address, &subject.replace(['\r', '\n'], " "), &body).await {
            Ok(()) => Sent::Ok(Value::Null),
            Err(e) if e.contains("尚未設定") || e.contains("地址無效") => Sent::Rejected(e),
            Err(e) => Sent::Unknown(e),
        })
    }
}

pub(crate) fn local_time(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(ts, 0).single().map(|t| t.format("%Y-%m-%d %H:%M %:z").to_string()).unwrap_or_default()
}

fn same_or_conflict(old: Row, body_hash: &str) -> Res<Value> {
    if old.body_hash == body_hash { Ok(old.view()) } else { Err(err(409, "同一個 idempotency_key 已經用在不同的內容")) }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or_default()
}

/// 純文字版本（Telegram、LINE、Email），開頭標明是哪個系統送的。
fn plain(sys: &System, p: &Payload, q: Option<&questions::QuestionRow>) -> String {
    match (p, q) {
        (Payload::Text { text, link }, _) => {
            let l = link.as_ref().map(|l| format!("\n\n{}：{}", l.title, l.url)).unwrap_or_default();
            format!("【{}】\n{text}{l}", sys.name)
        }
        (_, Some(q)) => format!("【{}】需要你的回覆\n{}", sys.name, q.text),
        _ => String::new(),
    }
}

pub(crate) fn tg_chat(address: &str) -> Value {
    address.parse::<i64>().map(|n| json!(n)).unwrap_or_else(|_| json!(address))
}

fn teams_err(e: TeamsSendError) -> Sent {
    let msg = e.to_string();
    match e {
        TeamsSendError::Http { status, .. } if status >= 500 || status == 200 => Sent::Unknown(msg),
        TeamsSendError::Network(_) => Sent::Unknown(msg),
        _ => Sent::Rejected(msg),
    }
}
