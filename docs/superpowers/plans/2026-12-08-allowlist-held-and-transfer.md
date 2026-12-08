# 白名單補收訊息＋匯出匯入 實作計畫

> 設計：`docs/superpowers/specs/2026-12-08-allowlist-held-and-transfer-design.md`。每步先寫會紅的測試、確認紅，再實作。
> 驗證指令：`cd src-tauri && cargo test --workspace --no-fail-fast`（逐行看 `test result:`，別只看最後一行）、`npm run test`、`npx tsc -b`。

**目標：** (A) LINE／Teams 白名單外的訊息暫存，加入白名單時補開成項目；(B) 專案白名單可匯出匯入（CSV／JSON），匯入前預覽。桌面版與 server 共用 `aiterm-intake-core`，兩邊都接線並有畫面。

**架構：** 核心新增 `held.rs`（暫存／補開）與 `sender_io.rs`（匯出匯入）。補開掛在「新增白名單」的兩個宿主入口（桌面 `intake_upsert_sender`、server `PUT /v1/projects/{pid}/senders`），因為只有宿主知道附件目錄。匯出匯入以新的 Tauri 指令與 server 路由暴露，桌面連到 server 時照現有慣例轉發。

**技術：** Rust（sqlx／SQLite、axum、Tauri）、React、i18n（zh-TW／en）。

**提交方式：** 每個任務結束各自 commit 一次（只 add 該任務的明確路徑；訊息結尾加 `Co-Authored-By` 與 `Claude-Session`）。任務 10.4 只剩最後的整理與使用者要求時的 push／tag。

## 與設計文件的差異（實作時以此為準）

1. **補開只送進「剛被加入的那個專案」**：用該專案的設定建單一候選（`Candidate`），不重做跨專案歧義判斷。歧義情境只會發生在同一位址被加進兩個專案，第一次加入時就已補開。
2. **「補收」標示不改資料表**：補開的項目內文最前面加一行 `（補收：加入白名單前收到的訊息，MM-DD HH:MM）`，不新增欄位。
3. **LINE 補收的回覆不需特別處理**：補開的項目沒有 reply token，現有 `line_delivery` 本來就會依省費策略改走 push；是否真的 push 仍受「群組人數上限／本月用量」等既有設定約束。畫面與更新說明要講清楚。
4. **企業政策條目拿掉**：問題收集目前沒有企業政策欄位，匯入不做政策限制；放寬權限只靠預覽確認。
5. **暫存的顯示名稱只用快取**（`line_store::get_name`、Teams 的 `sender_name`），不為暫存多打 LINE API。

## 檔案地圖

| 檔案 | 動作 |
|---|---|
| `crates/aiterm-intake-core/src/config.rs` | `GlobalConfig`／`Config` 加 `held_enabled`、`held_days`、`held_max_per_sender` |
| `crates/aiterm-intake-core/src/ops.rs` | `get_config`／`set_config` 鏡像三個欄位 |
| `crates/aiterm-intake-core/src/store.rs` | `init_schema` 建 `intake_held` 表 |
| `crates/aiterm-intake-core/src/held.rs`（新） | `hold`、`release`、`housekeeping`、`clear`、`counts` |
| `crates/aiterm-intake-core/src/line_server.rs` | 白名單外的 LINE 訊息呼叫 `held::hold` |
| `crates/aiterm-intake-core/src/teams_source.rs` | `route_with_files` 的 `[]` 分支呼叫 `held::hold` |
| `crates/aiterm-intake-core/src/sender_io.rs`（新） | CSV／JSON 匯出、解析、預覽、套用 |
| `crates/aiterm-intake-core/src/lib.rs` | `pub mod held; pub mod sender_io;` |
| `src-tauri/src/intake/commands.rs`、`remote.rs`、`runtime.rs`、`lib.rs`（註冊指令） | 補開接線、匯出匯入指令、清理接線 |
| `crates/aiterm-intake-server/src/routes_data.rs`、`channels.rs` | 補開接線、匯出匯入路由、清理接線 |
| `src/ipc/intake.ts` | 新指令的型別與呼叫 |
| `src/components/IntakeView/index.tsx`、`SenderTransfer.tsx`（新）、`index.css` | 匯出匯入按鈕、預覽對話框、暫存設定 |
| `src/lib/i18n.ts` | zh-TW／en 文字 |
| `CHANGELOG.md`、`CHANGELOG-intake-server.md` | 使用者看得懂的更新說明（打 tag 前） |

