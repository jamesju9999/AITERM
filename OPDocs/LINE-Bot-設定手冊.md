# LINE Bot 建立與 AITerm 設定手冊

本手冊帶你從零建立一個 LINE 官方帳號與 Messaging API 頻道，並接到 AITerm 的「問題收集」。畫面截於 2026-12-15，LINE 後台改版後按鈕位置可能不同，流程不變。

> **重要變更**：LINE Developers Console 已**不能直接建立 Messaging API 頻道**。現在要先建「LINE 官方帳號」，再在官方帳號後台啟用 Messaging API，頻道才會出現在 Developers Console。舊教學裡的「Console → Create a new channel → Messaging API」已走不通（見步驟 2）。

## 流程總覽

| # | 步驟 | 在哪裡做 |
|---|------|----------|
| 1 | 登入 LINE Developers，確認 Provider | developers.line.biz |
| 2 | 建立 LINE 官方帳號 | entry.line.biz |
| 3 | 在官方帳號後台啟用 Messaging API | manager.line.biz |
| 4 | 取得 Channel secret 與 Channel access token | Developers Console |
| 5 | 關閉自動回應（否則 Bot 會亂回） | manager.line.biz |
| 6 | 準備公開 HTTPS 網址（Tunnel） | 你的電腦／server |
| 7 | 在 AITerm 填入憑證 | AITerm |
| 8 | 把 Webhook URL 填回 LINE 並開啟 Use webhook | Developers Console |
| 9 | 加入白名單、實測 | AITerm + LINE App |

需要的東西：一個 LINE 帳號（用來登入後台）、一個可收信的 Email、能對外提供 HTTPS 的方式（Cloudflare Tunnel、ngrok，或正式網域加反向代理）。

---

## 步驟 1：登入 LINE Developers 並確認 Provider

1. 開啟 <https://developers.line.biz/console/>，用 LINE 帳號登入。
2. 左側「Providers」列出你擁有的 Provider。Provider 是「提供服務的人或公司」的容器，一個 Provider 底下可有多個頻道。可以沿用現有的，也可以在步驟 3 新建。

![Provider 底下的頻道列表](images/line-bot/01-provider-channels.png)

## 步驟 2：建立 LINE 官方帳號

在 Provider 頁按「Create a new channel」，選「Messaging API」：

![選擇頻道類型](images/line-bot/02-create-channel-dialog.png)

LINE 會告知不再能從 Console 直接建立，要改走官方帳號。按「Create a LINE Official Account」：

![改由官方帳號建立](images/line-bot/03-create-via-official-account.png)

填寫「建立 LINE 官方帳號」表單（上半部）：

![官方帳號表單上半](images/line-bot/04-oa-form-top.png)

| 欄位 | 說明 |
|------|------|
| 帳號名稱 | 使用者在 LINE 看到的名稱（最多 20 字），例如「AI 顧問」 |
| 電子郵件帳號 | 收通知用 |
| 公司所在國家或地區 | 台灣 |
| 公司名稱 | 選填 |
| 業種 | 必選大分類與小分類 |

往下捲，閱讀「LINE 官方帳號服務條款」與「LY Corporation 隱私權政策」後按「確定」（可能出現 reCAPTCHA）：

![表單下半與確定鈕](images/line-bot/05-oa-form-bottom.png)

建立完成會顯示帳號名稱與基本 ID（`@` 開頭）。「要不要認證」可選「稍後進行認證」，Messaging API 不需要認證帳號：

![官方帳號建立完成](images/line-bot/06-oa-created.png)

進入後台時會要求同意「使用您的資訊」，須由帳號擁有人自己閱讀並同意。

## 步驟 3：啟用 Messaging API

1. 在 LINE Official Account Manager（<https://manager.line.biz/>）開啟你的帳號 → 右上「設定」→ 左側「Messaging API」。
2. 狀態顯示「未使用」，按「啟用 Messaging API」。

![啟用 Messaging API](images/line-bot/07-enable-messaging-api.png)

3. 選擇「服務提供者」：選現有 Provider，或「建立服務提供者」輸入新名稱。閱讀並同意「LINE 官方帳號 API 服務條款」。

