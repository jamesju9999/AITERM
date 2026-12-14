import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LineExportCard } from "./LineExportCard";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeLineExportStatus } from "../../ipc/intake";

vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeLineExportStatus: vi.fn(),
  intakeLineExportSetConfig: vi.fn(),
  intakeLineExportRun: vi.fn(),
  intakeLineExportAttach: vi.fn(),
  intakeLineExportImport: vi.fn(),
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

const onAttached = vi.fn();
const wrap = (canEdit = true) =>
  render(
    <LocaleProvider>
      <LineExportCard canEdit={canEdit} remote={false} projectId="p1" onError={vi.fn()} onAttached={onAttached} />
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

  it("加入參考資料夾加到目前專案（不用再選），成功後通知設定頁併入路徑", async () => {
    vi.mocked(ipc.intakeLineExportAttach).mockResolvedValue({ path: "C:\\data\\line-kb", added: true });
    wrap();
    await screen.findByRole("checkbox", { name: /甲客戶群/ });
    fireEvent.click(screen.getByRole("button", { name: t.intake_tsync_attach_btn }));
    await waitFor(() => expect(ipc.intakeLineExportAttach).toHaveBeenCalledWith("p1", false));
    await waitFor(() => expect(onAttached).toHaveBeenCalledWith(false, "C:\\data\\line-kb"));
  });

  it("選 LINE 聊天記錄文字檔：把內容與所選群組送去匯入並顯示結果", async () => {
    vi.mocked(ipc.intakeLineExportImport).mockResolvedValue({ parsed: 829, added: 825, skipped: 4, ignored_system: 7, days: 30, first_day: "2025-10-01", last_day: "2026-12-10" });
    wrap();
    await screen.findByRole("checkbox", { name: /甲客戶群/ });
    fireEvent.change(screen.getByLabelText(t.intake_lexp_import_group), { target: { value: G2 } });
    const file = new File(["2025.10.01 星期三\n11:24 介琳 你好\n"], "chat.txt", { type: "text/plain" });
    // jsdom 的 File 沒有 text()，補上才能模擬瀏覽器行為。
    Object.defineProperty(file, "text", { value: () => Promise.resolve("2025.10.01 星期三\n11:24 介琳 你好\n") });
    fireEvent.change(screen.getByLabelText(t.intake_lexp_import_file), { target: { files: [file] } });
    await waitFor(() => expect(ipc.intakeLineExportImport).toHaveBeenCalledWith(G2, "2025.10.01 星期三\n11:24 介琳 你好\n"));
    expect(await screen.findByText(t.intake_lexp_import_done.replace("{added}", "825").replace("{skipped}", "4").replace("{days}", "30").replace("{from}", "2025-10-01").replace("{to}", "2026-12-10"))).toBeTruthy();
  });

  it("成員沒有匯入區", async () => {
    wrap(false);
    await screen.findByRole("checkbox", { name: /甲客戶群/ });
    expect(screen.queryByLabelText(t.intake_lexp_import_file)).toBeNull();
  });
});
