import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TeamsBotCard, TeamsBotsSection } from "./TeamsBotCard";
import { LocaleProvider } from "../../contexts/LocaleContext";
import { translations } from "../../lib/i18n";
import type { IntakeTeamsBot, IntakeTeamsStatus } from "../../ipc/intake";

const saveDialog = vi.fn();
vi.mock("../../ipc/autosetup", () => ({
  autosetupStatus: vi.fn(() => Promise.resolve({ view: null, has_progress: false })),
  onAutoSetupState: vi.fn(() => Promise.resolve(() => {})),
  autosetupStart: vi.fn(),
  autosetupResume: vi.fn(() => Promise.resolve()),
  autosetupTakeOver: vi.fn(() => Promise.resolve()),
  autosetupHandBack: vi.fn(() => Promise.resolve()),
  autosetupCancel: vi.fn(() => Promise.resolve()),
  autosetupHandOver: vi.fn(() => Promise.resolve()),
  autosetupPreflight: vi.fn(() => Promise.resolve({ ai: { ok: true, message: "" }, browser: { ok: true, message: "" } })),
  autosetupCheckUrl: vi.fn(() => Promise.resolve({ state: "ok", message: "公開網址連得到 AITerm" })),
  autosetupClearBrowser: vi.fn(() => Promise.resolve()),
}));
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
  intakeTeamsBotPackage: vi.fn(() => Promise.resolve()),
  intakeTeamsBots: vi.fn(),
  intakeTeamsBotAdd: vi.fn(() => Promise.resolve()),
  intakeTeamsBotRenameEnable: vi.fn(() => Promise.resolve()),
  intakeTeamsBotRemove: vi.fn(() => Promise.resolve()),
}));
import * as ipc from "../../ipc/intake";
import * as auto from "../../ipc/autosetup";

