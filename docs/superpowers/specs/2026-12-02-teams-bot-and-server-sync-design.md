# Teams 機器人收訊管道＋server 定期同步 Teams 到共用知識庫 設計

日期：2026-12-02　分支 `feat/teams-bot`（建在 master `4b629814` 之上）

使用者要求（2026-12-02）：(1) Teams 當收訊管道，同事在 Teams 頻道問問題進問題收集並回覆；(2) server 定期同步 Teams 到共用知識庫讓多位成員共用；**桌面版與 server 版都要有（見記憶 feedback-desktop-server-parity）**。使用者選擇用 **Bot**；範圍＝頻道 @Bot＋私訊 Bot；是否有權限自行上傳自訂 Teams 應用程式「不確定」，所以設計要同時產出可自行上傳、也可交給管理員的安裝包。使用者睡前授權「直接實作到完成」，因此以下決策由實作者依本規格決定，不再逐項詢問。

## 官方協定事實（2026-12-02 查證，來源見 `docs/superpowers/specs/teams-bot-protocol-notes.md`）

- 新建 Bot 用 **Single Tenant**（multi-tenant 2025-07-31 後不可新建）。可用 Teams Developer Portal／Teams CLI 建「Teams-managed」註冊（不需 Azure 訂用帳戶），或 Entra App＋Azure Bot 資源。**我們只需要 App ID、租戶 ID、client secret 三個值**，註冊方式不影響程式。
- 入站：`POST <公開 HTTPS>/…`，`Authorization: Bearer <JWT>`；JWKS 來自 `https://login.botframework.com/v1/.well-known/openidconfiguration`→`jwks_uri`（至少每 24 小時重抓）；檢查簽章（RS256）、`iss == https://api.botframework.com`、`aud == App ID`、有效期（偏差 5 分鐘）、JWT 的 `serviceUrl` claim 等於 activity 根層的 `serviceUrl`。失敗回 401。**單租戶入站 issuer 官方未另列，須實機記錄真實 token 的 iss（程式要把驗證失敗原因寫進日誌，並讓 issuer 可設定）。**
- 25 秒內要回 200；先回 200 再非同步處理。重送行為官方無明文，**一律以 `activity.id` 去重**。
- 出站：`POST https://login.microsoftonline.com/{TENANT}/oauth2/v2.0/token`（`client_credentials`，scope `https://api.botframework.com/.default`，快取至過期前）；呼叫入站 activity 的 `serviceUrl`；body 最小 `{"type":"message","text":"…","textFormat":"markdown"}`。頻道討論串回覆：有 `channelData.replyChain.id` 時優先 `POST {serviceUrl}/v3/conversations/{channelData.channel.id}/replyChains/{replyChain.id}`（preview，傳帶 `;messageid=` 的 id 會 400），失敗或沒有 replyChain 時退回 `POST {serviceUrl}/v3/conversations/{conversation.id}/activities/{activity.id}`。**兩條都要實機確認落點**；私訊用 `/v3/conversations/{conversation.id}/activities`。
- 單則訊息上限 100 KB，官方建議 ≤80 KB；超過回 413。切段以 UTF-8 位元組 ≤ 60 KB 為準，在換行處切。
- Activity：頻道 @Bot 的 `text` 含 `<at>名稱</at>`，要用 `entities[type=mention]` 中被提及者是自己（`mentioned.id` 含 Bot App ID 或等於 `recipient.id`）的那筆 `text` 從內文移除再 trim，其他人的 mention 保留。寄件者用 `from.aadObjectId`（沒有時退回 `from.id`），名稱 `from.name`。`channelData.tenant.id` 一律檢查要等於設定的租戶（可設定允許清單）。私訊的 `conversation.conversationType == "personal"`，`channelData` 沒有 team／channel。**頻道的 conversationType 值官方未確認，判斷「是否頻道」改用 `channelData.channel.id` 或 `channelData.team.id` 是否存在。**
- 主動回覆（延後數分鐘）可行，前提是保存 `serviceUrl`、`conversation.id`、`replyChain.id`、`activity.id`、`tenant.id`，且 Bot 仍安裝；被封鎖或解除安裝會回 403。速率：每對話 thread 約 1 秒 7、30 秒 60，429 要依 `Retry-After` 退避。
- 無 RSC 時 Bot 在頻道與群組只會收到被 @ 的訊息；私有頻道不能發訊息（要給明確錯誤）。
- 自架 Bot 需要 Teams 應用程式包（manifest.json＋32x32 outline.png＋192x192 color.png 的 zip）才能被使用者找到；租戶需允許上傳自訂應用程式，否則要由管理員上傳。

## 子專案 A：Teams 收訊管道（桌面版與 server 版對應）

沿用 LINE 的架構：**核心放 `aiterm-intake-core`，桌面（`src-tauri/src/intake/*`）與 `aiterm-intake-server` 各做薄接線**。

