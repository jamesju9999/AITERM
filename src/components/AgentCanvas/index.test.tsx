import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { LocaleProvider } from "../../contexts/LocaleContext";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue("/repo"),
  confirm: vi.fn().mockResolvedValue(true),
  message: vi.fn().mockResolvedValue(undefined),
  save: vi.fn().mockResolvedValue("/Users/me/驗收報告.html"),
}));
vi.mock("../../ipc/fs", () => ({ writeTextFile: vi.fn().mockResolvedValue(undefined) }));

// 抓住 tasks-updated 的回呼，測試裡手動觸發「後端說資料變了」。
// 畫布有好幾處訂閱 tasks-updated（載入資料、專案清單…）：全部都要收到，所以收集全部回呼。
let tasksUpdatedCbs: Array<() => void> = [];
let tasksUpdated: (() => void) | null = null;
vi.mock("../../ipc/tasks", () => ({
  listTasks: vi.fn(),
  listTokenUsage: vi.fn().mockResolvedValue({}),
  getTokenBudget: vi.fn().mockResolvedValue(null),
  setTokenBudget: vi.fn().mockResolvedValue(undefined),
  getProjectBrief: vi.fn().mockResolvedValue(null),
  setProjectBrief: vi.fn().mockResolvedValue(undefined),
  getTaskBoardConfig: vi.fn().mockResolvedValue({ max_concurrent: 3 }),
  // 本機專案沒有「由 server 執行」：回 null，頂列不畫那顆按鈕。
  getOrchestration: vi.fn().mockResolvedValue(null),
  setOrchestration: vi.fn().mockResolvedValue(undefined),
  approveMerge: vi.fn().mockResolvedValue(""),
  onTasksUpdated: vi.fn((cb: () => void) => {
    tasksUpdatedCbs.push(cb);
    tasksUpdated = () => tasksUpdatedCbs.forEach((c) => c());
    return Promise.resolve(() => {});
  }),
  readTranscript: vi.fn().mockResolvedValue(""),
  createTask: vi.fn().mockResolvedValue("bug-1"),
  addAttachment: vi.fn().mockResolvedValue({ id: "att", task_id: "bug-1", filename: "x", stored_path: "x" }),
  markTaskDone: vi.fn().mockResolvedValue(undefined),
  stopTask: vi.fn().mockResolvedValue(undefined),
  continueChat: vi.fn().mockResolvedValue({ dir: "/repo", line: "claude --resume s1" }),
  nudgeTask: vi.fn().mockResolvedValue(undefined),
  listCardMessages: vi.fn().mockResolvedValue([]),
  listFixChoices: vi.fn().mockResolvedValue([]),
  chooseFix: vi.fn().mockResolvedValue(undefined),
  deleteTask: vi.fn().mockResolvedValue(undefined),
  codexInfo: vi.fn().mockResolvedValue({ models: [], login: null, error: null }),
}));
vi.mock("../../ipc/agents", () => ({
  addClaudeToPath: vi.fn().mockResolvedValue("C:\\Users\\u\\.local\\bin"),
  listAgents: vi.fn(),
  askAgent: vi.fn(),
  createAgent: vi.fn().mockResolvedValue("new-agent"),
  updateAgent: vi.fn().mockResolvedValue(undefined),
  deleteAgent: vi.fn().mockResolvedValue(undefined),
  resolveAgent: vi.fn().mockResolvedValue(undefined),
  manualPauseState: vi.fn().mockResolvedValue({ all: false, agents: [] }),
  setManualPause: vi.fn().mockResolvedValue(undefined),
  mergeAgent: vi.fn().mockResolvedValue({ status: "merged" }),
  abortAgentMerge: vi.fn().mockResolvedValue(undefined),
  assignAgent: vi.fn().mockResolvedValue(undefined),
  overrideModule: vi.fn().mockResolvedValue(undefined),
  checkRepo: vi.fn().mockResolvedValue({ status: "ok", branch: "main" }),
  relocateRepo: vi.fn().mockResolvedValue({ agents: 1, missing_branches: [] }),
  initRepo: vi.fn().mockResolvedValue(undefined),
  openRepo: vi.fn().mockResolvedValue(undefined),
  verifyReport: vi.fn().mockResolvedValue({ report: null, images: {} }),
  acceptVerification: vi.fn().mockResolvedValue(undefined),
  checkTools: vi.fn(),
  setDbSkill: vi.fn().mockResolvedValue(undefined),
  setAgentSystems: vi.fn().mockResolvedValue(undefined),
  listDbQueries: vi.fn(),
  getReferences: vi.fn(),
  setReferences: vi.fn(),
  listSkills: vi.fn(),
  readSkill: vi.fn(),
  missingSkills: vi.fn(),
  setCustomSkills: vi.fn().mockResolvedValue(undefined),
  listSkillUses: vi.fn(),
  listReferenceReads: vi.fn(),
  projectRepo: vi.fn(),
  setProjectRepo: vi.fn().mockResolvedValue(undefined),
  deleteAllAgents: vi.fn().mockResolvedValue(2),
}));
vi.mock("../../ipc/systems", () => ({
  systemsList: vi.fn().mockResolvedValue([
    { id: "sys1", name: "訂單系統", start_url: "https://x/", allowed_hosts: ["x"], mode: "autonomous", rules: [], enabled: true },
  ]),
}));
vi.mock("../../ipc/schedules", () => ({
  listSchedules: vi.fn().mockResolvedValue([]),
  saveSchedule: vi.fn().mockResolvedValue("s-new"),
  deleteSchedule: vi.fn().mockResolvedValue(undefined),
  setScheduleEnabled: vi.fn().mockResolvedValue(undefined),
  runScheduleNow: vi.fn().mockResolvedValue(""),
  parseSpec: (json: string) => {
    try {
      return JSON.parse(json);
    } catch {
      return {};
    }
  },
}));
vi.mock("../../ipc/formations", () => ({
  formationsState: vi.fn(),
  createFormation: vi.fn().mockResolvedValue("f-new"),
  saveFormationAs: vi.fn().mockResolvedValue("f-new"),
  renameFormation: vi.fn().mockResolvedValue(undefined),
  deleteFormation: vi.fn().mockResolvedValue(undefined),
  switchFormation: vi.fn().mockResolvedValue({ status: "switched" }),
  requestFormationSwitch: vi.fn().mockResolvedValue(undefined),
  cancelFormationSwitch: vi.fn().mockResolvedValue(undefined),
  listRetiredAgents: vi.fn(),
}));
vi.mock("../../ipc/db", async () => ({
  ...(await vi.importActual<typeof import("../../ipc/db")>("../../ipc/db")),
  dbListConnections: vi.fn().mockResolvedValue([
    { id: "dev", name: "HTBKTW-DEV", db_type: "sqlite", host: "", port: 0, database: "dev.db", username: "", is_connected: false },
    { id: "prod", name: "HTBKTW-PROD", db_type: "postgresql", host: "h", port: 5432, database: "p", username: "u", is_connected: false },
  ]),
}));
vi.mock("../../ipc/projects", () => ({
  listProjects: vi.fn().mockResolvedValue([
    { id: "p1", name: "HTBKTW", description: "", path: "/p", status: "ok", counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null },
  ]),
  createProject: vi.fn().mockResolvedValue("p-new"),
  openProject: vi.fn().mockResolvedValue("p-open"),
  usedDirs: vi.fn().mockResolvedValue(["/repo/htbktw"]),
  usedLabels: vi.fn().mockResolvedValue([]),
}));
vi.mock("../../ipc/provider", () => ({ listProviders: vi.fn().mockResolvedValue([]) }));
vi.mock("../../ipc/ai", async () => ({
  ...(await vi.importActual<typeof import("../../ipc/ai")>("../../ipc/ai")),
  invokeAiComplete: vi.fn(),
  invokeAiChat: vi.fn(),
}));
// ModelPickerButton 會拉配額資訊。
vi.mock("../../ipc/usage", () => ({
  usageQuota: vi.fn().mockResolvedValue({ status: "not_applicable", provider_id: "x" }),
  usageQuotaAll: vi.fn().mockResolvedValue([]),
  primaryWindow: () => null,
}));
vi.mock("../../ipc/questions", async () => {
  const actual = await vi.importActual<typeof import("../../ipc/questions")>("../../ipc/questions");
  return {
    ...actual,
    listQuestions: vi.fn().mockResolvedValue([]),
    answerQuestion: vi.fn().mockResolvedValue(undefined),
    onQuestionsUpdated: vi.fn().mockResolvedValue(() => {}),
  };
});
vi.mock("../../ipc/bridge", () => ({
  bridgeStatus: vi.fn().mockResolvedValue({ running: false, port: null, token: null, error: null }),
}));
vi.mock("../../ipc/serverLive", () => ({ listLiveRuns: vi.fn().mockResolvedValue([]), openLive: vi.fn(), startRemoteLogin: vi.fn(), cancelRemoteLogin: vi.fn() }));
vi.mock("../../ipc/serverSystems", () => ({
  listServerSystems: vi.fn().mockResolvedValue([]),
  listServerSysApprovals: vi.fn().mockResolvedValue([]),
  setAgentServerSystems: vi.fn(),
  shareSystem: vi.fn(),
  shareSystemSession: vi.fn(),
  deleteServerSystem: vi.fn(),
  deleteServerSystemSession: vi.fn(),
  decideServerSys: vi.fn(),
}));
vi.mock("../../ipc/serverDb", () => ({
  listServerDbConns: vi.fn().mockResolvedValue([]),
  listServerDbApprovals: vi.fn().mockResolvedValue([]),
  setAgentServerDbSkill: vi.fn(),
  deleteServerDbConn: vi.fn(),
  shareDbConnection: vi.fn(),
  testServerDbConn: vi.fn(),
  decideServerDb: vi.fn(),
}));
vi.mock("../../ipc/orders", () => ({ getOrderSettings: vi.fn().mockResolvedValue(null), listOrders: vi.fn().mockResolvedValue([]) }));
vi.mock("../../ipc/serverSkills", () => ({
  listServerSkills: vi.fn().mockResolvedValue([]),
  uploadServerSkill: vi.fn(),
  deleteServerSkill: vi.fn(),
  setAgentServerSkills: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(vi.fn()) }));
const serverConn = vi.hoisted(() => ({ connected: false }));
vi.mock("../../hooks/useIntakeRemote", () => ({
  useIntakeRemote: () => ({ connected: serverConn.connected, online: serverConn.connected, addr: "srv:8443", name: "我", role: "admin", error: null }),
}));

import { getOrderSettings, listOrders } from "../../ipc/orders";
import {
  acceptVerification,
  assignAgent,
  checkRepo,
  relocateRepo,
  checkTools,
  addClaudeToPath,
  createAgent,
  listDbQueries,
  setDbSkill,
  setAgentSystems,
  getReferences,
  setReferences,
  listSkills,
  readSkill,
  missingSkills,
  setCustomSkills,
  listSkillUses,
  listReferenceReads,
  projectRepo,
  setProjectRepo,
  deleteAllAgents,
  initRepo,
  listAgents,
  mergeAgent,
  openRepo,
  overrideModule,
  resolveAgent,
  manualPauseState,
  setManualPause,
  updateAgent,
  verifyReport,
  type AgentRow,
} from "../../ipc/agents";
import { chooseFix, codexInfo, continueChat, createTask, listCardMessages, listFixChoices, nudgeTask, deleteTask, getOrchestration, getProjectBrief, listTasks, listTokenUsage, markTaskDone, readTranscript, setProjectBrief, stopTask, type TaskWithAttachments } from "../../ipc/tasks";
import { answerQuestion, listQuestions, type QuestionView } from "../../ipc/questions";
import { writeTextFile } from "../../ipc/fs";
import { createProject, listProjects, openProject } from "../../ipc/projects";
import { invokeAiComplete } from "../../ipc/ai";
import { listProviders } from "../../ipc/provider";
import { listSchedules, saveSchedule, type ScheduleView } from "../../ipc/schedules";
import { createFormation, formationsState, listRetiredAgents, requestFormationSwitch, switchFormation, type FormationsState } from "../../ipc/formations";
import { AgentCanvasView } from "./index";

const formations = (over: Partial<FormationsState> = {}): FormationsState => ({
  formations: [
    { id: "f1", name: "盤點", agent_count: 1 },
    { id: "f2", name: "轉換", agent_count: 3 },
  ],
  active: "f1",
  pending: null,
  busy: [],
  log: [],
  ...over,
});

const agent = (over: Partial<AgentRow> = {}): AgentRow => ({
  id: "a1", kind: "coder", name: "Coder Agent1", role: "Senior Coder", prompt_prefix: "p",
  project_dir: "/repo/htbktw", canvas_x: 40, canvas_y: 40, worktree_path: null, branch: null,
  paused_task_id: null, created_at: "", last_merge_signature: null, produces_spec: false, ...over,
});

const card = (over: Partial<TaskWithAttachments>): TaskWithAttachments => ({
  id: "t", title: "t", body: "", project_dir: "/r", label: null, status: "planning", parallel_ok: true,
  interactive: false, sort_order: 0, outcome: null, tab_id: null, transcript_path: null, error_message: null,
  created_at: "", dispatched_at: null, finished_at: null, ai_summary: null, archived_at: null, session_id: null,
  session_path: null, use_bridge: false, bridge_tiers: null, worktree_path: null, worktree_branch: null,
  isolate_worktree: null, agent_id: null, start_sha: null, end_sha: null, card_kind: "work", module_id: null, review_of: null, verdict: null, review_reasons: null, module_override: false, is_spec: false, from_spec: null, attachments: [], ...over,
});

const view = () =>
  render(
    <LocaleProvider>
      <AgentCanvasView isActive />
    </LocaleProvider>,
  );

/** jsdom 沒有版面與命中測試，拖曳放開點底下是誰由這裡決定。 */
function drag(from: Element, dropOn: Element) {
  const original = document.elementFromPoint;
  document.elementFromPoint = vi.fn().mockReturnValue(dropOn);
  try {
    fireEvent.mouseDown(from, { clientX: 100, clientY: 100, button: 0 });
    fireEvent.mouseMove(window, { clientX: 140, clientY: 130 });
    fireEvent.mouseUp(window, { clientX: 140, clientY: 130 });
  } finally {
    document.elementFromPoint = original;
  }
}

/** 團隊範本在「編制」選單裡。 */
async function openTemplates() {
  fireEvent.click(await screen.findByTestId("ac-formation"));
  fireEvent.click(screen.getByTestId("ac-templates"));
}

/** 說明在頂列的「⋯」裡。 */
function openHelp() {
  fireEvent.click(screen.getByRole("button", { name: "更多" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "說明" }));
}

/** 團隊範本：選一張範本卡，回傳底部的「加到目前桌布」按鈕。 */
function chooseTemplate(dlg: HTMLElement, testId: string) {
  fireEvent.click(within(within(dlg).getByTestId(testId)).getByRole("button", { pressed: false }));
  return within(dlg).getByRole("button", { name: "加到目前桌布" });
}

/** 等程式庫檢查通過（按鈕才會啟用）再按「放上桌布」。 */
async function placeOnCanvas(dlg: HTMLElement) {
  await within(dlg).findByText(/^✓/);
  fireEvent.click(within(dlg).getByText(/放上桌布|Place on canvas/));
}

const allTools = { platform: "macos" as const, claude_command: "claude", claude: "/c", codex: "/x", git: "/g" };

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(checkTools).mockResolvedValue(allTools);
  vi.mocked(listDbQueries).mockResolvedValue([]);
  vi.mocked(getReferences).mockResolvedValue([]);
  vi.mocked(listSkills).mockResolvedValue([
    { name: "htbtw-egl", description: "讀寫 MS950 檔案", path: "/repo/htbtw/.claude/skills/htbtw-egl", source: "repo" },
    { name: "karpathy-guidelines", description: "寫程式的紀律", path: "/Users/me/.claude/skills/karpathy-guidelines", source: "user" },
  ]);
  vi.mocked(missingSkills).mockResolvedValue([]);
  vi.mocked(listSkillUses).mockResolvedValue([]);
  vi.mocked(listReferenceReads).mockResolvedValue([]);
  vi.mocked(listCardMessages).mockResolvedValue([]);
  // clearAllMocks 不會還原實作：上一個測試塞進去的待選清單不能漏到下一個。
  vi.mocked(listFixChoices).mockResolvedValue([]);
  vi.mocked(chooseFix).mockResolvedValue(undefined);
  vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "agents" });
  vi.mocked(formationsState).mockResolvedValue(formations());
  vi.mocked(listRetiredAgents).mockResolvedValue([]);
  vi.mocked(switchFormation).mockResolvedValue({ status: "switched" });
  // 個別測試會改 checkRepo 的回傳，clearAllMocks 不會還原，每個測試開始時重設。
  vi.mocked(checkRepo).mockResolvedValue({ status: "ok", branch: "main" });
  vi.mocked(setReferences).mockImplementation(async (_p, refs) => refs);
  tasksUpdated = null;
  tasksUpdatedCbs = [];
  try {
    localStorage.clear();
    // 教學輔助預設「都看過、都關了」，既有測試不受導覽遮罩與提示影響；教學輔助自己的測試再清掉。
    localStorage.setItem(
      "aiterm.agentCanvas.guide",
      JSON.stringify({ tourSeen: true, checklistHidden: true, hintsOff: true, done: [], dismissedHints: [] }),
    );
  } catch {
    // ignore
  }
});

/** 頂列「⋯」選單。 */
const openMore = () => fireEvent.click(screen.getByRole("button", { name: /更多|More/ }));

const scheduleRow = (over: Partial<ScheduleView> = {}): ScheduleView => ({
  id: "s1", name: "每日測試", agent_id: "a1", instruction: "跑測試", schedule_kind: "daily", schedule_json: '{"times":["08:00"]}',
  enabled: true, failures_count_as_failed: false, canvas_x: null, canvas_y: null, last_fired_at: 0, last_module_id: null,
  fail_streak: 0, skip_streak: 0, disabled_reason: null, runs: [], ...over,
});

