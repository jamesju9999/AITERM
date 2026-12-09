# 問題處理的 Claude 可以呼叫 MCP 伺服器（第三方＋aiterm-tools）設計

日期：2026-12-09　狀態：使用者已審閱；桌面版範圍預設縮成資料庫＋知識庫已確認（使用者沒開過協作／電腦操作／Canvas 開關）；server 知識庫尚未決定，本規格不做

## 問題

問題處理（intake）收到提問後會呼叫 Claude CLI 處理。使用者希望 Claude 處理問題時能呼叫 MCP 伺服器，包含第三方伺服器（GitHub、Jira、搜尋、檔案系統、公司內部伺服器…）與 AITerm 自己的 `aiterm-tools`，**桌面版與 server 兩邊都要**。

## 現況（已查證）

| | 桌面版 | Server |
|---|---|---|
| 怎麼呼叫 Claude | 派進「已登記給問題處理的終端機分頁」，分頁裡是使用者自己的 `claude` | `claude -p`（`runner.rs`），`--permission-mode dontAsk` ＋ `--allowedTools` 白名單 |
| `aiterm-tools` | **已帶入**：登記分頁時寫出 `AITERM_CLAUDE_MCP` 指向的設定檔，shell 的 `claude` 函式追加 `--mcp-config`；整個工具伺服器（資料庫、知識庫、協作；電腦操作與 Canvas 若在設定中開啟也包含）都可呼叫（2026-12-08 規格） | **沒有**。server 有自己內建、僅本機、單次執行 token 的 MCP 端點（`dbmcp.rs`）：`aiterm-db`（資料庫）、`aiterm-systems`（系統連線）、`aiterm-ask`（`ask_human`）；沒有知識庫、協作、電腦操作、Canvas |
| 第三方 MCP 伺服器 | 沒有管理機制；只有使用者自己 `claude mcp add` 的才會被用到 | **沒有**。只要附掛任何 MCP 就會加 `--strict-mcp-config`，server 主機上其他 MCP 設定不會載入；且 `dontAsk` 下沒在 `--allowedTools` 的工具一律被拒 |

另外：桌面版「設定 → MCP 伺服器」已有完整的第三方伺服器清單（`McpServerConfig`：stdio／http／sse、指令、參數、環境變數、網址、標頭），但只供 Ask AI 用，與問題處理無關。

## 目標

1. **第三方 MCP 伺服器**：管理員管理一份伺服器清單；**每個專案選擇**問題處理的 Claude 可用哪些；執行時自動附掛。桌面版與 server 都做。
2. **`aiterm-tools`**：
   - 桌面版：維持現有帶入，並補上**範圍控制**（見下，現在是整個工具伺服器全給）。
   - Server：資料庫、系統連線、問人三個內建工具已有；知識庫等不在 server 上，見「範圍決定」。
3. 預設都不開：沒有勾選的專案行為與現在完全一樣。

## 不做

- 「呼叫寫入類工具時等管理員核准」（需要中間代理攔截 `claude -p` 的工具呼叫，成本高，列為第二階段）。
- 讓外部客戶端連 server 的 MCP 端點（server 的內建端點仍只聽本機）。
- 同步桌面版本機的伺服器清單到 server（兩邊清單各自獨立）。
- 把 server 的知識庫做出來（server 目前沒有知識庫；另開規格）。

---

## A. 第三方 MCP 伺服器

### 資料

- **伺服器清單**（全域，不屬於專案）：每筆 `{ id, name, enabled, transport(stdio|http|sse), command, args, env, url, headers, tools }`，欄位沿用桌面版 `McpServerConfig`。`tools`（可選）：`{ mode: "all" | "allow" | "deny", names: [...] }`，預設 `all`。
  - 桌面版：清單就是既有的 `AppConfig.mcp_servers`（只新增 `tools` 欄位，`#[serde(default)]`）。
  - Server：存 intake 設定鍵 `mcp_servers`（JSON）；**env 值與 headers 值屬於祕密**，不寫在 JSON 裡，改存祕密庫（鍵 `mcp_server:<id>:env:<NAME>`、`mcp_server:<id>:header:<NAME>`），清單 API 只回「已設定」，不回值。
