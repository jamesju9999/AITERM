import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { McpToolServerPage } from "./McpToolServerPage";

vi.mock("../../ipc/mcpToolServer", () => ({
  mcpToolServerStatus: vi.fn(),
  mcpToolServerSetConfig: vi.fn(),
  mcpToolCatalog: vi.fn(),
}));
vi.mock("../../ipc/config", () => ({ getConfig: vi.fn() }));

import { mcpToolServerStatus, mcpToolServerSetConfig, mcpToolCatalog } from "../../ipc/mcpToolServer";
import type { McpToolServerStatus, ToolCatalogEntry, ToolMode } from "../../ipc/mcpToolServer";
import { getConfig } from "../../ipc/config";
import type { AppConfig } from "../../ipc/config";

const BASE_CONFIG: AppConfig = {
  default_provider: null,
  providers: [],
  execution_mode: "graded",
  submit_shortcut: "enter",
  doc_convert_engine: "auto",
  onboarding_done: true,
  max_agent_steps: 5,
  default_tab: "terminal",
  enterprise_server_url: null,
  enterprise_device_id: null,
  enterprise_policy: null,
  claude_bridge: { enabled: false, port: 8317, default_on_new_tab: false, opus: null, sonnet: null, haiku: null },
  mcp_tool_server: { enabled: false, port: 8318, coordination_enabled: false },
  openai_server: { enabled: false, port: 8319, allow_lan: false, aliases: [] },
};

const STOPPED_STATUS: McpToolServerStatus = { running: false, port: null, token: null, error: null };
const RUNNING_STATUS: McpToolServerStatus = { running: true, port: 8318, token: "abc123", error: null };

const HIGH: ToolMode[] = ["standard", "always_confirm", "auto", "disabled"];
const LOW: ToolMode[] = ["standard", "disabled"];
const CATALOG: ToolCatalogEntry[] = [
  { name: "computer_click", category: "computer", danger: "high", allowed_modes: HIGH },
  { name: "computer_snapshot", category: "computer", danger: "low", allowed_modes: LOW },
  { name: "execute_query", category: "database", danger: "high", allowed_modes: HIGH },
  { name: "list_tables", category: "database", danger: "low", allowed_modes: LOW },
  { name: "list_notebooks", category: "knowledge", danger: "low", allowed_modes: LOW },
  { name: "spawn_tab", category: "coordination", danger: "high", allowed_modes: HIGH },
  { name: "canvas_dispatch", category: "canvas", danger: "high", allowed_modes: HIGH },
];

beforeEach(() => {
  vi.mocked(mcpToolCatalog).mockResolvedValue(CATALOG);
  vi.mocked(getConfig).mockResolvedValue(BASE_CONFIG);
  vi.mocked(mcpToolServerStatus).mockResolvedValue(STOPPED_STATUS);
  vi.mocked(mcpToolServerSetConfig).mockResolvedValue(RUNNING_STATUS);
});

