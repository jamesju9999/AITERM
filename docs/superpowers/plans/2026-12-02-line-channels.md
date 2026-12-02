# LINE 頻道（多個官方帳號）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 問題收集可以接多個 LINE 官方帳號（頻道）；每個專案選一個頻道，來自該頻道的問題進該專案，用該頻道的憑證回覆；舊設定（單一帳號）零遷移、行為與既有測試完全不變。

**Architecture:** 新增頻道清單（`line_channels.rs`）與專案欄位 `line_channel`；webhook 改為同一埠多路徑（`/line/webhook` = default、`/line/webhook/{id}`），依路徑找頻道、用該頻道的 secret 驗簽章、候選專案限縮為接這個頻道的專案；送達核心的資料表與用量加 `line_channel` 維度；桌面與 server 宿主依專案找頻道憑證；設定畫面加頻道管理。

**Tech Stack:** Rust（axum 0.8 路徑參數 `{channel}`、sqlx sqlite、wiremock）、React 19 + Vitest。**不新增 crate。**

**Spec:** `docs/superpowers/specs/2026-12-02-line-channels-design.md`（先讀）。建立在 `feat/line-cost-saving`（`line_delivery`、用量、postback 都在那裡）。

## 不變條件（每個 Task 都要守）

- **default 頻道＝現有行為**：沒有頻道清單、專案沒有 `line_channel` 時，所有既有測試**原樣通過**（不得為了讓測試過而改既有測試的斷言；只有「函式簽名多一個 `channel` 參數」這類機械性修改可以改測試呼叫處）。
- 憑證不經 IPC／API 回傳，只回「已設定／未設定」。
- 用量、額度資訊不進任何 LINE 訊息。
- 每個 Task 結束 `git status --short` 無輸出；commit 結尾附 attribution 兩行（見子代理指示）。

## 共用型別與命名（各 Task 必須一致）

```rust
// aiterm-intake-core/src/line_channels.rs
pub const DEFAULT_CHANNEL: &str = "default";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LineChannel { pub id: String, pub name: String, pub enabled: bool }

pub fn valid_id(id: &str) -> bool;                 // [a-z0-9][a-z0-9-]{0,31}；"default" 不可作為新增的 id
pub fn secret_id(channel: &str) -> String;         // default → line_server::LINE_SECRET_ID；其他 → format!("{LINE_SECRET_ID}:{channel}")
pub fn token_id(channel: &str) -> String;          // 同上，LINE_TOKEN_ID
pub fn webhook_path(channel: &str) -> String;      // default → "/line/webhook"；其他 → format!("/line/webhook/{channel}")
pub fn channel_of(cfg: &crate::config::Config) -> &str;  // cfg.line_channel 為空 → DEFAULT_CHANNEL
pub async fn list(pool: &SqlitePool) -> Vec<LineChannel>;  // default 永遠在第一個（沒存也補上：name "預設"、enabled true）
pub async fn save(pool: &SqlitePool, channels: &[LineChannel]) -> Result<(), String>;  // 驗 id 格式、不重複、default 只能改 name／enabled
pub async fn add(pool, id: &str, name: &str) -> Result<(), String>;
pub async fn rename(pool, id: &str, name: &str) -> Result<(), String>;
pub async fn set_enabled(pool, id: &str, enabled: bool) -> Result<(), String>;
/// 若有專案的 line_channel == id（且 id != default）→ Err 列出專案名稱；default 永遠拒絕。
pub async fn remove(pool, id: &str, projects_using: &[String]) -> Result<(), String>;
```

送達核心的資料表加 `line_channel`；所有 `line_store` 與 `line_delivery` 函式、`Ctx` 多一個 `channel: &str`（default 傳 `DEFAULT_CHANNEL`）。

---

### Task 1：頻道清單模組與專案欄位

**Files:** Create `src-tauri/crates/aiterm-intake-core/src/line_channels.rs`；Modify `lib.rs`（`pub mod line_channels;`）、`config.rs`（`Config.line_channel: String`，`#[serde(default)]`，預設空字串，**不**進 `GlobalConfig`、不進 `ops.rs` 的全域映射——它是每專案的欄位）

