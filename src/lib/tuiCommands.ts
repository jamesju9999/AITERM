/**
 * 已知會在主緩衝區跑全螢幕互動介面的 AI CLI。
 * vim／htop 等本來就切 alternate buffer，不用收。
 * 見 docs/superpowers/specs/2026-12-12-tui-command-raw-mode-design.md。
 */
const INTERACTIVE_TUI_COMMANDS = new Set(["claude", "codex", "gemini", "opencode", "copilot", "qwen"]);

const NON_INTERACTIVE_ARGS = new Set(["-p", "--print", "-v", "--version", "-h", "--help"]);

/** 複合或重導向：不猜，當成一般指令。 */
const COMPOUND_RE = /[|;<>]|&&/;

export function isInteractiveTuiCommand(command: string): boolean {
  const trimmed = command.trim();
  if (!trimmed || COMPOUND_RE.test(trimmed)) return false;

  const tokens = trimmed.split(/\s+/);
  // 略過前置的 VAR=value
  let i = 0;
  while (i < tokens.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[i])) i++;
  if (i >= tokens.length) return false;

  const name = tokens[i]
    .replace(/^.*[\\/]/, "")
    .replace(/\.(exe|cmd|bat|ps1)$/i, "")
    .toLowerCase();
  if (!INTERACTIVE_TUI_COMMANDS.has(name)) return false;

  const args = tokens.slice(i + 1);
  if (args.some((a) => NON_INTERACTIVE_ARGS.has(a))) return false;
  if (name === "codex" && args[0] === "exec") return false;
  return true;
}
