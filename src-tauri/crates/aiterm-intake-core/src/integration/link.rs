//! 綁定帳號：一次性代碼（使用者私訊給 Bot）與 Email 連結（開啟後按確認）。
//! 代碼與連結只存雜湊；使用者自己宣告的身分一律不採用。
use super::store::{Person, System};
use super::*;
use serde_json::{json, Value};

const CODE_SECS: i64 = 600;
const MAIL_SECS: i64 = 24 * 3600;
/// 同一個帳號 10 分鐘內最多猜錯幾次。
const MAX_WRONG: i64 = 5;
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn new_code() -> String {
    let mut b = [0u8; 8];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("系統亂數不可用");
    let s: String = b.iter().map(|x| ALPHABET[(x % 32) as usize] as char).collect();
    format!("AIT-{}-{}", &s[..4], &s[4..])
}

/// 訊息整則就是綁定代碼才算（一般聊天不會誤觸）。
pub(crate) fn code_in(text: &str) -> Option<String> {
    let t = text.trim().to_uppercase();
    let rest = t.strip_prefix("AIT-")?;
    let (a, b) = rest.split_once('-')?;
    let ok = |s: &str| s.len() == 4 && s.bytes().all(|c| ALPHABET.contains(&c));
    (ok(a) && ok(b)).then_some(t)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkReq {
    /// 內部系統的員工識別碼。
    pub external_ref: String,
    /// 這個人還不存在時用來建立。
    #[serde(default)]
    pub display_name: String,
    /// 只有 Email 需要指定；其他管道用代碼，在哪個 Bot 輸入就綁哪個。
    #[serde(default)]
    pub email: Option<String>,
}

impl Hub {
    /// 系統替使用者申請綁定。
    pub async fn request_link(&self, sys: &System, r: LinkReq) -> Res<Value> {
        if !sys.config.link {
            return Err(err(403, "這個系統沒有申請綁定的權限"));
        }
        let ext = r.external_ref.trim();
        if ext.is_empty() {
            return Err(err(400, "external_ref 不能是空的"));
        }
        // 只能替這個系統可以聯絡的人申請；人還不存在時也要先擋。
        if !sys.config.targets.iter().any(|t| t == "person:*" || t.strip_prefix("person:") == Some(ext)) {
            return Err(err(403, "這個系統不能替這個人申請綁定"));
        }
        let known: Option<Person> = store::person(&self.pool, ext).await?.filter(|p| p.external_ref.as_deref() == Some(ext));
        let p = match known {
            Some(p) => p,
            None => store::save_person(&self.pool, None, &r.display_name, ext, "", self.now()).await?,
        };
        if !p.active {
            return Err(err(409, "這個人已停用"));
        }
        match r.email.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
            Some(mail) => self.mail_link(&p, mail, &sys.id, &sys.name).await,
            None => self.link_code(&p, &sys.id, &sys.name).await,
        }
    }

    /// 產生代碼；同一個人先前沒用掉的代碼立即失效。
    pub async fn link_code(&self, p: &Person, system: &str, actor: &str) -> Res<Value> {
        let (code, now) = (new_code(), self.now());
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM link_codes WHERE kind = 'code' AND person_id = ? AND used_at IS NULL").bind(&p.id).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO link_codes (hash, kind, person_id, integration_id, expires_at) VALUES (?, 'code', ?, ?, ?)").bind(hash(&code)).bind(&p.id).bind(system).bind(now + CODE_SECS).execute(&mut *tx).await?;
        store::audit(&mut *tx, now, system, actor, "link.request", &p.id, "code").await?;
        tx.commit().await?;
        Ok(json!({"person_id": p.id, "code": code, "expires_at": now + CODE_SECS, "instructions": "請使用者用要綁定的 LINE、Telegram 或 Teams 帳號，把這組代碼私訊給機器人"}))
    }

    /// 寄出 Email 綁定連結。
    pub async fn mail_link(&self, p: &Person, email: &str, system: &str, actor: &str) -> Res<Value> {
        let address = store::normalize_address(EMAIL, email);
        if !crate::rules::valid_address(&address) || !address.contains('@') {
            return Err(err(400, "信箱格式不正確"));
        }
        let base = store::settings(&self.pool).await.public_url;
        if base.is_empty() {
            return Err(err(409, "尚未設定公開網址，無法用 Email 綁定"));
        }
        let (code, now) = (random(), self.now());
        sqlx::query("DELETE FROM link_codes WHERE kind = 'mail' AND person_id = ? AND used_at IS NULL").bind(&p.id).execute(&self.pool).await?;
        sqlx::query("INSERT INTO link_codes (hash, kind, person_id, channel, address, integration_id, expires_at) VALUES (?, 'mail', ?, 'email', ?, ?, ?)").bind(hash(&code)).bind(&p.id).bind(&address).bind(system).bind(now + MAIL_SECS).execute(&self.pool).await?;
        self.gw.mail(&address, "確認綁定信箱", &format!("{} 你好：\n\n請開啟以下連結並按下確認，之後系統通知會寄到這個信箱（24 小時內有效）：\n{base}/i/l/{code}\n\n如果不是你要求的，請忽略這封信。", p.display_name)).await.map_err(|e| err(502, format!("寄信失敗：{e}")))?;
        store::audit(&self.pool, now, system, actor, "link.request", &p.id, "email").await?;
        Ok(json!({"person_id": p.id, "expires_at": now + MAIL_SECS, "sent": true}))
    }

    /// 使用者把代碼私訊給 Bot；回傳要告訴他的話。
    pub(crate) async fn redeem(&self, channel: &str, bot: &str, address: &str, code: &str) -> Res<String> {
        let now = self.now();
        let sender = format!("{channel}|{bot}|{address}");
        let wrong: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM link_attempts WHERE sender = ? AND at > ?").bind(&sender).bind(now - CODE_SECS).fetch_one(&self.pool).await?;
        if wrong >= MAX_WRONG {
            return Ok("嘗試太多次，請 10 分鐘後再試。".into());
        }
        // 先看能不能綁，再把代碼標成用過；標記是單一語句，同一組代碼只會成功一次。
        let hit: Option<(String, String)> = sqlx::query_as("UPDATE link_codes SET used_at = ?1 WHERE hash = ?2 AND kind = 'code' AND used_at IS NULL AND expires_at > ?1 RETURNING person_id, integration_id").bind(now).bind(hash(code)).fetch_optional(&self.pool).await?;
        let Some((person_id, system)) = hit else {
            sqlx::query("INSERT INTO link_attempts (sender, at) VALUES (?, ?)").bind(&sender).bind(now).execute(&self.pool).await?;
            return Ok("代碼不正確或已過期，請重新申請。".into());
        };
        let Some(p) = store::person_by_id(&self.pool, &person_id).await?.filter(|p| p.active) else {
            return Ok("這個帳號已停用，無法綁定。".into());
        };
        match store::bind_with(&self.pool, &p.id, channel, bot, address, "code", now, system.is_empty()).await {
            Ok(()) => {
                store::audit(&self.pool, now, &system, &p.display_name, "link.bound", &p.id, channel).await?;
                self.gw.changed();
                Ok(format!("✅ 已綁定為「{}」。", p.display_name))
            }
            Err(e) if e.status == 409 => Ok(format!("無法綁定：{}。", e.msg)),
            Err(e) => Err(e),
        }
    }

    /// Email 連結目前要綁定的（姓名, 信箱）；過期或用過回 `None`。只查看，不會綁定。
    pub(crate) async fn mail_link_info(&self, code: &str) -> Res<Option<(String, String)>> {
        Ok(sqlx::query_as("SELECT p.display_name, l.address FROM link_codes l JOIN people p ON p.id = l.person_id AND p.active = 1 WHERE l.hash = ? AND l.kind = 'mail' AND l.used_at IS NULL AND l.expires_at > ?").bind(hash(code)).bind(self.now()).fetch_optional(&self.pool).await?)
    }

    /// 按下確認：綁定信箱。
    pub(crate) async fn confirm_mail_link(&self, code: &str) -> Res<bool> {
        let now = self.now();
        let Some((name, _)) = self.mail_link_info(code).await? else { return Ok(false) };
        let hit: Option<(String, String, String)> = sqlx::query_as("UPDATE link_codes SET used_at = ?1 WHERE hash = ?2 AND kind = 'mail' AND used_at IS NULL AND expires_at > ?1 RETURNING person_id, address, integration_id").bind(now).bind(hash(code)).fetch_optional(&self.pool).await?;
        let Some((person, address, system)) = hit else { return Ok(false) };
        store::bind_with(&self.pool, &person, EMAIL, "", &address, "email_link", now, system.is_empty()).await?;
        store::audit(&self.pool, now, &system, &name, "link.bound", &person, EMAIL).await?;
        self.gw.changed();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;

    #[test]
    fn only_a_whole_message_that_is_a_code_counts() {
        assert_eq!(code_in(" ait-abcd-2345 ").as_deref(), Some("AIT-ABCD-2345"));
        for t in ["AIT-ABCD-234", "我的代碼 AIT-ABCD-2345", "AIT-ABCO-1230", "綁定"] {
            assert_eq!(code_in(t), None, "{t}");
        }
        assert!(code_in(&new_code()).is_some());
    }

    #[tokio::test]
    async fn a_code_works_once_and_expires() {
        let (h, g) = hub_with_fake().await;
        let p = store::save_person(&h.pool, None, "甲", "e1", "", NOW).await.unwrap();
        let code = h.link_code(&p, "", "管理員").await.unwrap()["code"].as_str().unwrap().to_string();
        assert!(h.redeem(LINE, "default", UID, &code).await.unwrap().contains("已綁定"));
        assert_eq!(store::person_by_address(&h.pool, LINE, "default", UID).await.unwrap().unwrap().id, p.id);
        assert!(h.redeem(TELEGRAM, "", "55", &code).await.unwrap().contains("不正確"), "用過的代碼不能再綁另一個帳號");
        let late = h.link_code(&p, "", "管理員").await.unwrap()["code"].as_str().unwrap().to_string();
        g.advance(CODE_SECS);
        assert!(h.redeem(TELEGRAM, "", "55", &late).await.unwrap().contains("不正確"));
        let all: String = store::audit_recent(&h.pool, 50).await.unwrap().iter().map(|a| format!("{}{}", a.target, a.detail)).collect();
        assert!(!all.contains(&code) && !all.contains(&late), "稽核不能有代碼");
    }

    #[tokio::test]
    async fn guessing_is_limited_per_account_even_with_the_right_code() {
        let h = hub().await;
        let p = store::save_person(&h.pool, None, "甲", "", "", NOW).await.unwrap();
        let code = h.link_code(&p, "", "x").await.unwrap()["code"].as_str().unwrap().to_string();
        for _ in 0..MAX_WRONG {
            h.redeem(TELEGRAM, "", "66", "AIT-AAAA-AAAA").await.unwrap();
        }
        assert!(h.redeem(TELEGRAM, "", "66", &code).await.unwrap().contains("太多次"));
        assert!(h.redeem(TELEGRAM, "", "77", &code).await.unwrap().contains("已綁定"), "別的帳號不受影響");
    }

    #[tokio::test]
    async fn an_email_is_bound_only_after_confirming_not_after_opening_the_link() {
        let (h, g) = hub_with_fake().await;
        store::save_settings(&h.pool, store::Settings { public_url: "https://desk.example.com/".into(), ..Default::default() }).await.unwrap();
        let p = store::save_person(&h.pool, None, "甲", "e1", "", NOW).await.unwrap();
        h.mail_link(&p, "A@Example.com", "", "x").await.unwrap();
        let body = g.mails.lock()[0].2.clone();
        let code = body.split("/i/l/").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
        assert_eq!(h.mail_link_info(&code).await.unwrap().unwrap().1, "a@example.com");
        assert!(store::bindings(&h.pool, &p.id).await.unwrap().is_empty(), "只開連結不會綁定");
        assert!(h.confirm_mail_link(&code).await.unwrap());
        assert!(!h.confirm_mail_link(&code).await.unwrap(), "連結只能用一次");
        let log = store::audit_recent(&h.pool, 10).await.unwrap();
        let bound = log.iter().find(|r| r.action == "link.bound").unwrap();
        assert_eq!((bound.actor.as_str(), bound.target.as_str()), (p.display_name.as_str(), p.id.as_str()), "紀錄要看得出是誰");
        assert_eq!(store::bindings(&h.pool, &p.id).await.unwrap()[0].address, "a@example.com");
    }

    #[tokio::test]
    async fn a_system_needs_permission_to_request_links() {
        let h = hub().await;
        let (s, _) = store::add_system(&h.pool, "s", Default::default(), NOW).await.unwrap();
        let r = LinkReq { external_ref: "e9".into(), display_name: "丙".into(), email: None };
        assert_eq!(h.request_link(&s, r).await.unwrap_err().status, 403);
        assert!(store::people(&h.pool).await.unwrap().is_empty());
    }
}
