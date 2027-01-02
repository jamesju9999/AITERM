import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type IntakeStatus = "pending" | "queued" | "running" | "on_board" | "draft" | "done" | "rejected";
export type Level = "internal" | "external";
export type MatchMode = "alias" | "subject_tag" | "alias_or_tag" | "dedicated";
export type DispatchMode = "auto" | "manual";
/** 一個管道收到的問題要怎麼處理：只診斷（不改檔案）或可改檔案。 */
export type IntakeHandling = "diagnose" | "tools" | "edit";
/** 參考資料夾：共用的所有題目都帶；僅內部的只有等級是「內部」的題目才另外帶。 */
export interface IntakeRefFolders {
  shared: string[];
  internal: string[];
}
/** 參考資料夾的檢查結果。 */
export interface IntakeFolderCheck {
  path: string;
  exists: boolean;
  is_dir: boolean;
  /** Claude Code 讀得到的檔案數。 */
  readable: number;
  /** 讀不了的 Office 類檔案數。 */
  office: number;
  /** 資料夾很大，只統計了前面一部分。 */
  truncated: boolean;
  /** 已轉成文字、Claude 查得到的 Office 檔數；舊版 server 沒有這個欄位。 */
  converted?: number | null;
  /** 轉不了的 Office 檔與原因。 */
  failed?: { file: string; reason: string }[];
}
export interface IntakeChannelHandling {
  email: IntakeHandling;
  telegram: IntakeHandling;
  line: IntakeHandling;
  web: IntakeHandling;
  /** Teams 機器人來的題目（預設只診斷）；舊版後端沒有這個欄位。 */
  teams?: IntakeHandling;
}
export type IntakeRoute = "terminal" | "board" | "canvas" | "system";

export interface IntakeItem {
  id: string;
  source: string;
  sender: string;
  sender_level: Level;
  subject: string;
  body: string;
  message_id: string;
  status: IntakeStatus;
  tab_id: string | null;
  reply_draft: string | null;
  error: string | null;
  created_at: number;
  updated_at: number;
  kind: "question" | "code_change" | null;
  snapshot_head: string | null;
  verification: string | null;
  verified: boolean | null;
  sender_name: string | null;
  project_id: string;
  to_addrs: string | null;
  cc_addrs: string | null;
  /** 走看板時對應的卡片 id。 */
  board_task_id: string | null;
  /** 走看板／桌布時卡片的種類。 */
  route_kind: "board" | "canvas_bug" | "canvas_ask" | null;
  /** 連到 server 時，領取（處理）這題的成員名稱；沒人領為 null。 */
  claimed_by?: string | null;
  claimed_at?: number | null;
  claim_expires_at?: number | null;
  /** server 自動處理「可改檔案」的題目時，改動所在的分支。 */
  branch?: string | null;
  /** 分支的合併狀態：`pending`（等管理員核准）｜`merging`｜`merged`｜`rejected`。 */
  merge_state?: string | null;
}

/** server 自己處理題目時的派送目標：直接處理（預設）、看板、Agent 協作桌布、系統連線。 */
export type IntakeServerRoute = "direct" | "board" | "canvas" | "system";

