import { useState } from "react";

import { useLocale } from "../../../contexts/LocaleContext";
import { setOrderSettings, type OrderNotify, type OrderSettings } from "../../../ipc/orders";

const NOTICES: (keyof OrderNotify)[] = ["stuck", "refused", "done", "created"];

/** 工單設定：啟用、同時進行數、規格要不要人審、誰能審核。只有管理員能改，其他人唯讀。 */
export function OrderSettingsDialog({ projectId, settings, onClose, onSaved }: { projectId: string; settings: OrderSettings; onClose: () => void; onSaved: () => Promise<void> }) {
  const { t } = useLocale();
  const [enabled, setEnabled] = useState(settings.enabled);
  const [max, setMax] = useState(String(settings.max_active));
  const [specGate, setSpecGate] = useState(settings.spec_gate);
  // 已被移除的成員不再列出，存檔時也一併拿掉（server 會拒絕不存在的審核人）。
  const [reviewers, setReviewers] = useState(settings.reviewers.filter((r) => settings.members.some((m) => m.id === r)));
  const [dropDir, setDropDir] = useState(settings.drop_dir);
  const [notify, setNotify] = useState(settings.notify);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { missing, warnings } = settings.readiness;
  const readOnly = !settings.is_admin;
  const count = Number(max);
  const validCount = Number.isInteger(count) && count >= 1 && count <= 8;
  const text = t.ord_ready;

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await setOrderSettings(projectId, { enabled, max_active: count, spec_gate: specGate, reviewers, drop_dir: dropDir.trim(), ...(notify && { notify }) });
      onClose();
      await onSaved();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog" role="dialog" aria-label={t.ord_settings_title}>
        <h3 className="task-dialog-title">{t.ord_settings_title}</h3>
        <p className="ac-dialog-desc">{t.ord_settings_desc}</p>
        {missing.length > 0 && (
          <div className="ac-order-note ac-order-note--bad" data-testid="order-missing">
            <b>{t.ord_missing}</b>
            <ul>{missing.map((m) => <li key={m}>{text(m)}</li>)}</ul>
          </div>
        )}
        {warnings.length > 0 && (
          <div className="ac-order-note">
            <b>{t.ord_warnings}</b>
            <ul>{warnings.map((m) => <li key={m}>{text(m)}</li>)}</ul>
          </div>
        )}
        <fieldset className="ac-order-fields" disabled={readOnly || busy}>
          <label className="ac-order-check">
            <input type="checkbox" checked={enabled} disabled={!settings.enabled && missing.length > 0} onChange={(e) => setEnabled(e.target.checked)} />
            {t.ord_enable}
          </label>
          <label className="ac-order-check">
            <input type="checkbox" checked={specGate} onChange={(e) => setSpecGate(e.target.checked)} />
            {t.ord_spec_gate}
          </label>
          <span className="ac-order-hint">{t.ord_merge_gate_always}</span>
          <label className="ac-order-check">
            {t.ord_max_active}
            <input className="task-field-input ac-order-number" type="number" min={1} max={8} value={max} onChange={(e) => setMax(e.target.value)} />
          </label>
          <span className="ac-order-hint">{t.ord_max_active_hint}</span>
          <label className="task-field">
            <span className="task-field-label">{t.ord_drop_dir}</span>
            <input className="task-field-input" value={dropDir} placeholder={t.ord_drop_dir_placeholder} onChange={(e) => setDropDir(e.target.value)} />
            <span className="ac-order-hint">{t.ord_drop_dir_hint}</span>
          </label>
          {settings.drop_problem && <p className="ac-bad-text" data-testid="order-drop-problem">{settings.drop_problem}</p>}
          <div className="task-field">
            <span className="task-field-label">{t.ord_reviewers}</span>
            <span className="ac-order-hint">{t.ord_reviewers_hint}</span>
            {settings.members.map((m) => (
              <label key={m.id} className="ac-order-check">
                <input
                  type="checkbox"
                  checked={reviewers.includes(m.id)}
                  onChange={(e) => setReviewers((cur) => (e.target.checked ? [...cur, m.id] : cur.filter((x) => x !== m.id)))}
                />
                {m.name}
              </label>
            ))}
          </div>
          {notify && (
            <div className="task-field">
              <span className="task-field-label">{t.ord_notify}</span>
              <span className="ac-order-hint">{t.ord_notify_hint}</span>
              {NOTICES.map((k) => (
                <label key={k} className="ac-order-check">
                  <input type="checkbox" checked={notify[k]} onChange={(e) => setNotify({ ...notify, [k]: e.target.checked })} />
                  {t.ord_notify_kind(k)}
                </label>
              ))}
            </div>
          )}
        </fieldset>
        {readOnly && <p className="ac-order-hint">{t.ord_admin_only}</p>}
        {error && <p className="ac-bad-text">{error}</p>}
        <div className="task-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={onClose}>
            {t.ord_close}
          </button>
          {!readOnly && (
            <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy || !validCount} onClick={() => void save()}>
              {t.ord_save}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
