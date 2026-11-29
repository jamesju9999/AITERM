# Server 網頁管理精靈（`aiterm-intake-server setup`）

> 來源：使用者問「伺服器端是否可以有 UI」，選方案 A（內建網頁）並指定先做網頁精靈、安裝包之後再做（2026-11-29）。每個任務先寫會紅的測試，再實作。

**Goal:** 在 server 主機上執行 `aiterm-intake-server setup`，瀏覽器自動開啟一個本機網頁，不碰其他命令就能完成：環境檢查、初始化、建專案、發第一組邀請碼、啟動／停止服務、取得常駐設定範例。
**Architecture:** 新模組 `src/setup.rs`（axum，只綁 `127.0.0.1`，一次性 token＋Host 檢查防 DNS rebinding）＋內嵌單檔 `src/setup.html`（原生 JS，不需要前端建置）。啟動服務＝以 `current_exe run` 產生子行程並記錄到 `server.log`；「執行中」以 TCP 連線探測。精靈結束時一併停掉它啟動的服務（要常駐用「常駐設定」範例）。
**Tech Stack:** Rust／axum 0.8／reqwest（測試）。不新增相依套件。
**不做（第二步）：** 安裝包（msi／pkg／deb／rpm）、自動註冊服務、升級、備份。

## 檔案
- 新增 `src/setup.rs`、`src/setup.html`、`tests/setup_web.rs`
- 修改 `src/lib.rs`（`pub mod setup`）、`src/cli.rs`（`Setup { --port, --no-open }`）、`docs/intake-server.md`、`CHANGELOG.md`（server 發佈說明不在桌面 CHANGELOG，只補文件）

## 任務
1. **安全外殼**（測試先行）：無 token → 401；Host 非 `127.0.0.1:<port>`／`localhost:<port>` → 403；token 正確 → 200。
2. **狀態與初始化**：`GET /api/state`（版本、資料夾、是否已初始化、指紋、專案、有效成員／管理員數、是否執行中、本機 IP、Claude Code／Node 是否找得到）；`POST /api/init {sans}` 可重複執行，不覆蓋金鑰與憑證。
3. **專案與邀請碼**：`POST /api/project {name, work_dir}`（名稱不可空）；`POST /api/invite {name, role, address}`（沿用 `members::create_invite`；未初始化回 400）。
4. **啟動／停止**：`POST /api/start {port}` 產生子行程、等埠可連線（最久 8 秒）、失敗回 `server.log` 末尾；`POST /api/stop`；已在跑再啟動回 409。測試用真的二進位（`CARGO_BIN_EXE_…`）。
5. **常駐範例**：`GET /api/service?port=` 回 systemd／launchd／Windows 工作排程的文字，內含目前執行檔路徑與資料夾（純函式，單元測試）。
6. **網頁**：步驟卡片（環境→初始化→專案→邀請碼→啟動→常駐），每步顯示完成狀態；邀請碼卡顯示「位址＋邀請碼＋15 分鐘／一次性」與複製鈕；位址預設用第一個本機 IP＋埠。
7. **CLI 與文件**：`setup` 子命令印出網址並開瀏覽器（`--no-open` 關閉）；`docs/intake-server.md` 補「用網頁精靈建置」一節；真機：啟動精靈、走完流程、用 AITerm 連上。

## 風險
- 精靈能發管理員邀請碼，所以只綁本機＋token＋Host 檢查；token 只印在終端機與開啟的網址。遠端主機用 SSH 轉埠（文件寫明）。
- 精靈啟動的 server 隨精靈結束而停；畫面明講，避免被當成常駐。
