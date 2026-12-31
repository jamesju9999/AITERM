import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { PermanentShare, PermanentStatus } from "../../ipc/permanentShare";

const ipc = vi.hoisted(() => ({
  permanentShareList: vi.fn(),
  permanentShareSave: vi.fn(),
  permanentShareRemove: vi.fn(),
  permanentShareRotate: vi.fn(),
  permanentShareSetPort: vi.fn(),
  permanentShareKey: vi.fn(),
  permanentShareBind: vi.fn(),
}));
const share = vi.hoisted(() => ({
  shareKick: vi.fn(),
  shareRevokeControl: vi.fn(),
  changed: null as null | (() => void),
}));
vi.mock("../../ipc/permanentShare", () => ipc);
vi.mock("../../ipc/share", () => ({
  shareKick: share.shareKick,
  shareRevokeControl: share.shareRevokeControl,
  onShareViewersChanged: (cb: () => void) => {
    share.changed = cb;
    return Promise.resolve(() => {});
  },
}));
vi.mock("../../contexts/LocaleContext", async () => {
  const { translations } = await import("../../lib/i18n");
  return { useLocale: () => ({ t: translations["zh-TW"] }) };
});

import { PermanentShares } from "./PermanentShares";
import { setShareTabTitles } from "../../lib/shareTabTitles";

const item = (over: Partial<PermanentShare> = {}): PermanentShare => ({
  id: "a", name: "小陳", tabKey: "k1", control: false, viewerSize: false, hasKey: true, keyError: null, offline: false, sessionId: null, viewers: [], ...over,
});
let status: PermanentStatus;
const onShareKey = vi.fn();
const show = (shareKey?: string) => render(<PermanentShares sessionId="pty-9" shareKey={shareKey} onShareKey={onShareKey} />);
const button = (name: string | RegExp) => screen.findByRole("button", { name });

beforeEach(() => {
  vi.clearAllMocks();
  status = { items: [], port: 8023, lanAddress: "10.0.0.5", error: null };
  ipc.permanentShareList.mockImplementation(() => Promise.resolve({ ...status }));
  setShareTabTitles(new Map());
  for (const f of [ipc.permanentShareBind, ipc.permanentShareSave, ipc.permanentShareRemove, ipc.permanentShareRotate, ipc.permanentShareSetPort, share.shareKick, share.shareRevokeControl]) {
    f.mockResolvedValue(undefined);
  }
  ipc.permanentShareKey.mockResolvedValue("deadbeef");
});

