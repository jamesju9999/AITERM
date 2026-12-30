//! 投件口：定時看每個專案的投件資料夾，把放好的文件開成工單；也負責需求文件的存放與交給 AI。
//! 規格：`docs/superpowers/specs/2026-12-30-factory-drop-folder-design.md`。
//!
//! 順序固定：複製到 server → 建工單並記下投件指紋（同一筆交易） → 移走原檔 → 刪掉指紋。
//! 任何一步中斷，下次只補做後面的，不會開第二張、也不會漏掉。
use crate::new_system::Refusal;
use crate::state::AppState;
use aiterm_intake_core::board_store::BoardCard;
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::new_projects as np;
use aiterm_intake_core::office_copies::{self, Area, Source};
use aiterm_intake_core::order_drop::{self as drop, Entry, Settler, Trouble};
use aiterm_intake_core::order_files::{self as of, Doc, DocInfo};
use aiterm_intake_core::order_notices::Kind;
use aiterm_intake_core::order_store::{self, NewOrder};
use aiterm_intake_core::reply_attach;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 資料夾投件的開立人。
pub const WHO: &str = "投件資料夾";
const EVERY: Duration = Duration::from_secs(10);
/// 檔案與子資料夾多久沒有變動才收。
pub const FILE_WAIT: Duration = Duration::from_secs(30);
pub const DIR_WAIT: Duration = Duration::from_secs(60);
/// 讀取 Office 檔的內容最多等多久；大檔案要一個一個轉。
const CONVERT_LIMIT: Duration = Duration::from_secs(600);
/// 一次收件做超過這麼久就告訴管理員：檔案很大，或網路磁碟卡住了。
const SLOW: Duration = Duration::from_secs(180);

