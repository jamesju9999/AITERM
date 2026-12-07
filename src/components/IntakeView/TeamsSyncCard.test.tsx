import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TeamsSyncCard, POLL_MS } from "./TeamsSyncCard";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeTeamsSyncLoginStatus, IntakeTeamsSyncSourceView, IntakeTeamsSyncStatus } from "../../ipc/intake";

const openUrl = vi.fn((..._a: unknown[]) => Promise.resolve());
vi.mock("../../ipc/shell", () => ({ openUrl: (...a: unknown[]) => openUrl(...a) }));
vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeProjects: vi.fn(),
  intakeTeamsSyncStatus: vi.fn(),
  intakeTeamsSyncSetConfig: vi.fn(),
  intakeTeamsSyncLoginStart: vi.fn(),
  intakeTeamsSyncLoginStatus: vi.fn(),
  intakeTeamsSyncLogout: vi.fn(() => Promise.resolve()),
  intakeTeamsSyncChannels: vi.fn(),
  intakeTeamsSyncPutSource: vi.fn(),
  intakeTeamsSyncDeleteSource: vi.fn(() => Promise.resolve()),
  intakeTeamsSyncRun: vi.fn(() => Promise.resolve()),
  intakeTeamsSyncAttach: vi.fn(),
}));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];

function login(over: Partial<IntakeTeamsSyncLoginStatus> = {}): IntakeTeamsSyncLoginStatus {
  return { state: "needs_login", user_code: null, verification_uri: null, expires_at: null, message: null, error: null, error_codes: [], hint: null, at: null, ...over };
}
function status(over: Partial<IntakeTeamsSyncStatus> = {}): IntakeTeamsSyncStatus {
  return { config: { tenant: "", client_id: "", include_files: false }, login: login(), root: "/data/teams-kb", sources: [], ...over };
}
const CONFIGURED = { tenant: "contoso.onmicrosoft.com", client_id: "c-1", include_files: false };
function view(over: Partial<IntakeTeamsSyncSourceView> = {}): IntakeTeamsSyncSourceView {
  return {
    id: "s1", team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般", folder: "kb", interval_minutes: 360, enabled: true, include_attachments: false,
    last_run_at: null, last_result: null, last_success_at: null, threads_written: 0, threads_unchanged: 0, attachments_saved: 0, attachments_failed: 0,
    files_permission_missing: false, error: null, hint: null, consecutive_failures: 0, path: "/data/teams-kb/kb", next_run_at: null, running: false, ...over,
  };
}

const onAttached = vi.fn();
const wrap = (o: { canEdit?: boolean; remote?: boolean } = {}) =>
  render(
    <LocaleProvider>
      <TeamsSyncCard canEdit={o.canEdit ?? true} remote={o.remote ?? false} currentProjectId="p1" onError={vi.fn()} onAttached={onAttached} />
    </LocaleProvider>,
  );

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status());
  vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [{ id: "p1", name: "甲專案" }, { id: "p2", name: "乙專案" }] } as unknown as Awaited<ReturnType<typeof ipc.intakeProjects>>);
});
afterEach(() => {
  vi.useRealTimers();
});

