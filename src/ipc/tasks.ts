import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

// ── Types (mirror Rust tasks/store.rs) ───────────────────────────────────────

export type TaskStatus = "planning" | "queued" | "running" | "done";
export type TaskOutcome = "success" | "failed" | "cancelled";

export interface AttachmentRow {
  id: string;
  task_id: string;
  filename: string;
  stored_path: string;
}

export interface TaskRow {
  id: string;
  /** 連到 server 的共用看板：這張卡正由誰領取處理（只有從 server 來的卡片會有）。 */
  claimed_by?: string | null;
  title: string;
  body: string;
  project_dir: string;
  /** 使用者自由輸入的分類文字，用來在同一狀態欄內把卡片分組顯示。 */
  label: string | null;
  status: TaskStatus;
  parallel_ok: boolean;
  interactive: boolean;
  sort_order: number;
  outcome: TaskOutcome | null;
  tab_id: string | null;
  transcript_path: string | null;
  error_message: string | null;
  created_at: string;
  dispatched_at: number | null;
  finished_at: number | null;
  /** AI 履行摘要（工作報告用）。只有跑過的卡片會有。 */
  ai_summary: string | null;
  /** 封存時間（Unix 秒）。有值代表已經從看板上收起來，資料仍完整保留。 */
  archived_at: number | null;
  /** 這次派工給 `claude --session-id` 的 UUID。指令不是 claude 時是 null。 */
  session_id: string | null;
  /** 複製進卡片資料夾的 session.jsonl 路徑。有值代表有完整的逐輪記錄。 */
  session_path: string | null;
  /** 派工時要不要走 Claude Bridge。 */
  use_bridge: boolean;
  /**
   * 選了帳號組合時凍結的 `{opus,sonnet,haiku}` JSON 快照字串；`null` 代表
   * 「沿用當下的全域橋接設定」（`use_bridge=true` 時）或不適用
   * （`use_bridge=false` 時）。
   */
  bridge_tiers: string | null;
  /** 這張卡片專屬 git worktree 的路徑；`null` 代表沒有隔離或已經合併清理過。 */
  worktree_path: string | null;
  /** 上面那個 worktree 所在的分支名稱，跟 `worktree_path` 同進退。 */
  worktree_branch: string | null;
  /** `null` 代表沿用全域的 isolate_with_worktree 設定。 */
  isolate_worktree: boolean | null;
  /** 一般卡片用哪個 AI 工具：`codex`，或 `null`＝Claude Code。Agent 卡看 Agent 的設定。 */
  cli?: string | null;
  /** 一般卡片選 Codex 時的模型。 */
  model?: string | null;
  /** 模組卡：審核通過時審核者寫的交件摘要（對外提供了什麼），團隊分工裡給其他工程師看。 */
  provides?: string | null;
  /** 指派給哪個 Agent（Agent 協作）。`null` = 一般卡片。 */
  agent_id: string | null;
  /** Agent 卡片在 Agent 分支上的 commit 範圍起點／終點。 */
  start_sha: string | null;
  end_sha: string | null;
  /** `work`（模組／一般卡片）| `review` | `fix` | `merge`，後三種由後端自動建立。 */
  card_kind: CardKind;
  /** review／fix 卡所屬的模組。 */
  module_id: string | null;
  /** review 卡：被審的卡；fix 卡：要它修正的那張審查。 */
  review_of: string | null;
  /** review 卡的判定；merge 卡：有沒有合回程式庫（沒有的話是原因）。 */
  verdict: "pass" | "fail" | "attention" | "repo_merged" | "repo_dirty" | "repo_merge_in_progress" | "repo_diverged" | null;
  /** review 卡 reasons 的 JSON 陣列字串。 */
  review_reasons: string | null;
  /** 模組卡：使用者手動放行。 */
  module_override: boolean;
  /** 模組卡：這是一份規格（審查通過後交給協調者拆解派工）。 */
  is_spec: boolean;
  /** 小修改快速路徑：做完跳過審查。 */
  fast?: boolean;
  /** 實作卡：由哪一份規格模組拆出來的。 */
  from_spec: string | null;
  /** 共用看板：屬於哪張工單。 */
  order_id?: string | null;
  /** 派出去的 claude 撞到用量上限、正在等額度（unix 秒）；換帳號或過一陣子會自動續跑。 */
  quota_wait_at?: number | null;
  /** 規格拆出的實作卡：依賴的前置卡 id（JSON 陣列字串）。 */
  depends_on?: string | null;
  /** 閒置工程師接走這張卡時，原本的負責人（agent id）。 */
  assigned_from?: string | null;
  /** 上面那次重新分配的時間（unix 秒）。 */
  assigned_at?: number | null;
  /** 開工前合併進來的前置卡 id（JSON 陣列字串）。 */
  premerged?: string | null;
  /** 派出去的 claude 結束一輪回覆後停下來等人（unix 秒）。 */
  reply_wait_at?: number | null;
  /** App 重啟時被中斷，下次派工會用 `claude --resume` 接回原本的對話。 */
  resume_session?: boolean;
}

