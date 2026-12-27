//! 轉檔前先估試算表展開後有多大，太大就拒絕。
//!
//! 試算表套件會依「最左上到最右下」配一整塊記憶體，並把共用字串逐格複製；幾 KB 的檔案就能要求數百 GB，
//! 配置失敗會直接終止整個程式，攔不住。所以要在交給它之前擋下來。
use std::collections::HashMap;
use std::io::{BufReader, Cursor, Read};

use anydoc::Format;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

/// 所有部件解壓縮後的總量上限。
const MAX_UNPACKED: u64 = 300 * 1024 * 1024;
/// 一個檔案所有工作表展開後（含空白格）的格數上限。
const MAX_CELLS: u64 = 10_000_000;
/// 共用字串逐格複製後的總長度上限。
const MAX_TEXT: u64 = 200 * 1024 * 1024;

/// `untrusted`＝外面的人寄來的附件：看不出大小的舊格式也拒絕。
pub fn check(bytes: &[u8], format: Format, untrusted: bool) -> Result<(), String> {
    if !matches!(format, Format::Excel) {
        return Ok(());
    }
    let old = || Err("這種格式的試算表無法先確認大小，請另存成 xlsx".to_string());
    if !bytes.starts_with(b"PK") {
        return if untrusted { old() } else { Ok(()) };
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("檔案損壞：{e}"))?;
    if untrusted && zip.file_names().any(|n| n.ends_with("workbook.bin") || n.ends_with("content.xml")) {
        return old();
    }
    let mut t = Totals::default();
    for i in 0..zip.len() {
        let part = zip.by_index(i).map_err(|e| format!("檔案損壞：{e}"))?;
        scan(part, &mut t)?;
    }
    let longest = |i: &usize| t.shared.get(i).copied().unwrap_or(0);
    let text = t.used.iter().fold(0u64, |n, (i, times)| n.saturating_add(longest(i).saturating_mul(*times)));
    if text > MAX_TEXT {
        return Err(TOO_BIG.into());
    }
    Ok(())
}

const TOO_BIG: &str = "試算表展開後太大，請拆成小一點的檔案，或刪掉遠處多餘的儲存格";

#[derive(Default)]
struct Totals {
    unpacked: u64,
    cells: u64,
    /// 共用字串的長度（好幾份時取最長的）。
    shared: HashMap<usize, u64>,
    /// 每個共用字串被幾格用到。
    used: HashMap<usize, u64>,
}

/// 讀一個部件。不是 XML 或中途壞掉就到此為止：試算表套件用同一個解析器，也會停在同一個地方。
fn scan(part: impl Read, t: &mut Totals) -> Result<(), String> {
    let left = MAX_UNPACKED - t.unpacked;
    let mut limited = part.take(left + 1);
    let r = scan_xml(&mut limited, t);
    let read = left + 1 - limited.limit();
    if read > left {
        return Err(TOO_BIG.into());
    }
    t.unpacked += read;
    r
}

fn attr(e: &BytesStart, name: &[u8]) -> Option<String> {
    e.attributes().with_checks(false).flatten().find(|a| a.key.as_ref() == name).map(|a| String::from_utf8_lossy(&a.value).into_owned())
}

/// `B12` → (列, 欄)，從 0 起算。
fn cell_ref(s: &str) -> Option<(u64, u64)> {
    let at = s.find(|c: char| c.is_ascii_digit())?;
    let col = s[..at].bytes().try_fold(0u64, |n, b| b.is_ascii_alphabetic().then(|| n.saturating_mul(26).saturating_add((b.to_ascii_uppercase() - b'A') as u64 + 1)))?;
    Some((s[at..].parse::<u64>().ok()?.checked_sub(1)?, col.checked_sub(1)?))
}

