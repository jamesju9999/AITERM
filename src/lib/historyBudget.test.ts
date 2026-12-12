import { describe, expect, it } from "vitest";
import type { ChatMessage } from "../ipc/ai";
import { capToolResult, compactHistory, historyChars, MAX_TOOL_RESULT_CHARS } from "./historyBudget";

const toolMsg = (name: string, body: string): ChatMessage => ({ role: "user", content: `Tool result for ${name}:\n${body}` });

describe("capToolResult", () => {
  it("沒超過門檻原樣回傳", () => {
    const s = "a".repeat(MAX_TOOL_RESULT_CHARS);
    expect(capToolResult(s)).toBe(s);
  });

  it("超過門檻只留前 8000 與後 4000，中間標記省略字數", () => {
    const head = "H".repeat(8000);
    const tail = "T".repeat(4000);
    const s = head + "x".repeat(5000) + tail;
    const out = capToolResult(s);
    expect(out.startsWith(head)).toBe(true);
    expect(out.endsWith(tail)).toBe(true);
    expect(out).toContain("已省略 5000 字");
    expect(out.length).toBeLessThan(s.length);
  });

  it("門檻 +1 也會截（邊界）", () => {
    const s = "a".repeat(MAX_TOOL_RESULT_CHARS + 1);
    expect(capToolResult(s)).toContain("已省略");
  });
});

describe("compactHistory", () => {
  it("在預算內不動", () => {
    const h = [toolMsg("a", "x".repeat(100)), toolMsg("b", "y".repeat(100))];
    const r = compactHistory(h, 10_000);
    expect(r.history).toEqual(h);
    expect(r.compacted).toBe(0);
  });

  it("超預算時由最舊的工具結果開始壓，壓到預算內就停", () => {
    const big = (c: string) => c.repeat(10_000);
    const h = [toolMsg("a", big("a")), toolMsg("b", big("b")), toolMsg("c", big("c"))];
    // 總量約 30k；預算 22k：壓最舊的 a（→約 1.5k）就夠了，b 保持原樣
    const r = compactHistory(h, 22_000);
    expect(r.compacted).toBe(1);
    expect(historyChars(r.history)).toBeLessThanOrEqual(22_000);
    expect(String(r.history[0].content).length).toBeLessThan(2_000);
    expect(r.history[1]).toEqual(h[1]);
    expect(r.history[2]).toEqual(h[2]);
  });

  it("最後一則工具結果不壓，即使還是超預算", () => {
    const h = [toolMsg("a", "a".repeat(10_000)), toolMsg("b", "b".repeat(10_000))];
    const r = compactHistory(h, 100);
    expect(r.compacted).toBe(1);
    expect(r.history[1]).toEqual(h[1]);
  });

  it("不是工具結果的訊息（使用者與助理文字）絕不動", () => {
    const h: ChatMessage[] = [
      { role: "user", content: "u".repeat(50_000) },
      { role: "assistant", content: "a".repeat(50_000) },
      toolMsg("a", "x".repeat(10_000)),
      toolMsg("b", "y".repeat(10_000)),
    ];
    const r = compactHistory(h, 1_000);
    expect(r.history[0]).toEqual(h[0]);
    expect(r.history[1]).toEqual(h[1]);
  });

  it("已經壓過的不重複計入（idempotent）", () => {
    const h = [toolMsg("a", "a".repeat(10_000)), toolMsg("b", "b".repeat(10_000)), toolMsg("c", "c".repeat(10_000))];
    const once = compactHistory(h, 12_000);
    const twice = compactHistory(once.history, 12_000);
    expect(twice.history).toEqual(once.history);
    expect(twice.compacted).toBe(0);
  });
});