describe("AgentCanvasView", () => {
  it("有定時器時畫布上出現節點；點節點開設定對話框", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([scheduleRow()]);
    view();
    const node = await screen.findByTestId("schedule-node");
    expect(node).toHaveTextContent("每日測試");
    fireEvent.click(node);
    expect(await screen.findByTestId("schedule-dialog")).toBeInTheDocument();
    vi.mocked(listSchedules).mockResolvedValue([]);
  });

  it("拖動定時器節點：放開時把新位置寫回，而且不會誤開設定對話框", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([scheduleRow({ canvas_x: 100, canvas_y: 80 })]);
    vi.mocked(saveSchedule).mockClear();
    view();
    const node = await screen.findByTestId("schedule-node");
    fireEvent.mouseDown(node, { button: 0, clientX: 300, clientY: 300 });
    fireEvent.mouseMove(window, { clientX: 360, clientY: 340 });
    fireEvent.mouseUp(window, { clientX: 360, clientY: 340 });
    fireEvent.click(node);
    await waitFor(() =>
      expect(saveSchedule).toHaveBeenCalledWith(
        expect.anything(),
        "s1",
        expect.objectContaining({ canvas_x: 160, canvas_y: 120, name: "每日測試", instruction: "跑測試" }),
      ),
    );
    expect(screen.queryByTestId("schedule-dialog")).toBeNull();
    vi.mocked(listSchedules).mockResolvedValue([]);
  });

  it("沒拖動只是點一下：不寫回位置、照常開設定", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([scheduleRow({ canvas_x: 100, canvas_y: 80 })]);
    vi.mocked(saveSchedule).mockClear();
    view();
    const node = await screen.findByTestId("schedule-node");
    fireEvent.mouseDown(node, { button: 0, clientX: 300, clientY: 300 });
    fireEvent.mouseUp(window, { clientX: 301, clientY: 300 });
    fireEvent.click(node);
    expect(await screen.findByTestId("schedule-dialog")).toBeInTheDocument();
    expect(saveSchedule).not.toHaveBeenCalled();
    vi.mocked(listSchedules).mockResolvedValue([]);
  });

  it("從頂列拖「定時器」到桌布：開出空白設定對話框，存檔時帶上放開的位置", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([]);
    vi.mocked(saveSchedule).mockClear();
    view();
    const chip = await screen.findByTestId("pool-schedule");
    drag(chip, document.querySelector('[data-drop="canvas"]') as Element);
    const dlg = await screen.findByTestId("schedule-dialog");
    fireEvent.change(within(dlg).getByLabelText("名稱"), { target: { value: "夜間測試" } });
    fireEvent.change(within(dlg).getByLabelText("固定指令"), { target: { value: "跑測試" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "儲存" }));
    await waitFor(() =>
      expect(saveSchedule).toHaveBeenCalledWith(
        "p1",
        null,
        expect.objectContaining({ name: "夜間測試", canvas_x: expect.any(Number), canvas_y: expect.any(Number) }),
      ),
    );
  });

  it("把「定時器」拖到工程師方塊上放開：設定框的角色自動選那一位", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "a2", name: "工程師2" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([]);
    view();
    const chip = await screen.findByTestId("pool-schedule");
    drag(chip, await screen.findByTestId("agent-a2"));
    const dlg = await screen.findByTestId("schedule-dialog");
    expect((within(dlg).getByLabelText("叫起的角色") as HTMLSelectElement).value).toBe("a2");
  });

  it("把「定時器」拖到審核者方塊上：不能指定，不開設定框", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "R" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([]);
    view();
    const chip = await screen.findByTestId("pool-schedule");
    drag(chip, await screen.findByTestId("agent-r1"));
    expect(screen.queryByTestId("schedule-dialog")).toBeNull();
  });

  it("「⋯」選單的「新增定時器」開出空白的設定對話框", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([]);
    view();
    await screen.findByRole("button", { name: /更多|More/ });
    openMore();
    fireEvent.click(await screen.findByRole("menuitem", { name: /新增定時器|Add scheduler/ }));
    expect(await screen.findByTestId("schedule-dialog")).toBeInTheDocument();
  });

  it("互動卡被退回後：桌布上出現修正方式選擇列，選了就送去後端並重新整理", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const waiting = { module_id: "m1", module_title: "A 登入", fix_id: "f1", round: 1, can_resume: true, remembered: null };
    vi.mocked(listFixChoices).mockResolvedValue([waiting]);
    view();
    expect(await screen.findByText("《A 登入》被審核者退回（第 1 輪），怎麼修？")).toBeInTheDocument();
    expect(listFixChoices).toHaveBeenCalledWith("p1");

    // 後端選完之後清單就空了；畫面要跟著收起來。
    vi.mocked(listFixChoices).mockResolvedValue([]);
    fireEvent.click(screen.getByTestId("fixchoice-resume"));
    await waitFor(() => expect(chooseFix).toHaveBeenCalledWith("p1", "m1", "resume", true));
    await waitFor(() => expect(screen.queryByTestId("fixchoice-bar")).toBeNull());
  });

  /** 實機：選擇列是格線的一個子元素，格線列數沒算它，畫布就被擠到最下面、上面一大片空白。 */
  it("有修正方式選擇列時，版面的格線要多一列給它，不然畫布會被擠錯位置", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const rows = () => (document.querySelector(".agent-canvas") as HTMLElement).style.gridTemplateRows.trim().split(/\s+(?![^()]*\))/).length;
    view();
    await screen.findByTestId("ac-world");
    const without = rows();

    vi.mocked(listFixChoices).mockResolvedValue([{ module_id: "m1", module_title: "A 登入", fix_id: "f1", round: 1, can_resume: true, remembered: null }]);
    cleanup();
    view();
    await screen.findByTestId("fixchoice-bar");
    expect(rows()).toBe(without + 1);
  });

  it("模組在「等你選修正方式」時，節點上的狀態標籤也講清楚；選好之後恢復「等待修正」", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 400 })]);
    // 審查退回、修正卡排隊中：模組狀態是 fix_queued（Rust 與 deriveModuleState 同規則，不新增變體）。
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1" }),
      card({ id: "RV", title: "審 A", status: "done", outcome: "success", agent_id: "r1", card_kind: "review", module_id: "A", review_of: "A", verdict: "fail" }),
      card({ id: "FX", title: "修 A", status: "queued", agent_id: "a1", card_kind: "fix", module_id: "A", review_of: "RV" }),
    ]);
    const waiting = { module_id: "A", module_title: "A 登入", fix_id: "FX", round: 1, can_resume: true, remembered: null };
    vi.mocked(listFixChoices).mockResolvedValue([waiting]);
    view();
    const chip = await screen.findByTestId("chip-A");
    await waitFor(() => expect(chip.title).toContain("等你選怎麼修"));
    expect(chip.title).not.toContain("等待修正");
    expect(chip).toHaveAttribute("data-state", "fix_queued");

    vi.mocked(listFixChoices).mockResolvedValue([]);
    fireEvent.click(screen.getByTestId("fixchoice-resume"));
    await waitFor(() => expect(screen.getByTestId("chip-A").title).toContain("等待修正"));
    expect(screen.getByTestId("chip-A").title).not.toContain("等你選怎麼修");
  });

  it("不在待選清單裡的修正排隊模組仍顯示「等待修正」", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 400 })]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1" }),
      card({ id: "B", title: "B 登出", status: "done", outcome: "success", agent_id: "a1" }),
      card({ id: "RV", title: "審 A", status: "done", outcome: "success", agent_id: "r1", card_kind: "review", module_id: "A", review_of: "A", verdict: "fail" }),
      card({ id: "FX", title: "修 A", status: "queued", agent_id: "a1", card_kind: "fix", module_id: "A", review_of: "RV" }),
      card({ id: "RV2", title: "審 B", status: "done", outcome: "success", agent_id: "r1", card_kind: "review", module_id: "B", review_of: "B", verdict: "fail" }),
      card({ id: "FX2", title: "修 B", status: "queued", agent_id: "a1", card_kind: "fix", module_id: "B", review_of: "RV2" }),
    ]);
    // 只有 B 在等選擇：A 要維持「等待修正」，才證明是依模組 id 覆寫而不是整批改。
    vi.mocked(listFixChoices).mockResolvedValue([{ module_id: "B", module_title: "B 登出", fix_id: "FX2", round: 1, can_resume: true, remembered: null }]);
    view();
    await waitFor(() => expect(screen.getByTestId("chip-B").title).toContain("等你選怎麼修"));
    expect(screen.getByTestId("chip-A").title).toContain("等待修正");
    expect(screen.getByTestId("chip-A").title).not.toContain("等你選怎麼修");
  });

  it("沒有等選擇的修正卡時不出現選擇列", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await screen.findByTestId("agent-a1");
    expect(screen.queryByTestId("fixchoice-bar")).toBeNull();
  });

  it("把資料庫技能拖到工程師上：選連線與權限後存檔", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const node = await screen.findByTestId("agent-a1");
    drag(screen.getByTestId("skill-db"), node);
    const dlg = await screen.findByTestId("db-skill-dialog");
    fireEvent.click(await within(dlg).findByLabelText(/HTBKTW-DEV/));
    fireEvent.click(within(dlg).getByLabelText(/每次核准|Approve each/));
    fireEvent.click(within(dlg).getByRole("button", { name: /^儲存$|^Save$/ }));
    await waitFor(() => expect(setDbSkill).toHaveBeenCalledWith("p1", "a1", { connections: ["dev"], mode: "approve" }));
  });

  it("把系統連線技能拖到工程師上：勾選系統後存檔，節點顯示系統名稱", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const node = await screen.findByTestId("agent-a1");
    drag(screen.getByTestId("skill-systems"), node);
    const dlg = await screen.findByTestId("systems-skill-dialog");
    fireEvent.click(await within(dlg).findByLabelText(/訂單系統/));
    fireEvent.click(within(dlg).getByRole("button", { name: /^儲存$|^Save$/ }));
    await waitFor(() => expect(setAgentSystems).toHaveBeenCalledWith("p1", "a1", ["sys1"]));
  });

  it("已勾選系統連線的 Agent 在節點上顯示系統名稱，點一下可以修改", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ systems: '["sys1"]' })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const chip = await within(await screen.findByTestId("agent-a1")).findByTestId("agent-systems-skill");
    await waitFor(() => expect(chip.textContent).toContain("訂單系統"));
    fireEvent.click(chip);
    expect(await screen.findByTestId("systems-skill-dialog")).toBeInTheDocument();
  });

  it("裝了技能的工程師顯示連線與權限；查詢中顯示 SQL 開頭 40 字，活動記錄顯示完整 SQL", async () => {
    const sql = "SELECT id, name, email, created_at FROM customers WHERE active = 1";
    vi.mocked(listAgents).mockResolvedValue([agent({ db_skill: '{"connections":["dev"],"mode":"read"}' })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listDbQueries).mockResolvedValue([
      { id: 2, task_id: "t", agent_id: "a1", connection_id: "dev", connection_name: "HTBKTW-DEV", sql, started_at: 200, finished_at: null, rows: null, ms: null, error: null, decision: "allowed" },
      { id: 1, task_id: "t", agent_id: "a1", connection_id: "dev", connection_name: "HTBKTW-DEV", sql: "SELECT count(*) FROM orders", started_at: 100, finished_at: 101, rows: 12, ms: 300, error: null, decision: "allowed" },
      { id: 0, task_id: "t", agent_id: "a1", connection_id: "dev", connection_name: "HTBKTW-DEV", sql: "DELETE FROM orders", started_at: 50, finished_at: 50, rows: null, ms: 0, error: "只開放唯讀", decision: "denied" },
    ]);
    view();
    const chip = await within(await screen.findByTestId("agent-a1")).findByTestId("agent-db-skill");
    await waitFor(() => expect(chip.className).toContain("ac-skill-row--active"));
    expect(chip.textContent).toContain("HTBKTW-DEV");
    expect(chip.textContent).toContain("唯讀");
    expect(chip.textContent).toContain(`${sql.slice(0, 40)}…`);
    expect(chip.textContent).not.toContain(sql);
    const log = screen.getByText(/SELECT count\(\*\) FROM orders/);
    expect(log.textContent).toMatch(/12 列/);
    expect(log.textContent).toMatch(/0\.3 秒/);
    expect(screen.getByText(/DELETE FROM orders/).textContent).toMatch(/擋下|拒絕/);
  });

  it("寫入等核准時技能列變琥珀色並寫「等你核准」，活動記錄也有一行", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ db_skill: '{"connections":["dev"],"mode":"approve"}' })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listDbQueries).mockResolvedValue([
      { id: 5, task_id: "t", agent_id: "a1", connection_id: "dev", connection_name: "HTBKTW-DEV", sql: "UPDATE orders SET qty = 9", started_at: 100, finished_at: null, rows: null, ms: null, error: null, decision: "pending" },
    ]);
    view();
    const row = await within(await screen.findByTestId("agent-a1")).findByTestId("agent-db-skill");
    await waitFor(() => expect(row.className).toContain("ac-skill-row--pending"));
    expect(row.textContent).toContain("等你核准");
    expect(screen.getByText(/等你核准 HTBKTW-DEV 的寫入/)).toBeTruthy();
  });

  it("資源區：有人用資料庫技能才出現；查詢中的資料庫發亮並拉一條流動的線", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const { unmount } = view();
    await screen.findByTestId("agent-a1");
    // 沒有人用資料庫技能：資源區只剩「＋ 參考資料夾」，沒有任何資源膠囊。
    expect(document.querySelector("[data-resource-id]")).toBeNull();
    expect(screen.getByTestId("ac-res-add-folder")).toBeInTheDocument();
    unmount();

    vi.mocked(listAgents).mockResolvedValue([
      agent({ db_skill: '{"connections":["dev"],"mode":"read"}' }),
      agent({ id: "a2", name: "工程師2", canvas_y: 240, db_skill: '{"connections":["dev"],"mode":"approve"}' }),
    ]);
    vi.mocked(listDbQueries).mockResolvedValue([
      { id: 1, task_id: "t", agent_id: "a1", connection_id: "dev", connection_name: "HTBKTW-DEV", sql: "SELECT 1", started_at: Math.floor(Date.now() / 1000), finished_at: null, rows: null, ms: null, error: null, decision: "allowed" },
    ]);
    view();
    const pill = await screen.findByTestId("resource-dev");
    await waitFor(() => expect(pill.className).toContain("ac-res--hot"));
    expect(pill.textContent).toContain("HTBKTW-DEV");
    expect(screen.getByTestId("access-a1-dev").getAttribute("data-state")).toBe("query");
    expect(screen.queryByTestId("access-a2-dev"), "閒置的不畫線").toBeNull();
    // 只有一位能用的資源直接寫是誰；兩位以上寫人數
    expect(pill.textContent).toContain("查詢中");

    // 滑鼠停在資料庫上：顯示誰有權限
    fireEvent.mouseEnter(pill);
    expect(screen.getByTestId("access-a2-dev").getAttribute("data-state")).toBe("hover");
    expect(within(screen.getByTestId("access-a2-dev")).getByText("工程師2 需核准")).toBeTruthy();
    expect(within(screen.getByTestId("access-a1-dev")).getByText(/唯讀$/)).toBeTruthy();
    fireEvent.mouseLeave(pill);
    expect(screen.queryByTestId("access-a2-dev")).toBeNull();
  });

  it("閒置的資源：一位可用時寫是誰與權限，多位時寫人數；標題只寫「資源」", async () => {
    vi.mocked(listAgents).mockResolvedValue([
      agent({ db_skill: '{"connections":["dev","prod"],"mode":"read"}' }),
      agent({ id: "a2", name: "工程師2", canvas_y: 240, db_skill: '{"connections":["dev"],"mode":"approve"}' }),
    ]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const prod = await screen.findByTestId("resource-prod");
    await waitFor(() => expect(prod.textContent).toContain("Coder Agent1 · 唯讀"));
    expect(screen.getByTestId("resource-dev").textContent).toContain("2 位可用");
    const rail = screen.getByTestId("ac-resource-rail");
    expect(within(rail).getByText("資源").getAttribute("title")).toMatch(/多位 Agent 共用/);
  });

  it("資源多於 4 個：閒置的收合成一顆，使用中的單獨顯示；點開看清單", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ db_skill: '{"connections":["dev","prod","c3","c4","c5","c6"],"mode":"read"}' })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listDbQueries).mockResolvedValue([
      { id: 1, task_id: "t", agent_id: "a1", connection_id: "c3", connection_name: "c3", sql: "SELECT 1", started_at: Math.floor(Date.now() / 1000), finished_at: null, rows: null, ms: null, error: null, decision: "allowed" },
    ]);
    view();
    expect(await screen.findByTestId("resource-c3")).toBeTruthy();
    expect(screen.queryByTestId("resource-dev")).toBeNull();
    const group = screen.getByTestId("resource-group-db");
    expect(group.textContent).toMatch(/×\s*5/);
    fireEvent.click(within(group).getByRole("button"));
    expect(await within(group).findByText("HTBKTW-PROD")).toBeTruthy();
  });

  it("參考資料夾：頂列設定，存檔後資源區出現資料夾（全員唯讀）", async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(open).mockResolvedValueOnce("/Users/me/HTBTW_Source");
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await screen.findByTestId("agent-a1");
    fireEvent.click(screen.getByTestId("ac-references"));
    const dlg = await screen.findByTestId("references-dialog");
    fireEvent.click(within(dlg).getByRole("button", { name: /加入資料夾|Add folder/ }));
    const note = await within(dlg).findByLabelText(/HTBTW_Source/);
    fireEvent.change(note, { target: { value: "舊系統原始碼與 ArcDocs" } });
    vi.mocked(getReferences).mockResolvedValue([{ path: "/Users/me/HTBTW_Source", note: "舊系統原始碼與 ArcDocs" }]);
    fireEvent.click(within(dlg).getByRole("button", { name: /^儲存$|^Save$/ }));
    await waitFor(() =>
      expect(setReferences).toHaveBeenCalledWith("p1", [{ path: "/Users/me/HTBTW_Source", note: "舊系統原始碼與 ArcDocs" }]),
    );
    const pill = await screen.findByTestId("resource-ref:/Users/me/HTBTW_Source");
    expect(pill.textContent).toContain("HTBTW_Source");
    expect(pill.textContent).toContain("全員 · 唯讀");
    expect(screen.getByTestId("ac-references").textContent).toMatch(/1/);
  });

  it("參考資料夾：資源區膠囊上的 × 要確認才移除；取消就留著", async () => {
    const { confirm } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(getReferences).mockResolvedValue([{ path: "/Users/me/HTBTW_Source", note: "" }]);
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(setReferences).mockClear();
    view();
    const x = await screen.findByTestId("resource-remove-ref:/Users/me/HTBTW_Source");
    vi.mocked(confirm).mockResolvedValueOnce(false);
    fireEvent.click(x);
    await waitFor(() => expect(confirm).toHaveBeenCalledWith(expect.stringContaining("HTBTW_Source"), expect.anything()));
    expect(setReferences).not.toHaveBeenCalled();
    fireEvent.click(x);
    await waitFor(() => expect(setReferences).toHaveBeenCalledWith("p1", []));
    await waitFor(() => expect(screen.queryByTestId("resource-ref:/Users/me/HTBTW_Source")).toBeNull());
  });

  it("參考資料夾：有人正在讀就發亮、寫誰在讀，並拉一條線；活動記錄每張卡一行；讀完一陣子就熄", async () => {
    const now = Math.floor(Date.now() / 1000);
    vi.mocked(getReferences).mockResolvedValue([{ path: "/Users/me/HTBTW_Source", note: "舊系統原始碼" }]);
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "a2", name: "工程師2", canvas_y: 240 })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listReferenceReads).mockResolvedValue([
      { task_id: "t1", agent_id: "a1", ref_path: "/Users/me/HTBTW_Source", reads: 12, first_at: now - 60, last_at: now },
      { task_id: "t0", agent_id: "a2", ref_path: "/Users/me/HTBTW_Source", reads: 4, first_at: now - 900, last_at: now - 600 },
    ]);
    view();
    const pill = await screen.findByTestId("resource-ref:/Users/me/HTBTW_Source");
    await waitFor(() => expect(pill.className).toContain("ac-res--hot"));
    expect(pill.textContent).toContain("讀取中：Coder Agent1");
    expect(pill.textContent).not.toContain("工程師2");
    expect(screen.getByTestId("access-a1-ref:/Users/me/HTBTW_Source").getAttribute("data-state")).toBe("query");
    expect(screen.queryByTestId("access-a2-ref:/Users/me/HTBTW_Source"), "很久以前讀的不畫線").toBeNull();
    const log = document.querySelector(".ac-log") as HTMLElement;
    expect(log.textContent).toContain("Coder Agent1 讀取參考資料夾 HTBTW_Source（12 次）");
    expect(log.textContent).toContain("工程師2 讀取參考資料夾 HTBTW_Source（4 次）");
  });

  it("活動記錄：記下你對卡片補充過的話，以及 Agent 之間傳過的訊息", async () => {
    const now = Math.floor(Date.now() / 1000);
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "a2", name: "工程師2", canvas_y: 240 })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listCardMessages).mockResolvedValue([
      { id: 2, at: now, kind: "tell", task_id: "t2", from_agent: "a1", to_agent: "a2", text: "formatTime 改名成 fmt" },
      { id: 1, at: now - 30, kind: "nudge", task_id: "t1", from_agent: null, to_agent: "a1", text: "順便把 README 也更新" },
    ]);
    view();
    await waitFor(() => expect(document.querySelector(".ac-log")?.textContent).toContain("formatTime 改名成 fmt"));
    const log = (document.querySelector(".ac-log") as HTMLElement).textContent ?? "";
    expect(log).toContain("Coder Agent1 對 工程師2 說：「formatTime 改名成 fmt」");
    expect(log).toContain("你對 Coder Agent1 補充：「順便把 README 也更新」");
  });

  describe("活動記錄的「全部｜訊息」切換", () => {
    const now = () => Math.floor(Date.now() / 1000);
    const setup = (cards: TaskWithAttachments[] = []) => {
      vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "a2", name: "工程師2", canvas_y: 240 })]);
      vi.mocked(listTasks).mockResolvedValue(cards);
      vi.mocked(listCardMessages).mockResolvedValue([
        { id: 2, at: now(), kind: "tell", task_id: "t2", from_agent: "a1", to_agent: "a2", text: "formatTime 改名成 fmt" },
        { id: 1, at: now() - 30, kind: "nudge", task_id: "t1", from_agent: null, to_agent: "a1", text: "順便把 README 也更新" },
      ]);
    };
    const logText = () => (document.querySelector(".ac-log") as HTMLElement).textContent ?? "";

    it("切到「訊息」只剩補充與傳訊，切回「全部」恢復", async () => {
      setup([card({ id: "A", title: "A 登入", status: "running", agent_id: "a1", dispatched_at: now() - 60 })]);
      view();
      await waitFor(() => expect(logText()).toContain("formatTime 改名成 fmt"));
      expect(logText()).toContain("開始");
      expect(screen.getByTestId("log-filter-all")).toHaveAttribute("aria-pressed", "true");

      fireEvent.click(screen.getByTestId("log-filter-msg"));
      expect(screen.getByTestId("log-filter-msg")).toHaveAttribute("aria-pressed", "true");
      expect(logText()).toContain("formatTime 改名成 fmt");
      expect(logText()).toContain("順便把 README 也更新");
      expect(logText()).not.toContain("A 登入");

      fireEvent.click(screen.getByTestId("log-filter-all"));
      expect(logText()).toContain("A 登入");
      expect(logText()).toContain("formatTime 改名成 fmt");
    });

    it("訊息列在「全部」裡也有 💬 標記，卡片事件沒有", async () => {
      setup([card({ id: "A", title: "A 登入", status: "running", agent_id: "a1", dispatched_at: now() - 60 })]);
      view();
      await waitFor(() => expect(logText()).toContain("formatTime 改名成 fmt"));
      const lines = Array.from(document.querySelectorAll(".ac-log-line"));
      const msgLines = lines.filter((l) => l.textContent?.includes("formatTime") || l.textContent?.includes("README"));
      const cardLine = lines.find((l) => l.textContent?.includes("A 登入"));
      expect(msgLines).toHaveLength(2);
      for (const l of msgLines) expect(l.textContent).toContain("💬");
      expect(cardLine?.textContent).not.toContain("💬");
    });

    it("訊息被一堆卡片事件擠出前 40 筆時，「訊息」仍找得到它", async () => {
      // 30 張卡 × 開始＋完成 = 60 筆比訊息新，訊息在「全部」的前 40 筆之外。
      const cards = Array.from({ length: 30 }, (_, i) =>
        card({ id: `C${i}`, title: `卡${i}`, status: "done", outcome: "success", agent_id: "a1", dispatched_at: now() + 10, finished_at: now() + 20 }),
      );
      setup(cards);
      view();
      await screen.findByTestId("log-filter-msg");
      await waitFor(() => expect(logText()).toContain("卡0"));
      expect(logText()).not.toContain("formatTime 改名成 fmt");
      fireEvent.click(screen.getByTestId("log-filter-msg"));
      expect(logText()).toContain("formatTime 改名成 fmt");
    });

    it("沒有訊息時「訊息」顯示空狀態", async () => {
      setup([card({ id: "A", title: "A 登入", status: "running", agent_id: "a1", dispatched_at: now() - 60 })]);
      vi.mocked(listCardMessages).mockResolvedValue([]);
      view();
      await waitFor(() => expect(logText()).toContain("A 登入"));
      fireEvent.click(screen.getByTestId("log-filter-msg"));
      expect(logText()).toContain("還沒有訊息");
      expect(logText()).not.toContain("A 登入");
    });
  });

  it("活動記錄：很長的補充只顯示開頭", async () => {
    const now = Math.floor(Date.now() / 1000);
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listCardMessages).mockResolvedValue([
      { id: 1, at: now, kind: "nudge", task_id: "t1", from_agent: null, to_agent: "a1", text: "字".repeat(300) },
    ]);
    view();
    await waitFor(() => expect(document.querySelector(".ac-log")?.textContent).toContain("你對 Coder Agent1 補充"));
    const log = (document.querySelector(".ac-log") as HTMLElement).textContent ?? "";
    expect(log).toContain("…");
    expect(log).not.toContain("字".repeat(120));
  });

  it("自訂技能：拖到工程師上，勾選程式庫與自己的技能，也能從資料夾加入，存檔", async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(open).mockResolvedValueOnce("/Users/me/Downloads/htbtw-db");
    // 選的是程式庫根目錄：找到它 .claude/skills 裡的兩個技能，都要加入並勾選。
    vi.mocked(readSkill).mockResolvedValueOnce([
      { name: "htbtw-db", description: "查資料庫", path: "/Users/me/Downloads/htbtw-db", source: "folder" },
      { name: "htbtw-report", description: "報表", path: "/Users/me/Downloads/htbtw-report", source: "folder" },
    ]);
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const node = await screen.findByTestId("agent-a1");
    drag(screen.getByTestId("skill-custom"), node);
    const dlg = await screen.findByTestId("custom-skills-dialog");
    fireEvent.click(await within(dlg).findByLabelText(/htbtw-egl/));
    expect(listSkills).toHaveBeenCalledWith("/repo/htbktw");
    expect(within(dlg).getByText("寫程式的紀律")).toBeTruthy();
    fireEvent.click(within(dlg).getByRole("button", { name: /從資料夾加入|Add from folder/ }));
    expect(await within(dlg).findByLabelText(/htbtw-db/)).toBeTruthy();
    expect(within(dlg).getByText(/已加入並勾選：htbtw-db、htbtw-report/)).toBeTruthy();
    // 協作頁之後重新整理（看板更新事件），從資料夾加入的技能也不能被洗掉（技能清單只載入一次）。
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    await act(async () => {
      tasksUpdated?.();
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(within(dlg).getByLabelText(/htbtw-report/)).toBeTruthy();
    expect(listSkills).toHaveBeenCalledTimes(1);
    fireEvent.click(within(dlg).getByRole("button", { name: /^儲存$|^Save$/ }));
    await waitFor(() =>
      expect(setCustomSkills).toHaveBeenCalledWith("p1", "a1", [
        "/repo/htbtw/.claude/skills/htbtw-egl",
        "/Users/me/Downloads/htbtw-db",
        "/Users/me/Downloads/htbtw-report",
      ]),
    );
  });

  it("自訂技能：從資料夾加入的技能已經在清單裡時，告訴使用者已勾選，不是沒反應", async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(open).mockResolvedValueOnce("/Users/me/.claude/skills/karpathy-guidelines");
    vi.mocked(readSkill).mockResolvedValueOnce([
      { name: "karpathy-guidelines", description: "寫程式的紀律", path: "/Users/me/.claude/skills/karpathy-guidelines", source: "folder" },
    ]);
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    drag(screen.getByTestId("skill-custom"), await screen.findByTestId("agent-a1"));
    const dlg = await screen.findByTestId("custom-skills-dialog");
    await within(dlg).findByLabelText(/karpathy-guidelines/);
    fireEvent.click(within(dlg).getByRole("button", { name: /從資料夾加入|Add from folder/ }));
    expect(await within(dlg).findByText(/已經在清單中，已幫你勾選/)).toBeTruthy();
    expect((within(dlg).getByLabelText(/karpathy-guidelines/) as HTMLInputElement).checked).toBe(true);
    expect(within(dlg).getAllByLabelText(/karpathy-guidelines/)).toHaveLength(1);
  });

  it("自訂技能列：顯示技能名稱；剛讀過技能時亮起來並寫使用中，活動記錄記一行", async () => {
    vi.mocked(listAgents).mockResolvedValue([
      agent({ custom_skills: '["/repo/htbtw/.claude/skills/htbtw-egl","/Users/me/.claude/skills/karpathy-guidelines"]' }),
    ]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSkillUses).mockResolvedValue([{ id: 1, task_id: "t", agent_id: "a1", skill: "htbtw-egl", at: Math.floor(Date.now() / 1000) }]);
    view();
    const row = await within(await screen.findByTestId("agent-a1")).findByTestId("agent-custom-skills");
    expect(row.textContent).toContain("htbtw-egl");
    expect(row.textContent).toContain("karpathy-guidelines");
    await waitFor(() => expect(row.className).toContain("ac-skill-row--active"));
    expect(row.textContent).toMatch(/使用中/);
    expect(screen.getByText(/使用技能 htbtw-egl/)).toBeTruthy();
  });

  it("自訂技能：資料夾搬走後，卡片標「找不到」，對話框列出失效路徑（不是什麼都沒有）", async () => {
    const gone = "/Users/me/Downloads/old/.claude/skills/htbtw-db";
    vi.mocked(listAgents).mockResolvedValue([agent({ custom_skills: JSON.stringify([gone]) })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(missingSkills).mockResolvedValue([gone]);
    vi.mocked(readSkill).mockRejectedValue("找不到");
    view();
    const row = await within(await screen.findByTestId("agent-a1")).findByTestId("agent-custom-skills");
    await waitFor(() => expect(row.className).toContain("ac-skill-row--lost"));
    expect(row.textContent).toContain("找不到：htbtw-db");
    fireEvent.click(row);
    const lost = await within(await screen.findByTestId("custom-skills-dialog")).findByTestId("custom-skills-lost");
    expect(lost.textContent).toContain(gone);
  });

  it("點技能標籤可以移除技能", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ db_skill: '{"connections":["dev"],"mode":"write"}' })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    fireEvent.click(await screen.findByTestId("agent-db-skill"));
    const dlg = await screen.findByTestId("db-skill-dialog");
    expect((within(dlg).getByLabelText(/直接放行|Allow writes/) as HTMLInputElement).checked).toBe(true);
    fireEvent.click(within(dlg).getByRole("button", { name: /移除技能|Remove skill/ }));
    await waitFor(() => expect(setDbSkill).toHaveBeenCalledWith("p1", "a1", null));
  });

  it("缺 Claude Code 時顯示安裝指令；裝好後按重新檢查就消失", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(checkTools).mockResolvedValue({ ...allTools, claude: null });
    view();
    const banner = await screen.findByTestId("ac-tools");
    expect(within(banner).getByText("curl -fsSL https://claude.ai/install.sh | bash")).toBeTruthy();
    // 橫幅可能比 Agent 先出現（還沒有 Agent 時也預設要 Claude Code），卡片要用 find 等。
    expect(within(await screen.findByTestId("agent-a1")).getByTestId("agent-tool-missing")).toBeTruthy();

    vi.mocked(checkTools).mockResolvedValue(allTools);
    fireEvent.click(within(banner).getByRole("button", { name: /重新檢查|Check again/ }));
    await waitFor(() => expect(screen.queryByTestId("ac-tools")).toBeNull());
    expect(screen.queryByTestId("agent-tool-missing")).toBeNull();
  });

  it("Claude Code 裝好了但不在 PATH（Windows）：不叫人重裝，給路徑與「加入 PATH」；按下去後重新檢查", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const unlisted = "C:\\Users\\u\\.local\\bin\\claude.exe";
    vi.mocked(checkTools).mockResolvedValue({ ...allTools, platform: "windows" as const, claude: null, claude_unlisted: unlisted });
    view();
    const row = await screen.findByTestId("ac-tools-unlisted");
    expect(row.textContent).toContain(unlisted);
    expect(within(screen.getByTestId("ac-tools")).queryByText("irm https://claude.ai/install.ps1 | iex")).toBeNull();

    vi.mocked(checkTools).mockResolvedValue({ ...allTools, platform: "windows" as const });
    fireEvent.click(within(row).getByRole("button", { name: /加入 PATH|Add to PATH/ }));
    await waitFor(() => expect(addClaudeToPath).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByTestId("ac-tools")).toBeNull());
  });

  it("還沒有任何專案時也顯示缺工具提示", async () => {
    vi.mocked(listProjects).mockResolvedValueOnce([]);
    vi.mocked(checkTools).mockResolvedValue({ ...allTools, claude: null, git: null });
    view();
    const banner = await screen.findByTestId("ac-tools");
    expect(within(banner).getByText("xcode-select --install")).toBeTruthy();
    expect(screen.getByText(/還沒有看板專案/)).toBeTruthy();
  });

  it("只用 Codex 的團隊不會因為沒裝 Claude Code 跳提示；檢查失敗也不顯示", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ cli: "codex" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(checkTools).mockResolvedValue({ ...allTools, claude: null });
    view();
    await screen.findByTestId("agent-a1");
    await waitFor(() => expect(checkTools).toHaveBeenCalled());
    expect(screen.queryByTestId("ac-tools")).toBeNull();

    vi.mocked(checkTools).mockRejectedValue("zsh 在 10 秒內沒有回應");
    fireEvent(window, new Event("focus"));
    await waitFor(() => expect(checkTools).toHaveBeenCalledTimes(2));
    expect(screen.queryByTestId("ac-tools")).toBeNull();
  });

  it("顯示 Agent、指派給它的卡片，與模組庫裡未指派的計畫中卡片", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A 登入", status: "queued", agent_id: "a1" }),
      card({ id: "C", title: "C 訂單", status: "planning" }),
      card({ id: "Q", title: "不屬於 Agent 的待執行卡", status: "queued" }),
    ]);
    view();
    const node = await screen.findByTestId("agent-a1");
    expect(within(node).getByText(/A 登入/)).toBeTruthy();
    expect(screen.getByTestId("module-C")).toBeTruthy();
    expect(screen.queryByTestId("module-Q")).toBeNull();
  });

  it("Agent 卡、模組 chip 與頂列顯示 token 用量（審查卡算在模組上）", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "審核者" })]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1", dispatched_at: 1 }),
      card({ id: "R", title: "審查 A", status: "done", card_kind: "review", module_id: "A", agent_id: "r1", dispatched_at: 2 }),
      card({ id: "B", title: "B 沒記錄", status: "done", agent_id: "a1", dispatched_at: 3 }),
    ]);
    const u = (n: number) => ({ input: n, cache_write: 0, cache_read: 0, output: 0, calls: 1 });
    vi.mocked(listTokenUsage).mockResolvedValue({ A: u(1_000_000), R: u(250_000) });
    view();
    await waitFor(() => expect(screen.getByTestId("tokens-a1").textContent).toBe("Σ 1.00M token"));
    expect(screen.getByTestId("tokens-a1").getAttribute("title")).toMatch(/另有 1 張卡沒有對話記錄/);
    expect(screen.getByTestId("tokens-r1").textContent).toBe("Σ 250.0K token");
    expect(screen.getByTestId("chip-A").getAttribute("title")).toMatch(/Σ 1.25M token$/m);
    expect(screen.getByTestId("ac-tokens").textContent).toBe("Σ 1.25M token");
  });

  describe("驗收者", () => {
    const orch = agent({ id: "o1", kind: "orchestrator", name: "協調者", branch: "aiterm-integration" });
    const ver = agent({ id: "v1", kind: "verifier", name: "驗收者" });
    const modA = card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1" });
    const merged = card({ id: "MG", title: "合併", status: "done", outcome: "success", card_kind: "merge", agent_id: "o1", finished_at: 10 });
    const verify = (over: Partial<TaskWithAttachments>) =>
      card({ id: "V", title: "驗收：合併結果", status: "done", outcome: "success", card_kind: "verify", agent_id: "v1", review_of: "MG", finished_at: 20, ...over });

    it("Agent 池有驗收者，已放就不能再放", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), ver]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      const item = await screen.findByTestId("pool-verifier");
      await waitFor(() => expect(item.getAttribute("aria-disabled")).toBe("true"));
    });

    it("合併完成、驗收中：頂列寫驗收中，協調者不放「合併分支」", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), orch, ver]);
      vi.mocked(listTasks).mockResolvedValue([modA, merged, verify({ status: "running", outcome: null, finished_at: null })]);
      view();
      await waitFor(() => expect(screen.getByTestId("ac-summary").textContent).toMatch(/驗收中/));
      expect(within(screen.getByTestId("agent-o1")).queryByText(/合併分支/)).toBeNull();
      expect(within(screen.getByTestId("agent-v1")).getByText(/驗收合併結果中/)).toBeTruthy();
    });

    it("驗收退回：修正還在做寫「修正中」，做完了寫「等待重新合併」", async () => {
      const failed = verify({ verdict: "fail", review_reasons: JSON.stringify(["導覽列"]) });
      const fix = card({ id: "F", title: "修正：A 登入", status: "running", outcome: null, card_kind: "fix", agent_id: "a1", module_id: "A", review_of: "A" });
      vi.mocked(listAgents).mockResolvedValue([agent(), orch, ver]);
      vi.mocked(listTasks).mockResolvedValue([modA, merged, failed, fix]);
      const { unmount } = view();
      await waitFor(() => expect(within(screen.getByTestId("agent-v1")).getByText(/工程師修正中/)).toBeTruthy());
      unmount();

      vi.mocked(listTasks).mockResolvedValue([modA, merged, failed, { ...fix, status: "done", outcome: "success", finished_at: 30 }]);
      view();
      await waitFor(() => expect(within(screen.getByTestId("agent-v1")).getByText(/修正已完成，等待重新合併/)).toBeTruthy());
      expect(screen.getByTestId("ac-summary").textContent).toMatch(/等待重新合併/);
    });

    it("驗收報告漏了模組而需處理：驗收者卡上直接寫出原因", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), orch, ver]);
      vi.mocked(listTasks).mockResolvedValue([
        modA,
        merged,
        verify({ verdict: "attention", review_reasons: JSON.stringify(["驗收報告沒有涵蓋這些模組（2 個）：B 後端、C 前端"]) }),
      ]);
      view();
      const node = await screen.findByTestId("agent-v1");
      await waitFor(() => expect(within(node).getByText(/B 後端、C 前端/)).toBeTruthy());
    });

    it("驗收要你決定：卡上可以放行，報告列出每項與截圖", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), orch, ver]);
      vi.mocked(listTasks).mockResolvedValue([modA, merged, verify({ verdict: "attention", review_reasons: JSON.stringify(["整體樣式"]) })]);
      vi.mocked(verifyReport).mockResolvedValue({
        report: {
          verdict: "fail",
          project_type: "web",
          items: [
            { criterion: "登入成功", status: "pass", evidence: ["evidence/login.png"] },
            { criterion: "整體樣式", status: "fail", evidence: ["evidence/style.png"], steps: "1. 打開首頁", actual: "版面跑掉" },
            { criterion: "付款", status: "manual", evidence: [], notes: "要真實付款" },
          ],
        },
        images: { "evidence/login.png": "data:image/png;base64,AAAA", "evidence/style.png": "data:image/png;base64,BBBB" },
      });
      view();
      const node = await screen.findByTestId("agent-v1");
      await waitFor(() => expect(within(node).getByText(/需要你決定/)).toBeTruthy());
      expect(screen.getByTestId("ac-summary").textContent).toMatch(/驗收沒通過/);

      fireEvent.click(within(node).getByText("驗收報告"));
      const dlg = await screen.findByRole("dialog", { name: "驗收報告" });
      await waitFor(() => expect(within(dlg).getByTestId("verify-summary").textContent).toMatch(/通過 1 · 沒通過 1 · 需你確認 1/));
      expect(within(dlg).getAllByTestId(/^verify-item-/).map((e) => e.dataset.testid)).toEqual([
        "verify-item-fail",
        "verify-item-manual",
        "verify-item-pass",
      ]);
      expect(within(dlg).getByText("版面跑掉")).toBeTruthy();
      expect(within(dlg).getByText("要真實付款")).toBeTruthy();
      expect(within(dlg).getByAltText("evidence/style.png").getAttribute("src")).toBe("data:image/png;base64,BBBB");

      fireEvent.click(within(dlg).getByRole("button", { name: "匯出" }));
      await waitFor(() => expect(within(dlg).getByText(/已匯出：\/Users\/me\/驗收報告.html/)).toBeTruthy());
      const [path, html] = vi.mocked(writeTextFile).mock.calls[0];
      expect(path).toBe("/Users/me/驗收報告.html");
      expect(html).toContain("版面跑掉");
      expect(html).toContain("data:image/png;base64,BBBB");
      expect(html).toContain("HTBKTW");

      fireEvent.click(within(dlg).getByRole("button", { name: "放行" }));
      await waitFor(() => expect(vi.mocked(acceptVerification)).toHaveBeenCalledWith("p1", "V"));
    });

    it("模組都審過了，審核者不再顯示「等待工程師交件」", async () => {
      const rev = agent({ id: "r1", kind: "reviewer", name: "審核者" });
      vi.mocked(listAgents).mockResolvedValue([agent(), rev]);
      vi.mocked(listTasks).mockResolvedValue([
        modA,
        card({ id: "RA", title: "審查", status: "done", outcome: "success", card_kind: "review", module_id: "A", review_of: "A", agent_id: "r1", verdict: "pass" }),
      ]);
      view();
      const node = await screen.findByTestId("agent-r1");
      await waitFor(() => expect(within(node).getByText(/模組都審查通過了/)).toBeTruthy());
      expect(within(node).queryByText(/等待工程師交件/)).toBeNull();
    });

    it("驗收通過：驗收者顯示通過，頂列照程式庫結果", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), orch, ver]);
      vi.mocked(listTasks).mockResolvedValue([modA, { ...merged, verdict: "repo_merged" }, verify({ verdict: "pass" })]);
      view();
      const node = await screen.findByTestId("agent-v1");
      await waitFor(() => expect(within(node).getByText(/驗收通過/)).toBeTruthy());
      expect(screen.getByTestId("ac-summary").textContent).toMatch(/已合回程式庫/);
    });
  });

  it("模組庫的模組可以直接刪除：先在原地確認，取消就不刪", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([card({ id: "C", title: "C 訂單", status: "planning" })]);
    view();
    const mod = await screen.findByTestId("module-C");
    fireEvent.click(within(mod).getByRole("button", { name: /刪除模組|Delete module/ }));
    expect(within(mod).getByText(/刪除這個模組？|Delete this module\?/)).toBeTruthy();
    fireEvent.click(within(mod).getByRole("button", { name: /^取消$|^Cancel$/ }));
    expect(deleteTask).not.toHaveBeenCalled();
    expect(within(mod).queryByText(/刪除這個模組？/)).toBeNull();

    fireEvent.click(within(mod).getByRole("button", { name: /刪除模組|Delete module/ }));
    fireEvent.click(within(mod).getByRole("button", { name: /^刪除$|^Delete$/ }));
    await waitFor(() => expect(deleteTask).toHaveBeenCalledWith("p1", "C", false));
  });

  it("新增模組時自動帶入這個專案的專案資料夾，不用上次在看板用過的", async () => {
    localStorage.setItem("aiterm_last_task_dir", "/somewhere/else");
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const add = await screen.findByRole("button", { name: /新增模組/ });
    await waitFor(() => expect(projectRepo).toHaveBeenCalled());
    fireEvent.click(add);
    expect(((await screen.findByTestId("task-dir-input")) as HTMLInputElement).value).toBe("/repo/htbktw");
  });

  it("新增模組可以一鍵帶入「舊系統盤點」卡片範本", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    fireEvent.click(await screen.findByRole("button", { name: /新增模組/ }));
    fireEvent.click(await screen.findByRole("button", { name: /舊系統盤點/ }));
    const inputs = screen.getAllByRole("textbox") as HTMLInputElement[];
    expect(inputs.some((i) => i.value.startsWith("盤點："))).toBe(true);
    expect(inputs.some((i) => /docs\/inventory\//.test(i.value) && /檔案路徑/.test(i.value))).toBe(true);
  });

  it("把模組拖到 Agent 上會指派給它", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([card({ id: "C", title: "C 訂單", status: "planning" })]);
    view();
    const mod = await screen.findByTestId("module-C");
    drag(mod, screen.getByTestId("agent-a1"));
    await waitFor(() => expect(assignAgent).toHaveBeenCalledWith("p1", "C", "a1"));
  });

  it("把待執行的 chip 拖回模組庫會取消指派", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([card({ id: "B", title: "B", status: "queued", agent_id: "a1" })]);
    view();
    const chip = await screen.findByTestId("chip-B");
    const lib = document.querySelector('[data-drop="library"]') as Element;
    drag(chip, lib);
    await waitFor(() => expect(assignAgent).toHaveBeenCalledWith("p1", "B", null));
  });

  it("從 Agent 池拖到桌布會開指派角色對話框，送出才建立", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const pool = await screen.findByTestId("pool-coder");
    drag(pool, document.querySelector('[data-drop="canvas"]') as Element);
    const dlg = await screen.findByRole("dialog");
    expect(createAgent).not.toHaveBeenCalled();
    await waitFor(() =>
      expect((within(dlg).getByLabelText(/程式庫|Repository/) as HTMLInputElement).value).toBe("/repo/htbktw"),
    );
    fireEvent.click(within(dlg).getByRole("button", { name: /從預設角色帶入|Start from a preset/ }));
    fireEvent.click(within(dlg).getByRole("menuitem", { name: /規格撰寫師|Spec Writer/ }));
    expect((within(dlg).getByLabelText(/^角色名稱$|^Role name$/) as HTMLInputElement).value).toMatch(/規格撰寫師|Spec Writer/);
    await placeOnCanvas(dlg);
    await waitFor(() =>
      expect(createAgent).toHaveBeenCalledWith(
        "p1",
        expect.objectContaining({
          kind: "coder",
          role: expect.stringMatching(/規格撰寫師|Spec Writer/),
          prompt_prefix: expect.stringMatching(/docs\/specs/),
          project_dir: "/repo/htbktw",
        }),
      ),
    );
  });

  it("審核者的角色選單有綜合審核者（一般＋資安），選了會帶入兩種檢查的提示詞", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    drag(await screen.findByTestId("pool-reviewer"), document.querySelector('[data-drop="canvas"]') as Element);
    const dlg = await screen.findByRole("dialog");
    fireEvent.click(within(dlg).getByRole("button", { name: /從預設角色帶入|Start from a preset/ }));
    fireEvent.click(within(dlg).getByRole("menuitem", { name: /綜合審核者/ }));
    expect((within(dlg).getByLabelText(/^角色名稱$|^Role name$/) as HTMLInputElement).value).toBe("綜合審核者（一般＋資安）");
    const prompt = (within(dlg).getByLabelText(/提示詞|Prompt/) as HTMLTextAreaElement).value;
    expect(prompt).toMatch(/正確性/);
    expect(prompt).toMatch(/注入/);
  });

  it("新的審核者、驗收者模型預設 sonnet；工程師沿用預設", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    for (const [kind, expected] of [["verifier", "sonnet"], ["reviewer", "sonnet"], ["coder", ""]] as const) {
      drag(await screen.findByTestId(`pool-${kind}`), document.querySelector('[data-drop="canvas"]') as Element);
      const dlg = await screen.findByRole("dialog");
      expect((within(dlg).getByLabelText(/^模型$|^Model$/) as HTMLInputElement).value).toBe(expected);
      fireEvent.click(within(dlg).getByRole("button", { name: /取消|Cancel/ }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    }
  });

  it("桌布空白時中間有「從團隊範本開始」", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    expect(await screen.findByRole("dialog", { name: "團隊範本" })).toBeTruthy();
  });

  it("需求先行：勾「不需要加技能」→ 建預設團隊、需求直接派給第一位工程師；有 Agent 時不出現", async () => {
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    let n = 0;
    vi.mocked(createAgent).mockImplementation(async () => `ag${++n}`);
    // clearAllMocks 不還原實作：測完把 createAgent 還原，免得影響後面的測試。
    onTestFinished(() => void vi.mocked(createAgent).mockResolvedValue("new-agent"));
    const { createTask } = await import("../../ipc/tasks");
    vi.mocked(createTask).mockResolvedValueOnce("t-first");
    const { unmount } = view();
    const send = (await screen.findByTestId("ac-req-send")) as HTMLButtonElement;
    expect(send.disabled).toBe(true); // 還沒打需求
    fireEvent.change(screen.getByTestId("ac-req-input"), { target: { value: "做一個待辦清單\n要能勾選" } });
    fireEvent.click(screen.getByTestId("ac-req-skip-skills"));
    await waitFor(() => expect(send.disabled).toBe(false)); // 程式庫檢查通過
    fireEvent.click(send);
    await waitFor(() => expect(assignAgent).toHaveBeenCalledWith("p1", "t-first", "ag1"));
    expect(createAgent).toHaveBeenCalled();
    expect(vi.mocked(createTask).mock.calls[0][1]).toMatchObject({ title: "做一個待辦清單", project_dir: "/repo/htbktw" });
    unmount();

    vi.mocked(listAgents).mockResolvedValue([agent()]);
    view();
    await screen.findByTestId("agent-a1");
    expect(screen.queryByTestId("ac-req")).toBeNull();
  });

  it("需求先行：預設建好團隊後先停下來，讓使用者掛技能，按「開始執行」才派工", async () => {
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    let n = 0;
    vi.mocked(createAgent).mockImplementation(async () => `ag${++n}`);
    onTestFinished(() => void vi.mocked(createAgent).mockResolvedValue("new-agent"));
    const { createTask } = await import("../../ipc/tasks");
    vi.mocked(createTask).mockResolvedValueOnce("t-first");
    view();
    const send = (await screen.findByTestId("ac-req-send")) as HTMLButtonElement;
    expect((screen.getByTestId("ac-req-skip-skills") as HTMLInputElement).checked).toBe(false); // 預設不自動開始
    fireEvent.change(screen.getByTestId("ac-req-input"), { target: { value: "做一個待辦清單" } });
    await waitFor(() => expect(send.disabled).toBe(false));
    // 團隊建好之後桌布上就有 Agent 了：重新整理會讀到它們。
    vi.mocked(listAgents).mockResolvedValue([agent({ id: "ag1" })]);
    fireEvent.click(send);

    const start = await screen.findByTestId("ac-req-start-run");
    await waitFor(() => expect(createTask).toHaveBeenCalled());
    expect(assignAgent, "還沒按開始，不能派工").not.toHaveBeenCalled();
    expect(screen.getByTestId("ac-req-notice-pending").textContent).toMatch(/資料庫|Database/);
    fireEvent.click(start);
    await waitFor(() => expect(assignAgent).toHaveBeenCalledWith("p1", "t-first", "ag1"));
    await waitFor(() => expect(screen.queryByTestId("ac-req-notice")).toBeNull());
  });

  it("團隊建好之後常駐輸入框出現（空桌布時只有需求先行那一個）；快速路徑的模組帶「快速」標記", async () => {
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const { unmount } = view();
    await screen.findByTestId("ac-req");
    expect(screen.queryByTestId("ac-cmd")).toBeNull();
    unmount();

    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "F", title: "改按鈕顏色", agent_id: "a1", status: "done", outcome: "success", fast: true }),
      card({ id: "N", title: "做統計頁", agent_id: "a1", status: "done", outcome: "success" }),
    ]);
    view();
    expect(await screen.findByTestId("ac-cmd")).toBeTruthy();
    expect(screen.queryByTestId("ac-req")).toBeNull();
    expect(await screen.findByTestId("chip-fast-F")).toBeTruthy();
    expect(screen.queryByTestId("chip-fast-N")).toBeNull();
  });

  it("需求先行：AI 潤飾會改寫輸入框，可以還原", async () => {
    const { listProviders } = await import("../../ipc/provider");
    const { invokeAiChat } = await import("../../ipc/ai");
    vi.mocked(listProviders).mockResolvedValue([
      { id: "pv", name: "P", provider_type: "openai", model: "m", is_default: true } as never,
    ]);
    onTestFinished(() => void vi.mocked(listProviders).mockResolvedValue([]));
    vi.mocked(invokeAiChat).mockResolvedValue({ content: "目標：待辦清單網站\n驗收：可勾選" } as never);
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const input = (await screen.findByTestId("ac-req-input")) as HTMLTextAreaElement;
    const refine = screen.getByTestId("ac-req-refine") as HTMLButtonElement;
    expect(refine.disabled).toBe(true); // 還沒打字
    fireEvent.change(input, { target: { value: "做待辦清單" } });
    await waitFor(() => expect(refine.disabled).toBe(false));
    fireEvent.click(refine);
    await waitFor(() => expect(input.value).toContain("驗收：可勾選"));
    fireEvent.click(screen.getByTestId("ac-req-refine-undo"));
    expect(input.value).toBe("做待辦清單");
    expect(screen.queryByTestId("ac-req-refine-undo")).toBeNull();
  });

  it("每個分頁用自己記住的看板專案；切換專案寫回這個分頁", async () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW"), proj("p2", "Pomodoro")]);
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    localStorage.setItem("aiterm.agentCanvas.project", "p1"); // 全域「上次選的」是 p1
    const onProjectChange = vi.fn();
    render(
      <LocaleProvider>
        <AgentCanvasView isActive initialProjectId="p2" onProjectChange={onProjectChange} />
      </LocaleProvider>,
    );
    const select = (await screen.findByDisplayValue("Pomodoro")) as HTMLSelectElement;
    expect(select.value).toBe("p2");
    // 名稱每次都回報（專案改名後標題跟上），id 不變。
    await waitFor(() => expect(onProjectChange).toHaveBeenCalledWith("p2", "Pomodoro"));
    await waitFor(() => expect(listAgents).toHaveBeenCalledWith("p2"));
    fireEvent.change(select, { target: { value: "p1" } });
    expect(onProjectChange).toHaveBeenLastCalledWith("p1", "HTBKTW");
  });

  it("連上 server 之後，開機就掛著的畫布下拉選單也會多出 server 的共用看板專案", async () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW")]); // 開機時還沒連上
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    render(
      <LocaleProvider>
        <AgentCanvasView isActive />
      </LocaleProvider>,
    );
    const select = (await screen.findByDisplayValue("HTBKTW")) as HTMLSelectElement;
    expect(Array.from(select.options).map((o) => o.textContent)).toEqual(["HTBKTW"]);
    // 連線完成：後端送 tasks-updated，專案清單多了一筆。
    vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW"), proj("remote:srv-1", "🌐 範例科技")]);
    await act(async () => {
      tasksUpdated?.();
    });
    await waitFor(() => expect(Array.from(select.options).map((o) => o.textContent)).toEqual(["HTBKTW", "🌐 範例科技"]));
    expect(select.value).toBe("p1"); // 已經選好的專案不會被換掉
  });

  it("切到載入失敗的專案（server 連不上）：不留著上一個專案的節點", async () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW"), proj("remote:srv", "🌐 範例科技")]);
    vi.mocked(listAgents).mockImplementation(async (id: string) => {
      if (id === "remote:srv") throw new Error("連不上 server");
      return [agent({ name: "工程師甲" })];
    });
    vi.mocked(listTasks).mockResolvedValue([]);
    render(
      <LocaleProvider>
        <AgentCanvasView isActive initialProjectId="p1" />
      </LocaleProvider>,
    );
    expect(await screen.findByText("工程師甲")).toBeTruthy();
    fireEvent.change(screen.getByDisplayValue("HTBKTW"), { target: { value: "remote:srv" } });
    await waitFor(() => expect(screen.queryByText("工程師甲")).toBeNull());
    expect(await screen.findByText(/連不上 server/)).toBeTruthy();
  });

  it("共用專案頂列有「由 server 執行」開關；只有規劃中的合併卡才出現「核准合併」", async () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    vi.mocked(listProjects).mockResolvedValue([proj("remote:srv", "🌐 範例科技")]);
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(getOrchestration).mockResolvedValue(true);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "mg1", title: "合併待核准", card_kind: "merge", status: "planning" }),
      card({ id: "mg0", title: "合併待核准", card_kind: "merge", status: "done" }), // 核准過的不再出現
      card({ id: "w1", title: "一般卡", card_kind: "work", status: "planning" }),
    ]);
    render(
      <LocaleProvider>
        <AgentCanvasView isActive initialProjectId="remote:srv" />
      </LocaleProvider>,
    );
    expect(await screen.findByTestId("ac-server-run")).toHaveAttribute("aria-pressed", "true");
    expect(await screen.findAllByTestId("ac-merge-approve")).toHaveLength(1);
    expect(getOrchestration).toHaveBeenCalledWith("remote:srv");
  });

  it("工單：共用專案才有工單列；篩選後畫布只顯示那張工單的卡，工單的卡不算進專案完成摘要", async () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    const o = {
      id: "o1", title: "登入", status: "active" as const, stage: "building" as const, awaiting: null, problems: [], passed: 0, total: 1, created_by: "小華", created_at: 0, finished_at: null, can_review: true, can_manage: true,
    };
    vi.mocked(getOrderSettings).mockImplementation(async (id) =>
      id.startsWith("remote:") ? { enabled: true, max_active: 2, spec_gate: true, reviewers: [], readiness: { missing: [], warnings: [] }, members: [], is_admin: true, can_review: true, drop_dir: "", drop_problem: null } : null,
    );
    vi.mocked(listOrders).mockResolvedValue([o]);
    vi.mocked(listProjects).mockResolvedValue([proj("remote:srv", "🌐 範例科技"), proj("p1", "HTBKTW")]);
    vi.mocked(listAgents).mockResolvedValue([agent({ id: "a1" })]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "w1", title: "一般的模組", agent_id: "a1", status: "done", outcome: "success" }),
      card({ id: "w2", title: "工單的模組", agent_id: "a1", status: "queued", order_id: "o1" }),
    ]);
    render(
      <LocaleProvider>
        <AgentCanvasView isActive initialProjectId="remote:srv" />
      </LocaleProvider>,
    );
    expect(await screen.findByTestId("order-o1")).toHaveTextContent("登入");
    const node = await screen.findByTestId("agent-a1");
    expect(await within(node).findByText(/工單的模組/)).toBeTruthy();
    expect(screen.getByTestId("ac-summary")).toHaveTextContent("✓");
    fireEvent.change(screen.getByTestId("order-filter"), { target: { value: "plain" } });
    await waitFor(() => expect(within(screen.getByTestId("agent-a1")).queryByText(/工單的模組/)).toBeNull());
    fireEvent.change(screen.getByDisplayValue("🌐 範例科技"), { target: { value: "p1" } });
    await waitFor(() => expect(screen.queryByTestId("ac-orders")).toBeNull());
  });

  it("共用專案的技能：自訂、資料庫、系統連線都可拖、Agent 節點顯示 server 技能名稱，且不做本機路徑檢查", async () => {
    const { listServerSkills } = await import("../../ipc/serverSkills");
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    vi.mocked(listProjects).mockResolvedValue([proj("remote:srv", "🌐 範例科技")]);
    vi.mocked(listAgents).mockResolvedValue([agent({ id: "a1", custom_skills: JSON.stringify(["s1", "已刪掉的"]) })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listServerSkills).mockResolvedValue([{ id: "s1", name: "寫測試", description: "", files: 1, bytes: 10, uploaded_by: "小華", updated_at: 1 }]);
    vi.mocked(missingSkills).mockClear();
    render(
      <LocaleProvider>
        <AgentCanvasView isActive initialProjectId="remote:srv" />
      </LocaleProvider>,
    );
    const node = await screen.findByTestId("agent-a1");
    expect(await within(node).findByText(/寫測試/)).toBeTruthy();
    expect(within(node).queryByText(/已刪掉的/)).toBeNull();
    expect(screen.getByTestId("skill-custom")).toBeTruthy();
    expect(screen.getByTestId("skill-db")).toBeTruthy(); // 資料庫技能在 server 上也支援
    expect(screen.getByTestId("skill-systems")).toBeTruthy(); // 系統連線技能在 server 上也支援
    expect(missingSkills).not.toHaveBeenCalled();
  });

  it("專案下拉選單：有共用專案時分成「本機」「共用」兩組；沒有時維持單純清單", async () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW")]);
    const first = render(
      <LocaleProvider>
        <AgentCanvasView isActive />
      </LocaleProvider>,
    );
    const plain = (await screen.findByDisplayValue("HTBKTW")) as HTMLSelectElement;
    expect(plain.querySelectorAll("optgroup")).toHaveLength(0);
    first.unmount();

    vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW"), proj("remote:srv", "🌐 範例科技")]);
    render(
      <LocaleProvider>
        <AgentCanvasView isActive />
      </LocaleProvider>,
    );
    const grouped = (await screen.findByDisplayValue("HTBKTW")) as HTMLSelectElement;
    const groups = Array.from(grouped.querySelectorAll("optgroup"));
    expect(groups.map((g) => g.label)).toEqual(["本機專案", "共用專案（server）"]);
    expect(Array.from(groups[0].querySelectorAll("option")).map((o) => o.value)).toEqual(["p1"]);
    expect(Array.from(groups[1].querySelectorAll("option")).map((o) => o.value)).toEqual(["remote:srv"]);
  });

  it("沒連 server 時頂列有「共用 server」入口；連上後消失", async () => {
    vi.mocked(listProjects).mockResolvedValue([
      { id: "p1", name: "HTBKTW", description: "", path: "/p1", status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null },
    ]);
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const ui = () => (
      <MemoryRouter>
        <LocaleProvider>
          <AgentCanvasView isActive />
        </LocaleProvider>
      </MemoryRouter>
    );
    serverConn.connected = false;
    const first = render(ui());
    expect(await screen.findByTestId("ac-no-server")).toHaveTextContent("共用 server");
    first.unmount();
    serverConn.connected = true;
    render(ui());
    await screen.findByDisplayValue("HTBKTW");
    expect(screen.queryByTestId("ac-no-server")).toBeNull();
    serverConn.connected = false;
  });

  it("新分頁沒有記住的專案：用上次選的，並記到這個分頁上", async () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });
    vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW"), proj("p2", "Pomodoro")]);
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    localStorage.setItem("aiterm.agentCanvas.project", "p2");
    const onProjectChange = vi.fn();
    render(
      <LocaleProvider>
        <AgentCanvasView isActive onProjectChange={onProjectChange} />
      </LocaleProvider>,
    );
    expect(((await screen.findByDisplayValue("Pomodoro")) as HTMLSelectElement).value).toBe("p2");
    await waitFor(() => expect(onProjectChange).toHaveBeenCalledWith("p2", "Pomodoro"));
  });

  it("團隊範本：內建六組，選一組加到目前桌布（專案的程式庫）；已經有的審核者不重複，名稱不撞", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "審核者", canvas_x: 400 })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await openTemplates();
    const dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    expect(await within(dlg).findByText("/repo/htbktw")).toBeTruthy();
    for (const name of ["快速修改", "修 Bug", "標準開發", "規格先行", "舊系統轉換", "舊系統盤點"]) expect(within(dlg).getByText(name)).toBeTruthy();
    // 還沒選範本：套用按鈕不能按，說明出現在選了之後。
    expect(within(dlg).getByRole("button", { name: "加到目前桌布" })).toBeDisabled();
    expect(within(dlg).queryByTestId("tpl-detail")).toBeNull();
    const apply = chooseTemplate(dlg, "tpl-builtin-standard");
    expect(within(dlg).getByTestId("tpl-detail").textContent).toMatch(/前端與程式碼工程師分工/);
    await waitFor(() => expect(apply).not.toBeDisabled());
    fireEvent.click(apply);
    await waitFor(() => expect(createAgent).toHaveBeenCalledTimes(4));
    const made = vi.mocked(createAgent).mock.calls.map((c) => c[1]);
    expect(made.map((m) => m.kind)).toEqual(["coder", "coder", "orchestrator", "verifier"]);
    expect(made.every((m) => m.project_dir === "/repo/htbktw")).toBe(true);
    expect(setProjectRepo).not.toHaveBeenCalled();
  });

  it("團隊範本：桌布上已有團隊時主要按鈕是建立成新編制；空桌布時是加到目前桌布", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const { unmount } = view();
    await openTemplates();
    let dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    let add = chooseTemplate(dlg, "tpl-builtin-migration");
    expect(within(dlg).getByRole("button", { name: "建立成新編制「舊系統轉換」" }).className).toContain("aiterm-btn--primary");
    expect(add.className).not.toContain("aiterm-btn--primary");
    unmount();

    vi.mocked(listAgents).mockResolvedValue([]);
    view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    add = chooseTemplate(dlg, "tpl-builtin-migration");
    expect(add.className).toContain("aiterm-btn--primary");
  });

  it("團隊範本：桌布上已有 Agent 時專案資料夾鎖定為它們的程式庫，不能更換（避免一個團隊兩個程式庫）", async () => {
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "agents" });
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await openTemplates();
    const dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    expect(await within(dlg).findByText("/repo/htbktw")).toBeTruthy();
    expect(within(dlg).queryByRole("button", { name: "更換" })).toBeNull();
    expect(within(dlg).getByText(/團隊正在使用這個資料夾/)).toBeTruthy();
  });

  it("團隊範本：桌布是空的時更換專案資料夾會立刻記住，不必等套用", async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(open).mockResolvedValueOnce("/repo/new");
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/old", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    const dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    fireEvent.click(await within(dlg).findByRole("button", { name: "更換" }));
    fireEvent.click(within(dlg).getByRole("button", { name: "選擇…" }));
    await waitFor(() => expect(setProjectRepo).toHaveBeenCalledWith("p1", "/repo/new"));
    expect(createAgent).not.toHaveBeenCalled();
  });

  it("放新 Agent：桌布上已有團隊時程式庫鎖定為團隊的；空桌布預設帶專案資料夾", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const { unmount } = view();
    await screen.findByTestId("agent-a1");
    drag(screen.getByTestId("pool-reviewer"), document.querySelector('[data-drop="canvas"]') as Element);
    let dlg = await screen.findByRole("dialog");
    expect(within(dlg).queryByLabelText(/程式庫|Repository/)).toBeNull();
    expect(within(dlg).getByText("/repo/htbktw")).toBeTruthy();
    unmount();

    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/chosen", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    view();
    await waitFor(() => expect(projectRepo).toHaveBeenCalled());
    drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
    dlg = await screen.findByRole("dialog");
    await waitFor(() => expect((within(dlg).getByLabelText(/程式庫|Repository/) as HTMLInputElement).value).toBe("/repo/chosen"));
  });

  it("清空團隊：確認後移除全部 Agent；取消就不動；桌布空的時候不出現", async () => {
    const { confirm } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "a2", name: "工程師2" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const { unmount } = view();
    const clear = async () => {
      fireEvent.click(await screen.findByTestId("ac-formation"));
      fireEvent.click(await screen.findByTestId("ac-clear-team"));
    };
    vi.mocked(confirm).mockResolvedValueOnce(false);
    await clear();
    await waitFor(() => expect(confirm).toHaveBeenCalledWith(expect.stringMatching(/2 位/), expect.anything()));
    expect(deleteAllAgents).not.toHaveBeenCalled();
    vi.mocked(confirm).mockResolvedValueOnce(true);
    await clear();
    await waitFor(() => expect(deleteAllAgents).toHaveBeenCalledWith("p1"));
    unmount();

    vi.mocked(listAgents).mockResolvedValue([]);
    view();
    await screen.findByTestId("ac-templates-empty");
    fireEvent.click(await screen.findByTestId("ac-formation"));
    expect(screen.queryByTestId("ac-clear-team")).toBeNull();
  });

  it("團隊範本：存下桌布上的團隊成為我的範本，可以刪除", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await openTemplates();
    const dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    fireEvent.change(within(dlg).getByLabelText("範本名稱"), { target: { value: "我的小隊" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "存成範本" }));
    const item = await within(dlg).findByTestId("tpl-我的小隊");
    // 卡片寫的是組成（角色），跟內建範本一致。
    expect(item.textContent).toMatch(/Senior Coder/);
    fireEvent.click(within(item).getByRole("button", { name: /刪除範本/ }));
    expect(within(dlg).queryByTestId("tpl-我的小隊")).toBeNull();
  });

  /** 空桌布、專案還沒有程式庫：選一次並記住；不是程式庫的話在對話框裡初始化。 */
  it("團隊範本：專案還沒有程式庫時由使用者選（不是 git 就初始化），套用後記住", async () => {
    vi.mocked(projectRepo).mockResolvedValue(null);
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    // 空桌布上的需求框也會檢查同一個程式庫（排在對話框之前），先讓它拿一筆。
    vi.mocked(checkRepo).mockResolvedValueOnce({ status: "ok", branch: "main" }).mockResolvedValueOnce({ status: "not_repo" }).mockResolvedValue({ status: "ok", branch: "main" });
    view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    const dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    // 專案還沒有程式庫：系統不自己帶入，請使用者選。
    expect(await within(dlg).findByText(/按「選擇…」挑 Agent 要寫程式的資料夾/)).toBeTruthy();
    expect(within(dlg).queryByText(/workspace/)).toBeNull();
    fireEvent.click(within(dlg).getByRole("button", { name: "選擇…" }));
    // 這兩步要等目錄檢查回來；CI 上預設的 1 秒會不夠。
    fireEvent.click(await within(dlg).findByRole("button", { name: "初始化為 git repo" }, { timeout: 5000 }));
    await waitFor(() => expect(initRepo).toHaveBeenCalledWith("/repo", "p1"), { timeout: 5000 });
    const apply = chooseTemplate(dlg, "tpl-builtin-quick");
    await waitFor(() => expect(apply).not.toBeDisabled());
    fireEvent.click(apply);
    await waitFor(() => expect(createAgent).toHaveBeenCalledWith("p1", expect.objectContaining({ kind: "coder", project_dir: "/repo" })));
    expect(setProjectRepo).toHaveBeenCalledWith("p1", "/repo");
  });

  it("團隊範本：選到看板專案資料夾要說清楚，而且不給初始化", async () => {
    vi.mocked(projectRepo).mockResolvedValue(null);
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    // 空桌布上的需求框也會檢查同一個程式庫（排在對話框之前），先讓它拿一筆。
    vi.mocked(checkRepo).mockResolvedValueOnce({ status: "ok", branch: "main" }).mockResolvedValueOnce({ status: "board_folder" });
    view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    const dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    fireEvent.click(await within(dlg).findByRole("button", { name: "選擇…" }));
    expect((await within(dlg).findByTestId("repo-status")).textContent).toMatch(/看板專案資料夾，不是程式碼/);
    expect(within(dlg).queryByRole("button", { name: /初始化|第一個 commit/ })).toBeNull();
    expect(chooseTemplate(dlg, "tpl-builtin-quick")).toBeDisabled();
  });

  it("可以自訂角色名稱與提示詞，存成我的角色後下次從選單帶入", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
    let dlg = await screen.findByRole("dialog");
    fireEvent.change(within(dlg).getByLabelText(/^角色名稱$|^Role name$/), { target: { value: "SAP 顧問" } });
    const prefix = dlg.querySelector("textarea") as HTMLTextAreaElement;
    fireEvent.change(prefix, { target: { value: "你熟悉 SAP 模組，負責把 ABAP 邏輯搬到網頁。" } });
    fireEvent.click(within(dlg).getByRole("button", { name: /存成我的角色|Save as my role/ }));
    expect(within(dlg).getByText(/已存成我的角色|Saved to my roles/)).toBeTruthy();
    fireEvent.click(within(dlg).getByText(/取消|Cancel/));

    // 重新開一次對話框：我的角色出現在選單裡，帶入名稱與提示詞
    drag(screen.getByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
    dlg = await screen.findByRole("dialog");
    fireEvent.click(within(dlg).getByRole("button", { name: /從預設角色帶入|Start from a preset/ }));
    fireEvent.click(within(dlg).getByRole("menuitem", { name: /SAP 顧問/ }));
    expect((dlg.querySelector("textarea") as HTMLTextAreaElement).value).toContain("ABAP");
  });

  it("建立失敗（例如不是 git repo）錯誤留在對話框裡", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(createAgent).mockRejectedValueOnce("Agent 的程式庫必須是 git repo：/x");
    view();
    drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
    const dlg = await screen.findByRole("dialog");
    await waitFor(() => expect((within(dlg).getByLabelText(/程式庫|Repository/) as HTMLInputElement).value).not.toBe(""));
    await placeOnCanvas(dlg);
    expect(await within(dlg).findByRole("alert")).toHaveTextContent("必須是 git repo");
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  it("tasks-updated 會重新載入", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await screen.findByTestId("agent-a1");
    const before = vi.mocked(listAgents).mock.calls.length;
    tasksUpdated?.();
    await waitFor(() => expect(vi.mocked(listAgents).mock.calls.length).toBeGreaterThan(before));
  });

  it("暫停中的 Agent 顯示失敗卡片，重試與跳過呼叫 agents_resolve", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ paused_task_id: "F" })]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "F", title: "F 設定", status: "done", outcome: "failed", error_message: "boom", agent_id: "a1" }),
    ]);
    view();
    const node = await screen.findByTestId("agent-a1");
    expect(within(node).getByRole("alert")).toHaveTextContent("boom");
    fireEvent.click(within(node).getByText(/重試|Retry/));
    await waitFor(() => expect(resolveAgent).toHaveBeenCalledWith("p1", "a1", "retry"));
    fireEvent.click(within(node).getByText(/跳過|Skip/));
    await waitFor(() => expect(resolveAgent).toHaveBeenCalledWith("p1", "a1", "skip"));
  });

  describe("暫停與停止", () => {
    const running = () => card({ id: "R1", title: "做登入", status: "running", agent_id: "a1" });

    it("執行中的 Agent 有「停止」：中斷目前這張卡", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([running()]);
      view();
      fireEvent.click(await screen.findByTestId("agent-stop-a1"));
      await waitFor(() => expect(stopTask).toHaveBeenCalledWith("p1", "R1"));
    });

    it("沒在跑的 Agent 沒有「停止」", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      await screen.findByTestId("agent-a1");
      expect(screen.queryByTestId("agent-stop-a1")).toBeNull();
    });

    it("每位 Agent 可以暫停與繼續，暫停中顯示「已暫停」", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      fireEvent.click(await screen.findByTestId("agent-pause-a1"));
      await waitFor(() => expect(setManualPause).toHaveBeenCalledWith("p1", "a1", true));

      onTestFinished(() => void vi.mocked(manualPauseState).mockResolvedValue({ all: false, agents: [] }));
      vi.mocked(manualPauseState).mockResolvedValue({ all: false, agents: ["a1"] });
      act(() => tasksUpdated?.());
      expect(await within(screen.getByTestId("agent-a1")).findByText("已暫停")).toBeTruthy();
      fireEvent.click(screen.getByTestId("agent-pause-a1"));
      await waitFor(() => expect(setManualPause).toHaveBeenCalledWith("p1", "a1", false));
    });

    it("全部卡片都做完了：沒有東西可暫停，「全部暫停」不顯示；有排隊或執行中的卡就顯示", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1" })]);
      view();
      await screen.findByTestId("agent-a1");
      expect(screen.queryByTestId("ac-pause-all")).toBeNull();

      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1" }),
        card({ id: "B", title: "B", status: "queued", agent_id: "a1" }),
      ]);
      act(() => tasksUpdated?.());
      expect(await screen.findByTestId("ac-pause-all")).toBeTruthy();
    });

    it("排隊的卡在等別位工程師的前置：寫「等待前置模組完成」，不是「等待全域名額」", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "a2", name: "B" })]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "D", title: "D 前置", status: "running", agent_id: "a2" }),
        card({ id: "Q", title: "Q 後續", status: "queued", agent_id: "a1", depends_on: JSON.stringify(["D"]) }),
      ]);
      view();
      const node = await screen.findByTestId("agent-a1");
      expect(within(node).getByText("排隊中，等待前置模組完成")).toBeTruthy();
      expect(within(node).queryByText("排隊中，等待全域名額")).toBeNull();
    });

    it("排隊的卡沒有前置在等：維持「等待全域名額」", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([card({ id: "Q", title: "Q", status: "queued", agent_id: "a1" })]);
      view();
      const node = await screen.findByTestId("agent-a1");
      expect(within(node).getByText("排隊中，等待全域名額")).toBeTruthy();
    });

    it("已完成、有對話記錄的模組 chip 有「接著談」：按了請終端機頁開分頁執行接回對話的指令", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1", session_id: "s-1" }),
        card({ id: "B", title: "B 沒對話", status: "done", outcome: "success", agent_id: "a1", session_id: null }),
      ]);
      const focus = vi.fn();
      window.addEventListener("aiterm:open-terminal", focus);
      onTestFinished(() => window.removeEventListener("aiterm:open-terminal", focus));
      view();
      await screen.findByTestId("chip-A");
      expect(screen.queryByTestId("chip-continue-B")).toBeNull();

      fireEvent.click(screen.getByTestId("chip-continue-A"));

      await waitFor(() => expect(continueChat).toHaveBeenCalledWith("p1", "A"));
      await waitFor(() => expect(focus).toHaveBeenCalled());
      expect((focus.mock.calls[0][0] as CustomEvent).detail).toEqual({ cwd: "/repo", command: "claude --resume s1" });
      // 按「接著談」不該同時觸發 chip 本身的點擊（開對話記錄）。
      expect(readTranscript).not.toHaveBeenCalled();
    });

    it("「接著談」鈕排在標題前面：標題很長被截斷時，鈕也不會被擠出可視範圍（實機抓到）", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "撰寫一個 ESP32 範例程式（預設：Arduino 框架、通用 ESP32 DevKit 開發板）內容很長很長很長", status: "done", outcome: "success", agent_id: "a1", session_id: "s-1" }),
      ]);
      view();
      const chip = await screen.findByTestId("chip-A");
      const btn = screen.getByTestId("chip-continue-A");
      // 在 DOM 順序上，鈕要早於標題文字（chip 的 overflow 是從尾端截斷的）。
      const titleNode = Array.from(chip.childNodes).find((n) => n.nodeType === Node.TEXT_NODE && (n.textContent ?? "").includes("ESP32"));
      expect(titleNode).toBeTruthy();
      expect(btn.compareDocumentPosition(titleNode as Node) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    });

    it("審核者／驗收者／協調者節點：最近一張已完成、有對話記錄的審核／驗收／合併卡也能「接著談」", async () => {
      vi.mocked(listAgents).mockResolvedValue([
        agent(),
        agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 400 }),
        agent({ id: "o1", kind: "orchestrator", name: "O", canvas_x: 800 }),
        agent({ id: "v1", kind: "verifier", name: "V", canvas_x: 1200 }),
      ]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1", session_id: "s-a" }),
        card({ id: "RV", title: "審 A", status: "done", outcome: "success", agent_id: "r1", card_kind: "review", module_id: "A", review_of: "A", verdict: "pass", session_id: "s-rv", finished_at: 5 }),
        card({ id: "MG", title: "合併", status: "done", outcome: "success", agent_id: "o1", card_kind: "merge", session_id: "s-mg", finished_at: 6 }),
        card({ id: "VF", title: "驗收", status: "done", outcome: "success", agent_id: "v1", card_kind: "verify", verdict: "pass", session_id: "s-vf", finished_at: 7 }),
      ]);
      view();
      await screen.findByTestId("agent-r1");
      // 三顆按鈕各自接回自己那張卡（不是模組卡）。
      for (const [agentId, cardId] of [["r1", "RV"], ["o1", "MG"], ["v1", "VF"]]) {
        const node = screen.getByTestId(`agent-${agentId}`);
        fireEvent.click(within(node).getByTestId(`agent-continue-${agentId}`));
        await waitFor(() => expect(continueChat).toHaveBeenCalledWith("p1", cardId));
      }
    });

    it("審核者最近一張審核卡沒有對話記錄、或還在跑，就沒有「接著談」", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 400 })]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1" }),
        card({ id: "RV", title: "審 A", status: "done", outcome: "success", agent_id: "r1", card_kind: "review", module_id: "A", review_of: "A", session_id: null, finished_at: 5 }),
      ]);
      view();
      await screen.findByTestId("agent-r1");
      expect(screen.queryByTestId("agent-continue-r1")).toBeNull();
    });

    it("接著談失敗時顯示後端說明的原因", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1", session_id: "s-1" }),
      ]);
      vi.mocked(continueChat).mockRejectedValueOnce("這位工程師正在做別的卡");
      view();
      fireEvent.click(await screen.findByTestId("chip-continue-A"));
      expect(await screen.findByText(/這位工程師正在做別的卡/)).toBeTruthy();
    });

    describe("執行中補充一句", () => {
      const runningCard = (over: Partial<TaskWithAttachments> = {}) =>
        card({ id: "R1", title: "R1 任務", status: "running", agent_id: "a1", tab_id: "t1", dispatched_at: 1, ...over });

      it("桌布縮到 75% 以下：節點上只剩「補充」鈕，按下去在浮出框裡送出（zoom 有一路傳到補充框）", async () => {
        vi.mocked(listAgents).mockResolvedValue([agent()]);
        vi.mocked(listTasks).mockResolvedValue([runningCard()]);
        view();
        await screen.findByTestId("nudge-input-a1");
        const zoomOut = screen.getByRole("button", { name: /縮小|Zoom out/ });
        fireEvent.click(zoomOut); // 83%
        expect(screen.getByTestId("nudge-input-a1")).toBeInTheDocument();
        fireEvent.click(zoomOut); // 69%
        expect(screen.getByTestId("ac-zoom-pct")).toHaveTextContent("69%");
        expect(screen.queryByTestId("nudge-input-a1")).toBeNull();
        fireEvent.click(screen.getByTestId("nudge-open-a1"));
        fireEvent.change(screen.getByTestId("nudge-input-a1"), { target: { value: "縮小也能補充" } });
        fireEvent.click(screen.getByTestId("nudge-send-a1"));
        await waitFor(() => expect(nudgeTask).toHaveBeenCalledWith("p1", "R1", "縮小也能補充"));
      });

      it("執行中的卡有「補充」輸入：送出後呼叫後端、清空輸入並提示", async () => {
        vi.mocked(listAgents).mockResolvedValue([agent()]);
        vi.mocked(listTasks).mockResolvedValue([runningCard()]);
        view();
        const input = (await screen.findByTestId("nudge-input-a1")) as HTMLInputElement;
        fireEvent.change(input, { target: { value: "  請改用繁體中文  " } });
        fireEvent.click(screen.getByTestId("nudge-send-a1"));
        await waitFor(() => expect(nudgeTask).toHaveBeenCalledWith("p1", "R1", "請改用繁體中文"));
        await waitFor(() => expect(input.value).toBe(""));
      });

      it("送出後重抓訊息紀錄，活動記錄馬上看得到剛補充的那句", async () => {
        vi.mocked(listAgents).mockResolvedValue([agent()]);
        vi.mocked(listTasks).mockResolvedValue([runningCard()]);
        view();
        const input = (await screen.findByTestId("nudge-input-a1")) as HTMLInputElement;
        vi.mocked(listCardMessages).mockClear();
        vi.mocked(listCardMessages).mockResolvedValue([
          { id: 1, at: Math.floor(Date.now() / 1000), kind: "nudge", task_id: "R1", from_agent: null, to_agent: "a1", text: "請改用繁體中文" },
        ]);
        fireEvent.change(input, { target: { value: "請改用繁體中文" } });
        fireEvent.click(screen.getByTestId("nudge-send-a1"));
        await waitFor(() => expect(listCardMessages).toHaveBeenCalled());
        await waitFor(() => expect(document.querySelector(".ac-log")?.textContent).toContain("你對 Coder Agent1 補充：「請改用繁體中文」"));
      });

      it("Enter 送出、輸入組字（IME）中的 Enter 不送出；空白不能送", async () => {
        vi.mocked(listAgents).mockResolvedValue([agent()]);
        vi.mocked(listTasks).mockResolvedValue([runningCard()]);
        vi.mocked(nudgeTask).mockClear();
        view();
        const input = await screen.findByTestId("nudge-input-a1");
        expect((screen.getByTestId("nudge-send-a1") as HTMLButtonElement).disabled).toBe(true);
        fireEvent.change(input, { target: { value: "好" } });
        fireEvent.keyDown(input, { key: "Enter", isComposing: true });
        expect(nudgeTask).not.toHaveBeenCalled();
        fireEvent.keyDown(input, { key: "Enter" });
        await waitFor(() => expect(nudgeTask).toHaveBeenCalledWith("p1", "R1", "好"));
      });

      it("送出失敗時顯示後端的原因並保留輸入，方便再試", async () => {
        vi.mocked(listAgents).mockResolvedValue([agent()]);
        vi.mocked(listTasks).mockResolvedValue([runningCard()]);
        vi.mocked(nudgeTask).mockRejectedValueOnce("這張卡不在執行中");
        view();
        const input = (await screen.findByTestId("nudge-input-a1")) as HTMLInputElement;
        fireEvent.change(input, { target: { value: "再來一句" } });
        fireEvent.click(screen.getByTestId("nudge-send-a1"));
        expect(await screen.findByText(/這張卡不在執行中/)).toBeTruthy();
        expect(input.value).toBe("再來一句");
      });

      it("沒有在執行的 Agent、還沒開好分頁的卡、等決策的卡都不顯示", async () => {
        vi.mocked(listAgents).mockResolvedValue([agent()]);
        vi.mocked(listTasks).mockResolvedValue([card({ id: "D", title: "D", status: "done", outcome: "success", agent_id: "a1" })]);
        view();
        await screen.findByTestId("agent-a1");
        expect(screen.queryByTestId("nudge-input-a1")).toBeNull();

        vi.mocked(listTasks).mockResolvedValue([runningCard({ tab_id: null })]);
        act(() => tasksUpdated?.());
        await waitFor(() => expect(screen.getByTestId("agent-a1").textContent).toContain("R1"));
        expect(screen.queryByTestId("nudge-input-a1")).toBeNull();
      });
    });

    it("頂列「全部暫停」暫停整個專案，再按一次繼續", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "a2", name: "B" })]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      fireEvent.click(await screen.findByTestId("ac-pause-all"));
      await waitFor(() => expect(setManualPause).toHaveBeenCalledWith("p1", null, true));

      onTestFinished(() => void vi.mocked(manualPauseState).mockResolvedValue({ all: false, agents: [] }));
      vi.mocked(manualPauseState).mockResolvedValue({ all: true, agents: [] });
      act(() => tasksUpdated?.());
      await waitFor(() => expect(screen.getByTestId("ac-pause-all").textContent).toMatch(/全部繼續/));
      expect(within(screen.getByTestId("agent-a2")).getByText("已暫停")).toBeTruthy();
      fireEvent.click(screen.getByTestId("ac-pause-all"));
      await waitFor(() => expect(setManualPause).toHaveBeenCalledWith("p1", null, false));
    });

    it("手動暫停又被取消卡住的 Agent：「繼續」仍然看得到，不會被失敗暫停的畫面蓋掉", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent({ paused_task_id: "S" })]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "S", title: "做登入", status: "done", outcome: "cancelled", error_message: "使用者停止", agent_id: "a1" }),
      ]);
      onTestFinished(() => void vi.mocked(manualPauseState).mockResolvedValue({ all: false, agents: [] }));
      vi.mocked(manualPauseState).mockResolvedValue({ all: false, agents: ["a1"] });
      view();
      const node = await screen.findByTestId("agent-a1");
      await waitFor(() => expect(within(node).getByText("已暫停")).toBeTruthy());
      expect(within(node).getByTestId("agent-pause-a1").textContent).toMatch(/繼續/);
    });

    it("按「前往分頁」但分頁已經被關掉：要告訴使用者，不能毫無反應", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      await screen.findByTestId("agent-a1");
      act(() => {
        window.dispatchEvent(new CustomEvent("aiterm:focus-tab-missing", { detail: { tabId: "gone" } }));
      });
      expect((await screen.findByRole("status")).textContent).toMatch(/分頁已經被關閉/);
    });

    it("使用者按停止後的卡不寫成「失敗」，而是「已停止」", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent({ paused_task_id: "S" })]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "S", title: "做登入", status: "done", outcome: "cancelled", error_message: "使用者停止", agent_id: "a1" }),
      ]);
      view();
      const alert = within(await screen.findByTestId("agent-a1")).getByRole("alert");
      expect(alert.textContent).toMatch(/已停止/);
      expect(alert.textContent).not.toMatch(/卡片失敗/);
    });
  });

  it("暫停的那張卡已經不存在（被刪掉）：仍要有出口可以解除暫停", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ paused_task_id: "GONE" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const node = await screen.findByTestId("agent-a1");
    expect(within(node).getByRole("alert")).toHaveTextContent(/已經不在|no longer exists/);
    expect(within(node).queryByRole("button", { name: /重試|Retry/ })).toBeNull(); // 沒有卡可以重試
    fireEvent.click(within(node).getByRole("button", { name: /解除暫停|Resume/ }));
    await waitFor(() => expect(resolveAgent).toHaveBeenCalledWith("p1", "a1", "skip"));
  });

  it("團隊編制：切換時有人在工作，確認後改成做完後切換；取消就不排", async () => {
    const { confirm } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(switchFormation).mockResolvedValue({ status: "busy", names: ["Coder Agent1"] });
    view();
    fireEvent.click(await screen.findByTestId("ac-formation"));
    vi.mocked(confirm).mockResolvedValueOnce(false);
    fireEvent.click(screen.getByRole("menuitem", { name: /轉換/ }));
    await waitFor(() => expect(confirm).toHaveBeenCalledWith(expect.stringMatching(/Coder Agent1 還在工作/), expect.anything()));
    expect(requestFormationSwitch).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("ac-formation"));
    vi.mocked(confirm).mockResolvedValueOnce(true);
    fireEvent.click(screen.getByRole("menuitem", { name: /轉換/ }));
    await waitFor(() => expect(requestFormationSwitch).toHaveBeenCalledWith("p1", "f2"));
  });

  it("團隊編制：活動記錄有切換紀錄；換掉的 Agent 完成的卡片仍顯示他的名字與角色", async () => {
    vi.mocked(formationsState).mockResolvedValue(formations({ log: [{ at: 500, from_name: "盤點", to_name: "轉換" }] }));
    vi.mocked(listRetiredAgents).mockResolvedValue([{ id: "gone", name: "研究工程師1", kind: "coder" }]);
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "盤點 AC", status: "done", outcome: "success", agent_id: "gone", dispatched_at: 100, finished_at: 200 }),
    ]);
    view();
    const log = (await screen.findByTestId("agent-a1")) && (document.querySelector(".ac-log") as HTMLElement);
    await waitFor(() => expect(log.textContent).toContain("切換編制：盤點 → 轉換"));
    expect(log.textContent).toContain("研究工程師1");
    expect(log.textContent).not.toContain("?");
    expect(log.querySelector(".ac-log-dot--coder")).not.toBeNull();
  });

  it("團隊範本：依專案簡介推薦——沒有簡介不能按；推薦後選好並顯示理由，可建立成新編制；關掉再打開還在", async () => {
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listProviders).mockResolvedValue([
      { id: "p-a", display_name: "Provider A", provider_type: "anthropic", base_url: null, oauth_client_id: null, model: "m",
        supports_json_mode: true, has_api_key: true, is_default: true, auth_method: null },
    ]);
    vi.mocked(getProjectBrief).mockResolvedValue(null);
    const { unmount } = view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    let dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    expect(await within(dlg).findByText(/先在頂列的「專案簡介」寫下要做什麼/)).toBeTruthy();
    expect(within(dlg).getByRole("button", { name: "推薦團隊" })).toBeDisabled();
    unmount();

    vi.mocked(getProjectBrief).mockResolvedValue("把 EGL 舊系統轉成網頁");
    vi.mocked(getReferences).mockResolvedValue([{ path: "/old/src", note: "舊系統原始碼" }]);
    vi.mocked(invokeAiComplete).mockResolvedValue({
      content: JSON.stringify({
        summary: "先釐清需求再移植",
        coders: [{ role: "analyst", reason: "需求還不清楚" }, { role: "migration", name: "EGL 移植工程師", count: 2, reason: "舊系統是 EGL" }],
        reviewer: { role: "combined", reason: "有個資" },
        orchestrator: { include: true, reason: "合併" },
        verifier: { include: true, reason: "要實際操作" },
      }),
    } as never);
    const second = view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    const btn = within(dlg).getByRole("button", { name: "推薦團隊" });
    await waitFor(() => expect(btn).not.toBeDisabled());
    fireEvent.click(btn);
    const recCard = await within(dlg).findByTestId("tpl-rec");
    expect(recCard.textContent).toContain("EGL 移植工程師 ×2");
    const [msgs, system] = vi.mocked(invokeAiComplete).mock.calls[0];
    expect(msgs[0].content).toContain("把 EGL 舊系統轉成網頁");
    expect(msgs[0].content).toContain("/old/src");
    expect(system).toContain("inventory_researcher");
    // 推薦完自動選好：說明區顯示摘要與理由。
    const detail = within(dlg).getByTestId("tpl-detail");
    expect(detail.textContent).toContain("先釐清需求再移植");
    expect(detail.textContent).toContain("EGL 移植工程師：舊系統是 EGL");
    const create = within(dlg).getByRole("button", { name: "建立成新編制「推薦團隊」" });
    await waitFor(() => expect(create).not.toBeDisabled());
    fireEvent.click(create);
    await waitFor(() => expect(createFormation).toHaveBeenCalled());
    const [, name, agents] = vi.mocked(createFormation).mock.calls[0];
    expect(name).toBe("推薦團隊");
    expect(agents.map((a) => a.role)).toEqual(
      expect.arrayContaining(["需求分析師", "EGL 移植工程師", "綜合審核者（一般＋資安）"]),
    );
    expect(agents.map((a) => a.kind)).toEqual(expect.arrayContaining(["orchestrator", "verifier"]));
    second.unmount();

    // 再打開：上次的推薦還在，不必重新問 AI。
    vi.mocked(invokeAiComplete).mockClear();
    view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    expect(await within(dlg).findByTestId("tpl-rec")).toBeTruthy();
    expect(within(dlg).getByRole("button", { name: "重新推薦" })).toBeTruthy();
    expect(invokeAiComplete).not.toHaveBeenCalled();
  });

  it("團隊範本：套用成新編制會記住程式庫、建立編制並切換過去", async () => {
    vi.mocked(projectRepo).mockResolvedValue({ path: "/repo/htbktw", source: "saved" });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    fireEvent.click(await screen.findByTestId("ac-templates-empty"));
    const dlg = await screen.findByRole("dialog", { name: "團隊範本" });
    chooseTemplate(dlg, "tpl-builtin-inventory");
    const btn = within(dlg).getByRole("button", { name: "建立成新編制「舊系統盤點」" });
    await waitFor(() => expect(btn).not.toBeDisabled());
    fireEvent.click(btn);
    await waitFor(() => expect(switchFormation).toHaveBeenCalledWith("p1", "f-new"));
    expect(setProjectRepo).toHaveBeenCalledWith("p1", "/repo/htbktw");
    const [, name, agents] = vi.mocked(createFormation).mock.calls[0];
    expect(name).toBe("舊系統盤點");
    expect(agents.map((a) => a.kind)).toContain("orchestrator");
    expect(agents.every((a) => a.dx >= 40 && a.dy >= 40)).toBe(true);
  });

  describe("回報問題（併入下方輸入列）", () => {
    // 寫規格的人排第一、也最閒：確認「最不忙」不會挑到他。
    const team = () => [
      agent({ id: "s1", name: "分析師", produces_spec: true, canvas_y: 480 }),
      agent({ id: "a1", name: "工程師1" }),
      agent({ id: "a2", name: "工程師2", canvas_y: 240 }),
      agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 400 }),
    ];
    const doneModule = () => card({ id: "M", title: "W3c 檔案儲存", status: "done", outcome: "success", agent_id: "a1" });

    it("頂列「⋯」選單裡不再有回報問題", async () => {
      vi.mocked(listAgents).mockResolvedValue(team());
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      await screen.findByTestId("agent-a1");
      openMore();
      expect(screen.queryByTestId("ac-bug")).toBeNull();
    });

    it("在完成的模組上按右鍵：輸入列帶入相關模組，直接當 bug、預設交給原本做的人", async () => {
      vi.mocked(listAgents).mockResolvedValue(team());
      vi.mocked(listTasks).mockResolvedValue([doneModule()]);
      view();
      fireEvent.contextMenu(await screen.findByTestId("chip-M"));
      expect(await screen.findByTestId("ac-cmd-related")).toHaveTextContent("相關模組：W3c 檔案儲存");
      const input = screen.getByTestId("ac-cmd-input");
      fireEvent.change(input, { target: { value: "存檔失敗" } });
      fireEvent.keyDown(input, { key: "Enter" });
      const plan = await screen.findByTestId("ac-cmd-plan");
      expect(screen.getByTestId("ac-cmd-kind-bug")).toHaveAttribute("aria-pressed", "true");
      expect((within(plan).getByRole("combobox", { name: "交給" }) as HTMLSelectElement).value).toBe("a1");
      fireEvent.click(screen.getByTestId("ac-cmd-confirm"));
      await waitFor(() => expect(assignAgent).toHaveBeenCalledWith("p1", "bug-1", "a1", false));
      const [, args] = vi.mocked(createTask).mock.calls[0];
      expect(args.label).toBe("問題回報");
      expect(args.body).toContain("相關模組：W3c 檔案儲存（已完成）");
    });

    it("確認前可以改交給別的工程師", async () => {
      vi.mocked(listAgents).mockResolvedValue(team());
      vi.mocked(listTasks).mockResolvedValue([doneModule()]);
      view();
      fireEvent.contextMenu(await screen.findByTestId("chip-M"));
      const input = await screen.findByTestId("ac-cmd-input");
      fireEvent.change(input, { target: { value: "存檔失敗" } });
      fireEvent.keyDown(input, { key: "Enter" });
      const plan = await screen.findByTestId("ac-cmd-plan");
      fireEvent.change(within(plan).getByRole("combobox", { name: "交給" }), { target: { value: "a2" } });
      fireEvent.click(screen.getByTestId("ac-cmd-confirm"));
      await waitFor(() => expect(assignAgent).toHaveBeenCalledWith("p1", "bug-1", "a2", false));
    });
  });

  it("專案資料夾複製到別台電腦：程式庫路徑不存在就出現橫幅，指定新位置、確認後換掉", async () => {
    const { open, confirm } = await import("@tauri-apps/plugin-dialog");
    vi.mocked(listAgents).mockResolvedValue([agent({ project_dir: "/Users/old/repo" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(checkRepo).mockImplementation(async (p) => (p === "/Users/old/repo" ? { status: "missing" } : { status: "ok", branch: "main" }));
    vi.mocked(relocateRepo).mockClear();
    view();
    const banner = await screen.findByTestId("ac-repo-moved");
    expect(banner).toHaveTextContent("/Users/old/repo");

    // 取消確認：什麼都不換
    vi.mocked(open).mockResolvedValueOnce("/Users/new/repo");
    vi.mocked(confirm).mockResolvedValueOnce(false);
    fireEvent.click(screen.getByTestId("ac-repo-moved-pick"));
    await waitFor(() => expect(confirm).toHaveBeenCalledWith(expect.stringContaining("/Users/new/repo"), expect.anything()));
    expect(relocateRepo).not.toHaveBeenCalled();

    vi.mocked(open).mockResolvedValueOnce("/Users/new/repo");
    fireEvent.click(screen.getByTestId("ac-repo-moved-pick"));
    await waitFor(() => expect(relocateRepo).toHaveBeenCalledWith("p1", "/Users/old/repo", "/Users/new/repo"));
  });

  it("程式庫都在這台電腦上就不出現橫幅", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await screen.findByTestId("agent-a1");
    expect(screen.queryByTestId("ac-repo-moved")).toBeNull();
  });

  it("活動記錄每一行有角色色點", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "R" })]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", status: "done", outcome: "success", agent_id: "a1", dispatched_at: 100, finished_at: 200 }),
      card({ id: "B", status: "done", outcome: "success", agent_id: "r1", card_kind: "review", dispatched_at: 300, finished_at: 400 }),
    ]);
    view();
    await screen.findByTestId("agent-r1");
    const log = document.querySelector(".ac-log") as HTMLElement;
    await waitFor(() => expect(log.querySelector(".ac-log-dot--reviewer")).not.toBeNull());
    expect(log.querySelector(".ac-log-dot--coder")).not.toBeNull();
  });

  it("自動排列：依流程由左到右寫回位置，工程師在最左、驗收者在最右", async () => {
    vi.mocked(updateAgent).mockClear();
    vi.mocked(listAgents).mockResolvedValue([
      agent({ id: "v1", kind: "verifier", name: "V", canvas_x: 0, canvas_y: 0 }),
      agent({ id: "a1", canvas_x: 900, canvas_y: 600 }),
      agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 50, canvas_y: 900 }),
    ]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    await screen.findByTestId("agent-v1");
    fireEvent.click(screen.getByRole("button", { name: /自動排列|Arrange/ }));
    await waitFor(() => expect(updateAgent).toHaveBeenCalledTimes(3));
    const x = (id: string) => vi.mocked(updateAgent).mock.calls.find(([, a]) => a.id === id)![1].canvas_x;
    expect(x("a1")).toBeLessThan(x("r1"));
    expect(x("r1")).toBeLessThan(x("v1"));
  });

  it("自動排列也會排定時器：寫回位置，疊在目標角色正上方（不壓在交件連線上、也不被蓋住）", async () => {
    vi.mocked(updateAgent).mockClear();
    vi.mocked(saveSchedule).mockClear();
    vi.mocked(listAgents).mockResolvedValue([
      agent({ id: "a1", canvas_x: 300, canvas_y: 200 }),
      agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 700, canvas_y: 200 }),
    ]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(listSchedules).mockResolvedValue([scheduleRow({ agent_id: "a1" })]);
    view();
    await screen.findByTestId("schedule-node");
    fireEvent.click(screen.getByRole("button", { name: /自動排列|Arrange/ }));
    await waitFor(() => expect(saveSchedule).toHaveBeenCalledTimes(1));
    const saved = vi.mocked(saveSchedule).mock.calls[0][2];
    const coder = vi.mocked(updateAgent).mock.calls.find(([, a]) => a.id === "a1")![1];
    expect(saved.canvas_x).toBe(coder.canvas_x);
    expect(saved.canvas_y!).toBeLessThan(coder.canvas_y);
    vi.mocked(listSchedules).mockResolvedValue([]);
  });

  it("工程師卡底部顯示「模組 x/y」，分支名放在提示裡；圖示依角色", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ branch: "aiterm-agent/a1" })]);
    vi.mocked(listTasks).mockResolvedValue([card({ id: "A", status: "running", agent_id: "a1" })]);
    view();
    const node = await screen.findByTestId("agent-a1");
    const progress = await within(node).findByText(/^(模組|Modules) 0\/1$/);
    expect(progress.getAttribute("title")).toBe("aiterm-agent/a1");
    expect(within(node).queryByText(/⑂/)).toBeNull();
    expect(node.querySelector('[data-kind-icon="coder"]')).not.toBeNull();
  });

  it("工程師套用內建角色時，標題圖示換成角色的線條圖示", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ role: "架構師" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const node = await screen.findByTestId("agent-a1");
    expect(node.querySelector('.ac-agent-ico [data-role-icon="landmark"]')).not.toBeNull();
    expect(node.querySelector('[data-kind-icon="coder"]')).toBeNull();
  });

  it("有分支且閒置時可以合併，衝突時顯示還原合併", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent({ branch: "aiterm-agent/a1" })]);
    vi.mocked(listTasks).mockResolvedValue([card({ id: "A", status: "done", outcome: "success", agent_id: "a1" })]);
    vi.mocked(mergeAgent).mockResolvedValueOnce({ status: "conflict", files: ["x.ts"] });
    view();
    const node = await screen.findByTestId("agent-a1");
    fireEvent.click(within(node).getByText(/合併分支|Merge branch/));
    await waitFor(() => expect(mergeAgent).toHaveBeenCalledWith("p1", "a1"));
    expect(await within(node).findByRole("button", { name: /還原合併|Abort merge/ })).toBeTruthy();
  });

  it("執行中的 Agent 有 coding 狀態與經過時間", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A 登入", status: "running", agent_id: "a1", dispatched_at: Math.floor(Date.now() / 1000) - 75 }),
    ]);
    view();
    const node = await screen.findByTestId("agent-a1");
    expect(node.className).toContain("ac-agent--coding");
    expect(within(node).getByText(/1:1[5-9]/)).toBeTruthy();
  });

  it("撞到用量上限的 Agent 顯示等待額度與換帳號會自動繼續", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A 登入", status: "running", agent_id: "a1", dispatched_at: 1, quota_wait_at: 2 }),
    ]);
    view();
    const node = await screen.findByTestId("agent-a1");
    expect(within(node).getByText(/額度用完|Usage limit reached/)).toBeTruthy();
    expect(within(node).getByText(/換帳號|switch accounts/)).toBeTruthy();
  });

  it("Reviewer 已在桌布上時，池裡的 Reviewer 停用；Orchestrator 仍可拖", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "Code Reviewer" })]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    // 池在資料載入前就渲染了——要等 Agent 出現，停用狀態才會反映出來。
    await screen.findByTestId("agent-r1");
    const pool = screen.getByTestId("pool-reviewer");
    expect(pool.getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByTestId("pool-orchestrator").getAttribute("aria-disabled")).toBe("false");
    drag(pool, document.querySelector('[data-drop="canvas"]') as Element);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("自動連線：Coder→Reviewer→Orchestrator，審查中的那條亮起來", async () => {
    vi.mocked(listAgents).mockResolvedValue([
      agent(),
      agent({ id: "r1", kind: "reviewer", name: "R" }),
      agent({ id: "o1", kind: "orchestrator", name: "O" }),
    ]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1" }),
      card({ id: "RA", title: "審查：A", status: "running", agent_id: "r1", card_kind: "review", module_id: "A", review_of: "A" }),
    ]);
    view();
    const edge = await screen.findByTestId("edge-a1-r1");
    expect(edge.getAttribute("data-active")).not.toBe("");
    expect(screen.getByTestId("edge-r1-o1").getAttribute("data-active")).toBe("");
    // 亮起來的線有小點拖著尾巴流動；沒亮的線沒有。
    expect(edge.querySelectorAll(".ac-comet").length).toBeGreaterThan(0);
    expect(edge.querySelectorAll(".ac-comet circle").length).toBeGreaterThan(1);
    expect(screen.getByTestId("edge-r1-o1").querySelector(".ac-comet")).toBeNull();
    expect(screen.getByTestId("agent-r1").className).toContain("ac-agent--reviewing");
    expect(within(screen.getByTestId("agent-r1")).getByText(/審查 A|Reviewing A/)).toBeTruthy();
  });

  it("審查不通過超過上限的模組，點 chip 會放行", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "r1", kind: "reviewer", name: "R" })]);
    const rv = (id: string, of: string) =>
      card({ id, status: "done", outcome: "success", agent_id: "r1", card_kind: "review", module_id: "A", review_of: of, verdict: "fail" });
    const fx = (id: string, of: string) =>
      card({ id, status: "done", outcome: "success", agent_id: "a1", card_kind: "fix", module_id: "A", review_of: of });
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1" }),
      rv("R1", "A"), fx("F1", "R1"), rv("R2", "F1"), fx("F2", "R2"), rv("R3", "F2"),
    ]);
    view();
    const chip = await screen.findByTestId("chip-A");
    expect(chip.getAttribute("data-state")).toBe("attention");
    fireEvent.click(chip);
    await waitFor(() => expect(overrideModule).toHaveBeenCalledWith("p1", "A"));
  });

  it("修正卡與審查卡不會出現在模組庫，也不會變成 Coder 上的獨立 chip", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1" }),
      card({ id: "F1", title: "修正：A", status: "queued", agent_id: "a1", card_kind: "fix", module_id: "A" }),
    ]);
    view();
    await screen.findByTestId("chip-A");
    expect(screen.queryByTestId("chip-F1")).toBeNull();
  });

  it("選規格撰寫師會勾起「產出規格」，建立時送出 produces_spec", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
    const dlg = await screen.findByRole("dialog");
    const box = within(dlg).getByRole("checkbox", { name: /產出規格|Produces specs/ }) as HTMLInputElement;
    expect(box.checked).toBe(false);
    fireEvent.click(within(dlg).getByRole("button", { name: /從預設角色帶入|Start from a preset/ }));
    fireEvent.click(within(dlg).getByRole("menuitem", { name: /規格撰寫師|Spec Writer/ }));
    expect(box.checked).toBe(true);
    await waitFor(() => expect((within(dlg).getByLabelText(/程式庫|Repository/) as HTMLInputElement).value).not.toBe(""));
    await placeOnCanvas(dlg);
    await waitFor(() => expect(createAgent).toHaveBeenCalledWith("p1", expect.objectContaining({ produces_spec: true })));
  });

  it.each([
    ["repo_merged", /已合回程式庫|Merged into the repo$/],
    ["repo_diverged", /尚未合回程式庫：程式庫的分支有整合分支沒有的 commit|Not merged into the repo yet: the repo branch/],
    ["repo_dirty", /尚未合回程式庫：程式庫有未提交的改動|Not merged into the repo yet: the repo has uncommitted/],
    [null, /已合併進整合分支|Merged into the integration branch/],
  ] as const)("合併卡結束後，協調者顯示有沒有合回程式庫（%s）", async (verdict, text) => {
    vi.mocked(listAgents).mockResolvedValue([agent(), agent({ id: "o1", kind: "orchestrator", name: "O", branch: "aiterm-agent/o1" })]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1" }),
      card({ id: "M", title: "合併 1 個工程師分支", status: "done", outcome: "success", agent_id: "o1", card_kind: "merge", finished_at: 9, verdict }),
    ]);
    view();
    const node = await screen.findByTestId("agent-o1");
    await waitFor(() => expect(within(node).getByText(text)).toBeTruthy());
  });

  it("協調者拆解中：規格模組顯示 🧭，Orchestrator 顯示拆解規格", async () => {
    vi.mocked(listAgents).mockResolvedValue([
      agent({ produces_spec: true, name: "規格撰寫師" }),
      agent({ id: "o1", kind: "orchestrator", name: "O" }),
    ]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "S", title: "A 規格", status: "done", outcome: "success", agent_id: "a1", is_spec: true }),
      card({ id: "P", title: "拆解規格：A 規格", status: "running", agent_id: "o1", card_kind: "plan", module_id: "S" }),
    ]);
    view();
    expect((await screen.findByTestId("chip-S")).getAttribute("data-state")).toBe("dispatching");
    expect(within(screen.getByTestId("agent-o1")).getByText(/拆解規格：A 規格|Splitting spec: A 規格/)).toBeTruthy();
    expect(within(screen.getByTestId("agent-o1")).getByText(/^拆解中$|^Splitting$/)).toBeTruthy();
    expect(within(screen.getByTestId("agent-a1")).getByLabelText(/產出規格|Produces specs/)).toBeTruthy();
  });

  it("選到不是 git repo 的資料夾：當場提示，一鍵初始化後才能放上桌布", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    // 空桌布上的需求框也會檢查同一個程式庫（排在對話框之前），先讓它拿一筆。
    vi.mocked(checkRepo).mockResolvedValueOnce({ status: "ok", branch: "main" }).mockResolvedValueOnce({ status: "not_repo" }).mockResolvedValue({ status: "ok", branch: "main" });
    view();
    drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
    const dlg = await screen.findByRole("dialog");
    const status = await within(dlg).findByTestId("repo-status");
    expect(status).toHaveTextContent(/不是 git repo|isn't a git repo/);
    const place = within(dlg).getByText(/放上桌布|Place on canvas/) as HTMLButtonElement;
    expect(place.disabled).toBe(true);

    fireEvent.click(within(status).getByRole("button", { name: /初始化為 git repo|Initialize as a git repo/ }));
    await waitFor(() => expect(initRepo).toHaveBeenCalledWith("/repo/htbktw", "p1"));
    await waitFor(() => expect(within(dlg).getByTestId("repo-status")).toHaveTextContent(/main/));
    expect(place.disabled).toBe(false);
  });

  describe("版面與總覽", () => {
    const orchestrated = (verdict: TaskWithAttachments["verdict"]) => {
      vi.mocked(listAgents).mockResolvedValue([
        agent({ branch: "aiterm-agent/a1" }),
        agent({ id: "r1", kind: "reviewer", name: "R" }),
        agent({ id: "o1", kind: "orchestrator", name: "O", branch: "aiterm-agent/bf7cb7ff-3c88-4149-b761-c4b4eadac581" }),
      ]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "A", status: "done", outcome: "success", agent_id: "a1", module_override: true }),
        card({ id: "M", title: "合併", status: "done", outcome: "success", agent_id: "o1", card_kind: "merge", finished_at: 9, project_dir: "/repo/htbktw", verdict }),
      ]);
    };

    it("全部完成並合回程式庫：頂列寫出來，按「打開資料夾」開程式庫", async () => {
      orchestrated("repo_merged");
      view();
      expect(await screen.findByTestId("ac-summary")).toHaveTextContent(/全部完成：1 個模組已合回程式庫|All done: 1 modules merged into the repo/);
      fireEvent.click(screen.getByRole("button", { name: /打開資料夾|Open folder/ }));
      await waitFor(() => expect(openRepo).toHaveBeenCalledWith("/repo/htbktw"));
    });

    it("沒合回程式庫：頂列寫原因，沒有打開資料夾", async () => {
      orchestrated("repo_dirty");
      view();
      expect(await screen.findByTestId("ac-summary")).toHaveTextContent(/未提交的改動|uncommitted changes/);
      expect(screen.queryByRole("button", { name: /打開資料夾|Open folder/ })).toBeNull();
    });

    it("已合回程式庫就不再顯示合併分支；有協調者時工程師卡也不放合併分支；分支名縮短；審核者沒有分支列", async () => {
      orchestrated("repo_merged");
      view();
      const orch = await screen.findByTestId("agent-o1");
      expect(within(orch).queryByText(/^合併分支$|^Merge branch$/)).toBeNull();
      expect(within(screen.getByTestId("agent-a1")).queryByText(/^合併分支$|^Merge branch$/)).toBeNull();
      const branch = within(orch).getByText(/aiterm-agent\/bf7cb7ff$/);
      expect(branch.getAttribute("title")).toBe("aiterm-agent/bf7cb7ff-3c88-4149-b761-c4b4eadac581");
      expect(within(screen.getByTestId("agent-r1")).queryByText(/⑂/)).toBeNull();
    });

    it("還沒合回程式庫：協調者保留合併分支", async () => {
      orchestrated("repo_diverged");
      view();
      expect(within(await screen.findByTestId("agent-o1")).getByText(/^合併分支$|^Merge branch$/)).toBeTruthy();
    });

    it("協調者沒有在派工時，派工虛線淡掉", async () => {
      vi.mocked(listAgents).mockResolvedValue([
        agent({ id: "w", produces_spec: true, name: "規格" }),
        agent(),
        agent({ id: "o1", kind: "orchestrator", name: "O" }),
      ]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      const edge = await screen.findByTestId("edge-w-a1");
      expect(edge.querySelector("path")?.getAttribute("class")).toContain("ac-edge-base--idle");
    });

    it("模組庫可以收合，記住設定；收合後仍可把模組拖回去", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([card({ id: "C", title: "C 訂單", status: "planning" })]);
      const first = view();
      await screen.findByTestId("module-C");
      fireEvent.click(screen.getByRole("button", { name: /收合模組庫|Collapse module library/ }));
      expect(screen.queryByTestId("module-C")).toBeNull();
      expect(document.querySelector('[data-drop="library"]')).toHaveTextContent(/· 1/);
      first.unmount();
      view();
      expect(await screen.findByRole("button", { name: /展開模組庫|Expand module library/ })).toBeTruthy();
    });

    it("活動記錄可以收合，收合後只留最新一筆", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "A 登入", status: "done", outcome: "success", agent_id: "a1", dispatched_at: 100, finished_at: 200 }),
      ]);
      view();
      const title = await screen.findByRole("button", { name: /活動記錄|Activity/ });
      await waitFor(() => expect(document.querySelectorAll(".ac-log-line")).toHaveLength(2));
      fireEvent.click(title);
      expect(document.querySelectorAll(".ac-log-line")).toHaveLength(0);
      expect(document.querySelector(".ac-log-latest")?.textContent).toMatch(/A 登入/);
    });

    it("縮放按鈕與全部顯示", async () => {
      vi.mocked(listAgents).mockResolvedValue([
        agent({ canvas_x: 0, canvas_y: 0 }),
        agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 1800, canvas_y: 1200 }),
      ]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      await screen.findByTestId("agent-r1");
      const pct = screen.getByTestId("ac-zoom-pct");
      expect(pct).toHaveTextContent("100%");
      fireEvent.click(screen.getByRole("button", { name: /縮小|Zoom out/ }));
      expect(pct).toHaveTextContent("83%");
      fireEvent.click(screen.getByRole("button", { name: /放大|Zoom in/ }));
      expect(pct).toHaveTextContent("100%");

      // jsdom 沒有版面：給桌布一個 1000×600 的可視範圍。
      const canvas = document.querySelector<HTMLElement>('[data-drop="canvas"]') as HTMLElement;
      Object.defineProperty(canvas, "clientWidth", { configurable: true, value: 1000 });
      Object.defineProperty(canvas, "clientHeight", { configurable: true, value: 600 });
      fireEvent.click(screen.getByRole("button", { name: /全部顯示|Fit all/ }));
      // 節點群 2048×1340（含估計的節點尺寸）塞進 936×536：高度決定 → 40%。
      expect(pct).toHaveTextContent("40%");
      expect(screen.getByTestId("ac-world").style.transform).toBe("scale(0.4)");
    });

    it("全部顯示也把資源區算進去（在最下面一排卡片的下方）", async () => {
      vi.mocked(getReferences).mockResolvedValue([{ path: "/Users/me/HTBTW_Source", note: "" }]);
      vi.mocked(listAgents).mockResolvedValue([
        agent({ canvas_x: 0, canvas_y: 0 }),
        agent({ id: "r1", kind: "reviewer", name: "R", canvas_x: 1800, canvas_y: 1200 }),
      ]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      // 資源區在資料載入前就有「＋ 參考資料夾」，要等到資料夾膠囊出現、位置才算好。
      await screen.findByTestId("resource-ref:/Users/me/HTBTW_Source");
      await waitFor(() => expect(document.querySelector<HTMLElement>("[data-resource-rail]")?.style.top).toBe("1384px"));
      const canvas = document.querySelector<HTMLElement>('[data-drop="canvas"]') as HTMLElement;
      Object.defineProperty(canvas, "clientWidth", { configurable: true, value: 1000 });
      Object.defineProperty(canvas, "clientHeight", { configurable: true, value: 600 });
      fireEvent.click(screen.getByRole("button", { name: /全部顯示|Fit all/ }));
      // 資源區在最低的卡片（1200＋估計高 120）下方 64，估計高 72 → 底端 1456；536 / 1456 → 37%。
      expect(screen.getByTestId("ac-zoom-pct")).toHaveTextContent("37%");
    });
  });

  describe("相依關係與派工", () => {
    const setup = () => {
      vi.mocked(listAgents).mockResolvedValue([
        agent({ id: "a1", name: "工程師3" }),
        agent({ id: "a2", name: "工程師2" }),
        agent({ id: "r1", kind: "reviewer", name: "R" }),
      ]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "Y", title: "Y 模組", status: "done", outcome: "success", agent_id: "a2", from_spec: "S" }),
        card({ id: "RY", title: "審查：Y 模組", status: "queued", agent_id: "r1", card_kind: "review", module_id: "Y", review_of: "Y" }),
        card({
          id: "X",
          title: "整合",
          status: "queued",
          agent_id: "a1",
          from_spec: "S",
          depends_on: '["Y"]',
          created_at: "2026-10-16 10:00:00",
          assigned_from: "a2",
          assigned_at: 1_900_000_000,
        }),
        card({
          id: "Z",
          title: "Z 模組",
          status: "running",
          agent_id: "a1",
          dispatched_at: 1_900_000_100,
          premerged: '["Y"]',
        }),
      ]);
    };

    it("還在等別位工程師前置的模組：chip 顯示 ⛓ 與在等誰", async () => {
      setup();
      view();
      const chip = await screen.findByTestId("chip-X");
      expect(chip.textContent).toMatch(/^⛓/);
      expect(chip.getAttribute("title")).toMatch(/等前置模組：Y 模組|Waiting for prerequisites: Y 模組/);
    });

    it("活動記錄寫出派工、重新分配、開工前合併", async () => {
      setup();
      view();
      await screen.findByTestId("chip-X");
      const log = document.querySelector(".ac-log-lines") as HTMLElement;
      expect(log).toHaveTextContent(/派工：整合 → 工程師2|Dispatched: 整合 → 工程師2/);
      expect(log).toHaveTextContent(/重新分配：整合 從 工程師2 移給 工程師3|Reassigned: 整合 from 工程師2 to 工程師3/);
      expect(log).toHaveTextContent(/開工前合併：把 Y 模組 合進 工程師3|Merged before starting: Y 模組 into 工程師3/);
    });

    it("派工虛線滑過有說明：派工由系統決定", async () => {
      vi.mocked(listAgents).mockResolvedValue([
        agent({ id: "w", produces_spec: true, name: "規格" }),
        agent(),
        agent({ id: "o1", kind: "orchestrator", name: "O" }),
      ]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      const edge = await screen.findByTestId("edge-w-a1");
      expect(edge.querySelector("title")?.textContent).toMatch(/由系統依忙碌程度與相依關係分派|assigns them by workload and dependencies/);
    });
  });

  describe("在等你", () => {
    it("停下來等回覆的 Agent：卡上寫在等你回覆，頂列計數", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "規格", status: "running", agent_id: "a1", dispatched_at: 1, reply_wait_at: 2, tab_id: "tab-a" }),
      ]);
      view();
      const node = await screen.findByTestId("agent-a1");
      expect(within(node).getByRole("status")).toHaveTextContent(/在等你回覆|Waiting for your reply/);
      expect(within(node).getByText(/前往分頁|Open tab/)).toBeTruthy();
      expect(screen.getByTestId("ac-summary")).toHaveTextContent(/1 個 Agent 在等你|1 agent\(s\) waiting for you/);
    });

    it("執行中的互動卡：說明要手動完成，按標記完成", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([
        card({ id: "A", title: "規格", status: "running", agent_id: "a1", dispatched_at: 1, interactive: true }),
      ]);
      view();
      const node = await screen.findByTestId("agent-a1");
      expect(within(node).getByText(/互動卡|Interactive card/)).toBeTruthy();
      fireEvent.click(within(node).getByRole("button", { name: /標記完成|Mark done/ }));
      await waitFor(() => expect(markTaskDone).toHaveBeenCalledWith("p1", "A"));
    });
  });

  describe("依角色指定模型", () => {
    it("建立 Agent 時可以填模型，送出 model", async () => {
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
      const dlg = await screen.findByRole("dialog");
      fireEvent.change(within(dlg).getByLabelText(/^模型$|^Model$/), { target: { value: " sonnet " } });
      await waitFor(() => expect((within(dlg).getByLabelText(/程式庫|Repository/) as HTMLInputElement).value).not.toBe(""));
      await placeOnCanvas(dlg);
      await waitFor(() => expect(createAgent).toHaveBeenCalledWith("p1", expect.objectContaining({ model: "sonnet" })));
    });

    it("卡上顯示模型；編輯時帶出原本的模型", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent({ model: "opus" })]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      const node = await screen.findByTestId("agent-a1");
      expect(within(node).getByText(/^opus$/)).toBeTruthy();
      fireEvent.click(within(node).getByRole("button", { name: /設定|Settings/ }));
      const dlg = await screen.findByRole("dialog");
      expect((within(dlg).getByLabelText(/^模型$|^Model$/) as HTMLInputElement).value).toBe("opus");
    });
  });

  describe("AI 工具（Claude Code／Codex）", () => {
    it("選 Codex 時模型必填，送出帶 cli: codex", async () => {
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
      const dlg = await screen.findByRole("dialog");
      await within(dlg).findByText(/^✓/);
      fireEvent.click(within(dlg).getByRole("radio", { name: "Codex" }));
      const submit = within(dlg).getByRole("button", { name: /放上桌布|Place on canvas/ });
      await waitFor(() => expect(submit).toBeDisabled());
      fireEvent.change(within(dlg).getByLabelText(/^模型$|^Model$/), { target: { value: "gpt-5.6-terra" } });
      await waitFor(() => expect(submit).not.toBeDisabled());
      fireEvent.click(submit);
      await waitFor(() =>
        expect(createAgent).toHaveBeenCalledWith("p1", expect.objectContaining({ cli: "codex", model: "gpt-5.6-terra" })),
      );
    });

    it("選 Codex 時列出 OpenAI 的模型、預選第一個並顯示登入狀態", async () => {
      vi.mocked(codexInfo).mockResolvedValueOnce({
        models: [
          { slug: "gpt-6-luna", name: "GPT-6-Luna" },
          { slug: "gpt-5.6-terra", name: "GPT-5.6-Terra" },
        ],
        login: "Logged in using ChatGPT",
        error: null,
      });
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
      const dlg = await screen.findByRole("dialog");
      await within(dlg).findByText(/^✓/);
      expect(codexInfo).not.toHaveBeenCalled();
      fireEvent.click(within(dlg).getByRole("radio", { name: "Codex" }));
      const model = within(dlg).getByLabelText(/^模型$|^Model$/) as HTMLInputElement;
      await waitFor(() => expect(model.value).toBe("gpt-6-luna"));
      expect(within(dlg).getByText(/Logged in using ChatGPT/)).toBeTruthy();
      const opts = Array.from(document.querySelectorAll("#ac-codex-models option")).map((o) => (o as HTMLOptionElement).value);
      expect(opts).toEqual(["gpt-6-luna", "gpt-5.6-terra"]);
      expect(model.getAttribute("list")).toBe("ac-codex-models");
    });

    it("讀不到 Codex 模型清單時顯示原因", async () => {
      vi.mocked(codexInfo).mockResolvedValueOnce({ models: [], login: null, error: "command not found: codex" });
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      drag(await screen.findByTestId("pool-coder"), document.querySelector('[data-drop="canvas"]') as Element);
      const dlg = await screen.findByRole("dialog");
      await within(dlg).findByText(/^✓/);
      fireEvent.click(within(dlg).getByRole("radio", { name: "Codex" }));
      expect(await within(dlg).findByText(/command not found: codex/)).toBeTruthy();
    });

    it("Codex 的卡片標出 Codex", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent({ cli: "codex", model: "qwen" })]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      const node = await screen.findByTestId("agent-a1");
      expect(within(node).getByText(/^Codex · qwen$/)).toBeTruthy();
    });
  });

  describe("待決策收件匣", () => {
    const question = (over: Partial<QuestionView> = {}): QuestionView => ({
      project_id: "p1", project_name: "HTBKTW", task_title: "規格", agent_name: "Coder Agent1",
      id: 5, task_id: "A", agent_id: "a1", question: "名稱用中文？", options: '["中文","英文"]',
      recommended: "英文", context: "README 標題", status: "open", created_at: 1, ...over,
    });

    it("頂列顯示待決策數量；按選項回答，答案送回提問的 Agent", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([card({ id: "A", title: "規格", status: "running", agent_id: "a1", dispatched_at: 1 })]);
      vi.mocked(listQuestions).mockResolvedValue([question()]);
      view();
      const button = await screen.findByTestId("ac-inbox-button");
      await waitFor(() => expect(button).toHaveTextContent(/待決策 1|Decisions 1/));
      fireEvent.click(button);
      const item = await screen.findByTestId("question-5");
      expect(item).toHaveTextContent("名稱用中文？");
      expect(item).toHaveTextContent("README 標題");
      expect(within(item).getByRole("button", { name: /★ 英文/ })).toBeTruthy();
      fireEvent.click(within(item).getByRole("button", { name: /^中文$/ }));
      await waitFor(() => expect(answerQuestion).toHaveBeenCalledWith("p1", 5, "中文"));
      await waitFor(() => expect(screen.queryByTestId("question-5")).toBeNull());
    });

    it("沒有待決策時頂列不顯示按鈕，但導覽的「待決策」那一步仍圈得到位置", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      vi.mocked(listQuestions).mockResolvedValue([]);
      view();
      await screen.findByTestId("agent-a1");
      expect(screen.queryByTestId("ac-inbox-button")).toBeNull();
      expect(document.querySelector('[data-guide="inbox"]')).not.toBeNull();
      expect(document.querySelector('[data-guide="help"]')).not.toBeNull();
      expect(document.querySelector('[data-guide="templates"]')).not.toBeNull();
    });

    it("也可以自己打字回答", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      vi.mocked(listQuestions).mockResolvedValue([question({ options: "[]", recommended: null })]);
      view();
      fireEvent.click(await screen.findByTestId("ac-inbox-button"));
      const item = await screen.findByTestId("question-5");
      fireEvent.change(within(item).getByRole("textbox"), { target: { value: " 用中文，副標寫英文 " } });
      fireEvent.click(within(item).getByRole("button", { name: /送出回答|Send answer/ }));
      await waitFor(() => expect(answerQuestion).toHaveBeenCalledWith("p1", 5, "用中文，副標寫英文"));
    });

    it("提問的 Agent 卡上顯示等決策，點一下打開那一題", async () => {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([card({ id: "A", title: "規格", status: "running", agent_id: "a1", dispatched_at: 1 })]);
      vi.mocked(listQuestions).mockResolvedValue([question()]);
      view();
      const node = await screen.findByTestId("agent-a1");
      const hint = await within(node).findByText(/等決策：名稱用中文？|Waiting for your decision: 名稱用中文？/);
      fireEvent.click(hint);
      expect((await screen.findByTestId("question-5")).className).toContain("ac-q--focus");
    });
  });
});

