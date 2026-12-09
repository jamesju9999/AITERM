//! AITERM（Tauri 指令）與 aiterm-intake-server（HTTP API）共用的操作：設定、白名單。
//! 兩邊只負責「怎麼收到請求、怎麼通知」，商業規則都在這裡，才能保證設定對等。
use crate::config::{self, Config};
use crate::rules::{self, Level, Sender};
use crate::{line_store, store};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

fn e(err: sqlx::Error) -> String {
    err.to_string()
}

/// 設定頁要的資料：該專案的設定，加上「是否存過」與「是不是 Telegram 預設專案」。
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ConfigView {
    pub config: Config,
    pub saved: bool,
    pub telegram_default: bool,
}

pub async fn get_config(pool: &SqlitePool, project_id: &str) -> ConfigView {
    let mut config = config::load(pool, project_id).await;
    let global = config::load_global(pool).await;
    config.web_port = global.web_port; // 埠號是所有專案共用的
    config.line_port = global.line_port;
    config.line_retention_days = global.line_retention_days;
    config.line_push_after_secs = global.line_push_after_secs;
    config.line_group_push_max_members = global.line_group_push_max_members;
    config.line_warn_pct = global.line_warn_pct;
    config.line_stop_group_push_pct = global.line_stop_group_push_pct;
    config.line_daily_cap_per_chat = global.line_daily_cap_per_chat;
    config.line_ack_with_button = global.line_ack_with_button;
    config.line_skip_chitchat = global.line_skip_chitchat;
    config.held_enabled = global.held_enabled;
    config.held_days = global.held_days;
    config.held_max_per_sender = global.held_max_per_sender;
    config.teams_app_id = global.teams_app_id.clone();
    config.teams_tenant_id = global.teams_tenant_id.clone();
    config.teams_public_url = global.teams_public_url.clone();
    config.teams_allowed_tenants = global.teams_allowed_tenants.clone();
    config.teams_issuers = global.teams_issuers.clone();
    ConfigView {
        saved: config::exists(pool, project_id).await,
        telegram_default: !project_id.is_empty() && global.telegram_default_project == project_id,
        config,
    }
}

/// 與其他**專案**衝突就拒絕並指出是哪個；與升級前遺留的「未歸屬」設定衝突，則直接把那份舊設定停用。
/// 舊設定在畫面上看不到也關不掉，不能讓使用者被一個看不見的東西擋住；它的用途已經由新專案接手。
pub async fn resolve_conflicts(pool: &SqlitePool, project_id: &str, cfg: &Config, projects: &[(String, String)]) -> Result<(), String> {
    for (id, name) in projects {
        if id == project_id {
            continue;
        }
        let other = config::load(pool, id).await;
        if let Some(field) = config::conflict(cfg, &other) {
            let what = match field {
                "dedicated" => "這個信箱已被設為另一個專案的專用信箱，同一個信箱不能同時給多個專案",
                "alias" => "收件別名跟另一個專案相同",
                _ => "主旨標籤跟另一個專案相同",
            };
            return Err(format!("與專案「{name}」衝突：{what}"));
        }
    }
    if !project_id.is_empty() {
        let mut legacy = config::load(pool, "").await;
        if config::conflict(cfg, &legacy).is_some() {
            legacy.enabled = false;
            config::save(pool, "", &legacy).await.map_err(e)?;
        }
    }
    Ok(())
}

