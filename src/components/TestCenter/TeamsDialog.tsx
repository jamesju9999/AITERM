import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { addTester, createTesterLink, removeTestTeam, saveTestTeam, setTesterPerson, testerAction, type TestOverview, type Tester, type TestTeam } from "../../ipc/testing";
import { Help } from "./Help";
import { teamLacks } from "./setUp";

/** 測試帳號與測試組（管理員）。`toTeam`：直接打開還缺負責人或專案的那一組，沒有就新增一組；存完就關閉。 */
export function TeamsDialog({ view, toTeam = false, onClose, onChanged }: { view: TestOverview; toTeam?: boolean; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t, locale } = useLocale();
  const [name, setName] = useState("");
  const [team, setTeam] = useState<TestTeam | null>(() => (toTeam ? (view.teams?.[0] ?? { id: "", name: "", members: [], projects: [] }) : null));
  const [link, setLink] = useState<{ id: string; url: string; copied: boolean } | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const testers = view.testers ?? [];
  const people = view.notify?.people;
  const act = async (f: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
      await onChanged();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const when = (s: number) => new Date(s * 1000).toLocaleString(locale);
  const state = (x: Tester) => (x.disabled_at ? t.tc_disabled : x.login_at ? t.tc_logged_in(when(x.login_at), x.login_ip ?? "") : x.link_expires_at ? t.tc_link_waiting(when(x.link_expires_at)) : t.tc_never);
  const edit = team;
  const role = (id: string) => edit?.members.find((m) => m.id === id)?.role ?? "";
  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog tc-dialog" role="dialog" aria-label={t.tc_people}>
        <h3 className="task-dialog-title">{t.tc_people}</h3>
        {edit ? (
          <fieldset className="ac-order-fields" disabled={busy}>
            <label className="task-field">
              <span className="task-field-label">{t.tc_team_name}</span>
              <input className="task-field-input" value={edit.name} onChange={(e) => setTeam({ ...edit, name: e.target.value })} />
            </label>
            <div className="task-field">
              <span className="task-field-label">{t.tc_members}</span>
              {testers.filter((x) => !x.disabled_at || role(x.id)).map((x) => (
                <label key={x.id} className="tc-person">
                  <span>{x.name}</span>
                  <select className="task-field-input" style={{ width: "auto" }} aria-label={x.name} value={role(x.id)} onChange={(e) => {
                    const rest = edit.members.filter((m) => m.id !== x.id);
                    setTeam({ ...edit, members: e.target.value ? [...rest, { id: x.id, role: e.target.value as "lead" | "tester" }] : rest });
                  }}>
                    <option value="">{t.tc_not_in_team}</option>
                    <option value="lead">{t.tc_lead}</option>
                    <option value="tester">{t.tc_tester}</option>
                  </select>
                </label>
              ))}
            </div>
            <div className="task-field">
              <span className="task-field-label">{t.tc_team_projects}</span>
              <p className="ac-order-hint">{t.tc_team_projects_hint}</p>
              {view.projects.map((p) => (
                <label key={p.id} className="ac-order-check">
                  <input type="checkbox" checked={edit.projects.includes(p.id)} onChange={(e) => setTeam({ ...edit, projects: e.target.checked ? [...edit.projects, p.id] : edit.projects.filter((x) => x !== p.id) })} />
                  {p.name}
                  {p.team && !view.teams?.find((x) => x.id === edit.id)?.projects.includes(p.id) && <span className="ac-order-hint">{t.tc_moves_from(p.team)}</span>}
                </label>
              ))}
            </div>
            <div className="tc-actions">
              <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => void act(async () => { await saveTestTeam(edit); if (toTeam) onClose(); else setTeam(null); })}>{t.ord_save}</button>
              <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setTeam(null)}>{t.tc_back}</button>
            </div>
          </fieldset>
        ) : (
          <fieldset className="ac-order-fields" disabled={busy}>
            <span className="task-field-label">{t.tc_accounts}</span>
            <p className="ac-order-hint">{t.tc_accounts_hint}</p>
            {people && <p className="ac-order-hint">{t.tc_person_hint}</p>}
            <Help items={[
              testers.some((x) => !x.disabled_at) && [t.tc_make_link, t.tc_h_make_link],
              testers.some((x) => !x.disabled_at && x.last_seen) && [t.tc_logout_all, t.tc_h_logout_all],
              testers.some((x) => !x.disabled_at) && [t.tc_disable, t.tc_h_disable],
              testers.some((x) => x.disabled_at) && [t.tc_enable, t.tc_h_enable],
              [t.tc_add_team, t.tc_h_add_team],
            ]} />
            {testers.map((x) => (
              <div key={x.id} className="tc-person" data-testid={`tester-${x.name}`}>
                <div>
                  <div>{x.name}</div>
                  <div className="ac-order-hint">{state(x)}</div>
                </div>
                {people && !x.disabled_at && (
                  <label className="tc-notify-to">
                    <span className="ac-order-hint">{t.tc_person}{!people.find((p) => p.id === x.person_id)?.reachable && `（${t.tc_unreachable}）`}</span>
                    <select className="task-field-input" aria-label={t.tc_person_of(x.name)} value={x.person_id ?? ""} onChange={(e) => void act(() => setTesterPerson(x.id, e.target.value || null))}>
                      <option value="">{t.tc_person_self}</option>
                      {people.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
                    </select>
                  </label>
                )}
                {!x.disabled_at && <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void act(async () => setLink({ id: x.id, url: (await createTesterLink(x.id)).url, copied: false }))}>{t.tc_make_link}</button>}
                {!x.disabled_at && x.last_seen && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => void act(() => testerAction(x.id, "logout"))}>{t.tc_logout_all}</button>}
                <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => void act(() => testerAction(x.id, x.disabled_at ? "enable" : "disable"))}>{x.disabled_at ? t.tc_enable : t.tc_disable}</button>
                {link?.id === x.id && (
                  <div style={{ flexBasis: "100%" }}>
                    <input className="task-field-input tc-link" readOnly value={link.url} aria-label={t.tc_link_for(x.name)} onFocus={(e) => e.target.select()} />
                    <div className="tc-actions">
                      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void navigator.clipboard.writeText(link.url).then(() => setLink({ ...link, copied: true }))}>{link.copied ? t.tc_copied : t.tc_copy}</button>
                      <span className="ac-order-hint">{t.tc_link_hint}</span>
                    </div>
                  </div>
                )}
              </div>
            ))}
            <div className="tc-actions">
              <input className="task-field-input" style={{ flex: 1 }} aria-label={t.tc_new_name} placeholder={t.tc_new_name} value={name} onChange={(e) => setName(e.target.value)} />
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!name.trim()} onClick={() => void act(async () => { await addTester(name); setName(""); })}>{t.tc_add_account}</button>
            </div>
            <span className="task-field-label">{t.tc_teams}</span>
            {view.teams?.length === 0 && <p className="ac-order-hint">{t.tc_no_teams}</p>}
            {view.teams?.map((x) => (
              <div key={x.id} className="tc-person">
                <div>
                  <div>{x.name}</div>
                  <div className="ac-order-hint">{x.members.map((m) => `${testers.find((y) => y.id === m.id)?.name ?? ""}${m.role === "lead" ? `（${t.tc_lead}）` : ""}`).join("、")}{x.members.length > 0 && x.projects.length > 0 && " ｜ "}{view.projects.filter((p) => x.projects.includes(p.id)).map((p) => p.name).join("、")}</div>
                  {teamLacks(x, testers) && <div className="ac-bad-text">{t.tc_team_lacks(teamLacks(x, testers)!)}</div>}
                </div>
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setTeam(x)}>{t.tc_edit}</button>
                <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => (removing === x.id ? void act(async () => { await removeTestTeam(x.id); setRemoving(null); }) : setRemoving(x.id))}>{removing === x.id ? t.tc_remove_sure : t.tc_remove}</button>
              </div>
            ))}
            <div className="tc-actions">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={testers.length === 0} onClick={() => setTeam({ id: "", name: "", members: [], projects: [] })}>{t.tc_add_team}</button>
            </div>
          </fieldset>
        )}
        {error && <p className="ac-bad-text" role="alert">{error}</p>}
        <div className="task-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={onClose}>{t.ord_close}</button>
        </div>
      </div>
    </div>
  );
}
