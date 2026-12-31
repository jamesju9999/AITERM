import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  needed: vi.fn(),
  done: vi.fn(),
  status: vi.fn(),
  apply: vi.fn(),
  updated: null as null | (() => void),
}));
vi.mock("../../ipc/agentLogin", () => ({ agentsLoginNeeded: ipc.needed, agentsLoginDone: ipc.done }));
vi.mock("../../ipc/intake", () => ({ intakeServerRunnerStatus: ipc.status, intakeServerRunnerApply: ipc.apply }));
vi.mock("../../ipc/tasks", () => ({
  onTasksUpdated: (cb: () => void) => {
    ipc.updated = cb;
    return Promise.resolve(() => {});
  },
}));
vi.mock("../../contexts/LocaleContext", async () => {
  const { translations } = await import("../../lib/i18n");
  return { useLocale: () => ({ t: translations["zh-TW"] }) };
});

import { LoginBanner } from "./LoginBanner";
import { cardWaitsForLogin, useLoginNeeded } from "./useLoginNeeded";

const onError = vi.fn();
function Host({ projectId }: { projectId: string }) {
  const { login, reload } = useLoginNeeded(projectId);
  return <LoginBanner login={login} onDone={() => void reload()} onError={onError} />;
}
const settings = { claude_path: "claude", max_concurrent: 2, timeout_secs: 600, max_turns: 50 };

beforeEach(() => {
  vi.clearAllMocks();
  ipc.needed.mockResolvedValue([]);
  ipc.done.mockResolvedValue(undefined);
});

describe("LoginBanner", () => {
  it("appears when a tool needs a login, opens it in a terminal, and goes away once confirmed", async () => {
    render(<Host projectId="p1" />);
    await waitFor(() => expect(ipc.needed).toHaveBeenCalled());
    expect(screen.queryByTestId("ac-login")).toBeNull();
    ipc.needed.mockResolvedValue([{ cli: "claude", command: "claude /login" }]);
    act(() => ipc.updated!());
    expect(await screen.findByText(/Claude Code 需要登入/)).toBeInTheDocument();
    expect(ipc.status).not.toHaveBeenCalled();

    const user = userEvent.setup();
    const opened = vi.fn();
    window.addEventListener("aiterm:open-terminal", opened);
    await user.click(screen.getByRole("button", { name: "開啟登入" }));
    window.removeEventListener("aiterm:open-terminal", opened);
    expect(opened.mock.calls[0][0].detail).toEqual({ command: "claude /login" });

    ipc.needed.mockResolvedValue([]);
    await user.click(screen.getByRole("button", { name: "已登入，繼續" }));
    expect(ipc.done).toHaveBeenCalledWith("claude");
    await waitFor(() => expect(screen.queryByTestId("ac-login")).toBeNull());
  });

  it("asks the server about a shared project and rechecks with the settings it already has", async () => {
    ipc.status.mockResolvedValue({ settings, running: 0, availability: { checked: true, available: false, login_needed: true } });
    ipc.apply.mockRejectedValue("需要管理員");
    render(<Host projectId="remote:s1" />);
    expect(await screen.findByText(/server 上的 Claude Code 需要登入/)).toBeInTheDocument();
    expect(ipc.needed).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "開啟登入" })).toBeNull();
    await userEvent.setup().click(screen.getByRole("button", { name: "重新檢查" }));
    expect(ipc.apply).toHaveBeenCalledWith("claude", 2, 600, 50);
    await waitFor(() => expect(onError).toHaveBeenCalledWith("需要管理員"));
    expect(screen.getByTestId("ac-login")).toBeInTheDocument();
  });

  it("stays quiet with an older server that does not report logins", async () => {
    ipc.status.mockResolvedValue({ settings, running: 0, availability: { checked: true, available: false } });
    render(<Host projectId="remote:s1" />);
    await waitFor(() => expect(ipc.status).toHaveBeenCalled());
    await act(async () => {});
    expect(screen.queryByTestId("ac-login")).toBeNull();
  });

  it("marks only queued cards of the tool that is waiting", () => {
    const login = { local: [{ cli: "claude" as const, command: "" }], server: null };
    const card = { status: "queued", interactive: false, use_bridge: false, agent_id: "a", cli: null };
    expect(cardWaitsForLogin(login, card, "claude")).toBe(true);
    expect(cardWaitsForLogin(login, card, "codex")).toBe(false);
    expect(cardWaitsForLogin(login, { ...card, use_bridge: true }, "claude")).toBe(false);
    expect(cardWaitsForLogin(login, { ...card, status: "running" }, "claude")).toBe(false);
    expect(cardWaitsForLogin(login, { ...card, agent_id: null, cli: "codex" })).toBe(false);
    expect(cardWaitsForLogin({ local: [], server: settings }, card, "codex")).toBe(true);
  });
});
