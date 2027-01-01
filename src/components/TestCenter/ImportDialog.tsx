import { open as pick } from "@tauri-apps/plugin-dialog";
import { useRef, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { importProblems, type ImportLine, type ImportOutcome } from "../../ipc/testing";

/** 匯入問題清單：選檔後先看會發生什麼事，確認了才寫入。 */
export function ImportDialog({ id, onClose, onChanged }: { id: string; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [file, setFile] = useState<string | null>(null);
  const [folder, setFolder] = useState<string | null>(null);
  const [out, setOut] = useState<ImportOutcome | null>(null);
  const [close, setClose] = useState(false);
  const [done, setDone] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);

  const run = async (path: string, dir: string | null, commit: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const o = await importProblems(id, path, dir, commit, commit && close);
      if (commit) await onChanged();
      if (!alive.current) return;
      setOut(o);
      setDone(commit);
    } catch (e) {
      // 匯入到一半斷線時可能已經寫進去了，也重讀一次。
      if (commit) await onChanged();
      else setOut(null);
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const choose = async () => {
    const p = await pick({ multiple: false, filters: [{ name: t.tc_imp_file, extensions: ["json", "zip"] }] });
    if (typeof p !== "string") return;
    setFile(p);
    setClose(false);
    await run(p, folder, false);
  };
  const chooseFolder = async () => {
    const p = await pick({ directory: true });
    if (typeof p !== "string" || !file) return;
    setFolder(p);
    await run(file, p, false);
  };
  const leave = () => {
    alive.current = false;
    onClose();
  };
  const group = (label: string, lines: ImportLine[], open = false) =>
    lines.length > 0 && (
      <details className="tc-note" open={open}>
        <summary>{label}（{lines.length}）</summary>
        {lines.map((l) => <div key={l.id}>{l.id} {l.title}</div>)}
      </details>
    );
  const nothing = out !== null && out.added.length + out.updated.length + out.reopened.length + out.missing.length === 0;
  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog tc-dialog" role="dialog" aria-label={t.tc_imp}>
        <h3 className="task-dialog-title">{t.tc_imp}</h3>
        <p className="ac-dialog-desc">{t.tc_imp_desc}</p>
        {!done && (
          <div className="tc-actions">
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void choose()}>{t.tc_imp_pick}</button>
            <span className="ac-order-hint">{file?.split(/[\\/]/).pop()}</span>
          </div>
        )}
        {busy && <p className="rv-empty">{t.ord_loading}</p>}
        {out && !busy && (
          <>
            {done && <p role="status">{t.tc_imp_done}</p>}
            <p>{t.tc_imp_from(out.edition, out.version, out.report_at)}</p>
            {nothing && <p className="rv-empty">{t.tc_imp_nothing}</p>}
            {group(t.tc_imp_added, out.added)}
            {group(t.tc_imp_updated, out.updated)}
            {group(t.tc_imp_reopened, out.reopened, true)}
            {group(t.tc_imp_missing, out.missing, true)}
            {group(t.tc_imp_kept, out.kept)}
            {!done && out.missing.length > 0 && (
              <label className="ac-order-check"><input type="checkbox" checked={close} onChange={(e) => setClose(e.target.checked)} /> {t.tc_imp_close(out.missing.length)}</label>
            )}
            {done && out.missing.length > 0 && <p className="ac-order-hint">{close ? t.tc_imp_closed(out.missing.length) : t.tc_imp_left(out.missing.length)}</p>}
            {out.unregistered > 0 && <p className="ac-order-hint">{t.tc_imp_unregistered(out.unregistered)}</p>}
            {out.images.found + out.images.missing + out.images.failed.length > 0 && <p>{t.tc_imp_images(out.images.found, out.images.missing)}</p>}
            {out.images.failed.length > 0 && <div className="ac-bad-text">{out.images.failed.map((f) => <div key={f}>{f}</div>)}</div>}
            {!done && out.images.missing > 0 && (
              <div className="tc-actions">
                <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => void chooseFolder()}>{t.tc_imp_folder}</button>
                <span className="ac-order-hint">{folder ?? t.tc_imp_folder_hint}</span>
              </div>
            )}
            {!done && out.added.length > 0 && <p className="ac-order-hint">{t.tc_imp_blocks}</p>}
          </>
        )}
        {error && <p className="ac-bad-text" role="alert">{error}</p>}
        <div className="task-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={leave}>{t.ord_close}</button>
          {!done && <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy || !file || !out || (nothing && out.images.found === 0)} onClick={() => file && void run(file, folder, true)}>{t.tc_imp_go}</button>}
        </div>
      </div>
    </div>
  );
}
