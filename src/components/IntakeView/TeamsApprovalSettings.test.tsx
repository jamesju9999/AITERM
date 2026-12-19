import { act, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";

vi.mock("../../ipc/intake", () => ({ intakeTeamsDirectory: vi.fn() }));
import * as ipc from "../../ipc/intake";
import { TeamsApprovalSettings } from "./TeamsApprovalSettings";

const t = translations["zh-TW"];
const dir: ipc.IntakeTeamsDirectory = {
  channels: [
    { channel_id: "19:rev", team_name: "資訊部", channel_name: "審核", last_at: 2 },
    { channel_id: "19:unnamed@thread.skype", team_name: "", channel_name: "", last_at: 1, last_text: "VPN 連不上" },
    // Teams 一般訊息的實際樣子：有團隊名稱、沒有頻道名稱。
    { channel_id: "19:t1@thread.tacv2", team_id: "19:t1@thread.tacv2", team_name: "T1 Group", channel_name: "", last_at: 1 },
    { channel_id: "19:other@thread.tacv2", team_id: "19:t1@thread.tacv2", team_name: "T1 Group", channel_name: "", last_at: 1, last_text: "測試" },
  ],
  people: [
    { aad: "boss", user_id: "29:b", name: "張經理", personal_conv: null, last_at: 2 },
    { aad: "quiet", user_id: "", name: "李副理", personal_conv: null, last_at: 1 },
  ],
  delivery_error: null,
};

/** 用 state 包起來，設定的改變會反映回畫面，並把最新設定交給測試檢查。 */
function Harness({ start, seen }: { start: ipc.IntakeConfig; seen: (c: ipc.IntakeConfig) => void }) {
  const [cfg, setCfg] = useState(start);
  return (
    <TeamsApprovalSettings
      projectId="p1"
      cfg={cfg}
      set={(k, v) => {
        const next = { ...cfg, [k]: v };
        seen(next);
        setCfg(next);
      }}
    />
  );
}

function show(start: Partial<ipc.IntakeConfig>) {
  let last: ipc.IntakeConfig = start as ipc.IntakeConfig;
  render(<LocaleProvider><Harness start={start as ipc.IntakeConfig} seen={(c) => (last = c)} /></LocaleProvider>);
  return () => last;
}

describe("TeamsApprovalSettings", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(ipc.intakeTeamsDirectory).mockResolvedValue(dir);
  });

  it("is off by default and reads nothing until switched on", async () => {
    show({});
    await act(async () => {});
    expect(screen.getByLabelText(t.intake_approval_mode)).toHaveValue("off");
    expect(screen.queryByLabelText(t.intake_approval_channel_pick)).toBeNull();
    expect(ipc.intakeTeamsDirectory).not.toHaveBeenCalled();
  });

  it("choosing the channel mode lists the channels the bot has seen and saves the pick", async () => {
    const latest = show({});
    fireEvent.change(screen.getByLabelText(t.intake_approval_mode), { target: { value: "channel" } });
    expect(await screen.findByRole("option", { name: "資訊部 / 審核" })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: new RegExp(`^${t.intake_approval_channel_said}「VPN 連不上」`) })).toBeInTheDocument();
    // 同一個團隊的頻道要分得出來，不能都只顯示團隊名稱。
    expect(screen.getByRole("option", { name: `T1 Group / ${t.intake_approval_channel_general}` })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: new RegExp(`^T1 Group / ${t.intake_approval_channel_said}「測試」`) })).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText(t.intake_approval_channel_pick), { target: { value: "19:rev" } });
    expect(latest()).toMatchObject({ teams_approval: "channel", teams_approval_channel: "19:rev" });
    expect(ipc.intakeTeamsDirectory).toHaveBeenCalledWith("p1");
  });

  it("adds and removes approvers from people the bot knows, and warns who cannot get private cards", async () => {
    const latest = show({ teams_approval: "personal" });
    await screen.findByRole("option", { name: "張經理" });
    expect(screen.getByText(t.intake_approval_no_approvers)).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText(t.intake_approval_add), { target: { value: "quiet" } });
    fireEvent.click(screen.getByRole("button", { name: t.intake_approval_add }));
    expect(latest().teams_approvers).toEqual([{ address: "teams:quiet", name: "李副理", high_risk: false }]);
    expect(screen.getByText(t.intake_approval_unreachable.trim())).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "李副理" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_approval_remove} 李副理` }));
    expect(latest().teams_approvers).toEqual([]);
  });

  it("sets reminders, the daily summary and an escalation list", async () => {
    const latest = show({ teams_approval: "channel" });
    await screen.findByRole("option", { name: "資訊部 / 審核" });
    expect(screen.getByLabelText(t.intake_approval_remind)).toHaveValue(60);
    fireEvent.change(screen.getByLabelText(t.intake_approval_remind), { target: { value: "30" } });
    fireEvent.change(screen.getByLabelText(t.intake_approval_digest), { target: { value: "09:00" } });
    expect(screen.queryByLabelText(t.intake_approval_escalate_add)).toBeNull();
    fireEvent.change(screen.getByLabelText(t.intake_approval_escalate), { target: { value: "120" } });
    fireEvent.change(screen.getByLabelText(t.intake_approval_escalate_add), { target: { value: "boss" } });
    expect(latest()).toMatchObject({ teams_approval_remind_mins: 30, teams_approval_digest: "09:00", teams_approval_escalate_mins: 120, teams_approval_escalate_to: [{ address: "teams:boss", name: "張經理", high_risk: false }] });
  });

  it("marks who may approve high-risk actions and turns on two-person approval", async () => {
    const latest = show({ teams_approval: "channel", teams_approvers: [{ address: "teams:boss", name: "張經理", high_risk: false }] });
    await screen.findByRole("option", { name: "資訊部 / 審核" });
    fireEvent.click(screen.getByLabelText(`${t.intake_approval_high_risk} 張經理`));
    fireEvent.click(screen.getByLabelText(t.intake_approval_two_person));
    expect(latest()).toMatchObject({ teams_approvers: [{ address: "teams:boss", name: "張經理", high_risk: true }], teams_approval_two_person: true });
  });

  it("explains plainly when the connected server is too old to list channels and people", async () => {
    vi.mocked(ipc.intakeTeamsDirectory).mockRejectedValue("server 回傳錯誤：server 版本太舊，還不支援這個功能，請先升級 server");
    show({ teams_approval: "channel" });
    expect(await screen.findByText(t.intake_approval_old_server)).toBeInTheDocument();
  });

  it("shows the last delivery problem", async () => {
    vi.mocked(ipc.intakeTeamsDirectory).mockResolvedValue({ ...dir, delivery_error: "送出失敗：Bot 不在這個團隊" });
    show({ teams_approval: "channel" });
    expect(await screen.findByText(/送出失敗：Bot 不在這個團隊/)).toBeInTheDocument();
  });
});