---

## 任務 1：設定欄位

**檔案：** `config.rs`、`ops.rs`

- [ ] **1.1 寫會紅的測試**（`config.rs` tests）：舊 JSON 沒有三個欄位也能解析，且預設為 `held_enabled=true, held_days=7, held_max_per_sender=20`。

```rust
#[test]
fn held_settings_default_when_missing_from_old_json() {
    let g: GlobalConfig = serde_json::from_str(r#"{"web_port":8320,"line_port":8321}"#).unwrap();
    assert_eq!((g.held_enabled, g.held_days, g.held_max_per_sender), (true, 7, 20));
}
```

- [ ] **1.2 實作**：`GlobalConfig` 與 `Config` 各加三個欄位（`#[serde(default)]`，預設值如上，補進兩個 `Default`）；`ops::get_config` 把全域值鏡像進 `Config`，`ops::set_config` 反向寫回（比照 `line_retention_days`，`ops.rs:26`、`ops.rs:86`）。
- [ ] **1.3 測試** `ops.rs`：`set_config` 後 `get_config` 讀回 `held_days=3` 等值。夾限：`held_days` 1–30、`held_max_per_sender` 1–100（超出就夾回範圍）。
- [ ] **1.4 跑** `cargo test -p aiterm-intake-core config ops`，確認綠。

## 任務 2：暫存表與 `hold`

**檔案：** `store.rs`、`held.rs`（新）、`lib.rs`

表 `intake_held`：`id INTEGER PK AUTOINCREMENT, source, address, channel, message_id, name, text, chat, user_id, mentioned INTEGER, conv TEXT, received_at INTEGER`，唯一索引 `(source, message_id)`，索引 `(address)`。`chat`／`user_id` 給 LINE，`conv` 存 Teams 的 `ConvRef` JSON。

- [ ] **2.1 寫會紅的測試**（`held.rs` tests，`SqlitePoolOptions` 記憶體庫 + `store::init_schema`）：
  - `hold` 後 `take(address)` 依 `received_at` 升冪取回；
  - 同 `(source, message_id)` 重複不新增；
  - 超過 `held_max_per_sender`（設成 3）時刪最舊；
  - `held_enabled=false` 時 `hold` 不存任何東西；
  - 文字超過 2000 字被截斷；
  - `housekeeping` 刪掉超過 `held_days` 的列，`held_enabled=false` 時整表清空。
- [ ] **2.2 實作**

```rust
pub struct Held {
    pub source: &'static str,        // "line" | "teams"
    pub address: String,             // 已 normalize，與白名單同格式
    pub channel: String,             // LINE 頻道 id；Teams 為空
    pub message_id: String,
    pub name: String,
    pub text: String,
    pub chat: String,                // LINE 群組 id；私訊為空
    pub user_id: String,
    pub mentioned: bool,
    pub conv: Option<crate::teams_source::ConvRef>,
    pub received_at: i64,
}
pub async fn hold(pool: &SqlitePool, h: &Held) -> Result<(), sqlx::Error>   // 內部自己 load_global 看開關與上限
pub async fn take(pool: &SqlitePool, address: &str) -> Result<Vec<Held>, sqlx::Error>   // 不刪
pub async fn delete(pool: &SqlitePool, ids: &[i64]) -> Result<(), sqlx::Error>
pub async fn housekeeping(pool: &SqlitePool, now: i64) -> Result<(), sqlx::Error>
pub async fn clear(pool: &SqlitePool, address: Option<&str>) -> Result<u64, sqlx::Error>
```

- [ ] **2.3 突變驗證**：暫時拿掉上限刪除邏輯，確認「超過上限」那條測試變紅，再還原。
- [ ] **2.4 跑** `cargo test -p aiterm-intake-core held`。

## 任務 3：收訊時暫存

**檔案：** `line_server.rs`、`teams_source.rs`

