import { useEffect, useRef, type RefObject } from "react";
import type { Terminal } from "@xterm/xterm";
import { clipboardWriteText } from "../../ipc/clipboard";

/** base64 長度上限（約 1 MB 的文字）。 */
export const COPY_MAX_BASE64 = 1_400_000;
/** 使用者最後一次操作之後，多久內收到的複製才算是使用者自己要的。 */
export const COPY_WINDOW_MS = 3000;

/** 解出 OSC 52（`目標;base64`）要複製的文字；不該處理的一律回 null。 */
export function decodeOsc52(data: string): string | null {
  const sep = data.indexOf(";");
  if (sep < 0) return null;
  const payload = data.slice(sep + 1);
  // `?` 是要求讀取剪貼簿。絕不回應，否則對方電腦能讀走這台的剪貼簿。
  if (!payload || payload === "?" || payload.length > COPY_MAX_BASE64) return null;
  try {
    const bytes = Uint8Array.from(atob(payload), (c) => c.charCodeAt(0));
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes) || null;
  } catch {
    return null;
  }
}

function writeClipboard(text: string) {
  void clipboardWriteText(text).catch((e) => console.error("[remote] clipboard write failed:", e));
}

/**
 * Windows／Linux 的 Ctrl+C：有選取文字就複製，沒有就照舊當中斷送出。
 * 回傳 true 代表已處理，不要再交給 xterm。macOS 用 Cmd+C，走瀏覽器自己的複製。
 */
export function copyKeyHandled(
  term: Pick<Terminal, "hasSelection" | "getSelection" | "clearSelection">,
  e: KeyboardEvent,
): boolean {
  if (e.type !== "keydown" || e.key !== "c" || !e.ctrlKey || e.shiftKey || e.altKey || e.metaKey) return false;
  if (!term.hasSelection()) return false;
  e.preventDefault();
  writeClipboard(term.getSelection());
  // 清掉選取，下一次 Ctrl+C 才會是中斷。
  term.clearSelection();
  return true;
}

/**
 * 遠端程式（例如 Claude Code）自己處理滑鼠選取，複製時送出 OSC 52，請終端機
 * 寫入剪貼簿。不接的話，文字只會進到**對方電腦**的剪貼簿。
 *
 * 只在使用者剛在這個分頁操作過、而且有控制權時才寫：連線時的畫面重播可能帶著
 * 很久以前的複製，對方電腦也不該能隨時改掉這台的剪貼簿。
 */
export function useRemoteClipboard({ term, rootRef, isActive, canControl }: {
  term: Terminal | null;
  rootRef: RefObject<HTMLElement | null>;
  isActive: boolean;
  canControl: boolean;
}) {
  const lastInputRef = useRef(-Infinity);
  const allowedRef = useRef(false);
  useEffect(() => { allowedRef.current = isActive && canControl; }, [isActive, canControl]);

  useEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    const mark = () => { lastInputRef.current = Date.now(); };
    // 捕獲階段：xterm 會攔下部分事件，冒泡階段不一定收得到。
    root.addEventListener("keydown", mark, true);
    // 拖曳選取常在分頁外面放開，所以放開聽 window、但要從分頁裡按下才算。
    let pressed = false;
    const down = () => { pressed = true; mark(); };
    const up = () => { if (pressed) mark(); pressed = false; };
    root.addEventListener("pointerdown", down, true);
    window.addEventListener("pointerup", up, true);
    return () => {
      root.removeEventListener("keydown", mark, true);
      root.removeEventListener("pointerdown", down, true);
      window.removeEventListener("pointerup", up, true);
    };
  }, [rootRef]);

  useEffect(() => {
    if (!term) return;
    const handler = term.parser.registerOscHandler(52, (data) => {
      if (allowedRef.current && Date.now() - lastInputRef.current <= COPY_WINDOW_MS) {
        const text = decodeOsc52(data);
        if (text) writeClipboard(text);
      }
      return true;
    });
    return () => handler.dispose();
  }, [term]);
}
