//! LINE 回覆圖片的公開網址。LINE 只收 HTTPS 網址，而且是**每台裝置各自來抓**（2026-12-16 實測），
//! 所以由現有的 webhook 監聽提供：`GET /line/files/{token}/{original|preview}`。
//! 拿到網址的人都能看，因此只放處理過的圖片、用長亂數、有期限，題目刪除或圖片移除時立即失效。
//! 設計：docs/superpowers/specs/2026-12-16-line-reply-images-design.md
use crate::line_delivery::LineApi;
use crate::reply_files::ReplyFile;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use sqlx::SqlitePool;
use std::path::Path;
use std::time::Duration;

/// 公開多久：客戶第一次看到圖之前網址都要在（看過的裝置會自己留一份）。
pub const KEEP_SECS: i64 = 30 * 24 * 3600;
const ORIGINAL_SIDE: u32 = 4096;
const ORIGINAL_BYTES: usize = 10_000_000;
const PREVIEW_BYTES: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Public {
    pub token: String,
    pub item_id: String,
    pub file_id: String,
    pub original_path: String,
    pub preview_path: String,
    pub expires_at: i64,
    pub hits: i64,
}

impl Public {
    pub fn url(&self, base: &str, kind: &str) -> String {
        format!("{base}/line/files/{}/{kind}", self.token)
    }
}

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for q in [
        "CREATE TABLE IF NOT EXISTS line_public_files (
            token TEXT PRIMARY KEY NOT NULL,
            item_id TEXT NOT NULL,
            file_id TEXT NOT NULL,
            original_path TEXT NOT NULL,
            preview_path TEXT NOT NULL,
            expires_at INTEGER NOT NULL,
            hits INTEGER NOT NULL DEFAULT 0,
            last_hit_at INTEGER
        )",
        "CREATE INDEX IF NOT EXISTS idx_line_public_item ON line_public_files(item_id)",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    Ok(())
}

fn new_token() -> String {
    let mut b = [0u8; 32];
    // ring 的系統亂數；拿不到就沒有安全的網址可用，直接中止比用弱亂數好。
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("系統亂數不可用");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn valid_token(t: &str) -> bool {
    t.len() == 43 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 把一張圖處理成公開複本（重新編碼，去掉拍攝位置等資訊）並取得網址代碼。
pub async fn publish(pool: &SqlitePool, root: &Path, item_id: &str, file_id: &str, bytes: Vec<u8>, now: i64, keep: i64) -> Result<Public, String> {
    let (o, p) = tokio::task::spawn_blocking(move || {
        let o = crate::inline_image::reencode(&bytes, ORIGINAL_SIDE, ORIGINAL_BYTES)?;
        let p = crate::inline_image::reencode(&bytes, crate::inline_image::MAX_SIDE, PREVIEW_BYTES)?;
        Ok::<_, String>((o, p))
    })
    .await
    .map_err(|e| e.to_string())??;
    let token = new_token();
    let dir = root.join(item_id).join("line");
    let name = uuid::Uuid::new_v4().to_string();
    let (op, pp) = (dir.join(format!("{name}-o.img")), dir.join(format!("{name}-p.img")));
    std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&op, o.1)).and_then(|_| std::fs::write(&pp, p.1)).map_err(|e| format!("無法儲存圖片：{e}"))?;
    let f = Public { token, item_id: item_id.into(), file_id: file_id.into(), original_path: op.to_string_lossy().into_owned(), preview_path: pp.to_string_lossy().into_owned(), expires_at: now + keep, hits: 0 };
    sqlx::query("INSERT INTO line_public_files (token, item_id, file_id, original_path, preview_path, expires_at) VALUES (?,?,?,?,?,?)")
        .bind(&f.token).bind(&f.item_id).bind(&f.file_id).bind(&f.original_path).bind(&f.preview_path).bind(f.expires_at)
        .execute(pool).await.map_err(|e| e.to_string())?;
    Ok(f)
}

