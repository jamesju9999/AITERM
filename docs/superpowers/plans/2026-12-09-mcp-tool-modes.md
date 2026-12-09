# MCP 工具各自的執行模式 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 每個 MCP 工具可各自設定 `standard / always_confirm / auto / disabled`（高風險工具才有 always_confirm 與 auto），另有全域預設；預設行為完全不變；放寬有警告與稽核。

**Architecture:** 新模組 `mcp_server/modes.rs` 放模式、風險分類與單一把關入口 `pre_gate`；設定存在 `McpToolServerConfig.{default_mode,tool_modes}`；各工具第一步過 `pre_gate`，電腦操作／資料庫／Canvas 再依有效模式略過各自的詢問；`disabled` 工具從清單過濾。前端在 `McpToolServerPage` 加「工具權限」區塊。規格：`docs/superpowers/specs/2026-12-09-mcp-tool-modes-design.md`。

**Tech Stack:** Rust（rmcp、tauri、serde）、React 19 + Vitest。

**提交方式：** 每個任務各自 commit；不 push、不打 tag。commit 訊息繁體中文、結尾 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。只 `git add` 明確路徑（docs 在 .gitignore，新檔要 `git add -f`）。

**通用規則（每個任務都要遵守）**
- 先寫會失敗的測試並**實際執行確認紅燈**（可先加最小簽章＋`unimplemented!()`），再實作；關鍵規則做突變確認測試會紅，用備份還原並確認無殘留標記。
- 既有測試必須原樣語意通過。預設（不改設定）行為不得有任何變化。
- 驗證：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`）；前端 `npm run test`、`npx tsc -b`、`npx eslint <改動檔>`。
- 本機若缺 `src-tauri/binaries/`（uv 等），先跑 `scripts/setup-uv-mac.sh`。
- 跨平台：不可使用平台專屬 API；電腦操作後端的差異不在本功能範圍。
- **範圍澄清**：電腦操作工具的把關放在共用的 `computer::tools::execute`，所以外部 MCP 客戶端與內建 Ask AI（`aiterm_computer__*`）**兩條路徑都遵守同一份模式設定**；Canvas 同理（`canvas_tool`）。這比規格的「MCP 伺服器」更廣，目的是行為一致，並在實作紀錄中註明。

**檔案結構**

| 檔案 | 動作 | 責任 |
|---|---|---|
| `src-tauri/src/config/types.rs` | 改 | `ToolMode`、`McpToolServerConfig.default_mode/tool_modes` |
| `src-tauri/src/mcp_server/modes.rs` | 新增 | `mode_for`、`danger`、`allowed_modes`、`validate`、`pre_gate`、工具目錄 |
| `src-tauri/src/mcp_server/{mod.rs,tools.rs,db_ops.rs,kb_ops.rs,coordination_ops.rs}` | 改 | 各工具過 `pre_gate`；`list_tools` 過濾 disabled |
| `src-tauri/src/computer/{approval.rs,tools.rs,mod.rs}` | 改 | `ApprovalKind::Tool`；共用 `execute` 把關；`auto` 略過首次授權與破壞性確認 |
| `src-tauri/src/canvas_tool/mod.rs` | 改 | disabled 過濾、`auto` 略過派工確認、always_confirm |
| `src-tauri/src/commands/mcp_server.rs` | 改 | 儲存時驗證與稽核模式變更 |
| `src-tauri/src/mcp_server/audit.rs`（或沿用 `computer/audit.rs` 的 `AuditLog`） | 新增 | `mcp_audit.jsonl` |
| `src/ipc/mcpToolServer.ts`、`src/components/Settings/McpToolServerPage.{tsx,css,test.tsx}`、`src/components/ComputerApproval/index.tsx`、`src/lib/i18n.ts` | 改 | 畫面 |
| `CHANGELOG.md` | 改 | 更新說明 |

---

### Task 1: 設定欄位、模式與風險分類（`modes.rs` 純邏輯）

**Files:** Modify `config/types.rs`；Create `mcp_server/modes.rs`；Modify `mcp_server/mod.rs`（`pub mod modes;`）。

介面（後續任務依賴，照此命名）：

```rust
// config/types.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolMode { #[default] Standard, AlwaysConfirm, Auto, Disabled }
// McpToolServerConfig 新增：
#[serde(default)] pub default_mode: ToolMode,
#[serde(default)] pub tool_modes: std::collections::BTreeMap<String, ToolMode>,

