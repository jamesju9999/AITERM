# Teams 多 Bot（每個專案接自己的 Bot）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 每個專案可接自己的 Teams Bot；入站依 JWT audience 分 Bot、出站用該專案 Bot 的憑證；舊設定零遷移；桌面與 server 對等。

**Architecture:** 新核心模組 `teams_bots`（Bot 清單，比照 `line_channels`）；`default` Bot 沿用 `GlobalConfig.teams_app_id/teams_tenant_id` 與祕密庫 `teams_bot_secret`。入站先不驗簽解 `aud` 選 Bot，再用該 Bot 的 App ID 完整驗證，Bot id 隨 `TeamsInbound.bot` 進路由；路由、未知寄件者、補收暫存、回覆、附件下載、測試連線全部帶 Bot id。

**Tech Stack:** Rust（sqlx/sqlite、axum、tokio）、Tauri 2、React 19 + Vitest。規格：`docs/superpowers/specs/2026-12-09-teams-bots-design.md`。

**提交方式：** 每個任務各自 commit；不 push、不打 tag（使用者另行決定）。commit 訊息繁體中文、結尾加 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。只 `git add` 明確路徑。

**通用規則（每個任務都要遵守）**
- 先寫會失敗的測試並**實際執行確認紅燈**，再實作；每條新規則至少一次突變確認測試會紅。
- 既有測試必須原樣語意通過（只允許機械地補上 `"default"` 參數）。
- 驗證：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`，不可只看最後一行）；前端 `npm run test`、`npx tsc -b`、`npx eslint <改動檔>`。
- 本機有 `src-tauri/binaries/`（uv 等）已備；若缺，先跑 `scripts/setup-uv-mac.sh`。
- 桌面與 server 都要接線，沒有刻意差異。

**檔案結構**

| 檔案 | 動作 | 責任 |
|---|---|---|
| `crates/aiterm-intake-core/src/teams_bots.rs` | 新增 | Bot 清單、id 驗證、憑證鍵名、解析出已啟用 Bot、增刪改查與使用中檢查 |
| `crates/aiterm-intake-core/src/config.rs` | 改 | `Config.teams_bot` ＋ `bot_of` |
| `crates/aiterm-intake-core/src/teams_inbound.rs` | 改 | audience 選 Bot、依 Bot 驗證、去重鍵帶 Bot |
| `crates/aiterm-intake-core/src/teams_source.rs` | 改 | `TeamsInbound.bot` |
| `crates/aiterm-intake-core/src/teams_store.rs` | 改 | `teams_unknown` 加 `bot` 並遷移 |
| `crates/aiterm-intake-core/src/teams_server.rs` | 改 | 路由按 Bot、`wanted`、出站 `api_for_bot`、憑證／狀態按 Bot |
| `crates/aiterm-intake-core/src/held.rs` | 改 | Teams 暫存的 `channel` 存 Bot id；補開只補同 Bot |
| `crates/aiterm-intake-server/src/{channels,routes_teams,reply,state,routes}.rs` | 改 | 監聽、管理 API、回覆 |
| `crates/aiterm-intake-client/src/api.rs` | 改 | Bot 相關方法（含 `too_old`） |
| `src/intake/{teams.rs,commands.rs,line_server.rs,runtime.rs}`、`src/lib.rs` | 改 | 桌面命令與監聽 |
| `src/ipc/intake.ts`、`components/IntakeView/{TeamsBotCard.tsx,index.tsx,index.css}`、`src/lib/i18n.ts` | 改 | 畫面 |
| `CHANGELOG.md`、`CHANGELOG-intake-server.md` | 改 | 更新說明 |

---

### Task 1: 核心 `teams_bots` ＋ `Config.teams_bot`

**Files:** Create `crates/aiterm-intake-core/src/teams_bots.rs`；Modify `lib.rs`（`pub mod teams_bots;`）、`config.rs`。

介面（照此命名，後續任務依賴）：

```rust
pub const DEFAULT_BOT: &str = "default";
pub const MAX_BOTS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsBot { pub id: String, pub name: String, pub enabled: bool, pub app_id: String, pub tenant_id: String }

