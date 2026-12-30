import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { ShareFitAddon, fontForBox, sizeForBox } from "./shareFit";

// 視窗 1000×400，字級 10 時一格 10×20。
function fakeTerm(fontSize: number) {
  const term = {
    options: { fontSize },
    cols: 80,
    rows: 24,
    resize: vi.fn((cols: number, rows: number) => { term.cols = cols; term.rows = rows; }),
  };
  return term;
}

describe("ShareFitAddon", () => {
  let term: ReturnType<typeof fakeTerm>;
  let fit: ShareFitAddon;
  beforeEach(() => {
    term = fakeTerm(10);
    vi.spyOn(FitAddon.prototype, "proposeDimensions").mockImplementation(() => ({
      cols: Math.floor(1000 / term.options.fontSize),
      rows: Math.floor(400 / (term.options.fontSize * 2)),
    }));
    vi.spyOn(FitAddon.prototype, "fit").mockImplementation(function (this: FitAddon) {
      const d = this.proposeDimensions()!;
      term.resize(d.cols, d.rows);
    });
    fit = new ShareFitAddon();
    fit.activate(term as unknown as Terminal);
  });

  it("fits its own window until a viewer takes over, and goes back afterwards", () => {
    fit.fit();
    expect([term.cols, term.rows, term.options.fontSize]).toEqual([100, 20, 10]);
    fit.setViewerSize({ cols: 200, rows: 30 });
    expect([term.cols, term.rows, term.options.fontSize]).toEqual([200, 30, 5]);
    // 視窗變動、切換分頁都會再呼叫 fit()，不可以把對方的大小蓋掉。
    fit.fit();
    fit.fit();
    expect([term.cols, term.rows, term.options.fontSize]).toEqual([200, 30, 5]);
    fit.setViewerSize(null);
    expect([term.cols, term.rows, term.options.fontSize]).toEqual([100, 20, 10]);
  });

  it("never enlarges the text for a small viewer", () => {
    fit.setViewerSize({ cols: 40, rows: 10 });
    expect([term.cols, term.rows, term.options.fontSize]).toEqual([40, 10, 10]);
  });

  it("keeps a font size the user changes meanwhile", () => {
    fit.setViewerSize({ cols: 125, rows: 10 });
    expect(term.options.fontSize).toBe(8);
    fit.setFontSize(20);
    expect(term.options.fontSize).toBe(8);
    // 使用者選的剛好等於縮小後的字級，也要記得。
    fit.setFontSize(8);
    fit.setViewerSize(null);
    expect(term.options.fontSize).toBe(8);
  });
});

describe("viewer side", () => {
  it("measures how much fits, and skips a hidden view", () => {
    expect(sizeForBox({ width: 1015, height: 410 }, { width: 10, height: 20 })).toEqual({ cols: 100, rows: 20 });
    expect(sizeForBox({ width: 0, height: 0 }, { width: 10, height: 20 })).toBeNull();
  });
  it("scales the text so the whole remote screen is visible", () => {
    const cell = { width: 10, height: 20 };
    expect(fontForBox({ width: 1015, height: 400 }, cell, 10, { cols: 200, rows: 20 })).toBe(5);
    expect(fontForBox({ width: 1015, height: 800 }, cell, 10, { cols: 50, rows: 20 })).toBe(20);
    expect(fontForBox({ width: 100, height: 50 }, cell, 10, { cols: 300, rows: 100 })).toBe(5);
  });
});
