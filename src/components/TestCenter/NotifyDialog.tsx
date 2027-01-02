import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { saveProjectNotify, saveTestNotify, TEST_CHANNELS, TEST_EVENTS, type NotifyConfig, type NotifyOverview, type ProjectNotify } from "../../ipc/testing";
import { Field, FormDialog } from "./FormDialog";

const toggle = (list: string[], x: string, on: boolean) => (on ? [...list.filter((y) => y !== x), x] : list.filter((y) => y !== x));

function Check({ label, hint, checked, onChange }: { label: string; hint?: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <label className="ac-order-check">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      {label}
      {hint && <span className="ac-order-hint">{hint}</span>}
    </label>
  );
}

/** 測試中心要不要通知、可以用哪些管道，以及最近的通知有沒有送到（管理員）。 */
export function NotifyDialog({ notify, onClose, onChanged }: { notify: NotifyOverview; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t, locale } = useLocale();
  const [c, setC] = useState<NotifyConfig>(notify.config);
  const line = c.channels.includes("line");
  return (
    <FormDialog title={t.tc_notify} action={t.ord_save} onClose={onClose} onSubmit={async () => { await saveTestNotify(c); await onChanged(); }}>
      <p className="ac-dialog-desc">{t.tc_notify_desc}</p>
      {notify.config.enabled && notify.ready === false && <p className="tc-note">{t.tc_notify_no_way}</p>}
      <Check label={t.tc_notify_on} checked={c.enabled} onChange={(enabled) => setC({ ...c, enabled })} />
      <div className="task-field">
        <span className="task-field-label">{t.tc_notify_channels}</span>
        {TEST_CHANNELS.map((x) => <Check key={x} label={t.tc_channel(x)} hint={x === "line" ? t.tc_notify_line : undefined} checked={c.channels.includes(x)} onChange={(on) => setC({ ...c, channels: toggle(c.channels, x, on) })} />)}
      </div>
      {line && <Field type="number" label={t.tc_notify_cap} hint={t.tc_notify_cap_hint} value={String(c.line_monthly_cap)} onChange={(v) => setC({ ...c, line_monthly_cap: Number(v) })} />}
      <div className="task-field">
        <span className="task-field-label">{t.tc_notify_recent}</span>
        {notify.recent.length === 0 && <p className="ac-order-hint">{t.tc_notify_recent_empty}</p>}
        {notify.recent.length > 0 && (
          <div className="tc-recent">
            {notify.recent.map((r, n) => (
              <div key={n} className="tc-person">
                <div>
                  <div>{r.to}：{r.text.split("\n")[0]}</div>
                  <div className="ac-order-hint">{new Date(r.at * 1000).toLocaleString(locale)}・{t.tc_event(r.event)}{r.channel && `・${t.tc_channel(r.channel)}`}</div>
                  {r.error && <div className="ac-bad-text">{r.error}</div>}
                </div>
                <span className="ac-order-badge">{t.tc_notify_status(r.status)}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </FormDialog>
  );
}

/** 一個專案的通知：送到哪些群組、通知哪些工程師、哪些事要通知。 */
export function ProjectNotifyDialog({ id, value, notify, onClose, onChanged }: { id: string; value: ProjectNotify; notify: NotifyOverview; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [p, setP] = useState(value);
  // 已經刪掉的群組與人員存不進去，打開時就拿掉。
  const save = async () => {
    await saveProjectNotify(id, { ...p, groups: p.groups.filter((g) => notify.groups.some((x) => x.alias === g)), engineers: p.engineers.filter((e) => notify.people.some((x) => x.id === e)) });
    await onChanged();
  };
  return (
    <FormDialog title={t.tc_project_notify} action={t.ord_save} onClose={onClose} onSubmit={save}>
      {!notify.config.enabled && <p className="tc-note">{t.tc_notify_is_off}</p>}
      <div className="task-field">
        <span className="task-field-label">{t.tc_notify_events}</span>
        {TEST_EVENTS.map((e) => <Check key={e} label={t.tc_event(e)} hint={t.tc_event_who(e)} checked={!p.off.includes(e)} onChange={(on) => setP({ ...p, off: toggle(p.off, e, !on) })} />)}
      </div>
      <div className="task-field">
        <span className="task-field-label">{t.tc_notify_groups}</span>
        <span className="ac-order-hint">{notify.groups.length ? t.tc_notify_groups_hint : t.tc_notify_no_groups}</span>
        {notify.groups.map((g) => <Check key={g.alias} label={g.label || g.alias} hint={t.tc_channel(g.channel) + (notify.config.channels.includes(g.channel) ? "" : `・${t.tc_notify_closed}`)} checked={p.groups.includes(g.alias)} onChange={(on) => setP({ ...p, groups: toggle(p.groups, g.alias, on) })} />)}
      </div>
      <div className="task-field">
        <span className="task-field-label">{t.tc_notify_engineers}</span>
        <span className="ac-order-hint">{notify.people.length ? t.tc_notify_engineers_hint : t.tc_notify_no_people}</span>
        {notify.people.map((x) => <Check key={x.id} label={x.name} hint={x.reachable ? undefined : t.tc_unreachable} checked={p.engineers.includes(x.id)} onChange={(on) => setP({ ...p, engineers: toggle(p.engineers, x.id, on) })} />)}
      </div>
    </FormDialog>
  );
}
