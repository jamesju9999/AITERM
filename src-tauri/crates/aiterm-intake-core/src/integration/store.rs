//! 整合系統、人員、收件目標、設定與稽核的存取。
use super::*;
use sqlx::{SqliteExecutor, SqlitePool};

/// 一個整合系統的權限，預設全部關閉。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemConfig {
    /// 可以發通知。
    pub notify: bool,
    /// 可以提問與要求核准。
    pub ask: bool,
    /// 可以與使用者對話。
    pub converse: bool,
    /// 可以替使用者申請綁定代碼。
    pub link: bool,
    pub channels: Vec<String>,
    /// 允許的收件目標：群組代號、`person:<員工識別碼>`，或 `person:*`（所有已綁定的人）。
    pub targets: Vec<String>,
    pub rate_per_min: i64,
    /// 每月可推播的 LINE 計費則數；0＝不可使用計費推播（免費回覆不受限）。
    pub line_monthly_cap: i64,
    /// 使用者開始對話的指令，例如 `/deploy`。
    pub command: String,
    pub webhook_url: String,
    /// 可以用 Email 連結作答。
    pub email_answers: bool,
    /// 使用者發言後多久沒回應就告知使用者。
    pub reply_timeout_secs: i64,
    /// 測試中心：可以送 AI 測試結果、查狀態與回報修正。只有 server 提供。
    pub testing: bool,
    /// 測試中心可以用的專案；逐一指定，空的就是都不行。
    pub projects: Vec<String>,
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self { notify: false, ask: false, converse: false, link: false, channels: vec![], targets: vec![], rate_per_min: 30, line_monthly_cap: 0, command: String::new(), webhook_url: String::new(), email_answers: false, reply_timeout_secs: 120, testing: false, projects: vec![] }
    }
}

impl SystemConfig {
    pub fn allows_project(&self, pid: &str) -> bool {
        self.testing && self.projects.iter().any(|p| p == pid)
    }
    pub fn allows_channel(&self, c: &str) -> bool {
        self.channels.iter().any(|x| x == c)
    }
    pub fn allows_person(&self, p: &Person) -> bool {
        self.targets.iter().any(|t| t == "person:*" || t.strip_prefix("person:").is_some_and(|r| r == p.id || Some(r) == p.external_ref.as_deref()))
    }
    pub fn allows_alias(&self, alias: &str) -> bool {
        self.targets.iter().any(|t| t == alias)
    }

