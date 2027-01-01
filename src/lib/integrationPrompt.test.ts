import { describe, expect, it } from "vitest";
import type { PlatformConfig } from "../ipc/integration";
import { integrationPrompt, promptBlocker } from "./integrationPrompt";

const cfg = (o: Partial<PlatformConfig> = {}): PlatformConfig => ({ notify: false, ask: false, converse: false, link: false, channels: [], targets: [], rate_per_min: 30, line_monthly_cap: 0, command: "", webhook_url: "", email_answers: false, reply_timeout_secs: 120, ...o });
const make = (config: PlatformConfig, o = {}) => integrationPrompt({ system: "發布平台", config, url: "https://localhost:8322", projects: [], groups: [], wish: "", english: false, ...o });

describe("整合提示詞", () => {
  it("設定不完整時說明缺什麼", () => {
    expect(promptBlocker(cfg())).toBe("none");
    expect(promptBlocker(cfg({ testing: true, projects: [] }))).toBe("projects");
    expect(promptBlocker(cfg({ notify: true }))).toBe("channels");
    expect(promptBlocker(cfg({ notify: true, channels: ["teams"] }))).toBe("targets");
    expect(promptBlocker(cfg({ converse: true, channels: ["teams"] }))).toBeNull();
    expect(promptBlocker(cfg({ testing: true, projects: ["p1"] }))).toBeNull();
  });

  it("只放有開的功能；金鑰只寫環境變數名稱", () => {
    const msg = make(cfg({ notify: true, channels: ["teams"], targets: ["person:*"] }), { certPath: "/x/cert.pem" });
    expect(msg).toContain("integrations/messages");
    expect(msg).toContain("/x/cert.pem");
    expect(msg).toContain("AITERM_KEY");
    expect(msg).not.toContain("# 測試中心：讓外部流程");
    expect(msg).not.toContain("**提問與核准**\n");
    expect(msg).not.toContain("AITERM_WEBHOOK_SECRET");
    const test = make(cfg({ testing: true, projects: ["p1"] }));
    expect(test).toContain("required-tests");
    expect(test).not.toContain("# 訊息平台：");
    expect(make(cfg({ ask: true, channels: ["teams"], targets: ["ops"], webhook_url: "https://x/e" }))).toContain("AITERM_WEBHOOK_SECRET");
  });
});
