# 資料庫寫入管控 實作計畫

> 設計：`docs/superpowers/specs/2026-12-08-db-write-guard-design.md`。每步先寫會紅的測試再實作。

**目標：** 每個資料庫連線可設四級寫入管控（預設「寫入需確認」），閘門在後端 `db_execute_query`。

**技術：** Rust（`aiterm-db` 分類器、app 閘門）、Tauri IPC、React 設定畫面、i18n。

## 任務

1. **分類器**（`crates/aiterm-db/src/sql_guard.rs`）：`SqlClass { Read, Write, Destructive }` 與 `classify`；表驅動測試（含註解、字串內關鍵字、多語句、`WITH…DELETE`、`SELECT…INTO`、無 `WHERE` 的 `UPDATE`／`DELETE`、`EXEC`、未結束的註解）。
2. **設定型別**（`src/config/types.rs`）：`DbGuardLevel`（`read_only`／`confirm_writes`／`graded`／`unrestricted`，預設 `confirm_writes`）、`DbConnection.write_guard`（`serde(default)`）、`EnterprisePolicy.db_write_guard_max`；補齊所有 `DbConnection { … }` 建構處；舊設定檔缺欄位的解析測試。
3. **閘門**（新 `src/db_guard/mod.rs`）：`decide(level, class, source)`、`effective_level(level, policy_max)`、`gate(approver, …)`；`ApprovalKind::DbWrite`；12 格決策表＋假 Approver 測試。
4. **接線**（`commands/db.rs`）：`db_execute_query` 加 `source`、注入 `TauriApprover`，閘門先於 `manager.execute`；整合測試用 SQLite 暫存檔驗證被拒時資料未被改。
5. **IPC 與連線 CRUD**：`DbConnectionInput`／`DbConnectionInfo` 帶 `write_guard`；新增、更新、列表、匯入（預設 `confirm_writes`，不從檔案帶入全開）。
6. **前端**：`ipc/db.ts` 型別與 `source` 參數；連線設定下拉＋「全開」確認框＋列表標記；AI 對話傳 `source: "ai"`、手動編輯器傳 `"manual"`；授權框處理 `db_write` 種類；i18n zh-TW／en。
7. **驗證**：`cargo test --workspace --no-fail-fast`（逐行看 `test result:`）、`npm run test`、`npx tsc -b`、`npm run lint`。
