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
- 圖片附件用 base64 data URI（`contentType`＋`contentUrl`）：**私訊實機（2026-12-16）data URI 約 99 萬字元仍被接受且顯示正常**，不受 100 KB 上限限制（官方兩份文件說法矛盾，以實測為準）。官方上限 1024×1024、1 MB。頻道實機（PNG 28 KB）也正常，且落在同一個討論串。
- 頻道檔案：`filesFolder` → `PUT …:/{檔名}:/content` → Markdown 連結 `webUrl`，實機通過（2026-12-16，`Files.ReadWrite.All` 應用程式權限；檔名含中文、空格、括號，括號在連結裡要編碼）。`GET {serviceUrl}/v3/teams/{頻道 id}` 查不到團隊（404），團隊識別碼要靠入站的 `aadGroupId` 或頻道連結的 `groupId`。

## manifest 與安裝
- 根層必要：`manifestVersion`、`version`、`id`(GUID)、`developer{name≤32,websiteUrl,privacyUrl,termsOfUseUrl}`、`name{short≤30,full≤100}`、`description{short≤80,full≤4000}`、`icons{outline 32x32,color 192x192}`、`accentColor`。`bots[]`：`botId`、`scopes`（`personal`／`team`／`groupChat`）。最新 schema 1.31。**實機（2026-12-03）：manifest 1.16 被 Teams 桌面版拒收**（對話框只寫「無法解析應用程式清單」，展開才看到真因：要求 `supportsChannelFeatures=tier1`）。該欄位是**頂層**屬性，從 **1.25** 起才有；改用 1.25＋`"supportsChannelFeatures":"tier1"` 後上傳成功。Developer Portal 匯入 1.16 的 zip 只當發佈警告（仍可匯入），但 Teams 用戶端直接上傳會當成錯誤——兩邊嚴格度不同，要以用戶端為準。zip 的壓縮方式（Stored vs Deflate）尚未單獨驗證：成功的 C 版是系統 `zip` 的 Deflate，程式輸出的 Stored 版（D）待驗。

## 私訊檔案的驗證新規定（2026-12-16 查證）
來源：https://learn.microsoft.com/en-us/microsoftteams/platform/bots/how-to/bots-filesv4 （2026-12-12 更新；內容於 2026-11-20 大改）

- **現況：我們不支援私訊檔案。** manifest 是 `supportsFiles: false`，官方寫明此時使用者在私訊裡無法附檔。`teams_source.rs` 雖有解析 `file.download.info`，用我們的安裝包走不到。
- 只影響私訊檔案的 `downloadUrl`／`uploadUrl`。Bot Framework token 可繼續用 client secret；Graph（頻道檔案）與圖片附件不使用這兩種網址。
- 時程：
  - 現在：網址帶 `tempauth` 參數，有沒有 token 都能用。
  - **2027-01-15**：RSC 權限 `File.ReadSelected.User`（只下載）、`File.ReadWriteSelected.User`（含上傳）開放。**在此之前寫進 manifest 會讓 App 裝不起來**，已安裝的人也會停在舊版。
  - **2027-03-01**：`tempauth` 取消，沒帶 token、或 token 是用 client secret 取得的，一律 401。
- 日後支援時要做：`supportsFiles: true`；在 Bot 的應用程式註冊加憑證、同盟身分識別（FIC）或受控識別；token 的 scope 是 `https://<網址的主機>/.default`，下載與每次上傳請求都要帶；manifest 的 `authorization.permissions.resourceSpecific` 加上述 RSC 權限（類型 `Application`）。
- 決定：私訊檔案另立一案，等 2027-01-15 之後再做。

## 實機驗證紀錄（2026-12-03，私訊情境）
- 已驗證：Azure Bot（F0、單租戶、新建 App）＋Microsoft Teams 通道＋訊息端點 `https://aiterm.ngrok.app/teams/messages`（ngrok 固定網域可用）→ 真實 Teams 私訊打進來，入站 JWT（單租戶）驗證通過、200；未知寄件者記錄（`from.aadObjectId`、顯示名稱）；去重；加入白名單後開題、AI 處理 done、回覆位址已存；使用者確認回覆送回 Teams。
- Teams 管理的 Developer Portal 註冊單租戶 Bot 實測失敗兩次（「The dependent service could not complete the request」），並在租戶留下孤兒 Entra 應用程式；改走 Azure Bot（需 Azure 訂用帳戶，F0 免費）才成功。
- 尚未驗證：頻道 @Bot、群組聊天、replyChains 落點、403／413 實際格式、重送行為、裝置代碼登入與頻道匯出。
- 上傳自訂應用程式需租戶允許（Teams 管理中心 Setup Policies → Upload custom apps；最長 24 小時生效），否則交管理員。
- 無 RSC：頻道與群組只收到被 @ 的訊息；私有頻道 Bot 不能發訊息。