- **專案設定**：`Config.mcp_servers: Vec<String>`（`#[serde(default)]`，伺服器 id；沒選＝空）。放在 `aiterm-intake-core` 的 `Config`，與 `db_conns` 同一層，桌面與 server 共用。刪除伺服器時一併從所有專案的選擇移除（比照 `forget_db_conn`）。
- id 規則：`[a-z0-9][a-z0-9-]{0,31}`，**名稱即 Claude 看到的伺服器名**，工具名會是 `mcp__<id>__<tool>`；不可與內建保留名衝突（`aiterm-tools`、`aiterm-db`、`aiterm-systems`、`aiterm-ask`、`playwright`）。

### Server 執行時（`runner.rs`）

1. 為這次執行把「專案選到、且啟用」的伺服器寫進 `--mcp-config` 檔（與現有 `attach.mcp_configs` 同一機制；檔含祕密，0600、執行完刪除）。
2. `--allowedTools` 追加：
   - `tools.mode=all`（預設）：`mcp__<id>`（放行整個伺服器，**功能不打折，包含寫入類工具**）。
   - `allow`：只追加 `mcp__<id>__<tool>` 各項。
   - `deny`：追加 `mcp__<id>`，並在 `--disallowedTools` 追加被排除的 `mcp__<id>__<tool>`。
3. 已有的 `--strict-mcp-config` 行為不變（只認我們給的設定檔），所以不會誤載入 server 主機上其他來源的 MCP。
4. 啟動失敗（伺服器起不來、網址連不上）：Claude 自己會回報該伺服器不可用，不應讓整張卡失敗；卡片活動記錄寫一行原因。
5. 稽核：新增／修改／刪除伺服器、專案勾選變更、每次執行附掛了哪些伺服器（只記 id，不記祕密）。

### 外部提問者（重要）

server 現在對資料庫的做法是：**外部等級的提問者一律唯讀**（`skills.rs::intake_db_mode`，理由：外部內容可能含提示詞注入，不能讓外人的一句話觸發寫入）。第三方 MCP 伺服器（預設放行包含寫入類工具）必須遵守同樣原則：

- 專案新增設定 `Config.mcp_external: bool`（預設 **false**）。
- `false`：**只有內部等級的提問者**才會附掛第三方伺服器；外部提問者的那次執行完全不附掛（和沒選一樣）。
- `true`：外部提問者也附掛；畫面在這個開關旁用紅色警告說明風險（外人的提問可能讓 Claude 使用這些伺服器的寫入類工具），建議同時用 `tools` 的 allow／deny 限縮。
- 附掛點：`SkillCtx::for_intake`（server 自己處理題目時）依 `item.sender_level` 決定；Agent 卡片（`prepare_with`）沒有提問者等級，視同內部，依 Agent 所屬專案的選擇附掛。
- 桌面版：設定檔是「每個分頁」而不是「每個題目」，無法依題目等級切換；桌面分頁是使用者自己的互動式 Claude（有自己的權限詢問），所以桌面版**不套用**此開關，並在畫面註明「只對 server 生效」。

### 桌面版執行時

- 問題處理分頁登記時，沿用既有的 `AITERM_CLAUDE_MCP` 設定檔，內容除了 `aiterm-tools` 外，**追加專案選到的第三方伺服器**（以 `claude --mcp-config` 的格式：stdio 為 `command/args/env`，http／sse 為 `type/url/headers`）。專案變更選擇時，重寫已登記分頁的檔案（比照換埠重寫）。
- 桌面版分頁是互動式 Claude（使用者自己的權限模式），工具權限由 Claude 自己的詢問機制處理，`tools` 的 allow／deny 在桌面版不生效；畫面上標示「只對 server 生效」。
- 連到 server 時，專案設定（含 `mcp_servers` 選擇）在 server 上；伺服器清單也是 server 的（桌面版 UI 讀寫 server API）。本機模式用本機清單。

### 安全

- **只有管理員能新增、修改、刪除伺服器**（server 與連 server 的桌面版）；專案選擇的權限沿用資料庫連線勾選的權限（實作時確認並寫入測試）。
- **stdio 等於在 server 主機執行任意指令**：新增／修改時畫面明確警告，稽核紀錄標明 transport；管理員要自行確保主機上有該指令。
- **http／sse**：server 主機會去連該網址（可能是內網）；畫面提醒管理員確認網址可信。標頭 token 存祕密庫，API 與畫面不回值。
- 預設每個專案一個都不選；新增伺服器不會自動開給任何專案。
- 問題處理的提問可能來自外部人員（提示詞注入風險）：伺服器選擇是專案層級的最小授權；`tools` 的 deny 可用來排除危險工具。畫面在勾選時說明「這個專案收到的提問可能讓 Claude 使用這些工具」。

