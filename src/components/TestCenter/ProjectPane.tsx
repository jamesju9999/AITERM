import { save } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { openUrl } from "../../ipc/shell";
import { defectNo, downloadTestFile, getTestProject, releaseRound, saveTestSettings, sendClickUpReport, startDefect, type Defect, type NotifyOverview, type TestProject, type TestRound, type TestSettings } from "../../ipc/testing";
import { ClickUpReportDialog, ClickUpSendDialog, ProjectClickUpDialog } from "./ClickUp";
import { DefectCard } from "./DefectCard";
import { DescMenu } from "./DescMenu";
import { Field, FormDialog } from "./FormDialog";
import { NextBar } from "./NextBar";
import { matches } from "./search";
import { HelpButton, HelpPanel } from "./Help";
import { ImportDialog } from "./ImportDialog";
import { ProjectNotifyDialog } from "./NotifyDialog";
import { RoundLine } from "./RoundLine";
import { suggestVersion } from "./version";

/** 一個專案：要修的問題在最上面，下面是歷次測試與報告。`stamp` 變了就重讀。 */
export function ProjectPane({ id, stamp, isAdmin, notify, onBack, onOpenCanvas }: { id: string; stamp: number; isAdmin: boolean; notify?: NotifyOverview; onBack: () => void; onOpenCanvas?: (projectId: string, name: string) => void }) {
  const { t, locale } = useLocale();
  const [p, setP] = useState<TestProject | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [closed, setClosed] = useState(false);
  const [release, setRelease] = useState<{ round: TestRound; reason: string; impact: string } | null>(null);
  const [settings, setSettings] = useState<TestSettings | null>(null);

  /** 最近一次回報的修正版本，同一批修正沿用。 */
  const [lastFix, setLastFix] = useState("");
  const [importing, setImporting] = useState(false);
  const [notifying, setNotifying] = useState(false);
  const [linking, setLinking] = useState(false);
  /** 要送到 ClickUp 的候選；null＝沒有打開。 */
  const [sending, setSending] = useState<Defect[] | null>(null);
  const [sendingReport, setSendingReport] = useState<TestRound | null>(null);

  const [find, setFind] = useState("");
  const [older, setOlder] = useState(false);
  /** 人手動打開或收起的問題；沒動過的照預設。 */
  const [shown, setShown] = useState<Record<string, boolean>>({});

  /** 剛回報完的確認訊息。 */
  const [said, setSaid] = useState("");

  const load = useCallback(async () => {
    try {
      setP(await getTestProject(id));
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  }, [id]);
  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect
    void load();
  }, [load, stamp]);

  const act = async (f: () => Promise<unknown>) => {
    setBusy(true);
    setSaid("");
    setError(null);
    try {
      await f();
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const report = (r: TestRound, format: string) =>
    act(async () => {
      const dest = await save({ defaultPath: `test-report-${(r.version || String(r.no)).replace(/[^\p{L}\p{N}._-]+/gu, "-")}.${format}`, filters: [{ name: format.toUpperCase(), extensions: [format] }] });
      if (dest) await downloadTestFile(`rounds/${r.id}/report?format=${format}&lang=${locale === "en" ? "en" : "zh"}`, dest);
    });

  const problems = (format: string) =>
    act(async () => {
      const day = new Date().toLocaleDateString("sv").replaceAll("-", "");
      const dest = await save({ defaultPath: `${(p?.name ?? "").replace(/[^\p{L}\p{N}._-]+/gu, "-")}_${t.tc_problem_file}_${day}.${format}`, filters: [{ name: format.toUpperCase(), extensions: [format] }] });
      if (dest) await downloadTestFile(`projects/${id}/problems?format=${format}`, dest);
    });

  // 報告選單裡和 ClickUp 有關的：打開、送出或重送。
  const clickup = (r: TestRound) => {
    const x = p?.clickup?.reports?.[r.id];
    const sendable = p?.clickup?.on && p.clickup.reports && p.can_release && r.status !== "testing";
    const retry = x?.state === "failed" || (x?.bad_files.length ?? 0) > 0;
    return [
      ...(x?.url && x.state !== "gone" ? [{ name: t.tc_cu_report_open, what: t.tc_cu_open_hint, onClick: () => void act(() => openUrl(x.url)) }] : []),
      ...(sendable && retry ? [{ name: t.tc_cu_report_retry, what: t.tc_cu_retry_hint, onClick: () => void act(() => sendClickUpReport(id, r.id)) }] : []),
      ...(sendable && (!x || x.state === "gone") ? [{ name: t.tc_cu_report_send, what: t.tc_cu_report_send_hint, onClick: () => setSendingReport(r) }] : []),
    ];
  };
  const reportTrouble = (r: TestRound) => {
    const x = p?.clickup?.reports?.[r.id];
    if (!x) return "";
    if (x.state === "failed") return t.tc_cu_report_bad(x.error ?? "");
    if (x.state === "gone") return t.tc_cu_report_gone;
    return x.bad_files.length > 0 ? t.tc_cu_report_partly(x.bad_files.join("、")) : "";
  };
  const unsent = (x: TestProject) => x.defects.filter((d) => d.status !== "closed" && d.submitted && [undefined, "gone"].includes(x.clickup?.links[d.id]?.state));
  const open = p?.defects.filter((d) => d.status !== "closed") ?? [];
  const canList = p?.triage && (Object.keys(p.imported ?? {}).length > 0 || p.rounds.some((r) => !["preparing", "testing", "cancelled"].includes(r.status)));
  const lists = [
    ...(canList ? ["zip", "html", "json"].map((f) => ({ name: t.tc_problem_as(f.toUpperCase()), what: t.tc_problem_hint(f), onClick: () => void problems(f) })) : []),
    ...(p?.imported && p.can_release ? [{ name: t.tc_imp, what: t.tc_h_imp, onClick: () => setImporting(true) }] : []),
    ...(p?.clickup?.on && p.can_release ? [{ name: t.tc_cu_send, what: t.tc_h_cu_send, onClick: () => setSending(unsent(p)) }] : []),
  ];
  const reported = (r: TestRound) => r.status !== "cancelled" && r.status !== "preparing";
  // 還沒修好的問題不算：要等修好才談得上有沒有自動測試。
  const uncovered = p?.coverage?.items.filter((i) => !i.covered && (i.required || i.refs[0].startsWith("T-"))).sort((a, b) => Number(b.required) - Number(a.required)) ?? [];
  const can = (...s: string[]) => open.some((d) => d.submitted && s.includes(d.status));
  // 「下一步」說的是哪個問題：帶人過去，按鈕在那張卡片上。
  const target = () => {
    const work = (d: (typeof open)[number]) => p?.ai?.work[d.id];
    const free = (d: (typeof open)[number]) => d.submitted && !d.proposal;
    return open.find((d) => free(d) && ({
      ai_ready: work(d)?.state === "ready", ai_claim: !!work(d)?.unclaimed, report: d.status === "fixing" && !work(d),
      fix: (d.status === "open" && !work(d)) || ["failed", "gone"].includes(work(d)?.state ?? ""),
    } as Record<string, boolean>)[p?.next?.code ?? ""]);
  };
  const goal = target();
  // 問題少就直接看完整內容；多的時候先看標題與下一步。
  const few = open.length <= 3;
  const fold = (d: (typeof open)[number], byDefault: boolean) => ({ expanded: shown[d.id] ?? byDefault, onToggle: () => setShown((s) => ({ ...s, [d.id]: !(s[d.id] ?? byDefault) })) });
  const searchable = (p?.defects.length ?? 0) > 10;
  const hit = (d: (typeof open)[number]) => !searchable || matches(find, [defectNo(d), d.title, d.reported_by, t.tc_defect_status(d.status)], [d.steps, d.actual]);
  const done = p?.defects.filter((d) => d.status === "closed" && hit(d)) ?? [];
  const showClosed = closed || (searchable && find.trim() !== "");
  const RECENT = 10;
  const go = (d: (typeof open)[number]) => {
    setFind("");
    setShown((s) => ({ ...s, [d.id]: true }));
    // 等清單與內容畫好再捲。
    setTimeout(() => document.querySelector(`[data-testid="defect-${d.no}"]`)?.scrollIntoView({ block: "center", behavior: "smooth" }), 0);
  };
  const latest = p?.rounds.find((r) => r.status !== "cancelled");
  return (
    <>
      <div className="tc-head">
        <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm tc-back" onClick={onBack}>← {t.test_center_tab}</button>
        <h2>{p?.name ?? ""}</h2>
        <span className="rv-grow" />
        <HelpButton />
        {isAdmin && p && (
          <DescMenu
            label={t.tc_project_menu}
            items={[
              { name: t.tc_project_settings, what: t.tc_h_project_settings, onClick: () => setSettings(p.settings) },
              ...(p.notify && notify ? [{ name: t.tc_project_notify, what: t.tc_h_project_notify, onClick: () => setNotifying(true) }] : []),
              ...(p.clickup ? [{ name: t.tc_cu_project, what: t.tc_h_cu_project, onClick: () => setLinking(true) }] : []),
            ]}
          />
        )}
      </div>
      {p && (
        <HelpPanel
          items={[
            can("open") && [t.tc_start_fix, t.tc_h_start_fix],
            can("open", "fixing") && [t.tc_report_fix, t.tc_h_report_fix],
            !!p.ai && can("open", "fixing") && [t.tc_ai_fix, t.tc_h_ai_fix],
            isAdmin && open.some((d) => p.ai?.work[d.id]?.merge) && [t.ac_merge_approve, t.tc_h_ai_merge],
            open.some((d) => p.ai?.work[d.id]?.unclaimed) && [t.tc_ai_claim, t.tc_h_ai_claim],
            !!p.triage && open.length > 0 && [t.tc_triage, t.tc_h_triage],
            can("on_hold", "deferred", "wont_fix") && [t.tc_resume, t.tc_h_resume],
            lists.length > 0 && [t.tc_problem_menu, t.tc_h_problem_menu],
            p.rounds.some(reported) && [t.tc_report_menu, t.tc_h_report_menu],
            p.rounds.some((r) => r.source === "external") && [t.tc_has_ai, t.tc_h_ai_open],
            p.can_release && (latest?.status === "failed" || latest?.status === "known_issues") && [t.tc_release, t.tc_h_release],
            isAdmin && [t.tc_project_menu, t.tc_h_project_menu],
          ]}
        />
      )}
      {error && <p className="ac-bad-text" role="alert">{error}</p>}
      {!p && !error && <p className="rv-empty">{t.ord_loading}</p>}
      {p && (
        <>
          <NextBar next={p.next} latest={latest}>
            {p.next?.code === "release" && latest && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => setRelease({ round: latest, reason: "", impact: "" })}>{t.tc_next_release}</button>}
            {goal && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => go(goal)}>{t.tc_next_go(defectNo(goal))}</button>}
          </NextBar>
          {p.clickup?.problem && <p className="ac-bad-text" role="alert">{p.clickup.problem}</p>}
          {said && <p className="tc-note" role="status">{said}</p>}
          <section>
            <div className="tc-head">
              <h3>{open.length > 0 ? t.tc_problems(open.length) : t.tc_problems_none}</h3>
              <span className="rv-grow" />
              {lists.length > 0 && <DescMenu label={t.tc_problem_menu} disabled={busy} items={lists} />}
            </div>
            {searchable && <input type="search" className="rv-filter" placeholder={t.tc_find_problem} aria-label={t.tc_find_problem} value={find} onChange={(e) => setFind(e.target.value)} />}
            {searchable && !open.some(hit) && done.length === 0 && <p className="rv-empty">{t.tc_no_hit}</p>}
            {open.filter(hit).map((d) => <DefectCard key={d.id} {...fold(d, few)} d={d} project={id} isAdmin={isAdmin} onOpenCanvas={onOpenCanvas && (() => onOpenCanvas(`remote:${id}`, `🌐 ${p.name}`))} hint={suggestVersion(p, d, lastFix)} retest={p.retest} onReported={(r, v) => { if (v) setLastFix(v); setSaid(`${defectNo(d)} ${["on_hold", "deferred", "wont_fix"].includes(r) ? t.tc_said_ask : p.retest?.auto ? t.tc_said_auto : t.tc_said_retest}`); }} ai={p.ai} triage={p.triage?.[d.id]} ext={p.imported?.[d.id]} clickup={p.clickup} onClickUp={p.can_release ? () => setSending([d]) : undefined} busy={busy} onStart={() => void act(() => startDefect(d.id))} onChanged={load} />)}
            {p.defects.length > open.length ? (
              <div className="tc-head">
                {open.length === 0 && <span className="rv-empty">{t.tc_no_problems}</span>}
                <button type="button" className="tc-fold" aria-expanded={showClosed} onClick={() => setClosed((v) => !v)}><span className="tc-caret" aria-hidden="true">{showClosed ? "▾" : "▸"}</span>{t.tc_closed(p.defects.length - open.length)}</button>
              </div>
            ) : open.length === 0 && <p className="rv-empty">{t.tc_no_problems}</p>}
            {showClosed && done.map((d) => <DefectCard key={d.id} {...fold(d, false)} d={d} project={id} triage={p.triage?.[d.id]} ext={p.imported?.[d.id]} clickup={p.clickup} onClickUp={p.can_release ? () => setSending([d]) : undefined} busy={busy} onStart={() => {}} onChanged={load} />)}
          </section>
          <section>
            <h3>{t.tc_rounds}</h3>
            {(p.ai_missed?.items.length ?? 0) > 0 && (
              <details className="tc-note"><summary>{t.tc_ai_missed(p.ai_missed!.items.length, p.ai_missed!.total)}</summary>{p.ai_missed!.items.map((m, n) => <div key={n}>{t.tc_round(m.no)} {m.version}：{m.title}</div>)}</details>
            )}
            {p.coverage?.based_on && uncovered.length > 0 && (
              <details className="tc-note"><summary>{t.tc_uncovered(uncovered.length, p.coverage.items.length, p.coverage.based_on.version)}</summary>
                {uncovered.map((i) => <div key={i.refs[0]}>{i.refs.join("、")} {i.title}：{i.required ? t.tc_uncovered_required : t.tc_uncovered_case}{i.ai_missed && `（${t.tc_uncovered_missed}）`}</div>)}
              </details>
            )}
            {p.rounds.length === 0 && <p className="rv-empty">{t.tc_no_rounds}</p>}
            {p.rounds.length > 0 && (
              <div className="tc-lines">
                {(older ? p.rounds : p.rounds.slice(0, RECENT)).map((r) => (
                  <RoundLine key={r.id} r={r} problem={reportTrouble(r)}>
                    {p.can_release && r === latest && (r.status === "failed" || r.status === "known_issues") && (
                      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setRelease({ round: r, reason: "", impact: "" })}>{t.tc_release}</button>
                    )}
                    {reported(r) && <DescMenu label={clickup(r).length > 0 ? t.tc_report_any : t.tc_report_menu} name={clickup(r).length > 0 ? t.tc_report_any_of(r.no) : t.tc_report_of(r.no)} disabled={busy} items={[...clickup(r), ...["pdf", "html", "json", "zip"].map((f) => ({ name: clickup(r).length > 0 ? t.tc_report_get(f.toUpperCase()) : f.toUpperCase(), what: t.tc_h_report(f), onClick: () => void report(r, f) }))]} />}
                  </RoundLine>
                ))}
              </div>
            )}
            {p.rounds.length > RECENT && !older && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setOlder(true)}>{t.tc_older(p.rounds.length - RECENT)}</button>}
          </section>
        </>
      )}
      {release && (
        <FormDialog title={`${t.tc_release} ${release.round.version}`} action={t.tc_release} onClose={() => setRelease(null)} onSubmit={async () => { await releaseRound(release.round.id, release.reason, release.impact); await load(); }}>
          <p className="ac-dialog-desc">{t.tc_release_desc}</p>
          <div className="tc-note">{open.map((d) => <div key={d.id}>{defectNo(d)} {d.title}（{t.tc_defect_status(d.status)}）</div>)}</div>
          <Field area label={t.tc_release_reason} value={release.reason} onChange={(reason) => setRelease({ ...release, reason })} />
          <Field area label={t.tc_release_impact} value={release.impact} onChange={(impact) => setRelease({ ...release, impact })} />
        </FormDialog>
      )}
      {importing && <ImportDialog id={id} onClose={() => setImporting(false)} onChanged={load} />}
      {notifying && p?.notify && notify && <ProjectNotifyDialog id={id} value={p.notify} notify={notify} onClose={() => setNotifying(false)} onChanged={load} />}
      {linking && p?.clickup && <ProjectClickUpDialog id={id} value={p.clickup} onClose={() => setLinking(false)} onSaved={async (turnedOn) => { await load(); const old = turnedOn && p.clickup?.global && p.can_release ? unsent(p) : []; if (old.length > 0) setSending(old); }} />}
      {sending && <ClickUpSendDialog id={id} defects={sending} listName={p?.clickup?.list_name ?? ""} onClose={() => setSending(null)} onChanged={load} />}
      {sendingReport && <ClickUpReportDialog id={id} round={sendingReport} listName={p?.clickup?.list_name ?? ""} onClose={() => setSendingReport(null)} onChanged={load} />}
      {settings && (
        <FormDialog title={t.tc_project_settings} action={t.ord_save} onClose={() => setSettings(null)} onSubmit={async () => { await saveTestSettings(id, settings); await load(); }}>
          <Field label={t.tc_site_url} value={settings.url} onChange={(url) => setSettings({ ...settings, url })} />
          <Field type="number" label={t.tc_days} hint={t.tc_days_hint} value={String(settings.days)} onChange={(v) => setSettings({ ...settings, days: Number(v) })} />
          {settings.samples !== undefined && <Field type="number" label={t.tc_samples} hint={t.tc_samples_hint} value={String(settings.samples)} onChange={(v) => setSettings({ ...settings, samples: Number(v) })} />}
          {settings.intro !== undefined && <Field area label={t.tc_intro} hint={t.tc_intro_hint} value={settings.intro} onChange={(intro) => setSettings({ ...settings, intro })} />}
          <Field area label={t.tc_update_note} hint={t.tc_update_note_hint} value={settings.update_note} onChange={(update_note) => setSettings({ ...settings, update_note })} />
          <Field area label={t.tc_account_note} hint={t.tc_account_note_hint} value={settings.account_note} onChange={(account_note) => setSettings({ ...settings, account_note })} />
        </FormDialog>
      )}
    </>
  );
}
