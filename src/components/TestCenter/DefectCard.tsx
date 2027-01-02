import { useState } from "react";

import { intakeBoardClaim } from "../../ipc/intake";
import { approveMerge } from "../../ipc/tasks";
import { RemoteMapBar } from "../TaskBoard/ProjectBoard";
import { AiSetup } from "./AiSetup";
import { ClickUpLine } from "./ClickUp";
import { WorkDirDialog } from "./WorkDirDialog";
import { useLocale } from "../../contexts/LocaleContext";
import { DEFECT_KINDS, defectNo, dispatchDefect, reportDefect, resumeDefect, saveTriage, SEVERITIES, type AiFix, type Defect, type FixReport, type FixResult, type Imported, type ProjectClickUp, type TestProject, type Triage } from "../../ipc/testing";
import { Field, FormDialog } from "./FormDialog";
import { Shot } from "./Shot";
import type { VersionHint } from "./version";

const HOLDS = ["on_hold", "deferred", "wont_fix"];
const BLANK: FixReport = { result: "fixed", reason: "", version: "", impact: "", tests: "", wait_for: "", next_check: "", target_version: "" };
const TONE: Record<string, string> = { open: "bad", fixing: "work", retest: "review", closed: "ok" };

function Rows({ rows }: { rows: [string, string | null | undefined][] }) {
  const on = rows.filter(([, v]) => v);
  return on.length === 0 ? null : <dl className="tc-dl">{on.map(([k, v]) => [<dt key={`t${k}`}>{k}</dt>, <dd key={k}>{v}</dd>])}</dl>;
}

