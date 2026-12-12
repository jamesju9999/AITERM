import type { ChatMessage } from "../ipc/ai";

/**
 * 工具迴圈送給模型的歷史預算。見
 * docs/superpowers/specs/2026-12-12-mcp-chat-empty-reply-context-design.md。
 * 只影響送給模型的歷史；畫面上的完整工具結果不變。
 */
export const MAX_TOOL_RESULT_CHARS = 12_000;
export const HISTORY_BUDGET_CHARS = 200_000;

const CAP_HEAD = 8_000;
const CAP_TAIL = 4_000;
const COMPACT_HEAD = 1_000;
const COMPACT_TAIL = 500;
/** 已壓成這個長度以內的結果不再壓（讓 compactHistory 具冪等性）。 */
const COMPACT_SKIP_AT = 1_600;

const TOOL_RESULT_PREFIX = "Tool result for ";

function headTail(text: string, head: number, tail: number): string {
  const omitted = text.length - head - tail;
  return `${text.slice(0, head)}\n…（已省略 ${omitted} 字）…\n${text.slice(text.length - tail)}`;
}

/** 單一工具結果太長時只留頭尾，避免一個 `cat` 大檔就吃掉整個上下文。 */
export function capToolResult(text: string): string {
  if (text.length <= MAX_TOOL_RESULT_CHARS) return text;
  return headTail(text, CAP_HEAD, CAP_TAIL);
}

function textLength(m: ChatMessage): number {
  return typeof m.content === "string" ? m.content.length : JSON.stringify(m.content ?? "").length;
}

export function historyChars(history: ChatMessage[]): number {
  return history.reduce((n, m) => n + textLength(m), 0);
}

function isToolResult(m: ChatMessage): boolean {
  return m.role === "user" && typeof m.content === "string" && m.content.startsWith(TOOL_RESULT_PREFIX);
}

/**
 * 歷史總字數超過預算時，由最舊的工具結果開始壓成頭尾各一小段，壓到預算內就停。
 * 最後一則工具結果不壓（模型下一步正要根據它）；使用者與助理的文字絕不動。
 */
export function compactHistory(
  history: ChatMessage[],
  budget: number,
): { history: ChatMessage[]; compacted: number } {
  let total = historyChars(history);
  if (total <= budget) return { history, compacted: 0 };

  let lastTool = -1;
  history.forEach((m, i) => { if (isToolResult(m)) lastTool = i; });

  const out = [...history];
  let compacted = 0;
  for (let i = 0; i < lastTool && total > budget; i++) {
    const m = out[i];
    if (!isToolResult(m)) continue;
    const text = m.content as string;
    if (text.length <= COMPACT_SKIP_AT) continue;
    const next = headTail(text, COMPACT_HEAD, COMPACT_TAIL);
    total -= text.length - next.length;
    out[i] = { ...m, content: next };
    compacted++;
  }
  return { history: compacted ? out : history, compacted };
}
