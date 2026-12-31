//! 派出去的 claude／codex 需要登入時：把卡片放回佇列、暫停派工給用同一種工具的 Agent，
//! 等使用者登入後按「已登入，繼續」。
//!
//! 跟額度用完（`tasks::quota`）不同：等多久都不會自己好，而且同一台電腦上的 Agent 共用同一個
//! 登入，繼續派只會一張一張失敗。放回佇列而不是在原分頁等：新開的行程一定會讀到新的登入。
//!
//! 訊號（claude 2.1.357、codex 0.163.0 實測）：
//! - claude 登出或憑證失效：`StopFailure` hook 帶 `error: "authentication_failed"`。
//! - claude 從沒設定過：停在選主題或選登入方式的畫面，不會有任何 hook。
//! - codex 沒登入：停在「Sign in with ChatGPT」；憑證失效時 rollout 帶 `unauthorized`。

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use parking_lot::Mutex;
use sqlx::SqlitePool;

use crate::tasks::store::{self, TaskRow};

pub const CLAUDE: &str = "claude";
pub const CODEX: &str = "codex";

/// `spawn_and_run` 發現 claude 停在登入／初次設定畫面時回的錯誤。
pub const NEEDS_LOGIN: &str = "Claude Code 需要登入或完成初次設定，沒有送出提示詞。";
/// 走橋接的卡片不用 Claude 的登入，要處理的是設定裡的供應商。
pub const BRIDGE_LOGIN: &str = "橋接的 AI 供應商拒絕了登入。請到設定檢查這個供應商的登入或金鑰，再按「重試」。";
pub const BRIDGE_SETUP: &str = "Claude Code 還沒完成初次設定。請在終端機執行一次 claude 完成設定，再按「重試」。";

/// 哪些工具正在等使用者登入。只放在記憶體：重開 AITerm 會再試一次，還沒登入就再被擋下。
#[derive(Default)]
pub struct LoginGate {
    needed: Mutex<BTreeSet<&'static str>>,
}

impl LoginGate {
    /// 回傳是不是剛剛才變成需要登入（只有這時要通知）。
    pub fn require(&self, cli: &'static str) -> bool {
        self.needed.lock().insert(cli)
    }

    pub fn clear(&self, cli: &str) -> bool {
        self.needed.lock().remove(cli)
    }

    pub fn needed(&self) -> Vec<&'static str> {
        self.needed.lock().iter().copied().collect()
    }
}

/// `StopFailure` 的內容是不是「要登入」。
pub fn is_login_failure(body: &serde_json::Value) -> bool {
    matches!(body.get("error").and_then(|e| e.as_str()), Some("authentication_failed" | "oauth_org_not_allowed"))
}

fn squash(screen: &str) -> String {
    screen.chars().filter(|c| !c.is_whitespace()).collect()
}

/// claude 停在初次設定（選主題）或選登入方式的畫面。TUI 的輸出沒有空白，去掉空白再比。
pub fn claude_login_screen(screen: &str) -> bool {
    let s = squash(screen);
    (s.contains("Choosethetextstyle") && s.contains("run/theme")) || (s.contains("Selectloginmethod:") && s.contains("1.Claudeaccount"))
}

/// codex 停在選登入方式的畫面。
pub fn codex_login_screen(screen: &str) -> bool {
    let s = squash(screen);
    s.contains("1.SigninwithChatGPT") && s.contains("Pressentertocontinue")
}

/// 這張卡用的工具正在等登入，先不派。走橋接的卡片不用 Claude 的登入，照常派。
pub fn held(task: &TaskRow, codex_agents: &HashSet<String>, needed: &[&str]) -> bool {
    let codex = !task.interactive
        && match task.agent_id.as_deref() {
            Some(a) => codex_agents.contains(a),
            None => task.cli.as_deref() == Some(CODEX),
        };
    if codex { needed.contains(&CODEX) } else { !task.use_bridge && needed.contains(&CLAUDE) }
}

