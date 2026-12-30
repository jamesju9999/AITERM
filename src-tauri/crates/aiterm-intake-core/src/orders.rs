//! 工單：一份需求從開工到進主線的流程判斷。設計見 `docs/superpowers/specs/2026-12-29-factory-work-orders-design.md`。
//!
//! 這裡只有純函式：`evaluate` 從工單、它的卡片與審核記錄算出「現在在哪個階段、接下來要做什麼」。
//! 不碰資料庫與 git；每個 tick 重新算一次，server 重啟也不會漏步驟。
use crate::board_store::{BoardAgent, BoardCard, DONE as CARD_DONE};
use crate::orchestration::{self as orch, chain_tail, module_state, module_status, ModuleState, MAX_FIX_ROUNDS};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

pub const QUEUED: &str = "queued";
pub const ACTIVE: &str = "active";
pub const DONE: &str = "done";
pub const CANCELLED: &str = "cancelled";

pub const GATE_SPEC: &str = "spec";
pub const GATE_MERGE: &str = "merge";

/// 整合＋測試卡。
pub const KIND_INTEGRATE: &str = "integrate";
/// 整合之後的修正卡，直接在工單分支上做。
pub const KIND_REPAIR: &str = "ofix";
/// 人退回（或重試）的模組修正卡。
pub const KIND_HUMAN_FIX: &str = "hfix";
/// 整合卡由 AI 解過衝突，要先審查。
pub const CONFLICT_LABEL: &str = "解衝突";

pub const MAX_ACTIVE_LIMIT: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, PartialEq)]
pub struct Order {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub requirement: String,
    pub status: String,
    pub sort_order: f64,
    pub spec_gate: bool,
    pub target_branch: Option<String>,
    pub base_sha: Option<String>,
    pub integrated_sha: Option<String>,
    pub integrated_main_sha: Option<String>,
    pub merged_sha: Option<String>,
    pub fix_rounds: i64,
    pub attention: Option<String>,
    pub cleaned: bool,
    pub created_by: String,
    pub created_by_id: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, PartialEq)]
pub struct Decision {
    pub id: i64,
    pub order_id: String,
    pub gate: String,
    pub sha: String,
    /// `approve`｜`reject`
    pub decision: String,
    pub reason: String,
    pub decided_by: String,
    pub decided_at: i64,
    pub consumed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OrderSettings {
    pub enabled: bool,
    /// 同時進行幾張工單（等待審核的也算）。
    pub max_active: usize,
    pub spec_gate: bool,
    /// 審核人（成員 id）。
    pub reviewers: Vec<String>,
    /// 投件資料夾：server 看得到的絕對路徑；空白＝不收件。
    pub drop_dir: String,
    pub notify: Notify,
}

/// 哪些事要通知到 Teams（專案有開 Teams 核准卡片才會送）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Notify {
    /// 卡住、需要人處理。
    pub stuck: bool,
    /// 投件無法處理，以及投件資料夾的問題。
    pub refused: bool,
    pub done: bool,
    pub created: bool,
}

impl Default for Notify {
    fn default() -> Self {
        Self { stuck: true, refused: true, done: true, created: true }
    }
}

impl Default for OrderSettings {
    fn default() -> Self {
        Self { enabled: false, max_active: 2, spec_gate: true, reviewers: vec![], drop_dir: String::new(), notify: Notify::default() }
    }
}

impl OrderSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_ACTIVE_LIMIT).contains(&self.max_active) {
            return Err(format!("同時進行的工單數要在 1～{MAX_ACTIVE_LIMIT}"));
        }
        Ok(())
    }
    pub fn can_review(&self, member_id: &str, is_admin: bool) -> bool {
        is_admin || self.reviewers.iter().any(|r| r == member_id)
    }
}

// ---- 啟用條件 ----

#[derive(Debug, Clone, Default)]
pub struct Environment {
    pub orchestrated: bool,
    /// 工作資料夾是有 commit、而且在某個分支上的 git 程式庫。
    pub repo_ok: bool,
    pub verify_on: bool,
    pub has_verify_command: bool,
}

/// 啟用條件的檢查結果；內容是代碼，文字由畫面依語言顯示。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Readiness {
    /// 缺了就不能啟用。
    pub missing: Vec<String>,
    /// 可以啟用，但品質把關不足。
    pub warnings: Vec<String>,
}

