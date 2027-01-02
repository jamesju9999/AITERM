import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "../../contexts/LocaleContext";
import type { OrderDetail, OrderReview, ReviewOrder, ReviewQuestion } from "../../ipc/orders";

const env = vi.hoisted(() => ({ remote: { id: "s1", connected: true, online: true, addr: "a:1", name: "", role: "admin" as string | null, error: null }, changed: null as null | (() => void) }));
vi.mock("../../hooks/useIntakeRemote", () => ({ useIntakeRemote: () => env.remote }));
vi.mock("../../ipc/tasks", () => ({ onTasksUpdated: (cb: () => void) => { env.changed = cb; return Promise.resolve(() => {}); } }));
vi.mock("../../ipc/orders", () => ({ getOrderReview: vi.fn(), getOrder: vi.fn(), getOrderDiff: vi.fn(), decideOrder: vi.fn(), retryOrder: vi.fn(), moveOrder: vi.fn(), cancelOrder: vi.fn(), openOrderFile: vi.fn(), createOrder: vi.fn(), createNewSystem: vi.fn(), getNewSystems: vi.fn(), setNewSystems: vi.fn() }));
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: () => Promise.resolve(() => {}) }) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("../../ipc/serverQuestions", async (orig) => ({ ...(await orig<object>()), answerServerQuestion: vi.fn(), cancelServerQuestion: vi.fn() }));

import { createNewSystem, decideOrder, getNewSystems, getOrder, getOrderReview, setNewSystems } from "../../ipc/orders";
import { answerServerQuestion } from "../../ipc/serverQuestions";
import { ReviewView } from ".";

const NOW = Math.floor(Date.now() / 1000);
const order = (id: string, o: Partial<ReviewOrder> = {}): ReviewOrder => ({
  id, title: `工單${id}`, status: "active", stage: "building", awaiting: null, problems: [], passed: 0, total: 0, created_by: "小華", created_at: NOW - 9000, finished_at: null, waiting_since: NOW - 60, can_review: true, can_manage: true, project_id: "remote:a", ...o,
});
const waiting = (id: string, since: number, o: Partial<ReviewOrder> = {}) => order(id, { stage: "spec_review", awaiting: { gate: "spec", sha: `sha-${id}` }, waiting_since: since, ...o });
const question: ReviewQuestion = { id: 7, project_id: "remote:b", card_id: "c", agent_id: null, question: "用哪一種？", options: '["甲","乙"]', recommended: null, context: null, status: "open", answer: null, answered_by: null, answered_via: null, created_at: NOW - 7200, answered_at: null, card_title: "做登入", agent_name: "工程師" };
const review = (o: Partial<OrderReview> = {}): OrderReview => ({ projects: [{ id: "remote:a", name: "報價" }, { id: "remote:b", name: "登入" }], orders: [], questions: [], drops: [], ...o });

const mount = async (v: OrderReview | null) => {
  vi.mocked(getOrderReview).mockResolvedValue(v);
  const [onCount, onOpenProject] = [vi.fn(), vi.fn()];
  const ui = () => <LocaleProvider><ReviewView isActive onCount={onCount} onOpenProject={onOpenProject} /></LocaleProvider>;
  const r = render(ui());
  await act(async () => {});
  return { onCount, onOpenProject, again: () => r.rerender(ui()) };
};
const section = (name: RegExp) => screen.getByRole("heading", { name }).parentElement!;