/// 有沒有對話可以接著做。沒有對話記錄卻加上 `--resume`，claude 會直接啟動失敗。
pub fn can_resume(task: &TaskRow, codex: bool, projects_root: Option<&Path>) -> bool {
    match (task.session_id.as_deref(), projects_root) {
        (Some(_), _) if codex => task.session_path.as_deref().is_some_and(|p| Path::new(p).is_file()),
        (Some(sid), Some(root)) => crate::tasks::session_log::find_session_log(root, sid).is_some(),
        _ => false,
    }
}

/// 卡片回到自己佇列的最前面，等登入後再派。
pub async fn requeue(pool: &SqlitePool, task_id: &str, resume: bool) -> Result<(), sqlx::Error> {
    let t = store::get_task(pool, task_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    let order = match t.agent_id.as_deref() {
        Some(a) => crate::tasks::agents::first_queued_order(pool, a).await?.map(|f| f - 1.0).unwrap_or(t.sort_order),
        None => t.sort_order,
    };
    sqlx::query(
        "UPDATE tasks SET status = ?, resume_session = ?, sort_order = ?, tab_id = NULL,
             reply_wait_at = NULL, quota_wait_at = NULL WHERE id = ?",
    )
    .bind(store::STATUS_QUEUED)
    .bind(resume)
    .bind(order)
    .bind(task_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_login_errors_count_as_a_login_failure() {
        // 實測的 hook 內容（登出後送出提示詞）。
        assert!(is_login_failure(&json!({"hook_event_name":"StopFailure","error":"authentication_failed","last_assistant_message":"Not logged in · Please run /login"})));
        assert!(!is_login_failure(&json!({"error":"rate_limit"})));
        assert!(!is_login_failure(&json!({"error":"overloaded"})));
        assert!(!is_login_failure(&json!({})));
    }

    /// 三個畫面都是實際擷取的內容（去掉控制碼與空白）。
    #[test]
    fn login_screens_are_recognised_and_normal_screens_are_not() {
        let theme = "WelcometoClaudeCodev2.1.358Let'sgetstarted.ChoosethetextstylethatlooksbestwithyourterminalTochangethislater,run/theme❯✔Auto(matchterminal)Darkmode";
        let method = "ClaudeCodecanbeusedwithyourClaudesubscriptionorbilledbasedonAPIusagethroughyourConsoleaccount.Selectloginmethod:❯1.Claudeaccountwithsubscription·Individual,Team,orEnterprise2.AnthropicConsoleaccount";
        let codex = "WelcometoCodex,OpenAI'scommand-linecodingagentSigninwithChatGPTtouseCodexaspartofyourpaidplan>1.SigninwithChatGPTUsageincludedwithPlus2.SigninwithDeviceCodePressentertocontinue";
        assert!(claude_login_screen(theme) && claude_login_screen(method));
        assert!(claude_login_screen("Select login method:\n ❯ 1. Claude account with subscription"), "有空白也要認得");
        assert!(codex_login_screen(codex));
        for normal in ["❯ Try \"fix typecheck errors\"\n ⏵⏵ auto mode on", "Trustthisfolder?❯No,exitYes,Itrustthisfolder", "請幫我做登入頁：Select login method 的文案"] {
            assert!(!claude_login_screen(normal) && !codex_login_screen(normal), "{normal}");
        }
    }

    #[test]
    fn the_gate_reports_only_the_first_time_until_cleared() {
        let g = LoginGate::default();
        assert!(g.require(CLAUDE));
        assert!(!g.require(CLAUDE), "已經在等了，不要重複通知");
        assert!(g.require(CODEX));
        assert_eq!(g.needed(), vec![CLAUDE, CODEX]);
        assert!(g.clear(CLAUDE));
        assert_eq!(g.needed(), vec![CODEX]);
        assert!(g.require(CLAUDE), "清掉之後又需要登入，要再通知");
    }
}
