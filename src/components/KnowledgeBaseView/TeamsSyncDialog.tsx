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
  client_id: "", tenant_id: "", notebook_id: null, include_attachments: false, channels: [],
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
      if (e.payload.kind === "progress" && mounted.current) {
        setMessage(t.teams_syncing(e.payload.index, e.payload.total, e.payload.channel_name));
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
      <div className="kb-dialog">
        <h3 className="kb-dialog__title">{t.teams_dialog_title} — {notebook.name}</h3>
        <p>{t.teams_intro}</p>

        <label className="kb-dialog__field">{t.teams_client_id}
          <input value={cfg.client_id} onChange={(e) => setCfg({ ...cfg, client_id: e.target.value })} />
        </label>
        <label className="kb-dialog__field">{t.teams_tenant_id}
          <input value={cfg.tenant_id} onChange={(e) => setCfg({ ...cfg, tenant_id: e.target.value })} />
        </label>
        <label>
          <input type="checkbox" checked={cfg.include_attachments}
            onChange={(e) => setCfg({ ...cfg, include_attachments: e.target.checked })} />
          {t.teams_include_attachments}
        </label>
        <small>{t.teams_attachments_hint}</small>
        <div>
          <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={onSaveIds} disabled={busy}>{t.teams_save}</button>
          {loggedIn
            ? <>
                <span> {t.teams_logged_in} </span>
                <button className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={onLogout} disabled={busy}>{t.teams_logout}</button>
              </>
            : <>
                <span> {t.teams_not_logged_in} </span>
                <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={onLogin} disabled={busy}>{t.teams_login}</button>
              </>}
        </div>

        {loggedIn && (
          <>
            <div>
              <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={onLoadTeams} disabled={busy}>{t.teams_load_teams}</button>
              {teams.length > 0 && (
                <select value={teamId} onChange={(e) => onPickTeam(e.target.value)} disabled={busy} aria-label={t.teams_pick_team}>
                  <option value="">{t.teams_pick_team}</option>
                  {teams.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
                </select>
              )}
            </div>
            {channels.length > 0 && (
              <fieldset>
                <legend>{t.teams_channels}</legend>
                {channels.map((ch) => (
                  <label key={ch.id}>
                    <input type="checkbox" checked={isSelected(ch.id)} onChange={() => toggleChannel(ch)} />
                    {ch.name}
                  </label>
                ))}
              </fieldset>
            )}
            {cfg.channels.length > 0 && (
              <small>{cfg.channels.map((c) => `${c.team_name}／${c.channel_name}`).join("、")}</small>
            )}
            <label>
              <input type="checkbox" checked={full} onChange={(e) => setFull(e.target.checked)} />
              {t.teams_full_resync}
            </label>
            <small>{t.teams_resync_hint}</small>
            <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={onSync} disabled={busy || channelsLoading}>
              {t.teams_sync}
            </button>
          </>
        )}

        {message && <pre style={{ whiteSpace: "pre-wrap" }}>{message}</pre>}
        {error && <pre role="alert" style={{ whiteSpace: "pre-wrap" }}>{error}</pre>}
        <div className="kb-dialog__actions">
          <button className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={onClose}>{t.teams_close}</button>
        </div>
      </div>
    </div>
  );
}
