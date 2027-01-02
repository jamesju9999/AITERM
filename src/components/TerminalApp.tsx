import { useEffect, useState, useCallback, useRef } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { sendNotification } from "@tauri-apps/plugin-notification";
import { ensureNotificationPermission } from "../lib/notifyPermission";
import { routeAttention, notifyBodyKeyFor, isPastNotifyCooldown, type AttentionKind } from "../lib/terminalAttention";
import { TerminalView } from "./TerminalView";
import { TabBar, type Tab, type TabType } from "./TabBar";
import { reorderTabs } from "./TabBar/reorderTabs";
import { TitleBar } from "./TitleBar";
import { displayTabTitle } from "../lib/tabTitle";
import { DatabaseView } from "./DatabaseView";
import { DesignView } from "./DesignView/DesignView";
import { NewTabPicker } from "./NewTabPicker";
import type { TabOpenOpts } from "./NewTabPicker/tabCatalog";
import { ConsentDialog } from "./ConsentDialog";
import { ConnectDialog } from "./ConnectDialog";
import { CrossDbView } from "./CrossDbView";
import { VcsView } from "./VcsView/VcsView";
import { DocConverterView } from "./DocConverter/DocConverterView";
import { ApiDocsView } from "./ApiDocsView";
import { LoopStudioView } from "./LoopStudio";
import { CodeAssistantView } from "./CodeAssistantView";
import { runCloseGuard } from "../lib/closeTabGuard";
import { CloseConfirmDialog } from "./CloseConfirmDialog";
import { collectBusyTabs, type BusyProbe } from "../lib/busyProbe";
import { useWindowCloseGuard } from "../hooks/useWindowCloseGuard";
import { onFocusInput, onTrayNewTab } from "../ipc/resident";
import { ComputerApprovalDialog } from "./ComputerApproval";
import { useTrayLabels } from "../hooks/useTrayLabels";
import { KnowledgeBaseView } from "./KnowledgeBaseView";
import { AgentCanvasView } from "./AgentCanvas";
import { ArchitectureView } from "./ArchitectureView";
import { MailView } from "./MailView";
import { IntakeView } from "./IntakeView";
import { SystemsView } from "./SystemsView";
import { ReviewView } from "./ReviewView";
import { TestCenterView } from "./TestCenter";
import { RemoteTerminalView } from "./RemoteTerminalView";
import { HomeView } from "./HomeView";
import { TaskBoardView } from "./TaskBoard";
import { useTranscriptUpgrader } from "./TaskBoard/useTranscriptUpgrader";
import { useAutoCloseFinishedTabs } from "./TaskBoard/useAutoCloseFinishedTabs";
import { useCanvasDispatchConfirm } from "../hooks/useCanvasDispatchConfirm";
import { useAutoSetupAlerts } from "./IntakeView/useAutoSetupAlerts";
import { useTaskCompletionNotifications } from "./TaskBoard/useTaskCompletionNotifications";
import { RouteHint } from "./RouteHint";
import type { RouteResult } from "./HomeView/routeIntent";
import { useLocale } from "../contexts/LocaleContext";
import { setTabAgentProgress } from "../lib/tabAgentProgress";
import { restoreSessionTabs, saveSessionTabs } from "../lib/sessionTabs";
import { OPEN_PROJECT_EVENT, type ProjectView } from "../lib/openProject";
import { recordProject } from "../lib/recentProjects";
import { useMailSync } from "../hooks/useMailSync";
import { usePermanentShareTabs } from "../hooks/usePermanentShareTabs";
import { getConfig } from "../ipc/config";
import { bridgeStatus } from "../ipc/bridge";
import { onCoordinationTabSpawned } from "../ipc/mcpToolServer";
import { unlistenOnCleanup } from "../lib/eventSubscription";
import { takeLaunchRequests, onLaunchRequestPending, type LaunchRequest } from "../ipc/launch";
import { planLaunch } from "../lib/launchRequest";
import { LaunchScriptConfirm } from "./LaunchScriptConfirm";
import {
  onEnterpriseTaskReceived,
  onEnterpriseTaskReady,
  onEnterpriseSkillInstalled,
  enterpriseAcceptTask,
  enterpriseRejectTask,
  type TaskPacket,
  type TaskReadyPayload,
  type SkillInstalledPayload,
} from "../ipc/enterprise";

const DEFAULT_TAB_STORAGE_KEY = "aiterm_default_tab";

interface TerminalAppProps {
  hasUpdate?: boolean;
  onClaudeDetected?: () => void;
}

