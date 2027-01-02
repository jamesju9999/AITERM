import { useCallback, useEffect, useRef, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeTeamsBotAdd,
  intakeTeamsBotRemove,
  intakeTeamsBotRenameEnable,
  intakeTeamsBots,
  intakeTeamsClearCredentials,
  intakeTeamsBotPackage,
  intakeTeamsManifest,
  intakeTeamsSetCredentials,
  intakeTeamsStatus,
  intakeTeamsTest,
  type IntakeTeamsBot,
  type IntakeTeamsStatus,
} from "../../ipc/intake";
import { suggestChannelId } from "./lineChannelId";
import { AutoSetup } from "./AutoSetup";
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
/** 選單裡的「建立專屬 Bot」；Bot 代號只有小寫英數與連字號，不會撞名。 */
const NEW_BOT = "+new";

/** 管理所有 Bot：改名、停用、刪除（沒人用的 Bot 在這裡手動清）。 */
function BotList({ bots, highlight, canEdit, onChanged, onOpen }: {
  /** 有給就多一顆「設定」：打開或收起這個 Bot 的設定。 */
  onOpen?: (id: string) => void;
  bots: IntakeTeamsBot[]; highlight: string | null; canEdit: boolean; onChanged: () => Promise<void>;
}) {
  const { t } = useLocale();
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState("");
  const [armedId, setArmedId] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      setErr(null);
      await onChanged();
    } catch (e) {
      setErr(errText(e));
    }
  };
  const status = (b: IntakeTeamsBot) =>
    !b.enabled ? t.intake_teams_bot_st_disabled : !b.configured ? t.intake_teams_bot_st_need_creds : t.intake_teams_bot_st_ready;
  return (
    <div className="intake__teams-bots">
      {!onOpen && <p className="intake__meta intake__hint">{t.intake_teams_bots_intro}</p>}
      <ul className="intake__teams-bot-list" aria-label={t.intake_teams_bots_title}>
        {bots.map((b) => (
          <li key={b.id} className={`intake__teams-bot-row${b.id === highlight ? " intake__teams-bot-row--on" : ""}`}>
            {renamingId === b.id ? (
              <>
                <input aria-label={t.intake_teams_bot_new_name} value={renameText} onChange={(e) => setRenameText(e.target.value)} />
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!renameText.trim()}
                  onClick={() => void run(async () => { await intakeTeamsBotRenameEnable(b.id, renameText.trim(), undefined); setRenamingId(null); })}>
                  {t.intake_teams_bot_rename_save}
                </button>
              </>
            ) : (
              <strong>{b.name}</strong>
            )}
            <span className="intake__meta">{b.id === DEFAULT_BOT ? t.intake_teams_bot_default_tag : b.id} · {status(b)}</span>
            {onOpen && (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-expanded={highlight === b.id}
                aria-label={`${highlight === b.id ? t.itg_bot_close : t.itg_bot_setup} ${b.name}`} onClick={() => onOpen(b.id)}>
                {highlight === b.id ? t.itg_bot_close : t.itg_bot_setup}
              </button>
            )}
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
      {err && <p role="alert" className="intake__error">{err}</p>}
    </div>
  );
}

type Mode = "own" | "shared" | "fresh" | "legacy";

/**
 * 這個專案的 Bot 卡現在是哪一種：
 * - own：專案綁了專屬 Bot，直接編輯它；
 * - shared：還在用已設定好的共用預設 Bot（舊專案），可改為專屬；
 * - fresh：還沒有 Bot（或正在改為專屬），第一次儲存時自動建立；
 * - legacy：直接編輯預設 Bot，不談專案（訊息平台裡的預設 Bot，或後端沒有 Bot 清單命令）。
 */
function resolveMode(p: { platform: boolean; ownId: string | null; supported: boolean; switching: boolean; loaded: boolean; defaultSt: IntakeTeamsStatus | null; bots: IntakeTeamsBot[] }): { mode: Mode; st: IntakeTeamsStatus | null } {
  if (!p.supported || (p.platform && !p.ownId)) return { mode: "legacy", st: p.defaultSt };
  if (p.switching) return { mode: "fresh", st: null };
  if (p.ownId) {
    const own = p.bots.find((b) => b.id === p.ownId) ?? null;
    return own || !p.loaded ? { mode: "own", st: own } : { mode: "fresh", st: null };
  }
  const defaultUsed = !!p.defaultSt && (p.defaultSt.configured || !!p.defaultSt.app_id || p.defaultSt.has_secret);
  if (p.loaded && !defaultUsed) return { mode: "fresh", st: null };
  return { mode: "shared", st: p.defaultSt };
}

/** Bot id 的「沒有專屬 Bot」寫法統一成 null。 */
const ownOf = (id: string | null): string | null => (id && id !== DEFAULT_BOT ? id : null);

export function TeamsBotCard({ canEdit, onError, projectId, projectName, botId, onBind, receives, onReceive, platform = false, onChanged }: {
  canEdit: boolean;
  /** 訊息平台裡：直接設定 `botId` 這個 Bot，不綁任何專案（專案相關的說明與選擇都不顯示）。 */
  platform?: boolean;
  /** 存了任何東西之後呼叫。 */
  onChanged?: () => void;
  onError: (m: string | null) => void;
  projectId: string;
  projectName: string;
  /** 專案設定裡的 teams_bot（空字串或 "default" ＝ 預設 Bot）。 */
  botId: string;
  /** 把專案綁到這個 Bot 並立刻存起來（只動 teams_bot，不能順便存走使用者還沒按儲存的其他設定）。 */
  onBind?: (botId: string) => Promise<void>;
  /** 這個專案有沒有開 Teams 的接收（或核准）；沒開時自動設定開始會用 `onReceive` 打開，不然永遠等不到訊息。 */
  receives?: boolean;
  onReceive?: () => Promise<void>;
}) {
  const { t } = useLocale();
  const [defaultSt, setDefaultSt] = useState<IntakeTeamsStatus | null>(null);
  const [bots, setBots] = useState<IntakeTeamsBot[]>([]);
  const [supported, setSupported] = useState(true);
  const [loaded, setLoaded] = useState(false);
  const [switching, setSwitchingState] = useState(false);
  const switchingRef = useRef(false);
  const setSwitching = (v: boolean) => { switchingRef.current = v; setSwitchingState(v); };
  // 這個畫面剛替專案綁定的 Bot（父層的設定還沒重繪時先用它）；建立失敗重試沿用同一個，不重複建立。
  const [bound, setBound] = useState<string | null>(null);
  const createdRef = useRef<string | null>(null);
  const ownId = ownOf(bound ?? botId);
  const ownIdRef = useRef<string | null>(null);
  useEffect(() => { ownIdRef.current = ownId; }, [ownId]);
  const { mode, st } = resolveMode({ platform, ownId, supported, switching, loaded, defaultSt, bots });
  // default 以外才帶 bot 參數：default 的呼叫形狀與單 Bot 版完全相同。
  const botArg: [] | [string] = mode === "own" && ownId ? [ownId] : [];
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
  // 名稱與說明的儲存結果：成功、失敗（要讓人看得到原因，不靜默略過）。
  const [pkgNote, setPkgNote] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [pkgBusy, setPkgBusy] = useState(false);
  const [pkgIcon, setPkgIcon] = useState<{ name: string; bytes: Uint8Array; url: string } | null>(null);
  const iconPreview = pkgIcon?.url ?? appIcon;
  const displayName = projectName.trim() || projectId;
  // 步驟 3 的名稱與說明跟著 Bot 存：專屬 Bot 看自己那筆、共用的預設 Bot 看 default 那筆；沒存過就用預設值
  // （專屬 Bot 的名稱就是專案名稱，所以預設名稱用它）。
  const storedBot = mode === "own" ? bots.find((b) => b.id === ownId) : mode !== "fresh" ? bots.find((b) => b.id === DEFAULT_BOT) : undefined;
  const storedPkgName = storedBot?.pkg_name ?? "";
  const storedPkgDesc = storedBot?.pkg_desc ?? "";
  const defaultPkgName = mode === "own" ? (storedBot?.name || displayName) : mode === "fresh" ? displayName : t.intake_teams_pkg_default_name;
  const defaultPkgDesc = t.intake_teams_pkg_default_desc;
  // 只在「後端存的值」或「換了 Bot」時重填；使用者正在打的字不會被其他重新載入蓋掉。
  // （渲染中依 key 調整 state，不用 effect：React 建議的寫法，也不會多渲染一輪。）
  const pkgKey = `${loaded}|${storedPkgName}|${storedPkgDesc}|${defaultPkgName}|${defaultPkgDesc}`;
  const [pkgKeySeen, setPkgKeySeen] = useState("");
  if (loaded && pkgKeySeen !== pkgKey) {
    setPkgKeySeen(pkgKey);
    setPkgName(storedPkgName || defaultPkgName);
    setPkgDesc(storedPkgDesc || defaultPkgDesc);
  }
  // 有改動還沒存：以「實際會用的值」比（空白就是用預設值）。還沒有 Bot 的專案沒地方存。
  const pkgDirty = (pkgName.trim() || defaultPkgName) !== (storedPkgName || defaultPkgName) || (pkgDesc.trim() || defaultPkgDesc) !== (storedPkgDesc || defaultPkgDesc);
  const pkgCanStore = mode !== "fresh";

  // 輸入框以後端存的值為準（secret 例外：永遠不回填）。公開網址是全域的，永遠取預設 Bot 那份。
  const apply = useCallback((target: IntakeTeamsStatus | null, global: IntakeTeamsStatus) => {
    setAppId(target?.app_id ?? "");
    setTenantId(target?.tenant_id ?? "");
    setPublicUrl(global.public_url);
  }, []);
  // 沒有 Bot 清單命令的舊後端：清單當成空的、畫面等同單 Bot 版。
  const fetchAll = useCallback(async () => {
    let ok = true;
    const [d, list] = await Promise.all([intakeTeamsStatus(), intakeTeamsBots().catch(() => { ok = false; return [] as IntakeTeamsBot[]; })]);
    return { d, list, ok };
  }, []);
  const commit = useCallback(({ d, list, ok }: { d: IntakeTeamsStatus; list: IntakeTeamsBot[]; ok: boolean }) => {
    setDefaultSt(d);
    setBots(list);
    setSupported(ok);
    setLoaded(true);
    const r = resolveMode({ platform, ownId: ownIdRef.current, supported: ok, switching: switchingRef.current, loaded: true, defaultSt: d, bots: list });
    apply(r.st, d);
  }, [apply, platform]);
  const reload = async () => commit(await fetchAll());

  useEffect(() => {
    let live = true;
    fetchAll()
      .then((r) => live && commit(r))
      .catch((e) => live && onError(errText(e)));
    return () => {
      live = false;
    };
  }, [fetchAll, commit, onError]);

  // 訊息平台：打開設定後才開始收訊，要一點時間；只更新狀態，不動使用者正在填的欄位。
  const waiting = platform && !!st?.configured && !st.listening && storedBot?.enabled !== false;
  useEffect(() => {
    if (!waiting) return;
    const timer = setInterval(() => {
      fetchAll().then(({ d, list }) => { setDefaultSt(d); setBots(list); }).catch(() => {});
    }, 3000);
    return () => clearInterval(timer);
  }, [waiting, fetchAll]);

  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      await reload();
      onError(null);
      onChanged?.();
    } catch (e) {
      onError(errText(e));
    }
  };

  const urlBad = publicUrl.trim() !== "" && !teamsEndpoint(publicUrl);
  const endpoint = teamsEndpoint(publicUrl);
  const urlUnsaved = !!defaultSt && publicUrl.trim().replace(/\/+$/, "") !== defaultSt.public_url;
  const canSave = canEdit && !!appId.trim() && !!tenantId.trim() && (!!secret.trim() || !!st?.has_secret);
  const hasCreds = !!st && (st.configured || !!st.app_id);

  const copy = (text: string, which: "endpoint" | "admin") => {
    void navigator.clipboard.writeText(text).then(() => setCopied(which)).catch(() => {});
  };

  /** 還沒有 Bot 的專案：建立專屬 Bot 並綁到專案。失敗重試沿用已建立的，不重複建。 */
  async function createOwnBot(): Promise<string> {
    let id = createdRef.current;
    if (!id) {
      id = suggestChannelId(displayName, bots.map((b) => b.id));
      await intakeTeamsBotAdd(id, displayName);
      createdRef.current = id;
    }
    await onBind?.(id);
    setBound(id);
    ownIdRef.current = id;
    return id;
  }

  /** 自動設定按下開始時才建立 Bot。 */
  async function ensureBot(): Promise<string> {
    const id = await createOwnBot();
    createdRef.current = null;
    setSwitching(false);
    await reload();
    onChanged?.();
    return id;
  }

  async function saveCredentials() {
    const cred = { appId: appId.trim(), tenantId: tenantId.trim(), secret: secret.trim(), publicUrl: publicUrl.trim() };
    await run(async () => {
      if (mode === "fresh") {
        // 順序：建 Bot → 綁定專案 → 存憑證。中途失敗時，重試沿用已建立的 Bot（不重複建）；
        // 綁定失敗不會把憑證存在沒人用的 Bot 上。
        const id = await createOwnBot();
        await intakeTeamsSetCredentials({ bot: id, ...cred });
        createdRef.current = null;
        setSwitching(false);
      } else {
        await intakeTeamsSetCredentials({ ...(botArg.length ? { bot: botArg[0] } : {}), ...cred });
      }
      setSecret("");
      setTestResult(null);
    });
  }

  async function saveUrlOnly() {
    if (!st) return;
    await run(() => intakeTeamsSetCredentials({ ...(botArg.length ? { bot: botArg[0] } : {}), appId: st.app_id, tenantId: st.tenant_id, secret: "", publicUrl: publicUrl.trim() }));
  }

  function startSwitching() {
    setSwitching(true);
    setAppId("");
    setTenantId("");
    setSecret("");
    setTestResult(null);
  }
  function cancelSwitching() {
    setSwitching(false);
    setSecret("");
    if (defaultSt) apply(ownId ? (bots.find((b) => b.id === ownId) ?? null) : defaultSt, defaultSt);
  }

  // 專案可以改接別的已設定好的 Bot（包含在訊息平台建立的）。
  const choices = platform || !supported ? [] : bots.filter((b) => b.id === (ownId ?? DEFAULT_BOT) ? mode !== "fresh" || switching : b.enabled && b.configured);
  const canChoose = choices.some((b) => b.id !== (ownId ?? DEFAULT_BOT));
  async function choose(id: string) {
    if (id === NEW_BOT) return startSwitching();
    if (id === (ownId ?? DEFAULT_BOT) && switching) return cancelSwitching();
    await run(async () => {
      await onBind?.(id === DEFAULT_BOT ? "" : id);
      setBound(id);
      ownIdRef.current = ownOf(id);
      setSwitching(false);
      setSecret("");
      setTestResult(null);
    });
  }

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

  /** 只存名稱與說明（不產生安裝包）。回傳有沒有存成功；失敗原因顯示在欄位下方。 */
  async function savePkg(): Promise<boolean> {
    setPkgBusy(true);
    setPkgNote(null);
    try {
      await intakeTeamsBotPackage(pkgName, pkgDesc, ...botArg);
    } catch (e) {
      setPkgNote({ kind: "err", text: t.intake_teams_pkg_remember_failed.replace("{reason}", errText(e)) });
      setPkgBusy(false);
      return false;
    }
    await reload().catch(() => {});
    setPkgNote({ kind: "ok", text: t.intake_teams_pkg_remembered });
    setPkgBusy(false);
    return true;
  }

  async function buildPackage() {
    setPkgSaved(null);
    try {
      const name = pkgName.trim() || defaultPkgName;
      const bytes = await intakeTeamsManifest(name, name, pkgDesc.trim() || defaultPkgDesc, pkgIcon?.bytes ?? null, ...botArg);
      // 安裝包產生成功才順便記住（存檔對話框取消也記）。唯讀成員不存；還沒有 Bot 的專案沒地方存。
      // 存不進去不擋 zip，但要讓人看到原因（以前是靜默略過，看起來就像「沒辦法儲存」）。
      if (canEdit && pkgCanStore) await savePkg();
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

  const ownName = (ownId && bots.find((b) => b.id === ownId)?.name) || ownId || "";
  const banner =
    !loaded || !supported || platform ? null
    : mode === "own" ? t.intake_teams_own_own.replace("{name}", ownName)
    : mode === "shared" ? t.intake_teams_own_shared
    : switching ? t.intake_teams_own_switching.replace("{name}", displayName)
    : t.intake_teams_own_fresh.replace("{name}", displayName);
  const statusSt = mode === "fresh" ? null : st;
  const title = platform && projectName ? projectName : t.intake_teams_title;

  return (
    <div className="intake__card intake__line-channel-card intake__teams-card" role="group" aria-label={title}>
      <h5 className="intake__card-title">{title}</h5>
      {!platform && <p className="intake__meta intake__hint">{t.intake_teams_intro}</p>}
      {!canEdit && <p className="intake__meta intake__readonly" role="note">{t.intake_teams_readonly}</p>}
      {banner && <p className="intake__meta intake__teams-own" role="note">{banner}</p>}
      {loaded && canChoose && (
        <label className="intake__field">
          {t.intake_teams_pick}
          <select aria-label={t.intake_teams_pick} disabled={!canEdit} value={mode === "fresh" ? NEW_BOT : (ownId ?? DEFAULT_BOT)} onChange={(e) => void choose(e.target.value)}>
            <option value={NEW_BOT}>{t.intake_teams_pick_new}</option>
            {choices.map((b) => <option key={b.id} value={b.id}>{b.name}</option>)}
          </select>
          <span className="intake__meta intake__hint">{t.intake_teams_pick_hint}</span>
        </label>
      )}
      {loaded && mode === "own" && st && !st.configured && <p className="intake__error">{t.intake_set_teams_bot_need_creds}</p>}
      {loaded && supported && (
        <AutoSetup platform="teams" target={mode === "fresh" ? "" : botArg[0] ?? DEFAULT_BOT} defaultPublicUrl={defaultSt?.public_url ?? ""} defaultDisplayName={storedPkgName || defaultPkgName}
          port={defaultSt?.port} primary={!statusSt?.configured} startNote={switching ? t.autosetup_switching_note : undefined} ensureTarget={ensureBot} nextNote={platform ? t.autosetup_line_next_platform : t.autosetup_teams_next_desk}
          extra={onReceive && !receives ? <p className="intake__meta intake__hint" role="note">{t.autosetup_teams_receive_note}</p> : undefined} beforeStart={async () => onReceive?.()} disabled={!canEdit} onFinished={() => void reload()} onError={onError} />
      )}
      {loaded && supported && mode === "shared" && !canChoose && (
        <div className="intake__field intake__field--inline">
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!canEdit} onClick={startSwitching}>
            {t.intake_teams_own_switch}
          </button>
        </div>
      )}
      {loaded && supported && mode === "fresh" && switching && (
        <div className="intake__field intake__field--inline">
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={cancelSwitching}>
            {t.intake_teams_own_switch_cancel}
          </button>
        </div>
      )}
      <ol className="intake__lc-steps">
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">1</span>
          <div className="intake__lc-step-body">
            <details className="intake__more" open={!hasCreds}>
              <summary><strong>{t.intake_teams_step1_title}</strong></summary>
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
            </details>
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">2</span>
          <div className="intake__lc-step-body" role="group" aria-label={t.intake_teams_step2_title}>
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
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!canSave || urlBad}
                onClick={() => void saveCredentials()}>
                {t.intake_teams_save}
              </button>
              {mode !== "fresh" && (st?.has_secret || !!st?.app_id) && (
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
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">3</span>
          <div className="intake__lc-step-body">
            <details className="intake__more" open={!hasCreds}>
              <summary><strong>{t.intake_teams_step3_title}</strong></summary>
              <label className="intake__field">
                {t.intake_teams_pkg_name}
                <input value={pkgName} maxLength={30} disabled={!canEdit} onChange={(e) => { setPkgName(e.target.value); setPkgNote(null); }} />
              </label>
              <label className="intake__field">
                {t.intake_teams_pkg_desc}
                <input value={pkgDesc} maxLength={80} disabled={!canEdit} onChange={(e) => { setPkgDesc(e.target.value); setPkgNote(null); }} />
              </label>
              <div className="intake__field intake__field--inline">
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                  disabled={!canEdit || !pkgCanStore || !pkgDirty || pkgBusy} onClick={() => void savePkg()}>
                  {t.intake_teams_pkg_save}
                </button>
              </div>
              {!pkgCanStore && canEdit && <p className="intake__meta intake__hint">{t.intake_teams_pkg_save_need_bot}</p>}
              {pkgCanStore && canEdit && pkgDirty && <p className="intake__meta intake__warn">{t.intake_teams_pkg_unsaved}</p>}
              {pkgNote && (pkgNote.kind === "err"
                ? <p role="alert" className="intake__error">{pkgNote.text}</p>
                : <p role="status" className="intake__meta">{pkgNote.text}</p>)}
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
              <p className="intake__meta intake__hint">{t.intake_teams_app_delay}</p>
              <p className="intake__meta intake__hint">{t.intake_teams_after_install}</p>
              <p className="intake__meta intake__hint">{t.intake_teams_files_hint}</p>
            </details>
          </div>
        </li>
      </ol>
      <div className="intake__teams-shared" role="group" aria-label={t.intake_teams_shared_title}>
        <h6 className="intake__card-title">{t.intake_teams_shared_title}</h6>
        <p className="intake__meta intake__hint">{t.intake_teams_shared_hint}</p>
        <label className="intake__field">
          {t.intake_teams_public_url}
          <input value={publicUrl} disabled={!canEdit} placeholder={t.intake_teams_public_url_ph} onChange={(e) => setPublicUrl(e.target.value)} />
        </label>
        {urlBad && <p className="intake__error">{t.intake_teams_url_https}</p>}
        <div className="intake__field intake__field--inline">
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!canEdit || !st?.app_id || urlBad || !urlUnsaved}
            onClick={() => void saveUrlOnly()}>
            {t.intake_teams_shared_save}
          </button>
        </div>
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
        <p className="intake__meta intake__hint">{t.intake_teams_endpoint_hint.replace("{port}", String((defaultSt ?? st)?.port ?? ""))}</p>
        {statusSt && (
          <div role="group" aria-label={t.intake_teams_status_title} className="intake__meta">
            <strong>{t.intake_teams_status_title}</strong>
            <p className={statusSt.listening ? "intake__meta" : "intake__meta intake__warn"}>{statusSt.listening ? t.intake_teams_listening : platform ? t.itg_teams_not_listening : t.intake_teams_not_listening}</p>
            <p className="intake__meta">{statusSt.last_inbound_at ? t.intake_teams_last_inbound.replace("{time}", when(statusSt.last_inbound_at)) : t.intake_teams_no_inbound}</p>
            {/* 丟棄統計是全域一份，所以不管這個專案接哪個 Bot 都從 default 的狀態讀（Bot 清單的項目不帶這欄）。 */}
            {!!defaultSt?.ambiguous_dropped && defaultSt.ambiguous_dropped > 0 && (
              <p className="intake__meta intake__warn">{t.intake_teams_ambiguous.replace("{n}", String(defaultSt.ambiguous_dropped))}</p>
            )}
            {statusSt.last_reject_reason && (
              <p className="intake__meta intake__warn">
                {t.intake_teams_last_reject
                  .replace("{reason}", statusSt.last_reject_reason)
                  .replace("{time}", statusSt.last_reject_at ? when(statusSt.last_reject_at) : "—")
                  .replace("{n}", String(statusSt.reject_count))}
              </p>
            )}
          </div>
        )}
      </div>
      {supported && !platform && bots.length > 1 && (
        <details className="intake__more">
          <summary>{t.intake_teams_bots_manage}</summary>
          <BotList bots={bots} highlight={ownId} canEdit={canEdit} onChanged={async () => { await reload(); onError(null); }} />
        </details>
      )}
    </div>
  );
}

