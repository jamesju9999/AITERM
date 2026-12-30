//! Teams 核准卡片：待核准的題目與待寄出的草稿，在 Teams 用按鈕處理。桌面與 server 共用。
//! 設計：docs/superpowers/specs/2026-12-18-teams-approval-cards-design.md
//!
//! - 「請求」是一件等人決定的事；每次內容或狀態改變就 `version + 1`，卡片按鈕帶版本，舊卡片的按鈕不算數。
//! - 卡片內容一律由請求與題目的**目前狀態**算出來（`render`），`synced_version < version` 的請求由迴圈把所有卡片改成最新。
use crate::approval_cards as cards;
use crate::config::{self, Config, TeamsApproval};
use crate::reply_files;
use crate::store::{self, IntakeItem};
use crate::teams_api::{CardRef, CardTarget, TeamsApi};
use crate::teams_directory;
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::Arc;

pub const TICK_EVERY: std::time::Duration = std::time::Duration::from_secs(3);
/// 只替最近這段時間內變成待處理的題目出卡片（開啟功能時不把舊題目灌進頻道）。
const RECENT_SECS: i64 = 24 * 3600;
/// 草稿產生後先等一下：可能馬上就自動寄出。
const DRAFT_SETTLE_SECS: i64 = 6;
/// 送卡片失敗後隔多久再試。
const RETRY_SECS: i64 = 300;
/// 「寄出中」超過這麼久還沒結果，視為中斷（例如程式被關掉）。
const BUSY_STALE_SECS: i64 = 600;

pub const KIND_DISPATCH: &str = "item_dispatch";
pub const KIND_REPLY: &str = "item_reply";
pub const KIND_QUESTION: &str = "agent_question";

/// Agent 中途問人的問題（桌面在各專案的 tasks.db、server 在共用資料庫，由宿主轉成這個樣子）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentQuestion {
    /// 宿主自己認得的鍵（例如 `專案 id:問題 id`）。
    pub key: String,
    /// 決定用哪個專案的核准卡片設定。
    pub project_id: String,
    /// `Q-12`
    pub label: String,
    pub card_title: String,
    pub agent: Option<String>,
    pub question: String,
    pub options: Vec<String>,
    pub recommended: Option<String>,
    pub context: Option<String>,
    pub open: bool,
    pub answer: Option<String>,
    pub answered_by: Option<String>,
    pub created_at: i64,
    /// 例如桌面版的資料庫寫入核准：只有可核准高風險的人能回答。
    pub high_risk: bool,
}

/// 高風險關卡（核准人必須勾「可核准高風險」）。
pub const KIND_ITEM_MERGE: &str = "item_merge";
pub const KIND_CARD_MERGE: &str = "card_merge";
pub const KIND_DB_WRITE: &str = "db_write";

/// 工單的審核關卡：名單上任何一位核准人都能處理。鍵是 `<工單 id>@<版本>`，換了版本就是另一張卡片。
pub const KIND_ORDER_SPEC: &str = "order_spec";
pub const KIND_ORDER_MERGE: &str = "order_merge";

fn is_order(kind: &str) -> bool {
    matches!(kind, KIND_ORDER_SPEC | KIND_ORDER_MERGE)
}

fn is_risky(kind: &str) -> bool {
    matches!(kind, KIND_ITEM_MERGE | KIND_CARD_MERGE | KIND_DB_WRITE)
}

pub fn is_gate(kind: &str) -> bool {
    is_risky(kind) || is_order(kind)
}

fn gate_label(kind: &str) -> &'static str {
    match kind {
        KIND_ORDER_SPEC => "規格待核准",
        KIND_ORDER_MERGE => "合併待審核",
        _ => "高風險",
    }
}

/// 等人決定的關卡（由宿主轉成這個樣子）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gate {
    pub kind: String,
    pub key: String,
    pub project_id: String,
    pub title: String,
    pub facts: Vec<(String, String)>,
    /// 要給核准人看的內容（SQL、驗證報告等）。
    pub detail: String,
    /// 有「退回」可按（有些關卡只能核准或在 AITerm 處理）。
    pub can_reject: bool,
    /// 不能在 Teams 核准的原因（顯示在卡片上，按了也會拒絕）；`None`＝可以核准。
    pub no_approve: Option<String>,
    pub open: bool,
    /// 結束時的說明（例如「已合併」「已被拒絕」）。
    pub closed_note: Option<String>,
    pub created_at: i64,
}

impl Gate {
    fn view(&self) -> cards::GateView<'_> {
        cards::GateView { label: (!is_risky(&self.kind)).then(|| gate_label(&self.kind)), no_approve: self.no_approve.as_deref(), title: &self.title, facts: &self.facts, detail: &self.detail, can_reject: self.can_reject, created_at: self.created_at }
    }
}

impl AgentQuestion {
    fn view(&self) -> cards::QuestionView<'_> {
        cards::QuestionView { label: &self.label, card_title: &self.card_title, agent: self.agent.as_deref(), question: &self.question, options: &self.options, recommended: self.recommended.as_deref(), context: self.context.as_deref(), created_at: self.created_at }
    }
}

const OPEN: &str = "open";
const BUSY: &str = "busy";
const DONE: &str = "done";
const CANCELLED: &str = "cancelled";

/// 按下按鈕的人。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approver {
    /// `teams:<aad>`
    pub address: String,
    pub name: String,
}

impl Approver {
    /// 稽核與題目說明用的身分：`Teams:張經理`。
    pub fn label(&self) -> String {
        format!("Teams:{}", if self.name.trim().is_empty() { &self.address } else { self.name.trim() })
    }
}

/// 宿主執行決定（和 AITerm 畫面上按同一個按鈕的效果相同：稽核、通知畫面、派送）。
#[async_trait::async_trait]
pub trait ApprovalHost: Send + Sync {
    async fn approve(&self, item_id: &str, by: &Approver) -> Result<(), String>;
    async fn reject(&self, item_id: &str, by: &Approver, reason: &str) -> Result<(), String>;
    async fn send_reply(&self, item_id: &str, by: &Approver) -> Result<(), String>;
    async fn reject_reply(&self, item_id: &str, by: &Approver, reason: &str) -> Result<(), String>;
    /// 草稿退回給 AI 依指示重寫（`store::request_revision`）。
    async fn revise(&self, item_id: &str, by: &Approver, instruction: &str) -> Result<(), String>;
    /// 回答 Agent 的問題並交回給它。預設不支援。
    async fn answer_question(&self, _key: &str, _by: &Approver, _text: &str) -> Result<(), String> {
        Err("這個宿主不支援在 Teams 回答 Agent 的問題".into())
    }
    /// 核准或退回關卡。`by` 是最後按下的人，`all` 是所有核准的人（兩人核准時有兩位）。預設不支援。
    async fn decide_gate(&self, _kind: &str, _key: &str, _by: &Approver, _all: &[String], _approve: bool, _reason: &str) -> Result<(), String> {
        Err("這個宿主不支援在 Teams 核准這類動作".into())
    }
}

