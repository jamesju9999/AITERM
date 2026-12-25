# 訊息平台 Implementation Plan

> 規格：`docs/superpowers/specs/2026-12-25-integration-messaging-design.md`。在同一個 session 內依序執行（inline），每個任務先寫測試、確認會紅、再實作、提交。

**Goal:** 讓內部系統經由 AITerm 用 Teams／LINE／Telegram／Email 通知、提問與對話。

**Architecture:** 所有規則放 `aiterm-intake-core/src/integration/`，以 `Hub` 為唯一入口。宿主只實作 `Gateway`（給各管道的 API 與寄信），並在四個收訊點把訊息交給 `Hub::route`。系統 API、管理 API、公開頁面都是 core 裡的 axum router／單一 `admin(op, body)` 函式，server 與桌面共用。

**Tech Stack:** Rust（axum 0.8、sqlx sqlite、reqwest、hmac/sha2）、React 19、Vitest。

## 檔案

| 檔案 | 責任 |
|---|---|
| `integration/mod.rs` | `Hub`、`Gateway`、`Dest`、`ApiErr`、schema、亂數與雜湊 |
| `integration/store.rs` | 系統、人員、綁定、收件目標、稽核、設定 |
| `integration/link.rs` | 綁定代碼與 Email 連結 |
| `integration/outbox.rs` | 寄件佇列、冪等、LINE 額度、各管道送出 |
| `integration/questions.rs` | 提問、作答、逾時、撤回 |
| `integration/conversations.rs` | 對話與分流 `route` |
| `integration/events.rs` | 事件、webhook、查詢 |
| `integration/http.rs` | 系統 API 與公開頁面 router |
| `integration/admin.rs` | 管理操作 `admin(op, body)` |
| `aiterm-intake-server/src/integration.rs` | server 的 Gateway、管理路由、啟動 |
| `src-tauri/src/intake/integration.rs` | 桌面的 Gateway、HTTPS 監聽、指令、remote 轉呼叫 |
| `src/components/IntakeView/Integration*.tsx`、`src/ipc/integration.ts` | 設定畫面 |

## 任務

- [ ] 1. core：schema、系統金鑰、人員、收件目標、綁定代碼
- [ ] 2. core：寄件佇列與四管道送出（冪等、額度、結果不明、重啟）
- [ ] 3. core：事件與 webhook（簽章、重試、順序、查詢）
- [ ] 4. core：提問與作答（四管道、只成立一次、停用、逾時）
- [ ] 5. core：對話與分流
- [ ] 6. core：系統 API、公開頁面、管理操作
- [ ] 7. LINE／Teams 收訊點接上 `Hub`
- [ ] 8. server：Gateway、路由、Telegram、Email、監聽條件、啟停
- [ ] 9. 桌面：Gateway、HTTPS 監聽、Telegram、Email、remote 轉呼叫、指令
- [ ] 10. 設定畫面（中英文）
- [ ] 11. 整合指南、完整測試、程式碼審查

## 與規格不同、實作時決定的細節

- 對話不另存逐字稿：使用者的訊息在事件（7 天）、系統的訊息在寄件佇列（內容 30 天後清空）。
- LINE 提問逾時或撤回後不另外推播（要計費）；舊按鈕按下會回覆「已失效」。
- Email 對話只能由系統發起。
- 選項最多 6 個、每個最多 20 字（LINE 按鈕的上限），所有管道一致。
