import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";

const env = vi.hoisted(() => ({ remote: { connected: true, role: "admin" as string | null, addr: "s" } }));
vi.mock("../../hooks/useIntakeRemote", () => ({ useIntakeRemote: () => env.remote }));
vi.mock("../../ipc/projects", () => ({ listProjects: vi.fn(), openProject: vi.fn(), renameProject: vi.fn(), removeProject: vi.fn(), createProject: vi.fn(), exportProject: vi.fn() }));
vi.mock("../../ipc/intake", () => ({ intakeProjects: vi.fn(), intakeServerProjectCreate: vi.fn(), intakeServerProjectDelete: vi.fn(), intakeServerProjectRename: vi.fn(), intakeServerProjectWorkDir: vi.fn(), intakeServerProjectSetWorkDir: vi.fn() }));
vi.mock("../../ipc/agents", () => ({ listAgents: vi.fn(), setProjectRepo: vi.fn() }));
vi.mock("../../ipc/orders", () => ({ getOrderReview: vi.fn() }));
vi.mock("../../ipc/testing", () => ({ getTestOverview: vi.fn() }));
vi.mock("../../ipc/tasks", () => ({ onTasksUpdated: () => Promise.resolve(() => {}) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), confirm: vi.fn(), message: vi.fn() }));

import { confirm, open } from "@tauri-apps/plugin-dialog";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { listAgents, setProjectRepo } from "../../ipc/agents";
import { intakeProjects, intakeServerProjectDelete, intakeServerProjectRename, intakeServerProjectSetWorkDir, intakeServerProjectWorkDir } from "../../ipc/intake";
import { getOrderReview } from "../../ipc/orders";
import { exportProject, listProjects, removeProject, renameProject, type ProjectInfo } from "../../ipc/projects";
import { getTestOverview } from "../../ipc/testing";
import { OPEN_PROJECT_EVENT } from "../../lib/openProject";
import { ProjectsPage } from "./ProjectsPage";

const info = (o: Partial<ProjectInfo>): ProjectInfo => ({ id: "l1", name: "番茄鐘", description: "練習", path: "/w/clock", status: "ok", counts: { planning: 0, queued: 0, running: 0, done: 3 }, error: null, code_dir: "/code/clock", ...o });
const SHARED = info({ id: "remote:s1", name: "🌐 訂單系統", description: "", path: "", counts: { planning: 1, queued: 1, running: 0, done: 0 } });

beforeEach(() => {
  vi.clearAllMocks();
  env.remote = { connected: true, role: "admin", addr: "s" };
  vi.mocked(listProjects).mockResolvedValue([info({}), SHARED]);
  vi.mocked(intakeProjects).mockResolvedValue({ projects: [{ id: "s1", name: "訂單系統", repo_dir: null, open_count: 2, total: 5, enabled: true }], unassigned: 0, legacy_settings: false });
  vi.mocked(intakeServerProjectWorkDir).mockResolvedValue("");
  vi.mocked(intakeServerProjectSetWorkDir).mockResolvedValue(null);
  vi.mocked(listAgents).mockImplementation(async (id) => (id === "remote:s1" ? [{}, {}] : []) as never);
  vi.mocked(getOrderReview).mockResolvedValue({ projects: [{ id: "remote:s1", name: "訂單系統" }], orders: [], questions: [], drops: [] });
  vi.mocked(getTestOverview).mockResolvedValue({ projects: [{ id: "s1", name: "訂單系統", team: null, latest: null, to_fix: 3, due: 0 }], is_admin: true, web: { url: "", running: true, error: null } });
});

const mount = async () => {
  render(<MemoryRouter><LocaleProvider><ProjectsPage /></LocaleProvider></MemoryRouter>);
  return within(await screen.findByTestId("prj-l1"));
};
const shared = () => within(screen.getByTestId("prj-remote:s1"));
const feature = (r: ReturnType<typeof within>, name: string) => r.getByTitle(`打開這個專案的${name}`).textContent;

