import { open, save } from "@tauri-apps/plugin-dialog";
import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { readFileBase64, writeBinaryFile } from "../../ipc/fs";
import {
  intakeSendersExport,
  intakeSendersImportApply,
  intakeSendersImportPreview,
  type SenderFormat,
  type SenderImportMode,
  type SenderImportPreview,
} from "../../ipc/intake";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));
const decode = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));

/**
 * 白名單的匯出與匯入。匯入分兩步：先預覽（不寫入），確認後才套用；
 * 會放寬權限（改成內部、略過驗證）或刪除現有項目的變更要額外勾選確認。
 */
export function SenderTransfer({
  projectId,
  projectName,
  readOnly,
  onImported,
  onError,
}: {
  projectId: string;
  projectName: string;
  readOnly: boolean;
  /** 匯入成功後重新載入白名單（與補開的則數）。 */
  onImported: () => void;
  onError: (m: string | null) => void;
}) {
  const { t } = useLocale();
  const [data, setData] = useState<string | null>(null);
  const [mode, setMode] = useState<SenderImportMode>("merge");
  const [preview, setPreview] = useState<SenderImportPreview | null>(null);
  const [ackLoosen, setAckLoosen] = useState(false);
  const [ackRemove, setAckRemove] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  if (readOnly) return null;

  const close = () => {
    setData(null);
    setPreview(null);
    setAckLoosen(false);
    setAckRemove(false);
  };

  const doExport = async (format: SenderFormat) => {
    onError(null);
    setNotice(null);
    try {
      const base = (projectName || "intake").replace(/[\\/:*?"<>|\s]+/g, "-");
      const path = await save({ defaultPath: `${base}-whitelist.${format}`, filters: [{ name: format.toUpperCase(), extensions: [format] }] });
      if (!path) return;
      await writeBinaryFile(path, decode(await intakeSendersExport(projectId, format)));
      setNotice(t.intake_xfer_exported(path));
    } catch (e) {
      onError(errText(e));
    }
  };

  const refresh = async (b64: string, m: SenderImportMode) => {
    setPreview(await intakeSendersImportPreview(projectId, b64, m));
    setAckLoosen(false);
    setAckRemove(false);
  };

  const pick = async () => {
    onError(null);
    setNotice(null);
    try {
      const path = await open({ multiple: false, filters: [{ name: "CSV / JSON", extensions: ["csv", "json"] }] });
      if (!path || Array.isArray(path)) return;
      const b64 = await readFileBase64(path);
      setData(b64);
      setMode("merge");
      await refresh(b64, "merge");
    } catch (e) {
      onError(errText(e));
      close();
    }
  };

  const changeMode = async (m: SenderImportMode) => {
    setMode(m);
    if (!data) return;
    try {
      await refresh(data, m);
    } catch (e) {
      onError(errText(e));
    }
  };

  const apply = async () => {
    if (!data || !preview) return;
    setBusy(true);
    onError(null);
    try {
      const r = await intakeSendersImportApply(projectId, data, mode, ackLoosen);
      setNotice(t.intake_xfer_done(r.released));
      close();
      onImported();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const empty = preview && preview.added.length + preview.updated.length + preview.removed.length === 0;
  const needLoosen = (preview?.loosened.length ?? 0) > 0;
  const needRemove = (preview?.removed.length ?? 0) > 0;
  const canApply = !!preview && !empty && !busy && (!needLoosen || ackLoosen) && (!needRemove || ackRemove);

  return (
    <div className="intake__xfer" data-testid="sender-transfer">
      <div className="intake__xfer-bar">
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void doExport("csv")}>
          {t.intake_xfer_export_csv}
        </button>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void doExport("json")}>
          {t.intake_xfer_export_json}
        </button>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void pick()}>
          {t.intake_xfer_import}
        </button>
        {notice && <span className="intake__ok">{notice}</span>}
      </div>
      {preview && (
        <div className="intake__xfer-panel" role="dialog" aria-label={t.intake_xfer_title}>
          <strong>{t.intake_xfer_title}</strong>
          <fieldset className="intake__xfer-mode">
            <legend>{t.intake_xfer_mode}</legend>
            {(["merge", "replace"] as const).map((m) => (
              <label key={m} className="intake__check">
                <input type="radio" name="intake-xfer-mode" checked={mode === m} onChange={() => void changeMode(m)} />
                {m === "merge" ? t.intake_xfer_mode_merge : t.intake_xfer_mode_replace}
              </label>
            ))}
          </fieldset>
          <p className="intake__xfer-summary">{t.intake_xfer_summary(preview.added.length, preview.updated.length, preview.unchanged, preview.errors.length)}</p>
          {empty && preview.errors.length === 0 && <p className="intake__meta">{t.intake_xfer_nothing}</p>}
          {preview.errors.length > 0 && (
            <div className="intake__xfer-errors">
              <p className="intake__error">{t.intake_xfer_errors}</p>
              <ul>
                {preview.errors.slice(0, 20).map((e) => (
                  <li key={`${e.line}-${e.reason}`}>
                    {t.intake_xfer_line(e.line)}：{e.reason}
                  </li>
                ))}
              </ul>
            </div>
          )}
          {needLoosen && (
            <div className="intake__xfer-warn">
              <p>{t.intake_xfer_loosened(preview.loosened.length)}</p>
              <ul>
                {preview.loosened.slice(0, 20).map((a) => (
                  <li key={a}>{a}</li>
                ))}
              </ul>
              <label className="intake__check">
                <input type="checkbox" checked={ackLoosen} onChange={(e) => setAckLoosen(e.target.checked)} />
                {t.intake_xfer_loosened_ack}
              </label>
            </div>
          )}
          {needRemove && (
            <div className="intake__xfer-warn">
              <p>{t.intake_xfer_removed(preview.removed.length)}</p>
              <ul>
                {preview.removed.slice(0, 20).map((a) => (
                  <li key={a}>{a}</li>
                ))}
              </ul>
              <label className="intake__check">
                <input type="checkbox" checked={ackRemove} onChange={(e) => setAckRemove(e.target.checked)} />
                {t.intake_xfer_removed_ack}
              </label>
            </div>
          )}
          <div className="intake__xfer-actions">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!canApply} onClick={() => void apply()}>
              {t.intake_xfer_confirm}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={close}>
              {t.intake_xfer_cancel}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
