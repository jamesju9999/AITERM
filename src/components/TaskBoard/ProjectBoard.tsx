import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { createPortal } from "react-dom";
import { confirm, open as openDialog } from "@tauri-apps/plugin-dialog";

import { useLocale } from "../../contexts/LocaleContext";
import {
  archiveDoneTasks,
  listTasks,
  markTaskDone,
  moveTask,
  onTasksUpdated,
  setTaskLabel,
  type TaskStatus,
  type TaskWithAttachments,
} from "../../ipc/tasks";
import { listAgents, projectRepo } from "../../ipc/agents";
import { intakeBoardMapGet, intakeBoardMapSet } from "../../ipc/intake";
import { listProjects, openProject, type ProjectInfo } from "../../ipc/projects";
import { setRunningTaskTabs } from "../../lib/runningTaskTabRegistry";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { LoginBanner } from "../AgentCanvas/LoginBanner";
import { cardWaitsForLogin, useLoginNeeded } from "../AgentCanvas/useLoginNeeded";
import { ArchiveDialog } from "./ArchiveDialog";
import { loadFlatColumns, loadSortModes, saveFlatColumns, saveSortModes, sortByCreated, SORT_MODES, type SortMode } from "./cardSort";
import { groupByLabel } from "./groupByLabel";
import { ProjectCreateDialog } from "./ProjectCreateDialog";
import { TaskCard } from "./TaskCard";
import { TaskColumn } from "./TaskColumn";
import { TaskEditorDialog } from "./TaskEditorDialog";
import { TaskLabelDialog } from "./TaskLabelDialog";
import { TaskLabelGroup } from "./TaskLabelGroup";
import { TranscriptDialog } from "./TranscriptDialog";

const COLUMNS: TaskStatus[] = ["planning", "queued", "running", "done"];

/** Below this many pixels of movement, a mousedown+mouseup is a click, not a
 * drag — same threshold TabBar's own (proven-working) drag uses. */
const DRAG_THRESHOLD_PX = 4;

interface DragState {
  id: string;
  startX: number;
  startY: number;
  started: boolean;
}

/**
 * 連到 server 的共用看板：這位成員「在自己電腦處理」時用哪個本機專案。
 * 只選一個本機專案；執行資料夾就是那個專案的資料夾，不另外填。設好之後預設收起來。
 */
