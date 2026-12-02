//! 單一頻道的增量匯出：抓訊息 → 抓回覆 → （選配）下載附件 → 渲染 → 內容有變才寫檔。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, SecondsFormat, Utc};

use crate::config::TeamsChannelSel;
use crate::teams::graph::{GraphClient, GraphError, GraphMessage};
use crate::teams::render::{render_thread, AttachmentOutcomes, ThreadCtx};
use crate::teams::sanitize::sanitize_component;
use crate::teams::state::ChannelState;

/// Graph 依「整條回覆鏈的最後修改時間」由新到舊排序；連續遇到這麼多條不比截止時間新的串，就確定已越過邊界。
/// 留餘裕是因為我們算出的 chain 與 Graph 內部排序依據可能有細微出入。
const STOP_AFTER_OLDER: usize = 20;

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub include_attachments: bool,
    /// true = 忽略游標，整個頻道重抓。
    pub full: bool,
    /// 只在「完整同步或沒有游標」時生效：只抓最近 N 個月（以 30 天計）內有動靜的討論串。None = 全部歷史。
    pub since_months: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct ChannelReport {
    pub threads_written: usize,
    pub threads_unchanged: usize,
    pub attachments_saved: usize,
    pub attachments_failed: usize,
    /// 下載附件時被 403：多半是 Azure App 沒加 Files.Read.All 或沒同意。
    pub files_permission_missing: bool,
}

fn io_err(e: std::io::Error) -> GraphError {
    GraphError::Other(format!("寫檔失敗：{e}"))
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<bool> {
    if let Ok(old) = std::fs::read_to_string(path) {
        if old == content {
            return Ok(false);
        }
    }
    std::fs::write(path, content)?;
    Ok(true)
}

/// 同一個根訊息永遠寫同一個檔：標題改了也不要多出一份，所以先找結尾 `-{id}.md` 的既有檔。
fn md_path_for(dir: &Path, root: &GraphMessage, title: &str) -> PathBuf {
    let suffix = format!("-{}.md", root.id);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.filter_map(|e| e.ok()) {
            if e.file_name().to_string_lossy().ends_with(&suffix) {
                return e.path();
            }
        }
    }
    let date: String = root.created_date_time.chars().take(10).collect();
    let slug = sanitize_component(title, 40);
    dir.join(format!("{date}-{slug}-{}.md", sanitize_component(&root.id, 40)))
}

/// 同時處理的討論串數（每串：抓回覆→下載附件→渲染→寫檔）。
const THREAD_CONCURRENCY: usize = 4;

/// 匯出進度：`threads_seen` 是目前已從 Graph 列出的討論串數，`threads_done` 是已處理完的數量。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExportProgress {
    pub threads_done: usize,
    pub threads_seen: usize,
}

/// 單一討論串的處理結果，由串流收集端累加進 `ChannelReport`。
#[derive(Debug, Default)]
struct ThreadOutcome {
    /// None = 這串沒有可渲染內容而略過。
    written: Option<bool>,
    attachments_saved: usize,
    attachments_failed: usize,
    files_permission_missing: bool,
}

async fn process_thread(
    graph: &GraphClient,
    dir: &Path,
    sel: &TeamsChannelSel,
    opts: &ExportOptions,
    root: &GraphMessage,
) -> Result<ThreadOutcome, GraphError> {
    let ctx = ThreadCtx { team: &sel.team_name, channel: &sel.channel_name };
    let mut out = ThreadOutcome::default();
    // 回覆已隨根訊息內嵌；超過上限時 Graph 會帶 replies@odata.nextLink，補抓其餘。
    let mut replies = root.replies.clone();
    if let Some(link) = root.replies_next_link.as_deref() {
        replies.extend(graph.fetch_remaining_replies(link).await?);
    }

    // 先用不含附件結果的渲染取得標題，決定檔名（含附件資料夾名稱）。
    let Some(probe) = render_thread(&ctx, root, &replies, &HashMap::new()) else { return Ok(out) };
    let md_path = md_path_for(dir, root, &probe.title);
    let stem = md_path.file_stem().unwrap_or_default().to_string_lossy().to_string();

    let mut outcomes: AttachmentOutcomes = HashMap::new();
    // 同一討論串內已用過的附件檔名（小寫比較，相容不分大小寫的檔案系統）。
    let mut used_names: HashSet<String> = HashSet::new();
    if opts.include_attachments {
        for msg in std::iter::once(root).chain(replies.iter()) {
            if msg.is_deleted() {
                continue;
            }
            for a in &msg.attachments {
                let (Some(name), Some(url)) = (a.name.as_deref(), a.content_url.as_deref()) else { continue };
                let att_dir = dir.join(format!("{stem}.attachments"));
                let mut file_name = sanitize_component(name, 80);
                if !used_names.insert(file_name.to_lowercase()) {
                    // 撞名：加上附件 id 前綴。依附件出現順序與 id 決定，重新同步時檔名穩定。
                    file_name = format!("{}-{file_name}", sanitize_component(&a.id, 40));
                    used_names.insert(file_name.to_lowercase());
                }
                let target = att_dir.join(&file_name);
                let rel = format!("{stem}.attachments/{file_name}");
                if target.exists() {
                    outcomes.insert(a.id.clone(), Some(rel));
                    out.attachments_saved += 1;
                    continue;
                }
                match graph.download_shared_file(url).await {
                    Ok(bytes) => {
                        // 單一附件寫檔失敗（路徑太長、磁碟滿…）不可中止整個頻道，否則游標不前進、下次同樣卡住。
                        let saved = std::fs::create_dir_all(&att_dir).and_then(|_| std::fs::write(&target, bytes));
                        if saved.is_ok() {
                            outcomes.insert(a.id.clone(), Some(rel));
                            out.attachments_saved += 1;
                        } else {
                            outcomes.insert(a.id.clone(), None);
                            out.attachments_failed += 1;
                        }
                    }
                    Err(e) => {
                        if matches!(e, GraphError::Forbidden(_)) {
                            out.files_permission_missing = true;
                        }
                        outcomes.insert(a.id.clone(), None);
                        out.attachments_failed += 1;
                    }
                }
            }
        }
    }

    let Some(rendered) = render_thread(&ctx, root, &replies, &outcomes) else { return Ok(out) };
    out.written = Some(write_if_changed(&md_path, &rendered.markdown).map_err(io_err)?);
    Ok(out)
}

