import { describe, expect, it } from "vitest";
import { suggestChannelId } from "./lineChannelId";

const VALID = /^[a-z0-9][a-z0-9-]{0,31}$/;
// 固定亂數來源：每次回傳 0 -> 字元 'a'
const rnd = () => 0;

describe("suggestChannelId", () => {
  it.each([
    ["Shop A", [], "shop-a"],
    ["  Shop___A!! ", [], "shop-a"],
    ["shop-a", ["shop-a"], "shop-a-2"],
    ["Shop A", ["shop-a", "shop-a-2"], "shop-a-3"],
  ] as [string, string[], string][])("%j with %j -> %s", (name, existing, want) => {
    expect(suggestChannelId(name, existing, rnd)).toBe(want);
  });

  it.each(["客戶 A", "", "default", "！！！", "Default"])("falls back to ch-xxxxxx for %j", (name) => {
    const id = suggestChannelId(name, [], rnd);
    expect(id).toBe("ch-aaaaaa");
  });

  it("random fallback is ch- plus 6 chars of [a-z0-9]", () => {
    const id = suggestChannelId("客戶", []);
    expect(id).toMatch(/^ch-[a-z0-9]{6}$/);
  });

  it("truncates long names to a valid id of at most 32 chars", () => {
    const id = suggestChannelId("a".repeat(80), [], rnd);
    expect(id.length).toBeLessThanOrEqual(32);
    expect(id).toMatch(VALID);
  });

  it("keeps the length within 32 when adding a numeric suffix", () => {
    const base = "a".repeat(32);
    const id = suggestChannelId(base, [base], rnd);
    expect(id.length).toBeLessThanOrEqual(32);
    expect(id).toMatch(VALID);
    expect(id).not.toBe(base);
    expect(id.endsWith("-2")).toBe(true);
  });
});
