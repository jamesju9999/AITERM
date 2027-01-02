import { invoke } from "@tauri-apps/api/core";

export type RoundStatus = "preparing" | "testing" | "passed" | "failed" | "known_issues" | "released" | "cancelled";
export type DefectStatus = "open" | "fixing" | "retest" | "on_hold" | "deferred" | "wont_fix" | "closed";
export type FixResult = "fixed" | "cannot_reproduce" | "not_a_bug" | "on_hold" | "deferred" | "wont_fix";

export interface TestRound {
  id: string;
  no: number;
  version: string;
  summary: string;
  status: RoundStatus;
  deadline: number;
  created_at: number;
  ended_at: number | null;
  reason: string;
  counts: { total: number; pass: number; fail: number; blocked: number; pending: number; known: number; ai?: number };
  /** external＝外部流程送來的，有 AI 測試結果。 */
  source?: string;
}

export interface FixReport {
  /** 空的＝AI 沒說修好了沒，要人選。 */
  result: FixResult | "";
  reason: string;
  /** 修正的版本。 */
  version: string;
  impact: string;
  tests: string;
  wait_for: string;
  /** YYYY-MM-DD */
  next_check: string;
  target_version: string;
  by?: string;
  /** `clickup`＝工程師在 ClickUp 回報的，內容可能不齊。 */
  source?: string;
}

/** 工程師在 ClickUp 改了狀態，但這裡沒有照改。 */
export interface ClickUpReminder {
  code: "reopened" | "ai" | "held" | "asked";
  status: string;
}

export interface Defect {
  id: string;
  no: number;
  title: string;
  steps: string;
  expected: string;
  actual: string;
  status: DefectStatus;
  resolution: string | null;
  reported_by: string;
  handler: string | null;
  reason: string;
  wait_for: string;
  next_check: string;
  target_version: string;
  /** 等測試負責人同意的暫緩／延後／不修。 */
  proposal: FixReport | null;
  fix: FixReport | null;
  created_at: number;
  /** 暫緩到了該檢查的日子。 */
  due: boolean;
  files: { id: string; name: string }[];
  /** 那一輪送出了沒；送出前不能處理。 */
  submitted: boolean;
  /** 從問題清單匯入時，對方的編號。 */
  ext_id?: string | null;
  /** 畫面上測不出來，由新的清單確認。 */
  auto_check?: boolean;
}

export interface TestSettings {
  days: number;
  url: string;
  account_note: string;
  update_note: string;
  /** 系統簡介；較舊的 server 沒有。 */
  intro?: string;
  /** 每輪抽幾項 AI 已通過的給人測。 */
  samples?: number;
}

export const TEST_CHANNELS = ["teams", "line", "telegram", "email"];
export const TEST_EVENTS = ["ready", "assigned", "done", "result", "handled", "due"];

export interface NotifyConfig {
  enabled: boolean;
  channels: string[];
  line_monthly_cap: number;
}
export interface NotifyOverview {
  config: NotifyConfig;
  /** 有沒有任何管道可以讓人綁定；較舊的 server 沒有。 */
  ready?: boolean;
  /** 訊息平台的人員與群組。reachable＝有綁定可用的管道。 */
  people: { id: string; name: string; reachable: boolean }[];
  groups: { alias: string; label: string; channel: string }[];
  recent: { at: number; project: string; event: string; to: string; text: string; status: "sent" | "failed" | "unknown" | "waiting"; error: string | null; channel: string | null }[];
}
export interface ProjectNotify {
  groups: string[];
  engineers: string[];
  /** 關掉的通知。 */
  off: string[];
}

