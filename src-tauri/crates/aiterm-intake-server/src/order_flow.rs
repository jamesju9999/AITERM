//! 工單的推進：每個 tick 依 `orders::evaluate` 的結果建立下一張卡、開始排隊中的工單、清理結束的工單；
//! 以及審核、重試與取消。階段判斷在 core（純函式），這裡只負責執行。
use crate::orchestrator::{self, work_dir_of};
use crate::order_git;
use crate::state::AppState;
use aiterm_intake_core::board_store::{self as bs, BoardAgent, BoardCard, NewWorkflowCard, QUEUED};
use aiterm_intake_core::order_store;
use aiterm_intake_core::orders::{self, Action, Ctx, Order, Retry, View, GATE_MERGE, GATE_SPEC, KIND_HUMAN_FIX, KIND_INTEGRATE, KIND_REPAIR};
use aiterm_intake_core::verifier as vcore;

/// 進主線一次只做一件，避免兩張工單（或一般合併）同時動工作資料夾。
pub static MERGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

/// 專案的啟用條件。
pub async fn readiness(st: &AppState, pid: &str, agents: &[BoardAgent]) -> orders::Readiness {
    let pool = &st.pools.intake;
    let repo_ok = match work_dir_of(st, pid).await {
        Ok(wd) => order_git::head(&wd).await.is_ok(),
        Err(_) => false,
    };
    let cfg = aiterm_intake_core::config::load(pool, pid).await;
    let env = orders::Environment { orchestrated: orchestrator::enabled(pool, pid).await, repo_ok, verify_on: orchestrator::verify_enabled(pool, pid).await, has_verify_command: !cfg.verify_command.trim().is_empty() };
    orders::readiness(agents, &env)
}

async fn verify_ctx(st: &AppState, pid: &str, agents: &[BoardAgent]) -> bool {
    agents.iter().any(|a| a.kind == "verifier") && orchestrator::verify_enabled(&st.pools.intake, pid).await
}

/// 工單目前的狀態。`with_main` 會一併檢查主線有沒有變。
pub async fn view(st: &AppState, o: &Order, with_main: bool) -> Result<(View, Vec<BoardCard>), String> {
    let pool = &st.pools.intake;
    let agents = bs::list_agents(pool, &o.project_id).await.map_err(db)?;
    let cards = order_store::cards(pool, &o.id).await.map_err(db)?;
    let decisions = order_store::decisions(pool, &o.id).await.map_err(db)?;
    let main_sha = if with_main && o.status == orders::ACTIVE { Some(order_git::main_sha(&work_dir_of(st, &o.project_id).await?, o).await?) } else { None };
    let ctx = Ctx { main_sha, verify: verify_ctx(st, &o.project_id, &agents).await };
    Ok((orders::evaluate(o, &cards, &agents, &decisions, &ctx), cards))
}

/// 需要人處理的原因；空的＝沒有卡住。
pub async fn problems(st: &AppState, o: &Order) -> Result<Vec<String>, String> {
    Ok(problems_in(o, &view(st, o, false).await?.0))
}

pub fn problems_in(o: &Order, v: &View) -> Vec<String> {
    v.stuck.iter().map(|s| s.reason.clone()).chain(o.attention.clone()).collect()
}

/// 從什麼時候停在現在的狀態：最後一張卡片結束，或最後一次審核（例如核准後沒能合併，要再審一次）。
pub async fn waiting_since(st: &AppState, o: &Order, cards: &[BoardCard]) -> i64 {
    let decided = order_store::decisions(&st.pools.intake, &o.id).await.unwrap_or_default().iter().map(|d| d.decided_at).max();
    cards.iter().filter_map(|c| c.finished_at).chain(decided).max().or(o.started_at).unwrap_or(o.created_at)
}

