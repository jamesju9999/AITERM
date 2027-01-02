import { useSyncExternalStore } from "react";

const KEY = "aiterm_tc_help";
const watchers = new Set<() => void>();
const isOn = () => localStorage.getItem(KEY) === "on";
const watch = (f: () => void) => {
  watchers.add(f);
  return () => void watchers.delete(f);
};
const toggle = () => {
  localStorage.setItem(KEY, isOn() ? "off" : "on");
  watchers.forEach((f) => f());
};

/** 說明平常收著（要做什麼看「下一步」）；打開以後每一頁都打開，記在這台裝置。 */
export const useHelp = (): [boolean, () => void] => [useSyncExternalStore(watch, isOn), toggle];
