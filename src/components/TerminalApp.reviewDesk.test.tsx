import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => new Promise(() => {})) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));
vi.mock("@tauri-apps/api/path", () => ({ homeDir: vi.fn(() => Promise.resolve("/home/test")) }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isFocused: () => Promise.resolve(true),
    onFocusChanged: () => Promise.resolve(() => {}),
    isMaximized: () => Promise.resolve(false),
    onResized: () => Promise.resolve(() => {}),
    maximize: () => Promise.resolve(),
    unmaximize: () => Promise.resolve(),
    minimize: () => Promise.resolve(),
    close: () => Promise.resolve(),
    startDragging: () => Promise.resolve(),
    onCloseRequested: () => Promise.resolve(() => {}),
    destroy: () => Promise.resolve(),
  }),
}));
vi.mock("@tauri-apps/plugin-notification", () => ({ sendNotification: vi.fn() }));

vi.mock("./ReviewView", () => ({
  ReviewView: ({ onOpenProject }: { onOpenProject: (id: string, name: string) => void }) => (
    <button onClick={() => onOpenProject("remote:a", "報價")}>跳到專案</button>
  ),
}));
vi.mock("./AgentCanvas", () => ({ AgentCanvasView: ({ initialProjectId }: { initialProjectId: string | null }) => <div data-testid="canvas">{initialProjectId}</div> }));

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
vi.mock("../hooks/useTerminalBlocks", () => ({
  useTerminalBlocks: () => ({
    blocks: [],
    isAlternateBuffer: false,
    submitCommand: vi.fn(),
    beginTrackedBlock: vi.fn(),
    appendOutput: vi.fn(),
    setBlockGitInfo: vi.fn(),
    termInstance: null,
  }),
}));
vi.mock("../hooks/useAgentMission", () => ({
  useAgentMission: () => ({
    agentMission: null,
    startMission: vi.fn(),
    stopMission: vi.fn(),
    addTokens: vi.fn(),
  }),
}));

vi.mock("./TestCenter", () => ({ TestCenterView: () => <div data-testid="tc" /> }));
vi.mock("./TaskBoard", () => ({ TaskBoardView: () => <div data-testid="board" /> }));

import { TerminalApp } from "./TerminalApp";
import { openProjectView } from "../lib/openProject";
import { LocaleProvider } from "../contexts/LocaleContext";
import { SESSION_TABS_KEY } from "../lib/sessionTabs";

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem(SESSION_TABS_KEY, JSON.stringify([{ title: "審核台", type: "review" }]));
});

describe("從審核台跳到專案", () => {
  it("開一個 Agent 協作分頁，已經開著就切過去，不會越開越多", async () => {
    render(<LocaleProvider><MemoryRouter><TerminalApp /></MemoryRouter></LocaleProvider>);
    const jump = await screen.findByText("跳到專案");
    fireEvent.click(jump);
    expect((await screen.findByTestId("canvas")).textContent).toBe("remote:a");
    fireEvent.click(jump);
    expect(screen.getAllByTestId("canvas")).toHaveLength(1);
  });
});

describe("從設定打開某個專案的功能", () => {
  it("已經開著的分頁就切過去，不重複開；看板與協作各走各的", async () => {
    render(<MemoryRouter><LocaleProvider><TerminalApp /></LocaleProvider></MemoryRouter>);
    await screen.findByText("跳到專案");
    act(() => openProjectView("test-center", "p1", "訂單"));
    expect(await screen.findByTestId("tc")).toBeTruthy();
    act(() => openProjectView("test-center", "p2", "報價"));
    expect(screen.getAllByTestId("tc")).toHaveLength(1);
    act(() => openProjectView("agent-canvas", "remote:p1", "訂單"));
    expect((await screen.findByTestId("canvas")).textContent).toBe("remote:p1");
    act(() => openProjectView("board", "remote:p1", "訂單"));
    expect(await screen.findByTestId("board")).toBeTruthy();
  });
});