/// 推進專案的所有工單；回傳有沒有變動。一張工單出錯只記在它自己身上，不影響別張。
pub async fn advance(st: &AppState, pid: &str) -> Result<usize, sqlx::Error> {
    let pool = &st.pools.intake;
    let mut changed = 0;
    for o in order_store::to_clean(pool, pid).await? {
        if clean(st, &o).await {
            changed += 1;
        }
    }
    let agents = bs::list_agents(pool, pid).await?;
    let settings = order_store::settings(pool, pid).await;
    let waiting = order_store::by_status(pool, pid, orders::QUEUED).await?;
    // 等著切換編制時先不開新工單，不然永遠等不到空檔。
    if settings.enabled && !waiting.is_empty() && aiterm_intake_core::board_formations::pending(pool, pid).await?.is_none() && readiness(st, pid, &agents).await.missing.is_empty() {
        let free = settings.max_active.saturating_sub(order_store::by_status(pool, pid, orders::ACTIVE).await?.len());
        for o in waiting.iter().take(free) {
            match open(st, o).await {
                Ok(()) => changed += 1,
                Err(e) => order_store::set_attention(pool, &o.id, Some(&e)).await?,
            }
        }
    }
    for o in order_store::by_status(pool, pid, orders::ACTIVE).await? {
        let r = step(st, &o, &agents).await;
        match &r {
            Ok(n) => changed += n,
            Err(e) => log::warn!("工單「{}」無法推進：{e}", o.title),
        }
        let now = r.err();
        if now != o.attention && order_store::get(pool, &o.id).await?.is_some_and(|x| x.status == orders::ACTIVE && x.attention == o.attention) {
            order_store::set_attention(pool, &o.id, now.as_deref()).await?;
            changed += 1;
        }
    }
    Ok(changed)
}

async fn open(st: &AppState, o: &Order) -> Result<(), String> {
    let wd = work_dir_of(st, &o.project_id).await?;
    let (branch, sha) = order_git::head(&wd).await?;
    order_store::start(&st.pools.intake, &o.id, &branch, &sha).await.map_err(db)?;
    crate::audit::record(&st.pools.server, crate::runner::WHO, "order.start", &o.id).await;
    Ok(())
}

/// 結束的工單：等正在跑的卡結束後，清掉分支與工作資料夾。
async fn clean(st: &AppState, o: &Order) -> bool {
    let pool = &st.pools.intake;
    if o.status == orders::CANCELLED {
        order_store::close_waiting_cards(pool, &o.id).await.ok();
    }
    if order_store::has_running_card(pool, &o.id).await.unwrap_or(true) {
        return false;
    }
    // 拆解卡可能就在上面兩步之間做完並建出新卡；確定沒有卡在跑之後再關一次才乾淨。
    if o.status == orders::CANCELLED {
        order_store::close_waiting_cards(pool, &o.id).await.ok();
    }
    // 還沒開工就取消的沒有分支可清；專案資料夾不見了也沒得清。
    if o.base_sha.is_some() {
        if let Ok(wd) = work_dir_of(st, &o.project_id).await {
            order_git::cleanup(st, &wd, &o.id).await;
        }
    }
    order_store::mark_cleaned(pool, &o.id).await.is_ok()
}

struct Team<'a> {
    agents: &'a [BoardAgent],
    cards: Vec<BoardCard>,
}

impl<'a> Team<'a> {
    fn of(&self, kind: &str) -> Option<&'a BoardAgent> {
        self.agents.iter().find(|a| a.kind == kind)
    }
    /// 最閒的工程師：手上（待派送＋處理中）的卡最少的那位。
    fn coder(&self, writes_spec: bool) -> Result<&'a BoardAgent, String> {
        self.agents
            .iter()
            .filter(|a| a.kind == "coder" && a.produces_spec == writes_spec)
            .min_by_key(|a| self.cards.iter().filter(|c| c.agent_id.as_deref() == Some(a.id.as_str()) && matches!(c.status.as_str(), "queued" | "running")).count())
            .ok_or_else(|| if writes_spec { "團隊裡沒有規格撰寫者".to_string() } else { "團隊裡沒有實作工程師".to_string() })
    }
}

