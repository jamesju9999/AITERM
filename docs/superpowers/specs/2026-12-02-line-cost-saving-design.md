# LINE 回覆省費設計

日期：2026-12-02

## 目標

降低 LINE 官方帳號的月訊息額度消耗，同時不降低客戶服務的回覆品質。使用情境：一對一私訊與客戶群組都有；目前還沒有超額，所以以「軟性優化」為主，不做硬性上限。

## 現況與成本結構（已查證）

- 現在所有 LINE 回覆都走 `POST /v2/bot/message/push`（`line_server::push_to`），桌面版（`runtime::send_reply`）與 server 版（`aiterm-intake-server/src/reply.rs::send`）各自呼叫。
- 官方計費（`developers.line.biz/en/docs/messaging-api/pricing/`）：**push 計入訊息則數、reply 不計入**；「The number of messages is counted by the number of people you send a message to」，所以**私訊每次 1 則、群組每次＝成員數則**；一次請求最多 5 個訊息物件，只算 1 則（每人）。
- reply 的限制（官方 reference）：replyToken **只能使用一次**，且「must be used within one minute after receiving the webhook」，官方並說時限可能不預告變動，建議盡快使用。**每個 webhook 事件各有自己的 replyToken**；message、postback、follow、join 等事件都有。
- 現行流程「收到 → AI 診斷 → 草稿 → 人員確認或自動寄出」通常遠超過一分鐘，所以現在完全沒用到免費的 reply。
- 目前沒有任何用量統計，超額時才會從 LINE 收到 429。

## 範圍

納入：免費 reply 優先的送達階梯、借用聊天室最新 token、按鈕換新 token（第二期）、兜底 push 政策、合併送出、用量與預算顯示、不必要回覆的過濾。
不納入：改變 AI 診斷流程、改變白名單／路由規則、其他管道（Email、Telegram）。

**明確不做：任何用量、額度、費用資訊都不出現在 LINE 訊息裡**（不論傳給客戶或人員）。用量只顯示在 AITerm 自己的畫面與通知；也不提供「傳指令查用量」之類的 LINE 指令。唯一會出現在客戶 LINE 裡的系統文字，是第二期可關閉的「已收到／還在處理中」與按鈕。

## 設計總覽：送達階梯

人員確認草稿（或自動寄出）時，不再直接 push，而是交給「送達器」（`line_delivery`），依序嘗試，**越前面越便宜**：

| 層 | 方式 | 費用 | 期次 |
|---|---|---|---|
| 1 | 用觸發這題的那則訊息的 replyToken reply（token 年齡 < 55 秒） | 0 | 一 |
| 2 | 借用同一聊天室最近 55 秒內**任何人**發言所帶的 replyToken reply | 0 | 一 |
| 3 | 按鈕換新 token：收到訊息時先 reply「已收到」並附【查看回覆】按鈕；使用者點擊後用 postback 的新 token reply 答案 | 0 | 二 |
| 4 | 兜底 push（見下） | 私訊 1／群組＝人數 | 一 |

- **55 秒**是安全餘裕（官方是 60 秒且不保證）。常數 `TOKEN_TTL_SECS = 55`，以「本機收到 webhook 的時間」起算，不信任事件時間戳。
- **reply 的對象是聊天室**：群組裡任何人的 token 都可以回覆到該群組；reply 到群組不論成員幾人都不計費。
- **每個 token 只用一次**：用掉就標記，失敗（400 `Invalid reply token`）也視為已用完、換下一個來源。
- **兜底 push 政策**（每專案設定）：
  - 等待超過 `push_after_secs`（預設 600 秒）仍沒有免費 token 才進入兜底。
  - 私訊：直接 push（1 則）。
  - 群組：以 `GET /v2/bot/group/{id}/members/count`（官方：不限帳號類型，回傳不含官方帳號本身；room 用 `/room/{id}/members/count`）取得人數，**人數 ≤ `group_push_max_members`（預設 15）才 push**；超過則標成「需人員處理」並通知人員自己貼回群組，不 push。人數快取 1 小時；查不到人數時保守處理：視為超過門檻。
  - `push_after_secs = 0` 表示不等待（立刻 push，等同舊行為），`group_push_max_members = 0` 表示群組永不 push。