export interface IntakeConfig {
  enabled: boolean;
  account_id: string;
  mode: MatchMode;
  alias: string;
  tag: string;
  auth_server: string;
  internal_without_auth: boolean;
  dispatch_internal: DispatchMode;
  dispatch_external: DispatchMode;
  reply_internal_auto: boolean;
  reply_external_auto: boolean;
  /** 對話串記憶：處理時帶入同一提問者先前的往來。舊 server 沒有這些欄位（畫面用預設值）。 */
  thread_context?: boolean;
  thread_context_items?: number;
  thread_context_chars?: number;
  thread_context_external?: boolean;
  thread_context_days?: number;
  thread_context_group_hours?: number;
  rate_limit_per_hour: number;
  verify_command: string;
  verify_timeout_secs: number;
  /** 連到 server 時：由 server 自己用 Claude Code 處理這個專案的題目（預設關）。 */
  auto_process?: boolean;
  /** server 自己處理題目時可以用的資料庫連線（server 上已分享的連線 id）。空＝不帶入。 */
  db_conns?: string[];
  /** 這些連線的權限；外部提問者的題目不管設什麼都是 read。 */
  db_mode?: "read" | "approve" | "write";
  /** 問題處理時 Claude 可以呼叫的第三方 MCP 伺服器（伺服器清單裡的 id）。空＝不附掛。 */
  mcp_servers?: string[];
  /** 外部提問者的題目也附掛這些伺服器（預設關；只對 server 生效）。 */
  mcp_external?: boolean;
  /** 桌面版 aiterm-tools 開放的類別（database／knowledge／coordination／computer／canvas）；空＝預設資料庫＋知識庫。 */
  mcp_tools_scope?: string[];
  telegram_enabled: boolean;
  line_enabled: boolean;
  /** LINE webhook 的本機埠號（所有專案共用）。 */
  line_port: number;
  /** 白名單內的 LINE 群組：客戶沒 @ 時，新問題也自動開題。 */
  line_auto_open: boolean;
  /** 測試模式：內部人員的訊息也當成客戶訊息。 */
  line_test_mode: boolean;
  /** LINE 群組訊息在本機保存幾天（所有專案共用；0＝不保存）。 */
  line_retention_days: number;
  /** 免費回覆額度（replyToken）等多久還沒送出才改用 push（秒；0＝不等待）。 */
  line_push_after_secs: number;
  /** 群組人數超過這個數就不 push（0＝群組永不 push）。 */
  line_group_push_max_members: number;
  /** 本月用量到這個 % 時在畫面提醒。 */
  line_warn_pct: number;
  /** 本月用量到這個 % 時，群組不再 push、改由人員處理。 */
  line_stop_group_push_pct: number;
  /** 每個聊天室每日回覆上限（0＝不限）。 */
  line_daily_cap_per_chat: number;
  /** 第二期：先回「已收到」並附按鈕。 */
  line_ack_with_button: boolean;
  /** 略過閒聊（謝謝、OK 等）不開題。 */
  line_skip_chitchat: boolean;
  /** 白名單外的 LINE／Teams 訊息先暫存，寄件者加入白名單時補開成項目（所有專案共用）。舊 server 沒有這些欄位（畫面用預設值）。 */
  held_enabled?: boolean;
  held_days?: number;
  held_max_per_sender?: number;
  /** 這個專案接哪個 LINE 頻道（頻道 id；空字串＝default）。 */
  line_channel: string;
  /** 是否接收 Teams 機器人來的問題（每專案）。舊版後端沒有以下 Teams 欄位。 */
  teams_enabled?: boolean;
  /** 這個專案接哪個 Teams Bot；空＝default。 */
  teams_bot?: string;
  /** Teams 回覆有附件時：先確認（預設）或跟著自動寄出。 */
  teams_attach_mode?: "confirm" | "auto";
  /** LINE 回覆有圖片時：先確認（預設）或跟著自動寄出。 */
  line_attach_mode?: "confirm" | "auto";
  /** 頻道題目帶哪些前文：同一提問者／這串問過 AI 的（預設）／整個討論串。舊後端沒有。 */
  teams_thread?: "asker" | "asked" | "all";
  /** 頻道回覆 @提問者（預設開；舊後端沒有）。 */
  teams_mention?: boolean;
  /** 處理中提示：Teams 發一則提示並隨狀態更新、LINE 一對一顯示載入動畫（都預設開；舊後端沒有）。 */
  teams_notice?: boolean;
  /** Teams 核准卡片：關閉（預設）／審核頻道／核准人私訊。舊後端沒有。 */
  teams_approval?: "off" | "channel" | "personal";
  /** 審核頻道的 Teams 頻道 id（從 intakeTeamsDirectory 的 channels 選）。 */
  teams_approval_channel?: string;
  teams_approvers?: IntakeTeamsApprover[];
  /** 卡片等幾分鐘沒人處理就提醒（最多 3 次）；0＝不提醒。預設 60。 */
  teams_approval_remind_mins?: number;
  /** 等幾分鐘就私訊給升級名單；0＝不升級。 */
  teams_approval_escalate_mins?: number;
  teams_approval_escalate_to?: IntakeTeamsApprover[];
  /** 每天幾點送待處理摘要（HH:MM）；空＝不送。 */
  teams_approval_digest?: string;
  /** 高風險動作（合併、資料庫寫入）要兩位不同的高風險核准人都核准。 */
  teams_approval_two_person?: boolean;
  line_notice?: boolean;
  /** Teams 提示的文字；空白＝預設。 */
  notice_received?: string;
  notice_working?: string;
  notice_review?: string;
  /** 以下是全域 Teams 設定的唯讀鏡像：App ID／租戶 ID／公開網址只能用 intakeTeamsSetCredentials 改，儲存專案設定不會改到它們。 */
  teams_app_id?: string;
  teams_tenant_id?: string;
  teams_public_url?: string;
  /** 允許的租戶（空＝只允許自己的租戶）；隨專案設定一起儲存（全域共用）。 */
  teams_allowed_tenants?: string[];
  /** 允許的入站 JWT issuer（預設 https://api.botframework.com）；隨專案設定一起儲存（全域共用）。 */
  teams_issuers?: string[];
  web_mode: "off" | "local" | "lan";
  web_port: number;
  /** 各管道的處理方式。 */
  channel_handling: IntakeChannelHandling;
  /** 參考資料夾（共用＋僅內部另加）。 */
  reference_folders: IntakeRefFolders;
  /** 問題派送到哪裡處理。 */
  route: IntakeRoute;
  /** 派送目標是系統連線時，要用哪個系統（SystemConnection.id）。 */
  system_id: string;
  /** 連到 server 時：server 自動處理這個專案的題目要派到哪裡（舊 server 不會送，視為 direct）。 */
  server_route?: IntakeServerRoute;
  /** server_route 是系統連線時，要用哪個 server 系統。 */
  server_system_id?: string;
}

export interface IntakeSender {
  address: string;
  level: Level;
  skip_auth: boolean;
  /** 備註名稱（例如群組叫什麼）；沒有就是空字串。新增時可不給。 */
  label?: string;
}

export const INTAKE_CHANGED_EVENT = "intake://changed";

export interface IntakeConfigView {
  config: IntakeConfig;
  /** 這個專案是否存過自己的設定。 */
  saved: boolean;
  telegram_default: boolean;
}

export interface IntakeProject {
  id: string;
  name: string;
  /** 看板設定的專案目錄；沒設定為 null。 */
  repo_dir: string | null;
  /** 需要處理的題數（待派送＋待寄出草稿）與總數。 */
  open_count: number;
  total: number;
  enabled: boolean;
}

export interface IntakeProjects {
  projects: IntakeProject[];
  /** 尚未歸屬的題數（升級前的舊資料）。 */
  unassigned: number;
  /** 「未歸屬」底下還留著升級前的設定或白名單。 */
  legacy_settings: boolean;
}

export interface IntakeTab {
  tab_id: string;
  project_id: string;
  /** 這個分頁現在能收提問（偵測到 Claude Code 在跑）。false 時要先在分頁裡啟動 claude。 */
  claude_ready: boolean;
}

