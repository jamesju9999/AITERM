import { useCallback, useEffect, useRef, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeTeamsBotAdd,
  intakeTeamsBotRemove,
  intakeTeamsBotRenameEnable,
  intakeTeamsBots,
  intakeTeamsClearCredentials,
  intakeTeamsManifest,
  intakeTeamsSetCredentials,
  intakeTeamsStatus,
  intakeTeamsTest,
  type IntakeTeamsBot,
  type IntakeTeamsStatus,
} from "../../ipc/intake";
import { suggestChannelId } from "./lineChannelId";
import { writeBinaryFile } from "../../ipc/fs";
import { openUrl } from "../../ipc/shell";
import appIcon from "../../assets/icon.png";

// 官方入口：Azure 建立 Azure Bot（實測可行）、Developer Portal 的 Bot 管理頁（備用，實測建單租戶失敗過），以及 Teams Bot 的官方文件。
const AZURE_URL = "https://portal.azure.com/#create/Microsoft.AzureBot";
const PORTAL_URL = "https://dev.teams.microsoft.com/bots";
const DOCS_URL = "https://learn.microsoft.com/microsoftteams/platform/bots/what-are-bots";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));
const when = (secs: number) => new Date(secs * 1000).toLocaleString();

/** 公開網址組出的訊息端點；不是 https 或空白時回空字串（與後端 teams_server::status 同規則）。 */
function teamsEndpoint(publicUrl: string): string {
  const base = publicUrl.trim().replace(/\/+$/, "");
  return base.startsWith("https://") && base.length > "https://".length ? `${base}/teams/messages` : "";
}

/**
 * Teams 機器人的全域設定卡（三個步驟）。本機與連 server 時共用：IPC 命令在桌面端自己分流到 server，
 * 所以這裡只需要知道「能不能改」（server 的成員是唯讀，只有管理員能改）。
 */
/** 選到的 PNG 直接做成 data URL 預覽（上限 2 MB，不必管 object URL 的釋放）。 */
function pngDataUrl(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return `data:image/png;base64,${btoa(bin)}`;
}

const DEFAULT_BOT = "default";

