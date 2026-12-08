# 問題處理的 Claude 預設讀得到 AITerm 資料庫（桌面版）＋MCP 路徑套用寫入管控

日期：2026-12-08

## 背景

桌面版問題處理（`aiterm-intake-core` 的 `dispatcher.rs`）把提問送進已登記的終端機分頁，由該分頁裡的 Claude Code 回答。這個 Claude 用的是使用者自己的 MCP 設定，AITerm 不會替它帶入任何東西。

AITerm 本身有 MCP 工具伺服器（`src-tauri/src/mcp_server/`），提供 `list_connections` 與查詢工具，讀的是 AITerm 目前的連線設定。使用者手動執行一次 `claude mcp add --transport http aiterm-tools …` 後，Claude 已能列出 10 個連線並實際查詢（實測通過）。

兩個問題：

1. 要使用者手動註冊，沒有「預設就讀得到」。
2. **MCP 路徑沒有套用連線的寫入管控**：`mcp_server/db_ops.rs` 的 `execute_query` 直接執行，不檢查 `write_guard`。連線設成唯讀，Claude 走 MCP 仍可寫入。

## 範圍

本規格只含桌面版：

- A. MCP 查詢路徑套用同一份連線寫入管控。
- B. 登記給問題處理的分頁，其 Claude 自動帶入 `aiterm-tools`。

不在範圍（各自另開規格）：server 版管道預設連線、MSSQL 進 `aiterm-db`、DB2 上 server。

## 決定

- 管控**套用同一份連線分級**，不為問題處理另設一套。
- 帶入範圍：**只有登記給問題處理的分頁**。
- 帶入工具：**整個 `aiterm-tools`**（含資料庫、知識庫、終端機、協作）。
- MCP 工具伺服器被停用時：不帶入、畫面提示，不自動替使用者開啟。

## A. MCP 路徑套用寫入管控

- `execute_query`（含 `execute_query_counted`）執行前呼叫 `commands/db.rs` 的 `guard_sql`，來源一律當 `Source::Ai`。
- 結果依 `db_guard::decide`：

| 連線分級 | 讀取 | 一般寫入 | 破壞性 |
|---|---|---|---|
| 唯讀 | 放行 | 拒絕 | 拒絕 |
| 寫入需確認（預設） | 放行 | 要問 | 要問 |
| 分級 | 放行 | 放行 | 要問 |
| 全開 | 放行 | 放行 | 放行 |

- 企業政策上限（`db_write_guard_max`）照 `effective_level` 套用，取較嚴者。
- 「要問」用桌面版既有的 `TauriApprover`（與 Ask AI 同一個核准框）；MCP 伺服器已持有 `app_handle`，從中取得。
- **沒有核准介面時（`app_handle` 為 `None`，例如 headless）**：只拒絕「要問」的情況，也就是寫入需確認的連線的寫入、以及分級的破壞性語句；「放行」的情況照常執行。需要在 headless 寫入的人，把該連線調成「分級」或「全開」。拒絕訊息要說明這點。這是保險，桌面版平常有核准框。
- 找不到連線一律拒絕（沿用 `guard_sql` 行為）。
- 拒絕的訊息沿用 `db_guard` 的文字，讓 Claude 知道不要重試同一句。
- 影響所有走 `aiterm-tools` 的 Claude，不只問題處理。這是補洞，要寫進更新說明。

## B. 登記分頁時自動帶入

- 每個終端機分頁建立時都設環境變數 `AITERM_CLAUDE_MCP`，值是該分頁專屬的設定檔路徑；檔案一開始**不存在**。
- 分頁登記給問題處理時，寫出該檔，內容：

```json
{"mcpServers":{"aiterm-tools":{"type":"http","url":"http://127.0.0.1:<port>/mcp","headers":{"Authorization":"Bearer <token>"}}}}
```

- 取消登記、分頁關閉、AITerm 結束時刪除該檔；啟動時清掉殘留檔。
- shell 整合的 `claude` 函式（`aiterm-core/src/pty/shell.rs` 的 PowerShell、bash、zsh 三份）：只有 `AITERM_CLAUDE_MCP` 有值**且檔案存在**時才追加 `--mcp-config <檔>`；不加 `--strict-mcp-config`，使用者自己的 MCP 不受影響。使用者自己已有 `claude` 函式／別名時不覆蓋（沿用 `--settings` 的做法）。已帶 `--mcp-config` 的呼叫不重複加。
- 檔案含 token：Unix 權限 0600；Windows 放在使用者專屬資料夾。檔案放在 AITerm 的資料夾，不放在專案資料夾，避免被提交進版本控制。
- 位址與 token 取自目前的 MCP 工具伺服器設定（埠、鑰匙圈的 token）。設定頁換埠或換 token 時，已登記分頁的檔案要重寫。

### 邊界情況

- MCP 工具伺服器停用：不寫檔，登記畫面提示「資料庫工具未啟用」。
- 登記時 Claude 已在跑：函式在下次啟動 `claude` 時才讀檔，畫面提示「重新啟動 Claude 才會生效」。
- 使用者已手動註冊同名 `aiterm-tools`：兩份指向同一伺服器，不衝突。
- 跨平台：三種 shell 的路徑引號處理都要測（含含空白的 Windows 路徑）。

## 測試

- 管控：唯讀擋寫入、需確認走核准（核准／拒絕兩條）、分級的一般寫入放行與破壞性要問、全開放行、讀取放行、無核准介面時要問的情況拒絕而放行的情況照跑、找不到連線拒絕、企業上限較嚴者勝。每個新測試都要先證明會紅。
- 帶入：三種 shell 函式有檔／無檔／已帶 `--mcp-config` 的行為；登記寫檔、取消刪檔、關閉分頁刪檔、啟動清殘留；Unix 權限位元；伺服器停用不寫檔；換埠重寫。
- 實機驗收：登記分頁後在該分頁啟動 Claude，不手動註冊就能列出連線並查詢；唯讀連線寫入被擋；需確認連線寫入跳出核准框。

## 風險

- 補管控會改變現有行為：以前能經 MCP 寫入的連線，現在依分級被擋或詢問。更新說明要明講。
- 整個 `aiterm-tools` 帶入，問題處理的 Claude 也多了終端機與協作工具。已由使用者決定接受，之後若要縮小，可另加只含資料庫的端點。
