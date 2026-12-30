# 全新系統 Implementation Plan

**Goal:** 需求文件丟進「新專案」資料夾就自動有專案、程式庫、團隊與第一張工單。

**Architecture:** core `new_projects.rs` 放設定、資料表與純判斷（資料夾名稱、測試指令）；server `new_system.rs` 負責建立與接續；投件監看 `order_drop.rs` 以空的專案 id 代表新專案投件口，共用同一套收件流程；前端加在審核台。

- [x] 1. core：設定、`safe_folder`、`test_command`、`create_first`（同一筆交易）、待完成清單；單元測試。
- [x] 2. server：建立／接續／清暫存、設定檢查、投件口、端點、核准時寫入測試指令、Teams 卡片列出指令；整合測試（含各中斷點）。
- [x] 3. 桌面 command、IPC、審核台按鈕與兩個視窗、工單詳情顯示測試指令、雙語；測試。
- [x] 4. 真實 Claude 演練：一份全新系統的需求跑到合併。
- [x] 5. 全套測試、獨立審查、修正。
- [x] 6. 更新說明與發版。
