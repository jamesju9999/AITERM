//! 轉檔前拿掉 Office 檔裡的隱藏內容：隱藏工作表、隱藏投影片、備忘稿。
//! 規格：`docs/superpowers/specs/2026-12-27-intake-office-copies-design.md`。
//!
//! 直接改寫 zip 裡的 XML，不在轉出的 md 上用文字比對：儲存格內容可以偽造標題。
//! 任何一步看不懂就回錯誤，呼叫端不可退回未過濾的內容。
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::ops::Range;

use anydoc::Format;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

/// 單一 XML 部件解壓縮後的上限（活頁簿與簡報的主檔、關聯檔、投影片都遠小於這個）。
const MAX_PART: u64 = 64 * 1024 * 1024;

type Zip<'a> = ZipArchive<Cursor<&'a [u8]>>;

/// 「共用」資料夾用：回傳可以安全轉換的內容。
/// 依**內容**判斷格式，不信副檔名（把 xls 改名成 doc 也擋得住）。
pub fn strip(bytes: &[u8], format: Format) -> Result<Vec<u8>, String> {
    match format {
        Format::Doc | Format::Docx | Format::Odt | Format::Rtf | Format::Epub => Ok(bytes.to_vec()),
        Format::Excel if bytes.starts_with(b"PK") => rewrite(bytes, Kind::Workbook),
        Format::Pptx => rewrite(bytes, Kind::Slides),
        _ => Err("舊格式無法確認有沒有隱藏內容，請另存成 xlsx 或 pptx".into()),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Workbook,
    Slides,
}

fn rewrite(bytes: &[u8], kind: Kind) -> Result<Vec<u8>, String> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("檔案損壞：{e}"))?;
    let names: Vec<String> = zip.file_names().map(str::to_string).collect();
    if names.iter().any(|n| file_name(n) == "workbook.bin") {
        return Err("xlsb 格式無法確認有沒有隱藏內容，請另存成 xlsx".into());
    }
    let mut mains: HashSet<String> = names.iter().filter(|n| matches!(file_name(n).as_str(), "workbook.xml" | "presentation.xml")).cloned().collect();
    if names.iter().any(|n| n == "_rels/.rels") {
        let root = read_part(&mut zip, "_rels/.rels")?;
        mains.extend(relationships(&root)?.into_iter().filter(|r| r.kind.ends_with("/officeDocument")).map(|r| resolve("", &r.target)).filter(|t| names.contains(t)));
    }
    if mains.is_empty() {
        return Err("找不到文件的主要內容".into());
    }
    let mut changed: HashMap<String, Vec<u8>> = HashMap::new();
    for main in &mains {
        let xml = read_part(&mut zip, main)?;
        let cuts = match kind {
            Kind::Workbook => hidden_sheets(&xml)?,
            Kind::Slides => hidden_slides(&mut zip, &names, main, &xml)?,
        };
        changed.insert(main.clone(), cut(&xml, &cuts));
    }
    if kind == Kind::Slides {
        for n in names.iter().filter(|n| n.ends_with(".rels")) {
            let xml = read_part(&mut zip, n)?;
            let cuts: Vec<Range<usize>> = relationships(&xml)?.into_iter().filter(|r| r.kind.ends_with("/notesSlide")).map(|r| r.span).collect();
            if !cuts.is_empty() {
                changed.insert(n.clone(), cut(&xml, &cuts));
            }
        }
    }
    let mut out = ZipWriter::new(Cursor::new(Vec::with_capacity(bytes.len())));
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(|e| format!("檔案損壞：{e}"))?;
        let name = f.name().to_string();
        match changed.get(&name) {
            Some(xml) => {
                out.start_file(&name, SimpleFileOptions::default()).map_err(|e| e.to_string())?;
                out.write_all(xml).map_err(|e| e.to_string())?;
            }
            None => out.raw_copy_file(f).map_err(|e| e.to_string())?,
        }
    }
    Ok(out.finish().map_err(|e| e.to_string())?.into_inner())
}