/// 宿主提供的連線與名稱。
#[async_trait::async_trait]
pub trait Apis: Send + Sync {
    /// 這個 Bot 的 API；沒設憑證回 `None`。
    async fn teams(&self, bot: &str) -> Option<Arc<dyn TeamsApi>>;
    async fn project_name(&self, project_id: &str) -> String;
    /// 還沒回答的 Agent 問題。預設沒有。
    async fn open_questions(&self) -> Vec<AgentQuestion> {
        Vec::new()
    }
    /// 一個問題目前的樣子（含已回答的）；不存在回 `None`。
    async fn question(&self, _key: &str) -> Option<AgentQuestion> {
        None
    }
    /// 還在等的關卡。預設沒有。每一輪都會問，內容要花時間準備的留給 `gate_full`。
    async fn open_gates(&self) -> Vec<Gate> {
        Vec::new()
    }
    /// `Ok(None)`＝已經不存在；一時讀不到要回 `Err`，否則卡片會被當成已刪除而收掉。
    async fn gate(&self, _kind: &str, _key: &str) -> Result<Option<Gate>, sqlx::Error> {
        Ok(None)
    }
    /// 畫卡片與核准前用的完整內容；內容讀不到時回 `Err`，這張卡片晚點再送或更新。
    async fn gate_full(&self, kind: &str, key: &str) -> Result<Option<Gate>, sqlx::Error> {
        self.gate(kind, key).await
    }
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Request {
    pub id: String,
    pub kind: String,
    pub target_id: String,
    pub project_id: String,
    pub bot: String,
    pub status: String,
    pub version: i64,
    pub synced_version: i64,
    /// 建立或更新卡片時題目的 `updated_at`；題目在 AITerm 被改過（例如修改草稿）就要重畫卡片。
    pub item_stamp: i64,
    pub outcome: Option<String>,
    pub decided_name: Option<String>,
    pub decided_at: Option<i64>,
    pub reason: Option<String>,
    pub edited: bool,
    pub last_error: Option<String>,
    pub last_try_at: Option<i64>,
    pub created_at: i64,
    /// 已提醒幾次。
    pub reminders: i64,
    /// 已送給升級名單。
    pub escalated: bool,
    /// 第一張卡片送出的時間（提醒從這時算起）。
    pub posted_at: Option<i64>,
    /// 更新卡片連續失敗幾次、最近一次失敗的時間（退避用）。
    pub sync_fail: i64,
    pub sync_at: Option<i64>,
}

/// 更新卡片連續失敗幾次就放棄（例如貼文被刪掉、Bot 被移出頻道）。
const MAX_SYNC_FAIL: i64 = 6;

/// 最多提醒幾次。
const MAX_REMINDERS: i64 = 3;

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS approval_requests (id TEXT PRIMARY KEY NOT NULL, kind TEXT NOT NULL, target_id TEXT NOT NULL, project_id TEXT NOT NULL, bot TEXT NOT NULL,
          status TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1, synced_version INTEGER NOT NULL DEFAULT 0, item_stamp INTEGER NOT NULL DEFAULT 0,
          outcome TEXT, decided_name TEXT, decided_at INTEGER, reason TEXT, edited INTEGER NOT NULL DEFAULT 0, last_error TEXT, last_try_at INTEGER, created_at INTEGER NOT NULL,
          reminders INTEGER NOT NULL DEFAULT 0, escalated INTEGER NOT NULL DEFAULT 0, posted_at INTEGER, sync_fail INTEGER NOT NULL DEFAULT 0, sync_at INTEGER)",
        "CREATE INDEX IF NOT EXISTS approval_requests_target ON approval_requests (kind, target_id)",
        "CREATE TABLE IF NOT EXISTS approval_votes (request_id TEXT NOT NULL, address TEXT NOT NULL, name TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (request_id, address))",
        "CREATE TABLE IF NOT EXISTS approval_cards (request_id TEXT NOT NULL, bot TEXT NOT NULL, service_url TEXT NOT NULL, conversation_id TEXT NOT NULL, message_id TEXT NOT NULL, target TEXT NOT NULL DEFAULT '', PRIMARY KEY (request_id, conversation_id))",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    Ok(())
}

pub async fn get(pool: &SqlitePool, id: &str) -> Result<Option<Request>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM approval_requests WHERE id = ?").bind(id).fetch_optional(pool).await
}

/// 某題目前的請求（還在等的或處理中的）。
pub async fn active_for(pool: &SqlitePool, target_id: &str) -> Result<Vec<Request>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM approval_requests WHERE target_id = ? AND status IN ('open','busy')").bind(target_id).fetch_all(pool).await
}

async fn cards_of(pool: &SqlitePool, req: &str) -> Result<Vec<CardRef>, sqlx::Error> {
    let rows: Vec<(String, String, String)> = sqlx::query_as("SELECT service_url, conversation_id, message_id FROM approval_cards WHERE request_id = ?").bind(req).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(service_url, conversation_id, message_id)| CardRef { service_url, conversation_id, message_id }).collect())
}

/// 卡片內容的指紋：題目的更新時間加上回覆附件。在 AITerm 加減附件不會改題目的更新時間，所以附件要另外算。
async fn stamp_of(pool: &SqlitePool, item: &IntakeItem) -> Result<i64, sqlx::Error> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    item.updated_at.hash(&mut h);
    if item.status == store::DRAFT {
        for f in reply_files::list(pool, &item.id).await? {
            (f.id, f.rejected.is_some(), f.sent_at.is_some()).hash(&mut h);
        }
    }
    Ok((h.finish() >> 1) as i64)
}

fn kind_for(item: &IntakeItem) -> Option<&'static str> {
    match item.status.as_str() {
        store::PENDING => Some(KIND_DISPATCH),
        store::DRAFT => Some(KIND_REPLY),
        _ => None,
    }
}

fn status_label(s: &str) -> &'static str {
    match s {
        store::PENDING => "待核准",
        store::QUEUED => "待處理",
        store::RUNNING => "處理中",
        store::DRAFT => "待寄出",
        store::DONE => "已完成",
        store::REJECTED => "已退回",
        store::ON_BOARD => "已轉到看板",
        _ => "已變更",
    }
}

fn when(ts: i64) -> String {
    let iso = chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    format!("{{{{DATE({iso}, SHORT)}}}} {{{{TIME({iso})}}}}")
}

/// 這個請求現在該長什麼樣子。題目不在了回 `gone_card`。
pub async fn render(pool: &SqlitePool, apis: &dyn Apis, r: &Request) -> Result<Value, sqlx::Error> {
    let project = apis.project_name(&r.project_id).await;
    if r.kind == KIND_QUESTION {
        return Ok(render_question(pool, apis, r, &project).await);
    }
    if is_gate(&r.kind) {
        return render_gate(pool, apis, r, &project).await;
    }
    let Some(item) = store::get_item(pool, &r.target_id).await? else {
        return Ok(cards::gone_card(&project, "這一題已經刪除。"));
    };
    let title = if r.kind == KIND_DISPATCH { "📋 待核准" } else { "✉️ 回覆待寄出" };
    let who = r.decided_name.clone().unwrap_or_default();
    let at = r.decided_at.map(when).unwrap_or_default();
    let reason = r.reason.clone().unwrap_or_default();
    let done = |text: String, good: bool| Ok(cards::result_card(title, &project, &item, &text, good));
    match (r.status.as_str(), r.outcome.as_deref()) {
        (BUSY, _) => done(format!("⏳ {who} 正在處理……"), false),
        (DONE, Some("approved")) => done(format!("✅ {who} 於 {at} 核准處理"), true),
        (DONE, Some("rejected")) => done(format!("↩️ {who} 於 {at} 退回：{reason}"), false),
        (DONE, Some("sent")) => done(format!("✉️ {who} 於 {at} 寄出{}", if r.edited { "（修改過）" } else { "" }), true),
        (DONE, Some("reply_rejected")) => done(format!("↩️ {who} 於 {at} 退回，不寄出：{reason}"), false),
        (DONE, Some("revise")) => done(format!("🔁 {who} 於 {at} 要求 AI 重寫：{reason}（新的草稿出來後會再送一張卡片）"), true),
        (DONE, _) => done(format!("ℹ️ 已在 AITerm 處理（目前：{}）", status_label(&item.status)), true),
        (CANCELLED, _) => done("ℹ️ 這個專案已關閉 Teams 核准卡片，請在 AITerm 處理。".into(), false),
        _ if r.kind == KIND_DISPATCH => {
            let n = store::list_attachments(pool, &item.id).await?.len();
            Ok(cards::pending_card(&project, &item, n, &r.id, r.version, r.last_error.as_deref()))
        }
        _ => {
            let files = reply_files::list(pool, &item.id).await?;
            Ok(cards::draft_card(&project, &item, &files, &r.id, r.version, r.last_error.as_deref()))
        }
    }
}

