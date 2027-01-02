import { useEffect, useRef, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";

/** 管理員偶爾才用的設定，收在一個選單；每一項都寫明是做什麼的。 */
export function ManageMenu({ items }: { items: { name: string; what: string; onClick: () => void }[] }) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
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
      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((v) => !v)}>{t.tc_manage}<span aria-hidden="true"> ▾</span></button>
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
