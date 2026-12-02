//! LINE 頻道（多個官方帳號）的清單。`default` 永遠存在，沿用既有憑證名稱與 webhook 路徑，舊設定零遷移。
//! 設計：docs/superpowers/specs/2026-12-02-line-channels-design.md
use crate::config::Config;
use crate::line_server::{LINE_SECRET_ID, LINE_TOKEN_ID};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

pub const DEFAULT_CHANNEL: &str = "default";
const SETTING_KEY: &str = "line_channels";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineChannel {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

fn default_channel() -> LineChannel {
    LineChannel { id: DEFAULT_CHANNEL.into(), name: "預設".into(), enabled: true }
}

/// 新增頻道用的 id：`[a-z0-9][a-z0-9-]{0,31}`，且不可是保留字 `default`。
pub fn valid_id(id: &str) -> bool {
    if id == DEFAULT_CHANNEL || id.is_empty() || id.len() > 32 {
        return false;
    }
    let mut chars = id.chars();
    let first = chars.next().unwrap();
    (first.is_ascii_lowercase() || first.is_ascii_digit()) && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn secret_id(channel: &str) -> String {
    if channel == DEFAULT_CHANNEL { LINE_SECRET_ID.to_string() } else { format!("{LINE_SECRET_ID}:{channel}") }
}

pub fn token_id(channel: &str) -> String {
    if channel == DEFAULT_CHANNEL { LINE_TOKEN_ID.to_string() } else { format!("{LINE_TOKEN_ID}:{channel}") }
}

pub fn webhook_path(channel: &str) -> String {
    if channel == DEFAULT_CHANNEL { crate::line_server::WEBHOOK_PATH.to_string() } else { format!("/line/webhook/{channel}") }
}

/// 專案接的頻道；空字串＝default。
pub fn channel_of(cfg: &Config) -> &str {
    if cfg.line_channel.is_empty() { DEFAULT_CHANNEL } else { &cfg.line_channel }
}

async fn load_stored(pool: &SqlitePool) -> Vec<LineChannel> {
    match crate::store::get_setting(pool, SETTING_KEY).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// 完整清單：default 永遠在第一個（沒存也補上）。
pub async fn list(pool: &SqlitePool) -> Vec<LineChannel> {
    let stored = load_stored(pool).await;
    let mut out = vec![stored.iter().find(|c| c.id == DEFAULT_CHANNEL).cloned().unwrap_or_else(default_channel)];
    for c in stored {
        if c.id != DEFAULT_CHANNEL && valid_id(&c.id) && !out.iter().any(|o| o.id == c.id) {
            out.push(c);
        }
    }
    out
}

pub async fn save(pool: &SqlitePool, channels: &[LineChannel]) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for c in channels {
        if c.id != DEFAULT_CHANNEL && !valid_id(&c.id) {
            return Err(format!("頻道 id 格式不正確：{}", c.id));
        }
        if seen.contains(&c.id.as_str()) {
            return Err(format!("頻道 id 重複：{}", c.id));
        }
        seen.push(&c.id);
    }
    let json = serde_json::to_string(channels).map_err(|e| e.to_string())?;
    crate::store::set_setting(pool, SETTING_KEY, &json).await.map_err(|e| e.to_string())
}

pub async fn add(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("頻道 id 格式不正確：{id}"));
    }
    let mut all = list(pool).await;
    if all.iter().any(|c| c.id == id) {
        return Err(format!("頻道已存在：{id}"));
    }
    all.push(LineChannel { id: id.into(), name: name.into(), enabled: true });
    save(pool, &all).await
}

async fn update(pool: &SqlitePool, id: &str, f: impl FnOnce(&mut LineChannel)) -> Result<(), String> {
    let mut all = list(pool).await;
    match all.iter_mut().find(|c| c.id == id) {
        Some(c) => f(c),
        None => return Err(format!("找不到頻道：{id}")),
    }
    save(pool, &all).await
}

pub async fn rename(pool: &SqlitePool, id: &str, name: &str) -> Result<(), String> {
    update(pool, id, |c| c.name = name.into()).await
}

pub async fn set_enabled(pool: &SqlitePool, id: &str, enabled: bool) -> Result<(), String> {
    update(pool, id, |c| c.enabled = enabled).await
}

