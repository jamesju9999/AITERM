//! Teams 應用程式安裝包：`manifest.json`＋`outline.png`（32x32 透明底白框）＋`color.png`（192x192）的 zip。
//! 預設圖示是 AITerm 的 App 圖示，可由呼叫端換成自訂 PNG。
//! 自架 Bot 要有這個包才能被使用者在 Teams 找到（自己上傳或交給管理員）。圖示由程式產生，不依賴外部檔案。
//! 欄位與長度限制見 docs/superpowers/specs/teams-bot-protocol-notes.md「manifest 與安裝」；manifestVersion 1.25＋頂層 `supportsChannelFeatures: "tier1"` 已於 2026-12-03 實機上傳成功（1.16 被 Teams 桌面版拒絕）。

pub const MANIFEST_VERSION: &str = "1.25";
pub const ACCENT_COLOR: &str = "#4F6BED";
pub const NAME_SHORT_MAX: usize = 30;
pub const NAME_FULL_MAX: usize = 100;
pub const DESCRIPTION_SHORT_MAX: usize = 80;
pub const DESCRIPTION_FULL_MAX: usize = 4000;
/// AITerm 的 App 圖示（256x256，取自 src-tauri/icons/128x128@2x.png）。
const DEFAULT_ICON: &[u8] = include_bytes!("../assets/teams-default-icon.png");
pub const ICON_MAX_BYTES: usize = 2_000_000;
pub const ICON_MIN_SIDE: u32 = 32;
pub const DEFAULT_NAME: &str = "AITerm 問題收集";
pub const DEFAULT_DESCRIPTION: &str = "在頻道 @我 或私訊我提出問題，AITerm 會整理並回覆。";

/// 產生安裝包。`app_id` 必須是 GUID（Bot 的 App ID，同時當 manifest 的 `id` 與 `botId`）。
/// 名稱與說明超過 Teams 的長度上限時截斷；空白時用預設值。
/// `icon`：自訂圖示（PNG，至少 32x32）；沒給就用預設的純色圖。
pub fn build_package(app_id: &str, name_short: &str, name_full: &str, description: &str, icon: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let id = app_id.trim().to_lowercase();
    if !crate::rules::is_guid(&id) {
        return Err("Bot 的 App ID 必須是 GUID（例如 0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0）".into());
    }
    let or = |s: &str, d: &str| if s.trim().is_empty() { d.to_string() } else { s.trim().to_string() };
    let short = or(name_short, DEFAULT_NAME);
    let full = or(name_full, &short);
    let desc = or(description, DEFAULT_DESCRIPTION);
    let manifest = serde_json::json!({
        "$schema": format!("https://developer.microsoft.com/en-us/json-schemas/teams/v{MANIFEST_VERSION}/MicrosoftTeams.schema.json"),
        "manifestVersion": MANIFEST_VERSION,
        "version": package_version(),
        "id": id,
        "developer": {
            "name": "AITerm",
            "websiteUrl": "https://example.com/aiterm",
            "privacyUrl": "https://example.com/aiterm/privacy",
            "termsOfUseUrl": "https://example.com/aiterm/terms"
        },
        "name": { "short": cut(&short, NAME_SHORT_MAX), "full": cut(&full, NAME_FULL_MAX) },
        "description": { "short": cut(&desc, DESCRIPTION_SHORT_MAX), "full": cut(&desc, DESCRIPTION_FULL_MAX) },
        "icons": { "outline": "outline.png", "color": "color.png" },
        "accentColor": ACCENT_COLOR,
        "supportsChannelFeatures": "tier1",
        "bots": [{ "botId": id, "scopes": ["personal", "team", "groupChat"], "supportsFiles": false, "isNotificationOnly": false }],
        "permissions": ["identity", "messageTeamMembers"],
        "validDomains": []
    });
    let (outline, color) = match icon {
        Some(bytes) => custom_icons(bytes)?,
        // 預設：AITerm 的 App 圖示當彩色圖；外框圖示取圖中偏亮的圖樣（大腦與資料庫）當白色剪影，
        // 深色底變透明——Teams 左側欄顯示的就是這張，用空白框會看不出是什麼。
        None => (brightness_outline(&decode_png(DEFAULT_ICON)?)?, custom_icons(DEFAULT_ICON)?.1),
    };
    let json = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let files: [(&str, Vec<u8>); 3] = [("manifest.json", json), ("outline.png", outline), ("color.png", color)];
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        z.start_file(name, opts).map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut z, &bytes).map_err(|e| e.to_string())?;
    }
    Ok(z.finish().map_err(|e| e.to_string())?.into_inner())
}

