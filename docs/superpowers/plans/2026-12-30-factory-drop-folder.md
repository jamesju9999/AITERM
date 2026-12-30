# 投件口 實作計畫

規格：`docs/superpowers/specs/2026-12-30-factory-drop-folder-design.md`。每項都先寫測試、確認會紅再實作。

- [ ] 1. core `order_files.rs`：`check_name`、`clean_name`、`to_utf8`、`save`、`list`、`note`。
- [ ] 2. core `order_drop.rs`：`scan`、`Settler`、`read`、`file_away`。
- [ ] 3. core `order_store.rs`：`create` 可指定 id 與投件指紋（同一筆交易）、`drop_order`、`forget_drop`；`OrderSettings.drop_dir`。
- [ ] 4. server `order_drop.rs`：`check_dir`、`collect`、`start`、`problem`；`routes_orders` 的設定、上傳、下載。
- [ ] 5. server `orchestrator.rs`：工單卡附文件、不附 `ask_human`；沒寫出規格時帶出 AI 的說明。
- [ ] 6. 桌面：`orders_create` 帶檔案路徑、`orders_open_file`；前端設定、拖放、文件清單、i18n。
- [ ] 7. 完整測試、真實 Claude 演練、獨立審查、更新規格與記憶。
