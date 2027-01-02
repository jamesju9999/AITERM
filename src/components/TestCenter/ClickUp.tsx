import { useEffect, useRef, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { openUrl } from "../../ipc/shell";
import { CLICKUP_MEANS, CLICKUP_STAGES, defectNo, previewClickUp, previewClickUpReport, readClickUpList, removeClickUp, saveClickUp, saveProjectClickUp, sendClickUp, sendClickUpReport, skipClickUp, type ClickUpConfig, type ClickUpItem, type ClickUpLink, type ClickUpList, type ClickUpOverview, type Defect, type ProjectClickUp, type TestRound } from "../../ipc/testing";
import { Field, FormDialog } from "./FormDialog";

function Check({ label, hint, checked, onChange }: { label: string; hint?: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <label className="ac-order-check">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      {label}
      {hint && <span className="ac-order-hint">{hint}</span>}
    </label>
  );
}

/** ClickUp 的 token 與總開關（管理員）。token 存在 server，這裡只看得到是誰的。 */
export function ClickUpDialog({ value, onClose, onChanged }: { value: ClickUpOverview; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [enabled, setEnabled] = useState(value.enabled || !value.token);
  const [token, setToken] = useState("");
  const [removing, setRemoving] = useState(false);
  if (removing) {
    return (
      <FormDialog key="remove" title={t.tc_cu_remove} action={t.tc_cu_remove} onClose={onClose} onSubmit={async () => { await removeClickUp(); await onChanged(); }}>
        <p className="ac-dialog-desc">{t.tc_cu_remove_desc}</p>
      </FormDialog>
    );
  }
  return (
    <FormDialog title={t.tc_cu} action={t.ord_save} onClose={onClose} onSubmit={async () => { await saveClickUp(enabled, token); await onChanged(); }}>
      <p className="ac-dialog-desc">{t.tc_cu_desc}</p>
      <p className="tc-note">{t.tc_cu_cloud}</p>
      {value.problem && <p className="ac-bad-text">{value.problem}</p>}
      <Check label={t.tc_cu_on} checked={enabled} onChange={setEnabled} />
      <Field type="password" label={t.tc_cu_token} hint={value.token ? t.tc_cu_token_kept(value.user) : t.tc_cu_token_hint} value={token} onChange={setToken} />
      {value.token && <p className="ac-order-hint">{t.tc_cu_counts(value.waiting, value.failed)}</p>}
      {value.token && <div><button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setRemoving(true)}>{t.tc_cu_remove}</button></div>}
    </FormDialog>
  );
}

const EMPTY: ClickUpConfig = { enabled: true, list_id: "", list_name: "", auto: true, brief: false, advice: false, statuses: {}, pull: true, receive: {}, report: false };

/** 一個專案送到哪個 List、狀態怎麼對應、送多少內容（管理員）。 */
export function ProjectClickUpDialog({ id, value, onClose, onSaved }: { id: string; value: ProjectClickUp; onClose: () => void; onSaved: (turnedOn: boolean) => Promise<void> }) {
  const { t } = useLocale();
  const [c, setC] = useState<ClickUpConfig>(value.config ? { ...value.config, enabled: true } : EMPTY);
  const [on, setOn] = useState(value.config?.enabled ?? true);
  const [input, setInput] = useState(value.config?.list_id ?? "");
  const [list, setList] = useState<ClickUpList | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const read = async () => {
    setBusy(true);
    setError("");
    try {
      const l = await readClickUpList(id, input);
      const names = l.statuses.map((s) => s.name);
      // 已經選過而且還在的照舊，其他的填建議值。同一個 List 才沿用。
      const keep = (k: string) => (l.id === c.list_id && names.includes(c.statuses[k] ?? "") ? c.statuses[k] : l.suggest[k] ?? "");
      // 「不處理」也是一種選擇：這個 List 選過就整組沿用，只補新的狀態。
      const before = l.id === c.list_id && Object.keys(c.receive).length > 0 ? c.receive : null;
      const receive = before ?? l.suggest_receive ?? {};
      setC({ ...c, list_id: l.id, list_name: l.name, statuses: Object.fromEntries(CLICKUP_STAGES.map((k) => [k, keep(k)])), receive });
      setList(l);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const save = async () => {
    if (on && (!c.list_id || (input.trim() !== c.list_id && !list))) throw t.tc_cu_read_first;
    await saveProjectClickUp(id, { ...c, enabled: on });
    await onSaved(on && !value.config?.enabled);
  };
  // 還沒重新讀取：用存過的，照流程排；改成「不處理」也留在畫面上。
  const saved = value.config?.receive ?? {};
  const savedNames = [...new Set([...CLICKUP_STAGES.map((k) => value.config?.statuses[k]?.toLowerCase() ?? ""), ...Object.keys(saved).sort()])].filter((n) => n in saved);
  const receives = (status: string, means: string) => {
    const { [status]: _, ...rest } = c.receive;
    setC({ ...c, receive: means ? { ...rest, [status]: means } : rest });
  };
  const edit = (v: string) => {
    setInput(v);
    setList(null);
  };
  const options = list ? list.statuses.map((s) => s.name) : [...new Set(Object.values(c.statuses).filter(Boolean))];
  return (
    <FormDialog title={t.tc_cu_project} action={t.ord_save} onClose={onClose} onSubmit={save}>
      {!value.global && <p className="tc-note">{t.tc_cu_global_off}</p>}
      <p className="ac-dialog-desc">{t.tc_cu_project_desc}</p>
      <Check label={t.tc_cu_project_on} checked={on} onChange={setOn} />
      {on && (
        <>
          <Field label={t.tc_cu_list} hint={t.tc_cu_list_hint} value={input} onChange={edit} />
          <div className="tc-actions">
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || !input.trim()} onClick={() => void read()}>{busy ? t.tc_cu_reading : t.tc_cu_read}</button>
            {c.list_name && (list || input === c.list_id) && <span>{t.tc_cu_list_is(c.list_name)}</span>}
          </div>
          {error && <p className="ac-bad-text" role="alert">{error}</p>}
          {options.length > 0 && (
            <div className="task-field">
              <span className="task-field-label">{t.tc_cu_map}</span>
              <span className="ac-order-hint">{list ? t.tc_cu_map_hint : t.tc_cu_map_reread}</span>
              {CLICKUP_STAGES.map((k) => (
                <label key={k} className="tc-cu-map">
                  <span>{t.tc_cu_stage(k)}</span>
                  <select className="task-field-input" value={c.statuses[k] ?? ""} onChange={(e) => setC({ ...c, statuses: { ...c.statuses, [k]: e.target.value } })}>
                    <option value="">{k === "hold" ? t.tc_cu_hold_none : t.tc_cu_pick}</option>
                    {options.map((n) => <option key={n} value={n}>{n}</option>)}
                  </select>
                </label>
              ))}
            </div>
          )}
          <Check label={t.tc_cu_pull} hint={t.tc_cu_pull_hint} checked={c.pull} onChange={(pull) => setC({ ...c, pull })} />
          {c.pull && (
            <div className="task-field">
              <span className="task-field-label">{t.tc_cu_receive}</span>
              <span className="ac-order-hint">{list ? t.tc_cu_receive_hint : t.tc_cu_map_reread}</span>
              {(list ? list.statuses.map((s) => s.name) : savedNames).map((n) => (
                <label key={n} className="tc-cu-map">
                  <span>{n}</span>
                  <select className="task-field-input" aria-label={t.tc_cu_receive_of(n)} value={c.receive[n.toLowerCase()] ?? ""} onChange={(e) => receives(n.toLowerCase(), e.target.value)}>
                    <option value="">{t.tc_cu_mean("")}</option>
                    {CLICKUP_MEANS.map((k) => <option key={k} value={k}>{t.tc_cu_mean(k)}</option>)}
                  </select>
                </label>
              ))}
              {value.checked_at && <span className="ac-order-hint">{t.tc_cu_checked(new Date(value.checked_at * 1000).toLocaleString())}</span>}
            </div>
          )}
          <Check label={t.tc_cu_auto} hint={t.tc_cu_auto_hint} checked={c.auto} onChange={(auto) => setC({ ...c, auto })} />
          <Check label={t.tc_cu_report} hint={c.brief ? t.tc_cu_report_brief : t.tc_cu_report_hint} checked={c.report ?? false} onChange={(report) => setC({ ...c, report })} />
          <Check label={t.tc_cu_brief} hint={t.tc_cu_brief_hint} checked={c.brief} onChange={(brief) => setC({ ...c, brief })} />
          {!c.brief && <Check label={t.tc_cu_advice} hint={t.tc_cu_advice_hint} checked={c.advice} onChange={(advice) => setC({ ...c, advice })} />}
        </>
      )}
    </FormDialog>
  );
}

/** 挑要送的問題，看過內容才送出。 */
export function ClickUpSendDialog({ id, defects, listName, onClose, onChanged }: { id: string; defects: Defect[]; listName: string; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const single = defects.length === 1;
  const [ids, setIds] = useState<string[]>(single ? [defects[0].id] : []);
  const [items, setItems] = useState<ClickUpItem[] | null>(null);
  /** 第一步成功後表單會要求關閉；這時是換到第二步，不是真的要關。 */
  const moving = useRef(false);
  const look = async () => {
    if (ids.length === 0) throw t.tc_cu_none_picked;
    const next = await previewClickUp(id, ids);
    moving.current = true;
    setItems(next);
  };
  if (items) {
    return (
      <FormDialog key="send" title={t.tc_cu_send} action={t.tc_cu_send_n(items.length)} onClose={onClose} onSubmit={async () => { await sendClickUp(id, ids); await onChanged(); }}>
        <p className="ac-dialog-desc">{t.tc_cu_preview_desc(listName)}</p>
        {items.map((i) => (
          <details key={i.id} className="tc-note" open={items.length === 1}>
            <summary>{i.name}{i.shots > 0 && `（${t.tc_cu_shots(i.shots)}）`}</summary>
            <div className="tc-cu-body">{i.description}</div>
          </details>
        ))}
      </FormDialog>
    );
  }
  const all = ids.length === defects.length;
  return (
    <FormDialog key="pick" title={t.tc_cu_send} action={t.tc_cu_look} onClose={() => { if (!moving.current) onClose(); }} onSubmit={look}>
      <p className="ac-dialog-desc">{defects.length === 0 ? t.tc_cu_all_sent : t.tc_cu_pick_desc}</p>
      {defects.length > 1 && <Check label={t.tc_cu_all(defects.length)} checked={all} onChange={(v) => setIds(v ? defects.map((d) => d.id) : [])} />}
      {defects.map((d) => <Check key={d.id} label={`${defectNo(d)} ${d.title}`} checked={ids.includes(d.id)} onChange={(v) => setIds((x) => (v ? [...x, d.id] : x.filter((y) => y !== d.id)))} />)}
    </FormDialog>
  );
}

/** 送一輪的測試報告：看過內容才送出。 */
export function ClickUpReportDialog({ id, round, listName, onClose, onChanged }: { id: string; round: TestRound; listName: string; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [v, setV] = useState<{ name: string; description: string; files: string[] } | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let on = true;
    previewClickUpReport(id, round.id).then((x) => { if (on) setV(x); }, (e) => { if (on) setError(String(e)); });
    return () => { on = false; };
  }, [id, round.id]);
  return (
    <FormDialog title={t.tc_cu_report_send} action={t.tc_cu_report_send} onClose={onClose} onSubmit={async () => { if (!v) throw error || t.ord_loading; await sendClickUpReport(id, round.id); await onChanged(); }}>
      <p className="ac-dialog-desc">{t.tc_cu_preview_desc(listName)}</p>
      {error && <p className="ac-bad-text" role="alert">{error}</p>}
      {!v && !error && <p className="rv-empty">{t.ord_loading}</p>}
      {v && <div className="tc-note"><b>{v.name}</b><div className="tc-cu-body">{v.description}</div></div>}
      {v && v.files.length > 0 && <p className="tc-note">{t.tc_cu_report_files(v.files.join("、"))}</p>}
    </FormDialog>
  );
}

/** 問題卡片上的一行：送到哪裡、失敗了怎麼辦。`onSend` 有值才表示這個人可以送。 */
export function ClickUpLine({ project, d, link, expanded, onSend, onChanged }: { project: string; d: Defect; link?: ClickUpLink; expanded: boolean; onSend?: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const state = link?.state ?? "none";
  const note = link?.reminder;
  const bad = state === "failed" || state === "gone" || (link?.bad_files.length ?? 0) > 0;
  const closed = d.status === "closed";
  // 收起來時只提醒有問題的。
  if ((!expanded && !bad && !note) || !d.submitted || (closed && (state === "none" || state === "off"))) return null;
  const act = async (f: () => Promise<unknown>) => {
    setBusy(true);
    setError("");
    try {
      await f();
      await onChanged();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const button = (label: string, hint: string, onClick: () => void) => <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" title={hint} disabled={busy} onClick={onClick}>{label}</button>;
  return (
    <div className={bad ? "ac-bad-text tc-cu" : "tc-note tc-cu"}>
      <span>{t.tc_cu_state(state === "linked" && link?.error ? "retrying" : state)}{link?.error && `：${link.error}`}{(link?.bad_files.length ?? 0) > 0 && ` ${t.tc_cu_bad_files(link!.bad_files.join("、"))}`}</span>
      {note && <b>{t.tc_cu_reminder(note.code, note.status)}</b>}
      {link?.url && button(t.tc_cu_open, t.tc_cu_open_hint, () => void act(() => openUrl(link.url)))}
      {onSend && bad && state !== "gone" && button(t.tc_cu_retry, t.tc_cu_retry_hint, () => void act(() => sendClickUp(project, [d.id])))}
      {onSend && !closed && ["none", "off", "gone"].includes(state) && button(state === "gone" ? t.tc_cu_again : t.tc_cu_send, t.tc_cu_send_hint, onSend)}
      {onSend && !closed && state !== "off" && button(link?.url ? t.tc_cu_stop : t.tc_cu_skip, t.tc_cu_skip_hint, () => void act(() => skipClickUp(d.id)))}
      {error && <span className="ac-bad-text" role="alert">{error}</span>}
    </div>
  );
}
