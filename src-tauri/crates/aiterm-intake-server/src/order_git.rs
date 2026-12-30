//! 工單的 git 操作：分支、工作資料夾、整合（併入主線與各工程師的成果）、解衝突、進主線與清理。
//!
//! 每張工單一條整合分支 `order/<工單12碼>`；每位工程師在該工單各有一條 `agent-order/<工單12碼>/<Agent12碼>`。
//! 都從工單開工時的主線版本拉出，所以不同工單的改動不會互相混入。
use crate::runner::{self, git, Mode, RunnerSettings, SessionUse};
use crate::state::AppState;
use aiterm_intake_core::board_store::{self as bs, BoardAgent, BoardCard};
use aiterm_intake_core::config::Config as IntakeConfig;
use aiterm_intake_core::orders::{self, short, Order, CONFLICT_LABEL, KIND_INTEGRATE, KIND_REPAIR};
use aiterm_intake_core::{filter, order_store, verify};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 同一個衝突最多請 AI 解幾次。
const CONFLICT_ATTEMPTS: usize = 2;

pub fn order_branch(order_id: &str) -> String {
    format!("order/{}", short(order_id))
}

pub fn agent_branch(order_id: &str, agent_id: &str) -> String {
    format!("agent-order/{}/{}", short(order_id), short(agent_id))
}

pub fn order_worktree(st: &AppState, order_id: &str) -> PathBuf {
    st.data_dir.join("worktrees").join(format!("order-{}", short(order_id)))
}

pub fn agent_worktree(st: &AppState, order_id: &str, agent_id: &str) -> PathBuf {
    st.data_dir.join("worktrees").join(format!("order-{}-{}", short(order_id), short(agent_id)))
}

/// 工作資料夾目前所在的分支與版本。不是 git、沒有 commit、或不在任何分支上都是錯誤。
pub async fn head(work_dir: &Path) -> Result<(String, String), String> {
    let branch = git(work_dir, &["symbolic-ref", "--short", "HEAD"]).await.map_err(|_| "工作資料夾不是 git 程式庫，或不在任何分支上".to_string())?;
    let sha = git(work_dir, &["rev-parse", "--verify", "HEAD"]).await.map_err(|_| "工作資料夾的 git 程式庫還沒有任何提交".to_string())?;
    Ok((branch.trim().to_string(), sha.trim().to_string()))
}

/// 主線（開工時所在的分支）現在的版本。
pub async fn main_sha(work_dir: &Path, o: &Order) -> Result<String, String> {
    let b = o.target_branch.as_deref().unwrap_or_default();
    git(work_dir, &["rev-parse", "--verify", &format!("refs/heads/{b}")]).await.map(|s| s.trim().to_string()).map_err(|_| format!("找不到主線分支「{b}」"))
}

async fn branch_exists(work_dir: &Path, branch: &str) -> bool {
    git(work_dir, &["rev-parse", "--verify", &format!("refs/heads/{branch}")]).await.is_ok()
}

/// `sha` 已經包含在 `of` 裡嗎。
pub async fn contains(work_dir: &Path, sha: &str, of: &str) -> bool {
    git(work_dir, &["merge-base", "--is-ancestor", sha, of]).await.is_ok()
}

/// 這張卡要在哪個工作資料夾做：整合後的修正在工單分支上，其餘在工程師於該工單的分支上。
pub async fn worktree_for(st: &AppState, work_dir: &Path, o: &Order, card: &BoardCard, agent: &BoardAgent) -> Result<PathBuf, String> {
    let root = match card.module_id.as_deref() {
        Some(m) => bs::get_card(&st.pools.intake, m).await.map_err(|e| e.to_string())?.ok_or("找不到這張卡所屬的模組")?,
        None => card.clone(),
    };
    if matches!(root.card_kind.as_str(), KIND_INTEGRATE | KIND_REPAIR) {
        return ensure_order_worktree(st, work_dir, o).await;
    }
    let base = o.base_sha.as_deref().ok_or("工單沒有記下起始版本")?;
    crate::orchestrator::ensure_worktree(work_dir, &agent_worktree(st, &o.id, &agent.id), &agent_branch(&o.id, &agent.id), base).await
}

async fn ensure_order_worktree(st: &AppState, work_dir: &Path, o: &Order) -> Result<PathBuf, String> {
    let base = o.base_sha.as_deref().ok_or("工單沒有記下起始版本")?;
    crate::orchestrator::ensure_worktree(work_dir, &order_worktree(st, &o.id), &order_branch(&o.id), base).await
}

/// 回到乾淨的已提交狀態（上次被打斷的合併、測試產生的檔案）。被 git 忽略的檔案（相依套件）保留。
async fn tidy(wt: &Path) -> Result<(), String> {
    let _ = git(wt, &["merge", "--abort"]).await;
    git(wt, &["reset", "--hard", "-q"]).await?;
    git(wt, &["clean", "-fdq"]).await?;
    Ok(())
}