export function RemoteMapBar({ serverProjectId, expanded }: { serverProjectId: string; expanded?: boolean }) {
  const { t } = useLocale();
  const [projects, setProjects] = useState<ProjectInfo[]>([]);
  const [boardId, setBoardId] = useState("");
  const [saved, setSaved] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** 使用者自己展開／收合過就照他的；沒動過時，沒設定就展開、設好就收起。 */
  const [userOpen, setUserOpen] = useState<boolean | null>(null);
  const loadProjects = () => listProjects().then((p) => p.filter((x) => x.status === "ok" && !x.id.startsWith("remote:")));
  useEffect(() => {
    let live = true;
    void loadProjects().then((p) => live && setProjects(p));
    void intakeBoardMapGet(serverProjectId).then((m) => {
      if (!live) return;
      setBoardId(m?.board_project_id ?? "");
      setSaved(m !== null);
    });
    return () => {
      live = false;
    };
  }, [serverProjectId]);
  const fail = (e: unknown) => setError(typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));
  /** 選了就存，不用再按儲存。 */
  async function choose(id: string) {
    setBoardId(id);
    setError(null);
    if (!id) {
      setSaved(false);
      return;
    }
    setSaved(null);
    try {
      await intakeBoardMapSet(serverProjectId, id);
      setSaved(true);
    } catch (e) {
      fail(e);
    }
  }
  const [creating, setCreating] = useState(false);
  async function openExisting() {
    setError(null);
    try {
      const picked = await openDialog({ filters: [{ name: "AITerm 專案", extensions: ["aitprj"] }] });
      if (typeof picked !== "string") return;
      const id = await openProject(picked);
      setProjects(await loadProjects());
      await choose(id);
    } catch (e) {
      fail(e);
    }
  }
  const chosen = projects.find((p) => p.id === boardId);
  // 新的專案在程式碼資料夾做事，舊的在它自己的資料夾。
  const dirOf = (p: ProjectInfo) => (p.separate ? (p.code_dir ?? t.prj_code_none) : p.path);
  const summary = saved === true && chosen ? t.board_remote_map_summary.replace("{name}", chosen.name) : t.board_remote_map_summary_none;
  return (
    <>
    <details
      className="task-board-remote-details"
      open={userOpen ?? (expanded || saved === false)}
      onToggle={(e) => {
        setUserOpen(e.currentTarget.open);
        // 展開時重抓：停在畫面上時別處新增的專案才看得到。
        if (e.currentTarget.open) void loadProjects().then(setProjects);
      }}
    >
      <summary>
        <strong>{t.board_remote_map_title}</strong>
        <span className="task-board-remote-summary"> · {summary}</span>
      </summary>
      <div className="task-board-remote-map" role="group" aria-label={t.board_remote_map_title}>
        {saved === false && <span className="tb-warn">{t.board_remote_map_missing}</span>}
        {projects.length === 0 ? (
          <span>{t.board_remote_map_none}</span>
        ) : (
          <select aria-label={t.board_remote_map_project} value={boardId} onFocus={() => void loadProjects().then(setProjects)} onChange={(e) => void choose(e.target.value)}>
            <option value="">{t.board_remote_map_project}</option>
            {projects.map((p) => (
              <option key={p.id} value={p.id}>{p.name}</option>
            ))}
          </select>
        )}
        <button className="tb-btn tb-btn--ghost" data-testid="remote-map-create" onClick={() => setCreating(true)}>
          + {t.board_remote_map_create}
        </button>
        <button className="tb-btn tb-btn--ghost" onClick={() => void openExisting()}>
          {t.board_remote_map_open}
        </button>
        {chosen && <span className="task-board-remote-path" title={dirOf(chosen)}>{t.board_remote_map_path}：{dirOf(chosen)}</span>}
        {saved === true && <span role="status">{t.board_remote_map_saved}</span>}
        {error && <span role="alert" className="tb-warn">{error}</span>}
        <span className="task-board-remote-hint">{t.board_remote_map_hint}</span>
      </div>
    </details>
    {creating && (
        <ProjectCreateDialog
          where="local"
          needCode
          onClose={() => setCreating(false)}
          onCreated={(id) => {
            setCreating(false);
            // 新建的本機專案直接設成這個 server 專案的對應，使用者不用再去下拉選。
            void loadProjects().then(setProjects).then(() => choose(id));
          }}
        />
      )}
    </>
  );
}

