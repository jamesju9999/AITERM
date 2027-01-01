# 測試中心通知與登入身分 Implementation Plan

**Goal:** 測試中心的事件經訊息平台通知到人或群組；網頁每一頁看得到登入的人與角色。

**Architecture:** `testing/notify.rs` 從 `test_log` 產生 `test_notices`（與游標同一次交易），再交給 `integration::Hub` 的寄件佇列。server 每 3 秒跑一次。設定在桌面版，個人綁定在測試網頁。

規格：`docs/superpowers/specs/2027-01-01-test-center-phase1-design.md` 的「通知」與「網頁上的登入身分」。

- [x] 1. 內建系統 `test-center`：不列在清單、管理操作不能改、失敗不產生 webhook 事件
- [x] 2. `notify.rs`：產生通知、送出、設定、最近紀錄（先寫測試）
- [x] 3. 測試帳號對應人員、自己綁定與安全限制（先寫測試）
- [x] 4. server：背景工作、管理端點、測試網頁端點（整合測試）
- [x] 5. 測試網頁：頂列身分、我的帳號、收不到通知的標示
- [x] 6. 桌面版：通知設定、專案通知、帳號對應
- [x] 7. 全套測試、真瀏覽器檢查、示範環境
