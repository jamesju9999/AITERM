import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";

import { useLocale } from "../../../contexts/LocaleContext";
import { createNewSystem, createOrder } from "../../../ipc/orders";
import { unlistenOnCleanup } from "../../../lib/eventSubscription";
import { ORDER_FILE_TYPES } from "./orderView";

const baseName = (p: string) => p.split(/[\\/]/).pop() || p;

/** 新增工單：寫下需求，或附上需求文件（拖進視窗或選擇檔案）。建立後 server 依序開工。`projectId` 是 null 時建立全新系統。 */
export function NewOrderDialog({ projectId, acceptsDrop, onClose, onCreated }: { projectId: string | null; acceptsDrop: boolean; onClose: () => void; onCreated: () => Promise<void> }) {
  const { t } = useLocale();
  const heading = projectId === null ? t.rv_new_system : t.ord_new;
  const [title, setTitle] = useState("");
  const [requirement, setRequirement] = useState("");
  /** 這台電腦上要附的檔案（完整路徑）；內容由後端讀取與檢查。 */
  const [paths, setPaths] = useState<string[]>([]);
  const [over, setOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const add = (more: string[]) => setPaths((cur) => [...new Set([...cur, ...more])]);
  // 視窗的檔案拖放由 Tauri 接管，網頁的 drop 事件收不到。
  const listening = acceptsDrop && !busy;
  useEffect(() => {
    if (!listening) return;
    const stop = unlistenOnCleanup(
      getCurrentWebview().onDragDropEvent(({ payload }) => {
        setOver(payload.type === "enter" || payload.type === "over");
        if (payload.type === "drop") add(payload.paths);
      }),
      "drag-drop",
    );
    return () => {
      setOver(false);
      stop();
    };
  }, [listening]);
  const pick = async () => {
    try {
      const got = await open({ multiple: true, filters: [{ name: t.ord_files, extensions: ORDER_FILE_TYPES }] });
      if (got) add(Array.isArray(got) ? got : [got]);
    } catch (e) {
      setError(String(e));
    }
  };

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await (projectId === null ? createNewSystem(title.trim(), requirement.trim(), paths) : createOrder(projectId, title.trim(), requirement.trim(), paths));
      onClose();
      await onCreated();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  return (
    <div className="task-dialog-backdrop">
      <div className={`task-dialog ac-order-dialog${over ? " ac-order-dialog--over" : ""}`} role="dialog" aria-label={heading}>
        <h3 className="task-dialog-title">{heading}</h3>
        <p className="ac-dialog-desc">{projectId === null ? t.rv_new_system_desc : t.ord_new_desc}</p>
        <label className="task-field">
          <span className="task-field-label">{projectId === null ? t.rv_system_name : t.ord_field_title}</span>
          <input className="task-field-input" autoFocus value={title} placeholder={paths[0] && baseName(paths[0]).replace(/\.[^.]+$/, "")} onChange={(e) => setTitle(e.target.value)} />
        </label>
        <label className="task-field">
          <span className="task-field-label">{t.ord_requirement}</span>
          <textarea className="task-field-input" rows={paths.length ? 5 : 10} value={requirement} placeholder={paths.length ? t.ord_requirement_optional : undefined} onChange={(e) => setRequirement(e.target.value)} />
        </label>
        <div className="ac-order-drop">
          <span>{t.ord_files_hint}</span>
          <button type="button" className="aiterm-btn aiterm-btn--secondary" disabled={busy} onClick={() => void pick()}>
            {t.ord_files_pick}
          </button>
          {paths.length > 0 && (
            <ul>
              {paths.map((p) => (
                <li key={p} title={p}>
                  <span>{baseName(p)}</span>
                  <button type="button" className="aiterm-btn aiterm-btn--ghost" disabled={busy} aria-label={t.ord_files_remove(baseName(p))} onClick={() => setPaths((cur) => cur.filter((x) => x !== p))}>
                    ✕
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
        {error && <p className="ac-bad-text">{error}</p>}
        <div className="task-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" disabled={busy} onClick={onClose}>
            {t.cancel}
          </button>
          <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy || (paths.length === 0 && (!title.trim() || !requirement.trim()))} onClick={() => void submit()}>
            {busy && paths.length > 0 ? t.ord_uploading : projectId === null ? t.rv_system_create : t.ord_create}
          </button>
        </div>
      </div>
    </div>
  );
}