describe("教學輔助", () => {
  // 前面的測試設了待決策的問題（mockResolvedValue 不會被 clearAllMocks 清掉），
  // 有問題時「回答問題」的提示會排在最前面。
  beforeEach(() => vi.mocked(listQuestions).mockResolvedValue([]));
  const GUIDE = "aiterm.agentCanvas.guide";
  const setGuide = (over: Record<string, unknown>) =>
    localStorage.setItem(GUIDE, JSON.stringify({ tourSeen: true, checklistHidden: true, hintsOff: true, done: [], dismissedHints: [], ...over }));
  const stored = () => JSON.parse(localStorage.getItem(GUIDE) ?? "{}") as Record<string, unknown>;

  it("第一次打開自動跑導覽；略過後不再自動出現，可以從「⋯ → 說明」重看", async () => {
    localStorage.removeItem(GUIDE);
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    const first = view();
    let tour = await screen.findByTestId("ac-tour");
    expect(within(tour).getByText("加入角色")).toBeTruthy();
    expect(within(tour).getByText("1 / 8")).toBeTruthy();
    fireEvent.click(within(tour).getByRole("button", { name: "下一步" }));
    expect(within(tour).getByText("團隊編制與範本")).toBeTruthy();
    fireEvent.click(within(tour).getByRole("button", { name: "略過" }));
    expect(screen.queryByTestId("ac-tour")).toBeNull();
    expect(stored().tourSeen).toBe(true);
    first.unmount();

    view();
    await screen.findByTestId("ac-formation");
    expect(screen.queryByTestId("ac-tour")).toBeNull();
    openHelp();
    const help = await screen.findByRole("dialog", { name: "Agent 協作怎麼運作" });
    fireEvent.click(within(help).getByRole("button", { name: "重看導覽" }));
    tour = await screen.findByTestId("ac-tour");
    expect(screen.queryByRole("dialog", { name: "Agent 協作怎麼運作" })).toBeNull();
    // 最後一步是「完成」。
    for (let i = 0; i < 7; i++) fireEvent.click(within(tour).getByRole("button", { name: "下一步" }));
    fireEvent.click(within(tour).getByRole("button", { name: "完成" }));
    expect(screen.queryByTestId("ac-tour")).toBeNull();
  });

  it("上手清單依桌布狀態打勾；關掉後從「?」打開", async () => {
    setGuide({ checklistHidden: false });
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([card({ id: "m1", card_kind: "work", agent_id: "a1", status: "queued" })]);
    view();
    const list = await screen.findByTestId("ac-checklist");
    await waitFor(() => expect(list.querySelector('[data-step="assign"]')?.getAttribute("data-state")).toBe("done"));
    expect(list.querySelector('[data-step="coder"]')?.getAttribute("data-state")).toBe("done");
    expect(list.querySelector('[data-step="module"]')?.getAttribute("data-state")).toBe("done");
    expect(list.querySelector('[data-step="reviewer"]')?.getAttribute("data-state")).toBe("now");
    expect(within(list).getByText(/把「審核者」拖到桌布上/)).toBeTruthy();
    expect(within(list).getByText("3/8")).toBeTruthy();
    expect(stored().done).toEqual(["coder", "module", "assign"]);

    fireEvent.click(within(list).getByRole("button", { name: "關閉上手清單" }));
    expect(screen.queryByTestId("ac-checklist")).toBeNull();
    expect(stored().checklistHidden).toBe(true);
    openHelp();
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "打開上手清單" }));
    expect(await screen.findByTestId("ac-checklist")).toBeTruthy();
  });

  it("上手清單依序打勾：前面沒完成，後面在別的專案做過也先不勾", async () => {
    // 別的專案已經新增過模組、放過審核者，但這台電腦還沒放過工程師。
    setGuide({ checklistHidden: false, done: ["module", "reviewer"] });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const list = await screen.findByTestId("ac-checklist");
    const state = (s: string) => list.querySelector(`[data-step="${s}"]`)?.getAttribute("data-state");
    expect(state("coder")).toBe("now");
    expect(state("module")).toBe("todo");
    expect(state("reviewer")).toBe("todo");
    expect(within(list).getByText("0/8")).toBeTruthy();
    // 進度照樣記著沒被清掉，前面補上時會一起亮起來。
    expect(stored().done).toEqual(["module", "reviewer"]);
  });

  it("上手清單可以重新開始：清空進度，空桌布回到 0/8；「?」裡也有重新開始", async () => {
    setGuide({ checklistHidden: false, done: ["coder", "module", "assign", "reviewer", "orchestrator", "verifier", "merged", "verified"] });
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    view();
    const list = await screen.findByTestId("ac-checklist");
    expect(within(list).getByText("8/8")).toBeTruthy();
    fireEvent.click(within(list).getByRole("button", { name: "重新開始上手清單" }));
    expect(within(screen.getByTestId("ac-checklist")).getByText("0/8")).toBeTruthy();
    expect(stored().done).toEqual([]);

    // 關掉之後，從「?」重新開始：清單會重新打開。
    fireEvent.click(within(screen.getByTestId("ac-checklist")).getByRole("button", { name: "關閉上手清單" }));
    openHelp();
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "重新開始上手清單" }));
    expect(await screen.findByTestId("ac-checklist")).toBeTruthy();
    expect(stored().checklistHidden).toBe(false);
  });

  it("情境提示指向下一步；關掉的那一項不再出現", async () => {
    setGuide({ hintsOff: false });
    // jsdom 沒有版面，給目標一個在畫面裡的位置。
    const rect = vi
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockReturnValue({ left: 10, top: 10, right: 110, bottom: 60, width: 100, height: 50, x: 10, y: 10, toJSON: () => ({}) });
    try {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      const hint = await screen.findByTestId("ac-hint-add_module");
      expect(hint.textContent).toMatch(/在模組庫新增模組/);
      fireEvent.click(within(hint).getByRole("button", { name: "不再提示這一項" }));
      expect(screen.queryByTestId("ac-hint-add_module")).toBeNull();
      expect(stored().dismissedHints).toEqual(["add_module"]);
    } finally {
      rect.mockRestore();
    }
  });

  it("情境提示靠右邊緣時卡片被推回畫面內，箭頭仍要指著目標的中心", async () => {
    setGuide({ hintsOff: false });
    // 目標在視窗右緣（jsdom 視窗寬 1024）：右邊放不下，卡片會被夾回畫面內。
    const rect = vi
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockReturnValue({ left: 900, top: 10, right: 1000, bottom: 60, width: 100, height: 50, x: 900, y: 10, toJSON: () => ({}) });
    try {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      const hint = await screen.findByTestId("ac-hint-add_module");
      expect(hint.className).toContain("ac-hint--below");
      const cardLeft = parseFloat(hint.style.left);
      const arrow = hint.querySelector(".ac-hint-arrow") as HTMLElement;
      // 箭頭中心（左緣＋5）要落在目標中心 x=950。
      expect(cardLeft + parseFloat(arrow.style.left) + 5).toBe(950);
    } finally {
      rect.mockRestore();
    }
  });

  it("Agent 暫停時優先提示「需要你處理」；「×」只關這一次，不記進進度", async () => {
    setGuide({ hintsOff: false });
    const rect = vi
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockReturnValue({ left: 10, top: 10, right: 110, bottom: 60, width: 100, height: 50, x: 10, y: 10, toJSON: () => ({}) });
    try {
      vi.mocked(listAgents).mockResolvedValue([agent({ paused_task_id: "t1" })]);
      vi.mocked(listTasks).mockResolvedValue([card({ id: "t1", card_kind: "work", agent_id: "a1", status: "done", outcome: "failed" })]);
      const first = view();
      const hint = await screen.findByTestId("ac-hint-agent_paused");
      expect(hint.className).toContain("ac-hint--stuck");
      expect(hint.textContent).toMatch(/需要你處理/);
      expect(hint.textContent).toMatch(/重試、跳過或解除暫停/);
      fireEvent.click(within(hint).getByRole("button", { name: "先不提示" }));
      expect(screen.queryByTestId("ac-hint-agent_paused")).toBeNull();
      expect(stored().dismissedHints).toEqual([]);
      first.unmount();
      view();
      expect(await screen.findByTestId("ac-hint-agent_paused")).toBeTruthy();
    } finally {
      rect.mockRestore();
    }
  });

  it("「?」裡關掉情境提示就不再出現", async () => {
    setGuide({ hintsOff: false });
    const rect = vi
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockReturnValue({ left: 10, top: 10, right: 110, bottom: 60, width: 100, height: 50, x: 10, y: 10, toJSON: () => ({}) });
    try {
      vi.mocked(listAgents).mockResolvedValue([agent()]);
      vi.mocked(listTasks).mockResolvedValue([]);
      view();
      await screen.findByTestId("ac-hint-add_module");
      openHelp();
      const help = await screen.findByRole("dialog");
      fireEvent.click(within(help).getByLabelText("顯示情境提示"));
      fireEvent.click(within(help).getByRole("button", { name: "關閉" }));
      expect(screen.queryByTestId("ac-hint-add_module")).toBeNull();
      expect(stored().hintsOff).toBe(true);
    } finally {
      rect.mockRestore();
    }
  });
});

