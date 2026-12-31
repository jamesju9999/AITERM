/**
 * 修正 xterm 5.5 在輸入法底下把同一段字送出兩次的問題。
 *
 * xterm 的 CompositionHelper 沒有公開 API，這裡直接改這個終端機的實例；內部欄位
 * 對不上（xterm 改版）時什麼都不做，行為退回 xterm 原樣。升級 xterm 時
 * imeInputGuard.test.ts 會用真的 xterm 檢查是否仍然有效。
 */

interface CompositionHelper {
  isComposing: boolean;
  keydown(ev: KeyboardEvent): boolean;
  _compositionPosition: { start: number; end: number };
  /** xterm 送出組字結果時會跳過這麼長的開頭。 */
  _dataAlreadySent: string;
  _finalizeComposition(waitForPropagation: boolean): void;
  _handleAnyTextareaChanges(): void;
}

/** 組字中按下也不該結束組字的鍵：CapsLock、左右 Command／Windows 鍵。xterm 自己只排除 Shift／Ctrl／Alt。 */
const KEEP_COMPOSING = new Set([20, 91, 92, 93, 224]);

const DEL = "\x7f";

/** 輸入框從 before 變成 after 時，要送給 shell 的按鍵。 */
export function textareaDelta(before: string, after: string): string {
  if (after === before) return "";
  // 變短只當成按了一次倒退鍵，與 xterm 原本相同。
  if (after.length < before.length) return DEL;
  const a = [...before];
  const b = [...after];
  let same = 0;
  while (same < a.length && a[same] === b[same]) same++;
  return DEL.repeat(a.length - same) + b.slice(same).join("");
}

/** 必須在 `term.open()` 之後呼叫。 */
export function guardImeInput(term: unknown): void {
  const { _core: core } = term as {
    _core?: {
      _compositionHelper?: CompositionHelper;
      coreService?: { triggerDataEvent(data: string, wasUserInput?: boolean): void };
    };
  };
  const helper = core?._compositionHelper;
  const service = core?.coreService;
  const ta = (term as { textarea?: HTMLTextAreaElement }).textarea;
  if (
    !helper || !service || !ta ||
    typeof helper.keydown !== "function" ||
    typeof helper._finalizeComposition !== "function" ||
    typeof helper._handleAnyTextareaChanges !== "function"
  ) return;

  const keydown = helper.keydown.bind(helper);
  helper.keydown = (ev) => (helper.isComposing && KEEP_COMPOSING.has(ev.keyCode) ? false : keydown(ev));

  // 其他按鍵仍會讓 xterm 提前送出組字，但隨後的 compositionend 會從頭再送一次。
  const finalize = helper._finalizeComposition.bind(helper);
  helper._finalizeComposition = (wait) => {
    const { start, end } = helper._compositionPosition;
    const early = !wait && helper.isComposing ? ta.value.substring(start, end) : null;
    finalize(wait);
    if (early !== null) helper._dataAlreadySent = early;
  };

  // 原本每次按鍵各自跟「按下當時」的內容比較；畫面忙碌時幾次比較會擠在一起，
  // 後面那次又把前面已送出的字算進去。改成跟「上次送出時」的內容比較。
  let pending = 0;
  let sent = "";
  helper._handleAnyTextareaChanges = () => {
    if (pending++ === 0) sent = ta.value;
    setTimeout(() => {
      pending--;
      if (helper.isComposing) return;
      const now = ta.value;
      const data = textareaDelta(sent, now);
      sent = now;
      if (!data) return;
      helper._dataAlreadySent = now.substring(helper._compositionPosition.start);
      service.triggerDataEvent(data, true);
    }, 0);
  };
}
