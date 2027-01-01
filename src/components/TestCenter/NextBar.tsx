import type { ReactNode } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import type { TestNext } from "../../ipc/testing";

/** 固定在最上面的「下一步」：輪到我是醒目的，在等別人是灰的。 */
export function NextBar({ next, children }: { next: TestNext; children?: ReactNode }) {
  const { t } = useLocale();
  const idle = next.code === "none" || next.code === "finished";
  return (
    <div className={`tc-next${next.mine ? " tc-next--mine" : ""}`} role="status" data-testid="next">
      <p>{!idle && <b>{next.mine ? t.tc_ai_next : t.tc_next_wait}</b>}{t.tc_next(next.code, next.n, next.round?.no ?? 0)}</p>
      {next.mine && children}
    </div>
  );
}
