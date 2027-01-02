import { useEffect, useRef, useState, type ReactNode } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { save } from "@tauri-apps/plugin-dialog";
import { writeBinaryFile } from "../../ipc/fs";
import { intakeTeamsManifest } from "../../ipc/intake";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import {
  autosetupCancel,
  autosetupCheckUrl,
  autosetupClearBrowser,
  autosetupHandBack,
  autosetupHandOver,
  autosetupPreflight,
  autosetupResume,
  autosetupStart,
  autosetupStatus,
  autosetupTakeOver,
  onAutoSetupState,
  type AutoSetupPlatform,
  type AutoSetupReady,
  type AutoSetupSaved,
  type AutoSetupStepState,
  type AutoSetupUrlCheck,
  type AutoSetupView,
  type LineSetupOptions,
  type TeamsFeatures,
  type TeamsSetupOptions,
} from "../../ipc/autosetup";
import { isHttpsUrl, rememberedUrl, rememberUrl } from "./publicUrl";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

/** 名稱與網址照使用者打的存：macOS 會自動把第一個字母改成大寫。 */
const VERBATIM = { autoCapitalize: "off", autoCorrect: "off", spellCheck: false } as const;
const MARK: Record<AutoSetupStepState, string> = { pending: "○", running: "◐", done: "✓", failed: "✕", needs_admin: "!" };

/**
 * 服務台 LINE 頻道／Teams Bot 的「自動設定」：準備對話框 → 進度面板（暫停時告訴使用者要做什麼）。
 * `target`：LINE 是頻道 id，Teams 是 Bot id；還沒有 Bot 時是空字串，按「開始」才用 `ensureTarget` 建立。
 */
