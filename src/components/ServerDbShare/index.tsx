import { useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { dbListConnections, type DbConnectionInfo } from "../../ipc/db";
import { shareDbConnection, type ServerDbConn } from "../../ipc/serverDb";

/** server 支援的資料庫類型（DB2 要 server 上裝了 Java sidecar）。 */
const SUPPORTED = ["postgresql", "mysql", "sqlite", "mssql", "db2"];

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));

/**
 * 管理員把這台電腦上設定好的資料庫連線「分享到 server」（帳密由 server 加密保存）。
 * 只列出 server 上還沒有同名連線的本機連線；沒有可分享的就什麼都不顯示。
 * 問題收集設定與 Agent 的資料庫技能對話框共用。`onShared` 讓呼叫端重新載入 server 清單並勾選新連線。
 */
export function ServerDbSharePanel({
  serverConns,
  onShared,
  variant,
}: {
  serverConns: ServerDbConn[];
  onShared: (shared: ServerDbConn) => void | Promise<void>;
  variant: "dialog" | "intake";
}) {
  const { t } = useLocale();
  const [local, setLocal] = useState<DbConnectionInfo[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [warning, setWarning] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    dbListConnections()
      .then((c) => alive && setLocal(c))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);

  const unshared = local.filter((l) => !serverConns.some((c) => c.name === l.name));
  if (unshared.length === 0 && !notice && !error && !warning) return null;

  const share = async (c: DbConnectionInfo) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    setWarning(null);
    try {
      const shared = await shareDbConnection(c.id);
      await onShared(shared);
      setNotice(t.ac_sdb_shared(shared.name));
      setWarning(shared.warning ?? null);
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const dialog = variant === "dialog";
  return (
    <div data-testid="server-db-share" className={dialog ? undefined : "intake__dbshare"}>
      {unshared.length > 0 && (
        <>
          <div className={dialog ? "ac-db-section" : "intake__dbshare-title"}>{t.ac_sdb_share_title}</div>
          <div className={dialog ? "ac-db-conns" : "intake__dbshare-list"}>
            {unshared.map((l) => {
              const ok = SUPPORTED.includes(l.db_type);
              return (
                <div key={l.id} className={dialog ? "ac-db-option ac-ss-row" : "intake__dbshare-row"}>
                  <span>
                    {l.name} <span className={dialog ? "ac-db-meta" : "intake__meta"}>· {l.db_type}</span>
                  </span>
                  <button
                    type="button"
                    className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
                    disabled={busy || !ok}
                    title={ok ? undefined : t.ac_sdb_unsupported}
                    onClick={() => void share(l)}
                    aria-label={`${t.ac_sdb_share} ${l.name}`}
                  >
                    {ok ? t.ac_sdb_share : t.ac_sdb_unsupported_short}
                  </button>
                </div>
              );
            })}
          </div>
          <p className={dialog ? "task-field-hint" : "intake__meta intake__hint"}>{t.ac_sdb_share_hint}</p>
        </>
      )}
      {notice && !error && <p className={dialog ? "ac-good-text" : "intake__ok"}>{notice}</p>}
      {warning && (
        <p className={dialog ? "ac-bad-text" : "intake__warn"} role="status" data-testid="server-db-share-warning">
          {warning}
        </p>
      )}
      {error && (
        <p className={dialog ? "ac-bad-text" : "intake__error"} role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
