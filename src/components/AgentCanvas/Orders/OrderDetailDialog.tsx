import { useEffect, useState } from "react";

import { useLocale } from "../../../contexts/LocaleContext";
import { cancelOrder, decideOrder, getOrder, getOrderDiff, moveOrder, openOrderFile, retryOrder, type OrderDetail, type OrderDiff, type OrderSummary } from "../../../ipc/orders";
import { MarkdownText } from "../../../lib/markdown";
import { isEnded, orderTone } from "./orderView";

/** 差異裡一行的樣式：新增、刪除、段落標題。 */
const lineClass = (l: string): string | undefined =>
  l.startsWith("+++") || l.startsWith("---") || l.startsWith("diff ") ? "ac-diff-file" : l.startsWith("+") ? "ac-diff-add" : l.startsWith("-") ? "ac-diff-del" : l.startsWith("@@") ? "ac-diff-hunk" : undefined;

/** 工單詳情與審核。核准送出的是畫面上這一版；期間換了新版本時 server 會拒絕，不會合併到沒看過的內容。 */
export function OrderDetailDialog({
  orderId,
  summary,
  onClose,
  onChanged,
  onOpenVerify,
}: {
  orderId: string;
  /** 列表上最新的狀態；變了就重讀內容。 */
  summary: OrderSummary | undefined;
  onClose: () => void;
  onChanged: () => Promise<void>;
  onOpenVerify: (cardId: string) => void;
}) {
  const { t, locale } = useLocale();
  const [detail, setDetail] = useState<OrderDetail | null>(null);
  const [diff, setDiff] = useState<{ sha: string; view: OrderDiff } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** 正在填退回理由的版本；換了版本就收起來（已寫的字留著），不會退回沒看過的那一版。 */
  const [rejectingFor, setRejectingFor] = useState<string | null>(null);
  const [reason, setReason] = useState("");
  /** 按過第一下、等第二下確認的動作；同樣只對當時的版本有效。 */
  const [confirmingFor, setConfirmingFor] = useState<{ what: "approve" | "cancel"; version: string } | null>(null);

  const revision = JSON.stringify(summary);
  useEffect(() => {
    let alive = true;
    getOrder(orderId)
      .then((d) => alive && setDetail(d))
      .catch((e) => alive && setError(String(e)));
    return () => {
      alive = false;
    };
  }, [orderId, revision]);

  const awaiting = detail?.awaiting ?? null;
  const version = awaiting ? `${awaiting.gate}:${awaiting.sha}` : "";
  const rejecting = !!awaiting && rejectingFor === version;
  const confirming = confirmingFor?.version === version ? confirmingFor.what : null;
  // 有整合好的版本才有差異可看：等合併審核時，以及完成之後。
  const diffSha = awaiting?.gate === "merge" ? awaiting.sha : (detail?.merged_sha ?? null);
  useEffect(() => {
    if (!diffSha) return;
    let alive = true;
    getOrderDiff(orderId)
      .then((view) => alive && setDiff({ sha: diffSha, view }))
      .catch((e) => alive && setError(String(e)));
    return () => {
      alive = false;
    };
  }, [orderId, diffSha]);
  const shownDiff = diff && diff.sha === diffSha ? diff.view : null;

  const act = async (f: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    setConfirmingFor(null);
    try {
      await f();
      setRejectingFor(null);
      setReason("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
      // 失敗也要重讀：最常見的原因就是這一版已經換掉了。
      await onChanged();
      await getOrder(orderId).then(setDetail).catch(() => {});
    }
  };
  const twice = (what: "approve" | "cancel", f: () => Promise<void>) => (confirming === what ? void act(f) : setConfirmingFor({ what, version }));
  const when = (s: number) => new Date(s * 1000).toLocaleString(locale);
  // 合併審核一定要先看得到差異才能核准。
  const canApprove = awaiting && (awaiting.gate === "spec" || shownDiff);

  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog ac-order-dialog" role="dialog" aria-label={detail?.title ?? t.ord_title}>
        <h3 className="task-dialog-title">{detail?.title ?? t.ord_loading}</h3>
        {detail && (
          <>
            <p className="ac-dialog-desc">
              <span className={`ac-order-badge ac-order--${orderTone(detail)}`} data-testid="order-stage">
                {t.ord_stage(detail.stage)}
              </span>{" "}
              {detail.total > 0 && `${t.ord_progress(detail.passed, detail.total)} · `}
              {t.ord_created(detail.created_by, when(detail.created_at))}
            </p>
            {detail.problems.length > 0 && !isEnded(detail) && (
              <div className="ac-order-note ac-order-note--bad" data-testid="order-problems">
                <b>{t.ord_needs_help}</b>
                {detail.problems.map((p) => <pre key={p}>{p}</pre>)}
              </div>
            )}
            <details className="ac-order-section">
              <summary>{t.ord_requirement}</summary>
              <pre>{detail.requirement}</pre>
            </details>
            {detail.files.length > 0 && (
              <details className="ac-order-section" open={awaiting?.gate === "spec"}>
                <summary>{t.ord_files}（{detail.files.length}）</summary>
                <ul>
                  {detail.files.map((f) => (
                    <li key={f.name}>
                      <button type="button" className="ac-order-file" title={t.ord_files_open} onClick={() => { setError(null); openOrderFile(orderId, f.name).catch((e) => setError(String(e))); }}>
                        {f.name}
                      </button>
                    </li>
                  ))}
                </ul>
              </details>
            )}
            {detail.spec && (
              <details className="ac-order-section" open={awaiting?.gate === "spec"}>
                <summary>{t.ord_spec}</summary>
                <div className="ac-order-spec"><MarkdownText text={detail.spec} /></div>
              </details>
            )}
            {detail.test_command != null && awaiting?.gate === "spec" && (
              <div className="ac-order-note" data-testid="order-test-command">
                <b>{detail.test_command ? t.ord_test_command : t.ord_test_command_none}</b>
                {detail.test_command && <pre>{detail.test_command}</pre>}
              </div>
            )}
            {diffSha && (
              <details className="ac-order-section" open>
                <summary>{t.ord_diff}{shownDiff && ` (${shownDiff.files.length})`}</summary>
                {!shownDiff && <p className="ac-order-hint">{t.ord_loading}</p>}
                {shownDiff && (
                  <>
                    <pre className="ac-order-files">{shownDiff.files.join("\n")}</pre>
                    <pre className="ac-order-diff" data-testid="order-diff">
                      {shownDiff.patch.split("\n").map((l, i) => <span key={i} className={lineClass(l)}>{l + "\n"}</span>)}
                    </pre>
                    {shownDiff.truncated && <p className="ac-bad-text">{t.ord_diff_truncated}</p>}
                  </>
                )}
              </details>
            )}
            {detail.test_report && (
              <details className="ac-order-section">
                <summary>{t.ord_tests}</summary>
                <pre>{detail.test_report}</pre>
              </details>
            )}
            {detail.decisions.length > 0 && (
              <details className="ac-order-section">
                <summary>{t.ord_history}</summary>
                <ul>
                  {detail.decisions.map((d) => (
                    <li key={d.id}>
                      {when(d.decided_at)} · {d.decided_by} · {t.ord_gate(d.gate)}：{d.decision === "approve" ? t.ord_approved : t.ord_rejected}
                      {d.reason && `（${d.reason}）`}
                    </li>
                  ))}
                </ul>
              </details>
            )}
            <details className="ac-order-section">
              <summary>{t.ord_cards(detail.cards.length)}</summary>
              <ul>
                {detail.cards.map((c) => (
                  <li key={c.id}>
                    {c.title} · {c.status === "done" ? (c.outcome !== "success" ? t.ord_card_failed : c.verdict === "fail" ? t.ord_card_not_passed : t.ord_card_done) : c.status === "running" ? t.ord_card_running : t.ord_card_waiting}
                  </li>
                ))}
              </ul>
            </details>
            {awaiting && !detail.can_review && <p className="ac-order-hint">{t.ord_not_reviewer}</p>}
            {rejecting && (
              <label className="task-field">
                <span className="task-field-label">{t.ord_reject_reason}</span>
                <textarea className="task-field-input" rows={4} autoFocus value={reason} onChange={(e) => setReason(e.target.value)} />
              </label>
            )}
          </>
        )}
        {error && <p className="ac-bad-text" role="alert">{error}</p>}
        <div className="task-dialog-actions">
          {detail && !isEnded(detail) && detail.can_manage && (
            <button type="button" className="aiterm-btn aiterm-btn--ghost ac-order-cancel" disabled={busy} onClick={() => twice("cancel", () => cancelOrder(orderId))}>
              {confirming === "cancel" ? t.ord_cancel_confirm : t.ord_cancel}
            </button>
          )}
          {detail?.status === "queued" && detail.can_manage && (
            <>
              <button type="button" className="aiterm-btn aiterm-btn--secondary" disabled={busy} onClick={() => void act(() => moveOrder(orderId, true))}>{t.ord_earlier}</button>
              <button type="button" className="aiterm-btn aiterm-btn--secondary" disabled={busy} onClick={() => void act(() => moveOrder(orderId, false))}>{t.ord_later}</button>
            </>
          )}
          {detail?.verify_card_id && (
            <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={() => { onClose(); onOpenVerify(detail.verify_card_id!); }}>
              {t.ord_verify_report}
            </button>
          )}
          {detail?.status === "active" && detail.problems.length > 0 && detail.can_review && (
            <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy} onClick={() => void act(() => retryOrder(orderId))}>{t.ord_retry}</button>
          )}
          {awaiting && detail?.can_review && (
            <>
              <button
                type="button"
                className="aiterm-btn aiterm-btn--secondary"
                disabled={busy || (rejecting && !reason.trim())}
                onClick={() => (rejecting ? void act(() => decideOrder(orderId, awaiting.gate, awaiting.sha, false, reason.trim())) : setRejectingFor(version))}
              >
                {rejecting ? t.ord_reject_send : t.ord_reject}
              </button>
              {!rejecting && (
                <button type="button" className="aiterm-btn aiterm-btn--primary" disabled={busy || !canApprove} onClick={() => twice("approve", () => decideOrder(orderId, awaiting.gate, awaiting.sha, true, "", detail.test_command ?? ""))}>
                  {confirming === "approve" ? t.ord_approve_confirm(awaiting.gate) : t.ord_approve(awaiting.gate)}
                </button>
              )}
            </>
          )}
          <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={() => (rejecting ? setRejectingFor(null) : onClose())}>
            {rejecting ? t.cancel : t.ord_close}
          </button>
        </div>
      </div>
    </div>
  );
}
