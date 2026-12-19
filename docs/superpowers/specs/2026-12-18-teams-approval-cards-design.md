# Teams 核准卡片（第一階段）設計

日期：2026-12-18　分支：`feat/teams-approval-cards`

## 目的

公司內大家都在 Teams 上協作。等人決定的事要能在 Teams 裡用卡片按鈕處理，不必打開 AITerm。桌面版與 server 版行為相同。

## 全案分四階段（同一套機制）

| 階段 | 內容 |
|---|---|
| 1（本文件） | 核准機制、核准人名單、送到審核頻道或核准人私訊、**外部提問是否處理**、**回覆草稿**（寄出／退回／卡片內修改／附件取消勾選）、退回必填原因、在 AITerm 處理時卡片同步更新 |
| 2 | 逾時提醒與升級、每日待辦摘要、請 AI 依指示重寫草稿 |
| 3 | Agent 中途問人（server 看板與桌面看板各接一次） |
| 4 | 合併、資料庫寫入、危險指令；高風險要兩位不同核准人 |

第 2–4 階段各自另寫規格；本文件只固定第一階段，並預留它們需要的欄位。

## 使用者看到的行為

### 設定（專案設定 → Teams）

- **核准卡片**：關閉（預設）／送到審核頻道／送給核准人私訊。
- **審核頻道**：從「最近 @過 Bot 的頻道」清單選。清單裡沒有的頻道：在那個頻道 @Bot 說一句話後按「重新整理」。
- **核准人**：從「跟 Bot 互動過的人」清單選（Teams 帳號），每人一列，第四階段才用到「可核准高風險」勾選。每人旁邊標出「可收私訊／還沒跟 Bot 說過話」。
- 卡片走專案選的 Teams Bot。專案不收 Teams 提問也可以開核准卡片（只要選了 Bot）。

### 哪些題目會出卡片

不論題目從哪個管道來（Email、LINE、Telegram、網頁表單、Teams）：

- **待核准**（`pending`）：外部提問等人決定要不要交給 AI。
- **待寄出的草稿**（`draft`，產生後靜置 6 秒，避免和自動寄出互搶）。

只為狀態在最近 24 小時內變成待處理的題目出卡片，開啟功能時不會把舊題目一次灌進頻道。

### 卡片

待核准卡片：

```
📋 待核准｜範例科技　　　　　　　　　　Email・外部
王小明 <wang@example.com>　　　　　　　 12/18 14:20
主旨：VPN 連不上
內容：VPN 連不上，錯誤代碼 809……（最多 600 字）
附件：2 個
[ 核准處理 ]  [ 退回 ▾ ]
```

回覆草稿卡片：

```
✉️ 回覆待寄出｜範例科技　　　　　　　　LINE・外部
提問：VPN 連不上……（最多 300 字）
AI 回覆草稿：（全文，最多 4000 字）
附件：☑ vpn-setup.pdf　☑ step1.png
[ 寄出 ]  [ 修改後寄出 ▾ ]  [ 退回 ▾ ]
```

- 「退回 ▾」展開一個必填的原因欄位與「確認退回」。
- 「修改後寄出 ▾」展開一個預填草稿的多行文字框與「寄出修改後的內容」。草稿超過 4000 字時不提供，改提示到 AITerm 修改。
- 附件勾選框預設全勾；取消勾選的附件在寄出前移除。

處理後所有送出的卡片（頻道一張，或每位核准人各一張）原地更新成結果，按鈕移除：

```
✅ 張經理 於 12/18 14:32 核准處理
↩️ 張經理 於 12/18 14:32 退回：「不是我們的服務範圍」
✉️ 張經理 於 12/18 14:35 已寄出（修改過）
ℹ️ 已在 AITerm 處理（目前狀態：已寄出）
⚠️ 寄出失敗：……（按鈕保留，可再按）
```

### 誰能按

- 按的人的 Entra object id（`from.aadObjectId`）必須在該專案的核准人名單，且租戶在允許清單內。否則卡片不變，只有按的人看到一則提示「你不在這個專案的核准人名單」（invoke 回應類型 `application/vnd.microsoft.activity.message`）。
- 不在名單的人按、過期的卡片按（題目已處理、卡片版本舊了），都不會改任何東西。

