import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeTeamsMember, IntakeTeamsTeam } from "../../ipc/intake";
import { TeamsMemberPicker } from "./TeamsMemberPicker";

vi.mock("../../ipc/intake", () => ({ intakeTeamsMembers: vi.fn(), intakeSendersImportApply: vi.fn() }));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];
const m = (id: string, name: string, over: Partial<IntakeTeamsMember> = {}): IntakeTeamsMember => ({ address: `teams:${id}`, name, guest: false, added: false, other_project: null, ...over });
const team = (id: string, members: IntakeTeamsMember[], over: Partial<IntakeTeamsTeam> = {}): IntakeTeamsTeam => ({ id, name: `團隊 ${id}`, members, truncated: false, error: null, ...over });
const T1 = team("t1", [m("a", "王小明"), m("b", "李大華"), m("c", "已加入者", { added: true }), m("d", "別專案者", { other_project: "專案乙" }), m("e", "外部來賓", { guest: true })]);

const onAdded = vi.fn();
const box = (name: RegExp) => screen.getByRole("checkbox", { name });
const addButton = (n: number) => screen.getByRole("button", { name: t.intake_pick_add(n) });
async function openPicker() {
  render(<LocaleProvider><TeamsMemberPicker projectId="p1" onAdded={onAdded} /></LocaleProvider>);
  fireEvent.click(screen.getByRole("button", { name: t.intake_pick_open }));
  await waitFor(() => expect(screen.queryByText(t.intake_pick_loading)).toBeNull());
}
const sent = () => {
  const b64 = vi.mocked(ipc.intakeSendersImportApply).mock.calls[0][1];
  return JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(b64), (c) => c.charCodeAt(0)))).senders;
};

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(ipc.intakeTeamsMembers).mockResolvedValue([T1]);
  vi.mocked(ipc.intakeSendersImportApply).mockResolvedValue({ preview: { added: [], updated: [], unchanged: 0, removed: [], loosened: [], errors: [] }, released: 0 });
});

describe("TeamsMemberPicker", () => {
  it("starts with nobody picked and cannot pick people who are already covered", async () => {
    await openPicker();
    expect(addButton(0)).toBeDisabled();
    expect(box(/已加入者/)).toBeDisabled();
    expect(box(/別專案者/)).toBeDisabled();
    expect(screen.getByText(t.intake_pick_conflict("專案乙"))).toBeInTheDocument();
  });

  it("select all skips guests, and adds everyone as external with their names", async () => {
    await openPicker();
    fireEvent.click(box(/全選/));
    expect(box(/外部來賓/)).not.toBeChecked();
    fireEvent.click(addButton(2));
    await waitFor(() => expect(onAdded).toHaveBeenCalledWith(["teams:a", "teams:b"]));
    expect(sent()).toEqual([
      { address: "teams:a", level: "external", label: "王小明", skip_auth: false },
      { address: "teams:b", level: "external", label: "李大華", skip_auth: false },
    ]);
    expect(ipc.intakeSendersImportApply).toHaveBeenCalledWith("p1", expect.any(String), "merge", false);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent(t.intake_pick_done(2, 0));
  });

  it("select all only covers the names being searched, and internal is sent as confirmed", async () => {
    await openPicker();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "李" } });
    fireEvent.click(box(/全選/));
    fireEvent.change(screen.getByLabelText(t.intake_pick_level), { target: { value: "internal" } });
    fireEvent.click(addButton(1));
    await waitFor(() => expect(onAdded).toHaveBeenCalledWith(["teams:b"]));
    expect(sent()[0].level).toBe("internal");
    expect(vi.mocked(ipc.intakeSendersImportApply).mock.calls[0][3]).toBe(true);
  });

  it("switching team drops the picks made in the other team", async () => {
    vi.mocked(ipc.intakeTeamsMembers).mockResolvedValue([T1, team("t2", [m("z", "趙六")])]);
    await openPicker();
    fireEvent.click(box(/王小明/));
    fireEvent.change(screen.getByLabelText(t.intake_pick_team), { target: { value: "t2" } });
    expect(within(screen.getByRole("list")).getAllByRole("checkbox")).toHaveLength(1);
    expect(addButton(0)).toBeDisabled();
  });

  it("opens on a readable team and says why another one cannot be read", async () => {
    vi.mocked(ipc.intakeTeamsMembers).mockResolvedValue([team("bad", [], { error: "403" }), T1]);
    await openPicker();
    expect(box(/王小明/)).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText(t.intake_pick_team), { target: { value: "bad" } });
    expect(screen.getByRole("alert")).toHaveTextContent(t.intake_pick_team_error("403"));
  });

  it("explains what to do when no team is known or the server is too old", async () => {
    vi.mocked(ipc.intakeTeamsMembers).mockResolvedValueOnce([]);
    await openPicker();
    expect(screen.getByText(t.intake_pick_no_team)).toBeInTheDocument();
    vi.mocked(ipc.intakeTeamsMembers).mockRejectedValueOnce("server 版本太舊，還不支援這個功能，請先升級 server");
    fireEvent.click(screen.getByRole("button", { name: t.intake_pick_open }));
    expect(await screen.findByRole("alert")).toHaveTextContent(t.intake_pick_old_server);
  });

  it("keeps the picks when adding fails", async () => {
    vi.mocked(ipc.intakeSendersImportApply).mockRejectedValue("寫入失敗");
    await openPicker();
    fireEvent.click(box(/王小明/));
    fireEvent.click(addButton(1));
    expect(await screen.findByRole("alert")).toHaveTextContent("寫入失敗");
    expect(box(/王小明/)).toBeChecked();
    expect(onAdded).not.toHaveBeenCalled();
  });
});
