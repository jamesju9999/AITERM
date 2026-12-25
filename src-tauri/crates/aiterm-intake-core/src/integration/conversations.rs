//! 對話，以及「收到的訊息該給誰」的分流。
//! 順序：綁定代碼 → 等著補的說明或回覆提問 → 進行中的對話 → 開始對話的指令 → 交還給服務台（回 `false`）。
use super::outbox::{checked_key, enqueue, safe_text, Link, NewOut, Payload, Purpose, Sent, MAX_TEXT};
use super::store::{Person, System};
use super::*;
use crate::attach::Raw;
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;

const IDLE_SECS: i64 = 1800;
/// 使用者傳來的附件可以下載多久。
const FILE_SECS: i64 = 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// 與機器人的私訊。
    Direct,
    /// Teams 頻道的討論串（每次都要 @Bot）。
    Thread,
    /// LINE／Telegram 群組：只能作答，不能對話。
    Group,
}

/// 一則已驗證來源的訊息。
#[derive(Debug, Clone)]
pub struct Inbound {
    pub channel: &'static str,
    pub bot: String,
    pub place: Place,
    /// 群組或討論串的 id；私訊不看這個。
    pub chat: String,
    /// 發言者的帳號；認不出來是空字串。
    pub address: String,
    pub message_id: String,
    pub text: String,
    /// 有 @ 機器人（LINE 群組）。
    pub mentioned: bool,
    /// 回覆的是哪一則（Telegram）。
    pub reply_to: Option<String>,
    /// LINE 的免費回覆憑證。
    pub reply_token: Option<String>,
    pub teams_conv: Option<CardRef>,
}

/// 確定要收下這則訊息才會呼叫：不替服務台或陌生人下載東西。回傳（檔案, 失敗幾個）。
pub type Fetch = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = (Vec<Raw>, usize)> + Send>> + Send + Sync>;

pub fn no_files() -> Fetch {
    Arc::new(|| Box::pin(async { (Vec::new(), 0) }))
}

