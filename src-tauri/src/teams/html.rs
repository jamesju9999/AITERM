//! Teams 訊息內文（HTML）轉成適合進知識庫的純文字，保留程式碼區塊、@提及與連結。

use once_cell::sync::Lazy;
use regex::{Captures, Regex};

fn re(p: &str) -> Regex {
    Regex::new(p).expect("static regex")
}

static PRE: Lazy<Regex> = Lazy::new(|| re(r"(?is)<pre[^>]*>(.*?)</pre>"));
static CODE: Lazy<Regex> = Lazy::new(|| re(r"(?is)<code[^>]*>(.*?)</code>"));
static LINK: Lazy<Regex> = Lazy::new(|| re(r#"(?is)<a\s[^>]*?href="([^"]*)"[^>]*>(.*?)</a>"#));
static AT: Lazy<Regex> = Lazy::new(|| re(r"(?is)<at[^>]*>(.*?)</at>"));
static IMG: Lazy<Regex> = Lazy::new(|| re(r"(?is)<img[^>]*>"));
static BR: Lazy<Regex> = Lazy::new(|| re(r"(?i)<br\s*/?>"));
static BLOCK_END: Lazy<Regex> = Lazy::new(|| re(r"(?i)</(p|div|li|tr|h[1-6]|blockquote)>"));
static LI: Lazy<Regex> = Lazy::new(|| re(r"(?i)<li[^>]*>"));
static TAG: Lazy<Regex> = Lazy::new(|| re(r"(?s)<[^>]+>"));
static BLANKS: Lazy<Regex> = Lazy::new(|| re(r"\n{3,}"));

fn strip_tags_keep_breaks(s: &str) -> String {
    TAG.replace_all(&BR.replace_all(s, "\n"), "").into_owned()
}

fn decode_entities(s: &str) -> String {
    // &amp; 一定最後，否則 "&amp;lt;" 會被誤解成 "<"。
    s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn html_to_text(html: &str) -> String {
    // pre 先處理：內容的 entity 要等到最後才解碼，否則 &lt;T&gt; 會被後面的 TAG 當成標籤吃掉。
    let s = PRE.replace_all(html, |c: &Captures| {
        format!("\n```\n{}\n```\n", strip_tags_keep_breaks(&c[1]))
    });
    let s = CODE.replace_all(&s, |c: &Captures| format!("`{}`", strip_tags_keep_breaks(&c[1])));
    let s = LINK.replace_all(&s, |c: &Captures| format!("[{}]({})", &c[2], &c[1]));
    let s = AT.replace_all(&s, |c: &Captures| format!("@{}", &c[1]));
    let s = IMG.replace_all(&s, "[圖片]");
    let s = LI.replace_all(&s, "- ");
    let s = BR.replace_all(&s, "\n");
    let s = BLOCK_END.replace_all(&s, "\n");
    let s = TAG.replace_all(&s, "");
    let s = decode_entities(&s);
    let lines: Vec<&str> = s.lines().map(|l| l.trim_end()).collect();
    BLANKS.replace_all(&lines.join("\n"), "\n\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_become_lines() {
        assert_eq!(html_to_text("<p>Hello <b>world</b></p><p>Bye</p>"), "Hello world\nBye");
    }

    #[test]
    fn mention_keeps_the_name() {
        assert_eq!(html_to_text(r#"<at id="0">王小明</at> 請看"#), "@王小明 請看");
    }

    #[test]
    fn link_becomes_markdown_and_decodes_entities() {
        assert_eq!(
            html_to_text(r#"<a href="https://x.com/a?b=1&amp;c=2">連結</a>"#),
            "[連結](https://x.com/a?b=1&c=2)"
        );
    }

    #[test]
    fn pre_block_becomes_fence_and_keeps_angle_brackets() {
        assert_eq!(html_to_text("<pre>a &lt;T&gt; b\nline2</pre>"), "```\na <T> b\nline2\n```");
    }

    #[test]
    fn inline_code_uses_backticks() {
        assert_eq!(html_to_text("run <code>ls -la</code> now"), "run `ls -la` now");
    }

    #[test]
    fn list_items_get_dashes() {
        assert_eq!(html_to_text("<ul><li>a</li><li>b</li></ul>"), "- a\n- b");
    }

    #[test]
    fn br_and_image_and_attachment_tag() {
        assert_eq!(
            html_to_text(r#"line1<br>line2<img src="x"><attachment id="9"></attachment>"#),
            "line1\nline2[圖片]"
        );
    }

    #[test]
    fn ampersand_decoded_last() {
        assert_eq!(html_to_text("Tom &amp; Jerry &amp;lt; ok"), "Tom & Jerry &lt; ok");
    }

    #[test]
    fn collapses_blank_lines() {
        assert_eq!(html_to_text("<p>a</p><p></p><p></p><p>b</p>"), "a\n\nb");
    }
}
