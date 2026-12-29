//! Agent 協作第二期：卡片結案後的自動交接（審查 → 退回修正 → 合併）。
//! 見 `docs/superpowers/specs/2026-10-15-agent-canvas-phase2-design.md`。
//!
//! 模組鏈是一條直線：模組（work）→ 審查（review_of = 模組）→ 修正（review_of =
//! 那張審查）→ 審查（review_of = 修正）→ …。「重試」把同一張卡重新排回佇列
//! 而不是複製，所以每張卡最多只有一個後繼，鏈的尾端就是模組目前的狀態。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::Serialize;
use sqlx::SqlitePool;

use crate::tasks::agents::{self, AgentRow};
use crate::tasks::store::{self, TaskRow, STATUS_DONE, STATUS_PLANNING, STATUS_QUEUED, STATUS_RUNNING};

/// 同一個模組最多退回幾輪。第 `MAX_FIX_ROUNDS + 1` 次不通過就停下來等人。
pub const MAX_FIX_ROUNDS: usize = 2;

/// 快速路徑的模組改動超過這麼多個檔案，就不算小修改：關掉 `fast`，補走審查。
pub const FAST_MAX_FILES: usize = 5;

pub const KIND_WORK: &str = "work";
pub const KIND_REVIEW: &str = "review";
pub const KIND_FIX: &str = "fix";
pub const KIND_MERGE: &str = "merge";
/// Orchestrator 拆解一份通過審查的規格（見規格先行 spec）。
pub const KIND_PLAN: &str = "plan";
/// 驗收卡：驗收者在合併結果上建置、測試、操作。
pub const KIND_VERIFY: &str = "verify";
/// 問答卡：Agent 唯讀地讀程式庫回答一個問題，答案寫在 answer.md，不進審查／合併／驗收。
pub const KIND_ASK: &str = "ask";
/// 一份規格最多拆成幾張實作卡。
pub const MAX_PLAN_TASKS: usize = 20;
/// 附在實作卡內文裡的規格全文上限（字元）。
const SPEC_APPENDIX_LIMIT: usize = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleState {
    Planning,
    Queued,
    Coding,
    FixQueued,
    AwaitingReview,
    Reviewing,
    Passed,
    /// 不通過超過上限，等使用者處理。
    Attention,
    /// Coder 自己那一輪失敗（Agent 已暫停）。
    Failed,
    /// 審查卡本身失敗（沒有產出 review.json、卡住…），Reviewer 已暫停。
    ReviewFailed,
    /// 規格通過審查，Orchestrator 正在（或排隊）拆解成實作卡。
    Dispatching,
    /// 拆解失敗（沒有產出有效的 tasks.json…），Orchestrator 已暫停。
    DispatchFailed,
}

/// 規格模組「通過」之前還要過拆解這一關：有拆解卡就看它的結果。沒有拆解卡
/// （沒有 Orchestrator）就照一般模組算通過。
fn spec_gate(module: &TaskRow, chain: &[TaskRow]) -> ModuleState {
    if !module.is_spec {
        return ModuleState::Passed;
    }
    match chain.iter().find(|c| c.card_kind == KIND_PLAN) {
        None => ModuleState::Passed,
        Some(p) if p.status == STATUS_QUEUED || p.status == STATUS_RUNNING => ModuleState::Dispatching,
        Some(p) if p.outcome.as_deref() == Some("success") => ModuleState::Passed,
        Some(_) => ModuleState::DispatchFailed,
    }
}

/// 沿著鏈走到尾端。`chain` 是 `module_id == module.id` 的卡片（順序不拘）。
fn walk<'a>(module: &'a TaskRow, chain: &'a [TaskRow]) -> (Vec<&'a TaskRow>, usize) {
    let mut path = vec![module];
    let mut fails = 0usize;
    let mut cur = module;
    // 驗收退回的修正卡接在鏈尾（通過的審查卡；沒有審查者時就是目前這張），
    // 不算審查退回的輪數。見 docs/superpowers/specs/2026-10-17-agent-verifier-design.md §4.4。
    let fix_after = |id: &str| chain.iter().find(|c| c.card_kind == KIND_FIX && c.review_of.as_deref() == Some(id));
    loop {
        let Some(review) = chain.iter().find(|c| c.card_kind == KIND_REVIEW && c.review_of.as_deref() == Some(cur.id.as_str())) else {
            match fix_after(&cur.id) {
                Some(fix) => {
                    path.push(fix);
                    cur = fix;
                    continue;
                }
                None => break,
            }
        };
        path.push(review);
        if review.verdict.as_deref() != Some("fail") {
            match fix_after(&review.id) {
                Some(fix) => {
                    path.push(fix);
                    cur = fix;
                    continue;
                }
                None => break,
            }
        }
        fails += 1;
        let Some(fix) = chain.iter().find(|c| c.card_kind == KIND_FIX && c.review_of.as_deref() == Some(review.id.as_str())) else {
            break;
        };
        path.push(fix);
        cur = fix;
    }
    (path, fails)
}

/// 模組目前的狀態。`has_reviewer`：專案現在有沒有 Reviewer——修正卡做完但還
/// 沒有審查卡時，有 Reviewer 代表審查卡馬上就會建立（等待審查），沒有就算通過。
pub fn module_state(module: &TaskRow, chain: &[TaskRow], has_reviewer: bool) -> ModuleState {
    // 快速路徑：跟沒有審查者一樣，做完就算通過。
    let has_reviewer = has_reviewer && !module.fast;
    let (path, fails) = walk(module, chain);
    let tip = *path.last().expect("path always holds the module");
    let is_work = tip.card_kind != KIND_REVIEW;

    if is_work {
        match tip.status.as_str() {
            STATUS_RUNNING => return ModuleState::Coding,
            STATUS_QUEUED => {
                return if tip.card_kind == KIND_FIX { ModuleState::FixQueued } else { ModuleState::Queued }
            }
            STATUS_PLANNING => return ModuleState::Planning,
            _ => {}
        }
    } else {
        match tip.status.as_str() {
            STATUS_RUNNING => return ModuleState::Reviewing,
            STATUS_QUEUED => return ModuleState::AwaitingReview,
            _ => {}
        }
    }
    if module.module_override {
        return ModuleState::Passed;
    }
    if is_work {
        if tip.outcome.as_deref() != Some("success") {
            return ModuleState::Failed;
        }
        // 模組本身做完、從來沒有審查 → 完成時沒有 Reviewer，算通過。
        if tip.card_kind == KIND_WORK || !has_reviewer {
            return spec_gate(module, chain);
        }
        return ModuleState::AwaitingReview;
    }
    match tip.verdict.as_deref() {
        Some("pass") => spec_gate(module, chain),
        Some("fail") if fails > MAX_FIX_ROUNDS => ModuleState::Attention,
        Some("fail") => ModuleState::FixQueued,
        _ => ModuleState::ReviewFailed,
    }
}

/// 交接過程中值得通知使用者的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowEvent {
    Attention { module_id: String, module_title: String },
    /// 驗收沒通過而且要使用者決定：有找不到模組的失敗項（`unowned` 項），
    /// 或連續失敗超過輪數上限。
    VerifyAttention { verify_id: String, unowned: usize },
}

/// `<專案>/tasks/<plan_id>/tasks.json`——Orchestrator 寫拆解結果的位置。
pub fn tasks_json_path(project_path: &Path, plan_id: &str) -> std::path::PathBuf {
    crate::tasks::task_dir(project_path, plan_id).join("tasks.json")
}

/// `<專案>/tasks/<ask_id>/answer.md`——問答卡的 Agent 寫答案的位置。
pub fn answer_path(project_path: &Path, ask_id: &str) -> std::path::PathBuf {
    crate::tasks::task_dir(project_path, ask_id).join("answer.md")
}

/// `<專案>/tasks/<review_id>/review.json`——Reviewer 寫判定的位置。
pub fn review_json_path(project_path: &Path, review_id: &str) -> std::path::PathBuf {
    crate::tasks::task_dir(project_path, review_id).join("review.json")
}

fn reasons_list(review: &TaskRow) -> Vec<String> {
    review
        .review_reasons
        .as_deref()
        .and_then(|r| serde_json::from_str::<Vec<String>>(r).ok())
        .unwrap_or_default()
}

pub fn review_body(module: &TaskRow, reviewed: &TaskRow, json_path: &Path, previous: Option<&TaskRow>) -> String {
    // 規格與程式碼要看的東西不同：同一位審核者，依交件種類換檢核重點。
    let what = if module.is_spec { "規格文件" } else { "程式碼變更" };
    let mut s = format!(
        "請審查模組「{title}」的{what}。\n\
         - 目前目錄已切到受審的版本 {end}（唯讀用途，不要修改任何檔案）\n\
         - 變更範圍：請先執行 git diff {start}..{end} 看完整 diff\n\
         \n模組需求：\n{req}\n",
        title = module.title,
        start = reviewed.start_sha.as_deref().unwrap_or("HEAD~1"),
        end = reviewed.end_sha.as_deref().unwrap_or("HEAD"),
        req = module.body,
    );
    if let Some(prev) = previous {
        // 再審查的 diff 只有修正那段；不加這些規則，審核者會在沒改到的地方挖出新的舊問題，
        // 把有限的退回輪數耗掉。
        s.push_str("\n這是修正後的再審查，上面的 diff 只有這次修正的部分。上一輪的審查意見：\n");
        for r in reasons_list(prev) {
            s.push_str(&format!("- {r}\n"));
        }
        s.push_str(
            "再審查規則：\n\
             1. 逐條確認上一輪的 [必修] 是否已經解決；沒解決的再列為 important。\n\
             2. 新的 important 只能來自這次修正的 diff。修正沒改到的地方發現的問題標 pre_existing，\
             除非它讓模組需求完全無法達成。\n\
             3. 上一輪已經提過的 [建議]、[既有] 不要再提。\n",
        );
    }
    let rule = if module.is_spec {
        "檢核重點：\n\
         - 需求是否都有涵蓋，範圍與不做的事是否寫清楚\n\
         - 資料模型、API 與介面、畫面流程是否定義到可以直接實作\n\
         - 驗收條件是否具體、可以測試\n\
         - 有沒有前後矛盾，或模糊到會擋住實作的地方（待確認事項有列出就不算）\n\
         意見分級（severity）：\n\
         - important：缺少關鍵內容、前後矛盾、或模糊到無法實作。location 寫章節。\n\
         - nit：用詞與排版建議。\n\
         - pre_existing：不是這次變更造成的問題。"
    } else {
        "意見分級（severity）：\n\
         - important：正確性錯誤，或與需求不符。location 寫檔案:行號。\n\
         - nit：風格、命名、可讀性建議。\n\
         - pre_existing：不是這次變更造成的問題（原本就存在的程式碼）。"
    };
    s.push_str(&format!(
        "\n{rule}\n\
         有任何 important 就是不通過，只有 nit／pre_existing 算通過——系統依 findings 自動判定。\
         important 要寫清楚問題，並列出同一類問題還出現在哪些地方，讓工程師一次修完。沒有問題就給空陣列。\n\
         審查完成後，把結果寫成 JSON 檔到：{path}\n\
         格式：{{\"findings\": [{{\"severity\": \"important\" 或 \"nit\" 或 \"pre_existing\", \
         \"location\": \"src/a.ts:42\", \"issue\": \"…\"}}], \"provides\": \"…\"}}\n\
         provides（通過時必填）：用一兩句、{limit} 字以內，寫這個{what}完成後對其他模組提供了什麼——\
         可以直接使用的函式、元件、API、資料結構或檔案位置（例如「src/hooks/useTimer.ts 的 useTimer()，回傳剩餘秒數與 start／pause」）。\
         這會給之後開工的工程師參考，只寫怎麼用，不要寫過程。不通過時可以省略。\n",
        path = json_path.display(),
        limit = PROVIDES_LIMIT / 2,
    ));
    s
}

/// 審查卡標題：規格與程式碼分開標示，看板與桌布上一眼看得出在審什麼。
fn review_title(module: &TaskRow, after_fix: bool) -> String {
    let what = if module.is_spec { "審查規格" } else { "審查" };
    if after_fix {
        format!("{what}：{}（修正後）", module.title)
    } else {
        format!("{what}：{}", module.title)
    }
}

pub fn fix_body(module: &TaskRow, review: &TaskRow, round: usize) -> String {
    let mut s = format!(
        "審查沒有通過，請修正模組「{title}」（第 {round} 輪修正，最多 {max} 輪）。\n審查意見：\n",
        title = module.title,
        max = MAX_FIX_ROUNDS,
    );
    let reasons = reasons_list(review);
    if reasons.is_empty() {
        s.push_str("- （審查沒有提供細節）\n");
    }
    for r in reasons {
        s.push_str(&format!("- {r}\n"));
    }
    s.push_str(
        "\n標籤說明：[必修] 一定要修；[建議] 自行判斷要不要改；[既有] 不是這次造成的問題，不在這次的範圍，不用修。\n\
         每條必修意見都要把同一類問題在整個模組裡找出來一併修掉，不要只改被點到的那一行。\n",
    );
    s.push_str(&format!("\n原始需求：\n{}\n", module.body));
    s
}

pub fn merge_body(entries: &[(String, String, Vec<String>)]) -> String {
    let mut s = String::from(
        "你是協調者。請在目前目錄（整合分支）依序合併以下分支：\n",
    );
    for (name, branch, modules) in entries {
        s.push_str(&format!("- {branch}（{name}：{}）\n", modules.join("、")));
    }
    // 每個分支都直接 git merge，不要自己先判斷「是不是已經合過」：協調者兩次用
    // merge-base --is-ancestor 串在一行裡檢查，只印出其中一個分支的結果，卻當成兩個都合過、
    // 什麼都沒合就回報完成（實機）。合過的分支 git 自己會回 Already up to date。
    s.push_str(
        "\n每個分支都直接執行 `git merge --no-edit <分支>`，不要自己先判斷「是不是已經合過」——\
         已經合過的分支 git 會回 Already up to date，照常往下一個。\n\
         每合併一個分支就處理衝突：先理解雙方的意圖再解決，然後 commit。\n\
         全部合併完成後，如果專案有測試就跑一次。不要 push。\n",
    );
    s
}

pub fn plan_body(
    module: &TaskRow,
    start: Option<&str>,
    end: Option<&str>,
    implementers: &[(String, String)],
    json_path: &Path,
) -> String {
    let mut s = format!(
        "請把模組「{title}」已通過審查的規格拆解成可以分頭實作的任務。\n\
         - 目前目錄已切到規格的版本 {end}（唯讀用途，不要修改任何檔案）\n\
         - 規格的變更範圍：請先執行 git diff {start}..{end}，讀完規格文件\n\
         \n原始需求：\n{req}\n\
         \n可以接手實作的工程師（任務會自動派給最閒的一位，你不用指定）：\n",
        title = module.title,
        start = start.unwrap_or("HEAD~1"),
        end = end.unwrap_or("HEAD"),
        req = module.body,
    );
    if implementers.is_empty() {
        s.push_str("- （目前沒有）\n");
    }
    for (name, role) in implementers {
        s.push_str(&format!("- {name}（{role}）\n"));
    }
    s.push_str(&format!(
        "\n拆解原則：每個任務要能獨立實作與審查；body 要自給自足，寫清楚要做什麼、對應規格的哪個章節、驗收條件。\n\
         最多 {max} 個任務。\n\
         \n相依關係（depends_on）：每位工程師在自己的分支上做，看不到別人還沒合併的程式碼。\n\
         - 任務需要用到前面某些任務寫出來的程式碼，就在 depends_on 列出那些任務的索引（0 起算，只能指向排在它前面的任務）。\n\
         - 整合類任務（例如把各模組組裝起來）要列出它要組裝的所有模組。\n\
         - 被依賴的任務排在前面；彼此獨立的任務不要寫 depends_on，才能平行做。\n\
         系統會把有相依的任務排給同一位工程師，或等前置審查通過、合併進來之後才開工。\n\
         \n介面約定（interfaces）：任務之間會互相呼叫或共用的東西，先在這裡一次定死，每張任務都會附上這段。\n\
         - 寫模組之間的函式簽名、資料格式（欄位名稱與型別）、檔案或目錄的分工、共用的名稱與常數。\n\
         - 只寫跨任務要對得上的部分，每個任務內部的實作細節不要寫；{ilimit} 字以內。\n\
         - 任務只有一個、或彼此完全獨立時可以省略。\n\
         \n完成後把結果寫成 JSON 檔到：{path}\n\
         格式：{{\"interfaces\": \"…\", \"tasks\": [{{\"title\": \"…\", \"body\": \"…\"}}, {{\"title\": \"…\", \"body\": \"…\", \"depends_on\": [0]}}]}}\n",
        ilimit = INTERFACES_LIMIT,
        max = MAX_PLAN_TASKS,
        path = json_path.display(),
    ));
    s
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct PlanTask {
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// 依賴的前面任務的索引（0 起算）。
    #[serde(default)]
    pub depends_on: Vec<usize>,
}

#[derive(serde::Deserialize)]
struct PlanFile {
    tasks: Vec<PlanTask>,
    #[serde(default)]
    interfaces: Option<String>,
}

/// 介面約定的字數上限；超過就截斷（太長會把每張卡的內文洗掉）。
pub const INTERFACES_LIMIT: usize = 1500;

/// tasks.json 的「介面約定」：沒有或只有空白就是 `None`。
pub fn parse_plan_interfaces(text: &str) -> Option<String> {
    let f: PlanFile = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let t = f.interfaces?.trim().to_string();
    if t.is_empty() {
        return None;
    }
    if t.chars().count() > INTERFACES_LIMIT {
        let cut: String = t.chars().take(INTERFACES_LIMIT).collect();
        return Some(format!("{cut}…（太長，已截斷）"));
    }
    Some(t)
}

/// tasks.json：1 到 `MAX_PLAN_TASKS` 張、每張標題非空。
pub fn parse_plan_json(text: &str) -> Result<Vec<PlanTask>, String> {
    let f: PlanFile = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let tasks: Vec<PlanTask> = f
        .tasks
        .into_iter()
        .map(|mut t| {
            t.depends_on.sort_unstable();
            t.depends_on.dedup();
            PlanTask { title: t.title.trim().to_string(), ..t }
        })
        .collect();
    if tasks.is_empty() {
        return Err("tasks 是空的".into());
    }
    if tasks.len() > MAX_PLAN_TASKS {
        return Err(format!("最多 {MAX_PLAN_TASKS} 個任務，收到 {}", tasks.len()));
    }
    if tasks.iter().any(|t| t.title.is_empty()) {
        return Err("有任務沒有標題".into());
    }
    for (i, t) in tasks.iter().enumerate() {
        if let Some(bad) = t.depends_on.iter().find(|&&d| d >= i) {
            return Err(format!(
                "第 {i} 個任務「{}」的 depends_on 有 {bad}：只能指向排在它前面的任務（0 到 {}）",
                t.title,
                i as isize - 1
            ));
        }
    }
    Ok(tasks)
}

/// 規格範圍內新增／修改的檔案在 `end` 的內容，串成一段附在實作卡內文。
/// 實作的 Coder 在自己的分支上，看不到規格撰寫師分支上的檔案，所以要附全文。
async fn spec_appendix(repo_dir: &str, start: Option<&str>, end: Option<&str>) -> String {
    let (Some(start), Some(end)) = (start, end) else { return String::new() };
    let client = crate::vcs::git::GitClient::new(repo_dir.to_string(), None);
    let files = match client.changed_files(start, end).await {
        Ok(f) => f,
        Err(e) => return format!("\n\n（讀取規格檔案失敗：{e}）\n"),
    };
    let mut out = String::from("\n\n## 規格全文\n");
    for f in files {
        let Ok(text) = client.show_file(end, &f).await else { continue };
        out.push_str(&format!("\n### {f}\n\n{text}\n"));
        if out.chars().count() > SPEC_APPENDIX_LIMIT {
            let cut: String = out.chars().take(SPEC_APPENDIX_LIMIT).collect();
            return format!("{cut}\n\n（規格太長，已截斷；完整內容在 {end} 的 {f} 等檔案）\n");
        }
    }
    out
}

struct NewCard<'a> {
    title: &'a str,
    body: &'a str,
    project_dir: &'a str,
    agent_id: &'a str,
    card_kind: &'a str,
    module_id: Option<&'a str>,
    review_of: Option<&'a str>,
    start_sha: Option<&'a str>,
    end_sha: Option<&'a str>,
    sort_order: f64,
    from_spec: Option<&'a str>,
}

async fn insert_card(pool: &SqlitePool, c: &NewCard<'_>) -> Result<String, sqlx::Error> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO tasks (id, title, body, project_dir, status, parallel_ok, interactive, sort_order,
                            agent_id, card_kind, module_id, review_of, start_sha, end_sha, from_spec)
         VALUES (?, ?, ?, ?, 'queued', 1, 0, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(c.title)
    .bind(c.body)
    .bind(c.project_dir)
    .bind(c.sort_order)
    .bind(c.agent_id)
    .bind(c.card_kind)
    .bind(c.module_id)
    .bind(c.review_of)
    .bind(c.start_sha)
    .bind(c.end_sha)
    .bind(c.from_spec)
    .execute(pool)
    .await?;
    Ok(id)
}

/// 建一張拆解卡給 Orchestrator。`start/end` 是通過審查的規格版本範圍。
async fn create_plan_card(
    pool: &SqlitePool,
    project_path: &Path,
    module: &TaskRow,
    orch: &AgentRow,
    all_agents: &[AgentRow],
    start: Option<&str>,
    end: Option<&str>,
) -> Result<String, sqlx::Error> {
    let implementers: Vec<(String, String)> = all_agents
        .iter()
        .filter(|a| a.kind == "coder" && !a.produces_spec)
        .map(|a| (a.name.clone(), a.role.clone()))
        .collect();
    let title = format!("拆解規格：{}", module.title);
    let id = insert_card(
        pool,
        &NewCard {
            title: &title,
            body: "",
            project_dir: &module.project_dir,
            agent_id: &orch.id,
            card_kind: KIND_PLAN,
            module_id: Some(&module.id),
            review_of: None,
            start_sha: start,
            end_sha: end,
            sort_order: queued_tail(pool).await?,
            from_spec: None,
        },
    )
    .await?;
    let body = plan_body(module, start, end, &implementers, &tasks_json_path(project_path, &id));
    sqlx::query("UPDATE tasks SET body = ? WHERE id = ?").bind(&body).bind(&id).execute(pool).await?;
    Ok(id)
}

fn ask_body(question: &str, answer: &Path) -> String {
    format!(
        "有人想知道下面這個問題。請你**只讀**程式庫（你在唯讀的目錄裡，不能也不要改任何檔案）：\n\
         先看實際的程式碼、設定與文件再回答，不要憑專案簡介或印象猜；找不到的就明說找不到，不要編造。\n\
         答案請直接回答問題，用使用者的語言（繁體中文），先給結論再補必要的依據（檔案路徑），不要長篇大論。\n\n\
         ## 問題\n\n{}\n\n\
         ## 回答的方式\n\n把答案寫成 Markdown 存到：{}\n寫完就結束，不需要做其他事。\n",
        question.trim(),
        answer.display()
    )
}