// mcp_server/modes.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Danger { Low, High }
pub const HIGH_RISK: &[&str] = &["computer_click","computer_click_text","computer_click_icon","computer_type","computer_key","computer_batch","computer_open_app","computer_open_url","execute_query","spawn_tab","send_input","canvas_dispatch"];
pub const LOW_RISK: &[&str] = &[/* 其餘全部：computer_list_apps/snapshot/find/read_screen/find_icons/screenshot/scroll, list_connections/list_schemas/list_tables/get_table_schema, list_notebooks/search_documents/read_document, get_tab_status/wait_for_idle, canvas_list_projects/list_agents/list_cards/read_card */];
pub fn danger(tool: &str) -> Danger;                       // 不在 LOW_RISK 者一律 High（未知工具保守）
pub fn allowed_modes(tool: &str) -> &'static [ToolMode];   // High: 全四個；Low: [Standard, Disabled]
pub fn mode_for(cfg: &McpToolServerConfig, tool: &str) -> ToolMode;
//   順序：tool_modes[tool]（若合法）→ High 工具用 default_mode → Low 工具 Standard。
//   tool_modes 裡對 Low 工具寫了 AlwaysConfirm/Auto → 視為 Standard（忽略）；不認得的工具名忽略。
pub fn validate(cfg: &McpToolServerConfig) -> Result<(), String>;
//   default_mode == Disabled → Err；tool_modes 中已知工具的模式不在 allowed_modes → Err（訊息含工具名）；未知工具名不報錯。
pub fn category(tool: &str) -> &'static str;               // "computer" | "database" | "knowledge" | "coordination" | "canvas"
```

- [ ] **Step 1: 失敗測試**（`modes.rs` 的 `#[cfg(test)]`）：
  - `old_config_without_the_new_fields_deserializes_to_all_standard`。
  - `mode_for_prefers_the_tool_setting_then_the_default_for_high_risk_only`：High 工具沒設用 default_mode；Low 工具即使 default_mode=Auto 仍是 Standard。
  - `a_low_risk_tool_never_gets_always_confirm_or_auto`（載入時視為 Standard；`validate` 對它回 Err）。
  - `the_default_mode_cannot_be_disabled`（validate Err）。
  - `unknown_tool_names_are_ignored_and_treated_as_high_risk`。
  - `allowed_modes_match_the_risk`。
  - **目錄不漂移**：`every_registered_tool_has_a_category_and_a_risk`——列出實際工具名：MCP server 的 `AiTermTools::tool_router().list_all()`（27 個）、`computer::tools::tool_infos()`、`canvas_tool::tool_infos(&AppConfig 的 canvas 開啟版)`，去掉 `aiterm_computer__`／`aiterm_canvas__` 前綴後，每個名稱必須出現在 `HIGH_RISK ∪ LOW_RISK`，且兩表不重疊、`HIGH_RISK` 長度為 12。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（讓 `mode_for` 對 Low 工具套用 default_mode，確認第二條測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(mcp): MCP 工具模式的設定欄位、風險分類與驗證`

---

### Task 2: 單一把關入口 `pre_gate`、disabled 過濾、稽核；接上知識庫／協作／資料庫清單類工具

**Files:** Modify `computer/approval.rs`（`ApprovalKind::Tool`）、`mcp_server/modes.rs`（`pre_gate`）、`mcp_server/tools.rs`、`mcp_server/mod.rs`；Create `mcp_server/audit.rs`（`mcp_audit.jsonl`，沿用 `computer::audit::AuditLog` 型別，路徑 `dirs::data_dir()/AITERM/mcp_audit.jsonl`）。

介面：

```rust
// approval.rs
pub enum ApprovalKind { …, /// 使用者把某個 MCP 工具設成「每次詢問」。
    Tool }