/// 儲存設定：清理參考資料夾、檢查歸屬衝突、同步全域埠號與保留天數、Telegram 預設專案。
/// 呼叫端存完之後自己負責重啟收訊與通知。
pub async fn set_config(pool: &SqlitePool, project_id: &str, config: Config, telegram_default: bool, projects: &[(String, String)]) -> Result<(), String> {
    let mut config = config;
    config.reference_folders = config.reference_folders.cleaned();
    if !config::DB_MODES.contains(&config.db_mode.as_str()) {
        return Err(format!("資料庫權限只能是 {}", config::DB_MODES.join("、")));
    }
    config.db_conns = config::clean_db_conns(&config.db_conns);
    // 專案接的 Teams Bot 必須存在（空字串＝default，一律合法）。
    if !config.teams_bot.trim().is_empty() && crate::teams_bots::get(pool, config.teams_bot.trim()).await.is_none() {
        return Err(format!("找不到 Teams Bot「{}」，請先新增這個 Bot 或改選別的", config.teams_bot.trim()));
    }
    resolve_conflicts(pool, project_id, &config, projects).await?;
    let mut global = config::load_global(pool).await;
    global.web_port = config.web_port;
    global.line_port = config.line_port;
    global.line_retention_days = config.line_retention_days;
    global.line_push_after_secs = config.line_push_after_secs;
    global.line_group_push_max_members = config.line_group_push_max_members;
    global.line_warn_pct = config.line_warn_pct;
    global.line_stop_group_push_pct = config.line_stop_group_push_pct;
    global.line_daily_cap_per_chat = config.line_daily_cap_per_chat;
    global.line_ack_with_button = config.line_ack_with_button;
    global.line_skip_chitchat = config.line_skip_chitchat;
    global.held_enabled = config.held_enabled;
    global.held_days = config.held_days.clamp(1, 30);
    global.held_max_per_sender = config.held_max_per_sender.clamp(1, 100);
    // Teams 的 App ID／租戶 ID／公開網址只由憑證 API（teams_server::set_credentials）寫入：
    // 專案設定裡的是唯讀鏡像，畫面若帶著舊值送回來也不能把剛存的憑證蓋掉。
    global.teams_allowed_tenants = config::clean_paths(&config.teams_allowed_tenants);
    global.teams_issuers = config::clean_paths(&config.teams_issuers);
    if telegram_default && !project_id.is_empty() {
        global.telegram_default_project = project_id.to_string();
    } else if global.telegram_default_project == project_id {
        global.telegram_default_project.clear();
    }
    config::save_global(pool, &global).await.map_err(e)?;
    config::save(pool, project_id, &config).await.map_err(e)?;
    Ok(())
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SenderDto {
    pub address: String,
    pub level: Level,
    pub skip_auth: bool,
    /// 備註名稱（例如群組叫什麼）；沒有就是空字串。
    #[serde(default)]
    pub label: String,
}

pub async fn list_senders(pool: &SqlitePool, project_id: &str) -> Result<Vec<SenderDto>, String> {
    let labels = store::sender_labels(pool, project_id).await.map_err(e)?;
    Ok(store::list_senders(pool, project_id)
        .await
        .map_err(e)?
        .into_iter()
        .map(|s| {
            let label = labels.get(&rules::normalize(&s.address)).cloned().unwrap_or_default();
            SenderDto { address: s.address, level: s.level, skip_auth: s.skip_auth, label }
        })
        .collect())
}

pub async fn upsert_sender(pool: &SqlitePool, project_id: &str, sender: SenderDto) -> Result<(), String> {
    if !rules::valid_address(&sender.address) {
        return Err("請輸入有效的電子郵件地址、Telegram 聊天室 tg:<chat_id>、LINE userId（U 開頭共 33 字元），或 Teams 使用者 teams:<物件識別碼>".into());
    }
    let address = sender.address.clone();
    store::upsert_sender(pool, project_id, &Sender { address: sender.address, level: sender.level, skip_auth: sender.skip_auth }).await.map_err(e)?;
    // 有給備註就存；沒給時，LINE 群組／使用者若已知道名稱（LINE 查得到或「最近出現」記過），就用那個名稱，免得清單上只剩一串編號。
    let mut label = sender.label;
    if label.trim().is_empty() && store::sender_label(pool, project_id, &address).await.map_err(e)?.is_none() {
        let key = rules::normalize(&address);
        if let Some(id) = key.strip_prefix("line:") {
            label = line_store::get_name(pool, id).await.map_err(e)?.or(line_store::unknown_name(pool, id).await.map_err(e)?).unwrap_or_default();
        } else if key.starts_with("teams:") {
            label = crate::teams_store::unknown_name(pool, crate::teams_bots::bot_of(&config::load(pool, project_id).await), &key).await.map_err(e)?.unwrap_or_default();
        }
    }
    if !label.trim().is_empty() {
        store::set_sender_label(pool, project_id, &address, &label).await.map_err(e)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        p
    }

    #[tokio::test]
    async fn adding_a_teams_unknown_sender_takes_the_name_noted_under_the_projects_own_bot() {
        let p = pool().await;
        crate::teams_store::note_unknown(&p, "default", "teams:aad-1", "預設名", "x", 1).await.unwrap();
        crate::teams_store::note_unknown(&p, "b2", "teams:aad-1", "乙名", "x", 1).await.unwrap();
        config::save(&p, "p2", &Config { teams_bot: "b2".into(), ..Config::default() }).await.unwrap();
        let dto = || SenderDto { address: "teams:aad-1".into(), level: Level::Internal, skip_auth: false, label: String::new() };
        upsert_sender(&p, "p2", dto()).await.unwrap();
        upsert_sender(&p, "p1", dto()).await.unwrap(); // 沒設定的專案＝default
        let label = |proj: &'static str| {
            let p = p.clone();
            async move { list_senders(&p, proj).await.unwrap()[0].label.clone() }
        };
        assert_eq!(label("p2").await, "乙名", "接 b2 的專案帶出 b2 的名稱");
        assert_eq!(label("p1").await, "預設名");
    }

    #[tokio::test]
    async fn db_settings_are_cleaned_saved_and_an_unknown_mode_is_refused() {
        let p = pool().await;
        let cfg = Config { db_conns: vec![" c1 ".into(), "c1".into(), "c2".into()], db_mode: "approve".into(), ..Config::default() };
        set_config(&p, "p1", cfg, false, &[("p1".into(), "甲".into())]).await.unwrap();
        let v = get_config(&p, "p1").await.config;
        assert_eq!((v.db_conns, v.db_mode.as_str()), (vec!["c1".to_string(), "c2".to_string()], "approve"));
        let bad = Config { db_mode: "root".into(), ..Config::default() };
        let err = set_config(&p, "p1", bad, false, &[("p1".into(), "甲".into())]).await.unwrap_err();
        assert!(err.contains("read") && err.contains("approve") && err.contains("write"), "{err}");
    }

    #[tokio::test]
    async fn held_settings_round_trip_through_the_global_config_and_are_clamped() {
        let p = pool().await;
        let cfg = Config { held_enabled: false, held_days: 3, held_max_per_sender: 5, ..Config::default() };
        set_config(&p, "p1", cfg, false, &[("p1".into(), "甲".into())]).await.unwrap();
        let v = get_config(&p, "p2").await.config;
        assert_eq!((v.held_enabled, v.held_days, v.held_max_per_sender), (false, 3, 5), "全域共用，別的專案也讀得到");
        let wild = Config { held_days: 0, held_max_per_sender: 9999, ..Config::default() };
        set_config(&p, "p1", wild, false, &[("p1".into(), "甲".into())]).await.unwrap();
        let g = config::load_global(&p).await;
        assert_eq!((g.held_days, g.held_max_per_sender), (1, 100));
    }

    #[tokio::test]
    async fn config_round_trips_and_mirrors_the_global_ports() {
        let p = pool().await;
        let cfg = Config { line_port: 9123, line_retention_days: 7, ..Config::default() };
        set_config(&p, "p1", cfg, false, &[("p1".into(), "甲".into())]).await.unwrap();
        let v = get_config(&p, "p1").await;
        assert!(v.saved);
        assert_eq!((v.config.line_port, v.config.line_retention_days), (9123, 7));
        assert!(!get_config(&p, "p2").await.saved, "沒存過的專案不算已儲存");
    }

    #[tokio::test]
    async fn line_cost_policy_fields_round_trip_through_the_global_config() {
        let p = pool().await;
        let cfg = Config {
            line_push_after_secs: 120,
            line_group_push_max_members: 7,
            line_warn_pct: 70,
            line_stop_group_push_pct: 90,
            line_daily_cap_per_chat: 12,
            line_ack_with_button: true,
            line_skip_chitchat: false,
            ..Config::default()
        };
        set_config(&p, "p1", cfg, false, &[("p1".into(), "甲".into())]).await.unwrap();
        // 另一個專案讀到的是共用值，不是自己的舊值。
        let c = get_config(&p, "p2").await.config;
        assert_eq!((c.line_push_after_secs, c.line_group_push_max_members, c.line_warn_pct), (120, 7, 70));
        assert_eq!((c.line_stop_group_push_pct, c.line_daily_cap_per_chat), (90, 12));
        assert_eq!((c.line_ack_with_button, c.line_skip_chitchat), (true, false));
        let g = config::load_global(&p).await;
        assert_eq!((g.line_push_after_secs, g.line_daily_cap_per_chat, g.line_ack_with_button, g.line_skip_chitchat), (120, 12, true, false));
    }

    #[tokio::test]
    async fn teams_global_fields_go_through_the_global_config_but_teams_enabled_stays_per_project() {
        let p = pool().await;
        // App ID／租戶 ID／公開網址由「Teams 憑證」API 管（teams_server::set_credentials），專案設定只鏡像顯示。
        let mut g = config::load_global(&p).await;
        (g.teams_app_id, g.teams_tenant_id, g.teams_public_url) = ("app-1".into(), "tid-1".into(), "https://bot.example.com".into());
        config::save_global(&p, &g).await.unwrap();
        let cfg = Config {
            teams_enabled: true,
            teams_allowed_tenants: vec!["tid-1".into(), "tid-2".into()],
            teams_issuers: vec!["https://api.botframework.com".into(), "https://sts.windows.net/tid-1/".into()],
            ..get_config(&p, "p1").await.config
        };
        set_config(&p, "p1", cfg, false, &[("p1".into(), "甲".into())]).await.unwrap();
        let g = config::load_global(&p).await;
        assert_eq!((g.teams_app_id.as_str(), g.teams_tenant_id.as_str(), g.teams_public_url.as_str()), ("app-1", "tid-1", "https://bot.example.com"));
        assert_eq!(g.teams_allowed_tenants, vec!["tid-1".to_string(), "tid-2".to_string()]);
        assert_eq!(g.teams_issuers.len(), 2);
        // 另一個專案讀到共用值，但 teams_enabled 是各專案自己的
        let c = get_config(&p, "p2").await.config;
        assert_eq!((c.teams_app_id.as_str(), c.teams_tenant_id.as_str(), c.teams_public_url.as_str()), ("app-1", "tid-1", "https://bot.example.com"));
        assert_eq!((c.teams_allowed_tenants.len(), c.teams_issuers.len()), (2, 2));
        assert!(!c.teams_enabled);
        assert!(get_config(&p, "p1").await.config.teams_enabled);
    }

    /// 設定頁打開時讀到的專案設定（還沒有 Teams 憑證），在使用者另外存了憑證之後才按「儲存」：
    /// 舊畫面帶著空的 App ID 送回來，不可把剛存的憑證清掉。
    #[tokio::test]
    async fn saving_a_stale_project_config_does_not_clear_the_teams_credentials() {
        let p = pool().await;
        let stale = get_config(&p, "p1").await.config;
        let mut g = config::load_global(&p).await;
        (g.teams_app_id, g.teams_tenant_id, g.teams_public_url) = ("app-1".into(), "tid-1".into(), "https://bot.example.com".into());
        config::save_global(&p, &g).await.unwrap();
        set_config(&p, "p1", Config { teams_enabled: true, ..stale }, false, &[]).await.unwrap();
        let g = config::load_global(&p).await;
        assert_eq!((g.teams_app_id.as_str(), g.teams_tenant_id.as_str(), g.teams_public_url.as_str()), ("app-1", "tid-1", "https://bot.example.com"));
    }

    #[tokio::test]
    async fn telegram_default_is_set_and_cleared() {
        let p = pool().await;
        set_config(&p, "p1", Config::default(), true, &[]).await.unwrap();
        assert!(get_config(&p, "p1").await.telegram_default);
        set_config(&p, "p1", Config::default(), false, &[]).await.unwrap();
        assert!(!get_config(&p, "p1").await.telegram_default);
    }

    #[tokio::test]
    async fn an_invalid_sender_address_is_refused_and_labels_are_kept() {
        let p = pool().await;
        let bad = SenderDto { address: "not an address".into(), level: Level::External, skip_auth: false, label: String::new() };
        assert!(upsert_sender(&p, "p1", bad).await.is_err());
        let ok = SenderDto { address: "bob@corp.com".into(), level: Level::Internal, skip_auth: false, label: "小明".into() };
        upsert_sender(&p, "p1", ok.clone()).await.unwrap();
        assert_eq!(list_senders(&p, "p1").await.unwrap(), vec![ok]);
    }

    #[tokio::test]
    async fn a_teams_sender_can_be_allowlisted_and_matches_the_inbound_address() {
        let p = pool().await;
        let s = SenderDto { address: "teams:0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0".into(), level: Level::Internal, skip_auth: false, label: String::new() };
        upsert_sender(&p, "p1", s).await.unwrap();
        let got = store::list_senders(&p, "p1").await.unwrap();
        assert_eq!(rules::normalize(&got[0].address), crate::teams_source::address_for("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"));
    }

    /// 從「未知寄件者」加入白名單時，沒給備註就用 Teams 顯示名稱，清單上才不會只剩一串編號。
    #[tokio::test]
    async fn adding_a_known_teams_stranger_takes_their_display_name_as_the_label() {
        let p = pool().await;
        crate::teams_store::note_unknown(&p, "default", "teams:aad-9", "王小明", "你好", 1).await.unwrap();
        upsert_sender(&p, "p1", SenderDto { address: "teams:AAD-9".into(), level: Level::External, skip_auth: false, label: String::new() }).await.unwrap();
        assert_eq!(list_senders(&p, "p1").await.unwrap()[0].label, "王小明");
    }
}
