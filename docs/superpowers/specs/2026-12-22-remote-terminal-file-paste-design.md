# 遠端終端機：貼檔案、貼圖片、拖放檔案

狀態：使用者已同意，實作計畫見 `docs/superpowers/plans/2026-12-22-remote-terminal-file-paste.md`
日期：2026-12-22

## 目標

在遠端終端機分頁（連到別人分享的 AITerm，或 `aiterm-host`）貼上圖片、貼上檔案或拖入檔案時，把內容傳到主控端電腦存成檔案，再把**主控端上的路徑**放進輸入位置。遠端的 Claude Code 因此能讀到觀看端剪貼簿裡的圖片。

完成的標準：

1. 有控制權時，貼圖片、貼檔案、拖放檔案都能用，桌面版主控端與 `aiterm-host` 都支援。
2. 對方是舊版時顯示「對方的 AITerm 版本不支援傳檔案」，連線不中斷，其他功能照常。
3. 傳輸期間畫面與按鍵不會停住。
4. 失去控制權或斷線後，主控端不再收檔，也不留下傳到一半的檔案。

## 範圍外

- 從主控端下載檔案到觀看端。
- 傳整個資料夾。
- 遠端 AI 面板附圖。圖片只給觀看端的 AI 看，不必傳到主控端，另案處理。
- 本機終端機的拖放。`TerminalView.tsx` 聽的是網頁的 `drop` 事件，但 Tauri 視窗的 `dragDropEnabled` 預設為開，會先攔下系統拖放（`ProjectBoard.tsx` 與 `DocConverterView.tsx` 都記錄過），所以本機拖放很可能也沒有作用。需要實機確認，另案修。

## 現況與限制

| 事實 | 對設計的影響 |
|---|---|
| 觀看端→主控端的二進位 frame 一律當成按鍵寫進 PTY（`share/server.rs`） | 檔案內容不能用二進位 frame 傳，否則會被舊版主控端當成按鍵打進 shell |
| 主控端在串流階段忽略看不懂的文字 frame（`Some(Ok(_)) => {}`） | 觀看端多送訊息不會弄斷舊版主控端 |
| 觀看端收到看不懂的 `ServerMessage` 會**結束連線**（`share/viewer.rs`） | 主控端只能對「主動傳檔的觀看端」回覆新訊息，不可主動廣播 |
| `PROTOCOL_VERSION` 是嚴格相等檢查 | 不升版本，用可選欄位宣告能力 |
| 上行按鍵走一條無上限的佇列（`viewer_manager.rs`） | 檔案不能排進同一條，否則按鍵要等檔案傳完 |

## 方案比較

| 方案 | 優點 | 缺點 |
|---|---|---|
| **A. 沿用現有連線，用文字訊息分塊傳（採用）** | 沿用已驗證的 TLS、身分確認與控制權檢查；桌面版與 CLI Host 共用 `aiterm-core`，一次做好 | base64 多約 33% 流量 |
| B. 另開一條上傳用的 HTTP 端點 | 傳輸效率較好 | 要另做一套授權並綁回原連線，多一個對外入口 |
| C. 用按鍵把 base64 打進遠端 shell 再解碼 | 對方不必更新 | 全螢幕程式執行中不能用、各 shell 寫法不同、會弄亂畫面與歷史紀錄 |

單檔上限 10 MB，A 多出的流量可以接受。

## 線上格式

### 能力宣告

