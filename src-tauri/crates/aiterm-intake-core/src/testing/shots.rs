//! 截圖：一律重新編碼後才存，原檔不留。
use super::{begin, conflict, invalid, new_id, now, rounds, Actor, Error, Result};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_PER_OWNER: i64 = 5;
const MAX_SIDE: u32 = 2400;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Shot {
    pub id: String,
    pub owner: String,
    pub owner_id: String,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub sha256: String,
    pub by_name: String,
    pub at: i64,
}

pub fn path(root: &Path, id: &str) -> PathBuf {
    root.join(id)
}

/// 解碼再編碼：去除拍攝位置等資訊、依手機方向轉正、太大的縮小。回傳 `(內容, mime)`。
pub fn normalize(bytes: &[u8]) -> Result<(Vec<u8>, &'static str)> {
    if bytes.len() > MAX_BYTES {
        return invalid("截圖一張最多 10 MB");
    }
    let format = match crate::attach::sniff(bytes) {
        Some(("image/png", _)) => ImageFormat::Png,
        Some(("image/jpeg", _)) => ImageFormat::Jpeg,
        Some(("image/webp", _)) => ImageFormat::WebP,
        _ => return invalid("截圖只支援 PNG、JPEG、WebP"),
    };
    let broken = |_| Error::Invalid("這張圖片讀不出來，請重新截圖".into());
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(16_000), Some(16_000), Some(256 * 1024 * 1024));
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(broken)?;
    let turn = decoder.orientation().map_err(broken)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(broken)?;
    img.apply_orientation(turn);
    if img.width().max(img.height()) > MAX_SIDE {
        img = img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle);
    }
    let mut out = Cursor::new(Vec::new());
    // 照片存 JPEG；截圖或有透明的存 PNG，文字才不會糊掉。
    let mime = if format == ImageFormat::Png || img.color().has_alpha() {
        img.write_to(&mut out, ImageFormat::Png).map_err(broken)?;
        "image/png"
    } else {
        img.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)).map_err(broken)?;
        "image/jpeg"
    };
    Ok((out.into_inner(), mime))
}

/// 重新編碼後寫檔；還沒記進資料庫，記不進去時由呼叫端刪檔。
pub(crate) async fn store(root: &Path, owner: &str, owner_id: &str, name: &str, bytes: Vec<u8>, by: &Actor) -> Result<Shot> {
    let (data, mime) = tokio::task::spawn_blocking(move || normalize(&bytes)).await.map_err(|_| Error::Invalid("這張圖片讀不出來，請重新截圖".into()))??;
    let id = new_id();
    let shot = Shot {
        owner: owner.into(), owner_id: owner_id.into(), name: name.rsplit(['/', '\\']).next().unwrap_or("").chars().filter(|c| !c.is_control()).take(120).collect(), mime: mime.into(), size: data.len() as i64,
        sha256: Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect(), by_name: by.name.clone(), at: now(), id,
    };
    let file = path(root, &shot.id);
    // 先寫檔再記錄：中途斷掉只會多一個沒人用的檔，不會有打不開的截圖。
    let written = async {
        tokio::fs::create_dir_all(root).await?;
        tokio::fs::write(&file, &data).await
    };
    written.await.map_err(|e| Error::Invalid(format!("截圖存不下來：{e}")))?;
    Ok(shot)
}

/// 存一張截圖。`owner` 是 `item` 或 `defect`；該輪還在測試中、而且是自己的才能加。
pub async fn add(pool: &SqlitePool, root: &Path, owner: &str, owner_id: &str, name: &str, bytes: Vec<u8>, by: &Actor) -> Result<Shot> {
    let shot = store(root, owner, owner_id, name, bytes, by).await?;
    let saved = record(pool, &shot, by).await;
    if saved.is_err() {
        let _ = tokio::fs::remove_file(path(root, &shot.id)).await;
    }
    saved.map(|()| shot)
}

async fn owned(c: &mut sqlx::SqliteConnection, owner: &str, id: &str, by: &Actor) -> Result<String> {
    let (round, mine): (String, bool) = match owner {
        "item" => {
            let row: Option<(String, Option<String>, String)> = sqlx::query_as("SELECT round_id, assignee_id, result FROM test_items WHERE id = ?").bind(id).fetch_optional(&mut *c).await?;
            let (round, who, result) = row.ok_or(Error::NotFound)?;
            (round, who.is_none_or(|w| w == by.id) && result != "known")
        }
        "defect" => {
            let row: Option<(String, String, Option<String>)> = sqlx::query_as("SELECT round_id, reported_by_id, item_id FROM test_defects WHERE id = ?").bind(id).fetch_optional(&mut *c).await?;
            let (round, who, item) = row.ok_or(Error::NotFound)?;
            (round, who == by.id && item.is_none())
        }
        _ => return Err(Error::NotFound),
    };
    if !mine {
        return Err(Error::Forbidden);
    }
    if rounds::get(c, &round).await?.status != "testing" {
        return conflict("這一輪不在測試中，不能更動截圖");
    }
    Ok(round)
}

