//! 自動設定的工具層安全：哪些網址是登入頁、哪些元素 AI 不准碰、怎麼遮蔽祕密。全是純函式。

use serde::Deserialize;

/// 這個網址是登入／驗證頁：AI 停手，等使用者自己登入。
pub fn is_login_url(url: &str) -> bool {
    let Some(rest) = url.split("://").nth(1) else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let path = rest[host.len().min(rest.len())..].to_ascii_lowercase();
    const LOGIN_HOSTS: &[&str] = &[
        "access.line.me",
        "login.microsoftonline.com",
        "login.microsoft.com",
        "login.live.com",
        "account.live.com",
        "device.login.microsoftonline.com",
    ];
    if LOGIN_HOSTS.iter().any(|h| host == *h) {
        return true;
    }
    // LINE 商用帳號的登入頁。
    host == "account.line.biz" && (path.starts_with("/login") || path.starts_with("/signup"))
}

/// AI 想操作的元素長什麼樣（主程式讀出來的，不是 AI 說的）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ElementInfo {
    #[serde(default)]
    pub tag: String,
    #[serde(default, rename = "type")]
    pub input_type: String,
    #[serde(default)]
    pub autocomplete: String,
    #[serde(default)]
    pub text: String,
    /// 所在表單的送出按鈕文字：在這個元素按 Enter 等於按它。
    #[serde(default)]
    pub submit: String,
    /// 是開關／勾選方塊時的目前狀態；不是就沒有值。
    #[serde(default)]
    pub on: Option<bool>,
}

/// 為什麼要交給人。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanReason {
    /// 密碼、驗證碼。
    Credential,
    /// 同意條款、授與同意。
    Consent,
    /// 付款、購買。
    Payment,
    /// 刪除、重新產生、撤銷：會破壞現有設定。
    Destructive,
    /// 瀏覽器跳出的確認視窗：AI 看不到內容。
    Dialog,
}

impl HumanReason {
    pub fn message(self) -> &'static str {
        match self {
            HumanReason::Credential => "這裡要輸入密碼或驗證碼，請你自己在瀏覽器完成。",
            HumanReason::Consent => "這裡要同意條款或授與權限，請你看過內容後自己按。",
            HumanReason::Payment => "這裡牽涉付款，請你自己確認。自動設定只會用免費方案。",
            HumanReason::Destructive => "這個動作會刪除或重新產生既有的設定，自動設定不會做；需要的話請你自己處理。",
            HumanReason::Dialog => "瀏覽器跳出確認視窗，請你看過內容後自己按。",
        }
    }
}

