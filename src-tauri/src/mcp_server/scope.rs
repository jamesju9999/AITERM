//! 範圍 token：給問題處理分頁用的、只能看到並呼叫部分工具類別的 bearer token。
//! 只存在記憶體（不進鑰匙圈），伺服器啟動／停止時整張表清空。

/// 被範圍擋下的工具呼叫回這句（不透露有哪些類別或工具）。
pub const NOT_AVAILABLE: &str = "This tool is not available to this connection.";

use parking_lot::Mutex;
use std::collections::HashMap;

#[derive(Default)]
pub struct ScopeTable(Mutex<HashMap<String, Vec<String>>>);

impl ScopeTable {
    /// 簽發新 token，記錄它能用的類別。
    pub fn issue(&self, categories: &[String]) -> String {
        let token = crate::bridge::auth::generate_token();
        self.0.lock().insert(token.clone(), categories.to_vec());
        token
    }

    pub fn revoke(&self, token: &str) {
        self.0.lock().remove(token);
    }

    /// 逐一常數時間比對（表很小），找到就回它的類別。
    pub fn lookup(&self, token: &str) -> Option<Vec<String>> {
        self.0
            .lock()
            .iter()
            .find(|(t, _)| crate::bridge::auth::token_matches(t, token))
            .map(|(_, c)| c.clone())
    }

    pub fn clear(&self) {
        self.0.lock().clear();
    }
}

/// 這個請求能用哪些工具。由 bearer 中介層放進請求擴充（HTTP 標頭無法偽造它）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolScope {
    Full,
    Categories(Vec<String>),
}

impl ToolScope {
    pub fn allows(&self, tool: &str) -> bool {
        match self {
            ToolScope::Full => true,
            ToolScope::Categories(c) => c.iter().any(|x| x == super::modes::category(tool)),
        }
    }

    /// 從 rmcp 請求脈絡的擴充取出範圍（rmcp 會把 HTTP 請求的 `Parts` 放進去）。
    /// 找不到（不該發生）就當成「什麼都不給」。
    pub fn from_extensions(ext: &rmcp::model::Extensions) -> ToolScope {
        ext.get::<axum::http::request::Parts>()
            .and_then(|p| p.extensions.get::<ToolScope>().cloned())
            .unwrap_or(ToolScope::Categories(Vec::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cats(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn issued_tokens_are_unique_look_up_to_their_scope_and_revoke_clear_them() {
        let t = ScopeTable::default();
        let a = t.issue(&cats(&["database"]));
        let b = t.issue(&cats(&["knowledge"]));
        assert!(!a.is_empty() && a != b);
        assert_eq!(t.lookup(&a), Some(cats(&["database"])));
        t.revoke(&a);
        assert_eq!(t.lookup(&a), None);
        assert_eq!(t.lookup(&b), Some(cats(&["knowledge"])));
        t.clear();
        assert_eq!(t.lookup(&b), None);
        assert_eq!(t.lookup(""), None);
    }

    #[test]
    fn scope_allows_only_listed_categories_and_full_allows_all() {
        let s = ToolScope::Categories(cats(&["database", "knowledge"]));
        assert!(s.allows("list_connections") && s.allows("search_documents"));
        assert!(!s.allows("spawn_tab") && !s.allows("computer_click") && !s.allows("canvas_dispatch") && !s.allows("unknown_tool"));
        assert!(ToolScope::Full.allows("spawn_tab") && ToolScope::Full.allows("unknown_tool"));
        assert!(!ToolScope::Categories(vec![]).allows("list_connections"));
    }

    #[test]
    fn a_request_without_a_scope_extension_gets_nothing() {
        let ext = rmcp::model::Extensions::new();
        assert!(!ToolScope::from_extensions(&ext).allows("list_connections"));
    }
}
