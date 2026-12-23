import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, waitFor, fireEvent, act } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";

// Same mocking setup as TerminalView.remoteBurstOutput.test.tsx — real
// useTerminalBlocks, real @xterm/xterm.
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string) => {
    if (cmd === "pty_create") return Promise.resolve("test-session");
    return new Promise(() => {});
  }),
}));

const listenHandlers = new Map<string, ((event: { payload: unknown }) => void)[]>();
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: (event: { payload: unknown }) => void) => {
    const arr = listenHandlers.get(event) ?? [];
    arr.push(handler);
    listenHandlers.set(event, arr);
    return Promise.resolve(() => {
      const idx = arr.indexOf(handler);
      if (idx >= 0) arr.splice(idx, 1);
    });
  }),
}));

vi.mock("@tauri-apps/api/path", () => ({ homeDir: vi.fn(() => Promise.resolve("/home/test")) }));

Element.prototype.scrollTo = Element.prototype.scrollTo || (() => {});
if (!window.matchMedia) {
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
}
class FakeResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}
(globalThis as unknown as { ResizeObserver: unknown }).ResizeObserver = FakeResizeObserver;

vi.mock("../hooks/useAgentMission", () => ({
  useAgentMission: () => ({
    agentMission: null,
    startMission: vi.fn(),
    stopMission: vi.fn(),
    addTokens: vi.fn(),
  }),
}));

import { TerminalView } from "./TerminalView";
import { LocaleProvider } from "../contexts/LocaleContext";

beforeEach(() => {
  listenHandlers.clear();
});

describe("已知 AI CLI 送出後，焦點要落在 xterm 輸入元素", () => {
  it("在輸入框送出 claude 之後 WarpInput 消失、xterm 的 textarea 持有焦點，且卡片列表隱藏（全畫面 xterm）", async () => {
    const { container } = render(
      <LocaleProvider>
        <MemoryRouter>
          <TerminalView tabId="tab-1" registerCloseGuard={() => {}} unregisterCloseGuard={() => {}} />
        </MemoryRouter>
      </LocaleProvider>,
    );

    const textarea = await waitFor(() => {
      const el = container.querySelector(".warp-input-textarea") as HTMLTextAreaElement | null;
      expect(el).not.toBeNull();
      return el!;
    });
    act(() => {
      textarea.focus();
      fireEvent.change(textarea, { target: { value: "claude" } });
    });
    act(() => {
      fireEvent.keyDown(textarea, { key: "Enter" });
    });

    await waitFor(() => {
      expect(container.querySelector(".warp-input-textarea")).toBeNull();
    });
    const helper = container.querySelector(".xterm-helper-textarea");
    expect(helper).not.toBeNull();
    expect(document.activeElement).toBe(helper);
    expect(container.querySelector(".aiterm-block-list")).toBeNull();
  });

  async function submitClaude() {
    const utils = render(
      <LocaleProvider>
        <MemoryRouter>
          <TerminalView tabId="tab-1" registerCloseGuard={() => {}} unregisterCloseGuard={() => {}} />
        </MemoryRouter>
      </LocaleProvider>,
    );
    const textarea = await waitFor(() => {
      const el = utils.container.querySelector(".warp-input-textarea") as HTMLTextAreaElement | null;
      expect(el).not.toBeNull();
      return el!;
    });
    act(() => {
      textarea.focus();
      fireEvent.change(textarea, { target: { value: "claude" } });
    });
    act(() => {
      fireEvent.keyDown(textarea, { key: "Enter" });
    });
    await waitFor(() => {
      expect(utils.container.querySelector(".warp-input-textarea")).toBeNull();
    });
    const helper = utils.container.querySelector(".xterm-helper-textarea") as HTMLTextAreaElement;
    return { ...utils, helper };
  }

  it("焦點掉到 body 後，按下可列印字元會把焦點拉回 xterm", async () => {
    const { helper } = await submitClaude();
    act(() => {
      (document.activeElement as HTMLElement | null)?.blur();
    });
    expect(document.activeElement).not.toBe(helper);
    act(() => {
      fireEvent.keyDown(document.body, { key: "1" });
    });
    expect(document.activeElement).toBe(helper);
  });

  it("視窗重新取得焦點時，把焦點拉回 xterm", async () => {
    const { helper } = await submitClaude();
    act(() => {
      (document.activeElement as HTMLElement | null)?.blur();
    });
    act(() => {
      fireEvent.focus(window);
    });
    expect(document.activeElement).toBe(helper);
  });

  it("別的輸入元素持有焦點時（例如搜尋列），不搶焦點", async () => {
    const { helper } = await submitClaude();
    const decoy = document.createElement("input");
    document.body.appendChild(decoy);
    act(() => {
      decoy.focus();
    });
    act(() => {
      fireEvent.keyDown(decoy, { key: "1" });
    });
    expect(document.activeElement).toBe(decoy);
    expect(document.activeElement).not.toBe(helper);
    document.body.removeChild(decoy);
  });

  it("選了畫面上的文字後按 Cmd/Ctrl+C 不搶焦點（否則選取會消失），接著打字仍會拉回", async () => {
    const { helper } = await submitClaude();
    const text = document.createElement("p");
    text.textContent = "側欄裡的回答";
    document.body.appendChild(text);
    act(() => { (document.activeElement as HTMLElement | null)?.blur(); });
    document.getSelection()!.selectAllChildren(text);
    for (const [mod, flag] of [["Meta", "metaKey"], ["Control", "ctrlKey"]]) {
      act(() => { fireEvent.keyDown(document.body, { key: mod, [flag]: true }); });
      act(() => { fireEvent.keyDown(document.body, { key: "c", [flag]: true }); });
      expect(document.activeElement).toBe(document.body);
    }
    act(() => { fireEvent.keyDown(document.body, { key: "c" }); });
    expect(document.activeElement).toBe(helper);

    // 沒有選取文字時照舊拉回，Ctrl+C 才送得到程式。
    act(() => { helper.blur(); });
    document.getSelection()!.removeAllRanges();
    act(() => { fireEvent.keyDown(document.body, { key: "Control", ctrlKey: true }); });
    expect(document.activeElement).toBe(helper);
    text.remove();
  });
});