/// 建一張問答卡。排在這個 Agent 的佇列最後；不屬於任何模組。
pub async fn create_ask_card(
    pool: &SqlitePool,
    project_path: &Path,
    agent: &AgentRow,
    question: &str,
) -> Result<String, sqlx::Error> {
    let head: String = question.trim().chars().take(24).collect();
    let title = format!("提問：{head}");
    let id = insert_card(
        pool,
        &NewCard {
            title: &title,
            body: "",
            project_dir: &agent.project_dir,
            agent_id: &agent.id,
            card_kind: KIND_ASK,
            module_id: None,
            review_of: None,
            start_sha: None,
            end_sha: None,
            sort_order: queued_tail(pool).await?,
            from_spec: None,
        },
    )
    .await?;
    sqlx::query("UPDATE tasks SET body = ? WHERE id = ?")
        .bind(ask_body(question, &answer_path(project_path, &id)))
        .bind(&id)
        .execute(pool)
        .await?;
    Ok(id)
}

/// 定時器建一個模組（work 卡，`module_id` 為空）給工程師，排在佇列最後。
pub async fn create_scheduled_work_card(pool: &SqlitePool, agent: &AgentRow, title: &str, body: &str) -> Result<String, sqlx::Error> {
    insert_card(
        pool,
        &NewCard {
            title,
            body,
            project_dir: &agent.project_dir,
            agent_id: &agent.id,
            card_kind: KIND_WORK,
            module_id: None,
            review_of: None,
            start_sha: None,
            end_sha: None,
            sort_order: queued_tail(pool).await?,
            from_spec: None,
        },
    )
    .await
}

/// 定時器直接建一張驗收卡（沒有合併卡）：受驗版本是呼叫端給的 `head_sha`，
/// 內文是標準驗收提示加上定時器的固定指令。
pub async fn create_scheduled_verify_card(
    pool: &SqlitePool,
    project_path: &Path,
    verifier: &AgentRow,
    title: &str,
    instruction: &str,
    head_sha: &str,
) -> Result<String, sqlx::Error> {
    let all_agents = agents::list_agents(pool).await?;
    let tasks = store::list_tasks(pool).await?;
    let modules = coder_modules(&all_agents, &tasks);
    let id = insert_card(
        pool,
        &NewCard {
            title,
            body: "",
            project_dir: &verifier.project_dir,
            agent_id: &verifier.id,
            card_kind: KIND_VERIFY,
            module_id: None,
            review_of: None,
            start_sha: None,
            end_sha: Some(head_sha),
            sort_order: queued_tail(pool).await?,
            from_spec: None,
        },
    )
    .await?;
    let mut body = verify_body(&modules, "", &verify_json_path(project_path, &id), &evidence_dir(project_path, &id));
    body.push_str(&format!("\n這是定時觸發的驗收。額外指示：\n{}\n", instruction.trim()));
    sqlx::query("UPDATE tasks SET body = ? WHERE id = ?").bind(&body).bind(&id).execute(pool).await?;
    Ok(id)
}

/// 挑誰來回答：名下排隊＋執行中的卡最少的 Agent（同數取最早建立）。
pub async fn pick_ask_agent(pool: &SqlitePool, agents: &[AgentRow]) -> Result<Option<AgentRow>, sqlx::Error> {
    let mut best: Option<(i64, &AgentRow)> = None;
    for a in agents {
        let load: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE agent_id = ? AND status IN ('queued', 'running')")
            .bind(&a.id)
            .fetch_one(pool)
            .await?;
        if best.map_or(true, |(l, b)| (load, &a.created_at) < (l, &b.created_at)) {
            best = Some((load, a));
        }
    }
    Ok(best.map(|(_, a)| a.clone()))
}

/// 依「最閒」挑 Coder：queued+running 卡數最少，再比名下 work 卡總數，再比
/// 建立順序。產出規格的 Coder 不參與。`load` 由呼叫端持有，每派一張就 +1，
/// 同一次拆出的多張卡才會平均分散。
fn pick_least_busy<'a>(
    candidates: &[&'a AgentRow],
    load: &HashMap<String, (usize, usize)>,
) -> Option<&'a AgentRow> {
    candidates.iter().copied().min_by(|a, b| {
        let la = load.get(&a.id).copied().unwrap_or((0, 0));
        let lb = load.get(&b.id).copied().unwrap_or((0, 0));
        la.cmp(&lb).then(a.created_at.cmp(&b.created_at)).then(a.id.cmp(&b.id))
    })
}

/// 拆解卡成功：讀 tasks.json，建實作卡並派給最閒的 Coder。沒有可實作的
/// Coder 時建在「計畫中」並回報 Attention。
async fn dispatch_plan(
    pool: &SqlitePool,
    project_path: &Path,
    plan: &TaskRow,
    all_agents: &[AgentRow],
) -> Result<Vec<WorkflowEvent>, sqlx::Error> {
    let mut events = Vec::new();
    let Some(mid) = plan.module_id.as_deref() else { return Ok(events) };
    let Some(module) = store::get_task(pool, mid).await? else { return Ok(events) };
    let plan_text = std::fs::read_to_string(tasks_json_path(project_path, &plan.id)).map_err(|e| e.to_string());
    let interfaces = plan_text.as_deref().ok().and_then(parse_plan_interfaces);
    let tasks = match plan_text.and_then(|t| parse_plan_json(&t)) {
        Ok(t) => t,
        Err(e) => {
            // finalize 已經驗證過；走到這裡代表檔案在中間被動過。不建卡、提醒使用者。
            eprintln!("dispatch_plan {}: {e}", plan.id);
            events.push(WorkflowEvent::Attention { module_id: module.id.clone(), module_title: module.title.clone() });
            return Ok(events);
        }
    };
    let appendix = spec_appendix(&module.project_dir, plan.start_sha.as_deref(), plan.end_sha.as_deref()).await;

    let candidates: Vec<&AgentRow> = all_agents.iter().filter(|a| a.kind == "coder" && !a.produces_spec).collect();
    let current = store::list_tasks(pool).await?;
    let mut load: HashMap<String, (usize, usize)> = HashMap::new();
    for c in &candidates {
        let busy = current
            .iter()
            .filter(|t| t.agent_id.as_deref() == Some(c.id.as_str()) && (t.status == STATUS_QUEUED || t.status == STATUS_RUNNING))
            .count();
        let total = current
            .iter()
            .filter(|t| t.agent_id.as_deref() == Some(c.id.as_str()) && t.card_kind == KIND_WORK)
            .count();
        load.insert(c.id.clone(), (busy, total));
    }

    // 第 i 個任務建出來的卡 id：相依的索引靠它換成 id。
    let mut created: Vec<String> = Vec::new();
    for t in tasks {
        let contract = interfaces.as_deref().map(|i| format!("\n\n## 介面約定（各任務共同遵守，不要自行更改）\n{i}")).unwrap_or_default();
        let body = format!(
            "{}{contract}\n\n（這是從規格「{}」拆出來的任務；規格文件也一併附在下面。）{}",
            t.body, module.title, appendix
        );
        let deps: Vec<&String> = t.depends_on.iter().filter_map(|&i| created.get(i)).collect();
        let depends_on = (!deps.is_empty()).then(|| serde_json::to_string(&deps).unwrap_or_default());
        // 有沒有相依都照忙碌程度分：前置在別人手上的卡，會等前置審過、開工前合併進來
        // （`blocked_cards`、`scheduler::premerge_prerequisites`）。若把相依的卡集中給前置的
        // 擁有者，共同的地基（例如專案骨架）會把所有卡都吸到同一人身上（實機踩過）。
        let pick = pick_least_busy(&candidates, &load);
        match pick {
            Some(coder) => {
                let id = insert_card(
                    pool,
                    &NewCard {
                        title: &t.title,
                        body: &body,
                        project_dir: &coder.project_dir,
                        agent_id: &coder.id,
                        card_kind: KIND_WORK,
                        module_id: None,
                        review_of: None,
                        start_sha: None,
                        end_sha: None,
                        sort_order: queued_tail(pool).await?,
                        from_spec: Some(&module.id),
                    },
                )
                .await?;
                sqlx::query("UPDATE tasks SET depends_on = ? WHERE id = ?").bind(&depends_on).bind(&id).execute(pool).await?;
                let e = load.entry(coder.id.clone()).or_insert((0, 0));
                e.0 += 1;
                e.1 += 1;
                created.push(id);
            }
            None => {
                let id = store::create_task(pool, &t.title, &body, &module.project_dir, true, false).await?;
                sqlx::query("UPDATE tasks SET from_spec = ?, depends_on = ? WHERE id = ?")
                    .bind(&module.id)
                    .bind(&depends_on)
                    .bind(&id)
                    .execute(pool)
                    .await?;
                created.push(id);
            }
        }
    }
    if candidates.is_empty() {
        events.push(WorkflowEvent::Attention { module_id: module.id.clone(), module_title: module.title.clone() });
    }
    Ok(events)
}

/// 卡片的前置（`depends_on`）。沒有或格式壞掉都當作沒有。
pub fn deps_of(card: &TaskRow) -> Vec<String> {
    card.depends_on.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
}

/// 還不能開工的 queued 卡：有別位工程師的前置還沒通過審查（含手動放行）。
/// 同一位工程師的前置不擋——佇列順序本來就保證前置先做。找不到的前置（被刪、
/// 被封存）不擋。另外，等使用者選擇修正方式的修正卡也擋住。
pub async fn blocked_cards(pool: &SqlitePool) -> Result<HashSet<String>, sqlx::Error> {
    let tasks = store::list_tasks(pool).await?;
    let has_reviewer = agents::list_agents(pool).await?.iter().any(|a| a.kind == "reviewer");
    let by_id: HashMap<&str, &TaskRow> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut out = HashSet::new();
    for t in tasks.iter().filter(|t| t.status == STATUS_QUEUED && t.depends_on.is_some()) {
        let waiting = deps_of(t).iter().filter_map(|d| by_id.get(d.as_str())).any(|d| {
            if d.agent_id == t.agent_id {
                return false;
            }
            let chain: Vec<TaskRow> = tasks.iter().filter(|c| c.module_id.as_deref() == Some(d.id.as_str())).cloned().collect();
            module_state(d, &chain, has_reviewer) != ModuleState::Passed
        });
        if waiting {
            out.insert(t.id.clone());
        }
    }
    // 互動卡被退回、等使用者選「新開／接回」的修正卡（見 fix_choice）。
    let pending = crate::tasks::fix_choice::pending_fix_ids(pool).await?;
    for t in tasks.iter().filter(|t| t.status == STATUS_QUEUED && pending.contains(&t.id)) {
        out.insert(t.id.clone());
    }
    Ok(out)
}

/// 一個模組審過的版本：最後一張通過的審查卡審的版本；沒有審查（沒有 Reviewer、
/// 手動放行）就用模組鏈上最後一張成功的 work/fix 卡的產出。
fn approved_sha(module: &TaskRow, chain: &[TaskRow]) -> Option<String> {
    let latest = |it: &mut dyn Iterator<Item = &TaskRow>| it.max_by_key(|c| c.finished_at.unwrap_or(0)).and_then(|c| c.end_sha.clone());
    latest(&mut chain.iter().filter(|c| c.card_kind == KIND_REVIEW && c.verdict.as_deref() == Some("pass"))).or_else(|| {
        latest(&mut std::iter::once(module).chain(chain.iter()).filter(|c| {
            (c.card_kind == KIND_WORK || c.card_kind == KIND_FIX) && c.outcome.as_deref() == Some("success")
        }))
    })
}

/// 開工前要合進來的前置：別位工程師的前置，各取審過的版本。
/// 回傳 (前置卡 id, 標題, 版本)，依 `depends_on` 的順序。
pub async fn premerge_plan(pool: &SqlitePool, card: &TaskRow) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    let deps = deps_of(card);
    if deps.is_empty() {
        return Ok(Vec::new());
    }
    let tasks = store::list_tasks(pool).await?;
    let mut out = Vec::new();
    for dep in deps {
        let Some(d) = tasks.iter().find(|t| t.id == dep) else { continue };
        if d.agent_id == card.agent_id {
            continue;
        }
        let chain: Vec<TaskRow> = tasks.iter().filter(|c| c.module_id.as_deref() == Some(d.id.as_str())).cloned().collect();
        if let Some(sha) = approved_sha(d, &chain) {
            out.push((d.id.clone(), d.title.clone(), sha));
        }
    }
    Ok(out)
}

/// 閒著的工程師接走別人還沒開始的實作卡。拆解當下才分派，之後才加入（或先做完）
/// 的工程師原本只能乾等——實機上 17 張全堆在一位工程師身上。
///
/// - 只搬「規格拆出來」（`from_spec`）且還在排隊的 work 卡：使用者手動指派的
///   模組代表明確意圖，不動。
/// - 只搬前置都已通過審查的卡（或前置本來就是接手者自己的）：接過去馬上能開工，
///   開工前會把前置合併進來。被別張卡依賴也可以搬——依賴它的卡會改成等它審過。
/// - 接手者：沒暫停、不產出規格、手上沒有 queued/running 卡的工程師。
/// - 來源：手上 queued+running 最多、且至少 2 張的工程師（只剩一張又閒著就讓他自己做）。
///   搬它佇列裡最前面那張，盡量維持拆解時的先後順序。
///
/// 回傳搬了幾張。每個接手者一輪最多接一張。
pub async fn rebalance_idle_coders(pool: &SqlitePool) -> Result<usize, sqlx::Error> {
    let coders: Vec<AgentRow> = agents::list_agents(pool)
        .await?
        .into_iter()
        .filter(|a| a.kind == "coder" && !a.produces_spec)
        .collect();
    if coders.len() < 2 {
        return Ok(0);
    }
    let paused: HashSet<String> = agents::paused_agent_ids(pool).await?.into_iter().collect();
    let has_reviewer = agents::list_agents(pool).await?.iter().any(|a| a.kind == "reviewer");
    let mut tasks = store::list_tasks(pool).await?;
    let active = |tasks: &[TaskRow], id: &str| {
        tasks
            .iter()
            .filter(|t| t.agent_id.as_deref() == Some(id) && (t.status == STATUS_QUEUED || t.status == STATUS_RUNNING))
            .count()
    };
    let mut moved = 0;
    for thief in coders.iter().filter(|a| !paused.contains(&a.id)) {
        if active(&tasks, &thief.id) > 0 {
            continue;
        }
        let Some(victim) = coders
            .iter()
            .filter(|v| v.id != thief.id && active(&tasks, &v.id) >= 2)
            .max_by_key(|v| active(&tasks, &v.id))
        else {
            continue;
        };
        let mut queue: Vec<&TaskRow> = tasks
            .iter()
            .filter(|t| t.agent_id.as_deref() == Some(victim.id.as_str()) && t.status == STATUS_QUEUED)
            .collect();
        queue.sort_by(|a, b| a.sort_order.partial_cmp(&b.sort_order).unwrap_or(std::cmp::Ordering::Equal));
        // 原主人還沒開跑時，隊首是它下一張就要做的，留給它。
        let victim_running = tasks
            .iter()
            .any(|t| t.agent_id.as_deref() == Some(victim.id.as_str()) && t.status == STATUS_RUNNING);
        let ready = |t: &TaskRow| {
            deps_of(t).iter().all(|d| match tasks.iter().find(|x| &x.id == d) {
                None => true,
                Some(dep) if dep.agent_id.as_deref() == Some(thief.id.as_str()) => true,
                Some(dep) => {
                    let chain: Vec<TaskRow> =
                        tasks.iter().filter(|c| c.module_id.as_deref() == Some(dep.id.as_str())).cloned().collect();
                    module_state(dep, &chain, has_reviewer) == ModuleState::Passed
                }
            })
        };
        let Some(card) = queue
            .into_iter()
            .skip(if victim_running { 0 } else { 1 })
            .find(|t| t.card_kind == KIND_WORK && t.from_spec.is_some() && ready(t))
        else {
            continue;
        };
        let card_id = card.id.clone();
        // 條件式更新：排程器可能剛好在這之間把它認領走。
        let done = sqlx::query(
            "UPDATE tasks SET agent_id = ?, project_dir = ?, assigned_from = ?, assigned_at = ?
             WHERE id = ? AND status = 'queued' AND agent_id = ?",
        )
        .bind(&thief.id)
        .bind(&thief.project_dir)
        .bind(&victim.id)
        .bind(store::now_secs())
        .bind(&card_id)
        .bind(&victim.id)
        .execute(pool)
        .await?
        .rows_affected();
        if done == 1 {
            moved += 1;
            if let Some(t) = tasks.iter_mut().find(|t| t.id == card_id) {
                t.agent_id = Some(thief.id.clone());
                t.project_dir = thief.project_dir.clone();
            }
        }
    }
    Ok(moved)
}

async fn queued_tail(pool: &SqlitePool) -> Result<f64, sqlx::Error> {
    sqlx::query_scalar("SELECT CAST(COALESCE(MAX(sort_order), 0) + 1 AS REAL) FROM tasks WHERE status = 'queued'")
        .fetch_one(pool)
        .await
}

fn find_kind<'a>(all: &'a [AgentRow], kind: &str) -> Option<&'a AgentRow> {
    all.iter().find(|a| a.kind == kind)
}

/// 這張卡的改動（`start_sha..end_sha`）是不是超過快速路徑的上限。查不到就當作沒超過。
async fn fast_too_big(card: &TaskRow) -> bool {
    let (Some(from), Some(to)) = (card.start_sha.as_deref(), card.end_sha.as_deref()) else { return false };
    let git = crate::vcs::git::GitClient::new(card.project_dir.clone(), None);
    git.changed_file_count(from, to).await.is_ok_and(|n| n > FAST_MAX_FILES)
}

/// 一張 Agent 卡片結案（`finish_task` 之後）時呼叫：建立後續卡片。
/// `<專案>/tasks/<verify_id>/verify.json`——驗收者寫判定的位置。
pub fn verify_json_path(project_path: &Path, verify_id: &str) -> std::path::PathBuf {
    crate::tasks::task_dir(project_path, verify_id).join("verify.json")
}

/// `<專案>/tasks/<verify_id>/evidence`——截圖等證據。也是 Playwright MCP 的
/// `--output-dir`：它只准寫工作目錄與這個資料夾（實測）。
pub fn evidence_dir(project_path: &Path, verify_id: &str) -> std::path::PathBuf {
    crate::tasks::task_dir(project_path, verify_id).join("evidence")
}

/// verify.json 的一條驗收條件。`status`：pass／fail／manual（無法自動驗證）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct VerifyItem {
    pub criterion: String,
    pub status: String,
    #[serde(default)]
    pub module_id: Option<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub steps: Option<String>,
    #[serde(default)]
    pub expected: Option<String>,
    #[serde(default)]
    pub actual: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct VerifyReport {
    pub verdict: String,
    #[serde(default)]
    pub project_type: Option<String>,
    #[serde(default)]
    pub items: Vec<VerifyItem>,
    #[serde(default)]
    pub notes: Option<String>,
}

/// 解析 verify.json。有任何 `fail` 項就是 `fail`，不管它自己寫什麼。
pub fn parse_verify_json(text: &str) -> Result<VerifyReport, String> {
    let mut v: VerifyReport = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if !matches!(v.verdict.as_str(), "pass" | "fail") {
        return Err(format!("verdict 必須是 pass 或 fail，收到 {}", v.verdict));
    }
    if let Some(bad) = v.items.iter().find(|i| !matches!(i.status.as_str(), "pass" | "fail" | "manual")) {
        return Err(format!("status 必須是 pass、fail 或 manual，收到 {}", bad.status));
    }
    if v.items.iter().any(|i| i.status == "fail") {
        v.verdict = "fail".into();
    }
    Ok(v)
}

/// 驗收報告沒有涵蓋到的模組（標題）。涵蓋 = 至少有一條 `module_id` 指向它的條目；
/// `manual` 也算——那是驗收者明講「這條沒驗」並寫了原因，不是默默漏掉。
/// 模組清單跟驗收卡提示裡列給驗收者的是同一份（`coder_modules`）。
pub async fn uncovered_modules(pool: &SqlitePool, report: &VerifyReport) -> Result<Vec<String>, sqlx::Error> {
    let all_agents = agents::list_agents(pool).await?;
    let tasks = store::list_tasks(pool).await?;
    let covered: HashSet<&str> = report.items.iter().filter_map(|i| i.module_id.as_deref()).collect();
    Ok(coder_modules(&all_agents, &tasks)
        .into_iter()
        .filter(|m| !covered.contains(m.id.as_str()))
        .map(|m| m.title.clone())
        .collect())
}

/// 條目的 `module_id` 不是任何模組的 id 時，盡量對回正確的模組：驗收者偶爾會對少數模組自己編 id
/// （實機：七個模組裡兩個填了 `…-module-id-placeholder`），報告其實都通過，卻被判「沒涵蓋」連續三輪。
/// 依序試：id 前綴（至少 6 碼、只對到一個模組）、條目文字裡提到的檔名（取自模組標題，只對到一個模組）。
/// 有歧義或沒線索就維持原樣——猜錯比不猜更糟（會把別的模組算成已驗收）。回傳修正了幾條。
pub fn repair_ids(report: &mut VerifyReport, modules: &[&TaskRow]) -> usize {
    let ids: HashSet<&str> = modules.iter().map(|m| m.id.as_str()).collect();
    // 模組標題裡長得像檔名的字（convert.js、errors.js…）。
    let files: Vec<(&TaskRow, Vec<String>)> = modules
        .iter()
        .map(|m| {
            let toks = m
                .title
                .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')))
                .filter(|t| t.len() > 2 && t.contains('.') && !t.starts_with('.') && !t.ends_with('.'))
                .map(|t| t.to_ascii_lowercase())
                .collect();
            (*m, toks)
        })
        .collect();
    let unique = |mut hits: Vec<&TaskRow>| (hits.len() == 1).then(|| hits.remove(0).id.clone());
    let mut fixed = 0;
    for item in &mut report.items {
        let Some(given) = item.module_id.as_deref() else { continue };
        if ids.contains(given) {
            continue;
        }
        let given_lc = given.to_ascii_lowercase();
        let by_prefix = (given_lc.len() >= 6)
            .then(|| unique(modules.iter().copied().filter(|m| m.id.to_ascii_lowercase().starts_with(&given_lc)).collect()))
            .flatten();
        let text = format!("{given_lc} {}", item.criterion.to_ascii_lowercase());
        let found = by_prefix.or_else(|| {
            unique(files.iter().filter(|(_, toks)| toks.iter().any(|t| text.contains(t.as_str()))).map(|(m, _)| *m).collect())
        });
        if let Some(id) = found {
            item.module_id = Some(id);
            fixed += 1;
        }
    }
    fixed
}

/// `repair_ids` 用目前專案的工程師模組。
pub async fn repair_module_ids(pool: &SqlitePool, report: &mut VerifyReport) -> Result<usize, sqlx::Error> {
    let all_agents = agents::list_agents(pool).await?;
    let tasks = store::list_tasks(pool).await?;
    Ok(repair_ids(report, &coder_modules(&all_agents, &tasks)))
}

/// 標成 `pass` 卻沒附任何證據（截圖、指令輸出）的條件。沒有證據就無從分辨是真的驗過，還是只讀了程式碼就說通過；
/// `manual`（明講沒驗並寫了原因）與 `fail`（有重現步驟）不要求證據。
pub fn unproven_items(report: &VerifyReport) -> Vec<String> {
    report
        .items
        .iter()
        .filter(|i| i.status == "pass" && i.evidence.iter().all(|e| e.trim().is_empty()))
        .map(|i| i.criterion.clone())
        .collect()
}

