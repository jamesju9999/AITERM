//! 見過的 Teams 頻道與人：核准卡片要知道送到哪個頻道、私訊誰。
//! 只記 Teams 送來、已通過驗證的 activity 裡的資料，不呼叫 Graph。
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct SeenChannel {
    pub bot: String,
    pub channel_id: String,
    pub team_id: String,
    pub team_name: String,
    pub channel_name: String,
    pub service_url: String,
    pub tenant: String,
    pub last_at: i64,
    /// Bot 最近在這個頻道收到的一句話（Teams 多半不送頻道名稱，靠這句讓人認出是哪個頻道）。
    #[serde(default)]
    pub last_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Person {
    pub bot: String,
    /// Entra object id（小寫）；位址是 `teams:<aad>`。
    pub aad: String,
    /// `from.id`（`29:…`），主動開一對一對話要用。
    pub user_id: String,
    pub name: String,
    pub service_url: String,
    pub tenant: String,
    /// 跟 Bot 的一對一對話 id；只有私訊過才有。
    pub personal_conv: Option<String>,
    pub last_at: i64,
    /// 公司信箱（讀團隊成員時才有）；舊版 server 不會帶。
    #[serde(default)]
    pub email: String,
}

impl Person {
    pub fn address(&self) -> String {
        format!("teams:{}", self.aad)
    }
    /// 收得到私訊卡片：私訊過，或至少知道 user id（可以主動開對話）。
    pub fn reachable(&self) -> bool {
        self.personal_conv.is_some() || !self.user_id.is_empty()
    }
}

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS teams_seen_channels (bot TEXT NOT NULL, channel_id TEXT NOT NULL, team_id TEXT NOT NULL DEFAULT '', team_name TEXT NOT NULL DEFAULT '', channel_name TEXT NOT NULL DEFAULT '', service_url TEXT NOT NULL, tenant TEXT NOT NULL DEFAULT '', last_at INTEGER NOT NULL, last_text TEXT NOT NULL DEFAULT '', PRIMARY KEY (bot, channel_id))",
        "CREATE TABLE IF NOT EXISTS teams_people (bot TEXT NOT NULL, aad TEXT NOT NULL, user_id TEXT NOT NULL DEFAULT '', name TEXT NOT NULL DEFAULT '', service_url TEXT NOT NULL, tenant TEXT NOT NULL DEFAULT '', personal_conv TEXT, last_at INTEGER NOT NULL, PRIMARY KEY (bot, aad))",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    let has_email: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pragma_table_info('teams_people') WHERE name = 'email')").fetch_one(pool).await?;
    if !has_email {
        sqlx::query("ALTER TABLE teams_people ADD COLUMN email TEXT NOT NULL DEFAULT ''").execute(pool).await?;
    }
    Ok(())
}

fn text(v: &Value, p: &str) -> String {
    v.pointer(p).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string()
}

