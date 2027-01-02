import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ServerProjectsCard } from "./ServerProjectsCard";
import { ServerMembersCard } from "./ServerMembersCard";
import { TelegramDetect } from "./TelegramDetect";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";

vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeProjects: vi.fn(),
  intakeServerProjectCreate: vi.fn(),
  intakeServerProjectRename: vi.fn(),
  intakeServerProjectDelete: vi.fn(),
  intakeServerMembers: vi.fn(),
  intakeServerMemberInvite: vi.fn(),
  intakeServerMemberRevoke: vi.fn(),
  intakeServerTelegramDetect: vi.fn(),
  intakeServerTelegramChats: vi.fn(),
}));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];
const proj = (id: string, name: string) => ({ id, name, repo_dir: null, open_count: 0, total: 0, enabled: true });
const wrap = (ui: React.ReactNode) => render(<LocaleProvider>{ui}</LocaleProvider>);

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [proj("p1", "範例科技")], unassigned: 0, legacy_settings: false });
});

describe("ServerProjectsCard", () => {
  it("adds a project with its work folder and tells the page to reload", async () => {
    vi.mocked(ipc.intakeServerProjectCreate).mockResolvedValue({ id: "p2", name: "新專案", work_dir: "/srv/w" });
    const onChanged = vi.fn();
    wrap(<ServerProjectsCard onError={vi.fn()} onChanged={onChanged} />);
    expect(await screen.findByText("範例科技")).toBeInTheDocument();
    const add = screen.getByRole("button", { name: t.intake_srv_project_add });
    expect(add, "名稱空白不能新增").toBeDisabled();
    const [name, dir] = screen.getAllByRole("textbox");
    fireEvent.change(name, { target: { value: " 新專案 " } });
    fireEvent.change(dir, { target: { value: "/srv/w" } });
    fireEvent.click(add);
    await waitFor(() => expect(ipc.intakeServerProjectCreate).toHaveBeenCalledWith("新專案", "/srv/w"));
    await waitFor(() => expect(onChanged).toHaveBeenCalled());
  });

  it("renames in place and deletes only after a second, explicit confirmation", async () => {
    vi.mocked(ipc.intakeServerProjectRename).mockResolvedValue(undefined);
    vi.mocked(ipc.intakeServerProjectDelete).mockResolvedValue(undefined);
    wrap(<ServerProjectsCard onError={vi.fn()} onChanged={vi.fn()} />);
    await screen.findByText("範例科技");
    fireEvent.click(screen.getByRole("button", { name: t.intake_srv_rename }));
    fireEvent.change(screen.getByDisplayValue("範例科技"), { target: { value: "改名後" } });
    fireEvent.click(screen.getByRole("button", { name: t.save }));
    await waitFor(() => expect(ipc.intakeServerProjectRename).toHaveBeenCalledWith("p1", "改名後"));

    // 改名送出後畫面還要一下才離開編輯狀態。
    const del = await screen.findByRole("button", { name: t.intake_srv_project_delete });
    await waitFor(() => expect(del).toBeEnabled());
    fireEvent.click(del);
    expect(ipc.intakeServerProjectDelete, "第一下只是要求確認").not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("無法復原");
    fireEvent.click(screen.getByRole("button", { name: t.intake_srv_project_delete_confirm }));
    await waitFor(() => expect(ipc.intakeServerProjectDelete).toHaveBeenCalledWith("p1"));
  });

  it("shows the server's refusal instead of swallowing it", async () => {
    vi.mocked(ipc.intakeServerProjectCreate).mockRejectedValue("admin only");
    const onError = vi.fn();
    wrap(<ServerProjectsCard onError={onError} onChanged={vi.fn()} />);
    await screen.findByText("範例科技");
    fireEvent.change(screen.getAllByRole("textbox")[0], { target: { value: "x" } });
    fireEvent.click(screen.getByRole("button", { name: t.intake_srv_project_add }));
    await waitFor(() => expect(onError).toHaveBeenCalledWith("admin only"));
  });
});