async fn votes(pool: &SqlitePool, req: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT name FROM approval_votes WHERE request_id = ? ORDER BY at, name").bind(req).fetch_all(pool).await
}

fn needed(kind: &str, cfg_two: bool) -> usize {
    if is_risky(kind) && cfg_two { 2 } else { 1 }
}

async fn render_gate(pool: &SqlitePool, apis: &dyn Apis, r: &Request, project: &str) -> Result<Value, sqlx::Error> {
    // 只有還在等的卡片要完整內容。
    let g = if r.status == OPEN { apis.gate_full(&r.kind, &r.target_id).await? } else { apis.gate(&r.kind, &r.target_id).await? };
    let Some(g) = g else {
        return Ok(cards::gone_card(project, "這個項目已經不存在。"));
    };
    let v = g.view();
    let at = r.decided_at.map(when).unwrap_or_default();
    let reason = r.reason.clone().unwrap_or_default();
    let who = { let vs = votes(pool, &r.id).await?; if vs.is_empty() { r.decided_name.clone().unwrap_or_default() } else { vs.join("、") } };
    Ok(match (r.status.as_str(), r.outcome.as_deref()) {
        (BUSY, _) => cards::gate_result_card(project, &v, &format!("⏳ {} 正在處理……", r.decided_name.clone().unwrap_or_default()), false),
        (DONE, Some("approved")) => cards::gate_result_card(project, &v, &format!("✅ {who} 於 {at} 核准"), true),
        (DONE, Some("rejected")) => cards::gate_result_card(project, &v, &format!("↩️ {} 於 {at} 退回：{reason}", r.decided_name.clone().unwrap_or_default()), false),
        (DONE, _) => cards::gate_result_card(project, &v, &format!("ℹ️ {}", g.closed_note.clone().unwrap_or_else(|| "已在 AITerm 處理".into())), true),
        (CANCELLED, _) => cards::gate_result_card(project, &v, "ℹ️ 這個專案已關閉 Teams 核准卡片，請在 AITerm 處理。", false),
        _ => {
            let two = config::load(pool, &r.project_id).await.teams_approval_two_person;
            cards::gate_card(project, &v, &votes(pool, &r.id).await?, needed(&r.kind, two), &r.id, r.version, r.last_error.as_deref())
        }
    })
}

async fn render_question(pool: &SqlitePool, apis: &dyn Apis, r: &Request, project: &str) -> Value {
    let Some(q) = apis.question(&r.target_id).await else {
        return cards::gone_card(project, "這個問題已經不存在（卡片可能已刪除）。");
    };
    let who = r.decided_name.clone().unwrap_or_default();
    let at = r.decided_at.map(when).unwrap_or_default();
    let reason = r.reason.clone().unwrap_or_default();
    let v = q.view();
    match (r.status.as_str(), r.outcome.as_deref()) {
        (BUSY, _) => cards::question_result_card(project, &v, &format!("⏳ {who} 正在回答……"), false),
        (DONE, Some("answered")) => cards::question_result_card(project, &v, &format!("✅ {who} 於 {at} 回答：{reason}"), true),
        (DONE, _) => match q.answer.as_deref() {
            Some(a) => cards::question_result_card(project, &v, &format!("ℹ️ 已在 AITerm 回答：{a}{}", q.answered_by.as_deref().map(|b| format!("（{b}）")).unwrap_or_default()), true),
            None => cards::question_result_card(project, &v, "ℹ️ 這個問題已取消（卡片可能已結束）。", false),
        },
        (CANCELLED, _) => cards::question_result_card(project, &v, "ℹ️ 這個專案已關閉 Teams 核准卡片，請在 AITerm 回答。", false),
        _ => {
            // 高風險問題（資料庫寫入核准）開了兩人核准：卡片上說明還差幾位。
            let mut note = r.last_error.clone();
            if q.high_risk && config::load(pool, &r.project_id).await.teams_approval_two_person {
                let vs = votes(pool, &r.id).await.unwrap_or_default();
                let first = q.options.first().cloned().unwrap_or_default();
                let t = if vs.is_empty() { format!("按「{first}」需要 2 位不同的高風險核准人。") } else { format!("「{first}」已有：{}；還需要 1 位。", vs.join("、")) };
                note = Some(match note { Some(e) => format!("{e}　{t}"), None => t });
            }
            cards::question_card(project, &v, &r.id, r.version, note.as_deref())
        }
    }
}

/// 把請求的所有卡片改成最新內容；都成功才記下已同步的版本。
/// 一律重讀最新狀態再畫：背景的寄出可能剛好在這時完成，晚到的舊畫面不能蓋掉新結果。
pub async fn sync_cards(pool: &SqlitePool, apis: &dyn Apis, r: &Request, now: i64) -> Result<(), sqlx::Error> {
    let at = cards_of(pool, &r.id).await?;
    if at.is_empty() {
        return Ok(());
    }
    let Some(api) = apis.teams(&r.bot).await else { return Ok(()) };
    for _ in 0..3 {
        let Some(latest) = get(pool, &r.id).await? else { return Ok(()) };
        let mut failed = None;
        let card = render(pool, apis, &latest).await.map_err(|e| failed = Some(e.to_string())).ok();
        for (c, card) in at.iter().filter_map(|c| Some((c, card.as_ref()?))) {
            match api.update_card(c, card).await {
                Ok(()) => {}
                // 那則貼文已被刪掉：這張卡片不必再更新。
                Err(crate::teams_api::TeamsSendError::Http { status: 404, .. }) => {
                    sqlx::query("DELETE FROM approval_cards WHERE request_id = ? AND conversation_id = ?").bind(&r.id).bind(&c.conversation_id).execute(pool).await?;
                }
                Err(e) => failed = Some(e.to_string()),
            }
        }
        if let Some(e) = failed {
            let n = latest.sync_fail + 1;
            log::warn!("更新 Teams 核准卡片失敗（第 {n} 次）：{e}");
            if n >= MAX_SYNC_FAIL {
                log::warn!("Teams 核准卡片連續更新失敗 {n} 次，不再更新這張卡片");
                sqlx::query("UPDATE approval_requests SET synced_version = version, sync_fail = 0, sync_at = NULL WHERE id = ?").bind(&r.id).execute(pool).await?;
            } else {
                sqlx::query("UPDATE approval_requests SET sync_fail = ?, sync_at = ? WHERE id = ?").bind(n).bind(now).bind(&r.id).execute(pool).await?;
            }
            return Ok(());
        }
        // 畫的期間又變了就再畫一次。
        let done = sqlx::query("UPDATE approval_requests SET synced_version = MAX(synced_version, ?), sync_fail = 0, sync_at = NULL WHERE id = ? AND version = ?").bind(latest.version).bind(&r.id).bind(latest.version).execute(pool).await?;
        if done.rows_affected() == 1 {
            return Ok(());
        }
    }
    Ok(())
}

