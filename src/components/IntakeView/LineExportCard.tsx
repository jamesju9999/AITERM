import { useCallback, useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeLineExportAttach,
  intakeLineExportRun,
  intakeLineExportSetConfig,
  intakeLineExportStatus,
  intakeProjects,
  type IntakeLineExportStatus,
  type IntakeProject,
} from "../../ipc/intake";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));
const when = (secs: number) => new Date(secs * 1000).toLocaleString();

/** 與核心 line_export 的常數相同。 */
export const MIN_INTERVAL = 15;

/**
 * LINE 群組 → 知識庫資料夾。只匯出勾選的群組；本機與連 server 時共用
 * （IPC 命令在桌面端自己分流到 server，這裡只要知道能不能改）。
 */
export function LineExportCard({ canEdit, remote, onError }: { canEdit: boolean; remote: boolean; onError: (m: string | null) => void }) {
  const { t } = useLocale();
  const [st, setSt] = useState<IntakeLineExportStatus | null>(null);
  const [enabled, setEnabled] = useState(false);
  const [interval, setIntervalMin] = useState(60);
  const [chats, setChats] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const [projects, setProjects] = useState<IntakeProject[]>([]);
  const [attach, setAttach] = useState({ project: "", internal: false });

  const apply = useCallback((s: IntakeLineExportStatus) => {
    setSt(s);
    setEnabled(s.config.enabled);
    setIntervalMin(s.config.interval_minutes);
    setChats(s.config.chats);
  }, []);

  useEffect(() => {
    let live = true;
    intakeLineExportStatus().then((s) => live && apply(s)).catch((e) => live && onError(errText(e)));
    intakeProjects().then((p) => live && setProjects(p.projects)).catch(() => {});
    return () => {
      live = false;
    };
  }, [apply, onError]);

  const intervalBad = !Number.isFinite(interval) || interval < MIN_INTERVAL;
  const dirty = !!st && (enabled !== st.config.enabled || interval !== st.config.interval_minutes || chats.slice().sort().join() !== st.config.chats.slice().sort().join());

  const act = async (fn: () => Promise<unknown>, done?: (r: unknown) => string) => {
    setBusy(true);
    setMsg(null);
    try {
      const r = await fn();
      apply(await intakeLineExportStatus());
      if (done) setMsg(done(r));
      onError(null);
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const toggle = (chat: string) => setChats((c) => (c.includes(chat) ? c.filter((x) => x !== chat) : [...c, chat]));

  return (
    <div className="intake__card intake__line-channel-card" role="group" aria-label={t.intake_lexp_title}>
      <h5 className="intake__card-title">{t.intake_lexp_title}</h5>
      <p className="intake__meta intake__hint">{t.intake_lexp_intro}</p>
      {!canEdit && <p className="intake__meta intake__readonly" role="note">{t.intake_lexp_readonly}</p>}
      {remote && <p className="intake__meta intake__warn" role="note">{t.intake_lexp_server_note}</p>}
      {st && (
        <>
          <p className="intake__meta">{t.intake_lexp_folder.replace("{path}", st.root)}</p>
          <div className="intake__field">
            <strong>{t.intake_lexp_pick}</strong>
            {st.chats.length === 0 && <p className="intake__meta intake__hint">{t.intake_lexp_no_chats}</p>}
            <div style={{ display: "flex", flexDirection: "column", gap: 6, marginTop: 6 }}>
              {st.chats.map((c) => (
                <label key={c.chat} style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <input type="checkbox" disabled={!canEdit} checked={chats.includes(c.chat)} onChange={() => toggle(c.chat)} />
                  <span>{c.name}</span>
                  <span className="intake__meta">{t.intake_lexp_count.replace("{n}", String(c.messages))}</span>
                </label>
              ))}
            </div>
          </div>
          <div className="intake__field intake__field--inline" style={{ flexWrap: "wrap", alignItems: "center", gap: 12 }}>
            <label style={{ whiteSpace: "nowrap" }}>
              <input type="checkbox" disabled={!canEdit} checked={enabled} onChange={(e) => setEnabled(e.target.checked)} /> {t.intake_lexp_enable}
            </label>
            <label style={{ whiteSpace: "nowrap" }}>
              {t.intake_lexp_interval}{" "}
              <input type="number" min={MIN_INTERVAL} disabled={!canEdit} value={interval} aria-label={t.intake_lexp_interval}
                onChange={(e) => setIntervalMin(Number(e.target.value))} style={{ width: 80 }} />
            </label>
            {intervalBad && <span className="intake__error" role="alert">{t.intake_lexp_interval_bad.replace("{min}", String(MIN_INTERVAL))}</span>}
          </div>
          {canEdit && (
            <div className="intake__field intake__field--inline">
              <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={busy || !dirty || intervalBad}
                onClick={() => void act(() => intakeLineExportSetConfig({ enabled, interval_minutes: interval, chats }), () => t.intake_lexp_saved)}>
                {t.intake_lexp_save}
              </button>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || dirty || st.config.chats.length === 0}
                onClick={() => void act(() => intakeLineExportRun(), (r) => t.intake_lexp_ran.replace("{n}", String((r as { last_count: number }).last_count)))}>
                {t.intake_lexp_run_now}
              </button>
              {dirty && <span className="intake__meta intake__hint">{t.intake_lexp_save_first}</span>}
            </div>
          )}
          {st.run.last_run_at ? (
            <p className="intake__meta">
              {t.intake_lexp_last.replace("{time}", when(st.run.last_run_at)).replace("{n}", String(st.run.last_count))}
              {st.run.last_result === "error" && <span className="intake__error"> {st.run.last_error}</span>}
            </p>
          ) : (
            <p className="intake__meta">{t.intake_lexp_never}</p>
          )}
          {canEdit && (
            <div className="intake__field intake__field--inline" role="group" aria-label={t.intake_tsync_attach_title}>
              <span className="intake__meta">{t.intake_tsync_attach_title}</span>
              <select aria-label={t.intake_tsync_attach_project} value={attach.project}
                onFocus={() => void intakeProjects().then((p) => setProjects(p.projects)).catch(() => {})}
                onChange={(e) => setAttach((a) => ({ ...a, project: e.target.value }))}>
                <option value="">—</option>
                {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
              </select>
              <select aria-label={t.intake_tsync_attach_group} value={attach.internal ? "internal" : "shared"}
                onChange={(e) => setAttach((a) => ({ ...a, internal: e.target.value === "internal" }))}>
                <option value="shared">{t.intake_tsync_attach_shared}</option>
                <option value="internal">{t.intake_tsync_attach_internal}</option>
              </select>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || !attach.project}
                onClick={() => void act(() => intakeLineExportAttach(attach.project, attach.internal),
                  (r) => (r as { added: boolean; path: string }).added ? t.intake_tsync_attach_done.replace("{path}", (r as { path: string }).path) : t.intake_tsync_attach_already.replace("{path}", (r as { path: string }).path))}>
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
