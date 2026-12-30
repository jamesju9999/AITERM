//! 全新系統：把一份需求變成專案、程式庫、AI 團隊與第一張工單。
//! 規格：`docs/superpowers/specs/2026-12-30-factory-new-systems-design.md`。
//!
//! 順序固定：程式庫建在暫存名稱 → 工單與「待完成」同一筆交易 → 改成正式名稱、放團隊與設定 → 專案出現。
//! 交易之前中斷就當沒發生（清掉暫存）；之後中斷，下一輪接著做完，重做不會重複。
use crate::order_drop;
use crate::runner::git;
use crate::state::AppState;
use aiterm_intake_core::board_store::{self as bs, NewAgent};
use aiterm_intake_core::config;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::new_projects::{self as np, Making, Settings};
use aiterm_intake_core::order_store;
use aiterm_intake_core::orders::{Order, OrderSettings};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TMP: &str = ".aiterm-new-";
/// 測試指令要先裝相依套件，給到上限。
const TEST_TIMEOUT: u64 = 600;

const IGNORE: &str = "# 相依套件與編譯產物\nnode_modules/\ndist/\ntarget/\nobj/\n__pycache__/\n.venv/\n\n# 本機設定與密碼\n.env\n.env.local\n\n*.log\n.DS_Store\n";

struct Member {
    kind: &'static str,
    name: &'static str,
    role: &'static str,
    spec: bool,
    model: Option<&'static str>,
    at: (f64, f64),
}

/// 只放一位工程師：空的程式庫要先有骨架，多位同時開工會各建一套。
const TEAM: [Member; 5] = [
    Member { kind: "coder", name: "規格撰寫師", model: None, spec: true, at: (0.0, 0.0), role: "你是規格撰寫師。根據卡片的需求撰寫規格文件（Markdown），內容包含目標、範圍、技術選擇、資料模型、API 與介面、畫面流程、任務拆分、驗收條件與待確認事項。只寫規格，不要實作程式碼。" },
    Member { kind: "coder", name: "工程師", model: None, spec: false, at: (0.0, 210.0), role: "你是軟體工程師。依規格與任務內容實作，沿用專案既有的結構與寫法，並為新功能補上自動測試。不要改動任務以外的東西，也不要把密碼或金鑰寫進程式。" },
    Member { kind: "reviewer", name: "審核者", model: Some("sonnet"), spec: false, at: (320.0, 0.0), role: "你是審核者，負責檢核工程師交出的成果（程式碼或規格），依照每張審查卡寫的檢核重點判斷。只有正確性錯誤、不符需求、缺少關鍵內容、前後矛盾，或實際可利用的資安風險才判定不通過；風格與用詞建議寫進 reasons 但仍判定通過。不要修改任何檔案。" },
    Member { kind: "orchestrator", name: "協調者", model: None, spec: false, at: (640.0, 0.0), role: "你是協調者。把核准的規格拆成能依序完成的任務，寫清楚每個任務的範圍、驗收條件與先後關係。" },
    Member { kind: "verifier", name: "驗收者", model: Some("sonnet"), spec: false, at: (960.0, 0.0), role: "你是驗收者。照規格的驗收條件實際執行與操作成果，每一條都附上證據。" },
];

fn db(e: sqlx::Error) -> String {
    format!("資料庫錯誤：{e}")
}

#[derive(Debug)]
pub enum Refusal {
    /// 這份需求不能收。
    Refuse(String),
    /// 之後再試就可以。
    Later(String),
}

/// 還沒讀文件之前就能判斷的：功能有沒有開、同名專案、數量上限。
pub async fn check(st: &AppState, s: &Settings, name: &str) -> Result<(), Refusal> {
    if !s.on() {
        return Err(Refusal::Later("還沒設定新程式庫要放在哪個資料夾".into()));
    }
    if name.is_empty() {
        return Err(Refusal::Refuse("看不出系統的名稱，請改檔名後再投一次".into()));
    }
    let pool = &st.pools.intake;
    let projects = crate::routes_data::project_list(st).await;
    let making = np::unfinished(pool).await.map_err(|e| Refusal::Later(db(e)))?;
    let same = |n: &str| n.trim().to_lowercase() == name.to_lowercase();
    if projects.iter().any(|p| same(&p.name)) || making.iter().any(|m| same(&m.name)) {
        return Err(Refusal::Refuse(format!("已經有同名的專案「{name}」。改版請投到那個專案；要重來請先刪除那個專案，或換一個名稱")));
    }
    let open = np::open_projects(pool).await.map_err(|e| Refusal::Later(db(e)))?;
    let n = open.iter().filter(|id| projects.iter().any(|p| p.id == **id) || making.iter().any(|m| m.project_id == **id)).count();
    if n as i64 >= np::MAX_OPEN {
        return Err(Refusal::Later(format!("已經有 {n} 個新系統還沒完成第一張工單，等其中一個完成或取消後才會開始「{name}」")));
    }
    Ok(())
}