fn person_target(p: teams_directory::Person) -> CardTarget {
    CardTarget::Person { service_url: p.service_url, user_id: p.user_id, conv: p.personal_conv, tenant: p.tenant }
}

async fn card_targets(pool: &SqlitePool, req: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT target FROM approval_cards WHERE request_id = ?").bind(req).fetch_all(pool).await
}

async fn save_card(pool: &SqlitePool, r: &Request, target: &str, at: &CardRef, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR IGNORE INTO approval_cards (request_id, bot, service_url, conversation_id, message_id, target) VALUES (?,?,?,?,?,?)")
        .bind(&r.id).bind(&r.bot).bind(&at.service_url).bind(&at.conversation_id).bind(&at.message_id).bind(target).execute(pool).await?;
    sqlx::query("UPDATE approval_requests SET posted_at = COALESCE(posted_at, ?) WHERE id = ?").bind(now).bind(&r.id).execute(pool).await?;
    Ok(())
}

/// 依設定決定送到哪裡；回傳（（目標鍵, 目標）, 找不到時的說明）。目標鍵：`channel:<id>` 或 `teams:<aad>`。
pub(crate) async fn targets(pool: &SqlitePool, bot: &str, cfg: &Config) -> Result<(Vec<(String, CardTarget)>, Option<String>), sqlx::Error> {
    match cfg.teams_approval {
        TeamsApproval::Off => Ok((vec![], None)),
        TeamsApproval::Channel => match teams_directory::channel(pool, bot, cfg.teams_approval_channel.trim()).await? {
            Some(c) => Ok((vec![(format!("channel:{}", c.channel_id), CardTarget::Channel { service_url: c.service_url, channel_id: c.channel_id, tenant: c.tenant })], None)),
            None => Ok((vec![], Some("還沒選審核頻道，或 Bot 還沒在那個頻道收過訊息（在頻道 @Bot 說一句話後，到設定頁重新選）".into()))),
        },
        TeamsApproval::Personal => {
            let mut out = Vec::new();
            let mut missing = Vec::new();
            for a in &cfg.teams_approvers {
                match teams_directory::person(pool, bot, &a.address).await?.filter(|p| p.reachable()) {
                    Some(p) => out.push((p.address(), person_target(p))),
                    None => missing.push(a.name.clone()),
                }
            }
            let note = if cfg.teams_approvers.is_empty() {
                Some("還沒設定核准人".to_string())
            } else if missing.is_empty() {
                None
            } else {
                Some(format!("這些核准人還沒跟 Bot 說過話，收不到私訊：{}", missing.join("、")))
            };
            Ok((out, note))
        }
    }
}

/// 送給還沒收到卡片的目標（第一次全部送；之後補送給後來才收得到的人）。
async fn send_cards(pool: &SqlitePool, apis: &dyn Apis, r: &Request, cfg: &Config, now: i64) -> Result<(), sqlx::Error> {
    let (to, note) = targets(pool, &r.bot, cfg).await?;
    let have = card_targets(pool, &r.id).await?;
    let missing: Vec<&(String, CardTarget)> = to.iter().filter(|(k, _)| !have.contains(k)).collect();
    if missing.is_empty() && !have.is_empty() {
        return Ok(());
    }
    sqlx::query("UPDATE approval_requests SET last_try_at = ? WHERE id = ?").bind(now).bind(&r.id).execute(pool).await?;
    let mut errors: Vec<String> = note.into_iter().collect();
    match apis.teams(&r.bot).await {
        None => errors.push("這個專案接的 Teams Bot 沒有設定憑證".into()),
        Some(api) => {
            let mut posted = false;
            let card = render(pool, apis, r).await.map_err(|e| errors.push(format!("卡片的內容讀不到，稍後再送：{e}"))).ok();
            for ((key, t), card) in missing.into_iter().zip(std::iter::repeat(&card)).filter_map(|(m, c)| Some((m, c.as_ref()?))) {
                match api.post_card(t, card).await {
                    Ok(at) => {
                        save_card(pool, r, key, &at, now).await?;
                        posted = true;
                    }
                    Err(e) => errors.push(format!("送出失敗：{e}")),
                }
            }
            if posted && have.is_empty() {
                sqlx::query("UPDATE approval_requests SET synced_version = ? WHERE id = ? AND synced_version < ?").bind(r.version).bind(&r.id).bind(r.version).execute(pool).await?;
            }
        }
    }
    let err = if errors.is_empty() { None } else { Some(errors.join("；")) };
    if let Some(e) = &err {
        log::warn!("Teams 核准卡片：{e}");
    }
    // 送卡的問題記在專案層級（設定頁顯示），不放進 last_error（那是卡片上顯示的處理錯誤）。
    set_delivery_error(pool, &r.project_id, err.as_deref()).await
}

/// 每個專案最近一次送卡的問題（設定頁顯示）；`None`＝最近一次都送到了。
pub async fn set_delivery_error(pool: &SqlitePool, project_id: &str, err: Option<&str>) -> Result<(), sqlx::Error> {
    let key = format!("approval_delivery_error:{project_id}");
    store::set_setting(pool, &key, err.unwrap_or("")).await
}

pub async fn delivery_error(pool: &SqlitePool, project_id: &str) -> Option<String> {
    store::get_setting(pool, &format!("approval_delivery_error:{project_id}")).await.ok().flatten().filter(|s| !s.trim().is_empty())
}

