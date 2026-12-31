import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Viewer } from "./share";

export interface PermanentShare {
  id: string;
  name: string;
  /** 連到哪個分頁（`Tab.shareKey`）；null＝另開新終端機。 */
  tabKey: string | null;
  control: boolean;
  /** 終端機大小由操作的人決定。 */
  viewerSize: boolean;
  /** 這台電腦有沒有它的金鑰。沒有的話要換一把才能用。 */
  hasKey: boolean;
  /** 鑰匙圈打不開，不知道有沒有金鑰——不可以叫使用者換金鑰。 */
  keyError: string | null;
  /** 指定的分頁現在沒有開著的終端機，對方連不進來。另開新終端機的一律是 false。 */
  offline: boolean;
  /** 觀看者所在的 PTY，中斷與收回控制權時要用。 */
  sessionId: string | null;
  viewers: Viewer[];
}

export interface PermanentStatus {
  items: PermanentShare[];
  port: number;
  lanAddress: string | null;
  /** 監聽不起來的原因，例如埠被占用。 */
  error: string | null;
}

export interface PermanentShareInput {
  id?: string;
  name: string;
  tabKey: string | null;
  control: boolean;
  viewerSize: boolean;
}

/** `retry`：上次沒讀到的金鑰、沒聽起來的埠再試一次（鑰匙圈可能會問使用者）。 */
export const permanentShareList = (retry = false) => invoke<PermanentStatus>("permanent_share_list", { retry });
export const permanentShareSave = (input: PermanentShareInput) => invoke<string>("permanent_share_save", { input });
export const permanentShareRemove = (id: string) => invoke<void>("permanent_share_remove", { id });
export const permanentShareRotate = (id: string) => invoke<void>("permanent_share_rotate", { id });
export const permanentShareSetPort = (port: number) => invoke<void>("permanent_share_set_port", { port });
export const permanentShareKey = (id: string) => invoke<string>("permanent_share_key", { id });

/** 告訴後端這個分頁的 PTY 是哪一個。 */
export const permanentShareBind = (tabKey: string, sessionId: string) =>
  invoke<void>("permanent_share_bind", { tabKey, sessionId });

/** 領取要開的新終端機。每個要求只會被領走一次。 */
export const permanentShareTakeOpens = () =>
  invoke<Array<{ tabKey: string; name: string }>>("permanent_share_take_opens");

/** 有新終端機要開。只是提醒，內容用 `permanentShareTakeOpens` 領。 */
export const onShareOpenTerminal = (cb: () => void): Promise<UnlistenFn> =>
  listen<unknown>("share://open-terminal", () => cb());

/** 有人用金鑰連進來了。`displayName` 是對方自報的，未經驗證。 */
export const onKeyViewerJoined = (cb: (v: { name: string; displayName: string }) => void): Promise<UnlistenFn> =>
  listen<{ name: string; displayName: string }>("share://key-viewer-joined", (e) => cb(e.payload));

/** 觀看端要求的大小 `[cols, rows]`；null＝沒有人在決定。 */
export const permanentShareViewerSize = (sessionId: string) =>
  invoke<[number, number] | null>("permanent_share_viewer_size", { sessionId });

export const onShareViewerSize = (
  cb: (v: { sessionId: string; size: [number, number] | null }) => void,
): Promise<UnlistenFn> =>
  listen<{ sessionId: string; size: [number, number] | null }>("share://viewer-size", (e) => cb(e.payload));
