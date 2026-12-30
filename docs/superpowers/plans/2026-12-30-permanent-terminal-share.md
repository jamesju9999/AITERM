# 終端機永久分享 實作計畫

規格：`docs/superpowers/specs/2026-12-30-permanent-terminal-share-design.md`。每步先寫測試。

- [x] 1. core registry：多入口、`open_key`、`close_code`、`Viewer.via`。
- [x] 2. core 協定與 server：`KeyAuth`、`KeyGrant`、`Granted.viewer_size`、`ClientMessage::Resize`、`ShareEvents::{key_viewer_joined, viewer_size}`；viewer 端送尺寸。
- [x] 3. app：`AppConfig.permanent_shares`、`share/permanent.rs`、commands、啟動時恢復；整合測試。
- [x] 4. 觀看端畫面：送尺寸、縮放到視窗、「分頁沒開」的說明。
- [x] 5. 分享端畫面：面板、分頁識別碼、開新分頁、通知、尺寸覆寫；i18n 雙語。
- [x] 6. 全套測試、獨立審查、實機以隔離資料走一遍。

未做：Windows／Linux、兩台真機互連、舊版互連的實機測試。