export const intakeProjects = () => invoke<IntakeProjects>("intake_projects");
export interface IntakeRefreshResult {
  /** 有去信箱收信。 */
  polled: boolean;
  ok: boolean;
  new_items: number;
  error: string | null;
}
/** 立刻去這個專案設定的信箱收一次信，收完回傳結果。 */
export const intakeRefresh = (projectId: string) => invoke<IntakeRefreshResult>("intake_refresh", { projectId });
export const intakeAdoptLegacy = (projectId: string) => invoke<void>("intake_adopt_legacy", { projectId });
export const intakeAssign = (id: string, projectId: string) => invoke<boolean>("intake_assign", { id, projectId });
export const intakeCopyLegacyConfig = (projectId: string) => invoke<void>("intake_copy_legacy_config", { projectId });
export const intakeGetConfig = (projectId: string) => invoke<IntakeConfigView>("intake_get_config", { projectId });
export interface IntakeLineStatus {
  /** 憑證本身不會回傳，只告知有沒有存。 */
  has_secret: boolean;
  has_token: boolean;
  port: number;
  /** webhook 伺服器是否正在本機聽。 */
  listening: boolean;
  /** 埠綁不上時的說明（占用者與建議做法）；沒問題時為 null，舊版 server 不會帶這個欄位。 */
  bind_error?: string | null;
  /** 本月用量；只顯示在 AITerm 畫面，絕不送進 LINE 訊息。 */
  usage: IntakeLineUsage;
  /** 等待送達的回覆。 */
  outbox: IntakeLineOutboxEntry[];
  /** 花費最多的聊天室。 */
  top_chats: IntakeLineTopChat[];
  /** 每個 LINE 頻道的狀態；舊 server 沒有這個欄位，前端要容錯。 */
  line_channels?: IntakeLineChannel[];
}
/** 一個 LINE 官方帳號（頻道）的狀態；id 為 "default" 者是原本的單一帳號。 */
export interface IntakeLineChannel {
  id: string;
  name: string;
  enabled: boolean;
  /** 憑證本身不會回傳，只告知有沒有存。 */
  has_secret: boolean;
  has_token: boolean;
  /** webhook 路徑（不含網址）。 */
  path: string;
  listening: boolean;
  /** 本月用量；只顯示在 AITerm 畫面，絕不送進 LINE 訊息。 */
  usage: IntakeLineUsage;
  outbox: IntakeLineOutboxEntry[];
  top_chats: IntakeLineTopChat[];
  /** 接這個頻道、而且有勾選「接收 LINE 問題」的專案名稱。 */
  projects: string[];
  /** 選了這個頻道但沒勾「接收 LINE 問題」的專案名稱（舊 server 沒有這個欄位）。 */
  projects_off?: string[];
  /** 最後一次收到訊息的時間（Unix 秒）；0＝還沒收過，-1＝舊 server 沒有記錄。 */
  last_inbound_at?: number;
}
export interface IntakeLineUsage {
  limited: boolean;
  limit: number | null;
  used: number | null;
  pct: number | null;
  fetched_at: number;
  warn: boolean;
  stop_group_push: boolean;
}
export interface IntakeLineOutboxEntry {
  item_id: string;
  waited_secs: number;
  /** 回覆進入送達佇列的時間（unix 秒）；舊 server 沒有。 */
  queued_at?: number;
  state: "waiting" | "needs_staff";
  channel: string;
  note: string;
}
export interface IntakeLineTopChat {
  chat: string;
  name: string;
  reply: number;
  push: number;
  est_cost: number;
}
/** 最近出現、但還沒加入白名單的 LINE 來源。 */
export interface IntakeLineUnknown {
  id: string;
  kind: "group" | "user";
  name: string;
  count: number;
  first_seen: number;
  last_seen: number;
}
export const intakeLineUnknown = () => invoke<IntakeLineUnknown[]>("intake_line_unknown");
export const intakeLineForgetUnknown = (id: string) => invoke<boolean>("intake_line_forget_unknown", { id });
export const intakeCheckFolders = (projectId: string, paths: string[]) =>
  invoke<IntakeFolderCheck[]>("intake_check_folders", { projectId, paths });
export const intakeLineStatus = () => invoke<IntakeLineStatus>("intake_line_status");
/** 空字串＝不變。 */
export const intakeLineSetCredentials = (channelSecret: string, accessToken: string, channel?: string) =>
  invoke<void>("intake_line_set_credentials", channel ? { channelSecret, accessToken, channel } : { channelSecret, accessToken });
export const intakeLineClearCredentials = (channel?: string) =>
  invoke<void>("intake_line_clear_credentials", channel ? { channel } : undefined);
export const intakeLineTestCredentials = (channel?: string) =>
  invoke<{ ok: boolean; message: string }>("intake_line_test_credentials", channel ? { channel } : undefined);
/** 測試圖片回覆的公開網址（不發訊息）。 */
export const intakeLineImageTest = (channel?: string) =>
  invoke<{ ok: boolean; message: string }>("intake_line_image_test", channel ? { channel } : undefined);
export const intakeLineChannels = () => invoke<IntakeLineChannel[]>("intake_line_channels");
export const intakeLineChannelAdd = (id: string, name: string) => invoke<void>("intake_line_channel_add", { id, name });
export const intakeLineChannelRename = (id: string, name: string) => invoke<void>("intake_line_channel_rename", { id, name });
export const intakeLineChannelSetEnabled = (id: string, enabled: boolean) =>
  invoke<void>("intake_line_channel_set_enabled", { id, enabled });
/** 刪除使用中的頻道會被後端拒絕，錯誤訊息含專案名稱。 */
export const intakeLineChannelRemove = (id: string) => invoke<void>("intake_line_channel_remove", { id });
/** Teams 機器人狀態。client secret 本身不會回傳，只有 has_secret。 */
export interface IntakeTeamsStatus {
  /** App ID、租戶 ID、client secret 都有。 */
  configured: boolean;
  has_secret: boolean;
  app_id: string;
  tenant_id: string;
  public_url: string;
  /** 要貼到 Bot「訊息端點」的完整網址（<公開網址>/teams/messages）；沒填公開網址時是空字串。 */
  endpoint_url: string;
  /** 本機監聽的埠（與 LINE 共用）。 */
  port: number;
  /** webhook 正在聽，而且有專案接 Teams。 */
  listening: boolean;
  /** 最近一次通過驗證的入站時間（Unix 秒）；重啟後歸零。 */
  last_inbound_at: number | null;
  /** 最近一次被拒的原因（不含 token）與時間。 */
  last_reject_reason: string | null;
  last_reject_at: number | null;
  reject_count: number;
  /** 同一個 Bot 下多個專案的白名單都有這個人而被擋下的訊息數（只有連 server 才有；舊版沒有）。 */
  ambiguous_dropped?: number;
}
/** 多 Bot：單一 Bot 的狀態（`intake_teams_bots`）；default 的 id 是 "default"。 */
export interface IntakeTeamsBot extends IntakeTeamsStatus {
  id: string;
  name: string;
  enabled: boolean;
  /** 步驟 3 上次填的安裝包名稱與說明；空字串或沒有（舊版後端）＝沒存過，畫面用預設值。 */
  pkg_name?: string;
  pkg_desc?: string;
}
/** 最近傳訊、但還沒加入白名單的 Teams 使用者；加入白名單用 intakeUpsertSender 帶 address。 */
export interface IntakeTeamsUnknown {
  /** `teams:<aadObjectId>` */
  address: string;
  name: string;
  last_text: string;
  last_at: number;
  /** 哪個 Bot 收到的；舊版後端沒有這個欄位（視為 default）。 */
  bot?: string;
}
export interface IntakeTeamsCredentials {
  appId: string;
  tenantId: string;
  /** 空字串＝不變（畫面不回填已存的 secret）。 */
  secret: string;
  /** 公開網址（https://…）；畫面用它組出訊息端點。 */
  publicUrl: string;
  /** 省略／空字串／"default" ＝ default Bot。 */
  bot?: string;
}
/** 省略 bot ＝ default：不送這個參數，與單 Bot 版的呼叫形狀相同。 */
const botArg = (bot?: string) => (bot ? { bot } : undefined);
export const intakeTeamsStatus = () => invoke<IntakeTeamsStatus>("intake_teams_status");
export const intakeTeamsSetCredentials = (c: IntakeTeamsCredentials) =>
  invoke<void>("intake_teams_set_credentials", { ...botArg(c.bot), appId: c.appId, tenantId: c.tenantId, secret: c.secret, publicUrl: c.publicUrl });
