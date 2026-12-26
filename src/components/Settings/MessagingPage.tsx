import { useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { intakeLineStatus, intakeServerTelegramStatus, intakeTeamsBots } from "../../ipc/intake";
import type { PlatformChannel } from "../../ipc/integration";
import { mailListAccounts, type MailAccount } from "../../ipc/mail";
import { getTelegramConfig } from "../../ipc/telegram";
import { IntegrationCard, type BotState } from "../IntakeView/IntegrationCard";
import "./SharedServerPage.css";

/** 訊息平台：讓內部系統透過 AITerm 傳訊息。連到共用 server 時管理的是 server 上的設定。 */
export function MessagingPage({ onOpenTab }: { onOpenTab: (tab: "general" | "mail") => void }) {
  const { t } = useLocale();
  const navigate = useNavigate();
  const remote = useIntakeRemote();
  const admin = !remote.connected || remote.role === "admin";
  const [bots, setBots] = useState<Partial<Record<PlatformChannel, BotState>>>({});
  const [accounts, setAccounts] = useState<MailAccount[]>([]);

  useEffect(() => {
    if (!admin) return;
    let alive = true;
    const check = (c: PlatformChannel, ready: Promise<boolean>) =>
      ready.then((v): BotState => (v ? "on" : "off"), (): BotState => "unknown").then((v) => alive && setBots((b) => ({ ...b, [c]: v })));
    // 舊版 server 沒有多帳號欄位，只看整體的兩個旗標。
    void check("line", intakeLineStatus().then((s) => (s.line_channels ? s.line_channels.some((c) => c.enabled && c.has_secret && c.has_token) : s.has_secret && s.has_token)));
    void check("teams", intakeTeamsBots().then((l) => l.some((b) => b.enabled && b.configured)));
    void check("telegram", remote.connected ? intakeServerTelegramStatus().then((s) => s.has_token) : getTelegramConfig().then((c) => !!c.bot_token));
    mailListAccounts().then((l) => alive && setAccounts(l)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [admin, remote.connected, remote.addr]);

  const setup = (c: PlatformChannel) => {
    if (!remote.connected && c === "telegram") onOpenTab("general");
    else if (!remote.connected && c === "email") onOpenTab("mail");
    else navigate("/", { state: { intakeChannel: c === "email" ? "mail" : c } });
  };

  return (
    <div className="shared-server-page messaging-page">
      <h2>{t.itg_title}</h2>
      <p className="shared-server-intro">{t.itg_intro}</p>
      <p className="shared-server-intro">{t.itg_no_desk_needed}</p>
      {!admin ? (
        <p className="shared-server-intro" role="status">{t.itg_admin_only}</p>
      ) : (
        <>
          <div className="messaging-scope">{remote.connected ? t.itg_managing_server(remote.addr) : t.itg_managing_local}</div>
          {/* 欄位樣式掛在 .intake__settings 底下，與共用 server 頁一樣沿用。 */}
          <div className="intake__settings">
            <IntegrationCard key={remote.connected ? remote.addr : "local"} remote={remote.connected} accounts={accounts} bots={bots} onSetup={setup} />
          </div>
        </>
      )}
    </div>
  );
}
