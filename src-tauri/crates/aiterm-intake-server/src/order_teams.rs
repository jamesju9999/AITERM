//! 工單接到 Teams：審核卡片的關卡，以及卡住、投件無法處理、完成、新開立的通知。
//! 規格：`docs/superpowers/specs/2026-12-30-factory-review-console-design.md`。
use crate::state::AppState;
use crate::{order_drop, order_flow, order_git, orchestrator};
use aiterm_intake_core::approval_cards::fits;
use aiterm_intake_core::approvals::{Gate, KIND_ORDER_MERGE, KIND_ORDER_SPEC};
use aiterm_intake_core::board_store::{BoardCard, DONE};
use aiterm_intake_core::config::{self, TeamsApproval};
use aiterm_intake_core::order_notices::{self as notices, Kind};
use aiterm_intake_core::order_store;
use aiterm_intake_core::orders::{self, Order, GATE_MERGE, GATE_SPEC};

/// 多半下一輪就自己好的暫時錯誤不通知。
const STUCK_SETTLE: i64 = 60;
/// 檔案還在複製、Office 還開著都會短暫出現。
const DROP_SETTLE: i64 = 600;
/// 內容放不進卡片時顯示開頭這麼多字。
const PREVIEW: usize = 1500;
/// 合併卡片最多列幾個檔案、測試結果最多幾個字。
const MAX_FILES: usize = 30;
const MAX_REPORT: usize = 1500;

fn kind_of(gate: &str) -> &'static str {
    if gate == GATE_MERGE { KIND_ORDER_MERGE } else { KIND_ORDER_SPEC }
}

pub fn gate_of(kind: &str) -> Option<&'static str> {
    match kind {
        KIND_ORDER_SPEC => Some(GATE_SPEC),
        KIND_ORDER_MERGE => Some(GATE_MERGE),
        _ => None,
    }
}

async fn teams_on(st: &AppState, pid: &str) -> bool {
    config::load(&st.pools.intake, pid).await.teams_approval != TeamsApproval::Off
}

// ---- 審核卡片 ----

pub async fn open_gates(st: &AppState) -> Vec<Gate> {
    let mut out = Vec::new();
    for p in crate::routes_data::project_list(st).await {
        if !teams_on(st, &p.id).await {
            continue;
        }
        for o in order_store::by_status(&st.pools.intake, &p.id, orders::ACTIVE).await.unwrap_or_default() {
            let Ok((v, cards)) = order_flow::view(st, &o, false).await else { continue };
            if let Some((gate, sha)) = v.awaiting {
                out.push(base(st, &o, &cards, gate, &sha, true).await);
            }
        }
    }
    out
}

/// `full` 會到 git 讀規格與改動的檔案。
pub async fn gate(st: &AppState, kind: &str, key: &str, full: bool) -> Result<Option<Gate>, sqlx::Error> {
    let (Some(name), Some((id, sha))) = (gate_of(kind), key.split_once('@')) else { return Ok(None) };
    let Some(o) = order_store::get(&st.pools.intake, id).await? else { return Ok(None) };
    let (v, cards) = order_flow::view(st, &o, false).await.map_err(sqlx::Error::Protocol)?;
    let open = v.awaiting.as_ref().is_some_and(|(g, s)| *g == name && s == sha);
    let mut g = base(st, &o, &cards, name, sha, open).await;
    if full && open {
        if name == GATE_SPEC {
            let spec = order_flow::spec_of(st, &o, &cards).await;
            let cmd = crate::new_system::proposed_test(st, &o, &spec).await;
            let unclear = cmd.as_deref().is_some_and(may_look_different);
            if let Some(cmd) = cmd {
                g.facts.push(("核准後的測試指令".into(), if cmd.is_empty() { "規格沒有寫；核准後不會自動測試".into() } else { cmd }));
            }
            fill_spec(&mut g, &spec).inspect(|()| {
                if unclear {
                    g.no_approve = Some("測試指令含有特殊符號，卡片上顯示的可能和實際執行的不同；請到 AITerm 的審核台確認後再核准。".into());
                }
            })
        } else {
            fill_merge(st, &mut g, &o, &cards).await
        }
        .map_err(sqlx::Error::Protocol)?;
    }
    Ok(Some(g))
}

async fn base(st: &AppState, o: &Order, cards: &[BoardCard], gate: &'static str, sha: &str, open: bool) -> Gate {
    Gate {
        kind: kind_of(gate).into(), key: format!("{}@{sha}", o.id), project_id: o.project_id.clone(), title: o.title.clone(),
        facts: vec![("建立者".into(), o.created_by.clone()), ("版本".into(), sha.chars().take(8).collect())],
        can_reject: true,
        no_approve: (gate == GATE_MERGE).then(|| "合併到主線要回 AITerm 的審核台看過差異再核准；有問題可以直接在這裡退回。".to_string()),
        open, closed_note: if open { None } else { Some(closed_note(st, o, gate, sha).await) },
        created_at: order_flow::waiting_since(st, o, cards).await, ..Default::default()
    }
}

async fn closed_note(st: &AppState, o: &Order, gate: &str, sha: &str) -> String {
    if o.status == orders::CANCELLED {
        return "這張工單已取消".into();
    }
    match order_store::decisions(&st.pools.intake, &o.id).await.unwrap_or_default().iter().rev().find(|d| d.gate == gate && d.sha == sha) {
        Some(d) if d.decision == "approve" => format!("{} 已核准", d.decided_by),
        Some(d) => format!("{} 已退回：{}", d.decided_by, d.reason),
        None => "這一版已經不用審了：主線或內容有變動，新的版本準備好會再送一張".into(),
    }
}