const t = translations["zh-TW"];
const bind = vi.fn((_id: string) => Promise.resolve());
const wrap = (canEdit = true, over: { botId?: string; name?: string; onError?: (m: string | null) => void; onReceive?: () => Promise<void>; receives?: boolean } = {}) =>
  render(
    <LocaleProvider>
      <TeamsBotCard canEdit={canEdit} onError={over.onError ?? vi.fn()} projectId="p1" projectName={over.name ?? "Sales Project"} botId={over.botId ?? "default"} onBind={bind} receives={over.receives} onReceive={over.onReceive} />
    </LocaleProvider>,
  );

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
    expect(screen.getByText(t.intake_teams_app_delay)).toBeInTheDocument();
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

  it("saves the typed credentials and clears the secret box afterwards (a legacy backend without bots edits the default directly)", async () => {
    vi.mocked(ipc.intakeTeamsBots).mockRejectedValue(new Error("unknown command"));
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
    expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
    expect(bind).not.toHaveBeenCalled();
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
    expect(document.querySelector("code"), "不是 https 就不顯示端點").toBeNull();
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
    wrap(true, { onError });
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
  describe("the package name and description are remembered on the bot", () => {
    const ZIP = new Uint8Array([0x50, 0x4b, 3, 4]);
    const generate = async () => {
      const btn = await screen.findByRole("button", { name: t.intake_teams_pkg_btn });
      await waitFor(() => expect(btn).not.toBeDisabled());
      fireEvent.click(btn);
    };

    it("a project-owned bot shows what was saved last time", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, { ...SALES, pkg_name: "銷售客服", pkg_desc: "找我問銷售問題" }]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap(true, { botId: "sales" });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("銷售客服"));
      expect(screen.getByLabelText(t.intake_teams_pkg_desc)).toHaveValue("找我問銷售問題");
    });

    it("never saved: a project-owned bot starts with its own name (the project's name), the shared default bot with the stock text", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap(true, { botId: "sales" });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("銷售庫"));
      expect(screen.getByLabelText(t.intake_teams_pkg_desc)).toHaveValue(t.intake_teams_pkg_default_desc);
      cleanup();
      wrap(true, { botId: "default" });
      await screen.findByText(t.intake_teams_own_shared);
      expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue(t.intake_teams_pkg_default_name);
    });

    it("the shared default bot remembers its own text too", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([{ ...DEFAULT_BOT, pkg_name: "預設客服", pkg_desc: "預設說明" }, { ...SALES, pkg_name: "銷售客服" }]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap(true, { botId: "default" });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("預設客服"));
      expect(screen.getByLabelText(t.intake_teams_pkg_desc)).toHaveValue("預設說明");
    });

    it("generating the package saves the text on this project's bot (after the package is built, even if the save dialog is cancelled)", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(ZIP);
      saveDialog.mockResolvedValue(null);
      wrap(true, { botId: "sales" });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("銷售庫"));
      fireEvent.change(screen.getByLabelText(t.intake_teams_pkg_name), { target: { value: "銷售小幫手" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_pkg_desc), { target: { value: "有問題找我" } });
      await generate();
      await waitFor(() => expect(ipc.intakeTeamsBotPackage).toHaveBeenCalledWith("銷售小幫手", "有問題找我", "sales"));
      expect(vi.mocked(ipc.intakeTeamsManifest).mock.invocationCallOrder[0]).toBeLessThan(vi.mocked(ipc.intakeTeamsBotPackage).mock.invocationCallOrder[0]);
    });

    it("the shared default bot saves without a bot argument", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(ZIP);
      saveDialog.mockResolvedValue(null);
      wrap();
      await screen.findByText(t.intake_teams_own_shared); // 載入完才改字（載入完成會依後端存的值重填）
      fireEvent.change(screen.getByLabelText(t.intake_teams_pkg_name), { target: { value: "客服小幫手" } });
      await generate();
      await waitFor(() => expect(ipc.intakeTeamsBotPackage).toHaveBeenCalledWith("客服小幫手", t.intake_teams_pkg_default_desc));
    });

    it("nothing is saved when building the package fails", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsManifest).mockRejectedValue(new Error("App ID 不合法"));
      const onError = vi.fn();
      wrap(true, { onError });
      await generate();
      await waitFor(() => expect(onError).toHaveBeenCalledWith("App ID 不合法"));
      expect(ipc.intakeTeamsBotPackage).not.toHaveBeenCalled();
    });

    it("a failed remember (e.g. an old server) does not get in the way of saving the zip", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(ZIP);
      vi.mocked(ipc.intakeTeamsBotPackage).mockRejectedValueOnce(new Error("server 版本太舊"));
      saveDialog.mockResolvedValue("/tmp/a.zip");
      const onError = vi.fn();
      wrap(true, { onError });
      await generate();
      await waitFor(() => expect(writeBinaryFile).toHaveBeenCalledWith("/tmp/a.zip", ZIP));
      expect(onError).not.toHaveBeenCalledWith(expect.stringContaining("太舊"));
    });

    it("a read-only member never saves anything", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, { ...SALES, pkg_name: "銷售客服" }]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap(false, { botId: "sales" });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("銷售客服"));
      expect(screen.getByRole("button", { name: t.intake_teams_pkg_btn })).toBeDisabled();
      expect(ipc.intakeTeamsBotPackage).not.toHaveBeenCalled();
    });

    describe("the explicit save button", () => {
      const saveBtn = () => screen.getByRole("button", { name: t.intake_teams_pkg_save });
      const setName = (v: string) => fireEvent.change(screen.getByLabelText(t.intake_teams_pkg_name), { target: { value: v } });

      it("is disabled until something changes; saving stores only the text (no zip is built) and says so", async () => {
        vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
        wrap();
        await screen.findByText(t.intake_teams_own_shared);
        expect(saveBtn()).toBeDisabled();
        expect(screen.queryByText(t.intake_teams_pkg_unsaved)).toBeNull();
        setName("客服小幫手");
        expect(screen.getByText(t.intake_teams_pkg_unsaved)).toBeInTheDocument();
        expect(saveBtn()).not.toBeDisabled();
        fireEvent.click(saveBtn());
        await waitFor(() => expect(ipc.intakeTeamsBotPackage).toHaveBeenCalledWith("客服小幫手", t.intake_teams_pkg_default_desc));
        expect(ipc.intakeTeamsManifest).not.toHaveBeenCalled();
        expect(await screen.findByText(t.intake_teams_pkg_remembered)).toBeInTheDocument();
      });

      it("a project-owned bot saves on its own bot; once the backend returns the saved text the unsaved hint and the button settle", async () => {
        vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
        vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
        vi.mocked(ipc.intakeTeamsBotPackage).mockImplementationOnce(() => {
          vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, { ...SALES, pkg_name: "銷售小幫手" }]);
          return Promise.resolve();
        });
        wrap(true, { botId: "sales" });
        await waitFor(() => expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("銷售庫"));
        setName("銷售小幫手");
        fireEvent.click(saveBtn());
        await waitFor(() => expect(ipc.intakeTeamsBotPackage).toHaveBeenCalledWith("銷售小幫手", t.intake_teams_pkg_default_desc, "sales"));
        await waitFor(() => expect(screen.queryByText(t.intake_teams_pkg_unsaved)).toBeNull());
        expect(saveBtn()).toBeDisabled();
        expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("銷售小幫手");
        expect(screen.getByText(t.intake_teams_pkg_remembered)).toBeInTheDocument();
      });

      it("a failed save shows the reason right there (not swallowed) and keeps the typed text", async () => {
        vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
        vi.mocked(ipc.intakeTeamsBotPackage).mockRejectedValueOnce(new Error("server 版本太舊，還不支援這個功能，請先升級 server"));
        wrap();
        await screen.findByText(t.intake_teams_own_shared);
        setName("客服小幫手");
        fireEvent.click(saveBtn());
        const alert = await screen.findByRole("alert");
        expect(alert).toHaveTextContent(t.intake_teams_pkg_remember_failed.replace("{reason}", "server 版本太舊，還不支援這個功能，請先升級 server"));
        expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("客服小幫手");
        expect(saveBtn()).not.toBeDisabled();
      });

      it("a read-only member cannot press it", async () => {
        vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, { ...SALES, pkg_name: "銷售客服" }]);
        vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
        wrap(false, { botId: "sales" });
        await waitFor(() => expect(screen.getByLabelText(t.intake_teams_pkg_name)).toHaveValue("銷售客服"));
        expect(saveBtn()).toBeDisabled();
      });

      it("a project with no bot yet cannot save the text (there is no bot to hold it) and is told why; nothing lands on the shared default bot", async () => {
        wrap();
        await screen.findByText(t.intake_teams_own_fresh.replace("{name}", "Sales Project"));
        setName("新專案客服");
        expect(saveBtn()).toBeDisabled();
        expect(screen.getByText(t.intake_teams_pkg_save_need_bot)).toBeInTheDocument();
        expect(ipc.intakeTeamsBotPackage).not.toHaveBeenCalled();
      });

      it("a failed remember while building the package is shown as a warning, and the zip is still written", async () => {
        vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
        vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(ZIP);
        vi.mocked(ipc.intakeTeamsBotPackage).mockRejectedValueOnce(new Error("沒有權限"));
        saveDialog.mockResolvedValue("/tmp/a.zip");
        wrap();
        await screen.findByText(t.intake_teams_own_shared);
        await generate();
        await waitFor(() => expect(writeBinaryFile).toHaveBeenCalledWith("/tmp/a.zip", ZIP));
        expect(await screen.findByRole("alert")).toHaveTextContent(t.intake_teams_pkg_remember_failed.replace("{reason}", "沒有權限"));
      });
    });
  });
  describe("project-owned bot", () => {
    const typeCreds = async (secretValue = "s3cret") => {
      fireEvent.change(await screen.findByLabelText(t.intake_teams_app_id), { target: { value: "app-9" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_tenant_id), { target: { value: "tid-9" } });
      fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: secretValue } });
    };
    const order = () => [ipc.intakeTeamsBotAdd, bind, ipc.intakeTeamsSetCredentials].map((f) => vi.mocked(f as (...a: never[]) => unknown).mock.invocationCallOrder[0]);

    it("a project picks any bot that is ready, including ones made in Messaging; it is bound at once", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES, SUPPORT]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap(true, { botId: "sales" });
      const pick = await screen.findByLabelText(t.intake_teams_pick);
      expect(pick).toHaveValue("sales");
      expect(within(pick).getAllByRole("option").map((o) => o.textContent)).toEqual([t.intake_teams_pick_new, "預設", "銷售庫"]);
      fireEvent.change(pick, { target: { value: "default" } });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
      expect(bind).toHaveBeenCalledWith("");
      fireEvent.change(pick, { target: { value: "sales" } });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2"));
      expect(bind).toHaveBeenLastCalledWith("sales");
      expect(ipc.intakeTeamsSetCredentials).not.toHaveBeenCalled();
    });

    it("a project on another bot can still get a new one of its own, and nothing changes until it is saved", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap(true, { botId: "sales" });
      const pick = await screen.findByLabelText(t.intake_teams_pick);
      const optionValue = (within(pick).getByRole("option", { name: t.intake_teams_pick_new }) as HTMLOptionElement).value;
      fireEvent.change(pick, { target: { value: optionValue } });
      expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("");
      expect(bind).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_own_switch_cancel }));
      expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2");
      fireEvent.change(pick, { target: { value: optionValue } });
      await typeCreds();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(bind).toHaveBeenCalledWith("sales-project"));
      expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith(expect.objectContaining({ bot: "sales-project", appId: "app-9" }));
    });

    it("a project with no bot yet can pick one made in Messaging instead of creating its own", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([bot("default", "預設"), SALES]);
      wrap();
      const pick = await screen.findByLabelText(t.intake_teams_pick);
      expect(within(pick).getAllByRole("option").map((o) => o.textContent)).toEqual([t.intake_teams_pick_new, "銷售庫"]);
      fireEvent.change(pick, { target: { value: "sales" } });
      await waitFor(() => expect(bind).toHaveBeenCalledWith("sales"));
      expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
    });

    it("shows no choice when there is nothing else to pick", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SUPPORT]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap();
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
      expect(screen.queryByLabelText(t.intake_teams_pick)).toBeNull();
    });

    it("a project with no bot yet: the first save creates a bot named after the project, binds it, then stores the credentials (in that order)", async () => {
      wrap();
      expect(await screen.findByText(t.intake_teams_own_fresh.replace("{name}", "Sales Project"))).toBeInTheDocument();
      await typeCreds();
      fireEvent.change(screen.getByLabelText(t.intake_teams_public_url), { target: { value: "https://bot.example.com" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() =>
        expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith({ bot: "sales-project", appId: "app-9", tenantId: "tid-9", secret: "s3cret", publicUrl: "https://bot.example.com" }),
      );
      expect(ipc.intakeTeamsBotAdd).toHaveBeenCalledWith("sales-project", "Sales Project");
      expect(bind).toHaveBeenCalledWith("sales-project");
      const [add, bnd, cred] = order();
      expect(add).toBeLessThan(bnd);
      expect(bnd).toBeLessThan(cred);
    });

    it("a project with no bot yet can start automatic setup: the bot is created and bound first, and nothing is created before Start", async () => {
      vi.mocked(auto.autosetupStart).mockRejectedValueOnce("還沒有可用的 AI 供應商").mockResolvedValue({ platform: "teams", target: "sales-project", status: "running", steps: [], activity: "AI 正在處理", pause: null, facts: {}, notes: [], error: null });
      vi.mocked(ipc.intakeTeamsBotAdd).mockImplementationOnce(async () => {
        vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([bot("sales-project", "Sales Project")]);
      });
      wrap();
      fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
      fireEvent.change(screen.getByLabelText(t.autosetup_public_url), { target: { value: "https://bot.example.com" } });
      expect(screen.getByLabelText(t.autosetup_teams_display_name)).toHaveValue("Sales Project");
      expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
      await waitFor(() => expect(auto.autosetupStart).toHaveBeenCalledTimes(1));
      expect(bind).toHaveBeenCalledWith("sales-project");
      // 第一次沒開始成功：表單還在，重試沿用同一個 Bot。
      await waitFor(() => expect(screen.getByRole("button", { name: t.autosetup_start })).toBeEnabled());
      fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
      expect(await screen.findByText("AI 正在處理")).toBeInTheDocument();
      expect(ipc.intakeTeamsBotAdd).toHaveBeenCalledTimes(1);
      expect(vi.mocked(auto.autosetupStart).mock.calls[1][0].teams?.bot).toBe("sales-project");
    });

    it("turns on receiving for the project before automatic setup starts, and says so beforehand", async () => {
      vi.mocked(auto.autosetupStart).mockReset().mockResolvedValue({ platform: "teams", target: "default", status: "running", steps: [], activity: "AI 正在處理", pause: null, facts: {}, notes: [], error: null });
      const onReceive = vi.fn(() => Promise.resolve());
      wrap(true, { onReceive, receives: false });
      fireEvent.click(await screen.findByRole("button", { name: t.autosetup_button }));
      expect(screen.getByText(t.autosetup_teams_receive_note)).toBeInTheDocument();
      fireEvent.change(screen.getByLabelText(t.autosetup_public_url), { target: { value: "https://bot.example.com" } });
      expect(onReceive).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: t.autosetup_start }));
      await waitFor(() => expect(auto.autosetupStart).toHaveBeenCalled());
      expect(onReceive.mock.invocationCallOrder[0]).toBeLessThan(vi.mocked(auto.autosetupStart).mock.invocationCallOrder[0]);
    });

    it("the generated id avoids existing bot ids", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([bot("sales-project", "別的")]);
      wrap();
      await typeCreds();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(ipc.intakeTeamsBotAdd).toHaveBeenCalledWith("sales-project-2", "Sales Project"));
    });

    it("when the bot cannot be created (e.g. the 10-bot limit) the error is shown and nothing is bound or saved", async () => {
      vi.mocked(ipc.intakeTeamsBotAdd).mockRejectedValueOnce("最多 10 個 Bot");
      const onError = vi.fn();
      wrap(true, { onError });
      await typeCreds();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(onError).toHaveBeenCalledWith("最多 10 個 Bot"));
      expect(bind).not.toHaveBeenCalled();
      expect(ipc.intakeTeamsSetCredentials).not.toHaveBeenCalled();
      expect(screen.getByLabelText(t.intake_teams_app_id), "輸入的內容要留著").toHaveValue("app-9");
    });

    it("a failed credential save after the bot exists is retried on the same bot (no second bot is created) and keeps what was typed", async () => {
      vi.mocked(ipc.intakeTeamsSetCredentials).mockRejectedValueOnce("這個 App ID 已被 Bot「銷售庫」使用");
      const onError = vi.fn();
      wrap(true, { onError });
      await typeCreds();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(onError).toHaveBeenCalledWith("這個 App ID 已被 Bot「銷售庫」使用"));
      expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-9");
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledTimes(2));
      expect(ipc.intakeTeamsBotAdd).toHaveBeenCalledTimes(1);
      expect(vi.mocked(ipc.intakeTeamsSetCredentials).mock.calls[1][0]).toMatchObject({ bot: "sales-project" });
    });

    it("a failed bind does not store credentials on a bot nobody uses", async () => {
      bind.mockRejectedValueOnce(new Error("儲存專案設定失敗"));
      const onError = vi.fn();
      wrap(true, { onError });
      await typeCreds();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(onError).toHaveBeenCalledWith("儲存專案設定失敗"));
      expect(ipc.intakeTeamsSetCredentials).not.toHaveBeenCalled();
    });

    it("a project on the configured default bot keeps working and says the bot is shared; nothing is created", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT]);
      wrap();
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
      expect(screen.getByText(t.intake_teams_own_shared)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: t.intake_teams_own_switch })).toBeInTheDocument();
      fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: "rotated" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() =>
        expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith({ appId: "app-1", tenantId: "tid-1", secret: "rotated", publicUrl: "https://bot.example.com" }),
      );
      expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
      expect(bind).not.toHaveBeenCalled();
    });

    it("switching to an own bot starts blank, changes nothing until saved, and can be cancelled", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT]);
      wrap();
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_own_switch }));
      expect(screen.getByText(t.intake_teams_own_switching.replace("{name}", "Sales Project"))).toBeInTheDocument();
      expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("");
      expect(screen.getByLabelText(t.intake_teams_tenant_id)).toHaveValue("");
      expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
      expect(bind).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_own_switch_cancel }));
      expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1");
      expect(screen.getByText(t.intake_teams_own_shared)).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_own_switch }));
      await typeCreds();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() => expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith(expect.objectContaining({ bot: "sales-project", appId: "app-9" })));
      expect(bind).toHaveBeenCalledWith("sales-project");
      expect(ipc.intakeTeamsBotAdd).toHaveBeenCalledWith("sales-project", "Sales Project");
    });

    it("a project with its own bot edits, tests, clears and packages that bot and no other", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES, SUPPORT]);
      vi.mocked(ipc.intakeTeamsTest).mockResolvedValue({ ok: true, message: "ok" });
      vi.mocked(ipc.intakeTeamsManifest).mockResolvedValue(new Uint8Array([1]));
      saveDialog.mockResolvedValue(null);
      wrap(true, { botId: "sales" });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2"));
      expect(screen.getByText(t.intake_teams_own_own.replace("{name}", "銷售庫"))).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: t.intake_teams_own_switch })).toBeNull();
      expect(screen.getByLabelText(t.intake_teams_tenant_id)).toHaveValue("tid-2");
      fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: "new-secret" } });
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
      await waitFor(() =>
        expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith({ bot: "sales", appId: "app-2", tenantId: "tid-2", secret: "new-secret", publicUrl: "https://bot.example.com" }),
      );
      expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_test }));
      await waitFor(() => expect(ipc.intakeTeamsTest).toHaveBeenCalledWith("sales"));
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_clear }));
      await waitFor(() => expect(ipc.intakeTeamsClearCredentials).toHaveBeenCalledWith("sales"));
      fireEvent.click(screen.getByRole("button", { name: t.intake_teams_pkg_btn }));
      await waitFor(() => expect(ipc.intakeTeamsManifest).toHaveBeenCalledWith(expect.any(String), expect.any(String), expect.any(String), null, "sales"));
    });

    it("an own bot that has no credentials yet is told so and shows empty fields", async () => {
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, bot("sales", "銷售庫")]);
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      wrap(true, { botId: "sales" });
      expect(await screen.findByText(t.intake_set_teams_bot_need_creds)).toBeInTheDocument();
      expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("");
    });

    it("the global connection (public URL, endpoint, status) is its own block, not part of the credentials step", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue({ ...SAVED, last_inbound_at: 1_700_000_000 });
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      wrap(true, { botId: "sales" });
      const shared = await screen.findByRole("group", { name: t.intake_teams_shared_title });
      expect(within(shared).getByLabelText(t.intake_teams_public_url)).toBeInTheDocument();
      // 區塊會先出現、設定晚一點才載入，要等到網址出來。
      expect(await within(shared).findByText("https://bot.example.com/teams/messages")).toBeInTheDocument();
      expect(within(shared).getByRole("group", { name: t.intake_teams_status_title })).toBeInTheDocument();
      expect(within(shared).getByText(t.intake_teams_shared_hint)).toBeInTheDocument();
      const creds = screen.getByRole("group", { name: t.intake_teams_step2_title });
      expect(within(creds).queryByLabelText(t.intake_teams_public_url)).toBeNull();
      expect(within(creds).getByLabelText(t.intake_teams_app_id)).toBeInTheDocument();
    });

    it("the public URL can be saved on its own with the saved credentials of this project's bot", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      wrap(true, { botId: "sales" });
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2"));
      const shared = screen.getByRole("group", { name: t.intake_teams_shared_title });
      const btn = within(shared).getByRole("button", { name: t.intake_teams_shared_save });
      expect(btn, "網址沒改就不能存").toBeDisabled();
      fireEvent.change(within(shared).getByLabelText(t.intake_teams_public_url), { target: { value: "https://new.example.com/" } });
      expect(btn).not.toBeDisabled();
      fireEvent.click(btn);
      await waitFor(() =>
        expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith({ bot: "sales", appId: "app-2", tenantId: "tid-2", secret: "", publicUrl: "https://new.example.com/" }),
      );
    });

    it("the Azure guide and the app package are collapsed once credentials exist, and open before that", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT]);
      const { unmount } = wrap();
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
      expect(screen.getByText(t.intake_teams_step1_body).closest("details")).not.toHaveAttribute("open");
      expect(screen.getByText(t.intake_teams_step3_title).closest("details")).not.toHaveAttribute("open");
      unmount();
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(status());
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([]);
      wrap();
      await screen.findByText(t.intake_teams_step1_title);
      expect(screen.getByText(t.intake_teams_step1_body).closest("details")).toHaveAttribute("open");
    });

    it("every bot can still be renamed, disabled or deleted from a collapsed manage list; deleting needs a second click", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES, SUPPORT]);
      wrap(true, { botId: "sales" });
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      expect(list.closest("details")).not.toHaveAttribute("open");
      expect(within(list).queryByRole("button", { name: `${t.intake_teams_bot_delete} 預設` })).toBeNull();
      fireEvent.click(within(list).getByRole("checkbox", { name: `${t.intake_teams_bot_enabled} 預設` }));
      await waitFor(() => expect(ipc.intakeTeamsBotRenameEnable).toHaveBeenCalledWith("default", undefined, false));
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_delete} 客服` }));
      expect(ipc.intakeTeamsBotRemove).not.toHaveBeenCalled();
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_delete} 客服` }));
      await waitFor(() => expect(ipc.intakeTeamsBotRemove).toHaveBeenCalledWith("support"));
      fireEvent.click(within(list).getByRole("button", { name: `${t.intake_teams_bot_rename} 客服` }));
      fireEvent.change(within(list).getByLabelText(t.intake_teams_bot_new_name), { target: { value: "客服二線" } });
      fireEvent.click(within(list).getByRole("button", { name: t.intake_teams_bot_rename_save }));
      await waitFor(() => expect(ipc.intakeTeamsBotRenameEnable).toHaveBeenCalledWith("support", "客服二線", undefined));
    });

    it("a refused delete shows the backend error with the project name", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      vi.mocked(ipc.intakeTeamsBotRemove).mockRejectedValue("Bot「sales」還有專案在用：銷售庫專案");
      wrap(true, { botId: "sales" });
      const list = await screen.findByRole("list", { name: t.intake_teams_bots_title });
      const del = within(list).getByRole("button", { name: `${t.intake_teams_bot_delete} 銷售庫` });
      fireEvent.click(del);
      fireEvent.click(del);
      expect((await screen.findByRole("alert")).textContent).toContain("銷售庫專案");
    });

    it("a server member cannot create or switch bots: save and switch are disabled", async () => {
      wrap(false);
      await screen.findByText(t.intake_teams_readonly);
      expect(screen.getByRole("button", { name: t.intake_teams_save })).toBeDisabled();
      cleanup();
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT]);
      wrap(false);
      await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
      expect(screen.getByRole("button", { name: t.intake_teams_own_switch })).toBeDisabled();
      expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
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
    it("the count is global, so it still shows on a project that has its own bot", async () => {
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue({ ...SAVED, ambiguous_dropped: 4 });
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
      wrap(true, { botId: "sales" });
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
    const keys = Object.keys(translations["zh-TW"]).filter((k) => /^intake_(teams_bot|teams_ambiguous|set_teams_bot|teams_own|teams_shared)/.test(k) || k === "intake_teams_bots_title");
    expect(keys.length).toBeGreaterThanOrEqual(20);
    for (const k of keys) {
      expect((translations.en as Record<string, unknown>)[k], k).toBeTruthy();
      expect((translations["zh-TW"] as Record<string, unknown>)[k], k).toBeTruthy();
    }
  });
});

