import { useCallback, useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { useNavigate } from "react-router-dom";

import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { listAgents, setProjectRepo } from "../../ipc/agents";
import { intakeProjects, intakeServerProjectDelete, intakeServerProjectRename, intakeServerProjectWorkDir, type IntakeProject } from "../../ipc/intake";
import { getOrderReview } from "../../ipc/orders";
import { exportProject, listProjects, openProject, renameProject, type ProjectInfo } from "../../ipc/projects";
import { onTasksUpdated } from "../../ipc/tasks";
import { getTestOverview, type TestOverview } from "../../ipc/testing";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { openProjectView, type ProjectView } from "../../lib/openProject";
import { ProjectCreateDialog } from "../TaskBoard/ProjectCreateDialog";
import { removeLocalProject } from "../TaskBoard/removeProject";
import { Field, FormDialog } from "../TestCenter/FormDialog";
import { WorkDirDialog } from "../TestCenter/WorkDirDialog";
import "../AgentCanvas/index.css";
import "../AgentCanvas/Orders/index.css";
import "./ProjectsPage.css";

const PREFIX = "remote:";
/** 專案多到一眼看不完才出現搜尋。 */
const SEARCH_FROM = 8;

/** 一個專案與各功能的狀態。讀不到的（舊版 server、斷線）是 undefined，畫面就不顯示，不猜。 */
interface Row {
  info: ProjectInfo;
  name: string;
  /** server 專案在 server 上的 id；本機專案是 null。 */
  serverId: string | null;
  /** 共用專案：server 上的工作資料夾；本機專案：Agent 用的程式庫。空字串＝還沒設定。 */
  code?: string;
  agents?: number;
  desk?: IntakeProject;
  test?: TestOverview["projects"][number];
  orders?: boolean;
}

const maybe = <T,>(p: Promise<T>): Promise<T | undefined> => p.catch(() => undefined);

async function loadRows(connected: boolean): Promise<Row[]> {
  const [all, desk, tests, review] = await Promise.all([
    listProjects(),
    maybe(intakeProjects()),
    connected ? maybe(getTestOverview()) : undefined,
    connected ? maybe(getOrderReview()) : undefined,
  ]);
  return Promise.all(
    all.map(async (info): Promise<Row> => {
      const serverId = info.id.startsWith(PREFIX) ? info.id.slice(PREFIX.length) : null;
      const ok = info.status === "ok";
      const [code, agents] = await Promise.all([
        !ok ? undefined : serverId ? maybe(intakeServerProjectWorkDir(serverId)) : (info.code_dir ?? ""),
        ok ? maybe(listAgents(info.id)) : undefined,
      ]);
      return {
        info,
        name: serverId ? info.name.replace(/^🌐 /, "") : info.name,
        serverId,
        code,
        agents: agents?.length,
        // 服務台一次只看得到一邊：連著 server 時這份清單裡沒有本機專案。
        desk: desk?.projects.find((x) => x.id === (serverId ?? info.id)),
        test: serverId ? tests?.projects.find((x) => x.id === serverId) : undefined,
        orders: serverId && review ? review.projects.some((x) => x.id === info.id || x.id === serverId) : undefined,
      };
    }),
  );
}

/** 設定 → 專案：集中新增、改名、刪除專案，並看到每個專案用了哪些功能、還缺什麼。 */
export function ProjectsPage() {
  const { t } = useLocale();
  const navigate = useNavigate();
  const remote = useIntakeRemote();
  const admin = remote.connected && remote.role === "admin";
  const [rows, setRows] = useState<Row[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [find, setFind] = useState("");
  const [creating, setCreating] = useState(false);
  const [dialog, setDialog] = useState<{ kind: "rename" | "code" | "delete"; row: Row } | null>(null);

  // 較早開始、較晚回來的那次不能蓋掉新的。
  const turn = useRef(0);
  const reload = useCallback(async () => {
    const mine = ++turn.current;
    try {
      const next = await loadRows(remote.connected);
      if (mine !== turn.current) return;
      setRows(next);
      setError(null);
    } catch (e) {
      if (mine === turn.current) setError(String(e));
    }
  }, [remote.connected]);
  useEffect(() => {
    let timer: number | undefined;
    // 工作在跑時更新很密集，而這裡每次要問好幾個地方，所以攢一下再重讀。
    const soon = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void reload(), 400);
    };
    timer = window.setTimeout(() => void reload(), 0);
    const seq = turn;
    const off = unlistenOnCleanup(onTasksUpdated(soon), "tasks-updated");
    return () => {
      seq.current++;
      window.clearTimeout(timer);
      off();
    };
  }, [reload]);

  const openExisting = async () => {
    try {
      const picked = await open({ filters: [{ name: "AITerm 專案", extensions: ["aitprj"] }] });
      if (typeof picked !== "string") return;
      await openProject(picked);
      await reload();
    } catch (e) {
      setError(String(e));
    }
  };
  /** 本機專案：選（或重選）程式碼資料夾。 */
  const pickCode = async (r: Row) => {
    try {
      const dir = await open({ directory: true, defaultPath: r.info.code_missing ? undefined : r.code || undefined });
      if (typeof dir !== "string") return;
      await setProjectRepo(r.info.id, dir);
      await reload();
    } catch (e) {
      setError(String(e));
    }
  };
  const exportTo = async (r: Row) => {
    setDone(null);
    try {
      const dir = await open({ directory: true, title: t.prj_export_where });
      if (typeof dir !== "string") return;
      setDone(t.prj_exported(await exportProject(r.info.id, dir)));
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  };
  const go = (view: ProjectView, r: Row) => {
    navigate("/");
    openProjectView(view, view === "board" || view === "agent-canvas" ? r.info.id : (r.serverId ?? r.info.id), r.name);
  };

  const row = (r: Row) => {
    const { counts } = r.info;
    const left = counts.planning + counts.queued + counts.running;
    const ok = r.info.status === "ok";
    const canEdit = r.serverId ? admin : true;
    const features: { name: string; state: string; on: boolean; view: ProjectView }[] = !ok
      ? []
      : [
          { name: t.settings_tab_taskBoard, state: left > 0 ? t.prj_cards_left(left) : t.prj_cards_none, on: left > 0, view: "board" },
          ...(r.agents === undefined ? [] : [{ name: t.agent_canvas_tab, state: r.agents > 0 ? t.prj_agents(r.agents) : t.prj_agents_none, on: r.agents > 0, view: "agent-canvas" as const }]),
          ...(r.orders === undefined ? [] : [{ name: t.prj_orders, state: r.orders ? t.prj_on : t.prj_off, on: r.orders, view: "agent-canvas" as const }]),
          ...(!r.desk ? [] : [{ name: t.intake_tab, state: !r.desk.enabled ? t.prj_off : r.desk.open_count > 0 ? t.prj_desk_open(r.desk.open_count) : t.prj_on, on: r.desk.enabled, view: "intake" as const }]),
          ...(!r.test ? [] : [{ name: t.test_center_tab, state: r.test.team ?? t.prj_no_team, on: !!r.test.team, view: "test-center" as const }]),
        ];
    const noTeam = !!r.test && !r.test.team && (!!r.test.latest || r.test.to_fix > 0);
    return (
      <li key={r.info.id} className="prj-row" data-testid={`prj-${r.info.id}`}>
        <div className="prj-head">
          <span className="prj-name">{r.name}</span>
          {canEdit && ok && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setDialog({ kind: "rename", row: r })}>{t.intake_srv_rename}</button>}
          {admin && r.serverId && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setDialog({ kind: "code", row: r })}>{t.tc_wd}</button>}
          {/* 團隊建好後，程式碼資料夾跟著團隊的分支走，不能從這裡換。 */}
          {ok && !r.serverId && r.agents === 0 && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => void pickCode(r)}>{t.prj_code}</button>}
          {ok && !r.serverId && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" title={t.prj_export_hint} onClick={() => void exportTo(r)}>{t.prj_export}</button>}
          {r.serverId
            ? admin && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm prj-danger" onClick={() => setDialog({ kind: "delete", row: r })}>{t.intake_srv_project_delete}</button>
            : <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm prj-danger" onClick={() => void removeLocalProject(r.info, t).then((did) => (did ? reload() : undefined))}>{t.proj_remove}</button>}
        </div>
        {!r.serverId && <div className="prj-path">{t.prj_data}：{r.info.path}</div>}
        {!ok && <p className="ac-bad-text">{r.info.error ?? { missing: t.proj_status_missing, invalid: t.proj_status_invalid, incompatible: t.proj_status_incompatible, ok: "" }[r.info.status]}</p>}
        {!!r.code && <div className="prj-path">{r.serverId ? t.tc_wd : t.prj_code}：{r.code}</div>}
        {features.length > 0 && (
          <div className="prj-features">
            {features.map((f) => (
              <button key={f.name} type="button" className={`prj-feature${f.on ? " prj-feature--on" : ""}`} title={t.prj_go(f.name)} onClick={() => go(f.view, r)}>
                <span>{f.name}</span>
                <span className="prj-state">{f.state}</span>
              </button>
            ))}
          </div>
        )}
        {r.code === "" && (
          <p className="prj-todo">
            {r.serverId ? t.prj_need_work_dir : t.prj_need_code}
            {(!r.serverId || admin) && (
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => (r.serverId ? setDialog({ kind: "code", row: r }) : void pickCode(r))}>
                {t.prj_set}
              </button>
            )}
          </p>
        )}
        {r.info.code_missing && (
          <p className="prj-todo">
            {r.agents ? t.prj_code_missing_team : t.prj_code_missing}
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => (r.agents ? go("agent-canvas", r) : void pickCode(r))}>{r.agents ? t.rv_open_canvas : t.prj_pick_again}</button>
          </p>
        )}
        {noTeam && (
          <p className="prj-todo">
            {t.prj_need_team}
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => { navigate("/"); openProjectView("test-center", "", ""); }}>{t.prj_go_test}</button>
          </p>
        )}
      </li>
    );
  };

  const key = find.trim().toLowerCase();
  const shown = (rows ?? []).filter((r) => !key || r.name.toLowerCase().includes(key) || (r.code ?? "").toLowerCase().includes(key) || r.info.path.toLowerCase().includes(key));
  const shared = shown.filter((r) => r.serverId);
  const local = shown.filter((r) => !r.serverId);
  const any = (rows ?? []).length > 0;
  const group = (title: string, desc: string, list: Row[]) => (
    <section>
      <h3>{title}</h3>
      <p className="shared-server-intro">{desc}</p>
      {list.length === 0 ? <p className="shared-server-intro">{key && any ? t.prj_no_match : t.prj_group_empty}</p> : <ul className="prj-list">{list.map(row)}</ul>}
    </section>
  );

  return (
    <div className="shared-server-page projects-page">
      <h2>{t.proj_title}</h2>
      <p className="shared-server-intro">{t.prj_intro}</p>
      <div className="prj-tools">
        <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => setCreating(true)}>＋ {t.proj_new}</button>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" title={t.prj_open_hint} onClick={() => void openExisting()}>{t.proj_open_existing}</button>
        {(rows?.length ?? 0) > SEARCH_FROM && <input type="search" className="task-field-input" aria-label={t.prj_search} placeholder={t.prj_search} value={find} onChange={(e) => setFind(e.target.value)} />}
      </div>
      {error && <p className="ac-bad-text" role="alert">{error}</p>}
      {done && <p className="shared-server-intro" role="status">{done}</p>}
      {rows === null ? (
        !error && <p className="shared-server-intro">{t.ord_loading}</p>
      ) : (
        <>
          {remote.connected && group(t.ac_group_server, admin ? t.prj_shared_desc : t.prj_shared_desc_member, shared)}
          {group(t.ac_group_local, remote.connected ? t.prj_local_desc_connected : t.prj_local_desc, local)}
        </>
      )}
      {creating && <ProjectCreateDialog onClose={() => setCreating(false)} onCreated={() => { setCreating(false); void reload(); }} />}
      {dialog?.kind === "rename" && <RenameDialog row={dialog.row} onClose={() => setDialog(null)} onSaved={reload} />}
      {dialog?.kind === "code" && dialog.row.serverId && <WorkDirDialog projectId={dialog.row.serverId} onClose={() => setDialog(null)} onSaved={reload} />}
      {dialog?.kind === "delete" && <DeleteDialog row={dialog.row} onClose={() => setDialog(null)} onDeleted={reload} />}
    </div>
  );
}

