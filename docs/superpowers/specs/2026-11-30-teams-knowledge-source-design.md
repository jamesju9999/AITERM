# Teams 頻道作為知識庫來源 設計規格

日期：2026-11-30

## 目標

讓使用者把 Microsoft Teams 頻道的歷史訊息（含回覆與附件）同步進 AITerm 知識庫，成為可搜尋、可問答的來源。

## 範圍

- 納入：選定團隊／頻道的主貼文與所有回覆、可選的附件與 SharePoint 檔案、增量同步。
- 不納入：1:1／群組聊天（chats）、背景自動輪詢、把訊息回寫到 Teams、application 權限（僅委派權限）。

## 做法

Teams 訊息匯出成 Markdown 檔，寫進筆記本的磁碟資料夾，再交給現有知識庫同步（掃描、切塊、向量化）。知識庫既有程式（`src-tauri/src/knowledge_base/`）與 schema 不動。

## 元件

| 檔案 | 責任 |
|------|------|
| `src-tauri/src/teams/auth.rs` | PKCE 授權碼登入：開系統瀏覽器，`http://localhost` 回呼。refresh token 存 OS keyring；用戶端 ID／租用戶 ID 存 config。 |
| `src-tauri/src/teams/graph.rs` | Graph 客戶端：列團隊（`/me/joinedTeams`）、列頻道、抓訊息與回覆、處理 `@odata.nextLink` 分頁、429 `Retry-After`。 |
| `src-tauri/src/teams/export.rs` | 把 thread 轉成 Markdown 並寫檔；下載附件。 |
| `src-tauri/src/commands/teams.rs` | Tauri command：登入／登出、列團隊與頻道、執行同步、讀取狀態。 |
| `src/ipc/` 與設定頁 | 型別化 IPC 包裝與 UI；字串進 `src/lib/i18n.ts`（en／zh-TW 同步補齊）。 |

## 輸出格式

路徑：`<筆記本資料夾>/teams/<團隊>/<頻道>/YYYY-MM-DD-<主題或首句>-<訊息id>.md`，一個 thread 一個檔。

- Frontmatter：`channel`、`team`、`author`、`created`、`last_modified`、`web_url`（Teams 原文連結）。
- 內文依時間排列主貼文與回覆：`作者 時間：內容`。
- HTML 轉純文字，保留程式碼區塊、@提及、連結。已刪除訊息略過。
- 附件放同名子資料夾，thread 內以相對路徑引用。docx／pdf 等由既有 `document_convert` 處理。
- 路徑中的團隊／頻道／主題要做檔名清理，需同時在 macOS、Windows、Linux 合法（保留字元、尾端句點與空白、長度上限）。

## 同步行為

- 設定頁：貼上用戶端 ID／租用戶 ID → 登入 → 勾選團隊與頻道 → 附件開關 → 選擇目標筆記本 → 手動「同步」。
- 首次預設抓完整歷史（可選「只同步最近 N 個月」）；之後依各頻道的游標增量抓取，內容有變才覆寫該檔。
- **Graph 的限制（2026-12-02 實機驗收發現，官方文件逐字）：** 「列出頻道訊息」API 只支援 `$top`（≤50）與 `$expand`，**不支援 `$filter`／`$orderby`**；結果依「整條回覆鏈（根訊息加所有回覆）的最後修改時間」由新到舊排序。因此不能用伺服器端過濾做增量。作法：以 `$top=50&$expand=replies` 逐頁取得，回覆由列表內嵌帶回（超過 200 則的才用 `replies@odata.nextLink` 補抓）；計算每串的「回覆鏈最後修改時間」，與游標比較，**連續 20 串都不比游標新就停止翻頁**。游標＝本輪看過的最大回覆鏈修改時間。「只同步最近 N 個月」用同一套提早停止，邊界是 `now - 30×N 天`。
- 邊抓邊寫：每抓到一頁就立刻處理（最多 4 串並行）並寫檔，對話框顯示「已處理 N／已找到 M 個討論串」。
- 寫檔後呼叫既有 `sync_notebook`，由內容雜湊決定是否重新向量化。

## 權限

已授與（委派）：`ChannelMessage.Read.All`、`Team.ReadBasic.All`、`Channel.ReadBasic.All`、`offline_access`、`User.Read`。

第一版含附件，需另加 `Files.Read.All`（委派）並再次授與管理員同意。缺少時：附件略過，設定頁提示補權限，文字仍照常同步。

Azure 端設定：單一租用戶、公用用戶端流程已啟用、行動和桌面平台重新導向 URI 為 `http://localhost`（皆已確認）。

## 錯誤處理

- 403／管理員未同意：訊息指出缺哪項權限。
- Token 過期：自動以 refresh token 更新；失敗則要求重新登入。
- 單一頻道無權限或已刪除：略過並記錄，不中斷整次同步。
- 429：依 `Retry-After` 等待後重試，有上限次數。
- 附件下載失敗：thread 保留文字並註記該附件失敗。

## 安全

- refresh token 只存 keyring，不寫入 config 或匯出檔，不跨 IPC 給前端。
- 回呼監聽只綁 `127.0.0.1`，驗證 `state`，授權完成即關閉。
- 匯出內容屬公司機敏資料；資料只落在使用者選定的筆記本資料夾，不送外部服務（向量化沿用使用者已設定的 embedding 供應商）。

## 測試

- wiremock 模擬 Graph：分頁、回覆、增量、429、403、附件。
- 單元測試：HTML 轉 Markdown（程式碼區塊、提及、已刪除）、檔名清理（含 Windows 保留字）。
- PKCE 與 state 驗證測試。
- 實機驗收：用真實租用戶同步一個頻道，確認知識庫問答能引用 Teams 內容。

## 平台

僅用 HTTP 與 localhost 回呼，macOS／Windows／Linux 通用；無平台專屬 API。