## 資料模型（intake 資料庫，`line_store` 擴充）

```
line_tokens   (chat TEXT, token TEXT, received_at INTEGER, used INTEGER DEFAULT 0,
               PRIMARY KEY (chat, token))
line_outbox   (item_id TEXT PRIMARY KEY, chat TEXT, text TEXT, created_at INTEGER,
               state TEXT,            -- waiting | sent | needs_staff
               channel TEXT,          -- reply_trigger | reply_pool | reply_button | push
               push_after INTEGER,    -- 到這個時間才允許兜底 push
               ack_sent INTEGER DEFAULT 0,
               cost_estimate INTEGER DEFAULT 0)   -- 估計扣的則數
line_members  (chat TEXT PRIMARY KEY, count INTEGER, fetched_at INTEGER)
line_usage    (day TEXT, chat TEXT, channel TEXT, messages INTEGER, est_cost INTEGER,
               PRIMARY KEY (day, chat, channel))
```

- `line_tokens`：每個進來、帶 replyToken 的事件都寫一筆（保留 5 分鐘即清）。
- `line_outbox`：只有「等不到免費 token 還沒送出」的草稿才長駐；成功送出就把 item `mark_sent` 並刪除該列（或標 `sent`）。
- 項目本身的狀態不新增：等待中的項目維持 `draft`，前端用 outbox 顯示「等待免費送達（已等 N 分）」徽章。
- `Incoming` 增加 `reply_token: Option<String>`；`parse_webhook` 解析 `replyToken`（message 事件）與 postback 事件（第二期）。

## 元件與邊界

新模組 `aiterm-intake-core/src/line_delivery.rs`（純邏輯＋資料庫，不依賴 Tauri；桌面版與 server 版共用，各自只做薄薄一層呼叫）：

- `enqueue(pool, item, text, now) -> Delivered | Queued`：嘗試第 1、2 層；成功就回 `Delivered(channel)`；否則寫入 outbox 回 `Queued`。呼叫端（`send_reply`）**只有 `Delivered` 才 `mark_sent`**。
- `on_token(pool, chat, token, now)`：webhook 收到事件時記錄 token，並立刻 `flush(chat)`（該聊天室若有等待中的 outbox，趁 token 還新送出）。
- `tick(pool, now, api)`：定時（約每 10 秒）掃 outbox：補嘗試免費 token、到 `push_after` 的做兜底判斷、清過期 token。
- `ack_if_needed(...)`、`on_postback(...)`（第二期）。
- 對外 API 透過一個 trait `LineApi`（`reply(token, messages)`、`push(to, text)`、`member_count(chat)`、`quota()`、`consumption()`），測試用假實作，正式用 `reqwest`。這是為了不重蹈「測試的是我猜的行為」：**真實 LINE 回應格式一律以官方 reference 為準，測試資料照官方範例寫**。

呼叫端改動：
- `src-tauri/src/intake/runtime.rs::send_reply` 與 `crates/aiterm-intake-server/src/reply.rs::send` 的 LINE 分支：改呼叫 `line_delivery::enqueue`，只在 `Delivered` 時 `mark_sent`；`Queued` 時回 `Ok` 並讓 UI 顯示等待中。
- 兩邊的 runtime 迴圈各加一個定時 `line_delivery::tick`。
- `line_server::webhook`：解析事件後呼叫 `on_token`。

## 第二期：按鈕換新 token

