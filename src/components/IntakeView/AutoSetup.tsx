import { useEffect, useRef, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import {
  autosetupCancel,
  autosetupClearBrowser,
  autosetupHandBack,
  autosetupResume,
  autosetupStart,
  autosetupStatus,
  autosetupTakeOver,
  onAutoSetupState,
  type AutoSetupPlatform,
  type AutoSetupStepState,
  type AutoSetupView,
  type TeamsFeatures,
} from "../../ipc/autosetup";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));
const URL_KEY = "aiterm.autosetup.publicUrl";

function rememberedUrl(): string {
  try {
    return localStorage.getItem(URL_KEY) ?? "";
  } catch {
    return "";
  }
}

const MARK: Record<AutoSetupStepState, string> = { pending: "○", running: "◐", done: "✓", failed: "✕", needs_admin: "!" };

/**
 * 服務台 LINE 頻道／Teams Bot 的「自動設定」：準備對話框 → 進度面板（暫停時告訴使用者要做什麼）。
 * `target`：LINE 是頻道 id，Teams 是 Bot id。
 */
export function AutoSetup({ platform, target, defaultPublicUrl, defaultBotName, disabled, onFinished, onError }: {
  platform: AutoSetupPlatform;
  target: string;
  defaultPublicUrl?: string;
  defaultBotName?: string;
  disabled?: boolean;
  onFinished?: () => void;
  onError: (m: string | null) => void;
}) {
  const { t } = useLocale();
  const [view, setView] = useState<AutoSetupView | null>(null);
  const [hasProgress, setHasProgress] = useState(false);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [publicUrl, setPublicUrl] = useState(defaultPublicUrl || rememberedUrl());
  // LINE
  const [lineMode, setLineMode] = useState<"new" | "existing">("existing");
  const [account, setAccount] = useState("");
  const [category, setCategory] = useState("");
  const [provider, setProvider] = useState("");
  // Teams
  const [botName, setBotName] = useState(defaultBotName ?? "aiterm-bot");
  const [group, setGroup] = useState("rg-aiterm");
  const [newGroup, setNewGroup] = useState(true);
  const [subscription, setSubscription] = useState("");
  const [team, setTeam] = useState("");
  const [features, setFeatures] = useState<TeamsFeatures>({ thread_context: true, read_files: true, upload_files: true });

  // 父層每次重繪都會給新的函式；用 ref 才不會一直重新訂閱事件。
  const finishedRef = useRef(onFinished);
  useEffect(() => {
    finishedRef.current = onFinished;
  }, [onFinished]);

  useEffect(() => {
    let live = true;
    autosetupStatus(platform, target)
      .then((s) => {
        if (!live) return;
        setView(s.view);
        setHasProgress(s.has_progress);
      })
      .catch(() => {});
    const off = unlistenOnCleanup(
      onAutoSetupState((v) => {
        if (v.platform !== platform || v.target !== target) return;
        setView(v);
        if (v.status === "done") finishedRef.current?.();
      }),
      "autosetup://state",
    );
    return () => {
      live = false;
      off();
    };
  }, [platform, target]);

  const active = view !== null && (view.status === "running" || view.status === "paused");
  const call = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  };

  async function start(resume: boolean) {
    setBusy(true);
    try {
      if (!resume) {
        try {
          localStorage.setItem(URL_KEY, publicUrl.trim());
        } catch {
          /* 沒有儲存空間也能用 */
        }
      }
      const url = publicUrl.trim();
      const v = await autosetupStart(
        platform === "line"
          ? { platform, resume, line: { public_url: url, channel: target, provider: provider.trim(), mode: lineMode === "new" ? { kind: "new", name: account.trim(), category: category.trim() } : { kind: "existing", account: account.trim() } } }
          : { platform, resume, teams: { public_url: url, bot: target, subscription: subscription.trim(), resource_group: group.trim(), new_group: newGroup, bot_name: botName.trim(), features, team: team.trim() } },
      );
      setView(v);
      setOpen(false);
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  const perms = [
    features.thread_context || features.read_files ? "ChannelMessage.Read.All" : null,
    features.read_files ? "Files.Read.All" : null,
    features.upload_files ? "Files.ReadWrite.All" : null,
  ].filter(Boolean) as string[];
  const urlOk = publicUrl.trim().startsWith("https://");
  const ready = urlOk && (platform === "line" ? account.trim() !== "" : botName.trim() !== "" && group.trim() !== "");

  return (
    <div className="intake__autosetup" role="group" aria-label={t.autosetup_title}>
      {!active && !open && (
        <div className="intake__field intake__field--inline">
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={disabled} onClick={() => setOpen(true)}>
            {t.autosetup_button}
          </button>
          {hasProgress && (
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={disabled || busy} onClick={() => setOpen(true)}>
              {t.autosetup_resume_last}
            </button>
          )}
          <span className="intake__meta intake__hint">{platform === "line" ? t.autosetup_hint_line : t.autosetup_hint_teams}</span>
        </div>
      )}

      {open && !active && (
        <div className="intake__autosetup-form" role="dialog" aria-label={t.autosetup_prepare}>
          <strong>{t.autosetup_prepare}</strong>
          <label className="intake__field">
            {t.autosetup_public_url}
            <input aria-label={t.autosetup_public_url} placeholder="https://bot.example.com" value={publicUrl} onChange={(e) => setPublicUrl(e.target.value)} />
          </label>
          {!urlOk && <p className="intake__meta intake__warn" role="note">{t.autosetup_public_url_need}</p>}

          {platform === "line" ? (
            <>
              <div className="intake__field intake__field--inline" role="radiogroup" aria-label={t.autosetup_line_mode}>
                <label><input type="radio" name={`as-mode-${target}`} checked={lineMode === "existing"} onChange={() => setLineMode("existing")} /> {t.autosetup_line_existing}</label>
                <label><input type="radio" name={`as-mode-${target}`} checked={lineMode === "new"} onChange={() => setLineMode("new")} /> {t.autosetup_line_new}</label>
              </div>
              <label className="intake__field">
                {lineMode === "new" ? t.autosetup_line_new_name : t.autosetup_line_account}
                <input aria-label={lineMode === "new" ? t.autosetup_line_new_name : t.autosetup_line_account} value={account} onChange={(e) => setAccount(e.target.value)} />
              </label>
              {lineMode === "new" && (
                <label className="intake__field">
                  {t.autosetup_line_category}
                  <input aria-label={t.autosetup_line_category} placeholder={t.autosetup_line_category_ph} value={category} onChange={(e) => setCategory(e.target.value)} />
                </label>
              )}
              <label className="intake__field">
                {t.autosetup_line_provider}
                <input aria-label={t.autosetup_line_provider} placeholder={t.autosetup_line_provider_ph} value={provider} onChange={(e) => setProvider(e.target.value)} />
              </label>
              <p className="intake__meta intake__hint">{t.autosetup_line_provider_hint}</p>
              <p className="intake__meta intake__hint">{t.autosetup_line_will}</p>
            </>
          ) : (
            <>
              <label className="intake__field">
                {t.autosetup_teams_bot_name}
                <input aria-label={t.autosetup_teams_bot_name} value={botName} onChange={(e) => setBotName(e.target.value)} />
              </label>
              <label className="intake__field">
                {t.autosetup_teams_group}
                <input aria-label={t.autosetup_teams_group} value={group} onChange={(e) => setGroup(e.target.value)} />
              </label>
              <label className="intake__field">
                <input type="checkbox" aria-label={t.autosetup_teams_new_group} checked={newGroup} onChange={(e) => setNewGroup(e.target.checked)} /> {t.autosetup_teams_new_group}
              </label>
              <label className="intake__field">
                {t.autosetup_teams_subscription}
                <input aria-label={t.autosetup_teams_subscription} placeholder={t.autosetup_teams_subscription_ph} value={subscription} onChange={(e) => setSubscription(e.target.value)} />
              </label>
              <label className="intake__field">
                {t.autosetup_teams_team}
                <input aria-label={t.autosetup_teams_team} placeholder={t.autosetup_teams_team_ph} value={team} onChange={(e) => setTeam(e.target.value)} />
              </label>
              <fieldset className="intake__fieldset">
                <legend>{t.autosetup_teams_features}</legend>
                {(["thread_context", "read_files", "upload_files"] as const).map((k) => (
                  <label key={k} className="intake__field">
                    <input type="checkbox" aria-label={t[`autosetup_feat_${k}`]} checked={features[k]} onChange={(e) => setFeatures({ ...features, [k]: e.target.checked })} /> {t[`autosetup_feat_${k}`]}
                  </label>
                ))}
              </fieldset>
              <p className="intake__meta intake__hint" role="note">
                {t.autosetup_teams_will.replace("{bot}", botName.trim() || "—").replace("{group}", group.trim() || "—")}
                {perms.length > 0 ? ` ${t.autosetup_teams_perms.replace("{perms}", perms.join("、"))}` : ` ${t.autosetup_teams_no_perms}`}
              </p>
            </>
          )}
          <p className="intake__meta intake__hint">{t.autosetup_you_do}</p>
          <div className="intake__field intake__field--inline">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!ready || busy} onClick={() => void start(false)}>
              {t.autosetup_start}
            </button>
            {hasProgress && (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!ready || busy} onClick={() => void start(true)}>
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
              <p>{view.pause.message}</p>
              <div className="intake__field intake__field--inline">
                {view.pause.kind === "take_over" ? (
                  <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => void call(() => autosetupHandBack(platform, target))}>
                    {t.autosetup_hand_back}
                  </button>
                ) : view.pause.kind !== "waiting" ? (
                  <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => void call(() => autosetupResume(platform, target))}>
                    {t.autosetup_i_am_done}
                  </button>
                ) : null}
              </div>
            </div>
          )}
          <ol className="intake__autosetup-steps">
            {view.steps.map((s) => (
              <li key={s.id} className={`intake__autosetup-step intake__autosetup-step--${s.state}`}>
                <span aria-hidden="true">{MARK[s.state]}</span> {s.title}
                {s.state === "needs_admin" && <span className="intake__meta"> — {t.autosetup_needs_admin}</span>}
                {s.note && s.state !== "done" && <span className="intake__meta"> — {s.note}</span>}
              </li>
            ))}
          </ol>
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
