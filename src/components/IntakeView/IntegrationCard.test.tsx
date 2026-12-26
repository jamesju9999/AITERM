import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { PlatformOverview, PlatformSystem } from "../../ipc/integration";
import { IntegrationCard } from "./IntegrationCard";

const op = vi.hoisted(() => vi.fn());
vi.mock("../../ipc/integration", async (orig) => ({ ...(await orig<typeof import("../../ipc/integration")>()), platformOp: op }));

const t = translations["zh-TW"];
const system: PlatformSystem = {
  id: "s1", name: "發布平台", enabled: true, created_at: 1, line_used: 3,
  config: { notify: true, ask: true, converse: false, link: false, channels: ["teams", "line"], targets: ["person:alice", "ops"], rate_per_min: 30, line_monthly_cap: 10, command: "", webhook_url: "", email_answers: false, reply_timeout_secs: 120 },
};
const base = (): PlatformOverview => ({
  systems: [system],
  people: [{ id: "p1", display_name: "甲", external_ref: "alice", preferred: "", active: true, bindings: [{ person_id: "p1", channel: "line", bot: "default", address: "U1", verified_at: 1, method: "code" }] }],
  targets: [{ alias: "ops", label: "維運群組", dest: { channel: "line", bot: "default", address: "C1" } }],
  settings: { public_url: "", keep_days: 30, audit_keep_days: 365, desktop_enabled: false, desktop_lan: false, desktop_port: 8322, mail_account: "" },
  undelivered: [],
  mail_ready: false,
  desktop: { listening: false, error: null, fingerprint: null, cert_path: null },
});
let data: PlatformOverview;
let replies: Record<string, unknown>;

beforeEach(() => {
  data = base();
  replies = { candidates: { teams_channels: [{ bot: "default", id: "19:x", name: "資訊部 / 一般", last_text: "" }], teams_people: [{ bot: "default", aad: "aad-1", name: "甲" }], line_groups: [], line_channels: [{ id: "default", name: "預設" }] } };
  op.mockReset();
  op.mockImplementation((name: string) => (replies[name] instanceof Error ? Promise.reject((replies[name] as Error).message) : Promise.resolve(name === "overview" ? data : (replies[name] ?? {}))));
});
const mount = async (remote = false) => {
  render(<LocaleProvider><IntegrationCard remote={remote} accounts={[{ id: "m1", email: "desk@example.com" }]} bots={{}} onSetup={() => {}} /></LocaleProvider>);
  await screen.findByText(t.itg_systems);
};
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