function RenameDialog({ row, onClose, onSaved }: { row: Row; onClose: () => void; onSaved: () => Promise<void> }) {
  const { t } = useLocale();
  const [name, setName] = useState(row.name);
  const [desc, setDesc] = useState(row.info.description);
  const save = async () => {
    if (!name.trim()) throw t.prj_name_empty;
    await (row.serverId ? intakeServerProjectRename(row.serverId, name.trim()) : renameProject(row.info.id, name.trim(), desc));
    await onSaved();
  };
  return (
    <FormDialog title={t.prj_rename} action={t.ord_save} onClose={onClose} onSubmit={save}>
      <Field label={t.proj_create_name} hint={row.serverId ? undefined : t.prj_rename_hint} value={name} onChange={setName} />
      {!row.serverId && <Field label={t.proj_create_desc} value={desc} onChange={setDesc} />}
    </FormDialog>
  );
}

/** 刪 server 專案救不回來，而且影響整個團隊：要打出專案名稱才刪。 */
function DeleteDialog({ row, onClose, onDeleted }: { row: Row; onClose: () => void; onDeleted: () => Promise<void> }) {
  const { t } = useLocale();
  const [typed, setTyped] = useState("");
  const remove = async () => {
    if (row.info.counts.running > 0) throw t.proj_remove_running_blocked;
    if (typed.trim() !== row.name.trim()) throw t.prj_delete_mismatch(row.name.trim());
    await intakeServerProjectDelete(row.serverId!);
    await onDeleted();
  };
  return (
    <FormDialog title={t.prj_delete_title(row.name)} action={t.intake_srv_project_delete_confirm} onClose={onClose} onSubmit={remove}>
      <p className="ac-dialog-desc">{t.intake_srv_project_delete_warn}</p>
      <Field label={t.prj_delete_type} value={typed} onChange={setTyped} />
    </FormDialog>
  );
}
