# 訊息平台：讓內部系統用 AITerm 通知、提問與對話

公司內部的系統可以透過 AITerm，用 Teams、LINE、Telegram、Email 與同事互動。系統只需要知道「員工識別碼」與「群組代號」，不必處理各家平台的帳號與格式。

## 1. 管理員先設定

在 AITerm 的「設定 → 訊息平台」（v1.86.0 在「服務台 → 設定 → 內部系統整合」）：

1. **管道**：先接上至少一種機器人或寄信帳號。頁面上方列出每種的狀態，按「設定」就在原地展開填寫（v1.87.0 以前要到服務台的專案裡填）。不需要先建立專案，也不需要啟用服務台、接收路徑或白名單。這裡的機器人與服務台共用。
2. **人員**：新增人員並填寫員工識別碼（要與內部系統使用的一致），再綁定帳號：
   - LINE、Telegram、Teams：產生綁定代碼，請本人在 10 分鐘內私訊給機器人。
   - Teams：也可以由管理員直接從 Bot 所在團隊的成員裡選，本人不必做任何事；「從 Teams 加入多人」可以一次建立並綁定多位同事。前提是 Bot 已加進團隊，且有人在頻道 @過它一次。
   - Email：寄確認信，本人按下確認才算綁定。
3. **群組與頻道**：替群組取代號，例如 `ops-team`。
4. **整合系統**：新增系統，選擇權限、管道與可以傳給誰。同一個畫面可以複製「給 AI 的整合提示詞」，交給 AI 替你的系統寫串接程式。畫面會顯示一次**系統金鑰**（`aitk_…`）與**事件簽章金鑰**，請交給該系統的負責人。
5. **公開網址**：要用 Email 回答或綁定時，需要一個使用者開得到的 https 網址，指到 LINE／Teams 使用的同一個埠。

## 2. 連線方式

| AITerm | API 位址 |
|---|---|
| server | `https://<server>:<port>/v1/integrations` |
| 桌面版 | `https://localhost:8322/v1/integrations`，要先在設定裡開啟 |

- 每個請求都要帶 `Authorization: Bearer aitk_…`。這組金鑰只能用在 `/v1/integrations`。
- 憑證可能是自簽的。請讓系統**信任那張憑證**，不要關閉憑證檢查。桌面版的憑證檔位置會顯示在設定畫面。
- server 的自簽憑證只認得 `aiterm-intake` 這個名稱，用 IP 或其他主機名稱連會出現「憑證與主機名稱不符」。在執行程式的電腦的 hosts 檔加一行 `<server 的 IP> aiterm-intake`，位址改用 `https://aiterm-intake:<port>`。憑證是 server 資料夾裡的 `tls/cert.pem`，請向管理員拿（**不要**拿 `key.pem`）。使用正式憑證就不需要這一步。
- 桌面版關閉時無法收發，需要長時間運作請用 server。
- 錯誤一律是 `{"error": "說明"}`：

| 代碼 | 意思 |
|---|---|
| 400 | 內容不對 |
| 401 | 金鑰無效或系統已停用 |
| 403 | 沒有這個權限，或不能傳給這個對象 |
| 404 | 找不到 |
| 409 | 目前狀態不允許：重複的 `idempotency_key` 但內容不同、對方沒有可用的管道、對話已結束等 |
| 429 | 超過每分鐘上限，或超過 LINE 每月計費上限 |
| 503 | 這台桌面版已連到 server，請改用 server 的 API |

所有會送出訊息的請求都要帶 `idempotency_key`（自己產生、不重複）。沒收到回應時，用**同一個鍵與同樣的內容**重送，AITerm 不會送兩次。

收件對象 `to` 有兩種寫法：`person:<員工識別碼>` 或群組代號。

## 3. 發送通知

```bash
curl https://localhost:8322/v1/integrations/messages \
  --cacert cert.pem -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"to":"person:alice","text":"訂單系統 1.4.2 已部署到測試環境","link":{"title":"查看","url":"https://deploy.example.com/42"},"idempotency_key":"deploy-42-done"}'
```

`link` 與 `channel`（`teams`／`line`／`telegram`／`email`）可以省略；省略管道時，只用對方的優先管道送一次。

用 `GET /v1/integrations/messages/{id}` 查詢狀態：

| `status` | 意思 |
|---|---|
| `waiting`、`sending` | 排隊或寄送中 |
| `sent` | 平台已接受（不代表對方已讀） |
| `failed` | 確定沒有送出 |
| `unknown` | 平台沒有回應，**可能已送出也可能沒有**。AITerm 不會自動重送，請先確認再決定 |

文字中看起來像密碼或 token 的內容會被遮蔽，回應的 `redacted` 會是 `true`。

## 4. 提問與核准

```json
POST /v1/integrations/questions
{
  "to": "person:alice",
  "answerers": ["person:alice"],
  "text": "變更 42：訂單系統 1.4.2 上正式環境。是否核准？",
  "options": [
    {"id": "approve", "label": "核准"},
    {"id": "reject", "label": "退回", "require_reason": true}
  ],
  "subject_ref": "change-42",
  "subject_hash": "sha256:…",
  "expires_in": 86400,
  "idempotency_key": "change-42-approve-1"
}
```

