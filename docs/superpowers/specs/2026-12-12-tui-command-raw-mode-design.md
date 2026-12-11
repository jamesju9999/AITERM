# 已知 AI CLI 指令強制進入原始鍵盤模式

日期：2026-12-12
狀態：設計待審

## 問題

Windows Server 2022（21H2，組建 20348.2159）上執行 `claude`，終端機只能在底部輸入框（回覆模式）打字，
Mac 上則是直接在終端機內互動。

原始鍵盤模式（`isRawKeyboardModeActive`，會卸載 `WarpInput`、讓終端機收鍵盤）目前只由兩個訊號觸發：

1. `isAlternateBuffer`：xterm 切到 alternate buffer。
2. Kitty 鍵盤協定 push：`CSI > u`（`useTerminalBlocks.ts` 的 `registerCsiHandler`）。

claude 在主緩衝區輸出，只靠第 2 個訊號。推測舊版內建 ConPTY 不轉送 `CSI > u`，或 claude 因偵測不到支援而沒送，
於是 raw 模式沒有觸發。**此成因尚未用實際位元組驗證**（信心約七成）。

## 解法

另加第三個訊號，不依賴上述推測是否成立：最後一張區塊 `running`，且它的指令是已知的互動式 AI CLI。

### 判斷函式 `isInteractiveTuiCommand(command: string): boolean`

新檔 `src/lib/tuiCommands.ts`，純函式、不碰 React。

- 清單（常數）：`claude`、`codex`、`gemini`、`opencode`、`copilot`、`qwen`。
  只收**不一定切 alternate buffer** 的 AI CLI；vim／htop 等本來就走 alt-screen，不重複收。
- 取第一個詞：
  - 略過前置的 `VAR=value`。
  - 去掉路徑（`/` 與 `\`）與副檔名（`.exe`、`.cmd`、`.bat`、`.ps1`）。
  - 小寫比對。
- 以下情況回傳 `false`（視為非互動、留在一般區塊）：
  - 指令含 `|`、`&&`、`||`、`;`、`>`、`<`（複合或重導向，不猜）。
  - 引數含 `-p`、`--print`、`--version`、`-v`、`--help`、`-h`，或 codex 的 `exec` 子指令。
- 其他一律 `false`。

### 接線

`useTerminalBlocks` 回傳的 `isRawKeyboardModeActive` 改成**衍生值**：

```
內部旗標（Kitty 深度 > 0） || isInteractiveTuiCommand(最後一張 running 區塊的 command)
```

- 區塊結案或被強制結案後 `running` 變 false，衍生值自然歸零，不需新增重置邏輯。
- 既有的 `rawKeyboardDepthRef` 與歸零安全網不動。
- 消費端（`TerminalView`、`WarpInput`）不改。
- 三平台行為一致：Mac／Linux 本來就會因 Kitty 進入 raw 模式，加這個訊號結果相同，只是不再依賴它。

## 不做

- 不加設定畫面讓使用者自訂清單（沒有需求，之後要再加）。
- 不處理 `RemoteTerminalView`（它自己的 raw 模式路徑，另案）。
- 不做 ConPTY 位元組診斷；真因確認留待之後有空再補。

## 測試

單元（`src/lib/tuiCommands.test.ts`）：
- 命中：`claude`、`CLAUDE.exe`、`C:\Users\x\claude.cmd`、`FOO=1 claude`、`codex`。
- 不命中：`claude -p "hi"`、`claude --version`、`codex exec x`、`claude | tee f`、`echo claude`、`ls`、空字串。

Hook（`useTerminalBlocks.test.ts`）：
- 最後一張 running 區塊是 `claude` → `isRawKeyboardModeActive` 為 true；結案後為 false。
- 最後一張 running 區塊是 `ls` → 維持 false。
- 每個新測試都要先確認拿掉實作會紅。

## 風險

- 清單外的 TUI 在舊 ConPTY 上仍會遇到同樣問題。
- 使用者想在 claude 執行時用輸入框送文字，行為會變成直接在終端機打字（預期行為，與 Mac 一致）。
- 實機驗收需在 Windows Server 2022 上跑 `claude`，確認可直接在終端機輸入。
