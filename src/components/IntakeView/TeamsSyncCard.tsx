import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeProjects,
  intakeTeamsSyncAttach,
  intakeTeamsSyncChannels,
  intakeTeamsSyncDeleteSource,
  intakeTeamsSyncLoginStart,
  intakeTeamsSyncLoginStatus,
  intakeTeamsSyncLogout,
  intakeTeamsSyncPutSource,
  intakeTeamsSyncRun,
  intakeTeamsSyncSetConfig,
  intakeTeamsSyncStatus,
  type IntakeProject,
  type IntakeTeamsSyncLoginStatus,
  type IntakeTeamsSyncSource,
  type IntakeTeamsSyncSourceView,
  type IntakeTeamsSyncStatus,
  type IntakeTeamsSyncTeam,
} from "../../ipc/intake";
import { openUrl } from "../../ipc/shell";

// Entra 管理中心的「應用程式註冊」清單（在這裡「新增註冊」並設成公用用戶端）。
const ENTRA_APPS_URL = "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));
const when = (secs: number) => new Date(secs * 1000).toLocaleString();
const nowSecs = () => Math.floor(Date.now() / 1000);

/** 與核心 teams_sync 的常數相同。 */
export const DEFAULT_INTERVAL = 360;
export const MIN_INTERVAL = 15;
/** 登入等待中／有來源在同步時的輪詢間隔。 */
export const POLL_MS = 2000;

const emptySource = (): IntakeTeamsSyncSource => ({
  id: "", team_id: "", team_name: "", channel_id: "", channel_name: "", folder: "", interval_minutes: DEFAULT_INTERVAL, enabled: true, include_attachments: false,
});

const toSource = (v: IntakeTeamsSyncSourceView): IntakeTeamsSyncSource => ({
  id: v.id, team_id: v.team_id, team_name: v.team_name, channel_id: v.channel_id, channel_name: v.channel_name,
  folder: v.folder, interval_minutes: v.interval_minutes, enabled: v.enabled, include_attachments: v.include_attachments,
});

/**
 * Teams 頻道 → 知識庫的定期同步。本機與連 server 時共用：IPC 命令在桌面端自己分流到 server，
 * 這裡只要知道能不能改（server 成員唯讀）與是否連到 server（輸出資料夾在 server 上）。
 */
