import { expect, it } from "vitest";
import { matches } from "./search";

it("名稱逐詞比對，內文要整句", () => {
  expect(matches("", ["報價"])).toBe(true);
  expect(matches("d-003 匯出", ["D-003", "報表匯出"])).toBe(true);
  expect(matches("案例 3", ["案例 12"], ["案例頁\n3. 按儲存"])).toBe(false);
  expect(matches("3. 按", ["案例 12"], ["3. 按儲存"])).toBe(true);
  expect(matches("沒有", ["報價", null])).toBe(false);
});
