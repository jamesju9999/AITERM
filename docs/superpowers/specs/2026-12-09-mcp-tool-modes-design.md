# MCP 工具：每個工具各自的執行模式（設計）

日期：2026-12-09　狀態：使用者已審閱（三個開放問題已決定，見末節）

## 問題

AITerm 的 MCP 工具伺服器（埠 8318，`McpToolServerConfig`）只有「整個伺服器」與三個分類開關（`coordination_enabled`、`computer_enabled`、`agent_canvas_enabled`）。每個工具要不要問使用者，是**寫死在各工具程式裡**的：

| 類別 | 現行把關（寫死） |
|---|---|
| `computer_*`（15 個） | 每個 App 第一次要核准（可選「永遠允許」存進 `computer_allowed_apps`）；點到含刪除／送出／付款等字樣的元件、`Cmd+Delete` 等破壞性按鍵每次都問 |
| 資料庫（`execute_query` 等 5 個） | 讀取直接跑；寫入依**該連線**的 `write_guard`（唯讀／寫入需確認／分級／全開），沒有 GUI 可問時直接拒絕 |
| 知識庫（3 個） | 唯讀，不問 |
| 協作（`spawn_tab`、`send_input`、`get_tab_status`、`wait_for_idle`） | 只看分類開關，開了就不問 |
| `canvas_*`（5 個，內建給 Ask AI） | `canvas_dispatch` 每次都問，其餘不問 |

全域的 `execution_mode`（`always_confirm`／`graded`／`full_auto`）只管對話模式的 `run_command`，MCP 完全不讀它。使用者想「某個工具放寬」或「某個工具收緊」都做不到。

## 目標

- **每個 MCP 工具可以各自設定模式**，放寬或收緊都由使用者決定。
- **預設行為完全不變**：不改設定的人，所有工具的行為與現在一致。
- 有風險的放寬要在畫面上明確警告，並留下稽核紀錄。
- 單一把關入口，避免各工具各寫各的規則。

## 不做

- 不改全域 `execution_mode` 對 `run_command` 的語意。
- 不改各資料庫連線自己的 `write_guard`（那是連線的設定，不是工具的模式）。
- 不新增工具。外部 MCP 伺服器（`mcp_servers`，AITerm 當客戶端去連的那些）不在範圍。
- 不做「依參數細分」的規則（例如只允許某幾個資料表）；模式是以工具為單位。

---

## 模式

每個工具一個模式，四選一：

| 模式 | 意義 |
|---|---|
| `standard`（預設） | 維持現行內建規則，一個字都不變 |
| `always_confirm` | **每次呼叫都問使用者**；沒有「永遠允許」，只有「允許這次／拒絕」。**只開放給高風險工具**（見下） |
| `auto` | 這個工具**不問**：現行會問的情況（首次授權 App、破壞性確認、寫入確認、派工確認）全部略過，直接執行 |
| `disabled` | 工具不出現在工具清單，被呼叫時回「這個工具已被停用」 |

另有一個全域預設 `default_mode`（初值 `standard`）：沒有單獨設定的工具用它。全域預設只能選 `standard`／`always_confirm`／`auto`（不能選 `disabled`，否則會一次停用所有工具）。把全域預設調成 `auto` 等於大範圍放寬，畫面要用同等級的警告。

### 高風險與低風險工具

- **高風險（12 個）**：`computer_click`、`computer_click_text`、`computer_click_icon`、`computer_type`、`computer_key`、`computer_batch`、`computer_open_app`、`computer_open_url`、`execute_query`、`spawn_tab`、`send_input`、`canvas_dispatch`。可選 `standard`／`always_confirm`／`auto`／`disabled`。
- **低風險（其餘所有工具，含全部唯讀工具）**：只能選 `standard`／`disabled`。`always_confirm` 與 `auto` 對它們沒有意義（現在就不問），畫面不提供。
- 全域預設套用到高風險工具；低風險工具只看自己的設定（沒設就是 `standard`），不受全域預設影響。
- 新增工具時預設歸為高風險，要明確標成低風險才不會被全域預設放寬。

分類總開關（`enabled`、`coordination_enabled`、`computer_enabled`、`agent_canvas_enabled`）維持原樣，**優先於工具模式**：分類關著，工具模式不會讓它開起來。

### 各類別下四種模式的具體行為

