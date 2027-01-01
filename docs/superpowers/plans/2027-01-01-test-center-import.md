# 匯入 AI 測試結果 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans。設計見 `docs/superpowers/specs/2027-01-01-test-center-phase1-design.md` 的「AI 先測，人再測」與「匯入 AI 測試結果」。

**Goal:** 外部流程把 AI 測試結果送進測試中心，自動排出必測、建議測與可採用 AI 結果的清單，人測完後回傳結果。

**Architecture:** 規則放 core `testing/ai.rs`（格式、JUnit、分級為純函式）與 `testing/external.rs`（建立、查詢、取消）；輪次沿用 `rounds::create` 的承接與缺陷規則。server `routes_test_import.rs` 只做金鑰、專案權限與轉接。

**Tech Stack:** Rust（axum、sqlx SQLite、quick-xml）、原生 JS 測試網頁、React 桌面版。

- [ ] 1. core：`AiReport` 檢查與 JUnit 解析（先寫測試）
- [ ] 2. core：分級、抽測、去重（先寫測試）
- [ ] 3. core：資料表欄位、匯入建立輪次、冪等、承接、開始測試前的檢查（先寫測試）
- [ ] 4. core：略過與同意、加回來測、結論與數量（先寫測試）
- [ ] 5. core：AI 截圖、報告的「AI 與自動測試」、刪除專案一併清除
- [ ] 6. server：整合權限、七個端點、桌面版的 AI 內容；整合測試走完整個流程
- [ ] 7. 測試網頁：AI 報告、級別、不用測、加回來測、送出摘要
- [ ] 8. 桌面版：整合系統的權限與專案、AI 測試內容、專案設定（簡介、抽測）
- [ ] 9. `docs/integration-testing.md` 與可執行的 Node.js 範例
- [ ] 10. 全部測試、型別、lint、真的用範例送一次並用瀏覽器走完、獨立審查
