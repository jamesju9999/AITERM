//! 把團隊／頻道／主題名稱轉成 macOS、Windows、Linux 都合法的路徑元件。

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL",
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub fn sanitize_component(input: &str, max_chars: usize) -> String {
    let replaced: String = input
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let truncated: String = replaced.chars().take(max_chars).collect();
    let trimmed = truncated.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let trimmed = trimmed.trim_start();
    if trimmed.is_empty() {
        return "_".to_string();
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return format!("_{trimmed}");
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_illegal_characters() {
        assert_eq!(sanitize_component(r#"a/b\c:d*e?f"g<h>i|j"#, 80), "a_b_c_d_e_f_g_h_i_j");
    }

    #[test]
    fn trims_trailing_dots_and_spaces() {
        assert_eq!(sanitize_component("name. . ", 80), "name");
    }

    #[test]
    fn windows_reserved_names_are_prefixed() {
        assert_eq!(sanitize_component("CON", 80), "_CON");
        assert_eq!(sanitize_component("nul", 80), "_nul");
        assert_eq!(sanitize_component("com1.txt", 80), "_com1.txt");
        assert_eq!(sanitize_component("CONSOLE", 80), "CONSOLE");
    }

    #[test]
    fn empty_becomes_underscore() {
        assert_eq!(sanitize_component("  ", 80), "_");
        assert_eq!(sanitize_component("...", 80), "_");
    }

    #[test]
    fn truncates_by_characters_not_bytes() {
        let out = sanitize_component("一二三四五六七八九十", 4);
        assert_eq!(out, "一二三四");
    }

    #[test]
    fn control_characters_removed() {
        assert_eq!(sanitize_component("a\nb\tc", 80), "a_b_c");
    }
}
