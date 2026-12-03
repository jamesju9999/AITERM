//! Teams 機器人的宿主共用層：入站 webhook（`POST /teams/messages`）→ 建立問題項目，以及寄出回覆。
//! 桌面與 server 只負責「依設定啟停監聽、從祕密庫取 client secret、通知畫面」；流程都在這裡。
//! 規格：docs/superpowers/specs/2026-12-02-teams-bot-and-server-sync-design.md（子專案 A）
use crate::queue::{self, Ingested};
use crate::rules::{self, Level};
use crate::teams_source::TeamsInbound;
use crate::telegram_source::{subject_of, Candidate};
use crate::{store, teams_store};
use sqlx::SqlitePool;
use std::path::Path;

pub const WEBHOOK_PATH: &str = "/teams/messages";

/// 決定 Teams 訊息屬於哪個專案再入列：`teams:<aad>` 在哪個（已啟用 Teams 的）專案白名單就進哪個。
/// 不在任何白名單：記到「未知寄件者」（只有有啟用專案時才記），不開題也不回覆（不洩漏 Bot 在聽）。
/// 同時在多個專案：不開題，記 `ambiguous_project`（與 LINE 相同）。私訊與頻道 @Bot 一律視為提問。
pub async fn route(pool: &SqlitePool, cands: &[Candidate], m: &TeamsInbound, attach_root: &Path, now: i64) -> Result<Ingested, sqlx::Error> {
    let text = m.text.trim();
    let enabled: Vec<&Candidate> = cands.iter().filter(|c| c.cfg.teams_enabled).collect();
    if enabled.is_empty() || text.is_empty() {
        return Ok(Ingested::Dropped("not_for_us"));
    }
    let key = m.address();
    let mut allowed: Vec<(&Candidate, Level)> = Vec::new();
    for c in &enabled {
        if let Some(s) = store::list_senders(pool, &c.id).await?.iter().find(|s| rules::normalize(&s.address) == key) {
            allowed.push((c, s.level));
        }
    }
    match allowed.as_slice() {
        [] => {
            let pid = if enabled.len() == 1 { enabled[0].id.as_str() } else { "" };
            store::bump_dropped(pool, pid, "not_allowed").await?;
            teams_store::note_unknown(pool, &key, &m.sender_name, text, now).await?;
            Ok(Ingested::Dropped("not_allowed"))
        }
        [(c, level)] => {
            // activity id 只在對話內唯一（頻道裡是毫秒時間戳），項目層的去重鍵要帶上對話。
            let mid = format!("teams:{}:{}", m.conv.conversation_id, m.activity_id);
            let r = queue::enqueue(pool, &c.cfg, &c.id, *level, "teams", &key, &subject_of(text), text, &mid, attach_root, Vec::new()).await?;
            if let Ingested::Queued(id) = &r {
                teams_store::put_conv(pool, id, &m.conv).await?;
                store::set_sender_name(pool, id, &m.sender_name, &key).await?;
            }
            Ok(r)
        }
        _ => {
            store::bump_dropped(pool, "", "ambiguous_project").await?;
            Ok(Ingested::Dropped("ambiguous_project"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::rules::Sender;
    use crate::teams_source::{ConvRef, TeamsKind};
    use sqlx::sqlite::SqlitePoolOptions;

    const AAD: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
    const NOW: i64 = 1_800_000_000;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        p
    }
    fn cand(id: &str, enabled: bool) -> Candidate {
        Candidate { id: id.into(), name: id.into(), cfg: Config { teams_enabled: enabled, ..Config::default() } }
    }
    async fn allow(p: &SqlitePool, project: &str, level: Level) {
        store::upsert_sender(p, project, &Sender { address: format!("teams:{}", AAD.to_uppercase()), level, skip_auth: false }).await.unwrap();
    }
    fn msg(activity: &str, kind: TeamsKind) -> TeamsInbound {
        let channel = kind == TeamsKind::Channel;
        TeamsInbound {
            activity_id: activity.into(),
            kind,
            sender_aad: AAD.into(),
            sender_name: "王小明".into(),
            text: "印表機卡紙\n第二行細節".into(),
            tenant: "tid-1".into(),
            conv: ConvRef {
                service_url: "https://smba.trafficmanager.net/amer/".into(),
                conversation_id: if channel { "19:c@thread.tacv2;messageid=1".into() } else { "a:1xyz".into() },
                channel_id: channel.then(|| "19:c@thread.tacv2".into()),
                reply_chain_id: channel.then(|| "1".into()),
                activity_id: activity.into(),
                tenant: "tid-1".into(),
            },
        }
    }
    async fn go(p: &SqlitePool, cands: &[Candidate], m: &TeamsInbound) -> Ingested {
        let tmp = tempfile::tempdir().unwrap();
        route(p, cands, m, tmp.path(), NOW).await.unwrap()
    }

    #[tokio::test]
    async fn an_allowlisted_internal_user_opens_an_item_that_dispatches_and_keeps_the_reply_address() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        let m = msg("a1", TeamsKind::Channel);
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &m).await else { panic!("應開題") };
        let it = store::get_item(&p, &id).await.unwrap().unwrap();
        assert_eq!((it.source.as_str(), it.sender.as_str(), it.sender_level.as_str()), ("teams", format!("teams:{AAD}").as_str(), "internal"));
        assert_eq!((it.subject.as_str(), it.body.as_str(), it.project_id.as_str()), ("印表機卡紙", "印表機卡紙\n第二行細節", "p1"));
        assert_eq!(it.sender_name.as_deref(), Some("王小明"));
        assert_eq!(it.status, store::QUEUED, "內部預設自動派送");
        assert_eq!(teams_store::get_conv(&p, &id).await.unwrap(), Some(m.conv.clone()), "回覆要用的位址整份存起來");
    }

    #[tokio::test]
    async fn an_allowlisted_external_user_opens_an_item_that_waits_for_approval() {
        let p = pool().await;
        allow(&p, "p1", Level::External).await;
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await else { panic!() };
        let it = store::get_item(&p, &id).await.unwrap().unwrap();
        assert_eq!((it.sender_level.as_str(), it.status.as_str()), ("external", store::PENDING));
    }

    #[tokio::test]
    async fn a_personal_chat_is_a_question_too() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        let m = msg("d1", TeamsKind::Personal);
        let Ingested::Queued(id) = go(&p, &[cand("p1", true)], &m).await else { panic!("私訊一律是提問") };
        assert_eq!(teams_store::get_conv(&p, &id).await.unwrap().unwrap().reply_chain_id, None);
    }

    #[tokio::test]
    async fn a_stranger_opens_nothing_but_is_listed_as_unknown_and_counted() {
        let p = pool().await;
        assert_eq!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("not_allowed"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty());
        let u = teams_store::list_unknown(&p).await.unwrap();
        assert_eq!(u.len(), 1);
        assert_eq!((u[0].address.as_str(), u[0].name.as_str(), u[0].last_at), (format!("teams:{AAD}").as_str(), "王小明", NOW));
        assert_eq!(store::dropped_counts(&p, "p1").await.unwrap(), vec![("not_allowed".to_string(), 1)]);
    }

    #[tokio::test]
    async fn projects_without_teams_are_ignored_and_strangers_are_not_recorded_then() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert_eq!(go(&p, &[cand("p1", false)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("not_for_us"));
        assert_eq!(go(&p, &[], &msg("a2", TeamsKind::Channel)).await, Ingested::Dropped("not_for_us"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty());
        assert!(teams_store::list_unknown(&p).await.unwrap().is_empty(), "沒有專案接 Teams 時不記未知寄件者");
    }

    #[tokio::test]
    async fn a_user_goes_only_to_the_teams_project_whose_allowlist_has_them() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::Internal).await;
        // p2 沒啟用 Teams：只剩 p1 是候選
        let Ingested::Queued(id) = go(&p, &[cand("p1", true), cand("p2", false), cand("p3", true)], &msg("a1", TeamsKind::Channel)).await else { panic!() };
        assert_eq!(store::get_item(&p, &id).await.unwrap().unwrap().project_id, "p1");
    }

    #[tokio::test]
    async fn being_on_two_teams_projects_allowlists_is_ambiguous_and_opens_nothing() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        allow(&p, "p2", Level::External).await;
        assert_eq!(go(&p, &[cand("p1", true), cand("p2", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Dropped("ambiguous_project"));
        assert!(store::list_items(&p, "p1", None).await.unwrap().is_empty() && store::list_items(&p, "p2", None).await.unwrap().is_empty());
        assert_eq!(store::dropped_counts(&p, "").await.unwrap(), vec![("ambiguous_project".to_string(), 1)]);
        assert!(teams_store::list_unknown(&p).await.unwrap().is_empty(), "在白名單裡就不是未知");
    }

    #[tokio::test]
    async fn the_same_activity_routed_twice_opens_one_item() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Queued(_)));
        assert_eq!(go(&p, &[cand("p1", true)], &msg("a1", TeamsKind::Channel)).await, Ingested::Duplicate);
        assert_eq!(store::list_items(&p, "p1", None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_same_activity_id_in_another_conversation_is_a_different_message() {
        let p = pool().await;
        allow(&p, "p1", Level::Internal).await;
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("1700000000000", TeamsKind::Channel)).await, Ingested::Queued(_)));
        assert!(matches!(go(&p, &[cand("p1", true)], &msg("1700000000000", TeamsKind::Personal)).await, Ingested::Queued(_)), "activity id 只在對話內唯一");
    }
}