/// 每次產生都比上一次大（`1.0.<epoch 分鐘>`）：Teams 用「更新」覆蓋已上傳的同 id 應用程式時，要求版本號變大。
fn package_version() -> String {
    let mins = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 60).unwrap_or(0);
    format!("1.0.{mins}")
}

struct Rgba {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

/// 解 PNG 成 RGBA8（調色盤／灰階／16 位元都展開）。
fn decode_png(bytes: &[u8]) -> Result<Rgba, String> {
    if bytes.len() > ICON_MAX_BYTES {
        return Err(format!("圖示檔太大（上限 {} MB）", ICON_MAX_BYTES / 1_000_000));
    }
    let bad = || "圖示必須是 PNG 圖檔".to_string();
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().map_err(|_| bad())?;
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).map_err(|_| bad())?;
    let (w, h) = (info.width, info.height);
    let data = &buf[..info.buffer_size()];
    let px: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => data.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err(bad()),
    };
    if w < ICON_MIN_SIDE || h < ICON_MIN_SIDE {
        return Err(format!("圖示至少要 {ICON_MIN_SIDE}x{ICON_MIN_SIDE} 像素（目前 {w}x{h}）"));
    }
    Ok(Rgba { w, h, px })
}

/// 置中裁成正方形後縮成 n×n（區塊平均、依透明度加權，縮小不會有鋸齒；放大則取最近點）。
fn square_resize(src: &Rgba, n: u32) -> Vec<u8> {
    let s = src.w.min(src.h);
    let (ox, oy) = ((src.w - s) / 2, (src.h - s) / 2);
    let span = |d: u32| {
        let a = (d as u64 * s as u64 / n as u64) as u32;
        let b = (((d + 1) as u64 * s as u64).div_ceil(n as u64) as u32).max(a + 1).min(s);
        (a, b)
    };
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for dy in 0..n {
        let (y0, y1) = span(dy);
        for dx in 0..n {
            let (x0, x1) = span(dx);
            let (mut r, mut g, mut b, mut a, mut cnt) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (((oy + y) * src.w + ox + x) * 4) as usize;
                    let al = src.px[i + 3] as u64;
                    r += src.px[i] as u64 * al;
                    g += src.px[i + 1] as u64 * al;
                    b += src.px[i + 2] as u64 * al;
                    a += al;
                    cnt += 1;
                }
            }
            if a == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                out.extend_from_slice(&[(r / a) as u8, (g / a) as u8, (b / a) as u8, (a / cnt) as u8]);
            }
        }
    }
    out
}

/// 自訂圖示 → (outline 32x32, color 192x192)。
/// 彩色圖放進 color；outline 只能白＋透明，圖有透明區就取不透明處當白色剪影，整張不透明（剪影會變白方塊）則維持預設白框。
fn custom_icons(bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let src = decode_png(bytes)?;
    let color = encode_png(192, 192, &square_resize(&src, 192))?;
    let small = square_resize(&src, 32);
    let has_transparency = small.chunks(4).any(|p| p[3] < 250);
    let outline = if has_transparency {
        let px: Vec<u8> = small.chunks(4).flat_map(|p| [255, 255, 255, p[3]]).collect();
        encode_png(32, 32, &px)?
    } else {
        outline_png()?
    };
    Ok((outline, color))
}

