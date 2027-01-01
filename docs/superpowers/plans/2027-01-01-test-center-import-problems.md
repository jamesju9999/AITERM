# 匯入問題清單 Implementation Plan

**Goal:** 把團隊現有的問題清單（JSON 或 ZIP）帶進測試中心，保留原編號，之後匯入新清單會更新同一筆。

**Architecture:** 桌面版讀檔與找截圖（core `testing/problem_file.rs`），server 在一筆交易內比對並寫入（core `testing/import.rs`），預覽走同一段程式但不提交。規格見 `specs/2027-01-01-test-center-phase1-design.md`「匯入問題清單」。

**Tech Stack:** Rust（serde、sqlx、zip）、React。

- [x] `test_defects` 加 `ext_id`、`ext`；匯入的問題沒有輪次也能修正、派給 AI、暫緩
- [x] `import::apply`：新增、更新、改回待修正、結案；測試：預覽不寫入、匯出和匯入一致、人改過的不蓋掉、舊清單與重複編號拒絕
- [x] 非畫面問題不排進人工清單，但仍擋住「通過」
- [x] `problem_file::Source`：JSON（含 BOM）、ZIP、資料夾；測試：不會讀到選定位置以外的檔案
- [x] server 端點與權限、截圖上傳；整合測試
- [x] 桌面版匯入視窗、編號顯示、中英文；測試網頁顯示對方的編號
- [x] 用真實清單在示範 server 的複本實測
