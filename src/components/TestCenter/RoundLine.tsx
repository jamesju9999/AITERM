import { useState, type ReactNode } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import type { TestRound } from "../../ipc/testing";
import { AiResults } from "./AiResults";
import { countsText, MARK } from "./roundText";

/** 一輪一行；有 AI 測試內容或原因的，點開才看得到。 */
export function RoundLine({ r, problem, children }: { r: TestRound; problem?: string; children?: ReactNode }) {
  const { t, locale } = useLocale();
  const [open, setOpen] = useState(false);
  const ai = r.source === "external";
  const name = `${t.tc_round(r.no)}・${r.version}`;
  const [mark, tone] = MARK[r.status] ?? ["–", ""];
  return (
    <div className="tc-round" data-testid={`round-${r.no}`}>
      <div className="tc-line tc-line--round">
        <span className={tone} aria-hidden="true">{mark}</span>
        <div className="tc-round-name">
          {ai || r.reason ? <button type="button" className="rv-title tc-card-open" aria-expanded={open} onClick={() => setOpen((v) => !v)}>{name}<span className="tc-caret" aria-hidden="true">{open ? "▾" : "▸"}</span></button> : <span className="rv-title">{name}</span>}
          {r.summary && <span>{r.summary}</span>}
          {ai && <span className="tc-has-ai">{t.tc_has_ai}</span>}
        </div>
        <span>{r.status !== "passed" && <b className={tone}>{t.tc_round_status(r.status)}</b>} {r.status !== "preparing" && r.status !== "cancelled" && countsText(t, r)}</span>
        <span>{new Date((r.ended_at ?? r.created_at) * 1000).toLocaleString(locale, { dateStyle: "short", timeStyle: "short" })}</span>
        <div className="tc-round-do">{children}</div>
      </div>
      {problem && <div className="tc-round-more ac-bad-text">{problem}</div>}
      {open && (
        <div className="tc-round-more">
          {r.reason && <div className="tc-note">{t.tc_reason}：{r.reason}</div>}
          {ai && <AiResults round={r.id} />}
        </div>
      )}
    </div>
  );
}