/// 記下這個 activity 的頻道與送出的人。名稱只在 Teams 有送時才覆蓋（有些 activity 不帶名稱）。
pub async fn record(pool: &SqlitePool, bot: &str, v: &Value, now: i64) -> Result<(), sqlx::Error> {
    let service_url = text(v, "/serviceUrl");
    if service_url.is_empty() {
        return Ok(());
    }
    let tenant = { let t = text(v, "/channelData/tenant/id"); if t.is_empty() { text(v, "/conversation/tenantId") } else { t } };
    let channel_id = text(v, "/channelData/channel/id");
    if !channel_id.is_empty() {
        sqlx::query(
            "INSERT INTO teams_seen_channels (bot, channel_id, team_id, team_name, channel_name, service_url, tenant, last_at, last_text) VALUES (?,?,?,?,?,?,?,?,?)
             ON CONFLICT(bot, channel_id) DO UPDATE SET team_id = CASE WHEN excluded.team_id = '' THEN team_id ELSE excluded.team_id END,
               team_name = CASE WHEN excluded.team_name = '' THEN team_name ELSE excluded.team_name END,
               channel_name = CASE WHEN excluded.channel_name = '' THEN channel_name ELSE excluded.channel_name END,
               service_url = excluded.service_url, tenant = excluded.tenant, last_at = excluded.last_at,
               last_text = CASE WHEN excluded.last_text = '' THEN last_text ELSE excluded.last_text END",
        )
        .bind(bot).bind(&channel_id).bind(text(v, "/channelData/team/id")).bind(text(v, "/channelData/team/name")).bind(text(v, "/channelData/channel/name"))
        .bind(&service_url).bind(&tenant).bind(now).bind(snippet(v))
        .execute(pool).await?;
    }
    let aad = text(v, "/from/aadObjectId").to_lowercase();
    if aad.is_empty() {
        return Ok(());
    }
    let personal = channel_id.is_empty() && text(v, "/conversation/conversationType") == "personal";
    let conv = if personal { Some(text(v, "/conversation/id")).filter(|c| !c.is_empty()) } else { None };
    sqlx::query(
        "INSERT INTO teams_people (bot, aad, user_id, name, service_url, tenant, personal_conv, last_at) VALUES (?,?,?,?,?,?,?,?)
         ON CONFLICT(bot, aad) DO UPDATE SET user_id = CASE WHEN excluded.user_id = '' THEN user_id ELSE excluded.user_id END,
           name = CASE WHEN excluded.name = '' THEN name ELSE excluded.name END,
           personal_conv = COALESCE(excluded.personal_conv, personal_conv),
           service_url = excluded.service_url, tenant = excluded.tenant, last_at = excluded.last_at",
    )
    .bind(bot).bind(&aad).bind(text(v, "/from/id")).bind(text(v, "/from/name")).bind(&service_url).bind(&tenant).bind(conv).bind(now)
    .execute(pool).await?;
    Ok(())
}

/// 訊息的前幾個字（去掉 HTML 與 @提及標籤），按鈕等沒有文字的 activity 是空字串。
fn snippet(v: &Value) -> String {
    if v.get("type").and_then(Value::as_str) != Some("message") {
        return String::new();
    }
    let raw = v.get("text").and_then(Value::as_str).unwrap_or_default();
    let mut out = String::new();
    let mut in_tag = false;
    let mut in_at = false;
    let lower = raw.to_lowercase();
    let mut i = 0;
    for (pos, c) in raw.char_indices() {
        if pos < i {
            continue;
        }
        if lower[pos..].starts_with("<at>") {
            in_at = true;
        }
        if lower[pos..].starts_with("</at>") {
            in_at = false;
            i = pos + 5;
            continue;
        }
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag && !in_at => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect()
}

/// 向 Teams 讀 Bot 見過的各團隊的頻道清單與成員：補上（或更新改過的）頻道名稱，並把成員加進人員清單。
/// Teams 的一般訊息只帶團隊名稱、不帶頻道名稱；成員不必先跟 Bot 互動就能選為核准人。
/// 讀不到（Bot 已不在團隊、權限不足、網路問題）就沿用原本的，並回傳哪些團隊的成員讀不到、為什麼。
pub async fn refresh(pool: &SqlitePool, bot: &str, api: &dyn crate::teams_api::TeamsApi) -> Result<Vec<String>, sqlx::Error> {
    let mut problems = Vec::new();
    let teams: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT team_id, MAX(service_url), MAX(tenant), MAX(team_name) FROM teams_seen_channels WHERE bot = ? AND team_id <> '' GROUP BY team_id ORDER BY MAX(last_at) DESC LIMIT 20",
    )
    .bind(bot)
    .fetch_all(pool)
    .await?;
    let wait = std::time::Duration::from_secs(5);
    for (team_id, service_url, tenant, team_name) in teams {
        match tokio::time::timeout(wait, api.team_channels(&service_url, &team_id)).await {
            Ok(Ok(list)) => {
                // 一個團隊的更新包成一次交易：只提交一次，也不會讓別人讀到改一半的清單。
                let mut tx = pool.begin().await?;
                for (channel_id, name) in list.into_iter().filter(|(_, n)| !n.is_empty()) {
                    sqlx::query("UPDATE teams_seen_channels SET channel_name = ? WHERE bot = ? AND channel_id = ?").bind(name).bind(bot).bind(channel_id).execute(&mut *tx).await?;
                }
                tx.commit().await?;
            }
            Ok(Err(e)) => log::info!("讀不到 Teams 團隊的頻道清單：{e}"),
            Err(_) => log::info!("讀 Teams 團隊的頻道清單逾時"),
        }
        match tokio::time::timeout(wait * 2, api.team_members(&service_url, &team_id)).await {
            Ok(Ok(members)) => {
                let mut tx = pool.begin().await?;
                for m in members {
                    // 新成員 last_at = 0：排在互動過的人後面；已知的人只補空白欄位，不動私訊對話與時間。
                    sqlx::query(
                        "INSERT INTO teams_people (bot, aad, user_id, name, service_url, tenant, personal_conv, last_at, email) VALUES (?,?,?,?,?,?,NULL,0,?)
                         ON CONFLICT(bot, aad) DO UPDATE SET user_id = CASE WHEN user_id = '' THEN excluded.user_id ELSE user_id END,
                           name = CASE WHEN name = '' THEN excluded.name ELSE name END,
                           email = CASE WHEN excluded.email = '' THEN email ELSE excluded.email END",
                    )
                    .bind(bot).bind(&m.aad).bind(&m.user_id).bind(&m.name).bind(&service_url).bind(&tenant).bind(&m.email)
                    .execute(&mut *tx).await?;
                }
                tx.commit().await?;
            }
            Ok(Err(e)) => {
                log::info!("讀不到 Teams 團隊的成員：{e}");
                problems.push(format!("{team_name}：{e}"));
            }
            Err(_) => {
                log::info!("讀 Teams 團隊的成員逾時");
                problems.push(format!("{team_name}：逾時"));
            }
        }
    }
    Ok(problems)
}