export const intakeTeamsClearCredentials = (bot?: string) => (bot ? invoke<void>("intake_teams_clear_credentials", { bot }) : invoke<void>("intake_teams_clear_credentials"));
/** 全部 Bot（含 default）的狀態。 */
export const intakeTeamsBots = () => invoke<IntakeTeamsBot[]>("intake_teams_bots");
export const intakeTeamsBotAdd = (id: string, name: string) => invoke<void>("intake_teams_bot_add", { id, name });
/** 改名與（或）啟用／停用；沒給的欄位不變。 */
export const intakeTeamsBotRenameEnable = (id: string, name?: string, enabled?: boolean) =>
  invoke<void>("intake_teams_bot_rename_enable", { id, name: name ?? null, enabled: enabled ?? null });
/** 刪除使用中的 Bot 會被後端拒絕，錯誤訊息含專案名稱；default 不可刪。 */
export const intakeTeamsBotRemove = (id: string) => invoke<void>("intake_teams_bot_remove", { id });
/** 記住步驟 3 的安裝包名稱與說明（產生安裝包時呼叫；連 server 只有管理員存得進去，舊 server 會回錯）。省略 bot ＝ default。 */
export const intakeTeamsBotPackage = (name: string, description: string, bot?: string) => invoke<void>("intake_teams_bot_package", { ...botArg(bot), name, description });
/** 只取 token 測試憑證，不送訊息。 */
export const intakeTeamsTest = (bot?: string) =>
  bot ? invoke<{ ok: boolean; message: string }>("intake_teams_test", { bot }) : invoke<{ ok: boolean; message: string }>("intake_teams_test");
export interface IntakeTeamsApprover {
  /** `teams:<aadObjectId>` */
  address: string;
  name: string;
  high_risk?: boolean;
}

export interface IntakeTeamsSeenChannel {
  channel_id: string;
  /** 團隊的 id；預設頻道（「一般」）的 id 跟它一樣。 */
  team_id?: string;
  team_name: string;
  channel_name: string;
  last_at: number;
  /** Bot 最近在這個頻道收到的一句話（讀不到頻道名稱時拿來認頻道）。 */
  last_text?: string;
}

export interface IntakeTeamsPerson {
  aad: string;
  user_id: string;
  name: string;
  personal_conv: string | null;
  last_at: number;
}

/** 核准卡片設定要的清單：這個專案的 Bot 見過的頻道與人，以及最近一次送卡的問題。 */
export interface IntakeTeamsDirectory {
  channels: IntakeTeamsSeenChannel[];
  people: IntakeTeamsPerson[];
  delivery_error: string | null;
}

export const intakeTeamsDirectory = (projectId: string) => invoke<IntakeTeamsDirectory>("intake_teams_directory", { projectId });

export interface IntakeTeamsMember {
  /** 白名單位址 `teams:<aad>`。 */
  address: string;
  name: string;
  guest: boolean;
  /** 已在這個專案的白名單。 */
  added: boolean;
  /** 已在接同一個 Bot 的另一個專案白名單（專案名稱）。 */
  other_project: string | null;
}
export interface IntakeTeamsTeam {
  id: string;
  name: string;
  members: IntakeTeamsMember[];
  truncated: boolean;
  /** 這個團隊讀不到的原因。 */
  error: string | null;
}
/** 專案所用 Bot 見過的 Teams 團隊與成員（即時向 Teams 讀）。 */
export const intakeTeamsMembers = (projectId: string) => invoke<IntakeTeamsTeam[]>("intake_teams_members", { projectId });

export const intakeTeamsUnknown = () => invoke<IntakeTeamsUnknown[]>("intake_teams_unknown");
export const intakeTeamsForgetUnknown = (address: string, bot?: string) => invoke<boolean>("intake_teams_forget_unknown", { address, ...botArg(bot) });
/** Teams 應用程式安裝包（zip）。`icon`：自訂圖示（PNG 位元組），沒給用預設純色圖。 */
export const intakeTeamsManifest = async (nameShort: string, nameFull: string, description: string, icon?: Uint8Array | null, bot?: string) =>
  new Uint8Array(await invoke<number[]>("intake_teams_manifest", { ...botArg(bot), nameShort, nameFull, description, icon: icon ? Array.from(icon) : null }));
// ───────── 服務台問答 → 知識庫資料夾匯出（型別對應 aiterm_intake_core::qa_export）─────────
export type IntakeQaSource = "email" | "telegram" | "web";
export interface IntakeQaExportConfig {
  enabled: boolean;
  interval_minutes: number;
  /** 要匯出的來源。 */
  sources: IntakeQaSource[];
}
export interface IntakeQaSourceCount {
  source: IntakeQaSource;
  /** 符合匯出條件（已回覆結案、有回覆內容、屬於某專案）的題數。 */
  eligible: number;
  exported: number;
}
export interface IntakeQaExportRun {
  last_run_at: number | null;
  last_result: string | null;
  last_error: string | null;
  last_count: number;
}
export interface IntakeQaExportStatus {
  config: IntakeQaExportConfig;
  sources: IntakeQaSourceCount[];
  root: string;
  run: IntakeQaExportRun;
}
export const intakeQaExportStatus = () => invoke<IntakeQaExportStatus>("intake_qa_export_status");
export const intakeQaExportSetConfig = (config: IntakeQaExportConfig) =>
  invoke<IntakeQaExportConfig>("intake_qa_export_set_config", { config });
export const intakeQaExportRun = () => invoke<IntakeQaExportRun>("intake_qa_export_run");
export const intakeQaExportAttach = (projectId: string, internal: boolean) =>
  invoke<{ path: string; added: boolean }>("intake_qa_export_attach", { projectId, internal });

