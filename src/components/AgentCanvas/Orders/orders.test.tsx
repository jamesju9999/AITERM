import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "../../../contexts/LocaleContext";
import type { OrderDetail, OrderSettings, OrderSummary } from "../../../ipc/orders";
import type { TaskRow } from "../../../ipc/tasks";

vi.mock("../../../ipc/orders", () => ({
  getOrder: vi.fn(), getOrderDiff: vi.fn(), decideOrder: vi.fn(), retryOrder: vi.fn(), moveOrder: vi.fn(), cancelOrder: vi.fn(), createOrder: vi.fn(), setOrderSettings: vi.fn(),
}));

import { cancelOrder, createOrder, decideOrder, getOrder, getOrderDiff, retryOrder, setOrderSettings } from "../../../ipc/orders";
import { OrdersBar } from "./OrdersBar";
import { filterByOrder, openOrders, ordersVisible } from "./orderView";

const order = (id: string, o: Partial<OrderSummary> = {}): OrderSummary => ({
  id, title: `工單${id}`, status: "active", stage: "building", awaiting: null, problems: [], passed: 1, total: 3, created_by: "小華", created_at: 0, finished_at: null, can_review: true, can_manage: true, ...o,
});
const settings = (o: Partial<OrderSettings> = {}): OrderSettings => ({
  enabled: true, max_active: 2, spec_gate: true, reviewers: [], readiness: { missing: [], warnings: [] }, members: [{ id: "m1", name: "小美" }], is_admin: true, can_review: true, ...o,
});
const detail = (o: Partial<OrderDetail> = {}): OrderDetail => ({
  ...order("a"), requirement: "做登入", spec: "", test_report: null, verify_card_id: null, decisions: [], cards: [], merged_sha: null, ...o,
});
const mount = (orders: OrderSummary[], s = settings()) => {
  const onChanged = vi.fn().mockResolvedValue(undefined);
  const onFilter = vi.fn();
  const ui = (list: OrderSummary[]) => (
    <LocaleProvider>
      <OrdersBar projectId="remote:p" settings={s} orders={list} filter="all" onFilter={onFilter} onChanged={onChanged} onOpenVerify={vi.fn()} />
    </LocaleProvider>
  );
  const r = render(ui(orders));
  return { onChanged, onFilter, update: (list: OrderSummary[]) => r.rerender(ui(list)) };
};
const button = (name: string | RegExp) => screen.findByRole("button", { name });

beforeEach(() => {
  localStorage.setItem("aiterm_locale", "zh-TW");
  vi.mocked(getOrder).mockResolvedValue(detail());
  vi.mocked(getOrderDiff).mockResolvedValue({ files: ["M\tapp.txt"], patch: "+新的一行", truncated: false });
  for (const f of [decideOrder, retryOrder, cancelOrder]) vi.mocked(f).mockResolvedValue(undefined);
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

describe("工單列", () => {
  it("等人審核的排最前面，再來是需要處理的；顯示階段與進度；已結束的要展開才看得到", () => {
    const list = [order("q", { status: "queued", stage: "queued" }), order("w"), order("b", { problems: ["壞了"] }), order("r", { stage: "merge_review", awaiting: { gate: "merge", sha: "s" } }), order("d", { status: "done", stage: "done" })];
    expect(openOrders(list).map((o) => o.id)).toEqual(["r", "b", "w", "q"]);
    mount(list);
    expect(screen.getByTestId("order-w")).toHaveTextContent("開發中 1/3");
    expect(screen.getByTestId("order-b")).toHaveTextContent("需要人處理");
    expect(screen.queryByTestId("order-d")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "已結束（1）" }));
    expect(screen.getByTestId("order-d")).toHaveTextContent("已完成");
  });

  it("舊版 server 或本機專案不顯示；沒啟用時只有管理員看得到", () => {
    expect(ordersVisible(null, [])).toBe(false);
    expect(ordersVisible(settings({ enabled: false, is_admin: false }), [])).toBe(false);
    expect(ordersVisible(settings({ enabled: false }), [])).toBe(true);
    expect(ordersVisible(settings({ is_admin: false }), [])).toBe(true);
  });

  it("篩選畫布上的卡：某張工單、一般卡片；處理中的卡與它的模組一定留著", () => {
    const c = (id: string, order_id: string | null, more = {}) => ({ id, order_id, status: "done", module_id: null, ...more }) as unknown as TaskRow;
    const cards = [c("1", "a"), c("2", "b"), c("3", null), c("m", "b"), c("run", "b", { status: "running", module_id: "m" })];
    const ids = (f: string) => filterByOrder(cards, f).map((x) => x.id);
    expect(ids("all")).toHaveLength(5);
    expect(ids("a")).toEqual(["1", "m", "run"]);
    expect(ids("plain")).toEqual(["3", "m", "run"]);
  });

  it("新增工單：兩欄都填才能送出；失敗時留著內容並顯示原因", async () => {
    const { onChanged } = mount([]);
    fireEvent.click(screen.getByTestId("order-new"));
    const create = await button("建立工單");
    fireEvent.change(screen.getByLabelText("標題"), { target: { value: "登入" } });
    expect(create).toBeDisabled();
    fireEvent.change(screen.getByLabelText("需求內容"), { target: { value: "要能登入" } });
    vi.mocked(createOrder).mockRejectedValueOnce("還沒啟用工單");
    fireEvent.click(create);
    await screen.findByText("還沒啟用工單");
    expect(screen.getByLabelText("需求內容")).toHaveValue("要能登入");
    vi.mocked(createOrder).mockResolvedValueOnce(order("n"));
    fireEvent.click(create);
    await waitFor(() => expect(onChanged).toHaveBeenCalled());
    expect(createOrder).toHaveBeenLastCalledWith("remote:p", "登入", "要能登入");
  });
});

