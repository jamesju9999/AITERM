//! 匯入 LINE 軟體的「儲存聊天」文字檔，補上 webhook 沒收到的歷史對話。
//! 輸出與 `line_export` 完全同一個位置與格式（`<root>/<群組名>-<編號末6碼>/<YYYY-MM-DD>.md`），
//! 所以匯入的歷史與日後自動匯出的內容放在一起；不碰資料庫，也不影響進行中的服務台題目。
//!
//! 檔案格式（2026-12 用 LINE 桌面版 macOS 實測）：
//! ```text
//! 2025.10.01 星期三
//! 11:24 介琳 我們有一台…
//! 11:26 介琳 第一行
//! 第二行（沒有時間開頭的行屬於上一則）
//! 13:23 某人已收回訊息
//! ```
//! 日期行 `YYYY.MM.DD 星期X`；訊息行 `HH:MM<空格>發話者<空格>內容`；發話者名稱不含空格才分得準
//! （名稱含空格的人，空格後面的字會被算成內容的開頭，這是這種格式本身的限制）。
//! 系統訊息（已收回訊息、已退出／加入群組）略過；圖片、檔案只會是「圖片」之類的字，內容拿不到。
//!
//! 重複匯入、或與已自動匯出的同一天重疊，都不會產生重複：以「同一分鐘＋同樣的內容」當鍵合併，
//! 該天的檔案依時間重排後整份重寫（先寫暫存檔再改名）。
use crate::line_export::{chat_dir, chat_name, entry, ExportError, Host};
use crate::line_source;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// 單次匯入的文字上限（約 32MB），避免誤選了超大的檔案。
pub const MAX_TEXT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// `YYYY-MM-DD`。
    pub day: String,
    /// `HH:MM`。
    pub hm: String,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportResult {
    /// 檔案裡解析出幾則訊息（不含系統訊息）。
    pub parsed: i64,
    /// 實際新寫入幾則。
    pub added: i64,
    /// 已經有、沒重複寫的幾則。
    pub skipped: i64,
    /// 略過的系統訊息數（已收回訊息、退出／加入群組）。
    pub ignored_system: i64,
    /// 寫入或更新了幾天的檔案。
    pub days: i64,
    pub first_day: Option<String>,
    pub last_day: Option<String>,
}

/// 日期行：`2025.10.01 星期三`（分隔符 `.`、`/`、`-` 都收，星期部分可有可無）。
fn parse_date(line: &str) -> Option<String> {
    let t = line.trim();
    let (d, rest) = t.split_once(' ').unwrap_or((t, ""));
    if !(rest.is_empty() || rest.starts_with("星期") || rest.starts_with('週') || rest.starts_with('(') || rest.starts_with("Mon") || rest.chars().next().is_some_and(|c| c.is_alphabetic())) {
        return None;
    }
    let parts: Vec<&str> = d.split(['.', '/', '-']).collect();
    if parts.len() != 3 || parts[0].len() != 4 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let (y, m, day): (i32, u32, u32) = (parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?);
    chrono::NaiveDate::from_ymd_opt(y, m, day).map(|d| d.format("%Y-%m-%d").to_string())
}

/// 訊息行的開頭 `HH:MM `；回傳 (HH:MM, 其餘)。
fn split_time(line: &str) -> Option<(String, &str)> {
    let b = line.as_bytes();
    let (h_len, ok) = if b.len() >= 5 && b[1] == b':' { (1, true) } else if b.len() >= 6 && b[2] == b':' { (2, true) } else { (0, false) };
    if !ok {
        return None;
    }
    let h = &line[..h_len];
    let m = line.get(h_len + 1..h_len + 3)?;
    if !h.chars().all(|c| c.is_ascii_digit()) || !m.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let rest = line.get(h_len + 3..)?;
    let rest = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))?;
    let (hh, mm): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    if hh > 23 || mm > 59 {
        return None;
    }
    Some((format!("{hh:02}:{mm:02}"), rest))
}

fn is_system(text: &str) -> bool {
    let t = text.trim();
    t.ends_with("已收回訊息") || t.ends_with("已退出群組。") || t.ends_with("已加入群組。") || t.ends_with("已退出群組") || t.ends_with("已加入群組")
}