    /// 整理並檢查；不合理的值直接拒絕。
    pub fn clean(mut self) -> Res<Self> {
        self.channels.retain(|c| CHANNELS.contains(&c.as_str()));
        self.channels.dedup();
        self.targets = self.targets.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        self.targets.dedup();
        self.command = self.command.trim().to_lowercase();
        if !self.command.is_empty() {
            let name = self.command.strip_prefix('/').ok_or_else(|| err(400, "指令要以 / 開頭，例如 /deploy"))?;
            if name.is_empty() || name.len() > 32 || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
                return Err(err(400, "指令只能用英文小寫、數字與底線，最多 32 字"));
            }
            if matches!(name, "ask" | "end" | "start" | "help") {
                return Err(err(400, "這個指令是保留字，請換一個"));
            }
        }
        self.webhook_url = self.webhook_url.trim().to_string();
        if !self.webhook_url.is_empty() {
            let u = reqwest::Url::parse(&self.webhook_url).map_err(|_| err(400, "事件網址格式不正確"))?;
            if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
                return Err(err(400, "事件網址必須是 http 或 https"));
            }
            if !u.username().is_empty() || u.password().is_some() {
                return Err(err(400, "事件網址不可以包含帳號密碼"));
            }
        }
        if !(1..=600).contains(&self.rate_per_min) {
            return Err(err(400, "每分鐘則數要在 1 到 600 之間"));
        }
        if self.line_monthly_cap < 0 {
            return Err(err(400, "LINE 每月上限不能是負的"));
        }
        if !(30..=3600).contains(&self.reply_timeout_secs) {
            return Err(err(400, "等候回應的時間要在 30 到 3600 秒之間"));
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct System {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub config: SystemConfig,
    pub created_at: i64,
}

type SystemRow = (String, String, bool, String, i64);
const SYSTEM_COLS: &str = "id, name, enabled, config, created_at";

fn system_of(r: SystemRow) -> System {
    // 讀不懂的設定當成全部關閉，不能當成有權限。
    System { id: r.0, name: r.1, enabled: r.2, config: serde_json::from_str(&r.3).unwrap_or_default(), created_at: r.4 }
}

/// 測試中心用的內建系統：沒有可用的金鑰，也不出現在整合系統清單。
pub const TEST_CENTER: &str = "test-center";

pub async fn systems(pool: &SqlitePool) -> Result<Vec<System>, sqlx::Error> {
    Ok(sqlx::query_as::<_, SystemRow>(&format!("SELECT {SYSTEM_COLS} FROM integrations WHERE id != ? ORDER BY name, id")).bind(TEST_CENTER).fetch_all(pool).await?.into_iter().map(system_of).collect())
}

pub async fn system(pool: &SqlitePool, id: &str) -> Result<Option<System>, sqlx::Error> {
    Ok(sqlx::query_as::<_, SystemRow>(&format!("SELECT {SYSTEM_COLS} FROM integrations WHERE id = ?")).bind(id).fetch_optional(pool).await?.map(system_of))
}

/// 以金鑰找系統；停用的不算。
pub async fn system_by_key(pool: &SqlitePool, key: &str) -> Result<Option<System>, sqlx::Error> {
    if !key.starts_with(KEY_PREFIX) {
        return Ok(None);
    }
    Ok(sqlx::query_as::<_, SystemRow>(&format!("SELECT {SYSTEM_COLS} FROM integrations WHERE key_hash = ? AND enabled = 1")).bind(hash(key)).fetch_optional(pool).await?.map(system_of))
}

pub const KEY_PREFIX: &str = "aitk_";

pub fn new_key() -> String {
    format!("{KEY_PREFIX}{}", random())
}

pub fn webhook_secret_id(system: &str) -> String {
    format!("integration_webhook_{system}")
}

fn command_col(c: &SystemConfig) -> Option<&str> {
    Some(c.command.as_str()).filter(|c| !c.is_empty())
}

fn unique(e: sqlx::Error, msg: &str) -> ApiErr {
    if e.as_database_error().is_some_and(|d| d.is_unique_violation()) { err(409, msg) } else { e.into() }
}

/// 新增；回傳系統與金鑰（金鑰只有這次看得到）。
pub async fn add_system(pool: &SqlitePool, name: &str, config: SystemConfig, now: i64) -> Res<(System, String)> {
    let (name, config) = (checked_name(name)?, config.clean()?);
    let (id, key) = (new_id(), new_key());
    sqlx::query("INSERT INTO integrations (id, name, enabled, key_hash, command, config, created_at) VALUES (?,?,1,?,?,?,?)")
        .bind(&id).bind(&name).bind(hash(&key)).bind(command_col(&config)).bind(json(&config)).bind(now)
        .execute(pool).await.map_err(|e| unique(e, "這個指令已經被別的系統使用"))?;
    Ok((System { id, name, enabled: true, config, created_at: now }, key))
}

/// 測試中心的通知設定存成內建系統。金鑰產生後就丟掉，沒有人能拿它呼叫 API。
pub async fn save_test_center(c: &mut sqlx::SqliteConnection, enabled: bool, config: SystemConfig, now: i64) -> Res<()> {
    let config = config.clean()?;
    sqlx::query("INSERT INTO integrations (id, name, enabled, key_hash, command, config, created_at) VALUES (?,'測試中心',?,?,NULL,?,?) ON CONFLICT(id) DO UPDATE SET enabled = excluded.enabled, config = excluded.config")
        .bind(TEST_CENTER).bind(enabled).bind(hash(&new_key())).bind(json(&config)).bind(now).execute(c).await?;
    Ok(())
}

pub async fn update_system(pool: &SqlitePool, id: &str, name: &str, enabled: bool, config: SystemConfig) -> Res<System> {
    let (name, config) = (checked_name(name)?, config.clean()?);
    let n = sqlx::query("UPDATE integrations SET name = ?, enabled = ?, command = ?, config = ? WHERE id = ?")
        .bind(&name).bind(enabled).bind(command_col(&config)).bind(json(&config)).bind(id)
        .execute(pool).await.map_err(|e| unique(e, "這個指令已經被別的系統使用"))?.rows_affected();
    if n == 0 {
        return Err(err(404, "找不到這個整合系統"));
    }
    system(pool, id).await?.ok_or_else(|| err(404, "找不到這個整合系統"))
}

pub async fn rotate_key(pool: &SqlitePool, id: &str) -> Res<String> {
    let key = new_key();
    let n = sqlx::query("UPDATE integrations SET key_hash = ? WHERE id = ?").bind(hash(&key)).bind(id).execute(pool).await?.rows_affected();
    if n == 0 { Err(err(404, "找不到這個整合系統")) } else { Ok(key) }
}

fn checked_name(name: &str) -> Res<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 60 {
        return Err(err(400, "名稱要在 1 到 60 字之間"));
    }
    Ok(n.to_string())
}

