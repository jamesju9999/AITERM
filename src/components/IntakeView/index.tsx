import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  intakeMcpServers,
  type IntakeMcpServer,
  intakeAdoptLegacy,
  intakeCheckFolders,
  intakeApprove,
  intakeAssign,
  intakeCopyLegacyConfig,
  intakeAttachmentData,
  intakeAttachmentText,
  intakeAttachments,
  intakeDelete,
  intakeDeleteSender,
  intakeDropped,
  intakeGetConfig,
  intakeLineChannelAdd,
  intakeLineChannelRemove,
  intakeLineChannelRename,
  intakeLineChannelSetEnabled,
  intakeLineClearCredentials,
  intakeLineTestCredentials,
  intakeLineImageTest,
  intakeLineForgetUnknown,
  intakeHeldCounts,
  intakeLineUnknown,
  intakeLineSetCredentials,
  intakeLineStatus,
  intakeServerAiApply,
  intakeServerAiLoginComplete,
  intakeServerAiLoginStart,
  intakeServerRunnerStatus,
  intakeServerRunnerApply,
  intakeServerRetentionStatus,
  intakeServerRetentionApply,
  intakeRemoteMerge,
  intakeRemoteRefsGet,
  intakeRemoteRefsSet,
  intakeServerAiLoginBrowser,
  intakeServerAiLogout,
  intakeServerAiModels,
  intakeServerAiTest,
  intakeServerAiStatus,
  intakeServerTelegramApply,
  intakeServerTelegramStatus,
  intakeServerMailApply,
  intakeServerMailStatus,
  intakeList,
  intakeCount,
  intakeItem,
  intakeProjects,
  intakeRefresh,
  intakeRemoteClaim,
  intakeReject,
  intakeSendReply,
  intakeSenders,
  intakeSetSenderLabel,
  intakeSetConfig,
  intakeTeamsBots,
  intakeTeamsForgetUnknown,
  intakeTeamsUnknown,
  intakeUpdateDraft,
  intakeUpsertSender,
  type IntakeTeamsBot,
  type IntakeTeamsUnknown,
  type IntakeAttachment,
  type IntakeChannelHandling,
  type IntakeRefFolders,
  type IntakeFolderCheck,
  type IntakeConfig,
  type IntakeServerRoute,
  type IntakeLineStatus,
  type IntakeLineOutboxEntry,
  type IntakeLineChannel,
  type IntakeLineUsage,
  type IntakeLineTopChat,
  type IntakeLineUnknown,
  type IntakeItem,
  type IntakeProject,
  type IntakeSender,
  type IntakeStatus,
  type Level,
} from "../../ipc/intake";
import { MailIcon } from "../Icons";
import type { IntakeRemoteStatus, IntakeServerAi, IntakeServerAiTest, IntakeServerMail, IntakeServerRunner, IntakeServerTelegram, IntakeRetention } from "../../ipc/intake";
import { MarkdownText } from "../../lib/markdown";
import { useLocation, useNavigate } from "react-router-dom";
import { suggestChannelId } from "./lineChannelId";
import { mailListAccounts, type MailAccount } from "../../ipc/mail";
import { systemsList, type SystemConnection } from "../../ipc/systems";
import { listServerSystems, type ServerSystem } from "../../ipc/serverSystems";
import { listServerDbConns, type ServerDbConn } from "../../ipc/serverDb";
import { ServerDbSharePanel } from "../ServerDbShare";
import { SenderTransfer } from "./SenderTransfer";
import { TeamsMemberPicker } from "./TeamsMemberPicker";
import { ServerDbConns } from "./ServerDbConns";
import { McpServersCard } from "./McpServersCard";
import { useIntakeChanged } from "../../hooks/useIntakeChanged";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { useLocale } from "../../contexts/LocaleContext";
import { ServerProjectsCard } from "./ServerProjectsCard";
import { ServerMembersCard } from "./ServerMembersCard";
import { TelegramDetect } from "./TelegramDetect";
import { TeamsApprovalSettings } from "./TeamsApprovalSettings";
import { ReplyFiles } from "./ReplyFiles";
import { TeamsBotCard } from "./TeamsBotCard";
import { AutoSetup } from "./AutoSetup";
import { TeamsSyncCard } from "./TeamsSyncCard";
import { LineExportCard } from "./LineExportCard";
import { QaExportCard } from "./QaExportCard";
import { displayAddress, validAddress } from "../../lib/intakeAddress";
import { flowSteps } from "../../lib/intakeFlow";
import "./index.css";

const PROJECT_KEY = "aiterm.intake.project";
/** 清單一頁幾筆：題目再多，打開清單也只讀這麼多。 */
const LIST_PAGE = 200;

function savedProject(): string | null {
  try {
    return localStorage.getItem(PROJECT_KEY);
  } catch {
    return null;
  }
}

const STATUSES: IntakeStatus[] = ["pending", "queued", "running", "on_board", "draft", "done", "rejected"];

/** 題目來源（`item.source`）在畫面上的管道名稱。 */
function channelName(source: string, t: ReturnType<typeof useLocale>["t"]): string {
  switch (source) {
    case "email": return t.intake_sec_mailbox;
    case "telegram": return t.intake_sec_telegram;
    case "line": return t.intake_sec_line;
    case "teams": return t.intake_sec_teams;
    case "web": return t.intake_sec_web;
    default: return source;
  }
}

function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export function IntakeView() {
  const { t } = useLocale();
  const [projects, setProjects] = useState<IntakeProject[]>([]);
  const [unassigned, setUnassigned] = useState(0);
  const [legacySettings, setLegacySettings] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [choice, setChoice] = useState<string | null>(savedProject);
  const [items, setItems] = useState<IntakeItem[]>([]);
  // 清單一次只載入最新的幾筆；按「載入更多」再加一頁。total 是全部有幾題（舊版 server 不知道時是 null）。
  // 換專案或篩選就回到第一頁：記住頁數是給哪個清單的，對不上就用第一頁。
  const [page, setPage] = useState({ key: "", limit: LIST_PAGE });
  const [total, setTotal] = useState<number | null>(null);
  const [outbox, setOutbox] = useState<IntakeLineOutboxEntry[]>([]);
  const [filter, setFilter] = useState<IntakeStatus | "all">("all");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  /** 按「重新載入」就加一：設定頁據此重抓「未加入」清單。 */
  const [reloadTick, setReloadTick] = useState(0);
  const [refreshMsg, setRefreshMsg] = useState<string | null>(null);
  const remote = useIntakeRemote();
  // 連線對象一換（連上、換 server、斷線回本機），上一個連線留下的錯誤就不再適用，不能一直掛在畫面上。
  const remoteKey = `${remote.connected ? "1" : "0"}:${remote.id ?? ""}`;
  const [seenRemoteKey, setSeenRemoteKey] = useState(remoteKey);
  if (seenRemoteKey !== remoteKey) {
    setSeenRemoteKey(remoteKey);
    setError(null);
  }
  const navigate = useNavigate();
  // 從「設定 → 訊息平台」跳過來設定機器人：打開設定頁的那個管道，然後清掉，免得下次開分頁又跳一次。
  const location = useLocation();
  const wanted = (location.state as { intakeChannel?: ChanTab } | null)?.intakeChannel;
  const [jump, setJump] = useState<Jump | null>(null);
  if (wanted && jump?.key !== location.key) {
    setJump({ channel: wanted, key: location.key });
    setShowSettings(true);
  }
  useEffect(() => {
    if (wanted) navigate("/", { replace: true, state: null });
  }, [wanted, navigate]);

  // 載入失敗留下的錯誤，等之後載入成功（例如重新配對後）就收掉；使用者操作的錯誤不受影響。
  const loadError = useRef<string | null>(null);
  const loadFailed = useCallback((e: unknown) => {
    loadError.current = errText(e);
    setError(loadError.current);
  }, []);
  const loadOk = useCallback(() => {
    const stale = loadError.current;
    loadError.current = null;
    if (stale) setError((cur) => (cur === stale ? null : cur));
  }, []);

  const loadProjects = useCallback(() => {
    intakeProjects()
      .then((v) => {
        setProjects(v.projects);
        setUnassigned(v.unassigned);
        setLegacySettings(v.legacy_settings);
        setLoaded(true);
        loadOk();
      })
      .catch(loadFailed);
  }, [loadFailed, loadOk]);

  // 選到的專案不存在（被移除、第一次使用）就用第一個專案；「未歸屬」只有在使用者自己選、且還有舊資料時才看。
  const known = choice !== null && (projects.some((p) => p.id === choice) || (choice === "" && unassigned > 0));
  const projectId = known ? choice : (projects[0]?.id ?? "");

  useEffect(() => {
    if (!loaded) return;
    try {
      localStorage.setItem(PROJECT_KEY, projectId);
    } catch {
      /* 沒有儲存空間也能用 */
    }
  }, [loaded, projectId]);

  const pageKey = `${projectId}\n${filter}`;
  const limit = page.key === pageKey ? page.limit : LIST_PAGE;

  const reload = useCallback(() => {
    loadProjects();
    const status = filter === "all" ? undefined : filter;
    intakeCount(projectId, status)
      .then((n) => setTotal(n ?? null))
      .catch(() => setTotal(null));
    intakeList(projectId, status, limit)
      .then((v) => {
        setItems(v);
        loadOk();
        // 只有有待寄出草稿時才需要知道哪些在等 LINE 免費送達。
        if (v.some((i) => i.status === "draft")) {
          intakeLineStatus().then((s) => setOutbox((s.line_channels?.length ? s.line_channels.flatMap((c) => c.outbox ?? []) : s.outbox) ?? [])).catch(() => setOutbox([]));
        } else {
          setOutbox([]);
        }
      })
      .catch(loadFailed);
  }, [filter, projectId, limit, loadProjects, loadFailed, loadOk]);

  useEffect(reload, [reload]);
  useIntakeChanged(reload);

  const selected = items.find((i) => i.id === selectedId) ?? null;
  // 清單只帶摘要（長內文、草稿被截短）：點開的那題另外讀完整內容，讀到才顯示，
  // 免得草稿編輯框拿截短的內容當初始值、存回去就少了一截。清單每次重新載入也跟著重讀。
  const [full, setFull] = useState<IntakeItem | null>(null);
  useEffect(() => {
    if (!selected) return;
    let live = true;
    intakeItem(selected.id)
      .then((v) => live && setFull(v))
      .catch(() => live && setFull(null));
    return () => {
      live = false;
    };
  }, [selected]);
  const detail = selected && full?.id === selected.id ? full : null;
  const current = projects.find((p) => p.id === projectId) ?? null;
  const inUnassigned = projectId === "" && unassigned > 0;

  /** 重新載入清單，並立刻去這個專案的信箱收一次信。 */
  async function refresh() {
    if (refreshing) return;
    setRefreshing(true);
    setRefreshMsg(null);
    setError(null);
    try {
      const r = await intakeRefresh(projectId);
      if (r.error) setError(r.error);
      setRefreshMsg(
        !r.polled ? t.intake_refresh_reloaded : r.new_items > 0 ? t.intake_refresh_new.replace("{n}", String(r.new_items)) : r.ok ? t.intake_refresh_none : null,
      );
    } catch (e) {
      setError(errText(e));
    } finally {
      setRefreshing(false);
      reload();
    }
  }

  async function run(fn: () => Promise<unknown>) {
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(errText(e));
    }
    reload();
  }

  const noProject = loaded && projects.length === 0 && unassigned === 0;

  return (
    <div className="intake">
      <div className="intake__bar">
        <h2 className="intake__title"><MailIcon size={20} className="intake__title-icon" />{t.intake_tab}</h2>
        <select
          aria-label={t.intake_project_label}
          className="intake__project-select"
          value={projectId}
          onChange={(e) => {
            setChoice(e.target.value);
            setSelectedId(null);
            setShowSettings(false);
            setError(null);
          }}
        >
          {projects.map((p) => (
            <option key={p.id} value={p.id}>{p.name}{p.open_count > 0 ? ` (${p.open_count})` : ""}</option>
          ))}
          {unassigned > 0 && <option value="">{t.intake_unassigned} ({unassigned})</option>}
        </select>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" title={t.intake_reload_projects} aria-label={t.intake_reload_projects} onClick={() => { setReloadTick((n) => n + 1); reload(); }}>
          <span aria-hidden="true">⟳</span>
        </button>
        {!inUnassigned && !noProject && (
          <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-pressed={showSettings} onClick={() => setShowSettings((v) => !v)}>
            {showSettings ? t.intake_settings_back : t.intake_settings}
          </button>
        )}
        {/* 連線是整個 AITerm 共用的，設定頁才是正主；這裡只是捷徑。 */}
        <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => navigate("/settings", { state: { tab: "sharedServer" } })}>
          {t.intake_conn_button}
        </button>
      </div>
      {remote.connected && !(showSettings && !inUnassigned && !noProject) && (
        <div className={`intake__remote ${remote.online && !remote.error ? "" : "intake__remote--off"}`} role="status">
          {t.intake_conn_banner}：{remote.addr}（{remote.name}）{remote.online ? "" : ` — ${t.intake_conn_offline}`}
        </div>
      )}
      {error && <div className="intake__error" role="alert">{error}</div>}

      {noProject ? (
        <p className="intake__empty">{t.intake_no_projects}</p>
      ) : showSettings && !inUnassigned ? (
        <SettingsPanel key={projectId} jump={jump} reloadTick={reloadTick} projectId={projectId} projectName={current?.name ?? ""} legacySettings={legacySettings} remote={remote} onError={setError} onProjectsChanged={loadProjects} />
      ) : (
        <>
          {inUnassigned && <AdoptBar projects={projects} run={run} />}
          <div className="intake__body">
            <div className="intake__listpane">
            <div className="intake__listhead">
              <span className="intake__listtitle">
                {total !== null && total > items.length
                  ? t.intake_list_title_partial.replace("{shown}", String(items.length)).replace("{n}", String(total))
                  : t.intake_list_title.replace("{n}", String(total ?? items.length))}
              </span>
              {refreshMsg && !refreshing && <span className="intake__refresh-msg" role="status">{refreshMsg}</span>}
              <button
                type="button"
                className={`intake__refresh ${refreshing ? "intake__refresh--busy" : ""}`}
                title={refreshing ? t.intake_refreshing : t.intake_refresh}
                aria-label={t.intake_refresh}
                disabled={refreshing}
                onClick={() => void refresh()}
              >
                <span className="intake__refresh-icon" aria-hidden="true">⟳</span>
              </button>
              <select
                aria-label={t.intake_filter_label}
                value={filter}
                onChange={(e) => setFilter(e.target.value as IntakeStatus | "all")}
              >
                <option value="all">{t.intake_filter_all}</option>
                {STATUSES.map((s) => (
                  <option key={s} value={s}>
                    {s === "on_board" ? t.intake_filter_on_card : t[`intake_status_${s}` as const]}
                  </option>
                ))}
                    </select>
            </div>
            <ul className="intake__list" aria-label={t.intake_tab}>
              {items.length === 0 && <li className="intake__empty">{t.intake_empty}</li>}
              {items.map((i) => (
                <li key={i.id} className="intake__li">
                  <button
                    className={`intake__row ${i.id === selectedId ? "intake__row--active" : ""}`}
                    onClick={() => setSelectedId(i.id)}
                  >
                    <span className="intake__rowtop">
                      <span className="intake__rowbadges">
                        <span className={`intake__badge intake__badge--${i.status}`}>{i.status === "on_board" && i.route_kind?.startsWith("canvas") ? t.intake_status_on_canvas : t[`intake_status_${i.status}` as const]}</span>
                        <span className="intake__badge intake__badge--channel" title={t.intake_channel}>{channelName(i.source, t)}</span>
                      </span>
                      <time className="intake__time" dateTime={new Date(i.created_at * 1000).toISOString()}>{formatTime(i.created_at)}</time>
                    </span>
                    {i.status === "draft" && outboxNote(outbox.find((o) => o.item_id === i.id), t) && (
                      <span className="intake__meta intake__warn">{outboxNote(outbox.find((o) => o.item_id === i.id), t)}</span>
                    )}
                    <span className="intake__subject">{i.subject || t.intake_no_subject}</span>
                    <span className="intake__sender">{t.intake_asker}：{i.sender_name ? `${i.sender_name} <${displayAddress(i.sender)}>` : displayAddress(i.sender)} · {i.sender_level === "internal" ? t.intake_level_internal : t.intake_level_external}</span>
                  </button>
                  <DeleteButton item={i} run={run} variant="row" />
                </li>
              ))}
              {(total !== null ? items.length < total : items.length >= limit) && (
                <li className="intake__li intake__loadmore">
                  <button type="button" className="intake__more-btn" onClick={() => setPage({ key: pageKey, limit: limit + LIST_PAGE })}>
                    {t.intake_load_more}
                  </button>
                </li>
              )}
            </ul>
            </div>
            <div className="intake__detail">
              {detail ? (
                <Detail key={detail.id} item={detail} run={run} projects={projects} remote={remote} outbox={outbox.find((o) => o.item_id === detail.id)} />
              ) : selected ? (
                <p className="intake__empty">{t.intake_loading_item}</p>
              ) : (
                <p className="intake__empty">{t.intake_pick}</p>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  );
}

/** 「未歸屬」檢視上方：把舊資料一次歸給某個專案。 */
function AdoptBar({ projects, run }: { projects: IntakeProject[]; run: (fn: () => Promise<unknown>) => Promise<void> }) {
  const { t } = useLocale();
  const [target, setTarget] = useState("");
  return (
    <div className="intake__banner intake__adopt">
      <span>{t.intake_adopt_hint}</span>
      <select aria-label={t.intake_assign_pick} value={target} onChange={(e) => setTarget(e.target.value)}>
        <option value="">{t.intake_assign_pick}</option>
        {projects.map((p) => (
          <option key={p.id} value={p.id}>{p.name}</option>
        ))}
      </select>
      <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!target} onClick={() => void run(() => intakeAdoptLegacy(target))}>
        {t.intake_adopt_all}
      </button>
    </div>
  );
}

function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** 非圖片附件：檔名、大小、複製路徑（貼給別的工具用）；純文字另有預覽。 */
function FileRow({ att }: { att: IntakeAttachment }) {
  const { t } = useLocale();
  const [preview, setPreview] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const isText = att.mime === "text/plain";

  async function togglePreview() {
    if (open) return setOpen(false);
    setOpen(true);
    if (preview === null) {
      try {
        setPreview(await intakeAttachmentText(att.id));
      } catch {
        setPreview("");
        setMsg(t.intake_file_preview_failed);
      }
    }
  }

  async function copyPath() {
    try {
      await navigator.clipboard.writeText(att.path);
      setMsg(t.intake_file_copied);
    } catch {
      setMsg(att.path);
    }
  }

  return (
    <li className="intake__file">
      <div className="intake__file-row">
        <span className="intake__file-icon" aria-hidden>📄</span>
        <span className="intake__file-name" title={att.path}>{att.filename}</span>
        <span className="intake__meta">{formatSize(att.size)}</span>
        {msg && <span className="intake__meta">{msg}</span>}
        <span className="intake__file-actions">
          {isText && (
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void togglePreview()}>
              {open ? t.intake_file_hide : t.intake_file_preview}
            </button>
          )}
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void copyPath()}>
            {t.intake_file_copy_path}
          </button>
        </span>
      </div>
      {open && preview !== null && <pre className="intake__file-preview">{preview}</pre>}
    </li>
  );
}