/** 問題的階段 → ClickUp 的狀態名稱；hold 可以留空。 */
export const CLICKUP_STAGES = ["open", "fixing", "retest", "hold", "closed"];
export interface ClickUpOverview {
  enabled: boolean;
  /** 有沒有設定 token；內容不會傳出來。 */
  token: boolean;
  user: string;
  problem: string | null;
  waiting: number;
  failed: number;
}
export interface ClickUpConfig {
  enabled: boolean;
  list_id: string;
  list_name: string;
  auto: boolean;
  brief: boolean;
  advice: boolean;
  statuses: Record<string, string>;
  pull: boolean;
  /** ClickUp 的狀態（小寫）→ 代表什麼。 */
  receive: Record<string, string>;
  /** 每一輪的測試報告也送。較舊的 server 沒有。 */
  report?: boolean;
}
/** 工程師改成某個狀態可以代表什麼；空白＝不處理。 */
export const CLICKUP_MEANS = ["open", "fixing", "fixed", "cannot_reproduce", "not_a_bug", "remind"];
export interface ClickUpLink {
  state: "waiting" | "linked" | "failed" | "gone" | "off";
  url: string;
  error: string | null;
  bad_files: string[];
  reminder?: ClickUpReminder | null;
}
export interface ProjectClickUp {
  on: boolean;
  /** 總開關。 */
  global: boolean;
  list_name: string | null;
  problem: string | null;
  /** 上次查到哪時候；沒開「讀回」是 null。 */
  checked_at?: number | null;
  /** 依缺陷 id。 */
  links: Record<string, ClickUpLink>;
  /** 依輪次 id；bad_files＝附不上的格式與原因。較舊的 server 沒有。 */
  reports?: Record<string, ClickUpLink>;
  /** 只有管理員有。 */
  config: ClickUpConfig | null;
}
export interface ClickUpList {
  id: string;
  name: string;
  statuses: { name: string; type: string }[];
  suggest: Record<string, string>;
  suggest_receive?: Record<string, string>;
}
export interface ClickUpItem {
  id: string;
  name: string;
  description: string;
  shots: number;
}

/** 工程師補充的分類與建議改法；代碼是空字串表示還沒填。 */
export interface Triage {
  severity: string;
  kind: string;
  advice: { at: string; how: string; note: string };
}
export const SEVERITIES = ["critical", "high", "medium", "low"];
export const DEFECT_KINDS = ["ui", "api", "db", "script", "other"];

/** 匯入的問題在原本清單上的資料（只列畫面用到的）。 */
export interface Imported {
  edition: string;
  severity: string;
  kind: string;
  last_version: string;
  last_tested: string;
  intermittent: boolean;
}
export interface ImportLine {
  id: string;
  title: string;
  status: string;
}
export interface ImportOutcome {
  edition: string;
  version: string;
  report_at: string;
  added: ImportLine[];
  updated: ImportLine[];
  reopened: ImportLine[];
  kept: ImportLine[];
  missing: ImportLine[];
  unregistered: number;
  images: { found: number; missing: number; failed: string[] };
}

/** 給人看的編號；匯入的用對方的。 */
export const defectNo = (d: Pick<Defect, "no" | "ext_id">): string => d.ext_id ?? `D-${String(d.no).padStart(3, "0")}`;

/** 派給 AI 修正的進度；draft＝AI 做完後寫的回報草稿，版本是空的。 */
export interface AiWork {
  state: "waiting" | "working" | "reviewing" | "ready" | "failed" | "gone";
  who: string | null;
  note: string;
  draft: FixReport | null;
  /** 改動還沒合併進專案。 */
  unmerged: boolean;
  /** 以下較舊的 server 沒有。merged＝已核准合併；merge＝可以核准的合併卡，also 是會一起合併進去的其他工作。 */
  merged?: boolean;
  merge?: { card: string; also: string[] } | null;
  /** 卡片 id；unclaimed＝在共用看板等人領取。 */
  card?: string;
  unclaimed?: boolean;
  /** AI 修完後自己測過的結果；by_server＝server 實際執行的，否則只是 AI 說的。 */
  check?: { state: "passed" | "failed" | "none"; by_server: boolean; note: string } | null;
}
/** 讓 server 上的 AI 直接做要具備的條件；work_dir＝工作資料夾的問題，null 表示可以用。 */
export interface AiSetupState {
  work_dir: string | null;
  server_runs: boolean;
  coder: boolean;
  tests: boolean;
}
export interface AiFix {
  server_runs: boolean;
  /** server 不能執行的原因。 */
  problem: string | null;
  agents: { id: string; name: string }[];
  /** 較舊的 server 沒有。 */
  setup?: AiSetupState;
  /** 依缺陷 id。 */
  work: Record<string, AiWork>;
}

