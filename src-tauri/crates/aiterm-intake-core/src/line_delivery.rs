//! LINE 送達：token 池優先（免費 reply）、等不到再依政策兜底 push。
use crate::line_server;

pub const TOKEN_TTL_SECS: i64 = 55;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    ReplyPool,
    ReplyButton,
    Push,
}
impl Channel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::ReplyPool => "reply_pool",
            Channel::ReplyButton => "reply_button",
            Channel::Push => "push",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Delivered(Channel),
    Queued,
    NeedsStaff(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError {
    InvalidToken,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quota {
    pub limited: bool,
    pub value: Option<u64>,
}

#[async_trait::async_trait]
pub trait LineApi: Send + Sync {
    /// 用 replyToken 送最多 5 個文字物件（呼叫端已切段／合併）。400「Invalid reply token」要回 `InvalidToken`。
    async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError>;
    /// push 到 `to`（已切段，≤5 個物件）。
    async fn push(&self, to: &str, texts: &[String]) -> Result<(), String>;
    /// group 或 room（依 id 開頭 C／R）。
    async fn member_count(&self, chat_id: &str) -> Option<u32>;
    async fn quota(&self) -> Option<Quota>;
    async fn consumption(&self) -> Option<u64>;
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub push_after_secs: u32,
    pub group_push_max_members: u32,
    pub warn_pct: u32,
    pub stop_group_push_pct: u32,
    pub daily_cap_per_chat: u32,
    pub ack_with_button: bool,
}

impl From<&crate::config::GlobalConfig> for Policy {
    fn from(g: &crate::config::GlobalConfig) -> Self {
        Policy {
            push_after_secs: g.line_push_after_secs,
            group_push_max_members: g.line_group_push_max_members,
            warn_pct: g.line_warn_pct,
            stop_group_push_pct: g.line_stop_group_push_pct,
            daily_cap_per_chat: g.line_daily_cap_per_chat,
            ack_with_button: g.line_ack_with_button,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushDecision {
    Wait,
    Push,
    NeedsStaff(String),
}

/// 沒設憑證時用的實作：所有呼叫都失敗（不 panic）。
pub struct NoCredentialsApi;

const NO_CREDENTIALS: &str = "尚未設定 LINE 的 Channel access token";

#[async_trait::async_trait]
impl LineApi for NoCredentialsApi {
    async fn reply(&self, _token: &str, _texts: &[String]) -> Result<(), ReplyError> {
        Err(ReplyError::Other(NO_CREDENTIALS.into()))
    }
    async fn push(&self, _to: &str, _texts: &[String]) -> Result<(), String> {
        Err(NO_CREDENTIALS.into())
    }
    async fn member_count(&self, _chat_id: &str) -> Option<u32> {
        None
    }
    async fn quota(&self) -> Option<Quota> {
        None
    }
    async fn consumption(&self) -> Option<u64> {
        None
    }
}

/// 依憑證有無組出 API：有憑證用 HTTP，沒有就用永遠失敗的實作。
pub fn api_for(base: &str, token: Option<&str>) -> std::sync::Arc<dyn LineApi> {
    match token.filter(|t| !t.trim().is_empty()) {
        Some(t) => std::sync::Arc::new(HttpLineApi { base: base.to_string(), token: t.to_string() }),
        None => std::sync::Arc::new(NoCredentialsApi),
    }
}

pub struct HttpLineApi {
    pub base: String,
    pub token: String,
}

const QUERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

impl HttpLineApi {
    async fn get_json(&self, path: &str) -> Option<serde_json::Value> {
        let res = reqwest::Client::new().get(format!("{}{path}", self.base)).bearer_auth(&self.token).timeout(QUERY_TIMEOUT).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        res.json().await.ok()
    }
}

#[async_trait::async_trait]
impl LineApi for HttpLineApi {
    async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError> {
        let messages: Vec<_> = texts.iter().map(|t| serde_json::json!({ "type": "text", "text": t })).collect();
        let res = reqwest::Client::new()
            .post(format!("{}/v2/bot/message/reply", self.base))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "replyToken": token, "messages": messages }))
            .send()
            .await
            .map_err(|e| ReplyError::Other(format!("LINE reply 失敗：{e}")))?;
        let status = res.status();
        if status.is_success() {
            return Ok(());
        }
        let detail = res.json::<serde_json::Value>().await.ok().and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_string)).unwrap_or_default();
        if status.as_u16() == 400 && detail.to_lowercase().contains("invalid reply token") {
            return Err(ReplyError::InvalidToken);
        }
        Err(ReplyError::Other(format!("LINE reply 失敗：HTTP {status} {detail}").trim_end().to_string()))
    }

    async fn push(&self, to: &str, texts: &[String]) -> Result<(), String> {
        line_server::push_segments(&self.base, &self.token, to, texts).await
    }

    async fn member_count(&self, chat_id: &str) -> Option<u32> {
        let kind = match chat_id.chars().next()? {
            'C' | 'c' => "group",
            'R' | 'r' => "room",
            _ => return None,
        };
        let v = self.get_json(&format!("/v2/bot/{kind}/{chat_id}/members/count")).await?;
        v.get("count")?.as_u64().map(|n| n as u32)
    }

    async fn quota(&self) -> Option<Quota> {
        let v = self.get_json("/v2/bot/message/quota").await?;
        match v.get("type")?.as_str()? {
            "limited" => Some(Quota { limited: true, value: v.get("value").and_then(|x| x.as_u64()) }),
            "none" => Some(Quota { limited: false, value: None }),
            _ => None,
        }
    }

    async fn consumption(&self) -> Option<u64> {
        self.get_json("/v2/bot/message/quota/consumption").await?.get("totalUsage")?.as_u64()
    }
}

