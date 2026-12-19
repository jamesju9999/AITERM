import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { intakeTeamsDirectory, type IntakeConfig, type IntakeTeamsApprover, type IntakeTeamsDirectory, type IntakeTeamsSeenChannel } from "../../ipc/intake";

/** 頻道的顯示名稱：有名稱用名稱，否則用 Bot 最近在那裡收到的話與時間讓人認出來。 */
function channelLabel(c: IntakeTeamsSeenChannel, said: string): string {
  const named = [c.team_name, c.channel_name].filter(Boolean).join(" / ");
  if (named) return named;
  const when = new Date(c.last_at * 1000).toLocaleString(undefined, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
  return c.last_text ? `${said}「${c.last_text}」（${when}）` : `${c.channel_id.slice(0, 18)}…（${when}）`;
}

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
  const escalate = cfg.teams_approval_escalate_to ?? [];
  const addEscalate = (aad: string) => {
    const p = dir?.people.find((x) => x.aad === aad);
    if (!p || escalate.some((a) => a.address === `teams:${p.aad}`)) return;
    set("teams_approval_escalate_to", [...escalate, { address: `teams:${p.aad}`, name: p.name || p.aad, high_risk: false }]);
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
                      {channelLabel(c, t.intake_approval_channel_said)}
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
                  <label>
                    <input type="checkbox" aria-label={`${t.intake_approval_high_risk} ${a.name}`} checked={!!a.high_risk} onChange={(e) => set("teams_approvers", approvers.map((x) => (x.address === a.address ? { ...x, high_risk: e.target.checked } : x)))} />
                    {t.intake_approval_high_risk}
                  </label>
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
          <label className="intake__field">
            <input type="checkbox" aria-label={t.intake_approval_two_person} checked={!!cfg.teams_approval_two_person} onChange={(e) => set("teams_approval_two_person", e.target.checked)} />
            {t.intake_approval_two_person}
          </label>
          <p className="intake__meta intake__hint">{t.intake_approval_high_risk_hint}</p>
          <label className="intake__field">
            {t.intake_approval_remind}
            <input type="number" min={0} max={1440} aria-label={t.intake_approval_remind} value={cfg.teams_approval_remind_mins ?? 60} onChange={(e) => set("teams_approval_remind_mins", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          <label className="intake__field">
            {t.intake_approval_digest}
            <input type="time" aria-label={t.intake_approval_digest} value={cfg.teams_approval_digest ?? ""} onChange={(e) => set("teams_approval_digest", e.target.value)} />
          </label>
          <label className="intake__field">
            {t.intake_approval_escalate}
            <input type="number" min={0} max={10080} aria-label={t.intake_approval_escalate} value={cfg.teams_approval_escalate_mins ?? 0} onChange={(e) => set("teams_approval_escalate_mins", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          {(cfg.teams_approval_escalate_mins ?? 0) > 0 && (
            <div className="intake__field">
              <span>{t.intake_approval_escalate_to}</span>
              <ul className="intake__list">
                {escalate.map((a) => (
                  <li key={a.address}>
                    {a.name}
                    {!reachable(a.address) && <span className="intake__meta intake__warn"> {t.intake_approval_unreachable}</span>}
                    <button type="button" aria-label={`${t.intake_approval_remove} ${a.name}`} onClick={() => set("teams_approval_escalate_to", escalate.filter((x) => x.address !== a.address))}>
                      {t.intake_approval_remove}
                    </button>
                  </li>
                ))}
              </ul>
              <select aria-label={t.intake_approval_escalate_add} value="" onChange={(e) => addEscalate(e.target.value)}>
                <option value="">{t.intake_approval_add_pick}</option>
                {(dir?.people ?? []).filter((p) => !escalate.some((a) => a.address === `teams:${p.aad}`)).map((p) => (
                  <option key={p.aad} value={p.aad}>
                    {p.name || p.aad}
                  </option>
                ))}
              </select>
            </div>
          )}
          <p className="intake__meta intake__hint">{t.intake_approval_followup_hint}</p>
          {dir?.delivery_error && <p className="intake__meta intake__warn">{t.intake_approval_delivery_error}{dir.delivery_error}</p>}
        </>
      )}
    </div>
  );
}
