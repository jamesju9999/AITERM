import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import {
  onFileDrop,
  onShareViewerUpload,
  shareViewerUploadData,
  shareViewerUploadPath,
  type UploadProgress,
} from "../../ipc/shareViewer";
import { fileToBase64 } from "../../lib/fileToBase64";
import type { Translations } from "../../lib/i18n";

interface Options {
  connId: string;
  rootRef: RefObject<HTMLElement | null>;
  isActive: boolean;
  /** `"control"`、`"read_only"`，或還沒連上／已結束時的 `null`。 */
  mode: string | null;
  /** 對方接受的單檔上限；`null` 代表對方不支援。 */
  maxBytes: number | null;
  /** 把遠端路徑放進輸入位置。 */
  insert: (paths: string) => void;
}

interface Item {
  size?: number;
  send: (connId: string, maxBytes: number) => Promise<string>;
}

const ERROR_VISIBLE_MS = 8000;

/** 對方回傳的路徑會被當成輸入送出，先拿掉控制字元；含空白時加引號。 */
export function quoteRemotePath(path: string): string {
  // eslint-disable-next-line no-control-regex
  const clean = path.replace(/[\x00-\x1f\x7f]/g, "");
  return /\s/.test(clean) ? `"${clean}"` : clean;
}

export function uploadErrorText(t: Translations, code: string, maxBytes: number | null): string {
  switch (code) {
    case "read_only": return t.remote_upload_err_read_only;
    case "unsupported": return t.remote_upload_err_unsupported;
    case "too_large":
      return t.remote_upload_err_too_large.replace(
        "{mb}", String(Math.floor((maxBytes ?? 0) / (1024 * 1024))),
      );
    case "is_directory": return t.remote_upload_err_directory;
    case "not_allowed": return t.remote_upload_err_control_lost;
    default: return t.remote_upload_err_generic;
  }
}

export function useRemoteUpload(options: Options) {
  const [progress, setProgress] = useState<UploadProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  // 傳檔期間控制權、連線、輸入位置都可能變，一律讀最新的值。
  const latest = useRef(options);
  latest.current = options;
  const queue = useRef<Promise<void>>(Promise.resolve());

  const { connId, rootRef, isActive } = options;

  const run = useCallback((items: Item[]) => {
    const { mode, maxBytes, connId: startedOn } = latest.current;
    if (!mode || items.length === 0) return;
    if (mode !== "control") return setError("read_only");
    if (!maxBytes) return setError("unsupported");
    if (items.some((i) => (i.size ?? 0) > maxBytes)) return setError("too_large");
    setError(null);
    queue.current = queue.current.then(async () => {
      const paths: string[] = [];
      let failure: string | null = null;
      for (const item of items) {
        try {
          paths.push(quoteRemotePath(await item.send(startedOn, maxBytes)));
        } catch (e) {
          failure = typeof e === "string" ? e : "io_error";
          break;
        }
      }
      setProgress(null);
      const now = latest.current;
      // 分頁可能已經改連別台，舊的路徑在那裡沒有意義。
      if (now.connId !== startedOn) return;
      if (paths.length > 0) {
        if (now.mode === "control") now.insert(paths.join(" "));
        else failure = "not_allowed";
      }
      if (failure) setError(failure);
    });
  }, []);

  useEffect(() => {
    if (!error) return;
    const timer = setTimeout(() => setError(null), ERROR_VISIBLE_MS);
    return () => clearTimeout(timer);
  }, [error]);

  useEffect(() => {
    if (!connId) return;
    let un: (() => void) | undefined;
    let disposed = false;
    onShareViewerUpload(connId, setProgress)
      .then((f) => { if (disposed) f(); else un = f; })
      .catch(() => {});
    return () => { disposed = true; un?.(); };
  }, [connId]);

  useEffect(() => {
    if (!isActive) return;
    const onPaste = (e: ClipboardEvent) => {
      const files = Array.from(e.clipboardData?.files ?? []);
      if (files.length === 0) return; // 貼文字維持原本的行為
      const target = e.target as Element | null;
      // 唯讀時輸入框停用，焦點會落在 body。
      const mine = target === document.body || rootRef.current?.contains(target);
      if (!mine || target?.closest("[data-remote-ai-panel]")) return;
      e.preventDefault();
      e.stopPropagation();
      run(files.map((f) => ({
        size: f.size,
        send: async (id) => shareViewerUploadData(id, f.name, await fileToBase64(f)),
      })));
    };
    // capture：xterm 自己的 paste 處理會 stopPropagation，冒泡階段收不到。
    window.addEventListener("paste", onPaste, true);

    let un: (() => void) | undefined;
    let disposed = false;
    onFileDrop(({ paths, position }) => {
      const r = rootRef.current?.getBoundingClientRect();
      if (disposed || !r) return;
      const x = position.x / window.devicePixelRatio;
      const y = position.y / window.devicePixelRatio;
      if (x < r.left || x > r.right || y < r.top || y > r.bottom) return;
      run(paths.map((p) => ({ send: (id, max) => shareViewerUploadPath(id, p, max) })));
    })
      .then((f) => { if (disposed) f(); else un = f; })
      .catch(() => {});

    return () => {
      disposed = true;
      un?.();
      window.removeEventListener("paste", onPaste, true);
    };
  }, [isActive, rootRef, run]);

  return { progress, error };
}