---

## B. `aiterm-tools`

### 桌面版：範圍控制（新）

現在登記的分頁拿到的是**整個** `aiterm-tools`：資料庫、知識庫、分頁協作，若使用者在 MCP 工具伺服器設定開了電腦操作或 Canvas，也一併包含。這代表外部人員的提問經由提示詞注入，理論上可能讓 Claude 操作使用者電腦。

改為**每個專案選擇要給問題處理的工具範圍**（`Config.mcp_tools_scope: Vec<String>`，類別沿用 `mcp_server::modes::category`：`database`、`knowledge`、`coordination`、`computer`、`canvas`；**預設 `database` ＋ `knowledge`**）。

- 實作：問題處理登記時使用**另一個 token**（範圍 token）；工具伺服器依 token 的範圍過濾 `list_tools` 並在呼叫時拒絕範圍外的工具。原有的完整 token（手動 `claude mcp add`、其他用途）不受影響。
- 這是**行為變更**：舊的登記分頁原本拿到全部，升級後預設縮成資料庫＋知識庫。更新說明要明講；需要協作／電腦操作的專案可以在專案設定勾回來。
- 與「每個 MCP 工具的執行模式」（另一個進行中的功能）疊加：範圍決定「看得到哪些類別」，模式決定「這個工具要不要問」，兩者都要通過。

### Server：範圍決定

Server 目前有的對等能力（資料庫、系統連線、問人）已經在每次執行自動附掛，不需新功能。知識庫、分頁協作、電腦操作、Canvas 依賴桌面端資源（本機知識庫、終端機、螢幕），**server 上沒有對應物，本規格不做**。若要讓 server 的問題處理使用知識庫，需要先在 server 上建立知識庫（另開規格）；第三方 MCP 伺服器（例如檔案系統、搜尋、內部知識庫伺服器）可以暫時補上這個需求。

---

## 設定畫面

- **MCP 伺服器卡片**（server 管理頁，管理員；本機桌面版沿用「設定 → MCP 伺服器」）：清單、新增／編輯／刪除、啟用開關、transport 選擇、對應欄位、工具限制（全部／只允許／排除＋工具名清單）、stdio 警告。已設定的祕密只顯示「已儲存」。
- **專案設定「MCP 伺服器」區塊**：伺服器核取清單（空清單時顯示說明與連結）、選取時顯示風險說明；桌面版另有「aiterm-tools 範圍」核取（五個類別，預設資料庫＋知識庫）。
- zh-TW 與 en 都補，注意語系漂移測試。排版先用暫時 harness 截圖檢查。

## 資料遷移與相容性

- 全部新欄位 `#[serde(default)]`，舊設定檔、舊資料庫自動相容；沒選任何伺服器的專案行為不變。
- 唯一的行為變更：桌面版問題處理的 `aiterm-tools` 預設縮成資料庫＋知識庫（見上）。
- 舊版桌面連新版 server：沒有新 API 時以 `too_old` 轉成升級提示；新版桌面連舊版 server 同。

## API（Server）

- `GET/POST /v1/mcp-servers`、`PATCH/DELETE /v1/mcp-servers/{id}`（寫入限管理員；回應不含祕密）、`PUT /v1/mcp-servers/{id}/secrets`（設定 env／header 祕密）。
- 專案設定沿用現有設定端點（`mcp_servers`、`mcp_external`、`mcp_tools_scope` 欄位；儲存時驗證 id 都存在且啟用、不含保留名）。
- 桌面 Tauri 命令對應，連 server 時以 `remote_or!` 轉發。

## 測試

