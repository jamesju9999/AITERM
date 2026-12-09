# Teams 機器人（每個專案可接自己的 Bot）設計

日期：2026-12-09　狀態：待使用者審閱　參考：`2026-12-02-line-channels-design.md`（同一套做法）

## 問題

Teams 機器人的憑證（App ID、租戶 ID、client secret）目前是**整台 server（或整個桌面版）只有一組**。後果：

1. 在 Azure 建了兩個 Bot（每個專案一個）也只收得到一個：入站驗證要求 JWT 的 `aud` 等於全域 App ID，另一個 Bot 的請求一律 401；回覆也只用那一組 secret。
2. 同一個人必須同時在兩個專案時，兩個專案共用一個 Bot，訊息無法判斷歸屬，被 `ambiguous_project` 靜默丟掉（只計入統計，沒有提示）。

## 目標

- 可以設定**多個 Bot**；**每個專案選擇要接哪個 Bot**。來自某個 Bot 的訊息只進接這個 Bot 的專案，並用同一個 Bot 回覆。
- 同一個人在兩個專案的白名單、各用不同的 Bot，互不干擾。
- 舊設定零遷移：現有的那一組憑證自動成為 `default` Bot，行為與測試不變。
- 桌面版（本機）與 server 同一份核心、兩邊都有設定畫面與測試。

## 不做

- 每個 Bot 各自的埠或各自的公開網址（所有 Bot 共用同一個埠與同一個 ngrok 網址，用 JWT 的 audience 區分）。
- 每個 Bot 各自的租戶允許清單與 issuer（維持全域一份；租戶 ID 則每個 Bot 各填）。
- 「頻道 → 知識庫定期同步」（`teams_sync`）：它走使用者的裝置代碼登入，沒有用到 Bot 憑證，不受影響。
- 同一個 App ID 登記成兩個 Bot（儲存時拒絕）。

## 現況（已查證）

| 項目 | 現在 | 位置 |
|---|---|---|
| App ID、租戶 ID、公開網址 | `GlobalConfig.teams_app_id / teams_tenant_id / teams_public_url` | `config.rs` |
| client secret | 祕密庫單一鍵 `teams_bot_secret` | `teams_api.rs` |
| 入站驗證 | `AuthSettings.app_id` 比對 `aud`，單一 App ID | `teams_auth.rs`、`teams_inbound.rs` |
| 要不要開監聽 | `wanted`：全域 App ID 非空 且 有專案 `teams_enabled` | `teams_server.rs` |
| 歸屬 | 白名單比對，多個專案命中 → `ambiguous_project` | `route_with_files` |
| 回覆、測試連線、安裝包 | 一律用全域那一組 | `reply.rs`、`routes_teams.rs`、`teams_manifest.rs`、桌面 `intake/teams.rs` |
| 未知寄件者 | `teams_unknown` 主鍵 `address`，全域一份 | `teams_store.rs` |
| 補收暫存 | `intake_held.channel`（Teams 目前空字串） | `held.rs` |

## 設計：Bot 為中心

「Teams Bot」＝一個 Azure Bot（名稱＋App ID＋租戶 ID＋client secret）。**專案只選擇要接哪個 Bot，不自己存憑證。**

### 規則