- [ ] 實作「共用型別與命名」的所有函式；清單存 `store::set_setting("line_channels", json)`（只存非 default 頻道＋default 的 name／enabled 覆寫；`list` 合併成完整清單）。`secret_id`／`token_id` 的 default 分支必須回傳**既有的常數**（`LINE_SECRET_ID`／`LINE_TOKEN_ID`）。
- [ ] 測試：`valid_id` 表（合法／空／大寫／過長／含 `/`、`:`、`..`、`default`）；`secret_id("default")==LINE_SECRET_ID`、`secret_id("a")=="line_channel_secret:a"`；`webhook_path`；`list` 在空設定時回只有 default；`add` 重複 id 拒絕、`add("default")` 拒絕；`save` 往返；`remove` 有專案使用時拒絕並含專案名稱、default 拒絕；`set_enabled`；`channel_of` 空字串 → default；舊的專案設定 JSON（沒有 `line_channel`）載入為 default。
- [ ] 突變：讓 `secret_id("default")` 回 `format!("{LINE_SECRET_ID}:default")`，確認「default 沿用舊憑證名」測試變紅再還原。
- [ ] `cargo test -p aiterm-intake-core line_channels config`、`cargo check -p app --tests -p aiterm-intake-server --tests`（`Config` 結構字面值若有明列欄位處要補）。
- [ ] **Commit** `feat(line): 頻道清單與專案的 line_channel 欄位`

### Task 2：送達核心加頻道維度

**Files:** Modify `line_store.rs`、`line_delivery.rs`、`line_server.rs`（呼叫處）；測試同檔

這是機械性但範圍大的重構：**所有既有行為在 `channel = "default"` 時完全不變**。

- [ ] `line_store::init`：`line_tokens`、`line_outbox`、`line_members`、`line_usage`、`line_acks` 各加 `line_channel TEXT NOT NULL DEFAULT 'default'`。新建的表直接包含；**已存在的舊表要遷移**：`line_tokens` 主鍵由 `(chat, token)` 變 `(line_channel, chat, token)`、`line_members` 主鍵 `(line_channel, chat)`、`line_usage` 主鍵 `(day, line_channel, chat, channel)`、`line_acks` 主鍵 `(line_channel, item_id)`（item_id 本身全域唯一，可維持單欄主鍵並只加欄位——由你判斷較簡單者，但要有測試證明）；用「建新表→複製→刪舊表→改名」（在交易內，遇到已有該欄位就跳過），**舊資料全部保留且屬於 `default`**。
- [ ] 所有 `line_store` 的 token／outbox／members／usage／acks 函式多收 `channel: &str`（查詢與寫入都帶 `line_channel`）；`outbox_*` 以 `item_id` 為鍵的可不帶 channel，但 `outbox_waiting`／`outbox_waiting_for_chat`／`take_fresh_token`／`put_token`／`member_count_*`／`usage_*`／`ack_*` 要帶。`outbox_all_open` 可回所有頻道（`OutboxRow` 加 `line_channel` 欄位並序列化）。
- [ ] `line_delivery`：`Ctx` 加 `channel: &'a str`；所有函式用它；`refresh_usage` 的快取鍵＝`line_usage_cache`（default）或 `line_usage_cache:{channel}`（其他）；`usage_by_chat`、`delivery_status` 加 `channel` 參數（或回所有頻道的彙總——見 Task 7 需要「每頻道一份」，所以提供 `delivery_status_for(channel)`）。
- [ ] `line_server.rs`、兩個宿主與所有測試的呼叫處補 `channel`（一律傳 `DEFAULT_CHANNEL` 以維持現狀）。
- [ ] **新測試：** ① 舊版資料庫（用 SQL 建立舊結構並插入資料）執行 `init` 後資料保留且 `line_channel='default'`；② 兩個頻道有同一個 `chat` 與各自的 token：`take_fresh_token(channel A)` 取不到 B 的 token（這是設計理由中的關鍵情境）；③ `usage_add` 兩個頻道分開累加；④ 兩個頻道的用量快取互不影響；⑤ `outbox_waiting_for_chat` 只回該頻道的。
- [ ] 突變：讓 `take_fresh_token` 忽略 `line_channel`，確認②變紅再還原。
- [ ] `cargo test -p aiterm-intake-core`、`cargo test -p aiterm-intake-server --test line --test api`、`cargo test -p app --lib intake` 全綠（既有測試原樣通過）。
- [ ] **Commit** `refactor(line): 送達核心與資料表加入頻道維度（default 行為不變）`