- **收到訊息的當下**（token 還新、且該題要被處理＝`Candidate`）：用該 token reply 一則「已收到，處理完成後請點下方按鈕查看回覆」並附【查看回覆】按鈕，`postback.data = "p=<item_id>"`（官方上限 300 字元）。每題只送一次（`ack_sent`）。此設定可關閉（`ack_with_button`，預設開）。
- **按鈕形式**：先用 quick reply（官方明文支援私訊與群組，最多 13 個）；群組裡任何成員發言會讓它消失，所以同時支援 template buttons（官方未載明群組限制，**第二期開工前要先實機驗證**，驗證不過就只用 quick reply，或在群組改以文字指令「查看回覆」觸發）。
- **使用者點擊 → postback 事件**（官方：「You can reply to postback events」，帶 replyToken）：用新 token reply。答案已好就送答案；還沒好就回「還在處理中，完成後請再點一次」並再附按鈕。
- **不確定、需實機驗證的官方空白**：群組的 postback 事件有沒有點擊者 userId（官方只寫 userId 在 message 事件才有）；所以不依賴 userId，只靠 `p=<item_id>` 找項目，並驗證點擊所在聊天室等於該項目的聊天室。

## 合併與過濾

- **合併**：同一聊天室同時有多則待送，合併成同一次 reply／push（每次請求最多 5 個物件，只算 1 則每人）；切段沿用 `line_source::split_message`（UTF-16 版，單段 4500 單位）。超過 5 個物件的部分留在 outbox 等下一個 token／下一次兜底。
- **過濾**：「謝謝」「OK」「👍」之類純禮貌訊息、貼圖不入列回覆（沿用既有 triage／人員已回判斷，這裡只補一個小規則清單，可關閉）。每個聊天室每日回覆上限（預設 30，0＝不限）。

## 用量與預算（軟性）

- 以 `GET /v2/bot/message/quota`（`type`：`limited` 或 `none`，`value`＝免費加額外上限）與 `GET /v2/bot/message/quota/consumption`（`totalUsage`，官方註明為近似值、含 OA Manager 發送與保留量）取得本月上限與已用，**快取 10 分鐘**，顯示在 LINE 設定區：「本月已用 N／上限 M（約 X%）」。`type = none` 時只顯示已用。
- 警告門檻（預設 80%、95%）：超過 80% 顯示黃色提醒；**超過 95% 起群組不再 push**（一律改為「需人員處理」），私訊仍可 push。這是軟性降級，不是硬性封鎖。
- 本機 `line_usage` 記每次實際動作：reply 計 0、push 私訊 1、群組＝當時快取的人數；用來看「哪個群組最花錢」，並可用官方統計 `GET /v2/bot/message/delivery/reply?date=`、`/push?date=`（日期 UTC+9）對帳。官方沒寫這些與 `totalUsage` 的對應關係，所以只當參考，不當帳務依據。
- 429 處理：沿用現有「本月額度已用完」提示，並把 outbox 內的項目標成 `needs_staff`，不重試 push。

## 設定（每專案，`config.rs`）

`line_push_after_secs`（600）、`line_group_push_max_members`（15）、`line_ack_with_button`（true，二期）、`line_warn_pct`（80）、`line_stop_group_push_pct`（95）、`line_daily_cap_per_chat`（30）。全部有預設值，舊設定載入不變。

## 錯誤處理

- reply 回 400（token 過期或已用）：標記該 token 已用，改試下一個來源，不算失敗。
- reply／push 其他非 2xx：保留在 outbox，附 HTTP 狀態與 LINE 回的 message，下個 tick 重試（有次數上限，超過標 `needs_staff`）。
- 查不到人數、quota API 失敗：保守處理（群組視為超過門檻；用量顯示「暫時無法取得」），不阻塞回覆流程。
- 任何時候人員都可以在介面按「立即用 push 送出」覆寫等待（這會扣額度，介面要標示預估扣幾則）。

## 測試