export type CardKind = "work" | "review" | "fix" | "merge" | "plan" | "verify";

export interface TaskWithAttachments extends TaskRow {
  attachments: AttachmentRow[];
}

export interface TaskBoardConfig {
  max_concurrent: number;
  /** 派工時是否為每張卡片建立獨立的 git worktree。 */
  isolate_with_worktree: boolean;
  /** Agent 協作的非互動卡片不載入外掛、技能與使用者自己的 MCP 伺服器。 */
  lean_agent_dispatch?: boolean;
  claude_command: string;
  auto_close_finished_tabs: boolean;
  notify_desktop_on_finish: boolean;
  notify_telegram_on_finish: boolean;
  /** 非互動卡片連續多久沒有終端機輸出就判定「疑似卡住」而標記失敗（單位：秒）。 */
  stuck_timeout_secs: number;
}

// ── Commands ────────────────────────────────────────────────────────────────

export const listTasks = (projectId: string): Promise<TaskWithAttachments[]> =>
  invoke("tasks_list", { projectId });

/** 一張卡用了多少 token（鏡射 Rust tasks::usage::TokenUsage）。 */
export interface TokenUsage {
  input: number;
  cache_write: number;
  cache_read: number;
  output: number;
  /** API 呼叫次數。 */
  calls: number;
}

/** 每張卡的 token 用量（task id → 用量）；沒有對話記錄的卡片不在裡面。 */
export const listTokenUsage = (projectId: string): Promise<Record<string, TokenUsage>> =>
  invoke("tasks_token_usage", { projectId });

/** 專案的 token 上限（null = 沒設）。用到上限後 Agent 卡先不派工。 */
export const getTokenBudget = (projectId: string): Promise<number | null> => invoke("tasks_get_token_budget", { projectId });

/** 設定專案的 token 上限；null 取消。 */
export const setTokenBudget = (projectId: string, budget: number | null): Promise<void> =>
  invoke("tasks_set_token_budget", { projectId, budget });

/** 專案簡介（null = 沒寫）。每張 Agent 卡派工時放在提示前面，連同自動產生的團隊分工。 */
export const getProjectBrief = (projectId: string): Promise<string | null> => invoke("tasks_get_project_brief", { projectId });

/** 共用看板專案是不是「由 server 執行」；本機專案回 null（沒有這個概念）。 */
export const getOrchestration = (projectId: string): Promise<boolean | null> => invoke("tasks_get_orchestration", { projectId });

/** 開關「由 server 執行」（管理員限定，由 server 判斷，被拒會丟出原因）。 */
export const setOrchestration = (projectId: string, enabled: boolean): Promise<void> => invoke("tasks_set_orchestration", { projectId, enabled });

/** 核准 server 編排產生的「合併待核准」卡；回傳合併結果說明（管理員限定）。 */
export const approveMerge = (cardId: string): Promise<string> => invoke("tasks_approve_merge", { cardId });

/** 設定專案簡介；空白或 null 刪除。 */
export const setProjectBrief = (projectId: string, brief: string | null): Promise<void> =>
  invoke("tasks_set_project_brief", { projectId, brief });

