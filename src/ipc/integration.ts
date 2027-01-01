import { invoke } from "@tauri-apps/api/core";

export type PlatformChannel = "teams" | "line" | "telegram" | "email";
export const PLATFORM_CHANNELS: PlatformChannel[] = ["teams", "line", "telegram", "email"];

export interface PlatformConfig {
  notify: boolean;
  ask: boolean;
  converse: boolean;
  link: boolean;
  channels: PlatformChannel[];
  targets: string[];
  rate_per_min: number;
  line_monthly_cap: number;
  command: string;
  webhook_url: string;
  email_answers: boolean;
  reply_timeout_secs: number;
  /** 測試中心；只有 server 提供，較舊的 server 沒有這兩欄。 */
  testing?: boolean;
  projects?: string[];
}

export interface PlatformSystem {
  id: string;
  name: string;
  enabled: boolean;
  config: PlatformConfig;
  created_at: number;
  line_used: number;
}

export interface PlatformBinding {
  person_id: string;
  channel: PlatformChannel;
  bot: string;
  address: string;
  verified_at: number;
  method: string;
}

export interface PlatformPerson {
  id: string;
  display_name: string;
  external_ref: string | null;
  preferred: PlatformChannel | "";
  active: boolean;
  bindings: PlatformBinding[];
}

export interface PlatformTarget {
  alias: string;
  label: string;
  dest: { channel: PlatformChannel; bot: string; address: string };
}

export interface PlatformSettings {
  public_url: string;
  keep_days: number;
  audit_keep_days: number;
  desktop_enabled: boolean;
  desktop_lan: boolean;
  desktop_port: number;
  mail_account: string;
}

export interface PlatformFailedEvent {
  id: string;
  integration_id: string;
  type: string;
  state: string;
  attempts: number;
  last_error: string | null;
  created_at: number;
}

export interface PlatformOverview {
  systems: PlatformSystem[];
  people: PlatformPerson[];
  targets: PlatformTarget[];
  settings: PlatformSettings;
  undelivered: PlatformFailedEvent[];
  mail_ready: boolean;
  /** 只有本機模式才有：本機整合 API 的狀態。 */
  desktop?: { listening: boolean; error: string | null; fingerprint: string | null; cert_path: string | null };
}

export interface PlatformCandidates {
  teams_channels: { bot: string; id: string; name: string; last_text: string }[];
  /** email 與 teams_errors 舊版 server 不會帶。 */
  teams_people: { bot: string; aad: string; name: string; email?: string }[];
  teams_errors?: string[];
  line_groups: { id: string; name: string }[];
  line_channels: { id: string; name: string }[];
}

export interface PlatformAuditRow {
  ts: number;
  integration_id: string;
  actor: string;
  action: string;
  target: string;
  detail: string;
}

/** 訊息平台的單一管理入口；連到 server 時由後端轉給 server（限管理員）。 */
export const platformOp = <T = Record<string, never>>(op: string, args: Record<string, unknown> = {}) => invoke<T>("intake_integration", { body: { op, ...args } });
