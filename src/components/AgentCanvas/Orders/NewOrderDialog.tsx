import { useState } from "react";

import { useLocale } from "../../../contexts/LocaleContext";
import { createOrder } from "../../../ipc/orders";

/** 新增工單：標題與需求全文。建立後 server 依序開工。 */
export function NewOrderDialog({ projectId, onClose, onCreated }: { projectId: string; onClose: () => void; onCreated: () => Promise<void> }) {
  const { t } = useLocale();
  const [title, setTitle] = useState("");
  const [requirement, setRequirement] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await createOrder(projectId, title.trim(), requirement.trim());
      onClose();
      await onCreated();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog ac-order-dialog" role="dialog" aria-label={t.ord_new}>
        <h3 className="task-dialog-title">{t.ord_new}</h3>
        <p className="ac-dialog-desc">{t.ord_new_desc}</p>
        <label className="task-field">
          <span className="task-field-label">{t.ord_field_title}</span>
          <input className="task-field-input" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} />
        </label>
        <label className="task-field">
          <span className="task-field-label">{t.ord_requirement}</span>
          <textarea className="task-field-input" rows={12} value={requirement} onChange={(e) => setRequirement(e.target.value)} />
        </label>
        {error && <p className="ac-bad-text">{error}</p>}
        <div className="task-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={onClose}>
            {t.cancel}
          </button>
          <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy || !title.trim() || !requirement.trim()} onClick={() => void submit()}>
            {t.ord_create}
          </button>
        </div>
      </div>
    </div>
  );
}
