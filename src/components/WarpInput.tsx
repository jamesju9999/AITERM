import { forwardRef, useEffect, useImperativeHandle, useRef, useState, type KeyboardEvent } from "react";
import { isImeComposing } from "../lib/imeComposing";
import type { SubmitShortcut, SuggestionAcceptKey } from "../ipc/config";
import { findSuggestion } from "../lib/commandSuggestion";
import type { InputPrompt } from "../lib/inputPrompt";
import { useLocale } from "../contexts/LocaleContext";
import { listDirectory, type DirEntry } from "../ipc/fs";
import "./WarpInput.css";

/**
 * 回覆模式：有指令正在執行時，輸入的文字是「回答那個指令」，不是新指令。
 * 見 docs/superpowers/specs/2026-11-18-running-command-reply-design.md。
 */
export interface WarpReply {
  /** 執行中的指令文字，顯示在提示列。 */
  command: string;
  /** 看出來它在等什麼（yes/no、按任意鍵、密碼）；認不出來就是 null。 */
  prompt: InputPrompt | null;
  /** 把文字（不含換行）送進執行中的指令；呼叫端負責補 Enter。 */
  onSend: (text: string) => void;
  /** 送 Ctrl+C。 */
  onStop: () => void;
  /** 把卡片強制收尾（指令其實已結束、卡片卻卡在執行中的出口）。 */
  onForceEnd: () => void;
}

export interface WarpInputProps {
  /** 有值＝回覆模式（見 WarpReply）。 */
  reply?: WarpReply | null;
  onSubmit: (cmd: string) => void;
  disabled?: boolean;
  shortcut?: SubmitShortcut;
  sessionId?: string;
  /** Overrides the default shortcut-hint placeholder. */
  placeholder?: string;
  /**
   * True while the tab's latest block is still `running`. Used only to gate
   * `onRawKey` below — see that prop's doc comment for why this exists.
   */
  isCommandRunning?: boolean;
  /**
   * Raw terminal escape bytes for a navigation keypress (arrows/Enter/Esc),
   * to send directly to the PTY instead of WarpInput's own handling.
   *
   * 實機抓到的 bug：claude CLI 的信任提示這類互動選單，在遠端主控端是
   * Windows（ConPTY）時不會觸發 Kitty keyboard protocol 偵測（見
   * useTerminalBlocks.ts 的 isRawKeyboardModeActive——實測 Windows 上的
   * claude 根本不會送出那個協定的 CSI 序列，不是我們判斷錯，是那個平台
   * 上的程式行為本來就不同），所以 WarpInput 不會被藏起來、焦點留在這個
   * 文字框裡。這個文字框原本把上下鍵當成「瀏覽自己的指令歷史」處理，
   * Enter 當成「送出目前輸入的指令」——使用者想選單導覽（上下鍵移動、
   * Enter 確認）時，這些鍵全部被這裡攔截，一個位元組都沒有真的送到 PTY，
   * 選單因此完全沒反應。只在「有指令正在跑、而且這個框目前是空的」時才
   * 啟用這個 fallback：空的代表使用者顯然不是在打算輸入下一個指令的歷史
   * 導覽，退回原本行為完全不受影響。
   */
  onRawKey?: (data: string) => void;
  /**
   * 行內歷史建議的接受鍵：`tab`／`right`（向右鍵）會在游標後面用灰字顯示最近一筆
   * 符合開頭的歷史指令，按對應鍵補上整段（不自動送出）；`off` 或沒傳＝完全不顯示，
   * 也不攔截任何按鍵，行為與沒有這個功能時相同。
   */
  suggestionKey?: SuggestionAcceptKey;
}

/** Imperative handle exposed via `ref` — lets a parent (e.g. "start typing
 *  anywhere jumps focus here", see TerminalView.tsx/RemoteTerminalView) move
 *  keyboard focus into this box without reaching into its internal DOM. */
export interface WarpInputHandle {
  focus: () => void;
  /** 插在目前游標位置（有選取就取代），不送出。 */
  insertText: (text: string) => void;
}

const STORAGE_KEY = "aiterm-command-history";

const RAW_KEY_SEQUENCES: Record<string, string> = {
  ArrowUp: "\x1b[A",
  ArrowDown: "\x1b[B",
  ArrowRight: "\x1b[C",
  ArrowLeft: "\x1b[D",
  Enter: "\r",
  Escape: "\x1b",
};