async fn step(st: &AppState, o: &Order, agents: &[BoardAgent]) -> Result<usize, String> {
    let pool = &st.pools.intake;
    let (v, cards) = view(st, o, true).await?;
    let mut n = 0;
    for action in v.actions {
        let team = Team { agents, cards: bs::project_cards(pool, &o.project_id).await.map_err(db)? };
        apply(st, o, &cards, &team, action).await?;
        n += 1;
    }
    Ok(n)
}

fn find<'a>(cards: &'a [BoardCard], id: &str) -> Result<&'a BoardCard, String> {
    cards.iter().find(|c| c.id == id).ok_or_else(|| "工單的卡片不見了".to_string())
}

async fn apply(st: &AppState, o: &Order, cards: &[BoardCard], team: &Team<'_>, action: Action) -> Result<(), String> {
    let pool = &st.pools.intake;
    let new = |title: &str, body: &str, kind: &'static str, agent: &str, root: Option<&str>, of: Option<&str>| {
        let (title, body, agent, root, of) = (title.to_string(), body.to_string(), agent.to_string(), root.map(str::to_string), of.map(str::to_string));
        async move {
            bs::create_workflow_card(pool, NewWorkflowCard { project_id: &o.project_id, title: &title, body: &body, kind, agent_id: Some(&agent), module_id: root.as_deref(), review_of: of.as_deref(), status: QUEUED, depends_on: None, from_spec: None, order_id: Some(&o.id) }).await.map_err(db)
        }
    };
    match action {
        Action::StartSpec => {
            let c = new(&format!("規格：{}", o.title), &orders::spec_body(o), "work", &team.coder(true)?.id, None, None).await?;
            order_store::mark_spec(pool, &c.id).await.map_err(db)?;
        }
        Action::Review { root, target } => {
            let reviewer = team.of("reviewer").ok_or("團隊裡沒有審核者")?;
            orchestrator::create_review(pool, find(cards, &root)?, find(cards, &target)?, &reviewer.id).await.map_err(db)?;
        }
        Action::Fix { root, review, round } => {
            orchestrator::create_fix(pool, find(cards, &root)?, find(cards, &review)?, round).await.map_err(db)?;
        }
        Action::Plan { root, sha } => {
            let orc = team.of("orchestrator").ok_or("團隊裡沒有協調者")?;
            orchestrator::create_plan(pool, find(cards, &root)?, &orc.id, sha.as_deref()).await.map_err(db)?;
        }
        Action::Revise { root, tail, decision, reason } => {
            let m = find(cards, &root)?;
            new(&format!("退回修改：{}", m.title), &orders::revise_body(m, &reason, true), KIND_HUMAN_FIX, m.agent_id.as_deref().unwrap_or_default(), Some(&root), Some(&tail)).await?;
            order_store::consume(pool, decision).await.map_err(db)?;
        }
        Action::Integrate => {
            let body = "把這張工單各工程師的成果與最新的主線合併，然後執行專案的測試指令。有衝突時由 AI 解決：兩邊的用意都要保留，不能把任何一邊的改動丟掉。審查時看到的差異，是從衝突標記改成最後結果的部分。";
            new(&format!("整合與測試：{}", o.title), body, KIND_INTEGRATE, &team.coder(false)?.id, None, None).await?;
        }
        Action::Repair { from, reason, decision } => {
            let reason = match bs::get_verify(pool, &from).await.map_err(db)?.and_then(|v| v.report).and_then(|r| serde_json::from_str::<vcore::VerifyReport>(&r).ok()) {
                Some(report) if decision.is_none() => failed_items(&report),
                _ => reason,
            };
            let title = if decision.is_some() { "合併退回修改" } else { "修正測試或驗收問題" };
            new(&format!("{title}：{}", o.title), &orders::repair_body(o, &reason, decision.is_some()), KIND_REPAIR, &team.coder(false)?.id, None, None).await?;
            order_store::bump_rounds(pool, &o.id, decision.is_some()).await.map_err(db)?;
            if let Some(d) = decision {
                order_store::consume(pool, d).await.map_err(db)?;
            }
        }
        Action::Verify { sha } => {
            let verifier = team.of("verifier").ok_or("團隊裡沒有驗收者")?;
            let c = crate::verifier::create_verify_card(pool, &o.project_id, verifier, &sha, Some(&o.id)).await.map_err(db)?;
            bs::set_shas(pool, &c.id, None, Some(&sha)).await.map_err(db)?;
        }
        Action::Finalize { sha, decision } => {
            let _one = MERGE.lock().await;
            finalize(st, o, &sha, decision).await?;
        }
    }
    Ok(())
}