async fn record(pool: &SqlitePool, s: &Shot, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let round = owned(&mut tx, &s.owner, &s.owner_id, by).await?;
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM test_files WHERE owner_id = ?").bind(&s.owner_id).fetch_one(&mut *tx).await?;
    if n >= MAX_PER_OWNER {
        return invalid(format!("每一項最多 {MAX_PER_OWNER} 張截圖"));
    }
    insert(&mut tx, s).await?;
    rounds::touch(&mut tx, &round).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn insert(c: &mut sqlx::SqliteConnection, s: &Shot) -> Result<()> {
    sqlx::query("INSERT INTO test_files(id, owner, owner_id, name, mime, size, sha256, by_name, at) VALUES (?,?,?,?,?,?,?,?,?)")
        .bind(&s.id)
        .bind(&s.owner)
        .bind(&s.owner_id)
        .bind(&s.name)
        .bind(&s.mime)
        .bind(s.size)
        .bind(&s.sha256)
        .bind(&s.by_name)
        .bind(s.at)
        .execute(c)
        .await?;
    Ok(())
}

/// 送出前拿掉自己貼錯的截圖。
pub async fn remove(pool: &SqlitePool, root: &Path, id: &str, by: &Actor) -> Result<()> {
    let mut tx = begin(pool).await?;
    let s: Shot = sqlx::query_as("SELECT * FROM test_files WHERE id = ?").bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
    let round = owned(&mut tx, &s.owner, &s.owner_id, by).await?;
    sqlx::query("DELETE FROM test_files WHERE id = ?").bind(id).execute(&mut *tx).await?;
    rounds::touch(&mut tx, &round).await?;
    tx.commit().await?;
    let _ = tokio::fs::remove_file(path(root, id)).await;
    Ok(())
}

/// 一張截圖與它所屬的專案（檢查權限用）。
pub async fn find(pool: &SqlitePool, id: &str) -> Result<(Shot, String)> {
    let s: Shot = sqlx::query_as("SELECT * FROM test_files WHERE id = ?").bind(id).fetch_optional(pool).await?.ok_or(Error::NotFound)?;
    let pid: Option<String> = sqlx::query_scalar("SELECT r.project_id FROM test_items i JOIN test_rounds r ON r.id = i.round_id WHERE i.id = ?1 UNION ALL SELECT project_id FROM test_defects WHERE id = ?1 UNION ALL SELECT project_id FROM test_rounds WHERE id = ?1").bind(&s.owner_id).fetch_optional(pool).await?;
    Ok((s, pid.ok_or(Error::NotFound)?))
}

fn group(list: Vec<Shot>) -> HashMap<String, Vec<Shot>> {
    let mut out: HashMap<String, Vec<Shot>> = HashMap::new();
    for s in list {
        out.entry(s.owner_id.clone()).or_default().push(s);
    }
    out
}

pub(crate) async fn of_round(pool: &SqlitePool, round: &str) -> Result<HashMap<String, Vec<Shot>>> {
    Ok(group(sqlx::query_as("SELECT f.* FROM test_files f JOIN test_items i ON i.id = f.owner_id WHERE i.round_id = ? ORDER BY f.at, f.id").bind(round).fetch_all(pool).await?))
}

/// 專案所有缺陷的截圖：直接附在缺陷上的，和附在對應項目上的。
pub(crate) async fn of_defects(pool: &SqlitePool, pid: &str) -> Result<HashMap<String, Vec<Shot>>> {
    Ok(group(sqlx::query_as("SELECT * FROM test_files WHERE owner_id IN (SELECT id FROM test_defects WHERE project_id = ?1 UNION SELECT item_id FROM test_defects WHERE project_id = ?1) ORDER BY at, id").bind(pid).fetch_all(pool).await?))
}

/// 一個缺陷的截圖：回報時附的，以及測試那一項時附的。
pub async fn of_defect(pool: &SqlitePool, id: &str) -> Result<Vec<Shot>> {
    Ok(sqlx::query_as("SELECT * FROM test_files WHERE owner_id = ?1 OR owner_id = (SELECT item_id FROM test_defects WHERE id = ?1) ORDER BY at, id").bind(id).fetch_all(pool).await?)
}

pub(crate) async fn of_owner(c: &mut sqlx::SqliteConnection, id: &str) -> Result<Vec<Shot>> {
    Ok(sqlx::query_as("SELECT * FROM test_files WHERE owner_id = ? ORDER BY at, id").bind(id).fetch_all(c).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        // 左半紅、右半藍：看得出有沒有轉。
        let img = image::RgbImage::from_fn(w, h, |x, _| if x < w / 2 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) });
        img.write_to(&mut out, ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    /// 在 JPEG 開頭插入 EXIF：方向 6（要順時針轉 90 度），外加一段假的位置文字。
    fn with_exif(j: &[u8]) -> Vec<u8> {
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        exif.extend(b"GPS-SECRET");
        let mut out = j[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend(((exif.len() + 2) as u16).to_be_bytes());
        out.extend(exif);
        out.extend(&j[2..]);
        out
    }

    #[test]
    fn photos_are_turned_upright_and_lose_their_metadata() {
        let (out, mime) = normalize(&with_exif(&jpeg(40, 20))).unwrap();
        assert_eq!(mime, "image/jpeg");
        assert!(!out.windows(10).any(|w| w == b"GPS-SECRET") && !out.windows(4).any(|w| w == b"Exif"));
        let img = image::load_from_memory(&out).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (20, 40));
        assert!(img.get_pixel(10, 3)[0] > 200 && img.get_pixel(10, 36)[2] > 200, "原本的左邊轉到上面");
    }

    #[test]
    fn huge_pictures_are_shrunk_and_fake_ones_refused() {
        let (out, _) = normalize(&jpeg(4800, 1200)).unwrap();
        assert_eq!(image::load_from_memory(&out).unwrap().to_rgb8().dimensions(), (2400, 600));
        assert!(normalize(b"<html>").is_err());
        assert!(normalize(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3]).is_err(), "只有開頭像圖片");
        assert!(normalize(b"GIF89a....").is_err());
        assert!(normalize(&vec![0; MAX_BYTES + 1]).is_err());
    }
}
