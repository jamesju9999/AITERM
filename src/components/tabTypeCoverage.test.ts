import { describe, expect, it } from "vitest";
// 刻意不用 `node:fs`：`tsconfig.app.json` 的 `types` 只有 `["vite/client"]`
// 且 `include` 整個 `src`（測試檔也在型別檢查範圍內），import node:fs 會讓
// `npx tsc -b` 失敗。改用 Vite 原生的 `?raw` 匯入，型別由 vite/client 提供。
// 同一個坑 `src/lib/chatgptWebInject.test.ts` 與
// `src/components/quotaBadgeCoverage.test.ts` 都踩過、也都繞過。
import tabBarSrc from "./TabBar/index.tsx?raw";
import terminalAppSrc from "./TerminalApp.tsx?raw";

/**
 * 新增分頁型別時，九個檔案會對 `TabType` 做分支。漏處理某一處**不會編譯
 * 失敗**（TypeScript 的 union 在 `if` 鏈裡不強制窮舉），只會變成執行期的
 * 怪現象：標題空白、圖示不見、關閉時沒有確認。
 *
 * 這個 repo 記過一次同類的坑：側邊欄的「Agent: xxx」分頁實際型別是
 * `terminal` 而非 `code-assistant`，型別判斷搞錯害整套分頁邏輯做錯。
 *
 * 所以這個測試直接掃原始碼，確認新型別在每個該出現的地方都出現了。
 * 掃字串比逐一寫 render 測試脆，但它抓的是「有沒有漏掉某個檔案」，
 * 那正是逐一寫測試最容易漏的東西。
 */
describe("remote-terminal tab type coverage", () => {
  it("is a member of the TabType union", () => {
    expect(tabBarSrc).toMatch(/export type TabType =[^;]*"remote-terminal"/s);
  });

  it("has an icon in the tab bar", () => {
    // 沒有圖示的分頁在側邊欄會是一個空格，看起來像壞掉。
    const iconFn = tabBarSrc.slice(tabBarSrc.indexOf("function getTabIcon"));
    expect(iconFn).toContain("remote-terminal");
  });

  it("gets a title when the connection succeeds", () => {
    // **這個型別刻意不走 `handlePickerSelect` 的 title 鏈。** 遠端分頁在使用者
    // 選單點選的當下還不能建立——那時還不知道要連誰，也沒有 connId 可以掛
    // 事件。所以選單那條路只是把 ConnectDialog 打開，分頁是連線成功後在
    // `onConnected` 裡建的，標題帶著對方的位址（`遠端終端機：192.168.1.33:47823`）。
    //
    // 這個測試原本抄了其他型別的形狀（掃 title 鏈），那個假設從一開始就不
    // 適用於這個型別。改成守真正的接線點：onConnected 有把 title 填進去。
    const onConnected = terminalAppSrc.slice(terminalAppSrc.indexOf("onConnected"));
    expect(onConnected).toMatch(/title:\s*`\$\{t\.remote_terminal_tab\}/);
  });

  it("has a render branch", () => {
    expect(terminalAppSrc).toContain('tab.type === "remote-terminal"');
  });

  it("renders RemoteTerminalView", () => {
    expect(terminalAppSrc).toContain("RemoteTerminalView");
  });
});

describe("agent-canvas tab type coverage", () => {
  it("is a member of the TabType union", () => {
    expect(tabBarSrc).toMatch(/export type TabType =[^;]*"agent-canvas"/s);
  });

  it("has an icon in the tab bar", () => {
    const iconFn = tabBarSrc.slice(tabBarSrc.indexOf("function getTabIcon"));
    expect(iconFn).toContain('case "agent-canvas"');
  });

  it("gets a title from the picker", () => {
    expect(terminalAppSrc).toContain('if (type === "agent-canvas") title = t.agent_canvas_tab;');
  });

  it("renders AgentCanvasView", () => {
    expect(terminalAppSrc).toMatch(/tab\.type === "agent-canvas" \? \(\s*<AgentCanvasView/);
  });
});

describe("architecture tab type coverage", () => {
  it("is a member of the TabType union", () => {
    expect(tabBarSrc).toMatch(/export type TabType =[^;]*"architecture"/s);
  });

  it("has an icon in the tab bar", () => {
    const iconFn = tabBarSrc.slice(tabBarSrc.indexOf("function getTabIcon"));
    expect(iconFn).toContain('case "architecture"');
  });

  it("gets a title and a render branch", () => {
    expect(terminalAppSrc).toContain("t.arch_tab");
    expect(terminalAppSrc).toContain('tab.type === "architecture"');
    expect(terminalAppSrc).toContain("ArchitectureView");
  });
});

describe("intake tab type coverage", () => {
  it("is a member of the TabType union", () => {
    expect(tabBarSrc).toMatch(/export type TabType =[^;]*"intake"/s);
  });

  it("has an icon in the tab bar", () => {
    const iconFn = tabBarSrc.slice(tabBarSrc.indexOf("function getTabIcon"));
    expect(iconFn).toContain('case "intake"');
  });

  it("gets a title and a render branch", () => {
    expect(terminalAppSrc).toContain('type === "intake") title = t.intake_tab');
    expect(terminalAppSrc).toContain('tab.type === "intake"');
    expect(terminalAppSrc).toContain("<IntakeView");
  });
});

describe("test-center tab type coverage", () => {
  it("is a member of the TabType union, has an icon, a title and a render branch", () => {
    expect(tabBarSrc).toMatch(/export type TabType =[^;]*"test-center"/s);
    expect(tabBarSrc.slice(tabBarSrc.indexOf("function getTabIcon"))).toContain('case "test-center"');
    expect(terminalAppSrc).toContain('type === "test-center") title = t.test_center_tab');
    expect(terminalAppSrc).toContain("<TestCenterView");
  });
});

describe("review tab type coverage", () => {
  it("is a member of the TabType union, has an icon, a title and a render branch", () => {
    expect(tabBarSrc).toMatch(/export type TabType =[^;]*"review"/s);
    expect(tabBarSrc.slice(tabBarSrc.indexOf("function getTabIcon"))).toContain('case "review"');
    expect(terminalAppSrc).toContain('type === "review") title = t.review_tab');
    expect(terminalAppSrc).toContain("<ReviewView");
  });
});
