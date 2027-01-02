import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "../../contexts/LocaleContext";
import type { Defect, TestOverview, TestProject, TestRound } from "../../ipc/testing";

const env = vi.hoisted(() => ({ remote: { id: "s1", connected: true, online: true, addr: "a:1", name: "", role: "admin" as string | null, error: null }, changed: null as null | (() => void) }));
vi.mock("../../hooks/useIntakeRemote", () => ({ useIntakeRemote: () => env.remote }));
vi.mock("../../ipc/tasks", () => ({ approveMerge: vi.fn(() => Promise.resolve("已合併")), setOrchestration: vi.fn(() => Promise.resolve()), onTasksUpdated: (cb: () => void) => { env.changed = cb; return Promise.resolve(() => {}); } }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ save: vi.fn(), open: vi.fn() }));
vi.mock("../../ipc/testing", () => ({
  getTestOverview: vi.fn(), getTestProject: vi.fn(), saveTestSettings: vi.fn(), releaseRound: vi.fn(), startDefect: vi.fn(), dispatchDefect: vi.fn(), reportDefect: vi.fn(), resumeDefect: vi.fn(),
  saveTestWeb: vi.fn(), addTester: vi.fn(), testerAction: vi.fn(), createTesterLink: vi.fn(), saveTestTeam: vi.fn(), removeTestTeam: vi.fn(), downloadTestFile: vi.fn(), saveTriage: vi.fn(), importProblems: vi.fn(), defectNo: (d: { no: number; ext_id?: string }) => d.ext_id ?? `D-${String(d.no).padStart(3, "0")}`, SEVERITIES: ["critical", "high", "medium", "low"], DEFECT_KINDS: ["ui", "api", "db", "script", "other"], getTestShot: vi.fn(), getTestAi: vi.fn(),
  saveClickUp: vi.fn(), removeClickUp: vi.fn(), readClickUpList: vi.fn(), saveProjectClickUp: vi.fn(), previewClickUp: vi.fn(), sendClickUp: vi.fn(), previewClickUpReport: vi.fn(() => new Promise(() => {})), sendClickUpReport: vi.fn(), skipClickUp: vi.fn(), CLICKUP_MEANS: [], CLICKUP_STAGES: ["open", "fixing", "retest", "hold", "closed"],
  saveTestNotify: vi.fn(), saveProjectNotify: vi.fn(), setTesterPerson: vi.fn(), TEST_CHANNELS: ["teams", "line", "telegram", "email"], TEST_EVENTS: ["ready", "assigned", "done", "result", "handled", "due"],
}));

vi.mock("../../ipc/intake", () => ({ intakeServerProjectCreate: vi.fn(), intakeBoardClaim: vi.fn(() => Promise.resolve()), intakeServerProjectWorkDir: vi.fn(() => Promise.resolve("")), intakeServerProjectSetWorkDir: vi.fn(() => Promise.resolve(null)) }));
vi.mock("../TaskBoard/ProjectBoard", () => ({ RemoteMapBar: ({ serverProjectId }: { serverProjectId: string }) => <p>對應 {serverProjectId}</p> }));

import { intakeBoardClaim, intakeServerProjectCreate, intakeServerProjectSetWorkDir } from "../../ipc/intake";
import { approveMerge, setOrchestration } from "../../ipc/tasks";
import { open as pick, save } from "@tauri-apps/plugin-dialog";
import { createTesterLink, dispatchDefect, downloadTestFile, getTestAi, importProblems, getTestOverview, getTestProject, getTestShot, releaseRound, reportDefect, saveProjectNotify, saveTriage, saveTestNotify, saveTestTeam, saveTestWeb, setTesterPerson, sendClickUpReport } from "../../ipc/testing";
import { TestCenterView } from ".";

const round = (o: Partial<TestRound> = {}): TestRound => ({ id: "r1", no: 1, version: "r41", summary: "", status: "failed", deadline: 0, created_at: 1, ended_at: 2, reason: "", counts: { total: 3, pass: 2, fail: 1, blocked: 0, pending: 0, known: 0 }, ...o });
const defect = (o: Partial<Defect> = {}): Defect => ({
  id: "d1", no: 1, title: "負數存得進去", steps: "輸入 -100", expected: "不能存", actual: "存進去了", status: "open", resolution: null, reported_by: "小美", handler: null, reason: "", wait_for: "", next_check: "", target_version: "",
  proposal: null, fix: null, created_at: 1, due: false, files: [], submitted: true, ...o,
});
const overview = (o: Partial<TestOverview> = {}): TestOverview => ({
  projects: [{ id: "p1", name: "範例系統", team: "一組", latest: round(), to_fix: 1, due: 0 }], is_admin: true, web: { url: "https://t:8460", running: true, error: null },
  teams: [{ id: "g1", name: "一組", members: [{ id: "t1", role: "lead" }], projects: ["p1"] }],
  testers: [{ id: "t1", name: "組長", disabled_at: null, link_expires_at: null, login_at: null, login_ip: null, last_seen: null }, { id: "t2", name: "小美", disabled_at: null, link_expires_at: null, login_at: null, login_ip: null, last_seen: null }],
  web_config: { enabled: true, bind: "127.0.0.1", port: 8460, public_url: "https://t:8460", proxy: false, cert: "", key: "" }, pdf: true, shots_bytes: 0, ...o,
});
const project = (o: Partial<TestProject> = {}): TestProject => ({ id: "p1", name: "範例系統", settings: { days: 3, url: "", account_note: "", update_note: "" }, rounds: [round()], defects: [defect()], can_release: true, ...o });

const mount = async (v: TestOverview | null, p = project()) => {
  vi.mocked(getTestOverview).mockResolvedValue(v);
  vi.mocked(getTestProject).mockResolvedValue(p);
  render(<LocaleProvider><TestCenterView /></LocaleProvider>);
  await act(async () => {});
};
const openProject = async (p?: TestProject, v = overview()) => {
  await mount(v, p);
  fireEvent.click(screen.getByRole("button", { name: "範例系統" }));
  await screen.findByRole("heading", { name: "範例系統" });
};
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
const choose = (menu: string, name: string) => {
  click(menu);
  fireEvent.click(screen.getByRole("menuitem", { name: new RegExp(`^${name}`) }));
};
const manage = (name: string) => choose("管理", name);

beforeEach(() => {
  localStorage.setItem("aiterm_locale", "zh-TW");
  env.remote = { ...env.remote, connected: true };
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
});

