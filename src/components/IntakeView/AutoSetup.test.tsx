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
  autosetupHandOver: vi.fn(() => Promise.resolve()),
  autosetupPreflight: vi.fn(() => Promise.resolve({ ai: { ok: true, message: "" }, browser: { ok: true, message: "" } })),
  autosetupCheckUrl: vi.fn(() => Promise.resolve({ state: "ok", message: "公開網址連得到 AITerm" })),
  autosetupClearBrowser: vi.fn(() => Promise.resolve()),
}));

const saveDialog = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/plugin-dialog", () => ({ save: saveDialog }));
const writeBinaryFile = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock("../../ipc/fs", () => ({ writeBinaryFile }));
const manifest = vi.hoisted(() => vi.fn());
vi.mock("../../ipc/intake", () => ({ intakeTeamsManifest: manifest }));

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
        line: { public_url: "https://bot.example.com", channel: "acme", provider: "AITERM-TEST", quiet: false, mode: { kind: "existing", account: "客服中心" } },
      }),
    );
    expect(await screen.findByText("AI 正在處理：啟用 Messaging API")).toBeTruthy();
  });

  it("an existing LINE account needs no name and keeps its replies unless asked; a new one turns them off", async () => {
    vi.mocked(ipc.autosetupStart).mockResolvedValue(view());
    wrap(<AutoSetup platform="line" target="default" port={8321} defaultPublicUrl="https://bot.example.com" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
    expect(screen.getByText(new RegExp(t.autosetup_ready_line))).toBeTruthy();
    expect(screen.getByText(new RegExp("8321"))).toBeTruthy();
    expect(screen.getByLabelText(t.autosetup_line_provider).closest("details")?.open).toBe(false);
    const quiet = screen.getByLabelText(t.autosetup_line_quiet) as HTMLInputElement;
    expect(quiet.checked).toBe(false);
    expect(screen.getByText(t.autosetup_line_quiet_off)).toBeTruthy();
    fireEvent.click(screen.getByLabelText(new RegExp(t.autosetup_line_new)));
    expect(quiet.checked).toBe(true);
    fireEvent.click(screen.getByLabelText(new RegExp(t.autosetup_line_existing)));
    fireEvent.click(quiet);
    expect(screen.getByText(t.autosetup_line_quiet_live)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
    await waitFor(() => expect(vi.mocked(ipc.autosetupStart).mock.calls[0][0].line).toMatchObject({ quiet: true, mode: { kind: "existing", account: "" } }));
  });

  it("does what must happen first before starting, and does not start when that fails", async () => {
    const order: string[] = [];
    const onError = vi.fn();
    const before = vi.fn(async () => void order.push("before")).mockRejectedValueOnce("改不了設定");
    vi.mocked(ipc.autosetupStart).mockImplementation(async () => (order.push("start"), view()));
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: null, has_progress: true, options: { mode: { kind: "existing", account: "a" }, public_url: "https://x.example.com", channel: "acme", provider: "", quiet: true } });
    wrap(<AutoSetup platform="line" target="acme" needsForm extra={<p>要選專案</p>} beforeStart={before} onError={onError} />);
    // 還有東西要選：續做先開表單。
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_resume_last }));
    expect(screen.getByText("要選專案")).toBeTruthy();
    expect(ipc.autosetupStart).not.toHaveBeenCalled();
    const go = () => fireEvent.click(screen.getByRole("button", { name: t.autosetup_resume_last }));
    go();
    await waitFor(() => expect(onError).toHaveBeenCalledWith("改不了設定"));
    expect(order).toEqual([]);
    await waitFor(() => expect(screen.getByRole("button", { name: t.autosetup_resume_last })).toBeEnabled());
    go();
    await waitFor(() => expect(order).toEqual(["before", "start"]));
    expect(before).toHaveBeenCalledWith("acme");
  });

  it("a yes-or-no question gets an agree button, and the parent refreshes as soon as credentials are tested", async () => {
    const done = vi.fn();
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: view(), has_progress: true });
    wrap(<AutoSetup platform="line" target="acme" onFinished={done} onError={() => {}} />);
    await screen.findByText("AI 正在處理：啟用 Messaging API");
    const steps = [{ id: "test", title: "測試憑證", state: "done" as const, note: "" }];
    act(() => handler.cb!(view({ steps })));
    act(() => handler.cb!(view({ steps, status: "paused", pause: { kind: "confirm", message: "要換成新的網址嗎？" } })));
    expect(done).toHaveBeenCalledTimes(1);
    expect(screen.getByText(t.autosetup_turn_confirm)).toBeTruthy();
    expect(screen.queryByText(t.autosetup_turn_human)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_agree }));
    await waitFor(() => expect(ipc.autosetupResume).toHaveBeenCalledWith("line", "acme"));
  });

  it("waiting for a LINE message says LINE, and a finished setup shows the next step", async () => {
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: view({ status: "paused", pause: { kind: "waiting", message: "請傳一句話", can_hand_over: true } }), has_progress: true });
    wrap(<AutoSetup platform="line" target="acme" nextNote="把客戶加進白名單" onError={() => {}} />);
    expect(await screen.findByText(t.autosetup_turn_waiting.replace("{platform}", "LINE"))).toBeTruthy();
    expect(screen.queryByText("把客戶加進白名單")).toBeNull();
    const first = { id: "first_message", title: "確認收得到訊息", note: "還沒確認收得到訊息" };
    act(() => handler.cb!(view({ status: "done", steps: [{ ...first, state: "needs_admin" }] })));
    expect(await screen.findByText(t.autosetup_unfinished_line)).toBeTruthy();
    expect(screen.queryByText(new RegExp(t.autosetup_needs_admin))).toBeNull();
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: null, has_progress: false });
    act(() => handler.cb!(view({ status: "done", steps: [{ ...first, state: "done", note: "" }] })));
    expect(await screen.findByText("把客戶加進白名單")).toBeTruthy();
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
    // 預設都不勾：不用管理員也能做完。
    expect(screen.getByText(new RegExp(t.autosetup_teams_no_perms))).toBeTruthy();
    fireEvent.click(screen.getByLabelText(t.autosetup_feat_thread_context));
    expect(screen.getByText(/ChannelMessage\.Read\.All（/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText(t.autosetup_feat_read_files));
    fireEvent.click(screen.getByLabelText(t.autosetup_feat_upload_files));
    expect(screen.getByText(/ChannelMessage\.Read\.All、Files\.Read\.All、Files\.ReadWrite\.All/)).toBeTruthy();
    // 專業的欄位收在「進階」裡。
    expect(screen.getByLabelText(t.autosetup_teams_group).closest("details")?.open).toBe(false);
    expect(screen.getByLabelText(t.autosetup_teams_group).getAttribute("autocapitalize")).toBe("off");
    expect(screen.getByLabelText(t.autosetup_teams_display_name).closest("details")).toBeNull();
    fireEvent.change(screen.getByLabelText(t.autosetup_teams_team), { target: { value: "T1 Group" } });
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
    await waitFor(() =>
      expect(vi.mocked(ipc.autosetupStart).mock.calls[0][0].teams).toEqual({
        public_url: "https://bot.example.com",
        bot: "default",
        subscription: "",
        resource_group: "rg-aiterm",
        new_group: true,
        bot_name: expect.stringMatching(/^aiterm-bot-\d{4}$/),
        display_name: t.intake_teams_pkg_default_name,
        features: { thread_context: true, read_files: true, upload_files: true },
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
    expect(screen.getByText(t.autosetup_admin_self)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_clear_browser }));
    await waitFor(() => expect(ipc.autosetupClearBrowser).toHaveBeenCalledWith("teams"));
  });

  it("with no bot yet it is created only when Start is pressed, and setup runs for that bot", async () => {
    vi.mocked(ipc.autosetupStart).mockResolvedValue(view({ platform: "teams", target: "sales" }));
    const ensure = vi.fn(() => Promise.resolve("sales"));
    wrap(<AutoSetup platform="teams" target="" primary ensureTarget={ensure} defaultDisplayName="銷售庫" defaultPublicUrl="https://bot.example.com" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
    expect(ensure).not.toHaveBeenCalled();
    expect(ipc.autosetupStatus).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
    await waitFor(() => expect(vi.mocked(ipc.autosetupStart).mock.calls[0][0].teams).toMatchObject({ bot: "sales", bot_name: expect.stringMatching(/^aiterm-bot-\d{4}$/), display_name: "銷售庫" }));
  });

  it("checks the AI provider, browser and public URL first; a missing provider blocks, an unsure URL only warns", async () => {
    vi.mocked(ipc.autosetupCheckUrl).mockResolvedValue({ state: "unsure", message: "還確認不了" });
    const r = wrap(<AutoSetup platform="teams" target="default" defaultPublicUrl="https://bot.example.com" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
    expect(await screen.findByText("還確認不了", {}, { timeout: 3000 })).toBeTruthy();
    expect(screen.getByRole("button", { name: t.autosetup_start }).matches(":disabled")).toBe(false);
    r.unmount();
    vi.mocked(ipc.autosetupPreflight).mockResolvedValueOnce({ ai: { ok: false, message: "還沒有設定 AI" }, browser: { ok: true, message: "" } });
    wrap(<AutoSetup platform="teams" target="default" defaultPublicUrl="https://bot.example.com" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
    expect(await screen.findByText(/還沒有設定 AI/)).toBeTruthy();
    expect(screen.getByRole("button", { name: t.autosetup_start }).matches(":disabled")).toBe(true);
  });

  it("continuing uses what was filled in last time, without asking again", async () => {
    const options = { public_url: "https://old.example.com", bot: "default", subscription: "S", resource_group: "rg-x", new_group: false, bot_name: "mybot", display_name: "客服", features: { thread_context: true, read_files: false, upload_files: false }, team: "T1" };
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({ view: null, has_progress: true, options });
    vi.mocked(ipc.autosetupStart).mockResolvedValue(view({ platform: "teams", target: "default" }));
    wrap(<AutoSetup platform="teams" target="default" onError={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_resume_last }));
    await waitFor(() => expect(ipc.autosetupStart).toHaveBeenCalledWith({ platform: "teams", resume: true, teams: options }));
  });

  it("someone who is not an admin can hand the consent over, with a note to copy for the admin", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.assign(navigator, { clipboard: { writeText } });
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({
      view: view({
        platform: "teams", target: "default", status: "paused",
        steps: [{ id: "admin_consent", title: "管理員同意權限", state: "running", note: "" }, { id: "upload_app", title: "上傳到 Teams", state: "pending", note: "" }],
        pause: { kind: "human", message: "這裡要同意", can_hand_over: true },
        facts: { app_id: "app-123", graph_permissions: "Files.Read.All", display_name: "客服" },
      }),
      has_progress: true,
    });
    wrap(<AutoSetup platform="teams" target="default" onError={() => {}} />);
    const box = await screen.findByRole("group", { name: t.autosetup_admin_title });
    expect(box.textContent).toContain("app-123");
    expect(screen.queryByRole("button", { name: t.autosetup_admin_download }), "還沒輪到上傳").toBeNull();
    expect(screen.queryByText(t.intake_teams_app_delay), "還沒上傳就不用提醒").toBeNull();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_admin_copy }));
    expect(writeText).toHaveBeenCalledWith(expect.stringMatching(/客服[\s\S]*app-123[\s\S]*Files\.Read\.All/));
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_hand_over }));
    await waitFor(() => expect(ipc.autosetupHandOver).toHaveBeenCalledWith("teams", "default"));
  });

  it("when uploading is not allowed the package can be downloaded and setup can end for now", async () => {
    manifest.mockResolvedValue(new Uint8Array([1]));
    saveDialog.mockResolvedValue("/tmp/a.zip");
    vi.mocked(ipc.autosetupStatus).mockResolvedValue({
      view: view({
        platform: "teams", target: "sales", status: "paused",
        steps: [{ id: "upload_app", title: "上傳到 Teams", state: "needs_admin", note: "政策不允許" }, { id: "first_message", title: "確認收得到訊息", state: "running", note: "" }],
        pause: { kind: "waiting", message: "等管理員", can_hand_over: true }, facts: { display_name: "客服" },
      }),
      has_progress: true,
    });
    wrap(<AutoSetup platform="teams" target="sales" onError={() => {}} />);
    expect(await screen.findByText(t.intake_teams_app_delay)).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: t.autosetup_admin_download }));
    await waitFor(() => expect(writeBinaryFile).toHaveBeenCalledWith("/tmp/a.zip", new Uint8Array([1])));
    expect(manifest).toHaveBeenCalledWith("客服", "客服", t.intake_teams_pkg_default_desc, null, "sales");
    expect(screen.queryByRole("button", { name: t.autosetup_i_am_done })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: t.autosetup_finish_later }));
    await waitFor(() => expect(ipc.autosetupHandOver).toHaveBeenCalledWith("teams", "sales"));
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
