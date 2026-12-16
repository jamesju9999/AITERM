//! 白名單的匯出與匯入（CSV／JSON）。匯入分「預覽」與「套用」兩步：預覽不寫入，套用用單一交易。
//! 只處理專案的白名單（位址、等級、備註、略過驗證）；不含任何憑證或訊息內容。
use crate::rules::{self, Level};
use crate::store;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::HashMap;

/// 匯入檔大小與列數上限。
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ROWS: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Csv,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// 新增沒有的、更新已有的，不刪任何項目。
    Merge,
    /// 另把檔案裡沒有的位址刪掉。
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub address: String,
    pub level: Level,
    pub label: String,
    pub skip_auth: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowError {
    /// CSV 為檔案行號（標題列是 1）；JSON 為陣列索引加 1。
    pub line: usize,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Preview {
    pub added: Vec<Row>,
    pub updated: Vec<Row>,
    pub unchanged: usize,
    /// 只有「取代」模式才會有：檔案裡沒有、會被刪掉的位址。
    pub removed: Vec<String>,
    /// 會放寬權限的位址：外部改內部、略過驗證由關變開，或新增就是內部／略過驗證。
    pub loosened: Vec<String>,
    pub errors: Vec<RowError>,
}

const FORMULA: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

fn level_str(l: Level) -> &'static str {
    match l {
        Level::Internal => "internal",
        Level::External => "external",
    }
}

/// 匯出：CSV 含 UTF-8 BOM（試算表直接開不亂碼）；欄位以公式字元開頭時加單引號，避免被當成公式執行。
pub async fn export(pool: &SqlitePool, project_id: &str, format: Format) -> Result<Vec<u8>, String> {
    let e = |x: sqlx::Error| x.to_string();
    let labels = store::sender_labels(pool, project_id).await.map_err(e)?;
    let rows: Vec<Row> = store::list_senders(pool, project_id)
        .await
        .map_err(e)?
        .into_iter()
        .map(|s| Row { label: labels.get(&rules::normalize(&s.address)).cloned().unwrap_or_default(), address: s.address, level: s.level, skip_auth: s.skip_auth })
        .collect();
    Ok(match format {
        Format::Json => {
            let senders: Vec<_> = rows
                .iter()
                .map(|r| serde_json::json!({"address": r.address, "level": level_str(r.level), "label": r.label, "skip_auth": r.skip_auth}))
                .collect();
            serde_json::to_vec_pretty(&serde_json::json!({"version": 1, "senders": senders})).map_err(|x| x.to_string())?
        }
        Format::Csv => {
            let mut out = String::from("\u{feff}address,level,label,skip_auth\r\n");
            for r in &rows {
                out.push_str(&format!("{},{},{},{}\r\n", csv_field(&r.address), level_str(r.level), csv_field(&r.label), r.skip_auth));
            }
            out.into_bytes()
        }
    })
}

fn csv_field(v: &str) -> String {
    let v = if v.starts_with(FORMULA) { format!("'{v}") } else { v.to_string() };
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

fn unguard(v: &str) -> &str {
    match v.strip_prefix('\'') {
        Some(rest) if rest.starts_with(FORMULA) => rest,
        _ => v,
    }
}

/// RFC 4180：欄位可用雙引號包住，引號內可有逗號、換行與 `""`。回傳 `(起始行號, 欄位們)`。
fn csv_records(text: &str) -> Vec<(usize, Vec<String>)> {
    let mut out = Vec::new();
    let (mut field, mut rec) = (String::new(), Vec::<String>::new());
    let (mut quoted, mut line, mut start) = (false, 1usize, 1usize);
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => rec.push(std::mem::take(&mut field)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                rec.push(std::mem::take(&mut field));
                out.push((start, std::mem::take(&mut rec)));
                line += 1;
                start = line;
                any = false;
            }
            '\n' => {
                field.push('\n');
                line += 1;
            }
            _ => field.push(c),
        }
    }
    if any || !field.is_empty() || !rec.is_empty() {
        rec.push(field);
        out.push((start, rec));
    }
    out.into_iter().filter(|(_, r)| !(r.len() == 1 && r[0].trim().is_empty())).collect()
}