- [ ] **3.1 寫會紅的測試**
  - Teams（`teams_server.rs` 既有的 `go(...)` 測試輔助）：白名單外使用者傳訊息，`route_with_files` 回 `Dropped("not_allowed")`，且 `held::take` 取得該則，`conv` 等於傳入的 `ConvRef`。
  - LINE（`line_server.rs` 既有的簽章 webhook 測試）：白名單外使用者的一對一文字訊息被暫存；白名單外群組**未 @** 不暫存；**有 @** 才暫存；圖片／檔案訊息不暫存。
  - 白名單內的訊息不暫存（回歸）。
- [ ] **3.2 實作**
  - Teams：在 `route_with_files` 的 `[]` 分支，`note_unknown` 之後呼叫 `held::hold`，`name` 用 `m.sender_name`，`conv` 用 `m.conv.clone()`，`message_id` 用 `format!("teams:{}:{}", m.conv.conversation_id, m.activity_id)`（與項目去重鍵同格式）。
  - LINE 一對一：`line_server.rs` 中 `r == Ingested::Dropped("not_allowed")` 且 `ev.media.is_none()` 時暫存。
  - LINE 群組：在 `note_unknown(..., "group", ...)` 前判斷 `ev.mentioned`，為真才暫存。
  - 一律先暫存再 `note_unknown`，暫存失敗只記 `log::warn!`，不影響原流程。
- [ ] **3.3 跑** `cargo test -p aiterm-intake-core line_server teams`。

## 任務 4：補開 `release`

**檔案：** `held.rs`

```rust
pub struct Released { pub opened: usize, pub dropped: usize }
pub async fn release(pool: &SqlitePool, project_id: &str, project_name: &str, address: &str, attach_root: &Path, now: i64) -> Result<Released, sqlx::Error>
```

流程：`take(address)` → 用 `config::load(pool, project_id)` 建 `Candidate { id: project_id, name, cfg }` → 逐則：
- Teams：`teams_source::route_with_files` 重組 `TeamsInbound { ..., text: 補收前綴 + 原文, conv }`；成功 `Queued` 時 `route_with_files` 內已 `put_conv`，不需另外處理。
- LINE 私訊：`line_source::route_with_files(pool, &[cand], user_id, message_id, text, skip_chitchat, attach_root, vec![])`。
- LINE 群組：`line_source::route_group(pool, &[cand], &GroupMsg{..}, group_name, retention, now, skip_chitchat, attach_root)`，`group_name` 用 `line_store::unknown_name`／`get_name`，沒有就用編號。
- 不論結果（開成項目、被規則擋、重複）都刪掉該暫存列；只有資料庫錯誤才保留。
- 內文前綴：`（補收：加入白名單前收到的訊息，{MM-DD HH:MM}）\n`（時間用本機時區顯示無必要，用 UTC 並標示 `UTC`，避免 server 與桌面不一致）。

- [ ] **4.1 寫會紅的測試**
  - Teams：白名單外兩則 → 加入白名單（`store::upsert_sender`）→ `release` → `intake_items` 多兩筆、內文含「補收」、`teams_conv` 有回覆位址、暫存清空、`Released{opened:2}`。
  - LINE 私訊：同上，項目 `source == "line"`。
  - LINE 群組：有 @ 的暫存訊息補開後成為項目（`mentioned` 影響開題），無 @ 的本來就沒暫存。
  - 去重：同一則已存在於項目（`message_id` 相同）時不重複開，暫存仍被清掉。
  - 頻率限制：`rate_limit_per_hour=1` 時第二則被擋，`dropped==1`，暫存仍被清掉。
  - 專案未啟用該管道（`teams_enabled=false`）→ 路由回 `not_for_us`，暫存保留不刪。
  - 沒有暫存時 `release` 回 `Released{0,0}` 且不報錯。
- [ ] **4.2 實作**後跑 `cargo test -p aiterm-intake-core held`。
- [ ] **4.3 突變驗證**：拿掉「刪除已處理列」，確認「暫存清空」斷言變紅。

## 任務 5：補開接線（桌面與 server）

**檔案：** `src/intake/commands.rs`、`crates/aiterm-intake-server/src/routes_data.rs`

- [ ] **5.1 寫會紅的測試**
  - server（`crates/aiterm-intake-server/tests/`，沿用既有的 `teams.rs`／`line.rs` 啟動方式）：白名單外使用者傳 Teams 訊息 → 管理員 `PUT /v1/projects/{pid}/senders` 加入 → `GET` 項目清單看到補收的項目；非管理員加入被拒（回歸，既有行為）。
  - 桌面（`commands.rs` tests 或 `src-tauri/tests/`）：本機模式 `intake_upsert_sender` 後有補收項目；連到 server（`remote_or!` 分支）時不在本機補開（交給 server）。
