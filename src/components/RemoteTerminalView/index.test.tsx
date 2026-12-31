import React from "react";
import { act } from "react";
import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";

// 事件訂閱的假實作：測試自己保留 callback，之後手動觸發。
const handlers: Record<string, (v: never) => void> = {};
let capturedOscHandler: ((data: string) => boolean) | null = null;
// 設成陣列時，listen 回傳的 promise 會先卡住，直到測試手動放行——模擬真實
// Tauri：`listen()` 要跑一趟 IPC，後端處理完那一刻 listener 才真的存在。
// 呼叫 `listen()` 只代表「請求發出去了」，**不代表已經註冊好**。
let holdListens: Array<() => void> | null = null;
// 設成某個事件名時，那一個 listen 會失敗（reject）。
let failListen: string | null = null;
function captureHandler(name: string) {
  return (connId: string, cb: (v: never) => void) => {
    handlers[`${name}:${connId}`] = cb;
    if (failListen === name) return Promise.reject(new Error(`listen ${name} failed`));
    if (holdListens) {
      const pending = holdListens;
      return new Promise<() => void>((resolve) => pending.push(() => resolve(() => {})));
    }
    return Promise.resolve(() => {});
  };
}

const sendMock = vi.fn();
const disconnectMock = vi.fn().mockResolvedValue(undefined);
const resizeMock = vi.fn().mockResolvedValue(undefined);
const uploadDataMock = vi.fn();
const uploadPathMock = vi.fn();
let dropHandler: ((d: { paths: string[]; position: { x: number; y: number } }) => void) | null = null;
const readyMock = vi.fn().mockResolvedValue(undefined);

// Task 7 新增了 useProviderQuota(activeProviderId) 這顆會直接呼叫
// `@tauri-apps/api/core` 的 invoke("usage_quota", ...) 的 hook（不像
// listProviders/getConfig 那樣被這個檔案整個 mock 掉）。jsdom 下沒有
// Tauri，真的 invoke 會丟出同步例外，讓 React 在 effect 裡炸掉整棵樹——
// 這個檔案本來沒有任何東西會用到 core 的 invoke，跟
// TerminalView.closeGuard.test.tsx 等既有測試檔同一個做法：整個模組
// mock 成一個永遠不會 resolve/reject 的 promise，讓沒特別接住的呼叫
// 安靜掛著，不會意外把元件炸掉。
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => new Promise(() => {})) }));

vi.mock("../../ipc/shareViewer", () => ({
  onShareViewerGranted: captureHandler("granted"),
  onShareViewerData: captureHandler("data"),
  onShareViewerResync: captureHandler("resync"),
  onShareViewerControlChanged: captureHandler("control"),
  onShareViewerEnded: captureHandler("ended"),
  shareViewerSend: (...a: unknown[]) => sendMock(...a),
  shareViewerDisconnect: (...a: unknown[]) => disconnectMock(...a),
  shareViewerResize: (...a: unknown[]) => resizeMock(...a),
  shareViewerReady: (...a: unknown[]) => readyMock(...a),
  // 不走 captureHandler：進度事件不在「ready 之前必須註冊完」的清單裡。
  onShareViewerUpload: (connId: string, cb: (v: never) => void) => {
    handlers[`upload:${connId}`] = cb;
    return Promise.resolve(() => {});
  },
  shareViewerUploadData: (...a: unknown[]) => uploadDataMock(...a),
  shareViewerUploadPath: (...a: unknown[]) => uploadPathMock(...a),
  onFileDrop: (cb: typeof dropHandler) => {
    dropHandler = cb;
    return Promise.resolve(() => { dropHandler = null; });
  },
}));

// 只包一層 spy 在真正的 appendOutput 上，其餘完全用真的 hook——這個檔案
// mock 掉整個 @xterm/xterm，導致 useTerminalBlocks 內部 finalizeBlock 用
// 的無頭 headless Terminal 也一併被 mock，parseAnsiToRenderedLines 量不到
// 真正的 buffer 內容，卡片本體永遠是空的。要驗證「PTY 位元組真的有餵給
// appendOutput、而且解碼正確」，比起修那一層更深的 mock，直接在這個接點
// 上釘一根探針最直接可靠。
let appendOutputSpy: ReturnType<typeof vi.fn> | null = null;
// 只在底層的 appendOutput 參考真的變了才重新包一層 spy——`useTerminalBlocks`
// 真正回傳的 appendOutput 是穩定的 useCallback，參考不會變。RemoteTerminalView
// 內部用 `appendOutputRef` 橋接它，那個 ref 的同步 effect 依賴
// `[appendOutput]`，只有在參考真的變了才會重新賦值。如果這裡每次呼叫都無
// 條件包一個新的 vi.fn()，元件多轉譯一次（跟這次改動即時窗格夾法有關的
// 額外 useEffect 觸發，屬於正常、非預期外的重繪）就會讓 appendOutputSpy
// 指到一個全新物件，跟 appendOutputRef.current 實際指到的（第一次那個）
// 對不上，測試斷言永遠抓不到呼叫——不是元件真的沒呼叫 appendOutput。
let wrappedAppendOutput: unknown = null;
vi.mock("../../hooks/useTerminalBlocks", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../hooks/useTerminalBlocks")>();
  return {
    ...actual,
    useTerminalBlocks: (...args: Parameters<typeof actual.useTerminalBlocks>) => {
      const result = actual.useTerminalBlocks(...args);
      if (result.appendOutput !== wrappedAppendOutput) {
        wrappedAppendOutput = result.appendOutput;
        appendOutputSpy = vi.fn(result.appendOutput);
      }
      return { ...result, appendOutput: appendOutputSpy };
    },
  };
});

// xterm 在 jsdom 下量不到尺寸，用假的。
const writeMock = vi.fn((_data: unknown, callback?: () => void) => {
  // xterm's `write(data, callback)` invokes `callback` once the write is
  // flushed. `ansiBlockParser.ts`'s `parseAnsiToRenderedLines` (called from
  // inside `useTerminalBlocks`' `finalizeBlock`) awaits exactly this
  // callback on an internal headless `Terminal` instance — which, because
  // this file mocks the whole @xterm/xterm module, is also this same mock.
  // Without invoking the callback here, that internal await never
  // resolves and any test that drives a block to completion hangs forever.
  callback?.();
});
const clearMock = vi.fn();
// isRawKeyboardModeActive 期間 RemoteTerminalView 會呼叫 term.focus() 把
// 鍵盤焦點交給隱藏的 xterm 實例（見 index.tsx 的對應 useEffect 與
// scroll-area 的 onMouseDown）——共用單一模組層級的 mock，跟 writeMock/
// clearMock 同一個模式，測試才能直接斷言有沒有被呼叫過。
const focusMock = vi.fn();
// 可變動的假 buffer 狀態，讓測試能模擬「全螢幕程式（vim/htop 等）進入/
// 離開 alternate buffer」這個切換，並手動觸發 useTerminalBlocks 內部訂閱
// 的 onBufferChange callback——`active` 物件跨測試共用同一個參照，
// beforeEach 只重置它的欄位，不重新賦值，這樣即使元件重新掛載出新的
// Terminal 實例，讀到的都是同一份、當下正確的狀態。
const mockBufferActive: {
  type: "normal" | "alternate";
  cursorY: number;
  cursorX: number;
  baseY: number;
  viewportY: number;
} = { type: "normal", cursorY: 0, cursorX: 0, baseY: 0, viewportY: 0 };
let capturedBufferChangeHandler: (() => void) | null = null;
// useTerminalBlocks 現在還會掛兩個 CSI handler（Kitty keyboard protocol
// push/pop，見 useTerminalBlocks.ts 的 isRawKeyboardModeActive）。跟
// capturedOscHandler 同一個手法：測試自己保留 callback，之後手動觸發，
// 模擬遠端送出 `ESC[>Ps u` / `ESC[<u`。一定要幫這個假 Terminal 補上
// registerCsiHandler，否則 useTerminalBlocks 內部呼叫它會直接炸掉
// TypeError，讓這個檔案裡所有會掛載 RemoteTerminalView 的測試全部失敗。
let capturedRawKbPushHandler: (() => boolean) | null = null;
let capturedRawKbPopHandler: (() => boolean) | null = null;
let selectedText = "";
let measurable = false;
let visibleOptions: Record<string, unknown> = {};
let capturedKeyHandler: ((e: KeyboardEvent) => boolean) | null = null;
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    write = writeMock;
    clear = clearMock;
    open = vi.fn();
    dispose = vi.fn();
    onData = vi.fn();
    loadAddon = vi.fn();
    scrollToBottom = vi.fn();
    focus = focusMock;
    hasSelection = () => selectedText !== "";
    getSelection = () => selectedText;
    clearSelection = () => { selectedText = ""; };
    resize = vi.fn();
    attachCustomKeyEventHandler = vi.fn((h: (e: KeyboardEvent) => boolean) => {
      capturedKeyHandler = h;
    });
    cols = 80;
    rows = 24;
    modes = { bracketedPasteMode: true };
    options: Record<string, unknown>;
    constructor(options: Record<string, unknown> = {}) {
      this.options = { ...options };
      // 預設量不到（jsdom）；要測尺寸的測試把 measurable 打開：字級 10 時一格 10×20。
      const opts = this.options;
      Object.assign(this, {
        _core: { _renderService: { dimensions: { css: { cell: {
          get width() { return measurable ? Number(opts.fontSize) : 0; },
          get height() { return measurable ? Number(opts.fontSize) * 2 : 0; },
        } } } } },
      });
      if (options.fontSize) visibleOptions = opts;
    }
    parser = {
      registerOscHandler: vi.fn((code: number, handler: (data: string) => boolean) => {
        if (code === 133) capturedOscHandler = handler;
        return { dispose: vi.fn() };
      }),
      registerCsiHandler: vi.fn((id: { prefix?: string; final: string }, handler: () => boolean) => {
        if (id.prefix === ">") capturedRawKbPushHandler = handler;
        if (id.prefix === "<") capturedRawKbPopHandler = handler;
        return { dispose: vi.fn() };
      }),
    };
    buffer = {
      onBufferChange: vi.fn((cb: () => void) => {
        capturedBufferChangeHandler = cb;
        return { dispose: vi.fn() };
      }),
      active: mockBufferActive,
    };
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit = vi.fn(); } }));

