import { save } from "@tauri-apps/plugin-dialog";
import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { downloadTestFile, saveTestWeb, type TestOverview, type WebConfig } from "../../ipc/testing";
import { Field, FormDialog } from "./FormDialog";

/** 測試網頁的設定（管理員）：位址、對外網址與憑證。 */
export function WebDialog({ view, onClose, onChanged }: { view: TestOverview; onClose: () => void; onChanged: () => Promise<void> }) {
  const { t } = useLocale();
  const [c, setC] = useState<WebConfig>(view.web_config!);
  const [pdf, setPdf] = useState<string | null>(null);
  const set = (x: Partial<WebConfig>) => setC((v) => ({ ...v, ...x }));
  const submit = async () => {
    const { error } = await saveTestWeb(c);
    await onChanged();
    // 設定存了但開不起來：留在視窗裡說明原因。
    if (error) throw error;
  };
  const sample = async () => {
    const dest = await save({ defaultPath: "sample.pdf", filters: [{ name: "PDF", extensions: ["pdf"] }] });
    if (!dest) return;
    setPdf(t.ord_loading);
    setPdf(await downloadTestFile("sample-pdf", dest).then(() => t.tc_pdf_saved(dest), String));
  };
  return (
    <FormDialog title={t.tc_web} action={t.ord_save} onClose={onClose} onSubmit={submit}>
      <p className="ac-dialog-desc">{t.tc_web_desc}</p>
      <label className="ac-order-check"><input type="checkbox" checked={c.enabled} onChange={(e) => set({ enabled: e.target.checked })} />{t.tc_web_enabled}</label>
      <Field label={t.tc_public_url} hint={t.tc_public_url_hint} value={c.public_url} onChange={(public_url) => set({ public_url })} />
      <Field label={t.tc_bind} hint={t.tc_bind_hint} value={c.bind} onChange={(bind) => set({ bind })} />
      <Field type="number" label={t.tc_port} value={String(c.port)} onChange={(v) => set({ port: Math.min(65535, Math.max(0, Number(v) || 0)) })} />
      <label className="ac-order-check"><input type="checkbox" checked={c.proxy} onChange={(e) => set({ proxy: e.target.checked })} />{t.tc_proxy}</label>
      {!c.proxy && (
        <>
          <Field label={t.tc_cert} hint={t.tc_cert_hint} value={c.cert} onChange={(cert) => set({ cert })} />
          <Field label={t.tc_key} value={c.key} onChange={(key) => set({ key })} />
        </>
      )}
      <p className="tc-note">{t.tc_no_tunnel}</p>
      <div className="tc-actions">
        <button type="button" className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={() => void sample()}>{t.tc_pdf_sample}</button>
        <span className="ac-order-hint">{pdf ?? (view.pdf ? t.tc_pdf_ready : t.tc_pdf_missing)}</span>
      </div>
      <span className="ac-order-hint">{t.tc_shots_used(((view.shots_bytes ?? 0) / 1048576).toFixed(1))}</span>
    </FormDialog>
  );
}
