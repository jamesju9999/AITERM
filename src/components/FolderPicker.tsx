import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

import { useLocale } from "../contexts/LocaleContext";
import { listProjects } from "../ipc/projects";
import "./FolderPicker.css";

/** 有程式碼資料夾而且找得到的本機專案；同一個資料夾只列一次。 */
async function projectFolders(): Promise<{ name: string; dir: string }[]> {
  const seen = new Set<string>();
  // 讀不到專案清單（或測試環境沒有後端）就當作沒有，照舊直接選資料夾。
  const list = await Promise.resolve(listProjects()).catch(() => []);
  return (Array.isArray(list) ? list : []).flatMap((p) => {
    if (p.status !== "ok" || !p.code_dir || p.code_missing || seen.has(p.code_dir)) return [];
    seen.add(p.code_dir);
    return [{ name: p.name, dir: p.code_dir }];
  });
}

/** 選資料夾的按鈕：有現成的專案就先列出來讓人直接點，沒有就直接開系統的選資料夾視窗。 */
export function FolderPicker({ browse, onPick, className, title, disabled, children }: {
  /** 開系統的選資料夾視窗；選完後的事由呼叫端自己做。 */
  browse: () => unknown;
  onPick: (dir: string) => unknown;
  className?: string;
  title?: string;
  disabled?: boolean;
  children: ReactNode;
}) {
  const { t } = useLocale();
  const button = useRef<HTMLButtonElement>(null);
  const first = useRef<HTMLButtonElement>(null);
  const [menu, setMenu] = useState<{ list: { name: string; dir: string }[]; top: number; left: number } | null>(null);
  useLayoutEffect(() => {
    if (!menu) return;
    first.current?.focus();
    const close = () => setMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      close();
      button.current?.focus();
    };
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", onKey, true);
    window.addEventListener("resize", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", onKey, true);
      window.removeEventListener("resize", close);
    };
  }, [menu]);
  const press = async () => {
    if (menu) return setMenu(null);
    const list = await projectFolders();
    if (list.length === 0) return void browse();
    const r = button.current?.getBoundingClientRect();
    const height = Math.min(320, 84 + list.length * 46);
    // 下面放不下就往上開，左右也不超出視窗。
    const top = (r?.bottom ?? 0) + 4 + height > window.innerHeight ? Math.max(8, (r?.top ?? 0) - 4 - height) : (r?.bottom ?? 0) + 4;
    setMenu({ list, top, left: Math.max(8, Math.min(r?.left ?? 0, window.innerWidth - 348)) });
  };
  const choose = (f: () => unknown) => {
    setMenu(null);
    f();
  };
  return (
    <>
      <button ref={button} type="button" className={className} title={title} disabled={disabled} aria-haspopup="menu" aria-expanded={menu !== null} onMouseDown={(e) => menu && e.stopPropagation()} onClick={() => void press()}>{children}</button>
      {menu && createPortal(
        <div className="folder-menu" role="menu" aria-label={t.fp_title} style={{ top: menu.top, left: menu.left }} onMouseDown={(e) => e.stopPropagation()} onClick={(e) => e.stopPropagation()}>
          <div className="folder-menu-title">{t.fp_title}</div>
          <div className="folder-menu-list">
            {menu.list.map((p, n) => (
              <button key={p.dir} ref={n === 0 ? first : undefined} type="button" role="menuitem" title={p.dir} onClick={() => choose(() => onPick(p.dir))}>
                <span>{p.name}</span>
                <span className="folder-menu-dir">{p.dir}</span>
              </button>
            ))}
          </div>
          <button type="button" role="menuitem" className="folder-menu-other" onClick={() => choose(browse)}>{t.fp_other}</button>
        </div>,
        document.body,
      )}
    </>
  );
}