/// 建立新系統。文件要先用 `order_id` 存好；失敗時由呼叫端清掉文件。
pub async fn create(st: &AppState, order_id: &str, name: &str, requirement: &str, by: (&str, &str), drop: Option<(&str, &str)>) -> Result<Order, Refusal> {
    let _one = st.new_systems.lock().await;
    let s = np::settings(&st.pools.intake).await;
    check(st, &s, name).await?;
    let pid = uuid::Uuid::new_v4().to_string();
    let tmp = Path::new(&s.repo_root).join(format!("{TMP}{pid}"));
    let made = match make_repo(&tmp, name).await {
        Ok(()) => {
            let m = Making { project_id: pid.clone(), order_id: order_id.into(), name: name.into(), tmp_dir: tmp.to_string_lossy().into_owned(), work_dir: None };
            np::create(&st.pools.intake, &m, &np::requirement(requirement), by.0, by.1, drop).await.map(|o| (m, o)).map_err(db)
        }
        Err(e) => Err(format!("建立不了程式庫：{e}")),
    };
    let (m, o) = match made {
        Ok(x) => x,
        Err(e) => {
            let _ = tokio::fs::remove_dir_all(&tmp).await;
            return Err(Refusal::Later(e));
        }
    };
    crate::audit::record(&st.pools.server, by.0, "project.create_new", &pid).await;
    // 工單已經成立：這裡失敗由下一輪接著做，不能回報失敗讓人再建一次。
    if let Err(e) = finish(st, &m).await {
        log::warn!("新系統「{name}」還沒準備好，稍後再試：{e}");
    }
    Ok(o)
}

async fn make_repo(dir: &Path, name: &str) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    tokio::fs::create_dir(dir).await.map_err(io)?;
    git(dir, &["init", "-q"]).await?;
    // 舊版 git 沒有 `init -b`。
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]).await?;
    tokio::fs::write(dir.join("README.md"), format!("# {name}\n\n規格在 `docs/specs/`。\n")).await.map_err(io)?;
    tokio::fs::write(dir.join(".gitignore"), IGNORE).await.map_err(io)?;
    git(dir, &["add", "--", "README.md", ".gitignore"]).await?;
    git(dir, &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "建立專案"]).await?;
    Ok(())
}

/// 把程式庫改成正式的名稱；回傳專案資料夾。
async fn settle_repo(st: &AppState, m: &Making) -> Result<String, String> {
    let tmp = PathBuf::from(&m.tmp_dir);
    if let Some(w) = &m.work_dir {
        if !tmp.exists() {
            return if Path::new(w).is_dir() { Ok(w.clone()) } else { Err(format!("找不到新系統「{}」的程式庫：{w}", m.name)) };
        }
    }
    if !tmp.is_dir() {
        return Err(format!("找不到新系統「{}」的程式庫：{}", m.name, tmp.display()));
    }
    let root = tmp.parent().ok_or("程式庫的位置不正確")?;
    let base = np::safe_folder(&m.name);
    // 不動別人的東西：名稱被用掉就加編號。
    let dest = (1..).map(|n| root.join(if n == 1 { base.clone() } else { format!("{base}-{n}") })).find(|p| p.symlink_metadata().is_err()).expect("一定找得到沒用過的名字");
    let w = dest.to_string_lossy().into_owned();
    np::set_work_dir(&st.pools.intake, &m.project_id, &w).await.map_err(db)?;
    tokio::fs::rename(&tmp, &dest).await.map_err(|e| format!("程式庫改不了名稱：{e}"))?;
    Ok(w)
}

/// 做完「待完成」的新專案。每一步都可以重做；最後才寫入專案，之前流程與畫面都看不到它。
async fn finish(st: &AppState, m: &Making) -> Result<(), String> {
    let (pool, pid) = (&st.pools.intake, m.project_id.as_str());
    let work_dir = settle_repo(st, m).await?;
    let have = bs::list_agents(pool, pid).await.map_err(db)?;
    for a in TEAM.iter().filter(|a| !have.iter().any(|h| h.name == a.name)) {
        let new = NewAgent { project_id: pid, kind: a.kind, name: a.name, role: a.name, prompt_prefix: a.role, canvas_x: a.at.0, canvas_y: a.at.1, produces_spec: a.spec, model: a.model, cli: "claude", created_by: order_drop::WHO };
        bs::create_agent(pool, new).await.map_err(db)??;
    }
    let cfg = config::Config { verify_timeout_secs: TEST_TIMEOUT, ..config::load(pool, pid).await };
    config::save(pool, pid, &cfg).await.map_err(db)?;
    crate::orchestrator::set_enabled(pool, pid, true).await.map_err(db)?;
    crate::orchestrator::set_verify_enabled(pool, pid, true).await.map_err(db)?;
    let reviewers = np::settings(pool).await.reviewers;
    order_store::save_settings(pool, pid, &OrderSettings { enabled: true, max_active: 1, reviewers, ..Default::default() }).await.map_err(db)?;
    sqlx::query("INSERT OR IGNORE INTO projects(id, name, work_dir, created_at) VALUES (?,?,?,?)").bind(pid).bind(&m.name).bind(&work_dir).bind(crate::db::now()).execute(&st.pools.server).await.map_err(db)?;
    np::set_ready(pool, pid).await.map_err(db)?;
    st.events.changed();
    Ok(())
}

