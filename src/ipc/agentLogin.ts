import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type LoginCli = "claude" | "codex";

export interface LoginNeeded {
  cli: LoginCli;
  /** 在終端機執行就會開始登入的指令。 */
  command: string;
}

/** 哪些 AI 工具在等使用者登入；這段期間不派用它的卡片。 */
export const agentsLoginNeeded = (): Promise<LoginNeeded[]> => invoke("agents_login_needed");
/** 使用者登入好了：恢復派工。其實還沒登入的話，下一張卡會再被擋下來。 */
export const agentsLoginDone = (cli: LoginCli): Promise<void> => invoke("agents_login_done", { cli });
/** 某個工具剛剛開始需要登入（同一個工具在登入之前只送一次）。 */
export const onAgentLoginRequired = (cb: (cli: LoginCli) => void): Promise<UnlistenFn> =>
  listen<LoginCli>("agent-login-required", (e) => cb(e.payload));
