import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";

vi.mock("../../ipc/intake", () => ({ intakeReplyFiles: vi.fn(), intakeReplyFileAdd: vi.fn(), intakeReplyFileRemove: vi.fn(), intakeReplyFileData: vi.fn() }));
import * as ipc from "../../ipc/intake";
import { ReplyFiles } from "./ReplyFiles";

const t = translations["zh-TW"];

function file(over: Partial<ipc.IntakeReplyFile>): ipc.IntakeReplyFile {
  return { id: "f1", item_id: "i", origin: "ai", trusted: true, display_name: "報表.csv", path: "/x", mime: "text/plain", size: 2048, rejected: null, sent_at: null, web_url: null, ...over };
}
function show(view: Partial<ipc.IntakeReplyFilesView>, editable = true, source = "teams") {
  vi.mocked(ipc.intakeReplyFiles).mockResolvedValue({ supported: true, personal: false, files: [], ...view });
  return render(<LocaleProvider><ReplyFiles itemId="i" source={source} editable={editable} refreshKey={1} /></LocaleProvider>);
}

describe("ReplyFiles", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(ipc.intakeReplyFileAdd).mockResolvedValue();
    vi.mocked(ipc.intakeReplyFileRemove).mockResolvedValue();
    vi.mocked(ipc.intakeReplyFileData).mockResolvedValue("data:image/png;base64,AA");
  });

  it("shows nothing when the channel or an older server does not support attachments", async () => {
    const { container } = show({ supported: false });
    await act(async () => {});
    expect(container).toBeEmptyDOMElement();
  });

  it("says so when the list cannot be read instead of looking like there are no attachments", async () => {
    vi.mocked(ipc.intakeReplyFiles).mockRejectedValue("連不上 server");
    render(<LocaleProvider><ReplyFiles itemId="i" source="teams" editable refreshKey={1} /></LocaleProvider>);
    expect(await screen.findByRole("alert")).toHaveTextContent("連不上 server");
  });

  it("lists who added each file, shows a thumbnail, and says why one was refused", async () => {
    show({ files: [file({}), file({ id: "f2", origin: "staff", display_name: "圖.png", mime: "image/png", size: 10 }), file({ id: "f3", display_name: ".env", rejected: "檔名像是金鑰" })] });
    expect(await screen.findByText("報表.csv")).toBeInTheDocument();
    expect(screen.getByText("2.0 KB")).toBeInTheDocument();
    expect(screen.getByText(t.intake_rfiles_from_ai)).toBeInTheDocument();
    expect(screen.getByText(t.intake_rfiles_from_staff)).toBeInTheDocument();
    expect(screen.getByText(t.intake_rfiles_rejected.replace("{why}", "檔名像是金鑰"))).toBeInTheDocument();
    expect(await screen.findByAltText("圖.png")).toHaveAttribute("src", "data:image/png;base64,AA");
    expect(ipc.intakeReplyFileData).toHaveBeenCalledTimes(1);
  });

  it("adds a picked file as base64 and reloads the list", async () => {
    show({});
    const input = await screen.findByLabelText(t.intake_rfiles_add);
    expect(input).not.toHaveAttribute("accept");
    fireEvent.change(input, { target: { files: [new File(["a,b"], "r.csv")] } });
    await waitFor(() => expect(ipc.intakeReplyFileAdd).toHaveBeenCalledWith("i", "r.csv", btoa("a,b")));
    await waitFor(() => expect(ipc.intakeReplyFiles).toHaveBeenCalledTimes(2));
  });

  it("only offers pictures in a personal chat", async () => {
    show({ personal: true });
    expect((await screen.findByLabelText(t.intake_rfiles_add_image)).getAttribute("accept")).toContain("image/png");
    expect(screen.getByText(t.intake_rfiles_hint_personal)).toBeInTheDocument();
  });

  it("on LINE takes pictures only, explains the public address, and stops at the limit", async () => {
    const pic = (n: number) => file({ id: `p${n}`, display_name: `${n}.png`, mime: "image/png" });
    const { unmount } = show({ images_only: true, max_files: 4, files: [pic(1), pic(2), pic(3), file({ id: "r", rejected: "x" })] }, true, "line");
    const input = await screen.findByLabelText(t.intake_rfiles_add_image);
    expect(input).toBeEnabled();
    expect(input.getAttribute("accept")).toContain("image/png");
    expect(screen.getByText(t.intake_rfiles_hint_line.replace("{n}", "4"))).toBeInTheDocument();
    unmount();
    show({ images_only: true, max_files: 4, files: [pic(1), pic(2), pic(3), pic(4)] }, true, "line");
    expect(await screen.findByLabelText(t.intake_rfiles_add_image)).toBeDisabled();
  });

  it("shows the reason when adding fails, and refuses oversized files without uploading", async () => {
    show({});
    const input = await screen.findByLabelText(t.intake_rfiles_add);
    vi.mocked(ipc.intakeReplyFileAdd).mockRejectedValueOnce("最多附 10 個檔案");
    fireEvent.change(input, { target: { files: [new File(["a"], "a.txt")] } });
    expect(await screen.findByRole("alert")).toHaveTextContent("最多附 10 個檔案");
    await waitFor(() => expect(input).toBeEnabled());
    vi.mocked(ipc.intakeReplyFileAdd).mockClear();
    const big = new File(["a"], "big.bin");
    Object.defineProperty(big, "size", { value: 21 * 1024 * 1024 });
    fireEvent.change(input, { target: { files: [big] } });
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("big.bin"));
    expect(ipc.intakeReplyFileAdd).not.toHaveBeenCalled();
  });

  it("removes an unsent file but keeps sent ones locked", async () => {
    show({ files: [file({}), file({ id: "f2", display_name: "s.csv", sent_at: 1 })] });
    fireEvent.click(await screen.findByLabelText(`${t.intake_rfiles_remove} 報表.csv`));
    await waitFor(() => expect(ipc.intakeReplyFileRemove).toHaveBeenCalledWith("f1"));
    expect(screen.queryByLabelText(`${t.intake_rfiles_remove} s.csv`)).toBeNull();
  });

  it("is read-only after sending and shows the uploaded link; with no files it disappears", async () => {
    const { unmount } = show({ files: [file({ sent_at: 1, web_url: "https://c.sharepoint.com/x" })] }, false);
    expect(await screen.findByText("https://c.sharepoint.com/x")).toBeInTheDocument();
    expect(screen.queryByLabelText(t.intake_rfiles_add)).toBeNull();
    unmount();
    const { container } = show({}, false);
    await act(async () => {});
    expect(container).toBeEmptyDOMElement();
  });
});
