import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { PlatformOverview } from "../../ipc/integration";
import type { IntakeRemoteStatus } from "../../ipc/intake";
import { MessagingPage } from "./MessagingPage";

const m = vi.hoisted(() => ({ op: vi.fn(), line: vi.fn(), teams: vi.fn(), tgLocal: vi.fn(), tgServer: vi.fn(), remote: vi.fn(), accounts: vi.fn(), tgSave: vi.fn(), lineAdd: vi.fn(), teamsStatus: vi.fn() }));
vi.mock("../../ipc/integration", async (orig) => ({ ...(await orig<typeof import("../../ipc/integration")>()), platformOp: m.op }));
vi.mock("../../ipc/intake", async (orig) => ({ ...(await orig<typeof import("../../ipc/intake")>()), intakeLineStatus: m.line, intakeTeamsBots: m.teams, intakeServerTelegramStatus: m.tgServer, intakeLineChannelAdd: m.lineAdd, intakeTeamsStatus: m.teamsStatus, intakeServerMailStatus: () => Promise.resolve({ configured: false }) }));
vi.mock("../../ipc/telegram", async (orig) => ({ ...(await orig<typeof import("../../ipc/telegram")>()), getTelegramConfig: m.tgLocal, setTelegramConfig: m.tgSave }));
vi.mock("../../ipc/mail", async (orig) => ({ ...(await orig<typeof import("../../ipc/mail")>()), mailListAccounts: m.accounts }));
vi.mock("../../ipc/autosetup", async (orig) => ({ ...(await orig<typeof import("../../ipc/autosetup")>()), autosetupStatus: () => Promise.resolve({ view: null, has_progress: false }), onAutoSetupState: () => Promise.resolve(() => {}) }));
vi.mock("../../hooks/useIntakeRemote", () => ({ useIntakeRemote: m.remote }));

const t = translations["zh-TW"];
const LOCAL: IntakeRemoteStatus = { id: "", connected: false, online: false, addr: "", name: "", role: null, error: null };
const SERVER: IntakeRemoteStatus = { id: "x", connected: true, online: true, addr: "10.0.0.1:8443", name: "小華", role: "admin", error: null };
let data: PlatformOverview;
const openTab = vi.fn();
const mount = () => render(<LocaleProvider><MessagingPage onOpenTab={openTab} /></LocaleProvider>);
const step = (name: string) => screen.findByRole("listitem", { name: new RegExp(`^${name}`) });
const chan = (name: string) => screen.findByRole("group", { name });

beforeEach(() => {
  Object.values(m).forEach((f) => f.mockReset());
  openTab.mockReset();
  data = {
    systems: [], people: [], targets: [], undelivered: [], mail_ready: false,
    settings: { public_url: "", keep_days: 30, audit_keep_days: 365, desktop_enabled: false, desktop_lan: false, desktop_port: 8322, mail_account: "" },
    desktop: { listening: false, error: null, fingerprint: null, cert_path: null },
  };
  m.op.mockImplementation((op: string) => Promise.resolve(op === "overview" ? data : op === "candidates" ? { teams_channels: [], teams_people: [], line_groups: [], line_channels: [] } : {}));
  m.remote.mockReturnValue(LOCAL);
  m.accounts.mockResolvedValue([]);
  m.line.mockResolvedValue({ line_channels: [{ id: "default", enabled: true, has_secret: true, has_token: false }] });
  m.teams.mockResolvedValue([{ id: "default", name: "預設", enabled: true, configured: false }]);
  m.tgLocal.mockResolvedValue({ bot_token: null, chat_id: null });
  m.tgSave.mockResolvedValue(undefined);
  m.lineAdd.mockResolvedValue(undefined);
  m.teamsStatus.mockResolvedValue({ configured: false, has_secret: false, app_id: "", tenant_id: "", public_url: "", endpoint_url: "", port: 8321, listening: false, reject_count: 0 });
  m.tgServer.mockResolvedValue({ has_token: false, settings: { owner_chat_id: "" } });
});

