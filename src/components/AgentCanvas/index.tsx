import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { KindIcon } from "./KindIcon";
import { ServerMergeBanner } from "./ServerMergeBanner";
import { ServerRunBar } from "./ServerRunBar";
import { ServerVerifyBar } from "./ServerVerifyBar";
import { retryVerification } from "../../ipc/serverVerify";
import { OpenSettingsButton } from "../OpenSettingsButton";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { autoLayout } from "./autoLayout";
import { createPortal } from "react-dom";
import { confirm, open as openDialog } from "@tauri-apps/plugin-dialog";

import { useLocale } from "../../contexts/LocaleContext";
import {
  abortAgentMerge,
  assignAgent,
  createAgent,
  deleteAgent,
  listAgents,
  mergeAgent,
  openRepo,
  overrideModule,
  retryModule,
  resolveAgent,
  manualPauseState,
  setManualPause,
  type ManualPause,
  acceptVerification,
  updateAgent,
  checkTools,
  listDbQueries,
  setAgentSystems,
  setDbSkill,
  getReferences,
  setReferences,
  projectRepo,
  deleteAllAgents,
  listSkillUses,
  missingSkills,
  listReferenceReads,
  setCustomSkills,
  setProjectRepo,
  type SkillUseRow,
  type ReferenceReadRow,
  type AgentKind,
  type AgentRow,
  type DbQueryRow,
  type Reference,
  type ToolsCheck,
} from "../../ipc/agents";
import { dbListConnections } from "../../ipc/db";
import {
  cancelFormationSwitch,
  createFormation,
  deleteFormation,
  formationsState,
  listRetiredAgents,
  renameFormation,
  requestFormationSwitch,
  saveFormationAs,
  switchFormation,
  type FormationsState,
  type RetiredAgent,
} from "../../ipc/formations";
import { FormationMenu } from "./FormationMenu";
import { TopMoreMenu } from "./TopMoreMenu";
import { ScheduleDialog } from "./ScheduleDialog";
import { ScheduleNode, SCHEDULE_NODE_W } from "./ScheduleNode";
import { deleteSchedule, listSchedules, parseSpec, runScheduleNow, saveSchedule, setScheduleEnabled, type ScheduleView } from "../../ipc/schedules";

/** 編制還沒載入（或讀不到）時，選單照樣出現：團隊範本在裡面。 */
const EMPTY_FORMATIONS: FormationsState = { formations: [], active: null, pending: null, busy: [], log: [] };
import { DbSkillDialog } from "./DbSkillDialog";
import { systemsList } from "../../ipc/systems";
import { SystemsSkillDialog } from "./SystemsSkillDialog";
import { ResourceLayer } from "./ResourceLayer";
import { accessLinks, folderLinks, folderResources, resourcesOf } from "./resources";
import { ReferencesDialog } from "./ReferencesDialog";
import { CustomSkillsDialog } from "./CustomSkillsDialog";
import { ServerSkillsDialog } from "./ServerSkillsDialog";
import { ServerDbSkillDialog } from "./ServerDbSkillDialog";
import { ServerSystemsDialog } from "./ServerSystemsDialog";
import { ServerLiveBar } from "./ServerLiveBar";
import { listServerSystems, setAgentServerSystems } from "../../ipc/serverSystems";
import { ServerDbApprovalsBar } from "./ServerDbApprovalsBar";
import { ServerQuestionsBar } from "./ServerQuestionsBar";
import { listServerDbConns, setAgentServerDbSkill } from "../../ipc/serverDb";
import { listServerSkills, setAgentServerSkills, type ServerSkill } from "../../ipc/serverSkills";
import { RoleIcon } from "./RoleIcon";
import { parseDbSkill, parseSkillPaths, skillActivity, SKILL_LINGER_SECS, sqlPreview } from "./dbSkill";
import { ToolsBanner } from "./ToolsBanner";
import { LoginBanner } from "./LoginBanner";
import { cardWaitsForLogin, useLoginNeeded } from "./useLoginNeeded";
import { FixChoiceBar } from "./FixChoiceBar";
import { RepoMovedBanner } from "./RepoMovedBanner";
import { useMissingRepoDirs } from "./useMissingRepoDirs";
import { missingTools } from "./toolsCheck";
import { listProjects, openProject, type ProjectInfo } from "../../ipc/projects";
import { ProjectCreateDialog } from "../TaskBoard/ProjectCreateDialog";
import {
  getTaskBoardConfig,
  deleteTask,
  listTasks,
  listTokenUsage,
  getTokenBudget,
  setTokenBudget,
  getProjectBrief,
  markTaskDone,
  stopTask,
  continueChat,
  nudgeTask,
  listCardMessages,
  listFixChoices,
  chooseFix,
  type FixChoiceItem,
  type FixMode,
  type CardMessage,
  onTasksUpdated,
  type MergeOutcome,
  type TaskWithAttachments,
  type TokenUsage,
} from "../../ipc/tasks";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { TaskEditorDialog } from "../TaskBoard/TaskEditorDialog";
import { TranscriptDialog } from "../TaskBoard/TranscriptDialog";
import "../TaskBoard/index.css";
import { AgentConfigDialog, type AgentConfigValues } from "./AgentConfigDialog";
import { AgentNode } from "./AgentNode";
import { localizedCardTitle } from "./cardTitle";
import { deriveAgentStatus } from "./deriveAgentStatus";
import { deriveModuleState } from "./deriveModuleState";
import { EdgeLayer } from "./EdgeLayer";
import { WorkflowIcon } from "../Icons";
import { computeEdges, diffPulses, edgeActivity, type Pulse } from "./edges";
import { idList } from "./prerequisites";
import { QuestionInbox } from "./QuestionInbox";
import { OrdersBar } from "./Orders/OrdersBar";
import { filterByOrder, ordersVisible, type OrderFilter } from "./Orders/orderView";
import { useOrders } from "./Orders/useOrders";
import { VerifyReportDialog } from "./VerifyReportDialog";
import { TeamTemplateDialog } from "./TeamTemplateDialog";
import { toCreate, toFormationAgents } from "./teamTemplates";
import { answerQuestion, listQuestions, onQuestionsUpdated, type QuestionView } from "../../ipc/questions";
import { projectSummary, type ProjectSummary } from "./projectSummary";
import { formatTokens, sumUsage, totalTokens } from "./tokenUsage";
import { TokenBudgetChip } from "./TokenBudgetChip";
import { ProjectBriefDialog } from "./ProjectBriefDialog";
import { CommandBar } from "./CommandBar";
import { RequirementStart } from "./RequirementStart";
import { useCanvasPan } from "./useCanvasPan";
import { StartNotice } from "./StartNotice";
import type { StartResult } from "./startFromRequirement";
import { GuideChecklist } from "./guide/GuideChecklist";
import { GuideHelp } from "./guide/GuideHelp";
import { GuideHint } from "./guide/GuideHint";
import { GuideTour } from "./guide/GuideTour";
import { STUCK_HINTS, contextHint, loadGuide, observedSteps, resetProgress, saveGuide, withObserved, type GuideState } from "./guide/guideSteps";
import "./index.css";

/** 跟看板、TabBar 同一個門檻：小於這個位移是點擊，不是拖曳。 */
const DRAG_THRESHOLD_PX = 4;

/** 定時器節點的位置：存過就用存的；沒有就放在目標角色左邊（不超出畫布左緣），沒有目標放左上。 */
function storedSchedulePos(s: ScheduleView, target?: AgentRow) {
  return {
    x: s.canvas_x ?? (target ? Math.max(8, target.canvas_x - SCHEDULE_NODE_W - 40) : 8),
    y: s.canvas_y ?? (target ? target.canvas_y : 8),
  };
}
/**
 * 定時器連到目標角色的虛線。疊在目標正上方時（自動排列的排法）畫一條直線往下接；
 * 其他位置（預設放在目標左邊、或使用者自己拖的）畫成橫向的曲線。線畫在節點底下，
 * 起點多伸進節點裡一點，被節點蓋住就看不出估計高度的誤差。
 */
function scheduleLinkPath(pos: { x: number; y: number }, target: AgentRow): string {
  const cx = pos.x + SCHEDULE_NODE_W / 2;
  const isAbove = pos.y + SCHEDULE_NODE_H <= target.canvas_y + 4 && cx >= target.canvas_x && cx <= target.canvas_x + SCHEDULE_NODE_W;
  if (isAbove) return `M ${cx} ${pos.y + 40} L ${cx} ${target.canvas_y}`;
  const sx = pos.x + SCHEDULE_NODE_W;
  const sy = pos.y + 40;
  return `M ${sx} ${sy} C ${sx + 50} ${sy}, ${target.canvas_x - 50} ${target.canvas_y + 30}, ${target.canvas_x} ${target.canvas_y + 30}`;
}
/** 定時器節點沒量到實際高度時的估計值。 */
const SCHEDULE_NODE_H = 90;
const PROJECT_KEY = "aiterm.agentCanvas.project";
const LAYOUT_KEY = "aiterm.agentCanvas.layout";
const MIN_ZOOM = 0.3;
const MAX_ZOOM = 1.5;
/** 量不到節點尺寸時（還沒畫出來）的估計值。 */
const NODE_W = 248;
const NODE_H = 140;
/** 桌布在最遠的節點之外再留多少空間，讓人能把節點往外拖。 */
const WORLD_MARGIN = 160;

interface Layout {
  libCollapsed: boolean;
  logCollapsed: boolean;
  logHeight: number;
}
const DEFAULT_LAYOUT: Layout = { libCollapsed: false, logCollapsed: false, logHeight: 120 };

function readLayout(): Layout {
  try {
    const raw = localStorage.getItem(LAYOUT_KEY);
    return raw ? { ...DEFAULT_LAYOUT, ...(JSON.parse(raw) as Partial<Layout>) } : DEFAULT_LAYOUT;
  } catch {
    return DEFAULT_LAYOUT;
  }
}

function storeLayout(l: Layout) {
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(l));
  } catch {
    // 存不了就只在這次有效。
  }
}

const clampZoom = (z: number) => Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, z));

type DragKind = "pool" | "module" | "agent" | "skill";

interface DragState {
  kind: DragKind;
  /** module = 卡片 id；agent = agent id；pool = Agent 種類；skill = 技能種類（目前只有 db）。 */
  id: string | null;
  startX: number;
  startY: number;
  started: boolean;
  /** agent 拖曳：滑鼠相對於卡片左上角的偏移。 */
  offX: number;
  offY: number;
}

interface DropTarget {
  kind: "agent" | "library" | "canvas";
  agentId?: string;
}

function readStoredProject(): string | null {
  try {
    return localStorage.getItem(PROJECT_KEY);
  } catch {
    return null;
  }
}

function storeProject(id: string) {
  try {
    localStorage.setItem(PROJECT_KEY, id);
  } catch {
    // 私密視窗等情況存不了，下次就回到第一個專案，無妨。
  }
}

/** 活動記錄裡一句補充／傳訊最多顯示幾個字。 */
const MSG_LOG_CHARS = 80;

function errText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}

/** 拖曳放開那一點底下是什麼。用 `elementFromPoint` 而不是 HTML5 的 drop
 *  事件：Tauri 的 dragDropEnabled 會吃掉原生拖放（看板踩過）。 */
function hitTest(x: number, y: number): DropTarget | null {
  const el = document.elementFromPoint(x, y);
  if (!el) return null;
  const agentEl = el.closest<HTMLElement>("[data-agent-id]");
  if (agentEl) return { kind: "agent", agentId: agentEl.dataset.agentId };
  if (el.closest('[data-drop="library"]')) return { kind: "library" };
  if (el.closest('[data-drop="canvas"]')) return { kind: "canvas" };
  return null;
}

