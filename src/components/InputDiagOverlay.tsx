import { useEffect, useState } from "react";
import { diagLog, getDiagLines, subscribeDiag } from "../lib/inputDiag";

function describe(el: Element | null): string {
  if (!el) return "null";
  const cls = typeof (el as HTMLElement).className === "string" ? (el as HTMLElement).className.split(" ")[0] : "";
  return `${el.tagName.toLowerCase()}.${cls}`;
}

/** Ctrl+Shift+F12 切換。記錄 window 層看到的按鍵與焦點，供查「打字沒反應」。 */
export function InputDiagOverlay({ state }: { state: string }) {
  const [open, setOpen] = useState(false);
  const [, force] = useState(0);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.shiftKey && e.key === "F12") {
        setOpen((v) => !v);
        return;
      }
      diagLog(`keydown ${e.key} target=${describe(e.target as Element)} active=${describe(document.activeElement)} ${state}`);
    };
    const onFocusIn = (e: FocusEvent) => diagLog(`focusin ${describe(e.target as Element)}`);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("focusin", onFocusIn, true);
    const unsub = subscribeDiag(() => force((n) => n + 1));
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("focusin", onFocusIn, true);
      unsub();
    };
  }, [state]);

  if (!open) return null;
  return (
    <pre
      style={{
        position: "fixed", top: 40, left: 140, zIndex: 99999, maxWidth: "70vw", maxHeight: "70vh",
        overflow: "auto", margin: 0, padding: 8, fontSize: 11, background: "rgba(0,0,0,0.9)",
        color: "#0f0", border: "1px solid #0f0", pointerEvents: "none", whiteSpace: "pre-wrap",
      }}
    >
      {getDiagLines().join("\n") || "(沒有事件)"}
    </pre>
  );
}
