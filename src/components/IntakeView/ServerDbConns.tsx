import { confirm } from "@tauri-apps/plugin-dialog";
import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { deleteServerDbConn, testServerDbConn, type ServerDbConn } from "../../ipc/serverDb";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

/**
 * 問題收集設定裡「server 自動處理時可以查」的連線清單：勾選要帶入的連線；管理員另外可以測試連線、從 server 刪除。
 * 刪除連線後 server 會一併把它從各專案的勾選清單拿掉，`onDeleted` 讓畫面同步。
 */
export function ServerDbConns({
  conns,
  picked,
  readOnly,
  onToggle,
  onDeleted,
}: {
  conns: ServerDbConn[];
  picked: string[];
  readOnly: boolean;
  onToggle: (id: string, checked: boolean) => void;
  onDeleted: (id: string) => void | Promise<void>;
}) {
  const { t } = useLocale();
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setNotice(null);
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const test = (c: ServerDbConn) =>
    run(async () => {
      await testServerDbConn(c.id);
      setNotice(t.ac_sdb_test_ok(c.name));
    });

  const remove = (c: ServerDbConn) =>
    run(async () => {
      if (!(await confirm(t.ac_sdb_delete_confirm(c.name), { kind: "warning" }))) return;
      await deleteServerDbConn(c.id);
      await onDeleted(c.id);
    });

  return (
    <>
      {conns.map((c) => (
        <div key={c.id} className="intake__dbconn-row">
          <label className="intake__check">
            <input type="checkbox" disabled={readOnly} checked={picked.includes(c.id)} onChange={(e) => onToggle(c.id, e.target.checked)} />
            {c.name}（{c.db_type}）
          </label>
          {!readOnly && (
            <span className="intake__dbconn-actions">
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void test(c)} aria-label={`${t.ac_sdb_test} ${c.name}`}>
                {t.ac_sdb_test}
              </button>
              <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => void remove(c)} aria-label={`${t.ac_ss_delete} ${c.name}`}>
                {t.ac_ss_delete}
              </button>
            </span>
          )}
        </div>
      ))}
      {notice && !error && <p className="intake__ok">{notice}</p>}
      {error && (
        <p className="intake__error" role="alert">
          {error}
        </p>
      )}
    </>
  );
}
