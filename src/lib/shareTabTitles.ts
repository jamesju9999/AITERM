import { useSyncExternalStore } from "react";

/** 永久分享識別碼 → 分頁名稱。分享面板在各自的分頁裡，要從這裡知道別的分頁叫什麼。 */
let titles: ReadonlyMap<string, string> = new Map();
const listeners = new Set<() => void>();

export function setShareTabTitles(next: ReadonlyMap<string, string>) {
  if (next.size === titles.size && [...next].every(([k, v]) => titles.get(k) === v)) return;
  titles = next;
  for (const l of listeners) l();
}

const subscribe = (cb: () => void) => {
  listeners.add(cb);
  return () => listeners.delete(cb);
};

export const useShareTabTitles = () => useSyncExternalStore(subscribe, () => titles);
