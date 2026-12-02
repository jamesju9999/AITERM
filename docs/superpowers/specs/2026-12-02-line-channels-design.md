# LINE 頻道（多個官方帳號）設計

日期：2026-12-02　建立在 `feat/line-cost-saving`（送達核心、用量）之上。

## 目標

讓問題收集可以接**多個 LINE 官方帳號**：每個專案可以接自己的官方帳號，來自該帳號的問題一律進那個專案，用該專案的資料夾與參考資料處理，再用同一個帳號回覆。同時維持現在「一個官方帳號、多個專案靠白名單分流」的行為，且**舊設定零遷移**。

## 現況

LINE 的埠號（`GlobalConfig.line_port`）、Channel secret（`line_channel_secret`）、access token（`line_channel_access_token`）全域只有一組；一個 webhook 路徑 `/line/webhook`；專案之間只靠白名單分流（同一來源在兩個專案白名單會被 `ambiguous_project` 丟棄）。送達核心的 token 池、outbox、用量、postback 都假設只有一個官方帳號。

## 設計：頻道為中心

「LINE 頻道」＝一個官方帳號（名稱＋Channel secret＋Channel access token＋webhook 路徑）。**專案只是選擇要接哪個頻道**，不自己存憑證。

### 規則

1. 設定裡有一份**頻道清單**。永遠有一個 `default` 頻道，它使用**既有的**憑證名稱（`line_channel_secret`、`line_channel_access_token`）與既有路徑 `/line/webhook`，所以舊設定不必遷移、行為不變。
2. 其他頻道：id 為 `[a-z0-9][a-z0-9-]{0,31}`（`default` 保留），憑證存鑰匙圈（server 版存其密鑰檔）為 `line_channel_secret:<id>`、`line_channel_access_token:<id>`，webhook 路徑 `/line/webhook/<id>`。
3. **每個專案設定多一個欄位 `line_channel`**（空字串＝`default`）。一個專案只接一個頻道；一個頻道可以被多個專案接。
4. **路由**：頻道收到事件時，候選專案＝「`line_enabled` 且 `line_channel` 等於這個頻道」的專案。只有一個候選時沒有歧義；有多個時沿用既有的白名單判斷與 `ambiguous_project`。所以**不需要另外的「固定專案」模式**：一個專案獨占一個頻道，自然所有事件都進它。
5. 白名單仍然有效（只允許名單內的使用者／群組），範圍縮到該頻道的候選專案。
6. 回覆、免費 token 池、待送 outbox、用量額度、花費排行，全部**以頻道為單位**（額度本來就是每個官方帳號各一份）。送出時由項目所屬專案的 `line_channel` 找到憑證。
7. 政策設定（等待多久才 push、群組門檻、警告百分比等）仍為全域一份，套用到所有頻道。

### webhook

- 同一個埠、多個路徑：`/line/webhook`（default）與 `/line/webhook/{channel}`。
- 流程：依路徑找頻道（不存在或未啟用 → 404）→ 用**該頻道自己的 secret** 驗 `X-Line-Signature`（驗不過 → 401，不讀 body）→ 解析事件 → 以該頻道的候選專案路由。LINE 後台的 Verify（空 `events`）回 200。
- 每個頻道在 LINE 後台填的 webhook 網址＝公開網址＋該頻道路徑；設定畫面顯示完整路徑並提供複製。

### 資料

- 頻道清單存 intake 設定（`store::set_setting("line_channels", json)`）：`[{id, name, enabled}]`（default 即使沒存也會被補上）。
- `Config.line_channel: String`（專案設定，`#[serde(default)]`）。
- 送達核心的資料表加一欄 `line_channel TEXT NOT NULL DEFAULT 'default'`：`line_tokens`（主鍵改為 `(line_channel, chat, token)`）、`line_outbox`、`line_members`、`line_usage`、`line_acks`。既有資料自動屬於 `default`（`ALTER TABLE … ADD COLUMN … DEFAULT 'default'`，主鍵變動用重建表遷移，需有測試保證舊資料保留）。
- 用量快取鍵 `line_usage_cache` 改為每頻道一份（`line_usage_cache:<channel>`，default 沿用舊鍵）。
- 為什麼資料表要有頻道欄：LINE 的 userId 是「每個 provider」各自一組，同一個人若同時加了兩個屬於同一 provider 的官方帳號，兩個頻道會出現相同的 `line:<userId>`；token 池若不分頻道，會拿頻道 A 的 token 去對頻道 B 送，被 LINE 以 400 退回而浪費。