export interface ProjectNote {
  id: number;
  /** 留下這則的 Agent 名稱；使用者自己加的是空字串。 */
  author: string;
  text: string;
  created_at: string;
}
export const listProjectNotes = (projectId: string): Promise<ProjectNote[]> => invoke("tasks_list_notes", { projectId });
/** 互動卡被審核者退回後，還在等使用者選「新開／接回原對話」的修正卡。 */
export interface FixChoiceItem {
  module_id: string;
  module_title: string;
  fix_id: string;
  /** 這個模組第幾次被退回。 */
  round: number;
  /** 原本的對話檔還在，才接得回。 */
  can_resume: boolean;
  /** 這個模組上次記住的選擇；沒記過是 null。 */
  remembered: FixMode | null;
}
export type FixMode = "fresh" | "resume";
export const listFixChoices = (projectId: string): Promise<FixChoiceItem[]> => invoke("tasks_list_fix_choices", { projectId });
/** `remember` 為真才記在模組上，之後同模組退回直接照選。選接回但接不回會 reject。 */
export const chooseFix = (projectId: string, moduleId: string, mode: FixMode, remember: boolean): Promise<void> =>
  invoke("tasks_choose_fix", { projectId, moduleId, mode, remember });
export interface CardMessage {
  id: number;
  /** Unix 秒。 */
  at: number;
  kind: "nudge" | "tell";
  /** 收到這句話的卡片。 */
  task_id: string;
  /** 說話的 Agent；使用者補充是 null。 */
  from_agent: string | null;
  to_agent: string | null;
  text: string;
}
/** 最近的補充一句與 Agent 之間的傳訊（活動記錄用）。 */
export const listCardMessages = (projectId: string): Promise<CardMessage[]> => invoke("tasks_list_messages", { projectId });
export const addProjectNote = (projectId: string, text: string): Promise<ProjectNote> => invoke("tasks_add_note", { projectId, text });
export const deleteProjectNote = (projectId: string, id: number): Promise<void> => invoke("tasks_delete_note", { projectId, id });

export const createTask = (
  projectId: string,
  args: {
    title: string;
    body: string;
    project_dir: string;
    parallel_ok: boolean;
    interactive: boolean;
    use_bridge: boolean;
    bridge_tiers: string | null;
    label: string | null;
    isolate_worktree: boolean | null;
    cli?: string | null;
    model?: string | null;
  },
): Promise<string> => invoke("tasks_create", { projectId, args });

export const cloneTask = (projectId: string, id: string): Promise<string> =>
  invoke("tasks_clone", { projectId, id });

export const updateTask = (
  projectId: string,
  args: {
    id: string;
    title: string;
    body: string;
    project_dir: string;
    parallel_ok: boolean;
    interactive: boolean;
    use_bridge: boolean;
    bridge_tiers: string | null;
    label: string | null;
    isolate_worktree: boolean | null;
    cli?: string | null;
    model?: string | null;
  },
): Promise<void> => invoke("tasks_update", { projectId, args });

export const moveTask = (
  projectId: string,
  id: string,
  to_status: TaskStatus,
  sort_order: number,
): Promise<void> => invoke("tasks_move", { projectId, args: { id, to_status, sort_order } });

export const stopTask = (projectId: string, id: string): Promise<void> =>
  invoke("tasks_stop", { projectId, id });

/** 已完成的卡片「接著談」：用原本的 Claude session 重開分頁接回對話，回傳分頁 id。不改卡片狀態。 */
export const continueChat = (projectId: string, id: string): Promise<{ dir: string; line: string }> =>
  invoke("tasks_continue_chat", { projectId, id });

/** 執行中的卡片「補充一句」：直接把一句話送進它的 Claude session（不開分頁、不停掉重建）。 */
export const nudgeTask = (projectId: string, id: string, message: string): Promise<void> =>
  invoke("tasks_nudge", { projectId, id, message });

export const markTaskDone = (projectId: string, id: string): Promise<void> =>
  invoke("tasks_mark_done", { projectId, id });

/**
 * 「合併回原分支」的結果。衝突不是錯誤，而是需要使用者當下決定要就地解還是
 * 還原，所以後端用結構化結果回傳（見 commands/tasks.rs 的 MergeOutcome），
 * 前端不必去比對 git 的錯誤字串。
 */
export type MergeOutcome =
  | { status: "merged" }
  /** 合併成功，但 worktree 目錄刪不掉。不是失敗——成果已經在原分支上了。 */
  | { status: "merged_but_not_cleaned"; path: string; detail: string }
  | { status: "conflict"; files: string[] }
  | { status: "blocked"; reason: "dirty_base" | "merge_in_progress"; files: string[] };

