import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const createProject = vi.fn();
const openDialog = vi.fn();

vi.mock("../../ipc/projects", () => ({
  createProject: (...a: unknown[]) => createProject(...a),
}));
const createOnServer = vi.fn();
const env = vi.hoisted(() => ({ remote: { connected: false, role: null as string | null } }));
vi.mock("../../hooks/useIntakeRemote", () => ({ useIntakeRemote: () => env.remote }));
vi.mock("../../ipc/intake", () => ({ intakeServerProjectCreate: (...a: unknown[]) => createOnServer(...a) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: (...a: unknown[]) => openDialog(...a) }));

import { LocaleProvider } from "../../contexts/LocaleContext";
import { ProjectCreateDialog } from "./ProjectCreateDialog";

const mount = (onCreated = vi.fn(), onClose = vi.fn(), where?: "local" | "server", needCode = false) =>
  render(
    <LocaleProvider>
      <ProjectCreateDialog where={where} needCode={needCode} onClose={onClose} onCreated={onCreated} />
    </LocaleProvider>,
  );

describe("ProjectCreateDialog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    createProject.mockResolvedValue("new-id");
    createOnServer.mockResolvedValue({ id: "srv-1", name: "訂單系統", work_dir: "" });
    env.remote = { connected: false, role: null };
  });

  it("按 Esc 關閉對話框（焦點在輸入框裡也一樣）", async () => {
    const onClose = vi.fn();
    mount(vi.fn(), onClose);
    await userEvent.type(screen.getByTestId("project-create-name"), "abc{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("名稱為空時無法送出", async () => {
    mount();
    expect(screen.getByTestId("project-create-submit")).toBeDisabled();
  });

  it("程式碼資料夾可以之後再選；馬上要用的地方一定要先選", async () => {
    const { unmount } = mount();
    await userEvent.type(screen.getByTestId("project-create-name"), "makemoney");
    await userEvent.click(screen.getByTestId("project-create-submit"));
    await waitFor(() => expect(createProject).toHaveBeenCalledWith({ codeDir: "", name: "makemoney", description: "" }));
    unmount();
    mount(vi.fn(), vi.fn(), "local", true);
    await userEvent.type(screen.getByTestId("project-create-name"), "makemoney");
    expect(screen.getByTestId("project-create-submit")).toBeDisabled();
  });

  it("選了資料夾就帶入名稱，已經填的名稱不蓋掉", async () => {
    openDialog.mockResolvedValueOnce("/Users/me/Projects/order-system").mockResolvedValueOnce("C:\\work\\other\\");
    const onCreated = vi.fn();
    mount(onCreated);
    await userEvent.click(screen.getByTestId("project-create-browse"));
    await waitFor(() => expect(screen.getByTestId("project-create-name")).toHaveValue("order-system"));
    await userEvent.click(screen.getByTestId("project-create-browse"));
    await waitFor(() => expect(screen.getByTestId("project-create-code")).toHaveValue("C:\\work\\other\\"));
    expect(screen.getByTestId("project-create-name")).toHaveValue("order-system");
    await userEvent.click(screen.getByTestId("project-create-submit"));
    await waitFor(() => expect(onCreated).toHaveBeenCalledWith("new-id"));
    expect(createProject).toHaveBeenCalledWith({ codeDir: "C:\\work\\other\\", name: "order-system", description: "" });
  });

  it("程式碼資料夾可以直接輸入，前後空白會去掉", async () => {
    mount();
    await userEvent.type(screen.getByTestId("project-create-name"), "typed");
    await userEvent.type(screen.getByTestId("project-create-code"), "  /tmp/work  ");
    await userEvent.click(screen.getByTestId("project-create-submit"));
    await waitFor(() => expect(createProject).toHaveBeenCalledWith({ codeDir: "/tmp/work", name: "typed", description: "" }));
    expect(openDialog).not.toHaveBeenCalled();
  });

  it("連著 server 的管理員預設建在共用 server，不用選本機資料夾", async () => {
    env.remote = { connected: true, role: "admin" };
    const onCreated = vi.fn();
    mount(onCreated);
    expect(screen.queryByTestId("project-create-code")).toBeNull();
    await userEvent.type(screen.getByTestId("project-create-name"), " 訂單系統 ");
    await userEvent.type(screen.getByTestId("project-create-workdir"), "/srv/order");
    await userEvent.click(screen.getByTestId("project-create-submit"));
    await waitFor(() => expect(onCreated).toHaveBeenCalledWith("remote:srv-1"));
    expect(createOnServer).toHaveBeenCalledWith("訂單系統", "/srv/order");
    expect(createProject).not.toHaveBeenCalled();
  });

  it("連著 server 也可以改選只放在這台電腦", async () => {
    env.remote = { connected: true, role: "admin" };
    mount();
    await userEvent.click(screen.getByRole("radio", { name: /只有這台電腦/ }));
    await userEvent.type(screen.getByTestId("project-create-name"), "x");
    await userEvent.type(screen.getByTestId("project-create-code"), "/w");
    await userEvent.click(screen.getByTestId("project-create-submit"));
    await waitFor(() => expect(createProject).toHaveBeenCalled());
    expect(createOnServer).not.toHaveBeenCalled();
  });

  it("不是管理員：共用的選不了並說明原因，預設放在這台電腦", () => {
    env.remote = { connected: true, role: "member" };
    mount();
    expect(screen.getByRole("radio", { name: /共用 server/ })).toBeDisabled();
    expect(screen.getByText(/請管理員幫忙/)).toBeTruthy();
    expect(screen.getByRole("radio", { name: /只有這台電腦/ })).toBeChecked();
  });

  it("沒連 server：不給選，說明要共用得先連線", () => {
    mount();
    expect(screen.queryByRole("radio")).toBeNull();
    expect(screen.getByText(/請先到設定連上共用 server/)).toBeTruthy();
  });

  it("指定位置時不給選；server 拒絕時留在原地說明原因", async () => {
    env.remote = { connected: true, role: "admin" };
    createOnServer.mockRejectedValue("已有同名專案");
    const onCreated = vi.fn();
    mount(onCreated, vi.fn(), "server");
    expect(screen.queryByRole("radio")).toBeNull();
    await userEvent.type(screen.getByTestId("project-create-name"), "x");
    await userEvent.click(screen.getByTestId("project-create-submit"));
    expect((await screen.findByRole("alert")).textContent).toBe("已有同名專案");
    expect(onCreated).not.toHaveBeenCalled();
  });
});
