/**
 * 輸入診斷（暫時性）：記錄最近的按鍵／焦點／送進 PTY 的事件，
 * 在 InputDiagOverlay 以 Ctrl+Shift+F12 切換顯示。
 * 用途：在無法開 devtools 的機器上查「原始鍵盤模式下打字沒反應」。
 */
const MAX = 40;
const lines: string[] = [];
const listeners = new Set<() => void>();

export function diagLog(msg: string): void {
  const t = new Date();
  const ts = `${String(t.getMinutes()).padStart(2, "0")}:${String(t.getSeconds()).padStart(2, "0")}.${String(t.getMilliseconds()).padStart(3, "0")}`;
  lines.push(`${ts} ${msg}`);
  if (lines.length > MAX) lines.shift();
  listeners.forEach((fn) => fn());
}

export function getDiagLines(): readonly string[] {
  return lines;
}

export function subscribeDiag(fn: () => void): () => void {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
}
