import { useEffect, useRef, useState } from "react";

/** 不常按的動作收在一個選單，每一項都寫明是做什麼的。`name` 給螢幕閱讀器分辨同名的選單。 */
export function DescMenu({ label, name, disabled, items }: { label: string; name?: string; disabled?: boolean; items: { name: string; what: string; onClick: () => void }[] }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    // 清單最下面那一個，選單會超出畫面。
    ref.current?.querySelector(".ac-role-menu")?.scrollIntoView?.({ block: "nearest" });
    const down = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      setOpen(false);
      ref.current?.querySelector("button")?.focus();
    };
    document.addEventListener("mousedown", down);
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("mousedown", down);
      document.removeEventListener("keydown", key);
    };
  }, [open]);
  return (
    <div className="ac-role-menu-wrap" ref={ref}>
      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={name} disabled={disabled} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((v) => !v)}>{label}<span aria-hidden="true"> ▾</span></button>
      {open && (
        <div className="ac-role-menu tc-manage" role="menu">
          {items.map((i) => (
            <button key={i.name} type="button" role="menuitem" className="ac-role-menu-item" onClick={() => { setOpen(false); i.onClick(); }}>
              <b>{i.name}</b> <span>{i.what}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