- 核心：`Config.mcp_servers` 序列化相容；刪除伺服器時從專案選擇移除；id 驗證與保留名；`tools` 三種模式產生的 `--allowedTools`／`--disallowedTools`（單元測試，字串精確比對）；設定檔內容（stdio／http／sse 三種格式正確、不含不該有的祕密外洩到 API）。
- Server：非管理員寫入被拒；祕密不從 API 回傳；專案選了伺服器時 `claude -p` 的參數包含 `--mcp-config` 與對應 `--allowedTools`，沒選時與現在完全相同（既有測試原樣通過）；停用的伺服器不附掛；執行後 mcp-config 檔被刪除且權限 0600。
- 桌面：登記分頁時設定檔含選到的第三方伺服器（三種 transport）；專案變更選擇時重寫檔案；取消登記刪檔；範圍 token 只看得到範圍內的工具、範圍外呼叫被拒；舊 token 不受影響；`aiterm-tools` 預設範圍為資料庫＋知識庫。
- 前端：伺服器清單與專案區塊的渲染與互動、stdio 警告、祕密不回填、範圍核取、zh/en 鍵齊全。
- 每條新規則先證明測試會紅，關鍵規則做突變（例如讓範圍 token 看得到所有工具、讓祕密出現在清單回應）。
- 實機驗收：server 上掛一個 http 與一個 stdio 的第三方伺服器，專案選取後卡片的 Claude 真的能呼叫其工具；桌面版登記分頁後能呼叫；範圍縮小後協作工具真的看不到。

## 風險與開放問題

1. **stdio 在 server 主機執行指令**：以管理員限定、警告、稽核控管；不做沙箱。
2. **`allow`／`deny` 清單的工具名要使用者自己填**：v1 不自動探索工具清單（需要先啟動伺服器列出工具，可作為之後的改進）。
3. **桌面版範圍縮減是行為變更**（**已決定：預設縮成資料庫＋知識庫**）：已有使用者可能在問題處理分頁依賴協作工具；預設縮小是為了安全，可逐專案勾回。提問者（使用者本人）確認沒開過協作、電腦操作、Canvas 的開關，所以對他沒有實際影響；更新說明仍要寫明，給其他使用者。
4. **Server 知識庫**：本規格不做，是否另開規格？
5. **第二階段：寫入類工具等管理員核准**：目前只有「放行／排除」兩種；如需「核准」要做代理攔截。

---

## 實作紀錄

### 與規格不同之處

- **範圍 token 依請求驗證**：桌面 MCP 端點的範圍限制實作在 `mcp_server/scope.rs`，每次請求都依 token 的範圍檢查工具；範圍外的工具不出現在清單、呼叫也被拒。舊 token 不受影響。
- **工具伺服器沒開時仍寫設定檔**：桌面版即使 `aiterm-tools` 伺服器沒開，只要專案選了第三方伺服器，仍寫出只含第三方的設定檔。
- **桌面分頁以 `TabSelections` 傳遞**：登記分頁時，專案選到的伺服器與範圍用 `TabSelections` 帶進去，專案變更選擇時重寫檔案。
- **稽核**：server 每次附掛寫一筆 audit 表紀錄 `mcp.attach`（只有題目／卡片 id 與伺服器 id）。
- **Agent 卡片缺祕密警告**：寫進卡片活動記錄；問題處理的題目沒有活動記錄，只寫 log。警告只含伺服器 id 與鍵名。
- **停用伺服器的勾選規則**：已勾選的可以保留，新勾選停用的伺服器會被拒絕。
- **PATCH 移除鍵時一併刪祕密**：編輯伺服器時移除某個 env／header 鍵，對應祕密同時從祕密庫刪除。
- **前端卡片 props 設計**：`McpServersCard` 以 props 接收清單與操作回呼，桌面本機與連 server 共用同一張卡片。
- **`mcp_external` 在本機模式也顯示**，但標註只對 server 生效（桌面版問題處理分頁不套用外部提問者開關）。
- **本機專案區塊顯示條件**：專案設定的「MCP 伺服器」與「aiterm-tools 範圍」區塊依本機／連 server 模式決定顯示哪些欄位。

### 尚未實機驗證

- server 掛 http 與 stdio 各一個真實伺服器，真實 `claude -p` 載入並呼叫成功（卡片與題目）。
- 桌面版登記分頁後，第三方伺服器呼叫成功。
- 範圍縮小後，協作／電腦操作／Canvas 工具在 Claude 裡真的看不到。
- 兩個真實 Azure Bot、各平台電腦操作詢問框、設定與專案畫面在真實視窗的排版。

### 已知限制

- 「資料庫＋第三方同時存在」的附掛原本沒有單元測試覆蓋；已於 32dc1a79 補上（含突變驗證）。
- 範圍 token 只存在記憶體；前端關閉分頁時未必取消登記，行程重啟後 token 全部失效。
- 伺服器清單 upsert 是讀改寫，沒有加鎖；同時兩個管理員修改可能後者覆蓋前者。
- `tools` 的工具名要手填，不自動探索。
