import { beforeEach, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import type { ShareFitAddon } from "../lib/shareFit";

const ipc = vi.hoisted(() => ({
  current: vi.fn(),
  cb: null as null | ((v: { sessionId: string; size: [number, number] | null }) => void),
}));
vi.mock("../ipc/permanentShare", () => ({
  permanentShareViewerSize: ipc.current,
  onShareViewerSize: (cb: typeof ipc.cb) => {
    ipc.cb = cb;
    return Promise.resolve(() => {});
  },
}));
import { useViewerSize } from "./useViewerSize";

const setViewerSize = vi.fn();
const ref = { current: { setViewerSize } as unknown as ShareFitAddon };
beforeEach(() => { setViewerSize.mockReset(); });

it("follows only its own session and picks up a size decided before it listened", async () => {
  ipc.current.mockResolvedValue([120, 40]);
  await act(async () => { renderHook(() => useViewerSize("p1", ref)); });
  expect(setViewerSize).toHaveBeenLastCalledWith({ cols: 120, rows: 40 });
  ipc.cb!({ sessionId: "p2", size: [50, 10] });
  expect(setViewerSize).toHaveBeenCalledTimes(1);
  ipc.cb!({ sessionId: "p1", size: null });
  expect(setViewerSize).toHaveBeenLastCalledWith(null);
});

it("does not let the late lookup overwrite a newer event", async () => {
  let answer: (v: [number, number]) => void = () => {};
  ipc.current.mockReturnValue(new Promise((r) => { answer = r; }));
  await act(async () => { renderHook(() => useViewerSize("p1", ref)); });
  ipc.cb!({ sessionId: "p1", size: null });
  await act(async () => answer([120, 40]));
  expect(setViewerSize.mock.calls).toEqual([[null]]);
});
