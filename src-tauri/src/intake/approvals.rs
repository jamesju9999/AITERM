//! Teams 核准卡片的桌面接線：卡片按鈕的效果與服務台畫面上按同一個按鈕相同。
//! 連到 server 時本機不送卡片（由 server 負責）。
use super::{IntakeDb, CHANGED_EVENT};
use aiterm_intake_core::approvals::{self, AgentQuestion, Approver};
use aiterm_intake_core::{store, teams_api, teams_server};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, Runtime};

type Fut<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;

/// 看板 Agent 的問題（各專案 tasks.db）：回答要走 `commands::questions::deliver_answer`，那只有正式的 App 才有，
/// 所以在 `setup` 裝進 App 狀態；測試的 mock App 沒有，就當沒有問題。
pub struct QuestionBridge {
    pub open: Box<dyn Fn() -> Fut<Vec<AgentQuestion>> + Send + Sync>,
    pub get: Box<dyn Fn(String) -> Fut<Option<AgentQuestion>> + Send + Sync>,
    /// （鍵, 回答者, 回答）
    pub answer: Box<dyn Fn(String, String, String) -> Fut<Result<(), String>> + Send + Sync>,
}

async fn view(p: &crate::projects::ProjectHandle, q: crate::tasks::questions::QuestionRow) -> AgentQuestion {
    let card_title = crate::tasks::store::get_task(&p.pool, &q.task_id).await.ok().flatten().map(|t| t.title).unwrap_or_default();
    let agent = match q.agent_id.as_deref() {
        Some(a) => crate::tasks::agents::get_agent(&p.pool, a).await.ok().flatten().map(|a| a.name),
        None => None,
    };
    // 資料庫寫入的核准也是用問題問人：選項正好是「核准執行／拒絕」就當成高風險。
    let high_risk = q.option_list() == [crate::tasks::quota::APPROVE, crate::tasks::quota::REJECT];
    AgentQuestion {
        key: format!("{}:{}", p.id, q.id), project_id: p.id.clone(), label: q.label(), card_title, agent, options: q.option_list(), question: q.question, recommended: q.recommended, context: q.context,
        high_risk,
        open: q.status == crate::tasks::questions::OPEN, answer: q.answer, answered_by: q.answered_via.map(|v| if v == "app" { "AITerm".to_string() } else { v }), created_at: q.created_at,
    }
}

fn split_key(key: &str) -> Option<(String, i64)> {
    let (p, id) = key.rsplit_once(':')?;
    Some((p.to_string(), id.parse().ok()?))
}

/// 正式 App 用的問題來源。
pub fn question_bridge(app: AppHandle) -> Arc<QuestionBridge> {
    let (a1, a2, a3) = (app.clone(), app.clone(), app);
    Arc::new(QuestionBridge {
        open: Box::new(move || {
            let app = a1.clone();
            Box::pin(async move {
                let mut out = Vec::new();
                for p in app.state::<crate::projects::ProjectRegistry>().all() {
                    for q in crate::tasks::questions::list_open(&p.pool).await.unwrap_or_default() {
                        out.push(view(&p, q).await);
                    }
                }
                out
            })
        }),
        get: Box::new(move |key| {
            let app = a2.clone();
            Box::pin(async move {
                let (pid, id) = split_key(&key)?;
                let p = app.state::<crate::projects::ProjectRegistry>().all().into_iter().find(|p| p.id == pid)?;
                let q = crate::tasks::questions::get(&p.pool, id).await.ok()??;
                Some(view(&p, q).await)
            })
        }),
        answer: Box::new(move |key, by, text| {
            let app = a3.clone();
            Box::pin(async move {
                let (pid, id) = split_key(&key).ok_or("問題編號不對")?;
                log::info!("intake: {by} 在 Teams 回答 Q-{id}");
                crate::commands::questions::deliver_answer(&app, &pid, id, &text, "teams").await.map(|_| ())
            })
        }),
    })
}

