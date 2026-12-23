import type { Terminal } from "@xterm/xterm";
import { writePty } from "../ipc/pty";

/** Structural subset of @xterm/addon-serialize's SerializeAddon — avoids a
 * dependency on that package from this module (it's wired in by
 * TerminalView; this registry only needs the one method it calls). */
interface SerializeLike {
  serialize(options?: { scrollback?: number }): string;
}

interface RegistryEntry {
  term: Terminal;
  serializeAddon: SerializeLike;
}

const registry = new Map<string, RegistryEntry>();

/** Registers the live terminal + serialize addon for a tab/session id.
 * Called by TerminalView on mount; a second call for the same id replaces
 * the previous entry (e.g. if a tab's terminal were ever recreated without
 * an unregister in between — belt and suspenders, not expected in normal
 * operation). */
export function registerTerminal(id: string, term: Terminal, serializeAddon: SerializeLike): void {
  registry.set(id, { term, serializeAddon });
}

/** Removes the registry entry for a tab/session id. Called by TerminalView
 * on unmount. Safe to call for an id that isn't registered (no-op). */
export function unregisterTerminal(id: string): void {
  registry.delete(id);
}

/** Returns the current serialized screen-buffer text for a tab/session id,
 * or null if that tab isn't live (never registered, or already
 * unregistered — e.g. the tab was closed). Callers use null to mean "fall
 * back to the raw transcript already on disk", not an error.
 *
 * Passes `scrollback: 0` deliberately: with no options, serialize() dumps
 * the entire scrollback buffer, not just what's currently on screen. A TUI
 * app like Claude Code redraws by scrolling through many intermediate
 * frames (spinner animation, in-progress table drafts, repeated prompts) —
 * without this, all of that history comes back concatenated together,
 * which is just as unreadable as the raw capture this was meant to
 * replace. `scrollback: 0` limits it to the current viewport, i.e. exactly
 * what a human looking at the terminal right now would see. */
export function serializeTerminal(id: string): string | null {
  const entry = registry.get(id);
  if (!entry) return null;
  return entry.serializeAddon.serialize({ scrollback: 0 });
}

/** 下一步建議讀的捲動緩衝區列數。 */
export const SUGGEST_SCROLLBACK_ROWS = 300;

/** 給下一步建議用：目前畫面再加上往上 SUGGEST_SCROLLBACK_ROWS 列——一輪回覆比一屏長時，
 * 捲出畫面的部分還在捲動緩衝區裡。上面說的重畫中間畫面也會一起進來，呼叫端要用
 * squeezeRepeatedLines 壓掉。alternate buffer 沒有捲動緩衝區，結果與 serializeTerminal 相同。 */
export function serializeTerminalForAi(id: string): string | null {
  const entry = registry.get(id);
  if (!entry) return null;
  return entry.serializeAddon.serialize({ scrollback: SUGGEST_SCROLLBACK_ROWS });
}

/** 把文字變成「貼上」要送的位元組，見 fillTerminalInput。 */
export function pastePayload(text: string, bracketedPaste: boolean): string {
  // eslint-disable-next-line no-control-regex -- stripping real ESC/control bytes is the point
  const clean = text.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, "").replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g, "");
  return bracketedPaste
    ? `\x1b[200~${clean.replace(/\r\n?/g, "\n")}\x1b[201~`
    : clean.replace(/\s*[\r\n]+\s*/g, " ");
}

/** 把文字填進該終端機目前的輸入位置，**不送 Enter**。
 *
 * 程式有開 bracketed paste（Claude Code 會開）就包成貼上序列，讓它當成一整塊
 * 貼上而不是逐字鍵入。沒開就把換行壓成空白——否則換行會被 shell 當成 Enter，
 * 建議的文字就直接被執行了。兩條路都先剝掉文字裡的控制序列，避免內嵌的
 * `ESC[201~` 提前結束貼上、後面的內容變成真的按鍵。
 *
 * 回傳 false 表示這個 id 沒有活著的終端機，什麼都沒送。 */
export async function fillTerminalInput(id: string, text: string): Promise<boolean> {
  const entry = registry.get(id);
  if (!entry) return false;
  await writePty(id, pastePayload(text, !!entry.term.modes?.bracketedPasteMode));
  return true;
}

/** 對該終端機按一下 Enter（送出目前輸入框裡的內容）。
 * 回傳 false 表示這個 id 沒有活著的終端機，什麼都沒送。 */
export async function submitTerminalInput(id: string): Promise<boolean> {
  if (!registry.has(id)) return false;
  await writePty(id, "\r");
  return true;
}
