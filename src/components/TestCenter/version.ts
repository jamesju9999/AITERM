import type { Defect, TestProject } from "../../ipc/testing";

/** 帶入的修正版本。`version` 是空字串＝推不出來，只提供最近測試的版本參考。 */
export interface VersionHint { version: string; from: "batch" | "next" | "none"; tested: string }

/** 下一版。結尾不是流水號（commit、日期、沒有數字）就不猜。 */
export function nextVersion(v: string): string | null {
  const word = /[0-9a-z]+$/i.exec(v)?.[0] ?? "";
  if (/^[0-9a-f]{7,}$/i.test(word) || /20\d\d[-./]?\d\d[-./]?\d\d/.test(v)) return null;
  const n = /\d{1,6}$/.exec(v)?.[0];
  return n ? v.slice(0, -n.length) + String(Number(n) + 1).padStart(n.length, "0") : null;
}

/** `last`＝這次打開專案後最近一次回報的版本。 */
export function suggestVersion(p: TestProject, d: Defect, last: string): VersionHint | null {
  const edition = p.imported?.[d.id]?.edition;
  const tested = [
    ...p.rounds.filter((r) => r.status !== "cancelled").map((r) => ({ v: r.version.trim(), at: r.created_at * 1000 })),
    // 不同來源的清單是不同的測試網站，版本不能混用。
    ...Object.values(p.imported ?? {}).filter((i) => i.edition === edition).map((i) => ({ v: i.last_version.trim(), at: Date.parse(i.last_tested.replace(" ", "T")) || 0 })),
  ].filter((x) => x.v);
  const latest = tested.reduce((a, b) => (b.at > a.at ? b : a), { v: "", at: -1 }).v;
  // 已經測過的版本不會包含現在才修好的問題。
  const fresh = (v: string) => v !== "" && !tested.some((x) => x.v === v);
  const waiting = [...new Set(p.defects.filter((x) => x.id !== d.id && x.status === "retest" && x.fix?.result === "fixed").map((x) => x.fix!.version.trim()).filter(fresh))];
  const batch = fresh(last) ? last : waiting.length === 1 ? waiting[0] : waiting.filter(nextVersion).sort((a, b) => a.localeCompare(b, "en", { numeric: true })).at(-1);
  if (batch) return { version: batch, from: "batch", tested: latest };
  const next = nextVersion(latest);
  if (next) return { version: next, from: "next", tested: latest };
  return latest ? { version: "", from: "none", tested: latest } : null;
}
