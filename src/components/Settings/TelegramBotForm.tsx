import { useEffect, useState } from "react";
import { useLocale } from "../../contexts/LocaleContext";
import { getTelegramConfig, setTelegramConfig, type TelegramConfigData } from "../../ipc/telegram";

const inputStyle = { width: "100%", padding: "8px", borderRadius: "4px", border: "1px solid #333", background: "#1e1e1e", color: "#eee" };
const labelStyle = { display: "block", marginBottom: "4px", fontSize: "13px", color: "#aaa" };

/**
 * 這台電腦的 Telegram 機器人（「設定 → 一般」與「訊息平台」共用同一份）。
 * `tokenOnly`：訊息平台只需要機器人本身，Chat ID 是遠端控制用的。
 */
export function TelegramBotForm({ tokenOnly, onSaved }: { tokenOnly?: boolean; onSaved?: () => void }) {
  const { t } = useLocale();
  const [token, setToken] = useState("");
  const [chatId, setChatId] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    getTelegramConfig().then((cfg) => {
      if (cfg.bot_token) setToken(cfg.bot_token);
      if (cfg.chat_id) setChatId(cfg.chat_id);
    }).catch(console.error);
  }, []);

  const save = async (patch: Partial<TelegramConfigData>) => {
    setSaving(true);
    try {
      await setTelegramConfig({ ...(await getTelegramConfig()), ...patch });
      onSaved?.();
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <div style={{ marginTop: "12px", background: "#111", border: "1px solid #333", borderRadius: "6px", padding: "12px", fontSize: "13px", color: "#ccc" }}>
        <h4 style={{ margin: "0 0 8px 0", color: "#eee" }}>{t.telegram_steps_title}</h4>
        <ol style={{ margin: 0, paddingLeft: "20px", display: "flex", flexDirection: "column", gap: "6px" }}>
          <li>{t.telegram_step_1}</li>
          {tokenOnly ? <li>{t.itg_tg_paste}</li> : (
            <>
              <li>{t.telegram_step_2}</li>
              <li>{t.telegram_step_3}</li>
              <li>{t.telegram_step_4}</li>
            </>
          )}
        </ol>
      </div>
      <div style={{ display: "flex", flexDirection: "column", gap: "12px", marginTop: "16px" }}>
        <label style={{ display: "block" }}>
          <span style={labelStyle}>{t.telegram_bot_token}</span>
          <input type="password" autoComplete="off" className="settings-input" style={inputStyle} placeholder={t.telegram_bot_token_placeholder} value={token}
            onChange={(e) => { setToken(e.target.value); void save({ bot_token: e.target.value || null }); }} />
        </label>
        {!tokenOnly && (
          <label style={{ display: "block" }}>
            <span style={labelStyle}>{t.telegram_chat_id}</span>
            <input type="text" className="settings-input" style={inputStyle} placeholder={t.telegram_chat_id_placeholder} value={chatId}
              onChange={(e) => { setChatId(e.target.value); void save({ chat_id: e.target.value || null }); }} />
          </label>
        )}
      </div>
      {saving && <p className="saving-indicator">{t.saving_indicator}</p>}
    </>
  );
}
