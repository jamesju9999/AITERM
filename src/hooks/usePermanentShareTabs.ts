import { useEffect, useRef, type Dispatch, type RefObject, type SetStateAction } from "react";
import { sendNotification } from "@tauri-apps/plugin-notification";
import type { Tab } from "../components/TabBar";
import {
  onKeyViewerJoined,
  onShareOpenTerminal,
  permanentShareBind,
  permanentShareTakeOpens,
} from "../ipc/permanentShare";
import { unlistenOnCleanup } from "../lib/eventSubscription";
import { ensureNotificationPermission } from "../lib/notifyPermission";
import type { Translations } from "../lib/i18n";
import { setShareTabTitles } from "../lib/shareTabTitles";

/** 終端機分頁超過這麼久還沒啟動好，就當成開不起來。 */
const START_LIMIT_MS = 5000;

interface Args {
  tabs: Tab[];
  tabsRef: RefObject<Tab[]>;
  activeIdRef: RefObject<string>;
  setTabs: Dispatch<SetStateAction<Tab[]>>;
  selectTab: (id: string) => void;
  t: Translations;
}

/** 永久分享跟分頁的接線：回報分頁的 PTY、替連進來的人開新終端機、通知。 */
export function usePermanentShareTabs({ tabs, tabsRef, activeIdRef, setTabs, selectTab, t }: Args) {
  const boundRef = useRef(new Map<string, string>());
  useEffect(() => {
    setShareTabTitles(new Map(tabs.flatMap((tab) => (tab.shareKey ? [[tab.shareKey, tab.title] as const] : []))));
    for (const { shareKey, ptySessionId } of tabs) {
      if (!shareKey || !ptySessionId || boundRef.current.get(shareKey) === ptySessionId) continue;
      boundRef.current.set(shareKey, ptySessionId);
      permanentShareBind(shareKey, ptySessionId).catch(() => boundRef.current.delete(shareKey));
    }
  }, [tabs]);

  /** 分頁 id → 第一次發現它還沒啟動好的時間。 */
  const startingRef = useRef(new Map<string, number>());
  useEffect(() => {
    const open = async () => {
      for (const { tabKey, name } of await permanentShareTakeOpens()) {
        const old = tabsRef.current.find((tab) => tab.shareKey === tabKey);
        // 還原的分頁還在啟動中，等一下就會回報，不用再開。等太久就是沒開成功。
        if (old && !old.ptySessionId) {
          const since = startingRef.current.get(old.id) ?? Date.now();
          startingRef.current.set(old.id, since);
          if (Date.now() - since < START_LIMIT_MS) continue;
        }
        startingRef.current.delete(old?.id ?? "");
        const tab: Tab = { id: crypto.randomUUID(), title: name, type: "terminal", shareKey: tabKey };
        // 後端說舊的那個 shell 已經結束了，原地換掉。
        setTabs((prev) => (old ? prev.map((p) => (p.id === old.id ? tab : p)) : [...prev, tab]));
        // 不搶走使用者正在看的畫面，除非看的就是被換掉的那個。
        if (old && activeIdRef.current === old.id) selectTab(tab.id);
      }
    };
    const run = () => { open().catch(() => {}); };
    const listening = onShareOpenTerminal(run);
    // 訂閱好之前就來的要求，這裡補領。
    void listening.then(run).catch(() => {});
    return unlistenOnCleanup(listening, "share://open-terminal");
  }, [setTabs, selectTab, tabsRef, activeIdRef]);

  const tRef = useRef(t);
  useEffect(() => { tRef.current = t; }, [t]);
  useEffect(
    () =>
      unlistenOnCleanup(
        onKeyViewerJoined(({ name, displayName }) => {
          ensureNotificationPermission()
            .then((ok) => {
              if (!ok) return;
              sendNotification({
                title: tRef.current.perm_share_joined_title.replace("{name}", () => name),
                body: tRef.current.perm_share_joined_body.replace("{who}", () => displayName),
              });
            })
            .catch(() => {});
        }),
        "share://key-viewer-joined",
      ),
    [],
  );
}
