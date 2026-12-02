import { describe, it, expect, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  teamsGetConfig, teamsSaveConfig, teamsStatus, teamsLogin, teamsLogout,
  teamsListTeams, teamsListChannels, teamsSync, type TeamsConfig,
} from "./teams";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const CFG: TeamsConfig = {
  client_id: "c", tenant_id: "t", notebook_id: "nb", include_attachments: true, since_months: null,
  channels: [{ team_id: "t1", team_name: "T", channel_id: "c1", channel_name: "C" }],
};

describe("teams ipc", () => {
  it("get/save config", async () => {
    vi.mocked(invoke).mockResolvedValue(CFG);
    await teamsGetConfig();
    expect(invoke).toHaveBeenCalledWith("teams_get_config");
    await teamsSaveConfig(CFG);
    expect(invoke).toHaveBeenCalledWith("teams_save_config", { newCfg: CFG });
  });

  it("status/login/logout", async () => {
    vi.mocked(invoke).mockResolvedValue(true);
    await teamsStatus();
    expect(invoke).toHaveBeenCalledWith("teams_status");
    await teamsLogin();
    expect(invoke).toHaveBeenCalledWith("teams_login");
    await teamsLogout();
    expect(invoke).toHaveBeenCalledWith("teams_logout");
  });

  it("lists teams and channels", async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    await teamsListTeams();
    expect(invoke).toHaveBeenCalledWith("teams_list_teams");
    await teamsListChannels("t1");
    expect(invoke).toHaveBeenCalledWith("teams_list_channels", { teamId: "t1" });
  });

  it("sync passes the full flag", async () => {
    vi.mocked(invoke).mockResolvedValue({});
    await teamsSync(true);
    expect(invoke).toHaveBeenCalledWith("teams_sync", { full: true });
  });
});