### Task 3：webhook 多頻道

**Files:** Modify `aiterm-intake-core/src/line_server.rs`（`LineState`、`router`、`webhook`、`handle`）

- [ ] 新增 `pub struct ChannelRuntime { pub id: String, pub secret: String, pub token: Option<String>, pub api: Arc<dyn LineApi> }`；`LineState` 改為持有 `channels: HashMap<String, ChannelRuntime>`（取代單一 `secret`／`token`／`api`），其餘欄位（`pool`、`attach_root`、`api_base`、`candidates`、`on_change`）不變。
- [ ] `router`：`.route(WEBHOOK_PATH, post(webhook_default))`（舊路徑＝default）與 `.route("/line/webhook/{channel}", post(webhook_named))`（axum 0.8 的路徑參數語法 `{channel}`）；兩者呼叫同一個內部 `webhook(channel_id, st, headers, body)`。路徑中的頻道 id 先 `valid_id` 驗證（不合法 → 404）。頻道不存在或未啟用 → 404（不洩漏差別）。`GET` 仍回 405（既有測試）。
- [ ] `webhook`：用**該頻道的 secret** 驗簽章（驗不過／缺 header／沒設 secret → 401，不讀 body）；解析後以 `candidates` 過濾成 `line_channels::channel_of(&c.cfg) == channel_id` 的專案再路由（`handle` 多收 `channel: &ChannelRuntime`）；記 token、`flush_chat`、`ack_if_needed`、`on_postback` 都用該頻道的 `Ctx`（`channel`、`api`）。
- [ ] 啟動端的組裝由 Task 5／6 處理；本 Task 的測試在 core 內自組 `LineState`（沿用 `app_with` 測試輔助，補多頻道版本）。
- [ ] **測試（wiremock 當 LINE）：** default 路徑行為與既有測試一致（既有測試原樣通過）；`/line/webhook/acme` 用 acme 的 secret 驗簽成功、用 default 的 secret 簽名 → 401；未知／停用頻道 → 404；不合法 id（大寫、`..`）→ 404；兩個頻道各接不同專案：A 頻道的事件只進專案 A、B 頻道的只進 B，即使同一個 userId 同時在兩個專案白名單也**不**觸發 `ambiguous_project`；兩個專案接同一頻道且白名單重疊 → 仍 `ambiguous_project`；頻道 A 的 token 池／outbox 不會被頻道 B 的事件沖刷；回覆時用該頻道的 api（wiremock 分別收到各自的 `Authorization: Bearer`）。
- [ ] 突變：讓候選專案不過濾頻道，確認「A 事件只進 A」測試變紅再還原。
- [ ] **Commit** `feat(line): webhook 同埠多路徑，依頻道驗簽章與限縮候選專案`

### Task 4：頻道憑證的存取與狀態（核心）

**Files:** Modify `aiterm-intake-core`（`line_server.rs` 或新小模組：`ChannelStatus`）

- [ ] `pub struct ChannelStatus { id, name, enabled, has_secret, has_token, path: String, listening: bool, usage: UsageSnapshot, outbox: Vec<OutboxView>, top_chats: Vec<ChatUsage>, projects: Vec<String> /*接這個頻道的專案名稱*/ }`（`serde::Serialize`）；`pub async fn channel_statuses(pool, secrets_lookup: &dyn Fn(&str)->bool, listening: bool, ...) -> Vec<ChannelStatus>`（用量走 `refresh_usage` 的快取；沒有 token 的頻道 `usage` 為預設值）。
- [ ] `pub async fn test_credentials(api_base: &str, token: &str) -> Result<(), String>`：`GET {base}/v2/bot/message/quota`，200 → Ok，401 → `Err("token 無效")`，其他 → `Err("HTTP …")`（**不**回傳 token）。
- [ ] 測試：`channel_statuses` 含 default 與自訂頻道、`projects` 正確、序列化不含任何憑證；`test_credentials` 200／401／500。
- [ ] **Commit** `feat(line): 頻道狀態與憑證測試`