export function ProjectBoard({
  projectId,
  onReport,
}: {
  projectId: string;
  onReport: () => void;
}) {
  const { t } = useLocale();
  const [tasks, setTasks] = useState<TaskWithAttachments[]>([]);
  /** 這個專案的程式碼資料夾：新卡片預設就在這裡做，不用每張再選。 */
  const [codeDir, setCodeDir] = useState<string | null>(null);
  useEffect(() => {
    if (projectId.startsWith("remote:")) return;
    let live = true;
    projectRepo(projectId).then((r) => live && setCodeDir(r?.path ?? null)).catch(() => {});
    return () => {
      live = false;
    };
  }, [projectId]);
  const [editing, setEditing] = useState<TaskWithAttachments | "new" | null>(null);
  const [transcriptFor, setTranscriptFor] = useState<string | null>(null);
  /** id of the card whose Label quick-edit dialog is open — the
   * queued/running/done counterpart to `editing`, which only covers the
   * full edit dialog (planning cards). */
  const [labelEditingFor, setLabelEditingFor] = useState<string | null>(null);
  const [showArchive, setShowArchive] = useState(false);
  /** 看板的即時過濾關鍵字。看板的資料本來就全部載入（而且封存功能讓它
   *  有界），所以在前端過濾就好，不必多打一次 IPC。 */
  const [search, setSearch] = useState("");
  const mounted = useRef(true);
  /** 每欄各自的排序選擇；只影響顯示，不動資料庫的 sort_order。 */
  const [sortModes, setSortModes] = useState<Record<string, SortMode>>(loadSortModes);
  const changeSortMode = (status: TaskStatus, mode: SortMode) =>
    setSortModes((prev) => {
      const next = { ...prev, [status]: mode };
      saveSortModes(next);
      return next;
    });
  /** 日期排序時「不分組」的欄。只在該欄不是預設排序時才生效——預設排序
   * 的順序本來就是分組內的手動順序，攤平沒有意義。 */
  const [flatColumns, setFlatColumns] = useState<Record<string, boolean>>(loadFlatColumns);
  const changeFlat = (status: TaskStatus, flat: boolean) =>
    setFlatColumns((prev) => {
      const next = { ...prev, [status]: flat };
      saveFlatColumns(next);
      return next;
    });
  const dragRef = useRef<DragState | null>(null);
  /** Which column's `data-testid` the cursor is currently over while
   * dragging, for the drop-target highlight. Not the drop decision itself
   * (that's read fresh from `elementFromPoint` on mouseup). */
  const [dragOverStatus, setDragOverStatus] = useState<TaskStatus | null>(null);
  /** Which Label group (`label`: `""` = ungrouped) in which column the
   * cursor is currently over, while dragging a card within its own status
   * column — the same-column counterpart to `dragOverStatus`. `status` is
   * carried alongside the label (not just the label alone) because two
   * different columns can legitimately have same-named groups — comparing
   * label text alone would light up both. `null` means "not hovering a
   * same-column regroup target" (including: not dragging, or hovering a
   * different column entirely). */
  const [dragOverGroupLabel, setDragOverGroupLabel] = useState<{ status: TaskStatus; label: string } | null>(null);
  /** id of the card currently being dragged, purely for the fade-out visual
   * (mousedown alone isn't "dragging" yet — only once the threshold is
   * crossed). Without this the interaction gave no feedback at all, which
   * made it look broken even once the drag mechanism itself worked. */
  const [draggingCardId, setDraggingCardId] = useState<string | null>(null);
  /** Live cursor position while dragging, in viewport coordinates. Drives a
   * "ghost" card rendered via a portal into document.body (see the render
   * below) — NOT a transform on the card's own wrapper. Every column has
   * `overflow: hidden`, so a translated-in-place card got clipped the
   * instant it crossed its own column's edge into a neighbor; a portal
   * sibling of every column has no such ancestor to be clipped by. */
  const [dragPointer, setDragPointer] = useState<{ x: number; y: number } | null>(null);

  const { login, reload: reloadLogin } = useLoginNeeded(projectId);
  const [loginError, setLoginError] = useState<string | null>(null);
  /** agent id → 名稱，給 Agent 協作指派的卡片顯示徽章。 */
  const [agentNames, setAgentNames] = useState<Record<string, string>>({});
  const [agentClis, setAgentClis] = useState<Record<string, string | undefined>>({});
  const refresh = useCallback(async () => {
    const rows = await listTasks(projectId);
    if (!mounted.current) return;
    setTasks(rows);
    // 只有真的有卡片被指派時才去問——大部分看板不用 Agent。
    if (rows.some((r) => r.agent_id)) {
      const agents = await listAgents(projectId).catch(() => []);
      if (!mounted.current) return;
      setAgentNames(Object.fromEntries(agents.map((a) => [a.id, a.name])));
      setAgentClis(Object.fromEntries(agents.map((a) => [a.id, a.cli])));
    }
  }, [projectId]);

  useEffect(() => {
    mounted.current = true;
    void refresh();
    const un = onTasksUpdated(() => void refresh());
    const unlisten = unlistenOnCleanup(un, "tasks-updated");
    return () => {
      mounted.current = false;
      unlisten();
    };
  }, [refresh]);

  // Keeps TerminalView's close guard aware of which tabs currently belong
  // to a `running` task — see runningTaskTabRegistry.ts for why this lives
  // in a shared module instead of TaskBoard registering its own close
  // guard directly (a tab can only have ONE registered guard; this tab
  // already has TerminalView's own busy/mission guard on it).
  useEffect(() => {
    setRunningTaskTabs(
      tasks.filter((x) => x.status === "running" && x.tab_id).map((x) => x.tab_id as string),
    );
  }, [tasks]);

  const colTitle = (s: TaskStatus) =>
    ({
      planning: t.board_col_planning,
      queued: t.board_col_queued,
      running: t.board_col_running,
      done: t.board_col_done,
    })[s];

  /**
   * 一欄的卡片，依該欄的排序規則排好。
   *
   * 已完成的用完成時間由新到舊，其餘三欄用使用者拖出來的 `sort_order`。
   * 完成的卡片留著的是它還在佇列時的 sort_order（`finish_task` 不碰那一
   * 欄），實機上那些值常常一模一樣，照 sort_order 排等於沒有排序。
   *
   * 後端的 `list_tasks` 已經用同一個規則排過，這裡是第二道——但不能只
   * 靠後端：這個 sort 會把回傳的順序整個重排掉。
   */
  const byStatus = (s: TaskStatus) => {
    const rows = tasks.filter((x) => x.status === s);
    return s === "done"
      ? rows.sort((a, b) => (b.finished_at ?? 0) - (a.finished_at ?? 0))
      : rows.sort((a, b) => a.sort_order - b.sort_order);
  };

  /**
   * 過濾後的那一欄。比對標題、工作內容、工作目錄——跟封存清單的搜尋
   * 同一組欄位，兩邊的行為才一致。
   *
   * 只有**顯示**走這個。任何算「這一欄實際有幾張」的地方（例如封存全部）
   * 都必須用 `byStatus`：後端的 archive_all_done 收的是整欄，不管畫面
   * 上正在過濾什麼，張數跟著過濾走的話會問錯數字。
   */
  const visibleIn = (s: TaskStatus) => {
    const q = search.trim().toLowerCase();
    const rows = q
      ? byStatus(s).filter((c) =>
          [c.title, c.body, c.project_dir, c.label ?? ""].some((f) => f.toLowerCase().includes(q)),
        )
      : byStatus(s);
    return sortByCreated(rows, sortModes[s] ?? "default");
  };

  // Single source of truth for "can this card legally be dropped on this
  // column", shared by handleDrop (what actually happens on release) and
  // the drag-over highlight below (what visually invites a drop while
  // hovering) — so a column can never light up as a valid target and then
  // silently reject the drop, which was the actual bug this fixed.
  const isLegalDropTarget = useCallback((cardRow: TaskWithAttachments, to: TaskStatus): boolean => {
    if (cardRow.status === to) return false;
    if (cardRow.status === "running" && to === "done" && cardRow.interactive) return true;
    return (
      (cardRow.status === "planning" && to === "queued") ||
      (cardRow.status === "queued" && to === "planning")
    );
  }, []);

  const handleDrop = useCallback(
    async (id: string, to: TaskStatus) => {
      const cardRow = tasks.find((x) => x.id === id);
      if (!cardRow || !isLegalDropTarget(cardRow, to)) return;

      if (cardRow.status === "running" && to === "done" && cardRow.interactive) {
        await markTaskDone(projectId, id);
        return; // finish flow (incl. the outcome badge) arrives via the
                 // existing tasks-updated listener, same as auto-completion.
      }

      const dest = tasks
        .filter((x) => x.status === to)
        .sort((a, b) => a.sort_order - b.sort_order);
      const sortOrder = dest.length ? dest[dest.length - 1].sort_order + 1 : 1;
      await moveTask(projectId, id, to, sortOrder);
      setTasks((prev) =>
        prev.map((x) => (x.id === id ? { ...x, status: to, sort_order: sortOrder } : x)),
      );
    },
    [tasks, isLegalDropTarget, projectId],
  );

  // Same-column drag-to-regroup: dropping a card onto another Label group
  // (or onto blank column space, for "ungrouped") within its OWN status
  // column re-labels it instead of moving it — `isLegalDropTarget` above
  // always rejects a same-status drop, so this is a deliberately separate,
  // parallel path, not a variant of `handleDrop`.
  const handleRelabel = useCallback(
    async (id: string, label: string | null) => {
      await setTaskLabel(projectId, id, label);
      setTasks((prev) => prev.map((x) => (x.id === id ? { ...x, label } : x)));
    },
    [projectId],
  );

  // Card drag-to-move: deliberately NOT native HTML5 drag-and-drop
  // (draggable/dragstart/dragover/drop). Tauri's window-level
  // `dragDropEnabled` (default true, not overridden in tauri.conf.json)
  // intercepts any native OS drag session before those DOM events ever
  // fire — the same reason TabBar's own tab-reorder drag uses plain mouse
  // events instead. Mirrors that exact mechanism: mousedown arms a pending
  // drag, mousemove past a small threshold "starts" it and tracks which
  // column is under the cursor via `elementFromPoint` (there is no native
  // dragover to listen to), mouseup reads the column under the release
  // point and commits the move.
  const statusUnderPoint = useCallback((x: number, y: number): TaskStatus | null => {
    const el = document.elementFromPoint(x, y);
    const testId = el?.closest("[data-testid^='column-']")?.getAttribute("data-testid");
    const status = testId?.replace("column-", "");
    return status && (COLUMNS as string[]).includes(status) ? (status as TaskStatus) : null;
  }, []);

  // Which Label group a point resolves to, for the same-column regroup
  // path. `undefined` = "can't resolve a regroup target here" (caller
  // should do nothing); `""` = the ungrouped zone; anything else = that
  // group's label. Checked in this order: a group wrapper (its header or
  // body — covers hovering directly over another card too, since cards
  // render inside `.task-label-group-body`), then any other card
  // (ungrouped cards aren't inside a group wrapper), then the column body
  // itself (blank space = ungrouped).
  const labelUnderPoint = useCallback(
    (x: number, y: number): string | undefined => {
      const el = document.elementFromPoint(x, y);
      const groupEl = el?.closest("[data-task-label-group]");
      if (groupEl) return groupEl.getAttribute("data-task-label-group") ?? "";
      const cardEl = el?.closest("[data-task-drag-id]");
      if (cardEl) {
        const id = cardEl.getAttribute("data-task-drag-id");
        const match = tasks.find((t) => t.id === id);
        return match ? (match.label ?? "") : undefined;
      }
      if (el?.closest("[data-testid^='column-']")) return "";
      return undefined;
    },
    [tasks],
  );

  useEffect(() => {
    const onMove = (e: MouseEvent) => {
      const st = dragRef.current;
      if (!st) return;
      if (!st.started) {
        if (Math.hypot(e.clientX - st.startX, e.clientY - st.startY) < DRAG_THRESHOLD_PX) return;
        st.started = true;
        setDraggingCardId(st.id);
      }
      setDragPointer({ x: e.clientX, y: e.clientY });
      const hovered = statusUnderPoint(e.clientX, e.clientY);
      const draggedCard = tasks.find((x) => x.id === st.id);
      setDragOverStatus(hovered && draggedCard && isLegalDropTarget(draggedCard, hovered) ? hovered : null);
      if (hovered && draggedCard && hovered === draggedCard.status) {
        const targetLabel = labelUnderPoint(e.clientX, e.clientY);
        setDragOverGroupLabel(targetLabel !== undefined ? { status: hovered, label: targetLabel } : null);
      } else {
        setDragOverGroupLabel(null);
      }
    };
    const onUp = (e: MouseEvent) => {
      const st = dragRef.current;
      dragRef.current = null;
      setDragOverStatus(null);
      setDragOverGroupLabel(null);
      setDraggingCardId(null);
      setDragPointer(null);
      if (!st?.started) return;
      const to = statusUnderPoint(e.clientX, e.clientY);
      const draggedCard = tasks.find((x) => x.id === st.id);
      if (to && draggedCard && to === draggedCard.status) {
        const targetLabel = labelUnderPoint(e.clientX, e.clientY);
        if (targetLabel !== undefined && targetLabel !== (draggedCard.label ?? "")) {
          void handleRelabel(st.id, targetLabel || null);
        }
      } else if (to) {
        void handleDrop(st.id, to);
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [handleDrop, handleRelabel, statusUnderPoint, labelUnderPoint, tasks, isLegalDropTarget]);

  // Every card is draggable now, regardless of status — dragging serves two
  // purposes: a cross-column status move (still gated by `isLegalDropTarget`,
  // unchanged: only planning<->queued and running(interactive)->done) and a
  // same-column Label regroup (allowed for any status). Before the regroup
  // gesture existed, this used to reject running(non-interactive)/done cards
  // outright, since neither could legally change status — but that also
  // silently blocked regrouping a done card, which has no other drag-based
  // path to change its group.
  const handleCardMouseDown = (e: ReactMouseEvent<HTMLDivElement>, cardRow: TaskWithAttachments) => {
    if (e.button !== 0) return;
    dragRef.current = { id: cardRow.id, startX: e.clientX, startY: e.clientY, started: false };
  };

  /**
   * 一次收走整個「已完成」欄。
   *
   * 單張封存不問過（可復原、成本低），整欄是個大動作，所以攔一次並把
   * 張數講出來。用 plugin-dialog 的 confirm 而不是 window.confirm：
   * Tauri 的 webview 沒有實作後者。
   */
  const archiveColumn = async () => {
    const n = byStatus("done").length;
    if (n === 0) return;
    if (!(await confirm(t.board_archive_column_confirm(n)))) return;
    await archiveDoneTasks(projectId);
    await refresh();
  };

  return (
    <div className="task-board-inner">
      <LoginBanner login={login} onDone={() => void reloadLogin()} onError={(e) => setLoginError(String(e))} />
      {loginError && <div className="project-card-error" role="alert">{loginError}</div>}
      {projectId.startsWith("remote:") && <RemoteMapBar serverProjectId={projectId.slice("remote:".length)} />}
      <div className="task-board-toolbar">
        <button className="task-board-new" onClick={() => setEditing("new")}>
          + {t.board_new_card}
        </button>
        <button className="tb-btn tb-btn--ghost" onClick={onReport}>
          {t.report_generate}
        </button>
        <input
          className="task-field-input board-search"
          data-testid="board-search"
          placeholder={t.board_search}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        <button
          className="tb-btn tb-btn--ghost"
          data-testid="open-archive"
          onClick={() => setShowArchive(true)}
        >
          {t.board_archive_open}
        </button>
      </div>
      <div className="task-board-columns">
        {COLUMNS.map((s) => (
          <TaskColumn
            key={s}
            status={s}
            title={colTitle(s)}
            count={visibleIn(s).length}
            highlighted={dragOverStatus === s}
            sortControl={
              <select
                className="task-column-sort"
                data-testid={`sort-${s}`}
                aria-label={t.board_sort_label}
                title={t.board_sort_label}
                value={sortModes[s] ?? "default"}
                onChange={(e) => changeSortMode(s, e.target.value as SortMode)}
              >
                {SORT_MODES.map((m) => (
                  <option key={m} value={m}>
                    {m === "default"
                      ? t.board_sort_default
                      : m === "created-desc"
                        ? t.board_sort_created_desc
                        : t.board_sort_created_asc}
                  </option>
                ))}
              </select>
            }
            sortExtra={
              (sortModes[s] ?? "default") !== "default" ? (
                <label className="task-column-flat" title={t.board_sort_flat_title}>
                  <input
                    type="checkbox"
                    data-testid={`flat-${s}`}
                    checked={flatColumns[s] === true}
                    onChange={(e) => changeFlat(s, e.target.checked)}
                  />
                  {t.board_sort_flat}
                </label>
              ) : undefined
            }
            headerAction={
              s === "done" ? (
                <button
                  className="tb-btn tb-btn--ghost tb-btn--tiny"
                  data-testid="archive-column"
                  onClick={() => void archiveColumn()}
                >
                  {t.board_archive_column}
                </button>
              ) : undefined
            }
          >
            {(() => {
              const renderCard = (cardRow: TaskWithAttachments) => {
                // Every card is draggable now — see the comment on
                // `handleCardMouseDown` for why this no longer varies by status.
                const isDragging = draggingCardId === cardRow.id;
                const classes = ["task-card-drag-wrap", "task-card-drag-wrap--draggable"];
                if (isDragging) classes.push("task-card-drag-wrap--dragging");
                return (
                  <div
                    key={cardRow.id}
                    data-task-drag-id={cardRow.id}
                    className={classes.join(" ")}
                    onMouseDown={(e) => handleCardMouseDown(e, cardRow)}
                  >
                    <TaskCard
                      projectId={projectId}
                      card={cardRow}
                      onEdit={() => setEditing(cardRow)}
                      onViewTranscript={() => setTranscriptFor(cardRow.id)}
                      onEditLabel={() => setLabelEditingFor(cardRow.id)}
                      onChanged={() => void refresh()}
                      agentName={cardRow.agent_id ? agentNames[cardRow.agent_id] : undefined}
                      waitingLogin={cardWaitsForLogin(login, cardRow, cardRow.agent_id ? agentClis[cardRow.agent_id] : null)}
                    />
                  </div>
                );
              };
              // 日期排序且勾了「不分組」：整欄單一清單。卡片自己的標籤徽章仍在，
              // 只是不再收進群組——群組會把日期排序切碎成「每組各自排」。
              if ((sortModes[s] ?? "default") !== "default" && flatColumns[s] === true) {
                return <>{visibleIn(s).map(renderCard)}</>;
              }
              const { ungrouped, groups } = groupByLabel(visibleIn(s));
              return (
                <>
                  {ungrouped.map(renderCard)}
                  {groups.map((g) => (
                    <TaskLabelGroup
                      key={g.label}
                      label={g.label}
                      count={g.cards.length}
                      highlighted={dragOverGroupLabel?.status === s && dragOverGroupLabel.label === g.label}
                    >
                      {g.cards.map(renderCard)}
                    </TaskLabelGroup>
                  ))}
                </>
              );
            })()}
          </TaskColumn>
        ))}
      </div>

      {showArchive && (
        <ArchiveDialog
          projectId={projectId}
          onClose={() => setShowArchive(false)}
          onRestored={() => void refresh()}
        />
      )}

      {editing && (
        <TaskEditorDialog
          projectId={projectId}
          card={editing === "new" ? null : editing}
          defaultDir={codeDir ?? undefined}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            void refresh();
          }}
        />
      )}
      {transcriptFor &&
        (() => {
          const transcriptCard = tasks.find((x) => x.id === transcriptFor);
          if (!transcriptCard) return null;
          return (
            <TranscriptDialog
              projectId={projectId}
              taskId={transcriptFor}
              body={transcriptCard.body}
              onClose={() => setTranscriptFor(null)}
            />
          );
        })()}
      {labelEditingFor &&
        (() => {
          const labelCard = tasks.find((x) => x.id === labelEditingFor);
          if (!labelCard) return null;
          return (
            <TaskLabelDialog
              projectId={projectId}
              taskId={labelEditingFor}
              label={labelCard.label}
              onClose={() => setLabelEditingFor(null)}
              onSaved={() => {
                setLabelEditingFor(null);
                void refresh();
              }}
            />
          );
        })()}

      {draggingCardId &&
        dragPointer &&
        (() => {
          const draggedCard = tasks.find((x) => x.id === draggingCardId);
          if (!draggedCard) return null;
          return createPortal(
            <div
              className="task-card-ghost"
              data-testid="task-drag-ghost"
              style={{ left: `${dragPointer.x}px`, top: `${dragPointer.y}px` }}
            >
              {/* 渲染真的 TaskCard，不是另外手刻一份簡化版——這樣拖曳中看到的
                  內容（徽章/狀態色條/頭像/按鈕）永遠跟靜止的卡片一致，日後
                  改卡片也不會漏改這裡。回呼給 no-op：.task-card-ghost 是
                  pointer-events: none，這些按鈕點不到。 */}
              <TaskCard
                projectId={projectId}
                card={draggedCard}
                onEdit={() => {}}
                onViewTranscript={() => {}}
                onEditLabel={() => {}}
                onChanged={() => {}}
              />
            </div>,
            document.body,
          );
        })()}
    </div>
  );
}
