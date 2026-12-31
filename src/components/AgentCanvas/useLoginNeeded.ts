import { useCallback, useEffect, useRef, useState } from "react";

import { agentsLoginNeeded, type LoginNeeded } from "../../ipc/agentLogin";
import { intakeServerRunnerStatus, type IntakeServerRunner } from "../../ipc/intake";
import { onTasksUpdated } from "../../ipc/tasks";
import { unlistenOnCleanup } from "../../lib/eventSubscription";

export interface LoginState {
  /** 這台電腦上要登入的工具。 */
  local: LoginNeeded[];
  /** 共用專案：server 上的 Claude Code 要登入時，是它目前的執行器設定；不用就是 null。 */
  server: IntakeServerRunner["settings"] | null;
}

const NONE: LoginState = { local: [], server: null };

/** 這張排隊中的卡片是不是在等登入（與後端 `tasks/login.rs` 的 `held` 同規則：走橋接的不用 Claude 登入）。 */
export function cardWaitsForLogin(
  login: LoginState,
  card: { status: string; interactive: boolean; use_bridge: boolean; agent_id?: string | null; cli?: string | null },
  agentCli?: string | null,
): boolean {
  if (card.status !== "queued") return false;
  if (login.server) return true;
  const codex = !card.interactive && (card.agent_id ? agentCli : card.cli) === "codex";
  if (!codex && card.use_bridge) return false;
  return login.local.some((l) => l.cli === (codex ? "codex" : "claude"));
}

/** 這個專案的 Agent 是不是在等人登入 AI 工具。共用專案看 server，本機專案看這台電腦。 */
export function useLoginNeeded(projectId: string | null): { login: LoginState; reload: () => Promise<void> } {
  const [state, setState] = useState<{ projectId: string | null; login: LoginState }>({ projectId, login: NONE });
  const latest = useRef(0);
  const reload = useCallback(async () => {
    const turn = ++latest.current;
    let login = NONE;
    try {
      if (projectId?.startsWith("remote:")) {
        const view = await intakeServerRunnerStatus();
        if (view?.availability?.login_needed) login = { local: [], server: view.settings };
      } else if (projectId) {
        login = { local: (await agentsLoginNeeded()) ?? [], server: null };
      }
    } catch {
      // 問不到就當成不用登入：這只是提示，不能擋住畫面。
    }
    // 較早的查詢比較晚回來時不要蓋掉新的。
    if (turn === latest.current) setState({ projectId, login });
  }, [projectId]);
  useEffect(() => {
    void reload();
    const stop = unlistenOnCleanup(onTasksUpdated(() => void reload()), "tasks-updated");
    return () => {
      latest.current += 1;
      stop();
    };
  }, [reload]);
  return { login: state.projectId === projectId ? state.login : NONE, reload };
}
