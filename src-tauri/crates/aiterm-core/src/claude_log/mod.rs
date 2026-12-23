//! 終端機側欄的「提問紀錄」：直接讀 Claude Code 自己寫的對話記錄檔。
//!
//! 桌面版與 `aiterm-host` 共用。見
//! docs/superpowers/specs/2026-12-23-claude-prompt-history-design.md。

pub mod hooks;
mod index;
mod record;
mod turn;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use index::Index;
pub use turn::{Block, Turn};

/// 清單最多多少位元組，超過就丟掉最舊的。
const LIST_MAX_BYTES: usize = 512 * 1024;
/// 每個問題除了文字以外的大約開銷。
const ENTRY_OVERHEAD: usize = 120;
const MAX_SESSIONS: usize = 50;
/// 找標題或工作目錄時，每份檔案最多讀這麼多。
const HEAD_BYTES: u64 = 1024 * 1024;
const MAX_CACHED: usize = 16;

/// 還沒收到這個分頁的提問通知。
pub const NO_SESSION: &str = "no_session";
/// 記錄檔或那個問題已經不在（例如剛執行 `/clear`）。
pub const GONE: &str = "gone";
pub const IO_ERROR: &str = "io_error";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub time: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionList {
    /// 哪一段對話；讀內容時要帶回來。
    pub log: String,
    pub revision: String,
    /// 跟呼叫端手上的一樣，`questions` 是空的。
    pub unchanged: bool,
    /// 舊的在前。
    pub questions: Vec<Question>,
    /// 太多了，最舊的沒有列出。
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub log: String,
    pub title: String,
    pub modified_ms: u64,
    pub current: bool,
}

#[derive(Default)]
pub struct ClaudeLogs {
    current: Mutex<HashMap<String, PathBuf>>,
    cache: Mutex<HashMap<PathBuf, Arc<Mutex<Index>>>>,
}

fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 路徑來自 hook 的內容，只收 `…/projects/<資料夾>/<session>.jsonl`。
fn acceptable(path: &Path) -> bool {
    path.is_absolute()
        && path.extension().is_some_and(|e| e == "jsonl")
        && !path.components().any(|c| matches!(c, std::path::Component::ParentDir))
        && path.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|n| n == "projects")
}

fn projects_root() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
        .map(|d| d.join("projects"))
}

/// 資料夾裡的記錄檔，新的在前。
fn logs_in(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    out.sort_by_key(|x| std::cmp::Reverse(x.1));
    out
}

fn head_lines(path: &Path) -> impl Iterator<Item = Vec<u8>> {
    std::fs::File::open(path).ok().into_iter().flat_map(|f| {
        BufReader::new(f.take(HEAD_BYTES)).split(b'\n').map_while(Result::ok)
    })
}

fn title_of(path: &Path) -> Option<String> {
    head_lines(path).find_map(|l| match record::classify(&l) {
        record::Line::Question(q) if !q.command => Some(q.text.chars().take(index::PREVIEW_CHARS).collect()),
        _ => None,
    })
}

fn cwd_of(path: &Path) -> Option<PathBuf> {
    head_lines(path).find_map(|l| {
        serde_json::from_slice::<Value>(&l).ok()?.get("cwd")?.as_str().map(PathBuf::from)
    })
}

/// 哪個資料夾放的是在 `cwd` 執行的對話。不猜 Claude Code 的資料夾命名規則，
/// 直接看記錄檔裡寫的工作目錄。
fn dir_for_cwd(root: &Path, cwd: &Path) -> Option<PathBuf> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let want = real(cwd);
    std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).find(|dir| {
        logs_in(dir).iter().take(3).find_map(|(p, _)| cwd_of(p)).is_some_and(|c| real(&c) == want)
    })
}

impl ClaudeLogs {
    /// 記住這個分頁目前的對話。路徑不像 Claude Code 的記錄檔就忽略。
    pub fn note(&self, tab: &str, transcript: &str) {
        let path = PathBuf::from(transcript);
        if acceptable(&path) {
            self.current.lock().insert(tab.to_string(), path);
        }
    }

    pub fn forget(&self, tab: &str) {
        self.current.lock().remove(tab);
    }

    fn current(&self, tab: &str) -> Option<PathBuf> {
        self.current.lock().get(tab).cloned()
    }

    fn index(&self, path: &Path) -> Arc<Mutex<Index>> {
        let mut cache = self.cache.lock();
        if cache.len() >= MAX_CACHED && !cache.contains_key(path) {
            cache.clear();
        }
        Arc::clone(cache.entry(path.to_path_buf()).or_default())
    }

