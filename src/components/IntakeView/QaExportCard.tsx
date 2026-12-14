import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeQaExportAttach,
  intakeQaExportRun,
  intakeQaExportSetConfig,
  intakeQaExportStatus,
  type IntakeQaExportStatus,
  type IntakeQaSource,
} from "../../ipc/intake";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));
const when = (secs: number) => new Date(secs * 1000).toLocaleString();

/** 與核心 qa_export 的常數相同。 */
export const MIN_INTERVAL = 15;
const SOURCES: IntakeQaSource[] = ["email", "telegram", "web"];

/**
 * 服務台問答 → 知識庫資料夾。只匯出勾選來源裡「已回覆結案」的題目；本機與連 server 時共用
 * （IPC 命令在桌面端自己分流到 server，這裡只要知道能不能改）。
 * 「加入參考資料夾」只加目前這個專案自己的問答資料夾。
 */
export function QaExportCard({
  canEdit, remote, projectId, onError, onAttached,
}: {
  canEdit: boolean;
  remote: boolean;
  projectId: string;
  onError: (m: string | null) => void;
  /** 加入成功後通知（設定頁要把路徑併進畫面上的設定，免得之後「儲存設定」蓋掉）。 */
  onAttached?: (internal: boolean, path: string) => void;
}) {
  const { t } = useLocale();
  const [st, setSt] = useState<IntakeQaExportStatus | null>(null);
  const [enabled, setEnabled] = useState(false);
  const [interval, setIntervalMin] = useState(60);
  const [sources, setSources] = useState<IntakeQaSource[]>([]);
  const [internal, setInternal] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  const apply = useCallback((s: IntakeQaExportStatus) => {
    setSt(s);
    setEnabled(s.config.enabled);
    setIntervalMin(s.config.interval_minutes);
    setSources(s.config.sources);
  }, []);

  useEffect(() => {
    let live = true;
    intakeQaExportStatus().then((s) => live && apply(s)).catch((e) => live && onError(errText(e)));
    return () => {
      live = false;
    };
  }, [apply, onError]);

  const intervalBad = !Number.isFinite(interval) || interval < MIN_INTERVAL;
  const dirty = !!st && (enabled !== st.config.enabled || interval !== st.config.interval_minutes || sources.slice().sort().join() !== st.config.sources.slice().sort().join());
  const label = (s: IntakeQaSource) => (s === "email" ? t.intake_qa_src_email : s === "telegram" ? t.intake_qa_src_telegram : t.intake_qa_src_web);

  const act = async (fn: () => Promise<unknown>, done?: (r: unknown) => string) => {
    setBusy(true);
    setMsg(null);
    try {
      const r = await fn();
      apply(await intakeQaExportStatus());
      if (done) setMsg(done(r));
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const toggle = (s: IntakeQaSource) => setSources((c) => (c.includes(s) ? c.filter((x) => x !== s) : [...c, s]));

  return (
    <div className="intake__refs" role="group" aria-label={t.intake_qa_title}>
      <h4 className="intake__group-title">{t.intake_qa_title}</h4>
      <p className="intake__meta intake__hint">{t.intake_qa_intro}</p>
      {!canEdit && <p className="intake__meta intake__readonly" role="note">{t.intake_qa_readonly}</p>}
      {remote && <p className="intake__meta intake__warn" role="note">{t.intake_qa_server_note}</p>}
      {st && (
        <>
          <p className="intake__meta">{t.intake_qa_folder.replace("{path}", st.root)}</p>
          <div className="intake__field">
            <strong>{t.intake_qa_pick}</strong>
            <div style={{ display: "flex", flexDirection: "column", gap: 6, marginTop: 6 }}>
              {SOURCES.map((s) => {
                const c = st.sources.find((x) => x.source === s);
                return (
                  <label key={s} style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <input type="checkbox" disabled={!canEdit} checked={sources.includes(s)} onChange={() => toggle(s)} />
                    <span>{label(s)}</span>
                    <span className="intake__meta">{t.intake_qa_count.replace("{n}", String(c?.eligible ?? 0)).replace("{done}", String(c?.exported ?? 0))}</span>
                  </label>
                );
              })}
            </div>
          </div>
          <div className="intake__field intake__field--inline" style={{ flexWrap: "wrap", alignItems: "center", gap: 12 }}>
            <label style={{ whiteSpace: "nowrap" }}>
              <input type="checkbox" disabled={!canEdit} checked={enabled} onChange={(e) => setEnabled(e.target.checked)} /> {t.intake_qa_enable}
            </label>
            <label style={{ whiteSpace: "nowrap" }}>
              {t.intake_qa_interval}{" "}
              <input type="number" min={MIN_INTERVAL} disabled={!canEdit} value={interval} aria-label={t.intake_qa_interval}
                onChange={(e) => setIntervalMin(Number(e.target.value))} style={{ width: 80 }} />
            </label>
            {intervalBad && <span className="intake__error" role="alert">{t.intake_qa_interval_bad.replace("{min}", String(MIN_INTERVAL))}</span>}
          </div>
          {canEdit && (
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={busy || !dirty || intervalBad}
                onClick={() => void act(() => intakeQaExportSetConfig({ enabled, interval_minutes: interval, sources }), () => t.intake_qa_saved)}>
                {t.intake_qa_save}
              </button>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || dirty || st.config.sources.length === 0}
                onClick={() => void act(() => intakeQaExportRun(), (r) => t.intake_qa_ran.replace("{n}", String((r as { last_count: number }).last_count)))}>
                {t.intake_qa_run_now}
              </button>
              {dirty && <span className="intake__meta intake__hint">{t.intake_qa_save_first}</span>}
            </div>
          )}
          {st.run.last_run_at ? (
            <p className="intake__meta">
              {t.intake_qa_last.replace("{time}", when(st.run.last_run_at)).replace("{n}", String(st.run.last_count))}
              {st.run.last_result === "error" && <span className="intake__error"> {st.run.last_error}</span>}
            </p>
          ) : (
            <p className="intake__meta">{t.intake_qa_never}</p>
          )}
          {canEdit && (
            <div className="intake__field intake__field--inline" role="group" aria-label={t.intake_qa_attach_title}>
              <span className="intake__meta">{t.intake_qa_attach_title}</span>
              <select aria-label={t.intake_tsync_attach_group} value={internal ? "internal" : "shared"} onChange={(e) => setInternal(e.target.value === "internal")}>
                <option value="shared">{t.intake_tsync_attach_shared}</option>
                <option value="internal">{t.intake_tsync_attach_internal}</option>
              </select>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || !projectId}
                onClick={() => void act(() => intakeQaExportAttach(projectId, internal), (r) => {
                  const x = r as { added: boolean; path: string };
                  if (x.added) onAttached?.(internal, x.path);
                  return x.added ? t.intake_tsync_attach_done.replace("{path}", x.path) : t.intake_tsync_attach_already.replace("{path}", x.path);
                })}>
                {t.intake_tsync_attach_btn}
              </button>
            </div>
          )}
          {msg && <p className="intake__meta" role="status">{msg}</p>}
        </>
      )}
    </div>
  );
}
