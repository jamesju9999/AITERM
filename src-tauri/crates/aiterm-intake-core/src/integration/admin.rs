//! 管理操作：設定畫面用的單一入口（server 路由、桌面指令與遠端轉呼叫共用）。
//! 呼叫端必須先確認是管理員。
use super::store::{Settings, SystemConfig};
use super::*;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Overview,
    SystemAdd { name: String, config: SystemConfig },
    SystemUpdate { id: String, name: String, enabled: bool, config: SystemConfig },
    SystemRemove { id: String },
    SystemRotateKey { id: String },
    SystemRotateSecret { id: String },
    PersonSave { id: Option<String>, display_name: String, external_ref: String, preferred: String },
    PersonActive { id: String, active: bool },
    PersonRemove { id: String },
    /// 產生綁定代碼（LINE、Telegram、Teams 通用）。
    PersonCode { id: String },
    PersonMail { id: String, email: String },
    /// Teams：從 Bot 見過的人（已驗證的帳號）裡選。
    PersonTeams { id: String, bot: String, aad: String },
    PersonUnbind { id: String, channel: String, bot: String },
    TargetSave { alias: String, label: String, channel: String, bot: String, address: String },
    TargetRemove { alias: String },
    /// 可以選的 Teams 頻道與人、LINE 群組。`refresh`：先向 Teams 讀 Bot 所在團隊的頻道與成員。
    Candidates {
        #[serde(default)]
        refresh: bool,
    },
    SettingsSave { settings: Settings },
    EventResend { id: String },
    Audit { limit: Option<i64> },
}

impl Hub {
    pub async fn admin(&self, actor: &str, op: Op) -> Res<Value> {
        let now = self.now();
        // 內建的系統由測試中心的「通知設定」管理。
        if let Op::SystemUpdate { id, .. } | Op::SystemRemove { id } | Op::SystemRotateKey { id } | Op::SystemRotateSecret { id } = &op {
            if id == store::TEST_CENTER {
                return Err(err(404, "找不到這個整合系統"));
            }
        }
        let log = |action: &'static str, system: String, target: String| async move { store::audit(&self.pool, now, &system, actor, action, &target, "").await };
        let out = match op {
            Op::Overview => return self.overview().await,
            Op::Candidates { refresh } => return self.candidates(refresh).await,
            Op::Audit { limit } => return Ok(json!(store::audit_recent(&self.pool, limit.unwrap_or(100)).await?)),
            Op::SystemAdd { name, config } => {
                let (s, key) = store::add_system(&self.pool, &name, config, now).await?;
                let secret = random();
                if let Err(e) = self.gw.secrets().set(&store::webhook_secret_id(&s.id), &secret) {
                    // 沒有簽章金鑰的系統收不到事件，不留半套。
                    sqlx::query("DELETE FROM integrations WHERE id = ?").bind(&s.id).execute(&self.pool).await?;
                    return Err(err(500, format!("無法儲存簽章金鑰：{e}")));
                }
                log("system.add", s.id.clone(), s.name.clone()).await?;
                json!({"system": s, "key": key, "webhook_secret": secret})
            }
            Op::SystemUpdate { id, name, enabled, config } => {
                let s = store::update_system(&self.pool, &id, &name, enabled, config).await?;
                log(if enabled { "system.update" } else { "system.disable" }, id, s.name.clone()).await?;
                json!({"system": s})
            }
            Op::SystemRemove { id } => {
                let s = store::system(&self.pool, &id).await?.ok_or_else(|| err(404, "找不到這個整合系統"))?;
                self.end_all_for_system(&id, "system_removed").await?;
                let mut tx = self.pool.begin().await?;
                sqlx::query("UPDATE integration_questions SET status = 'cancelled', closed_at = ? WHERE integration_id = ? AND status = 'open'").bind(now).bind(&id).execute(&mut *tx).await?;
                for q in ["DELETE FROM integration_events WHERE integration_id = ?", "DELETE FROM link_codes WHERE integration_id = ? AND used_at IS NULL", "DELETE FROM integrations WHERE id = ?"] {
                    sqlx::query(q).bind(&id).execute(&mut *tx).await?;
                }
                tx.commit().await?;
                self.gw.secrets().delete(&store::webhook_secret_id(&id)).map_err(|e| log::warn!("訊息平台：刪除簽章金鑰失敗：{e}")).ok();
                log("system.remove", id, s.name).await?;
                json!({})
            }
            Op::SystemRotateKey { id } => {
                let key = store::rotate_key(&self.pool, &id).await?;
                log("system.rotate_key", id, String::new()).await?;
                json!({"key": key})
            }
            Op::SystemRotateSecret { id } => {
                store::system(&self.pool, &id).await?.ok_or_else(|| err(404, "找不到這個整合系統"))?;
                let secret = random();
                self.gw.secrets().set(&store::webhook_secret_id(&id), &secret).map_err(|e| err(500, format!("無法儲存簽章金鑰：{e}")))?;
                log("system.rotate_secret", id, String::new()).await?;
                json!({"webhook_secret": secret})
            }
            Op::PersonSave { id, display_name, external_ref, preferred } => {
                let p = store::save_person(&self.pool, id.as_deref(), &display_name, &external_ref, &preferred, now).await?;
                log("person.save", String::new(), p.id.clone()).await?;
                json!({"person": p})
            }
            Op::PersonActive { id, active } => {
                self.set_person_active(&id, active, actor).await?;
                json!({})
            }
            Op::PersonRemove { id } => {
                // 先走停用：撤回沒人能答的提問、結束對話。
                let name = self.set_person_active(&id, false, actor).await?;
                let mut tx = self.pool.begin().await?;
                for q in ["DELETE FROM person_channels WHERE person_id = ?", "DELETE FROM link_codes WHERE person_id = ?", "DELETE FROM people WHERE id = ?"] {
                    sqlx::query(q).bind(&id).execute(&mut *tx).await?;
                }
                tx.commit().await?;
                store::audit(&self.pool, now, "", actor, "person.remove", &id, &name).await?;
                json!({})
            }
            Op::PersonCode { id } => {
                store::start_receiving(&self.pool).await?;
                self.link_code(&self.active_person(&id).await?, "", actor).await?
            }
            Op::PersonMail { id, email } => self.mail_link(&self.active_person(&id).await?, &email, "", actor).await?,
            Op::PersonTeams { id, bot, aad } => {
                let p = self.active_person(&id).await?;
                let t = crate::teams_directory::person(&self.pool, &bot, &aad).await?.ok_or_else(|| err(404, "Bot 沒有見過這個 Teams 帳號"))?;
                store::bind(&self.pool, &p.id, TEAMS, &t.bot, &t.aad, "admin", now).await?;
                log("link.bound", String::new(), p.id).await?;
                json!({})
            }
            Op::PersonUnbind { id, channel, bot } => {
                if !store::unbind(&self.pool, &id, &channel, &bot).await? {
                    return Err(err(404, "沒有這個綁定"));
                }
                log("link.removed", String::new(), id).await?;
                json!({})
            }
            Op::TargetSave { alias, label, channel, bot, address } => {
                let t = store::save_target(&self.pool, &alias, &label, &channel, &bot, &address, now).await?;
                log("target.save", String::new(), alias).await?;
                json!({"target": t})
            }
            Op::TargetRemove { alias } => {
                if !store::remove_target(&self.pool, &alias).await? {
                    return Err(err(404, "找不到這個收件目標"));
                }
                log("target.remove", String::new(), alias).await?;
                json!({})
            }
            Op::SettingsSave { settings } => {
                let s = store::save_settings(&self.pool, settings).await?;
                log("settings.save", String::new(), String::new()).await?;
                json!({"settings": s})
            }
            Op::EventResend { id } => {
                self.resend_event(&id).await?;
                json!({})
            }
        };
        self.gw.changed();
        Ok(out)
    }

