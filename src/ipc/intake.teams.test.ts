import { describe, expect, it, vi, beforeEach } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import {
  intakeTeamsStatus,
  intakeTeamsSetCredentials,
  intakeTeamsClearCredentials,
  intakeTeamsTest,
  intakeTeamsUnknown,
  intakeTeamsForgetUnknown,
  intakeTeamsManifest,
} from "./intake";

describe("intake Teams ipc", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue(undefined);
  });

  it("狀態、清除、測試、未知清單呼叫對應命令且不帶多餘參數", async () => {
    await intakeTeamsStatus();
    await intakeTeamsClearCredentials();
    await intakeTeamsTest();
    await intakeTeamsUnknown();
    expect(invoke.mock.calls).toEqual([["intake_teams_status"], ["intake_teams_clear_credentials"], ["intake_teams_test"], ["intake_teams_unknown"]]);
  });

  it("存憑證以 camelCase 傳四個值（後端對應 app_id／tenant_id／secret／public_url）", async () => {
    await intakeTeamsSetCredentials({ appId: "app-1", tenantId: "tid-1", secret: "", publicUrl: "https://bot.example.com" });
    expect(invoke).toHaveBeenCalledWith("intake_teams_set_credentials", { appId: "app-1", tenantId: "tid-1", secret: "", publicUrl: "https://bot.example.com" });
  });

  it("忽略未知寄件者帶位址", async () => {
    invoke.mockResolvedValue(true);
    expect(await intakeTeamsForgetUnknown("teams:aad-1")).toBe(true);
    expect(invoke).toHaveBeenCalledWith("intake_teams_forget_unknown", { address: "teams:aad-1" });
  });

  it("安裝包把後端回傳的位元組陣列轉成 Uint8Array", async () => {
    invoke.mockResolvedValue([80, 75, 3, 4]);
    const bytes = await intakeTeamsManifest("客服小幫手", "", "問問題");
    expect(invoke).toHaveBeenCalledWith("intake_teams_manifest", { nameShort: "客服小幫手", nameFull: "", description: "問問題", icon: null });
    expect(bytes).toBeInstanceOf(Uint8Array);
    expect(Array.from(bytes)).toEqual([80, 75, 3, 4]);
  });

  it("自訂圖示以位元組陣列傳給後端", async () => {
    invoke.mockResolvedValue([80, 75]);
    await intakeTeamsManifest("a", "a", "d", new Uint8Array([137, 80, 78, 71]));
    expect(invoke).toHaveBeenCalledWith("intake_teams_manifest", { nameShort: "a", nameFull: "a", description: "d", icon: [137, 80, 78, 71] });
  });
});
