import { renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Terminal } from "@xterm/xterm";

const writeMock = vi.hoisted(() => vi.fn());
vi.mock("../../ipc/clipboard", () => ({ clipboardWriteText: writeMock }));

import { COPY_MAX_BASE64, COPY_WINDOW_MS, copyKeyHandled, decodeOsc52, useRemoteClipboard } from "./useRemoteClipboard";

const b64 = (s: string) => btoa(String.fromCharCode(...new TextEncoder().encode(s)));

let osc: ((data: string) => boolean) | null = null;
const dispose = vi.fn();
const term = {
  parser: { registerOscHandler: (code: number, h: (d: string) => boolean) => { if (code === 52) osc = h; return { dispose }; } },
} as unknown as Terminal;

function setup(over: Partial<{ isActive: boolean; canControl: boolean }> = {}) {
  const root = document.createElement("div");
  document.body.appendChild(root);
  renderHook(() => useRemoteClipboard({ term, rootRef: { current: root }, isActive: true, canControl: true, ...over }));
  return root;
}

beforeEach(() => {
  vi.useRealTimers();
  osc = null;
  writeMock.mockReset().mockResolvedValue(undefined);
});

describe("decodeOsc52", () => {
  it("解出 UTF-8 文字", () => expect(decodeOsc52(`c;${b64("複製 ok")}`)).toBe("複製 ok"));
  it("不回應讀取剪貼簿的要求", () => expect(decodeOsc52("c;?")).toBeNull());
  it("空內容、壞掉的 base64、壞掉的 UTF-8、沒有分號都忽略", () => {
    for (const d of ["c;", "c;@@@", `c;${btoa("\xff\xfe")}`, "abc"]) expect(decodeOsc52(d), d).toBeNull();
  });
  it("太大的內容忽略", () => {
    expect(decodeOsc52(`c;${"A".repeat(COPY_MAX_BASE64)}`)).not.toBeNull();
    expect(decodeOsc52(`c;${"A".repeat(COPY_MAX_BASE64 + 4)}`)).toBeNull();
  });
});

const drag = (root: HTMLElement) => {
  root.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  window.dispatchEvent(new Event("pointerup"));
};

describe("useRemoteClipboard", () => {
  it("在別的地方按下的滑鼠不算", () => {
    setup();
    window.dispatchEvent(new Event("pointerup"));
    osc!(`c;${b64("x")}`);
    expect(writeMock).not.toHaveBeenCalled();
  });
  it("剛放開滑鼠時，遠端程式複製的文字進到這台電腦的剪貼簿", () => {
    const root = setup();
    drag(root);
    expect(osc!(`c;${b64("hello")}`)).toBe(true);
    expect(writeMock).toHaveBeenCalledWith("hello");
  });
  it("剛按過鍵也算", () => {
    const root = setup();
    root.dispatchEvent(new KeyboardEvent("keydown", { key: "c", bubbles: true }));
    osc!(`c;${b64("hello")}`);
    expect(writeMock).toHaveBeenCalledWith("hello");
  });
  it("使用者沒有操作時不動剪貼簿（連線時的畫面重播、遠端自己送的）", () => {
    setup();
    expect(osc!(`c;${b64("old")}`)).toBe(true);
    expect(writeMock).not.toHaveBeenCalled();
  });
  it("操作過太久就不算", () => {
    vi.useFakeTimers();
    const root = setup();
    drag(root);
    vi.advanceTimersByTime(COPY_WINDOW_MS + 1);
    osc!(`c;${b64("late")}`);
    expect(writeMock).not.toHaveBeenCalled();
  });
  it.each([{ isActive: false }, { canControl: false }])("背景分頁或唯讀時不動剪貼簿 %o", (over) => {
    const root = setup(over);
    drag(root);
    osc!(`c;${b64("x")}`);
    expect(writeMock).not.toHaveBeenCalled();
  });
});

describe("copyKeyHandled（Windows／Linux 的 Ctrl+C）", () => {
  const key = (init: KeyboardEventInit, type = "keydown") => new KeyboardEvent(type, { cancelable: true, ...init });
  const sel = (text: string) => ({ hasSelection: () => text !== "", getSelection: () => text, clearSelection: vi.fn() });
  it("有選取文字時複製並清除選取，不送出中斷", () => {
    const s = sel("abc");
    const e = key({ key: "c", ctrlKey: true });
    expect(copyKeyHandled(s, e)).toBe(true);
    expect(e.defaultPrevented).toBe(true);
    expect(writeMock).toHaveBeenCalledWith("abc");
    expect(s.clearSelection).toHaveBeenCalled();
  });
  it("沒有選取時照舊送出 Ctrl+C", () => {
    expect(copyKeyHandled(sel(""), key({ key: "c", ctrlKey: true }))).toBe(false);
    expect(writeMock).not.toHaveBeenCalled();
  });
  it("其他按鍵不處理", () => {
    for (const init of [{ key: "c" }, { key: "c", metaKey: true }, { key: "c", ctrlKey: true, altKey: true }, { key: "x", ctrlKey: true }])
      expect(copyKeyHandled(sel("abc"), key(init))).toBe(false);
    expect(copyKeyHandled(sel("abc"), key({ key: "c", ctrlKey: true }, "keyup"))).toBe(false);
  });
});