/// 發佈一題的全部圖片；已經發佈過、還沒過期的沿用同一個網址並延長期限。
/// 回傳（全部, 這次新發佈的代碼）；任何一張失敗就撤銷這次新發佈的。
pub async fn publish_all(pool: &SqlitePool, root: &Path, item_id: &str, files: &[ReplyFile], now: i64) -> Result<(Vec<Public>, Vec<String>), String> {
    let mut out: Vec<Public> = Vec::new();
    let mut fresh: Vec<String> = Vec::new();
    for f in files {
        let have: Option<Public> = sqlx::query_as(&format!("{COLS} WHERE file_id = ? AND item_id = ? AND expires_at > ? ORDER BY rowid DESC LIMIT 1")).bind(&f.id).bind(item_id).bind(now).fetch_optional(pool).await.map_err(|e| e.to_string())?;
        if let Some(mut p) = have.filter(|p| Path::new(&p.original_path).exists() && Path::new(&p.preview_path).exists()) {
            p.expires_at = now + KEEP_SECS;
            sqlx::query("UPDATE line_public_files SET expires_at = ? WHERE token = ?").bind(p.expires_at).bind(&p.token).execute(pool).await.map_err(|e| e.to_string())?;
            out.push(p);
            continue;
        }
        let r = match std::fs::read(&f.path) {
            Ok(b) => publish(pool, root, item_id, &f.id, b, now, KEEP_SECS).await,
            Err(e) => Err(format!("讀不到圖片：{e}")),
        };
        match r {
            Ok(p) => {
                fresh.push(p.token.clone());
                out.push(p);
            }
            Err(e) => {
                revoke(pool, &fresh).await.ok();
                return Err(format!("「{}」{e}", f.display_name));
            }
        }
    }
    Ok((out, fresh))
}

pub async fn get(pool: &SqlitePool, token: &str, now: i64) -> Result<Option<Public>, sqlx::Error> {
    if !valid_token(token) {
        return Ok(None);
    }
    sqlx::query_as("SELECT token, item_id, file_id, original_path, preview_path, expires_at, hits FROM line_public_files WHERE token = ? AND expires_at > ?").bind(token).bind(now).fetch_optional(pool).await
}

async fn remove_rows(pool: &SqlitePool, rows: Vec<Public>) -> Result<(), sqlx::Error> {
    for r in rows {
        sqlx::query("DELETE FROM line_public_files WHERE token = ?").bind(&r.token).execute(pool).await?;
        let _ = std::fs::remove_file(&r.original_path);
        let _ = std::fs::remove_file(&r.preview_path);
    }
    Ok(())
}

const COLS: &str = "SELECT token, item_id, file_id, original_path, preview_path, expires_at, hits FROM line_public_files";

pub async fn revoke(pool: &SqlitePool, tokens: &[String]) -> Result<(), sqlx::Error> {
    for t in tokens {
        let rows = sqlx::query_as(&format!("{COLS} WHERE token = ?")).bind(t).fetch_all(pool).await?;
        remove_rows(pool, rows).await?;
    }
    Ok(())
}

/// 人員移除了這張圖：網址立即失效。
pub async fn revoke_file(pool: &SqlitePool, file_id: &str) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as(&format!("{COLS} WHERE file_id = ?")).bind(file_id).fetch_all(pool).await?;
    remove_rows(pool, rows).await
}

pub async fn revoke_item(pool: &SqlitePool, item_id: &str) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as(&format!("{COLS} WHERE item_id = ?")).bind(item_id).fetch_all(pool).await?;
    remove_rows(pool, rows).await
}

/// 圖片已送給客戶：對應的草稿附件標成已送出。
pub async fn mark_sent(pool: &SqlitePool, tokens: &[String]) -> Result<(), sqlx::Error> {
    for t in tokens {
        let id: Option<String> = sqlx::query_scalar("SELECT file_id FROM line_public_files WHERE token = ?").bind(t).fetch_optional(pool).await?;
        if let Some(id) = id {
            crate::reply_files::mark_sent(pool, &id).await?;
        }
    }
    Ok(())
}

/// 定時清掉過期的公開複本。
pub async fn housekeeping(pool: &SqlitePool, now: i64) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as(&format!("{COLS} WHERE expires_at <= ?")).bind(now).fetch_all(pool).await?;
    remove_rows(pool, rows).await
}

fn missing() -> Response {
    // 不存在、過期、撤銷、亂猜的一律長得一樣。
    StatusCode::NOT_FOUND.into_response()
}

/// 同時最多處理幾個圖片請求（每個最多讀 10 MB 進記憶體）。
static SERVING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