**電腦操作（`computer_*`）**
- 高風險（`computer_click`／`click_text`／`click_icon`／`type`／`key`／`batch`／`open_app`／`open_url`）：
  - `always_confirm`：每次呼叫前問（顯示工具名與動作摘要）。
  - `auto`：略過首次授權 App 的詢問（不寫入 `computer_allowed_apps`）與破壞性確認。
- 其餘 `computer_*`（`list_apps`、`snapshot`、`find`、`read_screen`、`find_icons`、`screenshot`、`scroll`）是低風險：只有 `standard`／`disabled`；首次授權 App 的詢問照舊（屬於 `standard` 規則）。
- 仍然成立（見「底線」）：不可操作 AITerm 自己的視窗、密碼欄位內容不回傳。
- `computer_batch` 的每個步驟沿用 `computer_batch` 自己的模式（不另外拆成各步驟的模式），並在詢問的摘要列出所有步驟。

**資料庫**
- `execute_query`：
  - `standard`：現行行為（依連線的 `write_guard`）。
  - `always_confirm`：每句 SQL（含讀取）都問。
  - `auto`：把來源當成「這個工具已被使用者明確放行」：非唯讀連線上，寫入與破壞性 SQL 都直接執行；**唯讀連線仍拒絕寫入**（見「底線」）。
- `list_connections`、`list_schemas`、`list_tables`、`get_table_schema`：低風險，只有 `standard`／`disabled`。

**知識庫**（`list_notebooks`、`search_documents`、`read_document`）：低風險，只有 `standard`／`disabled`。

**協作**
- `spawn_tab`、`send_input`（能在分頁執行任意指令，風險最高）：`always_confirm` 時每次問，摘要含 cwd／指令／要送的文字；`standard` 與 `auto` 相同（不問）。
- `get_tab_status`、`wait_for_idle`：低風險，只有 `standard`／`disabled`。

**Canvas（`canvas_*`）**
- `canvas_dispatch`：`standard` 與 `always_confirm` 都會問（沿用現有的派工確認框，內容不變）；`auto` 略過確認直接派工。
- 其餘 `canvas_*`：低風險，只有 `standard`／`disabled`。

### 底線（任何模式都不能放寬）

1. **唯讀連線拒絕寫入**：連線的 `write_guard = read_only` 時，`execute_query` 無論 `auto` 與否都拒絕寫入。要放寬請改連線自己的設定。
2. **企業政策上限**：已有的企業政策（資料庫寫入管控上限等）仍優先，工具模式不能超過。
3. **不可操作 AITerm 自己的視窗**、**密碼欄位內容不回傳**。
4. **沒有可詢問的介面（無 GUI）時，需要問的一律拒絕**，不因為沒人可問而放行。`always_confirm` 在無 GUI 下等同被拒絕。
5. **分類總開關**優先於工具模式。
6. 詢問逾時（60 秒）視為拒絕（沿用現有行為）。

你在上一輪決定「安全底線也可以調」；以上第 1、3 條我仍建議保留：它們不是「要不要問」，而是「能不能做到」，由連線自己的設定與作業系統能力決定。其餘（破壞性確認、首次授權、寫入確認、派工確認）都可以用 `auto` 放寬，並有警告（見下節）。

---

## 設定與資料

`McpToolServerConfig` 新增：

```rust
#[serde(default)] pub default_mode: ToolMode,                    // 預設 Standard
#[serde(default)] pub tool_modes: BTreeMap<String, ToolMode>,    // 工具名 → 模式；沒列的用 default_mode
```

`ToolMode` 為 `standard | always_confirm | auto | disabled`（snake_case）。後端會**驗證**：低風險工具設成 `always_confirm`／`auto` 時視為 `standard`（儲存時回錯，載入舊檔時忽略）；全域預設為 `disabled` 時拒絕。工具名用 MCP 對外的名稱（例如 `computer_click`、`execute_query`、`spawn_tab`、`canvas_dispatch`，內建 canvas 工具不含 `aiterm_canvas__` 前綴）。設定檔裡出現不認得的工具名：忽略，不報錯（相容之後增減工具）。舊設定檔沒有這兩欄：全部 `standard`，行為與現在相同。

## 把關入口（單一處）

新增 `mcp_server/modes.rs`：

```rust
pub fn mode_for(cfg: &McpToolServerConfig, tool: &str) -> ToolMode;       // tool_modes → default_mode
pub fn danger(tool: &str) -> Danger;                                       // Low | High（未知工具視為 High）
pub fn allowed_modes(tool: &str) -> &'static [ToolMode];                   // 畫面與驗證共用
pub async fn pre_gate(approver: Option<&dyn Approver>, cfg: &McpToolServerConfig, tool: &str, summary: &str) -> Result<ToolMode, String>;
```

