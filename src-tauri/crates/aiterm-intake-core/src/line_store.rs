//! LINE 群組的逐則訊息與「還沒加入白名單的來源」。純資料層，不碰網路與 Tauri。
//! 設計：docs/superpowers/specs/2026-11-23-intake-line-groups-design.md
use serde::Serialize;
use sqlx::SqlitePool;

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS line_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            chat TEXT NOT NULL,
            msg_id TEXT NOT NULL,
            user_id TEXT NOT NULL,
            name TEXT NOT NULL,
            text TEXT NOT NULL,
            ts INTEGER NOT NULL,
            outgoing INTEGER NOT NULL DEFAULT 0,
            handled INTEGER NOT NULL DEFAULT 0,
            UNIQUE (chat, msg_id)
        )",
        "CREATE INDEX IF NOT EXISTS idx_line_messages_chat ON line_messages(chat, id)",
        "CREATE INDEX IF NOT EXISTS idx_line_messages_ts ON line_messages(ts)",
        "CREATE TABLE IF NOT EXISTS line_names (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS line_unknown (
            id TEXT PRIMARY KEY NOT NULL,
            kind TEXT NOT NULL,
            name TEXT NOT NULL DEFAULT '',
            count INTEGER NOT NULL DEFAULT 0,
            first_seen INTEGER NOT NULL,
            last_seen INTEGER NOT NULL
        )",
        "CREATE TABLE IF NOT EXISTS line_tokens (line_channel TEXT NOT NULL DEFAULT 'default', chat TEXT NOT NULL, token TEXT NOT NULL, received_at INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (line_channel, chat, token))",
        "CREATE TABLE IF NOT EXISTS line_outbox (item_id TEXT PRIMARY KEY NOT NULL, chat TEXT NOT NULL, text TEXT NOT NULL, created_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'waiting', channel TEXT NOT NULL DEFAULT '', push_after INTEGER NOT NULL, ack_sent INTEGER NOT NULL DEFAULT 0, cost_estimate INTEGER NOT NULL DEFAULT 0, tries INTEGER NOT NULL DEFAULT 0, note TEXT NOT NULL DEFAULT '', line_channel TEXT NOT NULL DEFAULT 'default')",
        "CREATE TABLE IF NOT EXISTS line_members (line_channel TEXT NOT NULL DEFAULT 'default', chat TEXT NOT NULL, count INTEGER NOT NULL, fetched_at INTEGER NOT NULL, PRIMARY KEY (line_channel, chat))",
        "CREATE TABLE IF NOT EXISTS line_acks (item_id TEXT PRIMARY KEY NOT NULL, sent_at INTEGER NOT NULL, line_channel TEXT NOT NULL DEFAULT 'default')",
        "CREATE TABLE IF NOT EXISTS line_usage (day TEXT NOT NULL, line_channel TEXT NOT NULL DEFAULT 'default', chat TEXT NOT NULL, channel TEXT NOT NULL, messages INTEGER NOT NULL DEFAULT 0, est_cost INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, line_channel, chat, channel))",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    migrate_line_channel(pool).await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_line_tokens_chat ON line_tokens(line_channel, chat, received_at)").execute(pool).await?;
    // 認領時間（outbox 送出前原子認領用）。舊表沒有這欄；已存在時 SQLite 回「duplicate column name」，忽略。
    for q in ["ALTER TABLE line_outbox ADD COLUMN claimed_at INTEGER NOT NULL DEFAULT 0", "ALTER TABLE line_outbox ADD COLUMN images TEXT NOT NULL DEFAULT ''"] {
        if let Err(e) = sqlx::query(q).execute(pool).await {
            if !e.to_string().contains("duplicate column") {
                return Err(e);
            }
        }
    }
    Ok(())
}

async fn has_column(pool: &SqlitePool, table: &str, col: &str) -> Result<bool, sqlx::Error> {
    let cols: Vec<String> = sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')")).fetch_all(pool).await?;
    Ok(cols.iter().any(|c| c == col))
}

/// 舊資料庫（沒有 `line_channel` 欄）遷移：舊資料全數保留並屬於 `default`。可重複執行（已有欄位就跳過）。
/// 主鍵要變的表（tokens／members／usage）用「交易內：建新表→複製→刪舊表→改名」；outbox／acks 的主鍵不變，只加欄位。
async fn migrate_line_channel(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for (table, ddl, copy) in [
        (
            "line_tokens",
            "CREATE TABLE line_tokens_mig (line_channel TEXT NOT NULL DEFAULT 'default', chat TEXT NOT NULL, token TEXT NOT NULL, received_at INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (line_channel, chat, token))",
            "INSERT INTO line_tokens_mig (line_channel, chat, token, received_at, used) SELECT 'default', chat, token, received_at, used FROM line_tokens",
        ),
        (
            "line_members",
            "CREATE TABLE line_members_mig (line_channel TEXT NOT NULL DEFAULT 'default', chat TEXT NOT NULL, count INTEGER NOT NULL, fetched_at INTEGER NOT NULL, PRIMARY KEY (line_channel, chat))",
            "INSERT INTO line_members_mig (line_channel, chat, count, fetched_at) SELECT 'default', chat, count, fetched_at FROM line_members",
        ),
        (
            "line_usage",
            "CREATE TABLE line_usage_mig (day TEXT NOT NULL, line_channel TEXT NOT NULL DEFAULT 'default', chat TEXT NOT NULL, channel TEXT NOT NULL, messages INTEGER NOT NULL DEFAULT 0, est_cost INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, line_channel, chat, channel))",
            "INSERT INTO line_usage_mig (day, line_channel, chat, channel, messages, est_cost) SELECT day, 'default', chat, channel, messages, est_cost FROM line_usage",
        ),
    ] {
        if has_column(pool, table, "line_channel").await? {
            continue;
        }
        let mut tx = pool.begin().await?;
        sqlx::query(&format!("DROP TABLE IF EXISTS {table}_mig")).execute(&mut *tx).await?;
        sqlx::query(ddl).execute(&mut *tx).await?;
        sqlx::query(copy).execute(&mut *tx).await?;
        sqlx::query(&format!("DROP TABLE {table}")).execute(&mut *tx).await?;
        sqlx::query(&format!("ALTER TABLE {table}_mig RENAME TO {table}")).execute(&mut *tx).await?;
        tx.commit().await?;
    }
    for table in ["line_outbox", "line_acks"] {
        if !has_column(pool, table, "line_channel").await? {
            sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN line_channel TEXT NOT NULL DEFAULT 'default'")).execute(pool).await?;
        }
    }
    Ok(())
}

pub struct NewMessage<'a> {
    pub chat: &'a str,
    pub msg_id: &'a str,
    pub user_id: &'a str,
    pub name: &'a str,
    pub text: &'a str,
    pub ts: i64,
    pub outgoing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LineMessage {
    pub id: i64,
    pub chat: String,
    pub msg_id: String,
    pub user_id: String,
    pub name: String,
    pub text: String,
    pub ts: i64,
    pub outgoing: i64,
    pub handled: i64,
}