/// 驗收卡最後的判定。報告說 `pass` 但有模組根本沒被驗到（實機：12 個模組只驗了 1 個文件模組就「通過」），
/// 不能當成通過——改成 `attention`（需要使用者處理：重跑驗收，或看過報告後自己放行）。
/// 已經是 `fail` 的照原本的退回流程走；`reasons` 只放沒通過的條件。
pub fn verify_verdict(report: &VerifyReport, uncovered: &[String], unproven: &[String]) -> ReviewVerdict {
    if report.verdict == "pass" && (!uncovered.is_empty() || !unproven.is_empty()) {
        let mut reasons = Vec::new();
        if !uncovered.is_empty() {
            reasons.push(format!("驗收報告沒有涵蓋這些模組（{} 個）：{}", uncovered.len(), uncovered.join("、")));
        }
        if !unproven.is_empty() {
            reasons.push(format!("這些條件標成通過卻沒有附證據（{} 條）：{}", unproven.len(), unproven.join("、")));
        }
        return ReviewVerdict { verdict: "attention".into(), reasons, provides: None };
    }
    ReviewVerdict {
        verdict: report.verdict.clone(),
        reasons: report.items.iter().filter(|i| i.status == "fail").map(|i| i.criterion.clone()).collect(),
        provides: None,
    }
}

fn take_chars(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push_str("…（略）");
    }
    out
}

/// 驗收卡的提示。可用的埠在派工時才附上（那時才知道哪些埠空著）。
pub fn verify_body(modules: &[&TaskRow], spec_text: &str, json_path: &Path, evidence: &Path) -> String {
    let mut s = String::from(
        "你是驗收者。目前目錄是各工程師的成果合併之後的版本。請確認它真的能用：\
         實際建置、執行、操作，照驗收條件逐條確認。\n\
         - 不要修改、commit 或 push 任何檔案；安裝相依套件、建置產生的檔案沒關係。\n\
         - 你只做判定，不修 bug。\n\n模組清單（module_id 要把方括號裡的 id 原樣整串貼上，不要縮短、不要自己編；不屬於任何一個模組的整合類條目就省略 module_id）：\n",
    );
    for m in modules {
        s.push_str(&format!("- [{}] {}\n  需求：{}\n", m.id, m.title, take_chars(&m.body, 2000).replace('\n', "\n  ")));
    }
    if !spec_text.trim().is_empty() {
        s.push_str(&format!("\n規格全文（照裡面的驗收條件逐條驗）：\n{spec_text}\n"));
    } else {
        s.push_str("\n沒有規格：請依各模組需求自己列出驗收條件，每條都要驗。\n");
    }
    s.push_str(&format!(
        "\n先判斷專案類型，照下面的方式驗：\n\
         - 網頁前端：啟動開發伺服器，用瀏覽器工具（mcp__playwright__ 開頭的工具）照驗收條件實際點擊、輸入、換頁；\
         用 browser_console_messages 檢查主控台錯誤；每條條件用 browser_take_screenshot 截圖。\n\
         - 後端 API：啟動服務，實際呼叫端點，檢查狀態碼與回應內容。\n\
         - 全端：前後端都啟動，從瀏覽器操作，確認資料存進後端、重新整理後讀得回來。\n\
         - 命令列工具：實際執行各種參數，檢查輸出與結束碼。\n\
         - 函式庫：跑測試，再寫一小段程式實際呼叫公開介面（寫在目前目錄以外的暫存位置）。\n\
         - Electron：用瀏覽器工具操作。\n\
         - 其他桌面或手機 App（原生、Tauri、iOS、Android）：只做建置、測試、啟動不當掉；\
         需要操作畫面的條件標成 manual。\n\
         \n專案自己有測試就一定要跑。\n\
         \n不管規格有沒有寫，都要先驗證專案的主要入口能用：網頁就打開根網址（首頁），確認畫面有內容、沒有跳錯誤頁、主控台沒有錯誤；\
         後端就呼叫一個最基本的端點；命令列工具就執行一次最基本的指令。這一項用 criterion「主要入口可用」寫進 items（省略 module_id），\
         入口打不開就是 fail，不管其他條件過了幾條。\n\
         \n截圖一律存成這個資料夾底下的絕對路徑：{evidence}（例如 {evidence}/start.png）。存到別的地方會被拒絕。\n\
         伺服器只能用下面「可用的埠」，驗收結束前把你啟動的伺服器、瀏覽器都關掉（browser_close）。\n\
         瀏覽器工具回報瀏覽器沒有安裝（not installed／not found）時，先執行 `{install}` 再重試一次（第一次要下載約 100MB）。\n\
         瀏覽器工具或其他工具還是不能用時，把需要它的條件標成 manual 並寫原因，不能當成通過。\n\
         \n完成後把結果寫成 JSON 檔到：{json}\n\
         格式：\n\
         {{\"verdict\": \"pass\" 或 \"fail\", \"project_type\": \"web\", \"items\": [\
         {{\"criterion\": \"驗收條件\", \"status\": \"pass\" 或 \"fail\" 或 \"manual\", \
         \"module_id\": \"這條屬於哪個模組的 id（跨模組的全域條件才省略）\", \
         \"evidence\": [\"evidence/start.png\", \"指令輸出摘要\"], \
         \"steps\": \"重現步驟（fail 必填）\", \"expected\": \"預期\", \"actual\": \"實際\", \
         \"notes\": \"manual 的原因或其他說明\"}}], \"notes\": \"其他觀察\"}}\n\
         任何一條 fail，verdict 就是 fail。manual 不算失敗，但一定要寫原因。\
         evidence 裡的檔案路徑寫成相對於 {dir} 的路徑。\n\
         \n上面清單裡的每個模組都至少要有一條 items（通過的也要寫，用 module_id 標明是哪個模組）；\
         實在驗不了的模組也要寫一條 status 為 manual 的並說明原因。漏掉任何一個模組，這次驗收會被判成「需處理」，不會算通過。\n\
         \n每一條 status 為 pass 的都必須附證據（evidence）：截圖路徑，或實際跑過的指令與輸出摘要、回應內容。\
         沒有證據的 pass 視為沒驗，同樣會被判成「需處理」並要求重驗；只讀程式碼不算驗過。\n",
        evidence = evidence.display(),
        install = crate::tasks::ask::BROWSER_INSTALL,
        json = json_path.display(),
        dir = json_path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
    ));
    s
}

/// 證據圖片單張上限：再大就不放進報告（多半是全頁長截圖）。
const EVIDENCE_IMAGE_MAX: u64 = 5 * 1024 * 1024;

/// 驗收報告要顯示的圖片：evidence 裡的 png/jpg，路徑相對於驗收卡資料夾 → data URL。
/// 只收真的在卡片資料夾裡面的檔案（`../` 跳出去的不收）。
pub fn evidence_images(task_dir: &Path, report: &VerifyReport) -> HashMap<String, String> {
    use base64::Engine;
    let Ok(root) = task_dir.canonicalize() else { return HashMap::new() };
    let mut out = HashMap::new();
    for e in report.items.iter().flat_map(|i| i.evidence.iter()) {
        let lower = e.to_ascii_lowercase();
        let mime = if lower.ends_with(".png") {
            "image/png"
        } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            "image/jpeg"
        } else {
            continue;
        };
        let Ok(path) = task_dir.join(e).canonicalize() else { continue };
        if !path.starts_with(&root) || std::fs::metadata(&path).map_or(true, |m| m.len() > EVIDENCE_IMAGE_MAX) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            out.insert(e.clone(), format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)));
        }
    }
    out
}

/// 驗收退回的修正卡內文。證據路徑相對於驗收卡資料夾，改寫成相對於專案資料夾。
pub fn verify_fix_body(module: &TaskRow, items: &[&VerifyItem], verify_id: &str, round: usize) -> String {
    let mut s = format!(
        "驗收沒有通過，請修正模組「{title}」（驗收退回第 {round} 輪，最多 {max} 輪）。\n驗收發現的問題：\n",
        title = module.title,
        max = MAX_FIX_ROUNDS,
    );
    for i in items {
        s.push_str(&format!("\n- 條件：{}\n", i.criterion));
        if let Some(v) = &i.steps {
            s.push_str(&format!("  重現步驟：{}\n", v.replace('\n', "\n  ")));
        }
        if let Some(v) = &i.expected {
            s.push_str(&format!("  預期：{v}\n"));
        }
        if let Some(v) = &i.actual {
            s.push_str(&format!("  實際：{v}\n"));
        }
        for e in &i.evidence {
            s.push_str(&format!("  證據：tasks/{verify_id}/{e}\n"));
        }
        if let Some(v) = &i.notes {
            s.push_str(&format!("  說明：{v}\n"));
        }
    }
    s.push_str(&format!("\n原始需求：\n{}\n", module.body));
    s
}

/// 退回協調者的整合問題：驗收發現、但不屬於任何一個模組的項目。
pub fn integration_fix_body(items: &[VerifyItem], verify_id: &str, round: usize) -> String {
    let mut s = format!(
        "你是協調者。驗收沒有通過（驗收退回第 {round} 輪，最多 {max} 輪），下面這些問題不屬於單一模組，\
         是合併之後的整合問題。請在目前目錄（整合分支）修正並 commit，不要 push。\n驗收發現的問題：\n",
        max = MAX_FIX_ROUNDS,
    );
    for i in items {
        s.push_str(&format!("\n- 條件：{}\n", i.criterion));
        if let Some(v) = &i.steps {
            s.push_str(&format!("  重現步驟：{}\n", v.replace('\n', "\n  ")));
        }
        if let Some(v) = &i.expected {
            s.push_str(&format!("  預期：{v}\n"));
        }
        if let Some(v) = &i.actual {
            s.push_str(&format!("  實際：{v}\n"));
        }
        for e in &i.evidence {
            s.push_str(&format!("  證據：tasks/{verify_id}/{e}\n"));
        }
        if let Some(v) = &i.notes {
            s.push_str(&format!("  說明：{v}\n"));
        }
    }
    s
}

pub async fn after_card_finished(
    pool: &SqlitePool,
    project_path: &Path,
    task_id: &str,
) -> Result<Vec<WorkflowEvent>, sqlx::Error> {
    after_card_finished_with_root(pool, project_path, task_id, crate::tasks::session_log::claude_projects_root().as_deref()).await
}

/// `projects_root` 是 Claude 放對話檔的地方（`~/.claude/projects`），只用來判斷修正卡能不能
/// 接回原對話；獨立成參數是為了測試不必碰真正的家目錄。
pub async fn after_card_finished_with_root(
    pool: &SqlitePool,
    project_path: &Path,
    task_id: &str,
    projects_root: Option<&Path>,
) -> Result<Vec<WorkflowEvent>, sqlx::Error> {
    let mut events = Vec::new();
    let Some(task) = store::get_task(pool, task_id).await? else {
        return Ok(events);
    };
    if task.agent_id.is_none() || task.status != STATUS_DONE {
        return Ok(events);
    }
    let all_agents = agents::list_agents(pool).await?;
    let success = task.outcome.as_deref() == Some("success");

    match task.card_kind.as_str() {
        KIND_WORK | KIND_FIX if success => {
            let module = if task.card_kind == KIND_FIX {
                match task.module_id.as_deref() {
                    Some(mid) => store::get_task(pool, mid).await?,
                    None => None,
                }
            } else {
                Some(task.clone())
            };
            if let (Some(module), None, Some(orch)) =
                (module.as_ref(), find_kind(&all_agents, "reviewer"), find_kind(&all_agents, "orchestrator"))
            {
                // 沒有 Reviewer：規格做完直接交給 Orchestrator 拆解。
                if module.is_spec {
                    create_plan_card(pool, project_path, module, orch, &all_agents, task.start_sha.as_deref(), task.end_sha.as_deref())
                        .await?;
                }
            }
            // 快速路徑的模組跳過審查；但改動超過上限就不是小修改，補走正常審查。
            let module = match module {
                Some(m) if m.fast && fast_too_big(&task).await => {
                    sqlx::query("UPDATE tasks SET fast = 0 WHERE id = ?").bind(&m.id).execute(pool).await?;
                    Some(TaskRow { fast: false, ..m })
                }
                other => other,
            };
            if let (Some(module), Some(reviewer)) =
                (module.filter(|m| !m.fast), find_kind(&all_agents, "reviewer"))
            {
                // 上一輪的審查意見只在「審查退回」後才有；驗收退回的修正卡接在通過的
                // 審查後面，那張的意見不是這次要修的東西（要修的寫在修正卡內文）。
                let previous = match task.review_of.as_deref() {
                    Some(rid) => store::get_task(pool, rid).await?.filter(|r| r.verdict.as_deref() == Some("fail")),
                    None => None,
                };
                // 先插入拿到 id，才知道 review.json 放哪；body 隨後補上。
                let title = review_title(&module, task.card_kind == KIND_FIX);
                let id = insert_card(
                    pool,
                    &NewCard {
                        title: &title,
                        body: "",
                        project_dir: &module.project_dir,
                        agent_id: &reviewer.id,
                        card_kind: KIND_REVIEW,
                        module_id: Some(&module.id),
                        review_of: Some(&task.id),
                        start_sha: task.start_sha.as_deref(),
                        end_sha: task.end_sha.as_deref(),
                        sort_order: queued_tail(pool).await?,
                        from_spec: None,
                    },
                )
                .await?;
                let body = review_body(&module, &task, &review_json_path(project_path, &id), previous.as_ref());
                sqlx::query("UPDATE tasks SET body = ? WHERE id = ?").bind(&body).bind(&id).execute(pool).await?;
            }
        }
        KIND_REVIEW if success && task.verdict.as_deref() == Some("pass") => {
            let module = match task.module_id.as_deref() {
                Some(mid) => store::get_task(pool, mid).await?,
                None => None,
            };
            if let (Some(module), Some(orch)) = (module, find_kind(&all_agents, "orchestrator")) {
                if module.is_spec && !module.module_override {
                    create_plan_card(pool, project_path, &module, orch, &all_agents, task.start_sha.as_deref(), task.end_sha.as_deref())
                        .await?;
                }
            }
        }
        KIND_PLAN if success => {
            events.extend(dispatch_plan(pool, project_path, &task, &all_agents).await?);
        }
        KIND_MERGE if success => match find_kind(&all_agents, "verifier") {
            // 有驗收者：驗收通過才更新程式庫（見 on_verify_passed）。
            Some(verifier) => {
                create_verify_card(pool, project_path, &task, verifier, &[]).await?;
            }
            None => {
                let verdict = fast_forward_repo(&task.project_dir, project_path, task.end_sha.as_deref()).await;
                sqlx::query("UPDATE tasks SET verdict = ? WHERE id = ?").bind(verdict).bind(&task.id).execute(pool).await?;
            }
        },
        KIND_VERIFY if success && task.verdict.as_deref() == Some("pass") => {
            on_verify_passed(pool, project_path, &task).await?;
        }
        KIND_VERIFY if success && task.verdict.as_deref() == Some("fail") => {
            events.extend(on_verify_failed(pool, project_path, &task).await?);
        }
        KIND_VERIFY if success && task.verdict.as_deref() == Some("attention") => {
            events.extend(on_verify_incomplete(pool, project_path, &task).await?);
        }
        KIND_REVIEW if success && task.verdict.as_deref() == Some("fail") => {
            let Some(mid) = task.module_id.as_deref() else { return Ok(events) };
            let Some(module) = store::get_task(pool, mid).await? else { return Ok(events) };
            let fails: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM tasks WHERE module_id = ? AND card_kind = 'review' AND verdict = 'fail'",
            )
            .bind(mid)
            .fetch_one(pool)
            .await?;
            let fails = fails as usize;
            if fails > MAX_FIX_ROUNDS {
                events.push(WorkflowEvent::Attention { module_id: module.id.clone(), module_title: module.title.clone() });
            } else if let Some(coder) = module.agent_id.as_deref() {
                let order = match agents::first_queued_order(pool, coder).await? {
                    Some(first) => first - 1.0,
                    None => queued_tail(pool).await?,
                };
                let title = format!("修正：{}（第 {fails} 輪）", module.title);
                let body = fix_body(&module, &task, fails);
                let fix_id = insert_card(
                    pool,
                    &NewCard {
                        title: &title,
                        body: &body,
                        project_dir: &module.project_dir,
                        agent_id: coder,
                        card_kind: KIND_FIX,
                        module_id: Some(&module.id),
                        review_of: Some(&task.id),
                        start_sha: None,
                        end_sha: None,
                        sort_order: order,
                        from_spec: None,
                    },
                )
                .await?;
                apply_fix_decision(pool, &module, &fix_id, fails, projects_root).await?;
            }
        }
        _ => {}
    }

    maybe_enqueue_merge(pool).await?;
    Ok(events)
}

/// 互動卡的模組被退回：依使用者記過的選擇決定修正卡怎麼建（見 `fix_choice`）。
/// 自動卡的模組、記的是新開，什麼都不做（修正卡維持自動、非互動、新對話）。
async fn apply_fix_decision(
    pool: &SqlitePool,
    module: &TaskRow,
    fix_id: &str,
    fails: usize,
    projects_root: Option<&Path>,
) -> Result<(), sqlx::Error> {
    use crate::tasks::fix_choice;
    let mode = fix_choice::get(pool, &module.id).await?.and_then(|r| r.mode);
    match fix_choice::decide(module.interactive, mode.as_deref(), fails) {
        fix_choice::Decision::Fresh => {}
        fix_choice::Decision::Ask => fix_choice::set_pending(pool, &module.id, Some(fix_id)).await?,
        fix_choice::Decision::Resume => {
            let tasks = store::list_tasks(pool).await?;
            // 接不回（對話檔被清掉）就退回新開：卡不能因為記住的選擇做不到而卡死不派工。
            if let Some(sid) = fix_choice::resume_session_id(&tasks, &module.id).filter(|s| fix_choice::session_resumable(projects_root, s)) {
                sqlx::query("UPDATE tasks SET interactive = 1, session_id = ? WHERE id = ?").bind(&sid).bind(fix_id).execute(pool).await?;
                fix_choice::set_resume_fix(pool, &module.id, fix_id).await?;
            }
        }
    }
    Ok(())
}

/// 專案裡指派給工程師的模組（work 卡）。
fn coder_modules<'a>(all_agents: &[AgentRow], tasks: &'a [TaskRow]) -> Vec<&'a TaskRow> {
    let coders: HashSet<&str> = all_agents.iter().filter(|a| a.kind == "coder").map(|a| a.id.as_str()).collect();
    tasks
        .iter()
        .filter(|t| t.card_kind == KIND_WORK && t.agent_id.as_deref().is_some_and(|a| coders.contains(a)))
        .collect()
}

/// 合併成功後替驗收者建一張驗收卡；受驗版本 = 合併結果。
async fn create_verify_card(
    pool: &SqlitePool,
    project_path: &Path,
    merge: &TaskRow,
    verifier: &AgentRow,
    gaps: &[String],
) -> Result<String, sqlx::Error> {
    let all_agents = agents::list_agents(pool).await?;
    let tasks = store::list_tasks(pool).await?;
    let modules = coder_modules(&all_agents, &tasks);
    let mut spec = String::new();
    for m in modules.iter().filter(|m| m.is_spec) {
        spec.push_str(&spec_appendix(&m.project_dir, m.start_sha.as_deref(), m.end_sha.as_deref()).await);
    }
    let id = insert_card(
        pool,
        &NewCard {
            title: "驗收：合併結果",
            body: "",
            project_dir: &merge.project_dir,
            agent_id: &verifier.id,
            card_kind: KIND_VERIFY,
            module_id: None,
            review_of: Some(&merge.id),
            start_sha: merge.start_sha.as_deref(),
            end_sha: merge.end_sha.as_deref(),
            sort_order: queued_tail(pool).await?,
            from_spec: None,
        },
    )
    .await?;
    let mut body = verify_body(&modules, &spec, &verify_json_path(project_path, &id), &evidence_dir(project_path, &id));
    if !gaps.is_empty() {
        body.push_str("\n上一次驗收沒有做完，這次請補齊（其他已驗過的也要重新寫進報告）：\n");
        for g in gaps {
            body.push_str(&format!("- {g}\n"));
        }
    }
    sqlx::query("UPDATE tasks SET title = ?, body = ? WHERE id = ?")
        .bind(if gaps.is_empty() { "驗收：合併結果" } else { "驗收：補驗上次的缺漏" })
        .bind(&body)
        .bind(&id)
        .execute(pool)
        .await?;
    Ok(id)
}

/// 驗收通過（或使用者放行）：程式庫快轉到受驗版本，結果記在受驗的合併卡上。
async fn on_verify_passed(pool: &SqlitePool, project_path: &Path, verify: &TaskRow) -> Result<(), sqlx::Error> {
    let verdict = fast_forward_repo(&verify.project_dir, project_path, verify.end_sha.as_deref()).await;
    if let Some(merge) = verify.review_of.as_deref() {
        sqlx::query("UPDATE tasks SET verdict = ? WHERE id = ?").bind(verdict).bind(merge).execute(pool).await?;
    }
    Ok(())
}

/// 從最近一次通過之後，連續失敗的驗收卡張數（含剛結束的這張）。
async fn verify_fail_streak(pool: &SqlitePool) -> Result<usize, sqlx::Error> {
    let verdicts: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT verdict FROM tasks WHERE card_kind = ? AND status = ? AND verdict IS NOT NULL
         ORDER BY finished_at DESC, rowid DESC",
    )
    .bind(KIND_VERIFY)
    .bind(STATUS_DONE)
    .fetch_all(pool)
    .await?;
    Ok(verdicts.iter().take_while(|v| v.as_deref() != Some("pass")).count())
}

/// 驗收報告說通過、但有漏掉的模組或沒有證據的條件（判成 `attention`）：自動再建一張驗收卡，
/// 內文帶上一次的缺漏請驗收者補齊。連續沒通過超過輪數上限就停下來交給使用者。
async fn on_verify_incomplete(pool: &SqlitePool, project_path: &Path, verify: &TaskRow) -> Result<Vec<WorkflowEvent>, sqlx::Error> {
    let streak = verify_fail_streak(pool).await?;
    let attention = WorkflowEvent::VerifyAttention { verify_id: verify.id.clone(), unowned: 0 };
    if streak > MAX_FIX_ROUNDS {
        return Ok(vec![attention]);
    }
    let all_agents = agents::list_agents(pool).await?;
    let verifier = find_kind(&all_agents, "verifier").filter(|v| v.paused_task_id.is_none());
    let merge = match verify.review_of.as_deref() {
        Some(id) => store::get_task(pool, id).await?,
        None => None,
    };
    match (verifier, merge) {
        (Some(verifier), Some(merge)) => {
            create_verify_card(pool, project_path, &merge, verifier, &reasons_list(verify)).await?;
            Ok(vec![])
        }
        _ => Ok(vec![attention]),
    }
}