### Task 5：桌面宿主

**Files:** Modify `src-tauri/src/intake/line_server.rs`（`restart`、`status`）、`runtime.rs`（`line_send`／`line_tick`）、`commands.rs`（憑證命令）、`remote.rs`（連到 server 時的對應呼叫）、`mod.rs`／`lib.rs`（註冊新命令）

- [ ] `restart`：讀 `line_channels::list` 中**啟用**且已設 secret 的頻道，組成 `HashMap<String, ChannelRuntime>`（每頻道 `api_for(API_BASE, token)`），啟動一個 axum 伺服器（沿用 `line_port`）；至少一個專案啟用 LINE 才開（同現有條件，但要求該專案接的頻道存在且已設憑證）。
- [ ] 送出（`line_send`）：由項目的 `project_id` 取專案設定 → `channel_of(&cfg)` → 該頻道的 token（`secret_of(app, token_id(channel))`）；沒有 token 回與現在一致的錯誤文字。`Ctx.channel` 帶該頻道。`line_tick`：迭代所有頻道的 outbox（`outbox_waiting` 依頻道分組），各自用自己的 api。
- [ ] 命令（沿用 `intake_line_set_credentials` 的風格，加 `channel: String` 參數，空字串＝default 以維持前端舊呼叫相容；`remote` 模式走 server API）：`intake_line_channels`（回 `Vec<ChannelStatus>`）、`intake_line_channel_add(id, name)`、`intake_line_channel_rename`、`intake_line_channel_set_enabled`、`intake_line_channel_remove`、`intake_line_set_credentials(channel, secret, token)`、`intake_line_clear_credentials(channel)`、`intake_line_test_credentials(channel)`。刪除時用現有專案列表算出 `projects_using` 傳給 `line_channels::remove`。每個改動後 `restart(&app)`。
- [ ] **測試：** 沿用桌面的 pool 版測試風格（`line_send`／`line_tick` 以 pool＋wiremock）：兩個頻道各接一個專案，各自送出時 wiremock 收到對應 token 的請求；default 頻道行為不變；憑證命令的純邏輯部分（以頻道 id 組 secret 名稱）有單元測試；`status` 序列化不含憑證。`cargo test -p app --lib intake` 全綠。
- [ ] **Commit** `feat(line): 桌面版依專案選擇頻道收發，並提供頻道管理命令`

### Task 6：server 宿主

**Files:** Modify `aiterm-intake-server/src/channels.rs`（`start_line`、`line_tick`）、`reply.rs`、`routes_data.rs`（`SETTABLE_SECRETS`、狀態、新增頻道管理路由）、`cli.rs`、`state.rs` 視需要；`src-tauri/crates/aiterm-intake-client`（若 client 有 LINE API 包裝）與桌面 `remote.rs`

- [ ] 與 Task 5 對應：`start_line` 組多頻道 `LineState`；`reply::send` 與 `line_tick` 依項目的專案找頻道憑證；`SETTABLE_SECRETS` 改為「`line_channel_secret`、`line_channel_access_token` 以及 `…:<valid channel id>`」的驗證函式（已存在的固定清單測試要同步，且**拒絕不合法的 id 與不存在的頻道**）。
- [ ] server API 新增（沿用既有路由與授權風格，需 admin 權限）：`GET /v1/line/channels`（`Vec<ChannelStatus>`）、`POST /v1/line/channels`（add）、`PATCH /v1/line/channels/{id}`（改名／啟停）、`DELETE /v1/line/channels/{id}`（檢查使用中）、`POST /v1/line/channels/{id}/test`。憑證沿用 `PUT/DELETE /v1/secrets/{id}`。`/v1/status` 的 LINE 區塊保留舊欄位（default）以相容舊桌面版，並新增 `line_channels`。
- [ ] CLI（`cli.rs`）的 LINE 摘要列出每個頻道「已設定／未設定」。
- [ ] 桌面 `remote.rs` 與 `aiterm-intake-client`：對應的呼叫（Task 5 的命令在 remote 模式走這些）。
- [ ] **測試（`crates/aiterm-intake-server/tests/line.rs`／`api.rs`）：** 兩頻道端到端（各自 webhook 路徑、各自 secret、各自專案、回覆用各自 token）；管理 API 的授權（非 admin 403）；刪除使用中的頻道被拒；`/v1/status` 不含憑證；`SETTABLE_SECRETS` 驗證（合法頻道 id 的憑證可設、不合法拒絕）；**既有 LINE 測試原樣通過**。
- [ ] `cargo test -p aiterm-intake-server --no-fail-fast`、`cargo test -p app --lib intake`。
- [ ] **Commit** `feat(line): server 版多頻道（webhook、憑證、管理 API、狀態）`