1. 設定裡有一份 **Bot 清單**，存 intake 設定鍵 `teams_bots`：`[{id, name, enabled, app_id, tenant_id}]`。`default` 永遠存在。
2. `default` Bot 沿用**既有**資料：App ID、租戶 ID 仍讀 `teams_app_id / teams_tenant_id`，secret 仍是 `teams_bot_secret`，公開網址仍是全域 `teams_public_url`。舊安裝不需任何操作。
3. 其他 Bot：id 為 `[a-z0-9][a-z0-9-]{0,31}`（`default` 保留），secret 存祕密庫 `teams_bot_secret:<id>`（桌面版存鑰匙圈、server 存密鑰檔），App ID 與租戶 ID 存在清單裡。
4. **專案設定多一個欄位 `teams_bot`**（`Config`，`#[serde(default)]`，空字串＝`default`）。一個專案接一個 Bot；一個 Bot 可被多個專案接。
5. **路由**：某個 Bot 收到訊息時，候選專案＝「`teams_enabled` 且 `teams_bot` 等於該 Bot」的專案。只有一個候選時沒有歧義；有多個時沿用既有白名單判斷與 `ambiguous_project`。這就解決「同一個人跨兩個專案」：兩個專案各接各的 Bot，就不會同時是候選。
6. **App ID 不可重複**：兩個 Bot 不能填同一個 App ID（儲存時拒絕，指出重複的 Bot 名稱）。
7. 租戶允許清單、issuer 維持全域（`teams_allowed_tenants`、`teams_issuers`）。若 Bot 清單中某個 Bot 的租戶 ID 不在允許清單，沿用現行規則：清單空時只允許該 Bot 自己的租戶 ID。

### 入站（一個網址、依 audience 分 Bot）

所有 Bot 的**訊息端點都填同一個網址** `<公開網址>/teams/messages`，不需要多條隧道。流程：

1. 先**不驗簽**地解出 JWT payload 的 `aud`（只用來挑 Bot，不信任它）。
2. 找 App ID 等於 `aud` 的已啟用 Bot；找不到 → 401（與現在 audience 不符同一結果，不洩漏有哪些 Bot）。
3. 用**該 Bot 自己的 App ID** 做完整驗證（簽章、issuer、audience、時間、serviceUrl，沿用 `teams_auth`）→ 租戶檢查 → 去重 → 解析。
4. 通過後，Bot 的 id 隨訊息交給建立項目的流程，候選專案限縮為接這個 Bot 的專案。

去重鍵維持 `(對話, activity id)`；activity id 在不同 Bot 之間理論上可能重複，所以去重鍵加上 Bot id 前綴（`default` 不加，保持舊資料相容）。

「要不要開監聽」改為：至少一個已啟用的 Bot 有 App ID，且有專案接它並啟用 Teams。

### 出站（回覆、附件下載、測試）

- 項目所屬專案的 `teams_bot` 決定用哪一組憑證：取 token 的 `TeamsApi` 依 Bot 建立並**各自快取 token**（現在 `HttpTeamsApi` 已是每個實例一份快取，所以每個 Bot 一個實例即可）。
- `send_item_reply`、附件下載（`BotToken` 類）、「測試連線」都改成帶 Bot id。
- 項目已保存的對話資訊（`ConvRef`）不變；Bot 由專案決定，不另存到項目上。專案後來改接別的 Bot 時，既有項目的回覆會用新的 Bot，但 Teams 對話是綁 Bot 的，會失敗並顯示原因（見「風險」）。

### 未知寄件者與補收

- `teams_unknown` 加欄位 `bot TEXT NOT NULL DEFAULT 'default'`，主鍵改為 `(bot, address)`（重建表遷移，舊資料屬於 `default`，要有測試保證保留）。同一個人透過兩個 Bot 傳訊息，會在兩個 Bot 底下各出現一筆。
- 補收暫存 `intake_held.channel` 對 Teams 改存 Bot id（舊資料空字串視為 `default`）。把某人加入專案白名單時，只補開同一個 Bot 的暫存訊息。
- 「加入白名單」按鈕：未知清單依 Bot 分組顯示，按下時加入**接這個 Bot 的專案**；該 Bot 有多個專案時要選專案（沿用現有選專案介面）。
- `forget_unknown` 與清除暫存都帶 Bot。

### 資料與遷移

- `Config.teams_bot: String`（專案設定）。
- Bot 清單：intake 設定鍵 `teams_bots`，`default` 沒存也補上，欄位由全域設定補齊。
- 遷移全部是**加欄位／重建表**，不需手動操作；舊資料庫升級後行為不變。
- `GlobalConfig` 的 `teams_app_id / teams_tenant_id` 保留，語意是 `default` Bot 的設定（避免改動既有序列化、既有測試與舊版桌面連線）。

### 管理介面

