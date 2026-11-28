import { useCallback, useEffect, useState } from "react";
import { intakeServerMemberInvite, intakeServerMemberRevoke, intakeServerMembers, type IntakeServerInvite, type IntakeServerMember } from "../../ipc/intake";
import { useLocale } from "../../contexts/LocaleContext";

function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** 連到 server 時：成員列表、發邀請碼、撤銷（只有管理員）。原本只能在 server 那台機器上用 `pair`／`members` 命令列。 */
export function ServerMembersCard({ onError }: { onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [members, setMembers] = useState<IntakeServerMember[]>([]);
  const [name, setName] = useState("");
  const [role, setRole] = useState<"member" | "admin">("member");
  const [invite, setInvite] = useState<IntakeServerInvite | null>(null);
  const [copied, setCopied] = useState(false);
  const [confirmRevoke, setConfirmRevoke] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    intakeServerMembers()
      .then(setMembers)
      .catch(() => {});
  }, []);
  useEffect(load, [load]);

  async function run(fn: () => Promise<unknown>) {
    setBusy(true);
    onError(null);
    try {
      await fn();
      load();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  const copyText = invite ? `${t.intake_srv_invite_addr}：${invite.address}\n${t.intake_srv_invite_code}：${invite.code}` : "";

  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head">
        <strong>{t.intake_srv_members}</strong>
      </div>
      <ul className="intake__srvlist">
        {members.map((m) => (
          <li key={m.id} className="intake__srvlist-row">
            <span className="intake__srvlist-name">{m.name}</span>
            <span className="intake__tab-chip">{m.role === "admin" ? t.intake_srv_role_admin : t.intake_srv_role_member}</span>
            {m.revoked_at !== null ? (
              <span className="intake__mailcard-state">{t.intake_srv_member_revoked}</span>
            ) : confirmRevoke === m.id ? (
              <>
                <span className="intake__mailcard-state" role="alert">{t.intake_srv_member_revoke_warn}</span>
                <button type="button" className="aiterm-btn aiterm-btn--danger aiterm-btn--sm" disabled={busy} onClick={() => void run(async () => { await intakeServerMemberRevoke(m.id); setConfirmRevoke(null); })}>
                  {t.intake_srv_member_revoke_confirm}
                </button>
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setConfirmRevoke(null)}>
                  {t.cancel}
                </button>
              </>
            ) : (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => setConfirmRevoke(m.id)}>
                {t.intake_srv_member_revoke}
              </button>
            )}
          </li>
        ))}
      </ul>
      <div className="intake__mailcard-row">
        <input aria-label={t.intake_srv_invite_name} placeholder={t.intake_srv_invite_name} value={name} onChange={(e) => setName(e.target.value)} />
        <select aria-label={t.intake_srv_invite_role} value={role} onChange={(e) => setRole(e.target.value as "member" | "admin")}>
          <option value="member">{t.intake_srv_role_member}</option>
          <option value="admin">{t.intake_srv_role_admin}</option>
        </select>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || name.trim() === ""} onClick={() => void run(async () => { setInvite(await intakeServerMemberInvite(name.trim(), role)); setCopied(false); setName(""); })}>
          {t.intake_srv_invite_make}
        </button>
      </div>
      {invite && (
        <div className="intake__invite" role="status">
          <div>
            <span className="intake__invite-label">{t.intake_srv_invite_addr}</span> <code>{invite.address}</code>
          </div>
          <div>
            <span className="intake__invite-label">{t.intake_srv_invite_code}</span> <code>{invite.code}</code>
          </div>
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void navigator.clipboard.writeText(copyText).then(() => setCopied(true))}>
            {copied ? t.intake_srv_invite_copied : t.intake_srv_invite_copy}
          </button>
          <p className="intake__mailcard-hint">{t.intake_srv_invite_note}</p>
        </div>
      )}
      <p className="intake__mailcard-hint">{t.intake_srv_members_hint}</p>
    </fieldset>
  );
}