/// 解析整份檔案。回傳訊息與略過的系統訊息數。第一個日期行之前的內容（`[LINE] …的聊天記錄`、`儲存日期：…`）一律忽略。
pub fn parse(text: &str) -> (Vec<Parsed>, i64) {
    let text = text.trim_start_matches('\u{feff}');
    let mut out: Vec<Parsed> = Vec::new();
    let mut day: Option<String> = None;
    let mut system = 0;
    // 上一則是不是還能接續行（系統訊息之後的無時間行不接到前一則訊息上）。
    let mut open = false;
    let mut blanks = 0usize;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(d) = parse_date(line) {
            day = Some(d);
            open = false;
            blanks = 0;
            continue;
        }
        let Some(cur_day) = day.clone() else { continue };
        if let Some((hm, rest)) = split_time(line) {
            blanks = 0;
            let (name, body) = rest.split_once(' ').unwrap_or((rest, ""));
            // 只有時間＋一段字（例如「某某已收回訊息」）沒有內容，是系統訊息。
            if body.is_empty() && is_system(name) {
                system += 1;
                open = false;
                continue;
            }
            if is_system(body) && body.starts_with(name) {
                system += 1;
                open = false;
                continue;
            }
            if body.is_empty() {
                // 單獨一段字、又不像系統訊息：當成沒有名稱的內容，不要丟掉。
                out.push(Parsed { day: cur_day, hm, name: String::new(), text: name.to_string() });
            } else {
                out.push(Parsed { day: cur_day, hm, name: name.to_string(), text: body.to_string() });
            }
            open = true;
        } else if line.trim().is_empty() {
            blanks += 1;
        } else if open {
            if let Some(last) = out.last_mut() {
                for _ in 0..blanks {
                    last.text.push('\n');
                }
                last.text.push('\n');
                last.text.push_str(line);
            }
            blanks = 0;
        }
    }
    (out, system)
}

/// 去重用的鍵：同一分鐘＋「發話者：」之後的內容。名稱在 webhook 與匯出檔裡常不一樣（暱稱、顯示名稱），所以不看名稱。
fn key(hm: &str, rest: &str) -> String {
    let body = rest.strip_prefix("（我方回覆）").or_else(|| rest.split_once('：').map(|(_, b)| b)).unwrap_or(rest);
    format!("{hm}\u{1}{}", body.trim())
}

/// 切開既有的日檔：標題之後每一則（`- HH:MM …` 起頭，後面縮排的行屬於它）。
fn split_entries(content: &str) -> (String, Vec<(String, String)>) {
    let mut header = String::new();
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut started = false;
    for line in content.split_inclusive('\n') {
        let is_start = line.starts_with("- ") && split_time(&line[2..]).is_some();
        if is_start {
            started = true;
            let (hm, rest) = split_time(&line[2..]).unwrap();
            entries.push((hm.clone(), line.to_string()));
            let _ = rest;
        } else if started {
            if let Some(last) = entries.last_mut() {
                last.1.push_str(line);
            }
        } else {
            header.push_str(line);
        }
    }
    (header, entries)
}

