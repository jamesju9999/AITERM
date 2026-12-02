# LINE 回覆省費 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 讓 LINE 回覆優先使用免費的 reply（借用聊天室最近 55 秒內的 replyToken，第二期再加按鈕換新 token），等不到才依政策兜底 push，並在 AITerm 畫面顯示本月用量；任何用量資訊都不進 LINE 訊息。

**Architecture:** 新模組 `aiterm-intake-core/src/line_delivery.rs`（桌面版與 server 版共用）負責「token 池＋待送 outbox＋兜底政策＋合併＋用量」，經 `LineApi` trait 與 LINE 溝通（測試用假實作）。兩個宿主的 LINE 送出分支改呼叫 `line_delivery::enqueue`；webhook 收到事件時記錄 token 並嘗試沖刷；各宿主既有的定時迴圈多呼叫一個 `tick`。

**Tech Stack:** Rust（sqlx sqlite、reqwest、axum、async-trait、wiremock、tokio）、React 19 + Vitest。**不新增 crate。**

**Spec:** `docs/superpowers/specs/2026-12-02-line-cost-saving-design.md`

## 與規格的兩處簡化（執行者必讀）

1. **token 池合一**：規格的第 1 層（觸發訊息的 token）與第 2 層（聊天室最新 token）在實作上是同一個機制——每個進來的事件都把它的 token 記進 `line_tokens`，送出時永遠取「該聊天室最新且未用、年齡 < 55 秒」的那一個（最新的一個剩餘壽命最長）。`Channel` 只有 `ReplyPool`、`ReplyButton`、`Push`。
2. **兜底政策放全域設定**：一個 LINE 官方帳號只有一組 channel access token，所以 `push_after_secs`、`group_push_max_members`、`warn_pct`、`stop_group_push_pct`、`daily_cap_per_chat`、`ack_with_button` 放 `GlobalConfig`（與 `line_port`、`line_retention_days` 同樣方式，並鏡射進 `Config` 檢視，見 `config.rs`／`ops.rs`），不做每專案各一份。

## 共用型別與命名（各 Task 必須一致）

```rust
// aiterm-intake-core/src/line_delivery.rs
pub const TOKEN_TTL_SECS: i64 = 55;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel { ReplyPool, ReplyButton, Push }
impl Channel { pub fn as_str(&self) -> &'static str /* "reply_pool" | "reply_button" | "push" */ }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome { Delivered(Channel), Queued, NeedsStaff(String) }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError { InvalidToken, Other(String) }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quota { pub limited: bool, pub value: Option<u64> }   // type=limited 才有 value

#[async_trait::async_trait]
pub trait LineApi: Send + Sync {
    /// 用 replyToken 送最多 5 個文字物件（呼叫端已切段／合併）。400「Invalid reply token」要回 `InvalidToken`。
    async fn reply(&self, token: &str, texts: &[String]) -> Result<(), ReplyError>;
    /// push 到 `to`（已切段，≤5 個物件）。
    async fn push(&self, to: &str, texts: &[String]) -> Result<(), String>;
    async fn member_count(&self, chat_id: &str) -> Option<u32>;      // group 或 room（依 id 開頭 C／R）
    async fn quota(&self) -> Option<Quota>;
    async fn consumption(&self) -> Option<u64>;
}

#[derive(Debug, Clone)]
pub struct Policy {          // 由 GlobalConfig 轉成
    pub push_after_secs: u32,            // 預設 600；0＝不等待
    pub group_push_max_members: u32,     // 預設 15；0＝群組永不 push
    pub warn_pct: u32,                   // 預設 80
    pub stop_group_push_pct: u32,        // 預設 95
    pub daily_cap_per_chat: u32,         // 預設 30；0＝不限
    pub ack_with_button: bool,           // 預設 true（第二期）
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushDecision { Wait, Push, NeedsStaff(String) }
```

`chat` 鍵一律用項目的 `sender`（`line:<小寫編號>`，與 `line_source::sender_key`／`reply_target` 一致）。

---

## 第一期

### Task 1：解析 replyToken

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/line_source.rs`

- [ ] **Step 1: 寫失敗測試**（加在該檔 `mod tests`，用 LINE 官方 webhook 範例形狀）

```rust
#[test]
fn parse_webhook_keeps_the_reply_token_of_message_events() {
    let body = br#"{"destination":"Uxxxxxxxxxx","events":[
      {"type":"message","mode":"active","timestamp":1462629479859,
       "source":{"type":"user","userId":"U4af4980629abcdef0123456789abcdef"},
       "webhookEventId":"01FZ74A0TDDPYRVKNK77XKC3ZR","deliveryContext":{"isRedelivery":false},
       "replyToken":"nHuyWiB7yP5Zw52FIkcQobQuGDXCTA",
       "message":{"id":"444573844083572737","type":"text","text":"hi"}},
      {"type":"message","timestamp":1462629479860,
       "source":{"type":"group","groupId":"Cb345e5d492c48c02a3eaa279924c52d2","userId":"U4af4980629abcdef0123456789abcdef"},
       "replyToken":"0f3779fba3b349968c5d07db31eab56f",
       "message":{"id":"444573844083572738","type":"text","text":"group hi"}}]}"#;
    let p = parse_webhook(body);
    assert_eq!(p.messages.len(), 2);
    assert_eq!(p.messages[0].reply_token.as_deref(), Some("nHuyWiB7yP5Zw52FIkcQobQuGDXCTA"));
    assert_eq!(p.messages[1].reply_token.as_deref(), Some("0f3779fba3b349968c5d07db31eab56f"));
}