fn scan_xml(part: &mut impl Read, t: &mut Totals) -> Result<(), String> {
    let mut r = Reader::from_reader(BufReader::new(part));
    r.config_mut().check_end_names = false;
    r.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    let (mut row, mut col) = (0u64, 0u64);
    let mut cell: Option<((u64, u64), bool)> = None; // 位置、是不是共用字串
    let mut area: Option<(u64, u64, u64, u64)> = None;
    let mut before = 0u64;
    let (mut strings, mut len, mut in_v, mut value) = (0usize, None::<u64>, false, String::new());
    loop {
        buf.clear();
        let Ok(ev) = r.read_event_into(&mut buf) else { return Ok(()) };
        match ev {
            Event::Eof => return Ok(()),
            Event::Start(e) => match e.local_name().as_ref() {
                b"row" => {
                    if let Some(v) = attr(&e, b"r") {
                        row = v.trim().parse::<u64>().ok().and_then(|n| n.checked_sub(1)).ok_or("工作表的列號看不懂")?;
                    }
                    col = 0;
                }
                b"c" => {
                    let at = match attr(&e, b"r") {
                        Some(v) => cell_ref(v.trim()).ok_or("工作表的儲存格位置看不懂")?,
                        None => (row, col),
                    };
                    col = at.1.saturating_add(1);
                    cell = Some((at, attr(&e, b"t").as_deref() == Some("s")));
                }
                b"v" | b"is" | b"f" => {
                    if let Some(((y, x), _)) = cell {
                        let (y0, y1, x0, x1) = area.unwrap_or((y, y, x, x));
                        let now = (y0.min(y), y1.max(y), x0.min(x), x1.max(x));
                        area = Some(now);
                        let size = (now.1 - now.0).saturating_add(1).saturating_mul((now.3 - now.2).saturating_add(1));
                        t.cells = t.cells.saturating_sub(before).saturating_add(size);
                        before = size;
                        if t.cells > MAX_CELLS {
                            return Err(TOO_BIG.into());
                        }
                        in_v = e.local_name().as_ref() == b"v";
                        value.clear();
                    }
                }
                b"si" => len = Some(0),
                _ => {}
            },
            Event::Text(x) => {
                if let Some(n) = len.as_mut() {
                    *n += x.len() as u64;
                } else if in_v && value.len() < 20 {
                    value.push_str(&String::from_utf8_lossy(&x));
                }
            }
            Event::CData(x) => {
                if let Some(n) = len.as_mut() {
                    *n += x.len() as u64;
                }
            }
            Event::GeneralRef(x) => {
                if let Some(n) = len.as_mut() {
                    *n += x.len() as u64;
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"row" => row = row.saturating_add(1),
                b"v" => {
                    if let (Some((_, true)), Ok(i)) = (cell, value.trim().parse::<usize>()) {
                        *t.used.entry(i).or_default() += 1;
                    }
                    in_v = false;
                }
                b"c" => cell = None,
                b"si" => {
                    if let Some(n) = len.take() {
                        let e = t.shared.entry(strings).or_default();
                        *e = (*e).max(n);
                        strings += 1;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pack(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (n, x) in parts {
            z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(x.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn sheet(cells: &str) -> Vec<u8> {
        pack(&[("xl/worksheets/sheet1.xml", &format!("<worksheet><sheetData>{cells}</sheetData></worksheet>"))])
    }

    #[test]
    fn a_tiny_file_that_would_need_hundreds_of_gigabytes_is_refused() {
        let far = r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576"><v>1</v></c></row>"#;
        assert!(check(&sheet(far), Format::Excel, false).is_err());
        let lower = far.replace("XFD", "xfd");
        assert!(check(&sheet(&lower), Format::Excel, false).is_err());
        let by_row = r#"<row r="1"><c><v>1</v></c><c r="XFD1"><v>1</v></c></row><row r="1048576"><c><v>1</v></c></row>"#;
        assert!(check(&sheet(by_row), Format::Excel, false).is_err(), "沒寫位置的儲存格看列號");
        let renamed = pack(&[("x/picture.png", &format!("<worksheet><sheetData>{far}</sheetData></worksheet>"))]);
        assert!(check(&renamed, Format::Excel, false).is_err(), "部件叫什麼名字都要看");
    }

    #[test]
    fn far_away_cells_with_only_formatting_do_not_count() {
        let ok = r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576" s="1"/></row>"#;
        assert_eq!(check(&sheet(ok), Format::Excel, true), Ok(()));
    }

    #[test]
    fn one_long_shared_string_used_by_many_cells_is_refused() {
        let cells = |n: usize| (1..=n).map(|i| format!(r#"<row r="{i}"><c r="A{i}" t="s"><v>0</v></c></row>"#)).collect::<String>();
        let make = |n: usize| pack(&[("xl/sharedStrings.xml", &format!("<sst><si><t>{}</t></si></sst>", "x".repeat(1024 * 1024))), ("xl/worksheets/sheet1.xml", &format!("<worksheet>{}</worksheet>", cells(n)))]);
        assert_eq!(check(&make(10), Format::Excel, true), Ok(()));
        assert!(check(&make(300), Format::Excel, true).is_err());
    }

    #[test]
    fn old_spreadsheet_formats_are_refused_only_when_a_stranger_sent_them() {
        let xls = [0xD0, 0xCF, 0x11, 0xE0, 0, 0, 0, 0];
        assert!(check(&xls, Format::Excel, true).is_err());
        assert!(check(&xls, Format::Excel, false).is_ok());
        assert!(check(&pack(&[("xl/workbook.bin", "")]), Format::Excel, true).is_err());
        assert!(check(b"anything", Format::Docx, true).is_ok());
    }
}
