import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";

import { useLocale } from "../../contexts/LocaleContext";
import { useIntakeRemote } from "../../hooks/useIntakeRemote";
import { intakeServerProjectCreate } from "../../ipc/intake";
import { createProject } from "../../ipc/projects";
import "./index.css";

/**
 * 全 AITerm 共用的「新增專案」。`where` 沒給就讓人選放在共用 server 還是這台電腦；
 * 只看得到其中一種的地方（服務台、測試中心、本機對應）指定那一種，免得建了卻看不到。
 * 建在 server 的，回報的 id 帶 `remote:`，跟專案清單一致。
 */
export function ProjectCreateDialog({
  where,
  needCode = false,
  onClose,
  onCreated,
}: {
  where?: "local" | "server";
  /** 一定要先選程式碼資料夾（建好馬上就要在裡面做事）。 */
  needCode?: boolean;
  onClose: () => void;
  onCreated: (projectId: string) => void;
}) {
  const { t } = useLocale();
  const remote = useIntakeRemote();
  const admin = remote.connected && remote.role === "admin";
  const [picked, setPicked] = useState<"local" | "server" | null>(null);
  const place = where ?? (admin ? (picked ?? "server") : "local");
  const shared = place === "server";
  const [workDir, setWorkDir] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const pickCode = async () => {
    const dir = await open({ directory: true, defaultPath: code || undefined });
    if (typeof dir !== "string") return;
    setCode(dir);
    // 名稱通常就是資料夾名稱，還沒填就先帶入。
    setName((cur) => cur || (dir.split(/[\\/]+/).filter(Boolean).pop() ?? ""));
  };

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      if (shared) {
        const row = await intakeServerProjectCreate(name.trim(), workDir.trim());
        onCreated(`remote:${row.id}`);
        return;
      }
      const id = await createProject({ codeDir: code.trim(), name: name.trim(), description });
      onCreated(id);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const ready = name.trim().length > 0 && (shared || !needCode || code.trim().length > 0) && !busy;

  // 建立中不關：關掉對話框也停不下已經送出的建立。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [busy, onClose]);

  return (
    <div className="task-dialog-backdrop">
      <div className="task-dialog" role="dialog" aria-label={t.proj_new} onClick={(e) => e.stopPropagation()}>
        <h3 className="task-dialog-title">{t.proj_new}</h3>

        {!where && !remote.connected && <div className="task-field-hint">{t.proj_where_offline}</div>}
        {!where && remote.connected && (
          <div className="task-field" role="radiogroup" aria-label={t.proj_where}>
            <span className="task-field-label">{t.proj_where}</span>
            {(["server", "local"] as const).map((x) => (
              <label key={x} className="project-where">
                <input type="radio" name="project-where" checked={place === x} disabled={busy || (x === "server" && !admin)} onChange={() => setPicked(x)} />
                <span>
                  {x === "server" ? t.proj_where_server : t.proj_where_local}
                  <span className="task-field-hint">{x === "local" ? t.proj_where_local_hint : admin ? t.proj_where_server_hint : t.proj_where_admin}</span>
                </span>
              </label>
            ))}
          </div>
        )}

        <label className="task-field">
          <span className="task-field-label">{t.proj_create_name}</span>
          <input
            className="task-field-input"
            data-testid="project-create-name"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
        </label>

        {shared && (
          <label className="task-field">
            <span className="task-field-label">{t.intake_srv_project_workdir}</span>
            <input
              className="task-field-input"
              data-testid="project-create-workdir"
              value={workDir}
              onChange={(e) => setWorkDir(e.target.value)}
              spellCheck={false}
            />
            <span className="task-field-hint">{t.proj_workdir_hint}</span>
          </label>
        )}

        {!shared && (<>
        <label className="task-field">
          <span className="task-field-label">{needCode ? t.prj_code : t.proj_create_code}</span>
          <div className="task-field-row">
            <input
              className="task-field-input"
              value={code}
              onChange={(e) => setCode(e.target.value)}
              spellCheck={false}
              data-testid="project-create-code"
            />
            <button
              type="button"
              className="tb-btn tb-btn--ghost"
              data-testid="project-create-browse"
              onClick={() => void pickCode()}
            >
              {t.proj_create_browse}
            </button>
          </div>
          <span className="task-field-hint">{t.proj_create_code_hint}</span>
        </label>

        <label className="task-field">
          <span className="task-field-label">{t.proj_create_desc}</span>
          <input
            className="task-field-input"
            data-testid="project-create-desc"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
          />
        </label>
        </>)}
        {error && <div className="task-field-hint task-field-hint--bad" role="alert">{error}</div>}

        <div className="task-dialog-actions">
          <button className="tb-btn tb-btn--ghost" disabled={busy} onClick={onClose}>
            {t.proj_create_cancel}
          </button>
          <button
            className="tb-btn tb-btn--primary"
            data-testid="project-create-submit"
            disabled={!ready}
            onClick={() => void submit()}
          >
            {t.proj_create_submit}
          </button>
        </div>
      </div>
    </div>
  );
}
