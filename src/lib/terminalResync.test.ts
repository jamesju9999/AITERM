import { expect, it } from "vitest";
import { Terminal } from "@xterm/xterm";
import { resetForReplay } from "./terminalResync";

const bytes = (s: string) => new TextEncoder().encode(s);
const screen = (t: Terminal) =>
  Array.from({ length: t.buffer.active.length }, (_, i) => t.buffer.active.getLine(i)!.translateToString(true)).filter(Boolean);
const flushed = (t: Terminal) => new Promise<void>((r) => t.write("", r));

it("shows the replay once, even with older output still queued", async () => {
  const term = new Terminal({ cols: 40, rows: 6, allowProposedApi: true });
  term.write(bytes("line\r\n$ hello"));
  let done = 0;
  resetForReplay(term, () => done++);
  term.write(bytes("line\r\n$ hello"));
  await flushed(term);
  expect(done).toBe(1);
  expect(screen(term)).toEqual(["line", "$ hello"]);
});

it("recovers from output cut in the middle of a sequence or a character", async () => {
  for (const cut of [bytes("\x1b]0;tit"), bytes("\x1b[3"), bytes("你").slice(0, 2)]) {
    const term = new Terminal({ cols: 40, rows: 6, allowProposedApi: true });
    term.write(cut);
    resetForReplay(term, () => {});
    term.write(bytes("$ ok"));
    await flushed(term);
    expect(screen(term)).toEqual(["$ ok"]);
  }
});

it("reports leaving the full-screen buffer", async () => {
  const term = new Terminal({ cols: 40, rows: 6, allowProposedApi: true });
  await new Promise<void>((r) => term.write("\x1b[?1049h", r));
  const seen: string[] = [];
  term.buffer.onBufferChange((b) => seen.push(b.type));
  resetForReplay(term, () => {});
  await flushed(term);
  expect(seen.at(-1)).toBe("normal");
  expect(term.buffer.active.type).toBe("normal");
});