pub(crate) fn json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

// ───────── 人員 ─────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Person {
    pub id: String,
    pub display_name: String,
    pub external_ref: Option<String>,
    /// 偏好的管道；空字串＝依預設順序。
    pub preferred: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Binding {
    pub person_id: String,
    pub channel: String,
    pub bot: String,
    pub address: String,
    pub verified_at: i64,
    pub method: String,
}

const PERSON_COLS: &str = "id, display_name, external_ref, preferred, active";

pub async fn people(pool: &SqlitePool) -> Result<Vec<Person>, sqlx::Error> {
    sqlx::query_as(&format!("SELECT {PERSON_COLS} FROM people ORDER BY display_name, id")).fetch_all(pool).await
}

/// 以員工識別碼或 id 找人。
pub async fn person(pool: &SqlitePool, reference: &str) -> Result<Option<Person>, sqlx::Error> {
    sqlx::query_as(&format!("SELECT {PERSON_COLS} FROM people WHERE external_ref = ?1 OR id = ?1 ORDER BY external_ref = ?1 DESC LIMIT 1")).bind(reference).fetch_optional(pool).await
}

/// 以內部 id 找人。已經存下來的 id 一律用這個：識別碼由外部填寫，不能讓它冒充別人的 id。
pub async fn person_by_id(pool: &SqlitePool, id: &str) -> Result<Option<Person>, sqlx::Error> {
    sqlx::query_as(&format!("SELECT {PERSON_COLS} FROM people WHERE id = ?")).bind(id).fetch_optional(pool).await
}

pub async fn bindings(pool: &SqlitePool, person_id: &str) -> Result<Vec<Binding>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM person_channels WHERE person_id = ? ORDER BY channel, bot").bind(person_id).fetch_all(pool).await
}

pub async fn all_bindings(pool: &SqlitePool) -> Result<Vec<Binding>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM person_channels ORDER BY person_id, channel, bot").fetch_all(pool).await
}

/// 送訊息的這個帳號是誰；停用的人也查得到（呼叫端要看 `active`）。Teams 的 aad 全租戶相同，不分 Bot。
pub async fn person_by_address(pool: &SqlitePool, channel: &str, bot: &str, address: &str) -> Result<Option<Person>, sqlx::Error> {
    sqlx::query_as("SELECT p.id, p.display_name, p.external_ref, p.preferred, p.active FROM people p JOIN person_channels c ON c.person_id = p.id WHERE c.channel = ?1 AND (c.bot = ?2 OR ?1 = 'teams') AND c.address = ?3 LIMIT 1")
        .bind(channel).bind(bot).bind(address).fetch_optional(pool).await
}

pub async fn save_person(pool: &SqlitePool, id: Option<&str>, name: &str, external_ref: &str, preferred: &str, now: i64) -> Res<Person> {
    let name = checked_name(name)?;
    let ext = external_ref.trim();
    // 看起來像內部 id 的識別碼會讓系統指到別人。
    let like_id = ext.len() == 32 && ext.bytes().all(|b| b.is_ascii_hexdigit());
    if ext.chars().count() > 120 || ext == "*" || like_id {
        return Err(err(400, "員工識別碼不合法"));
    }
    if !preferred.is_empty() && !CHANNELS.contains(&preferred) {
        return Err(err(400, "偏好的管道不存在"));
    }
    let ext = Some(ext).filter(|e| !e.is_empty());
    let id = match id {
        Some(id) => {
            let n = sqlx::query("UPDATE people SET display_name = ?, external_ref = ?, preferred = ? WHERE id = ?").bind(&name).bind(ext).bind(preferred).bind(id).execute(pool).await.map_err(|e| unique(e, "這個員工識別碼已經有人使用"))?.rows_affected();
            if n == 0 {
                return Err(err(404, "找不到這個人"));
            }
            id.to_string()
        }
        None => {
            let id = new_id();
            sqlx::query("INSERT INTO people (id, display_name, external_ref, preferred, active, created_at) VALUES (?,?,?,?,1,?)").bind(&id).bind(&name).bind(ext).bind(preferred).bind(now).execute(pool).await.map_err(|e| unique(e, "這個員工識別碼已經有人使用"))?;
            id
        }
    };
    person_by_id(pool, &id).await?.ok_or_else(|| err(404, "找不到這個人"))
}

