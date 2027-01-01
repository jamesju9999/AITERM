import { useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { getTestShot, reportDefect, resumeDefect, type Defect, type FixReport, type FixResult } from "../../ipc/testing";
import { Field, FormDialog } from "./FormDialog";

const HOLDS = ["on_hold", "deferred", "wont_fix"];
const TONE: Record<string, string> = { open: "bad", fixing: "work", retest: "review", closed: "ok" };

function Shot({ id, name }: { id: string; name: string }) {
  const [src, setSrc] = useState<string | null>(null);
  const [full, setFull] = useState(false);
  useEffect(() => {
    let alive = true;
    getTestShot(id).then((s) => alive && setSrc(s)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [id]);
  if (!src) return <span className="ac-order-hint">{name}</span>;
  return (
    <>
      <img src={src} alt={name} onClick={() => setFull(true)} />
      {full && <button type="button" className="tc-full" aria-label={name} onClick={() => setFull(false)}><img src={src} alt={name} /></button>}
    </>
  );
}

function Rows({ rows }: { rows: [string, string | null | undefined][] }) {
  const on = rows.filter(([, v]) => v);
  return on.length === 0 ? null : <dl className="tc-dl">{on.map(([k, v]) => [<dt key={`t${k}`}>{k}</dt>, <dd key={k}>{v}</dd>])}</dl>;
}

/** 一個缺陷，以及工程師能做的事：開始處理、回報結果、改回待修正。不能結案。 */
export function DefectCard({ d, busy, onStart, onChanged }: { d: Defect; busy: boolean; onStart: () => void; onChanged: () => Promise<void> }) {
  const { t, locale } = useLocale();
  const [open, setOpen] = useState<"report" | "resume" | null>(null);
  const [fix, setFix] = useState<FixReport>({ result: "fixed", reason: "", version: "", impact: "", tests: "", wait_for: "", next_check: "", target_version: "" });
  const [why, setWhy] = useState("");
  const set = (k: keyof FixReport) => (v: string) => setFix((f) => ({ ...f, [k]: v }));
  const workable = d.submitted && (d.status === "open" || d.status === "fixing");
  const no = `D-${String(d.no).padStart(3, "0")}`;
  return (
    <div className={`rv-row ac-order--${TONE[d.status] ?? "muted"}`} data-testid={`defect-${d.no}`}>
      <div className="rv-main">
        <div className="rv-title">{no} {d.title}</div>
        <Rows rows={[[t.tc_steps, d.steps], [t.tc_expected, d.expected], [t.tc_actual, d.actual]]} />
        {d.files.length > 0 && <div className="tc-shots">{d.files.map((f) => <Shot key={f.id} {...f} />)}</div>}
        {d.fix && <Rows rows={[[t.tc_last_fix, `${t.tc_result(d.fix.result)}：${d.fix.reason}`], [t.tc_fix_version, d.fix.version]]} />}
        {HOLDS.includes(d.status) && <Rows rows={[[t.tc_reason, d.reason], [t.tc_wait_for, d.wait_for], [t.tc_next_check, d.next_check], [t.tc_target_version, d.target_version]]} />}
        {d.proposal && <div className="tc-note">{t.tc_proposed(t.tc_result(d.proposal.result))}</div>}
        <div className="rv-meta">
          <span>{t.tc_reported(d.reported_by, new Date(d.created_at * 1000).toLocaleString(locale))}</span>
          {d.handler && d.status === "fixing" && <span>{t.tc_handler(d.handler)}</span>}
          {!d.submitted && <span>{t.tc_not_sent}</span>}
        </div>
        <div className="tc-actions">
          {workable && d.status === "open" && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" disabled={busy} onClick={onStart}>{t.tc_start_fix}</button>}
          {workable && <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setOpen("report")}>{t.tc_report_fix}</button>}
          {HOLDS.includes(d.status) && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setOpen("resume")}>{t.tc_resume}</button>}
        </div>
      </div>
      <span className="ac-order-badge">{d.due ? `${t.tc_due}・` : ""}{t.tc_defect_status(d.status)}{d.resolution ? `・${t.tc_result(d.resolution)}` : ""}</span>
      {open === "report" && (
        <FormDialog title={`${t.tc_report_fix} ${no}`} action={t.tc_send} onClose={() => setOpen(null)} onSubmit={async () => { await reportDefect(d.id, fix); await onChanged(); }}>
          <label className="task-field">
            <span className="task-field-label">{t.tc_result_label}</span>
            <select className="task-field-input" value={fix.result} onChange={(e) => set("result")(e.target.value as FixResult)}>
              {(["fixed", "cannot_reproduce", "not_a_bug", "on_hold", "deferred", "wont_fix"] as const).map((r) => <option key={r} value={r}>{t.tc_result(r)}</option>)}
            </select>
            <span className="ac-order-hint">{HOLDS.includes(fix.result) ? t.tc_hold_hint : t.tc_retest_hint}</span>
          </label>
          <Field area label={t.tc_reason} hint={t.tc_reason_hint} value={fix.reason} onChange={set("reason")} />
          {fix.result === "fixed" && (
            <>
              <Field label={t.tc_fix_version} hint={t.tc_fix_version_hint} value={fix.version} onChange={set("version")} />
              <Field area label={t.tc_impact} hint={t.tc_impact_hint} value={fix.impact} onChange={set("impact")} />
              <Field area label={t.tc_tests} hint={t.tc_tests_hint} value={fix.tests} onChange={set("tests")} />
            </>
          )}
          {fix.result === "on_hold" && (
            <>
              <Field label={t.tc_wait_for} value={fix.wait_for} onChange={set("wait_for")} />
              <Field type="date" label={t.tc_next_check} value={fix.next_check} onChange={set("next_check")} />
            </>
          )}
          {fix.result === "deferred" && <Field label={t.tc_target_version} value={fix.target_version} onChange={set("target_version")} />}
        </FormDialog>
      )}
      {open === "resume" && (
        <FormDialog title={`${t.tc_resume} ${no}`} action={t.tc_resume} onClose={() => setOpen(null)} onSubmit={async () => { await resumeDefect(d.id, why); await onChanged(); }}>
          <Field area label={t.tc_resume_why} value={why} onChange={setWhy} />
        </FormDialog>
      )}
    </div>
  );
}