- [ ] **5.2 實作**
  - 桌面 `intake_upsert_sender`：`remote_or!` 之後、`ops::upsert_sender` 成功後呼叫 `held::release(&db.pool, &project_id, &name, &address, &attach::root(), now)`；專案名稱用 `store` 既有的取專案名稱函式（`intake_projects` 命令用的那個）。成功補開 ≥1 則時走現有的 `changed(&app)`。
  - server `upsert_sender`：成功後呼叫 `held::release(..., &st.data_dir.join("attachments"), crate::db::now())`，之後 `st.events.changed()`（現有）。審計 `crate::audit::record(..., "sender.upsert", ...)` 不變；補開結果另記一筆 `sender.release`（內容只記位址與開了幾則，不記訊息內文）。
  - `release` 的錯誤只記 `log::warn!`，不讓「加入白名單」失敗。
- [ ] **5.3 跑** `cargo test --workspace --no-fail-fast`（此任務起每個任務結束都跑一次完整版，並逐行看 `test result:`）。

## 任務 6：定時清理與清除指令

**檔案：** `runtime.rs`、`channels.rs`、`commands.rs`、`routes_data.rs`

- [ ] **6.1 測試**：`housekeeping` 已在任務 2 覆蓋；這裡測宿主接線——桌面 `runtime.rs` 與 server `channels.rs` 的清理函式各加一行 `held::housekeeping`；用既有的清理單元測試風格驗證（若該函式無法單獨測試，改在 `held` 測試中呼叫與宿主相同的呼叫序列）。
- [ ] **6.2 實作**：兩處 `teams_store::housekeeping` 旁邊加 `held::housekeeping`。
- [ ] **6.3 清除指令**：新增 `intake_held_clear(address: Option<String>)`（桌面）與 `DELETE /v1/held`（server，管理員限定，body `{address?}`），回刪除筆數；桌面連到 server 時轉發。「忽略」未知寄件者（`forget_unknown`）時順便清該位址的暫存（`intake_teams_forget_unknown`、`intake_line_forget_unknown` 兩個指令與其 server 路由）。
- [ ] **6.4 測試**：忽略後暫存被清；清除全部後 `take` 為空；非管理員呼叫 server 清除被拒。

## 任務 7：匯出匯入核心

**檔案：** `sender_io.rs`（新）、`lib.rs`

```rust
pub enum Format { Csv, Json }
pub enum Mode { Merge, Replace }
pub struct Row { pub address: String, pub level: Level, pub label: String, pub skip_auth: bool }
pub struct RowError { pub line: usize, pub reason: String }
pub struct Preview {
    pub added: Vec<Row>, pub updated: Vec<Row>, pub unchanged: usize,
    pub removed: Vec<String>,         // 僅 Replace
    pub loosened: Vec<String>,        // 外部→內部、skip_auth 關→開、新增即內部／skip_auth 的位址
    pub errors: Vec<RowError>,
}
pub async fn export(pool, project_id, Format) -> Result<Vec<u8>, String>
pub async fn preview(pool, project_id, bytes: &[u8], Mode) -> Result<Preview, String>
pub async fn apply(pool, project_id, bytes: &[u8], Mode, allow_loosen: bool) -> Result<Preview, String>
```

規則：
- 解析：JSON（`{"version":1,"senders":[...]}`）或 CSV（首列 `address,level,label,skip_auth`，UTF-8，容許 BOM 與 CRLF，引號與逗號依 RFC 4180）；以內容首字元 `{` 判斷格式。
- 上限：5000 列、2 MB，超過整份拒絕。
- 驗證：`rules::valid_address`；`level` 只接受 `internal`／`external`（不分大小寫）；`skip_auth` 接受 `true/false/1/0`（空＝false）；標籤用 `store::clean_label`。錯誤列記行號（CSV 用實際行號含標題列；JSON 用陣列索引＋1），不匯入。檔內重複位址取最後一筆。
- 匯出公式防護：欄位值以 `= + - @ \t \r` 開頭時前面加 `'`；匯入時對 `address`／`label` 去掉這個前綴（只去掉第一個）。匯出 CSV 加 UTF-8 BOM。
- `apply`：`allow_loosen=false` 且 `loosened` 非空 → 回錯誤，不寫入。單一交易（`pool.begin()`）內做 upsert／label／（Replace 時）delete，失敗整體回復。寫入後對 `added` 的位址逐一 `held::release`（宿主呼叫，見任務 8；核心的 `apply` 只回傳 `Preview`，補開由宿主做，因為需要 `attach_root`）。

