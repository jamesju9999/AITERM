import { useRef, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { intakeSendersImportApply, intakeTeamsMembers, type IntakeTeamsMember, type IntakeTeamsTeam, type Level, type SenderRow } from "../../ipc/intake";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

/** 白名單匯入檔（JSON）的 base64；姓名有中文，要先轉 UTF-8。 */
function encodeRows(rows: SenderRow[]): string {
  let bin = "";
  for (const b of new TextEncoder().encode(JSON.stringify({ version: 1, senders: rows }))) bin += String.fromCharCode(b);
  return btoa(bin);
}

const selectable = (m: IntakeTeamsMember) => !m.added && !m.other_project;

/** 從 Bot 所在的 Teams 團隊勾選成員，一次加進白名單（沿用白名單匯入的合併模式）。 */
export function TeamsMemberPicker({ projectId, onAdded }: { projectId: string; onAdded: (addresses: string[]) => void }) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  const [teams, setTeams] = useState<IntakeTeamsTeam[] | null>(null);
  const [teamId, setTeamId] = useState("");
  const [query, setQuery] = useState("");
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [level, setLevel] = useState<Level>("external");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  // 關掉或重新讀取後，較早那次讀取的結果不能再蓋上來。
  const run = useRef(0);

  const close = () => {
    run.current += 1;
    setOpen(false);
  };

  const load = async () => {
    const id = ++run.current;
    setOpen(true);
    setTeams(null);
    setPicked(new Set());
    setQuery("");
    setLevel("external");
    setErr(null);
    setNotice(null);
    try {
      const v = await intakeTeamsMembers(projectId);
      if (id !== run.current) return;
      setTeams(v);
      setTeamId((v.find((x) => !x.error) ?? v[0])?.id ?? "");
    } catch (e) {
      if (id !== run.current) return;
      const m = errText(e);
      setErr(/版本太舊|too old|404/i.test(m) ? t.intake_pick_old_server : m);
    }
  };

  const team = teams?.find((x) => x.id === teamId);
  const q = query.trim().toLowerCase();
  const shown = (team?.members ?? []).filter((m) => m.name.toLowerCase().includes(q));
  // 「全選」只選目前看得到、可以加入的人；來賓要自己勾。
  const all = shown.filter((m) => selectable(m) && !m.guest);
  const allPicked = all.length > 0 && all.every((m) => picked.has(m.address));

  const toggle = (addresses: string[], on: boolean) => {
    const next = new Set(picked);
    for (const a of addresses) {
      if (on) next.add(a);
      else next.delete(a);
    }
    setPicked(next);
  };

  const add = async () => {
    const rows = (team?.members ?? []).filter((m) => picked.has(m.address)).map((m) => ({ address: m.address, level, label: m.name, skip_auth: false }));
    setBusy(true);
    setErr(null);
    try {
      const r = await intakeSendersImportApply(projectId, encodeRows(rows), "merge", level === "internal");
      setNotice(t.intake_pick_done(rows.length, r.released));
      close();
      onAdded(rows.map((r) => r.address));
    } catch (e) {
      setErr(errText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="intake__xfer" data-testid="teams-member-picker">
      <div className="intake__xfer-bar">
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void load()}>
          {t.intake_pick_open}
        </button>
        {notice && <span className="intake__ok" role="status">{notice}</span>}
      </div>
      {open && (
        <div className="intake__xfer-panel" role="dialog" aria-label={t.intake_pick_title}>
          <strong>{t.intake_pick_title}</strong>
          {err && <p className="intake__error" role="alert">{err}</p>}
          {!teams && !err && <p className="intake__meta" role="status">{t.intake_pick_loading}</p>}
          {teams?.length === 0 && <p className="intake__meta">{t.intake_pick_no_team}</p>}
          {team && (
            <>
              <div className="intake__pick-bar">
                <select
                  aria-label={t.intake_pick_team}
                  value={teamId}
                  disabled={busy}
                  onChange={(e) => {
                    setTeamId(e.target.value);
                    setPicked(new Set());
                    setQuery("");
                  }}
                >
                  {teams?.map((x) => <option key={x.id} value={x.id}>{x.name || x.id}</option>)}
                </select>
                <input type="search" aria-label={t.intake_pick_search} placeholder={t.intake_pick_search} value={query} onChange={(e) => setQuery(e.target.value)} />
              </div>
              {team.error ? (
                <p className="intake__error" role="alert">{t.intake_pick_team_error(team.error)}</p>
              ) : (
                <>
                  {team.truncated && <p className="intake__warn">{t.intake_pick_truncated(team.members.length)}</p>}
                  <label className="intake__check">
                    <input type="checkbox" checked={allPicked} disabled={busy || all.length === 0} onChange={(e) => toggle(all.map((m) => m.address), e.target.checked)} />
                    {t.intake_pick_all(all.length)}
                  </label>
                  <ul className="intake__pick-list" aria-label={t.intake_pick_members}>
                    {shown.map((m) => (
                      <li key={m.address}>
                        <label className="intake__check">
                          <input type="checkbox" checked={picked.has(m.address)} disabled={busy || !selectable(m)} onChange={(e) => toggle([m.address], e.target.checked)} />
                          <span>{m.name || m.address}</span>
                          {m.guest && <span className="intake__unknown-kind">{t.intake_pick_guest}</span>}
                          {m.added ? (
                            <span className="intake__pick-note">{t.intake_pick_added}</span>
                          ) : (
                            m.other_project && <span className="intake__pick-note intake__warn">{t.intake_pick_conflict(m.other_project)}</span>
                          )}
                        </label>
                      </li>
                    ))}
                    {shown.length === 0 && <li className="intake__meta">{t.intake_pick_none}</li>}
                  </ul>
                </>
              )}
              <label className="intake__field">
                {t.intake_sender_level}
                <select aria-label={t.intake_pick_level} value={level} disabled={busy} onChange={(e) => setLevel(e.target.value as Level)}>
                  <option value="external">{t.intake_level_external}</option>
                  <option value="internal">{t.intake_level_internal}</option>
                </select>
              </label>
              <p className="intake__meta">{level === "internal" ? t.intake_pick_internal_note : t.intake_pick_external_note}</p>
            </>
          )}
          <div className="intake__xfer-actions">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={busy || picked.size === 0} onClick={() => void add()}>
              {t.intake_pick_add(picked.size)}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={close}>
              {t.intake_xfer_cancel}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
