import { useLocale } from "../../contexts/LocaleContext";
import type { TestOverview } from "../../ipc/testing";
import { teamLacks } from "./setUp";

/** 給管理員的「開始使用」：從沒設定過到測試負責人可以開始，還差哪一步。只有輪到的那一步有按鈕。 */
export function StartSteps({ view, onWeb, onProject, onPeople, onTeam }: { view: TestOverview; onWeb: () => void; onProject: () => void; onPeople: () => void; onTeam: () => void }) {
  const { t } = useLocale();
  const testers = view.testers?.filter((x) => !x.disabled_at) ?? [];
  const team = view.teams?.[0];
  const lacks = team && teamLacks(team, testers);
  const led = view.teams?.some((g) => !teamLacks(g, testers));
  // 測試人員先登入不算：要負責人進來才能開始。
  const leadIn = view.teams?.some((g) => !teamLacks(g, testers.filter((x) => x.login_at)));
  const steps: { ok: boolean; name: string; how: string; action?: [string, () => void] }[] = [
    { ok: view.web.running, name: t.tc_s_web, how: t.tc_s_web_how, action: [t.tc_setup_go, onWeb] },
    { ok: view.projects.length > 0, name: t.tc_s_project, how: t.tc_s_project_how, action: [t.intake_srv_project_add, onProject] },
    { ok: testers.length > 0, name: t.tc_s_account, how: t.tc_s_account_how, action: [t.tc_add_account, onPeople] },
    { ok: !!led, name: t.tc_s_team, how: team && lacks ? t.tc_team_lacks(lacks, team.name) : t.tc_s_team_how, action: [t.tc_setup_go, onTeam] },
    { ok: !!leadIn, name: t.tc_s_link, how: t.tc_s_link_how, action: [t.tc_make_link, onPeople] },
    { ok: view.projects.some((p) => p.latest), name: t.tc_s_round, how: t.tc_s_round_how },
  ];
  const now = steps.findIndex((s) => !s.ok);
  return (
    <section className="tc-start" aria-label={t.tc_start_title}>
      <h3>{t.tc_start_title}</h3>
      <ol>
        {steps.map((s, n) => (
          <li key={s.name} className={s.ok ? "tc-start-ok" : n === now ? "tc-start-now" : ""} aria-current={n === now ? "step" : undefined}>
            <span aria-label={s.ok ? t.tc_setup_ok : t.tc_setup_missing}>{s.ok ? "✓" : n + 1}</span>
            <div><b>{s.name}</b>{n === now && <p>{s.how}</p>}</div>
            {n === now && s.action && <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={s.action[1]}>{s.action[0]}</button>}
          </li>
        ))}
      </ol>
    </section>
  );
}
