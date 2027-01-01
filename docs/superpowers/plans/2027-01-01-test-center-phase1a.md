# 測試中心第 1 階段（步驟 1～4：手動輪次與報告）實作計畫

> 執行方式：同一個對話內逐項完成（superpowers:executing-plans），每項先寫會失敗的測試。

**目標：** 測試組能用瀏覽器完成「建立輪次 → 測試 → 缺陷 → 修正回報 → 重測 → 報告」，不碰工單流程。

**規格：** `docs/superpowers/specs/2027-01-01-test-center-phase1-design.md`

**架構：** 規則、資料與報告放 `aiterm-intake-core::testing`；server 提供兩個入口：`/v1/testing`（成員）與獨立埠的測試網頁（測試帳號）。兩者只做登入、權限與轉接。

**不在這份計畫：** 工單關卡、合併暫緩、沿用、AI 驗收項目、Teams 通知、審核台（規格步驟 5～6）。

## 檔案

| 檔案 | 職責 |
|---|---|
| core `testing/mod.rs` | 型別、資料表、設定 |
| core `testing/rules.rs` | 純函式：送出結論、缺陷轉換、回報檢查、逾期 |
| core `testing/people.rs` | 測試組、帳號、登入連結、登入狀態 |
| core `testing/cases.rs` | 案例庫與修改建議 |
| core `testing/rounds.rs` | 輪次、項目、送出、重測、放行 |
| core `testing/defects.rs` | 缺陷與修正回報 |
| core `testing/shots.rs` | 截圖重新編碼與存取 |
| core `testing/report.rs` | 報告 JSON、HTML、ZIP |
| server `test_web.rs`、`test_web/` | 獨立埠、登入、API、網頁 |
| server `test_pdf.rs` | Chrome／Edge 轉 PDF |
| server `routes_testing.rs` | 桌面版 API |
| 桌面 `commands/testing.rs`、`src/ipc/testing.ts` | 轉接 |
| 前端 `src/components/TestCenter/` | 測試中心分頁 |

## 共用規則

- 錯誤型別 `testing::Error`：`NotFound`、`Forbidden`、`Invalid(訊息)`、`Conflict(訊息)`、`Db`；兩個入口對應到 404／403／400／409／500。
- `Actor { id, name }`：誰做的；名稱寫進歷程，帳號改名不影響舊紀錄。
- 輪次的 `rev` 每次清單變動加一；送出時帶畫面上的 `rev`，不符就拒絕。

## 步驟

- [x] **1 規則與資料表。** 測試：送出結論（全過、有不通過、剩未測、無法測試、已知問題、空清單）；缺陷轉換；回報必填欄位；資料表重複初始化不出錯。
- [x] **2 測試組與登入。** 測試：連結只能用一次、24 小時過期、重新產生使舊的失效；停用、移出測試組立即失效；兩組互相看不到專案。
- [x] **3 案例庫。** 測試：測試人員新增是草稿、不能直接改啟用中的案例；建議採用後版次加一並留舊版。
- [x] **4 輪次與缺陷。** 測試：一專案一個進行中；清單組成；認領衝突；負責人不能改成通過；送出建立缺陷；修正回報 → 重測 → 結案；重測不通過回到待修正；暫緩不重測但擋下；不修放行後結案；`rev` 不符拒絕。
- [x] **5 截圖。** 測試：假圖片拒絕、方向轉正且沒有 EXIF、縮小、張數上限。
- [x] **6 測試網頁的入口。** 測試（真的起 server）：登入流程、`Host`／`Origin` 不符拒絕、測試帳號不能呼叫 `/v1`、成員 token 不能進網頁、組員呼叫負責人功能 403、別組 404、埠被占用時其他功能照常、憑證鏈完整送出。
- [x] **7 測試網頁畫面。** 組員三個畫面與負責人畫面，zh-TW／en、手機寬度；用真的瀏覽器操作驗證。
- [x] **8 桌面版。** `/v1/testing` 與分頁：總覽、測試組與帳號、網頁設定、專案設定、缺陷回報、放行、報告下載。
- [x] **9 報告。** JSON → HTML → PDF → ZIP。測試：欄位固定、HTML 內容跳脫、未完成與放行標示、送出後不變、真的 Chrome 轉出含中文與截圖的 PDF。
- [x] **10 驗證。** Rust 全 workspace、前端全套、`tsc -b`、ESLint；真的 server＋瀏覽器跑完一次「不通過 → 修正 → 重測 → 通過」；獨立審查；停下來讓使用者試用。