/// 把帳號寫成同一種樣子，綁定與比對才會一致。
pub fn normalize_address(channel: &str, address: &str) -> String {
    let a = address.trim();
    match channel {
        LINE => crate::line_source::reply_target(&crate::line_source::sender_key(a)).unwrap_or_else(|| a.to_string()),
        TELEGRAM => a.to_string(),
        EMAIL => crate::rules::normalize(a),
        _ => a.to_lowercase(),
    }
}

/// 綁定已驗證的帳號。已屬於別人就拒絕；這個人在同一個 Bot 的舊帳號會被取代。
pub async fn bind(pool: &SqlitePool, person_id: &str, channel: &str, bot: &str, address: &str, method: &str, now: i64) -> Res<()> {
    bind_with(pool, person_id, channel, bot, address, method, now, true).await
}

/// `replace` 為 `false` 時不取代既有帳號（整合系統申請的綁定）：否則有綁定權限的系統可以把別人換成自己。
#[allow(clippy::too_many_arguments)]
pub async fn bind_with(pool: &SqlitePool, person_id: &str, channel: &str, bot: &str, address: &str, method: &str, now: i64, replace: bool) -> Res<()> {
    let address = normalize_address(channel, address);
    let mut tx = pool.begin().await?;
    // 先寫再讀：交易一開始就拿到寫入權，不會讀完才發現別人剛改過。
    sqlx::query("DELETE FROM person_channels WHERE person_id = ?1 AND channel = ?2 AND bot = ?3 AND (?4 OR address = ?5)").bind(person_id).bind(channel).bind(bot).bind(replace).bind(&address).execute(&mut *tx).await?;
    let has_other: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM person_channels WHERE person_id = ? AND channel = ? AND bot = ?)").bind(person_id).bind(channel).bind(bot).fetch_one(&mut *tx).await?;
    if has_other {
        return Err(err(409, "這個人已經綁定另一個帳號，請管理員先解除原本的綁定"));
    }
    let owner: Option<String> = sqlx::query_scalar("SELECT person_id FROM person_channels WHERE channel = ?1 AND (bot = ?2 OR ?1 = 'teams') AND address = ?3 AND person_id != ?4 LIMIT 1").bind(channel).bind(bot).bind(&address).bind(person_id).fetch_optional(&mut *tx).await?;
    if owner.is_some() {
        return Err(err(409, "這個帳號已經綁定其他人"));
    }
    sqlx::query("INSERT INTO person_channels (person_id, channel, bot, address, verified_at, method) VALUES (?,?,?,?,?,?)").bind(person_id).bind(channel).bind(bot).bind(&address).bind(now).bind(method).execute(&mut *tx).await.map_err(|e| unique(e, "這個帳號已經綁定其他人"))?;
    tx.commit().await?;
    Ok(())
}

pub async fn unbind(pool: &SqlitePool, person_id: &str, channel: &str, bot: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM person_channels WHERE person_id = ? AND channel = ? AND bot = ?").bind(person_id).bind(channel).bind(bot).execute(pool).await?.rows_affected() > 0)
}

// ───────── 收件目標（群組）─────────

#[derive(Debug, Clone, Serialize)]
pub struct Target {
    pub alias: String,
    pub label: String,
    pub dest: Dest,
}

fn target_of((alias, label, dest): (String, String, String)) -> Option<Target> {
    Some(Target { alias, label, dest: serde_json::from_str(&dest).ok()? })
}

pub async fn targets(pool: &SqlitePool) -> Result<Vec<Target>, sqlx::Error> {
    Ok(sqlx::query_as("SELECT alias, label, dest FROM message_targets ORDER BY alias").fetch_all(pool).await?.into_iter().filter_map(target_of).collect())
}

pub async fn target(pool: &SqlitePool, alias: &str) -> Result<Option<Target>, sqlx::Error> {
    Ok(sqlx::query_as("SELECT alias, label, dest FROM message_targets WHERE alias = ?").bind(alias).fetch_optional(pool).await?.and_then(target_of))
}

