import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve([])) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), confirm: vi.fn() }));

import { LocaleProvider } from "../../contexts/LocaleContext";
import type { AgentRow } from "../../ipc/agents";
import { AgentConfigDialog } from "./AgentConfigDialog";

afterEach(cleanup);

const mount = (projectId: string, agent: AgentRow | null, onSubmit = vi.fn(() => Promise.resolve())) => {
  render(
    <LocaleProvider>
      <AgentConfigDialog projectId={projectId} kind="verifier" agent={agent} defaultName="驗收者" teamRepo="" onCancel={vi.fn()} onSubmit={onSubmit} />
    </LocaleProvider>,
  );
  return onSubmit;
};
const row = { id: "a", kind: "verifier", name: "驗收者", role: "", prompt_prefix: "", project_dir: "", branch: null, produces_spec: false, model: "sonnet", cli: "claude" } as unknown as AgentRow;

describe("共用專案的 Agent 設定", () => {
  it("新增角色不用選這台電腦的資料夾", async () => {
    const onSubmit = mount("remote:p", null);
    expect(screen.getByText(/server 上的工作資料夾/)).toBeInTheDocument();
    expect(screen.queryByText("瀏覽…")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "放上桌布" }));
    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
  });

  it("編輯時說明用的是哪個程式庫，不是空白", () => {
    mount("remote:p", row);
    expect(screen.getByText(/server 上的工作資料夾/)).toBeInTheDocument();
  });

  it("本機專案新增角色仍然要選程式庫", () => {
    mount("p", null);
    expect(screen.getByText("瀏覽…")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "放上桌布" })).toBeDisabled();
  });
});
