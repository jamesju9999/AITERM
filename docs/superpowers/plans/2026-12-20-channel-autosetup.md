# 服務台 LINE／Teams 自動設定 實作計畫

規格：`docs/superpowers/specs/2026-12-20-channel-autosetup-design.md`　分支：`feat/channel-autosetup`

每個任務先寫會紅的測試，再實作，最後跑該模組測試。

1. **systems 臨時連線**：`SystemsState` 加 `ephemeral` 表，`connection()` 先查它；`register_ephemeral`／`remove_ephemeral`；
   `Proxy::internal_call`（不對 AI 開放的上游呼叫）。測試：臨時連線查得到、不出現在 `connections()`。
2. **flows.rs**：`Platform`、`StepDef{id,title,goal,human,check}`、`line_steps(mode)`、`teams_steps(perms)`、
   `graph_permissions(features)`、允許網域與登入網域。測試：新舊帳號步驟差異、權限只加需要的。
3. **guard.rs**：`is_login_url`、`classify_click(text)`、`classify_type(input_type, autocomplete)`、`redact`、`parse_eval_result`。測試各分類。
4. **engine.rs**：`Browser`／`Brain`／`Sink` trait、`Session`（狀態、步驟狀態、facts、建立的資源）、`run()`；
   工具：`sys_*` 子集＋`autosetup_capture_secret`／`autosetup_capture_value`／`autosetup_need_human`／`autosetup_step_done`／`autosetup_step_failed`；
   進度檔 JSON。用假實作測試規格列的情境。
5. **mod.rs＋指令**：`autosetup_start/status/resume/take_over/hand_back/cancel/clear_browser`，事件 `autosetup://state`；
   Brain 用 `AiRouter::resolve()`；Sink 呼叫既有 intake 指令（連 server 自動走 API）；連 server 非管理員拒絕。
6. **前端**：`src/ipc/autosetup.ts`、`IntakeView/AutoSetup.tsx`（準備對話框、進度面板）、掛到 LINE 頻道與 Teams Bot 區塊；i18n 中英。測試。
7. **全套驗證**：cargo test --workspace、vitest、tsc、eslint；CHANGELOG 段落標「未實機驗證」；提交到分支（不合併、不推 tag）。
