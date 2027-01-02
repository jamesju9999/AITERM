import { confirm, message } from "@tauri-apps/plugin-dialog";

import { removeProject, type ProjectInfo } from "../../ipc/projects";
import type { Translations } from "../../lib/i18n";

/** 從清單移除本機專案，並問要不要連資料夾一起刪。回傳有沒有真的去移除（失敗也算，清單要重讀）。 */
export async function removeLocalProject(p: ProjectInfo, t: Translations): Promise<boolean> {
  // 後端一定會拒絕移除還有工作在跑的專案，所以在問任何問題之前就擋下來。
  // 不擋的話使用者會被一路帶到「要連同磁碟上的資料夾一起刪除嗎？此動作
  // 無法復原」——整個流程最危險的一問，卻問在一個注定失敗的操作上。
  if (p.counts.running > 0) {
    await message(t.proj_remove_running_blocked, { title: p.name, kind: "warning" });
    return false;
  }
  // 必須用 @tauri-apps/plugin-dialog 的非同步 confirm，不可用
  // window.confirm——Tauri 的 webview 沒有真正實作它（見 TaskCard.tsx:33 的註解）。
  if (!(await confirm(t.proj_remove_confirm, { title: p.name }))) return false;
  const deleteFolder = await confirm(p.separate ? t.proj_remove_data_confirm : t.proj_remove_folder_confirm, { title: p.name });
  try {
    await removeProject(p.id, deleteFolder);
  } catch (e) {
    // counts 只是上一次 projects_list 的快照，可能在按下去之前就過期
    // （工作剛開始跑）。後端的拒絕要講出來，不能靜靜失敗——那會讓
    // 使用者以為自己按錯了。
    await message(`${t.proj_remove_failed}${String(e)}`, { title: p.name, kind: "error" });
    // 失敗也要重抓清單：畫面上的卡片可能是殘影（專案早已不在後端，例如上次移除到
    // 一半失敗），只顯示錯誤的話那張卡永遠移除不掉。
  }
  return true;
}