describe("TeamsBotsSection (Settings → Messaging)", () => {
  const onChanged = vi.fn();
  const mount = () => render(<LocaleProvider><TeamsBotsSection onError={vi.fn()} onChanged={onChanged} /></LocaleProvider>);

  it("sets up the default bot without a project", async () => {
    vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([bot("default", "預設")]);
    mount();
    fireEvent.change(await screen.findByLabelText(t.intake_teams_app_id), { target: { value: "app-9" } });
    expect(screen.queryByText(t.intake_teams_intro)).toBeNull();
    fireEvent.change(screen.getByLabelText(t.intake_teams_tenant_id), { target: { value: "tid-9" } });
    fireEvent.change(screen.getByLabelText(t.intake_teams_secret), { target: { value: "s" } });
    fireEvent.click(screen.getByRole("button", { name: t.intake_teams_save }));
    await waitFor(() => expect(ipc.intakeTeamsSetCredentials).toHaveBeenCalledWith({ appId: "app-9", tenantId: "tid-9", secret: "s", publicUrl: "" }));
    expect(ipc.intakeTeamsBotAdd).not.toHaveBeenCalled();
    await waitFor(() => expect(onChanged).toHaveBeenCalled());
  });

  it("adds a bot that belongs to no project and opens it", async () => {
    vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
    mount();
    fireEvent.click(await screen.findByRole("button", { name: t.itg_teams_add }));
    expect(screen.queryByLabelText(t.intake_teams_app_id)).toBeNull();
    fireEvent.change(screen.getByLabelText(t.itg_teams_add_name), { target: { value: "Notices" } });
    vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES, bot("notices", "Notices")]);
    fireEvent.click(screen.getByRole("button", { name: t.itg_teams_create }));
    expect(await screen.findByLabelText(t.intake_teams_app_id)).toHaveValue("");
    expect(ipc.intakeTeamsBotAdd).toHaveBeenCalledWith("notices", "Notices");
    expect(bind).not.toHaveBeenCalled();
  });

  it("opens one bot at a time, each with its own saved values", async () => {
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([DEFAULT_BOT, SALES]);
    mount();
    fireEvent.click(await screen.findByRole("button", { name: `${t.itg_bot_setup} 銷售庫` }));
    await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-2"));
    fireEvent.click(screen.getByRole("button", { name: `${t.itg_bot_setup} 預設` }));
    await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
    fireEvent.click(screen.getByRole("button", { name: `${t.itg_bot_close} 預設` }));
    expect(screen.queryByLabelText(t.intake_teams_app_id)).toBeNull();
  });

  it("keeps checking until it is receiving, without touching what is being typed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const idle = { ...SAVED, listening: false };
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(idle);
      vi.mocked(ipc.intakeTeamsBots).mockResolvedValue([bot("default", "預設", idle)]);
      mount();
      expect(await screen.findByText(t.itg_teams_not_listening)).toBeInTheDocument();
      fireEvent.change(screen.getByLabelText(t.intake_teams_app_id), { target: { value: "typing" } });
      vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
      await vi.advanceTimersByTimeAsync(3100);
      expect(await screen.findByText(t.intake_teams_listening)).toBeInTheDocument();
      expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("typing");
    } finally {
      vi.useRealTimers();
    }
  });

  it("still sets up the single bot of an older server", async () => {
    vi.mocked(ipc.intakeTeamsBots).mockRejectedValue("404");
    vi.mocked(ipc.intakeTeamsStatus).mockResolvedValue(SAVED);
    mount();
    await waitFor(() => expect(screen.getByLabelText(t.intake_teams_app_id)).toHaveValue("app-1"));
  });
});
