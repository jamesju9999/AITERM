# server 支援 SQL Server 與 DB2

日期：2026-12-08（接續 `2026-12-08-server-intake-db-default-design.md`，第 3、4 份）

## 決定

- **SQL Server**：桌面版的 `tiberius` 適配器（`db/mssql.rs`）搬進共用的 `aiterm-db`，桌面與 server 用同一份。`aiterm-db` 的 `tiberius` 不開任何 TLS 功能（server 不必裝 OpenSSL）；連線本來就是 `EncryptionLevel::NotSupported`。桌面版自己的 `tiberius` 依賴開 `native-tls`，同一個套件在桌面版編譯時功能會合併，行為不變。
- **DB2**：桌面版的 Java（JDBC）sidecar 客戶端與適配器（`db2.rs`、`db2_sidecar.rs` 的共用部分）搬進 `aiterm-db`；「sidecar 資料夾在哪裡」（打包資源路徑）留在桌面版。server 用 `AITERM_DB2_SIDECAR_DIR`，沒設就是資料目錄下的 `db2-sidecar/`。
- **Java 來源**：sidecar 資料夾附的 `jre/` 優先；沒附就用 PATH 上的 `java`（桌面版行為不變，因為它一定有附）。
- **DB2 缺 sidecar 的處理**：分享連線時照收（管理員可能之後才裝）；測試或連線時回明確說明（缺什麼、放哪裡、環境變數名）。sidecar 行程掛了（EOF、逾時、輸出不是 JSON）就重置，下次連線重新啟動。
- **唯讀判定**：T-SQL 能讀外部資料來源或拖住伺服器的語法一律不算唯讀，並且在「分級」下算破壞性（要問）：`OPENROWSET`、`OPENQUERY`、`OPENDATASOURCE`；`WAITFOR`、`DBCC`、`SHUTDOWN`、`RECONFIGURE` 與鎖定提示（`UPDLOCK`、`XLOCK`、`TABLOCKX`、`HOLDLOCK`）不算唯讀。
- ODBC 仍只在桌面版。

## 影響範圍

- `aiterm-db`：`connect::SUPPORTED_TYPES` 加 `mssql`、`db2`；新增 `connect_with(…, Option<&Arc<Db2SidecarState>>)`，`connect` 不變。
- server：`AppState.db2`、`dbconn::adapter_for` 用 `connect_with`，連線錯誤附 DB2 說明。
- 桌面：`server_db_conn_share` 允許 `mssql`／`db2`；Agent 的 server 資料庫技能對話框可選這兩類；說明文字更新。

## 測試

- 共用層：MSSQL 連不上回含目標位址的錯誤；`connect("mssql")` 不是「不支援」；DB2 缺 sidecar 的訊息；用假 JVM（shell 腳本）驗證 sidecar 啟動、共用、reset 後重新啟動、`connect_with("db2")` 能 ping；java 選擇（附的優先、沒附用 PATH）；唯讀判定與分級（含 T-SQL 的外連語法）。
- server：DB2 可分享、沒 sidecar 時測試回說明；sidecar 裝在預設位置時測試通過。
- 真實 SQL Server 的往返測試以 `#[ignore]` 提供（`AITERM_TEST_MSSQL`），CI 不跑。

## 沒做／未驗證

- 沒有連過真的 SQL Server、真的 DB2 與真的 `db2sidecar.jar`；沒有把 sidecar 打進 server 的發佈檔（維護者／管理員自己用 `scripts/setup-db2-*.sh` 建出資料夾後放到 server）。
