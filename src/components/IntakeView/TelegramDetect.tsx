import { useEffect, useRef, useState } from "react";
import { intakeServerTelegramChats, intakeServerTelegramDetect, type IntakeServerSeenChat } from "../../ipc/intake";
import { useLocale } from "../../contexts/LocaleContext";

function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** 「偵測聊天室」：開 5 分鐘偵測窗，請人對機器人傳一則訊息，出現的聊天室點一下就填成主人聊天室 id。 */
export function TelegramDetect({ hasToken, onPick, onError }: { hasToken: boolean; onPick: (id: string) => void; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [remaining, setRemaining] = useState(0);
  const [chats, setChats] = useState<IntakeServerSeenChat[]>([]);
  const timer = useRef<number | null>(null);

  const stop = () => {
    if (timer.current !== null) window.clearInterval(timer.current);
    timer.current = null;
  };
  useEffect(() => stop, []);

  async function start() {
    onError(null);
    try {
      const r = await intakeServerTelegramDetect();
      setRemaining(r.remaining_secs);
      setChats([]);
      stop();
      timer.current = window.setInterval(() => {
        intakeServerTelegramChats()
          .then((v) => {
            setChats(v.chats);
            setRemaining(v.remaining_secs);
            if (v.remaining_secs <= 0) stop();
          })
          .catch(() => {});
      }, 2000);
    } catch (e) {
      onError(errText(e));
    }
  }

  const kindLabel = (k: string) => (k === "private" ? t.intake_srv_tg_kind_private : t.intake_srv_tg_kind_group);

  return (
    <div className="intake__detect">
      <div className="intake__mailcard-row">
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!hasToken} title={hasToken ? undefined : t.intake_server_tg_no_token} onClick={() => void start()}>
          {t.intake_srv_tg_detect}
        </button>
        {remaining > 0 && <span className="intake__mailcard-state" role="status">{t.intake_srv_tg_detecting.replace("{min}", String(Math.ceil(remaining / 60)))}</span>}
      </div>
      {remaining > 0 && chats.length === 0 && <p className="intake__mailcard-hint">{t.intake_srv_tg_detect_hint}</p>}
      {chats.length > 0 && (
        <ul className="intake__srvlist">
          {chats.map((c) => (
            <li key={c.id} className="intake__srvlist-row">
              <span className="intake__srvlist-name">{c.name || t.intake_srv_tg_unnamed}</span>
              <span className="intake__tab-chip">{kindLabel(c.kind)}</span>
              <code>{c.id}</code>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => onPick(String(c.id))}>
                {t.intake_srv_tg_use_owner}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
