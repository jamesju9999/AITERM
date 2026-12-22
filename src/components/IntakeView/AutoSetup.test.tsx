import { render, screen, fireEvent, waitFor, act } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { AutoSetupView } from "../../ipc/autosetup";

const handler = vi.hoisted(() => ({ cb: null as null | ((v: unknown) => void) }));
vi.mock("../../ipc/autosetup", () => ({
  autosetupStatus: vi.fn(() => Promise.resolve({ view: null, has_progress: false })),
  onAutoSetupState: vi.fn((cb: (v: unknown) => void) => {
    handler.cb = cb;
    return Promise.resolve(() => {});
  }),
  autosetupStart: vi.fn(),
  autosetupResume: vi.fn(() => Promise.resolve()),
  autosetupTakeOver: vi.fn(() => Promise.resolve()),
  autosetupHandBack: vi.fn(() => Promise.resolve()),
  autosetupCancel: vi.fn(() => Promise.resolve()),
  autosetupClearBrowser: vi.fn(() => Promise.resolve()),
}));

import * as ipc from "../../ipc/autosetup";
import { AutoSetup } from "./AutoSetup";

const t = translations["zh-TW"];

function view(over: Partial<AutoSetupView> = {}): AutoSetupView {
  return {
    platform: "line",
    target: "acme",
    status: "running",
    steps: [
      { id: "open_manager", title: "開啟 LINE 官方帳號後台", state: "done", note: "" },
      { id: "enable_api", title: "啟用 Messaging API", state: "running", note: "" },
    ],
    activity: "AI 正在處理：啟用 Messaging API",
    pause: null,
    facts: {},
    notes: [],
    error: null,
    ...over,
  };
}

function wrap(el: React.ReactElement) {
  return render(<LocaleProvider>{el}</LocaleProvider>);
}

beforeEach(() => {
  vi.clearAllMocks();
  handler.cb = null;
  localStorage.clear();
  vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: null, has_progress: false });
});