pub fn readiness(agents: &[BoardAgent], env: &Environment) -> Readiness {
    let has = |f: &dyn Fn(&BoardAgent) -> bool| agents.iter().any(|a| f(a));
    let pick = |list: &[(&str, bool)]| list.iter().filter(|(_, ok)| !ok).map(|(k, _)| k.to_string()).collect();
    Readiness {
        missing: pick(&[
            ("orchestration", env.orchestrated),
            ("repo", env.repo_ok),
            ("spec_writer", has(&|a| a.kind == "coder" && a.produces_spec)),
            ("orchestrator", has(&|a| a.kind == "orchestrator")),
            ("coder", has(&|a| a.kind == "coder" && !a.produces_spec)),
        ]),
        warnings: pick(&[
            ("reviewer", has(&|a| a.kind == "reviewer")),
            ("verifier", env.verify_on && has(&|a| a.kind == "verifier")),
            ("verify_command", env.has_verify_command),
        ]),
    }
}

// ---- 階段判斷 ----

/// 階段代碼（畫面依語言顯示）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Queued,
    Spec,
    SpecReview,
    Planning,
    Building,
    Integrating,
    Fixing,
    Verifying,
    MergeReview,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// 建規格卡。
    StartSpec,
    Review { root: String, target: String },
    Fix { root: String, review: String, round: usize },
    Plan { root: String, sha: Option<String> },
    /// 規格被人退回：接在鏈尾 `tail` 後面建修正卡。
    Revise { root: String, tail: String, decision: i64, reason: String },
    /// 建整合＋測試卡。
    Integrate,
    /// 整合後的修正。`from` 是發現問題的卡；`decision` 有值＝人退回的。
    Repair { from: String, reason: String, decision: Option<i64> },
    Verify { sha: String },
    /// 已核准：把這一版放進主線。
    Finalize { sha: String, decision: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// 把那張卡放回去重做。
    Requeue,
    /// 審查退回次數用完：再給一輪修正。
    MoreRounds,
    /// 整合後自動修正次數用完：次數歸零再繼續。
    ResetRounds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stuck {
    pub reason: String,
    pub card_id: String,
    pub retry: Retry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub stage: Stage,
    /// 正在等人審的版本：（關卡, sha）。
    pub awaiting: Option<(&'static str, String)>,
    pub actions: Vec<Action>,
    pub stuck: Vec<Stuck>,
    /// 實作模組：（通過審查, 總數）。
    pub progress: (usize, usize),
}

#[derive(Debug, Clone, Default)]
pub struct Ctx {
    /// 主線目前的版本；`None`＝不檢查（只是要顯示狀態）。
    pub main_sha: Option<String>,
    /// 專案開了驗收而且有驗收者。
    pub verify: bool,
}

fn chain_of(cards: &[BoardCard], root: &str) -> Vec<BoardCard> {
    cards.iter().filter(|c| c.module_id.as_deref() == Some(root) && orch::in_chain(&c.card_kind)).cloned().collect()
}

/// 這個關卡、這一版最新的一筆還沒處理的審核。
fn pending<'a>(decisions: &'a [Decision], gate: &str, sha: &str) -> Option<&'a Decision> {
    decisions.iter().rev().find(|d| d.gate == gate && d.sha == sha && !d.consumed)
}

fn reasons_text(card: &BoardCard) -> String {
    card.review_reasons.as_deref().and_then(|r| serde_json::from_str::<Vec<String>>(r).ok()).unwrap_or_default().join("；")
}

/// 把模組狀態換成動作或卡住的原因。通過時回傳版本，其餘回 `None`。
fn drive(root: &BoardCard, chain: &[BoardCard], state: ModuleState, v: &mut View) -> Option<Option<String>> {
    match state {
        ModuleState::Passed { sha } => return Some(sha),
        ModuleState::Waiting => {}
        ModuleState::NeedsReview { target } => v.actions.push(Action::Review { root: root.id.clone(), target }),
        ModuleState::NeedsFix { review, round } => v.actions.push(Action::Fix { root: root.id.clone(), review, round }),
        ModuleState::NeedsPlan { sha } => v.actions.push(Action::Plan { root: root.id.clone(), sha }),
        ModuleState::Exhausted => {
            let tail = chain_tail(root, chain);
            v.stuck.push(Stuck { reason: format!("「{}」審查一直沒有通過：{}", root.title, reasons_text(tail)), card_id: tail.id.clone(), retry: Retry::MoreRounds });
        }
        ModuleState::Stuck(reason) => {
            let bad = std::iter::once(root).chain(chain).find(|c| c.status == CARD_DONE && c.outcome.as_deref() != Some("success")).unwrap_or_else(|| chain_tail(root, chain));
            v.stuck.push(Stuck { reason, card_id: bad.id.clone(), retry: Retry::Requeue });
        }
    }
    None
}

