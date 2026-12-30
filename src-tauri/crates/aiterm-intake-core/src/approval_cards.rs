//! 核准卡片的內容（Adaptive Card 1.4）。純函式：題目 → 卡片 JSON，不碰資料庫與網路。
//! 按鈕用 `Action.Execute`，`data` 只帶請求 id 與版本（`{req, v}`），不帶任何題目內容。
use crate::reply_files::ReplyFile;
use crate::store::IntakeItem;
use serde_json::{json, Value};

/// 待核准卡片顯示的提問內文上限（字）。
pub const BODY_MAX: usize = 600;
/// 草稿卡片顯示的提問上限（字）。
pub const QUESTION_MAX: usize = 300;
/// 草稿顯示與「卡片內修改」的上限（字）；超過就請人到 AITerm 修改（Teams 卡片總大小約 28 KB）。
pub const DRAFT_MAX: usize = 3000;
/// 退回原因上限（字）。
pub const REASON_MAX: usize = 500;

pub const VERB_APPROVE: &str = "approve";
pub const VERB_REJECT: &str = "reject";
pub const VERB_SEND: &str = "send";
pub const VERB_EDIT_SEND: &str = "edit_send";
pub const VERB_REJECT_REPLY: &str = "reject_reply";
pub const VERB_REWRITE: &str = "rewrite";
pub const VERB_ANSWER: &str = "answer";
pub const VERB_GATE_APPROVE: &str = "gate_approve";
pub const VERB_GATE_REJECT: &str = "gate_reject";

/// 關卡（合併、資料庫寫入、工單審核）的卡片內容。
pub struct GateView<'a> {
    /// `None`＝高風險關卡；其他關卡的標題。內容是 Markdown，完整顯示（大小由宿主用 `fits` 把關）。
    pub label: Option<&'a str>,
    pub no_approve: Option<&'a str>,
    pub title: &'a str,
    pub facts: &'a [(String, String)],
    pub detail: &'a str,
    pub can_reject: bool,
    pub created_at: i64,
}

fn gate_header(project: &str, g: &GateView) -> Vec<Value> {
    let mut facts: Vec<Value> = g.facts.iter().map(|(k, v)| json!({"title": k, "value": cut(v, 200)})).collect();
    facts.push(json!({"title": "時間", "value": when(g.created_at)}));
    let mut body = vec![
        match g.label {
            None => json!({"type": "TextBlock", "text": format!("🛡️ 高風險｜{project}"), "weight": "Bolder", "size": "Medium", "color": "Attention", "wrap": true}),
            Some(l) => json!({"type": "TextBlock", "text": format!("📋 {l}｜{project}"), "weight": "Bolder", "size": "Medium", "wrap": true}),
        },
        json!({"type": "TextBlock", "text": g.title, "weight": "Bolder", "wrap": true}),
        json!({"type": "FactSet", "facts": facts}),
    ];
    if !g.detail.trim().is_empty() {
        let block = match g.label {
            None => json!({"type": "TextBlock", "text": cut(g.detail, 1500), "fontType": "Monospace", "wrap": true}),
            Some(_) => text(card_markdown(g.detail)),
        };
        body.push(json!({"type": "Container", "style": "emphasis", "items": [block]}));
    }
    body
}

/// 卡片放得下的內文大小（位元組，約 6,000 個中文字）；Teams 的卡片總大小約 28 KB。
const DETAIL_BYTES: usize = 18_000;

/// 這段 Markdown 能不能整份放進卡片。
pub fn fits(md: &str) -> bool {
    card_markdown(md).len() <= DETAIL_BYTES
}