// modes.rs
/// 每個工具方法的第一步。disabled → Err("這個工具已被停用…")；always_confirm → 用 approver 問（kind=Tool，app="MCP"，action=工具名，detail=summary；
/// 允許這次→Ok、拒絕／逾時／無 approver→Err）；standard/auto → Ok。回傳有效模式。
pub async fn pre_gate(approver: Option<&dyn Approver>, cfg: &McpToolServerConfig, tool: &str, summary: &str, audit: &AuditLog) -> Result<ToolMode, String>;
```

稽核規則：非電腦工具在 `always_confirm`／`auto`／`disabled` 下記一行（`outcome`：`confirmed`／`denied`／`auto`／`disabled`）；`standard` 不記。電腦工具由 Task 3 處理，`pre_gate` 對 `computer_*` 不寫 `mcp_audit.jsonl`。

`list_tools`（rmcp `ServerHandler`）覆寫：回傳 `tool_router.list_all()` 並過濾掉 `mode_for(...) == Disabled` 的工具。

- [ ] **Step 1: 失敗測試**：`pre_gate`（假 `Approver` 計次）：disabled 回 Err 且不問；always_confirm 問一次、允許→Ok、拒絕→Err、無 approver→Err；standard／auto 不問；稽核規則（standard 不寫、其他寫對應 outcome）；`list_tools` 過濾 disabled 工具（把 `list_notebooks` 設 disabled → 清單少一個）；分類總開關關著時協作工具仍回原本的「已停用」訊息（總開關優先）；把 `spawn_tab` 設 always_confirm → 問、拒絕時不執行。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作**：每個 `#[tool]` 方法（知識庫 3、協作 4、資料庫清單類 4 個；`execute_query` 與 `computer_*` 留給後面任務）第一步 `pre_gate`，summary 用工具名＋參數摘要（`spawn_tab` 含 cwd／command、`send_input` 含 tab_id 與文字前 200 字）。`TauriApprover` 以 `app.try_state` 取得（沿用 `execute_query` 的做法）。
- [ ] **Step 4: 轉綠＋突變**（讓 `list_tools` 不過濾 disabled，確認測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(mcp): 工具模式的單一把關入口、停用過濾與稽核（知識庫、協作、資料庫清單類）`

---

### Task 3: 電腦操作（共用 `execute` 把關）

**Files:** Modify `computer/tools.rs`（`execute` 增一個 `mode: ToolMode`／或從設定取）、`computer/mod.rs`（`authorize_any`、`confirm_destructive` 在 `auto` 時略過）、`mcp_server/tools.rs` 的 `run_computer`、內建 Ask AI 的呼叫端（搜尋 `computer::tools::execute` 與 `aiterm_computer__` 的分派處）。

行為（規格「電腦操作」）：
- 高風險 8 個：`always_confirm` → 每次呼叫前 `pre_gate` 問（摘要含動作；`computer_batch` 列出全部步驟）；`auto` → 略過首次授權 App 的詢問（**不**寫入 `computer_allowed_apps`）與破壞性確認；`disabled` → 回錯＋清單過濾。
- 低風險 7 個：`standard` 維持原行為（含首次授權），`disabled` 回錯。
- 底線不變：不可操作 AITerm 自己的視窗、密碼欄位不回傳。
- 稽核：沿用 `computer_audit.jsonl`，`detail` 附 `mode=<有效模式>`（只有非 standard 時才附，避免既有紀錄與測試改變）。
- `ComputerService` 取得有效模式的方式：`execute(service, call)` 簽章加 `mode: ToolMode` 參數，由兩個呼叫端用 `modes::mode_for(&config.mcp_tool_server, tool_name)` 算出；`gate`／`authorize_any`／`confirm_destructive` 需要知道 `auto`（以內部欄位或參數傳遞，避免全域狀態）。

- [ ] **Step 1: 失敗測試**（沿用 `computer/tests.rs` 的假後端與假 Approver）：`auto` 下 `computer_click` 對未授權 App 不問、不寫入 allowed_apps，且點「刪除」按鈕也不問；`standard` 維持原行為（原測試不動）；`always_confirm` 下 `computer_type` 每次問、拒絕則不執行；`always_confirm` 對 `computer_batch` 只問一次且摘要含所有步驟；`disabled` 回錯；低風險工具在 `auto` 設定下仍走首次授權（設定被忽略）；自己的視窗仍被拒（auto 下也拒）；稽核 `detail` 帶 `mode=auto`。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作並更新兩個呼叫端。** [ ] **Step 4: 轉綠＋突變**（讓 `auto` 同時略過「自己的視窗」檢查，確認測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(mcp): 電腦操作工具依模式略過或強制詢問（MCP 與內建 Ask AI 共用）`