pub async fn save_target(pool: &SqlitePool, alias: &str, label: &str, channel: &str, bot: &str, address: &str, now: i64) -> Res<Target> {
    let alias = alias.trim();
    if alias.is_empty() || alias.len() > 60 || !alias.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(err(400, "代號只能用英數、-、_ 與 .，最多 60 字"));
    }
    if !CHANNELS.contains(&channel) {
        return Err(err(400, "管道不存在"));
    }
    // Teams 的頻道 id 有大小寫，不能轉小寫。
    let address = if channel == TEAMS { address.trim().to_string() } else { normalize_address(channel, address) };
    let ok = match channel {
        LINE => crate::line_source::valid_line_id(&address) && address.starts_with(['C', 'R']),
        TELEGRAM => address.parse::<i64>().is_ok_and(|n| n < 0),
        EMAIL => crate::rules::valid_address(&address) && address.contains('@'),
        _ => crate::teams_directory::channel(pool, bot, &address).await?.is_some(),
    };
    if !ok {
        return Err(err(400, match channel {
            LINE => "LINE 群組編號不正確（C 或 R 開頭）",
            TELEGRAM => "Telegram 群組編號必須是負數",
            EMAIL => "信箱格式不正確",
            _ => "找不到這個 Teams 頻道：請先在頻道裡 @Bot 一次",
        }));
    }
    let dest = Dest { channel: channel.into(), bot: if matches!(channel, TEAMS | LINE) { bot.to_string() } else { String::new() }, address, group: true, teams_conv: None, mail_token: None };
    sqlx::query("INSERT INTO message_targets (alias, label, dest, created_at) VALUES (?,?,?,?) ON CONFLICT(alias) DO UPDATE SET label = excluded.label, dest = excluded.dest").bind(alias).bind(label.trim()).bind(json(&dest)).bind(now).execute(pool).await?;
    Ok(Target { alias: alias.into(), label: label.trim().into(), dest })
}

pub async fn remove_target(pool: &SqlitePool, alias: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM message_targets WHERE alias = ?").bind(alias).execute(pool).await?.rows_affected() > 0)
}

// ───────── 設定與稽核 ─────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 使用者開得到的網址開頭，例如 `https://desk.example.com`；沒設定就不能用 Email 作答與綁定。
    pub public_url: String,
    /// 訊息內容保留天數。
    pub keep_days: i64,
    pub audit_keep_days: i64,
    /// 桌面版：本機整合 API。
    pub desktop_enabled: bool,
    pub desktop_lan: bool,
    pub desktop_port: u16,
    /// 桌面版：用哪個郵件帳號寄送。
    pub mail_account: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { public_url: String::new(), keep_days: 30, audit_keep_days: 365, desktop_enabled: false, desktop_lan: false, desktop_port: 8322, mail_account: String::new() }
    }
}

const SETTINGS_KEY: &str = "integration_settings";
const RECEIVING_KEY: &str = "integration_receiving";

/// 管理者開始綁定人員或找群組之後就一直是 true。
pub async fn receiving(pool: &SqlitePool) -> bool {
    crate::store::get_setting(pool, RECEIVING_KEY).await.ok().flatten().is_some()
}

pub async fn start_receiving(pool: &SqlitePool) -> Res<()> {
    Ok(crate::store::set_setting(pool, RECEIVING_KEY, "1").await?)
}