- [ ] **7.1 寫會紅的測試**（記憶體庫）
  - 匯出→匯入往返：CSV、JSON 各一次，結果與原名單完全相同（位址、等級、標籤、skip_auth）。
  - 含公式字元的標籤匯出被加前綴、匯入還原。
  - BOM、CRLF、含逗號與雙引號的標籤能解析。
  - 預覽數字：新增 N／更新 M／不變 K 正確；更新判定＝等級、標籤或 skip_auth 任一不同。
  - Merge 不刪既有；Replace 的 `removed` 列出檔案沒有的位址並確實刪除（連同 `intake_sender_labels`）。
  - 錯誤列：空位址、壞位址、`level=admin`、整份超過 5000 列、超過 2 MB；錯誤列不寫入，其餘正常。
  - `loosened`：外部→內部、`skip_auth` 開啟、新增即內部各一條；`allow_loosen=false` 時 `apply` 失敗且資料庫完全沒變。
  - 交易：製造第 N 列寫入失敗（例如在測試中先刪掉標籤表），確認前面的列也沒寫入。
  - 檔內重複位址取最後一筆。
- [ ] **7.2 實作**後跑 `cargo test -p aiterm-intake-core sender_io`。
- [ ] **7.3 突變驗證**：把 `loosened` 判定拿掉，確認「放寬權限」測試變紅；把交易改成逐筆提交，確認「交易」測試變紅。

## 任務 8：匯出匯入的宿主接線

**檔案：** `commands.rs`、`remote.rs`、`lib.rs`（註冊指令）、`routes_data.rs`

- 桌面指令：`intake_senders_export(project_id, format) -> Vec<u8>`、`intake_senders_import_preview(project_id, bytes, mode) -> Preview`、`intake_senders_import_apply(project_id, bytes, mode, allow_loosen) -> Preview`。三個都先走 `remote_or!`，`remote.rs` 加對應的 HTTP 用戶端函式（沿用 `senders`／`upsert_sender` 的寫法）。
- server 路由（皆需管理員，`Admin(me)`）：`GET /v1/projects/{pid}/senders/export?format=`、`POST /v1/projects/{pid}/senders/import/preview`、`POST /v1/projects/{pid}/senders/import`（body：`{mode, allow_loosen, data_base64}`）。匯入套用成功後對 `added` 逐一 `held::release`，審計記 `sender.import`（只記新增／更新／刪除筆數，不記位址內容）。
- 桌面本機模式同樣在 `apply` 成功後對 `added` 補開。

- [ ] **8.1 寫會紅的測試**
  - server 整合測試：管理員匯出再匯入（Replace）資料不變；成員呼叫三個路由皆被拒（403）；預覽不寫入（匯入前後 `GET senders` 相同）；放寬權限未確認時 `POST import` 回 400；匯入後新位址的暫存訊息被補開。
  - 桌面：本機模式三個指令走通；遠端模式轉發（用既有的假 server 測試輔助）。
- [ ] **8.2 實作**後跑完整 `cargo test --workspace --no-fail-fast`。

## 任務 9：前端

**檔案：** `src/ipc/intake.ts`、`IntakeView/SenderTransfer.tsx`（新）、`IntakeView/index.tsx`、`index.css`、`src/lib/i18n.ts`

