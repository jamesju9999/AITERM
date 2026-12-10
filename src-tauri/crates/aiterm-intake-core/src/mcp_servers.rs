//! 問題處理可用的第三方 MCP 伺服器：定義、驗證、`claude --mcp-config` 與允許／禁止工具參數的產生。
//! 純邏輯，桌面與 server 共用；祕密值（env／header）只經由呼叫端提供的 resolver 取得，不存在定義裡。
use serde::{Deserialize, Serialize};

/// 不可給第三方伺服器使用的 id（本專案內建或常用的名字）。
pub const RESERVED: &[&str] = &["aiterm-tools", "aiterm-db", "aiterm-systems", "aiterm-ask", "playwright", "aiterm"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolsMode {
    #[default]
    All,
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ToolsPolicy {
    #[serde(default)]
    pub mode: ToolsMode,
    #[serde(default)]
    pub names: Vec<String>,
}

fn t() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerDef {
    pub id: String,
    pub name: String,
    #[serde(default = "t")]
    pub enabled: bool,
    pub transport: Transport,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// 只存名稱；值在祕密庫。
    #[serde(default)]
    pub env_keys: Vec<String>,
    #[serde(default)]
    pub url: String,
    /// 只存名稱；值在祕密庫。
    #[serde(default)]
    pub header_keys: Vec<String>,
    #[serde(default)]
    pub tools: ToolsPolicy,
}

/// `[a-z0-9][a-z0-9-]{0,31}`，且不在 `RESERVED`。
pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    let ok_first = b.first().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    ok_first && b.len() <= 32 && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-') && !RESERVED.contains(&id)
}

/// 結構驗證：id；stdio 要 command 非空；http/sse 要 url 以 http:// 或 https:// 開頭；
/// tools 名稱格式（[A-Za-z0-9_.*-]+，每項 ≤ 100 字，最多 100 項）。
pub fn validate(d: &McpServerDef) -> Result<(), String> {
    let id = &d.id;
    if !valid_id(id) {
        return Err(format!("MCP 伺服器 id「{id}」不合法：需為小寫英數與 -（1～32 字、不以 - 開頭），且不能是保留名稱"));
    }
    match d.transport {
        Transport::Stdio => {
            if d.command.trim().is_empty() {
                return Err(format!("MCP 伺服器「{id}」的 command 不可為空"));
            }
        }
        Transport::Http | Transport::Sse => {
            if !(d.url.starts_with("http://") || d.url.starts_with("https://")) {
                return Err(format!("MCP 伺服器「{id}」的 url 必須以 http:// 或 https:// 開頭"));
            }
        }
    }
    // 只收「名稱」：值在祕密庫另填。整串 NAME=VALUE 會把祕密存成明文設定，所以擋下；錯誤訊息不回顯內容。
    for (label, keys) in [("環境變數", &d.env_keys), ("標頭", &d.header_keys)] {
        if keys.iter().any(|k| k.trim().is_empty() || k.contains('=') || k.chars().any(char::is_whitespace)) {
            return Err(format!("MCP 伺服器「{id}」的{label}名稱不合法：這裡只填名稱（不可含 = 或空白），值請填在下面的值欄位"));
        }
    }
    if d.tools.names.len() > 100 {
        return Err(format!("MCP 伺服器「{id}」的 tools 名稱最多 100 項"));
    }
    for n in &d.tools.names {
        let ok = !n.is_empty() && n.chars().count() <= 100 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '*' | '-'));
        if !ok {
            return Err(format!("MCP 伺服器「{id}」的 tools 名稱格式不合法（只允許英數與 _ . * -，最長 100 字）"));
        }
    }
    Ok(())
}

/// `claude --mcp-config` 的 JSON。env／header 的值由 `resolve(server_id, kind, key)` 提供（kind: "env"|"header"）；解析不到的鍵略過。
pub fn claude_config_json(defs: &[McpServerDef], resolve: &dyn Fn(&str, &str, &str) -> Option<String>) -> String {
    let pairs = |id: &str, kind: &str, keys: &[String]| -> serde_json::Map<String, serde_json::Value> {
        keys.iter().filter_map(|k| resolve(id, kind, k).map(|v| (k.clone(), serde_json::Value::String(v)))).collect()
    };
    let mut servers = serde_json::Map::new();
    for d in defs {
        let entry = match d.transport {
            Transport::Stdio => serde_json::json!({
                "command": d.command,
                "args": d.args,
                "env": pairs(&d.id, "env", &d.env_keys),
            }),
            Transport::Http | Transport::Sse => serde_json::json!({
                "type": if d.transport == Transport::Http { "http" } else { "sse" },
                "url": d.url,
                "headers": pairs(&d.id, "header", &d.header_keys),
            }),
        };
        servers.insert(d.id.clone(), entry);
    }
    serde_json::json!({ "mcpServers": servers }).to_string()
}