pub async fn settings(pool: &SqlitePool) -> Settings {
    crate::store::get_setting(pool, SETTINGS_KEY).await.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub async fn save_settings(pool: &SqlitePool, mut s: Settings) -> Res<Settings> {
    s.public_url = s.public_url.trim().trim_end_matches('/').to_string();
    if !s.public_url.is_empty() && !reqwest::Url::parse(&s.public_url).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some() && u.query().is_none()) {
        return Err(err(400, "公開網址必須是 https 開頭的網址"));
    }
    if !(1..=3650).contains(&s.keep_days) || !(1..=3650).contains(&s.audit_keep_days) {
        return Err(err(400, "保留天數要在 1 到 3650 之間"));
    }
    if s.desktop_port < 1024 {
        return Err(err(400, "連接埠要在 1024 以上"));
    }
    crate::store::set_setting(pool, SETTINGS_KEY, &json(&s)).await?;
    Ok(s)
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AuditRow {
    pub ts: i64,
    pub integration_id: String,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub detail: String,
}

/// 記一筆稽核。內容不可包含金鑰、代碼或簽章金鑰。
pub async fn audit<'e, E: SqliteExecutor<'e>>(ex: E, now: i64, system: &str, actor: &str, action: &str, target: &str, detail: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO integration_audit (ts, integration_id, actor, action, target, detail) VALUES (?,?,?,?,?,?)").bind(now).bind(system).bind(actor).bind(action).bind(target).bind(detail).execute(ex).await?;
    Ok(())
}

pub async fn audit_recent(pool: &SqlitePool, limit: i64) -> Result<Vec<AuditRow>, sqlx::Error> {
    sqlx::query_as("SELECT ts, integration_id, actor, action, target, detail FROM integration_audit ORDER BY id DESC LIMIT ?").bind(limit.clamp(1, 500)).fetch_all(pool).await
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;

    #[tokio::test]
    async fn the_key_is_stored_only_as_a_hash_and_stops_working_when_rotated_or_disabled() {
        let h = hub().await;
        let (s, key) = add_system(&h.pool, "發布平台", SystemConfig::default(), NOW).await.unwrap();
        let stored: String = sqlx::query_scalar("SELECT key_hash FROM integrations").fetch_one(&h.pool).await.unwrap();
        assert!(!stored.contains(&key) && stored == hash(&key));
        assert_eq!(system_by_key(&h.pool, &key).await.unwrap().unwrap().id, s.id);
        let new = rotate_key(&h.pool, &s.id).await.unwrap();
        assert!(system_by_key(&h.pool, &key).await.unwrap().is_none(), "舊金鑰立即失效");
        update_system(&h.pool, &s.id, "發布平台", false, SystemConfig::default()).await.unwrap();
        assert!(system_by_key(&h.pool, &new).await.unwrap().is_none(), "停用後不能用");
    }

    #[tokio::test]
    async fn commands_are_unique_and_reserved_words_are_refused() {
        let h = hub().await;
        let with = |c: &str| SystemConfig { command: c.into(), ..Default::default() };
        add_system(&h.pool, "a", with("/Deploy"), NOW).await.unwrap();
        assert_eq!(add_system(&h.pool, "b", with("/deploy"), NOW).await.unwrap_err().status, 409);
        for bad in ["deploy", "/", "/ask", "/end", "/有中文"] {
            assert_eq!(add_system(&h.pool, "c", with(bad), NOW).await.unwrap_err().status, 400, "{bad}");
        }
        add_system(&h.pool, "d", with(""), NOW).await.unwrap();
        add_system(&h.pool, "e", with(""), NOW).await.unwrap();
    }

    #[tokio::test]
    async fn one_account_belongs_to_one_person() {
        let h = hub().await;
        let a = save_person(&h.pool, None, "甲", "e1", "", NOW).await.unwrap();
        let b = save_person(&h.pool, None, "乙", "e2", "", NOW).await.unwrap();
        bind(&h.pool, &a.id, LINE, "default", UID, "code", NOW).await.unwrap();
        assert_eq!(bind(&h.pool, &b.id, LINE, "default", &UID.to_uppercase(), "code", NOW).await.unwrap_err().status, 409, "大小寫不同仍是同一個帳號");
        bind(&h.pool, &a.id, TEAMS, "default", "AAD-1", "admin", NOW).await.unwrap();
        assert_eq!(bind(&h.pool, &b.id, TEAMS, "other-bot", "aad-1", "admin", NOW).await.unwrap_err().status, 409, "Teams 的帳號不分 Bot");
        assert_eq!(person_by_address(&h.pool, TEAMS, "whatever", "aad-1").await.unwrap().unwrap().id, a.id);
    }

    #[tokio::test]
    async fn targets_must_be_groups_the_bot_knows() {
        let h = hub().await;
        assert!(save_target(&h.pool, "ops", "", LINE, "default", UID, NOW).await.is_err(), "個人不能登記成群組");
        assert!(save_target(&h.pool, "ops", "", TELEGRAM, "", "123", NOW).await.is_err());
        assert!(save_target(&h.pool, "ops", "", TEAMS, "default", "19:x@thread.tacv2", NOW).await.is_err(), "Bot 沒見過的頻道");
        assert!(save_target(&h.pool, "person:x", "", TELEGRAM, "", "-1", NOW).await.is_err(), "代號不能冒充人員");
        save_target(&h.pool, "ops", "", LINE, "default", GID, NOW).await.unwrap();
    }

    #[test]
    fn unreadable_permissions_mean_no_permissions() {
        let s = system_of(("i".into(), "n".into(), true, "{壞掉".into(), 0));
        assert!(!s.config.notify && !s.config.ask && !s.config.converse && s.config.channels.is_empty());
    }
}