/// 接著做上次沒做完的，並清掉沒有成立的暫存程式庫。回傳還沒解決的問題。
pub async fn resume(st: &AppState) -> Vec<String> {
    let _one = st.new_systems.lock().await;
    let pool = &st.pools.intake;
    let making = match np::unfinished(pool).await {
        Ok(m) => m,
        Err(e) => return vec![db(e)],
    };
    let mut trouble = Vec::new();
    for m in &making {
        if let Err(e) = finish(st, m).await {
            trouble.push(e);
        }
    }
    let root = np::settings(pool).await.repo_root;
    if !root.is_empty() {
        let keep: Vec<String> = making.iter().map(|m| m.project_id.clone()).collect();
        // 只刪自己取的名字；拿著鎖，所以不會刪到正在建立的。
        let _ = tokio::task::spawn_blocking(move || {
            for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let stale = name.strip_prefix(TMP).is_some_and(|id| uuid::Uuid::parse_str(id).is_ok() && !keep.iter().any(|k| k == id));
                if stale && e.file_type().is_ok_and(|t| t.is_dir()) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        })
        .await;
    }
    trouble
}

/// 儲存設定前檢查新程式庫的位置。
pub async fn check_root(st: &AppState, dir: &str) -> Result<(), String> {
    let path = PathBuf::from(dir);
    if !path.is_absolute() {
        return Err("新程式庫的位置要填 server 上的完整路徑".into());
    }
    let used = order_drop::used_dirs(st, None).await;
    let job = tokio::task::spawn_blocking(move || {
        let real = path.canonicalize().map_err(|e| format!("找不到新程式庫的位置（要是 server 看得到的路徑）：{e}"))?;
        if !real.is_dir() {
            return Err("新程式庫的位置不是資料夾".to_string());
        }
        // 反過來包含它們可以：很多人把所有程式庫放在同一層。
        if let Some((_, what)) = used.iter().find(|(p, _)| real.starts_with(p.canonicalize().unwrap_or_else(|_| p.clone()))) {
            return Err(format!("新程式庫不能放在{what}裡面，請另外選一個資料夾"));
        }
        let probe = real.join(format!("{TMP}{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&probe).and_then(|()| std::fs::remove_dir(&probe)).map_err(|e| format!("server 不能寫入新程式庫的位置：{e}"))
    });
    tokio::time::timeout(Duration::from_secs(20), job).await.map_err(|_| "新程式庫的位置沒有回應，請確認磁碟是否連線".to_string())?.map_err(|e| e.to_string())??;
    let home = PathBuf::from(dir);
    git(&home, &["--version"]).await.map(|_| ()).map_err(|_| "server 上沒有安裝 git，無法建立程式庫".to_string())
}

/// 同一次儲存的兩個路徑：投件資料夾不能包含程式庫（會把程式庫當成投件）。
pub fn check_pair(root: &str, drop: &str) -> Result<(), String> {
    let real = |p: &str| Path::new(p).canonicalize().unwrap_or_else(|_| p.into());
    if !root.is_empty() && !drop.is_empty() && real(root).starts_with(real(drop)) {
        return Err("投件資料夾不能包含新程式庫的位置，請分開放".into());
    }
    Ok(())
}

/// 這張工單的規格提議的測試指令。`None`＝不適用（不是新系統的第一張，或專案已經有測試指令）；空字串＝規格沒寫。
pub async fn proposed_test(st: &AppState, o: &Order, spec: &str) -> Option<String> {
    let pool = &st.pools.intake;
    if !np::is_first_order(pool, &o.id).await.unwrap_or(false) || !config::load(pool, &o.project_id).await.verify_command.trim().is_empty() {
        return None;
    }
    Some(np::test_command(spec).unwrap_or_default())
}

/// 規格核准時套用它提議的測試指令。
pub async fn adopt_test(st: &AppState, o: &Order, spec: &str, by: &str) -> Result<(), String> {
    let Some(cmd) = proposed_test(st, o, spec).await.filter(|c| !c.is_empty()) else { return Ok(()) };
    let mut cfg = config::load(&st.pools.intake, &o.project_id).await;
    cfg.verify_command = cmd.clone();
    config::save(&st.pools.intake, &o.project_id, &cfg).await.map_err(db)?;
    crate::audit::record(&st.pools.server, by, "project.test_command", &format!("{} {cmd}", o.project_id)).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_team_meets_every_order_requirement() {
        for kind in ["reviewer", "orchestrator", "verifier"] {
            assert_eq!(TEAM.iter().filter(|m| m.kind == kind).count(), 1);
        }
        assert_eq!(TEAM.iter().filter(|m| m.kind == "coder" && m.spec).count(), 1);
        assert_eq!(TEAM.iter().filter(|m| m.kind == "coder" && !m.spec).count(), 1);
    }
}