## 架構

新模組都放 `aiterm-intake-core`，兩個宿主只接線。

### 1. 認得頻道與人（`teams_directory`）

每個通過驗證的 Teams activity（訊息或按鈕），在解析前記下：

- `teams_seen_channels(bot, channel_id, team_id, team_name, channel_name, service_url, tenant, last_at)`：頻道 activity 才記。
- `teams_people(bot, aad, user_id, name, service_url, tenant, personal_conv, last_at)`：`user_id` 是 `from.id`（`29:…`），私訊時另記 `personal_conv`。

只記 Teams 自己送來的資料，不呼叫 Graph。

### 2. 核准請求與卡片（`approvals`）

```sql
approval_requests(
  id TEXT PRIMARY KEY, kind TEXT, target_id TEXT, project_id TEXT,
  status TEXT,            -- open / done / cancelled
  version INTEGER,        -- 每次卡片內容變更 +1；按鈕帶版本，舊的不算數
  outcome TEXT, decided_by TEXT, decided_name TEXT, decided_at INTEGER, reason TEXT,
  last_error TEXT, created_at INTEGER)
approval_cards(request_id, bot, service_url, conversation_id, tenant, message_id,
  PRIMARY KEY (request_id, conversation_id))
```

`kind` 第一階段有 `item_dispatch`、`item_reply`。同一題同一種同時只有一筆 `open`。

### 3. 同步迴圈 `approvals::tick`（每 3 秒，模式同 `notices::tick`）

1. 對開了核准卡片的專案，替符合條件的題目建立請求。
2. 題目已不在對應狀態（在 AITerm 被處理、刪除、自動寄出）→ 請求標成 `done`、`outcome=handled_elsewhere`，更新所有卡片。
3. 還沒送出卡片的請求 → 送出：
   - 頻道：`POST {serviceUrl}/v3/conversations`，`isGroup: true`、`channelData.channel.id`，在審核頻道開一則新貼文。
   - 私訊：有 `personal_conv` 直接送；只有 `user_id` 時先 `POST /v3/conversations`（`members: [{id: user_id}]`、`tenantId`）建立一對一對話再送；兩者都沒有就略過此人，並在設定頁標示。
   - 失敗寫進 `last_error`，下一輪重試，至多每 5 分鐘一次。

### 4. 按鈕（Adaptive Card 1.4 `Action.Execute`）

- Teams 送 `type: "invoke"`、`name: "adaptiveCard/action"`，`value.action.verb` 與 `value.action.data = {req, v}`；`replyToId` 是卡片那則訊息。
- `POST /teams/messages` 走同一套驗章、租戶檢查、去重；`invoke` 不進開題流程，同步處理並回 `200` ＋ `{"statusCode":200,"type":"application/vnd.microsoft.card.adaptive","value":<新卡片>}`。
- 處理順序：找到請求 → 檢查核准人 → 檢查 `open` 且版本相符 → 以 `UPDATE … WHERE status='open' AND version=?` 搶下（同時按兩次只有一次生效）→ 執行。
- 回應：搶下後的結果一律另外用更新訊息（`PUT …/activities/{messageId}`）改寫**所有**卡片，invoke 回應本身也帶新卡片給按的人。核准、退回很快，直接回結果卡。寄出可能要上傳檔案：先回「寄出中…」卡片，背景寄完後再用 `PUT /v3/conversations/{id}/activities/{messageId}` 更新所有卡片；寄出失敗就把請求放回 `open`、版本 +1，卡片顯示錯誤並保留按鈕。

| 動詞 | 動作 |
|---|---|
| `approve` | `pending → queued` |
| `reject` | `pending → rejected`；原因必填 |
| `send` | 依勾選移除附件後寄出草稿 |
| `edit_send` | 先存修改後的草稿，再寄出 |
| `reject_reply` | 草稿不寄，題目 `draft → rejected`；原因必填 |

`reject_reply` 需要在 `store` 新增 `draft → rejected` 的轉換。草稿帶著待合併的程式分支時，第一階段只退回回覆、不動分支（合併屬第四階段）。

### 5. 宿主介面

