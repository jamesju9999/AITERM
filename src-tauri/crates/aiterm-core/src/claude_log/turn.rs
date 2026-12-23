//! 讀出一輪的完整內容。

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::record::{classify, Line};

/// 單一工具參數或結果最多幾個字，跟工作看板的對話記錄一樣。
const BLOCK_MAX_CHARS: usize = 2000;
/// 一輪最多多少位元組：遠端要整包送過去，前端也要畫得動。
pub const TURN_MAX_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    Tool {
        name: String,
        input: String,
        /// 還沒有結果（正在執行或被中斷）時是 `None`。
        result: Option<String>,
        failed: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub id: String,
    pub question: String,
    pub time: Option<String>,
    pub blocks: Vec<Block>,
    /// 內容超過上限，後面的沒有列出。
    pub truncated: bool,
}

fn cut(s: &str) -> String {
    let total = s.chars().count();
    if total <= BLOCK_MAX_CHARS {
        return s.to_string();
    }
    let kept: String = s.chars().take(BLOCK_MAX_CHARS).collect();
    format!("{kept}…（+{}）", total - BLOCK_MAX_CHARS)
}

fn tool_input(input: Option<&Value>) -> String {
    let Some(map) = input.and_then(Value::as_object) else { return String::new() };
    map.iter()
        .map(|(k, v)| {
            let raw = v.as_str().map_or_else(|| v.to_string(), str::to_string);
            format!("{k}: {}", cut(&raw))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn result_text(content: Option<&Value>) -> String {
    let text = match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| match p.get("type").and_then(Value::as_str) {
                Some("text") => p.get("text").and_then(Value::as_str).map(str::to_string),
                Some("image") => Some("［圖片］".to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    cut(text.trim_end())
}

/// 在字元邊界上截到 `max` 個位元組。
fn cut_bytes(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut at = max;
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    s.truncate(at);
    true
}

/// 讀 `range` 這一段。第一行必須是那個問題。
pub fn read_turn(path: &Path, range: (u64, u64)) -> std::io::Result<Option<Turn>> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(range.0))?;
    let mut reader = BufReader::with_capacity(1 << 20, file.take(range.1 - range.0));
    let mut turn: Option<Turn> = None;
    // 工具呼叫的 id，位置跟 blocks 對齊；文字區塊是空字串。
    let mut tool_ids: Vec<String> = Vec::new();
    let mut budget = TURN_MAX_BYTES;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(turn);
        }
        let parsed = classify(&line);
        let Some(t) = turn.as_mut() else {
            let Line::Question(mut q) = parsed else { return Ok(None) };
            let truncated = cut_bytes(&mut q.text, budget);
            budget -= q.text.len();
            turn = Some(Turn { id: q.id, question: q.text, time: q.time, blocks: vec![], truncated });
            continue;
        };
        match parsed {
            Line::Assistant(content) => {
                for b in content.as_array().into_iter().flatten() {
                    let s = |k: &str| b.get(k).and_then(Value::as_str);
                    let (block, id) = match s("type") {
                        Some("text") => match s("text").map(str::trim) {
                            Some(x) if !x.is_empty() => (Block::Text { text: x.to_string() }, ""),
                            _ => continue,
                        },
                        Some("tool_use") => (
                            Block::Tool {
                                name: s("name").unwrap_or("?").to_string(),
                                input: tool_input(b.get("input")),
                                result: None,
                                failed: false,
                            },
                            s("id").unwrap_or(""),
                        ),
                        _ => continue,
                    };
                    let size = match &block {
                        Block::Text { text } => text.len(),
                        Block::Tool { name, input, .. } => name.len() + input.len(),
                    };
                    if size > budget {
                        t.truncated = true;
                        return Ok(turn);
                    }
                    budget -= size;
                    t.blocks.push(block);
                    tool_ids.push(id.to_string());
                }
            }
            Line::Results(content) => {
                for b in content.as_array().into_iter().flatten() {
                    let Some(id) = b.get("tool_use_id").and_then(Value::as_str) else { continue };
                    let Some(i) = tool_ids.iter().position(|x| !x.is_empty() && x == id) else { continue };
                    let text = result_text(b.get("content"));
                    if text.len() > budget {
                        t.truncated = true;
                        return Ok(turn);
                    }
                    budget -= text.len();
                    if let Block::Tool { result, failed, .. } = &mut t.blocks[i] {
                        *result = Some(text);
                        *failed = b.get("is_error").and_then(Value::as_bool) == Some(true);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(lines: &[Value]) -> Option<Turn> {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jsonl");
        let s: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&p, &s).unwrap();
        read_turn(&p, (0, s.len() as u64)).unwrap()
    }
    fn ask(text: &str) -> Value {
        json!({"type":"user","uuid":"q","timestamp":"t","message":{"content":text}})
    }
    fn ai(blocks: Value) -> Value {
        json!({"type":"assistant","message":{"content":blocks}})
    }
    fn result(id: &str, content: Value, err: bool) -> Value {
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":content,"is_error":err}]}})
    }

    #[test]
    fn a_turn_keeps_replies_tools_and_their_results_in_order() {
        let t = read(&[
            ask("修排序"),
            ai(json!([{"type":"thinking","thinking":"不該出現"},{"type":"text","text":"先看檔案"}])),
            ai(json!([{"type":"tool_use","id":"a","name":"Read","input":{"file_path":"s.ts"}},{"type":"tool_use","id":"b","name":"Bash","input":{"command":"ls","timeout":5}}])),
            result("b", json!("boom"), true),
            result("a", json!([{"type":"text","text":"內容\n"},{"type":"image"}]), false),
            json!({"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"子代理"}]}}),
            ai(json!([{"type":"tool_use","id":"c","name":"Edit","input":{}},{"type":"text","text":"好了"}])),
        ])
        .unwrap();
        assert_eq!(t.question, "修排序");
        assert!(!t.truncated);
        assert_eq!(
            t.blocks,
            vec![
                Block::Text { text: "先看檔案".into() },
                Block::Tool { name: "Read".into(), input: "file_path: s.ts".into(), result: Some("內容\n\n［圖片］".into()), failed: false },
                Block::Tool { name: "Bash".into(), input: "command: ls\ntimeout: 5".into(), result: Some("boom".into()), failed: true },
                Block::Tool { name: "Edit".into(), input: "".into(), result: None, failed: false },
                Block::Text { text: "好了".into() },
            ]
        );
    }

    #[test]
    fn long_tool_text_is_cut_and_a_huge_turn_stops_at_the_limit() {
        let t = read(&[ask("q"), ai(json!([{"type":"tool_use","id":"a","name":"W","input":{"c":"字".repeat(2003)}}]))]).unwrap();
        let Block::Tool { input, .. } = &t.blocks[0] else { panic!() };
        assert!(input.ends_with("…（+3）"), "{}", &input[input.len() - 20..]);

        let big = "字".repeat(TURN_MAX_BYTES / 3 * 2 / 3);
        let t = read(&[ask("q"), ai(json!([{"type":"text","text":big}])), ai(json!([{"type":"text","text":big}])), ai(json!([{"type":"text","text":"尾"}]))]).unwrap();
        assert!(t.truncated);
        assert_eq!(t.blocks.len(), 1);

        let t = read(&[ask(&"字".repeat(TURN_MAX_BYTES))]).unwrap();
        assert!(t.truncated && t.question.len() <= TURN_MAX_BYTES);
    }

    #[test]
    fn a_range_that_does_not_start_at_a_question_is_refused() {
        assert!(read(&[ai(json!([{"type":"text","text":"x"}])), ask("q")]).is_none());
    }
}