describe("交件摘要", () => {
  it("模組 chip 的提示顯示審核者寫的交件摘要", async () => {
    vi.mocked(listAgents).mockResolvedValue([agent()]);
    vi.mocked(listTasks).mockResolvedValue([
      card({ id: "m1", title: "計時器", card_kind: "work", agent_id: "a1", status: "done", outcome: "success", provides: "useTimer()，回傳剩餘秒數" }),
      card({ id: "m2", title: "統計頁", card_kind: "work", agent_id: "a1", status: "queued" }),
    ]);
    view();
    expect((await screen.findByTestId("chip-m1")).getAttribute("title")).toContain("\n提供：useTimer()，回傳剩餘秒數");
    expect(screen.getByTestId("chip-m2").getAttribute("title")).not.toContain("提供：");
  });
});

describe("專案簡介", () => {
  it("打開會載入現有內容，儲存送出去掉頭尾空白的內容，按鈕標上已寫", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(getProjectBrief).mockResolvedValue(null);
    view();
    const btn = await screen.findByTestId("ac-brief");
    expect(btn.textContent).not.toContain("✓");
    vi.mocked(getProjectBrief).mockResolvedValue("舊的簡介");
    fireEvent.click(btn);
    const dlg = await screen.findByRole("dialog", { name: "專案簡介" });
    const box = within(dlg).getByRole("textbox", { name: "專案簡介" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("舊的簡介"));
    fireEvent.change(box, { target: { value: "  番茄鐘 App，React＋Vite  " } });
    expect(within(dlg).getByText("22 字")).toBeTruthy();
    fireEvent.click(within(dlg).getByRole("button", { name: "儲存" }));
    await waitFor(() => expect(setProjectBrief).toHaveBeenCalledWith("p1", "番茄鐘 App，React＋Vite"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "專案簡介" })).toBeNull());
    expect(screen.getByTestId("ac-brief").textContent).toContain("✓");
  });

  it("清空就刪除；超過 2000 字會提醒", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(getProjectBrief).mockResolvedValue("有內容");
    view();
    await waitFor(() => expect(screen.getByTestId("ac-brief").textContent).toContain("✓"));
    fireEvent.click(screen.getByTestId("ac-brief"));
    const dlg = await screen.findByRole("dialog", { name: "專案簡介" });
    const box = within(dlg).getByRole("textbox", { name: "專案簡介" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("有內容"));
    fireEvent.change(box, { target: { value: "字".repeat(2001) } });
    expect(within(dlg).getByText(/超過 2000 字了/)).toBeTruthy();
    fireEvent.change(box, { target: { value: "   " } });
    expect(within(dlg).queryByText(/超過 2000 字了/)).toBeNull();
    fireEvent.click(within(dlg).getByRole("button", { name: "儲存" }));
    await waitFor(() => expect(setProjectBrief).toHaveBeenCalledWith("p1", null));
    await waitFor(() => expect(screen.getByTestId("ac-brief").textContent).not.toContain("✓"));
  });
});

