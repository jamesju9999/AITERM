import { invoke } from "@tauri-apps/api/core";

// ── Types（鏡射 Rust commands/projects.rs）──────────────────────────────

/** 專案資料夾目前的可用狀態。非 `ok` 時 counts 全為 0。 */
export type ProjectStatus = "ok" | "missing" | "invalid" | "incompatible";

export interface ProjectCounts {
  planning: number;
  queued: number;
  running: number;
  done: number;
}

export interface ProjectInfo {
  id: string;
  name: string;
  description: string;
  path: string;
  status: ProjectStatus;
  counts: ProjectCounts;
  error: string | null;
  /** 程式碼資料夾；還沒選是 null。共用專案的在 server 上，這裡也是 null。 */
  code_dir?: string | null;
  /** 選過但這台電腦上找不到。 */
  code_missing?: boolean;
  /** 看板資料由 AITerm 保管，跟程式碼分開（舊專案是 false）。 */
  separate?: boolean;
}

// ── Commands ───────────────────────────────────────────────────────────

export const listProjects = (): Promise<ProjectInfo[]> => invoke("projects_list");

export const createProject = (args: {
  /** 空字串＝之後再選。 */
  codeDir: string;
  name: string;
  description: string;
}): Promise<string> =>
  invoke("projects_create", {
    args: { code_dir: args.codeDir, name: args.name, description: args.description },
  });

/** 匯出成可以帶到別台電腦的資料夾，回傳它的位置。 */
export const exportProject = (id: string, parent: string): Promise<string> => invoke("projects_export", { id, parent });

/** 開啟既有專案。這同時就是「匯入」——別台機器複製過來的資料夾，挑它的 .aitprj。 */
export const openProject = (aitprjPath: string): Promise<string> =>
  invoke("projects_open", { aitprjPath });

/** `deleteFolder` 為 true 時連同磁碟資料夾一起刪除，且無法復原。 */
export const removeProject = (id: string, deleteFolder: boolean): Promise<void> =>
  invoke("projects_remove", { args: { id, delete_folder: deleteFolder } });

export const renameProject = (id: string, name: string, description: string): Promise<void> =>
  invoke("projects_rename", { args: { id, name, description } });

/** 這個專案的卡片用過的工作目錄，供新增工作時快捷選取。 */
export const usedDirs = (projectId: string): Promise<string[]> =>
  invoke("tasks_used_dirs", { projectId });

/** 這個專案的卡片用過的 Label，供新增/編輯工作時快捷選取。 */
export const usedLabels = (projectId: string): Promise<string[]> =>
  invoke("tasks_used_labels", { projectId });
