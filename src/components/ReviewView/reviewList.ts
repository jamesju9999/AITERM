import type { OrderReview, ReviewOrder, ReviewQuestion } from "../../ipc/orders";
import { endedOrders, isEnded, openOrders } from "../AgentCanvas/Orders/orderView";

export type Todo =
  | { kind: "order"; since: number; project_id: string; order: ReviewOrder }
  | { kind: "question"; since: number; project_id: string; question: ReviewQuestion }
  | { kind: "drop"; since: number; project_id: string; problem: string };

/** 輪到這個人處理的工單：能審的，或卡住而且能重試的。 */
const isMine = (o: ReviewOrder): boolean => !isEnded(o) && o.can_review && (!!o.awaiting || o.problems.length > 0);

/** 審核台的三區；`project` 有值時只看那個專案。等最久的排最前面，投件資料夾的問題沒有時間，放最後。 */
export function reviewList(v: OrderReview, project: string | null) {
  const keep = <T extends { project_id: string }>(rows: T[]): T[] => (project ? rows.filter((r) => r.project_id === project) : rows);
  const orders = keep(v.orders);
  const todo: Todo[] = [
    ...orders.filter(isMine).map((order): Todo => ({ kind: "order", since: order.waiting_since ?? order.created_at, project_id: order.project_id, order })),
    ...keep(v.questions).map((question): Todo => ({ kind: "question", since: question.created_at, project_id: question.project_id, question })),
    ...keep(v.drops).map((d): Todo => ({ kind: "drop", since: Infinity, ...d })),
  ];
  todo.sort((a, b) => (a.since === b.since ? 0 : a.since - b.since));
  return { todo, going: openOrders(orders.filter((o) => !isMine(o))) as ReviewOrder[], ended: endedOrders(orders) as ReviewOrder[] };
}
