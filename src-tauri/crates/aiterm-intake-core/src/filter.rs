//! 寄出前的機密過濾：遮蔽疑似金鑰與本機絕對路徑。
use regex::Regex;
use std::sync::OnceLock;

/// `patterns()` 開頭有幾條是真正的機密；後面的是家目錄遮蔽。
const SECRET_PATTERNS: usize = 3;

fn patterns() -> &'static [(Regex, &'static str)] {
    static P: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    P.get_or_init(|| {
        let mk = |p: &str, r: &'static str| (Regex::new(p).unwrap(), r);
        vec![
            mk(r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----", "[已遮蔽：私鑰]"),
            mk(r"(?i)\bbearer\s+[A-Za-z0-9._\-]{16,}", "Bearer [已遮蔽]"),
            mk(r"\b(?:sk-[A-Za-z0-9_\-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9\-]{10,})", "[已遮蔽：金鑰]"),
            // 家目錄：保留其後的相對部分，只拿掉使用者名稱。
            mk(r"(?:/Users|/home)/[^/\s]+", "~"),
            mk(r"(?i)\b[A-Z]:\\Users\\[^\\\s]+", "~"),
        ]
    })
}

pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for (re, rep) in patterns() {
        out = re.replace_all(&out, *rep).into_owned();
    }
    out
}

/// 內容是否含疑似私鑰或金鑰（`redact` 的前幾條；不含「家目錄」，那只是隱私遮蔽、不是機密）。
pub fn has_secret(text: &str) -> bool {
    patterns().iter().take(SECRET_PATTERNS).any(|(re, _)| re.is_match(text))
}

/// 內容像是寫著密碼（`password = …`、`client_secret: …`）。誤判很多，只用來決定「要不要人員看過」，不用來擋下。
pub fn mentions_credential(text: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"(?i)(?:passw(?:or)?d|pwd|secret|api[_-]?key|access[_-]?key|token|密碼|密鑰|金鑰)["'\s]{0,3}[:=：]\s*["']?[^\s"',;]{6,}"#).unwrap()).is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_down_passwords_are_noticed_but_plain_prose_is_not() {
        for t in ["DB_PASSWORD=hunter22", "\"client_secret\": \"abcdef123\"", "密碼：abc12345", "api-key: 1234567"] {
            assert!(mentions_credential(t), "{t}");
        }
        assert!(!mentions_credential("忘記密碼請洽資訊室；reset your password in Settings"));
    }

    #[test]
    fn home_paths_are_not_secrets_but_keys_are() {
        assert!(!has_secret("log at /Users/bob/x and C:\\Users\\bob\\y"));
        assert!(has_secret("AKIAABCDEFGHIJKLMNOP"));
        assert!(has_secret("-----BEGIN RSA PRIVATE KEY-----\nx\n-----END RSA PRIVATE KEY-----"));
        assert!(has_secret("Authorization: Bearer abcdefghijklmnop1234"));
    }

    #[test]
    fn masks_api_keys() {
        let t = redact("key=sk-ant-abcdefghijklmnop1234 and ghp_abcdefghijklmnopqrstuvwx and AKIAABCDEFGHIJKLMNOP");
        assert!(!t.contains("sk-ant"), "{t}");
        assert!(!t.contains("ghp_"), "{t}");
        assert!(!t.contains("AKIA"), "{t}");
        assert_eq!(t.matches("[已遮蔽：金鑰]").count(), 3);
    }

    #[test]
    fn masks_pem_and_bearer() {
        let t = redact("-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nAuthorization: Bearer abcdefghijklmnop12345");
        assert!(!t.contains("MIIabc"));
        assert!(!t.contains("abcdefghijklmnop12345"));
    }

    #[test]
    fn masks_home_paths_on_all_platforms() {
        assert_eq!(redact("see /Users/jamesju/proj/a.rs"), "see ~/proj/a.rs");
        assert_eq!(redact("see /home/bob/x"), "see ~/x");
        assert_eq!(redact(r"see C:\Users\Bob\proj\a.rs"), r"see ~\proj\a.rs");
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let s = "The sk-learn skeleton, a /home page, and C:\\Windows\\System32 are fine. Use Bearer tokens.";
        assert_eq!(redact(s), s);
    }
}