/// 卡片只認得粗體、清單與連結：標題轉粗體、表格轉成一列一行，其餘照原文。
/// 卡片裡單獨的換行會被吃掉，所以清單以外的每一行自成一段。
fn card_markdown(md: &str) -> String {
    let mut out = String::new();
    let mut code = false;
    let mut was_item = false;
    for raw in md.lines() {
        let t = raw.trim();
        // 同一行又有反引號的不是程式碼區塊的開頭，照原文顯示：不能讓人核准到看不見的字。
        if t.strip_prefix("```").is_some_and(|rest| !rest.contains('`')) {
            code = !code;
            continue;
        }
        if t.is_empty() {
            continue;
        }
        let bare = t.trim_start_matches('#');
        let item = !code && (t.starts_with("- ") || t.starts_with("* ") || t.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())));
        let line = if code {
            raw.trim_end().to_string()
        } else if bare.len() < t.len() && bare.starts_with(' ') {
            format!("**{}**", bare.trim().trim_matches('*'))
        } else if t.starts_with('|') {
            let cells: Vec<&str> = t.trim_matches('|').split('|').map(str::trim).collect();
            if cells.iter().all(|c| !c.is_empty() && c.chars().all(|x| matches!(x, '-' | ':'))) {
                continue;
            }
            cells.join("｜")
        } else if item {
            raw.trim_end().to_string()
        } else {
            t.to_string()
        };
        if !out.is_empty() {
            out.push_str(if item && was_item { "\n" } else { "\n\n" });
        }
        out.push_str(&line);
        was_item = item;
    }
    out
}

/// 工單通知：只告知、沒有按鈕。一次可以有好幾則。
pub fn notice_card(project: &str, lines: &[String]) -> Value {
    let mut body = vec![json!({"type": "TextBlock", "text": format!("🏭 工單通知｜{project}"), "weight": "Bolder", "size": "Medium", "wrap": true})];
    body.extend(lines.iter().take(20).map(|l| text(cut(l, 300))));
    if lines.len() > 20 {
        body.push(text(format!("……另有 {} 則，請到 AITerm 的審核台，或投件資料夾的「無法處理」查看。", lines.len() - 20)));
    }
    card(body, vec![])
}

/// `votes`：已核准的人（兩人核准時顯示）；`need`：總共需要幾位。
pub fn gate_card(project: &str, g: &GateView, votes: &[String], need: usize, req: &str, v: i64, error: Option<&str>) -> Value {
    let mut body = gate_header(project, g);
    if need > 1 {
        let text = if votes.is_empty() { format!("需要 {need} 位不同的高風險核准人都按「核准」才會執行。") } else { format!("已核准：{}；還需要 {} 位。", votes.join("、"), need.saturating_sub(votes.len())) };
        body.push(json!({"type": "TextBlock", "text": text, "weight": "Bolder", "wrap": true}));
    }
    notice(&mut body, error);
    let mut actions = vec![];
    match g.no_approve {
        Some(why) => body.push(json!({"type": "TextBlock", "text": why, "weight": "Bolder", "wrap": true})),
        None => actions.push(execute("核准", VERB_GATE_APPROVE, req, v, Some("positive"))),
    }
    if g.can_reject {
        actions.push(reject_action(VERB_GATE_REJECT, req, v));
    }
    card(body, actions)
}

pub fn gate_result_card(project: &str, g: &GateView, outcome: &str, good: bool) -> Value {
    let mut body = gate_header(project, g);
    body.push(json!({"type": "TextBlock", "text": outcome, "weight": "Bolder", "color": if good { "Good" } else { "Default" }, "wrap": true, "spacing": "Medium"}));
    card(body, vec![])
}
/// 附件勾選框的 id 前綴：`file:<回覆附件 id>`。
pub const FILE_INPUT: &str = "file:";

fn cut(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        t.to_string()
    } else {
        format!("{}……", t.chars().take(max).collect::<String>())
    }
}

pub fn source_label(source: &str) -> &'static str {
    match source {
        "email" => "Email",
        "line" => "LINE",
        "telegram" => "Telegram",
        "web" => "網頁表單",
        "teams" => "Teams",
        _ => "其他",
    }
}

