//! server 的派送目標：把題目建成看板／桌布／系統連線的卡片，卡片做完收回成回覆草稿，必要時自動寄出。
//!
//! 卡片由 server 編排器（`orchestrator`）執行（有指派 Agent 的卡）；沒有 Coder 時看板路線留在共用看板給成員認領。
//! 純規則與資料庫操作在核心 `aiterm_intake_core::intake_route`（桌面與 server 共用）。
use crate::state::AppState;
use aiterm_intake_core::board_store as bs;
use aiterm_intake_core::classify::{self, Kind};
use aiterm_intake_core::config::{self, Config, Handling, ServerRoute};
use aiterm_intake_core::host::Notifier;
use aiterm_intake_core::intake_route::{self as ir, Plan, Settled};
use aiterm_intake_core::{dispatcher, office_copies, store};

/// 這位 Agent 的系統連線清單（JSON 陣列）裡有沒有 `sys`。
pub fn agent_has_system(a: &bs::BoardAgent, sys: &str) -> bool {
    a.systems.as_deref().and_then(|j| serde_json::from_str::<Vec<String>>(j).ok()).is_some_and(|v| v.iter().any(|s| s == sys))
}

/// 題目是「提問」還是「要改程式」：外部客戶與只診斷的管道一律提問；內部且可改檔案的才問 AI 分類，
/// 沒設 AI 或分類失敗就保守當提問（同 `runner::decide_mode`）。分類會存回題目，不重複問。
async fn kind_of(st: &AppState, item: &store::IntakeItem, cfg: &Config) -> Kind {
    let kind = if item.sender_level != "internal" || cfg.handling(&item.source) != Handling::Edit {
        Kind::Question
    } else {
        match item.kind.as_deref() {
            Some("question") => Kind::Question,
            Some(_) => Kind::CodeChange,
            None => classify::classify(st.ai.as_ref(), &item.subject, &item.body).await.unwrap_or(Kind::Question),
        }
    };
    store::set_kind(&st.pools.intake, &item.id, kind.as_str(), None).await.ok();
    kind
}

async fn note(st: &AppState, item_id: &str, msg: &str) {
    store::set_error(&st.pools.intake, item_id, msg).await.ok();
}

