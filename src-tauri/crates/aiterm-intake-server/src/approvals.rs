//! Teams 核准卡片的 server 接線：卡片按鈕的效果與管理畫面上按同一個按鈕相同（稽核、推播變動、派送）。
use crate::state::AppState;
use aiterm_intake_core::approvals::{self, AgentQuestion, Approver, Gate, KIND_CARD_MERGE, KIND_DB_WRITE, KIND_ITEM_MERGE};
use aiterm_intake_core::board_store as bs;
use aiterm_intake_core::board_questions as bq;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::orders::GATE_MERGE;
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
    async fn decide_gate(&self, kind: &str, key: &str, by: &Approver, all: &[String], approve: bool, reason: &str) -> Result<(), String> {
        let who = format!("Teams:{}", all.join("+"));
        if let Some(gate) = crate::order_teams::gate_of(kind) {
            // 卡片上本來就沒有核准鈕；這裡再擋一次，寫進主線的決定只能在 AITerm 做。
            if approve && gate == GATE_MERGE {
                return Err("合併要回 AITerm 看過差異再核准".into());
            }
            let (id, sha) = key.split_once('@').ok_or("卡片的內容不對")?;
            crate::order_flow::decide(&self.0, id, gate, sha, approve, reason, &by.label(), None).await?;
            self.done(by, &format!("order.{gate}.{}", if approve { "approve" } else { "reject" }), id).await;
            return Ok(());
        }
        match kind {
            KIND_ITEM_MERGE => crate::routes_data::decide_merge(&self.0, key, approve, &who).await.map_err(|e| e.text()),
            KIND_CARD_MERGE if approve => {
                let card = bs::get_card(&self.0.pools.intake, key).await.map_err(|e| e.to_string())?.ok_or("找不到這張合併卡")?;
                crate::orchestrator::merge_approved(&self.0, &card).await?;
                self.done(&Approver { name: all.join("+"), ..by.clone() }, "board.merge", key).await;
                Ok(())
            }
            KIND_DB_WRITE => {
                let id: i64 = key.parse().map_err(|_| "查詢編號不對".to_string())?;
                if !bs::decide_db_query(&self.0.pools.intake, id, approve, &who).await.map_err(|e| e.to_string())? {
                    return Err("這句寫入已經有人決定了".into());
                }
                let action = if approve { "db.query.approve" } else { "db.query.deny" };
                crate::audit::record(&self.0.pools.server, &who, action, &format!("{id} {reason}")).await;
                self.0.events.changed();
                Ok(())
            }
            _ => Err("這張卡片不支援這個動作".into()),
        }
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
    async fn open_gates(&self) -> Vec<Gate> {
        let pool = &self.0.pools.intake;
        let mut out = Vec::new();
        let items: Vec<store::IntakeItem> = sqlx::query_as("SELECT * FROM intake_items WHERE merge_state = 'pending' AND branch IS NOT NULL").fetch_all(pool).await.unwrap_or_default();
        out.extend(items.into_iter().map(item_gate));
        for p in crate::routes_data::project_list(&self.0).await {
            let cards = bs::project_cards(pool, &p.id).await.unwrap_or_default();
            let agents = bs::list_agents(pool, &p.id).await.unwrap_or_default();
            let ready = aiterm_intake_core::orchestration::merge_status(&cards, &agents) != aiterm_intake_core::orchestration::MergeStatus::NotReady;
            out.extend(cards.into_iter().filter(|c| ready && c.card_kind == "merge" && c.status != bs::DONE).map(card_gate));
        }
        let qs: Vec<bs::BoardDbQuery> = sqlx::query_as("SELECT * FROM board_db_queries WHERE decision = 'pending'").fetch_all(pool).await.unwrap_or_default();
        out.extend(qs.into_iter().map(db_gate));
        out.extend(crate::order_teams::open_gates(&self.0).await);
        out
    }
    async fn gate_full(&self, kind: &str, key: &str) -> Result<Option<Gate>, sqlx::Error> {
        match crate::order_teams::gate_of(kind) {
            Some(_) => crate::order_teams::gate(&self.0, kind, key, true).await,
            None => self.gate(kind, key).await,
        }
    }
    async fn gate(&self, kind: &str, key: &str) -> Result<Option<Gate>, sqlx::Error> {
        let pool = &self.0.pools.intake;
        Ok(match kind {
            KIND_ITEM_MERGE => store::get_item(pool, key).await?.map(item_gate),
            KIND_CARD_MERGE => bs::get_card(pool, key).await?.map(card_gate),
            KIND_DB_WRITE => sqlx::query_as::<_, bs::BoardDbQuery>("SELECT * FROM board_db_queries WHERE id = ?").bind(key.parse::<i64>().unwrap_or(-1)).fetch_optional(pool).await?.map(db_gate),
            _ => crate::order_teams::gate(&self.0, kind, key, false).await?,
        })
    }
}

