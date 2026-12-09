import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface McpToolServerStatus {
  running: boolean;
  port: number | null;
  /** 已產生的 token，供「複製手動命令」使用。未啟動時為 null。 */
  token: string | null;
  /** 啟動失敗的原因（例如埠被占用）。這是使用者要處理的狀態，不是例外。 */
  error: string | null;
}

export function mcpToolServerStatus(): Promise<McpToolServerStatus> {
  return invoke<McpToolServerStatus>("mcp_tool_server_status");
}

/** 依目前 config 啟動或停止 server。設定存檔後呼叫。 */
export function mcpToolServerApply(): Promise<McpToolServerStatus> {
  return invoke<McpToolServerStatus>("mcp_tool_server_apply");
}

/** 每個 MCP 工具的執行模式。低風險工具只有 standard／disabled。 */
export type ToolMode = "standard" | "always_confirm" | "auto" | "disabled";

export type ToolCategory = "computer" | "database" | "knowledge" | "coordination" | "canvas";

export interface ToolCatalogEntry {
  name: string;
  category: ToolCategory;
  danger: "low" | "high";
  allowed_modes: ToolMode[];
}

/** 工具目錄由後端提供（modes.rs），前端不寫死清單。 */
export function mcpToolCatalog(): Promise<ToolCatalogEntry[]> {
  return invoke<ToolCatalogEntry[]>("mcp_tool_catalog");
}

export interface McpToolServerConfig {
  enabled: boolean;
  port: number;
  coordination_enabled: boolean;
  /** 舊版 config 沒有這個欄位時後端補預設值 false。 */
  computer_enabled?: boolean;
  /** 讓 Ask AI 把工作派給 Agent 協作的角色（每次派工仍要你確認）。舊版 config 沒有時後端補 false。 */
  agent_canvas_enabled?: boolean;
  /** 沒有單獨設定的高風險工具用這個模式（不可為 disabled）。舊版 config 沒有時後端補 standard。 */
  default_mode?: ToolMode;
  /** 工具名 → 模式。沒列的用 default_mode（高風險）或 standard（低風險）。 */
  tool_modes?: Record<string, ToolMode>;
}

/** 存下設定並立刻套用（啟動或停止 server）。 */
export function mcpToolServerSetConfig(value: McpToolServerConfig): Promise<McpToolServerStatus> {
  return invoke<McpToolServerStatus>("mcp_tool_server_set_config", { value });
}

export interface CoordinationTabSpawnedPayload {
  session_id: string;
  command: string | null;
}

/** Fired when an MCP coordination tool call spawns a new terminal tab. */
export function onCoordinationTabSpawned(
  cb: (payload: CoordinationTabSpawnedPayload) => void,
): Promise<UnlistenFn> {
  return listen<CoordinationTabSpawnedPayload>("mcp-coordination-tab-spawned", (e) => cb(e.payload));
}