- [ ] **9.1 ipc**：`intakeSendersExport`、`intakeSendersImportPreview`、`intakeSendersImportApply`、`intakeHeldClear` 與 `Preview`／`Row`／`RowError` 型別；`IntakeConfig` 加 `held_enabled?`、`held_days?`、`held_max_per_sender?`（舊 server 沒有，畫面用預設值）。
- [ ] **9.2 寫會紅的測試**（`SenderTransfer.test.tsx`，mock `../../ipc/intake` 與 `@tauri-apps/plugin-dialog`）
  - 按「匯出」呼叫 `intakeSendersExport` 並以對話框存檔（`save` 的預設檔名 `{專案名}-whitelist.csv`）。
  - 按「匯入」選檔後先呼叫預覽、顯示「新增 N／更新 M／不變 K／錯誤 E」，此時 `Apply` 沒被呼叫。
  - 預覽有 `loosened` → 顯示警示清單，且「確認匯入」在勾選「我了解會放寬權限」前停用。
  - 選「取代」→ 顯示將刪除的位址清單，且需第二次勾選確認。
  - 有錯誤列 → 顯示行號與原因，仍可匯入其餘列。
  - 唯讀（成員）→ 看不到匯出／匯入按鈕。
  - 套用成功後重新載入白名單並提示「已補開 N 則補收訊息」（若有）。
- [ ] **9.3 暫存設定**：全域設定區加「暫存白名單外訊息」開關、天數、每人上限；開關旁一行說明會暫存什麼、多久；開關關閉時顯示「已暫存的訊息會被清除」。測試：改值後 `intakeSetConfig` 帶出三個欄位。
- [ ] **9.4 未知寄件者清單**：Teams／LINE 的「最近出現、尚未加入」清單每列顯示已暫存幾則；「忽略」同時清暫存（呼叫既有 forget 指令即可，後端已處理）。加入白名單的既有按鈕不用改，補開在後端。
- [ ] **9.5 補收標示**：項目詳情內文本來就含前綴，不需 UI 改動；確認長文字排版不被破壞。
- [ ] **9.6 i18n**：zh-TW 與 en 各補全部新字串；`npm run test` 內的語系漂移測試要過。
- [ ] **9.7 實機排版**：用與先前相同的暫時 headless Chrome 測試頁（mock `__TAURI_INTERNALS__.invoke`）渲染設定頁，檢查匯出匯入按鈕、預覽對話框、暫存設定列的排版；測試頁用完刪除，不入版控。

## 任務 10：全面驗證與收尾

- [ ] **10.1** `cd src-tauri && cargo test --workspace --no-fail-fast`，逐行看 `test result:` 行數與 failed 數；`npm run test`；`npx tsc -b`；只對本次改動的檔案跑 eslint。
- [ ] **10.2 實機（隔離 HOME）**：假 server 加 Teams 假入站（`teams.rs` 測試用的簽章輔助）→ 陌生人傳 3 則 → 加入白名單 → 確認項目清單出現 3 則補收項目；LINE 以簽章 webhook 同樣驗證；匯出 CSV 用試算表開啟確認中文不亂碼、標籤含公式字元的列顯示正常；匯入含錯誤列的檔案確認預覽與錯誤行號。
- [ ] **10.3 CHANGELOG**：`CHANGELOG.md` 與 `CHANGELOG-intake-server.md` 各寫使用者看得懂的段落——暫存行為變更（陌生人訊息最多留 20 則、7 天、可關閉）、補收會用 push 回覆 LINE（可能計費）、匯出匯入怎麼用、放寬權限的確認。只寫實機看過的行為。
- [ ] **10.4 commit**：只加明確路徑，不用 `git add -A`；設計與計畫文件用 `git add -f`；commit 結尾加 `Co-Authored-By` 與 `Claude-Session` 兩行。push 與 tag 等使用者明確要求，且 master CI 綠、確認 Rust 測試有跑（數 `test result: ok` 行數）後才打 tag，打在通過 CI 的那個 commit 上。

## 風險

1. **暫存＝存了陌生人的訊息**：靠開關、天數、數量上限、忽略即清除控制；更新說明必須明講。
2. **LINE 補收回覆走 push 可能計費**：不另設關閉選項（已決定），但受既有的群組人數上限與用量上限約束，可能因此不自動回；畫面不另做提示，更新說明講清楚。
3. **補開時專案設定與暫存時不同**（例如已關掉該管道）：路由回 `not_for_us`，暫存保留，直到過期被清掉。
4. **匯入「取代」有破壞性**：預覽列出將刪除的位址，並要求額外勾選。
5. **桌面連 server 時兩邊版本不一致**：舊 server 沒有新路由 → 桌面顯示「server 版本太舊，請升級」而不是靜默失敗（任務 8 的遠端轉發要處理 404）。
