import { useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import {
  intakeMcpServerRemove,
  intakeMcpServerSecrets,
  intakeMcpServerUpsert,
  type IntakeMcpServer,
  type IntakeMcpServerDef,
  type IntakeMcpTransport,
} from "../../ipc/intake";

const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));
/** 與 server 的 id 規則一致：`[a-z0-9][a-z0-9-]{0,31}`。其餘（保留名等）交給 server 回錯。 */
const ID_RE = /^[a-z0-9][a-z0-9-]{0,31}$/;
const lines = (text: string) => text.split("\n").map((l) => l.trim()).filter(Boolean);
const keysOf = (text: string) => [...new Set(lines(text))];

interface Form {
  create: boolean;
  id: string;
  name: string;
  enabled: boolean;
  transport: IntakeMcpTransport;
  command: string;
  args: string;
  envKeys: string;
  url: string;
  headerKeys: string;
  toolsMode: "all" | "allow" | "deny";
  toolsNames: string;
}

const emptyForm = (): Form => ({
  create: true, id: "", name: "", enabled: true, transport: "stdio", command: "", args: "", envKeys: "", url: "", headerKeys: "", toolsMode: "all", toolsNames: "",
});

const formOf = (s: IntakeMcpServer): Form => ({
  create: false, id: s.id, name: s.name, enabled: s.enabled, transport: s.transport, command: s.command, args: s.args.join("\n"), envKeys: s.env_keys.join("\n"),
  url: s.url, headerKeys: s.header_keys.join("\n"), toolsMode: s.tools.mode, toolsNames: s.tools.names.join("\n"),
});

/**
 * 連到 server 且為管理員時：管理 server 上的第三方 MCP 伺服器清單（新增／編輯／刪除）。
 * 祕密（環境變數值、標頭值）只往 server 送，清單與編輯畫面都不會拿到值，所以輸入框永遠是空的。
 */
