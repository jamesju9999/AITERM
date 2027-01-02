import { render, screen, waitFor, fireEvent, within, cleanup, act } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { MemoryRouter } from "react-router-dom";

const navigateMock = vi.hoisted(() => vi.fn());
vi.mock("../../ipc/autosetup", () => ({
  autosetupStatus: vi.fn(() => Promise.resolve({ view: null, has_progress: false })),
  onAutoSetupState: vi.fn(() => Promise.resolve(() => {})),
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
vi.mock("react-router-dom", async () => {
  const actual = await vi.importActual<typeof import("react-router-dom")>("react-router-dom");
  return { ...actual, useNavigate: () => navigateMock };
});
import { IntakeView } from "./index";
import { validAddress } from "../../lib/intakeAddress";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeItem } from "../../ipc/intake";

const openDialog = vi.fn();
const confirmDialog = vi.fn(() => Promise.resolve(true));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: (...a: unknown[]) => openDialog(...a), confirm: (...a: unknown[]) => (confirmDialog as unknown as (...x: unknown[]) => unknown)(...a) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));
vi.mock("../../ipc/systems", () => ({ systemsList: vi.fn(() => Promise.resolve([{ id: "sys1", name: "訂單系統", start_url: "https://x/", allowed_hosts: ["x"], mode: "autonomous", rules: [], enabled: true }])) }));
vi.mock("../../ipc/serverSystems", () => ({ listServerSystems: vi.fn(() => Promise.resolve([{ id: "ss1", name: "server 上的訂單系統" }])) }));
vi.mock("../../ipc/serverDb", () => ({
  listServerDbConns: vi.fn(() => Promise.resolve([
    { id: "c1", name: "銷售庫", db_type: "sqlite", database: "" },
    { id: "c2", name: "庫存庫", db_type: "postgresql", database: "stock" },
  ])),
  shareDbConnection: vi.fn(() => Promise.resolve({ id: "c3", name: "本機新庫", db_type: "mysql", database: "" })),
  testServerDbConn: vi.fn(() => Promise.resolve()),
  deleteServerDbConn: vi.fn(() => Promise.resolve()),
}));
vi.mock("../../ipc/db", () => ({
  dbListConnections: vi.fn(() => Promise.resolve([
    { id: "L1", name: "銷售庫", db_type: "sqlite" },
    { id: "L2", name: "本機新庫", db_type: "mysql" },
  ])),
}));
vi.mock("../../ipc/mail", () => ({ mailListAccounts: vi.fn(() => Promise.resolve([])) }));
vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeServerProjectCreate: vi.fn(),
  intakeList: vi.fn(),
  intakeCount: vi.fn(() => Promise.resolve(null)),
  intakeItem: vi.fn(),
  intakeTeamsMembers: vi.fn(() => Promise.resolve([])),
  intakeSendersImportApply: vi.fn(() => Promise.resolve({ preview: {}, released: 0 })),
  intakeLineStatus: vi.fn(() => Promise.resolve({ has_secret: false, has_token: false, port: 8321, listening: false })),
  intakeLineSetCredentials: vi.fn(() => Promise.resolve()),
  intakeLineClearCredentials: vi.fn(() => Promise.resolve()),
  intakeLineTestCredentials: vi.fn(() => Promise.resolve({ ok: true, message: "ok" })),
  intakeLineImageTest: vi.fn(() => Promise.resolve({ ok: true, message: "圖片可以從外面讀取" })),
  intakeLineChannelAdd: vi.fn(() => Promise.resolve()),
  intakeLineChannelRename: vi.fn(() => Promise.resolve()),
  intakeLineChannelSetEnabled: vi.fn(() => Promise.resolve()),
  intakeLineChannelRemove: vi.fn(() => Promise.resolve()),
  intakeLineUnknown: vi.fn(() => Promise.resolve([])),
  intakeHeldCounts: vi.fn(() => Promise.resolve({})),
  intakeLineForgetUnknown: vi.fn(() => Promise.resolve(true)),
  intakeTeamsStatus: vi.fn(() => Promise.resolve({ configured: false, has_secret: false, app_id: "", tenant_id: "", public_url: "", endpoint_url: "", port: 8321, listening: false, last_inbound_at: null, last_reject_reason: null, last_reject_at: null, reject_count: 0 })),
  intakeTeamsBots: vi.fn(() => Promise.resolve([])),
  intakeTeamsBotAdd: vi.fn(() => Promise.resolve()),
  intakeTeamsSetCredentials: vi.fn(() => Promise.resolve()),
  intakeTeamsUnknown: vi.fn(() => Promise.resolve([])),
  intakeTeamsForgetUnknown: vi.fn(() => Promise.resolve(true)),
  intakeTeamsSyncStatus: vi.fn(() => Promise.resolve({ config: { tenant: "", client_id: "", include_files: false }, login: { state: "needs_login", user_code: null, verification_uri: null, expires_at: null, message: null, error: null, error_codes: [], hint: null, at: null }, root: "/data/teams-kb", sources: [] })),
  intakeTeamsSyncAttach: vi.fn(),
  intakeProjects: vi.fn(),
  intakeAdoptLegacy: vi.fn(() => Promise.resolve()),
  intakeAssign: vi.fn(() => Promise.resolve(true)),
  intakeCopyLegacyConfig: vi.fn(() => Promise.resolve()),
  intakeRefresh: vi.fn(),
  intakeApprove: vi.fn(() => Promise.resolve(true)),
  intakeReject: vi.fn(() => Promise.resolve(true)),
  intakeDelete: vi.fn(() => Promise.resolve(true)),
  intakeUpdateDraft: vi.fn(() => Promise.resolve(true)),
  intakeSendReply: vi.fn(() => Promise.resolve()),
  intakeGetConfig: vi.fn(),
  intakeSetConfig: vi.fn(() => Promise.resolve()),
  intakeSenders: vi.fn(() => Promise.resolve([])),
  intakeUpsertSender: vi.fn(() => Promise.resolve()),
  intakeCheckFolders: vi.fn(() => Promise.resolve([])),
  intakeSetSenderLabel: vi.fn(() => Promise.resolve()),
  intakeDeleteSender: vi.fn(() => Promise.resolve(true)),
  intakeDropped: vi.fn(() => Promise.resolve([["not_allowed", 3]])),
  intakeAttachments: vi.fn(() => Promise.resolve([])),
  intakeAttachmentData: vi.fn(),
  intakeAttachmentText: vi.fn(),
  intakeReplyFiles: vi.fn(() => Promise.resolve({ supported: false, personal: false, files: [] })),
  intakeReplyFileAdd: vi.fn(() => Promise.resolve()),
  intakeReplyFileRemove: vi.fn(() => Promise.resolve()),
  intakeReplyFileData: vi.fn(() => Promise.resolve("data:image/png;base64,AA")),
  intakeRemoteStatus: vi.fn(() => Promise.resolve({ connected: false, online: false, addr: "", name: "", role: null, error: null })),
  intakeRemotePair: vi.fn(),
  intakeRemoteClaim: vi.fn(() => Promise.resolve()),
  intakeServerRunnerStatus: vi.fn(() => Promise.resolve({ settings: { claude_path: "claude", max_concurrent: 1, timeout_secs: 600, max_turns: 20 }, availability: { checked: true, available: true, version: "2.1.330 (Claude Code)", error: null }, running: 0 })),
  intakeServerRunnerApply: vi.fn((claudePath: string, maxConcurrent: number, timeoutSecs: number, maxTurns: number) => Promise.resolve({ settings: { claude_path: claudePath, max_concurrent: maxConcurrent, timeout_secs: timeoutSecs, max_turns: maxTurns }, availability: { checked: true, available: true, version: "2.1.330 (Claude Code)", error: null }, running: 0 })),
  intakeRemoteMerge: vi.fn(() => Promise.resolve()),
  intakeRemoteRefsGet: vi.fn(() => Promise.resolve({ shared: [], internal: [] })),
  intakeRemoteRefsSet: vi.fn((_p: string, shared: string[], internal: string[]) => Promise.resolve({ shared, internal })),
  intakeServerMailStatus: vi.fn(() => Promise.resolve({ settings: { smtp_host: "", smtp_port: 587, imap_host: "", imap_port: 993, username: "", from: "" }, configured: false })),
  intakeServerMailApply: vi.fn(() => Promise.resolve()),
  intakeServerAiStatus: vi.fn(() => Promise.resolve({ settings: { provider: "", model: "", base_url: "" }, configured: false })),
  intakeServerAiApply: vi.fn(() => Promise.resolve()),
  intakeServerAiLoginStart: vi.fn(() => Promise.resolve("https://claude.ai/oauth/authorize?x=1")),
  intakeServerAiLoginComplete: vi.fn(() => Promise.resolve()),
  intakeServerAiLoginBrowser: vi.fn(() => Promise.resolve()),
  intakeServerAiLogout: vi.fn(() => Promise.resolve()),
  intakeServerAiModels: vi.fn(() => Promise.resolve([])),
  intakeServerAiTest: vi.fn(() => Promise.resolve({ ok: true, ms: 120, message: "OK" })),
  intakeServerTelegramStatus: vi.fn(() => Promise.resolve({ settings: { owner_chat_id: "" }, has_token: false, listening: false, error: null })),
  intakeServerRetentionStatus: vi.fn(() => Promise.resolve({ audit_days: 365, system_days: 30 })),
  intakeServerRetentionApply: vi.fn((auditDays: number, systemDays: number) => Promise.resolve({ audit_days: auditDays, system_days: systemDays })),
  intakeServerTelegramApply: vi.fn(() => Promise.resolve()),
  intakeRemoteDisconnect: vi.fn(() => Promise.resolve()),
  intakeMcpServers: vi.fn(() => Promise.resolve([])),
  intakeMcpServerUpsert: vi.fn(() => Promise.resolve({})),
  intakeMcpServerRemove: vi.fn(() => Promise.resolve()),
  intakeMcpServerSecrets: vi.fn(() => Promise.resolve({})),
}));
import * as ipc from "../../ipc/intake";
import * as auto from "../../ipc/autosetup";
import { mailListAccounts } from "../../ipc/mail";

const t = translations["zh-TW"];

/** 設定頁改成左側導覽後，一次只顯示一個區塊：測試要先點到對應的項目。 */
async function goSec(label: string) {
  fireEvent.click(await screen.findByRole("button", { name: new RegExp(`^${label}`) }));
}
const webPort = `${t.intake_set_web_port} ${t.intake_web_port_shared}`;

function item(over: Partial<IntakeItem>): IntakeItem {
  return {
    id: "1", source: "email", sender: "bob@corp.com", sender_level: "external", subject: "壞掉了", body: "請修",
    message_id: "m", status: "pending", tab_id: null, reply_draft: null, error: null, created_at: 0, updated_at: 0,
    kind: null, snapshot_head: null, verification: null, verified: null, sender_name: null, project_id: "p1", to_addrs: null, cc_addrs: null, board_task_id: null, route_kind: null, ...over,
  };
}
const wrap = () => render(<MemoryRouter><LocaleProvider><IntakeView /></LocaleProvider></MemoryRouter>);

const P1 = { id: "p1", name: "專案一", repo_dir: "/work/one", open_count: 0, total: 0, enabled: true };
const P2 = { id: "p2", name: "專案二", repo_dir: null, open_count: 2, total: 5, enabled: false };

function cfgView(over: Partial<ipc.IntakeConfig> = {}, extra: Partial<ipc.IntakeConfigView> = {}): ipc.IntakeConfigView {
  return {
    config: {
      enabled: false, account_id: "", mode: "alias_or_tag", alias: "", tag: "[AITerm]", auth_server: "",
      internal_without_auth: false, dispatch_internal: "auto", dispatch_external: "manual",
      reply_internal_auto: true, reply_external_auto: false, rate_limit_per_hour: 10,
      verify_command: "", verify_timeout_secs: 600, telegram_enabled: false, line_enabled: false, line_port: 8321, line_auto_open: true, line_test_mode: false, line_retention_days: 30, line_push_after_secs: 600, line_group_push_max_members: 15, line_warn_pct: 80, line_stop_group_push_pct: 95, line_daily_cap_per_chat: 30, line_ack_with_button: false, line_skip_chitchat: true, line_channel: "", channel_handling: { email: "edit", telegram: "edit", line: "diagnose", web: "edit" }, reference_folders: { shared: [], internal: [] }, web_mode: "off", web_port: 8320, route: "board", system_id: "", ...over,
    },
    saved: true,
    telegram_default: false,
    ...extra,
  };
}

beforeEach(() => {
  navigateMock.mockReset();
  vi.clearAllMocks();
  try {
    localStorage.clear();
  } catch {
    /* ignore */
  }
  vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [P1, P2], unassigned: 0, legacy_settings: false });
  // clearAllMocks 不會清掉 mockResolvedValue 設過的實作，上一個測試的附圖會漏進來。
  vi.mocked(ipc.intakeAttachments).mockResolvedValue([]);
  // 點開一題時讀完整內容：預設回最近一次清單裡的那一筆（清單在測試裡本來就是完整的）。
  vi.mocked(ipc.intakeItem).mockImplementation(async (id) => {
    const results = vi.mocked(ipc.intakeList).mock.results;
    for (let k = results.length - 1; k >= 0; k--) {
      try {
        const list = (await results[k].value) as IntakeItem[];
        const hit = list.find((i) => i.id === id);
        if (hit) return hit;
      } catch {
        /* 那次載入失敗，看更早的 */
      }
    }
    return null;
  });
  vi.mocked(ipc.intakeMcpServers).mockResolvedValue([]);
  // 同理：上一個測試設成「已連線」的狀態不能漏進來。
  vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ connected: false, online: false, addr: "", name: "", role: null, error: null });
  vi.mocked(ipc.intakeServerAiStatus).mockResolvedValue({ settings: { provider: "", model: "", base_url: "" }, configured: false });
  // 設定頁的「開始使用」也會讀處理器狀態，個別測試改過的值不能漏進下一個測試。
  vi.mocked(ipc.intakeServerRunnerStatus).mockResolvedValue({ settings: { claude_path: "claude", max_concurrent: 1, timeout_secs: 600, max_turns: 20 }, availability: { checked: true, available: true, version: "2.1.330 (Claude Code)", error: null }, running: 0 });
  vi.mocked(ipc.intakeServerTelegramStatus).mockResolvedValue({ settings: { owner_chat_id: "" }, has_token: false, listening: false, error: null });
  vi.mocked(ipc.intakeServerRetentionStatus).mockResolvedValue({ audit_days: 365, system_days: 30 });
  vi.mocked(ipc.intakeServerMailStatus).mockResolvedValue({ settings: { smtp_host: "", smtp_port: 587, imap_host: "", imap_port: 993, username: "", from: "" }, configured: false });
});