// Task 7：Agent 迴圈整個搬進 RemoteAiPanel 了——這個檔案只驗證
// RemoteTerminalView 有沒有正確把 /agent、/ai、abort() 轉交給它，不需要
// 再驅動真正的 chat-agent 迴圈（那是 RemoteAiPanel.test.tsx 的事）。用一個
// 極簡的假元件取代：捕捉轉交進來的 ref，isOpen 時渲染一個可辨識的
// placeholder。
const { mockSubmitAgent, mockSend, mockAbort } = vi.hoisted(() => ({
  mockSubmitAgent: vi.fn(),
  mockSend: vi.fn(),
  mockAbort: vi.fn(),
}));
vi.mock("./RemoteAiPanel", async () => {
  const React = await import("react");
  return {
    RemoteAiPanel: React.forwardRef((props: { isOpen: boolean }, ref: React.Ref<unknown>) => {
      React.useImperativeHandle(ref, () => ({
        submitAgent: mockSubmitAgent,
        send: mockSend,
        abort: mockAbort,
      }));
      if (!props.isOpen) return null;
      return <div data-testid="remote-ai-panel">mock remote ai panel</div>;
    }),
  };
});

// listProviders 走 Tauri invoke，測試環境沒有——回一份固定清單。
vi.mock("../../ipc/provider", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../ipc/provider")>();
  return {
    ...actual,
    listProviders: vi.fn().mockResolvedValue([
      { id: "p1", display_name: "Test Provider", provider_type: "openai", is_default: true, model: "gpt-4o-mini" },
    ]),
  };
});

// getConfig 走 Tauri invoke，測試環境沒有——回一份預設設定，元件裡的
// maxAgentStepsRef 才有確定值。
vi.mock("../../ipc/config", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../ipc/config")>();
  return {
    ...actual,
    getConfig: vi.fn().mockResolvedValue({ execution_mode: "graded", max_agent_steps: 5 }),
  };
});

// jsdom doesn't implement ResizeObserver — kept as a no-op global shim in
// case something else in the render tree still expects it to exist
// (harmless if nothing does).
class FakeResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}
(globalThis as unknown as { ResizeObserver: unknown }).ResizeObserver = FakeResizeObserver;

// jsdom doesn't implement Element.scrollTo either — same category as the
// ResizeObserver shim above. Needed as a real (stubbable) no-op, not just an
// optional-chained call site, because one of this file's tests spies on it
// with `vi.spyOn(HTMLElement.prototype, "scrollTo")`, which requires the
// property to already exist on the prototype.
if (!window.HTMLElement.prototype.scrollTo) {
  window.HTMLElement.prototype.scrollTo = () => {};
}

import { RemoteTerminalView, formatElapsed, readRecentOutput } from "./index";
import { addBookmark } from "../CommandBookmarks";
import { translations } from "../../lib/i18n";
import { getConfig } from "../../ipc/config";

// 沒有 LocaleProvider 包這個元件時，useLocale() 會退回讀 localStorage，
// 每個測試開始前都被清空（見下面 beforeEach），所以固定落在 "zh-TW"。
const t = translations["zh-TW"];

beforeEach(() => {
  for (const k of Object.keys(handlers)) delete handlers[k];
  holdListens = null;
  failListen = null;
  capturedOscHandler = null;
  measurable = false;
  resizeMock.mockClear();
  capturedBufferChangeHandler = null;
  capturedRawKbPushHandler = null;
  capturedRawKbPopHandler = null;
  mockBufferActive.type = "normal";
  mockBufferActive.cursorY = 0;
  mockBufferActive.cursorX = 0;
  mockBufferActive.baseY = 0;
  mockBufferActive.viewportY = 0;
  appendOutputSpy = null;
  wrappedAppendOutput = null;
  mockSubmitAgent.mockClear();
  mockSend.mockClear();
  mockAbort.mockClear();
  writeMock.mockClear();
  clearMock.mockReset();
  focusMock.mockClear();
  sendMock.mockReset();
  disconnectMock.mockReset().mockResolvedValue(undefined);
  uploadDataMock.mockReset().mockResolvedValue("/tmp/r/shot.png");
  uploadPathMock.mockReset().mockResolvedValue("/tmp/r/dropped.txt");
  dropHandler = null;
  // localStorage 在 jsdom 下跨測試持續存在——書籤資料若不清，會讓某一個
  // 測試種下的種子書籤滲透到其他測試（例如「沒有書籤時仍然會渲染空清單」
  // 這個假設被悄悄打破）。每個測試開始前都重置成乾淨狀態。
  window.localStorage.removeItem("aiterm-command-bookmarks");
});

describe("終端機大小", () => {
  const box = { w: 1033, h: 814 }; // 扣掉邊框與捲軸是 1000×800
  beforeEach(() => {
    measurable = true;
    localStorage.setItem("aiterm-font-size", "10");
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => box.w);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => box.h);
  });
  afterEach(() => {
    vi.restoreAllMocks();
    localStorage.removeItem("aiterm-font-size");
    localStorage.removeItem("aiterm-remote-zoom-to-fit");
  });
  const grant = async (over: Record<string, unknown>) => {
    render(<RemoteTerminalView tabId="t1" connId="c1" sas="" isActive hostLabel="h" onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c1"]).toBeDefined());
    act(() => handlers["granted:c1"]({ mode: "control", cols: 200, rows: 40, hostOs: "macos", ...over } as never));
  };

  it("asks the host to use this window's size when the host allows it", async () => {
    await grant({ viewerSize: true });
    expect(resizeMock).toHaveBeenLastCalledWith("c1", 100, 40);
    expect(screen.queryByRole("button", { name: t.remote_zoom_on })).toBeNull();
    // 主控端照做之後的通知沒有這個旗標，不可以因此停掉；失去控制權才停。
    act(() => handlers["granted:c1"]({ mode: "", cols: 100, rows: 40, hostOs: "" } as never));
    expect(screen.queryByRole("button", { name: t.remote_zoom_on })).toBeNull();
    resizeMock.mockClear();
    act(() => handlers["control:c1"]("read_only" as never));
    expect(resizeMock).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: t.remote_zoom_on })).toBeInTheDocument();
  });

  it("never asks an older host or while view-only", async () => {
    await grant({});
    act(() => handlers["granted:c1"]({ mode: "read_only", cols: 200, rows: 40, hostOs: "macos", viewerSize: true } as never));
    expect(resizeMock).not.toHaveBeenCalled();
  });

  it("zooms the text so the host's whole screen fits, and back", async () => {
    await grant({});
    expect(visibleOptions.fontSize).toBe(10);
    await userEvent.click(screen.getByRole("button", { name: t.remote_zoom_on }));
    expect(visibleOptions.fontSize).toBe(5); // 200 欄 × 10 → 要縮成一半
    expect(localStorage.getItem("aiterm-remote-zoom-to-fit")).toBe("1");
    await userEvent.click(screen.getByRole("button", { name: t.remote_zoom_off }));
    expect(visibleOptions.fontSize).toBe(10);
  });
});