export function McpServersCard({
  servers,
  onSaved,
  onRemoved,
}: {
  servers: IntakeMcpServer[];
  onSaved: () => void | Promise<void>;
  onRemoved: (id: string) => void | Promise<void>;
}) {
  const { t } = useLocale();
  const [form, setForm] = useState<Form | null>(null);
  /** 這次要送的祕密：鍵 → 輸入的值。沒輸入的鍵不會出現。 */
  const [typed, setTyped] = useState<Record<string, string>>({});
  const [cleared, setCleared] = useState<Record<string, boolean>>({});
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const existing = form && !form.create ? servers.find((s) => s.id === form.id) : undefined;
  const isStdio = form?.transport === "stdio";

  const open = (f: Form) => {
    setForm(f);
    setTyped({});
    setCleared({});
    setError(null);
    setConfirmRemove(null);
  };
  const patch = (p: Partial<Form>) => setForm((f) => (f ? { ...f, ...p } : f));

  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const save = () =>
    run(async () => {
      if (!form) return;
      const stdio = form.transport === "stdio";
      const envKeys = stdio ? keysOf(form.envKeys) : [];
      const headerKeys = stdio ? [] : keysOf(form.headerKeys);
      const def: IntakeMcpServerDef = {
        id: form.id,
        name: form.name.trim(),
        enabled: form.enabled,
        transport: form.transport,
        command: stdio ? form.command.trim() : "",
        args: stdio ? lines(form.args) : [],
        env_keys: envKeys,
        url: stdio ? "" : form.url.trim(),
        header_keys: headerKeys,
        tools: { mode: form.toolsMode, names: form.toolsMode === "all" ? [] : lines(form.toolsNames) },
      };
      await intakeMcpServerUpsert(def, form.create);
      const pick = (kind: "env" | "header", keys: string[]) => {
        const out: Record<string, string> = {};
        for (const k of keys) {
          const id = `${kind}:${k}`;
          if (typed[id]) out[k] = typed[id];
          else if (cleared[id]) out[k] = "";
        }
        return out;
      };
      const env = pick("env", envKeys);
      const header = pick("header", headerKeys);
      if (Object.keys(env).length > 0 || Object.keys(header).length > 0) await intakeMcpServerSecrets(form.id, env, header);
      setForm(null);
      await onSaved();
    });

  const remove = (s: IntakeMcpServer) =>
    run(async () => {
      await intakeMcpServerRemove(s.id);
      setConfirmRemove(null);
      if (form?.id === s.id) setForm(null);
      await onRemoved(s.id);
    });

  const secretRows = (kind: "env" | "header", keys: string[]) =>
    keys.map((k) => {
      const id = `${kind}:${k}`;
      const saved = (kind === "env" ? existing?.env_set : existing?.header_set)?.[k] === true;
      return (
        <div key={id} className="intake__mailcard-row intake__mcp-secret">
          <input
            type="password"
            autoComplete="off"
            aria-label={t.intake_mcp_secret_label(k)}
            placeholder={saved ? t.intake_mcp_secret_keep_ph : t.intake_mcp_secret_new_ph}
            value={typed[id] ?? ""}
            onChange={(e) => {
              setTyped({ ...typed, [id]: e.target.value });
              setCleared({ ...cleared, [id]: false });
            }}
          />
          <span className="intake__mcp-secret-key">{k}</span>
          {saved && !cleared[id] && <span className="intake__tab-chip intake__tab-chip--on">{t.intake_mcp_secret_saved}</span>}
          {saved && cleared[id] && <span className="intake__mailcard-state">{t.intake_mcp_secret_will_clear}</span>}
          {saved && !cleared[id] && (
            <button
              type="button"
              className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm"
              aria-label={t.intake_mcp_secret_clear_aria(k)}
              onClick={() => {
                setCleared({ ...cleared, [id]: true });
                setTyped({ ...typed, [id]: "" });
              }}
            >
              {t.intake_mcp_secret_clear}
            </button>
          )}
        </div>
      );
    });

  const idOk = form ? (form.create ? ID_RE.test(form.id) : true) : false;
  const canSave = !!form && !busy && idOk && form.name.trim() !== "";

  return (
    <fieldset className="intake__mailcard intake__mcp">
      <div className="intake__mailcard-head">
        <strong>{t.intake_mcp_title}</strong>
      </div>
      {servers.length === 0 ? (
        <p className="intake__mailcard-hint">{t.intake_mcp_none}</p>
      ) : (
        <ul className="intake__srvlist">
          {servers.map((s) => (
            <li key={s.id} className="intake__srvlist-row">
              <span className="intake__srvlist-name">
                {s.name} <code>{s.id}</code>
              </span>
              <span className="intake__tab-chip">{s.transport}</span>
              {!s.enabled && <span className="intake__tab-chip">{t.intake_mcp_disabled_chip}</span>}
              {confirmRemove === s.id ? (
                <>
                  <span className="intake__mailcard-state" role="alert">{t.intake_mcp_delete_warn}</span>
                  <button type="button" className="aiterm-btn aiterm-btn--danger aiterm-btn--sm" disabled={busy} onClick={() => void remove(s)}>
                    {t.intake_mcp_delete_confirm}
                  </button>
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => setConfirmRemove(null)}>
                    {t.cancel}
                  </button>
                </>
              ) : (
                <>
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} aria-label={`${t.intake_mcp_edit} ${s.name}`} onClick={() => open(formOf(s))}>
                    {t.intake_mcp_edit}
                  </button>
                  <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} aria-label={`${t.intake_mcp_delete} ${s.name}`} onClick={() => setConfirmRemove(s.id)}>
                    {t.intake_mcp_delete}
                  </button>
                </>
              )}
            </li>
          ))}
        </ul>
      )}
      {form === null ? (
        <div className="intake__mailcard-row">
          <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" onClick={() => open(emptyForm())}>
            {t.intake_mcp_add}
          </button>
        </div>
      ) : (
        <div className="intake__mcp-form">
          <label className="intake__field">
            {t.intake_mcp_field_id}
            <input aria-label={t.intake_mcp_field_id} value={form.id} disabled={!form.create} maxLength={32} onChange={(e) => patch({ id: e.target.value })} />
          </label>
          <label className="intake__field">
            {t.intake_mcp_field_name}
            <input aria-label={t.intake_mcp_field_name} value={form.name} onChange={(e) => patch({ name: e.target.value })} />
          </label>
          <label className="intake__field">
            {t.intake_mcp_field_transport}
            <select aria-label={t.intake_mcp_field_transport} value={form.transport} onChange={(e) => patch({ transport: e.target.value as IntakeMcpTransport })}>
              <option value="stdio">{t.intake_mcp_transport_stdio}</option>
              <option value="http">{t.intake_mcp_transport_http}</option>
              <option value="sse">{t.intake_mcp_transport_sse}</option>
            </select>
          </label>
          {isStdio ? (
            <>
              <p className="intake__error">{t.intake_mcp_warn_stdio}</p>
              <label className="intake__field">
                {t.intake_mcp_field_command}
                <input aria-label={t.intake_mcp_field_command} value={form.command} onChange={(e) => patch({ command: e.target.value })} />
              </label>
              <label className="intake__field">
                {t.intake_mcp_field_args}
                <textarea aria-label={t.intake_mcp_field_args} rows={3} value={form.args} onChange={(e) => patch({ args: e.target.value })} />
              </label>
              <label className="intake__field">
                {t.intake_mcp_field_env_keys}
                <textarea aria-label={t.intake_mcp_field_env_keys} rows={2} value={form.envKeys} onChange={(e) => patch({ envKeys: e.target.value })} />
              </label>
              {secretRows("env", keysOf(form.envKeys))}
            </>
          ) : (
            <>
              <p className="intake__mailcard-state">{t.intake_mcp_warn_net}</p>
              <label className="intake__field">
                {t.intake_mcp_field_url}
                <input aria-label={t.intake_mcp_field_url} value={form.url} placeholder="https://" onChange={(e) => patch({ url: e.target.value })} />
              </label>
              <label className="intake__field">
                {t.intake_mcp_field_header_keys}
                <textarea aria-label={t.intake_mcp_field_header_keys} rows={2} value={form.headerKeys} onChange={(e) => patch({ headerKeys: e.target.value })} />
              </label>
              {secretRows("header", keysOf(form.headerKeys))}
            </>
          )}
          <p className="intake__mailcard-hint">{t.intake_mcp_secret_hint}</p>
          <label className="intake__field">
            {t.intake_mcp_tools_mode}
            <select aria-label={t.intake_mcp_tools_mode} value={form.toolsMode} onChange={(e) => patch({ toolsMode: e.target.value as Form["toolsMode"] })}>
              <option value="all">{t.intake_mcp_tools_all}</option>
              <option value="allow">{t.intake_mcp_tools_allow}</option>
              <option value="deny">{t.intake_mcp_tools_deny}</option>
            </select>
          </label>
          {form.toolsMode !== "all" && (
            <label className="intake__field">
              {t.intake_mcp_tools_names}
              <textarea aria-label={t.intake_mcp_tools_names} rows={3} value={form.toolsNames} onChange={(e) => patch({ toolsNames: e.target.value })} />
            </label>
          )}
          <p className="intake__mailcard-hint">{t.intake_mcp_tools_note}</p>
          <label className="intake__check">
            <input type="checkbox" checked={form.enabled} onChange={(e) => patch({ enabled: e.target.checked })} />
            {t.intake_mcp_enabled}
          </label>
          <div className="intake__mailcard-row">
            <button type="button" className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" disabled={!canSave} onClick={() => void save()}>
              {t.save}
            </button>
            <button type="button" className="aiterm-btn aiterm-btn--secondary aiterm-btn--sm" disabled={busy} onClick={() => setForm(null)}>
              {t.cancel}
            </button>
          </div>
        </div>
      )}
      {error && (
        <p className="intake__error" role="alert">
          {error}
        </p>
      )}
      <p className="intake__mailcard-hint">{t.intake_mcp_hint}</p>
    </fieldset>
  );
}
