import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { PlatformOverview, PlatformSystem } from "../../ipc/integration";
import { IntegrationCard } from "./IntegrationCard";

const op = vi.hoisted(() => vi.fn());
vi.mock("../../ipc/integration", async (orig) => ({ ...(await orig<typeof import("../../ipc/integration")>()), platformOp: op }));

vi.mock("../../ipc/testing", () => ({ getTestOverview: vi.fn(async () => ({ projects: [{ id: "p1", name: "報價" }, { id: "p2", name: "請假" }] })) }));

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
  replies = { candidates: { teams_channels: [{ bot: "default", id: "19:x", name: "資訊部 / 一般", last_text: "" }], teams_people: [{ bot: "default", aad: "aad-1", name: "甲", email: "a@x.example" }, { bot: "default", aad: "aad-2", name: "乙" }, { bot: "b2", aad: "aad-2", name: "乙" }], line_groups: [], line_channels: [{ id: "default", name: "預設" }] } };
  op.mockReset();
  op.mockImplementation((name: string) => (replies[name] instanceof Error ? Promise.reject((replies[name] as Error).message) : Promise.resolve(name === "overview" ? data : (replies[name] ?? {}))));
});
const mount = async (remote = false) => {
  render(<LocaleProvider><IntegrationCard remote={remote} addr="srv:8443" accounts={[{ id: "m1", email: "desk@example.com" }]} bots={{}} setup={{}} setupError={null} onOpenMail={() => {}} /></LocaleProvider>);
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

  it("opens the Test Center per project, only on a server", async () => {
    await mount();
    click(`${t.itg_edit} 發布平台`);
    expect(screen.queryByLabelText(t.itg_testing_allow)).toBeNull();
    cleanup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    await mount(true);
    click(`${t.itg_edit} 發布平台`);
    fireEvent.click(screen.getByLabelText(t.itg_testing_allow));
    fireEvent.click(await screen.findByLabelText("請假（p2）"));
    fill(t.itg_prompt_wish, "上版前請主管核准");
    click(t.itg_prompt_copy);
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    const text: string = writeText.mock.calls[0][0];
    for (const s of ["https://srv:8443", "請假：`p2`", "test-rounds", "integrations/questions", "`person:alice`", "`ops`（維運群組）", "上版前請主管核准"]) expect(text).toContain(s);
    fireEvent.click(screen.getAllByRole("button", { name: t.save })[0]);
    await waitFor(() => expect(op).toHaveBeenCalledWith("system_update", expect.objectContaining({ config: expect.objectContaining({ testing: true, projects: ["p2"] }) })));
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
    fireEvent.change(await screen.findByLabelText(t.itg_bind_teams), { target: { value: "aad-1" } });
    await waitFor(() => expect(op).toHaveBeenCalledWith("person_teams", { id: "p1", bot: "default", aad: "aad-1" }));
  });

  it("reads the team members when linking, and leaves out accounts that are already linked", async () => {
    data.people.push({ id: "p2", display_name: "乙", external_ref: "bob", preferred: "", active: true, bindings: [{ person_id: "p2", channel: "teams", bot: "default", address: "aad-2", verified_at: 1, method: "admin" }] });
    await mount();
    expect(op).not.toHaveBeenCalledWith("candidates", { refresh: true });
    click(`${t.itg_bind} 甲`);
    expect(await screen.findByRole("option", { name: "甲（a@x.example）" })).toBeInTheDocument();
    expect(op).toHaveBeenCalledWith("candidates", { refresh: true });
    expect(screen.queryByRole("option", { name: "乙" })).toBeNull();
  });

  it("adds several people from Teams at once, each with an employee ID", async () => {
    replies.person_save = { person: { id: "new" } };
    await mount();
    click(t.itg_import);
    fireEvent.click(await screen.findByRole("checkbox", { name: "甲（a@x.example）" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "乙" })); // 兩個 Bot 都看得到的人只列一次
    fill(`${t.itg_person_ref} 甲（a@x.example）`, "alice2");
    expect(screen.getByRole("button", { name: t.itg_import_add(2) })).toBeDisabled();
    fill(`${t.itg_person_ref} 乙`, " bob ");
    click(t.itg_import_add(2));
    expect(await screen.findByText(t.itg_import_done(2))).toBeInTheDocument();
    expect(op).toHaveBeenCalledWith("person_save", { id: null, display_name: "甲", external_ref: "alice2", preferred: "" });
    expect(op).toHaveBeenCalledWith("person_teams", { id: "new", bot: "default", aad: "aad-1" });
    expect(op).toHaveBeenCalledWith("person_save", { id: null, display_name: "乙", external_ref: "bob", preferred: "" });
    expect(op).toHaveBeenCalledWith("person_teams", { id: "new", bot: "default", aad: "aad-2" });
  });

  it("keeps going when one person fails, and does not leave that person half added", async () => {
    replies.person_save = { person: { id: "new" } };
    await mount();
    click(t.itg_import);
    fireEvent.click(await screen.findByRole("checkbox", { name: "甲（a@x.example）" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "乙" }));
    fill(`${t.itg_person_ref} 甲（a@x.example）`, "x");
    fill(`${t.itg_person_ref} 乙`, "y");
    const normal = op.getMockImplementation()!;
    op.mockImplementation((name: string, args: { aad?: string }) => (name === "person_teams" && args.aad === "aad-1" ? Promise.reject("這個帳號已經綁定其他人") : normal(name, args)));
    click(t.itg_import_add(2));
    expect(await screen.findByText("這個帳號已經綁定其他人")).toBeInTheDocument();
    expect(screen.getByText(t.itg_import_done(1))).toBeInTheDocument();
    expect(op).toHaveBeenCalledWith("person_remove", { id: "new" });
    expect(screen.getByRole("checkbox", { name: "甲（a@x.example）" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "乙" })).not.toBeChecked();
  });

  it("says why nobody is listed", async () => {
    replies.candidates = { teams_channels: [], teams_people: [], line_groups: [], line_channels: [], teams_errors: ["資訊部：403"] };
    await mount();
    click(t.itg_import);
    expect(await screen.findByText(t.itg_teams_none)).toBeInTheDocument();
    expect(screen.getByText(/資訊部：403/)).toBeInTheDocument();
  });

  it("finds a person by name or email", async () => {
    await mount();
    click(t.itg_import);
    await screen.findByRole("checkbox", { name: "乙" });
    fill(t.itg_import_search, "A@X");
    expect(screen.getByRole("checkbox", { name: "甲（a@x.example）" })).toBeInTheDocument();
    expect(screen.queryByRole("checkbox", { name: "乙" })).toBeNull();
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