pub struct Host<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> Host<R> {
    fn pool(&self) -> Result<sqlx::SqlitePool, String> {
        self.0.try_state::<IntakeDb>().map(|d| d.pool.clone()).ok_or_else(|| "intake 未就緒".to_string())
    }
    fn changed(&self) {
        let _ = self.0.emit(CHANGED_EVENT, ());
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
impl<R: Runtime> approvals::ApprovalHost for Host<R> {
    async fn approve(&self, id: &str, by: &Approver) -> Result<(), String> {
        not_now(store::approve(&self.pool()?, id).await, "待核准")?;
        log::info!("intake: {} 在 Teams 核准 {id}", by.label());
        self.changed();
        Ok(())
    }
    async fn reject(&self, id: &str, by: &Approver, reason: &str) -> Result<(), String> {
        not_now(store::reject_with_note(&self.pool()?, id, &format!("已由 {} 在 Teams 退回：{reason}", by.label())).await, "待核准")?;
        self.changed();
        Ok(())
    }
    async fn send_reply(&self, id: &str, by: &Approver) -> Result<(), String> {
        let r = super::runtime::send_reply(&self.0, id).await;
        if let Err(msg) = &r {
            store::set_error(&self.pool()?, id, &format!("寄出失敗：{msg}")).await.ok();
        } else {
            log::info!("intake: {} 在 Teams 寄出 {id} 的回覆", by.label());
        }
        self.changed();
        r
    }
    async fn revise(&self, id: &str, by: &Approver, instruction: &str) -> Result<(), String> {
        not_now(store::request_revision(&self.pool()?, id, instruction).await, "草稿")?;
        log::info!("intake: {} 在 Teams 要求 AI 重寫 {id}", by.label());
        self.changed();
        Ok(())
    }
    async fn answer_question(&self, key: &str, by: &Approver, text: &str) -> Result<(), String> {
        let b = self.0.try_state::<Arc<QuestionBridge>>().ok_or("這個環境不能回答 Agent 的問題")?.inner().clone();
        (b.answer)(key.to_string(), by.label(), text.to_string()).await
    }
    async fn reject_reply(&self, id: &str, by: &Approver, reason: &str) -> Result<(), String> {
        not_now(store::reject_reply(&self.pool()?, id, &format!("已由 {} 在 Teams 退回回覆（不寄出）：{reason}", by.label())).await, "草稿")?;
        self.changed();
        Ok(())
    }
}

pub struct Apis<R: Runtime>(pub AppHandle<R>);

#[async_trait::async_trait]
impl<R: Runtime> approvals::Apis for Apis<R> {
    async fn teams(&self, bot: &str) -> Option<Arc<dyn teams_api::TeamsApi>> {
        let pool = self.0.try_state::<IntakeDb>()?.pool.clone();
        Some(super::teams::api_for_bot_id(&self.0, &pool, bot).await)
    }
    async fn project_name(&self, project_id: &str) -> String {
        super::open_projects(&self.0).into_iter().find(|(id, _)| id == project_id).map(|(_, n)| n).unwrap_or_else(|| project_id.to_string())
    }
    async fn open_questions(&self) -> Vec<AgentQuestion> {
        match self.0.try_state::<Arc<QuestionBridge>>() {
            Some(b) => (b.open)().await,
            None => Vec::new(),
        }
    }
    async fn question(&self, key: &str) -> Option<AgentQuestion> {
        let b = self.0.try_state::<Arc<QuestionBridge>>()?.inner().clone();
        (b.get)(key.to_string()).await
    }
}

pub fn wiring<R: Runtime>(app: &AppHandle<R>) -> teams_server::ApprovalWiring {
    teams_server::ApprovalWiring { host: Arc::new(Host(app.clone())), apis: Arc::new(Apis(app.clone())) }
}

pub fn start<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(approvals::TICK_EVERY).await;
            if super::remote::is_remote(&app) {
                continue;
            }
            let Some(pool) = app.try_state::<IntakeDb>().map(|d| d.pool.clone()) else { continue };
            if let Err(e) = approvals::tick(&pool, &Apis(app.clone()), chrono::Utc::now().timestamp()).await {
                log::warn!("intake: Teams 核准卡片：{e}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiterm_intake_core::config::{self, Config, TeamsApproval, TeamsApprover};
    use aiterm_intake_core::rules::Level;
    use aiterm_intake_core::store::{insert_item, NewItem};
    use serde_json::json;

    #[test]
    fn question_keys_keep_the_project_id_even_with_colons() {
        assert_eq!(split_key("proj-1:12"), Some(("proj-1".to_string(), 12)));
        assert_eq!(split_key("a:b:7"), Some(("a:b".to_string(), 7)));
        assert_eq!(split_key("nope"), None);
    }

    /// 桌面本機：卡片上核准後題目進入待處理，退回草稿會留下原因（沒設 Bot 憑證時送卡失敗也不影響按鈕）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_card_button_does_what_the_desktop_buttons_do() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        h.manage(IntakeDb { pool: pool.clone() });
        let cfg = Config { teams_approval: TeamsApproval::Channel, teams_approvers: vec![TeamsApprover { address: "teams:boss".into(), name: "張經理".into(), high_risk: false }], ..Default::default() };
        config::save(&pool, "", &cfg).await.unwrap();
        for (id, status) in [("p", store::PENDING), ("d", store::DRAFT)] {
            insert_item(&pool, NewItem { project_id: "", id: Some(id), source: "email", sender: "a@b.c", level: Level::External, subject: "s", body: "b", message_id: id, status }).await.unwrap().unwrap();
        }
        sqlx::query("UPDATE intake_items SET updated_at = ?").bind(chrono::Utc::now().timestamp() - 60).execute(&pool).await.unwrap();
        approvals::tick(&pool, &Apis(h.clone()), chrono::Utc::now().timestamp()).await.unwrap();
        let reqs: Vec<approvals::Request> = sqlx::query_as("SELECT * FROM approval_requests ORDER BY target_id").fetch_all(&pool).await.unwrap();
        assert_eq!(reqs.iter().map(|r| r.target_id.as_str()).collect::<Vec<_>>(), vec!["d", "p"]);
        let w = wiring(&h);
        let press = |r: &approvals::Request, verb: &str, extra: serde_json::Value| {
            let mut data = json!({"req": r.id, "v": r.version});
            for (k, v) in extra.as_object().cloned().unwrap_or_default() {
                data[k] = v;
            }
            json!({"type": "invoke", "name": "adaptiveCard/action", "from": {"aadObjectId": "boss", "name": "張經理"}, "value": {"action": {"verb": verb, "data": data}}})
        };
        let now = chrono::Utc::now().timestamp();
        approvals::handle_invoke(&pool, w.host.clone(), w.apis.clone(), &press(&reqs[1], "approve", json!({})), now).await;
        approvals::handle_invoke(&pool, w.host.clone(), w.apis.clone(), &press(&reqs[0], "reject_reply", json!({"reason": "答錯了"})), now).await;
        assert_eq!(store::get_item(&pool, "p").await.unwrap().unwrap().status, store::QUEUED);
        let d = store::get_item(&pool, "d").await.unwrap().unwrap();
        assert_eq!((d.status.as_str(), d.error.as_deref()), (store::REJECTED, Some("已由 Teams:張經理 在 Teams 退回回覆（不寄出）：答錯了")));
    }
}
