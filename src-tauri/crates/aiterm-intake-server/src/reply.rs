//! 寄出草稿。Server 支援 LINE、Teams、網頁表單、Email（用信件回覆）與 Telegram。
use crate::state::AppState;
use aiterm_intake_core::host::{Notifier, Secrets};
use aiterm_intake_core::{config, filter, line_delivery, line_source, line_text, store};

pub async fn send(st: &AppState, item_id: &str) -> Result<(), String> {
    send_with(st, item_id, false).await
}

/// `force` 只在人員明確要求時為 true（LINE 項目在 outbox 等待／需人員處理時立即用 push 送出）；其他情況與一般寄出相同。
pub async fn send_with(st: &AppState, item_id: &str, force: bool) -> Result<(), String> {
    let item = store::get_item(&st.pools.intake, item_id).await.map_err(|e| e.to_string())?.ok_or("找不到項目")?;
    if item.status != store::DRAFT {
        return Err("只有草稿可以寄出".into());
    }
    let body = item.reply_draft.clone().unwrap_or_default();
    if body.trim().is_empty() {
        return Err("回覆內容是空的".into());
    }
    if item.source == "web" {
        crate::mail::send_reply(st, &item.sender, &item.subject, &filter::redact(&body)).await?;
        store::mark_sent(&st.pools.intake, item_id).await.map_err(|e| e.to_string())?;
        st.events.changed();
        return Ok(());
    }
    if item.source == "telegram" {
        let (chat, reply_to) = aiterm_intake_core::telegram_source::reply_target(&item.sender, &item.message_id).ok_or("無法判斷要回覆的 Telegram 聊天室")?;
        let token = st.secrets.get(crate::telegram::TOKEN_SECRET).filter(|t| !t.trim().is_empty()).ok_or("尚未設定 Telegram 機器人")?;
        let base = st.telegram_api_base.lock().clone();
        crate::telegram::send_to_chat(&base, &token, chat, &filter::redact(&body), reply_to).await?;
        store::mark_sent(&st.pools.intake, item_id).await.map_err(|e| e.to_string())?;
        st.events.changed();
        return Ok(());
    }
    if item.source == "email" {
        let settings = crate::mail::load(&st.pools.intake).await;
        let cfg = aiterm_intake_core::config::load(&st.pools.intake, &item.project_id).await;
        // 回覆全部時要去掉我們自己（收信帳號與別名），否則會寄給自己。
        let (also_to, cc) = aiterm_intake_core::smtp::reply_all(&item.sender, item.to_addrs.as_deref().unwrap_or(""), item.cc_addrs.as_deref().unwrap_or(""), &[settings.sender(), cfg.alias.as_str()]);
        // 沒有 Message-ID 的信（用內容雜湊代替）沒有可串的對話。
        let orig_id = if item.message_id.starts_with("nomid:") { "" } else { item.message_id.as_str() };
        crate::mail::send_thread_reply(st, &item.sender, &item.subject, orig_id, &also_to, &cc, &filter::redact(&body)).await?;
        store::mark_sent(&st.pools.intake, item_id).await.map_err(|e| e.to_string())?;
        st.events.changed();
        return Ok(());
    }
    if item.source == "teams" {
        // Teams 回覆免費：不經 LINE 送達階梯、不記用量；失敗時項目維持草稿，原因由呼叫端寫進錯誤欄位。
        let g = config::load_global(&st.pools.intake).await;
        let secret = aiterm_intake_core::teams_api::teams_secret(st.secrets.as_ref());
        let api = aiterm_intake_core::teams_server::api_for(&g, secret.as_deref(), &st.teams_login_base.lock().clone());
        aiterm_intake_core::teams_server::send_item_reply(&st.pools.intake, api.as_ref(), item_id, &body).await?;
        st.events.changed();
        return Ok(());
    }
    if item.source != "line" {
        return Err(format!("server 目前還不能用「{}」管道回覆", item.source));
    }
    line_source::reply_target(&item.sender).ok_or("無法判斷要回覆的 LINE 使用者")?;
    // 依專案接的頻道找憑證與 outbox。
    let channel = aiterm_intake_core::line_channels::channel_of(&config::load(&st.pools.intake, &item.project_id).await).to_string();
    let token = st.secrets.get(&aiterm_intake_core::line_channels::token_id(&channel)).filter(|t| !t.trim().is_empty()).ok_or("尚未設定 LINE 的 Channel access token")?;
    let text = line_text::to_plain(&filter::redact(&body));
    let base = st.line_api_base.lock().clone();
    // 交給送達核心：免費 reply 優先，等不到才依政策 push。送出成功的收尾（已寄出、群組前情、用量）核心已做。
    // Queued：項目維持草稿；NeedsStaff：記成錯誤但回 Ok，不讓自動寄出流程再標成「寄失敗」。
    let policy = line_delivery::Policy::from(&config::load_global(&st.pools.intake).await);
    let api = line_delivery::HttpLineApi { base, token };
    let now = chrono::Utc::now().timestamp();
    // 用量只影響群組的 push 決定；私訊不必為此問 LINE。
    let usage_pct = if line_source::is_chat_key(&item.sender) { line_delivery::refresh_usage(&st.pools.intake, &channel, &api, &policy, now, false).await.pct } else { None };
    let ctx = line_delivery::Ctx { pool: &st.pools.intake, channel: &channel, api: &api, policy: &policy, usage_pct, now };
    // 已在「需人員處理」的項目再按一次寄出＝人員決定立即用 push 送出（會扣額度）。
    // 人員明確強制時，等待中（waiting）的也一樣立即 push；沒帶強制旗標的一般寄出只對 needs_staff 這樣做。
    if aiterm_intake_core::line_store::outbox_get(&st.pools.intake, item_id).await.map_err(|e| e.to_string())?.is_some_and(|r| r.state == "needs_staff" || (force && r.state == "waiting")) {
        line_delivery::force_push(&ctx, item_id).await?;
        st.events.changed();
        return Ok(());
    }
    match line_delivery::enqueue(&ctx, item_id, &item.sender, &text).await? {
        line_delivery::Outcome::Delivered(_) | line_delivery::Outcome::Queued => {}
        line_delivery::Outcome::NeedsStaff(why) => store::set_error(&st.pools.intake, item_id, &format!("需人員處理：{why}")).await.map_err(|e| e.to_string())?,
    }
    st.events.changed();
    Ok(())
}
