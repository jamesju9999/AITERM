# Teams 回覆附件 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. 規格：`docs/superpowers/specs/2026-12-16-teams-reply-attachments-design.md`（行為以規格為準，這裡只記檔案、介面與測試）。

**Goal:** Teams 回覆可帶圖片（私訊＋頻道）與頻道檔案，桌面版與 server 版相同。

**Architecture:** 選檔、儲存、自動寄出判斷、圖片處理、寄送全部放 `aiterm-intake-core`；桌面 `runtime`／`remote_work` 與 server `runner`／`routing` 只接線。前端一個元件 `ReplyFiles.tsx` 兩邊共用。

**Tech Stack:** Rust（sqlx、reqwest、`image` 0.25）、axum、Tauri、React、Vitest、wiremock。

已驗證（2026-12-16，claude 2.1.346）：`dontAsk` 下 `--allowedTools "Edit(//絕對路徑/**)"` 只放行該資料夾（含 Write 工具），資料夾外與 `..` 都被擋；寫成 `Write(...)` 無效。`Write`、`Edit` 必須從 `--disallowedTools` 拿掉，否則禁止優先。

---

### Task 1：資料與設定（core）
- Create `reply_files.rs`：`ReplyFile{id,item_id,origin,trusted,display_name,path,mime,size,rejected,sent_at,web_url}`；`init/list/get/add/add_rejected/delete/clear_ai/mark_file_sent/set_url/progress_text/set_progress/finish`
- Modify `config.rs`：`TeamsAttachMode{Confirm,Auto}`、`Config.teams_attach_mode`；`teams_source.rs`：`ConvRef.team_group_id`；`store.rs`：init 與 delete_item
- [ ] 測試：舊設定／舊 ConvRef JSON 可載入；上限（10 個、20 MB、60 MB）；刪題一併刪；clear_ai 保留人員的檔案
- [ ] 實作 → `cargo test -p aiterm-intake-core` → commit

### Task 2：AI 選檔（core）
- Create `reply_attach.rs`：`outbox_dir/prepare_outbox/clear_outbox/outbox_rule/prompt_note/extract/collect/store_picks/auto_send_block`
- [ ] 測試：規格 §5.3 每一格、symlink、`..`、機密檔名／內容；§5.4 每個條件
- [ ] 實作 → 測試 → commit

### Task 3：圖片處理（core）
- Create `inline_image.rs`：`prepare(bytes, max_chars) -> Result<Inline{mime,data_url,transformed}, String>`
- [ ] 測試：小圖原樣；大圖縮到 1024；WebP／動畫 GIF 轉檔；透明度；像素上限；非圖片
- [ ] 實作 → 測試 → commit

### Task 4：寄送（core）
- Modify `teams_api.rs`：`send_image(conv, name, mime, data_url)`、`upload_channel_file(group, channel, name, bytes) -> web_url`；`teams_server.rs`：`send_item_reply` 依「檢查→上傳→文字→圖片」
- [ ] wiremock 測試：上傳路徑與順序；上傳失敗不送訊息；圖片失敗後重試不重複；403、413；同一題不能同時寄兩次
- [ ] 實作 → 測試 → commit

### Task 5：server
- Modify `runner.rs`（輸出資料夾、收檔）、`routing.rs`（auto_send_block）；Create `routes_reply_files.rs`
- API 內容改用 `{name, data_b64}` JSON（與看板附件上傳一致），成員代領另帶 `origin:"ai"`
- [ ] 測試：參數只放行輸出資料夾、外部沒有；API 權限／狀態／大小；代領附件不自動寄
- [ ] 實作 → 測試 → commit

### Task 6：桌面
- Modify `runtime.rs`、`remote_work.rs`、`remote.rs`、`commands.rs`、`lib.rs`
- [ ] 測試：代領題目附件送到 server 且標記已移除；舊 server 404 → 不支援
- [ ] 實作 → 測試 → commit

### Task 7：前端
- Create `ReplyFiles.tsx`＋測試；Modify `index.tsx`、`ipc/intake.ts`、`i18n.ts`、`index.css`
- [ ] 測試：增刪、私訊只收圖片、不支援時隱藏、寄出後唯讀、設定選項與提醒
- [ ] 實作 → vitest／tsc／lint → commit

### Task 8：收尾
- [ ] 全部測試（`cargo test --workspace --no-fail-fast`）、自我審查、更新規格與 CHANGELOG（不打 tag、不 push）
