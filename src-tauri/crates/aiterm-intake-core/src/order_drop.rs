//! 投件資料夾：看有哪些投件、是否已經放好、讀出內容、移到收件或退件的子資料夾。
//! 只碰檔案系統，不知道工單；資料夾通常是網路磁碟，每一步都可能失敗，失敗就留在原處下次再來。
use crate::order_files::{self as of, Doc};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const TAKEN: &str = "已收件";
pub const REFUSED: &str = "無法處理";
/// 子資料夾最多往下看幾層。
const MAX_DEPTH: usize = 4;
/// 一份投件最多看幾個項目；超過就不用再數了，一定超過檔案數上限。
const MAX_SEEN: usize = 500;
/// 移走後的檔名最長幾個位元組：Linux 上限 255，還要留給「 (2)」與「.原因.txt」。
const MAX_FILED: usize = 220;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    /// 內容的指紋：名稱、大小與修改時間。任何變動都會不一樣。
    pub stamp: String,
    /// 還不用理會：空資料夾，或裡面有正在下載的檔案。
    pub waiting: bool,
    /// 還在 Office 裡開著（旁邊有 `~$` 開頭的檔案）：現在收的話，之後存檔的內容會漏掉。
    pub open: bool,
}

struct Item {
    /// 相對於投件的路徑；單一檔案就是檔名。
    rel: String,
    path: PathBuf,
    size: u64,
    link: bool,
}

/// 系統檔與暫存檔：當作不存在。
fn ignored(name: &str) -> bool {
    let l = name.to_lowercase();
    name.starts_with('.') || name.starts_with("~$") || l.ends_with(".tmp") || matches!(l.as_str(), "thumbs.db" | "desktop.ini" | "system volume information" | "$recycle.bin" | "#recycle" | "@recycle" | "#snapshot" | "@eadir")
}

fn downloading(name: &str) -> bool {
    let l = name.to_lowercase();
    [".part", ".partial", ".crdownload"].iter().any(|e| l.ends_with(e))
}

/// Office 的擁有者檔是 `~$` 加檔名；Word 遇到長檔名會少掉開頭兩個字。
fn owned_by(owner: &str, name: &str) -> bool {
    let Some(rest) = owner.strip_prefix("~$").filter(|r| !r.is_empty()) else { return false };
    name.strip_suffix(rest).is_some_and(|cut| cut.chars().count() <= 2)
}

fn stamp_line(rel: &str, m: &std::fs::Metadata) -> String {
    let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    format!("{rel}\0{}\0{t}\0{}\n", m.len(), m.file_type().is_symlink())
}

struct Look {
    items: Vec<Item>,
    stamp: String,
    waiting: bool,
    /// 子資料夾裡有檔案還在 Office 開著。
    open: bool,
}