describe("AutoSetup", () => {
  it("needs an https public URL before LINE setup can start, and sends the chosen account", async () => {
    vi.mocked(ipc.autosetupStart).mockResolvedValue(view());
    wrap(<AutoSetup platform="line" target="acme" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
    const start = screen.getByRole("button", { name: t.autosetup_start });
    expect(screen.getByText(t.autosetup_public_url_need)).toBeTruthy();
    fireEvent.change(screen.getByLabelText(t.autosetup_line_account), { target: { value: "客服中心" } });
    fireEvent.change(screen.getByLabelText(t.autosetup_line_provider), { target: { value: " AITERM-TEST " } });
    fireEvent.change(screen.getByLabelText(t.autosetup_public_url), { target: { value: "http://bot.example.com" } });
    expect(start.matches(":disabled")).toBe(true);
    fireEvent.change(screen.getByLabelText(t.autosetup_public_url), { target: { value: "https://bot.example.com" } });
    expect(start.matches(":disabled")).toBe(false);
    fireEvent.click(start);
    await waitFor(() =>
      expect(ipc.autosetupStart).toHaveBeenCalledWith({
        platform: "line",
        resume: false,
        line: { public_url: "https://bot.example.com", channel: "acme", provider: "AITERM-TEST", mode: { kind: "existing", account: "客服中心" } },
      }),
    );
    expect(await screen.findByText("AI 正在處理：啟用 Messaging API")).toBeTruthy();
  });

  it("a new LINE account sends its name and category", async () => {
    vi.mocked(ipc.autosetupStart).mockResolvedValue(view());
    wrap(<AutoSetup platform="line" target="default" defaultPublicUrl="https://bot.example.com" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
    fireEvent.click(screen.getByLabelText(new RegExp(t.autosetup_line_new)));
    fireEvent.change(screen.getByLabelText(t.autosetup_line_new_name), { target: { value: "新客服" } });
    fireEvent.change(screen.getByLabelText(t.autosetup_line_category), { target: { value: "資訊服務" } });
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
    await waitFor(() => expect(vi.mocked(ipc.autosetupStart).mock.calls[0][0].line?.mode).toEqual({ kind: "new", name: "新客服", category: "資訊服務" }));
  });

  it("Teams shows which permissions will be added and sends the selected features", async () => {
    vi.mocked(ipc.autosetupStart).mockResolvedValue(view({ platform: "teams", target: "default" }));
    wrap(<AutoSetup platform="teams" target="default" defaultPublicUrl="https://bot.example.com" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
    expect(screen.getByText(/ChannelMessage\.Read\.All、Files\.Read\.All、Files\.ReadWrite\.All/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText(t.autosetup_feat_read_files));
    fireEvent.click(screen.getByLabelText(t.autosetup_feat_upload_files));
    expect(screen.getByText(/ChannelMessage\.Read\.All（/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText(t.autosetup_feat_thread_context));
    expect(screen.getByText(new RegExp(t.autosetup_teams_no_perms))).toBeTruthy();
    fireEvent.change(screen.getByLabelText(t.autosetup_teams_team), { target: { value: "T1 Group" } });
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
    await waitFor(() =>
      expect(vi.mocked(ipc.autosetupStart).mock.calls[0][0].teams).toEqual({
        public_url: "https://bot.example.com",
        bot: "default",
        subscription: "",
        resource_group: "rg-aiterm",
        new_group: true,
        bot_name: "aiterm-bot",
        features: { thread_context: false, read_files: false, upload_files: false },
        team: "T1 Group",
      }),
    );
  });

  it("when paused it says what to do and the right button continues", async () => {
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: view({ status: "paused", pause: { kind: "human", message: "這裡要同意條款或授與權限，請你看過內容後自己按。" } }), has_progress: true });
    wrap(<AutoSetup platform="line" target="acme" onError={() => {}} />);
    expect(await screen.findByText(/這裡要同意條款/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_i_am_done }));
    await waitFor(() => expect(ipc.autosetupResume).toHaveBeenCalledWith("line", "acme"));
    // 使用者接手時要按「交給 AI」，不是「我完成了」。
    act(() => handler.cb?.(view({ status: "paused", pause: { kind: "take_over", message: "你正在操作瀏覽器。" } })));
    expect(screen.queryByRole("button", { name: t.autosetup_i_am_done })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_hand_back }));
    await waitFor(() => expect(ipc.autosetupHandBack).toHaveBeenCalledWith("line", "acme"));
  });

  it("while running the user can take over or cancel, and other targets' events are ignored", async () => {
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: view(), has_progress: true });
    wrap(<AutoSetup platform="line" target="acme" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_take_over }));
    await waitFor(() => expect(ipc.autosetupTakeOver).toHaveBeenCalledWith("line", "acme"));
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_cancel }));
    await waitFor(() => expect(ipc.autosetupCancel).toHaveBeenCalledWith("line", "acme"));
    act(() => handler.cb?.(view({ target: "other", activity: "別的頻道" })));
    expect(screen.queryByText("別的頻道")).toBeNull();
  });

  it("when done it refreshes the parent, shows admin notes, and offers to clear the browser sign-ins", async () => {
    const finished = vi.fn();
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: view(), has_progress: true });
    wrap(<AutoSetup platform="teams" target="default" onFinished={finished} onError={() => {}} />);
    await screen.findByText(t.autosetup_progress);
    act(() =>
      handler.cb?.(
        view({
          platform: "teams",
          target: "default",
          status: "done",
          steps: [{ id: "upload_app", title: "上傳到 Teams", state: "needs_admin", note: "組織不允許上傳自訂應用程式" }],
          notes: ["組織不允許上傳自訂應用程式"],
        }),
      ),
    );
    expect(finished).toHaveBeenCalled();
    expect(screen.getByText(new RegExp(t.autosetup_needs_admin))).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_clear_browser }));
    await waitFor(() => expect(ipc.autosetupClearBrowser).toHaveBeenCalledWith("teams"));
  });

  it("with saved progress it can continue from where it stopped", async () => {
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: null, has_progress: true });
    vi.mocked(ipc.autosetupStart).mockResolvedValue(view());
    wrap(<AutoSetup platform="line" target="acme" defaultPublicUrl="https://bot.example.com" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_resume_last }));
    fireEvent.change(screen.getByLabelText(t.autosetup_line_account), { target: { value: "客服中心" } });
    const resumeButtons = screen.getAllByRole("button", { name: t.autosetup_resume_last });
    fireEvent.click(resumeButtons[resumeButtons.length - 1]);
    await waitFor(() => expect(vi.mocked(ipc.autosetupStart).mock.calls[0][0].resume).toBe(true));
  });
});