// ───────── LINE 群組 → 知識庫資料夾匯出（型別對應 aiterm_intake_core::line_export）─────────
export interface IntakeLineExportConfig {
  enabled: boolean;
  interval_minutes: number;
  /** 要匯出的群組（`line:<小寫編號>`）。 */
  chats: string[];
}
export interface IntakeLineExportChat {
  chat: string;
  name: string;
  messages: number;
  selected: boolean;
}
export interface IntakeLineExportRun {
  last_run_at: number | null;
  last_result: string | null;
  last_error: string | null;
  last_count: number;
}
export interface IntakeLineExportStatus {
  config: IntakeLineExportConfig;
  chats: IntakeLineExportChat[];
  root: string;
  run: IntakeLineExportRun;
}
export interface IntakeLineImportResult {
  parsed: number;
  added: number;
  skipped: number;
  ignored_system: number;
  days: number;
  first_day: string | null;
  last_day: string | null;
}
export const intakeLineExportStatus = () => invoke<IntakeLineExportStatus>("intake_line_export_status");
export const intakeLineExportSetConfig = (config: IntakeLineExportConfig) =>
  invoke<IntakeLineExportConfig>("intake_line_export_set_config", { config });
export const intakeLineExportImport = (chat: string, text: string) =>
  invoke<IntakeLineImportResult>("intake_line_export_import", { chat, text });
export const intakeLineExportRun = () => invoke<IntakeLineExportRun>("intake_line_export_run");
export const intakeLineExportAttach = (projectId: string, internal: boolean) =>
  invoke<{ path: string; added: boolean }>("intake_line_export_attach", { projectId, internal });

// ───────── Teams 頻道 → 知識庫定期同步（型別對應 aiterm_intake_core::teams_sync）─────────
// 本機：refresh token 存系統鑰匙圈、輸出在 App data 的 teams-kb；連 server 時操作 server 的同步（管理員才能改）。

/** 登入用的 Azure 應用程式註冊（公用用戶端）。 */
export interface IntakeTeamsSyncConfig {
  tenant: string;
  client_id: string;
  /** 登入時一併要 Files.Read.All（下載附件／圖片）；改了要重新登入才生效。 */
  include_files: boolean;
}
export interface IntakeTeamsSyncSource {
  /** 新增時留空，由後端產生。 */
  id: string;
  team_id: string;
  team_name: string;
  channel_id: string;
  channel_name: string;
  /** 輸出子資料夾名（單一層）。 */
  folder: string;
  /** 0＝預設 360；最少 15。 */
  interval_minutes: number;
  enabled: boolean;
  include_attachments: boolean;
}
export interface IntakeTeamsSyncRun {
  last_run_at: number | null;
  /** ok／error／transient／needs_login */
  last_result: string | null;
  last_success_at: number | null;
  threads_written: number;
  threads_unchanged: number;
  attachments_saved: number;
  attachments_failed: number;
  files_permission_missing: boolean;
  error: string | null;
  hint: string | null;
  consecutive_failures: number;
}
export type IntakeTeamsSyncSourceView = IntakeTeamsSyncSource &
  IntakeTeamsSyncRun & {
    /** 輸出資料夾的絕對路徑（連 server 時是 server 上的路徑）。 */
    path: string;
    /** 下次排程（Unix 秒）；停用或未登入時為 null。 */
    next_run_at: number | null;
    running: boolean;
  };
export type IntakeTeamsSyncLoginState = "pending" | "signed_in" | "needs_login" | "declined" | "expired" | "error";
export interface IntakeTeamsSyncLoginStatus {
  state: IntakeTeamsSyncLoginState;
  user_code: string | null;
  verification_uri: string | null;
  /** 代碼到期（Unix 秒）。 */
  expires_at: number | null;
  message: string | null;
  error: string | null;
  error_codes: number[];
  hint: string | null;
  at: number | null;
}
export interface IntakeTeamsSyncDeviceStart {
  user_code: string;
  verification_uri: string;
  expires_in: number;
  interval: number;
  message: string;
}
export interface IntakeTeamsSyncStatus {
  config: IntakeTeamsSyncConfig;
  login: IntakeTeamsSyncLoginStatus;
  /** 輸出根目錄（絕對路徑）。 */
  root: string;
  sources: IntakeTeamsSyncSourceView[];
}
export interface IntakeTeamsSyncTeam {
  team_id: string;
  team_name: string;
  channels: { channel_id: string; channel_name: string }[];
}
export const intakeTeamsSyncStatus = () => invoke<IntakeTeamsSyncStatus>("intake_teams_sync_status");
export const intakeTeamsSyncSetConfig = (config: IntakeTeamsSyncConfig) =>
  invoke<IntakeTeamsSyncConfig>("intake_teams_sync_set_config", { config });
export const intakeTeamsSyncLoginStart = () => invoke<IntakeTeamsSyncDeviceStart>("intake_teams_sync_login_start");
export const intakeTeamsSyncLoginStatus = () => invoke<IntakeTeamsSyncLoginStatus>("intake_teams_sync_login_status");
export const intakeTeamsSyncLogout = () => invoke<void>("intake_teams_sync_logout");
export const intakeTeamsSyncChannels = () => invoke<IntakeTeamsSyncTeam[]>("intake_teams_sync_channels");
export const intakeTeamsSyncSources = () => invoke<IntakeTeamsSyncSourceView[]>("intake_teams_sync_sources");
export const intakeTeamsSyncPutSource = (source: IntakeTeamsSyncSource) =>
  invoke<IntakeTeamsSyncSource>("intake_teams_sync_put_source", { source });
export const intakeTeamsSyncDeleteSource = (id: string) => invoke<void>("intake_teams_sync_delete_source", { id });
export const intakeTeamsSyncRun = (id: string) => invoke<void>("intake_teams_sync_run", { id });
export const intakeTeamsSyncAttach = (id: string, projectId: string, internal: boolean) =>
  invoke<{ path: string; added: boolean }>("intake_teams_sync_attach", { id, projectId, internal });
export const intakeSetConfig = (projectId: string, config: IntakeConfig, telegramDefault: boolean) =>
  invoke<void>("intake_set_config", { projectId, config, telegramDefault });
/** `limit`：只取最新幾筆（不帶就是全部）。 */
export const intakeList = (projectId: string, status?: IntakeStatus, limit?: number) =>
  invoke<IntakeItem[]>("intake_list", { projectId, status: status ?? null, limit: limit ?? null });
/** 一題的完整內容（清單只帶摘要）；已被刪掉時是 null。 */
export const intakeItem = (id: string) => invoke<IntakeItem | null>("intake_item", { id });
/** 題目總數；連到不支援的舊版 server 時是 null。 */
export const intakeCount = (projectId: string, status?: IntakeStatus) =>
  invoke<number | null>("intake_count", { projectId, status: status ?? null });
export const intakeSenders = (projectId: string) => invoke<IntakeSender[]>("intake_senders", { projectId });
/** 設定（或傳空字串清除）白名單項目的備註名稱。 */
export const intakeSetSenderLabel = (projectId: string, address: string, label: string) =>
  invoke<void>("intake_set_sender_label", { projectId, address, label });
