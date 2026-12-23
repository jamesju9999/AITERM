//! 一行記錄的分類：這是使用者問的問題、AI 的動作，還是別的東西。

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Origin {
    kind: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    #[serde(rename = "type")]
    kind: Option<String>,
    uuid: Option<String>,
    timestamp: Option<String>,
    #[serde(default)]
    is_meta: bool,
    #[serde(default)]
    is_sidechain: bool,
    #[serde(default)]
    is_compact_summary: bool,
    origin: Option<Origin>,
    message: Option<Message>,
    attachment: Option<Value>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub time: Option<String>,
    /// 斜線指令。`/clear` 這類沒有回覆的不該出現在清單上。
    pub command: bool,
}

pub enum Line {
    Question(Question),
    /// 主對話裡 AI 的一則訊息，內容是 content 陣列。
    Assistant(Value),
    /// 工具結果，內容是 content 陣列。
    Results(Value),
    Other,
}

/// Claude Code 或工具塞進使用者訊息的東西，不是使用者說的話。
const INJECTED: [&str; 8] = [
    "<task-notification",
    "<bash-input",
    "<bash-stdout",
    "<bash-stderr",
    "<local-command-",
    "<system-reminder",
    "<command-message",
    "[Request interrupted",
];

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = &s[s.find(open)? + open.len()..];
    Some(&rest[..rest.find(close)?])
}

/// `(文字, 是不是斜線指令)`；不是使用者說的話就回 `None`。
fn question_text(raw: &str) -> Option<(String, bool)> {
    let s = raw.trim();
    // 兩個標籤的先後順序各版本不同，所以要在 INJECTED 之前判斷。
    if s.starts_with("<command-name") || s.starts_with("<command-message") {
        let name = between(s, "<command-name>", "</command-name>")?.trim();
        let args = between(s, "<command-args>", "</command-args>").unwrap_or("").trim();
        return Some((format!("{name} {args}").trim().to_string(), true));
    }
    if s.is_empty() || INJECTED.iter().any(|p| s.starts_with(p)) {
        return None;
    }
    Some((s.to_string(), false))
}

/// 一則訊息的文字；圖片標示成 `［圖片］`。帶工具結果的不是問題。
fn plain_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    let mut parts = Vec::new();
    let mut images = 0;
    for b in content.as_array()? {
        match b.get("type").and_then(Value::as_str) {
            Some("tool_result") => return None,
            Some("text") => parts.extend(b.get("text").and_then(Value::as_str).map(str::to_string)),
            Some("image") => images += 1,
            _ => {}
        }
    }
    parts.extend((0..images).map(|_| "［圖片］".to_string()));
    Some(parts.join("\n"))
}

