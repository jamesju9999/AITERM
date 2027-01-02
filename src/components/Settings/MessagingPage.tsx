import { useCallback, useEffect, useState, type ReactNode } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { intakeLineStatus, intakeServerTelegramStatus, intakeTeamsBots, type IntakeLineStatus } from "../../ipc/intake";
import type { PlatformChannel } from "../../ipc/integration";
import { mailListAccounts, type MailAccount } from "../../ipc/mail";
import { getTelegramConfig } from "../../ipc/telegram";
import { IntegrationCard, type BotState } from "../IntakeView/IntegrationCard";
import { channelsOf } from "../IntakeView/lineChannelId";
import { LineChannelsSection } from "../IntakeView/LineChannels";
import { ServerMailCard, ServerTelegramCard } from "../IntakeView/ServerChannelCards";
import { TeamsBotsSection } from "../IntakeView/TeamsBotCard";
import { TelegramBotForm } from "./TelegramBotForm";
import "./SharedServerPage.css";

/** 訊息平台：讓內部系統透過 AITerm 傳訊息。連到共用 server 時管理的是 server 上的設定。 */
export function MessagingPage({ onOpenTab }: { onOpenTab: (tab: "mail") => void }) {
  const { t } = useLocale();
  const remote = useIntakeRemote();
  const admin = !remote.connected || remote.role === "admin";
  const [bots, setBots] = useState<Partial<Record<PlatformChannel, BotState>>>({});
  const [accounts, setAccounts] = useState<MailAccount[]>([]);
  const [line, setLine] = useState<IntakeLineStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** 機器人設定每改一次就加一，讓下面的步驟與清單重讀。 */
  const [version, setVersion] = useState(0);
  const changed = useCallback(() => setVersion((v) => v + 1), []);

  useEffect(() => {
    if (!admin) return;
    let alive = true;
    const check = (c: PlatformChannel, ready: Promise<boolean>) =>
      ready.then((v): BotState => (v ? "on" : "off"), (): BotState => "unknown").then((v) => alive && setBots((b) => ({ ...b, [c]: v })));
    // 舊版 server 沒有多帳號欄位，只看整體的兩個旗標。
    void check("line", intakeLineStatus().then((s) => {
      if (alive) setLine(s);
      return s.line_channels ? s.line_channels.some((c) => c.enabled && c.has_secret && c.has_token) : s.has_secret && s.has_token;
    }));
    void check("teams", intakeTeamsBots().then((l) => l.some((b) => b.enabled && b.configured)));
    void check("telegram", remote.connected ? intakeServerTelegramStatus().then((s) => s.has_token) : getTelegramConfig().then((c) => !!c.bot_token));
    mailListAccounts().then((l) => alive && setAccounts(l)).catch(() => {});
    return () => {
      alive = false;
    };
  }, [admin, remote.connected, remote.addr, version]);

  const setup: Partial<Record<PlatformChannel, ReactNode>> = {
    teams: <TeamsBotsSection onError={setError} onChanged={changed} />,
    line: (
      <>
        <LineChannelsSection platform port={line?.port} channels={channelsOf(line, t.intake_line_default_name)} onError={setError}
          onChanged={async () => { setLine(await intakeLineStatus()); changed(); }} />
        {line && <p className="intake__meta intake__hint">{t.itg_line_port(line.port)}</p>}
        {line?.bind_error && <p className="intake__error" role="alert">{line.bind_error}</p>}
      </>
    ),
    telegram: remote.connected ? <ServerTelegramCard canEdit onError={setError} onSaved={changed} /> : <TelegramBotForm tokenOnly onSaved={changed} />,
    // 本機的郵件帳號有自己的設定頁，這裡只帶過去。
    ...(remote.connected ? { email: <ServerMailCard accounts={accounts} canEdit onError={setError} onSaved={changed} /> } : {}),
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
            <IntegrationCard key={remote.connected ? remote.addr : "local"} remote={remote.connected} addr={remote.addr} accounts={accounts} bots={bots}
              setup={setup} setupError={error} version={version} onOpenMail={() => onOpenTab("mail")} />
          </div>
        </>
      )}
    </div>
  );
}