```rust
#[async_trait]
pub trait ApprovalHost: Send + Sync {
    async fn approve(&self, item_id: &str, by: &Approver) -> Result<(), String>;
    async fn reject(&self, item_id: &str, by: &Approver, reason: &str) -> Result<(), String>;
    async fn send_reply(&self, item_id: &str, by: &Approver) -> Result<(), String>;
    fn changed(&self);
}
```

- server：呼叫與 `/v1/items/{id}/approve|reject|reply` 相同的處理，稽核寫 `Teams:張經理`，推播變動。
- 桌面：呼叫與 `intake_approve` 等命令相同的處理，發 `CHANGED_EVENT`。連到 server 時桌面不收按鈕也不送卡片（由 server 負責）。
- 退回原因寫進題目的錯誤欄（「已由張經理在 Teams 退回：…」），桌面清單看得到。

### 6. 設定與 API

- `Config` 新增：`teams_approval`（`off`／`channel`／`personal`）、`teams_approval_channel`、`teams_approvers: Vec<{address, name, high_risk}>`，舊設定讀進來是關閉。
- `teams_server::wanted` 改為：有專案收 Teams 提問**或**開了核准卡片，就要開監聽。
- server 新增 `GET /v1/teams/seen-channels`、`GET /v1/teams/people`；桌面新增對應命令。

## 錯誤與邊界

- Bot 沒加進審核頻道所在的 Team → 送卡片 403，寫 `last_error`，設定頁顯示「最近送出失敗：Bot 不在這個頻道的團隊裡」。
- 題目在 AITerm 被刪除 → 請求取消，卡片改「題目已刪除」。
- 審核頻道的成員都看得到題目與草稿內容，設定頁提醒用私人頻道。
- 桌面版沒開或通道斷線時按按鈕，Teams 會顯示它自己的錯誤；之後桌面版開起來，下一輪會把卡片更新成正確狀態。

## 測試

- 核心單元測試：卡片 JSON、invoke 解析、核准人與版本檢查、同時按兩次只生效一次、各狀態轉換、迴圈建立與收尾請求（假 TeamsApi）、主動開對話（wiremock）。
- server 整合測試：簽章過的 invoke 走完核准、退回、寄出，回傳卡片與稽核紀錄正確；不在名單的人被拒。
- 桌面測試：宿主接線與 `wanted` 的監聽開關。
- 前端：設定區塊的三種模式、清單、提示文字。
- 實機：用 `aiterm-test-bot` 在「管理」頻道與私訊測核准、退回、修改後寄出、附件取消勾選，以及在 AITerm 處理後卡片同步更新。

---

# 第二階段：提醒、升級、每日摘要、請 AI 重寫

### 設定（專案）

| 欄位 | 預設 | 說明 |
|---|---|---|
| `teams_approval_remind_mins` | 60 | 卡片等這麼久沒人處理就提醒一次，之後每隔同樣時間再提醒，最多 3 次；0＝不提醒 |
| `teams_approval_escalate_mins` | 0 | 等這麼久就把卡片私訊給升級名單；0＝不升級 |
| `teams_approval_escalate_to` | 空 | 升級名單（從 Bot 見過的人選）；他們也能按這張卡片 |
| `teams_approval_digest` | 空 | 每天幾點（`HH:MM`，宿主電腦的時區）送一張「還在等的卡片」摘要；空＝不送 |

### 提醒

- 頻道：在卡片那則貼文底下回覆「⏰ 這張卡片已等 N 分鐘」，並 @核准人（用 Entra object id 提及）。
- 私訊：在每位核准人的私訊送同一句話（不 @）。
- 送不出去只記 log，不影響卡片。

### 升級

到時間就把同一張卡片私訊給升級名單裡收得到私訊的人，只做一次；之後所有卡片一起更新。

### 每日摘要

到了設定時間、當天還沒送過、而且有還在等的卡片，就送一張摘要卡（每列：種類、提問者、主旨、已等多久），送到和核准卡片相同的地方。

### 請 AI 重寫

