/**
 * 遠端重新同步時，重播之前先把終端機整個還原。
 *
 * 不用 `term.clear()`：它會留下游標所在的那一行，重播就接在後面變成重複的字；
 * 而且它立刻生效，還排隊中的舊輸出會在清空之後才畫出來。寫進同一個佇列才能
 * 保證順序。先離開全螢幕畫面，切換事件才會送出。
 */
const RESTORE = new TextEncoder().encode("\x1b[?1049l\x1bc");

export function resetForReplay(
  term: { write(data: Uint8Array, done?: () => void): void },
  done: () => void,
): void {
  term.write(RESTORE, done);
}