fn file_name(part: &str) -> String {
    part.rsplit('/').next().unwrap_or(part).to_ascii_lowercase()
}

fn read_part(zip: &mut Zip<'_>, name: &str) -> Result<Vec<u8>, String> {
    let f = zip.by_name(name).map_err(|e| format!("讀不到 {name}：{e}"))?;
    let mut v = Vec::new();
    f.take(MAX_PART + 1).read_to_end(&mut v).map_err(|e| format!("讀不到 {name}：{e}"))?;
    if v.len() as u64 > MAX_PART {
        return Err(format!("{name} 太大"));
    }
    if std::str::from_utf8(&v).is_err() {
        return Err(format!("{name} 不是 UTF-8"));
    }
    Ok(v)
}

/// 開始標籤（含自我結束的）與它在原文裡的範圍；有內容的元素，範圍涵蓋到結束標籤。
struct Elem {
    attrs: Vec<(Vec<u8>, String)>,
    span: Range<usize>,
}

impl Elem {
    /// 屬性值；`name` 是沒有前綴的完整名稱。
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name.as_bytes()).map(|(_, v)| v.as_str())
    }
    /// 有前綴的屬性（例如 `r:id`），只看後半。
    fn prefixed(&self, local: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k.iter().position(|b| *b == b':').is_some_and(|i| &k[i + 1..] == local.as_bytes())).map(|(_, v)| v.as_str())
    }
}

fn elem(b: &BytesStart<'_>, span: Range<usize>) -> Result<Elem, String> {
    let mut attrs = Vec::new();
    for a in b.attributes() {
        let a = a.map_err(|e| format!("XML 格式錯誤：{e}"))?;
        let raw = std::str::from_utf8(&a.value).map_err(|e| e.to_string())?;
        let v = quick_xml::escape::unescape(raw).map_err(|e| format!("XML 格式錯誤：{e}"))?;
        attrs.push((a.key.as_ref().to_vec(), v.trim().to_string()));
    }
    Ok(Elem { attrs, span })
}