describe("ServerMembersCard", () => {
  const members = [
    { id: "m1", name: "小華", role: "admin" as const, created_at: 1, revoked_at: null },
    { id: "m2", name: "小明", role: "member" as const, created_at: 2, revoked_at: null },
    { id: "m3", name: "離職的人", role: "member" as const, created_at: 3, revoked_at: 99 },
  ];

  it("lists members, marks revoked ones and revokes only after confirmation", async () => {
    vi.mocked(ipc.intakeServerMembers).mockResolvedValue(members);
    vi.mocked(ipc.intakeServerMemberRevoke).mockResolvedValue(undefined);
    wrap(<ServerMembersCard onError={vi.fn()} />);
    expect(await screen.findByText("小明")).toBeInTheDocument();
    expect(screen.getByText(t.intake_srv_member_revoked)).toBeInTheDocument();
    const revokes = screen.getAllByRole("button", { name: t.intake_srv_member_revoke });
    expect(revokes, "已撤銷的人沒有撤銷鈕").toHaveLength(2);
    fireEvent.click(revokes[1]);
    expect(ipc.intakeServerMemberRevoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: t.intake_srv_member_revoke_confirm }));
    await waitFor(() => expect(ipc.intakeServerMemberRevoke).toHaveBeenCalledWith("m2"));
  });

  it("creates an invite and shows the address and code with the one-time warning; copy puts both on the clipboard", async () => {
    vi.mocked(ipc.intakeServerMembers).mockResolvedValue(members);
    vi.mocked(ipc.intakeServerMemberInvite).mockResolvedValue({ code: "ABCD-EFGH", expires_at: 9, address: "intake.example.com:8443" });
    const writeText = vi.fn(() => Promise.resolve());
    Object.assign(navigator, { clipboard: { writeText } });
    wrap(<ServerMembersCard onError={vi.fn()} />);
    await screen.findByText("小明");
    const make = screen.getByRole("button", { name: t.intake_srv_invite_make });
    expect(make, "沒填名稱不能發").toBeDisabled();
    fireEvent.change(screen.getByLabelText(t.intake_srv_invite_name), { target: { value: " 新人 " } });
    fireEvent.change(screen.getByLabelText(t.intake_srv_invite_role), { target: { value: "admin" } });
    fireEvent.click(make);
    await waitFor(() => expect(ipc.intakeServerMemberInvite).toHaveBeenCalledWith("新人", "admin"));
    expect(await screen.findByText("ABCD-EFGH")).toBeInTheDocument();
    expect(screen.getByText("intake.example.com:8443")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("15 分鐘內有效");
    fireEvent.click(screen.getByRole("button", { name: t.intake_srv_invite_copy }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(expect.stringContaining("ABCD-EFGH")));
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("intake.example.com:8443"));
  });
});

describe("TelegramDetect", () => {
  beforeEach(() => vi.useFakeTimers({ shouldAdvanceTime: true }));
  afterEach(() => vi.useRealTimers());

  it("is disabled until a bot token exists", () => {
    wrap(<TelegramDetect hasToken={false} onPick={vi.fn()} onError={vi.fn()} />);
    expect(screen.getByRole("button", { name: t.intake_srv_tg_detect })).toBeDisabled();
  });

  it("opens the window, lists chats as they appear and fills the owner id on click; stops polling when the window ends", async () => {
    vi.mocked(ipc.intakeServerTelegramDetect).mockResolvedValue({ remaining_secs: 300, chats: [] });
    vi.mocked(ipc.intakeServerTelegramChats)
      .mockResolvedValueOnce({ remaining_secs: 298, chats: [] })
      .mockResolvedValueOnce({ remaining_secs: 296, chats: [{ id: -100555, name: "客服群", kind: "supergroup", last_at: 1 }, { id: 777, name: "小美 王", kind: "private", last_at: 2 }] })
      .mockResolvedValue({ remaining_secs: 0, chats: [{ id: 777, name: "小美 王", kind: "private", last_at: 2 }] });
    const onPick = vi.fn();
    wrap(<TelegramDetect hasToken onPick={onPick} onError={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: t.intake_srv_tg_detect }));
    expect(await screen.findByText(t.intake_srv_tg_detect_hint)).toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(4100); });
    expect(await screen.findByText("客服群")).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: t.intake_srv_tg_use_owner })[0]);
    expect(onPick).toHaveBeenCalledWith("-100555");
    await act(async () => { await vi.advanceTimersByTimeAsync(2100); });
    const calls = vi.mocked(ipc.intakeServerTelegramChats).mock.calls.length;
    await act(async () => { await vi.advanceTimersByTimeAsync(10000); });
    expect(vi.mocked(ipc.intakeServerTelegramChats).mock.calls.length, "偵測窗結束後不再輪詢").toBe(calls);
  });

  it("reports why detecting could not start", async () => {
    vi.mocked(ipc.intakeServerTelegramDetect).mockRejectedValue("請先設定機器人金鑰");
    const onError = vi.fn();
    wrap(<TelegramDetect hasToken onPick={vi.fn()} onError={onError} />);
    fireEvent.click(screen.getByRole("button", { name: t.intake_srv_tg_detect }));
    await waitFor(() => expect(onError).toHaveBeenCalledWith("請先設定機器人金鑰"));
  });
});
