import { useState, type ReactNode } from "react";

import { useLocale } from "../../contexts/LocaleContext";

/** 填寫視窗：送出失敗時留在原地並說明原因，填的內容不會不見。 */
export function FormDialog({ title, action, onSubmit, onClose, children }: { title: string; action: string; onSubmit: () => Promise<void>; onClose: () => void; children: ReactNode }) {
  const { t } = useLocale();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await onSubmit();
      onClose();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };
  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog tc-dialog" role="dialog" aria-label={title}>
        <h3 className="task-dialog-title">{title}</h3>
        {/* 一改內容就收起上次的錯誤，免得看起來像是現在填的還有錯。 */}
        <fieldset className="ac-order-fields" disabled={busy} onChangeCapture={() => setError(null)}>
          {children}
        </fieldset>
        {error && <p className="ac-bad-text" role="alert">{error}</p>}
        <div className="task-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={onClose}>{t.ord_close}</button>
          <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy} onClick={() => void submit()}>{action}</button>
        </div>
      </div>
    </div>
  );
}

export function Field({ label, value, onChange, hint, type = "text", area = false }: { label: string; value: string; onChange: (v: string) => void; hint?: ReactNode; type?: string; area?: boolean }) {
  return (
    <label className="task-field">
      <span className="task-field-label">{label}</span>
      {area ? (
        <textarea className="task-field-input task-field-textarea" value={value} onChange={(e) => onChange(e.target.value)} />
      ) : (
        <input className="task-field-input" type={type} autoCapitalize="off" autoCorrect="off" spellCheck={false} value={value} onChange={(e) => onChange(e.target.value)} />
      )}
      {hint && <span className="ac-order-hint">{hint}</span>}
    </label>
  );
}
