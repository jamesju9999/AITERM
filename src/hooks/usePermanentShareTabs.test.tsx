import { StrictMode, useEffect, useRef, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, waitFor } from "@testing-library/react";
import type { Tab } from "../components/TabBar";
import { translations } from "../lib/i18n";

const ipc = vi.hoisted(() => ({
  bind: vi.fn(),
  take: vi.fn(),
  notify: vi.fn(),
  opened: new Set<() => void>(),
  joined: null as null | ((v: { name: string; displayName: string }) => void),
}));
vi.mock("../ipc/permanentShare", () => ({
  permanentShareBind: ipc.bind,
  permanentShareTakeOpens: ipc.take,
  onShareOpenTerminal: (cb: () => void) => {
    ipc.opened.add(cb);
    return Promise.resolve(() => { ipc.opened.delete(cb); });
  },
  onKeyViewerJoined: (cb: typeof ipc.joined) => {
    ipc.joined = cb;
    return Promise.resolve(() => {});
  },
}));
vi.mock("@tauri-apps/plugin-notification", () => ({ sendNotification: ipc.notify }));
vi.mock("../lib/notifyPermission", () => ({ ensureNotificationPermission: () => Promise.resolve(true) }));

import { usePermanentShareTabs } from "./usePermanentShareTabs";

let tabs: Tab[] = [];
let active = "";
let update: (f: (prev: Tab[]) => Tab[]) => void;
function Host({ initial, activeId }: { initial: Tab[]; activeId: string }) {
  const [list, setTabs] = useState(initial);
  const tabsRef = useRef(list);
  const activeIdRef = useRef(activeId);
  const [select] = useState(() => (id: string) => { active = id; });
  useEffect(() => { tabsRef.current = list; tabs = list; update = setTabs; }, [list]);
  usePermanentShareTabs({ tabs: list, tabsRef, activeIdRef, setTabs, selectTab: select, t: translations["zh-TW"] });
  return null;
}
const show = (initial: Tab[], activeId = "x") => {
  active = activeId;
  render(<StrictMode><Host initial={initial} activeId={activeId} /></StrictMode>);
};
const tab = (over: Partial<Tab>): Tab => ({ id: "x", title: "終端機", type: "terminal", ...over });

let queue: Array<{ tabKey: string; name: string }>;
beforeEach(() => {
  vi.clearAllMocks();
  ipc.opened.clear();
  queue = [];
  ipc.bind.mockResolvedValue(undefined);
  ipc.take.mockImplementation(() => Promise.resolve(queue.splice(0)));
});
const nudge = async () => { await act(async () => { for (const cb of [...ipc.opened]) cb(); }); };

describe("usePermanentShareTabs", () => {
  it("reports the terminal behind a shared tab, again when it changes", async () => {
    show([tab({ shareKey: "k", ptySessionId: "p1" }), tab({ id: "y", ptySessionId: "p9" })]);
    expect(ipc.bind.mock.calls).toEqual([["k", "p1"]]);
    act(() => update((prev) => prev.map((t) => (t.id === "x" ? { ...t, title: "改名" } : t))));
    expect(ipc.bind).toHaveBeenCalledTimes(1);
    act(() => update((prev) => prev.map((t) => (t.id === "x" ? { ...t, ptySessionId: "p2" } : t))));
    expect(ipc.bind).toHaveBeenLastCalledWith("k", "p2");
  });

  it("opens one terminal per request without taking over the screen", async () => {
    show([tab({})]);
    await nudge();
    queue = [{ tabKey: "new:a", name: "小陳" }];
    await nudge();
    expect(tabs.map((t) => [t.title, t.shareKey])).toEqual([["終端機", undefined], ["小陳", "new:a"]]);
    expect(active).toBe("x");
  });

  it("picks up a request that arrived before it was listening", async () => {
    queue = [{ tabKey: "new:a", name: "小陳" }];
    show([tab({})]);
    await waitFor(() => expect(tabs).toHaveLength(2));
  });

  it("waits for a restored tab that is still starting, and replaces one whose shell ended", async () => {
    show([tab({ shareKey: "new:a" })]);
    queue = [{ tabKey: "new:a", name: "小陳" }];
    await nudge();
    expect(tabs.map((t) => t.id)).toEqual(["x"]);
    act(() => update((prev) => prev.map((t) => ({ ...t, ptySessionId: "dead" }))));
    queue = [{ tabKey: "new:a", name: "小陳" }];
    await nudge();
    expect(tabs).toHaveLength(1);
    expect(tabs[0].id).not.toBe("x");
    expect(tabs[0].ptySessionId).toBeUndefined();
    expect(active).toBe(tabs[0].id);
  });

  it("replaces a tab whose terminal never started", async () => {
    show([tab({ shareKey: "new:a" })]);
    const now = vi.spyOn(Date, "now").mockReturnValue(1000);
    queue = [{ tabKey: "new:a", name: "小陳" }];
    await nudge();
    expect(tabs[0].id).toBe("x");
    now.mockReturnValue(9000);
    queue = [{ tabKey: "new:a", name: "小陳" }];
    await nudge();
    now.mockRestore();
    expect(tabs.map((t) => t.id === "x")).toEqual([false]);
  });

  it("notifies who connected to what", async () => {
    show([]);
    await act(async () => ipc.joined!({ name: "小陳", displayName: "Alice $&" }));
    await waitFor(() => expect(ipc.notify).toHaveBeenCalledWith({ title: "有人連到「小陳」", body: "Alice $& 已連線到你的終端機" }));
  });
});
