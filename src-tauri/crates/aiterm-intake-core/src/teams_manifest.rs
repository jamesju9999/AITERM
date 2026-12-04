//! Teams 應用程式安裝包：`manifest.json`＋`outline.png`（32x32 透明底白框）＋`color.png`（192x192 純色）的 zip。
//! 自架 Bot 要有這個包才能被使用者在 Teams 找到（自己上傳或交給管理員）。圖示由程式產生，不依賴外部檔案。
//! 欄位與長度限制見 docs/superpowers/specs/teams-bot-protocol-notes.md「manifest 與安裝」；manifestVersion 1.25＋頂層 `supportsChannelFeatures: "tier1"` 已於 2026-12-03 實機上傳成功（1.16 被 Teams 桌面版拒絕）。

pub const MANIFEST_VERSION: &str = "1.25";
pub const ACCENT_COLOR: &str = "#4F6BED";
pub const NAME_SHORT_MAX: usize = 30;
pub const NAME_FULL_MAX: usize = 100;
pub const DESCRIPTION_SHORT_MAX: usize = 80;
pub const DESCRIPTION_FULL_MAX: usize = 4000;
pub const DEFAULT_NAME: &str = "AITerm 問題收集";
pub const DEFAULT_DESCRIPTION: &str = "在頻道 @我 或私訊我提出問題，AITerm 會整理並回覆。";

/// 產生安裝包。`app_id` 必須是 GUID（Bot 的 App ID，同時當 manifest 的 `id` 與 `botId`）。
/// 名稱與說明超過 Teams 的長度上限時截斷；空白時用預設值。
pub fn build_package(app_id: &str, name_short: &str, name_full: &str, description: &str) -> Result<Vec<u8>, String> {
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
    let json = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let files: [(&str, Vec<u8>); 3] = [("manifest.json", json), ("outline.png", outline_png()?), ("color.png", color_png()?)];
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

/// 192x192 純色（accentColor）。
fn color_png() -> Result<Vec<u8>, String> {
    const N: u32 = 192;
    encode_png(N, N, &[0x4F, 0x6B, 0xED, 255].repeat((N * N) as usize))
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
        let files = unzip(&build_package(APP, "客服小幫手", "範例科技客服小幫手", "問問題").unwrap());
        assert_eq!(files.keys().cloned().collect::<Vec<_>>(), vec!["color.png", "manifest.json", "outline.png"]);
    }

    /// 2026-12-03 實機：Teams 桌面版對 manifest 1.16 回「無法解析應用程式清單」，
    /// 真正的訊息是要求宣告 `supportsChannelFeatures=tier1`；該欄位從 1.25 起才有（頂層）。1.25＋tier1 實機上傳成功。
    #[test]
    fn the_manifest_is_the_version_teams_accepted_and_declares_channel_features() {
        assert_eq!(MANIFEST_VERSION, "1.25");
        let m = manifest(&build_package(APP, "客服小幫手", "範例科技客服小幫手", "問問題").unwrap());
        assert_eq!(m["manifestVersion"], "1.25");
        assert!(m["$schema"].as_str().unwrap().contains("/v1.25/"));
        assert_eq!(m["supportsChannelFeatures"], "tier1", "頂層欄位，不在 bots[] 裡");
        assert!(m["bots"][0].get("supportsChannelFeatures").is_none());
    }

    #[test]
    fn the_manifest_names_the_bot_and_its_scopes() {
        let m = manifest(&build_package(&APP.to_uppercase(), "客服小幫手", "範例科技客服小幫手", "問問題").unwrap());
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
        let files = unzip(&build_package(APP, "", "", "").unwrap());
        let (w, h, outline) = png_info(&files["outline.png"]);
        assert_eq!((w, h), (32, 32));
        // RGBA：左上角是白框（不透明白），正中央透明
        assert_eq!(&outline[0..4], &[255, 255, 255, 255]);
        let center = ((16 * 32 + 16) * 4) as usize;
        assert_eq!(outline[center + 3], 0, "中央透明");
        let (w, h, color) = png_info(&files["color.png"]);
        assert_eq!((w, h), (192, 192));
        assert!(color.chunks(4).all(|p| p == [0x4F, 0x6B, 0xED, 255]), "純色");
    }

    #[test]
    fn names_and_descriptions_are_cut_to_teams_limits_and_blank_ones_get_defaults() {
        let long = "長".repeat(5000);
        let m = manifest(&build_package(APP, &long, &long, &long).unwrap());
        assert_eq!(m["name"]["short"].as_str().unwrap().chars().count(), NAME_SHORT_MAX);
        assert_eq!(m["name"]["full"].as_str().unwrap().chars().count(), NAME_FULL_MAX);
        assert_eq!(m["description"]["short"].as_str().unwrap().chars().count(), DESCRIPTION_SHORT_MAX);
        assert_eq!(m["description"]["full"].as_str().unwrap().chars().count(), DESCRIPTION_FULL_MAX);
        let m = manifest(&build_package(APP, "  ", "", " ").unwrap());
        assert_eq!((m["name"]["short"].as_str(), m["name"]["full"].as_str()), (Some(DEFAULT_NAME), Some(DEFAULT_NAME)));
        assert_eq!(m["description"]["short"], DEFAULT_DESCRIPTION);
        let m = manifest(&build_package(APP, "短名", "", "").unwrap());
        assert_eq!(m["name"]["full"], "短名", "沒給全名就用短名");
    }

    #[test]
    fn the_app_id_must_be_a_guid() {
        for bad in ["", "app-1", "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f"] {
            assert!(build_package(bad, "a", "a", "a").is_err(), "{bad}");
        }
    }
}
