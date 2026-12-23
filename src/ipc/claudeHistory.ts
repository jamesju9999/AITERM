import { invoke } from "@tauri-apps/api/core";

/** 對應 Rust `aiterm_core::claude_log`。 */
export interface HistoryQuestion {
  id: string;
  /** 前 500 字。 */
  text: string;
  /** ISO 時間；舊記錄可能沒有。 */
  time: string | null;
}

export interface HistoryList {
  /** 哪一段對話；讀內容時要帶回去。 */
  log: string;
  revision: string;
  /** 跟 `known` 一樣，`questions` 是空的。 */
  unchanged: boolean;
  /** 舊的在前。 */
  questions: HistoryQuestion[];
  truncated: boolean;
}

export type HistoryBlock =
  | { kind: "text"; text: string }
  | { kind: "tool"; name: string; input: string; result: string | null; failed: boolean };

export interface HistoryTurn {
  id: string;
  question: string;
  time: string | null;
  blocks: HistoryBlock[];
  truncated: boolean;
}

export interface HistorySession {
  log: string;
  title: string;
  modified_ms: number;
  current: boolean;
}

/** 側欄的資料來源。失敗時 reject 一個代碼字串（`no_session`、`gone`、`not_allowed`…）。 */
export interface HistorySource {
  pollMs: number;
  /** `past` 有值時讀那段過去的對話，否則是目前的。 */
  list(known?: string, past?: string): Promise<HistoryList>;
  turn(log: string, question: string, past: boolean): Promise<HistoryTurn>;
  /** 沒有這一項就不提供「過去的對話」。 */
  sessions?(): Promise<HistorySession[]>;
}

export function localHistorySource(sessionId: string, getCwd: () => string | null): HistorySource {
  return {
    pollMs: 2000,
    list: (known, past) => invoke("claude_history_list", { sessionId, cwd: getCwd(), log: past ?? null, known: known ?? null }),
    turn: (log, question, past) => invoke("claude_history_turn", { sessionId, cwd: getCwd(), log, question, past }),
    sessions: () => invoke("claude_history_sessions", { sessionId, cwd: getCwd() }),
  };
}

/** 遠端只看得到對方正在分享的那個終端機目前的對話。 */
export function remoteHistorySource(connId: string): HistorySource {
  return {
    pollMs: 4000,
    list: (known) => invoke("share_viewer_history_list", { connId, known: known ?? null }),
    turn: (log, question) => invoke("share_viewer_history_turn", { connId, log, question }),
  };
}