### 核心（`aiterm-intake-core`）
- `teams_source.rs`：純函式。解析 Activity JSON → `TeamsInbound { activity_id, kind(Channel|Personal), sender_aad, sender_name, text(去掉自己的 mention), tenant, conversation: ConvRef }`；`ConvRef { service_url, conversation_id, channel_id?, reply_chain_id?, activity_id, tenant }`。非 `message` 類型、空文字、別人的 mention 規則、自己 mention 的判斷、私訊與頻道差異都要有測試（用官方文件格式的 fixture，另含「頻道 conversationType 未知」的 fixture）。
- `teams_auth.rs`：JWT 驗證（用 `jsonwebtoken` 或專案已有的 JWT 相依；先查 Cargo.lock，沒有就用 `jsonwebtoken` 並說明）。金鑰集合抽象成 trait（測試注入固定 JWKS）；真實實作抓 openid metadata＋jwks，24 小時快取，失敗時用舊快取。檢查項目如上。每個失敗原因有獨立測試（簽章錯、iss 錯、aud 錯、過期、serviceUrl 不符、缺 header）。
- `teams_api.rs`：`TeamsApi` trait（`send_reply(conv_ref, text)`、`token()`）＋ HTTP 實作（wiremock 測試）：token 快取與提前更新、429 `Retry-After`、5xx 指數退避、replyChains→activities 的退回、413 時回明確錯誤、403 轉成「Bot 已被移除或封鎖」。base URL 可注入（沿用 LINE 的 `api_for` 風格）。
- `teams_store.rs`：資料表 `teams_seen(activity_id, seen_at)`（去重，保留 7 天）、`teams_conv(item_id, conv_ref JSON)`、`teams_unknown(address, name, last_text, last_at)`（未知寄件者清單，供畫面審核加入白名單）。遷移要有測試（舊資料庫無表時建立）。
- 設定：專案 `Config` 加 `teams_enabled: bool`（預設 false，`#[serde(default)]`）；`channel_handling` 加 `teams`（預設 `diagnose`，與 line 相同的選項）；全域設定加 `teams_app_id`、`teams_tenant_id`、`teams_allowed_tenants`（預設只允許自己的租戶）、`teams_issuer`（預設 `https://api.botframework.com`）。**client secret 存祕密庫／server 祕密檔，鍵 `teams_bot_secret`**，API 只回已設定／未設定。
- 寄件者位址格式 `teams:<aadObjectId>`，白名單沿用 `intake_project_senders`（internal／external）。頻道訊息預設只有被 @ 才會到（Teams 本身保證）；私訊一律視為提問。未知寄件者進 `teams_unknown`（與 `line_unknown` 同樣只在有啟用專案時記錄），可一鍵加入白名單。
- 回覆：寄出時用保存的 `ConvRef` 送；Teams 回覆免費，**不經 LINE 的送達階梯**，也不需要 token 池。長回覆依 UTF-8 位元組切段。送出失敗標記在項目上（沿用既有的項目錯誤欄位），不重複送。內容以 Markdown 送（`textFormat: markdown`）。**不得在 Teams 訊息裡出現任何用量或額度資訊**（與 LINE 同一原則）。
- 處理流程：收到 → 驗證 → 去重 → 立即回 200 → 非同步建立項目（沿用 LINE 的 `line_source` 同級流程：白名單、前情、專案候選、`auto_open`／處理模式）→ 進既有的派工與回覆流程。

### 宿主接線
- **webhook 路徑**：`POST /teams/messages`，掛在既有 LINE 管道的同一個 HTTP 監聽（同一埠 `line_port`，使用者現成的 ngrok 隧道就能用）；LINE 或 Teams 任何一個啟用就啟動監聽。若實作時發現同埠共用不可行，退回獨立埠 `teams_port`（預設 8322）並在規格補記。桌面（`src-tauri/src/intake/line_server.rs` 的對應位置）與 server（`aiterm-intake-server/src/channels.rs`）都要接。
- 狀態 API：`teams_status`（已設定、監聽中、最近一次成功入站時間、最近一次驗證失敗原因與計數）、`teams_set_credentials`（app id、tenant id、secret）、`teams_clear_credentials`、`teams_test_credentials`（用 client credentials 取 token，成功＝憑證有效，不送訊息）、`teams_unknown`／`teams_forget_unknown`、`teams_manifest`（回傳安裝包 zip 位元組）。桌面是 Tauri 命令（`intake_teams_*`，連 server 時走 remote），server 是 `/v1/teams/*`（管理員專屬，成員唯讀狀態）。

