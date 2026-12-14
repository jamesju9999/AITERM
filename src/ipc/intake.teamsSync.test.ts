import { describe, expect, it, vi, beforeEach } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import {
  intakeTeamsSyncStatus,
  intakeTeamsSyncSetConfig,
  intakeTeamsSyncLoginStart,
  intakeTeamsSyncLoginStatus,
  intakeTeamsSyncLogout,
  intakeTeamsSyncChannels,
  intakeTeamsSyncSources,
  intakeTeamsSyncPutSource,
  intakeTeamsSyncDeleteSource,
  intakeTeamsSyncRun,
  intakeTeamsSyncAttach,
  type IntakeTeamsSyncSource,
} from "./intake";

describe("intake Teams 同步 ipc", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue(undefined);
  });

  it("不帶參數的命令名稱都對得上後端 intake_teams_sync_*", async () => {
    await intakeTeamsSyncStatus();
    await intakeTeamsSyncLoginStart();
    await intakeTeamsSyncLoginStatus();
    await intakeTeamsSyncLogout();
    await intakeTeamsSyncChannels();
    await intakeTeamsSyncSources();
    expect(invoke.mock.calls).toEqual([
      ["intake_teams_sync_status"],
      ["intake_teams_sync_login_start"],
      ["intake_teams_sync_login_status"],
      ["intake_teams_sync_logout"],
      ["intake_teams_sync_channels"],
      ["intake_teams_sync_sources"],
    ]);
  });

  it("設定以 config 物件（snake_case 欄位，與核心 SyncConfig 相同）傳給後端", async () => {
    await intakeTeamsSyncSetConfig({ tenant: "contoso.onmicrosoft.com", client_id: "c-1", include_files: true });
    expect(invoke).toHaveBeenCalledWith("intake_teams_sync_set_config", { config: { tenant: "contoso.onmicrosoft.com", client_id: "c-1", include_files: true } });
  });

  it("來源的新增／刪除／立即同步／加入參考資料夾帶正確參數", async () => {
    const s: IntakeTeamsSyncSource = {
      id: "", team_id: "t", team_name: "研發", channel_id: "c", channel_name: "一般", folder: "kb", interval_minutes: 360, enabled: true, include_attachments: false,
    };
    await intakeTeamsSyncPutSource(s);
    await intakeTeamsSyncDeleteSource("s1");
    await intakeTeamsSyncRun("s1");
    await intakeTeamsSyncAttach("s1", "p1", true);
    expect(invoke.mock.calls).toEqual([
      ["intake_teams_sync_put_source", { source: s }],
      ["intake_teams_sync_delete_source", { id: "s1" }],
      ["intake_teams_sync_run", { id: "s1" }],
      ["intake_teams_sync_attach", { id: "s1", projectId: "p1", internal: true }],
    ]);
  });
});

describe("intake LINE 匯出 ipc", () => {
  it("命令名稱與參數形狀對得上後端 intake_line_export_*", async () => {
    const { intakeLineExportStatus, intakeLineExportSetConfig, intakeLineExportRun, intakeLineExportAttach } = await import("./intake");
    invoke.mockReset();
    invoke.mockResolvedValue(undefined);
    await intakeLineExportStatus();
    await intakeLineExportSetConfig({ enabled: true, interval_minutes: 60, chats: ["line:c1"] });
    await intakeLineExportRun();
    await intakeLineExportAttach("p1", true);
    expect(invoke.mock.calls).toEqual([
      ["intake_line_export_status"],
      ["intake_line_export_set_config", { config: { enabled: true, interval_minutes: 60, chats: ["line:c1"] } }],
      ["intake_line_export_run"],
      ["intake_line_export_attach", { projectId: "p1", internal: true }],
    ]);
  });
});

describe("intake 服務台問答匯出 ipc", () => {
  it("命令名稱與參數形狀對得上後端 intake_qa_export_*", async () => {
    const { intakeQaExportStatus, intakeQaExportSetConfig, intakeQaExportRun, intakeQaExportAttach } = await import("./intake");
    invoke.mockReset();
    invoke.mockResolvedValue(undefined);
    await intakeQaExportStatus();
    await intakeQaExportSetConfig({ enabled: true, interval_minutes: 60, sources: ["email"] });
    await intakeQaExportRun();
    await intakeQaExportAttach("p1", true);
    expect(invoke.mock.calls).toEqual([
      ["intake_qa_export_status"],
      ["intake_qa_export_set_config", { config: { enabled: true, interval_minutes: 60, sources: ["email"] } }],
      ["intake_qa_export_run"],
      ["intake_qa_export_attach", { projectId: "p1", internal: true }],
    ]);
  });
});
