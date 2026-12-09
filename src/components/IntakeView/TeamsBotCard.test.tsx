import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TeamsBotCard } from "./TeamsBotCard";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeTeamsBot, IntakeTeamsStatus } from "../../ipc/intake";

const saveDialog = vi.fn();
vi.mock("@tauri-apps/plugin-dialog", () => ({ save: (...a: unknown[]) => saveDialog(...a) }));
const writeBinaryFile = vi.fn((..._a: unknown[]) => Promise.resolve());
vi.mock("../../ipc/fs", () => ({ writeBinaryFile: (...a: unknown[]) => writeBinaryFile(...a) }));
const openUrl = vi.fn((..._a: unknown[]) => Promise.resolve());
vi.mock("../../ipc/shell", () => ({ openUrl: (...a: unknown[]) => openUrl(...a) }));
vi.mock("../../ipc/intake", async (orig) => ({
  ...(await orig<typeof import("../../ipc/intake")>()),
  intakeTeamsStatus: vi.fn(),
  intakeTeamsSetCredentials: vi.fn(() => Promise.resolve()),
  intakeTeamsClearCredentials: vi.fn(() => Promise.resolve()),
  intakeTeamsTest: vi.fn(),
  intakeTeamsManifest: vi.fn(),
  intakeTeamsBots: vi.fn(),
  intakeTeamsBotAdd: vi.fn(() => Promise.resolve()),
  intakeTeamsBotRenameEnable: vi.fn(() => Promise.resolve()),
  intakeTeamsBotRemove: vi.fn(() => Promise.resolve()),
}));
import * as ipc from "../../ipc/intake";

const t = translations["zh-TW"];
const wrap = (canEdit = true) => render(<LocaleProvider><TeamsBotCard canEdit={canEdit} onError={vi.fn()} /></LocaleProvider>);

function status(over: Partial<IntakeTeamsStatus> = {}): IntakeTeamsStatus {
  return {
    configured: false, has_secret: false, app_id: "", tenant_id: "", public_url: "", endpoint_url: "", port: 8321,
    listening: false, last_inbound_at: null, last_reject_reason: null, last_reject_at: null, reject_count: 0, ...over,
  };
}
const SAVED = status({
  configured: true, has_secret: true, app_id: "app-1", tenant_id: "tid-1", public_url: "https://bot.example.com",
  endpoint_url: "https://bot.example.com/teams/messages", listening: true,
});

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(status());
  vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([]);
});

const bot = (id: string, name: string, over: Partial<IntakeTeamsBot> = {}): IntakeTeamsBot => ({ ...status(), id, name, enabled: true, ...over });
const DEFAULT_BOT = bot("default", "預設", SAVED);
const SALES = bot("sales", "銷售庫", { app_id: "app-2", tenant_id: "tid-2", has_secret: true, configured: true, public_url: SAVED.public_url, endpoint_url: SAVED.endpoint_url });
const SUPPORT = bot("support", "客服", { enabled: false });

