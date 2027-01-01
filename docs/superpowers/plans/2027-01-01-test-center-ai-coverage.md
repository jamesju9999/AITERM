# 人測結果回到 AI 測試 實作計畫

**目標：** 人工測試找到的問題與案例庫，變成 AI 下次一定要測的項目；AI 沒有對應的，自動排給人測。

**做法：** core 新增 `testing/coverage.rs`：整理「要有自動測試的項目」，並比對一份 AI 結果涵蓋了哪些。查詢端點、匯入排項目、桌面版顯示共用它。規格見 `specs/2027-01-01-test-center-phase1-design.md` 的「人測結果回到 AI 測試」。

- [x] 測試先紅：`testing/tests.rs`（清單內容、涵蓋判斷、沒涵蓋就必測、涵蓋後不再列、編號錯誤）、`testing/ai.rs`（`covers` 格式）
- [x] `ai.rs`：`Check.covers`、格式檢查、`brief()` 帶出
- [x] `coverage.rs`：`Entry`、`entries()`、`list()`、`uncovered()`；`rounds::create_from` 檢查編號存在並補上沒涵蓋的項目；`external::status` 加 `uncovered`
- [x] server：`GET /v1/integrations/test-projects/{id}/required-tests`、專案頁的 `coverage`、測試網頁文字；整合測試
- [x] 桌面版：專案頁「AI 還沒涵蓋」、AI 測試內容顯示對應編號；i18n；測試
- [x] `docs/integration-testing.md`：流程第一步、`covers`、檢查清單
- [x] 全部測試、`tsc -b`、ESLint；示範環境實際走一輪
