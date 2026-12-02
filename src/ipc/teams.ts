import { invoke } from "@tauri-apps/api/core";

export interface TeamsChannelSel {
  team_id: string;
  team_name: string;
  channel_id: string;
  channel_name: string;
}

export interface TeamsConfig {
  client_id: string;
  tenant_id: string;
  notebook_id: string | null;
  include_attachments: boolean;
  /** 只同步最近 N 個月；null = 全部歷史。 */
  since_months: number | null;
  channels: TeamsChannelSel[];
}

export interface NamedItem {
  id: string;
  name: string;
}

export interface TeamsSyncSummary {
  channels_ok: number;
  channels_failed: number;
  threads_written: number;
  threads_unchanged: number;
  attachments_saved: number;
  attachments_failed: number;
  files_permission_missing: boolean;
  errors: string[];
}

export type TeamsSyncEvent =
  | { kind: "progress"; index: number; total: number; channel_name: string }
  | { kind: "threads"; index: number; total: number; channel_name: string; done: number; seen: number };
export const TEAMS_SYNC_EVENT = "teams-sync-event";

export const teamsGetConfig = () => invoke<TeamsConfig>("teams_get_config");
export const teamsSaveConfig = (newCfg: TeamsConfig) => invoke<void>("teams_save_config", { newCfg });
export const teamsStatus = () => invoke<boolean>("teams_status");
export const teamsLogin = () => invoke<void>("teams_login");
export const teamsLogout = () => invoke<void>("teams_logout");
export const teamsListTeams = () => invoke<NamedItem[]>("teams_list_teams");
export const teamsListChannels = (teamId: string) => invoke<NamedItem[]>("teams_list_channels", { teamId });
export const teamsSync = (full: boolean) => invoke<TeamsSyncSummary>("teams_sync", { full });