/// `cards` 是這張工單的所有卡片，依建立先後排列。
pub fn evaluate(o: &Order, cards: &[BoardCard], agents: &[BoardAgent], decisions: &[Decision], ctx: &Ctx) -> View {
    let mut v = View { stage: Stage::Queued, awaiting: None, actions: vec![], stuck: vec![], progress: (0, 0) };
    match o.status.as_str() {
        ACTIVE => {}
        DONE => v.stage = Stage::Done,
        CANCELLED => v.stage = Stage::Cancelled,
        _ => {}
    }
    let has_reviewer = agents.iter().any(|a| a.kind == "reviewer");
    let impls: Vec<&BoardCard> = cards.iter().filter(|c| c.card_kind == "work" && !c.is_spec).collect();
    let passed = impls.iter().filter(|m| matches!(module_status(m, &chain_of(cards, &m.id), has_reviewer, true), ModuleState::Passed { .. })).count();
    v.progress = (passed, impls.len());
    if o.status != ACTIVE {
        return v;
    }
    v.stage = Stage::Spec;
    let Some(spec) = cards.iter().find(|c| c.card_kind == "work" && c.is_spec) else {
        v.actions.push(Action::StartSpec);
        return v;
    };

    // 1. 規格：審查 →〔規格審核〕→ 拆解。
    let chain = chain_of(cards, &spec.id);
    let state = module_status(spec, &chain, has_reviewer, true);
    if let ModuleState::NeedsPlan { sha } = &state {
        if o.spec_gate {
            let sha = sha.clone().unwrap_or_default();
            match pending(decisions, GATE_SPEC, &sha) {
                Some(d) if d.decision == "approve" => {}
                Some(d) => {
                    let tail = chain_tail(spec, &chain);
                    v.actions.push(Action::Revise { root: spec.id.clone(), tail: tail.id.clone(), decision: d.id, reason: d.reason.clone() });
                    return v;
                }
                None => {
                    v.stage = Stage::SpecReview;
                    v.awaiting = Some((GATE_SPEC, sha));
                    return v;
                }
            }
        }
        v.stage = Stage::Planning;
    } else if chain.iter().any(|c| c.card_kind == "plan") {
        v.stage = Stage::Planning;
    }
    if drive(spec, &chain, state, &mut v).is_none() {
        return v;
    }

    // 2. 實作：每個模組各自走審查鏈，全部通過才整合。
    v.stage = Stage::Building;
    if passed < impls.len() || impls.is_empty() {
        for m in &impls {
            let c = chain_of(cards, &m.id);
            let s = module_status(m, &c, has_reviewer, true);
            drive(m, &c, s, &mut v);
        }
        return v;
    }
    deliver(o, cards, has_reviewer, decisions, ctx, &mut v);
    v
}