## 端點
- 必須是公開 HTTPS（官方範例用 devtunnel；未提 ngrok，固定網域理論上可行，**需實測**）。socket mode（SignalR）為公開預覽，不採用。

## 裝置代碼登入（子專案 B，2026-12-03 查證）

### 0. 桌面版現況（讀 `src-tauri/src/teams/auth.rs`、`src-tauri/src/commands/teams.rs`）
- 登入方式：授權碼＋PKCE（S256），公用用戶端、**不帶 client secret**；回呼 `http://localhost:{隨機埠}`，`prompt=select_account`，`response_mode=query`。
- client id／tenant：**沒有內建 client id**，`TeamsConfig.client_id`、`tenant_id` 由使用者在設定填自己的 Entra 應用程式註冊（`require_ids` 檢查非空）；端點一律 `https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/...`（用租用戶 GUID，不是 common／organizations）。
- scopes：`ChannelMessage.Read.All Team.ReadBasic.All Channel.ReadBasic.All User.Read offline_access`，勾附件再加 `Files.Read.All`。沒有 `openid`。
- token 儲存：只存 refresh token，OS keyring 鍵 `teams:refresh_token`；每次要用就 `grant_type=refresh_token` 換新 access token（不快取 access token），回應若帶新 refresh token 就覆寫 keyring。
- 錯誤處理：`token_error` 只取 `error_description` 組字串，**沒有依 `error` 欄位分流**（裝置代碼輪詢必須改成依 `error` 分流，見下）。
- 註冊型態：`2026-11-30-teams-knowledge-source-design.md` 記載使用者的註冊為「單一租用戶、公用用戶端流程已啟用、行動和桌面平台重新導向 URI `http://localhost`（皆已確認）」。

### 1. 取得裝置代碼
`POST https://login.microsoftonline.com/{tenant}/oauth2/v2.0/devicecode`，`Content-Type: application/x-www-form-urlencoded`
- 參數：`tenant`（路徑，必填；`common`／`consumers`／`organizations` 或租用戶 GUID／網域）、`client_id`（必填）、`scope`（必填，空白分隔）。**沒有 client_secret、沒有 redirect_uri。**
- 使用者有 15 分鐘完成登入（`expires_in` 預設值）；官方：只在使用者表示要登入時才發這個請求。
- 回應（JSON）：
  - `device_code`（String）：輪詢 `/token` 用，不給使用者看。
  - `user_code`（String）：給使用者在另一台裝置輸入的短碼。
  - `verification_uri`（URI）：使用者要去的網址（社群／範例常見為 `https://microsoft.com/devicelogin`，**以回應值為準，不可寫死**）。
  - `expires_in`（int）：`device_code`／`user_code` 幾秒後失效。
  - `interval`（int）：兩次輪詢之間至少等幾秒。
  - `message`（String）：給人看的說明文字；可在請求 URL 加 query `?mkt=zh-TW` 之類取得在地化版本（未確認：`mkt` 對 zh-TW 的實際輸出，需實測）。
  - 官方明說**不提供** `verification_uri_complete`（RFC 8628 的選用欄位），所以畫面要同時顯示網址與代碼。

### 2. 輪詢 token
`POST https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token`
- 參數：`tenant`（同第一步）、`grant_type=urn:ietf:params:oauth:grant-type:device_code`、`client_id`（須與第一步相同）、`device_code`。官方範例沒有 `scope`、沒有 secret。
- 成功：`token_type`（Bearer）、`scope`、`expires_in`、`access_token`、`refresh_token`（**只有原 scope 含 `offline_access` 才發**）、`id_token`（只有含 `openid` 才發）。
- 錯誤（官方「Expected errors」表，依 JSON `error` 欄位判斷）：
  | error | 意義 | 處理 |
  |---|---|---|
  | `authorization_pending` | 使用者還沒完成、也沒取消（AADSTS70016） | 至少等 `interval` 秒再重送 |
  | `authorization_declined` | 使用者拒絕 | 停止輪詢，回到未登入 |
  | `bad_verification_code` | `/token` 不認得送來的 `device_code`（AADSTS70018 的說明則是「使用者輸入錯的 user code」） | 官方：確認送的是正確 `device_code`；實務上停止並顯示錯誤讓使用者重來 |
  | `expired_token` | 超過 `expires_in`（AADSTS70019 CodeExpired） | 停止輪詢，回到未登入，讓使用者重新取得代碼 |
