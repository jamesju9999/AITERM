# server 支援派送目標（看板／Agent 協作桌布／系統連線）設計

日期：2026-12-05。分支 `feat/server-dispatch-routes`。範圍由使用者決定：看板＋桌布＋系統連線，
卡片統一由 **server 編排器**執行；使用者授權自行設計並實作到完成。

## 問題

桌面版問題收集有「派送目標」（`config.route`：終端機分頁／看板／桌布／系統連線），server 完全沒讀這個欄位：
server 自己處理題目時永遠是「領題目 → 用 Claude Code 跑 → 存成回覆草稿」（`runner::tick_once`）。
另外發現 server 沒有「自動寄出回覆」：`reply_internal_auto`／`reply_external_auto` 只有桌面版讀，
server 的回覆只有人按「寄出」才會送（`routes_data` 的 send 路由）。

## 設計

### 1. 新設定欄位（只對 server 有意義）

`Config` 加兩個欄位，`#[serde(default)]`，舊資料與舊 server 完全相容：

- `server_route: ServerRoute`，`direct`（預設）｜`board`｜`canvas`｜`system`。
- `server_system_id: String`：`system` 路線用的 server 系統連線 id。

不重用桌面版的 `route`：它預設是 `board`，重用會讓既有已開自動處理的專案升級後行為被默默改掉。
`direct` ＝ 現在的行為（`runner` 直接處理）。連到 server 時畫面改綁這兩個欄位，桌面本機模式仍綁 `route`。

### 2. 共用核心 `aiterm-intake-core::intake_route`（新模組）

把桌面 `src-tauri/src/intake/board.rs` 裡**純函式**搬進核心，桌面改成 `pub use` 同名匯出，桌面測試不動：
`card_title`、`card_body`、`bug_body`、`question_body`、`ask_question`、`compose_reply(_by)`、
`strip_done_marker`、`PRIVACY_NOTE`。server 與桌面共用同一份文字與規則。

核心另有 server 用的資料庫操作（卡片與題目同在 `pools.intake`，所以能在同一個連線裡處理）：

- `route_to_card(pool, item, plan) -> Result<card_id>`：建卡、（需要時）指派 Agent、`mark_on_board`；
  任何一步失敗就刪掉剛建的卡，不留孤兒卡（同桌面 `finish_route`）。
- `settle(pool, item) -> Settled`：看 `on_board` 題目對應的卡片：
  卡片不存在→`return_from_board`；還沒 `done`→`Waiting`；`done`→用卡片的 `outcome`／`ai_summary`／
  `error_message` 組回覆（`compose_reply_by`）→`finish_from_board`→`Drafted { success }`。
- `pick_agent(agents, loads, filter)`：負載最低、同負載先建立的先選（同桌面 `pick_bug_assignee`）。

### 3. 三條路線的卡片形狀（server 編排器只跑「有指派 Agent 的卡」）

| 路線 | 建什麼 | 指派 | 審查鏈 |
|---|---|---|---|
| `board` | 一般卡（label「問題收集」），要改程式＝實作內文，提問＝唯讀內文 | 最閒的 coder；**沒有 coder 就不指派**（留在共用看板，由成員桌面認領，同現行 server 看板機制） | `module_override=true`：不走審查 |
| `canvas` | 要改程式→bug 卡；提問→問答卡 | 最閒的 coder（bug 卡走專案的審查鏈）；提問卡 `module_override=true` | bug 卡有審查者就審 |
| `system` | 一般卡，內文用 `system_goal` 的規則（請求是外部寄件者寫的，當作待辦） | 裝了 `server_system_id` 的 coder；沒有就失敗退回「待派送」並寫明原因 | `module_override=true` |

分類（要改程式／提問）沿用 `classify::classify(st.ai, …)`；沒設 AI 或失敗＝保守當「要改程式」（同桌面）。
外部客戶的題目一律提問（唯讀）：`handling` 設定與 `level` 規則照 `runner::decide_mode`。

要建卡的題目：`list_unrouted`（`pending`／`queued` 且 `kind IS NULL`）；`queued`＝自動派送→卡進排隊欄；
`pending`（手動）→卡留規劃欄，由人移到排隊欄才會被編排器領。

### 4. server 路線掃描 `routing.rs`

`runner::tick_once` 對每個「開了自動處理且啟用」的專案依 `server_route` 分流：

- `direct`：既有流程，不變。
- 其他：`routing::route_project(st, pid, cfg)`：建卡 → 之後每輪對 `list_on_board` 的題目 `settle`，
  `Drafted` 後交給「自動寄出」。路線掃描不需要 Claude Code 可用（卡片由編排器執行，編排器自己檢查）。
  編排需要專案「Agent 協作」啟用（`orchestrator::enabled`）；沒啟用時卡片仍建立，狀態欄說明「編排未啟用」。

### 5. 自動寄出回覆（server 補齊）

`Drafted`（路線）與 `direct` 完成都走同一個 `auto_reply(st, item)`：依題目等級讀 `reply_internal_auto`／
`reply_external_auto`，**只有成功才自動寄**；失敗保留為草稿並在錯誤欄寫明（同桌面）。
寄出用既有 `reply::send`（LINE 省費、等待免費通道等邏輯不動）。預設值不變（外部預設不自動）。

### 6. 畫面

- 連到 server 時「派送目標」選單：`直接處理（預設）／看板／Agent 協作／系統連線`（拿掉「終端機分頁」），
  綁 `server_route`；選系統連線時多一個 server 系統下拉（綁 `server_system_id`）。
- 「由 server 自動處理這個專案的題目」搬到左側「派送與回覆」卡片，排在派送目標旁，字體與其他欄位一致；
  「修復驗證」卡只留測試指令與逾時。
- server 版本檢查：`/v1/status` 已有版本；低於 0.12.0 的 server 隱藏新選項並提示「請更新 server」。

### 7. 相容與安全

- 欄位 `serde(default)`；舊桌面連新 server、新桌面連舊 server 都不壞。
- 卡片內文照桌面規則包進不可信區塊、附參考資料夾提示；`PRIVACY_NOTE` 保留（回覆會寄給提問者）。
- 回覆一律過 `filter::redact`（現有）。
- 路線掃描全程不改題目以外的資料；失敗都 `return_from_board`／`fail` 回「待派送」並寫原因。

### 8. 測試

- 核心：`route_to_card` 成功／失敗不留孤兒卡、已被領走；`settle` 的 Waiting／Drafted（成功、失敗、已取消）／卡片消失；
  `pick_agent` 負載與平手；內文函式搬移後桌面既有測試仍綠。
- server 整合（`tests/dispatch_routes.rs`）：三條路線各一個「題目→卡→（測試端直接把卡標成完成）→草稿」；
  沒有 coder、系統連線沒人裝、編排未啟用的退回；`direct` 行為不變；自動寄出只在成功且勾選時送。
- 桌面：`IntakeView` 測試：連 server 時選單內容、系統下拉、舊 server 隱藏。

### 不做（YAGNI）

桌布「提問」是否另開專門的問答卡類型（server 沒有，用 `module_override` 的一般卡）；
桌面本機模式不變；不改 server 編排器的派工邏輯。