/// 3. 整合之後：測試 → 驗收 →〔合併審核〕→ 進主線。看最新的一張整合卡或修正卡決定。
fn deliver(o: &Order, cards: &[BoardCard], has_reviewer: bool, decisions: &[Decision], ctx: &Ctx, v: &mut View) {
    v.stage = Stage::Integrating;
    let Some(last) = cards.iter().rev().find(|c| matches!(c.card_kind.as_str(), KIND_INTEGRATE | KIND_REPAIR)) else {
        v.actions.push(Action::Integrate);
        return;
    };
    let repair = last.card_kind == KIND_REPAIR;
    if repair {
        v.stage = Stage::Fixing;
    }
    if last.status != CARD_DONE {
        return;
    }
    if last.outcome.as_deref() != Some("success") {
        v.stuck.push(Stuck { reason: format!("「{}」失敗：{}", last.title, last.error_message.clone().unwrap_or_default()), card_id: last.id.clone(), retry: Retry::Requeue });
        return;
    }
    // AI 改過程式的（修正、解衝突）要先審查；審查中又改了，就要重新整合與測試。
    if repair || last.label.as_deref() == Some(CONFLICT_LABEL) {
        let chain = chain_of(cards, &last.id);
        let Some(sha) = drive(last, &chain, module_state(last, &chain, has_reviewer), v) else { return };
        if repair || sha != last.end_sha {
            v.actions.push(Action::Integrate);
            return;
        }
    }
    let Some(sha) = last.end_sha.clone() else {
        v.actions.push(Action::Integrate);
        return;
    };
    let fix = |v: &mut View, from: &BoardCard, reason: String| {
        if o.fix_rounds as usize >= MAX_FIX_ROUNDS {
            v.stuck.push(Stuck { reason: format!("自動修正 {MAX_FIX_ROUNDS} 次後仍沒有通過：{reason}"), card_id: from.id.clone(), retry: Retry::ResetRounds });
        } else {
            v.actions.push(Action::Repair { from: from.id.clone(), reason, decision: None });
        }
    };
    if last.verdict.as_deref() == Some("fail") {
        fix(v, last, last.ai_summary.clone().unwrap_or_else(|| "測試沒有通過".into()));
        return;
    }
    let decision = pending(decisions, GATE_MERGE, &sha);
    if let Some(d) = decision.filter(|d| d.decision == "approve") {
        v.stage = Stage::MergeReview;
        v.actions.push(Action::Finalize { sha, decision: d.id });
        return;
    }
    // 退回要先處理：主線若剛好在這時變了而先去重新整合，退回理由就會跟著舊版本被丟掉。
    if let Some(d) = decision {
        v.stage = Stage::Fixing;
        v.actions.push(Action::Repair { from: last.id.clone(), reason: d.reason.clone(), decision: Some(d.id) });
        return;
    }
    let verify = cards.iter().rev().find(|c| c.card_kind == "verify" && c.end_sha.as_deref() == Some(sha.as_str()));
    if verify.is_some_and(|c| c.status != CARD_DONE) {
        v.stage = Stage::Verifying;
        return;
    }
    if ctx.main_sha.is_some() && ctx.main_sha != o.integrated_main_sha {
        v.actions.push(Action::Integrate);
        return;
    }
    if ctx.verify {
        v.stage = Stage::Verifying;
        match verify {
            None => {
                v.actions.push(Action::Verify { sha });
                return;
            }
            Some(c) if c.outcome.as_deref() == Some("success") && c.verdict.as_deref() == Some("pass") => {}
            Some(c) if c.outcome.as_deref() == Some("success") && c.verdict.as_deref() == Some("fail") => {
                fix(v, c, format!("驗收沒有通過：{}", reasons_text(c)));
                return;
            }
            Some(c) => {
                let why = c.error_message.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| reasons_text(c));
                v.stuck.push(Stuck { reason: format!("驗收需要人判斷：{why}"), card_id: c.id.clone(), retry: Retry::Requeue });
                return;
            }
        }
    }
    v.stage = Stage::MergeReview;
    v.awaiting = Some((GATE_MERGE, sha));
}

// ---- 卡片內容 ----

pub fn short(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect()
}

/// 規格檔在專案裡的位置。
pub fn spec_path(order_id: &str) -> String {
    format!("docs/specs/order-{}.md", short(order_id))
}

/// 退回修改卡裡的意見（不含後面附的原始需求），給下一次審查的 AI 對照。
pub fn revise_reason(body: &str) -> String {
    body.split("\n## 原本的需求").next().unwrap_or_default().trim().to_string()
}

pub fn spec_body(o: &Order) -> String {
    format!(
        "請把下面的需求整理成一份規格。先讀專案現有的程式，規格要對得上現況。\n\n\
         - 寫成一個 Markdown 檔：`{}`。只寫規格，不要改任何程式。\n\
         - 內容要有：目標、範圍與不做的事、行為細節、受影響的檔案或模組、逐條可以驗證的驗收條件。\n\
         - 需求沒說清楚的地方，寫出你採用的假設，讓審核的人看得到。\n\n## 需求：{}\n\n{}\n",
        spec_path(&o.id), o.title, o.requirement
    )
}

pub fn revise_body(root: &BoardCard, reason: &str, by_human: bool) -> String {
    let who = if by_human { "審核人退回了" } else { "審查沒有通過，請再修正一次" };
    format!("{who}「{}」，請依下面的意見修改：\n\n{}\n\n## 原本的需求\n{}\n", root.title.trim(), reason.trim(), root.body.trim())
}