#[derive(Default)]
pub struct Drops {
    /// 每個專案最近一次的狀況；`None`＝正常。
    problems: parking_lot::Mutex<HashMap<String, String>>,
    /// server 啟動後看過的專案；還沒看過的不知道有沒有問題。
    checked: parking_lot::Mutex<HashSet<String>>,
    watch: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<Watch>>>>,
    running: parking_lot::Mutex<HashMap<String, Instant>>,
    task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drops {
    /// 測試用：回到 server 剛啟動、什麼都還沒看過的樣子。
    #[doc(hidden)]
    pub fn forget(&self) {
        self.problems.lock().clear();
        self.checked.lock().clear();
        self.watch.lock().clear();
    }
}

#[derive(Default)]
struct Watch {
    dir: PathBuf,
    settler: Settler,
    /// 不能收、又搬不走的投件（唯讀資料夾）：內容沒變就不再處理。
    stuck: HashMap<String, String>,
}

pub fn problem(st: &AppState, pid: &str) -> Option<String> {
    st.drops.problems.lock().get(pid).cloned()
}

/// server 啟動後看過這個專案的投件資料夾了沒。
pub fn checked(st: &AppState, pid: &str) -> bool {
    st.drops.checked.lock().contains(pid)
}

fn set_problem(st: &AppState, pid: &str, why: Option<String>) {
    st.drops.checked.lock().insert(pid.to_string());
    let mut p = st.drops.problems.lock();
    let before = match &why {
        Some(w) => p.insert(pid.to_string(), w.clone()),
        None => p.remove(pid),
    };
    std::mem::drop(p);
    if before != why {
        if let Some(w) = &why {
            log::warn!("投件資料夾：{w}");
        }
        st.events.changed();
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())
}

// ---- 文件的存放 ----

pub fn dir_of(st: &AppState, order_id: &str) -> PathBuf {
    of::dir_of(&st.data_dir, order_id)
}

pub fn list(st: &AppState, order_id: &str) -> Vec<DocInfo> {
    of::list(&dir_of(st, order_id))
}

fn office_source(dir: &Path) -> Source {
    Source { folder: dir.to_path_buf(), area: Area::Item }
}

pub async fn discard(st: &AppState, order_id: &str) {
    let (dir, office) = (dir_of(st, order_id), st.office_root());
    let _ = blocking(move || {
        if let Some(root) = office {
            office_copies::forget(&office_source(&dir), &root);
        }
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await;
}

/// 存下文件並先把 Office 檔轉成文字。讀不出內容的文件不收：與其讓 AI 猜，不如當場說清楚。
pub async fn store(st: &AppState, order_id: &str, docs: Vec<Doc>) -> Result<Vec<DocInfo>, Trouble> {
    let r = store_inner(st, order_id, docs).await;
    if r.is_err() {
        discard(st, order_id).await;
    }
    r
}

async fn store_inner(st: &AppState, order_id: &str, docs: Vec<Doc>) -> Result<Vec<DocInfo>, Trouble> {
    let dir = dir_of(st, order_id);
    // 組不出唯讀規則就不收：否則會改檔的 AI 也能改到需求文件。
    if reply_attach::outbox_rule(&dir).is_none() {
        return Err(Trouble::Refuse("server 的資料目錄路徑含特殊字元，不能存放需求文件；請管理員改用一般的路徑".into()));
    }
    let to = dir.clone();
    let files = blocking(move || of::save(&to, docs)).await.map_err(Trouble::Later)?.map_err(Trouble::Refuse)?;
    if !files.iter().any(|f| aiterm_intake_core::refs::is_office(Path::new(&f.name))) {
        return Ok(files);
    }
    let root = st.office_root().ok_or_else(|| Trouble::Refuse("server 的資料目錄路徑含特殊字元，無法讀取 Office 檔；請改用 PDF 或文字檔".into()))?;
    let src = office_source(&dir);
    let started = Instant::now();
    // 轉好的會留著，每一輪接著轉剩下的。
    let s = loop {
        office_copies::prepare(&root, vec![src.clone()], None, office_copies::WAIT).await;
        let (a, b) = (src.clone(), root.clone());
        let s = blocking(move || office_copies::status(&a, &b)).await.map_err(Trouble::Later)?;
        if s.pending.is_empty() || !s.failed.is_empty() || started.elapsed() > CONVERT_LIMIT {
            break s;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    if !s.failed.is_empty() {
        return Err(Trouble::Refuse(s.failed.iter().map(|f| format!("讀不出「{}」的內容：{}", f.file, f.reason)).collect::<Vec<_>>().join("\r\n")));
    }
    if !s.pending.is_empty() {
        return Err(Trouble::Refuse(format!("讀取「{}」太久，請拆成比較小的檔案，或改用 PDF", s.pending.join("、"))));
    }
    Ok(files)
}

// ---- 交給 AI ----

#[derive(Default)]
pub struct Docs {
    pub note: String,
    dirs: Vec<String>,
    deny: Vec<String>,
}

impl Docs {
    pub fn give(&self, attach: &mut crate::runner::Attach) {
        attach.dirs.extend(self.dirs.iter().cloned());
        attach.disallow.extend(self.deny.iter().cloned());
    }
}

/// 這張卡所屬工單的需求文件；不是工單的卡或沒有附檔就是空的。
pub async fn for_card(st: &AppState, card: &BoardCard) -> Docs {
    let Some(id) = card.order_id.as_deref() else { return Docs::default() };
    let dir = dir_of(st, id);
    let files = list(st, id);
    if files.is_empty() {
        return Docs::default();
    }
    let office = match st.office_root() {
        Some(root) => office_copies::prepare(&root, vec![office_source(&dir)], None, office_copies::WAIT).await,
        None => Default::default(),
    };
    let dirs: Vec<PathBuf> = std::iter::once(dir.clone()).chain(office.dirs).collect();
    Docs {
        note: format!("{}{}", of::note(&dir, &files), office.note),
        // 規則的格式和「只准寫這裡」相同，放進禁止清單就是「不准寫這裡」。
        // 文件可能要求 AI 去讀密碼檔再寫進規格：機密檔一律讀不到。
        deny: dirs.iter().filter_map(|d| reply_attach::outbox_rule(d)).chain(aiterm_intake_core::confidential::deny_read_rules()).collect(),
        dirs: dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect(),
    }
}

// ---- 資料夾檢查 ----

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// 已經有用途的資料夾與說明；`except` 的投件資料夾不列（正在改的就是它）。
pub(crate) async fn used_dirs(st: &AppState, except: Option<&str>) -> Vec<(PathBuf, String)> {
    let mut used: Vec<(PathBuf, String)> = vec![(st.data_dir.clone(), "server 的資料目錄".into())];
    for p in crate::routes_data::project_list(st).await {
        if let Ok(wd) = crate::orchestrator::work_dir_of(st, &p.id).await {
            used.push((wd, format!("專案「{}」的程式庫", p.name)));
        }
        let other = order_store::settings(&st.pools.intake, &p.id).await.drop_dir;
        if except != Some(p.id.as_str()) && !other.is_empty() {
            used.push((other.into(), format!("專案「{}」的投件資料夾", p.name)));
        }
    }
    let new = np::settings(&st.pools.intake).await.drop_dir;
    if except != Some(np::INBOX) && !new.is_empty() {
        used.push((new.into(), "新專案投件資料夾".into()));
    }
    used
}

/// 儲存設定時檢查投件資料夾，並建立兩個子資料夾。
pub async fn check_dir(st: &AppState, pid: &str, dir: &str) -> Result<(), String> {
    let path = PathBuf::from(dir);
    if !path.is_absolute() {
        return Err("投件資料夾要填 server 上的完整路徑".into());
    }
    let used = used_dirs(st, Some(pid)).await;
    let job = blocking(move || {
        let real = path.canonicalize().map_err(|e| format!("找不到投件資料夾（要是 server 看得到的路徑）：{e}"))?;
        if !real.is_dir() {
            return Err("投件資料夾的路徑不是資料夾".to_string());
        }
        if let Some((_, what)) = used.iter().find(|(p, _)| overlaps(&p.canonicalize().unwrap_or_else(|_| p.clone()), &real)) {
            return Err(format!("投件資料夾不能和{what}互相包含，請另外開一個資料夾"));
        }
        let probe = real.join(format!(".aiterm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(real.join(drop::TAKEN))
            .and_then(|()| std::fs::create_dir_all(real.join(drop::REFUSED)))
            .and_then(|()| std::fs::write(&probe, b""))
            .and_then(|()| std::fs::remove_file(&probe))
            .map_err(|e| format!("server 不能寫入投件資料夾：{e}"))
    });
    tokio::time::timeout(Duration::from_secs(20), job).await.map_err(|_| "投件資料夾沒有回應，請確認網路磁碟是否連線".to_string())??
}

// ---- 收件 ----

/// 看一次這個專案的投件資料夾，回傳開了幾張工單。`pid` 是 `np::INBOX` 時看的是新專案投件資料夾。
pub async fn collect(st: &AppState, pid: &str, now: Instant, file_wait: Duration, dir_wait: Duration) -> usize {
    let mut trouble = Vec::new();
    let (on, drop_dir) = if pid == np::INBOX {
        // 不管有沒有投件資料夾：從審核台建立到一半的也要接著做完。
        trouble = crate::new_system::resume(st).await;
        let s = np::settings(&st.pools.intake).await;
        (s.on(), s.drop_dir)
    } else {
        let s = order_store::settings(&st.pools.intake, pid).await;
        (s.enabled, s.drop_dir)
    };
    if !on || drop_dir.is_empty() {
        st.drops.watch.lock().remove(pid);
        set_problem(st, pid, (!trouble.is_empty()).then(|| trouble.join("；")));
        return 0;
    }
    let dir = PathBuf::from(&drop_dir);
    let watch = st.drops.watch.lock().entry(pid.to_string()).or_default().clone();
    let Ok(mut w) = watch.try_lock() else { return 0 };
    if w.dir != dir {
        *w = Watch { dir: dir.clone(), ..Default::default() };
    }
    let from = dir.clone();
    let entries = match blocking(move || drop::scan(&from)).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            trouble.push(format!("讀不到投件資料夾 {}：{e}", dir.display()));
            set_problem(st, pid, Some(trouble.join("；")));
            return 0;
        }
        Err(e) => {
            trouble.push(e);
            set_problem(st, pid, Some(trouble.join("；")));
            return 0;
        }
    };
    let ready = w.settler.ready(&entries, now, file_wait, dir_wait);
    // 兩個子資料夾還在，才確定看到的是真的投件資料夾，不是網路磁碟斷線後剩下的空資料夾。
    if dir.join(drop::TAKEN).is_dir() {
        let present: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        if let Err(e) = order_store::keep_drops(&st.pools.intake, pid, &present).await {
            trouble.push(format!("資料庫錯誤：{e}"));
            set_problem(st, pid, Some(trouble.join("；")));
            return 0;
        }
    }
    w.stuck.retain(|s, _| entries.iter().any(|e| e.stamp == *s));
    let mut opened = 0;
    trouble.extend(entries.iter().filter(|e| e.open).map(|e| format!("「{}」還在 Office 裡開著，關閉檔案後才會收（已經關了的話，請刪掉旁邊 ~$ 開頭的檔案）", e.name)));
    for e in ready {
        // 已經知道不能收：不重讀內容，只再試著移走。
        if let Some(why) = w.stuck.get(&e.stamp).cloned() {
            match file_away(&dir, drop::REFUSED, &e, Some(why.clone())).await {
                Ok(()) => {
                    w.stuck.remove(&e.stamp);
                    refused(st, pid, &e.name, &why).await;
                }
                Err(m) => trouble.push(format!("{m}（{why}）")),
            }
            continue;
        }
        match take(st, pid, &dir, &e).await {
            Ok(new) => opened += usize::from(new),
            Err(Fail::Stuck(why)) => {
                trouble.push(format!("「{}」移不到「{}」（{why}）", e.name, drop::REFUSED));
                w.stuck.insert(e.stamp.clone(), why);
            }
            Err(Fail::Later(why)) => trouble.push(why),
        }
    }
    set_problem(st, pid, (!trouble.is_empty()).then(|| trouble.join("；")));
    if opened > 0 {
        st.events.changed();
    }
    opened
}

/// 移走之後才通知：移不走的會列在投件資料夾的問題裡，而且每次重啟都會再判斷一次，不能每次都通知。
async fn refused(st: &AppState, pid: &str, name: &str, why: &str) {
    // 還沒有專案，也就沒有 Teams 設定；原因寫在「無法處理」的說明檔。
    if pid == np::INBOX {
        return;
    }
    crate::order_teams::tell(st, pid, Kind::Refused, &format!("📥 投件「{name}」無法處理：{why}")).await;
}

enum Fail {
    Later(String),
    /// 不能收（原因），但也移不走。
    Stuck(String),
}

async fn file_away(dir: &Path, sub: &'static str, e: &Entry, reason: Option<String>) -> Result<(), String> {
    let (dir, e2) = (dir.to_path_buf(), e.clone());
    let when = chrono::Local::now().format("%Y-%m-%d %H%M").to_string();
    blocking(move || drop::file_away(&dir, sub, &e2, &when, reason.as_deref())).await?.map(|_| ()).map_err(|err| format!("「{}」移不到「{sub}」：{err}", e.name))
}

/// 移到「無法處理」並附上原因。
async fn refuse(st: &AppState, pid: &str, dir: &Path, e: &Entry, why: String) -> Result<bool, Fail> {
    crate::audit::record(&st.pools.server, WHO, "order.refuse", &e.name).await;
    if file_away(dir, drop::REFUSED, e, Some(why.clone())).await.is_err() {
        return Err(Fail::Stuck(why));
    }
    refused(st, pid, &e.name, &why).await;
    Ok(false)
}

/// 處理一份投件；`Ok(true)`＝開了一張工單。
async fn take(st: &AppState, pid: &str, dir: &Path, e: &Entry) -> Result<bool, Fail> {
    let pool = &st.pools.intake;
    let db = |e: sqlx::Error| Fail::Later(format!("資料庫錯誤：{e}"));
    let mut opened = false;
    let taken = order_store::drop_taken(pool, pid, &e.name).await.map_err(db)?;
    if taken.as_ref().is_some_and(|s| *s != e.stamp) {
        return Err(Fail::Later(format!("「{}」開成工單之後又被修改，修改的內容沒有收進工單。要用新內容請改名後再投一次；不需要的話請把它移走", e.name)));
    }
    if taken.is_none() {
        let title = title_of(&e.name, e.is_dir);
        if pid == np::INBOX {
            // 先擋掉一定不能開的，不必每一輪都重讀文件。
            match crate::new_system::check(st, &np::settings(pool).await, &title).await {
                Ok(()) => {}
                Err(Refusal::Later(why)) => return Err(Fail::Later(why)),
                Err(Refusal::Refuse(why)) => return refuse(st, pid, dir, e, why).await,
            }
        }
        let e2 = e.clone();
        let docs = blocking(move || drop::read(&e2)).await.map_err(Fail::Later)?;
        let id = uuid::Uuid::new_v4().to_string();
        let stored = match docs {
            Ok(d) => store(st, &id, d).await,
            Err(t) => Err(t),
        };
        match stored {
            Ok(_) => {}
            Err(Trouble::Later(why)) => return Err(Fail::Later(why)),
            Err(Trouble::Refuse(why)) => return refuse(st, pid, dir, e, why).await,
        }
        // 讀 Office 檔可能要好幾分鐘，這段時間有人補了檔案就重來，不能漏掉。
        let e3 = e.clone();
        if !blocking(move || drop::unchanged(&e3)).await.map_err(Fail::Later)? {
            discard(st, &id).await;
            return Err(Fail::Later(format!("「{}」還在變動", e.name)));
        }
        let from = Some((e.name.as_str(), e.stamp.as_str()));
        let made = if pid == np::INBOX {
            match crate::new_system::create(st, &id, &title, REQUIREMENT, (WHO, ""), from).await {
                Ok(o) => Ok(o),
                Err(Refusal::Later(why)) => Err(Fail::Later(why)),
                // 讀文件的這段時間，剛好有人建了同名的。
                Err(Refusal::Refuse(why)) => {
                    discard(st, &id).await;
                    return refuse(st, pid, dir, e, why).await;
                }
            }
        } else {
            // 能寫進共用資料夾的人不一定是專案成員：規格一定先給審核人看過。
            let new = NewOrder { project_id: pid, title: &title, requirement: REQUIREMENT, spec_gate: true, created_by: WHO, created_by_id: "" };
            order_store::create_as(pool, &id, new, from).await.map_err(db)
        };
        match made {
            Ok(o) => crate::order_teams::created(st, &o).await,
            Err(f) => {
                discard(st, &id).await;
                return Err(f);
            }
        }
        crate::audit::record(&st.pools.server, WHO, "order.create", &id).await;
        opened = true;
    }
    // 搬不走就留著指紋：之後只補做搬移，不會重開。
    if let Err(why) = file_away(dir, drop::TAKEN, e, None).await {
        if opened {
            st.events.changed();
        }
        return Err(Fail::Later(format!("{why}（工單已經開好，不會重複開）")));
    }
    order_store::forget_drop(pool, pid, &e.name).await.map_err(db)?;
    Ok(opened)
}

/// 只有附檔時的需求內容。
pub const REQUIREMENT: &str = "需求寫在附上的文件裡，請先完整讀過。";

/// 工單標題：去掉副檔名的檔名。
pub fn title_of(name: &str, is_dir: bool) -> String {
    let stem = if is_dir { name } else { name.rsplit_once('.').map_or(name, |(a, _)| a) };
    stem.chars().filter(|c| !c.is_control()).take(80).collect::<String>().trim().to_string()
}

/// 建立到一半就中斷時留下的文件：沒有對應的工單。
pub async fn sweep(st: &AppState) {
    let Ok(ids) = sqlx::query_scalar::<_, String>("SELECT id FROM board_orders").fetch_all(&st.pools.intake).await else { return };
    let keep: HashSet<String> = ids.iter().map(|i| aiterm_intake_core::orders::short(i)).collect();
    for e in std::fs::read_dir(st.data_dir.join("order-files")).into_iter().flatten().flatten() {
        // 太新的可能是正在建立的工單。
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d > Duration::from_secs(3600)));
        if old && !keep.contains(e.file_name().to_string_lossy().as_ref()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

pub fn start(st: &Arc<AppState>) {
    let me = st.clone();
    let h = tokio::spawn(async move {
        sweep(&me).await;
        loop {
            tokio::time::sleep(EVERY).await;
            let ids = crate::routes_data::project_list(&me).await.into_iter().map(|p| p.id);
            for id in ids.chain([np::INBOX.to_string()]) {
                // 每個專案各自收：一個網路磁碟卡住，不拖累別的專案，也不會越疊越多。
                let since = me.drops.running.lock().get(&id).copied();
                if let Some(t) = since {
                    if t.elapsed() > SLOW {
                        set_problem(&me, &id, Some("這次收件超過 3 分鐘還沒做完：檔案很大，或網路磁碟沒有回應".into()));
                    }
                    continue;
                }
                me.drops.running.lock().insert(id.clone(), Instant::now());
                let st = me.clone();
                tokio::spawn(async move {
                    collect(&st, &id, Instant::now(), FILE_WAIT, DIR_WAIT).await;
                    st.drops.running.lock().remove(&id);
                });
            }
        }
    });
    *st.drops.task.lock() = Some(h);
}

pub fn stop(st: &AppState) {
    if let Some(h) = st.drops.task.lock().take() {
        h.abort();
    }
}

/// 沒有寫出規格時的錯誤開頭。後面接的是 AI 的話，可能剛好提到額度之類的字，不能拿去判斷要不要重試。
pub const NO_SPEC: &str = "沒有寫出規格檔案，無法送審";

pub fn no_spec(said: &str) -> String {
    let said: String = said.trim().chars().take(500).collect();
    if said.is_empty() { NO_SPEC.into() } else { format!("{NO_SPEC}。AI 的說明：{said}") }
}

/// 這張卡是不是在寫（或改）工單的規格；規格核准之前，AI 只准寫規格檔。
pub async fn writes_spec(st: &AppState, card: &BoardCard) -> bool {
    if card.order_id.is_none() || !matches!(card.card_kind.as_str(), "work" | "fix" | "hfix") {
        return false;
    }
    match card.module_id.as_deref() {
        Some(m) if !card.is_spec => matches!(aiterm_intake_core::board_store::get_card(&st.pools.intake, m).await, Ok(Some(c)) if c.is_spec),
        _ => card.is_spec,
    }
}

/// 只放行寫入規格檔這一個檔案的規則。
pub fn spec_rule(wt: &Path, spec: &str) -> Result<String, String> {
    let mut rules: Vec<String> = Vec::new();
    // 暫存路徑可能是捷徑（macOS 的 /var），兩種寫法都要認得。
    for base in [Some(wt.to_path_buf()), wt.canonicalize().ok()].into_iter().flatten() {
        let r = reply_attach::rule_path(&base.join(spec)).ok_or("server 的資料目錄路徑含特殊字元，無法限制 AI 只寫規格檔；請管理員改用一般的路徑")?;
        let r = format!("Edit({r})");
        if !rules.contains(&r) {
            rules.push(r);
        }
    }
    Ok(rules.join(","))
}
