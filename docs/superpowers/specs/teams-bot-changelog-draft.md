# Teams 機器人與定期同步：CHANGELOG 草稿（尚未放進 CHANGELOG，未打 tag）

> 只寫看得到的行為。以下全部只有自動化測試驗證，真實 Teams／真實租戶尚未驗證；發佈前請先實機走一次，再決定措辭。

## 桌面版（CHANGELOG.md 新段落草稿）

### 新增
- **Teams 應用程式包可換圖示**：產生安裝包時可選自己的 PNG 圖示（會自動置中裁成正方形並縮放），沒選就用 AITerm 圖示；每次產生的版本號自動遞增，重新上傳可直接用 Teams 的「更新」。
- **Teams 當收訊管道（機器人）**：同事在 Teams 頻道 @機器人，或私訊機器人，就會進問題收集並由 AI 處理、回到同一個對話。設定頁新增「Teams」分頁：三步驟建立機器人、填 App ID／租戶／密鑰／公開網址、產生 Teams 應用程式包（.zip）。未知寄件者可一鍵加入白名單。
- **Teams 定期同步**：設定頁「Teams 同步」可用裝置代碼登入，選頻道、設間隔（預設 6 小時、最短 15 分鐘），定期把頻道內容同步成 Markdown，再一鍵加入專案參考資料夾。連到 server 時改由 server 同步。

### 注意
- 機器人須為單租戶；上傳自訂應用程式可能需要租戶管理員許可；Teams 頻道只收到被 @ 的訊息。
- 組織可能封鎖裝置代碼登入（AADSTS530035／53003）。
- 連 server 時，同步資料夾在 server 上，只有 server 自己處理的題目讀得到。

## intake-server（CHANGELOG-intake-server.md 新段落草稿；Cargo 版本 0.11.0）

### 新增
- Teams 機器人收訊：`POST /teams/messages`（與 LINE 共用同一監聽埠），`/v1/teams/*` 設定與狀態 API。
- Teams 定期同步：`/v1/teams-sync/*`（裝置代碼登入、來源管理、立即同步、加入專案參考資料夾）；輸出在 `<資料目錄>/teams-kb/`。成員唯讀、管理員可改。
- 祕密檔改為先寫暫存檔再改名（原子寫入）。

## 未實機驗證清單
（已實機驗證：私訊與頻道 @Bot 收訊→白名單→開題→AI→回覆、單租戶入站 JWT、ngrok 固定網域、manifest 1.25＋tier1、自訂圖示與預設 AITerm 圖示、重新上傳要用「更新」。）尚未驗證：群組聊天、頻道 `aadObjectId` 細節、replyChains 與 activities 落點、程式輸出的 Stored 格式 zip 是否被 Teams 接受、裝置代碼登入（同意畫面、refresh token、被組織政策擋下的實際錯誤）、`slow_down`、真實鑰匙圈三平台、設定畫面實際排版。