export const intakeUpsertSender = (projectId: string, sender: IntakeSender) => invoke<void>("intake_upsert_sender", { projectId, sender });
/** 匯出／匯入白名單用的一列。 */
export interface SenderRow {
  address: string;
  level: Level;
  label: string;
  skip_auth: boolean;
}
export interface SenderImportPreview {
  added: SenderRow[];
  updated: SenderRow[];
  unchanged: number;
  /** 只有「取代」才有：檔案裡沒有、會被刪掉的位址。 */
  removed: string[];
  /** 會放寬權限的位址（外部改內部、略過驗證由關變開、新增就是內部／略過驗證）。 */
  loosened: string[];
  errors: { line: number; reason: string }[];
}
export type SenderFormat = "csv" | "json";
export type SenderImportMode = "merge" | "replace";
/** 匯出白名單；回傳檔案內容的 base64（存檔用 writeBinaryFile）。 */
export const intakeSendersExport = (projectId: string, format: SenderFormat) => invoke<string>("intake_senders_export", { projectId, format });
/** 預覽匯入（不寫入）。`dataBase64` 是檔案內容的 base64。 */
export const intakeSendersImportPreview = (projectId: string, dataBase64: string, mode: SenderImportMode) =>
  invoke<SenderImportPreview>("intake_senders_import_preview", { projectId, dataBase64, mode });
/** 套用匯入；`released` 是因此補開成項目的暫存訊息數。 */
export const intakeSendersImportApply = (projectId: string, dataBase64: string, mode: SenderImportMode, allowLoosen: boolean) =>
  invoke<{ preview: SenderImportPreview; released: number }>("intake_senders_import_apply", { projectId, dataBase64, mode, allowLoosen });
/** 各位址目前暫存幾則（「未加入」清單顯示用）。 */
export const intakeHeldCounts = () => invoke<Record<string, number>>("intake_held_counts");
/** 清掉暫存的白名單外訊息：給位址只清那一位，不給就全清；回傳刪除則數。 */
export const intakeHeldClear = (address?: string) => invoke<number>("intake_held_clear", { address: address ?? null });
export const intakeDeleteSender = (projectId: string, address: string) => invoke<boolean>("intake_delete_sender", { projectId, address });
export const intakeDropped = (projectId: string) => invoke<[string, number][]>("intake_dropped", { projectId });
export const intakeApprove = (id: string) => invoke<boolean>("intake_approve", { id });
export const intakeDelete = (id: string) => invoke<boolean>("intake_delete", { id });
export const intakeReject = (id: string) => invoke<boolean>("intake_reject", { id });
export const intakeUpdateDraft = (id: string, draft: string) => invoke<boolean>("intake_update_draft", { id, draft });
/** force=true：人員明確要求立即用 push 送出（只對 LINE 等待中的回覆有意義）；沒帶就是一般寄出。 */
export const intakeSendReply = (id: string, force?: boolean) => invoke<void>("intake_send_reply", force === true ? { id, force: true } : { id });
/** 登記分頁的結果。db_tools：AITerm 的資料庫工具（aiterm-tools）有沒有帶給這個分頁的 Claude；server_off＝MCP 工具伺服器沒在跑。 */
export interface IntakeTabStartInfo {
  db_tools: "on" | "server_off";
  /** 登記時 Claude 已經在跑：它要重啟才會讀到資料庫工具。 */
  claude_running: boolean;
}
export const intakeTabStart = (tabId: string, projectId: string) => invoke<IntakeTabStartInfo>("intake_tab_start", { tabId, projectId });
/** 把分頁切換到專案的專案目錄；分頁沒閒置在提示字元、路徑無法安全送出或切換失敗時丟出原因。 */
export const intakeTabCd = (tabId: string, projectId: string) => invoke<string>("intake_tab_cd", { tabId, projectId });
export const intakeTabStop = (tabId: string) => invoke<void>("intake_tab_stop", { tabId });
export const intakeTabs = () => invoke<IntakeTab[]>("intake_tabs");

export function onIntakeChanged(cb: () => void): Promise<UnlistenFn> {
  return listen(INTAKE_CHANGED_EVENT, cb);
}

export interface IntakeAttachment {
  id: string;
  item_id: string;
  filename: string;
  path: string;
  mime: string;
  size: number;
}
export const intakeAttachments = (itemId: string) => invoke<IntakeAttachment[]>("intake_attachments", { itemId });
/** 回傳 `data:` URL。 */
/** 純文字附件（log、txt…）的前 64KB，給預覽。 */
export const intakeAttachmentText = (id: string) => invoke<string>("intake_attachment_text", { id });
export const intakeAttachmentData = (id: string) => invoke<string>("intake_attachment_data", { id });

/** 回覆要附的一個檔案。 */
export interface IntakeReplyFile {
  id: string;
  item_id: string;
  origin: "ai" | "staff";
  trusted: boolean;
  display_name: string;
  path: string;
  mime: string;
  size: number;
  /** 有值＝AI 想附但被擋下的原因（沒有檔案）。 */
  rejected: string | null;
  sent_at: number | null;
  /** 已上傳到頻道 SharePoint 的連結。 */
  web_url: string | null;
}
export interface IntakeReplyFilesView {
  /** 這題能不能帶附件（Teams、LINE；舊 server 沒有這個功能時是 false）。 */
  supported: boolean;
  /** Teams 私訊：只能附圖片。 */
  personal: boolean;
  /** 只能附圖片（Teams 私訊、LINE）。只支援 Teams 的舊 server 不會送。 */
  images_only?: boolean;
  max_files?: number;
  files: IntakeReplyFile[];
}
export const intakeReplyFiles = (itemId: string) => invoke<IntakeReplyFilesView>("intake_reply_files", { itemId });
export const intakeReplyFileAdd = (itemId: string, name: string, dataBase64: string) => invoke<void>("intake_reply_file_add", { itemId, name, dataBase64 });
export const intakeReplyFileRemove = (id: string) => invoke<void>("intake_reply_file_remove", { id });
/** 圖片的 `data:` URL。 */
export const intakeReplyFileData = (id: string) => invoke<string>("intake_reply_file_data", { id });

// ───────── 連到 server（Client 模式）─────────

export const INTAKE_REMOTE_EVENT = "intake://remote";

export type IntakeRemoteRole = "member" | "admin";

