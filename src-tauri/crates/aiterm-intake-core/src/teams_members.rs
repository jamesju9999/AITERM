//! 「從 Teams 團隊加入」白名單：列出專案所用 Bot 見過的團隊與成員。即時向 Teams 讀，不另存。
use crate::approvals::Apis;
use crate::teams_api::{TeamsSendError, MAX_TEAM_MEMBERS};
use crate::telegram_source::Candidate;
use crate::{rules, store, teams_bots};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const MAX_TEAMS: i64 = 20;
const WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// 白名單用的位址：`teams:<aad>`。
    pub address: String,
    pub name: String,
    pub guest: bool,
    /// 已在這個專案的白名單。
    pub added: bool,
    /// 已在接同一個 Bot 的另一個專案白名單（專案名稱）；再加進來訊息會因無法判斷歸屬而被擋下。
    pub other_project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub id: String,
    pub name: String,
    /// 依姓名排序。
    pub members: Vec<Member>,
    /// 超過上限，只列出一部分。
    pub truncated: bool,
    /// 這個團隊讀不到的原因。
    pub error: Option<String>,
}

async fn addresses(pool: &SqlitePool, project_id: &str) -> Result<HashSet<String>, sqlx::Error> {
    Ok(store::list_senders(pool, project_id).await?.iter().map(|s| rules::normalize(&s.address)).collect())
}

