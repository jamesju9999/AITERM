import { useCallback, useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { onTasksUpdated } from "../../ipc/tasks";
import { getTestOverview, type TestOverview } from "../../ipc/testing";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { HomeList } from "./HomeList";
import { ManageMenu } from "./ManageMenu";
import { NotifyDialog } from "./NotifyDialog";
import { ProjectPane } from "./ProjectPane";
import { TeamsDialog } from "./TeamsDialog";
import { WebDialog } from "./WebDialog";
import "../TaskBoard/index.css";
import "../AgentCanvas/index.css";
import "../AgentCanvas/Orders/index.css";
import "../ReviewView/index.css";
import "./index.css";

/** 測試中心：看測試進度、回報缺陷的修正結果；管理員管測試組與測試網頁。測試本身在瀏覽器進行。 */
export function TestCenterView({ onOpenCanvas }: { onOpenCanvas?: (projectId: string, name: string) => void } = {}) {
  const { t } = useLocale();
  const remote = useIntakeRemote();
  const server = remote.connected ? remote.id || remote.addr : "";
  const [loaded, setLoaded] = useState<{ server: string; view: TestOverview | null; error: string | null } | null>(null);
  const [stamp, setStamp] = useState(0);
  const [project, setProject] = useState<string | null>(null);
  const [help, setHelp] = useState(false);
  const [open, setOpen] = useState<"people" | "web" | "notify" | null>(null);

  const reload = useCallback(async () => {
    if (!server) return;
    try {
      const view = await getTestOverview();
      setLoaded({ server, view, error: null });
    } catch (e) {
      // 斷線時保留原本的內容，並說明原因。
      setLoaded((cur) => ({ server, view: cur?.server === server ? cur.view : null, error: String(e) }));
    }
  }, [server]);
  useEffect(() => {
    const load = () => {
      setStamp((n) => n + 1);
      void reload();
    };
    load();
    return unlistenOnCleanup(onTasksUpdated(load), "tasks-updated");
  }, [reload]);

  const now = server && loaded?.server === server ? loaded : undefined;
  const view = now?.view;
  const body = () => {
    if (!remote.connected) return <p className="rv-empty">{t.tc_no_server}</p>;
    if (!now) return <p className="rv-empty">{t.ord_loading}</p>;
    if (!view) return now.error ? null : <p className="rv-empty">{t.tc_old_server}</p>;
    if (project && view.projects.some((p) => p.id === project)) return <ProjectPane key={project} id={project} stamp={stamp} isAdmin={view.is_admin} notify={view.notify} onBack={() => setProject(null)} onOpenCanvas={onOpenCanvas} />;
    return (
      <>
        {view.is_admin && !view.web.running && <p className={view.web.error ? "ac-bad-text" : "tc-note"}>{view.web.error ?? t.tc_web_off}</p>}
        <HomeList projects={view.projects} onOpen={setProject} />
      </>
    );
  };
  return (
    <div className="rv" data-testid="test-center">
      <div className="rv-inner">
        <div className="rv-head">
          <h2>{t.test_center_tab}</h2>
          <span className="rv-grow" />
          {view && !project && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" aria-label={t.tc_page_help} title={t.tc_page_help} aria-expanded={help} onClick={() => setHelp((v) => !v)}>?</button>}
          {view?.is_admin && (
            <ManageMenu
              items={[
                { name: t.tc_people, what: t.tc_h_people, onClick: () => setOpen("people") },
                { name: t.tc_web, what: t.tc_h_web, onClick: () => setOpen("web") },
                ...(view.notify ? [{ name: t.tc_notify, what: t.tc_h_notify, onClick: () => setOpen("notify") }] : []),
              ]}
            />
          )}
        </div>
        {help && view && !project && (
          <div className="tc-help"><div>
            {[[t.tc_group_todo, t.tc_h_todo], [t.tc_group_wait, t.tc_h_wait], [t.tc_group_done, t.tc_h_done], ...(view.is_admin ? [[t.tc_manage, t.tc_h_manage]] : [])].map(([name, what]) => <p key={name}><b>{name}</b>{what}</p>)}
          </div></div>
        )}
        {now?.error && <p className="ac-bad-text" role="alert">{now.error}</p>}
        {body()}
      </div>
      {open === "people" && view && <TeamsDialog view={view} onClose={() => setOpen(null)} onChanged={reload} />}
      {open === "notify" && view?.notify && <NotifyDialog notify={view.notify} onClose={() => setOpen(null)} onChanged={reload} />}
      {open === "web" && view?.web_config && <WebDialog view={view} onClose={() => setOpen(null)} onChanged={reload} />}
    </div>
  );
}
