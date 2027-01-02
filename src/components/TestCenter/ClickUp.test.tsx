import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "../../contexts/LocaleContext";
import type { ClickUpConfig, ClickUpLink, Defect, ProjectClickUp, TestRound } from "../../ipc/testing";

vi.mock("../../ipc/shell", () => ({ openUrl: vi.fn(() => Promise.resolve()) }));
vi.mock("../../ipc/testing", async (orig) => ({ ...(await orig<object>()), saveClickUp: vi.fn(), removeClickUp: vi.fn(), readClickUpList: vi.fn(), saveProjectClickUp: vi.fn(), previewClickUp: vi.fn(), sendClickUp: vi.fn(), previewClickUpReport: vi.fn(), sendClickUpReport: vi.fn(), skipClickUp: vi.fn() }));

import { openUrl } from "../../ipc/shell";
import { previewClickUp, previewClickUpReport, readClickUpList, removeClickUp, saveClickUp, saveProjectClickUp, sendClickUp, sendClickUpReport, skipClickUp } from "../../ipc/testing";
import { ClickUpDialog, ClickUpLine, ClickUpReportDialog, ClickUpSendDialog, ProjectClickUpDialog } from "./ClickUp";

const defect = (o: Partial<Defect> = {}) => ({ id: "d1", no: 1, title: "負數存得進去", status: "open", submitted: true, files: [], ...o }) as Defect;
const link = (o: Partial<ClickUpLink> = {}): ClickUpLink => ({ state: "linked", url: "https://app.clickup.com/t/1", error: null, bad_files: [], ...o });
const config: ClickUpConfig = { enabled: true, list_id: "901", list_name: "客服", auto: true, brief: false, advice: false, statuses: { open: "to do", fixing: "doing", retest: "done", hold: "", closed: "done" }, pull: false, receive: {} };
const project = (o: Partial<ProjectClickUp> = {}): ProjectClickUp => ({ on: false, global: true, list_name: null, problem: null, links: {}, config: null, ...o });
const list = { id: "901", name: "客服", statuses: ["to do", "doing", "testing", "done"].map((name) => ({ name, type: "custom" })), suggest: { open: "to do", fixing: "doing", retest: "testing", closed: "done" }, suggest_receive: { "to do": "open", doing: "fixing", testing: "fixed", done: "fixed" } };
const show = (ui: React.ReactElement) => render(<LocaleProvider>{ui}</LocaleProvider>);
const press = async (name: string | RegExp) => { await act(async () => { fireEvent.click(screen.getByRole("button", { name })); }); };
const changed = vi.fn(() => Promise.resolve());
const close = vi.fn();