Server 管理 API（比照 `/v1/line/channels…`；`/v1/teams/credentials`、`/v1/teams/test`、`/v1/teams/status` 保留，等同 `default`）：

- `GET /v1/teams/bots`：清單與每個 Bot 的狀態（已設定、有 secret、App ID、租戶、端點網址、監聽中、統計）。
- `POST /v1/teams/bots`（新增）、`PATCH /v1/teams/bots/{id}`（改名／啟用／停用）、`DELETE /v1/teams/bots/{id}`（仍有專案接著時拒絕並列出專案名稱；`default` 不可刪，可停用）。
- `PUT /v1/teams/bots/{id}/credentials`、`DELETE …/credentials`、`POST …/test`、`GET …/manifest`（安裝包用該 Bot 的 App ID）。
- 未知寄件者：`GET /v1/teams/unknown` 回傳含 `bot` 欄位。
- 寫入類端點一律只限管理員，回應不含 secret；每次改動寫稽核紀錄，改動後呼叫 `channels::reload`。
- 舊版桌面連新版 server：沒有 `bot` 欄位的請求視為 `default`；新版桌面連舊版 server 用 `too_old` 轉成升級提示（沿用既有做法）。

桌面版（本機模式）對應的 Tauri 命令加 `bot` 參數（`Option<String>`，空＝default），連到 server 時轉發（`remote_or!`）。

### 設定畫面

- Teams 區塊新增「Bot」清單：新增／改名／停用／刪除；每個 Bot 有 App ID、租戶 ID、Client secret（已設定只顯示「已儲存」）、**訊息端點與複製鈕**、「儲存憑證」「清除憑證」「測試連線」、下載安裝包。公開網址仍是全域一個，所有 Bot 顯示相同的端點。
- 專案設定的 Teams 分頁新增下拉「接哪個 Bot」（預設 default），並在 Bot 未設定憑證時就地提示。
- 「未加入的寄件者」依 Bot 分組。
- 歸屬不明（`ambiguous_project`）被擋下時，在 Teams 區塊顯示統計與原因，不再靜默。
- zh-TW 與 en 都補，注意語系漂移測試。

### 安全

- 先解 `aud` 只用於選 Bot，之後的完整驗證仍以該 Bot 的 App ID 為準；`aud` 找不到對應 Bot 與驗證失敗同為 401，不洩漏 Bot 清單。
- secret 仍不外傳（API 只回「已設定／未設定」）；清單與稽核紀錄不含 secret。
- Bot id 在路徑與祕密庫鍵名中，格式嚴格驗證。
- 暫存的陌生人訊息沿用補收功能的保護（天數、數量上限、可清除），範圍按 Bot 隔離。

### 相容性與風險

- 舊安裝：沒有 Bot 清單、專案沒有 `teams_bot` ＝ 全部屬於 `default`，行為與既有測試完全不變（**既有測試必須原樣通過**）。
- 風險 1：專案改接另一個 Bot 後，舊項目的回覆會失敗（Teams 對話屬於原本的 Bot）。處理：改接時提示；失敗訊息要看得懂。
- 風險 2：兩個專案接同一個 Bot 且白名單重疊 → 仍是 `ambiguous_project`（既有行為，但現在要顯示出來）。
- 風險 3：同一個人同時在兩個 Bot 的租戶（AAD 物件 ID 相同）→ 位址 `teams:<aadId>` 相同，各 Bot 自己的白名單判斷，不互相影響。
- 風險 4：Bot 數量多時每個 Bot 各一份 token 快取與 HTTP client；設上限（例如 10 個）。
- 風險 5：實機要兩個 Azure Bot 才能完整驗證，自動化測試用假金鑰與假簽章（沿用 `teams_auth` 既有的 `StaticKeys`）。

## 測試

