import { invoke } from "@tauri-apps/api/core";

export interface DirEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size: number | null;
}

/** Get the current working directory of a PTY session. */
export const getSessionCwd = (id: string): Promise<string | null> =>
  invoke<string | null>("pty_get_cwd", { id });

/** List directory children. Pass an empty path to list the session's CWD. */
export const listDirectory = (id: string, path: string = ""): Promise<DirEntry[]> =>
  invoke<DirEntry[]>("pty_list_dir", { id, path });

export interface DriveInfo {
  path: string;
  kind: "fixed" | "removable" | "network" | "cdrom" | "ramdisk" | "unknown";
}

/** Drive roots with their device type. Empty on non-Windows platforms. */
export const listDrives = (): Promise<DriveInfo[]> =>
  invoke<DriveInfo[]>("list_drives");

export interface FileContent {
  content: string;
  truncated: boolean;
}

/** Read a text file's content. Throws if binary or unreadable. */
export const readFile = (path: string): Promise<FileContent> =>
  invoke<FileContent>("pty_read_file", { path });

/** Write a text file. Creates or overwrites. */
export const writeTextFile = (path: string, content: string): Promise<void> =>
  invoke<void>("write_text_file", { path, content });

/** Write a binary file (e.g. a zip the user picked a location for). Creates or overwrites. */
export const writeBinaryFile = (path: string, bytes: Uint8Array): Promise<void> =>
  invoke<void>("write_binary_file", { path, bytes: Array.from(bytes) });

/** Read any file as base64 (e.g. a CSV/JSON the user picked in an open dialog). */
export const readFileBase64 = (path: string): Promise<string> => invoke<string>("read_file_as_bytes", { path });
