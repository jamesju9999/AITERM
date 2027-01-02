import { useState, type ReactNode } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import type { TestOverview } from "../../ipc/testing";
import { matches } from "./search";

type Project = TestOverview["projects"][number];
type Group = "todo" | "wait" | "done";

const groupOf = (p: Project): Group => {
  // 較舊的 server 沒有「下一步」，只能從問題數與最近一輪判斷。
  if (!p.next) return p.to_fix > 0 ? "todo" : p.latest?.status === "passed" ? "done" : "wait";
  return p.next.mine ? "todo" : p.next.code === "finished" ? "done" : "wait";
};

/** 首頁的專案清單：要處理與等別人的是卡片，已完成的一個一行。 */
export function HomeList({ projects, onOpen }: { projects: Project[]; onOpen: (id: string) => void }) {
  const { t } = useLocale();
  const [find, setFind] = useState("");
  const [showDone, setShowDone] = useState(false);
  if (!projects.length) return <p className="rv-empty">{t.tc_no_projects}</p>;

  const many = projects.length > 5;
  const searching = many && !!find.trim();
  const pick = (list: Project[], g: Group) => list.filter((p) => groupOf(p) === g);
  const found = many ? projects.filter((p) => matches(find, [p.name, p.team])) : projects;
  const [todo, wait, done] = [pick(found, "todo"), pick(found, "wait"), pick(found, "done")];
  const fold = many && !searching;

  // 名稱按鈕的範圍撐滿整張卡片，點哪裡都能打開，鍵盤也只停一次。
  const title = (p: Project) => <button type="button" className="rv-title tc-card-open" onClick={() => onOpen(p.id)}>{p.name}</button>;
  const counts = (p: Project) => {
    const c = p.latest!.counts;
    const head = p.latest!.status === "testing" ? t.tc_tested(c.total - c.pending, c.total) : t.tc_passed(c.pass, c.total);
    return head + t.tc_count_rest({ ...c, pending: p.latest!.status === "testing" ? 0 : c.pending });
  };
  const due = (p: Project) => p.due > 0 && <span className="tc-badge tc-badge--warn">{t.tc_due_count(p.due)}</span>;

  const card = (p: Project) => {
    const mine = groupOf(p) === "todo";
    const r = p.latest;
    const n = p.next;
    const go = n ? t.tc_go(n.code) : t.tc_go("fix");
    // 標籤已經寫了幾個，下一步就不再寫一次。
    const text = n && (n.code === "fix" && n.n === p.to_fix ? t.tc_fix_short : t.tc_next(n.code, n.n, n.round?.no ?? 0));
    const tested = r?.status === "testing" ? r.counts.total - r.counts.pending : 0;
    return (
      <div key={p.id} className={`tc-card${mine ? " tc-card--mine" : ""}`}>
        <div className="tc-card-head">
          {title(p)}
          {p.to_fix > 0 && <span className="tc-badge tc-badge--bad">{t.tc_to_fix(p.to_fix)}</span>}
          {(p.ai_ready ?? 0) > 0 && n?.code !== "ai_ready" && <span className="tc-badge tc-badge--warn">{t.tc_ai_ready(p.ai_ready!)}</span>}
          {due(p)}
        </div>
        <div className="rv-meta">
          <span>{p.team ?? t.tc_no_team}</span>
          {r && <span>{t.tc_round(r.no)}・{r.version}・{t.tc_round_status(r.status)}</span>}
          {r && r.status !== "preparing" && <span>{counts(p)}</span>}
        </div>
        {r?.status === "testing" && (
          <div className="tc-bar" role="progressbar" aria-label={t.tc_progress} aria-valuemin={0} aria-valuemax={r.counts.total} aria-valuenow={tested}>
            <i style={{ width: `${r.counts.total ? (tested / r.counts.total) * 100 : 0}%` }} />
          </div>
        )}
        <div className="tc-card-foot">
          {text && <p data-testid="next">{mine && <b>{t.tc_ai_next}</b>}{text}</p>}
          {mine && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" aria-label={t.tc_go_to(go, p.name)} onClick={() => onOpen(p.id)}>{go}</button>}
        </div>
      </div>
    );
  };
  const line = (p: Project) => {
    const r = p.latest;
    const passed = r?.status === "passed";
    return (
      <div key={p.id} className="tc-line" data-testid={`done-${p.name}`}>
        <span className={passed ? "tc-ok" : "tc-warn"} aria-hidden="true">{passed ? "✓" : "!"}</span>
        {title(p)}
        <span>{p.team ?? t.tc_no_team}</span>
        <span>{r && `${t.tc_round(r.no)}・${r.version}`}</span>
        <span className="tc-line-end">{due(p)}{r && !passed && <b className="tc-warn">{t.tc_round_status(r.status)}</b>}{r && counts(p)}</span>
        <span aria-hidden="true">›</span>
      </div>
    );
  };
  const section = (name: string, list: Project[], body: ReactNode, head: ReactNode = name) => list.length > 0 && <section aria-label={name}><h3>{head}</h3>{body}</section>;

  return (
    <>
      <p className="tc-summary" data-testid="tc-summary">{t.tc_summary(pick(projects, "todo").length, pick(projects, "wait").length, pick(projects, "done").length)}</p>
      {many && <input type="search" className="rv-filter" placeholder={t.tc_find_project} aria-label={t.tc_find_project} value={find} onChange={(e) => setFind(e.target.value)} />}
      {found.length === 0 && <p className="rv-empty">{t.tc_no_hit}</p>}
      {section(t.tc_group_todo, todo, todo.map(card))}
      {section(t.tc_group_wait, wait, wait.map(card))}
      {section(
        t.tc_group_done,
        done,
        (!fold || showDone) && <div className="tc-lines">{done.map(line)}</div>,
        fold ? <button type="button" className="tc-fold" aria-expanded={showDone} onClick={() => setShowDone((v) => !v)}><span className="tc-caret" aria-hidden="true">{showDone ? "▾" : "▸"}</span>{t.tc_done_n(done.length)}</button> : t.tc_group_done,
      )}
    </>
  );
}
