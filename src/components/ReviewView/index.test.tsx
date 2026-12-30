import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "../../contexts/LocaleContext";
import type { OrderDetail, OrderReview, ReviewOrder, ReviewQuestion } from "../../ipc/orders";

const env = vi.hoisted(() => ({ remote: { id: "s1", connected: true, online: true, addr: "a:1", name: "", role: "admin" as string | null, error: null }, changed: null as null | (() => void) }));
vi.mock("../../hooks/useIntakeRemote", () => ({ useIntakeRemote: () => env.remote }));
vi.mock("../../ipc/tasks", () => ({ onTasksUpdated: (cb: () => void) => { env.changed = cb; return Promise.resolve(() => {}); } }));
vi.mock("../../ipc/orders", () => ({ getOrderReview: vi.fn(), getOrder: vi.fn(), getOrderDiff: vi.fn(), decideOrder: vi.fn(), retryOrder: vi.fn(), moveOrder: vi.fn(), cancelOrder: vi.fn(), openOrderFile: vi.fn() }));
vi.mock("../../ipc/serverQuestions", async (orig) => ({ ...(await orig<object>()), answerServerQuestion: vi.fn(), cancelServerQuestion: vi.fn() }));

import { decideOrder, getOrder, getOrderReview } from "../../ipc/orders";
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
  const ui = () => <LocaleProvider><ReviewView onCount={onCount} onOpenProject={onOpenProject} /></LocaleProvider>;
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
    await waitFor(() => expect(decideOrder).toHaveBeenCalledWith("甲", "spec", "sha-甲", true, ""));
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
    await mount(review({ projects: [] }));
    expect(screen.getByText(/還沒有專案使用工單/)).toBeTruthy();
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
});
