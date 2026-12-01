//! 單一頻道的增量匯出：抓訊息 → 抓回覆 → （選配）下載附件 → 渲染 → 內容有變才寫檔。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, SecondsFormat, Utc};

use crate::config::TeamsChannelSel;
use crate::teams::graph::{GraphClient, GraphError, GraphMessage, MessageFilter};
use crate::teams::render::{render_thread, AttachmentOutcomes, ThreadCtx};
use crate::teams::sanitize::sanitize_component;
use crate::teams::state::ChannelState;

pub const RESCAN_DAYS: i64 = 14;

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub include_attachments: bool,
    /// true = 忽略游標，整個頻道重抓。
    pub full: bool,
    pub rescan_days: i64,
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

pub async fn export_channel(
    graph: &GraphClient,
    root_dir: &Path,
    sel: &TeamsChannelSel,
    state: &mut ChannelState,
    opts: &ExportOptions,
    now: DateTime<Utc>,
) -> Result<ChannelReport, GraphError> {
    let dir = root_dir
        .join("teams")
        .join(sanitize_component(&sel.team_name, 60))
        .join(sanitize_component(&sel.channel_name, 60));
    std::fs::create_dir_all(&dir).map_err(io_err)?;

    let since = if opts.full { None } else { state.last_synced.clone() };
    let mut roots = match since.as_deref() {
        Some(ts) => graph.list_root_messages(&sel.team_id, &sel.channel_id, MessageFilter::ModifiedSince(ts)).await?,
        None => graph.list_root_messages(&sel.team_id, &sel.channel_id, MessageFilter::All).await?,
    };
    if since.is_some() {
        // 回覆不一定會推進根訊息的 lastModifiedDateTime，所以近期建立的討論串一律重看。
        let start = (now - Duration::days(opts.rescan_days)).to_rfc3339_opts(SecondsFormat::Millis, true);
        for m in graph
            .list_root_messages(&sel.team_id, &sel.channel_id, MessageFilter::CreatedSince(&start))
            .await?
        {
            if !roots.iter().any(|r| r.id == m.id) {
                roots.push(m);
            }
        }
    }

    let ctx = ThreadCtx { team: &sel.team_name, channel: &sel.channel_name };
    let mut report = ChannelReport::default();
    let mut max_modified = state.last_synced.clone();

    for root in roots.iter().filter(|r| r.is_user_message()) {
        let modified = root.last_modified_date_time.clone().unwrap_or_else(|| root.created_date_time.clone());
        if max_modified.as_deref().map_or(true, |m| modified.as_str() > m) {
            max_modified = Some(modified);
        }

        let replies = graph.list_replies(&sel.team_id, &sel.channel_id, &root.id).await?;

        // 先用不含附件結果的渲染取得標題，決定檔名（含附件資料夾名稱）。
        let Some(probe) = render_thread(&ctx, root, &replies, &HashMap::new()) else { continue };
        let md_path = md_path_for(&dir, root, &probe.title);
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
                        report.attachments_saved += 1;
                        continue;
                    }
                    match graph.download_shared_file(url).await {
                        Ok(bytes) => {
                            // 單一附件寫檔失敗（路徑太長、磁碟滿…）不可中止整個頻道，否則游標不前進、下次同樣卡住。
                            let saved = std::fs::create_dir_all(&att_dir).and_then(|_| std::fs::write(&target, bytes));
                            if saved.is_ok() {
                                outcomes.insert(a.id.clone(), Some(rel));
                                report.attachments_saved += 1;
                            } else {
                                outcomes.insert(a.id.clone(), None);
                                report.attachments_failed += 1;
                            }
                        }
                        Err(e) => {
                            if matches!(e, GraphError::Forbidden(_)) {
                                report.files_permission_missing = true;
                            }
                            outcomes.insert(a.id.clone(), None);
                            report.attachments_failed += 1;
                        }
                    }
                }
            }
        }

        let Some(rendered) = render_thread(&ctx, root, &replies, &outcomes) else { continue };
        if write_if_changed(&md_path, &rendered.markdown).map_err(io_err)? {
            report.threads_written += 1;
        } else {
            report.threads_unchanged += 1;
        }
    }

    state.last_synced = max_modified;
    Ok(report)
}