/** Bot 清單（多 Bot 時才出現）；只有 default 時只剩「新增 Bot」入口，畫面與單 Bot 版相同。 */
function BotList({ bots, selected, canEdit, onSelect, onChanged }: {
  bots: IntakeTeamsBot[]; selected: string; canEdit: boolean; onSelect: (id: string) => void; onChanged: () => Promise<void>;
}) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  const [newName, setNewName] = useState("");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState("");
  const [armedId, setArmedId] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const ids = bots.map((b) => b.id);
  const id = newName.trim() ? suggestChannelId(newName, ids) : "";
  const multi = bots.length > 1;
  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      setErr(null);
      await onChanged();
    } catch (e) {
      setErr(errText(e));
    }
  };
  const close = () => { setOpen(false); setNewName(""); };
  const status = (b: IntakeTeamsBot) =>
    !b.enabled ? t.intake_teams_bot_st_disabled : !b.configured ? t.intake_teams_bot_st_need_creds : t.intake_teams_bot_st_ready;
  return (
    <div className="intake__teams-bots">
      {multi && (
        <>
          <strong>{t.intake_teams_bots_title}</strong>
          <p className="intake__meta intake__hint">{t.intake_teams_bots_intro}</p>
          <ul className="intake__teams-bot-list" aria-label={t.intake_teams_bots_title}>
            {bots.map((b) => (
              <li key={b.id} className={`intake__teams-bot-row${b.id === selected ? " intake__teams-bot-row--on" : ""}`}>
                {renamingId === b.id ? (
                  <>
                    <input aria-label={t.intake_teams_bot_new_name} value={renameText} onChange={(e) => setRenameText(e.target.value)} />
                    <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!renameText.trim()}
                      onClick={() => void run(async () => { await intakeTeamsBotRenameEnable(b.id, renameText.trim(), undefined); setRenamingId(null); })}>
                      {t.intake_teams_bot_rename_save}
                    </button>
                  </>
                ) : (
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-pressed={b.id === selected}
                    aria-label={`${t.intake_teams_bot_select} ${b.name}`} onClick={() => onSelect(b.id)}>
                    {b.name}
                  </button>
                )}
                <span className="intake__meta">{b.id === DEFAULT_BOT ? t.intake_teams_bot_default_tag : b.id} · {status(b)}</span>
                <label className="intake__teams-bot-enabled">
                  <input type="checkbox" aria-label={`${t.intake_teams_bot_enabled} ${b.name}`} checked={b.enabled} disabled={!canEdit}
                    onChange={(e) => void run(() => intakeTeamsBotRenameEnable(b.id, undefined, e.target.checked))} />
                  {t.intake_teams_bot_enabled}
                </label>
                {canEdit && renamingId !== b.id && (
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_teams_bot_rename} ${b.name}`}
                    onClick={() => { setRenameText(b.name); setRenamingId(b.id); }}>
                    {t.intake_teams_bot_rename}
                  </button>
                )}
                {canEdit && b.id !== DEFAULT_BOT && (
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_teams_bot_delete} ${b.name}`}
                    onClick={() => {
                      if (armedId !== b.id) { setArmedId(b.id); return; }
                      setArmedId(null);
                      void run(() => intakeTeamsBotRemove(b.id));
                    }}>
                    {armedId === b.id ? t.intake_action_delete_confirm : t.intake_teams_bot_delete}
                  </button>
                )}
              </li>
            ))}
          </ul>
        </>
      )}
      {err && <p role="alert" className="intake__error">{err}</p>}
      {canEdit && (
        <div className="intake__field intake__field--inline">
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-expanded={open}
            onClick={() => (open ? close() : setOpen(true))}>
            {t.intake_teams_bot_add_btn}
          </button>
        </div>
      )}
      {open && (
        <div className="intake__field" role="group" aria-label={t.intake_teams_bot_add_btn}>
          <label className="intake__field">
            {t.intake_teams_bot_new_name}
            <input value={newName} placeholder={t.intake_teams_bot_name_ph} autoFocus onChange={(e) => setNewName(e.target.value)} />
          </label>
          {id && <p className="intake__meta intake__hint">{t.intake_teams_bot_id_preview.replace("{id}", id)}</p>}
          <div className="intake__field intake__field--inline">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!newName.trim()}
              onClick={() => void run(async () => { await intakeTeamsBotAdd(id, newName.trim()); close(); onSelect(id); })}>
              {t.intake_teams_bot_create}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={close}>
              {t.intake_teams_bot_cancel}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

export function TeamsBotCard({ canEdit, onError }: { canEdit: boolean; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [defaultSt, setDefaultSt] = useState<IntakeTeamsStatus | null>(null);
  const [bots, setBots] = useState<IntakeTeamsBot[]>([]);
  const [selected, setSelected] = useState(DEFAULT_BOT);
  const selectedRef = useRef(DEFAULT_BOT);
  const st: IntakeTeamsStatus | null = selected === DEFAULT_BOT ? defaultSt : (bots.find((b) => b.id === selected) ?? null);
  // default 以外才帶 bot 參數：default 的呼叫形狀與單 Bot 版完全相同。
  const botArg: [] | [string] = selected === DEFAULT_BOT ? [] : [selected];
  const [appId, setAppId] = useState("");
  const [tenantId, setTenantId] = useState("");
  const [secret, setSecret] = useState("");
  const [publicUrl, setPublicUrl] = useState("");
  const [testResult, setTestResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [testing, setTesting] = useState(false);
  const [copied, setCopied] = useState<"endpoint" | "admin" | null>(null);
  const [pkgName, setPkgName] = useState(t.intake_teams_pkg_default_name);
  const [pkgDesc, setPkgDesc] = useState(t.intake_teams_pkg_default_desc);
  const [pkgSaved, setPkgSaved] = useState<string | null>(null);
  const [pkgIcon, setPkgIcon] = useState<{ name: string; bytes: Uint8Array; url: string } | null>(null);
  const iconPreview = pkgIcon?.url ?? appIcon;

  // 輸入框以後端存的值為準（secret 例外：永遠不回填）。
  const apply = useCallback((s: IntakeTeamsStatus) => {
    setAppId(s.app_id);
    setTenantId(s.tenant_id);
    setPublicUrl(s.public_url);
  }, []);
  // 沒有 Bot 清單命令的舊後端：清單當成空的，畫面等同單 Bot 版。
  const fetchAll = useCallback(async () => {
    const [d, list] = await Promise.all([intakeTeamsStatus(), intakeTeamsBots().catch(() => [] as IntakeTeamsBot[])]);
    return { d, list };
  }, []);
  const commit = useCallback(({ d, list }: { d: IntakeTeamsStatus; list: IntakeTeamsBot[] }) => {
    setDefaultSt(d);
    setBots(list);
    const cur = selectedRef.current;
    const found = cur === DEFAULT_BOT ? d : list.find((b) => b.id === cur);
    if (!found) { selectedRef.current = DEFAULT_BOT; setSelected(DEFAULT_BOT); }
    apply(found ?? d);
  }, [apply]);
  const reload = async () => commit(await fetchAll());
  const choose = (id: string) => {
    selectedRef.current = id;
    setSelected(id);
    setSecret("");
    setTestResult(null);
    const target = id === DEFAULT_BOT ? defaultSt : bots.find((b) => b.id === id);
    // 公開網址是全域的：換 Bot 不動使用者正在編的網址。
    if (target) { setAppId(target.app_id); setTenantId(target.tenant_id); }
  };

  useEffect(() => {
    let live = true;
    fetchAll()
      .then((r) => live && commit(r))
      .catch((e) => live && onError(errText(e)));
    return () => {
      live = false;
    };
  }, [fetchAll, commit, onError]);

  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      await reload();
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  };

  const urlBad = publicUrl.trim() !== "" && !teamsEndpoint(publicUrl);
  const endpoint = teamsEndpoint(publicUrl);
  const urlUnsaved = !!st && publicUrl.trim().replace(/\/+$/, "") !== st.public_url;
  const canSave = canEdit && !!appId.trim() && !!tenantId.trim() && (!!secret.trim() || !!st?.has_secret) && !urlBad;

  const copy = (text: string, which: "endpoint" | "admin") => {
    void navigator.clipboard.writeText(text).then(() => setCopied(which)).catch(() => {});
  };

  async function test() {
    setTesting(true);
    setTestResult(null);
    try {
      setTestResult(await intakeTeamsTest(...botArg));
    } catch (e) {
      setTestResult({ ok: false, message: errText(e) });
    } finally {
      setTesting(false);
    }
  }

  async function pickIcon(file: File | undefined) {
    if (!file) return;
    const bytes = new Uint8Array(await file.arrayBuffer());
    const isPng = bytes.length > 8 && bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47;
    if (!isPng) {
      onError(t.intake_teams_pkg_icon_not_png);
      return;
    }
    onError(null);
    setPkgIcon({ name: file.name, bytes, url: pngDataUrl(bytes) });
  }

  async function buildPackage() {
    setPkgSaved(null);
    try {
      const name = pkgName.trim() || t.intake_teams_pkg_default_name;
      const bytes = await intakeTeamsManifest(name, name, pkgDesc.trim() || t.intake_teams_pkg_default_desc, pkgIcon?.bytes ?? null, ...botArg);
      // 連 server 時 zip 由 server 產生後傳回本機，一樣存到使用者選的本機位置。
      const path = await save({ defaultPath: "aiterm-teams-app.zip", filters: [{ name: "Zip", extensions: ["zip"] }] });
      if (!path) return;
      await writeBinaryFile(path, bytes);
      setPkgSaved(path);
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  }

  return (
    <div className="intake__card intake__line-channel-card intake__teams-card" role="group" aria-label={t.intake_teams_title}>
      <h5 className="intake__card-title">{t.intake_teams_title}</h5>
      <p className="intake__meta intake__hint">{t.intake_teams_intro}</p>
      {!canEdit && <p className="intake__meta intake__readonly" role="note">{t.intake_teams_readonly}</p>}
      <BotList bots={bots} selected={selected} canEdit={canEdit} onSelect={choose} onChanged={async () => { await reload(); onError(null); }} />
      <ol className="intake__lc-steps">
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">1</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_teams_step1_title}</strong></div>
            <p className="intake__meta intake__hint">{t.intake_teams_step1_body}</p>
            <p className="intake__meta intake__hint">{t.intake_teams_step1_alt}</p>
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void openUrl(AZURE_URL).catch(() => {})}>
                {t.intake_teams_open_azure}
              </button>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void openUrl(PORTAL_URL).catch(() => {})}>
                {t.intake_teams_open_portal}
              </button>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void openUrl(DOCS_URL).catch(() => {})}>
                {t.intake_teams_open_docs}
              </button>
            </div>
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">2</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_teams_step2_title}</strong></div>
            <label className="intake__field">
              {t.intake_teams_app_id}
              <input value={appId} disabled={!canEdit} autoComplete="off" onChange={(e) => setAppId(e.target.value)} />
            </label>
            <label className="intake__field">
              {t.intake_teams_tenant_id}
              <input value={tenantId} disabled={!canEdit} autoComplete="off" onChange={(e) => setTenantId(e.target.value)} />
            </label>
            <label className="intake__field">
              {t.intake_teams_secret}
              <input type="password" autoComplete="off" value={secret} disabled={!canEdit}
                placeholder={st?.has_secret ? t.intake_teams_secret_set : ""} onChange={(e) => setSecret(e.target.value)} />
            </label>
            {st?.has_secret && <p className="intake__meta">{t.intake_teams_secret_status_set}</p>}
            <label className="intake__field">
              {t.intake_teams_public_url}
              <input value={publicUrl} disabled={!canEdit} placeholder={t.intake_teams_public_url_ph} onChange={(e) => setPublicUrl(e.target.value)} />
            </label>
            {urlBad && <p className="intake__error">{t.intake_teams_url_https}</p>}
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!canSave}
                onClick={() => void run(async () => {
                  await intakeTeamsSetCredentials({ ...(botArg.length ? { bot: selected } : {}), appId: appId.trim(), tenantId: tenantId.trim(), secret: secret.trim(), publicUrl: publicUrl.trim() });
                  setSecret("");
                  setTestResult(null);
                })}>
                {t.intake_teams_save}
              </button>
              {(st?.has_secret || !!st?.app_id) && (
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!canEdit}
                  onClick={() => void run(async () => {
                    await intakeTeamsClearCredentials(...botArg);
                    setTestResult(null);
                  })}>
                  {t.intake_teams_clear}
                </button>
              )}
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!canEdit || !st?.configured || testing}
                onClick={() => void test()}>
                {t.intake_teams_test}
              </button>
            </div>
            <p className="intake__meta intake__hint">{t.intake_teams_test_note}</p>
            {testResult && (testResult.ok
              ? <p role="status" aria-label={t.intake_teams_test} className="intake__meta">{t.intake_teams_test_ok}：{testResult.message}</p>
              : <p role="alert" className="intake__error">{t.intake_teams_test_fail}：{testResult.message}</p>)}
            <div className="intake__lc-step-head"><strong>{t.intake_teams_endpoint}</strong></div>
            {endpoint ? (
              <p className="intake__meta">
                <code>{endpoint}</code>{" "}
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => copy(endpoint, "endpoint")}>
                  {copied === "endpoint" ? t.intake_teams_copied : t.intake_teams_copy}
                </button>
                {urlUnsaved && <span className="intake__warn"> {t.intake_teams_endpoint_unsaved}</span>}
              </p>
            ) : (
              <p className="intake__meta">{t.intake_teams_endpoint_none}</p>
            )}
            <p className="intake__meta intake__hint">{t.intake_teams_endpoint_hint.replace("{port}", String(st?.port ?? ""))}</p>
            {st && (
              <div role="group" aria-label={t.intake_teams_status_title} className="intake__meta">
                <strong>{t.intake_teams_status_title}</strong>
                <p className={st.listening ? "intake__meta" : "intake__meta intake__warn"}>{st.listening ? t.intake_teams_listening : t.intake_teams_not_listening}</p>
                <p className="intake__meta">{st.last_inbound_at ? t.intake_teams_last_inbound.replace("{time}", when(st.last_inbound_at)) : t.intake_teams_no_inbound}</p>
                {/* 丟棄統計是全域一份，所以不管選哪個 Bot 都從 default 的狀態讀（Bot 清單的項目不帶這欄）。 */}
                {!!defaultSt?.ambiguous_dropped && defaultSt.ambiguous_dropped > 0 && (
                  <p className="intake__meta intake__warn">{t.intake_teams_ambiguous.replace("{n}", String(defaultSt.ambiguous_dropped))}</p>
                )}
                {st.last_reject_reason && (
                  <p className="intake__meta intake__warn">
                    {t.intake_teams_last_reject
                      .replace("{reason}", st.last_reject_reason)
                      .replace("{time}", st.last_reject_at ? when(st.last_reject_at) : "—")
                      .replace("{n}", String(st.reject_count))}
                  </p>
                )}
              </div>
            )}
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">3</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_teams_step3_title}</strong></div>
            <label className="intake__field">
              {t.intake_teams_pkg_name}
              <input value={pkgName} maxLength={30} disabled={!canEdit} onChange={(e) => setPkgName(e.target.value)} />
            </label>
            <label className="intake__field">
              {t.intake_teams_pkg_desc}
              <input value={pkgDesc} maxLength={80} disabled={!canEdit} onChange={(e) => setPkgDesc(e.target.value)} />
            </label>
            <div className="intake__teams-icon" role="group" aria-label={t.intake_teams_pkg_icon}>
              <img className="intake__teams-icon-preview" src={iconPreview} alt={t.intake_teams_pkg_icon_preview_alt} width={72} height={72} />
              <div className="intake__teams-icon-body">
                <strong>{t.intake_teams_pkg_icon}</strong>
                <div className="intake__teams-icon-actions">
                  <label className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-disabled={!canEdit}>
                    {t.intake_teams_pkg_icon_pick}
                    <input type="file" accept="image/png" hidden disabled={!canEdit} aria-label={t.intake_teams_pkg_icon_pick}
                      onChange={(e) => { void pickIcon(e.target.files?.[0]); e.target.value = ""; }} />
                  </label>
                  {pkgIcon && (
                    <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setPkgIcon(null)}>
                      {t.intake_teams_pkg_icon_clear}
                    </button>
                  )}
                  <span className="intake__meta">{pkgIcon?.name ?? t.intake_teams_pkg_icon_default}</span>
                </div>
                <p className="intake__meta intake__hint">{t.intake_teams_pkg_icon_hint}</p>
              </div>
            </div>
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!canEdit || !st?.app_id} onClick={() => void buildPackage()}>
                {t.intake_teams_pkg_btn}
              </button>
            </div>
            {!st?.app_id && <p className="intake__meta intake__hint">{t.intake_teams_pkg_need_app}</p>}
            {pkgSaved && <p role="status" className="intake__meta">{t.intake_teams_pkg_saved.replace("{path}", pkgSaved)}</p>}
            <p className="intake__meta">{t.intake_teams_install_self}</p>
            <p className="intake__meta">{t.intake_teams_pkg_reupload}</p>
            <p className="intake__meta">{t.intake_teams_install_admin}</p>
            <details className="intake__more">
              <summary>{t.intake_teams_admin_note_label}</summary>
              <p className="intake__meta intake__hint">{t.intake_teams_admin_note}</p>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => copy(t.intake_teams_admin_note, "admin")}>
                {copied === "admin" ? t.intake_teams_copied : t.intake_teams_copy_admin}
              </button>
            </details>
            <p className="intake__meta intake__hint">{t.intake_teams_after_install}</p>
          </div>
        </li>
      </ol>
    </div>
  );
}