### Task 7：前端（頻道管理與專案選擇）

**Files:** Modify `src/ipc/intake.ts`、`src/components/IntakeView/index.tsx`（LINE 區塊與專案設定）、`index.test.tsx`、`src/lib/i18n.ts`（zhTW 與 enRaw 兩處）

- [ ] IPC：`IntakeLineChannel`（對應 `ChannelStatus`）、`intakeLineChannels()`、`intakeLineChannelAdd/Rename/SetEnabled/Remove`、`intakeLineSetCredentials(channel, secret, token)`、`intakeLineClearCredentials(channel)`、`intakeLineTestCredentials(channel)`；`Config` 型別加 `line_channel: string`。既有只傳 `(secret, token)` 的呼叫與測試補 `channel: ""`（default）。
- [ ] LINE 區塊新增「頻道」清單：每個頻道卡片顯示名稱、啟用開關、**webhook 路徑（完整路徑加複製鈕；公開網址由使用者自己的通道決定，所以只顯示路徑並說明「填到 LINE 後台時前面加上你的公開網址」）**、secret／token 欄位（已儲存只顯示「已儲存」）、「測試憑證」按鈕（結果顯示 OK／錯誤文字）、該頻道的本月用量（沿用現有用量列元件，每頻道一份）、花費前 5 名、接這個頻道的專案名稱；新增／改名／刪除（刪除用 `confirm`，後端拒絕時顯示專案名稱）。default 頻道不可刪除。
- [ ] 專案設定：「接哪個 LINE 頻道」下拉（選項＝所有啟用頻道，預設 default）。
- [ ] 現有的單一用量列與等待中徽章改為依項目所屬頻道顯示（徽章資料來自每個頻道的 `outbox`）。
- [ ] i18n 兩處補齊；**字串不得暗示把用量傳到 LINE**。
- [ ] 測試：頻道清單渲染、新增／刪除（含被拒）、webhook 路徑與複製、測試憑證成功／失敗、專案頻道下拉、每頻道用量、credentials 呼叫帶 `channel`、語系漂移。先紅後綠；突變：讓測試憑證按鈕永遠顯示成功，確認「失敗顯示」測試變紅再還原。
- [ ] `npx tsc -b`、`npx vitest run src/components/IntakeView src/ipc src/lib`、eslint 只看動過的檔案。
- [ ] **Commit** `feat(line): 設定畫面管理多個 LINE 頻道，專案可選擇接哪個頻道`

### Task 8：全量驗證與文件

- [ ] `cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`）、`npm run test`、`npx tsc -b`。
- [ ] 規格末尾加「實作紀錄與實機驗證清單」：①兩個官方帳號各填 webhook 路徑，LINE 後台 Verify 都回 200；②各自傳訊息進對應專案、回覆用對應帳號；③同一人同時加兩個帳號時 token 池不混用；④刪除使用中頻道被拒；⑤舊的單一帳號安裝升級後不用任何操作、行為不變。
- [ ] 更新專案記憶。

---

## 自我檢查（對照規格）

頻道清單與 default 相容 → Task 1；專案選頻道與限縮候選 → Task 1、3；webhook 多路徑與每頻道驗簽 → Task 3；資料表頻道維度與遷移 → Task 2；每頻道用量與狀態 → Task 2、4；桌面與 server 宿主 → Task 5、6；設定畫面 → Task 7；憑證測試 → Task 4、7；刪除使用中拒絕 → Task 1、5、6、7；安全與相容性 → 各 Task 的不變條件與測試。
