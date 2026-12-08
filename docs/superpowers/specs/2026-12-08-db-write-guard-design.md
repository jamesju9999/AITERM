# 桌面版資料庫寫入管控（設計）

日期：2026-12-08　狀態：待使用者審閱

## 問題

桌面版資料庫頁與跨庫查詢的 AI 對話，模型產生的 SQL 由前端直接呼叫 `db_execute_query` 執行。
後端沒有任何判斷，模型輸出 `DELETE`、`DROP`、`UPDATE` 都會立刻執行。
server 的 Agent 資料庫技能已有「唯讀／寫入要核准／寫入放行」三種模式（`aiterm-db` 的 `skill.rs`、`sql_guard.rs`），桌面版沒有對應。

## 目標

1. 使用者可以為每個資料庫連線設定寫入管控等級。
2. 預設是「寫入需確認」。
3. 閘門放在後端，AI 對話與跨庫查詢都繞不過。
4. 分類器沿用並擴充 `aiterm-db` 既有的 `sql_guard.rs`，桌面版與 server 共用同一份。

## 不做

- server Agent 資料庫技能不加「全開」。無人看管的 Agent 直接 `DROP` 風險太高，維持現有三種模式。
- 不取代資料庫帳號權限。這只是 App 層防線；正式庫仍建議用唯讀帳號。
- 不做多語句拆解執行。多語句一律當最高風險一類處理（見分類）。

## 等級

四級，存在每個連線上：

| 等級（設定值） | 讀取 | 一般寫入 | 破壞性 |
|---|---|---|---|
| 唯讀 `read_only` | 跑 | 拒絕 | 拒絕 |
| 寫入需確認 `confirm_writes`（預設） | 跑 | 問 | 問 |
| 分級 `graded` | 跑 | 跑 | 問 |
| 全開 `unrestricted` | 跑 | 跑 | 跑 |

## SQL 分類

在 `aiterm-db/src/sql_guard.rs` 新增：

```rust
pub enum SqlClass { Read, Write, Destructive }
pub fn classify(sql: &str) -> SqlClass
```

- `Read`：`is_read_only(sql)` 為真，沿用既有判定（寧可錯擋）。
- `Destructive`：
  - `DROP`、`TRUNCATE`、`ALTER`、`GRANT`、`REVOKE`
  - `DELETE`、`UPDATE` 且沒有 `WHERE`
  - 含 `;` 的多語句（任一段非 Read 就是 Destructive；全是 Read 也不算 Read，因為既有判定一次只認一句）
  - 無法判斷：註解或引號沒結束、`EXEC`／`CALL`／`DO` 等程序呼叫、不認得的開頭關鍵字
- `Write`：其餘非讀取，例如 `INSERT`、有 `WHERE` 的 `UPDATE`／`DELETE`、`CREATE`、`MERGE`、`REPLACE`。
- 先用既有的去註解與去字串步驟，字串常值或註解裡的關鍵字不算。
- `WITH ... DELETE`、`SELECT ... INTO` 這類夾帶寫入的語句，由「任何位置出現寫入關鍵字」的規則抓到。

分類原則：判斷不了就往高風險放，多問一次的代價小於誤放一句破壞性語句。

## 閘門

新增 `src-tauri/src/db_guard/mod.rs`（仿 `terminal_tool::gate`）：

```rust
pub fn decide(level: DbGuardLevel, class: SqlClass) -> Gate   // Run / Ask / Deny
pub async fn gate(approver, level, conn_name, sql, locale) -> GateResult
```

- `db_execute_query` 在送出 SQL 前呼叫 `gate`；不允許就直接回錯誤，不送資料庫。
- 需要確認時用現有 `Approver` 跳授權框（新增 `ApprovalKind::DbWrite`），內容含：連線名稱、SQL 全文、判斷原因（例如「DELETE 沒有 WHERE」）。
- 拒絕或使用者按拒絕時，回給模型的錯誤文字要說明原因，讓 Agent 迴圈改做別的。
- 手動 SQL 編輯器（`DatabaseSqlEditor`、`CrossDbSqlEditor`）是使用者自己下的指令：呼叫時帶 `source: "manual"`，預設不問、只擋「唯讀」等級（使用者自己選了唯讀，就該被擋）。AI 對話帶 `source: "ai"`，走完整規則。
- `source` 由前端傳入，只影響「手動編輯器要不要略過確認」這一點；唯讀拒絕對兩種來源都有效。