`ServerMessage::Granted` 新增可選欄位，寫法比照 `host_auth`：

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
upload_max_bytes: Option<u64>,
```

有值代表支援傳檔，數值是主控端接受的單檔上限。舊版觀看端會忽略這個欄位；舊版主控端不會送，觀看端據此判定不支援。

### 觀看端 → 主控端（`ClientMessage`）

| 訊息 | 欄位 |
|---|---|
| `upload_begin` | `id`、`name`、`size` |
| `upload_chunk` | `id`、`seq`、`data`（base64，原始內容每塊最多 48 KiB） |
| `upload_end` | `id` |
| `upload_abort` | `id` |

### 主控端 → 觀看端（`ServerMessage`）

| 訊息 | 欄位 | 時機 |
|---|---|---|
| `upload_ack` | `id`、`received` | `upload_begin` 被接受時（`received` 為 0），以及每塊寫入後 |
| `upload_done` | `id`、`path` | 檔案寫完並改成正式檔名後 |
| `upload_failed` | `id`、`reason` | 任何拒絕或錯誤 |

`reason` 用字串傳，觀看端遇到不認得的值就顯示一般錯誤訊息，日後新增原因不會弄斷舊版。第一版的值：`not_allowed`、`too_large`、`busy`、`bad_data`、`io_error`、`timeout`。

**只有觀看端看到 `upload_max_bytes` 才會送出上傳訊息，主控端也只在收到上傳訊息後才回覆。** 這兩條合起來保證新舊版混用時，沒有一方會收到看不懂的訊息而斷線。

## 流程

1. 使用者貼上或拖入檔案。前端確認有控制權、對方支援、大小未超過上限。
2. 送 `upload_begin`，等 `upload_ack`。
3. 一次送一塊，收到 `upload_ack` 才送下一塊。按鍵永遠優先於檔案，因此傳輸中仍可打字或按 Ctrl+C。
4. 送 `upload_end`，主控端回 `upload_done { path }`。
5. 觀看端把路徑放進輸入位置。多個檔案依序傳，全部結束後一次放入成功的路徑，以空白分隔。

路徑由觀看端送出，主控端只負責存檔。觀看端才知道使用者當時的輸入位置：

- **遠端正在跑全螢幕程式**：把路徑當成貼上內容送出；程式開啟 bracketed paste 時加上 `ESC[200~`…`ESC[201~`，Claude Code 才會顯示成附件。
- **一般提示字元**：插入下方輸入框的游標位置，不自動送出。`WarpInputHandle` 目前只有 `focus()`，要新增 `insertText()`。

放入時若已失去控制權，就不送路徑，並顯示原因。

## 主控端元件

新增 `aiterm-core/src/share/upload.rs`，只負責一位觀看者的收檔狀態，不接觸 WebSocket：

```rust
pub struct UploadReceiver { /* 目前這個檔案的 id、暫存檔、已收位元組 */ }

impl UploadReceiver {
    pub fn handle(&mut self, msg: &ClientMessage, allowed: bool) -> Option<ServerMessage>;
    pub fn cancel(&mut self, reason: &str) -> Option<ServerMessage>;
    pub fn expire(&mut self, now: Instant) -> Option<ServerMessage>;
}
```

`server.rs` 的串流迴圈收到文字 frame 時解析成 `ClientMessage`，把上傳訊息連同 `may_send_input` 的結果交給它，再送出它的回覆。解析失敗時維持現狀，直接忽略。`aiterm-host` 使用同一份伺服器程式，不需要另外接線。

### 安全規則

| 項目 | 規則 |
|---|---|
| 權限 | 每一則上傳訊息都檢查 `may_send_input`，不只檢查開頭。收回控制權時立即取消並刪除未完成的檔案 |
| 額外同意 | 不另外詢問主控端。擁有控制權的人本來就能執行任何指令，多問一次不會增加保護 |
| 大小 | 單檔 10 MB，與本機貼上相同。`size` 只用來提早拒絕，實際以收到的位元組計算 |
| 數量 | 每位觀看者同時只能傳一個檔案，第二個回 `busy` |
| 檔名 | 只取最後一段，`/` 與 `\` 都視為分隔；文字、數字、`.`、`-`、`_` 以外的字元改成 `_`；長度最多 150 bytes（從前面截，保留副檔名）；空的或只有點時用 `pasted-file`。加上隨機前綴，因此不會覆蓋檔案，也避開 Windows 保留名稱 |
| 位置 | 系統暫存區底下、每次啟動隨機命名的 `aiterm_remote_<uuid>`。macOS／Linux 目錄權限 0700、檔案 0600；Windows 沿用使用者暫存區的權限 |
| 未完成的檔案 | 先寫成 `.part`，完成後改名。取消、斷線、逾時或錯誤時刪除 |
| 清理 | 每次啟動後第一次收檔時，刪除 7 天前的 `aiterm_remote_*` 目錄。停止分享時不刪，因為遠端程式可能還在讀 |

主控端 30 秒沒收到下一塊就取消並回 `upload_failed`；觀看端 30 秒沒收到回覆也視為失敗，並送出 `upload_abort`。

## 觀看端元件

- **`share/viewer.rs`**：`run_viewer_stream` 新增一條上傳用的有上限佇列，按鍵分支優先。新增 `ViewerEvent::Upload*` 事件，`Granted` 事件帶上 `upload_max_bytes`。
- **`viewer_manager.rs`**：管理上傳順序與逾時，提供兩個指令：
  - `share_viewer_upload_data(conn_id, name, base64)`：貼上用。
  - `share_viewer_upload_path(conn_id, path)`：拖放用，由後端讀檔，拒絕資料夾與超過上限的檔案。
  - 兩者都在傳完後回傳遠端路徑，過程以 `share-viewer://upload/{connId}` 事件回報進度。
- **`RemoteTerminalView`**：
  - 在 capture 階段攔 `paste`。剪貼簿沒有檔案時完全不介入，貼文字維持現狀；焦點在 AI 面板時也不介入。
  - 拖放聽 `tauri://drag-drop`，只有目前顯示中的分頁、且放開位置落在終端機區域內才處理。
  - 傳輸中在終端機上方的橫條顯示檔名與百分比，失敗時顯示原因。
- **`DocConverterView`**：目前不論是否顯示都會處理系統拖放，要改成只有顯示中才處理，否則拖進遠端終端機的檔案也會被拿去轉換。

放入前移除路徑中的控制字元。路徑含空白時（例如 Windows 使用者名稱含空白）加上雙引號。

## 錯誤訊息

| 情況 | 顯示 |
|---|---|
| 唯讀 | 你目前只能觀看，取得控制權後才能傳檔案 |
| 對方版本太舊 | 對方的 AITerm 版本不支援傳檔案，請對方更新 |
| 超過上限 | 檔案超過 10 MB，無法傳送（數字取自對方宣告的上限） |
| 拖入資料夾 | 不支援傳送資料夾 |
| 傳輸中失去控制權 | 控制權已被收回，檔案沒有傳完 |
| 斷線、逾時、寫入失敗 | 檔案傳送失敗，請再試一次 |

所有文字都要有繁體中文與英文。

## 已知限制

- 遠端分頁裡若又用 SSH 連到第三台電腦，或正在使用 WSL／容器，檔案只會存在主控端，該環境讀不到這個路徑。
- 兩端都要更新到支援的版本。

## 測試

**Rust**

- `upload.rs`：正常收檔；`size` 謊報；超過上限；順序錯誤；base64 錯誤；同時傳兩個；檔名含 `../`、`..\`、換行、引號與中文；取消後沒有殘留檔案；macOS／Linux 權限正確。
- `server.rs` 整合測試：唯讀者傳檔被拒且磁碟上沒有檔案；傳到一半收回控制權會取消並刪檔；傳輸中按鍵與畫面仍正常往來；**上傳內容不會寫進 PTY**。
- 相容性：沒有 `upload_max_bytes` 的 `Granted` 能解析；舊格式觀看端能解析新的 `Granted`；沒有上傳時主控端不會送出任何新訊息。

**前端**

- 貼文字不受影響；貼檔案送出上傳；唯讀與舊版主控端顯示對應訊息且不送出；全螢幕與一般提示字元各自放到正確位置；多檔合併；非作用中的分頁不處理拖放。

**實機驗收**

- 桌面版連桌面版、桌面版連 `aiterm-host`，各貼一張截圖給遠端的 Claude Code，確認它讀得到內容。
- 新版連舊版，確認訊息正確且連線不中斷。
- macOS、Windows、Linux 觀看端各試一次。Linux 的 WebKitGTK 是否會把剪貼簿圖片交給網頁，尚未確認。
- 路徑含空白並加上雙引號時，Claude Code 是否仍辨識成附件，尚未確認。

## 發布

先更新桌面版，再發布 `aiterm-host`。兩者走不同的發布流程，順序不影響相容性，但兩邊都更新後功能才會生效。