/// 驗收沒通過：依模組開修正卡給原工程師。全部都找不到模組的項目是整合問題（合併後才出現的），
/// 退回協調者在整合分支修，修完重新驗收。超過輪數、或協調者不在／暫停中，交給使用者。
async fn on_verify_failed(pool: &SqlitePool, project_path: &Path, verify: &TaskRow) -> Result<Vec<WorkflowEvent>, sqlx::Error> {
    let report = std::fs::read_to_string(verify_json_path(project_path, &verify.id))
        .ok()
        .and_then(|t| parse_verify_json(&t).ok());
    let failed: Vec<VerifyItem> = report.map(|r| r.items.into_iter().filter(|i| i.status == "fail").collect()).unwrap_or_default();
    let all_agents = agents::list_agents(pool).await?;
    let tasks = store::list_tasks(pool).await?;
    let modules = coder_modules(&all_agents, &tasks);

    let mut owned: Vec<(&TaskRow, Vec<&VerifyItem>)> = Vec::new();
    let mut unowned = 0usize;
    for item in &failed {
        match modules.iter().find(|m| Some(m.id.as_str()) == item.module_id.as_deref()) {
            Some(m) => match owned.iter_mut().find(|(o, _)| o.id == m.id) {
                Some((_, items)) => items.push(item),
                None => owned.push((m, vec![item])),
            },
            None => unowned += 1,
        }
    }
    let streak = verify_fail_streak(pool).await?;
    let attention = WorkflowEvent::VerifyAttention { verify_id: verify.id.clone(), unowned };
    let orch = find_kind(&all_agents, "orchestrator").filter(|o| o.paused_task_id.is_none());
    if owned.is_empty() && unowned > 0 && streak <= MAX_FIX_ROUNDS {
        if let Some(orch) = orch {
            // 合併卡做完會自動建新的驗收卡（見 after_card_finished 的 KIND_MERGE），也會過合併防呆。
            let title = format!("修正：合併結果（驗收退回第 {streak} 輪）");
            let body = integration_fix_body(&failed, &verify.id, streak);
            insert_card(
                pool,
                &NewCard {
                    title: &title,
                    body: &body,
                    project_dir: &orch.project_dir,
                    agent_id: &orch.id,
                    card_kind: KIND_MERGE,
                    module_id: None,
                    review_of: None,
                    start_sha: None,
                    end_sha: None,
                    sort_order: queued_tail(pool).await?,
                    from_spec: None,
                },
            )
            .await?;
            return Ok(vec![]);
        }
    }
    if owned.is_empty() || streak > MAX_FIX_ROUNDS {
        sqlx::query("UPDATE tasks SET verdict = 'attention' WHERE id = ?").bind(&verify.id).execute(pool).await?;
        return Ok(vec![attention]);
    }
    for (module, items) in owned {
        let Some(coder) = module.agent_id.as_deref() else { continue };
        let chain: Vec<TaskRow> = tasks.iter().filter(|t| t.module_id.as_deref() == Some(module.id.as_str())).cloned().collect();
        let (path, _) = walk(module, &chain);
        let tip = path.last().map(|t| t.id.clone()).unwrap_or_else(|| module.id.clone());
        let order = match agents::first_queued_order(pool, coder).await? {
            Some(first) => first - 1.0,
            None => queued_tail(pool).await?,
        };
        let title = format!("修正：{}（驗收退回第 {streak} 輪）", module.title);
        let body = verify_fix_body(module, &items, &verify.id, streak);
        insert_card(
            pool,
            &NewCard {
                title: &title,
                body: &body,
                project_dir: &module.project_dir,
                agent_id: coder,
                card_kind: KIND_FIX,
                module_id: Some(&module.id),
                review_of: Some(&tip),
                start_sha: None,
                end_sha: None,
                sort_order: order,
                from_spec: None,
            },
        )
        .await?;
    }
    // 修正完一定要重新合併、重新驗收：修正卡就算沒有新 commit（例如工程師檢查後認為不用改），
    // 分支版本跟上次合併一樣，不忘掉合併紀錄的話就不會再建合併卡，流程停在「驗收退回」。
    if let Some(orch) = orch {
        agents::set_merge_signature(pool, &orch.id, None).await?;
    }
    Ok(if unowned > 0 { vec![attention] } else { vec![] })
}

/// 使用者放行一張沒通過的驗收卡：當成通過，更新程式庫。
pub async fn accept_verification(pool: &SqlitePool, project_path: &Path, verify_id: &str) -> Result<(), sqlx::Error> {
    let task = store::get_task(pool, verify_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    if task.card_kind != KIND_VERIFY || !matches!(task.verdict.as_deref(), Some("fail") | Some("attention")) {
        return Err(sqlx::Error::Protocol("只有沒通過的驗收可以放行".into()));
    }
    sqlx::query("UPDATE tasks SET verdict = 'pass' WHERE id = ?").bind(verify_id).execute(pool).await?;
    on_verify_passed(pool, project_path, &task).await
}

/// 合併卡的 `verdict`：整合分支有沒有合回程式庫目前的分支。不是 `repo_merged`
/// 的值說明為什麼沒有自動合，畫面據此提示使用者按「合併分支」。
pub const REPO_MERGED: &str = "repo_merged";
pub const REPO_DIRTY: &str = "repo_dirty";
pub const REPO_MERGE_IN_PROGRESS: &str = "repo_merge_in_progress";
pub const REPO_DIVERGED: &str = "repo_diverged";

/// 合併卡成功後，把程式庫目前的分支快轉到整合結果（`end_sha`）。
///
/// 只做快轉：程式庫有未提交的改動、停在沒收尾的合併、或分支已經分岔
/// （使用者在程式庫自己 commit 過）都不動，留給使用者按「合併分支」決定。
async fn fast_forward_repo(repo_dir: &str, project_path: &Path, end_sha: Option<&str>) -> &'static str {
    let Some(sha) = end_sha else { return REPO_DIVERGED };
    // 看板專案資料夾在程式庫裡面時別讓它把程式庫弄髒（派工時排除過，但舊的專案、或程式庫是
    // git 最上層的子資料夾時當時沒排到，這裡補一次）。
    if let Err(e) = crate::tasks::repo_check::exclude_inside(Path::new(repo_dir), project_path) {
        eprintln!("exclude board folder: {e}");
    }
    let repo = crate::vcs::git::GitClient::new(repo_dir.to_string(), None);
    if repo.is_merge_in_progress().await {
        return REPO_MERGE_IN_PROGRESS;
    }
    if repo.has_uncommitted_changes().await.unwrap_or(true) {
        return REPO_DIRTY;
    }
    match repo.merge_ff_only(sha).await {
        Ok(()) => REPO_MERGED,
        Err(_) => REPO_DIVERGED,
    }
}

/// 工程師分支目前的版本：最新一張成功的 work／fix 卡的 `end_sha`（沒有就是空字串）。
fn coder_head(tasks: &[TaskRow], coder_id: &str) -> String {
    tasks
        .iter()
        .filter(|t| {
            t.agent_id.as_deref() == Some(coder_id)
                && (t.card_kind == KIND_WORK || t.card_kind == KIND_FIX)
                && t.outcome.as_deref() == Some("success")
        })
        .max_by_key(|t| t.finished_at.unwrap_or(0))
        .and_then(|t| t.end_sha.clone())
        .unwrap_or_default()
}

/// 合併卡做完時：有模組的每位工程師，最新版本是不是都已經在整合分支（`worktree` 的 HEAD）裡。
/// 回傳漏掉的工程師名字，以及這組版本的合併紀錄（`last_merge_signature` 的格式）。
///
/// 不能只信協調者的回報：實際發生過它誤讀 `git merge-base --is-ancestor` 的輸出，以為分支早就合過，
/// 什麼都沒合就回報完成。那組版本接著被 `last_merge_signature` 記成「合過了」，之後修正卡沒有新 commit
/// 時就再也不會建合併卡，整個流程停在驗收退回、畫面上卻看不出原因。
pub async fn unmerged_coders(pool: &SqlitePool, worktree: &Path) -> Result<(Vec<String>, String), sqlx::Error> {
    let all_agents = agents::list_agents(pool).await?;
    let tasks = store::list_tasks(pool).await?;
    let git = crate::vcs::git::GitClient::new(worktree.to_string_lossy().into_owned(), None);
    let mut missing = Vec::new();
    let mut sig_parts = Vec::new();
    for c in all_agents.iter().filter(|a| a.kind == "coder") {
        let has_module = tasks.iter().any(|t| t.card_kind == KIND_WORK && t.agent_id.as_deref() == Some(c.id.as_str()));
        if !has_module {
            continue;
        }
        let head = coder_head(&tasks, &c.id);
        if !head.is_empty() && !git.is_ancestor_of_head(&head).await {
            missing.push(c.name.clone());
        }
        sig_parts.push(format!("{}:{head}", c.id));
    }
    sig_parts.sort();
    Ok((missing, sig_parts.join(";")))
}

/// 所有模組都通過、而且沒有任何 Coder／Reviewer 還在忙時，替 Orchestrator
/// 建一張合併卡。同一組模組版本只建一次（`last_merge_signature`）。
/// 回傳新卡的 id。
pub async fn maybe_enqueue_merge(pool: &SqlitePool) -> Result<Option<String>, sqlx::Error> {
    let all_agents = agents::list_agents(pool).await?;
    let Some(orch) = find_kind(&all_agents, "orchestrator") else { return Ok(None) };
    if orch.paused_task_id.is_some() {
        return Ok(None);
    }
    let tasks = store::list_tasks(pool).await?;
    let busy = |aid: &str| {
        tasks.iter().any(|t| {
            t.agent_id.as_deref() == Some(aid) && (t.status == STATUS_QUEUED || t.status == STATUS_RUNNING)
        })
    };
    if busy(&orch.id) {
        return Ok(None);
    }
    // Coder／Reviewer 手上的卡一定屬於某個還沒通過的模組（work/fix 卡是模組
    // 鏈的一環，review 卡也是），所以下面「每個模組都 Passed」就已經涵蓋了
    // 「沒有人在忙」，不需要另外檢查。
    let coders: Vec<&AgentRow> = all_agents.iter().filter(|a| a.kind == "coder").collect();
    let reviewer = find_kind(&all_agents, "reviewer");
    let coder_ids: HashSet<&str> = coders.iter().map(|c| c.id.as_str()).collect();
    let modules: Vec<&TaskRow> = tasks
        .iter()
        .filter(|t| t.card_kind == KIND_WORK && t.agent_id.as_deref().is_some_and(|a| coder_ids.contains(a)))
        .collect();
    if modules.is_empty() {
        return Ok(None);
    }
    let mut chains: HashMap<&str, Vec<TaskRow>> = HashMap::new();
    for t in &tasks {
        if let Some(mid) = t.module_id.as_deref() {
            chains.entry(mid).or_default().push(t.clone());
        }
    }
    for m in &modules {
        let chain = chains.get(m.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        if module_state(m, chain, reviewer.is_some()) != ModuleState::Passed {
            return Ok(None);
        }
    }

    // signature：每個 Coder 分支目前的 HEAD（最新成功的 work/fix 卡的 end_sha）。
    // 格式要跟 `unmerged_coders` 回傳的一樣（合併卡通過檢查後會用它記回去）。
    let mut entries: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut sig_parts: Vec<String> = Vec::new();
    for c in &coders {
        let mine: Vec<&&TaskRow> = modules.iter().filter(|m| m.agent_id.as_deref() == Some(c.id.as_str())).collect();
        if mine.is_empty() {
            continue;
        }
        let head = coder_head(&tasks, &c.id);
        sig_parts.push(format!("{}:{head}", c.id));
        let branch = c.branch.clone().unwrap_or_else(|| agents::branch_name(&c.id));
        entries.push((c.name.clone(), branch, mine.iter().map(|m| m.title.clone()).collect()));
    }
    sig_parts.sort();
    let signature = sig_parts.join(";");
    if orch.last_merge_signature.as_deref() == Some(signature.as_str()) {
        return Ok(None);
    }
    let body = merge_body(&entries);
    let title = format!("合併 {} 個工程師分支", entries.len());
    let id = insert_card(
        pool,
        &NewCard {
            title: &title,
            body: &body,
            project_dir: &orch.project_dir,
            agent_id: &orch.id,
            card_kind: KIND_MERGE,
            module_id: None,
            review_of: None,
            start_sha: None,
            end_sha: None,
            sort_order: queued_tail(pool).await?,
            from_spec: None,
        },
    )
    .await?;
    sqlx::query("UPDATE agents SET last_merge_signature = ? WHERE id = ?")
        .bind(&signature)
        .bind(&orch.id)
        .execute(pool)
        .await?;
    Ok(Some(id))
}

/// review.json 的內容。`verdict` 只接受 pass／fail。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ReviewVerdict {
    pub verdict: String,
    #[serde(default)]
    pub reasons: Vec<String>,
    /// 通過時審核者寫的交件摘要：這個模組對外提供了什麼。
    #[serde(default)]
    pub provides: Option<String>,
}

/// review.json 的一條分級意見（見 `2026-10-19-agent-review-findings-design.md`）。
#[derive(serde::Deserialize)]
struct Finding {
    severity: String,
    #[serde(default)]
    location: Option<String>,
    issue: String,
}

#[derive(serde::Deserialize)]
struct RawReview {
    #[serde(default)]
    verdict: Option<String>,
    #[serde(default)]
    reasons: Vec<String>,
    #[serde(default)]
    findings: Option<Vec<Finding>>,
    #[serde(default)]
    provides: Option<String>,
}

/// 有 `findings` 時判定由它推導（有 important 就是 fail，不管 verdict 寫什麼），
/// 並轉成帶標籤的 reasons；沒有就是舊格式，verdict 照寫。
pub fn parse_review_json(text: &str) -> Result<ReviewVerdict, String> {
    let raw: RawReview = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let Some(findings) = raw.findings else {
        let verdict = raw.verdict.ok_or("缺少 verdict（或 findings）")?;
        return match verdict.as_str() {
            "pass" | "fail" => Ok(ReviewVerdict { verdict, reasons: raw.reasons, provides: raw.provides }),
            other => Err(format!("verdict 必須是 pass 或 fail，收到 {other}")),
        };
    };
    let mut graded: Vec<(usize, String)> = Vec::new();
    for f in findings {
        let (rank, label) = match f.severity.as_str() {
            "important" => (0, "必修"),
            "nit" => (1, "建議"),
            "pre_existing" => (2, "既有"),
            other => return Err(format!("severity 必須是 important、nit 或 pre_existing，收到 {other}")),
        };
        let issue = f.issue.trim();
        if issue.is_empty() {
            return Err("findings 的 issue 不可空白".into());
        }
        let text = match f.location.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
            Some(loc) => format!("[{label}] {loc}：{issue}"),
            None => format!("[{label}] {issue}"),
        };
        graded.push((rank, text));
    }
    graded.sort_by_key(|(rank, _)| *rank);
    let verdict = if graded.iter().any(|(rank, _)| *rank == 0) { "fail" } else { "pass" };
    let mut reasons: Vec<String> = graded.into_iter().map(|(_, t)| t).collect();
    reasons.extend(raw.reasons);
    Ok(ReviewVerdict { verdict: verdict.into(), reasons, provides: raw.provides })
}

/// 交件摘要的上限（字元）：每張卡的團隊分工都會帶著它。
pub const PROVIDES_LIMIT: usize = 200;