/// 驗收報告裡沒通過的條目，寫給修正的工程師看。
fn failed_items(r: &vcore::VerifyReport) -> String {
    let mut s = String::from("驗收沒有通過：\n");
    for i in r.items.iter().filter(|i| i.status == "fail") {
        s.push_str(&format!("- {}\n", i.criterion));
        for (label, v) in [("重現步驟", &i.steps), ("預期", &i.expected), ("實際", &i.actual)] {
            if let Some(v) = v {
                s.push_str(&format!("  {label}：{v}\n"));
            }
        }
    }
    s
}

// ---- 進主線 ----

/// 把已核准的版本放進主線。呼叫端要先拿到 `MERGE`。
/// server 在寫入核准與合併之間中斷時，下一個 tick 會再進來：主線已經有這一版就直接結案。
async fn finalize(st: &AppState, o: &Order, sha: &str, decision: i64) -> Result<(), String> {
    let pool = &st.pools.intake;
    // 等鎖的時候可能已經被別人處理完了。
    if !order_store::get(pool, &o.id).await.map_err(db)?.is_some_and(|x| x.status == orders::ACTIVE) {
        return Ok(());
    }
    let wd = work_dir_of(st, &o.project_id).await?;
    let main = order_git::main_sha(&wd, o).await?;
    if !order_git::contains(&wd, sha, &main).await {
        if let Err(e) = fast_forward(&wd, o, sha, &main).await {
            order_store::consume(pool, decision).await.map_err(db)?;
            return Err(e);
        }
    }
    if order_store::finish(pool, &o.id, sha).await.map_err(db)? {
        crate::order_teams::tell(st, &o.project_id, aiterm_intake_core::order_notices::Kind::Done, &format!("✅ 工單「{}」已完成，合併到主線", o.title)).await;
    }
    if let Ok(Some(done)) = order_store::get(pool, &o.id).await {
        clean(st, &done).await;
    }
    crate::audit::record(&st.pools.server, crate::runner::WHO, "order.merged", &format!("{} {sha}", o.id)).await;
    Ok(())
}

async fn fast_forward(wd: &std::path::Path, o: &Order, sha: &str, main: &str) -> Result<(), String> {
    let target = o.target_branch.as_deref().unwrap_or_default();
    let (branch, _) = order_git::head(wd).await?;
    if branch != target {
        return Err(format!("專案資料夾目前在分支「{branch}」，請先切回「{target}」再核准"));
    }
    if Some(main) != o.integrated_main_sha.as_deref() {
        return Err("主線在審核期間有新的提交，會重新整合與測試後再送審".into());
    }
    crate::runner::git(wd, &["merge", "--ff-only", sha]).await.map(|_| ()).map_err(|e| format!("無法放進主線（專案資料夾可能有還沒提交的改動）：{e}"))
}

// ---- 人的操作 ----