beforeEach(() => {
  localStorage.setItem("aiterm_locale", "zh-TW");
  env.remote = { ...env.remote, id: "s1", connected: true };
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

describe("審核台", () => {
  it("等你處理的依等待時間排，徽章數字等於件數；別人要審的與進行中的放下面", async () => {
    const { onCount } = await mount(review({
      orders: [waiting("新", NOW - 60), waiting("舊", NOW - 86400 * 2), order("卡住", { problems: ["測試沒過"], waiting_since: NOW - 3600 }), waiting("別人審", NOW - 60, { can_review: false }), order("開發中"), order("完成", { status: "done", stage: "done", finished_at: NOW, awaiting: null })],
      questions: [question],
      drops: [{ project_id: "remote:a", problem: "讀不到資料夾" }],
    }));
    const todo = section(/等你處理（5）/);
    const text = todo.textContent!;
    const at = ["工單舊", "用哪一種？", "工單卡住", "工單新", "讀不到資料夾"].map((x) => text.indexOf(x));
    expect(at.every((x) => x >= 0)).toBe(true);
    expect([...at].sort((a, b) => a - b)).toEqual(at);
    expect(text).toContain("等了 2 天");
    expect(text).toContain("測試沒過");
    const going = section(/進行中（2）/);
    expect(within(going).getByText("工單別人審")).toBeTruthy();
    expect(going.textContent).toContain("等審核人決定");
    expect(screen.queryByText("工單完成")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "最近結束（1）" }));
    expect(screen.getByText("工單完成")).toBeTruthy();
    expect(onCount).toHaveBeenLastCalledWith(5);
  });

  it("篩選專案只影響畫面，不影響徽章；點專案名稱會打開 Agent 協作", async () => {
    const { onCount, onOpenProject } = await mount(review({ orders: [waiting("甲", NOW)], questions: [question] }));
    fireEvent.change(screen.getByLabelText("篩選專案"), { target: { value: "remote:b" } });
    expect(screen.queryByText("工單甲")).toBeNull();
    expect(onCount).toHaveBeenLastCalledWith(2);
    fireEvent.click(screen.getByRole("button", { name: "登入" }));
    expect(onOpenProject).toHaveBeenCalledWith("remote:b", "登入");
  });

  it("直接在這裡核准規格與回答問題，之後重讀", async () => {
    const o = waiting("甲", NOW);
    const detail: OrderDetail = { ...o, requirement: "r", files: [], spec: "規格內容", test_report: null, verify_card_id: null, decisions: [], cards: [], merged_sha: null };
    vi.mocked(getOrder).mockResolvedValue(detail);
    vi.mocked(decideOrder).mockResolvedValue(undefined);
    vi.mocked(answerServerQuestion).mockResolvedValue(undefined);
    await mount(review({ orders: [o], questions: [question] }));
    fireEvent.click(screen.getByRole("button", { name: "乙" }));
    await waitFor(() => expect(answerServerQuestion).toHaveBeenCalledWith(7, "乙"));
    fireEvent.click(screen.getByRole("button", { name: "工單甲" }));
    fireEvent.click(await screen.findByRole("button", { name: "核准規格" }));
    vi.mocked(getOrderReview).mockResolvedValue(review());
    fireEvent.click(await screen.findByRole("button", { name: "確定核准？" }));
    await waitFor(() => expect(decideOrder).toHaveBeenCalledWith("甲", "spec", "sha-甲", true, "", ""));
    await screen.findByText("目前沒有等你處理的事。");
  });

  it("看板有變動就重讀；讀不到時保留原本的內容並說明", async () => {
    await mount(review({ orders: [waiting("甲", NOW)] }));
    vi.mocked(getOrderReview).mockRejectedValue("連不上");
    await act(async () => env.changed!());
    expect(screen.getByText("工單甲")).toBeTruthy();
    expect(screen.getByRole("alert").textContent).toContain("連不上");
  });

  it("操作失敗的原因可以關掉；打到一半的回答切換篩選後還在", async () => {
    vi.mocked(answerServerQuestion).mockRejectedValue("已經有人回答了");
    await mount(review({ questions: [question] }));
    fireEvent.click(screen.getByRole("button", { name: "甲" }));
    expect((await screen.findByRole("alert")).textContent).toContain("已經有人回答了");
    fireEvent.click(within(screen.getByRole("alert")).getByRole("button"));
    expect(screen.queryByRole("alert")).toBeNull();
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "寫到一半" } });
    fireEvent.change(screen.getByLabelText("篩選專案"), { target: { value: "remote:a" } });
    fireEvent.change(screen.getByLabelText("篩選專案"), { target: { value: "" } });
    expect((screen.getByRole("textbox") as HTMLInputElement).value).toBe("寫到一半");
  });

  it("沒連 server、server 太舊、沒有專案用工單，各有說明，徽章歸零", async () => {
    const a = await mount(null);
    expect(screen.getByText(/server 版本較舊/)).toBeTruthy();
    expect(a.onCount).toHaveBeenLastCalledWith(0);
    cleanup();
    const b = await mount(review({ projects: [] }));
    expect(screen.getByText(/還沒有專案使用工單/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "前往 Agent 協作" }));
    expect(b.onOpenProject).toHaveBeenCalled();
    cleanup();
    env.remote = { ...env.remote, connected: false };
    vi.mocked(getOrderReview).mockClear();
    await mount(null);
    expect(screen.getByText(/要連到公司的 server/)).toBeTruthy();
    expect(getOrderReview).not.toHaveBeenCalled();
  });

  it("換到另一台 server，不會留著上一台的內容，晚到的回應也不採用", async () => {
    const m = await mount(review({ orders: [waiting("舊台", NOW)] }));
    let late: (v: OrderReview) => void = () => {};
    vi.mocked(getOrderReview).mockReturnValueOnce(new Promise((r) => { late = r; }));
    await act(async () => env.changed!());
    vi.mocked(getOrderReview).mockResolvedValue(review({ orders: [waiting("新台", NOW)] }));
    env.remote = { ...env.remote, id: "s2" };
    m.again();
    expect(screen.queryByText("工單舊台")).toBeNull();
    await act(async () => late(review({ orders: [waiting("舊台", NOW)] })));
    expect(await screen.findByText("工單新台")).toBeTruthy();
    expect(screen.queryByText("工單舊台")).toBeNull();
  });

  it("全新系統的按鈕依權限出現；還沒有任何專案時也能建立", async () => {
    await mount(review({ projects: [], new_systems: { can_create: true, is_admin: false } }));
    expect(screen.queryByRole("button", { name: "全新系統設定" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "＋ 全新系統" }));
    vi.mocked(createNewSystem).mockResolvedValue({ project_id: "p", order_id: "o" });
    const before = vi.mocked(getOrderReview).mock.calls.length;
    fireEvent.change(screen.getByLabelText("系統名稱"), { target: { value: " 請假系統 " } });
    fireEvent.change(screen.getByLabelText("需求內容"), { target: { value: "線上請假" } });
    fireEvent.click(screen.getByRole("button", { name: "建立系統" }));
    await waitFor(() => expect(createNewSystem).toHaveBeenCalledWith("請假系統", "線上請假", []));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(vi.mocked(getOrderReview).mock.calls.length).toBeGreaterThan(before);
  });

  it("較舊的 server 不顯示全新系統的按鈕", async () => {
    await mount(review());
    expect(screen.queryByRole("button", { name: /全新系統/ })).toBeNull();
  });

  it("管理員改全新系統設定：已移除的審核人一併拿掉，失敗時留在視窗", async () => {
    await mount(review({ new_systems: { can_create: false, is_admin: true } }));
    vi.mocked(getNewSystems).mockResolvedValue({ repo_root: "", drop_dir: "", reviewers: ["gone"], members: [{ id: "m1", name: "小明" }], problem: "磁碟沒有回應" });
    vi.mocked(setNewSystems).mockRejectedValueOnce("找不到新程式庫的位置");
    fireEvent.click(screen.getByRole("button", { name: "全新系統設定" }));
    fireEvent.change(await screen.findByLabelText(/新程式庫放在哪裡/), { target: { value: " /srv/repos " } });
    expect(screen.getByText("磁碟沒有回應")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("小明"));
    fireEvent.click(screen.getByRole("button", { name: "儲存" }));
    expect(await screen.findByText("找不到新程式庫的位置")).toBeTruthy();
    expect(setNewSystems).toHaveBeenCalledWith({ repo_root: "/srv/repos", drop_dir: "", reviewers: ["m1"] });
    vi.mocked(setNewSystems).mockResolvedValueOnce({} as never);
    fireEvent.click(screen.getByRole("button", { name: "儲存" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("新專案投件資料夾的問題不屬於任何專案，沒有專案時也看得到", async () => {
    const { onCount } = await mount(review({ projects: [], drops: [{ project_id: "", problem: "已經有 5 個新系統" }] }));
    expect(screen.getByTestId("rv-drop").textContent).toBe("全新系統的投件或建立有問題已經有 5 個新系統");
    expect(onCount).toHaveBeenLastCalledWith(1);
  });

  it("審新系統的規格時列出核准後會執行的測試指令；沒寫也說清楚", async () => {
    const o = waiting("甲", NOW);
    const detail: OrderDetail = { ...o, requirement: "r", files: [], spec: "規格內容", test_command: "npm run verify", test_report: null, verify_card_id: null, decisions: [], cards: [], merged_sha: null };
    vi.mocked(getOrder).mockResolvedValue(detail);
    await mount(review({ orders: [o] }));
    fireEvent.click(screen.getByRole("button", { name: "工單甲" }));
    expect((await screen.findByTestId("order-test-command")).textContent).toContain("npm run verify");
    cleanup();
    vi.mocked(getOrder).mockResolvedValue({ ...detail, test_command: "" });
    await mount(review({ orders: [o] }));
    fireEvent.click(screen.getByRole("button", { name: "工單甲" }));
    expect((await screen.findByTestId("order-test-command")).textContent).toContain("沒有寫出可以使用的測試指令");
    cleanup();
    vi.mocked(getOrder).mockResolvedValue({ ...detail, test_command: null });
    await mount(review({ orders: [o] }));
    fireEvent.click(screen.getByRole("button", { name: "工單甲" }));
    await screen.findByText("規格內容");
    expect(screen.queryByTestId("order-test-command")).toBeNull();
  });
});