fn parse_level(v: &str) -> Option<Level> {
    match v.trim().to_lowercase().as_str() {
        "internal" => Some(Level::Internal),
        "external" => Some(Level::External),
        _ => None,
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_lowercase().as_str() {
        "" | "false" | "0" => Some(false),
        "true" | "1" => Some(true),
        _ => None,
    }
}

fn build_row(address: &str, level: &str, label: &str, skip_auth: &str) -> Result<Row, String> {
    let address = rules::normalize(unguard(address.trim()));
    if address.is_empty() {
        return Err("位址是空的".into());
    }
    if !rules::valid_address(&address) {
        return Err(format!("位址格式不認得：{address}"));
    }
    let level = parse_level(level).ok_or_else(|| format!("等級只能是 internal 或 external（收到「{}」）", level.trim()))?;
    let skip_auth = parse_bool(skip_auth).ok_or_else(|| format!("skip_auth 只能是 true／false（收到「{}」）", skip_auth.trim()))?;
    Ok(Row { address, level, label: store::clean_label(unguard(label)), skip_auth })
}

/// 解析匯入檔：回傳可用的列（檔內重複位址取最後一筆）與錯誤列。檔案太大、列數太多整份拒絕。
pub fn parse(bytes: &[u8]) -> Result<(Vec<Row>, Vec<RowError>), String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("檔案太大（上限 {} MB）", MAX_BYTES / 1024 / 1024));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "檔案不是 UTF-8 編碼".to_string())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows: Vec<(String, Row)> = Vec::new();
    let mut errors = Vec::new();
    let push = |r: Row, rows: &mut Vec<(String, Row)>| {
        let k = r.address.clone();
        rows.retain(|(a, _)| *a != k);
        rows.push((k, r));
    };
    if text.trim_start().starts_with('{') || text.trim_start().starts_with('[') {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|x| format!("JSON 格式錯誤：{x}"))?;
        let arr = match &v {
            serde_json::Value::Array(a) => a.clone(),
            _ => v.get("senders").and_then(|s| s.as_array()).cloned().ok_or("JSON 裡找不到 senders 陣列")?,
        };
        if arr.len() > MAX_ROWS {
            return Err(format!("列數太多（上限 {MAX_ROWS} 列）"));
        }
        for (i, it) in arr.iter().enumerate() {
            let s = |k: &str| it.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let skip = match it.get("skip_auth") {
                Some(serde_json::Value::Bool(b)) => b.to_string(),
                Some(serde_json::Value::String(x)) => x.clone(),
                _ => String::new(),
            };
            match build_row(&s("address"), &s("level"), &s("label"), &skip) {
                Ok(r) => push(r, &mut rows),
                Err(reason) => errors.push(RowError { line: i + 1, reason }),
            }
        }
    } else {
        let recs = csv_records(text);
        let Some((_, header)) = recs.first() else { return Ok((Vec::new(), Vec::new())) };
        let col: HashMap<String, usize> = header.iter().enumerate().map(|(i, h)| (h.trim().to_lowercase(), i)).collect();
        if !col.contains_key("address") || !col.contains_key("level") {
            return Err("CSV 第一列必須是標題：address,level,label,skip_auth".into());
        }
        if recs.len() - 1 > MAX_ROWS {
            return Err(format!("列數太多（上限 {MAX_ROWS} 列）"));
        }
        for (line, rec) in recs.iter().skip(1) {
            let get = |k: &str| col.get(k).and_then(|i| rec.get(*i)).map(|s| s.as_str()).unwrap_or("");
            match build_row(get("address"), get("level"), get("label"), get("skip_auth")) {
                Ok(r) => push(r, &mut rows),
                Err(reason) => errors.push(RowError { line: *line, reason }),
            }
        }
    }
    Ok((rows.into_iter().map(|(_, r)| r).collect(), errors))
}

struct Plan {
    preview: Preview,
    rows: Vec<Row>,
}

async fn plan(pool: &SqlitePool, project_id: &str, bytes: &[u8], mode: Mode) -> Result<Plan, String> {
    let e = |x: sqlx::Error| x.to_string();
    let (rows, errors) = parse(bytes)?;
    let labels = store::sender_labels(pool, project_id).await.map_err(e)?;
    let existing: HashMap<String, (Level, bool, String)> = store::list_senders(pool, project_id)
        .await
        .map_err(e)?
        .into_iter()
        .map(|s| {
            let k = rules::normalize(&s.address);
            let label = labels.get(&k).cloned().unwrap_or_default();
            (k, (s.level, s.skip_auth, label))
        })
        .collect();
    let mut p = Preview { errors, ..Preview::default() };
    for r in &rows {
        match existing.get(&r.address) {
            None => {
                if r.level == Level::Internal || r.skip_auth {
                    p.loosened.push(r.address.clone());
                }
                p.added.push(r.clone());
            }
            Some((lv, skip, label)) => {
                if (*lv, *skip, label.as_str()) == (r.level, r.skip_auth, r.label.as_str()) {
                    p.unchanged += 1;
                } else {
                    if (r.level == Level::Internal && *lv == Level::External) || (r.skip_auth && !skip) {
                        p.loosened.push(r.address.clone());
                    }
                    p.updated.push(r.clone());
                }
            }
        }
    }
    if mode == Mode::Replace {
        let keep: std::collections::HashSet<&str> = rows.iter().map(|r| r.address.as_str()).collect();
        let mut gone: Vec<String> = existing.keys().filter(|k| !keep.contains(k.as_str())).cloned().collect();
        gone.sort();
        p.removed = gone;
    }
    Ok(Plan { preview: p, rows })
}