/// 核准或退回目前等待審核的那一版。`sha` 是審核人畫面上看到的版本，對不上就拒絕。
/// `seen` 是畫面上列出的測試指令；`None`＝這個來源不會回報（Teams 卡片）。
pub async fn decide(st: &AppState, id: &str, gate: &str, sha: &str, approve: bool, reason: &str, by: &str, seen: Option<&str>) -> Result<(), String> {
    let pool = &st.pools.intake;
    let _one = MERGE.lock().await;
    let o = order_store::get(pool, id).await.map_err(db)?.ok_or("找不到這張工單")?;
    let (v, cards) = view(st, &o, true).await?;
    if v.awaiting.as_ref().map(|(g, s)| (*g, s.as_str())) != Some((gate, sha)) {
        return Err("這個版本已經不是等待審核的版本，請重新載入後再審".into());
    }
    if approve && gate == GATE_MERGE {
        // 先擋掉一定會失敗的情況，不留下沒用的核准記錄。
        let (branch, _) = order_git::head(&work_dir_of(st, &o.project_id).await?).await?;
        if Some(branch.as_str()) != o.target_branch.as_deref() {
            return Err(format!("專案資料夾目前在分支「{branch}」，請先切回「{}」再核准", o.target_branch.clone().unwrap_or_default()));
        }
    }
    if approve && gate == GATE_SPEC {
        let spec = spec_of(st, &o, &cards).await;
        return crate::new_system::approve_spec(st, &o, &spec, sha, reason, by, seen).await.map(|_| ());
    }
    let d = order_store::decide(pool, id, gate, sha, approve, reason, by).await.map_err(db)?;
    if approve && gate == GATE_MERGE {
        finalize(st, &o, sha, d).await?;
    }
    Ok(())
}

/// 「需要人處理」的工單再試一次。
pub async fn retry(st: &AppState, id: &str) -> Result<(), String> {
    let pool = &st.pools.intake;
    let _tick = orchestrator::TICK.lock().await;
    let o = order_store::get(pool, id).await.map_err(db)?.ok_or("找不到這張工單")?;
    if o.status != orders::ACTIVE {
        return Err("只有進行中的工單可以重試".into());
    }
    // 主線分支不見之類的錯誤也要能重試，所以這裡不檢查主線。
    let (v, cards) = view(st, &o, false).await?;
    if v.stuck.is_empty() && o.attention.is_none() {
        return Err("這張工單沒有卡住，不需要重試".into());
    }
    for s in &v.stuck {
        match s.retry {
            Retry::Requeue => {
                order_store::requeue_failed(pool, &s.card_id).await.map_err(db)?;
            }
            Retry::ResetRounds => order_store::bump_rounds(pool, id, true).await.map_err(db)?,
            Retry::MoreRounds => {
                let review = find(&cards, &s.card_id)?;
                let root = find(&cards, review.module_id.as_deref().unwrap_or_default())?;
                let body = orders::revise_body(root, &orchestrator::reasons_of(review).join("\n"), false);
                let title = format!("再次修正：{}", root.title);
                bs::create_workflow_card(pool, NewWorkflowCard { project_id: &o.project_id, title: &title, body: &body, kind: KIND_HUMAN_FIX, agent_id: root.agent_id.as_deref(), module_id: Some(&root.id), review_of: Some(&review.id), status: QUEUED, depends_on: None, from_spec: None, order_id: Some(id) }).await.map_err(db)?;
            }
        }
    }
    order_store::set_attention(pool, id, None).await.map_err(db)
}

pub async fn cancel(st: &AppState, id: &str) -> Result<(), String> {
    // 避開正在推進或進主線的瞬間。
    let _tick = orchestrator::TICK.lock().await;
    let _one = MERGE.lock().await;
    if !order_store::cancel(&st.pools.intake, id).await.map_err(db)? {
        return Err("已完成或已取消的工單不能取消".into());
    }
    Ok(())
}

/// 審核規格時看的全文。
pub async fn spec_of(st: &AppState, o: &Order, cards: &[BoardCard]) -> String {
    let Some(spec) = cards.iter().find(|c| c.is_spec) else { return String::new() };
    let Ok(wd) = work_dir_of(st, &o.project_id).await else { return String::new() };
    // 最新的一版：規格卡本身，或它後面做完的修正卡。
    let end = cards.iter().rev().find(|c| (c.id == spec.id || c.module_id.as_deref() == Some(spec.id.as_str())) && matches!(c.card_kind.as_str(), "work" | "fix" | KIND_HUMAN_FIX) && c.status == bs::DONE && c.end_sha.is_some()).and_then(|c| c.end_sha.clone());
    match end {
        Some(e) => orchestrator::spec_text(&wd, spec.start_sha.as_deref(), &e).await,
        None => String::new(),
    }
}

pub fn valid_gate(g: &str) -> bool {
    matches!(g, GATE_SPEC | GATE_MERGE)
}