/** `git merge --abort`。worktree 與分支不動，成果仍在那個分支上。 */
export const abortMerge = (projectId: string, id: string): Promise<void> =>
  invoke("tasks_abort_merge", { projectId, id });

export const mergeTaskWorktree = (projectId: string, id: string): Promise<MergeOutcome> =>
  invoke("tasks_merge_worktree", { projectId, id });

export const deleteTask = (
  projectId: string,
  id: string,
  close_tab: boolean,
): Promise<void> => invoke("tasks_delete", { projectId, args: { id, close_tab } });

export const addAttachment = (
  projectId: string,
  id: string,
  filename: string,
  bytes: Uint8Array,
): Promise<AttachmentRow> =>
  invoke("tasks_add_attachment", {
    projectId,
    args: { id, filename, bytes: Array.from(bytes) },
  });

export const removeAttachment = (projectId: string, attachmentId: string): Promise<void> =>
  invoke("tasks_remove_attachment", { projectId, attachmentId });

/** `tailChars` 只取最後那麼多字元（對話記錄視窗用，避免巨大的 session 凍結畫面）；不給就是整份。 */
export const readTranscript = (projectId: string, id: string, tailChars?: number): Promise<string> =>
  invoke("tasks_read_transcript", { projectId, id, tailChars });

export const saveTranscript = (projectId: string, id: string, text: string): Promise<void> =>
  invoke("tasks_save_transcript", { projectId, id, text });

export const setSummary = (projectId: string, id: string, summary: string): Promise<void> =>
  invoke("tasks_set_summary", { projectId, taskId: id, summary });

/**
 * 直接設定 Label，不受「只有 planning 能編輯」限制——拖曳換組跟
 * queued/running/done 卡片的 Label 快速編輯都走這裡，跟 `updateTask`
 * 完全分開，不會連帶動到 title/body/project_dir。
 */
export const setTaskLabel = (projectId: string, id: string, label: string | null): Promise<void> =>
  invoke("tasks_set_label", { projectId, taskId: id, label });

/** 把一張已完成的卡片從看板上收起來。 */
export const archiveTask = (projectId: string, taskId: string): Promise<void> =>
  invoke("tasks_archive", { projectId, taskId });

/** 把封存的卡片放回「已完成」欄。 */
export const unarchiveTask = (projectId: string, taskId: string): Promise<void> =>
  invoke("tasks_unarchive", { projectId, taskId });

/** 一次收走整個「已完成」欄，回傳實際封存了幾張。 */
export const archiveDoneTasks = (projectId: string): Promise<number> =>
  invoke("tasks_archive_done", { projectId });

/** 鏡射 Rust 的 `commands::tasks::ArchivePage`。 */
export interface ArchivePage {
  rows: TaskRow[];
  /** 符合搜尋條件的總數，分頁靠它算頁數。 */
  total: number;
}

/**
 * 封存清單的一頁，新封存的在前。`query` 空字串代表不過濾。
 *
 * 過濾與分頁都在 SQL 做——封存清單是唯一被設計成會無限成長的地方。
 */
export const listArchivedTasks = (
  projectId: string,
  query: string,
  limit: number,
  offset: number,
): Promise<ArchivePage> =>
  invoke("tasks_list_archived", { projectId, query, limit, offset });

export const getTaskBoardConfig = (): Promise<TaskBoardConfig> => invoke("task_board_get_config");
/** 「Codex 環境變數」有沒有設定（內容不回傳）。 */
export const codexEnvStatus = (): Promise<boolean> => invoke("codex_env_status");
/** 存「Codex 環境變數」（多行 KEY=VALUE）；空字串 = 清除。 */
export const setCodexEnv = (text: string): Promise<void> => invoke("codex_env_set", { text });

export interface CodexInfo {
  models: { slug: string; name: string }[];
  /** `codex login status` 的第一行；null = 跑不起來。 */
  login: string | null;
  error: string | null;
}
/** Agent 設定對話框選 Codex 時：OpenAI 的模型清單與登入狀態。 */
export const codexInfo = (): Promise<CodexInfo> => invoke("codex_info");

export const setTaskBoardConfig = (value: TaskBoardConfig): Promise<void> =>
  invoke("task_board_set_config", { value });

/** Fires (no payload) after any task mutation or scheduler transition. */
export const onTasksUpdated = (cb: () => void): Promise<UnlistenFn> =>
  listen("tasks-updated", () => cb());
