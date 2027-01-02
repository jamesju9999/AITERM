import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../ipc/projects", () => ({ listProjects: vi.fn() }));

import { LocaleProvider } from "../contexts/LocaleContext";
import { listProjects, type ProjectInfo } from "../ipc/projects";
import { FolderPicker } from "./FolderPicker";

const proj = (name: string, o: Partial<ProjectInfo> = {}) => ({ id: name, name, status: "ok", code_dir: `/code/${name}`, ...o }) as ProjectInfo;
const browse = vi.fn();
const onPick = vi.fn();
const press = () => {
  render(<LocaleProvider><FolderPicker browse={browse} onPick={onPick}>選資料夾</FolderPicker></LocaleProvider>);
  fireEvent.click(screen.getByRole("button", { name: "選資料夾" }));
};

describe("FolderPicker", () => {
  beforeEach(() => vi.clearAllMocks());

  it("先列出現有專案，點了就用它的程式碼資料夾", async () => {
    vi.mocked(listProjects).mockResolvedValue([proj("訂單"), proj("同一個", { code_dir: "/code/訂單" }), proj("沒選", { code_dir: null }), proj("不見了", { code_missing: true }), proj("壞的", { status: "missing" })]);
    press();
    const items = await screen.findAllByRole("menuitem");
    expect(items.map((x) => x.title)).toEqual(["/code/訂單", ""]);
    // 真的點擊會先有 mousedown，不能因此被當成「點外面」而先收掉。
    fireEvent.mouseDown(items[0]);
    fireEvent.click(items[0]);
    expect(onPick).toHaveBeenCalledWith("/code/訂單");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(browse).not.toHaveBeenCalled();
  });

  it("也可以選其他資料夾", async () => {
    vi.mocked(listProjects).mockResolvedValue([proj("訂單")]);
    press();
    fireEvent.click(await screen.findByRole("menuitem", { name: /其他資料夾/ }));
    expect(browse).toHaveBeenCalledTimes(1);
  });

  it("沒有可用的專案，或讀不到清單，就直接開選資料夾視窗", async () => {
    vi.mocked(listProjects).mockResolvedValueOnce([]).mockRejectedValueOnce("壞了");
    press();
    await waitFor(() => expect(browse).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole("button", { name: "選資料夾" }));
    await waitFor(() => expect(browse).toHaveBeenCalledTimes(2));
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("按 Esc 或點外面會收起", async () => {
    vi.mocked(listProjects).mockResolvedValue([proj("訂單")]);
    press();
    await screen.findByRole("menu");
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "選資料夾" }));
    await screen.findByRole("menu");
    fireEvent.mouseDown(document.body);
    expect(screen.queryByRole("menu")).toBeNull();
  });
});