/// 刪除頻道。default 永遠拒絕；仍有專案接著（`projects_using` 為專案名稱）時拒絕並列出名稱。
pub async fn remove(pool: &SqlitePool, id: &str, projects_using: &[String]) -> Result<(), String> {
    if id == DEFAULT_CHANNEL {
        return Err("預設頻道不可刪除（可以停用）".into());
    }
    if !projects_using.is_empty() {
        return Err(format!("仍有專案使用這個頻道：{}", projects_using.join("、")));
    }
    let mut all = list(pool).await;
    let before = all.len();
    all.retain(|c| c.id != id);
    if all.len() == before {
        return Err(format!("找不到頻道：{id}"));
    }
    save(pool, &all).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        p
    }

    #[test]
    fn valid_id_table() {
        let long_ok = "a".repeat(32);
        let too_long = "a".repeat(33);
        for (id, ok) in [
            ("acme", true),
            ("a", true),
            ("0a-b-1", true),
            (long_ok.as_str(), true),
            ("", false),
            ("default", false),
            ("Acme", false),
            ("-a", false),
            ("a/b", false),
            ("a:b", false),
            ("..", false),
            ("a..b", false),
            ("a_b", false),
            ("a b", false),
            (too_long.as_str(), false),
        ] {
            assert_eq!(valid_id(id), ok, "id={id:?}");
        }
    }

    #[test]
    fn default_channel_keeps_the_legacy_credential_names_and_path() {
        assert_eq!(secret_id("default"), LINE_SECRET_ID);
        assert_eq!(token_id("default"), LINE_TOKEN_ID);
        assert_eq!(secret_id("a"), "line_channel_secret:a");
        assert_eq!(token_id("a"), "line_channel_access_token:a");
        assert_eq!(webhook_path("default"), "/line/webhook");
        assert_eq!(webhook_path("acme"), "/line/webhook/acme");
    }

    #[test]
    fn channel_of_empty_is_default() {
        let mut c = Config::default();
        assert_eq!(channel_of(&c), "default");
        c.line_channel = "acme".into();
        assert_eq!(channel_of(&c), "acme");
    }

    #[test]
    fn old_project_settings_json_loads_as_default_channel() {
        let c: Config = serde_json::from_str(r#"{"enabled":true,"line_enabled":true}"#).unwrap();
        assert_eq!(c.line_channel, "");
        assert_eq!(channel_of(&c), DEFAULT_CHANNEL);
        // 全域設定不含 line_channel（它是每專案欄位）
        let g = serde_json::to_value(crate::config::GlobalConfig::default()).unwrap();
        assert!(g.get("line_channel").is_none());
    }

    #[tokio::test]
    async fn list_on_empty_settings_has_only_default() {
        let p = pool().await;
        let l = list(&p).await;
        assert_eq!(l, vec![LineChannel { id: "default".into(), name: "預設".into(), enabled: true }]);
    }

    #[tokio::test]
    async fn add_rejects_duplicates_default_and_bad_ids() {
        let p = pool().await;
        add(&p, "acme", "Acme").await.unwrap();
        assert!(add(&p, "acme", "again").await.is_err());
        assert!(add(&p, "default", "x").await.is_err());
        assert!(add(&p, "Bad/Id", "x").await.is_err());
        let ids: Vec<_> = list(&p).await.into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["default", "acme"]);
    }

    #[tokio::test]
    async fn save_round_trips_and_validates() {
        let p = pool().await;
        let chans = vec![
            LineChannel { id: "default".into(), name: "主帳號".into(), enabled: false },
            LineChannel { id: "b2".into(), name: "B".into(), enabled: true },
        ];
        save(&p, &chans).await.unwrap();
        assert_eq!(list(&p).await, chans);
        // 非法 id、重複 id 都拒絕，且不改動已存的
        assert!(save(&p, &[LineChannel { id: "../x".into(), name: "x".into(), enabled: true }]).await.is_err());
        let dup = LineChannel { id: "b2".into(), name: "B".into(), enabled: true };
        assert!(save(&p, &[dup.clone(), dup]).await.is_err());
        assert_eq!(list(&p).await, chans);
    }

    #[tokio::test]
    async fn default_is_first_even_when_stored_without_it_and_can_be_renamed_or_disabled() {
        let p = pool().await;
        save(&p, &[LineChannel { id: "zz".into(), name: "Z".into(), enabled: true }]).await.unwrap();
        let l = list(&p).await;
        assert_eq!(l[0].id, "default");
        assert_eq!(l[1].id, "zz");
        rename(&p, "default", "主帳號").await.unwrap();
        set_enabled(&p, "default", false).await.unwrap();
        set_enabled(&p, "zz", false).await.unwrap();
        let l = list(&p).await;
        assert_eq!((l[0].name.as_str(), l[0].enabled), ("主帳號", false));
        assert!(!l[1].enabled);
        assert!(rename(&p, "nope", "x").await.is_err());
        assert!(set_enabled(&p, "nope", true).await.is_err());
    }

    #[tokio::test]
    async fn remove_refuses_default_and_channels_in_use_naming_the_projects() {
        let p = pool().await;
        add(&p, "acme", "Acme").await.unwrap();
        let e = remove(&p, "acme", &["專案甲".into(), "專案乙".into()]).await.unwrap_err();
        assert!(e.contains("專案甲") && e.contains("專案乙"), "{e}");
        assert!(remove(&p, "default", &[]).await.is_err());
        assert!(remove(&p, "ghost", &[]).await.is_err());
        assert_eq!(list(&p).await.len(), 2);
        remove(&p, "acme", &[]).await.unwrap();
        assert_eq!(list(&p).await.len(), 1);
    }
}