/// (`--allowedTools` 追加項, `--disallowedTools` 追加項)。
pub fn allow_args(defs: &[McpServerDef]) -> (Vec<String>, Vec<String>) {
    let (mut allow, mut deny) = (Vec::new(), Vec::new());
    for d in defs {
        let tool = |n: &String| format!("mcp__{}__{n}", d.id);
        match d.tools.mode {
            ToolsMode::All => allow.push(format!("mcp__{}", d.id)),
            ToolsMode::Allow => allow.extend(d.tools.names.iter().map(tool)),
            ToolsMode::Deny => {
                allow.push(format!("mcp__{}", d.id));
                deny.extend(d.tools.names.iter().map(tool));
            }
        }
    }
    (allow, deny)
}

/// 專案選到的 id → 實際要附掛的定義：存在、enabled、不重複，保留 `ids` 的順序。
pub fn select<'a>(all: &'a [McpServerDef], ids: &[String]) -> Vec<&'a McpServerDef> {
    let mut out: Vec<&McpServerDef> = Vec::new();
    for id in ids {
        if let Some(d) = all.iter().find(|d| &d.id == id && d.enabled) {
            if !out.iter().any(|x| x.id == d.id) {
                out.push(d);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn stdio(id: &str) -> McpServerDef {
        McpServerDef {
            id: id.into(), name: id.into(), enabled: true, transport: Transport::Stdio,
            command: "npx".into(), args: vec!["-y".into(), "pkg".into()], env_keys: vec!["API_KEY".into(), "MISSING".into()],
            url: String::new(), header_keys: vec![], tools: ToolsPolicy::default(),
        }
    }
    fn remote(id: &str, tr: Transport) -> McpServerDef {
        McpServerDef {
            id: id.into(), name: id.into(), enabled: true, transport: tr, command: String::new(), args: vec![], env_keys: vec![],
            url: "https://example.com/mcp".into(), header_keys: vec!["Authorization".into(), "X-Gone".into()], tools: ToolsPolicy::default(),
        }
    }
    fn resolver(server: &str, kind: &str, key: &str) -> Option<String> {
        match (server, kind, key) {
            (_, "env", "API_KEY") => Some("sekret-env".into()),
            (_, "header", "Authorization") => Some("Bearer sekret-hdr".into()),
            _ => None,
        }
    }
    fn policy(mode: ToolsMode, names: &[&str]) -> ToolsPolicy {
        ToolsPolicy { mode, names: names.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn id_rules() {
        for ok in ["a", "0", "github", "my-server-2", &"a".repeat(32)] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in ["", "-a", "A", "My", "a_b", "a b", "a.b", &"a".repeat(33), "aiterm-tools", "aiterm-db", "aiterm-systems", "aiterm-ask", "playwright", "aiterm"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn validate_per_transport() {
        assert!(validate(&stdio("fs")).is_ok());
        assert!(validate(&remote("r", Transport::Http)).is_ok());
        assert!(validate(&remote("s", Transport::Sse)).is_ok());

        let e = validate(&stdio("Bad")).unwrap_err();
        assert!(e.contains("Bad") && e.contains("id"), "{e}");
        let mut d = stdio("fs");
        d.command = "  ".into();
        let e = validate(&d).unwrap_err();
        assert!(e.contains("fs") && e.contains("command"), "{e}");
        for tr in [Transport::Http, Transport::Sse] {
            for url in ["", "ftp://x", "example.com/mcp", "file:///etc/passwd"] {
                let mut d = remote("r", tr);
                d.url = url.into();
                let e = validate(&d).unwrap_err();
                assert!(e.contains("r") && e.contains("url"), "{url}: {e}");
            }
        }
        let mut d = remote("r", Transport::Http);
        d.url = "http://10.0.0.1:8080/mcp".into();
        assert!(validate(&d).is_ok());
    }

    #[test]
    fn validate_rejects_name_value_pairs_in_key_lists() {
        let mut d = stdio("fs");
        d.env_keys = vec!["API_KEY".into()];
        assert!(validate(&d).is_ok());
        for bad in ["BIFROST_PASSWORD=Admin", "A B", "", " ", "K\t"] {
            d.env_keys = vec![bad.into()];
            let e = validate(&d).unwrap_err();
            assert!(e.contains("fs") && e.contains("環境變數"), "{bad}: {e}");
            assert!(!e.contains("Admin"), "錯誤訊息不可回顯值：{e}");
        }
        let mut r = remote("r", Transport::Http);
        r.header_keys = vec!["Authorization".into()];
        assert!(validate(&r).is_ok());
        r.header_keys = vec!["Authorization=Bearer x".into()];
        assert!(validate(&r).unwrap_err().contains("標頭"));
    }

    #[test]
    fn validate_tools_names() {
        let mut d = stdio("fs");
        d.tools = policy(ToolsMode::Allow, &["read_file", "a.b-c", "list_*"]);
        assert!(validate(&d).is_ok());
        for bad in ["", "has space", "a/b", "名稱", &"x".repeat(101)] {
            d.tools = policy(ToolsMode::Deny, &[bad]);
            let e = validate(&d).unwrap_err();
            assert!(e.contains("fs") && e.contains("tools"), "{bad}: {e}");
        }
        d.tools = policy(ToolsMode::Deny, &["x"; 100]);
        assert!(validate(&d).is_ok());
        d.tools = policy(ToolsMode::Deny, &["x"; 101]);
        assert!(validate(&d).is_err());
    }

    #[test]
    fn config_json_exact_structure_per_transport() {
        let defs = vec![stdio("fs"), remote("web", Transport::Http), remote("legacy", Transport::Sse)];
        let v: Value = serde_json::from_str(&claude_config_json(&defs, &resolver)).unwrap();
        assert_eq!(
            v,
            json!({"mcpServers": {
                "fs": {"command": "npx", "args": ["-y", "pkg"], "env": {"API_KEY": "sekret-env"}},
                "web": {"type": "http", "url": "https://example.com/mcp", "headers": {"Authorization": "Bearer sekret-hdr"}},
                "legacy": {"type": "sse", "url": "https://example.com/mcp", "headers": {"Authorization": "Bearer sekret-hdr"}},
            }})
        );
    }

    #[test]
    fn config_json_empty_and_unresolved_secrets() {
        let v: Value = serde_json::from_str(&claude_config_json(&[], &resolver)).unwrap();
        assert_eq!(v, json!({"mcpServers": {}}));
        // 完全解析不到：鍵全略過，結果只剩空物件，且不出現鍵名以外的任何值。
        let none = |_: &str, _: &str, _: &str| None;
        let defs = vec![stdio("fs"), remote("web", Transport::Http)];
        let s = claude_config_json(&defs, &none);
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["mcpServers"]["fs"]["env"], json!({}));
        assert_eq!(v["mcpServers"]["web"]["headers"], json!({}));
        assert!(!s.contains("sekret") && !s.contains("API_KEY") && !s.contains("MISSING") && !s.contains("X-Gone"));
    }

    #[test]
    fn config_json_resolver_gets_server_id_kind_and_key_and_only_declared_keys_asked() {
        use std::cell::RefCell;
        let calls = RefCell::new(Vec::new());
        let r = |s: &str, k: &str, key: &str| {
            calls.borrow_mut().push((s.to_string(), k.to_string(), key.to_string()));
            None
        };
        claude_config_json(&[stdio("fs"), remote("web", Transport::Sse)], &r);
        let c = calls.borrow();
        assert!(c.contains(&("fs".into(), "env".into(), "API_KEY".into())));
        assert!(c.contains(&("web".into(), "header".into(), "Authorization".into())));
        assert_eq!(c.len(), 4, "只問定義裡宣告的鍵: {c:?}");
    }

    #[test]
    fn allow_args_exact_strings() {
        let mut all = stdio("a");
        all.tools = ToolsPolicy::default();
        let mut allow = stdio("b");
        allow.tools = policy(ToolsMode::Allow, &["read", "list"]);
        let mut deny = remote("c", Transport::Http);
        deny.tools = policy(ToolsMode::Deny, &["delete"]);
        let (a, d) = allow_args(&[all.clone()]);
        assert_eq!((a, d), (vec!["mcp__a".to_string()], vec![]));
        let (a, d) = allow_args(&[allow.clone()]);
        assert_eq!((a, d), (vec!["mcp__b__read".to_string(), "mcp__b__list".to_string()], vec![]));
        let (a, d) = allow_args(&[deny.clone()]);
        assert_eq!((a, d), (vec!["mcp__c".to_string()], vec!["mcp__c__delete".to_string()]));
        let (a, d) = allow_args(&[all, allow, deny]);
        assert_eq!(a, ["mcp__a", "mcp__b__read", "mcp__b__list", "mcp__c"]);
        assert_eq!(d, ["mcp__c__delete"]);
        assert_eq!(allow_args(&[]), (vec![], vec![]));
    }

    #[test]
    fn select_filters_disabled_missing_duplicates_and_keeps_order() {
        let mut off = stdio("off");
        off.enabled = false;
        let all = vec![stdio("a"), off, stdio("b"), stdio("c")];
        let ids: Vec<String> = ["c", "off", "ghost", "a", "c", "a"].iter().map(|s| s.to_string()).collect();
        let got: Vec<&str> = select(&all, &ids).iter().map(|d| d.id.as_str()).collect();
        assert_eq!(got, ["c", "a"]);
        assert!(select(&all, &[]).is_empty());
    }

    #[test]
    fn def_deserializes_with_defaults() {
        let d: McpServerDef = serde_json::from_str(r#"{"id":"x","name":"X","transport":"sse","url":"http://h"}"#).unwrap();
        assert!(d.enabled && d.tools == ToolsPolicy::default() && d.transport == Transport::Sse);
        let j = serde_json::to_value(policy(ToolsMode::Deny, &["a"])).unwrap();
        assert_eq!(j, json!({"mode": "deny", "names": ["a"]}));
    }
}