- 每個 `#[tool]` 方法第一步呼叫 `pre_gate`：`disabled` → Err；`always_confirm` → 問（新增 `ApprovalKind::Tool`，顯示工具名與 `summary`，只有允許這次／拒絕）；其他 → 通過。回傳有效模式，讓後面的把關邏輯知道要不要略過。
- `computer_*`：把有效模式帶進 `ComputerService`（`Call` 增一個欄位），`authorize_any` 與 `confirm_destructive` 在 `auto` 時略過詢問。
- `execute_query`：`guarded_execute_query` 吃有效模式；`auto` 時把連線等級視為 `Unrestricted`，但 `ReadOnly` 與企業政策上限先判斷。
- `canvas_dispatch`：`auto` 時略過 `CanvasConfirm`。
- 工具清單（`list_tools`、`canvas_tool` 的 `tool_infos`）過濾掉 `disabled` 的工具。

## 稽核

- 電腦操作工具維持寫入既有的 `computer_audit.jsonl`（不改檔名、不搬舊紀錄），`detail` 加上有效模式（例如 `mode=auto`）。
- 新增 `mcp_audit.jsonl`（同樣的 `AuditLog` 實作與欄位，放在同一個資料夾），記錄：**模式變更**（工具名、舊模式 → 新模式、來源設定頁）、**非電腦操作工具**在 `always_confirm`／`auto` 下的呼叫（`outcome` 含 `confirmed`／`denied`／`auto`），以及 `disabled` 工具被呼叫。
- `standard` 的呼叫維持現狀（不新增紀錄），避免暴增。

## 畫面

`McpToolServerPage` 新增「工具權限」區塊：

- 上方：「未單獨設定的高風險工具」的全域預設下拉（標準／每次詢問／自動）。
- 依類別分組（電腦操作、資料庫、知識庫、協作、Canvas），每個工具一列：工具名、一行說明、模式下拉（高風險：標準／每次詢問／自動／停用；低風險：標準／停用）；與預設不同的列標示「已自訂」，每列有「恢復預設」。
- 類別的總開關未開時，整組灰掉並說明「要先開啟〔分類〕」。
- **放寬警告**：把高風險工具（`computer_click`／`click_text`／`click_icon`／`type`／`key`／`batch`、`execute_query`、`spawn_tab`、`send_input`、`canvas_dispatch`）設成 `auto`，或把全域預設設成 `auto`，列下方顯示紅色說明（會做什麼、可能的後果，例如「AI 可能刪資料、送出訊息或付款，且不會再問你」），並跳出一次確認框，確認後才儲存。
- 唯讀工具設成 `auto` 不警告。
- 底線規則在畫面上用一小段文字說明（唯讀連線永遠拒絕寫入等）。
- zh-TW 與 en 都補，注意語系漂移測試。

## 相容性與風險

- 舊設定、舊版設定檔：全部 `standard`，行為與測試不變（**既有測試必須原樣通過**）。
- 風險 1：`always_confirm` 只開放給高風險工具，詢問量可控；畫面仍提示「每次呼叫都會跳出確認」。
- 風險 2：外部 MCP 客戶端常在背景呼叫，詢問框要把主視窗帶到前景（沿用 `TauriApprover` 的做法）。
- 風險 3：`computer_batch` 一次多步驟，`always_confirm` 只問一次；摘要要列出全部步驟，避免使用者看不全。
- 風險 4：模式表裡的工具名與實際工具不同步；用測試確保「工具清單中的每個工具名都有對應的類別與風險等級」。
- 風險 5：把全域預設設成 `auto` 影響所有未來新增的工具；新增工具時預設風險等級要保守標成 High，才會觸發警告。

## 測試

