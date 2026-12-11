import { describe, expect, it } from "vitest";
import { isInteractiveTuiCommand } from "./tuiCommands";

describe("isInteractiveTuiCommand", () => {
  it.each([
    "claude",
    "CLAUDE.exe",
    "C:\\Users\\x\\claude.cmd",
    "/usr/local/bin/claude",
    "FOO=1 claude",
    "  codex  ",
    "gemini",
    "opencode",
    "copilot",
    "qwen",
    "claude --resume",
  ])("命中：%s", (cmd) => {
    expect(isInteractiveTuiCommand(cmd)).toBe(true);
  });

  it.each([
    "claude -p \"hi\"",
    "claude --print x",
    "claude --version",
    "claude -v",
    "claude --help",
    "claude -h",
    "codex exec x",
    "claude | tee f",
    "claude && echo a",
    "claude || echo a",
    "claude; ls",
    "claude > out.txt",
    "claude < in.txt",
    "echo claude",
    "ls",
    "claudette",
    "",
    "   ",
    "FOO=1",
  ])("不命中：%s", (cmd) => {
    expect(isInteractiveTuiCommand(cmd)).toBe(false);
  });
});