fn level_label(level: &str) -> &'static str {
    if level == "internal" { "內部" } else { "外部" }
}

/// 在使用者自己的時區顯示（Teams 依各人的設定格式化）。
fn when(ts: i64) -> String {
    let iso = chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    format!("{{{{DATE({iso}, SHORT)}}}} {{{{TIME({iso})}}}}")
}

fn who(item: &IntakeItem) -> String {
    match item.sender_name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{n}（{}）", item.sender),
        None => item.sender.clone(),
    }
}

fn text(t: impl Into<String>) -> Value {
    json!({"type": "TextBlock", "text": t.into(), "wrap": true})
}

fn header(title: &str, project: &str, item: &IntakeItem) -> Vec<Value> {
    vec![
        json!({"type": "TextBlock", "text": format!("{title}｜{project}"), "weight": "Bolder", "size": "Medium", "wrap": true}),
        json!({"type": "FactSet", "facts": [
            {"title": "來源", "value": format!("{}・{}", source_label(&item.source), level_label(&item.sender_level))},
            {"title": "提問者", "value": who(item)},
            {"title": "時間", "value": when(item.created_at)},
        ]}),
    ]
}

fn data(req: &str, v: i64) -> Value {
    json!({"req": req, "v": v})
}

fn execute(title: &str, verb: &str, req: &str, v: i64, style: Option<&str>) -> Value {
    let mut a = json!({"type": "Action.Execute", "title": title, "verb": verb, "data": data(req, v), "associatedInputs": "auto"});
    if let Some(s) = style {
        a["style"] = json!(s);
    }
    a
}

/// 「退回 ▾」：展開必填原因與確認按鈕。
fn reject_action(verb: &str, req: &str, v: i64) -> Value {
    json!({"type": "Action.ShowCard", "title": "退回", "card": {"type": "AdaptiveCard", "body": [
        {"type": "Input.Text", "id": "reason", "label": "退回原因（必填，會留在紀錄）", "isRequired": true, "errorMessage": "請填寫退回原因", "isMultiline": true, "maxLength": REASON_MAX}
    ], "actions": [execute("確認退回", verb, req, v, Some("destructive"))]}})
}

fn card(body: Vec<Value>, actions: Vec<Value>) -> Value {
    let mut c = json!({"type": "AdaptiveCard", "$schema": "http://adaptivecards.io/schemas/adaptive-card.json", "version": "1.4", "body": body, "msteams": {"width": "Full"}});
    if !actions.is_empty() {
        c["actions"] = json!(actions);
    }
    c
}

fn notice(body: &mut Vec<Value>, msg: Option<&str>) {
    if let Some(m) = msg.filter(|m| !m.trim().is_empty()) {
        body.push(json!({"type": "TextBlock", "text": format!("⚠️ {}", m.trim()), "color": "Attention", "wrap": true}));
    }
}

/// 待核准：要不要交給 AI 處理。
pub fn pending_card(project: &str, item: &IntakeItem, attachments: usize, req: &str, v: i64, error: Option<&str>) -> Value {
    let mut body = header("📋 待核准", project, item);
    if !item.subject.trim().is_empty() {
        body.push(json!({"type": "TextBlock", "text": format!("主旨：{}", cut(&item.subject, 200)), "weight": "Bolder", "wrap": true}));
    }
    body.push(text(cut(&item.body, BODY_MAX)));
    if attachments > 0 {
        body.push(json!({"type": "TextBlock", "text": format!("附件：{attachments} 個（在 AITerm 查看）"), "isSubtle": true, "wrap": true}));
    }
    notice(&mut body, error);
    card(body, vec![execute("核准處理", VERB_APPROVE, req, v, Some("positive")), reject_action(VERB_REJECT, req, v)])
}

