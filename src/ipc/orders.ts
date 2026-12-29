import { invoke } from "@tauri-apps/api/core";

export type OrderStage =
  | "queued" | "spec" | "spec_review" | "planning" | "building" | "integrating" | "fixing" | "verifying" | "merge_review" | "done" | "cancelled";
export type OrderGate = "spec" | "merge";

export interface OrderOptions {
  enabled: boolean;
  /** 同時進行幾張工單（1–8，等待審核的也算）。 */
  max_active: number;
  /** 規格要先由人審核才拆工。 */
  spec_gate: boolean;
  /** 審核人（成員 id）。 */
  reviewers: string[];
}

export interface OrderSettings extends OrderOptions {
  /** 啟用條件：代碼，文字在畫面端翻譯。 */
  readiness: { missing: string[]; warnings: string[] };
  members: { id: string; name: string }[];
  is_admin: boolean;
  can_review: boolean;
}

export interface OrderSummary {
  id: string;
  title: string;
  status: "queued" | "active" | "done" | "cancelled";
  stage: OrderStage;
  /** 正在等人審的關卡與版本。 */
  awaiting: { gate: OrderGate; sha: string } | null;
  /** 需要人處理的原因。 */
  problems: string[];
  passed: number;
  total: number;
  created_by: string;
  created_at: number;
  finished_at: number | null;
  can_review: boolean;
  can_manage: boolean;
}

export interface OrderDecision {
  id: number;
  gate: OrderGate;
  sha: string;
  decision: "approve" | "reject";
  reason: string;
  decided_by: string;
  decided_at: number;
}

export interface OrderCard {
  id: string;
  title: string;
  status: string;
  outcome: string | null;
  verdict: string | null;
}

export interface OrderDetail extends OrderSummary {
  requirement: string;
  spec: string;
  test_report: string | null;
  verify_card_id: string | null;
  decisions: OrderDecision[];
  cards: OrderCard[];
  merged_sha: string | null;
}

export interface OrderDiff {
  /** `git diff --name-status` 的每一行。 */
  files: string[];
  patch: string;
  truncated: boolean;
}

/** 本機專案或舊版 server 回 null（不顯示工單）。 */
export const getOrderSettings = (projectId: string): Promise<OrderSettings | null> => invoke("orders_settings_get", { projectId });
export const setOrderSettings = (projectId: string, settings: OrderOptions): Promise<OrderSettings> => invoke("orders_settings_set", { projectId, settings });
export const listOrders = (projectId: string): Promise<OrderSummary[]> => invoke("orders_list", { projectId });
export const createOrder = (projectId: string, title: string, requirement: string): Promise<OrderSummary> => invoke("orders_create", { projectId, title, requirement });
export const getOrder = (orderId: string): Promise<OrderDetail> => invoke("orders_get", { orderId });
export const getOrderDiff = (orderId: string): Promise<OrderDiff> => invoke("orders_diff", { orderId });
/** `sha` 是畫面上看到的版本；已經換了新版本時 server 會拒絕。 */
export const decideOrder = (orderId: string, gate: OrderGate, sha: string, approve: boolean, reason: string): Promise<void> =>
  invoke("orders_decide", { orderId, gate, sha, approve, reason });
export const retryOrder = (orderId: string): Promise<void> => invoke("orders_retry", { orderId });
export const moveOrder = (orderId: string, up: boolean): Promise<void> => invoke("orders_move", { orderId, up });
export const cancelOrder = (orderId: string): Promise<void> => invoke("orders_cancel", { orderId });
