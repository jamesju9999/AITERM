import { useEffect, useRef, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeLineChannelAdd,
  intakeLineChannelRemove,
  intakeLineChannelRename,
  intakeLineChannelSetEnabled,
  intakeLineClearCredentials,
  intakeLineImageTest,
  intakeLineSetCredentials,
  intakeLineTestCredentials,
  type IntakeLineChannel,
  type IntakeLineTopChat,
  type IntakeLineUsage,
} from "../../ipc/intake";
import { AutoSetup } from "./AutoSetup";
import { suggestChannelId } from "./lineChannelId";
import { isHttpsUrl, rememberedUrl, rememberUrl } from "./publicUrl";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

function LineUsage({ usage, top, t }: { usage: IntakeLineUsage | undefined; top: IntakeLineTopChat[]; t: ReturnType<typeof useLocale>["t"] }) {
  return (
    <>
      {usage && (
        <div role="group" aria-label={t.intake_line_usage_title}>
          <p className="intake__meta">
            {usage.used === null
              ? t.intake_line_usage_unknown
              : usage.limited && usage.limit !== null
                ? t.intake_line_usage_limited.replace("{used}", String(usage.used)).replace("{limit}", String(usage.limit)).replace("{pct}", String(Math.round(usage.pct ?? 0)))
                : t.intake_line_usage_unlimited.replace("{used}", String(usage.used))}
          </p>
          {usage.warn && <p className="intake__meta intake__warn">{t.intake_line_usage_warn.replace("{pct}", String(Math.round(usage.pct ?? 0)))}</p>}
          {usage.stop_group_push && <p className="intake__meta intake__warn">{t.intake_line_usage_stop.replace("{pct}", String(Math.round(usage.pct ?? 0)))}</p>}
        </div>
      )}
      {top.length > 0 && (
        <div>
          <h5 className="intake__meta">{t.intake_line_top_title}</h5>
          <ol>
            {top.slice(0, 5).map((c) => (
              <li key={c.chat} className="intake__meta">
                {t.intake_line_top_row.replace("{name}", c.name || c.chat).replace("{reply}", String(c.reply)).replace("{push}", String(c.push)).replace("{cost}", String(c.est_cost))}
              </li>
            ))}
          </ol>
        </div>
      )}
    </>
  );
}

function StepMark({ done, t }: { done: boolean; t: { intake_line_channel_step_done: string; intake_line_channel_step_todo: string } }) {
  return done
    ? <span role="img" className="intake__lc-mark intake__lc-mark--done" aria-label={t.intake_line_channel_step_done}>✓</span>
    : <span role="img" className="intake__lc-mark intake__lc-mark--todo" aria-label={t.intake_line_channel_step_todo}>○</span>;
}

/** 服務台的專案設定：自動設定時決定由哪個專案接收這個帳號的問題。 */
export interface LineReceive {
  projects: { id: string; name: string }[];
  /** 正在設定的專案（預設選它）。 */
  current: string;
  /** 這個專案現在收訊用的官方帳號代號；沒開接收是 null。 */
  channelOf: (projectId: string) => Promise<string | null>;
  /** 讓這個專案接收這個帳號（只改這兩項設定）。 */
  assign: (projectId: string, channel: string) => Promise<void>;
}

