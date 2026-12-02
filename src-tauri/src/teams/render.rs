//! 一個 thread（根訊息＋回覆）轉成一份 Markdown。

use std::collections::HashMap;

use crate::teams::graph::GraphMessage;
use crate::teams::html::html_to_text;

pub struct ThreadCtx<'a> {
    pub team: &'a str,
    pub channel: &'a str,
}

pub struct Rendered {
    pub title: String,
    pub markdown: String,
}

/// 附件下載結果：`Some(path)` 已存檔（相對於 .md 的路徑）、`None` 下載失敗；沒出現在表裡 = 沒嘗試下載。
pub type AttachmentOutcomes = HashMap<String, Option<String>>;

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn url_encode_path(p: &str) -> String {
    // 只處理 Markdown 連結會壞掉的字元，其餘照原樣（保留可讀性；中文由 percent-encode 轉成安全形式）。
    let mut out = String::new();
    for b in p.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn title_of(root: &GraphMessage, body_text: &str) -> String {
    if let Some(s) = root.subject.as_deref().map(one_line).filter(|s| !s.is_empty()) {
        return s;
    }
    let first = body_text.lines().map(one_line).find(|l| !l.is_empty()).unwrap_or_default();
    let t: String = first.chars().take(80).collect();
    if t.is_empty() { "（無標題）".to_string() } else { t }
}

pub fn render_thread(
    ctx: &ThreadCtx<'_>,
    root: &GraphMessage,
    replies: &[GraphMessage],
    attachments: &AttachmentOutcomes,
) -> Option<Rendered> {
    let mut all: Vec<&GraphMessage> = std::iter::once(root)
        .chain(replies.iter())
        .filter(|m| m.is_user_message() && !m.is_deleted())
        .collect();
    if all.is_empty() {
        return None;
    }
    all.sort_by(|a, b| a.created_date_time.cmp(&b.created_date_time));

    let first = all[0];
    let first_text = html_to_text(first.body.content.as_deref().unwrap_or(""));
    let title = title_of(root, &first_text);
    let last_modified = all
        .iter()
        .map(|m| m.last_modified_date_time.as_deref().unwrap_or(&m.created_date_time))
        .max()
        .unwrap_or(&first.created_date_time)
        .to_string();

    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&format!("team: {}\n", one_line(ctx.team)));
    md.push_str(&format!("channel: {}\n", one_line(ctx.channel)));
    md.push_str(&format!("author: {}\n", one_line(&first.author())));
    md.push_str(&format!("created: {}\n", first.created_date_time));
    md.push_str(&format!("last_modified: {last_modified}\n"));
    if let Some(u) = root.web_url.as_deref() {
        md.push_str(&format!("web_url: {u}\n"));
    }
    md.push_str("---\n\n");
    md.push_str(&format!("# {title}\n"));

    for msg in &all {
        let text = if std::ptr::eq(*msg, first) {
            first_text.clone()
        } else {
            html_to_text(msg.body.content.as_deref().unwrap_or(""))
        };
        md.push_str(&format!("\n**{}** · {}\n\n", one_line(&msg.author()), msg.created_date_time));
        if !text.is_empty() {
            md.push_str(&text);
            md.push('\n');
        }
        let named: Vec<_> = msg.attachments.iter().filter(|a| a.name.is_some()).collect();
        if !named.is_empty() {
            md.push_str("\n附件：\n");
            for a in named {
                let name = a.name.as_deref().unwrap_or("");
                match attachments.get(&a.id) {
                    Some(Some(path)) => md.push_str(&format!("- [{name}]({})\n", url_encode_path(path))),
                    Some(None) => md.push_str(&format!("- {name}（下載失敗）\n")),
                    None => match a.content_url.as_deref() {
                        Some(u) => md.push_str(&format!("- [{name}]({u})\n")),
                        None => md.push_str(&format!("- {name}\n")),
                    },
                }
            }
        }
    }
    Some(Rendered { title, markdown: md })
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams::graph::{GraphAttachment, GraphBody, GraphFrom, GraphIdentity, GraphMessage};
    use std::collections::HashMap;

    fn m(id: &str, created: &str, author: &str, html: &str) -> GraphMessage {
        GraphMessage {
            id: id.into(),
            message_type: Some("message".into()),
            created_date_time: created.into(),
            last_modified_date_time: Some(created.into()),
            deleted_date_time: None,
            subject: None,
            from: Some(GraphFrom {
                user: Some(GraphIdentity { display_name: Some(author.into()) }),
                application: None,
            }),
            body: GraphBody { content_type: Some("html".into()), content: Some(html.into()) },
            attachments: vec![],
            web_url: Some("https://teams/x".into()),
            replies: vec![],
            replies_next_link: None,
        }
    }

    fn ctx() -> ThreadCtx<'static> {
        ThreadCtx { team: "研發", channel: "一般" }
    }

    #[test]
    fn renders_frontmatter_title_and_replies_in_time_order() {
        let root = m("1", "2026-11-01T10:00:00Z", "A", "<p>部署流程怎麼走？</p>");
        let r2 = m("3", "2026-11-01T12:00:00Z", "C", "<p>謝謝</p>");
        let r1 = m("2", "2026-11-01T11:00:00Z", "B", "<p>先跑 CI</p>");
        let out = render_thread(&ctx(), &root, &[r2, r1], &HashMap::new()).unwrap();
        assert!(out.markdown.starts_with("---\n"));
        assert!(out.markdown.contains("team: 研發\n"));
        assert!(out.markdown.contains("channel: 一般\n"));
        assert!(out.markdown.contains("web_url: https://teams/x\n"));
        assert!(out.markdown.contains("# 部署流程怎麼走？"));
        let b = out.markdown.find("先跑 CI").unwrap();
        let c = out.markdown.find("謝謝").unwrap();
        assert!(b < c, "回覆要依時間排序");
        assert_eq!(out.title, "部署流程怎麼走？");
    }

    #[test]
    fn subject_wins_over_first_line() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>內文</p>");
        root.subject = Some("週會紀錄".into());
        let out = render_thread(&ctx(), &root, &[], &HashMap::new()).unwrap();
        assert_eq!(out.title, "週會紀錄");
    }

    #[test]
    fn deleted_and_system_messages_are_skipped() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>root</p>");
        root.deleted_date_time = Some("2026-11-02T00:00:00Z".into());
        let mut sys = m("2", "2026-11-01T11:00:00Z", "X", "<p>joined</p>");
        sys.message_type = Some("systemEventMessage".into());
        let live = m("3", "2026-11-01T12:00:00Z", "B", "<p>還在</p>");
        let out = render_thread(&ctx(), &root, &[sys, live], &HashMap::new()).unwrap();
        assert!(!out.markdown.contains("root"));
        assert!(!out.markdown.contains("joined"));
        assert!(out.markdown.contains("還在"));
    }

    #[test]
    fn nothing_left_returns_none() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>x</p>");
        root.deleted_date_time = Some("2026-11-02T00:00:00Z".into());
        assert!(render_thread(&ctx(), &root, &[], &HashMap::new()).is_none());
    }

    #[test]
    fn attachment_links_reflect_download_outcome() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>附檔</p>");
        root.attachments = vec![
            GraphAttachment { id: "a1".into(), name: Some("規格 v2.pdf".into()), content_url: Some("https://sp/a1".into()) },
            GraphAttachment { id: "a2".into(), name: Some("壞.docx".into()), content_url: Some("https://sp/a2".into()) },
            GraphAttachment { id: "a3".into(), name: Some("沒抓.xlsx".into()), content_url: Some("https://sp/a3".into()) },
        ];
        let mut atts = HashMap::new();
        atts.insert("a1".to_string(), Some("t.attachments/規格 v2.pdf".to_string()));
        atts.insert("a2".to_string(), None);
        let out = render_thread(&ctx(), &root, &[], &atts).unwrap();
        assert!(out.markdown.contains("- [規格 v2.pdf](t.attachments/%E8%A6%8F%E6%A0%BC%20v2.pdf)"));
        assert!(out.markdown.contains("- 壞.docx（下載失敗）"));
        assert!(out.markdown.contains("- [沒抓.xlsx](https://sp/a3)"));
    }

    #[test]
    fn last_modified_is_max_over_messages() {
        let root = m("1", "2026-11-01T10:00:00Z", "A", "<p>a</p>");
        let r = m("2", "2026-11-05T10:00:00Z", "B", "<p>b</p>");
        let out = render_thread(&ctx(), &root, &[r], &HashMap::new()).unwrap();
        assert!(out.markdown.contains("last_modified: 2026-11-05T10:00:00Z\n"));
    }
}
