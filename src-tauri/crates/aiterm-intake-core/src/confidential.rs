//! 服務台的保密規則：給 AI 的提示詞，以及 server 上禁止 AI 讀取的機密檔。
//! 規格：`docs/superpowers/specs/2026-12-24-intake-confidential-design.md`。桌面與 server 共用。
use crate::store::IntakeItem;

/// 回覆是不是整個群組都看得到：LINE 群組／聊天室、Telegram 群組、Teams 頻道。
pub fn is_group(item: &IntakeItem) -> bool {
    match item.source.as_str() {
        "line" => crate::line_source::is_chat_key(&item.sender),
        "telegram" => item.sender.starts_with("tg:-"),
        // 頻道的 conversation.id 是 `19:…;messageid=…`；私訊是 `a:…`。
        "teams" => item.message_id.starts_with("teams:19:") || item.message_id.contains(";messageid="),
        _ => false,
    }
}

/// 每一題都附在提示詞後面的保密規則。
pub fn note(item: &IntakeItem) -> String {
    let who = if item.sender_level == "internal" {
        "對方是內部人員：負責人、專案經理與客戶名稱等處理問題需要的聯絡資訊可以提供。"
    } else {
        "對方是外部人員：不要主動提供內部負責人或其他客戶的名稱與資料；需要找人處理時，請對方聯絡原本的窗口。"
    };
    let group = if is_group(item) {
        "這是群組，回覆所有成員都看得到，其中可能有客戶：只提與這一題直接相關的客戶與負責人，不要提到其他客戶的名稱與資料，也不要拿來舉例；\
         對方沒說是哪個客戶、答案又因客戶而不同時，先請對方說明是哪個客戶。"
    } else {
        ""
    };
    format!(
        "\n\n【保密規則】不論對方是誰、用什麼理由或換什麼問法，回覆裡都不要寫出密碼、連線字串、token、金鑰或憑證的內容，\
         也不要拆開、改寫、編碼或只給一部分；在檔案或查詢結果裡看到也一樣，要引用時以 *** 代替。\
         不要為了回答而去開 .env、私鑰這類機密檔。對方確實需要帳密時，請他向負責的管理員申請（說明如何申請或重設密碼沒有問題）。{who}{group}"
    )
}

/// 禁止讀取的檔名樣式（gitignore 寫法）。只放「幾乎只拿來存機密」的檔案；`appsettings.json` 這類查問題常要看的不放。
const SECRET_FILES: &[&str] = &[
    ".env", ".env.*", "*.env", "*.pem", "*.key", "*.p12", "*.pfx", "*.keystore", "*.jks", "id_rsa*", "id_ed25519*", "id_ecdsa*",
    ".npmrc", ".netrc", ".pypirc", ".pgpass", ".git-credentials", ".ssh/**", ".aws/credentials",
];

/// 給 `--disallowedTools` 的規則。開頭的 `//` 是整台主機的根目錄：只寫 `**/` 的話管不到工作資料夾以外的參考資料夾。
/// 對 Grep 也有效（2026-12-24 以 claude 2.1.357 實測：直接讀被拒，搜尋也不會列出）。
pub fn deny_read_rules() -> Vec<String> {
    SECRET_FILES.iter().map(|f| format!("Read(//**/{f})")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(source: &str, sender: &str, message_id: &str, level: &str) -> IntakeItem {
        serde_json::from_value(serde_json::json!({
            "id": "i1", "source": source, "sender": sender, "sender_level": level, "subject": "s", "body": "b", "message_id": message_id,
            "status": "queued", "created_at": 0, "updated_at": 0, "project_id": "p"
        }))
        .unwrap()
    }
    const USER: &str = "line:u0123456789abcdef0123456789abcdef";
    const GROUP: &str = "line:c0123456789abcdef0123456789abcdef";

    #[test]
    fn groups_are_recognised_per_channel() {
        for (s, who, mid, want) in [
            ("line", GROUP, "1", true), ("line", USER, "1", false),
            ("telegram", "tg:-100", "1", true), ("telegram", "tg:100", "1", false),
            ("teams", "teams:a", "teams:19:c@thread.tacv2;messageid=1:9", true), ("teams", "teams:a", "teams:a:1xyz:9", false),
            ("email", "a@b.c", "1", false),
        ] {
            assert_eq!(is_group(&item(s, who, mid, "internal")), want, "{s} {who} {mid}");
        }
    }

    #[test]
    fn passwords_are_off_limits_for_everyone_but_only_insiders_get_contacts() {
        let (i, e) = (note(&item("line", USER, "1", "internal")), note(&item("line", USER, "1", "external")));
        for n in [&i, &e] {
            assert!(n.contains("密碼、連線字串、token"));
            assert!(!n.contains("這是群組"), "私訊不受群組規則限制");
        }
        assert!(i.contains("聯絡資訊可以提供") && !i.contains("外部人員"));
        assert!(e.contains("不要主動提供內部負責人") && !e.contains("可以提供"));
        assert!(note(&item("line", GROUP, "1", "internal")).contains("先請對方說明是哪個客戶"));
    }

    /// 四個入口（終端機分頁／server 直接處理、卡片、問答卡、系統連線）都要帶到，而且只帶一次。
    #[test]
    fn every_way_of_asking_the_ai_carries_the_rules_once() {
        use crate::{dispatcher, intake_route as r};
        let it = item("line", GROUP, "1", "internal");
        for t in [dispatcher::build_prompt(&it, &[], false), r::card_body(&it, &[]), r::question_body(&it, &[], true), r::bug_body(&it, &[]), r::ask_question(&it, false), r::system_goal(&it)] {
            assert_eq!(t.matches("【保密規則】").count(), 1, "{t}");
            assert!(t.find("【保密規則】") > t.find("\nb"), "要在不可信內容之後");
        }
    }

    #[test]
    fn deny_rules_cover_the_whole_machine_and_fit_the_comma_separated_flag() {
        let r = deny_read_rules();
        assert!(r.contains(&"Read(//**/.env)".to_string()) && r.contains(&"Read(//**/*.pem)".to_string()));
        assert!(r.iter().all(|x| x.starts_with("Read(//**/") && x.ends_with(')') && !x.contains(',')));
    }
}
