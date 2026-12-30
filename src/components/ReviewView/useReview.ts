import { useCallback, useEffect, useRef, useState } from "react";

import { getOrderReview, type OrderReview } from "../../ipc/orders";
import { onTasksUpdated } from "../../ipc/tasks";
import { unlistenOnCleanup } from "../../lib/eventSubscription";

/** 沒有變動也定期重讀：等待時間要會走，漏掉的推播也補得回來。 */
const EVERY_MS = 60_000;

/** 審核台的資料。`server` 是目前連的 server；換了就重讀。讀取中又有變動時，讀完再讀一次，不會同時發好幾個。 */
export function useReview(server: string) {
  const [loaded, setLoaded] = useState<{ server: string; view: OrderReview | null; error: string | null; at: number } | null>(null);
  const state = useRef({ server, busy: false, again: false });

  const reload = useCallback(async () => {
    const s = state.current;
    if (s.busy) {
      s.again = true;
      return;
    }
    s.busy = true;
    try {
      do {
        s.again = false;
        const from = s.server;
        try {
          const view = await getOrderReview();
          if (from === s.server) setLoaded({ server: from, view, error: null, at: Date.now() / 1000 });
          else s.again = true;
        } catch (e) {
          // 斷線時保留原本的內容，並說明原因。
          if (from === s.server) setLoaded((cur) => ({ server: from, view: cur?.server === from ? cur.view : null, error: String(e), at: Date.now() / 1000 }));
          else s.again = true;
        }
      } while (s.again);
    } finally {
      s.busy = false;
    }
  }, []);

  useEffect(() => {
    state.current.server = server;
    if (!server) return;
    const load = () => void reload();
    load();
    const timer = setInterval(load, EVERY_MS);
    const off = unlistenOnCleanup(onTasksUpdated(load), "tasks-updated");
    return () => {
      clearInterval(timer);
      off();
    };
  }, [server, reload]);

  return { ...(server && loaded?.server === server ? loaded : { view: undefined, error: null, at: 0 }), reload };
}
