//! Teams Bot 清單（每個專案可接自己的 Bot）。`default` 永遠存在，沿用 `GlobalConfig.teams_app_id/teams_tenant_id`
//! 與祕密庫鍵 `teams_bot_secret`，舊設定零遷移。設計：docs/superpowers/specs/2026-12-09-teams-bots-design.md
use crate::config::{self, Config};
use crate::host::Secrets;
use crate::teams_api::TEAMS_SECRET_ID;
use crate::teams_server::Credentials;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

pub const DEFAULT_BOT: &str = "default";
pub const MAX_BOTS: usize = 10;
const SETTING_KEY: &str = "teams_bots";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsBot {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub tenant_id: String,
    /// 步驟 3「產生應用程式包」上次填的 Teams 顯示名稱與簡短說明（非機密；沒存過＝空字串，畫面用預設值）。
    #[serde(default)]
    pub pkg_name: String,
    #[serde(default)]
    pub pkg_desc: String,
}

/// 安裝包名稱與說明的字元上限（Teams manifest 的 short name 30、description 80；以字元數計，全形字算一個）。
pub const PKG_NAME_MAX: usize = 30;
pub const PKG_DESC_MAX: usize = 80;

fn default_bot() -> TeamsBot {
    TeamsBot { id: DEFAULT_BOT.into(), name: "預設".into(), enabled: true, app_id: String::new(), tenant_id: String::new(), pkg_name: String::new(), pkg_desc: String::new() }
}

/// 新增 Bot 用的 id：`[a-z0-9][a-z0-9-]{0,31}`，且不可是保留字 `default`。
pub fn valid_id(id: &str) -> bool {
    if id == DEFAULT_BOT || id.is_empty() || id.len() > 32 {
        return false;
    }
    let mut chars = id.chars();
    let first = chars.next().unwrap();
    (first.is_ascii_lowercase() || first.is_ascii_digit()) && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn secret_id(bot: &str) -> String {
    if bot == DEFAULT_BOT { TEAMS_SECRET_ID.to_string() } else { format!("{TEAMS_SECRET_ID}:{bot}") }
}

/// 專案接的 Bot；空字串＝default。
pub fn bot_of(cfg: &Config) -> &str {
    if cfg.teams_bot.is_empty() { DEFAULT_BOT } else { &cfg.teams_bot }
}

async fn load_stored(pool: &SqlitePool) -> Vec<TeamsBot> {
    match crate::store::get_setting(pool, SETTING_KEY).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// 完整清單：default 永遠第一個（沒存也補上），App ID／租戶取自 GlobalConfig。
pub async fn list(pool: &SqlitePool) -> Vec<TeamsBot> {
    let stored = load_stored(pool).await;
    let g = config::load_global(pool).await;
    let mut first = stored.iter().find(|b| b.id == DEFAULT_BOT).cloned().unwrap_or_else(default_bot);
    first.app_id = g.teams_app_id;
    first.tenant_id = g.teams_tenant_id;
    let mut out = vec![first];
    for b in stored {
        if b.id != DEFAULT_BOT && valid_id(&b.id) && !out.iter().any(|o| o.id == b.id) {
            out.push(b);
        }
    }
    out
}

pub async fn get(pool: &SqlitePool, id: &str) -> Option<TeamsBot> {
    list(pool).await.into_iter().find(|b| b.id == id)
}

/// 只存 default 的名稱／啟用旗標（App ID／租戶在 GlobalConfig），其餘 Bot 全存。
async fn save(pool: &SqlitePool, bots: &[TeamsBot]) -> Result<(), String> {
    let stored: Vec<TeamsBot> = bots
        .iter()
        .map(|b| if b.id == DEFAULT_BOT { TeamsBot { app_id: String::new(), tenant_id: String::new(), ..b.clone() } } else { b.clone() })
        .collect();
    let json = serde_json::to_string(&stored).map_err(|e| e.to_string())?;
    crate::store::set_setting(pool, SETTING_KEY, &json).await.map_err(|e| e.to_string())
}

pub async fn add(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("Bot id 格式不正確：{id}"));
    }
    let mut all = list(pool).await;
    if all.iter().any(|b| b.id == id) {
        return Err(format!("Bot 已存在：{id}"));
    }
    if all.len() >= MAX_BOTS {
        return Err(format!("Bot 最多 {MAX_BOTS} 個"));
    }
    all.push(TeamsBot { id: id.into(), name: name.into(), enabled: true, app_id: String::new(), tenant_id: String::new(), pkg_name: String::new(), pkg_desc: String::new() });
    save(pool, &all).await
}

