import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { agentsLoginDone } from "../../ipc/agentLogin";
import { intakeServerRunnerApply } from "../../ipc/intake";
import type { LoginState } from "./useLoginNeeded";
import "./index.css";

const TOOL = { claude: "Claude Code", codex: "Codex" };

/** AI 工具要登入時的橫幅：派工已經停下來，等使用者登入後再繼續。 */
export function LoginBanner({ login, onDone, onError }: { login: LoginState; onDone: () => void; onError: (e: unknown) => void }) {
  const { t } = useLocale();
  const [busy, setBusy] = useState(false);
  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await action();
      onDone();
    } catch (e) {
      onError(e);
    } finally {
      setBusy(false);
    }
  };
  const { local, server } = login;
  if (local.length === 0 && !server) return null;
  return (
    <div className="ac-tools" data-testid="ac-login" role="alert">
      {local.map(({ cli, command }) => (
        <div key={cli} className="ac-tools-row">
          <strong className="ac-tools-what">🔑 {t.ac_login_needed(TOOL[cli])}</strong>
          <span className="ac-tools-note">{t.ac_login_hint(TOOL[cli])}</span>
          <span className="ac-spacer" />
          <button
            type="button"
            className="aiterm-btn aiterm-btn--primary aiterm-btn--sm"
            onClick={() => window.dispatchEvent(new CustomEvent("aiterm:open-terminal", { detail: { command } }))}
          >
            {t.ac_login_open}
          </button>
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void run(() => agentsLoginDone(cli))}>
            {t.ac_login_done}
          </button>
        </div>
      ))}
      {server && (
        <div className="ac-tools-row">
          <strong className="ac-tools-what">🔑 {t.ac_login_needed_server}</strong>
          <span className="ac-tools-note">{t.ac_login_hint_server}</span>
          <span className="ac-spacer" />
          {/* 用原本的設定再存一次，server 就會重新檢查；只有管理員能做。 */}
          <button
            type="button"
            className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
            disabled={busy}
            onClick={() => void run(() => intakeServerRunnerApply(server.claude_path, server.max_concurrent, server.timeout_secs, server.max_turns))}
          >
            {t.ac_login_recheck}
          </button>
        </div>
      )}
    </div>
  );
}