pub fn repair_body(o: &Order, reason: &str, by_human: bool) -> String {
    let lead = if by_human { "審核人看過整合後的成果，退回並要求修改" } else { "整合後的成果沒有通過測試或驗收，請修正" };
    format!("{lead}：\n\n{}\n\n目前的資料夾是這張工單所有模組合併後的版本，直接在這裡修改。只處理上面的問題，不要做其他改動。\n\n## 工單需求：{}\n\n{}\n", reason.trim(), o.title, o.requirement)
}

/// 請 AI 解合併衝突的提示詞。
pub fn conflict_prompt(prefix: &str, o: &Order, merging: &str, files: &[String], attempt: usize) -> String {
    let lead = if prefix.trim().is_empty() { String::new() } else { format!("{}\n\n", prefix.trim()) };
    let again = if attempt > 1 { "上一次解完還有衝突標記沒清掉，請把每個檔案從頭到尾檢查一遍。\n" } else { "" };
    let list: String = files.iter().map(|f| format!("- {f}\n")).collect();
    format!(
        "{lead}正在把{merging}合併進工單「{}」的分支，下列檔案有衝突，請解決：\n\n{list}\n{again}\
         - 檔案裡有 `<<<<<<<`、`=======`、`>>>>>>>` 標記；兩邊的用意都要保留，不能只挑一邊蓋掉另一邊。\n\
         - 改完後不能留下任何標記。只改上面列出的檔案，以及為了讓它們配合而必須一起改的地方。\n\
         - 你不能執行 git；server 會檢查並提交。\n\
         - 如果某個有衝突的檔案應該刪除，在回答裡單獨寫一行：`刪除檔案：<路徑>`。\n\n## 工單的需求（供判斷）\n{}\n",
        o.title, o.requirement
    )
}

/// 回答裡要求刪除的檔案；只接受真的有衝突的那幾個。
pub fn files_to_delete(answer: &str, conflicted: &[String]) -> Vec<String> {
    answer.lines().filter_map(|l| l.trim().strip_prefix("刪除檔案：")).map(|p| p.trim().trim_matches('`').to_string()).filter(|p| conflicted.contains(p)).collect()
}