/// Teams 會把這些符號當成格式，畫面上的指令就不是真正會執行的那一個。
fn may_look_different(cmd: &str) -> bool {
    cmd.contains(['*', '[', ']', '`', '~', '\\', '<', '>', '#', '&']) || cmd.matches('_').count() > 1
}

fn head(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}……", s.chars().take(max).collect::<String>()) }
}

fn fill_spec(g: &mut Gate, spec: &str) -> Result<(), String> {
    if spec.trim().is_empty() {
        return Err("讀不到規格內容".into());
    }
    if fits(spec) {
        g.detail = spec.into();
    } else {
        g.detail = head(spec, PREVIEW);
        g.no_approve = Some("規格太長，卡片只顯示開頭；請到 AITerm 的審核台看完全文再核准。".into());
    }
    Ok(())
}

async fn fill_merge(st: &AppState, g: &mut Gate, o: &Order, cards: &[BoardCard]) -> Result<(), String> {
    let mut d = String::new();
    if let (Some(sha), Some(main)) = (o.integrated_sha.as_deref(), o.integrated_main_sha.as_deref()) {
        let files = order_git::changed_files(&orchestrator::work_dir_of(st, &o.project_id).await?, main, sha).await?;
        d.push_str(&format!("# 改動的檔案（{}）\n", files.len()));
        d.extend(files.iter().take(MAX_FILES).map(|f| format!("- {}\n", head(&f.replace('\t', " "), 200))));
        if files.len() > MAX_FILES {
            d.push_str(&format!("- ……另有 {} 個\n", files.len() - MAX_FILES));
        }
    }
    if let Some(r) = cards.iter().rev().find(|c| c.card_kind == orders::KIND_INTEGRATE && c.status == DONE).and_then(|c| c.ai_summary.as_deref()) {
        d.push_str(&format!("\n# 整合與測試結果\n{}\n", head(r, MAX_REPORT)));
    }
    g.detail = d;
    Ok(())
}

// ---- 通知 ----

pub async fn tell(st: &AppState, pid: &str, kind: Kind, text: &str) {
    if let Err(e) = notices::event(&st.pools.intake, pid, kind, text, crate::db::now()).await {
        log::warn!("記不下工單通知：{e}");
    }
}

pub async fn created(st: &AppState, o: &Order) {
    tell(st, &o.project_id, Kind::Created, &format!("🆕 新工單「{}」（{}）", o.title, o.created_by)).await;
}

/// 更新持續中的問題：卡住的工單與投件資料夾。
pub async fn scan(st: &AppState) {
    let pool = &st.pools.intake;
    for p in crate::routes_data::project_list(st).await {
        if !teams_on(st, &p.id).await {
            // 關掉的期間不追蹤；再打開時還沒解決的會通知一次。
            notices::states(pool, &p.id, &[], &[], crate::db::now()).await.ok();
            continue;
        }
        // 這一輪讀不到的維持原狀：當成解決了的話，之後會再通知一次。
        let (mut now, mut unknown) = (Vec::new(), Vec::new());
        let (Ok(mut open), Ok(waiting)) = (order_store::by_status(pool, &p.id, orders::ACTIVE).await, order_store::by_status(pool, &p.id, orders::QUEUED).await) else { continue };
        // 排隊中的只可能是開不了工，不必算整張工單的狀態。
        open.extend(waiting.into_iter().filter(|o| o.attention.is_some()));
        for o in open {
            match order_flow::problems(st, &o).await {
                Ok(why) if why.is_empty() => {}
                Ok(why) => now.push((format!("order:{}", o.id), Kind::Stuck, format!("⚠️ 工單「{}」卡住，需要人處理：{}", o.title, why.join("；")), STUCK_SETTLE)),
                Err(_) => unknown.push(format!("order:{}", o.id)),
            }
        }
        if !order_drop::checked(st, &p.id) {
            unknown.push("drop".into());
        } else if let Some(why) = order_drop::problem(st, &p.id) {
            now.push(("drop".into(), Kind::Refused, format!("📥 投件資料夾有問題：{why}"), DROP_SETTLE));
        }
        if let Err(e) = notices::states(pool, &p.id, &now, &unknown, crate::db::now()).await {
            log::warn!("更新不了工單通知：{e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_teams_would_reformat_are_sent_to_the_review_desk() {
        assert!(["npm test", "sh ./check.sh", "python3 -m unittest tests/test_app.py"].iter().all(|c| !may_look_different(c)));
        assert!(["python -m __init__", "ls *a*", "[x](http://y)"].iter().all(|c| may_look_different(c)));
    }

    #[test]
    fn a_spec_that_does_not_fit_shows_its_start_and_cannot_be_approved_in_teams() {
        let mut g = Gate::default();
        fill_spec(&mut g, "短規格").unwrap();
        assert_eq!((g.detail.as_str(), g.no_approve.is_none()), ("短規格", true));
        fill_spec(&mut g, &"字".repeat(7000)).unwrap();
        assert!(g.no_approve.is_some() && g.detail.chars().count() < PREVIEW + 10);
        assert!(fill_spec(&mut Gate::default(), " \n").is_err(), "讀不到就先不送卡片");
    }
}
