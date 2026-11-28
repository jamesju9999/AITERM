# Server 管理介面補齊：專案、成員、Telegram 聊天室偵測

> 來源：使用者問「server 是否只有命令列」，確認後要求補 1～3（2026-11-28）。每個任務先寫會紅的測試，再實作。

**Goal:** 連到 server 的管理員，不碰命令列就能新增／改名／刪除專案、管理成員（列出、發邀請碼、撤銷）、偵測 Telegram 聊天室 ID。
**Architecture:** server 補成員 API 與 Telegram 偵測 API（專案 API 已有）；桌面 `remote.rs` + `commands.rs` 加指令；`IntakeView` 設定頁加三張卡片（只有管理員可編輯，`connected` 時顯示）。
**不做：** 從 AITerm 啟動／部署 server；LINE 群組一鍵加白名單；稽核記錄頁（確認畫面現況後另議）。

## 任務

1. **server：成員 API**（`routes_members.rs`，管理員限定）
   - `GET /v1/members` → `[{id,name,role,created_at,revoked_at}]`
   - `POST /v1/members/invite {name, role}` → `{code, expires_at}`；名稱不可空、角色只能 member／admin；稽核 `member.invite`
   - `DELETE /v1/members/{id}` → 撤銷；不能撤銷自己、不能撤銷最後一位有效管理員；稽核 `member.revoke`
   - 測試 `tests/members_api.rs`：成員不能呼叫（403）、發碼後能兌換、撤銷後該成員的 token 失效、不能撤銷自己／最後一位管理員。
2. **server：Telegram 偵測**
   - `POST /v1/telegram/detect`（管理員）開 5 分鐘偵測窗；窗內即使沒有專案啟用 Telegram 也輪詢，並記下最近 10 個出現過的聊天室（id、名稱、類型、最後時間，記憶體內）。
   - `GET /v1/telegram/chats` → 聊天室清單與剩餘秒數。
   - `telegram.rs` 的 `Chat` 補 `type/title/first_name/username`。
   - 測試（`tests/telegram.rs`，假 Telegram）：沒開偵測窗且沒人需要輪詢時不輪詢；開窗後對機器人傳訊息→清單出現正確 id 與名稱；窗過期就停止；成員不能開窗。
3. **桌面 Rust**：`remote.rs` 加 `project_create／rename／delete`、`members_list／invite／revoke`、`telegram_detect／chats`；`commands.rs` 加對應 `intake_server_*` 指令並註冊到 `lib.rs`。測試：打真的 in-process server（比照 `board_remote.rs` 測試做法）。
4. **前端 IPC**（`src/ipc/intake.ts`）：型別與六～八個函式。
5. **前端卡片**（新檔，不再加大 `index.tsx`）
   - `ServerProjectsCard.tsx`：專案清單＋新增（名稱、工作資料夾選填）＋改名＋刪除（要確認，說明會一併刪掉該專案的題目與看板）；變更後呼叫 `onChanged` 重載上方專案選單。
   - `ServerMembersCard.tsx`：成員列表（名稱、角色、狀態）、發邀請碼（名稱、角色）→ 顯示「位址＋邀請碼＋15 分鐘內有效、只能用一次」與複製鈕；撤銷（確認）。位址取目前連線的位址。
   - Telegram 卡片加「偵測聊天室」：說明「先對機器人傳一則訊息」，每 2 秒更新清單，點「設為主人」填入欄位（仍要按儲存）。
   - i18n zh／en；元件測試。
6. **驗證與文件**：全套 cargo／vitest／tsc／eslint；真機畫面操作（新增專案、發邀請碼、偵測聊天室）並看排版；`docs/intake-server.md` 補「在 AITerm 管理」一節、CHANGELOG 補條目。

## 風險
- 刪專案是破壞性操作：UI 確認、server 稽核；server 端沿用既有 `delete_project`。
- 偵測窗內輪詢會與桌面版同機器人搶輪詢（409）：文件與畫面提示沿用既有「給 server 用的機器人要獨立」說明。