/// 預覽：只算會發生什麼，不寫入。
pub async fn preview(pool: &SqlitePool, project_id: &str, bytes: &[u8], mode: Mode) -> Result<Preview, String> {
    Ok(plan(pool, project_id, bytes, mode).await?.preview)
}

/// 套用：重新解析並重算（不信任預覽的結果），放寬權限未確認就拒絕；單一交易，失敗全部回復。
pub async fn apply(pool: &SqlitePool, project_id: &str, bytes: &[u8], mode: Mode, allow_loosen: bool) -> Result<Preview, String> {
    let Plan { preview, rows } = plan(pool, project_id, bytes, mode).await?;
    if !preview.loosened.is_empty() && !allow_loosen {
        return Err(format!("這份檔案會放寬 {} 個位址的權限，需要確認後才能匯入", preview.loosened.len()));
    }
    let e = |x: sqlx::Error| x.to_string();
    let mut tx = pool.begin().await.map_err(e)?;
    for r in &rows {
        let level = level_str(r.level);
        sqlx::query(
            "INSERT INTO intake_project_senders (project_id, address, level, skip_auth) VALUES (?,?,?,?)
             ON CONFLICT(project_id, address) DO UPDATE SET level = excluded.level, skip_auth = excluded.skip_auth",
        )
        .bind(project_id).bind(&r.address).bind(level).bind(r.skip_auth)
        .execute(&mut *tx).await.map_err(e)?;
        if r.label.is_empty() {
            sqlx::query("DELETE FROM intake_sender_labels WHERE project_id = ? AND address = ?").bind(project_id).bind(&r.address).execute(&mut *tx).await.map_err(e)?;
        } else {
            sqlx::query("INSERT INTO intake_sender_labels (project_id, address, label) VALUES (?,?,?) ON CONFLICT(project_id, address) DO UPDATE SET label = excluded.label")
                .bind(project_id).bind(&r.address).bind(&r.label).execute(&mut *tx).await.map_err(e)?;
        }
    }
    for a in &preview.removed {
        sqlx::query("DELETE FROM intake_sender_labels WHERE project_id = ? AND address = ?").bind(project_id).bind(a).execute(&mut *tx).await.map_err(e)?;
        sqlx::query("DELETE FROM intake_project_senders WHERE project_id = ? AND address = ?").bind(project_id).bind(a).execute(&mut *tx).await.map_err(e)?;
    }
    tx.commit().await.map_err(e)?;
    Ok(preview)
}

