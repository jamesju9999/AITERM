# 問題處理的 Claude 可呼叫 MCP 伺服器 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 管理員維護 MCP 伺服器清單（第三方，stdio／http／sse），每個專案勾選；server 的 `claude -p` 與桌面版問題處理分頁執行時自動附掛；桌面版 `aiterm-tools` 範圍預設縮成資料庫＋知識庫。

**Architecture:** 純邏輯放 `aiterm-intake-core/src/mcp_servers.rs`（型別、id 規則、`--mcp-config` JSON 產生、`--allowedTools`／`--disallowedTools` 產生），桌面與 server 共用；Server 的清單與祕密存 intake 設定＋祕密庫、`SkillCtx::for_intake`／`prepare_with` 附掛；桌面本機清單沿用 `AppConfig.mcp_servers`，登記分頁的設定檔追加選到的伺服器；`aiterm-tools` 範圍用「範圍 token」實作。規格：`docs/superpowers/specs/2026-12-09-intake-mcp-servers-design.md`。

**Tech Stack:** Rust（axum、sqlx、tokio、rmcp）、Tauri 2、React 19 + Vitest。

**提交方式：** 每個任務各自 commit；不 push、不打 tag。commit 訊息繁體中文、結尾 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。只 `git add` 明確路徑（docs 在 .gitignore，新檔要 `git add -f`）。

