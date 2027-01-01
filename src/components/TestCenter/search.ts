type Text = string | null | undefined;
/** 名稱、編號這類（`main`）要每個詞都有；內文（`more`）要整句符合，不然搜「案例 3」會因為步驟裡有「3.」而全部都中。沒有輸入就都符合。 */
export const matches = (query: string, main: Text[], more: Text[] = []): boolean => {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const has = (list: Text[], w: string) => list.filter(Boolean).join("\n").toLowerCase().includes(w);
  return words.every((w) => has(main, w)) || has(more, words.join(" "));
};