#[test]
fn a_missing_or_empty_reply_token_becomes_none() {
    let body = br#"{"events":[{"type":"message","timestamp":1,"replyToken":"",
      "source":{"type":"user","userId":"U4af4980629abcdef0123456789abcdef"},
      "message":{"id":"1","type":"text","text":"x"}}]}"#;
    assert_eq!(parse_webhook(body).messages[0].reply_token, None);
}
```

- [ ] **Step 2:** `cd src-tauri && cargo test -p aiterm-intake-core --lib line_source::tests::parse_webhook_keeps` → 編譯失敗（沒有 `reply_token` 欄位）。
- [ ] **Step 3: 實作**：`Incoming` 加 `pub reply_token: Option<String>`；webhook 事件反序列化結構加 `#[serde(rename = "replyToken", default)] reply_token: Option<String>`；`parse_webhook` 建構 `Incoming` 時填入（空字串→`None`）。修正所有建構 `Incoming` 的既有程式與測試（`grep -rn "Incoming {" src-tauri`），補 `reply_token: None`。
- [ ] **Step 4:** `cargo test -p aiterm-intake-core` 全綠；`cargo check -p app --tests -p aiterm-intake-server --tests`（所有用到 `Incoming` 的 crate）。
- [ ] **Step 5: Commit** `feat(line): webhook 解析 replyToken`

### Task 2：資料表與存取函式

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/line_store.rs`

在 `init` 的建表清單加入（`CREATE TABLE IF NOT EXISTS`，與既有風格一致）：

```sql
CREATE TABLE IF NOT EXISTS line_tokens (chat TEXT NOT NULL, token TEXT NOT NULL, received_at INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (chat, token))
CREATE INDEX IF NOT EXISTS idx_line_tokens_chat ON line_tokens(chat, received_at)
CREATE TABLE IF NOT EXISTS line_outbox (item_id TEXT PRIMARY KEY NOT NULL, chat TEXT NOT NULL, text TEXT NOT NULL, created_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'waiting', channel TEXT NOT NULL DEFAULT '', push_after INTEGER NOT NULL, ack_sent INTEGER NOT NULL DEFAULT 0, cost_estimate INTEGER NOT NULL DEFAULT 0, tries INTEGER NOT NULL DEFAULT 0, note TEXT NOT NULL DEFAULT '')
CREATE TABLE IF NOT EXISTS line_members (chat TEXT PRIMARY KEY NOT NULL, count INTEGER NOT NULL, fetched_at INTEGER NOT NULL)
CREATE TABLE IF NOT EXISTS line_usage (day TEXT NOT NULL, chat TEXT NOT NULL, channel TEXT NOT NULL, messages INTEGER NOT NULL DEFAULT 0, est_cost INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, chat, channel))
```

要實作的函式（簽名固定，後面 Task 依此呼叫）：

```rust
pub async fn put_token(pool: &SqlitePool, chat: &str, token: &str, now: i64) -> Result<(), sqlx::Error>;
/// 取該聊天室「最新、未用、年齡 ≤ ttl」的 token，並在同一個交易內標記已用。沒有就 None。
pub async fn take_fresh_token(pool: &SqlitePool, chat: &str, now: i64, ttl: i64) -> Result<Option<String>, sqlx::Error>;
pub async fn mark_token_used(pool: &SqlitePool, chat: &str, token: &str) -> Result<(), sqlx::Error>;
pub async fn purge_tokens(pool: &SqlitePool, now: i64, keep_secs: i64) -> Result<u64, sqlx::Error>; // 刪 received_at < now-keep_secs

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, serde::Serialize)]
pub struct OutboxRow { pub item_id: String, pub chat: String, pub text: String, pub created_at: i64, pub state: String,
    pub channel: String, pub push_after: i64, pub ack_sent: i64, pub cost_estimate: i64, pub tries: i64, pub note: String }