export interface IntakeRemoteStatus {
  /** 現在連著的是已記錄清單的哪一筆；本機模式為空字串（後端一定會送，型別選填只是讓手寫的測試狀態不必都補）。 */
  id?: string;
  /** 已連到 server（本機的收訊與派送因此停止）。 */
  connected: boolean;
  /** WebSocket 目前連得上；false 代表離線，清單是最後一次的內容。 */
  online: boolean;
  addr: string;
  name: string;
  role: IntakeRemoteRole | null;
  /** 需要使用者處理的原因（已被移除、憑證改變、版本不相容）；正常為 null。 */
  error: string | null;
}

export const intakeRemoteStatus = () => invoke<IntakeRemoteStatus>("intake_remote_status");
/** 用邀請碼配對並連線。 */
export const intakeRemotePair = (addr: string, code: string) => invoke<IntakeRemoteStatus>("intake_remote_pair", { addr, code });
/** 中斷連線並切回本機；記錄與登入資訊保留，之後可以一鍵再連。 */
export const intakeRemoteDisconnect = () => invoke<void>("intake_remote_disconnect");

/** 已記錄的一組 server 連線（沒有 token 與指紋）。 */
export interface IntakeRemoteConnection {
  id: string;
  addr: string;
  name: string;
  role: IntakeRemoteRole;
  /** 現在連著的是不是這一筆。 */
  active: boolean;
}
export const intakeRemoteConnections = () => invoke<IntakeRemoteConnection[]>("intake_remote_connections");
/** 切換到已記錄的另一組；有領來的工作在處理時後端會拒絕。 */
export const intakeRemoteSwitch = (id: string, force = false) => invoke<IntakeRemoteStatus>("intake_remote_switch", { id, force });
/** 後端發現對方連不上時，錯誤字串以這個前綴開頭（後面是原因）；畫面問過使用者再帶 force 重切。 */
export const INTAKE_UNREACHABLE_PREFIX = "UNREACHABLE:";
/** 從記錄刪掉一組（連同它的登入資訊）。 */
export const intakeRemoteForget = (id: string) => invoke<void>("intake_remote_forget", { id });
export function onIntakeRemote(cb: (s: IntakeRemoteStatus) => void): Promise<UnlistenFn> {
  return listen<IntakeRemoteStatus>(INTAKE_REMOTE_EVENT, (e) => cb(e.payload));
}

/** 手動「我來處理」：領 server 上這一題，派進你「收集中」且閒置的分頁。 */
export const intakeRemoteClaim = (itemId: string) => invoke<void>("intake_remote_claim", { itemId });

/** server 的寄信帳號（網頁表單寄驗證碼與回覆用）；密碼不會回傳。 */
export interface IntakeServerMail {
  settings: { smtp_host: string; smtp_port: number; imap_host: string; imap_port: number; username: string; from: string };
  configured: boolean;
}
export const intakeServerMailStatus = () => invoke<IntakeServerMail>("intake_server_mail_status");
/** 把 AITerm 某個郵件帳號的 SMTP 設定與密碼套用到 server（管理員）。 */
export const intakeServerMailApply = (accountId: string) => invoke<void>("intake_server_mail_apply", { accountId });

/** server 的 AI 設定（題目分類與群組「是不是新問題」用）；金鑰不會回傳。 */
export interface IntakeServerAi {
  settings: { provider: string; model: string; base_url: string };
  configured: boolean;
  /** 最近一次實際呼叫的結果（server 重啟後清空）。 */
  health?: { last_ok: number | null; last_ms: number | null; error: string | null };
  /** 訂閱登入狀態：none 沒登入、ok 可用、needs_login 憑證失效要重新登入。 */
  login?: "none" | "ok" | "needs_login";
  login_error?: string | null;
}
export interface IntakeServerAiTest {
  ok: boolean;
  ms: number;
  message: string;
}
/** 畫面上還沒儲存的值也能問；`apiKey` 空白＝用 server 已存的。 */
export const intakeServerAiModels = (provider: string, baseUrl: string, apiKey: string) =>
  invoke<string[]>("intake_server_ai_models", { provider, baseUrl, apiKey });
export const intakeServerAiTest = (provider: string, model: string, baseUrl: string, apiKey: string) =>
  invoke<IntakeServerAiTest>("intake_server_ai_test", { provider, model, baseUrl, apiKey });
export const intakeServerAiStatus = () => invoke<IntakeServerAi>("intake_server_ai_status");
/** `apiKey` 空字串＝不變。 */
export const intakeServerAiApply = (provider: string, model: string, baseUrl: string, apiKey: string) =>
  invoke<void>("intake_server_ai_apply", { provider, model, baseUrl, apiKey });

/** server 的 Telegram 狀態與設定；機器人金鑰不會回傳。 */
export interface IntakeServerTelegram {
  settings: { owner_chat_id: string };
  has_token: boolean;
  listening: boolean;
  /** 有金鑰但沒有專案啟用 Telegram：server 沒在收訊。 */
  idle?: boolean;
  error: string | null;
}
export const intakeServerTelegramStatus = () => invoke<IntakeServerTelegram>("intake_server_telegram_status");
/** `botToken` 空字串＝不變。 */
export const intakeServerTelegramApply = (ownerChatId: string, botToken: string) =>
  invoke<void>("intake_server_telegram_apply", { ownerChatId, botToken });

/** server 管理（只有管理員）：專案。 */
export interface IntakeServerProjectRow {
  id: string;
  name: string;
  work_dir: string;
}
export const intakeServerProjectCreate = (name: string, workDir: string) =>
  invoke<IntakeServerProjectRow>("intake_server_project_create", { name, workDir });
export const intakeServerProjectRename = (projectId: string, name: string) =>
  invoke<void>("intake_server_project_rename", { projectId, name });
export const intakeServerProjectWorkDir = (projectId: string) => invoke<string>("intake_server_project_work_dir", { projectId });
/** 回傳存好了但還不能讓 Agent 開工的原因；null＝可以用。 */
export const intakeServerProjectSetWorkDir = (projectId: string, workDir: string) =>
  invoke<string | null>("intake_server_project_set_work_dir", { projectId, workDir });
/** 該專案的題目會一併消失：呼叫前要先讓使用者確認。 */
export const intakeServerProjectDelete = (projectId: string) => invoke<void>("intake_server_project_delete", { projectId });

