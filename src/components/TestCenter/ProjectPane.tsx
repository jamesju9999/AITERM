import { save } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { defectNo, downloadTestFile, getTestProject, releaseRound, saveTestSettings, startDefect, type NotifyOverview, type TestProject, type TestRound, type TestSettings } from "../../ipc/testing";
import { AiResults } from "./AiResults";
import { DefectCard } from "./DefectCard";
import { Field, FormDialog } from "./FormDialog";
import { NextBar } from "./NextBar";
import { matches } from "./search";
import { Help } from "./Help";
import { ImportDialog } from "./ImportDialog";
import { ProjectNotifyDialog } from "./NotifyDialog";
import { suggestVersion } from "./version";

const TONE: Record<string, string> = { preparing: "muted", testing: "work", passed: "ok", failed: "bad", known_issues: "review", released: "bad", cancelled: "muted" };

/** 一個專案：要修的問題在最上面，下面是歷次測試與報告。`stamp` 變了就重讀。 */
export function ProjectPane({ id, stamp, isAdmin, notify, onBack, onOpenCanvas }: { id: string; stamp: number; isAdmin: boolean; notify?: NotifyOverview; onBack: () => void; onOpenCanvas?: (projectId: string, name: string) => void }) {
  const { t, locale } = useLocale();
  const [p, setP] = useState<TestProject | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [closed, setClosed] = useState(false);
  const [release, setRelease] = useState<{ round: TestRound; reason: string; impact: string } | null>(null);
  const [ai, setAi] = useState<string | null>(null);
  const [settings, setSettings] = useState<TestSettings | null>(null);

  /** 最近一次回報的修正版本，同一批修正沿用。 */
  const [lastFix, setLastFix] = useState("");
  const [importing, setImporting] = useState(false);
  const [notifying, setNotifying] = useState(false);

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

  const open = p?.defects.filter((d) => d.status !== "closed") ?? [];
  const canList = p?.triage && (Object.keys(p.imported ?? {}).length > 0 || p.rounds.some((r) => !["preparing", "testing", "cancelled"].includes(r.status)));
  const importer = p?.imported && p.can_release && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" disabled={busy} onClick={() => setImporting(true)}>{t.tc_imp}</button>;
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
        <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={onBack}>← {t.tc_back}</button>
        <h2>{p?.name ?? ""}</h2>
        <span className="rv-grow" />
        {isAdmin && p?.notify && notify && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setNotifying(true)}>{t.tc_project_notify}</button>}
        {isAdmin && p && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setSettings(p.settings)}>{t.tc_project_settings}</button>}
      </div>
      {isAdmin && p && <Help items={[p.notify && notify && [t.tc_project_notify, t.tc_h_project_notify], [t.tc_project_settings, t.tc_h_project_settings]]} />}
      {error && <p className="ac-bad-text" role="alert">{error}</p>}
      {!p && !error && <p className="rv-empty">{t.ord_loading}</p>}
      {p && (
        <>
          {p.next && (
            <NextBar next={p.next}>
              {p.next.code === "release" && latest && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => setRelease({ round: latest, reason: "", impact: "" })}>{t.tc_next_release}</button>}
              {goal && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => go(goal)}>{t.tc_next_go(defectNo(goal))}</button>}
            </NextBar>
          )}
          {said && <p className="tc-note" role="status">{said}</p>}
          <section>
            <h3>{t.tc_problems(open.length)}</h3>
            {canList && (
              <div className="tc-actions">
                <span className="ac-order-hint">{t.tc_problem_list}</span>
                {["zip", "html", "json"].map((f) => <button key={f} type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" disabled={busy} title={t.tc_problem_hint(f)} aria-label={t.tc_problem_as(f.toUpperCase())} onClick={() => void problems(f)}>{f.toUpperCase()}</button>)}
                {importer}
              </div>
            )}
            {!canList && importer && <div className="tc-actions">{importer}</div>}
            <Help items={[
              ...(canList ? ["zip", "html", "json"].map((f) => [f.toUpperCase(), t.tc_problem_hint(f)] as const) : []),
              !!importer && [t.tc_imp, t.tc_h_imp],
              can("open") && [t.tc_start_fix, t.tc_h_start_fix],
              can("open", "fixing") && [t.tc_report_fix, t.tc_h_report_fix],
              !!p.ai && can("open", "fixing") && [t.tc_ai_fix, t.tc_h_ai_fix],
              isAdmin && open.some((d) => p.ai?.work[d.id]?.merge) && [t.ac_merge_approve, t.tc_h_ai_merge],
              open.some((d) => p.ai?.work[d.id]?.unclaimed) && [t.tc_ai_claim, t.tc_h_ai_claim],
              !!p.triage && open.length > 0 && [t.tc_triage, t.tc_h_triage],
              can("on_hold", "deferred", "wont_fix") && [t.tc_resume, t.tc_h_resume],
            ]} />
            {open.length === 0 && <p className="rv-empty">{t.tc_no_problems}</p>}
            {searchable && <input type="search" className="rv-filter" placeholder={t.tc_find_problem} aria-label={t.tc_find_problem} value={find} onChange={(e) => setFind(e.target.value)} />}
            {searchable && !open.some(hit) && done.length === 0 && <p className="rv-empty">{t.tc_no_hit}</p>}
            {open.filter(hit).map((d) => <DefectCard key={d.id} {...fold(d, few)} d={d} project={id} isAdmin={isAdmin} onOpenCanvas={onOpenCanvas && (() => onOpenCanvas(`remote:${id}`, `🌐 ${p.name}`))} hint={suggestVersion(p, d, lastFix)} retest={p.retest} onReported={(r, v) => { if (v) setLastFix(v); setSaid(`${defectNo(d)} ${["on_hold", "deferred", "wont_fix"].includes(r) ? t.tc_said_ask : p.retest?.auto ? t.tc_said_auto : t.tc_said_retest}`); }} ai={p.ai} triage={p.triage?.[d.id]} ext={p.imported?.[d.id]} busy={busy} onStart={() => void act(() => startDefect(d.id))} onChanged={load} />)}
            {p.defects.length > open.length && (
              <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" aria-expanded={showClosed} onClick={() => setClosed((v) => !v)}>{t.tc_closed(p.defects.length - open.length)}</button>
            )}
            {showClosed && done.map((d) => <DefectCard key={d.id} {...fold(d, false)} d={d} triage={p.triage?.[d.id]} ext={p.imported?.[d.id]} busy={busy} onStart={() => {}} onChanged={load} />)}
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
            <Help items={[
              ...(p.rounds.some((r) => r.status !== "cancelled" && r.status !== "preparing") ? ["pdf", "html", "json", "zip"].map((f) => [f.toUpperCase(), t.tc_h_report(f)] as const) : []),
              p.rounds.some((r) => r.source === "external") && [t.tc_ai_open, t.tc_h_ai_open],
              p.can_release && (latest?.status === "failed" || latest?.status === "known_issues") && [t.tc_release, t.tc_h_release],
            ]} />
            {p.rounds.length === 0 && <p className="rv-empty">{t.tc_no_rounds}</p>}
            {(older ? p.rounds : p.rounds.slice(0, RECENT)).map((r) => (
              <div key={r.id} className={`rv-row ac-order--${TONE[r.status]}`} data-testid={`round-${r.no}`}>
                <div className="rv-main">
                  <div className="rv-title">{t.tc_round(r.no)} {r.version}</div>
                  {r.summary && <div>{r.summary}</div>}
                  {r.reason && <div className="tc-note">{t.tc_reason}：{r.reason}</div>}
                  <div className="rv-meta"><span>{t.tc_counts(r.counts)}</span><span>{new Date((r.ended_at ?? r.created_at) * 1000).toLocaleString(locale)}</span></div>
                  {r.source === "external" && (
                    <div className="tc-actions"><button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" aria-expanded={ai === r.id} onClick={() => setAi(ai === r.id ? null : r.id)}>{t.tc_ai_open}</button></div>
                  )}
                  {ai === r.id && <AiResults round={r.id} />}
                  {r.status !== "cancelled" && r.status !== "preparing" && (
                    <div className="tc-actions">
                      {["pdf", "html", "json", "zip"].map((f) => <button key={f} type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" disabled={busy} aria-label={t.tc_report_as(f.toUpperCase())} onClick={() => void report(r, f)}>{f.toUpperCase()}</button>)}
                      {p.can_release && r === latest && (r.status === "failed" || r.status === "known_issues") && (
                        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setRelease({ round: r, reason: "", impact: "" })}>{t.tc_release}</button>
                      )}
                    </div>
                  )}
                </div>
                <span className="ac-order-badge">{t.tc_round_status(r.status)}</span>
              </div>
            ))}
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