/// 依亮度做白色剪影：亮的留下、深色底透明（只用在內建的 AITerm 圖示；任意自訂圖示的亮暗不可預期）。
fn brightness_outline(src: &Rgba) -> Result<Vec<u8>, String> {
    const LO: f32 = 90.0;
    const HI: f32 = 165.0;
    const BIG: u32 = 128;
    // 先在大圖上做剪影，量出圖形範圍，裁成正方形放大填滿，左側欄才不會顯得太小。
    let big = square_resize(src, BIG);
    let px: Vec<u8> = big
        .chunks(4)
        .flat_map(|p| {
            let lum = 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
            let t = ((lum - LO) / (HI - LO)).clamp(0.0, 1.0);
            [255, 255, 255, (p[3] as f32 * t).round() as u8]
        })
        .collect();
    let (mut x0, mut y0, mut x1, mut y1) = (BIG, BIG, 0, 0);
    for y in 0..BIG {
        for x in 0..BIG {
            if px[((y * BIG + x) * 4 + 3) as usize] > 60 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return encode_png(32, 32, &square_resize(&Rgba { w: BIG, h: BIG, px }, 32));
    }
    let side = ((x1 - x0).max(y1 - y0) + 4).min(BIG);
    let cx = ((x0 + x1) / 2).saturating_sub(side / 2).min(BIG - side);
    let cy = ((y0 + y1) / 2).saturating_sub(side / 2).min(BIG - side);
    let mut crop = Vec::with_capacity((side * side * 4) as usize);
    for y in cy..cy + side {
        let i = ((y * BIG + cx) * 4) as usize;
        crop.extend_from_slice(&px[i..i + (side * 4) as usize]);
    }
    encode_png(32, 32, &square_resize(&Rgba { w: side, h: side, px: crop }, 32))
}

fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// RGBA 像素 → PNG。
fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())?;
    wr.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// 32x32：透明底、2px 白色外框（Teams 規定 outline 只能白色＋透明）。