/// 存一則訊息；同一群組同一則 id 只存一次（LINE 重送時回 `None`）。成功回傳資料列 id。
pub async fn insert_message(pool: &SqlitePool, m: &NewMessage<'_>) -> Result<Option<i64>, sqlx::Error> {
    let r = sqlx::query("INSERT OR IGNORE INTO line_messages (chat, msg_id, user_id, name, text, ts, outgoing) VALUES (?,?,?,?,?,?,?)")
        .bind(m.chat)
        .bind(m.msg_id)
        .bind(m.user_id)
        .bind(m.name)
        .bind(m.text)
        .bind(m.ts)
        .bind(m.outgoing as i64)
        .execute(pool)
        .await?;
    Ok((r.rows_affected() > 0).then(|| r.last_insert_rowid()))
}

pub async fn get_by_msg_id(pool: &SqlitePool, chat: &str, msg_id: &str) -> Result<Option<LineMessage>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_messages WHERE chat = ? AND msg_id = ?").bind(chat).bind(msg_id).fetch_optional(pool).await
}

/// 某則（資料列 id）之前、`since_ts` 之後的最近 `limit` 則，舊的在前。
pub async fn context_before(pool: &SqlitePool, chat: &str, before_id: i64, since_ts: i64, limit: i64) -> Result<Vec<LineMessage>, sqlx::Error> {
    let mut v: Vec<LineMessage> = sqlx::query_as("SELECT * FROM line_messages WHERE chat = ? AND id < ? AND ts >= ? ORDER BY id DESC LIMIT ?")
        .bind(chat)
        .bind(before_id)
        .bind(since_ts)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    v.reverse();
    Ok(v)
}

/// 還沒處理過的、不是我方（AITerm 送出）的訊息，舊的在前。
pub async fn unhandled(pool: &SqlitePool, chat: &str) -> Result<Vec<LineMessage>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_messages WHERE chat = ? AND handled = 0 AND outgoing = 0 ORDER BY id").bind(chat).fetch_all(pool).await
}

pub async fn chats_with_unhandled(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT chat FROM line_messages WHERE handled = 0 AND outgoing = 0").fetch_all(pool).await
}

/// 某則（資料列 id）之後的所有訊息，舊的在前。
pub async fn after(pool: &SqlitePool, chat: &str, after_id: i64) -> Result<Vec<LineMessage>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_messages WHERE chat = ? AND id > ? ORDER BY id").bind(chat).bind(after_id).fetch_all(pool).await
}

/// 把這個群組資料列 id ≤ `upto_id` 的訊息都標成已處理。
pub async fn mark_handled(pool: &SqlitePool, chat: &str, upto_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE line_messages SET handled = 1 WHERE chat = ? AND id <= ?").bind(chat).bind(upto_id).execute(pool).await?;
    Ok(())
}

/// 刪掉 `older_than_ts` 之前的訊息，回傳刪了幾則。
pub async fn purge(pool: &SqlitePool, older_than_ts: i64) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM line_messages WHERE ts < ?").bind(older_than_ts).execute(pool).await?.rows_affected())
}

/// 依保存天數清掉過期的訊息；0 天＝不保存，全部清掉。
pub async fn purge_expired(pool: &SqlitePool, retention_days: u32, now: i64) -> Result<u64, sqlx::Error> {
    let cutoff = if retention_days == 0 { i64::MAX } else { now - i64::from(retention_days) * 86_400 };
    purge(pool, cutoff).await
}

pub async fn message_count(pool: &SqlitePool, chat: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM line_messages WHERE chat = ?").bind(chat).fetch_one(pool).await
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct Unknown {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub count: i64,
    pub first_seen: i64,
    pub last_seen: i64,
}

/// 記下一個還沒加入白名單的來源（只記編號、名稱、次數，不存訊息內容）。`name` 空白時保留舊的。
pub async fn note_unknown(pool: &SqlitePool, id: &str, kind: &str, name: &str, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO line_unknown (id, kind, name, count, first_seen, last_seen) VALUES (?,?,?,1,?,?)
         ON CONFLICT(id) DO UPDATE SET count = count + 1, last_seen = excluded.last_seen,
                                       name = CASE WHEN excluded.name <> '' THEN excluded.name ELSE name END",
    )
    .bind(id)
    .bind(kind)
    .bind(name)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// 使用者或群組的顯示名稱快取（編號一律小寫）。
pub async fn set_name(pool: &SqlitePool, id: &str, name: &str) -> Result<(), sqlx::Error> {
    let name = name.chars().filter(|c| !c.is_control()).collect::<String>();
    let name = name.trim();
    if name.is_empty() {
        return Ok(());
    }
    let name: String = name.chars().take(80).collect();
    sqlx::query("INSERT INTO line_names (id, name) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET name = excluded.name").bind(id.to_lowercase()).bind(name).execute(pool).await?;
    Ok(())
}

pub async fn get_name(pool: &SqlitePool, id: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT name FROM line_names WHERE id = ?").bind(id.to_lowercase()).fetch_optional(pool).await
}

pub async fn list_unknown(pool: &SqlitePool) -> Result<Vec<Unknown>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_unknown ORDER BY last_seen DESC, id").fetch_all(pool).await
}

pub async fn unknown_name(pool: &SqlitePool, id: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT name FROM line_unknown WHERE id = ?").bind(id).fetch_optional(pool).await
}

pub async fn forget_unknown(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    // 忽略這個人／群組，也把被暫存的訊息一起清掉（表不存在的單元測試環境忽略錯誤）。
    let _ = crate::held::clear(pool, Some(&format!("line:{}", id.to_lowercase()))).await;
    Ok(sqlx::query("DELETE FROM line_unknown WHERE id = ?").bind(id).execute(pool).await?.rows_affected() > 0)
}

// ───────── 省費：replyToken 池、待送 outbox、群組人數快取、用量 ─────────

// 以下函式的 `line_channel` 是 LINE 頻道（官方帳號）id，預設頻道傳 `line_channels::DEFAULT_CHANNEL`。
// 它跟 outbox／usage 裡表示「送達方式」（reply／push…）的 `channel` 欄位是兩回事。

pub async fn put_token(pool: &SqlitePool, line_channel: &str, chat: &str, token: &str, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR IGNORE INTO line_tokens (line_channel, chat, token, received_at) VALUES (?,?,?,?)").bind(line_channel).bind(chat).bind(token).bind(now).execute(pool).await?;
    Ok(())
}