- `answerers` 是可以回答的人，只有第一個有效回答算數。提問送到群組時，其他人按了不算。
- 選項最多 6 個，文字最多 20 字。`"allow_text": true` 時也可以自己寫答案。
- **內容變了就要重新提問**：帶上新的 `subject_hash`，並用 `supersedes` 填舊的提問 id，舊按鈕就失效。
- **收到核准後，請先比對 `subject_ref` 與 `subject_hash`** 是否仍是目前的內容，再執行。
- `method` 說明如何確認回答者的身分。`email_link` 只代表有人打開了寄到那個信箱的連結，重要的核准建議用 Teams。
- `DELETE /v1/integrations/questions/{id}` 取消提問。

需要使用者本人帳號才能執行的動作（例如用自己的 Bifrost 帳號寫入），請在收到核准後先記錄下來，等使用者登入系統時再執行。訊息裡的核准不能代替登入。

## 5. 對話

- **使用者開始**：私訊機器人輸入系統的指令，例如 `/deploy 訂單系統`。Teams 也可以在頻道裡 @Bot。使用者傳「結束」離開。
- **系統開始**：`POST /v1/integrations/conversations`，內容為 `{"to":"person:alice","text":"…","idempotency_key":"…"}`。Email 對話只能由系統開始。
- **系統說話**：`POST /v1/integrations/conversations/{id}/messages`，內容為 `{"text":"…","idempotency_key":"…"}`。
- **系統結束**：`POST /v1/integrations/conversations/{id}/end`。

對話期間，使用者的話只會交給這個系統，不會進服務台。30 分鐘沒有訊息會自動結束。使用者說話後超過設定的時間沒有收到系統回應，AITerm 會告訴使用者系統暫時沒有回應。

`trust` 是 `low` 的訊息來自 Email，寄件人可以偽造，**不可以當成核准或身分依據**。

附件在事件的 `files` 裡，用同一組金鑰下載 `url`，24 小時內有效。

## 6. 接收事件

兩種方式擇一：

**定時讀取**：`GET /v1/integrations/events?after=<上次的 cursor>&limit=50`，回應是 `{"events":[…],"cursor":…}`。處理完再存下新的 `cursor`。

**由 AITerm 通知**：在設定裡填事件網址。請在 10 秒內回 2xx，否則會重試 24 小時。AITerm 不跟隨轉址。

事件格式：

```json
{"id":"…","type":"question.answered","created_at":1800000000,
 "data":{"question_id":"…","subject_ref":"change-42","subject_hash":"sha256:…","option":"approve","option_label":"核准","reason":"",
         "person":{"id":"…","external_ref":"alice","name":"Alice"},"channel":"teams","method":"teams_aad","answered_at":1800000000}}
```

| `type` | 時機 |
|---|---|
| `question.answered`、`question.expired`、`question.cancelled` | 提問有結果 |
| `conversation.started`、`conversation.message`、`conversation.ended` | 對話 |
| `message.failed` | 訊息沒送出（`status` 為 `failed` 或 `unknown`） |

同一個事件可能送達不只一次，**請用 `id` 去除重複**。事件保留 7 天。

### 驗證簽章

標頭 `x-aiterm-timestamp` 是秒數，`x-aiterm-signature` 是 `v1=` 加上 `HMAC-SHA256(簽章金鑰, "<timestamp>.<原始本文>")` 的十六進位。請用**原始本文**計算，並拒絕時間差超過 5 分鐘的請求：

```python
import hashlib, hmac, time

def verify(secret: str, headers, raw: bytes) -> bool:
    ts = headers["x-aiterm-timestamp"]
    if abs(time.time() - int(ts)) > 300:
        return False
    want = "v1=" + hmac.new(secret.encode(), ts.encode() + b"." + raw, hashlib.sha256).hexdigest()
    return hmac.compare_digest(want, headers["x-aiterm-signature"])
```

## 7. 替使用者申請綁定

系統有「替使用者申請綁定代碼」權限時，可以讓使用者在自己的系統裡完成綁定：

```json
POST /v1/integrations/identity-links
{"external_ref": "alice", "display_name": "Alice"}
```

回應的 `code` 請**只顯示給已登入的本人**。加上 `"email"` 則改寄確認信。只能替「可以傳給誰」範圍內的人申請，而且不能換掉已經綁定的帳號（要由管理員先解除）。有這個權限的系統等於能決定「誰是誰」，請只開給可信任的系統。

## 8. 各管道的差別

| | Teams | LINE | Telegram | Email |
|---|---|---|---|---|
| 確認回答者 | 公司帳號 | LINE 使用者編號 | Telegram 使用者編號 | 只能確認有人打開連結 |
| 私訊前提 | 對方用過 Bot | 對方加為好友 | 對方先傳過訊息 | 無 |
| 費用 | 無 | 免費回覆以外按人數計費 | 無 | 無 |
| 對話 | 私訊、頻道討論串 | 只有私訊 | 只有私訊 | 回信，由系統開始 |

桌面版收 Email 的速度取決於該郵件帳號的檢查間隔（預設 5 分鐘）。