fn item_gate(i: store::IntakeItem) -> Gate {
    let open = i.merge_state.as_deref() == Some("pending");
    let closed_note = match i.merge_state.as_deref() {
        Some("merged") => Some("已在 AITerm 核准並合併".into()),
        Some("rejected") => Some("已在 AITerm 退回，改動已丟棄".into()),
        Some("merging") => Some("合併中".into()),
        _ => None,
    };
    let verified = match i.verified { Some(true) => "通過", Some(false) => "沒有通過", None => "沒有驗證" };
    Gate {
        kind: KIND_ITEM_MERGE.into(), key: i.id.clone(), project_id: i.project_id.clone(), title: format!("程式修改待合併：{}", i.subject),
        facts: vec![("分支".into(), i.branch.clone().unwrap_or_default()), ("驗證".into(), verified.into())],
        detail: i.verification.clone().or(i.reply_draft.clone()).unwrap_or_default(), can_reject: true, open, closed_note, created_at: i.updated_at, ..Default::default()
    }
}

fn card_gate(c: bs::BoardCard) -> Gate {
    let open = c.card_kind == "merge" && c.status != bs::DONE;
    Gate {
        kind: KIND_CARD_MERGE.into(), key: c.id.clone(), project_id: c.project_id.clone(), title: format!("看板合併：{}", c.title), facts: vec![("卡片".into(), c.title.clone())],
        detail: c.body.chars().take(1500).collect(), can_reject: false, open, closed_note: (!open).then(|| "已在 AITerm 合併".to_string()), created_at: c.updated_at, ..Default::default()
    }
}

fn db_gate(q: bs::BoardDbQuery) -> Gate {
    let open = q.decision == "pending";
    let closed_note = match q.decision.as_str() {
        "approved" => Some(format!("已核准執行（{}）", q.decided_by.clone().unwrap_or_default())),
        "denied" => Some(format!("已拒絕（{}）", q.decided_by.clone().unwrap_or_default())),
        _ => None,
    };
    Gate {
        kind: KIND_DB_WRITE.into(), key: q.id.to_string(), project_id: q.project_id.clone(), title: format!("資料庫寫入：{}", q.connection_name),
        facts: vec![("連線".into(), q.connection_name.clone())], detail: q.sql.clone(), can_reject: true, open, closed_note, created_at: q.started_at, ..Default::default()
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
            open: q.status == bq::OPEN, answer: q.answer, answered_by: q.answered_by, created_at: q.created_at, high_risk: false,
        }
    }
}

pub fn wiring(st: &Arc<AppState>) -> teams_server::ApprovalWiring {
    teams_server::ApprovalWiring { host: Arc::new(Host(st.clone())), apis: Arc::new(Apis(st.clone())) }
}

pub async fn tick_once(st: &Arc<AppState>) {
    let apis = Apis(st.clone());
    if let Err(e) = approvals::tick(&st.pools.intake, &apis, crate::db::now()).await {
        log::warn!("Teams 核准卡片：{e}");
    }
    crate::order_teams::scan(st).await;
    if let Err(e) = aiterm_intake_core::order_notices::flush(&st.pools.intake, &apis, crate::db::now()).await {
        log::warn!("工單通知：{e}");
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
