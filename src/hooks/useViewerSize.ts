import { useEffect, type RefObject } from "react";
import { onShareViewerSize, permanentShareViewerSize } from "../ipc/permanentShare";
import type { ShareFitAddon } from "../lib/shareFit";
import { unlistenOnCleanup } from "../lib/eventSubscription";

/** 分享的對方決定大小時，讓這個終端機照著改；對方離開就恢復。 */
export function useViewerSize(sessionId: string, fitRef: RefObject<ShareFitAddon | null>) {
  useEffect(() => {
    if (!sessionId) return;
    let alive = true;
    let heard = false;
    const apply = (size: [number, number] | null | undefined) => {
      if (alive) fitRef.current?.setViewerSize(size ? { cols: size[0], rows: size[1] } : null);
    };
    const listening = onShareViewerSize((v) => {
      if (v.sessionId !== sessionId) return;
      heard = true;
      apply(v.size);
    });
    // 訂閱好之前可能已經有人決定大小了，補查一次；事件比較新，不可以被蓋掉。
    void listening
      .then(() => permanentShareViewerSize(sessionId))
      .then((size) => { if (size && !heard) apply(size); })
      .catch(() => {});
    const stop = unlistenOnCleanup(listening, "share://viewer-size");
    return () => {
      alive = false;
      stop();
    };
  }, [sessionId, fitRef]);
}
