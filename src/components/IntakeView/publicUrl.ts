const URL_KEY = "aiterm.autosetup.publicUrl";

/** 上次填的公開網址：自動設定與手動步驟共用。 */
export function rememberedUrl(): string {
  try {
    return localStorage.getItem(URL_KEY) ?? "";
  } catch {
    return "";
  }
}

export function rememberUrl(url: string): void {
  try {
    localStorage.setItem(URL_KEY, url);
  } catch {
    /* 沒有儲存空間也能用 */
  }
}

export const isHttpsUrl = (url: string) => url.startsWith("https://") && url.length > "https://".length;