/// 取該頻道、該聊天室「最新、未用、年齡 ≤ ttl」的 token，並在同一個交易內標記已用。沒有就 None。
/// 不同頻道即使有相同的 chat（同一 provider 下的 userId 相同）也不會互取：拿 A 頻道的 token 對 B 送會被 LINE 退回。
pub async fn take_fresh_token(pool: &SqlitePool, line_channel: &str, chat: &str, now: i64, ttl: i64) -> Result<Option<String>, sqlx::Error> {
    // 單一語句：選取與標記在同一個寫入內完成，多連線下不會有兩個呼叫者拿到同一個 token。
    sqlx::query_scalar("UPDATE line_tokens SET used = 1 WHERE rowid = (SELECT rowid FROM line_tokens WHERE line_channel = ? AND chat = ? AND used = 0 AND received_at >= ? ORDER BY received_at DESC, rowid DESC LIMIT 1) RETURNING token")
        .bind(line_channel)
        .bind(chat)
        .bind(now - ttl)
        .fetch_optional(pool)
        .await
}

pub async fn mark_token_used(pool: &SqlitePool, line_channel: &str, chat: &str, token: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE line_tokens SET used = 1 WHERE line_channel = ? AND chat = ? AND token = ?").bind(line_channel).bind(chat).bind(token).execute(pool).await?;
    Ok(())
}

/// 刪 received_at < now - keep_secs 的 token（所有頻道；只看年齡）。
pub async fn purge_tokens(pool: &SqlitePool, now: i64, keep_secs: i64) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM line_tokens WHERE received_at < ?").bind(now - keep_secs).execute(pool).await?.rows_affected())
}

#[derive(sqlx::FromRow, serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct OutboxRow {
    pub item_id: String,
    pub chat: String,
    pub text: String,
    pub created_at: i64,
    pub state: String,
    pub channel: String,
    pub push_after: i64,
    pub ack_sent: i64,
    pub cost_estimate: i64,
    pub tries: i64,
    pub note: String,
    /// 這筆屬於哪個 LINE 頻道（官方帳號）。
    pub line_channel: String,
    /// 要一起送的圖片：`line_public_files.token` 的 JSON 陣列；空字串＝沒有圖片。拿到代碼就能看圖，不送到畫面。
    #[serde(skip)]
    pub images: String,
}

impl OutboxRow {
    pub fn image_tokens(&self) -> Vec<String> {
        serde_json::from_str(&self.images).unwrap_or_default()
    }
}

pub async fn outbox_put(pool: &SqlitePool, row: &OutboxRow) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR REPLACE INTO line_outbox (item_id, chat, text, created_at, state, channel, push_after, ack_sent, cost_estimate, tries, note, line_channel, images) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)")
        .bind(&row.item_id)
        .bind(&row.chat)
        .bind(&row.text)
        .bind(row.created_at)
        .bind(&row.state)
        .bind(&row.channel)
        .bind(row.push_after)
        .bind(row.ack_sent)
        .bind(row.cost_estimate)
        .bind(row.tries)
        .bind(&row.note)
        .bind(&row.line_channel)
        .bind(&row.images)
        .execute(pool)
        .await?;
    Ok(())
}

/// 還沒開始送的項目換成人員最新的內容（文字與圖片）；狀態與等待時間不變。
pub async fn outbox_set_content(pool: &SqlitePool, item_id: &str, text: &str, images: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("UPDATE line_outbox SET text = ?, images = ? WHERE item_id = ? AND state IN ('waiting','needs_staff')").bind(text).bind(images).bind(item_id).execute(pool).await?.rows_affected() == 1)
}

/// 有沒有還能用的免費 token（不取走）。
pub async fn has_fresh_token(pool: &SqlitePool, line_channel: &str, chat: &str, now: i64, ttl: i64) -> Result<bool, sqlx::Error> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM line_tokens WHERE line_channel = ? AND chat = ? AND used = 0 AND received_at >= ?").bind(line_channel).bind(chat).bind(now - ttl).fetch_one(pool).await?;
    Ok(n > 0)
}

pub async fn outbox_get(pool: &SqlitePool, item_id: &str) -> Result<Option<OutboxRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_outbox WHERE item_id = ?").bind(item_id).fetch_optional(pool).await
}

pub async fn outbox_waiting(pool: &SqlitePool, line_channel: &str) -> Result<Vec<OutboxRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_outbox WHERE state = 'waiting' AND line_channel = ? ORDER BY created_at, item_id").bind(line_channel).fetch_all(pool).await
}

pub async fn outbox_waiting_for_chat(pool: &SqlitePool, line_channel: &str, chat: &str) -> Result<Vec<OutboxRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_outbox WHERE state = 'waiting' AND line_channel = ? AND chat = ? ORDER BY created_at, item_id").bind(line_channel).bind(chat).fetch_all(pool).await
}

/// state 為 waiting 或 needs_staff 的，給畫面（所有頻道；每筆帶 `line_channel`）。
pub async fn outbox_all_open(pool: &SqlitePool) -> Result<Vec<OutboxRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_outbox WHERE state IN ('waiting','needs_staff') ORDER BY created_at, item_id").fetch_all(pool).await
}

/// 同 `outbox_all_open`，只回某個頻道的。
pub async fn outbox_all_open_for(pool: &SqlitePool, line_channel: &str) -> Result<Vec<OutboxRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM line_outbox WHERE state IN ('waiting','needs_staff') AND line_channel = ? ORDER BY created_at, item_id").bind(line_channel).fetch_all(pool).await
}

/// 原子認領：把 state='waiting'（`allow_needs_staff` 時也含 'needs_staff'）改成 'sending'，並記下認領時間（claimed_at）。
/// 只有真的改到一列才回 true；回 false 代表別人已經在送（或項目不存在／狀態不符），呼叫端必須跳過。
pub async fn outbox_claim(pool: &SqlitePool, item_id: &str, now: i64, allow_needs_staff: bool) -> Result<bool, sqlx::Error> {
    let sql = if allow_needs_staff {
        "UPDATE line_outbox SET state = 'sending', claimed_at = ? WHERE item_id = ? AND state IN ('waiting','needs_staff')"
    } else {
        "UPDATE line_outbox SET state = 'sending', claimed_at = ? WHERE item_id = ? AND state = 'waiting'"
    };
    Ok(sqlx::query(sql).bind(now).bind(item_id).execute(pool).await?.rows_affected() == 1)
}

/// 同 [`outbox_claim`]，並回傳認領當下的內容（認領前讀到的可能已經被人員改過）。回傳列的 `state` 是 `sending`。
pub async fn outbox_claim_row(pool: &SqlitePool, item_id: &str, now: i64, allow_needs_staff: bool) -> Result<Option<OutboxRow>, sqlx::Error> {
    if !outbox_claim(pool, item_id, now, allow_needs_staff).await? {
        return Ok(None);
    }
    outbox_get(pool, item_id).await
}

