# 審核台與 Teams 通知 Implementation Plan

**Goal:** 跨專案審核台分頁，工單在 Teams 出審核卡片與通知。

**Architecture:** 工單關卡接到既有 `approvals`（core）的 Gate 機制；通知用 `order_notices` 佇列表，與卡片同一個 3 秒迴圈送出；審核台是一支彙總 API 加一個前端分頁，重用工單詳情對話框。

- [x] 1. core `approvals.rs`／`approval_cards.rs`：`order_spec`／`order_merge`、`is_risky`、`Gate.heading`／`no_approve`、`Apis::gate_full`；測試：非高風險名單可核准、兩人核准不套用、不可核准的關卡被拒、超過一天仍出卡。
- [x] 2. core `order_notices.rs`：事件、狀態、合併送出、重試；`OrderSettings.notify`。
- [x] 3. server：`approvals.rs` 接工單、`order_notify.rs`、`order_flow::waiting_since`、設定只覆寫有帶的欄位、`GET /v1/board/review`；測試走完整流程。
- [x] 4. 桌面 command `orders_review`、IPC、`ReviewView`、分頁登錄與徽章、設定畫面的通知選項、i18n；測試。
- [x] 5. 全套測試、獨立審查、以假資料在瀏覽器看畫面。
- [ ] 6. 在真的 AITerm 連 server 操作審核台；真實 Teams 收送（要先徵得使用者同意）。