**通用規則（每個任務都要遵守）**
- 先寫會失敗的測試並**實際執行確認紅燈**（可先加最小簽章＋`unimplemented!()`），再實作；關鍵規則做突變確認測試會紅，用備份還原並確認無殘留標記。
- 預設（專案沒選任何伺服器、沒改範圍以外的設定）時，**server 的 `claude -p` 參數與現在完全相同**，既有測試原樣通過。
- 驗證：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`）；前端 `npm run test`、`npx tsc -b`、`npx eslint <改動檔>`。
- 祕密（env 值、header 值）**絕不出現在**：清單 API 回應、日誌、稽核紀錄、錯誤訊息、前端；測試要斷言這點。
- 桌面與 server 對等，沒有刻意差異（規格已註明的除外：`tools` 與 `mcp_external` 只對 server 生效）。
- **衝突提醒**：另一個進行中的功能「MCP 工具各自執行模式」（計畫 `2026-12-09-mcp-tool-modes.md`）會改 `mcp_server/{tools.rs,modes.rs}`、`commands/mcp_server.rs`、`McpToolServerPage`。本計畫的 Task 5 必須等該功能全部完成後才開始。

**檔案結構**

| 檔案 | 動作 | 責任 |
|---|---|---|
| `crates/aiterm-intake-core/src/mcp_servers.rs` | 新增 | `McpServerDef`、id 規則與保留名、`claude_config_json`、`allow_args`、驗證 |
| `crates/aiterm-intake-core/src/config.rs` | 改 | `Config.mcp_servers/mcp_external/mcp_tools_scope`、`forget_mcp_server` |
| `crates/aiterm-intake-server/src/{mcpreg.rs(新),routes_mcp.rs(新),routes.rs,skills.rs,state.rs,audit 呼叫處}` | 新增／改 | 清單與祕密存取、管理 API、附掛 |
| `crates/aiterm-intake-client/src/api.rs` | 改 | 新 API 方法（`too_old`） |
| `src/config/types.rs`（桌面）、`src/intake/{commands.rs,mcp_inject.rs,runtime.rs}`、`src/lib.rs` | 改 | 本機清單 `tools` 欄位、命令、設定檔追加、重寫 |
| `src/mcp_server/{server.rs,tools.rs,mod.rs}` | 改（Task 5） | 範圍 token |
| `src/ipc/intake.ts`、`components/IntakeView/*`、`src/lib/i18n.ts`、`CHANGELOG*.md` | 改 | 畫面與說明 |

---

### Task 1: 核心 `mcp_servers.rs` ＋專案欄位

**Files:** Create `crates/aiterm-intake-core/src/mcp_servers.rs`；Modify `lib.rs`（`pub mod mcp_servers;`）、`config.rs`。

介面（後續任務依賴，照此命名）：

```rust
pub const RESERVED: &[&str] = &["aiterm-tools","aiterm-db","aiterm-systems","aiterm-ask","playwright","aiterm"];
pub fn valid_id(id: &str) -> bool;                       // [a-z0-9][a-z0-9-]{0,31}，且不在 RESERVED
#[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize)] #[serde(rename_all="lowercase")]
pub enum Transport { Stdio, Http, Sse }
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,Default)] #[serde(rename_all="snake_case")]
pub enum ToolsMode { #[default] All, Allow, Deny }
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,Default)]
pub struct ToolsPolicy { #[serde(default)] pub mode: ToolsMode, #[serde(default)] pub names: Vec<String> }
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct McpServerDef {
    pub id: String, pub name: String, #[serde(default="t")] pub enabled: bool, pub transport: Transport,
    #[serde(default)] pub command: String, #[serde(default)] pub args: Vec<String>,
    #[serde(default)] pub env_keys: Vec<String>,        // 只存名稱；值在祕密庫
    #[serde(default)] pub url: String,
    #[serde(default)] pub header_keys: Vec<String>,     // 只存名稱；值在祕密庫
    #[serde(default)] pub tools: ToolsPolicy,
}
/// 結構驗證：id；stdio 要 command 非空；http/sse 要 url 以 http:// 或 https:// 開頭；tools 的名稱格式（[A-Za-z0-9_.*-]+，每項 ≤ 100 字，最多 100 項）。
pub fn validate(d: &McpServerDef) -> Result<(), String>;
/// `claude --mcp-config` 的 JSON。env／header 的值由 `resolve(server_id, kind, key) -> Option<String>` 提供（kind: "env"|"header"）；解析不到的鍵略過。
/// stdio → {"command","args","env"}；http/sse → {"type":"http"|"sse","url","headers"}。key 為 server id。
pub fn claude_config_json(defs: &[McpServerDef], resolve: &dyn Fn(&str,&str,&str)->Option<String>) -> String;
/// (--allowedTools 追加項, --disallowedTools 追加項)。All → (["mcp__<id>"],[])；Allow → (["mcp__<id>__<tool>"…],[])；Deny → (["mcp__<id>"], ["mcp__<id>__<tool>"…])。
pub fn allow_args(defs: &[McpServerDef]) -> (Vec<String>, Vec<String>);
/// 專案選到的 id → 實際要附掛的定義：存在、enabled、不重複，保留清單順序。
pub fn select<'a>(all: &'a [McpServerDef], ids: &[String]) -> Vec<&'a McpServerDef>;

// config.rs Config 新增（皆 #[serde(default)]）：
pub mcp_servers: Vec<String>,          // 選到的伺服器 id
pub mcp_external: bool,                // 外部提問者也附掛（預設 false）
pub mcp_tools_scope: Vec<String>,      // aiterm-tools 範圍；空＝預設 ["database","knowledge"]（桌面用）
pub async fn forget_mcp_server(pool: &SqlitePool, id: &str) -> Result<usize, sqlx::Error>;   // 比照 forget_db_conn
pub fn effective_tools_scope(cfg: &Config) -> Vec<String>;                                    // 空→預設；過濾不認得的類別
```

- [ ] **Step 1: 失敗測試**：id 驗證（含保留名、33 字元、`-a`、大寫）；`validate` 三種 transport 的必填與錯誤訊息（含 id 與欄位）、網址必須 http(s)；`claude_config_json` 對 stdio／http／sse 三種的精確 JSON 結構與祕密解析（解析不到的鍵略過、結果不含未解析的祕密名稱以外的資料）；`allow_args` 三種模式的精確字串；`select` 排除停用／不存在／重複；`Config` 舊 JSON 沒新欄位可反序列化且預設 `mcp_external=false`、`mcp_servers` 空；`forget_mcp_server` 只動有選它的專案（比照 `forget_db_conn` 測試）；`effective_tools_scope` 預設與過濾。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（讓 `claude_config_json` 對 http 漏掉 headers，確認測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(intake): 問題處理可用的 MCP 伺服器（核心：定義、設定檔與允許工具產生、專案欄位）`

---

### Task 2: Server 清單、祕密、管理 API、稽核、client

**Files:** Create `crates/aiterm-intake-server/src/{mcpreg.rs,routes_mcp.rs}`；Modify `routes.rs`（merge）、`lib.rs`、`routes_data.rs`（專案設定儲存時驗證 `mcp_servers`／`mcp_tools_scope`）、`crates/aiterm-intake-client/src/api.rs`；測試 `crates/aiterm-intake-server/tests/`（新檔 `mcp_servers.rs`）。

行為：
- `mcpreg`：清單存 intake 設定鍵 `mcp_servers`（JSON `Vec<McpServerDef>`）；祕密存 `st.secrets`，鍵 `mcp_server:<id>:env:<NAME>`／`mcp_server:<id>:header:<NAME>`；`list/get/upsert/remove`（remove 同時刪祕密並呼叫 `config::forget_mcp_server`）；`resolver(&AppState)` 供產生設定檔用。
- API（寫入限 `Admin`，讀取成員可；回應只含定義與每個 env／header 鍵的「已設定／未設定」布林，**不含值**）：`GET /v1/mcp-servers`、`POST /v1/mcp-servers`（建立：驗證＋id 不重複＋上限 30 個）、`PATCH /v1/mcp-servers/{id}`（改名／啟用／transport 欄位／tools）、`DELETE /v1/mcp-servers/{id}`、`PUT /v1/mcp-servers/{id}/secrets`（body `{env:{NAME:value}, header:{NAME:value}}`，空字串＝刪除該鍵；只接受定義裡宣告的鍵）。
- 專案設定儲存驗證：`mcp_servers` 每個 id 必須存在、啟用、不重複，否則 400；`mcp_tools_scope` 只接受五個已知類別。選擇權限沿用資料庫連線勾選（`db_conns`）的權限（實作時照該處的授權寫，並以測試固定）。
- 稽核（`audit::record`）：`mcp.server.add/update/remove/secrets`（detail 含 id、transport，**不含值**）、專案勾選變更。
- client `Api`：`mcp_servers/_add/_update/_remove/_set_secrets`，包 `too_old`。

- [ ] **Step 1: 失敗測試**（`tests/mcp_servers.rs`，沿用既有 Fixture）：非管理員寫入 403；清單與任何回應**不含祕密值**（用特徵字串斷言整個 JSON 不含）；建立／改／刪流程；id 重複、保留名、stdio 缺 command、http 網址非 http(s) 都 400；刪除伺服器時從專案選擇移除並寫稽核；專案選了不存在／停用的 id 被 400；`secrets` 只接受宣告過的鍵；上限；client `too_old` 單元測試（比照既有）。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（把 `PUT secrets` 的 `Admin` 抽掉，確認權限測試紅，再還原；讓清單回應多帶一個祕密值，確認「不含祕密」測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(intake-server): MCP 伺服器清單、祕密與管理 API`

---

### Task 3: Server 執行時附掛（`claude -p`）

**Files:** Modify `crates/aiterm-intake-server/src/skills.rs`（`SkillCtx::for_intake`、`prepare_with`、`attach()`）、必要時 `runner.rs`（`Attach` 增 `disallow: Vec<String>` 並在 `claude_args_attached` 追加到 `--disallowedTools`）。

行為（規格「Server 執行時」「外部提問者」）：
- 為這次執行把 `select(清單, cfg.mcp_servers)` 的伺服器寫成 `--mcp-config` 檔（`run/<id>/mcp-3p.json`，Unix 權限 0600，執行結束隨 `run/<id>` 刪除），加進 `attach.mcp_configs`；`--allowedTools` 追加 `allow_args` 的第一組，`--disallowedTools` 追加第二組。已有的 `--strict-mcp-config` 行為不變。
- **外部提問者**（`item.sender_level != "internal"`）且 `cfg.mcp_external == false`：完全不附掛。Agent 卡片（`prepare_with`）視同內部，依 Agent 所屬專案的選擇附掛（取專案設定的 `mcp_servers`）。
- `for_intake` 目前在沒有資料庫連線時直接回 `none()`：改成只要「有資料庫連線」**或**「有要附掛的第三方伺服器」就回非空的 ctx，兩者獨立（只有第三方、沒有資料庫時也要能附掛；`has_db` 等旗標維持語意）。
- 沒選任何伺服器時，參數與現在完全相同（以既有測試與新的等價測試固定）。
- 啟動時某個伺服器的祕密缺（resolver 解析不到）：該鍵略過，卡片活動記錄寫一行警告（只含 id 與鍵名）；不讓卡失敗。
- 稽核：每次附掛記一行（卡／題目 id、伺服器 id 清單），不含祕密。

- [ ] **Step 1: 失敗測試**：`claude_args_attached` 的精確參數（All／Allow／Deny 各一，含 `--disallowedTools`）；沒選時與舊版逐字相同；選了但伺服器停用／不存在時不附掛；外部提問者＋`mcp_external=false` 不附掛、`true` 附掛、內部附掛；只有第三方沒有資料庫連線時 `for_intake` 仍附掛；mcp-config 檔內容（三種 transport）、權限 0600（Unix）、`run/<id>` 清除後檔案消失；祕密缺失只警告不失敗；稽核不含祕密值。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（拿掉外部提問者檢查，確認測試紅，再還原；讓 mcp-config 檔不設 0600，確認權限測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(intake-server): 問題處理的 claude 執行時附掛專案選到的 MCP 伺服器（外部提問者預設不附掛）`

---

### Task 4: 桌面版本機清單、命令與登記分頁追加

**Files:** Modify 桌面 `src/config/types.rs`（`McpServerConfig` 加 `tools: ToolsPolicy`，`#[serde(default)]`；可重用核心型別）、`src/intake/commands.rs`（命令）、`src/intake/mcp_inject.rs`、`src/intake/runtime.rs`／`src/lib.rs`、`src/intake/board_remote.rs`（若放轉發）。

行為：
- 命令（本機模式讀寫 `AppConfig.mcp_servers`，連 server 時 `remote_or!` 轉發到 Task 2 的 API）：`intake_mcp_servers`（回清單：定義＋祕密鍵布林；本機沒有「祕密在祕密庫」的區分，env／headers 沿用 `McpServerConfig` 既有儲存，回傳時**同樣不回值**）、`intake_mcp_server_upsert`／`intake_mcp_server_remove`／`intake_mcp_server_secrets`（server 模式）。本機模式下「設定 → MCP 伺服器」既有頁面仍是主要編輯處，這裡的命令只供問題處理設定頁讀清單；本機不另開新增／刪除命令（避免兩個入口）。連 server 時的清單與編輯一律走 server API，桌面只當 UI。
- `mcp_inject::config_json(port, token)` 擴充：追加專案選到、啟用的第三方伺服器（用核心 `claude_config_json`，本機值直接取 `McpServerConfig`）。`sync_tab` 需要知道該分頁登記的專案 → 取專案設定的 `mcp_servers`。專案設定儲存（`intake_set_config`）後，對該專案所有已登記分頁重寫檔案（比照換埠重寫 `sync_all`）。
- 檔案權限 0600 與取消登記刪檔維持。桌面版不套用 `mcp_external`、`tools`（規格註明）。
- **範圍（`mcp_tools_scope`）在 Task 5 接上**；本任務只讓設定檔可帶第三方伺服器，`aiterm-tools` 條目維持現狀。

- [ ] **Step 1: 失敗測試**（`cargo test -p app --lib intake::`）：設定檔內容含 aiterm-tools＋選到的第三方（三種 transport 的格式）；沒選時與現在逐字相同；選到的伺服器停用／被刪除時不寫入；專案改選後已登記分頁的檔案被重寫；取消登記刪檔；0600；連 server 模式的清單命令轉發到 client（用既有 `remote.rs` 測試手法）；回傳不含 env／headers 的值。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作並登記命令。** [ ] **Step 4: 轉綠＋突變**（讓設定檔漏掉第三方，確認測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(intake): 桌面版問題處理分頁追加專案選到的第三方 MCP 伺服器`

---

### Task 5: 桌面版 `aiterm-tools` 範圍 token（**等「MCP 工具各自執行模式」全部完成後才做**）

**Files:** Modify `src/mcp_server/{server.rs,tools.rs,mod.rs,modes.rs}`、`src/commands/mcp_server.rs`、`src/intake/mcp_inject.rs`、`src/intake/commands.rs`。

行為：
- 工具伺服器支援**範圍 token**：`McpToolServerState` 提供 `issue_scoped(categories: &[String]) -> String`（隨機 token，記錄 token → 類別集合）與 `revoke(token)`；中介層驗證 bearer：完整 token → 全部工具（與現在相同）；範圍 token → 只能看到與呼叫 `modes::category(工具)` 在集合內的工具（`list_tools` 過濾；範圍外工具被呼叫回錯 `isError`）。實作方式自行選擇（例如依 token 導向不同的 `AiTermTools` 實例或在實例上帶 `scope` 欄位），**要求**：範圍 token 無法用來取得範圍外工具（以測試證明，含直接呼叫被過濾掉的工具名）；完整 token 行為不變；伺服器停用或重啟時範圍 token 失效並由登記流程重新簽發。
- 登記問題處理分頁時改用範圍 token（類別來自 `config::effective_tools_scope(專案設定)`，**預設 `database`＋`knowledge`**），而不是完整 token；設定檔內容其餘不變。專案改範圍後重寫該專案已登記分頁的檔案（重新簽發、舊 token 作廢）。取消登記時 revoke。
- 與工具模式功能疊加：範圍決定「看得到哪些類別」，模式（`pre_gate`）決定「要不要問」，兩者都通過才執行；`disabled` 工具即使在範圍內也不出現。
- 手動註冊的完整 token（`claude mcp add`）不受影響。

- [ ] **Step 1: 失敗測試**：範圍 token 的 `list_tools` 只含範圍內類別；範圍外工具被呼叫（用工具名直打）回錯；完整 token 全部可見（行為與現在相同）；預設範圍＝資料庫＋知識庫（協作／電腦操作／Canvas 即使總開關開著也看不到）；使用者把範圍勾回 `coordination` 後可見；revoke 後該 token 401；登記流程使用範圍 token（設定檔裡的 token 不等於完整 token）；與工具模式疊加（範圍內但 disabled 不出現）。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（讓範圍 token 當成完整 token，確認「範圍外工具被拒」測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(mcp): 問題處理分頁用範圍 token，aiterm-tools 預設只給資料庫與知識庫`

---

### Task 6: 前端

**Files:** Modify `src/ipc/intake.ts`、`components/IntakeView/index.tsx`、`index.css`、`index.test.tsx`、新增 `components/IntakeView/McpServersCard.tsx`（＋測試，server 管理員用）、`src/lib/i18n.ts`（zh-TW 與 en，注意語系漂移測試）。

畫面（規格「設定畫面」）：
- **MCP 伺服器卡片**（連 server 且為管理員才顯示，仿 `ServerDbConns` 的呈現）：清單；新增／編輯（transport 選擇，依 transport 顯示 command／args／env 鍵或 url／header 鍵）；每個 env／header 鍵一個祕密輸入（已設定顯示「已儲存」，留空＝不變，空字串明確「清除」）；啟用開關；工具限制（全部／只允許／排除＋工具名多行輸入）；**stdio 紅色警告**（會在 server 主機執行指令，管理員自行確保安裝）；http／sse 提醒（server 主機會連該網址，可能是內網）；刪除（二次確認，說明會從所有專案移除）。
- **專案設定「MCP 伺服器」區塊**：伺服器核取清單（空時顯示說明）、選取時風險說明；「外部提問者也使用這些伺服器」開關（預設關，開啟時紅色警告，標註只對 server 生效）；桌面版另有「aiterm-tools 範圍」五個類別核取（預設資料庫＋知識庫，其餘未勾，旁註說明協作＝開終端機分頁、電腦操作＝控制桌面 App、Canvas＝派工給 Agent 協作角色）。
- 排版先用暫時 harness 截圖檢查（遵守 `.intake__settings` 版面規則；檢查完刪除 harness 檔並停 vite）。

- [ ] **Step 1: 失敗測試**：卡片渲染與互動（新增三種 transport、祕密不回填、清除祕密、工具限制、stdio 警告、刪除二次確認）；非管理員／本機模式不顯示卡片；專案區塊勾選寫入 `mcp_servers`；`mcp_external` 開啟出現警告；範圍核取預設值與寫入 `mcp_tools_scope`；i18n zh/en 鍵齊全；既有測試原樣通過（注意 aria-label 不要與既有查詢衝突）。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠；`npx tsc -b`、`npx eslint` 改動檔；突變：讓祕密輸入框回填已存值，測試紅，再還原。**
- [ ] **Step 5: Commit** `feat(intake): MCP 伺服器管理與專案選擇、aiterm-tools 範圍設定畫面`

---

### Task 7: 收尾

- [ ] `CHANGELOG.md`、`CHANGELOG-intake-server.md` 新增段（寫給使用者看，只寫真的做到、看過的行為，未實機驗證的明寫）：第三方 MCP 伺服器（stdio／http／sse）、每專案勾選、工具限制、外部提問者預設不附掛與開關、祕密處理；**行為變更**：桌面版問題處理的 `aiterm-tools` 預設只給資料庫＋知識庫，要協作／電腦操作／Canvas 請在專案設定勾回。**不改版本號、不打 tag。**
- [ ] 規格末尾加「實作紀錄」：與規格不同之處、尚未實機驗證清單（server 掛 http 與 stdio 各一個真實伺服器、卡片的 Claude 真的呼叫成功；桌面登記分頁呼叫成功；範圍縮小後協作工具真的看不到）。
- [ ] 全量驗證並貼證據：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行 `test result:`）、`npm run test`、`npx tsc -b`、`npx eslint` 改動檔；偶發失敗先單獨重跑判斷，不可為過關改測試。
- [ ] Commit `docs(intake): MCP 伺服器更新說明與實作紀錄`