- 單元（假 `LineApi`）：token 年齡邊界（54／56 秒）、用過不可再用、借用聊天室最新 token、兜底時私訊直接 push、群組超過門檻不 push 並標 `needs_staff`、人數查不到視為超過門檻、合併成單次請求、`push_after_secs = 0` 等同舊行為、`group_push_max_members = 0` 群組永不 push。
- 整合（wiremock，回應照官方範例）：reply 400 `Invalid reply token` 後換來源、429 後 outbox 轉 `needs_staff`、quota／consumption 解析（含 `type: none` 無 `value`）、members/count。
- webhook：含 replyToken 的事件會寫入 `line_tokens` 並觸發 flush；postback 事件（二期）。
- 兩個宿主（桌面與 server）各一個接線測試：確認 LINE 的 `send` 只在 `Delivered` 才 `mark_sent`。
- **不能由自動測試證明、必須實機驗證的清單**（第二期開工前與一期上線後各驗一次）：借用「別人發言的 token」reply 是否免費、群組內卡片按鈕可用性、群組 postback 是否有 userId、含按鈕的 reply 是否不計費（以 OA Manager 用量與 `message/delivery/reply` 統計核對）。

## 取捨與風險

- **免費 token 來源取決於聊天室活躍度**：安靜的群組可能一直拿不到免費 token，最後走兜底（或需人員處理）。第二期的按鈕就是為這種情況。
- **回覆延遲可能變長**：等待免費 token 的時間最長 `push_after_secs`。要快就調小，代價是多 push。介面要看得到「等待中」。
- **按鈕會讓群組多一則訊息**：客戶群組裡其他人也看得到，需可關閉（`line_ack_with_button`）。
- **官方時限可能變動**：55 秒是常數且集中在一處，並以 400 `Invalid reply token` 作為最終保險，不依賴時限正確。
- 取捨：不做硬性預算上限（使用者選擇軟性優化）；只有 95% 以上對群組降級。

## 平台

只用 HTTP 與資料庫，macOS／Windows／Linux 通用；桌面版與 server 版共用 `aiterm-intake-core`。

## 實作紀錄（2026-12-02）與實機驗證清單

**已實作並通過自動化測試（整個 workspace 0 失敗）：** 第一期全部（token 池、兜底政策、合併、每日上限、用量與額度顯示、等待中徽章、閒聊過濾、需人員處理的強制 push）與第二期（postback 解析、「已收到」＋按鈕、點按鈕／傳「查看回覆」取得答案）。

**與原設計不同之處**
1. 觸發訊息的 token 與聊天室最新 token 合為同一個 token 池（永遠取最新、未用、年齡 ≤ 55 秒的一個）。
2. 兜底政策等設定放 `GlobalConfig`（一個官方帳號一組 token），不是每專案各一份。
3. 按鈕只做 **quick reply**（官方明文支援私訊與群組），不做 template 卡片（官方未載明群組可用性）。另外支援文字指令「查看回覆」（quick reply 在群組有人發言就會消失）。
4. **`line_ack_with_button` 預設關閉**（opt-in），等群組實機驗證後再決定是否預設開。
5. 單一 replyToken 最多 5 個物件：答案超過時，先送前 4 段加「還有後續，請再點一次」並附按鈕，其餘留在 outbox。
6. 送出前以 `outbox_claim` 原子認領（`sending` 狀態，120 秒未完成視為失聯放回），避免並發重複送出。
7. 每日回覆上限目前只算群組的 outgoing 前情，私訊不計（私訊每次僅扣 1 則）。
8. 用量與每日邊界以 UTC 計。

**尚未實機驗證（需要 LINE 官方帳號）**
1. 私訊：問一題，一分鐘內確認寄出 → 應為 reply（不扣額度）；用 `GET /v2/bot/message/delivery/reply` 與 `/push` 統計核對。
2. 群組：答案好時群組剛有人發言 → 應借用該 token reply；安靜時等 `push_after_secs` 後依人數政策 push 或標「需人員處理」。
3. 用量：畫面「本月已用／上限」與 LINE OA Manager 一致；80%／95% 提示。
4. 開啟「已收到＋按鈕」後：群組是否顯示 quick reply、點擊的 postback 是否可 reply、群組 postback 是否帶 userId、含按鈕的 reply 是否不計費。
5. 確認任何 LINE 訊息內都沒有用量／額度字樣（程式已有測試保證系統文字不含這些字）。
