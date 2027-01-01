import { useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { getTestAi, type TestAi, type TestAiCheck } from "../../ipc/testing";
import { Shot } from "./Shot";

/** 一輪的 AI 測試內容，含給工程師看的文字證據。要先看的（沒通過的）排前面。 */
export function AiResults({ round }: { round: string }) {
  const { t } = useLocale();
  const [v, setV] = useState<TestAi | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let on = true;
    getTestAi(round).then((x) => on && setV(x)).catch((e) => on && setError(String(e)));
    return () => {
      on = false;
    };
  }, [round]);
  if (error) return <p className="ac-bad-text" role="alert">{error}</p>;
  if (!v) return <p className="rv-empty">{t.ord_loading}</p>;
  const r = v.report;
  const order = { fail: 0, unsure: 1, skipped: 2, pass: 3 };
  return (
    <div className="tc-note">
      <dl className="tc-dl">
        <dt>{t.tc_ai_from}</dt><dd>{[v.system, v.external_ref].filter(Boolean).join("　")}</dd>
        <dt>{t.tc_ai_confirmed}</dt><dd>{r.confirmed_by || t.tc_ai_unconfirmed}</dd>
        {r.suites.map((s, n) => [<dt key={`t${n}`}>{s.name || t.tc_ai_suite}</dt>, <dd key={`d${n}`}>{t.tc_ai_suite_n(s)}{s.failures.map((f, i) => <div key={i} className="ac-bad-text">{f.name}：{f.message}</div>)}</dd>])}
        {r.untested.map((u, n) => [<dt key={`u${n}`}>{t.tc_ai_untested}</dt>, <dd key={`v${n}`}>{u.title}：{u.reason}</dd>])}
      </dl>
      {[...r.checks].sort((a, b) => order[a.status] - order[b.status]).map((c) => <Check key={c.id} c={c} files={v.files.filter((f) => c.shots.includes(f.name))} />)}
    </div>
  );
}

/** 展開才讀截圖：一輪最多有兩百張。 */
function Check({ c, files }: { c: TestAiCheck; files: { id: string; name: string }[] }) {
  const { t } = useLocale();
  const [open, setOpen] = useState(c.status === "fail");
  return (
    <details open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>{t.tc_ai_status(c.status)}：{c.title}</summary>
      {open && (
        <>
          <dl className="tc-dl">
            <dt>{t.tc_steps}</dt><dd>{c.steps}</dd>
            <dt>{t.tc_expected}</dt><dd>{c.expected}</dd>
            {c.actual && <><dt>{t.tc_actual}</dt><dd>{c.actual}</dd></>}
            {c.reason && <><dt>{t.tc_reason}</dt><dd>{c.reason}</dd></>}
            {(c.covers?.length ?? 0) > 0 && <><dt>{t.tc_ai_covers}</dt><dd>{c.covers!.join("、")}</dd></>}
            {c.evidence && <><dt>{t.tc_ai_evidence}</dt><dd>{c.evidence}</dd></>}
          </dl>
          {files.length > 0 && <div className="tc-shots">{files.map((f) => <Shot key={f.id} {...f} />)}</div>}
        </>
      )}
    </details>
  );
}