describe("測試中心", () => {
  it("沒連 server、server 太舊、測試網頁沒開，各有說明", async () => {
    env.remote = { ...env.remote, connected: false };
    await mount(overview());
    expect(screen.getByText(/要連到公司的 server/)).toBeTruthy();
    cleanup();
    env.remote = { ...env.remote, connected: true };
    await mount(null);
    expect(screen.getByText(/版本較舊/)).toBeTruthy();
    cleanup();
    await mount(overview({ web: { url: "", running: false, error: null }, testers: overview().testers!.map((x) => ({ ...x, login_at: 1 })) }));
    expect(screen.getByText(/測試網頁還沒啟用/)).toBeTruthy();
  });

  it("一般成員看不到帳號與測試網頁設定", async () => {
    await mount(overview({ is_admin: false, teams: undefined, testers: undefined, web_config: undefined }));
    expect(screen.queryByRole("button", { name: "管理" })).toBeNull();
    expect(screen.getByText("1 個問題要修")).toBeTruthy();
  });

  it("回報修正：送出失敗時填的內容還在", async () => {
    await openProject();
    vi.mocked(reportDefect).mockRejectedValueOnce("請寫修正的版本").mockResolvedValueOnce(undefined);
    click("回報結果");
    const dialog = screen.getByRole("dialog");
    fireEvent.change(within(dialog).getByLabelText(/^原因/), { target: { value: "沒檢查負數" } });
    click("送出");
    expect(await within(dialog).findByText("請寫修正的版本")).toBeTruthy();
    expect((within(dialog).getByLabelText(/^原因/) as HTMLTextAreaElement).value).toBe("沒檢查負數");
    const version = within(dialog).getByLabelText(/修正的版本/);
    // macOS 會把 r42 改成 R42，版本就對不上。
    expect(version.getAttribute("autocapitalize")).toBe("off");
    expect(version.getAttribute("autocorrect")).toBe("off");
    fireEvent.change(version, { target: { value: "r42" } });
    click("送出");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(reportDefect).toHaveBeenLastCalledWith("d1", expect.objectContaining({ result: "fixed", reason: "沒檢查負數", version: "r42" }));
  });

  it("派給 AI：選 Agent 與補充說明；還在做不能再派；較舊的 server 沒有這個按鈕", async () => {
    await openProject();
    expect(screen.queryByRole("button", { name: "派給 AI 修正" })).toBeNull();
    cleanup();
    const ai = { server_runs: true, problem: null, agents: [{ id: "a1", name: "小明" }], work: {} };
    await openProject(project({ ai }));
    click("派給 AI 修正");
    const dialog = screen.getByRole("dialog");
    fireEvent.change(within(dialog).getByLabelText(/補充說明/), { target: { value: "只改後端" } });
    vi.mocked(getTestProject).mockResolvedValue(project({ defects: [defect({ status: "fixing" })], ai: { ...ai, work: { d1: { state: "working", who: "小明", note: "", draft: null, unmerged: false } } } }));
    click("派出去");
    expect(await screen.findByText("AI 修正中（小明）")).toBeTruthy();
    expect(dispatchDefect).toHaveBeenCalledWith("d1", "只改後端", "a1");
    expect(screen.queryByRole("button", { name: /派給 AI/ })).toBeNull();
    cleanup();
    await openProject(project({ ai: { ...ai, server_runs: false, agents: [] } }));
    click("派給 AI 修正");
    expect(screen.getByText(/請管理員到「Agent 協作」開啟/)).toBeTruthy();
    click("派出去");
    await waitFor(() => expect(dispatchDefect).toHaveBeenLastCalledWith("d1", "", null));
  });

  it("AI 做完只帶入草稿，版本是推算的；改過的內容不會被蓋掉", async () => {
    const draft = { result: "fixed" as const, reason: "少了檢查", version: "", impact: "折扣", tests: "負數測試", wait_for: "", next_check: "", target_version: "" };
    const ai = { server_runs: true, problem: null, agents: [], work: { d1: { state: "ready" as const, who: "小明", note: "", draft, unmerged: true } } };
    await openProject(project({ defects: [defect({ status: "fixing" })], ai }));
    expect(screen.getByText(/改動還沒合併/)).toBeTruthy();
    click("回報結果");
    const reason = () => within(screen.getByRole("dialog")).getByLabelText(/^原因/) as HTMLTextAreaElement;
    expect(reason().value).toBe("少了檢查");
    expect((screen.getByLabelText(/修正的版本/) as HTMLInputElement).value).toBe("r42");
    expect(reportDefect).not.toHaveBeenCalled();
    fireEvent.change(reason(), { target: { value: "我改寫的" } });
    click("關閉");
    click("回報結果");
    expect(reason().value).toBe("我改寫的");
  });

  it("AI 沒說修好就不預選「已修正」，要人選了才能送；AI 沒留說明會講明", async () => {
    vi.mocked(reportDefect).mockReset().mockResolvedValue(undefined);
    const draft = { result: "" as const, reason: "", version: "", impact: "", tests: "", wait_for: "", next_check: "", target_version: "" };
    await openProject(project({ defects: [defect({ status: "fixing" })], ai: { server_runs: true, problem: null, agents: [], work: { d1: { state: "ready", who: "小明", note: "", draft, unmerged: false } } } }));
    click("回報結果");
    expect(screen.getByText(/AI 沒有留下說明/)).toBeTruthy();
    const pick = () => within(screen.getByRole("dialog")).getByRole("combobox") as HTMLSelectElement;
    expect(pick().value).toBe("");
    click("送出");
    await waitFor(() => expect(screen.getByText("請先選處理結果")).toBeTruthy());
    expect(reportDefect).not.toHaveBeenCalled();
    fireEvent.change(pick(), { target: { value: "fixed" } });
    expect((screen.getByLabelText(/修正的版本/) as HTMLInputElement).value).toBe("r42");
    click("送出");
    await waitFor(() => expect(reportDefect).toHaveBeenCalledWith("d1", expect.objectContaining({ result: "fixed", version: "r42" })));
  });

  it("還沒合併：管理員直接在這裡核准，看得到會一起合併的工作；合併後才提示回報", async () => {
    const draft = { result: "fixed" as const, reason: "好了", version: "", impact: "", tests: "", wait_for: "", next_check: "", target_version: "" };
    const at = (w: object) => project({ defects: [defect({ status: "fixing" })], ai: { server_runs: true, problem: null, agents: [], work: { d1: { state: "ready", who: "小明", note: "", draft, unmerged: true, merged: false, merge: { card: "m1", also: ["另一項工作"] }, ...w } } } });
    await openProject(at({}));
    expect(screen.getByText(/測試人員測到的還是舊版/)).toBeTruthy();
    click("核准合併");
    const dialog = within(screen.getByRole("dialog"));
    expect(dialog.getByText("另一項工作")).toBeTruthy();
    expect(approveMerge).not.toHaveBeenCalled();
    vi.mocked(getTestProject).mockResolvedValue(at({ unmerged: false, merged: true, merge: null }));
    fireEvent.click(dialog.getByRole("button", { name: "核准合併" }));
    expect(await screen.findByText(/改動已合併/)).toBeTruthy();
    expect(approveMerge).toHaveBeenCalledWith("m1");
    expect(screen.queryByRole("button", { name: "核准合併" })).toBeNull();
    for (const [w, admin, text] of [[{}, false, /請管理員核准合併/], [{ merge: null }, true, /其他 AI 工作完成/]] as const) {
      cleanup();
      await openProject(at(w), overview({ is_admin: admin }));
      expect(screen.getByText(text)).toBeTruthy();
      expect(screen.queryByRole("button", { name: "核准合併" })).toBeNull();
    }
  });

  it("沒人領取時講清楚，並可直接在自己的電腦處理", async () => {
    const work = { state: "waiting" as const, who: null, note: "", draft: null, unmerged: false, card: "c1", unclaimed: true, check: null };
    await openProject(project({ defects: [defect({ status: "fixing" })], ai: { server_runs: false, problem: null, agents: [], work: { d1: work } } }));
    expect(screen.getByText(/還沒開始，等人領取/)).toBeTruthy();
    click("在我的電腦處理");
    expect(screen.getByText("對應 p1")).toBeTruthy();
    expect(intakeBoardClaim).not.toHaveBeenCalled();
    click("開始");
    await waitFor(() => expect(intakeBoardClaim).toHaveBeenCalledWith("c1"));
  });

  it("AI 有沒有自己測過分得出來：server 測的、AI 說的、沒測、沒過", async () => {
    const draft = { result: "fixed" as const, reason: "好了", version: "", impact: "", tests: "", wait_for: "", next_check: "", target_version: "" };
    for (const [state, check, text] of [
      ["ready", { state: "passed", by_server: true, note: "" }, /server 執行自動測試通過/],
      ["ready", { state: "passed", by_server: false, note: "照步驟做過" }, /AI 說自己測過/],
      ["ready", { state: "none", by_server: false, note: "要正式帳號" }, /沒有自己測過/],
      ["failed", { state: "failed", by_server: true, note: "" }, /沒有完成/],
    ] as const) {
      await openProject(project({ defects: [defect({ status: "fixing" })], ai: { server_runs: true, problem: null, agents: [], work: { d1: { state, who: null, note: "", draft, unmerged: false, check } } } }));
      expect(screen.getByText(text)).toBeTruthy();
      if (check.note) expect(screen.getByText(new RegExp(`自我測試：${check.note}`))).toBeTruthy();
      cleanup();
    }
  });

  it("派給 AI：列出還缺什麼，管理員可以從這裡補", async () => {
    const setup = { work_dir: "這個專案沒有設定工作資料夾", server_runs: false, coder: false, tests: false };
    const ai = { server_runs: false, problem: null, agents: [], setup, work: {} };
    await openProject(project({ ai }));
    click("派給 AI 修正");
    expect(screen.queryByRole("button", { name: "開啟" })).toBeNull();
    vi.mocked(getTestProject).mockResolvedValue(project({ ai: { ...ai, setup: { ...setup, work_dir: null } } }));
    click("前往設定");
    fireEvent.change(screen.getByLabelText(/完整路徑/), { target: { value: "/srv/app" } });
    click("儲存");
    await waitFor(() => expect(intakeServerProjectSetWorkDir).toHaveBeenCalledWith("p1", "/srv/app"));
    const on = await screen.findByRole("button", { name: "開啟" });
    vi.mocked(getTestProject).mockResolvedValue(project({ ai: { ...ai, server_runs: true, agents: [{ id: "a1", name: "小明" }], setup: { work_dir: null, server_runs: true, coder: true, tests: true } } }));
    fireEvent.click(on);
    await waitFor(() => expect((screen.getByLabelText(/誰來做/) as HTMLSelectElement).value).toBe("a1"));
    expect(setOrchestration).toHaveBeenCalledWith("remote:p1", true);
    expect(screen.queryByRole("group", { name: /要讓 server/ })).toBeNull();
    cleanup();
    await openProject(project({ ai }), overview({ is_admin: false }));
    click("派給 AI 修正");
    expect(screen.getByText(/請管理員協助設定/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "前往設定" })).toBeNull();
  });

  it("修正的版本先推算，改過後下一個問題沿用；不是已修正就不送版本", async () => {
    vi.mocked(reportDefect).mockReset().mockResolvedValue(undefined);
    await openProject(project({ defects: [defect(), defect({ id: "d2", no: 2 }), defect({ id: "d3", no: 3 })] }));
    const openFix = (no: number) => fireEvent.click(within(screen.getByTestId(`defect-${no}`)).getByRole("button", { name: "回報結果" }));
    const version = () => screen.getByLabelText(/修正的版本/) as HTMLInputElement;
    openFix(1);
    expect(version().value).toBe("r42");
    expect(screen.getByText(/依最近測試的 r41 推算/)).toBeTruthy();
    fireEvent.change(version(), { target: { value: "r45" } });
    expect(screen.queryByText(/依最近測試的 r41 推算/)).toBeNull();
    click("送出");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(reportDefect).toHaveBeenLastCalledWith("d1", expect.objectContaining({ version: "r45" }));
    openFix(2);
    expect(version().value).toBe("r45");
    expect(screen.getByText(/同一批修正的版本/)).toBeTruthy();
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "not_a_bug" } });
    click("送出");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(reportDefect).toHaveBeenLastCalledWith("d2", expect.objectContaining({ result: "not_a_bug", version: "" }));
  });

  it("專案頁與清單都說下一步；回報後說明接著等誰；較舊的 server 沒有這一條", async () => {
    const next = { code: "fix", mine: true, n: 1, more: 0, round: { id: "r1", no: 1, status: "failed" as const } };
    const scroll = vi.fn();
    HTMLElement.prototype.scrollIntoView = scroll;
    const v = overview();
    v.projects[0].next = next;
    await openProject(project({ next, retest: { round: null, defects: [], auto: false } }), v);
    expect(screen.getByTestId("next").textContent).toContain("下一步：1 個問題待修正");
    click("前往 D-001");
    await waitFor(() => expect(scroll).toHaveBeenCalled());
    vi.mocked(getTestProject).mockResolvedValue(project({ next: { ...next, code: "wait_retest", mine: false }, retest: { round: null, defects: [], auto: false }, defects: [defect({ status: "retest" })] }));
    click("回報結果");
    fireEvent.change(screen.getByLabelText(/^原因/), { target: { value: "沒檢查" } });
    click("送出");
    expect(await screen.findByText(/D-001 已回報。接著由測試負責人建立重測/)).toBeTruthy();
    expect(screen.getByTestId("next").textContent).toContain("目前不用動手：1 個問題已回報");
    expect(screen.getByTestId("defect-1").textContent).toContain("等測試負責人建立重測");
    expect(screen.queryByRole("button", { name: "前往 D-001" })).toBeNull();
    click("← 測試中心");
    expect(screen.getByTestId("next").textContent).toBe("下一步：派給 AI 修正，或自己修好後按「回報結果」。");
    cleanup();
    await openProject();
    expect(screen.queryByTestId("next")).toBeNull();
  });

  it("只剩已知問題時，審核人直接從下一步決定放行", async () => {
    await openProject(project({ rounds: [round({ status: "known_issues" })], defects: [], next: { code: "release", mine: true, n: 0, more: 0, round: { id: "r1", no: 1, status: "known_issues" } } }));
    click("決定是否放行");
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  it("問題多時先看標題與下一步，點開才有內容與按鈕；可以搜尋，前往會自動打開", async () => {
    HTMLElement.prototype.scrollIntoView = vi.fn();
    const many = Array.from({ length: 12 }, (_, n) => defect({ id: `d${n}`, no: n + 1, title: n === 7 ? "匯出沒反應" : `負數 ${n}`, status: n === 11 ? "closed" : n < 5 ? "retest" : "open" }));
    await openProject(project({ defects: many, next: { code: "fix", mine: true, n: 6, more: 0, round: null }, rounds: Array.from({ length: 13 }, (_, n) => round({ id: `r${n}`, no: 13 - n, status: "passed" })) }));
    const card = () => within(screen.getByTestId("defect-8"));
    expect(card().queryByText("輸入 -100")).toBeNull();
    expect(card().queryByRole("button", { name: "回報結果" })).toBeNull();
    expect(screen.getByTestId("defect-8").textContent).toContain("下一步：");
    fireEvent.click(card().getByRole("button", { name: /匯出沒反應/ }));
    expect(card().getByText("輸入 -100")).toBeTruthy();
    expect(card().getByRole("button", { name: "回報結果" })).toBeTruthy();
    fireEvent.change(screen.getByLabelText("搜尋編號、標題或內容"), { target: { value: "d-012" } });
    expect(screen.getByTestId("defect-12")).toBeTruthy();
    expect(screen.queryByTestId("defect-8")).toBeNull();
    click("前往 D-006");
    expect(within(screen.getByTestId("defect-6")).getByText("輸入 -100")).toBeTruthy();
    expect(screen.queryByTestId("round-3")).toBeNull();
    click("顯示更早的 3 輪");
    expect(screen.getByTestId("round-3")).toBeTruthy();
  });

  it("首頁分成要處理、等別人、已完成；數字不重複，沒有人測過的不算完成", async () => {
    const v = overview();
    const next = (code: string, mine: boolean, n = 1) => ({ code, mine, n, more: 0, round: null });
    const c = { total: 5, pass: 5, fail: 0, blocked: 0, pending: 0, known: 0 };
    const p = (id: string, o: Partial<TestOverview["projects"][number]>) => ({ ...v.projects[0], id, name: id, to_fix: 0, ...o });
    v.projects = [
      p("完成", { next: next("finished", false), latest: round({ status: "passed", counts: c }) }),
      p("放行", { next: next("finished", false), latest: round({ status: "released", counts: { ...c, pass: 2, fail: 1, ai: 2 } }) }),
      p("沒測過", { next: next("none", false), latest: null }),
      p("測試中", { next: next("wait_testers", false, 3), latest: round({ status: "testing", counts: { ...c, pass: 1, fail: 1, pending: 3 } }) }),
      p("要修", { next: next("fix", true, 2), to_fix: 2 }),
      p("要確認", { next: next("ai_ready", true, 1), to_fix: 3, ai_ready: 1 }),
    ];
    await mount({ ...v, projects: v.projects.filter((x) => x.name !== "要確認") });
    expect(screen.getByTestId("tc-summary").textContent).toBe("1 個專案要處理・2 個等別人・2 個已完成");
    const group = (name: string) => within(screen.getByRole("region", { name }));
    expect(group("要處理").getByText("2 個問題要修")).toBeTruthy();
    expect(group("要處理").getByTestId("next").textContent).not.toContain("2 個");
    expect(group("等別人").getByText("沒測過")).toBeTruthy();
    expect(group("等別人").getByRole("progressbar").getAttribute("aria-valuenow")).toBe("2");
    expect(group("等別人").getByText("已測 2/5、不通過 1")).toBeTruthy();
    expect(group("已完成").getByText("5/5 通過")).toBeTruthy();
    expect(screen.getByTestId("done-完成").textContent).toContain("✓");
    // 強制放行不是通過，不能打勾。
    expect(screen.getByTestId("done-放行").textContent).not.toContain("✓");
    expect(screen.getByTestId("done-放行").textContent).toContain("強制放行");
    expect(screen.getByTestId("done-放行").textContent).toContain("2/5 通過、不通過 1、採用 AI 結果 2");
    click("查看問題：要修");
    await waitFor(() => expect(getTestProject).toHaveBeenCalledWith("要修"));
    cleanup();
    await mount({ ...v, projects: v.projects.filter((x) => x.name === "要確認") });
    // AI 做完幾個已經寫在下一步，標籤只留要修的總數。
    expect(screen.queryByText(/等你確認/)).toBeNull();
    expect(screen.getByText("3 個問題要修")).toBeTruthy();
    expect(screen.getByRole("button", { name: "確認 AI 結果：要確認" })).toBeTruthy();
    cleanup();
    await mount({ ...v, projects: v.projects.filter((x) => x.name === "完成") });
    expect(screen.getByTestId("tc-summary").textContent).toBe("目前沒有要你處理的專案・1 個已完成");
  });

  it("管理選單每一項都有說明，Esc 關閉；「?」說明這一頁怎麼看", async () => {
    await mount(overview());
    expect(screen.queryByText(/啟用測試人員用的網頁/)).toBeNull();
    click("管理");
    expect(screen.getByRole("menuitem", { name: /測試網頁設定.*啟用測試人員用的網頁/ })).toBeTruthy();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    click("這一頁的說明");
    expect(screen.getByText(/輪到你動手/)).toBeTruthy();
    click("這一頁的說明");
    expect(screen.queryByText(/輪到你動手/)).toBeNull();
  });

  it("專案多時輪到我的排前面，不用做什麼的收起來；搜尋時全部都找", async () => {
    const v = overview();
    const next = (code: string, mine: boolean) => ({ code, mine, n: 1, more: 0, round: null });
    v.projects = ["finished", "finished", "wait_testers", "none", "fix", "finished"].map((code, n) => ({ ...v.projects[0], id: `p${n}`, name: `專案${n}`, next: next(code, code === "fix") }));
    await mount(v);
    const names = () => screen.getAllByRole("button", { name: /^專案\d$/ }).map((b) => b.textContent);
    expect(names()).toEqual(["專案4", "專案2", "專案3"]);
    click("已完成（3）");
    expect(names()).toHaveLength(6);
    click("已完成（3）");
    fireEvent.change(screen.getByLabelText("搜尋專案或測試組"), { target: { value: "專案3" } });
    expect(names()).toEqual(["專案3"]);
    fireEvent.change(screen.getByLabelText("搜尋專案或測試組"), { target: { value: "沒有" } });
    expect(screen.getByText("找不到符合的內容")).toBeTruthy();
  });

  it("按鈕說明平常收著，打開以後每一處都打開", async () => {
    localStorage.removeItem("aiterm_tc_help");
    await openProject();
    expect(screen.queryByText(/告訴大家你正在修這個問題/)).toBeNull();
    click("這一頁的說明");
    expect(screen.getByText(/告訴大家你正在修這個問題/)).toBeTruthy();
    expect(localStorage.getItem("aiterm_tc_help")).toBe("on");
    click("← 測試中心");
    expect(screen.getByText(/輪到你動手/)).toBeTruthy();
    click("管理");
    fireEvent.click(screen.getByRole("menuitem", { name: /^測試組與帳號/ }));
    expect(document.querySelector<HTMLDetailsElement>("details.tc-help")!.open).toBe(true);
    localStorage.removeItem("aiterm_tc_help");
  });

  it("專案頁最上面就是最近一輪的結果；歷次測試一輪一行，原因點開才看到；沒有問題時縮成一行", async () => {
    const counts = { total: 2, pass: 2, fail: 0, blocked: 0, pending: 0, known: 0 };
    await openProject(project({
      defects: [defect({ status: "closed" })], next: { code: "finished", mine: false, n: 0, more: 0, round: null },
      rounds: [round({ id: "r3", no: 3, version: "r43", status: "cancelled", reason: "版本送錯" }), round({ id: "r2", no: 2, version: "r42", status: "passed", counts }), round()],
    }));
    expect(screen.queryByRole("heading", { name: "測試中心" })).toBeNull();
    expect(screen.queryByRole("button", { name: "管理" })).toBeNull();
    // 取消的那一輪沒有結論，不能當成最近的結果。
    expect(screen.getByTestId("state").textContent).toContain("第 2 輪・r42 通過2/2 通過");
    expect(screen.getByTestId("round-2").textContent).toContain("✓");
    expect(screen.getByTestId("round-1").textContent).toContain("不通過 2/3 通過、不通過 1");
    expect(within(screen.getByTestId("round-3")).queryByRole("button", { name: /下載報告/ })).toBeNull();
    expect(screen.queryByText(/版本送錯/)).toBeNull();
    expect(screen.getByTestId("round-3").textContent).not.toMatch(/\d 通過/);
    click("第 3 輪・r43");
    expect(screen.getByText(/版本送錯/)).toBeTruthy();
    expect(screen.getByText("沒有待處理的問題。").parentElement!.textContent).toContain("已結案（1）");
  });

  it("匯入問題清單先預覽，同意了才寫入和結案；匯入的問題顯示對方的編號", async () => {
    const line = (id: string) => ({ id, title: "標題", status: "open" });
    const out = { edition: "UAT", version: "r36", report_at: "2027-01-01", added: [line("BUG-0001")], updated: [], reopened: [], kept: [], missing: [line("BUG-0002")], unregistered: 0, images: { found: 1, missing: 2, failed: [] } };
    vi.mocked(importProblems).mockResolvedValue(out);
    await openProject(project({ rounds: [], defects: [defect({ ext_id: "BUG-0002", auto_check: true })], triage: {}, imported: {} }));
    expect(screen.getByText(/^BUG-0002 /)).toBeTruthy();
    expect(screen.getByText("不列入人工測試，修好後由新的清單確認")).toBeTruthy();
    choose("問題清單", "匯入問題清單");
    vi.mocked(pick).mockResolvedValueOnce("/tmp/l.json").mockResolvedValueOnce("/tmp/shots");
    fireEvent.click(screen.getByRole("button", { name: "選擇檔案…" }));
    fireEvent.click(await screen.findByRole("button", { name: "選擇截圖資料夾…" }));
    await waitFor(() => expect(importProblems).toHaveBeenLastCalledWith("p1", "/tmp/l.json", "/tmp/shots", false, false));
    fireEvent.click(await screen.findByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: "匯入" }));
    await screen.findByText("匯入完成。");
    expect(importProblems).toHaveBeenLastCalledWith("p1", "/tmp/l.json", "/tmp/shots", true, true);
    expect(screen.queryByRole("button", { name: "匯入" })).toBeNull();
  });

  it("問題清單可以下載，分類與改法由工程師補；舊 server 沒有這些", async () => {
    const triage = { d1: { severity: "", kind: "", advice: { at: "", how: "", note: "" } } };
    await openProject(project({ rounds: [round({ status: "failed" })], triage }));
    vi.mocked(save).mockResolvedValue("/tmp/a.zip");
    choose("問題清單", "下載 ZIP 問題清單");
    await waitFor(() => expect(downloadTestFile).toHaveBeenCalledWith("projects/p1/problems?format=zip", "/tmp/a.zip"));
    fireEvent.click(screen.getByRole("button", { name: "分類與改法" }));
    fireEvent.change(screen.getByLabelText("嚴重度"), { target: { value: "high" } });
    fireEvent.change(screen.getByLabelText(/^程式位置/), { target: { value: "a.js:3" } });
    fireEvent.click(screen.getByRole("button", { name: "儲存" }));
    await waitFor(() => expect(saveTriage).toHaveBeenCalledWith("d1", { severity: "high", kind: "", advice: { at: "a.js:3", how: "", note: "" } }));
  });

  it("還沒送出的輪次、待重測的缺陷不能處理；截圖看得到", async () => {
    vi.mocked(getTestShot).mockResolvedValue("data:image/png;base64,AA==");
    await openProject(project({ defects: [defect({ submitted: false, files: [{ id: "f1", name: "a.png" }] }), defect({ id: "d2", no: 2, status: "retest" }), defect({ id: "d3", no: 3, status: "closed", resolution: "fixed" })] }));
    expect(screen.queryByRole("button", { name: "回報結果" })).toBeNull();
    expect(screen.getByText(/結果送出後才能處理/)).toBeTruthy();
    expect(await screen.findByAltText("a.png")).toBeTruthy();
    expect(screen.queryByTestId("defect-3")).toBeNull();
    click("已結案（1）");
    expect(screen.getByTestId("defect-3")).toBeTruthy();
  });

  it("匯入的輪次看得到 AI 測試內容與 AI 看漏的項目；手動的沒有", async () => {
    vi.mocked(getTestAi).mockResolvedValue({ system: "建置流程", external_ref: "b1", files: [{ id: "f1", name: "a.png" }], report: { confirmed_by: "", untested: [{ title: "寄信", reason: "沒有信箱" }], suites: [{ name: "單元", passed: 9, failed: 1, skipped: 0, failures: [{ name: "t1", message: "boom" }] }],
      checks: [{ id: "a", title: "開首頁", steps: "s", expected: "e", status: "pass", actual: "ok", reason: "", evidence: "", shots: ["a.png"] }, { id: "b", title: "負數", steps: "s2", expected: "e2", status: "fail", actual: "x", reason: "", evidence: "HTTP 500", shots: [] }] } });
    vi.mocked(getTestShot).mockResolvedValue("data:image/png;base64,AA==");
    await openProject(project({ rounds: [round({ source: "external", counts: { total: 4, pass: 2, fail: 1, blocked: 0, pending: 0, known: 0, ai: 1 } }), round({ id: "r0", no: 0 })], ai_missed: { items: [{ no: 1, version: "r41", title: "負數" }], total: 3 } }));
    expect(screen.getByTestId("round-1").textContent).toContain("採用 AI 結果 1");
    expect(screen.getByText(/人工測試卻不通過：1 項/)).toBeTruthy();
    expect(getTestAi).not.toHaveBeenCalled();
    expect(within(screen.getByTestId("round-0")).queryByRole("button", { name: /第 0 輪・/ })).toBeNull();
    click("第 1 輪・r41");
    expect(await screen.findByText("HTTP 500")).toBeTruthy();
    expect(screen.getByText("沒有經過需求方確認")).toBeTruthy();
    expect(screen.getByText(/boom/)).toBeTruthy();
    expect(getTestShot).not.toHaveBeenCalled();
  });

  it("列出 AI 還沒涵蓋的：修好的問題在前；還沒修好的與已涵蓋的不列；沒送過 AI 結果就不顯示", async () => {
    const item = (ref: string, more = {}) => ({ refs: [ref], title: ref + "標題", required: false, ai_missed: false, covered: false, ...more });
    const items = [item("T-001"), item("T-002", { covered: true }), item("D-001", { required: true, ai_missed: true }), item("D-002")];
    await openProject(project({ defects: [], coverage: { based_on: { no: 2, version: "r42" }, items } }));
    const box = screen.getByText(/AI 還沒涵蓋：2 項（共 4 項，依 r42/).closest("details")!;
    expect([...box.querySelectorAll("div")].map((d) => d.textContent!.slice(0, 5))).toEqual(["D-001", "T-001"]);
    expect(box.textContent).toContain("AI 曾經說通過");
    cleanup();
    await openProject(project({ coverage: { based_on: null, items } }));
    expect(screen.queryByText(/AI 還沒涵蓋/)).toBeNull();
  });

  it("下載報告存到選的位置；取消就不下載；失敗說明原因", async () => {
    await openProject();
    vi.mocked(save).mockResolvedValueOnce(null).mockResolvedValue("/tmp/a.pdf");
    choose("下載報告：第 1 輪", "PDF");
    await waitFor(() => expect(save).toHaveBeenCalled());
    await act(async () => {});
    expect(downloadTestFile).not.toHaveBeenCalled();
    vi.mocked(downloadTestFile).mockRejectedValue("server 沒有安裝 Chrome 或 Edge");
    choose("下載報告：第 1 輪", "PDF");
    expect(await screen.findByText(/沒有安裝 Chrome/)).toBeTruthy();
    expect(downloadTestFile).toHaveBeenCalledWith("rounds/r1/report?format=pdf&lang=zh", "/tmp/a.pdf");
  });

  it("報告送到 ClickUp：沒送過可以送、送過可以打開、失敗說原因並能重送", async () => {
    const cu = (reports?: object, o: object = {}) => project({ can_release: true, clickup: { on: true, global: true, list_name: "客服", problem: null, links: {}, config: null, reports }, ...o } as never);
    const items = (menu: string) => { click(menu); return screen.getAllByRole("menuitem").map((e) => e.textContent ?? ""); };
    const at = { url: "https://app.clickup.com/t/9", error: null, bad_files: [] };
    await openProject(cu({}));
    choose("報告：第 1 輪", "把報告送到 ClickUp");
    expect(screen.getByRole("dialog", { name: "把報告送到 ClickUp" })).toBeTruthy();
    cleanup();
    await openProject(cu({ r1: { ...at, state: "linked" } }));
    expect(items("報告：第 1 輪")[0]).toMatch(/^打開 ClickUp 上的報告/);
    expect(screen.queryByRole("menuitem", { name: /^(把報告|重送)/ })).toBeNull();
    cleanup();
    await openProject(cu({ r1: { ...at, state: "linked", bad_files: ["PDF（沒有瀏覽器）"] } }));
    expect(screen.getByText("ClickUp 上的報告少了：PDF（沒有瀏覽器）")).toBeTruthy();
    choose("報告：第 1 輪", "重送到 ClickUp");
    await waitFor(() => expect(sendClickUpReport).toHaveBeenCalledWith(expect.anything(), "r1"));
    cleanup();
    await openProject(cu({}, { can_release: false }));
    expect(screen.getByRole("button", { name: "下載報告：第 1 輪" })).toBeTruthy();
    cleanup();
    await openProject(cu(undefined));
    expect(screen.getByRole("button", { name: "下載報告：第 1 輪" })).toBeTruthy();
  });

  it("強制放行只在最新一輪沒通過、而且有權限時出現", async () => {
    await openProject(project({ rounds: [round({ id: "r2", no: 2, status: "known_issues" }), round()] }));
    expect(screen.getAllByRole("button", { name: "強制放行" })).toHaveLength(1);
    click("強制放行");
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain("D-001");
    fireEvent.change(within(dialog).getByLabelText("放行的理由"), { target: { value: "客戶急用" } });
    fireEvent.change(within(dialog).getByLabelText("已知影響"), { target: { value: "負數" } });
    vi.mocked(releaseRound).mockResolvedValue(undefined);
    fireEvent.click(within(dialog).getByRole("button", { name: "強制放行" }));
    await waitFor(() => expect(releaseRound).toHaveBeenCalledWith("r2", "客戶急用", "負數"));
    cleanup();
    await openProject(project({ can_release: false }));
    expect(screen.queryByRole("button", { name: "強制放行" })).toBeNull();
  });

  it("管理員產生登入連結、把人加進測試組", async () => {
    await mount(overview());
    vi.mocked(createTesterLink).mockResolvedValue({ url: "https://t:8460/#login=abc", expires_at: 9 });
    manage("測試組與帳號");
    fireEvent.click(within(screen.getByTestId("tester-小美")).getByRole("button", { name: "產生登入連結" }));
    expect((await screen.findByLabelText("小美 的登入連結") as HTMLInputElement).value).toContain("#login=abc");
    click("修改");
    fireEvent.change(screen.getByRole("combobox", { name: "小美" }), { target: { value: "tester" } });
    vi.mocked(saveTestTeam).mockResolvedValue({ id: "g1" });
    click("儲存");
    await waitFor(() => expect(saveTestTeam).toHaveBeenCalledWith({ id: "g1", name: "一組", members: [{ id: "t1", role: "lead" }, { id: "t2", role: "tester" }], projects: ["p1"] }));
  });

  it("沒連 server 時可以直接前往連線設定", async () => {
    env.remote = { ...env.remote, connected: false };
    const Where = () => <p>{JSON.stringify(useLocation().state)}</p>;
    render(<MemoryRouter><LocaleProvider><Routes><Route path="/" element={<TestCenterView />} /><Route path="/settings" element={<Where />} /></Routes></LocaleProvider></MemoryRouter>);
    await act(async () => {});
    fireEvent.click(screen.getByRole("button"));
    expect(screen.getByText(/sharedServer/)).toBeTruthy();
  });

  it("開始使用：只有輪到的那一步有按鈕，全部做完就不再顯示", async () => {
    const off = { web: { url: "", running: false, error: null }, projects: [], testers: [], teams: [] };
    const now = () => within(screen.getByRole("region", { name: "開始使用測試中心" })).getAllByRole("listitem").find((x) => x.getAttribute("aria-current") === "step")!;
    const base = overview();
    const [lead] = base.testers!;
    const p = { ...base.projects[0], latest: null, to_fix: 0 };
    const web = base.web;
    for (const [o, step, button] of [
      [off, "開啟測試網頁", "前往設定"],
      [{ ...off, web }, "新增專案", "新增專案"],
      [{ ...off, web, projects: [p] }, "新增測試帳號", "新增帳號"],
      [{ ...off, web, projects: [p], testers: [lead] }, "建立測試組", "前往設定"],
      // 負責人停用了，就沒有人能建立測試。
      [{ web, projects: [p], testers: [{ ...lead, disabled_at: 1 }, base.testers![1]] }, "建立測試組", "前往設定"],
      [{ web, projects: [p], testers: [lead] }, "把登入連結傳給本人", "產生登入連結"],
      [{ web, projects: [p], testers: [lead, { ...base.testers![1], login_at: 1 }] }, "把登入連結傳給本人", "產生登入連結"],
      [{ web, projects: [p], testers: [{ ...lead, login_at: 1 }] }, "測試負責人建立第一輪", null],
    ] as [Partial<TestOverview>, string, string | null][]) {
      await mount(overview(o));
      expect(now().textContent).toContain(step);
      expect(within(now()).queryByRole("button")?.textContent ?? null).toBe(button);
      expect(screen.queryByText(/測試網頁還沒啟用/)).toBeNull();
      cleanup();
    }
    await mount(overview({ testers: [{ ...lead, login_at: 1 }] }));
    expect(screen.queryByRole("region", { name: "開始使用測試中心" })).toBeNull();
    cleanup();
    await mount(overview({ ...off, is_admin: false }));
    expect(screen.queryByRole("region", { name: "開始使用測試中心" })).toBeNull();
    cleanup();
    await mount(overview({ ...off, web, projects: [p], testers: [lead] }));
    click("前往設定");
    expect(within(screen.getByRole("dialog")).getByText("測試組名稱")).toBeTruthy();
  });

  it("開始使用：在原地新增專案；打開測試網頁設定時已經勾好啟用", async () => {
    const off = { projects: [], testers: [], teams: [] };
    await mount(overview({ ...off, web: { url: "", running: false, error: null }, web_config: { ...overview().web_config!, enabled: false } }));
    click("前往設定");
    expect((screen.getByLabelText("啟用測試網頁") as HTMLInputElement).checked).toBe(true);
    cleanup();
    await mount(overview(off));
    vi.mocked(intakeServerProjectCreate).mockResolvedValue({ id: "n", name: "訂單系統", work_dir: "" });
    click("新增專案");
    const box = within(screen.getByRole("dialog"));
    fireEvent.change(box.getByLabelText(/專案名稱/), { target: { value: " 訂單系統 " } });
    fireEvent.click(box.getByRole("button", { name: "建立" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(intakeServerProjectCreate).toHaveBeenCalledWith("訂單系統", "");
  });

  it("設定完以後，從「管理」也能新增專案；測試組說明專案從哪裡來", async () => {
    await mount(overview());
    manage("新增專案");
    expect(within(screen.getByRole("dialog")).getByTestId("project-create-workdir")).toBeTruthy();
    cleanup();
    await mount(overview({ teams: [] }));
    manage("測試組與帳號");
    click("新增測試組");
    expect(screen.getByText(/列出共用 server 上的所有專案/)).toBeTruthy();
  });

  it("測試組還缺負責人或專案時說清楚；從清單進來的，存完就回到清單", async () => {
    const [lead] = overview().testers!;
    const g = { id: "g1", name: "一組", members: [], projects: [] };
    const o = { projects: [{ ...overview().projects[0], latest: null }], testers: [lead], teams: [g] };
    await mount(overview(o));
    expect(screen.getByText("「一組」還沒有可用的測試負責人，也還沒選負責的專案。")).toBeTruthy();
    manage("測試組與帳號");
    expect(screen.getByText("還沒有可用的測試負責人，也還沒選負責的專案。")).toBeTruthy();
    cleanup();
    await mount(overview({ ...o, teams: [{ ...g, projects: ["p1"] }] }));
    expect(screen.getByText("「一組」還沒有可用的測試負責人。")).toBeTruthy();
    vi.mocked(saveTestTeam).mockResolvedValue({ id: "g1" });
    click("前往設定");
    click("儲存");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("現在該按的按鈕才突顯", async () => {
    const ai = { server_runs: true, problem: null, agents: [], work: {} };
    const work = (o: object) => ({ ...ai, work: { d1: { state: "ready" as const, who: "小明", note: "", draft: null, unmerged: false, ...o } } });
    for (const [o, main] of [
      [{ ai }, ["派給 AI 修正"]], [{}, ["回報結果"]], [{ ai, defects: [defect({ status: "fixing" })] }, ["回報結果"]],
      [{ ai: work({}) }, ["回報結果"]], [{ ai: work({ state: "working" }) }, []], [{ ai: work({ state: "failed" }) }, ["再派給 AI 一次"]], [{ ai: work({ unmerged: true }) }, []],
    ] as [Partial<TestProject>, string[]][]) {
      await openProject(project(o));
      const card = screen.getByTestId("defect-1");
      expect([...card.querySelectorAll(".aiterm-btn--primary")].map((x) => x.textContent)).toEqual(main);
      cleanup();
    }
  });

  it("測試網頁設定：技術欄位收在進階，和網址對不起來時自己打開並說明", async () => {
    await mount(overview({ web_config: { ...overview().web_config!, public_url: "http://127.0.0.1:8460" } }));
    manage("測試網頁設定");
    expect(screen.queryByLabelText(/要聽的位址/)).toBeNull();
    const url = screen.getByLabelText(/對外網址/);
    fireEvent.change(url, { target: { value: "https://192.0.2.5:8460" } });
    expect(screen.getByText(/別台電腦會連不到/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText(/要聽的位址/), { target: { value: "192.0.2.5" } });
    expect(screen.queryByText(/別台電腦會連不到/)).toBeNull();
    fireEvent.change(url, { target: { value: "https://192.0.2.5" } });
    expect(screen.getByText(/網址的埠和下面/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText(/反向代理/));
    expect(screen.queryByText(/網址的埠和下面/)).toBeNull();
    click(/進階設定/);
    expect(screen.getByLabelText(/要聽的位址/)).toBeTruthy();
  });

  it("測試網頁開不起來時，設定視窗留著並說明原因", async () => {
    await mount(overview());
    vi.mocked(saveTestWeb).mockResolvedValue({ error: "埠 8460 無法使用" });
    manage("測試網頁設定");
    click("儲存");
    expect(await screen.findByText("埠 8460 無法使用")).toBeTruthy();
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  const notify = (): NonNullable<TestOverview["notify"]> => ({
    config: { enabled: true, channels: ["teams"], line_monthly_cap: 200 }, people: [{ id: "h1", name: "王工程師", reachable: true }, { id: "h2", name: "小美", reachable: false }], groups: [{ alias: "qa", label: "測試頻道", channel: "line" }],
    recent: [{ at: 1, project: "p1", event: "ready", to: "小美", text: "範例系統 r1：可以開始測試\n期限", status: "failed", error: "還沒有設定通知帳號", channel: null }],
  });

  it("通知設定：開放 LINE 才問每月上限；沒送到的看得到原因", async () => {
    await mount(overview({ notify: notify() }));
    manage("通知設定");
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain("沒送到");
    expect(dialog.textContent).toContain("還沒有設定通知帳號");
    expect(within(dialog).queryByLabelText(/LINE 每月/)).toBeNull();
    fireEvent.click(within(dialog).getByRole("checkbox", { name: /^LINE/ }));
    fireEvent.change(within(dialog).getByLabelText(/LINE 每月/), { target: { value: "50" } });
    click("儲存");
    await waitFor(() => expect(saveTestNotify).toHaveBeenCalledWith({ enabled: true, channels: ["teams", "line"], line_monthly_cap: 50 }));
  });

  it("沒有任何管道可以綁定時提醒管理員；較舊的 server 不提醒", async () => {
    for (const [ready, warns] of [[false, true], [true, false], [undefined, false]] as const) {
      await mount(overview({ notify: { ...notify(), ready } }));
      manage("通知設定");
      expect(screen.getByRole("dialog").textContent!.includes("沒辦法綁定通知")).toBe(warns);
      cleanup();
    }
  });

  it("專案通知：選群組、工程師、關掉某一種；已刪除的群組不會存回去", async () => {
    await openProject(project({ notify: { groups: ["gone"], engineers: [], off: [] } }), overview({ notify: notify() }));
    choose("專案設定", "專案通知");
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain("這個管道沒有開放");
    fireEvent.click(within(dialog).getByRole("checkbox", { name: /測試頻道/ }));
    fireEvent.click(within(dialog).getByRole("checkbox", { name: /王工程師/ }));
    fireEvent.click(within(dialog).getByRole("checkbox", { name: /有人測完了/ }));
    click("儲存");
    await waitFor(() => expect(saveProjectNotify).toHaveBeenCalledWith("p1", { groups: ["qa"], engineers: ["h1"], off: ["done"] }));
  });

  it("測試帳號對應通知對象；舊 server 沒有通知就不顯示", async () => {
    await mount(overview({ notify: notify() }));
    manage("測試組與帳號");
    expect(screen.getByTestId("tester-小美").textContent).toContain("收不到通知");
    fireEvent.change(screen.getByRole("combobox", { name: "小美 的通知對象" }), { target: { value: "h2" } });
    await waitFor(() => expect(setTesterPerson).toHaveBeenCalledWith("t2", "h2"));
    cleanup();
    await openProject();
    click("專案設定");
    expect(screen.queryByRole("menuitem", { name: /^專案通知/ })).toBeNull();
    click("← 測試中心");
    click("管理");
    expect(screen.queryByRole("menuitem", { name: /^通知設定/ })).toBeNull();
  });
});
