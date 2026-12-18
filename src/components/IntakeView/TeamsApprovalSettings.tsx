import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { intakeTeamsDirectory, type IntakeConfig, type IntakeTeamsApprover, type IntakeTeamsDirectory } from "../../ipc/intake";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * 專案的 Teams 核准卡片設定：送到哪裡（審核頻道／核准人私訊）與核准人名單。
 * 頻道與人員只能從 Bot 見過的清單選（核准時要比對 Teams 帳號，不能手打）。
 */
export function TeamsApprovalSettings({ projectId, cfg, set }: { projectId: string; cfg: IntakeConfig; set: <K extends keyof IntakeConfig>(k: K, v: IntakeConfig[K]) => void }) {
  const { t } = useLocale();
  const [dir, setDir] = useState<IntakeTeamsDirectory | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [pick, setPick] = useState("");
  const mode = cfg.teams_approval ?? "off";
  const approvers = cfg.teams_approvers ?? [];

  const load = useCallback(() => {
    intakeTeamsDirectory(projectId).then(
      (d) => {
        setDir(d);
        setErr(null);
      },
      (e) => setErr(errText(e)),
    );
  }, [projectId]);

  useEffect(() => {
    if (mode !== "off") load();
  }, [mode, load]);

  const reachable = (address: string) => {
    const p = dir?.people.find((x) => `teams:${x.aad}` === address);
    return !!p && (!!p.personal_conv || !!p.user_id);
  };
  const add = () => {
    const p = dir?.people.find((x) => x.aad === pick);
    if (!p || approvers.some((a) => a.address === `teams:${p.aad}`)) return;
    const next: IntakeTeamsApprover[] = [...approvers, { address: `teams:${p.aad}`, name: p.name || p.aad, high_risk: false }];
    set("teams_approvers", next);
    setPick("");
  };
  const remove = (address: string) => set("teams_approvers", approvers.filter((a) => a.address !== address));
  const candidates = (dir?.people ?? []).filter((p) => !approvers.some((a) => a.address === `teams:${p.aad}`));
  const channelKnown = !cfg.teams_approval_channel || dir?.channels.some((c) => c.channel_id === cfg.teams_approval_channel);

  return (
    <div className="intake__group" data-testid="teams-approval">
      <label className="intake__field">
        {t.intake_approval_mode}
        <select aria-label={t.intake_approval_mode} value={mode} onChange={(e) => set("teams_approval", e.target.value as "off" | "channel" | "personal")}>
          <option value="off">{t.intake_approval_off}</option>
          <option value="channel">{t.intake_approval_channel}</option>
          <option value="personal">{t.intake_approval_personal}</option>
        </select>
      </label>
      <p className="intake__meta intake__hint">{t.intake_approval_hint}</p>
      {mode !== "off" && (
        <>
          {err && <p className="intake__meta intake__warn">{err}</p>}
          {mode === "channel" && (
            <>
              <label className="intake__field">
                {t.intake_approval_channel_pick}
                <select aria-label={t.intake_approval_channel_pick} value={cfg.teams_approval_channel ?? ""} onChange={(e) => set("teams_approval_channel", e.target.value)}>
                  <option value="">{t.intake_approval_channel_none}</option>
                  {!channelKnown && <option value={cfg.teams_approval_channel}>{cfg.teams_approval_channel}</option>}
                  {(dir?.channels ?? []).map((c) => (
                    <option key={c.channel_id} value={c.channel_id}>
                      {[c.team_name, c.channel_name].filter(Boolean).join(" / ") || c.channel_id}
                    </option>
                  ))}
                </select>
                <button type="button" onClick={load}>
                  {t.intake_approval_refresh}
                </button>
              </label>
              <p className="intake__meta intake__hint">{t.intake_approval_channel_hint}</p>
            </>
          )}
          <div className="intake__field">
            <span>{t.intake_approval_approvers}</span>
            {approvers.length === 0 && <p className="intake__meta intake__warn">{t.intake_approval_no_approvers}</p>}
            <ul className="intake__list">
              {approvers.map((a) => (
                <li key={a.address}>
                  {a.name}
                  {mode === "personal" && !reachable(a.address) && <span className="intake__meta intake__warn"> {t.intake_approval_unreachable}</span>}
                  <button type="button" aria-label={`${t.intake_approval_remove} ${a.name}`} onClick={() => remove(a.address)}>
                    {t.intake_approval_remove}
                  </button>
                </li>
              ))}
            </ul>
            <span>
              <select aria-label={t.intake_approval_add} value={pick} onChange={(e) => setPick(e.target.value)}>
                <option value="">{t.intake_approval_add_pick}</option>
                {candidates.map((p) => (
                  <option key={p.aad} value={p.aad}>
                    {p.name || p.aad}
                  </option>
                ))}
              </select>
              <button type="button" disabled={!pick} onClick={add}>
                {t.intake_approval_add}
              </button>
              {mode !== "channel" && (
                <button type="button" onClick={load}>
                  {t.intake_approval_refresh}
                </button>
              )}
            </span>
            <p className="intake__meta intake__hint">{t.intake_approval_people_hint}</p>
          </div>
          {dir?.delivery_error && <p className="intake__meta intake__warn">{t.intake_approval_delivery_error}{dir.delivery_error}</p>}
        </>
      )}
    </div>
  );
}