describe("設定：專案", () => {
  it("共用與本機分開列，寫出每個功能的狀態與還缺什麼", async () => {
    const local = await mount();
    const s = shared();
    expect(s.getByText("訂單系統")).toBeTruthy();
    expect(feature(s, "工作看板")).toContain("2 張未完成");
    expect(feature(s, "Agent 協作")).toContain("2 位 Agent");
    expect(feature(s, "工單")).toContain("使用中");
    expect(feature(s, "服務台")).toContain("2 題待處理");
    expect(feature(s, "測試中心")).toContain("還沒安排測試組");
    expect(s.getByText(/還沒設定工作資料夾/)).toBeTruthy();
    expect(s.getByText(/有測試內容，但還沒安排測試組/)).toBeTruthy();
    // 本機專案用不到 server 的功能，不列出來。
    expect(local.queryByTitle(/測試中心|服務台|工單/)).toBeNull();
    expect(local.getByText(/\/code\/clock/)).toBeTruthy();
    expect(local.queryByText(/還沒選程式碼資料夾/)).toBeNull();
  });

  it("server 較舊或讀不到時，那一項不顯示，其他照常", async () => {
    vi.mocked(getTestOverview).mockRejectedValue("404");
    vi.mocked(getOrderReview).mockResolvedValue(null);
    vi.mocked(intakeServerProjectWorkDir).mockRejectedValue("斷線");
    await mount();
    const s = shared();
    expect(s.queryByTitle(/測試中心|工單/)).toBeNull();
    expect(s.queryByText(/還沒設定工作資料夾/)).toBeNull();
    expect(feature(s, "服務台")).toContain("2 題待處理");
  });

  it("按功能名稱打開那個專案：看板與協作用清單的 id，服務台與測試中心用 server 的 id", async () => {
    const got: unknown[] = [];
    const on = (e: Event) => got.push((e as CustomEvent).detail);
    window.addEventListener(OPEN_PROJECT_EVENT, on);
    await mount();
    for (const n of ["工作看板", "工單", "服務台", "測試中心"]) fireEvent.click(shared().getByTitle(`打開這個專案的${n}`));
    window.removeEventListener(OPEN_PROJECT_EVENT, on);
    expect(got).toEqual([
      { view: "board", id: "remote:s1", name: "訂單系統" },
      { view: "agent-canvas", id: "remote:s1", name: "訂單系統" },
      { view: "intake", id: "s1", name: "訂單系統" },
      { view: "test-center", id: "s1", name: "訂單系統" },
    ]);
  });

  it("改名：共用的改 server，本機的保留描述", async () => {
    const local = await mount();
    const rename = async (r: ReturnType<typeof within>, to: string) => {
      fireEvent.click(r.getByRole("button", { name: "改名" }));
      fireEvent.change(screen.getByLabelText(/專案名稱/), { target: { value: to } });
      fireEvent.click(screen.getByRole("button", { name: "儲存" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    };
    await rename(shared(), " 訂單二 ");
    expect(intakeServerProjectRename).toHaveBeenCalledWith("s1", "訂單二");
    await rename(local, "時鐘");
    expect(renameProject).toHaveBeenCalledWith("l1", "時鐘", "練習");
  });

  it("刪 server 專案要打對名稱；有工作在跑時不刪", async () => {
    await mount();
    const press = () => fireEvent.click(screen.getByRole("button", { name: "確定刪除" }));
    const type = (v: string) => fireEvent.change(screen.getByLabelText(/輸入專案名稱/), { target: { value: v } });
    fireEvent.click(shared().getByRole("button", { name: "刪除" }));
    type("訂單");
    press();
    expect((await screen.findByRole("alert")).textContent).toMatch(/「訂單系統」/);
    expect(intakeServerProjectDelete).not.toHaveBeenCalled();
    // 改了內容，上一次的錯誤就不能再留著：看起來會像打對了還說不一樣。
    type("訂單系統");
    expect(screen.queryByRole("alert")).toBeNull();
    press();
    await waitFor(() => expect(intakeServerProjectDelete).toHaveBeenCalledWith("s1"));
  });

  it("有工作在跑的 server 專案刪不掉", async () => {
    vi.mocked(listProjects).mockResolvedValue([info({}), { ...SHARED, counts: { ...SHARED.counts, running: 1 } }]);
    await mount();
    fireEvent.click(shared().getByRole("button", { name: "刪除" }));
    fireEvent.change(screen.getByLabelText(/輸入專案名稱/), { target: { value: "訂單系統" } });
    fireEvent.click(screen.getByRole("button", { name: "確定刪除" }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/還有工作在執行中/);
    expect(intakeServerProjectDelete).not.toHaveBeenCalled();
  });

  it("本機專案移除：先問清單、再問資料夾", async () => {
    vi.mocked(confirm).mockResolvedValueOnce(true).mockResolvedValueOnce(false);
    const local = await mount();
    fireEvent.click(local.getByRole("button", { name: "移除" }));
    await waitFor(() => expect(removeProject).toHaveBeenCalledWith("l1", false));
  });

  it("移除由 AITerm 保管的專案：說明刪的是看板資料，不是程式碼", async () => {
    vi.mocked(listProjects).mockResolvedValue([info({ separate: true })]);
    vi.mocked(confirm).mockResolvedValue(true);
    const local = await mount();
    fireEvent.click(local.getByRole("button", { name: "移除" }));
    await waitFor(() => expect(removeProject).toHaveBeenCalledWith("l1", true));
    expect(vi.mocked(confirm).mock.calls[1][0]).toMatch(/程式碼資料夾不會被動到/);
  });

  it("還沒選程式碼資料夾：直接在這裡選；後端拒絕就說明原因", async () => {
    vi.mocked(listProjects).mockResolvedValue([info({ code_dir: null })]);
    vi.mocked(open).mockResolvedValue("/code/x");
    vi.mocked(setProjectRepo).mockRejectedValueOnce("這是看板專案資料夾");
    const local = await mount();
    expect(local.getByText(/還沒選程式碼資料夾/)).toBeTruthy();
    fireEvent.click(local.getByRole("button", { name: "設定" }));
    expect(await screen.findByText(/這是看板專案資料夾/)).toBeTruthy();
    vi.mocked(listProjects).mockResolvedValue([info({ code_dir: "/code/x" })]);
    fireEvent.click(local.getByRole("button", { name: "設定" }));
    await waitFor(() => expect(local.queryByText(/還沒選程式碼資料夾/)).toBeNull());
    expect(setProjectRepo).toHaveBeenLastCalledWith("l1", "/code/x");
  });

  it("程式碼資料夾不見了：沒有團隊可以重選，有團隊就說明怎麼處理", async () => {
    vi.mocked(listProjects).mockResolvedValue([info({ code_missing: true }), info({ id: "l2", code_missing: true })]);
    vi.mocked(listAgents).mockImplementation(async (id) => (id === "l2" ? [{}] : []) as never);
    const local = await mount();
    expect(local.getByRole("button", { name: "重新選擇" })).toBeTruthy();
    const team = within(screen.getByTestId("prj-l2"));
    expect(team.getByRole("button", { name: "前往 Agent 協作" })).toBeTruthy();
    expect(team.queryByRole("button", { name: /重新選擇|程式碼資料夾/ })).toBeNull();
  });

  it("匯出：選位置後寫出匯到哪裡；取消就什麼都不做", async () => {
    vi.mocked(open).mockResolvedValueOnce(null).mockResolvedValueOnce("/out");
    vi.mocked(exportProject).mockResolvedValue("/out/番茄鐘");
    const local = await mount();
    const press = () => fireEvent.click(local.getByRole("button", { name: "匯出" }));
    press();
    await waitFor(() => expect(open).toHaveBeenCalledTimes(1));
    expect(exportProject).not.toHaveBeenCalled();
    press();
    expect((await screen.findByRole("status")).textContent).toContain("/out/番茄鐘");
    expect(exportProject).toHaveBeenCalledWith("l1", "/out");
    expect(shared().queryByRole("button", { name: "匯出" })).toBeNull();
  });

  it("不是管理員：共用專案只能看，不能改", async () => {
    env.remote = { ...env.remote, role: "member" };
    const local = await mount();
    for (const n of ["改名", "刪除", "工作資料夾", "設定"]) expect(shared().queryByRole("button", { name: n })).toBeNull();
    expect(screen.getByText(/請找管理員/)).toBeTruthy();
    expect(local.getByRole("button", { name: "改名" })).toBeTruthy();
  });

  it("沒連 server：只列本機的；壞掉的專案說明原因，仍可移除", async () => {
    env.remote = { connected: false, role: null, addr: "" };
    vi.mocked(listProjects).mockResolvedValue([info({}), info({ id: "unopened:/x", name: "舊的", status: "missing" })]);
    await mount();
    expect(getTestOverview).not.toHaveBeenCalled();
    expect(screen.queryByText("共用專案（server）")).toBeNull();
    const bad = within(screen.getByTestId("prj-unopened:/x"));
    expect(bad.getByText("找不到專案資料夾")).toBeTruthy();
    expect(bad.queryByRole("button", { name: "改名" })).toBeNull();
    expect(bad.getByRole("button", { name: "移除" })).toBeTruthy();
  });

  it("專案多了才有搜尋；名稱、路徑都找得到", async () => {
    const many = Array.from({ length: 9 }, (_, n) => info({ id: `l${n}`, name: `專案${n}`, path: `/w/${n}` }));
    vi.mocked(listProjects).mockResolvedValue(many);
    await mount();
    fireEvent.change(screen.getByLabelText("搜尋專案"), { target: { value: "/W/3" } });
    expect(screen.getAllByTestId(/^prj-/).map((x) => x.dataset.testid)).toEqual(["prj-l3"]);
  });
});