pub fn classify(line: &[u8]) -> Line {
    let Ok(rec) = serde_json::from_slice::<Record>(line) else { return Line::Other };
    if rec.is_sidechain {
        return Line::Other;
    }
    let from_human = |o: &Option<Origin>| {
        o.as_ref().and_then(|o| o.kind.as_deref()).is_none_or(|k| k == "human")
    };
    let question = |id: Option<String>, time: Option<String>, content: &Value| {
        let (text, command) = question_text(&plain_text(content)?)?;
        Some(Line::Question(Question { id: id?, text, time, command }))
    };
    match rec.kind.as_deref() {
        Some("assistant") => match rec.message {
            Some(m) if m.content.is_array() => Line::Assistant(m.content),
            _ => Line::Other,
        },
        Some("user") => {
            let Some(content) = rec.message.map(|m| m.content) else { return Line::Other };
            let is_result = content.as_array().is_some_and(|a| {
                a.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            });
            if is_result {
                return Line::Results(content);
            }
            if rec.is_meta || rec.is_compact_summary || !from_human(&rec.origin) {
                return Line::Other;
            }
            question(rec.uuid, rec.timestamp, &content).unwrap_or(Line::Other)
        }
        // AI 忙的時候送出的問題會排隊，記成附件而不是一則 user 訊息。
        Some("attachment") => {
            let Some(a) = rec.attachment else { return Line::Other };
            let s = |k: &str| a.get(k).and_then(Value::as_str);
            let origin = a.pointer("/origin/kind").and_then(Value::as_str);
            if s("type") != Some("queued_command")
                || s("commandMode") != Some("prompt")
                || a.get("isMeta").and_then(Value::as_bool) == Some(true)
                || origin.is_some_and(|k| k != "human")
            {
                return Line::Other;
            }
            a.get("prompt")
                .and_then(|p| question(rec.uuid, rec.timestamp, p))
                .unwrap_or(Line::Other)
        }
        _ => Line::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn q(v: Value) -> Option<Question> {
        match classify(v.to_string().as_bytes()) {
            Line::Question(q) => Some(q),
            _ => None,
        }
    }

    fn user(content: Value, extra: Value) -> Value {
        let mut v = json!({"type":"user","uuid":"u1","timestamp":"2026-12-23T01:00:00Z","message":{"role":"user","content":content}});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    #[test]
    fn what_the_user_typed_is_a_question() {
        let got = q(user(json!("  修排序  "), json!({"origin":{"kind":"human"}}))).unwrap();
        assert_eq!((got.id.as_str(), got.text.as_str(), got.command), ("u1", "修排序", false));
        assert_eq!(got.time.as_deref(), Some("2026-12-23T01:00:00Z"));
        // 舊版沒有 origin
        assert!(q(user(json!([{"type":"text","text":"hi"}]), json!({}))).is_some());
    }

    #[test]
    fn a_pasted_image_is_marked() {
        let got = q(user(json!([{"type":"text","text":"看這張"},{"type":"image","source":{}}]), json!({}))).unwrap();
        assert_eq!(got.text, "看這張\n［圖片］");
    }

    #[test]
    fn a_question_queued_while_busy_is_a_question() {
        let att = |extra: Value| {
            let mut a = json!({"type":"queued_command","commandMode":"prompt","prompt":"順便改 README","origin":{"kind":"human"}});
            for (k, x) in extra.as_object().unwrap() {
                a[k] = x.clone();
            }
            json!({"type":"attachment","uuid":"a1","timestamp":"t","attachment":a})
        };
        assert_eq!(q(att(json!({}))).unwrap().text, "順便改 README");
        assert!(q(att(json!({"commandMode":"task-notification"}))).is_none());
        assert!(q(att(json!({"isMeta":true}))).is_none());
        assert!(q(att(json!({"origin":{"kind":"peer"}}))).is_none());
    }

    #[test]
    fn a_slash_command_reads_like_what_was_typed() {
        for s in [
            "<command-name>/graphify</command-name>\n<command-message>graphify</command-message>\n<command-args>src 目錄</command-args>",
            "<command-message>graphify</command-message>\n<command-name>/graphify</command-name>\n<command-args>src 目錄</command-args>",
        ] {
            let got = q(user(json!(s), json!({}))).unwrap();
            assert_eq!((got.text.as_str(), got.command), ("/graphify src 目錄", true));
        }
    }

    #[test]
    fn things_the_user_did_not_type_are_not_questions() {
        for flag in ["isMeta", "isSidechain", "isCompactSummary"] {
            assert!(q(user(json!("x"), json!({flag: true}))).is_none(), "{flag}");
        }
        assert!(q(user(json!("x"), json!({"origin":{"kind":"task-notification"}}))).is_none());
        for s in ["", "<task-notification>x", "<bash-stdout>x", "<local-command-stdout>x", "<system-reminder>x", "[Request interrupted by user]"] {
            assert!(q(user(json!(s), json!({}))).is_none(), "{s}");
        }
        assert!(matches!(
            classify(user(json!([{"type":"tool_result","tool_use_id":"t","content":"x"}]), json!({})).to_string().as_bytes()),
            Line::Results(_)
        ));
        assert!(matches!(classify(b"{not json"), Line::Other));
    }
}