### 設定畫面

- LINE 區塊新增「頻道」清單：新增／改名／停用／刪除；每個頻道有 secret 與 token 欄位（已設定只顯示「已儲存」）、**webhook 路徑與複製鈕**、「測試憑證」按鈕、該頻道的本月用量與花費排行。
- **刪除頻道**：若仍有專案接著它，拒絕並列出專案名稱。`default` 頻道不可刪除，但可停用。
- **測試憑證**：以該頻道的 token 呼叫 `GET /v2/bot/message/quota`（已查證的官方端點；200＝token 有效），不另外依賴未查證的端點。
- 專案設定新增下拉「接哪個頻道」（預設 default）。
- Server 連線模式：頻道清單與憑證由 server 保管，桌面版透過既有的 server API／client 讀寫，不在本機存。

### 安全

憑證仍不外傳（API 只回「已設定／未設定」）；每頻道自己的 secret 驗簽章；路徑裡的頻道 id 嚴格驗證格式；404 與 401 不洩漏「哪些頻道存在」以外的資訊（不存在與未啟用同為 404）。

### 相容性與風險

- 舊安裝：沒有頻道清單、專案沒有 `line_channel`＝全部屬於 default，行為與測試完全不變（**既有測試必須原樣通過**）。
- 風險：兩個專案接同一頻道且白名單重疊 → 仍是 `ambiguous_project`（既有行為）；刪除頻道前要檢查使用中；多頻道同時 restart 時埠號沿用全域 `line_port`。
- 不做：每頻道各自的埠號（用路徑區分即可）；每頻道各自的政策（全域一份）。

## 不納入

改變 AI 診斷與專案資料夾派送流程（本來就是每專案獨立）；其他管道（Email、Telegram）。

## 實作紀錄（2026-12-02）與實機驗證清單

**已實作並通過自動化測試（整個 workspace 全量）：** 頻道清單（`line_channels.rs`）、專案欄位 `line_channel`、送達核心與資料表的頻道維度（含舊資料庫遷移）、webhook 同埠多路徑（`/line/webhook` ＝ default、`/line/webhook/{id}`）、每頻道自己的 secret 驗簽章與候選專案限縮、頻道狀態與憑證測試、server 管理 API（`/v1/line/channels…`）、桌面命令（含連到 server 的 remote 模式）、設定畫面的頻道管理與專案的頻道選擇。

**與計畫不同之處**
1. 憑證相關桌面命令的 `channel` 參數是 `Option<String>`（Tauri 對缺少的 `String` 參數會直接拒絕），省略或空字串＝default。前端 `intakeLineSetCredentials(secret, token, channel?)`，`channel` 為第三個可選參數，只有非空時才帶進 invoke，所以 default 呼叫與舊版完全相同。
2. `listening` 的語意是「伺服器在跑 ∧ 頻道啟用 ∧ 已設 secret」。
3. `/line/webhook/default` 回 404（`default` 是保留字，只走舊路徑）。
4. 名稱快取（`line_names`）與未知來源（`line_unknown`）仍是全域，沒有頻道維度（同一個 userId 在不同頻道的名稱可能共用）。
5. `PATCH` 不存在的頻道回 400（核心回的是一般 Err），`POST …/test` 不存在的頻道回 404。
6. 前端只從 `intakeLineStatus().line_channels` 讀頻道，`intakeLineChannels()` 包裝存在但畫面沒用到。

**尚未實機驗證（需要兩個 LINE 官方帳號）**
1. 兩個官方帳號各填 `…/line/webhook` 與 `…/line/webhook/<id>`，LINE 後台的 Verify 都回 200。
2. 各自傳訊息進對應專案、回覆用對應帳號（確認 Authorization 用的是各自 token）。
3. 同一個人同時加了兩個屬於同一 provider 的官方帳號時，token 池不混用。
4. 刪除使用中的頻道被拒並列出專案名稱。
5. 舊的單一帳號安裝升級後不用任何操作、行為不變（建議在備份過的資料庫上驗證 `init` 的資料表遷移）。