pub async fn outbox_put(pool: &SqlitePool, row: &OutboxRow) -> Result<(), sqlx::Error>;        // INSERT OR REPLACE
pub async fn outbox_get(pool: &SqlitePool, item_id: &str) -> Result<Option<OutboxRow>, sqlx::Error>;
pub async fn outbox_waiting(pool: &SqlitePool) -> Result<Vec<OutboxRow>, sqlx::Error>;         // state='waiting' 依 created_at
pub async fn outbox_waiting_for_chat(pool: &SqlitePool, chat: &str) -> Result<Vec<OutboxRow>, sqlx::Error>;
pub async fn outbox_all_open(pool: &SqlitePool) -> Result<Vec<OutboxRow>, sqlx::Error>;       // state IN ('waiting','needs_staff')，給畫面
pub async fn outbox_set_state(pool: &SqlitePool, item_id: &str, state: &str, channel: &str, cost: i64, note: &str) -> Result<(), sqlx::Error>;
pub async fn outbox_bump_tries(pool: &SqlitePool, item_id: &str) -> Result<i64, sqlx::Error>;
pub async fn outbox_delete(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error>;

pub async fn member_count_cached(pool: &SqlitePool, chat: &str, now: i64, ttl: i64) -> Result<Option<u32>, sqlx::Error>;
pub async fn member_count_put(pool: &SqlitePool, chat: &str, count: u32, now: i64) -> Result<(), sqlx::Error>;

pub async fn usage_add(pool: &SqlitePool, day: &str, chat: &str, channel: &str, messages: i64, est_cost: i64) -> Result<(), sqlx::Error>; // upsert 累加
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, serde::Serialize)]
pub struct UsageRow { pub day: String, pub chat: String, pub channel: String, pub messages: i64, pub est_cost: i64 }
pub async fn usage_since(pool: &SqlitePool, day_from: &str) -> Result<Vec<UsageRow>, sqlx::Error>;
pub async fn count_outgoing_today(pool: &SqlitePool, chat: &str, since_ts: i64) -> Result<i64, sqlx::Error>; // line_messages.outgoing=1 且 ts>=since
```

- [ ] **Step 1: 測試**（記憶體 sqlite；仿該檔既有測試的 `pool()` 輔助）涵蓋：
  - `take_fresh_token` 取最新的一個、取走後同一個不能再取（回下一個或 None）、年齡 56 秒的不取（54 取得）、別的聊天室的不取、兩個並發取只有一個成功（用 `tokio::join!`）。
  - `purge_tokens` 刪舊留新。
  - outbox put/get/waiting/set_state/delete 往返；`waiting_for_chat` 只回該聊天室。
  - `member_count_cached` 過期（`now-fetched_at > ttl`）回 None。
  - `usage_add` 同鍵累加。
- [ ] **Step 2–4:** 先紅（編譯失敗屬可接受，但請在補上函式簽名＋空實作後確認「行為」測試紅）→ 實作 → `cargo test -p aiterm-intake-core line_store` 全綠。
- [ ] **Step 5: Commit** `feat(line): token 池、待送 outbox、群組人數快取與用量資料表`

### Task 3：設定欄位

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/config.rs`、`ops.rs`（與前端型別在 Task 9 補）

- [ ] 在 `GlobalConfig` 與 `Config` 各加（同 `line_port`／`line_retention_days` 的做法，包含 `Default`、`ops.rs` 兩處映射 `config.line_x = global.line_x`／`global.line_x = config.line_x`）：
  `line_push_after_secs: u32 = 600`、`line_group_push_max_members: u32 = 15`、`line_warn_pct: u32 = 80`、`line_stop_group_push_pct: u32 = 95`、`line_daily_cap_per_chat: u32 = 30`、`line_ack_with_button: bool = true`。
- [ ] 加 `impl From<&GlobalConfig> for line_delivery::Policy`（Task 5 建立型別後補；本 Task 先只做設定欄位）。
- [ ] **測試：** 舊設定 JSON（沒有這些欄位）載入後得到預設值；`ops.rs` 既有的 get/set 往返測試補上新欄位（參考 `ops.rs:137` 附近的測試）；`serde_json` 往返。
- [ ] `cargo test -p aiterm-intake-core config ops`、`cargo check -p app --tests -p aiterm-intake-server --tests`（若有結構字面值建構 `Config`／`GlobalConfig` 要補欄位或用 `..Default::default()`）。
- [ ] **Commit** `feat(line): 省費政策設定欄位（等待時間、群組門檻、警告百分比、每日上限、按鈕）`

### Task 4：LineApi 的 HTTP 實作

**Files:** Create `src-tauri/crates/aiterm-intake-core/src/line_delivery.rs`（先只放型別與 `HttpLineApi`；邏輯在 Task 5）、Modify `lib.rs`（`pub mod line_delivery;`）；Create `src-tauri/crates/aiterm-intake-core/tests/line_api.rs`（wiremock）

- [ ] 把「共用型別與命名」那一節的型別與 `LineApi` trait 原樣放進 `line_delivery.rs`。
- [ ] `pub struct HttpLineApi { pub base: String, pub token: String }`，實作 `LineApi`：
  - `reply`：`POST {base}/v2/bot/message/reply`，body `{"replyToken":..,"messages":[{"type":"text","text":..}...]}`，Bearer；**HTTP 400 且回應 `message` 含 `Invalid reply token`（不分大小寫）→ `ReplyError::InvalidToken`**，其他非 2xx → `Other("HTTP …: …")`。
  - `push`：沿用 `line_server::push_to` 的請求格式（`POST /v2/bot/message/push`，`{"to":..,"messages":[..]}`），但接收已切好的 `&[String]`；原 `push_to(base, token, to, text)` 改成「切段後呼叫同一個內部函式」，行為不變（既有測試 `a_long_reply_is_split_and_sent_in_batches_of_five` 必須仍綠）。429 的錯誤文字維持「LINE 官方帳號本月訊息額度已用完」。
  - `member_count`：`GET /v2/bot/group/{id}/members/count`（id 開頭 `C`／`c`）或 `/v2/bot/room/{id}/members/count`（`R`／`r`），回 `{"count":3}` → `Some(3)`；失敗或逾時（3 秒）→ `None`。
  - `quota`：`GET /v2/bot/message/quota`，`{"type":"limited","value":1000}` → `Quota{limited:true,value:Some(1000)}`；`{"type":"none"}` → `Quota{limited:false,value:None}`。
  - `consumption`：`GET /v2/bot/message/quota/consumption`，`{"totalUsage":500}` → `Some(500)`。