/// 回覆草稿：寄出、修改後寄出、退回；附件可取消勾選。
pub fn draft_card(project: &str, item: &IntakeItem, files: &[ReplyFile], req: &str, v: i64, error: Option<&str>) -> Value {
    let mut body = header("✉️ 回覆待寄出", project, item);
    body.push(json!({"type": "TextBlock", "text": "提問", "weight": "Bolder", "spacing": "Medium"}));
    body.push(json!({"type": "TextBlock", "text": cut(&item.body, QUESTION_MAX), "isSubtle": true, "wrap": true}));
    body.push(json!({"type": "TextBlock", "text": "AI 回覆草稿", "weight": "Bolder", "spacing": "Medium"}));
    let draft = item.reply_draft.clone().unwrap_or_default();
    let long = draft.trim().chars().count() > DRAFT_MAX;
    body.push(json!({"type": "Container", "style": "emphasis", "items": [text(cut(&draft, DRAFT_MAX))]}));
    let sendable: Vec<&ReplyFile> = files.iter().filter(|f| f.rejected.is_none() && f.sent_at.is_none()).collect();
    if !sendable.is_empty() {
        body.push(json!({"type": "TextBlock", "text": "附件（取消勾選就不附）", "weight": "Bolder", "spacing": "Medium"}));
        for f in sendable {
            body.push(json!({"type": "Input.Toggle", "id": format!("{FILE_INPUT}{}", f.id), "title": f.display_name, "value": "true", "valueOn": "true", "valueOff": "false"}));
        }
    }
    if long {
        body.push(json!({"type": "TextBlock", "text": "草稿太長，卡片只顯示前面一段；要修改請到 AITerm。", "isSubtle": true, "wrap": true}));
    }
    notice(&mut body, error);
    let mut actions = vec![execute("寄出", VERB_SEND, req, v, Some("positive"))];
    if !long {
        actions.push(json!({"type": "Action.ShowCard", "title": "修改後寄出", "card": {"type": "AdaptiveCard", "body": [
            {"type": "Input.Text", "id": "draft", "label": "回覆內容", "isMultiline": true, "isRequired": true, "errorMessage": "回覆內容不能是空的", "value": draft.trim(), "maxLength": DRAFT_MAX}
        ], "actions": [execute("寄出修改後的內容", VERB_EDIT_SEND, req, v, Some("positive"))]}}));
    }
    // 有程式修改在等合併時不提供重寫（會換掉等人核准的改動）。
    if item.merge_state.as_deref() != Some("pending") { actions.push(json!({"type": "Action.ShowCard", "title": "請 AI 重寫", "card": {"type": "AdaptiveCard", "body": [
        {"type": "Input.Text", "id": "instruction", "label": "要怎麼改（AI 會依這段重寫完整回覆）", "isMultiline": true, "isRequired": true, "errorMessage": "請說明要怎麼改", "maxLength": REASON_MAX}
    ], "actions": [execute("請 AI 重寫", VERB_REWRITE, req, v, None)]}})); }
    actions.push(reject_action(VERB_REJECT_REPLY, req, v));
    card(body, actions)
}

/// 已處理：沒有按鈕，只說明結果。`good`＝綠色，否則一般顏色。
pub fn result_card(title: &str, project: &str, item: &IntakeItem, outcome: &str, good: bool) -> Value {
    let mut body = header(title, project, item);
    if !item.subject.trim().is_empty() {
        body.push(text(format!("主旨：{}", cut(&item.subject, 200))));
    }
    body.push(json!({"type": "TextBlock", "text": outcome, "weight": "Bolder", "color": if good { "Good" } else { "Default" }, "wrap": true, "spacing": "Medium"}));
    card(body, vec![])
}

/// Agent 中途問人：選項一個一個按鈕，也可以自己寫答案。
pub struct QuestionView<'a> {
    pub label: &'a str,
    pub card_title: &'a str,
    pub agent: Option<&'a str>,
    pub question: &'a str,
    pub options: &'a [String],
    pub recommended: Option<&'a str>,
    pub context: Option<&'a str>,
    pub created_at: i64,
}