/// 把這個專案還沒建卡的題目依 `server_route` 建成卡片。回傳這次建了幾張。
pub async fn route_project(st: &AppState, pid: &str, cfg: &Config) -> usize {
    let pool = &st.pools.intake;
    let items = store::list_routable(pool, pid).await.unwrap_or_default();
    if items.is_empty() || cfg.server_route == ServerRoute::Direct {
        return 0;
    }
    let agents = bs::list_agents(pool, pid).await.unwrap_or_default();
    let mut loads = ir::agent_loads(pool, pid).await.unwrap_or_default();
    let mut made = 0;
    let work_dir = crate::runner::project_work_dir(st, pid).await;
    for item in items {
        let diagnose = cfg.handling(&item.source).note_for(item.sender_level == "internal");
        let files = store::list_attachments(pool, &item.id).await.unwrap_or_default();
        let history = aiterm_intake_core::thread_ctx::build(pool, &item, cfg).await;
        let coder = |a: &bs::BoardAgent| a.kind == "coder" && !a.produces_spec;
        // 派不出去的題目不要每一輪都去掃資料夾。
        if cfg.server_route == ServerRoute::System {
            let sys = cfg.server_system_id.trim();
            if sys.is_empty() {
                note(st, &item.id, "派送目標是系統連線，但還沒選要用哪個系統").await;
                continue;
            }
            if ir::pick_agent(&agents, &loads, |a| coder(a) && agent_has_system(a, sys)).is_none() {
                note(st, &item.id, "沒有任何 Coder 裝了這個系統連線，請在 Agent 協作桌布上替一位 Coder 加上它").await;
                continue;
            }
        }
        let office = match st.office_root() {
            Some(root) => office_copies::poll(&item.id, &root, crate::runner::office_sources(&item, cfg, std::path::Path::new(work_dir.trim()), &files)).await,
            None => Some(Default::default()),
        };
        // 還在轉：這個專案下一輪再派，不要擋住其他專案。
        let Some(office) = office else { break };
        let refs = format!("{}{}", dispatcher::refs_note(&cfg.refs_for(item.sender_level == "internal")), office.note);
        let (agent, label, body, route_kind) = match cfg.server_route {
            ServerRoute::System => {
                let sys = cfg.server_system_id.trim();
                let Some(a) = ir::pick_agent(&agents, &loads, |a| coder(a) && agent_has_system(a, sys)) else { continue };
                store::set_kind(pool, &item.id, "question", None).await.ok();
                (Some(a), ir::ASK_LABEL, format!("{}{refs}", ir::system_goal(&item)), "system")
            }
            _ => {
                let question = kind_of(st, &item, cfg).await == Kind::Question;
                let a = ir::pick_agent(&agents, &loads, coder);
                let (label, body) = if question {
                    (ir::ASK_LABEL, format!("{}{refs}{history}", ir::question_body(&item, &files, diagnose)))
                } else {
                    (ir::WORK_LABEL, format!("{}{refs}{history}", ir::bug_body(&item, &files)))
                };
                // 有工程師才走桌布（要改程式的卡接審查鏈）；沒有就是留在共用看板的一般卡。
                let kind = match (a.is_some(), question) {
                    (true, false) => "canvas_bug",
                    (true, true) if cfg.server_route == ServerRoute::Canvas => "canvas_ask",
                    _ => "board",
                };
                (a, label, body, kind)
            }
        };
        let title = if label == ir::ASK_LABEL && route_kind != "system" { format!("提問：{}", ir::card_title(&item)) } else { ir::card_title(&item) };
        match ir::route_to_card(pool, &item, &Plan { title: &title, body: &body, agent, label }, route_kind).await {
            Ok(_) => {
                made += 1;
                if let Some(a) = agent {
                    *loads.entry(a.id.clone()).or_insert(0) += 1;
                }
                crate::audit::record(&st.pools.server, crate::runner::WHO, "item.routed", &item.id).await;
            }
            Err(e) => note(st, &item.id, &format!("建卡失敗：{e}")).await,
        }
    }
    if made > 0 {
        st.events.changed();
    }
    made
}

/// 收回所有已做完的卡片：轉成回覆草稿，成功且勾了自動寄出就寄。回傳收了幾題。
pub async fn settle_all(st: &AppState) -> usize {
    let items = store::list_on_board(&st.pools.intake).await.unwrap_or_default();
    let mut n = 0;
    for item in items {
        match ir::settle(&st.pools.intake, &item).await {
            Ok(Settled::Waiting) => {}
            Ok(Settled::Returned) => {
                n += 1;
                st.events.changed();
            }
            Ok(Settled::Drafted { success }) => {
                n += 1;
                crate::audit::record(&st.pools.server, crate::runner::WHO, "item.settled", &item.id).await;
                auto_reply(st, &item.id, success).await;
                st.events.changed();
            }
            Err(e) => log::warn!("server: 收回卡片失敗：{e}"),
        }
    }
    n
}

/// 依「自動寄出回覆」設定決定要不要寄：只有成功才自動寄；失敗保留為草稿並說明（同桌面）。
pub async fn auto_reply(st: &AppState, item_id: &str, success: bool) {
    let pool = &st.pools.intake;
    let Ok(Some(item)) = store::get_item(pool, item_id).await else { return };
    let cfg = config::load(pool, &item.project_id).await;
    let auto = if item.sender_level == "internal" { cfg.reply_internal_auto } else { cfg.reply_external_auto };
    if !auto {
        return;
    }
    if !success {
        note(st, item_id, "沒有成功，已保留為草稿，請確認後再寄出").await;
        return;
    }
    if let Some(why) = aiterm_intake_core::reply_attach::auto_send_block_for(pool, item_id, &cfg).await {
        note(st, item_id, why).await;
        return;
    }
    if let Err(e) = crate::reply::send(st, item_id).await {
        note(st, item_id, &format!("自動寄出失敗：{e}")).await;
    }
    st.events.changed();
}