/** server 管理：成員。 */
export interface IntakeServerMember {
  id: string;
  name: string;
  role: "admin" | "member";
  created_at: number;
  revoked_at: number | null;
}
export interface IntakeServerInvite {
  code: string;
  expires_at: number;
  /** 目前連線的位址：新成員在「連線」輸入位址與邀請碼。 */
  address: string;
}
export const intakeServerMembers = () => invoke<IntakeServerMember[]>("intake_server_members");
export const intakeServerMemberInvite = (name: string, role: "admin" | "member") =>
  invoke<IntakeServerInvite>("intake_server_member_invite", { name, role });
export const intakeServerMemberRevoke = (id: string) => invoke<void>("intake_server_member_revoke", { id });

/** server 的 Telegram 聊天室偵測：先開偵測窗，再請人對機器人傳訊息，出現的聊天室會列在 `chats`。 */
export interface IntakeServerSeenChat {
  id: number;
  name: string;
  kind: string;
  last_at: number;
}
export interface IntakeServerTelegramChats {
  remaining_secs: number;
  chats: IntakeServerSeenChat[];
}
export const intakeServerTelegramDetect = () => invoke<IntakeServerTelegramChats>("intake_server_telegram_detect");
export const intakeServerTelegramChats = () => invoke<IntakeServerTelegramChats>("intake_server_telegram_chats");

/** 這台電腦上、某個 server 專案的參考資料夾（領取處理時帶給 Claude Code；只存在本機）。 */
export const intakeRemoteRefsGet = (projectId: string) => invoke<IntakeRefFolders>("intake_remote_refs_get", { projectId });
/** 存下並回傳整理過的內容；路徑不是絕對路徑或在這台電腦上找不到會丟錯。 */
export const intakeRemoteRefsSet = (projectId: string, shared: string[], internal: string[]) =>
  invoke<IntakeRefFolders>("intake_remote_refs_set", { projectId, shared, internal });

/** 這位成員為某個 server 看板專案設定的「在我的電腦處理」：用哪個本機專案（卡片放在那裡，在它的資料夾執行）。 */
export interface IntakeBoardMap {
  board_project_id: string;
}
export const intakeBoardMapGet = (serverProjectId: string) => invoke<IntakeBoardMap | null>("intake_board_map_get", { serverProjectId });
export const intakeBoardMapSet = (serverProjectId: string, boardProjectId: string) =>
  invoke<void>("intake_board_map_set", { serverProjectId, boardProjectId });
/** 領取 server 看板上的一張待派送卡片，在自己電腦處理。 */
export const intakeBoardClaim = (cardId: string) => invoke<void>("intake_board_claim", { cardId });
/** 不做了：把領取的卡片放回 server。 */
export const intakeBoardRelease = (cardId: string) => invoke<void>("intake_board_release", { cardId });

/** server 自動處理題目的執行器設定，以及 server 上 claude 能不能用。 */
/** server 的紀錄保留天數；0＝永久保留。 */
export interface IntakeRetention {
  audit_days: number;
  system_days: number;
}
/** 舊版 server 不支援時是 null。 */
export const intakeServerRetentionStatus = () => invoke<IntakeRetention | null>("intake_server_retention_status");
export const intakeServerRetentionApply = (auditDays: number, systemDays: number) =>
  invoke<IntakeRetention>("intake_server_retention_apply", { auditDays, systemDays });

export interface IntakeServerRunner {
  settings: { claude_path: string; max_concurrent: number; timeout_secs: number; max_turns: number };
  availability: { checked: boolean; available: boolean; version?: string | null; error?: string | null; login_needed?: boolean };
  running: number;
}
export const intakeServerRunnerStatus = () => invoke<IntakeServerRunner>("intake_server_runner_status");
export const intakeServerRunnerApply = (claudePath: string, maxConcurrent: number, timeoutSecs: number, maxTurns: number) =>
  invoke<IntakeServerRunner>("intake_server_runner_apply", { claudePath, maxConcurrent, timeoutSecs, maxTurns });
/** 核准（合併進專案）或駁回 server 自動處理的改動（管理員）。 */
export const intakeRemoteMerge = (itemId: string, approve: boolean) => invoke<void>("intake_remote_merge", { itemId, approve });

/** 為 server 登入訂閱：開瀏覽器走授權，回傳授權網址（瀏覽器沒開時讓使用者自己開）。 */
export const intakeServerAiLoginStart = (provider: string) => invoke<string>("intake_server_ai_login_start", { provider });
/** 貼回授權碼（或完整回呼網址）完成登入；憑證只交給 server，不存進這台電腦。 */
export const intakeServerAiLoginComplete = (provider: string, codeAndState: string) =>
  invoke<void>("intake_server_ai_login_complete", { provider, codeAndState });
/** ChatGPT／Gemini 訂閱：開瀏覽器授權，由本機回呼完成；等到使用者在瀏覽器完成（最久 2 分鐘）才回傳。 */
export const intakeServerAiLoginBrowser = (provider: string) => invoke<void>("intake_server_ai_login_browser", { provider });
export const intakeServerAiLogout = () => invoke<void>("intake_server_ai_logout");

/** 問題處理可附掛的第三方 MCP 伺服器。清單不含任何祕密值：只回哪些鍵「已設定」。 */
export type IntakeMcpTransport = "stdio" | "http" | "sse";
export interface IntakeMcpToolLimit {
  mode: "all" | "allow" | "deny";
  names: string[];
}
export interface IntakeMcpServerDef {
  id: string;
  name: string;
  enabled: boolean;
  transport: IntakeMcpTransport;
  command: string;
  args: string[];
  env_keys: string[];
  url: string;
  header_keys: string[];
  tools: IntakeMcpToolLimit;
}
export interface IntakeMcpServer extends IntakeMcpServerDef {
  env_set: Record<string, boolean>;
  header_set: Record<string, boolean>;
}
/** 連 server 時是 server 的清單；本機模式是「設定 → MCP 伺服器」那份。 */
export const intakeMcpServers = () => invoke<IntakeMcpServer[]>("intake_mcp_servers");
/** 只在連 server 時可用（管理員）；本機模式會回錯。 */
export const intakeMcpServerUpsert = (def: IntakeMcpServerDef, create: boolean) => invoke<IntakeMcpServer>("intake_mcp_server_upsert", { def, create });
/** 會一併從所有專案的勾選移除：呼叫前要先讓使用者確認。 */
export const intakeMcpServerRemove = (id: string) => invoke<void>("intake_mcp_server_remove", { id });
/** 設定 env／標頭祕密；空字串＝清除該鍵。祕密只往 server 送，不會回傳。 */
export const intakeMcpServerSecrets = (id: string, env: Record<string, string>, header: Record<string, string>) =>
  invoke<IntakeMcpServer>("intake_mcp_server_secrets", { id, env, header });