---

### Task 4: `execute_query` 的模式

**Files:** Modify `mcp_server/db_ops.rs`（`guarded_execute_query` 吃有效模式）、`mcp_server/tools.rs`（`execute_query` 過 `pre_gate`）、必要時 `commands/db.rs` 的 `guard_sql` 呼叫端。

行為：
- `standard`：現行（依連線 `write_guard`）。
- `always_confirm`：`pre_gate` 先問（摘要為 SQL 前 500 字；讀取也問），通過後仍走連線 guard。
- `auto`：非 `ReadOnly` 連線上，把連線等級視為 `Unrestricted`（寫入與破壞性直接執行）；**`ReadOnly` 連線仍拒絕寫入**，**企業政策上限（`DbGuardLevel::parse_policy` 所代表的上限）先判斷、不可被超過**。
- `disabled`：回錯＋清單過濾。
- 沒有 GUI：沿用 `HEADLESS_DENIED`，`always_confirm` 無 GUI 一律拒絕。
- 稽核：`mcp_audit.jsonl`（`auto`／`always_confirm`／`disabled`）。

- [ ] **Step 1: 失敗測試**（沿用 `db_ops.rs` 現有 `guarded` 測試輔助）：`auto` 在 `confirm_writes` 連線直接寫入且不問；`auto` 在 `read_only` 連線寫入被拒；企業政策上限為較嚴時 `auto` 仍受限；`always_confirm` 對 SELECT 也問且拒絕時不執行；`standard` 與原測試相同；`disabled` 回錯。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（拿掉 `ReadOnly` 檢查，確認「auto 在 read_only 被拒」測試紅，再還原；再拿掉企業上限判斷，確認對應測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(mcp): execute_query 依模式放寬或收緊（唯讀連線與企業上限仍優先）`

---

### Task 5: Canvas 工具

**Files:** Modify `canvas_tool/mod.rs`、`commands/canvas*.rs`（若有分派處）。

行為：`canvas_dispatch`：`standard`／`always_confirm` 維持現有派工確認框（內容不變，`always_confirm` 與 `standard` 對它相同）；`auto` 略過 `CanvasConfirm` 直接派工；`disabled` 回錯並從 `tool_infos` 過濾。其餘 4 個 `canvas_*`：只有 `standard`／`disabled`。分類總開關 `agent_canvas_enabled` 優先。稽核：`mcp_audit.jsonl`（`auto` 與 `disabled`；`always_confirm` 不適用於 canvas_dispatch 的額外詢問，沿用既有確認即可，但仍記 `confirmed`／`denied`）。

- [ ] **Step 1: 失敗測試**（沿用 `canvas_tool` 現有測試的假 app 與 `CONFIRM_EVENT` 監聽）：`auto` 時派工不發出確認事件且成功；`standard` 仍發出；`disabled` 時工具不在 `tool_infos` 且呼叫回錯；總開關關著時模式無效；稽核寫入。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠＋突變**（讓 `auto` 判斷對調，確認測試紅，再還原）。
- [ ] **Step 5: Commit** `feat(mcp): Canvas 派工依模式略過確認或停用`

---

### Task 6: 設定儲存驗證、模式變更稽核、前端

**Files:** Modify `commands/mcp_server.rs`（`mcp_tool_server_set_config`：呼叫 `modes::validate`，驗證失敗回錯；比對新舊 `tool_modes`／`default_mode`，每個變更寫一行 `mcp_audit.jsonl`，tool=`mcp.tool_modes.set`、detail=`<工具>: 舊 → 新`）、`src/ipc/mcpToolServer.ts`（`ToolMode` 型別、`McpToolServerConfig.default_mode?/tool_modes?`）、`components/Settings/McpToolServerPage.{tsx,css,test.tsx}`、`components/ComputerApproval/index.tsx`（支援 `kind: "tool"` 的授權框：標題顯示「MCP 工具詢問」、顯示工具名與摘要，只有「允許這次／拒絕」）、`src/lib/i18n.ts`（zh-TW 與 en，注意語系漂移測試）。

畫面（規格「畫面」節）：
- 「工具權限」區塊：全域預設下拉（標準／每次詢問／自動）；依類別分組，每工具一列（工具名、說明、下拉；高風險四選項，低風險兩選項）；與預設不同標示「已自訂」；每列「恢復預設」；分類總開關未開時整組灰掉並說明。
- **放寬警告**：高風險工具選 `auto`、或全域預設選 `auto` 時，列下方顯示紅色說明＋跳出一次確認框，確認才儲存，取消則還原下拉。低風險工具選項沒有 `auto`，所以不需要警告。
- 底線規則一小段文字說明。
- 版面用暫時 harness 截圖檢查（harness 檔與 vite 檢查完要刪）。

- [ ] **Step 1: 失敗測試**：後端——`set_config` 驗證（低風險工具設 auto 被拒、全域預設 disabled 被拒、未知工具名接受）與稽核（變更寫入、未變更不寫）；前端 Vitest——渲染分組與選項數量（高風險 4、低風險 2）、改模式寫入設定、類別未開灰掉、auto 觸發警告與確認框（取消不儲存）、全域預設 auto 警告、恢復預設、zh/en 鍵齊全、授權框 `tool` 種類。
- [ ] **Step 2: 紅燈。** [ ] **Step 3: 實作。** [ ] **Step 4: 轉綠；`npx tsc -b`、`npx eslint` 改動檔；突變：確認框取消仍儲存 → 測試紅，再還原。**
- [ ] **Step 5: Commit** `feat(mcp): 工具權限設定畫面、儲存驗證與模式變更稽核`

---

### Task 7: 收尾

- [ ] `CHANGELOG.md` 新增段（寫給使用者看，只寫真的做到、看過的行為；未實機驗證的明寫）：每個 MCP 工具可各自設定標準／每次詢問／自動／停用、全域預設、放寬警告、稽核、底線（唯讀連線與企業上限仍優先）、Ask AI 內建工具也遵守。**不改版本號、不打 tag。**
- [ ] 規格末尾加「實作紀錄」：與規格不同之處（把關放在共用 `execute`，內建 Ask AI 也遵守）、未實機驗證清單（macOS／Windows／Linux 的電腦操作詢問框、外部 MCP 客戶端實際呼叫）。
- [ ] 全量驗證並貼證據：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行 `test result:`）、`npm run test`、`npx tsc -b`、`npx eslint` 改動檔。偶發失敗（PTY 真 shell、TaskBoard／AgentCanvas 時序、Linux python_env）先單獨重跑判斷，不可為過關改測試。
- [ ] Commit `docs(mcp): 工具模式更新說明與實作紀錄`