pub async fn set_verdict(pool: &SqlitePool, task_id: &str, v: &ReviewVerdict) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tasks SET verdict = ?, review_reasons = ? WHERE id = ?")
        .bind(&v.verdict)
        .bind(serde_json::to_string(&v.reasons).unwrap_or_else(|_| "[]".into()))
        .bind(task_id)
        .execute(pool)
        .await?;
    // 審查通過：交件摘要記到模組卡上（最後一次通過的為準），團隊分工會附上。
    let provides = v.provides.as_deref().map(str::trim).filter(|p| !p.is_empty());
    if let (true, Some(p)) = (v.verdict == "pass", provides) {
        let p: String = p.chars().take(PROVIDES_LIMIT).collect();
        sqlx::query(
            "UPDATE tasks SET provides = ? WHERE id = (SELECT module_id FROM tasks WHERE id = ? AND card_kind = 'review')",
        )
        .bind(p)
        .bind(task_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// 使用者手動放行一個卡住的模組。只接受 attention／review_failed。
pub async fn override_module(pool: &SqlitePool, module_id: &str) -> Result<(), sqlx::Error> {
    let module = store::get_task(pool, module_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    if module.card_kind != KIND_WORK {
        return Err(sqlx::Error::Protocol("只能放行模組卡".into()));
    }
    let chain: Vec<TaskRow> = store::list_tasks(pool)
        .await?
        .into_iter()
        .filter(|t| t.module_id.as_deref() == Some(module_id))
        .collect();
    let has_reviewer = agents::list_agents(pool).await?.iter().any(|a| a.kind == "reviewer");
    match module_state(&module, &chain, has_reviewer) {
        ModuleState::Attention | ModuleState::ReviewFailed => {}
        other => return Err(sqlx::Error::Protocol(format!("這個模組目前不需要放行（{other:?}）"))),
    }
    sqlx::query("UPDATE tasks SET module_override = 1 WHERE id = ?").bind(module_id).execute(pool).await?;
    Ok(())
}

/// 重試一個失敗的模組：把鏈尾那張失敗／取消的卡原地排回它的 Agent 佇列最前面。
/// 只接受 `Failed`（做的那張卡沒成功）；這種模組沒有暫停的 Agent 可以按「重試」時，這是唯一的出口。
pub async fn retry_module(pool: &SqlitePool, module_id: &str) -> Result<(), sqlx::Error> {
    let module = store::get_task(pool, module_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    if module.card_kind != KIND_WORK {
        return Err(sqlx::Error::Protocol("只能重試模組卡".into()));
    }
    let chain: Vec<TaskRow> = store::list_tasks(pool)
        .await?
        .into_iter()
        .filter(|t| t.module_id.as_deref() == Some(module_id))
        .collect();
    let has_reviewer = agents::list_agents(pool).await?.iter().any(|a| a.kind == "reviewer");
    let state = module_state(&module, &chain, has_reviewer);
    if state != ModuleState::Failed {
        return Err(sqlx::Error::Protocol(format!("這個模組不是失敗狀態，不能重試（{state:?}）")));
    }
    let (path, _) = walk(&module, &chain);
    let tip = *path.last().expect("path always holds the module");
    let order = match tip.agent_id.as_deref() {
        Some(agent) => agents::first_queued_order(pool, agent).await?.map_or(0.0, |first| first - 1.0),
        None => 0.0,
    };
    store::requeue_failed(pool, &tip.id, order).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        pool
    }

    async fn agent(pool: &SqlitePool, kind: &str, name: &str) -> String {
        agents::create_agent(
            pool,
            &agents::NewAgent {
                kind, name, role: "r", prompt_prefix: "", project_dir: "/repo",
                canvas_x: 0.0, canvas_y: 0.0,
            },
        )
        .await
        .unwrap()
    }

    /// 一張指派給 coder、跑完成功、有 sha 範圍的模組卡。
    async fn done_module(pool: &SqlitePool, coder: &str, title: &str, end: &str) -> String {
        let id = store::create_task(pool, title, "做 X", "/repo", true, false).await.unwrap();
        agents::assign_task(pool, &id, Some(coder)).await.unwrap();
        store::dispatch_for_test(pool, &id, "tab").await;
        store::set_start_sha(pool, &id, "s0").await.unwrap();
        store::set_end_sha(pool, &id, end).await.unwrap();
        store::finish_task(pool, &id, "success", None, None).await.unwrap();
        id
    }

    async fn all(pool: &SqlitePool) -> Vec<TaskRow> {
        store::list_tasks(pool).await.unwrap()
    }

    /// 模擬 Reviewer 跑完一張審查卡並給出判定。
    async fn finish_review(pool: &SqlitePool, review_id: &str, verdict: &str) {
        store::dispatch_for_test(pool, review_id, "tab-r").await;
        set_verdict(pool, review_id, &ReviewVerdict { verdict: verdict.into(), reasons: vec!["理由".into()], provides: None }).await.unwrap();
        store::finish_task(pool, review_id, "success", None, None).await.unwrap();
    }

    async fn finish_fix(pool: &SqlitePool, fix_id: &str, end: &str) {
        store::dispatch_for_test(pool, fix_id, "tab-f").await;
        store::set_start_sha(pool, fix_id, "f0").await.unwrap();
        store::set_end_sha(pool, fix_id, end).await.unwrap();
        store::finish_task(pool, fix_id, "success", None, None).await.unwrap();
    }

    fn of_kind<'a>(v: &'a [TaskRow], kind: &str) -> Vec<&'a TaskRow> {
        v.iter().filter(|t| t.card_kind == kind).collect()
    }

    #[tokio::test]
    async fn a_successful_module_queues_a_review_with_its_sha_range() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let r = agent(&pool, "reviewer", "R").await;
        let m = done_module(&pool, &c, "A 登入", "e1").await;
        let proj = Path::new("/proj");

        after_card_finished(&pool, proj, &m).await.unwrap();

        let tasks = all(&pool).await;
        let reviews = of_kind(&tasks, KIND_REVIEW);
        assert_eq!(reviews.len(), 1);
        let rv = reviews[0];
        assert_eq!(rv.agent_id.as_deref(), Some(r.as_str()));
        assert_eq!(rv.status, STATUS_QUEUED);
        assert_eq!((rv.module_id.as_deref(), rv.review_of.as_deref()), (Some(m.as_str()), Some(m.as_str())));
        assert_eq!((rv.start_sha.as_deref(), rv.end_sha.as_deref()), (Some("s0"), Some("e1")));
        assert!(rv.body.contains("git diff s0..e1"), "{}", rv.body);
        assert!(rv.body.contains(&review_json_path(proj, &rv.id).display().to_string()));
    }

    #[tokio::test]
    async fn without_a_reviewer_nothing_is_queued_and_the_module_counts_as_passed() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let m = done_module(&pool, &c, "A", "e1").await;
        after_card_finished(&pool, Path::new("/p"), &m).await.unwrap();
        let tasks = all(&pool).await;
        assert_eq!(tasks.len(), 1);
        assert_eq!(module_state(&tasks[0], &[], false), ModuleState::Passed);
    }

    #[tokio::test]
    async fn a_failed_review_puts_a_fix_card_at_the_front_of_the_coders_queue() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        agent(&pool, "reviewer", "R").await;
        let m = done_module(&pool, &c, "A", "e1").await;
        let next = store::create_task(&pool, "B", "", "/repo", true, false).await.unwrap();
        agents::assign_task(&pool, &next, Some(&c)).await.unwrap();
        after_card_finished(&pool, Path::new("/p"), &m).await.unwrap();
        let review = of_kind(&all(&pool).await, KIND_REVIEW)[0].id.clone();

        finish_review(&pool, &review, "fail").await;
        let events = after_card_finished(&pool, Path::new("/p"), &review).await.unwrap();

        assert!(events.is_empty());
        let tasks = all(&pool).await;
        let fixes = of_kind(&tasks, KIND_FIX);
        assert_eq!(fixes.len(), 1);
        let fix = fixes[0];
        assert_eq!(fix.agent_id.as_deref(), Some(c.as_str()));
        assert_eq!(fix.review_of.as_deref(), Some(review.as_str()));
        assert!(fix.body.contains("理由"));
        let b = tasks.iter().find(|t| t.id == next).unwrap();
        assert!(fix.sort_order < b.sort_order, "修正卡要插到 Coder 佇列最前面");
        let chain: Vec<TaskRow> = tasks.iter().filter(|t| t.module_id.as_deref() == Some(m.as_str())).cloned().collect();
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert_eq!(module_state(module, &chain, true), ModuleState::FixQueued);
    }

    /// 互動卡的模組（使用者自己在對話裡做的）＋一張排隊中的審查卡；回傳 (coder, module, review)。
    async fn interactive_module_under_review(pool: &SqlitePool, session: &str) -> (String, String, String) {
        let c = agent(pool, "coder", "C1").await;
        agent(pool, "reviewer", "R").await;
        let m = done_module(pool, &c, "A 登入", "e1").await;
        sqlx::query("UPDATE tasks SET interactive = 1, session_id = ? WHERE id = ?").bind(session).bind(&m).execute(pool).await.unwrap();
        after_card_finished(pool, Path::new("/p"), &m).await.unwrap();
        let review = of_kind(&all(pool).await, KIND_REVIEW)[0].id.clone();
        (c, m, review)
    }

    fn log_root(sid: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("-proj")).unwrap();
        std::fs::write(d.path().join("-proj").join(format!("{sid}.jsonl")), "{}").unwrap();
        d
    }

    /// 把排隊中的審查卡判 fail 並走完退回流程。
    async fn fail_queued_review(pool: &SqlitePool, root: Option<&Path>) {
        let review = of_kind(&all(pool).await, KIND_REVIEW).into_iter().find(|t| t.status == STATUS_QUEUED).unwrap().id.clone();
        finish_review(pool, &review, "fail").await;
        after_card_finished_with_root(pool, Path::new("/p"), &review, root).await.unwrap();
    }

    fn queued_fix(tasks: &[TaskRow]) -> TaskRow {
        of_kind(tasks, KIND_FIX).into_iter().find(|t| t.status == STATUS_QUEUED).unwrap().clone()
    }

    #[tokio::test]
    async fn a_failed_interactive_module_holds_its_fix_card_until_the_user_chooses() {
        let pool = mem_pool().await;
        let (c, m, _review) = interactive_module_under_review(&pool, "sess-1").await;
        // 同一位工程師後面還有別張卡：被擋的修正卡不能連它一起擋住。
        let next = store::create_task(&pool, "B", "", "/repo", true, false).await.unwrap();
        agents::assign_task(&pool, &next, Some(&c)).await.unwrap();

        fail_queued_review(&pool, None).await;

        let tasks = all(&pool).await;
        let fix = queued_fix(&tasks);
        assert!(!fix.interactive, "選擇之前維持現狀");
        let row = crate::tasks::fix_choice::get(&pool, &m).await.unwrap().unwrap();
        assert_eq!(row.pending_fix_id.as_deref(), Some(fix.id.as_str()));
        let blocked = blocked_cards(&pool).await.unwrap();
        assert!(blocked.contains(&fix.id), "等選擇的修正卡不能被派工");
        assert!(!blocked.contains(&next), "只擋修正卡本身");
    }

    #[tokio::test]
    async fn a_failed_automatic_module_behaves_exactly_as_before() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        agent(&pool, "reviewer", "R").await;
        let m = done_module(&pool, &c, "A", "e1").await;
        after_card_finished(&pool, Path::new("/p"), &m).await.unwrap();
        // 就算先前（對同模組）記過接回，自動卡的模組也不理它。
        crate::tasks::fix_choice::set_mode(&pool, &m, Some("resume")).await.unwrap();
        // 對話檔其實在：若自動卡也被當成「可接回」，修正卡就會變互動，測試才分得出來。
        sqlx::query("UPDATE tasks SET session_id = 'sess-auto' WHERE id = ?").bind(&m).execute(&pool).await.unwrap();
        let root = log_root("sess-auto");

        fail_queued_review(&pool, Some(root.path())).await;

        let fix = queued_fix(&all(&pool).await);
        assert!(!fix.interactive && fix.session_id.is_none());
        assert!(crate::tasks::fix_choice::pending_fix_ids(&pool).await.unwrap().is_empty());
        assert!(blocked_cards(&pool).await.unwrap().is_empty());
        assert!(!crate::tasks::fix_choice::is_resume_fix(&pool, &fix.id).await.unwrap());
    }

    #[tokio::test]
    async fn a_failed_module_can_be_retried_in_place_but_a_healthy_one_cannot() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let id = store::create_task(&pool, "A", "做 X", "/repo", true, false).await.unwrap();
        agents::assign_task(&pool, &id, Some(&c)).await.unwrap();
        store::dispatch_for_test(&pool, &id, "tab").await;
        store::finish_task(&pool, &id, "failed", None, Some("boom")).await.unwrap();
        let chain = all(&pool).await;
        assert_eq!(module_state(&chain[0], &chain, false), ModuleState::Failed);

        retry_module(&pool, &id).await.unwrap();
        let again = store::get_task(&pool, &id).await.unwrap().unwrap();
        assert_eq!((again.status.as_str(), again.outcome.as_deref(), again.error_message.as_deref()), ("queued", None, None));
        assert_eq!(all(&pool).await.len(), 1, "原地排回，不複製新卡");

        // 已經排隊中的模組不是失敗狀態：不可再重試。
        assert!(retry_module(&pool, &id).await.is_err());
        let ok = done_module(&pool, &c, "B", "e1").await;
        assert!(retry_module(&pool, &ok).await.is_err());
    }

    #[tokio::test]
    async fn a_remembered_fresh_choice_creates_the_automatic_fix_without_asking() {
        let pool = mem_pool().await;
        let (_c, m, _r) = interactive_module_under_review(&pool, "sess-1").await;
        crate::tasks::fix_choice::set_mode(&pool, &m, Some("fresh")).await.unwrap();

        fail_queued_review(&pool, None).await;

        let fix = queued_fix(&all(&pool).await);
        assert!(!fix.interactive);
        assert!(crate::tasks::fix_choice::pending_fix_ids(&pool).await.unwrap().is_empty());
        assert!(blocked_cards(&pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_remembered_resume_choice_creates_an_interactive_fix_on_the_original_session() {
        let pool = mem_pool().await;
        let (_c, m, _r) = interactive_module_under_review(&pool, "sess-1").await;
        crate::tasks::fix_choice::set_mode(&pool, &m, Some("resume")).await.unwrap();
        let root = log_root("sess-1");

        fail_queued_review(&pool, Some(root.path())).await;

        let fix = queued_fix(&all(&pool).await);
        assert!(fix.interactive);
        assert_eq!(fix.session_id.as_deref(), Some("sess-1"));
        assert!(fix.body.contains("理由"), "提示詞仍是審核意見");
        assert!(crate::tasks::fix_choice::is_resume_fix(&pool, &fix.id).await.unwrap());
        assert!(blocked_cards(&pool).await.unwrap().is_empty(), "已經選好，不擋");
    }

    #[tokio::test]
    async fn a_remembered_resume_choice_is_asked_again_in_the_second_round() {
        let pool = mem_pool().await;
        let (_c, m, _r) = interactive_module_under_review(&pool, "sess-1").await;
        crate::tasks::fix_choice::set_mode(&pool, &m, Some("resume")).await.unwrap();
        let root = log_root("sess-1");
        fail_queued_review(&pool, Some(root.path())).await;
        let fix1 = queued_fix(&all(&pool).await);
        finish_fix(&pool, &fix1.id, "e2").await;
        after_card_finished_with_root(&pool, Path::new("/p"), &fix1.id, Some(root.path())).await.unwrap();

        fail_queued_review(&pool, Some(root.path())).await;

        let fix2 = queued_fix(&all(&pool).await);
        assert!(!fix2.interactive, "重問期間不先改成互動");
        let row = crate::tasks::fix_choice::get(&pool, &m).await.unwrap().unwrap();
        assert_eq!(row.pending_fix_id.as_deref(), Some(fix2.id.as_str()));
        assert!(blocked_cards(&pool).await.unwrap().contains(&fix2.id));
    }

    #[tokio::test]
    async fn a_remembered_resume_falls_back_to_a_fresh_fix_when_the_session_log_is_gone() {
        let pool = mem_pool().await;
        let (_c, m, _r) = interactive_module_under_review(&pool, "sess-gone").await;
        crate::tasks::fix_choice::set_mode(&pool, &m, Some("resume")).await.unwrap();
        let empty = tempfile::tempdir().unwrap();

        fail_queued_review(&pool, Some(empty.path())).await;

        let fix = queued_fix(&all(&pool).await);
        assert!(!fix.interactive && fix.session_id.is_none());
        assert!(!crate::tasks::fix_choice::is_resume_fix(&pool, &fix.id).await.unwrap());
        assert!(blocked_cards(&pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn finishing_a_resumed_interactive_fix_queues_the_review() {
        let pool = mem_pool().await;
        let (_c, m, _r) = interactive_module_under_review(&pool, "sess-1").await;
        let root = log_root("sess-1");
        fail_queued_review(&pool, Some(root.path())).await;
        let fix = queued_fix(&all(&pool).await);
        crate::tasks::fix_choice::choose(&pool, &m, "resume", true, Some(root.path())).await.unwrap();
        assert!(store::get_task(&pool, &fix.id).await.unwrap().unwrap().interactive);

        finish_fix(&pool, &fix.id, "e2").await;
        after_card_finished_with_root(&pool, Path::new("/p"), &fix.id, Some(root.path())).await.unwrap();

        let tasks = all(&pool).await;
        let again = of_kind(&tasks, KIND_REVIEW).into_iter().find(|t| t.status == STATUS_QUEUED).expect("要建再審查卡");
        assert_eq!(again.review_of.as_deref(), Some(fix.id.as_str()));
    }

    #[tokio::test]
    async fn a_fixed_module_is_reviewed_again_and_passes() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        agent(&pool, "reviewer", "R").await;
        let m = done_module(&pool, &c, "A", "e1").await;
        let p = Path::new("/p");
        after_card_finished(&pool, p, &m).await.unwrap();
        let r1 = of_kind(&all(&pool).await, KIND_REVIEW)[0].id.clone();
        finish_review(&pool, &r1, "fail").await;
        after_card_finished(&pool, p, &r1).await.unwrap();
        let fix = of_kind(&all(&pool).await, KIND_FIX)[0].id.clone();

        finish_fix(&pool, &fix, "e2").await;
        after_card_finished(&pool, p, &fix).await.unwrap();
        let tasks = all(&pool).await;
        let r2 = of_kind(&tasks, KIND_REVIEW).into_iter().find(|t| t.id != r1).unwrap().clone();
        assert_eq!(r2.review_of.as_deref(), Some(fix.as_str()));
        assert!(r2.body.contains("修正後的再審查"));
        assert!(r2.body.contains("git diff f0..e2"));

        finish_review(&pool, &r2.id, "pass").await;
        after_card_finished(&pool, p, &r2.id).await.unwrap();
        let tasks = all(&pool).await;
        let chain: Vec<TaskRow> = tasks.iter().filter(|t| t.module_id.as_deref() == Some(m.as_str())).cloned().collect();
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert_eq!(module_state(module, &chain, true), ModuleState::Passed);
    }

    #[tokio::test]
    async fn the_third_failure_stops_and_raises_attention_instead_of_another_fix() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        agent(&pool, "reviewer", "R").await;
        let m = done_module(&pool, &c, "A 登入", "e1").await;
        let p = Path::new("/p");
        after_card_finished(&pool, p, &m).await.unwrap();
        let mut last_events = vec![];
        for round in 1..=3 {
            let tasks = all(&pool).await;
            let review = of_kind(&tasks, KIND_REVIEW).into_iter().find(|t| t.status == STATUS_QUEUED).unwrap().id.clone();
            finish_review(&pool, &review, "fail").await;
            last_events = after_card_finished(&pool, p, &review).await.unwrap();
            if round < 3 {
                let fix = of_kind(&all(&pool).await, KIND_FIX).into_iter().find(|t| t.status == STATUS_QUEUED).unwrap().id.clone();
                finish_fix(&pool, &fix, &format!("e{}", round + 1)).await;
                after_card_finished(&pool, p, &fix).await.unwrap();
            }
        }
        assert_eq!(last_events, vec![WorkflowEvent::Attention { module_id: m.clone(), module_title: "A 登入".into() }]);
        let tasks = all(&pool).await;
        assert_eq!(of_kind(&tasks, KIND_FIX).len(), MAX_FIX_ROUNDS, "第三次不通過不能再建修正卡");
        let chain: Vec<TaskRow> = tasks.iter().filter(|t| t.module_id.as_deref() == Some(m.as_str())).cloned().collect();
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert_eq!(module_state(module, &chain, true), ModuleState::Attention);

        override_module(&pool, &m).await.unwrap();
        let module = store::get_task(&pool, &m).await.unwrap().unwrap();
        assert_eq!(module_state(&module, &chain, true), ModuleState::Passed);
    }

    #[tokio::test]
    async fn override_is_refused_for_a_module_that_is_not_stuck() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let m = done_module(&pool, &c, "A", "e1").await;
        assert!(override_module(&pool, &m).await.is_err());
    }

    #[tokio::test]
    async fn merge_waits_for_every_module_to_pass_then_queues_once() {
        let pool = mem_pool().await;
        let c1 = agent(&pool, "coder", "Coder1").await;
        let c2 = agent(&pool, "coder", "Coder2").await;
        agent(&pool, "reviewer", "R").await;
        let o = agent(&pool, "orchestrator", "O").await;
        let p = Path::new("/p");
        let a = done_module(&pool, &c1, "A", "a1").await;
        after_card_finished(&pool, p, &a).await.unwrap();
        let d = done_module(&pool, &c2, "D", "d1").await;
        after_card_finished(&pool, p, &d).await.unwrap();
        assert!(of_kind(&all(&pool).await, KIND_MERGE).is_empty(), "審查還沒做，不能合併");

        let reviews: Vec<String> = of_kind(&all(&pool).await, KIND_REVIEW).iter().map(|t| t.id.clone()).collect();
        finish_review(&pool, &reviews[0], "pass").await;
        after_card_finished(&pool, p, &reviews[0]).await.unwrap();
        assert!(of_kind(&all(&pool).await, KIND_MERGE).is_empty(), "還有一個模組在等審查");

        finish_review(&pool, &reviews[1], "pass").await;
        after_card_finished(&pool, p, &reviews[1]).await.unwrap();
        let tasks = all(&pool).await;
        let merges = of_kind(&tasks, KIND_MERGE);
        assert_eq!(merges.len(), 1);
        assert_eq!(merges[0].agent_id.as_deref(), Some(o.as_str()));
        assert!(merges[0].body.contains(&agents::branch_name(&c1)));
        assert!(merges[0].body.contains(&agents::branch_name(&c2)));

        // 同一組版本不重複建立：合併卡做完後再觸發一次。
        store::dispatch_for_test(&pool, &merges[0].id, "tab-o").await;
        store::finish_task(&pool, &merges[0].id, "success", None, None).await.unwrap();
        assert_eq!(maybe_enqueue_merge(&pool).await.unwrap(), None);
    }

    #[tokio::test]
    async fn merge_is_not_queued_while_a_coder_still_has_work() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        agent(&pool, "orchestrator", "O").await;
        let a = done_module(&pool, &c, "A", "a1").await;
        let b = store::create_task(&pool, "B", "", "/repo", true, false).await.unwrap();
        agents::assign_task(&pool, &b, Some(&c)).await.unwrap();
        after_card_finished(&pool, Path::new("/p"), &a).await.unwrap();
        assert!(of_kind(&all(&pool).await, KIND_MERGE).is_empty());
    }

    #[test]
    fn review_json_carries_what_the_module_provides() {
        let v = parse_review_json(r#"{"verdict":"pass","reasons":[],"provides":"useTimer()"}"#).unwrap();
        assert_eq!(v.provides.as_deref(), Some("useTimer()"));
        assert_eq!(parse_review_json(r#"{"verdict":"fail","reasons":["x"]}"#).unwrap().provides, None);
        let body = review_body(&test_row("m"), &test_row("w"), Path::new("/p/review.json"), None);
        assert!(body.contains("\"provides\""), "{body}");
        assert!(body.contains("通過時必填"), "{body}");
    }

    /// 通過時交件摘要記到模組卡；不通過、空白、驗收卡都不動；太長截斷；再通過一次以新的為準。
    #[tokio::test]
    async fn a_passing_review_records_what_the_module_provides() {
        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        crate::tasks::init_schema(&pool).await.unwrap();
        let m = store::create_task(&pool, "計時器", "做計時器", "/r", true, false).await.unwrap();
        let review = store::create_task(&pool, "審查", "", "/r", true, false).await.unwrap();
        sqlx::query("UPDATE tasks SET card_kind = 'review', module_id = ? WHERE id = ?").bind(&m).bind(&review).execute(&pool).await.unwrap();
        let verify = store::create_task(&pool, "驗收", "", "/r", true, false).await.unwrap();
        sqlx::query("UPDATE tasks SET card_kind = 'verify', module_id = ? WHERE id = ?").bind(&m).bind(&verify).execute(&pool).await.unwrap();
        let provides = |_step: &'static str| async { store::get_task(&pool, &m).await.unwrap().unwrap().provides };
        let verdict = |v: &str, p: Option<&str>| ReviewVerdict { verdict: v.into(), reasons: vec![], provides: p.map(String::from) };

        set_verdict(&pool, &review, &verdict("fail", Some("不該記"))).await.unwrap();
        assert_eq!(provides("fail").await, None);
        set_verdict(&pool, &review, &verdict("pass", Some("   "))).await.unwrap();
        assert_eq!(provides("blank").await, None);
        set_verdict(&pool, &review, &verdict("pass", Some(" useTimer() "))).await.unwrap();
        assert_eq!(provides("pass").await.as_deref(), Some("useTimer()"));
        set_verdict(&pool, &verify, &verdict("pass", Some("驗收卡不該動"))).await.unwrap();
        assert_eq!(provides("verify").await.as_deref(), Some("useTimer()"));
        let long = "字".repeat(PROVIDES_LIMIT + 5);
        set_verdict(&pool, &review, &verdict("pass", Some(&long))).await.unwrap();
        assert_eq!(provides("long").await.unwrap().chars().count(), PROVIDES_LIMIT);
    }

    #[test]
    fn review_json_parsing_accepts_pass_and_fail_only() {
        assert_eq!(parse_review_json(r#"{"verdict":"pass"}"#).unwrap().reasons, Vec::<String>::new());
        assert_eq!(parse_review_json("\u{feff}{\"verdict\":\"fail\",\"reasons\":[\"x\"]}").unwrap().reasons, vec!["x"]);
        assert!(parse_review_json(r#"{"verdict":"maybe"}"#).is_err());
        assert!(parse_review_json("not json").is_err());
    }

    #[test]
    fn findings_decide_the_verdict_and_become_labelled_reasons() {
        // 只有建議與既有問題：寫了 fail 也算通過。
        let nits = parse_review_json(
            r#"{"verdict":"fail","findings":[{"severity":"pre_existing","location":"u.ts:8","issue":"除以零"},{"severity":"nit","issue":"命名"}]}"#,
        )
        .unwrap();
        assert_eq!(nits.verdict, "pass");
        assert_eq!(nits.reasons, vec!["[建議] 命名", "[既有] u.ts:8：除以零"], "依必修→建議→既有排序");
        // 有必修：寫了 pass 也算不通過；verdict 可省略。
        let bad = parse_review_json(
            r#"{"findings":[{"severity":"nit","issue":"命名"},{"severity":"important","location":"t.ts:42","issue":"暫停後重設"}],"provides":"x"}"#,
        )
        .unwrap();
        assert_eq!(bad.verdict, "fail");
        assert_eq!(bad.reasons, vec!["[必修] t.ts:42：暫停後重設", "[建議] 命名"]);
        assert_eq!(bad.provides.as_deref(), Some("x"));
        // findings 空陣列 = 通過；舊格式沒有 findings 時 verdict 照寫。
        assert_eq!(parse_review_json(r#"{"findings":[]}"#).unwrap().verdict, "pass");
        assert_eq!(parse_review_json(r#"{"verdict":"fail","reasons":["x"]}"#).unwrap().verdict, "fail");
        assert!(parse_review_json(r#"{"reasons":["x"]}"#).is_err(), "沒有 findings 就要有 verdict");
        assert!(parse_review_json(r#"{"findings":[{"severity":"major","issue":"x"}]}"#).is_err());
        assert!(parse_review_json(r#"{"findings":[{"severity":"nit","issue":"   "}]}"#).is_err(), "issue 不可空白");
    }

    #[test]
    fn the_review_prompt_asks_for_graded_findings() {
        let reviewed = TaskRow { start_sha: Some("a".into()), end_sha: Some("b".into()), ..test_row("W") };
        let body = review_body(&test_row("M"), &reviewed, Path::new("/p/review.json"), None);
        for want in ["\"findings\"", "important", "nit", "pre_existing", "location", "同一類"] {
            assert!(body.contains(want), "缺 {want}：{body}");
        }
        assert!(!body.contains("上一輪"), "初審不該有再審查規則：{body}");

        let prev = TaskRow { review_reasons: Some(r#"["[必修] t.ts:42：暫停後重設"]"#.into()), ..test_row("R") };
        let again = review_body(&test_row("M"), &reviewed, Path::new("/p/review.json"), Some(&prev));
        assert!(again.contains("- [必修] t.ts:42：暫停後重設"), "{again}");
        for want in ["逐條確認", "這次修正的 diff", "不要再提"] {
            assert!(again.contains(want), "再審查缺「{want}」：{again}");
        }
    }

    #[test]
    fn the_fix_prompt_explains_labels_and_asks_to_fix_the_whole_class() {
        let review = TaskRow { review_reasons: Some(r#"["[必修] t.ts:42：暫停後重設","[建議] 命名"]"#.into()), ..test_row("R") };
        let body = fix_body(&test_row("M"), &review, 1);
        assert!(body.contains("- [必修] t.ts:42：暫停後重設"), "{body}");
        for want in ["[必修]", "[建議]", "[既有]", "同一類問題"] {
            assert!(body.contains(want), "缺 {want}：{body}");
        }
    }

    #[tokio::test]
    async fn a_review_card_that_failed_without_a_verdict_is_review_failed() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        agent(&pool, "reviewer", "R").await;
        let m = done_module(&pool, &c, "A", "e1").await;
        after_card_finished(&pool, Path::new("/p"), &m).await.unwrap();
        let review = of_kind(&all(&pool).await, KIND_REVIEW)[0].id.clone();
        store::dispatch_for_test(&pool, &review, "t").await;
        store::finish_task(&pool, &review, "failed", Some("沒有 review.json"), None).await.unwrap();
        let tasks = all(&pool).await;
        let chain: Vec<TaskRow> = tasks.iter().filter(|t| t.module_id.as_deref() == Some(m.as_str())).cloned().collect();
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert_eq!(module_state(module, &chain, true), ModuleState::ReviewFailed);
        override_module(&pool, &m).await.unwrap();
    }

    // ── 規格先行 ─────────────────────────────────────────────────────────

    async fn spec_writer(pool: &SqlitePool) -> String {
        let id = agent(pool, "coder", "規格撰寫師").await;
        agents::set_produces_spec(pool, &id, true).await.unwrap();
        id
    }

    /// 一份規格模組：由規格撰寫師做完、審查通過。回傳 (模組 id, 審查卡 id)。
    async fn passed_spec(pool: &SqlitePool, writer: &str, p: &Path, start: &str, end: &str) -> (String, String) {
        let id = store::create_task(pool, "A 規格", "寫 A 的規格", "/repo", true, false).await.unwrap();
        agents::assign_task(pool, &id, Some(writer)).await.unwrap();
        store::dispatch_for_test(pool, &id, "tab").await;
        store::set_start_sha(pool, &id, start).await.unwrap();
        store::set_end_sha(pool, &id, end).await.unwrap();
        store::finish_task(pool, &id, "success", None, None).await.unwrap();
        after_card_finished(pool, p, &id).await.unwrap();
        let review = of_kind(&all(pool).await, KIND_REVIEW)[0].id.clone();
        finish_review(pool, &review, "pass").await;
        (id, review)
    }

    fn chain_of(tasks: &[TaskRow], m: &str) -> Vec<TaskRow> {
        tasks.iter().filter(|t| t.module_id.as_deref() == Some(m)).cloned().collect()
    }

    #[tokio::test]
    async fn an_approved_spec_goes_to_the_orchestrator_for_splitting() {
        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        agent(&pool, "coder", "實作一號").await;
        agent(&pool, "reviewer", "R").await;
        let o = agent(&pool, "orchestrator", "O").await;
        let p = Path::new("/proj");
        let (m, review) = passed_spec(&pool, &w, p, "s0", "e1").await;

        after_card_finished(&pool, p, &review).await.unwrap();

        let tasks = all(&pool).await;
        let plans = of_kind(&tasks, KIND_PLAN);
        assert_eq!(plans.len(), 1);
        let plan = plans[0];
        assert_eq!(plan.agent_id.as_deref(), Some(o.as_str()));
        assert_eq!(plan.module_id.as_deref(), Some(m.as_str()));
        assert_eq!((plan.start_sha.as_deref(), plan.end_sha.as_deref()), (Some("s0"), Some("e1")));
        assert!(plan.body.contains("實作一號"), "要列出可實作的 Coder");
        assert!(!plan.body.contains("規格撰寫師（"), "產出規格的 Coder 不能出現在實作清單");
        assert!(plan.body.contains(&tasks_json_path(p, &plan.id).display().to_string()));
        assert!(of_kind(&tasks, KIND_MERGE).is_empty(), "拆解完成前不能合併");
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert_eq!(module_state(module, &chain_of(&tasks, &m), true), ModuleState::Dispatching);
    }

    #[tokio::test]
    async fn without_an_orchestrator_an_approved_spec_simply_passes() {
        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        agent(&pool, "reviewer", "R").await;
        let p = Path::new("/proj");
        let (m, review) = passed_spec(&pool, &w, p, "s0", "e1").await;
        after_card_finished(&pool, p, &review).await.unwrap();
        let tasks = all(&pool).await;
        assert!(of_kind(&tasks, KIND_PLAN).is_empty());
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert_eq!(module_state(module, &chain_of(&tasks, &m), true), ModuleState::Passed);
    }

    #[tokio::test]
    async fn a_failed_plan_is_dispatch_failed() {
        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        agent(&pool, "reviewer", "R").await;
        agent(&pool, "orchestrator", "O").await;
        let p = Path::new("/proj");
        let (m, review) = passed_spec(&pool, &w, p, "s0", "e1").await;
        after_card_finished(&pool, p, &review).await.unwrap();
        let plan = of_kind(&all(&pool).await, KIND_PLAN)[0].id.clone();
        store::dispatch_for_test(&pool, &plan, "t").await;
        store::finish_task(&pool, &plan, "failed", Some("沒有 tasks.json"), None).await.unwrap();
        let tasks = all(&pool).await;
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert_eq!(module_state(module, &chain_of(&tasks, &m), true), ModuleState::DispatchFailed);
    }

    fn git(dir: &Path, args: &[&str]) {
        assert!(std::process::Command::new("git").args(args).current_dir(dir).status().unwrap().success());
    }

    fn head(dir: &Path) -> String {
        let out = std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// 一個 git repo：main 在 base，另有一個比它多一個 commit 的整合結果。
    fn repo_with_integration() -> (tempfile::TempDir, String, String) {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "t@t"]);
        git(dir, &["config", "user.name", "t"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let base = head(dir);
        git(dir, &["checkout", "-q", "-b", "integration"]);
        std::fs::write(dir.join("game.ts"), "x").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "integrate"]);
        let integrated = head(dir);
        git(dir, &["checkout", "-q", "main"]);
        (repo, base, integrated)
    }

    /// 一張跑完成功的合併卡。
    async fn finished_merge(pool: &SqlitePool, orch: &str, repo_dir: &str, end: &str) -> String {
        let id = insert_card(
            pool,
            &NewCard {
                title: "合併", body: "", project_dir: repo_dir, agent_id: orch, card_kind: KIND_MERGE,
                module_id: None, review_of: None, start_sha: None, end_sha: None, sort_order: 1.0, from_spec: None,
            },
        )
        .await
        .unwrap();
        store::dispatch_for_test(pool, &id, "tab-m").await;
        store::set_end_sha(pool, &id, end).await.unwrap();
        store::finish_task(pool, &id, "success", None, None).await.unwrap();
        id
    }

    /// 驗收者跑完一張驗收卡：寫 verify.json、記判定、結案。
    async fn finish_verify(pool: &SqlitePool, project: &Path, verify_id: &str, json: &str) {
        let path = verify_json_path(project, verify_id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, json).unwrap();
        let report = parse_verify_json(json).unwrap();
        store::dispatch_for_test(pool, verify_id, "tab-v").await;
        set_verdict(pool, verify_id, &ReviewVerdict { verdict: report.verdict, reasons: vec![], provides: None }).await.unwrap();
        store::finish_task(pool, verify_id, "success", None, None).await.unwrap();
    }

    #[test]
    fn the_merge_body_has_every_branch_merged_without_judging_first() {
        let body = merge_body(&[
            ("C1".into(), "aiterm-agent/c1".into(), vec!["A".into()]),
            ("C2".into(), "aiterm-agent/c2".into(), vec!["B".into(), "C".into()]),
        ]);
        assert!(body.contains("- aiterm-agent/c1（C1：A）") && body.contains("- aiterm-agent/c2（C2：B、C）"), "{body}");
        assert!(body.contains("git merge --no-edit <分支>") && body.contains("不要自己先判斷"), "{body}");
    }

    #[tokio::test]
    async fn merge_with_a_verifier_queues_a_verify_card_and_leaves_the_repo_alone() {
        let pool = mem_pool().await;
        let orch = agent(&pool, "orchestrator", "O").await;
        let ver = agent(&pool, "verifier", "V").await;
        let (repo, base, integrated) = repo_with_integration();
        let repo_dir = repo.path().to_string_lossy().into_owned();
        let merge = finished_merge(&pool, &orch, &repo_dir, &integrated).await;
        after_card_finished(&pool, Path::new("/p"), &merge).await.unwrap();

        let tasks = all(&pool).await;
        let v = of_kind(&tasks, KIND_VERIFY);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].agent_id.as_deref(), Some(ver.as_str()));
        assert_eq!(v[0].review_of.as_deref(), Some(merge.as_str()));
        assert_eq!(v[0].end_sha.as_deref(), Some(integrated.as_str()));
        assert_eq!(v[0].project_dir, repo_dir);
        assert!(v[0].body.contains("verify.json"), "{}", v[0].body);
        assert_eq!(store::get_task(&pool, &merge).await.unwrap().unwrap().verdict, None, "驗收前不碰程式庫");
        assert_eq!(head(repo.path()), base);
    }

    #[tokio::test]
    async fn a_passed_verification_fast_forwards_and_marks_the_merge_card() {
        let pool = mem_pool().await;
        let orch = agent(&pool, "orchestrator", "O").await;
        agent(&pool, "verifier", "V").await;
        let (repo, _base, integrated) = repo_with_integration();
        let project = tempfile::tempdir().unwrap();
        let repo_dir = repo.path().to_string_lossy().into_owned();
        let merge = finished_merge(&pool, &orch, &repo_dir, &integrated).await;
        after_card_finished(&pool, project.path(), &merge).await.unwrap();
        let verify = of_kind(&all(&pool).await, KIND_VERIFY)[0].id.clone();

        finish_verify(&pool, project.path(), &verify, r#"{"verdict":"pass","items":[{"criterion":"a","status":"pass"}]}"#).await;
        after_card_finished(&pool, project.path(), &verify).await.unwrap();

        assert_eq!(store::get_task(&pool, &merge).await.unwrap().unwrap().verdict.as_deref(), Some(REPO_MERGED));
        assert_eq!(head(repo.path()), integrated);
    }

    /// 兩個工程師各一個模組都審過，協調者合併完成，驗收卡已建立。回傳 (模組1, 模組2, 驗收卡)。
    async fn verified_round(pool: &SqlitePool, project: &Path) -> (String, String, String, String, String) {
        let c1 = agent(pool, "coder", "C1").await;
        let c2 = agent(pool, "coder", "C2").await;
        agent(pool, "reviewer", "R").await;
        agent(pool, "orchestrator", "O").await;
        agent(pool, "verifier", "V").await;
        let m1 = done_module(pool, &c1, "A 登入", "e1").await;
        let m2 = done_module(pool, &c2, "B 訂單", "e2").await;
        for m in [&m1, &m2] {
            after_card_finished(pool, project, m).await.unwrap();
        }
        for r in of_kind(&all(pool).await, KIND_REVIEW).iter().map(|r| r.id.clone()).collect::<Vec<_>>() {
            finish_review(pool, &r, "pass").await;
            after_card_finished(pool, project, &r).await.unwrap();
        }
        let merge = of_kind(&all(pool).await, KIND_MERGE)[0].id.clone();
        store::dispatch_for_test(pool, &merge, "tab-m").await;
        store::set_end_sha(pool, &merge, "int1").await.unwrap();
        store::finish_task(pool, &merge, "success", None, None).await.unwrap();
        after_card_finished(pool, project, &merge).await.unwrap();
        let verify = of_kind(&all(pool).await, KIND_VERIFY)[0].id.clone();
        (c1, c2, m1, m2, verify)
    }

    #[tokio::test]
    async fn a_failed_verification_sends_fixes_to_the_owning_coders() {
        let pool = mem_pool().await;
        let project = tempfile::tempdir().unwrap();
        let (c1, c2, m1, m2, verify) = verified_round(&pool, project.path()).await;
        let json = format!(
            r#"{{"verdict":"fail","items":[
                {{"criterion":"登入後看到首頁","status":"fail","module_id":"{m1}","steps":"1. 登入","actual":"白畫面"}},
                {{"criterion":"訂單送出","status":"fail","module_id":"{m2}"}},
                {{"criterion":"整體樣式","status":"fail"}},
                {{"criterion":"付款","status":"manual","notes":"要真實付款"}}]}}"#
        );
        finish_verify(&pool, project.path(), &verify, &json).await;
        let events = after_card_finished(&pool, project.path(), &verify).await.unwrap();

        let tasks = all(&pool).await;
        let fixes = of_kind(&tasks, KIND_FIX);
        assert_eq!(fixes.len(), 2);
        let fix1 = fixes.iter().find(|f| f.module_id.as_deref() == Some(m1.as_str())).unwrap();
        assert_eq!(fix1.agent_id.as_deref(), Some(c1.as_str()));
        assert!(fix1.body.contains("白畫面") && fix1.body.contains("登入後看到首頁") && !fix1.body.contains("訂單送出"), "{}", fix1.body);
        let fix2 = fixes.iter().find(|f| f.module_id.as_deref() == Some(m2.as_str())).unwrap();
        assert_eq!(fix2.agent_id.as_deref(), Some(c2.as_str()));
        // 修正卡接在模組鏈尾：模組重新打開，不會在修好前又被合併。
        let module = store::get_task(&pool, &m1).await.unwrap().unwrap();
        let chain: Vec<TaskRow> = tasks.iter().filter(|t| t.module_id.as_deref() == Some(m1.as_str())).cloned().collect();
        assert_eq!(module_state(&module, &chain, true), ModuleState::FixQueued);
        assert_eq!(events, vec![WorkflowEvent::VerifyAttention { verify_id: verify.clone(), unowned: 1 }]);
        assert_eq!(store::get_task(&pool, &verify).await.unwrap().unwrap().verdict.as_deref(), Some("fail"));
        assert_eq!(of_kind(&tasks, KIND_MERGE).len(), 1, "修好之前不會再合併");
    }

    /// 沒有一項屬於模組：是合併後的整合問題，退回協調者在整合分支修；修完的合併卡會再建驗收卡。
    #[tokio::test]
    async fn a_failure_nobody_owns_goes_back_to_the_orchestrator() {
        let pool = mem_pool().await;
        let project = tempfile::tempdir().unwrap();
        let (_c1, _c2, _m1, _m2, verify) = verified_round(&pool, project.path()).await;
        let json = r#"{"verdict":"fail","items":[{"criterion":"兩頁共用導覽列","status":"fail","actual":"about.html 載入兩次 nav.js"},{"criterion":"b","status":"fail","module_id":"no-such-module"}]}"#;
        finish_verify(&pool, project.path(), &verify, json).await;
        let events = after_card_finished(&pool, project.path(), &verify).await.unwrap();

        let tasks = all(&pool).await;
        assert!(of_kind(&tasks, KIND_FIX).is_empty());
        let orch = agents::list_agents(&pool).await.unwrap().into_iter().find(|a| a.kind == "orchestrator").unwrap();
        let fix = of_kind(&tasks, KIND_MERGE).into_iter().find(|m| m.status == STATUS_QUEUED).expect("要開一張修正用的合併卡");
        assert_eq!(fix.agent_id.as_deref(), Some(orch.id.as_str()));
        assert!(fix.title.contains("驗收退回第 1 輪"), "{}", fix.title);
        assert!(fix.body.contains("about.html 載入兩次 nav.js") && fix.body.contains("整合分支"), "{}", fix.body);
        assert_eq!(store::get_task(&pool, &verify).await.unwrap().unwrap().verdict.as_deref(), Some("fail"));
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn a_failure_nobody_owns_stops_for_the_user_when_the_orchestrator_is_paused() {
        let pool = mem_pool().await;
        let project = tempfile::tempdir().unwrap();
        let (_c1, _c2, _m1, _m2, verify) = verified_round(&pool, project.path()).await;
        let orch = agents::list_agents(&pool).await.unwrap().into_iter().find(|a| a.kind == "orchestrator").unwrap();
        agents::set_paused(&pool, &orch.id, Some("x")).await.unwrap();
        let json = r#"{"verdict":"fail","items":[{"criterion":"a","status":"fail"},{"criterion":"b","status":"fail","module_id":"no-such-module"}]}"#;
        finish_verify(&pool, project.path(), &verify, json).await;
        let events = after_card_finished(&pool, project.path(), &verify).await.unwrap();

        assert!(of_kind(&all(&pool).await, KIND_FIX).is_empty());
        assert_eq!(store::get_task(&pool, &verify).await.unwrap().unwrap().verdict.as_deref(), Some("attention"));
        assert_eq!(events, vec![WorkflowEvent::VerifyAttention { verify_id: verify, unowned: 2 }]);
    }

    /// 修正卡沒有新 commit 時分支版本跟上次合併一樣；派修正卡時要忘掉合併紀錄，修完才會重新合併、驗收。
    #[tokio::test]
    async fn fixes_after_a_failed_verification_always_lead_to_a_new_merge() {
        let pool = mem_pool().await;
        let project = tempfile::tempdir().unwrap();
        let (_c1, _c2, m1, _m2, verify) = verified_round(&pool, project.path()).await;
        let json = format!(r#"{{"verdict":"fail","items":[{{"criterion":"a","status":"fail","module_id":"{m1}"}}]}}"#);
        finish_verify(&pool, project.path(), &verify, &json).await;
        after_card_finished(&pool, project.path(), &verify).await.unwrap();
        let fix = of_kind(&all(&pool).await, KIND_FIX)[0].id.clone();
        // 修正沒有改任何東西：end_sha 跟模組原本的一樣（e1）。
        finish_fix(&pool, &fix, "e1").await;
        after_card_finished(&pool, project.path(), &fix).await.unwrap();
        let review = of_kind(&all(&pool).await, KIND_REVIEW).into_iter().find(|r| r.review_of.as_deref() == Some(fix.as_str())).unwrap().id.clone();
        finish_review(&pool, &review, "pass").await;
        after_card_finished(&pool, project.path(), &review).await.unwrap();

        let tasks = all(&pool).await;
        assert_eq!(of_kind(&tasks, KIND_MERGE).len(), 2, "修正完要重新合併（才會重新驗收）");
    }

    #[tokio::test]
    async fn the_third_failed_verification_in_a_row_stops_for_the_user() {
        let pool = mem_pool().await;
        let project = tempfile::tempdir().unwrap();
        let (_c1, _c2, m1, _m2, verify) = verified_round(&pool, project.path()).await;
        let ver = store::get_task(&pool, &verify).await.unwrap().unwrap().agent_id.unwrap();
        // 之前已經有兩張驗收失敗（比這張早結束）。
        for (i, verdict) in [(1, "fail"), (2, "fail")] {
            sqlx::query("INSERT INTO tasks (id, title, project_dir, status, outcome, agent_id, card_kind, verdict, finished_at) VALUES (?, 'v', '/r', 'done', 'success', ?, 'verify', ?, ?)")
                .bind(format!("old{i}")).bind(&ver).bind(verdict).bind(i as i64).execute(&pool).await.unwrap();
        }
        let json = format!(r#"{{"verdict":"fail","items":[{{"criterion":"a","status":"fail","module_id":"{m1}"}}]}}"#);
        finish_verify(&pool, project.path(), &verify, &json).await;
        let events = after_card_finished(&pool, project.path(), &verify).await.unwrap();
        assert!(of_kind(&all(&pool).await, KIND_FIX).is_empty(), "超過輪數就不再退回");
        assert_eq!(store::get_task(&pool, &verify).await.unwrap().unwrap().verdict.as_deref(), Some("attention"));
        assert_eq!(events.len(), 1);

        // 中間有一次通過就重新計算：pass 之前的失敗（old0、old1）不算，只剩這一張。
        sqlx::query("UPDATE tasks SET verdict = 'pass' WHERE id = 'old2'").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO tasks (id, title, project_dir, status, outcome, agent_id, card_kind, verdict, finished_at) VALUES ('old0', 'v', '/r', 'done', 'success', ?, 'verify', 'fail', 0)")
            .bind(&ver).execute(&pool).await.unwrap();
        sqlx::query("UPDATE tasks SET verdict = 'fail' WHERE id = ?").bind(&verify).execute(&pool).await.unwrap();
        after_card_finished(&pool, project.path(), &verify).await.unwrap();
        assert_eq!(of_kind(&all(&pool).await, KIND_FIX).len(), 1);
    }

    #[tokio::test]
    async fn accepting_a_verification_fast_forwards() {
        let pool = mem_pool().await;
        let orch = agent(&pool, "orchestrator", "O").await;
        agent(&pool, "verifier", "V").await;
        let (repo, _base, integrated) = repo_with_integration();
        let project = tempfile::tempdir().unwrap();
        let repo_dir = repo.path().to_string_lossy().into_owned();
        let merge = finished_merge(&pool, &orch, &repo_dir, &integrated).await;
        after_card_finished(&pool, project.path(), &merge).await.unwrap();
        let verify = of_kind(&all(&pool).await, KIND_VERIFY)[0].id.clone();
        finish_verify(&pool, project.path(), &verify, r#"{"verdict":"fail","items":[{"criterion":"a","status":"fail"}]}"#).await;
        after_card_finished(&pool, project.path(), &verify).await.unwrap();

        assert!(accept_verification(&pool, project.path(), &merge).await.is_err(), "只接受驗收卡");
        accept_verification(&pool, project.path(), &verify).await.unwrap();
        assert_eq!(store::get_task(&pool, &verify).await.unwrap().unwrap().verdict.as_deref(), Some("pass"));
        assert_eq!(store::get_task(&pool, &merge).await.unwrap().unwrap().verdict.as_deref(), Some(REPO_MERGED));
        assert_eq!(head(repo.path()), integrated);
        assert!(accept_verification(&pool, project.path(), &verify).await.is_err(), "已經通過的不能再放行");
    }

    /// 合併卡成功後，程式庫目前的分支快轉到整合結果；程式庫不乾淨或已分岔
    /// 就不動，verdict 記下原因。
    #[tokio::test]
    async fn a_successful_merge_fast_forwards_the_repo_only_when_it_is_safe() {
        let pool = mem_pool().await;
        let orch = agent(&pool, "orchestrator", "O").await;
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "t@t"]);
        git(dir, &["config", "user.name", "t"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let base = head(dir);
        // 整合分支：比 main 多一個有檔案的 commit。
        git(dir, &["checkout", "-q", "-b", "integration"]);
        std::fs::write(dir.join("game.ts"), "x").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "integrate"]);
        let integrated = head(dir);
        git(dir, &["checkout", "-q", "main"]);

        let repo_dir = dir.to_string_lossy().into_owned();
        let merge = |end: String| {
            let pool = pool.clone();
            let (orch, repo_dir) = (orch.clone(), repo_dir.clone());
            async move {
                let id = insert_card(
                    &pool,
                    &NewCard {
                        title: "合併", body: "", project_dir: &repo_dir, agent_id: &orch, card_kind: KIND_MERGE,
                        module_id: None, review_of: None, start_sha: None, end_sha: None, sort_order: 1.0, from_spec: None,
                    },
                )
                .await
                .unwrap();
                store::dispatch_for_test(&pool, &id, "tab-m").await;
                store::set_end_sha(&pool, &id, &end).await.unwrap();
                store::finish_task(&pool, &id, "success", None, None).await.unwrap();
                after_card_finished(&pool, Path::new("/p"), &id).await.unwrap();
                store::get_task(&pool, &id).await.unwrap().unwrap().verdict
            }
        };

        // 不乾淨：有未追蹤的檔案 → 不動。
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        assert_eq!(merge(integrated.clone()).await.as_deref(), Some(REPO_DIRTY));
        assert_eq!(head(dir), base);
        std::fs::remove_file(dir.join("notes.txt")).unwrap();

        // 乾淨而且可以快轉 → 檔案出現在程式庫。
        assert_eq!(merge(integrated.clone()).await.as_deref(), Some(REPO_MERGED));
        assert_eq!(head(dir), integrated);
        assert!(dir.join("game.ts").exists());

        // 使用者在 main 上自己 commit 過、整合結果不是它的後代 → 不動。
        git(dir, &["reset", "-q", "--hard", &base]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        let mine = head(dir);
        assert_eq!(merge(integrated.clone()).await.as_deref(), Some(REPO_DIVERGED));
        assert_eq!(head(dir), mine);
    }

    /// 一張由規格拆出、已派給 `coder` 的實作卡（queued）。
    async fn spec_card(pool: &SqlitePool, coder: &str, title: &str, order: f64) -> String {
        insert_card(
            pool,
            &NewCard {
                title, body: "做", project_dir: "/repo", agent_id: coder, card_kind: KIND_WORK,
                module_id: None, review_of: None, start_sha: None, end_sha: None,
                sort_order: order, from_spec: Some("spec"),
            },
        )
        .await
        .unwrap()
    }

    fn owner(tasks: &[TaskRow], id: &str) -> String {
        tasks.iter().find(|t| t.id == id).unwrap().agent_id.clone().unwrap()
    }

    #[tokio::test]
    async fn an_idle_coder_takes_cards_whose_prerequisites_have_passed() {
        let pool = mem_pool().await;
        let busy = agent(&pool, "coder", "忙").await;
        let idle1 = agent(&pool, "coder", "閒1").await;
        let idle2 = agent(&pool, "coder", "閒2").await;
        let set_deps = |id: String, deps: Vec<String>| {
            let pool = pool.clone();
            async move {
                sqlx::query("UPDATE tasks SET depends_on = ? WHERE id = ?")
                    .bind(serde_json::to_string(&deps).unwrap())
                    .bind(&id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        // 骨架：做完了（沒有 Reviewer → 成功就算通過）。
        let skeleton = spec_card(&pool, &busy, "骨架", 0.5).await;
        store::dispatch_for_test(&pool, &skeleton, "tab-s").await;
        store::finish_task(&pool, &skeleton, "success", None, None).await.unwrap();
        let run = spec_card(&pool, &busy, "跑中", 1.0).await;
        store::dispatch_for_test(&pool, &run, "tab").await;
        let q2 = spec_card(&pool, &busy, "等 X", 2.0).await;
        let x = spec_card(&pool, &busy, "X", 3.0).await;
        let q1 = spec_card(&pool, &busy, "只靠骨架", 4.0).await;
        set_deps(q2.clone(), vec![x.clone()]).await;
        set_deps(q1.clone(), vec![skeleton.clone()]).await;

        assert_eq!(rebalance_idle_coders(&pool).await.unwrap(), 2);
        let tasks = all(&pool).await;
        // 「等 X」的前置還沒做：接過去也只能乾等，不搬。
        assert_eq!(owner(&tasks, &q2), busy);
        // X 被別張依賴也可以搬：依賴它的卡會等它審過、開工前合併進來。
        // 前置都已通過的「只靠骨架」也搬：接過去馬上能開工。
        // 兩位閒置工程師同一秒建立，誰先接看 id，所以只驗兩張分別給了兩人。
        let mut takers = vec![owner(&tasks, &x), owner(&tasks, &q1)];
        takers.sort();
        let mut idle = vec![idle1.clone(), idle2.clone()];
        idle.sort();
        assert_eq!(takers, idle);
        let moved = tasks.iter().find(|t| t.id == q1).unwrap();
        assert_eq!(moved.assigned_from.as_deref(), Some(busy.as_str()), "活動記錄要知道是從誰那裡移過來");
        assert!(moved.assigned_at.is_some());
    }

    #[tokio::test]
    async fn an_idle_coder_takes_the_next_unstarted_spec_card_from_the_busiest_coder() {
        // 實機：工程師3 在拆解完成後才加入，17 張全在工程師2 身上，工程師3 一直閒著。
        let pool = mem_pool().await;
        let busy = agent(&pool, "coder", "工程師2").await;
        let late = agent(&pool, "coder", "工程師3").await;
        sqlx::query("UPDATE agents SET project_dir = '/late' WHERE id = ?").bind(&late).execute(&pool).await.unwrap();
        let running = spec_card(&pool, &busy, "跑中", 1.0).await;
        store::dispatch_for_test(&pool, &running, "tab").await;
        let next = spec_card(&pool, &busy, "下一張", 2.0).await;
        let later = spec_card(&pool, &busy, "再下一張", 3.0).await;

        assert_eq!(rebalance_idle_coders(&pool).await.unwrap(), 1);
        let tasks = all(&pool).await;
        assert_eq!(owner(&tasks, &next), late, "接走最前面還沒開始的那張");
        assert_eq!(tasks.iter().find(|t| t.id == next).unwrap().project_dir, "/late", "工作目錄換成接手者的程式庫");
        assert_eq!(owner(&tasks, &later), busy);
        assert_eq!(owner(&tasks, &running), busy, "跑中的卡不動");
        // 接手者已經有卡了，不會再多拿。
        assert_eq!(rebalance_idle_coders(&pool).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn rebalancing_leaves_manual_assignments_and_ineligible_coders_alone() {
        let pool = mem_pool().await;
        let busy = agent(&pool, "coder", "忙").await;
        let paused = agent(&pool, "coder", "暫停").await;
        sqlx::query("UPDATE agents SET paused_task_id = 'x' WHERE id = ?").bind(&paused).execute(&pool).await.unwrap();
        let writer = spec_writer(&pool).await;
        agent(&pool, "reviewer", "R").await;
        let idle = agent(&pool, "coder", "閒").await;
        // 使用者手動指派的模組卡（不是規格拆出來的）：閒著的工程師也不搶。
        for t in ["A", "B"] {
            let id = store::create_task(&pool, t, "", "/repo", true, false).await.unwrap();
            agents::assign_task(&pool, &id, Some(&busy)).await.unwrap();
        }
        assert_eq!(rebalance_idle_coders(&pool).await.unwrap(), 0);
        sqlx::query("DELETE FROM agents WHERE id = ?").bind(&idle).execute(&pool).await.unwrap();

        // 有可搶的規格卡，但閒著的只有暫停中的 Coder、規格撰寫師與 Reviewer：都不接。
        let run = spec_card(&pool, &busy, "跑中", 5.0).await;
        store::dispatch_for_test(&pool, &run, "tab").await;
        let waiting = spec_card(&pool, &busy, "等著", 6.0).await;
        assert_eq!(rebalance_idle_coders(&pool).await.unwrap(), 0);
        assert_eq!(owner(&all(&pool).await, &waiting), busy);
        assert_ne!(owner(&all(&pool).await, &waiting), writer);

        // 規格卡只有一張而且原主人閒著：讓原主人自己做，不搶。
        sqlx::query("UPDATE agents SET paused_task_id = NULL WHERE id = ?").bind(&paused).execute(&pool).await.unwrap();
        sqlx::query("DELETE FROM tasks WHERE id <> ?").bind(&waiting).execute(&pool).await.unwrap();
        assert_eq!(rebalance_idle_coders(&pool).await.unwrap(), 0);
        assert_eq!(owner(&all(&pool).await, &waiting), busy);
    }

    #[tokio::test]
    async fn a_finished_plan_spreads_tasks_over_the_least_busy_coders_with_the_spec_attached() {
        // 真的 git repo：規格檔案在範圍內被新增，實作卡要附上它的全文。
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q"]);
        git(repo.path(), &["config", "user.email", "t@t"]);
        git(repo.path(), &["config", "user.name", "T"]);
        std::fs::write(repo.path().join("README.md"), "x").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "init"]);
        let start = head(repo.path());
        std::fs::create_dir_all(repo.path().join("docs/specs")).unwrap();
        std::fs::write(repo.path().join("docs/specs/A.md"), "# A 規格\n登入要支援 SSO").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "spec"]);
        let end = head(repo.path());
        let repo_dir = repo.path().to_string_lossy().into_owned();

        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        // 指派時卡片的工作目錄會換成 Agent 的程式庫，所以規格撰寫師要指向真的 repo。
        sqlx::query("UPDATE agents SET project_dir = ? WHERE id = ?").bind(&repo_dir).bind(&w).execute(&pool).await.unwrap();
        let busy = agent(&pool, "coder", "忙碌的").await;
        let idle = agent(&pool, "coder", "閒的").await;
        let o = agent(&pool, "orchestrator", "O").await;
        // 「忙碌的」手上已經有一張排隊的卡。
        let other = store::create_task(&pool, "其他", "", &repo_dir, true, false).await.unwrap();
        agents::assign_task(&pool, &other, Some(&busy)).await.unwrap();

        let project = tempfile::tempdir().unwrap();
        let spec = store::create_task(&pool, "A 規格", "寫 A 的規格", &repo_dir, true, false).await.unwrap();
        agents::assign_task(&pool, &spec, Some(&w)).await.unwrap();
        store::dispatch_for_test(&pool, &spec, "tab").await;
        store::set_start_sha(&pool, &spec, &start).await.unwrap();
        store::set_end_sha(&pool, &spec, &end).await.unwrap();
        store::finish_task(&pool, &spec, "success", None, None).await.unwrap();
        // 沒有 Reviewer：規格做完直接交給 Orchestrator。
        after_card_finished(&pool, project.path(), &spec).await.unwrap();
        let plan = of_kind(&all(&pool).await, KIND_PLAN)[0].clone();
        assert_eq!(plan.agent_id.as_deref(), Some(o.as_str()));

        let json = tasks_json_path(project.path(), &plan.id);
        std::fs::create_dir_all(json.parent().unwrap()).unwrap();
        std::fs::write(&json, r#"{"tasks":[{"title":"A-後端 API","body":"做 API"},{"title":"A-登入頁","body":"做畫面"},{"title":"A-測試","body":"補測試"}]}"#).unwrap();
        store::dispatch_for_test(&pool, &plan.id, "t").await;
        store::finish_task(&pool, &plan.id, "success", None, None).await.unwrap();
        let events = after_card_finished(&pool, project.path(), &plan.id).await.unwrap();
        assert!(events.is_empty());

        let tasks = all(&pool).await;
        let impl_cards: Vec<&TaskRow> = tasks.iter().filter(|t| t.from_spec.as_deref() == Some(spec.as_str())).collect();
        assert_eq!(impl_cards.len(), 3);
        let to = |title: &str| impl_cards.iter().find(|t| t.title == title).unwrap().agent_id.clone().unwrap();
        // 閒的（0 張）先拿第一張；之後兩邊各 1 張平手，平手時誰先拿不重要，
        // 但下一張一定給另一位——所以三張必定是 閒的 2、忙碌的 1。
        assert_eq!(to("A-後端 API"), idle);
        let count = |id: &str| impl_cards.iter().filter(|t| t.agent_id.as_deref() == Some(id)).count();
        assert_eq!((count(&idle), count(&busy)), (2, 1));
        assert!(impl_cards.iter().all(|t| t.agent_id.as_deref() != Some(w.as_str())), "規格撰寫師不接實作");
        assert!(impl_cards.iter().all(|t| t.card_kind == KIND_WORK && t.status == STATUS_QUEUED));
        assert!(impl_cards[0].body.contains("登入要支援 SSO"), "要附規格全文：{}", impl_cards[0].body);
        let module = tasks.iter().find(|t| t.id == spec).unwrap();
        assert_eq!(module_state(module, &chain_of(&tasks, &spec), false), ModuleState::Passed);
        assert!(of_kind(&tasks, KIND_MERGE).is_empty(), "實作卡還沒做，不能合併");
    }

    /// 規格撰寫師 `w` 交出一份規格（沒有 Reviewer，直接交給 Orchestrator），
    /// Orchestrator 寫出 `tasks_json` 後結案。回傳拆出的實作卡（依建立順序）。
    async fn split_spec(pool: &SqlitePool, w: &str, project: &Path, tasks_json: &str) -> Vec<TaskRow> {
        let spec = store::create_task(pool, "A 規格", "寫 A 的規格", "/repo", true, false).await.unwrap();
        agents::assign_task(pool, &spec, Some(w)).await.unwrap();
        store::dispatch_for_test(pool, &spec, "tab").await;
        store::finish_task(pool, &spec, "success", None, None).await.unwrap();
        after_card_finished(pool, project, &spec).await.unwrap();
        let plan = of_kind(&all(pool).await, KIND_PLAN)[0].clone();
        let json = tasks_json_path(project, &plan.id);
        std::fs::create_dir_all(json.parent().unwrap()).unwrap();
        std::fs::write(&json, tasks_json).unwrap();
        store::dispatch_for_test(pool, &plan.id, "t").await;
        store::finish_task(pool, &plan.id, "success", None, None).await.unwrap();
        after_card_finished(pool, project, &plan.id).await.unwrap();
        let mut cards: Vec<TaskRow> =
            all(pool).await.into_iter().filter(|t| t.from_spec.as_deref() == Some(spec.as_str())).collect();
        cards.sort_by(|a, b| a.sort_order.partial_cmp(&b.sort_order).unwrap());
        cards
    }

    #[tokio::test]
    async fn dependent_tasks_are_still_spread_by_workload() {
        // 實機（Pomodoro）：每張卡都依賴「專案骨架」。若把相依的卡集中給前置的擁有者，
        // 13 張會全部堆在同一人身上。前置靠「等審過＋開工前合併」保證，派工照忙碌程度分。
        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        let c1 = agent(&pool, "coder", "C1").await;
        let c2 = agent(&pool, "coder", "C2").await;
        agent(&pool, "orchestrator", "O").await;
        let project = tempfile::tempdir().unwrap();
        let cards = split_spec(
            &pool,
            &w,
            project.path(),
            r#"{"tasks":[
                {"title":"骨架"},
                {"title":"設定","depends_on":[0]},
                {"title":"統計","depends_on":[0]},
                {"title":"提醒","depends_on":[0]},
                {"title":"畫面","depends_on":[0]},
                {"title":"整合","depends_on":[0,1,2,3,4]}
            ]}"#,
        )
        .await;
        let count = |id: &str| cards.iter().filter(|c| c.agent_id.as_deref() == Some(id)).count();
        assert_eq!((count(&c1), count(&c2)), (3, 3), "依忙碌程度平均分配");
        // 相依存成實作卡的 id。
        let by = |title: &str| cards.iter().find(|c| c.title == title).unwrap();
        assert_eq!(deps_of(by("設定")), vec![by("骨架").id.clone()]);
        assert_eq!(deps_of(by("整合")).len(), 5);
        assert!(by("骨架").depends_on.is_none());
    }

    #[tokio::test]
    async fn a_card_waits_for_prerequisites_owned_by_another_coder_until_they_pass_review() {
        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        agent(&pool, "reviewer", "R").await;
        agent(&pool, "coder", "C1").await;
        agent(&pool, "coder", "C2").await;
        agent(&pool, "orchestrator", "O").await;
        let project = tempfile::tempdir().unwrap();
        // 規格要先過審查才會拆：這裡直接放行規格模組，省掉審查卡。
        let cards = split_spec_reviewed(&pool, &w, project.path(), r#"{"tasks":[
            {"title":"A"},{"title":"B"},{"title":"A 測試","depends_on":[0]},{"title":"整合","depends_on":[0,1]}
        ]}"#)
        .await;
        let id = |title: &str| cards.iter().find(|c| c.title == title).unwrap().id.clone();
        let owner = |title: &str| cards.iter().find(|c| c.title == title).unwrap().agent_id.clone().unwrap();
        assert_ne!(owner("A"), owner("B"));
        // 整合依賴兩位；不論派給誰，另一位的前置還沒通過 → 等。
        let blocked = blocked_cards(&pool).await.unwrap();
        assert!(blocked.contains(&id("整合")), "{blocked:?}");
        // 「A 測試」只依賴 A：跟 A 同一位就不用等（佇列順序保證），不同位就要等 A 審過。
        assert_eq!(blocked.contains(&id("A 測試")), owner("A 測試") != owner("A"));
        assert!(!blocked.contains(&id("A")) && !blocked.contains(&id("B")));

        // 整合派給了其中一位；擋住它的只有另一位的那個前置。
        let other = if owner("A") == owner("整合") { "B" } else { "A" };
        store::dispatch_for_test(&pool, &id(other), "tab").await;
        store::finish_task(&pool, &id(other), "success", None, None).await.unwrap();
        after_card_finished(&pool, project.path(), &id(other)).await.unwrap();
        // 只做完、還沒審過：仍要等。
        assert!(blocked_cards(&pool).await.unwrap().contains(&id("整合")), "{other} 還沒審過");
        let review = all(&pool)
            .await
            .into_iter()
            .find(|c| c.card_kind == KIND_REVIEW && c.module_id.as_deref() == Some(id(other).as_str()))
            .unwrap();
        finish_review(&pool, &review.id, "fail").await;
        assert!(blocked_cards(&pool).await.unwrap().contains(&id("整合")), "審查不通過也要等");
        sqlx::query("UPDATE tasks SET verdict = 'pass' WHERE id = ?").bind(&review.id).execute(&pool).await.unwrap();
        assert!(!blocked_cards(&pool).await.unwrap().contains(&id("整合")), "前置審查通過 → 可以開工");
    }

    /// 跟 `split_spec` 一樣，但專案有 Reviewer：規格模組直接手動放行，再交給 Orchestrator。
    async fn split_spec_reviewed(pool: &SqlitePool, w: &str, project: &Path, tasks_json: &str) -> Vec<TaskRow> {
        let spec = store::create_task(pool, "A 規格", "寫 A 的規格", "/repo", true, false).await.unwrap();
        agents::assign_task(pool, &spec, Some(w)).await.unwrap();
        store::dispatch_for_test(pool, &spec, "tab").await;
        store::finish_task(pool, &spec, "success", None, None).await.unwrap();
        after_card_finished(pool, project, &spec).await.unwrap();
        let review = all(pool).await.into_iter().find(|c| c.card_kind == KIND_REVIEW).unwrap();
        finish_review(pool, &review.id, "pass").await;
        after_card_finished(pool, project, &review.id).await.unwrap();
        let plan = of_kind(&all(pool).await, KIND_PLAN)[0].clone();
        let json = tasks_json_path(project, &plan.id);
        std::fs::create_dir_all(json.parent().unwrap()).unwrap();
        std::fs::write(&json, tasks_json).unwrap();
        store::dispatch_for_test(pool, &plan.id, "t").await;
        store::finish_task(pool, &plan.id, "success", None, None).await.unwrap();
        after_card_finished(pool, project, &plan.id).await.unwrap();
        let mut cards: Vec<TaskRow> =
            all(pool).await.into_iter().filter(|t| t.from_spec.as_deref() == Some(spec.as_str())).collect();
        cards.sort_by(|a, b| a.sort_order.partial_cmp(&b.sort_order).unwrap());
        cards
    }

    #[tokio::test]
    async fn without_any_implementer_the_split_tasks_land_in_planning_and_raise_attention() {
        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        agent(&pool, "orchestrator", "O").await;
        let project = tempfile::tempdir().unwrap();
        let spec = store::create_task(&pool, "A 規格", "", "/repo", true, false).await.unwrap();
        agents::assign_task(&pool, &spec, Some(&w)).await.unwrap();
        store::dispatch_for_test(&pool, &spec, "tab").await;
        store::finish_task(&pool, &spec, "success", None, None).await.unwrap();
        after_card_finished(&pool, project.path(), &spec).await.unwrap();
        let plan = of_kind(&all(&pool).await, KIND_PLAN)[0].id.clone();
        let json = tasks_json_path(project.path(), &plan);
        std::fs::create_dir_all(json.parent().unwrap()).unwrap();
        std::fs::write(&json, r#"{"tasks":[{"title":"T1","body":"b"}]}"#).unwrap();
        store::dispatch_for_test(&pool, &plan, "t").await;
        store::finish_task(&pool, &plan, "success", None, None).await.unwrap();

        let events = after_card_finished(&pool, project.path(), &plan).await.unwrap();

        assert_eq!(events.len(), 1);
        let t1 = all(&pool).await.into_iter().find(|t| t.title == "T1").unwrap();
        assert_eq!((t1.status.as_str(), t1.agent_id), (STATUS_PLANNING, None));
        assert_eq!(t1.from_spec.as_deref(), Some(spec.as_str()));
    }

    #[test]
    fn plan_json_parsing_checks_count_and_titles() {
        assert_eq!(parse_plan_json(r#"{"tasks":[{"title":" A ","body":"b"}]}"#).unwrap()[0].title, "A");
        assert!(parse_plan_json(r#"{"tasks":[]}"#).is_err());
        assert!(parse_plan_json(r#"{"tasks":[{"title":"  "}]}"#).is_err());
        let many = format!(r#"{{"tasks":[{}]}}"#, vec![r#"{"title":"x"}"#; MAX_PLAN_TASKS + 1].join(","));
        assert!(parse_plan_json(&many).is_err());
        assert!(parse_plan_json("nope").is_err());
    }

    #[test]
    fn plan_json_depends_on_must_point_to_an_earlier_task() {
        // 舊格式：沒有 depends_on＝沒有相依。
        assert_eq!(parse_plan_json(r#"{"tasks":[{"title":"A"}]}"#).unwrap()[0].depends_on, Vec::<usize>::new());
        let ok = parse_plan_json(r#"{"tasks":[{"title":"A"},{"title":"B"},{"title":"整合","depends_on":[0,1,1]}]}"#).unwrap();
        assert_eq!(ok[2].depends_on, vec![0, 1], "重複的索引只留一個");
        for (json, why) in [
            (r#"{"tasks":[{"title":"A","depends_on":[0]}]}"#, "依賴自己"),
            (r#"{"tasks":[{"title":"A","depends_on":[1]},{"title":"B"}]}"#, "依賴後面的任務"),
            (r#"{"tasks":[{"title":"A"},{"title":"B","depends_on":[7]}]}"#, "超出範圍"),
        ] {
            let err = parse_plan_json(json).expect_err(why);
            assert!(err.contains("depends_on"), "{why}：錯誤訊息要指出 depends_on：{err}");
        }
    }

    #[test]
    fn the_plan_prompt_asks_for_dependencies() {
        let module = test_row("M");
        let body = plan_body(&module, Some("s"), Some("e"), &[("工程師2".into(), "r".into())], Path::new("/t/tasks.json"));
        assert!(body.contains("depends_on"), "{body}");
        assert!(body.contains("整合"), "要提醒整合類任務列出所有要組裝的模組：{body}");
    }

    #[test]
    fn the_plan_prompt_asks_for_an_interface_contract() {
        let body = plan_body(&test_row("M"), Some("s"), Some("e"), &[("工程師2".into(), "r".into())], Path::new("/t/tasks.json"));
        assert!(body.contains("interfaces"), "{body}");
        assert!(body.contains("函式簽名") && body.contains("資料格式"), "要說明約定寫什麼：{body}");
    }

    #[test]
    fn the_interface_contract_is_read_trimmed_and_capped() {
        assert_eq!(parse_plan_interfaces(r#"{"tasks":[{"title":"A"}]}"#), None);
        assert_eq!(parse_plan_interfaces(r#"{"interfaces":"  ","tasks":[{"title":"A"}]}"#), None);
        assert_eq!(parse_plan_interfaces(r#"{"interfaces":" add(a,b)->n ","tasks":[{"title":"A"}]}"#).as_deref(), Some("add(a,b)->n"));
        let long = format!(r#"{{"interfaces":"{}","tasks":[{{"title":"A"}}]}}"#, "字".repeat(INTERFACES_LIMIT + 50));
        assert!(parse_plan_interfaces(&long).unwrap().chars().count() <= INTERFACES_LIMIT + 40);
        assert_eq!(parse_plan_json(r#"{"interfaces":"x","tasks":[{"title":"A"}]}"#).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn every_split_card_carries_the_interface_contract() {
        let pool = mem_pool().await;
        let w = spec_writer(&pool).await;
        agent(&pool, "coder", "C1").await;
        agent(&pool, "coder", "C2").await;
        agent(&pool, "orchestrator", "O").await;
        let project = tempfile::tempdir().unwrap();
        let cards = split_spec(
            &pool,
            &w,
            project.path(),
            r#"{"interfaces":"store.get(id) -> Item | null","tasks":[{"title":"資料層","body":"做資料層"},{"title":"畫面","body":"做畫面","depends_on":[0]}]}"#,
        )
        .await;
        assert_eq!(cards.len(), 2);
        for c in &cards {
            assert!(c.body.contains("介面約定") && c.body.contains("store.get(id) -> Item | null"), "{}", c.body);
        }
        let pool2 = mem_pool().await;
        let w2 = spec_writer(&pool2).await;
        agent(&pool2, "coder", "C1").await;
        agent(&pool2, "orchestrator", "O").await;
        let p2 = tempfile::tempdir().unwrap();
        let plain = split_spec(&pool2, &w2, p2.path(), r#"{"tasks":[{"title":"A","body":"a"}]}"#).await;
        assert!(!plain[0].body.contains("介面約定"), "{}", plain[0].body);
    }

    #[test]
    fn spec_modules_get_a_spec_review_checklist_code_modules_do_not() {
        let mut m = TaskRow { ..test_row("M") };
        let reviewed = TaskRow { start_sha: Some("a".into()), end_sha: Some("b".into()), ..test_row("W") };
        let code = review_body(&m, &reviewed, Path::new("/p/review.json"), None);
        assert!(code.contains("程式碼變更") && !code.contains("驗收條件是否具體"));
        assert_eq!(review_title(&m, false), "審查：M");
        m.is_spec = true;
        let spec = review_body(&m, &reviewed, Path::new("/p/review.json"), None);
        assert!(spec.contains("規格文件") && spec.contains("驗收條件是否具體") && spec.contains("git diff a..b"));
        assert!(spec.contains("請審查模組「M」"), "保留同一個開頭，代理（含驗收用的假 claude）才認得出是審查");
        assert_eq!(review_title(&m, true), "審查規格：M（修正後）");
    }

    #[test]
    fn evidence_images_stay_inside_the_card_folder() {
        let project = tempfile::tempdir().unwrap();
        let dir = crate::tasks::task_dir(project.path(), "v");
        std::fs::create_dir_all(dir.join("evidence")).unwrap();
        std::fs::write(dir.join("evidence/ok.png"), [137u8, 80, 78, 71]).unwrap();
        std::fs::write(dir.join("evidence/log.txt"), "x").unwrap();
        std::fs::write(project.path().join("secret.png"), [1u8]).unwrap();
        let report = parse_verify_json(
            r#"{"verdict":"pass","items":[{"criterion":"a","status":"pass","evidence":["evidence/ok.png","evidence/log.txt","../../secret.png","evidence/missing.png","npm test 通過"]}]}"#,
        )
        .unwrap();
        let images = evidence_images(&dir, &report);
        assert_eq!(images.keys().collect::<Vec<_>>(), vec!["evidence/ok.png"]);
        assert!(images["evidence/ok.png"].starts_with("data:image/png;base64,iVBORw"));
    }

    #[test]
    fn verify_json_items_decide_the_verdict() {
        let ok = parse_verify_json(r#"{"verdict":"pass","items":[{"criterion":"a","status":"pass"},{"criterion":"b","status":"manual","notes":"要付款"}]}"#).unwrap();
        assert_eq!(ok.verdict, "pass");
        assert_eq!(ok.items.len(), 2);
        let lied = parse_verify_json(r#"{"verdict":"pass","items":[{"criterion":"a","status":"fail","module_id":"m"}]}"#).unwrap();
        assert_eq!(lied.verdict, "fail", "有 fail 項就以 items 為準");
        assert!(parse_verify_json(r#"{"verdict":"maybe","items":[]}"#).is_err());
        assert!(parse_verify_json(r#"{"verdict":"pass","items":[{"criterion":"a","status":"skipped"}]}"#).is_err());
        assert!(parse_verify_json("\u{feff}{\"verdict\":\"pass\",\"items\":[]}").is_ok(), "BOM");
    }

    fn item_for(module: Option<&str>, status: &str) -> VerifyItem {
        VerifyItem {
            criterion: "c".into(),
            status: status.into(),
            module_id: module.map(Into::into),
            evidence: vec![],
            steps: None,
            expected: None,
            actual: None,
            notes: None,
        }
    }

    /// 有附證據的 pass 條目。
    fn proven(module: &str) -> VerifyItem {
        VerifyItem { evidence: vec!["evidence/a.png".into()], ..item_for(Some(module), "pass") }
    }

    fn report_of(verdict: &str, items: Vec<VerifyItem>) -> VerifyReport {
        VerifyReport { verdict: verdict.into(), project_type: None, items, notes: None }
    }

    /// 實機（ARES GUI To Web）：12 個模組，驗收報告只有 W4 一個模組的條目，卻判「通過」。
    #[test]
    fn a_passing_report_that_skips_modules_needs_attention() {
        let report = report_of("pass", vec![item_for(Some("m1"), "pass"), item_for(None, "pass")]);
        let v = verify_verdict(&report, &["B 後端".to_string(), "C 前端".to_string()], &[]);
        assert_eq!(v.verdict, "attention", "漏了模組就不能算通過");
        assert!(v.reasons.iter().any(|r| r.contains("B 後端") && r.contains("C 前端")), "{:?}", v.reasons);
    }

    #[test]
    fn full_coverage_keeps_the_verdict_and_failures_stay_failures() {
        let pass = verify_verdict(&report_of("pass", vec![proven("m1")]), &[], &[]);
        assert_eq!((pass.verdict.as_str(), pass.reasons.len()), ("pass", 0));
        // 已經有 fail 項：照原本的退回流程走，不改成 attention，也不因漏模組多一條理由。
        let fail = verify_verdict(&report_of("fail", vec![item_for(Some("m1"), "fail")]), &["B 後端".to_string()], &[]);
        assert_eq!(fail.verdict, "fail");
        assert_eq!(fail.reasons, vec!["c".to_string()]);
    }

    /// 快速路徑：指派時帶 fast 的模組，做完不建審查卡、直接算通過。
    async fn fast_module(pool: &SqlitePool, coder: &str, repo: &str, files: usize) -> String {
        let id = store::create_task(pool, "改按鈕顏色", "按鈕改紅色", repo, true, false).await.unwrap();
        agents::assign_task_with(pool, &id, Some(coder), true).await.unwrap();
        store::dispatch_for_test(pool, &id, "tab").await;
        let dir = Path::new(repo);
        let start = head(dir);
        for i in 0..files {
            std::fs::write(dir.join(format!("f{i}.txt")), "x").unwrap();
        }
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "change"]);
        store::set_start_sha(pool, &id, &start).await.unwrap();
        store::set_end_sha(pool, &id, &head(dir)).await.unwrap();
        store::finish_task(pool, &id, "success", None, None).await.unwrap();
        id
    }

    async fn coder_in(pool: &SqlitePool, repo: &str) -> String {
        agents::create_agent(
            pool,
            &agents::NewAgent { kind: "coder", name: "C", role: "r", prompt_prefix: "", project_dir: repo, canvas_x: 0.0, canvas_y: 0.0 },
        )
        .await
        .unwrap()
    }

    fn init_repo() -> tempfile::TempDir {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        git(repo.path(), &["config", "user.email", "t@t"]);
        git(repo.path(), &["config", "user.name", "t"]);
        git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "init"]);
        repo
    }

    #[tokio::test]
    async fn a_small_fast_module_skips_review_and_counts_as_passed() {
        let pool = mem_pool().await;
        let repo = init_repo();
        let dir = repo.path().to_string_lossy().into_owned();
        let coder = coder_in(&pool, &dir).await;
        agent(&pool, "reviewer", "R").await;
        let m = fast_module(&pool, &coder, &dir, FAST_MAX_FILES).await;
        after_card_finished(&pool, Path::new("/p"), &m).await.unwrap();

        let tasks = all(&pool).await;
        assert!(of_kind(&tasks, KIND_REVIEW).is_empty(), "快速模組不建審查卡");
        let module = tasks.iter().find(|t| t.id == m).unwrap();
        assert!(module.fast);
        assert_eq!(module_state(module, &[], true), ModuleState::Passed, "有審查者也算通過");
    }

    #[tokio::test]
    async fn a_fast_module_that_changes_too_much_falls_back_to_review() {
        let pool = mem_pool().await;
        let repo = init_repo();
        let dir = repo.path().to_string_lossy().into_owned();
        let coder = coder_in(&pool, &dir).await;
        agent(&pool, "reviewer", "R").await;
        let m = fast_module(&pool, &coder, &dir, FAST_MAX_FILES + 1).await;
        after_card_finished(&pool, Path::new("/p"), &m).await.unwrap();

        let tasks = all(&pool).await;
        assert_eq!(of_kind(&tasks, KIND_REVIEW).len(), 1, "改太多：補走審查");
        assert!(!tasks.iter().find(|t| t.id == m).unwrap().fast, "快速旗標關掉");
    }

    #[tokio::test]
    async fn the_spec_station_cannot_take_the_fast_path() {
        let pool = mem_pool().await;
        let writer = spec_writer(&pool).await;
        let id = store::create_task(&pool, "x", "y", "/repo", true, false).await.unwrap();
        assert!(agents::assign_task_with(&pool, &id, Some(&writer), true).await.is_err());
        assert!(agents::assign_task_with(&pool, &id, Some(&writer), false).await.is_ok(), "一般指派不受影響");
    }

    #[test]
    fn a_pass_without_evidence_is_unproven_but_manual_and_fail_are_not() {
        let blank = VerifyItem { evidence: vec!["  ".into()], ..item_for(Some("m1"), "pass") };
        let items = vec![
            VerifyItem { criterion: "沒證據".into(), ..item_for(Some("m1"), "pass") },
            VerifyItem { criterion: "證據是空白".into(), ..blank },
            VerifyItem { criterion: "有截圖".into(), ..proven("m1") },
            VerifyItem { criterion: "手動".into(), ..item_for(Some("m1"), "manual") },
            VerifyItem { criterion: "失敗".into(), ..item_for(Some("m1"), "fail") },
        ];
        let report = report_of("pass", items);
        assert_eq!(unproven_items(&report), vec!["沒證據".to_string(), "證據是空白".to_string()]);
    }

    #[test]
    fn a_passing_report_with_unproven_items_needs_attention_and_says_which() {
        let report = report_of("pass", vec![VerifyItem { criterion: "按開始會倒數".into(), ..item_for(Some("m1"), "pass") }]);
        let v = verify_verdict(&report, &[], &unproven_items(&report));
        assert_eq!(v.verdict, "attention");
        assert!(v.reasons.iter().any(|r| r.contains("按開始會倒數") && r.contains("沒有附證據")), "{:?}", v.reasons);
        // 漏模組與缺證據同時存在：兩條理由都要有。
        let both = verify_verdict(&report, &["B 後端".to_string()], &unproven_items(&report));
        assert_eq!(both.reasons.len(), 2, "{:?}", both.reasons);
    }

    #[tokio::test]
    async fn an_incomplete_verification_queues_a_re_verify_with_the_gaps_until_the_round_limit() {
        let pool = mem_pool().await;
        let project = tempfile::tempdir().unwrap();
        let (_c1, _c2, _m1, _m2, verify) = verified_round(&pool, project.path()).await;
        let mut current = verify;
        for round in 1..=MAX_FIX_ROUNDS {
            finish_verify(&pool, project.path(), &current, r#"{"verdict":"pass","items":[{"criterion":"a","status":"pass"}]}"#).await;
            set_verdict(
                &pool,
                &current,
                &ReviewVerdict { verdict: "attention".into(), reasons: vec![format!("缺漏 {round}")], provides: None },
            )
            .await
            .unwrap();
            let events = after_card_finished(&pool, project.path(), &current).await.unwrap();
            assert!(events.is_empty(), "第 {round} 輪還在自動補驗，不打擾使用者：{events:?}");
            let tasks = all(&pool).await;
            let verifies = of_kind(&tasks, KIND_VERIFY);
            let next = verifies.iter().find(|v| v.status == "queued").expect("應該建了新的驗收卡");
            assert!(next.body.contains(&format!("缺漏 {round}")) && next.body.contains("補齊"), "{}", next.body);
            assert_eq!(next.review_of, verifies[0].review_of, "同一個合併結果");
            current = next.id.clone();
        }
        // 超過上限：不再建卡，通知使用者。
        finish_verify(&pool, project.path(), &current, r#"{"verdict":"pass","items":[{"criterion":"a","status":"pass"}]}"#).await;
        set_verdict(&pool, &current, &ReviewVerdict { verdict: "attention".into(), reasons: vec!["還是缺".into()], provides: None }).await.unwrap();
        let before = of_kind(&all(&pool).await, KIND_VERIFY).len();
        let events = after_card_finished(&pool, project.path(), &current).await.unwrap();
        assert_eq!(events, vec![WorkflowEvent::VerifyAttention { verify_id: current.clone(), unowned: 0 }]);
        assert_eq!(of_kind(&all(&pool).await, KIND_VERIFY).len(), before, "超過輪數不再建卡");
    }

    #[test]
    fn the_verify_prompt_requires_evidence_for_every_pass() {
        let m = TaskRow { title: "計時器".into(), body: "按開始倒數".into(), ..test_row("m1") };
        let body = verify_body(&[&m], "", Path::new("/j"), Path::new("/e"));
        assert!(body.contains("pass 的都必須附證據") && body.contains("只讀程式碼不算驗過"), "{body}");
    }

    #[tokio::test]
    async fn modules_without_a_report_item_are_listed_and_manual_counts_as_covered() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let a = done_module(&pool, &c, "A 登入", "e1").await;
        let b = done_module(&pool, &c, "B 報表", "e2").await;
        let _d = done_module(&pool, &c, "D 設定", "e3").await;

        let report = report_of("pass", vec![item_for(Some(&a), "pass"), item_for(Some(&b), "manual")]);
        assert_eq!(uncovered_modules(&pool, &report).await.unwrap(), vec!["D 設定".to_string()], "manual 是明講沒驗，算涵蓋；沒條目才算漏");
        let all_covered = report_of("pass", vec![item_for(Some(&a), "pass"), item_for(Some(&b), "pass"), item_for(Some(&_d), "pass")]);
        assert!(uncovered_modules(&pool, &all_covered).await.unwrap().is_empty());
    }

    fn item_with(module: Option<&str>, criterion: &str) -> VerifyItem {
        VerifyItem { criterion: criterion.into(), ..item_for(module, "pass") }
    }

    /// 實機（單位換算）：驗收者對 convert.js、format.js 兩個模組編了假 id，其他五個都填對，
    /// 系統因此連判三輪「沒涵蓋」，但報告的每一條其實都通過。
    #[tokio::test]
    async fn invented_module_ids_are_mapped_back_by_the_file_named_in_the_item() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let conv = done_module(&pool, &c, "實作 convert.js 調度器（含測試）", "e1").await;
        let fmt = done_module(&pool, &c, "實作 format.js（含測試）", "e2").await;
        let mut report = report_of(
            "pass",
            vec![
                item_with(Some("c0nvert-module-id-placeholder"), "convert.js 調度器：先驗單位、同類、分派"),
                item_with(Some("format-module-id-placeholder"), "format.js formatNumber 10 位有效數字"),
                item_with(None, "主要入口可用"),
            ],
        );
        assert_eq!(repair_module_ids(&pool, &mut report).await.unwrap(), 2);
        assert_eq!(report.items[0].module_id.as_deref(), Some(conv.as_str()));
        assert_eq!(report.items[1].module_id.as_deref(), Some(fmt.as_str()));
        assert_eq!(report.items[2].module_id, None, "本來就沒指定模組的整合條目不動");
        assert!(uncovered_modules(&pool, &report).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_shortened_id_is_mapped_back_by_its_prefix() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let a = done_module(&pool, &c, "A 登入", "e1").await;
        let _b = done_module(&pool, &c, "B 報表", "e2").await;
        let mut report = report_of("pass", vec![item_with(Some(&a[..8]), "登入流程")]);
        assert_eq!(repair_module_ids(&pool, &mut report).await.unwrap(), 1);
        assert_eq!(report.items[0].module_id.as_deref(), Some(a.as_str()));
    }

    /// 猜錯比不猜更糟：條目同時提到兩個模組的檔案、或根本沒線索時，維持原樣讓系統照舊判「沒涵蓋」。
    #[tokio::test]
    async fn ambiguous_or_clueless_items_are_left_alone_and_valid_ids_are_never_touched() {
        let pool = mem_pool().await;
        let c = agent(&pool, "coder", "C1").await;
        let a = done_module(&pool, &c, "實作 length.js（含測試）", "e1").await;
        let _b = done_module(&pool, &c, "實作 weight.js（含測試）", "e2").await;
        let mut report = report_of(
            "pass",
            vec![
                item_with(Some("bogus"), "length.js 與 weight.js 都要驗"),
                item_with(Some("bogus2"), "完全沒有線索的條件"),
                item_with(Some(&a), "weight.js 的行為"),
            ],
        );
        assert_eq!(repair_module_ids(&pool, &mut report).await.unwrap(), 0);
        assert_eq!(report.items[0].module_id.as_deref(), Some("bogus"));
        assert_eq!(report.items[1].module_id.as_deref(), Some("bogus2"));
        assert_eq!(report.items[2].module_id.as_deref(), Some(a.as_str()), "id 本身有效就不重新推測");
    }

    #[test]
    fn the_verify_prompt_says_to_copy_the_module_id_verbatim() {
        let m = TaskRow { title: "計時器".into(), body: "按開始倒數".into(), ..test_row("m1") };
        let body = verify_body(&[&m], "", Path::new("/j"), Path::new("/e"));
        assert!(body.contains("原樣") && body.contains("不要自己編"), "{body}");
    }

    #[test]
    fn the_verify_prompt_requires_every_module_to_have_an_item() {
        let m = TaskRow { title: "計時器".into(), body: "按開始倒數".into(), ..test_row("m1") };
        let body = verify_body(&[&m], "", Path::new("/j"), Path::new("/e"));
        assert!(body.contains("每個模組都至少要有一條"), "{body}");
        assert!(body.contains("需處理"), "要說清楚漏掉的後果：{body}");
    }

    /// 規格沒寫「打開首頁要能看到畫面」時，驗收者也要先確認入口能用（實測：驗收通過，使用者一開根網址卻是空白）。
    #[test]
    fn the_verify_prompt_always_asks_for_an_entry_point_smoke_test() {
        let m = TaskRow { title: "計時器".into(), body: "按開始倒數".into(), ..test_row("m1") };
        let body = verify_body(&[&m], "規格：倒數 25 分鐘", Path::new("/j"), Path::new("/e"));
        assert!(body.contains("主要入口"), "{body}");
        assert!(body.contains("不管規格有沒有寫"), "{body}");
        let no_spec = verify_body(&[&m], "", Path::new("/j"), Path::new("/e"));
        assert!(no_spec.contains("主要入口"), "沒有規格時也要有：{no_spec}");
    }

    #[test]
    fn the_verify_prompt_lists_modules_evidence_dir_and_project_types() {
        let m = TaskRow { title: "計時器".into(), body: "按開始倒數".into(), ..test_row("m1") };
        let body = verify_body(&[&m], "規格：倒數 25 分鐘", Path::new("/p/tasks/v/verify.json"), Path::new("/p/tasks/v/evidence"));
        for needle in ["[m1] 計時器", "按開始倒數", "規格：倒數 25 分鐘", "/p/tasks/v/verify.json", "/p/tasks/v/evidence", "網頁前端", "manual", "module_id", "mcp__playwright", "install-browser chrome-for-testing"] {
            assert!(body.contains(needle), "缺少 {needle}：{body}");
        }
        let no_spec = verify_body(&[&m], "", Path::new("/j"), Path::new("/e"));
        assert!(!no_spec.contains("規格全文"), "沒有規格就不放規格段落");
    }

    #[test]
    fn a_verification_fix_carries_the_failed_items() {
        let m = TaskRow { title: "計時器".into(), body: "原始需求內容".into(), ..test_row("m1") };
        let item = VerifyItem {
            criterion: "按開始會倒數".into(),
            status: "fail".into(),
            module_id: Some("m1".into()),
            evidence: vec!["evidence/start.png".into()],
            steps: Some("1. 按開始".into()),
            expected: Some("25:00 開始倒數".into()),
            actual: Some("沒反應".into()),
            notes: None,
        };
        let body = verify_fix_body(&m, &[&item], "v1", 1);
        for needle in ["計時器", "按開始會倒數", "1. 按開始", "25:00 開始倒數", "沒反應", "tasks/v1/evidence/start.png", "第 1 輪", "原始需求內容"] {
            assert!(body.contains(needle), "缺少 {needle}：{body}");
        }
    }

    /// 模組鏈上的一張卡：種類、狀態、結果、判定、所屬模組、接在哪張後面。
    fn link(id: &str, kind: &str, status: &str, outcome: Option<&str>, verdict: Option<&str>, review_of: Option<&str>) -> TaskRow {
        TaskRow {
            card_kind: kind.into(),
            status: status.into(),
            outcome: outcome.map(Into::into),
            verdict: verdict.map(Into::into),
            module_id: (kind != KIND_WORK).then(|| "m".to_string()),
            review_of: review_of.map(Into::into),
            ..test_row(id)
        }
    }

    #[test]
    fn a_fix_from_verification_reopens_a_passed_module() {
        let m = link("m", KIND_WORK, "done", Some("success"), None, None);
        let r = link("r", KIND_REVIEW, "done", Some("success"), Some("pass"), Some("m"));
        assert_eq!(module_state(&m, &[r.clone()], true), ModuleState::Passed);
        let f = link("f", KIND_FIX, "queued", None, None, Some("r"));
        assert_eq!(module_state(&m, &[r.clone(), f], true), ModuleState::FixQueued);
        let f_done = link("f", KIND_FIX, "done", Some("success"), None, Some("r"));
        assert_eq!(module_state(&m, &[r.clone(), f_done.clone()], true), ModuleState::AwaitingReview);
        let r2 = link("r2", KIND_REVIEW, "done", Some("success"), Some("pass"), Some("f"));
        assert_eq!(module_state(&m, &[r, f_done, r2], true), ModuleState::Passed);
    }

    #[test]
    fn without_a_reviewer_a_verification_fix_hangs_off_the_module() {
        let m = link("m", KIND_WORK, "done", Some("success"), None, None);
        let f = link("f", KIND_FIX, "running", None, None, Some("m"));
        assert_eq!(module_state(&m, &[f], false), ModuleState::Coding);
    }

    #[test]
    fn verification_fixes_do_not_count_as_review_rounds() {
        // 審查 pass → 驗收修正 → 審查 fail → 修正 → 審查 fail：審查退回只算 2 次，還沒到上限。
        let m = link("m", KIND_WORK, "done", Some("success"), None, None);
        let chain = vec![
            link("r1", KIND_REVIEW, "done", Some("success"), Some("pass"), Some("m")),
            link("f1", KIND_FIX, "done", Some("success"), None, Some("r1")),
            link("r2", KIND_REVIEW, "done", Some("success"), Some("fail"), Some("f1")),
            link("f2", KIND_FIX, "done", Some("success"), None, Some("r2")),
            link("r3", KIND_REVIEW, "done", Some("success"), Some("fail"), Some("f2")),
        ];
        assert_eq!(module_state(&m, &chain, true), ModuleState::FixQueued);
    }

    pub(crate) fn test_row(id: &str) -> TaskRow {
        TaskRow {
            id: id.into(), title: id.into(), body: "需求".into(), project_dir: "/r".into(), status: "done".into(),
            parallel_ok: true, interactive: false, sort_order: 0.0, outcome: Some("success".into()), tab_id: None,
            transcript_path: None, error_message: None, created_at: String::new(), dispatched_at: None,
            finished_at: None, ai_summary: None, archived_at: None, session_id: None, session_path: None,
            use_bridge: false, bridge_tiers: None, label: None, worktree_path: None, worktree_branch: None,
            isolate_worktree: None, agent_id: None, start_sha: None, end_sha: None, card_kind: "work".into(),
            module_id: None, review_of: None, verdict: None, review_reasons: None, module_override: false,
            is_spec: false, from_spec: None, order_id: None, quota_wait_at: None, depends_on: None, assigned_from: None, assigned_at: None, premerged: None, reply_wait_at: None, resume_session: false, cli: None, model: None, provides: None, fast: false, claimed_by: None,
        }
    }
}
