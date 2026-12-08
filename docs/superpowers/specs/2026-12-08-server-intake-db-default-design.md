# server 問題處理的專案預設資料庫連線

日期：2026-12-08（接續 `2026-12-08-intake-claude-db-access-design.md` 的第 2 份）

## 背景

server 自己處理題目（`auto_process`，`runner.rs`）時，Claude 完全沒有資料庫工具：`process_inner` 用的是 `exec_claude`（沒有附掛 MCP）。只有看板／編排的卡片，才會依 Agent 的 `db_skill` 掛上 `aiterm-db`（`skills.rs` 的 `SkillCtx::prepare_with`）。所以連到 server 的問題處理讀不到分享上去的資料庫連線。

## 決定

- **設定放在專案的問題收集設定（`Config`）**，不靠 Agent：新增 `db_conns`（server 上已分享的連線 id 清單，可多個）與 `db_mode`（`read`／`approve`／`write`，預設 `read`）。預設 `db_conns` 為空＝不帶入，升級後行為不變。
- **只作用在 server 自己處理的題目**（`auto_process` 開啟時）。桌面本機派送的分頁走規格 1 的 MCP 帶入。
- **外部提問者一律唯讀**：題目來自外部（`sender_level != internal`）時，不管 `db_mode` 設什麼都當 `read`。理由：外部內容可能含提示詞注入，不能讓外人的一句話觸發寫入。
- 權限判定、核准流程、查詢記錄沿用既有的 `dbmcp`（唯讀擋寫入、`approve` 等管理員核准、記錄進 `board_db_queries`，以題目 id 當 `card_id`）。
- 連線被刪除或不存在：略過該連線；全部不存在就不帶入、不報錯。
- 提示詞附上可用連線與權限說明（`dbmcp::prompt_note`）。題目不開放 `ask_human`（沒有人在等）。

## 實作

- `aiterm-intake-core/src/config.rs`：`Config` 加 `db_conns`、`db_mode`（`serde(default)`）。
- `aiterm-intake-core/src/ops.rs`：`set_config` 驗證 `db_mode` 值、清理 `db_conns`（去空白、去重、上限 20）。
- `aiterm-intake-server/src/skills.rs`：新增 `SkillCtx::for_intake(st, item, cfg)`，組出 `DbSkill`（外部強制 `Read`）、註冊 MCP、產生提示附註與 `attach()`。
- `aiterm-intake-server/src/runner.rs`：`process_inner` 的 ReadOnly 與 Edit 路徑改用 `exec_claude_attached`，附掛上面的 MCP，並把參考資料夾併進 `--add-dir`；題目結束時 `SkillCtx` 被丟掉，token 作廢。
- 桌面畫面（`IntakeView`，連到 server 時）：自動處理選項下方加「資料庫連線」多選與「權限」下拉，資料來自 `listServerDbConns`；新增 i18n 字串（zh-TW／en）。

## 測試

- 核心：`Config` 預設空、舊設定檔缺欄位可讀；`set_config` 拒絕不合法 `db_mode`、清理連線清單。
- server（假 claude）：設了連線時參數含 `--mcp-config` 與 `mcp__aiterm-db`、提示含連線名稱；沒設時完全不帶；外部提問者即使 `write` 也只得 `read`；連線不存在時不帶入；題目結束後 token 作廢。
- 前端：多選與權限下拉會寫進設定、只在連到 server 時顯示。

## 不在範圍

MSSQL／DB2 支援（規格 3、4）。
