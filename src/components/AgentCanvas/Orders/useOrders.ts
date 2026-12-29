import { useCallback, useEffect, useRef, useState } from "react";

import { getOrderSettings, listOrders, type OrderSettings, type OrderSummary } from "../../../ipc/orders";
import { onTasksUpdated } from "../../../ipc/tasks";
import { unlistenOnCleanup } from "../../../lib/eventSubscription";

interface Loaded {
  projectId: string;
  settings: OrderSettings | null;
  orders: OrderSummary[];
}

/** 共用專案的工單設定與列表；看板有變動就重讀。本機專案、舊版 server 或讀不到時 `settings` 是 null。 */
export function useOrders(projectId: string | null, shared: boolean) {
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  // 只採用最後一次讀取的結果：server 連續推送時，先發的可能比較晚回來。
  const seq = useRef(0);

  const reload = useCallback(async () => {
    if (!projectId || !shared) return;
    const mine = ++seq.current;
    try {
      const settings = await getOrderSettings(projectId);
      const orders = settings ? await listOrders(projectId) : [];
      if (mine === seq.current) setLoaded({ projectId, settings, orders });
    } catch {
      // 斷線之類的暫時錯誤保留目前畫面；連線狀態另有顯示。
    }
  }, [projectId, shared]);

  useEffect(() => {
    if (!projectId || !shared) return;
    const counter = seq;
    const load = () => void reload();
    load();
    const unlisten = unlistenOnCleanup(onTasksUpdated(load), "tasks-updated");
    return () => {
      counter.current++;
      unlisten();
    };
  }, [projectId, shared, reload]);

  const now = shared && loaded?.projectId === projectId ? loaded : null;
  return { settings: now?.settings ?? null, orders: now?.orders ?? EMPTY, reload };
}

const EMPTY: OrderSummary[] = [];
