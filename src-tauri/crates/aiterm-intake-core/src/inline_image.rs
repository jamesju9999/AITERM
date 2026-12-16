//! 把圖片處理成 Teams 訊息裡能直接顯示的大小與格式（data URI）。
//! Teams 的限制：1024×1024、1 MB、PNG／JPEG／靜態 GIF；超過時 API 可能照收但畫不出來，所以送出前自己檢查。
use base64::Engine;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::io::Cursor;

pub const MAX_SIDE: u32 = 1024;
/// data URI 的長度上限（base64 後；原始約 750 KB）。官方沒說 1 MB 是編碼前還是後，取保守的。
pub const MAX_CHARS: usize = 1_000_000;
/// Teams 回 413 時改用的上限：讓整則訊息落在 80 KB 以內（官方對 base64 算不算進訊息大小說法不一）。
pub const SMALL_CHARS: usize = 70_000;
/// 解碼前先擋掉的像素總數（避免惡意圖片耗盡記憶體）。
pub const MAX_PIXELS: u64 = 50_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inline {
    pub mime: &'static str,
    pub data_url: String,
    /// 縮小過或轉過格式：頻道裡要另外附原檔。
    pub transformed: bool,
}

fn uri(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, String> {
    ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| format!("圖片讀不出來：{e}"))
}

/// 檢查格式與像素數（不解碼）；回傳 MIME 與尺寸。
fn inspect(bytes: &[u8]) -> Result<(&'static str, u32, u32), String> {
    let (mime, _) = crate::attach::sniff(bytes).ok_or("不是支援的圖片（PNG／JPEG／GIF／WebP）")?;
    let (w, h) = reader(bytes)?.into_dimensions().map_err(|e| format!("圖片讀不出來：{e}"))?;
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("圖片太大（{w}×{h}）"));
    }
    Ok((mime, w, h))
}

/// 解碼並套用 EXIF 方向（手機照片的方向寫在 EXIF，重新編碼後會遺失）；另回傳有沒有透明的像素。
fn decode(bytes: &[u8]) -> Result<(DynamicImage, bool), String> {
    let bad = |e: image::ImageError| format!("圖片讀不出來：{e}");
    let mut r = reader(bytes)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 8);
    r.limits(limits);
    let mut dec = r.into_decoder().map_err(bad)?;
    let orientation = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(bad)?;
    img.apply_orientation(orientation);
    let transparent = img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p[3] < 255);
    Ok((img, transparent))
}

/// 由大到小試，直到 `fits` 接受。
fn shrink<T>(bytes: &[u8], sides: &[u32], fits: impl Fn(&'static str, Vec<u8>) -> Option<T>) -> Result<T, String> {
    let (img, transparent) = decode(bytes)?;
    for &side in sides {
        let small = if img.width() > side || img.height() > side { img.resize(side, side, image::imageops::FilterType::Lanczos3) } else { img.clone() };
        for (m, data) in encodings(&small, transparent) {
            if let Some(t) = fits(m, data?) {
                return Ok(t);
            }
        }
    }
    Err("圖片縮小後仍然太大".into())
}

/// 一律重新編碼成 PNG（有透明度）或 JPEG：照片內嵌的拍攝位置、裝置等資訊不會留下。會花 CPU。
pub fn reencode(bytes: &[u8], max_side: u32, max_bytes: usize) -> Result<(&'static str, Vec<u8>), String> {
    inspect(bytes)?;
    let sides: Vec<u32> = [max_side, 2048, 1024, 768, 512].into_iter().filter(|s| *s <= max_side).collect();
    shrink(bytes, &sides, |m, d| (d.len() <= max_bytes).then_some((m, d)))
}

/// 處理成 `max_chars` 以內的 data URI。會花 CPU，非同步環境請放進 `spawn_blocking`。
pub fn prepare(bytes: &[u8], max_chars: usize) -> Result<Inline, String> {
    let (mime, w, h) = inspect(bytes)?;
    let animated = mime == "image/gif" && image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).is_ok_and(|d| d.into_frames().take(2).filter(|f| f.is_ok()).count() > 1);
    if w <= MAX_SIDE && h <= MAX_SIDE && mime != "image/webp" && !animated {
        let u = uri(mime, bytes);
        if u.len() <= max_chars {
            return Ok(Inline { mime, data_url: u, transformed: false });
        }
    }
    shrink(bytes, &[MAX_SIDE, 768, 512, 320, 200], |m, d| {
        let u = uri(m, &d);
        (u.len() <= max_chars).then_some(Inline { mime: m, data_url: u, transformed: true })
    })
}