- `slow_down`：**Microsoft 文件的表格沒有列**。RFC 8628 §3.5 規定：仍在等待、但之後**每次**間隔都要加 5 秒。實作照 RFC 處理（遇到就 interval += 5 並持續生效）；未確認：Entra 實際是否會回 `slow_down`。
- 其他非預期錯誤（`invalid_grant`、`invalid_client`、`unauthorized_client`、`invalid_scope`、`consent_required`、AADSTS530035／53003 等）→ 停止輪詢並顯示原因。
- 輪詢規則（整理）：第一次輪詢前先等 `interval`；每次間隔 ≥ `interval`（+ 累加的 slow_down）；總時長不超過 `expires_in`，到期主動停止；同一使用者同時只允許一個進行中的裝置代碼流程。
- 錯誤判斷依據：官方錯誤碼頁明說 `error` 欄位「should be used to react to errors」，`error_description`「Never use this field to react to an error in your code」；`error_codes`（AADSTS 數字陣列）只供診斷。**程式只依 `error` 分流，AADSTS 碼僅記錄與顯示。**
- 未確認：錯誤回應的 HTTP 狀態碼（一般為 400，官方此頁未寫），程式不可依狀態碼判斷是否 pending，要解析 body 的 `error`。

### 3. 公用用戶端設定與沿用既有 client id
- 官方（desktop app 設定頁「Enable public client flow」）：裝置代碼流程、IWA、帳密流程都不需要 redirect URI，為了和用 client credential 的機密用戶端區分，必須設成公用用戶端：Entra 系統管理中心 → 應用程式註冊 → **Authentication → Advanced settings → Allow public client flows = Yes → Save**。此設定預設為停用（No）。
- 裝置代碼流程本身**不需要 redirect URI、不需要 client secret**；官方授權碼頁也說公用用戶端（原生 App）不可使用 secret。
- 沿用桌面版 client id 的判斷：桌面版本來就是公用用戶端（無 secret）＋單一租用戶＋行動與桌面平台，且設計文件記載「公用用戶端流程已啟用」已確認 → **使用者目前這組註冊理論上可直接用於裝置代碼**，scopes 也可沿用（同一組已授與的委派權限）。但 client id 是使用者自填的，換一位使用者／換一組註冊就不保證已開。
- 未開啟時的症狀：常見回 AADSTS7000218「request body must contain … 'client_assertion' or 'client_secret'」（錯誤碼頁有此碼，但「未開公用用戶端流程 → 7000218」這個對應是社群經驗，**未確認**，需實測：把開關關掉試一次看實際 `error`／`error_codes`）。畫面要把這種錯誤翻成「請到 Entra → 驗證 → 允許公用用戶端流程 設為『是』」。
- **租用戶層級可能整個擋掉裝置代碼**（與 App 註冊無關）：
  - 安全性預設值（Security defaults）啟用時，裝置代碼流程被封鎖；官方：「Starting July 1, 2026, all new Microsoft Entra tenants block device code flow as part of security defaults.」錯誤 AADSTS530035 BlockedBySecurityDefaults。
  - 條件式存取（Conditional Access）可用「Authentication flows → Device code flow」條件封鎖，官方建議組織「get as close as possible to a unilateral block on device code flow」；被擋時預期為 AADSTS53003 BlockedByConditionalAccess（**未確認**：此情境實際回的碼）。
  - 結論：裝置代碼是**可能被組織政策禁止**的流程，server 端要有退路（見第 6 節）。
- `tenant` 用 GUID：單一租用戶註冊要用租用戶專屬端點（與桌面現況一致）；用 `organizations`／`common` 對單一租用戶 App 的行為**未確認**，不採用。
- 個人帳號經 `/common`、`/consumers` 會要求再登入一次；公司帳號不會。我們只用公司帳號＋租用戶 GUID，不受影響。

