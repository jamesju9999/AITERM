import type { IntakeLineChannel, IntakeLineStatus } from "../../ipc/intake";

const VALID = /^[a-z0-9][a-z0-9-]{0,31}$/;
const CHARS = "abcdefghijklmnopqrstuvwxyz0123456789";

function randomId(rand: () => number): string {
  let s = "ch-";
  for (let i = 0; i < 6; i++) s += CHARS[Math.min(CHARS.length - 1, Math.floor(rand() * CHARS.length))];
  return s;
}

/**
 * 依名稱產生頻道代號：小寫英數與連字號、最長 32 字。
 * 含非 ASCII 字母／數字（如中文）時轉不出可靠的代號，一律改用 ch-xxxxxx；
 * 與既有代號重複就附加 -2、-3…。
 */
export function suggestChannelId(name: string, existingIds: string[], rand: () => number = Math.random): string {
  const hasNonAscii = /(?!\p{ASCII})[\p{L}\p{N}]/u.test(name);
  let base = name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 32).replace(/-+$/, "");
  if (hasNonAscii || !base || base === "default" || !VALID.test(base)) base = randomId(rand);
  const taken = new Set(existingIds);
  if (!taken.has(base) && base !== "default") return base;
  for (let n = 2; ; n++) {
    const suffix = `-${n}`;
    const id = base.slice(0, 32 - suffix.length).replace(/-+$/, "") + suffix;
    if (!taken.has(id)) return id;
  }
}

/** 舊 server 沒有 line_channels：用頂層欄位（對應 default）補出一張 default 頻道卡。 */
export function channelsOf(s: IntakeLineStatus | null, defaultName: string): IntakeLineChannel[] {
  if (!s) return [];
  const list = s.line_channels ?? [];
  if (list.some((c) => c.id === "default")) return list;
  const def: IntakeLineChannel = {
    id: "default", name: defaultName, enabled: true, has_secret: s.has_secret, has_token: s.has_token,
    path: "/line/webhook", listening: s.listening, usage: s.usage, outbox: s.outbox ?? [], top_chats: s.top_chats ?? [], projects: [],
  };
  return [def, ...list];
}
