import { expect, it } from "vitest";
import { isTerminalReply } from "./terminalReply";

it("tells automatic replies from keys", () => {
  for (const r of ["\x1b[?1;2c", "\x1b[>0;276;0c", "\x1b[0n", "\x1b[12;40R", "\x1b[?12;2$y", "\x1b[8;24;80t", "\x1b]11;rgb:1/1/1\x1b\\", "\x1bP1$r0m\x1b\\"]) {
    expect(isTerminalReply(r), JSON.stringify(r)).toBe(true);
  }
  for (const k of ["", "a", "\r", "\x1b", "\x1b[A", "\x1b[1;2R", "\x1b[1;5C", "\x1b[3~", "\x1b[200~x\x1b[201~", "\x1b[<0;1;1M", "\x1b[?1;2cx"]) {
    expect(isTerminalReply(k), JSON.stringify(k)).toBe(false);
  }
});
