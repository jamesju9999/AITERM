import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import type { AutoSetupView } from "../../ipc/autosetup";
import { translations } from "../../lib/i18n";

const h = vi.hoisted(() => ({ cb: (_: unknown) => {}, send: vi.fn() }));
vi.mock("../../ipc/autosetup", () => ({ onAutoSetupState: (cb: (v: unknown) => void) => { h.cb = cb; return Promise.resolve(() => {}); } }));
vi.mock("@tauri-apps/plugin-notification", () => ({ sendNotification: h.send }));
vi.mock("../../lib/notifyPermission", () => ({ ensureNotificationPermission: () => Promise.resolve(true) }));
import { useAutoSetupAlerts } from "./useAutoSetupAlerts";

const t = translations["zh-TW"];
const v = (over: Partial<AutoSetupView>): AutoSetupView => ({ platform: "teams", target: "b", status: "running", steps: [], activity: "", pause: null, facts: {}, notes: [], error: null, ...over });
const paused = v({ status: "paused", pause: { kind: "human", message: "請同意條款" } });

describe("useAutoSetupAlerts", () => {
  beforeEach(() => {
    h.send.mockClear();
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    renderHook(() => useAutoSetupAlerts(), { wrapper: LocaleProvider });
  });

  it("notifies once per pause, again for the next pause, and when it is done", async () => {
    h.cb(paused);
    h.cb({ ...paused });
    await waitFor(() => expect(h.send).toHaveBeenCalledTimes(1));
    expect(h.send.mock.calls[0][0].body).toContain("請同意條款");
    h.cb(v({}));
    h.cb(paused);
    await waitFor(() => expect(h.send).toHaveBeenCalledTimes(2));
    h.cb(v({ status: "done", steps: [{ id: "x", title: "x", state: "needs_admin", note: "" }] }));
    await waitFor(() => expect(h.send.mock.calls[2]?.[0].body).toBe(t.autosetup_notify_partly.replace("{platform}", "Teams")));
  });

  it("stays quiet when the user paused it themselves or is already looking at AITerm", async () => {
    h.cb(v({ status: "paused", pause: { kind: "take_over", message: "你正在操作" } }));
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    h.cb(paused);
    await new Promise((r) => setTimeout(r, 20));
    expect(h.send).not.toHaveBeenCalled();
  });
});