use crate::line_source::{self, MAX_PER_REQUEST, SEGMENT_CHARS};
use crate::line_store::{self, OutboxRow};
use crate::store;
use sqlx::SqlitePool;

pub struct Ctx<'a> {
    pub pool: &'a SqlitePool,
    pub api: &'a dyn LineApi,
    pub policy: &'a Policy,
    pub usage_pct: Option<u32>,
    pub now: i64,
}

const MEMBER_CACHE_TTL: i64 = 3600;
const MAX_TRIES: i64 = 5;
const TOKEN_KEEP_SECS: i64 = 300;

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

/// 切段並濾掉只剩空白的段落（LINE 會以 400 拒收）。
fn segments(text: &str) -> Vec<String> {
    line_source::split_message(text, SEGMENT_CHARS).into_iter().filter(|p| !p.trim().is_empty()).collect()
}

fn day_of(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().format("%Y-%m-%d").to_string()
}

/// 今天 00:00（UTC）的秒數；每日上限以 UTC 日界線計算。
fn day_start(now: i64) -> i64 {
    now - now.rem_euclid(86_400)
}

/// 純函式：到 push_after 前 Wait；群組依門檻與用量決定 Push 或 NeedsStaff；私訊一律 Push。
pub fn decide_push(row: &OutboxRow, now: i64, is_group: bool, members: Option<u32>, policy: &Policy, usage_pct: Option<u32>) -> PushDecision {
    if now < row.push_after {
        return PushDecision::Wait;
    }
    if !is_group {
        return PushDecision::Push;
    }
    if policy.group_push_max_members == 0 {
        return PushDecision::NeedsStaff("群組不 push（設定）".into());
    }
    if let Some(p) = usage_pct {
        if p >= policy.stop_group_push_pct {
            return PushDecision::NeedsStaff(format!("本月額度已達 {p}%，群組不 push"));
        }
    }
    match members {
        None => PushDecision::NeedsStaff("查不到群組人數".into()),
        Some(n) if n > policy.group_push_max_members => PushDecision::NeedsStaff(format!("群組 {n} 人，超過門檻 {}", policy.group_push_max_members)),
        Some(_) => PushDecision::Push,
    }
}

