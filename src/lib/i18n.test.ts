import { describe, expect, it } from "vitest";
import { languageDirective, localeSources } from "./i18n";

describe("languageDirective", () => {
  it("returns English for en locale", () => {
    expect(languageDirective("en")).toBe("English");
  });

  it("returns Traditional Chinese for zh-TW locale", () => {
    expect(languageDirective("zh-TW")).toBe("Traditional Chinese (繁體中文)");
  });
});

describe("兩個語系的字典要對齊", () => {
  // 這條測試比對的是**原始**字典（localeSources），不是 translations。
  //
  // translations.en 是 `{...zhTW, ...enRaw}`，key 集合永遠等於 zhTW，所以拿它
  // 比對的話必然通過——i18n.remoteTerminal.test.ts 以前就是那樣寫的，那條測試
  // 從落地那天起就不可能失敗，而英文介面實際上已經累積了 93 個顯示中文的字串。
  //
  // 漏掉的後果是靜默的：不會報錯、不會空白，就是英文介面上出現繁體中文。
  it("英文字典不能缺 key，否則英文介面會靜默顯示中文", () => {
    const zh = Object.keys(localeSources["zh-TW"]);
    const en = new Set(Object.keys(localeSources.en));
    const missing = zh.filter((k) => !en.has(k));
    expect(missing, `英文缺少 ${missing.length} 個字串`).toEqual([]);
  });

  it("英文字典不能有 zh-TW 沒有的 key", () => {
    // 這個方向代表 zh-TW 那邊被刪掉或打錯字了——TranslationKey 是從 zhTW
    // 推導的，所以多出來的 en key 永遠不會被任何地方讀到。
    const en = Object.keys(localeSources.en);
    const zh = new Set(Object.keys(localeSources["zh-TW"]));
    expect(en.filter((k) => !zh.has(k))).toEqual([]);
  });
});

describe("MCP 工具權限字串", () => {
  // 與後端 mcp_server/modes.rs 的 HIGH_RISK + LOW_RISK 對齊；新增工具忘了補說明時這裡會紅。
  const TOOLS = [
    "computer_click", "computer_click_text", "computer_click_icon", "computer_type", "computer_key",
    "computer_batch", "computer_open_app", "computer_open_url", "execute_query", "spawn_tab",
    "send_input", "canvas_dispatch", "computer_list_apps", "computer_snapshot", "computer_find",
    "computer_read_screen", "computer_find_icons", "computer_screenshot", "computer_scroll",
    "list_connections", "list_schemas", "list_tables", "get_table_schema", "list_notebooks",
    "search_documents", "read_document", "get_tab_status", "wait_for_idle", "canvas_list_projects",
    "canvas_list_agents", "canvas_list_cards", "canvas_read_card",
  ];
  it("每個工具在 zh-TW 與 en 都有一行說明", () => {
    for (const tool of TOOLS) {
      for (const loc of ["zh-TW", "en"] as const) {
        const v = (localeSources[loc] as unknown as Record<string, string>)[`mcp_tool_desc_${tool}`];
        expect(v, `${loc} 缺 ${tool}`).toBeTruthy();
      }
    }
  });
});


describe("問題處理 MCP 伺服器字串", () => {
  const strings = (loc: "zh-TW" | "en") => Object.entries(localeSources[loc]).filter(([k]) => k.startsWith("intake_mcp_"));
  it("zh-TW 與 en 的 intake_mcp_ 鍵一模一樣、且英文不是中文", () => {
    const zh = strings("zh-TW");
    const en = strings("en");
    expect(zh.length).toBeGreaterThan(30);
    expect(en.map(([k]) => k).sort()).toEqual(zh.map(([k]) => k).sort());
    for (const [k, v] of en) {
      const text = typeof v === "function" ? (v as (s: string) => string)("x") : String(v);
      expect(/[一-鿿]/.test(text), `${k} 的英文含中文`).toBe(false);
    }
  });
});