describe("專案簡介的 AI 潤飾", () => {
  it("用選的模型把草稿改寫成簡介；可以還原；儲存的是改寫後的內容", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(getProjectBrief).mockResolvedValue(null);
    vi.mocked(listProviders).mockResolvedValue([
      { id: "p-a", display_name: "Provider A", provider_type: "anthropic", base_url: null, oauth_client_id: null, model: "m",
        supports_json_mode: true, has_api_key: true, is_default: true, auth_method: null },
    ]);
    vi.mocked(invokeAiComplete).mockResolvedValue({ content: "```\n目標：\n- 個人用番茄鐘\n技術選型：\n- React\n```" } as never);
    view();
    fireEvent.click(await screen.findByTestId("ac-brief"));
    const dlg = await screen.findByRole("dialog", { name: "專案簡介" });
    const box = within(dlg).getByRole("textbox", { name: "專案簡介" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box).not.toBeDisabled());
    const refine = within(dlg).getByTestId("brief-refine");
    expect(refine).toBeDisabled(); // 沒有草稿不能潤飾
    fireEvent.change(box, { target: { value: "我要做番茄鐘 用react" } });
    await waitFor(() => expect(refine).not.toBeDisabled());
    fireEvent.click(refine);
    await waitFor(() => expect(box.value).toBe("目標：\n- 個人用番茄鐘\n技術選型：\n- React"));
    const [messages, system, , provider] = vi.mocked(invokeAiComplete).mock.calls[0];
    expect(messages[0].content).toContain("我要做番茄鐘 用react");
    expect(system).toMatch(/專案簡介/);
    expect(provider).toBe("p-a");

    fireEvent.click(within(dlg).getByTestId("brief-refine-undo"));
    expect(box.value).toBe("我要做番茄鐘 用react");
    fireEvent.click(refine);
    await waitFor(() => expect(box.value).toContain("個人用番茄鐘"));
    fireEvent.click(within(dlg).getByRole("button", { name: "儲存" }));
    await waitFor(() => expect(setProjectBrief).toHaveBeenCalledWith("p1", "目標：\n- 個人用番茄鐘\n技術選型：\n- React"));
  });

  it("AI 回空的或出錯：內容不動，顯示錯誤", async () => {
    vi.mocked(listAgents).mockResolvedValue([]);
    vi.mocked(listTasks).mockResolvedValue([]);
    vi.mocked(getProjectBrief).mockResolvedValue("原本的");
    vi.mocked(invokeAiComplete).mockResolvedValueOnce({ content: "  " } as never).mockRejectedValueOnce("network down");
    view();
    fireEvent.click(await screen.findByTestId("ac-brief"));
    const dlg = await screen.findByRole("dialog", { name: "專案簡介" });
    const box = within(dlg).getByRole("textbox", { name: "專案簡介" }) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe("原本的"));
    fireEvent.click(within(dlg).getByTestId("brief-refine"));
    expect(await within(dlg).findByText("AI 沒有回覆任何內容，請再試一次")).toBeTruthy();
    expect(box.value).toBe("原本的");
    fireEvent.click(within(dlg).getByTestId("brief-refine"));
    expect(await within(dlg).findByText(/network down/)).toBeTruthy();
    expect(box.value).toBe("原本的");
    expect(within(dlg).queryByTestId("brief-refine-undo")).toBeNull();
  });

  describe("在協作頁新增／開啟專案", () => {
    const proj = (id: string, name: string) => ({
      id, name, description: "", path: `/${id}`, status: "ok" as const, counts: { planning: 0, queued: 0, running: 0, done: 0 }, error: null,
    });

    it("「＋」開新增專案對話框；建好後重讀清單並切到新專案", async () => {
      vi.mocked(listProjects).mockResolvedValueOnce([proj("p1", "HTBKTW")]);
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      localStorage.setItem("aiterm_last_project_parent", "/parent");
      view();
      await screen.findByTestId("ac-proj-new");

      // 建好之後清單多了新專案。
      vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW"), proj("p-new", "新專案")]);
      fireEvent.click(screen.getByTestId("ac-proj-new"));
      fireEvent.change(await screen.findByTestId("project-create-name"), { target: { value: "新專案" } });
      fireEvent.click(screen.getByTestId("project-create-submit"));

      await waitFor(() => expect(createProject).toHaveBeenCalledWith(expect.objectContaining({ name: "新專案", parentDir: "/parent" })));
      await waitFor(() => expect((screen.getByLabelText(/專案|Project/) as HTMLSelectElement).value).toBe("p-new"));
      expect(screen.queryByTestId("project-create-name")).toBeNull();
    });

    it("「開啟」選 .aitprj 檔後重讀清單並切到那個專案", async () => {
      vi.mocked(listProjects).mockResolvedValueOnce([proj("p1", "HTBKTW")]);
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      const { open } = await import("@tauri-apps/plugin-dialog");
      vi.mocked(open).mockResolvedValueOnce("/x/舊專案.aitprj");
      view();
      await screen.findByTestId("ac-proj-open");

      vi.mocked(listProjects).mockResolvedValue([proj("p1", "HTBKTW"), proj("p-open", "舊專案")]);
      fireEvent.click(screen.getByTestId("ac-proj-open"));

      await waitFor(() => expect(openProject).toHaveBeenCalledWith("/x/舊專案.aitprj"));
      await waitFor(() => expect((screen.getByLabelText(/專案|Project/) as HTMLSelectElement).value).toBe("p-open"));
    });

    it("一個專案都沒有時，空畫面直接就能新增或開啟（不用先繞去工作看板）", async () => {
      vi.mocked(listProjects).mockResolvedValueOnce([]);
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      localStorage.setItem("aiterm_last_project_parent", "/parent");
      view();
      await screen.findByTestId("ac-proj-open");

      vi.mocked(listProjects).mockResolvedValue([proj("p-new", "第一個專案")]);
      fireEvent.click(screen.getByTestId("ac-proj-new"));
      fireEvent.change(await screen.findByTestId("project-create-name"), { target: { value: "第一個專案" } });
      fireEvent.click(screen.getByTestId("project-create-submit"));

      await waitFor(() => expect((screen.getByLabelText(/專案|Project/) as HTMLSelectElement).value).toBe("p-new"));
    });

    it("取消選檔不做任何事", async () => {
      vi.mocked(listProjects).mockResolvedValueOnce([proj("p1", "HTBKTW")]);
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      const { open } = await import("@tauri-apps/plugin-dialog");
      vi.mocked(open).mockResolvedValueOnce(null);
      vi.mocked(openProject).mockClear();
      view();
      fireEvent.click(await screen.findByTestId("ac-proj-open"));
      await new Promise((r) => setTimeout(r, 30));
      expect(openProject).not.toHaveBeenCalled();
    });

    it("開啟失敗（例如已經開著）顯示後端的原因，不切換", async () => {
      vi.mocked(listProjects).mockResolvedValueOnce([proj("p1", "HTBKTW")]);
      vi.mocked(listAgents).mockResolvedValue([]);
      vi.mocked(listTasks).mockResolvedValue([]);
      const { open } = await import("@tauri-apps/plugin-dialog");
      vi.mocked(open).mockResolvedValueOnce("/x/dup.aitprj");
      vi.mocked(openProject).mockRejectedValueOnce("這個專案已經開著了");
      view();
      fireEvent.click(await screen.findByTestId("ac-proj-open"));
      expect(await screen.findByText(/這個專案已經開著了/)).toBeTruthy();
      expect((screen.getByLabelText(/專案|Project/) as HTMLSelectElement).value).toBe("p1");
    });
  });
});
