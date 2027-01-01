# 下載問題清單 Implementation Plan

**Goal:** 測試中心可以輸出團隊現有格式的問題清單（JSON、HTML、ZIP），並由工程師補上嚴重度、分類與建議改法。

**Architecture:** core `testing/problems.rs` 從缺陷、項目與輪次即時組出 JSON，HTML 由同一份 JSON 產生；server 負責讀截圖與打包；桌面版下載與編輯分類。規格見 `specs/2027-01-01-test-center-phase1-design.md`「問題清單」。

**Tech Stack:** Rust（sqlx、axum、zip）、React。

- [x] `test_defects` 加 `first_round`、`severity`、`kind`、`advice`；新缺陷記下第一次發現的輪次
- [x] `problems::{collect, html, file_name, triages, save_triage}`；測試：新問題／仍存在／本次未測／已結案、測試網頁與歷程看不到程式位置、結案後不能改
- [x] `GET projects/{pid}/problems`、`POST defects/{id}/triage`；整合測試：ZIP 內的路徑與 JSON 一致、HTML 內嵌截圖
- [x] 派給 AI 修正時帶入建議改法
- [x] 桌面版：下載按鈕、「分類與改法」視窗、中英文
- [x] 示範 server 實際下載並開啟檢查
