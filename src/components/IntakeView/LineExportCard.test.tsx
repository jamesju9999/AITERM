import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LineExportCard } from "./LineExportCard";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeLineExportStatus } from "../../ipc/intake";

vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeProjects: vi.fn(() => Promise.resolve({ projects: [{ id: "p1", name: "專案一" }] })),
  intakeLineExportStatus: vi.fn(),
  intakeLineExportSetConfig: vi.fn(),
  intakeLineExportRun: vi.fn(),
  intakeLineExportAttach: vi.fn(),
}));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];
const G1 = "line:c1111111111111111111111111111111a";
const G2 = "line:c2222222222222222222222222222222b";

function status(over: Partial<IntakeLineExportStatus> = {}): IntakeLineExportStatus {
  return {
    config: { enabled: false, interval_minutes: 60, chats: [] },
    chats: [
      { chat: G1, name: "甲客戶群", messages: 12, selected: false },
      { chat: G2, name: "乙客戶群", messages: 3, selected: false },
    ],
    root: "/data/line-kb",
    run: { last_run_at: null, last_result: null, last_error: null, last_count: 0 },
    ...over,
  };
}

const wrap = (canEdit = true) =>
  render(
    <LocaleProvider>
      <LineExportCard canEdit={canEdit} remote={false} onError={vi.fn()} />
    </LocaleProvider>,
  );

describe("LineExportCard", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(ipc.intakeLineExportStatus).mockResolvedValue(status());
  });

  it("只把勾選的群組存進設定", async () => {
    vi.mocked(ipc.intakeLineExportSetConfig).mockResolvedValue({ enabled: true, interval_minutes: 60, chats: [G2] });
    wrap();
    fireEvent.click(await screen.findByRole("checkbox", { name: /乙客戶群/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: new RegExp(t.intake_lexp_enable) }));
    fireEvent.click(screen.getByRole("button", { name: t.intake_lexp_save }));
    await waitFor(() => expect(ipc.intakeLineExportSetConfig).toHaveBeenCalledWith({ enabled: true, interval_minutes: 60, chats: [G2] }));
  });

  it("間隔低於下限不能儲存", async () => {
    wrap();
    fireEvent.click(await screen.findByRole("checkbox", { name: /甲客戶群/ }));
    fireEvent.change(screen.getByLabelText(t.intake_lexp_interval), { target: { value: "5" } });
    expect(screen.getByRole("button", { name: t.intake_lexp_save })).toBeDisabled();
  });

  it("成員唯讀：沒有儲存與立即匯出按鈕，勾選框停用", async () => {
    wrap(false);
    expect(await screen.findByRole("checkbox", { name: /甲客戶群/ })).toBeDisabled();
    expect(screen.queryByRole("button", { name: t.intake_lexp_save })).toBeNull();
    expect(screen.queryByRole("button", { name: t.intake_lexp_run_now })).toBeNull();
  });

  it("已設定群組時可立即匯出並顯示結果", async () => {
    vi.mocked(ipc.intakeLineExportStatus).mockResolvedValue(status({ config: { enabled: true, interval_minutes: 60, chats: [G1] } }));
    vi.mocked(ipc.intakeLineExportRun).mockResolvedValue({ last_run_at: 1, last_result: "ok", last_error: null, last_count: 7 });
    wrap();
    const btn = await screen.findByRole("button", { name: t.intake_lexp_run_now });
    fireEvent.click(btn);
    expect(await screen.findByText(t.intake_lexp_ran.replace("{n}", "7"))).toBeTruthy();
  });

  it("加入專案參考資料夾走 attach 命令", async () => {
    vi.mocked(ipc.intakeLineExportAttach).mockResolvedValue({ path: "/data/line-kb", added: true });
    wrap();
    await screen.findByText(/甲客戶群/);
    fireEvent.change(await screen.findByLabelText(t.intake_tsync_attach_project), { target: { value: "p1" } });
    fireEvent.click(screen.getByRole("button", { name: t.intake_tsync_attach_btn }));
    await waitFor(() => expect(ipc.intakeLineExportAttach).toHaveBeenCalledWith("p1", false));
  });
});