後端（`mcp_server`、`computer`、`canvas_tool`）：
- `mode_for` 優先序（工具設定 > 全域預設 > standard）；舊設定檔反序列化後全為 standard；不認得的工具名被忽略。
- `allowed_modes`／驗證：低風險工具設 `always_confirm`／`auto` 被拒或視為 `standard`；全域預設 `disabled` 被拒；未知工具視為高風險；每個實際存在的 MCP 工具都有分類（防止漂移）。
- 全域預設只影響高風險工具，不影響低風險工具。
- `pre_gate`：`disabled` 回錯且工具不在清單；`always_confirm` 會問並尊重允許／拒絕；無 GUI 時被拒；`standard`／`auto` 不問。
- 電腦操作：`auto` 略過首次授權與破壞性確認（用假 Approver 計次，確認一次都沒問）；`standard` 維持原行為；`always_confirm` 對高風險工具每次問；自己的視窗仍被拒。
- 資料庫：`auto` 在 `confirm_writes` 連線上直接寫入；`auto` 在 `read_only` 連線仍拒絕；企業政策上限仍生效；`always_confirm` 對 SELECT 也問（`execute_query` 是高風險工具）。
- 協作：`always_confirm` 時 `spawn_tab`／`send_input` 會問，`standard` 不問；分類總開關關著時工具模式無效。
- Canvas：`auto` 略過 `CanvasConfirm`，`standard` 維持。
- 稽核：模式變更與非電腦工具的 `auto`／`always_confirm`／`disabled` 呼叫寫入 `mcp_audit.jsonl`，電腦工具寫入 `computer_audit.jsonl` 並帶模式；`standard` 沒有新增紀錄。
- 每條新規則先證明測試會紅，並對關鍵規則做突變（例如拿掉唯讀連線檢查、讓 `disabled` 不過濾）。

前端：工具權限區塊的渲染、類別未開時灰掉、改模式寫入設定、放寬警告與確認框（取消則不儲存）、恢復預設、全域預設警告、zh/en 鍵齊全。

驗證：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`）、`npm run test`、`npx tsc -b`、`npx eslint` 改動檔。

## 跨平台

模式邏輯與設定都與平台無關；電腦操作本來就只在 macOS／Windows／Linux 各自的後端，行為差異不變。

## 已決定的問題

1. **全域預設：做。** 只能選標準／每次詢問／自動，只影響高風險工具；畫面用與逐工具同等級的警告。
2. **`always_confirm` 只開放給高風險工具**（12 個，見上）。低風險工具只有標準／停用。
3. **稽核檔名：** 不改 `computer_audit.jsonl`（不搬舊紀錄、不分家），MCP 的模式變更與非電腦工具的決定另寫 `mcp_audit.jsonl`。理由：電腦工具的每次呼叫本來就已記在 `computer_audit.jsonl`，全部併進同一檔會重複記錄；分檔也不需要遷移。

## 實作紀錄

### 與規格不同之處

- **把關放在共用的 `execute_with_mode`／`call_with_audit`**，不是各工具自己判斷；因此 AITerm 內建的 Ask AI 工具也遵守同一份模式設定（規格原本只談外部 MCP 路徑）。
- **放寬確認後立即儲存**：設定畫面確認放寬警告後馬上寫入，不需要另外按儲存。
- **`execute_query` 的編排放在 `db_ops::mcp_execute_query`**：模式、連線寫入管控與企業上限在同一處依序套用。
- **有效模式以 task-local 傳遞**，讓下游（電腦操作的授權與破壞性確認、資料庫寫入管控）讀到同一個結果，不重算。
- **新增 `mcp_tool_catalog` 命令**，前端用它取得工具清單、類別、風險與可選模式。
- **工具說明文字放在前端 i18n**（zh-TW／en），不由後端提供。
- **查證（Task 7）：** 只有 `mcp_tool_server_set_config` 會寫 `tool_modes`／`default_mode`；沒有整份設定儲存、匯入或企業政策能繞過 `modes::validate`。手改 `config.toml` 載入不經驗證，所以 `mode_for` 自己要安全：低風險工具的不合法模式視為標準（有測試）；`default_mode = "disabled"` 載入後，沒有個別設定的高風險工具會是停用（較嚴，非忽略），已用測試固定此行為。

### 尚未實機驗證

- macOS／Windows／Linux 上電腦操作「每次詢問」的詢問框。
- 授權框的 `tool` 種類在真實視窗的顯示。
- 外部 MCP 客戶端（如 Claude Code）實際呼叫被停用、每次詢問、自動的工具。
- `always_confirm` 在真實視窗彈出，並把主視窗帶到前景。
- 設定頁「工具權限」區塊在真實視窗的畫面。

### 已知限制

- `always_confirm` 的電腦操作工具遇到 AITerm 自己的視窗時，會先問一次再拒絕。
- 稽核每次呼叫都 append 時開關檔案，沒有常駐的檔案控制代碼。
- Agent 資料庫技能走的 `execute_query_counted` 原本就不經連線 guard，不受工具模式影響，屬既有行為。
