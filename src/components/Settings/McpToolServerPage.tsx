import { useCallback, useEffect, useState } from "react";

import { useLocale } from "../../contexts/LocaleContext";
import { getConfig } from "../../ipc/config";
import {
  mcpToolCatalog,
  mcpToolServerSetConfig,
  mcpToolServerStatus,
  type McpToolServerConfig,
  type McpToolServerStatus,
  type ToolCatalogEntry,
  type ToolCategory,
  type ToolMode,
} from "../../ipc/mcpToolServer";
import "../CloseConfirmDialog/styles.css";
import "./McpToolServerPage.css";

const CATEGORIES: ToolCategory[] = ["computer", "database", "knowledge", "coordination", "canvas"];

/** 放寬確認的對象：某個工具，或全域預設（tool 為 null）。 */
interface PendingRelax {
  tool: string | null;
  category: ToolCategory | null;
}

function categoryEnabled(cfg: McpToolServerConfig, cat: ToolCategory): boolean {
  switch (cat) {
    case "computer":
      return cfg.computer_enabled ?? false;
    case "coordination":
      return cfg.coordination_enabled;
    case "canvas":
      return cfg.agent_canvas_enabled ?? false;
    default:
      return cfg.enabled;
  }
}

export function McpToolServerPage() {
  const { t } = useLocale();
  const [cfg, setCfg] = useState<McpToolServerConfig | null>(null);
  const [status, setStatus] = useState<McpToolServerStatus | null>(null);
  const [saving, setSaving] = useState(false);
  const [copied, setCopied] = useState(false);
  const [saved, setSaved] = useState(false);
  const [catalog, setCatalog] = useState<ToolCatalogEntry[]>([]);
  const [pending, setPending] = useState<PendingRelax | null>(null);

  useEffect(() => {
    // 目錄取不到不該讓整頁壞掉：只是不顯示「工具權限」。
    void (async () => {
      try {
        setCatalog(await mcpToolCatalog());
      } catch {
        setCatalog([]);
      }
    })();
  }, []);

  useEffect(() => {
    void (async () => {
      const [c, s] = await Promise.all([getConfig(), mcpToolServerStatus()]);
      setCfg(c.mcp_tool_server);
      setStatus(s);
    })();
  }, []);

  const updateCfg: typeof setCfg = useCallback((next) => {
    setSaved(false);
    setCfg(next);
  }, []);

  const saveCfg = useCallback(async (value: McpToolServerConfig) => {
    setSaving(true);
    try {
      setStatus(await mcpToolServerSetConfig(value));
      setSaved(true);
    } finally {
      setSaving(false);
    }
  }, []);

  const save = useCallback(async () => {
    if (!cfg) return;
    await saveCfg(cfg);
  }, [cfg, saveCfg]);

  const defaultMode: ToolMode = cfg?.default_mode ?? "standard";
  const effectiveMode = (e: ToolCatalogEntry): ToolMode => {
    const own = cfg?.tool_modes?.[e.name];
    if (own && e.allowed_modes.includes(own)) return own;
    return e.danger === "high" ? defaultMode : "standard";
  };
  const defaultFor = (e: ToolCatalogEntry): ToolMode => (e.danger === "high" ? defaultMode : "standard");

  const setToolMode = (e: ToolCatalogEntry, mode: ToolMode) => {
    if (!cfg) return;
    if (mode === "auto" && e.danger === "high") {
      // 放寬要先確認；在確認前下拉維持原值（受控元件）。
      setPending({ tool: e.name, category: e.category });
      return;
    }
    updateCfg({ ...cfg, tool_modes: { ...(cfg.tool_modes ?? {}), [e.name]: mode } });
  };

  const resetTool = (name: string) => {
    if (!cfg) return;
    const { [name]: _removed, ...rest } = cfg.tool_modes ?? {};
    void _removed;
    updateCfg({ ...cfg, tool_modes: rest });
  };

  const setDefaultMode = (mode: ToolMode) => {
    if (!cfg) return;
    if (mode === "auto") {
      setPending({ tool: null, category: null });
      return;
    }
    updateCfg({ ...cfg, default_mode: mode });
  };

  const confirmRelax = () => {
    if (!cfg || !pending) return;
    const next: McpToolServerConfig =
      pending.tool === null
        ? { ...cfg, default_mode: "auto" }
        : { ...cfg, tool_modes: { ...(cfg.tool_modes ?? {}), [pending.tool]: "auto" } };
    setPending(null);
    setCfg(next);
    // 確認後才儲存：放寬一旦確認就立刻生效，不留「看起來放寬了其實沒存」的狀態。
    void saveCfg(next);
  };

  const registerCommand = (): string => {
    const port = status?.port ?? cfg?.port ?? 8318;
    const token = status?.token ?? "<token>";
    return `claude mcp add --transport http aiterm-tools http://127.0.0.1:${port}/mcp --header "Authorization: Bearer ${token}"`;
  };

  if (!cfg) return <div className="mcp-tool-server-page" />;

  return (
    <div className="mcp-tool-server-page">
      <h2>{t.mcp_tool_server_title}</h2>
      <p className="mcp-tool-server-desc">{t.mcp_tool_server_desc}</p>

      <div className="mcp-tool-server-status">
        <span className={status?.running ? "mcp-tool-server-dot mcp-tool-server-dot--on" : "mcp-tool-server-dot"} />
        {status?.running ? t.mcp_tool_server_status_running : t.mcp_tool_server_status_stopped}
        {status?.port ? ` · :${status.port}` : ""}
      </div>
      {status?.error && <div className="mcp-tool-server-error">{status.error}</div>}

      <section className="mcp-tool-server-section">
        <label className="mcp-tool-server-row">
          <input
            type="checkbox"
            checked={cfg.enabled}
            onChange={(e) => updateCfg({ ...cfg, enabled: e.target.checked })}
          />
          {t.mcp_tool_server_enable}
        </label>

        <label className="mcp-tool-server-row">
          {t.mcp_tool_server_port}
          <input
            type="number"
            value={cfg.port}
            onChange={(e) => updateCfg({ ...cfg, port: Number(e.target.value) || 8318 })}
          />
        </label>

        <label className="mcp-tool-server-row">
          <input
            type="checkbox"
            checked={cfg.coordination_enabled}
            onChange={(e) => updateCfg({ ...cfg, coordination_enabled: e.target.checked })}
          />
          {t.mcp_tool_server_coordination_enable}
        </label>
        <p className="mcp-tool-server-desc">{t.mcp_tool_server_coordination_desc}</p>

        <label className="mcp-tool-server-row">
          <input
            type="checkbox"
            checked={cfg.agent_canvas_enabled ?? false}
            onChange={(e) => updateCfg({ ...cfg, agent_canvas_enabled: e.target.checked })}
          />
          {t.mcp_tool_server_canvas_enable}
        </label>
        <p className="mcp-tool-server-desc">{t.mcp_tool_server_canvas_desc}</p>
      </section>


      {catalog.length > 0 && (
        <section className="mcp-tool-server-section mcp-perm">
          <h3>{t.mcp_perm_title}</h3>
          <p className="mcp-tool-server-desc">{t.mcp_perm_desc}</p>

          <div className="mcp-perm-default">
            <label>
              {t.mcp_perm_default_label}
              <select
                aria-label={t.mcp_perm_default_aria}
                value={defaultMode}
                onChange={(e) => setDefaultMode(e.target.value as ToolMode)}
              >
                {(["standard", "always_confirm", "auto"] as ToolMode[]).map((m) => (
                  <option key={m} value={m}>
                    {t[`mcp_mode_${m}` as keyof typeof t] as string}
                  </option>
                ))}
              </select>
            </label>
            {defaultMode === "auto" && (
              <div className="mcp-perm-warn" role="alert">
                {t.mcp_perm_warn_default}
              </div>
            )}
          </div>

          {CATEGORIES.map((cat) => {
            const tools = catalog.filter((e) => e.category === cat);
            if (tools.length === 0) return null;
            const enabled = categoryEnabled(cfg, cat);
            return (
              <div key={cat} className={enabled ? "mcp-perm-group" : "mcp-perm-group mcp-perm-group--off"}>
                <h4>{t[`mcp_perm_cat_${cat}` as keyof typeof t] as string}</h4>
                {!enabled && (
                  <p className="mcp-perm-need">
                    {t.mcp_perm_need_enable.replace(
                      "{category}",
                      t[`mcp_perm_gate_${cat}` as keyof typeof t] as string,
                    )}
                  </p>
                )}
                {tools.map((e) => {
                  const mode = effectiveMode(e);
                  const customized = cfg.tool_modes?.[e.name] !== undefined && mode !== defaultFor(e);
                  return (
                    <div key={e.name} className="mcp-perm-tool">
                      <div className="mcp-perm-tool-row">
                        <div className="mcp-perm-tool-info">
                          <code>{e.name}</code>
                          <span className="mcp-perm-tool-desc">
                            {t[`mcp_tool_desc_${e.name}` as keyof typeof t] as string}
                          </span>
                        </div>
                        {customized && <span className="mcp-perm-badge">{t.mcp_perm_customized}</span>}
                        <select
                          aria-label={t.mcp_mode_select_aria.replace("{tool}", e.name)}
                          value={mode}
                          disabled={!enabled}
                          onChange={(ev) => setToolMode(e, ev.target.value as ToolMode)}
                        >
                          {e.allowed_modes.map((m) => (
                            <option key={m} value={m}>
                              {t[`mcp_mode_${m}` as keyof typeof t] as string}
                            </option>
                          ))}
                        </select>
                        <button
                          type="button"
                          aria-label={t.mcp_perm_reset_aria.replace("{tool}", e.name)}
                          disabled={!enabled || cfg.tool_modes?.[e.name] === undefined}
                          onClick={() => resetTool(e.name)}
                        >
                          {t.mcp_perm_reset}
                        </button>
                      </div>
                      {e.danger === "high" && mode === "auto" && (
                        <div className="mcp-perm-warn" role="alert">
                          {t[`mcp_perm_warn_${cat}` as keyof typeof t] as string}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            );
          })}

          <p className="mcp-tool-server-desc mcp-perm-floor">{t.mcp_perm_floor}</p>
        </section>
      )}

      {pending && (
        <div className="aiterm-close-overlay" role="dialog" aria-modal="true" aria-label={t.mcp_perm_confirm_title}>
          <div className="aiterm-close-dialog">
            <h3 className="aiterm-close-dialog-title">{t.mcp_perm_confirm_title}</h3>
            <div className="aiterm-close-dialog-body">
              <p style={{ margin: "0 0 8px" }}>
                {t.mcp_perm_confirm_target.replace("{target}", pending.tool ?? t.mcp_perm_confirm_target_default)}
              </p>
              <p style={{ margin: 0, color: "#f87171" }}>
                {t[`mcp_perm_warn_${pending.category ?? "default"}` as keyof typeof t] as string}
              </p>
            </div>
            <div className="aiterm-close-dialog-actions">
              <button type="button" className="aiterm-btn aiterm-btn--secondary" onClick={() => setPending(null)}>
                {t.mcp_perm_confirm_cancel}
              </button>
              <button type="button" className="aiterm-btn aiterm-btn--danger-solid" onClick={confirmRelax}>
                {t.mcp_perm_confirm_ok}
              </button>
            </div>
          </div>
        </div>
      )}

      {status?.running && (
        <section className="mcp-tool-server-section">
          <h3>{t.mcp_tool_server_section_register}</h3>
          <div className="mcp-tool-server-command">{registerCommand()}</div>
        </section>
      )}

      <div className="mcp-tool-server-actions">
        <button onClick={() => void save()} disabled={saving}>
          {saved ? `${t.mcp_tool_server_saved} ✓` : t.save}
        </button>
        {status?.running && (
          <button
            onClick={() => {
              void navigator.clipboard.writeText(registerCommand());
              setCopied(true);
            }}
          >
            {copied ? t.mcp_tool_server_copied : t.mcp_tool_server_copy_command}
          </button>
        )}
      </div>
    </div>
  );
}
