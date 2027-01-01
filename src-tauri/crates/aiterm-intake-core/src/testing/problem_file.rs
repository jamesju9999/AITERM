//! 讀出使用者選的問題清單檔（JSON 或 ZIP）與它的截圖。在選檔案的那台電腦上執行。
use super::shots::MAX_BYTES;
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_LIST: u64 = 8 * 1024 * 1024;

pub struct Source {
    pub list: Value,
    zip: Option<PathBuf>,
    /// 清單檔所在的資料夾：只用來找相對路徑的截圖。
    beside: PathBuf,
    /// 使用者選的截圖資料夾。
    folder: Option<PathBuf>,
}

/// Windows 的程式常在 JSON 前面加 BOM。
fn json(bytes: &[u8]) -> Result<Value, String> {
    let v: Value = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).map_err(|e| format!("這個檔案不是正確的 JSON：{e}"))?;
    if v["problems"].is_array() { Ok(v) } else { Err("這個檔案不是問題清單（沒有 problems）".into()) }
}

fn limited(r: impl Read, max: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    r.take(max + 1).read_to_end(&mut out).map_err(|e| format!("讀不到檔案：{e}"))?;
    if out.len() as u64 > max { Err(format!("檔案超過 {} MB", max / 1024 / 1024)) } else { Ok(out) }
}

fn open_zip(p: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let f = std::fs::File::open(p).map_err(|e| format!("讀不到檔案：{e}"))?;
    zip::ZipArchive::new(f).map_err(|e| format!("ZIP 打不開：{e}"))
}

fn parts(path: &str) -> Vec<&str> {
    path.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect()
}

/// 真的在資料夾裡面的檔案；不跟著 `..` 或連結跑出去。
fn inside(root: &Path, rel: &[&str]) -> Option<PathBuf> {
    if rel.is_empty() || rel.iter().any(|p| *p == ".." || p.contains(':')) {
        return None;
    }
    let p = rel.iter().fold(root.to_path_buf(), |p, x| p.join(x)).canonicalize().ok()?;
    (p.is_file() && p.starts_with(root.canonicalize().ok()?)).then_some(p)
}

impl Source {
    pub fn open(path: &str, folder: Option<&str>) -> Result<Self, String> {
        let p = Path::new(path);
        let is_zip = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        let list = if is_zip {
            let mut z = open_zip(p)?;
            let name = z.file_names().filter(|n| n.to_ascii_lowercase().ends_with(".json")).min_by_key(|n| (parts(n).len(), n.len())).map(str::to_string).ok_or("ZIP 裡沒有問題清單的 JSON")?;
            let f = z.by_name(&name).map_err(|e| format!("ZIP 打不開：{e}"))?;
            json(&limited(f, MAX_LIST)?)?
        } else {
            json(&limited(std::fs::File::open(p).map_err(|e| format!("讀不到檔案：{e}"))?, MAX_LIST)?)?
        };
        Ok(Self { list, zip: is_zip.then(|| p.to_path_buf()), beside: p.parent().unwrap_or(Path::new(".")).to_path_buf(), folder: folder.map(PathBuf::from) })
    }

    /// 找出清單上寫的截圖。絕對路徑（`E:\…`）只在使用者選的資料夾裡，從最長的結尾開始比對，不會直接去讀那個位置。
    pub fn image(&self, path: &str) -> Option<Vec<u8>> {
        let want = parts(path);
        if let Some(mut z) = self.zip.as_ref().and_then(|z| open_zip(z).ok()) {
            let name = z.file_names().find(|n| !n.ends_with('/') && parts(n).ends_with(&want)).map(str::to_string);
            if let Some(b) = name.and_then(|n| limited(z.by_name(&n).ok()?, MAX_BYTES as u64).ok()) {
                return Some(b);
            }
        }
        let absolute = path.starts_with(['/', '\\']) || path.contains(':');
        let found = if !absolute && self.zip.is_none() { inside(&self.beside, &want) } else { None }
            .or_else(|| self.folder.as_ref().and_then(|f| (0..want.len()).find_map(|k| inside(f, &want[k..]))))?;
        limited(std::fs::File::open(found).ok()?, MAX_BYTES as u64).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshots_are_found_only_where_the_person_pointed() {
        let d = tempfile::tempdir().unwrap();
        let (list, shots) = (d.path().join("list"), d.path().join("evidence"));
        std::fs::create_dir_all(list.join("images")).unwrap();
        std::fs::create_dir_all(shots.join("run1")).unwrap();
        std::fs::write(d.path().join("secret.png"), b"s").unwrap();
        std::fs::write(list.join("images/a.png"), b"a").unwrap();
        std::fs::write(list.join("b.jpg"), b"wrong").unwrap();
        std::fs::write(shots.join("run1/b.jpg"), b"b").unwrap();
        let f = list.join("l.json");
        std::fs::write(&f, b"\xef\xbb\xbf{\"problems\":[]}").unwrap();
        let open = |folder: Option<&Path>| Source::open(f.to_str().unwrap(), folder.map(|p| p.to_str().unwrap())).unwrap();
        let s = open(None);
        assert_eq!(s.image("images/a.png").unwrap(), b"a");
        assert!(s.image("../secret.png").is_none() && s.image(d.path().join("secret.png").to_str().unwrap()).is_none());
        assert!(s.image("E:\\kit\\evidence\\run1\\b.jpg").is_none(), "沒選資料夾就不猜");
        let s = open(Some(&shots));
        assert_eq!(s.image("E:\\kit\\evidence\\run1\\b.jpg").unwrap(), b"b");
        assert!(s.image("E:\\..\\secret.png").is_none());

        let z = d.path().join("x.zip");
        std::fs::write(&z, super::super::report::zip(vec![("out/l.json".into(), b"{\"problems\":[]}".to_vec()), ("out/images/a.png".into(), b"z".to_vec())]).unwrap()).unwrap();
        assert_eq!(Source::open(z.to_str().unwrap(), None).unwrap().image("images/a.png").unwrap(), b"z");
        std::fs::write(&f, "{}").unwrap();
        assert!(Source::open(f.to_str().unwrap(), None).is_err());
    }
}