describe("TeamsBotCard", () => {
  it("shows the three numbered steps with the registration guidance and official links", async () => {
    wrap();
    expect(await screen.findByText(t.intake_teams_step1_title)).toBeInTheDocument();
    expect(screen.getByText(t.intake_teams_step2_title)).toBeInTheDocument();
    expect(screen.getByText(t.intake_teams_step3_title)).toBeInTheDocument();
    // 步驟一要講明建議走 Azure Bot（需訂用帳戶、單一租用戶），Developer Portal 只是備用。
    expect(t.intake_teams_step1_body).toMatch(/Azure Bot/);
    expect(t.intake_teams_step1_body).toMatch(/Single Tenant/);
    expect(screen.getByText(t.intake_teams_step1_body)).toBeInTheDocument();
    expect(screen.getByText(t.intake_teams_step1_alt)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_open_azure }));
    expect(openUrl).toHaveBeenCalledWith(expect.stringMatching(/^https:\/\/portal\.azure\.com\//));
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_open_portal }));
    expect(openUrl).toHaveBeenCalledWith(expect.stringMatching(/^https:\/\/dev\.teams\.microsoft\.com/));
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_open_docs }));
    expect(openUrl).toHaveBeenLastCalledWith(expect.stringMatching(/^https:\/\/learn\.microsoft\.com\//));
    // 安裝說明要講到可能需要租戶管理員。
    expect(screen.getByText(t.intake_teams_install_admin)).toBeInTheDocument();
  });

  it("never fills the saved secret back in; shows it is set and offers to clear", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    wrap();
    const secret = (await screen.findByLabelText(t.intake_teams_secret)) as HTMLInputElement;
    await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
    expect(secret.value).toBe("");
    expect(secret.type).toBe("password");
    expect(secret).toHaveAttribute("placeholder", t.intake_teams_secret_set);
    expect(screen.getByText(t.intake_teams_secret_status_set)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_clear }));
    await waitFor(() => expect(ipc.intakeTeamsClearCredentials).toHaveBeenCalled());
  });

  it("saves the typed credentials and clears the secret box afterwards", async () => {
    wrap();
    fireEvent.change(await screen.findByLabelText(t.intake_teams_app_id), { target: { value: " app-1 " } });
    fireEvent.change(screen.getByLabelText(t.intake_teams_tenant_id), { target: { value: "tid-1" } });
    expect(screen.getByRole("button", { name: t.intake_teams_save }), "還沒有 secret 時不能存").toBeDisabled();
    fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: "s3cret" } });
    fireEvent.change(screen.getByLabelText(t.intake_teams_public_url), { target: { value: "https://bot.example.com/" } });
    expect(screen.queryByRole("button", { name: t.intake_teams_clear }), "沒有已存的憑證時不顯示清除").toBeNull();
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
    await waitFor(() =>
      expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith({ appId: "app-1", tenantId: "tid-1", secret: "s3cret", publicUrl: "https://bot.example.com/" }),
    );
    await waitFor(() => expect(screen.getByLabelText(t.intake_teams_secret)).toHaveValue(""));
  });

  it("refuses a public URL that is not https and does not show an endpoint for it", async () => {
    wrap();
    fireEvent.change(await screen.findByLabelText(t.intake_teams_app_id), { target: { value: "app-1" } });
    fireEvent.change(screen.getByLabelText(t.intake_teams_tenant_id), { target: { value: "tid-1" } });
    fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: "s" } });
    fireEvent.change(screen.getByLabelText(t.intake_teams_public_url), { target: { value: "http://bot.example.com" } });
    expect(screen.getByText(t.intake_teams_url_https)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: t.intake_teams_save })).toBeDisabled();
    expect(screen.queryByText(/\/teams\/messages/)).toBeNull();
  });

  it("shows the computed messaging endpoint and copies it", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    wrap();
    expect(await screen.findByText(t.intake_teams_endpoint_none)).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText(t.intake_teams_public_url), { target: { value: "https://bot.example.com//" } });
    expect(screen.getByText("https://bot.example.com/teams/messages")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_copy }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("https://bot.example.com/teams/messages"));
    expect(await screen.findByRole("button", { name: t.intake_teams_copied })).toBeInTheDocument();
  });

  it("test connection: success shows the backend message as status, failure as an alert; nothing claims success otherwise", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    vi.mocked(ipc.intakeTeamsTest).mockResolvedValueOnce({ ok: true, message: "憑證有效" });
    wrap();
    const btn = await screen.findByRole("button", { name: t.intake_teams_test });
    await waitFor(() => expect(btn).not.toBeDisabled());
    expect(screen.queryByText(new RegExp(t.intake_teams_test_ok))).toBeNull();
    fireEvent.click(btn);
    const ok = await screen.findByRole("status", { name: t.intake_teams_test });
    expect(ok.textContent).toContain(t.intake_teams_test_ok);
    expect(ok.textContent).toContain("憑證有效");

    vi.mocked(ipc.intakeTeamsTest).mockResolvedValueOnce({ ok: false, message: "AADSTS7000215: Invalid client secret" });
    fireEvent.click(btn);
    const bad = await screen.findByRole("alert");
    expect(bad.textContent).toContain("AADSTS7000215");
    expect(bad.textContent).toContain(t.intake_teams_test_fail);
    expect(screen.queryByText(new RegExp(t.intake_teams_test_ok))).toBeNull();

    // 呼叫本身失敗（例如 server 斷線）也是失敗，不是成功。
    vi.mocked(ipc.intakeTeamsTest).mockRejectedValueOnce("server 連不上");
    fireEvent.click(btn);
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("server 連不上"));
  });

  it("test connection is unavailable until credentials are saved", async () => {
    wrap();
    expect(await screen.findByRole("button", { name: t.intake_teams_test })).toBeDisabled();
  });

  it("shows listening state, last inbound time and the last rejection with its count", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue({ ...SAVED, last_inbound_at: 1_700_000_000, last_reject_reason: "iss 不在允許清單：https://sts.windows.net/x/", last_reject_at: 1_700_000_100, reject_count: 3 });
    wrap();
    const box = await screen.findByRole("group", { name: t.intake_teams_status_title });
    expect(within(box).getByText(t.intake_teams_listening)).toBeInTheDocument();
    expect(box.textContent).toContain(new Date(1_700_000_000 * 1000).toLocaleString());
    expect(box.textContent).toContain("iss 不在允許清單");
    expect(box.textContent).toContain("3");
  });

  it("says when it is not listening and nothing has arrived yet", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue({ ...SAVED, listening: false });
    wrap();
    const box = await screen.findByRole("group", { name: t.intake_teams_status_title });
    expect(within(box).getByText(t.intake_teams_not_listening)).toBeInTheDocument();
    expect(within(box).getByText(t.intake_teams_no_inbound)).toBeInTheDocument();
  });

  it("builds the app package and saves it as a zip where the user chooses", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    const zip = new Uint8Array([0x50, 0x4b, 3, 4]);
    vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(zip);
    saveDialog.mockResolvedValue("/Users/me/Downloads/aiterm-teams.zip");
    wrap();
    const btn = await screen.findByRole("button", { name: t.intake_teams_pkg_btn });
    await waitFor(() => expect(btn).not.toBeDisabled());
    fireEvent.change(screen.getByLabelText(t.intake_teams_pkg_name), { target: { value: "客服小幫手" } });
    fireEvent.click(btn);
    await waitFor(() => expect(ipc.intakeTeamsManifest).toHaveBeenCalledWith("客服小幫手", "客服小幫手", t.intake_teams_pkg_default_desc, null));
    expect(saveDialog).toHaveBeenCalledWith(expect.objectContaining({ filters: [expect.objectContaining({ extensions: ["zip"] })] }));
    await waitFor(() => expect(writeBinaryFile).toHaveBeenCalledWith("/Users/me/Downloads/aiterm-teams.zip", zip));
    expect(await screen.findByText(new RegExp("aiterm-teams\\.zip"))).toBeInTheDocument();
  });

  it("sends a chosen PNG icon with the package, and can go back to the default", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(new Uint8Array([1]));
    saveDialog.mockResolvedValue(null);
    wrap();
    const btn = await screen.findByRole("button", { name: t.intake_teams_pkg_btn });
    await waitFor(() => expect(btn).not.toBeDisabled());
    const png = new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1])], "logo.png", { type: "image/png" });
    const preview = screen.getByAltText(t.intake_teams_pkg_icon_preview_alt) as HTMLImageElement;
    const defaultSrc = preview.src;
    expect(defaultSrc).not.toMatch(/^data:/);
    fireEvent.change(screen.getByLabelText(t.intake_teams_pkg_icon_pick), { target: { files: [png] } });
    expect(await screen.findByText("logo.png")).toBeInTheDocument();
    expect(preview.src).toMatch(/^data:image\/png;base64,/);
    fireEvent.click(btn);
    await waitFor(() => expect(ipc.intakeTeamsManifest).toHaveBeenCalled());
    const icon = vi.mocked(ipc.intakeTeamsManifest).mock.calls[0][3] as Uint8Array;
    expect(Array.from(icon.slice(0, 4))).toEqual([0x89, 0x50, 0x4e, 0x47]);
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_pkg_icon_clear }));
    expect(screen.getByText(t.intake_teams_pkg_icon_default)).toBeInTheDocument();
    expect(preview.src).toBe(defaultSrc);
  });

  it("refuses a non-PNG icon right away with a message", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    const onError = vi.fn();
    render(<LocaleProvider><TeamsBotCard canEdit onError={onError} /></LocaleProvider>);
    await screen.findByRole("button", { name: t.intake_teams_pkg_btn });
    const jpg = new File([new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0, 0, 0])], "logo.jpg", { type: "image/jpeg" });
    fireEvent.change(screen.getByLabelText(t.intake_teams_pkg_icon_pick), { target: { files: [jpg] } });
    await waitFor(() => expect(onError).toHaveBeenCalledWith(t.intake_teams_pkg_icon_not_png));
    expect(screen.getByText(t.intake_teams_pkg_icon_default)).toBeInTheDocument();
  });

  it("does not write anything when the save dialog is cancelled", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(new Uint8Array([1]));
    saveDialog.mockResolvedValue(null);
    wrap();
    const btn = await screen.findByRole("button", { name: t.intake_teams_pkg_btn });
    await waitFor(() => expect(btn).not.toBeDisabled());
    fireEvent.click(btn);
    await waitFor(() => expect(saveDialog).toHaveBeenCalled());
    expect(writeBinaryFile).not.toHaveBeenCalled();
  });

  it("cannot build the package before an App ID is saved", async () => {
    wrap();
    expect(await screen.findByRole("button", { name: t.intake_teams_pkg_btn })).toBeDisabled();
  });

  it("is read-only for a server member: credentials cannot be edited and it says why", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    wrap(false);
    expect(await screen.findByText(t.intake_teams_readonly)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
    for (const l of [t.intake_teams_app_id, t.intake_teams_tenant_id, t.intake_teams_secret, t.intake_teams_public_url]) {
      expect(screen.getByLabelText(l)).toBeDisabled();
    }
    for (const b of [t.intake_teams_save, t.intake_teams_clear, t.intake_teams_test, t.intake_teams_pkg_btn]) {
      expect(screen.getByRole("button", { name: b })).toBeDisabled();
    }
    // 狀態仍然看得到。
    expect(screen.getByText("https://bot.example.com/teams/messages")).toBeInTheDocument();
  });

  it("an administrator sees no read-only notice", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    wrap(true);
    await screen.findByText(t.intake_teams_step1_title);
    expect(screen.queryByText(t.intake_teams_readonly)).toBeNull();
  });
  describe("multiple bots", () => {
    const multi = () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES, SUPPORT]);
    };

    it("with only the default bot there is no bot list, just an add entry (same screen as before)", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT]);
      wrap();
      await screen.findByText(t.intake_teams_step1_title);
      expect(screen.getByRole("button", { name: t.intake_teams_bot_add_btn })).toBeInTheDocument();
      expect(screen.queryByRole("list", { name: t.intake_teams_bots_title })).toBeNull();
      expect(screen.queryByRole("button", { name: new RegExp(t.intake_teams_bot_delete) })).toBeNull();
    });

    it("an old backend without the bots command still renders the single-bot screen", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockRejectedValue(new Error("unknown command"));
      wrap();
      expect(await screen.findByText(t.intake_teams_step1_title)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: t.intake_teams_bot_add_btn })).toBeInTheDocument();
    });

    it("lists every bot; selecting one shows its own App ID and saves/clears/tests/packages with that bot", async () => {
      multi();
      vi.mocked(ipc.intakeTeamsTest).mockResolvedValue({ ok: true, message: "ok" });
      vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(new Uint8Array([1]));
      saveDialog.mockResolvedValue(null);
      wrap();
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      expect(within(list).getByText("銷售庫")).toBeInTheDocument();
      expect(within(list).getByText("客服")).toBeInTheDocument();
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_select} 銷售庫` }));
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2"));
      expect(screen.getByLabelText(t.intake_teams_tenant_id)).toHaveValue("tid-2");
      fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: "new-secret" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() =>
        expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith({ bot: "sales", appId: "app-2", tenantId: "tid-2", secret: "new-secret", publicUrl: "https://bot.example.com" }),
      );
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_test }));
      await waitFor(() => expect(ipc.intakeTeamsTest).toHaveBeenCalledWith("sales"));
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_clear }));
      await waitFor(() => expect(ipc.intakeTeamsClearCredentials).toHaveBeenCalledWith("sales"));
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_pkg_btn }));
      await waitFor(() => expect(ipc.intakeTeamsManifest).toHaveBeenCalledWith(expect.any(String), expect.any(String), expect.any(String), null, "sales"));
    });

    it("every bot shows the same global messaging endpoint", async () => {
      multi();
      wrap();
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      expect(screen.getByText("https://bot.example.com/teams/messages")).toBeInTheDocument();
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_select} 銷售庫` }));
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2"));
      expect(screen.getByText("https://bot.example.com/teams/messages")).toBeInTheDocument();
    });

    it("adds a bot from a name (id derived), then refreshes the list", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap();
      fireEvent.click(await screen.findByRole("button", { name: t.intake_teams_bot_add_btn }));
      fireEvent.change(screen.getByLabelText(t.intake_teams_bot_new_name), { target: { value: "Sales" } });
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, bot("sales", "Sales")]);
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_bot_create }));
      await waitFor(() => expect(ipc.intakeTeamsBotAdd).toHaveBeenCalledWith("sales", "Sales"));
      expect(await screen.findByRole("list", { name: t.intake_teams_bots_title })).toBeInTheDocument();
    });

    it("deleting needs a second click; default has no delete but can be disabled", async () => {
      multi();
      wrap();
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      expect(within(list).queryByRole("button", { name: `${t.intake_teams_bot_delete} 預設` })).toBeNull();
      fireEvent.click(within(list).getByRole("checkbox", { name: `${t.intake_teams_bot_enabled} 預設` }));
      await waitFor(() => expect(ipc.intakeTeamsBotRenameEnable).toHaveBeenCalledWith("default", undefined, false));
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_delete} 客服` }));
      expect(ipc.intakeTeamsBotRemove).not.toHaveBeenCalled();
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_delete} 客服` }));
      await waitFor(() => expect(ipc.intakeTeamsBotRemove).toHaveBeenCalledWith("support"));
    });

    it("a refused delete shows the backend error with the project name", async () => {
      multi();
      vi.mocked(ipc.intakeTeamsBotRemove).mockRejectedValue("Bot「sales」還有專案在用：銷售庫專案");
      wrap();
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      const del = within(list).getByRole("button", { name: `${t.intake_teams_bot_delete} 銷售庫` });
      fireEvent.click(del);
      fireEvent.click(del);
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toContain("銷售庫專案");
    });

    it("renames a bot", async () => {
      multi();
      wrap();
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_rename} 客服` }));
      fireEvent.change(within(list).getByLabelText(t.intake_teams_bot_new_name), { target: { value: "客服二線" } });
      fireEvent.click(within(list).getByRole("button", { name: t.intake_teams_bot_rename_save }));
      await waitFor(() => expect(ipc.intakeTeamsBotRenameEnable).toHaveBeenCalledWith("support", "客服二線", undefined));
    });
  });

  describe("ambiguous drops", () => {
    it("warns with the reason when messages were dropped because several projects allow the same person", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue({ ...SAVED, ambiguous_dropped: 4 });
      wrap();
      const w = await screen.findByText(t.intake_teams_ambiguous.replace("{n}", "4"));
      expect(w).toHaveClass("intake__warn");
      expect(t.intake_teams_ambiguous).toContain("同一個 Bot 下有多個專案的白名單都有這個人");
    });
    it("the count is global, so it still shows after selecting a non-default bot", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue({ ...SAVED, ambiguous_dropped: 4 });
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      wrap();
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_select} 銷售庫` }));
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2"));
      expect(screen.getByText(t.intake_teams_ambiguous.replace("{n}", "4"))).toBeInTheDocument();
    });
    it("shows nothing when none were dropped", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue({ ...SAVED, ambiguous_dropped: 0 });
      wrap();
      await screen.findByRole("group", { name: t.intake_teams_status_title });
      expect(screen.queryByText(t.intake_teams_ambiguous.replace("{n}", "0"))).toBeNull();
    });
  });

  it("every new multi-bot string exists in both languages", () => {
    const keys = Object.keys(translations["zh-TW"]).filter((k) => /^intake_(teams_bot|teams_ambiguous|set_teams_bot)/.test(k) || k === "intake_teams_bots_title");
    expect(keys.length).toBeGreaterThanOrEqual(15);
    for (const k of keys) {
      expect((translations.en as Record<string, unknown>)[k], k).toBeTruthy();
      expect((translations["zh-TW"] as Record<string, unknown>)[k], k).toBeTruthy();
    }
  });
});