/// 檔案內容裡還有衝突標記嗎（標記一定在行首）。
pub fn has_markers(text: &str) -> bool {
    text.lines().any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order() -> Order {
        Order {
            id: "11111111-2222-3333-4444-555555555555".into(), project_id: "P".into(), title: "登入".into(), requirement: "做登入".into(), status: ACTIVE.into(), sort_order: 1.0, spec_gate: true,
            target_branch: Some("main".into()), base_sha: Some("b".into()), integrated_sha: None, integrated_main_sha: Some("main1".into()), merged_sha: None, fix_rounds: 0, attention: None,
            cleaned: false, created_by: "甲".into(), created_by_id: "m1".into(), created_at: 0, started_at: None, finished_at: None,
        }
    }
    fn card(id: &str, kind: &str, module: Option<&str>, of: Option<&str>) -> BoardCard {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": "P", "title": id, "body": "需求", "status": "done", "sort_order": 0.0, "label": null, "parallel_ok": true, "interactive": false, "outcome": "success",
            "ai_summary": null, "error_message": null, "created_by": "", "created_at": 0, "updated_at": 0, "dispatched_at": null, "finished_at": null, "archived_at": null, "claimed_by": null,
            "claimed_at": null, "claim_expires_at": null, "version": 1, "agent_id": "c", "card_kind": kind, "module_id": module, "review_of": of, "verdict": null, "review_reasons": null,
            "depends_on": null, "start_sha": null, "end_sha": format!("sha-{id}"), "module_override": false, "is_spec": false, "from_spec": null, "order_id": "o"
        }))
        .unwrap()
    }
    fn review(id: &str, module: &str, of: &str, verdict: &str) -> BoardCard {
        BoardCard { verdict: Some(verdict.into()), review_reasons: Some("[\"缺測試\"]".into()), ..card(id, "review", Some(module), Some(of)) }
    }
    fn agent(kind: &str, spec: bool) -> BoardAgent {
        serde_json::from_value(serde_json::json!({
            "id": kind, "project_id": "P", "kind": kind, "name": kind, "role": "", "prompt_prefix": "", "canvas_x": 0.0, "canvas_y": 0.0, "produces_spec": spec, "model": null, "cli": "claude",
            "paused_card_id": null, "custom_skills": null, "db_skill": null, "systems": null, "created_by": "", "created_at": 0, "updated_at": 0, "version": 1
        }))
        .unwrap()
    }
    fn team() -> Vec<BoardAgent> {
        vec![agent("coder", true), agent("coder", false), agent("reviewer", false), agent("orchestrator", false)]
    }
    fn dec(id: i64, gate: &str, sha: &str, decision: &str) -> Decision {
        Decision { id, order_id: "o".into(), gate: gate.into(), sha: sha.into(), decision: decision.into(), reason: "不對".into(), decided_by: "乙".into(), decided_at: 0, consumed: false }
    }
    fn spec() -> BoardCard {
        BoardCard { is_spec: true, ..card("s", "work", None, None) }
    }
    fn ctx() -> Ctx {
        Ctx { main_sha: Some("main1".into()), verify: false }
    }
    /// 規格與一個模組都通過審查。
    fn built() -> Vec<BoardCard> {
        vec![spec(), review("rs", "s", "s", "pass"), card("p", "plan", Some("s"), None), card("m", "work", None, None), review("rm", "m", "m", "pass")]
    }
    fn with(mut v: Vec<BoardCard>, more: Vec<BoardCard>) -> Vec<BoardCard> {
        v.extend(more);
        v
    }
    fn go(o: &Order, cards: &[BoardCard], d: &[Decision]) -> View {
        evaluate(o, cards, &team(), d, &ctx())
    }

    #[test]
    fn a_new_order_writes_a_spec_and_waits_for_a_person_before_planning() {
        let o = order();
        assert_eq!(go(&o, &[], &[]).actions, vec![Action::StartSpec]);
        assert_eq!(go(&o, &[spec()], &[]).actions, vec![Action::Review { root: "s".into(), target: "s".into() }]);
        let cards = [spec(), review("rs", "s", "s", "pass")];
        let v = go(&o, &cards, &[]);
        assert_eq!((v.stage, v.awaiting, v.actions.len()), (Stage::SpecReview, Some((GATE_SPEC, "sha-s".into())), 0));
        assert!(go(&o, &cards, &[dec(1, GATE_SPEC, "舊版", "approve")]).awaiting.is_some(), "核准別的版本不算");
        assert_eq!(go(&o, &cards, &[dec(1, GATE_SPEC, "sha-s", "approve")]).actions, vec![Action::Plan { root: "s".into(), sha: Some("sha-s".into()) }]);
        let open = Order { spec_gate: false, ..o };
        assert_eq!(go(&open, &cards, &[]).actions, vec![Action::Plan { root: "s".into(), sha: Some("sha-s".into()) }], "關掉關卡就直接拆工");
    }

    #[test]
    fn a_rejected_spec_goes_back_with_the_reason_and_is_presented_again() {
        let o = order();
        let mut cards = vec![spec(), review("rs", "s", "s", "pass")];
        let mut d = dec(7, GATE_SPEC, "sha-s", "reject");
        assert_eq!(go(&o, &cards, &[d.clone()]).actions, vec![Action::Revise { root: "s".into(), tail: "rs".into(), decision: 7, reason: "不對".into() }]);
        d.consumed = true;
        cards.push(card("h", KIND_HUMAN_FIX, Some("s"), Some("rs")));
        assert_eq!(go(&o, &cards, &[d.clone()]).actions, vec![Action::Review { root: "s".into(), target: "h".into() }]);
        cards.push(review("r2", "s", "h", "pass"));
        assert_eq!(go(&o, &cards, &[d.clone()]).awaiting, Some((GATE_SPEC, "sha-h".into())));
        // 退回後什麼都沒改（版本相同）也要再給人看，不能一直自動退回。
        cards[2].end_sha = Some("sha-s".into());
        let v = go(&o, &cards, &[d]);
        assert_eq!((v.awaiting, v.actions.len()), (Some((GATE_SPEC, "sha-s".into())), 0));
    }

    #[test]
    fn building_drives_every_module_and_one_stuck_module_does_not_hold_the_others() {
        let mut cards = built();
        cards.truncate(4);
        cards.push(card("n", "work", None, None));
        cards[3].outcome = Some("failed".into());
        cards[3].error_message = Some("壞了".into());
        let v = go(&order(), &cards, &[]);
        assert_eq!((v.stage, v.progress), (Stage::Building, (0, 2)));
        assert_eq!(v.actions, vec![Action::Review { root: "n".into(), target: "n".into() }]);
        assert_eq!((v.stuck.len(), v.stuck[0].card_id.as_str(), v.stuck[0].retry), (1, "m", Retry::Requeue));
    }

    #[test]
    fn exhausted_reviews_ask_for_a_person_and_a_retry_card_gives_new_rounds() {
        let mut cards = built();
        cards.truncate(4);
        cards.extend([review("r1", "m", "m", "fail"), card("f1", "fix", Some("m"), Some("r1")), review("r2", "m", "f1", "fail"), card("f2", "fix", Some("m"), Some("r2")), review("r3", "m", "f2", "fail")]);
        let v = go(&order(), &cards, &[]);
        assert_eq!((v.stuck[0].card_id.as_str(), v.stuck[0].retry), ("r3", Retry::MoreRounds));
        assert!(v.stuck[0].reason.contains("缺測試"));
        cards.extend([card("h", KIND_HUMAN_FIX, Some("m"), Some("r3")), review("r4", "m", "h", "fail")]);
        assert_eq!(go(&order(), &cards, &[]).actions, vec![Action::Fix { root: "m".into(), review: "r4".into(), round: 1 }]);
    }

    #[test]
    fn after_building_it_integrates_then_waits_for_the_merge_decision_on_that_exact_version() {
        let o = order();
        assert_eq!(go(&o, &built(), &[]).actions, vec![Action::Integrate]);
        let mut i = card("i", KIND_INTEGRATE, None, None);
        i.status = "running".into();
        assert!(go(&o, &with(built(), vec![i.clone()]), &[]).actions.is_empty());
        i.status = "done".into();
        i.verdict = Some("pass".into());
        let cards = with(built(), vec![i]);
        let v = go(&o, &cards, &[]);
        assert_eq!((v.stage, v.awaiting, v.progress), (Stage::MergeReview, Some((GATE_MERGE, "sha-i".into())), (1, 1)));
        assert_eq!(go(&o, &cards, &[dec(3, GATE_MERGE, "sha-i", "approve")]).actions, vec![Action::Finalize { sha: "sha-i".into(), decision: 3 }]);
        assert_eq!(go(&o, &cards, &[dec(3, GATE_MERGE, "sha-i", "reject")]).actions, vec![Action::Repair { from: "i".into(), reason: "不對".into(), decision: Some(3) }]);
        let moved = evaluate(&o, &cards, &team(), &[], &Ctx { main_sha: Some("main2".into()), verify: false });
        assert_eq!((moved.actions, moved.awaiting), (vec![Action::Integrate], None), "主線變了要重新整合");
        let both = evaluate(&o, &cards, &team(), &[dec(3, GATE_MERGE, "sha-i", "reject")], &Ctx { main_sha: Some("main2".into()), verify: false });
        assert!(matches!(&both.actions[..], [Action::Repair { decision: Some(3), .. }]), "主線同時變了，退回也不能丟掉");
    }

    #[test]
    fn resolved_conflicts_are_reviewed_first_and_a_change_means_testing_again() {
        let mut i = card("i", KIND_INTEGRATE, None, None);
        i.label = Some(CONFLICT_LABEL.into());
        i.verdict = Some("fail".into());
        let mut cards = with(built(), vec![i]);
        assert_eq!(go(&order(), &cards, &[]).actions, vec![Action::Review { root: "i".into(), target: "i".into() }], "測試沒過也要先審衝突");
        cards.push(review("ri", "i", "i", "pass"));
        assert!(matches!(&go(&order(), &cards, &[]).actions[..], [Action::Repair { from, decision: None, .. }] if from == "i"));
        cards.pop();
        cards.extend([review("ri", "i", "i", "fail"), card("fi", "fix", Some("i"), Some("ri")), review("ri2", "i", "fi", "pass")]);
        assert_eq!(go(&order(), &cards, &[]).actions, vec![Action::Integrate]);
    }

    #[test]
    fn a_repair_is_reviewed_and_integrated_again_and_automatic_repairs_run_out() {
        let mut i = card("i", KIND_INTEGRATE, None, None);
        i.verdict = Some("fail".into());
        i.ai_summary = Some("測試未通過".into());
        let cards = with(built(), vec![i.clone()]);
        assert!(matches!(&go(&order(), &cards, &[]).actions[..], [Action::Repair { reason, .. }] if reason == "測試未通過"));
        let used = Order { fix_rounds: 2, ..order() };
        let v = go(&used, &cards, &[]);
        assert_eq!((v.actions.len(), v.stuck[0].retry), (0, Retry::ResetRounds));
        let mut cards = with(cards, vec![card("x", KIND_REPAIR, None, None)]);
        assert_eq!(go(&order(), &cards, &[]).actions, vec![Action::Review { root: "x".into(), target: "x".into() }]);
        cards.push(review("rx", "x", "x", "pass"));
        assert_eq!(go(&order(), &cards, &[]).actions, vec![Action::Integrate]);
    }

    #[test]
    fn verification_runs_on_the_integrated_version_and_gates_the_merge() {
        let c = Ctx { verify: true, ..ctx() };
        let mut i = card("i", KIND_INTEGRATE, None, None);
        i.verdict = Some("pass".into());
        let base = with(built(), vec![i]);
        let run = |cards: &[BoardCard]| evaluate(&order(), cards, &team(), &[], &c);
        assert_eq!(run(&base).actions, vec![Action::Verify { sha: "sha-i".into() }]);
        let mut ver = card("v", "verify", None, None);
        ver.end_sha = Some("sha-i".into());
        ver.status = "running".into();
        let v = run(&with(base.clone(), vec![ver.clone()]));
        assert_eq!((v.stage, v.actions.len()), (Stage::Verifying, 0));
        ver.status = "done".into();
        for (verdict, outcome) in [("attention", "success"), ("pass", "failed")] {
            let x = BoardCard { verdict: Some(verdict.into()), outcome: Some(outcome.into()), ..ver.clone() };
            assert_eq!(run(&with(base.clone(), vec![x])).stuck[0].retry, Retry::Requeue);
        }
        ver.verdict = Some("fail".into());
        assert!(matches!(&run(&with(base.clone(), vec![ver.clone()])).actions[..], [Action::Repair { from, .. }] if from == "v"));
        ver.verdict = Some("pass".into());
        assert_eq!(run(&with(base, vec![ver])).awaiting, Some((GATE_MERGE, "sha-i".into())));
    }

    #[test]
    fn queued_and_finished_orders_do_nothing() {
        for (s, stage) in [(QUEUED, Stage::Queued), (DONE, Stage::Done), (CANCELLED, Stage::Cancelled)] {
            let v = go(&Order { status: s.into(), ..order() }, &built(), &[]);
            assert_eq!((v.stage, v.actions.len(), v.progress), (stage, 0, (1, 1)));
        }
    }

    #[test]
    fn readiness_lists_what_blocks_and_what_only_weakens_quality() {
        let r = readiness(&[], &Environment::default());
        assert_eq!(r.missing, ["orchestration", "repo", "spec_writer", "orchestrator", "coder"]);
        assert_eq!(r.warnings, ["reviewer", "verifier", "verify_command"]);
        let r = readiness(&team(), &Environment { orchestrated: true, repo_ok: true, verify_on: true, has_verify_command: true });
        assert_eq!((r.missing.len(), r.warnings), (0, vec!["verifier".to_string()]), "開了驗收但沒有驗收者");
    }

    #[test]
    fn only_named_reviewers_and_admins_can_review() {
        let s = OrderSettings { reviewers: vec!["m1".into()], ..Default::default() };
        assert!(s.can_review("m1", false) && s.can_review("m9", true) && !s.can_review("m2", false));
        assert!(OrderSettings { max_active: 0, ..Default::default() }.validate().is_err());
        assert!(OrderSettings { max_active: 9, ..Default::default() }.validate().is_err());
    }

    #[test]
    fn conflict_answers_can_only_delete_conflicted_files_and_markers_are_found_at_line_starts() {
        assert_eq!(files_to_delete("好了\n刪除檔案：`a.txt`\n刪除檔案：/etc/passwd", &["a.txt".into()]), ["a.txt"]);
        assert!(has_markers("x\n<<<<<<< HEAD\n") && has_markers(">>>>>>> agent\n"));
        assert!(!has_markers("標題\n=======\n文件裡提到 <<<<<<< 也沒關係"));
    }
}
