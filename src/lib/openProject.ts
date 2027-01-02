import { useEffect, useRef } from "react";

/** 可以直接打開某個專案的畫面。 */
export type ProjectView = "board" | "agent-canvas" | "intake" | "test-center";
export const OPEN_PROJECT_EVENT = "aiterm:open-project";

/** 還沒被畫面取走的專案：目標分頁可能這時才要開，光發事件它聽不到。 */
const wanted = new Map<ProjectView, string>();

/** 從別的畫面（例如設定）打開某個專案。分頁由 TerminalApp 開，選哪個專案由該畫面自己取。 */
export function openProjectView(view: ProjectView, id: string, name: string) {
  if (view !== "agent-canvas") wanted.set(view, id);
  window.dispatchEvent(new CustomEvent(OPEN_PROJECT_EVENT, { detail: { view, id, name } }));
}

/** 畫面掛上時與之後每次有人要打開專案時，把要開的專案交給 `onProject`。 */
export function useWantedProject(view: ProjectView, onProject: (id: string) => void) {
  const latest = useRef(onProject);
  useEffect(() => {
    latest.current = onProject;
  });
  useEffect(() => {
    const take = () => {
      const id = wanted.get(view);
      if (id === undefined) return;
      wanted.delete(view);
      latest.current(id);
    };
    take();
    window.addEventListener(OPEN_PROJECT_EVENT, take);
    return () => window.removeEventListener(OPEN_PROJECT_EVENT, take);
  }, [view]);
}
