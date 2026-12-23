//! 一份記錄檔裡有哪些問題、各自從哪個位元組開始。增量更新：檔案可以長到上百 MB，
//! 而側欄每幾秒就問一次。

use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use super::record::{classify, Line};

/// 清單上每個問題最多帶幾個字。
pub const PREVIEW_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub preview: String,
    pub time: Option<String>,
    pub start: u64,
    command: bool,
    replied: bool,
}

impl Entry {
    /// `/clear`、`/model` 這類沒有引發回覆的指令不列。
    pub fn listed(&self) -> bool {
        !self.command || self.replied
    }
}

#[derive(Default)]
pub struct Index {
    pub entries: Vec<Entry>,
    /// 下一次從這裡繼續讀；永遠停在行首。
    pub offset: u64,
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(hay, needle).is_some()
}

impl Index {
    /// 讀新增的部分。檔案比上次短代表被換掉了，從頭重建。
    pub fn update(&mut self, path: &Path) -> std::io::Result<()> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        if len < self.offset {
            *self = Self::default();
        }
        if len == self.offset {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::with_capacity(1 << 20, file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            // 沒有換行＝Claude Code 還在寫這一行，下次再讀。
            if n == 0 || line.last() != Some(&b'\n') {
                return Ok(());
            }
            self.add(&line);
            self.offset += n as u64;
        }
    }

    fn add(&mut self, line: &[u8]) {
        // 大部分的行（附件、快照、API 紀錄）用不到，先用字串比對濾掉，不必解析 JSON。
        let waiting = self.entries.last().is_some_and(|e| !e.replied);
        let maybe_question = contains(line, b"\"user\"") || contains(line, b"queued_command");
        let maybe_reply = waiting && contains(line, b"\"assistant\"");
        if !maybe_question && !maybe_reply {
            return;
        }
        match classify(line) {
            Line::Question(q) => self.entries.push(Entry {
                id: q.id,
                preview: q.text.chars().take(PREVIEW_CHARS).collect(),
                time: q.time,
                start: self.offset,
                command: q.command,
                replied: false,
            }),
            Line::Assistant(_) => {
                if let Some(e) = self.entries.last_mut() {
                    e.replied = true;
                }
            }
            _ => {}
        }
    }

    /// 某個問題那一輪的位元組範圍。
    pub fn range(&self, id: &str) -> Option<(u64, u64)> {
        let i = self.entries.iter().position(|e| e.id == id)?;
        // 沒列出來的指令也算邊界會把它的輸出切掉；併進前一輪無害。
        let end = self.entries[i + 1..].iter().find(|e| e.listed()).map_or(self.offset, |e| e.start);
        Some((self.entries[i].start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn user(id: &str, text: &str) -> String {
        serde_json::json!({"type":"user","uuid":id,"message":{"content":text}}).to_string() + "\n"
    }
    fn reply(text: &str) -> String {
        serde_json::json!({"type":"assistant","uuid":"x","message":{"content":[{"type":"text","text":text}]}}).to_string() + "\n"
    }
    fn ids(ix: &Index) -> Vec<&str> {
        ix.entries.iter().filter(|e| e.listed()).map(|e| e.id.as_str()).collect()
    }

    #[test]
    fn only_new_lines_are_added_and_half_written_lines_wait() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jsonl");
        std::fs::write(&p, user("1", "一") + &reply("好")).unwrap();
        let mut ix = Index::default();
        ix.update(&p).unwrap();
        assert_eq!(ids(&ix), ["1"]);

        let second = user("2", "二");
        let (a, b) = second.split_at(second.len() - 4);
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(a.as_bytes()).unwrap();
        ix.update(&p).unwrap();
        assert_eq!(ids(&ix), ["1"]);
        f.write_all(b.as_bytes()).unwrap();
        ix.update(&p).unwrap();
        ix.update(&p).unwrap();
        assert_eq!(ids(&ix), ["1", "2"]);

        let (s, e) = ix.range("1").unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes[s as usize..e as usize]), user("1", "一") + &reply("好"));
        assert_eq!(ix.range("2").unwrap().1, bytes.len() as u64);
        assert!(ix.range("nope").is_none());
    }

    #[test]
    fn a_replaced_file_is_read_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jsonl");
        std::fs::write(&p, user("1", "一個比較長的問題") + &reply("好")).unwrap();
        let mut ix = Index::default();
        ix.update(&p).unwrap();
        std::fs::write(&p, user("9", "九")).unwrap();
        ix.update(&p).unwrap();
        assert_eq!(ids(&ix), ["9"]);
    }

    #[test]
    fn commands_without_a_reply_are_not_listed_and_do_not_cut_a_turn() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jsonl");
        let cmd = |id: &str, n: &str| user(id, &format!("<command-name>{n}</command-name>"));
        std::fs::write(&p, user("1", "一") + &reply("好") + &cmd("2", "/model") + &cmd("3", "/graphify") + &reply("跑完")).unwrap();
        let mut ix = Index::default();
        ix.update(&p).unwrap();
        assert_eq!(ids(&ix), ["1", "3"]);
        assert_eq!(ix.range("1").unwrap().1, ix.range("3").unwrap().0);
    }

    #[test]
    fn previews_are_cut_by_characters() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jsonl");
        std::fs::write(&p, user("1", &"字".repeat(PREVIEW_CHARS + 9))).unwrap();
        let mut ix = Index::default();
        ix.update(&p).unwrap();
        assert_eq!(ix.entries[0].preview.chars().count(), PREVIEW_CHARS);
    }
}