fn outline_png() -> Result<Vec<u8>, String> {
    const N: u32 = 32;
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let edge = x < 2 || y < 2 || x >= N - 2 || y >= N - 2;
            px.extend_from_slice(if edge { &[255, 255, 255, 255] } else { &[0, 0, 0, 0] });
        }
    }
    encode_png(N, N, &px)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    const APP: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";

    fn unzip(bytes: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut z = zip::ZipArchive::new(Cursor::new(bytes)).expect("是合法的 zip");
        let mut out = std::collections::BTreeMap::new();
        for i in 0..z.len() {
            let mut f = z.by_index(i).unwrap();
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).unwrap();
            out.insert(f.name().to_string(), buf);
        }
        out
    }
    fn png_info(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut r = png::Decoder::new(Cursor::new(bytes)).read_info().expect("是合法的 PNG");
        let mut buf = vec![0; r.output_buffer_size()];
        let info = r.next_frame(&mut buf).unwrap();
        buf.truncate(info.buffer_size());
        (info.width, info.height, buf)
    }
    fn manifest(bytes: &[u8]) -> serde_json::Value {
        serde_json::from_slice(&unzip(bytes)["manifest.json"]).unwrap()
    }

    #[test]
    fn the_package_has_the_manifest_and_both_icons_at_the_root() {
        let files = unzip(&build_package(APP, "客服小幫手", "範例科技客服小幫手", "問問題", None).unwrap());
        assert_eq!(files.keys().cloned().collect::<Vec<_>>(), vec!["color.png", "manifest.json", "outline.png"]);
    }

    /// 2026-12-03 實機：Teams 桌面版對 manifest 1.16 回「無法解析應用程式清單」，
    /// 真正的訊息是要求宣告 `supportsChannelFeatures=tier1`；該欄位從 1.25 起才有（頂層）。1.25＋tier1 實機上傳成功。
    #[test]
    fn the_manifest_is_the_version_teams_accepted_and_declares_channel_features() {
        assert_eq!(MANIFEST_VERSION, "1.25");
        let m = manifest(&build_package(APP, "客服小幫手", "範例科技客服小幫手", "問問題", None).unwrap());
        assert_eq!(m["manifestVersion"], "1.25");
        assert!(m["$schema"].as_str().unwrap().contains("/v1.25/"));
        assert_eq!(m["supportsChannelFeatures"], "tier1", "頂層欄位，不在 bots[] 裡");
        assert!(m["bots"][0].get("supportsChannelFeatures").is_none());
    }

    #[test]
    fn the_manifest_names_the_bot_and_its_scopes() {
        let m = manifest(&build_package(&APP.to_uppercase(), "客服小幫手", "範例科技客服小幫手", "問問題", None).unwrap());
        assert_eq!(m["manifestVersion"], MANIFEST_VERSION);
        let v = m["version"].as_str().unwrap();
        let patch: u64 = v.strip_prefix("1.0.").expect("1.0.<n>").parse().expect("數字");
        assert!(patch > 29_000_000, "用時間遞增，才能用「更新」覆蓋舊版：{v}");
        assert_eq!(m["id"], APP, "GUID 一律小寫");
        assert_eq!(m["bots"][0]["botId"], APP);
        assert_eq!(m["bots"][0]["scopes"], serde_json::json!(["personal", "team", "groupChat"]));
        assert_eq!((m["name"]["short"].as_str(), m["name"]["full"].as_str()), (Some("客服小幫手"), Some("範例科技客服小幫手")));
        assert_eq!((m["description"]["short"].as_str(), m["description"]["full"].as_str()), (Some("問問題"), Some("問問題")));
        assert_eq!((m["icons"]["outline"].as_str(), m["icons"]["color"].as_str()), (Some("outline.png"), Some("color.png")));
        assert_eq!(m["accentColor"], ACCENT_COLOR);
        let dev = &m["developer"];
        assert!(dev["name"].as_str().unwrap().chars().count() <= 32);
        for k in ["websiteUrl", "privacyUrl", "termsOfUseUrl"] {
            assert!(dev[k].as_str().unwrap().starts_with("https://"), "{k}");
        }
    }

    #[test]
    fn the_icons_have_the_sizes_teams_requires() {
        let files = unzip(&build_package(APP, "", "", "", None).unwrap());
        let (w, h, outline) = png_info(&files["outline.png"]);
        assert_eq!((w, h), (32, 32));
        // Teams 規定外框圖示只能是白色與透明（剪影的形狀由另一個測試檢查）。
        assert!(outline.chunks(4).all(|p| p[3] == 0 || p[..3] == [255, 255, 255]));
        let (w, h, color) = png_info(&files["color.png"]);
        assert_eq!((w, h), (192, 192));
        // 預設是 AITerm 的 App 圖示：不是純色，而且圓角外是透明的。
        let distinct: std::collections::HashSet<[u8; 4]> = color.chunks(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
        assert!(distinct.len() > 50, "有圖樣，不是純色");
        assert_eq!(color[3], 0, "左上角（圓角外）透明");
        let mid = ((96 * 192 + 96) * 4 + 3) as usize;
        assert_eq!(color[mid], 255, "中央不透明");
    }

    #[test]
    fn names_and_descriptions_are_cut_to_teams_limits_and_blank_ones_get_defaults() {
        let long = "長".repeat(5000);
        let m = manifest(&build_package(APP, &long, &long, &long, None).unwrap());
        assert_eq!(m["name"]["short"].as_str().unwrap().chars().count(), NAME_SHORT_MAX);
        assert_eq!(m["name"]["full"].as_str().unwrap().chars().count(), NAME_FULL_MAX);
        assert_eq!(m["description"]["short"].as_str().unwrap().chars().count(), DESCRIPTION_SHORT_MAX);
        assert_eq!(m["description"]["full"].as_str().unwrap().chars().count(), DESCRIPTION_FULL_MAX);
        let m = manifest(&build_package(APP, "  ", "", " ", None).unwrap());
        assert_eq!((m["name"]["short"].as_str(), m["name"]["full"].as_str()), (Some(DEFAULT_NAME), Some(DEFAULT_NAME)));
        assert_eq!(m["description"]["short"], DEFAULT_DESCRIPTION);
        let m = manifest(&build_package(APP, "短名", "", "", None).unwrap());
        assert_eq!(m["name"]["full"], "短名", "沒給全名就用短名");
    }


    // ---- 自訂圖示 ----

    fn make_png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut px = Vec::new();
        for y in 0..h {
            for x in 0..w {
                px.extend_from_slice(&f(x, y));
            }
        }
        encode_png(w, h, &px).unwrap()
    }
    fn pixel(png: &[u8], x: u32, y: u32) -> [u8; 4] {
        let (w, _, buf) = png_info(png);
        let i = ((y * w + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn a_custom_icon_becomes_color_png_cropped_to_a_square_and_scaled_to_192() {
        // 400x300：左半紅、右半藍。置中裁成 300x300（x 50..350），紅藍分界仍在中間。
        let icon = make_png(400, 300, |x, _| if x < 200 { [255, 0, 0, 255] } else { [0, 0, 255, 255] });
        let files = unzip(&build_package(APP, "", "", "", Some(&icon)).unwrap());
        let (w, h, _) = png_info(&files["color.png"]);
        assert_eq!((w, h), (192, 192));
        assert_eq!(pixel(&files["color.png"], 10, 96), [255, 0, 0, 255]);
        assert_eq!(pixel(&files["color.png"], 181, 96), [0, 0, 255, 255]);
    }

    #[test]
    fn a_transparent_icon_gives_a_white_silhouette_outline() {
        // 64x64：只有中央 32x32 不透明（綠）。外框圖示只能是白＋透明，形狀取自不透明處。
        let icon = make_png(64, 64, |x, y| if (16..48).contains(&x) && (16..48).contains(&y) { [0, 200, 0, 255] } else { [0, 0, 0, 0] });
        let files = unzip(&build_package(APP, "", "", "", Some(&icon)).unwrap());
        let o = &files["outline.png"];
        assert_eq!(png_info(o).0, 32);
        assert_eq!(pixel(o, 16, 16), [255, 255, 255, 255], "中央：白、不透明");
        assert_eq!(pixel(o, 1, 1)[3], 0, "角落：透明");
        assert_eq!(pixel(&files["color.png"], 96, 96), [0, 200, 0, 255]);
    }

    #[test]
    fn an_opaque_icon_keeps_the_default_outline_frame() {
        // 整張不透明的圖直接當剪影會變成一整塊白方塊，所以外框圖示維持預設的白框。
        let icon = make_png(100, 100, |_, _| [10, 20, 30, 255]);
        let files = unzip(&build_package(APP, "", "", "", Some(&icon)).unwrap());
        assert_eq!(files["outline.png"], outline_png().unwrap());
    }

    #[test]
    fn the_default_outline_is_a_white_silhouette_of_the_aiterm_icon_not_an_empty_frame() {
        let files = unzip(&build_package(APP, "", "", "", None).unwrap());
        let o = &files["outline.png"];
        assert_ne!(o, &outline_png().unwrap(), "不是空白框");
        let (w, h, buf) = png_info(o);
        assert_eq!((w, h), (32, 32));
        assert!(buf.chunks(4).all(|p| p[3] == 0 || p[..3] == [255, 255, 255]), "只有白色與透明");
        let lit = buf.chunks(4).filter(|p| p[3] > 128).count();
        assert!((40..=500).contains(&lit), "有圖樣但不是一整塊：{lit}");
        assert_eq!(pixel(o, 0, 0)[3], 0, "圓角外透明");
        assert!(pixel(o, 16, 9)[3] > 128, "上方大腦處是亮的");
    }

    #[test]
    fn a_bad_icon_is_refused_with_a_reason() {
        let e = build_package(APP, "", "", "", Some(b"GIF89a-not-a-png")).unwrap_err();
        assert!(e.contains("PNG"), "{e}");
        let big = vec![0u8; ICON_MAX_BYTES + 1];
        assert!(build_package(APP, "", "", "", Some(&big)).unwrap_err().contains("太大"));
        let tall = make_png(8, 8, |_, _| [0, 0, 0, 255]);
        assert!(build_package(APP, "", "", "", Some(&tall)).is_err(), "小於 32x32 的圖放大會糊，直接拒絕");
    }

    #[test]
    fn the_app_id_must_be_a_guid() {
        for bad in ["", "app-1", "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f"] {
            assert!(build_package(bad, "a", "a", "a", None).is_err(), "{bad}");
        }
    }
}
