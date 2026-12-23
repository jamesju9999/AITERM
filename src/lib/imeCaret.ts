/**
 * 在終端機的組字預覽上畫出底線與游標。
 *
 * xterm 組字時把真正的 textarea 藏起來，另外用 `.composition-view` 抄一份純文字
 * 給使用者看，所以按左右鍵移動組字游標時畫面上完全沒有變化。這裡把 textarea 的
 * 選取範圍讀出來，畫回那份預覽上。
 */

interface TerminalLike {
  textarea?: HTMLTextAreaElement;
  element?: HTMLElement;
}

/**
 * 組字文字內的選取範圍；textarea 的內容跟組字文字對不上時回傳 null
 * （compositionupdate 觸發時 textarea 還沒更新），此時不畫游標，免得指錯字。
 */
export function compositionSelection(
  ta: Pick<HTMLTextAreaElement, "value" | "selectionStart" | "selectionEnd">,
  start: number,
  text: string,
): { from: number; to: number } | null {
  if (!text || ta.value.slice(start, start + text.length) !== text) return null;
  const from = ta.selectionStart - start;
  const to = ta.selectionEnd - start;
  if (from < 0 || to > text.length) return null;
  return { from, to };
}

function span(className: string, text = ""): HTMLSpanElement {
  const el = document.createElement("span");
  el.className = className;
  el.textContent = text;
  return el;
}

function render(view: HTMLElement, text: string, sel: { from: number; to: number } | null) {
  if (!text) {
    view.textContent = "";
    return;
  }
  if (!sel) {
    view.replaceChildren(span("aiterm-ime-text", text));
    return;
  }
  const middle =
    sel.from === sel.to
      ? span("aiterm-ime-caret")
      : span("aiterm-ime-text aiterm-ime-selected", text.slice(sel.from, sel.to));
  view.replaceChildren(
    span("aiterm-ime-text", text.slice(0, sel.from)),
    middle,
    span("aiterm-ime-text", text.slice(sel.to)),
  );
}

/** 必須在 `term.open()` 之後呼叫，監聽器才會排在 xterm 自己的後面。回傳解除函式。 */
export function attachImeCaret(term: TerminalLike): () => void {
  const ta = term.textarea;
  const view = term.element?.querySelector<HTMLElement>(".composition-view");
  if (!ta || !view) return () => {};

  let composing = false;
  let start = 0;
  let text = "";
  let timer: ReturnType<typeof setTimeout> | undefined;

  const draw = () => {
    if (composing) render(view, text, compositionSelection(ta, start, text));
  };
  // 只移動游標時，各平台觸發的事件不一致，而且可能早於選取範圍更新，所以延後再畫一次。
  const drawSoon = () => {
    if (!composing) return;
    clearTimeout(timer);
    timer = setTimeout(draw, 0);
  };
  const onStart = () => {
    composing = true;
    start = ta.value.length; // 與 xterm 的 CompositionHelper 同一個基準
    text = "";
  };
  const onUpdate = (e: CompositionEvent) => {
    text = e.data ?? "";
    draw();
    drawSoon();
  };
  const onEnd = () => {
    composing = false;
    clearTimeout(timer);
  };

  ta.addEventListener("compositionstart", onStart);
  ta.addEventListener("compositionupdate", onUpdate);
  ta.addEventListener("compositionend", onEnd);
  ta.addEventListener("input", draw);
  ta.addEventListener("keydown", drawSoon);
  ta.addEventListener("keyup", drawSoon);
  document.addEventListener("selectionchange", drawSoon);

  return () => {
    onEnd();
    ta.removeEventListener("compositionstart", onStart);
    ta.removeEventListener("compositionupdate", onUpdate);
    ta.removeEventListener("compositionend", onEnd);
    ta.removeEventListener("input", draw);
    ta.removeEventListener("keydown", drawSoon);
    ta.removeEventListener("keyup", drawSoon);
    document.removeEventListener("selectionchange", drawSoon);
  };
}
