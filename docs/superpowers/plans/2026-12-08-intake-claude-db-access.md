# 問題處理的 Claude 預設讀得到資料庫 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** 登記給問題處理的分頁，其 Claude 自動帶入 `aiterm-tools`；MCP 查詢路徑套用連線寫入管控。

**Architecture:** (A) `mcp_server/db_ops.rs` 新增 `guarded_execute_query`，用 `commands::db::guard_sql` 過閘門，`tools.rs` 的 `execute_query` 改呼叫它；無核准介面時用 `NoApprover`。(B) `ClaudeActivity::prepare` 為每個 PTY 加環境變數 `AITERM_CLAUDE_MCP`（指向尚不存在的檔）；`intake_tab_start` 寫檔、`intake_tab_stop`／PTY 關閉刪檔；shell 的 `claude` 函式在檔存在時追加 `--mcp-config`。

**Tech Stack:** Rust（tauri、rmcp）、bash/zsh/PowerShell 整合腳本、React（提示文字）。

**規格：** `docs/superpowers/specs/2026-12-08-intake-claude-db-access-design.md`

---

### Task 1: MCP 查詢套用寫入管控

**Files:** Modify `src-tauri/src/mcp_server/db_ops.rs`、`src-tauri/src/mcp_server/tools.rs`

- [ ] 在 db_ops tests 加測試：唯讀擋寫入且表不變、讀取放行、需確認＋核准／拒絕、無核准介面時需確認被拒且訊息含「分級」、無核准介面時分級一般寫入放行、分級 DROP 被拒、全開放行、找不到連線拒絕。先跑確認紅。
- [ ] 實作：

```rust
/// 沒有核准介面（headless）時使用：任何需要詢問的情況一律拒絕，並記下「被問過」好換成說明訊息。
struct NoApprover(std::sync::atomic::AtomicBool);
#[async_trait::async_trait]
impl crate::computer::approval::Approver for NoApprover {
    async fn ask(&self, _req: &crate::computer::approval::ApprovalRequest) -> crate::computer::approval::Decision {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::computer::approval::Decision::Deny
    }
}

pub(crate) async fn guarded_execute_query(
    connection_id: &str, sql: &str, approver: Option<&dyn Approver>,
    config: &ConfigStore, secrets: &SecretStore, manager: &DbManager, sidecar: &Db2SidecarState,
) -> Result<String, String> {
    let cfg = config.get();
    let none = NoApprover(AtomicBool::new(false));
    let ap: &dyn Approver = approver.unwrap_or(&none);
    let res = crate::commands::db::guard_sql(&cfg, ap, connection_id, Source::Ai, sql, Locale::ZhTw).await;
    if let Err(msg) = res {
        return Err(if none.0.load(SeqCst) { HEADLESS_MSG.to_string() } else { msg });
    }
    execute_query(connection_id, sql, config, secrets, manager, sidecar).await
}
```

- [ ] `tools.rs` 的 `execute_query` 取 `self.app.as_ref().and_then(|a| a.try_state::<Arc<TauriApprover>>())` 的參考傳入；工具描述改為「受該連線的寫入管控限制」。
- [ ] `cargo test --workspace --no-fail-fast` 中 mcp_server 相關綠；commit。

### Task 2: 帶入檔案的產生與清理

**Files:** Create `src-tauri/src/intake/mcp_inject.rs`；Modify `src-tauri/src/intake/mod.rs`、`src-tauri/src/claude_activity/mod.rs`

- [ ] 測試：`config_json` 含 url／Authorization；`write` 建檔並（Unix）權限 0600；`remove` 刪檔；非法 tab id（含 `/`、`..`）拒絕；`ClaudeActivity::prepare` 回傳含 `AITERM_CLAUDE_MCP` 且檔案**不存在**；`forget` 順便刪 mcp 檔；`purge_stale` 清掉過期 mcp 檔。
- [ ] 實作：`ClaudeActivity` 加 `pub const MCP_ENV: &str = "AITERM_CLAUDE_MCP"`、`pub fn mcp_config_path(&self, id) -> Option<PathBuf>`（id 只收英數與 `-_`）；`prepare` 追加環境變數；`forget` 刪除該檔。`mcp_inject` 提供 `config_json(port, token)`、`write(path, port, token)`、`remove(path)`。
- [ ] commit。