/** 「下一步」：現在輪到誰；server 算好，和測試網頁說的一樣。 */
export interface TestNext {
  code: string;
  /** 輪到我動手；false＝在等別人，或沒有要做的。 */
  mine: boolean;
  n: number;
  more: number;
  round: { id: string; no: number; status: RoundStatus } | null;
}

export interface TestProject {
  id: string;
  name: string;
  settings: TestSettings;
  rounds: TestRound[];
  defects: Defect[];
  can_release: boolean;
  /** 較舊的 server 沒有。 */
  next?: TestNext;
  /** 待重測的問題現在等誰；較舊的 server 沒有。 */
  retest?: { round: { id: string; no: number; status: RoundStatus } | null; defects: string[]; auto: boolean };
  /** 較舊的 server 沒有。 */
  ai?: AiFix;
  /** 依缺陷 id；較舊的 server 沒有。 */
  triage?: Record<string, Triage>;
  /** 依缺陷 id；較舊的 server 沒有，也就不能匯入。 */
  imported?: Record<string, Imported>;
  /** 只有管理員有；較舊的 server 沒有。 */
  notify?: ProjectNotify;
  /** 較舊的 server 沒有。 */
  clickup?: ProjectClickUp;
  /** AI 說通過、人測不通過的項目；total＝AI 說通過而且人測過的總數。 */
  /** 案例與修好的問題有沒有自動測試；based_on＝最近一次送來的 AI 結果。較舊的 server 沒有。 */
  coverage?: { based_on: { no: number; version: string } | null; items: { refs: string[]; title: string; required: boolean; ai_missed: boolean; covered: boolean }[] };
  ai_missed?: { items: { no: number; version: string; title: string }[]; total: number };
}

export interface TestAiCheck {
  id: string;
  title: string;
  steps: string;
  expected: string;
  status: "pass" | "fail" | "skipped" | "unsure";
  actual: string;
  reason: string;
  evidence: string;
  shots: string[];
  /** AI 說這項檢查對應的案例或問題；較早的結果沒有。 */
  covers?: string[];
}
export interface TestAi {
  system: string;
  external_ref: string;
  files: { id: string; name: string }[];
  report: {
    confirmed_by: string;
    checks: TestAiCheck[];
    untested: { title: string; reason: string }[];
    suites: { name: string; passed: number; failed: number; skipped: number; failures: { name: string; message: string }[] }[];
  };
}

export type TeamRole = "lead" | "tester";
export interface TestTeam {
  id: string;
  name: string;
  members: { id: string; role: TeamRole }[];
  projects: string[];
}

export interface Tester {
  id: string;
  name: string;
  disabled_at: number | null;
  link_expires_at: number | null;
  login_at: number | null;
  login_ip: string | null;
  last_seen: number | null;
  /** 對應到訊息平台的哪個人員。 */
  person_id?: string | null;
}

export interface WebConfig {
  enabled: boolean;
  bind: string;
  port: number;
  public_url: string;
  proxy: boolean;
  cert: string;
  key: string;
}

export interface TestOverview {
  projects: { id: string; name: string; team: string | null; latest: TestRound | null; to_fix: number; due: number; ai_ready?: number; next?: TestNext }[];
  is_admin: boolean;
  web: { url: string; running: boolean; error: string | null };
  /** 以下只有管理員有。 */
  teams?: TestTeam[];
  testers?: Tester[];
  web_config?: WebConfig;
  /** 較舊的 server 沒有。 */
  notify?: NotifyOverview;
  clickup?: ClickUpOverview;
  /** server 找不找得到可以轉 PDF 的瀏覽器。 */
  pdf?: boolean;
  shots_bytes?: number;
}

const call = <T>(method: "GET" | "POST" | "PUT" | "DELETE", path: string, body?: unknown): Promise<T> => invoke("testing_call", { method, path, body: body ?? null });