pub async fn channels(pool: &SqlitePool, bot: &str) -> Result<Vec<SeenChannel>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM teams_seen_channels WHERE bot = ? ORDER BY last_at DESC LIMIT 200").bind(bot).fetch_all(pool).await
}

pub async fn channel(pool: &SqlitePool, bot: &str, channel_id: &str) -> Result<Option<SeenChannel>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM teams_seen_channels WHERE bot = ? AND channel_id = ?").bind(bot).bind(channel_id).fetch_optional(pool).await
}

pub async fn people(pool: &SqlitePool, bot: &str) -> Result<Vec<Person>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM teams_people WHERE bot = ? ORDER BY last_at DESC LIMIT ?").bind(bot).bind(crate::teams_api::MAX_TEAM_MEMBERS as i64).fetch_all(pool).await
}

/// 以位址（`teams:<aad>`）找人。
pub async fn person(pool: &SqlitePool, bot: &str, address: &str) -> Result<Option<Person>, sqlx::Error> {
    let a = address.trim().to_lowercase();
    let aad = a.strip_prefix("teams:").unwrap_or(&a);
    sqlx::query_as("SELECT * FROM teams_people WHERE bot = ? AND aad = ?").bind(bot).bind(aad).fetch_optional(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn pool() -> SqlitePool {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        init(&p).await.unwrap();
        p
    }

    fn channel_msg(from: &str, name: &str) -> Value {
        json!({"type":"message","text":"<p><at>aiterm-test-bot</at> VPN 連不上</p>","serviceUrl":"https://smba/apac/","from":{"id":"29:u-1","aadObjectId":from,"name":name},
            "conversation":{"id":"19:c@thread.tacv2;messageid=1","conversationType":"channel"},
            "channelData":{"tenant":{"id":"t1"},"team":{"id":"19:team","name":"資訊部"},"channel":{"id":"19:c@thread.tacv2","name":"審核"}}})
    }

    #[tokio::test]
    async fn a_channel_message_records_the_channel_and_the_sender_without_a_personal_chat() {
        let p = pool().await;
        record(&p, "default", &channel_msg("AAD-1", "張經理"), 10).await.unwrap();
        let ch = channels(&p, "default").await.unwrap();
        assert_eq!((ch[0].channel_id.as_str(), ch[0].team_name.as_str(), ch[0].channel_name.as_str(), ch[0].service_url.as_str(), ch[0].tenant.as_str()), ("19:c@thread.tacv2", "資訊部", "審核", "https://smba/apac/", "t1"));
        assert_eq!(ch[0].last_text, "VPN 連不上", "去掉 @提及與 HTML");
        let who = person(&p, "default", "teams:aad-1").await.unwrap().unwrap();
        assert_eq!((who.name.as_str(), who.user_id.as_str(), who.personal_conv.as_deref(), who.reachable()), ("張經理", "29:u-1", None, true));
        assert!(channels(&p, "b2").await.unwrap().is_empty(), "依 Bot 分開");
    }

    #[tokio::test]
    async fn a_personal_message_records_the_chat_and_later_activities_keep_it_and_known_names() {
        let p = pool().await;
        let dm = json!({"type":"message","serviceUrl":"https://smba/apac/","from":{"id":"29:u-1","aadObjectId":"aad-1","name":"張經理"},
            "conversation":{"id":"a:1xyz","conversationType":"personal","tenantId":"t1"}});
        record(&p, "default", &dm, 10).await.unwrap();
        // 之後在頻道出現（沒有名字的 activity，例如按鈕）：私訊對話與名字都要留著。
        let mut later = channel_msg("aad-1", "");
        later["from"]["name"] = json!(null);
        record(&p, "default", &later, 20).await.unwrap();
        let who = person(&p, "default", "TEAMS:AAD-1").await.unwrap().unwrap();
        assert_eq!((who.name.as_str(), who.personal_conv.as_deref(), who.last_at), ("張經理", Some("a:1xyz"), 20));
        assert_eq!(people(&p, "default").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn activities_without_a_service_url_or_sender_record_nothing_about_them() {
        let p = pool().await;
        record(&p, "default", &json!({"type":"message"}), 1).await.unwrap();
        let mut no_from = channel_msg("", "");
        no_from["from"] = json!({});
        record(&p, "default", &no_from, 1).await.unwrap();
        assert_eq!(channels(&p, "default").await.unwrap().len(), 1, "頻道還是記");
        assert!(people(&p, "default").await.unwrap().is_empty());
    }

    struct Lister;
    #[async_trait::async_trait]
    impl crate::teams_api::TeamsApi for Lister {
        async fn send_reply(&self, _c: &crate::teams_source::ConvRef, _t: &str) -> Result<(), crate::teams_api::TeamsSendError> {
            Ok(())
        }
        async fn test_credentials(&self) -> Result<(), crate::teams_api::TeamsSendError> {
            Ok(())
        }
        async fn team_channels(&self, service_url: &str, team_id: &str) -> Result<Vec<(String, String)>, crate::teams_api::TeamsSendError> {
            match (service_url, team_id) {
                ("https://smba/apac/", "19:team") => Ok(vec![("19:team".into(), "".into()), ("19:c@thread.tacv2".into(), "審核頻道".into())]),
                _ => Err(crate::teams_api::TeamsSendError::Http { status: 403, detail: "not in team".into() }),
            }
        }
        async fn team_members(&self, service_url: &str, team_id: &str) -> Result<Vec<crate::teams_api::TeamMember>, crate::teams_api::TeamsSendError> {
            let m = |u: &str, a: &str, n: &str| crate::teams_api::TeamMember { user_id: u.into(), aad: a.into(), name: n.into(), email: format!("{a}@x.example"), guest: false };
            match (service_url, team_id) {
                ("https://smba/apac/", "19:team") => Ok(vec![m("29:u-new", "aad-new", "王小明"), m("29:u-other", "aad-1", "改過的名字")]),
                _ => Err(crate::teams_api::TeamsSendError::Http { status: 403, detail: "not in team".into() }),
            }
        }
    }

    #[tokio::test]
    async fn refreshing_fills_in_channel_names_teams_leaves_out_of_messages() {
        let p = pool().await;
        // 真實的頻道訊息：有團隊名稱、沒有頻道名稱。
        let mut m = channel_msg("aad-1", "張經理");
        m["channelData"]["channel"] = json!({"id":"19:c@thread.tacv2"});
        record(&p, "default", &m, 10).await.unwrap();
        let mut general = m.clone();
        general["channelData"]["channel"] = json!({"id":"19:team"});
        record(&p, "default", &general, 11).await.unwrap();
        let mut other = m.clone();
        other["channelData"]["team"] = json!({"id":"19:gone","name":"已移除"});
        other["channelData"]["channel"] = json!({"id":"19:x@thread.tacv2"});
        record(&p, "default", &other, 12).await.unwrap();
        assert_eq!(channel(&p, "default", "19:c@thread.tacv2").await.unwrap().unwrap().channel_name, "");

        let problems = refresh(&p, "default", &Lister).await.unwrap();
        assert!(problems.len() == 1 && problems[0].starts_with("已移除：") && problems[0].contains("403"), "說得出哪個團隊讀不到：{problems:?}");
        assert_eq!(channel(&p, "default", "19:c@thread.tacv2").await.unwrap().unwrap().channel_name, "審核頻道");
        assert_eq!(channel(&p, "default", "19:team").await.unwrap().unwrap().channel_name, "", "預設頻道 Teams 不給名稱，留空由畫面顯示「一般」");
        assert_eq!(channel(&p, "default", "19:x@thread.tacv2").await.unwrap().unwrap().channel_name, "", "讀不到的團隊照舊、不擋其他團隊");
        // 之後的訊息不帶名稱也不會把補上的名稱洗掉。
        record(&p, "default", &m, 20).await.unwrap();
        assert_eq!(channel(&p, "default", "19:c@thread.tacv2").await.unwrap().unwrap().channel_name, "審核頻道");
    }

    #[tokio::test]
    async fn a_database_from_before_the_email_column_is_upgraded_without_losing_people() {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        for q in ["CREATE TABLE teams_people (bot TEXT NOT NULL, aad TEXT NOT NULL, user_id TEXT NOT NULL DEFAULT '', name TEXT NOT NULL DEFAULT '', service_url TEXT NOT NULL, tenant TEXT NOT NULL DEFAULT '', personal_conv TEXT, last_at INTEGER NOT NULL, PRIMARY KEY (bot, aad))",
            "INSERT INTO teams_people VALUES ('default','aad-1','29:u','張經理','https://smba/','t','a:1',5)"] {
            sqlx::query(q).execute(&p).await.unwrap();
        }
        init(&p).await.unwrap();
        init(&p).await.unwrap();
        let who = people(&p, "default").await.unwrap();
        assert_eq!((who.len(), who[0].name.as_str(), who[0].email.as_str()), (1, "張經理", ""));
    }

    #[tokio::test]
    async fn refreshing_adds_team_members_who_never_talked_to_the_bot() {
        let p = pool().await;
        let dm = json!({"type":"message","serviceUrl":"https://smba/apac/","from":{"id":"29:u-1","aadObjectId":"aad-1","name":"張經理"},
            "conversation":{"id":"a:1xyz","conversationType":"personal","tenantId":"t1"}});
        record(&p, "default", &dm, 10).await.unwrap();
        let mut m = channel_msg("aad-1", "張經理");
        m["channelData"]["channel"] = json!({"id":"19:c@thread.tacv2"});
        record(&p, "default", &m, 10).await.unwrap();

        assert!(refresh(&p, "default", &Lister).await.unwrap().is_empty());
        let all = people(&p, "default").await.unwrap();
        assert_eq!(all.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["張經理", "王小明"], "互動過的人排前面");
        let new = person(&p, "default", "teams:aad-new").await.unwrap().unwrap();
        assert_eq!((new.user_id.as_str(), new.service_url.as_str(), new.tenant.as_str(), new.personal_conv.as_deref(), new.last_at, new.reachable()), ("29:u-new", "https://smba/apac/", "t1", None, 0, true));
        let known = person(&p, "default", "teams:aad-1").await.unwrap().unwrap();
        assert_eq!((new.email.as_str(), known.email.as_str()), ("aad-new@x.example", "aad-1@x.example"), "信箱用來分辨同名的人");
        assert_eq!((known.name.as_str(), known.user_id.as_str(), known.personal_conv.as_deref(), known.last_at), ("張經理", "29:u-1", Some("a:1xyz"), 10), "已知的人不被成員清單覆蓋");
        // 再整理一次不會重複。
        refresh(&p, "default", &Lister).await.unwrap();
        assert_eq!(people(&p, "default").await.unwrap().len(), 2);
    }
}
