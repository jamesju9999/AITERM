import { useCallback, useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { onTasksUpdated } from "../../ipc/tasks";
import { getTestOverview, type TestOverview } from "../../ipc/testing";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { useWantedProject } from "../../lib/openProject";
import { OpenSettingsButton } from "../OpenSettingsButton";
import { ProjectCreateDialog } from "../TaskBoard/ProjectCreateDialog";
import { HelpButton, HelpPanel } from "./Help";
import { HomeList } from "./HomeList";
import { isSetUp } from "./setUp";
import { StartSteps } from "./StartSteps";
import { ClickUpDialog } from "./ClickUp";
import { DescMenu } from "./DescMenu";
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
  const [open, setOpen] = useState<"people" | "team" | "project" | "web" | "notify" | "clickup" | null>(null);

  useWantedProject("test-center", (id) => setProject(id || null));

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
  // 進到專案後只留專案自己的標題與設定。
  const inProject = !!view?.projects.some((p) => p.id === project);
  const starting = !!view?.is_admin && !isSetUp(view);
  const body = () => {
    if (!remote.connected) return <div className="rv-empty tc-offline"><p>{t.tc_no_server}</p><OpenSettingsButton tab="sharedServer" /></div>;
    if (!now) return <p className="rv-empty">{t.ord_loading}</p>;
    if (!view) return now.error ? null : <p className="rv-empty">{t.tc_old_server}</p>;
    if (inProject) return <ProjectPane key={project} id={project!} stamp={stamp} isAdmin={view.is_admin} notify={view.notify} onBack={() => setProject(null)} onOpenCanvas={onOpenCanvas} />;
    return (
      <>
        {view.is_admin && !view.web.running && (view.web.error || !starting) && <p className={view.web.error ? "ac-bad-text" : "tc-note"}>{view.web.error ?? t.tc_web_off}</p>}
        {starting && <StartSteps view={view} onWeb={() => setOpen("web")} onProject={() => setOpen("project")} onPeople={() => setOpen("people")} onTeam={() => setOpen("team")} />}
        {(!starting || view.projects.length > 0) && <HomeList projects={view.projects} onOpen={setProject} />}
      </>
    );
  };
  return (
    <div className="rv" data-testid="test-center">
      <div className="rv-inner">
        {!inProject && (
          <div className="rv-head">
            <h2>{t.test_center_tab}</h2>
            <span className="rv-grow" />
            {view && <HelpButton />}
            {view?.is_admin && (
              <DescMenu
                label={t.tc_manage}
                items={[
                  { name: t.tc_s_project, what: t.tc_h_project, onClick: () => setOpen("project") },
                  { name: t.tc_people, what: t.tc_h_people, onClick: () => setOpen("people") },
                  { name: t.tc_web, what: t.tc_h_web, onClick: () => setOpen("web") },
                  ...(view.notify ? [{ name: t.tc_notify, what: t.tc_h_notify, onClick: () => setOpen("notify") }] : []),
                  ...(view.clickup ? [{ name: t.tc_cu, what: t.tc_h_cu, onClick: () => setOpen("clickup") }] : []),
                ]}
              />
            )}
          </div>
        )}
        {view && !inProject && <HelpPanel items={[[t.tc_group_todo, t.tc_h_todo], [t.tc_group_wait, t.tc_h_wait], [t.tc_group_done, t.tc_h_done], view.is_admin && [t.tc_manage, t.tc_h_manage]]} />}
        {now?.error && <p className="ac-bad-text" role="alert">{now.error}</p>}
        {body()}
      </div>
      {open === "project" && <ProjectCreateDialog where="server" onClose={() => setOpen(null)} onCreated={() => { setOpen(null); void reload(); }} />}
      {(open === "people" || open === "team") && view && <TeamsDialog view={view} toTeam={open === "team"} onClose={() => setOpen(null)} onChanged={reload} />}
      {open === "notify" && view?.notify && <NotifyDialog notify={view.notify} onClose={() => setOpen(null)} onChanged={reload} />}
      {open === "clickup" && view?.clickup && <ClickUpDialog value={view.clickup} onClose={() => setOpen(null)} onChanged={reload} />}
      {open === "web" && view?.web_config && <WebDialog view={view} turnOn={starting} onClose={() => setOpen(null)} onChanged={reload} />}
    </div>
  );
}