/** 沒連 server 或 server 較舊時回 null。 */
export const getTestOverview = (): Promise<TestOverview | null> => invoke("testing_overview");
export const getTestProject = (id: string): Promise<TestProject> => call("GET", `projects/${id}`);
export const getTestAi = (round: string): Promise<TestAi | null> => call("GET", `rounds/${round}/ai`);
export const saveTestSettings = (id: string, s: TestSettings): Promise<TestSettings> => call("PUT", `projects/${id}/settings`, s);
export const saveTestNotify = (c: NotifyConfig): Promise<void> => call("PUT", "notify", c);
export const saveProjectNotify = (id: string, n: ProjectNotify): Promise<void> => call("PUT", `projects/${id}/notify`, n);
export const setTesterPerson = (id: string, person: string | null): Promise<void> => call("PUT", `testers/${id}/person`, { person });
export const releaseRound = (id: string, reason: string, impact: string): Promise<void> => call("POST", `rounds/${id}/release`, { reason, impact });
export const startDefect = (id: string): Promise<void> => call("POST", `defects/${id}/start`, {});
export const dispatchDefect = (id: string, note: string, agent: string | null): Promise<void> => call("POST", `defects/${id}/dispatch`, { note, agent });
export const saveTriage = (id: string, triage: Triage): Promise<void> => call("POST", `defects/${id}/triage`, { triage });
export const reportDefect = (id: string, fix: FixReport): Promise<void> => call("POST", `defects/${id}/report`, { fix });
export const resumeDefect = (id: string, reason: string): Promise<void> => call("POST", `defects/${id}/resume`, { reason });
/** 回傳啟動失敗的原因；正常為 null。 */
export const saveTestWeb = (c: WebConfig): Promise<{ error: string | null }> => call("PUT", "web", c);
export const addTester = (name: string): Promise<{ id: string }> => call("POST", "testers", { name });
export const testerAction = (id: string, action: "disable" | "enable" | "logout"): Promise<void> => call("POST", `testers/${id}/${action}`);
export const createTesterLink = (id: string): Promise<{ url: string; expires_at: number }> => call("POST", `testers/${id}/link`);
export const saveTestTeam = (t: TestTeam): Promise<{ id: string }> => call("POST", "teams", t);
export const removeTestTeam = (id: string): Promise<void> => call("DELETE", `teams/${id}`);
export const downloadTestFile = (path: string, dest: string): Promise<void> => invoke("testing_download", { path, dest });
/** 匯入這台電腦上的問題清單；`commit` 是 false 時只預覽。 */
export const importProblems = (project: string, path: string, folder: string | null, commit: boolean, close: boolean): Promise<ImportOutcome> => invoke("testing_import", { project, path, folder, commit, close });
export const getTestShot = (id: string): Promise<string> => invoke("testing_shot", { id });
/** `token` 空白＝沿用原本的。 */
export const saveClickUp = (enabled: boolean, token: string): Promise<{ user: string }> => call("PUT", "clickup", { enabled, token });
export const removeClickUp = (): Promise<void> => call("DELETE", "clickup");
export const readClickUpList = (project: string, list: string): Promise<ClickUpList> => call("POST", `projects/${project}/clickup/list`, { list });
export const saveProjectClickUp = (project: string, c: ClickUpConfig): Promise<void> => call("PUT", `projects/${project}/clickup`, c);
export const previewClickUp = async (project: string, ids: string[]): Promise<ClickUpItem[]> => (await call<{ items: ClickUpItem[] }>("POST", `projects/${project}/clickup/send`, { ids, dry_run: true })).items;
export const sendClickUp = (project: string, ids: string[]): Promise<void> => call("POST", `projects/${project}/clickup/send`, { ids });
export const previewClickUpReport = (project: string, round: string): Promise<{ name: string; description: string; files: string[] }> => call("POST", `projects/${project}/clickup/report`, { round, dry_run: true });
export const sendClickUpReport = (project: string, round: string): Promise<void> => call("POST", `projects/${project}/clickup/report`, { round });
export const skipClickUp = (id: string): Promise<void> => call("POST", `defects/${id}/clickup/skip`, {});
