import { useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { acceptVerification } from "../../ipc/agents";
import { getOrder, type OrderCard, type ReviewOrder } from "../../ipc/orders";
import { answerServerQuestion, cancelServerQuestion } from "../../ipc/serverQuestions";
import { NewOrderDialog } from "../AgentCanvas/Orders/NewOrderDialog";
import { OrderDetailDialog } from "../AgentCanvas/Orders/OrderDetailDialog";
import { isEnded, orderTone } from "../AgentCanvas/Orders/orderView";
import { ServerQuestionRow } from "../AgentCanvas/ServerQuestionRow";
import { VerifyReportDialog } from "../AgentCanvas/VerifyReportDialog";
import { NewSystemsDialog } from "./NewSystemsDialog";
import { reviewList } from "./reviewList";
import { useReview } from "./useReview";
import "../TaskBoard/index.css";
import "../AgentCanvas/index.css";
import "../AgentCanvas/Orders/index.css";
import "./index.css";

/** 審核台：所有共用專案的工單進度，等你處理的排最上面。 */
export function ReviewView({ isActive, onCount, onOpenProject }: { isActive: boolean; onCount: (n: number) => void; onOpenProject: (id: string, name: string) => void }) {
  const { t, locale } = useLocale();
  const remote = useIntakeRemote();
  const { view, error, at, reload } = useReview(remote.connected ? remote.id || remote.addr : "");
  const [project, setProject] = useState<string | null>(null);
  const [showEnded, setShowEnded] = useState(false);
  const [openId, setOpenId] = useState<string | null>(null);
  const [verify, setVerify] = useState<{ projectId: string; card: OrderCard } | null>(null);
  /** 全新系統：正在填需求，或正在改設定。 */
  const [newSystem, setNewSystem] = useState<"create" | "settings" | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const [drafts, setDrafts] = useState<Record<number, string>>({});

  const count = view ? reviewList(view, null).todo.length : 0;
  useEffect(() => onCount(count), [count, onCount]);

  const nameOf = (id: string) => view?.projects.find((p) => p.id === id)?.name ?? "";
  const act = async (f: () => Promise<void>) => {
    setBusy(true);
    setFailed(null);
    try {
      await f();
    } catch (e) {
      setFailed(String(e));
    } finally {
      setBusy(false);
      await reload();
    }
  };
  const waited = (since: number) => {
    const m = Math.max(0, Math.floor((at - since) / 60));
    return m < 60 ? t.rv_waited_minutes(m) : m < 1440 ? t.rv_waited_hours(Math.floor(m / 60)) : t.rv_waited_days(Math.floor(m / 1440));
  };
  const projectLink = (id: string) => (
    <button type="button" className="rv-project" title={t.rv_open_project} onClick={() => onOpenProject(id, nameOf(id))}>
      {nameOf(id)}
    </button>
  );
  const orderRow = (o: ReviewOrder, note: string) => {
    const stuck = o.problems.length > 0 && !isEnded(o);
    return (
      <div key={o.id} className={`rv-row ac-order--${orderTone(o)}`} data-testid={`rv-order-${o.id}`}>
        <div className="rv-main">
          <button type="button" className="rv-title" onClick={() => setOpenId(o.id)}>
            {o.title}
          </button>
          {stuck && <div className="rv-why">{o.problems[0]}</div>}
          <div className="rv-meta">
            {projectLink(o.project_id)}
            <span>{t.ord_created(o.created_by, new Date(o.created_at * 1000).toLocaleString(locale))}</span>
          </div>
        </div>
        <span className="ac-order-badge">
          {stuck ? t.ord_needs_help : t.ord_stage(o.stage)}
          {o.stage === "building" && o.total > 0 && ` ${o.passed}/${o.total}`}
        </span>
        {note && <span className="rv-time">{note}</span>}
      </div>
    );
  };

  const body = () => {
    if (!remote.connected) return <p className="rv-empty">{t.rv_no_server}</p>;
    if (view === undefined) return <p className="rv-empty">{t.ord_loading}</p>;
    if (view === null) return error ? null : <p className="rv-empty">{t.rv_old_server}</p>;
    if (view.projects.length === 0 && view.drops.length === 0) 
      return (
        <div className="rv-empty">
          <p>{t.rv_no_orders}</p>
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => onOpenProject("", "")}>{t.rv_open_canvas}</button>
        </div>
      );
    // 篩選中的專案可能已經不在清單裡了。
    const { todo, going, ended } = reviewList(view, view.projects.some((p) => p.id === project) ? project : null);
    return (
      <>
        <section>
          <h3>{t.rv_todo(todo.length)}</h3>
          {todo.length === 0 && <p className="rv-empty">{t.rv_todo_empty}</p>}
          {todo.map((x) =>
            x.kind === "order" ? (
              orderRow(x.order, waited(x.since))
            ) : x.kind === "question" ? (
              <div key={`q${x.question.id}`} className="rv-ask">
                <div className="rv-meta">
                  {projectLink(x.project_id)}
                  <span>{x.question.card_title}</span>
                  <span className="rv-time">{waited(x.since)}</span>
                </div>
                <ServerQuestionRow
                  q={x.question}
                  from={x.question.agent_name ?? ""}
                  busy={busy}
                  draft={drafts[x.question.id] ?? ""}
                  onDraft={(v) => setDrafts((d) => ({ ...d, [x.question.id]: v }))}
                  onAnswer={(a) => act(() => answerServerQuestion(x.question.id, a))}
                  onCancel={remote.role === "admin" ? () => act(() => cancelServerQuestion(x.question.id)) : undefined}
                />
              </div>
            ) : (
              <div key={`d${x.project_id}`} className="rv-row ac-order--bad" data-testid="rv-drop">
                <div className="rv-main">
                  <div className="rv-title">{x.project_id ? t.rv_drop_problem : t.rv_new_system_problem}</div>
                  <div className="rv-why">{x.problem}</div>
                  {x.project_id && <div className="rv-meta">{projectLink(x.project_id)}</div>}
                </div>
              </div>
            ),
          )}
        </section>
        <section>
          <h3>{t.rv_going(going.length)}</h3>
          {going.length === 0 && <p className="rv-empty">{t.rv_going_empty}</p>}
          {going.map((o) => orderRow(o, o.awaiting ? `${t.rv_others}・${waited(o.waiting_since ?? o.created_at)}` : ""))}
        </section>
        {ended.length > 0 && (
          <section>
            <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" aria-expanded={showEnded} onClick={() => setShowEnded((v) => !v)}>
              {t.rv_ended(ended.length)}
            </button>
            {showEnded && ended.map((o) => orderRow(o, new Date((o.finished_at ?? 0) * 1000).toLocaleString(locale)))}
          </section>
        )}
      </>
    );
  };

  const opened = view?.orders.find((o) => o.id === openId);
  return (
    <div className="rv" data-testid="review-view">
      <div className="rv-inner">
        <div className="rv-head">
          <h2>{t.review_tab}</h2>
          <span className="rv-grow" />
          {view?.new_systems?.is_admin && (
            <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => setNewSystem("settings")}>
              {t.rv_new_system_settings}
            </button>
          )}
          {view?.new_systems?.can_create && (
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setNewSystem("create")}>
              {t.rv_new_system}
            </button>
          )}
          {view && view.projects.length > 1 && (
            <select className="rv-filter" aria-label={t.rv_filter} value={project ?? ""} onChange={(e) => setProject(e.target.value || null)}>
              <option value="">{t.rv_all_projects}</option>
              {view.projects.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
          )}
        </div>
        {error && (
          <p className="ac-bad-text" role="alert">
            {error}
          </p>
        )}
        {failed && (
          <p className="ac-bad-text" role="alert">
            {failed}{" "}
            <button type="button" className="rv-project" onClick={() => setFailed(null)}>
              {t.ord_close}
            </button>
          </p>
        )}
        {body()}
      </div>
      {openId && opened && (
        <OrderDetailDialog
          key={openId}
          orderId={openId}
          summary={opened}
          onClose={() => setOpenId(null)}
          onChanged={reload}
          onOpenVerify={(cardId) =>
            void act(async () => {
              const card = (await getOrder(opened.id)).cards.find((c) => c.id === cardId);
              if (card) setVerify({ projectId: opened.project_id, card });
            })
          }
        />
      )}
      {newSystem === "create" && <NewOrderDialog projectId={null} acceptsDrop={isActive} onClose={() => setNewSystem(null)} onCreated={reload} />}
      {newSystem === "settings" && <NewSystemsDialog onClose={() => setNewSystem(null)} onSaved={reload} />}
      {verify && (
        <VerifyReportDialog
          projectId={verify.projectId}
          projectName={nameOf(verify.projectId)}
          taskId={verify.card.id}
          canAccept={verify.card.verdict === "attention" || verify.card.verdict === "fail" || verify.card.outcome === "failed"}
          onAccept={() => {
            setVerify(null);
            void act(() => acceptVerification(verify.projectId, verify.card.id));
          }}
          onClose={() => setVerify(null)}
        />
      )}
    </div>
  );
}