/// 整合卡：併入最新主線與各工程師的成果，然後跑測試。沒有衝突就不會呼叫 Claude。
/// 測試結果寫在卡片的 `verdict`；做完把整合版本記到工單上。
pub async fn run_integrate(st: &AppState, settings: &RunnerSettings, cfg: &IntakeConfig, work_dir: &Path, o: &Order, agent: &BoardAgent, card: &BoardCard) -> Result<String, String> {
    let pool = &st.pools.intake;
    let wt = ensure_order_worktree(st, work_dir, o).await?;
    tidy(&wt).await?;
    // 被打斷後重做：起點沿用第一次的，之前已經解掉的衝突才會一起被審查。
    let start = match card.start_sha.clone() {
        Some(s) => s,
        None => git(&wt, &["rev-parse", "HEAD"]).await?.trim().to_string(),
    };
    bs::set_shas(pool, &card.id, Some(&start), None).await.map_err(|e| e.to_string())?;

    let main = main_sha(work_dir, o).await?;
    let job = Merge { st, settings, cfg, o, agent, card, wt: &wt };
    job.merge(&main, "最新的主線", false).await?;
    let agents = bs::list_agents(pool, &card.project_id).await.map_err(|e| e.to_string())?;
    for a in agents.iter().filter(|a| a.kind == "coder") {
        let b = agent_branch(&o.id, &a.id);
        if branch_exists(work_dir, &b).await {
            job.merge(&b, &format!("「{}」的成果", a.name), true).await?;
        }
    }
    let end = git(&wt, &["rev-parse", "HEAD"]).await?.trim().to_string();

    let cmd = cfg.verify_command.trim();
    let (passed, note) = if cmd.is_empty() {
        (true, "整合完成；專案沒有設定測試指令，沒有執行測試".to_string())
    } else {
        let t = verify::run_command(&wt, cmd, Duration::from_secs(cfg.verify_timeout_secs.clamp(1, 600))).await;
        tidy(&wt).await?;
        let head = if t.passed { "整合完成，測試通過" } else if t.timed_out { "整合後的測試逾時" } else { "整合後的測試沒有通過" };
        (t.passed, format!("{head}：{cmd}\n{}", filter::redact(&t.tail)))
    };
    bs::set_shas(pool, &card.id, Some(&start), Some(&end)).await.map_err(|e| e.to_string())?;
    bs::set_verdict(pool, &card.id, if passed { "pass" } else { "fail" }, &[]).await.map_err(|e| e.to_string())?;
    order_store::set_integrated(pool, &o.id, &end, &main).await.map_err(|e| e.to_string())?;
    Ok(note)
}

struct Merge<'a> {
    st: &'a AppState,
    settings: &'a RunnerSettings,
    cfg: &'a IntakeConfig,
    o: &'a Order,
    agent: &'a BoardAgent,
    card: &'a BoardCard,
    wt: &'a Path,
}

impl Merge<'_> {
    async fn merge(&self, what: &str, label: &str, no_ff: bool) -> Result<(), String> {
        if contains(self.wt, what, "HEAD").await {
            return Ok(());
        }
        let msg = format!("工單「{}」：合併{label}", self.o.title.chars().take(40).collect::<String>());
        let mut args = vec!["merge", "-m", msg.as_str()];
        if no_ff {
            args.push("--no-ff");
        }
        args.push(what);
        let Err(e) = git(self.wt, &args).await else { return Ok(()) };
        let files: Vec<String> = git(self.wt, &["-c", "core.quotepath=off", "diff", "--name-only", "--diff-filter=U"]).await?.lines().map(str::to_string).filter(|l| !l.is_empty()).collect();
        if files.is_empty() {
            let _ = git(self.wt, &["merge", "--abort"]).await;
            return Err(format!("合併{label}失敗：{e}"));
        }
        let r = self.resolve(label, &files).await;
        if r.is_err() {
            let _ = git(self.wt, &["merge", "--abort"]).await;
        }
        r
    }

    async fn resolve(&self, label: &str, files: &[String]) -> Result<(), String> {
        let status = git(self.wt, &["-c", "core.quotepath=off", "status", "--porcelain"]).await?;
        // 兩邊都改、卻沒有衝突標記的是二進位檔：AI 沒辦法合，不能默默採用其中一邊。
        let binary: Vec<&String> = files.iter().filter(|f| status.lines().any(|l| (l.starts_with("UU ") || l.starts_with("AA ")) && l[3..].trim_matches('"') == f.as_str()) && !self.marked(f)).collect();
        if !binary.is_empty() {
            return Err(format!("合併{label}時，這些檔案兩邊都改過而且無法自動合併（例如圖片）：{}", binary.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("、")));
        }
        let pool = &self.st.pools.intake;
        order_store::set_label(pool, &self.card.id, CONFLICT_LABEL).await.map_err(|e| e.to_string())?;
        let mode = Mode::Edit { verify_command: self.cfg.verify_command.clone() };
        for attempt in 1..=CONFLICT_ATTEMPTS {
            let prompt = orders::conflict_prompt(&self.agent.prompt_prefix, self.o, label, files, attempt);
            // 對話 id 讓 server 被強制結束後認得出孤兒 Claude；這裡不接續對話，重來時從乾淨的狀態重做。
            let sid = uuid::Uuid::new_v4().to_string();
            bs::set_session(pool, &self.card.id, &sid, None).await.map_err(|e| e.to_string())?;
            let run = runner::exec_claude_attached(self.settings, self.wt, &mode, &runner::Attach::default(), &prompt, self.agent.model.as_deref(), &SessionUse::New(sid.clone())).await;
            runner::remove_session_file(&sid);
            let answer = run?.text;
            for f in orders::files_to_delete(&answer, files) {
                let _ = std::fs::remove_file(self.wt.join(f));
            }
            if !files.iter().any(|f| self.marked(f)) {
                git(self.wt, &["add", "-A"]).await?;
                git(self.wt, &["commit", "-q", "--no-edit"]).await?;
                return Ok(());
            }
        }
        Err(format!("合併{label}時的衝突，AI 試了 {CONFLICT_ATTEMPTS} 次仍沒有解完：{}", files.join("、")))
    }

    fn marked(&self, file: &str) -> bool {
        std::fs::read(self.wt.join(file)).map(|b| orders::has_markers(&String::from_utf8_lossy(&b))).unwrap_or(false)
    }
}