async fn update(pool: &SqlitePool, id: &str, f: impl FnOnce(&mut TeamsBot)) -> Result<(), String> {
    let mut all = list(pool).await;
    match all.iter_mut().find(|b| b.id == id) {
        Some(b) => f(b),
        None => return Err(format!("找不到 Bot：{id}")),
    }
    save(pool, &all).await
}

pub async fn rename(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String> {
    update(pool, id, |b| b.name = name.into()).await
}

/// 記住步驟 3 的安裝包名稱與說明（只在產生安裝包時呼叫）。
/// 前後空白去掉、超過上限的部分截掉（以字元數計）；空白＝清掉，畫面回到預設值。
pub async fn set_package(pool: &SqlitePool, id: &str, name: &str, desc: &str) -> Result<(), String> {
    let cut = |s: &str, max: usize| s.trim().chars().take(max).collect::<String>();
    let (name, desc) = (cut(name, PKG_NAME_MAX), cut(desc, PKG_DESC_MAX));
    update(pool, id, |b| {
        b.pkg_name = name;
        b.pkg_desc = desc;
    })
    .await
}

pub async fn set_enabled(pool: &SqlitePool, id: &str, on: bool) -> Result<(), String> {
    update(pool, id, |b| b.enabled = on).await
}

/// 刪除 Bot。default 永遠拒絕；仍有專案接著（`using_projects` 為專案名稱）時拒絕並列出名稱。
pub async fn remove(pool: &SqlitePool, id: &str, using_projects: &[String]) -> Result<(), String> {
    if id == DEFAULT_BOT {
        return Err("預設 Bot 不可刪除（可以停用）".into());
    }
    if !using_projects.is_empty() {
        return Err(format!("仍有專案使用這個 Bot：{}", using_projects.join("、")));
    }
    let mut all = list(pool).await;
    let before = all.len();
    all.retain(|b| b.id != id);
    if all.len() == before {
        return Err(format!("找不到 Bot：{id}"));
    }
    save(pool, &all).await
}

/// 存憑證：default → 寫 GlobalConfig（驗證同 `teams_server::set_credentials`）；其他 → 寫清單內的 app_id／tenant_id。
/// 任一 Bot 的 App ID 與別的 Bot 重複 → Err（指出重複的 Bot 名稱；入站靠 aud 選 Bot，重複會分不清）。secret 空字串＝不變。
/// 公開網址是全域的：填了就寫進 GlobalConfig（default 時空字串也會清空，與舊行為相同）。
pub async fn set_credentials(pool: &SqlitePool, secrets: &dyn Secrets, bot: &str, c: &Credentials) -> Result<(), String> {
    let (app_id, tenant_id, public_url) = (c.app_id.trim(), c.tenant_id.trim(), c.public_url.trim().trim_end_matches('/'));
    if app_id.is_empty() || tenant_id.is_empty() {
        return Err("請填入 Bot 的 App ID 與租戶 ID".into());
    }
    if !public_url.is_empty() && !public_url.starts_with("https://") {
        return Err("公開網址必須是 https:// 開頭（Teams 只送到 HTTPS）".into());
    }
    let mut all = list(pool).await;
    if !all.iter().any(|b| b.id == bot) {
        return Err(format!("找不到 Bot：{bot}"));
    }
    if let Some(other) = all.iter().find(|b| b.id != bot && !b.app_id.is_empty() && b.app_id.eq_ignore_ascii_case(app_id)) {
        return Err(format!("這個 App ID 已被 Bot「{}」使用，每個 Bot 要用自己的 App ID", other.name));
    }
    let secret = c.secret.trim();
    if !secret.is_empty() {
        secrets.set(&secret_id(bot), secret)?;
    }
    if bot == DEFAULT_BOT {
        let mut g = config::load_global(pool).await;
        g.teams_app_id = app_id.to_string();
        g.teams_tenant_id = tenant_id.to_string();
        g.teams_public_url = public_url.to_string();
        return config::save_global(pool, &g).await.map_err(|e| e.to_string());
    }
    if !public_url.is_empty() {
        let mut g = config::load_global(pool).await;
        g.teams_public_url = public_url.to_string();
        config::save_global(pool, &g).await.map_err(|e| e.to_string())?;
    }
    if let Some(b) = all.iter_mut().find(|b| b.id == bot) {
        b.app_id = app_id.to_string();
        b.tenant_id = tenant_id.to_string();
    }
    save(pool, &all).await
}

/// 清除該 Bot 的憑證：刪它的 client secret、清掉 App ID 與租戶 ID（公開網址、允許清單與 issuer 保留）。
pub async fn clear_credentials(pool: &SqlitePool, secrets: &dyn Secrets, bot: &str) -> Result<(), String> {
    if get(pool, bot).await.is_none() {
        return Err(format!("找不到 Bot：{bot}"));
    }
    secrets.delete(&secret_id(bot))?;
    if bot == DEFAULT_BOT {
        let mut g = config::load_global(pool).await;
        g.teams_app_id.clear();
        g.teams_tenant_id.clear();
        return config::save_global(pool, &g).await.map_err(|e| e.to_string());
    }
    update(pool, bot, |b| {
        b.app_id.clear();
        b.tenant_id.clear();
    })
    .await
}

/// 已啟用且有 App ID 的 Bot（入站要比對 aud 的集合）。
pub async fn active(pool: &SqlitePool) -> Vec<TeamsBot> {
    list(pool).await.into_iter().filter(|b| b.enabled && !b.app_id.is_empty()).collect()
}

pub fn secret_of(secrets: &dyn Secrets, bot: &str) -> Option<String> {
    secrets.get(&secret_id(bot)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemSecrets(parking_lot::Mutex<HashMap<String, String>>);
    impl Secrets for MemSecrets {
        fn get(&self, id: &str) -> Option<String> {
            self.0.lock().get(id).cloned()
        }
        fn set(&self, id: &str, value: &str) -> Result<(), String> {
            self.0.lock().insert(id.into(), value.into());
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.0.lock().remove(id);
            Ok(())
        }
    }

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        p
    }

    fn creds(app: &str, tenant: &str, secret: &str) -> Credentials {
        Credentials { app_id: app.into(), tenant_id: tenant.into(), secret: secret.into(), public_url: String::new() }
    }

    #[tokio::test]
    async fn default_always_exists_and_reads_the_legacy_global_credentials() {
        let p = pool().await;
        let l = list(&p).await;
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].id.as_str(), l[0].app_id.as_str(), l[0].enabled), ("default", "", true));
        let mut g = config::load_global(&p).await;
        g.teams_app_id = "app-1".into();
        g.teams_tenant_id = "tid-1".into();
        config::save_global(&p, &g).await.unwrap();
        let l = list(&p).await;
        assert_eq!((l[0].id.as_str(), l[0].app_id.as_str(), l[0].tenant_id.as_str()), ("default", "app-1", "tid-1"));
        add(&p, "b2", "乙").await.unwrap();
        assert_eq!(list(&p).await[0].id, "default", "default 永遠第一個");
        assert_eq!(get(&p, "default").await.unwrap().app_id, "app-1");
    }

    #[test]
    fn ids_follow_the_format_and_default_is_reserved() {
        for id in ["a", "bot-2"] {
            assert!(valid_id(id), "{id}");
        }
        let long = "a".repeat(33);
        for id in ["default", "", "-a", "A", long.as_str()] {
            assert!(!valid_id(id), "{id:?}");
        }
        assert!(valid_id(&"a".repeat(32)));
    }

    #[tokio::test]
    async fn add_rename_disable_and_limit() {
        let p = pool().await;
        for i in 1..MAX_BOTS {
            add(&p, &format!("b{i}"), "x").await.unwrap();
        }
        assert_eq!(list(&p).await.len(), MAX_BOTS);
        assert!(add(&p, "b99", "x").await.is_err(), "第 11 個要被擋");
        assert!(add(&p, "b1", "x").await.is_err(), "重複 id");
        assert!(add(&p, "default", "x").await.is_err());
        rename(&p, "b1", "新名").await.unwrap();
        set_enabled(&p, "b1", false).await.unwrap();
        let b = get(&p, "b1").await.unwrap();
        assert_eq!((b.name.as_str(), b.enabled), ("新名", false));
        set_enabled(&p, "default", false).await.unwrap();
        assert!(!get(&p, "default").await.unwrap().enabled);
        assert!(rename(&p, "nope", "x").await.is_err());
    }

    #[tokio::test]
    async fn removing_a_bot_in_use_is_refused_and_names_the_projects() {
        let p = pool().await;
        add(&p, "b2", "乙").await.unwrap();
        let e = remove(&p, "b2", &["銷售".into()]).await.unwrap_err();
        assert!(e.contains("銷售"), "{e}");
        assert!(remove(&p, "default", &[]).await.is_err());
        assert!(remove(&p, "default", &["銷售".into()]).await.is_err());
        remove(&p, "b2", &[]).await.unwrap();
        assert!(get(&p, "b2").await.is_none());
    }

    #[tokio::test]
    async fn credentials_per_bot_go_to_the_right_place() {
        let p = pool().await;
        let s = MemSecrets::default();
        add(&p, "b2", "乙").await.unwrap();
        set_credentials(&p, &s, "default", &creds("app-1", "tid-1", "sec-d")).await.unwrap();
        set_credentials(&p, &s, "b2", &creds("app-2", "tid-2", "sec-b")).await.unwrap();
        assert_eq!(s.get("teams_bot_secret").as_deref(), Some("sec-d"));
        assert_eq!(s.get("teams_bot_secret:b2").as_deref(), Some("sec-b"));
        assert_eq!((secret_of(&s, "default").as_deref(), secret_of(&s, "b2").as_deref()), (Some("sec-d"), Some("sec-b")));
        let g = config::load_global(&p).await;
        assert_eq!((g.teams_app_id.as_str(), g.teams_tenant_id.as_str()), ("app-1", "tid-1"));
        let b2 = get(&p, "b2").await.unwrap();
        assert_eq!((b2.app_id.as_str(), b2.tenant_id.as_str()), ("app-2", "tid-2"));
        let dump = format!("{}{}", crate::store::get_setting(&p, SETTING_KEY).await.unwrap().unwrap(), serde_json::to_string(&g).unwrap());
        assert!(!dump.contains("sec-d") && !dump.contains("sec-b"), "secret 不可進設定");
        // secret 空字串＝不變；驗證同舊版
        set_credentials(&p, &s, "b2", &creds("app-2", "tid-9", "")).await.unwrap();
        assert_eq!(s.get("teams_bot_secret:b2").as_deref(), Some("sec-b"));
        assert!(set_credentials(&p, &s, "b2", &creds(" ", "t", "")).await.is_err());
        assert!(set_credentials(&p, &s, "b2", &creds("a", "", "")).await.is_err());
        assert!(set_credentials(&p, &s, "b2", &Credentials { public_url: "http://x".into(), ..creds("a", "t", "") }).await.is_err());
        assert!(set_credentials(&p, &s, "nope", &creds("a", "t", "")).await.is_err());
    }

    #[tokio::test]
    async fn an_app_id_cannot_be_used_by_two_bots() {
        let p = pool().await;
        let s = MemSecrets::default();
        add(&p, "b2", "乙").await.unwrap();
        set_credentials(&p, &s, "default", &creds("App-1", "tid", "")).await.unwrap();
        let e = set_credentials(&p, &s, "b2", &creds("app-1", "tid", "x")).await.unwrap_err();
        assert!(e.contains("預設"), "{e}");
        assert!(s.get("teams_bot_secret:b2").is_none(), "被拒時不可先寫 secret");
        assert_eq!(get(&p, "b2").await.unwrap().app_id, "");
        // 自己改自己的不算重複
        set_credentials(&p, &s, "default", &creds("app-1", "tid", "")).await.unwrap();
    }

    #[tokio::test]
    async fn clear_credentials_removes_that_bots_secret_only() {
        let p = pool().await;
        let s = MemSecrets::default();
        add(&p, "b2", "乙").await.unwrap();
        set_credentials(&p, &s, "default", &creds("app-1", "tid-1", "sec-d")).await.unwrap();
        set_credentials(&p, &s, "b2", &creds("app-2", "tid-2", "sec-b")).await.unwrap();
        clear_credentials(&p, &s, "b2").await.unwrap();
        assert!(s.get("teams_bot_secret:b2").is_none());
        assert_eq!(s.get("teams_bot_secret").as_deref(), Some("sec-d"));
        assert_eq!(get(&p, "b2").await.unwrap().app_id, "");
        assert_eq!(get(&p, "default").await.unwrap().app_id, "app-1");
        clear_credentials(&p, &s, "default").await.unwrap();
        assert!(s.get("teams_bot_secret").is_none());
        assert_eq!(config::load_global(&p).await.teams_app_id, "");
    }

    #[tokio::test]
    async fn active_lists_only_enabled_bots_with_an_app_id() {
        let p = pool().await;
        let s = MemSecrets::default();
        assert!(active(&p).await.is_empty(), "default 沒 App ID 不算");
        add(&p, "b2", "乙").await.unwrap();
        add(&p, "b3", "丙").await.unwrap();
        add(&p, "b4", "丁").await.unwrap();
        set_credentials(&p, &s, "default", &creds("app-1", "t", "")).await.unwrap();
        set_credentials(&p, &s, "b2", &creds("app-2", "t", "")).await.unwrap();
        set_credentials(&p, &s, "b3", &creds("app-3", "t", "")).await.unwrap();
        set_enabled(&p, "b3", false).await.unwrap();
        let ids: Vec<String> = active(&p).await.into_iter().map(|b| b.id).collect();
        assert_eq!(ids, vec!["default", "b2"]);
    }
    #[tokio::test]
    async fn the_package_text_is_remembered_per_bot_and_survives_other_edits() {
        let p = pool().await;
        let s = MemSecrets::default();
        add(&p, "b2", "乙").await.unwrap();
        assert_eq!((get(&p, "b2").await.unwrap().pkg_name.as_str(), get(&p, "b2").await.unwrap().pkg_desc.as_str()), ("", ""), "沒存過是空字串");
        set_package(&p, "b2", "乙專案客服", "找我問問題").await.unwrap();
        set_package(&p, "default", "預設客服", "預設說明").await.unwrap();
        let b2 = get(&p, "b2").await.unwrap();
        assert_eq!((b2.pkg_name.as_str(), b2.pkg_desc.as_str()), ("乙專案客服", "找我問問題"));
        let d = get(&p, "default").await.unwrap();
        assert_eq!((d.pkg_name.as_str(), d.pkg_desc.as_str()), ("預設客服", "預設說明"), "default 也要記住");
        // 改名、停用、存憑證、清憑證都不能洗掉它（default 的憑證另存在 GlobalConfig）。
        rename(&p, "b2", "新乙").await.unwrap();
        set_enabled(&p, "b2", false).await.unwrap();
        set_credentials(&p, &s, "b2", &creds("app-2", "t", "x")).await.unwrap();
        set_credentials(&p, &s, "default", &creds("app-1", "t", "x")).await.unwrap();
        clear_credentials(&p, &s, "b2").await.unwrap();
        clear_credentials(&p, &s, "default").await.unwrap();
        assert_eq!(get(&p, "b2").await.unwrap().pkg_name, "乙專案客服");
        assert_eq!(get(&p, "default").await.unwrap().pkg_desc, "預設說明");
        // 兩個 Bot 互不影響；存的是非機密文字，不進祕密庫。
        set_package(&p, "b2", "只改乙", "x").await.unwrap();
        assert_eq!(get(&p, "default").await.unwrap().pkg_name, "預設客服");
        assert!(s.0.lock().keys().all(|k| k.starts_with("teams_bot_secret")), "祕密庫只該有 secret");
    }

    #[tokio::test]
    async fn the_package_text_is_trimmed_cut_by_characters_and_can_be_cleared() {
        let p = pool().await;
        add(&p, "b2", "乙").await.unwrap();
        let long_name = "客".repeat(PKG_NAME_MAX + 5);
        let long_desc = "說".repeat(PKG_DESC_MAX + 5);
        set_package(&p, "b2", &format!("  {long_name}  "), &long_desc).await.unwrap();
        let b = get(&p, "b2").await.unwrap();
        assert_eq!((b.pkg_name.chars().count(), b.pkg_desc.chars().count()), (PKG_NAME_MAX, PKG_DESC_MAX), "全形字以字元數計");
        assert!(b.pkg_name.chars().all(|c| c == '客'), "前後空白要先去掉再截");
        let exact = "a".repeat(PKG_NAME_MAX);
        set_package(&p, "b2", &exact, "d").await.unwrap();
        assert_eq!(get(&p, "b2").await.unwrap().pkg_name, exact, "剛好上限不動");
        set_package(&p, "b2", "  ", "").await.unwrap();
        let b = get(&p, "b2").await.unwrap();
        assert_eq!((b.pkg_name.as_str(), b.pkg_desc.as_str()), ("", ""), "空白＝清掉，回到預設值");
        assert!(set_package(&p, "nope", "x", "y").await.is_err());
    }

    #[tokio::test]
    async fn bots_saved_before_the_package_fields_existed_still_load() {
        let p = pool().await;
        let old = r#"[{"id":"b2","name":"乙","enabled":true,"app_id":"app-2","tenant_id":"t"}]"#;
        crate::store::set_setting(&p, SETTING_KEY, old).await.unwrap();
        let b = get(&p, "b2").await.unwrap();
        assert_eq!((b.app_id.as_str(), b.pkg_name.as_str(), b.pkg_desc.as_str()), ("app-2", "", ""));
    }
}
