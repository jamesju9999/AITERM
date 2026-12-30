import { invoke } from "@tauri-apps/api/core";

import type { ServerQuestion } from "./serverQuestions";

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
  /** 投件資料夾（server 上的完整路徑）；空字串＝不收件。 */
  drop_dir: string;
  /** 哪些事要通知到 Teams；較舊的 server 沒有。 */
  notify?: OrderNotify;
}

export interface OrderNotify {
  stuck: boolean;
  refused: boolean;
  done: boolean;
  created: boolean;
}

export interface OrderSettings extends OrderOptions {
  /** 啟用條件：代碼，文字在畫面端翻譯。 */
  readiness: { missing: string[]; warnings: string[] };
  members: { id: string; name: string }[];
  is_admin: boolean;
  can_review: boolean;
  /** 投件資料夾目前的問題；正常為 null。 */
  drop_problem: string | null;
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
  /** 從什麼時候停在現在的狀態；較舊的 server 沒有。 */
  waiting_since?: number;
  can_review: boolean;
  can_manage: boolean;
}

export type ReviewOrder = OrderSummary & { project_id: string };
export type ReviewQuestion = ServerQuestion & { card_title: string; agent_name: string | null };

/** 審核台：所有共用專案。 */
export interface OrderReview {
  projects: { id: string; name: string }[];
  orders: ReviewOrder[];
  questions: ReviewQuestion[];
  /** `project_id` 是空字串時，是新專案投件資料夾的問題。 */
  drops: { project_id: string; problem: string }[];
  /** 能不能建立全新系統；較舊的 server 沒有。 */
  new_systems?: { can_create: boolean; is_admin: boolean };
}

/** 全新系統的設定（整台 server 一份）。 */
export interface NewSystemOptions {
  /** 新程式庫放在哪個資料夾底下；空字串＝這個功能關閉。 */
  repo_root: string;
  /** 新專案投件資料夾；空字串＝只能從審核台建立。 */
  drop_dir: string;
  /** 新專案的審核人（成員 id），也可以建立新系統。 */
  reviewers: string[];
}

export interface NewSystemSettings extends NewSystemOptions {
  members: { id: string; name: string }[];
  problem: string | null;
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
  /** 需求文件。 */
  files: { name: string; size: number }[];
  spec: string;
  /** 核准這份規格後會生效的測試指令；空字串＝規格沒寫。不適用時為 null，較舊的 server 沒有。 */
  test_command?: string | null;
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
/** 沒連 server 或 server 較舊時回 null。 */
export const getOrderReview = (): Promise<OrderReview | null> => invoke("orders_review");
export const listOrders = (projectId: string): Promise<OrderSummary[]> => invoke("orders_list", { projectId });
/** `paths`：這台電腦上要附的檔案；有附檔時標題與內容可以留空。 */
export const createOrder = (projectId: string, title: string, requirement: string, paths: string[]): Promise<OrderSummary> =>
  invoke("orders_create", { projectId, title, requirement, paths });
export const getNewSystems = (): Promise<NewSystemSettings> => invoke("orders_new_systems_get");
export const setNewSystems = (settings: NewSystemOptions): Promise<NewSystemSettings> => invoke("orders_new_systems_set", { settings });
/** 建立全新系統：專案、程式庫、團隊與第一張工單都由 server 準備。 */
export const createNewSystem = (title: string, requirement: string, paths: string[]): Promise<{ project_id: string; order_id: string }> =>
  invoke("orders_new_system_create", { title, requirement, paths });
/** 下載需求文件並用預設程式打開。 */
export const openOrderFile = (orderId: string, name: string): Promise<void> => invoke("orders_open_file", { orderId, name });
export const getOrder = (orderId: string): Promise<OrderDetail> => invoke("orders_get", { orderId });
export const getOrderDiff = (orderId: string): Promise<OrderDiff> => invoke("orders_diff", { orderId });
/** `sha` 與 `testCommand` 是畫面上看到的版本與測試指令；和 server 現在的不同時會拒絕。 */
export const decideOrder = (orderId: string, gate: OrderGate, sha: string, approve: boolean, reason: string, testCommand = ""): Promise<void> =>
  invoke("orders_decide", { orderId, gate, sha, approve, reason, testCommand });
export const retryOrder = (orderId: string): Promise<void> => invoke("orders_retry", { orderId });
export const moveOrder = (orderId: string, up: boolean): Promise<void> => invoke("orders_move", { orderId, up });
export const cancelOrder = (orderId: string): Promise<void> => invoke("orders_cancel", { orderId });