- [ ] **測試（wiremock，回應照官方範例）：** reply 成功 200 `{"sentMessages":[{"id":"1","quoteToken":"q"}]}`；reply 400 `{"message":"Invalid reply token"}` → `InvalidToken`；reply 500 → `Other`；push 合併 5 個物件一個請求；member_count 200／404；quota limited／none；consumption。請求 body 與 header 用 `body_partial_json`／`header("authorization","Bearer tok")` 斷言。
- [ ] **Commit** `feat(line): LineApi 與 HTTP 實作（reply／push／人數／額度／用量）`

### Task 5：送達核心（token 池、兜底政策、合併）

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/line_delivery.rs`；測試寫在同檔 `mod tests`（假 `LineApi`）

核心函式（簽名固定）：

```rust
pub struct Ctx<'a> { pub pool: &'a SqlitePool, pub api: &'a dyn LineApi, pub policy: &'a Policy, pub usage_pct: Option<u32>, pub now: i64 }

/// 純函式：到 push_after 前 Wait；群組依門檻與用量決定 Push 或 NeedsStaff；私訊一律 Push。
pub fn decide_push(row: &OutboxRow, now: i64, is_group: bool, members: Option<u32>, policy: &Policy, usage_pct: Option<u32>) -> PushDecision;

/// 項目要送出時呼叫。先試免費 token；沒有就寫入 outbox（push_after = now + push_after_secs）。
/// 成功送出時**在這裡**完成：store::mark_sent、群組的 outgoing 前情訊息、usage_add、outbox 刪除。
pub async fn enqueue(ctx: &Ctx<'_>, item_id: &str, chat: &str, text: &str) -> Result<Outcome, String>;

/// 某聊天室剛有新 token（webhook 呼叫）：沖刷該聊天室所有 waiting。回傳實際送出的 item_id 清單。
pub async fn flush_chat(ctx: &Ctx<'_>, chat: &str) -> Result<Vec<String>, String>;

/// 定時：對所有 waiting 嘗試免費 token → 到時間的依 decide_push 兜底；清舊 token。回傳狀態有變的 item_id 數。
pub async fn tick(ctx: &Ctx<'_>) -> Result<usize, String>;
```

行為細節：
- **取 token**：`line_store::take_fresh_token(pool, chat, now, TOKEN_TTL_SECS)`；用它 `api.reply`；回 `InvalidToken` → 該 token 已被取走標記為用過，**繼續取下一個**（迴圈，最多 5 次）；`Other` → 不消耗……（token 已標記用；視為可重試：把狀態保留 waiting，`tries += 1`，`tries >= 5` 時 `needs_staff` 並記 note）。
- **合併**（`deliver_chat`）：同一聊天室所有 waiting 的文字，各自以 `line_source::split_message(text, SEGMENT_CHARS)` 切段、過濾空白段，依序串成清單；每 5 個物件為一個請求。第一個請求用 reply（token）；若總請求數 > 1，**多出來的請求不能再用同一個 token**（只能用）→ 各自再取一個新鮮 token，取不到就把「尚未送出的段落」寫回 outbox（只剩尾巴的新 row 取代原 row，原 row 標已送出的部分）。為保持簡單且可測：一次 `deliver` 只送出「能用免費 token 送完的整則項目」；**一則項目的所有段落必須在同一次 reply（≤5 個物件）送完才算 Delivered**；超過 5 個物件的項目整體走兜底 push（push 可多請求）。多則不同項目合併時，合併後總物件數 ≤5 才合併成一次 reply，否則一則一則（依 created_at）各用一個 token。
- **兜底**：`decide_push`：`now < push_after` → Wait；私訊 → Push；群組：`group_push_max_members == 0` → `NeedsStaff("群組不 push（設定）")`；`usage_pct >= stop_group_push_pct` → `NeedsStaff("本月額度已達 N%，群組不 push")`；人數（快取 1 小時，`api.member_count`，成功要 `member_count_put`）為 `None` → `NeedsStaff("查不到群組人數")`；人數 > 門檻 → `NeedsStaff("群組 N 人，超過門檻 M")`；否則 Push。Push 成功：`mark_sent`、outbox 刪除、`usage_add(day, chat, "push", messages, est_cost)`，`est_cost` 私訊 1×、群組＝人數（人數未知記 0）。Push 失敗：HTTP 429（錯誤文字含「額度已用完」）→ `needs_staff`，note＝錯誤文字；其他錯誤 → `tries += 1`、保持 waiting，`tries >= 5` → `needs_staff`。
- `enqueue` 時若 `policy.push_after_secs == 0` 且沒有免費 token：直接走 `decide_push`（等於舊行為）。
- **每日上限**（`daily_cap_per_chat`）：`enqueue` 前用 `count_outgoing_today` 檢查，超過回 `Outcome::NeedsStaff("今日已達回覆上限 N 則")`，不寫 outbox、不送。
- `chat` → API 用的真實編號：`line_source::reply_target(chat)`；是否群組：`line_source::is_chat_key(chat)`。

- [ ] **Step 1: 寫失敗測試**（假 `LineApi`：記錄呼叫、可設定 reply／push 回應；`now` 由測試傳入）：
  1. `decide_push` 表：等待中 Wait；私訊到時間 Push；群組 ≤ 門檻 Push；群組 > 門檻 NeedsStaff；門檻 0 永不 push；用量 ≥ 95% 群組 NeedsStaff 但私訊仍 Push；人數 None → NeedsStaff。
  2. `enqueue` 有新鮮 token → `Delivered(ReplyPool)`、用掉 token、`mark_sent` 已呼叫（item 變 done）、outbox 沒有殘留；token 56 秒 → `Queued` 且 outbox 有 row；無 token → `Queued`。
  3. reply 回 `InvalidToken` 時換下一個 token，第二個成功 → Delivered。
  4. `flush_chat`：先 `Queued`，之後 `put_token` 再 `flush_chat` → 送出、`mark_sent`。
  5. `tick`：私訊超過 `push_after` → 呼叫 `push` 一次、記 usage 1；群組 20 人（門檻 15）→ `needs_staff` 且沒呼叫 `push`；429 → `needs_staff`；`push_after_secs=0` → `enqueue` 直接 push。
  6. 合併：同聊天室兩則短回覆 → 一次 `reply` 帶兩個物件；總物件 >5 → 各自一則。
  7. 超過 5 個物件的單一項目 → 不走 reply，走兜底。
  8. 每日上限。
  9. 群組 outgoing 前情：群組送出後 `line_messages` 多一筆 `outgoing=1`，`name="AI 助理"`、`msg_id="ai-<item_id>"`（與現有 `runtime::send_reply` 行為相同）。
- [ ] **Step 2–4:** 紅→實作→綠。`cargo test -p aiterm-intake-core line_delivery`。
- [ ] **Step 5: Commit** `feat(line): 送達核心（token 池優先、兜底政策、合併、每日上限）`

### Task 6：webhook 記錄 token 並沖刷

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/line_server.rs`（`LineState`、`handle`）；Modify 兩個宿主組 `LineState` 的地方（桌面 `src-tauri/src/intake/line_server.rs`、server `crates/aiterm-intake-server/src/…` 的 LINE 啟動處，`grep -rn "LineState {" src-tauri`）

- [ ] `LineState` 新增 `pub policy: Box<dyn Fn() -> Policy + Send + Sync>`（讀最新設定；不用重啟 webhook 就生效）與 `pub api: Arc<dyn LineApi>`（正式為 `HttpLineApi`；`token` 為空時用一個永遠回「未設定憑證」的實作，使 reply／push 全失敗但不 panic，或直接略過沖刷）。
- [ ] `handle`：處理每個 `Incoming` 時，若 `reply_token` 有值，**在路由之前或之後都可**，但必須對「所有事件」都記錄（含白名單外與被丟棄的，因為 token 只是借用來回覆同一聊天室；不過白名單外的聊天室不會有 outbox，記了也無害——為節省空間只記 `is_whitelisted` 的聊天室與一對一）。`chat` 鍵＝`line_source::sender_key(chat 或 user_id)`。`put_token` 後呼叫 `line_delivery::flush_chat`；有任何項目送出時 `changed = true`（觸發 `on_change`）。
- [ ] 定期 `purge_tokens(pool, now, 300)` 併入既有的 `purge_expired` 呼叫旁。
- [ ] **測試**（沿用 `line_server.rs` 既有 `app_with(token, api_base)` 測試輔助與 wiremock）：先讓一則回覆進 outbox（`Queued`），再送來一個帶 replyToken 的 webhook → wiremock 收到 `POST /v2/bot/message/reply`、項目變 done；白名單外的聊天室不寫 token；簽章錯誤仍 401。
- [ ] **Commit** `feat(line): webhook 記錄 replyToken 並沖刷待送回覆`

### Task 7：宿主接線（桌面與 server）

**Files:** Modify `src-tauri/src/intake/runtime.rs`（`send_reply` 的 LINE 分支約第 495–510 行；`tick` 迴圈）、`src-tauri/crates/aiterm-intake-server/src/reply.rs`（LINE 分支）、`src-tauri/crates/aiterm-intake-server/src/channels.rs`（`tick_once`）

- [ ] 兩個 LINE 分支改為：組 `Policy`（從 `config::load_global`）、`HttpLineApi`（desktop：`API_BASE` 與 `line_server::token(app)`；server：`st.line_api_base` 與 `st.secrets`）、`usage_pct`（Task 8 提供的快取，沒有就 `None`），呼叫 `line_delivery::enqueue`；回傳 `Delivered(_)` → 發 `changed` 事件並回 `Ok(())`；`Queued` → 發 `changed`、回 `Ok(())`（項目維持 `draft`，畫面顯示等待）；`NeedsStaff(why)` → `store::set_error(&pool, item_id, &format!("需人員處理：{why}"))` 並回 `Ok(())`（不回 Err，避免自動寄出流程再把它標成「自動寄出失敗」）。**不再自己呼叫 `mark_sent` 或寫 outgoing 前情**（核心已做）。
- [ ] 兩邊的定時迴圈各加一行 `line_delivery::tick(ctx)`（桌面：`runtime::tick` 內；server：`tick_once` 內），變動時發 `changed`。`tick` 本身要廉價（沒有 waiting 時只做一次查詢）。
- [ ] **測試：**
  - 桌面：`runtime.rs` 既有 `board_wiring_tests` 風格的測試：LINE 項目草稿 → `send_reply` 在無 token 時回 Ok 且項目仍是 `draft`、outbox 有 row；之後 `put_token` + `tick` → 項目 done（用 wiremock 當 LINE）。
  - server：`crates/aiterm-intake-server/tests/line.rs` 加案例：同上流程；以及 `push_after_secs=0` 時等同舊行為（立刻 `POST /push`，既有測試要仍綠）。
- [ ] **Commit** `feat(line): 桌面與 server 的 LINE 送出改走送達核心`

### Task 8：用量與額度（取得、快取、狀態）

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/line_delivery.rs`（`UsageSnapshot`、`refresh_usage`）；Modify 兩個宿主的 LINE `Status`（桌面 `src-tauri/src/intake/line_server.rs::Status`；server 對應的 LINE 狀態回傳處，`grep -rn "has_secret" src-tauri/crates`）

- [ ] 核心：
```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct UsageSnapshot { pub limited: bool, pub limit: Option<u64>, pub used: Option<u64>, pub pct: Option<u32>, pub fetched_at: i64, pub warn: bool, pub stop_group_push: bool }
pub async fn refresh_usage(pool: &SqlitePool, api: &dyn LineApi, policy: &Policy, now: i64, force: bool) -> UsageSnapshot; // 10 分鐘快取（存 store::set_setting "line_usage_cache"）；API 失敗回上一次快取（fetched_at 不變）
pub fn pct_of(used: u64, limit: u64) -> u32; // 四捨五入，limit=0 → 0
```
  `warn = pct >= warn_pct`、`stop_group_push = pct >= stop_group_push_pct`；`limited=false`（type none）時 `pct=None`、兩旗標皆 false。
- [ ] `Ctx.usage_pct` 由 `refresh_usage(..., force=false).pct` 提供（宿主組 `Ctx` 時呼叫）。
- [ ] 兩個宿主的 LINE `Status` 新增 `usage: UsageSnapshot` 與 `outbox: Vec<OutboxView>`（`{item_id, waited_secs, state, channel, note}`，來自 `outbox_all_open`）。**憑證仍不外傳。**
- [ ] 再加本月各聊天室花費彙總：`pub async fn usage_by_chat(pool, month_prefix: &str) -> Vec<ChatUsage { chat, name, reply, push, est_cost }>`（`line_usage` 彙總；`name` 取 `line_names`／`line_unknown` 可得者，否則編號末四碼），放進 `Status.top_chats`（取前 5 名）。
- [ ] **測試：** quota limited＋consumption → pct 與旗標；type none；快取 10 分鐘內不重打 API（假 API 計次）、`force` 重打；API 失敗沿用舊快取；`usage_by_chat` 彙總；`Status` 序列化不含任何憑證字串。
- [ ] **Commit** `feat(line): 本月用量快取與狀態（額度、等待中、花費最多的聊天室）`

### Task 9：前端（顯示與設定）

**Files:** Modify `src/ipc/intake.ts`（`IntakeLineStatus`、設定型別）、`src/components/IntakeView/index.tsx`（LINE 區塊約第 1540–1580 行附近）、`src/components/IntakeView/index.test.tsx`、`src/lib/i18n.ts`（zhTW 與 enRaw **兩處都補**）

- [ ] `IntakeLineStatus` 新增 `usage`、`outbox`、`top_chats` 型別；設定型別加 6 個新欄位（`line_push_after_secs`…）。
- [ ] LINE 區塊顯示：
  - **用量列**：`本月已用 N／上限 M（X%）`；`limited=false` 時只顯示已用；超過警告顯示黃色提示、超過群組停止門檻顯示說明「本月額度已達 X%，群組回覆改由人員處理」；取不到時顯示「暫時無法取得用量」。
  - **等待中徽章**：項目列表中，狀態為草稿且在 `outbox` 內的項目顯示「等待免費送達（已等 N 分）」；`needs_staff` 顯示「需人員處理：{note}」並提供「立即用 push 送出」按鈕（呼叫既有的寄出流程的覆寫參數——見下）。
  - **花費最多的聊天室**前 5 名（reply 次數／push 次數／估計扣幾則）。
  - **設定欄位**（數字輸入，與 `line_retention_days` 同一區塊與樣式）：等待多久才 push（秒→分鐘顯示）、群組 push 人數門檻、警告 %、群組停止 %、每聊天室每日上限；二期的「已收到＋按鈕」開關（先放著、`disabled` 並標註「第二期」，Task 13 啟用）。
- [ ] **「立即用 push 送出」**：後端新增 `line_delivery::force_push(ctx, item_id) -> Result<(), String>`（無視等待與群組門檻，但仍受 429 影響；成功後同 push 路徑：mark_sent、usage），並接到桌面 `intake_*` Tauri command 與 server API（沿用既有 `intake_send_reply` 的接線方式；若太複雜，可把這顆按鈕的後端放進 Task 7 的 `send_reply`：以 `item.error` 狀態為 `needs_staff` 時再次「寄出」＝強制 push，並在畫面標示預估扣幾則）。
- [ ] i18n：全部新字串 zh-TW／en 都補，**不得出現「用量傳給 LINE」之類**。
- [ ] **測試（Vitest）：** 用量列在 limited／none／取不到三種狀態；警告顏色與說明；等待中徽章；`needs_staff` 顯示 note 與按鈕；設定欄位修改後送出的設定含新值；語系漂移測試。
- [ ] `npx tsc -b`、`npx vitest run src/components/IntakeView src/ipc src/lib`、eslint 只檢查動過的檔案。
- [ ] **Commit** `feat(line): 畫面顯示用量、等待中的回覆與省費設定`

### Task 10：過濾不必要的回覆

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/line_source.rs`（路由前的小規則）、`line_delivery.rs`（每日上限已在 Task 5）

- [ ] `pub fn is_chitchat(text: &str) -> bool`：去空白與標點後，完全等於（不分大小寫）下列任一者視為不值得回：`謝謝`、`謝謝您`、`感謝`、`感恩`、`ok`、`okay`、`好的`、`好`、`收到`、`了解`、`知道了`、`👍`、`🙏`、`thanks`、`thx`、`thank you`；或只含 emoji／標點／空白。`GlobalConfig` 新增 `line_skip_chitchat: bool = true`。
- [ ] 在 `route`／`route_group` 判定要「開題」前（不影響前情記錄，群組訊息仍存進 `line_messages` 供前情使用）：若 `line_skip_chitchat` 且 `is_chitchat(text)`，回 `Ingested::Dropped("chitchat")`（私訊）或只記前情不開題（群組）。
- [ ] **測試：** 表驅動（含「謝謝你幫我看」不是閒聊、「OK 但是還是不能列印」不是閒聊）；設定關閉時不過濾；群組閒聊仍進前情。
- [ ] **Commit** `feat(line): 閒聊訊息不開題（可關閉）`

---

## 第二期（按鈕換新 token）

> **開工前提：先做實機驗證，結果決定按鈕形式。** 驗證項目：①群組裡帶 `template buttons` 的 reply 是否顯示且可點；②群組的 postback 事件有沒有 `userId`；③點擊後的 `replyToken` 是否可 reply 到該群組；④含按鈕的 reply 是否不計入 OA Manager 用量（用 `message/delivery/reply` 統計與 `quota/consumption` 差額核對）。把結果寫進 `docs/superpowers/specs/2026-12-02-line-cost-saving-design.md` 末尾「實機驗證結果」。若①不通過：只用 quick reply（群組有人發言會消失），或群組改用文字指令「查看回覆」觸發。

### Task 11：解析 postback 事件

**Files:** Modify `src-tauri/crates/aiterm-intake-core/src/line_source.rs`

- [ ] `Parsed` 新增 `pub postbacks: Vec<Postback>`；`pub struct Postback { pub chat: Option<String>, pub user_id: String /*可空*/, pub reply_token: String, pub data: String, pub ts: i64 }`。官方 postback 事件形狀：`{"type":"postback","timestamp":..,"source":{"type":"group","groupId":"C..","userId":"U.."},"replyToken":"..","postback":{"data":"p=<item_id>"}}`（`params` 可有可無）。群組事件沒有 `userId` 時 `user_id` 為空字串，不丟棄。
- [ ] **測試：** 一對一、群組（有／無 userId）、缺 `postback.data` 的事件被略過、`replyToken` 空的略過。既有 `parse_webhook` 測試必須仍綠；`parsed.messages.is_empty() && parsed.joined.is_empty()` 的提早 return 要把 `postbacks` 也算進去（`line_server::webhook`）。
- [ ] **Commit** `feat(line): 解析 postback 事件`

### Task 12：已收到訊息與按鈕

**Files:** Modify `line_delivery.rs`（`ack_message`、`ack_if_needed`）、`line_server.rs`（webhook 在開題後呼叫）

- [ ] `LineApi` 新增 `async fn reply_with_button(&self, token: &str, text: &str, button_label: &str, postback_data: &str) -> Result<(), ReplyError>`：送一則文字加 quick reply（`{"type":"text","text":..,"quickReply":{"items":[{"type":"action","action":{"type":"postback","label":"查看回覆","data":"p=<item_id>","displayText":"查看回覆"}}]}}`）。`label` 上限 20 字元、`data` 上限 300（官方）；超過要截斷或回 Err。若第二期實機驗證證明群組可用 template buttons，改為 `buttons` template（`altText` 必填）。
- [ ] `ack_if_needed(ctx, item_id, chat, reply_token)`：僅當 `policy.ack_with_button` 且該項目 `ack_sent=0`，在該題**入列成功後立即**用那則事件的 token 送出「已收到，處理完成後請點下方按鈕查看回覆」＋按鈕；成功後 outbox 先寫一筆 `waiting`？不——outbox 只在草稿要送時才建；用獨立的 `ack_sent` 旗標存在 `line_outbox`，所以要允許「先建 outbox（text 為空、state='pending_ack'）」或另開 `line_acks(item_id PRIMARY KEY, sent_at)` 表（**選後者，較單純**）。同一項目只送一次；失敗（token 無效）不重試。
- [ ] webhook：`route`／`route_group` 回 `Ingested::Queued(item_id)`（現有型別可取得新項目 id）時，用該事件的 `reply_token` 呼叫 `ack_if_needed`。這個 token 在此被用掉，**要先 `mark_token_used`**，避免被池重複取用。
- [ ] **測試：** 開關關閉不送；開啟時只送一次；token 失效不影響入列；群組與私訊都送；被用掉的 token 不會再被 `take_fresh_token` 取到。
- [ ] **Commit** `feat(line): 收到問題時免費 reply 已收到與【查看回覆】按鈕`

### Task 13：處理 postback（點按鈕取得答案）

**Files:** Modify `line_delivery.rs`（`on_postback`）、`line_server.rs`（`handle` 處理 `parsed.postbacks`）、前端啟用開關

- [ ] `on_postback(ctx, pb: &Postback) -> Result<bool, String>`：`data` 格式 `p=<item_id>`（驗證格式與長度，其他忽略）；以 `item_id` 找項目，**驗證 `pb.chat` 對應的 `sender` 等於該項目的 `sender`**（避免別的聊天室的人拿到答案）；找不到或不是 LINE 項目就忽略。
  - 該項目在 outbox 且 `state='waiting'`：用 `pb.reply_token` 送出答案（同合併／切段規則，≤5 個物件，超過則先送前 5 個並回「還有後續，請再點一次」＋按鈕），成功 → 同 Delivered 路徑（`mark_sent`、usage 記 `reply_button`）。
  - 項目仍在處理（還沒有草稿或草稿未確認）：用 token 回「還在處理中，完成後請再點一次」＋按鈕（免費）。
  - 項目已送出（done）：回「這題的回覆已送出」（免費，不附按鈕）。
  - 任何情況都**只用一次 token**。
- [ ] `handle`：先處理 `postbacks`，每個都 `put_token`？**不要**（它會被 `on_postback` 直接用掉）；只在 `on_postback` 沒用到 token 時才 `put_token` 進池。
- [ ] 前端：啟用 Task 9 預留的「已收到＋按鈕」開關。
- [ ] **測試（wiremock，LINE reply 端點）：** 答案已備好 → reply 帶答案文字；未備好 → reply「還在處理中」＋按鈕；別的聊天室的 postback 被忽略；超長答案分次；token 只用一次；既有流程不受影響。
- [ ] **Commit** `feat(line): 點按鈕用新 token 免費取得回覆`

### Task 14：全量驗證與實機驗證清單

- [ ] `cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`；已知與本功能無關的失敗：`aiterm-intake-server` 的 `schedule` 測試會隨執行日變紅）、`npm run test`、`npx tsc -b`、eslint 只看動過的檔案。
- [ ] 實機驗證（需使用者的 LINE 官方帳號，我無法代做）：
  1. 私訊：問一題，一分鐘內人員確認寄出 → 應為 reply；用 `GET /v2/bot/message/delivery/reply` 與 `/push` 統計核對。
  2. 群組：兩人對話，答案好時群組剛有人發言 → 應借用該 token reply；安靜時等 `push_after_secs` 後依人數政策 push 或標「需人員處理」。
  3. 用量：畫面顯示的「本月已用／上限」與 LINE OA Manager 一致；超過 80%／95% 的提示。
  4. 第二期：按鈕在群組顯示與點擊、postback 的 userId、點擊後 reply 是否免費。
  5. 確認任何 LINE 訊息內都沒有用量／額度字樣。
- [ ] 更新專案記憶與規格末尾的「實機驗證結果」。

---

## 自我檢查（對照規格）

- 送達階梯第 1、2 層 → Task 5、6；第 3 層（按鈕）→ Task 11–13；第 4 層（兜底 push 與政策）→ Task 5。
- 合併 → Task 5；過濾與每日上限 → Task 5、10。
- 用量與預算（quota／consumption、80%／95%、本機 usage、對帳）→ Task 8、9。
- 不在 LINE 訊息顯示用量 → Task 9 i18n 規範與 Task 14 檢查。
- 設定 → Task 3、9。錯誤處理（400 換來源、429、人數查不到保守處理、手動立即 push）→ Task 4、5、9。
- 測試與實機驗證清單 → 各 Task 與 Task 14。
- 簡化的兩點已在文件開頭說明。
