import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface ViewerConnected {
  /** 連線 id——後續所有事件都掛在它上面。 */
  connId: string;
  /**
   * **這一端算出的 4 位驗證碼，要唸給對方聽。**
   *
   * 跟著回傳值走而不是用事件送：它在 Rust 那邊握手完成時就算出來了，而
   * 訂閱者要等這個 Promise resolve、分頁開好、元件掛載之後才存在——用事件
   * 必然遺失。實機測試就是這樣抓到的（觀看端的驗證碼永遠空白）。
   *
   * 跟主控端相反：那邊的碼絕不送到前端。兩邊不對稱是刻意的。
   */
  sas: string;
}

export interface ShareViewerConnectArgs {
  host: string;
  port: number;
  code: string;
  displayName: string;
  /** CLI host 的預共享金鑰（hex）。短碼模式與地址簿模式都留空。 */
  key?: string;
  /**
   * 地址簿的條目 id。帶了它就由**後端**去 keychain 取金鑰——已存的金鑰
   * 不跨 IPC，前端從頭到尾拿不到它。帶了這個就不要再帶 `key`。
   */
  savedHostId?: string;
}

/**
 * 連進別台機器分享出來的終端機。
 *
 * 傳輸跑在 Rust，不在這裡：要連的是 TLS ＋ 自簽憑證，而 webview 的
 * `new WebSocket("wss://...")` 會拒絕自簽憑證且沒有程式化例外。
 */
export function shareViewerConnect(args: ShareViewerConnectArgs): Promise<ViewerConnected> {
  return invoke<ViewerConnected>("share_viewer_connect", {
    host: args.host,
    port: args.port,
    code: args.code,
    displayName: args.displayName,
    key: args.key,
    savedHostId: args.savedHostId,
  });
}

/**
 * 告訴後端「所有事件都訂閱好了，可以開始送」。
 *
 * **一定要在註冊完每一個 listener 之後才呼叫。** 主控端瞬間核准時（CLI host
 * 的金鑰模式），`Granted` 與它後面那批畫面重播會在這個元件掛載之前就送出，
 * 而 Tauri 事件不重播——早一步呼叫這支，那些事件就直接消失，畫面永遠停在
 * 「等待對方同意」。
 */
export function shareViewerReady(connId: string): Promise<void> {
  return invoke<void>("share_viewer_ready", { connId });
}

/** 把按鍵送給對方。唯讀時不該呼叫——伺服器端還有一道授權檢查。 */
export function shareViewerSend(connId: string, data: string): Promise<void> {
  return invoke<void>("share_viewer_send", { connId, data });
}

/** 告訴對方這個視窗容得下多大。只有 `ViewerGranted.viewerSize` 為真時有作用。 */
export function shareViewerResize(connId: string, cols: number, rows: number): Promise<void> {
  return invoke<void>("share_viewer_resize", { connId, cols, rows });
}

export function shareViewerDisconnect(connId: string): Promise<void> {
  return invoke<void>("share_viewer_disconnect", { connId });
}

export interface ViewerGranted {
  /** `"read_only"` 或 `"control"`。 */
  mode: string;
  /** 主控端的終端機尺寸——xterm 必須照這個建，不能用自己的視窗大小。 */
  cols: number;
  rows: number;
  /** 主控端的 `std::env::consts::OS`（`"windows"`/`"macos"`/`"linux"`）。
   *  後續 resize 通知（`mode` 為空字串那種）這欄也是空字串，不用理它。 */
  hostOs: string;
  /** 對方接受的單檔上限；沒有值代表對方是不支援傳檔的舊版。
   *  後續 resize 通知（`mode` 為空字串）沒有這個資訊，不可拿來更新。 */
  uploadMaxBytes?: number | null;
  /** 對方能提供 Claude Code 提問紀錄。後續 resize 通知一樣不可拿來更新。 */
  claudeHistory?: boolean;
  /** 有控制權時，終端機大小由這一端決定。後續 resize 通知一樣不可拿來更新。 */
  viewerSize?: boolean;
}

export function onShareViewerGranted(
  connId: string,
  cb: (g: ViewerGranted) => void,
): Promise<UnlistenFn> {
  return listen<ViewerGranted>(`share-viewer://granted/${connId}`, (e) => cb(e.payload));
}

/** 遠端 PTY 畫面，base64 編碼（跟本機 `pty://data` 同樣的形狀）。 */
export function onShareViewerData(
  connId: string,
  cb: (base64: string) => void,
): Promise<UnlistenFn> {
  return listen<{ base64: string }>(`share-viewer://data/${connId}`, (e) =>
    cb(e.payload.base64),
  );
}

/**
 * 落後太多，要清空畫面——下一批 data 是全量重播。
 *
 * 不能忽略：漏掉的位元組可能截斷 ANSI 逃脫序列，帶著壞掉的畫面繼續是不會
 * 自己好的。
 */
export function onShareViewerResync(connId: string, cb: () => void): Promise<UnlistenFn> {
  return listen<unknown>(`share-viewer://resync/${connId}`, () => cb());
}

export function onShareViewerControlChanged(
  connId: string,
  cb: (mode: string) => void,
): Promise<UnlistenFn> {
  return listen<{ mode: string }>(`share-viewer://control/${connId}`, (e) =>
    cb(e.payload.mode),
  );
}

/** 連線結束。`reason` 是 `EndReason` 的 snake_case 字串。 */
export function onShareViewerEnded(
  connId: string,
  cb: (reason: string) => void,
): Promise<UnlistenFn> {
  return listen<{ reason: string }>(`share-viewer://ended/${connId}`, (e) =>
    cb(e.payload.reason),
  );
}

/** 傳一個貼上的檔案，回傳它在主控端的路徑。失敗時 reject 一個代碼字串。 */
export function shareViewerUploadData(
  connId: string,
  name: string,
  base64Data: string,
): Promise<string> {
  return invoke<string>("share_viewer_upload_data", { connId, name, base64Data });
}

/** 傳一個拖進來的檔案，由後端讀取。 */
export function shareViewerUploadPath(
  connId: string,
  path: string,
  maxBytes: number,
): Promise<string> {
  return invoke<string>("share_viewer_upload_path", { connId, path, maxBytes });
}

export interface UploadProgress {
  name: string;
  sent: number;
  total: number;
}

export function onShareViewerUpload(
  connId: string,
  cb: (p: UploadProgress) => void,
): Promise<UnlistenFn> {
  return listen<UploadProgress>(`share-viewer://upload/${connId}`, (e) => cb(e.payload));
}

export interface FileDrop {
  paths: string[];
  /** 實體像素。跟 DOM 座標比較前要除以 `devicePixelRatio`。 */
  position: { x: number; y: number };
}

/** 系統拖放。Tauri 會在網頁的 `drop` 事件之前攔下它，所以只能聽這個。 */
export function onFileDrop(cb: (d: FileDrop) => void): Promise<UnlistenFn> {
  return listen<FileDrop>("tauri://drag-drop", (e) => cb(e.payload));
}
