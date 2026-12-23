# 終端機側欄：Claude Code 提問紀錄

日期：2026-12-23
範圍：本機終端機與遠端終端機（主控端為桌面版 AITerm 或 `aiterm-host`）。只支援 Claude Code。

## 目的

在終端機旁邊列出自己問過 Claude Code 的問題，點一題就看到那一輪的完整對話，不必在終端機裡往回捲。

## 資料來源

直接讀 Claude Code 自己的記錄檔（`<設定資料夾>/projects/<資料夾>/<session>.jsonl`），不另存一份。只讀、不寫。

**分頁對應哪一份檔案**：`UserPromptSubmit` hook 的酬載帶 `transcript_path`（2.1.357 實測）。`SessionStart` 不支援 HTTP hook（實測沒有觸發），所以 `claude --resume` 之後要送出第一個提問才對得上。
使用者自己有 `claude` 別名／函式，或自己帶 `--settings` 時沒有通知，對不上；側欄改顯示同資料夾的過去對話。

路徑只收絕對路徑、副檔名 `.jsonl`、祖父資料夾名為 `projects`。

## 什麼算一個問題

| 紀錄 | 處理 |
|---|---|
| `type:user`，內容是文字（可帶圖片） | 算 |
| `attachment.type = queued_command` 且 `commandMode = prompt`（忙碌時排隊送出） | 算；它不會另外有一筆 user 紀錄（實測） |
| `<command-name>` 斜線指令 | 只有引發回覆時才算，顯示成 `/name args` |
| `isMeta`、`isSidechain`、`isCompactSummary`、`origin.kind` 不是 `human` | 不算 |
| 工具結果、`<task-notification>`、`<bash-*>`、`<local-command-*>`、`<system-reminder>`、`[Request interrupted…` | 不算 |

一輪＝這個問題的位元組位置到下一個問題之前。

## 核心：`aiterm_core::claude_log`

放在 `aiterm-core`，桌面版與 `aiterm-host` 共用。

- `index`：增量索引。記住讀到哪裡，只解析新增的部分；檔案變短就重建。實測最大的記錄檔 198 MB，所以清單只存每題的位置與前 500 字。
- `turn`：讀一輪，回傳區塊：`text`、`tool { name, input, result, failed }`。單一工具參數與結果各截到 2000 字，整輪上限 512 KB，超過時保留開頭並標示。
- `ClaudeLogs`：分頁 → 檔案的對應，加上索引快取。提供 `list`、`turn`、`sessions`。
- `hooks`：給 `aiterm-host` 用的小型 hook 接收器（桌面版沿用既有的 `claude_activity`）。

`list` 帶 `revision`（檔案長度與題數）；呼叫端帶上次的值，沒變就只回 `unchanged`，所以可以輪詢。清單超過 512 KB 時丟掉最舊的並標示。

## 遠端協定

比照傳檔：不升 `PROTOCOL_VERSION`，用能力欄位協商。

- `Granted.claude_history: bool`（預設 false；false 時不送）。
- 觀看端 → 主控端：`HistoryList { id, known }`、`HistoryTurn { id, log, question }`。只有 `claude_history` 為真時才送。
- 主控端 → 觀看端：`HistoryReply { id, data, error }`。**只回給發問的觀看端**，不主動推送。

權限：只有控制權者能要；送出回覆前再檢查一次。只給目前分享的那個終端機**目前的對話**，沒有列過去對話的訊息。讀檔在另外的執行緒做，不擋按鍵與畫面；同一條連線最多同時 4 筆。

## 畫面

`src/components/PromptHistory/`，本機與遠端共用同一個面板，只是資料來源不同。放在既有的 `SuggestionSplit` 裡，跟建議側欄並排規則相同。

- 工具列按鈕「提問紀錄」，手動開關，不自動開啟（開啟會改變終端機寬度）。
- 清單：新的在上，時間＋問題開頭，可搜尋（搜前 500 字）。
- 點一題：完整問題、Claude 的回答、工具（預設收合，展開看參數與結果）；正在進行的那一輪會自動更新。
- 動作：複製問題、複製回答、把問題填回輸入位置（不送出）。
- 本機多一個「過去的對話」：同一個專案資料夾的其他記錄檔，最新 50 份。
- 遠端：沒有控制權、對方版本不支援時，顯示原因。

打開時每 2 秒（遠端 4 秒）查一次；分頁不在前景時不查。

## 不做

Codex 與其他 AI 工具；改工作看板的對話記錄；遠端看過去的對話；搜尋回答內容。

## 測試

- Rust：索引（分類、增量、檔案變短、寫到一半的行）、一輪的解析與截斷、路徑檢查、跨資料夾 id 防護、遠端端到端（有／無控制權、舊版相容）。
- 前端：面板的清單、搜尋、詳細、更新、錯誤狀態；兩個終端機的接線。
- 實機：本機與遠端各一次。
