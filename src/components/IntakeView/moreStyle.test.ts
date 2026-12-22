// 「載入更多」那一列曾經和收合說明（<details className="intake__more">）共用樣式名稱，
// 置中的 flex 套到收合區塊上，標題被推到中間、內文擠到右邊（v1.79.3）。
// Vitest 會把 .css 的 ?raw 匯入換成空字串，所以只好讀檔；tsconfig.app 的 types 沒有 node，故忽略型別。
// @ts-expect-error node 內建模組
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const css: string = readFileSync("src/components/IntakeView/index.css", "utf8");
const view: string = readFileSync("src/components/IntakeView/index.tsx", "utf8");

it("收合說明的樣式不會改成 flex", () => {
  const rules = [...css.matchAll(/^([^{}\n]*\.intake__more)\s*\{([^}]*)\}/gm)];
  expect(rules.length).toBeGreaterThan(0);
  for (const [, selector, body] of rules) expect(body, selector).not.toMatch(/display\s*:/);
});

it("「載入更多」那一列用自己的樣式名稱", () => {
  expect(view).toContain('className="intake__li intake__loadmore"');
  expect(css).toMatch(/^\.intake__loadmore\s*\{[^}]*justify-content: center/m);
});