/// 送出成功後的收尾：項目標為已寄出、群組記前情、記用量、清 outbox。
async fn finalize(ctx: &Ctx<'_>, row: &OutboxRow, channel: Channel, messages: i64, est_cost: i64) -> Result<(), String> {
    store::mark_sent(ctx.pool, &row.item_id).await.map_err(db)?;
    if line_source::is_chat_key(&row.chat) {
        let new = line_store::NewMessage { chat: &row.chat, msg_id: &format!("ai-{}", row.item_id), user_id: "", name: "AI 助理", text: &row.text, ts: ctx.now, outgoing: true };
        line_store::insert_message(ctx.pool, &new).await.ok();
    }
    line_store::usage_add(ctx.pool, &day_of(ctx.now), &row.chat, channel.as_str(), messages, est_cost).await.map_err(db)?;
    line_store::outbox_delete(ctx.pool, &row.item_id).await.map_err(db)
}

/// 失敗一次：tries + 1，達上限轉人工。
async fn fail_once(ctx: &Ctx<'_>, item_id: &str, note: &str) -> Result<(), String> {
    let tries = line_store::outbox_bump_tries(ctx.pool, item_id).await.map_err(db)?;
    if tries >= MAX_TRIES {
        line_store::outbox_set_state(ctx.pool, item_id, "needs_staff", "", 0, note).await.map_err(db)?;
    }
    Ok(())
}

enum ReplySend {
    Sent,
    NoToken,
    Failed(String),
}

async fn send_reply(ctx: &Ctx<'_>, chat: &str, texts: &[String]) -> Result<ReplySend, String> {
    for _ in 0..5 {
        let Some(token) = line_store::take_fresh_token(ctx.pool, chat, ctx.now, TOKEN_TTL_SECS).await.map_err(db)? else {
            return Ok(ReplySend::NoToken);
        };
        match ctx.api.reply(&token, texts).await {
            Ok(()) => return Ok(ReplySend::Sent),
            Err(ReplyError::InvalidToken) => continue,
            Err(ReplyError::Other(m)) => return Ok(ReplySend::Failed(m)),
        }
    }
    Ok(ReplySend::NoToken)
}

/// 用免費 token 送出某聊天室 waiting 的項目。只送「整則能在一次 reply（≤5 物件）內送完」的項目。
async fn deliver_free(ctx: &Ctx<'_>, chat: &str) -> Result<Vec<(String, Channel)>, String> {
    let rows = line_store::outbox_waiting_for_chat(ctx.pool, chat).await.map_err(db)?;
    let items: Vec<(OutboxRow, Vec<String>)> = rows.into_iter().map(|r| { let s = segments(&r.text); (r, s) }).filter(|(_, s)| !s.is_empty() && s.len() <= MAX_PER_REQUEST).collect();
    if items.is_empty() {
        return Ok(vec![]);
    }
    let total: usize = items.iter().map(|(_, s)| s.len()).sum();
    let groups: Vec<Vec<usize>> = if total <= MAX_PER_REQUEST { vec![(0..items.len()).collect()] } else { (0..items.len()).map(|i| vec![i]).collect() };
    let mut done = vec![];
    for g in groups {
        let texts: Vec<String> = g.iter().flat_map(|&i| items[i].1.clone()).collect();
        match send_reply(ctx, chat, &texts).await? {
            ReplySend::Sent => {
                for &i in &g {
                    finalize(ctx, &items[i].0, Channel::ReplyPool, items[i].1.len() as i64, 0).await?;
                    done.push((items[i].0.item_id.clone(), Channel::ReplyPool));
                }
            }
            ReplySend::NoToken => break,
            ReplySend::Failed(m) => {
                for &i in &g {
                    fail_once(ctx, &items[i].0.item_id, &m).await?;
                }
                break;
            }
        }
    }
    Ok(done)
}