export function TeamsSyncCard({
  canEdit, remote, currentProjectId, onError, onAttached,
}: {
  canEdit: boolean;
  remote: boolean;
  currentProjectId: string;
  onError: (m: string | null) => void;
  /** 加入參考資料夾成功後通知（設定頁若正開著該專案，要把路徑併進畫面上的設定，免得之後「儲存設定」蓋掉）。 */
  onAttached?: (projectId: string, internal: boolean, path: string) => void;
}) {
  const { t } = useLocale();
  const [st, setSt] = useState<IntakeTeamsSyncStatus | null>(null);
  const [tenant, setTenant] = useState("");
  const [clientId, setClientId] = useState("");
  const [includeFiles, setIncludeFiles] = useState(false);
  const [cfgSaved, setCfgSaved] = useState(false);
  const [loginErr, setLoginErr] = useState<string | null>(null);
  const [now, setNow] = useState(nowSecs());
  const [copied, setCopied] = useState(false);
  const [teams, setTeams] = useState<IntakeTeamsSyncTeam[] | null>(null);
  const [draft, setDraft] = useState<IntakeTeamsSyncSource | null>(null);
  const [projects, setProjects] = useState<IntakeProject[]>([]);
  const [attachTo, setAttachTo] = useState<Record<string, { project: string; internal: boolean }>>({});
  const [attachMsg, setAttachMsg] = useState<Record<string, string>>({});

  const apply = useCallback((s: IntakeTeamsSyncStatus, fillForm: boolean) => {
    setSt(s);
    if (fillForm) {
      setTenant(s.config.tenant);
      setClientId(s.config.client_id);
      setIncludeFiles(s.config.include_files);
    }
  }, []);
  const reload = useCallback(async () => apply(await intakeTeamsSyncStatus(), false), [apply]);

  useEffect(() => {
    let live = true;
    intakeTeamsSyncStatus()
      .then((s) => live && apply(s, true))
      .catch((e) => live && onError(errText(e)));
    intakeProjects()
      .then((p) => live && setProjects(p.projects))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [apply, onError]);

  const pending = st?.login.state === "pending";
  const anyRunning = !!st?.sources.some((s) => s.running);

  // 登入等待中：輪詢 login/status，結束後重讀整份狀態；另每秒更新倒數。
  useEffect(() => {
    if (!pending) return;
    let live = true;
    const poll = setInterval(() => {
      intakeTeamsSyncLoginStatus()
        .then((l: IntakeTeamsSyncLoginStatus) => {
          if (!live) return;
          if (l.state === "pending") setSt((s) => (s ? { ...s, login: l } : s));
          else void reload().catch(() => {});
        })
        .catch(() => {});
    }, POLL_MS);
    const clock = setInterval(() => setNow(nowSecs()), 1000);
    return () => {
      live = false;
      clearInterval(poll);
      clearInterval(clock);
    };
  }, [pending, reload]);

  // 有來源在同步：輪詢到跑完為止。
  useEffect(() => {
    if (!anyRunning) return;
    const poll = setInterval(() => void reload().catch(() => {}), POLL_MS);
    return () => clearInterval(poll);
  }, [anyRunning, reload]);

  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      await reload();
      onError(null);
      return true;
    } catch (e) {
      onError(errText(e));
      return false;
    }
  };

  const cfgChanged = !!st && (tenant.trim() !== st.config.tenant || clientId.trim() !== st.config.client_id || includeFiles !== st.config.include_files);
  const configured = !!st && !!st.config.tenant && !!st.config.client_id;
  const signedIn = st?.login.state === "signed_in";

  async function startLogin() {
    setLoginErr(null);
    try {
      const d = await intakeTeamsSyncLoginStart();
      setNow(nowSecs());
      setSt((s) => s && {
        ...s,
        login: {
          state: "pending", user_code: d.user_code, verification_uri: d.verification_uri, expires_at: nowSecs() + d.expires_in,
          message: d.message, error: null, error_codes: [], hint: null, at: null,
        },
      });
      onError(null);
    } catch (e) {
      setLoginErr(errText(e));
      await reload().catch(() => {});
    }
  }

  const copyCode = (code: string) => {
    void navigator.clipboard.writeText(code).then(() => setCopied(true)).catch(() => {});
  };

  async function loadChannels() {
    try {
      setTeams(await intakeTeamsSyncChannels());
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  }

  async function saveDraft() {
    if (!draft) return;
    const ok = await run(() => intakeTeamsSyncPutSource({ ...draft, folder: draft.folder.trim() }));
    if (ok) setDraft(null);
  }

  async function attach(v: IntakeTeamsSyncSourceView) {
    const sel = attachTo[v.id] ?? { project: currentProjectId, internal: false };
    if (!sel.project) return;
    try {
      const r = await intakeTeamsSyncAttach(v.id, sel.project, sel.internal);
      setAttachMsg((m) => ({ ...m, [v.id]: (r.added ? t.intake_tsync_attach_done : t.intake_tsync_attach_already).replace("{path}", r.path) }));
      if (r.added) onAttached?.(sel.project, sel.internal, r.path);
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  }

  const login = st?.login;
  const loginText = (s: IntakeTeamsSyncLoginStatus["state"]) =>
    ({
      pending: t.intake_tsync_state_pending,
      signed_in: t.intake_tsync_state_signed_in,
      needs_login: t.intake_tsync_state_needs_login,
      declined: t.intake_tsync_state_declined,
      expired: t.intake_tsync_state_expired,
      error: t.intake_tsync_state_error,
    })[s];
  const resultText = (r: string | null) =>
    r === "ok" ? t.intake_tsync_result_ok
      : r === "transient" ? t.intake_tsync_result_transient
      : r === "needs_login" ? t.intake_tsync_result_needs_login
      : r === "error" ? t.intake_tsync_result_error
      : "";
  const left = login?.expires_at ? Math.max(0, login.expires_at - now) : 0;
  const mmss = `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;

  const draftTeam = teams?.find((x) => x.team_id === draft?.team_id);
  const draftIntervalBad = !!draft && (!Number.isFinite(draft.interval_minutes) || draft.interval_minutes < MIN_INTERVAL);
  const draftOk = !!draft && !!draft.team_id && !!draft.channel_id && !!draft.folder.trim() && !draftIntervalBad;

  return (
    <div className="intake__card intake__line-channel-card" role="group" aria-label={t.intake_tsync_title}>
      <h5 className="intake__card-title">{t.intake_tsync_title}</h5>
      <p className="intake__meta intake__hint">{t.intake_tsync_intro}</p>
      {!canEdit && <p className="intake__meta intake__readonly" role="note">{t.intake_tsync_readonly}</p>}
      {remote && <p className="intake__meta intake__warn" role="note">{t.intake_tsync_server_note}</p>}
      <ol className="intake__lc-steps">
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">1</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_tsync_step1_title}</strong></div>
            <p className="intake__meta intake__hint">{t.intake_tsync_app_help}</p>
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void openUrl(ENTRA_APPS_URL).catch(() => {})}>
                {t.intake_tsync_open_entra}
              </button>
            </div>
            <label className="intake__field">
              {t.intake_tsync_tenant}
              <input value={tenant} disabled={!canEdit} autoComplete="off" onChange={(e) => { setTenant(e.target.value); setCfgSaved(false); }} />
            </label>
            <label className="intake__field">
              {t.intake_tsync_client_id}
              <input value={clientId} disabled={!canEdit} autoComplete="off" onChange={(e) => { setClientId(e.target.value); setCfgSaved(false); }} />
            </label>
            <label className="intake__field">
              <input type="checkbox" checked={includeFiles} disabled={!canEdit} onChange={(e) => { setIncludeFiles(e.target.checked); setCfgSaved(false); }} />
              {t.intake_tsync_include_files}
            </label>
            {canEdit && (
              <div className="intake__field intake__field--inline">
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!cfgChanged || !tenant.trim() || !clientId.trim()}
                  onClick={() => void run(async () => {
                    const c = await intakeTeamsSyncSetConfig({ tenant: tenant.trim(), client_id: clientId.trim(), include_files: includeFiles });
                    setTenant(c.tenant);
                    setClientId(c.client_id);
                    setCfgSaved(true);
                  })}>
                  {t.intake_tsync_save_config}
                </button>
                {cfgSaved && <span className="intake__meta" role="status">{t.intake_tsync_config_saved}</span>}
              </div>
            )}
            {cfgChanged && signedIn && <p className="intake__meta intake__hint">{t.intake_tsync_config_change_note}</p>}
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">2</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_tsync_step2_title}</strong></div>
            {login && (
              <div role="status" aria-label={t.intake_tsync_login_status} className="intake__meta">
                <p className={login.state === "signed_in" ? "intake__meta" : login.state === "pending" ? "intake__meta" : "intake__meta intake__warn"}>
                  {loginText(login.state)}
                </p>
                {login.state === "pending" && login.user_code && (
                  <div>
                    <p className="intake__meta">{t.intake_tsync_pending_steps.replace("{uri}", login.verification_uri ?? "")}</p>
                    <p className="intake__meta">
                      {t.intake_tsync_code_label}：<code aria-label={t.intake_tsync_code_label}>{login.user_code}</code>{" "}
                      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => copyCode(login.user_code!)}>
                        {copied ? t.intake_tsync_copied : t.intake_tsync_copy}
                      </button>{" "}
                      {login.verification_uri && (
                        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void openUrl(login.verification_uri!).catch(() => {})}>
                          {t.intake_tsync_open_uri}
                        </button>
                      )}
                    </p>
                    {login.expires_at && <p className="intake__meta intake__hint">{t.intake_tsync_countdown.replace("{time}", mmss)}</p>}
                  </div>
                )}
                {login.state !== "pending" && login.state !== "signed_in" && login.error && (
                  <p className="intake__error">{login.error}{login.at ? `（${when(login.at)}）` : ""}</p>
                )}
                {login.state !== "pending" && login.state !== "signed_in" && login.hint && <p className="intake__meta intake__warn">{login.hint}</p>}
              </div>
            )}
            {loginErr && <p role="alert" className="intake__error">{loginErr}</p>}
            {!configured && <p className="intake__meta intake__hint">{t.intake_tsync_need_config}</p>}
            {canEdit && (
              <div className="intake__field intake__field--inline">
                <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!configured || cfgChanged}
                  onClick={() => void startLogin()}>
                  {signedIn ? t.intake_tsync_relogin_btn : t.intake_tsync_login_btn}
                </button>
                {(signedIn || pending) && (
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                    onClick={() => void run(async () => {
                      await intakeTeamsSyncLogout();
                      setLoginErr(null);
                    })}>
                    {t.intake_tsync_logout_btn}
                  </button>
                )}
              </div>
            )}
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">3</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_tsync_step3_title}</strong></div>
            {st && <p className="intake__meta intake__hint">{t.intake_tsync_root.replace("{root}", st.root)}</p>}
            {st && st.sources.length === 0 && <p className="intake__meta">{t.intake_tsync_no_sources}</p>}
            {st?.sources.map((v) => {
              const sel = attachTo[v.id] ?? { project: currentProjectId, internal: false };
              return (
                <div key={v.id} className="intake__card" role="group" aria-label={`${v.team_name}／${v.channel_name}`}>
                  <strong>{v.team_name || v.team_id}／{v.channel_name || v.channel_id}</strong>
                  {!v.enabled && <span className="intake__meta"> （{t.intake_tsync_disabled}）</span>}
                  <p className="intake__meta">{t.intake_tsync_path}<code>{v.path}</code></p>
                  <p className="intake__meta">{t.intake_tsync_interval_show.replace("{n}", String(v.interval_minutes))}{v.include_attachments ? `・${t.intake_tsync_include_attachments}` : ""}</p>
                  {v.running ? (
                    <p className="intake__meta" role="status">{t.intake_tsync_running}</p>
                  ) : v.last_run_at ? (
                    <p className={v.last_result === "ok" ? "intake__meta" : "intake__meta intake__warn"}>
                      {t.intake_tsync_last_run.replace("{time}", when(v.last_run_at))}・{resultText(v.last_result)}
                      {v.last_result === "ok" && `・${t.intake_tsync_counts.replace("{written}", String(v.threads_written)).replace("{unchanged}", String(v.threads_unchanged))}`}
                    </p>
                  ) : (
                    <p className="intake__meta">{t.intake_tsync_never_run}</p>
                  )}
                  {!v.running && v.error && <p className="intake__error">{v.error}</p>}
                  {!v.running && v.hint && <p className="intake__meta intake__warn">{v.hint}</p>}
                  {v.files_permission_missing && <p className="intake__meta intake__warn">{t.intake_tsync_files_missing}</p>}
                  {v.last_success_at && v.last_result !== "ok" && <p className="intake__meta">{t.intake_tsync_last_success.replace("{time}", when(v.last_success_at))}</p>}
                  <p className="intake__meta">{v.next_run_at ? t.intake_tsync_next_run.replace("{time}", when(v.next_run_at)) : t.intake_tsync_no_next}</p>
                  {canEdit && (
                    <div className="intake__field intake__field--inline">
                      <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={v.running || !signedIn}
                        onClick={() => void run(() => intakeTeamsSyncRun(v.id))}>
                        {t.intake_tsync_run_now}
                      </button>
                      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setDraft(toSource(v))}>
                        {t.intake_tsync_edit}
                      </button>
                      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void run(() => intakeTeamsSyncDeleteSource(v.id))}>
                        {t.intake_tsync_delete}
                      </button>
                    </div>
                  )}
                  {canEdit && (
                    <div className="intake__field intake__field--inline" role="group" aria-label={t.intake_tsync_attach_title}>
                      <span className="intake__meta">{t.intake_tsync_attach_title}</span>
                      <select aria-label={t.intake_tsync_attach_project} value={sel.project}
                        onFocus={() => void intakeProjects().then((p) => setProjects(p.projects)).catch(() => {})}
                        onChange={(e) => setAttachTo((m) => ({ ...m, [v.id]: { ...sel, project: e.target.value } }))}>
                        <option value="">—</option>
                        {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
                      </select>
                      <select aria-label={t.intake_tsync_attach_group} value={sel.internal ? "internal" : "shared"}
                        onChange={(e) => setAttachTo((m) => ({ ...m, [v.id]: { ...sel, internal: e.target.value === "internal" } }))}>
                        <option value="shared">{t.intake_tsync_attach_shared}</option>
                        <option value="internal">{t.intake_tsync_attach_internal}</option>
                      </select>
                      <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!sel.project} onClick={() => void attach(v)}>
                        {t.intake_tsync_attach_btn}
                      </button>
                    </div>
                  )}
                  {attachMsg[v.id] && <p className="intake__meta" role="status">{attachMsg[v.id]}</p>}
                </div>
              );
            })}
            {canEdit && !draft && (
              <div className="intake__field intake__field--inline">
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setDraft(emptySource())}>
                  {t.intake_tsync_add_source}
                </button>
              </div>
            )}
            {canEdit && draft && (
              <div className="intake__card" role="group" aria-label={t.intake_tsync_editor}>
                <div className="intake__field intake__field--inline">
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!signedIn} onClick={() => void loadChannels()}>
                    {t.intake_tsync_load_channels}
                  </button>
                  {!signedIn && <span className="intake__meta intake__hint">{t.intake_tsync_login_first}</span>}
                </div>
                {draft.team_id && !draftTeam && (
                  <p className="intake__meta">{t.intake_tsync_current_channel.replace("{name}", `${draft.team_name || draft.team_id}／${draft.channel_name || draft.channel_id}`)}</p>
                )}
                {teams && (
                  <>
                    <label className="intake__field">
                      {t.intake_tsync_team}
                      <select value={draft.team_id}
                        onChange={(e) => {
                          const tm = teams.find((x) => x.team_id === e.target.value);
                          setDraft({ ...draft, team_id: tm?.team_id ?? "", team_name: tm?.team_name ?? "", channel_id: "", channel_name: "" });
                        }}>
                        <option value="">—</option>
                        {teams.map((x) => <option key={x.team_id} value={x.team_id}>{x.team_name}</option>)}
                      </select>
                    </label>
                    <label className="intake__field">
                      {t.intake_tsync_channel}
                      <select value={draft.channel_id} disabled={!draftTeam}
                        onChange={(e) => {
                          const ch = draftTeam?.channels.find((x) => x.channel_id === e.target.value);
                          setDraft({
                            ...draft, channel_id: ch?.channel_id ?? "", channel_name: ch?.channel_name ?? "",
                            folder: draft.folder || (ch ? `${draftTeam!.team_name}-${ch.channel_name}`.replace(/[\\/:*?"<>|]/g, "_").replace(/^\.+/, "") : ""),
                          });
                        }}>
                        <option value="">—</option>
                        {draftTeam?.channels.map((x) => <option key={x.channel_id} value={x.channel_id}>{x.channel_name}</option>)}
                      </select>
                    </label>
                  </>
                )}
                <label className="intake__field">
                  {t.intake_tsync_folder}
                  <input value={draft.folder} onChange={(e) => setDraft({ ...draft, folder: e.target.value })} />
                </label>
                <label className="intake__field">
                  {t.intake_tsync_interval}
                  <input type="number" min={MIN_INTERVAL} value={draft.interval_minutes}
                    onChange={(e) => setDraft({ ...draft, interval_minutes: Math.floor(Number(e.target.value)) })} />
                </label>
                {draftIntervalBad && <p className="intake__error">{t.intake_tsync_interval_min}</p>}
                <label className="intake__field">
                  <input type="checkbox" checked={draft.enabled} onChange={(e) => setDraft({ ...draft, enabled: e.target.checked })} />
                  {t.intake_tsync_enabled}
                </label>
                <label className="intake__field">
                  <input type="checkbox" checked={draft.include_attachments} onChange={(e) => setDraft({ ...draft, include_attachments: e.target.checked })} />
                  {t.intake_tsync_include_attachments}
                </label>
                <div className="intake__field intake__field--inline">
                  <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!draftOk} onClick={() => void saveDraft()}>
                    {t.intake_tsync_save_source}
                  </button>
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setDraft(null)}>
                    {t.intake_tsync_cancel}
                  </button>
                </div>
              </div>
            )}
            <p className="intake__meta intake__hint">{t.intake_tsync_delete_note}</p>
          </div>
        </li>
      </ol>
    </div>
  );
}
