import { render, screen, waitFor, fireEvent } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { TeamsSyncDialog } from "./TeamsSyncDialog";
import { LocaleProvider } from "../../contexts/LocaleContext";
import type { Notebook } from "../../ipc/knowledgeBase";

vi.mock("../../ipc/teams", () => ({
  teamsGetConfig: vi.fn(), teamsSaveConfig: vi.fn(), teamsStatus: vi.fn(), teamsLogin: vi.fn(),
  teamsLogout: vi.fn(), teamsListTeams: vi.fn(), teamsListChannels: vi.fn(), teamsSync: vi.fn(),
  TEAMS_SYNC_EVENT: "teams-sync-event",
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));

import { listen } from "@tauri-apps/api/event";
import * as ipc from "../../ipc/teams";

const NB: Notebook = {
  id: "nb-1", name: "公司知識", folder_path: "/tmp/kb", embed_provider_id: "p", embed_model: "m",
  embed_dim: 3, last_synced_at: null, created_at: "",
};

const BASE_CFG = {
  client_id: "cid", tenant_id: "tid", notebook_id: null, include_attachments: false, since_months: null, channels: [],
};

function renderDialog(onSyncNotebook = vi.fn().mockResolvedValue(undefined)) {
  render(
    <LocaleProvider>
      <TeamsSyncDialog notebook={NB} onClose={vi.fn()} onSyncNotebook={onSyncNotebook} />
    </LocaleProvider>,
  );
  return onSyncNotebook;
}

describe("TeamsSyncDialog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(ipc.teamsGetConfig).mockResolvedValue(BASE_CFG);
    vi.mocked(ipc.teamsSaveConfig).mockResolvedValue(undefined);
  });

  it("shows the login button when not signed in and hides the sync button", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(false);
    renderDialog();
    expect(await screen.findByRole("button", { name: "登入 Microsoft" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "同步並索引" })).toBeNull();
  });

  it("after login lists channels, syncs, then triggers the notebook index sync", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsListTeams).mockResolvedValue([{ id: "t1", name: "研發" }]);
    vi.mocked(ipc.teamsListChannels).mockResolvedValue([{ id: "c1", name: "一般" }]);
    vi.mocked(ipc.teamsSync).mockResolvedValue({
      channels_ok: 1, channels_failed: 0, threads_written: 3, threads_unchanged: 0,
      attachments_saved: 0, attachments_failed: 0, files_permission_missing: false, errors: [],
    });
    const onSyncNotebook = renderDialog();

    fireEvent.click(await screen.findByRole("button", { name: "載入團隊" }));
    fireEvent.change(await screen.findByLabelText("選擇團隊"), { target: { value: "t1" } });
    fireEvent.click(await screen.findByLabelText("一般"));
    fireEvent.click(screen.getByRole("button", { name: "同步並索引" }));

    await waitFor(() => expect(ipc.teamsSync).toHaveBeenCalledWith(false));
    await waitFor(() => expect(onSyncNotebook).toHaveBeenCalledWith("nb-1"));
    // 勾選結果與筆記本綁定要先存起來，後端才讀得到。
    const saved = vi.mocked(ipc.teamsSaveConfig).mock.calls.at(-1)![0];
    expect(saved.notebook_id).toBe("nb-1");
    expect(saved.channels).toEqual([
      { team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般" },
    ]);
  });

  it("shows the permission-denied warning after sync when the backend reports missing permission", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsGetConfig).mockResolvedValue({
      ...BASE_CFG, include_attachments: true, notebook_id: "nb-1",
      channels: [{ team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般" }],
    });
    vi.mocked(ipc.teamsSync).mockResolvedValue({
      channels_ok: 1, channels_failed: 0, threads_written: 1, threads_unchanged: 0,
      attachments_saved: 0, attachments_failed: 2, files_permission_missing: true, errors: [],
    });
    renderDialog();
    fireEvent.click(await screen.findByRole("button", { name: "同步並索引" }));
    // 常駐的 teams_attachments_hint 也含 "Files.Read.All"，所以不能比對那個字串；
    // 要比對只有同步後、且後端回報 files_permission_missing 才會出現的整句。
    expect(await screen.findByText(/附件下載被拒絕/)).toBeTruthy();
  });

  it("shows the full-resync hint when signed in", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    renderDialog();
    expect(await screen.findByText(/14 天/)).toBeTruthy();
  });

  it("ignores a stale channel list when the team selection changed", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsListTeams).mockResolvedValue([{ id: "t1", name: "研發" }, { id: "t2", name: "業務" }]);
    let resolveT1: (v: { id: string; name: string }[]) => void = () => {};
    const slow = new Promise<{ id: string; name: string }[]>((r) => { resolveT1 = r; });
    vi.mocked(ipc.teamsListChannels)
      .mockReturnValueOnce(slow)
      .mockResolvedValueOnce([{ id: "c2", name: "頻道二" }]);
    renderDialog();

    fireEvent.click(await screen.findByRole("button", { name: "載入團隊" }));
    const select = await screen.findByLabelText("選擇團隊");
    fireEvent.change(select, { target: { value: "t1" } });
    fireEvent.change(select, { target: { value: "t2" } });
    expect(await screen.findByLabelText("頻道二")).toBeTruthy();
    resolveT1([{ id: "c1", name: "頻道一" }]);
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByLabelText("頻道一")).toBeNull();
    expect(screen.getByLabelText("頻道二")).toBeTruthy();
  });

  it("keeps the export summary when indexing fails", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsGetConfig).mockResolvedValue({
      ...BASE_CFG, notebook_id: "nb-1",
      channels: [{ team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般" }],
    });
    vi.mocked(ipc.teamsSync).mockResolvedValue({
      channels_ok: 1, channels_failed: 0, threads_written: 3, threads_unchanged: 0,
      attachments_saved: 0, attachments_failed: 0, files_permission_missing: false, errors: [],
    });
    renderDialog(vi.fn().mockRejectedValue("索引炸了"));
    fireEvent.click(await screen.findByRole("button", { name: "同步並索引" }));
    expect(await screen.findByText(/已更新 3 個討論串/)).toBeTruthy();
    expect(await screen.findByText(/索引失敗/)).toBeTruthy();
  });

  it("refuses to sync with no channel selected", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    renderDialog();
    fireEvent.click(await screen.findByRole("button", { name: "同步並索引" }));
    expect(await screen.findByText("請至少勾選一個頻道")).toBeTruthy();
    expect(ipc.teamsSync).not.toHaveBeenCalled();
  });

  it("shows thread-level progress from backend events", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsGetConfig).mockResolvedValue({
      ...BASE_CFG, notebook_id: "nb-1",
      channels: [{ team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般" }],
    });
    const handlers: Array<(e: { payload: unknown }) => void> = [];
    vi.mocked(listen).mockImplementation((async (_n: string, h: (e: { payload: unknown }) => void) => {
      handlers.push(h);
      return () => {};
    }) as unknown as typeof listen);
    let resolveSync: (v: ipc.TeamsSyncSummary) => void = () => {};
    vi.mocked(ipc.teamsSync).mockReturnValue(new Promise((r) => { resolveSync = r; }));
    renderDialog();
    fireEvent.click(await screen.findByRole("button", { name: "同步並索引" }));
    await waitFor(() => expect(ipc.teamsSync).toHaveBeenCalled());
    await waitFor(() => expect(handlers.length).toBeGreaterThan(0));
    handlers.forEach((h) => h({
      payload: { kind: "threads", index: 1, total: 2, channel_name: "一般", done: 12, seen: 40 },
    }));
    expect(await screen.findByText(/已處理 12/)).toBeTruthy();
    expect(screen.getByText(/已找到 40/)).toBeTruthy();
    resolveSync({
      channels_ok: 1, channels_failed: 0, threads_written: 1, threads_unchanged: 0,
      attachments_saved: 0, attachments_failed: 0, files_permission_missing: false, errors: [],
    });
    await waitFor(() => expect(screen.queryByText(/已處理 12/)).toBeNull());
    vi.mocked(listen).mockResolvedValue(() => {});
  });

  it("saves the selected time range with the config on sync", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsGetConfig).mockResolvedValue({
      ...BASE_CFG, notebook_id: "nb-1",
      channels: [{ team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般" }],
    });
    vi.mocked(ipc.teamsSync).mockResolvedValue({
      channels_ok: 1, channels_failed: 0, threads_written: 1, threads_unchanged: 0,
      attachments_saved: 0, attachments_failed: 0, files_permission_missing: false, errors: [],
    });
    renderDialog();
    const select = await screen.findByLabelText("同步範圍");
    fireEvent.change(select, { target: { value: "3" } });
    fireEvent.click(screen.getByRole("button", { name: "同步並索引" }));
    await waitFor(() => expect(ipc.teamsSync).toHaveBeenCalledTimes(1));
    expect(vi.mocked(ipc.teamsSaveConfig).mock.calls.at(-1)![0].since_months).toBe(3);

    fireEvent.change(select, { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "同步並索引" }));
    await waitFor(() => expect(ipc.teamsSync).toHaveBeenCalledTimes(2));
    expect(vi.mocked(ipc.teamsSaveConfig).mock.calls.at(-1)![0].since_months).toBeNull();
  });
});