/// 兜底：到時間才問人數、依 `decide_push` 決定 push 或轉人工。回傳是否改變了狀態。
async fn push_row(ctx: &Ctx<'_>, row: &OutboxRow) -> Result<bool, String> {
    if ctx.now < row.push_after {
        return Ok(false);
    }
    let is_group = line_source::is_chat_key(&row.chat);
    let to = line_source::reply_target(&row.chat).ok_or("無法判斷要回覆的 LINE 聊天室")?;
    let mut members = None;
    if is_group && ctx.policy.group_push_max_members > 0 && ctx.usage_pct.map_or(true, |p| p < ctx.policy.stop_group_push_pct) {
        members = line_store::member_count_cached(ctx.pool, &row.chat, ctx.now, MEMBER_CACHE_TTL).await.map_err(db)?;
        if members.is_none() {
            members = ctx.api.member_count(&to).await;
            if let Some(n) = members {
                line_store::member_count_put(ctx.pool, &row.chat, n, ctx.now).await.map_err(db)?;
            }
        }
    }
    match decide_push(row, ctx.now, is_group, members, ctx.policy, ctx.usage_pct) {
        PushDecision::Wait => Ok(false),
        PushDecision::NeedsStaff(why) => {
            line_store::outbox_set_state(ctx.pool, &row.item_id, "needs_staff", "", 0, &why).await.map_err(db)?;
            Ok(true)
        }
        PushDecision::Push => {
            let segs = segments(&row.text);
            if segs.is_empty() {
                line_store::outbox_set_state(ctx.pool, &row.item_id, "needs_staff", "", 0, "回覆內容是空的").await.map_err(db)?;
                return Ok(true);
            }
            match ctx.api.push(&to, &segs).await {
                Ok(()) => {
                    let per = if is_group { members.unwrap_or(0) as i64 } else { 1 };
                    finalize(ctx, row, Channel::Push, segs.len() as i64, segs.len() as i64 * per).await?;
                }
                Err(e) if e.contains("額度已用完") => {
                    line_store::outbox_set_state(ctx.pool, &row.item_id, "needs_staff", "", 0, &e).await.map_err(db)?;
                }
                Err(e) => fail_once(ctx, &row.item_id, &e).await?,
            }
            Ok(true)
        }
    }
}

/// 項目要送出時呼叫。先試免費 token；沒有就寫入 outbox（push_after = now + push_after_secs）。
/// 成功送出時在這裡完成：mark_sent、群組的 outgoing 前情訊息、usage_add、outbox 刪除。
pub async fn enqueue(ctx: &Ctx<'_>, item_id: &str, chat: &str, text: &str) -> Result<Outcome, String> {
    if segments(text).is_empty() {
        return Err("回覆內容是空的".into());
    }
    let cap = ctx.policy.daily_cap_per_chat as i64;
    if cap > 0 && line_store::count_outgoing_today(ctx.pool, chat, day_start(ctx.now)).await.map_err(db)? >= cap {
        return Ok(Outcome::NeedsStaff(format!("今日已達回覆上限 {cap} 則")));
    }
    let row = OutboxRow { item_id: item_id.into(), chat: chat.into(), text: text.into(), created_at: ctx.now, state: "waiting".into(), channel: String::new(), push_after: ctx.now + ctx.policy.push_after_secs as i64, ack_sent: 0, cost_estimate: 0, tries: 0, note: String::new() };
    line_store::outbox_put(ctx.pool, &row).await.map_err(db)?;
    let mut delivered = deliver_free(ctx, chat).await?;
    if !delivered.iter().any(|(id, _)| id == item_id) && ctx.policy.push_after_secs == 0 {
        if let Some(r) = line_store::outbox_get(ctx.pool, item_id).await.map_err(db)?.filter(|r| r.state == "waiting") {
            if push_row(ctx, &r).await? && line_store::outbox_get(ctx.pool, item_id).await.map_err(db)?.is_none() {
                delivered.push((item_id.into(), Channel::Push));
            }
        }
    }
    if let Some((_, ch)) = delivered.into_iter().find(|(id, _)| id == item_id) {
        return Ok(Outcome::Delivered(ch));
    }
    Ok(match line_store::outbox_get(ctx.pool, item_id).await.map_err(db)? {
        Some(r) if r.state == "needs_staff" => Outcome::NeedsStaff(r.note),
        _ => Outcome::Queued,
    })
}