pub async fn export_channel(
    graph: &GraphClient,
    root_dir: &Path,
    sel: &TeamsChannelSel,
    state: &mut ChannelState,
    opts: &ExportOptions,
    now: DateTime<Utc>,
    on_progress: &(dyn Fn(ExportProgress) + Send + Sync),
) -> Result<ChannelReport, GraphError> {
    use futures_util::StreamExt;

    let dir = root_dir
        .join("teams")
        .join(sanitize_component(&sel.team_name, 60))
        .join(sanitize_component(&sel.channel_name, 60));
    std::fs::create_dir_all(&dir).map_err(io_err)?;

    // 截止時間：增量用游標；沒有游標則看 since_months；都沒有 = 全部歷史。
    let prior_cursor: Option<DateTime<Utc>> = state.last_synced.as_deref().and_then(|s| {
        DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc)).map_err(|e| log::warn!("Teams 游標無法解析「{s}」：{e}，改做完整同步")).ok()
    });
    let cutoff: Option<DateTime<Utc>> = match (opts.full, prior_cursor, opts.since_months) {
        (false, Some(c), _) => Some(c),
        (_, _, Some(m)) => Some(now - Duration::days(30 * m as i64)),
        _ => None,
    };

    // Graph 的「列出頻道訊息」依回覆鏈最後修改時間由新到舊排序，且不支援 $filter／$orderby，
    // 所以只能自己翻頁、遇到連續一批舊串就停。
    let mut pager = graph.root_pager(&sel.team_id, &sel.channel_id);
    let mut report = ChannelReport::default();
    let mut max_chain: Option<DateTime<Utc>> = None;
    let mut seen_ids: HashSet<String> = HashSet::new();
    let (mut seen, mut done) = (0usize, 0usize);
    let mut consecutive_old = 0usize;

    log::info!("Teams 匯出「{}／{}」開始（附件：{}）", sel.team_name, sel.channel_name, opts.include_attachments);
    while let Some(page) = pager.next_page().await? {
        let mut roots: Vec<GraphMessage> = Vec::new();
        for r in page {
            if !r.is_user_message() || !seen_ids.insert(r.id.clone()) {
                continue;
            }
            let chain = r.chain_last_modified();
            if max_chain.map_or(true, |m| chain > m) {
                max_chain = Some(chain);
            }
            if cutoff.is_some_and(|c| chain <= c) {
                consecutive_old += 1;
            } else {
                consecutive_old = 0;
                roots.push(r);
            }
        }
        seen += roots.len();
        // 先收成 Vec 再 buffer_unordered：直接 .map(閉包) 會讓 tauri 命令的 Send 推導失敗（FnOnce not general enough）。
        let futs: Vec<_> = roots.iter().map(|root| process_thread(graph, &dir, sel, opts, root)).collect();
        let mut results = futures_util::stream::iter(futs).buffer_unordered(THREAD_CONCURRENCY);
        while let Some(res) = results.next().await {
            let o = res?;
            match o.written {
                Some(true) => report.threads_written += 1,
                Some(false) => report.threads_unchanged += 1,
                None => {}
            }
            report.attachments_saved += o.attachments_saved;
            report.attachments_failed += o.attachments_failed;
            report.files_permission_missing |= o.files_permission_missing;
            done += 1;
            on_progress(ExportProgress { threads_done: done, threads_seen: seen });
        }
        log::info!("Teams 匯出進度：已處理 {done}/{seen} 串（已寫 {}、沒變 {}）", report.threads_written, report.threads_unchanged);
        if consecutive_old >= STOP_AFTER_OLDER {
            log::info!("Teams 匯出：連續 {consecutive_old} 串都比截止時間舊，停止翻頁");
            break;
        }
    }

    // 游標只前進不後退；整個頻道成功後才更新。
    if let Some(m) = max_chain {
        if prior_cursor.map_or(true, |c| m > c) {
            state.last_synced = Some(m.to_rfc3339_opts(SecondsFormat::Millis, true));
        }
    }
    Ok(report)
}