核心（`aiterm-intake-core`）：
- Bot 清單：default 永遠存在、id 格式、重複 id、App ID 重複被拒、刪除使用中的 Bot 被拒並列出專案。
- 入站：用兩個 Bot 各自簽的 token 打同一路徑，各自進對應專案；`aud` 不在清單 → 401；`aud` 是 A 但用 B 的金鑰簽 → 401；停用的 Bot → 401；租戶不允許 → 403。
- 路由：同一個人在兩個專案白名單、各接不同 Bot，兩邊各自能收到且不歸屬不明；同一個 Bot 兩個專案重疊仍是 `ambiguous_project`。
- 去重：不同 Bot 的相同 activity id 不互相擋。
- 出站：回覆用該專案 Bot 的憑證與 token 快取（兩個 Bot 不混用）。
- 未知寄件者與補收：按 Bot 分開、同一個人兩個 Bot 各一筆、加入白名單只補開同 Bot 的暫存；舊表遷移後資料保留在 `default`。
- 每條新規則先證明測試會紅。

Server：管理 API 的權限（非管理員 403）、不含 secret、改動後監聽重載、稽核紀錄、舊版請求相容（不帶 `bot` 視為 default）。

前端：Bot 清單的新增／刪除／被專案使用時的拒絕、專案選 Bot、未知清單分組、歸屬不明提示。

驗證：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`）、`npm run test`、`npx tsc -b`。

## 桌面與 server 對應

兩邊都做：Bot 清單、專案選 Bot、依 audience 分流、出站、未知清單與補收、設定畫面、測試。無刻意差異。

## 實機驗證清單（實作後）

1. 兩個 Azure Bot 的訊息端點都填 `https://<公開網址>/teams/messages`，各自在 Teams 傳訊息，分別進對應專案。
2. 同一個 Teams 帳號同時在兩個專案白名單，兩個 Bot 都能收發。
3. 兩個專案各自用各自的 Bot 回覆（確認對話裡顯示的是對應的 Bot 名稱）。
4. 舊的單一 Bot 安裝升級後不用任何操作。
5. 刪除使用中的 Bot 被拒並列出專案名稱。

## 實作紀錄（2026-12-09）

### 已實作範圍

Bot 清單（default 永遠存在）、依 JWT `aud` 分流入站、專案選 Bot、出站用該專案 Bot 的憑證與 token 快取、未知寄件者與補收暫存按 Bot 分開、舊表遷移後資料留在 `default`、server 管理 API 與稽核、桌面版本機監聽與命令、設定畫面（Bot 清單、專案選 Bot、歸屬不明提示）、桌面與 server 的測試。收尾時補了一個缺口：桌面本機模式的 `ambiguous_dropped` 原本寫死 0，現在與 server 共用同一個查詢（`teams_server::ambiguous_dropped`）；畫面上改讀 default 的狀態，所以選到非 default 的 Bot 也看得到。

### 與規格不同之處

- 稽核事件多了 `teams.bot.disable`（停用與啟用各一個事件）。
- `GET /v1/teams/bots` 成員可讀（不限管理員）；寫入仍限管理員。
- 統計欄位（最近入站、拒絕原因、拒絕次數、`ambiguous_dropped`）仍是全域一份，不分 Bot。
- Bot 代號由名稱自動產生，畫面上沒有手動填寫代號的欄位。
- 補收暫存數按位址顯示，不分 Bot。
- 補收暫存的每人上限在各 Bot 之間共用。
- 「使用中」的判斷是：專案 `teams_enabled` 且接這個 Bot。
- `intake_teams_status` 連 server 時仍是 default Bot 的狀態（Bot 清單走 `intake_teams_bots`）。

### 尚未實機驗證清單

沿用上面「實機驗證清單」五項，目前全部未做（需要兩個 Azure Bot）：

1. 兩個 Bot 的訊息端點填同一個網址，各自收訊息並進對應專案。
2. 同一個 Teams 帳號同時在兩個專案白名單，兩個 Bot 都能收發。
3. 兩個專案各自用各自的 Bot 回覆。
4. 舊的單一 Bot 安裝升級後不用任何操作。
5. 刪除使用中的 Bot 被拒並列出專案名稱。

另外，設定畫面（含歸屬不明提示）只有元件測試，沒有在真實視窗看過。
