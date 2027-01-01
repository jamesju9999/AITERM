import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { setOrchestration } from "../../ipc/tasks";
import type { AiSetupState } from "../../ipc/testing";

/** 讓 server 上的 AI 直接做要具備什麼、還缺哪些；管理員可以從這裡去設定。 */
export function AiSetup({ projectId, setup, isAdmin, onWorkDir, onOpenCanvas, onChanged }: { projectId: string; setup: AiSetupState; isAdmin: boolean; onWorkDir: () => void; onOpenCanvas?: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const turnOn = async () => {
    setBusy(true);
    setError(null);
    try {
      await setOrchestration(`remote:${projectId}`, true);
      await onChanged();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const ready = !setup.work_dir && setup.server_runs && setup.coder;
  const rows: { ok: boolean; name: string; why: string; action?: [string, () => void] }[] = [
    { ok: !setup.work_dir, name: t.tc_wd, why: setup.work_dir ?? "", action: [t.tc_setup_go, onWorkDir] },
    { ok: setup.server_runs, name: t.ac_server_run, why: setup.work_dir ? t.tc_setup_dir_first : t.tc_setup_run, action: setup.work_dir ? undefined : [t.tc_setup_on, () => void turnOn()] },
    { ok: setup.coder, name: t.ac_coder, why: t.tc_setup_coder, action: onOpenCanvas && [t.tc_setup_go, onOpenCanvas] },
    { ok: setup.tests, name: t.tc_setup_tests, why: t.tc_setup_tests_why },
  ];
  const shown = ready ? rows.filter((r) => !r.ok) : rows;
  if (shown.length === 0) return null;
  return (
    <div className="tc-note tc-setup" role="group" aria-label={t.tc_setup}>
      {!ready && <strong>{t.tc_setup}</strong>}
      {shown.map((r) => (
        <div key={r.name} className="tc-setup-row">
          <span aria-label={r.ok ? t.tc_setup_ok : t.tc_setup_missing}>{r.ok ? "✓" : "✗"}</span>
          <span><b>{r.name}</b>{!r.ok && r.why && <> {r.why}</>}</span>
          {!r.ok && isAdmin && r.action && <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={r.action[1]}>{r.action[0]}</button>}
        </div>
      ))}
      {!ready && !isAdmin && <div>{t.tc_setup_admin}</div>}
      {error && <div className="ac-bad-text" role="alert">{error}</div>}
    </div>
  );
}