/** Ctrl+<字母> → 對應的控制字元。只在「有指令正在跑」時轉發，見 handleKeyDown。 */
const CTRL_KEY_SEQUENCES: Record<string, string> = {
  c: "\x03", // SIGINT
  d: "\x04", // EOF
  z: "\x1a", // SIGTSTP
};

export const WarpInput = forwardRef<WarpInputHandle, WarpInputProps>(function WarpInput(
  { onSubmit, disabled, shortcut = "enter", sessionId, placeholder, isCommandRunning, onRawKey, suggestionKey = "off", reply },
  ref,
) {
  const { t } = useLocale();
  const [value, setValue] = useState("");
  const [history, setHistory] = useState<string[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [dirPickerOpen, setDirPickerOpen] = useState(false);
  const [dirEntries, setDirEntries] = useState<DirEntry[] | null>(null);
  // displayIndex: position in reversedHistory (0 = top = newest, length-1 = bottom = oldest)
  const [displayIndex, setDisplayIndex] = useState(-1);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const itemsRef = useRef<HTMLDivElement>(null);
  // Saves the input draft before the user starts navigating history
  const draftValueRef = useRef("");
  // 行內建議只在「游標在文字結尾、沒有選取範圍」時顯示；游標移動不會觸發 onChange，
  // 所以另外用 select／keyup／click 追蹤。
  const [caretAtEnd, setCaretAtEnd] = useState(true);
  const [composing, setComposing] = useState(false);

  useImperativeHandle(ref, () => ({
    focus: () => textareaRef.current?.focus(),
    insertText: (text) => {
      const el = textareaRef.current;
      const start = el?.selectionStart ?? value.length;
      const end = el?.selectionEnd ?? value.length;
      fillInput(value.slice(0, start) + text + value.slice(end));
      requestAnimationFrame(() => {
        if (!el) return;
        el.focus();
        el.selectionStart = el.selectionEnd = start + text.length;
        syncCaret();
      });
    },
  }));

  useEffect(() => {
    try {
      const stored = localStorage.getItem(STORAGE_KEY);
      if (stored) setHistory(JSON.parse(stored));
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    const handler = (e: Event) => {
      const { cmd } = (e as CustomEvent).detail as { cmd: string };
      fillInput(cmd);
      setTimeout(() => {
        textareaRef.current?.focus();
        if (textareaRef.current) {
          textareaRef.current.selectionStart = cmd.length;
          textareaRef.current.selectionEnd = cmd.length;
        }
      }, 0);
    };
    window.addEventListener("warp-fill-command", handler);
    return () => window.removeEventListener("warp-fill-command", handler);
  }, []);

  useEffect(() => {
    if (!disabled && !historyOpen) {
      textareaRef.current?.focus();
    }
  }, [disabled, historyOpen]);

  // Scroll active item into view — displayIndex maps directly to children order
  useEffect(() => {
    if (historyOpen && displayIndex >= 0 && itemsRef.current) {
      const el = itemsRef.current.children[displayIndex] as HTMLElement;
      el?.scrollIntoView({ block: "nearest" });
    }
  }, [displayIndex, historyOpen]);

  // oldest at top, newest at bottom — so ↑ moves lightbar UP (toward older) and ↓ moves DOWN
  const displayHistory = history;

  const fillInput = (text: string) => {
    setValue(text);
    requestAnimationFrame(() => {
      if (textareaRef.current) {
        textareaRef.current.style.height = "auto";
        textareaRef.current.style.height = `${textareaRef.current.scrollHeight}px`;
      }
    });
  };

  // 灰字建議。條件（任何一項不成立就不顯示，也不攔截按鍵）：設定開啟、游標在結尾、
  // 不在組字中、歷史／目錄選單沒開、沒停用、沒有指令正在跑（那時的按鍵另有用途）。
  // 文字本身的規則（最新一筆、開頭相同、單行）在 findSuggestion。
  const suggestion =
    suggestionKey !== "off" && caretAtEnd && !composing && !historyOpen && !dirPickerOpen &&
    !disabled && !isCommandRunning
      ? findSuggestion(history, value)
      : null;

  const syncCaret = () => {
    const el = textareaRef.current;
    if (el) setCaretAtEnd(el.selectionStart === el.selectionEnd && el.selectionEnd === el.value.length);
  };

  const acceptSuggestion = () => {
    if (!suggestion) return;
    fillInput(value + suggestion);
    // 補上後游標要在結尾；等 React 把新值寫進 textarea 之後再設。
    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) el.selectionStart = el.selectionEnd = el.value.length;
      setCaretAtEnd(true);
    });
  };

  const closeHistory = (restoreDraft = false) => {
    setHistoryOpen(false);
    setDisplayIndex(-1);
    if (restoreDraft) fillInput(draftValueRef.current);
  };

  const saveHistory = (newHistory: string[]) => {
    setHistory(newHistory);
    localStorage.setItem(STORAGE_KEY, JSON.stringify(newHistory));
  };

  const commitCommand = (cmd: string) => {
    if (!cmd.trim()) return;
    if (reply) {
      // 回覆執行中的指令：不開新卡片、不存歷史（可能是密碼）。
      reply.onSend(cmd);
      setValue("");
      if (textareaRef.current) textareaRef.current.style.height = "auto";
      return;
    }
    let newHistory = history.filter((h) => h !== cmd);
    newHistory.push(cmd);
    if (newHistory.length > 100) newHistory = newHistory.slice(newHistory.length - 100);
    saveHistory(newHistory);
    onSubmit(cmd);
    setValue("");
    setHistoryOpen(false);
    setDisplayIndex(-1);
    if (textareaRef.current) textareaRef.current.style.height = "auto";
  };

  const deleteHistoryItem = (displayIdx: number, e: React.MouseEvent) => {
    e.stopPropagation();
    // displayIdx maps directly to history array index
    const newHistory = history.filter((_, i) => i !== displayIdx);
    saveHistory(newHistory);
    if (newHistory.length === 0) {
      closeHistory(true);
    } else {
      const nextDisplay = Math.min(displayIdx, newHistory.length - 1);
      setDisplayIndex(nextDisplay);
      fillInput(newHistory[nextDisplay]);
    }
  };

  const clearAllHistory = (e: React.MouseEvent) => {
    e.stopPropagation();
    saveHistory([]);
    closeHistory(true);
    setTimeout(() => textareaRef.current?.focus(), 0);
  };

  const toggleDirPicker = () => {
    setHistoryOpen(false);
    setDirPickerOpen((open) => {
      const next = !open;
      if (next) {
        setDirEntries(null);
        if (sessionId) {
          listDirectory(sessionId, "")
            .then((entries) => setDirEntries(entries.filter((e) => e.is_dir)))
            .catch(() => setDirEntries([]));
        } else {
          setDirEntries([]);
        }
      }
      return next;
    });
  };

  const selectDirEntry = (entry: DirEntry) => {
    setDirPickerOpen(false);
    commitCommand(`cd "${entry.name}"`);
  };

  const selectParentDir = () => {
    setDirPickerOpen(false);
    commitCommand("cd ..");
  };

  const selectHistoryItem = (displayIdx: number) => {
    fillInput(displayHistory[displayIdx]);
    closeHistory(false);
    setTimeout(() => {
      textareaRef.current?.focus();
      if (textareaRef.current) {
        const len = displayHistory[displayIdx].length;
        textareaRef.current.selectionStart = len;
        textareaRef.current.selectionEnd = len;
      }
    }, 0);
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    // 輸入法組字中（例如中文輸入法按 Enter 確認候選字）不觸發送出或歷史導覽
    if (isImeComposing(e)) return;

    // 見 onRawKey 的文件註解：有指令正在跑、這個框目前是空的、而且沒有
    // 歷史/目錄選單開著時，導覽鍵一律當作要操作那個正在跑的互動選單，
    // 直接送 raw bytes 給 PTY，不要被底下的歷史導覽/送出邏輯攔截。
    if (isCommandRunning && onRawKey && !value && !historyOpen && !dirPickerOpen) {
      const raw = RAW_KEY_SEQUENCES[e.key];
      if (raw) {
        e.preventDefault();
        onRawKey(raw);
        return;
      }
    }

    // 有指令正在跑時，Ctrl+C／D／Z 要像真的終端機一樣送給它，否則 textarea 只會把
    // Ctrl+C 當成「複製」，跑不停的指令（tail -f、dev server）在這個框裡按什麼都停不下來。
    // 讓出的情況：有選取文字時 Ctrl+C 仍是複製；D／Z 只在框是空的時才轉發，
    // 避免使用者正在打下一個指令時誤送 EOF 或把程式暫停。Cmd+C（macOS 複製）、
    // Ctrl+Shift+C（Windows/Linux 複製）帶了其他修飾鍵，一律不碰。
    if (isCommandRunning && onRawKey && e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey) {
      const key = e.key.toLowerCase();
      const raw = CTRL_KEY_SEQUENCES[key];
      const hasSelection = e.currentTarget.selectionStart !== e.currentTarget.selectionEnd;
      if (raw && (key === "c" ? !hasSelection : !value)) {
        e.preventDefault();
        onRawKey(raw);
        return;
      }
    }

    // 只有被選為接受鍵的那一把才會被攔截；另一把永遠維持原本行為。
    // 帶修飾鍵（Shift／Ctrl／Meta／Alt）的一律不當成接受。
    if (suggestion && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
      if ((e.key === "Tab" && suggestionKey === "tab") || (e.key === "ArrowRight" && suggestionKey === "right")) {
        e.preventDefault();
        acceptSuggestion();
        return;
      }
    }

    let shouldSubmit = false;

    if (e.key === "Enter") {
      if (historyOpen && displayIndex >= 0) {
        e.preventDefault();
        selectHistoryItem(displayIndex);
        return;
      }

      if (shortcut === "enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey) {
        shouldSubmit = true;
      } else if (shortcut === "shift-enter" && e.shiftKey && !e.ctrlKey && !e.metaKey) {
        shouldSubmit = true;
      } else if (shortcut === "ctrl-enter" && (e.ctrlKey || e.metaKey)) {
        shouldSubmit = true;
      }
    } else if (e.key === "Escape") {
      if (historyOpen) {
        e.preventDefault();
        closeHistory(true);
      }
      if (dirPickerOpen) {
        e.preventDefault();
        setDirPickerOpen(false);
      }
    } else if (e.key === "Delete" && historyOpen && displayIndex >= 0) {
      e.preventDefault();
      deleteHistoryItem(displayIndex, { stopPropagation: () => {} } as React.MouseEvent);
      return;
    } else if (e.key === "ArrowUp") {
      if (history.length === 0) return;
      e.preventDefault();
      setDirPickerOpen(false);
      if (!historyOpen) {
        // Save draft, open popover at bottom (newest item)
        draftValueRef.current = value;
        const startIdx = displayHistory.length - 1;
        setHistoryOpen(true);
        setDisplayIndex(startIdx);
        fillInput(displayHistory[startIdx]);
      } else if (displayIndex > 0) {
        // Move UP toward older items
        const prev = displayIndex - 1;
        setDisplayIndex(prev);
        fillInput(displayHistory[prev]);
      }
      // Already at top (oldest) — stay
    } else if (e.key === "ArrowDown") {
      if (!historyOpen) return;
      e.preventDefault();
      if (displayIndex < displayHistory.length - 1) {
        // Move DOWN toward newer items
        const next = displayIndex + 1;
        setDisplayIndex(next);
        fillInput(displayHistory[next]);
      } else {
        // Already at bottom (newest) — close and restore draft
        closeHistory(true);
      }
    }

    if (shouldSubmit) {
      e.preventDefault();
      commitCommand(value);
    }
  };

  const handleChange = (e: React.ChangeEvent<HTMLTextAreaElement>) => {
    setValue(e.target.value);
    if (historyOpen) {
      // User started typing — exit history navigation
      setHistoryOpen(false);
      setDisplayIndex(-1);
    }
    if (textareaRef.current) {
      textareaRef.current.style.height = "auto";
      textareaRef.current.style.height = `${textareaRef.current.scrollHeight}px`;
    }
    syncCaret();
  };

  const masked = reply?.prompt?.kind === "password";
  const quickOptions = reply?.prompt && reply.prompt.kind !== "password" ? reply.prompt.options : [];

  return (
    <>
      {reply && (
        <div className="warp-reply-bar" role="status">
          <span className="warp-reply-label" title={reply.command}>
            {reply.prompt ? <strong className="warp-reply-waiting">{t.warp_reply_waiting}</strong> : null}
            <span>{t.warp_reply_label(reply.command)}</span>
          </span>
          <span className="warp-reply-actions">
            {quickOptions.map((opt) => (
              <button
                key={opt || "enter"}
                type="button"
                className="warp-reply-chip"
                onClick={() => reply.onSend(opt)}
              >
                {opt === "" ? t.warp_reply_enter : opt}
              </button>
            ))}
            <button type="button" className="warp-reply-btn" onClick={reply.onStop} title={t.warp_reply_stop_title}>
              {t.warp_reply_stop}
            </button>
            <button type="button" className="warp-reply-btn" onClick={reply.onForceEnd} title={t.warp_reply_force_end_title}>
              {t.warp_reply_force_end}
            </button>
          </span>
        </div>
      )}
    <div className={reply ? "warp-input-container warp-input-container--reply" : "warp-input-container"}>
      {historyOpen && history.length > 0 && (
        <div className="warp-history-popover">
          <div className="warp-history-header">
            <span className="warp-history-title">{t.warp_history_title}</span>
            <button
              className="warp-history-clear-all"
              onClick={clearAllHistory}
              title={t.warp_clear_all_title}
            >
              {t.warp_clear_all}
            </button>
          </div>
          <div ref={itemsRef} className="warp-history-items">
            {displayHistory.map((cmd, displayIdx) => (
              <div
                key={displayIdx}
                className={`warp-history-item ${displayIdx === displayIndex ? "selected" : ""}`}
                onClick={() => selectHistoryItem(displayIdx)}
              >
                <span className="warp-history-prefix">&gt;_</span>
                <span className="warp-history-text">{cmd}</span>
                <button
                  className="warp-history-delete"
                  onClick={(e) => deleteHistoryItem(displayIdx, e)}
                  title={t.warp_delete_item_title}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        </div>
      )}
      {dirPickerOpen && (
        <div className="warp-history-popover warp-dir-popover">
          <div className="warp-history-header">
            <span className="warp-history-title">{t.warp_dir_picker_title}</span>
          </div>
          <div className="warp-history-items">
            <div className="warp-history-item" onClick={selectParentDir}>
              <span className="warp-history-prefix">⬆️</span>
              <span className="warp-history-text">.. ({t.file_go_up})</span>
            </div>
            {dirEntries === null && (
              <div className="warp-dir-status">{t.warp_dir_picker_loading}</div>
            )}
            {dirEntries !== null && dirEntries.length === 0 && (
              <div className="warp-dir-status">{t.warp_dir_picker_empty}</div>
            )}
            {dirEntries?.map((entry) => (
              <div
                key={entry.path}
                className="warp-history-item"
                onClick={() => selectDirEntry(entry)}
              >
                <span className="warp-history-prefix">📁</span>
                <span className="warp-history-text">{entry.name}</span>
              </div>
            ))}
          </div>
        </div>
      )}
      <button
        type="button"
        className="warp-dir-picker-btn"
        onClick={toggleDirPicker}
        title={t.warp_dir_picker_tooltip}
        disabled={!sessionId}
      >
        📁
      </button>
      <div className="warp-input-prompt">▶</div>
      <div className="warp-input-field">
        {suggestion && (
          <div className="warp-input-ghost" aria-hidden="true">
            <span className="warp-input-ghost-typed">{value}</span>
            <span className="warp-input-ghost-suggestion">{suggestion}</span>
          </div>
        )}
        <textarea
          ref={textareaRef}
          className={masked ? "warp-input-textarea warp-input-textarea--masked" : "warp-input-textarea"}
          value={value}
          onChange={handleChange}
          onKeyDown={handleKeyDown}
          onKeyUp={syncCaret}
          onSelect={syncCaret}
          onClick={syncCaret}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
          placeholder={reply ? (masked ? t.warp_reply_password_placeholder : t.warp_reply_placeholder) : placeholder ?? t.input_placeholder(shortcut === "enter" ? "Enter" : shortcut === "shift-enter" ? "Shift+Enter" : "Ctrl+Enter")}
          rows={1}
          disabled={disabled}
          autoCorrect="off"
          autoCapitalize="off"
          spellCheck={false}
        />
      </div>
      <button
        type="button"
        className="warp-send-btn"
        onClick={() => commitCommand(value)}
        disabled={disabled || !value.trim()}
        title={t.warp_send_title}
        aria-label={t.warp_send_title}
      >
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" aria-hidden>
          <path d="M12 20V5M12 5l-6 6M12 5l6 6" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      </button>
    </div>
    </>
  );
});
