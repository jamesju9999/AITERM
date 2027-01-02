import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { openProjectView, useWantedProject } from "./openProject";

describe("打開某個專案", () => {
  it("畫面還沒開時先留著，掛上才取走，而且只取一次", () => {
    openProjectView("intake", "p1", "甲");
    const first = vi.fn();
    const a = renderHook(() => useWantedProject("intake", first));
    expect(first.mock.calls).toEqual([["p1"]]);
    a.unmount();
    const again = vi.fn();
    renderHook(() => useWantedProject("intake", again));
    expect(again).not.toHaveBeenCalled();
  });

  it("畫面已經開著就馬上收到；別的畫面的不會拿", () => {
    const [board, desk] = [vi.fn(), vi.fn()];
    renderHook(() => useWantedProject("board", board));
    renderHook(() => useWantedProject("intake", desk));
    act(() => openProjectView("board", "remote:p2", "乙"));
    expect(board).toHaveBeenCalledWith("remote:p2");
    expect(desk).not.toHaveBeenCalled();
  });
});
