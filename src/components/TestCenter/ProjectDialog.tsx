import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { intakeServerProjectCreate } from "../../ipc/intake";
import { Field, FormDialog } from "./FormDialog";

/** 在 server 上新增專案（管理員）。服務台要先有專案才進得了設定，所以第一個專案從這裡建。 */
export function ProjectDialog({ onClose, onChanged }: { onClose: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [name, setName] = useState("");
  const [dir, setDir] = useState("");
  return (
    <FormDialog title={t.intake_srv_project_add} action={t.intake_srv_project_add} onClose={onClose} onSubmit={async () => { await intakeServerProjectCreate(name.trim(), dir.trim()); await onChanged(); }}>
      <Field label={t.intake_srv_project_name} hint={t.tc_s_project_name_hint} value={name} onChange={setName} />
      <Field label={t.intake_srv_project_workdir} hint={t.tc_s_project_dir_hint} value={dir} onChange={setDir} />
    </FormDialog>
  );
}
