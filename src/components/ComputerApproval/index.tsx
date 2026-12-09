import { useEffect, useRef, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import {
  onComputerApproval,
  resolveComputerApproval,
  type ApprovalDecision,
  type ComputerApprovalRequest,
} from "../../ipc/computer";
import { unlistenOnCleanup } from "../../lib/eventSubscription";
import "../CloseConfirmDialog/styles.css";

/**
 * AI 要操作其他 App 時的授權對話框。掛在永遠存在的外殼（TerminalApp）：
 * 請求多半來自外部 MCP 客戶端，不能等某個分頁剛好掛載才聽得到。
 * 同時來多個請求就排隊，一次顯示一個。
 */
export function ComputerApprovalDialog() {
  const { t } = useLocale();
  const [queue, setQueue] = useState<ComputerApprovalRequest[]>([]);
  // 同一個事件被處理兩次的保險（見 TerminalApp 對 unlisten 失敗的註解）。
  const seenRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    return unlistenOnCleanup(
      onComputerApproval((req) => {
        if (seenRef.current.has(req.id)) return;
        seenRef.current.add(req.id);
        setQueue((q) => [...q, req]);
      }),
      "computer://approval-request",
    );
  }, []);

  const current = queue[0];
  if (!current) return null;

  const answer = (decision: ApprovalDecision) => {
    // 就算回覆失敗（已逾時），也要關掉對話框，否則會卡住後面的請求。
    void resolveComputerApproval(current.id, decision).catch(() => {});
    setQueue((q) => q.slice(1));
  };

  if (current.kind === "command" || current.kind === "db_write") {
    // 終端機指令與資料庫寫入：顯示完整內容與風險；沒有「永遠允許」（每次都要各自判斷）。
    const isDb = current.kind === "db_write";
    const title = isDb ? t.db_write_approval_title : t.terminal_approval_title;
    return (
      <div className="aiterm-close-overlay" role="dialog" aria-modal="true" aria-label={title}>
        <div className="aiterm-close-dialog">
          <h3 className="aiterm-close-dialog-title">{title}</h3>
          <div className="aiterm-close-dialog-body">
            {isDb && <p style={{ margin: "0 0 8px" }}>{t.db_write_approval_conn.replace("{name}", current.app)}</p>}
            <pre style={{ whiteSpace: "pre-wrap", wordBreak: "break-all", margin: 0 }}>{current.detail}</pre>
          </div>
          <div className="aiterm-close-dialog-actions">
            <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={() => answer("deny")}>
              {t.computer_approval_deny}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--danger-solid" onClick={() => answer("allow_once")}>
              {t.computer_approval_allow}
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (current.kind === "tool") {
    // 使用者把某個 MCP 工具設成「每次詢問」：只有允許這次／拒絕，沒有「永遠允許」。
    return (
      <div className="aiterm-close-overlay" role="dialog" aria-modal="true" aria-label={t.mcp_tool_approval_title}>
        <div className="aiterm-close-dialog">
          <h3 className="aiterm-close-dialog-title">{t.mcp_tool_approval_title}</h3>
          <div className="aiterm-close-dialog-body">
            <p style={{ margin: "0 0 8px" }}>{t.mcp_tool_approval_body.replace("{tool}", current.action)}</p>
            <pre style={{ whiteSpace: "pre-wrap", wordBreak: "break-all", margin: 0 }}>{current.detail}</pre>
          </div>
          <div className="aiterm-close-dialog-actions">
            <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={() => answer("deny")}>
              {t.computer_approval_deny}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--danger-solid" onClick={() => answer("allow_once")}>
              {t.mcp_tool_approval_allow}
            </button>
          </div>
        </div>
      </div>
    );
  }

  const destructive = current.kind === "destructive";
  const title = (destructive ? t.computer_approval_destructive_title : t.computer_approval_first_title)
    .replace("{app}", current.app);
  const body = (destructive ? t.computer_approval_destructive_body : t.computer_approval_first_body)
    .replace("{app}", current.app)
    .replace("{action}", current.action)
    .replace("{detail}", current.detail);

  return (
    <div className="aiterm-close-overlay" role="dialog" aria-modal="true" aria-label={title}>
      <div className="aiterm-close-dialog">
        <h3 className="aiterm-close-dialog-title">{title}</h3>
        <div className="aiterm-close-dialog-body">{body}</div>
        <div className="aiterm-close-dialog-actions">
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={() => answer("deny")}>
            {t.computer_approval_deny}
          </button>
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={() => answer("allow_once")}>
            {destructive ? t.computer_approval_allow : t.computer_approval_once}
          </button>
          {!destructive && (
            <button type="button" className="aiterm-btn aiterm-btn--danger-solid" onClick={() => answer("allow_always")}>
              {t.computer_approval_always}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