/// 沒有人在任何團隊用過這個 Bot 時回空清單。
pub async fn view(pool: &SqlitePool, project_id: &str, projects: &[Candidate], apis: &dyn Apis) -> Result<Vec<Team>, sqlx::Error> {
    let cfg = crate::config::load(pool, project_id).await;
    let bot = teams_bots::bot_of(&cfg);
    let teams: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT team_id, MAX(team_name), MAX(service_url) FROM teams_seen_channels WHERE bot = ? AND team_id <> '' GROUP BY team_id ORDER BY MAX(last_at) DESC LIMIT ?",
    )
    .bind(bot).bind(MAX_TEAMS).fetch_all(pool).await?;
    if teams.is_empty() {
        return Ok(Vec::new());
    }

    let mine = addresses(pool, project_id).await?;
    let mut elsewhere: HashMap<String, String> = HashMap::new();
    // 與收訊時的判斷一致：只有接同一個 Bot、有啟用 Teams 的專案才會互相衝突。
    for p in projects.iter().filter(|p| p.id != project_id && p.cfg.teams_enabled && teams_bots::bot_of(&p.cfg) == bot) {
        for a in addresses(pool, &p.id).await? {
            elsewhere.entry(a).or_insert_with(|| p.name.clone());
        }
    }

    let api = apis.teams(bot).await;
    let read = teams.into_iter().map(|(id, name, service_url)| {
        let (api, mine, elsewhere) = (api.clone(), &mine, &elsewhere);
        async move {
            let got = match &api {
                Some(api) => tokio::time::timeout(WAIT, api.team_members(&service_url, &id)).await.unwrap_or_else(|_| Err(TeamsSendError::Network("逾時".into()))),
                None => Err(TeamsSendError::NotConfigured),
            };
            let (list, error) = match got {
                Ok(l) => (l, None),
                Err(e) => (Vec::new(), Some(e.to_string())),
            };
            let truncated = list.len() >= MAX_TEAM_MEMBERS;
            let mut members: Vec<Member> = list
                .into_iter()
                .map(|m| {
                    let address = rules::normalize(&format!("teams:{}", m.aad));
                    Member { added: mine.contains(&address), other_project: elsewhere.get(&address).cloned(), name: m.name, guest: m.guest, address }
                })
                .collect();
            members.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.address.cmp(&b.address)));
            members.dedup_by(|a, b| a.address == b.address);
            Team { id, name, members, truncated, error }
        }
    });
    Ok(futures_util::future::join_all(read).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::rules::{Level, Sender};
    use crate::teams_api::{TeamMember, TeamsApi};
    use std::sync::Arc;

    struct Fake;
    #[async_trait::async_trait]
    impl TeamsApi for Fake {
        async fn send_reply(&self, _: &crate::teams_source::ConvRef, _: &str) -> Result<(), TeamsSendError> {
            Ok(())
        }
        async fn test_credentials(&self) -> Result<(), TeamsSendError> {
            Ok(())
        }
        async fn team_members(&self, url: &str, team: &str) -> Result<Vec<TeamMember>, TeamsSendError> {
            assert_eq!(url, "https://smba/");
            let m = |a: &str, n: &str, guest| TeamMember { user_id: format!("29:{a}"), aad: a.into(), name: n.into(), email: String::new(), guest };
            match team {
                "ok" => Ok(vec![m("new", "C 新人", false), m("mine", "A 已加入", false), m("theirs", "B 別專案", true)]),
                _ => Err(TeamsSendError::Http { status: 403, detail: "not in team".into() }),
            }
        }
    }
    struct FakeApis(bool);
    #[async_trait::async_trait]
    impl Apis for FakeApis {
        async fn teams(&self, bot: &str) -> Option<Arc<dyn TeamsApi>> {
            assert_eq!(bot, "default");
            self.0.then(|| Arc::new(Fake) as Arc<dyn TeamsApi>)
        }
        async fn project_name(&self, _: &str) -> String {
            String::new()
        }
    }

    async fn seen(pool: &SqlitePool, bot: &str, team: &str, at: i64) {
        let v = serde_json::json!({"type":"message","serviceUrl":"https://smba/","channelData":{"team":{"id":team,"name":format!("團隊 {team}")},"channel":{"id":format!("ch-{team}")}}});
        crate::teams_directory::record(pool, bot, &v, at).await.unwrap();
    }
    async fn allow(pool: &SqlitePool, pid: &str, address: &str) {
        store::upsert_sender(pool, pid, &Sender { address: address.into(), level: Level::External, skip_auth: false }).await.unwrap();
    }
    fn project(id: &str, teams_enabled: bool, bot: &str) -> Candidate {
        Candidate { id: id.into(), name: format!("專案 {id}"), cfg: Config { teams_enabled, teams_bot: bot.into(), ..Config::default() } }
    }

    #[tokio::test]
    async fn members_say_whether_they_can_be_added_and_one_bad_team_does_not_hide_the_others() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        let projects = [project("p1", true, ""), project("p2", true, "default"), project("off", false, ""), project("botx", true, "x")];
        assert!(view(&pool, "p1", &projects, &FakeApis(true)).await.unwrap().is_empty(), "還沒見過任何團隊");

        seen(&pool, "default", "ok", 10).await;
        seen(&pool, "default", "gone", 20).await;
        seen(&pool, "x", "other-bot", 30).await;
        allow(&pool, "p1", "teams:MINE").await;
        allow(&pool, "p2", "teams:theirs").await;
        // 沒啟用 Teams、或接別的 Bot 的專案不會互相衝突。
        allow(&pool, "off", "teams:new").await;
        allow(&pool, "botx", "teams:new").await;

        let v = view(&pool, "p1", &projects, &FakeApis(true)).await.unwrap();
        assert_eq!(v.iter().map(|t| (t.id.as_str(), t.name.as_str(), t.error.is_some())).collect::<Vec<_>>(), [("gone", "團隊 gone", true), ("ok", "團隊 ok", false)]);
        let got: Vec<_> = v[1].members.iter().map(|m| (m.address.as_str(), m.added, m.other_project.as_deref(), m.guest)).collect();
        assert_eq!(got, [("teams:mine", true, None, false), ("teams:theirs", false, Some("專案 p2"), true), ("teams:new", false, None, false)]);

        let v = view(&pool, "p1", &projects, &FakeApis(false)).await.unwrap();
        assert!(v.iter().all(|t| t.error.is_some()), "Bot 沒設憑證");
    }
}
