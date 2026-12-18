//! Teams 核准卡片的 server 接線：卡片按鈕的效果與管理畫面上按同一個按鈕相同（稽核、推播變動、派送）。
use crate::state::AppState;
use aiterm_intake_core::approvals::{self, AgentQuestion, Approver};
use aiterm_intake_core::board_questions as bq;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::{store, teams_api, teams_bots, teams_server};
use std::sync::Arc;

pub struct Host(pub Arc<AppState>);

impl Host {
    async fn done(&self, by: &Approver, action: &str, id: &str) {
        crate::audit::record(&self.0.pools.server, &by.label(), action, id).await;
        self.0.events.changed();
    }
}

fn not_now(r: Result<bool, sqlx::Error>, what: &str) -> Result<(), String> {
    match r {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("這一題已經不是{what}")),
        Err(e) => Err(e.to_string()),
    }
}

#[async_trait::async_trait]
impl approvals::ApprovalHost for Host {
    async fn approve(&self, id: &str, by: &Approver) -> Result<(), String> {
        not_now(store::approve(&self.0.pools.intake, id).await, "待核准")?;
        self.done(by, "item.approve", id).await;
        Ok(())
    }
    async fn reject(&self, id: &str, by: &Approver, reason: &str) -> Result<(), String> {
        not_now(store::reject_with_note(&self.0.pools.intake, id, &format!("已由 {} 在 Teams 退回：{reason}", by.label())).await, "待核准")?;
        self.done(by, "item.reject", id).await;
        Ok(())
    }
    async fn send_reply(&self, id: &str, by: &Approver) -> Result<(), String> {
        match crate::reply::send_with(&self.0, id, false).await {
            Ok(()) => {
                self.done(by, "item.reply", id).await;
                Ok(())
            }
            Err(msg) => {
                store::set_error(&self.0.pools.intake, id, &format!("寄出失敗：{msg}")).await.ok();
                self.0.events.changed();
                Err(msg)
            }
        }
    }
    async fn revise(&self, id: &str, by: &Approver, instruction: &str) -> Result<(), String> {
        not_now(store::request_revision(&self.0.pools.intake, id, instruction).await, "草稿")?;
        self.done(by, "item.revise", id).await;
        Ok(())
    }
    async fn answer_question(&self, key: &str, by: &Approver, text: &str) -> Result<(), String> {
        let id: i64 = key.parse().map_err(|_| "問題編號不對".to_string())?;
        let q = bq::get(&self.0.pools.intake, id).await.map_err(|e| e.to_string())?.ok_or("找不到這個問題")?;
        if !bq::answer(&self.0.pools.intake, id, text, &by.label(), "teams").await.map_err(|e| e.to_string())? {
            return Err("這個問題已經有人回答了，或已被取消".into());
        }
        self.done(by, "board.question.answer", &q.label()).await;
        if let Ok(Some(row)) = bq::get(&self.0.pools.intake, id).await {
            crate::asknotify::closed_one(&self.0, &row).await;
        }
        Ok(())
    }
    async fn reject_reply(&self, id: &str, by: &Approver, reason: &str) -> Result<(), String> {
        not_now(store::reject_reply(&self.0.pools.intake, id, &format!("已由 {} 在 Teams 退回回覆（不寄出）：{reason}", by.label())).await, "草稿")?;
        self.done(by, "item.reject_reply", id).await;
        Ok(())
    }
}

pub struct Apis(pub Arc<AppState>);

#[async_trait::async_trait]
impl approvals::Apis for Apis {
    async fn teams(&self, bot: &str) -> Option<Arc<dyn teams_api::TeamsApi>> {
        let b = teams_bots::get(&self.0.pools.intake, bot).await.filter(|b| b.enabled)?;
        let secret = teams_bots::secret_of(self.0.secrets.as_ref(), &b.id)?;
        let login = self.0.teams_login_base.lock().clone();
        Some(teams_server::api_for_bot(&b, Some(&secret), &login))
    }
    async fn project_name(&self, project_id: &str) -> String {
        crate::routes_data::project_list(&self.0).await.into_iter().find(|p| p.id == project_id).map(|p| p.name).unwrap_or_else(|| project_id.to_string())
    }
    async fn open_questions(&self) -> Vec<AgentQuestion> {
        let mut out = Vec::new();
        for q in bq::all_open(&self.0.pools.intake).await.unwrap_or_default() {
            out.push(self.view(q).await);
        }
        out
    }
    async fn question(&self, key: &str) -> Option<AgentQuestion> {
        let q = bq::get(&self.0.pools.intake, key.parse().ok()?).await.ok()??;
        Some(self.view(q).await)
    }
}

impl Apis {
    async fn view(&self, q: bq::BoardQuestion) -> AgentQuestion {
        let pool = &self.0.pools.intake;
        let card_title = aiterm_intake_core::board_store::get_card(pool, &q.card_id).await.ok().flatten().map(|c| c.title).unwrap_or_default();
        let agent = match q.agent_id.as_deref() {
            Some(a) => aiterm_intake_core::board_store::get_agent(pool, a).await.ok().flatten().map(|a| a.name),
            None => None,
        };
        AgentQuestion {
            key: q.id.to_string(), project_id: q.project_id.clone(), label: q.label(), card_title, agent, options: q.option_list(), question: q.question, recommended: q.recommended, context: q.context,
            open: q.status == bq::OPEN, answer: q.answer, answered_by: q.answered_by, created_at: q.created_at,
        }
    }
}

pub fn wiring(st: &Arc<AppState>) -> teams_server::ApprovalWiring {
    teams_server::ApprovalWiring { host: Arc::new(Host(st.clone())), apis: Arc::new(Apis(st.clone())) }
}

pub async fn tick_once(st: &Arc<AppState>) {
    if let Err(e) = approvals::tick(&st.pools.intake, &Apis(st.clone()), crate::db::now()).await {
        log::warn!("Teams 核准卡片：{e}");
    }
}

pub fn start(st: &Arc<AppState>) {
    let me = st.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(approvals::TICK_EVERY).await;
            tick_once(&me).await;
        }
    });
    *st.channels.approvals.lock() = Some(task);
}