/// 某聊天室剛有新 token（webhook 呼叫）：沖刷該聊天室所有 waiting。回傳實際送出的 item_id 清單。
pub async fn flush_chat(ctx: &Ctx<'_>, chat: &str) -> Result<Vec<String>, String> {
    Ok(deliver_free(ctx, chat).await?.into_iter().map(|(id, _)| id).collect())
}

/// 定時：對所有 waiting 嘗試免費 token → 到時間的依 decide_push 兜底；清舊 token。回傳狀態有變的 item_id 數。
pub async fn tick(ctx: &Ctx<'_>) -> Result<usize, String> {
    let mut changed = 0;
    let mut chats: Vec<String> = vec![];
    for r in line_store::outbox_waiting(ctx.pool).await.map_err(db)? {
        if !chats.contains(&r.chat) {
            chats.push(r.chat);
        }
    }
    for chat in chats {
        changed += deliver_free(ctx, &chat).await?.len();
        for r in line_store::outbox_waiting_for_chat(ctx.pool, &chat).await.map_err(db)? {
            if push_row(ctx, &r).await? {
                changed += 1;
            }
        }
    }
    line_store::purge_tokens(ctx.pool, ctx.now, TOKEN_KEEP_SECS).await.map_err(db)?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Level;
    use parking_lot::Mutex;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::collections::VecDeque;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Reply(String, Vec<String>),
        Push(String, Vec<String>),
    }

    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<Call>>,
        reply_results: Mutex<VecDeque<Result<(), ReplyError>>>,
        push_result: Mutex<Option<Result<(), String>>>,
        members: Mutex<Option<u32>>,
        member_calls: Mutex<u32>,
    }
    impl Fake {
        fn calls(&self) -> Vec<Call> {
            self.calls.lock().clone()
        }
        fn pushes(&self) -> usize {
            self.calls().iter().filter(|c| matches!(c, Call::Push(..))).count()
        }
    }
    #[async_trait::async_trait]
    impl LineApi for Fake {
        async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError> {
            self.calls.lock().push(Call::Reply(token.into(), texts.to_vec()));
            self.reply_results.lock().pop_front().unwrap_or(Ok(()))
        }
        async fn push(&self, to: &str, texts: &[String]) -> Result<(), String> {
            self.calls.lock().push(Call::Push(to.into(), texts.to_vec()));
            self.push_result.lock().clone().unwrap_or(Ok(()))
        }
        async fn member_count(&self, _chat_id: &str) -> Option<u32> {
            *self.member_calls.lock() += 1;
            *self.members.lock()
        }
        async fn quota(&self) -> Option<Quota> {
            None
        }
        async fn consumption(&self) -> Option<u64> {
            None
        }
    }

    const USER: &str = "line:u0123456789abcdef0123456789abcdef";
    const GROUP: &str = "line:c0123456789abcdef0123456789abcdef";

    fn policy() -> Policy {
        Policy { push_after_secs: 600, group_push_max_members: 15, warn_pct: 80, stop_group_push_pct: 95, daily_cap_per_chat: 30, ack_with_button: true }
    }
    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        line_store::init(&p).await.unwrap();
        p
    }
    /// 建一個「待寄出」的項目，讓 mark_sent 有東西可轉。
    async fn draft(p: &SqlitePool, id: &str, chat: &str) {
        store::insert_item(p, store::NewItem { project_id: "", id: Some(id), source: "line", sender: chat, level: Level::External, subject: "s", body: "b", message_id: id, status: store::PENDING }).await.unwrap().unwrap();
        sqlx::query("UPDATE intake_items SET status = ? WHERE id = ?").bind(store::DRAFT).bind(id).execute(p).await.unwrap();
    }
    async fn status(p: &SqlitePool, id: &str) -> String {
        store::get_item(p, id).await.unwrap().unwrap().status
    }
    fn row(created: i64, push_after: i64) -> OutboxRow {
        OutboxRow { item_id: "i".into(), chat: USER.into(), text: "hi".into(), created_at: created, state: "waiting".into(), channel: String::new(), push_after, ack_sent: 0, cost_estimate: 0, tries: 0, note: String::new() }
    }

    #[test]
    fn decide_push_table() {
        let pol = policy();
        let r = row(1000, 1600);
        assert_eq!(decide_push(&r, 1599, false, None, &pol, None), PushDecision::Wait);
        assert_eq!(decide_push(&r, 1600, false, None, &pol, None), PushDecision::Push);
        assert_eq!(decide_push(&r, 1600, true, Some(15), &pol, None), PushDecision::Push);
        assert!(matches!(decide_push(&r, 1600, true, Some(16), &pol, None), PushDecision::NeedsStaff(m) if m.contains("16") && m.contains("15")));
        let zero = Policy { group_push_max_members: 0, ..policy() };
        assert!(matches!(decide_push(&r, 1600, true, Some(2), &zero, None), PushDecision::NeedsStaff(_)));
        assert!(matches!(decide_push(&r, 1600, true, Some(2), &pol, Some(95)), PushDecision::NeedsStaff(m) if m.contains("95")));
        assert_eq!(decide_push(&r, 1600, true, Some(2), &pol, Some(94)), PushDecision::Push);
        assert_eq!(decide_push(&r, 1600, false, None, &pol, Some(99)), PushDecision::Push, "私訊不受用量影響");
        assert!(matches!(decide_push(&r, 1600, true, None, &pol, None), PushDecision::NeedsStaff(_)));
    }

    #[tokio::test]
    async fn fresh_token_delivers_for_free_and_is_consumed() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, USER, "t1", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1054 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Delivered(Channel::ReplyPool));
        assert_eq!(api.calls(), vec![Call::Reply("t1".into(), vec!["答案".into()])]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
        // token 已用掉：第二則沒有免費 token，只能排隊
        draft(&p, "i2", USER).await;
        assert_eq!(enqueue(&ctx, "i2", USER, "第二則").await.unwrap(), Outcome::Queued);
        assert_eq!(api.calls().len(), 1);
        let usage = line_store::usage_since(&p, "0000").await.unwrap();
        assert_eq!((usage[0].channel.as_str(), usage[0].messages), ("reply_pool", 1));
    }

    #[tokio::test]
    async fn expired_or_missing_token_queues_with_push_after() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, USER, "t1", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1056 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Queued);
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.push_after, r.created_at), ("waiting", 1056 + 600, 1056));
        assert!(api.calls().is_empty());
        assert_eq!(status(&p, "i1").await, store::DRAFT);
    }

    #[tokio::test]
    async fn invalid_token_moves_on_to_the_next_one() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, USER, "old", 1000).await.unwrap();
        line_store::put_token(&p, USER, "new", 1010).await.unwrap();
        api.reply_results.lock().push_back(Err(ReplyError::InvalidToken));
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1020 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Delivered(Channel::ReplyPool));
        let tokens: Vec<_> = api.calls().into_iter().map(|c| match c { Call::Reply(t, _) => t, _ => unreachable!() }).collect();
        assert_eq!(tokens, vec!["new", "old"]);
    }

    #[tokio::test]
    async fn other_reply_errors_keep_waiting_then_need_staff_after_five_tries() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        for _ in 0..5 {
            api.reply_results.lock().push_back(Err(ReplyError::Other("HTTP 500".into())));
        }
        for n in 0..5i64 {
            line_store::put_token(&p, USER, &format!("t{n}"), 1000 + n).await.unwrap();
            let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1010 + n };
            let out = if n == 0 { enqueue(&ctx, "i1", USER, "答案").await.unwrap() } else { flush_chat(&ctx, USER).await.unwrap(); Outcome::Queued };
            let _ = out;
            let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
            assert_eq!(r.tries, n + 1);
            assert_eq!(r.state, if n == 4 { "needs_staff" } else { "waiting" });
        }
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().unwrap().note.contains("500"));
    }

    #[tokio::test]
    async fn flush_chat_sends_waiting_items_once_a_token_arrives() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Queued);
        line_store::put_token(&p, USER, "t2", 1030).await.unwrap();
        let ctx = Ctx { now: 1031, ..ctx };
        assert_eq!(flush_chat(&ctx, USER).await.unwrap(), vec!["i1".to_string()]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
        assert!(flush_chat(&ctx, USER).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn tick_pushes_private_after_the_wait_and_records_usage() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "i1", USER, "答案").await.unwrap();
        assert_eq!(tick(&Ctx { now: 1599, ..ctx }).await.unwrap(), 0);
        assert_eq!(api.pushes(), 0);
        assert_eq!(tick(&Ctx { now: 1600, ..ctx }).await.unwrap(), 1);
        assert_eq!(api.calls(), vec![Call::Push("U0123456789abcdef0123456789abcdef".into(), vec!["答案".into()])]);
        assert_eq!(status(&p, "i1").await, store::DONE);
        assert!(line_store::outbox_get(&p, "i1").await.unwrap().is_none());
        let u = line_store::usage_since(&p, "0000").await.unwrap();
        assert_eq!((u[0].channel.as_str(), u[0].messages, u[0].est_cost), ("push", 1, 1));
    }

    #[tokio::test]
    async fn tick_never_pushes_a_group_over_the_member_limit() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        *api.members.lock() = Some(20);
        draft(&p, "g1", GROUP).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        assert_eq!(api.pushes(), 0);
        let r = line_store::outbox_get(&p, "g1").await.unwrap().unwrap();
        assert_eq!(r.state, "needs_staff");
        assert!(r.note.contains("20"));
        // 人數有快取：再問不會再打 API
        assert_eq!(line_store::member_count_cached(&p, GROUP, 1700, 3600).await.unwrap(), Some(20));
    }

    #[tokio::test]
    async fn tick_pushes_a_small_group_with_member_cost_and_a_front_message() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        *api.members.lock() = Some(4);
        draft(&p, "g1", GROUP).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        assert_eq!(api.pushes(), 1);
        let u = line_store::usage_since(&p, "0000").await.unwrap();
        assert_eq!((u[0].channel.as_str(), u[0].messages, u[0].est_cost), ("push", 1, 4));
        let (name, mid, outgoing, uid): (String, String, i64, String) = sqlx::query_as("SELECT name, msg_id, outgoing, user_id FROM line_messages WHERE chat = ?").bind(GROUP).fetch_one(&p).await.unwrap();
        assert_eq!((name.as_str(), mid.as_str(), outgoing, uid.as_str()), ("AI 助理", "ai-g1", 1, ""));
    }

    #[tokio::test]
    async fn push_429_needs_staff_and_other_errors_retry() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "i1", USER, "答案").await.unwrap();
        *api.push_result.lock() = Some(Err("LINE 回覆失敗：HTTP 500".into()));
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.tries), ("waiting", 1));
        *api.push_result.lock() = Some(Err("LINE 回覆失敗：HTTP 429（LINE 官方帳號本月訊息額度已用完）".into()));
        tick(&Ctx { now: 1701, ..ctx }).await.unwrap();
        let r = line_store::outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!(r.state, "needs_staff");
        assert!(r.note.contains("額度已用完"));
        assert_eq!(status(&p, "i1").await, store::DRAFT);
    }

    #[tokio::test]
    async fn zero_wait_pushes_immediately_when_no_free_token() {
        let (p, api) = (pool().await, Fake::default());
        let pol = Policy { push_after_secs: 0, ..policy() };
        draft(&p, "i1", USER).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        assert_eq!(enqueue(&ctx, "i1", USER, "答案").await.unwrap(), Outcome::Delivered(Channel::Push));
        assert_eq!(api.pushes(), 1);
        assert_eq!(status(&p, "i1").await, store::DONE);
    }

    #[tokio::test]
    async fn two_short_replies_merge_into_one_reply_but_a_big_total_does_not() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "a", USER).await;
        draft(&p, "b", USER).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "a", USER, "甲").await.unwrap();
        enqueue(&Ctx { now: 1001, ..ctx }, "b", USER, "乙").await.unwrap();
        line_store::put_token(&p, USER, "t", 1010).await.unwrap();
        assert_eq!(flush_chat(&Ctx { now: 1011, ..ctx }, USER).await.unwrap().len(), 2);
        assert_eq!(api.calls(), vec![Call::Reply("t".into(), vec!["甲".into(), "乙".into()])]);

        // 每則 3 段，合計 6 > 5：各自一個 token
        let (p, api) = (pool().await, Fake::default());
        let big = ["x".repeat(SEGMENT_CHARS - 10), "y".repeat(SEGMENT_CHARS - 10), "z".repeat(SEGMENT_CHARS - 10)].join("\n");
        draft(&p, "a", USER).await;
        draft(&p, "b", USER).await;
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1000 };
        enqueue(&ctx, "a", USER, &big).await.unwrap();
        enqueue(&Ctx { now: 1001, ..ctx }, "b", USER, &big).await.unwrap();
        line_store::put_token(&p, USER, "t1", 1010).await.unwrap();
        line_store::put_token(&p, USER, "t2", 1011).await.unwrap();
        assert_eq!(flush_chat(&Ctx { now: 1012, ..ctx }, USER).await.unwrap().len(), 2);
        let calls = api.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|c| matches!(c, Call::Reply(_, t) if t.len() == 3)));
        assert_ne!(calls[0], calls[1]);
    }

    #[tokio::test]
    async fn an_item_over_five_objects_skips_reply_and_goes_through_the_push_policy() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        let huge = (0..6).map(|_| "x".repeat(SEGMENT_CHARS - 10)).collect::<Vec<_>>().join("\n");
        draft(&p, "i1", USER).await;
        line_store::put_token(&p, USER, "t", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1001 };
        assert_eq!(enqueue(&ctx, "i1", USER, &huge).await.unwrap(), Outcome::Queued);
        assert!(api.calls().is_empty(), "不可只用 reply 送出一部分");
        tick(&Ctx { now: 1700, ..ctx }).await.unwrap();
        let calls = api.calls();
        assert_eq!(calls.len(), 1);
        assert!(matches!(&calls[0], Call::Push(_, t) if t.len() == 6));
        assert_eq!(status(&p, "i1").await, store::DONE);
    }

    #[tokio::test]
    async fn daily_cap_refuses_without_sending_or_queueing() {
        let (p, api) = (pool().await, Fake::default());
        let pol = Policy { daily_cap_per_chat: 2, ..policy() };
        let now = 1_700_000_000;
        for i in 0..2 {
            line_store::insert_message(&p, &line_store::NewMessage { chat: GROUP, msg_id: &format!("ai-{i}"), user_id: "", name: "AI 助理", text: "x", ts: now - 10, outgoing: true }).await.unwrap();
        }
        draft(&p, "g1", GROUP).await;
        line_store::put_token(&p, GROUP, "t", now - 5).await.unwrap();
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now };
        assert!(matches!(enqueue(&ctx, "g1", GROUP, "答案").await.unwrap(), Outcome::NeedsStaff(m) if m.contains('2')));
        assert!(api.calls().is_empty());
        assert!(line_store::outbox_get(&p, "g1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn group_reply_records_the_outgoing_front_message() {
        let (p, api, pol) = (pool().await, Fake::default(), policy());
        draft(&p, "g1", GROUP).await;
        line_store::put_token(&p, GROUP, "t", 1000).await.unwrap();
        let ctx = Ctx { pool: &p, api: &api, policy: &pol, usage_pct: None, now: 1001 };
        enqueue(&ctx, "g1", GROUP, "答案").await.unwrap();
        let (name, mid, outgoing, text, ts): (String, String, i64, String, i64) = sqlx::query_as("SELECT name, msg_id, outgoing, text, ts FROM line_messages WHERE chat = ?").bind(GROUP).fetch_one(&p).await.unwrap();
        assert_eq!((name.as_str(), mid.as_str(), outgoing, text.as_str(), ts), ("AI 助理", "ai-g1", 1, "答案", 1001));
        // 私訊不記
        draft(&p, "u1", USER).await;
        line_store::put_token(&p, USER, "t", 1000).await.unwrap();
        enqueue(&ctx, "u1", USER, "答案").await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_messages WHERE chat = ?").bind(USER).fetch_one(&p).await.unwrap();
        assert_eq!(n, 0);
    }
}