/// `GET /line/files/{token}/{kind}` 的本體。
pub async fn serve(pool: &SqlitePool, root: &Path, token: &str, kind: &str) -> Response {
    let Ok(_permit) = SERVING.acquire().await else { return missing() };
    let now = chrono::Utc::now().timestamp();
    let Ok(Some(f)) = get(pool, token, now).await else { return missing() };
    let path = match kind {
        "original" => &f.original_path,
        "preview" => &f.preview_path,
        _ => return missing(),
    };
    let (Ok(root), Ok(path)) = (root.canonicalize(), Path::new(path).canonicalize()) else { return missing() };
    if !path.starts_with(&root) {
        return missing();
    }
    let Ok(bytes) = tokio::fs::read(&path).await else { return missing() };
    let Some((mime, _)) = crate::attach::sniff(&bytes) else { return missing() };
    sqlx::query("UPDATE line_public_files SET hits = hits + 1, last_hit_at = ? WHERE token = ?").bind(now).bind(token).execute(pool).await.ok();
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, max-age=86400"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::HeaderName::from_static("x-robots-tag"), "noindex"),
        ],
        bytes,
    )
        .into_response()
}

/// 由 LINE 後台登記的 webhook 網址推出公開網址的開頭（去掉我們自己的路徑）。
pub fn base_from_endpoint(endpoint: &str, channel: &str) -> Result<String, String> {
    let e = endpoint.trim().trim_end_matches('/');
    if e.is_empty() {
        return Err("LINE 後台還沒設定 webhook 網址，無法傳圖片".into());
    }
    let base = e.strip_suffix(&crate::line_channels::webhook_path(channel)).ok_or("LINE 後台登記的 webhook 網址不是 AITerm 的路徑，無法判斷圖片的公開網址")?;
    if !base.starts_with("https://") {
        return Err("LINE 後台登記的 webhook 網址不是 https，無法傳圖片".into());
    }
    Ok(base.to_string())
}

/// 從公開網址抓一次，內容要和本機檔案一模一樣。LINE 對無效網址照樣回「成功」，所以送出前一定要自己確認。
pub async fn fetch_matches(url: &str, expected: &[u8], timeout: Duration) -> Result<(), String> {
    const HINT: &str = "LINE 抓不到圖片：請確認對外的通道（ngrok／Cloudflare Tunnel）有開，而且指向 AITerm 的 LINE 埠";
    let res = reqwest::Client::new().get(url).header("user-agent", "Line/AITerm-check").timeout(timeout).send().await.map_err(|_| format!("{HINT}（連不上）"))?;
    let status = res.status().as_u16();
    if status != 200 {
        return Err(format!("{HINT}（HTTP {status}）"));
    }
    match res.bytes().await {
        Ok(b) if b.as_ref() == expected => Ok(()),
        _ => Err(format!("{HINT}（回來的內容不是這張圖）")),
    }
}

/// 確認這些圖片現在從外面抓得到（同時檢查，全部加起來不超過 `timeout`）；回傳公開網址的開頭。
pub async fn verify(api: &dyn LineApi, channel: &str, files: &[Public], timeout: Duration) -> Result<String, String> {
    let work = async {
        let base = api.public_base(channel).await?;
        let checks = files.iter().map(|f| {
            let url = f.url(&base, "preview");
            async move {
                let bytes = tokio::fs::read(&f.preview_path).await.map_err(|e| format!("讀不到圖片：{e}"))?;
                api.check_image(&url, &bytes, timeout).await
            }
        });
        futures_util::future::try_join_all(checks).await?;
        Ok(base)
    };
    let r = tokio::time::timeout(timeout, work).await.unwrap_or_else(|_| Err("LINE 抓不到圖片：從公開網址讀取太慢，逾時了".into()));
    if r.is_err() {
        // 網址可能換了（例如重開了不同的通道）：下次重新問 LINE。
        api.forget_base(channel);
    }
    r
}