## 設定與儲存

- `DbConnection` 新增 `write_guard: DbGuardLevel`，`#[serde(default)]`，預設 `confirm_writes`。舊設定檔自動得到預設值，不需遷移。
- 連線設定畫面新增「寫入管控」下拉；選「全開」時跳確認框：「AI 產生的 DROP／DELETE 會直接執行，不再詢問。」
- 連線列表顯示等級標記；「全開」用明顯顏色。
- 「全開」只能在連線上單獨設定，沒有全域預設，避免一次放開所有連線。
- i18n：zh-TW 與 en 都補，注意 en 是合併式語系，要確認漂移測試通過。

## 企業政策

`EnterprisePolicy` 新增選填 `db_write_guard_max: Option<String>`：限制連線可選的最高寬鬆度（例如設成 `graded` 就不能選全開）。
政策生效時，超過上限的連線在執行時自動降到上限，設定畫面該選項變灰並註明由企業政策控制（跟執行模式同一種呈現）。

## server 與桌面對應

- 共用：`sql_guard::classify` 在 `aiterm-db`，兩邊同一份。
- server Agent 技能維持 `Read`／`Approve`／`Write` 三種，語意對應：Read＝唯讀、Approve＝寫入需確認、Write＝放行。`authorize` 內部改用 `classify`，讓「Write 模式」下破壞性語句仍可選擇是否放行；此項行為變更需另外確認，**本次先不改 server 行為**，只共用分類器並補測試。
- 桌面專屬：連線層級設定、授權框、企業政策上限。server 沒有這些概念，屬刻意差異。

## 測試

後端（`aiterm-db`）：
- `classify` 表驅動：SELECT／WITH／SHOW、INSERT、有無 WHERE 的 UPDATE／DELETE、DROP／TRUNCATE／ALTER、多語句、註解夾帶（`/* DROP */ SELECT 1` 仍是 Read）、字串內關鍵字（`SELECT 'DROP'`）、`WITH x AS (...) DELETE`、`SELECT ... INTO`、`EXEC`、註解沒結束。
- 每條新規則都要先證明測試會紅。

後端（app）：
- `decide` 4 級 × 3 類 = 12 格全覆蓋。
- `gate`：假 Approver 驗證詢問內容含連線名稱與 SQL、拒絕時 SQL 不送出、全開不詢問、唯讀對 `manual` 與 `ai` 都擋。
- `db_execute_query` 整合測試：拒絕時資料庫實際沒有被改（用 SQLite 暫存檔驗資料列數）。
- 舊設定檔缺 `write_guard` 欄位可解析且為 `confirm_writes`。
- 企業政策上限降級。

前端：
- 連線設定下拉與全開確認框；列表標記；AI 對話收到「被拒絕」錯誤時顯示給使用者並讓迴圈繼續。

驗證指令：`cd src-tauri && cargo test --workspace --no-fail-fast`，逐行看 `test result:` 數量；`npm run test`；`npx tsc -b`。

## 風險與開放問題

1. 分類器是文字判斷，不是真的 SQL 解析。對方言特殊語法（T-SQL、DB2 的 `BEGIN ... END`）判斷不了就走高風險，會多問但不會漏放。若誤問太多，再評估引入 `sqlparser`。
2. 預設改為「寫入需確認」會改變現有行為：舊使用者的 AI 對話從此會被問。更新說明要寫清楚，並說明可在連線上改成「分級」或「全開」。
3. SQL Server 與 DB2 只在桌面版，分類器需涵蓋它們常見的寫入關鍵字（`EXEC`、`MERGE`、`CALL`）。
