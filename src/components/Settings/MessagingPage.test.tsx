import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, useLocation } from "react-router-dom";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { PlatformOverview } from "../../ipc/integration";
import type { IntakeRemoteStatus } from "../../ipc/intake";
import { MessagingPage } from "./MessagingPage";

const m = vi.hoisted(() => ({ op: vi.fn(), line: vi.fn(), teams: vi.fn(), tgLocal: vi.fn(), tgServer: vi.fn(), remote: vi.fn(), accounts: vi.fn() }));
vi.mock("../../ipc/integration", async (orig) => ({ ...(await orig<typeof import("../../ipc/integration")>()), platformOp: m.op }));
vi.mock("../../ipc/intake", async (orig) => ({ ...(await orig<typeof import("../../ipc/intake")>()), intakeLineStatus: m.line, intakeTeamsBots: m.teams, intakeServerTelegramStatus: m.tgServer }));
vi.mock("../../ipc/telegram", async (orig) => ({ ...(await orig<typeof import("../../ipc/telegram")>()), getTelegramConfig: m.tgLocal }));
vi.mock("../../ipc/mail", async (orig) => ({ ...(await orig<typeof import("../../ipc/mail")>()), mailListAccounts: m.accounts }));
vi.mock("../../hooks/useIntakeRemote", () => ({ useIntakeRemote: m.remote }));

const t = translations["zh-TW"];
const LOCAL: IntakeRemoteStatus = { id: "", connected: false, online: false, addr: "", name: "", role: null, error: null };
const SERVER: IntakeRemoteStatus = { id: "x", connected: true, online: true, addr: "10.0.0.1:8443", name: "小華", role: "admin", error: null };
let data: PlatformOverview;
const openTab = vi.fn();
const Where = () => <output data-testid="where">{JSON.stringify([useLocation().pathname, useLocation().state])}</output>;
const where = () => JSON.parse(screen.getByTestId("where").textContent!);
const mount = () => render(<LocaleProvider><MemoryRouter initialEntries={["/settings"]}><Where /><MessagingPage onOpenTab={openTab} /></MemoryRouter></LocaleProvider>);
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
  m.teams.mockResolvedValue([{ id: "default", enabled: true, configured: false }]);
  m.tgLocal.mockResolvedValue({ bot_token: null, chat_id: null });
  m.tgServer.mockResolvedValue({ has_token: false });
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
    expect(within(tg).queryByRole("button")).toBeNull();
  });

  it("does not count an unbound person, a disabled system or a disabled bot", async () => {
    m.teams.mockResolvedValue([{ id: "default", enabled: false, configured: true }]);
    data.people = [{ id: "p1", display_name: "甲", external_ref: "a", preferred: "", active: true, bindings: [] }];
    data.systems = [{ id: "s1", name: "S", enabled: false, created_at: 1, line_used: 0, config: { channels: [], targets: [] } as never }];
    mount();
    for (const s of [t.itg_step_bot, t.itg_step_people, t.itg_step_system]) expect(await step(s)).toHaveAccessibleName(`${s}：${t.itg_step_todo}`);
    expect(within(await chan("Teams")).getByText(t.itg_bot_off)).toBeInTheDocument();
  });

  it("opens the place where each bot is set up", async () => {
    mount();
    fireEvent.click(within(await chan("Telegram")).getByRole("button"));
    expect(openTab).toHaveBeenCalledWith("general");
    fireEvent.click(within(await chan("Email")).getByRole("button"));
    expect(openTab).toHaveBeenCalledWith("mail");
    fireEvent.click(within(await chan("LINE")).getByRole("button"));
    expect(where()).toEqual(["/", { intakeChannel: "line" }]);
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
    m.tgServer.mockResolvedValue({ has_token: true });
    delete data.desktop;
    mount();
    expect(await screen.findByText(t.itg_managing_server("10.0.0.1:8443"))).toBeInTheDocument();
    await waitFor(async () => expect(await step(t.itg_step_bot)).toHaveAccessibleName(`${t.itg_step_bot}：${t.itg_step_done}`));
    expect(screen.queryByRole("listitem", { name: new RegExp(`^${t.itg_step_api}`) })).toBeNull();
    expect(m.tgLocal).not.toHaveBeenCalled();
    fireEvent.click(within(await chan("Email")).getByRole("button"));
    expect(where()).toEqual(["/", { intakeChannel: "mail" }]);
  });

  it("tells members who are not administrators instead of showing errors", async () => {
    m.remote.mockReturnValue({ ...SERVER, role: "member" });
    mount();
    expect(await screen.findByText(t.itg_admin_only)).toBeInTheDocument();
    expect(m.op).not.toHaveBeenCalled();
  });
});