describe("TeamsSyncCard", () => {
  it("explains the public client, admin consent and the device-code block codes, and saves the registration", async () => {
    vi.mocked(ipc.intakeTeamsSyncSetConfig).mockResolvedValue(CONFIGURED);
    wrap();
    const help = await screen.findByText(t.intake_tsync_app_help);
    expect(help.textContent).toMatch(/Allow public client flows/);
    expect(help.textContent).toMatch(/ChannelMessage\.Read\.All/);
    expect(help.textContent).toMatch(/AADSTS530035/);
    expect(help.textContent).toMatch(/53003/);
    expect(screen.getByRole("button", { name: t.intake_tsync_login_btn }), "沒有註冊資訊不能登入").toBeDisabled();
    fireEvent.change(screen.getByLabelText(t.intake_tsync_tenant), { target: { value: " contoso.onmicrosoft.com " } });
    fireEvent.change(screen.getByLabelText(t.intake_tsync_client_id), { target: { value: "c-1" } });
    fireEvent.click(screen.getByRole("button", { name: t.intake_tsync_save_config }));
    await waitFor(() => expect(ipc.intakeTeamsSyncSetConfig).toHaveBeenCalledWith(CONFIGURED));
  });

  it("step 1 has a button that opens the Entra app-registrations page", async () => {
    wrap();
    fireEvent.click(await screen.findByRole("button", { name: t.intake_tsync_open_entra }));
    expect(openUrl).toHaveBeenCalledWith("https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade");
  });

  it("shows the code, link and countdown while pending, polls login status, and only says signed in when the backend does", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({ config: CONFIGURED }));
    vi.mocked(ipc.intakeTeamsSyncLoginStart).mockResolvedValue({ user_code: "ABCD-EFGH", verification_uri: "https://microsoft.com/devicelogin", expires_in: 900, interval: 5, message: "m" });
    const pending = login({ state: "pending", user_code: "ABCD-EFGH", verification_uri: "https://microsoft.com/devicelogin", expires_at: Math.floor(Date.now() / 1000) + 900 });
    vi.mocked(ipc.intakeTeamsSyncLoginStatus).mockResolvedValue(pending);
    wrap();
    // 狀態還沒載入前登入鈕是 disabled，這時點下去什麼都不會發生（慢的機器上會踩到），要等它可按。
    const loginBtn = await screen.findByRole("button", { name: t.intake_tsync_login_btn });
    await waitFor(() => expect(loginBtn).toBeEnabled());
    fireEvent.click(loginBtn);
    // 狀態框一開始就在（顯示「尚未登入」）；代碼要等登入開始的非同步結果進來才有，慢的機器上不能同步斷言。
    await screen.findByText("ABCD-EFGH");
    const box = await screen.findByRole("status", { name: t.intake_tsync_login_status });
    expect(within(box).getByText("ABCD-EFGH")).toBeInTheDocument();
    expect(within(box).getByText(t.intake_tsync_state_pending)).toBeInTheDocument();
    expect(within(box).getByText(/後失效/)).toBeInTheDocument();
    expect(screen.queryByText(t.intake_tsync_state_signed_in)).toBeNull();
    fireEvent.click(within(box).getByRole("button", { name: t.intake_tsync_open_uri }));
    expect(openUrl).toHaveBeenCalledWith("https://microsoft.com/devicelogin");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(POLL_MS);
    });
    expect(ipc.intakeTeamsSyncLoginStatus).toHaveBeenCalled();
    expect(screen.queryByText(t.intake_tsync_state_signed_in), "還在等就不能說已登入").toBeNull();

    vi.mocked(ipc.intakeTeamsSyncLoginStatus).mockResolvedValue(login({ state: "signed_in" }));
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({ config: CONFIGURED, login: login({ state: "signed_in" }) }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(POLL_MS);
    });
    expect(await screen.findByText(t.intake_tsync_state_signed_in)).toBeInTheDocument();
    expect(screen.queryByText("ABCD-EFGH")).toBeNull();
    expect(screen.getByRole("button", { name: t.intake_tsync_logout_btn })).toBeInTheDocument();
  });

  it.each([
    ["needs_login", t.intake_tsync_state_needs_login],
    ["declined", t.intake_tsync_state_declined],
    ["expired", t.intake_tsync_state_expired],
    ["error", t.intake_tsync_state_error],
  ] as const)("%s shows its text, the Microsoft error and the hint", async (state, text) => {
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(
      status({ config: CONFIGURED, login: login({ state, error: "AADSTS530035: blocked", error_codes: [530035], hint: "安全性預設值封鎖", at: 1_790_000_000 }) }),
    );
    wrap();
    const box = await screen.findByRole("status", { name: t.intake_tsync_login_status });
    expect(within(box).getByText(text)).toBeInTheDocument();
    expect(within(box).getByText(/AADSTS530035: blocked/)).toBeInTheDocument();
    expect(within(box).getByText("安全性預設值封鎖")).toBeInTheDocument();
    expect(screen.queryByText(t.intake_tsync_state_signed_in)).toBeNull();
  });

  it("a failed login start shows the backend message", async () => {
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({ config: CONFIGURED }));
    vi.mocked(ipc.intakeTeamsSyncLoginStart).mockRejectedValue("AADSTS7000218\n允許公用用戶端流程");
    wrap();
    fireEvent.click(await screen.findByRole("button", { name: t.intake_tsync_login_btn }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/允許公用用戶端流程/);
  });

  it("shows each source's last result, counts, error, next run and running, and runs it now", async () => {
    const at = 1_790_000_000;
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({
      config: CONFIGURED, login: login({ state: "signed_in" }),
      sources: [
        view({ last_run_at: at, last_result: "ok", last_success_at: at, threads_written: 3, threads_unchanged: 7, next_run_at: at + 21600 }),
        view({ id: "s2", channel_name: "公告", folder: "kb2", last_run_at: at, last_result: "transient", error: "Graph 請求失敗：500", hint: "稍後", last_success_at: at - 100 }),
        view({ id: "s3", channel_name: "跑中", folder: "kb3", running: true }),
      ],
    }));
    wrap();
    const ok = await screen.findByRole("group", { name: "研發／一般" });
    expect(within(ok).getByText(/新增或更新 3 串、沒變 7 串/)).toBeInTheDocument();
    expect(within(ok).getByText(/下次排程/)).toBeInTheDocument();
    expect(within(ok).getByText("/data/teams-kb/kb")).toBeInTheDocument();
    const bad = screen.getByRole("group", { name: "研發／公告" });
    expect(within(bad).getByText(/暫時失敗/)).toBeInTheDocument();
    expect(within(bad).getByText("Graph 請求失敗：500")).toBeInTheDocument();
    expect(within(bad).getByText(/上次成功/)).toBeInTheDocument();
    expect(within(bad).getByText(t.intake_tsync_no_next)).toBeInTheDocument();
    const running = screen.getByRole("group", { name: "研發／跑中" });
    expect(within(running).getByText(t.intake_tsync_running)).toBeInTheDocument();
    expect(within(running).getByRole("button", { name: t.intake_tsync_run_now })).toBeDisabled();
    fireEvent.click(within(ok).getByRole("button", { name: t.intake_tsync_run_now }));
    await waitFor(() => expect(ipc.intakeTeamsSyncRun).toHaveBeenCalledWith("s1"));
  });

  it("adds a source from the channel list with a 6-hour default and refuses intervals under 15 minutes", async () => {
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({ config: CONFIGURED, login: login({ state: "signed_in" }) }));
    vi.mocked(ipc.intakeTeamsSyncChannels).mockResolvedValue([{ team_id: "t1", team_name: "研發", channels: [{ channel_id: "c1", channel_name: "一般" }] }]);
    vi.mocked(ipc.intakeTeamsSyncPutSource).mockImplementation(async (s) => ({ ...s, id: "new" }));
    wrap();
    fireEvent.click(await screen.findByRole("button", { name: t.intake_tsync_add_source }));
    fireEvent.click(screen.getByRole("button", { name: t.intake_tsync_load_channels }));
    fireEvent.change(await screen.findByLabelText(t.intake_tsync_team), { target: { value: "t1" } });
    fireEvent.change(screen.getByLabelText(t.intake_tsync_channel), { target: { value: "c1" } });
    expect(screen.getByLabelText(t.intake_tsync_folder)).toHaveValue("研發-一般");
    expect(screen.getByLabelText(t.intake_tsync_interval)).toHaveValue(360);
    fireEvent.change(screen.getByLabelText(t.intake_tsync_interval), { target: { value: "14" } });
    expect(screen.getByText(t.intake_tsync_interval_min)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: t.intake_tsync_save_source })).toBeDisabled();
    fireEvent.change(screen.getByLabelText(t.intake_tsync_interval), { target: { value: "15" } });
    fireEvent.click(screen.getByLabelText(t.intake_tsync_include_attachments));
    fireEvent.click(screen.getByRole("button", { name: t.intake_tsync_save_source }));
    await waitFor(() => expect(ipc.intakeTeamsSyncPutSource).toHaveBeenCalledWith({
      id: "", team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般", folder: "研發-一般", interval_minutes: 15, enabled: true, include_attachments: true,
    }));
  });

  it("refetches the project list when the project picker is focused, so a project added elsewhere shows up", async () => {
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({ config: CONFIGURED, login: login({ state: "signed_in" }), sources: [view()] }));
    wrap();
    const card = await screen.findByRole("group", { name: "研發／一般" });
    const attach = within(card).getByRole("group", { name: t.intake_tsync_attach_title });
    await waitFor(() => expect(within(attach).getByRole("option", { name: "乙專案" })).toBeInTheDocument());
    expect(within(attach).queryByRole("option", { name: "丙專案" })).toBeNull();
    vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [{ id: "p1", name: "甲專案" }, { id: "p2", name: "乙專案" }, { id: "p3", name: "丙專案" }] } as unknown as Awaited<ReturnType<typeof ipc.intakeProjects>>);
    fireEvent.focus(within(attach).getByLabelText(t.intake_tsync_attach_project));
    expect(await within(attach).findByRole("option", { name: "丙專案" })).toBeInTheDocument();
  });

  it("attaches the folder to the chosen project's internal group and tells the settings page", async () => {
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({ config: CONFIGURED, login: login({ state: "signed_in" }), sources: [view()] }));
    vi.mocked(ipc.intakeTeamsSyncAttach).mockResolvedValue({ path: "/real/kb", added: true });
    wrap();
    const card = await screen.findByRole("group", { name: "研發／一般" });
    const attach = within(card).getByRole("group", { name: t.intake_tsync_attach_title });
    await waitFor(() => expect(within(attach).getByRole("option", { name: "乙專案" })).toBeInTheDocument());
    expect(within(attach).getByLabelText(t.intake_tsync_attach_project)).toHaveValue("p1");
    fireEvent.change(within(attach).getByLabelText(t.intake_tsync_attach_group), { target: { value: "internal" } });
    fireEvent.click(within(attach).getByRole("button", { name: t.intake_tsync_attach_btn }));
    await waitFor(() => expect(ipc.intakeTeamsSyncAttach).toHaveBeenCalledWith("s1", "p1", true));
    expect(await within(card).findByText(/已加入：\/real\/kb/)).toBeInTheDocument();
    expect(onAttached).toHaveBeenCalledWith("p1", true, "/real/kb");
  });

  it("marks the folder as living on the server only when connected to one", async () => {
    const { unmount } = wrap({ remote: true });
    expect(await screen.findByText(t.intake_tsync_server_note)).toBeInTheDocument();
    unmount();
    wrap({ remote: false });
    await screen.findByText(t.intake_tsync_app_help);
    expect(screen.queryByText(t.intake_tsync_server_note)).toBeNull();
  });

  it("is read-only for server members: no sign-in, save, run, edit or attach controls", async () => {
    vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValue(status({ config: CONFIGURED, login: login({ state: "signed_in" }), sources: [view()] }));
    wrap({ canEdit: false, remote: true });
    expect(await screen.findByText(t.intake_tsync_readonly)).toBeInTheDocument();
    expect(await screen.findByText(t.intake_tsync_state_signed_in)).toBeInTheDocument();
    expect(screen.getByLabelText(t.intake_tsync_tenant)).toBeDisabled();
    for (const name of [t.intake_tsync_login_btn, t.intake_tsync_relogin_btn, t.intake_tsync_logout_btn, t.intake_tsync_save_config, t.intake_tsync_run_now, t.intake_tsync_edit, t.intake_tsync_delete, t.intake_tsync_attach_btn, t.intake_tsync_add_source]) {
      expect(screen.queryByRole("button", { name }), name).toBeNull();
    }
    expect(screen.getByText("/data/teams-kb/kb")).toBeInTheDocument();
  });
});