/// 排入（或換成最新內容）。題目已經不是草稿（送出了、刪掉了），或同一題正在送，就不寫入並回 `false`。
pub async fn outbox_enqueue(pool: &SqlitePool, row: &OutboxRow) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "INSERT INTO line_outbox (item_id, chat, text, created_at, state, channel, push_after, line_channel, images)
         SELECT ?, ?, ?, ?, 'waiting', '', ?, ?, ? WHERE EXISTS (SELECT 1 FROM intake_items WHERE id = ? AND status = 'draft')
         ON CONFLICT(item_id) DO UPDATE SET chat = excluded.chat, text = excluded.text, created_at = excluded.created_at, state = 'waiting', channel = '', push_after = excluded.push_after,
           ack_sent = 0, cost_estimate = 0, tries = 0, note = '', line_channel = excluded.line_channel, images = excluded.images, claimed_at = 0
         WHERE line_outbox.state != 'sending'",
    )
    .bind(&row.item_id).bind(&row.chat).bind(&row.text).bind(row.created_at).bind(row.push_after).bind(&row.line_channel).bind(&row.images).bind(&row.item_id)
    .execute(pool).await?;
    Ok(r.rows_affected() == 1)
}

/// 這次先不 push，晚點再試（例如圖片的公開網址暫時連不上）；不算送出失敗。
pub async fn outbox_delay(pool: &SqlitePool, item_id: &str, push_after: i64, note: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE line_outbox SET push_after = ?, note = ? WHERE item_id = ?").bind(push_after).bind(note).bind(item_id).execute(pool).await?;
    Ok(())
}

/// 送失敗或不送了：sending → waiting（其他狀態不動）。
pub async fn outbox_release(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE line_outbox SET state = 'waiting', claimed_at = 0 WHERE item_id = ? AND state = 'sending'").bind(item_id).execute(pool).await?;
    Ok(())
}

/// 把認領中（sending）的項目還原成認領前的狀態／通道／成本／備註（force_push 失敗用）。其他狀態不動。
pub async fn outbox_restore(pool: &SqlitePool, before: &OutboxRow) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE line_outbox SET state = ?, channel = ?, cost_estimate = ?, note = ?, claimed_at = 0 WHERE item_id = ? AND state = 'sending'")
        .bind(&before.state)
        .bind(&before.channel)
        .bind(before.cost_estimate)
        .bind(&before.note)
        .bind(&before.item_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// 認領超過 `older_than_secs` 的 sending 放回 waiting（程式當掉或失聯時避免卡死）。回傳放回的列數。
pub async fn outbox_reclaim_stale(pool: &SqlitePool, now: i64, older_than_secs: i64) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("UPDATE line_outbox SET state = 'waiting', claimed_at = 0 WHERE state = 'sending' AND claimed_at < ?").bind(now - older_than_secs).execute(pool).await?.rows_affected())
}

pub async fn outbox_set_state(pool: &SqlitePool, item_id: &str, state: &str, channel: &str, cost: i64, note: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE line_outbox SET state = ?, channel = ?, cost_estimate = ?, note = ? WHERE item_id = ?").bind(state).bind(channel).bind(cost).bind(note).bind(item_id).execute(pool).await?;
    Ok(())
}

pub async fn outbox_bump_tries(pool: &SqlitePool, item_id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("UPDATE line_outbox SET tries = tries + 1 WHERE item_id = ? RETURNING tries").bind(item_id).fetch_one(pool).await
}

pub async fn outbox_delete(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM line_outbox WHERE item_id = ?").bind(item_id).execute(pool).await?;
    Ok(())
}

/// 快取的群組人數；`now - fetched_at > ttl` 視為過期。
pub async fn member_count_cached(pool: &SqlitePool, line_channel: &str, chat: &str, now: i64, ttl: i64) -> Result<Option<u32>, sqlx::Error> {
    let r: Option<i64> = sqlx::query_scalar("SELECT count FROM line_members WHERE line_channel = ? AND chat = ? AND ? - fetched_at <= ?").bind(line_channel).bind(chat).bind(now).bind(ttl).fetch_optional(pool).await?;
    Ok(r.map(|c| c.max(0) as u32))
}

pub async fn member_count_put(pool: &SqlitePool, line_channel: &str, chat: &str, count: u32, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR REPLACE INTO line_members (line_channel, chat, count, fetched_at) VALUES (?,?,?,?)").bind(line_channel).bind(chat).bind(i64::from(count)).bind(now).execute(pool).await?;
    Ok(())
}

pub async fn usage_add(pool: &SqlitePool, line_channel: &str, day: &str, chat: &str, channel: &str, messages: i64, est_cost: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO line_usage (day, line_channel, chat, channel, messages, est_cost) VALUES (?,?,?,?,?,?)
         ON CONFLICT(day, line_channel, chat, channel) DO UPDATE SET messages = messages + excluded.messages, est_cost = est_cost + excluded.est_cost",
    )
    .bind(day)
    .bind(line_channel)
    .bind(chat)
    .bind(channel)
    .bind(messages)
    .bind(est_cost)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow, serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub day: String,
    pub chat: String,
    pub channel: String,
    pub messages: i64,
    pub est_cost: i64,
}

pub async fn usage_since(pool: &SqlitePool, line_channel: &str, day_from: &str) -> Result<Vec<UsageRow>, sqlx::Error> {
    sqlx::query_as("SELECT day, chat, channel, messages, est_cost FROM line_usage WHERE line_channel = ? AND day >= ? ORDER BY day, chat, channel").bind(line_channel).bind(day_from).fetch_all(pool).await
}

/// 記下這題已送過「已收到」。回傳是否為第一次（`true`＝這次才新增，呼叫端該送）。
pub async fn ack_mark(pool: &SqlitePool, line_channel: &str, item_id: &str, now: i64) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("INSERT OR IGNORE INTO line_acks (item_id, sent_at, line_channel) VALUES (?, ?, ?)").bind(item_id).bind(now).bind(line_channel).execute(pool).await?.rows_affected() > 0)
}

pub async fn ack_exists(pool: &SqlitePool, line_channel: &str, item_id: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM line_acks WHERE line_channel = ? AND item_id = ?").bind(line_channel).bind(item_id).fetch_one(pool).await? > 0)
}