describe("McpToolServerPage", () => {
  it("loads the saved config and shows the stopped status", async () => {
    render(<McpToolServerPage />);
    await waitFor(() => expect(screen.getAllByRole("checkbox")[0]).not.toBeChecked());
  });

  it("the Agent canvas switch is off by default and is saved with the config when turned on", async () => {
    const user = userEvent.setup();
    render(<McpToolServerPage />);
    await waitFor(() => screen.getAllByRole("checkbox"));
    const canvas = screen.getByRole("checkbox", { name: /Ask AI/ });
    expect(canvas).not.toBeChecked();
    await user.click(canvas);
    await user.click(screen.getByRole("button", { name: /save|儲存/i }));
    await waitFor(() => expect(mcpToolServerSetConfig).toHaveBeenCalledWith(expect.objectContaining({ agent_canvas_enabled: true })));
  });

  it("enabling and saving calls mcpToolServerSetConfig with enabled: true", async () => {
    const user = userEvent.setup();
    render(<McpToolServerPage />);
    await waitFor(() => screen.getAllByRole("checkbox"));

    await user.click(screen.getAllByRole("checkbox")[0]);
    await user.click(screen.getByRole("button", { name: /save|儲存/i }));

    await waitFor(() => {
      expect(mcpToolServerSetConfig).toHaveBeenCalledWith(
        expect.objectContaining({ enabled: true, port: 8318 }),
      );
    });
  });

  it("enabling coordination tools calls mcpToolServerSetConfig with coordination_enabled: true", async () => {
    const user = userEvent.setup();
    render(<McpToolServerPage />);
    await waitFor(() => screen.getAllByRole("checkbox"));

    const checkboxes = screen.getAllByRole("checkbox");
    // Second checkbox is the coordination toggle (first is the server enable toggle).
    await user.click(checkboxes[1]);
    await user.click(screen.getByRole("button", { name: /save|儲存/i }));

    await waitFor(() => {
      expect(mcpToolServerSetConfig).toHaveBeenCalledWith(
        expect.objectContaining({ coordination_enabled: true }),
      );
    });
  });

  it("shows the running port and a copyable claude mcp add command once started", async () => {
    vi.mocked(mcpToolServerStatus).mockResolvedValue(RUNNING_STATUS);
    const { container } = render(<McpToolServerPage />);
    // Scoped to the specific command block rather than screen.getByText(/8318/):
    // the status line above it also renders the port ("· :8318"), so a
    // page-wide text query would match two elements and throw on ambiguity.
    await waitFor(() => {
      const command = container.querySelector(".mcp-tool-server-command");
      expect(command).not.toBeNull();
      expect(command!.textContent).toContain("8318");
      expect(command!.textContent).toContain("abc123");
    });
  });

  it("shows the error message instead of throwing when start fails", async () => {
    vi.mocked(mcpToolServerStatus).mockResolvedValue({
      running: false, port: null, token: null, error: "無法綁定 127.0.0.1:8318（埠已被占用）",
    });
    render(<McpToolServerPage />);
    await waitFor(() => {
      expect(screen.getByText(/埠已被占用|already in use|無法綁定/i)).toBeInTheDocument();
    });
  });

  describe("工具權限", () => {
    beforeEach(() => vi.mocked(mcpToolServerSetConfig).mockClear());
    const ALL_ON = {
      ...BASE_CONFIG.mcp_tool_server,
      enabled: true,
      coordination_enabled: true,
      computer_enabled: true,
      agent_canvas_enabled: true,
    };
    const withCfg = (extra: Record<string, unknown> = {}) =>
      vi.mocked(getConfig).mockResolvedValue({ ...BASE_CONFIG, mcp_tool_server: { ...ALL_ON, ...extra } } as AppConfig);
    const modeSelect = async (tool: string) => (await screen.findByLabelText(`${tool} 執行模式`)) as HTMLSelectElement;
    const optionValues = (sel: HTMLSelectElement) => Array.from(sel.options).map((o) => o.value);
    const savedCall = () => vi.mocked(mcpToolServerSetConfig).mock.calls.at(-1)?.[0];

    it("依類別分組，高風險工具 4 個選項、低風險 2 個，說明來自目錄名稱", async () => {
      withCfg();
      render(<McpToolServerPage />);
      expect(optionValues(await modeSelect("spawn_tab"))).toEqual(HIGH);
      expect(optionValues(await modeSelect("list_notebooks"))).toEqual(LOW);
      for (const g of ["電腦操作", "資料庫", "知識庫", "協作", "Canvas"]) {
        expect(screen.getByRole("heading", { name: g })).toBeInTheDocument();
      }
    });

    it("改一個工具的模式，存檔時寫進 tool_modes", async () => {
      withCfg();
      const user = userEvent.setup();
      render(<McpToolServerPage />);
      await user.selectOptions(await modeSelect("spawn_tab"), "always_confirm");
      expect(screen.getByText("已自訂")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /save|儲存/i }));
      await waitFor(() =>
        expect(savedCall()).toEqual(expect.objectContaining({ tool_modes: { spawn_tab: "always_confirm" } })),
      );
    });

    it("分類總開關沒開：整組灰掉並說明要先開啟", async () => {
      withCfg({ coordination_enabled: false });
      render(<McpToolServerPage />);
      expect(await modeSelect("spawn_tab")).toBeDisabled();
      expect(await modeSelect("computer_click")).not.toBeDisabled();
      expect(screen.getByText(/要先開啟「協作工具」/)).toBeInTheDocument();
    });

    it("高風險工具選自動：先跳確認框，取消就還原且不儲存", async () => {
      withCfg();
      const user = userEvent.setup();
      render(<McpToolServerPage />);
      const sel = await modeSelect("execute_query");
      await user.selectOptions(sel, "auto");
      const dlg = screen.getByRole("dialog");
      expect(dlg).toHaveTextContent(/不會再問你/);
      await user.click(screen.getByRole("button", { name: "取消" }));
      expect(screen.queryByRole("dialog")).toBeNull();
      expect((await modeSelect("execute_query")).value).toBe("standard");
      expect(mcpToolServerSetConfig).not.toHaveBeenCalled();
      await user.click(screen.getByRole("button", { name: /save|儲存/i }));
      await waitFor(() => expect(mcpToolServerSetConfig).toHaveBeenCalled());
      expect(savedCall()?.tool_modes ?? {}).toEqual({});
    });

    it("確認後才儲存，並在該列下方顯示紅色警告", async () => {
      withCfg();
      const user = userEvent.setup();
      render(<McpToolServerPage />);
      await user.selectOptions(await modeSelect("execute_query"), "auto");
      expect(mcpToolServerSetConfig).not.toHaveBeenCalled();
      await user.click(screen.getByRole("button", { name: "確認放寬" }));
      await waitFor(() =>
        expect(savedCall()).toEqual(expect.objectContaining({ tool_modes: { execute_query: "auto" } })),
      );
      expect(screen.getByRole("alert")).toHaveTextContent(/不會再問你/);
    });

    it("低風險工具沒有自動選項，選停用不需要確認", async () => {
      withCfg();
      const user = userEvent.setup();
      render(<McpToolServerPage />);
      await user.selectOptions(await modeSelect("list_tables"), "disabled");
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("全域預設選自動：同樣警告並確認；取消還原", async () => {
      withCfg();
      const user = userEvent.setup();
      render(<McpToolServerPage />);
      const def = (await screen.findByLabelText("未單獨設定的高風險工具")) as HTMLSelectElement;
      expect(optionValues(def)).toEqual(["standard", "always_confirm", "auto"]);
      await user.selectOptions(def, "auto");
      await user.click(screen.getByRole("button", { name: "取消" }));
      expect(def.value).toBe("standard");
      expect(mcpToolServerSetConfig).not.toHaveBeenCalled();
      await user.selectOptions(def, "auto");
      await user.click(screen.getByRole("button", { name: "確認放寬" }));
      await waitFor(() => expect(savedCall()).toEqual(expect.objectContaining({ default_mode: "auto" })));
      // 沒單獨設定的高風險工具繼承自動 → 也顯示警告
      expect((await modeSelect("spawn_tab")).value).toBe("auto");
    });

    it("恢復預設：移除該工具的個別設定", async () => {
      withCfg({ tool_modes: { spawn_tab: "disabled" } });
      const user = userEvent.setup();
      render(<McpToolServerPage />);
      expect((await modeSelect("spawn_tab")).value).toBe("disabled");
      await user.click(screen.getByRole("button", { name: "恢復預設 spawn_tab" }));
      expect((await modeSelect("spawn_tab")).value).toBe("standard");
      expect(screen.queryByText("已自訂")).toBeNull();
    });

    it("顯示底線規則說明", async () => {
      withCfg();
      render(<McpToolServerPage />);
      expect(await screen.findByText(/唯讀連線/)).toBeInTheDocument();
    });

    it("目錄取不到時頁面照常顯示，只是沒有工具權限區塊", async () => {
      vi.mocked(mcpToolCatalog).mockRejectedValue(new Error("x"));
      withCfg();
      render(<McpToolServerPage />);
      await waitFor(() => screen.getAllByRole("checkbox"));
      expect(screen.queryByLabelText("spawn_tab 執行模式")).toBeNull();
    });
  });
});