### Task 3: shell 函式追加 `--mcp-config`

**Files:** Modify `src-tauri/crates/aiterm-core/src/pty/shell.rs`

- [ ] 測試（仿 `claude_function_adds_settings_in_bash_and_zsh`，擴充 helper 支援 `AITERM_CLAUDE_MCP`）：檔存在→參數含 `--mcp-config <檔>`；檔不存在→沒有；使用者已帶 `--mcp-config`→不重複；沒設 settings 只設 mcp 也能加。PowerShell 腳本含 `AITERM_CLAUDE_MCP` 與 `Test-Path`。
- [ ] 實作 bash／zsh（兩份）：

```sh
function __aiterm_claude_run {
  local a __s=1 __m=1
  local -a __x=()
  for a in "$@"; do
    case "$a" in --settings|--settings=*) __s=0;; --mcp-config|--mcp-config=*) __m=0;; esac
  done
  if [[ $__s == 1 && -n "$AITERM_CLAUDE_SETTINGS" ]]; then __x+=(--settings "$AITERM_CLAUDE_SETTINGS"); fi
  if [[ $__m == 1 && -n "$AITERM_CLAUDE_MCP" && -f "$AITERM_CLAUDE_MCP" ]]; then __x+=(--mcp-config "$AITERM_CLAUDE_MCP"); fi
  command claude ${__x[@]+"${__x[@]}"} "$@"
}
```

PowerShell：`$extra=@()`，依同樣條件加 `--settings`／`--mcp-config`（`Test-Path -LiteralPath … -PathType Leaf`），最後 `& $real.Source @extra @args`；外層條件改為 `($env:AITERM_CLAUDE_SETTINGS -or $env:AITERM_CLAUDE_MCP)`。
- [ ] commit。

### Task 4: 登記／取消登記與伺服器變更時寫檔、刪檔

**Files:** Modify `src-tauri/src/intake/commands.rs`、`src-tauri/src/commands/mcp_server.rs`、`src-tauri/src/intake/mcp_inject.rs`、`src/ipc/intake.ts`

- [ ] 測試：`sync_tab`（純函式，輸入伺服器埠／token 是否可用）— 伺服器未啟用回 `ServerOff` 且不寫檔；啟用回 `On` 且寫檔；`unsync` 刪檔。
- [ ] 實作 `mcp_inject::sync_tab(app, tab_id) -> DbTools`（`On`｜`ServerOff`），讀 `McpToolServerState::port()` 與鑰匙圈 token；`intake_tab_start` 回傳 `TabStartInfo { db_tools, claude_running }`；`intake_tab_stop` 呼叫 `unsync`；`mcp_tool_server_apply` 結束後對 `registry.tabs()` 逐一 `sync_tab`（停用時即刪檔）。
- [ ] `ipc/intake.ts`：`intakeTabStart` 回傳型別改為 `TabStartInfo`。
- [ ] commit。

### Task 5: 前端提示

**Files:** Modify `src/components/IntakeToggle/index.tsx`、`src/lib/i18n.ts`（zh-TW 與 en）、`index.test.tsx`

- [ ] 測試：回傳 `db_tools: "server_off"` 顯示「資料庫工具未啟用」；`on` 且 `claude_running` 顯示「重新啟動 Claude 才會生效」；回傳 undefined（舊 mock）不當掉。
- [ ] 實作與 i18n 字串；`npx tsc -b`、`npm run test`。
- [ ] commit。

### Task 6: 驗證與收尾

- [ ] `cd src-tauri && cargo test --workspace --no-fail-fast`，逐行看 `test result:`；`npx tsc -b`；`npm run lint`；`npm run test`。
- [ ] CHANGELOG 加使用者看得懂的段落（含「MCP 路徑現在會遵守連線寫入管控」）；不打 tag、不 push。
