import { describe, expect, it } from "vitest";

import type { Defect, TestProject } from "../../ipc/testing";
import { nextVersion, suggestVersion } from "./version";

const d = (id: string, version = "", status = "open") => ({ id, status, fix: version ? { result: "fixed", version } : null }) as Defect;
const r = (version: string, created_at: number, status = "failed") => ({ version, created_at, status });
const ext = (edition: string, last_version: string, last_tested: string) => ({ edition, last_version, last_tested });
const project = (o: object) => ({ rounds: [], defects: [], ...o }) as unknown as TestProject;

describe("修正版本的建議", () => {
  it.each([
    ["r41", "r42"], ["UAT r36", "UAT r37"], ["1.2.9", "1.2.10"], ["v009", "v010"], ["練習-1", "練習-2"],
    ["a1b2c34", null], ["r36-9f8e7d61", null], ["1234567", null], ["2027.01.05", null], ["v20270105", null], ["UAT r36（測試用）", null], ["", null],
  ])("%s 的下一版是 %s", (v, want) => expect(nextVersion(v)).toBe(want));

  it("依最近測試的版本推算，不看取消的輪次", () => {
    expect(suggestVersion(project({ rounds: [r("r43", 3, "cancelled"), r("r41", 1), r("r42", 2)] }), d("a"), "")).toEqual({ version: "r43", from: "next", tested: "r42" });
  });

  it("沿用等待重測的版本；已經測過的版本不沿用", () => {
    const rounds = [r("r42", 2)];
    expect(suggestVersion(project({ rounds, defects: [d("b", "r45", "retest")] }), d("a"), "")?.version).toBe("r45");
    expect(suggestVersion(project({ rounds, defects: [d("b", "r42", "retest"), d("c", "r50", "closed")] }), d("a"), "r42")).toMatchObject({ version: "r43", from: "next" });
  });

  it("等待重測的版本不只一個時，先用剛填的，再用最新的；commit 分不出新舊就不猜", () => {
    const two = project({ rounds: [r("r8", 1)], defects: [d("b", "r10", "retest"), d("c", "r9", "retest")] });
    expect(suggestVersion(two, d("a"), "r9")?.version).toBe("r9");
    expect(suggestVersion(two, d("a"), "")?.version).toBe("r10");
    const hash = project({ rounds: [r("a1b2c34", 1)], defects: [d("b", "b1b2c34", "retest"), d("c", "c1b2c34", "retest")] });
    expect(suggestVersion(hash, d("a"), "")).toEqual({ version: "", from: "none", tested: "a1b2c34" });
  });

  it("匯入的問題看同一個來源最近的清單，不混用別的來源", () => {
    const p = project({ imported: { a: ext("UAT", "r11", "2026-12-24 09:40:03"), b: ext("UAT", "UAT r36", "2027-01-05 10:00:00"), c: ext("QA", "QA r90", "2027-02-01 10:00:00") } });
    expect(suggestVersion(p, d("a"), "")).toEqual({ version: "UAT r37", from: "next", tested: "UAT r36" });
    expect(suggestVersion(p, d("z"), "")).toBeNull();
  });
});