### 4. Scopes 與管理員同意（Graph permissions reference，Delegated 欄）
| scope | 需管理員同意 | 用途 |
|---|---|---|
| `ChannelMessage.Read.All` | **是** | 以登入者身分讀頻道訊息；`GET /teams/{id}/channels/{id}/messages` 的委派最小權限（個人 Microsoft 帳號不支援） |
| `Team.ReadBasic.All` | 否 | 團隊名稱與描述 |
| `Channel.ReadBasic.All` | 否 | 頻道名稱與描述 |
| `User.Read` | 否 | 登入與讀自己的設定檔 |
| `Files.Read.All` | 否（委派） | 附件；應用程式權限才需管理員 |
| `offline_access` | 否 | 取得 refresh token（裝置代碼成功回應「Issued if the original scope parameter included offline_access」） |
- 與桌面現行 scopes **完全相同**，server 裝置代碼請求直接用 `auth::scopes(include_files)` 產生的字串即可，不需新增權限，也不需重新做管理員同意（同意是綁在 App＋租用戶上，與流程無關；未確認：同一 App 已做過管理員同意時，裝置代碼登入是否完全不再跳同意畫面——預期不會，需實測）。
- 不需要加 `openid`（我們不用 id_token）；若要在畫面顯示「目前登入的是誰」，可用 access token 呼叫 `GET /me`（`User.Read` 已有），不必解析 token。

### 5. Refresh token 換新、有效期與失效
- 請求：`POST /{tenant}/oauth2/v2.0/token`，`client_id`、`grant_type=refresh_token`、`refresh_token`、`scope`（選填，須等於或為原 scope 子集）；`client_secret` 只有 web App 需要，公用用戶端不帶。與桌面現行 `auth::refresh` 相同，裝置代碼拿到的 refresh token 用同一支換新即可。
- 輪替：官方：「Refresh tokens replace themselves with a fresh token upon every use」，舊的不會被撤銷，但要丟棄並改存新的（桌面現行做法正確；server 同樣要每次覆寫保存，且寫入須原子化，避免換到新 token 後寫檔失敗而遺失）。
- 有效期：非 SPA 預設 90 天；`MaxInactiveTime` 90 天、`MaxAgeSingleFactor`／`MaxAgeMultiFactor` = Until-revoked → 實質是**滑動視窗**：90 天內有用到就會一直續；超過 90 天沒用 → AADSTS700082（ExpiredOrRevokedGrantInactiveToken）。自 2021-01-30 起 refresh token 壽命不可再用 token lifetime policy 設定，管理員改用 CA「登入頻率（sign-in frequency）」控制，會造成 AADSTS70043（BadTokenDueToSignInFrequency）。server 定期同步（例如每天）就不會碰到閒置過期，但**登入頻率政策可能讓它每 N 小時／天就要重新登入**。
- Refresh token 綁「使用者＋client」，不綁資源與租用戶；不綁裝置——server 自己用裝置代碼登入取得自己的一把，**不要**從桌面複製 keyring 裡那把（兩邊各自輪替會互相覆蓋語意不清）。
- 撤銷（官方表，公用用戶端 token 欄）：使用者改密碼／SSPR／管理員在 Entra 或 M365 系統管理中心重設密碼（密碼型）、使用者撤銷自己的 refresh token、管理員撤銷使用者所有 refresh token → 撤銷；密碼到期本身不會。
- 換新失敗時的錯誤（依 `error` 分流，AADSTS 僅供顯示）：
  | error | 典型 AADSTS | 意義 | server 處理 |
  |---|---|---|---|
  | `invalid_grant` | 50173（被撤銷／改密碼）、700082（閒置過期）、70043（登入頻率）、50089（flow token 過期）、70000 | refresh token 不能再用 | 標記 **需重新登入**，停止排程同步，保留來源設定 |
  | `interaction_required` | 50076／50079（需 MFA）、53000（裝置不合規）等 | 需要互動 | 標記 **需重新登入**（裝置代碼登入時使用者在瀏覽器完成 MFA） |
  | `consent_required`／`invalid_scope` | 65001 | 權限未同意或 scope 變了（例如剛開啟附件） | 標記需重新登入並提示「可能需管理員同意」 |
  | `unauthorized_client`／`invalid_client` | 700016、7000218、7000112 | App 被刪／停用／設定錯 | 標記設定錯誤，提示檢查 client id、租用戶、公用用戶端開關 |
  | `temporarily_unavailable`／`server_error`／網路錯誤／5xx | — | 暫時性 | **不要**清 token，退避後重試，下一輪排程再試 |
  - CA 直接封鎖（AADSTS53003）、安全性預設值封鎖（530035）在換新時的 `error` 值**未確認**（推測為 `invalid_grant` 或 `interaction_required`）；程式以「除暫時性類別外一律視為需重新登入，並顯示 AADSTS 碼與 `error_description` 前段」處理，不靠猜。