beforeEach(() => localStorage.setItem("aiterm_locale", "zh-TW"));
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("ClickUp", () => {
  it("token 空白就沿用；移除前再問一次", async () => {
    show(<ClickUpDialog value={{ enabled: true, token: true, user: "同步帳號", problem: null, waiting: 2, failed: 1 }} onClose={close} onChanged={changed} />);
    expect(screen.getByText(/已經設定（同步帳號）/)).toBeTruthy();
    expect(screen.getByText("等待送出 2 個，失敗 1 個")).toBeTruthy();
    await press("儲存");
    expect(saveClickUp).toHaveBeenCalledWith(true, "");
    await press("移除 token");
    expect(removeClickUp).not.toHaveBeenCalled();
    await press("移除 token");
    expect(removeClickUp).toHaveBeenCalled();
  });

  it("專案要先讀過 List 才能存，狀態先填建議值", async () => {
    vi.mocked(readClickUpList).mockResolvedValue(list);
    const saved = vi.fn(() => Promise.resolve());
    show(<ProjectClickUpDialog id="p1" value={project()} onClose={close} onSaved={saved} />);
    fireEvent.change(screen.getByLabelText(/List 的網址或編號/), { target: { value: "https://app.clickup.com/1/v/li/901" } });
    await press("儲存");
    expect(saveProjectClickUp).not.toHaveBeenCalled();
    expect(screen.getByText(/請先按「讀取 List」/)).toBeTruthy();
    await press("讀取 List");
    expect((screen.getByLabelText("待重測") as HTMLSelectElement).value).toBe("testing");
    fireEvent.change(screen.getByLabelText("修正中"), { target: { value: "testing" } });
    await press("儲存");
    expect(saveProjectClickUp).toHaveBeenCalledWith("p1", expect.objectContaining({ enabled: true, list_id: "901", auto: true, statuses: { open: "to do", fixing: "testing", retest: "testing", hold: "", closed: "done" } }));
    expect(saved).toHaveBeenCalledWith(true);
  });

  it("重新讀取同一個 List 不會蓋掉選過的；換 List 沒讀不能存", async () => {
    vi.mocked(readClickUpList).mockResolvedValue(list);
    show(<ProjectClickUpDialog id="p1" value={project({ on: true, config })} onClose={close} onSaved={changed} />);
    await press("讀取 List");
    expect((screen.getByLabelText("待重測") as HTMLSelectElement).value).toBe("done");
    fireEvent.change(screen.getByLabelText(/List 的網址或編號/), { target: { value: "777" } });
    await press("儲存");
    expect(saveProjectClickUp).not.toHaveBeenCalled();
  });

  it("讀回：先填建議值，改過的會存；已經選過的重新讀取不會蓋掉", async () => {
    vi.mocked(readClickUpList).mockResolvedValue(list);
    show(<ProjectClickUpDialog id="p1" value={project()} onClose={close} onSaved={changed} />);
    fireEvent.change(screen.getByLabelText(/List 的網址或編號/), { target: { value: "901" } });
    await press("讀取 List");
    fireEvent.change(screen.getByLabelText("工程師改成「done」代表什麼"), { target: { value: "" } });
    fireEvent.change(screen.getByLabelText("工程師改成「doing」代表什麼"), { target: { value: "remind" } });
    await press("讀取 List");
    await press("儲存");
    expect(saveProjectClickUp).toHaveBeenCalledWith("p1", expect.objectContaining({ pull: true, receive: { "to do": "open", doing: "remind", testing: "fixed" } }));
    cleanup();
    show(<ProjectClickUpDialog id="p1" value={project({ on: true, config })} onClose={close} onSaved={changed} />);
    expect((screen.getByLabelText(/讀回工程師/) as HTMLInputElement).checked).toBe(false);
    cleanup();
    show(<ProjectClickUpDialog id="p1" value={project({ on: true, config: { ...config, pull: true, receive: { done: "fixed", zzz: "remind", doing: "fixing", "to do": "open" } } })} onClose={close} onSaved={changed} />);
    const rows = () => screen.getAllByLabelText(/^工程師改成「/).map((e) => e.getAttribute("aria-label")!.split(/[「」]/)[1]);
    expect(rows()).toEqual(["to do", "doing", "done", "zzz"]);
    fireEvent.change(screen.getByLabelText("工程師改成「doing」代表什麼"), { target: { value: "" } });
    expect(rows()).toContain("doing");
  });

  it("報告預設不送；要送先看內容", async () => {
    show(<ProjectClickUpDialog id="p1" value={project({ on: true, config })} onClose={close} onSaved={changed} />);
    const box = screen.getByLabelText(/測試報告也送到/) as HTMLInputElement;
    expect(box.checked).toBe(false);
    fireEvent.click(box);
    await press("儲存");
    expect(saveProjectClickUp).toHaveBeenCalledWith("p1", expect.objectContaining({ report: true }));
    cleanup();
    vi.clearAllMocks();
    const open = async () => { await act(async () => { show(<ClickUpReportDialog id="p1" round={{ id: "r1", no: 1 } as TestRound} listName="客服" onClose={close} onChanged={changed} />); }); };
    vi.mocked(previewClickUpReport).mockRejectedValueOnce("讀不到").mockResolvedValue({ name: "[測試報告] 第 1 輪：通過", description: "共 2 項", files: ["a.html", "a.pdf"] });
    await open();
    await press("把報告送到 ClickUp");
    expect(sendClickUpReport).not.toHaveBeenCalled();
    cleanup();
    await open();
    expect(screen.getByText("共 2 項")).toBeTruthy();
    expect(screen.getByText("附件：a.html、a.pdf")).toBeTruthy();
    await press("把報告送到 ClickUp");
    expect(sendClickUpReport).toHaveBeenCalledWith("p1", "r1");
  });

  it("看過內容才送出", async () => {
    vi.mocked(previewClickUp).mockResolvedValue([{ id: "d2", name: "[D-002] 乙", description: "實際看到：空白", shots: 2 }]);
    show(<ClickUpSendDialog id="p1" defects={[defect(), defect({ id: "d2", no: 2, title: "乙" })]} listName="客服" onClose={close} onChanged={changed} />);
    await press("看會送出什麼");
    expect(screen.getByText("請先選擇要送的問題")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("D-002 乙"));
    await press("看會送出什麼");
    expect(close).not.toHaveBeenCalled();
    expect(sendClickUp).not.toHaveBeenCalled();
    expect(screen.getByText("實際看到：空白")).toBeTruthy();
    await press("送出 1 個");
    expect(sendClickUp).toHaveBeenCalledWith("p1", ["d2"]);
    expect(close).toHaveBeenCalled();
  });

  it("卡片：打開 Task、失敗重送、不送；一般成員只看得到連結", async () => {
    const line = (l?: ClickUpLink, o: { onSend?: () => void; expanded?: boolean; d?: Defect } = {}) => { cleanup(); return show(<ClickUpLine project="p1" d={o.d ?? defect()} link={l} expanded={o.expanded ?? true} onSend={o.onSend} onChanged={changed} />); };
    const onSend = vi.fn();
    line(link());
    await press("打開 Task");
    expect(openUrl).toHaveBeenCalledWith("https://app.clickup.com/t/1");
    expect(screen.queryByRole("button", { name: "停止更新" })).toBeNull();
    line(link({ state: "failed", error: "ClickUp 不接受" }), { onSend, expanded: false });
    expect(screen.getByText(/失敗：ClickUp 不接受/)).toBeTruthy();
    await press("重送");
    expect(sendClickUp).toHaveBeenCalledWith("p1", ["d1"]);
    await press("停止更新");
    expect(skipClickUp).toHaveBeenCalledWith("d1");
    line(link({ error: "連不到" }));
    expect(screen.getByText(/會自動重試：連不到/)).toBeTruthy();
    line(link({ reminder: { code: "reopened", status: "doing" } }), { expanded: false });
    expect(screen.getByText(/改成「doing」，可能還沒修好/)).toBeTruthy();
    line(undefined, { onSend });
    await press("送到 ClickUp");
    expect(onSend).toHaveBeenCalled();
    expect(line(link(), { onSend, expanded: false }).container.textContent).toBe("");
    expect(line(undefined, { onSend, d: defect({ status: "closed" }) }).container.textContent).toBe("");
    expect(line(undefined, { onSend, d: defect({ submitted: false }) }).container.textContent).toBe("");
  });
});