pub fn valid_id(id: &str) -> bool;                 // [a-z0-9][a-z0-9-]{0,31}，default 保留
pub fn secret_id(bot: &str) -> String;             // default → "teams_bot_secret"；其他 → "teams_bot_secret:<id>"
pub fn bot_of(cfg: &Config) -> &str;               // 空字串 → DEFAULT_BOT
pub async fn list(pool: &SqlitePool) -> Vec<TeamsBot>;      // default 永遠第一個，App ID/租戶取自 GlobalConfig；其餘取自設定鍵 teams_bots
pub async fn get(pool: &SqlitePool, id: &str) -> Option<TeamsBot>;
pub async fn add(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String>;      // 上限 MAX_BOTS、id 格式、重複
pub async fn rename(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String>;
pub async fn set_enabled(pool: &SqlitePool, id: &str, on: bool) -> Result<(), String>;
pub async fn remove(pool: &SqlitePool, id: &str, using_projects: &[String]) -> Result<(), String>; // default 不可刪；使用中拒絕並列出專案名
/// 存憑證：default → 寫 GlobalConfig（沿用 teams_server::set_credentials 的驗證）；其他 → 寫清單內的 app_id/tenant_id。
/// 任一 Bot 的 App ID 與別的 Bot 重複 → Err（訊息指出重複的 Bot 名稱）。secret 空字串＝不變。
pub async fn set_credentials(pool: &SqlitePool, secrets: &dyn Secrets, bot: &str, c: &Credentials) -> Result<(), String>;
pub async fn clear_credentials(pool: &SqlitePool, secrets: &dyn Secrets, bot: &str) -> Result<(), String>;
/// 已啟用且有 App ID 的 Bot（入站要比對 aud 的集合）。
pub async fn active(pool: &SqlitePool) -> Vec<TeamsBot>;
pub fn secret_of(secrets: &dyn Secrets, bot: &str) -> Option<String>;
```

- [ ] **Step 1: 寫失敗測試**（`teams_bots.rs` 的 `#[cfg(test)]`，記憶體 SQLite＋`MemSecrets`）。測試名稱與斷言：
  - `default_always_exists_and_reads_the_legacy_global_credentials`：GlobalConfig 填 app/tenant 後 `list` 第一個是 default 且帶這些值；沒存清單也有 default。
  - `ids_follow_the_format_and_default_is_reserved`：`valid_id` 對 `a`、`bot-2` 為真；`default`、``、`-a`、`A`、33 字元為假。
  - `add_rename_disable_and_limit`：加到 10 個後第 11 個 Err；重複 id Err；rename/set_enabled 後 `list` 反映。
  - `removing_a_bot_in_use_is_refused_and_names_the_projects`：`remove(.., &["銷售".into()])` Err 且訊息含「銷售」；default 永遠 Err；未使用的刪得掉。
  - `credentials_per_bot_go_to_the_right_place`：default 寫 `teams_bot_secret` 與 GlobalConfig；`b2` 寫 `teams_bot_secret:b2` 與清單；`secret_of` 各取各的；secret 不出現在任何設定 JSON。
  - `an_app_id_cannot_be_used_by_two_bots`：b2 填 default 的 App ID → Err 且含 default 的名稱；大小寫不同也算重複。
  - `clear_credentials_removes_that_bots_secret_only`。
  - `active_lists_only_enabled_bots_with_an_app_id`。
  - `config_bot_of_defaults_to_default`（在 `config.rs` 測試：`Config::default().teams_bot == ""`、舊 JSON 沒有此欄位可反序列化、`bot_of`）。
- [ ] **Step 2: 執行確認紅燈** `cd src-tauri && cargo test -p aiterm-intake-core teams_bots`（編譯失敗或測試失敗皆視為紅，需貼出）。
- [ ] **Step 3: 實作**。清單存 `store::set_setting(pool, "teams_bots", json)`，只存非 default 的 Bot；`list` 以 `GlobalConfig` 補 default（名稱預設「預設」、`enabled` 預設真，default 的 enabled 另存於 `teams_bots` 中一筆 `{id:"default",enabled:false}` 才為停用）。`config.rs` 加 `#[serde(default)] pub teams_bot: String`（放在 `teams_enabled` 旁），`Config::default()` 補空字串；`ops.rs`／設定儲存路徑若有逐欄位白名單，補上這個欄位並加測試。
- [ ] **Step 4: 跑測試轉綠**，並做突變：把 App ID 重複檢查註解掉，確認 `an_app_id_cannot_be_used_by_two_bots` 變紅，再還原。
- [ ] **Step 5: Commit** `feat(intake): Teams Bot 清單（default 沿用舊憑證）與專案選 Bot 的欄位`

---

### Task 2: 入站依 audience 分 Bot

**Files:** Modify `teams_inbound.rs`、`teams_source.rs`（`TeamsInbound` 加 `#[serde(default)] pub bot: String`，`parse_activity` 之後由呼叫端設定）、`teams_auth.rs`（只新增 `peek_audience`）。

介面：

```rust
// teams_auth.rs
/// 不驗簽地讀 JWT payload 的 aud（字串或陣列）。只用來挑 Bot，絕不當作驗證結果。壞格式回空 Vec。
pub fn peek_audience(auth_header: Option<&str>) -> Vec<String>;

// teams_inbound.rs
pub struct BotSettings { pub bot: String, pub app_id: String, pub tenant_id: String }   // 來自 teams_bots::active
/// 取代 handle_inbound 的宿主入口：依 aud 找 Bot → 用該 Bot 的 App ID 驗證 → 租戶（允許清單空時只允許該 Bot 的租戶）→ 去重（鍵：default 為 "<conv>|<id>"，其他為 "<bot>|<conv>|<id>"）→ 解析並把 m.bot 設為 Bot id。
pub async fn handle_inbound_multi(pool: &SqlitePool, auth_header: Option<&str>, body: &[u8], bots: &[BotSettings], allowed_tenants: &[String], issuers: &[String], keys: &dyn KeySource, now: i64) -> Result<InboundOutcome, Rejection>;
```

`handle_inbound`（單 Bot 舊簽章）保留為薄包裝（等同 `bots=[default]`），既有測試原樣通過。找不到對應 Bot → `Rejection::Unauthorized(AuthError::BadAudience(..))`（與現在 audience 不符同為 401）；`bots` 為空 → `NotConfigured`。

- [ ] **Step 1: 寫失敗測試**（`teams_inbound.rs`，沿用 `testkit::{jwk, sign, KEY_A, KEY_B}`）：
  - `two_bots_each_get_their_own_messages`：A（`app-a`）與 B（`app-b`）各用自己的 aud 簽的 token 打同一份請求，`Accepted(m).bot` 分別為 `default`／`b2`，且 `m` 的 `parse_activity` 用對應的 App ID（recipient 為 `28:app-b` 時 mention 才算在叫 Bot）。
  - `an_audience_that_is_no_bot_is_401_and_does_not_reveal_the_bots`：`aud=app-x` → 401；錯誤訊息不含 `app-a`、`app-b`。
  - `the_audience_picks_the_bot_but_the_signature_must_still_verify`：aud 是 `app-b` 但用 KEY_B 簽而金鑰集只有 KEY_A → 401（證明 `peek_audience` 不是驗證）。
  - `a_disabled_or_unconfigured_bot_gets_401`：`bots` 不含它。
  - `tenant_rules_follow_each_bot`：允許清單空時，Bot A 只收租戶 tid-a、Bot B 只收 tid-b；A 的 token 帶 tid-b 的活動 → 403。
  - `the_same_activity_id_in_two_bots_is_not_a_duplicate`，以及 default 的去重鍵格式與舊版相同（舊資料庫的 `teams_seen` 仍擋得住重送）。
  - `peek_audience_reads_string_and_array_and_ignores_garbage`（`teams_auth.rs`）。
- [ ] **Step 2: 執行確認紅燈。**
- [ ] **Step 3: 實作。** `peek_audience`：去掉 `Bearer `、切三段、base64url 解第二段、取 `aud`。`handle_inbound_multi` 先 `bots` 比對 aud（不分大小寫）取第一個命中的 Bot，再呼叫既有 `teams_auth::verify`（`AuthSettings::new(&bot.app_id, issuers)`）。其餘流程重用既有程式。
- [ ] **Step 4: 轉綠＋突變**（把「用 Bot 的 App ID 驗證」改成「略過驗證」，確認第三個測試變紅，再還原）。
- [ ] **Step 5: Commit** `feat(intake): Teams 入站依 audience 分 Bot，各自用自己的 App ID 驗證`

---

### Task 3: 路由、未知寄件者、補收暫存按 Bot

**Files:** Modify `teams_server.rs`（`route_with_files`、`sender_allowed`、`fetch_attachments`、`wanted`）、`teams_store.rs`、`held.rs`、`sender_io.rs`／`line_store`／`teams_store::forget_unknown` 的呼叫端測試。

行為：
- `route_with_files` 候選專案＝`teams_enabled` 且 `teams_bots::bot_of(&cfg) == m.bot`（`m.bot` 空視為 default）。其後白名單比對、歧義處理不變。`ambiguous_project` 的丟棄統計維持（Task 5 再顯示）。
- `teams_unknown`：加欄位 `bot TEXT NOT NULL DEFAULT 'default'`，主鍵 `(bot, address)`。遷移：偵測舊表（`PRAGMA table_info` 沒有 `bot`）→ 建新表、複製（bot='default'）、換名；冪等。`note_unknown(pool, bot, address, name, text, now)`、`list_unknown(pool)`（結果含 `bot`）、`forget_unknown(pool, bot, address)`（同時清該 Bot 該位址的暫存）、`unknown_name(pool, bot, address)`。
- 暫存：`Held.channel` 對 Teams 存 Bot id；舊資料空字串視為 default（讀取時正規化，不改舊資料列）。`held::release` 的 Teams 分支把 `TeamsInbound.bot` 設為 `h.channel`（空→default）；專案接的 Bot 與暫存不同 → `route_with_files` 回 `not_for_us`，暫存保留。`held::count_for/counts/clear` 對 Teams 加 `(channel, address)` 維度：新增 `counts_by_bot(pool) -> Vec<(String /*channel*/, String /*address*/, i64)>`（設定頁分組顯示用）；`clear(pool, address)` 保持不變（整個位址）並新增 `clear_for(pool, channel, address)`。
- `wanted(g, configs)` 改為 `wanted(bots: &[TeamsBot], configs: &[&Config])`：存在 `b` ∈ `bots`（啟用、App ID 非空）且某專案 `teams_enabled && bot_of==b.id`。

- [ ] **Step 1: 失敗測試**（`teams_server.rs`／`teams_store.rs`／`held.rs`）：
  - `the_same_person_in_two_projects_on_two_bots_goes_to_each_projects_own_bot`（核心用例）：P1（bot=default）、P2（bot=b2）白名單都有 `teams:aad`；`m.bot=default` → 開在 P1；`m.bot=b2` → 開在 P2；兩者都不是 `ambiguous_project`。
  - `two_projects_on_the_same_bot_with_the_same_person_are_still_ambiguous`。
  - `a_bot_with_no_project_drops_as_not_for_us_and_notes_nothing`。
  - `unknown_senders_are_kept_per_bot`：同一人在 default、b2 各一筆；`forget_unknown(b2, addr)` 只刪 b2 那筆與其暫存。
  - `the_old_unknown_table_migrates_keeping_rows_under_default`：用舊 DDL 建表塞兩筆，跑 `init`，兩筆在、`bot='default'`；再跑一次 init 不壞。
  - `released_held_messages_only_open_for_the_same_bot`（`held.rs`）：暫存 channel=b2；把人加進接 default 的專案並 `release` → 暫存保留、0 開；加進接 b2 的專案 → 開成項目、暫存刪除。
  - `an_empty_channel_in_old_held_rows_means_default`。
  - `wanted_needs_an_enabled_bot_with_an_app_id_and_a_project_on_it`。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作**（機械更新所有呼叫端與既有測試補 `"default"`）。 [ ] **Step 4: 轉綠＋突變**（拿掉候選的 Bot 過濾，確認第一個測試紅）。
- [ ] **Step 5: Commit** `feat(intake): Teams 路由、未知寄件者與補收暫存按 Bot 分開`

---

### Task 4: 出站按專案的 Bot

**Files:** Modify `teams_server.rs`、`teams_api.rs`（只在需要時）、`crates/aiterm-intake-server/src/reply.rs`、`src/intake/teams.rs`（桌面回覆與測試連線）。

介面：

```rust
// teams_server.rs
/// 以 Bot 的 App ID／租戶與其 secret 組出 API；缺任一項 → NoCredentialsApi（錯誤訊息仍是「尚未設定…」）。
pub fn api_for_bot(bot: &teams_bots::TeamsBot, secret: Option<&str>, login_base: &str) -> Arc<dyn TeamsApi>;
/// 依項目所屬專案接的 Bot 找憑證。專案找不到或 Bot 不存在／停用 → Err("這個專案接的 Teams Bot 已不存在或已停用")。
pub async fn bot_for_item(pool: &SqlitePool, item_id: &str) -> Result<teams_bots::TeamsBot, String>;
```

`TeamsState.api` 閉包改為接 Bot id：`Box<dyn Fn(String) -> ApiFuture + Send + Sync>`；`fetch_attachments` 用 `m.bot`。`api_for(g, …)` 保留給舊呼叫端（等同 default）。

- [ ] **Step 1: 失敗測試**：
  - `the_reply_uses_the_credentials_of_the_projects_bot`：兩個 Bot 各有不同 App ID／secret，用假登入端點（沿用 `with_login_base` 的測試手法）記錄取 token 時送的 `client_id`；P1 的項目回覆用 default 的 `client_id`，P2 的用 b2 的；token 快取互不混用。
  - `a_bot_without_credentials_gives_the_not_configured_message`。
  - `a_project_switched_to_a_missing_bot_fails_with_a_readable_reason`。
  - `attachments_are_downloaded_with_the_inbound_bots_token`。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作**，並更新 server `reply.rs`、桌面回覆路徑、桌面 `intake/teams.rs` 的 `test_credentials`（帶 bot 參數，`Option<String>`）。 [ ] **Step 4: 轉綠＋突變**（回覆一律用 default 憑證 → 第一個測試紅）。
- [ ] **Step 5: Commit** `feat(intake): Teams 回覆、附件與測試連線改用專案接的 Bot 的憑證`

---

### Task 5: Server 接線（監聽、管理 API、稽核、client）

**Files:** Modify `crates/aiterm-intake-server/src/{channels.rs,routes_teams.rs,routes_data.rs(若專案設定驗證在此),state.rs}`、`crates/aiterm-intake-client/src/api.rs`；測試 `crates/aiterm-intake-server/tests/teams.rs`、`api.rs` 單元測試。

行為：
- `channels::reload`：`teams_wanted = teams_server::wanted(&teams_bots::list…, &configs)`；`TeamsState` 帶 Bot 集合的載入閉包，webhook 每次請求重新載入 `teams_bots::active` 與全域租戶／issuer，改了設定不必重啟；入站改呼叫 `handle_inbound_multi`。
- 管理 API（全部沿用既有授權；寫入限 `Admin`；回應不含 secret；寫入後 `channels::reload` ＋ `st.events.changed()` ＋ `audit::record`）：
  - `GET /v1/teams/bots` → `[{id,name,enabled,app_id,tenant_id,has_secret,configured,endpoint_url,listening,…統計}]`
  - `POST /v1/teams/bots` `{id,name}`；`PATCH /v1/teams/bots/{id}` `{name?,enabled?}`；`DELETE /v1/teams/bots/{id}`（使用中 400 並列專案名；`default` 400）
  - `PUT|DELETE /v1/teams/bots/{id}/credentials`、`POST /v1/teams/bots/{id}/test`、`GET|POST /v1/teams/bots/{id}/manifest`
  - 舊的 `/v1/teams/status|credentials|test|manifest` 保留，等同 `default`。
  - `GET /v1/teams/unknown` 的每筆多 `bot`；`DELETE /v1/teams/unknown/{address}?bot=`（沒帶＝default）。
  - 狀態新增 `ambiguous_dropped`（`ambiguous_project` 的累計丟棄數，讀既有丟棄統計）。
  - 專案設定儲存時驗證 `teams_bot` 指向存在的 Bot（空字串合法）；不存在 → 400。
- `Api`（client）：`teams_bots/_add/_rename_enable/_remove/_set_credentials/_clear_credentials/_test/_manifest`，全部包 `too_old`；`teams_unknown` 帶 `bot`。

- [ ] **Step 1: 失敗測試**（`tests/teams.rs`，沿用既有的 Fixture 與假金鑰）：
  - `two_bots_on_one_port_each_reach_their_own_project`（端到端）：建兩個專案、兩個 Bot、各自白名單同一個 AAD；用兩組簽章各打 `/teams/messages`，各自專案各出現 1 個項目。
  - `bots_api_requires_admin_for_writes_and_never_returns_secrets`。
  - `deleting_a_bot_in_use_is_refused_with_project_names`、`default_cannot_be_deleted`。
  - `saving_credentials_reloads_the_listener_without_restart`（先 404 → 存憑證並專案選 Bot 後 401/200）。
  - `the_legacy_credentials_endpoints_still_work_as_default`。
  - `a_project_pointing_at_a_missing_bot_is_rejected`。
  - `status_reports_ambiguous_drops`。
  - client：`api.rs` 單元測試比照 `too_old` 既有測試（舊 server 404 → 升級提示）。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（寫入端點移除 `Admin` → 權限測試紅）。
- [ ] **Step 5: Commit** `feat(intake-server): Teams 多 Bot 的監聽、管理 API 與稽核`

---

### Task 6: 桌面（本機與連 server）接線

**Files:** Modify `src/intake/{teams.rs,commands.rs,line_server.rs,runtime.rs}`、`src/lib.rs`、`src/intake/board_remote.rs`（若需要）。

行為：Tauri 命令比照 server：`intake_teams_bots`、`intake_teams_bot_add/_rename/_set_enabled/_remove`、`intake_teams_set_credentials(bot?, …)`、`intake_teams_clear_credentials(bot?)`、`intake_teams_test(bot?)`、`intake_teams_manifest(bot?, …)`、`intake_teams_unknown`（含 `bot`）、`intake_teams_forget_unknown(address, bot?)`；一律 `remote_or!`（連 server 時轉發）。本機監聽沿用 `line_server.rs`：`wanted` 與 `TeamsState` 閉包改接 Bot 集合。`intake_upsert_sender` 的補收呼叫不變（`held::release` 已按 Bot 過濾）。專案設定帶 `teams_bot`（`IntakeConfig` 序列化已涵蓋，補測試）。

- [ ] **Step 1: 失敗測試**（`cargo test -p app intake::` 範圍內，沿用該目錄既有測試手法）：本機模式新增 Bot、存憑證、專案選 Bot 後 `wanted` 為真；命令對 `bot=None` 等同 default；連 server 模式轉發到 `Api` 對應方法（用既有 `remote_or!` 測試手法）。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作並登記命令（`lib.rs`）。** [ ] **Step 4: 轉綠。**
- [ ] **Step 5: Commit** `feat(intake): 桌面版 Teams 多 Bot 命令與本機監聽`

---

### Task 7: 前端

**Files:** Modify `src/ipc/intake.ts`、`components/IntakeView/{TeamsBotCard.tsx,TeamsBotCard.test.tsx,index.tsx,index.test.tsx,index.css}`、`src/lib/i18n.ts`（zh-TW 與 en）。

畫面（規格「設定畫面」節）：
- `TeamsBotCard`：上方 Bot 清單（新增／改名／停用／刪除），選中的 Bot 顯示 App ID、租戶 ID、Client secret（已設定顯示「已儲存」）、公開網址（全域，所有 Bot 顯示相同端點）、儲存／清除憑證、測試連線、下載安裝包；刪除被拒時顯示專案名稱。
- 專案的 Teams 分頁：「接哪個 Bot」下拉（預設 default）；所選 Bot 未設定憑證時就地提示。
- 「未加入的寄件者」依 Bot 分組（無多個 Bot 時不顯示分組標題，外觀與現在相同）；補收暫存數按 `(bot,address)` 顯示。
- 狀態區顯示 `ambiguous_dropped` 與說明（「同一個 Bot 下有多個專案的白名單都有這個人，訊息被擋下」）。
- 排版：先用暫時 harness 截圖檢查（不留檔），遵守既有 `.intake__settings` 版面規則。

- [ ] **Step 1: 失敗測試**（Vitest，沿用 `TeamsBotCard.test.tsx` 的 mock 手法）：清單新增／刪除、刪除被拒顯示專案名、單一 default Bot 時畫面與舊版相同（既有測試原樣通過）、專案下拉寫入 `teams_bot`、未知清單分組、`ambiguous_dropped` 顯示。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作＋i18n（zh、en 都補，跑語系漂移測試）。** [ ] **Step 4: 轉綠；`npx tsc -b`、`npx eslint` 改動檔。**
- [ ] **Step 5: Commit** `feat(intake): Teams 多 Bot 設定畫面與專案選 Bot`

---

### Task 8: 收尾

- [ ] 更新 `CHANGELOG.md`（v1.77.0）與 `CHANGELOG-intake-server.md`（0.15.0）：只寫實際做到、看得到的行為；未實機驗證的項目明寫「尚未實機驗證」。**不改版本號、不打 tag。**
- [ ] 規格末尾加「實作紀錄」：與規格不同之處、尚未實機驗證清單（沿用規格的五項）。
- [ ] 全量驗證並貼出證據：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行 `test result:` 數量與 FAILED 行）、`npm run test`、`npx tsc -b`、`npx eslint` 改動檔。
- [ ] 若有偶發失敗，先單獨重跑確認是否既有 flaky（記憶中已知：PTY 真 shell 測試、TaskBoard／AgentCanvas 時序、Linux `python_env`），不可為了過關改測試。
- [ ] Commit `docs(intake): Teams 多 Bot 更新說明與實作紀錄`