/// Telegram 的一則訊息。
pub fn telegram_inbound(chat: i64, private: bool, from: Option<i64>, message_id: i64, text: &str, reply_to: Option<i64>) -> Inbound {
    Inbound {
        channel: TELEGRAM,
        bot: String::new(),
        place: if private { Place::Direct } else { Place::Group },
        chat: chat.to_string(),
        address: from.map(|f| f.to_string()).unwrap_or_default(),
        // 訊息編號只在聊天室內唯一。
        message_id: format!("{chat}:{message_id}"),
        text: text.to_string(),
        mentioned: false,
        reply_to: reply_to.map(|r| r.to_string()),
        reply_token: None,
        teams_conv: None,
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct Conv {
    id: String,
    integration_id: String,
    person_id: String,
    channel: String,
    dest: String,
    status: String,
    started_by: String,
    started_at: i64,
    last_at: i64,
    ended_at: Option<i64>,
    end_reason: Option<String>,
}

const COLS: &str = "id, integration_id, person_id, channel, dest, status, started_by, started_at, last_at, ended_at, end_reason";

impl Conv {
    fn view(&self) -> Value {
        json!({"id": self.id, "person_id": self.person_id, "channel": self.channel, "status": self.status, "started_by": self.started_by, "started_at": self.started_at, "last_at": self.last_at, "ended_at": self.ended_at, "end_reason": self.end_reason})
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StartReq {
    pub to: String,
    pub text: String,
    #[serde(default)]
    pub channel: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SayReq {
    pub text: String,
    #[serde(default)]
    pub link: Option<Link>,
    pub idempotency_key: String,
}

fn is_end(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    t == "結束" || t == "/end" || t.starts_with("/end@")
}

/// 開頭的指令（去掉 Telegram 的 `@機器人名稱`）與其餘內容。
fn split_command(text: &str) -> Option<(String, String)> {
    let t = text.trim();
    if !t.starts_with('/') {
        return None;
    }
    let (head, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
    Some((head.split('@').next().unwrap_or(head).to_lowercase(), rest.trim().to_string()))
}

fn person_json(p: &Person) -> Value {
    json!({"id": p.id, "external_ref": p.external_ref, "name": p.display_name})
}

impl Hub {
    /// 收到一則訊息：由這裡處理就回 `true`，宿主不要再開題；`false` 表示照原本的服務台流程走。
    /// 另開工作執行：收訊迴圈被重啟時，處理到一半的訊息仍會做完。
    pub async fn route(self: &Arc<Self>, m: Inbound, fetch: Fetch) -> bool {
        if !self.gw.active() {
            return false;
        }
        let hub = self.clone();
        tokio::spawn(async move { hub.route_retrying(m, fetch).await }).await.unwrap_or(true)
    }

    async fn route_retrying(&self, m: Inbound, fetch: Fetch) -> bool {
        // 各平台都已回覆收到、不會再送一次：暫時的錯誤在這裡重試。
        for wait in [300, 1000, 0] {
            match self.route_inner(m.clone(), fetch.clone()).await {
                Ok(v) => return v,
                Err(e) => log::warn!("訊息平台：處理訊息失敗：{e}"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
        }
        // 不確定該給誰時不能交給服務台：內容可能是給別的系統的。請使用者重傳。
        self.say(&m, "剛才的訊息沒有處理成功，請再傳一次。").await;
        true
    }

    async fn route_inner(&self, mut m: Inbound, fetch: Fetch) -> Res<bool> {
        // 沒有用到訊息平台：完全不介入。
        let used: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM integrations) OR EXISTS (SELECT 1 FROM link_codes WHERE kind = 'code' AND used_at IS NULL)").fetch_one(&self.pool).await.unwrap_or(false);
        if !used {
            return Ok(false);
        }
        if !m.address.is_empty() {
            m.address = store::normalize_address(m.channel, &m.address);
        }
        if m.place == Place::Direct {
            m.chat = m.address.clone();
        }
        let seen: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM integration_seen WHERE channel = ? AND bot = ? AND message_id = ? AND (done = 1 OR owner = ?))").bind(m.channel).bind(&m.bot).bind(&m.message_id).bind(&self.boot).fetch_one(&self.pool).await?;
        if seen {
            return Ok(true);
        }
        if let Some(code) = super::link::code_in(&m.text) {
            return self.claimed(&m, async {
                let reply = if m.place == Place::Direct { self.redeem(m.channel, &m.bot, &m.address, &code).await? } else { "請把綁定代碼私訊給我，不要貼在群組。".into() };
                self.say(&m, &reply).await;
                Ok(())
            }).await;
        }
        if m.address.is_empty() {
            return Ok(false);
        }
        let Some(p) = store::person_by_address(&self.pool, m.channel, &m.bot, &m.address).await?.filter(|p| p.active) else { return Ok(false) };
        let waiting: Option<(Option<String>, Option<String>)> = sqlx::query_as("SELECT w.prompt, CAST(json_extract(q.sent_ref, '$.message_id') AS TEXT) FROM integration_pending w LEFT JOIN integration_questions q ON q.id = w.question_id WHERE w.channel = ? AND w.bot = ? AND w.chat = ? AND w.person_id = ? AND w.expires_at > ?").bind(m.channel).bind(&m.bot).bind(&m.chat).bind(&p.id).bind(self.now()).fetch_optional(&self.pool).await?;
        if let Some((prompt, question)) = waiting {
            // 群組裡要明確對機器人說才算補說明：LINE 要 @，Telegram 要回覆機器人的那則提示或提問。
            let to_us = match m.place {
                Place::Direct | Place::Thread => true,
                Place::Group => m.mentioned || m.reply_to.as_ref().is_some_and(|r| prompt.as_ref() == Some(r) || question.as_ref() == Some(r)),
            };
            if to_us {
                return self.claimed(&m, async {
                    let text = strip_mention(&m);
                    if let Some(r) = self.pending_reason(m.channel, &m.bot, &m.chat, &p, &text).await? {
                        self.say(&m, &r).await;
                    }
                    Ok(())
                }).await;
            }
        }
        if let Some(q) = self.replied_question(&m).await? {
            return self.claimed(&m, async {
                let text_opt = q.opts().iter().position(|o| o.id == super::questions::TEXT_OPTION);
                let reply = match text_opt {
                    Some(i) => match self.answer(&q, Some(&p), i, &m.text, m.channel, "telegram_user_id").await? {
                        super::questions::Answered::Ok(t) | super::questions::Answered::No(t) => t,
                        super::questions::Answered::NeedReason => "請用文字回答。".into(),
                    },
                    None => "請按訊息裡的按鈕作答。".into(),
                };
                self.say(&m, &reply).await;
                Ok(())
            }).await;
        }
        if m.place == Place::Group {
            return Ok(false);
        }
        if let Some(c) = self.open_conv(&m, &p).await? {
            return self.claimed(&m, self.continue_conv(&m, &p, c, fetch)).await;
        }
        let Some((cmd, rest)) = split_command(&m.text) else { return Ok(false) };
        let sys = store::systems(&self.pool).await?.into_iter().find(|s| s.enabled && s.config.converse && s.config.command == cmd && s.config.allows_channel(m.channel) && s.config.allows_person(&p));
        let Some(sys) = sys else { return Ok(false) };
        self.claimed(&m, self.start_by_user(&m, &p, &sys, &rest, fetch)).await
    }

    /// 記下「這則由我們處理」再做事；同一則重送只做一次。做失敗就取消記號，才能重試。
    async fn claimed(&self, m: &Inbound, work: impl Future<Output = Res<()>>) -> Res<bool> {
        // 上次執行中斷、沒做完的可以接手重做。
        let first = sqlx::query("INSERT INTO integration_seen (channel, bot, message_id, at, owner) VALUES (?,?,?,?,?) ON CONFLICT DO UPDATE SET at = excluded.at, owner = excluded.owner WHERE done = 0 AND owner != excluded.owner").bind(m.channel).bind(&m.bot).bind(&m.message_id).bind(self.now()).bind(&self.boot).execute(&self.pool).await?.rows_affected() == 1;
        if !first {
            return Ok(true);
        }
        if let Err(e) = work.await {
            sqlx::query("DELETE FROM integration_seen WHERE channel = ? AND bot = ? AND message_id = ?").bind(m.channel).bind(&m.bot).bind(&m.message_id).execute(&self.pool).await?;
            return Err(e);
        }
        // 標記失敗沒關係：這次執行期間不會重做。
        sqlx::query("UPDATE integration_seen SET done = 1 WHERE channel = ? AND bot = ? AND message_id = ?").bind(m.channel).bind(&m.bot).bind(&m.message_id).execute(&self.pool).await.ok();
        Ok(true)
    }

    /// Telegram：回覆的是不是某則還留著的提問。
    async fn replied_question(&self, m: &Inbound) -> Res<Option<super::questions::QuestionRow>> {
        let Some(mid) = m.reply_to.as_deref().filter(|_| m.channel == TELEGRAM) else { return Ok(None) };
        let chat = if m.place == Place::Direct { &m.address } else { &m.chat };
        let id: Option<String> = sqlx::query_scalar("SELECT id FROM integration_questions WHERE sent_ref IS NOT NULL AND json_extract(sent_ref, '$.chat') = ? AND CAST(json_extract(sent_ref, '$.message_id') AS TEXT) = ? LIMIT 1").bind(chat).bind(mid).fetch_optional(&self.pool).await?;
        match id { Some(id) => self.question_row(&id).await, None => Ok(None) }
    }

    async fn open_conv(&self, m: &Inbound, p: &Person) -> Res<Option<Conv>> {
        Ok(sqlx::query_as(&format!("SELECT {COLS} FROM integration_conversations WHERE channel = ? AND bot = ? AND chat = ? AND person_id = ? AND status = 'open'")).bind(m.channel).bind(&m.bot).bind(&m.chat).bind(&p.id).fetch_optional(&self.pool).await?)
    }

    async fn conv(&self, id: &str) -> Res<Option<Conv>> {
        Ok(sqlx::query_as(&format!("SELECT {COLS} FROM integration_conversations WHERE id = ?")).bind(id).fetch_optional(&self.pool).await?)
    }

    async fn start_by_user(&self, m: &Inbound, p: &Person, sys: &System, text: &str, fetch: Fetch) -> Res<()> {
        let dest = Dest { channel: m.channel.into(), bot: m.bot.clone(), address: m.address.clone(), group: false, teams_conv: m.teams_conv.clone(), mail_token: None };
        let (id, now) = (new_id(), self.now());
        let files = self.store_files(&sys.id, fetch).await?;
        // LINE 的免費回覆憑證留給系統的第一則回覆，不拿來說「已開始」。要在通知系統之前存好。
        let kept = m.channel == LINE && m.reply_token.is_some();
        if kept {
            self.keep_token(m).await?;
        }
        let mut tx = self.pool.begin().await?;
        let n = sqlx::query("INSERT INTO integration_conversations (id, integration_id, person_id, channel, bot, chat, dest, started_by, started_at, last_at, waiting_since) VALUES (?,?,?,?,?,?,?,'user',?,?,?) ON CONFLICT DO NOTHING")
            .bind(&id).bind(&sys.id).bind(&p.id).bind(m.channel).bind(&m.bot).bind(&m.chat).bind(store::json(&dest)).bind(now).bind(now).bind(now).execute(&mut *tx).await?.rows_affected();
        if n == 0 {
            return Err(err(409, "這個聊天室剛剛已經開始另一段對話"));
        }
        events::emit(&mut tx, &sys.id, "conversation.started", &id, json!({"conversation_id": id, "person": person_json(p), "channel": m.channel, "started_by": "user", "text": text, "files": files.0, "files_failed": files.1, "trust": "verified"}), now).await?;
        store::audit(&mut *tx, now, &sys.id, &p.display_name, "conversation.started", &id, m.channel).await?;
        tx.commit().await?;
        if !kept {
            self.say(m, &format!("已開始與「{}」的對話，傳「結束」可以離開。", sys.name)).await;
        }
        Ok(())
    }

    async fn keep_token(&self, m: &Inbound) -> Res<()> {
        if let Some(t) = &m.reply_token {
            crate::line_store::put_token(&self.pool, &m.bot, &crate::line_source::sender_key(&m.chat), t, self.now()).await?;
        }
        Ok(())
    }

    async fn continue_conv(&self, m: &Inbound, p: &Person, c: Conv, fetch: Fetch) -> Res<()> {
        let sys = store::system(&self.pool, &c.integration_id).await?.filter(|s| s.enabled && s.config.converse && s.config.allows_channel(m.channel) && s.config.allows_person(p));
        let Some(sys) = sys else {
            self.end_conv(&c, "not_allowed", false).await?;
            self.say(m, "這個系統已停用，或已經不能與你對話，對話已結束。").await;
            return Ok(());
        };
        if is_end(&m.text) {
            self.end_conv(&c, "user", false).await?;
            self.say(m, &format!("已結束與「{}」的對話。", sys.name)).await;
            return Ok(());
        }
        if let Some((cmd, _)) = split_command(&m.text) {
            if store::systems(&self.pool).await?.iter().any(|s| s.enabled && s.config.command == cmd) {
                self.say(m, &format!("你正在與「{}」對話，請先傳「結束」再開始新的對話。", sys.name)).await;
                return Ok(());
            }
        }
        let files = self.store_files(&sys.id, fetch).await?;
        if m.channel == LINE {
            self.keep_token(m).await?;
        }
        if !self.forward(&c, p, &m.message_id, &m.text, files, m.teams_conv.as_ref(), "verified").await? {
            self.say(m, "這段對話已經結束。").await;
        }
        Ok(())
    }

    /// 把使用者的話交給系統；對話剛好結束了就回 `false`。
    #[allow(clippy::too_many_arguments)]
    async fn forward(&self, c: &Conv, p: &Person, message_id: &str, text: &str, files: (Vec<Value>, usize), at: Option<&CardRef>, trust: &str) -> Res<bool> {
        let now = self.now();
        let mut dest: Dest = serde_json::from_str(&c.dest).map_err(|_| err(500, "對話位址損毀"))?;
        if at.is_some() {
            dest.teams_conv = at.cloned();
        }
        let mut tx = self.pool.begin().await?;
        let n = sqlx::query("UPDATE integration_conversations SET last_at = ?1, waiting_since = COALESCE(waiting_since, ?1), dest = ?2 WHERE id = ?3 AND status = 'open'").bind(now).bind(store::json(&dest)).bind(&c.id).execute(&mut *tx).await?.rows_affected();
        if n == 0 {
            return Ok(false);
        }
        events::emit(&mut tx, &c.integration_id, "conversation.message", &c.id, json!({"conversation_id": c.id, "message_id": message_id, "person": person_json(p), "channel": c.channel, "text": text, "files": files.0, "files_failed": files.1, "trust": trust}), now).await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn store_files(&self, system: &str, fetch: Fetch) -> Res<(Vec<Value>, usize)> {
        let (files, mut failed) = fetch().await;
        let mut out = Vec::new();
        for f in files.into_iter().take(crate::attach::MAX_FILES) {
            if f.bytes.len() > crate::attach::MAX_BYTES {
                failed += 1;
                continue;
            }
            let (id, now) = (random(), self.now());
            let path = self.files_root.join(&id);
            let size = f.bytes.len() as i64;
            let saved = std::fs::create_dir_all(&self.files_root).and_then(|_| std::fs::write(&path, &f.bytes));
            if let Err(e) = saved {
                log::warn!("訊息平台：儲存附件失敗：{e}");
                failed += 1;
                continue;
            }
            sqlx::query("INSERT INTO integration_files (id, integration_id, name, path, size, expires_at) VALUES (?,?,?,?,?,?)").bind(&id).bind(system).bind(&f.name).bind(path.to_string_lossy().as_ref()).bind(size).bind(now + FILE_SECS).execute(&self.pool).await?;
            out.push(json!({"name": f.name, "size": size, "url": format!("/v1/integrations/files/{id}"), "expires_at": now + FILE_SECS}));
        }
        Ok((out, failed))
    }

    /// 附件內容：只給收到它的系統，過期就沒有。
    pub(crate) async fn file(&self, sys: &System, id: &str) -> Res<(String, Vec<u8>)> {
        let gone = || err(404, "找不到這個檔案，或已經過期");
        let hit: Option<(String, String)> = sqlx::query_as("SELECT name, path FROM integration_files WHERE id = ? AND integration_id = ? AND expires_at > ?").bind(id).bind(&sys.id).bind(self.now()).fetch_optional(&self.pool).await?;
        let (name, path) = hit.ok_or_else(gone)?;
        Ok((name, tokio::fs::read(path).await.map_err(|_| gone())?))
    }

    /// 直接回一句話（不進寄件佇列、不計費）。LINE 只用這則訊息的免費憑證；失敗只記錄。
    pub(crate) async fn say(&self, m: &Inbound, text: &str) {
        let r = match m.channel {
            TEAMS => match &m.teams_conv {
                Some(at) => self.gw.teams(&m.bot).await.post_text(at, text, &[]).await.map_err(|e| e.to_string()),
                None => Ok(()),
            },
            TELEGRAM => {
                let mut b = json!({"chat_id": super::outbox::tg_chat(&m.chat), "text": text});
                if m.place == Place::Group {
                    let id = m.message_id.rsplit(':').next().unwrap_or_default();
                    b["reply_parameters"] = json!({"message_id": super::outbox::tg_chat(id), "allow_sending_without_reply": true});
                }
                match self.tg("sendMessage", b).await { Sent::Ok(_) => Ok(()), Sent::Rejected(e) | Sent::Dropped(e) | Sent::Unknown(e) | Sent::Retry(e) => Err(e) }
            }
            LINE => match (&m.reply_token, self.gw.line(&m.bot).await) {
                (Some(t), Some(api)) => api.reply(t, &[text.to_string()]).await.map_err(|e| format!("{e:?}")),
                _ => Ok(()),
            },
            EMAIL => self.gw.mail(&m.address, "關於你的回覆", text).await,
            _ => Ok(()),
        };
        if let Err(e) = r {
            log::warn!("訊息平台：回覆使用者失敗：{e}");
        }
    }

    // ───────── Telegram ─────────

    /// Telegram 按鈕。不是訊息平台的按鈕回 `false`。
    pub async fn telegram_callback(&self, callback_id: &str, chat: i64, from: i64, data: &str) -> bool {
        if !self.gw.active() {
            return false;
        }
        let Some(text) = self.button(TELEGRAM, "", &chat.to_string(), &from.to_string(), data).await else { return false };
        // 按鈕上的提示一下就消失、上限 200 字；要使用者接著輸入的話另外傳一則。
        let _ = self.tg("answerCallbackQuery", json!({"callback_query_id": callback_id, "text": cut(&text, 190)})).await;
        if text.contains("需要說明") {
            let mut b = json!({"chat_id": chat, "text": text});
            if chat == from {
                b["reply_markup"] = json!({"force_reply": true});
            }
            // 記住提示是哪一則：群組裡只有回覆它（或提問本身）才算補說明。
            if let Sent::Ok(v) = self.tg("sendMessage", b).await {
                if let Some(id) = v.pointer("/result/message_id").and_then(Value::as_i64) {
                    let r = sqlx::query("UPDATE integration_pending SET prompt = ?1 WHERE channel = 'telegram' AND chat = ?2 AND person_id = (SELECT person_id FROM person_channels WHERE channel = 'telegram' AND address = ?3)").bind(id.to_string()).bind(chat.to_string()).bind(from.to_string()).execute(&self.pool).await;
                    if let Err(e) = r {
                        log::warn!("訊息平台：{e}");
                    }
                }
            }
        }
        true
    }

    // ───────── Email ─────────

    /// 收到一封信：主旨帶有對話編號就由這裡處理。寄件人可以偽造，所以只當成低可信度的訊息。
    /// 出錯時呼叫端不可以改交給服務台；能重取這封信的就稍後再試。
    pub async fn route_mail(&self, raw: &[u8]) -> Res<bool> {
        if !self.gw.active() {
            return Ok(false);
        }
        self.route_mail_inner(raw).await
    }

    async fn route_mail_inner(&self, raw: &[u8]) -> Res<bool> {
        if !uses(&self.pool, EMAIL).await {
            return Ok(false);
        }
        let Some(mail) = crate::mail_source::parse(raw) else { return Ok(false) };
        let Some(token) = mail_token(&mail.headers.subject) else { return Ok(false) };
        let c: Option<Conv> = sqlx::query_as(&format!("SELECT {COLS} FROM integration_conversations WHERE channel = 'email' AND chat = ?")).bind(&token).fetch_optional(&self.pool).await?;
        let Some(c) = c else { return Ok(false) };
        let from = crate::rules::normalize(&mail.headers.from);
        let person = store::person_by_address(&self.pool, EMAIL, "", &from).await?.filter(|p| p.active && p.id == c.person_id);
        let Some(p) = person else {
            store::audit(&self.pool, self.now(), &c.integration_id, "system", "conversation.mail_refused", &c.id, "寄件人不是這段對話的人").await?;
            return Ok(true);
        };
        let m = Inbound { channel: EMAIL, bot: String::new(), place: Place::Direct, chat: token, address: from, message_id: if mail.message_id.is_empty() { hash(&String::from_utf8_lossy(raw)) } else { mail.message_id.clone() }, text: new_part(&mail.body), mentioned: false, reply_to: None, reply_token: None, teams_conv: None };
        self.claimed(&m, async {
            let on = store::system(&self.pool, &c.integration_id).await?.is_some_and(|s| s.enabled && s.config.converse && s.config.allows_channel(EMAIL) && s.config.allows_person(&p));
            if c.status != "open" || !on {
                // 不自動回信：對方可能是自動回覆，兩邊會一直互寄。
                return Ok(());
            }
            if is_end(&m.text) {
                self.end_conv(&c, "user", false).await?;
                return Ok(());
            }
            let files = mail.files;
            let files = self.store_files(&c.integration_id, Arc::new(move || { let f = files.clone(); Box::pin(async move { (f, 0) }) })).await?;
            self.forward(&c, &p, &m.message_id, &m.text, files, None, "low").await?;
            Ok(())
        }).await
    }

    // ───────── 系統端 ─────────

    fn may_converse(sys: &System) -> Res<()> {
        if sys.config.converse { Ok(()) } else { Err(err(403, "這個系統沒有對話權限")) }
    }

    /// 重複的請求：回傳原本那段對話。
    async fn conv_by_idem(&self, sys: &System, key: &str, body_hash: &str) -> Res<Option<(String, String)>> {
        let old: Option<(String, String, String)> = sqlx::query_as("SELECT id, ref_id, body_hash FROM integration_outbox WHERE integration_id = ? AND idem_key = ?").bind(&sys.id).bind(key).fetch_optional(&self.pool).await?;
        match old {
            Some((id, r, h)) if h == body_hash => Ok(Some((id, r))),
            Some(_) => Err(err(409, "同一個 idempotency_key 已經用在不同的內容")),
            None => Ok(None),
        }
    }

    pub async fn start_conversation(&self, sys: &System, r: StartReq) -> Res<Value> {
        Self::may_converse(sys)?;
        let key = checked_key(&r.idempotency_key)?.to_string();
        let body_hash = hash(&store::json(&r));
        if let Some((_, conv)) = self.conv_by_idem(sys, &key, &body_hash).await? {
            return self.conversation(sys, &conv).await;
        }
        let (text, redacted) = safe_text(&r.text, MAX_TEXT)?;
        let (mut dest, p) = self.resolve(sys, &r.to, r.channel.as_deref(), Purpose::Converse).await?;
        let p = p.ok_or_else(|| err(400, "只能對人員開始對話"))?;
        let chat = if dest.channel == EMAIL {
            let t: String = random().chars().filter(char::is_ascii_alphanumeric).take(20).collect();
            dest.mail_token = Some(t.clone());
            t
        } else {
            dest.address.clone()
        };
        let cost = self.line_cost(&dest).await?;
        let (id, now) = (new_id(), self.now());
        let mut tx = self.pool.begin().await?;
        let n = sqlx::query("INSERT INTO integration_conversations (id, integration_id, person_id, channel, bot, chat, dest, started_by, started_at, last_at) VALUES (?,?,?,?,?,?,?,'system',?,?) ON CONFLICT DO NOTHING")
            .bind(&id).bind(&sys.id).bind(&p.id).bind(&dest.channel).bind(&dest.bot).bind(&chat).bind(store::json(&dest)).bind(now).bind(now).execute(&mut *tx).await?.rows_affected();
        if n == 0 {
            drop(tx);
            return match self.conv_by_idem(sys, &key, &body_hash).await? {
                Some((_, conv)) => self.conversation(sys, &conv).await,
                None => Err(err(409, "這個人正在另一段對話中，請稍後再試")),
            };
        }
        enqueue(&mut tx, &NewOut { system: sys, kind: "conversation", ref_id: &id, target: r.to.trim(), dest: &dest, payload: &Payload::Text { text, link: None }, idem: Some((&key, &body_hash)), cost }, now).await?;
        events::emit(&mut tx, &sys.id, "conversation.started", &id, json!({"conversation_id": id, "person": person_json(&p), "channel": dest.channel, "started_by": "system", "trust": if dest.channel == EMAIL { "low" } else { "verified" }}), now).await?;
        store::audit(&mut *tx, now, &sys.id, &sys.name, "conversation.started", &id, &dest.channel).await?;
        tx.commit().await?;
        self.kick();
        let mut v = self.conversation(sys, &id).await?;
        v["redacted"] = json!(redacted);
        Ok(v)
    }

    pub async fn conversation(&self, sys: &System, id: &str) -> Res<Value> {
        Ok(self.own_conv(sys, id).await?.view())
    }

    async fn own_conv(&self, sys: &System, id: &str) -> Res<Conv> {
        self.conv(id).await?.filter(|c| c.integration_id == sys.id).ok_or_else(|| err(404, "找不到這段對話"))
    }

    /// 系統在對話中說話。
    pub async fn say_in(&self, sys: &System, id: &str, r: SayReq) -> Res<Value> {
        Self::may_converse(sys)?;
        let c = self.own_conv(sys, id).await?;
        let key = checked_key(&r.idempotency_key)?.to_string();
        let body_hash = hash(&format!("{id}|{}", store::json(&r)));
        if let Some((mid, _)) = self.conv_by_idem(sys, &key, &body_hash).await? {
            return self.message(sys, &mid).await;
        }
        let ended = || err(409, "這段對話已經結束");
        if c.status != "open" {
            return Err(ended());
        }
        if !store::person_by_id(&self.pool, &c.person_id).await?.is_some_and(|p| p.active && sys.config.allows_person(&p)) || !sys.config.allows_channel(&c.channel) {
            return Err(err(403, "這個系統已經不能與這個人對話"));
        }
        super::outbox::checked_link(&r.link)?;
        let (text, redacted) = safe_text(&r.text, MAX_TEXT)?;
        let dest: Dest = serde_json::from_str(&c.dest).map_err(|_| err(500, "對話位址損毀"))?;
        let cost = self.line_cost(&dest).await?;
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        if sqlx::query("UPDATE integration_conversations SET last_at = ?, waiting_since = NULL WHERE id = ? AND status = 'open'").bind(now).bind(&c.id).execute(&mut *tx).await?.rows_affected() == 0 {
            return Err(ended());
        }
        let mid = enqueue(&mut tx, &NewOut { system: sys, kind: "conversation", ref_id: &c.id, target: &c.person_id, dest: &dest, payload: &Payload::Text { text, link: r.link }, idem: Some((&key, &body_hash)), cost }, now).await?;
        tx.commit().await?;
        self.kick();
        let mut v = self.message(sys, &mid).await?;
        v["redacted"] = json!(redacted);
        Ok(v)
    }

    pub async fn end_conversation(&self, sys: &System, id: &str) -> Res<Value> {
        let c = self.own_conv(sys, id).await?;
        self.end_conv(&c, "system", true).await?;
        self.conversation(sys, id).await
    }

    /// 結束對話；`tell`＝另外告訴使用者。已經結束的不重複做。
    async fn end_conv(&self, c: &Conv, reason: &str, tell: bool) -> Res<()> {
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        if sqlx::query("UPDATE integration_conversations SET status = 'ended', ended_at = ?, end_reason = ?, waiting_since = NULL WHERE id = ? AND status = 'open'").bind(now).bind(reason).bind(&c.id).execute(&mut *tx).await?.rows_affected() == 0 {
            return Ok(());
        }
        events::emit(&mut tx, &c.integration_id, "conversation.ended", &c.id, json!({"conversation_id": c.id, "reason": reason}), now).await?;
        store::audit(&mut *tx, now, &c.integration_id, "system", "conversation.ended", &c.id, reason).await?;
        tx.commit().await?;
        if tell {
            self.notice(c, if reason == "idle" { "一段時間沒有訊息，對話已自動結束。" } else { "對話已結束。" }).await?;
        }
        Ok(())
    }

    /// 平台自己的提示，經寄件佇列送出（依序排在系統的話後面）。LINE 額度不夠就不送。
    async fn notice(&self, c: &Conv, text: &str) -> Res<()> {
        let Some(sys) = store::system(&self.pool, &c.integration_id).await?.filter(|s| s.enabled) else { return Ok(()) };
        // 對話中可能換過位置（Teams），重讀一次。
        let Some(dest) = self.conv(&c.id).await?.and_then(|c| serde_json::from_str::<Dest>(&c.dest).ok()) else { return Ok(()) };
        let Ok(cost) = self.line_cost(&dest).await else { return Ok(()) };
        let mut tx = self.pool.begin().await?;
        match enqueue(&mut tx, &NewOut { system: &sys, kind: "notice", ref_id: &c.id, target: &c.person_id, dest: &dest, payload: &Payload::Text { text: text.into(), link: None }, idem: None, cost }, self.now()).await {
            Ok(_) => {
                tx.commit().await?;
                self.kick();
                Ok(())
            }
            Err(e) if e.status == 429 => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub(crate) async fn conversation_timeouts(&self) -> Res<()> {
        let now = self.now();
        let open: Vec<(String, String, Option<i64>, i64)> = sqlx::query_as("SELECT id, integration_id, waiting_since, last_at FROM integration_conversations WHERE status = 'open'").fetch_all(&self.pool).await?;
        for (id, system, waiting, last) in open {
            if last + IDLE_SECS <= now {
                if let Some(c) = self.conv(&id).await? {
                    self.end_conv(&c, "idle", true).await?;
                }
                continue;
            }
            let Some(since) = waiting else { continue };
            let Some(sys) = store::system(&self.pool, &system).await? else { continue };
            if since + sys.config.reply_timeout_secs > now {
                continue;
            }
            // 每次等待只告知一次。
            if sqlx::query("UPDATE integration_conversations SET waiting_since = NULL WHERE id = ? AND status = 'open' AND waiting_since = ?").bind(&id).bind(since).execute(&self.pool).await?.rows_affected() == 1 {
                if let Some(c) = self.conv(&id).await? {
                    self.notice(&c, "系統暫時沒有回應，請稍後再試，或傳「結束」離開對話。").await?;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn end_all_for_person(&self, person: &str, reason: &str) -> Res<()> {
        self.end_all("person_id", person, reason).await
    }

    pub(crate) async fn end_all_for_system(&self, system: &str, reason: &str) -> Res<()> {
        self.end_all("integration_id", system, reason).await
    }

    async fn end_all(&self, col: &'static str, id: &str, reason: &str) -> Res<()> {
        let open: Vec<Conv> = sqlx::query_as(&format!("SELECT {COLS} FROM integration_conversations WHERE status = 'open' AND {col} = ?")).bind(id).fetch_all(&self.pool).await?;
        for c in open {
            self.end_conv(&c, reason, false).await?;
        }
        Ok(())
    }
}

/// LINE 群組的說明要 @ 機器人：把開頭的 `@名稱` 拿掉。
fn strip_mention(m: &Inbound) -> String {
    let t = m.text.trim();
    if m.channel == LINE && m.place == Place::Group && t.starts_with('@') {
        return t.split_once(char::is_whitespace).map(|x| x.1.trim().to_string()).unwrap_or_default();
    }
    t.to_string()
}

fn mail_token(subject: &str) -> Option<String> {
    let rest = &subject[subject.rfind("[#")? + 2..];
    let t = &rest[..rest.find(']')?];
    (t.len() == 20 && t.bytes().all(|c| c.is_ascii_alphanumeric())).then(|| t.to_string())
}

/// 只取這次新寫的部分：遇到引用的原信就停。
fn new_part(body: &str) -> String {
    let quote = |l: &str| {
        let t = l.trim();
        t.starts_with('>') || t.starts_with("-----Original") || t.starts_with("________") || (t.starts_with("On ") && t.ends_with("wrote:")) || t.ends_with("寫道：") || t.ends_with("寫道:")
    };
    let kept: Vec<&str> = body.lines().take_while(|l| !quote(l)).collect();
    let s = kept.join("\n").trim().to_string();
    if s.is_empty() { body.trim().to_string() } else { s }
}