export function TerminalApp({ hasUpdate = false, onClaudeDetected }: TerminalAppProps) {
  const { t } = useLocale();
  const [tabs, setTabs] = useState<Tab[]>(() => {
    // Try to restore previous session tabs first
    const restored = restoreSessionTabs();
    if (restored) return restored;
    // Fall back to default tab type from settings
    const saved = localStorage.getItem(DEFAULT_TAB_STORAGE_KEY);
    const tabType: "terminal" | "database" = saved === "database" ? "database" : "terminal";
    return [{ id: crypto.randomUUID(), title: tabType === "database" ? t.database_tab : t.terminal_tab, type: tabType }];
  });
  const [activeId, setActiveId] = useState(tabs[0].id);
  // 首頁不是分頁，所以它不在 tabs 裡，而是一個「都不 active」的狀態。
  // 預設 true：開 app 先看到首頁，上次的分頁照常還原但不在前景。
  const [homeActive, setHomeActive] = useState(true);
  // 工作看板跟首頁一樣不是分頁，是另一個「都不 active」的覆蓋畫面，與首頁互斥。
  const [boardActive, setBoardActive] = useState(false);
  const boardActiveRef = useRef(boardActive);
  // 對話記錄乾淨化：掛在這裡而不是看板裡面，因為看板只有在該專案是當前
  // 分頁時才掛載——見這個 hook 自己的註解。
  useTranscriptUpgrader();
  const [pickerOpen, setPickerOpen] = useState(false);
  const [connectOpen, setConnectOpen] = useState(false);
  // 記住這次開啟 ConnectDialog，是不是某個既有遠端終端機分頁的工具列
  // 「連線」按鈕要求的——是的話，連線成功後要更新那個分頁，不是開新的。
  // null 代表這次是走 ADD TAB 的正常「開新分頁」流程。
  const [reconnectTabId, setReconnectTabId] = useState<string | null>(null);
  // 首頁 AI 路由猜對／猜錯的反悔提示：記住開出來的分頁 id、AI 選了什麼類型、
  // 使用者原句（換分頁類型時要用同一句重開）。null 代表沒有提示要顯示。
  const [routeHint, setRouteHint] = useState<{ tabId: string; type: TabType; userText: string } | null>(null);
  const [isSidebarOpen, setIsSidebarOpen] = useState(true);
  const [sidebarWidth, setSidebarWidth] = useState(76);
  const [isDragging, setIsDragging] = useState(false);
  // Mounted here, in the always-mounted shell, rather than in MailView:
  // important mail must notify the user even if the Mail tab was never opened.
  const {
    unreadCount: mailUnreadCount,
    failedAccountCount: mailFailedAccountCount,
    refreshUnread: refreshMailUnread,
  } = useMailSync();
  const [reviewCount, setReviewCount] = useState(0);

  // We use refs to avoid binding stale values in keyboard listeners
  const tabsRef = useRef(tabs);
  const activeIdRef = useRef(activeId);
  useAutoCloseFinishedTabs(activeIdRef);
  useTaskCompletionNotifications(activeIdRef);
  useAutoSetupAlerts();
  useCanvasDispatchConfirm();
  const isSidebarOpenRef = useRef(isSidebarOpen);
  const homeActiveRef = useRef(homeActive);
  // Tab close guards: components register an async fn that returns true = ok to close, false = cancel
  const closeGuardsRef = useRef<Map<string, () => Promise<boolean>>>(new Map());
  const registerCloseGuard = useCallback((tabId: string, guard: () => Promise<boolean>) => {
    closeGuardsRef.current.set(tabId, guard);
  }, []);
  const unregisterCloseGuard = useCallback((tabId: string) => {
    closeGuardsRef.current.delete(tabId);
  }, []);
  // 視窗關閉用的忙碌探針表，與 closeGuardsRef 平行：guard 是「這個分頁要關了，
  // 在分頁內彈框問」，探針是「你現在忙不忙」，只問不彈，讓關視窗能一次列出全部。
  const busyProbesRef = useRef<Map<string, BusyProbe>>(new Map());
  const registerBusyProbe = useCallback((tabId: string, probe: BusyProbe) => {
    busyProbesRef.current.set(tabId, probe);
  }, []);
  const unregisterBusyProbe = useCallback((tabId: string) => {
    busyProbesRef.current.delete(tabId);
  }, []);
  const getBusyTabs = useCallback(
    () => collectBusyTabs(busyProbesRef.current, (id) => tabsRef.current.find((tb) => tb.id === id)?.title),
    [],
  );
  const windowClose = useWindowCloseGuard(getBusyTabs);
  useTrayLabels();
  // 視窗焦點放在 ref 而非 state：它只被事件 callback 讀取，不影響任何渲染，
  // 用 state 會讓每次切換視窗都重繪整個 app。初始值樂觀設為 true，
  // 這樣在 isFocused() 回來之前不會誤發通知。
  const windowFocusedRef = useRef(true);
  useEffect(() => {
    const win = getCurrentWindow();
    let unlisten: (() => void) | undefined;
    win.isFocused().then((f) => { windowFocusedRef.current = f; }).catch(() => {});
    win.onFocusChanged(({ payload }) => { windowFocusedRef.current = payload; })
      .then((u) => { unlisten = u; })
      .catch(() => {});
    return () => unlisten?.();
  }, []);

  // Claude Code 橋接：新建的一般終端機分頁要不要預設注入橋接環境變數。
  // 用 ref 而非 state——只有分頁建立當下的回呼會讀它，讀回來之後不需要重繪。
  //
  // 必須同時滿足「設定開著」與「server 真的在跑」。NewTabPicker 的 Claude Code
  // 選項本來就會在 server 沒啟動時停用（註解寫著「建立一個注入了死埠位址的分頁，
  // 比不給選更難除錯」），但預設值這條路徑原本只讀設定、完全繞過那個防護——
  // 於是選單擋著不讓建，一般終端機分頁卻照樣被注入指向死埠的環境變數。
  const defaultBridgeOnNewTabRef = useRef(false);
  const refreshDefaultBridge = useCallback(async () => {
    try {
      const [cfg, status] = await Promise.all([getConfig(), bridgeStatus()]);
      defaultBridgeOnNewTabRef.current = cfg.claude_bridge.default_on_new_tab && status.running;
    } catch {
      defaultBridgeOnNewTabRef.current = false;
    }
  }, []);
  useEffect(() => { void refreshDefaultBridge(); }, [refreshDefaultBridge]);

  // PTY session ID of the most recently active terminal tab — used by VcsView for CWD polling.
  const [lastTerminalPtyId, setLastTerminalPtyId] = useState<string>("");
  // 哪個終端機分頁目前是「唯一的 Telegram Remote 分頁」——天然互斥的單一真相
  // 來源。取代原本以「這個分頁是否可見」（isActive）當作監聽器閘門的作法：
  // 那個作法在首頁變成啟動預設畫面後，只要按首頁鍵就會主動 unlisten，
  // 期間收到的 Telegram 訊息永久遺失（Tauri 的 emit 找不到 listener 就直接
  // 丟棄，沒有 buffer）。null 代表沒有分頁開著 Remote。
  const [remoteTabId, setRemoteTabId] = useState<string | null>(null);
  useEffect(() => {
    tabsRef.current = tabs;
    activeIdRef.current = activeId;
    isSidebarOpenRef.current = isSidebarOpen;
    homeActiveRef.current = homeActive;
    boardActiveRef.current = boardActive;
    // When switching to a terminal tab that already has a PTY, update the tracked ID.
    const activeTab = tabs.find((t) => t.id === activeId);
    if (activeTab?.type === "terminal" && activeTab.ptySessionId) {
      setLastTerminalPtyId(activeTab.ptySessionId);
    }
    // Persist tab layout for session restoration
    saveSessionTabs(tabs);
  }, [tabs, activeId, isSidebarOpen, homeActive, boardActive]);

  // 切到某個分頁就把它的提示點清掉——使用者選定的規則是「切過去就算讀過」。
  // 這裡而不是用一個以 activeId 為依賴的 effect：清除在語意上是「選取分頁」
  // 的一部分，屬於事件本身，不是事後補償。也因此 active 分頁永遠不會有提示點。
  const selectTab = useCallback((id: string) => {
    setActiveId(id);
    setHomeActive(false);
    setBoardActive(false);
    setTabs((prev) =>
      prev.some((t) => t.id === id && t.attention)
        ? prev.map((t) => (t.id === id ? { ...t, attention: undefined } : t))
        : prev
    );
  }, []);

  usePermanentShareTabs({ tabs, tabsRef, activeIdRef, setTabs, selectTab, t });

  // 首頁與工作看板是兩個互斥的覆蓋畫面：顯示一個就關掉另一個。
  const showBoard = useCallback(() => { setBoardActive(true); setHomeActive(false); }, []);
  const showHome = useCallback(() => { setHomeActive(true); setBoardActive(false); }, []);

  // TaskCard 的「開啟分頁」按鈕會 dispatch 一個 aiterm:focus-tab 視窗事件，
  // detail.tabId 是那張卡片對應的 PTY session id。把覆蓋畫面收起來、切到該分頁。
  useEffect(() => {
    const onFocusTab = (e: Event) => {
      const id = (e as CustomEvent<{ tabId?: string }>).detail?.tabId;
      if (!id) return;
      const tab = tabs.find((tb) => tb.ptySessionId === id) ?? tabs.find((tb) => tb.id === id);
      if (!tab) {
        // 分頁已經被關掉：不能毫無反應，讓發出請求的畫面（協作頁）告訴使用者。
        window.dispatchEvent(new CustomEvent("aiterm:focus-tab-missing", { detail: { tabId: id } }));
        return;
      }
      setHomeActive(false);
      setBoardActive(false);
      selectTab(tab.id);
    };
    window.addEventListener("aiterm:focus-tab", onFocusTab);
    return () => window.removeEventListener("aiterm:focus-tab", onFocusTab);
  }, [tabs, selectTab]);

  // 方法討論：開始後要切到討論用的 Claude Code 分頁。跟 aiterm:focus-tab 的差別是分頁可能還沒建好
  // （後端的開分頁事件與前端請求誰先到不一定），沒找到不是「分頁被關掉」，而是登記起來等接手。
  useEffect(() => {
    const onFocusWhenReady = (e: Event) => {
      const id = (e as CustomEvent<{ tabId?: string }>).detail?.tabId;
      if (!id) return;
      const tab = tabs.find((tb) => tb.ptySessionId === id);
      if (!tab) {
        pendingFocusRef.current.add(id);
        return;
      }
      setHomeActive(false);
      setBoardActive(false);
      selectTab(tab.id);
    };
    window.addEventListener("aiterm:focus-tab-when-ready", onFocusWhenReady);
    return () => window.removeEventListener("aiterm:focus-tab-when-ready", onFocusWhenReady);
  }, [tabs, selectTab]);

  // 登記著的請求：分頁出現（接手完成、狀態已更新）就切過去。使用者明確要這個分頁，
  // 不受接手時「不要打斷」判斷的限制。
  useEffect(() => {
    if (pendingFocusRef.current.size === 0) return;
    for (const tab of tabs) {
      if (tab.ptySessionId && pendingFocusRef.current.delete(tab.ptySessionId)) {
        setHomeActive(false);
        setBoardActive(false);
        selectTab(tab.id);
        break;
      }
    }
  }, [tabs, selectTab]);

  // Enterprise: pending task notification + skill toast
  const [pendingTask, setPendingTask] = useState<TaskPacket | null>(null);
  const [skillToast, setSkillToast] = useState<SkillInstalledPayload | null>(null);

  // Updated by each TerminalView's onRunningChange. Read (not written) by the
  // mcp-coordination-tab-spawned handler below to decide whether switching
  // focus to a newly agent-spawned tab would interrupt the user.
  const tabRunningRef = useRef<Map<string, boolean>>(new Map());

  // 先請求「分頁一建好就切過去」的 PTY session：後端開分頁的事件與前端的請求誰先到不一定，
  // 兩種順序都要能切（分頁已在→立刻切；還沒→登記，接手時切）。
  const pendingFocusRef = useRef<Set<string>>(new Set());

  // Sessions already adopted as a tab. A backend spawn emits its event once,
  // but the handler can still run twice: Tauri's `unlisten()` rejects
  // ("listeners[eventId].handlerId is undefined") often enough that a stale
  // listener survives cleanup and stays subscribed alongside the new one.
  // Two handlers, one event, two tabs on the *same* ptySessionId — which is
  // why the duplicates looked identical rather than like a second agent.
  // Checked here rather than inside the setTabs updater so `selectTab` below
  // never targets a tab we decided not to add, and so duplicates arriving in
  // the same tick (before tabs re-render) are still caught.
  const adoptedSessionsRef = useRef<Set<string>>(new Set());

  // Same guard, same reason, for the other handler in this effect that opens
  // a tab — a doubled listener would otherwise give one enterprise task two.
  const adoptedTasksRef = useRef<Set<string>>(new Set());

  // Listen for enterprise events
  useEffect(() => {
    const cleanups = [
      unlistenOnCleanup(onEnterpriseTaskReceived((packet) => {
        setPendingTask(packet);
      }), "enterprise:task-received"),

      unlistenOnCleanup(onEnterpriseTaskReady((payload: TaskReadyPayload) => {
        if (adoptedTasksRef.current.has(payload.task_id)) return;
        adoptedTasksRef.current.add(payload.task_id);
        // Create a new terminal tab that auto-starts the agent loop in the cloned repo.
        const newId = crypto.randomUUID();
        const goal = [
          payload.title,
          payload.description,
          payload.spec_content ? `\n\nSpec:\n${payload.spec_content}` : "",
        ].filter(Boolean).join("\n\n");

        setTabs((prev) => [
          ...prev,
          {
            id: newId,
            title: `⚙ ${payload.title.slice(0, 30)}`,
            type: "terminal" as const,
            initialCwd: payload.repo_dir,
            initialMission: { goal, maxSteps: payload.max_steps },
            enterpriseTask: {
              taskId: payload.task_id,
              workBranch: payload.work_branch,
              onComplete: payload.on_complete,
            },
          },
        ]);
        selectTab(newId);
      }), "enterprise:task-ready"),

      unlistenOnCleanup(onEnterpriseSkillInstalled((payload) => {
        setSkillToast(payload);
        setTimeout(() => setSkillToast(null), 8000);
      }), "enterprise:skill-installed"),

      unlistenOnCleanup(onCoordinationTabSpawned((payload) => {
        if (adoptedSessionsRef.current.has(payload.session_id)) return;
        adoptedSessionsRef.current.add(payload.session_id);
        const newId = crypto.randomUUID();
        const activeTab = tabsRef.current.find((tb) => tb.id === activeIdRef.current);
        const activeIsBusy = activeTab?.type === "terminal" && tabRunningRef.current.get(activeTab.id) === true;
        // Home/Board are separate overlays layered on top of `activeId` (see
        // their own state) — the busy check above only knows about the
        // background terminal tab, so on its own it doesn't stop a spawn from
        // yanking the user off Home or the Task Board the instant a card gets
        // dispatched. (Real bug found live: dragging a card to 待執行 dispatches
        // it, which spawns this event, which switched the user off the board.)
        const viewingOverlay = homeActiveRef.current || boardActiveRef.current;
        // Agent 協作頁同理：把模組拖給 Agent 就會派工，派工開出的分頁不能
        // 把使用者拉走（實機抓到：之後的拖曳全打在終端機上）。它是一般分頁
        // 不是覆蓋畫面，所以要另外看目前分頁的型別。
        const viewingAgentCanvas = !viewingOverlay && activeTab?.type === "agent-canvas";
        setTabs((prev) => [...prev, {
          id: newId,
          title: payload.command ? `Agent: ${payload.command}` : t.terminal_tab,
          type: "terminal",
          ptySessionId: payload.session_id,
          spawnedByAgent: true,
          spawnedCommand: payload.command ?? undefined,
        }]);
        if (!activeIsBusy && !viewingOverlay && !viewingAgentCanvas) {
          selectTab(newId);
        }
      }), "mcp-coordination-tab-spawned"),
    ];

    return () => {
      for (const cleanup of cleanups) cleanup();
    };
  }, [selectTab, t.terminal_tab]);

  const handleAddTab = useCallback(() => {
    // 每次開選單都重讀：設定改過、或 server 中途啟動／停止，都不必重開 App。
    void refreshDefaultBridge();
    setPickerOpen(true);
  }, [refreshDefaultBridge]);

  // 全域快捷鍵／托盤喚出視窗（見 src-tauri/src/resident）。
  // 聚焦輸入框交給首頁輸入框自己聽 aiterm:focus-input——其他畫面（終端機）沒有要搶的焦點。
  useEffect(() => {
    const cleanups = [
      unlistenOnCleanup(onFocusInput(() => {
        window.dispatchEvent(new CustomEvent("aiterm:focus-input"));
      }), "app://focus-input"),
      unlistenOnCleanup(onTrayNewTab(() => { handleAddTab(); }), "app://tray-new-tab"),
    ];
    return () => { for (const cleanup of cleanups) cleanup(); };
  }, [handleAddTab]);

  const handlePickerSelect = useCallback((type: TabType, opts?: TabOpenOpts) => {
    if (type === "remote-terminal") {
      // 遠端分頁要先問短碼／位址才知道要連誰。連上之後才建分頁——
      // 那時才有 connId 可以掛事件。
      setConnectOpen(true);
      return "";
    }
    const newId = crypto.randomUUID();
    let title = t.terminal_tab;
    if (type === "database") title = t.database_tab;
    if (type === "design") title = t.design_tab;
    if (type === "cross-db") title = t.cross_db_tab;
    if (type === "vcs") title = t.vcs_tab;
    if (type === "doc-converter") title = t.doc_converter_tab;
    if (type === "api-docs") title = t.api_docs_tab;
    if (type === "loop-studio") title = t.loop_studio_tab;
    if (type === "code-assistant") title = t.code_assistant_tab;
    if (type === "knowledge-base") title = t.knowledge_base_tab;
    if (type === "mail") title = t.mail_tab;
    if (type === "intake") title = t.intake_tab;
    if (type === "systems") title = t.systems_tab;
    if (type === "review") title = t.review_tab;
    if (type === "test-center") title = t.test_center_tab;
    if (type === "agent-canvas") title = t.agent_canvas_tab;
    if (type === "architecture") title = t.arch_tab;
    // 兩種來源要分得出來：選單挑「Claude Code」是使用者當下的意圖，換整顆圖示
    // 與標題才不會跟一般終端機混淆；設定的「新分頁預設啟用」則是背景行為，使用者
    // 點的是「終端機」，把它改名成 Claude Code 會讓人以為點錯了——那一種只在終端機
    // 圖示上加個徽章。其他分頁類型沒有 PTY，這個旗標對它們沒有意義。
    const claudeBridge: Tab["claudeBridge"] =
      type !== "terminal"
        ? undefined
        : opts?.claudeBridge
          ? "explicit"
          : defaultBridgeOnNewTabRef.current
            ? "default"
            : undefined;
    if (claudeBridge === "explicit") title = t.bridge_tab_title;
    setTabs((prev) => [...prev, {
      id: newId, title, type, claudeBridge,
      initialCwd: opts?.initialCwd,
      initialCommand: opts?.initialCommand,
      initialMission: opts?.initialMission,
    }]);
    selectTab(newId);
    setPickerOpen(false);
    // 回傳新分頁的 id：呼叫端（首頁的 AI 路由）需要知道自己開了哪一個，
    // 才能在猜錯時把它換掉。
    return newId;
  }, [t.terminal_tab, t.database_tab, t.design_tab, t.cross_db_tab, t.vcs_tab, t.doc_converter_tab, t.api_docs_tab, t.loop_studio_tab, t.code_assistant_tab, t.knowledge_base_tab, t.mail_tab, t.bridge_tab_title, selectTab]);

  /** 從審核台跳到某個專案的 Agent 協作：已經開著就切過去。 */
  const openAgentCanvas = useCallback((projectId: string, projectName: string) => {
    const open = tabsRef.current.find((x) => x.type === "agent-canvas" && x.agentCanvasProjectId === projectId);
    if (open) return selectTab(open.id);
    const id = crypto.randomUUID();
    setTabs((prev) => [...prev, { id, title: t.agent_canvas_tab, type: "agent-canvas", agentCanvasProjectId: projectId, agentCanvasProjectName: projectName || undefined }]);
    selectTab(id);
  }, [t.agent_canvas_tab, selectTab]);

  // ── 啟動請求（從 Finder／檔案管理員開資料夾、x-terminal-emulator -e …）──
  // 等待使用者確認的腳本請求，一次顯示一個。id 是單調遞增的流水號（不是 scriptPath：
  // 同一個路徑可以被排進佇列兩次），給對話框當 key，讓每個排隊的腳本都拿到全新的
  // 元件實例——否則 React 會重用同一個實例，autoFocus 不會重新觸發，滑鼠點過「執行」
  // 之後下一個對話框的焦點就還停在「執行」上。
  const [scriptQueue, setScriptQueue] = useState<Array<{ id: number; cwd?: string; scriptPath: string; command: string }>>([]);
  const scriptIdRef = useRef(0);

  // App.tsx 在 pathname 不是 "/"（設定、引導）時，把 TerminalApp 包進
  // visibility:hidden + pointer-events:none。啟動請求在那時到達的話，開出來的分頁
  // 與腳本確認對話框使用者都看不到，所以先導回 "/"。pathname 放 ref：跟其它 ref 一樣
  // 在 effect 裡更新，handler 不必為它重建。
  const navigate = useNavigate();
  // 其他畫面（例如 Agent 協作的「接著談」）請終端機頁開一個分頁並執行指令。
  // 由這裡自己開分頁、自己執行（跟使用者手動打指令一樣），不是後端先開好再讓前端接手。
  useEffect(() => {
    const onOpenTerminal = (e: Event) => {
      const d = (e as CustomEvent<{ cwd?: string; command?: string }>).detail;
      if (!d?.command) return;
      setHomeActive(false);
      setBoardActive(false);
      handlePickerSelect("terminal", { initialCwd: d.cwd, initialCommand: d.command });
    };
    window.addEventListener("aiterm:open-terminal", onOpenTerminal);
    return () => window.removeEventListener("aiterm:open-terminal", onOpenTerminal);
  }, [handlePickerSelect]);

  // 設定 → 專案：打開某個專案的某個功能。已經開著的分頁就切過去，要看哪個專案由該畫面自己取。
  useEffect(() => {
    const onOpenProject = (e: Event) => {
      const { view, id, name } = (e as CustomEvent<{ view: ProjectView; id: string; name: string }>).detail;
      if (view === "board") return showBoard();
      if (view === "agent-canvas") return openAgentCanvas(id, name);
      const open = tabsRef.current.find((x) => x.type === view);
      if (open) selectTab(open.id);
      else handlePickerSelect(view);
    };
    window.addEventListener(OPEN_PROJECT_EVENT, onOpenProject);
    return () => window.removeEventListener(OPEN_PROJECT_EVENT, onOpenProject);
  }, [handlePickerSelect, openAgentCanvas, selectTab, showBoard]);

  const { pathname } = useLocation();
  const pathnameRef = useRef(pathname);
  useEffect(() => {
    pathnameRef.current = pathname;
  }, [pathname]);

  const handleLaunchRequest = useCallback((req: LaunchRequest) => {
    if (pathnameRef.current !== "/") {
      // 同一批有好幾個請求時，導覽還沒 commit、ref 也還沒更新，先樂觀地標成 "/"，
      // 免得每個請求都多推一筆歷史。
      pathnameRef.current = "/";
      navigate("/");
    }
    const isWindows = navigator.platform.toLowerCase().startsWith("win");
    const plan = planLaunch(req, isWindows);
    if (plan.kind === "open") {
      handlePickerSelect("terminal", { initialCwd: plan.cwd, initialCommand: plan.command });
    } else {
      const id = ++scriptIdRef.current;
      setScriptQueue((q) => [...q, { id, cwd: plan.cwd, scriptPath: plan.scriptPath, command: plan.command }]);
    }
  }, [handlePickerSelect, navigate]);
  // 用 ref 呼叫最新的 handler，讓下面那個 effect 不必因為 handler 換了而重新訂閱。
  // 跟上面的 tabsRef／activeIdRef 一樣在 effect 裡更新，不在 render 期間寫 ref。
  const launchHandlerRef = useRef(handleLaunchRequest);
  useEffect(() => {
    launchHandlerRef.current = handleLaunchRequest;
  }, [handleLaunchRequest]);

  useEffect(() => {
    const doDrain = async () => {
      try {
        const requests = await takeLaunchRequests();
        // 注意：這裡**不能**檢查「effect 已被 cleanup」。請求一旦從後端佇列取走
        // 就只存在這個陣列裡；StrictMode 開發模式下第一個 effect 實例被 cleanup
        // 後它的 await 才回來，若在此丟掉，那些請求就永久遺失。ref 永遠指向
        // 最新的 handler，元件真的卸載時 setState 是 no-op。
        for (const r of requests) launchHandlerRef.current(r);
      } catch (e) {
        console.warn("take_launch_requests 失敗:", e);
      }
    };
    // 排空必須串行：兩次重疊的 take 可能不照順序 resolve，B 批就會比 A 批先開分頁。
    // doDrain 自己吞掉錯誤，所以這條 promise 鏈不會斷。
    let chain: Promise<void> = Promise.resolve();
    const drain = () => (chain = chain.then(doDrain, doDrain));
    // **先訂閱、再排空**：訂閱完成之後入列的請求一定有事件通知；訂閱之前入列的
    // （冷啟動 argv、macOS 的 Opened）由這次排空取到。後端 take 是原子的，
    // 重複呼叫取到的集合互不相交，不會重複開分頁。
    const pendingUnlisten = onLaunchRequestPending(() => void drain());
    void pendingUnlisten.then(() => drain()).catch(() => {});
    return unlistenOnCleanup(pendingUnlisten, "launch-request-pending");
  }, []);

  const currentScript = scriptQueue[0];
  // 不可以在 setScriptQueue 的 updater 裡呼叫 handlePickerSelect：updater 必須是
  // 純的，StrictMode 會把它跑兩次，而那會開出兩個分頁。先讀目前值、再各自 set。
  const finishScript = useCallback((run: boolean) => {
    const head = scriptQueue[0];
    if (!head) return;
    setScriptQueue((q) => q.slice(1));
    handlePickerSelect("terminal", {
      initialCwd: head.cwd,
      initialCommand: run ? head.command : undefined,
    });
  }, [scriptQueue, handlePickerSelect]);

  // 首頁 AI 路由開出一個分頁（非降級結果）：記住它，讓 RouteHint 能在
  // 這個分頁上顯示「AI 判斷你要的是 X 分頁——不對？換成…」。
  const handleAiRouted = useCallback((tabId: string, route: RouteResult) => {
    setRouteHint({ tabId, type: route.type, userText: route.userText });
  }, []);

  const handleCloseTab = useCallback(async (
    id: string,
    options?: { skipGuard?: boolean },
  ): Promise<boolean> => {
    // skipGuard：自動關閉（useAutoCloseFinishedTabs）用的逃生門——這是
    // 背景動作，沒有人在看著會去按 runCloseGuard 可能跳出的確認框，硬跑
    // 那條路徑只會讓分頁卡住關不掉，還會把使用者正在看的分頁搶走去顯示
    // 那個永遠沒人會點的框。手動關閉（Ctrl+W、分頁 ✕、TaskCard 刪除）都
    // 不帶這個旗標，行為完全不變。
    const canClose = options?.skipGuard
      ? true
      : await runCloseGuard(id, activeIdRef.current, closeGuardsRef.current.get(id), setActiveId);
    if (!canClose) return false;
    // 關掉的剛好是目前的 remote 分頁：釋放這個位置，不留著一個指向已經不存在
    // 分頁的 id。
    setRemoteTabId((prev) => (prev === id ? null : prev));
    // 同一個道理：ConnectDialog 開著、要求重新連線的正是這個分頁時，
    // Ctrl+W 把它關掉不能留著一個指向已經不存在分頁的 reconnectTabId——
    // 不然 ConnectDialog 完成連線流程時，會嘗試更新一個不存在的分頁。
    //
    // **不變量，下面 ConnectDialog.onConnected 依賴它**：這一行跟下面
    // 緊接著移除分頁的 setTabs 呼叫，兩者之間沒有 await 打斷，屬於同一次
    // React 批次更新——任何讀到其中一個新值的地方，一定也會同時讀到
    // 另一個。ConnectDialog.onConnected 因此可以放心假設「reconnectTabId
    // 讀到非 null，代表分頁必然還在」，不需要另外檢查一次（那邊的註解
    // 有寫這個推論，這裡是反向的提醒）。如果以後在這兩個 setState 中間
    // 插入 await，或是在別的地方新增第二個會移除分頁的路徑，這個不變量
    // 就會被打破，要一併檢查 onConnected 那邊的假設還成不成立。
    setReconnectTabId((prev) => (prev === id ? null : prev));
    // 這裡不能直接呼叫 selectTab：它內部也會呼叫 setTabs，巢狀呼叫等於在
    // 同一個 state 的更新佇列還在處理時再次 dispatch 同一個 state。改成
    // 清除跟著同一個 updater 的回傳值一起算，不另外呼叫 setTabs。
    setTabs((prev) => {
      const idx = prev.findIndex((t) => t.id === id);
      if (idx === -1) return prev;

      const nextTabs = prev.filter((t) => t.id !== id);
      // If we close the last tab, create a new fresh one so the window isn't empty
      if (nextTabs.length === 0) {
        const newId = crypto.randomUUID();
        setActiveId(newId);
        // 這條路徑是「關掉最後一個分頁時自動補一個」，不是使用者挑的，
        // 所以算 default 來源：標題用預設的終端機名稱，不改名。
        const bridged = defaultBridgeOnNewTabRef.current;
        return [{ id: newId, title: t.terminal_tab, type: "terminal", claudeBridge: bridged ? "default" as const : undefined }];
      }

      // If closing active tab, switch to adjacent tab
      if (activeIdRef.current === id) {
        const nextActive = nextTabs[Math.min(idx, nextTabs.length - 1)];
        setActiveId(nextActive.id);
        // 切過去的鄰居可能正帶著提示點，一併清掉——與 selectTab 同一條規則，
        // 只是這裡在同一個 updater 裡純粹地做完，不需要第二次 setTabs。
        return nextTabs.map((t) => (t.id === nextActive.id ? { ...t, attention: undefined } : t));
      }
      return nextTabs;
    });
    return true;
  }, []);

  // TaskCard 的刪除流程，使用者確認「連分頁一起關閉」後會 dispatch 一個
  // aiterm:close-tab 視窗事件（detail.tabId 是 PTY session id）。後端
  // tasks_delete 的 close_tab 只會關掉背後的 PTY session，不會動到這個
  // 元件自己的 tabs 陣列——這個檔案唯一會移除分頁的地方是 handleCloseTab，
  // 所以要靠這個事件把兩邊接起來，分頁才會真的從畫面上消失。
  useEffect(() => {
    const onCloseTab = (e: Event) => {
      const detail = (e as CustomEvent<{ tabId?: string; skipGuard?: boolean }>).detail;
      const id = detail?.tabId;
      if (!id) return;
      const tab = tabs.find((tb) => tb.ptySessionId === id) ?? tabs.find((tb) => tb.id === id);
      if (!tab) return;
      void handleCloseTab(tab.id, { skipGuard: detail?.skipGuard });
    };
    window.addEventListener("aiterm:close-tab", onCloseTab);
    return () => window.removeEventListener("aiterm:close-tab", onCloseTab);
  }, [tabs, handleCloseTab]);

  // RouteHint 的「換成…」：關掉猜錯的那個分頁，用同一句 userText 重開成
  // 使用者選的類型，並把提示狀態指向新分頁。
  const handleRouteHintPick = useCallback(async (type: TabType) => {
    if (!routeHint) return;
    const { tabId: oldId, userText } = routeHint;
    // 終端機／程式庫協助／LoopStudio 分頁都可能註冊 close guard，所以這裡
    // 一定要 await：否則確認框還開著，新分頁就先開出來搶走焦點，舊分頁會
    // 帶著一個看不見的對話框卡住關不掉。
    // 使用者取消關閉時也不該開新分頁——他要的是留在原地。
    const closed = await handleCloseTab(oldId);
    if (!closed) return;
    const opts: TabOpenOpts | undefined =
      type === "terminal" ? { initialMission: { goal: userText, maxSteps: 20 } } : undefined;
    const newId = handlePickerSelect(type, opts);
    setRouteHint({ tabId: newId, type, userText });
  }, [routeHint, handleCloseTab, handlePickerSelect]);

  const handleRename = useCallback((id: string, newTitle: string) => {
    setTabs((prev) => prev.map((t) => (t.id === id ? { ...t, title: newTitle } : t)));
  }, []);

  // 順序不需要另外儲存：saveSessionTabs 就是照陣列順序寫進 localStorage 的。
  const handleReorder = useCallback((from: number, to: number) => {
    setTabs((prev) => reorderTabs(prev, from, to));
  }, []);

  // 每個分頁各自的通知冷卻時間戳記。用 ref 而非 state：它只被
  // handleAttention 這個事件處理器讀寫，不影響任何渲染，用 state
  // 只會讓 handleAttention 每次都換一個新的參考。
  const notifyCooldownRef = useRef<Map<string, number>>(new Map());

  // 一個 attention 事件 → 兩個互相獨立的決定。規則本體在 routeAttention
  // （src/lib/terminalAttention.ts），那裡有單元測試釘住「提示點看分頁、
  // 通知看視窗焦點」這兩者不能被合併。
  const handleAttention = useCallback((tabId: string, tabTitle: string, kind: AttentionKind) => {
    const { badge, notify } = routeAttention({
      isActiveTab: activeIdRef.current === tabId,
      windowFocused: windowFocusedRef.current,
      kind,
    });

    if (badge) {
      setTabs((prev) => prev.map((t) => (t.id === tabId ? { ...t, attention: badge } : t)));
    }

    if (notify) {
      const bodyKey = notifyBodyKeyFor(kind);
      const now = Date.now();
      if (bodyKey && isPastNotifyCooldown(notifyCooldownRef.current.get(tabId), now)) {
        // 時間戳記要在這裡、同步地、在 ensureNotificationPermission() 這個
        // 非同步流程「開始之前」就寫入冷卻 Map——不是等它 resolve 之後才寫。
        // 這個分頁如果在權限 promise 回來之前又響了好幾次 bell，那些事件
        // 會在各自呼叫這裡時同步檢查冷卻 Map；如果時間戳記要等 resolve
        // 才寫入，這些事件會全部在還沒人動過 Map 的那一刻就通過冷卻檢查，
        // 排隊各自送出通知——冷卻機制形同虛設，防不了它原本要防的那種
        // 連環 bell。同步先佔位，才能讓同一個 tick 內的後續事件立刻被擋。
        notifyCooldownRef.current.set(tabId, now);
        ensureNotificationPermission().then((granted) => {
          if (granted) sendNotification({ title: tabTitle, body: t[bodyKey] });
        }).catch(() => { /* 通知失敗不是使用者能處理的事 */ });
      }
    }
  }, [t]);

  // 方法討論有決定了：使用者多半正在 Claude Code 分頁裡，用分頁徽章（視窗沒在前景時再加桌面通知）叫他回協作頁確認。
  // 不自動切回去——他可能正在讀 AI 的回覆，搶走畫面比脫勾更糟。
  useEffect(() => {
    const onDecisionReady = () => {
      for (const tab of tabsRef.current) {
        if (tab.type === "agent-canvas") handleAttention(tab.id, tab.title, "waiting");
      }
    };
    window.addEventListener("aiterm:discussion-decision-ready", onDecisionReady);
    return () => window.removeEventListener("aiterm:discussion-decision-ready", onDecisionReady);
  }, [handleAttention]);

  // Global Keyboard shortcuts for Tab Management
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      // Don't intercept if modifier is missing
      if (!e.ctrlKey) return;
      
      if (e.key === "b" || e.key === "B") {
        e.preventDefault();
        setIsSidebarOpen((prev) => !prev);
      } else if (e.key === "t" || e.key === "T") {
        e.preventDefault();
        handleAddTab();
      } else if (e.key === "w" || e.key === "W") {
        e.preventDefault();
        // 首頁／工作看板沒有可關的分頁——不擋掉會靜默關掉背景那個看不見的分頁。
        if (homeActiveRef.current || boardActiveRef.current) return;
        handleCloseTab(activeIdRef.current);
      } else if (e.key === "Tab") {
        e.preventDefault();
        const currentTabs = tabsRef.current;
        if (currentTabs.length <= 1) return;
        
        const currentId = activeIdRef.current;
        const idx = currentTabs.findIndex((t) => t.id === currentId);
        if (e.shiftKey) {
          // Prev tab
          const prevIdx = (idx - 1 + currentTabs.length) % currentTabs.length;
          selectTab(currentTabs[prevIdx].id);
        } else {
          // Next tab
          const nextIdx = (idx + 1) % currentTabs.length;
          selectTab(currentTabs[nextIdx].id);
        }
      } else if (e.key === "0") {
        // Windows/Linux 的 webview 用 Ctrl+0 重設縮放，一定要擋掉。
        // macOS 的重設縮放是 Cmd+0，不衝突。
        e.preventDefault();
        showHome();
      } else if (e.key >= "1" && e.key <= "9") {
        // Go to specific tab (1-indexed)
        const i = parseInt(e.key, 10) - 1;
        const currentTabs = tabsRef.current;
        if (i >= 0 && i < currentTabs.length) {
          e.preventDefault();
          selectTab(currentTabs[i].id);
        }
      }
    };
    
    // Use capture phase to intercept before xterm.js potentially swallows them
    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [handleAddTab, handleCloseTab, selectTab, showHome]);

  useEffect(() => {
    if (!isDragging) return;
    const onMouseMove = (e: MouseEvent) => {
      // Limit width between 180px and 600px
      const newWidth = Math.max(180, Math.min(e.clientX, 600));
      setSidebarWidth(newWidth);
    };
    const onMouseUp = () => {
      setIsDragging(false);
    };
    window.addEventListener("mousemove", onMouseMove);
    window.addEventListener("mouseup", onMouseUp);
    return () => {
      window.removeEventListener("mousemove", onMouseMove);
      window.removeEventListener("mouseup", onMouseUp);
    };
  }, [isDragging]);

  const toggleSidebar = useCallback(() => setIsSidebarOpen(o => !o), []);

  // 首頁不是分頁，標題列要退回 TitleBar 的預設值（"AITerm"），不能沿用
  // 背景分頁的標題／AI 摘要。
  const activeTabForTitle = homeActive || boardActive ? undefined : tabs.find((t) => t.id === activeId);
  const titleBarText = activeTabForTitle
    ? (activeTabForTitle.type === "terminal" && activeTabForTitle.aiSummary
        ? `${displayTabTitle(activeTabForTitle, t)} - ${activeTabForTitle.aiSummary}`
        : displayTabTitle(activeTabForTitle, t))
    : undefined;

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", backgroundColor: "#0c0c0c", position: "relative" }}>
      <TitleBar title={titleBarText} />
      <ComputerApprovalDialog />
      {windowClose.pending && (
        <CloseConfirmDialog
          title={t.win_close_title}
          body={
            <>
              <p style={{ margin: "0 0 8px" }}>{t.win_close_body}</p>
              <ul style={{ margin: 0, paddingLeft: 18 }}>
                {windowClose.pending.map((b) => (
                  <li key={b.tabId}>
                    {b.title} — {t[`win_close_reason_${b.reason}` as const]}
                  </li>
                ))}
              </ul>
            </>
          }
          confirmLabel={t.term_close_discard}
          cancelLabel={t.term_close_cancel}
          onConfirm={windowClose.confirm}
          onCancel={windowClose.cancel}
        />
      )}
      <div style={{ display: "flex", flexDirection: "row", flex: 1, minHeight: 0, position: "relative" }}>
      <div>
        <TabBar
          tabs={tabs}
          activeId={activeId}
          onSelect={selectTab}
          onClose={handleCloseTab}
          onAdd={handleAddTab}
          onRename={handleRename}
          onReorder={handleReorder}
          isSidebarOpen={isSidebarOpen}
          onToggle={toggleSidebar}
          width={sidebarWidth}
          hasUpdate={hasUpdate}
          mailUnreadCount={mailUnreadCount}
          reviewCount={reviewCount}
          mailFailedAccountCount={mailFailedAccountCount}
          onHome={showHome}
          homeActive={homeActive}
          onBoard={showBoard}
          boardActive={boardActive}
          remoteTabId={remoteTabId}
        />
      </div>
      
      {pickerOpen && (
        <div className="aiterm-new-tab-picker-popup" style={{ position: 'absolute', left: '80px', bottom: '60px', zIndex: 1000 }}>
          <NewTabPicker onSelect={handlePickerSelect} onClose={() => setPickerOpen(false)} />
        </div>
      )}
      <ConsentDialog tabs={tabs.map((x) => ({ id: x.id, title: x.title, ptySessionId: x.ptySessionId }))} />
      {currentScript && (
        <LaunchScriptConfirm
          key={currentScript.id}
          scriptPath={currentScript.scriptPath}
          onRun={() => finishScript(true)}
          onSkip={() => finishScript(false)}
        />
      )}
      {connectOpen && (
        <ConnectDialog
          onCancel={() => {
            setConnectOpen(false);
            // 沒清的話，使用者從工具列按了連線鈕、又按取消，下一次改從
            // ADD TAB 開新分頁走正常流程，會被誤判成「這是剛才那個分頁
            // 要求的重新連線」，錯誤地更新舊分頁而不是開新分頁。
            setReconnectTabId(null);
          }}
          onConnected={(connId, sas, hostLabel) => {
            setConnectOpen(false);
            if (reconnectTabId) {
              const targetId = reconnectTabId;
              setReconnectTabId(null);
              // 這裡不需要另外判斷 targetId 指的分頁還在不在（先前兩版
              // 都在這裡加過一層「存不存在」檢查，一版用同步讀外部變數的
              // 寫法在正常路徑也誤判、一版可能永遠讀不到真正的競態）——
              // handleCloseTab（Ctrl+W 等關閉分頁的唯一入口，這個檔案裡
              // 移除分頁只有那一處 setTabs(prev => prev.filter(...))）
              // 在同一段沒有中斷的同步程式碼裡，把清空 reconnectTabId
              // 跟真正移除分頁這兩個 setState 一起呼叫——React 會把它們
              // 批次成同一次更新，任何讀到其中一個新值的地方，一定也會
              // 同時讀到另一個。也就是說：只要這裡的 reconnectTabId 讀到
              // 非 null，代表移除分頁那次更新根本還沒發生，targetId 指的
              // 分頁在這個當下必然還在——不可能出現「reconnectTabId 還
              // 沒清、但分頁已經不見」這種中間狀態，不需要再檢查一次。
              setTabs((prev) =>
                prev.map((tab) =>
                  tab.id === targetId
                    ? {
                        ...tab,
                        title: `${t.remote_terminal_tab}：${hostLabel}`,
                        remoteConnId: connId,
                        remoteHostLabel: hostLabel,
                        remoteSas: sas,
                      }
                    : tab,
                ),
              );
              selectTab(targetId);
              return;
            }
            const newId = crypto.randomUUID();
            setTabs((prev) => [
              ...prev,
              {
                id: newId,
                title: `${t.remote_terminal_tab}：${hostLabel}`,
                type: "remote-terminal",
                remoteConnId: connId,
                remoteHostLabel: hostLabel,
                // 這一端算出的驗證碼，要唸給對方核對。跟著連線的回傳值走而
                // 不是事件——事件會在這個分頁掛載之前就發出去。
                remoteSas: sas,
              },
            ]);
            selectTab(newId);
          }}
        />
      )}
      {/* Resizer divider disabled for layout [2] fixed 76px slim sidebar */}
      <div style={{ flex: 1, position: "relative", minWidth: 0 }}>
        {/* 首頁蓋在同一塊內容區。分頁一律留在 DOM 裡（見下方 isActive 附近的
            註解），所以這裡不能改成三元運算把分頁換掉。 */}
        {homeActive && (
          <HomeView onOpenTab={handlePickerSelect} tabs={tabs} onSelectTab={selectTab} onAiRouted={handleAiRouted} />
        )}
        {boardActive && <TaskBoardView />}
        {/* AI 路由猜錯分頁類型的反悔提示：只在猜出來的那個分頁正在前景時顯示。 */}
        {!homeActive && !boardActive && routeHint && routeHint.tabId === activeId && (
          <RouteHint
            pickedType={routeHint.type}
            onPick={handleRouteHintPick}
            onDismiss={() => setRouteHint(null)}
          />
        )}
        {tabs.map((tab) => {
          const isActive = tab.id === activeId && !homeActive && !boardActive;
          return (
            <div
              key={tab.id}
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                right: 0,
                bottom: 0,
                // HIDDEN LAYOUT TRICK: 
                // Do NOT use display:none or unmount. Xterm.js will crash on resize if it has no dimensions!
                visibility: isActive ? "visible" : "hidden",
                zIndex: isActive ? 1 : -1,
                pointerEvents: isActive ? "auto" : "none",
              }}
            >
              {tab.type === "database" ? (
                <DatabaseView
                  tabId={tab.id}
                  isActive={isActive}
                  dbConnectionId={tab.dbConnectionId}
                  onConnectionSelected={(connId) => {
                    setTabs((prev) =>
                      prev.map((t) => t.id === tab.id ? { ...t, dbConnectionId: connId } : t)
                    );
                  }}
                  remoteOwner={remoteTabId}
                  onRemoteOwnerChange={setRemoteTabId}
                />
              ) : tab.type === "design" ? (
                <DesignView isActive={isActive} tabId={tab.id} remoteOwner={remoteTabId} onRemoteOwnerChange={setRemoteTabId} />
              ) : tab.type === "cross-db" ? (
                <CrossDbView tabId={tab.id} remoteOwner={remoteTabId} onRemoteOwnerChange={setRemoteTabId} />
              ) : tab.type === "vcs" ? (
                <VcsView sessionId={lastTerminalPtyId} isActive={isActive} />
              ) : tab.type === "doc-converter" ? (
                <DocConverterView isActive={isActive} />
              ) : tab.type === "api-docs" ? (
                <ApiDocsView isActive={isActive} />
              ) : tab.type === "loop-studio" ? (
                <LoopStudioView
                  sessionId={lastTerminalPtyId ?? undefined}
                  tabId={tab.id}
                  registerCloseGuard={registerCloseGuard}
                  unregisterCloseGuard={unregisterCloseGuard}
                  registerBusyProbe={registerBusyProbe}
                  unregisterBusyProbe={unregisterBusyProbe}
                />
              ) : tab.type === "code-assistant" ? (
                <CodeAssistantView
                  isActive={isActive}
                  tabId={tab.id}
                  registerCloseGuard={registerCloseGuard}
                  unregisterCloseGuard={unregisterCloseGuard}
                  registerBusyProbe={registerBusyProbe}
                  unregisterBusyProbe={unregisterBusyProbe}
                />
              ) : tab.type === "knowledge-base" ? (
                <KnowledgeBaseView isActive={isActive} />
              ) : tab.type === "architecture" ? (
                <ArchitectureView isActive={isActive} />
              ) : tab.type === "agent-canvas" ? (
                <AgentCanvasView
                  isActive={isActive}
                  initialProjectId={tab.agentCanvasProjectId ?? null}
                  onProjectChange={(projectId, projectName) =>
                    setTabs((prev) =>
                      prev.map((t) =>
                        t.id === tab.id ? { ...t, agentCanvasProjectId: projectId, agentCanvasProjectName: projectName || undefined } : t,
                      ),
                    )
                  }
                />
              ) : tab.type === "intake" ? (
                <IntakeView />
              ) : tab.type === "review" ? (
                <ReviewView isActive={isActive} onCount={setReviewCount} onOpenProject={openAgentCanvas} />
              ) : tab.type === "test-center" ? (
                <TestCenterView onOpenCanvas={openAgentCanvas} />
              ) : tab.type === "systems" ? (
                <SystemsView />
              ) : tab.type === "mail" ? (
                <MailView isActive={isActive} onMessageRead={refreshMailUnread} />
              ) : tab.type === "remote-terminal" ? (
                // key={tab.remoteConnId}：連線切換時強制 React 把舊的
                // RemoteTerminalView 整個卸載、掛一個全新的實例，而不是
                // 保留舊實例只換 props。RemoteTerminalView 內部有十幾個
                // 只在掛載當下初始化一次的 state（phase、connectedAtRef/
                // elapsedMs、liveRows、hostRows、bookmarksOpen、
                // agentPanelOpen、hostPlatform，還有 useTerminalBlocks
                // 自己的 blocks/isAlternateBuffer，以及 xterm 實例本身）
                // ——connId prop 換了值不會讓它們自動歸零，用 key 換掉
                // 整個實例才能保證乾淨的起始狀態，不需要在元件內部逐一
                // 手動清空、也不會有漏清某個 state 的風險。舊實例卸載
                // 時，既有的斷線 effect（disconnectTimerRef，[connId]
                // 依賴）會照常觸發，正確斷掉舊連線，不需要另外處理。
                <RemoteTerminalView
                  key={tab.remoteConnId}
                  tabId={tab.id}
                  connId={tab.remoteConnId ?? ""}
                  sas={tab.remoteSas ?? ""}
                  isActive={isActive}
                  hostLabel={tab.remoteHostLabel ?? ""}
                  onConnectClick={() => {
                    setReconnectTabId(tab.id);
                    setConnectOpen(true);
                  }}
                />
              ) : (
                <TerminalView
                  isActive={isActive}
                  initialCwd={tab.initialCwd}
                  initialCommand={tab.initialCommand}
                  initialMission={tab.initialMission}
                  enterpriseTask={tab.enterpriseTask}
                  claudeBridge={tab.claudeBridge !== undefined}
                  onSessionCreated={(ptyId) => {
                    setTabs((prev) =>
                      prev.map((t) => t.id === tab.id ? { ...t, ptySessionId: ptyId } : t)
                    );
                    setLastTerminalPtyId(ptyId);
                  }}
                  shareKey={tab.shareKey}
                  onShareKeyChange={(shareKey) =>
                    setTabs((prev) => prev.map((t) => (t.id === tab.id ? { ...t, shareKey } : t)))
                  }
                  onAgentProgress={(done, total) => {
                    setTabs((prev) => setTabAgentProgress(prev, tab.id, { done, total }));
                  }}
                  onMissionEnd={() => {
                    // 「進行中的任務」只該列真的在跑的——任務結束（成功或失敗）就清掉，
                    // 不用 status 欄位標記完成/失敗，那個訊號已經由 onAttention 負責。
                    setTabs((prev) => setTabAgentProgress(prev, tab.id, undefined));
                  }}
                  onSummaryUpdate={(summary) => {
                    setTabs((prev) =>
                      prev.map((t) => t.id === tab.id ? { ...t, aiSummary: summary } : t)
                    );
                  }}
                  onCwdChange={(cwd) => {
                    setTabs((prev) =>
                      prev.map((t) => t.id === tab.id ? { ...t, cwd } : t)
                    );
                    // 傳上一次的目錄進去：相同就不記錄。理由見 recordProject
                    // 的註解——沒有這個，開機本身就會洗掉整份最近專案清單。
                    recordProject(cwd, tab.cwd);
                  }}
                  onAttention={(kind) => handleAttention(tab.id, tab.title, kind)}
                  externalSessionId={tab.spawnedByAgent ? tab.ptySessionId : undefined}
                  externalCommand={tab.spawnedByAgent ? tab.spawnedCommand : undefined}
                  onRunningChange={(isRunning) => { tabRunningRef.current.set(tab.id, isRunning); }}
                  onClaudeDetected={onClaudeDetected}
                  initialSuggestionGoal={tab.suggestionGoal}
                  onSuggestionGoalChange={(goal) => {
                    setTabs((prev) =>
                      prev.map((t) => t.id === tab.id ? { ...t, suggestionGoal: goal || undefined } : t)
                    );
                  }}
                  initialSuggestionMilestones={tab.suggestionMilestones}
                  onSuggestionMilestonesChange={(next) => {
                    setTabs((prev) =>
                      prev.map((t) => t.id === tab.id ? { ...t, suggestionMilestones: next } : t)
                    );
                  }}
                  tabId={tab.id}
                  remoteOwner={remoteTabId}
                  onRemoteOwnerChange={setRemoteTabId}
                  registerCloseGuard={registerCloseGuard}
                  unregisterCloseGuard={unregisterCloseGuard}
                  registerBusyProbe={registerBusyProbe}
                  unregisterBusyProbe={unregisterBusyProbe}
                />
              )}
            </div>
          );
        })}
      </div>
      </div>{/* end sidebar+content row */}

      {/* Enterprise: Background Task Progress Panel (10.2) */}
      {(() => {
        // 首頁的 RunningTasks 已經涵蓋「顯示進行中任務」的職責且更完整
        // （不受 enterpriseTask / activeId 過濾限制），停在首頁時這個浮動
        // 面板不渲染，避免兩者重複出現、且較不完整的這個漏掉 activeId 那筆。
        if (homeActive || boardActive) return null;
        const bgTasks = tabs.filter(
          (t) => t.type === "terminal" && t.enterpriseTask && t.agentProgress && t.id !== activeId
        );
        if (bgTasks.length === 0) return null;
        return (
          <div style={{
            position: "fixed", top: 16, right: 16, zIndex: 9998,
            display: "flex", flexDirection: "column", gap: 8,
          }}>
            {bgTasks.map((t) => {
              const prog = t.agentProgress!;
              const pct = Math.round((prog.done / Math.max(prog.total, 1)) * 100);
              return (
                <div
                  key={t.id}
                  onClick={() => selectTab(t.id)}
                  style={{
                    background: "#1e1e2e", border: "1px solid #3a3a6a", borderRadius: 6,
                    padding: "8px 14px", minWidth: 220, cursor: "pointer",
                    boxShadow: "0 2px 12px rgba(0,0,0,0.5)",
                  }}
                >
                  <div style={{ fontSize: 11, color: "#888", marginBottom: 4 }}>
                    ⚙ {t.title}
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <div style={{ flex: 1, height: 4, background: "#333", borderRadius: 2 }}>
                      <div style={{ width: `${pct}%`, height: "100%", background: "#4a9eff", borderRadius: 2, transition: "width 0.3s" }} />
                    </div>
                    <span style={{ fontSize: 11, color: "#aaa", flexShrink: 0 }}>
                      {prog.done}/{prog.total}
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        );
      })()}

      {/* Enterprise: Task Notification Panel */}
      {pendingTask && (
        <div style={{
          position: "fixed", bottom: 24, right: 24, zIndex: 9999,
          background: "#1e1e2e", border: "1px solid #4a4a6a", borderRadius: 8,
          padding: "16px 20px", maxWidth: 360, color: "#e0e0f0",
          boxShadow: "0 4px 24px rgba(0,0,0,0.6)",
        }}>
          <div style={{ fontSize: 11, color: "#888", marginBottom: 4 }}>Enterprise Task</div>
          <div style={{ fontWeight: 600, marginBottom: 4 }}>{pendingTask.title}</div>
          <div style={{ fontSize: 13, color: "#aaa", marginBottom: 12, whiteSpace: "pre-wrap" }}>
            {pendingTask.description}
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button
              onClick={() => {
                enterpriseAcceptTask(pendingTask).catch(console.error);
                setPendingTask(null);
              }}
              className="aiterm-btn aiterm-btn--primary"
              style={{ flex: 1 }}
            >
              Execute
            </button>
            <button
              onClick={() => {
                enterpriseRejectTask(pendingTask.task_id).catch(console.error);
                setPendingTask(null);
              }}
              className="aiterm-btn aiterm-btn--danger"
              style={{ flex: 1 }}
            >
              Reject
            </button>
          </div>
        </div>
      )}

      {/* Enterprise: Skill Installed Toast */}
      {skillToast && (
        <div style={{
          position: "fixed", bottom: 24, left: "50%", transform: "translateX(-50%)",
          zIndex: 9999, background: "#1e2e1e", border: "1px solid #4a6a4a", borderRadius: 8,
          padding: "12px 20px", color: "#e0f0e0",
          boxShadow: "0 4px 24px rgba(0,0,0,0.6)",
        }}>
          <span style={{ marginRight: 8 }}>✓</span>
          Skill installed: <strong>{skillToast.skill_id}</strong> v{skillToast.version}
          <button
            onClick={() => setSkillToast(null)}
            className="aiterm-btn aiterm-btn--ghost"
            style={{ marginLeft: 12 }}
          >
            ✕
          </button>
        </div>
      )}
    </div>
  );
}