/** 由哪個專案接收；選到的專案正在用別的帳號時先講清楚。 */
function ReceiverPicker({ receive, channel, names, value, onPick }: { receive: LineReceive; channel: string; names: Map<string, string>; value: string; onPick: (id: string) => void }) {
  const { t } = useLocale();
  const [using, setUsing] = useState<{ id: string; channel: string | null } | null>(null);
  const channelOf = useRef(receive.channelOf);
  useEffect(() => {
    channelOf.current = receive.channelOf;
  });
  useEffect(() => {
    if (!value) return;
    let live = true;
    channelOf.current(value).then((c) => live && setUsing({ id: value, channel: c })).catch(() => {});
    return () => {
      live = false;
    };
  }, [value]);
  const other = using?.id === value && using.channel && using.channel !== channel ? using.channel : null;
  return (
    <>
      <label className="intake__field">
        {t.autosetup_line_receiver}
        <select aria-label={t.autosetup_line_receiver} value={value} onChange={(e) => onPick(e.target.value)}>
          {receive.projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          <option value="">{t.autosetup_line_receiver_none}</option>
        </select>
      </label>
      <p className={`intake__meta ${!value || other ? "intake__warn" : "intake__hint"}`} role="note">
        {!value ? t.autosetup_line_receiver_none_note : other ? t.autosetup_line_receiver_switch.replaceAll("{name}", names.get(other) ?? other) : t.autosetup_line_receiver_hint}
      </p>
    </>
  );
}

function LineChannelCard({ ch, onChanged, onError, reveal, platform, port, receive, names }: { platform?: boolean; port?: number; receive?: LineReceive; names: Map<string, string>; ch: IntakeLineChannel; onChanged: () => Promise<void>; onError: (m: string | null) => void; reveal?: boolean }) {
  const { t } = useLocale();
  const isDefault = ch.id === "default";
  const [secret, setSecret] = useState("");
  const [token, setToken] = useState("");
  const [armed, setArmed] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [newName, setNewName] = useState(ch.name);
  const [copied, setCopied] = useState(false);
  const [publicUrl, setPublicUrl] = useState(rememberedUrl);
  const [receiver, setReceiver] = useState(receive?.current ?? "");
  const [testResult, setTestResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [testing, setTesting] = useState(false);
  const [imgResult, setImgResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [imgTesting, setImgTesting] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (reveal) rootRef.current?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  }, [reveal]);
  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      await onChanged();
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  };
  const channelArg = isDefault ? undefined : ch.id;
  const credsDone = ch.has_secret && ch.has_token;
  const hasProjects = (ch.projects?.length ?? 0) > 0;
  // 沒有專案接收時 AITerm 不收訊，驗證一定失敗：開始時一起打開。
  const pickReceiver = !!receive && !hasProjects;
  const base = publicUrl.trim().replace(/\/+$/, "");
  const hookUrl = isHttpsUrl(base) ? `${base}${ch.path}` : ch.path;
  const status = !ch.enabled
    ? { cls: "off", text: t.intake_line_channel_st_disabled }
    : !credsDone
      ? { cls: "warn", text: t.intake_line_channel_st_need_creds }
      : { cls: "ok", text: t.intake_line_channel_st_ready };
  return (
    <div ref={rootRef} className={`intake__card intake__line-channel-card${reveal ? " intake__lc-card--new" : ""}`} role="group" aria-label={ch.name}>
      <h5 className="intake__card-title">
        {renaming ? (
          <>
            <input aria-label={t.intake_line_channel_new_name} value={newName} onChange={(e) => setNewName(e.target.value)} />
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!newName.trim()}
              onClick={() => void run(async () => { await intakeLineChannelRename(ch.id, newName.trim()); setRenaming(false); })}>
              {t.intake_line_channel_rename_save}
            </button>
          </>
        ) : (
          <>
            {ch.name}{" "}
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => { setNewName(ch.name); setRenaming(true); }}>
              {t.intake_line_channel_rename}
            </button>
          </>
        )}
        <span className={`intake__lc-status intake__lc-status--${status.cls}`}>{status.text}</span>
        <span className="intake__lc-id">{isDefault ? t.intake_line_channel_default_tag : ch.id}</span>
      </h5>
      <label className="intake__field">
        <input type="checkbox" aria-label={t.intake_line_channel_enabled} checked={ch.enabled} onChange={(e) => void run(() => intakeLineChannelSetEnabled(ch.id, e.target.checked))} />
        {t.intake_line_channel_enabled}
      </label>
      <AutoSetup platform="line" target={ch.id} port={port} primary={!credsDone} disabled={!ch.enabled} needsForm={pickReceiver}
        nextNote={platform ? t.autosetup_line_next_platform : t.autosetup_line_next_desk}
        extra={pickReceiver ? <ReceiverPicker receive={receive} channel={ch.id} names={names} value={receiver} onPick={setReceiver} /> : undefined}
        beforeStart={async (id) => { setPublicUrl(rememberedUrl()); if (pickReceiver && receiver) await receive.assign(receiver, id); }}
        onFinished={() => void onChanged()} onError={onError} />
      <ol className="intake__lc-steps">
        <li className="intake__lc-step">
          <StepMark done={credsDone} t={t} />
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head">
              <strong>{t.intake_line_channel_step1_title}</strong>
              <span className="intake__meta intake__hint">{t.intake_line_channel_step1_hint}</span>
            </div>
            <label className="intake__field">
              {t.intake_line_secret}
              <input type="password" autoComplete="off" value={secret} placeholder={ch.has_secret ? t.intake_line_saved : ""} onChange={(e) => setSecret(e.target.value)} />
            </label>
            <label className="intake__field">
              {t.intake_line_token}
              <input type="password" autoComplete="off" value={token} placeholder={ch.has_token ? t.intake_line_saved : ""} onChange={(e) => setToken(e.target.value)} />
            </label>
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!secret.trim() && !token.trim()}
                onClick={() => void run(async () => {
                  if (channelArg) await intakeLineSetCredentials(secret, token, channelArg);
                  else await intakeLineSetCredentials(secret, token);
                  setSecret("");
                  setToken("");
                })}>
                {t.intake_line_save_creds}
              </button>
              {(ch.has_secret || ch.has_token) && (
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                  onClick={() => void run(() => (channelArg ? intakeLineClearCredentials(channelArg) : intakeLineClearCredentials()))}>
                  {t.intake_line_clear_creds}
                </button>
              )}
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                disabled={testing}
                onClick={() => {
                  setTestResult(null);
                  setTesting(true);
                  intakeLineTestCredentials(channelArg).then(setTestResult).catch((e) => setTestResult({ ok: false, message: errText(e) })).finally(() => setTesting(false));
                }}>
                {testing ? t.intake_line_testing : t.intake_line_test_creds}
              </button>
            </div>
            {testResult && (testResult.ok
              ? <div role="status" className="intake__test-result intake__test-result--ok"><span aria-hidden="true">✓</span><span>{testResult.message}</span></div>
              : <div role="alert" className="intake__test-result intake__test-result--fail"><span aria-hidden="true">✕</span><span>{testResult.message}</span></div>)}
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">→</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_line_channel_step2_title}</strong></div>
            <label className="intake__field">
              {t.autosetup_public_url}
              <input aria-label={t.autosetup_public_url} placeholder="https://bot.example.com" value={publicUrl}
                onChange={(e) => { setPublicUrl(e.target.value); setCopied(false); }}
                onBlur={() => { if (isHttpsUrl(base)) rememberUrl(base); }} />
            </label>
            <p className="intake__meta">
              <code>{hookUrl}</code>{" "}
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                onClick={() => { void navigator.clipboard.writeText(hookUrl).then(() => setCopied(true)).catch(() => {}); }}>
                {copied ? t.intake_line_channel_copied : hookUrl === ch.path ? t.intake_line_channel_copy : t.intake_line_channel_copy_url}
              </button>
            </p>
            {hookUrl === ch.path && <p className="intake__meta intake__hint">{t.intake_line_channel_path_note}</p>}
            <p className="intake__meta intake__hint">{t.intake_line_channel_step2_extra}</p>
            <p className="intake__meta intake__hint">{t.intake_line_image_test_hint}</p>
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={imgTesting}
                onClick={() => {
                  setImgResult(null);
                  setImgTesting(true);
                  intakeLineImageTest(channelArg).then(setImgResult).catch((e) => setImgResult({ ok: false, message: errText(e) })).finally(() => setImgTesting(false));
                }}>
                {imgTesting ? t.intake_line_testing : t.intake_line_image_test}
              </button>
            </div>
            {imgResult && (imgResult.ok
              ? <div role="status" className="intake__test-result intake__test-result--ok"><span aria-hidden="true">✓</span><span>{imgResult.message}</span></div>
              : <div role="alert" className="intake__test-result intake__test-result--fail"><span aria-hidden="true">✕</span><span>{imgResult.message}</span></div>)}
          </div>
        </li>
        {!platform && (
          <li className="intake__lc-step">
            <StepMark done={hasProjects} t={t} />
            <div className="intake__lc-step-body">
              <div className="intake__lc-step-head"><strong>{t.intake_line_channel_step3_title}</strong></div>
              <p className="intake__meta">
                {hasProjects ? t.intake_line_channel_projects.replace("{names}", ch.projects.join("、")) : t.intake_line_channel_step3_empty}
              </p>
              {(ch.projects_off ?? []).length > 0 && (
                <p role="alert" className="intake__error">{t.intake_line_channel_projects_off.replace("{names}", (ch.projects_off ?? []).join("、"))}</p>
              )}
            </div>
          </li>
        )}
      </ol>
      <LineUsage usage={ch.usage} top={ch.top_chats ?? []} t={t} />
      {!isDefault && (
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
          onClick={() => {
            if (!armed) { setArmed(true); return; }
            void run(() => intakeLineChannelRemove(ch.id));
          }}>
          {armed ? t.intake_action_delete_confirm : t.intake_line_channel_delete}
        </button>
      )}
    </div>
  );
}

