//! 給整合系統的事件：存起來供查詢，有設事件網址的另外以 webhook 送出。
//! 至少送達一次；同一段對話（或同一題）依序送。
use super::*;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::SqliteConnection;

/// 失敗後多久再試（秒）；超過最後一格就一直用最後一格。
const BACKOFF: [i64; 6] = [5, 15, 60, 300, 900, 3600];
/// 一直失敗多久就放棄。
const GIVE_UP: i64 = 24 * 3600;

/// 簽章：`hex(HMAC-SHA256(secret, "<時間戳>.<內容>"))`。
pub fn sign(secret: &str, ts: i64, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC 接受任何長度的金鑰");
    mac.update(format!("{ts}.{body}").as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// 記下一個事件（與造成它的變更放在同一次交易裡，兩者一起成立）。
pub async fn emit(c: &mut SqliteConnection, system: &str, kind: &str, lane: &str, data: Value, now: i64) -> Result<(), sqlx::Error> {
    let config: Option<String> = sqlx::query_scalar("SELECT config FROM integrations WHERE id = ?").bind(system).fetch_optional(&mut *c).await?;
    let Some(config) = config else { return Ok(()) };
    let hook = serde_json::from_str::<store::SystemConfig>(&config).unwrap_or_default().webhook_url;
    let id = new_id();
    let body = json!({"id": id, "type": kind, "created_at": now, "data": data}).to_string();
    sqlx::query("INSERT INTO integration_events (id, integration_id, type, lane, body, state, retry_from, created_at) VALUES (?,?,?,?,?,?,?,?)")
        .bind(&id).bind(system).bind(kind).bind(lane).bind(body).bind(if hook.is_empty() { "stored" } else { "pending" }).bind(now).bind(now)
        .execute(c).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Due {
    seq: i64,
    id: String,
    integration_id: String,
    body: String,
    attempts: i64,
    retry_from: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct FailedEvent {
    pub id: String,
    pub integration_id: String,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub kind: String,
    pub state: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
}

impl Hub {
    /// 查詢事件：`after` 是上次拿到的 `cursor`（第一次用 0）。
    pub async fn events_after(&self, system: &str, after: i64, limit: i64) -> Res<Value> {
        let rows: Vec<(i64, String)> = sqlx::query_as("SELECT seq, body FROM integration_events WHERE integration_id = ? AND seq > ? ORDER BY seq LIMIT ?").bind(system).bind(after).bind(limit.clamp(1, 200)).fetch_all(&self.pool).await?;
        let cursor = rows.last().map(|r| r.0).unwrap_or(after);
        Ok(json!({"events": rows.iter().filter_map(|r| serde_json::from_str::<Value>(&r.1).ok()).collect::<Vec<_>>(), "cursor": cursor}))
    }

    /// 送出所有到期的 webhook。每條 lane 只送最早的一個，成功了才輪到下一個。
    pub async fn tick_webhooks(&self) -> Res<()> {
        let _one = self.posting.lock().await;
        // 每輪每條 lane 前進一格；連續送到沒有東西為止（上限避免佔住太久）。
        for _ in 0..50 {
            let now = self.now();
            let due: Vec<Due> = sqlx::query_as(
                "SELECT e.seq, e.id, e.integration_id, e.body, e.attempts, e.retry_from FROM integration_events e JOIN integrations i ON i.id = e.integration_id AND i.enabled = 1
                 WHERE e.state = 'pending' AND e.next_at <= ?
                   AND NOT EXISTS (SELECT 1 FROM integration_events p WHERE p.integration_id = e.integration_id AND p.lane = e.lane AND p.state = 'pending' AND p.seq < e.seq)
                 ORDER BY e.seq LIMIT 20",
            ).bind(now).fetch_all(&self.pool).await?;
            if due.is_empty() {
                break;
            }
            for r in futures_util::future::join_all(due.iter().map(|d| self.post_event(d))).await {
                r?;
            }
        }
        Ok(())
    }

    async fn post_event(&self, d: &Due) -> Res<()> {
        let result = self.try_post(d).await;
        let now = self.now();
        match result {
            Ok(()) => {
                sqlx::query("UPDATE integration_events SET state = 'delivered', attempts = attempts + 1, last_error = NULL WHERE seq = ?").bind(d.seq).execute(&self.pool).await?;
            }
            Err(e) => {
                let wait = BACKOFF[(d.attempts as usize).min(BACKOFF.len() - 1)];
                let state = if now + wait - d.retry_from > GIVE_UP { "failed" } else { "pending" };
                sqlx::query("UPDATE integration_events SET state = ?, attempts = attempts + 1, next_at = ?, last_error = ? WHERE seq = ?").bind(state).bind(now + wait).bind(&e).bind(d.seq).execute(&self.pool).await?;
                if state == "failed" {
                    store::audit(&self.pool, now, &d.integration_id, "system", "event.failed", &d.id, &e).await?;
                    self.gw.changed();
                }
            }
        }
        Ok(())
    }

    async fn try_post(&self, d: &Due) -> Result<(), String> {
        let sys = store::system(&self.pool, &d.integration_id).await.map_err(|_| "讀不到系統設定")?.ok_or("系統已刪除")?;
        if sys.config.webhook_url.is_empty() {
            return Err("沒有設定事件網址".into());
        }
        let secret = self.gw.secrets().get(&store::webhook_secret_id(&sys.id)).filter(|s| !s.is_empty()).ok_or("沒有簽章金鑰，請重新產生")?;
        let ts = self.now();
        let res = self.http.post(&sys.config.webhook_url)
            .header("content-type", "application/json")
            .header("x-aiterm-event-id", &d.id)
            .header("x-aiterm-timestamp", ts.to_string())
            .header("x-aiterm-signature", format!("v1={}", sign(&secret, ts, &d.body)))
            .body(d.body.clone())
            .send().await
            // 錯誤訊息會顯示在畫面上，不帶完整網址（可能含對方的代碼）。
            .map_err(|e| format!("連線失敗：{}", e.without_url()))?;
        if res.status().is_success() { Ok(()) } else { Err(format!("HTTP {}", res.status().as_u16())) }
    }

    /// 沒送成功的 webhook（畫面用）。
    pub async fn undelivered(&self) -> Result<Vec<FailedEvent>, sqlx::Error> {
        sqlx::query_as("SELECT id, integration_id, type, state, attempts, last_error, created_at FROM integration_events WHERE state = 'failed' OR (state = 'pending' AND attempts > 0) ORDER BY seq DESC LIMIT 100").fetch_all(&self.pool).await
    }

    /// 重新送出：重新計算 24 小時。
    pub async fn resend_event(&self, id: &str) -> Res<()> {
        let n = sqlx::query("UPDATE integration_events SET state = 'pending', next_at = 0, attempts = 0, retry_from = ? WHERE id = ? AND state IN ('failed','pending')").bind(self.now()).bind(id).execute(&self.pool).await?.rows_affected();
        if n == 0 { Err(err(404, "找不到這個事件，或已經送達")) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use wiremock::matchers::{header_exists, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn hooked(url: &str) -> (Arc<Hub>, Arc<Fake>, store::System) {
        let (h, g) = hub_with_fake().await;
        let (s, _) = store::add_system(&h.pool, "s", store::SystemConfig { webhook_url: url.into(), ..Default::default() }, NOW).await.unwrap();
        g.secrets.set(&store::webhook_secret_id(&s.id), "shh").unwrap();
        (h, g, s)
    }
    async fn put(h: &Hub, s: &store::System, lane: &str, n: i64) {
        let mut c = h.pool.acquire().await.unwrap();
        emit(&mut c, &s.id, "conversation.message", lane, json!({"n": n}), h.now()).await.unwrap();
    }
    async fn states(h: &Hub) -> Vec<String> {
        sqlx::query_scalar("SELECT state FROM integration_events ORDER BY seq").fetch_all(&h.pool).await.unwrap()
    }

    #[tokio::test]
    async fn a_webhook_is_signed_over_the_timestamp_and_body() {
        let srv = MockServer::start().await;
        Mock::given(method("POST")).and(header_exists("x-aiterm-event-id")).respond_with(ResponseTemplate::new(204)).mount(&srv).await;
        let (h, _, s) = hooked(&srv.uri()).await;
        put(&h, &s, "a", 1).await;
        h.tick_webhooks().await.unwrap();
        assert_eq!(states(&h).await, ["delivered"]);
        let r = &srv.received_requests().await.unwrap()[0];
        let ts: i64 = r.headers["x-aiterm-timestamp"].to_str().unwrap().parse().unwrap();
        let body = String::from_utf8(r.body.clone()).unwrap();
        assert_eq!(r.headers["x-aiterm-signature"], format!("v1={}", sign("shh", ts, &body)).as_str());
        assert_ne!(sign("shh", ts, &body), sign("shh", ts + 1, &body), "時間戳也在簽章裡");
    }

    #[tokio::test]
    async fn a_failing_lane_waits_in_order_while_others_go_on_then_everything_is_delivered_after_recovery() {
        let srv = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).up_to_n_times(1).mount(&srv).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&srv).await;
        let (h, g, s) = hooked(&srv.uri()).await;
        put(&h, &s, "a", 1).await;
        h.tick_webhooks().await.unwrap();
        put(&h, &s, "a", 2).await;
        put(&h, &s, "b", 3).await;
        h.tick_webhooks().await.unwrap();
        assert_eq!(states(&h).await, ["pending", "pending", "delivered"], "a 的第二則要等第一則");
        g.advance(5);
        h.tick_webhooks().await.unwrap();
        assert_eq!(states(&h).await, ["delivered"; 3]);
        let order: Vec<i64> = srv.received_requests().await.unwrap().iter().map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["data"]["n"].as_i64().unwrap()).collect();
        assert_eq!(order, [1, 3, 1, 2]);
    }

    #[tokio::test]
    async fn it_gives_up_after_a_day_and_can_be_resent_by_hand() {
        let srv = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).mount(&srv).await;
        let (h, g, s) = hooked(&srv.uri()).await;
        put(&h, &s, "a", 1).await;
        for _ in 0..40 {
            h.tick_webhooks().await.unwrap();
            g.advance(3600);
        }
        assert_eq!(states(&h).await, ["failed"]);
        let id = h.undelivered().await.unwrap()[0].id.clone();
        srv.reset().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&srv).await;
        h.resend_event(&id).await.unwrap();
        h.tick_webhooks().await.unwrap();
        assert_eq!(states(&h).await, ["delivered"]);
        assert_eq!(h.resend_event(&id).await.unwrap_err().status, 404, "送達的不能再送");
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let inner = MockServer::start().await;
        let srv = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(307).insert_header("location", inner.uri().as_str())).mount(&srv).await;
        let (h, _, s) = hooked(&srv.uri()).await;
        put(&h, &s, "a", 1).await;
        h.tick_webhooks().await.unwrap();
        assert!(inner.received_requests().await.unwrap().is_empty());
        assert_eq!(states(&h).await, ["pending"]);
    }

    #[tokio::test]
    async fn polling_returns_only_the_systems_own_events_after_the_cursor() {
        let h = hub().await;
        let (a, _) = store::add_system(&h.pool, "a", Default::default(), NOW).await.unwrap();
        let (b, _) = store::add_system(&h.pool, "b", Default::default(), NOW).await.unwrap();
        for (s, n) in [(&a, 1), (&b, 2), (&a, 3)] {
            put(&h, s, "x", n).await;
        }
        let first = h.events_after(&a.id, 0, 1).await.unwrap();
        assert_eq!(first["events"][0]["data"]["n"], 1);
        let rest = h.events_after(&a.id, first["cursor"].as_i64().unwrap(), 50).await.unwrap();
        assert_eq!(rest["events"].as_array().unwrap().len(), 1);
        assert_eq!(rest["events"][0]["data"]["n"], 3);
        assert_eq!(h.events_after(&a.id, rest["cursor"].as_i64().unwrap(), 50).await.unwrap()["cursor"], rest["cursor"], "沒有新事件時 cursor 不倒退");
    }
}