pub fn question_card(project: &str, q: &QuestionView, req: &str, v: i64, error: Option<&str>) -> Value {
    let mut body = question_header(project, q);
    if let Some(c) = q.context.map(str::trim).filter(|c| !c.is_empty()) {
        body.push(json!({"type": "TextBlock", "text": format!("背景：{}", cut(c, BODY_MAX)), "isSubtle": true, "wrap": true}));
    }
    if let Some(r) = q.recommended.map(str::trim).filter(|r| !r.is_empty()) {
        body.push(json!({"type": "TextBlock", "text": format!("Agent 建議：{}", cut(r, 200)), "wrap": true}));
    }
    notice(&mut body, error);
    let mut actions: Vec<Value> = q.options.iter().enumerate().take(5).map(|(i, o)| {
        let mut a = execute(&cut(o, 40), VERB_ANSWER, req, v, None);
        a["data"]["choice"] = json!(i);
        a
    }).collect();
    actions.push(json!({"type": "Action.ShowCard", "title": if q.options.is_empty() { "回答" } else { "自己回答" }, "card": {"type": "AdaptiveCard", "body": [
        {"type": "Input.Text", "id": "answer_text", "label": "你的回答（會原樣交給 Agent）", "isMultiline": true, "isRequired": true, "errorMessage": "請寫下回答", "maxLength": 2000}
    ], "actions": [execute("送出回答", VERB_ANSWER, req, v, Some("positive"))]}}));
    card(body, actions)
}

fn question_header(project: &str, q: &QuestionView) -> Vec<Value> {
    let mut facts = vec![json!({"title": "卡片", "value": q.card_title}), json!({"title": "編號", "value": q.label}), json!({"title": "時間", "value": when(q.created_at)})];
    if let Some(a) = q.agent.filter(|a| !a.trim().is_empty()) {
        facts.insert(1, json!({"title": "Agent", "value": a}));
    }
    vec![
        json!({"type": "TextBlock", "text": format!("❓ Agent 需要你決定｜{project}"), "weight": "Bolder", "size": "Medium", "wrap": true}),
        json!({"type": "FactSet", "facts": facts}),
        json!({"type": "TextBlock", "text": cut(q.question, 2000), "wrap": true, "weight": "Bolder"}),
    ]
}

/// 問題已處理：沒有按鈕。
pub fn question_result_card(project: &str, q: &QuestionView, outcome: &str, good: bool) -> Value {
    let mut body = question_header(project, q);
    body.push(json!({"type": "TextBlock", "text": outcome, "weight": "Bolder", "color": if good { "Good" } else { "Default" }, "wrap": true, "spacing": "Medium"}));
    card(body, vec![])
}

/// 每日摘要的一列。
pub struct DigestRow {
    pub project: String,
    pub kind: &'static str,
    pub who: String,
    pub subject: String,
    pub waiting_mins: i64,
}

fn waited(mins: i64) -> String {
    if mins < 60 { format!("{mins} 分鐘") } else if mins < 60 * 24 { format!("{} 小時", mins / 60) } else { format!("{} 天", mins / 60 / 24) }
}

/// 每日待辦摘要：還在等的卡片，一列一題。
pub fn digest_card(rows: &[DigestRow]) -> Value {
    let mut body = vec![json!({"type": "TextBlock", "text": format!("🗂️ 待處理摘要：還有 {} 張卡片在等", rows.len()), "weight": "Bolder", "size": "Medium", "wrap": true})];
    for r in rows.iter().take(30) {
        body.push(json!({"type": "TextBlock", "text": format!("・{}｜{}｜{}：{}（已等 {}）", r.project, r.kind, r.who, cut(&r.subject, 60), waited(r.waiting_mins)), "wrap": true, "spacing": "Small"}));
    }
    if rows.len() > 30 {
        body.push(text(format!("……另有 {} 張，請到 AITerm 查看。", rows.len() - 30)));
    }
    body.push(json!({"type": "TextBlock", "text": "請到各張卡片或 AITerm 處理。", "isSubtle": true, "wrap": true}));
    card(body, vec![])
}

