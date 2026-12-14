import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { QaExportCard } from "./QaExportCard";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeQaExportStatus } from "../../ipc/intake";

vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeQaExportStatus: vi.fn(),
  intakeQaExportSetConfig: vi.fn(),
  intakeQaExportRun: vi.fn(),
  intakeQaExportAttach: vi.fn(),
}));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];

function status(over: Partial<IntakeQaExportStatus> = {}): IntakeQaExportStatus {
  return {
    config: { enabled: false, interval_minutes: 60, sources: [] },
    sources: [
      { source: "email", eligible: 5, exported: 2 },
      { source: "telegram", eligible: 0, exported: 0 },
      { source: "web", eligible: 1, exported: 1 },
    ],
    root: "/data/qa-kb",
    run: { last_run_at: null, last_result: null, last_error: null, last_count: 0 },
    ...over,
  };
}

const onAttached = vi.fn();
const wrap = (canEdit = true) =>
  render(
    <LocaleProvider>
      <QaExportCard canEdit={canEdit} remote={false} projectId="p1" onError={vi.fn()} onAttached={onAttached} />
    </LocaleProvider>,
  );

describe("QaExportCard", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(ipc.intakeQaExportStatus).mockResolvedValue(status());
  });

  it("顯示各來源可匯出與已匯出的題數", async () => {
    wrap();
    expect(await screen.findByText(t.intake_qa_count.replace("{n}", "5").replace("{done}", "2"))).toBeTruthy();
  });

  it("只把勾選的來源存進設定", async () => {
    vi.mocked(ipc.intakeQaExportSetConfig).mockResolvedValue({ enabled: true, interval_minutes: 60, sources: ["email", "web"] });
    wrap();
    fireEvent.click(await screen.findByRole("checkbox", { name: new RegExp(t.intake_qa_src_email) }));
    fireEvent.click(screen.getByRole("checkbox", { name: new RegExp(t.intake_qa_src_web) }));
    fireEvent.click(screen.getByRole("checkbox", { name: new RegExp(t.intake_qa_enable) }));
    fireEvent.click(screen.getByRole("button", { name: t.intake_qa_save }));
    await waitFor(() => expect(ipc.intakeQaExportSetConfig).toHaveBeenCalledWith({ enabled: true, interval_minutes: 60, sources: ["email", "web"] }));
  });

  it("間隔低於下限不能儲存", async () => {
    wrap();
    fireEvent.click(await screen.findByRole("checkbox", { name: new RegExp(t.intake_qa_src_email) }));
    fireEvent.change(screen.getByLabelText(t.intake_qa_interval), { target: { value: "5" } });
    expect(screen.getByRole("button", { name: t.intake_qa_save })).toBeDisabled();
  });

  it("成員唯讀：沒有儲存與立即匯出按鈕，勾選框停用", async () => {
    wrap(false);
    expect(await screen.findByRole("checkbox", { name: new RegExp(t.intake_qa_src_email) })).toBeDisabled();
    expect(screen.queryByRole("button", { name: t.intake_qa_save })).toBeNull();
    expect(screen.queryByRole("button", { name: t.intake_qa_run_now })).toBeNull();
  });

  it("已設定來源時可立即匯出並顯示結果", async () => {
    vi.mocked(ipc.intakeQaExportStatus).mockResolvedValue(status({ config: { enabled: true, interval_minutes: 60, sources: ["email"] } }));
    vi.mocked(ipc.intakeQaExportRun).mockResolvedValue({ last_run_at: 1, last_result: "ok", last_error: null, last_count: 7 });
    wrap();
    fireEvent.click(await screen.findByRole("button", { name: t.intake_qa_run_now }));
    expect(await screen.findByText(t.intake_qa_ran.replace("{n}", "7"))).toBeTruthy();
  });

  it("加入參考資料夾只針對目前專案，成功後通知設定頁併入路徑", async () => {
    vi.mocked(ipc.intakeQaExportAttach).mockResolvedValue({ path: "/data/qa-kb/p1", added: true });
    wrap();
    fireEvent.click(await screen.findByRole("button", { name: t.intake_tsync_attach_btn }));
    await waitFor(() => expect(ipc.intakeQaExportAttach).toHaveBeenCalledWith("p1", false));
    await waitFor(() => expect(onAttached).toHaveBeenCalledWith(false, "/data/qa-kb/p1"));
  });
});
