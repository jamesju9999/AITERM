import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useLocale } from "../../contexts/LocaleContext";
import type { Notebook } from "../../ipc/knowledgeBase";
import {
  teamsGetConfig, teamsSaveConfig, teamsStatus, teamsLogin, teamsLogout,
  teamsListTeams, teamsListChannels, teamsSync, TEAMS_SYNC_EVENT,
  type TeamsConfig, type TeamsChannelSel, type NamedItem, type TeamsSyncEvent,
} from "../../ipc/teams";

interface Props {
  notebook: Notebook;
  onClose: () => void;
  /** 匯出完成後接著做既有的筆記本索引同步（與側欄「同步」同一條路）。 */
  onSyncNotebook: (id: string) => Promise<void> | void;
}

const EMPTY: TeamsConfig = {
  client_id: "", tenant_id: "", notebook_id: null, include_attachments: false, since_months: null, channels: [],
};

export function TeamsSyncDialog({ notebook, onClose, onSyncNotebook }: Props) {
  const { t } = useLocale();
  const mounted = useRef(true);
  const [cfg, setCfg] = useState<TeamsConfig>(EMPTY);
  const [loggedIn, setLoggedIn] = useState(false);
  const [teams, setTeams] = useState<NamedItem[]>([]);
  const [teamId, setTeamId] = useState("");
  const [channels, setChannels] = useState<NamedItem[]>([]);
  const [full, setFull] = useState(false);
  const [busy, setBusy] = useState(false);
  const [channelsLoading, setChannelsLoading] = useState(false);
  const latestTeam = useRef("");
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  useEffect(() => {
    void (async () => {
      const [c, s] = await Promise.all([teamsGetConfig(), teamsStatus()]);
      if (!mounted.current) return;
      setCfg(c);
      setLoggedIn(s);
    })();
  }, []);

  // 後端逐頻道回報進度。unlisten 要在卸載時呼叫，否則同一事件會被處理兩次。
  useEffect(() => {
    let un: (() => void) | undefined;
    let cancelled = false;
    void listen<TeamsSyncEvent>(TEAMS_SYNC_EVENT, (e) => {
      if (!mounted.current) return;
      const p = e.payload;
      if (p.kind === "progress") {
        setMessage(t.teams_syncing(p.index, p.total, p.channel_name));
      } else if (p.kind === "threads") {
        setMessage(t.teams_threads_progress(p.index, p.total, p.channel_name, p.done, p.seen));
      }
    }).then((fn) => { if (cancelled) fn(); else un = fn; });
    return () => { cancelled = true; un?.(); };
  }, [t]);

  const run = useCallback(async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try { await fn(); } catch (e) { if (mounted.current) setError(typeof e === "string" ? e : String((e as Error)?.message ?? e)); }
    finally { if (mounted.current) setBusy(false); }
  }, []);

  const save = (next: TeamsConfig) => teamsSaveConfig(next);

  const onSaveIds = () => run(async () => { await save(cfg); setMessage(null); });

  const onLogin = () => run(async () => {
    if (!cfg.client_id.trim() || !cfg.tenant_id.trim()) throw t.teams_need_ids;
    await save(cfg);
    await teamsLogin();
    if (mounted.current) setLoggedIn(true);
  });

  const onLogout = () => run(async () => { await teamsLogout(); if (mounted.current) setLoggedIn(false); });

  const onLoadTeams = () => run(async () => { const list = await teamsListTeams(); if (mounted.current) setTeams(list); });

  const onPickTeam = (id: string) => {
    latestTeam.current = id;
    setTeamId(id);
    setChannels([]);
    if (!id) { setChannelsLoading(false); return; }
    setChannelsLoading(true);
    setError(null);
    void (async () => {
      try {
        const list = await teamsListChannels(id);
        if (mounted.current && latestTeam.current === id) setChannels(list);
      } catch (e) {
        if (mounted.current && latestTeam.current === id) {
          setError(typeof e === "string" ? e : String((e as Error)?.message ?? e));
        }
      } finally {
        if (mounted.current && latestTeam.current === id) setChannelsLoading(false);
      }
    })();
  };

  const isSelected = (channelId: string) => cfg.channels.some((c) => c.channel_id === channelId);

  const toggleChannel = (ch: NamedItem) => {
    const team = teams.find((x) => x.id === teamId);
    if (!team) return;
    setCfg((prev) => {
      const exists = prev.channels.some((c) => c.channel_id === ch.id);
      const sel: TeamsChannelSel = { team_id: team.id, team_name: team.name, channel_id: ch.id, channel_name: ch.name };
      return { ...prev, channels: exists ? prev.channels.filter((c) => c.channel_id !== ch.id) : [...prev.channels, sel] };
    });
  };

  const onSync = () => run(async () => {
    if (cfg.channels.length === 0) throw t.teams_no_channels;
    const next = { ...cfg, notebook_id: notebook.id };
    await save(next);
    setCfg(next);
    const sum = await teamsSync(full);
    if (!mounted.current) return;
    const lines = [t.teams_done(sum.threads_written, sum.threads_unchanged, sum.channels_failed)];
    if (sum.files_permission_missing) lines.push(t.teams_files_permission_missing);
    lines.push(...sum.errors);
    setMessage([t.teams_indexing, ...lines].join("\n"));
    try {
      await onSyncNotebook(notebook.id);
    } catch (e) {
      lines.push(t.teams_index_failed(typeof e === "string" ? e : String((e as Error)?.message ?? e)));
    }
    if (!mounted.current) return;
    setMessage(lines.join("\n"));
  });

  return (
    <div className="kb-dialog-overlay" role="dialog" aria-label={t.teams_dialog_title}>
      <div className="kb-dialog kb-teams-dialog">
        <h3 className="kb-dialog__title">{t.teams_dialog_title} — {notebook.name}</h3>
        <p className="kb-teams-intro">{t.teams_intro}</p>

        <section className="kb-teams-section">
          <h4 className="kb-teams-section__title">{t.teams_section_account}</h4>
          <label className="kb-dialog__field">
            <span>{t.teams_client_id}</span>
            <input value={cfg.client_id} onChange={(e) => setCfg({ ...cfg, client_id: e.target.value })} />
          </label>
          <label className="kb-dialog__field">
            <span>{t.teams_tenant_id}</span>
            <input value={cfg.tenant_id} onChange={(e) => setCfg({ ...cfg, tenant_id: e.target.value })} />
          </label>
          <div className="kb-teams-row">
            <span className={`kb-teams-status${loggedIn ? " kb-teams-status--on" : ""}`}>
              <span className="kb-teams-status__dot" aria-hidden="true" />
              {loggedIn ? t.teams_logged_in : t.teams_not_logged_in}
            </span>
            <span className="kb-teams-row__spacer" />
            <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={onSaveIds} disabled={busy}>{t.teams_save}</button>
            {loggedIn
              ? <button className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={onLogout} disabled={busy}>{t.teams_logout}</button>
              : <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={onLogin} disabled={busy}>{t.teams_login}</button>}
          </div>
        </section>

        {loggedIn && (
          <>
            <section className="kb-teams-section">
              <h4 className="kb-teams-section__title">{t.teams_channels}</h4>
              <div className="kb-teams-row">
                <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={onLoadTeams} disabled={busy}>{t.teams_load_teams}</button>
                {teams.length > 0 && (
                  <label className="kb-dialog__field kb-teams-row__grow">
                    <select value={teamId} onChange={(e) => onPickTeam(e.target.value)} disabled={busy} aria-label={t.teams_pick_team}>
                      <option value="">{t.teams_pick_team}</option>
                      {teams.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
                    </select>
                  </label>
                )}
              </div>
              {channels.length > 0 && (
                <div className="kb-teams-list" role="group" aria-label={t.teams_channels}>
                  {channels.map((ch) => (
                    <label key={ch.id} className={`kb-teams-list__item${isSelected(ch.id) ? " kb-teams-list__item--on" : ""}`}>
                      <input type="checkbox" checked={isSelected(ch.id)} onChange={() => toggleChannel(ch)} />
                      <span className="kb-teams-list__name">{ch.name}</span>
                    </label>
                  ))}
                </div>
              )}
              {cfg.channels.length > 0 && (
                <>
                  <div className="kb-teams-hint">{t.teams_selected_count(cfg.channels.length)}</div>
                  <div className="kb-teams-chips">
                    {cfg.channels.map((c) => (
                      <span key={c.channel_id} className="kb-teams-chip">{`${c.team_name}／${c.channel_name}`}</span>
                    ))}
                  </div>
                </>
              )}
            </section>

            <section className="kb-teams-section">
              <h4 className="kb-teams-section__title">{t.teams_section_options}</h4>
              <div className="kb-teams-option">
                <label className="kb-teams-option__label">
                  <input type="checkbox" checked={cfg.include_attachments}
                    onChange={(e) => setCfg({ ...cfg, include_attachments: e.target.checked })} />
                  <span>{t.teams_include_attachments}</span>
                </label>
                <div className="kb-teams-hint">{t.teams_attachments_hint}</div>
              </div>
              <div className="kb-teams-option">
                <label className="kb-teams-option__label">
                  <input type="checkbox" checked={full} onChange={(e) => setFull(e.target.checked)} />
                  <span>{t.teams_full_resync}</span>
                </label>
                <div className="kb-teams-hint">{t.teams_resync_hint}</div>
              </div>
              <div className="kb-teams-option">
                <label className="kb-dialog__field">
                  <span>{t.teams_since_label}</span>
                  <select
                    value={cfg.since_months == null ? "" : String(cfg.since_months)}
                    onChange={(e) => setCfg({ ...cfg, since_months: e.target.value === "" ? null : Number(e.target.value) })}
                    disabled={busy}
                  >
                    <option value="">{t.teams_since_all}</option>
                    <option value="12">{t.teams_since_12}</option>
                    <option value="6">{t.teams_since_6}</option>
                    <option value="3">{t.teams_since_3}</option>
                    <option value="1">{t.teams_since_1}</option>
                  </select>
                </label>
                <div className="kb-teams-hint">{t.teams_since_hint}</div>
              </div>
            </section>
          </>
        )}

        <div className="kb-teams-footer">
          <div className="kb-teams-message">
            {message && <div className="kb-teams-message__text">{message}</div>}
            {error && <div role="alert" className="kb-dialog__error kb-teams-message__text">{error}</div>}
          </div>
          <div className="kb-dialog__actions">
            <button className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={onClose}>{t.teams_close}</button>
            {loggedIn && (
              <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={onSync} disabled={busy || channelsLoading}>
                {t.teams_sync}
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