export function AgentCanvasView({
  isActive,
  initialProjectId = null,
  onProjectChange,
}: {
  isActive: boolean;
  /** 這個分頁上次選的看板專案（每個分頁各自記住，見 Tab.agentCanvasProjectId）。 */
  initialProjectId?: string | null;
  /** 選了別的專案：寫回這個分頁。 */
  /** 專案名稱一起給：分頁標題要顯示它（專案改名後，下次打開會更新）。 */
  onProjectChange?: (projectId: string, projectName: string) => void;
}) {
  const { t } = useLocale();
  const [projects, setProjects] = useState<ProjectInfo[] | null>(null);
  const serverRemote = useIntakeRemote();
  const [projectId, setProjectId] = useState<string | null>(null);
  // 只在第一次載入專案清單時用；放 ref 是因為那個 effect 只跑一次。
  const initialProjectRef = useRef(initialProjectId);
  const onProjectChangeRef = useRef(onProjectChange);
  useEffect(() => {
    onProjectChangeRef.current = onProjectChange;
  });
  const [agents, setAgents] = useState<AgentRow[]>([]);
  /** Claude Code／Codex／git 有沒有裝。null = 還沒查到或查不出來（不顯示提示）。 */
  const [tools, setTools] = useState<ToolsCheck | null>(null);
  /** 資料庫技能的查詢記錄；記著是哪個專案的。 */
  const [dbQueriesOf, setDbQueriesOf] = useState<{ projectId: string; rows: DbQueryRow[] } | null>(null);
  /** 連線 id → 名稱（技能標籤顯示用）。 */
  const [connNames, setConnNames] = useState<Record<string, { name: string; sub: string }>>({});
  /** 資源區的右緣與底端（桌布座標）；桌布大小要把它算進去。 */
  const [railExtent, setRailExtent] = useState({ right: 0, bottom: 0 });
  const isShared = !!projectId?.startsWith("remote:");
  const { login, reload: reloadLogin } = useLoginNeeded(projectId);
  /** 專案的參考資料夾；記著是哪個專案的。 */
  const [refsOf, setRefsOf] = useState<{ projectId: string; list: Reference[] } | null>(null);
  const [refsOpen, setRefsOpen] = useState(false);
  const [schedulesOf, setSchedulesOf] = useState<{ projectId: string; rows: ScheduleView[] } | null>(null);
  /** 拖曳定時器節點時的即時位置（放開才寫回）。 */
  const [schedMove, setSchedMove] = useState<{ id: string; x: number; y: number } | null>(null);
  /** 剛拖完的那一下 click 不要當成「點開設定」。 */
  const schedDraggedRef = useRef(false);
  const [schedDialog, setSchedDialog] = useState<{ initial: ScheduleView | null; pos?: { x: number; y: number }; agentId?: string } | null>(null);
  /** 這個專案的專案資料夾（使用者指定過的程式庫）；新增模組時帶入。記著是哪個專案的。 */
  const [projRepoOf, setProjRepoOf] = useState<{ projectId: string; path: string | null } | null>(null);
  /** 使用者手動暫停的現況（全部／個別）。 */
  const [pauseOf, setPauseOf] = useState<{ projectId: string; state: ManualPause } | null>(null);
  const manualPause = pauseOf?.projectId === projectId ? pauseOf.state : { all: false, agents: [] };
  /** 需求先行組好團隊後的說明（可關閉）。 */
  const [startNotice, setStartNotice] = useState<StartResult | null>(null);
  /** 模組庫裡正在確認要不要刪除的模組。 */
  const [deletingModule, setDeletingModule] = useState<string | null>(null);
  /** 自訂技能的使用記錄；記著是哪個專案的。 */
  /** 已存但讀不到 SKILL.md 的技能路徑（資料夾搬走或刪了）。 */
  const [lostSkills, setLostSkills] = useState<string[]>([]);
  const [skillUsesOf, setSkillUsesOf] = useState<{ projectId: string; rows: SkillUseRow[] } | null>(null);
  /** 讀了參考資料的記錄（讀取中的線、活動記錄）。 */
  const [messagesOf, setMessagesOf] = useState<{ projectId: string; rows: CardMessage[] } | null>(null);
  /** 互動卡被退回、等使用者選修正方式的模組；記著是哪個專案的。 */
  const [fixChoicesOf, setFixChoicesOf] = useState<{ projectId: string; rows: FixChoiceItem[] } | null>(null);
  const [refReadsOf, setRefReadsOf] = useState<{ projectId: string; rows: ReferenceReadRow[] } | null>(null);
  // 檔案系統的事不會推送過來，所以在技能清單（或儲存後的畫面）變動時重查一次。
  const allSkillPathsKey = agents.flatMap((a) => parseSkillPaths(a.custom_skills)).join("\n");
  // 共用專案的 custom_skills 存的是 server 技能 id，不是本機路徑：不做本機路徑檢查，名稱改用 server 技能庫對照。
  const [serverSkills, setServerSkills] = useState<ServerSkill[]>([]);
  const agentSkillsKey = agents.map((a) => a.custom_skills ?? "").join("|");
  useEffect(() => {
    // 沒有共用專案或沒人裝技能就不用查；舊的清單留著無妨（只在共用專案、用 id 查名稱時才會用到）。
    if (!isShared || !agentSkillsKey.replace(/\|/g, "")) return;
    let alive = true;
    listServerSkills()
      .then((s) => alive && setServerSkills(s))
      .catch(() => alive && setServerSkills([]));
    return () => {
      alive = false;
    };
  }, [isShared, agentSkillsKey]);
  useEffect(() => {
    if (!allSkillPathsKey || isShared) return;
    let alive = true;
    missingSkills(allSkillPathsKey.split("\n"))
      .then((m) => alive && setLostSkills(m))
      .catch(() => alive && setLostSkills([]));
    return () => {
      alive = false;
    };
  }, [allSkillPathsKey, isShared]);
  const messages = useMemo(() => (messagesOf?.projectId === projectId ? messagesOf.rows : []), [messagesOf, projectId]);
  const fixChoices = useMemo(() => (fixChoicesOf?.projectId === projectId ? fixChoicesOf.rows : []), [fixChoicesOf, projectId]);
  const fixChoiceModules = useMemo(() => new Set(fixChoices.map((f) => f.module_id)), [fixChoices]);
  const refReads = useMemo(() => (refReadsOf?.projectId === projectId ? refReadsOf.rows : []), [refReadsOf, projectId]);
  /** 團隊編制（見 FormationMenu）。 */
  const [formsOf, setFormsOf] = useState<{ projectId: string; state: FormationsState } | null>(null);
  const forms = formsOf?.projectId === projectId ? formsOf.state : null;
  /** 已經從桌布移除的 Agent：已完成卡片的歷史還指向它們。 */
  const [retiredOf, setRetiredOf] = useState<{ projectId: string; rows: RetiredAgent[] } | null>(null);
  const formDefaultName = useRef(t.ac_form_default);
  useEffect(() => {
    formDefaultName.current = t.ac_form_default;
  }, [t]);
  /** 正在設定自訂技能的 Agent。 */
  const [customSkillsFor, setCustomSkillsFor] = useState<AgentRow | null>(null);
  /** 正在設定資料庫技能的 Agent。 */
  const [dbSkillFor, setDbSkillFor] = useState<AgentRow | null>(null);
  const [systemsSkillFor, setSystemsSkillFor] = useState<AgentRow | null>(null);
  const [systemNames, setSystemNames] = useState<Record<string, string>>({});
  const [toolsBusy, setToolsBusy] = useState(false);
  const [allTasks, setTasks] = useState<TaskWithAttachments[]>([]);
  /** 共用專案的工單，以及畫布要顯示哪些卡（記著是哪個專案選的）。 */
  const { settings: orderSettings, orders, reload: reloadOrders } = useOrders(projectId, isShared);
  const [orderFilterOf, setOrderFilterOf] = useState<{ projectId: string; filter: OrderFilter } | null>(null);
  const orderFilter = orderFilterOf?.projectId === projectId ? orderFilterOf.filter : "all";
  const tasks = useMemo(() => filterByOrder(allTasks, orderFilter), [allTasks, orderFilter]);
  /** 不屬於工單的卡：整個專案的完成摘要只看這些，工單的進度在工單列。 */
  const plainTasks = useMemo(() => allTasks.filter((c) => !c.order_id), [allTasks]);
  /** 每張卡的 token 用量；記著是哪個專案的，切專案時舊的不會被拿來用。 */
  const [usageOf, setUsageOf] = useState<{ projectId: string; map: Record<string, TokenUsage> } | null>(null);
  /** 專案的 token 上限；同樣記著是哪個專案的。 */
  const [budgetOf, setBudgetOf] = useState<{ projectId: string; budget: number | null } | null>(null);
  const [cap, setCap] = useState<number | null>(null);
  /** 專案有沒有寫簡介；同樣記著是哪個專案的。 */
  const [briefOf, setBriefOf] = useState<{ projectId: string; set: boolean } | null>(null);
  const [briefOpen, setBriefOpen] = useState(false);
  const [nowSecs, setNowSecs] = useState(() => Math.floor(Date.now() / 1000));
  const [config, setConfig] = useState<{ kind: AgentKind; agent: AgentRow | null; x: number; y: number } | null>(null);
  /** 一次性的交接光點；每顆約 1.2 秒後移除。 */
  const [pulses, setPulses] = useState<Pulse[]>([]);
  const prevTasks = useRef<TaskWithAttachments[] | null>(null);
  const [newModule, setNewModule] = useState(false);
  /** 回報問題（moduleId：從某個完成的模組按右鍵進來）。 */
  /** 在模組上按右鍵回報問題：交給下方輸入列處理。 */
  const [reportFor, setReportFor] = useState<{ moduleId: string; nonce: number } | null>(null);
  const [transcriptFor, setTranscriptFor] = useState<string | null>(null);
  const [templatesOpen, setTemplatesOpen] = useState(false);
  /** 打開驗收報告的那張驗收卡。 */
  const [verifyFor, setVerifyFor] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [merge, setMerge] = useState<Record<string, { text: string; conflict: boolean }>>({});
  /** 拖曳 Agent 卡片時的即時位置。放開才寫回資料庫。 */
  const [movePos, setMovePos] = useState<{ id: string; x: number; y: number } | null>(null);
  const [ghost, setGhost] = useState<{ kind: DragKind; id: string | null; x: number; y: number } | null>(null);
  const [hover, setHover] = useState<DropTarget | null>(null);
  /** 拖曳幽靈的 DOM 節點：游標每動一下只改它的位置，不要讓整張桌布重畫。 */
  const ghostElRef = useRef<HTMLDivElement>(null);
  const ghostShownRef = useRef(false);
  const dragRef = useRef<DragState | null>(null);
  const canvasRef = useRef<HTMLDivElement>(null);
  const onCanvasPan = useCanvasPan(canvasRef);
  const mounted = useRef(true);
  const [zoom, setZoom] = useState(1);
  /** 事件處理器與拖曳用的最新縮放值（避免閉包拿到舊值）。 */
  const zoomRef = useRef(1);
  useLayoutEffect(() => {
    zoomRef.current = zoom;
  }, [zoom]);
  /** 縮放後要把哪個桌布座標留在畫面上的哪個位置（縮放後的 layout effect 套用）。 */
  const zoomAnchor = useRef<{ wx: number; wy: number; vx: number; vy: number } | null>(null);
  /** 已經自動「全部顯示」過的專案——每個專案打開時做一次。 */
  const fittedFor = useRef<string | null>(null);
  const [layout, setLayoutState] = useState<Layout>(readLayout);
  /** 所有專案還沒回答的 Agent 問題（收件匣）。 */
  const [questions, setQuestions] = useState<QuestionView[]>([]);
  const [inbox, setInbox] = useState<{ open: boolean; focus: number | null }>({ open: false, focus: null });
  /** 教學輔助的進度（全域，存在這台電腦）。 */
  const [guide, setGuide] = useState<GuideState>(() => loadGuide());
  const updateGuide = useCallback((f: (g: GuideState) => GuideState) => {
    setGuide((g) => {
      const next = f(g);
      if (next !== g) saveGuide(next);
      return next;
    });
  }, []);
  const [touring, setTouring] = useState(false);
  const [helpOpen, setHelpOpen] = useState(false);
  const setLayout = (patch: Partial<Layout>) =>
    setLayoutState((cur) => {
      const next = { ...cur, ...patch };
      storeLayout(next);
      return next;
    });

  // 專案清單。
  useEffect(() => {
    mounted.current = true;
    listProjects()
      .then((ps) => {
        if (!mounted.current) return;
        const ok = ps.filter((p) => p.status === "ok");
        setProjects(ok);
        // 先用這個分頁自己記住的專案；新分頁才退回「上次選的」，再退回第一個。
        const initial = initialProjectRef.current;
        const pick = [initial, readStoredProject()].map((id) => ok.find((p) => p.id === id)).find(Boolean) ?? ok[0];
        setProjectId((cur) => cur ?? pick?.id ?? null);
        // 自動選到的也記到這個分頁上，之後別的分頁換專案不會影響它；名稱每次都回報，改過名的專案標題會跟上。
        if (pick) onProjectChangeRef.current?.(pick.id, pick.name);
      })
      .catch((e) => setToast(errText(e)));
    getTaskBoardConfig()
      .then((c) => mounted.current && setCap(c.max_concurrent))
      .catch(() => {});
    return () => {
      mounted.current = false;
    };
  }, []);

  // 連到 server（或中斷連線）時，專案清單會多出／少掉 server 的共用看板專案：畫布是開機時就掛上的，
  // 只載一次的話下拉選單永遠看不到它。後端在連線狀態改變與看板有變動時都會送 tasks-updated。
  useEffect(() => {
    let alive = true;
    const reload = () => {
      void listProjects()
        .then((ps) => alive && setProjects(ps.filter((p) => p.status === "ok")))
        .catch(() => {});
    };
    const unlisten = unlistenOnCleanup(onTasksUpdated(reload), "tasks-updated");
    return () => {
      alive = false;
      unlisten();
    };
  }, []);

  /** 在協作頁新增／開啟專案：成功後重讀清單並切到那個專案（跟下拉選單換專案同一套動作）。 */
  const [creatingProject, setCreatingProject] = useState(false);
  const switchToProject = async (id: string) => {
    const ps = (await listProjects()).filter((p) => p.status === "ok");
    if (!mounted.current) return;
    setProjects(ps);
    const picked = ps.find((p) => p.id === id);
    if (!picked) return;
    setProjectId(id);
    storeProject(id);
    onProjectChange?.(id, picked.name);
    setMerge({});
  };
  const openExistingProject = async () => {
    try {
      const picked = await openDialog({ filters: [{ name: "AITerm 專案", extensions: ["aitprj"] }] });
      if (typeof picked !== "string") return;
      await switchToProject(await openProject(picked));
    } catch (e) {
      setToast(errText(e));
    }
  };

  // 畫布上的 agents／tasks 目前屬於哪個專案（成功載入才記）。
  const loadedProject = useRef<string | null>(null);

  const refresh = useCallback(async () => {
    if (!projectId) return;
    try {
      const [a, ts] = await Promise.all([listAgents(projectId), listTasks(projectId)]);
      if (!mounted.current) return;
      setAgents(a);
      setTasks(ts);
    } catch (e) {
      if (mounted.current) setToast(errText(e));
    }
  }, [projectId]);

  // 載入＋訂閱寫在 effect 裡（而不是呼叫 refresh），setState 只發生在
  // 非同步回呼中；`alive` 擋掉切換專案後舊請求晚到的結果。
  useEffect(() => {
    if (!projectId) return;
    let alive = true;
    prevTasks.current = null;
    const load = () => {
      listDbQueries(projectId)
        .then((rows) => alive && setDbQueriesOf({ projectId, rows }))
        .catch(() => {});
      getReferences(projectId)
        .then((list) => alive && setRefsOf({ projectId, list }))
        .catch(() => {});
      listSchedules(projectId)
        .then((rows) => alive && setSchedulesOf({ projectId, rows }))
        .catch(() => {});
      projectRepo(projectId)
        .then((r) => alive && setProjRepoOf({ projectId, path: r?.path ?? null }))
        .catch(() => {});
      listSkillUses(projectId)
        .then((rows) => alive && setSkillUsesOf({ projectId, rows }))
        .catch(() => {});
      listReferenceReads(projectId)
        .then((rows) => alive && setRefReadsOf({ projectId, rows }))
        .catch(() => {});
      listCardMessages(projectId)
        .then((rows) => alive && setMessagesOf({ projectId, rows }))
        .catch(() => {});
      listFixChoices(projectId)
        .then((rows) => alive && setFixChoicesOf({ projectId, rows }))
        .catch(() => {});
      formationsState(projectId, formDefaultName.current)
        .then((state) => alive && setFormsOf({ projectId, state }))
        .catch(() => {});
      listRetiredAgents(projectId)
        .then((rows) => alive && setRetiredOf({ projectId, rows }))
        .catch(() => {});
      manualPauseState(projectId)
        .then((state) => alive && setPauseOf({ projectId, state }))
        .catch(() => {});
      Promise.all([listAgents(projectId), listTasks(projectId)])
        .then(([a, ts]) => {
          if (!alive) return;
          loadedProject.current = projectId;
          const fresh = diffPulses(prevTasks.current, ts, a);
          prevTasks.current = ts;
          setAgents(a);
          setTasks(ts);
          if (fresh.length) {
            setPulses((cur) => [...cur.filter((p) => !fresh.some((f) => f.key === p.key)), ...fresh]);
            window.setTimeout(() => setPulses((cur) => cur.filter((p) => !fresh.includes(p))), 1300);
          }
        })
        .catch((e) => {
          if (!alive) return;
          // 這個專案的資料載不到（例如連不上 server）：畫布上若還是上一個專案的節點，不能留著，
          // 否則看起來像這個專案的內容，拖動或編輯還會寫到錯的專案。同一專案的暫時失敗則保留現況。
          if (loadedProject.current !== projectId) {
            setAgents([]);
            setTasks([]);
          }
          setToast(errText(e));
        });
      listTokenUsage(projectId)
        .then((map) => alive && setUsageOf({ projectId, map }))
        .catch(() => {});
      getTokenBudget(projectId)
        .then((budget) => alive && setBudgetOf({ projectId, budget }))
        .catch(() => {});
      getProjectBrief(projectId)
        .then((b) => alive && setBriefOf({ projectId, set: !!b?.trim() }))
        .catch(() => {});
    };
    load();
    const unlisten = unlistenOnCleanup(onTasksUpdated(load), "tasks-updated");
    return () => {
      alive = false;
      unlisten();
    };
  }, [projectId]);

  // 收件匣：有新問題、回答、或卡片結束讓問題作廢時重抓；卡片狀態變了也重抓（可能有問題作廢）。
  useEffect(() => {
    let alive = true;
    const load = () => {
      listQuestions()
        .then((qs) => alive && setQuestions(qs))
        .catch(() => {});
    };
    load();
    const stopQ = unlistenOnCleanup(onQuestionsUpdated(load), "questions-updated");
    const stopT = unlistenOnCleanup(onTasksUpdated(load), "tasks-updated");
    return () => {
      alive = false;
      stopQ();
      stopT();
    };
  }, []);

  const doAnswer = async (q: QuestionView, answer: string) => {
    try {
      await answerQuestion(q.project_id, q.id, answer);
      setQuestions((cur) => cur.filter((x) => !(x.project_id === q.project_id && x.id === q.id)));
    } catch (e) {
      setToast(errText(e));
    }
  };

  // 查詢剛結束的那幾秒技能列還亮著，時鐘也要繼續走才會熄掉。
  const dbRecent =
    (dbQueriesOf?.rows ?? []).some((q) => q.finished_at === null || nowSecs - q.finished_at <= SKILL_LINGER_SECS) ||
    (skillUsesOf?.rows ?? []).some((u) => nowSecs - u.at <= SKILL_LINGER_SECS) ||
    refReads.some((r) => nowSecs - r.last_at <= SKILL_LINGER_SECS);
  const anyRunning = allTasks.some((x) => x.status === "running" && x.agent_id) || dbRecent;
  // 經過時間每秒更新——只在看得到、而且真的有東西在跑的時候。
  useEffect(() => {
    if (!isActive || !anyRunning) return;
    const h = window.setInterval(() => setNowSecs(Math.floor(Date.now() / 1000)), 1000);
    return () => window.clearInterval(h);
  }, [isActive, anyRunning]);
  // 執行中卡片的用量一直在長：看得到的時候每 15 秒重抓一次。
  useEffect(() => {
    if (!isActive || !anyRunning || !projectId) return;
    const h = window.setInterval(() => {
      listTokenUsage(projectId)
        .then((map) => setUsageOf({ projectId, map }))
        .catch(() => {});
    }, 15_000);
    return () => window.clearInterval(h);
  }, [isActive, anyRunning, projectId]);

  // 缺工具提示：切到協作頁時、視窗重新取得焦點時（使用者剛去終端機裝好回來）各查一次。
  // 查不出來（shell 逾時等）就不顯示，不拿猜的結果嚇人。
  const recheckTools = useCallback(async () => {
    setToolsBusy(true);
    try {
      setTools(await checkTools());
    } catch {
      setTools(null);
    } finally {
      setToolsBusy(false);
    }
  }, []);
  useEffect(() => {
    if (!isActive) return;
    // 自動檢查不轉「檢查中」：只有使用者按按鈕才需要那個回饋（也不在 effect 裡同步 setState）。
    const quiet = () => checkTools().then(setTools, () => setTools(null));
    void quiet();
    const onFocus = () => void quiet();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [isActive]);
  const missing = tools ? missingTools(tools, agents) : [];
  // server 編排跑完、等管理員核准的合併卡（只有共用專案會有）。
  const mergeCards = useMemo(() => allTasks.filter((c) => c.card_kind === "merge" && c.status === "planning").map((c) => ({ id: c.id, title: c.title })), [allTasks]);

  // 技能標籤要顯示連線名稱；設定框關掉後再讀一次（可能剛在資料庫頁改過名稱）。
  useEffect(() => {
    if (!isActive || dbSkillFor) return;
    let alive = true;
    // 共用專案的連線在 server 上（id 是 server 的），本機專案用這台電腦上的。
    (isShared ? listServerDbConns() : dbListConnections())
      .then(
        (c) =>
          alive &&
          setConnNames(
            Object.fromEntries(c.map((x) => [x.id, { name: x.name, sub: [x.db_type, x.database].filter(Boolean).join(" · ") }])),
          ),
      )
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [isActive, dbSkillFor, isShared]);
  // 系統連線技能的標籤顯示系統名稱；設定框關掉後再讀一次。
  useEffect(() => {
    if (!isActive || systemsSkillFor) return;
    let alive = true;
    // 共用專案的系統在 server 上（id 是 server 的），本機專案用這台電腦上的。
    (isShared ? listServerSystems() : systemsList())
      .then((l) => alive && setSystemNames(Object.fromEntries(l.map((x) => [x.id, x.name]))))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [isActive, systemsSkillFor, isShared]);
  const dbQueries = useMemo(() => (dbQueriesOf?.projectId === projectId ? dbQueriesOf.rows : []), [dbQueriesOf, projectId]);
  const references = useMemo(() => (refsOf?.projectId === projectId ? refsOf.list : []), [refsOf, projectId]);
  const schedules = useMemo(() => (schedulesOf?.projectId === projectId ? schedulesOf.rows : []), [schedulesOf, projectId]);
  const resources = useMemo(
    () => [...resourcesOf(agents, connNames), ...folderResources(references)],
    [agents, connNames, references],
  );
  const links = useMemo(() => [...accessLinks(dbQueries, nowSecs), ...folderLinks(refReads, nowSecs)], [dbQueries, refReads, nowSecs]);
  const usage = useMemo(() => (usageOf && usageOf.projectId === projectId ? usageOf.map : {}), [usageOf, projectId]);
  const projectUsage = useMemo(() => sumUsage(allTasks, usage), [allTasks, usage]);

  useEffect(() => {
    if (!toast) return;
    const h = window.setTimeout(() => setToast(null), 3500);
    return () => window.clearTimeout(h);
  }, [toast]);

  // 「前往分頁」找不到分頁（已經被關掉）：TerminalApp 會丟這個事件，這裡說明白。
  useEffect(() => {
    const onMissing = () => setToast(t.ac_tab_gone);
    window.addEventListener("aiterm:focus-tab-missing", onMissing);
    return () => window.removeEventListener("aiterm:focus-tab-missing", onMissing);
  }, [t]);

  const run = useCallback(
    async (fn: () => Promise<unknown>) => {
      try {
        await fn();
      } catch (e) {
        setToast(errText(e));
      }
      void refresh();
    },
    [refresh],
  );

  // 上手清單：在任何專案看到某一步完成就記下（只增不減）。
  const observed = useMemo(() => observedSteps(agents, tasks), [agents, tasks]);
  const guideDone = useMemo(() => withObserved(guide, observed), [guide, observed]);
  useEffect(() => {
    if (guideDone !== guide) saveGuide(guideDone);
  }, [guideDone, guide]);
  // 第一次打開（有專案、分頁在前景）自動跑一次導覽；之後只有從「?」重看。
  const showTour = isActive && (touring || (!!projectId && !guide.tourSeen));
  const endTour = () => {
    setTouring(false);
    updateGuide((g) => (g.tourSeen ? g : { ...g, tourSeen: true }));
  };
  const hint = useMemo(() => {
    const reviewer = agents.some((a) => a.kind === "reviewer");
    const attentionOwners = tasks
      .filter((c) => c.card_kind === "work" && c.agent_id && deriveModuleState(c, tasks, reviewer) === "attention")
      .map((c) => c.agent_id as string);
    const openQuestions = questions.filter((q) => q.project_id === projectId).length;
    return contextHint(agents, tasks, { openQuestions, attentionOwners });
  }, [agents, tasks, questions, projectId]);
  /** 這次畫面關掉的「卡住」提示（不記進進度：下次狀況再發生要再提醒）。 */
  const [dismissedStuck, setDismissedStuck] = useState<string[]>([]);
  const hintKey = hint ? `${hint.id}:${hint.occurrence ?? ""}` : "";
  const hintDismissed =
    !!hint && (STUCK_HINTS.includes(hint.id) ? dismissedStuck.includes(hintKey) : guide.dismissedHints.includes(hint.id));

  const library = useMemo(
    () =>
      tasks
        .filter((x) => x.status === "planning" && !x.agent_id && x.card_kind === "work")
        .sort((a, b) => a.sort_order - b.sort_order),
    [tasks],
  );
  const cardsOf = useCallback(
    (agentId: string) => tasks.filter((x) => x.agent_id === agentId),
    [tasks],
  );
  const retired = useMemo(() => (retiredOf?.projectId === projectId ? retiredOf.rows : []), [retiredOf, projectId]);
  // 換過編制或刪掉的 Agent 不在桌布上了，歷史裡還是要看得出是誰。
  const agentName = useCallback(
    (id: string | null) => agents.find((a) => a.id === id)?.name ?? retired.find((a) => a.id === id)?.name ?? "?",
    [agents, retired],
  );
  const agentKind = useCallback(
    (id: string | null): AgentKind | undefined => agents.find((a) => a.id === id)?.kind ?? retired.find((a) => a.id === id)?.kind,
    [agents, retired],
  );

  const activityAll = useMemo(() => {
    const ev: { at: number; text: string; kind: "start" | "ok" | "bad" | "dispatch"; role?: AgentKind; msg?: true }[] = [];
    const titleOf = (id: string) => tasks.find((x) => x.id === id)?.title;
    for (const c of tasks) {
      if (!c.agent_id) continue;
      const who = agentName(c.agent_id);
      const role = agentKind(c.agent_id);
      const first = ev.length;
      const title = localizedCardTitle(c, t);
      // 派工過程（由系統決定，見 docs/superpowers/specs/2026-10-16-agent-task-dependencies-design.md §7）。
      if (c.from_spec && c.card_kind === "work") {
        // created_at 是 SQLite 的 datetime('now')：UTC、沒有時區標記。
        const created = Date.parse(`${c.created_at.replace(" ", "T")}Z`) / 1000;
        if (Number.isFinite(created)) {
          ev.push({ at: created, text: t.ac_log_dispatched(title, agentName(c.assigned_from ?? c.agent_id)), kind: "dispatch" });
        }
      }
      if (c.assigned_from && c.assigned_at) {
        ev.push({ at: c.assigned_at, text: t.ac_log_reassigned(title, agentName(c.assigned_from), who), kind: "dispatch" });
      }
      const merged = idList(c.premerged).map(titleOf).filter((x): x is string => !!x);
      if (merged.length && c.dispatched_at) {
        ev.push({ at: c.dispatched_at, text: t.ac_log_premerged(merged.join("、"), who), kind: "dispatch" });
      }
      if (c.dispatched_at) ev.push({ at: c.dispatched_at, text: t.ac_log_started(who, title), kind: "start" });
      if (c.finished_at)
        ev.push(
          c.outcome === "success"
            ? { at: c.finished_at, text: t.ac_log_finished(who, title), kind: "ok" }
            : { at: c.finished_at, text: t.ac_log_failed(who, title), kind: "bad" },
        );
      for (let i = first; i < ev.length; i++) ev[i].role = role;
    }
    // 自訂技能：讀了哪個技能。
    for (const u of skillUsesOf?.projectId === projectId ? skillUsesOf.rows : []) {
      const role = agentKind(u.agent_id);
      ev.push({ at: u.at, text: t.ac_log_skill_used(agentName(u.agent_id), u.skill), kind: "dispatch", role });
    }
    // 參考資料：每張卡每個資料夾一行（不逐檔記），時間是最後一次讀。
    for (const r of refReads) {
      const folder = r.ref_path.split(/[\\/]/).filter(Boolean).pop() ?? r.ref_path;
      ev.push({ at: r.last_at, text: t.ac_log_ref_read(agentName(r.agent_id), folder, r.reads), kind: "dispatch", role: agentKind(r.agent_id) });
    }
    // 補充一句與 Agent 之間的傳訊：話很長時只留開頭，完整內容在對方的對話裡。
    const clip = (s: string) => (s.length > MSG_LOG_CHARS ? `${s.slice(0, MSG_LOG_CHARS)}…` : s);
    for (const m of messages) {
      const to = m.to_agent ? agentName(m.to_agent) : "";
      if (m.kind === "tell" && m.from_agent) {
        ev.push({ at: m.at, text: t.ac_log_tell(agentName(m.from_agent), to, clip(m.text)), kind: "dispatch", role: agentKind(m.from_agent), msg: true });
      } else {
        ev.push({ at: m.at, text: t.ac_log_nudge(to, clip(m.text)), kind: "dispatch", role: agentKind(m.to_agent), msg: true });
      }
    }
    // 資料庫技能的查詢：活動記錄顯示完整 SQL。
    for (const q of dbQueries) {
      const who = agentName(q.agent_id);
      const role = agentKind(q.agent_id);
      const sql = q.sql.replace(/\s+/g, " ").trim();
      if (q.decision === "pending" && q.finished_at === null) {
        ev.push({ at: q.started_at, text: t.ac_log_db_pending(who, q.connection_name, sql), kind: "dispatch", role });
      } else if (q.decision === "denied") {
        ev.push({ at: q.started_at, text: t.ac_log_db_denied(who, q.connection_name, sql, q.error ?? ""), kind: "bad", role });
      } else if (q.finished_at === null) {
        ev.push({ at: q.started_at, text: t.ac_log_db_running(who, q.connection_name, sql), kind: "start", role });
      } else if (q.error) {
        ev.push({ at: q.finished_at, text: t.ac_log_db_failed(who, q.connection_name, sql, q.error), kind: "bad", role });
      } else {
        const secs = ((q.ms ?? 0) / 1000).toFixed(1);
        ev.push({ at: q.finished_at, text: t.ac_log_db_query(who, q.connection_name, sql, q.rows, secs), kind: "ok", role });
      }
    }
    for (const l of forms?.log ?? []) {
      ev.push({ at: l.at, text: t.ac_log_formation(l.from_name, l.to_name), kind: "dispatch" });
    }
    // 不在這裡截斷：「訊息」檢視要從全部事件裡挑，先截 40 筆的話訊息會被後面的卡片事件擠掉。
    return ev.sort((a, b) => b.at - a.at);
  }, [tasks, agentName, agentKind, dbQueries, skillUsesOf, refReads, messages, projectId, forms, t]);

  // 活動記錄只留最新 40 筆；「訊息」只看補充與傳訊（各自取最新 40 筆）。
  const [logFilter, setLogFilter] = useState<"all" | "msg">("all");
  const activity = useMemo(() => activityAll.slice(0, 40), [activityAll]);
  const shownLog = useMemo(() => (logFilter === "msg" ? activityAll.filter((e) => e.msg).slice(0, 40) : activity), [logFilter, activityAll, activity]);

  // ── 拖曳 ───────────────────────────────────────────────────────────────

  const canvasPoint = (clientX: number, clientY: number) => {
    const el = canvasRef.current;
    if (!el) return { x: 0, y: 0 };
    const r = el.getBoundingClientRect();
    const z = zoomRef.current;
    return { x: (clientX - r.left + el.scrollLeft) / z, y: (clientY - r.top + el.scrollTop) / z };
  };

  const beginDrag = (e: ReactMouseEvent, kind: DragKind, id: string | null) => {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest("button") && kind === "agent") return;
    e.preventDefault();
    let offX = 0;
    let offY = 0;
    if (kind === "agent" && id) {
      const a = agents.find((x) => x.id === id);
      const p = canvasPoint(e.clientX, e.clientY);
      offX = p.x - (a?.canvas_x ?? 0);
      offY = p.y - (a?.canvas_y ?? 0);
    }
    dragRef.current = { kind, id, startX: e.clientX, startY: e.clientY, started: false, offX, offY };
  };

  useEffect(() => {
    const onMove = (e: MouseEvent) => {
      const d = dragRef.current;
      if (!d) return;
      if (!d.started) {
        if (Math.hypot(e.clientX - d.startX, e.clientY - d.startY) < DRAG_THRESHOLD_PX) return;
        d.started = true;
      }
      if (d.kind === "agent" && d.id) {
        const p = canvasPoint(e.clientX, e.clientY);
        setMovePos({ id: d.id, x: Math.max(0, p.x - d.offX), y: Math.max(0, p.y - d.offY) });
        return;
      }
      // 幽靈只在開始拖的那一下進 state；之後直接改 DOM 位置。落點沒變也不重畫（整張桌布很大，
      // 每次 mousemove 都重畫會讓拖曳與放開時一頓一頓的）。
      if (ghostShownRef.current && ghostElRef.current) {
        ghostElRef.current.style.transform = `translate(${e.clientX + 10}px, ${e.clientY + 10}px)`;
      } else {
        ghostShownRef.current = true;
        setGhost({ kind: d.kind, id: d.id, x: e.clientX, y: e.clientY });
      }
      const next = hitTest(e.clientX, e.clientY);
      setHover((prev) => (JSON.stringify(prev) === JSON.stringify(next) ? prev : next));
    };
    const onUp = (e: MouseEvent) => {
      const d = dragRef.current;
      dragRef.current = null;
      ghostShownRef.current = false;
      setGhost(null);
      setHover(null);
      if (!d || !d.started || !projectId) return;
      if (d.kind === "agent" && d.id) {
        const a = agents.find((x) => x.id === d.id);
        const p = canvasPoint(e.clientX, e.clientY);
        const x = Math.max(0, p.x - d.offX);
        const y = Math.max(0, p.y - d.offY);
        if (a) {
          // 先在畫面上停在新位置，寫回完成後 refresh 會帶回同一個值。
          setAgents((prev) => prev.map((g) => (g.id === a.id ? { ...g, canvas_x: x, canvas_y: y } : g)));
          void run(() =>
            updateAgent(projectId, { id: a.id, name: a.name, role: a.role, prompt_prefix: a.prompt_prefix, canvas_x: x, canvas_y: y }),
          );
        }
        setMovePos(null);
        return;
      }
      const target = hitTest(e.clientX, e.clientY);
      if (d.kind === "skill") {
        const a = target?.kind === "agent" ? agents.find((x) => x.id === target.agentId) : undefined;
        if (a && d.id === "custom") setCustomSkillsFor(a);
        else if (a && d.id === "systems") setSystemsSkillFor(a);
        else if (a) setDbSkillFor(a);
        else setToast(t.ac_skill_only_agent);
        return;
      }
      if (d.kind === "pool" && d.id === "schedule" && target?.kind === "agent") {
        // 放在角色方塊上：設定框的角色直接指定那一位（只有工程師與驗收者能被定時叫起）。
        const a = agents.find((x) => x.id === target.agentId);
        if (a && (a.kind === "coder" || a.kind === "verifier")) setSchedDialog({ initial: null, agentId: a.id });
        else setToast(t.sched_drop_only_worker);
        return;
      }
      if (d.kind === "pool") {
        if (target?.kind !== "canvas") return;
        const p = canvasPoint(e.clientX, e.clientY);
        if (d.id === "schedule") {
          setSchedDialog({ initial: null, pos: { x: Math.max(8, p.x - SCHEDULE_NODE_W / 2), y: Math.max(8, p.y - 24) } });
          return;
        }
        setConfig({ kind: (d.id ?? "coder") as AgentKind, agent: null, x: Math.max(8, p.x - 120), y: Math.max(8, p.y - 24) });
        return;
      }
      if (d.kind === "module" && d.id) {
        const card = tasks.find((x) => x.id === d.id);
        if (!card) return;
        if (target?.kind === "agent" && target.agentId) {
          const a = agents.find((x) => x.id === target.agentId);
          if (!a || a.kind !== "coder") {
            setToast(t.ac_only_coder);
            return;
          }
          if (card.agent_id === a.id) return;
          void run(() => assignAgent(projectId, card.id, a.id));
        } else if (target?.kind === "library" && card.agent_id) {
          void run(() => assignAgent(projectId, card.id, null));
        }
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [agents, tasks, projectId, run, t]);

  // ── 動作 ───────────────────────────────────────────────────────────────

  const submitConfig = async (v: AgentConfigValues) => {
    if (!projectId || !config) return;
    if (config.agent) {
      const a = config.agent;
      await updateAgent(projectId, {
        id: a.id,
        name: v.name,
        role: v.role,
        prompt_prefix: v.prompt_prefix,
        canvas_x: a.canvas_x,
        canvas_y: a.canvas_y,
        produces_spec: v.produces_spec,
        model: v.model,
        cli: v.cli,
      });
    } else {
      await createAgent(projectId, {
        kind: config.kind,
        name: v.name,
        role: v.role,
        prompt_prefix: v.prompt_prefix,
        project_dir: v.project_dir,
        canvas_x: config.x,
        canvas_y: config.y,
        produces_spec: v.produces_spec,
        model: v.model,
        cli: v.cli,
      });
    }
    setConfig(null);
    void refresh();
  };

  const removeAgent = async (a: AgentRow) => {
    if (!projectId) return;
    // window.confirm 在 Tauri webview 裡沒有實作，要用 plugin-dialog。
    const ok = await confirm(t.ac_delete_confirm(a.name), { kind: "warning" });
    if (!ok) return;
    void run(() => deleteAgent(projectId, a.id));
  };

  /** 清空團隊：確認後移除全部 Agent（有人在執行時後端會拒絕並說出是誰）。 */
  const clearTeam = async () => {
    if (!projectId || agents.length === 0) return;
    const ok = await confirm(t.ac_clear_team_confirm(agents.length), { kind: "warning" });
    if (!ok) return;
    void run(() => deleteAllAgents(projectId));
  };

  /** 切換編制；有人在工作時問要不要做完後再換。 */
  const doSwitchFormation = async (id: string) => {
    if (!projectId) return;
    const o = await switchFormation(projectId, id);
    if (o.status === "busy") {
      const ok = await confirm(t.ac_form_busy_confirm(o.names.join("、")), { kind: "warning" });
      if (ok) await requestFormationSwitch(projectId, id);
    }
  };

  const describeMerge = (o: MergeOutcome): { text: string; conflict: boolean } => {
    switch (o.status) {
      case "merged":
      case "merged_but_not_cleaned":
        return { text: t.ac_merge_done, conflict: false };
      case "conflict":
        return { text: t.ac_merge_conflict(o.files.length), conflict: true };
      case "blocked":
        return {
          text: o.reason === "dirty_base" ? t.ac_merge_blocked_dirty : t.ac_merge_blocked_in_progress,
          conflict: o.reason === "merge_in_progress",
        };
    }
  };

  const doMerge = (a: AgentRow) => {
    if (!projectId) return;
    void run(async () => {
      const o = await mergeAgent(projectId, a.id);
      setMerge((m) => ({ ...m, [a.id]: describeMerge(o) }));
    });
  };

  const doAbortMerge = (a: AgentRow) => {
    if (!projectId) return;
    void run(async () => {
      await abortAgentMerge(projectId, a.id);
      setMerge((m) => {
        const next = { ...m };
        delete next[a.id];
        return next;
      });
    });
  };

  const markDone = async (taskId: string) => {
    if (!projectId) return;
    // window.confirm 在 Tauri webview 裡沒有實作，要用 plugin-dialog。
    if (!(await confirm(t.board_mark_done_confirm))) return;
    void run(() => markTaskDone(projectId, taskId));
  };

  // 已完成的模組「接著談」：後端算出接回原本 Claude session 的指令，這裡請終端機頁開新分頁執行。
  // 不能接的原因由後端說明，顯示在提示列。
  const continueModuleChat = async (moduleId: string) => {
    if (!projectId) return;
    try {
      const plan = await continueChat(projectId, moduleId);
      // 前端自己開終端機再執行指令（跟使用者自己打 claude 一樣），不由後端先開分頁。
      window.dispatchEvent(new CustomEvent("aiterm:open-terminal", { detail: { cwd: plan.dir, command: plan.line } }));
    } catch (e) {
      setToast(errText(e));
    }
  };

  // 執行中的卡「補充一句」：失敗時顯示後端說明的原因，並把例外丟回輸入框（它會保留輸入）。
  const nudgeRunning = async (taskId: string, message: string) => {
    if (!projectId) return;
    try {
      await nudgeTask(projectId, taskId, message);
      setToast(t.ac_nudge_sent);
      // 剛補充的那句要馬上出現在活動記錄（後端不會為這件事發 tasks-updated）。
      listCardMessages(projectId)
        .then((rows) => setMessagesOf({ projectId, rows }))
        .catch(() => {});
    } catch (e) {
      setToast(errText(e));
      throw e;
    }
  };

  // 選修正方式：後端會發 tasks-updated 讓畫面重載；這裡也立刻重查，選擇列才不會多停一拍。
  const chooseFixMode = async (moduleId: string, mode: FixMode, remember: boolean) => {
    if (!projectId) return;
    await chooseFix(projectId, moduleId, mode, remember);
    listFixChoices(projectId)
      .then((rows) => setFixChoicesOf({ projectId, rows }))
      .catch(() => {});
    void refresh();
  };

  const openTab = (tabId: string) => {
    window.dispatchEvent(new CustomEvent("aiterm:focus-tab", { detail: { tabId } }));
  };

  const dropStateFor = (a: AgentRow): "ok" | "bad" | null => {
    if (ghost?.kind === "pool" && ghost.id === "schedule" && hover?.kind === "agent" && hover.agentId === a.id) {
      return a.kind === "coder" || a.kind === "verifier" ? "ok" : "bad";
    }
    if (ghost?.kind === "skill" && hover?.kind === "agent" && hover.agentId === a.id) return "ok";
    if (!ghost || ghost.kind !== "module" || hover?.kind !== "agent" || hover.agentId !== a.id) return null;
    return a.kind === "coder" ? "ok" : "bad";
  };

  // 有卡片、而且全部都已結束（沒有計畫中、排隊或執行中的）：沒有東西可暫停，「全部暫停」不顯示。
  const allFinished = allTasks.length > 0 && allTasks.every((x) => x.status === "done");
  const ghostCard = ghost?.kind === "module" ? tasks.find((x) => x.id === ghost.id) : undefined;
  const coderIds = useMemo(() => new Set(agents.filter((a) => a.kind === "coder").map((a) => a.id)), [agents]);
  const hasReviewer = agents.some((a) => a.kind === "reviewer");
  const shownAgents = agents.map((a) => (movePos?.id === a.id ? { ...a, canvas_x: movePos.x, canvas_y: movePos.y } : a));
  const edges = computeEdges(agents);
  const active = edgeActivity(edges, agents, tasks);
  const placed = (k: AgentKind) => agents.some((a) => a.kind === k);
  const poolLabel = (k: AgentKind) =>
    ({ coder: t.ac_coder, reviewer: t.ac_reviewer, orchestrator: t.ac_orchestrator, verifier: t.ac_verifier })[k];
  const transcriptCard = transcriptFor ? allTasks.find((x) => x.id === transcriptFor) : undefined;
  const verifyCard = verifyFor ? allTasks.find((x) => x.id === verifyFor) : undefined;
  const defaultName = (k: AgentKind) =>
    k === "coder" ? `${t.ac_coder}${agents.filter((a) => a.kind === "coder").length + 1}` : poolLabel(k);

  // ── 縮放與「全部顯示」 ───────────────────────────────────────────────────

  /** 節點與資源區在桌布座標裡的外框（尺寸從 DOM 量，量不到用估計值）。 */
  const nodeBounds = useCallback(() => {
    const root = canvasRef.current;
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const a of agents) {
      const el = root?.querySelector<HTMLElement>(`[data-agent-id="${a.id}"]`);
      minX = Math.min(minX, a.canvas_x);
      minY = Math.min(minY, a.canvas_y);
      maxX = Math.max(maxX, a.canvas_x + (el?.offsetWidth || NODE_W));
      maxY = Math.max(maxY, a.canvas_y + (el?.offsetHeight || NODE_H));
    }
    // 定時器節點也要看得到（自動排列後它在最左一欄）。
    for (const sch of schedules) {
      const el = root?.querySelector<HTMLElement>(`[data-schedule-id="${sch.id}"]`);
      const p = storedSchedulePos(sch, agents.find((g) => g.id === sch.agent_id));
      minX = Math.min(minX, p.x);
      minY = Math.min(minY, p.y);
      maxX = Math.max(maxX, p.x + (el?.offsetWidth || SCHEDULE_NODE_W));
      maxY = Math.max(maxY, p.y + (el?.offsetHeight || SCHEDULE_NODE_H));
    }
    // 資源區在最下面一排卡片的下方（左緣跟卡片對齊），它的右緣與底端也要看得到。
    if (resources.length > 0) {
      maxX = Math.max(maxX, railExtent.right);
      maxY = Math.max(maxY, railExtent.bottom);
    }
    return { minX, minY, maxX, maxY };
  }, [agents, schedules, resources.length, railExtent]);

  /** 縮放並捲動到所有節點都看得到。畫面還沒有尺寸（分頁隱藏中）時回 false。 */
  const fitToView = useCallback((): boolean => {
    const el = canvasRef.current;
    if (!el || agents.length === 0 || !el.clientWidth || !el.clientHeight) return false;
    const { minX, minY, maxX, maxY } = nodeBounds();
    const pad = 32;
    const z = clampZoom(
      Math.min(1, (el.clientWidth - pad * 2) / (maxX - minX), (el.clientHeight - pad * 2) / (maxY - minY)),
    );
    // 把節點群的中心放到畫面中心。
    zoomAnchor.current = {
      wx: (minX + maxX) / 2,
      wy: (minY + maxY) / 2,
      vx: el.clientWidth / 2,
      vy: el.clientHeight / 2,
    };
    setZoom(z);
    return true;
  }, [agents.length, nodeBounds]);

  // 自動排列：位置先套到畫面上、逐一寫回；排完之後（下一次 render 量得到新位置）再全部顯示。
  const [fitAfterArrange, setFitAfterArrange] = useState(0);
  const arrange = useCallback(() => {
    if (!projectId) return;
    const root = canvasRef.current;
    const pos = autoLayout([
      ...agents.map((a) => {
        const el = root?.querySelector<HTMLElement>(`[data-agent-id="${a.id}"]`);
        return { id: a.id, kind: a.kind, spec: a.produces_spec, x: a.canvas_x, y: a.canvas_y, w: el?.offsetWidth || NODE_W, h: el?.offsetHeight || NODE_H };
      }),
      // 定時器也一起排：不然它留在舊位置，會被排好的角色蓋住。
      ...schedules.map((sch) => {
        const el = root?.querySelector<HTMLElement>(`[data-schedule-id="${sch.id}"]`);
        const p = storedSchedulePos(sch, agents.find((g) => g.id === sch.agent_id));
        return { id: `sched:${sch.id}`, kind: "schedule" as const, targetId: sch.agent_id, x: p.x, y: p.y, w: el?.offsetWidth || SCHEDULE_NODE_W, h: el?.offsetHeight || SCHEDULE_NODE_H };
      }),
    ]);
    const moved = agents.filter((a) => {
      const p = pos.get(a.id);
      return p && (p.x !== a.canvas_x || p.y !== a.canvas_y);
    });
    setAgents((prev) => prev.map((g) => ({ ...g, canvas_x: pos.get(g.id)?.x ?? g.canvas_x, canvas_y: pos.get(g.id)?.y ?? g.canvas_y })));
    setFitAfterArrange((n) => n + 1);
    const schedMoved = schedules.filter((sch) => pos.has(`sched:${sch.id}`));
    if (schedMoved.length > 0) {
      setSchedulesOf((prev) =>
        prev && prev.projectId === projectId
          ? {
              ...prev,
              rows: prev.rows.map((r) => {
                const p = pos.get(`sched:${r.id}`);
                return p ? { ...r, canvas_x: p.x, canvas_y: p.y } : r;
              }),
            }
          : prev,
      );
    }
    if (moved.length === 0 && schedMoved.length === 0) return;
    void run(() =>
      Promise.all([
        ...moved.map((a) => {
          const p = pos.get(a.id)!;
          return updateAgent(projectId, { id: a.id, name: a.name, role: a.role, prompt_prefix: a.prompt_prefix, canvas_x: p.x, canvas_y: p.y });
        }),
        ...schedMoved.map((sch) => {
          const p = pos.get(`sched:${sch.id}`)!;
          return saveSchedule(projectId, sch.id, {
            name: sch.name,
            agent_id: sch.agent_id,
            instruction: sch.instruction,
            schedule_kind: sch.schedule_kind,
            spec: parseSpec(sch.schedule_json),
            failures_count_as_failed: sch.failures_count_as_failed,
            canvas_x: p.x,
            canvas_y: p.y,
          });
        }),
      ]),
    );
  }, [agents, schedules, projectId, run]);
  useEffect(() => {
    if (fitAfterArrange) fitToView();
    // 只在按了自動排列之後做一次，fitToView 本身變了不重做。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fitAfterArrange]);

  /** 以畫面上的 (vx, vy) 為中心縮放。 */
  const zoomAround = useCallback((next: number, vx?: number, vy?: number) => {
    const el = canvasRef.current;
    if (!el) return;
    const z = zoomRef.current;
    const cx = vx ?? el.clientWidth / 2;
    const cy = vy ?? el.clientHeight / 2;
    zoomAnchor.current = { wx: (el.scrollLeft + cx) / z, wy: (el.scrollTop + cy) / z, vx: cx, vy: cy };
    setZoom(clampZoom(next));
  }, []);

  // 縮放後依錨點捲動。每次 zoom 改變都要套用，即使值沒變（全部顯示也要捲到位）。
  useLayoutEffect(() => {
    const el = canvasRef.current;
    const a = zoomAnchor.current;
    if (!el || !a) return;
    zoomAnchor.current = null;
    el.scrollLeft = Math.max(0, a.wx * zoom - a.vx);
    el.scrollTop = Math.max(0, a.wy * zoom - a.vy);
  });

  // 每個專案打開時自動全部顯示一次。分頁隱藏時畫面沒有尺寸，等看得到再做。
  useEffect(() => {
    if (!projectId || !isActive || agents.length === 0 || fittedFor.current === projectId) return;
    const h = window.requestAnimationFrame(() => {
      if (fitToView()) fittedFor.current = projectId;
    });
    return () => window.cancelAnimationFrame(h);
  }, [projectId, isActive, agents.length, fitToView]);

  // Ctrl／Cmd＋滾輪（含觸控板捏合）縮放。React 的 onWheel 是 passive，擋不掉頁面縮放，所以自己掛。
  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      zoomAround(zoomRef.current * Math.exp(-e.deltaY * 0.01), e.clientX - r.left, e.clientY - r.top);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [zoomAround, projects]);

  /** 定時器節點預設放在目標角色左邊（不讓它超出畫布左緣）；沒有目標時放左上。 */
  const schedulePos = (s: ScheduleView, target?: AgentRow) => {
    if (schedMove?.id === s.id) return { x: schedMove.x, y: schedMove.y };
    return storedSchedulePos(s, target);
  };

  /** 拖定時器節點：位置存在排程自己的 canvas_x／canvas_y，放開才寫回。 */
  const beginScheduleDrag = (e: ReactMouseEvent, sch: ScheduleView, from: { x: number; y: number }) => {
    if (e.button !== 0 || !projectId) return;
    e.preventDefault();
    const start = canvasPoint(e.clientX, e.clientY);
    const offX = start.x - from.x;
    const offY = start.y - from.y;
    const sx = e.clientX;
    const sy = e.clientY;
    let moved = false;
    const at = (ev: MouseEvent) => {
      const p = canvasPoint(ev.clientX, ev.clientY);
      return { x: Math.max(0, p.x - offX), y: Math.max(0, p.y - offY) };
    };
    const onMove = (ev: MouseEvent) => {
      if (!moved && Math.hypot(ev.clientX - sx, ev.clientY - sy) < DRAG_THRESHOLD_PX) return;
      moved = true;
      setSchedMove({ id: sch.id, ...at(ev) });
    };
    const onUp = (ev: MouseEvent) => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      if (!moved) return;
      schedDraggedRef.current = true;
      setTimeout(() => (schedDraggedRef.current = false), 0);
      const pos = at(ev);
      void saveSchedule(projectId, sch.id, {
        name: sch.name,
        agent_id: sch.agent_id,
        instruction: sch.instruction,
        schedule_kind: sch.schedule_kind,
        spec: parseSpec(sch.schedule_json),
        failures_count_as_failed: sch.failures_count_as_failed,
        canvas_x: pos.x,
        canvas_y: pos.y,
      })
        .then(() => refresh())
        .catch((err) => setToast(String(err)))
        .finally(() => setSchedMove(null));
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const world = useMemo(() => {
    let w = 0;
    let h = 0;
    for (const a of shownAgents) {
      w = Math.max(w, a.canvas_x + NODE_W);
      h = Math.max(h, a.canvas_y + NODE_H);
    }
    return { w: Math.max(w, railExtent.right) + WORLD_MARGIN, h: Math.max(h, railExtent.bottom) + WORLD_MARGIN };
  }, [shownAgents, railExtent]);

  const movedDirs = useMissingRepoDirs(agents);
  const openRefs = useCallback(() => setRefsOpen(true), []);
  /** 資源區膠囊上的 ×：確認後移除。下一張派出去的卡才生效。 */
  const removeFolder = async (path: string, name: string) => {
    if (!projectId || !(await confirm(t.ac_refs_remove_confirm(name), { kind: "warning" }))) return;
    try {
      const saved = await setReferences(projectId, references.filter((r) => r.path !== path));
      setRefsOf({ projectId, list: saved });
    } catch (e) {
      setToast(errText(e));
    }
  };
  const summary = useMemo(() => projectSummary(agents, plainTasks), [agents, plainTasks]);
  // 收尾卡：全部完成才有。以最後一張卡的結束時間當 key，之後又有新工作完成會再出現一次。
  const [doneDismissed, setDoneDismissed] = useState<string | null>(null);
  const doneInfo = useMemo(() => {
    if (summary.kind !== "in_repo" && summary.kind !== "integrated" && summary.kind !== "all_passed") return null;
    const key = `${projectId}:${plainTasks.reduce((m, c) => Math.max(m, c.finished_at ?? 0), 0)}`;
    const outputs = plainTasks.filter((c) => c.card_kind === "work" && c.status === "done" && c.provides).slice(0, 5);
    const verify = plainTasks
      .filter((c) => c.card_kind === "verify" && c.status === "done" && c.verdict === "pass")
      .sort((a, b) => (b.finished_at ?? 0) - (a.finished_at ?? 0))[0];
    return { key, outputs, verify };
  }, [summary, plainTasks, projectId]);
  const hasOrchestrator = agents.some((a) => a.kind === "orchestrator");
  const hasVerifier = agents.some((a) => a.kind === "verifier");

  // ── 活動記錄拖曳調整高度 ──────────────────────────────────────────────────
  const beginLogResize = (e: ReactMouseEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const startY = e.clientY;
    const startH = layout.logHeight;
    const max = Math.max(80, Math.round(window.innerHeight * 0.6));
    let h = startH;
    const onMove = (ev: MouseEvent) => {
      h = Math.min(max, Math.max(60, startH + (startY - ev.clientY)));
      setLayoutState((cur) => ({ ...cur, logHeight: h }));
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      setLayout({ logHeight: h });
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const summaryLine = (sm: ProjectSummary): { text: string; tone: "ok" | "bad" | "muted" } | null => {
    switch (sm.kind) {
      case "none":
        return null;
      case "working":
        return {
          text: t.ac_sum_working(sm.passed, sm.total) + (sm.attention ? ` · ${t.ac_attention_count(sm.attention)}` : ""),
          tone: sm.attention ? "bad" : "muted",
        };
      case "all_passed":
        return { text: `✓ ${t.ac_sum_all_passed(sm.total)}`, tone: "ok" };
      case "merging":
        return { text: t.ac_sum_merging(sm.total), tone: "muted" };
      case "integrated":
        return { text: `✓ ${t.ac_sum_integrated(sm.total)}`, tone: "ok" };
      case "in_repo":
        return { text: `✓ ${t.ac_sum_in_repo(sm.total)}`, tone: "ok" };
      case "verifying":
        return { text: t.ac_sum_verifying(sm.total), tone: "muted" };
      case "verify_failed":
        return { text: t.ac_sum_verify_failed(sm.items), tone: "bad" };
      case "verify_attention":
        return { text: `⚠ ${t.ac_sum_verify_attention}`, tone: "bad" };
      case "repo_pending": {
        const why = {
          repo_dirty: t.ac_repo_why_dirty,
          repo_merge_in_progress: t.ac_repo_why_in_progress,
          repo_diverged: t.ac_repo_why_diverged,
        }[sm.reason];
        return { text: t.ac_sum_repo_pending(sm.total, why), tone: "bad" };
      }
    }
  };
  // 在等你的 Agent：停下來等回覆的、與執行中的互動卡（要你手動完成）。
  const waitingYou = allTasks.filter((c) => c.status === "running" && c.agent_id && (c.reply_wait_at || c.interactive)).length;
  const baseLine = summaryLine(summary);
  const sumLine = waitingYou
    ? { text: [baseLine?.text, t.ac_sum_waiting_you(waitingYou)].filter(Boolean).join(" · "), tone: "bad" as const }
    : baseLine;

  const showOrders = ordersVisible(orderSettings, orders);

  // ── 畫面 ───────────────────────────────────────────────────────────────

  const projectButtons = (
    <>
        <button
          type="button"
          className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm"
          data-testid="ac-proj-new"
          title={t.proj_new}
          onClick={() => setCreatingProject(true)}
        >
          ＋ {t.proj_new}
        </button>
        <button
          type="button"
          className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm"
          data-testid="ac-proj-open"
          title={t.proj_open_existing}
          onClick={() => void openExistingProject()}
        >
          {t.proj_open_existing}
        </button>
    </>
  );
  const createProjectDialog = creatingProject ? (
        <ProjectCreateDialog
          onClose={() => setCreatingProject(false)}
          onCreated={(id) => {
            setCreatingProject(false);
            void switchToProject(id).catch((e) => setToast(errText(e)));
          }}
        />
      ) : null;

  if (projects !== null && projects.length === 0) {
    return (
      <div className="task-board agent-canvas" style={{ gridTemplateRows: "auto minmax(0, 1fr)" }}>
        {/* 新電腦第一次打開還沒有專案，缺工具的提示也要在這裡就看得到。 */}
        {tools && missing.length > 0 ? (
          <ToolsBanner check={tools} missing={missing} busy={toolsBusy} onRecheck={() => void recheckTools()} />
        ) : (
          <span />
        )}
        <div className="ac-empty-state">
          <p>{t.ac_no_projects}</p>
          <div className="ac-empty-actions">{projectButtons}</div>
        </div>
        {createProjectDialog}
      </div>
    );
  }

  return (
    <div
      className="task-board agent-canvas"
      style={{
        gridTemplateRows: `auto ${mergeCards.length ? "auto " : ""}${showOrders ? "auto " : ""}${missing.length ? "auto " : ""}${movedDirs.length ? "auto " : ""}${fixChoices.length ? "auto " : ""}auto minmax(0, 1fr) ${layout.logCollapsed ? "auto" : `${layout.logHeight}px`}`,
      }}
    >
      <div className="ac-top">
        <h1 className="ac-title">
          <WorkflowIcon size={16} className="ac-title-icon" aria-hidden="true" />
          {t.agent_canvas_tab}
        </h1>
        <label className="ac-ctl">
          {t.ac_project}
          <select
            value={projectId ?? ""}
            onChange={(e) => {
              setProjectId(e.target.value);
              storeProject(e.target.value);
              onProjectChange?.(e.target.value, projects?.find((p) => p.id === e.target.value)?.name ?? "");
              setMerge({});
            }}
          >
            {(() => {
              const list = projects ?? [];
              const opt = (p: ProjectInfo) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              );
              const shared = list.filter((p) => p.id.startsWith("remote:"));
              // 沒有共用專案就不分組，維持原本單純的清單。
              if (shared.length === 0) return list.map(opt);
              return (
                <>
                  <optgroup label={t.ac_group_local}>{list.filter((p) => !p.id.startsWith("remote:")).map(opt)}</optgroup>
                  <optgroup label={t.ac_group_server}>{shared.map(opt)}</optgroup>
                </>
              );
            })()}
          </select>
        </label>
        {!serverRemote.connected && (
          <span title={t.ac_no_server_hint} data-testid="ac-no-server">
            <OpenSettingsButton tab="sharedServer" label={`☁ ${t.settings_tab_sharedServer}`} />
          </span>
        )}
        {projectButtons}
        {sumLine && (
          <span className={`ac-summary ac-summary--${sumLine.tone}`} data-testid="ac-summary">
            {sumLine.text}
          </span>
        )}
        {projectId && (
          <TokenBudgetChip
            sum={projectUsage}
            budget={budgetOf?.projectId === projectId ? budgetOf.budget : null}
            onSave={async (budget) => {
              try {
                await setTokenBudget(projectId, budget);
                setBudgetOf({ projectId, budget });
              } catch (e) {
                setToast(errText(e));
              }
            }}
          />
        )}
        {summary.kind === "in_repo" && (
          <button
            className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
            onClick={() => void openRepo(summary.repoDir).catch((e) => setToast(errText(e)))}
          >
            {t.ac_open_folder}
          </button>
        )}
        <span className="ac-spacer" />
        {/* 頂列依用途分組：團隊｜專案設定｜常用動作｜狀態與其他。 */}
        {projectId && (
          <FormationMenu
            state={forms ?? EMPTY_FORMATIONS}
            onSwitch={(id) => void run(() => doSwitchFormation(id))}
            onCreate={(name) => void run(async () => doSwitchFormation(await createFormation(projectId, name, [])))}
            onSaveAs={(name) => void run(() => saveFormationAs(projectId, name))}
            onRename={(id, name) => void run(() => renameFormation(projectId, id, name))}
            onDelete={(id, name) =>
              void run(async () => {
                if (await confirm(t.ac_form_delete_confirm(name), { kind: "warning" })) await deleteFormation(projectId, id);
              })
            }
            onCancelPending={() => void run(() => cancelFormationSwitch(projectId))}
            onTemplates={() => setTemplatesOpen(true)}
            onClearTeam={agents.length > 0 ? () => void clearTeam() : undefined}
          />
        )}
        {projectId && (
          <>
            <span className="ac-top-sep" aria-hidden />
            <button
              className={`aiterm-btn aiterm-btn--ghost aiterm-btn--sm ac-top-btn${briefOf?.projectId === projectId && briefOf.set ? "" : " ac-brief-btn--empty"}`}
              data-testid="ac-brief"
              data-guide="brief"
              title={briefOf?.projectId === projectId && briefOf.set ? t.ac_brief_set : t.ac_brief_unset}
              onClick={() => setBriefOpen(true)}
            >
              <RoleIcon name="doc" size={14} />
              <span className="ac-top-label">{t.ac_brief_button}</span>
              {briefOf?.projectId === projectId && briefOf.set && <span className="ac-brief-mark">✓</span>}
            </button>
            <button
              className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm ac-top-btn"
              data-testid="ac-references"
              title={t.ac_refs_desc}
              onClick={() => setRefsOpen(true)}
            >
              <RoleIcon name="folder" size={14} />
              <span className="ac-top-label">{t.ac_refs_button(0)}</span>
              {references.length > 0 && <span className="ac-top-count">{references.length}</span>}
            </button>
          </>
        )}
        {projectId && <ServerRunBar projectId={projectId} onError={(e) => setToast(errText(e))} />}
        {projectId && <ServerVerifyBar projectId={projectId} onError={(e) => setToast(errText(e))} />}
        {projectId && isShared && <ServerDbApprovalsBar projectId={projectId} agentName={agentName} active={isActive} />}
        {projectId && isShared && <ServerQuestionsBar projectId={projectId} agentName={agentName} active={isActive} />}
        {projectId && isShared && <ServerLiveBar projectId={projectId} agentName={agentName} active={isActive} />}
        {projectId && agents.length > 0 && (manualPause.all || !allFinished) && (
          <>
            <span className="ac-top-sep" aria-hidden />
            <button
              className={`aiterm-btn aiterm-btn--sm ac-top-btn${manualPause.all ? " aiterm-btn--primary" : ""}`}
              data-testid="ac-pause-all"
              title={t.ac_pause_all_hint}
              onClick={() => void run(() => setManualPause(projectId, null, !manualPause.all))}
            >
              <span aria-hidden>{manualPause.all ? "▶" : "⏸"}</span>
              <span className="ac-top-label">{manualPause.all ? t.ac_resume_all : t.ac_pause_all}</span>
            </button>
          </>
        )}
        <span className="ac-top-sep" aria-hidden />
        {/* 待決策只在有問題時出現；導覽的「待決策」那一步圈這一整區。 */}
        <span className="ac-top-status" data-guide="inbox">
          {questions.length > 0 && (
            <button
              className="aiterm-btn aiterm-btn--sm aiterm-btn--primary"
              data-testid="ac-inbox-button"
              onClick={() => setInbox({ open: !inbox.open, focus: null })}
            >
              {t.ac_inbox_button(questions.length)}
            </button>
          )}
          <TopMoreMenu cap={cap} onHelp={() => setHelpOpen(true)} onAddSchedule={projectId ? () => setSchedDialog({ initial: null }) : undefined} />
        </span>
      </div>

      <ServerMergeBanner
        mergeCards={mergeCards}
        onError={(e) => setToast(errText(e))}
        onNotice={(m) => setToast(m)}
      />

      {showOrders && projectId && orderSettings && (
        <OrdersBar
          key={projectId}
          projectId={projectId}
          settings={orderSettings}
          orders={orders}
          filter={orderFilter}
          onFilter={(filter) => setOrderFilterOf({ projectId, filter })}
          onChanged={reloadOrders}
          onOpenVerify={setVerifyFor}
          isActive={isActive}
        />
      )}

      {tools && missing.length > 0 && (
        <ToolsBanner check={tools} missing={missing} busy={toolsBusy} onRecheck={() => void recheckTools()} />
      )}

      <LoginBanner login={login} onDone={() => void reloadLogin()} onError={(e) => setToast(errText(e))} />

      <FixChoiceBar items={fixChoices} onChoose={chooseFixMode} />

      {projectId && movedDirs.length > 0 && <RepoMovedBanner projectId={projectId} agents={agents} dirs={movedDirs} onDone={() => void refresh()} />}

      <div className="ac-pool" data-guide="pool">
        <span className="ac-pool-label">{t.ac_pool}</span>
        {(["coder", "reviewer", "orchestrator", "verifier"] as const).map((k) => {
          const disabled = k !== "coder" && placed(k);
          return (
            <div
              key={k}
              className={`ac-pool-item ac-pool-item--${k}${disabled ? " ac-pool-item--disabled" : ""}`}
              data-testid={`pool-${k}`}
              data-guide={`pool-${k}`}
              aria-disabled={disabled}
              title={
                disabled
                  ? t.ac_already_placed
                  : { coder: t.ac_coder_hint, reviewer: t.ac_reviewer_hint, orchestrator: t.ac_orchestrator_hint, verifier: t.ac_verifier_hint }[k]
              }
              onMouseDown={disabled ? undefined : (e) => beginDrag(e, "pool", k)}
            >
              <span className="ac-agent-ico"><KindIcon kind={k} /></span>
              {/* 每顆都是同高的單行標籤；已放上桌布的變淡、只留一個灰色小勾，視線留給還能拖的角色。
                  各角色的用途說明放在提示裡。 */}
              <span className="ac-pool-name">{poolLabel(k)}</span>
              {disabled ? (
                <span className="ac-pool-done" aria-label={t.ac_already_placed}>✓</span>
              ) : (
                k === "coder" && <small>{t.ac_coder_hint}</small>
              )}
            </div>
          );
        })}
        {projectId && (
          <div
            className="ac-pool-item ac-pool-item--schedule"
            data-testid="pool-schedule"
            data-guide="pool-schedule"
            title={t.sched_pool_hint}
            onMouseDown={(e) => beginDrag(e, "pool", "schedule")}
          >
            <span className="ac-agent-ico">⏰</span>
            <span className="ac-pool-name">{t.sched_title}</span>
          </div>
        )}
        <span className="ac-pool-hint">{t.ac_pool_hint}</span>
        <span className="ac-pool-sep" aria-hidden />
        <span className="ac-pool-label">{t.ac_skills}</span>
        <div
          className="ac-pool-item ac-pool-item--skill"
          data-testid="skill-db"
          title={t.ac_skill_hint}
          onMouseDown={(e) => beginDrag(e, "skill", "db")}
        >
          <span className="ac-agent-ico" aria-hidden>
            <RoleIcon name="database" />
          </span>
          <span className="ac-pool-name">{t.ac_skill_db}</span>
        </div>
        <div
          className="ac-pool-item ac-pool-item--skill"
          data-testid="skill-custom"
          title={t.ac_skill_hint}
          onMouseDown={(e) => beginDrag(e, "skill", "custom")}
        >
          <span className="ac-agent-ico" aria-hidden>
            <RoleIcon name="doc" />
          </span>
          <span className="ac-pool-name">{t.ac_skill_custom}</span>
        </div>
        <div
          className="ac-pool-item ac-pool-item--skill"
          data-testid="skill-systems"
          title={t.ac_skill_hint}
          onMouseDown={(e) => beginDrag(e, "skill", "systems")}
        >
          <span className="ac-agent-ico" aria-hidden>
            <RoleIcon name="globe" />
          </span>
          <span className="ac-pool-name">{t.ac_skill_systems}</span>
        </div>
      </div>

      <div className={`ac-main${layout.libCollapsed ? " ac-main--lib-collapsed" : ""}`}>
        {layout.libCollapsed ? (
          <aside className={`ac-lib ac-lib--rail${hover?.kind === "library" ? " ac-lib--drop" : ""}`} data-drop="library" data-guide="library">
            <button
              className="ac-iconbtn ac-lib-toggle"
              title={t.ac_lib_expand}
              aria-label={t.ac_lib_expand}
              onClick={() => setLayout({ libCollapsed: false })}
            >
              »
            </button>
            <span className="ac-lib-rail-label">
              {t.ac_library}
              {library.length > 0 && ` · ${library.length}`}
            </span>
          </aside>
        ) : (
          <aside className={`ac-lib${hover?.kind === "library" ? " ac-lib--drop" : ""}`} data-drop="library" data-guide="library">
            <div className="ac-lib-head">
              <h2>{t.ac_library}</h2>
            </div>
            <div className="ac-lib-sub">{t.ac_library_sub}</div>
            <div className="ac-lib-list">
              {library.length === 0 && <div className="ac-lib-empty">{t.ac_library_empty}</div>}
              {library.map((c) => (
                <div
                  key={c.id}
                  className={`ac-module${deletingModule === c.id ? " ac-module--confirm" : ""}`}
                  data-testid={`module-${c.id}`}
                  onMouseDown={(e) => deletingModule !== c.id && beginDrag(e, "module", c.id)}
                  title={c.body}
                >
                  {deletingModule === c.id ? (
                    // 原地確認，不跳系統對話框；模組庫裡都是還沒指派的計畫中卡片，刪了不影響任何工作。
                    <span className="ac-module-confirm" onMouseDown={(e) => e.stopPropagation()}>
                      <span>{t.ac_module_delete_q}</span>
                      <button
                        type="button"
                        className="aiterm-btn aiterm-btn--sm ac-module-del-yes"
                        onClick={() => {
                          setDeletingModule(null);
                          if (projectId) void run(() => deleteTask(projectId, c.id, false));
                        }}
                      >
                        {t.ac_module_delete_yes}
                      </button>
                      <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setDeletingModule(null)}>
                        {t.cancel}
                      </button>
                    </span>
                  ) : (
                    <>
                      <span className="ac-module-title">{c.title}</span>
                      <button
                        type="button"
                        className="ac-iconbtn ac-module-del"
                        aria-label={t.ac_module_delete}
                        title={t.ac_module_delete}
                        onMouseDown={(e) => e.stopPropagation()}
                        onClick={() => setDeletingModule(c.id)}
                      >
                        ×
                      </button>
                    </>
                  )}
                </div>
              ))}
            </div>
            {/* 收合鈕跟收合後的「» 模組庫」在同一個位置（左下角），可以原地來回切換。 */}
            <div className="ac-lib-foot">
              <button
                className="ac-iconbtn ac-lib-toggle"
                title={t.ac_lib_collapse}
                aria-label={t.ac_lib_collapse}
                onClick={() => setLayout({ libCollapsed: true })}
              >
                «
              </button>
              <button className="aiterm-btn aiterm-btn--secondary ac-add" disabled={!projectId} onClick={() => setNewModule(true)}>
                {t.ac_add_module}
              </button>
            </div>
          </aside>
        )}

        <div className="ac-canvas-wrap" data-guide="canvas">
          {!guide.checklistHidden && (
            <GuideChecklist
              done={guideDone.done}
              onHide={() => updateGuide((g) => ({ ...g, checklistHidden: true }))}
              onReset={() => updateGuide(resetProgress)}
            />
          )}
          <section className={`ac-canvas${hover?.kind === "canvas" && ghost?.kind === "pool" ? " ac-canvas--drop" : ""}`} data-drop="canvas" ref={canvasRef} onMouseDown={onCanvasPan}>
            {agents.length === 0 && (
              <div className="ac-canvas-empty">
                <div className="ac-canvas-empty-body">
                  {projectId && (
                    <RequirementStart
                      projectId={projectId}
                      repo={projRepoOf?.projectId === projectId ? projRepoOf.path : null}
                      onRepoChange={(path) => setProjRepoOf({ projectId, path })}
                      onStarted={(r) => {
                        setStartNotice(r);
                        void refresh();
                      }}
                    />
                  )}
                  <span className="ac-req-or">{t.ac_req_or}：{t.ac_empty_canvas}</span>
                  <button
                    className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                    data-testid="ac-templates-empty"
                    onClick={() => setTemplatesOpen(true)}
                  >
                    {t.ac_tpl_start}
                  </button>
                </div>
              </div>
            )}
            {startNotice && agents.length > 0 && <StartNotice
                result={startNotice}
                onClose={() => setStartNotice(null)}
                onStart={async (p) => {
                  if (!projectId) return;
                  await assignAgent(projectId, p.taskId, p.stationId);
                  setStartNotice(null);
                  void refresh();
                }}
              />}
            <div className="ac-sizer" style={{ width: world.w * zoom, height: world.h * zoom }}>
              <div
                className="ac-world"
                data-testid="ac-world"
                style={{ width: world.w, height: world.h, transform: `scale(${zoom})` }}
              >
                <EdgeLayer
                  containerRef={canvasRef}
                  agents={shownAgents}
                  edges={edges}
                  active={active}
                  pulses={pulses}
                  revision={tasks}
                  dispatchHint={t.ac_dispatch_edge_hint}
                />
                <ResourceLayer
                  containerRef={canvasRef}
                  agents={shownAgents}
                  resources={resources}
                  links={links}
                  agentName={agentName}
                  revision={tasks}
                  onExtent={setRailExtent}
                  onAddFolder={projectId ? openRefs : undefined}
                  onRemoveFolder={projectId ? (r) => void removeFolder(r.id.slice("ref:".length), r.name) : undefined}
                />
                {schedules.length > 0 && (
                  <svg className="ac-sched-edges" width={world.w} height={world.h} aria-hidden>
                    {schedules.map((sch) => {
                      const target = shownAgents.find((g) => g.id === sch.agent_id);
                      if (!target) return null;
                      const pos = schedulePos(sch, target);
                      return (
                        <path
                          key={sch.id}
                          d={scheduleLinkPath(pos, target)}
                          fill="none"
                          stroke="#3b82f6"
                          strokeWidth={2}
                          strokeDasharray="6 4"
                          opacity={sch.enabled ? 0.9 : 0.35}
                        />
                      );
                    })}
                  </svg>
                )}
                {schedules.map((sch) => {
                  const target = shownAgents.find((g) => g.id === sch.agent_id);
                  const pos = schedulePos(sch, target);
                  return (
                    <ScheduleNode
                      key={sch.id}
                      schedule={sch}
                      x={pos.x}
                      y={pos.y}
                      dragging={schedMove?.id === sch.id}
                      onDragStart={(e) => beginScheduleDrag(e, sch, pos)}
                      onEdit={() => {
                        if (!schedDraggedRef.current) setSchedDialog({ initial: sch });
                      }}
                    />
                  );
                })}
                {shownAgents.map((shown) => {
                  const a = agents.find((x) => x.id === shown.id) as AgentRow;
                  return (
                    <AgentNode
                      key={a.id}
                      agent={shown}
                      tasks={tasks}
                      agentName={agentName}
                      coderIds={coderIds}
                      hasReviewer={hasReviewer}
                      hasOrchestrator={hasOrchestrator}
                      hasVerifier={hasVerifier}
                      dbSkill={(() => {
                        const skill = parseDbSkill(a.db_skill);
                        if (!skill) return null;
                        const names = skill.connections.map((id) => connNames[id]?.name ?? id).join("、");
                        const act = skillActivity(dbQueries, a.id, nowSecs);
                        return { mode: t.ac_db_mode_short(skill.mode), label: names, activity: act && { kind: act.kind, sql: sqlPreview(act.sql) } };
                      })()}
                      onDbSkill={() => setDbSkillFor(a)}
                      customSkills={(() => {
                        const paths = parseSkillPaths(a.custom_skills);
                        if (paths.length === 0) return null;
                        if (isShared) {
                          // 共用專案：id → 名稱；技能庫裡已被刪掉的 id 不顯示。
                          const names = paths.map((id) => serverSkills.find((s) => s.id === id)?.name).filter((n): n is string => !!n);
                          return names.length === 0 ? null : { names, missing: [], active: null };
                        }
                        const names = paths.map((p) => p.split(/[\\/]/).filter(Boolean).pop() ?? p);
                        const used = (skillUsesOf?.projectId === projectId ? skillUsesOf.rows : [])
                          .filter((u) => u.agent_id === a.id && nowSecs - u.at <= SKILL_LINGER_SECS)
                          .sort((x, y) => y.at - x.at)[0];
                        const missing = paths.filter((p) => lostSkills.includes(p)).map((p) => p.split(/[\\/]/).filter(Boolean).pop() ?? p);
                        return { names, missing, active: used?.skill ?? null };
                      })()}
                      onCustomSkills={() => setCustomSkillsFor(a)}
                      systemsSkill={(() => {
                        const ids = parseSkillPaths(a.systems);
                        return ids.length === 0 ? null : { names: ids.map((id) => systemNames[id] ?? id) };
                      })()}
                      onSystemsSkill={() => setSystemsSkillFor(a)}
                      waitingLogin={cardsOf(a.id).some((c) => cardWaitsForLogin(login, c, a.cli))}
                      missingTool={
                        (a.cli ?? "claude") === "codex"
                          ? missing.includes("codex") ? "Codex" : null
                          : missing.includes("claude") ? "Claude Code" : null
                      }
                      onVerifyReport={setVerifyFor}
                      onAcceptVerify={(id) => projectId && void run(() => acceptVerification(projectId, id))}
                      fixChoiceModules={fixChoiceModules}
                      zoom={zoom}
                      status={deriveAgentStatus(
                        a,
                        cardsOf(a.id),
                        a.kind === "coder"
                          ? cardsOf(a.id).filter((c) => c.card_kind === "work").map((m) => deriveModuleState(m, tasks, hasReviewer))
                          : a.kind === "orchestrator"
                            ? tasks
                                .filter((c) => c.card_kind === "work" && c.agent_id && coderIds.has(c.agent_id))
                                .map((m) => deriveModuleState(m, tasks, hasReviewer))
                            : undefined,
                      )}
                      nowSecs={nowSecs}
                      usage={usage}
                      dropState={dropStateFor(a)}
                      mergeMessage={merge[a.id]?.text ?? null}
                      mergeConflict={merge[a.id]?.conflict ?? false}
                      onHeaderMouseDown={(e) => beginDrag(e, "agent", a.id)}
                      onChipMouseDown={(e, taskId) => {
                        e.stopPropagation();
                        beginDrag(e, "module", taskId);
                      }}
                      onEdit={() => setConfig({ kind: a.kind, agent: a, x: a.canvas_x, y: a.canvas_y })}
                      onDelete={() => void removeAgent(a)}
                      manualPaused={manualPause.agents.includes(a.id)}
                      allPaused={manualPause.all}
                      onStop={(taskId) => projectId && void run(() => stopTask(projectId, taskId))}
                      onTogglePause={() =>
                        projectId && void run(() => setManualPause(projectId, a.id, !manualPause.agents.includes(a.id)))
                      }
                      onRetry={() => projectId && void run(() => resolveAgent(projectId, a.id, "retry"))}
                      onSkip={() => projectId && void run(() => resolveAgent(projectId, a.id, "skip"))}
                      onTranscript={setTranscriptFor}
                      onReportBug={(moduleId) => setReportFor((r) => ({ moduleId, nonce: (r?.nonce ?? 0) + 1 }))}
                      onOpenTab={openTab}
                      onContinueChat={(moduleId) => void continueModuleChat(moduleId)}
                      onNudge={nudgeRunning}
                      onMerge={() => doMerge(a)}
                      onAbortMerge={() => doAbortMerge(a)}
                      onRelease={(moduleId) => projectId && void run(() => overrideModule(projectId, moduleId))}
                      onRetryModule={(moduleId) => projectId && void run(() => retryModule(projectId, moduleId))}
                onMarkDone={(taskId) => void markDone(taskId)}
                question={questions.find((q) => q.project_id === projectId && q.agent_id === a.id) ?? null}
                onOpenQuestion={(id) => setInbox({ open: true, focus: id })}
                    />
                  );
                })}
              </div>
            </div>
          </section>
          {doneInfo && doneInfo.key !== doneDismissed && (
            <div className="ac-done-card" data-testid="ac-done-card" role="status">
              <div className="ac-done-head">
                <b>✓ {t.ac_done_title}</b>
                <button className="ac-iconbtn" title={t.ac_done_close} aria-label={t.ac_done_close} onClick={() => setDoneDismissed(doneInfo.key)}>
                  ×
                </button>
              </div>
              {doneInfo.outputs.length > 0 && (
                <ul className="ac-done-outputs" aria-label={t.ac_done_outputs}>
                  {doneInfo.outputs.map((m) => (
                    <li key={m.id} title={m.provides ?? undefined}>
                      <span>{m.title}</span> <code>{m.provides}</code>
                    </li>
                  ))}
                </ul>
              )}
              <div className="ac-done-meta">
                {doneInfo.verify && (
                  <button className="ac-link" onClick={() => setVerifyFor(doneInfo.verify!.id)}>
                    ✓ {t.ac_done_verified} · {t.ac_verify_report}
                  </button>
                )}
                {!!projectUsage?.cards && <span>{t.ac_tokens(formatTokens(totalTokens(projectUsage.usage)))}</span>}
              </div>
            </div>
          )}
          {agents.length > 0 && projectId && (
            <CommandBar
              projectId={projectId}
              repo={(projRepoOf?.projectId === projectId ? projRepoOf.path : null) ?? agents[0]?.project_dir ?? null}
              agents={agents}
              tasks={tasks}
              report={reportFor}
              onDispatched={() => void refresh()}
            />
          )}
          {agents.length > 0 && (
            <div className="ac-zoom" role="toolbar">
              <button className="ac-iconbtn" title={t.ac_zoom_out} aria-label={t.ac_zoom_out} onClick={() => zoomAround(zoom / 1.2)}>
                −
              </button>
              <span className="ac-zoom-pct" data-testid="ac-zoom-pct">
                {Math.round(zoom * 100)}%
              </span>
              <button className="ac-iconbtn" title={t.ac_zoom_in} aria-label={t.ac_zoom_in} onClick={() => zoomAround(zoom * 1.2)}>
                +
              </button>
              <button className="ac-iconbtn ac-zoom-fit" onClick={() => fitToView()}>
                {t.ac_zoom_fit}
              </button>
              <button className="ac-iconbtn ac-zoom-fit" title={t.ac_arrange_tip} onClick={arrange}>
                {t.ac_arrange}
              </button>
            </div>
          )}
        </div>
      </div>

      <div className={`ac-log${layout.logCollapsed ? " ac-log--collapsed" : ""}`} data-guide="log">
        {!layout.logCollapsed && (
          <div
            className="ac-log-resize"
            title={t.ac_log_resize}
            aria-label={t.ac_log_resize}
            role="separator"
            aria-orientation="horizontal"
            onMouseDown={beginLogResize}
          />
        )}
        <button
          className="ac-log-title"
          aria-expanded={!layout.logCollapsed}
          title={layout.logCollapsed ? t.ac_log_expand : t.ac_log_collapse}
          onClick={() => setLayout({ logCollapsed: !layout.logCollapsed })}
        >
          {layout.logCollapsed ? "▸" : "▾"} {t.ac_log_title}
          {layout.logCollapsed && activity[0] && (
            <span className="ac-log-latest">
              <span className="ac-log-time">{new Date(activity[0].at * 1000).toLocaleTimeString()}</span>
              {activity[0].role && <span className={`ac-log-dot ac-log-dot--${activity[0].role}`} aria-hidden />}
              {activity[0].text}
            </span>
          )}
        </button>
        {!layout.logCollapsed && (
          <>
            {/* 切換鈕不能放進標題列：標題本身是個按鈕（收合／展開），按鈕裡不能再放按鈕。 */}
            <div className="ac-log-filter" role="group" aria-label={t.ac_log_title}>
              {(["all", "msg"] as const).map((k) => (
                <button
                  key={k}
                  type="button"
                  className={`ac-log-filter-btn${logFilter === k ? " is-on" : ""}`}
                  data-testid={`log-filter-${k}`}
                  aria-pressed={logFilter === k}
                  onClick={() => setLogFilter(k)}
                >
                  {k === "all" ? t.ac_log_filter_all : t.ac_log_filter_msg}
                </button>
              ))}
            </div>
            <div className="ac-log-lines">
              {shownLog.length === 0 && <div className="ac-log-empty">{logFilter === "msg" ? t.ac_log_msg_empty : t.ac_log_empty}</div>}
              {shownLog.map((ev, i) => (
                <div key={i} className={`ac-log-line ac-log-line--${ev.kind}${ev.msg ? " ac-log-line--msg" : ""}`}>
                  <span className="ac-log-time">{new Date(ev.at * 1000).toLocaleTimeString()}</span>
                  {ev.role && <span className={`ac-log-dot ac-log-dot--${ev.role}`} aria-hidden />}
                  {/* 不只靠顏色：訊息列前面固定有 💬，螢幕閱讀器念「訊息」。 */}
                  {ev.msg && (
                    <span role="img" aria-label={t.ac_log_filter_msg} className="ac-log-msg-mark">
                      💬{" "}
                    </span>
                  )}
                  {ev.text}
                </div>
              ))}
            </div>
          </>
        )}
      </div>

      {showTour && <GuideTour onDone={endTour} />}
      {isActive &&
        hint &&
        !showTour &&
        !guide.hintsOff &&
        !hintDismissed &&
        // 有對話框開著時不冒提示，免得浮在對話框上面。
        !(config || newModule || templatesOpen || briefOpen || refsOpen || customSkillsFor || verifyFor || transcriptCard || helpOpen || inbox.open) && (
          <GuideHint
            hint={hint}
            onDismiss={() =>
              STUCK_HINTS.includes(hint.id)
                ? setDismissedStuck((d) => [...d, hintKey])
                : updateGuide((g) => ({ ...g, dismissedHints: [...g.dismissedHints, hint.id] }))
            }
          />
        )}
      {briefOpen && projectId && (
        <ProjectBriefDialog
          projectId={projectId}
          onSaved={(b) => setBriefOf({ projectId, set: !!b })}
          onClose={() => setBriefOpen(false)}
        />
      )}
      {helpOpen && (
        <GuideHelp
          hintsOn={!guide.hintsOff}
          onToggleHints={(on) => updateGuide((g) => ({ ...g, hintsOff: !on }))}
          onReplayTour={() => {
            setHelpOpen(false);
            setTouring(true);
          }}
          onShowChecklist={() => {
            setHelpOpen(false);
            updateGuide((g) => ({ ...g, checklistHidden: false }));
          }}
          onResetProgress={() => {
            setHelpOpen(false);
            updateGuide(resetProgress);
          }}
          onClose={() => setHelpOpen(false)}
        />
      )}

      {inbox.open && (
        <QuestionInbox
          questions={questions}
          focusId={inbox.focus}
          onAnswer={doAnswer}
          onClose={() => setInbox({ open: false, focus: null })}
        />
      )}

      {createProjectDialog}
      {toast && (
        <div className="ac-toast" role="status">
          {toast}
        </div>
      )}

      {ghost &&
        createPortal(
          <div ref={ghostElRef} className="task-card-ghost ac-ghost" style={{ transform: `translate(${ghost.x + 10}px, ${ghost.y + 10}px)` }}>
            {ghost.kind === "pool"
              ? ghost.id === "schedule"
                ? `⏰ ${t.sched_title}`
                : poolLabel((ghost.id ?? "coder") as AgentKind)
              : ghost.kind === "skill"
                ? ghost.id === "custom"
                  ? t.ac_skill_custom
                  : ghost.id === "systems"
                    ? t.ac_skill_systems
                    : t.ac_skill_db
                : (ghostCard?.title ?? "")}
          </div>,
          document.body,
        )}

      {customSkillsFor && projectId && isShared && (
        <ServerSkillsDialog
          agentName={customSkillsFor.name}
          current={parseSkillPaths(customSkillsFor.custom_skills)}
          onClose={() => setCustomSkillsFor(null)}
          onSave={async (ids) => {
            await setAgentServerSkills(customSkillsFor.id, ids);
            await refresh();
          }}
        />
      )}
      {customSkillsFor && projectId && !isShared && (
        <CustomSkillsDialog
          agentName={customSkillsFor.name}
          repoDir={customSkillsFor.project_dir}
          current={parseSkillPaths(customSkillsFor.custom_skills)}
          onClose={() => setCustomSkillsFor(null)}
          onSave={async (paths) => {
            await setCustomSkills(projectId, customSkillsFor.id, paths);
            await refresh();
          }}
        />
      )}

      {schedDialog && projectId && (
        <ScheduleDialog
          agents={agents}
          initial={schedDialog.initial}
          defaultAgentId={schedDialog.agentId}
          serverTime={projectId.startsWith("remote:")}
          onClose={() => setSchedDialog(null)}
          onSave={async (args) => {
            // 從頂列拖出來的新定時器：用放開的位置；其餘照對話框送出的值。
            await saveSchedule(projectId, schedDialog.initial?.id ?? null, {
              ...args,
              canvas_x: args.canvas_x ?? schedDialog.pos?.x ?? null,
              canvas_y: args.canvas_y ?? schedDialog.pos?.y ?? null,
            });
            void refresh();
          }}
          onDelete={
            schedDialog.initial
              ? async () => {
                  await deleteSchedule(projectId, schedDialog.initial!.id);
                  void refresh();
                }
              : undefined
          }
          onRunNow={schedDialog.initial ? () => runScheduleNow(projectId, schedDialog.initial!.id) : undefined}
          onToggleEnabled={
            schedDialog.initial
              ? async (v) => {
                  await setScheduleEnabled(projectId, schedDialog.initial!.id, v);
                  void refresh();
                }
              : undefined
          }
        />
      )}

      {refsOpen && projectId && (
        <ReferencesDialog
          initial={references}
          onClose={() => setRefsOpen(false)}
          onSave={async (list) => {
            const saved = await setReferences(projectId, list);
            setRefsOf({ projectId, list: saved });
          }}
        />
      )}

      {systemsSkillFor && projectId && isShared && (
        <ServerSystemsDialog
          agentName={systemsSkillFor.name}
          current={parseSkillPaths(systemsSkillFor.systems)}
          onClose={() => setSystemsSkillFor(null)}
          onSave={async (ids) => {
            await setAgentServerSystems(systemsSkillFor.id, ids);
            await refresh();
          }}
        />
      )}
      {systemsSkillFor && projectId && !isShared && (
        <SystemsSkillDialog
          agentName={systemsSkillFor.name}
          current={parseSkillPaths(systemsSkillFor.systems)}
          onClose={() => setSystemsSkillFor(null)}
          onSave={async (ids) => {
            await setAgentSystems(projectId, systemsSkillFor.id, ids);
            await refresh();
          }}
        />
      )}

      {dbSkillFor && projectId && isShared && (
        <ServerDbSkillDialog
          agentName={dbSkillFor.name}
          current={parseDbSkill(dbSkillFor.db_skill)}
          onClose={() => setDbSkillFor(null)}
          onSave={async (skill) => {
            await setAgentServerDbSkill(dbSkillFor.id, skill);
            await refresh();
          }}
        />
      )}
      {dbSkillFor && projectId && !isShared && (
        <DbSkillDialog
          agentName={dbSkillFor.name}
          current={parseDbSkill(dbSkillFor.db_skill)}
          onClose={() => setDbSkillFor(null)}
          onSave={async (skill) => {
            await setDbSkill(projectId, dbSkillFor.id, skill);
            await refresh();
          }}
        />
      )}

      {config && projectId && (
        <AgentConfigDialog
          projectId={projectId}
          kind={config.kind}
          agent={config.agent}
          defaultName={defaultName(config.kind)}
          teamRepo={agents[0]?.project_dir ?? null}
          defaultRepo={projRepoOf?.projectId === projectId ? projRepoOf.path : null}
          onCancel={() => setConfig(null)}
          onSubmit={submitConfig}
        />
      )}
      {newModule && projectId && (
        <TaskEditorDialog
          projectId={projectId}
          card={null}
          defaultDir={(projRepoOf?.projectId === projectId ? projRepoOf.path : null) ?? agents[0]?.project_dir}
          bodyTemplates={[{ label: t.ac_inventory_card, title: t.ac_inventory_card_title, body: t.ac_inventory_card_body }]}
          onClose={() => setNewModule(false)}
          onSaved={() => {
            setNewModule(false);
            void refresh();
          }}
        />
      )}
      {templatesOpen && projectId && (
        <TeamTemplateDialog
          projectId={projectId}
          agents={agents}
          onApply={async (tpl, repoDir) => {
            // 新團隊擺在現有 Agent 下面，不疊在上面。
            const y = agents.length ? Math.max(...agents.map((a) => a.canvas_y)) + 260 : 40;
            for (const args of toCreate(tpl, agents, repoDir, 40, y)) {
              await createAgent(projectId, args);
            }
            void refresh();
          }}
          onApplyAsFormation={async (tpl, repoDir) => {
            // 新編制從空桌布開始，程式庫用專案記住的（切換時桌布上已經沒有 Agent 可以參考）。
            await setProjectRepo(projectId, repoDir);
            const taken = new Set(forms?.formations.map((f) => f.name));
            let name = tpl.name;
            for (let n = 2; taken.has(name); n++) name = `${tpl.name} ${n}`;
            const id = await createFormation(projectId, name, toFormationAgents(tpl, 40, 40));
            await doSwitchFormation(id);
            void refresh();
          }}
          onRepoChange={(path) => projectId && setProjRepoOf({ projectId, path })}
          onClose={() => setTemplatesOpen(false)}
        />
      )}
      {verifyCard && projectId && (
        <VerifyReportDialog
          projectId={projectId}
          projectName={projects?.find((x) => x.id === projectId)?.name ?? ""}
          taskId={verifyCard.id}
          canAccept={verifyCard.verdict === "attention" || verifyCard.verdict === "fail" || (projectId.startsWith("remote:") && verifyCard.outcome === "failed")}
          onAccept={() => {
            setVerifyFor(null);
            void run(() => acceptVerification(projectId, verifyCard.id));
          }}
          onRetry={
            // 工單的驗收卡要在工單上重試。
            projectId.startsWith("remote:") && !verifyCard.order_id && verifyCard.status === "done" && !(verifyCard.outcome === "success" && verifyCard.verdict === "pass")
              ? () => {
                  setVerifyFor(null);
                  void run(() => retryVerification(verifyCard.id));
                }
              : undefined
          }
          onClose={() => setVerifyFor(null)}
        />
      )}
      {transcriptCard && projectId && (
        <TranscriptDialog
          projectId={projectId}
          taskId={transcriptCard.id}
          body={transcriptCard.body}
          onClose={() => setTranscriptFor(null)}
        />
      )}
    </div>
  );
}
