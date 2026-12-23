import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import type { HistoryList, HistorySource, HistoryTurn } from "../../ipc/claudeHistory";
import { PromptHistoryPanel } from "./PromptHistoryPanel";

const copyMock = vi.fn((_text: string) => Promise.resolve());
vi.mock("../../ipc/clipboard", () => ({ clipboardWriteText: (s: string) => copyMock(s) }));

const LIST: HistoryList = {
  log: "a", revision: "r1", unchanged: false, truncated: false,
  questions: [
    { id: "q1", text: "第一題 Apple", time: "2026-12-20T01:00:00Z" },
    { id: "q2", text: "第二題", time: null },
  ],
};
const TURN: HistoryTurn = {
  id: "q2", question: "第二題完整", time: null, truncated: false,
  blocks: [
    { kind: "text", text: "先看檔案" },
    { kind: "tool", name: "Read", input: "/a.txt", result: "檔案內容", failed: false },
    { kind: "text", text: "看完了" },
  ],
};

let list: ReturnType<typeof vi.fn>;
let turn: ReturnType<typeof vi.fn>;
let source: HistorySource;
const flush = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

beforeEach(() => {
  vi.useFakeTimers();
  copyMock.mockClear();
  list = vi.fn((known?: string) =>
    Promise.resolve(known === "r1" ? { ...LIST, unchanged: true, questions: [] } : LIST));
  turn = vi.fn(() => Promise.resolve(TURN));
  source = { pollMs: 1000, list, turn } as unknown as HistorySource;
});
afterEach(() => { vi.useRealTimers(); });

const ui = (props: Partial<Parameters<typeof PromptHistoryPanel>[0]> = {}) => (
  <LocaleProvider>
    <PromptHistoryPanel source={source} active onClose={() => {}} {...props} />
  </LocaleProvider>
);
const rows = () => screen.queryAllByRole("listitem").map((li) => li.querySelector("span")!.textContent);

describe("提問紀錄側欄", () => {
  it("新的在前、可搜尋，內容沒變時保留清單", async () => {
    render(ui());
    await flush();
    expect(rows()).toEqual(["第二題", "第一題 Apple"]);
    await flush(1000);
    expect(list).toHaveBeenLastCalledWith("r1", undefined);
    expect(rows()).toHaveLength(2);
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "apple" } });
    expect(rows()).toEqual(["第一題 Apple"]);
  });

  it("點一題顯示那一輪；工具結果預設收合；可複製與填回", async () => {
    const onFill = vi.fn();
    render(ui({ onFill }));
    await flush();
    fireEvent.click(screen.getByText("第二題"));
    await flush();
    expect(turn).toHaveBeenCalledWith("a", "q2", false);
    expect(screen.getByText("第二題完整")).toBeInTheDocument();
    expect(screen.getByText("檔案內容").closest("details")!.open).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "複製回答" }));
    expect(copyMock).toHaveBeenLastCalledWith("先看檔案\n\n看完了");
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "複製問題" }));
    expect(copyMock).toHaveBeenLastCalledWith("第二題完整");
    fireEvent.click(screen.getByRole("button", { name: "填回輸入位置" }));
    expect(onFill).toHaveBeenCalledWith("第二題完整");
    fireEvent.click(screen.getByRole("button", { name: /回清單/ }));
    expect(rows()).toHaveLength(2);
  });

  it("最後一題還在進行時會更新，較早的題目不重讀", async () => {
    render(ui());
    await flush();
    fireEvent.click(screen.getByText("第二題"));
    await flush();
    list.mockResolvedValue({ ...LIST, revision: "r2" });
    await flush(1000);
    expect(turn).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole("button", { name: /回清單/ }));
    fireEvent.click(screen.getByText("第一題 Apple"));
    await flush();
    expect(turn).toHaveBeenCalledTimes(3);
    list.mockResolvedValue({ ...LIST, revision: "r3" });
    await flush(1000);
    expect(turn).toHaveBeenCalledTimes(3);
  });

  it("晚到的舊回答不會蓋掉後來點的那一題", async () => {
    let finishFirst: (t: HistoryTurn) => void = () => {};
    turn.mockReturnValueOnce(new Promise((r) => { finishFirst = r; }));
    render(ui());
    await flush();
    fireEvent.click(screen.getByText("第一題 Apple"));
    fireEvent.click(screen.getByRole("button", { name: /回清單/ }));
    fireEvent.click(screen.getByText("第二題"));
    await flush();
    await act(async () => { finishFirst({ ...TURN, question: "舊的" }); });
    expect(screen.queryByText("舊的")).toBeNull();
    expect(screen.getByText("第二題完整")).toBeInTheDocument();
  });

  it("不在前景或不能使用時不查詢，並顯示原因", async () => {
    const { rerender } = render(ui({ active: false }));
    await flush(3000);
    rerender(ui({ unavailable: "需要控制權" }));
    await flush(3000);
    expect(list).not.toHaveBeenCalled();
    expect(screen.getByText("需要控制權")).toBeInTheDocument();
  });

  it("還沒有對話時說明原因，之後出現會自動列出", async () => {
    list.mockRejectedValueOnce("no_session");
    render(ui());
    await flush();
    expect(screen.getByText(/還沒偵測到/)).toBeInTheDocument();
    await flush(1000);
    expect(rows()).toHaveLength(2);
    expect(screen.queryByText(/還沒偵測到/)).toBeNull();
  });

  it("可以看同一個專案過去的對話，再回到目前的", async () => {
    source.sessions = () => Promise.resolve([
      { log: "a", title: "現在這段", modified_ms: 2, current: true },
      { log: "b", title: "上次那段", modified_ms: 1, current: false },
    ]);
    render(ui());
    await flush();
    fireEvent.click(screen.getByRole("button", { name: "過去的對話" }));
    await flush();
    fireEvent.click(screen.getByText("上次那段"));
    await flush();
    expect(list).toHaveBeenLastCalledWith(undefined, "b");
    fireEvent.click(screen.getByText("第二題"));
    await flush();
    expect(turn).toHaveBeenLastCalledWith("a", "q2", true);
    fireEvent.click(screen.getByRole("button", { name: /回清單/ }));
    fireEvent.click(screen.getByRole("button", { name: /過去的對話/ }));
    await flush();
    fireEvent.click(screen.getByRole("button", { name: /回目前的對話/ }));
    await flush();
    expect(list).toHaveBeenLastCalledWith(undefined, undefined);
  });

  it("沒有過去對話來源時（遠端）不顯示那個按鈕", async () => {
    render(ui());
    await flush();
    expect(screen.queryByRole("button", { name: "過去的對話" })).toBeNull();
  });
});
