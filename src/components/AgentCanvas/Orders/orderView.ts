import type { OrderSettings, OrderSummary } from "../../../ipc/orders";
import type { TaskRow } from "../../../ipc/tasks";

/** 畫布要顯示哪些卡：全部、一般卡片（不屬於工單）、或某一張工單的 id。 */
export type OrderFilter = "all" | "plain" | (string & {});

export type OrderTone = "review" | "bad" | "work" | "muted" | "ok";

export function orderTone(o: OrderSummary): OrderTone {
  if (o.status === "done") return "ok";
  if (o.status === "cancelled") return "muted";
  if (o.problems.length) return "bad";
  if (o.awaiting) return "review";
  return o.status === "active" ? "work" : "muted";
}

export const isEnded = (o: OrderSummary): boolean => o.status === "done" || o.status === "cancelled";

/** 需要人的排前面：等待審核 → 需要處理 → 進行中 → 排隊中；同一類維持原本順序。已結束的不在這裡。 */
export function openOrders(orders: OrderSummary[]): OrderSummary[] {
  const rank = { review: 0, bad: 1, work: 2, muted: 3, ok: 4 } as const;
  return orders.filter((o) => !isEnded(o)).sort((a, b) => rank[orderTone(a)] - rank[orderTone(b)]);
}

export const endedOrders = (orders: OrderSummary[]): OrderSummary[] =>
  orders.filter(isEnded).sort((a, b) => (b.finished_at ?? 0) - (a.finished_at ?? 0));

/** 篩選畫布上的卡。處理中的卡（與它所屬的模組）一定留著，不然忙碌的 Agent 會看起來像閒置。 */
export function filterByOrder<T extends TaskRow>(tasks: T[], filter: OrderFilter): T[] {
  if (filter === "all") return tasks;
  const running = tasks.filter((c) => c.status === "running");
  const keep = new Set(running.flatMap((c) => [c.id, c.module_id]));
  return tasks.filter((c) => (filter === "plain" ? !c.order_id : c.order_id === filter) || keep.has(c.id));
}

/** 工單列要不要出現：啟用後大家都看得到；沒啟用時只有管理員看得到（用來啟用），或還留著以前的工單。 */
export const ordersVisible = (settings: OrderSettings | null, orders: OrderSummary[]): settings is OrderSettings =>
  !!settings && (settings.enabled || settings.is_admin || orders.length > 0);

/** 選檔視窗列出的格式；真正的檢查在後端（`order_files.rs`）。 */
export const ORDER_FILE_TYPES = ["docx", "doc", "docm", "odt", "rtf", "xlsx", "xls", "xlsm", "ods", "pptx", "ppt", "odp", "pdf", "png", "jpg", "jpeg", "gif", "webp", "txt", "md", "csv"];
