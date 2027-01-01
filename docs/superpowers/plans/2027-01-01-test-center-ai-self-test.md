# AI 自我測試與派工設定 Implementation Plan

**Goal:** AI 修正測試中心的問題時自己測到通過才回報；等人領取、缺少設定時看得懂並能直接處理。

**Architecture:** 進度仍由看板卡片算出（`testing/ai_fix.rs`）。server 執行的重試在 `orchestrator.rs` 接同一段對話。桌面版在缺陷卡與派工視窗提供設定。

- [x] core：`SelfCheck`、`Work.card/unclaimed/check`、卡片要求與 `retry_prompt`
- [x] server：最多 3 次的測試迴圈；`PUT /v1/projects/{id}/work-dir`；開啟前檢查；`ai.setup`
- [x] 桌面：`WorkDirDialog`、`AiSetup`、領取視窗、自我測試狀態
- [x] Agent 協作版面改成由上往下排，不受樣式載入順序影響
- [x] 測試：core、server（假 claude）、前端
