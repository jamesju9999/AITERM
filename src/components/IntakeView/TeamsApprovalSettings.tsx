import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { intakeTeamsDirectory, type IntakeConfig, type IntakeTeamsApprover, type IntakeTeamsDirectory, type IntakeTeamsSeenChannel } from "../../ipc/intake";

/**
 * 頻道的顯示名稱：「團隊 / 頻道」。Teams 的訊息不帶頻道名稱，名稱是重新整理時向 Teams 讀來的；
 * 預設頻道 Teams 不給名稱（id 跟團隊一樣），顯示「一般」；讀不到名稱就用 Bot 最近在那裡收到的話與時間讓人認出來。
 */
function channelLabel(c: IntakeTeamsSeenChannel, said: string, general: string): string {
  let name = c.channel_name;
  if (!name && c.team_id && c.channel_id === c.team_id) name = general;
  if (!name) {
    const when = new Date(c.last_at * 1000).toLocaleString(undefined, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
    name = c.last_text ? `${said}「${c.last_text}」（${when}）` : `${c.channel_id.slice(0, 18)}…（${when}）`;
  }
  return [c.team_name, name].filter(Boolean).join(" / ");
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

  const hint = (text: string) => (
    <details className="intake__more">
      <summary>{t.intake_hint_more}</summary>
      <p className="intake__meta intake__hint">{text}</p>
    </details>
  );
  // 連到還沒升級的 server：清單讀不到，用一句看得懂的話說明。
  const loadErr = err && /版本太舊|too old|404/i.test(err) ? t.intake_approval_old_server : err;
  const people = (list: IntakeTeamsApprover[], onRemove: (a: string) => void, risk: boolean) => (
    <ul className="intake__senders intake__approvers">
      {list.map((a) => (
        <li key={a.address}>
          <span>{a.name}</span>
          {mode === "personal" && !reachable(a.address) && <span className="intake__warn">{t.intake_approval_unreachable}</span>}
          {risk && (
            <label className="intake__check">
              <input type="checkbox" aria-label={`${t.intake_approval_high_risk} ${a.name}`} checked={!!a.high_risk} onChange={(e) => set("teams_approvers", approvers.map((x) => (x.address === a.address ? { ...x, high_risk: e.target.checked } : x)))} />
              {t.intake_approval_high_risk}
            </label>
          )}
          <button type="button" aria-label={`${t.intake_approval_remove} ${a.name}`} onClick={() => onRemove(a.address)}>
            {t.intake_approval_remove}
          </button>
        </li>
      ))}
    </ul>
  );

  return (
    <div className="intake__group" data-testid="teams-approval">
      <p className="intake__group-title">{t.intake_approval_mode}</p>
      <label className="intake__field">
        {t.intake_approval_where}
        <select aria-label={t.intake_approval_mode} value={mode} onChange={(e) => set("teams_approval", e.target.value as "off" | "channel" | "personal")}>
          <option value="off">{t.intake_approval_off}</option>
          <option value="channel">{t.intake_approval_channel}</option>
          <option value="personal">{t.intake_approval_personal}</option>
        </select>
      </label>
      {hint(t.intake_approval_hint)}
      {mode !== "off" && (
        <>
          {loadErr && <p className="intake__meta intake__warn">{loadErr}</p>}
          {mode === "channel" && (
            <>
              <div className="intake__field">
                <span>{t.intake_approval_channel_pick}</span>
                <span className="intake__ctl">
                  <select aria-label={t.intake_approval_channel_pick} value={cfg.teams_approval_channel ?? ""} onChange={(e) => set("teams_approval_channel", e.target.value)}>
                    <option value="">{t.intake_approval_channel_none}</option>
                    {!channelKnown && <option value={cfg.teams_approval_channel}>{cfg.teams_approval_channel}</option>}
                    {(dir?.channels ?? []).map((c) => (
                      <option key={c.channel_id} value={c.channel_id}>
                        {channelLabel(c, t.intake_approval_channel_said, t.intake_approval_channel_general)}
                      </option>
                    ))}
                  </select>
                  <button type="button" onClick={load}>
                    {t.intake_approval_refresh}
                  </button>
                </span>
              </div>
              {hint(t.intake_approval_channel_hint)}
            </>
          )}
          <div className="intake__field intake__field--top">
            <span>{t.intake_approval_approvers}</span>
            <div className="intake__stack">
              {approvers.length > 0 && people(approvers, remove, true)}
              <span className="intake__ctl">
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
            </div>
          </div>
          {approvers.length === 0 && <p className="intake__meta intake__warn">{t.intake_approval_no_approvers}</p>}
          {hint(t.intake_approval_people_hint)}
          <label className="intake__check">
            <input type="checkbox" aria-label={t.intake_approval_two_person} checked={!!cfg.teams_approval_two_person} onChange={(e) => set("teams_approval_two_person", e.target.checked)} />
            {t.intake_approval_two_person}
          </label>
          {hint(t.intake_approval_high_risk_hint)}
          <label className="intake__field">
            {t.intake_approval_remind}
            <input className="intake__num" type="number" min={0} max={1440} aria-label={t.intake_approval_remind} value={cfg.teams_approval_remind_mins ?? 60} onChange={(e) => set("teams_approval_remind_mins", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          <label className="intake__field">
            {t.intake_approval_digest}
            <input className="intake__num" type="time" aria-label={t.intake_approval_digest} value={cfg.teams_approval_digest ?? ""} onChange={(e) => set("teams_approval_digest", e.target.value)} />
          </label>
          <label className="intake__field">
            {t.intake_approval_escalate}
            <input className="intake__num" type="number" min={0} max={10080} aria-label={t.intake_approval_escalate} value={cfg.teams_approval_escalate_mins ?? 0} onChange={(e) => set("teams_approval_escalate_mins", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          {(cfg.teams_approval_escalate_mins ?? 0) > 0 && (
            <div className="intake__field intake__field--top">
              <span>{t.intake_approval_escalate_to}</span>
              <div className="intake__stack">
                {escalate.length > 0 && people(escalate, (addr) => set("teams_approval_escalate_to", escalate.filter((x) => x.address !== addr)), false)}
                <span className="intake__ctl">
                  <select aria-label={t.intake_approval_escalate_add} value="" onChange={(e) => addEscalate(e.target.value)}>
                    <option value="">{t.intake_approval_add_pick}</option>
                    {(dir?.people ?? []).filter((p) => !escalate.some((a) => a.address === `teams:${p.aad}`)).map((p) => (
                      <option key={p.aad} value={p.aad}>
                        {p.name || p.aad}
                      </option>
                    ))}
                  </select>
                </span>
              </div>
            </div>
          )}
          {hint(t.intake_approval_followup_hint)}
          {dir?.delivery_error && <p className="intake__meta intake__warn">{t.intake_approval_delivery_error}{dir.delivery_error}</p>}
        </>
      )}
    </div>
  );
}