fn norm(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 點擊前的檢查：按鈕／連結的文字若是同意、付款、刪除類，就不讓 AI 按。
pub fn classify_click(el: &ElementInfo) -> Option<HumanReason> {
    let t = norm(&el.text);
    if t.is_empty() {
        return None;
    }
    const DESTRUCTIVE: &[&str] = &["delete", "刪除", "删除", "remove secret", "regenerate", "重新產生", "重新產生", "reissue", "重新發行", "revoke", "撤銷", "撤销"];
    const CONSENT: &[&str] = &[
        "grant admin consent",
        "授與管理員同意",
        "授予管理員同意",
        "i agree",
        "agree",
        "accept",
        "同意",
        "consent",
        "授與同意",
    ];
    const PAYMENT: &[&str] = &["purchase", "購買", "buy now", "付款", "upgrade plan", "升級方案"];
    // 「不同意」「Decline」這類拒絕按鈕不算同意。
    let refusing = ["不同意", "disagree", "decline", "do not accept", "don't accept"].iter().any(|w| t.contains(w));
    if DESTRUCTIVE.iter().any(|w| t.contains(w)) {
        return Some(HumanReason::Destructive);
    }
    if PAYMENT.iter().any(|w| t.contains(w)) {
        return Some(HumanReason::Payment);
    }
    if !refusing && CONSENT.iter().any(|w| t.contains(w)) {
        return Some(HumanReason::Consent);
    }
    None
}

/// 打字前的檢查：密碼、一次性驗證碼欄位一律交給人。
pub fn classify_type(el: &ElementInfo) -> Option<HumanReason> {
    let ty = el.input_type.to_ascii_lowercase();
    let ac = el.autocomplete.to_ascii_lowercase();
    if ty == "password" || ac.contains("password") || ac.contains("one-time-code") {
        return Some(HumanReason::Credential);
    }
    None
}

/// 勾選方塊（同意條款常用 checkbox）：旁邊文字是同意類就交給人。
pub fn classify_check(el: &ElementInfo) -> Option<HumanReason> {
    if el.input_type.eq_ignore_ascii_case("checkbox") {
        return classify_click(el).filter(|r| *r == HumanReason::Consent);
    }
    None
}

/// 在這個元素送出表單（按 Enter）等於按表單的送出按鈕。
pub fn classify_submit(el: &ElementInfo) -> Option<HumanReason> {
    classify_click(&ElementInfo { text: el.submit.clone(), ..Default::default() })
}

/// 組合鍵的最後一個鍵（`Control+Enter` → `enter`；空白鍵 → `space`）。
fn main_key(key: &str) -> String {
    let k = key.rsplit('+').next().unwrap_or("").to_ascii_lowercase();
    if k == " " { "space".into() } else { k }
}

/// 只移動焦點或捲動、不會觸發任何東西的按鍵。
pub fn is_moving_key(key: &str) -> bool {
    matches!(main_key(key).as_str(), "tab" | "escape" | "arrowup" | "arrowdown" | "arrowleft" | "arrowright" | "home" | "end" | "pageup" | "pagedown")
}

/// 會觸發目前焦點元素的按鍵。
pub fn is_pressing_key(key: &str) -> bool {
    matches!(main_key(key).as_str(), "enter" | "numpadenter" | "space")
}

/// 按鍵前的檢查；`focused` 是有焦點的元素。
pub fn classify_key(key: &str, focused: &ElementInfo) -> Option<HumanReason> {
    if let Some(r) = classify_type(focused) {
        return Some(r);
    }
    match main_key(key).as_str() {
        "enter" | "numpadenter" => classify_click(focused).or_else(|| classify_submit(focused)),
        "space" => classify_click(focused),
        _ => None,
    }
}

/// 把已讀到的祕密從要給 AI 的文字裡拿掉。
pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for s in secrets.iter().filter(|s| s.len() >= 8) {
        out = out.replace(s.as_str(), "[已遮蔽]");
    }
    redact_secret_like(&out)
}

