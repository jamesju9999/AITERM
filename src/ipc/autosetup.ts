import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** 服務台 LINE／Teams「自動設定」：AI 操作瀏覽器完成平台那一側的設定。 */
export type AutoSetupPlatform = "line" | "teams";

export type LineMode = { kind: "new"; name: string; category: string } | { kind: "existing"; account: string };

export interface LineSetupOptions {
  mode: LineMode;
  public_url: string;
  /** AITerm 的 LINE 頻道 id。 */
  channel: string;
  /** 啟用 Messaging API 時要綁的 Provider；空字串＝只有一個才自動選，否則問使用者。 */
  provider: string;
  /** 關掉 LINE 的自動回應與歡迎訊息。 */
  quiet: boolean;
}

export interface TeamsFeatures {
  thread_context: boolean;
  read_files: boolean;
  upload_files: boolean;
}

export interface TeamsSetupOptions {
  public_url: string;
  /** AITerm 的 Bot id。 */
  bot: string;
  subscription: string;
  resource_group: string;
  new_group: boolean;
  bot_name: string;
  /** 在 Teams 顯示的名稱。 */
  display_name: string;
  features: TeamsFeatures;
  team: string;
}

export type AutoSetupStepState = "pending" | "running" | "done" | "failed" | "needs_admin";
export type AutoSetupStatusKind = "running" | "paused" | "done" | "failed" | "cancelled";
export type AutoSetupPauseKind = "login" | "human" | "confirm" | "take_over" | "stuck" | "waiting";

export interface AutoSetupView {
  platform: AutoSetupPlatform;
  target: string;
  status: AutoSetupStatusKind;
  steps: { id: string; title: string; state: AutoSetupStepState; note: string }[];
  activity: string;
  /** can_hand_over：可以先不做（交給管理員，或等訊息時之後再確認）。 */
  pause: { kind: AutoSetupPauseKind; message: string; can_hand_over?: boolean } | null;
  facts: Record<string, string>;
  notes: string[];
  error: string | null;
}

export const autosetupStart = (args: { platform: AutoSetupPlatform; line?: LineSetupOptions; teams?: TeamsSetupOptions; resume: boolean }) =>
  invoke<AutoSetupView>("autosetup_start", { platform: args.platform, line: args.line ?? null, teams: args.teams ?? null, resume: args.resume });

export interface AutoSetupSaved {
  view: AutoSetupView | null;
  /** 有上次沒做完的進度。 */
  has_progress: boolean;
  /** 那次填的內容；舊的進度檔沒有。 */
  options?: LineSetupOptions | TeamsSetupOptions | null;
}

export interface AutoSetupReady {
  ai: { ok: boolean; message: string };
  browser: { ok: boolean; message: string };
}
/** 開始前的檢查：AI 供應商與瀏覽器元件。 */
export const autosetupPreflight = () => invoke<AutoSetupReady>("autosetup_preflight");
export interface AutoSetupUrlCheck {
  state: "ok" | "unsure" | "unreachable";
  message: string;
}
export const autosetupCheckUrl = (platform: AutoSetupPlatform, publicUrl: string) => invoke<AutoSetupUrlCheck>("autosetup_check_url", { platform, publicUrl });

export const autosetupStatus = (platform: AutoSetupPlatform, target: string) =>
  invoke<AutoSetupSaved>("autosetup_status", { platform, target });

/** 「我完成了」／「繼續」。 */
export const autosetupResume = (platform: AutoSetupPlatform, target: string) => invoke<void>("autosetup_resume", { platform, target });
/** 「交給管理員，先往下做」／「先結束，之後再確認」。 */
export const autosetupHandOver = (platform: AutoSetupPlatform, target: string) => invoke<void>("autosetup_hand_over", { platform, target });
/** 「我來操作」。 */
export const autosetupTakeOver = (platform: AutoSetupPlatform, target: string) => invoke<void>("autosetup_take_over", { platform, target });
/** 「交給 AI」。 */
export const autosetupHandBack = (platform: AutoSetupPlatform, target: string) => invoke<void>("autosetup_hand_back", { platform, target });
export const autosetupCancel = (platform: AutoSetupPlatform, target: string) => invoke<void>("autosetup_cancel", { platform, target });
/** 清除自動設定用的瀏覽器登入資料。 */
export const autosetupClearBrowser = (platform: AutoSetupPlatform) => invoke<void>("autosetup_clear_browser", { platform });

export const onAutoSetupState = (cb: (v: AutoSetupView) => void): Promise<UnlistenFn> =>
  listen<AutoSetupView>("autosetup://state", (e) => cb(e.payload));
