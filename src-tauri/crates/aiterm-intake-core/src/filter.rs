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

const CRED_KEY: &str = r"(?:passw(?:or)?d|passphrase|pwd|secret|api[_-]?key|access[_-]?key|token|密碼|密鑰|金鑰|口令)";

/// 看起來是說明或程式碼裡的佔位，不是真的密碼。
fn is_placeholder(v: &str) -> bool {
    let v = v.trim_end_matches(['"', '\'', '`', ',', ';', '.', '|']).to_ascii_lowercase();
    static VAR: OnceLock<Regex> = OnceLock::new();
    v.len() < 4
        || v.chars().all(|c| "*x.-_#=".contains(c))
        || ["string", "null", "none", "undefined", "true", "false", "required", "optional", "text", "bytes", "bearer", "expired", "invalid", "missing"].contains(&v.as_str())
        || ["http://", "https://", "your", "varchar", "nvarchar", "char(", "process.env", "os.environ", "getenv", "env(", "config.", "request.", "req.", "this.", "self."].iter().any(|p| v.starts_with(p))
        || v.ends_with("()")
        // <密碼>、${VAR}、$VAR、%VAR%、{{ var }}
        || VAR.get_or_init(|| Regex::new(r"^(?:<.*|\$\{.*|\$[a-z_]+|%[a-z_]+%.*|\{\{.*)$").unwrap()).is_match(&v)
}

/// 回覆文字裡是不是寫著真的密碼或連線字串。用來決定能不能自動寄出，所以寧可多攔；
/// 但「密碼：請洽管理員」這種正常的婉拒不能攔（值要是一串英數符號才算）。
pub fn leaks_credential(text: &str) -> bool {
    static KV: OnceLock<Regex> = OnceLock::new();
    static PROSE: OnceLock<Regex> = OnceLock::new();
    static URI: OnceLock<Regex> = OnceLock::new();
    static SQLPLUS: OnceLock<Regex> = OnceLock::new();
    // 關鍵字後面可以夾括號說明（`密碼（sa）：`）與 Markdown 符號。
    let head = format!(r#"(?i){CRED_KEY}(?:\s*[（(][^（()）\n]{{1,20}}[)）])?[\s"'`*_\]」』]{{0,5}}"#);
    let kv = KV.get_or_init(|| Regex::new(&format!(r#"{head}[:=：＝][\s"'`*_「『]{{0,6}}([!-~]{{4,}})"#)).unwrap());
    let prose = PROSE.get_or_init(|| Regex::new(&format!(r#"{head}(?:是|為|is\b)[\s:："'`*_「『]{{0,6}}([!-~]{{6,}})"#)).unwrap());
    let uri = URI.get_or_init(|| Regex::new(r"(?i)\b[a-z][a-z0-9+.\-]*://[^\s/:@]*:([^\s/@]+)@").unwrap());
    let has_digit = |v: &str| v.bytes().any(|b| b.is_ascii_digit());
    let real = |v: &str| !is_placeholder(v);
    kv.captures_iter(text).any(|c| real(&c[1]))
        || prose.captures_iter(text).any(|c| real(&c[1]) && has_digit(&c[1]))
        || uri.captures_iter(text).any(|c| real(&c[1]) && !matches!(c[1].to_ascii_lowercase().as_str(), "password" | "pass" | "passwd"))
        || SQLPLUS.get_or_init(|| Regex::new(r"(?i)\bsqlplus\s+[^\s/]+/[^\s/@]+@").unwrap()).is_match(text)
        || table_leaks(text)
}

/// Markdown 表格：密碼欄底下的值，或「| 密碼 | 值 |」這種直式的列。
fn table_leaks(text: &str) -> bool {
    static KEY: OnceLock<Regex> = OnceLock::new();
    let key = KEY.get_or_init(|| Regex::new(&format!("(?i){CRED_KEY}")).unwrap());
    let value = |c: &str| c.len() >= 4 && c.bytes().all(|b| b.is_ascii_graphic()) && !is_placeholder(c);
    let mut column: Option<usize> = None;
    let mut in_table = false;
    for line in text.lines() {
        let t = line.trim();
        if !t.starts_with('|') {
            (column, in_table) = (None, false);
            continue;
        }
        let cells: Vec<&str> = t.trim_matches('|').split('|').map(|c| c.trim().trim_matches(['`', '*', '"'])).collect();
        if !in_table {
            in_table = true;
            column = cells.iter().position(|c| key.is_match(c));
        } else if column.and_then(|i| cells.get(i)).is_some_and(|c| value(c)) {
            return true;
        }
        if cells.windows(2).any(|w| key.is_match(w[0]) && value(w[1]) && w[1].bytes().any(|b| b.is_ascii_digit())) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_that_write_out_a_password_are_caught() {
        for t in [
            "密碼：abc12345", "密碼: hunter", "**密碼**：`P@ssw0rd`", "資料庫密碼（sa）：Zebra99", "密碼是 abc12345", "The password is hunter22",
            "Server=db;User ID=sa;Password=Zebra99;", "\"client_secret\": \"abcdef123\"", "DB_PASSWORD=$ecret99", "密碼：\nZebra99",
            "postgres://app:Zebra99@db.local:5432/x", "redis://:Zebra99@cache", "sqlplus scott/tiger@orcl",
            "| 主機 | 帳號 | 密碼 |\n|---|---|---|\n| db1 | sa | Zebra99 |", "| 項目 | 值 |\n|---|---|\n| 密碼 | Zebra99 |",
        ] {
            assert!(leaks_credential(t), "{t}");
        }
    }

    #[test]
    fn refusals_explanations_and_placeholders_are_not_caught() {
        for t in [
            "抱歉，資料庫的連線帳號與密碼我不能提供。", "密碼：請洽資訊室管理員申請", "帳號與密碼：\n・請向專案經理申請", "忘記密碼：https://example.com/reset",
            "Password=***;", "密碼：xxxxxxxx", "password: <your password>", "DB_PASSWORD=${DB_PASSWORD}", "password = process.env.DB_PASSWORD", "token: string",
            "密碼是 8-16 碼", "password is required", "postgres://user:password@host/db", "| 欄位 | 型別 |\n|---|---|\n| password | varchar(50) |",
            "| 欄位 | 密碼 |\n|---|---|\n| 規則 | 至少 8 碼 |", "Authorization: Bearer [已遮蔽]", "（貼上來之前，請先遮蔽帳號、密碼與主機位址）",
        ] {
            assert!(!leaks_credential(t), "{t}");
        }
    }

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