describe("審核", () => {
  const waiting = order("a", { stage: "merge_review", awaiting: { gate: "merge", sha: "sha1" } });

  it("看得到差異才能核准，按兩下才送出，送的是畫面上的那一版", async () => {
    vi.mocked(getOrder).mockResolvedValue(detail({ ...waiting }));
    let show!: (v: Awaited<ReturnType<typeof getOrderDiff>>) => void;
    vi.mocked(getOrderDiff).mockReturnValue(new Promise((r) => (show = r)));
    mount([waiting]);
    fireEvent.click(screen.getByTestId("order-a"));
    const approve = await button("核准並合併");
    expect(approve).toBeDisabled();
    show({ files: ["M\tapp.txt"], patch: "+新的一行", truncated: false });
    expect(await screen.findByTestId("order-diff")).toHaveTextContent("新的一行");
    fireEvent.click(approve);
    expect(decideOrder).not.toHaveBeenCalled();
    fireEvent.click(await button("確定合併到主線？"));
    await waitFor(() => expect(decideOrder).toHaveBeenCalledWith("a", "merge", "sha1", true, ""));
  });

  it("版本換了就重讀內容與差異；被拒絕時顯示原因", async () => {
    vi.mocked(getOrder).mockResolvedValue(detail({ ...waiting }));
    const { update } = mount([waiting]);
    fireEvent.click(screen.getByTestId("order-a"));
    await screen.findByTestId("order-diff");
    const next = { ...waiting, awaiting: { gate: "merge" as const, sha: "sha2" } };
    vi.mocked(getOrder).mockResolvedValue(detail({ ...next }));
    vi.mocked(getOrderDiff).mockResolvedValue({ files: [], patch: "+第二版", truncated: false });
    update([next]);
    await waitFor(() => expect(screen.getByTestId("order-diff")).toHaveTextContent("第二版"));
    vi.mocked(decideOrder).mockRejectedValue("這個版本已經不是等待審核的版本");
    fireEvent.click(await button("核准並合併"));
    fireEvent.click(await button("確定合併到主線？"));
    expect(await screen.findByRole("alert")).toHaveTextContent("已經不是等待審核");
    expect(decideOrder).toHaveBeenCalledWith("a", "merge", "sha2", true, "");
  });

  it("按了第一下核准後版本換了：要重新確認，不會一下就核准沒看過的版本", async () => {
    vi.mocked(getOrder).mockResolvedValue(detail({ ...waiting }));
    const { update } = mount([waiting]);
    fireEvent.click(screen.getByTestId("order-a"));
    await screen.findByTestId("order-diff");
    fireEvent.click(await button("核准並合併"));
    await button("確定合併到主線？");
    const next = { ...waiting, awaiting: { gate: "merge" as const, sha: "sha2" } };
    vi.mocked(getOrder).mockResolvedValue(detail({ ...next }));
    vi.mocked(getOrderDiff).mockResolvedValue({ files: [], patch: "+第二版", truncated: false });
    update([next]);
    await waitFor(() => expect(screen.getByTestId("order-diff")).toHaveTextContent("第二版"));
    expect(screen.queryByRole("button", { name: "確定合併到主線？" })).toBeNull();
    expect(decideOrder).not.toHaveBeenCalled();
  });

  it("退回一定要寫理由", async () => {
    vi.mocked(getOrder).mockResolvedValue(detail({ stage: "spec_review", awaiting: { gate: "spec", sha: "s" }, spec: "# 規格內容" }));
    mount([order("a")]);
    fireEvent.click(screen.getByTestId("order-a"));
    expect(await screen.findByText("規格內容")).toBeInTheDocument();
    fireEvent.click(await button("退回"));
    const send = await button("送出退回");
    expect(send).toBeDisabled();
    fireEvent.change(screen.getByLabelText(/退回理由/), { target: { value: "少了錯誤處理" } });
    fireEvent.click(send);
    await waitFor(() => expect(decideOrder).toHaveBeenCalledWith("a", "spec", "s", false, "少了錯誤處理"));
  });

  it("不是審核人：看得到內容，沒有核准、退回與重試", async () => {
    vi.mocked(getOrder).mockResolvedValue(detail({ ...waiting, can_review: false, can_manage: false, problems: ["壞了"] }));
    mount([waiting]);
    fireEvent.click(screen.getByTestId("order-a"));
    await screen.findByText(/你不是這個專案的審核人/);
    for (const n of ["核准並合併", "退回", "重試", "取消工單"]) expect(screen.queryByRole("button", { name: n })).toBeNull();
  });

  it("卡住時顯示原因並可以重試；取消要按兩下", async () => {
    vi.mocked(getOrder).mockResolvedValue(detail({ problems: ["測試一直沒過"] }));
    mount([order("a", { problems: ["測試一直沒過"] })]);
    fireEvent.click(screen.getByTestId("order-a"));
    expect(await screen.findByTestId("order-problems")).toHaveTextContent("測試一直沒過");
    fireEvent.click(await button("重試"));
    await waitFor(() => expect(retryOrder).toHaveBeenCalledWith("a"));
    await waitFor(() => expect(screen.getByRole("button", { name: "取消工單" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "取消工單" }));
    expect(cancelOrder).not.toHaveBeenCalled();
    fireEvent.click(await button(/確定取消/));
    await waitFor(() => expect(cancelOrder).toHaveBeenCalledWith("a"));
  });
});

describe("工單設定", () => {
  it("條件不足不能啟用，並說明缺什麼", () => {
    mount([], settings({ enabled: false, readiness: { missing: ["coder"], warnings: ["verify_command"] } }));
    fireEvent.click(screen.getByTestId("order-settings"));
    expect(screen.getByLabelText("啟用工單")).toBeDisabled();
    expect(screen.getByTestId("order-missing")).toHaveTextContent("沒有負責實作的工程師");
    expect(screen.getByText(/沒有設定測試指令/)).toBeInTheDocument();
  });

  it("存檔送出所有欄位，數量超出範圍不能存，已移除的審核人一併拿掉", async () => {
    vi.mocked(setOrderSettings).mockResolvedValue(settings());
    mount([], settings({ reviewers: ["gone"] }));
    fireEvent.click(screen.getByTestId("order-settings"));
    const max = screen.getByLabelText(/同時進行幾張工單/);
    fireEvent.change(max, { target: { value: "9" } });
    expect(screen.getByRole("button", { name: "儲存" })).toBeDisabled();
    fireEvent.change(max, { target: { value: "3" } });
    fireEvent.click(screen.getByLabelText("小美"));
    fireEvent.click(screen.getByRole("button", { name: "儲存" }));
    await waitFor(() => expect(setOrderSettings).toHaveBeenCalledWith("remote:p", { enabled: true, max_active: 3, spec_gate: true, reviewers: ["m1"] }));
  });

  it("不是管理員只能看", () => {
    mount([], settings({ is_admin: false }));
    fireEvent.click(screen.getByTestId("order-settings"));
    expect(screen.getByLabelText("啟用工單")).toBeDisabled();
    expect(screen.queryByRole("button", { name: "儲存" })).toBeNull();
  });
});
