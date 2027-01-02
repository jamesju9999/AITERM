import { useEffect, useRef } from "react";
import { sendNotification } from "@tauri-apps/plugin-notification";
import { useLocale } from "../../contexts/LocaleContext";
import { onAutoSetupState } from "../../ipc/autosetup";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import { ensureNotificationPermission } from "../../lib/notifyPermission";

/**
 * 自動設定輪到使用者、或做完時發系統通知；正在看 AITerm 視窗時不發。
 * 掛在 App 最外層：設定畫面關掉或切到別的分頁也收得到。
 */
export function useAutoSetupAlerts(): void {
  const { t } = useLocale();
  const tRef = useRef(t);
  useEffect(() => {
    tRef.current = t;
  });
  useEffect(() => {
    const last = new Map<string, string>();
    return unlistenOnCleanup(
      onAutoSetupState((v) => {
        const key = `${v.platform}:${v.target}`;
        const m = tRef.current;
        const platform = v.platform === "line" ? "LINE" : "Teams";
        let body = "";
        if (v.status === "paused" && v.pause && v.pause.kind !== "take_over") body = m.autosetup_notify_turn.replace("{message}", v.pause.message);
        else if (v.status === "done") body = (v.steps.some((s) => s.state !== "done") ? m.autosetup_notify_partly : m.autosetup_notify_done).replace("{platform}", platform);
        // 同一次暫停會收到好幾個狀態事件，只通知一次；離開暫停後再暫停要再通知。
        if (body === (last.get(key) ?? "")) return;
        last.set(key, body);
        if (!body || document.hasFocus()) return;
        void ensureNotificationPermission().then((granted) => {
          if (granted) sendNotification({ title: m.autosetup_notify_title, body });
        });
      }),
      "autosetup://state",
    );
  }, []);
}
