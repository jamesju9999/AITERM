import { useSyncExternalStore } from "react";

import { useLocale } from "../../contexts/LocaleContext";

const KEY = "aiterm_tc_help";
const watchers = new Set<() => void>();
const isOn = () => localStorage.getItem(KEY) !== "off";
const watch = (f: () => void) => {
  watchers.add(f);
  return () => void watchers.delete(f);
};

/** 列出按鈕各是做什麼的。第一次使用是展開的；收起來以後每一處都收起來。 */
export function Help({ items }: { items: (readonly [string, string] | false | undefined)[] }) {
  const { t } = useLocale();
  const on = useSyncExternalStore(watch, isOn);
  const list = items.filter((x) => !!x);
  if (!list.length) return null;
  return (
    <details className="tc-help" open={on}>
      <summary onClick={(e) => { e.preventDefault(); localStorage.setItem(KEY, on ? "off" : "on"); watchers.forEach((f) => f()); }}>{t.tc_help}</summary>
      <div>{list.map(([name, what]) => <p key={name}><b>{name}</b>{what}</p>)}</div>
    </details>
  );
}
