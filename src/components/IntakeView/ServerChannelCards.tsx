import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeServerMailApply,
  intakeServerMailStatus,
  intakeServerTelegramApply,
  intakeServerTelegramStatus,
  type IntakeServerMail,
  type IntakeServerTelegram,
} from "../../ipc/intake";
import type { MailAccount } from "../../ipc/mail";
import { TelegramDetect } from "./TelegramDetect";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

/** 連到 server 時：server 自己的寄信帳號（網頁表單寄驗證碼與回覆）；從 AITerm 的郵件帳號套用。 */
export function ServerMailCard({ accounts, canEdit, onError, onSaved }: { accounts: MailAccount[]; canEdit: boolean; onSaved?: () => void; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [mail, setMail] = useState<IntakeServerMail | null>(null);
  const [pick, setPick] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const load = useCallback(() => {
    intakeServerMailStatus().then(setMail).catch(() => {});
  }, []);
  useEffect(load, [load]);
  async function apply() {
    setBusy(true);
    setDone(false);
    try {
      await intakeServerMailApply(pick);
      setDone(true);
      load();
      onSaved?.();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  // server 只存 SMTP 設定，比對「主機＋寄件地址（或帳號）」判斷哪個帳號正在使用。
  const isApplied = (a: MailAccount) =>
    !!mail?.configured && mail.settings.smtp_host === a.smtp_host && (mail.settings.from || mail.settings.username).toLowerCase() === a.email.toLowerCase();
  const chosen = accounts.find((a) => a.id === pick);
  return (
    <fieldset className="intake__mailcard" disabled={!canEdit}>
      <div className="intake__mailcard-head">
        <strong>{t.intake_server_mail}</strong>
        <span className={`intake__tab-chip ${mail?.configured ? "intake__tab-chip--on" : ""}`}>{mail?.configured ? t.intake_server_mail_on : t.intake_server_mail_off_short}</span>
      </div>
      {mail?.configured && <p className="intake__mailcard-now">{mail.settings.smtp_host}（{mail.settings.from || mail.settings.username}）{mail.settings.imap_host ? ` · ${t.intake_server_mail_receive}：${mail.settings.imap_host}` : ""}</p>}
      <div className="intake__mailcard-row">
        <select aria-label={t.intake_server_mail_pick} value={pick} onChange={(e) => { setPick(e.target.value); setDone(false); }}>
          <option value="">{t.intake_server_mail_pick}</option>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>{isApplied(a) ? `${a.email}（${t.intake_server_mail_applied_tag}）` : a.email}</option>
          ))}
        </select>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!pick || busy} onClick={() => void apply()}>
          {t.intake_server_mail_apply}
        </button>
        {done && <span role="status" className="intake__mailcard-ok">{t.intake_server_mail_done}</span>}
      </div>
      {chosen && <p className={`intake__mailcard-state ${isApplied(chosen) ? "intake__mailcard-state--on" : ""}`}>{isApplied(chosen) ? t.intake_server_mail_this_applied : t.intake_server_mail_this_not}</p>}
      <p className="intake__mailcard-hint">{mail?.configured ? t.intake_server_mail_hint : `${t.intake_server_mail_off} ${t.intake_server_mail_hint}`}</p>
    </fieldset>
  );
}

/** 連到 server 時：server 的 Telegram 機器人（機器人金鑰只寫入、不會被讀回）。 */
export function ServerTelegramCard({ canEdit, onError, onSaved }: { canEdit: boolean; onSaved?: () => void; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [tg, setTg] = useState<IntakeServerTelegram | null>(null);
  const [owner, setOwner] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const load = useCallback(() => {
    intakeServerTelegramStatus()
      .then((v) => {
        setTg(v);
        setOwner(v.settings.owner_chat_id);
      })
      .catch(() => {});
  }, []);
  useEffect(load, [load]);
  async function save() {
    setBusy(true);
    setDone(false);
    try {
      await intakeServerTelegramApply(owner.trim(), token);
      setToken("");
      setDone(true);
      load();
      onSaved?.();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  const state = !tg ? "" : !tg.has_token ? t.intake_server_tg_no_token : tg.idle ? t.intake_server_tg_idle : tg.listening ? t.intake_server_tg_listening : t.intake_server_tg_waiting;
  return (
    <fieldset className="intake__mailcard" disabled={!canEdit}>
      <div className="intake__mailcard-head">
        <strong>{t.intake_server_tg}</strong>
        {state && <span className={`intake__tab-chip ${tg?.listening ? "intake__tab-chip--on" : ""}`}>{state}</span>}
      </div>
      {tg?.error && <div className="intake__error" role="alert">{tg.error}</div>}
      {tg?.idle && <p className="intake__mailcard-hint" role="status">{t.intake_server_tg_idle_hint}</p>}
      <div className="intake__mailcard-row">
        <input type="password" autoComplete="off" aria-label={t.intake_server_tg_token} placeholder={`${t.intake_server_tg_token}（${t.intake_server_ai_key_keep}）`} value={token} onChange={(e) => { setToken(e.target.value); setDone(false); }} />
        <input aria-label={t.intake_server_tg_owner} placeholder={t.intake_server_tg_owner} value={owner} onChange={(e) => { setOwner(e.target.value); setDone(false); }} />
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || (token.trim() === "" && owner.trim() === (tg?.settings.owner_chat_id ?? ""))} onClick={() => void save()}>
          {t.intake_server_tg_save}
        </button>
        {done && <span role="status" className="intake__mailcard-ok">{t.intake_server_tg_saved}</span>}
      </div>
      <TelegramDetect hasToken={tg?.has_token ?? false} onPick={(id) => { setOwner(id); setDone(false); }} onError={onError} />
      <p className="intake__mailcard-hint">{t.intake_server_tg_hint}</p>
    </fieldset>
  );
}
