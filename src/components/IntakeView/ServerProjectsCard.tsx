import { useCallback, useEffect, useState } from "react";
import { intakeProjects, intakeServerProjectCreate, intakeServerProjectDelete, intakeServerProjectRename, type IntakeProject } from "../../ipc/intake";
import { WorkDirDialog } from "../TestCenter/WorkDirDialog";
import { useLocale } from "../../contexts/LocaleContext";

function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** 連到 server 時：新增、改名、刪除專案（只有管理員）。原本只能在 server 那台機器上用命令列做。 */
export function ServerProjectsCard({ onError, onChanged }: { onError: (m: string | null) => void; onChanged: () => void }) {
  const { t } = useLocale();
  const [projects, setProjects] = useState<IntakeProject[]>([]);
  const [name, setName] = useState("");
  const [workDir, setWorkDir] = useState("");
  const [editing, setEditing] = useState<{ id: string; name: string } | null>(null);
  const [confirmDel, setConfirmDel] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [dirOf, setDirOf] = useState<string | null>(null);

  const load = useCallback(() => {
    intakeProjects()
      .then((v) => setProjects(v.projects))
      .catch(() => {});
  }, []);
  useEffect(load, [load]);

  async function run(fn: () => Promise<unknown>) {
    setBusy(true);
    onError(null);
    try {
      await fn();
      load();
      onChanged();
    } catch (e) {
      onError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <fieldset className="intake__mailcard">
      <div className="intake__mailcard-head">
        <strong>{t.intake_srv_projects}</strong>
      </div>
      <ul className="intake__srvlist">
        {projects.map((p) => (
          <li key={p.id} className="intake__srvlist-row">
            {editing?.id === p.id ? (
              <>
                <input aria-label={t.intake_srv_project_name} value={editing.name} onChange={(e) => setEditing({ id: p.id, name: e.target.value })} />
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || editing.name.trim() === ""} onClick={() => void run(async () => { await intakeServerProjectRename(p.id, editing.name.trim()); setEditing(null); })}>
                  {t.save}
                </button>
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setEditing(null)}>
                  {t.cancel}
                </button>
              </>
            ) : (
              <>
                <span className="intake__srvlist-name">{p.name}</span>
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => setEditing({ id: p.id, name: p.name })}>
                  {t.intake_srv_rename}
                </button>
                <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => setDirOf(p.id)}>
                  {t.tc_wd}
                </button>
                {confirmDel === p.id ? (
                  <>
                    <span className="intake__mailcard-state" role="alert">{t.intake_srv_project_delete_warn}</span>
                    <button type="button" className="aiterm-btn aiterm-btn--danger aiterm-btn--sm" disabled={busy} onClick={() => void run(async () => { await intakeServerProjectDelete(p.id); setConfirmDel(null); })}>
                      {t.intake_srv_project_delete_confirm}
                    </button>
                    <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setConfirmDel(null)}>
                      {t.cancel}
                    </button>
                  </>
                ) : (
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => setConfirmDel(p.id)}>
                    {t.intake_srv_project_delete}
                  </button>
                )}
              </>
            )}
          </li>
        ))}
        {projects.length === 0 && <li className="intake__mailcard-hint">{t.intake_srv_projects_empty}</li>}
      </ul>
      <div className="intake__mailcard-row">
        <input aria-label={t.intake_srv_project_name} placeholder={t.intake_srv_project_name} value={name} onChange={(e) => setName(e.target.value)} />
        <input aria-label={t.intake_srv_project_workdir} placeholder={t.intake_srv_project_workdir} value={workDir} onChange={(e) => setWorkDir(e.target.value)} />
        <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy || name.trim() === ""} onClick={() => void run(async () => { await intakeServerProjectCreate(name.trim(), workDir.trim()); setName(""); setWorkDir(""); })}>
          {t.intake_srv_project_add}
        </button>
      </div>
      <p className="intake__mailcard-hint">{t.intake_srv_projects_hint}</p>
      {dirOf && <WorkDirDialog projectId={dirOf} onClose={() => setDirOf(null)} onSaved={onChanged} />}
    </fieldset>
  );
}