/** 原信的其他收件人與副本：回信會一併寄給他們（自己與提問者除外，實際名單在寄出時才算）。 */
function Recipients({ item }: { item: IntakeItem }) {
  const { t } = useLocale();
  const lines = (v: string | null) => (v ?? "").split("\n").filter(Boolean);
  const others = lines(item.to_addrs).filter((a) => a.toLowerCase() !== item.sender.toLowerCase());
  const cc = lines(item.cc_addrs);
  if (item.source !== "email" || (others.length === 0 && cc.length === 0)) return null;
  return (
    <p className="intake__meta intake__recipients">
      {t.intake_reply_all}：{others.join("、")}
      {cc.length > 0 && `${others.length > 0 ? "；" : ""}${t.intake_reply_cc}：${cc.join("、")}`}
    </p>
  );
}

function Attachments({ itemId }: { itemId: string }) {
  const { t } = useLocale();
  const [atts, setAtts] = useState<IntakeAttachment[]>([]);
  const [urls, setUrls] = useState<Record<string, string>>({});
  const [failed, setFailed] = useState<Record<string, true>>({});
  const [zoomId, setZoomId] = useState<string | null>(null);

  useEffect(() => {
    if (!zoomId) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setZoomId(null);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [zoomId]);

  useEffect(() => {
    let alive = true;
    intakeAttachments(itemId)
      .then(async (list) => {
        if (!alive) return;
        setAtts(list);
        // 只有圖片需要載入內容做縮圖；其他檔案列出檔名與大小，純文字另外提供預覽。
        for (const a of list.filter((x) => x.mime.startsWith("image/"))) {
          intakeAttachmentData(a.id)
            .then((u) => alive && setUrls((m) => ({ ...m, [a.id]: u })))
            .catch(() => alive && setFailed((m) => ({ ...m, [a.id]: true })));
        }
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [itemId]);

  if (atts.length === 0) return null;
  const images = atts.filter((a) => a.mime.startsWith("image/"));
  const files = atts.filter((a) => !a.mime.startsWith("image/"));
  return (
    <section>
      <h4 className="intake__block-title">{t.intake_attachments.replace("{n}", String(atts.length))}</h4>
      {images.length > 0 && (
      <div className="intake__images">
        {images.map((a) =>
          urls[a.id] ? (
            <button key={a.id} type="button" className="intake__thumb-btn" title={a.filename} onClick={() => setZoomId(a.id)}>
              <img src={urls[a.id]} alt={a.filename} className="intake__thumb" />
            </button>
          ) : (
            <span key={a.id} className="intake__thumb intake__thumb--empty">
              {failed[a.id] ? t.intake_attachment_failed : a.filename}
            </span>
          ),
        )}
      </div>
      )}
      {files.length > 0 && (
        <ul className="intake__files">
          {files.map((a) => (
            <FileRow key={a.id} att={a} />
          ))}
        </ul>
      )}
      {zoomId && urls[zoomId] && (
        <div className="intake__lightbox" role="dialog" aria-label={atts.find((a) => a.id === zoomId)?.filename} onClick={() => setZoomId(null)}>
          <button type="button" className="intake__lightbox-close" aria-label={t.intake_image_close} onClick={() => setZoomId(null)}>✕</button>
          <img src={urls[zoomId]} alt={atts.find((a) => a.id === zoomId)?.filename ?? ""} className="intake__lightbox-img" onClick={(e) => e.stopPropagation()} />
        </div>
      )}
    </section>
  );
}

function formatTime(sec: number): string {
  return new Date(sec * 1000).toLocaleString(undefined, { year: "numeric", month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

/** 二次確認的刪除鈕（Tauri 視窗裡 window.confirm 不可靠）。處理中的不能刪。 */
function DeleteButton({ item, run, variant }: { item: IntakeItem; run: (fn: () => Promise<unknown>) => Promise<void>; variant: "row" | "pane" }) {
  const { t } = useLocale();
  const [armed, setArmed] = useState(false);
  if (item.status === "running") return null;
  return (
    <button
      type="button"
      className={`intake__del intake__del--${variant} ${armed ? "intake__del--armed" : ""}`}
      title={t.intake_action_delete}
      aria-label={t.intake_action_delete}
      onClick={(e) => {
        e.stopPropagation();
        if (armed) void run(() => intakeDelete(item.id));
        else setArmed(true);
      }}
      onBlur={() => setArmed(false)}
    >
      {armed ? t.intake_action_delete_confirm : variant === "row" ? "✕" : t.intake_action_delete}
    </button>
  );
}

function FlowBar({ item }: { item: IntakeItem }) {
  const { t } = useLocale();
  const steps = flowSteps(item);
  return (
    <ol className="intake__flow" aria-label={t.intake_flow_label}>
      {steps.map((s, i) => (
        <li
          key={s.key}
          className={`intake__flow-step intake__flow-step--${s.state}`}
          aria-current={s.state === "current" ? "step" : undefined}
          tabIndex={0}
        >
          <span className="intake__flow-tip" role="tooltip">
            <strong>{t[`intake_flow_${s.key}` as const]}</strong>
            <span>{t[`intake_flow_desc_${s.key}` as const]}</span>
            <em className={`intake__flow-tip-state intake__flow-tip-state--${s.state}`}>{t[`intake_flow_state_${s.state}` as const]}</em>
          </span>
          <span className="intake__flow-dot">{s.state === "done" ? "✓" : s.state === "failed" ? "!" : s.state === "skipped" ? "–" : i + 1}</span>
          <span className="intake__flow-label">{t[`intake_flow_${s.key}` as const]}</span>
        </li>
      ))}
    </ol>
  );
}

/** 等待送達的回覆在畫面上的說明；不在 outbox 內就沒有。 */
function outboxNote(o: IntakeLineOutboxEntry | undefined, t: ReturnType<typeof useLocale>["t"]): string | null {
  if (!o) return null;
  return o.state === "needs_staff"
    ? t.intake_line_outbox_needs_staff.replace("{note}", o.note)
    : t.intake_line_outbox_waiting.replace("{n}", String(Math.floor(o.waited_secs / 60)));
}

function Detail({ item, run, projects, remote, outbox }: { item: IntakeItem; run: (fn: () => Promise<unknown>) => Promise<void>; projects: IntakeProject[]; remote: IntakeRemoteStatus; outbox?: IntakeLineOutboxEntry }) {
  const { t } = useLocale();
  const [draft, setDraft] = useState(item.reply_draft ?? "");
  const [preview, setPreview] = useState(false);
  const [pushArmed, setPushArmed] = useState(false);
  // 附件還在上傳、或正在寄送（頻道檔案要先傳到 SharePoint，可能要一段時間）時不能再按寄出。
  const [filesBusy, setFilesBusy] = useState(false);
  const [sending, setSending] = useState(false);
  const [assignTo, setAssignTo] = useState("");
  const hasReply = (item.status === "draft" || item.status === "done") && item.reply_draft !== null;
  // 沒有任何可按的按鈕（例如已完成的題目）就不顯示底部操作列，回覆卡片可以一路貼到面板底部。
  const hasActions = item.status === "pending" || item.status === "queued" || (item.status === "draft" && hasReply) || item.project_id === "";
  return (
    <div className="intake__pane">
      <div className="intake__pane-top">
        <DeleteButton item={item} run={run} variant="pane" />
        <FlowBar item={item} />
      </div>
      <header className="intake__head">
        <h3>{item.subject || t.intake_no_subject}</h3>
        <div className="intake__chips">
          <span className="intake__asker">
            <span className="intake__asker-label">{t.intake_asker}</span>
            {item.sender_name && <strong>{item.sender_name}</strong>}
            {item.sender_name ? <span className="intake__meta">{item.sender}</span> : <strong>{item.sender}</strong>}
          </span>
          <span className={`intake__level intake__level--${item.sender_level}`}>
            {item.sender_level === "internal" ? t.intake_level_internal : t.intake_level_external}
          </span>
          <span className="intake__chip" title={t.intake_channel}>{channelName(item.source, t)}</span>
          {item.kind && <span className="intake__chip">{item.kind === "code_change" ? t.intake_kind_code_change : t.intake_kind_question}</span>}
          {item.claimed_by && (item.status === "running" || item.status === "draft" || item.status === "done") && (
            <span className="intake__chip intake__chip--claim" title={t.intake_claim_who_tip}>
              {item.status === "running" ? t.intake_claim_running.replace("{name}", item.claimed_by) : t.intake_claim_handled.replace("{name}", item.claimed_by)}
            </span>
          )}
          <span className="intake__meta">{new Date(item.created_at * 1000).toLocaleString()}</span>
        </div>
      </header>
      {item.error && <div className="intake__banner">{item.error}</div>}
      {item.status === "draft" && outboxNote(outbox, t) && <div className="intake__banner">{outboxNote(outbox, t)}</div>}
      {item.status === "draft" && outbox?.state === "waiting" && <div className="intake__meta">{t.intake_line_outbox_waiting_hint}</div>}
      {item.status === "draft" && outbox?.state === "waiting" && outbox.queued_at ? (
        <div className="intake__meta">{t.intake_line_outbox_latency.replace("{n}", String(Math.max(0, outbox.queued_at - item.created_at)))}</div>
      ) : null}
      {item.board_task_id && <div className="intake__meta">{item.route_kind?.startsWith("canvas") ? t.intake_on_canvas_note : t.intake_on_board_note}（{item.board_task_id.slice(0, 8)}）</div>}
      <Recipients item={item} />

      <section className="intake__block">
        <h4 className="intake__block-title">{t.intake_block_question}</h4>
        <pre className="intake__text">{item.body}</pre>
        <Attachments itemId={item.id} />
      </section>

      {item.verification && (
        <section className="intake__block">
          <h4 className={`intake__block-title ${item.verified ? "intake__ok" : "intake__error"}`}>
            {item.verified ? t.intake_verify_passed : t.intake_verify_failed}
          </h4>
          <pre className="intake__text">{item.verification}</pre>
        </section>
      )}

      {item.branch && item.merge_state && (
        <section className="intake__block" aria-label={t.intake_merge_title}>
          <h4 className="intake__block-title">{t.intake_merge_title}</h4>
          {item.merge_state === "pending" || item.merge_state === "merging" ? (
            <>
              <p className="intake__meta">{t.intake_merge_pending.replace("{branch}", item.branch)}</p>
              {remote.connected && remote.role === "admin" && (
                <div className="intake__actions">
                  <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={item.merge_state === "merging"} onClick={() => void run(() => intakeRemoteMerge(item.id, true))}>
                    {item.merge_state === "merging" ? t.intake_merge_merging : t.intake_merge_approve}
                  </button>
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={item.merge_state === "merging"} onClick={() => void run(() => intakeRemoteMerge(item.id, false))}>
                    {t.intake_merge_reject}
                  </button>
                </div>
              )}
            </>
          ) : (
            <p className="intake__meta">{item.merge_state === "merged" ? t.intake_merge_merged : t.intake_merge_rejected}</p>
          )}
        </section>
      )}

      {hasReply && (
        <section className="intake__block intake__block--grow">
          <div className="intake__block-head">
            <h4 className="intake__block-title">{t.intake_reply}</h4>
            {item.status === "draft" && (
              <div className="intake__seg" role="group">
                <button type="button" className={!preview ? "is-on" : ""} onClick={() => setPreview(false)}>{t.intake_edit}</button>
                <button type="button" className={preview ? "is-on" : ""} onClick={() => setPreview(true)}>{t.intake_preview}</button>
              </div>
            )}
          </div>
          {item.status === "done" || preview ? (
            <div className={item.status === "done" ? "intake__md" : "intake__md intake__md--box"}><MarkdownText text={item.status === "done" ? item.reply_draft ?? "" : draft} /></div>
          ) : (
            <textarea className="intake__draft" value={draft} onChange={(e) => setDraft(e.target.value)} rows={10} />
          )}
        </section>
      )}
      {hasReply && (item.source === "teams" || item.source === "line") && <ReplyFiles itemId={item.id} source={item.source} editable={item.status === "draft" && !sending} refreshKey={`${item.status}:${item.updated_at}`} onBusy={setFilesBusy} />}

      {hasActions && (
      <footer className="intake__footer">
        {item.project_id === "" && (
          <>
            <select aria-label={t.intake_assign_pick} value={assignTo} onChange={(e) => setAssignTo(e.target.value)}>
              <option value="">{t.intake_assign_pick}</option>
              {projects.map((p) => (
                <option key={p.id} value={p.id}>{p.name}</option>
              ))}
            </select>
            <button className="aiterm-btn aiterm-btn--secondary" disabled={!assignTo} onClick={() => void run(() => intakeAssign(item.id, assignTo))}>
              {t.intake_assign}
            </button>
          </>
        )}
        {item.status === "pending" && (
          <>
            <button className="aiterm-btn aiterm-btn--primary" onClick={() => void run(() => intakeApprove(item.id))}>
              {t.intake_action_approve}
            </button>
            <button className="aiterm-btn aiterm-btn--secondary" onClick={() => void run(() => intakeReject(item.id))}>
              {t.intake_action_reject}
            </button>
          </>
        )}
        {item.status === "queued" && remote.connected && (
          <button className="aiterm-btn aiterm-btn--primary" title={t.intake_claim_tip} onClick={() => void run(() => intakeRemoteClaim(item.id))}>
            {t.intake_claim}
          </button>
        )}
        {item.status === "queued" && (
          <button className="aiterm-btn aiterm-btn--secondary" onClick={() => void run(() => intakeReject(item.id))}>
            {t.intake_action_reject}
          </button>
        )}
        {item.status === "draft" && hasReply && (
          <>
            <button
              className="aiterm-btn aiterm-btn--primary"
              disabled={filesBusy || sending}
              onClick={() => {
                setSending(true);
                void run(async () => {
                  await intakeUpdateDraft(item.id, draft);
                  await intakeSendReply(item.id);
                }).finally(() => setSending(false));
              }}
            >
              {sending ? t.intake_action_sending : outbox?.state === "needs_staff" ? t.intake_action_send_push : t.intake_action_send}
            </button>
            {outbox?.state === "waiting" && (
              <button
                className="aiterm-btn aiterm-btn--secondary"
                disabled={filesBusy || sending}
                onBlur={() => setPushArmed(false)}
                onClick={() => {
                  if (!pushArmed) {
                    setPushArmed(true);
                    return;
                  }
                  setPushArmed(false);
                  setSending(true);
                  void run(async () => {
                    await intakeUpdateDraft(item.id, draft);
                    await intakeSendReply(item.id, true);
                  }).finally(() => setSending(false));
                }}
              >
                {pushArmed ? t.intake_action_send_push_confirm : t.intake_action_send_push}
              </button>
            )}
            <button className="aiterm-btn aiterm-btn--secondary" onClick={() => void run(() => intakeUpdateDraft(item.id, draft))}>
              {t.intake_action_save_draft}
            </button>
          </>
        )}
      </footer>
      )}
    </div>
  );
}

/** 連到 server 時：server 自己的寄信帳號（網頁表單寄驗證碼與回覆）；從 AITerm 的郵件帳號套用。 */
function ServerMailCard({ accounts, canEdit, onError }: { accounts: MailAccount[]; canEdit: boolean; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [mail, setMail] = useState<IntakeServerMail | null>(null);
  const [pick, setPick] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const load = useCallback(() => {
    intakeServerMailStatus().then(setMail).catch(() => {});
  }, []);
  useEffect(load, [load]);
  async function apply() {
    setBusy(true);
    setDone(false);
    try {
      await intakeServerMailApply(pick);
      setDone(true);
      load();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  // server 只存 SMTP 設定，比對「主機＋寄件地址（或帳號）」判斷哪個帳號正在使用。
  const isApplied = (a: MailAccount) =>
    !!mail?.configured && mail.settings.smtp_host === a.smtp_host && (mail.settings.from || mail.settings.username).toLowerCase() === a.email.toLowerCase();
  const chosen = accounts.find((a) => a.id === pick);
  return (
    <fieldset className="intake__mailcard" disabled={!canEdit}>
      <div className="intake__mailcard-head">
        <strong>{t.intake_server_mail}</strong>
        <span className={`intake__tab-chip ${mail?.configured ? "intake__tab-chip--on" : ""}`}>{mail?.configured ? t.intake_server_mail_on : t.intake_server_mail_off_short}</span>
      </div>
      {mail?.configured && <p className="intake__mailcard-now">{mail.settings.smtp_host}（{mail.settings.from || mail.settings.username}）{mail.settings.imap_host ? ` · ${t.intake_server_mail_receive}：${mail.settings.imap_host}` : ""}</p>}
      <div className="intake__mailcard-row">
        <select aria-label={t.intake_server_mail_pick} value={pick} onChange={(e) => { setPick(e.target.value); setDone(false); }}>
          <option value="">{t.intake_server_mail_pick}</option>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>{isApplied(a) ? `${a.email}（${t.intake_server_mail_applied_tag}）` : a.email}</option>
          ))}
        </select>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!pick || busy} onClick={() => void apply()}>
          {t.intake_server_mail_apply}
        </button>
        {done && <span role="status" className="intake__mailcard-ok">{t.intake_server_mail_done}</span>}
      </div>
      {chosen && <p className={`intake__mailcard-state ${isApplied(chosen) ? "intake__mailcard-state--on" : ""}`}>{isApplied(chosen) ? t.intake_server_mail_this_applied : t.intake_server_mail_this_not}</p>}
      <p className="intake__mailcard-hint">{mail?.configured ? t.intake_server_mail_hint : `${t.intake_server_mail_off} ${t.intake_server_mail_hint}`}</p>
    </fieldset>
  );
}

/** 連到 server 時：server 的 Telegram 機器人（機器人金鑰只寫入、不會被讀回）。 */
function ServerTelegramCard({ canEdit, onError }: { canEdit: boolean; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [tg, setTg] = useState<IntakeServerTelegram | null>(null);
  const [owner, setOwner] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const load = useCallback(() => {
    intakeServerTelegramStatus()
      .then((v) => {
        setTg(v);
        setOwner(v.settings.owner_chat_id);
      })
      .catch(() => {});
  }, []);
  useEffect(load, [load]);
  async function save() {
    setBusy(true);
    setDone(false);
    try {
      await intakeServerTelegramApply(owner.trim(), token);
      setToken("");
      setDone(true);
      load();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  const state = !tg ? "" : !tg.has_token ? t.intake_server_tg_no_token : tg.idle ? t.intake_server_tg_idle : tg.listening ? t.intake_server_tg_listening : t.intake_server_tg_waiting;
  return (
    <fieldset className="intake__mailcard" disabled={!canEdit}>
      <div className="intake__mailcard-head">
        <strong>{t.intake_server_tg}</strong>
        {state && <span className={`intake__tab-chip ${tg?.listening ? "intake__tab-chip--on" : ""}`}>{state}</span>}
      </div>
      {tg?.error && <div className="intake__error" role="alert">{tg.error}</div>}
      {tg?.idle && <p className="intake__mailcard-hint" role="status">{t.intake_server_tg_idle_hint}</p>}
      <div className="intake__mailcard-row">
        <input type="password" autoComplete="off" aria-label={t.intake_server_tg_token} placeholder={`${t.intake_server_tg_token}（${t.intake_server_ai_key_keep}）`} value={token} onChange={(e) => { setToken(e.target.value); setDone(false); }} />
        <input aria-label={t.intake_server_tg_owner} placeholder={t.intake_server_tg_owner} value={owner} onChange={(e) => { setOwner(e.target.value); setDone(false); }} />
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || (token.trim() === "" && owner.trim() === (tg?.settings.owner_chat_id ?? ""))} onClick={() => void save()}>
          {t.intake_server_tg_save}
        </button>
        {done && <span role="status" className="intake__mailcard-ok">{t.intake_server_tg_saved}</span>}
      </div>
      <TelegramDetect hasToken={tg?.has_token ?? false} onPick={(id) => { setOwner(id); setDone(false); }} onError={onError} />
      <p className="intake__mailcard-hint">{t.intake_server_tg_hint}</p>
    </fieldset>
  );
}

const AI_PROVIDERS: [string, string][] = [
  ["openai", "OpenAI"],
  ["anthropic", "Anthropic"],
  ["openai_compat", "OpenAI 相容"],
  ["ollama", "Ollama"],
  ["anthropic_oauth", "Claude 訂閱"],
  ["codex_oauth", "ChatGPT 訂閱"],
  ["antigravity_oauth", "Gemini 訂閱"],
];

/** 連到 server 時：紀錄保留天數（成員操作紀錄、系統連線操作記錄）。0＝永久保留；只有管理員能改。 */
function ServerRetentionCard({ canEdit, onError }: { canEdit: boolean; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  // undefined＝讀取中；null＝舊版 server 不支援。
  const [view, setView] = useState<IntakeRetention | null | undefined>(undefined);
  const [audit, setAudit] = useState(365);
  const [system, setSystem] = useState(30);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const apply = (v: IntakeRetention | null) => {
    setView(v);
    if (v) {
      setAudit(v.audit_days);
      setSystem(v.system_days);
    }
  };
  useEffect(() => {
    intakeServerRetentionStatus().then(apply).catch((e) => onError(errText(e)));
  }, [onError]);
  async function save() {
    setBusy(true);
    setDone(false);
    try {
      apply(await intakeServerRetentionApply(audit, system));
      setDone(true);
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  const days = (v: string) => Math.min(36500, Math.max(0, Math.floor(Number(v) || 0)));
  const row = (label: string, value: number, set: (n: number) => void) => (
    <label className="intake__inline">
      {label}
      <input type="number" min={0} max={36500} aria-label={label} value={value} onChange={(e) => { set(days(e.target.value)); setDone(false); }} />
      {value === 0 ? <span className="intake__mailcard-ok">{t.intake_retention_forever}</span> : t.intake_retention_days}
    </label>
  );
  return (
    <fieldset className="intake__mailcard" disabled={!canEdit}>
      <div className="intake__mailcard-head">
        <strong>{t.intake_retention}</strong>
      </div>
      {view === null ? (
        <p className="intake__mailcard-hint">{t.intake_retention_old_server}</p>
      ) : view === undefined ? null : (
        <>
          <div className="intake__mailcard-row">
            {row(t.intake_retention_audit, audit, setAudit)}
            {row(t.intake_retention_system, system, setSystem)}
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void save()}>
              {t.intake_retention_save}
            </button>
            {done && <span role="status" className="intake__mailcard-ok">{t.intake_retention_saved}</span>}
          </div>
          <p className="intake__mailcard-hint">{t.intake_retention_hint}</p>
        </>
      )}
    </fieldset>
  );
}

/** 連到 server 時：server 自動處理題目用的 Claude Code 執行器設定，以及它在 server 上能不能用。 */
function ServerRunnerCard({ canEdit, onError }: { canEdit: boolean; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [view, setView] = useState<IntakeServerRunner | null>(null);
  const [path, setPath] = useState("claude");
  const [concurrent, setConcurrent] = useState(1);
  const [timeout, setTimeoutSecs] = useState(600);
  const [turns, setTurns] = useState(20);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const apply = (v: IntakeServerRunner) => {
    setView(v);
    setPath(v.settings.claude_path);
    setConcurrent(v.settings.max_concurrent);
    setTimeoutSecs(v.settings.timeout_secs);
    setTurns(v.settings.max_turns);
  };
  useEffect(() => {
    intakeServerRunnerStatus().then(apply).catch(() => {});
  }, []);
  async function save() {
    setBusy(true);
    setDone(false);
    try {
      apply(await intakeServerRunnerApply(path.trim(), concurrent, timeout, turns));
      setDone(true);
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  const ok = view?.availability.available;
  const edit = (fn: () => void) => {
    fn();
    setDone(false);
  };
  return (
    <fieldset className="intake__mailcard" disabled={!canEdit}>
      <div className="intake__mailcard-head">
        <strong>{t.intake_runner}</strong>
        {view && <span className={`intake__tab-chip ${ok ? "intake__tab-chip--on" : ""}`}>{ok ? t.intake_runner_ok : t.intake_runner_bad}</span>}
      </div>
      {view?.availability.error && !ok && <div className="intake__error" role="alert">{view.availability.error}</div>}
      {ok && view?.availability.version && <p className="intake__mailcard-state intake__mailcard-state--on">{view.availability.version}{view.running > 0 ? ` · ${t.intake_runner_running.replace("{n}", String(view.running))}` : ""}</p>}
      <div className="intake__mailcard-row">
        <input aria-label={t.intake_runner_path} placeholder={t.intake_runner_path} value={path} onChange={(e) => edit(() => setPath(e.target.value))} />
        <label className="intake__inline">
          {t.intake_runner_concurrent}
          <input type="number" min={1} max={8} aria-label={t.intake_runner_concurrent} value={concurrent} onChange={(e) => edit(() => setConcurrent(Number(e.target.value) || 1))} />
        </label>
        <label className="intake__inline">
          {t.intake_runner_timeout}
          <input type="number" min={30} max={800} aria-label={t.intake_runner_timeout} value={timeout} onChange={(e) => edit(() => setTimeoutSecs(Number(e.target.value) || 30))} />
        </label>
        <label className="intake__inline">
          {t.intake_runner_turns}
          <input type="number" min={1} max={100} aria-label={t.intake_runner_turns} value={turns} onChange={(e) => edit(() => setTurns(Number(e.target.value) || 1))} />
        </label>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || path.trim() === ""} onClick={() => void save()}>
          {t.intake_runner_save}
        </button>
        {done && <span role="status" className="intake__mailcard-ok">{t.intake_runner_saved}</span>}
      </div>
      <p className="intake__mailcard-hint">{t.intake_runner_hint}</p>
    </fieldset>
  );
}

/** 連到 server 時：這台電腦上的參考資料夾。領取處理時帶給自己的 Claude Code；只存在本機，任何成員都能設。 */
function LocalRefsCard({ projectId, onError }: { projectId: string; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [refs, setRefs] = useState<IntakeRefFolders>({ shared: [], internal: [] });
  const [draft, setDraft] = useState<Record<keyof IntakeRefFolders, string>>({ shared: "", internal: "" });
  useEffect(() => {
    let live = true;
    intakeRemoteRefsGet(projectId)
      .then((r) => live && setRefs(r))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [projectId]);
  async function save(next: IntakeRefFolders) {
    try {
      setRefs(await intakeRemoteRefsSet(projectId, next.shared, next.internal));
      onError(null);
      return true;
    } catch (e) {
      onError(errText(e));
      return false;
    }
  }
  async function add(ch: keyof IntakeRefFolders, raw: string) {
    const p = raw.trim();
    if (!p || refs[ch].includes(p)) return;
    if (await save({ ...refs, [ch]: [...refs[ch], p] })) setDraft((d) => ({ ...d, [ch]: "" }));
  }
  async function pick(ch: keyof IntakeRefFolders) {
    try {
      const picked = await openDialog({ directory: true, multiple: false });
      if (typeof picked === "string" && picked) await add(ch, picked);
    } catch (e) {
      onError(errText(e));
    }
  }
  const group = (ch: keyof IntakeRefFolders, title: string, shortLabel: string) => {
    const label = `${t.intake_local_refs} ${shortLabel}`;
    return (
    <div className="intake__field">
      <label>{title}</label>
      <ul className="intake__reflist">
        {refs[ch].map((p) => (
          <li key={p}>
            <code>{p}</code>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${label} ${t.intake_local_refs_remove} ${p}`} onClick={() => void save({ ...refs, [ch]: refs[ch].filter((x) => x !== p) })}>
              {t.intake_local_refs_remove}
            </button>
          </li>
        ))}
      </ul>
      <div className="intake__field intake__field--inline">
        <input aria-label={`${label} ${t.intake_refs_path}`} value={draft[ch]} placeholder={t.intake_refs_ph} onChange={(e) => setDraft((d) => ({ ...d, [ch]: e.target.value }))} onKeyDown={(e) => { if (e.key === "Enter") void add(ch, draft[ch]); }} />
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${label} ${t.intake_refs_add}`} disabled={!draft[ch].trim()} onClick={() => void add(ch, draft[ch])}>
          {t.intake_refs_add}
        </button>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${label} ${t.intake_refs_pick}`} onClick={() => void pick(ch)}>
          {t.intake_refs_pick}
        </button>
      </div>
    </div>
    );
  };
  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head">
        <strong>{t.intake_local_refs}</strong>
      </div>
      {group("shared", t.intake_refs_shared, t.intake_refs_shared_label)}
      {group("internal", t.intake_refs_internal, t.intake_refs_internal_label)}
      <p className="intake__mailcard-hint">{t.intake_local_refs_hint}</p>
    </fieldset>
  );
}

/** 連到 server 時：server 自己的 AI（題目分類與群組「是不是新問題」）。金鑰只寫入、不會被讀回。 */
function ServerAiCard({ canEdit, onError }: { canEdit: boolean; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [ai, setAi] = useState<IntakeServerAi | null>(null);
  const [provider, setProvider] = useState("");
  const [model, setModel] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [key, setKey] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const [testing, setTesting] = useState(false);
  const [test, setTest] = useState<IntakeServerAiTest | null>(null);
  const load = useCallback(() => {
    intakeServerAiStatus()
      .then((v) => {
        setAi(v);
        setProvider(v.settings.provider);
        setModel(v.settings.model);
        setBaseUrl(v.settings.base_url);
      })
      .catch(() => {});
  }, []);
  useEffect(load, [load]);
  const edit = (fn: () => void) => {
    fn();
    setDone(false);
    setTest(null);
  };
  async function save() {
    setBusy(true);
    setDone(false);
    try {
      await intakeServerAiApply(provider, model.trim(), baseUrl.trim(), key);
      setKey("");
      setDone(true);
      load();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  async function loadModels() {
    setBusy(true);
    try {
      setModels(await intakeServerAiModels(provider, baseUrl.trim(), key));
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  async function runTest() {
    setTesting(true);
    setTest(null);
    try {
      setTest(await intakeServerAiTest(provider, model.trim(), baseUrl.trim(), key));
    } catch (e) {
      setTest({ ok: false, ms: 0, message: errText(e) });
    } finally {
      setTesting(false);
    }
  }
  const isOauth = provider.endsWith("_oauth");
  // Claude 是貼回授權碼；ChatGPT／Gemini 是瀏覽器導回本機，由 AITerm 自己收下。
  const pasteFlow = provider === "anthropic_oauth";
  const needsKey = provider !== "" && provider !== "ollama" && !isOauth;
  const [authUrl, setAuthUrl] = useState<string | null>(null);
  const [paste, setPaste] = useState("");
  async function startLogin() {
    setBusy(true);
    try {
      setAuthUrl(await intakeServerAiLoginStart(provider));
      setPaste("");
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  const [waiting, setWaiting] = useState(false);
  async function browserLogin() {
    setBusy(true);
    setWaiting(true);
    try {
      await intakeServerAiLoginBrowser(provider);
      setDone(true);
      onError(null);
      load();
      await loadModels(); // 登入完成就直接帶出可選的模型，不用再按一次
    } catch (e) {
      onError(errText(e));
    } finally {
      setWaiting(false);
      setBusy(false);
    }
  }
  async function finishLogin() {
    setBusy(true);
    try {
      await intakeServerAiLoginComplete(provider, paste);
      setAuthUrl(null);
      setPaste("");
      setDone(true);
      onError(null);
      load();
      await loadModels();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  async function logout() {
    setBusy(true);
    try {
      await intakeServerAiLogout();
      onError(null);
      load();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }
  // 登入狀態是 server 目前存的那個供應商的；畫面上換到別家（還沒儲存）就當作還沒登入。
  const login = provider === ai?.settings.provider ? (ai?.login ?? "none") : "none";
  const h = ai?.health;
  const lastCall = h?.error ? `${t.intake_server_ai_last_fail}：${h.error}` : h?.last_ok ? `${t.intake_server_ai_last_ok}（${new Date(h.last_ok * 1000).toLocaleString()}，${h.last_ms ?? 0} ms）` : t.intake_server_ai_last_none;
  return (
    <fieldset className="intake__mailcard" disabled={!canEdit}>
      <div className="intake__mailcard-head">
        <strong>{t.intake_server_ai}</strong>
        <span className={`intake__tab-chip ${ai?.configured ? "intake__tab-chip--on" : ""}`}>{ai?.configured ? t.intake_server_ai_on : t.intake_server_ai_off_short}</span>
      </div>
      {ai && !ai.configured && <p className="intake__mailcard-hint">{t.intake_server_ai_off}</p>}
      {ai?.configured && <p className={`intake__mailcard-state ${h?.error ? "" : "intake__mailcard-state--on"}`}>{t.intake_server_ai_last}：{lastCall}</p>}
      {isOauth && (
        <div className="intake__mailcard-row">
          <span className={`intake__mailcard-state ${login === "ok" ? "intake__mailcard-state--on" : ""}`}>
            {login === "ok" ? t.intake_server_ai_login_ok : login === "needs_login" ? `${t.intake_server_ai_login_expired}${ai?.login_error ? `：${ai.login_error}` : ""}` : t.intake_server_ai_login_none}
          </span>
          {!authUrl && (
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void (pasteFlow ? startLogin() : browserLogin())}>
              {t.intake_server_ai_login}
            </button>
          )}
          {login !== "none" && (
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void logout()}>
              {t.intake_server_ai_logout}
            </button>
          )}
        </div>
      )}
      {isOauth && login === "ok" && model.trim() === "" && <p role="status" className="intake__mailcard-hint">{t.intake_server_ai_login_pick_model}</p>}
      {isOauth && waiting && <p role="status" className="intake__mailcard-hint">{t.intake_server_ai_login_waiting}</p>}
      {isOauth && pasteFlow && authUrl && (
        <div className="intake__mailcard-row">
          <input aria-label={t.intake_server_ai_login_paste} placeholder={t.intake_server_ai_login_paste} value={paste} onChange={(e) => setPaste(e.target.value)} />
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || paste.trim() === ""} onClick={() => void finishLogin()}>
            {t.intake_server_ai_login_finish}
          </button>
          <a href={authUrl} target="_blank" rel="noreferrer" className="intake__meta">{t.intake_server_ai_login_open}</a>
        </div>
      )}
      <div className="intake__mailcard-row">
        <select aria-label={t.intake_server_ai_provider} value={provider} onChange={(e) => edit(() => { setProvider(e.target.value); setModels([]); setAuthUrl(null); })}>
          <option value="">{t.intake_server_ai_provider}</option>
          {AI_PROVIDERS.map(([id, label]) => (
            <option key={id} value={id}>{label}</option>
          ))}
        </select>
        <input list="intake-ai-models" aria-label={t.intake_server_ai_model} placeholder={t.intake_server_ai_model} value={model} onChange={(e) => edit(() => setModel(e.target.value))} />
        <datalist id="intake-ai-models">
          {models.map((m) => (
            <option key={m} value={m} />
          ))}
        </datalist>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || provider === ""} onClick={() => void loadModels()}>
          {t.intake_server_ai_load_models}
        </button>
        <input aria-label={t.intake_server_ai_base_url} placeholder={t.intake_server_ai_base_url} value={baseUrl} onChange={(e) => edit(() => setBaseUrl(e.target.value))} />
        {needsKey && (
          <input type="password" autoComplete="off" aria-label={t.intake_server_ai_key} placeholder={`${t.intake_server_ai_key}（${t.intake_server_ai_key_keep}）`} value={key} onChange={(e) => edit(() => setKey(e.target.value))} />
        )}
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={testing || provider === "" || model.trim() === ""} onClick={() => void runTest()}>
          {testing ? t.intake_server_ai_testing : t.intake_server_ai_test}
        </button>
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || provider === "" || model.trim() === ""} onClick={() => void save()}>
          {t.intake_server_ai_save}
        </button>
        {done && <span role="status" className="intake__mailcard-ok">{t.intake_server_ai_saved}</span>}
      </div>
      {models.length > 0 && <p className="intake__mailcard-hint">{t.intake_server_ai_models_loaded.replace("{n}", String(models.length))}</p>}
      {test && (
        <p role="status" className={`intake__mailcard-state ${test.ok ? "intake__mailcard-state--on" : ""}`}>
          {test.ok ? `${t.intake_server_ai_test_ok}（${test.ms} ms）：${test.message}` : `${t.intake_server_ai_test_fail}：${test.message}`}
        </p>
      )}
      <p className="intake__mailcard-hint">{t.intake_server_ai_hint}</p>
    </fieldset>
  );
}

/** 舊 server 沒有 line_channels：用頂層欄位（對應 default）補出一張 default 頻道卡。 */
function channelsOf(s: IntakeLineStatus | null, defaultName: string): IntakeLineChannel[] {
  if (!s) return [];
  const list = s.line_channels ?? [];
  if (list.some((c) => c.id === "default")) return list;
  const def: IntakeLineChannel = {
    id: "default", name: defaultName, enabled: true, has_secret: s.has_secret, has_token: s.has_token,
    path: "/line/webhook", listening: s.listening, usage: s.usage, outbox: s.outbox ?? [], top_chats: s.top_chats ?? [], projects: [],
  };
  return [def, ...list];
}

function LineUsage({ usage, top, t }: { usage: IntakeLineUsage | undefined; top: IntakeLineTopChat[]; t: ReturnType<typeof useLocale>["t"] }) {
  return (
    <>
      {usage && (
        <div role="group" aria-label={t.intake_line_usage_title}>
          <p className="intake__meta">
            {usage.used === null
              ? t.intake_line_usage_unknown
              : usage.limited && usage.limit !== null
                ? t.intake_line_usage_limited.replace("{used}", String(usage.used)).replace("{limit}", String(usage.limit)).replace("{pct}", String(Math.round(usage.pct ?? 0)))
                : t.intake_line_usage_unlimited.replace("{used}", String(usage.used))}
          </p>
          {usage.warn && <p className="intake__meta intake__warn">{t.intake_line_usage_warn.replace("{pct}", String(Math.round(usage.pct ?? 0)))}</p>}
          {usage.stop_group_push && <p className="intake__meta intake__warn">{t.intake_line_usage_stop.replace("{pct}", String(Math.round(usage.pct ?? 0)))}</p>}
        </div>
      )}
      {top.length > 0 && (
        <div>
          <h5 className="intake__meta">{t.intake_line_top_title}</h5>
          <ol>
            {top.slice(0, 5).map((c) => (
              <li key={c.chat} className="intake__meta">
                {t.intake_line_top_row.replace("{name}", c.name || c.chat).replace("{reply}", String(c.reply)).replace("{push}", String(c.push)).replace("{cost}", String(c.est_cost))}
              </li>
            ))}
          </ol>
        </div>
      )}
    </>
  );
}

function StepMark({ done, t }: { done: boolean; t: { intake_line_channel_step_done: string; intake_line_channel_step_todo: string } }) {
  return done
    ? <span role="img" className="intake__lc-mark intake__lc-mark--done" aria-label={t.intake_line_channel_step_done}>✓</span>
    : <span role="img" className="intake__lc-mark intake__lc-mark--todo" aria-label={t.intake_line_channel_step_todo}>○</span>;
}

function LineChannelCard({ ch, onChanged, onError, reveal }: { ch: IntakeLineChannel; onChanged: () => Promise<void>; onError: (m: string | null) => void; reveal?: boolean }) {
  const { t } = useLocale();
  const isDefault = ch.id === "default";
  const [secret, setSecret] = useState("");
  const [token, setToken] = useState("");
  const [armed, setArmed] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [newName, setNewName] = useState(ch.name);
  const [copied, setCopied] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [testing, setTesting] = useState(false);
  const [imgResult, setImgResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [imgTesting, setImgTesting] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (reveal) rootRef.current?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  }, [reveal]);
  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      await onChanged();
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  };
  const channelArg = isDefault ? undefined : ch.id;
  const credsDone = ch.has_secret && ch.has_token;
  const hasProjects = (ch.projects?.length ?? 0) > 0;
  const status = !ch.enabled
    ? { cls: "off", text: t.intake_line_channel_st_disabled }
    : !credsDone
      ? { cls: "warn", text: t.intake_line_channel_st_need_creds }
      : { cls: "ok", text: t.intake_line_channel_st_ready };
  return (
    <div ref={rootRef} className={`intake__card intake__line-channel-card${reveal ? " intake__lc-card--new" : ""}`} role="group" aria-label={ch.name}>
      <h5 className="intake__card-title">
        {renaming ? (
          <>
            <input aria-label={t.intake_line_channel_new_name} value={newName} onChange={(e) => setNewName(e.target.value)} />
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!newName.trim()}
              onClick={() => void run(async () => { await intakeLineChannelRename(ch.id, newName.trim()); setRenaming(false); })}>
              {t.intake_line_channel_rename_save}
            </button>
          </>
        ) : (
          <>
            {ch.name}{" "}
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => { setNewName(ch.name); setRenaming(true); }}>
              {t.intake_line_channel_rename}
            </button>
          </>
        )}
        <span className={`intake__lc-status intake__lc-status--${status.cls}`}>{status.text}</span>
        <span className="intake__lc-id">{isDefault ? t.intake_line_channel_default_tag : ch.id}</span>
      </h5>
      <label className="intake__field">
        <input type="checkbox" aria-label={t.intake_line_channel_enabled} checked={ch.enabled} onChange={(e) => void run(() => intakeLineChannelSetEnabled(ch.id, e.target.checked))} />
        {t.intake_line_channel_enabled}
      </label>
      <AutoSetup platform="line" target={ch.id} onFinished={() => void onChanged()} onError={onError} />
      <ol className="intake__lc-steps">
        <li className="intake__lc-step">
          <StepMark done={credsDone} t={t} />
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head">
              <strong>{t.intake_line_channel_step1_title}</strong>
              <span className="intake__meta intake__hint">{t.intake_line_channel_step1_hint}</span>
            </div>
            <label className="intake__field">
              {t.intake_line_secret}
              <input type="password" autoComplete="off" value={secret} placeholder={ch.has_secret ? t.intake_line_saved : ""} onChange={(e) => setSecret(e.target.value)} />
            </label>
            <label className="intake__field">
              {t.intake_line_token}
              <input type="password" autoComplete="off" value={token} placeholder={ch.has_token ? t.intake_line_saved : ""} onChange={(e) => setToken(e.target.value)} />
            </label>
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!secret.trim() && !token.trim()}
                onClick={() => void run(async () => {
                  if (channelArg) await intakeLineSetCredentials(secret, token, channelArg);
                  else await intakeLineSetCredentials(secret, token);
                  setSecret("");
                  setToken("");
                })}>
                {t.intake_line_save_creds}
              </button>
              {(ch.has_secret || ch.has_token) && (
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                  onClick={() => void run(() => (channelArg ? intakeLineClearCredentials(channelArg) : intakeLineClearCredentials()))}>
                  {t.intake_line_clear_creds}
                </button>
              )}
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                disabled={testing}
                onClick={() => {
                  setTestResult(null);
                  setTesting(true);
                  intakeLineTestCredentials(channelArg).then(setTestResult).catch((e) => setTestResult({ ok: false, message: errText(e) })).finally(() => setTesting(false));
                }}>
                {testing ? t.intake_line_testing : t.intake_line_test_creds}
              </button>
            </div>
            {testResult && (testResult.ok
              ? <div role="status" className="intake__test-result intake__test-result--ok"><span aria-hidden="true">✓</span><span>{testResult.message}</span></div>
              : <div role="alert" className="intake__test-result intake__test-result--fail"><span aria-hidden="true">✕</span><span>{testResult.message}</span></div>)}
          </div>
        </li>
        <li className="intake__lc-step">
          <span className="intake__lc-mark intake__lc-mark--arrow" aria-hidden="true">→</span>
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_line_channel_step2_title}</strong></div>
            <p className="intake__meta">
              <code>{ch.path}</code>{" "}
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                onClick={() => { void navigator.clipboard.writeText(ch.path).then(() => setCopied(true)).catch(() => {}); }}>
                {copied ? t.intake_line_channel_copied : t.intake_line_channel_copy}
              </button>
            </p>
            <p className="intake__meta intake__hint">{t.intake_line_channel_path_note}</p>
            <p className="intake__meta intake__hint">{t.intake_line_channel_step2_extra}</p>
            <p className="intake__meta intake__hint">{t.intake_line_image_test_hint}</p>
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={imgTesting}
                onClick={() => {
                  setImgResult(null);
                  setImgTesting(true);
                  intakeLineImageTest(channelArg).then(setImgResult).catch((e) => setImgResult({ ok: false, message: errText(e) })).finally(() => setImgTesting(false));
                }}>
                {imgTesting ? t.intake_line_testing : t.intake_line_image_test}
              </button>
            </div>
            {imgResult && (imgResult.ok
              ? <div role="status" className="intake__test-result intake__test-result--ok"><span aria-hidden="true">✓</span><span>{imgResult.message}</span></div>
              : <div role="alert" className="intake__test-result intake__test-result--fail"><span aria-hidden="true">✕</span><span>{imgResult.message}</span></div>)}
          </div>
        </li>
        <li className="intake__lc-step">
          <StepMark done={hasProjects} t={t} />
          <div className="intake__lc-step-body">
            <div className="intake__lc-step-head"><strong>{t.intake_line_channel_step3_title}</strong></div>
            <p className="intake__meta">
              {hasProjects ? t.intake_line_channel_projects.replace("{names}", ch.projects.join("、")) : t.intake_line_channel_step3_empty}
            </p>
            {(ch.projects_off ?? []).length > 0 && (
              <p role="alert" className="intake__error">{t.intake_line_channel_projects_off.replace("{names}", (ch.projects_off ?? []).join("、"))}</p>
            )}
          </div>
        </li>
      </ol>
      <LineUsage usage={ch.usage} top={ch.top_chats ?? []} t={t} />
      {!isDefault && (
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
          onClick={() => {
            if (!armed) { setArmed(true); return; }
            void run(() => intakeLineChannelRemove(ch.id));
          }}>
          {armed ? t.intake_action_delete_confirm : t.intake_line_channel_delete}
        </button>
      )}
    </div>
  );
}

// 同一次開啟面板內，預覽與實際建立用同一組隨機碼（純中文名稱的代號才不會預覽一個、建出另一個）
function seededRand(seed: number): () => number {
  let x = Math.floor(seed * 2147483646) + 1;
  return () => {
    x = (x * 48271) % 2147483647;
    return x / 2147483647;
  };
}

function LineChannelsSection({ channels, onChanged, onError }: { channels: IntakeLineChannel[]; onChanged: () => Promise<void>; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  const [newId, setNewId] = useState("");
  const [newName, setNewName] = useState("");
  const [addError, setAddError] = useState<string | null>(null);
  const [revealId, setRevealId] = useState<string | null>(null);
  const [seed, setSeed] = useState(() => Math.random());
  const existing = channels.map((c) => c.id);
  const typedId = newId.trim();
  // 預覽用的代號：沒填名稱時顯示佔位；自動產生的結果在按下建立時才定案（中文名稱含隨機碼）
  const previewId = typedId || (newName.trim() ? suggestChannelId(newName, existing, seededRand(seed)) : "<代號>");
  const close = () => { setSeed(Math.random()); setOpen(false); setNewId(""); setNewName(""); setAddError(null); };
  async function add() {
    const name = newName.trim();
    const id = typedId || suggestChannelId(name, existing, seededRand(seed));
    try {
      await intakeLineChannelAdd(id, name);
      await onChanged();
      onError(null);
      close();
      setRevealId(id);
    } catch (e) {
      setAddError(errText(e));
    }
  }
  return (
    <div>
      <h4 className="intake__group-title">{t.intake_line_channels_title}</h4>
      <p className="intake__meta intake__hint intake__lc-intro">{t.intake_line_channels_intro}</p>
      <div className="intake__lc-addrow">
        <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" aria-expanded={open}
          onClick={() => (open ? close() : setOpen(true))}>
          {t.intake_line_channel_add_btn}
        </button>
      </div>
      {open && (
        <div className="intake__lc-panel intake__line-channel-card" role="group" aria-label={t.intake_line_channel_add_btn}>
          <label className="intake__field">
            {t.intake_line_channel_new_name}
            <input value={newName} placeholder={t.intake_line_channel_name_ph} autoFocus onChange={(e) => { setNewName(e.target.value); setAddError(null); }} />
          </label>
          <p className="intake__meta intake__hint">{t.intake_line_channel_path_preview.replace("{path}", `/line/webhook/${previewId}`)}</p>
          <details className="intake__lc-adv">
            <summary>{t.intake_line_channel_advanced}</summary>
            <label className="intake__field">
              {t.intake_line_channel_new_id}
              <input value={newId} maxLength={32} placeholder={t.intake_line_channel_id_ph} onChange={(e) => { setNewId(e.target.value); setAddError(null); }} />
            </label>
            <p className="intake__meta intake__hint">{t.intake_line_channel_hint_id}</p>
          </details>
          {addError && <p role="alert" className="intake__error">{addError}</p>}
          <div className="intake__field intake__field--inline">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!newName.trim()} onClick={() => void add()}>
              {t.intake_line_channel_create}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={close}>
              {t.intake_line_channel_cancel}
            </button>
          </div>
        </div>
      )}
      {channels.map((c) => <LineChannelCard key={c.id} ch={c} onChanged={onChanged} onError={onError} reveal={c.id === revealId} />)}
    </div>
  );
}

/** 桌面版 aiterm-tools 可開放的類別（順序即儲存順序）；沒有任何勾選時視為預設資料庫＋知識庫。 */
const MCP_SCOPES = ["database", "knowledge", "coordination", "computer", "canvas"] as const;
const MCP_SCOPE_DEFAULT: readonly string[] = ["database", "knowledge"];

type SettingsSec = "channels" | "flow" | "verify" | "db" | "mcp" | "refs" | "senders" | "s_projects" | "s_members" | "s_mcp" | "s_ai" | "s_runner" | "s_refs" | "s_retention";
type ChanTab = "mail" | "telegram" | "line" | "teams" | "web";
/** 從別的畫面指定要打開哪個接收路徑；key 每次都不同，同一個管道要第二次也有效。 */
interface Jump { channel: ChanTab; key: string }
type NavItem = { key: SettingsSec; label: string; status?: string; on?: boolean; warn?: boolean };

function SettingsPanel({ jump, projectId, reloadTick, projectName, legacySettings, remote, onError, onProjectsChanged }: { jump: Jump | null; projectId: string; reloadTick: number; projectName: string; legacySettings: boolean; remote: IntakeRemoteStatus; onError: (m: string | null) => void; onProjectsChanged: () => void }) {
  const { t } = useLocale();
  const navigate = useNavigate();
  // 連到 server 時：設定是 server 的，只有管理員能改；資料夾是 server 上的路徑，不能用本機的選擇器。
  const readOnly = remote.connected && remote.role !== "admin";
  const [cfg, setCfg] = useState<IntakeConfig | null>(null);
  const [hasOwn, setHasOwn] = useState(true);
  const [chanTab, setChanTab] = useState<ChanTab>(jump?.channel ?? "mail");
  const [sec, setSec] = useState<SettingsSec>("channels");
  // 設定頁已經開著時只切換畫面，不重新掛載，還沒儲存的修改才不會不見。
  const [seenJump, setSeenJump] = useState(jump?.key);
  if (jump && jump.key !== seenJump) {
    setSeenJump(jump.key);
    setSec("channels");
    setChanTab(jump.channel);
  }
  // 狀態列：平常收合成一行；一打開設定頁就連不上 server 時先展開，讓原因看得到。
  const [sendersLoaded, setSendersLoaded] = useState(false);
  // server 模式下，自動處理要能動需要處理器（Claude Code）可用、AI 供應商設好；null＝還不知道或沒連線。
  const [srvReady, setSrvReady] = useState<{ ai: boolean; runner: boolean } | null>(null);
  const [statusOpen, setStatusOpen] = useState(remote.connected && (!remote.online || !!remote.error));
  const [tgDefault, setTgDefault] = useState(false);
  const [lineStatus, setLineStatus] = useState<IntakeLineStatus | null>(null);
  const [lineUnknown, setLineUnknown] = useState<IntakeLineUnknown[]>([]);
  const [teamsUnknown, setTeamsUnknown] = useState<IntakeTeamsUnknown[]>([]);
  const [teamsBots, setTeamsBots] = useState<IntakeTeamsBot[]>([]);
  const [refChecks, setRefChecks] = useState<Record<string, IntakeFolderCheck>>({});
  const [newRefs, setNewRefs] = useState<Record<string, string>>({});
  const [unknownLabels, setUnknownLabels] = useState<Record<string, string>>({});
  const [editingAddr, setEditingAddr] = useState<string | null>(null);
  const [editLabel, setEditLabel] = useState("");
  const [accounts, setAccounts] = useState<MailAccount[]>([]);
  const [systems, setSystems] = useState<SystemConnection[]>([]);
  const [serverSystems, setServerSystems] = useState<ServerSystem[]>([]);
  const [serverDbConns, setServerDbConns] = useState<ServerDbConn[]>([]);
  const [mcpServers, setMcpServers] = useState<IntakeMcpServer[]>([]);
  const [senders, setSenders] = useState<IntakeSender[]>([]);
  const [dropped, setDropped] = useState<[string, number][]>([]);
  const [heldCounts, setHeldCounts] = useState<Record<string, number>>({});
  const [newAddr, setNewAddr] = useState("");
  const [newLevel, setNewLevel] = useState<Level>("internal");
  const [saved, setSaved] = useState(false);
  const [dirty, setDirty] = useState(false);

  /** 「未加入」清單：新傳訊息的人會被 server 記下來，要隨通知與按 ⟳ 重抓，不能只在開設定頁時抓一次。 */
  const loadUnknown = useCallback(() => {
    intakeLineUnknown().then(setLineUnknown).catch(() => {});
    intakeTeamsUnknown().then(setTeamsUnknown).catch(() => {});
    intakeTeamsBots().then(setTeamsBots).catch(() => {});
    intakeHeldCounts().then(setHeldCounts).catch(() => {});
  }, []);
  useEffect(loadUnknown, [loadUnknown, reloadTick]);
  useIntakeChanged(loadUnknown);

  const loadSenders = useCallback(() => {
    intakeSenders(projectId)
      .then((v) => {
        setSenders(v);
        setSendersLoaded(true);
      })
      .catch((e) => onError(errText(e)));
    intakeDropped(projectId).then(setDropped).catch(() => {});
  }, [onError, projectId]);

  // 切換設定項目時重新確認（使用者剛在 AI／處理器卡片改完設定，進度要跟著更新）。
  useEffect(() => {
    if (!remote.connected) return;
    let alive = true;
    Promise.all([
      Promise.resolve(intakeServerAiStatus()).then((v) => !!v?.configured && v.login !== "needs_login").catch(() => false),
      // 還沒檢查過（checked=false）不算有問題，免得一進來就誤報。
      Promise.resolve(intakeServerRunnerStatus()).then((v) => !v?.availability?.checked || !!v.availability.available).catch(() => false),
    ]).then(([ai, runner]) => {
      if (alive) setSrvReady({ ai, runner });
    });
    return () => {
      alive = false;
    };
  }, [remote.connected, sec]);

  useEffect(() => {
    intakeGetConfig(projectId)
      .then((v) => {
        setCfg(v.config);
        setHasOwn(v.saved);
        setTgDefault(v.telegram_default);
      })
      .catch((e) => onError(errText(e)));
    intakeLineStatus().then(setLineStatus).catch(() => {});
    mailListAccounts().then(setAccounts).catch(() => {});
    systemsList().then(setSystems).catch(() => {});
    if (remote.connected) listServerSystems().then(setServerSystems).catch(() => {});
    if (remote.connected) listServerDbConns().then(setServerDbConns).catch(() => {});
    intakeMcpServers().then(setMcpServers).catch(() => {});
    loadSenders();
  }, [loadSenders, onError, projectId, remote.connected]);

  const refPaths = cfg ? Array.from(new Set([...cfg.reference_folders.shared, ...cfg.reference_folders.internal])) : [];
  const refKey = JSON.stringify(refPaths);
  useEffect(() => {
    const paths = JSON.parse(refKey) as string[];
    if (paths.length === 0) return;
    let live = true;
    intakeCheckFolders(projectId, paths)
      .then((r) => live && setRefChecks(Object.fromEntries(r.map((c) => [c.path, c]))))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [projectId, refKey]);

  const lineChannels = channelsOf(lineStatus, t.intake_line_default_name);
  const reloadLineStatus = async () => {
    setLineStatus(await intakeLineStatus());
  };

  if (!cfg) return null;
  const set = <K extends keyof IntakeConfig>(k: K, v: IntakeConfig[K]) => {
    setSaved(false);
    setDirty(true);
    setCfg({ ...cfg, [k]: v });
  };

  /**
   * Teams Bot 卡替專案建立專屬 Bot 後立刻綁定：只改已存設定裡的 teams_bot（使用者在畫面上還沒按儲存的其他修改不會被順便存走），
   * 畫面上的設定也同步，之後按「儲存設定」才不會把綁定蓋回去。
   */
  async function bindTeamsBot(id: string) {
    const v = await intakeGetConfig(projectId);
    await intakeSetConfig(projectId, { ...v.config, teams_bot: id }, v.telegram_default);
    setCfg((c) => (c ? { ...c, teams_bot: id } : c));
    setHasOwn(true);
  }

  async function save() {
    try {
      // Teams 進階清單在編輯時保留原始行（才打得出換行），存檔前去掉空白行；空清單＝後端用預設。
      const cleanLines = (v: string[] | undefined) => (v === undefined ? undefined : v.map((s) => s.trim()).filter(Boolean));
      const out: IntakeConfig = { ...cfg! };
      if (out.teams_allowed_tenants !== undefined) out.teams_allowed_tenants = cleanLines(out.teams_allowed_tenants);
      if (out.teams_issuers !== undefined) out.teams_issuers = cleanLines(out.teams_issuers);
      await intakeSetConfig(projectId, out, tgDefault);
      intakeLineStatus().then(setLineStatus).catch(() => {});
      setSaved(true);
      setDirty(false);
      setHasOwn(true);
      onError(null);
    } catch (e) {
      onError(errText(e));
    }
  }

  async function addLineUnknown(u: IntakeLineUnknown, level: Level) {
    try {
      const label = (unknownLabels[u.id] ?? u.name).trim();
      await intakeUpsertSender(projectId, { address: `line:${u.id}`, level, skip_auth: false, label });
      await intakeLineForgetUnknown(u.id);
      setLineUnknown(await intakeLineUnknown());
      onError(null);
      loadSenders();
    } catch (e) {
      onError(errText(e));
    }
  }

  async function saveLabel(address: string) {
    try {
      await intakeSetSenderLabel(projectId, address, editLabel);
      setEditingAddr(null);
      onError(null);
      loadSenders();
    } catch (e) {
      onError(errText(e));
    }
  }

  // 舊後端的資料沒有 bot 欄位：不帶第二個參數，行為與單 Bot 版相同。
  const forgetTeams = (u: IntakeTeamsUnknown) => (u.bot === undefined ? intakeTeamsForgetUnknown(u.address) : intakeTeamsForgetUnknown(u.address, u.bot));

  // 多個 Bot 時依 Bot 分組（Bot 清單順序，清單裡找不到的 Bot 用代號當標題）；單一 Bot 不分組。
  const teamsGroups = (() => {
    const botOf = (u: IntakeTeamsUnknown) => u.bot || "default";
    const ids = [...teamsBots.map((b) => b.id), ...teamsUnknown.map(botOf).filter((id) => !teamsBots.some((b) => b.id === id))];
    return [...new Set(ids)]
      .map((id) => ({ id, name: teamsBots.find((b) => b.id === id)?.name ?? id, rows: teamsUnknown.filter((u) => botOf(u) === id) }))
      .filter((g) => g.rows.length > 0);
  })();
  const renderTeamsUnknown = (u: IntakeTeamsUnknown) => {
    const label = u.name || u.address;
    return (
      <li key={`${u.bot ?? ""}:${u.address}`} className="intake__unknown-row">
        <span className="intake__unknown-kind">{t.intake_sec_teams}</span>
        <span className="intake__unknown-main">
          <strong>{u.name || t.intake_teams_unnamed}</strong>
          <code>{u.address}</code>
          {u.last_text && <span className="intake__meta">{u.last_text}</span>}
          {heldCounts[u.address] ? <span className="intake__meta">{t.intake_held_count(heldCounts[u.address])}</span> : null}
        </span>
        <span className="intake__unknown-actions">
          <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_line_add_internal} ${label}`} onClick={() => void addTeamsUnknown(u, "internal")}>
            {t.intake_line_add_internal}
          </button>
          <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_line_add_external} ${label}`} onClick={() => void addTeamsUnknown(u, "external")}>
            {t.intake_line_add_external}
          </button>
          <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_line_ignore} ${label}`} onClick={() => void ignoreTeamsUnknown(u)}>
            {t.intake_line_ignore}
          </button>
        </span>
      </li>
    );
  };

  async function addTeamsUnknown(u: IntakeTeamsUnknown, level: Level) {
    try {
      await intakeUpsertSender(projectId, { address: u.address, level, skip_auth: false, label: u.name.trim() });
      await forgetTeams(u);
      setTeamsUnknown(await intakeTeamsUnknown());
      onError(null);
      loadSenders();
    } catch (e) {
      onError(errText(e));
    }
  }

  /** 從團隊加入的人若也在「最近出現」，跟逐一加入時一樣從清單拿掉。 */
  async function teamsMembersAdded(addresses: string[]) {
    loadSenders();
    const bot = cfg?.teams_bot || "default";
    try {
      for (const u of teamsUnknown.filter((x) => addresses.includes(x.address) && (x.bot || "default") === bot)) await forgetTeams(u);
      setTeamsUnknown(await intakeTeamsUnknown());
    } catch (e) {
      onError(errText(e));
    }
  }

  async function ignoreTeamsUnknown(u: IntakeTeamsUnknown) {
    try {
      await forgetTeams(u);
      setTeamsUnknown(await intakeTeamsUnknown());
    } catch (e) {
      onError(errText(e));
    }
  }

  async function ignoreLineUnknown(u: IntakeLineUnknown) {
    try {
      await intakeLineForgetUnknown(u.id);
      setLineUnknown(await intakeLineUnknown());
    } catch (e) {
      onError(errText(e));
    }
  }

  async function addSender() {
    try {
      await intakeUpsertSender(projectId, { address: newAddr.trim(), level: newLevel, skip_auth: false });
      setNewAddr("");
      onError(null);
      loadSenders();
    } catch (e) {
      onError(errText(e));
    }
  }

  // 很長的說明收進「說明」裡，要看再展開，避免一整頁都是長句。
  const hint = (text: string) => (
    <details className="intake__more">
      <summary>{t.intake_hint_more}</summary>
      <p className="intake__meta intake__hint">{text}</p>
    </details>
  );

  const handlingField = (ch: keyof IntakeChannelHandling, label: string) => {
    // 舊版後端沒有 teams 欄位：與後端預設相同，視為只診斷。
    const value = cfg.channel_handling[ch] ?? "diagnose";
    return (
      <>
        <label className="intake__field">
          {t.intake_handling}
          <select
            aria-label={`${label} ${t.intake_handling}`}
            value={value}
            onChange={(e) => set("channel_handling", { ...cfg.channel_handling, [ch]: e.target.value as IntakeChannelHandling[typeof ch] })}
          >
            <option value="diagnose">{t.intake_handling_diagnose}</option>
            <option value="tools">{t.intake_handling_tools}</option>
            <option value="edit">{t.intake_handling_edit}</option>
          </select>
        </label>
        {hint(value === "diagnose" ? t.intake_handling_diagnose_hint : value === "tools" ? t.intake_handling_tools_hint : t.intake_handling_edit_hint)}
      </>
    );
  };

  const addRef = (ch: keyof IntakeRefFolders, raw: string) => {
    const p = raw.trim();
    if (!p || cfg.reference_folders[ch].includes(p)) return;
    set("reference_folders", { ...cfg.reference_folders, [ch]: [...cfg.reference_folders[ch], p] });
    setNewRefs((m) => ({ ...m, [ch]: "" }));
  };
  const removeRef = (ch: keyof IntakeRefFolders, p: string) =>
    set("reference_folders", { ...cfg.reference_folders, [ch]: cfg.reference_folders[ch].filter((x) => x !== p) });
  const pickRef = async (ch: keyof IntakeRefFolders) => {
    try {
      const picked = await openDialog({ directory: true, multiple: false });
      if (typeof picked === "string" && picked) addRef(ch, picked);
    } catch (e) {
      onError(errText(e));
    }
  };
  const refStatus = (c: IntakeFolderCheck | undefined): { ok: boolean; text: string } => {
    if (!c) return { ok: true, text: t.intake_refs_checking };
    if (!c.exists) return { ok: false, text: t.intake_refs_missing };
    if (!c.is_dir) return { ok: false, text: t.intake_refs_not_dir };
    const parts = [c.readable > 0 ? t.intake_refs_ok(c.readable) : t.intake_refs_empty];
    if (c.office > 0) parts.push(t.intake_refs_office(c.office));
    if (c.truncated) parts.push(t.intake_refs_truncated);
    return { ok: c.readable > 0 && c.office === 0, text: parts.join("；") };
  };
  const refList = (ch: keyof IntakeRefFolders, title: string, label: string, note: string) => (
    <div className="intake__refs">
      <h4 className="intake__group-title">{title}</h4>
      <p className="intake__meta intake__hint">{note}</p>
      <ul className="intake__refs-list" aria-label={`${label} ${t.intake_refs}`}>
        {cfg.reference_folders[ch].map((p) => {
          const st = refStatus(refChecks[p]);
          return (
            <li key={p} className="intake__refs-row">
              <span className="intake__refs-main">
                <code>{p}</code>
                <span className={st.ok ? "intake__refs-ok" : "intake__refs-warn"}>
                  <span aria-hidden="true">{st.ok ? "✓" : "⚠"}</span> {st.text}
                </span>
              </span>
              <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_remove} ${p}`} onClick={() => removeRef(ch, p)}>
                {t.intake_remove}
              </button>
            </li>
          );
        })}
      </ul>
      <div className="intake__field intake__field--inline">
        <input
          aria-label={`${label} ${t.intake_refs_path}`}
          value={newRefs[ch] ?? ""}
          placeholder={t.intake_refs_ph}
          onChange={(e) => setNewRefs((m) => ({ ...m, [ch]: e.target.value }))}
          onKeyDown={(e) => {
            if (e.key === "Enter") addRef(ch, newRefs[ch] ?? "");
          }}
        />
        <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${label} ${t.intake_refs_add}`} disabled={!(newRefs[ch] ?? "").trim()} onClick={() => addRef(ch, newRefs[ch] ?? "")}>
          {t.intake_refs_add}
        </button>
        {!remote.connected && (
          <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${label} ${t.intake_refs_pick}`} onClick={() => void pickRef(ch)}>
            {t.intake_refs_pick}
          </button>
        )}
      </div>
      {remote.connected && <p className="intake__meta intake__hint">{t.intake_conn_server_path}</p>}
    </div>
  );

  const group = (title: string, children: ReactNode) => (
    <div className="intake__group">
      <h4 className="intake__group-title">{title}</h4>
      {children}
    </div>
  );

  const needsAlias = cfg.mode === "alias" || cfg.mode === "alias_or_tag";
  const needsTag = cfg.mode === "subject_tag" || cfg.mode === "alias_or_tag";

  // 左側導覽：這個專案的設定、Server 共用的設定。不可用的項目（沒連 server、沒開自動處理…）不出現。
  const folderCount = cfg.reference_folders.shared.length + cfg.reference_folders.internal.length;
  const chanOn = [!!cfg.account_id, cfg.telegram_enabled, cfg.line_enabled, !!cfg.teams_enabled, cfg.web_mode !== "off"].filter(Boolean).length;
  const countChip = (n: number): Pick<NavItem, "status" | "on"> => (n > 0 ? { status: String(n), on: true } : { status: t.intake_nav_optional });
  const srv = remote.connected ? srvReady : null; // 斷線後留著舊值沒意義
  const needSrv = !!cfg.auto_process && srv !== null;
  const projectNav: NavItem[] = [
    { key: "channels", label: t.intake_sec_channels, status: chanOn > 0 ? t.intake_nav_n_on(chanOn) : t.intake_nav_required, on: chanOn > 0, warn: chanOn === 0 },
    // 「由 server 自動處理」只有連到 server 才有；本機模式沒有這個開關，不顯示標記。
    { key: "flow", label: t.intake_sec_flow, ...(remote.connected ? { status: cfg.auto_process ? t.intake_nav_auto : t.intake_nav_manual, on: !!cfg.auto_process } : {}) },
    { key: "verify", label: t.intake_sec_verify, status: cfg.verify_command.trim() ? t.intake_tab_set : t.intake_nav_optional, on: !!cfg.verify_command.trim() },
    ...(remote.connected && cfg.auto_process ? [{ key: "db" as const, label: t.intake_nav_db, ...countChip((cfg.db_conns ?? []).length) }] : []),
    ...(!remote.connected || cfg.auto_process ? [{ key: "mcp" as const, label: t.intake_nav_mcp, ...countChip((cfg.mcp_servers ?? []).length) }] : []),
    { key: "refs", label: t.intake_refs, ...countChip(folderCount) },
    { key: "senders", label: t.intake_senders, ...(senders.length > 0 || !sendersLoaded ? countChip(senders.length) : { status: t.intake_nav_required, warn: true }) },
  ];
  const serverNav: NavItem[] = remote.connected
    ? [
        ...(!readOnly ? [{ key: "s_projects" as const, label: t.intake_nav_s_projects }, { key: "s_members" as const, label: t.intake_nav_s_members }, { key: "s_mcp" as const, label: t.intake_nav_s_mcp }] : []),
        { key: "s_ai", label: t.intake_nav_s_ai, ...(needSrv && !srv!.ai ? { status: t.intake_nav_required, warn: true } : {}) },
        { key: "s_runner", label: t.intake_nav_s_runner, ...(needSrv && !srv!.runner ? { status: t.intake_nav_required, warn: true } : {}) },
        { key: "s_refs", label: t.intake_nav_s_refs },
        { key: "s_retention", label: t.intake_nav_s_retention },
      ]
    : [];
  // 「開始使用」：沒做完系統就收不到或處理不了的事。全部完成就不再顯示；唯讀成員改不了，也不顯示。
  const steps: { key: string; label: string; done: boolean; go?: SettingsSec }[] = [
    { key: "enabled", label: t.intake_guide_enable, done: cfg.enabled },
    { key: "channel", label: t.intake_guide_channel, done: chanOn > 0, go: "channels" },
    { key: "senders", label: t.intake_guide_senders, done: senders.length > 0, go: "senders" },
    ...(needSrv
      ? [
          { key: "runner", label: t.intake_guide_runner, done: srv!.runner, go: "s_runner" as const },
          { key: "ai", label: t.intake_guide_ai, done: srv!.ai, go: "s_ai" as const },
        ]
      : []),
  ];
  const todo = steps.filter((x) => !x.done);
  const activeSec: SettingsSec = [...projectNav, ...serverNav].some((n) => n.key === sec) ? sec : "channels";
  const isProject = projectNav.some((n) => n.key === activeSec);
  const navButton = (n: NavItem) => (
    <button key={n.key} type="button" className={`intake__nav-item${n.key === activeSec ? " intake__nav-item--active" : ""}`} aria-current={n.key === activeSec ? "page" : undefined} onClick={() => setSec(n.key)}>
      <span className="intake__nav-label">{n.label}</span>
      {n.status && <span className={`intake__tab-chip${n.on ? " intake__tab-chip--on" : n.warn ? " intake__tab-chip--warn" : ""}`}>{n.status}</span>}
    </button>
  );

  return (
    <div className="intake__settings">
      <div className="intake__status">
        <button type="button" className="intake__status-main" aria-expanded={statusOpen} onClick={() => setStatusOpen((v) => !v)}>
          <span className="intake__editing">{t.intake_editing_project.replace("{name}", projectName)}</span>
          {remote.connected && (
            <span className={`intake__tab-chip${remote.online && !remote.error ? " intake__tab-chip--on" : " intake__tab-chip--warn"}`}>
              {remote.online && !remote.error ? t.intake_status_online : t.intake_status_offline}
            </span>
          )}
          {readOnly && <span className="intake__tab-chip">{t.intake_status_readonly}</span>}
          {(remote.connected || readOnly) && <span className="intake__status-caret" aria-hidden="true">{statusOpen ? "▾" : "▸"}</span>}
        </button>
        {(remote.connected || readOnly) && (
          <div className="intake__status-body" hidden={!statusOpen}>
            {remote.connected && (
              <div className="intake__meta" role="status">
                {t.intake_conn_banner}：{remote.addr}（{remote.name}）{remote.online ? "" : ` — ${t.intake_conn_offline}`}
              </div>
            )}
            {readOnly && <div className="intake__meta intake__readonly" role="status">{t.intake_conn_readonly}</div>}
            {remote.connected && <div className="intake__meta intake__hint">{t.intake_conn_channels_note}</div>}
          </div>
        )}
      </div>
      {!readOnly && sendersLoaded && todo.length > 0 && (
        <div className="intake__guide" role="region" aria-label={t.intake_guide_label}>
          <span className="intake__guide-title">{t.intake_guide_title(todo.length)}</span>
          {steps.map((x) =>
            x.done ? (
              <span key={x.key} className="intake__guide-step intake__guide-step--done"><span aria-hidden="true">✓</span> {x.label}</span>
            ) : (
              <button key={x.key} type="button" className="intake__guide-step intake__guide-step--todo" onClick={() => (x.go ? setSec(x.go) : set("enabled", true))}>
                <span aria-hidden="true">○</span> {x.label}
              </button>
            ),
          )}
        </div>
      )}
      <div className="intake__layout">
      <nav className="intake__nav" aria-label={t.intake_nav_label}>
        <div className="intake__nav-group">{t.intake_nav_project}</div>
        {projectNav.map(navButton)}
        {serverNav.length > 0 && <div className="intake__nav-group">{t.intake_nav_server}</div>}
        {serverNav.map(navButton)}
        {!readOnly && (
          <>
            <div className="intake__nav-group">{t.itg_nav_group}</div>
            <button type="button" className="intake__nav-item" onClick={() => navigate("/settings", { state: { tab: "messaging" } })}>
              <span className="intake__nav-label">{t.itg_nav_link}</span>
            </button>
          </>
        )}
      </nav>
      <div className="intake__pane">
      {activeSec === "s_projects" && <ServerProjectsCard onError={onError} onChanged={onProjectsChanged} />}
      {activeSec === "s_members" && <ServerMembersCard onError={onError} />}
      {activeSec === "s_mcp" && (
        <McpServersCard
          servers={mcpServers}
          onSaved={() => intakeMcpServers().then(setMcpServers).catch(() => {})}
          onRemoved={async (id) => {
            setMcpServers(await intakeMcpServers().catch(() => mcpServers.filter((x) => x.id !== id)));
            // server 已把它從各專案的設定拿掉；這裡的草稿也同步，避免下次儲存又寫回去。
            if (cfg?.mcp_servers?.includes(id)) set("mcp_servers", cfg.mcp_servers.filter((x) => x !== id));
          }}
        />
      )}
      {activeSec === "s_ai" && <ServerAiCard canEdit={!readOnly} onError={onError} />}
      {activeSec === "s_runner" && <ServerRunnerCard canEdit={!readOnly} onError={onError} />}
      {activeSec === "s_refs" && <LocalRefsCard projectId={projectId} onError={onError} />}
      {activeSec === "s_retention" && <ServerRetentionCard canEdit={!readOnly} onError={onError} />}
      <fieldset className="intake__fieldset" disabled={readOnly}>
      {isProject && !hasOwn && legacySettings && (
        <div className="intake__banner intake__adopt">
          <span>{t.intake_copy_legacy_hint}</span>
          <button
            className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
            onClick={() =>
              void intakeCopyLegacyConfig(projectId)
                .then(() => intakeGetConfig(projectId))
                .then((v) => {
                  setCfg(v.config);
                  setHasOwn(v.saved);
                  loadSenders();
                })
                .catch((e) => onError(errText(e)))
            }
          >
            {t.intake_copy_legacy}
          </button>
        </div>
      )}
      {isProject && (
      <label className="intake__enable">
        <input type="checkbox" aria-label={t.intake_set_enabled} checked={cfg.enabled} onChange={(e) => set("enabled", e.target.checked)} />
        <span className="intake__enable-text">
          <strong>{t.intake_set_enabled}</strong>
          <span className="intake__meta">{t.intake_enable_desc}</span>
        </span>
      </label>
      )}
      {activeSec === "channels" && (
      <section className="intake__card">
        <h3 className="intake__card-title">{t.intake_sec_channels}</h3>
        <div className="intake__tabs" role="tablist">
          {([
            ["mail", t.intake_sec_mailbox, cfg.account_id ? t.intake_tab_set : t.intake_tab_unset, !!cfg.account_id],
            ["telegram", t.intake_sec_telegram, cfg.telegram_enabled ? t.intake_tab_on : t.intake_tab_off, cfg.telegram_enabled],
            ["line", t.intake_sec_line, cfg.line_enabled ? t.intake_tab_on : t.intake_tab_off, cfg.line_enabled],
            ["teams", t.intake_sec_teams, cfg.teams_enabled ? t.intake_tab_on : t.intake_tab_off, !!cfg.teams_enabled],
            ["web", t.intake_sec_web, cfg.web_mode !== "off" ? t.intake_tab_on : t.intake_tab_off, cfg.web_mode !== "off"],
          ] as const).map(([key, label, status, on]) => (
            <button
              key={key}
              type="button"
              role="tab"
              aria-selected={chanTab === key}
              className={`intake__tab ${chanTab === key ? "intake__tab--active" : ""}`}
              onClick={() => setChanTab(key)}
            >
              {label}
              <span className={`intake__tab-chip ${on ? "intake__tab-chip--on" : ""}`}>{status}</span>
            </button>
          ))}
        </div>
        <div className="intake__tabpanel" role="tabpanel">
        {chanTab === "mail" && (
          <>
      {remote.connected && <ServerMailCard accounts={accounts} canEdit={!readOnly} onError={onError} />}
      {!remote.connected && (
      <label className="intake__field">
        {t.intake_set_account}
        <select value={cfg.account_id} onChange={(e) => set("account_id", e.target.value)}>
          <option value="">—</option>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>{a.enabled === false ? `${a.email}（${t.intake_account_disabled_tag}）` : a.email}</option>
          ))}
        </select>
      </label>
      )}
      {!remote.connected && accounts.some((a) => a.id === cfg.account_id && a.enabled === false) && (
        <div className="intake__meta" role="alert" style={{ color: "#f59e0b", fontSize: 12, display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8 }}>
          <span>{t.intake_account_disabled_warn}</span>
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => navigate("/settings", { state: { tab: "mail" } })}>
            {t.intake_account_disabled_goto}
          </button>
        </div>
      )}
      <label className="intake__field">
        {t.intake_set_mode}
        <select value={cfg.mode} onChange={(e) => set("mode", e.target.value as IntakeConfig["mode"])}>
          <option value="alias_or_tag">{t.intake_mode_alias_or_tag}</option>
          <option value="alias">{t.intake_mode_alias}</option>
          <option value="subject_tag">{t.intake_mode_subject_tag}</option>
          <option value="dedicated">{t.intake_mode_dedicated}</option>
        </select>
      </label>
      {needsAlias && (
        <label className="intake__field">
          {t.intake_set_alias}
          <input value={cfg.alias} placeholder="you+aiterm@gmail.com" onChange={(e) => set("alias", e.target.value)} />
        </label>
      )}
      {needsTag && (
        <label className="intake__field">
          {t.intake_set_tag}
          <input value={cfg.tag} placeholder="[AITerm]" onChange={(e) => set("tag", e.target.value)} />
        </label>
      )}
      <label className="intake__field">
        {t.intake_set_auth_server}
        <input value={cfg.auth_server} onChange={(e) => set("auth_server", e.target.value)} />
      </label>
      {group(t.intake_grp_handling, handlingField("email", t.intake_sec_mailbox))}
          </>
        )}
        {chanTab === "telegram" && (
          <>
      {remote.connected && <ServerTelegramCard canEdit={!readOnly} onError={onError} />}
      <label className="intake__field">
        <input type="checkbox" checked={cfg.telegram_enabled} onChange={(e) => set("telegram_enabled", e.target.checked)} />
        {t.intake_set_telegram}
      </label>
      {hint(t.intake_set_telegram_hint)}
      <label className="intake__field">
        <input type="checkbox" checked={tgDefault} onChange={(e) => { setSaved(false); setDirty(true); setTgDefault(e.target.checked); }} />
        {t.intake_set_tg_default}
      </label>
      {group(t.intake_grp_handling, handlingField("telegram", t.intake_sec_telegram))}
          </>
        )}
        {chanTab === "line" && (
          <>
      <label className="intake__field">
        <input type="checkbox" checked={cfg.line_enabled} onChange={(e) => set("line_enabled", e.target.checked)} />
        {t.intake_set_line}
      </label>
      {hint(t.intake_set_line_hint)}
      <label className="intake__field">
        <input type="checkbox" aria-label={t.intake_set_line_notice} checked={cfg.line_notice ?? true} onChange={(e) => set("line_notice", e.target.checked)} />
        {t.intake_set_line_notice}
      </label>
      {hint(t.intake_set_line_notice_hint)}
      <label className="intake__field">
        {t.intake_set_line_attach}
        <select aria-label={t.intake_set_line_attach} value={cfg.line_attach_mode ?? "confirm"} onChange={(e) => set("line_attach_mode", e.target.value as "confirm" | "auto")}>
          <option value="confirm">{t.intake_set_teams_attach_confirm}</option>
          <option value="auto">{t.intake_set_teams_attach_auto}</option>
        </select>
      </label>
      {hint(t.intake_set_line_attach_hint)}
      {cfg.line_attach_mode === "auto" && <p className="intake__meta intake__warn">{t.intake_set_line_attach_warn}</p>}
      {group(t.intake_grp_connect, (
        <>
      <LineChannelsSection channels={lineChannels} onChanged={reloadLineStatus} onError={onError} />
      <span className="intake__meta intake__lc-creds-note">{t.intake_line_creds_note}</span>
      <label className="intake__field intake__lc-project">
        {t.intake_set_line_channel}
        <select aria-label={t.intake_set_line_channel} value={cfg.line_channel ?? ""} onChange={(e) => set("line_channel", e.target.value === "default" ? "" : e.target.value)}>
          {lineChannels.filter((c) => c.enabled || c.id === (cfg.line_channel || "default")).map((c) => (
            <option key={c.id} value={c.id === "default" ? "" : c.id}>{c.name}</option>
          ))}
        </select>
      </label>
      <p className="intake__meta intake__hint">{t.intake_set_line_channel_hint}</p>
      <label className="intake__field">
        {t.intake_set_line_port}
        <input
          type="number"
          aria-label={t.intake_set_line_port}
          min={1024}
          max={65535}
          value={cfg.line_port}
          onChange={(e) => set("line_port", Math.min(65535, Math.max(1024, Number(e.target.value) || 8321)))}
        />
      </label>
      <p className="intake__meta">{t.intake_line_webhook}：http://127.0.0.1:{cfg.line_port}/line/webhook</p>
      {cfg.line_enabled && lineStatus && !lineStatus.has_secret && <p className="intake__error">{t.intake_line_need_secret}</p>}
      {/* 設定還沒儲存時 server／本機根本還沒開始聽，這時說「埠號被占用」是誤報；存了還沒在聽才是真的問題。 */}
      {cfg.line_enabled && lineStatus?.has_secret && !lineStatus.listening && dirty && <p className="intake__meta intake__warn">{t.intake_line_unsaved_hint}</p>}
      {lineStatus?.bind_error && !dirty && <p className="intake__error" role="alert">{lineStatus.bind_error}</p>}
      {cfg.line_enabled && lineStatus?.has_secret && !lineStatus.listening && !dirty && !lineStatus.bind_error && <p className="intake__error">{t.intake_line_not_listening}</p>}
      {cfg.line_enabled && lineStatus?.has_secret && !lineStatus.has_token && <p className="intake__error">{t.intake_line_need_token}</p>}
        </>
      ))}
      {group(t.intake_grp_behavior, (
        <>
      <label className="intake__field">
        <input type="checkbox" checked={cfg.line_auto_open} onChange={(e) => set("line_auto_open", e.target.checked)} />
        {t.intake_line_auto_open}
      </label>
      {hint(t.intake_line_auto_open_hint)}
      <label className="intake__field">
        <input type="checkbox" checked={cfg.line_test_mode} onChange={(e) => set("line_test_mode", e.target.checked)} />
        {t.intake_line_test_mode}
      </label>
      {cfg.line_test_mode && <p className="intake__error">{t.intake_line_test_mode_on}</p>}
      {hint(t.intake_line_test_mode_hint)}
      <label className="intake__field">
        {t.intake_line_retention}
        <input
          type="number"
          aria-label={t.intake_line_retention}
          min={0}
          max={365}
          value={cfg.line_retention_days}
          onChange={(e) => set("line_retention_days", Math.min(365, Math.max(0, Math.floor(Number(e.target.value)) || 0)))}
        />
      </label>
      {hint(t.intake_line_retention_hint)}
      <p className="intake__meta intake__hint">{t.intake_line_unknown_pointer}</p>
        </>
      ))}
      {group(t.intake_grp_line_cost, (
        <>
      <label className="intake__field">
        {t.intake_line_push_after}
        <input type="number" aria-label={t.intake_line_push_after} min={0} value={Math.round(cfg.line_push_after_secs / 60)}
          onChange={(e) => set("line_push_after_secs", Math.max(0, Math.floor(Number(e.target.value)) || 0) * 60)} />
      </label>
      <p className="intake__meta intake__hint">{t.intake_line_push_after_hint}</p>
      <label className="intake__field">
        {t.intake_line_group_max}
        <input type="number" aria-label={t.intake_line_group_max} min={0} value={cfg.line_group_push_max_members}
          onChange={(e) => set("line_group_push_max_members", Math.max(0, Math.floor(Number(e.target.value)) || 0))} />
      </label>
      <p className="intake__meta intake__hint">{t.intake_line_group_max_hint}</p>
      <label className="intake__field">
        {t.intake_line_warn_pct}
        <input type="number" aria-label={t.intake_line_warn_pct} min={0} max={100} value={cfg.line_warn_pct}
          onChange={(e) => set("line_warn_pct", Math.min(100, Math.max(0, Math.floor(Number(e.target.value)) || 0)))} />
      </label>
      <p className="intake__meta intake__hint">{t.intake_line_warn_pct_hint}</p>
      <label className="intake__field">
        {t.intake_line_stop_pct}
        <input type="number" aria-label={t.intake_line_stop_pct} min={0} max={100} value={cfg.line_stop_group_push_pct}
          onChange={(e) => set("line_stop_group_push_pct", Math.min(100, Math.max(0, Math.floor(Number(e.target.value)) || 0)))} />
      </label>
      <p className="intake__meta intake__hint">{t.intake_line_stop_pct_hint}</p>
      <label className="intake__field">
        {t.intake_line_daily_cap}
        <input type="number" aria-label={t.intake_line_daily_cap} min={0} value={cfg.line_daily_cap_per_chat}
          onChange={(e) => set("line_daily_cap_per_chat", Math.max(0, Math.floor(Number(e.target.value)) || 0))} />
      </label>
      <p className="intake__meta intake__hint">{t.intake_line_daily_cap_hint}</p>
      <label className="intake__field">
        <input type="checkbox" checked={cfg.line_skip_chitchat} onChange={(e) => set("line_skip_chitchat", e.target.checked)} />
        {t.intake_line_skip_chitchat}
      </label>
      <p className="intake__meta intake__hint">{t.intake_line_skip_chitchat_hint}</p>
      <label className="intake__field">
        <input type="checkbox" checked={cfg.line_ack_with_button} onChange={(e) => set("line_ack_with_button", e.target.checked)} />
        {t.intake_line_ack_button}
      </label>
      <p className="intake__meta intake__hint">{t.intake_line_ack_button_hint}</p>
        </>
      ))}
      {group(t.intake_grp_handling, handlingField("line", t.intake_sec_line))}
      <LineExportCard canEdit={!readOnly} remote={remote.connected} projectId={projectId} onError={onError}
        onAttached={(internal, path) => {
          // 後端已把路徑存進這個專案；畫面上的設定也要跟著有，之後按「儲存設定」才不會把它蓋掉。
          const ch = internal ? "internal" : "shared";
          setCfg((c) => (c && !c.reference_folders[ch].includes(path) ? { ...c, reference_folders: { ...c.reference_folders, [ch]: [...c.reference_folders[ch], path] } } : c));
        }} />
          </>
        )}
        {chanTab === "teams" && (
          <>
      <label className="intake__field">
        <input type="checkbox" aria-label={t.intake_set_teams} checked={!!cfg.teams_enabled} onChange={(e) => set("teams_enabled", e.target.checked)} />
        {t.intake_set_teams}
      </label>
      {hint(t.intake_set_teams_hint)}
      <label className="intake__field">
        <input type="checkbox" aria-label={t.intake_set_teams_notice} checked={cfg.teams_notice ?? true} onChange={(e) => set("teams_notice", e.target.checked)} />
        {t.intake_set_teams_notice}
      </label>
      {hint(t.intake_set_teams_notice_hint)}
      {(cfg.teams_notice ?? true) && (
        <details className="intake__more">
          <summary>{t.intake_notice_texts}</summary>
          {([["notice_received", t.intake_notice_received, t.intake_notice_received_ph], ["notice_working", t.intake_notice_working, t.intake_notice_working_ph], ["notice_review", t.intake_notice_review, t.intake_notice_review_ph]] as const).map(([key, label, ph]) => (
            <label key={key} className="intake__field">
              {label}
              <input aria-label={label} maxLength={300} placeholder={ph} value={cfg[key] ?? ""} onChange={(e) => set(key, e.target.value)} />
            </label>
          ))}
        </details>
      )}
      <label className="intake__field">
        <input type="checkbox" aria-label={t.intake_set_teams_mention} checked={cfg.teams_mention ?? true} onChange={(e) => set("teams_mention", e.target.checked)} />
        {t.intake_set_teams_mention}
      </label>
      {hint(t.intake_set_teams_mention_hint)}
      <TeamsApprovalSettings projectId={projectId} cfg={cfg} set={set} />
      <label className="intake__field">
        {t.intake_set_teams_thread}
        <select aria-label={t.intake_set_teams_thread} value={cfg.teams_thread ?? "asked"} disabled={!(cfg.thread_context ?? true)} onChange={(e) => set("teams_thread", e.target.value as "asker" | "asked" | "all")}>
          <option value="asked">{t.intake_set_teams_thread_asked}</option>
          <option value="all">{t.intake_set_teams_thread_all}</option>
          <option value="asker">{t.intake_set_teams_thread_asker}</option>
        </select>
      </label>
      {hint(t.intake_set_teams_thread_hint)}
      {cfg.teams_thread === "all" && <p className="intake__meta intake__warn">{t.intake_set_teams_thread_warn}</p>}
      <label className="intake__field">
        {t.intake_set_teams_attach}
        <select aria-label={t.intake_set_teams_attach} value={cfg.teams_attach_mode ?? "confirm"} onChange={(e) => set("teams_attach_mode", e.target.value as "confirm" | "auto")}>
          <option value="confirm">{t.intake_set_teams_attach_confirm}</option>
          <option value="auto">{t.intake_set_teams_attach_auto}</option>
        </select>
      </label>
      {hint(t.intake_set_teams_attach_hint)}
      {cfg.teams_attach_mode === "auto" && <p className="intake__meta intake__warn">{t.intake_set_teams_attach_warn}</p>}
      {group(t.intake_grp_connect, <TeamsBotCard canEdit={!readOnly} onError={onError} projectId={projectId} projectName={projectName} botId={cfg.teams_bot ?? ""} onBind={bindTeamsBot} />)}
      <details className="intake__more">
        <summary>{t.intake_teams_advanced}</summary>
        <label className="intake__field">
          {t.intake_teams_allowed_tenants}
          <textarea rows={2} value={(cfg.teams_allowed_tenants ?? []).join("\n")} onChange={(e) => set("teams_allowed_tenants", e.target.value.split("\n"))} />
        </label>
        <label className="intake__field">
          {t.intake_teams_issuers}
          <textarea rows={2} value={(cfg.teams_issuers ?? []).join("\n")} onChange={(e) => set("teams_issuers", e.target.value.split("\n"))} />
        </label>
        <p className="intake__meta intake__hint">{t.intake_teams_advanced_hint}</p>
      </details>
      {group(t.intake_grp_handling, handlingField("teams", t.intake_sec_teams))}
      <TeamsSyncCard canEdit={!readOnly} remote={remote.connected} currentProjectId={projectId} onError={onError}
        onAttached={(pid, internal, path) => {
          // 後端已把路徑存進該專案；畫面上的設定也要跟著有，之後按「儲存設定」才不會把它蓋掉。
          if (pid !== projectId) return;
          const ch = internal ? "internal" : "shared";
          setCfg((c) => (c && !c.reference_folders[ch].includes(path) ? { ...c, reference_folders: { ...c.reference_folders, [ch]: [...c.reference_folders[ch], path] } } : c));
        }} />
          </>
        )}
        {chanTab === "web" && (
          <>
      <label className="intake__field">
        {t.intake_set_web}
        <select value={cfg.web_mode} onChange={(e) => set("web_mode", e.target.value as IntakeConfig["web_mode"])}>
          <option value="off">{t.intake_web_off}</option>
          <option value="local">{t.intake_web_local}</option>
          <option value="lan">{t.intake_web_lan}</option>
        </select>
        {cfg.web_mode !== "off" && (
          <input
            type="number"
            aria-label={`${t.intake_set_web_port} ${t.intake_web_port_shared}`}
            min={1024}
            max={65535}
            value={cfg.web_port}
            onChange={(e) => set("web_port", Math.min(65535, Math.max(1024, Number(e.target.value) || 8320)))}
          />
        )}
      </label>
      {cfg.web_mode !== "off" && (
        <p className="intake__meta">
          {t.intake_web_url}：http://{cfg.web_mode === "lan" ? "<本機 IP>" : "127.0.0.1"}:{cfg.web_port}/
        </p>
      )}
      {cfg.web_mode === "lan" && <p className="intake__error">{t.intake_web_lan_warning}</p>}
      {group(t.intake_grp_handling, handlingField("web", t.intake_sec_web))}
          </>
        )}
        </div>
      </section>
      )}
      {activeSec === "flow" && (
      <section className="intake__card">
        <h3 className="intake__card-title">{t.intake_sec_flow}</h3>
      {(["internal", "external"] as const).map((lv) => (
        <div key={lv} className="intake__field intake__field--row">
          <span>{lv === "internal" ? t.intake_level_internal : t.intake_level_external}</span>
          <select
            aria-label={`${lv}-dispatch`}
            value={cfg[`dispatch_${lv}`]}
            onChange={(e) => set(`dispatch_${lv}`, e.target.value as "auto" | "manual")}
          >
            <option value="auto">{t.intake_dispatch_auto}</option>
            <option value="manual">{t.intake_dispatch_manual}</option>
          </select>
          <label>
            <input
              type="checkbox"
              checked={cfg[`reply_${lv}_auto`]}
              onChange={(e) => set(`reply_${lv}_auto`, e.target.checked)}
            />
            {t.intake_reply_auto}
          </label>
        </div>
      ))}
      {remote.connected && (
        <>
          <label className="intake__check">
            <input type="checkbox" checked={cfg.auto_process ?? false} onChange={(e) => set("auto_process", e.target.checked)} />
            {t.intake_auto_process}
          </label>
          {hint(t.intake_auto_process_hint)}
        </>
      )}
      {remote.connected ? (
        <>
          <label className="intake__field">
            {t.intake_set_route}
            <select value={cfg.server_route ?? "direct"} onChange={(e) => set("server_route", e.target.value as IntakeServerRoute)}>
              <option value="direct">{t.intake_route_direct}</option>
              <option value="board">{t.intake_route_board}</option>
              <option value="canvas">{t.intake_route_canvas}</option>
              <option value="system">{t.intake_route_system}</option>
            </select>
          </label>
          <p className="intake__meta intake__hint">{t[`intake_server_route_hint_${cfg.server_route ?? "direct"}` as const]}</p>
          {cfg.server_route === "system" && (
            <label className="intake__field">
              {t.intake_set_system}
              <select value={cfg.server_system_id ?? ""} onChange={(e) => set("server_system_id", e.target.value)}>
                <option value="">{t.intake_system_none}</option>
                {serverSystems.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                  </option>
                ))}
              </select>
            </label>
          )}
          {cfg.server_route === "system" && !cfg.server_system_id && <p className="intake__error">{t.intake_system_required}</p>}
        </>
      ) : (
        <>
          <label className="intake__field">
            {t.intake_set_route}
            <select value={cfg.route} onChange={(e) => set("route", e.target.value as IntakeConfig["route"])}>
              <option value="terminal">{t.intake_route_terminal}</option>
              <option value="board">{t.intake_route_board}</option>
              <option value="canvas">{t.intake_route_canvas}</option>
              <option value="system">{t.intake_route_system}</option>
            </select>
          </label>
          <p className="intake__meta intake__hint">{t[`intake_route_hint_${cfg.route}` as const]}</p>
          {cfg.route === "system" && (
            <label className="intake__field">
              {t.intake_set_system}
              <select value={cfg.system_id} onChange={(e) => set("system_id", e.target.value)}>
                <option value="">{t.intake_system_none}</option>
                {systems.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                  </option>
                ))}
              </select>
            </label>
          )}
          {cfg.route === "system" && !cfg.system_id && <p className="intake__error">{t.intake_system_required}</p>}
        </>
      )}
      <label className="intake__field">
        {t.intake_set_rate}
        <input
          type="number"
          min={0}
          value={cfg.rate_limit_per_hour}
          onChange={(e) => set("rate_limit_per_hour", Math.max(0, Number(e.target.value) || 0))}
        />
      </label>
      <label className="intake__check">
        <input type="checkbox" checked={cfg.thread_context ?? true} onChange={(e) => set("thread_context", e.target.checked)} />
        {t.intake_thread_context}
      </label>
      <p className="intake__meta intake__hint">{t.intake_thread_context_hint}</p>
      {(cfg.thread_context ?? true) && (
        <>
          <label className="intake__field">
            {t.intake_thread_items}
            <input type="number" min={0} value={cfg.thread_context_items ?? 5} onChange={(e) => set("thread_context_items", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          <label className="intake__field">
            {t.intake_thread_chars}
            <input type="number" min={0} step={500} value={cfg.thread_context_chars ?? 4000} onChange={(e) => set("thread_context_chars", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          <label className="intake__field">
            {t.intake_thread_days}
            <input type="number" min={0} value={cfg.thread_context_days ?? 30} onChange={(e) => set("thread_context_days", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          <label className="intake__field">
            {t.intake_thread_group_hours}
            <input type="number" min={0} value={cfg.thread_context_group_hours ?? 2} onChange={(e) => set("thread_context_group_hours", Math.max(0, Number(e.target.value) || 0))} />
          </label>
          <label className="intake__check">
            <input type="checkbox" checked={cfg.thread_context_external ?? true} onChange={(e) => set("thread_context_external", e.target.checked)} />
            {t.intake_thread_external}
          </label>
        </>
      )}
      </section>
      )}
      {activeSec === "verify" && (
      <section className="intake__card">
        <h3 className="intake__card-title">{t.intake_sec_verify}</h3>
      <label className="intake__field">
        {t.intake_set_verify_command}
        <input
          value={cfg.verify_command}
          placeholder="npm test"
          onChange={(e) => set("verify_command", e.target.value)}
        />
      </label>
      <label className="intake__field">
        {t.intake_set_verify_timeout}
        <input
          type="number"
          min={1}
          value={cfg.verify_timeout_secs}
          onChange={(e) => set("verify_timeout_secs", Math.max(1, Number(e.target.value) || 1))}
        />
      </label>
      </section>
      )}
      {activeSec === "db" && remote.connected && cfg.auto_process && (
      <section className="intake__card">
        <h3 className="intake__card-title">{t.intake_db_conns}</h3>
        <fieldset className="intake__dbconns" disabled={readOnly} aria-label={t.intake_db_conns}>
          {serverDbConns.length === 0 ? (
            <p className="intake__meta">{remote.role === "admin" ? t.intake_db_none_admin : t.intake_db_none}</p>
          ) : (
            <ServerDbConns
              conns={serverDbConns}
              picked={cfg.db_conns ?? []}
              readOnly={readOnly}
              onToggle={(id, checked) => {
                const cur = cfg.db_conns ?? [];
                set("db_conns", checked ? [...cur, id] : cur.filter((x) => x !== id));
              }}
              onDeleted={async (id) => {
                setServerDbConns(await listServerDbConns());
                // server 已把它從各專案的設定拿掉；這裡的草稿也同步，避免下次儲存又寫回去。
                set("db_conns", (cfg.db_conns ?? []).filter((x) => x !== id));
              }}
            />
          )}
        </fieldset>
        {!readOnly && (
          <ServerDbSharePanel
            variant="intake"
            serverConns={serverDbConns}
            onShared={async (shared) => {
              setServerDbConns(await listServerDbConns());
              const cur = cfg.db_conns ?? [];
              if (!cur.includes(shared.id)) set("db_conns", [...cur, shared.id]);
            }}
          />
        )}
        <label className="intake__field">
          {t.intake_db_mode}
          <select value={cfg.db_mode ?? "read"} disabled={readOnly} onChange={(e) => set("db_mode", e.target.value as NonNullable<IntakeConfig["db_mode"]>)}>
            <option value="read">{t.intake_db_mode_read}</option>
            <option value="approve">{t.intake_db_mode_approve}</option>
            <option value="write">{t.intake_db_mode_write}</option>
          </select>
        </label>
        {hint(t.intake_db_hint)}
      </section>
      )}
      {activeSec === "mcp" && (!remote.connected || cfg.auto_process) && (
      <section className="intake__card">
        <h3 className="intake__card-title">{t.intake_mcp_sec}</h3>
        {!remote.connected && <p className="intake__meta intake__hint">{t.intake_mcp_local_manage}</p>}
        <fieldset className="intake__dbconns intake__mcp-pick" disabled={readOnly} aria-label={t.intake_mcp_sec}>
          {mcpServers.length === 0 ? (
            <p className="intake__meta">{remote.connected ? (remote.role === "admin" ? t.intake_mcp_pick_none_admin : t.intake_mcp_pick_none) : t.intake_mcp_local_manage}</p>
          ) : (
            mcpServers.map((m) => {
              const picked = (cfg.mcp_servers ?? []).includes(m.id);
              return (
                <label key={m.id} className={m.enabled ? "intake__check" : "intake__check intake__check--off"}>
                  <input
                    type="checkbox"
                    checked={picked}
                    // 停用的伺服器：已勾的可以保留或取消，沒勾的不能新勾（server 也會擋）。
                    disabled={!m.enabled && !picked}
                    onChange={(e) => {
                      const cur = cfg.mcp_servers ?? [];
                      set("mcp_servers", e.target.checked ? [...cur, m.id] : cur.filter((x) => x !== m.id));
                    }}
                  />
                  {m.name}（{m.transport}）
                  {!m.enabled && <span className="intake__tab-chip">{t.intake_mcp_disabled_chip}</span>}
                </label>
              );
            })
          )}
        </fieldset>
        {(cfg.mcp_servers ?? []).length > 0 && <p className="intake__meta intake__hint">{t.intake_mcp_risk}</p>}
        <label className="intake__check">
          <input type="checkbox" disabled={readOnly} checked={cfg.mcp_external ?? false} onChange={(e) => set("mcp_external", e.target.checked)} />
          {t.intake_mcp_external}
        </label>
        {cfg.mcp_external ? <p className="intake__error intake__mcp-warn">{t.intake_mcp_external_warn}</p> : <p className="intake__meta intake__hint">{t.intake_mcp_external_note}</p>}
        {!remote.connected && (
          <fieldset className="intake__dbconns intake__mcp-scope" aria-label={t.intake_mcp_scope_title}>
            <legend>{t.intake_mcp_scope_title}</legend>
            {MCP_SCOPES.map((k) => {
              const effective = (cfg.mcp_tools_scope ?? []).length === 0 ? MCP_SCOPE_DEFAULT : cfg.mcp_tools_scope!;
              return (
                <label key={k} className="intake__check">
                  <input
                    type="checkbox"
                    checked={effective.includes(k)}
                    onChange={(e) => {
                      const next = MCP_SCOPES.filter((x) => (x === k ? e.target.checked : effective.includes(x)));
                      set("mcp_tools_scope", next);
                    }}
                  />
                  {t[`intake_mcp_scope_${k}` as const]}
                </label>
              );
            })}
            <p className="intake__meta intake__hint">{t.intake_mcp_scope_hint}</p>
          </fieldset>
        )}
      </section>
      )}
      {activeSec === "refs" && (
      <section className="intake__card">
        <h3 className="intake__card-title">{t.intake_refs}</h3>
        {hint(t.intake_refs_hint)}
        {refList("shared", t.intake_refs_shared, t.intake_refs_shared_label, t.intake_refs_shared_note)}
        {refList("internal", t.intake_refs_internal, t.intake_refs_internal_label, t.intake_refs_internal_note)}
        <QaExportCard canEdit={!readOnly} remote={remote.connected} projectId={projectId} onError={onError}
          onAttached={(internal, path) => {
            // 後端已把路徑存進這個專案；畫面上的設定也要跟著有，之後按「儲存設定」才不會把它蓋掉。
            const ch = internal ? "internal" : "shared";
            setCfg((c) => (c && !c.reference_folders[ch].includes(path) ? { ...c, reference_folders: { ...c.reference_folders, [ch]: [...c.reference_folders[ch], path] } } : c));
          }} />
      </section>
      )}
      {activeSec === "senders" && (
      <section className={senders.length === 0 ? "intake__card" : "intake__card intake__card--grow"}>
      <h3 className="intake__card-title">{t.intake_senders}</h3>
      <SenderTransfer projectId={projectId} projectName={projectName} readOnly={readOnly} onImported={loadSenders} onError={onError} />
      {cfg.teams_enabled && !readOnly && <TeamsMemberPicker key={projectId} projectId={projectId} onAdded={(a) => void teamsMembersAdded(a)} />}
      <fieldset className="intake__held" disabled={readOnly}>
        <label className="intake__check">
          <input type="checkbox" checked={cfg.held_enabled ?? true} onChange={(e) => set("held_enabled", e.target.checked)} />
          {t.intake_held_enable}
        </label>
        {hint(t.intake_held_hint)}
        {(cfg.held_enabled ?? true) && (
          <div className="intake__held-nums">
            <label className="intake__inline">
              {t.intake_held_days}
              <input type="number" min={1} max={30} aria-label={t.intake_held_days} value={cfg.held_days ?? 7} onChange={(e) => set("held_days", Math.min(30, Math.max(1, Math.floor(Number(e.target.value)) || 1)))} />
            </label>
            <label className="intake__inline">
              {t.intake_held_max}
              <input type="number" min={1} max={100} aria-label={t.intake_held_max} value={cfg.held_max_per_sender ?? 20} onChange={(e) => set("held_max_per_sender", Math.min(100, Math.max(1, Math.floor(Number(e.target.value)) || 1)))} />
            </label>
          </div>
        )}
      </fieldset>
      <ul className="intake__senders">
        {senders.map((s) => (
          <li key={s.address}>
            <span className="intake__sender-main">
              {editingAddr === s.address ? (
                <input
                  autoFocus
                  aria-label={`${t.intake_sender_label} ${displayAddress(s.address)}`}
                  value={editLabel}
                  maxLength={60}
                  placeholder={t.intake_sender_label_ph}
                  onChange={(e) => setEditLabel(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") void saveLabel(s.address);
                    if (e.key === "Escape") setEditingAddr(null);
                  }}
                />
              ) : (
                <>
                  {s.label && <strong>{s.label}</strong>}
                  <span className={s.label ? "intake__sender-addr" : undefined}>
                    {displayAddress(s.address)} · {s.level === "internal" ? t.intake_level_internal : t.intake_level_external}
                  </span>
                </>
              )}
            </span>
            {s.level === "external" && (
              <label>
                <input
                  type="checkbox"
                  checked={s.skip_auth}
                  onChange={(e) => void intakeUpsertSender(projectId, { ...s, skip_auth: e.target.checked }).then(loadSenders)}
                />
                {t.intake_skip_auth}
              </label>
            )}
            <span className="intake__sender-actions">
              {editingAddr === s.address ? (
                <>
                  <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => void saveLabel(s.address)}>
                    {t.intake_sender_label_save}
                  </button>
                  <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setEditingAddr(null)}>
                    {t.intake_sender_label_cancel}
                  </button>
                </>
              ) : (
                <button
                  className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                  aria-label={`${s.label ? t.intake_sender_label_edit : t.intake_sender_label_add} ${displayAddress(s.address)}`}
                  onClick={() => {
                    setEditingAddr(s.address);
                    setEditLabel(s.label ?? "");
                  }}
                >
                  {s.label ? t.intake_sender_label_edit : t.intake_sender_label_add}
                </button>
              )}
              <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_remove} ${displayAddress(s.address)}`} onClick={() => void intakeDeleteSender(projectId, s.address).then(loadSenders)}>
                {t.intake_remove}
              </button>
            </span>
          </li>
        ))}
      </ul>
      <div className="intake__field intake__field--inline">
        <input aria-label={t.intake_sender_address} value={newAddr} placeholder={t.intake_sender_ph} onChange={(e) => setNewAddr(e.target.value)} />
        <select aria-label={t.intake_sender_level} value={newLevel} onChange={(e) => setNewLevel(e.target.value as Level)}>
          <option value="internal">{t.intake_level_internal}</option>
          <option value="external">{t.intake_level_external}</option>
        </select>
        <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={!validAddress(newAddr)} onClick={() => void addSender()}>
          {t.intake_add}
        </button>
      </div>
      {lineUnknown.length > 0 && (
        <div className="intake__unknown" aria-label={t.intake_line_unknown}>
          <h4 className="intake__card-title">{t.intake_line_unknown}</h4>
          <p className="intake__meta intake__hint">{t.intake_line_unknown_hint}</p>
          <ul className="intake__unknown-list">
            {lineUnknown.map((u) => {
              const label = u.name || u.id;
              return (
                <li key={u.id} className="intake__unknown-row">
                  <span className="intake__unknown-kind">{u.kind === "group" ? t.intake_line_kind_group : t.intake_line_kind_user}</span>
                  <span className="intake__unknown-main">
                    <strong>{u.name || t.intake_line_unnamed}</strong>
                    <code>{displayAddress(`line:${u.id}`)}</code>
                  </span>
                  <input
                  className="intake__unknown-label"
                  aria-label={`${t.intake_sender_label} ${label}`}
                  value={unknownLabels[u.id] ?? u.name}
                  maxLength={60}
                  placeholder={t.intake_sender_label_ph}
                  onChange={(e) => setUnknownLabels((m) => ({ ...m, [u.id]: e.target.value }))}
                />
                <span className="intake__unknown-count">{u.count} {t.intake_line_times}{heldCounts[`line:${u.id}`] ? ` · ${t.intake_held_count(heldCounts[`line:${u.id}`])}` : ""}</span>
                  <span className="intake__unknown-actions">
                    <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_line_add_internal} ${label}`} onClick={() => void addLineUnknown(u, "internal")}>
                      {t.intake_line_add_internal}
                    </button>
                    <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_line_add_external} ${label}`} onClick={() => void addLineUnknown(u, "external")}>
                      {t.intake_line_add_external}
                    </button>
                    <button className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" aria-label={`${t.intake_line_ignore} ${label}`} onClick={() => void ignoreLineUnknown(u)}>
                      {t.intake_line_ignore}
                    </button>
                  </span>
                </li>
              );
            })}
          </ul>
        </div>
      )}
      {teamsUnknown.length > 0 && (
        <div className="intake__unknown" aria-label={t.intake_teams_unknown}>
          <h4 className="intake__card-title">{t.intake_teams_unknown}</h4>
          <p className="intake__meta intake__hint">{t.intake_teams_unknown_hint}</p>
          {teamsBots.length > 1 ? teamsGroups.map((g) => (
            <div key={g.id} role="group" aria-label={g.name} className="intake__unknown-group">
              <h5 className="intake__card-title">{g.name}</h5>
              <ul className="intake__unknown-list">{g.rows.map(renderTeamsUnknown)}</ul>
            </div>
          )) : (
            <ul className="intake__unknown-list">{teamsUnknown.map(renderTeamsUnknown)}</ul>
          )}
        </div>
      )}
      {dropped.length > 0 && (
        <p className="intake__meta">
          {t.intake_dropped}：{dropped.map(([r, n]) => `${r} ${n}`).join("、")}
        </p>
      )}
      </section>
      )}
      {isProject && (
      <div className="intake__actions intake__save">
        <button className="aiterm-btn aiterm-btn--primary" onClick={() => void save()}>
          {t.intake_set_save}
        </button>
        {saved && <span className="intake__saved" role="status">✓ {t.intake_set_saved}</span>}
        {dirty && !saved && <span className="intake__dirty" role="status">● {t.intake_unsaved}</span>}
      </div>
      )}
      </fieldset>
      </div>
      </div>
    </div>
  );
}
