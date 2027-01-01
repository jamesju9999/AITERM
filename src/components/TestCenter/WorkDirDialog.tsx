import { useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { intakeServerProjectSetWorkDir, intakeServerProjectWorkDir } from "../../ipc/intake";
import { Field, FormDialog } from "./FormDialog";
import "./index.css";

/** 設定 server 專案的工作資料夾。存得進去但還不能開工時（例如不是 git）留在原地說明原因。 */
export function WorkDirDialog({ projectId, problem, onClose, onSaved }: { projectId: string; problem?: string | null; onClose: () => void; onSaved: () => void | Promise<void> }) {
  const { t } = useLocale();
  const [dir, setDir] = useState("");
  useEffect(() => {
    let live = true;
    intakeServerProjectWorkDir(projectId).then((v) => live && setDir((cur) => cur || v)).catch(() => {});
    return () => {
      live = false;
    };
  }, [projectId]);
  const save = async () => {
    const left = await intakeServerProjectSetWorkDir(projectId, dir.trim());
    await onSaved();
    if (left) throw t.tc_wd_left(left);
  };
  return (
    <FormDialog title={t.tc_wd} action={t.ord_save} onClose={onClose} onSubmit={save}>
      <p className="ac-dialog-desc">{t.tc_wd_desc}</p>
      {problem && <p className="tc-note">{problem}</p>}
      <Field label={t.tc_wd_path} hint={t.tc_wd_hint} value={dir} onChange={setDir} />
    </FormDialog>
  );
}
