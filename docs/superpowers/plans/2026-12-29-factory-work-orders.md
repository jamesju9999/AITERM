# 工單核心 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 讓共用專案的每份需求（工單）有獨立分支、驗收與合併，可平行進行，並由指定的審核人把關。

**Architecture:** core 的純函式 `orders::evaluate` 每個 tick 從工單、卡片與審核記錄算出「階段＋下一步動作」；server 的 `order_flow` 執行動作、`order_git` 處理分支。整合與測試是一張 `integrate` 卡，沿用現有領取、續約、額度等待與重啟機制。

**Tech Stack:** Rust（axum、sqlx/SQLite、git CLI）、Tauri IPC、React 19、Vitest。

規格：`docs/superpowers/specs/2026-12-29-factory-work-orders-design.md`。執行方式：同一工作階段內逐項實作；程式碼以 commit 為準，本文件只固定介面、規則與測試。

## 固定的介面

- 卡片種類：`hfix`（人退回模組）、`integrate`（整合＋測試）、`ofix`（整合後修正）。後兩者自成一條審查鏈的起點，在工單 worktree 執行。
- `orchestration::in_chain(kind)`：`review|fix|vfix|hfix|plan`，取代散落各處的清單。
- `NewWorkflowCard.order_id: Option<&str>`、`BoardCard.order_id: Option<String>`。
- `orders::evaluate(&Order, &[BoardCard], &[BoardAgent], &[Decision], &Ctx) -> View { stage, awaiting, actions, attention }`。
- 分支：`order/<工單12>`、`agent-order/<工單12>/<Agent12>`；資料夾：`worktrees/order-<工單12>[-<Agent12>]`。

## 任務

### Task 1：固定現狀
- [ ] 跑 `cargo test -p aiterm-intake-core -p aiterm-intake-server`，記下基準。

### Task 2：core 資料與狀態判斷
**Files:** Create `aiterm-intake-core/src/{orders,order_store}.rs`；Modify `board_store.rs`、`orchestration.rs`、`board_formations.rs`、`lib.rs`
- [ ] 測試：`hfix` 重置修正次數；`modules` 不含工單卡；`evaluate` 走完所有階段；核准綁定版本；衝突要先審查；主線變動重新整合；次數用完變成需要人處理；啟用條件；封存與切換編制避開進行中的工單。
- [ ] 實作後執行 `cargo test -p aiterm-intake-core`。

### Task 3：server 流程
**Files:** Create `aiterm-intake-server/src/{order_flow,order_git}.rs`；Modify `orchestrator.rs`、`verifier.rs`、`lib.rs`；Test `tests/orders.rs`
- [ ] 假 Claude＋真 git 測試：完整流程且主線等於整合版本；兩張平行互不混入；同一行衝突；規格退回；合併退回；取消；中斷後重啟；一張卡住另一張完成；測試指令失敗後修正；驗收者驗的是整合版本。
- [ ] 實作後執行 `cargo test -p aiterm-intake-server`。

### Task 4：API 與權限
**Files:** Create `routes_orders.rs`；Modify `routes.rs`、`routes_board.rs`、`routes_verify.rs`；Test `tests/orders_api.rs`
- [ ] 測試：缺條件不能啟用；成員可建立不可審；審核人與管理員可審；舊版本核准回 409；工單卡不能手動移動、封存、刪除。

### Task 5：桌面端轉接
**Files:** Create `src-tauri/src/commands/orders.rs`、`src/ipc/orders.ts`；Modify `board_remote.rs`、`lib.rs`、`tasks/store.rs`
- [ ] 測試：經真的 server 讀寫設定與工單；舊版 server 回「不支援」。

### Task 6：畫面
**Files:** Create `src/components/AgentCanvas/Orders/*`；Modify `AgentCanvas/index.tsx`、`i18n`
- [ ] Vitest：不支援時不顯示；待審排前；審核鈕依權限；退回必填理由；篩選。

### Task 7：驗收
- [ ] `cargo test --workspace --no-fail-fast`、`npm run test`、`npx tsc -b`、`npm run lint`。
- [ ] 真實 Claude Code 跑兩張平行工單，含規格退回與衝突。
- [ ] 自我審查並修正。
