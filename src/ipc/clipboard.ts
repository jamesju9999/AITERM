import { invoke } from "@tauri-apps/api/core";

/** 寫入這台電腦的剪貼簿。跟 `navigator.clipboard` 不同，不需要在點擊的當下呼叫。 */
export function clipboardWriteText(text: string): Promise<void> {
  return invoke("clipboard_write_text", { text });
}