/** 一個缺陷，以及工程師能做的事：開始處理、派給 AI、回報結果、補充分類與改法、改回待修正。不能結案。 */
export function DefectCard({ d, expanded, onToggle, ai, clickup, onClickUp, triage, ext, hint, retest, busy, project, isAdmin = false, onOpenCanvas, onStart, onReported, onChanged }: { d: Defect; expanded: boolean; onToggle: () => void; project?: string; isAdmin?: boolean; onOpenCanvas?: () => void; ai?: AiFix; clickup?: ProjectClickUp; onClickUp?: () => void; triage?: Triage; ext?: Imported; hint?: VersionHint | null; retest?: TestProject["retest"]; busy: boolean; onStart: () => void; onReported?: (result: FixResult, version: string) => void; onChanged: () => Promise<void> }) {
  const { t, locale } = useLocale();
  const [open, setOpen] = useState<"report" | "resume" | "ai" | "triage" | "claim" | "workdir" | "merge" | null>(null);
  const [tri, setTri] = useState<Triage | null>(null);
  const [fix, setFix] = useState<FixReport>(BLANK);
  /** 最近一次帶入的內容；和 `fix` 是同一個物件就表示人還沒改過。 */
  const [filled, setFilled] = useState<FixReport>(BLANK);
  /** 打開回報視窗時自動帶入的版本。 */
  const [auto, setAuto] = useState<VersionHint | null>(null);
  const [order, setOrder] = useState<{ note: string; agent: string | null }>({ note: "", agent: null });
  // 還沒選過就跟著目前可派的工程師：在視窗裡把設定補齊後會自動選到，不會停在共用看板。
  const agent = order.agent ?? ai?.agents[0]?.id ?? "";
  const [why, setWhy] = useState("");
  const set = (k: keyof FixReport) => (v: string) => setFix((f) => ({ ...f, [k]: v }));
  const workable = d.submitted && (d.status === "open" || d.status === "fixing");
  const work = workable ? ai?.work[d.id] : undefined;
  const aiBusy = work !== undefined && ["waiting", "working", "reviewing"].includes(work.state);
  const check = work?.check;
  const workText = !work ? "" : work.unclaimed ? t.tc_ai_unclaimed
    : work.state === "ready" && check?.state === "passed" ? t.tc_ai_tested(work.who, check.by_server)
    : work.state === "ready" && check?.state === "none" && work.draft?.result === "fixed" ? t.tc_ai_unchecked(work.who)
    : t.tc_ai_state(work.state, work.who);
  // AI 改好以後人要做的下一步；沒完成的由狀態文字說明，不叫人去合併。
  const nextStep = work?.state !== "ready" ? "" : !work.unmerged ? (work.merged ? t.tc_ai_merged : t.tc_ai_next_report)
    : work.merge === undefined ? t.tc_ai_unmerged : !work.merge ? t.tc_ai_merge_wait : isAdmin ? t.tc_ai_merge_next : t.tc_ai_merge_admin;
  // 沒有派給 AI 的問題，現在輪到誰。
  const at = retest?.defects.includes(d.id) ? retest.round : null;
  const turn = d.status === "retest" ? (!retest || d.auto_check ? "" : at ? t.tc_turn_round(at.no, at.status === "testing") : retest.auto ? t.tc_turn_auto : t.tc_turn_retest)
    : !workable || work || d.proposal ? "" : d.status === "fixing" ? t.tc_turn_fixing : ai ? t.tc_turn_open_ai : t.tc_turn_open;
  // 現在該按的那一個才用醒目的顏色，和上面寫的「下一步」一致；在等別人時都不突顯。
  const main = !workable || d.proposal || aiBusy ? "" : work?.unclaimed ? "claim" : work?.merge && isAdmin ? "merge"
    : work?.state === "ready" ? (work.unmerged ? "" : "report") : !ai || (d.status === "fixing" && !work) ? "report" : "ai";
  const report = () => {
    // 人已經動手寫的內容不蓋掉；版本沒改過就換成最新的建議。
    const clean = fix === filled;
    const base = clean && work?.draft ? { ...BLANK, ...work.draft } : fix;
    const next = { ...base, version: !base.version || base.version === auto?.version ? (hint?.version ?? "") : base.version };
    setFix(next);
    if (clean) setFilled(next);
    setAuto(hint ?? null);
    setOpen("report");
  };
  const send = async () => {
    if (!fix.result) throw t.tc_result_pick;
    // 版本只有「已修正」看得到，其他結果不要把帶入的版本送出去。
    const version = fix.result === "fixed" ? fix.version.trim() : "";
    await reportDefect(d.id, { ...fix, version });
    await onChanged();
    onReported?.(fix.result, version);
    setFix(BLANK);
    setFilled(BLANK);
  };
  const versionHint = auto && (auto.from === "none" ? t.tc_fix_version_tested(auto.tested) : fix.version !== auto.version ? "" : auto.from === "batch" ? t.tc_fix_version_batch : t.tc_fix_version_next(auto.tested));
  const no = defectNo(d);
  return (
    <div className={`rv-row ac-order--${TONE[d.status] ?? "muted"}${expanded ? "" : " tc-folded"}`} data-testid={`defect-${d.no}`}>
      <div className="rv-main">
        <button type="button" className="rv-title" aria-expanded={expanded} title={expanded ? t.tc_fold : t.tc_unfold} onClick={onToggle}><span className="tc-caret" aria-hidden="true">{expanded ? "▾" : "▸"}</span>{no} {d.title}</button>
        {expanded && <>
        <Rows rows={[[t.tc_steps, d.steps], [t.tc_expected, d.expected], [t.tc_actual, d.actual]]} />
        {triage && <Rows rows={[[t.tc_severity, triage.severity ? t.tc_severity_name(triage.severity) : ext?.severity], [t.tc_kind, triage.kind ? t.tc_kind_name(triage.kind) : ext?.kind], [t.tc_advice_at, triage.advice.at], [t.tc_advice_how, triage.advice.how], [t.tc_advice_note, triage.advice.note]]} />}
        {d.files.length > 0 && <div className="tc-shots">{d.files.map((f) => <Shot key={f.id} {...f} />)}</div>}
        {d.fix && <Rows rows={[[t.tc_last_fix, `${t.tc_result(d.fix.result)}：${d.fix.reason}`], [t.tc_fix_version, d.fix.version]]} />}
        {HOLDS.includes(d.status) && <Rows rows={[[t.tc_reason, d.reason], [t.tc_wait_for, d.wait_for], [t.tc_next_check, d.next_check], [t.tc_target_version, d.target_version]]} />}
        {d.proposal && <div className="tc-note">{t.tc_proposed(t.tc_result(d.proposal.result))}</div>}
        <div className="rv-meta">
          <span>{t.tc_reported(d.reported_by, new Date(d.created_at * 1000).toLocaleString(locale))}</span>
          {ext && <span>{t.tc_imp_meta(`D-${String(d.no).padStart(3, "0")}`, ext.last_version, ext.last_tested)}{ext.intermittent && `・${t.tc_intermittent}`}</span>}
          {d.auto_check && d.status !== "closed" && <span>{t.tc_auto_check}</span>}
          {d.handler && d.status === "fixing" && <span>{t.tc_handler(d.handler)}</span>}
          {!d.submitted && <span>{t.tc_not_sent}</span>}
        </div>
        </>}
        {clickup?.on && project && <ClickUpLine project={project} d={d} link={clickup.links[d.id]} expanded={expanded} onSend={onClickUp} onChanged={onChanged} />}
        {turn && <div className="tc-note"><b>{d.status === "retest" ? t.tc_next_wait : t.tc_ai_next}</b>{turn}</div>}
        {work && (
          <div className={work.state === "failed" ? "ac-bad-text" : "tc-note"}>
            {workText}{expanded && work.note && `：${work.note}`}
            {expanded && check?.note && <div>{t.tc_ai_check}：{check.note}</div>}
            {nextStep && <div><b>{t.tc_ai_next}</b>{nextStep}</div>}
          </div>
        )}
        {expanded && <div className="tc-actions">
          {work?.unclaimed && work.card && project && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => setOpen("claim")}>{t.tc_ai_claim}</button>}
          {work?.merge && isAdmin && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => setOpen("merge")}>{t.ac_merge_approve}</button>}
          {workable && ai && !aiBusy && !d.proposal && (
            <button type="button" className={`aiterm-btn aiterm-btn--${main === "ai" ? "primary" : "ghost"} aiterm-btn--sm`} onClick={() => { setOrder((o) => ({ ...o, agent: null })); setOpen("ai"); }}>{work ? t.tc_ai_again : t.tc_ai_fix}</button>
          )}
          {workable && <button type="button" className={`aiterm-btn aiterm-btn--${main === "report" ? "primary" : work?.unmerged ? "ghost" : "secondary"} aiterm-btn--sm`} onClick={report}>{t.tc_report_fix}</button>}
          {workable && d.status === "open" && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" disabled={busy} onClick={onStart}>{t.tc_start_fix}</button>}
          {triage && d.status !== "closed" && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => { setTri(triage); setOpen("triage"); }}>{t.tc_triage}</button>}
          {HOLDS.includes(d.status) && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setOpen("resume")}>{t.tc_resume}</button>}
        </div>}
      </div>
      <span className="ac-order-badge">{d.due ? `${t.tc_due}・` : ""}{t.tc_defect_status(d.status)}{d.resolution ? `・${t.tc_result(d.resolution)}` : ""}</span>
      {open === "report" && (
        <FormDialog title={`${t.tc_report_fix} ${no}`} action={t.tc_send} onClose={() => setOpen(null)} onSubmit={send}>
          {work?.draft && <p className="ac-dialog-desc">{work.draft.reason ? t.tc_ai_draft : t.tc_ai_draft_empty}{work.unmerged && ` ${t.tc_ai_unmerged}`}</p>}
          <label className="task-field">
            <span className="task-field-label">{t.tc_result_label}</span>
            <select className="task-field-input" value={fix.result} onChange={(e) => set("result")(e.target.value as FixResult)}>
              {!fix.result && <option value="">{t.tc_result_none}</option>}
              {(["fixed", "cannot_reproduce", "not_a_bug", "on_hold", "deferred", "wont_fix"] as const).map((r) => <option key={r} value={r}>{t.tc_result(r)}</option>)}
            </select>
            <span className="ac-order-hint">{!fix.result ? t.tc_result_unsure : HOLDS.includes(fix.result) ? t.tc_hold_hint : t.tc_retest_hint}</span>
          </label>
          <Field area label={t.tc_reason} hint={t.tc_reason_hint} value={fix.reason} onChange={set("reason")} />
          {fix.result === "fixed" && (
            <>
              <Field label={t.tc_fix_version} hint={versionHint ? <>{t.tc_fix_version_hint}<br />{versionHint}</> : t.tc_fix_version_hint} value={fix.version} onChange={set("version")} />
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
      {open === "ai" && ai && (
        <FormDialog title={`${t.tc_ai_fix} ${no}`} action={t.tc_ai_send} onClose={() => setOpen(null)} onSubmit={async () => { await dispatchDefect(d.id, order.note, agent || null); setOrder({ note: "", agent: null }); await onChanged(); }}>
          <p className="ac-dialog-desc">{t.tc_ai_desc}</p>
          <label className="task-field">
            <span className="task-field-label">{t.tc_ai_who}</span>
            <select className="task-field-input" value={agent} onChange={(e) => setOrder({ ...order, agent: e.target.value })}>
              {ai.agents.map((a) => <option key={a.id} value={a.id}>{t.tc_ai_agent(a.name)}</option>)}
              <option value="">{t.tc_ai_shared}</option>
            </select>
            <span className="ac-order-hint">{agent ? t.tc_ai_agent_hint : t.tc_ai_shared_hint}</span>
          </label>
          {ai.setup && project ? <AiSetup projectId={project} setup={ai.setup} isAdmin={isAdmin} onWorkDir={() => setOpen("workdir")} onOpenCanvas={onOpenCanvas} onChanged={onChanged} /> : ai.agents.length === 0 && <p className="tc-note">{ai.problem ?? (ai.server_runs ? t.tc_ai_no_agents : t.tc_ai_server_off)}</p>}
          <Field area label={t.tc_ai_note} hint={t.tc_ai_note_hint} value={order.note} onChange={(note) => setOrder({ ...order, note })} />
        </FormDialog>
      )}
      {open === "workdir" && project && <WorkDirDialog projectId={project} problem={ai?.setup?.work_dir} onClose={() => setOpen("ai")} onSaved={onChanged} />}
      {open === "merge" && work?.merge && (
        <FormDialog title={`${t.ac_merge_approve} ${no}`} action={t.ac_merge_approve} onClose={() => setOpen(null)} onSubmit={async () => { await approveMerge(work.merge!.card); await onChanged(); }}>
          <p className="ac-dialog-desc">{t.tc_ai_merge_desc}</p>
          {work.merge.also.length > 0 && <div className="tc-note">{t.tc_ai_merge_also}<ul>{work.merge.also.map((x, n) => <li key={n}>{x}</li>)}</ul></div>}
        </FormDialog>
      )}
      {open === "claim" && work?.card && project && (
        <FormDialog title={`${t.tc_ai_claim} ${no}`} action={t.tc_ai_claim_go} onClose={() => setOpen(null)} onSubmit={async () => { await intakeBoardClaim(work.card!); await onChanged(); }}>
          <p className="ac-dialog-desc">{t.tc_ai_claim_desc}</p>
          <RemoteMapBar serverProjectId={project} expanded />
        </FormDialog>
      )}
      {open === "triage" && tri && (
        <FormDialog title={`${t.tc_triage} ${no}`} action={t.ord_save} onClose={() => setOpen(null)} onSubmit={async () => { await saveTriage(d.id, tri); await onChanged(); }}>
          <p className="ac-dialog-desc">{t.tc_triage_desc}</p>
          {([["severity", t.tc_severity, SEVERITIES, t.tc_severity_name], ["kind", t.tc_kind, DEFECT_KINDS, t.tc_kind_name]] as const).map(([key, label, codes, name]) => (
            <label key={key} className="task-field">
              <span className="task-field-label">{label}</span>
              <select className="task-field-input" value={tri[key]} onChange={(e) => setTri({ ...tri, [key]: e.target.value })}>
                <option value="">{t.tc_not_set}</option>
                {codes.map((c) => <option key={c} value={c}>{name(c)}</option>)}
              </select>
            </label>
          ))}
          <Field label={t.tc_advice_at} hint={t.tc_advice_at_hint} value={tri.advice.at} onChange={(at) => setTri({ ...tri, advice: { ...tri.advice, at } })} />
          <Field area label={t.tc_advice_how} value={tri.advice.how} onChange={(how) => setTri({ ...tri, advice: { ...tri.advice, how } })} />
          <Field area label={t.tc_advice_note} hint={t.tc_advice_note_hint} value={tri.advice.note} onChange={(note) => setTri({ ...tri, advice: { ...tri.advice, note } })} />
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