fn entry_key(hm: &str, block: &str) -> String {
    let first = block.lines().next().unwrap_or("");
    let rest = first.strip_prefix("- ").and_then(|x| split_time(x).map(|(_, r)| r)).unwrap_or("");
    let mut text = rest.to_string();
    for cont in block.lines().skip(1) {
        text.push('\n');
        text.push_str(cont.strip_prefix("  ").unwrap_or(cont));
    }
    key(hm, text.trim_end())
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, content).map_err(|e| format!("寫入 {} 失敗：{e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("更新 {} 失敗：{e}", path.display()))
}

/// 匯入一份「儲存聊天」文字檔到某個群組的匯出資料夾。與自動匯出共用同一把鎖，不會同時寫同一批檔案。
pub async fn import_text(h: &Host, chat: &str, text: &str) -> Result<ImportResult, ExportError> {
    let chat = chat.trim().to_lowercase();
    if !line_source::is_chat_key(&chat) {
        return Err(ExportError::BadRequest("請選一個群組".into()));
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(ExportError::BadRequest("檔案太大（上限 32MB）".into()));
    }
    let (msgs, ignored_system) = parse(text);
    if msgs.is_empty() {
        return Err(ExportError::BadRequest("檔案裡找不到訊息：請確認是 LINE 的「儲存聊天」文字檔（日期行像「2025.10.01 星期三」）".into()));
    }
    let _g = h.rt.running.try_lock().map_err(|_| ExportError::Busy)?;
    let name = chat_name(&h.pool, &chat).await;
    let dir = chat_dir(&h.root, &chat, &name);
    std::fs::create_dir_all(&dir).map_err(|e| ExportError::Failed(format!("建立資料夾失敗：{e}")))?;

    let mut by_day: BTreeMap<String, Vec<&Parsed>> = BTreeMap::new();
    for m in &msgs {
        by_day.entry(m.day.clone()).or_default().push(m);
    }
    let mut res = ImportResult { parsed: msgs.len() as i64, ignored_system, ..Default::default() };
    for (day, list) in &by_day {
        let file = dir.join(format!("{day}.md"));
        let (header, mut entries) = match std::fs::read_to_string(&file) {
            Ok(c) => split_entries(&c),
            Err(_) => (format!("# {name} · {day}\n\n"), Vec::new()),
        };
        // 已有的每一則只能「抵掉」檔案裡一則同樣的：同一分鐘真的連發兩次「OK」要留兩則，重複匯入則一則都不會多。
        let mut have: HashMap<String, usize> = HashMap::new();
        for (hm, b) in &entries {
            *have.entry(entry_key(hm, b)).or_default() += 1;
        }
        let mut added_here = 0;
        for m in list {
            let who = format!("{}：", if m.name.trim().is_empty() { "未具名" } else { m.name.trim() });
            let block = entry(&m.hm, &who, &m.text);
            let k = entry_key(&m.hm, &block);
            match have.get_mut(&k) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    res.skipped += 1;
                }
                _ => {
                    entries.push((m.hm.clone(), block));
                    added_here += 1;
                }
            }
        }
        if added_here == 0 && file.exists() {
            continue;
        }
        // 依時間排序；同一分鐘維持原本順序（既有的在前、新的在後）。
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = header;
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        for (_, b) in &entries {
            out.push_str(b);
        }
        write_atomic(&file, &out).map_err(ExportError::Failed)?;
        res.added += added_here;
        res.days += 1;
    }
    res.first_day = by_day.keys().next().cloned();
    res.last_day = by_day.keys().next_back().cloned();
    h.notifier.changed();
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Notifier;
    use crate::line_export::{self, ExportConfig, Runtime};
    use crate::line_store::{self, NewMessage};
    use crate::store;
    use std::sync::Arc;

    struct Quiet;
    impl Notifier for Quiet {
        fn changed(&self) {}
    }

    const G1: &str = "line:c1111111111111111111111111111111a";

    const SAMPLE: &str = "\u{feff}[LINE] 甲客戶群的聊天記錄\n儲存日期：2026/12/14 22:46\n\n2025.10.01 星期三\n11:24 介琳 我們有一台印表機壞了\n11:26 介琳 第一行\n第二行\n\n第四行（中間隔一個空行）\n11:30 王小明已收回訊息\n11:31 Ariel Ariel已退出群組。\n11:32 jack 圖片\n\n2025.10.02 星期四\n09:05 陳旭婷Tina OK\n";

    async fn host() -> (Host, tempfile::TempDir) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&pool).await.unwrap();
        line_store::init(&pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        (Host { pool, root: dir.path().join("line-kb"), rt: Arc::new(Runtime::default()), notifier: Arc::new(Quiet) }, dir)
    }

    fn day_file(h: &Host, day: &str) -> String {
        for d in std::fs::read_dir(&h.root).unwrap().flatten() {
            let f = d.path().join(format!("{day}.md"));
            if f.exists() {
                return std::fs::read_to_string(f).unwrap();
            }
        }
        panic!("沒有 {day}.md");
    }

    #[test]
    fn parses_the_real_layout_skips_system_lines_and_joins_continuations() {
        let (m, system) = parse(SAMPLE);
        assert_eq!(system, 2, "已收回訊息與已退出群組是系統訊息");
        assert_eq!(m.len(), 4);
        assert_eq!((m[0].day.as_str(), m[0].hm.as_str(), m[0].name.as_str(), m[0].text.as_str()), ("2025-10-01", "11:24", "介琳", "我們有一台印表機壞了"));
        assert_eq!(m[1].text, "第一行\n第二行\n\n第四行（中間隔一個空行）", "沒有時間開頭的行屬於上一則，中間空行保留");
        assert_eq!(m[2].text, "圖片");
        assert_eq!((m[3].day.as_str(), m[3].name.as_str()), ("2025-10-02", "陳旭婷Tina"));
    }

    #[test]
    fn dates_accept_slashes_and_single_digit_hours_and_ignore_the_header() {
        let (m, _) = parse("2025/1/5\n9:05 甲 早安\n");
        assert_eq!((m[0].day.as_str(), m[0].hm.as_str()), ("2025-01-05", "09:05"));
        assert!(parse("[LINE] 標題\n儲存日期：2026/12/14\n").0.is_empty());
    }

    #[test]
    fn a_continuation_after_a_system_line_is_not_glued_to_the_previous_message() {
        let (m, _) = parse("2025.10.01 星期三\n11:00 甲 前一則\n11:01 乙已收回訊息\n孤兒行\n");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].text, "前一則");
    }

    #[tokio::test]
    async fn importing_writes_one_markdown_per_day_in_the_export_folder() {
        let (h, _d) = host().await;
        let r = import_text(&h, G1, SAMPLE).await.unwrap();
        assert_eq!((r.parsed, r.added, r.skipped, r.days, r.ignored_system), (4, 4, 0, 2, 2));
        assert_eq!((r.first_day.as_deref(), r.last_day.as_deref()), (Some("2025-10-01"), Some("2025-10-02")));
        let d1 = day_file(&h, "2025-10-01");
        assert!(d1.starts_with("# ") && d1.contains("- 11:24 介琳：我們有一台印表機壞了\n"), "{d1}");
        assert!(d1.contains("- 11:26 介琳：第一行\n  第二行\n  \n  第四行"), "{d1}");
        assert!(!d1.contains("已收回") && !d1.contains("已退出"));
    }

    #[tokio::test]
    async fn importing_twice_adds_nothing_the_second_time() {
        let (h, _d) = host().await;
        import_text(&h, G1, SAMPLE).await.unwrap();
        let before = day_file(&h, "2025-10-01");
        let r = import_text(&h, G1, SAMPLE).await.unwrap();
        assert_eq!((r.added, r.skipped, r.days), (0, 4, 0));
        assert_eq!(day_file(&h, "2025-10-01"), before);
    }

    #[tokio::test]
    async fn an_overlapping_day_is_merged_by_time_without_duplicating_what_the_webhook_already_exported() {
        let (h, _d) = host().await;
        // webhook 已存並匯出了 2025-10-01 當天晚一點的一則（名稱用 LINE 顯示名稱，和匯出檔裡的暱稱不同）。
        use chrono::TimeZone;
        let ts = chrono::Local.with_ymd_and_hms(2025, 10, 1, 11, 26, 0).unwrap().timestamp();
        line_store::insert_message(&h.pool, &NewMessage { chat: G1, msg_id: "w1", user_id: "u1", name: "Jie-Lin", text: "第一行\n第二行\n\n第四行（中間隔一個空行）", ts, outgoing: false }).await.unwrap();
        line_export::save_config(&h, ExportConfig { enabled: true, interval_minutes: 60, chats: vec![G1.into()] }).await.unwrap();
        line_export::run(&h, ts).await.unwrap();
        let r = import_text(&h, G1, SAMPLE).await.unwrap();
        assert_eq!(r.skipped, 1, "同一分鐘同內容的那則只算一次");
        let d1 = day_file(&h, "2025-10-01");
        assert_eq!(d1.matches("第四行").count(), 1, "{d1}");
        // 時間順序：11:24 在 11:26 之前，雖然 11:26 是先寫進去的。
        assert!(d1.find("11:24").unwrap() < d1.find("11:26").unwrap(), "{d1}");
        assert_eq!(d1.matches("# ").count(), 1, "標題只有一個");
    }

    #[tokio::test]
    async fn two_identical_messages_in_the_same_minute_are_both_kept_and_a_reimport_adds_nothing() {
        let (h, _d) = host().await;
        let text = "2025.10.01 星期三\n10:00 甲 OK\n10:00 甲 OK\n10:01 乙 好\n";
        let r = import_text(&h, G1, text).await.unwrap();
        assert_eq!((r.parsed, r.added, r.skipped), (3, 3, 0));
        assert_eq!(day_file(&h, "2025-10-01").matches("OK").count(), 2);
        let r2 = import_text(&h, G1, text).await.unwrap();
        assert_eq!((r2.added, r2.skipped), (0, 3));
        assert_eq!(day_file(&h, "2025-10-01").matches("OK").count(), 2);
    }

    #[tokio::test]
    async fn bad_input_is_refused_with_a_clear_reason() {
        let (h, _d) = host().await;
        assert!(import_text(&h, "line:u1111111111111111111111111111111a", SAMPLE).await.is_err(), "個人聊天不是群組");
        let e = import_text(&h, G1, "這不是 LINE 的聊天記錄").await.unwrap_err().to_string();
        assert!(e.contains("儲存聊天"), "{e}");
    }

    /// 用真實匯出檔跑一遍（路徑由環境變數給，不進 repo）：`AITERM_LINE_SAMPLE=... cargo test -p aiterm-intake-core --lib real_export -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs a real LINE export file"]
    async fn real_export_file_imports() {
        let path = std::env::var("AITERM_LINE_SAMPLE").expect("set AITERM_LINE_SAMPLE");
        let text = std::fs::read_to_string(path).unwrap();
        let (h, _d) = host().await;
        let r = import_text(&h, G1, &text).await.unwrap();
        println!("{r:?}");
        let again = import_text(&h, G1, &text).await.unwrap();
        println!("again: {again:?}");
        assert_eq!(again.added, 0);
        let sample = std::fs::read_dir(&h.root).unwrap().flatten().next().unwrap().path();
        let mut files: Vec<_> = std::fs::read_dir(&sample).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        files.sort();
        println!("{} day files: {} … {}", files.len(), files.first().unwrap(), files.last().unwrap());
    }
}