/// 跑一輪：建立新的請求、收掉已在別處處理的、送出還沒送的卡片、把過期的卡片改成最新。
pub async fn tick(pool: &SqlitePool, apis: &dyn Apis, now: i64) -> Result<(), sqlx::Error> {
    let mut cfgs: HashMap<String, Config> = HashMap::new();
    async fn cfg_of<'a>(pool: &SqlitePool, cfgs: &'a mut HashMap<String, Config>, project: &str) -> &'a Config {
        if !cfgs.contains_key(project) {
            cfgs.insert(project.to_string(), config::load(pool, project).await);
        }
        &cfgs[project]
    }

    // 1. 新的待處理題目。
    let items: Vec<IntakeItem> = sqlx::query_as("SELECT * FROM intake_items WHERE status IN ('pending','draft') AND updated_at > ?").bind(now - RECENT_SECS).fetch_all(pool).await?;
    for item in &items {
        let Some(kind) = kind_for(item) else { continue };
        if kind == KIND_REPLY && (now - item.updated_at < DRAFT_SETTLE_SECS || crate::teams_server::is_sending(pool, &item.id)) {
            continue;
        }
        let cfg = cfg_of(pool, &mut cfgs, &item.project_id).await;
        if cfg.teams_approval == TeamsApproval::Off {
            continue;
        }
        let bot = crate::teams_bots::bot_of(cfg).to_string();
        // 關掉再打開（`cancelled`）的要重新出卡片；已處理過的（`done`）同一輪不重出。
        let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM approval_requests WHERE kind = ? AND target_id = ? AND (status IN ('open','busy') OR (created_at >= ? AND status != 'cancelled'))")
            .bind(kind).bind(&item.id).bind(item.updated_at).fetch_optional(pool).await?;
        if exists.is_none() {
            let stamp = stamp_of(pool, item).await?;
            sqlx::query("INSERT INTO approval_requests (id, kind, target_id, project_id, bot, status, version, synced_version, item_stamp, created_at) VALUES (?,?,?,?,?,'open',1,0,?,?)")
                .bind(uuid::Uuid::new_v4().to_string()).bind(kind).bind(&item.id).bind(&item.project_id).bind(bot).bind(stamp).bind(now).execute(pool).await?;
        }
    }

    // 1b. 新的 Agent 問題。
    for q in apis.open_questions().await {
        if now - q.created_at > RECENT_SECS {
            continue;
        }
        let cfg = cfg_of(pool, &mut cfgs, &q.project_id).await;
        if cfg.teams_approval == TeamsApproval::Off {
            continue;
        }
        let bot = crate::teams_bots::bot_of(cfg).to_string();
        let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM approval_requests WHERE kind = ? AND target_id = ? AND status != 'cancelled'").bind(KIND_QUESTION).bind(&q.key).fetch_optional(pool).await?;
        if exists.is_none() {
            sqlx::query("INSERT INTO approval_requests (id, kind, target_id, project_id, bot, status, version, synced_version, item_stamp, created_at) VALUES (?,?,?,?,?,'open',1,0,0,?)")
                .bind(uuid::Uuid::new_v4().to_string()).bind(KIND_QUESTION).bind(&q.key).bind(&q.project_id).bind(bot).bind(now).execute(pool).await?;
        }
    }

    // 1c. 新的關卡。工單會一直等到有人審，放再久都要出卡片。
    for g in apis.open_gates().await {
        if now - g.created_at > RECENT_SECS && !is_order(&g.kind) {
            continue;
        }
        let cfg = cfg_of(pool, &mut cfgs, &g.project_id).await;
        if cfg.teams_approval == TeamsApproval::Off {
            continue;
        }
        let bot = crate::teams_bots::bot_of(cfg).to_string();
        // 同一個關卡可能結束後又再等一次（例如合併失敗後重做）：`created_at` 是這一輪開始等的時間。
        let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM approval_requests WHERE kind = ? AND target_id = ? AND (status IN ('open','busy') OR (created_at >= ? AND status != 'cancelled'))")
            .bind(&g.kind).bind(&g.key).bind(g.created_at).fetch_optional(pool).await?;
        if exists.is_none() {
            sqlx::query("INSERT INTO approval_requests (id, kind, target_id, project_id, bot, status, version, synced_version, item_stamp, created_at) VALUES (?,?,?,?,?,'open',1,0,0,?)")
                .bind(uuid::Uuid::new_v4().to_string()).bind(&g.kind).bind(&g.key).bind(&g.project_id).bind(bot).bind(now).execute(pool).await?;
        }
    }

    // 2. 進行中的請求：題目是否還在等？
    let active: Vec<Request> = sqlx::query_as("SELECT * FROM approval_requests WHERE status IN ('open','busy')").fetch_all(pool).await?;
    for r in active {
        let (item, exists, still) = if r.kind == KIND_QUESTION {
            let q = apis.question(&r.target_id).await;
            (None, q.is_some(), q.is_some_and(|q| q.open))
        } else if is_gate(&r.kind) {
            let g = match apis.gate(&r.kind, &r.target_id).await {
                Ok(g) => g,
                Err(e) => {
                    log::warn!("這一輪讀不到關卡的狀態，下一輪再看：{e}");
                    continue;
                }
            };
            (None, g.is_some(), g.is_some_and(|g| g.open))
        } else {
            let item = store::get_item(pool, &r.target_id).await?;
            let still = item.as_ref().is_some_and(|i| kind_for(i) == Some(r.kind.as_str()));
            let exists = item.is_some();
            (item, exists, still)
        };
        if r.status == BUSY {
            if now - r.decided_at.unwrap_or(now) < BUSY_STALE_SECS {
                continue;
            }
            if still {
                reopen(pool, &r.id, "上次處理沒有完成（程式可能被關閉），請再按一次").await?;
                continue;
            }
        }
        let off = cfg_of(pool, &mut cfgs, &r.project_id).await.teams_approval == TeamsApproval::Off;
        if !exists || !still || off {
            let status = if off && still { CANCELLED } else { DONE };
            let outcome = if !exists { "deleted" } else { "elsewhere" };
            // 只改還是剛才讀到的狀態：按鈕可能正好在處理它。
            sqlx::query("UPDATE approval_requests SET status = ?, outcome = COALESCE(outcome, ?), version = version + 1 WHERE id = ? AND status = ?").bind(status).bind(outcome).bind(&r.id).bind(&r.status).execute(pool).await?;
        } else if let Some(i) = &item {
            let stamp = stamp_of(pool, i).await?;
            if stamp != r.item_stamp {
                // 在 AITerm 改過（例如修改草稿、加減附件）：重畫卡片，舊卡片的按鈕失效。
                sqlx::query("UPDATE approval_requests SET item_stamp = ?, version = version + 1 WHERE id = ? AND status = 'open'").bind(stamp).bind(&r.id).execute(pool).await?;
            }
        }
    }

    // 3. 送出還沒有卡片的請求；4. 把過期的卡片改成最新。
    let pending: Vec<Request> = sqlx::query_as("SELECT * FROM approval_requests WHERE status = 'open' OR synced_version < version").fetch_all(pool).await?;
    for r in pending {
        if r.status == OPEN && r.last_try_at.is_none_or(|t| now - t >= RETRY_SECS) {
            let cfg = cfg_of(pool, &mut cfgs, &r.project_id).await.clone();
            send_cards(pool, apis, &r, &cfg, now).await?;
        }
        // 剛送出的卡片已經是最新內容：重讀一次，不要再更新一遍。
        let Some(r) = get(pool, &r.id).await? else { continue };
        if r.synced_version >= r.version {
            continue;
        }
        let has_cards = !cards_of(pool, &r.id).await?.is_empty();
        if has_cards {
            // 失敗過就退避：30 秒、60 秒……
            if r.sync_at.is_some_and(|t| now - t < 30 * r.sync_fail) {
                continue;
            }
            sync_cards(pool, apis, &r, now).await?;
        } else if r.status != OPEN {
            // 沒送出過卡片就結束了：不必同步。
            sqlx::query("UPDATE approval_requests SET synced_version = version WHERE id = ?").bind(&r.id).execute(pool).await?;
        }
    }

    // 5. 提醒與升級；6. 每日摘要。
    let open: Vec<Request> = sqlx::query_as("SELECT * FROM approval_requests WHERE status = 'open' ORDER BY created_at").fetch_all(pool).await?;
    let mut by_project: HashMap<String, Vec<Request>> = HashMap::new();
    for r in open {
        let cfg = cfg_of(pool, &mut cfgs, &r.project_id).await.clone();
        remind_and_escalate(pool, apis, &r, &cfg, now).await?;
        by_project.entry(r.project_id.clone()).or_default().push(r);
    }
    for (project, reqs) in by_project {
        let cfg = cfg_of(pool, &mut cfgs, &project).await.clone();
        digest(pool, apis, &project, &cfg, &reqs, now).await?;
    }
    Ok(())
}