describe("PermanentShares", () => {
  it("creates a view-only connection to this tab by default and remembers the tab", async () => {
    const user = userEvent.setup();
    show();
    await user.click(await button("＋新增"));
    expect(screen.queryByText(/執行任何指令/)).toBeNull();
    await user.type(screen.getByLabelText("名稱"), "小陳");
    await user.click(await button("建立"));
    const key = onShareKey.mock.calls[0][0];
    expect(ipc.permanentShareSave).toHaveBeenCalledWith({ id: undefined, name: "小陳", tabKey: key, control: false, viewerSize: false });
    await waitFor(() => expect(screen.queryByLabelText("名稱")).toBeNull());
  });

  it("warns before giving control, and a new terminal has no view-only choice", async () => {
    const user = userEvent.setup();
    show("k1");
    await user.click(await button("＋新增"));
    await user.type(screen.getByLabelText("名稱"), "x");
    await user.selectOptions(screen.getByLabelText("權限"), "control");
    expect(screen.getByText(/執行任何指令/)).toBeInTheDocument();
    await user.click(screen.getByLabelText(/大小由操作的人決定/));
    await user.selectOptions(screen.getByLabelText("連到"), "new");
    expect(screen.queryByLabelText("權限")).toBeNull();
    expect(screen.getByText(/執行任何指令/)).toBeInTheDocument();
    await user.click(await button("建立"));
    expect(ipc.permanentShareSave).toHaveBeenCalledWith(expect.objectContaining({ tabKey: null }));
    expect(onShareKey).not.toHaveBeenCalled();
  });

  it("copies the address and key, and shows the key when the clipboard refuses", async () => {
    status.items = [item()];
    const user = userEvent.setup();
    const write = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    show("k1");
    await user.click(await button("複製"));
    expect(write).toHaveBeenCalledWith("10.0.0.5:8023");
    await user.click(await button("複製金鑰"));
    await waitFor(() => expect(write).toHaveBeenCalledWith("deadbeef"));
    expect(screen.queryByDisplayValue("deadbeef")).toBeNull();
    write.mockRejectedValue(new Error("no"));
    await user.click(await button(/複製金鑰|已複製/));
    expect(await screen.findByDisplayValue("deadbeef")).toBeInTheDocument();
  });

  it("names the other tab a connection points to", async () => {
    status.items = [item({ tabKey: "k2" })];
    show("k1");
    expect(await screen.findByText(/其他分頁/)).toBeInTheDocument();
    act(() => setShareTabTitles(new Map([["k1", "這裡"], ["k2", "部署"]])));
    expect(screen.getByText(/分頁「部署」/)).toBeInTheDocument();
    await userEvent.setup().click(await button("編輯"));
    expect(screen.getByRole("option", { name: "分頁「部署」" })).toBeInTheDocument();
  });

  it("says when the tab is gone and moves the connection to this one in one click", async () => {
    status.items = [item({ tabKey: "gone", offline: true, control: true, viewerSize: true })];
    const user = userEvent.setup();
    show();
    expect(await screen.findByText(/已經關閉，對方現在連不進來/)).toBeInTheDocument();
    await user.click(await button("改連到這個分頁"));
    const key = onShareKey.mock.calls[0][0];
    expect(ipc.permanentShareBind).toHaveBeenCalledWith(key, "pty-9");
    expect(ipc.permanentShareSave).toHaveBeenCalledWith({ id: "a", name: "小陳", tabKey: key, control: true, viewerSize: true });
    expect(ipc.permanentShareBind.mock.invocationCallOrder[0]).toBeLessThan(ipc.permanentShareSave.mock.invocationCallOrder[0]);
  });

  it("asks once more before rotating or deleting", async () => {
    status.items = [item()];
    const user = userEvent.setup();
    show("k1");
    await user.click(await button("換金鑰"));
    expect(ipc.permanentShareRotate).not.toHaveBeenCalled();
    await user.click(await button("刪除")); // 換成確認刪除，前一個不算數
    await user.click(await button(/再按一次/));
    expect(ipc.permanentShareRemove).toHaveBeenCalledWith("a");
    expect(ipc.permanentShareRotate).not.toHaveBeenCalled();
  });

  it("lists who is connected as soon as they arrive and can stop them", async () => {
    status.items = [item({ sessionId: "pty-1" })];
    const user = userEvent.setup();
    show("k1");
    await screen.findByText("小陳");
    status.items = [item({ sessionId: "pty-1", viewers: [{ viewerId: "v1", displayName: "Alice", mode: "control" }] })];
    share.changed!();
    expect(await screen.findByText(/Alice/)).toBeInTheDocument();
    await user.click(await button("收回控制權"));
    expect(share.shareRevokeControl).toHaveBeenCalledWith("pty-1");
    await user.click(await button("中斷連線"));
    expect(share.shareKick).toHaveBeenCalledWith("pty-1", "v1");
  });

  it("can point a connection of a closed tab at this one, and otherwise leaves it alone", async () => {
    status.items = [item({ tabKey: "gone", control: true, viewerSize: true })];
    const user = userEvent.setup();
    show("k1");
    const row = await screen.findByRole("group", { name: "小陳" });
    expect(within(row).getByText(/其他分頁/)).toBeInTheDocument();
    await user.click(await button("編輯"));
    await user.click(await button("儲存"));
    expect(ipc.permanentShareSave).toHaveBeenLastCalledWith({ id: "a", name: "小陳", tabKey: "gone", control: true, viewerSize: true });
    await user.click(await button("編輯"));
    await user.selectOptions(screen.getByLabelText("連到"), "tab");
    await user.click(await button("儲存"));
    expect(ipc.permanentShareSave).toHaveBeenLastCalledWith(expect.objectContaining({ tabKey: "k1" }));
  });

  it("explains a port that cannot be used and lets it be changed", async () => {
    status.items = [item()];
    status.error = "Address already in use";
    const user = userEvent.setup();
    show("k1");
    expect(await screen.findByRole("alert")).toHaveTextContent("8023");
    await user.click(await button("改埠"));
    const input = screen.getByLabelText("埠");
    await user.clear(input);
    await user.type(input, "80{Enter}");
    expect(await screen.findByText(/1024 到 65535/)).toBeInTheDocument();
    expect(ipc.permanentShareSetPort).not.toHaveBeenCalled();
    await user.clear(input);
    await user.type(input, "9001{Enter}");
    await waitFor(() => expect(ipc.permanentShareSetPort).toHaveBeenCalledWith(9001));
  });

  it("keeps the form open with the reason when saving fails", async () => {
    ipc.permanentShareSave.mockRejectedValue("keychain locked");
    const user = userEvent.setup();
    show("k1");
    await user.click(await button("＋新增"));
    await user.type(screen.getByLabelText("名稱"), "x");
    await user.click(await button("建立"));
    expect(await screen.findByRole("alert")).toHaveTextContent("keychain locked");
    expect(screen.getByLabelText("名稱")).toHaveValue("x");
  });

  it("does not suggest a new key when the keychain is only locked", async () => {
    status.items = [item({ hasKey: false, keyError: "locked" })];
    show("k1");
    expect(await screen.findByText(/金鑰沒有遺失/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "換金鑰" })).toBeNull();
    // 只有打開面板時才重試，有人進出時不可以一直問鑰匙圈。
    share.changed!();
    await waitFor(() => expect(ipc.permanentShareList).toHaveBeenLastCalledWith(false));
    expect(ipc.permanentShareList.mock.calls[0]).toEqual([true]);
  });

  it("says so when the key is not on this computer", async () => {
    status.items = [item({ hasKey: false })];
    show("k1");
    expect(await screen.findByText(/這台電腦沒有它的金鑰/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "複製金鑰" })).toBeNull();
  });
});