/// 題目已經不在（被刪除）時的卡片。
pub fn gone_card(project: &str, outcome: &str) -> Value {
    card(vec![json!({"type": "TextBlock", "text": format!("📋 {project}"), "weight": "Bolder", "wrap": true}), text(outcome)], vec![])
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn item(status: &str) -> IntakeItem {
        let v = json!({"id": "i1", "source": "email", "sender": "wang@example.com", "sender_level": "external", "subject": "VPN 連不上", "body": "錯誤代碼 809", "message_id": "m",
            "status": status, "tab_id": null, "reply_draft": "請重開 VPN", "error": null, "created_at": 1_800_000_000, "updated_at": 1_800_000_000, "sender_name": "王小明", "project_id": "p1"});
        serde_json::from_value(v).unwrap()
    }

    fn file(id: &str, name: &str) -> ReplyFile {
        ReplyFile { id: id.into(), item_id: "i1".into(), origin: "ai".into(), trusted: true, display_name: name.into(), path: String::new(), mime: "application/pdf".into(), size: 1, rejected: None, sent_at: None, web_url: None }
    }

    fn actions(c: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for a in c["actions"].as_array().cloned().unwrap_or_default() {
            match a["type"].as_str().unwrap() {
                "Action.Execute" => out.push((a["title"].as_str().unwrap().to_string(), a["verb"].as_str().unwrap().to_string())),
                _ => {
                    for inner in a["card"]["actions"].as_array().unwrap() {
                        out.push((format!("{}/{}", a["title"].as_str().unwrap(), inner["title"].as_str().unwrap()), inner["verb"].as_str().unwrap().to_string()));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn a_pending_card_shows_the_question_and_offers_approve_or_reject_with_a_required_reason() {
        let c = pending_card("範例科技", &item("pending"), 2, "r1", 3, None);
        let s = c.to_string();
        assert!(s.contains("📋 待核准｜範例科技") && s.contains("Email・外部") && s.contains("王小明（wang@example.com）") && s.contains("主旨：VPN 連不上") && s.contains("附件：2 個"), "{s}");
        assert_eq!(actions(&c), vec![("核准處理".to_string(), "approve".to_string()), ("退回/確認退回".to_string(), "reject".to_string())]);
        assert_eq!(c["actions"][0]["data"], json!({"req": "r1", "v": 3}), "按鈕只帶請求與版本");
        let reason = &c["actions"][1]["card"]["body"][0];
        assert_eq!((reason["id"].as_str(), reason["isRequired"].as_bool()), (Some("reason"), Some(true)));
    }

    #[test]
    fn a_long_question_is_cut() {
        let mut it = item("pending");
        it.body = "字".repeat(BODY_MAX + 50);
        let s = pending_card("P", &it, 0, "r", 1, None).to_string();
        assert!(s.contains(&format!("{}……", "字".repeat(BODY_MAX))) && !s.contains(&"字".repeat(BODY_MAX + 1)));
        assert!(!s.contains("附件："), "沒有附件就不提");
    }

    #[test]
    fn a_draft_card_offers_send_edit_and_reject_and_a_toggle_for_each_unsent_file() {
        let mut sent = file("f3", "old.pdf");
        sent.sent_at = Some(1);
        let mut blocked = file("f4", "secret.pdf");
        blocked.rejected = Some("不在參考資料夾".into());
        let c = draft_card("範例科技", &item("draft"), &[file("f1", "vpn.pdf"), file("f2", "step1.png"), sent, blocked], "r1", 1, None);
        assert_eq!(actions(&c).iter().map(|a| a.1.as_str()).collect::<Vec<_>>(), vec!["send", "edit_send", "rewrite", "reject_reply"]);
        let toggles: Vec<&str> = c["body"].as_array().unwrap().iter().filter(|b| b["type"] == "Input.Toggle").map(|b| b["id"].as_str().unwrap()).collect();
        assert_eq!(toggles, vec!["file:f1", "file:f2"], "已送出與被擋下的不列");
        let edit = &c["actions"][1]["card"]["body"][0];
        assert_eq!((edit["id"].as_str(), edit["value"].as_str()), (Some("draft"), Some("請重開 VPN")), "修改框預填草稿");
    }

    #[test]
    fn a_very_long_draft_cannot_be_edited_in_the_card() {
        let mut it = item("draft");
        it.reply_draft = Some("答".repeat(DRAFT_MAX + 1));
        let c = draft_card("P", &it, &[], "r", 1, Some("寄出失敗：Bot 被封鎖"));
        assert_eq!(actions(&c).iter().map(|a| a.1.as_str()).collect::<Vec<_>>(), vec!["send", "rewrite", "reject_reply"]);
        let s = c.to_string();
        assert!(s.contains("請到 AITerm") && s.contains("⚠️ 寄出失敗：Bot 被封鎖"));
    }

    #[test]
    fn a_question_card_has_a_button_per_option_and_a_free_answer() {
        let opts = vec!["用 A 方案".to_string(), "用 B 方案".to_string()];
        let q = QuestionView { label: "Q-7", card_title: "登入頁改版", agent: Some("工程師"), question: "要用哪個方案？", options: &opts, recommended: Some("A"), context: Some("A 比較快"), created_at: 1 };
        let c = question_card("P", &q, "r", 2, None);
        let acts = c["actions"].as_array().unwrap();
        assert_eq!((acts[0]["title"].as_str(), acts[0]["data"]["choice"].as_i64()), (Some("用 A 方案"), Some(0)));
        assert_eq!(acts[1]["data"]["choice"].as_i64(), Some(1));
        assert_eq!(acts[2]["card"]["body"][0]["id"].as_str(), Some("answer_text"));
        let s = c.to_string();
        assert!(s.contains("❓ Agent 需要你決定｜P") && s.contains("要用哪個方案？") && s.contains("Agent 建議：A") && s.contains("背景：A 比較快"));
        assert!(question_result_card("P", &q, "✅ 已回答", true).get("actions").is_none());
    }

    #[test]
    fn a_result_card_has_no_buttons() {
        let c = result_card("📋 已處理", "P", &item("queued"), "✅ 張經理 已核准處理", true);
        assert!(c.get("actions").is_none());
        assert!(c.to_string().contains("✅ 張經理 已核准處理"));
        assert!(gone_card("P", "題目已刪除").get("actions").is_none());
    }

    #[test]
    fn markdown_is_reduced_to_what_a_card_can_show() {
        let md = "# 目標\n第一行\n第二行\n\n- 甲\n- 乙\n\n| 地區 | 運費 |\n|---|:-:|\n| 本島 | 100 |\n```\n# 不是標題\n```\n#標籤";
        assert_eq!(card_markdown(md), "**目標**\n\n第一行\n\n第二行\n\n- 甲\n- 乙\n\n地區｜運費\n\n本島｜100\n\n# 不是標題\n\n#標籤");
        assert_eq!(card_markdown("```直接上線```\n# 標題"), "```直接上線```\n\n**標題**");
        assert!(fits(&"字".repeat(6000)) && !fits(&"字".repeat(6001)));
    }

    #[test]
    fn a_long_batch_of_notices_stays_one_short_card() {
        let c = notice_card("P", &vec!["新工單".to_string(); 25]).to_string();
        assert_eq!(c.matches("新工單").count(), 20);
        assert!(c.contains("另有 5 則") && !c.contains("actions"));
    }
}
