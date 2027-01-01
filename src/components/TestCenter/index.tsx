import { useCallback, useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { onTasksUpdated } from "../../ipc/tasks";
import { getTestOverview, type TestOverview } from "../../ipc/testing";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { NextBar } from "./NextBar";
import { matches } from "./search";
import { Help } from "./Help";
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
  const [find, setFind] = useState("");
  const [idle, setIdle] = useState(false);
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
    // 輪到我的排前面；專案多時，不用做什麼的收起來。較舊的 server 沒有「下一步」，就照原本的順序全部列出。
    const rank = (p: TestOverview["projects"][number]) => (!p.next || p.next.mine ? 0 : p.next.code === "none" || p.next.code === "finished" ? 2 : 1);
    const many = view.projects.length > 5;
    const found = view.projects.filter((p) => !many || matches(find, [p.name, p.team])).sort((a, b) => rank(a) - rank(b));
    const rest = many && !find.trim() ? found.filter((p) => rank(p) === 2) : [];
    const row = (p: TestOverview["projects"][number]) => (
      <div key={p.id} className={`rv-row ac-order--${p.to_fix > 0 ? "bad" : "muted"}`}>
        <div className="rv-main">
          <button type="button" className="rv-title" onClick={() => setProject(p.id)}>{p.name}</button>
          <div className="rv-meta">
            <span>{p.team ?? t.tc_no_team}</span>
            {p.latest && <span>{t.tc_round(p.latest.no)} {p.latest.version}・{t.tc_round_status(p.latest.status)}・{t.tc_counts(p.latest.counts)}</span>}
          </div>
          {p.next && <NextBar next={p.next} />}
        </div>
        <span className="ac-order-badge">{p.to_fix > 0 && t.tc_to_fix(p.to_fix)}{(p.ai_ready ?? 0) > 0 && ` ${t.tc_ai_ready(p.ai_ready!)}`}{p.due > 0 && ` ${t.tc_due_count(p.due)}`}</span>
      </div>
    );
    return (
      <>
        {view.is_admin && !view.web.running && <p className={view.web.error ? "ac-bad-text" : "tc-note"}>{view.web.error ?? t.tc_web_off}</p>}
        <section>
          <h3>{t.tc_projects}</h3>
          {view.projects.length === 0 && <p className="rv-empty">{t.tc_no_projects}</p>}
          {many && <input type="search" className="rv-filter" placeholder={t.tc_find_project} aria-label={t.tc_find_project} value={find} onChange={(e) => setFind(e.target.value)} />}
          {many && found.length === 0 && <p className="rv-empty">{t.tc_no_hit}</p>}
          {found.filter((p) => !rest.includes(p)).map(row)}
          {rest.length > 0 && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" aria-expanded={idle} onClick={() => setIdle((v) => !v)}>{t.tc_idle(rest.length)}</button>}
          {idle && rest.map(row)}
        </section>
      </>
    );
  };
  return (
    <div className="rv" data-testid="test-center">
      <div className="rv-inner">
        <div className="rv-head">
          <h2>{t.test_center_tab}</h2>
          <span className="rv-grow" />
          {view?.is_admin && (
            <>
              {view.notify && <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setOpen("notify")}>{t.tc_notify}</button>}
              <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setOpen("web")}>{t.tc_web}</button>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setOpen("people")}>{t.tc_people}</button>
            </>
          )}
        </div>
        {view?.is_admin && !project && <Help items={[view.notify && [t.tc_notify, t.tc_h_notify], [t.tc_web, t.tc_h_web], [t.tc_people, t.tc_h_people]]} />}
        {now?.error && <p className="ac-bad-text" role="alert">{now.error}</p>}
        {body()}
      </div>
      {open === "people" && view && <TeamsDialog view={view} onClose={() => setOpen(null)} onChanged={reload} />}
      {open === "notify" && view?.notify && <NotifyDialog notify={view.notify} onClose={() => setOpen(null)} onChanged={reload} />}
      {open === "web" && view?.web_config && <WebDialog view={view} onClose={() => setOpen(null)} onChanged={reload} />}
    </div>
  );
}
