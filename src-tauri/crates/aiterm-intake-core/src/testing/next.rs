//! 「下一步」：這個專案現在輪到誰、要做什麼。測試網頁與桌面版都用這一份，兩邊才不會各說各的。
//! 只回代碼與數字，文字由畫面翻譯。

use super::{defects, rounds, Result};
use serde::Serialize;
use sqlx::SqlitePool;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Next {
    pub code: &'static str,
    /// 輪到看的這個人動手；false＝在等別人，或沒有要做的。
    pub mine: bool,
    pub n: i64,
    /// 另外還有幾個（目前只有建立重測時，還沒修好的問題數）。
    pub more: i64,
    /// 說的是哪一輪：進行中的，或最近一輪。
    pub round: Option<rounds::RetestRound>,
}

/// 派給 AI 修正的進度摘要。
#[derive(Debug, Clone, Copy, Default)]
pub struct AiCounts {
    /// 做完、等人確認回報。
    pub ready: i64,
    /// 放在共用看板，沒有人領取。
    pub unclaimed: i64,
    /// 還在做。
    pub busy: i64,
    pub failed: i64,
}

pub enum Viewer<'a> {
    Tester { id: &'a str, lead: bool },
    Engineer { can_release: bool, ai: AiCounts },
}

pub async fn of(pool: &SqlitePool, pid: &str, who: Viewer<'_>) -> Result<Next> {
    let state = rounds::retest_state(pool, pid).await?;
    let all = defects::all(&mut *pool.acquire().await?, pid).await?;
    let active = state.round.clone();
    // 還沒送出的那一輪剛回報的，工程師還不能處理。
    let sent: Vec<&defects::Defect> = all.iter().filter(|d| active.as_ref().is_none_or(|r| r.id != d.round_id)).collect();
    let count = |f: &dyn Fn(&defects::Defect) -> bool| sent.iter().filter(|d| f(d)).count() as i64;
    let working = |d: &defects::Defect| matches!(d.status.as_str(), "open" | "fixing");
    let asked = count(&|d| working(d) && d.proposal.is_some());
    let open = count(&|d| d.status == "open" && d.proposal.is_none());
    let fixing = count(&|d| d.status == "fixing" && d.proposal.is_none());
    let retest = count(&|d| d.status == "retest" && !d.auto_check);
    let latest: Option<rounds::RetestRound> = match &active {
        Some(r) => Some(r.clone()),
        None => sqlx::query_as("SELECT id, no, status FROM test_rounds WHERE id = ?").bind(&state.latest).fetch_optional(pool).await?,
    };
    let say = |code: &'static str, mine: bool, n: i64| Next { code, mine, n, more: 0, round: latest.clone() };
    let lead = matches!(who, Viewer::Tester { lead: true, .. });
    let engineer = matches!(who, Viewer::Engineer { .. });

    if let Viewer::Engineer { ai, .. } = &who {
        if ai.ready > 0 {
            return Ok(say("ai_ready", true, ai.ready));
        }
        if open + ai.failed > 0 {
            return Ok(say("fix", true, open + ai.failed));
        }
        if ai.unclaimed > 0 {
            return Ok(say("ai_claim", true, ai.unclaimed));
        }
        let by_hand = fixing - ai.busy;
        if by_hand > 0 {
            return Ok(say("report", true, by_hand));
        }
        if ai.busy > 0 {
            return Ok(say("ai_busy", false, ai.busy));
        }
    }

    if let Some(r) = &active {
        if r.status == "preparing" {
            if lead {
                if let Some(code) = rounds::lacking(&mut *pool.acquire().await?, &r.id).await? {
                    return Ok(say(code, true, 0));
                }
            }
            let same = lead && rounds::base(pool, &r.id).await?.is_some_and(|b| b.same);
            return Ok(say(if same { "start_same" } else if lead { "start" } else { "wait_start" }, lead, 0));
        }
        let items: Vec<(String, Option<String>, Option<String>, Option<String>)> = sqlx::query_as("SELECT result, assignee_id, skip_by, skip_ok_by FROM test_items WHERE round_id = ?").bind(&r.id).fetch_all(pool).await?;
        let of = |f: &dyn Fn(&(String, Option<String>, Option<String>, Option<String>)) -> bool| items.iter().filter(|i| f(i)).count() as i64;
        let pending = of(&|i| i.0 == "pending");
        if let Viewer::Tester { id, .. } = &who {
            let mine = of(&|i| i.0 == "pending" && i.1.as_deref() == Some(*id) && i.2.is_none());
            let skips = of(&|i| i.0 == "pending" && i.2.is_some() && i.3.is_none());
            let free = of(&|i| i.0 == "pending" && i.1.is_none() && i.2.is_none());
            if mine > 0 {
                return Ok(say("test", true, mine));
            }
            if lead && skips > 0 {
                return Ok(say("skips", true, skips));
            }
            if free > 0 {
                return Ok(say(if lead { "assign" } else { "free" }, true, free));
            }
            if lead && pending == 0 {
                let found = all.iter().any(|d| d.round_id == r.id && d.item_id.is_none() && d.status == "open");
                let (fail, blocked) = (of(&|i| i.0 == "fail"), of(&|i| i.0 == "blocked"));
                return Ok(if blocked > 0 && fail == 0 && !found { say("blocked", true, blocked) } else { say("submit", true, 0) });
            }
            if !lead && of(&|i| i.1.as_deref() == Some(*id)) > 0 {
                let done: Option<i64> = sqlx::query_scalar("SELECT 1 FROM test_round_done WHERE round_id = ? AND tester_id = ?").bind(&r.id).bind(*id).fetch_optional(pool).await?;
                if done.is_none() {
                    return Ok(say("done", true, 0));
                }
            }
        }
        return Ok(if pending > 0 { say("wait_testers", false, pending) } else { say("wait_submit", false, 0) });
    }

    if asked > 0 {
        return Ok(say(if lead { "decide" } else { "wait_decide" }, lead, asked));
    }
    let to_fix = open + fixing;
    if retest > 0 {
        let code = if state.auto { "wait_version" } else if lead { "retest" } else { "wait_retest" };
        return Ok(Next { more: to_fix, ..say(code, lead && !state.auto, retest) });
    }
    if to_fix > 0 {
        return Ok(say("wait_fix", false, to_fix));
    }
    Ok(match latest.as_ref().map(|r| r.status.as_str()) {
        None => say(if lead { "first" } else { "none" }, lead, 0),
        Some("known_issues") => {
            let can = matches!(who, Viewer::Engineer { can_release: true, .. });
            say(if can { "release" } else { "wait_release" }, can, 0)
        }
        Some("failed") if state.auto => say("wait_version", false, 0),
        // 問題都處理好了，但那一輪沒有通過（例如還有沒測的）：要再測一輪才有結論。
        Some("failed") => say(if lead { "again" } else { "wait_again" }, lead, 0),
        Some(_) => say(if engineer || !lead { "finished" } else { "finished_lead" }, false, 0),
    })
}