describe("MessagingPage", () => {
  it("lists what is still missing and says the service desk is not needed", async () => {
    mount();
    for (const s of [t.itg_step_bot, t.itg_step_people, t.itg_step_system, t.itg_step_api]) expect(await step(s)).toHaveAccessibleName(`${s}：${t.itg_step_todo}`);
    expect(screen.getByText(t.itg_no_desk_needed)).toBeInTheDocument();
    expect(screen.getByText(t.itg_managing_local)).toBeInTheDocument();
    expect(within(await chan("LINE")).getByText(t.itg_bot_off)).toBeInTheDocument();
  });

  it("ticks each step once it is really usable", async () => {
    m.tgLocal.mockResolvedValue({ bot_token: "123:abc", chat_id: null });
    data.people = [{ id: "p1", display_name: "甲", external_ref: "a", preferred: "", active: true, bindings: [{ person_id: "p1", channel: "telegram", bot: "", address: "1", verified_at: 1, method: "code" }] }];
    data.systems = [{ id: "s1", name: "S", enabled: true, created_at: 1, line_used: 0, config: { channels: [], targets: [] } as never }];
    data.desktop = { listening: true, error: null, fingerprint: "f", cert_path: "c" };
    mount();
    for (const s of [t.itg_step_bot, t.itg_step_people, t.itg_step_system, t.itg_step_api]) await waitFor(async () => expect(await step(s)).toHaveAccessibleName(`${s}：${t.itg_step_done}`));
    const tg = await chan("Telegram");
    expect(within(tg).getByText(t.itg_bot_on)).toBeInTheDocument();
    expect(within(tg).getByRole("button", { name: `${t.itg_bot_manage} Telegram` })).toBeInTheDocument();
  });

  it("does not count an unbound person, a disabled system or a disabled bot", async () => {
    m.teams.mockResolvedValue([{ id: "default", enabled: false, configured: true }]);
    data.people = [{ id: "p1", display_name: "甲", external_ref: "a", preferred: "", active: true, bindings: [] }];
    data.systems = [{ id: "s1", name: "S", enabled: false, created_at: 1, line_used: 0, config: { channels: [], targets: [] } as never }];
    mount();
    for (const s of [t.itg_step_bot, t.itg_step_people, t.itg_step_system]) expect(await step(s)).toHaveAccessibleName(`${s}：${t.itg_step_todo}`);
    expect(within(await chan("Teams")).getByText(t.itg_bot_off)).toBeInTheDocument();
  });

  it("sets up each bot right here, one at a time", async () => {
    mount();
    const open = async (c: string) => fireEvent.click(within(await chan(c)).getByRole("button", { name: `${t.itg_bot_setup} ${c}` }));
    await open("LINE");
    expect(await screen.findByRole("button", { name: t.intake_line_channel_add_btn })).toBeInTheDocument();
    expect(screen.queryByText(t.intake_line_channel_step3_title)).toBeNull();
    // 打開就開始收訊：LINE 後台驗證網址時這裡要已經在聽。
    expect(m.op).toHaveBeenCalledWith("candidates", { refresh: true });
    await open("Teams");
    expect(await screen.findByLabelText(t.intake_teams_app_id)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: t.intake_line_channel_add_btn })).toBeNull();
    fireEvent.click(within(await chan("Teams")).getByRole("button", { name: `${t.itg_bot_close} Teams` }));
    expect(screen.queryByLabelText(t.intake_teams_app_id)).toBeNull();
    expect(openTab).not.toHaveBeenCalled();
  });

  it("mail accounts keep their own settings page", async () => {
    mount();
    fireEvent.click(within(await chan("Email")).getByRole("button"));
    expect(openTab).toHaveBeenCalledWith("mail");
  });

  it("a saved Telegram token counts at once and keeps the chat ID", async () => {
    m.tgLocal.mockResolvedValue({ bot_token: null, chat_id: "42" });
    m.tgSave.mockImplementation((c: unknown) => { m.tgLocal.mockResolvedValue(c); return Promise.resolve(); });
    mount();
    fireEvent.click(within(await chan("Telegram")).getByRole("button"));
    expect(screen.queryByLabelText(t.telegram_chat_id)).toBeNull();
    fireEvent.change(screen.getByLabelText(t.telegram_bot_token), { target: { value: "1:a" } });
    await waitFor(() => expect(m.tgSave).toHaveBeenCalledWith({ bot_token: "1:a", chat_id: "42" }));
    await waitFor(async () => expect(within(await chan("Telegram")).getByText(t.itg_bot_on)).toBeInTheDocument());
  });

  it("shows a failure next to the setup that caused it", async () => {
    m.line.mockResolvedValue({ port: 8321, bind_error: "埠被占用", line_channels: [{ id: "default", name: "主帳號", enabled: true, has_secret: true, has_token: false, projects: [], path: "/line/webhook" }] });
    mount();
    fireEvent.click(within(await chan("LINE")).getByRole("button", { name: `${t.itg_bot_setup} LINE` }));
    expect(await within(await chan("LINE")).findByText("埠被占用")).toBeInTheDocument();
    expect(within(await chan("LINE")).getByText(t.itg_line_port(8321))).toBeInTheDocument();
  });

  it("points to the setting below when a mail account exists but is not chosen", async () => {
    m.accounts.mockResolvedValue([{ id: "a1", email: "a@example.com" }]);
    mount();
    expect(await within(await chan("Email")).findByText(t.itg_bot_mail_pick)).toBeInTheDocument();
    expect(within(await chan("Email")).queryByRole("button")).toBeNull();
  });

  it("says so when a bot's state cannot be read", async () => {
    m.line.mockRejectedValue("壞了");
    mount();
    expect(await within(await chan("LINE")).findByText(t.itg_bot_unknown)).toBeInTheDocument();
  });

  it("manages the server when connected, without the local API step", async () => {
    m.remote.mockReturnValue(SERVER);
    m.tgServer.mockResolvedValue({ has_token: true, settings: { owner_chat_id: "" } });
    delete data.desktop;
    mount();
    expect(await screen.findByText(t.itg_managing_server("10.0.0.1:8443"))).toBeInTheDocument();
    await waitFor(async () => expect(await step(t.itg_step_bot)).toHaveAccessibleName(`${t.itg_step_bot}：${t.itg_step_done}`));
    expect(screen.queryByRole("listitem", { name: new RegExp(`^${t.itg_step_api}`) })).toBeNull();
    expect(m.tgLocal).not.toHaveBeenCalled();
    fireEvent.click(within(await chan("Email")).getByRole("button"));
    expect(await screen.findByText(t.intake_server_mail)).toBeInTheDocument();
    fireEvent.click(within(await chan("Telegram")).getByRole("button"));
    expect(await screen.findByText(t.intake_server_tg)).toBeInTheDocument();
    expect(openTab).not.toHaveBeenCalled();
  });

  it("tells members who are not administrators instead of showing errors", async () => {
    m.remote.mockReturnValue({ ...SERVER, role: "member" });
    mount();
    expect(await screen.findByText(t.itg_admin_only)).toBeInTheDocument();
    expect(m.op).not.toHaveBeenCalled();
  });
});
