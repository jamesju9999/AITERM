import type { Tester, TestOverview, TestTeam } from "../../ipc/testing";

/** 測過一次就不再顯示：有人登入過，也有專案開過一輪。之後網頁停用等狀況由各自的說明處理。 */
export const isSetUp = (v: TestOverview) => v.projects.some((p) => p.latest) && !!v.testers?.some((x) => x.login_at);

/** 測試組還缺什麼才能開始測。停用的人不算負責人，否則沒有人能建立測試。 */
export const teamLacks = (g: TestTeam, testers: Tester[]): "both" | "lead" | "project" | null => {
  const lead = g.members.some((m) => m.role === "lead" && testers.some((x) => x.id === m.id && !x.disabled_at));
  const project = g.projects.length > 0;
  return lead ? (project ? null : "project") : project ? "lead" : "both";
};
