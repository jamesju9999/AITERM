import { render, screen, waitFor, fireEvent } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { SenderTransfer } from "./SenderTransfer";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { SenderImportPreview } from "../../ipc/intake";

const saveDialog = vi.fn();
const openDialog = vi.fn();
vi.mock("@tauri-apps/plugin-dialog", () => ({ save: (...a: unknown[]) => saveDialog(...a), open: (...a: unknown[]) => openDialog(...a) }));
const writeBinaryFile = vi.fn((..._a: unknown[]) => Promise.resolve());
vi.mock("../../ipc/fs", () => ({ writeBinaryFile: (...a: unknown[]) => writeBinaryFile(...a), readFileBase64: vi.fn(() => Promise.resolve("ZmlsZQ==")) }));
vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeSendersExport: vi.fn(() => Promise.resolve(btoa("address,level\n"))),
  intakeSendersImportPreview: vi.fn(),
  intakeSendersImportApply: vi.fn(),
}));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];
const onImported = vi.fn();
const onError = vi.fn();
const wrap = (readOnly = false) =>
  render(
    <LocaleProvider>
      <SenderTransfer projectId="p1" projectName="範例 專案" readOnly={readOnly} onImported={onImported} onError={onError} />
    </LocaleProvider>,
  );

const row = (address: string, level: "internal" | "external" = "external") => ({ address, level, label: "", skip_auth: false });
function preview(over: Partial<SenderImportPreview> = {}): SenderImportPreview {
  return { added: [row("a@corp.com")], updated: [], unchanged: 2, removed: [], loosened: [], errors: [], ...over };
}

beforeEach(() => {
  vi.clearAllMocks();
  openDialog.mockResolvedValue("/tmp/list.csv");
  vi.mocked(ipc.intakeSendersImportPreview).mockResolvedValue(preview());
  vi.mocked(ipc.intakeSendersImportApply).mockResolvedValue({ preview: preview(), released: 0 });
});

async function startImport() {
  wrap();
  fireEvent.click(screen.getByRole("button", { name: t.intake_xfer_import }));
  await screen.findByRole("dialog", { name: t.intake_xfer_title });
}

describe("SenderTransfer", () => {
  it("is hidden for read-only members", () => {
    wrap(true);
    expect(screen.queryByTestId("sender-transfer")).toBeNull();
  });

  it("exports to the file the user picked with a name taken from the project", async () => {
    saveDialog.mockResolvedValue("/tmp/out.csv");
    wrap();
    fireEvent.click(screen.getByRole("button", { name: t.intake_xfer_export_csv }));
    await waitFor(() => expect(writeBinaryFile).toHaveBeenCalled());
    expect(ipc.intakeSendersExport).toHaveBeenCalledWith("p1", "csv");
    expect(saveDialog.mock.calls[0][0]).toMatchObject({ defaultPath: "範例-專案-whitelist.csv" });
    expect(writeBinaryFile.mock.calls[0][0]).toBe("/tmp/out.csv");
    expect(await screen.findByText(t.intake_xfer_exported("/tmp/out.csv"))).toBeTruthy();
  });

  it("shows a preview first and writes nothing until the user confirms", async () => {
    await startImport();
    expect(screen.getByText(t.intake_xfer_summary(1, 0, 2, 0))).toBeTruthy();
    expect(ipc.intakeSendersImportApply).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: t.intake_xfer_confirm }));
    await waitFor(() => expect(ipc.intakeSendersImportApply).toHaveBeenCalledWith("p1", "ZmlsZQ==", "merge", false));
    await waitFor(() => expect(onImported).toHaveBeenCalled());
  });

  it("will not import until the user acknowledges permission loosening", async () => {
    vi.mocked(ipc.intakeSendersImportPreview).mockResolvedValue(preview({ loosened: ["a@corp.com"] }));
    await startImport();
    const go = screen.getByRole("button", { name: t.intake_xfer_confirm }) as HTMLButtonElement;
    expect(go.disabled).toBe(true);
    expect(screen.getByText("a@corp.com")).toBeTruthy();
    fireEvent.click(screen.getByLabelText(t.intake_xfer_loosened_ack));
    expect(go.disabled).toBe(false);
    fireEvent.click(go);
    await waitFor(() => expect(ipc.intakeSendersImportApply).toHaveBeenCalledWith("p1", "ZmlsZQ==", "merge", true));
  });

  it("replace mode lists what will be deleted and needs its own confirmation", async () => {
    vi.mocked(ipc.intakeSendersImportPreview).mockImplementation((_p, _d, m) => Promise.resolve(preview(m === "replace" ? { removed: ["gone@corp.com"] } : {})));
    await startImport();
    fireEvent.click(screen.getByLabelText(t.intake_xfer_mode_replace));
    expect(await screen.findByText("gone@corp.com")).toBeTruthy();
    const go = screen.getByRole("button", { name: t.intake_xfer_confirm }) as HTMLButtonElement;
    expect(go.disabled).toBe(true);
    fireEvent.click(screen.getByLabelText(t.intake_xfer_removed_ack));
    expect(go.disabled).toBe(false);
  });

  it("lists bad rows with their line numbers while still allowing the rest to import", async () => {
    vi.mocked(ipc.intakeSendersImportPreview).mockResolvedValue(preview({ errors: [{ line: 3, reason: "位址格式不認得：x" }] }));
    await startImport();
    expect(screen.getByText(`${t.intake_xfer_line(3)}：位址格式不認得：x`)).toBeTruthy();
    expect((screen.getByRole("button", { name: t.intake_xfer_confirm }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("tells how many held messages were re-opened after an import", async () => {
    vi.mocked(ipc.intakeSendersImportApply).mockResolvedValue({ preview: preview(), released: 3 });
    await startImport();
    fireEvent.click(screen.getByRole("button", { name: t.intake_xfer_confirm }));
    expect(await screen.findByText(t.intake_xfer_done(3))).toBeTruthy();
  });
});