fn is_guid(w: &str) -> bool {
    let parts: Vec<&str> = w.split('-').collect();
    parts.len() == 5 && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// 還沒讀之前畫面上就看得到的祕密（例如 LINE 的 Channel secret 直接顯示在頁面上）：
/// 長度 24 以上、同時有字母與數字、不含斜線的連續字串一律遮掉。GUID（App ID、租戶 ID）與網址不遮。
pub fn redact_secret_like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let looks_secret = word.chars().count() >= 24
            && word.chars().any(|c| c.is_ascii_digit())
            && word.chars().any(|c| c.is_ascii_alphabetic())
            && !is_guid(word);
        out.push_str(if looks_secret { "[疑似金鑰已遮蔽]" } else { word.as_str() });
        word.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '+' | '=' | '_' | '~' | '.' | '-') {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Playwright MCP `browser_evaluate` 的結果文字裡取出回傳值（`### Result` 下一行的 JSON）。
pub fn parse_eval_result(text: &str) -> Option<String> {
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if l.trim() == "### Result" {
            let v = lines.find(|l| !l.trim().is_empty())?;
            return match serde_json::from_str::<serde_json::Value>(v.trim()) {
                Ok(serde_json::Value::String(s)) => Some(s),
                Ok(serde_json::Value::Null) => None,
                Ok(other) => Some(other.to_string()),
                Err(_) => Some(v.trim().to_string()),
            };
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(tag: &str, ty: &str, text: &str) -> ElementInfo {
        ElementInfo { tag: tag.into(), input_type: ty.into(), text: text.into(), ..Default::default() }
    }

    #[test]
    fn login_pages_are_recognized_but_the_consoles_themselves_are_not() {
        for u in ["https://access.line.me/oauth2/v2.1/login?x=1", "https://login.microsoftonline.com/common/oauth2", "https://login.live.com/", "https://account.line.biz/login?redirectUri=x"] {
            assert!(is_login_url(u), "{u}");
        }
        for u in ["https://manager.line.biz/account/@abc", "https://developers.line.biz/console/", "https://portal.azure.com/#home", "https://account.line.biz/profile", "about:blank", ""] {
            assert!(!is_login_url(u), "{u}");
        }
    }

    #[test]
    fn consent_payment_and_destructive_buttons_are_left_to_the_user() {
        assert_eq!(classify_click(&el("BUTTON", "", "Grant admin consent for Contoso")), Some(HumanReason::Consent));
        assert_eq!(classify_click(&el("BUTTON", "", "授與 Contoso 的管理員同意")), Some(HumanReason::Consent));
        assert_eq!(classify_click(&el("BUTTON", "", "同意並繼續")), Some(HumanReason::Consent));
        assert_eq!(classify_click(&el("BUTTON", "", "I agree")), Some(HumanReason::Consent));
        assert_eq!(classify_click(&el("BUTTON", "", "Reissue")), Some(HumanReason::Destructive));
        assert_eq!(classify_click(&el("BUTTON", "", "刪除")), Some(HumanReason::Destructive));
        assert_eq!(classify_click(&el("BUTTON", "", "Purchase")), Some(HumanReason::Payment));
        // 平常的按鈕照常讓 AI 按。
        for t in ["Issue", "發行", "Create", "建立", "檢閱 + 建立", "Update", "Verify", "Apply", "新增用戶端密碼", "不同意", "Decline"] {
            assert_eq!(classify_click(&el("BUTTON", "", t)), None, "{t}");
        }
    }

    #[test]
    fn password_and_one_time_code_fields_are_left_to_the_user() {
        assert_eq!(classify_type(&el("INPUT", "password", "")), Some(HumanReason::Credential));
        assert_eq!(classify_type(&ElementInfo { autocomplete: "one-time-code".into(), ..el("INPUT", "text", "") }), Some(HumanReason::Credential));
        assert_eq!(classify_type(&el("INPUT", "text", "Bot handle")), None);
        assert_eq!(classify_check(&el("INPUT", "checkbox", "我同意 LINE 官方帳號使用條款")), Some(HumanReason::Consent));
        assert_eq!(classify_check(&el("INPUT", "checkbox", "Use webhook")), None);
    }

    #[test]
    fn known_secrets_and_secret_looking_strings_are_masked_but_ids_and_urls_are_not() {
        let secret = "a1b2c3d4e5f60718293a4b5c6d7e8f90".to_string();
        let text = format!("Channel secret: {secret}\nApp ID 0f8fad5b-d9cb-469f-a165-70867728950e\nURL https://bot.example.com/line/webhook/acme\nshort abc123");
        let r = redact(&text, &[secret.clone()]);
        assert!(!r.contains(&secret), "{r}");
        assert!(r.contains("0f8fad5b-d9cb-469f-a165-70867728950e") && r.contains("https://bot.example.com/line/webhook/acme") && r.contains("abc123"), "{r}");
        // 還沒讀到前就顯示在頁面上的 token 也遮掉。
        let r = redact("token: AbCdEfGhIjKlMnOpQrStUvWx12345678+/xyz=", &[]);
        assert!(r.contains("[疑似金鑰已遮蔽]") && !r.contains("AbCdEfGhIjKlMnOp"), "{r}");
    }

    #[test]
    fn the_returned_value_is_read_from_playwright_evaluate_output() {
        assert_eq!(parse_eval_result("### Result\n\"abc def\"\n\n### Ran Playwright code\n```js\n```"), Some("abc def".into()));
        assert_eq!(parse_eval_result("### Result\n{\"tag\":\"INPUT\"}\n"), Some("{\"tag\":\"INPUT\"}".into()));
        assert_eq!(parse_eval_result("### Result\nnull"), None);
        assert_eq!(parse_eval_result("Error: no element"), None);
    }
}