/** 「設定 → 訊息平台」的 Teams 設定：所有 Bot 的清單、新增，以及就地展開的設定。這裡建立的 Bot 不屬於任何專案。 */
export function TeamsBotsSection({ onError, onChanged }: { onError: (m: string | null) => void; onChanged: () => void }) {
  const { t } = useLocale();
  const [bots, setBots] = useState<IntakeTeamsBot[] | null>(null);
  /** 舊版 server 沒有 Bot 清單，只能設定預設的那一個。 */
  const [single, setSingle] = useState(false);
  const [openId, setOpenId] = useState<string | null>(null);
  const [name, setName] = useState<string | null>(null);

  const load = useCallback(() => intakeTeamsBots().then(setBots), []);
  useEffect(() => {
    let live = true;
    intakeTeamsBots()
      .then((l) => {
        if (!live) return;
        setBots(l);
        // 只有一個 Bot 就直接打開，不用多按一次。
        if (l.length === 1) setOpenId(l[0].id);
      })
      .catch(() => live && setSingle(true));
    return () => {
      live = false;
    };
  }, []);
  const changed = async () => {
    await load().catch(() => {});
    onChanged();
  };

  async function add() {
    const label = name?.trim();
    if (!label || !bots) return;
    try {
      const id = suggestChannelId(label, bots.map((b) => b.id));
      await intakeTeamsBotAdd(id, label);
      setName(null);
      setOpenId(id);
      onError(null);
      await changed();
    } catch (e) {
      onError(errText(e));
    }
  }

  const card = (id: string, label: string) => (
    <TeamsBotCard key={id} platform canEdit onError={onError} projectId={id} projectName={label} botId={id} onChanged={() => void changed()} />
  );
  if (single) return card(DEFAULT_BOT, "");
  if (!bots) return null;
  const opened = bots.find((b) => b.id === openId);
  return (
    <div className="intake__itg-bot-setup">
      <p className="intake__meta intake__hint">{t.itg_teams_intro}</p>
      <BotList bots={bots} highlight={openId} canEdit onChanged={changed} onOpen={(id) => setOpenId(openId === id ? null : id)} />
      <div className="intake__field intake__field--inline">
        {name === null ? (
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setName("")}>{t.itg_teams_add}</button>
        ) : (
          <>
            <input aria-label={t.itg_teams_add_name} placeholder={t.itg_teams_add_name} value={name} autoFocus onChange={(e) => setName(e.target.value)} />
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!name.trim()} onClick={() => void add()}>{t.itg_teams_create}</button>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setName(null)}>{t.intake_line_channel_cancel}</button>
          </>
        )}
      </div>
      {opened && card(opened.id, opened.name)}
    </div>
  );
}