### 設定畫面（桌面與連 server 時共用同一元件）
- 設定頁「Teams 機器人」區塊，三個編號步驟（沿用 LINE 頻道卡片的作法）：① 建立 Bot（說明：用 Teams Developer Portal 建單租戶 Bot，取得 App ID、租戶 ID、client secret；附官方連結文字）→ ② 填入三個值並「測試憑證」，並顯示要貼到 Bot「訊息端點」的完整網址（公開網址由使用者填一次，存設定，畫面組出 `…/teams/messages` 並可複製）→ ③「產生 Teams 應用程式包」（zip，內含 manifest.json＋兩個圖示），並顯示兩條安裝路徑：自己上傳（Teams → 應用程式 → 管理您的應用程式 → 上傳自訂應用程式）或交給管理員（附一段可複製的說明文字）。
- 專案設定加「接 Teams」勾選；顯示狀態（監聽中／最近入站／最近驗證失敗原因）、未知寄件者清單（加入白名單／忽略）。
- manifest 內容：`manifestVersion` 1.16、新 GUID `id`（用 App ID）、`bots:[{botId, scopes:[personal,team,groupChat]}]`、developer／name／description／icons／accentColor 全部給合理預設且可由使用者填名稱；圖示用程式產生的純色 PNG（不得依賴外部檔案）。
- i18n zh-TW／en 兩套都補。

### 驗證層級（誠實標示）
自動化：解析、驗證、API、去重、切段、白名單、桌面與 server 的 HTTP 整合測試（以假的 JWKS 與假的 Connector）。**真實 Teams 實機驗證需要使用者在睡醒後註冊 Bot 並上傳應用程式包，本次無法做；規格與更新說明要明寫「只有自動化測試」。**

## 子專案 B：server 定期同步 Teams 到共用知識庫（桌面版也對應）

### 重構
把桌面 `src-tauri/src/teams/{graph,export,render,state,sanitize,html}.rs` 的**與 Tauri 無關的部分**搬到可被 server 使用的 crate（新增 `aiterm-teams` crate，或放進 `aiterm-core`，由實作者看相依樹決定並說明）。桌面既有 Teams 匯入行為與測試必須維持（`src-tauri/src/teams` 測試全過）。

### 登入（server 無法開瀏覽器）
用 **OAuth 裝置代碼流程**（device code）：server 取得 `user_code` 與驗證網址，管理員在 AITerm 看到代碼，到 `https://microsoft.com/devicelogin` 輸入後完成登入；server 以 refresh token 長期運作並保存於祕密檔。桌面版維持既有的 PKCE 迴圈登入，另外在桌面本機模式也可用相同的裝置代碼流程（共用核心）。查證裝置代碼流程的端點與參數必須用官方文件，不憑記憶（先查證再寫，記錄在 protocol-notes）。沿用既有 Azure 應用程式註冊的 client id（讀取 `Files.Read.All`／頻道訊息等既有權限，與桌面版相同）；若該註冊未開啟「允許公用用戶端流程」，要在畫面明確提示並說明如何開啟。

### 排程與輸出
- 「Teams 同步來源」設定（server 全域）：清單，每項＝團隊、頻道、輸出資料夾（server 上的路徑）、同步間隔（預設 6 小時，最少 15 分鐘）、同步最近 N 個月（可空＝全部）。
- server 排程器依間隔對每個來源跑**增量匯出**（沿用桌面既有的增量與游標狀態），輸出 Markdown 到資料夾。**共用方式＝把該資料夾登記為專案的「參考資料夾」**（既有的 `reference_folders` 機制，所有成員處理題目時的 Claude Code 都讀得到），畫面上提供「加入某專案的參考資料夾」的一鍵設定。
- 互斥：同一來源同時只跑一個；長時間遇 401 自動換 token（沿用桌面既有行為）；失敗保留上次成功狀態並顯示錯誤與時間；每次同步結果（新增／更新／略過／錯誤）記錄在畫面。
- 桌面版對應：桌面本機模式提供同樣的「Teams 同步來源」設定與定期同步（App 開著時以計時器執行，沿用既有知識庫資料夾與索引流程），連到 server 時操作 server 的來源。

### API 與畫面
- server：`/v1/teams-sync/login/start`、`/login/poll`（裝置代碼）、`/sources`（列／增／改／刪）、`/sources/{id}/run`（立即同步）、`/status`。管理員專屬，成員唯讀。桌面 Tauri 命令對應並支援 remote。
- 設定頁「Teams 同步」區塊：登入狀態與登入按鈕（顯示裝置代碼與網址）、來源清單（選團隊與頻道沿用桌面既有選擇對話框的列表 API）、立即同步、最近結果。i18n 兩語系。

### 驗證層級
自動化（wiremock 假 Graph、假登入端點、假時鐘的排程）。真實 Microsoft 登入與大頻道只能由使用者驗證。

## 共通規則
- 桌面與 server 對應（見記憶）；核心共用；兩邊都要有測試，並在更新說明標明各驗證到什麼程度。
- TDD：每個新測試必須先證明會紅（含突變驗證），不得為了測試扭曲實作；wiremock 猜測的行為要標示「待實機驗證」。
- 憑證不外傳；日誌不得印出 secret／token／JWT 全文。
- **不 push、不打 tag、不動使用者的實際設定與資料。**
- 發佈相關（CHANGELOG、版本號）留到使用者醒來決定，但要把 CHANGELOG 草稿寫進實作紀錄。
- 所有 Rust 測試要跑 `cd src-tauri && cargo test --workspace --no-fail-fast` 並逐行看 `test result:`；前端 `npx tsc -b`、vitest、eslint（動過的檔案）。
