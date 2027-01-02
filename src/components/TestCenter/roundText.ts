import type { TestRound } from "../../ipc/testing";
import type { Translations } from "../../lib/i18n";

/** 「5/5 通過」；測試中是「已測 2/5」。其他數字大於 0 才列。 */
export function countsText(t: Translations, r: Pick<TestRound, "status" | "counts">): string {
  const c = r.counts;
  const testing = r.status === "testing";
  return (testing ? t.tc_tested(c.total - c.pending, c.total) : t.tc_passed(c.pass, c.total)) + t.tc_count_rest({ ...c, pending: testing ? 0 : c.pending });
}

/** 只有通過才打勾。 */
export const MARK: Record<string, [string, string]> = { passed: ["✓", "tc-ok"], failed: ["✕", "tc-bad"], known_issues: ["!", "tc-warn"], released: ["!", "tc-warn"], testing: ["●", "tc-work"], preparing: ["–", ""], cancelled: ["–", ""] };