![選擇服務提供者](images/line-bot/08-choose-provider.png)

4. 彈出「隱私權政策及服務條款」，兩欄都是選填，可留空按「確定」。

![隱私權政策與服務條款（選填）](images/line-bot/09-provider-privacy-optional.png)

5. 最後會再確認一次帳號名稱與提供者名稱。**一旦連動就無法變更或解除**，請確認無誤再按「確定」。

啟用後，回到 Developers Console，在該 Provider 底下就會出現新頻道：

![Console 出現新頻道](images/line-bot/10-console-new-channel.png)

## 步驟 4：取得 Channel secret 與 Channel access token

### Channel secret

開啟頻道 →「Basic settings」分頁，往下捲到 **Channel secret**，按右側複製圖示：

![Basic settings](images/line-bot/11-basic-settings.png)

![Channel secret（圖中已遮蔽）](images/line-bot/12-channel-secret.png)

### Channel access token

開啟「Messaging API」分頁，捲到最底的 **Channel access token (long-lived)**，按「Issue」發行，再複製：

![Messaging API 分頁](images/line-bot/13-messaging-api-tab.png)

![發行 Channel access token（圖中已遮蔽）](images/line-bot/17-channel-access-token.png)

> **安全**：Channel secret 與 access token 等同這個 Bot 的密碼，任何人拿到都能冒用它發訊息。不要貼到聊天室、Issue 或 Git。外洩時，在同一頁按「Reissue」／「Issue」重發即可讓舊的失效。

同一頁還有 **Bot basic ID** 與**加好友 QR code**，之後測試時用手機掃它加 Bot 為好友。

## 步驟 5：關閉自動回應與歡迎訊息

官方帳號預設會用「自動回應訊息」回覆每一則訊息，會和 AITerm 的回覆重複或干擾。

在 Messaging API 分頁的「LINE Official Account features」可看到目前狀態（預設「Auto-reply messages: Enabled」）：

![官方帳號功能狀態](images/line-bot/16-oa-features.png)

按右側「Edit」會開啟官方帳號後台的「回應設定」。請：

- **自動回應訊息**：關閉
- **加入好友的歡迎訊息**：依需求（要保留可留著）
- **Webhook**：之後填好網址並開啟「Use webhook」就會跟著打開（步驟 8）
- **聊天**：關閉（用 AITerm 處理，不用手動聊天）

![回應設定](images/line-bot/18-response-settings.png)

要讓 Bot 加入**群組**聊天，需把「Allow bot to join group chats」改為 Enabled（同樣由「Edit」進後台設定）。

## 步驟 6：準備公開 HTTPS 網址

LINE 只能呼叫**公開的 HTTPS 網址**，連不到你電腦的 `localhost`。AITerm 在本機（或 intake server）開一個埠（預設 `8321`）接收 `/line/webhook`，要用以下任一方式讓外面進得來：

| 方式 | 指令／做法 | 適用 |
|------|-----------|------|
| Cloudflare Tunnel（快速） | `cloudflared tunnel --url http://localhost:8321`，輸出會有一個 `https://xxxx.trycloudflare.com` | 測試。網址每次重啟都會變 |
| ngrok | `ngrok http 8321`，取輸出的 `https://…ngrok…` | 測試 |
| 正式網域＋反向代理 | Caddy／nginx 把 `https://你的網域/line/webhook` 轉到 server 的 8321 埠 | 長期使用（建議） |

Tunnel 網址一變，LINE 後台的 Webhook URL 也要跟著改。長期使用請用固定網域。

若用 `aiterm-intake-server` 部署在另一台機器，詳見 `docs/intake-server.md` 第四節（`--channel-bind`）。

## 步驟 7：在 AITerm 填入憑證