/// 設定頁的「測試圖片回覆」：臨時發佈一張小圖、從外面抓一次就撤銷。不發任何訊息。
pub async fn test_channel(pool: &SqlitePool, root: &Path, api: &dyn LineApi, channel: &str) -> Result<(), String> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([0, 160, 90])).write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    api.forget_base(channel);
    let f = publish(pool, root, "line-image-test", "", png.into_inner(), chrono::Utc::now().timestamp(), 120).await?;
    let r = verify(api, channel, std::slice::from_ref(&f), Duration::from_secs(10)).await.map(|_| ());
    revoke(pool, &[f.token]).await.ok();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> SqlitePool {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        crate::store::init_schema(&p).await.unwrap();
        p
    }
    fn png() -> Vec<u8> {
        let mut o = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(30, 20, image::Rgb([9, 9, 200])).write_to(&mut o, image::ImageFormat::Png).unwrap();
        o.into_inner()
    }
    async fn code(p: &SqlitePool, root: &Path, t: &str, k: &str) -> u16 {
        serve(p, root, t, k).await.status().as_u16()
    }

    #[tokio::test]
    async fn only_the_right_code_opens_the_picture_and_everything_else_looks_the_same() {
        let (p, d) = (pool().await, tempfile::tempdir().unwrap());
        let now = chrono::Utc::now().timestamp();
        let f = publish(&p, d.path(), "i1", "f1", png(), now, KEEP_SECS).await.unwrap();
        let r = serve(&p, d.path(), &f.token, "preview").await;
        assert_eq!(r.status(), 200);
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with("image/"));
        assert_eq!((&r.headers()["x-content-type-options"], &r.headers()["x-robots-tag"]), (&"nosniff".parse().unwrap(), &"noindex".parse().unwrap()));
        assert_eq!(code(&p, d.path(), &f.token, "original").await, 200);
        assert_eq!(get(&p, &f.token, now).await.unwrap().unwrap().hits, 2);
        for (t, k) in [(f.token.as_str(), "other"), ("x", "preview"), (&"A".repeat(43), "preview"), ("../../etc/passwd", "original")] {
            assert_eq!(code(&p, d.path(), t, k).await, 404, "{t} {k}");
        }
        let old = publish(&p, d.path(), "i1", "f2", png(), now - 100, 50).await.unwrap();
        assert_eq!(code(&p, d.path(), &old.token, "preview").await, 404, "過期");
        housekeeping(&p, now).await.unwrap();
        assert!(!Path::new(&old.original_path).exists() && Path::new(&f.original_path).exists());
    }

    #[tokio::test]
    async fn removing_the_picture_or_the_item_kills_the_address_and_the_copies() {
        let (p, d) = (pool().await, tempfile::tempdir().unwrap());
        let now = chrono::Utc::now().timestamp();
        let a = publish(&p, d.path(), "i1", "f1", png(), now, KEEP_SECS).await.unwrap();
        let b = publish(&p, d.path(), "i1", "f2", png(), now, KEEP_SECS).await.unwrap();
        assert_ne!(a.token, b.token);
        revoke_file(&p, "f1").await.unwrap();
        assert_eq!((code(&p, d.path(), &a.token, "preview").await, code(&p, d.path(), &b.token, "preview").await), (404, 200));
        assert!(!Path::new(&a.preview_path).exists());
        revoke_item(&p, "i1").await.unwrap();
        assert_eq!(code(&p, d.path(), &b.token, "preview").await, 404);
    }

    #[test]
    fn the_public_address_comes_from_the_registered_webhook() {
        assert_eq!(base_from_endpoint("https://a.ngrok.app/line/webhook", "default").as_deref(), Ok("https://a.ngrok.app"));
        assert_eq!(base_from_endpoint("https://x.com/p/line/webhook/shop/", "shop").as_deref(), Ok("https://x.com/p"));
        for (e, c) in [("", "default"), ("https://x.com/other", "default"), ("http://x.com/line/webhook", "default"), ("https://x.com/line/webhook", "shop")] {
            assert!(base_from_endpoint(e, c).is_err(), "{e} {c}");
        }
    }

    #[tokio::test]
    async fn the_check_wants_exactly_this_picture() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let s = MockServer::start().await;
        Mock::given(path("/ok")).respond_with(ResponseTemplate::new(200).set_body_bytes(b"img".to_vec())).mount(&s).await;
        Mock::given(path("/page")).respond_with(ResponseTemplate::new(200).set_body_string("<html>")).mount(&s).await;
        let t = Duration::from_secs(3);
        assert_eq!(fetch_matches(&format!("{}/ok", s.uri()), b"img", t).await, Ok(()));
        for (u, why) in [(format!("{}/page", s.uri()), "不是這張圖"), (format!("{}/none", s.uri()), "404"), ("http://127.0.0.1:1/".into(), "連不上")] {
            assert!(fetch_matches(&u, b"img", t).await.unwrap_err().contains(why), "{u}");
        }
    }
}
