import { useCallback, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { intakeProjects, intakeTabCd, intakeTabStart, intakeTabStop, intakeTabs, type IntakeProject } from "../../ipc/intake";
import { getSessionCwd } from "../../ipc/fs";
import { useIntakeChanged } from "../../hooks/useIntakeChanged";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { useLocale } from "../../contexts/LocaleContext";
import { isUnder, projectForCwd } from "../../lib/intakeProject";
import { MailIcon } from "../Icons";
import { ProjectCreateDialog } from "../TaskBoard/ProjectCreateDialog";
import "./index.css";

interface Props {
  /** **PTY session id，不是 React 的分頁 id**（後端靠它找到終端機）。 */
  sessionId: string;
}

/** 終端機工具列上的「啟動問題收集」切換鈕：這個分頁成為某個專案問題的接收端。 */
export function IntakeToggle({ sessionId }: Props) {
  const { t } = useLocale();
  const [projectId, setProjectId] = useState<string | null>(null); // 目前收集的專案（null＝沒在收集）
  const [ready, setReady] = useState(true); // 偵測到 Claude Code 在這個分頁裡跑
  const [names, setNames] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [creating, setCreating] = useState(false);
  const [cdError, setCdError] = useState<string | null>(null);
  const [startError, setStartError] = useState<string | null>(null);
  // 登記後關於資料庫工具的提醒（伺服器沒開／Claude 要重啟）；取消登記時清掉。
  const [dbNote, setDbNote] = useState<string | null>(null);
  // 連到 server 時，這個分頁從 server 領題目（提示文字不同）；其餘操作與本機相同。
  const remote = useIntakeRemote();
  const [picking, setPicking] = useState<{ projects: IntakeProject[]; choice: string; cwd: string | null } | null>(null);

  const refresh = useCallback(() => {
    Promise.all([intakeTabs(), intakeProjects()])
      .then(([tabs, view]) => {
        const mine = tabs.find((x) => x.tab_id === sessionId);
        setProjectId(mine?.project_id ?? null);
        setReady(mine?.claude_ready ?? true);
        setNames(Object.fromEntries(view.projects.map((p) => [p.id, p.name])));
      })
      .catch(() => {});
  }, [sessionId]);

  useEffect(refresh, [refresh]);
  useIntakeChanged(refresh);

  async function start(project: string) {
    setBusy(true);
    setStartError(null);
    try {
      const info = await intakeTabStart(sessionId, project);
      setDbNote(info?.db_tools === "server_off" ? t.intake_db_tools_off : info?.claude_running ? t.intake_db_tools_restart : null);
      setPicking(null);
      refresh();
    } catch (e) {
      // 以前這裡沒接，後端拒絕時畫面完全沒反應。
      setStartError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  /** 替這個分頁切換到所選專案的目錄，成功後重新判斷分頁目錄，黃字就會自己消失。 */
  async function goToProjectDir(projectId: string) {
    setBusy(true);
    setCdError(null);
    try {
      await intakeTabCd(sessionId, projectId);
      const cwd = await getSessionCwd(sessionId).catch(() => null);
      setPicking((p) => (p ? { ...p, cwd } : p));
    } catch (e) {
      setCdError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  async function onClick() {
    if (busy) return;
    if (projectId !== null) {
      setBusy(true);
      try {
        await intakeTabStop(sessionId);
        setDbNote(null);
        refresh();
      } finally {
        setBusy(false);
      }
      return;
    }
    if (picking) {
      setPicking(null);
      return;
    }
    const [view, cwd] = await Promise.all([intakeProjects(), getSessionCwd(sessionId).catch(() => null)]);
    if (view.projects.length === 0) {
      setPicking({ projects: [], choice: "", cwd });
      return;
    }
    // 只有一個專案就直接開始；多個時預設選「分頁目錄所在的專案」。
    if (view.projects.length === 1) {
      await start(view.projects[0].id);
      return;
    }
    setPicking({ projects: view.projects, choice: (projectForCwd(view.projects, cwd) ?? view.projects[0]).id, cwd });
  }

  const canCreate = !remote.connected || remote.role === "admin";
  const on = projectId !== null;
  const chosen = picking?.projects.find((p) => p.id === picking.choice);
  const outside = !!(picking?.cwd && chosen?.repo_dir && !isUnder(picking.cwd, chosen.repo_dir));

  return (
    <div className="aiterm-intake-toggle">
      <button
        className={`aiterm-btn aiterm-btn--secondary aiterm-btn--sm ${on ? "aiterm-intake-toggle--on" : ""} ${on && !ready ? "aiterm-intake-toggle--waiting" : ""}`}
        title={on && !ready ? t.intake_toggle_waiting_hint : remote.connected ? t.intake_toggle_remote_tooltip : t.intake_toggle_tooltip}
        aria-pressed={on}
        disabled={busy}
        onClick={(e) => {
          e.stopPropagation();
          void onClick();
        }}
        style={{ display: "flex", alignItems: "center", gap: "6px" }}
      >
        <MailIcon size={14} />
        <span>{on ? `${t.intake_toggle_on}${names[projectId] ? `：${names[projectId]}` : ""}${ready ? "" : `（${t.intake_toggle_waiting}）`}` : t.intake_toggle_off}</span>
      </button>
      {startError && <p className="aiterm-intake-toggle__err" role="alert">{startError}</p>}
      {on && dbNote && <p className="aiterm-intake-toggle__note">{dbNote}</p>}
      {/* 工具列有自己的堆疊層，視窗要掛到 body 才不會被終端機蓋住或裁掉。 */}
      {creating && createPortal(
        <div onClick={(e) => e.stopPropagation()}>
          <ProjectCreateDialog
            where={remote.connected ? "server" : "local"}
            onClose={() => setCreating(false)}
            onCreated={(id) => {
              setCreating(false);
              void start(id.replace(/^remote:/, ""));
            }}
          />
        </div>,
        document.body,
      )}
      {picking && (
        <div className="aiterm-intake-toggle__pop" role="dialog" onClick={(e) => e.stopPropagation()}>
          {picking.projects.length === 0 ? (
            <>
              <p>{canCreate ? t.intake_no_projects : t.intake_no_projects_member}</p>
              {canCreate && (
                <div className="aiterm-intake-toggle__row">
                  <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={() => setCreating(true)}>{t.proj_new}</button>
                </div>
              )}
            </>
          ) : (
            <>
              <label>
                {t.intake_toggle_pick}
                <select value={picking.choice} onChange={(e) => {
                    setCdError(null);
                    setPicking({ ...picking, choice: e.target.value });
                  }}>
                  {picking.projects.map((p) => (
                    <option key={p.id} value={p.id}>{p.name}</option>
                  ))}
                </select>
              </label>
              {outside && (
                <>
                  <p className="aiterm-intake-toggle__warn">{t.intake_toggle_outside.replace("{dir}", chosen?.repo_dir ?? "")}</p>
                  <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void goToProjectDir(picking.choice)}>
                    {t.intake_toggle_cd}
                  </button>
                  {cdError && <p className="aiterm-intake-toggle__err" role="alert">{cdError}</p>}
                </>
              )}
              <div className="aiterm-intake-toggle__row">
                <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={busy} onClick={() => void start(picking.choice)}>
                  {t.intake_toggle_start}
                </button>
                <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setPicking(null)}>
                  {t.intake_cancel}
                </button>
              </div>
            </>
          )}
        </div>
      )}
    </div>
  );
}
