import type { TestOverview } from "../../ipc/testing";

/** 測過一次就不再顯示：有人登入過，也有專案開過一輪。之後網頁停用等狀況由各自的說明處理。 */
export const isSetUp = (v: TestOverview) => v.projects.some((p) => p.latest) && !!v.testers?.some((x) => x.login_at);
