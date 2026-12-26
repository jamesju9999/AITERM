//! 測試用的假宿主：記下每個管道送了什麼，可以指定失敗。
use super::*;
use crate::host::Secrets;
use crate::line_delivery::{OutMessage, Quota, ReplyError};
use crate::teams_api::{CardTarget, TeamsSendError};
use crate::teams_source::ConvRef;
use serde_json::Value;
use std::sync::atomic::{AtomicI64, Ordering};

pub const NOW: i64 = 1_800_000_000;
pub const UID: &str = "U0123456789abcdef0123456789abcdef";
pub const GID: &str = "C0123456789abcdef0123456789abcdef";

#[derive(Default)]
pub struct MemSecrets(parking_lot::Mutex<HashMap<String, String>>);
impl Secrets for MemSecrets {
    fn get(&self, id: &str) -> Option<String> {
        self.0.lock().get(id).cloned()
    }
    fn set(&self, id: &str, v: &str) -> Result<(), String> {
        self.0.lock().insert(id.into(), v.into());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.lock().remove(id);
        Ok(())
    }
}

#[derive(Default)]
pub struct Rec {
    pub cards: parking_lot::Mutex<Vec<(CardTarget, Value)>>,
    pub updates: parking_lot::Mutex<Vec<Value>>,
    pub texts: parking_lot::Mutex<Vec<String>>,
    pub members: parking_lot::Mutex<Vec<crate::teams_api::TeamMember>>,
    pub teams_fail: parking_lot::Mutex<Option<TeamsSendError>>,
    pub pushes: parking_lot::Mutex<Vec<(String, Vec<OutMessage>, String)>>,
    pub replies: parking_lot::Mutex<Vec<Vec<OutMessage>>>,
    pub push_fail: parking_lot::Mutex<Vec<String>>,
    pub reply_fail: parking_lot::Mutex<Option<ReplyError>>,
}

pub struct Fake {
    now: AtomicI64,
    pub on: std::sync::atomic::AtomicBool,
    pub secrets: Arc<MemSecrets>,
    pub rec: Arc<Rec>,
    pub mails: parking_lot::Mutex<Vec<(String, String, String)>>,
    pub mail_fail: parking_lot::Mutex<Option<String>>,
    pub telegram: parking_lot::Mutex<Option<String>>,
}

impl Fake {
    pub fn advance(&self, secs: i64) {
        self.now.fetch_add(secs, Ordering::SeqCst);
    }
}

struct FakeTeams(Arc<Rec>);
#[async_trait::async_trait]
impl TeamsApi for FakeTeams {
    async fn send_reply(&self, _: &ConvRef, _: &str) -> Result<(), TeamsSendError> {
        Ok(())
    }
    async fn test_credentials(&self) -> Result<(), TeamsSendError> {
        Ok(())
    }
    async fn team_members(&self, _: &str, _: &str) -> Result<Vec<crate::teams_api::TeamMember>, TeamsSendError> {
        match self.0.teams_fail.lock().clone() {
            Some(e) => Err(e),
            None => Ok(self.0.members.lock().clone()),
        }
    }
    async fn post_card(&self, t: &CardTarget, c: &Value) -> Result<CardRef, TeamsSendError> {
        if let Some(e) = self.0.teams_fail.lock().clone() {
            return Err(e);
        }
        self.0.cards.lock().push((t.clone(), c.clone()));
        Ok(CardRef { service_url: "https://smba.example/".into(), conversation_id: "a:1".into(), message_id: "m1".into() })
    }
    async fn post_text(&self, _: &CardRef, t: &str, _: &[(String, String)]) -> Result<(), TeamsSendError> {
        self.0.texts.lock().push(t.into());
        Ok(())
    }
    async fn update_card(&self, _: &CardRef, c: &Value) -> Result<(), TeamsSendError> {
        self.0.updates.lock().push(c.clone());
        Ok(())
    }
}

struct FakeLine(Arc<Rec>);
#[async_trait::async_trait]
impl LineApi for FakeLine {
    async fn reply_messages(&self, _: &str, m: &[OutMessage]) -> Result<(), ReplyError> {
        if let Some(e) = self.0.reply_fail.lock().clone() {
            return Err(e);
        }
        self.0.replies.lock().push(m.to_vec());
        Ok(())
    }
    async fn push_messages(&self, to: &str, m: &[OutMessage], key: &str) -> Result<(), String> {
        self.0.pushes.lock().push((to.into(), m.to_vec(), key.into()));
        let mut f = self.0.push_fail.lock();
        if f.is_empty() { Ok(()) } else { Err(f.remove(0)) }
    }
    async fn reply(&self, t: &str, texts: &[String]) -> Result<(), ReplyError> {
        self.reply_messages(t, &texts.iter().cloned().map(OutMessage::Text).collect::<Vec<_>>()).await
    }
    async fn reply_with_button(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), ReplyError> {
        Ok(())
    }
    async fn reply_texts_with_button(&self, _: &str, _: &[String], _: &str, _: &str) -> Result<(), ReplyError> {
        Ok(())
    }
    async fn push(&self, _: &str, _: &[String]) -> Result<(), String> {
        Ok(())
    }
    async fn member_count(&self, _: &str) -> Option<u32> {
        Some(5)
    }
    async fn quota(&self) -> Option<Quota> {
        None
    }
    async fn consumption(&self) -> Option<u64> {
        None
    }
}

#[async_trait::async_trait]
impl Gateway for Fake {
    async fn teams(&self, _: &str) -> Arc<dyn TeamsApi> {
        Arc::new(FakeTeams(self.rec.clone()))
    }
    async fn line(&self, _: &str) -> Option<Arc<dyn LineApi>> {
        Some(Arc::new(FakeLine(self.rec.clone())))
    }
    async fn telegram(&self) -> Option<(String, String)> {
        self.telegram.lock().clone().map(|b| (b, "TOKEN".into()))
    }
    async fn mail(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        if let Some(e) = self.mail_fail.lock().clone() {
            return Err(e);
        }
        self.mails.lock().push((to.into(), subject.into(), body.into()));
        Ok(())
    }
    async fn mail_ready(&self) -> bool {
        true
    }
    fn secrets(&self) -> Arc<dyn Secrets> {
        self.secrets.clone()
    }
    fn active(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }
    fn changed(&self) {}
}

pub async fn hub_with_fake() -> (Arc<Hub>, Arc<Fake>) {
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
    crate::store::init_schema(&pool).await.unwrap();
    hub_on(pool)
}

/// 接在既有資料庫上的 Hub（收訊點的測試用）。
pub fn hub_on(pool: SqlitePool) -> (Arc<Hub>, Arc<Fake>) {
    let g = Arc::new(Fake { now: AtomicI64::new(NOW), on: true.into(), secrets: Default::default(), rec: Default::default(), mails: Default::default(), mail_fail: Default::default(), telegram: Default::default() });
    let c = g.clone();
    let root = std::env::temp_dir().join(format!("aiterm-itg-{}", new_id()));
    (Hub::new(pool, g.clone(), root, Arc::new(move || c.now.load(Ordering::SeqCst))), g)
}

pub async fn hub() -> Arc<Hub> {
    hub_with_fake().await.0
}