/// 審查「解衝突」用的差異：只含合併時人為（AI）決定的部分，不含主線與工程師原本的改動。
/// 用 `--remerge-diff`（從衝突標記到解完的結果）；`--cc` 會省略「直接採用其中一邊」的地方，
/// 正好漏掉最該抓的錯——把另一邊的修改丟掉。git 2.35 以前沒有這個選項，改給相對兩邊的完整差異。
pub async fn conflict_diff(work_dir: &Path, start: &str, end: &str) -> Result<String, String> {
    let merges = git(work_dir, &["rev-list", "--merges", "--first-parent", "--reverse", &format!("{start}..{end}")]).await?;
    let mut out = String::new();
    for m in merges.lines() {
        let shown = match git(work_dir, &["show", "--remerge-diff", "--format=### %s", m]).await {
            Ok(d) => d,
            Err(_) => git(work_dir, &["show", "-m", "--format=### %s", m]).await?,
        };
        out.push_str(&shown);
        out.push('\n');
    }
    Ok(out)
}

/// `git diff --name-status` 的每一行。
pub async fn changed_files(work_dir: &Path, main: &str, sha: &str) -> Result<Vec<String>, String> {
    Ok(git(work_dir, &["-c", "core.quotepath=off", "diff", "--name-status", &format!("{main}...{sha}")]).await?.lines().map(str::to_string).collect())
}

/// 工單成果相對主線的檔案清單與差異。
pub async fn diff(work_dir: &Path, main: &str, sha: &str, limit: usize) -> Result<(Vec<String>, String, bool), String> {
    let range = format!("{main}...{sha}");
    let files = changed_files(work_dir, main, sha).await?;
    let patch = git(work_dir, &["diff", &range]).await?;
    let cut = patch.chars().count() > limit;
    Ok((files, patch.chars().take(limit).collect(), cut))
}

/// 清掉工單的工作資料夾與分支。主線與其他工單不受影響。
pub async fn cleanup(st: &AppState, work_dir: &Path, order_id: &str) {
    let name = format!("order-{}", short(order_id));
    let root = st.data_dir.join("worktrees");
    let dirs: Vec<PathBuf> = std::fs::read_dir(&root)
        .map(|d| d.flatten().filter(|e| e.file_name().to_str().is_some_and(|n| n == name || n.starts_with(&format!("{name}-")))).map(|e| e.path()).collect())
        .unwrap_or_default();
    for wt in dirs {
        let _ = git(work_dir, &["worktree", "remove", "--force", &wt.to_string_lossy()]).await;
        let _ = std::fs::remove_dir_all(&wt);
    }
    let _ = git(work_dir, &["worktree", "prune"]).await;
    let _ = git(work_dir, &["branch", "-D", &order_branch(order_id)]).await;
    let list = git(work_dir, &["for-each-ref", "--format=%(refname:short)", &format!("refs/heads/agent-order/{}", short(order_id))]).await.unwrap_or_default();
    for b in list.lines() {
        let _ = git(work_dir, &["branch", "-D", b]).await;
    }
}
