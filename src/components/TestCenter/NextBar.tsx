import type { ReactNode } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import type { TestNext, TestRound } from "../../ipc/testing";
import { countsText, MARK } from "./roundText";

/** 固定在最上面：最近一輪的結果與「下一步」。輪到我是醒目的，在等別人是灰的；較舊的 server 沒有下一步，只顯示結果。 */
export function NextBar({ next, latest, children }: { next?: TestNext; latest?: TestRound; children?: ReactNode }) {
  const { t } = useLocale();
  if (!next && !latest) return null;
  const idle = next?.code === "none" || next?.code === "finished";
  const [mark, tone] = MARK[latest?.status ?? ""] ?? ["", ""];
  return (
    <div className={`tc-next${next?.mine ? " tc-next--mine" : ""}`}>
      {latest && (
        <div className="tc-state" data-testid="state">
          <b><span className={tone} aria-hidden="true">{mark}</span> {t.tc_round(latest.no)}・{latest.version} <span className={tone}>{t.tc_round_status(latest.status)}</span></b>
          {latest.status !== "preparing" && <span>{countsText(t, latest)}</span>}
        </div>
      )}
      {next && <p role="status" data-testid="next">{!idle && <b>{next.mine ? t.tc_ai_next : t.tc_next_wait}</b>}{t.tc_next(next.code, next.n, next.round?.no ?? 0)}</p>}
      {next?.mine && children}
    </div>
  );
}
