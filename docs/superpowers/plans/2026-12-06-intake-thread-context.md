# 對話串記憶 Implementation Plan

> 規格：`docs/superpowers/specs/2026-12-06-intake-thread-context-design.md`。實作時與規格的差異（已回寫規格）：
> email 的 `thread_key` 只用「寄件地址＋去掉 Re:/Fwd: 的主旨」，不解析 `References`／`In-Reply-To`（YAGNI：回信本來就保留主旨，少碰收信端）。
> Teams 的 `sender` 本來就是發言者（`teams:<aad>`），私訊與頻道都以「發言者」為串，不需要 `speaker_id`／`ref_message_id`。
> 只有 Telegram 群組需要 `speaker_id`、`ref_message_id`。

**Goal:** 處理題目時，把同一提問者／同一串的前幾次往來帶進提示詞。桌面與 server 一致。

**Architecture:** `thread_key`／`speaker_id`／`ref_message_id` 三個可空欄位在 `insert_item` 自動推導（Telegram 群組另由 `set_thread_hints` 補）；
核心新模組 `thread_ctx` 負責鍵推導與 `build()`；`dispatcher::build_prompt` 與卡片內文都接同一個前文區塊；`Config` 加五個欄位；畫面加一組設定。

## Tasks（每步 TDD，每個新測試做突變檢查）

1. **核心資料層** `store.rs`：欄位＋`IntakeItem` 欄位＋舊庫補欄與回填 `thread_key`＋`insert_item` 推導＋`set_thread_hints`＋`list_thread_history` 查詢。
2. **核心模組 `thread_ctx.rs`**：`normalize_subject`、`key_for`、`build()`（題數／字數／天數、引用鏈、群組同發言者時間窗、去敏、標記包覆）。
3. **Config**：`thread_context`、`_items`、`_chars`、`_external`、`_days`、`_group_hours`（`serde(default)`）。
4. **提示詞入口**：`dispatcher::build_prompt` 加 `history`；server `runner::process`、桌面 `remote_work`、桌面本機派送、看板卡片（`intake_route::card_body`/`question_body`/`bug_body`）全部取前文傳入。
5. **Telegram 群組**：`User.id`、`reply_to_message` → `set_thread_hints`（server 與桌面各一處）。
6. **畫面**：`IntakeView` 設定欄位（桌面本機與連 server 同欄位）＋i18n＋TS 型別＋測試。
7. **整合測試**：server 假 claude 收到同提問者前題與回覆、不含他人；群組不混；舊 server 相容。
8. **收尾**：CHANGELOG（intake-server 0.13.0／桌面）、全測試、`/code-review` 自查、記憶。