async fn remind_and_escalate(pool: &SqlitePool, apis: &dyn Apis, r: &Request, cfg: &Config, now: i64) -> Result<(), sqlx::Error> {
    let at = cards_of(pool, &r.id).await?;
    let remind = i64::from(cfg.teams_approval_remind_mins) * 60;
    // 從卡片實際送到的時間算；卡片很晚才送到時，到期的幾次合成一次提醒，不連發。
    let due = match r.posted_at {
        Some(p) if remind > 0 && !at.is_empty() => ((now - p) / remind).min(MAX_REMINDERS),
        _ => 0,
    };
    if due > r.reminders {
        let waited = now - r.posted_at.unwrap_or(now);
        sqlx::query("UPDATE approval_requests SET reminders = ? WHERE id = ?").bind(due).bind(&r.id).execute(pool).await?;
        if let Some(api) = apis.teams(&r.bot).await {
            let text = format!("⏰ 這張卡片已經等了 {} 分鐘，還沒有人處理。", waited / 60);
            let mentions: Vec<(String, String)> = if cfg.teams_approval == TeamsApproval::Channel {
                cfg.teams_approvers.iter().filter_map(|a| a.address.strip_prefix("teams:").filter(|x| uuid::Uuid::parse_str(x).is_ok()).map(|x| (x.to_string(), a.name.clone()))).collect()
            } else {
                Vec::new()
            };
            for c in &at {
                if let Err(e) = api.post_text(c, &text, &mentions).await {
                    log::warn!("Teams 核准卡片提醒送出失敗：{e}");
                }
            }
        }
    }
    // 升級從請求建立時算（卡片一直送不出去時，升級最需要）。
    let waited = now - r.created_at;
    let esc = i64::from(cfg.teams_approval_escalate_mins) * 60;
    if esc > 0 && !r.escalated && waited >= esc && !cfg.teams_approval_escalate_to.is_empty() {
        // 內容暫時讀不到就下一輪再升級。
        if let Err(e) = render(pool, apis, r).await {
            log::warn!("Teams 核准卡片升級：內容讀不到，稍後再試：{e}");
            return Ok(());
        }
        sqlx::query("UPDATE approval_requests SET escalated = 1, version = version + 1 WHERE id = ?").bind(&r.id).execute(pool).await?;
        let Some(api) = apis.teams(&r.bot).await else { return Ok(()) };
        let r = get(pool, &r.id).await?.expect("剛剛還在");
        let card = render(pool, apis, &r).await?;
        let have = card_targets(pool, &r.id).await?;
        let note = format!("⬆️ 這張卡片已等 {} 分鐘，轉給你處理。", waited / 60);
        for a in &cfg.teams_approval_escalate_to {
            let Some(p) = teams_directory::person(pool, &r.bot, &a.address).await?.filter(|p| p.reachable()) else {
                log::warn!("Teams 核准卡片升級：{} 還沒跟 Bot 說過話，收不到私訊", a.name);
                continue;
            };
            let key = p.address();
            if have.contains(&key) {
                // 這個人已經有這張卡片（同時也是核准人）：只提醒，不再送一張。
                if let Some(c) = sqlx::query_as::<_, (String, String, String)>("SELECT service_url, conversation_id, message_id FROM approval_cards WHERE request_id = ? AND target = ?").bind(&r.id).bind(&key).fetch_optional(pool).await? {
                    let _ = api.post_text(&CardRef { service_url: c.0, conversation_id: c.1, message_id: c.2 }, &note, &[]).await;
                }
                continue;
            }
            match api.post_card(&person_target(p), &card).await {
                Ok(c) => {
                    save_card(pool, &r, &key, &c, now).await?;
                    let _ = api.post_text(&c, &note, &[]).await;
                }
                Err(e) => log::warn!("Teams 核准卡片升級送出失敗：{e}"),
            }
        }
    }
    Ok(())
}

/// 摘要時間到、當天還沒送過就送一張（宿主電腦的時區）。
async fn digest(pool: &SqlitePool, apis: &dyn Apis, project: &str, cfg: &Config, reqs: &[Request], now: i64) -> Result<(), sqlx::Error> {
    use chrono::TimeZone;
    let Ok(at) = chrono::NaiveTime::parse_from_str(cfg.teams_approval_digest.trim(), "%H:%M") else { return Ok(()) };
    if cfg.teams_approval == TeamsApproval::Off || reqs.is_empty() {
        return Ok(());
    }
    let Some(local) = chrono::Local.timestamp_opt(now, 0).single() else { return Ok(()) };
    if local.time() < at {
        return Ok(());
    }
    let key = format!("approval_digest_last:{project}");
    let today = local.format("%Y-%m-%d").to_string();
    if store::get_setting(pool, &key).await?.as_deref() == Some(today.as_str()) {
        return Ok(());
    }
    let name = apis.project_name(project).await;
    let mut rows = Vec::new();
    for r in reqs {
        if r.kind == KIND_QUESTION {
            if let Some(q) = apis.question(&r.target_id).await {
                rows.push(cards::DigestRow { project: name.clone(), kind: "Agent 提問", who: q.agent.clone().unwrap_or_else(|| "Agent".into()), subject: q.question.clone(), waiting_mins: (now - r.created_at) / 60 });
            }
            continue;
        }
        if is_gate(&r.kind) {
            if let Ok(Some(g)) = apis.gate(&r.kind, &r.target_id).await {
                rows.push(cards::DigestRow { project: name.clone(), kind: gate_label(&g.kind), who: "AITerm".into(), subject: g.title.clone(), waiting_mins: (now - r.created_at) / 60 });
            }
            continue;
        }
        let Some(i) = store::get_item(pool, &r.target_id).await? else { continue };
        let who = i.sender_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| i.sender.clone());
        let kind = if r.kind == KIND_DISPATCH { "待核准" } else { "回覆待寄出" };
        rows.push(cards::DigestRow { project: name.clone(), kind, who, subject: if i.subject.trim().is_empty() { i.body.clone() } else { i.subject.clone() }, waiting_mins: (now - r.created_at) / 60 });
    }
    if rows.is_empty() {
        return Ok(());
    }
    let bot = crate::teams_bots::bot_of(cfg).to_string();
    let Some(api) = apis.teams(&bot).await else { return Ok(()) };
    let card = cards::digest_card(&rows);
    let mut sent = false;
    for (_, t) in targets(pool, &bot, cfg).await?.0 {
        match api.post_card(&t, &card).await {
            Ok(_) => sent = true,
            Err(e) => log::warn!("Teams 核准卡片每日摘要送出失敗：{e}"),
        }
    }
    // 送到至少一處才算今天送過；都失敗下一輪再試。
    if sent {
        store::set_setting(pool, &key, &today).await?;
    }
    Ok(())
}

async fn reopen(pool: &SqlitePool, id: &str, err: &str) -> Result<(), sqlx::Error> {
    // 沒做成：之前的票不算數，要重新核准。
    sqlx::query("DELETE FROM approval_votes WHERE request_id = ?").bind(id).execute(pool).await?;
    sqlx::query("UPDATE approval_requests SET status = 'open', last_error = ?, decided_name = NULL, decided_at = NULL, version = version + 1 WHERE id = ?").bind(err).bind(id).execute(pool).await?;
    Ok(())
}

/// 設定頁要的資料：這個專案的 Bot 見過的頻道與人，以及最近一次送卡的問題。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DirectoryView {
    pub channels: Vec<teams_directory::SeenChannel>,
    pub people: Vec<teams_directory::Person>,
    pub delivery_error: Option<String>,
}

/// `apis` 有給就先向 Teams 補頻道名稱與團隊成員（設定畫面打開或按重新整理時）。
pub async fn directory_view(pool: &SqlitePool, project_id: &str, apis: Option<&dyn Apis>) -> Result<DirectoryView, sqlx::Error> {
    let cfg = config::load(pool, project_id).await;
    let bot = crate::teams_bots::bot_of(&cfg).to_string();
    if let Some(api) = match apis {
        Some(a) => a.teams(&bot).await,
        None => None,
    } {
        teams_directory::refresh(pool, &bot, api.as_ref()).await?;
    }
    Ok(DirectoryView { channels: teams_directory::channels(pool, &bot).await?, people: teams_directory::people(pool, &bot).await?, delivery_error: delivery_error(pool, project_id).await })
}