/// 找出所有叫 `wanted` 的元素；`wanted` 空字串＝只要根元素。
fn elements(xml: &[u8], wanted: &str) -> Result<Vec<Elem>, String> {
    let mut r = Reader::from_reader(xml);
    let mut out: Vec<Elem> = Vec::new();
    // 還沒結束的目標元素：(在 out 的位置, 深度)。
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut depth = 0usize;
    loop {
        let start = r.buffer_position() as usize;
        let ev = r.read_event().map_err(|e| format!("XML 格式錯誤：{e}"))?;
        let end = r.buffer_position() as usize;
        match ev {
            Event::Start(b) => {
                depth += 1;
                if wanted.is_empty() {
                    return Ok(vec![elem(&b, start..end)?]);
                }
                if b.local_name().as_ref() == wanted.as_bytes() {
                    out.push(elem(&b, start..end)?);
                    open.push((out.len() - 1, depth));
                }
            }
            Event::Empty(b) => {
                if wanted.is_empty() || b.local_name().as_ref() == wanted.as_bytes() {
                    out.push(elem(&b, start..end)?);
                    if wanted.is_empty() {
                        return Ok(out);
                    }
                }
            }
            Event::End(_) => {
                if let Some((i, d)) = open.last().copied() {
                    if d == depth {
                        out[i].span.end = end;
                        open.pop();
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

struct Rel {
    id: String,
    kind: String,
    target: String,
    span: Range<usize>,
}

fn relationships(xml: &[u8]) -> Result<Vec<Rel>, String> {
    let get = |e: &Elem, k: &str| e.attr(k).unwrap_or_default().to_string();
    Ok(elements(xml, "Relationship")?.into_iter().map(|e| Rel { id: get(&e, "Id"), kind: get(&e, "Type"), target: get(&e, "Target"), span: e.span.clone() }).collect())
}

fn hidden_sheets(xml: &[u8]) -> Result<Vec<Range<usize>>, String> {
    let sheets = elements(xml, "sheet")?;
    let total = sheets.len();
    // 除了明寫 visible（或沒寫）以外的狀態一律當成隱藏。
    let cuts: Vec<Range<usize>> = sheets.into_iter().filter(|s| s.attr("state").is_some_and(|v| v != "visible")).map(|s| s.span).collect();
    if total > 0 && cuts.len() == total {
        return Err("所有工作表都是隱藏的".into());
    }
    Ok(cuts)
}

fn hidden_slides(zip: &mut Zip<'_>, names: &[String], main: &str, xml: &[u8]) -> Result<Vec<Range<usize>>, String> {
    // 「章節」擴充清單裡也有 `p14:sldId`，但沒有 `r:id`；只看真正的投影片清單。
    let ids: Vec<Elem> = elements(xml, "sldId")?.into_iter().filter(|s| s.prefixed("id").is_some()).collect();
    let (dir, base) = main.rsplit_once('/').unwrap_or(("", main));
    let rels_name = if dir.is_empty() { format!("_rels/{base}.rels") } else { format!("{dir}/_rels/{base}.rels") };
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rels: HashMap<String, String> = relationships(&read_part(zip, &rels_name)?)?.into_iter().map(|r| (r.id, resolve(dir, &r.target))).collect();
    let mut cuts = Vec::new();
    for s in &ids {
        let Some(path) = s.prefixed("id").and_then(|id| rels.get(id)) else { return Err("投影片清單對不上".into()) };
        if !names.contains(path) {
            return Err(format!("找不到投影片 {path}"));
        }
        let slide = read_part(zip, path)?;
        let root = elements(&slide, "")?;
        if root.first().and_then(|r| r.attr("show")).is_some_and(|v| v == "0" || v == "false") {
            cuts.push(s.span.clone());
        }
    }
    if cuts.len() == ids.len() {
        return Err("所有投影片都是隱藏的".into());
    }
    Ok(cuts)
}

/// 關聯的目標換成 zip 裡的路徑（`/` 開頭是根目錄，`..` 往上一層）。
fn resolve(dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') { Vec::new() } else { dir.split('/').filter(|p| !p.is_empty()).collect() };
    for p in target.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

fn cut(xml: &[u8], spans: &[Range<usize>]) -> Vec<u8> {
    let mut spans = spans.to_vec();
    spans.sort_by_key(|s| s.start);
    let mut out = Vec::with_capacity(xml.len());
    let mut at = 0;
    for s in spans {
        if s.start >= at {
            out.extend_from_slice(&xml[at..s.start]);
            at = s.end;
        }
    }
    out.extend_from_slice(&xml[at..]);
    out
}

/// 測試用的 Office 檔產生器（`office_copies` 的測試也用）。
#[cfg(any(test, feature = "testkit"))]
pub mod samples {
    use super::*;
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const P: &str = "http://schemas.openxmlformats.org/package/2006";

    fn pack(parts: &[(String, String)]) -> Vec<u8> {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        for (n, x) in parts {
            z.start_file(n, SimpleFileOptions::default()).unwrap();
            z.write_all(x.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }
    fn types(overrides: &[(String, &str)]) -> (String, String) {
        let o: String = overrides.iter().map(|(p, t)| format!(r#"<Override PartName="/{p}" ContentType="application/vnd.openxmlformats-officedocument.{t}+xml"/>"#)).collect();
        ("[Content_Types].xml".into(), format!(r#"<Types xmlns="{P}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>{o}</Types>"#))
    }
    fn rels(path: &str, list: &[(&str, &str, &str)]) -> (String, String) {
        let l: String = list.iter().map(|(id, t, to)| format!(r#"<Relationship Id="{id}" Type="{R}/{t}" Target="{to}"/>"#)).collect();
        (path.into(), format!(r#"<Relationships xmlns="{P}/relationships">{l}</Relationships>"#))
    }

    /// `sheets`：（工作表名稱, state 屬性, 一格文字）。
    pub fn xlsx(sheets: &[(&str, &str, &str)]) -> Vec<u8> {
        let m = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let ids: Vec<(String, String)> = (1..=sheets.len()).map(|i| (format!("r{i}"), format!("worksheets/sheet{i}.xml"))).collect();
        let mut ov = vec![("xl/workbook.xml".to_string(), "spreadsheetml.sheet.main")];
        ov.extend(ids.iter().map(|(_, p)| (format!("xl/{p}"), "spreadsheetml.worksheet")));
        let list: String = sheets.iter().enumerate().map(|(i, (n, s, _))| format!(r#"<sheet name="{n}" sheetId="{0}"{1} r:id="r{0}"/>"#, i + 1, if s.is_empty() { String::new() } else { format!(r#" state="{s}""#) })).collect();
        let mut parts = vec![types(&ov), rels("_rels/.rels", &[("r1", "officeDocument", "xl/workbook.xml")]), ("xl/workbook.xml".into(), format!(r#"<workbook xmlns="{m}" xmlns:r="{R}"><sheets>{list}</sheets></workbook>"#))];
        parts.push(rels("xl/_rels/workbook.xml.rels", &ids.iter().map(|(i, p)| (i.as_str(), "worksheet", p.as_str())).collect::<Vec<_>>()));
        for (i, (_, _, text)) in sheets.iter().enumerate() {
            parts.push((format!("xl/worksheets/sheet{}.xml", i + 1), format!(r#"<worksheet xmlns="{m}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{text}</t></is></c></row></sheetData></worksheet>"#)));
        }
        pack(&parts)
    }

    pub fn docx(text: &str) -> Vec<u8> {
        let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        pack(&[types(&[("word/document.xml".into(), "wordprocessingml.document.main")]), rels("_rels/.rels", &[("r1", "officeDocument", "word/document.xml")]), ("word/document.xml".into(), format!(r#"<w:document xmlns:w="{w}"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"#))])
    }

    /// `slides`：（內容, 備忘稿, 是否隱藏）。
    pub fn pptx(slides: &[(&str, &str, bool)]) -> Vec<u8> {
        let (p, a) = ("http://schemas.openxmlformats.org/presentationml/2006/main", "http://schemas.openxmlformats.org/drawingml/2006/main");
        let body = |tag: &str, attr: &str, ph: &str, t: &str| format!(r#"<p:{tag} xmlns:p="{p}" xmlns:a="{a}"{attr}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="x"/><p:cNvSpPr/><p:nvPr><p:ph type="{ph}"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>{t}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:{tag}>"#);
        let n = slides.len();
        let mut ov = vec![("ppt/presentation.xml".to_string(), "presentationml.presentation.main")];
        for i in 1..=n {
            ov.push((format!("ppt/slides/slide{i}.xml"), "presentationml.slide"));
            ov.push((format!("ppt/notesSlides/notesSlide{i}.xml"), "presentationml.notesSlide"));
        }
        let list: String = (1..=n).map(|i| format!(r#"<p:sldId id="{}" r:id="r{i}"/>"#, 255 + i)).collect();
        let to: Vec<(String, String)> = (1..=n).map(|i| (format!("r{i}"), format!("slides/slide{i}.xml"))).collect();
        let mut parts = vec![types(&ov), rels("_rels/.rels", &[("r1", "officeDocument", "ppt/presentation.xml")]), ("ppt/presentation.xml".into(), format!(r#"<p:presentation xmlns:p="{p}" xmlns:r="{R}"><p:sldIdLst>{list}</p:sldIdLst><p:extLst><p:ext uri="{{521415D9-36F7-43E2-AB2F-B90AF26B5E84}}"><p14:sectionLst xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main"><p14:section name="s" id="{{0}}"><p14:sldIdLst><p14:sldId id="256"/></p14:sldIdLst></p14:section></p14:sectionLst></p:ext></p:extLst></p:presentation>"#))];
        parts.push(rels("ppt/_rels/presentation.xml.rels", &to.iter().map(|(i, t)| (i.as_str(), "slide", t.as_str())).collect::<Vec<_>>()));
        for (i, (text, notes, hidden)) in slides.iter().enumerate() {
            let i = i + 1;
            parts.push((format!("ppt/slides/slide{i}.xml"), body("sld", if *hidden { r#" show="0""# } else { "" }, "body", text)));
            parts.push(rels(&format!("ppt/slides/_rels/slide{i}.xml.rels"), &[("r1", "notesSlide", &format!("../notesSlides/notesSlide{i}.xml"))]));
            parts.push((format!("ppt/notesSlides/notesSlide{i}.xml"), body("notes", "", "body", notes)));
        }
        pack(&parts)
    }
}

#[cfg(test)]
mod tests {
    use super::samples::*;
    use super::*;

    fn md(b: &[u8]) -> String {
        anydoc::to_markdown_bytes(b, None).unwrap()
    }

    #[test]
    fn hidden_sheets_disappear_from_the_whole_output_and_visible_ones_stay() {
        let x = xlsx(&[("公開", "", "看得到"), ("成本", "hidden", "秘密一"), ("底價", "veryHidden", "秘密二"), ("明寫", "visible", "也看得到")]);
        let raw = md(&x);
        assert!(raw.contains("秘密一") && raw.contains("秘密二"), "沒過濾時引擎會輸出隱藏工作表，這條測試才有意義：{raw}");
        let out = md(&strip(&x, Format::Excel).unwrap());
        for bad in ["秘密", "成本", "底價"] {
            assert!(!out.contains(bad), "{out}");
        }
        assert!(out.contains("看得到") && out.contains("也看得到"), "{out}");
    }

    #[test]
    fn hidden_slides_and_every_speaker_note_disappear() {
        let p = pptx(&[("封面", "備忘稿甲", false), ("藏起來的", "備忘稿乙", true), ("結尾", "備忘稿丙", false)]);
        let raw = md(&p);
        assert!(raw.contains("備忘稿甲") && raw.contains("藏起來的"), "{raw}");
        let out = md(&strip(&p, Format::Pptx).unwrap());
        assert!(!out.contains("備忘稿") && !out.contains("藏起來的"), "{out}");
        assert!(out.contains("封面") && out.contains("結尾"), "{out}");
    }

    #[test]
    fn formats_that_cannot_be_checked_are_refused_and_word_files_pass_through() {
        for f in [Format::Ppt, Format::Ods, Format::Odp] {
            assert!(strip(b"x", f).unwrap_err().contains("另存成"), "{f:?}");
        }
        assert!(strip(&[0xD0, 0xCF, 0x11, 0xE0], Format::Excel).unwrap_err().contains("另存成"), "舊版 xls");
        let d = docx("內容");
        assert_eq!(strip(&d, Format::Docx).unwrap(), d);
    }

    #[test]
    fn anything_unreadable_is_an_error_never_the_unfiltered_file() {
        assert!(strip(b"PK not a zip", Format::Excel).is_err());
        assert!(strip(b"junk", Format::Pptx).is_err());
        assert!(strip(&xlsx(&[("全藏", "hidden", "秘密")]), Format::Excel).unwrap_err().contains("隱藏"));
        assert!(strip(&pptx(&[("a", "b", true)]), Format::Pptx).unwrap_err().contains("隱藏"));
    }

    #[test]
    fn elements_with_a_closing_tag_are_cut_whole() {
        let x = br#"<a><sheet state="hidden"><ext>1</ext></sheet><sheet name="b"/></a>"#;
        assert_eq!(cut(x, &hidden_sheets(x).unwrap()), br#"<a><sheet name="b"/></a>"#);
        assert_eq!((resolve("ppt", "../x/y.xml"), resolve("ppt", "/z.xml"), resolve("ppt", "slides/s.xml")), ("x/y.xml".into(), "z.xml".into(), "ppt/slides/s.xml".into()));
    }
}