- 草稿卡片多一個「請 AI 重寫 ▾」：展開必填的「要怎麼改」欄位。
- 按下後題目從 `draft` 回到 `queued`，題目記下修改指示與原草稿（`revise_note`）；派給 AI 時提示詞附上「人員要求修改：…」與原草稿，請它重寫完整回覆。三種處理方式（桌面分頁、server 自動處理、桌面領 server 的題目）都用同一個 `dispatcher::build_prompt`，所以都會帶到。
- 卡片改成「🔁 張經理 要求 AI 重寫：…」；新草稿出來後會出一張新卡片。
- 題目處理完成時清掉 `revise_note`。

---

# 第三階段：Agent 中途問人

- Agent 用 `ask_human` 提問時，開了核准卡片的專案會在 Teams 出一張「❓ Agent 需要你決定」卡片：問題、背景、Agent 的建議，每個選項一個按鈕（最多 5 個），另有「自己回答」可寫任意文字。
- 問題來源由宿主提供（`approvals::Apis::open_questions`／`question`），回答也交給宿主（`ApprovalHost::answer_question`）：
  - server：共用資料庫的 `board_questions`；回答等同在管理畫面回答（`answered_by = Teams:姓名`、`answered_via = teams`、稽核 `board.question.answer`），Telegram 上的同一題也會改成已回答。
  - 桌面：各看板專案的 `tasks.db`；回答走 `commands::questions::deliver_answer`（和 App 收件匣、Telegram 相同：送回提問的 Agent 分頁或掛著等的請求）。這段只有正式 App 才有，於 `setup` 掛上；Agent 沒在等時，卡片顯示錯誤並保留按鈕。
- 在 AITerm 或 Telegram 回答後，卡片改成「已在 AITerm 回答：…」；問題被取消（卡片結束）則顯示已取消。
- 提醒、升級、每日摘要同樣適用（摘要列為「Agent 提問」）。

---

# 第四階段：高風險動作與兩人核准

- 核准人多一個「可核准高風險」勾選；專案多一個 `teams_approval_two_person`（預設關）。
- 高風險關卡（宿主以 `Apis::open_gates`／`gate` 提供，`ApprovalHost::decide_gate` 執行）：
  - server：題目的程式修改待合併（`merge_state = pending`，退回＝丟棄分支，與管理畫面共用 `routes_data::decide_merge`）、看板合併卡（全部模組通過後；只能核准，退回請在 AITerm）、資料庫寫入（`board_db_queries.decision = pending`；Agent 那邊原本就在輪詢這個欄位）。
  - 桌面：資料庫寫入核准本來就是一個選項為「核准執行／拒絕」的 Agent 問題，沿用第三階段的卡片，標成高風險。
- 只有勾了「可核准高風險」的人能按高風險卡片。開了兩人核准時，第一位按「核准」只記一票、卡片顯示「已核准：張經理；還需要 1 位」；第二位不同的人按了才執行（舊卡片也算數，因為內容不會變）。同一人按兩次不算兩票；任一位退回就退回。
- 稽核記錄的身分是所有核准人（例如 `Teams:張經理+林技術長`）。
- **不在範圍：危險指令。** 目前兩邊都沒有「掛著等人核准」的危險指令關卡（桌面是在畫面上即時確認、執行模式決定），所以沒有東西可以搬到 Teams；之後若要做，需要先把確認改成可以等待的關卡。

---

## 實測紀錄（2026-12-19）

用臨時程式（暫存資料庫、`aiterm-test-bot`、`aiterm.ngrok.app` → 8321）在「管理」私人頻道實測，審核頻道就是同一個頻道：

- 頻道 @Bot 的外部提問 → 審核頻道出「待核准」卡片 ✅
- 按「核准處理」：invoke 16 ms 回新卡片，題目進入待處理，卡片改為已核准 ✅
- 草稿卡片「請 AI 重寫」：指示帶進下一輪、舊卡片改為「要求 AI 重寫」、新草稿出新卡片 ✅
- 「修改後寄出」：修改內容存進草稿後寄出，回覆回到原貼文底下，卡片改為「已寄出（修改過）」✅
- 「退回」並填原因：題目退回、原因寫進錯誤欄、卡片更新 ✅
- 頻道 activity 沒帶 team／channel 名稱：已改成記下 Bot 最近在該頻道收到的一句話，設定頁顯示「最近有人在這裡說「…」（時間）」讓人認出頻道。

未實測：私訊模式、提醒、升級、每日摘要、Agent 問題、高風險與兩人核准、server 版本身。
