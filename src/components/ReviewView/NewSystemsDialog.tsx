import { useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { getNewSystems, setNewSystems, type NewSystemSettings } from "../../ipc/orders";

/** 全新系統的設定（管理員）：新程式庫放哪裡、投件資料夾、誰審核。 */
export function NewSystemsDialog({ onClose, onSaved }: { onClose: () => void; onSaved: () => Promise<void> }) {
  const { t } = useLocale();
  const [form, setForm] = useState<NewSystemSettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    getNewSystems()
      // 已被移除的成員不再列出，存檔時也一併拿掉（server 會拒絕不存在的審核人）。
      .then((s) => alive && setForm({ ...s, reviewers: s.reviewers.filter((r) => s.members.some((m) => m.id === r)) }))
      .catch((e) => alive && setError(String(e)));
    return () => {
      alive = false;
    };
  }, []);

  const save = async (f: NewSystemSettings) => {
    setBusy(true);
    setError(null);
    try {
      await setNewSystems({ repo_root: f.repo_root.trim(), drop_dir: f.drop_dir.trim(), reviewers: f.reviewers });
      onClose();
      await onSaved();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog" role="dialog" aria-label={t.rv_new_system_settings}>
        <h3 className="task-dialog-title">{t.rv_new_system_settings}</h3>
        <p className="ac-dialog-desc">{t.rv_new_system_settings_desc}</p>
        {!form && !error && <p className="ac-order-hint">{t.ord_loading}</p>}
        {form && (
          <fieldset className="ac-order-fields" disabled={busy}>
            <label className="task-field">
              <span className="task-field-label">{t.rv_repo_root}</span>
              <input className="task-field-input" value={form.repo_root} placeholder={t.rv_repo_root_placeholder} onChange={(e) => setForm({ ...form, repo_root: e.target.value })} />
              <span className="ac-order-hint">{t.rv_repo_root_hint}</span>
            </label>
            <label className="task-field">
              <span className="task-field-label">{t.rv_new_drop_dir}</span>
              <input className="task-field-input" value={form.drop_dir} placeholder={t.ord_drop_dir_placeholder} onChange={(e) => setForm({ ...form, drop_dir: e.target.value })} />
              <span className="ac-order-hint">{t.rv_new_drop_dir_hint}</span>
            </label>
            {form.problem && <p className="ac-bad-text">{form.problem}</p>}
            <div className="task-field">
              <span className="task-field-label">{t.ord_reviewers}</span>
              <span className="ac-order-hint">{t.rv_new_reviewers_hint}</span>
              {form.members.map((m) => (
                <label key={m.id} className="ac-order-check">
                  <input
                    type="checkbox"
                    checked={form.reviewers.includes(m.id)}
                    onChange={(e) => setForm({ ...form, reviewers: e.target.checked ? [...form.reviewers, m.id] : form.reviewers.filter((x) => x !== m.id) })}
                  />
                  {m.name}
                </label>
              ))}
            </div>
          </fieldset>
        )}
        {error && <p className="ac-bad-text" role="alert">{error}</p>}
        <div className="task-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={onClose}>
            {t.ord_close}
          </button>
          <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy || !form} onClick={() => form && void save(form)}>
            {t.ord_save}
          </button>
        </div>
      </div>
    </div>
  );
}