/// 依序嘗試的編碼：有透明度只用 PNG，其他用 JPEG（由好到差）。
fn encodings(img: &DynamicImage, transparent: bool) -> Vec<(&'static str, Result<Vec<u8>, String>)> {
    let err = |e: image::ImageError| format!("圖片轉檔失敗：{e}");
    if transparent {
        let mut out = Cursor::new(Vec::new());
        let r = DynamicImage::from(img.to_rgba8()).write_to(&mut out, ImageFormat::Png).map_err(err).map(|_| out.into_inner());
        return vec![("image/png", r)];
    }
    let rgb = img.to_rgb8();
    [85u8, 65, 40]
        .into_iter()
        .map(|q| {
            let mut out = Vec::new();
            ("image/jpeg", image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q).encode_image(&rgb).map_err(err).map(|_| out))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn enc(img: &DynamicImage, f: ImageFormat) -> Vec<u8> {
        let mut o = Cursor::new(Vec::new());
        img.write_to(&mut o, f).unwrap();
        o.into_inner()
    }
    /// 雜訊圖：壓不小，才測得到大小上限。
    fn noise(w: u32, h: u32, alpha: u8) -> DynamicImage {
        let mut x = 12345u32;
        DynamicImage::ImageRgba8(RgbaImage::from_fn(w, h, |_, _| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let b = x.to_be_bytes();
            Rgba([b[0], b[1], b[2], alpha])
        }))
    }
    fn decoded(i: &Inline) -> DynamicImage {
        let b64 = i.data_url.split_once(";base64,").unwrap().1;
        image::load_from_memory(&base64::engine::general_purpose::STANDARD.decode(b64).unwrap()).unwrap()
    }

    #[test]
    fn a_small_picture_is_sent_exactly_as_it_is() {
        for (f, m) in [(ImageFormat::Png, "image/png"), (ImageFormat::Gif, "image/gif")] {
            let b = enc(&noise(40, 20, 255), f);
            assert_eq!(prepare(&b, MAX_CHARS).unwrap(), Inline { mime: m, data_url: uri(m, &b), transformed: false });
        }
    }

    #[test]
    fn a_big_picture_is_shrunk_within_both_limits_keeping_its_shape() {
        let b = enc(&noise(2000, 1000, 255), ImageFormat::Png);
        let i = prepare(&b, MAX_CHARS).unwrap();
        assert!(i.transformed && i.mime == "image/jpeg" && i.data_url.len() <= MAX_CHARS);
        let d = decoded(&i);
        assert!(d.width() <= MAX_SIDE && d.width() == d.height() * 2, "{}x{}", d.width(), d.height());
        assert!(prepare(&b, SMALL_CHARS).unwrap().data_url.len() <= SMALL_CHARS);
    }

    #[test]
    fn webp_is_converted_and_transparency_survives() {
        let b = enc(&noise(30, 30, 100), ImageFormat::WebP);
        let i = prepare(&b, MAX_CHARS).unwrap();
        assert!(i.transformed && i.mime == "image/png");
        assert_eq!(decoded(&i).to_rgba8().get_pixel(0, 0)[3], 100);
    }

    #[test]
    fn an_animated_gif_becomes_a_still_picture() {
        let mut out = Vec::new();
        {
            let mut e = image::codecs::gif::GifEncoder::new(&mut out);
            for a in [0u8, 200] {
                e.encode_frame(image::Frame::new(RgbaImage::from_pixel(10, 10, Rgba([a, 0, 0, 255])))).unwrap();
            }
        }
        let i = prepare(&out, MAX_CHARS).unwrap();
        assert!(i.transformed && i.mime != "image/gif");
    }

    #[test]
    fn huge_dimensions_and_non_pictures_are_refused_before_decoding() {
        assert!(prepare(b"hello", MAX_CHARS).unwrap_err().contains("不是支援"));
        // 只改 PNG 檔頭的寬高，並重算檔頭的 CRC：要確定是被像素上限擋下，不是因為檔案壞掉。
        let mut b = enc(&noise(2, 2, 255), ImageFormat::Png);
        b[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        b[20..24].copy_from_slice(&60_000u32.to_be_bytes());
        let mut crc = !0u32;
        for x in &b[12..29] {
            crc ^= u32::from(*x);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        b[29..33].copy_from_slice(&(!crc).to_be_bytes());
        assert!(prepare(&b, MAX_CHARS).unwrap_err().contains("圖片太大"));
    }

    /// 手機照片：EXIF 帶方向與拍攝位置。重新編碼後方向要對、其餘資訊不能留下。
    #[test]
    fn reencoding_drops_the_embedded_location_but_keeps_the_picture_upright() {
        let mut jpg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 90).encode_image(&noise(60, 20, 255).to_rgb8()).unwrap();
        // 最小的 EXIF：方向＝6（順時針 90 度），後面夾一段假的位置文字。
        let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        tiff.extend(b"GPS-25.0330N-121.5654E");
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let mut with = jpg[..2].to_vec();
        with.extend([0xFF, 0xE1]);
        with.extend(((app1.len() + 2) as u16).to_be_bytes());
        with.extend(&app1);
        with.extend(&jpg[2..]);
        assert!(with.windows(4).any(|w| w == b"GPS-"));
        let (mime, out) = reencode(&with, 4096, 10_000_000).unwrap();
        assert_eq!(mime, "image/jpeg");
        assert!(!out.windows(4).any(|w| w == b"GPS-" || w == b"Exif"));
        let d = image::load_from_memory(&out).unwrap();
        assert_eq!((d.width(), d.height()), (20, 60), "方向要轉正");
    }

    #[test]
    fn reencoding_respects_the_side_and_size_limits() {
        let b = enc(&noise(1500, 900, 255), ImageFormat::Png);
        let (_, out) = reencode(&b, 1024, 1_000_000).unwrap();
        assert!(out.len() <= 1_000_000 && image::load_from_memory(&out).unwrap().width() <= 1024);
    }
}