// 同一次開啟面板內，預覽與實際建立用同一組隨機碼（純中文名稱的代號才不會預覽一個、建出另一個）
function seededRand(seed: number): () => number {
  let x = Math.floor(seed * 2147483646) + 1;
  return () => {
    x = (x * 48271) % 2147483647;
    return x / 2147483647;
  };
}

/**
 * 所有 LINE 官方帳號：新增、填憑證、測試。服務台的專案設定與「設定 → 訊息平台」共用同一份清單。
 * `platform`：在訊息平台裡，不提「哪個專案接收問題」（那裡不需要專案）。
 */
export function LineChannelsSection({ channels, onChanged, onError, platform, port, receive }: { platform?: boolean; /** AITerm 收訊息的埠。 */ port?: number; receive?: LineReceive; channels: IntakeLineChannel[]; onChanged: () => Promise<void>; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  const [newId, setNewId] = useState("");
  const [newName, setNewName] = useState("");
  const [addError, setAddError] = useState<string | null>(null);
  const [revealId, setRevealId] = useState<string | null>(null);
  const [seed, setSeed] = useState(() => Math.random());
  const existing = channels.map((c) => c.id);
  const names = new Map(channels.map((c) => [c.id, c.name]));
  const typedId = newId.trim();
  // 預覽用的代號：沒填名稱時顯示佔位；自動產生的結果在按下建立時才定案（中文名稱含隨機碼）
  const previewId = typedId || (newName.trim() ? suggestChannelId(newName, existing, seededRand(seed)) : "<代號>");
  const close = () => { setSeed(Math.random()); setOpen(false); setNewId(""); setNewName(""); setAddError(null); };
  async function add() {
    const name = newName.trim();
    const id = typedId || suggestChannelId(name, existing, seededRand(seed));
    try {
      await intakeLineChannelAdd(id, name);
      await onChanged();
      onError(null);
      close();
      setRevealId(id);
    } catch (e) {
      setAddError(errText(e));
    }
  }
  return (
    <div>
      <h4 className="intake__group-title">{t.intake_line_channels_title}</h4>
      <p className="intake__meta intake__hint intake__lc-intro">{platform ? t.itg_line_intro : t.intake_line_channels_intro}</p>
      <div className="intake__lc-addrow">
        <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" aria-expanded={open}
          onClick={() => (open ? close() : setOpen(true))}>
          {t.intake_line_channel_add_btn}
        </button>
      </div>
      {open && (
        <div className="intake__lc-panel intake__line-channel-card" role="group" aria-label={t.intake_line_channel_add_btn}>
          <label className="intake__field">
            {t.intake_line_channel_new_name}
            <input value={newName} placeholder={t.intake_line_channel_name_ph} autoFocus onChange={(e) => { setNewName(e.target.value); setAddError(null); }} />
          </label>
          <p className="intake__meta intake__hint">{t.intake_line_channel_path_preview.replace("{path}", `/line/webhook/${previewId}`)}</p>
          <details className="intake__lc-adv">
            <summary>{t.intake_line_channel_advanced}</summary>
            <label className="intake__field">
              {t.intake_line_channel_new_id}
              <input value={newId} maxLength={32} placeholder={t.intake_line_channel_id_ph} onChange={(e) => { setNewId(e.target.value); setAddError(null); }} />
            </label>
            <p className="intake__meta intake__hint">{t.intake_line_channel_hint_id}</p>
          </details>
          {addError && <p role="alert" className="intake__error">{addError}</p>}
          <div className="intake__field intake__field--inline">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!newName.trim()} onClick={() => void add()}>
              {t.intake_line_channel_create}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={close}>
              {t.intake_line_channel_cancel}
            </button>
          </div>
        </div>
      )}
      {channels.map((c) => <LineChannelCard key={c.id} ch={c} onChanged={onChanged} onError={onError} reveal={c.id === revealId} platform={platform} port={port} receive={receive} names={names} />)}
    </div>
  );
}