export function AutoSetup({ platform, target, defaultPublicUrl, defaultDisplayName, port, primary, startNote, extra, needsForm, nextNote, ensureTarget, beforeStart, disabled, onFinished, onError }: {
  platform: AutoSetupPlatform;
  target: string;
  defaultPublicUrl?: string;
  /** 在 Teams 顯示的名稱的預設值。 */
  defaultDisplayName?: string;
  /** AITerm 收訊息的埠，寫在公開網址的說明裡。 */
  port?: number;
  /** 還沒設定好：用主要按鈕，並說明也可以自己一步一步設定。 */
  primary?: boolean;
  /** 按開始前要先知道的事。 */
  startNote?: string;
  /** 準備表單裡的其他欄位（例如由哪個專案接收）。 */
  extra?: ReactNode;
  /** 續做前還有東西要選：先開表單，不直接開始。 */
  needsForm?: boolean;
  /** 全部完成後要做的下一步。 */
  nextNote?: string;
  ensureTarget?: () => Promise<string>;
  /** 按下開始、真的開始之前（例如打開專案的接收）。 */
  beforeStart?: (target: string) => Promise<void>;
  disabled?: boolean;
  onFinished?: () => void;
  onError: (m: string | null) => void;
}) {
  const { t } = useLocale();
  const [view, setView] = useState<AutoSetupView | null>(null);
  const [saved, setSaved] = useState<AutoSetupSaved | null>(null);
  const [ready, setReady] = useState<AutoSetupReady | null>(null);
  const [readyErr, setReadyErr] = useState<string | null>(null);
  const [urlCheck, setUrlCheck] = useState<(AutoSetupUrlCheck & { url: string }) | null>(null);
  const [copied, setCopied] = useState(false);
  const [pkgSaved, setPkgSaved] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [publicUrl, setPublicUrl] = useState(defaultPublicUrl || rememberedUrl());
  // LINE
  const [lineMode, setLineMode] = useState<"new" | "existing">("existing");
  const [account, setAccount] = useState("");
  const [category, setCategory] = useState("");
  const [provider, setProvider] = useState("");
  const [quiet, setQuiet] = useState<boolean | null>(null);
  // Teams
  const [botName, setBotName] = useState<string | null>(null);
  const [suffix] = useState(() => String(1000 + Math.floor(Math.random() * 9000)));
  const [displayName, setDisplayName] = useState<string | null>(null);
  const [group, setGroup] = useState("rg-aiterm");
  const [newGroup, setNewGroup] = useState(true);
  const [subscription, setSubscription] = useState("");
  const [team, setTeam] = useState("");
  const [features, setFeatures] = useState<TeamsFeatures>({ thread_context: false, read_files: false, upload_files: false });

  // 父層每次重繪都會給新的函式；用 ref 才不會一直重新訂閱事件。
  const finishedRef = useRef(onFinished);
  const testedRef = useRef(false);
  useEffect(() => {
    finishedRef.current = onFinished;
  }, [onFinished]);

  useEffect(() => {
    let live = true;
    if (!target) return;
    const load = () =>
      autosetupStatus(platform, target).then((r) => {
        if (live) setSaved(r);
        return r;
      });
    load()
      // 剛按「開始」建立 Bot 時 target 才從空的變成真的：這時查到的舊狀態不能蓋掉已經開始的畫面。
      .then((r) => live && setView((cur) => r.view ?? (cur?.target === target ? cur : null)))
      .catch(() => {});
    const off = unlistenOnCleanup(
      onAutoSetupState((v) => {
        if (v.platform !== platform || v.target !== target) return;
        setView(v);
        // 憑證存好、測過就讓下面的手動步驟跟著更新，不用等全部完成。
        const tested = v.steps.some((s) => s.id === "test" && s.state === "done");
        if (v.status === "done" || (tested && !testedRef.current)) finishedRef.current?.();
        testedRef.current = tested;
        if (v.status === "done" || v.status === "cancelled") load().catch(() => {});
      }),
      "autosetup://state",
    );
    return () => {
      live = false;
      off();
    };
  }, [platform, target]);

  const url = publicUrl.trim();
  const urlOk = isHttpsUrl(url);
  useEffect(() => {
    if (!open) return;
    let live = true;
    autosetupPreflight()
      .then((r) => live && setReady(r))
      .catch((e) => live && setReadyErr(errText(e)));
    return () => {
      live = false;
    };
  }, [open]);
  useEffect(() => {
    if (!open || !urlOk) return;
    let live = true;
    const timer = setTimeout(() => {
      autosetupCheckUrl(platform, url)
        .then((r) => live && setUrlCheck({ ...r, url }))
        .catch((e) => live && setUrlCheck({ state: "unreachable", message: errText(e), url }));
    }, 600);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [open, platform, url, urlOk]);

  const active = view !== null && (view.status === "running" || view.status === "paused");
  const call = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  };

  const hasProgress = !!saved?.has_progress;
  // 新帳號沒有客人在看，預設關；現有帳號正在用，預設不動。
  const silence = quiet ?? lineMode === "new";
  const shownName = displayName ?? (defaultDisplayName?.trim() || t.intake_teams_pkg_default_name);
  // Azure Bot 名稱全球不能重複，所以預設值後面加 4 位數字。
  const handle = botName ?? `aiterm-${target && target !== "default" ? target : "bot"}-${suffix}`;

  async function start(resume: boolean) {
    setBusy(true);
    try {
      if (!resume) rememberUrl(url);
      const id = target || (await ensureTarget?.()) || "";
      await beforeStart?.(id);
      const prev = resume ? saved?.options : null;
      const line = (prev as LineSetupOptions | null) ?? { public_url: url, channel: id, provider: provider.trim(), quiet: silence, mode: lineMode === "new" ? { kind: "new" as const, name: account.trim(), category: category.trim() } : { kind: "existing" as const, account: account.trim() } };
      const teams = (prev as TeamsSetupOptions | null) ?? {
        public_url: url, bot: id, subscription: subscription.trim(), resource_group: group.trim(), new_group: newGroup,
        bot_name: handle.trim(), display_name: shownName.trim(), features, team: team.trim(),
      };
      const v = await autosetupStart(platform === "line" ? { platform, resume, line } : { platform, resume, teams });
      setView(v);
      setOpen(false);
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  /** 記得上次填的內容就直接續做；舊的進度檔沒有，要再填一次。 */
  const resumeLast = () => (saved?.options && !needsForm ? void start(true) : setOpen(true));

  const perms = [
    features.thread_context || features.read_files ? "ChannelMessage.Read.All" : null,
    features.read_files ? "Files.Read.All" : null,
    features.upload_files ? "Files.ReadWrite.All" : null,
  ].filter(Boolean) as string[];
  const filled = urlOk && (platform === "line" ? lineMode === "existing" || account.trim() !== "" : handle.trim() !== "" && shownName.trim() !== "" && group.trim() !== "");
  const canStart = filled && !busy && ready?.ai.ok !== false && ready?.browser.ok !== false;
  const check = urlCheck?.url === url ? urlCheck : null;

  // 要請管理員做的事：還沒同意的權限、還沒裝的 App。
  const waitingAdmin = (id: string) => view?.steps.some((s) => s.id === id && (s.state === "needs_admin" || (!!view.pause?.can_hand_over && (s.state === "running" || s.state === "failed")))) ?? false;
  const needConsent = waitingAdmin("admin_consent");
  const needUpload = waitingAdmin("upload_app");
  const appName = view?.facts.display_name || shownName;
  const adminNote = [
    t.autosetup_admin_intro.replace("{name}", appName),
    needConsent ? t.autosetup_admin_consent.replace("{app}", view?.facts.app_id ?? "—").replace("{perms}", view?.facts.graph_permissions ?? "—") : "",
    needUpload ? t.autosetup_admin_upload : "",
  ].filter(Boolean).join("\n");

  async function downloadPackage() {
    await call(async () => {
      const bytes = await intakeTeamsManifest(appName, appName, t.intake_teams_pkg_default_desc, null, ...(target && target !== "default" ? [target] : []));
      const path = await save({ defaultPath: "aiterm-teams-app.zip", filters: [{ name: "Zip", extensions: ["zip"] }] });
      if (!path) return;
      await writeBinaryFile(path, bytes);
      setPkgSaved(path);
    });
  }

  const readyRow = (label: string, r: { ok: boolean; message: string } | undefined) => (
    <li className={r && !r.ok ? "intake__error" : undefined}>
      <span aria-hidden="true">{r ? (r.ok ? "✓" : "✕") : "○"}</span> {label}
      {!r && !readyErr && ` — ${t.autosetup_checking}`}
      {r && !r.ok && ` — ${r.message}`}
    </li>
  );

  return (
    <div className="intake__autosetup" role="group" aria-label={t.autosetup_title}>
      {!active && !open && (
        <div className="intake__field intake__field--inline">
          <button type="button" className={`aiterm-btn aiterm-btn--${primary && !hasProgress ? "primary" : "secondary"} aiterm-btn--sm`} disabled={disabled} onClick={() => setOpen(true)}>
            {t.autosetup_button}
          </button>
          {hasProgress && (
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={disabled || busy} onClick={resumeLast}>
              {t.autosetup_resume_last}
            </button>
          )}
          <span className="intake__meta intake__hint">{platform === "line" ? t.autosetup_hint_line : t.autosetup_hint_teams}</span>
          {primary && <span className="intake__meta intake__hint">{t.autosetup_or_manual}</span>}
        </div>
      )}

      {open && !active && (
        <div className="intake__autosetup-form" role="dialog" aria-label={t.autosetup_prepare}>
          <strong>{t.autosetup_prepare}</strong>
          <ul className="intake__autosetup-ready" aria-label={t.autosetup_ready_title}>
            {readyRow(t.autosetup_ready_ai, ready?.ai)}
            {readyRow(t.autosetup_ready_browser, ready?.browser)}
            {platform === "line" && <li><span aria-hidden="true">•</span> {t.autosetup_ready_line}</li>}
            {platform === "teams" && <li><span aria-hidden="true">•</span> {t.autosetup_ready_azure}</li>}
            {platform === "teams" && <li><span aria-hidden="true">•</span> {t.autosetup_ready_admin}</li>}
            <li><span aria-hidden="true">•</span> {t.autosetup_ready_present}</li>
          </ul>
          {readyErr && <p className="intake__error">{readyErr}</p>}
          <label className="intake__field">
            {t.autosetup_public_url}
            <input {...VERBATIM} aria-label={t.autosetup_public_url} placeholder="https://bot.example.com" value={publicUrl} onChange={(e) => setPublicUrl(e.target.value)} />
          </label>
          {!urlOk && <p className="intake__meta intake__warn" role="note">{t.autosetup_public_url_need}</p>}
          <p className="intake__meta intake__hint">{t.autosetup_public_url_what}{port ? t.autosetup_public_url_port.replace("{port}", String(port)) : ""}</p>
          {urlOk && <p className={`intake__meta${check && check.state !== "ok" ? " intake__warn" : ""}`} role="status" aria-label={t.autosetup_url_check}>{check ? `${check.state === "ok" ? "✓ " : ""}${check.message}` : t.autosetup_url_checking}</p>}

          {platform === "line" ? (
            <>
              <div className="intake__field intake__field--inline" role="radiogroup" aria-label={t.autosetup_line_mode}>
                <label><input type="radio" name={`as-mode-${target}`} checked={lineMode === "existing"} onChange={() => setLineMode("existing")} /> {t.autosetup_line_existing}</label>
                <label><input type="radio" name={`as-mode-${target}`} checked={lineMode === "new"} onChange={() => setLineMode("new")} /> {t.autosetup_line_new}</label>
              </div>
              <label className="intake__field">
                {lineMode === "new" ? t.autosetup_line_new_name : t.autosetup_line_account}
                <input aria-label={lineMode === "new" ? t.autosetup_line_new_name : t.autosetup_line_account} placeholder={lineMode === "new" ? undefined : t.autosetup_line_account_ph} value={account} onChange={(e) => setAccount(e.target.value)} />
              </label>
              {lineMode === "new" && (
                <label className="intake__field">
                  {t.autosetup_line_category}
                  <input aria-label={t.autosetup_line_category} placeholder={t.autosetup_line_category_ph} value={category} onChange={(e) => setCategory(e.target.value)} />
                </label>
              )}
              <label className="intake__field">
                <input type="checkbox" aria-label={t.autosetup_line_quiet} checked={silence} onChange={(e) => setQuiet(e.target.checked)} /> {t.autosetup_line_quiet}
              </label>
              <p className={`intake__meta ${silence && lineMode === "existing" ? "intake__warn" : "intake__hint"}`}>{silence ? (lineMode === "existing" ? t.autosetup_line_quiet_live : t.autosetup_line_quiet_on) : t.autosetup_line_quiet_off}</p>
              <details className="intake__more">
                <summary>{t.autosetup_advanced}</summary>
                <label className="intake__field">
                  {t.autosetup_line_provider}
                  <input {...VERBATIM} aria-label={t.autosetup_line_provider} placeholder={t.autosetup_line_provider_ph} value={provider} onChange={(e) => setProvider(e.target.value)} />
                </label>
                <p className="intake__meta intake__hint">{t.autosetup_line_provider_hint}</p>
              </details>
              <p className="intake__meta intake__hint">{t.autosetup_line_will}</p>
            </>
          ) : (
            <>
              <label className="intake__field">
                {t.autosetup_teams_display_name}
                <input aria-label={t.autosetup_teams_display_name} maxLength={30} value={shownName} onChange={(e) => setDisplayName(e.target.value)} />
              </label>
              <fieldset className="intake__fieldset">
                <legend>{t.autosetup_teams_features}</legend>
                <p className="intake__meta intake__hint">{t.autosetup_teams_features_hint}</p>
                {(["thread_context", "read_files", "upload_files"] as const).map((k) => (
                  <label key={k} className="intake__field">
                    <input type="checkbox" aria-label={t[`autosetup_feat_${k}`]} checked={features[k]} onChange={(e) => setFeatures({ ...features, [k]: e.target.checked })} /> {t[`autosetup_feat_${k}`]} <span className="intake__tab-chip">{t.autosetup_needs_consent}</span>
                  </label>
                ))}
              </fieldset>
              <details className="intake__more">
                <summary>{t.autosetup_advanced}</summary>
                <label className="intake__field">
                  {t.autosetup_teams_bot_name}
                  <input {...VERBATIM} aria-label={t.autosetup_teams_bot_name} value={handle} onChange={(e) => setBotName(e.target.value)} />
                </label>
                <label className="intake__field">
                  {t.autosetup_teams_group}
                  <input {...VERBATIM} aria-label={t.autosetup_teams_group} value={group} onChange={(e) => setGroup(e.target.value)} />
                </label>
                <label className="intake__field">
                  <input type="checkbox" aria-label={t.autosetup_teams_new_group} checked={newGroup} onChange={(e) => setNewGroup(e.target.checked)} /> {t.autosetup_teams_new_group}
                </label>
                <label className="intake__field">
                  {t.autosetup_teams_subscription}
                  <input {...VERBATIM} aria-label={t.autosetup_teams_subscription} placeholder={t.autosetup_teams_subscription_ph} value={subscription} onChange={(e) => setSubscription(e.target.value)} />
                </label>
                <label className="intake__field">
                  {t.autosetup_teams_team}
                  <input {...VERBATIM} aria-label={t.autosetup_teams_team} placeholder={t.autosetup_teams_team_ph} value={team} onChange={(e) => setTeam(e.target.value)} />
                </label>
              </details>
              <p className="intake__meta intake__hint" role="note">
                {t.autosetup_teams_will.replace("{bot}", handle.trim() || "—").replace("{group}", group.trim() || "—")}
                {perms.length > 0 ? ` ${t.autosetup_teams_perms.replace("{perms}", perms.join("、"))}` : ` ${t.autosetup_teams_no_perms}`}
              </p>
            </>
          )}
          {extra}
          <p className="intake__meta intake__hint">{t.autosetup_you_do}</p>
          {startNote && <p className="intake__meta intake__warn" role="note">{startNote}</p>}
          {hasProgress && <p className="intake__meta intake__hint">{t.autosetup_restart_hint}</p>}
          <div className="intake__field intake__field--inline">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!canStart} onClick={() => void start(false)}>
              {t.autosetup_start}
            </button>
            {hasProgress && (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || (!saved?.options && !canStart)} onClick={() => void start(true)}>
                {t.autosetup_resume_last}
              </button>
            )}
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setOpen(false)}>
              {t.autosetup_close}
            </button>
          </div>
        </div>
      )}

      {view && (
        <div className={`intake__autosetup-panel intake__autosetup-panel--${view.status}`} role="status" aria-label={t.autosetup_progress}>
          <div className="intake__mailcard-head">
            <strong>{t.autosetup_progress}</strong>
            <span className="intake__tab-chip">{t[`autosetup_status_${view.status}`]}</span>
          </div>
          {view.activity && <p className="intake__meta">{view.activity}</p>}
          {view.pause && (
            <div className="intake__autosetup-pause" role="alert">
              <strong>{view.pause.kind === "waiting" ? t.autosetup_turn_waiting.replace("{platform}", platform === "line" ? "LINE" : "Teams") : t.autosetup_turn_yours}</strong>
              <p className="intake__autosetup-message">{view.pause.message}</p>
              {view.pause.kind === "login" && <p className="intake__meta">{t.autosetup_turn_login}</p>}
              {view.pause.kind === "human" && <p className="intake__meta">{t.autosetup_turn_human}</p>}
              {view.pause.kind === "confirm" && <p className="intake__meta">{t.autosetup_turn_confirm}</p>}
              <div className="intake__field intake__field--inline">
                {view.pause.kind === "take_over" ? (
                  <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => void call(() => autosetupHandBack(platform, target))}>
                    {t.autosetup_hand_back}
                  </button>
                ) : view.pause.kind !== "waiting" ? (
                  <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => void call(() => autosetupResume(platform, target))}>
                    {view.pause.kind === "confirm" ? t.autosetup_agree : t.autosetup_i_am_done}
                  </button>
                ) : null}
                {view.pause.can_hand_over && (
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void call(() => autosetupHandOver(platform, target))}>
                    {view.pause.kind === "waiting" ? t.autosetup_finish_later : t.autosetup_hand_over}
                  </button>
                )}
              </div>
            </div>
          )}
          <ol className="intake__autosetup-steps">
            {view.steps.map((s) => (
              <li key={s.id} className={`intake__autosetup-step intake__autosetup-step--${s.state}`}>
                <span aria-hidden="true">{MARK[s.state]}</span> {s.title}
                {s.state === "needs_admin" && s.id !== "first_message" && <span className="intake__meta"> — {t.autosetup_needs_admin}</span>}
                {s.note && s.state !== "done" && <span className="intake__meta"> — {s.note}</span>}
              </li>
            ))}
          </ol>
          {platform === "teams" && view.steps.some((s) => s.id === "first_message" && (s.state === "running" || s.state === "needs_admin")) && (
            <p className="intake__meta" role="note">{t.intake_teams_app_delay}</p>
          )}
          {(needConsent || needUpload) && (
            <div className="intake__autosetup-admin" role="group" aria-label={t.autosetup_admin_title}>
              <strong>{t.autosetup_admin_title}</strong>
              <p className="intake__meta intake__autosetup-message">{adminNote}</p>
              {needUpload && <p className="intake__meta">{t.autosetup_admin_self}</p>}
              <div className="intake__field intake__field--inline">
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void navigator.clipboard.writeText(adminNote).then(() => setCopied(true)).catch((e) => onError(errText(e)))}>
                  {copied ? t.intake_teams_copied : t.autosetup_admin_copy}
                </button>
                {needUpload && (
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void downloadPackage()}>
                    {t.autosetup_admin_download}
                  </button>
                )}
              </div>
              {pkgSaved && <p role="status" className="intake__meta">{t.intake_teams_pkg_saved.replace("{path}", pkgSaved)}</p>}
            </div>
          )}
          {view.status === "done" && hasProgress && <p className="intake__meta">{platform === "line" ? t.autosetup_unfinished_line : t.autosetup_unfinished_hint}</p>}
          {view.status === "done" && !hasProgress && nextNote && <p className="intake__meta" role="note"><strong>{t.autosetup_next}</strong>{nextNote}</p>}
          {view.notes.length > 0 && (
            <ul className="intake__autosetup-notes">
              {view.notes.map((n, i) => <li key={i}>{n}</li>)}
            </ul>
          )}
          <div className="intake__field intake__field--inline">
            {active && view.status === "running" && (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void call(() => autosetupTakeOver(platform, target))}>
                {t.autosetup_take_over}
              </button>
            )}
            {active && (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void call(() => autosetupCancel(platform, target))}>
                {t.autosetup_cancel}
              </button>
            )}
            {!active && (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void call(() => autosetupClearBrowser(platform))}>
                {t.autosetup_clear_browser}
              </button>
            )}
          </div>
          {view.status === "done" && <p className="intake__meta intake__hint">{t.autosetup_clear_browser_hint}</p>}
          {view.status === "cancelled" && <p className="intake__meta">{t.autosetup_cancelled_hint}</p>}
        </div>
      )}
    </div>
  );
}
