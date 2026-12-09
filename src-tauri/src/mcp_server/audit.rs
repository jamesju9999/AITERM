//! MCP 工具模式的稽核紀錄（`mcp_audit.jsonl`）。沿用電腦操作的 `AuditLog` 型別，只換路徑。

use std::path::PathBuf;

use crate::computer::audit::AuditLog;

pub fn default_path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("AITERM").join("mcp_audit.jsonl")
}

pub fn open() -> AuditLog {
    AuditLog::new(default_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_is_mcp_audit_jsonl_next_to_the_computer_audit_log() {
        let p = default_path();
        assert_eq!(p.file_name().unwrap(), "mcp_audit.jsonl");
        assert_eq!(p.parent(), AuditLog::default_path().parent());
    }
}