describe("IntegrationCard", () => {
  it("adds a system and shows both secrets once", async () => {
    replies.system_add = { key: "aitk_K", webhook_secret: "W" };
    await mount();
    click(t.itg_system_add);
    expect(screen.getAllByRole("button", { name: t.save })[0]).toBeDisabled();
    fill(t.itg_name, "請假系統");
    fireEvent.click(within(screen.getByRole("group", { name: t.itg_channels })).getByLabelText("Telegram"));
    fireEvent.click(screen.getByLabelText(t.itg_notify));
    fill(t.itg_people_some, "alice\n\nbob");
    fireEvent.click(screen.getAllByRole("button", { name: t.save })[0]);
    expect(await screen.findByText("aitk_K")).toBeInTheDocument();
    expect(op).toHaveBeenCalledWith("system_add", { name: "請假系統", config: expect.objectContaining({ notify: true, ask: false, channels: ["telegram"], targets: ["person:alice", "person:bob"], line_monthly_cap: 0 }) });
    click(t.itg_close);
    expect(screen.queryByText("aitk_K")).toBeNull();
    expect(screen.queryByText("W")).toBeNull();
  });

  it("keeps people and groups when an existing system is edited", async () => {
    await mount();
    click(`${t.itg_edit} 發布平台`);
    expect(screen.getByLabelText(t.itg_people_some)).toHaveValue("alice");
    fireEvent.click(screen.getByLabelText(t.itg_all_people));
    fireEvent.click(screen.getAllByRole("button", { name: t.save })[0]);
    await waitFor(() => expect(op).toHaveBeenCalledWith("system_update", expect.objectContaining({ id: "s1", enabled: true, config: expect.objectContaining({ targets: ["ops", "person:*", "person:alice"] }) })));
  });

  it("asks before removing a system and shows the server's error", async () => {
    replies.system_remove = new Error("找不到這個整合系統");
    await mount();
    click(`${t.itg_remove} 發布平台`);
    expect(op).not.toHaveBeenCalledWith("system_remove", expect.anything());
    click(t.itg_remove_confirm);
    expect(await screen.findByText("找不到這個整合系統")).toBeInTheDocument();
  });

  it("links a person by code, by email and by choosing a Teams account", async () => {
    replies.person_code = { code: "AIT-ABCD-2345" };
    await mount();
    click(`${t.itg_bind} 甲`);
    click(t.itg_bind_code);
    expect(await screen.findByText("AIT-ABCD-2345")).toBeInTheDocument();
    fill(t.itg_bind_mail_ph, "a@example.com");
    click(t.itg_bind_mail);
    expect(await screen.findByText(t.itg_bind_mail_sent)).toBeInTheDocument();
    fireEvent.change(await screen.findByLabelText(t.itg_bind_teams), { target: { value: "0" } });
    await waitFor(() => expect(op).toHaveBeenCalledWith("person_teams", { id: "p1", bot: "default", aad: "aad-1" }));
  });

  it("registers a Teams channel from the list with its bot", async () => {
    await mount();
    click(t.itg_group_add);
    fill(t.itg_alias, "it-general");
    await screen.findByRole("option", { name: "資訊部 / 一般" });
    fill(t.itg_group_pick, "0");
    fireEvent.click(screen.getAllByRole("button", { name: t.save })[0]);
    await waitFor(() => expect(op).toHaveBeenCalledWith("target_save", { alias: "it-general", label: "資訊部 / 一般", channel: "teams", bot: "default", address: "19:x" }));
  });

  it("offers the local API only when this computer is in charge", async () => {
    await mount(true);
    expect(screen.queryByLabelText(t.itg_api_enable)).toBeNull();
    expect(screen.queryByLabelText(t.itg_mail_account)).toBeNull();
    expect(screen.getByText(t.itg_mail_server)).toBeInTheDocument();
  });

  it("saves the local API settings and shows how to trust it", async () => {
    replies.settings_save = { settings: { ...base().settings, desktop_enabled: true } };
    await mount();
    fireEvent.click(screen.getByLabelText(t.itg_api_enable));
    data = { ...data, settings: { ...data.settings, desktop_enabled: true }, desktop: { listening: true, error: null, fingerprint: "ab12", cert_path: "/x/cert.pem" } };
    click(t.save);
    expect(await screen.findByText("ab12")).toBeInTheDocument();
    expect(op).toHaveBeenCalledWith("settings_save", { settings: expect.objectContaining({ desktop_enabled: true, desktop_lan: false, desktop_port: 8322 }) });
  });

  it("lists undelivered events and resends one", async () => {
    data.undelivered = [{ id: "e1", integration_id: "s1", type: "question.answered", state: "failed", attempts: 9, last_error: "HTTP 500", created_at: 1 }];
    await mount();
    expect(screen.getByText(t.itg_event_failed)).toBeInTheDocument();
    click(`${t.itg_resend} e1`);
    await waitFor(() => expect(op).toHaveBeenCalledWith("event_resend", { id: "e1" }));
  });

  it("keeps the open activity log up to date after a change", async () => {
    replies.audit = [];
    await mount();
    const log = screen.getByText(t.itg_audit).closest("details")!;
    log.open = true;
    fireEvent(log, new Event("toggle"));
    expect(await screen.findByText(t.itg_audit_none)).toBeInTheDocument();
    replies.audit = [{ ts: 1, integration_id: "", actor: "本機", action: "person.disable", target: "p1", detail: "" }];
    data = base(); // 每次載入都是新的物件
    click(`${t.itg_disable} 甲`);
    expect(await screen.findByText("person.disable")).toBeInTheDocument();
  });
});