- server 端「需重新登入」的呈現：`/v1/teams-sync/status` 回傳狀態列舉（例如 `signed_out`／`ok`／`needs_relogin`／`config_error`／`transient_error`）＋最後一次錯誤的 `error`、AADSTS 碼、時間；設定頁顯示紅色提示與「重新登入（裝置代碼）」按鈕；排程遇到 `needs_relogin` 就跳過而不是每輪重試打 Microsoft。refresh token 失效時**刪除保存的 token**（避免重複嘗試），來源設定與游標保留，重新登入後從游標續跑。
- 未確認：Graph 呼叫端的 Continuous Access Evaluation（CAE）。只有用戶端宣告 CAE 能力才會拿到長效 token＋claims challenge；我們不宣告，預期只收到一般 401／403。Graph 回 401 時先換一次新 access token 重試，仍 401 再視為需重新登入（需實測）。

### 6. 對實作的結論
**最終端點與參數**（`{tenant}` = 設定的租用戶 GUID，`{client_id}` = 設定的 client id，與桌面同一組）：
1. `POST https://login.microsoftonline.com/{tenant}/oauth2/v2.0/devicecode`，form：`client_id`、`scope=ChannelMessage.Read.All Team.ReadBasic.All Channel.ReadBasic.All User.Read offline_access`（＋`Files.Read.All`）。保存 `device_code`（server 端記憶體或短期狀態，不回傳給前端）；回前端 `user_code`、`verification_uri`、`expires_in`、`message`。
2. 輪詢 `POST https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token`，form：`grant_type=urn:ietf:params:oauth:grant-type:device_code`、`client_id`、`device_code`。間隔 ≥ `interval`；`authorization_pending` 繼續；`slow_down` interval += 5（持續）；`authorization_declined`／`expired_token`／`bad_verification_code`／其他 → 結束並回報。成功必須有 `refresh_token`，否則視為失敗（提示 offline_access）。
3. 之後一律 `POST …/token`，form：`grant_type=refresh_token`、`client_id`、`refresh_token`、`scope`（同上）；每次覆寫保存新 refresh token；失敗依第 5 節分類。
4. 前端 `/login/poll` 不應讓瀏覽器直接打 Microsoft；server 背景輪詢、前端只輪詢 server 的狀態（避免多個前端分頁同時輪詢觸發 slow_down）。
5. 錯誤一律解析 JSON `error`；不依 HTTP 狀態碼或 `error_description` 分流。可共用 `auth.rs` 的 `post_token`，但要把錯誤改成結構化（`error`、`error_codes`、`error_description`），不能只回字串。

**必須實機驗證**：
- 使用者現有註冊上裝置代碼流程能否走通（含是否跳同意畫面、是否拿到 refresh_token）。
- 租用戶是否有安全性預設值／CA 封鎖裝置代碼（2026-07-01 後新建租用戶預設封鎖）；被擋時實際的 `error`＋AADSTS 碼與畫面提示是否合理。
- 把「Allow public client flows」關掉時的實際錯誤（驗證 7000218 對應）。
- Entra 是否真的回 `slow_down`；錯誤回應的 HTTP 狀態碼。
- `message` 的 `mkt` 在地化。
- refresh token 被撤銷（使用者→「登出所有工作階段」或管理員撤銷）後換新時的實際 `error`／AADSTS（預期 `invalid_grant`／50173）。
- CA 登入頻率政策下的 70043 行為（若租用戶有設）。
- Graph 401 時重新換 token 的處理。

### 來源
- 裝置代碼流程：https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-device-code
- 授權碼流程（refresh、token 端點錯誤表、公用用戶端不可用 secret）：https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow
- Refresh token 有效期與撤銷：https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens
- Refresh token 預設值不可設定（MaxInactiveTime 90 天）：https://learn.microsoft.com/en-us/entra/identity-platform/configurable-token-lifetimes
- AADSTS 錯誤碼與「依 error 分流」：https://learn.microsoft.com/en-us/entra/identity-platform/reference-error-codes
- Allow public client flows：https://learn.microsoft.com/en-us/entra/identity-platform/scenario-desktop-app-configuration
- 安全性預設值封鎖裝置代碼：https://learn.microsoft.com/en-us/entra/fundamentals/security-defaults
- CA 封鎖驗證流程：https://learn.microsoft.com/en-us/entra/identity/conditional-access/policy-block-authentication-flows
- Graph 權限（Delegated 欄管理員同意）：https://learn.microsoft.com/en-us/graph/permissions-reference
- 列出頻道訊息權限：https://learn.microsoft.com/en-us/graph/api/channel-list-messages
- `slow_down` 定義（非 Microsoft，IETF）：https://datatracker.ietf.org/doc/html/rfc8628#section-3.5