/// line_messages 中該聊天室我方送出（outgoing=1）且 ts >= since_ts 的則數。
pub async fn count_outgoing_today(pool: &SqlitePool, chat: &str, since_ts: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM line_messages WHERE chat = ? AND outgoing = 1 AND ts >= ?").bind(chat).bind(since_ts).fetch_one(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> SqlitePool {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        init(&p).await.unwrap();
        p
    }
    fn msg<'a>(chat: &'a str, id: &'a str, ts: i64, text: &'a str) -> NewMessage<'a> {
        NewMessage { chat, msg_id: id, user_id: "u1", name: "小明", text, ts, outgoing: false }
    }

    #[tokio::test]
    async fn ack_mark_is_true_only_the_first_time_per_item() {
        let p = pool().await;
        assert!(!ack_exists(&p, "default", "i1").await.unwrap());
        assert!(ack_mark(&p, "default", "i1", 100).await.unwrap());
        assert!(ack_exists(&p, "default", "i1").await.unwrap());
        assert!(!ack_mark(&p, "default", "i1", 200).await.unwrap(), "第二次不再新增");
        assert!(ack_mark(&p, "default", "i2", 100).await.unwrap(), "別題各自獨立");
        let at: i64 = sqlx::query_scalar("SELECT sent_at FROM line_acks WHERE item_id = 'i1'").fetch_one(&p).await.unwrap();
        assert_eq!(at, 100, "保留第一次的時間");
    }

    #[tokio::test]
    async fn a_message_is_stored_once_per_chat_and_redelivery_is_ignored() {
        let p = pool().await;
        assert!(insert_message(&p, &msg("c1", "m1", 100, "hi")).await.unwrap().is_some());
        assert!(insert_message(&p, &msg("c1", "m1", 100, "hi")).await.unwrap().is_none());
        assert!(insert_message(&p, &msg("c2", "m1", 100, "同一個 id 在別的群組")).await.unwrap().is_some());
        assert_eq!(message_count(&p, "c1").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn context_is_the_latest_messages_before_a_row_in_order_within_the_time_window() {
        let p = pool().await;
        let mut ids = vec![];
        for (i, ts) in [10, 20, 30, 40, 50].into_iter().enumerate() {
            ids.push(insert_message(&p, &msg("c1", &format!("m{i}"), ts, &format!("t{i}"))).await.unwrap().unwrap());
        }
        insert_message(&p, &msg("c2", "x", 45, "別的群組")).await.unwrap();
        // 第 5 則之前，只要 ts>=20 的最近 2 則：m2、m3。
        let c = context_before(&p, "c1", ids[4], 20, 2).await.unwrap();
        assert_eq!(c.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["t2", "t3"]);
        // 時間窗外的不取、本身與之後的不取。
        let c = context_before(&p, "c1", ids[4], 35, 30).await.unwrap();
        assert_eq!(c.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["t3"]);
        assert!(context_before(&p, "c1", ids[0], 0, 30).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn unhandled_excludes_our_own_messages_and_handled_ones_and_marks_up_to_a_row() {
        let p = pool().await;
        let a = insert_message(&p, &msg("c1", "a", 1, "客戶 A")).await.unwrap().unwrap();
        insert_message(&p, &NewMessage { outgoing: true, user_id: "", name: "AI", ..msg("c1", "ai", 2, "我們的回覆") }).await.unwrap();
        let b = insert_message(&p, &msg("c1", "b", 3, "客戶 B")).await.unwrap().unwrap();
        assert_eq!(unhandled(&p, "c1").await.unwrap().iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["客戶 A", "客戶 B"]);
        assert_eq!(chats_with_unhandled(&p).await.unwrap(), vec!["c1".to_string()]);
        mark_handled(&p, "c1", a).await.unwrap();
        assert_eq!(unhandled(&p, "c1").await.unwrap().len(), 1);
        mark_handled(&p, "c1", b).await.unwrap();
        assert!(unhandled(&p, "c1").await.unwrap().is_empty());
        assert!(chats_with_unhandled(&p).await.unwrap().is_empty());
        // 之後的訊息（含我方）可查。
        assert_eq!(after(&p, "c1", a).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn names_are_cached_case_insensitively_cleaned_and_blank_ones_ignored() {
        let p = pool().await;
        set_name(&p, "Uabc", "  小明\n").await.unwrap();
        set_name(&p, "uabc", "").await.unwrap();
        assert_eq!(get_name(&p, "UABC").await.unwrap().as_deref(), Some("小明"));
        assert_eq!(get_name(&p, "nobody").await.unwrap(), None);
    }

    #[tokio::test]
    async fn purge_deletes_only_messages_older_than_the_cutoff() {
        let p = pool().await;
        insert_message(&p, &msg("c1", "old", 100, "舊")).await.unwrap();
        insert_message(&p, &msg("c1", "new", 200, "新")).await.unwrap();
        assert_eq!(purge(&p, 150).await.unwrap(), 1);
        assert!(get_by_msg_id(&p, "c1", "old").await.unwrap().is_none());
        assert!(get_by_msg_id(&p, "c1", "new").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn unknown_sources_are_counted_keep_the_last_known_name_and_can_be_forgotten() {
        let p = pool().await;
        note_unknown(&p, "c1", "group", "", 10).await.unwrap();
        note_unknown(&p, "c1", "group", "範例科技客服群", 20).await.unwrap();
        note_unknown(&p, "c1", "group", "", 30).await.unwrap();
        note_unknown(&p, "u1", "user", "小明", 25).await.unwrap();
        let l = list_unknown(&p).await.unwrap();
        assert_eq!(l.iter().map(|u| u.id.as_str()).collect::<Vec<_>>(), vec!["c1", "u1"], "最近出現的在前");
        assert_eq!((l[0].count, l[0].name.as_str(), l[0].first_seen, l[0].last_seen), (3, "範例科技客服群", 10, 30));
        assert_eq!(unknown_name(&p, "u1").await.unwrap().as_deref(), Some("小明"));
        assert!(forget_unknown(&p, "c1").await.unwrap());
        assert!(!forget_unknown(&p, "c1").await.unwrap());
        assert_eq!(list_unknown(&p).await.unwrap().len(), 1);
    }

    fn ob(item: &str, chat: &str, created: i64) -> OutboxRow {
        OutboxRow {
            item_id: item.into(),
            chat: chat.into(),
            text: "答覆".into(),
            created_at: created,
            state: "waiting".into(),
            channel: String::new(),
            push_after: created + 600,
            ack_sent: 0,
            cost_estimate: 0,
            tries: 0,
            note: String::new(),
            images: String::new(),
            line_channel: "default".into(),
        }
    }

    #[tokio::test]
    async fn take_fresh_token_takes_the_newest_unused_one_and_never_the_same_twice() {
        let p = pool().await;
        put_token(&p, "default", "line:c1", "old", 100).await.unwrap();
        put_token(&p, "default", "line:c1", "new", 120).await.unwrap();
        assert_eq!(take_fresh_token(&p, "default", "line:c1", 130, 55).await.unwrap().as_deref(), Some("new"));
        assert_eq!(take_fresh_token(&p, "default", "line:c1", 130, 55).await.unwrap().as_deref(), Some("old"));
        assert_eq!(take_fresh_token(&p, "default", "line:c1", 130, 55).await.unwrap(), None);
    }

    #[tokio::test]
    async fn take_fresh_token_respects_the_age_boundary_and_the_chat() {
        let p = pool().await;
        put_token(&p, "default", "line:c1", "t", 100).await.unwrap();
        assert_eq!(take_fresh_token(&p, "default", "line:c1", 156, 55).await.unwrap(), None, "56 秒已過期");
        assert_eq!(take_fresh_token(&p, "default", "line:c2", 120, 55).await.unwrap(), None, "別的聊天室不取");
        assert_eq!(take_fresh_token(&p, "default", "line:c1", 154, 55).await.unwrap().as_deref(), Some("t"), "54 秒可用");
    }

    #[tokio::test]
    async fn concurrent_takes_hand_the_same_token_to_only_one_caller() {
        let p = pool().await;
        put_token(&p, "default", "line:c1", "only", 100).await.unwrap();
        let (a, b) = tokio::join!(take_fresh_token(&p, "default", "line:c1", 110, 55), take_fresh_token(&p, "default", "line:c1", 110, 55));
        let got: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
        assert_eq!(got, vec!["only".to_string()]);
    }

    #[tokio::test]
    async fn concurrent_takes_on_a_multi_connection_file_pool_hand_out_exactly_one() {
        let dir = tempfile::tempdir().unwrap();
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(dir.path().join("t.db")).create_if_missing(true);
        let p = SqlitePoolOptions::new().max_connections(4).connect_with(opts).await.unwrap();
        init(&p).await.unwrap();
        for round in 0..20 {
            let chat = format!("line:c{round}");
            put_token(&p, "default", &chat, "only", 100).await.unwrap();
            let (r0, r1, r2, r3, r4, r5, r6, r7) = tokio::join!(
                take_fresh_token(&p, "default", &chat, 110, 55),
                take_fresh_token(&p, "default", &chat, 110, 55),
                take_fresh_token(&p, "default", &chat, 110, 55),
                take_fresh_token(&p, "default", &chat, 110, 55),
                take_fresh_token(&p, "default", &chat, 110, 55),
                take_fresh_token(&p, "default", &chat, 110, 55),
                take_fresh_token(&p, "default", &chat, 110, 55),
                take_fresh_token(&p, "default", &chat, 110, 55),
            );
            let got = [r0, r1, r2, r3, r4, r5, r6, r7].into_iter().map(|r| r.unwrap()).flatten().count();
            assert_eq!(got, 1, "第 {round} 輪：同一個 token 只能交給一個呼叫者");
        }
    }

    #[tokio::test]
    async fn mark_token_used_removes_it_from_the_pool() {
        let p = pool().await;
        put_token(&p, "default", "line:c1", "t", 100).await.unwrap();
        mark_token_used(&p, "default", "line:c1", "t").await.unwrap();
        assert_eq!(take_fresh_token(&p, "default", "line:c1", 101, 55).await.unwrap(), None);
    }

    #[tokio::test]
    async fn purge_tokens_drops_old_ones_and_keeps_new_ones() {
        let p = pool().await;
        put_token(&p, "default", "line:c1", "old", 100).await.unwrap();
        put_token(&p, "default", "line:c1", "new", 900).await.unwrap();
        assert_eq!(purge_tokens(&p, 1000, 300).await.unwrap(), 1);
        assert_eq!(take_fresh_token(&p, "default", "line:c1", 1000, 300).await.unwrap().as_deref(), Some("new"));
    }

    #[tokio::test]
    async fn outbox_claim_succeeds_once_and_release_makes_it_claimable_again() {
        let p = pool().await;
        outbox_put(&p, &ob("i1", "line:c1", 10)).await.unwrap();
        assert!(outbox_claim(&p, "i1", 100, false).await.unwrap());
        assert!(!outbox_claim(&p, "i1", 101, false).await.unwrap());
        assert!(!outbox_claim(&p, "nope", 101, false).await.unwrap());
        assert_eq!(outbox_get(&p, "i1").await.unwrap().unwrap().state, "sending");
        assert!(outbox_waiting(&p, "default").await.unwrap().is_empty());
        assert!(outbox_waiting_for_chat(&p, "default", "line:c1").await.unwrap().is_empty());
        assert!(outbox_all_open(&p).await.unwrap().is_empty(), "sending 不給畫面");
        outbox_release(&p, "i1").await.unwrap();
        assert_eq!(outbox_get(&p, "i1").await.unwrap().unwrap().state, "waiting");
        assert!(outbox_claim(&p, "i1", 102, false).await.unwrap());
    }

    #[tokio::test]
    async fn outbox_claim_of_needs_staff_requires_the_flag_and_release_leaves_other_states_alone() {
        let p = pool().await;
        outbox_put(&p, &ob("i1", "line:c1", 10)).await.unwrap();
        outbox_set_state(&p, "i1", "needs_staff", "", 0, "n").await.unwrap();
        assert!(!outbox_claim(&p, "i1", 100, false).await.unwrap());
        outbox_release(&p, "i1").await.unwrap();
        assert_eq!(outbox_get(&p, "i1").await.unwrap().unwrap().state, "needs_staff", "release 只動 sending");
        assert!(outbox_claim(&p, "i1", 100, true).await.unwrap());
        assert!(!outbox_claim(&p, "i1", 100, true).await.unwrap());
    }

    #[tokio::test]
    async fn outbox_reclaim_stale_only_releases_old_claims() {
        let p = pool().await;
        for id in ["old", "fresh", "wait"] {
            outbox_put(&p, &ob(id, "line:c1", 10)).await.unwrap();
        }
        assert!(outbox_claim(&p, "old", 1000, false).await.unwrap());
        assert!(outbox_claim(&p, "fresh", 1100, false).await.unwrap());
        assert_eq!(outbox_reclaim_stale(&p, 1121, 120).await.unwrap(), 1);
        assert_eq!(outbox_get(&p, "old").await.unwrap().unwrap().state, "waiting");
        assert_eq!(outbox_get(&p, "fresh").await.unwrap().unwrap().state, "sending");
        assert_eq!(outbox_get(&p, "wait").await.unwrap().unwrap().state, "waiting");
        assert_eq!(outbox_reclaim_stale(&p, 1121, 120).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn init_is_idempotent_and_adds_claimed_at_to_an_old_table() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE line_outbox (item_id TEXT PRIMARY KEY NOT NULL, chat TEXT NOT NULL, text TEXT NOT NULL, created_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'waiting', channel TEXT NOT NULL DEFAULT '', push_after INTEGER NOT NULL, ack_sent INTEGER NOT NULL DEFAULT 0, cost_estimate INTEGER NOT NULL DEFAULT 0, tries INTEGER NOT NULL DEFAULT 0, note TEXT NOT NULL DEFAULT '')").execute(&p).await.unwrap();
        init(&p).await.unwrap();
        init(&p).await.unwrap();
        outbox_put(&p, &ob("i1", "line:c1", 10)).await.unwrap();
        assert!(outbox_claim(&p, "i1", 5, false).await.unwrap());
    }

    #[tokio::test]
    async fn concurrent_claims_on_a_multi_connection_file_pool_have_exactly_one_winner() {
        let dir = tempfile::tempdir().unwrap();
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(dir.path().join("t.db")).create_if_missing(true);
        let p = SqlitePoolOptions::new().max_connections(4).connect_with(opts).await.unwrap();
        init(&p).await.unwrap();
        outbox_put(&p, &ob("i1", "line:c1", 10)).await.unwrap();
        let mut hs = vec![];
        for _ in 0..8 {
            let p = p.clone();
            hs.push(tokio::spawn(async move { outbox_claim(&p, "i1", 100, false).await.unwrap() }));
        }
        let mut wins = 0;
        for h in hs {
            if h.await.unwrap() {
                wins += 1;
            }
        }
        assert_eq!(wins, 1);
    }

    #[tokio::test]
    async fn outbox_round_trips_and_filters_by_chat_and_state() {
        let p = pool().await;
        outbox_put(&p, &ob("i1", "line:c1", 10)).await.unwrap();
        outbox_put(&p, &ob("i2", "line:c2", 20)).await.unwrap();
        outbox_put(&p, &ob("i3", "line:c1", 5)).await.unwrap();
        assert_eq!(outbox_get(&p, "i1").await.unwrap(), Some(ob("i1", "line:c1", 10)));
        assert_eq!(outbox_get(&p, "nope").await.unwrap(), None);
        let ids = |v: Vec<OutboxRow>| v.into_iter().map(|r| r.item_id).collect::<Vec<_>>();
        assert_eq!(ids(outbox_waiting(&p, "default").await.unwrap()), vec!["i3", "i1", "i2"]);
        assert_eq!(ids(outbox_waiting_for_chat(&p, "default", "line:c1").await.unwrap()), vec!["i3", "i1"]);
        outbox_set_state(&p, "i1", "needs_staff", "", 0, "群組太大").await.unwrap();
        let r = outbox_get(&p, "i1").await.unwrap().unwrap();
        assert_eq!((r.state.as_str(), r.note.as_str()), ("needs_staff", "群組太大"));
        assert_eq!(ids(outbox_waiting(&p, "default").await.unwrap()), vec!["i3", "i2"]);
        assert_eq!(ids(outbox_all_open(&p).await.unwrap()), vec!["i3", "i1", "i2"]);
        outbox_set_state(&p, "i3", "sent", "push", 1, "").await.unwrap();
        assert_eq!(ids(outbox_all_open(&p).await.unwrap()), vec!["i1", "i2"]);
        assert_eq!(outbox_bump_tries(&p, "i2").await.unwrap(), 1);
        assert_eq!(outbox_bump_tries(&p, "i2").await.unwrap(), 2);
        outbox_delete(&p, "i2").await.unwrap();
        assert_eq!(outbox_get(&p, "i2").await.unwrap(), None);
    }

    #[tokio::test]
    async fn member_count_cache_expires_after_the_ttl() {
        let p = pool().await;
        member_count_put(&p, "default", "line:c1", 12, 1000).await.unwrap();
        assert_eq!(member_count_cached(&p, "default", "line:c1", 1100, 100).await.unwrap(), Some(12));
        assert_eq!(member_count_cached(&p, "default", "line:c1", 1101, 100).await.unwrap(), None);
        assert_eq!(member_count_cached(&p, "default", "line:zz", 1000, 100).await.unwrap(), None);
        member_count_put(&p, "default", "line:c1", 20, 1200).await.unwrap();
        assert_eq!(member_count_cached(&p, "default", "line:c1", 1200, 100).await.unwrap(), Some(20));
    }

    #[tokio::test]
    async fn usage_accumulates_per_key_and_is_read_from_a_day_onward() {
        let p = pool().await;
        usage_add(&p, "default", "2026-12-01", "line:c1", "push", 1, 2).await.unwrap();
        usage_add(&p, "default", "2026-12-01", "line:c1", "push", 2, 3).await.unwrap();
        usage_add(&p, "default", "2026-12-01", "line:c1", "reply_pool", 1, 0).await.unwrap();
        usage_add(&p, "default", "2026-11-30", "line:c1", "push", 9, 9).await.unwrap();
        let rows = usage_since(&p, "default", "2026-12-01").await.unwrap();
        assert_eq!(rows.len(), 2);
        let push = rows.iter().find(|r| r.channel == "push").unwrap();
        assert_eq!((push.messages, push.est_cost), (3, 5));
    }

    #[tokio::test]
    async fn count_outgoing_today_counts_only_our_messages_in_that_chat_since_the_time() {
        let p = pool().await;
        let out = |id: &'static str, ts| NewMessage { outgoing: true, ..msg("line:c1", id, ts, "我方") };
        insert_message(&p, &out("o1", 50)).await.unwrap();
        insert_message(&p, &out("o2", 150)).await.unwrap();
        insert_message(&p, &out("o3", 200)).await.unwrap();
        insert_message(&p, &msg("line:c1", "in", 160, "客戶")).await.unwrap();
        insert_message(&p, &NewMessage { outgoing: true, ..msg("line:c2", "o4", 170, "別處") }).await.unwrap();
        assert_eq!(count_outgoing_today(&p, "line:c1", 100).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn the_same_chat_in_two_line_channels_never_shares_tokens() {
        let p = pool().await;
        put_token(&p, "a", "line:u1", "tok-a", 100).await.unwrap();
        put_token(&p, "b", "line:u1", "tok-b", 100).await.unwrap();
        assert_eq!(take_fresh_token(&p, "a", "line:u1", 110, 55).await.unwrap().as_deref(), Some("tok-a"));
        assert_eq!(take_fresh_token(&p, "a", "line:u1", 110, 55).await.unwrap(), None, "a 沒有第二個，不可拿 b 的");
        assert_eq!(take_fresh_token(&p, "c", "line:u1", 110, 55).await.unwrap(), None);
        mark_token_used(&p, "a", "line:u1", "tok-b").await.unwrap();
        assert_eq!(take_fresh_token(&p, "b", "line:u1", 110, 55).await.unwrap().as_deref(), Some("tok-b"), "對 a 標記用掉不影響 b");
    }

    #[tokio::test]
    async fn usage_members_acks_and_outbox_are_kept_per_line_channel() {
        let p = pool().await;
        usage_add(&p, "a", "2026-12-01", "line:u1", "push", 2, 2).await.unwrap();
        usage_add(&p, "b", "2026-12-01", "line:u1", "push", 5, 5).await.unwrap();
        usage_add(&p, "a", "2026-12-01", "line:u1", "push", 1, 1).await.unwrap();
        let a = usage_since(&p, "a", "2026-12-01").await.unwrap();
        let b = usage_since(&p, "b", "2026-12-01").await.unwrap();
        assert_eq!((a.len(), a[0].messages, a[0].est_cost), (1, 3, 3));
        assert_eq!((b.len(), b[0].messages, b[0].est_cost), (1, 5, 5));
        assert!(usage_since(&p, "default", "2026-12-01").await.unwrap().is_empty());

        member_count_put(&p, "a", "line:g1", 10, 1000).await.unwrap();
        assert_eq!(member_count_cached(&p, "a", "line:g1", 1000, 100).await.unwrap(), Some(10));
        assert_eq!(member_count_cached(&p, "b", "line:g1", 1000, 100).await.unwrap(), None);

        assert!(ack_mark(&p, "a", "i1", 1).await.unwrap());
        assert!(ack_exists(&p, "a", "i1").await.unwrap());
        assert!(!ack_exists(&p, "b", "i1").await.unwrap());

        let mut ra = ob("ia", "line:c1", 10);
        ra.line_channel = "a".into();
        let mut rb = ob("ib", "line:c1", 20);
        rb.line_channel = "b".into();
        outbox_put(&p, &ra).await.unwrap();
        outbox_put(&p, &rb).await.unwrap();
        let ids = |v: Vec<OutboxRow>| v.into_iter().map(|r| r.item_id).collect::<Vec<_>>();
        assert_eq!(ids(outbox_waiting_for_chat(&p, "a", "line:c1").await.unwrap()), vec!["ia"]);
        assert_eq!(ids(outbox_waiting_for_chat(&p, "b", "line:c1").await.unwrap()), vec!["ib"]);
        assert_eq!(ids(outbox_waiting(&p, "a").await.unwrap()), vec!["ia"]);
        assert!(outbox_waiting(&p, "default").await.unwrap().is_empty());
        assert_eq!(ids(outbox_all_open(&p).await.unwrap()), vec!["ia", "ib"]);
        assert_eq!(ids(outbox_all_open_for(&p, "b").await.unwrap()), vec!["ib"]);
        assert_eq!(outbox_get(&p, "ib").await.unwrap().unwrap().line_channel, "b");
        let json = serde_json::to_value(outbox_get(&p, "ia").await.unwrap().unwrap()).unwrap();
        assert_eq!(json["line_channel"], "a", "line_channel 要序列化");
    }

    /// 舊版資料庫（沒有 line_channel 欄、舊主鍵）升級：資料全數保留且屬於 default；新舊 API 都能用；init 可重複執行。
    #[tokio::test]
    async fn init_migrates_an_old_database_keeping_every_row_as_default_and_is_repeatable() {
        let p = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        for q in [
            "CREATE TABLE line_tokens (chat TEXT NOT NULL, token TEXT NOT NULL, received_at INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (chat, token))",
            "CREATE INDEX idx_line_tokens_chat ON line_tokens(chat, received_at)",
            "CREATE TABLE line_outbox (item_id TEXT PRIMARY KEY NOT NULL, chat TEXT NOT NULL, text TEXT NOT NULL, created_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'waiting', channel TEXT NOT NULL DEFAULT '', push_after INTEGER NOT NULL, ack_sent INTEGER NOT NULL DEFAULT 0, cost_estimate INTEGER NOT NULL DEFAULT 0, tries INTEGER NOT NULL DEFAULT 0, note TEXT NOT NULL DEFAULT '', claimed_at INTEGER NOT NULL DEFAULT 0)",
            "CREATE TABLE line_members (chat TEXT PRIMARY KEY NOT NULL, count INTEGER NOT NULL, fetched_at INTEGER NOT NULL)",
            "CREATE TABLE line_acks (item_id TEXT PRIMARY KEY NOT NULL, sent_at INTEGER NOT NULL)",
            "CREATE TABLE line_usage (day TEXT NOT NULL, chat TEXT NOT NULL, channel TEXT NOT NULL, messages INTEGER NOT NULL DEFAULT 0, est_cost INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, chat, channel))",
            "INSERT INTO line_tokens (chat, token, received_at, used) VALUES ('line:u1','old-fresh',100,0), ('line:u1','old-used',90,1)",
            "INSERT INTO line_outbox (item_id, chat, text, created_at, push_after, note) VALUES ('o1','line:u1','答案',10,610,'舊備註')",
            "INSERT INTO line_members (chat, count, fetched_at) VALUES ('line:g1', 12, 1000)",
            "INSERT INTO line_acks (item_id, sent_at) VALUES ('o1', 5)",
            "INSERT INTO line_usage (day, chat, channel, messages, est_cost) VALUES ('2026-12-01','line:u1','push',3,4), ('2026-12-01','line:u1','reply_pool',1,0)",
        ] {
            sqlx::query(q).execute(&p).await.unwrap();
        }
        init(&p).await.unwrap();
        init(&p).await.unwrap(); // 可重複執行

        for (table, n) in [("line_tokens", 2), ("line_outbox", 1), ("line_members", 1), ("line_acks", 1), ("line_usage", 2)] {
            let total: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(&p).await.unwrap();
            let dflt: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table} WHERE line_channel = 'default'")).fetch_one(&p).await.unwrap();
            assert_eq!((total, dflt), (n, n), "{table}：舊資料全數保留且屬於 default");
        }
        // 舊資料用新 API 查得到
        assert_eq!(take_fresh_token(&p, "default", "line:u1", 110, 55).await.unwrap().as_deref(), Some("old-fresh"));
        assert_eq!(take_fresh_token(&p, "default", "line:u1", 110, 55).await.unwrap(), None, "舊的已用過的不會復活");
        assert_eq!(take_fresh_token(&p, "other", "line:u1", 110, 55).await.unwrap(), None);
        let o = outbox_get(&p, "o1").await.unwrap().unwrap();
        assert_eq!((o.line_channel.as_str(), o.note.as_str()), ("default", "舊備註"));
        assert!(outbox_claim(&p, "o1", 5, false).await.unwrap(), "claimed_at 欄仍在");
        assert_eq!(member_count_cached(&p, "default", "line:g1", 1000, 100).await.unwrap(), Some(12));
        assert!(ack_exists(&p, "default", "o1").await.unwrap());
        let u = usage_since(&p, "default", "2026-12-01").await.unwrap();
        assert_eq!(u.iter().find(|r| r.channel == "push").map(|r| (r.messages, r.est_cost)), Some((3, 4)));
        // 遷移後的新主鍵能用：同 chat 不同頻道可並存，累加仍走 upsert
        put_token(&p, "other", "line:u1", "old-fresh", 120).await.unwrap();
        usage_add(&p, "default", "2026-12-01", "line:u1", "push", 1, 1).await.unwrap();
        usage_add(&p, "other", "2026-12-01", "line:u1", "push", 1, 1).await.unwrap();
        let u = usage_since(&p, "default", "2026-12-01").await.unwrap();
        assert_eq!(u.iter().find(|r| r.channel == "push").map(|r| r.messages), Some(4));
        member_count_put(&p, "other", "line:g1", 3, 1000).await.unwrap();
        assert_eq!(member_count_cached(&p, "default", "line:g1", 1000, 100).await.unwrap(), Some(12));
        // 索引也在（舊表被換掉後重建）
        let idx: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_line_tokens_chat'").fetch_one(&p).await.unwrap();
        assert_eq!(idx, 1);
    }
}
