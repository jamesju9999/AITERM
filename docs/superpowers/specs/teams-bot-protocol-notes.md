# Teams Bot 協定查證筆記（2026-12-02）

官方文件（learn.microsoft.com）逐項查證，供 `2026-12-02-teams-bot-and-server-sync-design.md` 引用。標「未確認」處必須實機驗證，**不可當成已知事實寫進程式的假設而不留日誌**。

## 註冊
- 「Multi-tenant bot creation will be deprecated after July 31, 2025…」新建用 Single Tenant；UserAssignedMSI 新開發不要用。
- Teams-managed 註冊（Developer Portal／`teams app create`）不需 Azure 訂用帳戶，建出 Entra App（含 client secret）＋ACS 註冊＋manifest；限制：不支援 SSO／OAuth、只有建立者帳號能管理。Azure-managed＝Entra App＋Azure Bot 資源，建立需 Contributor。
- 未確認：F0 SKU；社群回報 Developer Portal 建單租戶 Bot 偶有失敗、僅 Developer Portal 註冊的 Bot 在真實租戶可能無法送出站訊息（與官方矛盾，需實測）。
- 來源：bot-service-quickstart-registration、agents-in-teams/choose-agent-registration-type、registering-agent-teams-platform。

## 入站驗證
- OpenID metadata：`https://login.botframework.com/v1/.well-known/openidconfiguration`；金鑰：`https://login.botframework.com/v1/.well-known/keys`；至少每 24 小時重抓。
- 檢查：簽章、`iss == https://api.botframework.com`、`aud ==` Bot App ID、有效期（偏差 5 分鐘）、JWT `serviceUrl` claim 等於 activity 根層 `serviceUrl`；失敗 401。
- 未確認：單租戶 Bot 的入站 `iss`（官方 Connector→Bot 路徑未另列；`sts.windows.net/{tenant}` 只出現在 Emulator 路徑）。程式要讓 issuer 可設定並記錄實際 iss。
- 來源：bot-framework-rest-connector-authentication、agents-in-teams/connect-agent-without-sdk。

## 出站
- Token：`POST https://login.microsoftonline.com/{TENANT}/oauth2/v2.0/token`，`grant_type=client_credentials&client_id&client_secret&scope=https://api.botframework.com/.default`，約 3600 秒，快取至過期前。
- 回覆：`POST {serviceUrl}/v3/conversations/{conversationId}/activities/{activityId}`；送到對話尾端：`…/activities`；body 最小 `{"type":"message","text":"…"}`，回傳 `{"id"}`。**一律使用入站 activity 的 serviceUrl，不可寫死。**
- 頻道討論串：新做法（preview）`POST {serviceUrl}/v3/conversations/{channelData.channel.id}/replyChains/{channelData.replyChain.id}`（傳帶 `;messageid=` 的 id 會 400；沒有 replyChain.id 就不要用）；舊做法 `conversation.id`（含 `;messageid=`）直接 POST `/activities`，官方說可繼續用。未確認：兩條落點與 `/activities/{activityId}` 是否一定落在同一討論串。
- 錯誤：429＋`Retry-After`；412／429／502／503／504 指數退避＋抖動；403（`MessageWritesBlocked`、`BotNotInConversationRoster`、`ConversationBlockedByUser`）＝被封鎖或已移除；413＝`MessageSizeTooBig`。

## Activity
- 頻道 @Bot：`text` 含 `<at>名稱</at>`；用 `entities[type=mention]` 的 `text` 欄位從內文 Replace 後 trim；其他人的 mention 保留；不要依賴 text 取使用者資訊。
- `from.aadObjectId`（官方 1:1 範例有）；`channelData.tenant.id` 所有情境都有；`channelData.team.id`、`channelData.channel.id` 只在頻道情境；`channelData.replyChain.id` 新討論串欄位；私訊 `conversationType == "personal"`、`channelData` 只有 tenant、`conversation.id` 以 `a:` 開頭。
- 未確認：頻道 `conversationType` 的值、頻道訊息是否帶 `from.aadObjectId`；官方頻道範例是舊的。**判斷頻道用 `channelData.channel.id`／`team.id` 存在與否。**

## 時限與速率
- 「Respond within 25 seconds」，先回 200 再非同步。重送行為官方無明文（社群說至少一次、約 10–15 秒無回應會重送），**以 `activity.id` 去重**。
- 主動回覆可行：保存 serviceUrl、conversation id、tenant；Bot 須仍安裝；無「延後多久」的官方上限。
- 速率（會變）：每 bot 每 thread 1 秒 7、2 秒 8、30 秒 60、3600 秒 1800；每 app 每租戶 50 RPS。

## 訊息
- 單則上限 100 KB（官方建議 ≤80 KB，UTF-16 計）；`textFormat`：`markdown`（預設基本子集）、`extendedmarkdown`（官方推薦，逐則設定）、`xml`、`plain`。Typing：`{"type":"typing"}`。

## manifest 與安裝
- 根層必要：`manifestVersion`、`version`、`id`(GUID)、`developer{name≤32,websiteUrl,privacyUrl,termsOfUseUrl}`、`name{short≤30,full≤100}`、`description{short≤80,full≤4000}`、`icons{outline 32x32,color 192x192}`、`accentColor`。`bots[]`：`botId`、`scopes`（`personal`／`team`／`groupChat`）。最新 schema 1.31；下限官方未規定（我們用 1.16，**未查證**，若 Teams 拒絕要調整）。
- 上傳自訂應用程式需租戶允許（Teams 管理中心 Setup Policies → Upload custom apps；最長 24 小時生效），否則交管理員。
- 無 RSC：頻道與群組只收到被 @ 的訊息；私有頻道 Bot 不能發訊息。

## 端點
- 必須是公開 HTTPS（官方範例用 devtunnel；未提 ngrok，固定網域理論上可行，**需實測**）。socket mode（SignalR）為公開預覽，不採用。

## 裝置代碼登入（子專案 B，**尚未查證**）
實作 B 前必須先查官方文件：`/oauth2/v2.0/devicecode` 與 `/token`（`grant_type=urn:ietf:params:oauth:grant-type:device_code`）的參數、輪詢間隔、錯誤碼（`authorization_pending`、`slow_down`、`expired_token`），以及公用用戶端流程是否需在 Entra 應用程式註冊開啟，並更新本檔。