    async fn active_person(&self, id: &str) -> Res<store::Person> {
        store::person_by_id(&self.pool, id).await?.filter(|p| p.active).ok_or_else(|| err(404, "找不到這個人，或已停用"))
    }

    async fn overview(&self) -> Res<Value> {
        let month = crate::line_delivery::month_prefix(self.now());
        let used: Vec<(String, i64)> = sqlx::query_as("SELECT integration_id, SUM(cost) FROM integration_outbox WHERE channel = 'line' AND state != 'failed' AND strftime('%Y-%m', created_at, 'unixepoch') = ? GROUP BY integration_id").bind(month).fetch_all(&self.pool).await?;
        let systems: Vec<Value> = store::systems(&self.pool).await?.iter().map(|s| {
            let mut v = serde_json::to_value(s).unwrap_or_default();
            v["line_used"] = json!(used.iter().find(|u| u.0 == s.id).map(|u| u.1).unwrap_or(0));
            v
        }).collect();
        let bindings = store::all_bindings(&self.pool).await?;
        let people: Vec<Value> = store::people(&self.pool).await?.iter().map(|p| {
            let mut v = serde_json::to_value(p).unwrap_or_default();
            v["bindings"] = json!(bindings.iter().filter(|b| b.person_id == p.id).collect::<Vec<_>>());
            v
        }).collect();
        Ok(json!({"systems": systems, "people": people, "targets": store::targets(&self.pool).await?, "settings": store::settings(&self.pool).await, "undelivered": self.undelivered().await?, "mail_ready": self.gw.mail_ready().await}))
    }

    async fn candidates(&self, refresh: bool) -> Res<Value> {
        let (mut channels, mut people) = (Vec::new(), Vec::new());
        let bots = crate::teams_bots::active(&self.pool).await;
        let mut errors = Vec::new();
        if refresh {
            store::start_receiving(&self.pool).await?;
            // 桌面版呼叫 server 最多等 30 秒，這裡要先結束；讀到一半的照樣列出來。
            let read = async {
                for b in &bots {
                    errors.extend(crate::teams_directory::refresh(&self.pool, &b.id, self.gw.teams(&b.id).await.as_ref()).await?);
                }
                Ok::<_, sqlx::Error>(())
            };
            match tokio::time::timeout(std::time::Duration::from_secs(20), read).await {
                Ok(r) => r?,
                Err(_) => errors.push("向 Teams 讀取逾時，只列出已經讀到的人".into()),
            }
        }
        for b in &bots {
            channels.extend(crate::teams_directory::channels(&self.pool, &b.id).await?.into_iter().map(|c| json!({"bot": c.bot, "id": c.channel_id, "name": ([c.team_name, c.channel_name].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" / ")), "last_text": c.last_text})));
            people.extend(crate::teams_directory::people(&self.pool, &b.id).await?.into_iter().map(|p| json!({"bot": p.bot, "aad": p.aad, "name": p.name, "email": p.email})));
        }
        let line: Vec<Value> = crate::line_store::list_unknown(&self.pool).await?.into_iter().filter(|u| u.kind == "group").map(|u| json!({"id": u.id, "name": u.name})).collect();
        let bots: Vec<Value> = crate::line_channels::list(&self.pool).await.into_iter().map(|c| json!({"id": c.id, "name": c.name})).collect();
        Ok(json!({"teams_channels": channels, "teams_people": people, "teams_errors": errors, "line_groups": line, "line_channels": bots}))
    }
}