/// 套用匯入並對「新增」的位址補開暫存訊息（宿主用）。回傳 `(預覽結果, 補開成項目的則數)`。
pub async fn apply_and_release(pool: &SqlitePool, project_id: &str, bytes: &[u8], mode: Mode, allow_loosen: bool, attach_root: &std::path::Path) -> Result<(Preview, usize), String> {
    let preview = apply(pool, project_id, bytes, mode, allow_loosen).await?;
    let mut released = 0;
    for r in preview.added.iter().chain(preview.updated.iter()) {
        released += crate::held::release_logged(pool, project_id, &r.address, attach_root).await;
    }
    Ok((preview, released))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sender;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        p
    }
    async fn add(p: &SqlitePool, addr: &str, level: Level, skip: bool, label: &str) {
        store::upsert_sender(p, "p1", &Sender { address: addr.into(), level, skip_auth: skip }).await.unwrap();
        if !label.is_empty() {
            store::set_sender_label(p, "p1", addr, label).await.unwrap();
        }
    }
    async fn snapshot(p: &SqlitePool) -> Vec<Row> {
        let labels = store::sender_labels(p, "p1").await.unwrap();
        store::list_senders(p, "p1").await.unwrap().into_iter().map(|s| Row { label: labels.get(&s.address).cloned().unwrap_or_default(), address: s.address, level: s.level, skip_auth: s.skip_auth }).collect()
    }
    const TEAMS: &str = "teams:0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";

    #[tokio::test]
    async fn an_export_imports_back_to_the_same_list_in_both_formats() {
        for fmt in [Format::Csv, Format::Json] {
            let src = pool().await;
            add(&src, "alice@corp.com", Level::Internal, false, "王小明, 客服").await;
            add(&src, "bob@ext.com", Level::External, true, "含\"引號\"與\n換行").await;
            add(&src, TEAMS, Level::External, false, "").await;
            let bytes = export(&src, "p1", fmt).await.unwrap();
            let dst = pool().await;
            let r = apply(&dst, "p1", &bytes, Mode::Merge, true).await.unwrap();
            assert_eq!((r.added.len(), r.errors.len()), (3, 0), "{fmt:?}");
            assert_eq!(snapshot(&dst).await, snapshot(&src).await, "{fmt:?}");
        }
    }

    #[tokio::test]
    async fn csv_export_has_a_bom_and_guards_formula_characters_and_import_undoes_it() {
        let p = pool().await;
        add(&p, "alice@corp.com", Level::Internal, false, "=SUM(A1)").await;
        let bytes = export(&p, "p1", Format::Csv).await.unwrap();
        assert!(bytes.starts_with("\u{feff}".as_bytes()));
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("'=SUM(A1)"), "{text}");
        let q = pool().await;
        apply(&q, "p1", &bytes, Mode::Merge, true).await.unwrap();
        assert_eq!(snapshot(&q).await[0].label, "=SUM(A1)");
    }

    #[tokio::test]
    async fn crlf_and_quoted_fields_with_commas_parse() {
        let csv = "address,level,label,skip_auth\r\nalice@corp.com,internal,\"a,b\",false\r\nbob@ext.com,EXTERNAL,,1\r\n";
        let (rows, errors) = parse(csv.as_bytes()).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!((rows[0].label.as_str(), rows[1].level, rows[1].skip_auth), ("a,b", Level::External, true));
    }

    #[tokio::test]
    async fn the_preview_counts_added_updated_unchanged_and_never_writes() {
        let p = pool().await;
        add(&p, "same@corp.com", Level::External, false, "甲").await;
        add(&p, "chg@corp.com", Level::External, false, "").await;
        let before = snapshot(&p).await;
        let csv = "address,level,label,skip_auth\nsame@corp.com,external,甲,false\nchg@corp.com,external,新備註,false\nnew@corp.com,external,,false\n";
        let v = preview(&p, "p1", csv.as_bytes(), Mode::Merge).await.unwrap();
        assert_eq!((v.added.len(), v.updated.len(), v.unchanged, v.removed.len(), v.loosened.len()), (1, 1, 1, 0, 0));
        assert_eq!(snapshot(&p).await, before, "預覽不寫入");
    }

    #[tokio::test]
    async fn merge_keeps_everything_else_and_replace_lists_then_deletes_the_rest() {
        let p = pool().await;
        add(&p, "keep@corp.com", Level::External, false, "").await;
        add(&p, "gone@corp.com", Level::External, false, "舊備註").await;
        let csv = "address,level,label,skip_auth\nkeep@corp.com,external,,false\n";
        apply(&p, "p1", csv.as_bytes(), Mode::Merge, false).await.unwrap();
        assert_eq!(snapshot(&p).await.len(), 2, "合併不刪");
        let v = preview(&p, "p1", csv.as_bytes(), Mode::Replace).await.unwrap();
        assert_eq!(v.removed, vec!["gone@corp.com".to_string()]);
        apply(&p, "p1", csv.as_bytes(), Mode::Replace, false).await.unwrap();
        let now = snapshot(&p).await;
        assert_eq!(now.iter().map(|r| r.address.as_str()).collect::<Vec<_>>(), vec!["keep@corp.com"]);
        assert!(store::sender_label(&p, "p1", "gone@corp.com").await.unwrap().is_none(), "備註也一起刪");
    }

    #[tokio::test]
    async fn bad_rows_are_reported_with_their_line_and_skipped_while_the_rest_import() {
        let p = pool().await;
        let csv = "address,level,label,skip_auth\n,external,,false\nnot-an-address,external,,false\nok@corp.com,admin,,false\ngood@corp.com,external,,false\nx@y.com,external,,maybe\n";
        let v = apply(&p, "p1", csv.as_bytes(), Mode::Merge, false).await.unwrap();
        assert_eq!(v.errors.iter().map(|e| e.line).collect::<Vec<_>>(), vec![2, 3, 4, 6]);
        assert_eq!(v.added.len(), 1);
        assert_eq!(snapshot(&p).await.iter().map(|r| r.address.as_str()).collect::<Vec<_>>(), vec!["good@corp.com"]);
    }

    #[tokio::test]
    async fn loosening_is_listed_and_refused_without_confirmation_leaving_the_data_untouched() {
        let p = pool().await;
        add(&p, "up@corp.com", Level::External, false, "").await;
        add(&p, "auth@corp.com", Level::External, false, "").await;
        let csv = "address,level,label,skip_auth\nup@corp.com,internal,,false\nauth@corp.com,external,,true\nnewin@corp.com,internal,,false\nnewext@corp.com,external,,false\n";
        let v = preview(&p, "p1", csv.as_bytes(), Mode::Merge).await.unwrap();
        let mut l = v.loosened.clone();
        l.sort();
        assert_eq!(l, vec!["auth@corp.com", "newin@corp.com", "up@corp.com"], "新增就是外部的不算放寬");
        let before = snapshot(&p).await;
        assert!(apply(&p, "p1", csv.as_bytes(), Mode::Merge, false).await.is_err());
        assert_eq!(snapshot(&p).await, before);
        apply(&p, "p1", csv.as_bytes(), Mode::Merge, true).await.unwrap();
        assert_eq!(snapshot(&p).await.len(), 4);
    }

    #[tokio::test]
    async fn a_failure_midway_rolls_everything_back() {
        let p = pool().await;
        add(&p, "old@corp.com", Level::External, false, "").await;
        let before = snapshot(&p).await;
        sqlx::query("DROP TABLE intake_sender_labels").execute(&p).await.unwrap(); // 第一列的備註寫入會失敗
        let csv = "address,level,label,skip_auth\na@corp.com,external,有備註,false\nb@corp.com,external,,false\n";
        assert!(apply(&p, "p1", csv.as_bytes(), Mode::Merge, true).await.is_err());
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM intake_project_senders WHERE project_id = 'p1'").fetch_one(&p).await.unwrap();
        assert_eq!(n as usize, before.len(), "交易回復，第一列的位址也沒留下");
    }

    #[tokio::test]
    async fn oversize_input_is_refused_and_duplicates_keep_the_last_row() {
        let big = format!("address,level,label,skip_auth\n{}", "a@b.co,external,,false\n".repeat(MAX_ROWS + 1));
        assert!(parse(big.as_bytes()).unwrap_err().contains("列數"));
        assert!(parse(&vec![b'x'; MAX_BYTES + 1]).unwrap_err().contains("太大"));
        let (rows, _) = parse("address,level,label,skip_auth\nx@corp.com,external,先,false\nX@corp.com,internal,後,false\n".as_bytes()).unwrap();
        assert_eq!((rows.len(), rows[0].label.as_str(), rows[0].level), (1, "後", Level::Internal));
        assert!(parse("name,level\nx,external\n".as_bytes()).is_err(), "沒有 address 標題欄");
    }

    #[tokio::test]
    async fn importing_an_address_re_opens_what_was_held_for_it() {
        let p = pool().await;
        let mut c = crate::config::load(&p, "p1").await;
        c.teams_enabled = true;
        crate::config::save(&p, "p1", &c).await.unwrap();
        let conv = crate::teams_source::ConvRef { service_url: "https://s/".into(), conversation_id: "c1".into(), channel_id: None, reply_chain_id: None, activity_id: "a1".into(), tenant: "t".into(), team_group_id: None };
        let h = crate::held::Held { source: "teams".into(), address: TEAMS.into(), channel: String::new(), message_id: "m1".into(), name: "甲".into(), text: "VPN 連不上".into(), chat: String::new(), user_id: String::new(), mentioned: false, conv: Some(conv), received_at: 100 };
        crate::held::hold(&p, &h).await.unwrap();
        let csv = format!("address,level,label,skip_auth\n{TEAMS},external,,false\n");
        let d = tempfile::tempdir().unwrap();
        let (v, released) = apply_and_release(&p, "p1", csv.as_bytes(), Mode::Merge, false, d.path()).await.unwrap();
        assert_eq!((v.added.len(), released), (1, 1));
        assert_eq!(crate::store::list_items(&p, "p1", None).await.unwrap().len(), 1);
    }
}
