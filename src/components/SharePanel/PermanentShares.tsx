import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import {
  permanentShareBind,
  permanentShareKey,
  permanentShareList,
  permanentShareRemove,
  permanentShareRotate,
  permanentShareSave,
  permanentShareSetPort,
  type PermanentShare,
  type PermanentStatus,
} from "../../ipc/permanentShare";
import { onShareViewersChanged, shareKick, shareRevokeControl } from "../../ipc/share";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { useShareTabTitles } from "../../lib/shareTabTitles";

interface Props {
  /** 這個分頁的 PTY。 */
  sessionId: string;
  /** 這個分頁的分享識別碼；還沒用過永久分享的分頁沒有。 */
  shareKey?: string;
  /** 替這個分頁記下識別碼（會跟著分頁存檔）。 */
  onShareKey: (key: string) => void;
}

type Target = "tab" | "new" | "other";

interface Draft {
  id?: string;
  name: string;
  target: Target;
  /** 編輯別的分頁的連線時，原本連到的分頁。 */
  otherKey: string | null;
  control: boolean;
  viewerSize: boolean;
}

const BTN = "aiterm-btn aiterm-btn--secondary aiterm-btn--sm";

/** 分享面板裡的「永久連線」：固定位址＋金鑰，連進來不用核准。 */
export function PermanentShares({ sessionId, shareKey, onShareKey }: Props) {
  const { t } = useLocale();
  const titles = useShareTabTitles();
  const [status, setStatus] = useState<PermanentStatus | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [port, setPort] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  /** 剪貼簿寫不進去時，改成顯示出來讓使用者自己選取。 */
  const [shown, setShown] = useState<{ id: string; key: string } | null>(null);
  /** 等第二次點擊確認的動作。 */
  const [confirming, setConfirming] = useState<string | null>(null);

  const refresh = useCallback(async (retry = false) => {
    try {
      setStatus(await permanentShareList(retry));
    } catch (e) {
      setError(String(e));
    }
  }, []);
  useEffect(() => {
    void refresh(true);
    return unlistenOnCleanup(onShareViewersChanged(() => void refresh()), "share://viewers-changed");
  }, [refresh]);

  async function run(action: () => Promise<unknown>): Promise<boolean> {
    setError(null);
    setConfirming(null);
    let ok = true;
    try {
      await action();
    } catch (e) {
      ok = false;
      const msg = String(e);
      setError(
        msg.includes("bad_port") ? t.perm_share_bad_port
        : t.perm_share_failed.replace("{error}", () => msg),
      );
    }
    await refresh();
    return ok;
  }

  async function copy(what: string, text: string): Promise<boolean> {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      return false;
    }
    setCopied(what);
    window.setTimeout(() => setCopied((c) => (c === what ? null : c)), 1500);
    return true;
  }

  async function copyKey(id: string) {
    await run(async () => {
      const key = await permanentShareKey(id);
      setShown((await copy(`key:${id}`, key)) ? null : { id, key });
    });
  }

  function targetOf(s: PermanentShare): Target {
    if (s.tabKey === null) return "new";
    return s.tabKey === shareKey ? "tab" : "other";
  }

  function targetText(tabKey: string | null): string {
    if (tabKey === null) return t.perm_share_target_new;
    if (tabKey === shareKey) return t.perm_share_target_tab;
    const name = titles.get(tabKey);
    return name === undefined ? t.perm_share_target_other : t.perm_share_target_named.replace("{name}", () => name);
  }

  /** 這個分頁的識別碼。先報到再存，存完重讀清單時才不會被當成沒開著。 */
  async function thisTab(): Promise<string> {
    const key = shareKey ?? crypto.randomUUID();
    if (!shareKey) onShareKey(key);
    await permanentShareBind(key, sessionId);
    return key;
  }

  async function save(d: Draft) {
    const ok = await run(async () => {
      const tabKey = d.target === "tab" ? await thisTab() : d.target === "other" ? d.otherKey : null;
      await permanentShareSave({ id: d.id, name: d.name, tabKey, control: d.control, viewerSize: d.viewerSize });
    });
    if (ok) setDraft(null);
  }

  async function savePort(value: string) {
    const ok = await run(async () => {
      const n = Number(value);
      if (!Number.isInteger(n) || n < 1024 || n > 65535) throw new Error("bad_port");
      await permanentShareSetPort(n);
    });
    if (ok) setPort(null);
  }

  /** 會讓人斷線的動作要點兩次。`window.confirm` 在 Tauri 裡不能用。 */
  function confirmButton(id: string, label: string, action: () => Promise<unknown>) {
    const asking = confirming === id;
    return (
      <button
        className={`${BTN} ${asking ? "aiterm-share__danger" : ""}`}
        onClick={() => (asking ? void run(action) : setConfirming(id))}
      >
        {asking ? t.perm_share_confirm : label}
      </button>
    );
  }

  const address = status && (status.lanAddress ? `${status.lanAddress}:${status.port}` : `${status.port}`);
  const controls = draft && (draft.target === "new" || draft.control);

  return (
    <section className="aiterm-share__perm" aria-label={t.perm_share_title}>
      <div className="aiterm-share__row">
        <strong className="aiterm-share__addr-title">{t.perm_share_title}</strong>
        {!draft && (
          <button
            className={BTN}
            onClick={() => setDraft({ name: "", target: "tab", otherKey: null, control: false, viewerSize: false })}
          >
            {t.perm_share_add}
          </button>
        )}
      </div>
      <div className="aiterm-share__empty">{t.perm_share_intro}</div>

      {status && status.items.length > 0 && (
        <div className="aiterm-share__row">
          <span className="aiterm-share__label">{t.share_panel_address}</span>
          {port === null ? (
            <>
              <span className="aiterm-share__addr">{address}</span>
              <button className={BTN} onClick={() => void copy("address", address!)}>
                {copied === "address" ? t.share_panel_copied : t.share_panel_copy}
              </button>
              <button className={BTN} onClick={() => setPort(String(status.port))}>{t.perm_share_port_edit}</button>
            </>
          ) : (
            <form
              className="aiterm-share__port"
              onSubmit={(e) => { e.preventDefault(); void savePort(port); }}
            >
              <input
                aria-label={t.perm_share_port}
                inputMode="numeric"
                value={port}
                autoFocus
                onChange={(e) => setPort(e.target.value)}
              />
              <button className={BTN} type="submit">{t.perm_share_save}</button>
              <button className={BTN} type="button" onClick={() => setPort(null)}>{t.perm_share_cancel}</button>
            </form>
          )}
        </div>
      )}
      {status?.error && (
        <div className="aiterm-share__error" role="alert">
          {t.perm_share_port_failed.replace("{port}", String(status.port)).replace("{error}", () => status.error!)}
        </div>
      )}
      {error && <div className="aiterm-share__error" role="alert">{error}</div>}

      {status?.items.map((s) => draft?.id === s.id ? null : (
        <div key={s.id} className="aiterm-share__item" role="group" aria-label={s.name}>
          <div className="aiterm-share__item-name">{s.name}</div>
          <div className="aiterm-share__viewer-mode">
            {targetText(s.tabKey)}・{s.control ? t.perm_share_control : t.perm_share_view_only}
          </div>
          {!s.hasKey && (
            <div className="aiterm-share__error">
              {s.keyError ? t.perm_share_keychain.replace("{error}", () => s.keyError!) : t.perm_share_no_key}
            </div>
          )}
          {s.offline && (
            <div className="aiterm-share__error">
              {t.perm_share_offline}{" "}
              <button
                className={BTN}
                onClick={() =>
                  void run(async () =>
                    permanentShareSave({ id: s.id, name: s.name, tabKey: await thisTab(), control: s.control, viewerSize: s.viewerSize }),
                  )
                }
              >
                {t.perm_share_use_this_tab}
              </button>
            </div>
          )}
          {s.viewers.map((v) => (
            <div key={v.viewerId} className="aiterm-share__viewer">
              <span className="aiterm-share__viewer-name">● {v.displayName}</span>
              <span className="aiterm-share__viewer-mode">
                {v.mode === "control" ? t.share_panel_mode_control : t.share_panel_mode_read_only}
              </span>
              {v.mode === "control" && (
                <button className={BTN} onClick={() => void run(() => shareRevokeControl(s.sessionId!))}>
                  {t.share_panel_revoke_control}
                </button>
              )}
              <button className={BTN} onClick={() => void run(() => shareKick(s.sessionId!, v.viewerId))}>
                {t.share_panel_kick}
              </button>
            </div>
          ))}
          {shown?.id === s.id && (
            <input
              className="aiterm-share__key"
              aria-label={t.perm_share_key}
              readOnly
              value={shown.key}
              onFocus={(e) => e.target.select()}
            />
          )}
          <div className="aiterm-share__actions">
            {s.hasKey && (
              <button className={BTN} onClick={() => void copyKey(s.id)}>
                {copied === `key:${s.id}` ? t.share_panel_copied : t.perm_share_copy_key}
              </button>
            )}
            <button
              className={BTN}
              onClick={() => {
                setConfirming(null);
                setDraft({
                  id: s.id, name: s.name, target: targetOf(s), otherKey: s.tabKey,
                  control: s.control, viewerSize: s.viewerSize,
                });
              }}
            >
              {t.perm_share_edit}
            </button>
            {!s.keyError && confirmButton(`rotate:${s.id}`, t.perm_share_rotate, () => permanentShareRotate(s.id))}
            {confirmButton(`remove:${s.id}`, t.perm_share_remove, () => permanentShareRemove(s.id))}
          </div>
        </div>
      ))}

      {draft && (
        <form
          className="aiterm-share__item aiterm-share__form"
          onSubmit={(e) => { e.preventDefault(); void save(draft); }}
        >
          <label>
            {t.perm_share_name}
            <input
              value={draft.name}
              autoFocus
              placeholder={t.perm_share_name_hint}
              onChange={(e) => setDraft({ ...draft, name: e.target.value })}
            />
          </label>
          <label>
            {t.perm_share_target}
            <select value={draft.target} onChange={(e) => setDraft({ ...draft, target: e.target.value as Target })}>
              <option value="tab">{t.perm_share_target_tab}</option>
              <option value="new">{t.perm_share_target_new}</option>
              {draft.otherKey && draft.otherKey !== shareKey && (
                <option value="other">{targetText(draft.otherKey)}</option>
              )}
            </select>
          </label>
          {draft.target !== "new" && (
            <label>
              {t.perm_share_access}
              <select
                value={draft.control ? "control" : "view"}
                onChange={(e) => setDraft({ ...draft, control: e.target.value === "control" })}
              >
                <option value="view">{t.perm_share_view_only}</option>
                <option value="control">{t.perm_share_control}</option>
              </select>
            </label>
          )}
          {draft.target !== "new" && draft.control && (
            <label className="aiterm-share__check">
              <input
                type="checkbox"
                checked={draft.viewerSize}
                onChange={(e) => setDraft({ ...draft, viewerSize: e.target.checked })}
              />
              {t.perm_share_viewer_size}
            </label>
          )}
          {controls && <div className="aiterm-share__hint">⚠️ {t.perm_share_control_warning}</div>}
          {draft.id && <div className="aiterm-share__empty">{t.perm_share_edit_note}</div>}
          <div className="aiterm-share__actions">
            <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" type="submit" disabled={!draft.name.trim()}>
              {draft.id ? t.perm_share_save : t.perm_share_create}
            </button>
            <button className={BTN} type="button" onClick={() => setDraft(null)}>{t.perm_share_cancel}</button>
          </div>
        </form>
      )}
    </section>
  );
}