    fn list_path(&self, path: &Path, known: Option<&str>) -> Result<QuestionList, &'static str> {
        let index = self.index(path);
        let mut index = index.lock();
        // 剛開始的對話，檔案可能還沒寫出來。
        index.update(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => GONE,
            _ => IO_ERROR,
        })?;
        let log = stem(path);
        let revision = format!("{log}:{}", index.offset);
        if known == Some(&revision) {
            return Ok(QuestionList { log, revision, unchanged: true, questions: vec![], truncated: false });
        }
        let mut left = LIST_MAX_BYTES;
        let mut truncated = false;
        let mut questions = Vec::new();
        for e in index.entries.iter().rev().filter(|e| e.listed()) {
            let size = e.preview.len() + ENTRY_OVERHEAD;
            if size > left {
                truncated = true;
                break;
            }
            left -= size;
            questions.push(Question { id: e.id.clone(), text: e.preview.clone(), time: e.time.clone() });
        }
        questions.reverse();
        Ok(QuestionList { log, revision, unchanged: false, questions, truncated })
    }

    fn turn_path(&self, path: &Path, question: &str) -> Result<Turn, &'static str> {
        let range = {
            let index = self.index(path);
            let mut index = index.lock();
            index.update(path).map_err(|_| GONE)?;
            index.range(question).ok_or(GONE)?
        };
        turn::read_turn(path, range).map_err(|_| IO_ERROR)?.ok_or(GONE)
    }

    /// 這個分頁目前的對話。遠端只能用這一支與 `current_turn`。
    pub fn current_list(&self, tab: &str, known: Option<&str>) -> Result<QuestionList, &'static str> {
        self.list_path(&self.current(tab).ok_or(NO_SESSION)?, known)
    }

    pub fn current_turn(&self, tab: &str, log: &str, question: &str) -> Result<Turn, &'static str> {
        let path = self.current(tab).ok_or(NO_SESSION)?;
        if stem(&path) != log {
            return Err(GONE);
        }
        self.turn_path(&path, question)
    }

    /// 這個分頁所在專案的記錄檔資料夾。
    fn project_dir(&self, tab: &str, cwd: Option<&Path>) -> Option<PathBuf> {
        match self.current(tab) {
            Some(p) => p.parent().map(Path::to_path_buf),
            None => dir_for_cwd(&projects_root()?, cwd?),
        }
    }

    /// 同一個專案資料夾的對話，新的在前。
    pub fn sessions(&self, tab: &str, cwd: Option<&Path>) -> Vec<Session> {
        let current = self.current(tab);
        let Some(dir) = self.project_dir(tab, cwd) else { return vec![] };
        logs_in(&dir)
            .into_iter()
            .filter_map(|(p, m)| {
                Some(Session {
                    log: stem(&p),
                    title: title_of(&p)?,
                    modified_ms: m.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis() as u64,
                    current: current.as_deref() == Some(&p),
                })
            })
            .take(MAX_SESSIONS)
            .collect()
    }

    fn past(&self, tab: &str, cwd: Option<&Path>, log: &str) -> Result<PathBuf, &'static str> {
        // `log` 來自前端，不能拿來組出資料夾外的路徑。
        if log.is_empty() || !log.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(GONE);
        }
        let path = self.project_dir(tab, cwd).ok_or(GONE)?.join(format!("{log}.jsonl"));
        if path.is_file() { Ok(path) } else { Err(GONE) }
    }

    pub fn past_list(&self, tab: &str, cwd: Option<&Path>, log: &str, known: Option<&str>) -> Result<QuestionList, &'static str> {
        self.list_path(&self.past(tab, cwd, log)?, known)
    }

    pub fn past_turn(&self, tab: &str, cwd: Option<&Path>, log: &str, question: &str) -> Result<Turn, &'static str> {
        self.turn_path(&self.past(tab, cwd, log)?, question)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn log(dir: &Path, name: &str, cwd: &str, questions: &[&str]) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(format!("{name}.jsonl"));
        let mut s = format!("{}\n", json!({"type":"attachment","cwd":cwd}));
        for (i, q) in questions.iter().enumerate() {
            s += &format!("{}\n", json!({"type":"user","uuid":format!("{name}-{i}"),"message":{"content":q}}));
            s += &format!("{}\n", json!({"type":"assistant","message":{"content":[{"type":"text","text":format!("答 {q}")}]}}));
        }
        std::fs::write(&p, s).unwrap();
        p
    }

    #[test]
    fn a_tab_sees_its_own_current_conversation() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("projects/x");
        let a = log(&dir, "a", "/w", &["一", "二"]);
        let logs = ClaudeLogs::default();
        assert_eq!(logs.current_list("t", None), Err(NO_SESSION));
        logs.note("t", a.to_str().unwrap());

        let l = logs.current_list("t", None).unwrap();
        assert_eq!(l.questions.iter().map(|q| q.text.as_str()).collect::<Vec<_>>(), ["一", "二"]);
        let again = logs.current_list("t", Some(&l.revision)).unwrap();
        assert!(again.unchanged && again.questions.is_empty());
        assert_eq!(logs.current_turn("t", "a", "a-1").unwrap().blocks, [Block::Text { text: "答 二".into() }]);

        // /clear 之後換了一份檔案：舊的點選不可以讀到新對話。
        let b = log(&dir, "b", "/w", &["三"]);
        logs.note("t", b.to_str().unwrap());
        assert!(!logs.current_list("t", Some(&l.revision)).unwrap().unchanged);
        assert_eq!(logs.current_turn("t", "a", "a-1"), Err(GONE));

        logs.forget("t");
        assert_eq!(logs.current_list("t", None), Err(NO_SESSION));
    }

    #[test]
    fn only_paths_that_look_like_transcripts_are_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let logs = ClaudeLogs::default();
        let base = tmp.path().join("projects");
        for bad in [
            base.join("x/a.txt"),
            base.join("a.jsonl"),
            base.join("x/y/a.jsonl"),
            base.join("x/../projects/x/a.jsonl"),
            PathBuf::from("projects/x/a.jsonl"),
        ] {
            logs.note("t", bad.to_str().unwrap());
            assert!(logs.current("t").is_none(), "{bad:?}");
        }
        logs.note("t", base.join("x/a.jsonl").to_str().unwrap());
        assert!(logs.current("t").is_some());
    }

    #[test]
    fn past_conversations_come_from_the_same_project_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("projects/x");
        let a = log(&dir, "a", "/w", &["一"]);
        log(&dir, "b", "/w", &["二"]);
        log(&dir, "empty", "/w", &[]);
        log(&tmp.path().join("projects/other"), "c", "/z", &["別的專案"]);
        let logs = ClaudeLogs::default();
        logs.note("t", a.to_str().unwrap());

        let mut got: Vec<_> = logs.sessions("t", None).into_iter().map(|s| (s.log, s.title, s.current)).collect();
        got.sort();
        assert_eq!(got, [("a".into(), "一".into(), true), ("b".into(), "二".into(), false)]);
        assert_eq!(logs.past_list("t", None, "b", None).unwrap().questions.len(), 1);
        assert_eq!(logs.past_turn("t", None, "b", "b-0").unwrap().question, "二");
        for bad in ["../other/c", "c", "", "/etc/passwd"] {
            assert_eq!(logs.past_list("t", None, bad, None), Err(GONE), "{bad}");
        }
    }

    #[test]
    fn the_project_folder_is_found_by_the_recorded_working_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("projects");
        let work = tmp.path().join("我的 專案");
        std::fs::create_dir_all(&work).unwrap();
        log(&root.join("whatever"), "a", work.to_str().unwrap(), &["一"]);
        log(&root.join("other"), "b", "/z", &["二"]);
        assert_eq!(dir_for_cwd(&root, &work), Some(root.join("whatever")));
        assert_eq!(dir_for_cwd(&root, tmp.path()), None);
    }

    #[test]
    fn a_very_long_list_drops_the_oldest() {
        let tmp = tempfile::tempdir().unwrap();
        let long = "字".repeat(index::PREVIEW_CHARS);
        let qs: Vec<&str> = std::iter::repeat_n(long.as_str(), 400).collect();
        let a = log(&tmp.path().join("projects/x"), "a", "/w", &qs);
        let logs = ClaudeLogs::default();
        logs.note("t", a.to_str().unwrap());
        let l = logs.current_list("t", None).unwrap();
        assert!(l.truncated && l.questions.len() < 400);
        assert_eq!(l.questions.last().unwrap().id, "a-399");
    }

    /// 用這台電腦上真的記錄檔量：`cargo test -p aiterm-core --release real_log -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_log_timing() {
        let Some(root) = projects_root() else { return };
        let mut all: Vec<_> = std::fs::read_dir(root).unwrap().flatten().flat_map(|d| logs_in(&d.path())).collect();
        all.sort_by_key(|(p, _)| std::cmp::Reverse(std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)));
        let logs = ClaudeLogs::default();
        for (p, _) in all.iter().take(5) {
            let t = std::time::Instant::now();
            let l = logs.list_path(p, None).unwrap();
            let first = t.elapsed();
            let t = std::time::Instant::now();
            logs.list_path(p, Some(&l.revision)).unwrap();
            let again = t.elapsed();
            let t = std::time::Instant::now();
            let turns: Vec<_> = l.questions.iter().map(|q| logs.turn_path(p, &q.id).unwrap()).collect();
            println!(
                "{} MB, {} 題, 首次 {first:?}, 再次 {again:?}, 每輪平均 {:?}, 截斷 {} 輪, 沒有回答 {} 輪",
                std::fs::metadata(p).unwrap().len() / 1_000_000,
                l.questions.len(),
                t.elapsed() / (turns.len().max(1) as u32),
                turns.iter().filter(|t| t.truncated).count(),
                turns.iter().filter(|t| t.blocks.is_empty()).count(),
            );
        }
    }
}
