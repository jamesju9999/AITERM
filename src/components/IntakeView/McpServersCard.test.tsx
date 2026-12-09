import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { McpServersCard } from "./McpServersCard";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";

vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeMcpServerUpsert: vi.fn(() => Promise.resolve({})),
  intakeMcpServerRemove: vi.fn(() => Promise.resolve()),
  intakeMcpServerSecrets: vi.fn(() => Promise.resolve({})),
}));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];
const srv = (over: Partial<ipc.IntakeMcpServer> = {}): ipc.IntakeMcpServer => ({
  id: "gh", name: "GitHub", enabled: true, transport: "stdio", command: "npx", args: ["-y", "pkg"],
  env_keys: ["API_KEY"], url: "", header_keys: [], tools: { mode: "all", names: [] }, env_set: { API_KEY: true }, header_set: {}, ...over,
});
const mount = (servers: ipc.IntakeMcpServer[], extra: Partial<Parameters<typeof McpServersCard>[0]> = {}) => {
  const onSaved = vi.fn();
  const onRemoved = vi.fn();
  render(<LocaleProvider><McpServersCard servers={servers} onSaved={onSaved} onRemoved={onRemoved} {...extra} /></LocaleProvider>);
  return { onSaved, onRemoved };
};
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

beforeEach(() => vi.clearAllMocks());