/// 看一份投件裡的所有檔案。
fn look(path: &Path) -> io::Result<Look> {
    let top = std::fs::symlink_metadata(path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (mut items, mut lines, mut busy, mut open) = (Vec::new(), Vec::new(), false, false);
    if !top.is_dir() {
        lines.push(stamp_line(&name, &top));
        items.push(Item { rel: name.clone(), path: path.to_path_buf(), size: top.len(), link: top.file_type().is_symlink() });
        busy = downloading(&name);
    } else {
        lines.push(format!("{name}/\n"));
        let mut stack = vec![(path.to_path_buf(), String::new(), 1)];
        while let Some((dir, prefix, depth)) = stack.pop() {
            for e in std::fs::read_dir(&dir)? {
                let e = e?;
                let n = e.file_name().to_string_lossy().into_owned();
                open |= n.starts_with("~$");
                if ignored(&n) {
                    continue;
                }
                let m = std::fs::symlink_metadata(e.path())?;
                let rel = format!("{prefix}{n}");
                if m.is_dir() && depth < MAX_DEPTH {
                    stack.push((e.path(), format!("{rel}/"), depth + 1));
                    continue;
                }
                lines.push(stamp_line(&rel, &m));
                busy |= downloading(&n);
                items.push(Item { rel, path: e.path(), size: m.len(), link: m.file_type().is_symlink() });
                if items.len() >= MAX_SEEN {
                    stack.clear();
                    break;
                }
            }
        }
        items.sort_by(|a, b| a.rel.cmp(&b.rel));
        lines.sort();
    }
    let stamp = Sha256::digest(lines.concat().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let waiting = busy || items.is_empty();
    Ok(Look { items, stamp, waiting, open })
}

const UNREADABLE: &str = "讀不到";

/// 掃描之後都沒有變動。
pub fn unchanged(e: &Entry) -> bool {
    look(&e.path).is_ok_and(|l| l.stamp == e.stamp)
}

/// 投件資料夾第一層的所有投件，依名稱排序。
pub fn scan(dir: &Path) -> io::Result<Vec<Entry>> {
    let (mut out, mut owners) = (Vec::new(), Vec::new());
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("~$") {
            owners.push(name.clone());
        }
        if ignored(&name) || name == TAKEN || name == REFUSED {
            continue;
        }
        let is_dir = std::fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir());
        // 沒有權限看的也要列出來：之後 `read` 會說明原因，不能無聲無息地略過。
        let l = look(&e.path()).unwrap_or(Look { items: vec![], stamp: UNREADABLE.into(), waiting: false, open: false });
        out.push(Entry { name, path: e.path(), is_dir, stamp: l.stamp, waiting: l.waiting, open: l.open });
    }
    for e in &mut out {
        e.open |= owners.iter().any(|o| owned_by(o, &e.name));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// 用自己的時鐘判斷「一段時間沒有變動」：檔案的修改時間在複製時常常是原檔的舊時間，不能用。
#[derive(Default)]
pub struct Settler(HashMap<String, (String, Instant)>);

impl Settler {
    pub fn ready(&mut self, entries: &[Entry], now: Instant, file_wait: Duration, dir_wait: Duration) -> Vec<Entry> {
        self.0.retain(|name, _| entries.iter().any(|e| e.name == *name));
        entries
            .iter()
            .filter(|e| {
                let seen = self.0.entry(e.name.clone()).or_insert_with(|| (e.stamp.clone(), now));
                if seen.0 != e.stamp {
                    *seen = (e.stamp.clone(), now);
                }
                !e.waiting && !e.open && now.duration_since(seen.1) >= if e.is_dir { dir_wait } else { file_wait }
            })
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// 內容不能收：移到退件並附上原因。
    Refuse(String),
    /// 現在讀不到或還在變動：留在原處，下次再試。
    Later(String),
}

/// 讀出一份投件的所有文件。有任何一個不能收就整份不收，並把每一個原因都列出來。
pub fn read(e: &Entry) -> Result<Vec<Doc>, Trouble> {
    let later = |err: io::Error| Trouble::Later(format!("讀不到「{}」：{err}", e.name));
    let Look { items, stamp, .. } = look(&e.path).map_err(later)?;
    let changed = || Trouble::Later(format!("「{}」還在變動", e.name));
    if stamp != e.stamp {
        return Err(changed());
    }
    let mut bad: Vec<String> = Vec::new();
    for i in &items {
        if i.link {
            bad.push(format!("「{}」是捷徑，請放原本的檔案", i.rel));
            continue;
        }
        bad.extend(of::check_name(&i.rel).and_then(|()| of::check_size(&i.rel, i.size)).err());
    }
    bad.extend(of::check_batch(items.len(), items.iter().map(|i| i.size).sum()).err());
    if !bad.is_empty() {
        bad.truncate(20);
        return Err(Trouble::Refuse(bad.join("\r\n")));
    }
    let root = e.path.parent().unwrap_or(&e.path).canonicalize().map_err(later)?;
    let mut docs = Vec::new();
    for i in &items {
        // 檢查之後才被換成捷徑的，也不能帶進資料夾以外的檔案。
        if !i.path.canonicalize().map_err(later)?.starts_with(&root) {
            return Err(changed());
        }
        docs.push(Doc { name: i.rel.replace('/', " - "), bytes: std::fs::read(&i.path).map_err(later)? });
    }
    // 讀的同時有人在改：這次讀到的可能是一半新一半舊。
    if !unchanged(e) {
        return Err(changed());
    }
    Ok(docs)
}

/// 移到子資料夾，名稱前面加上時間；`reason` 有值時在旁邊放說明檔。
pub fn file_away(dir: &Path, sub: &str, e: &Entry, when: &str, reason: Option<&str>) -> io::Result<PathBuf> {
    let to = dir.join(sub);
    std::fs::create_dir_all(&to)?;
    // 收下之後才改過的內容沒有進到工單，不能一起搬走，否則沒有人會發現漏了。
    if !unchanged(e) {
        return Err(io::Error::other("內容又有變動"));
    }
    let name = of::unique_name(&of::shorten(&format!("{when} {}", e.name), MAX_FILED), |n| to.join(n).symlink_metadata().is_ok());
    let dest = to.join(&name);
    std::fs::rename(&e.path, &dest)?;
    if let Some(r) = reason {
        // 開頭的 BOM 讓舊版 Windows 記事本認得是 UTF-8。
        std::fs::write(to.join(format!("{name}.原因.txt")), format!("\u{feff}AITerm 沒有收下「{}」：\r\n\r\n{r}\r\n\r\n修正後請重新放進投件資料夾。\r\n", e.name))?;
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn names(v: &[Entry]) -> Vec<&str> {
        v.iter().map(|e| e.name.as_str()).collect()
    }
    fn one(dir: &Path, name: &str) -> Entry {
        scan(dir).unwrap().into_iter().find(|e| e.name == name).unwrap()
    }
    const F: Duration = Duration::from_secs(15);
    const D: Duration = Duration::from_secs(60);

    #[test]
    fn scan_skips_system_files_and_its_own_folders() {
        let t = tempfile::tempdir().unwrap();
        for f in ["需求.docx", ".DS_Store", "~$需求.docx", "Thumbs.db", "desktop.ini", "x.tmp"] {
            fs::write(t.path().join(f), "x").unwrap();
        }
        for d in [TAKEN, REFUSED, "登入改版", "空的"] {
            fs::create_dir(t.path().join(d)).unwrap();
        }
        fs::write(t.path().join("登入改版/a.md"), "x").unwrap();
        fs::write(t.path().join("空的/.DS_Store"), "x").unwrap();
        fs::write(t.path().join("下載.pdf.crdownload"), "x").unwrap();
        let all = scan(t.path()).unwrap();
        assert_eq!(names(&all), ["下載.pdf.crdownload", "登入改版", "空的", "需求.docx"]);
        let ready: Vec<&str> = all.iter().filter(|e| !e.waiting).map(|e| e.name.as_str()).collect();
        assert_eq!(ready, ["登入改版", "需求.docx"], "空資料夾與下載中的先不理會");
        assert!(scan(&t.path().join("不存在")).is_err(), "網路磁碟斷線要看得出來");
    }

    #[test]
    fn an_entry_is_ready_only_after_it_stops_changing() {
        let t = tempfile::tempdir().unwrap();
        let (f, d) = (t.path().join("a.md"), t.path().join("夾"));
        fs::write(&f, "1").unwrap();
        fs::create_dir(&d).unwrap();
        fs::write(d.join("1.md"), "1").unwrap();
        let mut s = Settler::default();
        let t0 = Instant::now();
        let mut at = |sec: u64| names(&s.ready(&scan(t.path()).unwrap(), t0 + Duration::from_secs(sec), F, D)).join(",");
        assert_eq!(at(0), "");
        assert_eq!(at(14), "");
        assert_eq!(at(15), "a.md", "資料夾要等久一點");
        fs::write(&f, "還在複製").unwrap();
        fs::write(d.join("2.md"), "2").unwrap();
        assert_eq!(at(60), "", "變動之後重新計時");
        assert_eq!(at(75), "a.md");
        assert_eq!(at(120), "a.md,夾");
    }

    #[test]
    fn a_folder_is_read_whole_or_refused_with_every_reason() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("登入改版");
        fs::create_dir_all(d.join("畫面")).unwrap();
        fs::write(d.join("需求.md"), "做登入").unwrap();
        fs::write(d.join("畫面/說明.txt"), "藍色").unwrap();
        let docs = read(&one(t.path(), "登入改版")).unwrap();
        assert_eq!(docs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["畫面 - 說明.txt", "需求.md"]);
        fs::write(d.join("a.zip"), "x").unwrap();
        fs::write(d.join("空.md"), "").unwrap();
        let Err(Trouble::Refuse(why)) = read(&one(t.path(), "登入改版")) else { panic!() };
        assert!(why.contains("a.zip") && why.contains("空.md"), "{why}");
        for i in 0..of::MAX_FILES {
            fs::write(d.join(format!("{i}.md")), "x").unwrap();
        }
        let Err(Trouble::Refuse(why)) = read(&one(t.path(), "登入改版")) else { panic!() };
        assert!(why.contains("檔案太多"), "{why}");
    }

    #[test]
    fn a_change_after_the_scan_is_left_for_later() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.md"), "1").unwrap();
        let e = one(t.path(), "a.md");
        fs::write(t.path().join("a.md"), "12").unwrap();
        assert!(matches!(read(&e), Err(Trouble::Later(_))));
        fs::remove_file(t.path().join("a.md")).unwrap();
        assert!(matches!(read(&e), Err(Trouble::Later(_))));
    }

    #[cfg(unix)]
    #[test]
    fn links_never_bring_in_files_from_elsewhere() {
        let t = tempfile::tempdir().unwrap();
        let secret = tempfile::tempdir().unwrap();
        fs::write(secret.path().join("密碼.txt"), "s3cret").unwrap();
        std::os::unix::fs::symlink(secret.path().join("密碼.txt"), t.path().join("需求.txt")).unwrap();
        std::os::unix::fs::symlink(secret.path(), t.path().join("整夾")).unwrap();
        fs::create_dir(t.path().join("夾")).unwrap();
        std::os::unix::fs::symlink(secret.path(), t.path().join("夾/裡面.md")).unwrap();
        for n in ["需求.txt", "整夾", "夾"] {
            let Err(Trouble::Refuse(why)) = read(&one(t.path(), n)) else { panic!("{n}") };
            assert!(why.contains("捷徑"), "{n}：{why}");
        }
        // 檢查過後才整個換成捷徑，也讀不到外面的檔案。
        fs::write(t.path().join("換.txt"), "x").unwrap();
        let mut e = one(t.path(), "換.txt");
        fs::remove_file(&e.path).unwrap();
        std::os::unix::fs::symlink(secret.path().join("密碼.txt"), &e.path).unwrap();
        assert!(matches!(read(&e), Err(Trouble::Later(_))));
        e = one(t.path(), "換.txt");
        assert!(matches!(read(&e), Err(Trouble::Refuse(_))));
        // 移走的是捷徑本身，不動它指到的東西。
        file_away(t.path(), REFUSED, &one(t.path(), "整夾"), "2026", Some("捷徑")).unwrap();
        assert!(secret.path().join("密碼.txt").exists());
    }

    #[test]
    fn a_document_still_open_in_office_waits() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("夾")).unwrap();
        for f in ["需求.docx", "~$需求.docx", "會員折扣需求.docx", "~$折扣需求.docx", "別的.docx", "夾/a.xlsx", "夾/~$a.xlsx"] {
            fs::write(t.path().join(f), "x").unwrap();
        }
        let all = scan(t.path()).unwrap();
        let open: Vec<&str> = all.iter().filter(|e| e.open).map(|e| e.name.as_str()).collect();
        assert_eq!(open, ["夾", "會員折扣需求.docx", "需求.docx"]);
        let ready = Settler::default().ready(&all, Instant::now(), Duration::ZERO, Duration::ZERO);
        assert_eq!(names(&ready), ["別的.docx"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_permission_is_reported_not_ignored() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("沒權限");
        fs::create_dir(&d).unwrap();
        fs::write(d.join("a.md"), "x").unwrap();
        fs::set_permissions(&d, fs::Permissions::from_mode(0o000)).unwrap();
        let ready = Settler::default().ready(&scan(t.path()).unwrap(), Instant::now(), Duration::ZERO, Duration::ZERO);
        let got = read(&ready[0]);
        fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
        let Err(Trouble::Later(why)) = got else { panic!("{got:?}") };
        assert!(why.contains("沒權限"), "{why}");
    }

    #[test]
    fn changes_made_after_reading_are_never_filed_away_and_long_names_still_fit() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.md"), "1").unwrap();
        let e = one(t.path(), "a.md");
        fs::write(t.path().join("a.md"), "補充").unwrap();
        assert!(file_away(t.path(), TAKEN, &e, "2026-12-30 0900", None).is_err());
        assert!(t.path().join("a.md").exists());
        // Linux 的檔名上限是 255 位元組，加上日期前綴後仍要放得下。
        let long = format!("{}.docx", "長".repeat(80));
        fs::write(t.path().join(&long), "x").unwrap();
        let p = file_away(t.path(), REFUSED, &one(t.path(), &long), "2026-12-30 0900", Some("原因")).unwrap();
        let n = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(n.len() + ".原因.txt".len() <= 255 && n.ends_with(".docx"), "{}", n.len());
        assert!(p.with_file_name(format!("{n}.原因.txt")).exists());
    }

    #[test]
    fn filing_away_keeps_older_files_with_the_same_name_and_explains_refusals() {
        let t = tempfile::tempdir().unwrap();
        for text in ["一", "二"] {
            fs::write(t.path().join("a.md"), text).unwrap();
            file_away(t.path(), TAKEN, &one(t.path(), "a.md"), "2026-12-30 0900", None).unwrap();
        }
        let got = |n: &str| fs::read_to_string(t.path().join(n)).unwrap();
        assert_eq!((got("已收件/2026-12-30 0900 a.md"), got("已收件/2026-12-30 0900 a (2).md")), ("一".into(), "二".into()));
        fs::write(t.path().join("b.zip"), "x").unwrap();
        file_away(t.path(), REFUSED, &one(t.path(), "b.zip"), "2026-12-30 0900", Some("格式不支援")).unwrap();
        assert!(got("無法處理/2026-12-30 0900 b.zip.原因.txt").contains("格式不支援"));
        assert!(scan(t.path()).unwrap().is_empty());
    }
}