// ───────── 按鈕 ─────────

/// invoke 回應：換成新卡片。
pub fn card_response(card: Value) -> Value {
    json!({"statusCode": 200, "type": "application/vnd.microsoft.card.adaptive", "value": card})
}

/// invoke 回應：只給按的人看的一句話，卡片不變。
pub fn message_response(text: &str) -> Value {
    json!({"statusCode": 200, "type": "application/vnd.microsoft.activity.message", "value": text})
}

/// 這個 invoke 是不是按卡片按鈕。
pub fn is_card_action(v: &Value) -> bool {
    v.get("type").and_then(Value::as_str) == Some("invoke") && v.get("name").and_then(Value::as_str) == Some("adaptiveCard/action")
}

fn s<'a>(v: &'a Value, p: &str) -> &'a str {
    v.pointer(p).and_then(Value::as_str).map(str::trim).unwrap_or_default()
}

/// 處理按鈕（已驗章）。回傳要給 Teams 的 invoke 回應本體。
/// 寄出可能要一段時間：先回「處理中」的卡片，寄完再更新所有卡片。
pub async fn handle_invoke(pool: &SqlitePool, host: Arc<dyn ApprovalHost>, apis: Arc<dyn Apis>, v: &Value, now: i64) -> Value {
    match invoke_inner(pool, host, apis, v, now).await {
        Ok(r) => r,
        Err(e) => {
            log::warn!("Teams 核准按鈕處理失敗：{e}");
            message_response("AITerm 處理這個按鈕時發生錯誤，請稍後再試。")
        }
    }
}