describe("IntakeView", () => {
  it("a load error goes away once a later load succeeds, e.g. after re-pairing", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({})]);
    vi.mocked(ipc.intakeList).mockRejectedValueOnce("server 憑證與上次不同");
    wrap();
    expect((await screen.findByRole("alert")).textContent).toContain("憑證與上次不同");
    fireEvent.change(await screen.findByLabelText(t.intake_filter_label), { target: { value: "pending" } });
    await screen.findByText("壞掉了");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("the reload button next to the project picker picks up a project added elsewhere, even in settings", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true }));
    wrap();
    await screen.findByRole("option", { name: /專案二/ });
    expect(screen.queryByRole("option", { name: /專案三/ })).toBeNull();
    vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [P1, P2, { ...P2, id: "p3", name: "專案三" }], unassigned: 0, legacy_settings: false });
    fireEvent.click(screen.getByRole("button", { name: t.intake_settings }));
    fireEvent.click(screen.getByRole("button", { name: t.intake_reload_projects }));
    expect(await screen.findByRole("option", { name: /專案三/ })).toBeInTheDocument();
  });

  it("loads only the newest page, shows the full count, and loads more on request", async () => {
    // 畫面只看「回來幾筆」與「總數」，不必真的畫 200 列——那在 CI 上會超過 5 秒上限。
    const many = (n: number) => Array.from({ length: n }, (_, k) => item({ id: `i${k}`, subject: `題目${k}` }));
    vi.mocked(ipc.intakeList).mockImplementation((_pid, _status, limit) => Promise.resolve(many(limit === 200 ? 3 : 5)));
    vi.mocked(ipc.intakeCount).mockResolvedValue(5);
    wrap();
    await waitFor(() => expect(ipc.intakeList).toHaveBeenCalledWith("p1", undefined, 200));
    expect(await screen.findByText(t.intake_list_title_partial.replace("{shown}", "3").replace("{n}", "5"))).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: t.intake_load_more }));
    await waitFor(() => expect(ipc.intakeList).toHaveBeenCalledWith("p1", undefined, 400));
    expect(await screen.findByText(t.intake_list_title.replace("{n}", "5"))).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: t.intake_load_more })).toBeNull();
  });

  it("against an older server without a count it still offers more when a full page came back", async () => {
    vi.mocked(ipc.intakeList).mockImplementation((_pid, _status, limit) => Promise.resolve(Array.from({ length: limit ?? 1 }, (_, k) => item({ id: `i${k}` }))));
    vi.mocked(ipc.intakeCount).mockResolvedValue(null);
    wrap();
    // 這裡一定要滿 200 列；用文字找，byRole 會逐一計算每一列的無障礙名稱，很慢。
    expect((await screen.findByText(t.intake_load_more)).closest("button")).toBeInTheDocument();
  });

  it("the detail shows the full question and draft even though the list only carried a summary", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", body: "開頭…", reply_draft: "草稿開頭…" })]);
    vi.mocked(ipc.intakeItem).mockResolvedValue(item({ status: "draft", body: "完整的問題內文", reply_draft: "完整的草稿" }));
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(await screen.findByText("完整的問題內文")).toBeInTheDocument();
    expect(ipc.intakeItem).toHaveBeenCalledWith("1");
    expect(screen.queryByText("開頭…")).toBeNull();
    expect((document.querySelector(".intake__draft") as HTMLTextAreaElement).value).toBe("完整的草稿");
  });

  it("lists items with their status and lets a pending one be dispatched", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({})]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    fireEvent.click(await screen.findByText(t.intake_action_approve));
    await waitFor(() => expect(ipc.intakeApprove).toHaveBeenCalledWith("1"));
  });

  it("an item sent to the board says so and shows the card id", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "on_board", kind: "code_change", board_task_id: "abcdef12-3456" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(await screen.findByText(`${t.intake_on_board_note}（abcdef12）`)).toBeTruthy();
    expect(screen.getAllByText(t.intake_status_on_board).length).toBeGreaterThan(0);
  });

  it("an item sent to the agent canvas says so instead of mentioning the board", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "on_board", kind: "code_change", board_task_id: "abcdef12-3456", route_kind: "canvas_bug" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(await screen.findByText(`${t.intake_on_canvas_note}（abcdef12）`)).toBeTruthy();
    expect(screen.getAllByText(t.intake_status_on_canvas).length).toBeGreaterThan(0);
    expect(screen.queryByText(t.intake_status_on_board)).toBeNull();
  });

  it("names who asked, with their level, in both the list and the detail", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ sender: "bob@corp.com", sender_level: "external" })]);
    wrap();
    const row = await screen.findByText(`${t.intake_asker}：bob@corp.com · ${t.intake_level_external}`);
    fireEvent.click(row);
    expect(await screen.findByText("bob@corp.com", { selector: "strong" })).toBeTruthy();
    expect(screen.getAllByText(t.intake_level_external).length).toBeGreaterThan(0);
  });

  it("tells who else will get the reply (other recipients and Cc), and says nothing when there are none", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ to_addrs: "me@x.com\nalice@corp.com\nbob@corp.com", cc_addrs: "carol@corp.com" })]);
    wrap();
    fireEvent.click(await screen.findByText(`${t.intake_asker}：bob@corp.com · ${t.intake_level_external}`));
    expect(await screen.findByText(/回信也會寄給：me@x.com、alice@corp.com；副本：carol@corp.com/)).toBeTruthy();
  });

  it("shows no recipients line for a question with only the asker", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ to_addrs: "bob@corp.com", cc_addrs: "" })]);
    wrap();
    fireEvent.click(await screen.findByText(`${t.intake_asker}：bob@corp.com · ${t.intake_level_external}`));
    await screen.findByText("bob@corp.com", { selector: "strong" });
    expect(screen.queryByText(new RegExp(t.intake_reply_all))).toBeNull();
  });

  it("shows the display name first, with the address beside it", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ sender_name: "王小明" })]);
    wrap();
    const row = await screen.findByText(`${t.intake_asker}：王小明 <bob@corp.com> · ${t.intake_level_external}`);
    fireEvent.click(row);
    expect(await screen.findByText("王小明", { selector: "strong" })).toBeTruthy();
    expect(screen.getByText("bob@corp.com", { selector: ".intake__asker .intake__meta" })).toBeTruthy();
  });

  it("delete needs a second click, and is not offered while the item is running", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", reply_draft: "x" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    fireEvent.click(await screen.findByText(t.intake_action_delete));
    expect(ipc.intakeDelete).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByText(t.intake_action_delete_confirm));
    await waitFor(() => expect(ipc.intakeDelete).toHaveBeenCalledWith("1"));
  });

  it("the list row has its own delete button, also two-step, without selecting the row", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", reply_draft: "x" })]);
    wrap();
    const del = await screen.findByLabelText(t.intake_action_delete);
    fireEvent.click(del);
    expect(ipc.intakeDelete).not.toHaveBeenCalled();
    expect(screen.queryByText("請修")).toBeNull(); // 沒有因為點刪除而選取該列
    fireEvent.click(await screen.findByText(t.intake_action_delete_confirm));
    await waitFor(() => expect(ipc.intakeDelete).toHaveBeenCalledWith("1"));
  });

  it("each list row shows when the question arrived", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ created_at: 1762396459 })]);
    const { container } = wrap();
    await screen.findByText("壞掉了");
    const time = container.querySelector(".intake__row time") as HTMLTimeElement;
    expect(time.dateTime).toBe(new Date(1762396459 * 1000).toISOString());
    expect(time.textContent).toMatch(/\d/);
  });

  it("each flow step carries a tooltip saying what it is and where this question stands", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "running" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    const steps = await screen.findAllByRole("tooltip");
    expect(steps).toHaveLength(6);
    const answer = steps[3];
    expect(answer).toHaveTextContent(t.intake_flow_answer);
    expect(answer).toHaveTextContent(t.intake_flow_desc_answer);
    expect(answer).toHaveTextContent(t.intake_flow_state_current);
    expect(steps[0]).toHaveTextContent(t.intake_flow_state_done);
    expect(steps[5]).toHaveTextContent(t.intake_flow_state_todo);
  });

  it("a running item cannot be deleted", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "running" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    await screen.findByText("請修");
    expect(screen.queryByText(t.intake_action_delete)).toBeNull();
  });

  it("does not offer dispatch for an item that is already running", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "running" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    await screen.findByText("請修");
    expect(screen.queryByText(t.intake_action_approve)).toBeNull();
  });

  it("sends the edited draft: saves it first, then sends", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", reply_draft: "舊答案" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    const box = (await screen.findByDisplayValue("舊答案")) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "新答案" } });
    fireEvent.click(screen.getByText(t.intake_action_send));
    await waitFor(() => expect(ipc.intakeSendReply).toHaveBeenCalledWith("1"));
    expect(ipc.intakeUpdateDraft).toHaveBeenCalledWith("1", "新答案");
    const order = [
      vi.mocked(ipc.intakeUpdateDraft).mock.invocationCallOrder[0],
      vi.mocked(ipc.intakeSendReply).mock.invocationCallOrder[0],
    ];
    expect(order[0]).toBeLessThan(order[1]);
  });

  it("a sent (done) reply is shown rendered and cannot be edited", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "done", reply_draft: "**已寄**" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(await screen.findByText("已寄", { selector: "strong" })).toBeTruthy();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByText(t.intake_action_send)).toBeNull();
  });

  it("a draft can be previewed as rendered Markdown without losing the edit", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", reply_draft: "**重點**" })]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(((await screen.findByDisplayValue("**重點**")) as HTMLTextAreaElement).readOnly).toBe(false);
    fireEvent.click(screen.getByText(t.intake_preview));
    expect(await screen.findByText("重點", { selector: "strong" })).toBeTruthy();
    fireEvent.click(screen.getByText(t.intake_edit));
    expect(await screen.findByDisplayValue("**重點**")).toBeTruthy();
  });

  it("surfaces a backend failure instead of swallowing it", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", reply_draft: "x" })]);
    vi.mocked(ipc.intakeSendReply).mockRejectedValue(new Error("SMTP 認證失敗"));
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    fireEvent.click(await screen.findByText(t.intake_action_send));
    expect(await screen.findByRole("alert")).toHaveTextContent("SMTP 認證失敗");
  });

  it("shows the images the sender attached, and says so when one cannot be loaded", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({})]);
    vi.mocked(ipc.intakeAttachments).mockResolvedValue([
      { id: "a1", item_id: "1", filename: "1-shot.png", path: "/x/1-shot.png", mime: "image/png", size: 10 },
      { id: "a2", item_id: "1", filename: "2-bad.png", path: "/x/2-bad.png", mime: "image/png", size: 10 },
    ]);
    vi.mocked(ipc.intakeAttachmentData).mockImplementation((id) =>
      id === "a1" ? Promise.resolve("data:image/png;base64,AAAA") : Promise.reject(new Error("gone")),
    );
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    const img = (await screen.findByAltText("1-shot.png")) as HTMLImageElement;
    expect(img.src).toBe("data:image/png;base64,AAAA");
    expect(await screen.findByText(t.intake_attachment_failed)).toBeInTheDocument();
    expect(screen.getByText(t.intake_attachments.replace("{n}", "2"))).toBeInTheDocument();
  });

  it("clicking a thumbnail opens it enlarged; Esc and the close button dismiss it", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({})]);
    vi.mocked(ipc.intakeAttachments).mockResolvedValue([
      { id: "a1", item_id: "1", filename: "1-shot.png", path: "/x/1-shot.png", mime: "image/png", size: 10 },
    ]);
    vi.mocked(ipc.intakeAttachmentData).mockResolvedValue("data:image/png;base64,AAAA");
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.click(await screen.findByTitle("1-shot.png"));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,AAAA");
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    fireEvent.click(await screen.findByTitle("1-shot.png"));
    fireEvent.click(await screen.findByLabelText(t.intake_image_close));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("lists non-image attachments with name and size, loads image data only for images, and previews text files", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({})]);
    vi.mocked(ipc.intakeAttachments).mockResolvedValue([
      { id: "i1", item_id: "1", filename: "1-shot.png", path: "/x/1-shot.png", mime: "image/png", size: 10 },
      { id: "f1", item_id: "1", filename: "2-server.log", path: "/x/2-server.log", mime: "text/plain", size: 2048 },
      { id: "f2", item_id: "1", filename: "3-report.pdf", path: "/x/3-report.pdf", mime: "application/octet-stream", size: 3 * 1024 * 1024 },
    ]);
    vi.mocked(ipc.intakeAttachmentData).mockResolvedValue("data:image/png;base64,AAAA");
    vi.mocked(ipc.intakeAttachmentText).mockResolvedValue("ERROR boom\n密碼錯誤");
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(await screen.findByText("2-server.log")).toBeInTheDocument();
    expect(screen.getByText("3-report.pdf")).toBeInTheDocument();
    expect(screen.getByText("2.0 KB")).toBeInTheDocument();
    expect(screen.getByText("3.0 MB")).toBeInTheDocument();
    expect(screen.getByText(t.intake_attachments.replace("{n}", "3"))).toBeInTheDocument();
    await screen.findByAltText("1-shot.png");
    expect(ipc.intakeAttachmentData).toHaveBeenCalledTimes(1);
    expect(ipc.intakeAttachmentData).toHaveBeenCalledWith("i1");
    // 只有純文字有預覽鈕；pdf 沒有。
    const previews = screen.getAllByText(t.intake_file_preview);
    expect(previews).toHaveLength(1);
    fireEvent.click(previews[0]);
    expect(await screen.findByText(/ERROR boom/)).toBeInTheDocument();
    expect(ipc.intakeAttachmentText).toHaveBeenCalledWith("f1");
    fireEvent.click(screen.getByText(t.intake_file_hide));
    await waitFor(() => expect(screen.queryByText(/ERROR boom/)).toBeNull());
  });

  it("copy path puts the file's location on the clipboard", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    vi.mocked(ipc.intakeList).mockResolvedValue([item({})]);
    vi.mocked(ipc.intakeAttachments).mockResolvedValue([
      { id: "f2", item_id: "1", filename: "3-report.pdf", path: "/x/3-report.pdf", mime: "application/octet-stream", size: 3 },
    ]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    fireEvent.click(await screen.findByText(t.intake_file_copy_path));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("/x/3-report.pdf"));
    expect(await screen.findByText(t.intake_file_copied)).toBeInTheDocument();
  });

  it("shows no image section for an item without attachments", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([item({})]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    await screen.findByText("請修");
    expect(screen.queryByText(/附圖（/)).toBeNull();
  });

  it("shows the verification report, and marks a failed one as failed", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([
      item({ status: "draft", reply_draft: "r", kind: "code_change", verified: false, verification: "測試未通過：npm test" }),
    ]);
    wrap();
    fireEvent.click(await screen.findByText("壞掉了"));
    expect(await screen.findByText("測試未通過：npm test")).toBeInTheDocument();
    expect(screen.getByText(t.intake_verify_failed)).toBeInTheDocument();
    expect(screen.queryByText(t.intake_verify_passed)).toBeNull();
    expect(screen.getByText(t.intake_kind_code_change)).toBeInTheDocument();
  });

  it("a channel can be set to 'tools': the option, its own explanation and the saved value", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    const line = (await screen.findByLabelText(`${t.intake_sec_line} ${t.intake_handling}`)) as HTMLSelectElement;
    expect(Array.from(line.options).map((o) => o.value)).toEqual(["diagnose", "tools", "edit"]);
    expect(Array.from(line.options).find((o) => o.value === "tools")?.textContent).toBe(t.intake_handling_tools);
    fireEvent.change(line, { target: { value: "tools" } });
    // 說明要講清楚：不改專案檔案、可透過 MCP 工具操作、工具與資料庫連線的權限仍然有效、外部客戶不適用。
    const hint = screen.getByText(t.intake_handling_tools_hint);
    expect(hint).toBeInTheDocument();
    expect(t.intake_handling_tools_hint).toMatch(/MCP/);
    expect(t.intake_handling_tools_hint).toMatch(/外部/);
    expect(screen.queryByText(t.intake_handling_diagnose_hint)).toBeNull();
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() =>
      expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ channel_handling: expect.objectContaining({ line: "tools" }) }), false),
    );
  });

  it("every channel tab has its own handling choice, LINE defaults to diagnose-only, and the choice is saved per channel", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    const sel = async (name: string) => (await screen.findByLabelText(`${name} ${t.intake_handling}`)) as HTMLSelectElement;
    // 信箱（預設分頁）：可改檔案
    expect((await sel(t.intake_sec_mailbox)).value).toBe("edit");
    expect(screen.getByText(t.intake_handling_edit_hint)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    const line = await sel(t.intake_sec_line);
    expect(line.value).toBe("diagnose");
    expect(screen.getByText(t.intake_handling_diagnose_hint)).toBeInTheDocument();
    fireEvent.change(line, { target: { value: "edit" } });
    expect(screen.getByText(t.intake_handling_edit_hint)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_telegram) }));
    fireEvent.change(await sel(t.intake_sec_telegram), { target: { value: "diagnose" } });
    fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_web) }));
    expect((await sel(t.intake_sec_web)).value).toBe("edit");
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() =>
      expect(ipc.intakeSetConfig).toHaveBeenCalledWith(
        "p1",
        expect.objectContaining({ channel_handling: { email: "edit", telegram: "diagnose", line: "edit", web: "edit" } }),
        false,
      ),
    );
  });

  it("a bare LINE userId can be pasted into the allowlist without the line: prefix", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_senders);
    const box = await screen.findByLabelText(t.intake_sender_address);
    const add = screen.getByRole("button", { name: t.intake_add });
    fireEvent.change(box, { target: { value: "Ub345e5d492c48c02a3eaa279924c52d2" } });
    expect(add).toBeEnabled();
    fireEvent.click(add);
    await waitFor(() =>
      expect(ipc.intakeUpsertSender).toHaveBeenCalledWith("p1", { address: "Ub345e5d492c48c02a3eaa279924c52d2", level: "internal", skip_auth: false }),
    );
    fireEvent.change(box, { target: { value: "Ub345e5d492c48c02a3eaa279924c52" } });
    expect(add).toBeDisabled();
  });

  it("shows how many Office files were converted, why others were not, and keeps the old wording for an older server", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true, reference_folders: { shared: ["/new", "/old"], internal: [] } }));
    const base = { exists: true, is_dir: true, readable: 1, office: 3, truncated: false };
    vi.mocked(ipc.intakeCheckFolders).mockImplementation((_p, paths) =>
      Promise.resolve(paths.map((path) => (path === "/new" ? { ...base, path, converted: 1, failed: [{ file: "舊.ppt", reason: "請另存成 pptx" }] } : { ...base, path }))),
    );
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_refs);
    const list = screen.getByRole("list", { name: `${t.intake_refs_shared_label} ${t.intake_refs}` });
    expect(await within(list).findByText(new RegExp(t.intake_refs_converted(1)))).toBeInTheDocument();
    expect(within(list).getByText(new RegExp(t.intake_refs_pending(1)))).toBeInTheDocument();
    fireEvent.click(within(list).getByText(t.intake_refs_failed(1)));
    expect(within(list).getByText("舊.ppt：請另存成 pptx")).toBeInTheDocument();
    expect(within(list).getByText(new RegExp(t.intake_refs_office(3)))).toBeInTheDocument();
  });

  it("reference folders have two lists, shared and internal-only: add, pick, remove, see whether they are usable, and save", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true, reference_folders: { shared: ["/docs/public"], internal: [] } }));
    vi.mocked(ipc.intakeCheckFolders).mockImplementation((_p, paths) =>
      Promise.resolve(
        paths.map((path) =>
          path === "/docs/public"
            ? { path, exists: true, is_dir: true, readable: 12, office: 3, truncated: false }
            : path === "/docs/notes"
              ? { path, exists: true, is_dir: true, readable: 5, office: 0, truncated: false }
              : { path, exists: false, is_dir: false, readable: 0, office: 0, truncated: false },
        ),
      ),
    );
    openDialog.mockResolvedValue("/picked/manuals");
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    // 一張卡片、兩份清單；不用切到任何管道分頁。
    await goSec(t.intake_refs);
    expect(await screen.findByRole("heading", { name: t.intake_refs })).toBeInTheDocument();
    const shared = screen.getByRole("list", { name: `${t.intake_refs_shared_label} ${t.intake_refs}` });
    const internal = screen.getByRole("list", { name: `${t.intake_refs_internal_label} ${t.intake_refs}` });
    expect(await within(shared).findByText(new RegExp(t.intake_refs_ok(12)))).toBeInTheDocument();
    expect(within(shared).getByText(new RegExp(t.intake_refs_office(3)))).toBeInTheDocument();
    // 手動輸入（Enter 或按鈕）加到「僅內部」。
    const box = screen.getByLabelText(`${t.intake_refs_internal_label} ${t.intake_refs_path}`);
    fireEvent.change(box, { target: { value: "  /docs/notes  " } });
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_refs_internal_label} ${t.intake_refs_add}` }));
    expect(await within(internal).findByText(new RegExp(t.intake_refs_ok(5)))).toBeInTheDocument();
    fireEvent.change(box, { target: { value: "/not/here" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(await within(internal).findByText(t.intake_refs_missing)).toBeInTheDocument();
    // 重複的不會再加；兩份清單互不相干。
    fireEvent.change(box, { target: { value: "/docs/notes" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(within(internal).getAllByText("/docs/notes")).toHaveLength(1);
    expect(within(shared).queryByText("/docs/notes")).toBeNull();
    // 選擇資料夾（加到共用）。
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_refs_shared_label} ${t.intake_refs_pick}` }));
    expect(await within(shared).findByText("/picked/manuals")).toBeInTheDocument();
    // 移除。
    fireEvent.click(within(internal).getByRole("button", { name: `${t.intake_remove} /not/here` }));
    await waitFor(() => expect(within(internal).queryByText("/not/here")).toBeNull());
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() =>
      expect(ipc.intakeSetConfig).toHaveBeenCalledWith(
        "p1",
        expect.objectContaining({ reference_folders: { shared: ["/docs/public", "/picked/manuals"], internal: ["/docs/notes"] } }),
        false,
      ),
    );
  });

  it("picking a folder that the user cancels adds nothing, and an empty or non-folder path is flagged", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true, reference_folders: { shared: ["/a-file.md", "/empty"], internal: [] } }));
    vi.mocked(ipc.intakeCheckFolders).mockResolvedValue([
      { path: "/a-file.md", exists: true, is_dir: false, readable: 0, office: 0, truncated: false },
      { path: "/empty", exists: true, is_dir: true, readable: 0, office: 0, truncated: true },
    ]);
    openDialog.mockResolvedValue(null);
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_refs);
    const list = await screen.findByRole("list", { name: `${t.intake_refs_shared_label} ${t.intake_refs}` });
    expect(await within(list).findByText(t.intake_refs_not_dir)).toBeInTheDocument();
    expect(within(list).getByText(new RegExp(t.intake_refs_empty))).toBeInTheDocument();
    expect(within(list).getByText(new RegExp(t.intake_refs_truncated))).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_refs_shared_label} ${t.intake_refs_pick}` }));
    await waitFor(() => expect(openDialog).toHaveBeenCalled());
    expect(within(list).getAllByRole("listitem")).toHaveLength(2);
  });

  it("shows an unsaved-changes marker after an edit and clears it once saved; LINE credentials say they are saved immediately", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true, line_enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    expect(await screen.findByText(t.intake_set_save)).toBeInTheDocument();
    expect(screen.queryByText(new RegExp(t.intake_unsaved))).toBeNull();
    await goSec(t.intake_sec_verify);
    fireEvent.change(await screen.findByLabelText(t.intake_set_verify_timeout), { target: { value: "90" } });
    expect(await screen.findByText(new RegExp(t.intake_unsaved))).toBeInTheDocument();
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() => expect(screen.queryByText(new RegExp(t.intake_unsaved))).toBeNull());
    await goSec(t.intake_sec_channels);
    fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    expect(await screen.findByText(t.intake_line_creds_note)).toBeInTheDocument();
    // 分成「連線」「接收行為」「處理方式」三組。
    for (const g of [t.intake_grp_connect, t.intake_grp_behavior, t.intake_grp_handling]) {
      expect(screen.getByRole("heading", { name: g })).toBeInTheDocument();
    }
  });

  it("each row of the question list says which channel the question came from", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([
      item({ id: "a", source: "email", subject: "信來的" }),
      item({ id: "b", source: "telegram", subject: "電報來的" }),
      item({ id: "c", source: "line", subject: "LINE來的" }),
      item({ id: "d", source: "web", subject: "表單來的" }),
    ]);
    wrap();
    const list = await screen.findByRole("list", { name: t.intake_tab });
    const rowOf = (subject: string) => within(list).getByText(subject).closest("li") as HTMLElement;
    expect(rowOf("信來的")).toHaveTextContent(t.intake_sec_mailbox);
    expect(rowOf("電報來的")).toHaveTextContent(t.intake_sec_telegram);
    expect(rowOf("LINE來的")).toHaveTextContent(t.intake_sec_line);
    expect(rowOf("表單來的")).toHaveTextContent(t.intake_sec_web);
  });

  it("settings: the dispatch target defaults to the board, explains each choice, and saves the agent canvas", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_sec_flow);
    const pick = (await screen.findByLabelText(t.intake_set_route)) as HTMLSelectElement;
    expect(pick.value).toBe("board");
    expect(screen.getByText(t.intake_route_hint_board)).toBeInTheDocument();
    fireEvent.change(pick, { target: { value: "canvas" } });
    expect(screen.getByText(t.intake_route_hint_canvas)).toBeInTheDocument();
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ route: "canvas" }), false));
  });

  it("settings: the system route asks which system to use, warns until one is chosen, and saves it", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_sec_flow);
    fireEvent.change(await screen.findByLabelText(t.intake_set_route), { target: { value: "system" } });
    expect(screen.getByText(t.intake_route_hint_system)).toBeInTheDocument();
    expect(screen.getByText(t.intake_system_required)).toBeInTheDocument();
    const pick = (await screen.findByLabelText(t.intake_set_system)) as HTMLSelectElement;
    await screen.findByText("訂單系統");
    fireEvent.change(pick, { target: { value: "sys1" } });
    expect(screen.queryByText(t.intake_system_required)).toBeNull();
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ route: "system", system_id: "sys1" }), false));
  });

  it("settings: adds an allowlist sender only with a valid address and saves config", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: false }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_senders);
    const addr = await screen.findByLabelText(t.intake_sender_address);
    const add = screen.getByText(t.intake_add) as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    fireEvent.change(addr, { target: { value: "bob@corp.com" } });
    expect(add.disabled).toBe(false);
    fireEvent.click(add);
    await waitFor(() =>
      expect(ipc.intakeUpsertSender).toHaveBeenCalledWith("p1", { address: "bob@corp.com", level: "internal", skip_auth: false }),
    );
    fireEvent.click(screen.getByLabelText(t.intake_set_enabled));
    await goSec(t.intake_sec_verify);
    fireEvent.change(screen.getByLabelText(t.intake_set_verify_command), { target: { value: "npm test" } });
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() =>
      expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ enabled: true, verify_command: "npm test" }), false),
    );
    await goSec(t.intake_senders);
    expect(screen.getByText(/not_allowed 3/)).toBeInTheDocument();
  });

  it("saving other settings keeps a test command that was approved after the page was opened", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: false }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByLabelText(t.intake_set_enabled));
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: false, verify_command: "npm test" }));
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() =>
      expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ enabled: true, verify_command: "npm test" }), false),
    );
  });

  it("web form: LAN mode warns about exposure and the port only shows when enabled", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_web) }));
    const select = (await screen.findByLabelText(t.intake_set_web)) as HTMLSelectElement;
    expect(screen.queryByLabelText(webPort)).toBeNull();
    expect(screen.queryByText(t.intake_web_lan_warning)).toBeNull();
    fireEvent.change(select, { target: { value: "local" } });
    expect(screen.getByLabelText(webPort)).toBeInTheDocument();
    expect(screen.queryByText(t.intake_web_lan_warning)).toBeNull();
    fireEvent.change(select, { target: { value: "lan" } });
    expect(screen.getByText(t.intake_web_lan_warning)).toBeInTheDocument();
  });

  it("loads the first project's questions, and switching project reloads that project's list", async () => {
    vi.mocked(ipc.intakeList).mockImplementation((pid) => Promise.resolve(pid === "p2" ? [item({ id: "9", subject: "二號專案的題目", project_id: "p2" })] : [item({})]));
    wrap();
    await screen.findByText("壞掉了");
    // 專案清單還沒載入時會先用空 id 讀一次（畫面也會先出現同一筆），專案載入後才用 p1：要等，不能同步斷言。
    await waitFor(() => expect(ipc.intakeList).toHaveBeenCalledWith("p1", undefined, 200));
    fireEvent.change(screen.getByLabelText(t.intake_project_label), { target: { value: "p2" } });
    expect(await screen.findByText("二號專案的題目")).toBeInTheDocument();
    expect(screen.queryByText("壞掉了")).toBeNull();
    expect(localStorage.getItem("aiterm.intake.project")).toBe("p2");
  });

  it("the project picker shows how many questions need attention", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    wrap();
    expect(await screen.findByRole("option", { name: "專案二 (2)" })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "專案一" })).toBeInTheDocument();
  });

  it("remembers the chosen project across visits and falls back when it no longer exists", async () => {
    localStorage.setItem("aiterm.intake.project", "gone");
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    wrap();
    await waitFor(() => expect(ipc.intakeList).toHaveBeenCalledWith("p1", undefined, 200));
    expect((screen.getByLabelText(t.intake_project_label) as HTMLSelectElement).value).toBe("p1");
  });

  it("with no project at all it says to create one instead of showing an empty queue", async () => {
    vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [], unassigned: 0, legacy_settings: false });
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    wrap();
    expect(await screen.findByText(t.intake_no_projects)).toBeInTheDocument();
    expect(screen.queryByText(t.intake_settings)).toBeNull();
  });

  it("with no project on the server an admin adds one here and lands in its settings; a member is told to ask", async () => {
    vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [], unassigned: 0, legacy_settings: false });
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    const on = { connected: true, online: true, addr: "s", name: "me", error: null } as const;
    vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ ...on, role: "member" });
    const r = wrap();
    expect(await screen.findByText(t.intake_no_projects_member)).toBeInTheDocument();
    expect(screen.queryByText(t.proj_new)).toBeNull();
    r.unmount();
    vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ ...on, role: "admin" });
    vi.mocked(ipc.intakeServerProjectCreate).mockResolvedValue({ id: P2.id, name: P2.name, work_dir: "" });
    wrap();
    fireEvent.click(await screen.findByText(t.proj_new));
    fireEvent.change(screen.getByTestId("project-create-name"), { target: { value: P2.name } });
    vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [P1, P2], unassigned: 0, legacy_settings: false });
    fireEvent.click(screen.getByTestId("project-create-submit"));
    expect(await screen.findByText(t.intake_settings_back)).toBeInTheDocument();
    expect((screen.getByLabelText(t.intake_project_label) as HTMLSelectElement).value).toBe(P2.id);
  });

  it("unassigned questions get their own view, can be moved one by one or all at once, and have no settings", async () => {
    vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [P1, P2], unassigned: 3, legacy_settings: true });
    vi.mocked(ipc.intakeList).mockResolvedValue([item({ project_id: "" })]);
    wrap();
    fireEvent.change(await screen.findByLabelText(t.intake_project_label), { target: { value: "" } });
    expect(screen.queryByText(t.intake_settings)).toBeNull();
    // 全部歸給某專案
    const adoptSelects = await screen.findAllByLabelText(t.intake_assign_pick);
    fireEvent.change(adoptSelects[0], { target: { value: "p2" } });
    fireEvent.click(screen.getByText(t.intake_adopt_all));
    await waitFor(() => expect(ipc.intakeAdoptLegacy).toHaveBeenCalledWith("p2"));
    // 單題指派
    fireEvent.click(await screen.findByText("壞掉了"));
    // 詳細內容要讀完整的一題才出現：等它的指派選單長出來。
    await waitFor(() => expect(screen.getAllByLabelText(t.intake_assign_pick).length).toBeGreaterThan(adoptSelects.length));
    const perItem = screen.getAllByLabelText(t.intake_assign_pick);
    fireEvent.change(perItem[perItem.length - 1], { target: { value: "p1" } });
    fireEvent.click(screen.getByText(t.intake_assign));
    await waitFor(() => expect(ipc.intakeAssign).toHaveBeenCalledWith("1", "p1"));
  });

  it("settings belong to the chosen project and say which one is being edited", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView());
    wrap();
    fireEvent.change(await screen.findByLabelText(t.intake_project_label), { target: { value: "p2" } });
    fireEvent.click(await screen.findByText(t.intake_settings));
    expect(await screen.findByText(t.intake_editing_project.replace("{name}", "專案二"))).toBeInTheDocument();
    expect(ipc.intakeGetConfig).toHaveBeenCalledWith("p2");
    expect(ipc.intakeSenders).toHaveBeenCalledWith("p2");
  });

  it("a conflict from the backend (same tag as another project) is shown instead of silently saved", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView());
    vi.mocked(ipc.intakeSetConfig).mockRejectedValue(new Error("與專案「專案二」衝突：主旨標籤跟另一個專案相同"));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByText(t.intake_set_save));
    expect(await screen.findByRole("alert")).toHaveTextContent("與專案「專案二」衝突");
    expect(screen.queryByText(new RegExp(t.intake_set_saved))).toBeNull();
  });

  it("does not offer copying when there are no old settings left", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({}, { saved: false }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await screen.findByText(t.intake_editing_project.replace("{name}", "專案一"));
    expect(screen.queryByText(t.intake_copy_legacy)).toBeNull();
  });

  it("refresh checks the mailbox for this project, shows how many arrived, and blocks double clicks while it runs", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    let finish!: (v: ipc.IntakeRefreshResult) => void;
    vi.mocked(ipc.intakeRefresh).mockReturnValue(new Promise((r) => (finish = r)));
    wrap();
    const btn = (await screen.findByLabelText(t.intake_refresh)) as HTMLButtonElement;
    fireEvent.click(btn);
    await waitFor(() => expect(btn.disabled).toBe(true));
    fireEvent.click(btn);
    expect(ipc.intakeRefresh).toHaveBeenCalledTimes(1);
    expect(ipc.intakeRefresh).toHaveBeenCalledWith("p1");
    finish({ polled: true, ok: true, new_items: 2, error: null });
    expect(await screen.findByText(t.intake_refresh_new.replace("{n}", "2"))).toBeInTheDocument();
    expect(btn.disabled).toBe(false);
  });

  it("refresh says so when nothing new arrived, when no mailbox is configured, and shows a failure", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    wrap();
    const btn = await screen.findByLabelText(t.intake_refresh);
    vi.mocked(ipc.intakeRefresh).mockResolvedValueOnce({ polled: true, ok: true, new_items: 0, error: null });
    fireEvent.click(btn);
    expect(await screen.findByText(t.intake_refresh_none)).toBeInTheDocument();
    vi.mocked(ipc.intakeRefresh).mockResolvedValueOnce({ polled: false, ok: true, new_items: 0, error: null });
    fireEvent.click(btn);
    expect(await screen.findByText(t.intake_refresh_reloaded)).toBeInTheDocument();
    vi.mocked(ipc.intakeRefresh).mockResolvedValueOnce({ polled: true, ok: false, new_items: 0, error: "信箱連線或收信失敗，請檢查信箱帳號設定" });
    fireEvent.click(btn);
    expect(await screen.findByRole("alert")).toHaveTextContent("信箱連線或收信失敗");
    expect(screen.queryByText(t.intake_refresh_none)).toBeNull();
  });

  it("offers to copy the pre-upgrade settings when this project has none and old settings remain, even with no unassigned questions", async () => {
    // 題目都已歸屬（unassigned 為 0），但舊設定與白名單還在：照樣要有複製入口。
    vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [P1, P2], unassigned: 0, legacy_settings: true });
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({}, { saved: false }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByText(t.intake_copy_legacy));
    await waitFor(() => expect(ipc.intakeCopyLegacyConfig).toHaveBeenCalledWith("p1"));
  });

  it("the three receiving channels live in tabs that show each one's state and switch the fields", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ account_id: "acc", telegram_enabled: true, web_mode: "off" }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    const mail = await screen.findByRole("tab", { name: new RegExp(t.intake_sec_mailbox) });
    const tg = screen.getByRole("tab", { name: new RegExp(t.intake_sec_telegram) });
    const web = screen.getByRole("tab", { name: new RegExp(t.intake_sec_web) });
    // 每個標籤帶著目前狀態
    expect(mail).toHaveTextContent(t.intake_tab_set);
    expect(tg).toHaveTextContent(t.intake_tab_on);
    expect(web).toHaveTextContent(t.intake_tab_off);
    // 預設在信箱：只有信箱的欄位
    expect(mail).toHaveAttribute("aria-selected", "true");
    expect(screen.getByLabelText(t.intake_set_account)).toBeInTheDocument();
    expect(screen.queryByLabelText(t.intake_set_web)).toBeNull();
    fireEvent.click(tg);
    expect(tg).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText(t.intake_set_tg_default)).toBeInTheDocument();
    expect(screen.queryByLabelText(t.intake_set_account)).toBeNull();
  });

  it("the LINE tab saves credentials without ever showing them back, and warns about what is missing", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
    vi.mocked(ipc.intakeLineStatus).mockResolvedValue({ has_secret: false, has_token: false, port: 8321, listening: false, usage: { limited: false, limit: null, used: null, pct: null, fetched_at: 0, warn: false, stop_group_push: false }, outbox: [], top_chats: [] });
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    const tab = await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) });
    expect(tab).toHaveTextContent(t.intake_tab_on);
    fireEvent.click(tab);
    expect(await screen.findByText(t.intake_line_need_secret)).toBeInTheDocument();
    expect(screen.getByText(/127\.0\.0\.1:8321\/line\/webhook/)).toBeInTheDocument();
    const save = screen.getByRole("button", { name: t.intake_line_save_creds });
    expect(save).toBeDisabled();
    expect(screen.queryByRole("button", { name: t.intake_line_clear_creds })).toBeNull();
    fireEvent.change(screen.getByLabelText(t.intake_line_secret), { target: { value: "sec" } });
    fireEvent.change(screen.getByLabelText(t.intake_line_token), { target: { value: "tok" } });
    vi.mocked(ipc.intakeLineStatus).mockResolvedValue({ has_secret: true, has_token: true, port: 8321, listening: true, usage: { limited: false, limit: null, used: null, pct: null, fetched_at: 0, warn: false, stop_group_push: false }, outbox: [], top_chats: [] });
    fireEvent.click(save);
    await waitFor(() => expect(ipc.intakeLineSetCredentials).toHaveBeenCalledWith("sec", "tok"));
    // 儲存後輸入框清空、改以「已儲存」提示，憑證不會回填。
    await waitFor(() => expect(screen.getByLabelText(t.intake_line_secret)).toHaveValue(""));
    expect(screen.getByLabelText(t.intake_line_secret)).toHaveAttribute("placeholder", t.intake_line_saved);
    expect(screen.queryByText(t.intake_line_need_secret)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: t.intake_line_clear_creds }));
    await waitFor(() => expect(ipc.intakeLineClearCredentials).toHaveBeenCalled());
  });

  it("the LINE tab lists sources not yet on the allowlist and adds them in one click as internal or external, or ignores them", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
    const unknown = [
      { id: "cb345e5d492c48c02a3eaa279924c52d2", kind: "group" as const, name: "範例客服群", count: 7, first_seen: 1, last_seen: 2 },
      { id: "u2222222222222222222222222222222b", kind: "user" as const, name: "", count: 1, first_seen: 1, last_seen: 1 },
    ];
    vi.mocked(ipc.intakeLineUnknown).mockResolvedValueOnce(unknown).mockResolvedValue([unknown[1]]);
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    // 在「白名單」區塊裡，不必切到 LINE 分頁。
    await goSec(t.intake_senders);
    expect(await screen.findByText("範例客服群")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: t.intake_senders })).toBeInTheDocument();
    expect(screen.getByText(`7 ${t.intake_line_times}`)).toBeInTheDocument();
    expect(screen.getByText("line:Cb345e5d492c48c02a3eaa279924c52d2")).toBeInTheDocument();
    expect(screen.getByText("line:U2222222222222222222222222222222b")).toBeInTheDocument();
    expect(screen.getByText(t.intake_line_unnamed)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_line_add_external} 範例客服群` }));
    await waitFor(() =>
      expect(ipc.intakeUpsertSender).toHaveBeenCalledWith("p1", { address: "line:cb345e5d492c48c02a3eaa279924c52d2", level: "external", skip_auth: false, label: "範例客服群" }),
    );
    await waitFor(() => expect(ipc.intakeLineForgetUnknown).toHaveBeenCalledWith("cb345e5d492c48c02a3eaa279924c52d2"));
    await waitFor(() => expect(screen.queryByText("範例客服群")).toBeNull());
    vi.mocked(ipc.intakeLineUnknown).mockResolvedValue([]);
    fireEvent.click(screen.getByRole("button", { name: new RegExp(`^${t.intake_line_ignore}`) }));
    await waitFor(() => expect(ipc.intakeLineForgetUnknown).toHaveBeenCalledWith("u2222222222222222222222222222222b"));
    // 清單空了就整塊消失。
    await waitFor(() => expect(screen.queryByText(t.intake_line_unknown)).toBeNull());
  });

  it("a sender recorded while the settings page is open shows up after pressing reload", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
    vi.mocked(ipc.intakeLineUnknown).mockResolvedValue([]);
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_senders);
    await screen.findByRole("heading", { name: t.intake_senders });
    expect(screen.queryByText("新來的客戶")).toBeNull();
    vi.mocked(ipc.intakeLineUnknown).mockResolvedValue([{ id: "u9999999999999999999999999999999a", kind: "user", name: "新來的客戶", count: 1, first_seen: 1, last_seen: 1 }]);
    fireEvent.click(screen.getByRole("button", { name: t.intake_reload_projects }));
    expect(await screen.findByText("新來的客戶")).toBeInTheDocument();
  });

  it("a source without a name can be given one while adding it, and the label is shown on the allowlist and can be changed later", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
    const group = "cb345e5d492c48c02a3eaa279924c52d2";
    vi.mocked(ipc.intakeLineUnknown).mockResolvedValue([{ id: group, kind: "group", name: "", count: 3, first_seen: 1, last_seen: 2 }]);
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    // 還沒有名稱時，加入前可以替它取一個。
    await goSec(t.intake_senders);
    const box = await screen.findByLabelText(new RegExp(`^${t.intake_sender_label} ${group}`));
    fireEvent.change(box, { target: { value: "  範例科技客服群 " } });
    fireEvent.click(screen.getByRole("button", { name: new RegExp(`^${t.intake_line_add_external}`) }));
    await waitFor(() =>
      expect(ipc.intakeUpsertSender).toHaveBeenCalledWith("p1", { address: `line:${group}`, level: "external", skip_auth: false, label: "範例科技客服群" }),
    );

    // 白名單上同時看到備註與編號；沒有備註的也能補上。
    vi.mocked(ipc.intakeSenders).mockResolvedValue([
      { address: `line:${group}`, level: "external", skip_auth: false, label: "範例科技客服群" },
      { address: "line:u2222222222222222222222222222222b", level: "internal", skip_auth: false, label: "" },
    ]);
    vi.mocked(ipc.intakeLineUnknown).mockResolvedValue([]);
    cleanup();
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_senders);
    expect(await screen.findByText("範例科技客服群")).toBeInTheDocument();
    expect(screen.getByText(new RegExp(`line:C${group.slice(1)}`))).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: new RegExp(`^${t.intake_sender_label_edit}`) }));
    const edit = screen.getByLabelText(new RegExp(`^${t.intake_sender_label} line:C`));
    fireEvent.change(edit, { target: { value: "新名字" } });
    fireEvent.keyDown(edit, { key: "Enter" });
    await waitFor(() => expect(ipc.intakeSetSenderLabel).toHaveBeenCalledWith("p1", `line:${group}`, "新名字"));
    // 沒有備註的項目顯示「加備註」。
    expect(screen.getByRole("button", { name: new RegExp(`^${t.intake_sender_label_add} line:U2222`) })).toBeInTheDocument();
    // Esc 取消，不會存。
    vi.mocked(ipc.intakeSetSenderLabel).mockClear();
    fireEvent.click(screen.getByRole("button", { name: new RegExp(`^${t.intake_sender_label_add} line:U2222`) }));
    fireEvent.keyDown(screen.getByLabelText(new RegExp(`^${t.intake_sender_label} line:U2222`)), { key: "Escape" });
    expect(ipc.intakeSetSenderLabel).not.toHaveBeenCalled();
  });

  it("the LINE tab saves the auto-open switch and the retention days", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    const retention = (await screen.findByLabelText(t.intake_line_retention)) as HTMLInputElement;
    expect(retention.value).toBe("30");
    fireEvent.change(retention, { target: { value: "7" } });
    fireEvent.click(screen.getByLabelText(t.intake_line_auto_open));
    fireEvent.click(screen.getByText(t.intake_set_save));
    await waitFor(() =>
      expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ line_retention_days: 7, line_auto_open: false }), false),
    );
  });

  describe("LINE channels", () => {
    const usage = { limited: true, limit: 200, used: 120, pct: 60, fetched_at: 1, warn: false, stop_group_push: false };
    const chan = (over: Partial<ipc.IntakeLineChannel> = {}): ipc.IntakeLineChannel => ({
      id: "default", name: "主帳號", enabled: true, has_secret: true, has_token: true, path: "/line/webhook", listening: true,
      usage, outbox: [], top_chats: [], projects: [], ...over,
    });
    const shop = (over: Partial<ipc.IntakeLineChannel> = {}) =>
      chan({ id: "shop", name: "分店帳號", path: "/line/webhook/shop", has_secret: false, has_token: false, usage: { ...usage, used: 33, limit: 500, pct: 7 }, projects: ["專案一"], ...over });
    const status = (channels: ipc.IntakeLineChannel[] | undefined): ipc.IntakeLineStatus => ({
      has_secret: true, has_token: true, port: 8321, listening: true, usage, outbox: [], top_chats: [], line_channels: channels,
    });
    async function open(channels: ipc.IntakeLineChannel[] | undefined, cfg: Partial<ipc.IntakeConfig> = {}) {
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true, ...cfg }));
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(status(channels));
      wrap();
      fireEvent.click(await screen.findByText(t.intake_settings));
      fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    }
    const card = async (name: string) => within(await screen.findByRole("group", { name }));

    it("lists the default channel and custom channels as separate cards", async () => {
      await open([chan(), shop()]);
      expect(await screen.findByRole("group", { name: "主帳號" })).toBeInTheDocument();
      expect(screen.getByRole("group", { name: "分店帳號" })).toBeInTheDocument();
      expect((await card("分店帳號")).getByText(/專案一/)).toBeInTheDocument();
    });

    it("warns when a project picked this channel but is not set to receive LINE questions", async () => {
      await open([chan(), shop({ projects: [], projects_off: ["專案一"] })]);
      const alert = (await card("分店帳號")).getByRole("alert");
      expect(alert).toHaveTextContent("專案一");
      expect(alert).toHaveTextContent(t.intake_set_line);
      expect(within(await screen.findByRole("group", { name: "主帳號" })).queryByRole("alert")).toBeNull();
    });

    describe("automatic setup picks who receives", () => {
      const url = () => fireEvent.change(screen.getByRole("dialog").querySelector("input")!, { target: { value: "https://bot.example.com" } });
      const startView = { platform: "line" as const, target: "shop", status: "running" as const, steps: [], activity: "", pause: null, facts: {}, notes: [], error: null };
      beforeEach(() => localStorage.clear());

      it("turns receiving on for the chosen project only, before starting", async () => {
        vi.mocked(auto.autosetupStart).mockClear().mockResolvedValue(startView);
        await open([chan(), shop({ projects: [] })], { line_enabled: false, line_retention_days: 9 });
        const c = await card("分店帳號");
        // 畫面上改了但還沒儲存的內容不能被順便存走。
        fireEvent.change(screen.getByLabelText(t.intake_line_retention), { target: { value: "55" } });
        vi.mocked(ipc.intakeSetConfig).mockReset().mockResolvedValue(undefined);
        fireEvent.click(c.getByRole("button", { name: t.autosetup_button }));
        expect(c.getByText(t.autosetup_line_receiver_hint)).toBeInTheDocument();
        url();
        fireEvent.click(c.getByRole("button", { name: t.autosetup_start }));
        await waitFor(() => expect(auto.autosetupStart).toHaveBeenCalled());
        expect(ipc.intakeSetConfig).toHaveBeenCalledTimes(1);
        expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ line_enabled: true, line_channel: "shop", line_retention_days: 9 }), false);
        expect(vi.mocked(ipc.intakeSetConfig).mock.invocationCallOrder[0]).toBeLessThan(vi.mocked(auto.autosetupStart).mock.invocationCallOrder[0]);
        // 手動步驟的網址跟著用剛剛填的。
        expect(c.getByText("https://bot.example.com/line/webhook/shop")).toBeInTheDocument();
        // 畫面跟著更新，之後按「儲存設定」不會蓋回去。
        expect(screen.getByLabelText(t.intake_set_line)).toBeChecked();
        expect(screen.getByLabelText(t.intake_set_line_channel)).toHaveValue("shop");
        expect(screen.getByLabelText(t.intake_line_retention)).toHaveValue(55);
      });

      it("warns when the project would move from another account, and can be left unassigned", async () => {
        vi.mocked(auto.autosetupStart).mockClear().mockResolvedValue(startView);
        await open([chan(), shop({ projects: [] })], { line_enabled: true, line_channel: "" });
        const c = await card("分店帳號");
        vi.mocked(ipc.intakeSetConfig).mockReset().mockResolvedValue(undefined);
        fireEvent.click(c.getByRole("button", { name: t.autosetup_button }));
        expect(await c.findByText(t.autosetup_line_receiver_switch.replaceAll("{name}", "主帳號"))).toBeInTheDocument();
        fireEvent.change(c.getByLabelText(t.autosetup_line_receiver), { target: { value: "" } });
        expect(c.getByText(t.autosetup_line_receiver_none_note)).toBeInTheDocument();
        url();
        fireEvent.click(c.getByRole("button", { name: t.autosetup_start }));
        await waitFor(() => expect(auto.autosetupStart).toHaveBeenCalled());
        expect(ipc.intakeSetConfig).not.toHaveBeenCalled();
      });

      it("does not ask when a project already receives this account", async () => {
        await open([chan(), shop()]);
        const c = await card("分店帳號");
        fireEvent.click(c.getByRole("button", { name: t.autosetup_button }));
        expect(c.queryByLabelText(t.autosetup_line_receiver)).toBeNull();
      });

      it("shows the full webhook address once the public URL is known, and remembers it", async () => {
        await open([chan(), shop()]);
        const c = await card("分店帳號");
        expect(c.getByText("/line/webhook/shop")).toBeInTheDocument();
        const input = c.getByLabelText(t.autosetup_public_url);
        fireEvent.change(input, { target: { value: "https://bot.example.com/" } });
        fireEvent.blur(input);
        expect(c.getByText("https://bot.example.com/line/webhook/shop")).toBeInTheDocument();
        expect(c.queryByText(t.intake_line_channel_path_note)).toBeNull();
        expect(c.getByRole("button", { name: t.intake_line_channel_copy_url })).toBeInTheDocument();
        expect(localStorage.getItem("aiterm.autosetup.publicUrl")).toBe("https://bot.example.com");
      });
    });

    it("still shows the default card when an older server sends no line_channels", async () => {
      await open(undefined);
      expect(await screen.findByRole("group", { name: t.intake_line_default_name })).toBeInTheDocument();
      expect(screen.getAllByRole("group", { name: t.intake_line_usage_title })).toHaveLength(1);
    });

    describe("add-channel panel", () => {
      const addBtn = () => screen.getByRole("button", { name: t.intake_line_channel_add_btn });
      it("shows only the add button by default, and a labelled form after clicking it", async () => {
        await open([chan()]);
        await screen.findByRole("group", { name: "主帳號" });
        expect(screen.queryByLabelText(t.intake_line_channel_new_name)).toBeNull();
        fireEvent.click(addBtn());
        expect(screen.getByLabelText(t.intake_line_channel_new_name)).toBeInTheDocument();
        expect(screen.getByRole("button", { name: t.intake_line_channel_create })).toBeDisabled();
        fireEvent.click(screen.getByRole("button", { name: t.intake_line_channel_cancel }));
        expect(screen.queryByLabelText(t.intake_line_channel_new_name)).toBeNull();
        expect(ipc.intakeLineChannelAdd).not.toHaveBeenCalled();
      });

      it("previews the webhook path from the name and lets you type a custom id", async () => {
        await open([chan()]);
        fireEvent.click(await screen.findByRole("button", { name: t.intake_line_channel_add_btn }));
        fireEvent.change(screen.getByLabelText(t.intake_line_channel_new_name), { target: { value: "Shop A" } });
        expect(screen.getByText(t.intake_line_channel_path_preview.replace("{path}", "/line/webhook/shop-a"))).toBeInTheDocument();
        expect(screen.getByRole("button", { name: t.intake_line_channel_create })).toBeEnabled();
        fireEvent.click(screen.getByText(t.intake_line_channel_advanced));
        fireEvent.change(screen.getByLabelText(t.intake_line_channel_new_id), { target: { value: "mine" } });
        expect(screen.getByText(t.intake_line_channel_path_preview.replace("{path}", "/line/webhook/mine"))).toBeInTheDocument();
      });

      it("creates with an auto-generated id, then closes the panel", async () => {
        await open([chan()]);
        fireEvent.click(await screen.findByRole("button", { name: t.intake_line_channel_add_btn }));
        fireEvent.change(screen.getByLabelText(t.intake_line_channel_new_name), { target: { value: "Shop A" } });
        fireEvent.click(screen.getByRole("button", { name: t.intake_line_channel_create }));
        await waitFor(() => expect(ipc.intakeLineChannelAdd).toHaveBeenCalledWith("shop-a", "Shop A"));
        await waitFor(() => expect(screen.queryByLabelText(t.intake_line_channel_new_name)).toBeNull());
      });

      it("creates with a custom id", async () => {
        await open([chan()]);
        fireEvent.click(await screen.findByRole("button", { name: t.intake_line_channel_add_btn }));
        fireEvent.change(screen.getByLabelText(t.intake_line_channel_new_name), { target: { value: "分店帳號" } });
        fireEvent.click(screen.getByText(t.intake_line_channel_advanced));
        fireEvent.change(screen.getByLabelText(t.intake_line_channel_new_id), { target: { value: "shop" } });
        fireEvent.click(screen.getByRole("button", { name: t.intake_line_channel_create }));
        await waitFor(() => expect(ipc.intakeLineChannelAdd).toHaveBeenCalledWith("shop", "分店帳號"));
      });

      it("shows the refusal inside the panel and keeps it open", async () => {
        vi.mocked(ipc.intakeLineChannelAdd).mockRejectedValueOnce(new Error("代號已存在"));
        await open([chan()]);
        fireEvent.click(await screen.findByRole("button", { name: t.intake_line_channel_add_btn }));
        fireEvent.change(screen.getByLabelText(t.intake_line_channel_new_name), { target: { value: "Shop A" } });
        fireEvent.click(screen.getByRole("button", { name: t.intake_line_channel_create }));
        const panel = screen.getByRole("group", { name: t.intake_line_channel_add_btn });
        expect(await within(panel).findByText(/代號已存在/)).toBeInTheDocument();
        expect(screen.getByLabelText(t.intake_line_channel_new_name)).toBeInTheDocument();
      });
    });

    describe("channel card steps and status", () => {
      const mark = (c: ReturnType<typeof within>, step: string) => c.getByText(step).closest("li")!;
      it("nothing done: credentials and project steps are todo, status is need-creds", async () => {
        await open([chan(), shop({ projects: [] })]);
        const c = await card("分店帳號");
        expect(c.getByText(t.intake_line_channel_st_need_creds)).toBeInTheDocument();
        expect(within(mark(c, t.intake_line_channel_step1_title)).getByLabelText(t.intake_line_channel_step_todo)).toBeInTheDocument();
        expect(within(mark(c, t.intake_line_channel_step3_title)).getByLabelText(t.intake_line_channel_step_todo)).toBeInTheDocument();
        expect(c.getByText(t.intake_line_channel_step3_empty)).toBeInTheDocument();
      });
      it("only credentials done: step 1 is done, step 3 still todo", async () => {
        await open([chan(), shop({ has_secret: true, has_token: true, projects: [] })]);
        const c = await card("分店帳號");
        expect(c.getByText(t.intake_line_channel_st_ready)).toBeInTheDocument();
        expect(within(mark(c, t.intake_line_channel_step1_title)).getByLabelText(t.intake_line_channel_step_done)).toBeInTheDocument();
        expect(within(mark(c, t.intake_line_channel_step3_title)).getByLabelText(t.intake_line_channel_step_todo)).toBeInTheDocument();
      });
      it("only the secret saved is not enough for step 1", async () => {
        await open([chan(), shop({ has_secret: true, has_token: false })]);
        const c = await card("分店帳號");
        expect(within(mark(c, t.intake_line_channel_step1_title)).getByLabelText(t.intake_line_channel_step_todo)).toBeInTheDocument();
      });
      it("everything done lists the projects; step 2 shows the path without a done mark", async () => {
        await open([chan(), shop({ has_secret: true, has_token: true })]);
        const c = await card("分店帳號");
        expect(within(mark(c, t.intake_line_channel_step3_title)).getByLabelText(t.intake_line_channel_step_done)).toBeInTheDocument();
        expect(c.getByText(/專案一/)).toBeInTheDocument();
        expect(c.queryByText(t.intake_line_channel_step3_empty)).toBeNull();
        const s2 = mark(c, t.intake_line_channel_step2_title);
        expect(within(s2).getByText("/line/webhook/shop")).toBeInTheDocument();
        expect(within(s2).queryByLabelText(t.intake_line_channel_step_done)).toBeNull();
        expect(within(s2).queryByLabelText(t.intake_line_channel_step_todo)).toBeNull();
      });
      it("a disabled channel is labelled disabled", async () => {
        await open([chan(), shop({ enabled: false, has_secret: true, has_token: true })]);
        const c = await card("分店帳號");
        expect(c.getByText(t.intake_line_channel_st_disabled)).toBeInTheDocument();
        expect(c.queryByText(t.intake_line_channel_st_ready)).toBeNull();
      });
    });

    it("deletes a channel after a second click", async () => {
      await open([chan(), shop({ projects: [] })]);
      const c = await card("分店帳號");
      fireEvent.click(c.getByRole("button", { name: t.intake_line_channel_delete }));
      expect(ipc.intakeLineChannelRemove).not.toHaveBeenCalled();
      fireEvent.click(c.getByRole("button", { name: t.intake_action_delete_confirm }));
      await waitFor(() => expect(ipc.intakeLineChannelRemove).toHaveBeenCalledWith("shop"));
    });

    it("shows the backend's refusal, including the project name, when deleting a channel in use", async () => {
      vi.mocked(ipc.intakeLineChannelRemove).mockRejectedValue(new Error("頻道使用中，專案「專案一」正在使用"));
      await open([chan(), shop()]);
      const c = await card("分店帳號");
      fireEvent.click(c.getByRole("button", { name: t.intake_line_channel_delete }));
      fireEvent.click(c.getByRole("button", { name: t.intake_action_delete_confirm }));
      expect(await screen.findByText(/頻道使用中，專案「專案一」正在使用/)).toBeInTheDocument();
    });

    it("never offers deleting the default channel", async () => {
      await open([chan(), shop()]);
      const d = await card("主帳號");
      expect(d.queryByRole("button", { name: t.intake_line_channel_delete })).toBeNull();
      expect((await card("分店帳號")).getByRole("button", { name: t.intake_line_channel_delete })).toBeInTheDocument();
    });

    it("toggles a channel on or off and renames it", async () => {
      await open([chan(), shop()]);
      const c = await card("分店帳號");
      fireEvent.click(c.getByRole("checkbox", { name: t.intake_line_channel_enabled }));
      await waitFor(() => expect(ipc.intakeLineChannelSetEnabled).toHaveBeenCalledWith("shop", false));
      fireEvent.click(c.getByRole("button", { name: t.intake_line_channel_rename }));
      fireEvent.change(c.getByLabelText(t.intake_line_channel_new_name), { target: { value: "新名字" } });
      fireEvent.click(c.getByRole("button", { name: t.intake_line_channel_rename_save }));
      await waitFor(() => expect(ipc.intakeLineChannelRename).toHaveBeenCalledWith("shop", "新名字"));
    });

    it("shows only the webhook path (no host) with a note, and copies it", async () => {
      const writeText = vi.fn(() => Promise.resolve());
      Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
      await open([chan(), shop()]);
      const c = await card("分店帳號");
      expect(c.getByText("/line/webhook/shop")).toBeInTheDocument();
      expect(c.getByText(t.intake_line_channel_path_note)).toBeInTheDocument();
      fireEvent.click(c.getByRole("button", { name: t.intake_line_channel_copy }));
      await waitFor(() => expect(writeText).toHaveBeenCalledWith("/line/webhook/shop"));
    });

    it("shows the credential test result: success as a status, failure as an alert", async () => {
      vi.mocked(ipc.intakeLineTestCredentials).mockResolvedValueOnce({ ok: true, message: "連線正常" });
      await open([chan(), shop({ has_secret: true, has_token: true })]);
      const c = await card("分店帳號");
      fireEvent.click(c.getByRole("button", { name: t.intake_line_test_creds }));
      expect(await c.findByRole("status")).toHaveTextContent("連線正常");
      expect(c.queryByRole("alert")).toBeNull();
      vi.mocked(ipc.intakeLineTestCredentials).mockResolvedValueOnce({ ok: false, message: "token 無效" });
      fireEvent.click(c.getByRole("button", { name: t.intake_line_test_creds }));
      expect(await c.findByRole("alert")).toHaveTextContent("token 無效");
      expect(c.queryByRole("status")).toBeNull();
      expect(ipc.intakeLineTestCredentials).toHaveBeenLastCalledWith("shop");
    });

    it("tests whether pictures can be read from outside, for that channel only", async () => {
      vi.mocked(ipc.intakeLineImageTest).mockResolvedValueOnce({ ok: false, message: "LINE 抓不到圖片" });
      await open([chan(), shop({ has_secret: true, has_token: true })]);
      const c = await card("分店帳號");
      fireEvent.click(c.getByRole("button", { name: t.intake_line_image_test }));
      expect(await c.findByRole("alert")).toHaveTextContent("LINE 抓不到圖片");
      expect(ipc.intakeLineImageTest).toHaveBeenLastCalledWith("shop");
    });

    it("while testing credentials the button shows a progress label and is disabled", async () => {
      let done: (r: { ok: boolean; message: string }) => void = () => {};
      vi.mocked(ipc.intakeLineTestCredentials).mockReturnValueOnce(new Promise((r) => { done = r; }));
      await open([chan(), shop({ has_secret: true, has_token: true })]);
      const c = await card("分店帳號");
      fireEvent.click(c.getByRole("button", { name: t.intake_line_test_creds }));
      expect(await c.findByRole("button", { name: t.intake_line_testing })).toBeDisabled();
      done({ ok: true, message: "token 有效" });
      expect(await c.findByRole("status")).toHaveTextContent("token 有效");
      expect(c.getByRole("button", { name: t.intake_line_test_creds })).toBeEnabled();
    });

    it("saves credentials for the right channel: custom passes its id, default passes none", async () => {
      await open([chan(), shop()]);
      const c = await card("分店帳號");
      fireEvent.change(c.getByLabelText(t.intake_line_secret), { target: { value: "s1" } });
      fireEvent.change(c.getByLabelText(t.intake_line_token), { target: { value: "t1" } });
      fireEvent.click(c.getByRole("button", { name: t.intake_line_save_creds }));
      await waitFor(() => expect(ipc.intakeLineSetCredentials).toHaveBeenCalledWith("s1", "t1", "shop"));
      const d = await card("主帳號");
      fireEvent.change(d.getByLabelText(t.intake_line_secret), { target: { value: "s2" } });
      fireEvent.click(d.getByRole("button", { name: t.intake_line_save_creds }));
      await waitFor(() => expect(ipc.intakeLineSetCredentials).toHaveBeenLastCalledWith("s2", ""));
    });

    it("clears credentials for the right channel", async () => {
      await open([chan(), shop({ has_secret: true })]);
      const c = await card("分店帳號");
      fireEvent.click(c.getByRole("button", { name: t.intake_line_clear_creds }));
      await waitFor(() => expect(ipc.intakeLineClearCredentials).toHaveBeenCalledWith("shop"));
    });

    it("shows a separate usage line and top chats for every channel", async () => {
      await open([
        chan({ top_chats: [{ chat: "C1", name: "總部群", reply: 1, push: 2, est_cost: 3 }] }),
        shop({ top_chats: [{ chat: "C9", name: "分店群", reply: 4, push: 5, est_cost: 6 }] }),
      ]);
      const d = await card("主帳號");
      const s = await card("分店帳號");
      expect(d.getByText("本月已用 120／上限 200（60%）")).toBeInTheDocument();
      expect(s.getByText("本月已用 33／上限 500（7%）")).toBeInTheDocument();
      expect(d.getByText(/總部群/)).toBeInTheDocument();
      expect(d.queryByText(/分店群/)).toBeNull();
      expect(s.getByText(/分店群/)).toBeInTheDocument();
    });

    it("never mentions LINE delivery of usage in the new strings", () => {
      const keys = Object.keys(t).filter((k) => k.startsWith("intake_line_channel") || k === "intake_set_line_channel" || k === "intake_set_line_channel_hint");
      expect(keys.length).toBeGreaterThan(5);
      for (const k of keys) expect(String((t as unknown as Record<string, unknown>)[k])).not.toMatch(/用量|額度|費用/);
    });

    it("project dropdown lists enabled channels, defaults to default, and saves default as empty string", async () => {
      await open([chan(), shop(), shop({ id: "off", name: "停用帳號", enabled: false })]);
      const sel = (await screen.findByLabelText(t.intake_set_line_channel)) as HTMLSelectElement;
      expect(sel.value).toBe("");
      const labels = Array.from(sel.options).map((o) => o.textContent);
      expect(labels).toEqual(["主帳號", "分店帳號"]);
      fireEvent.change(sel, { target: { value: "shop" } });
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenLastCalledWith("p1", expect.objectContaining({ line_channel: "shop" }), false));
      fireEvent.change(sel, { target: { value: "" } });
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenLastCalledWith("p1", expect.objectContaining({ line_channel: "" }), false));
    });

    it("merges every channel's outbox for the draft badge", async () => {
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", source: "line", reply_draft: "您好" })]);
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(status([
        chan(),
        shop({ outbox: [{ item_id: "1", waited_secs: 330, state: "waiting", channel: "shop", note: "" }] }),
      ]));
      wrap();
      expect((await screen.findAllByText("等待免費送達（已等 5 分）")).length).toBeGreaterThan(0);
    });
  });

  describe("LINE cost saving", () => {
    const baseUsage = { limited: true, limit: 200, used: 120, pct: 60, fetched_at: 1, warn: false, stop_group_push: false };
    const lineStatus = (over: Partial<ipc.IntakeLineStatus> = {}): ipc.IntakeLineStatus => ({
      has_secret: true, has_token: true, port: 8321, listening: true, usage: baseUsage, outbox: [], top_chats: [], ...over,
    });
    async function openLineTab() {
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
      wrap();
      fireEvent.click(await screen.findByText(t.intake_settings));
      fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    }

    it("shows used / limit / percent when the plan has a limit", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus());
      await openLineTab();
      expect(await screen.findByText("本月已用 120／上限 200（60%）")).toBeInTheDocument();
    });

    it("shows only the used count when there is no limit", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ usage: { ...baseUsage, limited: false, limit: null, pct: null } }));
      await openLineTab();
      expect(await screen.findByText("本月已用 120")).toBeInTheDocument();
    });

    it("says usage is unavailable when it could not be fetched", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ usage: { ...baseUsage, used: null, pct: null } }));
      await openLineTab();
      expect(await screen.findByText(t.intake_line_usage_unknown)).toBeInTheDocument();
    });

    it("shows the warning and the group-push-stopped notice only when flagged", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ usage: { ...baseUsage, used: 190, pct: 95, warn: true, stop_group_push: true } }));
      await openLineTab();
      expect(await screen.findByText("本月用量已達 95%，請留意。")).toHaveClass("intake__warn");
      expect(screen.getByText("本月額度已達 95%，群組回覆改由人員處理")).toBeInTheDocument();
    });

    it("shows neither notice when below the thresholds", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus());
      await openLineTab();
      await screen.findByText("本月已用 120／上限 200（60%）");
      expect(screen.queryByText(/本月用量已達/)).toBeNull();
      expect(screen.queryByText(/群組回覆改由人員處理/)).toBeNull();
    });

    it("lists the top five chats with reply, push and estimated cost", async () => {
      const chats = Array.from({ length: 7 }, (_, i) => ({ chat: `C${i}`, name: `群${i}`, reply: i + 1, push: i, est_cost: 10 * (i + 1) }));
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ top_chats: chats }));
      await openLineTab();
      expect(await screen.findByText("群0：回覆 1 次、push 0 次、估計扣 10 則")).toBeInTheDocument();
      expect(screen.getByText("群4：回覆 5 次、push 4 次、估計扣 50 則")).toBeInTheDocument();
      expect(screen.queryByText(/^群5：/)).toBeNull();
    });

    it("converts push-after between minutes (shown) and seconds (saved), and saves the other new fields", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus());
      await openLineTab();
      const mins = (await screen.findByLabelText(t.intake_line_push_after)) as HTMLInputElement;
      expect(mins.value).toBe("10");
      fireEvent.change(mins, { target: { value: "3" } });
      fireEvent.change(screen.getByLabelText(t.intake_line_group_max), { target: { value: "8" } });
      fireEvent.change(screen.getByLabelText(t.intake_line_warn_pct), { target: { value: "70" } });
      fireEvent.change(screen.getByLabelText(t.intake_line_stop_pct), { target: { value: "90" } });
      fireEvent.change(screen.getByLabelText(t.intake_line_daily_cap), { target: { value: "5" } });
      fireEvent.click(screen.getByLabelText(t.intake_line_skip_chitchat));
      const ack = screen.getByLabelText(t.intake_line_ack_button) as HTMLInputElement;
      expect(ack).toBeEnabled();
      expect(ack.checked).toBe(false);
      fireEvent.click(ack);
      expect(ack.checked).toBe(true);
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() =>
        expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({
          line_push_after_secs: 180, line_group_push_max_members: 8, line_warn_pct: 70, line_stop_group_push_pct: 90, line_daily_cap_per_chat: 5, line_skip_chitchat: false,
          line_ack_with_button: true,
        }), false),
      );
    });

    async function openDraft() {
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", source: "line", reply_draft: "您好" })]);
      wrap();
    }

    it("marks a waiting draft with the minutes waited", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ outbox: [{ item_id: "1", waited_secs: 330, state: "waiting", channel: "line", note: "" }] }));
      await openDraft();
      expect((await screen.findAllByText("等待免費送達（已等 5 分）")).length).toBeGreaterThan(0);
    });

    it("tells how many seconds it took from the question to a ready reply, to compare with the 55 s free window", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ outbox: [{ item_id: "1", waited_secs: 5, queued_at: 1_000_072, state: "waiting", channel: "line", note: "" }] }));
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ status: "draft", source: "line", reply_draft: "您好", created_at: 1_000_000 })]);
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText(t.intake_line_outbox_latency.replace("{n}", "72"))).toBeInTheDocument();
    });

    it("a waiting draft keeps the normal send (no force) and offers a second, confirmed push-now button", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ outbox: [{ item_id: "1", waited_secs: 60, state: "waiting", channel: "line", note: "" }] }));
      await openDraft();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText("不想等的話，可以按「立即用 push 送出」，或再傳一則 LINE 訊息讓回覆用新的免費通道送出。")).toBeInTheDocument();
      expect(await screen.findByText(t.intake_action_send)).toBeInTheDocument();
      vi.mocked(ipc.intakeSendReply).mockClear();
      fireEvent.click(await screen.findByText("立即用 push 送出（會扣額度）"));
      expect(ipc.intakeSendReply).not.toHaveBeenCalled(); // 先要二段確認
      fireEvent.click(await screen.findByText(t.intake_action_send_push_confirm));
      await waitFor(() => expect(ipc.intakeSendReply).toHaveBeenCalledWith("1", true));
      vi.mocked(ipc.intakeSendReply).mockClear();
      fireEvent.click(screen.getByText(t.intake_action_send));
      await waitFor(() => expect(ipc.intakeSendReply).toHaveBeenCalledWith("1"));
    });

    it("needs_staff shows the note and relabels the send button, which still sends", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus({ outbox: [{ item_id: "1", waited_secs: 900, state: "needs_staff", channel: "line", note: "群組人數過多" }] }));
      await openDraft();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect((await screen.findAllByText("需人員處理：群組人數過多")).length).toBeGreaterThan(0);
      expect(screen.queryByText(t.intake_action_send)).toBeNull();
      fireEvent.click(await screen.findByText("立即用 push 送出（會扣額度）"));
      await waitFor(() => expect(ipc.intakeSendReply).toHaveBeenCalledWith("1"));
    });

    it("keeps the normal send label for a draft that is not in the outbox", async () => {
      vi.mocked(ipc.intakeLineStatus).mockResolvedValue(lineStatus());
      await openDraft();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText(t.intake_action_send)).toBeInTheDocument();
    });
  });

  it("does not blame the port while the settings are still unsaved", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: false }));
    vi.mocked(ipc.intakeLineStatus).mockResolvedValue({ has_secret: true, has_token: true, port: 8321, listening: false, usage: { limited: false, limit: null, used: null, pct: null, fetched_at: 0, warn: false, stop_group_push: false }, outbox: [], top_chats: [] });
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    fireEvent.click(await screen.findByLabelText(t.intake_set_line));
    expect(await screen.findByText(t.intake_line_unsaved_hint)).toBeInTheDocument();
    expect(screen.queryByText(t.intake_line_not_listening)).toBeNull();
  });

  it("warns when LINE is on with a secret but the webhook server is not listening", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
    vi.mocked(ipc.intakeLineStatus).mockResolvedValue({ has_secret: true, has_token: false, port: 8321, listening: false, usage: { limited: false, limit: null, used: null, pct: null, fetched_at: 0, warn: false, stop_group_push: false }, outbox: [], top_chats: [] });
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    expect(await screen.findByText(t.intake_line_not_listening)).toBeInTheDocument();
    expect(screen.getByText(t.intake_line_need_token)).toBeInTheDocument();
  });

  it("shows who holds the port and what to do instead of the generic message when the bind failed", async () => {
    const advice = "LINE／Teams 的 webhook 埠 8321 綁不上，目前收不到任何訊息。占用者：這台電腦上的 AITerm 服務台 server。建議：讓桌面版連線到該 server。";
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ line_enabled: true }));
    vi.mocked(ipc.intakeLineStatus).mockResolvedValue({ has_secret: true, has_token: true, port: 8321, listening: false, bind_error: advice, usage: { limited: false, limit: null, used: null, pct: null, fetched_at: 0, warn: false, stop_group_push: false }, outbox: [], top_chats: [] });
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    fireEvent.click(await screen.findByRole("tab", { name: new RegExp(t.intake_sec_line) }));
    expect(await screen.findByRole("alert")).toHaveTextContent(advice);
    expect(screen.queryByText(t.intake_line_not_listening)).toBeNull();
  });

  it("warns when the selected mailbox account has receiving disabled, and not when it is enabled", async () => {
    const acc = { id: "acc", email: "me@example.com", imap_host: "h", imap_port: 993, smtp_host: "s", smtp_port: 587, username: "u", poll_interval_secs: 300 };
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ account_id: "acc" }));
    vi.mocked(mailListAccounts).mockResolvedValue([{ ...acc, enabled: false }] as never);
    const first = wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    expect(await screen.findByText(t.intake_account_disabled_warn)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: t.intake_account_disabled_goto })).toBeInTheDocument();
    first.unmount();

    vi.mocked(mailListAccounts).mockResolvedValue([{ ...acc, enabled: true }] as never);
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await screen.findByText("me@example.com");
    expect(screen.queryByText(t.intake_account_disabled_warn)).toBeNull();
  });

  describe("Teams", () => {
    async function openTeamsTab(over: Partial<ipc.IntakeConfig> = {}) {
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ enabled: true, ...over }));
      wrap();
      fireEvent.click(await screen.findByText(t.intake_settings));
      const tab = await screen.findByRole("tab", { name: new RegExp(t.intake_sec_teams) });
      fireEvent.click(tab);
      return tab;
    }

    it("shows the processing notice as on by default and saves a custom text or turning it off", async () => {
      await openTeamsTab();
      const box = screen.getByLabelText(t.intake_set_teams_notice) as HTMLInputElement;
      expect(box.checked).toBe(true); // 舊後端沒有這個欄位：預設開
      fireEvent.change(screen.getByLabelText(t.intake_notice_working), { target: { value: "處理中喔" } });
      fireEvent.click(box);
      expect(screen.queryByLabelText(t.intake_notice_working)).toBeNull();
      fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_line) }));
      fireEvent.click(screen.getByLabelText(t.intake_set_line_notice));
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ teams_notice: false, line_notice: false, notice_working: "處理中喔" }), expect.anything()));
    });

    it("defaults to this thread's questions with a mention, warns before sharing the whole thread, and saves both", async () => {
      await openTeamsTab();
      const sel = screen.getByLabelText(t.intake_set_teams_thread) as HTMLSelectElement;
      const mention = screen.getByLabelText(t.intake_set_teams_mention) as HTMLInputElement;
      expect([sel.value, mention.checked]).toEqual(["asked", true]); // 舊後端沒有這些欄位
      expect(screen.queryByText(t.intake_set_teams_thread_warn)).toBeNull();
      fireEvent.change(sel, { target: { value: "all" } });
      expect(screen.getByText(t.intake_set_teams_thread_warn)).toBeInTheDocument();
      fireEvent.click(mention);
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ teams_thread: "all", teams_mention: false }), expect.anything()));
    });

    it("lets the project choose how replies with attachments are sent, and warns before automatic sending", async () => {
      await openTeamsTab();
      const sel = screen.getByLabelText(t.intake_set_teams_attach) as HTMLSelectElement;
      expect(sel.value).toBe("confirm"); // 舊後端沒有這個欄位：預設先確認
      expect(screen.queryByText(t.intake_set_teams_attach_warn)).toBeNull();
      fireEvent.change(sel, { target: { value: "auto" } });
      expect(screen.getByText(t.intake_set_teams_attach_warn)).toBeInTheDocument();
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ teams_attach_mode: "auto" }), expect.anything()));
    });

    it("lets the project send LINE images automatically, separately from Teams, with a warning", async () => {
      await openTeamsTab();
      fireEvent.click(screen.getByRole("tab", { name: new RegExp(`^${t.intake_sec_line}`) }));
      const sel = screen.getByLabelText(t.intake_set_line_attach) as HTMLSelectElement;
      expect(sel.value).toBe("confirm");
      expect(screen.queryByText(t.intake_set_line_attach_warn)).toBeNull();
      fireEvent.change(sel, { target: { value: "auto" } });
      expect(screen.getByText(t.intake_set_line_attach_warn)).toBeInTheDocument();
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() => expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ line_attach_mode: "auto" }), expect.anything()));
      expect(vi.mocked(ipc.intakeSetConfig).mock.lastCall?.[1].teams_attach_mode ?? "confirm").toBe("confirm");
    });

    it("shows reply attachments on a Teams draft and blocks a second send while one is running", async () => {
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ source: "teams", status: "draft", reply_draft: "好" })]);
      vi.mocked(ipc.intakeReplyFiles).mockResolvedValueOnce({ supported: true, personal: false, files: [] });
      let done: () => void = () => {};
      vi.mocked(ipc.intakeSendReply).mockImplementationOnce(() => new Promise<void>((r) => { done = r; }));
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText(t.intake_rfiles_title)).toBeInTheDocument();
      fireEvent.click(screen.getByText(t.intake_action_send));
      expect(await screen.findByText(t.intake_action_sending)).toBeDisabled();
      await waitFor(() => expect(ipc.intakeSendReply).toHaveBeenCalledTimes(1));
      await act(async () => done());
      expect(await screen.findByText(t.intake_action_send)).toBeEnabled();
    });

    it("has its own channel tab with the bot card, and saving the project carries teams_enabled, the handling choice and the advanced lists", async () => {
      const tab = await openTeamsTab();
      expect(tab).toHaveTextContent(t.intake_tab_off);
      expect(await screen.findByRole("group", { name: t.intake_teams_title })).toBeInTheDocument();
      const box = screen.getByLabelText(t.intake_set_teams) as HTMLInputElement;
      expect(box.checked).toBe(false);
      fireEvent.click(box);
      expect(tab).toHaveTextContent(t.intake_tab_on);
      // 處理模式：舊後端沒有 teams 欄位時預設只診斷，可改成可改檔案。
      const sel = screen.getByLabelText(`${t.intake_sec_teams} ${t.intake_handling}`) as HTMLSelectElement;
      expect(sel.value).toBe("diagnose");
      fireEvent.change(sel, { target: { value: "edit" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_allowed_tenants), { target: { value: "tid-1\ntid-2" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_issuers), { target: { value: "https://api.botframework.com\nhttps://sts.windows.net/tid-1/" } });
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() =>
        expect(ipc.intakeSetConfig).toHaveBeenCalledWith(
          "p1",
          expect.objectContaining({
            teams_enabled: true,
            channel_handling: expect.objectContaining({ teams: "edit", line: "diagnose" }),
            teams_allowed_tenants: ["tid-1", "tid-2"],
            teams_issuers: ["https://api.botframework.com", "https://sts.windows.net/tid-1/"],
          }),
          false,
        ),
      );
    });

    const teamsBot = (id: string, name: string, over: Record<string, unknown> = {}) => ({
      id, name, enabled: true, app_id: "a", tenant_id: "t", has_secret: true, configured: true, public_url: "", endpoint_url: "", port: 8321,
      listening: true, last_inbound_at: null, last_reject_reason: null, last_reject_at: null, reject_count: 0, ...over,
    });

    it("has no bot picker: the first credentials save creates this project's own bot and binds it, storing only teams_bot (unsaved edits stay unsaved until Save)", async () => {
      // 前面的測試設過的狀態不能漏進來：這個專案要是「預設 Bot 還沒設定」的全新狀態。
      const blank = teamsBot("default", "預設", { configured: false, has_secret: false, app_id: "", tenant_id: "", listening: false });
      vi.mocked(ipc.intakeSetConfig).mockResolvedValue(undefined);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(blank);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([blank]);
      await openTeamsTab({ teams_enabled: true });
      await screen.findByLabelText(t.intake_teams_app_id);
      expect(screen.queryByRole("combobox", { name: /Bot/ })).toBeNull();
      expect(screen.queryByRole("button", { name: /新增 Bot/ })).toBeNull();
      // 還沒按儲存的修改：處理模式改成可改檔案。
      fireEvent.change(screen.getByLabelText(`${t.intake_sec_teams} ${t.intake_handling}`), { target: { value: "edit" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_app_id), { target: { value: "app-9" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_tenant_id), { target: { value: "tid-9" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: "s3cret" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalled());
      const id = vi.mocked(ipc.intakeTeamsBotAdd).mock.calls[0][0];
      expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith(expect.objectContaining({ bot: id, appId: "app-9" }));
      const bindCall = vi.mocked(ipc.intakeSetConfig).mock.calls[0];
      expect(bindCall[0]).toBe("p1");
      expect(bindCall[1]).toMatchObject({ teams_bot: id });
      expect(bindCall[1].channel_handling?.teams, "綁定時不可把還沒儲存的處理模式一起存走").not.toBe("edit");
      // 之後按「儲存設定」，綁定要還在、剛才的修改才一起存。
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() =>
        expect(ipc.intakeSetConfig).toHaveBeenLastCalledWith("p1", expect.objectContaining({ teams_bot: id, channel_handling: expect.objectContaining({ teams: "edit" }) }), false),
      );
    });

    it("groups not-yet-listed Teams senders by bot when there are several, and forgetting carries the bot", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([teamsBot("default", "預設"), teamsBot("sales", "銷售庫")]);
      const unknown = [
        { address: "teams:aa", name: "王小明", last_text: "x", last_at: 1, bot: "default" },
        { address: "teams:aa", name: "王小明", last_text: "y", last_at: 2, bot: "sales" },
      ];
      vi.mocked(ipc.intakeTeamsUnknown).mockResolvedValueOnce(unknown).mockResolvedValue([unknown[0]]);
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ teams_enabled: true }));
      wrap();
      fireEvent.click(await screen.findByText(t.intake_settings));
      await goSec(t.intake_senders);
      const list = await screen.findByLabelText(t.intake_teams_unknown);
      expect(await within(list).findByRole("heading", { name: "銷售庫" })).toBeInTheDocument();
      expect(within(list).getByRole("heading", { name: "預設" })).toBeInTheDocument();
      const sales = within(list).getByRole("group", { name: "銷售庫" });
      fireEvent.click(within(sales).getByRole("button", { name: `${t.intake_line_ignore} 王小明` }));
      await waitFor(() => expect(ipc.intakeTeamsForgetUnknown).toHaveBeenCalledWith("teams:aa", "sales"));
    });

    it("shows no bot group titles when there is only the default bot", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([teamsBot("default", "預設")]);
      vi.mocked(ipc.intakeTeamsUnknown).mockResolvedValue([{ address: "teams:aa", name: "王小明", last_text: "x", last_at: 1, bot: "default" }]);
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ teams_enabled: true }));
      wrap();
      fireEvent.click(await screen.findByText(t.intake_settings));
      await goSec(t.intake_senders);
      const list = await screen.findByLabelText(t.intake_teams_unknown);
      expect(within(list).queryByRole("group")).toBeNull();
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_line_ignore} 王小明` }));
      await waitFor(() => expect(ipc.intakeTeamsForgetUnknown).toHaveBeenCalledWith("teams:aa", "default"));
    });

    it("the Teams sync card sits next to the bot card, and a folder it attaches to this project survives the next Save", async () => {
      vi.mocked(ipc.intakeTeamsSyncStatus).mockResolvedValueOnce({
        config: { tenant: "x", client_id: "c", include_files: false },
        login: { state: "signed_in", user_code: null, verification_uri: null, expires_at: null, message: null, error: null, error_codes: [], hint: null, at: null },
        root: "/data/teams-kb",
        sources: [{
          id: "s1", team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般", folder: "kb", interval_minutes: 360, enabled: true, include_attachments: false,
          last_run_at: null, last_result: null, last_success_at: null, threads_written: 0, threads_unchanged: 0, attachments_saved: 0, attachments_failed: 0,
          files_permission_missing: false, error: null, hint: null, consecutive_failures: 0, path: "/data/teams-kb/kb", next_run_at: null, running: false,
        }],
      });
      vi.mocked(ipc.intakeTeamsSyncAttach).mockResolvedValue({ path: "/data/teams-kb/kb", added: true });
      await openTeamsTab();
      expect(await screen.findByRole("group", { name: t.intake_teams_title })).toBeInTheDocument();
      const card = await screen.findByRole("group", { name: "研發／一般" });
      const attach = within(card).getByRole("group", { name: t.intake_tsync_attach_title });
      await waitFor(() => expect(within(attach).getByLabelText(t.intake_tsync_attach_project)).toHaveValue("p1"));
      fireEvent.click(within(attach).getByRole("button", { name: t.intake_tsync_attach_btn }));
      await waitFor(() => expect(ipc.intakeTeamsSyncAttach).toHaveBeenCalledWith("s1", "p1", false));
      await within(card).findByText(/已加入/);
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() =>
        expect(ipc.intakeSetConfig).toHaveBeenCalledWith(
          "p1",
          expect.objectContaining({ reference_folders: expect.objectContaining({ shared: expect.arrayContaining(["/data/teams-kb/kb"]) }) }),
          false,
        ),
      );
    });

    it("unticking saves teams_enabled false and blank advanced lists save as empty (use defaults)", async () => {
      await openTeamsTab({ teams_enabled: true, teams_allowed_tenants: ["tid-9"], teams_issuers: ["https://api.botframework.com"] });
      const box = (await screen.findByLabelText(t.intake_set_teams)) as HTMLInputElement;
      expect(box.checked).toBe(true);
      expect(screen.getByLabelText(t.intake_teams_allowed_tenants)).toHaveValue("tid-9");
      fireEvent.click(box);
      fireEvent.change(screen.getByLabelText(t.intake_teams_allowed_tenants), { target: { value: "  \n" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_issuers), { target: { value: "" } });
      fireEvent.click(screen.getByText(t.intake_set_save));
      await waitFor(() =>
        expect(ipc.intakeSetConfig).toHaveBeenCalledWith("p1", expect.objectContaining({ teams_enabled: false, teams_allowed_tenants: [], teams_issuers: [] }), false),
      );
    });

    it("lists Teams senders not yet on the allowlist by display name, adds them to this project in one click, or ignores them", async () => {
      const unknown = [
        { address: "teams:00000000-0000-0000-0000-0000000000aa", name: "王小明", last_text: "請問報表怎麼匯出", last_at: 1 },
        { address: "teams:00000000-0000-0000-0000-0000000000bb", name: "", last_text: "hi", last_at: 2 },
      ];
      vi.mocked(ipc.intakeTeamsUnknown).mockResolvedValueOnce(unknown).mockResolvedValue([unknown[1]]);
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ teams_enabled: true }));
      wrap();
      fireEvent.click(await screen.findByText(t.intake_settings));
      // 在白名單區塊，不必切到 Teams 分頁。
      await goSec(t.intake_senders);
      const list = await screen.findByLabelText(t.intake_teams_unknown);
      expect(within(list).getByText("王小明")).toBeInTheDocument();
      expect(within(list).getByText("請問報表怎麼匯出")).toBeInTheDocument();
      expect(within(list).getByText(t.intake_teams_unnamed)).toBeInTheDocument();
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_line_add_internal} 王小明` }));
      await waitFor(() =>
        expect(ipc.intakeUpsertSender).toHaveBeenCalledWith("p1", { address: "teams:00000000-0000-0000-0000-0000000000aa", level: "internal", skip_auth: false, label: "王小明" }),
      );
      await waitFor(() => expect(ipc.intakeTeamsForgetUnknown).toHaveBeenCalledWith("teams:00000000-0000-0000-0000-0000000000aa"));
      await waitFor(() => expect(screen.queryByText("王小明")).toBeNull());
      vi.mocked(ipc.intakeUpsertSender).mockClear();
      vi.mocked(ipc.intakeTeamsUnknown).mockResolvedValue([]);
      fireEvent.click(screen.getByRole("button", { name: new RegExp(`^${t.intake_line_ignore} teams:`) }));
      await waitFor(() => expect(ipc.intakeTeamsForgetUnknown).toHaveBeenCalledWith("teams:00000000-0000-0000-0000-0000000000bb"));
      expect(ipc.intakeUpsertSender, "忽略不會加入白名單").not.toHaveBeenCalled();
      await waitFor(() => expect(screen.queryByLabelText(t.intake_teams_unknown)).toBeNull());
    });
  });

  it("shows how many messages are held for each not-yet-listed sender", async () => {
    const addr = "teams:00000000-0000-0000-0000-0000000000cc";
    vi.mocked(ipc.intakeTeamsUnknown).mockResolvedValue([{ address: addr, name: "陳小華", last_text: "VPN 連不上", last_at: 1 }]);
    vi.mocked(ipc.intakeHeldCounts).mockResolvedValue({ [addr]: 3 });
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ teams_enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_senders);
    const list = await screen.findByLabelText(t.intake_teams_unknown);
    expect(await within(list).findByText(t.intake_held_count(3))).toBeInTheDocument();
  });

  it("adds people picked from a Teams team and clears them from the recently seen list of that bot only", async () => {
    const seen = (bot: string) => ({ bot, address: "teams:aa", name: "王小明", last_text: "hi", last_at: 1 });
    vi.mocked(ipc.intakeTeamsUnknown).mockResolvedValue([seen("default"), seen("b2")]);
    vi.mocked(ipc.intakeTeamsForgetUnknown).mockClear();
    vi.mocked(ipc.intakeTeamsMembers).mockResolvedValue([
      { id: "t1", name: "業務", truncated: false, error: null, members: [{ address: "teams:aa", name: "王小明", guest: false, added: false, other_project: null }] },
    ]);
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ teams_enabled: true }));
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_senders);
    await screen.findByLabelText(t.intake_teams_unknown);
    fireEvent.click(screen.getByRole("button", { name: t.intake_pick_open }));
    fireEvent.click(await screen.findByRole("checkbox", { name: "王小明" }));
    vi.mocked(ipc.intakeSenders).mockClear();
    fireEvent.click(screen.getByRole("button", { name: t.intake_pick_add(1) }));
    await waitFor(() => expect(ipc.intakeTeamsForgetUnknown).toHaveBeenCalledWith("teams:aa", "default"));
    expect(ipc.intakeTeamsForgetUnknown).toHaveBeenCalledTimes(1);
    expect(ipc.intakeSenders).toHaveBeenCalledWith("p1");
  });

  it("does not offer picking from a Teams team when the project does not take Teams questions", async () => {
    vi.mocked(ipc.intakeList).mockResolvedValue([]);
    vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView());
    wrap();
    fireEvent.click(await screen.findByText(t.intake_settings));
    await goSec(t.intake_senders);
    expect(await screen.findByRole("button", { name: t.intake_xfer_import })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: t.intake_pick_open })).toBeNull();
  });

  it("accepts telegram chat ids in the allowlist but rejects malformed addresses", () => {
    for (const ok of ["a@b.co", "tg:123", "TG:-100123"]) expect(validAddress(ok), ok).toBe(true);
    for (const bad of ["", "tg:", "tg:abc", "a@b", "a b@c.de", "@c.de"]) expect(validAddress(bad), bad).toBe(false);
  });

  describe("messaging platform lives in Settings", () => {
    const mountAt = (state?: unknown) => {
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView());
      render(<LocaleProvider><MemoryRouter initialEntries={[{ pathname: "/", state }]}><IntakeView /></MemoryRouter></LocaleProvider>);
    };

    it("links to it instead of showing it here", async () => {
      mountAt();
      fireEvent.click(await screen.findByText(t.intake_settings));
      fireEvent.click(await screen.findByRole("button", { name: t.itg_nav_link }));
      expect(navigateMock).toHaveBeenCalledWith("/settings", { state: { tab: "messaging" } });
    });
  });

  describe("connected to a server", () => {
    const remoteStatus = (role: "admin" | "member", over: Partial<ipc.IntakeRemoteStatus> = {}): ipc.IntakeRemoteStatus => ({
      connected: true, online: true, addr: "192.168.1.20:8443", name: "小華", role, error: null, ...over,
    });
    async function openSettings() {
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView());
      render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
      fireEvent.click(await screen.findByText(t.intake_settings));
      await screen.findByText(t.intake_set_save);
    }

    it("drops the previous connection's error when the connection changes back to local mode", async () => {
      const { listen } = await import("@tauri-apps/api/event");
      let remoteCb: ((e: { payload: ipc.IntakeRemoteStatus }) => void) | null = null;
      vi.mocked(listen).mockImplementation(((ev: string, cb: (e: { payload: ipc.IntakeRemoteStatus }) => void) => {
        if (ev === "intake://remote") remoteCb = cb;
        return Promise.resolve(() => {});
      }) as never);
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeSenders).mockRejectedValueOnce("連不上 server：error sending request");
      await openSettings();
      expect((await screen.findByRole("alert")).textContent).toContain("連不上 server");
      act(() => remoteCb!({ payload: { connected: false, online: false, addr: "", name: "", role: null, error: null, id: "" } }));
      await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    });

    describe("settings navigation", () => {
      const nav = () => within(screen.getByRole("navigation", { name: t.intake_nav_label }));
      const item = (label: string) => nav().queryByRole("button", { name: new RegExp(`^${label}`) });

      it("groups this project's settings apart from the server-wide ones, and only offers what applies", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        await openSettings();
        expect(nav().getByText(t.intake_nav_project)).toBeTruthy();
        expect(nav().getByText(t.intake_nav_server)).toBeTruthy();
        for (const l of [t.intake_sec_channels, t.intake_sec_flow, t.intake_sec_verify, t.intake_refs, t.intake_senders]) expect(item(l)).not.toBeNull();
        for (const l of [t.intake_nav_s_projects, t.intake_nav_s_members, t.intake_nav_s_mcp, t.intake_nav_s_ai, t.intake_nav_s_runner, t.intake_nav_s_refs, t.intake_nav_s_retention]) expect(item(l)).not.toBeNull();
        // 資料庫與 MCP 工具只在由 server 自動處理時才有意義。
        expect(item(t.intake_nav_db)).toBeNull();
        expect(item(t.intake_nav_mcp)).toBeNull();
        await goSec(t.intake_sec_flow);
        fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
        expect(item(t.intake_nav_db)).not.toBeNull();
        expect(item(t.intake_nav_mcp)).not.toBeNull();
      });

      it("a member only sees the server items they can use", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
        await openSettings();
        for (const l of [t.intake_nav_s_projects, t.intake_nav_s_members, t.intake_nav_s_mcp]) expect(item(l)).toBeNull();
        for (const l of [t.intake_nav_s_ai, t.intake_nav_s_runner, t.intake_nav_s_refs, t.intake_nav_s_retention]) expect(item(l)).not.toBeNull();
      });

      it("shows one section at a time, marks the current one, and keeps the save button in every project section", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        await openSettings();
        expect(item(t.intake_sec_channels)!.getAttribute("aria-current")).toBe("page");
        expect(screen.queryByLabelText(t.intake_set_verify_command)).toBeNull();
        await goSec(t.intake_sec_verify);
        expect(item(t.intake_sec_verify)!.getAttribute("aria-current")).toBe("page");
        expect(item(t.intake_sec_channels)!.getAttribute("aria-current")).toBeNull();
        expect(screen.getByLabelText(t.intake_set_verify_command)).toBeTruthy();
        expect(screen.queryByRole("tab", { name: new RegExp(t.intake_sec_teams) })).toBeNull();
        expect(screen.getByRole("button", { name: t.intake_set_save })).toBeTruthy();
        // 切到 server 共用的項目時，專案的儲存列不出現（那些卡片各自儲存）。
        await goSec(t.intake_nav_s_runner);
        expect(screen.queryByRole("button", { name: t.intake_set_save })).toBeNull();
      });

      describe("getting-started guide", () => {
        const guide = () => screen.queryByRole("region", { name: t.intake_guide_label });
        const openWith = async (over: Partial<ipc.IntakeConfig>, senders: ipc.IntakeSender[] = []) => {
          vi.mocked(ipc.intakeList).mockResolvedValue([]);
          vi.mocked(ipc.intakeSenders).mockResolvedValue(senders);
          vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView(over));
          render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
          fireEvent.click(await screen.findByText(t.intake_settings));
          await screen.findByText(t.intake_set_save);
        };

        it("lists what is still missing, and each missing step jumps to the right section", async () => {
          await openWith({ enabled: false });
          const g = await screen.findByRole("region", { name: t.intake_guide_label });
          expect(g.textContent).toContain(t.intake_guide_title(3));
          fireEvent.click(within(g).getByRole("button", { name: new RegExp(t.intake_guide_senders) }));
          expect(item(t.intake_senders)!.getAttribute("aria-current")).toBe("page");
          // 啟用問題收集：直接打開總開關（還要按儲存）。
          fireEvent.click(within(g).getByRole("button", { name: new RegExp(t.intake_guide_enable) }));
          expect(screen.getByRole("region", { name: t.intake_guide_label }).textContent).toContain(t.intake_guide_title(2));
        });

        it("marks the required sections that are still empty, and the rest as optional", async () => {
          await openWith({});
          await screen.findByRole("region", { name: t.intake_guide_label });
          expect(item(t.intake_sec_channels)!.textContent).toContain(t.intake_nav_required);
          expect(item(t.intake_senders)!.textContent).toContain(t.intake_nav_required);
          expect(item(t.intake_sec_verify)!.textContent).toContain(t.intake_nav_optional);
          expect(item(t.intake_refs)!.textContent).toContain(t.intake_nav_optional);
        });

        it("goes away once the required steps are done", async () => {
          await openWith({ enabled: true, line_enabled: true }, [{ address: "bob@corp.com", level: "internal", skip_auth: false, label: "" }]);
          await waitFor(() => expect(screen.getByText(t.intake_set_save)).toBeTruthy());
          expect(guide()).toBeNull();
          expect(item(t.intake_senders)!.textContent).not.toContain(t.intake_nav_required);
        });

        it("is not shown to a read-only member, who cannot fix any of it", async () => {
          vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
          await openSettings();
          expect(guide()).toBeNull();
        });

        it("while connected with server auto-processing, also asks for a working runner and AI provider", async () => {
          vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
          vi.mocked(ipc.intakeServerRunnerStatus).mockResolvedValue({ settings: { claude_path: "claude", max_concurrent: 1, timeout_secs: 600, max_turns: 20 }, availability: { checked: true, available: false, error: "x" }, running: 0 });
          await openWith({ enabled: true, line_enabled: true, auto_process: true }, [{ address: "bob@corp.com", level: "internal", skip_auth: false, label: "" }]);
          const g = await screen.findByRole("region", { name: t.intake_guide_label });
          expect(g.textContent).toContain(t.intake_guide_title(2));
          expect(item(t.intake_nav_s_runner)!.textContent).toContain(t.intake_nav_required);
          expect(item(t.intake_nav_s_ai)!.textContent).toContain(t.intake_nav_required);
          fireEvent.click(within(g).getByRole("button", { name: new RegExp(t.intake_guide_runner) }));
          expect(item(t.intake_nav_s_runner)!.getAttribute("aria-current")).toBe("page");
        });

        it("local mode says nothing about the server-only auto-processing switch", async () => {
          await openSettings();
          expect(item(t.intake_sec_flow)!.textContent).not.toContain(t.intake_nav_auto);
          expect(item(t.intake_sec_flow)!.textContent).not.toContain(t.intake_nav_manual);
        });
      });

      describe("status bar", () => {
        const toggle = () => screen.getByRole("button", { name: new RegExp(`^${t.intake_editing_project.replace("{name}", "")}`) });
        const body = () => screen.getByText(new RegExp(`^${t.intake_conn_banner}：192\\.168\\.1\\.20`)).parentElement!;

        it("is one collapsed line while connected, and expands on click to show the address and notes", async () => {
          vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
          await openSettings();
          expect(toggle().getAttribute("aria-expanded")).toBe("false");
          expect(toggle().textContent).toContain(t.intake_status_online);
          expect(body().hasAttribute("hidden")).toBe(true);
          fireEvent.click(toggle());
          expect(toggle().getAttribute("aria-expanded")).toBe("true");
          expect(body().hasAttribute("hidden")).toBe(false);
          expect(within(body()).getByText(t.intake_conn_channels_note)).toBeTruthy();
        });

        it("starts expanded when the server is unreachable, and says offline", async () => {
          vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin", { online: false }));
          await openSettings();
          expect(toggle().getAttribute("aria-expanded")).toBe("true");
          expect(toggle().textContent).toContain(t.intake_status_offline);
          expect(body().textContent).toContain(t.intake_conn_offline);
        });

        it("marks a member as read-only on the line itself, and does not repeat the banner above the settings", async () => {
          vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
          await openSettings();
          expect(toggle().textContent).toContain(t.intake_status_readonly);
          expect(screen.getAllByText(new RegExp(`^${t.intake_conn_banner}：`))).toHaveLength(1);
        });

        it("local mode shows just the project name, with nothing to expand", async () => {
          await openSettings();
          expect(toggle().textContent).not.toContain(t.intake_status_online);
          expect(toggle().querySelector(".intake__status-caret")).toBeNull();
        });
      });

      it("local mode has no server group", async () => {
        await openSettings();
        expect(screen.queryByText(t.intake_nav_server)).toBeNull();
        expect(item(t.intake_nav_s_ai)).toBeNull();
        expect(item(t.intake_nav_mcp)).not.toBeNull();
      });

      it("shows a short status next to items that are set up", async () => {
        vi.mocked(ipc.intakeList).mockResolvedValue([]);
        vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ verify_command: "npm test", line_enabled: true, telegram_enabled: true }));
        render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
        fireEvent.click(await screen.findByText(t.intake_settings));
        await screen.findByText(t.intake_set_save);
        expect(item(t.intake_sec_channels)!.textContent).toContain(t.intake_nav_n_on(2));
        expect(item(t.intake_sec_verify)!.textContent).toContain(t.intake_tab_set);
      });
    });

    it("shows which server it is connected to", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
      const banner = await screen.findByText(new RegExp(`${t.intake_conn_banner}：192\\.168\\.1\\.20:8443`));
      expect(banner.textContent).toContain("小華");
    });

    it("marks the banner as offline while the server is unreachable", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member", { online: false }));
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
      expect((await screen.findByText(new RegExp(t.intake_conn_banner))).textContent).toContain(t.intake_conn_offline);
    });

    it("makes the settings read-only for a member and says why", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      await openSettings();
      expect(screen.getByText(t.intake_conn_readonly)).toBeTruthy();
      // 控制項被停用是因為包在 disabled 的 fieldset 裡，`.disabled` 屬性看不到，要用 :disabled 判斷。
      expect(screen.getByRole("button", { name: t.intake_set_save }).matches(":disabled")).toBe(true);
      expect(screen.getByLabelText(t.intake_set_enabled).matches(":disabled")).toBe(true);
    });

    it("the Teams tab works against the server: a member sees the bot status read-only, an admin can edit", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      await openSettings();
      fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_teams) }));
      expect(await screen.findByText(t.intake_teams_readonly)).toBeInTheDocument();
      expect(screen.getByLabelText(t.intake_teams_app_id)).toBeDisabled();
      expect(ipc.intakeTeamsStatus).toHaveBeenCalled();
      cleanup();
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_teams) }));
      expect(await screen.findByLabelText(t.intake_teams_app_id)).not.toBeDisabled();
      expect(screen.queryByText(t.intake_teams_readonly)).toBeNull();
    });

    it("lets an administrator edit, and replaces the local folder picker with a server-path hint", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      expect(screen.queryByText(t.intake_conn_readonly)).toBeNull();
      expect(screen.getByRole("button", { name: t.intake_set_save }).matches(":disabled")).toBe(false);
      // 連到 server 時，專案的資料夾是 server 上的路徑，沒有選擇器；只有「我電腦上的參考資料夾」那張卡有。
      await goSec(t.intake_refs);
      expect(screen.queryAllByRole("button", { name: new RegExp(t.intake_refs_pick) })).toHaveLength(0);
      expect(screen.getAllByText(t.intake_conn_server_path).length).toBeGreaterThan(0);
      await goSec(t.intake_nav_s_refs);
      const pickers = screen.queryAllByRole("button", { name: new RegExp(t.intake_refs_pick) });
      expect(pickers.filter((b) => !(b.getAttribute("aria-label") ?? "").startsWith(t.intake_local_refs))).toHaveLength(0);
      expect(pickers).toHaveLength(2);
    });

    it("keeps the local folder picker and shows no server notices in local mode", async () => {
      await openSettings();
      expect(screen.queryByText(t.intake_conn_readonly)).toBeNull();
      expect(screen.queryByText(t.intake_conn_channels_note)).toBeNull();
      await goSec(t.intake_refs);
      expect(screen.getAllByRole("button", { name: new RegExp(t.intake_refs_pick) }).length).toBeGreaterThan(0);
    });

    it("applies one of the AITerm mail accounts to the server, and shows it only while connected", async () => {
      vi.mocked(mailListAccounts).mockResolvedValue([{ id: "a1", email: "bot@example.com", enabled: true }] as never);
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      expect(await screen.findByText(t.intake_server_mail_off_short)).toBeTruthy();
      const apply = screen.getByRole("button", { name: t.intake_server_mail_apply });
      expect(apply.matches(":disabled")).toBe(true);
      fireEvent.change(screen.getByLabelText(t.intake_server_mail_pick), { target: { value: "a1" } });
      fireEvent.click(apply);
      await waitFor(() => expect(ipc.intakeServerMailApply).toHaveBeenCalledWith("a1"));
      expect(await screen.findByText(t.intake_server_mail_done)).toBeTruthy();
      cleanup();
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ connected: false, online: false, addr: "", name: "", role: null, error: null });
      await openSettings();
      expect(screen.queryByText(t.intake_server_mail)).toBeNull();
    });

    it("marks which AITerm mail account the server is already using", async () => {
      vi.mocked(mailListAccounts).mockResolvedValue([
        { id: "a1", email: "bot@example.com", smtp_host: "smtp.example.com", enabled: true },
        { id: "a2", email: "other@example.com", smtp_host: "smtp.example.com", enabled: true },
      ] as never);
      vi.mocked(ipc.intakeServerMailStatus).mockResolvedValue({ settings: { smtp_host: "smtp.example.com", smtp_port: 587, imap_host: "imap.example.com", imap_port: 993, username: "bot@example.com", from: "bot@example.com" }, configured: true });
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      expect(await screen.findByRole("option", { name: `bot@example.com（${t.intake_server_mail_applied_tag}）` })).toBeTruthy();
      expect(screen.getByRole("option", { name: "other@example.com" })).toBeTruthy();
      fireEvent.change(screen.getByLabelText(t.intake_server_mail_pick), { target: { value: "a2" } });
      expect(screen.getByText(t.intake_server_mail_this_not)).toBeTruthy();
      fireEvent.change(screen.getByLabelText(t.intake_server_mail_pick), { target: { value: "a1" } });
      expect(screen.getByText(t.intake_server_mail_this_applied)).toBeTruthy();
    });

    it("saves the server AI settings with the key, then clears the key box", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      expect(await screen.findByText(t.intake_server_ai_off)).toBeTruthy();
      const save = screen.getByRole("button", { name: t.intake_server_ai_save });
      expect(save.matches(":disabled")).toBe(true);
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_provider), { target: { value: "openai" } });
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_model), { target: { value: " gpt-x " } });
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_key), { target: { value: "sk-secret" } });
      vi.mocked(ipc.intakeServerAiStatus).mockResolvedValue({ settings: { provider: "openai", model: "gpt-x", base_url: "" }, configured: true });
      fireEvent.click(save);
      await waitFor(() => expect(ipc.intakeServerAiApply).toHaveBeenCalledWith("openai", "gpt-x", "", "sk-secret"));
      expect(await screen.findByText(t.intake_server_ai_saved)).toBeTruthy();
      expect((screen.getByLabelText(t.intake_server_ai_key) as HTMLInputElement).value).toBe("");
      expect(await screen.findByText(t.intake_server_ai_on)).toBeTruthy();
    });

    it("loads the model list into the model field's dropdown using unsaved values", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerAiModels).mockResolvedValue(["gpt-a", "gpt-b"]);
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      const load = await screen.findByRole("button", { name: t.intake_server_ai_load_models });
      expect(load.matches(":disabled")).toBe(true);
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_provider), { target: { value: "openai" } });
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_key), { target: { value: "typed-key" } });
      fireEvent.click(load);
      await waitFor(() => expect(ipc.intakeServerAiModels).toHaveBeenCalledWith("openai", "", "typed-key"));
      expect(await screen.findByText(t.intake_server_ai_models_loaded.replace("{n}", "2"))).toBeTruthy();
      expect(document.querySelectorAll("#intake-ai-models option")).toHaveLength(2);
    });

    it("tests the connection and shows the result or the reason, and a later edit clears the old result", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerAiTest).mockResolvedValueOnce({ ok: false, ms: 80, message: "AI 回應 HTTP 401：Incorrect API key" });
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      fireEvent.change(await screen.findByLabelText(t.intake_server_ai_provider), { target: { value: "openai" } });
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_model), { target: { value: "gpt-x" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_server_ai_test }));
      expect((await screen.findByText(new RegExp(t.intake_server_ai_test_fail))).textContent).toContain("Incorrect API key");
      expect(ipc.intakeServerAiTest).toHaveBeenCalledWith("openai", "gpt-x", "", "");
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_key), { target: { value: "k2" } });
      expect(screen.queryByText(new RegExp(t.intake_server_ai_test_fail))).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: t.intake_server_ai_test }));
      expect(await screen.findByText(new RegExp(t.intake_server_ai_test_ok))).toBeTruthy();
    });

    it("shows the last real call result on a configured server AI", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerAiStatus).mockResolvedValue({ settings: { provider: "openai", model: "gpt-x", base_url: "" }, configured: true, health: { last_ok: null, last_ms: null, error: "AI 回應 HTTP 500：boom" } });
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      expect((await screen.findByText(new RegExp(t.intake_server_ai_last_fail))).textContent).toContain("boom");
    });

    it("logs the server in to a Claude subscription: open the browser, paste the code, finish; no API key box", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      fireEvent.change(await screen.findByLabelText(t.intake_server_ai_provider), { target: { value: "anthropic_oauth" } });
      expect(screen.queryByLabelText(t.intake_server_ai_key)).toBeNull();
      expect(screen.getByText(t.intake_server_ai_login_none)).toBeTruthy();
      expect(screen.queryByRole("button", { name: t.intake_server_ai_logout })).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: t.intake_server_ai_login }));
      await waitFor(() => expect(ipc.intakeServerAiLoginStart).toHaveBeenCalledWith("anthropic_oauth"));
      const finish = await screen.findByRole("button", { name: t.intake_server_ai_login_finish });
      expect(finish.matches(":disabled")).toBe(true);
      expect(screen.getByRole("link", { name: t.intake_server_ai_login_open }).getAttribute("href")).toContain("claude.ai/oauth");
      vi.mocked(ipc.intakeServerAiStatus).mockResolvedValue({ settings: { provider: "anthropic_oauth", model: "claude-x", base_url: "" }, configured: true, login: "ok" });
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_login_paste), { target: { value: "code#state" } });
      fireEvent.click(finish);
      await waitFor(() => expect(ipc.intakeServerAiLoginComplete).toHaveBeenCalledWith("anthropic_oauth", "code#state"));
      await waitFor(() => expect(ipc.intakeServerAiModels).toHaveBeenCalledWith("anthropic_oauth", "", ""));
      expect(await screen.findByText(t.intake_server_ai_login_ok)).toBeTruthy();
      expect(screen.queryByLabelText(t.intake_server_ai_login_paste)).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: t.intake_server_ai_logout }));
      await waitFor(() => expect(ipc.intakeServerAiLogout).toHaveBeenCalled());
    });

    it.each([["codex_oauth", "ChatGPT 訂閱"], ["antigravity_oauth", "Gemini 訂閱"]])("logs the server in to %s through the browser callback: no paste box, waits, then shows logged in", async (id, label) => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      let finish: () => void = () => {};
      vi.mocked(ipc.intakeServerAiLoginBrowser).mockImplementationOnce(() => new Promise<void>((r) => { finish = r; }));
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      const select = await screen.findByLabelText(t.intake_server_ai_provider);
      expect(screen.getByRole("option", { name: label })).toBeTruthy();
      fireEvent.change(select, { target: { value: id } });
      expect(screen.queryByLabelText(t.intake_server_ai_key)).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: t.intake_server_ai_login }));
      await waitFor(() => expect(ipc.intakeServerAiLoginBrowser).toHaveBeenCalledWith(id));
      expect(ipc.intakeServerAiLoginStart).not.toHaveBeenCalled();
      expect(await screen.findByText(t.intake_server_ai_login_waiting)).toBeTruthy();
      expect(screen.queryByLabelText(t.intake_server_ai_login_paste)).toBeNull();
      vi.mocked(ipc.intakeServerAiStatus).mockResolvedValue({ settings: { provider: id, model: "", base_url: "" }, configured: false, login: "ok" });
      vi.mocked(ipc.intakeServerAiModels).mockResolvedValueOnce(["m-a", "m-b"]);
      expect(ipc.intakeServerAiModels).not.toHaveBeenCalled();
      finish();
      expect(await screen.findByText(t.intake_server_ai_login_ok)).toBeTruthy();
      await waitFor(() => expect(ipc.intakeServerAiModels).toHaveBeenCalledWith(id, "", ""));
      expect(await screen.findByText(t.intake_server_ai_models_loaded.replace("{n}", "2"))).toBeTruthy();
      expect(screen.queryByText(t.intake_server_ai_login_waiting)).toBeNull();
      expect(screen.getByRole("button", { name: t.intake_server_ai_logout })).toBeTruthy();
      expect(screen.getByText(t.intake_server_ai_login_pick_model)).toBeTruthy();
    });

    it("does not show the saved login as this provider's while a different provider is picked but not saved", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerAiStatus).mockResolvedValue({ settings: { provider: "anthropic_oauth", model: "claude-x", base_url: "" }, configured: true, login: "ok" });
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      expect(await screen.findByText(t.intake_server_ai_login_ok)).toBeTruthy();
      fireEvent.change(screen.getByLabelText(t.intake_server_ai_provider), { target: { value: "codex_oauth" } });
      expect(screen.queryByText(t.intake_server_ai_login_ok)).toBeNull();
      expect(screen.getByText(t.intake_server_ai_login_none)).toBeTruthy();
      expect(screen.queryByRole("button", { name: t.intake_server_ai_logout })).toBeNull();
    });

    it("a failed browser login shows the reason and leaves the card usable", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerAiLoginBrowser).mockRejectedValueOnce("無法在 1455 埠啟動本機回呼伺服器");
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      await goSec(t.intake_nav_s_ai);
      fireEvent.change(await screen.findByLabelText(t.intake_server_ai_provider), { target: { value: "codex_oauth" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_server_ai_login }));
      expect((await screen.findByRole("alert")).textContent).toContain("1455");
      expect(screen.queryByText(t.intake_server_ai_login_waiting)).toBeNull();
      expect(screen.getByRole("button", { name: t.intake_server_ai_login }).matches(":disabled")).toBe(false);
    });

    it("says so when the server's subscription login has expired and shows why", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerAiStatus).mockResolvedValue({ settings: { provider: "anthropic_oauth", model: "claude-x", base_url: "" }, configured: true, login: "needs_login", login_error: "續期失敗（HTTP 400）" });
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      expect((await screen.findByText(new RegExp(t.intake_server_ai_login_expired))).textContent).toContain("HTTP 400");
      expect(screen.getByRole("button", { name: t.intake_server_ai_login })).toBeTruthy();
    });

    it("asks for no key when the provider is Ollama, and shows the AI card only while connected", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_nav_s_ai);
      fireEvent.change(await screen.findByLabelText(t.intake_server_ai_provider), { target: { value: "ollama" } });
      expect(screen.queryByLabelText(t.intake_server_ai_key)).toBeNull();
      cleanup();
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ connected: false, online: false, addr: "", name: "", role: null, error: null });
      await openSettings();
      expect(screen.queryByText(t.intake_server_ai)).toBeNull();
    });

    it("lets any member keep this computer's reference folders for the project, saved locally, with a clear note that server paths are not used", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      vi.mocked(ipc.intakeRemoteRefsGet).mockResolvedValue({ shared: ["/Users/me/faq"], internal: [] });
      await openSettings();
      await goSec(t.intake_nav_s_refs);
      expect(await screen.findByText("/Users/me/faq")).toBeTruthy();
      expect(screen.getByText(t.intake_local_refs_hint)).toBeTruthy();
      const input = screen.getByLabelText(`${t.intake_local_refs} ${t.intake_refs_internal_label} ${t.intake_refs_path}`);
      fireEvent.change(input, { target: { value: " /Users/me/notes " } });
      fireEvent.click(screen.getByRole("button", { name: `${t.intake_local_refs} ${t.intake_refs_internal_label} ${t.intake_refs_add}` }));
      await waitFor(() => expect(ipc.intakeRemoteRefsSet).toHaveBeenCalledWith(expect.any(String), ["/Users/me/faq"], ["/Users/me/notes"]));
      expect(await screen.findByText("/Users/me/notes")).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: `${t.intake_local_refs} ${t.intake_refs_shared_label} ${t.intake_local_refs_remove} /Users/me/faq` }));
      await waitFor(() => expect(ipc.intakeRemoteRefsSet).toHaveBeenLastCalledWith(expect.any(String), [], ["/Users/me/notes"]));
    });

    it("shows the reason and keeps the list when the computer rejects a folder", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      vi.mocked(ipc.intakeRemoteRefsSet).mockRejectedValueOnce("這台電腦上找不到這個資料夾：/nope");
      await openSettings();
      await goSec(t.intake_nav_s_refs);
      const input = await screen.findByLabelText(`${t.intake_local_refs} ${t.intake_refs_shared_label} ${t.intake_refs_path}`);
      fireEvent.change(input, { target: { value: "/nope" } });
      fireEvent.click(screen.getByRole("button", { name: `${t.intake_local_refs} ${t.intake_refs_shared_label} ${t.intake_refs_add}` }));
      expect((await screen.findByRole("alert")).textContent).toContain("找不到");
      expect((input as HTMLInputElement).value).toBe("/nope");
    });

    it("shows whether Claude Code works on the server and saves the runner settings (admin)", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerRunnerStatus).mockResolvedValue({ settings: { claude_path: "claude", max_concurrent: 1, timeout_secs: 600, max_turns: 20 }, availability: { checked: true, available: false, version: null, error: "找不到或無法執行 claude" }, running: 0 });
      await openSettings();
      await goSec(t.intake_nav_s_runner);
      expect(await screen.findByText(t.intake_runner_bad)).toBeTruthy();
      expect(screen.getByText(/找不到或無法執行 claude/)).toBeTruthy();
      fireEvent.change(screen.getByLabelText(t.intake_runner_path), { target: { value: "/usr/local/bin/claude" } });
      fireEvent.change(screen.getByLabelText(t.intake_runner_concurrent), { target: { value: "2" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_runner_save }));
      await waitFor(() => expect(ipc.intakeServerRunnerApply).toHaveBeenCalledWith("/usr/local/bin/claude", 2, 600, 20));
      expect(await screen.findByText(t.intake_runner_ok)).toBeTruthy();
      expect(screen.getByText(/2\.1\.330/)).toBeTruthy();
    });

    it("an admin sets how long the server keeps its records, with 0 meaning forever", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_nav_s_retention);
      const audit = (await screen.findByLabelText(t.intake_retention_audit)) as HTMLInputElement;
      expect(audit.value).toBe("365");
      expect((screen.getByLabelText(t.intake_retention_system) as HTMLInputElement).value).toBe("30");
      fireEvent.change(audit, { target: { value: "90" } });
      fireEvent.change(screen.getByLabelText(t.intake_retention_system), { target: { value: "0" } });
      expect(screen.getByText(t.intake_retention_forever)).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: t.intake_retention_save }));
      await waitFor(() => expect(ipc.intakeServerRetentionApply).toHaveBeenCalledWith(90, 0));
      expect(await screen.findByText(t.intake_retention_saved)).toBeTruthy();
    });

    it("a member sees the retention but cannot change it, and an old server says to update", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      await openSettings();
      await goSec(t.intake_nav_s_retention);
      await screen.findByDisplayValue("365");
      expect(screen.getByRole("button", { name: t.intake_retention_save }).matches(":disabled")).toBe(true);
      cleanup();
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerRetentionStatus).mockResolvedValue(null);
      await openSettings();
      await goSec(t.intake_nav_s_retention);
      expect(await screen.findByText(t.intake_retention_old_server)).toBeTruthy();
      expect(screen.queryByRole("button", { name: t.intake_retention_save })).toBeNull();
    });

    it("lets a member see the runner but not change it", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      await openSettings();
      await goSec(t.intake_nav_s_runner);
      await screen.findByText(t.intake_runner_ok);
      expect(screen.getByRole("button", { name: t.intake_runner_save }).matches(":disabled")).toBe(true);
    });

    it("offers the auto-process switch only while connected and saves it with the project config", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      const box = (await screen.findByLabelText(t.intake_auto_process)) as HTMLInputElement;
      expect(box.checked).toBe(false);
      fireEvent.click(box);
      fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
      await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => (c[1] as { auto_process?: boolean }).auto_process === true)).toBe(true));
      cleanup();
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ connected: false, online: false, addr: "", name: "", role: null, error: null });
      await openSettings();
      expect(screen.queryByLabelText(t.intake_auto_process)).toBeNull();
    });

    it("lets the admin pick several server connections and a permission for auto-processed items, only while auto-processing is on", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      const box = (await screen.findByLabelText(t.intake_auto_process)) as HTMLInputElement;
      expect(screen.queryByRole("button", { name: new RegExp(`^${t.intake_nav_db}`) })).toBeNull();
      fireEvent.click(box);
      await goSec(t.intake_nav_db);
      fireEvent.click(await screen.findByLabelText(/銷售庫/, { selector: "input" }));
      fireEvent.click(screen.getByLabelText(/庫存庫/, { selector: "input" }));
      const mode = screen.getByLabelText(t.intake_db_mode) as HTMLSelectElement;
      expect(mode.value).toBe("read");
      expect(Array.from(mode.options).map((o) => o.value)).toEqual(["read", "approve", "write"]);
      fireEvent.change(mode, { target: { value: "approve" } });
      expect(screen.getByText(t.intake_db_hint)).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
      await waitFor(() =>
        expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => {
          const x = c[1] as { db_conns?: string[]; db_mode?: string };
          return JSON.stringify(x.db_conns) === JSON.stringify(["c1", "c2"]) && x.db_mode === "approve";
        })).toBe(true),
      );
    });

    describe("MCP servers in project settings", () => {
      const mcp = (id: string, name: string, over: Partial<ipc.IntakeMcpServer> = {}): ipc.IntakeMcpServer => ({
        id, name, enabled: true, transport: "http", command: "", args: [], env_keys: [], url: "https://x/mcp", header_keys: [], tools: { mode: "all", names: [] }, env_set: {}, header_set: {}, ...over,
      });
      const lastSaved = () => vi.mocked(ipc.intakeSetConfig).mock.calls.at(-1)![1] as ipc.IntakeConfig;
      const save = () => fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));

      it("the admin card shows only when connected as admin", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        vi.mocked(ipc.intakeMcpServers).mockResolvedValue([mcp("gh", "GitHub 工具")]);
        await openSettings();
        await goSec(t.intake_nav_s_mcp);
        expect(await screen.findByRole("button", { name: t.intake_mcp_add })).toBeTruthy();
        cleanup();
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
        await openSettings();
        await goSec(t.intake_sec_flow);
        await screen.findByLabelText(t.intake_auto_process);
        expect(screen.queryByRole("button", { name: new RegExp(`^${t.intake_nav_s_mcp}`) })).toBeNull();
        cleanup();
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ connected: false, online: false, addr: "", name: "", role: null, error: null });
        await openSettings();
        expect(screen.queryByRole("button", { name: t.intake_mcp_add })).toBeNull();
      });

      it("ticking servers writes mcp_servers and shows the risk note only once something is ticked", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        vi.mocked(ipc.intakeMcpServers).mockResolvedValue([mcp("gh", "GitHub 工具"), mcp("web", "網頁抓取")]);
        await openSettings();
        await goSec(t.intake_sec_flow);
        fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
        await goSec(t.intake_nav_mcp);
        expect(screen.queryByText(t.intake_mcp_risk)).toBeNull();
        fireEvent.click(await screen.findByRole("checkbox", { name: /GitHub 工具/ }));
        fireEvent.click(screen.getByRole("checkbox", { name: /網頁抓取/ }));
        expect(screen.getByText(t.intake_mcp_risk)).toBeTruthy();
        fireEvent.click(screen.getByRole("checkbox", { name: /GitHub 工具/ }));
        save();
        await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig)).toHaveBeenCalled());
        expect(lastSaved().mcp_servers).toEqual(["web"]);
      });

      it("a disabled server is greyed and marked; it cannot be newly ticked but an already ticked one stays and can be unticked", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        vi.mocked(ipc.intakeMcpServers).mockResolvedValue([mcp("off", "停用的", { enabled: false }), mcp("old", "舊的", { enabled: false })]);
        vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ auto_process: true, mcp_servers: ["old"] }));
        render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
        fireEvent.click(await screen.findByText(t.intake_settings));
        await goSec(t.intake_nav_mcp);
        const off = (await screen.findByRole("checkbox", { name: /停用的/ })) as HTMLInputElement;
        const old = screen.getByRole("checkbox", { name: /舊的/ }) as HTMLInputElement;
        expect(off.disabled).toBe(true);
        expect(off.checked).toBe(false);
        expect(old.disabled).toBe(false);
        expect(old.checked).toBe(true);
        expect(screen.getAllByText(t.intake_mcp_disabled_chip).length).toBeGreaterThanOrEqual(2);
        fireEvent.click(old);
        save();
        await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig)).toHaveBeenCalled());
        expect(lastSaved().mcp_servers).toEqual([]);
      });

      it("the external-askers switch is off by default, warns in red when turned on, and is saved as mcp_external", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        vi.mocked(ipc.intakeMcpServers).mockResolvedValue([mcp("gh", "GitHub 工具")]);
        await openSettings();
        await goSec(t.intake_sec_flow);
        fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
        await goSec(t.intake_nav_mcp);
        const box = (await screen.findByLabelText(t.intake_mcp_external)) as HTMLInputElement;
        expect(box.checked).toBe(false);
        expect(screen.queryByText(t.intake_mcp_external_warn)).toBeNull();
        fireEvent.click(box);
        expect(screen.getByText(t.intake_mcp_external_warn)).toBeTruthy();
        save();
        await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig)).toHaveBeenCalled());
        expect(lastSaved().mcp_external).toBe(true);
      });

      it("connected: no aiterm-tools scope checkboxes (that is a desktop-only setting)", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        await openSettings();
        await goSec(t.intake_sec_flow);
        fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
        await goSec(t.intake_nav_mcp);
        await screen.findByLabelText(t.intake_mcp_external);
        expect(screen.queryByLabelText(t.intake_mcp_scope_database)).toBeNull();
      });

      it("a project save the server refuses (unknown or newly ticked disabled server) shows the server's message", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
        vi.mocked(ipc.intakeSetConfig).mockRejectedValueOnce("mcp 伺服器 gone 已停用，不能新勾選");
        await openSettings();
        save();
        expect((await screen.findByRole("alert")).textContent).toContain("已停用，不能新勾選");
      });

      it("local mode: points to Settings for managing servers, lists the local ones, and has the five scope boxes with database and knowledge ticked by default", async () => {
        vi.mocked(ipc.intakeMcpServers).mockResolvedValue([mcp("loc", "本機的")]);
        await openSettings();
        await goSec(t.intake_nav_mcp);
        expect(await screen.findByText(t.intake_mcp_local_manage)).toBeTruthy();
        expect(await screen.findByRole("checkbox", { name: /本機的/ })).toBeTruthy();
        const box = (k: "database" | "knowledge" | "coordination" | "computer" | "canvas") => screen.getByLabelText(t[`intake_mcp_scope_${k}` as const]) as HTMLInputElement;
        expect([box("database").checked, box("knowledge").checked, box("coordination").checked, box("computer").checked, box("canvas").checked]).toEqual([true, true, false, false, false]);
        expect(screen.getByText(t.intake_mcp_scope_hint)).toBeTruthy();
        fireEvent.click(box("computer"));
        save();
        await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig)).toHaveBeenCalled());
        expect(lastSaved().mcp_tools_scope).toEqual(["database", "knowledge", "computer"]);
      });

      it("local mode: unticking everything is treated as the default again", async () => {
        await openSettings();
        await goSec(t.intake_nav_mcp);
        const box = async (k: "database" | "knowledge") => (await screen.findByLabelText(t[`intake_mcp_scope_${k}` as const])) as HTMLInputElement;
        fireEvent.click(await box("database"));
        fireEvent.click(await box("knowledge"));
        expect((await box("database")).checked).toBe(true);
        expect((await box("knowledge")).checked).toBe(true);
        save();
        await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig)).toHaveBeenCalled());
        expect(lastSaved().mcp_tools_scope ?? []).toEqual([]);
      });

      it("a member sees the picker read-only", async () => {
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
        vi.mocked(ipc.intakeMcpServers).mockResolvedValue([mcp("gh", "GitHub 工具")]);
        vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ auto_process: true }));
        render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
        fireEvent.click(await screen.findByText(t.intake_settings));
        await goSec(t.intake_nav_mcp);
        expect((await screen.findByRole("checkbox", { name: /GitHub 工具/ })).matches(":disabled")).toBe(true);
      });
    });

    it("an admin can share a local connection to the server from here and it is picked automatically; a member cannot", async () => {
      const serverDb = await import("../../ipc/serverDb");
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
      await goSec(t.intake_nav_db);
      // 只列出 server 上還沒有同名連線的本機連線（銷售庫已在 server）
      const share = await screen.findByRole("button", { name: `${t.ac_sdb_share} 本機新庫` });
      expect(screen.queryByRole("button", { name: `${t.ac_sdb_share} 銷售庫` })).toBeNull();
      vi.mocked(serverDb.listServerDbConns).mockResolvedValueOnce([
        { id: "c1", name: "銷售庫", db_type: "sqlite", database: "" },
        { id: "c3", name: "本機新庫", db_type: "mysql", database: "" },
      ]);
      fireEvent.click(share);
      await waitFor(() => expect(serverDb.shareDbConnection).toHaveBeenCalledWith("L2"));
      expect(await screen.findByText(t.ac_sdb_shared("本機新庫"))).toBeTruthy();
      expect((screen.getByLabelText(/本機新庫/, { selector: "input" }) as HTMLInputElement).checked).toBe(true);
      cleanup();
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      await openSettings();
      expect(screen.queryByRole("button", { name: `${t.ac_sdb_share} 本機新庫` })).toBeNull();
    });

    it("the held-message switch is on by default and its days and per-sender limit are saved with the settings", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_senders);
      const sw = (await screen.findByLabelText(t.intake_held_enable)) as HTMLInputElement;
      expect(sw.checked).toBe(true);
      fireEvent.change(screen.getByLabelText(t.intake_held_days), { target: { value: "3" } });
      fireEvent.change(screen.getByLabelText(t.intake_held_max), { target: { value: "5" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
      await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => {
        const x = c[1] as { held_enabled?: boolean; held_days?: number; held_max_per_sender?: number };
        return x.held_enabled !== false && x.held_days === 3 && x.held_max_per_sender === 5;
      })).toBe(true));
      fireEvent.click(sw);
      expect(screen.queryByLabelText(t.intake_held_days)).toBeNull();
    });

    it("an admin can test a shared connection and sees the reason when it fails", async () => {
      const serverDb = await import("../../ipc/serverDb");
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
      await goSec(t.intake_nav_db);
      fireEvent.click(await screen.findByRole("button", { name: `${t.ac_sdb_test} 銷售庫` }));
      await waitFor(() => expect(serverDb.testServerDbConn).toHaveBeenCalledWith("c1"));
      expect(await screen.findByText(t.ac_sdb_test_ok("銷售庫"))).toBeTruthy();
      vi.mocked(serverDb.testServerDbConn).mockRejectedValueOnce("server 上沒有 DB2 sidecar，請放到 …/db2-sidecar");
      fireEvent.click(screen.getByRole("button", { name: `${t.ac_sdb_test} 庫存庫` }));
      expect((await screen.findByRole("alert")).textContent).toContain("db2-sidecar");
    });

    it("deleting a shared connection asks first, removes it from the server and from the picked list; cancelling does nothing", async () => {
      const serverDb = await import("../../ipc/serverDb");
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
      await goSec(t.intake_nav_db);
      fireEvent.click(await screen.findByLabelText(/銷售庫/, { selector: "input" }));
      confirmDialog.mockResolvedValueOnce(false);
      fireEvent.click(screen.getByRole("button", { name: `${t.ac_ss_delete} 銷售庫` }));
      await waitFor(() => expect(confirmDialog).toHaveBeenCalled());
      expect(serverDb.deleteServerDbConn, "取消就不刪").not.toHaveBeenCalled();
      vi.mocked(serverDb.listServerDbConns).mockResolvedValueOnce([{ id: "c2", name: "庫存庫", db_type: "postgresql", database: "stock" }]);
      fireEvent.click(screen.getByRole("button", { name: `${t.ac_ss_delete} 銷售庫` }));
      await waitFor(() => expect(serverDb.deleteServerDbConn).toHaveBeenCalledWith("c1"));
      await waitFor(() => expect(screen.queryByLabelText(/銷售庫/, { selector: "input" })).toBeNull());
      fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
      await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => !(c[1] as { db_conns?: string[] }).db_conns?.includes("c1"))).toBe(true));
    });

    it("members get no test or delete buttons", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      vi.mocked(ipc.intakeGetConfig).mockResolvedValue(cfgView({ auto_process: true }));
      render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
      fireEvent.click(await screen.findByText(t.intake_settings));
      await goSec(t.intake_nav_db);
      await screen.findByLabelText(/銷售庫/, { selector: "input" });
      expect(screen.queryByRole("button", { name: `${t.ac_sdb_test} 銷售庫` })).toBeNull();
      expect(screen.queryByRole("button", { name: `${t.ac_ss_delete} 銷售庫` })).toBeNull();
    });

    it("sharing a DB2 connection without a sidecar on the server warns right away", async () => {
      const serverDb = await import("../../ipc/serverDb");
      vi.mocked(serverDb.shareDbConnection).mockResolvedValueOnce({ id: "c3", name: "本機新庫", db_type: "mysql", database: "", warning: "已分享，但 server 上還沒有 DB2 sidecar" });
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
      await goSec(t.intake_nav_db);
      fireEvent.click(await screen.findByRole("button", { name: `${t.ac_sdb_share} 本機新庫` }));
      expect((await screen.findByTestId("server-db-share-warning")).textContent).toContain("DB2 sidecar");
    });

    it("unchecking a connection removes it from the saved list", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      fireEvent.click(await screen.findByLabelText(t.intake_auto_process));
      await goSec(t.intake_nav_db);
      fireEvent.click(await screen.findByLabelText(/銷售庫/, { selector: "input" }));
      fireEvent.click(screen.getByLabelText(/庫存庫/, { selector: "input" }));
      fireEvent.click(screen.getByLabelText(/銷售庫/, { selector: "input" }));
      fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
      await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => JSON.stringify((c[1] as { db_conns?: string[] }).db_conns) === JSON.stringify(["c2"]))).toBe(true));
    });

    it("while connected, the dispatch target is the server's (direct by default, no terminal tab) and it saves with the project config", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      const sel = (await screen.findByLabelText(t.intake_set_route)) as HTMLSelectElement;
      expect(sel.value).toBe("direct");
      expect(Array.from(sel.options).map((o) => o.value)).toEqual(["direct", "board", "canvas", "system"]);
      expect(screen.getByText(t.intake_server_route_hint_direct)).toBeTruthy();
      fireEvent.change(sel, { target: { value: "canvas" } });
      expect(screen.getByText(t.intake_server_route_hint_canvas)).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
      await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => (c[1] as { server_route?: string }).server_route === "canvas")).toBe(true));
    });

    it("the system route asks for a server system and says so until one is chosen", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      await openSettings();
      await goSec(t.intake_sec_flow);
      fireEvent.change(await screen.findByLabelText(t.intake_set_route), { target: { value: "system" } });
      expect(screen.getByText(t.intake_system_required)).toBeTruthy();
      const sys = (await screen.findByLabelText(t.intake_set_system)) as HTMLSelectElement;
      expect(await screen.findByRole("option", { name: "server 上的訂單系統" })).toBeTruthy();
      expect(screen.queryByRole("option", { name: "訂單系統" }), "不能列出本機自己的系統").toBeNull();
      fireEvent.change(sys, { target: { value: "ss1" } });
      expect(screen.queryByText(t.intake_system_required)).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
      await waitFor(() => expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => (c[1] as { server_system_id?: string }).server_system_id === "ss1")).toBe(true));
    });

    it("conversation memory is on by default with the agreed limits, can be tuned, and is saved with the project config in both modes", async () => {
      for (const connected of [true, false]) {
        cleanup();
        vi.mocked(ipc.intakeSetConfig).mockReset().mockResolvedValue(undefined);
        vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(connected ? remoteStatus("admin") : { connected: false, online: false, addr: "", name: "", role: null, error: null });
        await openSettings();
        await goSec(t.intake_sec_flow);
        const box = (await screen.findByLabelText(t.intake_thread_context)) as HTMLInputElement;
        expect(box.checked).toBe(true);
        expect((screen.getByLabelText(t.intake_thread_items) as HTMLInputElement).value).toBe("5");
        expect((screen.getByLabelText(t.intake_thread_chars) as HTMLInputElement).value).toBe("4000");
        expect((screen.getByLabelText(t.intake_thread_days) as HTMLInputElement).value).toBe("30");
        expect((screen.getByLabelText(t.intake_thread_group_hours) as HTMLInputElement).value).toBe("2");
        expect((screen.getByLabelText(t.intake_thread_external) as HTMLInputElement).checked).toBe(true);
        fireEvent.change(screen.getByLabelText(t.intake_thread_items), { target: { value: "3" } });
        fireEvent.click(screen.getByLabelText(t.intake_thread_external));
        fireEvent.click(screen.getByRole("button", { name: t.intake_set_save }));
        await waitFor(() =>
          expect(vi.mocked(ipc.intakeSetConfig).mock.calls.some((c) => (c[1] as { thread_context_items?: number; thread_context_external?: boolean }).thread_context_items === 3 && (c[1] as { thread_context_external?: boolean }).thread_context_external === false)).toBe(true),
        );
        fireEvent.click(box);
        expect(screen.queryByLabelText(t.intake_thread_items)).toBeNull();
      }
    });

    it("in local mode the desktop dispatch targets (including the terminal tab) stay as they were", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ connected: false, online: false, addr: "", name: "", role: null, error: null });
      await openSettings();
      await goSec(t.intake_sec_flow);
      const sel = (await screen.findByLabelText(t.intake_set_route)) as HTMLSelectElement;
      expect(Array.from(sel.options).map((o) => o.value)).toEqual(["terminal", "board", "canvas", "system"]);
      expect(screen.queryByText(t.intake_server_route_hint_direct)).toBeNull();
    });

    it("says Telegram is not active, with the reason, when the token is set but no project turned it on", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerTelegramStatus).mockResolvedValue({ settings: { owner_chat_id: "" }, has_token: true, listening: false, idle: true, error: null });
      await openSettings();
      fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_telegram) }));
      expect(await screen.findByText(t.intake_server_tg_idle)).toBeTruthy();
      expect(screen.getByText(t.intake_server_tg_idle_hint)).toBeTruthy();
      expect(screen.queryByText(t.intake_server_tg_listening)).toBeNull();
    });

    it("shows the server's Telegram state and saves the bot token and owner chat", async () => {
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("admin"));
      vi.mocked(ipc.intakeServerTelegramStatus).mockResolvedValue({ settings: { owner_chat_id: "111" }, has_token: true, listening: false, error: "另一個程式正在輪詢同一個機器人（HTTP 409）" });
      await openSettings();
      fireEvent.click(screen.getByRole("tab", { name: new RegExp(t.intake_sec_telegram) }));
      expect(await screen.findByText(t.intake_server_tg_waiting)).toBeTruthy();
      expect(screen.getByText(/HTTP 409/)).toBeTruthy();
      const save = screen.getByRole("button", { name: t.intake_server_tg_save });
      expect(save.matches(":disabled")).toBe(true);
      fireEvent.change(screen.getByLabelText(t.intake_server_tg_token), { target: { value: " 123:ABC " } });
      fireEvent.change(screen.getByLabelText(t.intake_server_tg_owner), { target: { value: "222" } });
      fireEvent.click(save);
      await waitFor(() => expect(ipc.intakeServerTelegramApply).toHaveBeenCalledWith("222", " 123:ABC "));
      expect(await screen.findByText(t.intake_server_tg_saved)).toBeTruthy();
      expect((screen.getByLabelText(t.intake_server_tg_token) as HTMLInputElement).value).toBe("");
    });

    it("does not let a member apply a mail account", async () => {
      vi.mocked(mailListAccounts).mockResolvedValue([{ id: "a1", email: "bot@example.com", enabled: true }] as never);
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue(remoteStatus("member"));
      await openSettings();
      await screen.findByText(t.intake_server_mail);
      expect(screen.getByLabelText(t.intake_server_mail_pick).matches(":disabled")).toBe(true);
      expect(screen.getByRole("button", { name: t.intake_server_mail_apply }).matches(":disabled")).toBe(true);
    });

    const connectedAs = (role: "admin" | "member" = "member") =>
      vi.mocked(ipc.intakeRemoteStatus).mockResolvedValue({ connected: true, online: true, addr: "h:1", name: "小華", role, error: null });

    it("offers 'handle this' on a queued item only while connected, and claims that item", async () => {
      connectedAs();
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ id: "q1", status: "queued" })]);
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      fireEvent.click(await screen.findByRole("button", { name: t.intake_claim }));
      await waitFor(() => expect(ipc.intakeRemoteClaim).toHaveBeenCalledWith("q1"));
    });

    it("shows server-made changes waiting for approval: only an admin can approve or reject", async () => {
      const pending = item({ id: "m1", status: "draft", reply_draft: "已修好", branch: "intake/abc123", merge_state: "pending" });
      vi.mocked(ipc.intakeList).mockResolvedValue([pending]);
      connectedAs("member");
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText(t.intake_merge_pending.replace("{branch}", "intake/abc123"))).toBeTruthy();
      expect(screen.queryByRole("button", { name: t.intake_merge_approve })).toBeNull();
      cleanup();
      connectedAs("admin");
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      fireEvent.click(await screen.findByRole("button", { name: t.intake_merge_approve }));
      await waitFor(() => expect(ipc.intakeRemoteMerge).toHaveBeenCalledWith("m1", true));
      fireEvent.click(screen.getByRole("button", { name: t.intake_merge_reject }));
      await waitFor(() => expect(ipc.intakeRemoteMerge).toHaveBeenCalledWith("m1", false));
    });

    it("says an item's changes were merged or rejected, with no buttons left", async () => {
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ id: "m2", status: "draft", reply_draft: "好", branch: "intake/x", merge_state: "merged" })]);
      connectedAs("admin");
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText(t.intake_merge_merged)).toBeTruthy();
      expect(screen.queryByRole("button", { name: t.intake_merge_approve })).toBeNull();
    });

    it("does not offer 'handle this' in local mode or on items that are not queued", async () => {
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ id: "q1", status: "queued" })]);
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      await screen.findByText(t.intake_action_reject);
      expect(screen.queryByRole("button", { name: t.intake_claim })).toBeNull();
      cleanup();
      connectedAs();
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ id: "p1", status: "pending" })]);
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      await screen.findByText(t.intake_action_approve);
      expect(screen.queryByRole("button", { name: t.intake_claim })).toBeNull();
    });

    it("shows who is handling a running item and who handled a drafted one", async () => {
      connectedAs();
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ id: "r1", status: "running", claimed_by: "小明" })]);
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText(t.intake_claim_running.replace("{name}", "小明"))).toBeTruthy();
      cleanup();
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ id: "d1", status: "draft", claimed_by: "小明", reply_draft: "回覆" })]);
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      expect(await screen.findByText(t.intake_claim_handled.replace("{name}", "小明"))).toBeTruthy();
    });

    it("shows the reason when claiming fails", async () => {
      connectedAs();
      vi.mocked(ipc.intakeRemoteClaim).mockRejectedValueOnce("沒有可用的分頁：請先在終端機分頁啟動 Claude Code");
      vi.mocked(ipc.intakeList).mockResolvedValue([item({ id: "q1", status: "queued" })]);
      wrap();
      fireEvent.click(await screen.findByText("壞掉了"));
      fireEvent.click(await screen.findByRole("button", { name: t.intake_claim }));
      expect((await screen.findByRole("alert")).textContent).toContain("沒有可用的分頁");
    });

    it("the connection button jumps to the shared-server page in Settings", async () => {
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      wrap();
      fireEvent.click(await screen.findByRole("button", { name: t.intake_conn_button }));
      expect(navigateMock).toHaveBeenCalledWith("/settings", { state: { tab: "sharedServer" } });
    });

    it("the connection button is there even when there are no projects yet", async () => {
      vi.mocked(ipc.intakeProjects).mockResolvedValue({ projects: [], unassigned: 0, legacy_settings: false });
      vi.mocked(ipc.intakeList).mockResolvedValue([]);
      render(<LocaleProvider><MemoryRouter><IntakeView /></MemoryRouter></LocaleProvider>);
      fireEvent.click(await screen.findByRole("button", { name: t.intake_conn_button }));
      expect(navigateMock).toHaveBeenCalledWith("/settings", { state: { tab: "sharedServer" } });
    });
  });
});