describe("RemoteTerminalView", () => {
  it("shows its own verification code for the user to read out", async () => {
    // 觀看端**必須**顯示自己算出的碼——那是要唸給對方聽的。主控端相反，
    // 那邊絕不顯示自己的碼（否則會照抄而不問對方）。兩邊不對稱是刻意的。
    //
    // SAS 走 prop 而不是事件：它在連線建立當下就已知，而這個元件要等分頁
    // 開好才掛載——用事件送必然遺失。實機測試就是這樣抓到的。
    render(<RemoteTerminalView tabId="t1" connId="c1" sas="4917" isActive onConnectClick={vi.fn()} />);
    expect(await screen.findByText("4917")).toBeInTheDocument();
  });

  it("ready 要等每個 listener 在後端真的註冊完成才呼叫，不是請求一發出就呼叫", async () => {
    // **下面那條舊測試抓不到這個 bug。** 它在 `onShareViewerGranted(...)` 被
    // 呼叫的當下就記錄 handler，而 mock 回傳的 promise 早就 resolve 了——所以
    // 它驗的是「listen 被要求了沒」，不是「listen 註冊完成了沒」，而那正是
    // bug 本身的錯誤。
    //
    // 真實 Tauri 的 `listen()` 要跑一趟 IPC，後端處理完那一刻 listener 才存在；
    // `shareViewerReady` 也是一趟 IPC。兩者在後端可能以任意順序完成：ready 先到
    // 的話，pump 就在 listener 掛上之前送出 `Granted`，事件消失，畫面卡在
    // 「等待對方同意」並顯示 4 位數——使用者兩次從地址簿連線都撞到。
    // 時序決定成敗，所以時好時壞。
    holdListens = [];
    render(<RemoteTerminalView tabId="t1" connId="c10" sas="4917" isActive onConnectClick={vi.fn()} />);

    // 五個 listen 請求都發出去了，但一個都還沒註冊完成。
    await waitFor(() => expect(holdListens!.length).toBe(5));
    await act(async () => {});
    expect(readyMock).not.toHaveBeenCalledWith("c10");

    const release = holdListens!;
    holdListens = null;
    await act(async () => {
      for (const r of release) r();
    });
    await waitFor(() => expect(readyMock).toHaveBeenCalledWith("c10"));
  });

  it("有一個 listen 失敗時仍然放行後端，不會整條連線卡死", async () => {
    // 用 Promise.all 的話，任何一個 listen reject 就讓 ready 永遠不被呼叫——
    // 連已經掛好的 granted/data 都收不到任何東西，畫面必定卡在等待同意。
    failListen = "resync";
    render(<RemoteTerminalView tabId="t1" connId="c11" sas="4917" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(readyMock).toHaveBeenCalledWith("c11"));
  });

  // **這條只驗到「listen 在 ready 之前被要求了」，驗不到「註冊完成」。**
  // 它在 `onShareViewer*()` 被呼叫的當下就記錄 handler，而 mock 回傳的 promise
  // 早已 resolve——把元件改回「發出 listen 就同步呼叫 ready」（真實的 bug），
  // 這條照樣是綠的。真正會分勝負的是上面那條「ready 要等每個 listener 在後端
  // 真的註冊完成」。這條留著，因為它仍擋得住「先 ready 才發 listen」這種更粗的錯。
  it("tells the backend it is listening, and only after every listener is registered", async () => {
    // 實機抓到的 bug：金鑰模式下主控端是**瞬間**核准的，所以 `Granted` 在這個
    // 元件掛載並訂閱之前就發出去了。Tauri 事件不重播，畫面因此永遠停在
    // 「等待對方同意」。短碼模式踩不到，只因為人要花好幾秒才按同意。
    //
    // 修法是後端先不送、等前端說「我在聽了」。所以這裡要驗的不只是「有呼叫
    // ready」，而是**呼叫的時機在所有 listener 都註冊完之後**——先呼叫再訂閱
    // 的話 race 原封不動地還在，而且一樣不會有任何測試變紅。
    // **要在 ready 被呼叫的當下拍快照**，不能等 waitFor 解決之後再檢查
    // handlers——那時候 effect 早就整個跑完，所有 listener 當然都在，這個
    // 斷言會恆真而分辨不出順序。
    let registeredWhenReady: string[] = [];
    readyMock.mockImplementation((id: string) => {
      registeredWhenReady = Object.keys(handlers).filter((k) => k.endsWith(`:${id}`));
      return Promise.resolve();
    });

    render(<RemoteTerminalView tabId="t1" connId="c9" sas="4917" isActive onConnectClick={vi.fn()} />);

    await waitFor(() => expect(readyMock).toHaveBeenCalledWith("c9"));

    for (const kind of ["granted", "data", "resync", "control", "ended"]) {
      expect(
        registeredWhenReady,
        `ready 在 ${kind} 的 listener 註冊之前就被呼叫了——race 原封不動`,
      ).toContain(`${kind}:c9`);
    }
  });

  it("全螢幕程式裡按 Ctrl+V 交給瀏覽器貼上，不送出控制字元；其他按鍵照舊交給 xterm", async () => {
    capturedKeyHandler = null;
    render(<RemoteTerminalView tabId="t1" connId="c1" sas="4821" isActive onConnectClick={() => {}} />);
    await waitFor(() => expect(capturedKeyHandler).not.toBeNull());
    const key = (init: KeyboardEventInit, type = "keydown") => capturedKeyHandler!(new KeyboardEvent(type, init));
    expect(key({ key: "v", ctrlKey: true })).toBe(false);
    expect(key({ key: "c", ctrlKey: true })).toBe(true);
    expect(key({ key: "v" })).toBe(true);
    expect(key({ key: "v", ctrlKey: true, altKey: true })).toBe(true);
  });

  it("有選取文字時 Ctrl+C 不交給 xterm，清掉選取後的下一次才是中斷", async () => {
    capturedKeyHandler = null;
    render(<RemoteTerminalView tabId="t1" connId="c1" sas="4821" isActive onConnectClick={() => {}} />);
    await waitFor(() => expect(capturedKeyHandler).not.toBeNull());
    selectedText = "abc";
    const press = () => capturedKeyHandler!(new KeyboardEvent("keydown", { key: "c", ctrlKey: true }));
    expect(press()).toBe(false);
    expect(press()).toBe(true);
  });

  it("does not send keystrokes while read-only", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c2" sas="1111" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c2"]).toBeDefined());

    handlers["granted:c2"]({ mode: "read_only", cols: 80, rows: 24 } as never);

    // 伺服器端還有一道 may_send_input 檢查，但前端這層是給使用者的回饋：
    // 唯讀時按鍵**根本不送出**，而不是送了被拒絕。
    // 用 getAllByText：工具列的連線狀態文字（Task 1 新增）跟這個既有的
    // 唯讀橫幅剛好都含有「唯讀」/「Read-only」字樣，兩處都出現才是預期
    // 行為，不是誰取代誰。
    await waitFor(() => expect(screen.getAllByText(/唯讀|Read-only/).length).toBeGreaterThan(0));
    expect(sendMock).not.toHaveBeenCalled();
  });

  it("clears the screen before a resync replay", async () => {
    // 漏掉的位元組可能截斷 ANSI 逃脫序列——帶著壞掉的畫面繼續是不會自己好的。
    render(<RemoteTerminalView tabId="t1" connId="c3" sas="2222" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["resync:c3"]).toBeDefined());

    handlers["resync:c3"](undefined as never);

    // 走跟輸出同一個佇列；clear() 會留下游標那一行，重播後變成重複的字。
    await waitFor(() => expect(writeMock).toHaveBeenCalled());
    expect(new TextDecoder().decode(writeMock.mock.calls[0][0] as Uint8Array)).toBe("\x1b[?1049l\x1bc");
    expect(clearMock).not.toHaveBeenCalled();
  });

  it("keeps the last screen and explains why the connection ended", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c4" sas="3333" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["ended:c4"]).toBeDefined());

    handlers["ended:c4"]("host_stopped_sharing" as never);

    // 不清空畫面——最後看到的內容仍要能閱讀。
    expect(clearMock).not.toHaveBeenCalled();
    expect(
      await screen.findByText(/對方停止分享了|They stopped sharing/),
    ).toBeInTheDocument();
  });

  it("explains a CLI host key mismatch instead of the generic fallback", async () => {
    // `endReasonText` 的 fallback 會讓漏掉 i18n 項目這件事完全不會有測試
    // 變紅——只會退化成通用句子。這裡釘住 host_auth_failed 一定要對到專屬
    // 文案，而不是「那個終端機已經關閉」這種通用 fallback。
    render(<RemoteTerminalView tabId="t1" connId="c19" sas="1919" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["ended:c19"]).toBeDefined());

    handlers["ended:c19"]("host_auth_failed" as never);

    expect(
      await screen.findByText(/主機金鑰不符|host's key does not match/),
    ).toBeInTheDocument();
    expect(screen.queryByText(/那個終端機已經關閉|That terminal has closed/)).not.toBeInTheDocument();
  });

  it("shows a human sentence for an unrecognised end reason", async () => {
    // spec 要求「不能有『未知錯誤』」。真的收到沒見過的 reason 時（例如
    // 對方是更新版），也要給一句人話而不是原始字串。
    render(<RemoteTerminalView tabId="t1" connId="c5" sas="4444" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["ended:c5"]).toBeDefined());

    handlers["ended:c5"]("something_from_the_future" as never);

    expect(screen.queryByText("something_from_the_future")).not.toBeInTheDocument();
  });

  it("disables WarpInput while read-only", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c8" sas="7777" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c8"]).toBeDefined());

    handlers["granted:c8"]({ mode: "read_only", cols: 80, rows: 24, hostOs: "linux" } as never);

    await waitFor(() => {
      const textarea = screen.getByPlaceholderText(/輸入指令|Type a command/i);
      expect(textarea).toBeDisabled();
    });
  });

  it("工具列顯示位址與連線狀態文字，隨 phase 變化", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c17" sas="1717" isActive hostLabel="10.10.41.1:50281" onConnectClick={vi.fn()} />);

    // 等待核准中：顯示位址與等待文字，不顯示任何連線時間或模式字樣。
    // 用 getAllByText：工具列的連線狀態文字跟既有的等待橫幅剛好都含有
    // 這句等待文字，兩處都出現才是預期行為，不是誰取代誰。
    expect(await screen.findByText(/10\.10\.41\.1:50281/)).toBeInTheDocument();
    expect(screen.getAllByText(/等待對方同意|Waiting for them to accept/).length).toBeGreaterThan(0);
    expect(screen.queryByText(/已連線|Connected/)).not.toBeInTheDocument();

    await waitFor(() => expect(handlers["granted:c17"]).toBeDefined());
    act(() => {
      handlers["granted:c17"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    // 已連線：顯示模式文字。
    await waitFor(() => {
      expect(screen.getByText(/已連線.*控制模式|Connected.*Control mode/)).toBeInTheDocument();
    });

    // 唯讀模式文字沿用既有翻譯鍵，兩者用同一個 phase 走一次確認切得過去。
    act(() => {
      handlers["control:c17"]("read_only" as never);
    });
    await waitFor(() => {
      expect(screen.getByText(/已連線.*唯讀|Connected.*Read-only/)).toBeInTheDocument();
    });

    // 連線結束：顯示結束文字，不再顯示模式或連線時間。
    await waitFor(() => expect(handlers["ended:c17"]).toBeDefined());
    act(() => {
      handlers["ended:c17"]("host_stopped_sharing" as never);
    });
    await waitFor(() => {
      expect(screen.getByText(/連線已結束|Connection ended/)).toBeInTheDocument();
    });
  });

  it("已連線時間從進入 live 那一刻開始每秒遞增，控制權變更不會讓它歸零", async () => {
    // 先在真實時鐘下把訂閱掛好、拿到 handler——mock 是靠 Promise.then()
    // 交回 handler 的，需要至少一次微任務循環；`waitFor` 內部靠
    // setInterval/setTimeout 重試，一旦提早換成假時鐘、又沒有明確
    // advanceTimersByTime 推它一把，這個 waitFor 永遠不會被再檢查一次，
    // 會一路掛到 vitest 的測試逾時，且 try/finally 的 useRealTimers()
    // 因為外層 promise 從未真正 settle 也不會執行，殃及後面所有測試。
    // 所以進假時鐘的時機延後到這裡：只在真的要控制「時間流逝」的段落
    // （tick 累加）才切換，切換後全程改用 act() 同步斷言，不再用
    // await waitFor()。
    render(<RemoteTerminalView tabId="t1" connId="c18" sas="1818" isActive hostLabel="10.10.41.1:50281" onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c18"]).toBeDefined());
    await waitFor(() => expect(handlers["control:c18"]).toBeDefined());

    vi.useFakeTimers();
    try {
      act(() => {
        handlers["granted:c18"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
      });

      // 剛進 live：還沒經過任何一次 1 秒 tick，顯示 0s。
      expect(screen.getByText(/已連線 0s|Connected 0s/)).toBeInTheDocument();

      act(() => {
        vi.advanceTimersByTime(3000);
      });
      expect(screen.getByText(/已連線 3s|Connected 3s/)).toBeInTheDocument();

      // 控制權變更（同樣是 phase.kind === "live"，只是 mode 換了）不該讓
      // 已經走了的秒數歸零——這是 connectedAtRef 用 `=== null` 判斷、
      // 只在第一次進 live 時寫入的用意所在。
      act(() => {
        handlers["control:c18"]("read_only" as never);
      });
      act(() => {
        vi.advanceTimersByTime(2000);
      });
      expect(screen.getByText(/已連線 5s|Connected 5s/)).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("點指令書籤按鈕開啟選單，選擇後把指令文字填進輸入框", async () => {
    // CommandBookmarksPicker 選擇後是透過全域事件 warp-fill-command 跟
    // WarpInput 溝通（跟 TerminalView.tsx 完全同一條路徑）——這裡直接
    // 監聽這個事件確認有正確送出，不用真的去戳 WarpInput 內部狀態。
    const fillSpy = vi.fn();
    window.addEventListener("warp-fill-command", fillSpy);
    try {
      // 種一筆書籤，讓選單裡真的有東西可以點——不種資料的話只能驗證
      // 「選單開了」，驗證不到 onSelect 真的把指令文字送出去這件事（見
      // RemoteTerminalView/index.tsx 的 onSelect：
      // `window.dispatchEvent(new CustomEvent("warp-fill-command", { detail: { cmd } }))`）。
      // name 刻意跟 command 不同字串：CommandBookmarksPicker 沒給 name 時
      // 預設用 command 本身（見 CommandBookmarks.tsx 的 addBookmark），
      // 會讓 .bookmarks-item-name 跟 .bookmarks-item-cmd 兩處文字重複，
      // findByText 因「多個符合」直接丟例外——給不同的 name 讓指令文字
      // 在畫面上只出現一次，才能用文字直接定位到要點的項目。
      addBookmark("echo seeded", "Seeded Bookmark");

      render(<RemoteTerminalView tabId="t1" connId="c19" sas="1919" isActive hostLabel="10.10.41.1:50281" onConnectClick={vi.fn()} />);

      const bookmarkBtn = await screen.findByTitle(/儲存至書籤|Save to Bookmarks/i);
      await userEvent.click(bookmarkBtn);

      // 用 querySelector(".bookmarks-dialog") 而不是文字比對確認選單開了：
      // 工具列按鈕本身跟選單標題用的是同一個翻譯鍵（跟 TerminalView.tsx
      // 完全同一個模式），純文字比對會同時命中按鈕跟選單標題兩處。
      await waitFor(() => {
        expect(document.querySelector(".bookmarks-dialog")).toBeInTheDocument();
      });

      const bookmarkItem = await screen.findByText("echo seeded");
      await userEvent.click(bookmarkItem);

      // 選擇後：真的送出了 warp-fill-command，且 detail.cmd 是選到的那
      // 一筆指令文字——不是隨便什麼事件都算數。
      await waitFor(() => expect(fillSpy).toHaveBeenCalled());
      const event = fillSpy.mock.calls[0][0] as CustomEvent<{ cmd: string }>;
      expect(event.detail).toEqual({ cmd: "echo seeded" });

      // 選擇後選單應該關閉（onSelect 裡的 setBookmarksOpen(false)）。
      await waitFor(() => {
        expect(document.querySelector(".bookmarks-dialog")).not.toBeInTheDocument();
      });
    } finally {
      window.removeEventListener("warp-fill-command", fillSpy);
    }
  });

  it("控制模式下 Ask AI 按鈕可點，點了開啟 RemoteAiPanel", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c20" sas="2020" isActive hostLabel="10.10.41.1:50281" onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c20"]).toBeDefined());
    act(() => {
      handlers["granted:c20"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    const askAiBtn = await screen.findByRole("button", { name: /Ask AI/i });
    expect(askAiBtn).not.toBeDisabled();
    await userEvent.click(askAiBtn);

    expect(await screen.findByTestId("remote-ai-panel")).toBeInTheDocument();
  });

  it("唯讀模式下 Ask AI 按鈕停用", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c23" sas="2323" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c23"]).toBeDefined());
    act(() => {
      handlers["granted:c23"]({ mode: "read_only", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Ask AI/i })).toBeDisabled();
    });
  });

  it("/agent 指令透過 WarpInput 送出時轉交給 RemoteAiPanel.submitAgent，不把字面指令送給對方", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c9" sas="8888" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c9"]).toBeDefined());
    act(() => {
      handlers["granted:c9"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    const textarea = await screen.findByPlaceholderText(/輸入指令|Type a command/i);
    await waitFor(() => expect(textarea).not.toBeDisabled());

    await userEvent.type(textarea, "/agent tidy up{Enter}");

    // 若 /agent 被當成一般指令走 submitCommand，sendMock 會收到含這串字的
    // 位元組——這裡要求它不會，代表確實走了 RemoteAiPanel 分支。
    expect(sendMock).not.toHaveBeenCalledWith("c9", expect.stringContaining("/agent tidy up"));
    expect(await screen.findByTestId("remote-ai-panel")).toBeInTheDocument();
    expect(mockSubmitAgent).toHaveBeenCalledWith("tidy up");
    expect(mockSend).not.toHaveBeenCalled();
  });

  it("/ai 指令透過 WarpInput 送出時轉交給 RemoteAiPanel.send", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c33" sas="3300" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c33"]).toBeDefined());
    act(() => {
      handlers["granted:c33"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    const textarea = await screen.findByPlaceholderText(/輸入指令|Type a command/i);
    await waitFor(() => expect(textarea).not.toBeDisabled());

    await userEvent.type(textarea, "/ai what is this{Enter}");

    expect(sendMock).not.toHaveBeenCalledWith("c33", expect.stringContaining("/ai what is this"));
    expect(await screen.findByTestId("remote-ai-panel")).toBeInTheDocument();
    expect(mockSend).toHaveBeenCalledWith("what is this");
    expect(mockSubmitAgent).not.toHaveBeenCalled();
  });

  it("重新同步 → 呼叫 RemoteAiPanel.abort()", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c30" sas="3030" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c30"]).toBeDefined());
    act(() => {
      handlers["granted:c30"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    await waitFor(() => expect(handlers["resync:c30"]).toBeDefined());
    act(() => {
      handlers["resync:c30"](undefined as never);
    });

    expect(mockAbort).toHaveBeenCalledWith(t.remote_agent_stopped_resync);
  });

  it("失去控制權（降為唯讀）→ 呼叫 RemoteAiPanel.abort()", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c31" sas="3131" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c31"]).toBeDefined());
    act(() => {
      handlers["granted:c31"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    await waitFor(() => expect(handlers["control:c31"]).toBeDefined());
    act(() => {
      handlers["control:c31"]("read_only" as never);
    });

    expect(mockAbort).toHaveBeenCalledWith(t.remote_agent_stopped_control_lost);
  });

  it("連線結束 → 呼叫 RemoteAiPanel.abort()", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c32" sas="3232" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c32"]).toBeDefined());
    act(() => {
      handlers["granted:c32"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });

    await waitFor(() => expect(handlers["ended:c32"]).toBeDefined());
    act(() => {
      handlers["ended:c32"]("host_stopped_sharing" as never);
    });

    expect(mockAbort).toHaveBeenCalledWith(t.remote_agent_stopped_ended);
  });

  it("clears the block list on resync, not just the xterm buffer", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c10" sas="9999" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c10"]).toBeDefined());
    handlers["granted:c10"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    const textarea = await screen.findByPlaceholderText(/輸入指令|Type a command/i);
    await waitFor(() => expect(textarea).not.toBeDisabled());
    await userEvent.type(textarea, "echo hi{Enter}");

    // 先確認卡片真的出現了——不然這個測試就算沒接 clearAllBlocks 也會通過
    // （之前就是這樣：running 中的區塊本來就不會渲染，跟 resync 有沒有清
    // 卡片無關，測試從沒有真的紅過）。用捕捉到的 OSC 133 handler 模擬指令
    // 執行完成，讓區塊真正變成 completed 並產生 renderedLines。
    await waitFor(() => expect(capturedOscHandler).toBeTruthy());
    act(() => {
      capturedOscHandler!("D;0");
    });
    expect(await screen.findByText("echo hi")).toBeInTheDocument();

    await waitFor(() => expect(handlers["resync:c10"]).toBeDefined());
    handlers["resync:c10"](undefined as never);

    // Resync 之後不該還看得到 resync 之前追蹤的指令卡片標題。
    await waitFor(() => {
      expect(screen.queryByText("echo hi")).not.toBeInTheDocument();
    });
  });

  it("decodes incoming PTY bytes as UTF-8 and feeds them into appendOutput, not just onto the xterm screen", async () => {
    // 實機測試抓到的 bug：`onShareViewerData` 只把位元組寫進 xterm 畫面，
    // 從沒呼叫 `appendOutput`——分段卡片的 rawOutput 永遠是空字串，卡片
    // 因此只有指令文字跟耗時，完全看不到任何輸出內容（連 ls 的檔案清單
    // 都不見）。這個測試釘住兩件事：appendOutput 真的有被呼叫；傳進去的
    // 是正確解碼的 UTF-8 字串，不是 atob() 那種一 byte 一字元的 Latin1
    // 亂碼——這個 repo 的實際檔名經常含中文，錯誤解碼會直接看得出來。
    render(<RemoteTerminalView tabId="t1" connId="c11" sas="1234" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c11"]).toBeDefined());
    handlers["granted:c11"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    await waitFor(() => expect(handlers["data:c11"]).toBeDefined());
    const utf8Text = "20260818提供報告\r\n";
    // 用瀏覽器原生 API 編碼——這個檔案的其他地方也是這樣處理 base64
    // （見 onShareViewerData 本身用 atob 解碼），這裡刻意不用 Node 的
    // Buffer：這個 repo 的 tsconfig「types」欄位限制過，不含 node，用了
    // 會讓 `npx tsc -b` 報錯（見其他測試檔案踩過同一個坑的註解）。
    const utf8Bytes = new TextEncoder().encode(utf8Text);
    const base64 = btoa(String.fromCharCode(...utf8Bytes));
    act(() => {
      handlers["data:c11"](base64 as never);
    });

    await waitFor(() => expect(appendOutputSpy).not.toBeNull());
    expect(appendOutputSpy).toHaveBeenCalledWith(utf8Text);
  });

  it("指令完成後（renderedLines 就緒）進入卡片列表，且不會因為狀態切換而消失", async () => {
    // 跟 liveRows 那套即時窗格夾高機制不同：現在不論是不是還在
    // running，只要有 renderedLines 就會進卡片列表（見 JSX 的
    // `.filter((b) => b.renderedLines)`）。這個測試沒有透過 OSC 133 C
    // 走 marker 路徑（WarpInput 送出的指令不會自己模擬 shell 回應），
    // 所以 renderedLines 要等 D 觸發 finalizeBlock 的 fallback 解析才會
    // 被設定——這是這個 mock 環境的既有限制，不是「running 中永遠看不到
    // 卡片」的斷言（真正的 shell 回應會觸發 C，讓 running 中也能透過
    // scheduleLiveRender 持續更新 renderedLines）。
    render(<RemoteTerminalView tabId="t1" connId="c12" sas="1212" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c12"]).toBeDefined());
    handlers["granted:c12"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    const textarea = await screen.findByPlaceholderText(/輸入指令|Type a command/i);
    await waitFor(() => expect(textarea).not.toBeDisabled());
    await userEvent.type(textarea, "echo hi{Enter}");

    // 還沒有 renderedLines，卡片列表裡還看不到這個區塊。
    expect(screen.queryByText("echo hi")).not.toBeInTheDocument();

    await waitFor(() => expect(handlers["data:c12"]).toBeDefined());
    act(() => {
      handlers["data:c12"](btoa("hi\r\n") as never);
    });

    await waitFor(() => expect(capturedOscHandler).toBeTruthy());
    act(() => {
      capturedOscHandler!("D;0");
    });

    // D 觸發 finalizeBlock 之後才進卡片列表，且維持顯示。
    expect(await screen.findByText("echo hi")).toBeInTheDocument();
  });

  it("主控端自己在跑的指令（觀看端沒發起、也沒收過 B）不會讓後續正常追蹤的指令跟著壞掉", async () => {
    // 實機抓到的原始 bug 是「即時窗格卡在最小高度看不到內容」——那個
    // 保底機制（onUntrackedCommandBoundary）已經隨著整個 liveRows 架構
    // 一起拆除（見設計文件 2026-09-16-live-block-rendering-design.md）：
    // 沒有 B 就還原不出指令文字，這種完全沒有座標線索的片段現在確實
    // 無法變成卡片，跟本機分頁（TerminalView.tsx）共用同一套邏輯、同一個
    // 限制。這裡改驗證更重要的事：這種「連線當下主控端已經在跑東西」的
        // 情況不會讓 hook 卡死或後續指令追蹤跟著壞掉——下一輪正常的 B/C/D
        // 週期仍然能正確建立卡片。
    render(<RemoteTerminalView tabId="t1" connId="c12b" sas="1213" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c12b"]).toBeDefined());
    handlers["granted:c12b"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    // OSC 133 C，且沒有任何本機追蹤區塊、也沒收過 B（還原不出指令文字）
    // ——正是主控端自己在跑指令的情況。這裡不該拋出例外或讓 hook 卡死。
    await waitFor(() => expect(capturedOscHandler).toBeTruthy());
    act(() => {
      capturedOscHandler!("C");
    });
    act(() => {
      capturedOscHandler!("D;0");
    });
    expect(document.querySelectorAll(".aiterm-block-card").length).toBe(0);

    // 接下來一個由觀看端自己發起、正常經過 submitCommand 追蹤的指令，
    // 應該完全不受剛剛那段無法還原的片段影響，照常變成卡片。
    const textarea = await screen.findByPlaceholderText(/輸入指令|Type a command/i);
    await waitFor(() => expect(textarea).not.toBeDisabled());
    await userEvent.type(textarea, "echo hi{Enter}");
    act(() => {
      capturedOscHandler!("D;0");
    });

    expect(await screen.findByText("echo hi")).toBeInTheDocument();
  });

  it("新卡片出現時自動捲動到最底部", async () => {
    const scrollToSpy = vi.spyOn(HTMLElement.prototype, "scrollTo").mockImplementation(() => {});
    try {
      render(<RemoteTerminalView tabId="t1" connId="c13" sas="1313" isActive onConnectClick={vi.fn()} />);
      await waitFor(() => expect(handlers["granted:c13"]).toBeDefined());
      handlers["granted:c13"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

      const textarea = await screen.findByPlaceholderText(/輸入指令|Type a command/i);
      await waitFor(() => expect(textarea).not.toBeDisabled());
      await userEvent.type(textarea, "echo hi{Enter}");

      // 只關心指令完成、卡片出現那一刻的呼叫，清掉掛載/送出指令過程中
      // 可能發生的其他呼叫。
      scrollToSpy.mockClear();

      await waitFor(() => expect(capturedOscHandler).toBeTruthy());
      act(() => {
        capturedOscHandler!("D;0");
      });

      await waitFor(() => expect(screen.getByText("echo hi")).toBeInTheDocument());
      // 捲動的 effect 依賴 visibleBlockCount，而那個計數要求卡片同時
      // 有 `status !== "running"` 和 `renderedLines`。指令文字先進 DOM、
      // renderedLines 稍後才設好時，這是兩次 render——機器夠快時兩者同
      // 一批發生，CI 負載高時會分開，於是同步檢查會落在 effect 還沒跑
      // 的那一幀。用 waitFor 讓它重試（條件本身沒放寬，仍要求真的捲了）。
      await waitFor(() => expect(scrollToSpy).toHaveBeenCalled());
    } finally {
      scrollToSpy.mockRestore();
    }
  });

  it("全螢幕程式（vim/htop 等）進入 alternate buffer 時，卡片列表與 WarpInput 隱藏、即時窗格撐滿；離開後恢復", async () => {
    // 跟這次重寫之前不同：一般模式下即時窗格不再用 overflow:clip 裁切
    // 固定高度的畫面——它改用 opacity:0 疊在卡片列表的可視區域上（見
    // RemoteTerminalView/index.tsx 的 JSX：非 alt-buffer 時 style 是
    // `{ position: "absolute", inset: 0, opacity: 0, pointerEvents: "none" }`，
    // 保持跟真的可見時一樣的尺寸，讓 xterm 的隱藏 textarea 維持可以被
    // focus()，也讓 cols/rows 的量測不會失真），畫面上看到的內容改由卡片
    // 列表負責。全螢幕程式使用中才會把它切換成真的可見、撐滿、不裁切。
    const { container } = render(<RemoteTerminalView tabId="t1" connId="c14" sas="1414" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c14"]).toBeDefined());
    handlers["granted:c14"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    const liveFrame = () => container.querySelector(".aiterm-remote-terminal__live-frame") as HTMLElement;

    // 一般模式：卡片容器與輸入框都在，即時窗格用 opacity:0 疊在同一個
    // 可視區域上，維持可以被 focus() 的真實尺寸。
    await waitFor(() => expect(screen.getByPlaceholderText(/輸入指令|Type a command/i)).toBeInTheDocument());
    expect(container.querySelector(".aiterm-block-list-empty")).toBeInTheDocument();
    expect(liveFrame().style.opacity).toBe("0");
    expect(liveFrame().style.pointerEvents).toBe("none");

    await waitFor(() => expect(capturedBufferChangeHandler).toBeTruthy());
    mockBufferActive.type = "alternate";
    act(() => {
      capturedBufferChangeHandler!();
    });

    await waitFor(() => {
      expect(liveFrame().style.overflow).toBe("visible");
    });
    // 剛好塞下 granted 給的 24 列（測試環境量不到真正的字元格尺寸，會
    // 落到 14*1.1 的 fallback：Math.round(24*14*1.1) = 370px）——不是無
    // 條件撐滿容器的 100%，容器比內容需要的空間大時不該留下空白。
    expect(liveFrame().style.height).toBe("370px");
    expect(liveFrame().style.opacity).toBe("");
    expect(container.querySelector(".aiterm-block-list-empty")).not.toBeInTheDocument();
    expect(screen.queryByPlaceholderText(/輸入指令|Type a command/i)).not.toBeInTheDocument();

    // 離開全螢幕程式後應該完全恢復原本行為。
    mockBufferActive.type = "normal";
    act(() => {
      capturedBufferChangeHandler!();
    });
    await waitFor(() => {
      expect(liveFrame().style.opacity).toBe("0");
    });
    expect(container.querySelector(".aiterm-block-list-empty")).toBeInTheDocument();
    expect(screen.getByPlaceholderText(/輸入指令|Type a command/i)).toBeInTheDocument();
  });

  it("偵測到 Kitty keyboard protocol push（沒有切 alternate screen buffer 的互動提示，例如 claude CLI 信任提示）時，卡片列表繼續顯示、WarpInput 隱藏；pop 後恢復", async () => {
    // 設計文件 docs/superpowers/specs/2026-09-16-interactive-prompt-live-expand-design.md：
    // 實測 `claude` CLI 的信任提示不會切 alternate screen buffer，純粹用
    // 游標定位在原地重繪。跟這次重寫之前不同：卡片列表現在**不會**因為
    // isRawKeyboardModeActive 而隱藏（見設計文件
    // 2026-09-16-live-block-rendering-design.md）——執行中指令的內容
    // （例如信任提示本身）現在就是透過持續更新的 renderedLines 畫在卡片
    // 列表裡，不是獨立的即時窗格，藏起來會連使用者需要看到、需要互動的
    // 內容一起藏掉。只有 WarpInput（獨立的指令輸入框）會讓開，把鍵盤
    // 焦點交給真正的 xterm 實例。
    render(<RemoteTerminalView tabId="t1" connId="c41" sas="4141" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c41"]).toBeDefined());
    handlers["granted:c41"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    await waitFor(() => expect(screen.getByPlaceholderText(/輸入指令|Type a command/i)).toBeInTheDocument());
    expect(document.querySelector(".aiterm-block-list-empty")).toBeInTheDocument();

    await waitFor(() => expect(capturedRawKbPushHandler).toBeTruthy());
    act(() => {
      capturedRawKbPushHandler!();
    });

    // 卡片列表繼續顯示；只有 WarpInput 讓開。
    expect(document.querySelector(".aiterm-block-list-empty")).toBeInTheDocument();
    expect(screen.queryByPlaceholderText(/輸入指令|Type a command/i)).not.toBeInTheDocument();

    expect(capturedRawKbPopHandler).toBeTruthy();
    act(() => {
      capturedRawKbPopHandler!();
    });

    await waitFor(() => {
      expect(screen.getByPlaceholderText(/輸入指令|Type a command/i)).toBeInTheDocument();
    });
    expect(document.querySelector(".aiterm-block-list-empty")).toBeInTheDocument();
  });

  it("Kitty raw keyboard mode 中，焦點跑掉時可以點卡片列表的空白處拿回焦點", async () => {
    // 原本只靠 isRawKeyboardModeActive 從 false 變 true 那一刻的 useEffect
    // 主動 focus() 一次——如果那之後焦點因為任何原因（例如使用者點了畫面
    // 上其他地方）跑掉，完全沒有辦法點回來，會卡死在互動提示上打不了字
    // （實機回報：claude CLI 的信任提示按上下鍵完全沒反應）。這裡驗證
    // scroll-area 的 onMouseDown 會把焦點還給 xterm。
    const { container } = render(<RemoteTerminalView tabId="t1" connId="c42" sas="4242" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c42"]).toBeDefined());
    handlers["granted:c42"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    await waitFor(() => expect(capturedRawKbPushHandler).toBeTruthy());
    act(() => {
      capturedRawKbPushHandler!();
    });

    focusMock.mockClear(); // 只看點擊之後才發生的呼叫，排除一開始那次自動 focus()。

    const scrollArea = container.querySelector(".aiterm-remote-terminal__scroll-area") as HTMLElement;
    fireEvent.mouseDown(scrollArea);

    expect(focusMock).toHaveBeenCalled();
  });

  it("非全螢幕程式、非 raw-keyboard-mode 時，點卡片列表空白處聚焦 WarpInput，不是隱形的終端機", async () => {
    // 實機抓到的 bug：這裡原本無條件 focus() 終端機本身——這是這次重寫
    // 之前的舊行為，那時候終端機是唯一看得到的輸入介面。現在非全螢幕/非
    // raw-keyboard-mode 時終端機是移到畫面外的隱藏實例，點空白處卻把
    // 焦點給了它，使用者接著打字會被吃掉、畫面上完全沒有任何回饋。
    const { container } = render(<RemoteTerminalView tabId="t1" connId="c43" sas="4343" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c43"]).toBeDefined());
    handlers["granted:c43"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    const textarea = await waitFor(() => {
      const el = container.querySelector(".warp-input-textarea") as HTMLTextAreaElement | null;
      expect(el).not.toBeNull();
      return el!;
    });
    focusMock.mockClear();

    const scrollArea = container.querySelector(".aiterm-remote-terminal__scroll-area") as HTMLElement;
    fireEvent.mouseDown(scrollArea);

    expect(focusMock).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(textarea);
  });

  it("連上還沒跑過任何指令時顯示快捷提示的空狀態；跑完第一個指令、卡片出現後就消失", async () => {
    const { container } = render(<RemoteTerminalView tabId="t1" connId="c44" sas="4444" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c44"]).toBeDefined());
    handlers["granted:c44"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);

    await waitFor(() => {
      expect(container.querySelector('[data-testid="block-list-empty"]')).toBeInTheDocument();
    });
    expect(container.querySelector(".aiterm-remote-terminal__blocks")).not.toBeInTheDocument();

    const textarea = await screen.findByPlaceholderText(/輸入指令|Type a command/i);
    await waitFor(() => expect(textarea).not.toBeDisabled());
    await userEvent.type(textarea, "echo hi{Enter}");

    await waitFor(() => expect(capturedOscHandler).toBeTruthy());
    act(() => {
      capturedOscHandler!("D;0");
    });

    await waitFor(() => {
      expect(container.querySelector(".aiterm-remote-terminal__blocks")).toBeInTheDocument();
    });
    expect(container.querySelector('[data-testid="block-list-empty"]')).not.toBeInTheDocument();
  });

  it("全螢幕程式即時窗格的高度跟著主控端實際列數變化，不是無條件撐滿容器", async () => {
    // 實機回報的問題：容器（觀看端視窗）可能比內容（主控端的實際列數）
    // 需要的空間大，撐滿容器的話畫面下方會留一大片沒用到的空白。這裡
    // 用兩種不同列數分別驗證算出來的高度確實跟著列數走、成比例，而不是
    // 兩者都得到同一個「反正就是撐滿」的值——這樣才能真的證明高度是從
    // 主控端給的列數算出來的，不是巧合對到某個固定數字。
    const { container } = render(<RemoteTerminalView tabId="t1" connId="c16" sas="1616" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:c16"]).toBeDefined());
    handlers["granted:c16"]({ mode: "control", cols: 80, rows: 10, hostOs: "linux" } as never);

    const liveFrame = () => container.querySelector(".aiterm-remote-terminal__live-frame") as HTMLElement;

    await waitFor(() => expect(capturedBufferChangeHandler).toBeTruthy());
    mockBufferActive.type = "alternate";
    act(() => {
      capturedBufferChangeHandler!();
    });

    // Math.round(10*14*1.1) = 154px。
    await waitFor(() => expect(liveFrame().style.height).toBe("154px"));

    // 主控端的終端機變大（例如視窗拉高）——即時窗格的高度應該跟著長大，
    // 不是維持原本那個值或直接跳去某個「撐滿」的固定值。
    act(() => {
      handlers["granted:c16"]({ mode: "", cols: 80, rows: 40 } as never);
    });

    // Math.round(40*14*1.1) = 616px。
    await waitFor(() => expect(liveFrame().style.height).toBe("616px"));
  });

  it("連線資訊文字的「AITerm」開頭套用漸層品牌樣式", async () => {
    render(<RemoteTerminalView tabId="t1" connId="c21" sas="2121" isActive hostLabel="10.10.41.1:50281" onConnectClick={vi.fn()} />);

    const brand = await screen.findByText("✨ AITerm");
    expect(brand).toHaveStyle({
      background: "var(--accent-gradient)",
    });
    // jsdom 的 getComputedStyle 會把 WebkitTextFillColor 的 "transparent"
    // 正規化成 "rgba(0, 0, 0, 0)"，但 toHaveStyle() 拿去比對的「期望值」是
    // 從未正規化的 div.style getter 讀出來的字面 "transparent"——兩邊
    // 永遠對不上，跟這裡的實作對不對無關（純 jsdom/jest-dom 已知落差）。
    // 改讀未經計算的 inline style，直接驗證這個屬性確實被設成 "transparent"。
    expect(brand.style.webkitTextFillColor).toBe("transparent");
  });

  it("點「連線」按鈕呼叫 onConnectClick", async () => {
    const onConnectClick = vi.fn();
    render(
      <RemoteTerminalView
        tabId="t1"
        connId="c22"
        sas="2222"
        isActive
        hostLabel="10.10.41.1:50281"
        onConnectClick={onConnectClick}
      />,
    );

    const connectBtn = await screen.findByTitle(/^連線$|^Connect$/);
    await userEvent.click(connectBtn);

    expect(onConnectClick).toHaveBeenCalledTimes(1);
  });

  describe("disconnect timing (StrictMode dev-mode trap)", () => {
    // 實機測試抓到的 bug：連線是在這個元件掛載**之前**建立的（見
    // `shareViewerConnect` 的說明），所以 StrictMode 在 dev 模式下模擬
    // 「掛載→卸載→重新掛載」時，模擬卸載觸發的 `shareViewerDisconnect`
    // 沒有對應的「重新連線」可以復原——後端把連線刪掉後，`connId` 不變
    // 就不會重連，之後打字全部送進一條死連線，控制模式看起來像唯讀。
    afterEach(() => {
      vi.useRealTimers();
    });

    it("does not disconnect when StrictMode's simulated unmount is followed by an immediate remount", () => {
      vi.useFakeTimers();
      render(
        <React.StrictMode>
          <RemoteTerminalView tabId="t1" connId="c6" sas="5555" isActive onConnectClick={vi.fn()} />
        </React.StrictMode>,
      );

      // StrictMode 的模擬卸載已經在 render() 完成時跑過一輪；真正斷線的
      // setTimeout 還沒被清空的話，代表重新掛載沒有把它取消掉。
      vi.runAllTimers();

      expect(disconnectMock).not.toHaveBeenCalled();
    });

    it("disconnects for real when the component actually unmounts with no remount", () => {
      vi.useFakeTimers();
      const { unmount } = render(
        <RemoteTerminalView tabId="t1" connId="c7" sas="6666" isActive onConnectClick={vi.fn()} />,
      );

      unmount();
      vi.runAllTimers();

      expect(disconnectMock).toHaveBeenCalledWith("c7");
    });
  });
});

// 純函式，不需要 render 元件——間接透過 RemoteTerminalView 的測試只走到
// <60s 的分支（0s/3s/5s），分鐘跟小時這兩段完全沒被蓋到，這裡直接測。
describe("formatElapsed", () => {
  it("秒數欄位補零到兩位，60s 進位到 1m 後個位數秒數不再讓字串長度突然變化", () => {
    expect(formatElapsed(59_000)).toBe("59s");
    expect(formatElapsed(60_000)).toBe("1m00s");
  });

  it("小時進位前後（59m59s → 1h00m）與非整點小時（1h01m）都正確", () => {
    expect(formatElapsed(3_599_000)).toBe("59m59s");
    expect(formatElapsed(3_600_000)).toBe("1h00m");
    expect(formatElapsed(3_665_000)).toBe("1h01m");
  });
});

// 匯出的純函式，直接單元測試——元件間接只走「term 存在、有內容」一條路，
// null term、全空 buffer、maxChars 截斷這幾條沒被蓋到。
describe("readRecentOutput", () => {
  function stubTerm(lines: string[], baseY = 0, cursorY = lines.length - 1) {
    return {
      buffer: {
        active: {
          baseY,
          cursorY,
          getLine: (i: number) =>
            lines[i] === undefined ? undefined : { translateToString: () => lines[i] },
        },
      },
    } as unknown as Parameters<typeof readRecentOutput>[0];
  }

  it("回傳游標往回的幾行，維持由上到下的順序", () => {
    expect(readRecentOutput(stubTerm(["a", "b", "c"]))).toBe("a\nb\nc");
  });

  it("超過 maxChars 就從最底下往回截，只留末段", () => {
    // 每行 "lineN" 共 6 個字元（含隱含換行）；maxChars=12 只容得下最後兩行。
    expect(
      readRecentOutput(stubTerm(["line0", "line1", "line2", "line3"]), 12),
    ).toBe("line2\nline3");
  });

  it("term 為 null 回 null", () => {
    expect(readRecentOutput(null)).toBeNull();
  });

  it("整個 buffer 都是空字串回 null", () => {
    expect(readRecentOutput(stubTerm(["", "", ""]))).toBeNull();
  });
});

describe("RemoteTerminalView：行內歷史建議的接受鍵", () => {
  const HISTORY_KEY = "aiterm-command-history";

  async function connectAndGetInput(connId: string) {
    render(<RemoteTerminalView tabId="t1" connId={connId} sas="1111" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers[`granted:${connId}`]).toBeDefined());
    act(() => {
      handlers[`granted:${connId}`]({ mode: "control", cols: 80, rows: 24, hostOs: "linux" } as never);
    });
    const textarea = (await screen.findByPlaceholderText(/輸入指令|Type a command/i)) as HTMLTextAreaElement;
    await waitFor(() => expect(textarea).not.toBeDisabled());
    return textarea;
  }
  const ghost = () => document.querySelector(".warp-input-ghost-suggestion");

  it("設定 right：→ 補上歷史建議，Tab 不攔", async () => {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(["echo hello-world"]));
    vi.mocked(getConfig).mockResolvedValueOnce(
      { execution_mode: "graded", max_agent_steps: 5, suggestion_accept_key: "right" } as never,
    );
    try {
      const ta = await connectAndGetInput("c-sug1");
      fireEvent.change(ta, { target: { value: "echo he" } });
      await waitFor(() => expect(ghost()?.textContent).toBe("llo-world"));
      expect(fireEvent.keyDown(ta, { key: "Tab" })).toBe(true);
      expect(fireEvent.keyDown(ta, { key: "ArrowRight" })).toBe(false);
      expect(ta.value).toBe("echo hello-world");
    } finally {
      localStorage.removeItem(HISTORY_KEY);
    }
  });

  it("設定 off：沒有灰字", async () => {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(["echo hello-world"]));
    vi.mocked(getConfig).mockResolvedValueOnce(
      { execution_mode: "graded", max_agent_steps: 5, suggestion_accept_key: "off" } as never,
    );
    try {
      const ta = await connectAndGetInput("c-sug2");
      fireEvent.change(ta, { target: { value: "echo he" } });
      await new Promise((r) => setTimeout(r, 20));
      expect(ghost()).toBeNull();
    } finally {
      localStorage.removeItem(HISTORY_KEY);
    }
  });
});

describe("RemoteTerminalView — 傳檔案", () => {
  async function live(over: Record<string, unknown> = {}, isActive = true) {
    const view = render(
      <RemoteTerminalView tabId="t1" connId="u1" sas="1" isActive={isActive} onConnectClick={vi.fn()} />,
    );
    await waitFor(() => expect(handlers["granted:u1"]).toBeDefined());
    act(() => {
      handlers["granted:u1"]({
        mode: "control", cols: 80, rows: 24, hostOs: "linux", uploadMaxBytes: 1024 * 1024, ...over,
      } as never);
    });
    return view;
  }
  function paste(target: EventTarget, files: File[]) {
    const e = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(e, "clipboardData", { value: { files } });
    act(() => { target.dispatchEvent(e); });
    return e;
  }
  const png = () => new File(["ABC"], "shot.png", { type: "image/png" });
  const box = () => screen.getByRole("textbox") as HTMLTextAreaElement;

  it("貼上圖片會傳給對方，並把遠端路徑插進輸入框", async () => {
    await live();
    expect(paste(box(), [png()]).defaultPrevented).toBe(true);
    await waitFor(() => expect(box().value).toBe("/tmp/r/shot.png "));
    expect(uploadDataMock).toHaveBeenCalledWith("u1", "shot.png", "QUJD");
    expect(sendMock).not.toHaveBeenCalled();
  });

  it("貼文字完全不介入", async () => {
    await live();
    expect(paste(box(), []).defaultPrevented).toBe(false);
    expect(uploadDataMock).not.toHaveBeenCalled();
  });

  it("全螢幕程式裡把路徑當成貼上內容送出", async () => {
    await live();
    act(() => {
      mockBufferActive.type = "alternate";
      capturedBufferChangeHandler!();
    });
    paste(document.body, [png()]);
    await waitFor(() =>
      expect(sendMock).toHaveBeenCalledWith("u1", "\x1b[200~/tmp/r/shot.png\x1b[201~"),
    );
  });

  it("多個檔案依序傳，合併成一次插入；路徑含空白時加引號", async () => {
    uploadDataMock.mockResolvedValueOnce("/tmp/r/a.png").mockResolvedValueOnce("C:\\Users\\A B\\b.png");
    await live();
    paste(box(), [png(), png()]);
    await waitFor(() => expect(box().value).toBe('/tmp/r/a.png "C:\\Users\\A B\\b.png" '));
  });

  it.each([
    ["唯讀", { mode: "read_only" }, (): string => t.remote_upload_err_read_only],
    ["對方是舊版", { uploadMaxBytes: null }, (): string => t.remote_upload_err_unsupported],
    ["檔案太大", { uploadMaxBytes: 2 }, (): string => t.remote_upload_err_too_large.replace("{mb}", "0")],
  ])("%s 時顯示原因且不送出", async (_name, over, message) => {
    await live(over);
    paste(document.body, [png()]);
    expect(await screen.findByText(message())).toBeInTheDocument();
    expect(uploadDataMock).not.toHaveBeenCalled();
  });

  it("傳完時已失去控制權就不插入路徑", async () => {
    let finish!: (p: string) => void;
    uploadDataMock.mockReturnValue(new Promise<string>((r) => { finish = r; }));
    await live();
    paste(box(), [png()]);
    await waitFor(() => expect(uploadDataMock).toHaveBeenCalled());
    act(() => handlers["control:u1"]("read_only" as never));
    await act(async () => finish("/tmp/r/shot.png"));
    expect(await screen.findByText(t.remote_upload_err_control_lost)).toBeInTheDocument();
    expect(box().value).toBe("");
  });

  it("顯示進度", async () => {
    uploadDataMock.mockReturnValue(new Promise(() => {}));
    await live();
    paste(box(), [png()]);
    await waitFor(() => expect(uploadDataMock).toHaveBeenCalled());
    act(() => handlers["upload:u1"]({ name: "shot.png", sent: 1, total: 4 } as never));
    expect(screen.getByText("正在傳送 shot.png（25%）")).toBeInTheDocument();
  });

  it("拖放只在作用中、而且落在這個分頁裡時處理", async () => {
    const { container, rerender } = await live();
    const root = container.querySelector(".aiterm-remote-terminal") as HTMLElement;
    root.getBoundingClientRect = () => ({ left: 100, top: 0, right: 200, bottom: 100 }) as DOMRect;
    act(() => dropHandler!({ paths: ["/me/x.txt"], position: { x: 10, y: 10 } }));
    expect(uploadPathMock).not.toHaveBeenCalled();
    act(() => dropHandler!({ paths: ["/me/x.txt"], position: { x: 150, y: 10 } }));
    await waitFor(() => expect(box().value).toBe("/tmp/r/dropped.txt "));
    expect(uploadPathMock).toHaveBeenCalledWith("u1", "/me/x.txt", 1024 * 1024);

    uploadPathMock.mockClear();
    rerender(<RemoteTerminalView tabId="t1" connId="u1" sas="1" isActive={false} onConnectClick={vi.fn()} />);
    act(() => dropHandler?.({ paths: ["/me/x.txt"], position: { x: 150, y: 10 } }));
    expect(uploadPathMock).not.toHaveBeenCalled();
  });
});

describe("RemoteTerminalView — 提問紀錄", () => {
  async function open(over: Record<string, unknown>) {
    vi.mocked(invoke).mockClear();
    render(<RemoteTerminalView tabId="t1" connId="h1" sas="1" isActive onConnectClick={vi.fn()} />);
    await waitFor(() => expect(handlers["granted:h1"]).toBeDefined());
    act(() => {
      handlers["granted:h1"]({ mode: "control", cols: 80, rows: 24, hostOs: "linux", claudeHistory: true, ...over } as never);
    });
    fireEvent.click(screen.getByRole("button", { name: t.prompt_history_btn_label }));
  }
  const asked = () => vi.mocked(invoke).mock.calls.filter(([c]) => String(c).startsWith("share_viewer_history"));

  it.each([
    ["唯讀", { mode: "read_only" }, (): string => t.prompt_history_need_control],
    ["對方是舊版", { claudeHistory: undefined }, (): string => t.prompt_history_unsupported],
  ])("%s 時說明原因，而且不發請求", async (_n, over, message) => {
    await open(over);
    expect(screen.getByText(message())).toBeInTheDocument();
    expect(asked()).toHaveLength(0);
  });

  it("列出對方的問題，填回時只放進輸入框、不送出", async () => {
    vi.mocked(invoke).mockImplementation(((cmd: string) => {
      if (cmd === "share_viewer_history_list") {
        return Promise.resolve({ log: "a", revision: "1", unchanged: false, truncated: false, questions: [{ id: "q", text: "遠端的問題", time: null }] });
      }
      if (cmd === "share_viewer_history_turn") {
        return Promise.resolve({ id: "q", question: "遠端的問題", time: null, blocks: [], truncated: false });
      }
      return new Promise(() => {});
    }) as never);
    try {
      await open({});
      fireEvent.click(await screen.findByText("遠端的問題"));
      sendMock.mockClear();
      fireEvent.click(await screen.findByRole("button", { name: t.prompt_history_fill }));
      expect(screen.getByDisplayValue("遠端的問題")).toBeInTheDocument();
      expect(sendMock).not.toHaveBeenCalled();
      expect(asked()[1]).toEqual(["share_viewer_history_turn", { connId: "h1", log: "a", question: "q" }]);
    } finally {
      vi.mocked(invoke).mockImplementation(() => new Promise(() => {}));
    }
  });

  it("Claude Code 執行中時用貼上的方式送進去，不含 Enter", async () => {
    vi.mocked(invoke).mockImplementation(((cmd: string) => {
      if (cmd === "share_viewer_history_list") {
        return Promise.resolve({ log: "a", revision: "1", unchanged: false, truncated: false, questions: [{ id: "q", text: "遠端的問題", time: null }] });
      }
      if (cmd === "share_viewer_history_turn") {
        return Promise.resolve({ id: "q", question: "遠端的問題", time: null, blocks: [], truncated: false });
      }
      return new Promise(() => {});
    }) as never);
    try {
      await open({});
      act(() => { capturedRawKbPushHandler!(); });
      fireEvent.click(await screen.findByText("遠端的問題"));
      sendMock.mockClear();
      fireEvent.click(await screen.findByRole("button", { name: t.prompt_history_fill }));
      expect(sendMock).toHaveBeenCalledTimes(1);
      const sent = sendMock.mock.calls[0][1];
      const text = typeof sent === "string" ? sent : new TextDecoder().decode(sent);
      expect(text).toBe("\x1b[200~遠端的問題\x1b[201~");
    } finally {
      vi.mocked(invoke).mockImplementation(() => new Promise(() => {}));
    }
  });
});
