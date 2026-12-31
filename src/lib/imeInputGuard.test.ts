import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { Terminal } from "@xterm/xterm";
import { guardImeInput, textareaDelta } from "./imeInputGuard";

// 用真的 xterm：這裡修的是它的內部行為，假的終端機測不出升級後失效。
const settle = () => new Promise((r) => setTimeout(r, 20));
const terminals: Terminal[] = [];

beforeAll(() => {
  window.matchMedia ??= vi.fn().mockReturnValue({
    matches: false, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {},
  }) as never;
});
afterEach(() => { for (const t of terminals.splice(0)) t.dispose(); });

function open() {
  const host = document.createElement("div");
  document.body.append(host);
  const term = new Terminal({ cols: 40, rows: 6 });
  terminals.push(term);
  term.open(host);
  guardImeInput(term);
  const sent: string[] = [];
  term.onData((d) => sent.push(d));
  const ta = term.textarea!;
  const key = (keyCode: number, k = "Process") =>
    ta.dispatchEvent(new KeyboardEvent("keydown", { keyCode, key: k, bubbles: true, cancelable: true } as KeyboardEventInit));
  const comp = (type: string, data = "") => ta.dispatchEvent(new CompositionEvent(type, { data, bubbles: true }));
  const compose = async (text: string) => {
    key(229);
    comp("compositionstart");
    comp("compositionupdate", text);
    ta.value += text;
    await settle();
  };
  return { sent, ta, key, comp, compose };
}

describe("guardImeInput", () => {
  it("sends an ordinary composition once, and the next one on its own", async () => {
    const { sent, comp, compose } = open();
    await compose("你好");
    comp("compositionend", "你好");
    await settle();
    await compose("嗎");
    comp("compositionend", "嗎");
    await settle();
    expect(sent).toEqual(["你好", "嗎"]);
  });

  it.each([["CapsLock", 20], ["Meta", 91], ["Meta", 93]])("does not send the text twice when %s (%i) is pressed while composing", async (name, code) => {
    const { sent, key, comp, compose } = open();
    await compose("你好");
    key(code, name);
    expect(sent).toEqual([]);
    comp("compositionend", "你好");
    await settle();
    expect(sent).toEqual(["你好"]);
  });

  it("does not repeat text that another key already flushed", async () => {
    const { sent, key, comp, compose } = open();
    await compose("你好");
    key(39, "ArrowRight");
    comp("compositionend", "你好");
    await settle();
    expect(sent).toEqual(["你好", "\x1b[C"]);
  });

  it("sends each punctuation mark once when keys pile up behind a busy page", async () => {
    const { sent, ta, key } = open();
    for (const mark of ["，", "。", "！"]) {
      key(229);
      ta.value += mark;
    }
    await settle();
    expect(sent.join("")).toBe("，。！");
  });

  it("still sends punctuation typed at a normal pace, and one backspace", async () => {
    const { sent, ta, key } = open();
    key(229); ta.value += "，"; await settle();
    key(229); ta.value += "。"; await settle();
    key(229); ta.value = "，"; await settle();
    expect(sent).toEqual(["，", "。", "\x7f"]);
  });

  it("leaves a terminal without the expected internals alone", () => {
    expect(() => guardImeInput({})).not.toThrow();
  });
});

describe("textareaDelta", () => {
  it.each([
    ["ab", "ab", ""],
    ["ab", "abc", "c"],
    ["ab", "a", "\x7f"],
    ["hello.", "hello。", "\x7f。"], // 以前會把整行重送
    ["a ", "a. ", "\x7f. "],
    ["a😀", "a😁", "\x7f😁"],
  ])("%j → %j sends %j", (before, after, keys) => expect(textareaDelta(before, after)).toBe(keys));
});
