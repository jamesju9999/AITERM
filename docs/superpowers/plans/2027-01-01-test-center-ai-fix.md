# 派給 AI 修正 實作計畫

**Goal:** 工程師把缺陷交給 AI 修，AI 做完後產生回報草稿，由工程師確認送出。

**Architecture:** 缺陷只記 `card_id`；內容、進度與草稿都由 `testing/ai_fix.rs` 從看板卡片算出。派工與執行沿用看板、`orchestrator`。

- [x] 1. core：`test_defects.card_id`、`testing/ai_fix.rs`（內文、解析、派工、進度），含測試
- [x] 2. server：`POST /v1/testing/defects/{id}/dispatch`、截圖附件、交給 AI、專案與總覽回傳進度，含測試
- [x] 3. 桌面版：派工視窗、進度、帶入草稿、總覽提示，含測試；測試網頁歷程文字
- [x] 4. 用獨立的 server 與練習專案，真的跑一次 Claude Code
- [x] 5. 全套測試、更新示範環境