1. 開啟 AITerm →「問題收集」→ 設定頁（共用 Server 則需管理員身分）。
2. 找到「LINE 頻道（官方帳號）」。只有一個官方帳號時，直接使用「預設頻道」；多個帳號請按「＋ 新增頻道」，填名稱（代號可自動產生）。
3. 依頻道卡片的三個步驟操作：
   1. **填入憑證並測試**：貼上 Channel secret 與 Channel access token，按「儲存憑證」，再按「測試憑證」確認可用。憑證只寫入、不會被讀回，欄位留空代表不變。
   2. **把這個網址填到 LINE 後台**：卡片會顯示這個頻道的 webhook 路徑（預設頻道是 `/line/webhook`；其他頻道是 `/line/webhook/<頻道代號>`），可按「複製路徑」。完整網址是「步驟 6 的公開網址」加上這段路徑。
   3. **選擇哪個專案接這個頻道**：到專案的「服務台設定 → LINE」分頁，勾選「接收 LINE 問題」，並把「接哪個 LINE 頻道」選成此頻道。沒有任何專案接收時，傳來的訊息會被直接丟掉。
4. 如有需要，調整「LINE webhook 埠號」（預設 8321）。若出現「Webhook 伺服器沒有在聽」，是埠被占用，換一個埠再儲存（Tunnel 也要跟著改）。

## 步驟 8：把 Webhook URL 填回 LINE 並開啟 Use webhook

回到 Developers Console →「Messaging API」分頁 →「Webhook settings」：

![Webhook settings](images/line-bot/14-webhook-settings.png)

1. 按「Webhook URL」的「Edit」，貼上完整網址，例如 `https://xxxx.trycloudflare.com/line/webhook`（網址須為 HTTPS）。

![填寫 Webhook URL（範例網址，未儲存）](images/line-bot/15-webhook-url-edit.png)

2. 按「Update」儲存。
3. 打開下方的 **Use webhook** 開關。
4. 按「Verify」，應顯示 Success。若失敗：確認 Tunnel 仍在執行、網址與路徑正確、AITerm 已儲存 Channel secret，且該頻道有專案接收（步驟 7-3）。

## 步驟 9：加入白名單並實測

AITerm 預設**只處理白名單上的對象**，其他人的訊息不會進問題清單。

1. 用手機掃步驟 4 的 QR code，把 Bot 加為好友，傳一則訊息給 Bot。
2. 回到 AITerm 的 LINE 設定，「最近出現」清單會列出剛剛的寄件者（使用者 userId 為 `U` 開頭 33 字元；群組編號為 `C` 開頭）。
3. 按「加為內部」或「加為外部」加入白名單（也可以直接把 userId／群組編號貼進白名單輸入框）。內部＝自己人，外部＝客戶，之後的處理流程不同。
4. 再傳一則訊息，問題應出現在 AITerm 的問題清單；做完的回答會成為草稿，由你確認後再用 LINE 送出（不會自動寄出）。

## 常見問題

| 症狀 | 原因與處理 |
|------|-----------|
| Verify 失敗 | Tunnel 沒開／網址變了；路徑少了 `/line/webhook`；AITerm 沒有儲存 Channel secret（簽章驗證不過） |
| Bot 回了一句固定的話 | 自動回應訊息沒關（步驟 5） |
| 有傳訊息但清單沒出現 | 寄件者不在白名單；專案沒勾「接收 LINE 問題」或沒選這個頻道 |
| 收得到但無法用 LINE 回覆 | 沒填 Channel access token，或 token 已被重發而失效 |
| 加進群組沒反應 | 「Allow bot to join group chats」沒開；群組編號沒加白名單 |
| 找不到「Create channel → Messaging API」 | 已改版，請走步驟 2～3 |
| 想換 Provider | 連動後無法變更；要換就得建立新的官方帳號 |
| 憑證外洩 | Developers Console 重發 token／secret，再到 AITerm 更新 |

## 費用提醒

LINE 官方帳號有各方案的每月訊息則數額度，超過需付費；用 reply token 回覆免費，主動 push 才計費。AITerm 的省費設定見 LINE 設定頁。實際額度與價格以 LINE 官方公告為準。

---

*本手冊的截圖取自示範帳號；Channel secret、access token 與無關的 Provider 名稱已遮蔽。示範頻道的憑證不在本手冊中。*