describe("McpServersCard", () => {
  it("lists servers with their transport and marks a disabled one", () => {
    mount([srv(), srv({ id: "web", name: "網頁抓取", transport: "http", enabled: false })]);
    expect(screen.getByText("GitHub")).toBeInTheDocument();
    expect(screen.getByText("網頁抓取")).toBeInTheDocument();
    expect(screen.getAllByText(t.intake_mcp_disabled_chip)).toHaveLength(1);
  });

  it("shows an empty-state line when there are no servers", () => {
    mount([]);
    expect(screen.getByText(t.intake_mcp_none)).toBeInTheDocument();
  });

  it("adds a stdio server with command, args and env key, then stores the secret separately; stdio shows the red warning", async () => {
    const { onSaved } = mount([]);
    fireEvent.click(screen.getByRole("button", { name: t.intake_mcp_add }));
    expect(screen.getByText(t.intake_mcp_warn_stdio)).toBeInTheDocument();
    const save = screen.getByRole("button", { name: t.save });
    expect(save, "代號與名稱沒填不能存").toBeDisabled();
    fill(t.intake_mcp_field_id, "gh");
    fill(t.intake_mcp_field_name, "GitHub");
    fill(t.intake_mcp_field_command, "npx");
    fill(t.intake_mcp_field_args, "-y\n@x/pkg\n");
    fill(t.intake_mcp_field_env_keys, "API_KEY");
    fireEvent.change(screen.getByLabelText(t.intake_mcp_secret_label("API_KEY")), { target: { value: "s3cret" } });
    fireEvent.click(save);
    await waitFor(() =>
      expect(ipc.intakeMcpServerUpsert).toHaveBeenCalledWith(
        { id: "gh", name: "GitHub", enabled: true, transport: "stdio", command: "npx", args: ["-y", "@x/pkg"], env_keys: ["API_KEY"], url: "", header_keys: [], tools: { mode: "all", names: [] } },
        true,
      ),
    );
    await waitFor(() => expect(ipc.intakeMcpServerSecrets).toHaveBeenCalledWith("gh", { API_KEY: "s3cret" }, {}));
    expect(vi.mocked(ipc.intakeMcpServerUpsert).mock.invocationCallOrder[0]).toBeLessThan(vi.mocked(ipc.intakeMcpServerSecrets).mock.invocationCallOrder[0]);
    await waitFor(() => expect(onSaved).toHaveBeenCalled());
  });

  it("an http server shows url and header keys (no command), warns about the server host reaching the URL, and saves header secrets", async () => {
    mount([]);
    fireEvent.click(screen.getByRole("button", { name: t.intake_mcp_add }));
    fireEvent.change(screen.getByLabelText(t.intake_mcp_field_transport), { target: { value: "http" } });
    expect(screen.queryByLabelText(t.intake_mcp_field_command)).toBeNull();
    expect(screen.queryByText(t.intake_mcp_warn_stdio)).toBeNull();
    expect(screen.getByText(t.intake_mcp_warn_net)).toBeInTheDocument();
    fill(t.intake_mcp_field_id, "web");
    fill(t.intake_mcp_field_name, "網頁");
    fill(t.intake_mcp_field_url, "https://mcp.example.com/mcp");
    fill(t.intake_mcp_field_header_keys, "Authorization");
    fireEvent.change(screen.getByLabelText(t.intake_mcp_secret_label("Authorization")), { target: { value: "Bearer abc" } });
    fireEvent.click(screen.getByRole("button", { name: t.save }));
    await waitFor(() =>
      expect(ipc.intakeMcpServerUpsert).toHaveBeenCalledWith(
        expect.objectContaining({ id: "web", transport: "http", url: "https://mcp.example.com/mcp", header_keys: ["Authorization"], env_keys: [], command: "", args: [] }),
        true,
      ),
    );
    await waitFor(() => expect(ipc.intakeMcpServerSecrets).toHaveBeenCalledWith("web", {}, { Authorization: "Bearer abc" }));
  });

  it("an sse server is saved with transport sse and no secret call when no secret was typed", async () => {
    mount([]);
    fireEvent.click(screen.getByRole("button", { name: t.intake_mcp_add }));
    fireEvent.change(screen.getByLabelText(t.intake_mcp_field_transport), { target: { value: "sse" } });
    fill(t.intake_mcp_field_id, "ev");
    fill(t.intake_mcp_field_name, "事件");
    fill(t.intake_mcp_field_url, "http://10.0.0.5:9000/sse");
    fireEvent.click(screen.getByRole("button", { name: t.save }));
    await waitFor(() => expect(ipc.intakeMcpServerUpsert).toHaveBeenCalledWith(expect.objectContaining({ id: "ev", transport: "sse", url: "http://10.0.0.5:9000/sse" }), true));
    expect(ipc.intakeMcpServerSecrets).not.toHaveBeenCalled();
  });

  it("rejects an id the server would refuse before sending anything", () => {
    mount([]);
    fireEvent.click(screen.getByRole("button", { name: t.intake_mcp_add }));
    fill(t.intake_mcp_field_name, "x");
    fill(t.intake_mcp_field_id, "Bad Name");
    expect(screen.getByRole("button", { name: t.save })).toBeDisabled();
    fill(t.intake_mcp_field_id, "good-name");
    expect(screen.getByRole("button", { name: t.save })).not.toBeDisabled();
  });

  it("never fills a stored secret back: it only says 'saved', and saving without typing leaves secrets alone", async () => {
    mount([srv()]);
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_mcp_edit} GitHub` }));
    const input = screen.getByLabelText(t.intake_mcp_secret_label("API_KEY")) as HTMLInputElement;
    expect(input.value).toBe("");
    expect(input.type).toBe("password");
    expect(screen.getByText(t.intake_mcp_secret_saved)).toBeInTheDocument();
    expect(screen.getByLabelText(t.intake_mcp_field_id)).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: t.save }));
    await waitFor(() => expect(ipc.intakeMcpServerUpsert).toHaveBeenCalledWith(expect.objectContaining({ id: "gh" }), false));
    expect(ipc.intakeMcpServerSecrets).not.toHaveBeenCalled();
  });

  it("clears a stored secret only through the explicit clear button (sends an empty string)", async () => {
    mount([srv()]);
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_mcp_edit} GitHub` }));
    fireEvent.click(screen.getByRole("button", { name: t.intake_mcp_secret_clear_aria("API_KEY") }));
    expect(screen.getByText(t.intake_mcp_secret_will_clear)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: t.save }));
    await waitFor(() => expect(ipc.intakeMcpServerSecrets).toHaveBeenCalledWith("gh", { API_KEY: "" }, {}));
  });

  it("the enabled switch and the tool limit (allow / deny with names) go into the saved definition; the limit says it only works on the server", async () => {
    mount([srv()]);
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_mcp_edit} GitHub` }));
    expect(screen.getByText(t.intake_mcp_tools_note)).toBeInTheDocument();
    expect(screen.queryByLabelText(t.intake_mcp_tools_names), "全部放行時不需要工具名").toBeNull();
    fireEvent.change(screen.getByLabelText(t.intake_mcp_tools_mode), { target: { value: "allow" } });
    fill(t.intake_mcp_tools_names, "list_issues\n get_issue \n\n");
    fireEvent.click(screen.getByLabelText(t.intake_mcp_enabled));
    fireEvent.click(screen.getByRole("button", { name: t.save }));
    await waitFor(() =>
      expect(ipc.intakeMcpServerUpsert).toHaveBeenCalledWith(expect.objectContaining({ enabled: false, tools: { mode: "allow", names: ["list_issues", "get_issue"] } }), false),
    );
  });

  it("deleting needs a second, explicit confirmation that says it is removed from every project", async () => {
    const { onRemoved } = mount([srv()]);
    fireEvent.click(screen.getByRole("button", { name: `${t.intake_mcp_delete} GitHub` }));
    expect(ipc.intakeMcpServerRemove, "第一下只是要求確認").not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent(t.intake_mcp_delete_warn);
    fireEvent.click(screen.getByRole("button", { name: t.intake_mcp_delete_confirm }));
    await waitFor(() => expect(ipc.intakeMcpServerRemove).toHaveBeenCalledWith("gh"));
    await waitFor(() => expect(onRemoved).toHaveBeenCalledWith("gh"));
  });

  it("shows the server's refusal and keeps the form open", async () => {
    vi.mocked(ipc.intakeMcpServerUpsert).mockRejectedValueOnce("id 與內建名稱衝突");
    mount([]);
    fireEvent.click(screen.getByRole("button", { name: t.intake_mcp_add }));
    fill(t.intake_mcp_field_id, "playwright");
    fill(t.intake_mcp_field_name, "x");
    fireEvent.click(screen.getByRole("button", { name: t.save }));
    expect(await screen.findByRole("alert")).toHaveTextContent("id 與內建名稱衝突");
    expect(screen.getByLabelText(t.intake_mcp_field_id)).toBeInTheDocument();
  });
});