async fn invoke_inner(pool: &SqlitePool, host: Arc<dyn ApprovalHost>, apis: Arc<dyn Apis>, v: &Value, now: i64) -> Result<Value, sqlx::Error> {
    let verb = s(v, "/value/action/verb").to_string();
    let data = v.pointer("/value/action/data").cloned().unwrap_or(Value::Null);
    let req_id = data.get("req").and_then(Value::as_str).unwrap_or_default().to_string();
    let version = data.get("v").and_then(Value::as_i64).unwrap_or(-1);
    let Some(r) = get(pool, &req_id).await? else { return Ok(message_response("這張卡片已經失效。")) };
    let cfg = config::load(pool, &r.project_id).await;
    let by = Approver { address: crate::teams_source::address_for(s(v, "/from/aadObjectId")), name: s(v, "/from/name").to_string() };
    // 升級名單只有在這張卡片真的升級給他們之後才能按（升級關掉或還沒到時間都不行）。
    let escalated: &[crate::config::TeamsApprover] = if r.escalated && cfg.teams_approval_escalate_mins > 0 { &cfg.teams_approval_escalate_to } else { &[] };
    let me = cfg.teams_approvers.iter().chain(escalated.iter()).filter(|a| a.address.trim().eq_ignore_ascii_case(&by.address)).fold(None, |acc: Option<bool>, a| Some(acc.unwrap_or(false) || a.high_risk));
    let Some(high) = me.filter(|_| !s(v, "/from/aadObjectId").is_empty()) else {
        return Ok(message_response("你不在這個專案的核准人名單，無法處理這張卡片。"));
    };
    let question = if r.kind == KIND_QUESTION { apis.question(&r.target_id).await } else { None };
    let risky = is_risky(&r.kind) || question.as_ref().is_some_and(|q| q.high_risk);
    if risky && !high {
        return Ok(message_response("這是高風險動作，只有勾選「可核准高風險」的核准人能處理。"));
    }
    if r.status == BUSY {
        return Ok(message_response("這一題正在處理中，請稍候。"));
    }
    // 高風險的內容不會改，兩人核准時第二位按的常是舊版本的卡片：只要還在等就算數。
    if r.status != OPEN || (r.version != version && !risky) {
        // 卡片過期：給按的人看最新的樣子。
        return Ok(card_response(render(pool, apis.as_ref(), &r).await?));
    }
    let reason: String = if r.kind == KIND_QUESTION {
        // 按選項按鈕帶 `choice`（序號），自己寫的帶 `answer_text`。
        let q = question.as_ref();
        let picked = data.get("choice").and_then(|c| c.as_u64().or_else(|| c.as_str().and_then(|s| s.parse().ok()))).and_then(|i| q.and_then(|q| q.options.get(i as usize).cloned()));
        picked.unwrap_or_else(|| data.get("answer_text").and_then(Value::as_str).unwrap_or_default().trim().chars().take(2000).collect())
    } else {
        let field = if verb == cards::VERB_REWRITE { "instruction" } else { "reason" };
        data.get(field).and_then(Value::as_str).unwrap_or_default().trim().chars().take(cards::REASON_MAX).collect()
    };
    let draft = data.get("draft").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    let wants = match (r.kind.as_str(), verb.as_str()) {
        (KIND_DISPATCH, cards::VERB_APPROVE | cards::VERB_REJECT) | (KIND_REPLY, cards::VERB_SEND | cards::VERB_EDIT_SEND | cards::VERB_REJECT_REPLY | cards::VERB_REWRITE) | (KIND_QUESTION, cards::VERB_ANSWER) => true,
        (k, cards::VERB_GATE_APPROVE | cards::VERB_GATE_REJECT) if is_gate(k) => true,
        _ => false,
    };
    if !wants {
        return Ok(message_response("這張卡片不支援這個動作。"));
    }
    if verb == cards::VERB_GATE_APPROVE {
        match apis.gate_full(&r.kind, &r.target_id).await {
            Ok(g) => {
                if let Some(why) = g.and_then(|g| g.no_approve) {
                    return Ok(message_response(&why));
                }
            }
            Err(e) => {
                log::warn!("核准前讀不到內容：{e}");
                return Ok(message_response("現在讀不到要核准的內容，請稍後再按一次，或到 AITerm 處理。"));
            }
        }
    }
    if matches!(verb.as_str(), cards::VERB_REJECT | cards::VERB_REJECT_REPLY | cards::VERB_GATE_REJECT) && reason.is_empty() {
        return Ok(message_response("請填寫退回原因。"));
    }
    if verb == cards::VERB_REWRITE && reason.is_empty() {
        return Ok(message_response("請說明要怎麼改。"));
    }
    if verb == cards::VERB_ANSWER && reason.is_empty() {
        return Ok(message_response("請寫下回答。"));
    }
    if verb == cards::VERB_EDIT_SEND && draft.is_empty() {
        return Ok(message_response("回覆內容不能是空的。"));
    }
    // 附件在卡片畫好之後有變動（AITerm 加了檔案）：不能用舊卡片寄出，先讓卡片重畫。
    if matches!(verb.as_str(), cards::VERB_SEND | cards::VERB_EDIT_SEND) {
        let files = reply_files::list(pool, &r.target_id).await?;
        if files.iter().any(|f| f.rejected.is_none() && f.sent_at.is_none() && data.get(format!("{}{}", cards::FILE_INPUT, f.id)).is_none()) {
            sqlx::query("UPDATE approval_requests SET version = version + 1 WHERE id = ? AND status = 'open'").bind(&r.id).execute(pool).await?;
            let latest = get(pool, &r.id).await?.expect("剛剛還在");
            sync_all(pool, apis.clone(), latest.clone());
            return Ok(card_response(render(pool, apis.as_ref(), &latest).await?));
        }
    }
    // 高風險的「核准」：關卡的核准鈕，或高風險問題（例如資料庫寫入核准）的第一個選項。
    let approving = verb == cards::VERB_GATE_APPROVE || (risky && question.as_ref().is_some_and(|q| q.options.first() == Some(&reason)));
    let need = if risky && cfg.teams_approval_two_person { 2 } else { 1 };
    // 兩人核准：先記票，票數不夠就只更新卡片。
    if approving && need > 1 {
        sqlx::query("INSERT OR IGNORE INTO approval_votes (request_id, address, name, at) VALUES (?,?,?,?)").bind(&r.id).bind(by.address.to_lowercase()).bind(&by.name).bind(now).execute(pool).await?;
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approval_votes WHERE request_id = ?").bind(&r.id).fetch_one(pool).await?;
        if (n as usize) < need {
            sqlx::query("UPDATE approval_requests SET version = version + 1 WHERE id = ? AND status = 'open'").bind(&r.id).execute(pool).await?;
            let latest = get(pool, &r.id).await?.expect("剛剛還在");
            sync_all(pool, apis.clone(), latest.clone());
            return Ok(card_response(render(pool, apis.as_ref(), &latest).await?));
        }
    }
    // 搶下：同時按兩次只有一次生效。
    let current = if risky { r.version } else { version };
    let claimed = sqlx::query("UPDATE approval_requests SET status = 'busy', decided_name = ?, decided_at = ?, last_error = NULL, version = version + 1 WHERE id = ? AND status = 'open' AND version = ?")
        .bind(&by.name).bind(now).bind(&r.id).bind(current).execute(pool).await?.rows_affected() == 1;
    if !claimed {
        let latest = get(pool, &r.id).await?.unwrap_or(r);
        return Ok(card_response(render(pool, apis.as_ref(), &latest).await?));
    }
    let item_id = r.target_id.clone();
    let req = r.id.clone();
    if matches!(verb.as_str(), cards::VERB_SEND | cards::VERB_EDIT_SEND) {
        // 先處理勾選與修改，再到背景寄出。
        if let Err(e) = prepare_send(pool, &item_id, &data, (verb == cards::VERB_EDIT_SEND).then_some(draft.as_str())).await {
            reopen(pool, &req, &e).await?;
            let latest = get(pool, &req).await?.expect("剛剛還在");
            sync_all(pool, apis.clone(), latest.clone());
            return Ok(card_response(render(pool, apis.as_ref(), &latest).await?));
        }
        // 先取「處理中」的樣子再開始：背景做得很快的話，晚讀會讀到結果。
        let busy = get(pool, &r.id).await?.expect("剛剛還在");
        let busy_card = render(pool, apis.as_ref(), &busy).await?;
        let (pool2, apis2) = (pool.clone(), apis.clone());
        let edited = verb == cards::VERB_EDIT_SEND;
        tokio::spawn(async move {
            let r = host.send_reply(&item_id, &by).await;
            if let Err(e) = finish(&pool2, &req, r, "sent", "", edited, now).await {
                log::warn!("Teams 核准卡片：記錄寄出結果失敗：{e}");
            }
            if let Ok(Some(latest)) = get(&pool2, &req).await {
                let _ = sync_cards(&pool2, apis2.as_ref(), &latest, now).await;
            }
        });
        sync_all(pool, apis.clone(), busy);
        return Ok(card_response(busy_card));
    }
    if matches!(verb.as_str(), cards::VERB_GATE_APPROVE | cards::VERB_GATE_REJECT | cards::VERB_ANSWER) {
        // 合併、交回答案給 Agent 可能要好幾秒，超過 Teams 等按鈕回應的時間：先回「處理中」，做完再更新卡片。
        let mut all = votes(pool, &req).await?;
        if all.is_empty() {
            all.push(by.name.clone());
        }
        let busy = get(pool, &r.id).await?.expect("剛剛還在");
        let busy_card = render(pool, apis.as_ref(), &busy).await?;
        let (pool2, apis2, kind) = (pool.clone(), apis.clone(), r.kind.clone());
        tokio::spawn(async move {
            let (result, outcome) = match verb.as_str() {
                cards::VERB_ANSWER => (host.answer_question(&item_id, &by, &reason).await, "answered"),
                v => {
                    let approve = v == cards::VERB_GATE_APPROVE;
                    (host.decide_gate(&kind, &item_id, &by, &all, approve, &reason).await, if approve { "approved" } else { "rejected" })
                }
            };
            if let Err(e) = finish(&pool2, &req, result, outcome, &reason, false, now).await {
                log::warn!("Teams 核准卡片：記錄結果失敗：{e}");
            }
            if let Ok(Some(latest)) = get(&pool2, &req).await {
                let _ = sync_cards(&pool2, apis2.as_ref(), &latest, now).await;
            }
        });
        sync_all(pool, apis.clone(), busy);
        return Ok(card_response(busy_card));
    }
    let (result, outcome) = match verb.as_str() {
        cards::VERB_APPROVE => (host.approve(&item_id, &by).await, "approved"),
        cards::VERB_REJECT => (host.reject(&item_id, &by, &reason).await, "rejected"),
        cards::VERB_REWRITE => (host.revise(&item_id, &by, &reason).await, "revise"),
        _ => (host.reject_reply(&item_id, &by, &reason).await, "reply_rejected"),
    };
    finish(pool, &req, result, outcome, &reason, false, now).await?;
    let latest = get(pool, &req).await?.expect("剛剛還在");
    sync_all(pool, apis.clone(), latest.clone());
    Ok(card_response(render(pool, apis.as_ref(), &latest).await?))
}

/// 依勾選移除不附的檔案；有修改就先存草稿。
async fn prepare_send(pool: &SqlitePool, item_id: &str, data: &Value, draft: Option<&str>) -> Result<(), String> {
    for f in reply_files::list(pool, item_id).await.map_err(|e| e.to_string())? {
        if data.get(format!("{}{}", cards::FILE_INPUT, f.id)).and_then(Value::as_str) == Some("false") {
            reply_files::remove_staff(pool, &f.id).await?;
        }
    }
    if let Some(d) = draft {
        if !store::update_draft(pool, item_id, d).await.map_err(|e| e.to_string())? {
            return Err("這一題已經不是草稿".into());
        }
    }
    Ok(())
}

async fn finish(pool: &SqlitePool, req: &str, result: Result<(), String>, outcome: &str, reason: &str, edited: bool, now: i64) -> Result<(), sqlx::Error> {
    match result {
        Ok(()) => {
            sqlx::query("UPDATE approval_requests SET status = 'done', outcome = ?, reason = ?, edited = ?, decided_at = ?, version = version + 1 WHERE id = ?")
                .bind(outcome).bind(reason).bind(edited).bind(now).bind(req).execute(pool).await?;
        }
        Err(e) => reopen(pool, req, &e).await?,
    }
    Ok(())
}

/// 在背景把所有卡片改成最新（按的人已經從 invoke 回應拿到新卡片）。
fn sync_all(pool: &SqlitePool, apis: Arc<dyn Apis>, r: Request) {
    let pool = pool.clone();
    tokio::spawn(async move {
        if let Err(e) = sync_cards(&pool, apis.as_ref(), &r, chrono::Utc::now().timestamp()).await {
            log::warn!("Teams 核准卡片同步失敗：{e}");
        }
    });
}

#[cfg(test)]
mod tests;
