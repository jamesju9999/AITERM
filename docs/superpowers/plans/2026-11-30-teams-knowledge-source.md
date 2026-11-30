# Teams 頻道知識庫來源 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 讓使用者登入自己的 Azure App，把選定 Teams 頻道的訊息（含回覆、附件）匯出成 Markdown 檔寫進筆記本資料夾，再由既有知識庫同步向量化。

**Architecture:** 新增 `src-tauri/src/teams/` 模組（PKCE 登入、Graph 客戶端、HTML→文字、Markdown 渲染、增量匯出）與 `commands/teams.rs`。知識庫的掃描／切塊／向量化／schema 完全不動；匯出後由前端接著呼叫既有 `kb_sync_notebook`。前端在筆記本側欄加一個 Teams 設定對話框。

**Tech Stack:** Rust（reqwest、regex、once_cell、url、chrono、thiserror、tokio、既有 `aiterm-ai-oauth` 的 `Pkce`／`Tokens`）、wiremock／tempfile（測試）、React 19 + Vitest。**不新增任何 crate。**

**Spec:** `docs/superpowers/specs/2026-11-30-teams-knowledge-source-design.md`

**執行前提醒**
- 建議在 worktree 開 `feat/teams-knowledge-source` 分支做（symlink `node_modules`、`src-tauri/target`、`src-tauri/binaries`，見 memory `feedback_worktree_symlink_deps`）。
- `cargo test` 需要 `src-tauri/binaries/` 內已有 uv（`scripts/setup-uv-*.sh`），否則 `build.rs` 在編譯期失敗。
- Rust 全量驗證一律 `cd src-tauri && cargo test --workspace --no-fail-fast`，逐行看 `test result:`，不要只看最後一行。
- 型別檢查用 `npx tsc -b`，不是 `tsc --noEmit`。
- commit 訊息結尾要附上這個 session 的 attribution 兩行（`Co-Authored-By: …`、`Claude-Session: …`）。
- 提交前先 `git status`，只 `git add` 明確路徑（不要 `git add -A`）。

## 與規格的兩處決定（執行者必讀）

1. **增量同步不依賴 Graph delta。** 規格寫「依最後同步時間增量」。Graph 的回覆是否推進根訊息的 `lastModifiedDateTime` 沒有官方保證，所以：每次同步抓「`lastModifiedDateTime` 晚於游標」的根訊息，**另外**抓「最近 `RESCAN_DAYS`（14）天內建立」的根訊息，兩者聯集後逐一重抓回覆；檔案內容沒變就不寫（mtime／雜湊不動，既有同步不會重新向量化）。**已知限制：** 超過 14 天的舊討論串若有新回覆，增量抓不到；對話框提供「完整重新同步」勾選補救。
2. **匯出與向量化由前端串接。** `teams_sync` 只負責匯出檔案；對話框在它成功後呼叫既有的筆記本同步（與側欄「同步」按鈕同一條路，進度條沿用）。這樣不必改動 `kb_sync_notebook`。

## 檔案結構

| 檔案 | 動作 | 責任 |
|------|------|------|
| `src-tauri/src/config/types.rs` | 修改 | 新增 `TeamsConfig`、`TeamsChannelSel`；`AppConfig.teams` |
| `src-tauri/src/teams/mod.rs` | 建立 | 模組宣告 |
| `src-tauri/src/teams/sanitize.rs` | 建立 | 跨平台安全的檔名／資料夾名清理 |
| `src-tauri/src/teams/html.rs` | 建立 | Teams 訊息 HTML → 純文字／Markdown 片段 |
| `src-tauri/src/teams/graph.rs` | 建立 | Graph 型別、`GraphClient`、分頁／429／錯誤分類 |
| `src-tauri/src/teams/render.rs` | 建立 | thread → Markdown（含 frontmatter、附件連結） |
| `src-tauri/src/teams/state.rs` | 建立 | `<筆記本>/.teams/state.json` 讀寫（隱藏資料夾，知識庫掃描會略過） |
| `src-tauri/src/teams/auth.rs` | 建立 | PKCE 授權網址、loopback 回呼、token 交換／續期 |
| `src-tauri/src/teams/export.rs` | 建立 | 單一頻道的增量匯出（含附件下載） |
| `src-tauri/src/commands/teams.rs` | 建立 | Tauri commands |
| `src-tauri/src/commands/mod.rs`、`src-tauri/src/lib.rs` | 修改 | 註冊模組與 commands |
| `src-tauri/tests/teams_graph.rs` | 建立 | wiremock：Graph 客戶端 |
| `src-tauri/tests/teams_auth.rs` | 建立 | wiremock：token 交換／續期；回呼監聽 |
| `src-tauri/tests/teams_export.rs` | 建立 | wiremock＋tempdir：端到端匯出 |
| `src/ipc/teams.ts`、`src/ipc/teams.test.ts` | 建立 | IPC 包裝 |
| `src/components/KnowledgeBaseView/TeamsSyncDialog.tsx`（＋`.test.tsx`） | 建立 | 設定／登入／選頻道／同步 |
| `src/components/KnowledgeBaseView/NotebookSidebar.tsx`、`index.tsx` | 修改 | Teams 入口按鈕與對話框掛載 |
| `src/lib/i18n.ts` | 修改 | zhTW 與 enRaw **兩處都補**（en 是合併物件，tsc 抓不到漏補，見 memory `project_i18n_locale_drift`） |

---

### Task 1: 設定型別與模組骨架

**Files:**
- Modify: `src-tauri/src/config/types.rs`（`AppConfig` 在第 12 行附近；`mail_accounts` 欄位在第 88 行；預設值建構在第 407 行附近）
- Create: `src-tauri/src/teams/mod.rs`
- Modify: `src-tauri/src/lib.rs`（`pub mod systems;` 後面加一行）

- [ ] **Step 1: 寫失敗測試**

在 `src-tauri/src/config/types.rs` 檔案底部的 `#[cfg(test)] mod tests`（沒有就新建）加入：

```rust
#[cfg(test)]
mod teams_config_tests {
    use super::*;

    #[test]
    fn old_config_without_teams_section_still_loads() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.teams, TeamsConfig::default());
        assert!(!cfg.teams.include_attachments);
        assert!(cfg.teams.channels.is_empty());
    }

    #[test]
    fn teams_section_round_trips() {
        let mut cfg = AppConfig::default();
        cfg.teams.client_id = "cid".into();
        cfg.teams.tenant_id = "tid".into();
        cfg.teams.notebook_id = Some("nb-1".into());
        cfg.teams.include_attachments = true;
        cfg.teams.channels.push(TeamsChannelSel {
            team_id: "t".into(), team_name: "T".into(),
            channel_id: "c".into(), channel_name: "C".into(),
        });
        let text = toml::to_string(&cfg).unwrap();
        let back: AppConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.teams, cfg.teams);
    }
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --lib teams_config_tests`
Expected: 編譯失敗，`cannot find type TeamsConfig`。

- [ ] **Step 3: 實作**

在 `config/types.rs` 加入型別（放在 `MailAccountConfig` 定義附近）：

```rust
/// Teams 知識庫來源的設定。refresh token 存 keyring（`teams:refresh_token`），不在這裡。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TeamsConfig {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub tenant_id: String,
    /// 匯出檔案寫進哪個筆記本的資料夾。
    #[serde(default)]
    pub notebook_id: Option<String>,
    #[serde(default)]
    pub include_attachments: bool,
    #[serde(default)]
    pub channels: Vec<TeamsChannelSel>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TeamsChannelSel {
    pub team_id: String,
    pub team_name: String,
    pub channel_id: String,
    pub channel_name: String,
}
```

在 `AppConfig` 的 `mail_accounts` 欄位下方加：

```rust
    /// Teams 頻道 → 知識庫（見 docs/superpowers/specs/2026-11-30-teams-knowledge-source-design.md）。
    #[serde(default)]
    pub teams: TeamsConfig,
```

並在檔案內明確列出所有欄位的 `AppConfig` 預設值建構處（`mail_accounts: vec![],` 在第 407 行附近）補上 `teams: TeamsConfig::default(),`。

建立 `src-tauri/src/teams/mod.rs`：

```rust
//! Teams 頻道 → Markdown → 知識庫。流程與取捨見
//! docs/superpowers/specs/2026-11-30-teams-knowledge-source-design.md
pub mod auth;
pub mod export;
pub mod graph;
pub mod html;
pub mod render;
pub mod sanitize;
pub mod state;
```

`lib.rs` 在 `pub mod systems;` 下面加 `pub mod teams;`。另外為每個尚未存在的子模組先建立只含一行註解的空檔（`auth.rs`、`export.rs`、`graph.rs`、`html.rs`、`render.rs`、`sanitize.rs`、`state.rs`），讓編譯通過；後續 Task 會填內容。

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --lib teams_config_tests`
Expected: 2 passed。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/config/types.rs src-tauri/src/teams src-tauri/src/lib.rs
git commit -m "feat(teams): 設定型別與模組骨架"
```

---

### Task 2: 檔名清理（跨平台）

**Files:**
- Modify: `src-tauri/src/teams/sanitize.rs`

- [ ] **Step 1: 寫失敗測試**

```rust
//! 把團隊／頻道／主題名稱轉成 macOS、Windows、Linux 都合法的路徑元件。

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
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --lib teams::sanitize`
Expected: 編譯失敗，`cannot find function sanitize_component`。

- [ ] **Step 3: 實作**（放在測試模組上方）

```rust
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
```

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --lib teams::sanitize`
Expected: 6 passed。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/teams/sanitize.rs
git commit -m "feat(teams): 跨平台檔名清理（含 Windows 保留字）"
```

---

### Task 3: HTML → 文字

**Files:**
- Modify: `src-tauri/src/teams/html.rs`

- [ ] **Step 1: 寫失敗測試**

```rust
//! Teams 訊息內文（HTML）轉成適合進知識庫的純文字，保留程式碼區塊、@提及與連結。

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_become_lines() {
        assert_eq!(html_to_text("<p>Hello <b>world</b></p><p>Bye</p>"), "Hello world\nBye");
    }

    #[test]
    fn mention_keeps_the_name() {
        assert_eq!(html_to_text(r#"<at id="0">王小明</at> 請看"#), "@王小明 請看");
    }

    #[test]
    fn link_becomes_markdown_and_decodes_entities() {
        assert_eq!(
            html_to_text(r#"<a href="https://x.com/a?b=1&amp;c=2">連結</a>"#),
            "[連結](https://x.com/a?b=1&c=2)"
        );
    }

    #[test]
    fn pre_block_becomes_fence_and_keeps_angle_brackets() {
        assert_eq!(html_to_text("<pre>a &lt;T&gt; b\nline2</pre>"), "```\na <T> b\nline2\n```");
    }

    #[test]
    fn inline_code_uses_backticks() {
        assert_eq!(html_to_text("run <code>ls -la</code> now"), "run `ls -la` now");
    }

    #[test]
    fn list_items_get_dashes() {
        assert_eq!(html_to_text("<ul><li>a</li><li>b</li></ul>"), "- a\n- b");
    }

    #[test]
    fn br_and_image_and_attachment_tag() {
        assert_eq!(
            html_to_text(r#"line1<br>line2<img src="x"><attachment id="9"></attachment>"#),
            "line1\nline2[圖片]"
        );
    }

    #[test]
    fn ampersand_decoded_last() {
        assert_eq!(html_to_text("Tom &amp; Jerry &amp;lt; ok"), "Tom & Jerry &lt; ok");
    }

    #[test]
    fn collapses_blank_lines() {
        assert_eq!(html_to_text("<p>a</p><p></p><p></p><p>b</p>"), "a\n\nb");
    }
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --lib teams::html`
Expected: 編譯失敗，`cannot find function html_to_text`。

- [ ] **Step 3: 實作**

```rust
use once_cell::sync::Lazy;
use regex::{Captures, Regex};

fn re(p: &str) -> Regex {
    Regex::new(p).expect("static regex")
}

static PRE: Lazy<Regex> = Lazy::new(|| re(r"(?is)<pre[^>]*>(.*?)</pre>"));
static CODE: Lazy<Regex> = Lazy::new(|| re(r"(?is)<code[^>]*>(.*?)</code>"));
static LINK: Lazy<Regex> = Lazy::new(|| re(r#"(?is)<a\s[^>]*?href="([^"]*)"[^>]*>(.*?)</a>"#));
static AT: Lazy<Regex> = Lazy::new(|| re(r"(?is)<at[^>]*>(.*?)</at>"));
static IMG: Lazy<Regex> = Lazy::new(|| re(r"(?is)<img[^>]*>"));
static BR: Lazy<Regex> = Lazy::new(|| re(r"(?i)<br\s*/?>"));
static BLOCK_END: Lazy<Regex> = Lazy::new(|| re(r"(?i)</(p|div|li|tr|h[1-6]|blockquote)>"));
static LI: Lazy<Regex> = Lazy::new(|| re(r"(?i)<li[^>]*>"));
static TAG: Lazy<Regex> = Lazy::new(|| re(r"(?s)<[^>]+>"));
static BLANKS: Lazy<Regex> = Lazy::new(|| re(r"\n{3,}"));

fn strip_tags_keep_breaks(s: &str) -> String {
    TAG.replace_all(&BR.replace_all(s, "\n"), "").into_owned()
}

fn decode_entities(s: &str) -> String {
    // &amp; 一定最後，否則 "&amp;lt;" 會被誤解成 "<"。
    s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn html_to_text(html: &str) -> String {
    // pre 先處理：內容的 entity 要等到最後才解碼，否則 &lt;T&gt; 會被後面的 TAG 當成標籤吃掉。
    let s = PRE.replace_all(html, |c: &Captures| {
        format!("\n```\n{}\n```\n", strip_tags_keep_breaks(&c[1]))
    });
    let s = CODE.replace_all(&s, |c: &Captures| format!("`{}`", strip_tags_keep_breaks(&c[1])));
    let s = LINK.replace_all(&s, |c: &Captures| format!("[{}]({})", &c[2], &c[1]));
    let s = AT.replace_all(&s, |c: &Captures| format!("@{}", &c[1]));
    let s = IMG.replace_all(&s, "[圖片]");
    let s = LI.replace_all(&s, "- ");
    let s = BR.replace_all(&s, "\n");
    let s = BLOCK_END.replace_all(&s, "\n");
    let s = TAG.replace_all(&s, "");
    let s = decode_entities(&s);
    let lines: Vec<&str> = s.lines().map(|l| l.trim_end()).collect();
    BLANKS.replace_all(&lines.join("\n"), "\n\n").trim().to_string()
}
```

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --lib teams::html`
Expected: 9 passed。若 `collapses_blank_lines` 或 `list_items_get_dashes` 的空白行數與預期差一行，調整 `BLOCK_END` 與 `BLANKS` 的處理使輸出符合測試（測試即規格）。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/teams/html.rs
git commit -m "feat(teams): Teams 訊息 HTML 轉文字（程式碼區塊／提及／連結）"
```

---

### Task 4: Graph 型別與客戶端

**Files:**
- Modify: `src-tauri/src/teams/graph.rs`
- Create: `src-tauri/tests/teams_graph.rs`

- [ ] **Step 1: 寫失敗測試** `src-tauri/tests/teams_graph.rs`

```rust
use aiterm_lib::teams::graph::{GraphClient, GraphError, MessageFilter};
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn msg(id: &str) -> serde_json::Value {
    json!({
        "id": id, "createdDateTime": "2026-11-01T10:00:00.000Z",
        "lastModifiedDateTime": "2026-11-01T10:00:00.000Z",
        "messageType": "message", "subject": null, "deletedDateTime": null,
        "from": {"user": {"displayName": "王小明"}},
        "body": {"contentType": "html", "content": "<p>hi</p>"},
        "attachments": [], "webUrl": "https://teams/x"
    })
}

#[tokio::test]
async fn lists_joined_teams_with_bearer_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams")).and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": "t1", "displayName": "研發"}]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let teams = g.list_teams().await.unwrap();
    assert_eq!(teams.len(), 1);
    assert_eq!(teams[0].display_name, "研發");
}

#[tokio::test]
async fn follows_next_link_for_root_messages() {
    let server = MockServer::start().await;
    let next = format!("{}/page2", server.uri());
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages")).and(query_param("$top", "50"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"value": [msg("1")], "@odata.nextLink": next})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path("/page2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [msg("2")]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let roots = g.list_root_messages("t", "c", MessageFilter::All).await.unwrap();
    assert_eq!(roots.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["1", "2"]);
}

#[tokio::test]
async fn modified_since_sends_filter_and_orderby() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages"))
        .and(query_param("$filter", "lastModifiedDateTime gt 2026-11-01T00:00:00.000Z"))
        .and(query_param("$orderby", "lastModifiedDateTime desc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .expect(1).mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    g.list_root_messages("t", "c", MessageFilter::ModifiedSince("2026-11-01T00:00:00.000Z")).await.unwrap();
}

#[tokio::test]
async fn replies_endpoint_is_per_message() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/teams/t/channels/c/messages/9/replies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [msg("r1")]})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    assert_eq!(g.list_replies("t", "c", "9").await.unwrap().len(), 1);
}

#[tokio::test]
async fn retries_on_429_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1).mount(&server).await;
    Mock::given(method("GET")).and(path("/me/joinedTeams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    assert!(g.list_teams().await.unwrap().is_empty());
}

#[tokio::test]
async fn classifies_errors() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/teams/t/channels")).respond_with(ResponseTemplate::new(403).set_body_string("denied")).mount(&server).await;
    Mock::given(method("GET")).and(path("/me/joinedTeams")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
    Mock::given(method("GET")).and(path("/teams/gone/channels")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    assert!(matches!(g.list_channels("t").await, Err(GraphError::Forbidden(_))));
    assert!(matches!(g.list_teams().await, Err(GraphError::Unauthorized)));
    assert!(matches!(g.list_channels("gone").await, Err(GraphError::NotFound)));
}

#[tokio::test]
async fn downloads_shared_file_via_shares_endpoint() {
    let server = MockServer::start().await;
    // "https://contoso.sharepoint.com/a.pdf" → u!aHR0cHM6Ly9jb250b3NvLnNoYXJlcG9pbnQuY29tL2EucGRm
    Mock::given(method("GET"))
        .and(path("/shares/u!aHR0cHM6Ly9jb250b3NvLnNoYXJlcG9pbnQuY29tL2EucGRm/driveItem/content"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PDFDATA".to_vec()))
        .mount(&server).await;
    let g = GraphClient::new(&server.uri(), "tok");
    let bytes = g.download_shared_file("https://contoso.sharepoint.com/a.pdf").await.unwrap();
    assert_eq!(bytes, b"PDFDATA");
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --test teams_graph`
Expected: 編譯失敗（`GraphClient` 等不存在）。

- [ ] **Step 3: 實作** `src-tauri/src/teams/graph.rs`

```rust
//! Microsoft Graph 客戶端（只讀 Teams 頻道需要的端點）。
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::de::DeserializeOwned;
use serde::Deserialize;

pub const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0";
const MAX_RETRIES: u32 = 5;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum GraphError {
    #[error("權限不足（403）：{0}")]
    Forbidden(String),
    #[error("登入已失效（401），請重新登入")]
    Unauthorized,
    #[error("找不到資源（404）")]
    NotFound,
    #[error("Graph 請求失敗：{0}")]
    Other(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphTeam {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphChannel {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphIdentity {
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GraphFrom {
    #[serde(default)]
    pub user: Option<GraphIdentity>,
    #[serde(default)]
    pub application: Option<GraphIdentity>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphBody {
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphAttachment {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub content_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphMessage {
    pub id: String,
    #[serde(default)]
    pub message_type: Option<String>,
    pub created_date_time: String,
    #[serde(default)]
    pub last_modified_date_time: Option<String>,
    #[serde(default)]
    pub deleted_date_time: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub from: Option<GraphFrom>,
    #[serde(default)]
    pub body: GraphBody,
    #[serde(default)]
    pub attachments: Vec<GraphAttachment>,
    #[serde(default)]
    pub web_url: Option<String>,
}

impl GraphMessage {
    pub fn is_user_message(&self) -> bool {
        matches!(self.message_type.as_deref(), None | Some("message"))
    }
    pub fn is_deleted(&self) -> bool {
        self.deleted_date_time.is_some()
    }
    pub fn author(&self) -> String {
        self.from
            .as_ref()
            .and_then(|f| f.user.as_ref().or(f.application.as_ref()))
            .and_then(|i| i.display_name.clone())
            .unwrap_or_else(|| "未知".to_string())
    }
}

#[derive(Debug, Deserialize)]
struct Page<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink", default)]
    next_link: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum MessageFilter<'a> {
    All,
    ModifiedSince(&'a str),
    CreatedSince(&'a str),
}

pub struct GraphClient {
    http: reqwest::Client,
    base: String,
    token: String,
}

fn short(s: &str) -> String {
    s.chars().take(200).collect()
}

impl GraphClient {
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .expect("reqwest client"),
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
        }
    }

    async fn send(&self, url: &str) -> Result<reqwest::Response, GraphError> {
        let mut attempt = 0;
        loop {
            let resp = self
                .http
                .get(url)
                .bearer_auth(&self.token)
                .send()
                .await
                .map_err(|e| GraphError::Other(e.to_string()))?;
            let status = resp.status();
            if status.as_u16() == 429 && attempt < MAX_RETRIES {
                let secs = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(2)
                    .min(60);
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(secs)).await;
                continue;
            }
            if status.is_success() {
                return Ok(resp);
            }
            let body = resp.text().await.unwrap_or_default();
            return Err(match status.as_u16() {
                401 => GraphError::Unauthorized,
                403 => GraphError::Forbidden(short(&body)),
                404 => GraphError::NotFound,
                s => GraphError::Other(format!("HTTP {s}: {}", short(&body))),
            });
        }
    }

    async fn get_paged<T: DeserializeOwned>(&self, first: String) -> Result<Vec<T>, GraphError> {
        let mut out = Vec::new();
        let mut url = first;
        loop {
            let page: Page<T> = self
                .send(&url)
                .await?
                .json()
                .await
                .map_err(|e| GraphError::Other(format!("回應格式錯誤：{e}")))?;
            out.extend(page.value);
            match page.next_link {
                Some(next) => url = next,
                None => return Ok(out),
            }
        }
    }

    pub async fn list_teams(&self) -> Result<Vec<GraphTeam>, GraphError> {
        self.get_paged(format!("{}/me/joinedTeams", self.base)).await
    }

    pub async fn list_channels(&self, team_id: &str) -> Result<Vec<GraphChannel>, GraphError> {
        self.get_paged(format!("{}/teams/{team_id}/channels", self.base)).await
    }

    pub async fn list_root_messages(
        &self,
        team_id: &str,
        channel_id: &str,
        filter: MessageFilter<'_>,
    ) -> Result<Vec<GraphMessage>, GraphError> {
        let mut url = format!("{}/teams/{team_id}/channels/{channel_id}/messages?$top=50", self.base);
        match filter {
            MessageFilter::All => {}
            MessageFilter::ModifiedSince(ts) => url.push_str(&format!(
                "&$orderby=lastModifiedDateTime%20desc&$filter=lastModifiedDateTime%20gt%20{ts}"
            )),
            MessageFilter::CreatedSince(ts) => url.push_str(&format!(
                "&$orderby=createdDateTime%20desc&$filter=createdDateTime%20gt%20{ts}"
            )),
        }
        self.get_paged(url).await
    }

    pub async fn list_replies(
        &self,
        team_id: &str,
        channel_id: &str,
        message_id: &str,
    ) -> Result<Vec<GraphMessage>, GraphError> {
        self.get_paged(format!(
            "{}/teams/{team_id}/channels/{channel_id}/messages/{message_id}/replies?$top=50",
            self.base
        ))
        .await
    }

    /// 下載附件（SharePoint／OneDrive 連結）。需要 Files.Read.All。
    pub async fn download_shared_file(&self, content_url: &str) -> Result<Vec<u8>, GraphError> {
        let encoded = format!("u!{}", URL_SAFE_NO_PAD.encode(content_url));
        let url = format!("{}/shares/{encoded}/driveItem/content", self.base);
        let bytes = self
            .send(&url)
            .await?
            .bytes()
            .await
            .map_err(|e| GraphError::Other(e.to_string()))?;
        Ok(bytes.to_vec())
    }
}
```

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --test teams_graph`
Expected: 7 passed。若 `query_param("$filter", …)` 因為 `%20` 解碼比對失敗，改用 `wiremock::matchers::query_param` 比對解碼後的值（wiremock 會解碼，預期通過）。

- [ ] **Step 5: 證明測試會紅（突變）**

暫時把 `list_root_messages` 的 `ModifiedSince` 分支改成不加 `$filter`，跑 `modified_since_sends_filter_and_orderby`，確認它**失敗**，再還原。

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/teams/graph.rs src-tauri/tests/teams_graph.rs
git commit -m "feat(teams): Graph 客戶端（分頁／429 重試／錯誤分類／附件下載）"
```

---

### Task 5: Thread → Markdown 渲染

**Files:**
- Modify: `src-tauri/src/teams/render.rs`

- [ ] **Step 1: 寫失敗測試**

```rust
//! 一個 thread（根訊息＋回覆）轉成一份 Markdown。

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams::graph::{GraphAttachment, GraphBody, GraphFrom, GraphIdentity, GraphMessage};
    use std::collections::HashMap;

    fn m(id: &str, created: &str, author: &str, html: &str) -> GraphMessage {
        GraphMessage {
            id: id.into(),
            message_type: Some("message".into()),
            created_date_time: created.into(),
            last_modified_date_time: Some(created.into()),
            deleted_date_time: None,
            subject: None,
            from: Some(GraphFrom {
                user: Some(GraphIdentity { display_name: Some(author.into()) }),
                application: None,
            }),
            body: GraphBody { content_type: Some("html".into()), content: Some(html.into()) },
            attachments: vec![],
            web_url: Some("https://teams/x".into()),
        }
    }

    fn ctx() -> ThreadCtx<'static> {
        ThreadCtx { team: "研發", channel: "一般" }
    }

    #[test]
    fn renders_frontmatter_title_and_replies_in_time_order() {
        let root = m("1", "2026-11-01T10:00:00Z", "A", "<p>部署流程怎麼走？</p>");
        let r2 = m("3", "2026-11-01T12:00:00Z", "C", "<p>謝謝</p>");
        let r1 = m("2", "2026-11-01T11:00:00Z", "B", "<p>先跑 CI</p>");
        let out = render_thread(&ctx(), &root, &[r2, r1], &HashMap::new()).unwrap();
        assert!(out.markdown.starts_with("---\n"));
        assert!(out.markdown.contains("team: 研發\n"));
        assert!(out.markdown.contains("channel: 一般\n"));
        assert!(out.markdown.contains("web_url: https://teams/x\n"));
        assert!(out.markdown.contains("# 部署流程怎麼走？"));
        let b = out.markdown.find("先跑 CI").unwrap();
        let c = out.markdown.find("謝謝").unwrap();
        assert!(b < c, "回覆要依時間排序");
        assert_eq!(out.title, "部署流程怎麼走？");
    }

    #[test]
    fn subject_wins_over_first_line() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>內文</p>");
        root.subject = Some("週會紀錄".into());
        let out = render_thread(&ctx(), &root, &[], &HashMap::new()).unwrap();
        assert_eq!(out.title, "週會紀錄");
    }

    #[test]
    fn deleted_and_system_messages_are_skipped() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>root</p>");
        root.deleted_date_time = Some("2026-11-02T00:00:00Z".into());
        let mut sys = m("2", "2026-11-01T11:00:00Z", "X", "<p>joined</p>");
        sys.message_type = Some("systemEventMessage".into());
        let live = m("3", "2026-11-01T12:00:00Z", "B", "<p>還在</p>");
        let out = render_thread(&ctx(), &root, &[sys, live], &HashMap::new()).unwrap();
        assert!(!out.markdown.contains("root"));
        assert!(!out.markdown.contains("joined"));
        assert!(out.markdown.contains("還在"));
    }

    #[test]
    fn nothing_left_returns_none() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>x</p>");
        root.deleted_date_time = Some("2026-11-02T00:00:00Z".into());
        assert!(render_thread(&ctx(), &root, &[], &HashMap::new()).is_none());
    }

    #[test]
    fn attachment_links_reflect_download_outcome() {
        let mut root = m("1", "2026-11-01T10:00:00Z", "A", "<p>附檔</p>");
        root.attachments = vec![
            GraphAttachment { id: "a1".into(), name: Some("規格 v2.pdf".into()), content_url: Some("https://sp/a1".into()) },
            GraphAttachment { id: "a2".into(), name: Some("壞.docx".into()), content_url: Some("https://sp/a2".into()) },
            GraphAttachment { id: "a3".into(), name: Some("沒抓.xlsx".into()), content_url: Some("https://sp/a3".into()) },
        ];
        let mut atts = HashMap::new();
        atts.insert("a1".to_string(), Some("t.attachments/規格 v2.pdf".to_string()));
        atts.insert("a2".to_string(), None);
        let out = render_thread(&ctx(), &root, &[], &atts).unwrap();
        assert!(out.markdown.contains("- [規格 v2.pdf](t.attachments/%E8%A6%8F%E6%A0%BC%20v2.pdf)"));
        assert!(out.markdown.contains("- 壞.docx（下載失敗）"));
        assert!(out.markdown.contains("- [沒抓.xlsx](https://sp/a3)"));
    }

    #[test]
    fn last_modified_is_max_over_messages() {
        let root = m("1", "2026-11-01T10:00:00Z", "A", "<p>a</p>");
        let r = m("2", "2026-11-05T10:00:00Z", "B", "<p>b</p>");
        let out = render_thread(&ctx(), &root, &[r], &HashMap::new()).unwrap();
        assert!(out.markdown.contains("last_modified: 2026-11-05T10:00:00Z\n"));
    }
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --lib teams::render`
Expected: 編譯失敗（`ThreadCtx`、`render_thread` 不存在）。

- [ ] **Step 3: 實作**（放在測試模組上方）

```rust
use std::collections::HashMap;

use crate::teams::graph::GraphMessage;
use crate::teams::html::html_to_text;

pub struct ThreadCtx<'a> {
    pub team: &'a str,
    pub channel: &'a str,
}

pub struct Rendered {
    pub title: String,
    pub markdown: String,
}

/// 附件下載結果：`Some(path)` 已存檔（相對於 .md 的路徑）、`None` 下載失敗；沒出現在表裡 = 沒嘗試下載。
pub type AttachmentOutcomes = HashMap<String, Option<String>>;

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn url_encode_path(p: &str) -> String {
    // 只處理 Markdown 連結會壞掉的字元，其餘照原樣（保留可讀性；中文由 percent-encode 轉成安全形式）。
    let mut out = String::new();
    for b in p.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn title_of(root: &GraphMessage, body_text: &str) -> String {
    if let Some(s) = root.subject.as_deref().map(one_line).filter(|s| !s.is_empty()) {
        return s;
    }
    let first = body_text.lines().map(one_line).find(|l| !l.is_empty()).unwrap_or_default();
    let t: String = first.chars().take(80).collect();
    if t.is_empty() { "（無標題）".to_string() } else { t }
}

pub fn render_thread(
    ctx: &ThreadCtx<'_>,
    root: &GraphMessage,
    replies: &[GraphMessage],
    attachments: &AttachmentOutcomes,
) -> Option<Rendered> {
    let mut all: Vec<&GraphMessage> = std::iter::once(root)
        .chain(replies.iter())
        .filter(|m| m.is_user_message() && !m.is_deleted())
        .collect();
    if all.is_empty() {
        return None;
    }
    all.sort_by(|a, b| a.created_date_time.cmp(&b.created_date_time));

    let first = all[0];
    let first_text = html_to_text(first.body.content.as_deref().unwrap_or(""));
    let title = title_of(root, &first_text);
    let last_modified = all
        .iter()
        .map(|m| m.last_modified_date_time.as_deref().unwrap_or(&m.created_date_time))
        .max()
        .unwrap_or(&first.created_date_time)
        .to_string();

    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&format!("team: {}\n", one_line(ctx.team)));
    md.push_str(&format!("channel: {}\n", one_line(ctx.channel)));
    md.push_str(&format!("author: {}\n", one_line(&first.author())));
    md.push_str(&format!("created: {}\n", first.created_date_time));
    md.push_str(&format!("last_modified: {last_modified}\n"));
    if let Some(u) = root.web_url.as_deref() {
        md.push_str(&format!("web_url: {u}\n"));
    }
    md.push_str("---\n\n");
    md.push_str(&format!("# {title}\n"));

    for msg in &all {
        let text = if std::ptr::eq(*msg, first) {
            first_text.clone()
        } else {
            html_to_text(msg.body.content.as_deref().unwrap_or(""))
        };
        md.push_str(&format!("\n**{}** · {}\n\n", one_line(&msg.author()), msg.created_date_time));
        if !text.is_empty() {
            md.push_str(&text);
            md.push('\n');
        }
        let named: Vec<_> = msg.attachments.iter().filter(|a| a.name.is_some()).collect();
        if !named.is_empty() {
            md.push_str("\n附件：\n");
            for a in named {
                let name = a.name.as_deref().unwrap_or("");
                match attachments.get(&a.id) {
                    Some(Some(path)) => md.push_str(&format!("- [{name}]({})\n", url_encode_path(path))),
                    Some(None) => md.push_str(&format!("- {name}（下載失敗）\n")),
                    None => match a.content_url.as_deref() {
                        Some(u) => md.push_str(&format!("- [{name}]({u})\n")),
                        None => md.push_str(&format!("- {name}\n")),
                    },
                }
            }
        }
    }
    Some(Rendered { title, markdown: md })
}
```

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --lib teams::render`
Expected: 6 passed。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/teams/render.rs
git commit -m "feat(teams): thread 轉 Markdown（frontmatter／回覆排序／附件連結）"
```

---

### Task 6: 同步狀態檔

**Files:**
- Modify: `src-tauri/src/teams/state.rs`

- [ ] **Step 1: 寫失敗測試**

```rust
//! 每個筆記本資料夾下的 `.teams/state.json`：記住各頻道的增量游標。
//! 放隱藏資料夾，知識庫的 scan_folder 會略過以 '.' 開頭的項目，不會被當文件索引。

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_file_loads_default() {
        let dir = tempdir().unwrap();
        assert!(SyncState::load(dir.path()).channels.is_empty());
    }

    #[test]
    fn save_then_load_round_trips_and_is_hidden() {
        let dir = tempdir().unwrap();
        let mut s = SyncState::default();
        s.channel_mut("t", "c").last_synced = Some("2026-11-01T00:00:00.000Z".into());
        s.save(dir.path()).unwrap();
        assert!(dir.path().join(".teams").join("state.json").exists());
        let back = SyncState::load(dir.path());
        assert_eq!(back.channel_mut("t", "c").last_synced.as_deref(), Some("2026-11-01T00:00:00.000Z"));
    }

    #[test]
    fn corrupt_file_falls_back_to_default() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".teams")).unwrap();
        std::fs::write(dir.path().join(".teams/state.json"), "{not json").unwrap();
        assert!(SyncState::load(dir.path()).channels.is_empty());
    }
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --lib teams::state`
Expected: 編譯失敗。

- [ ] **Step 3: 實作**

```rust
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChannelState {
    /// 上次成功同步看到的最大 lastModifiedDateTime（ISO 8601）。
    #[serde(default)]
    pub last_synced: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncState {
    #[serde(default)]
    pub channels: HashMap<String, ChannelState>,
}

fn state_path(root: &Path) -> PathBuf {
    root.join(".teams").join("state.json")
}

impl SyncState {
    /// 讀不到或壞掉都當成全新（結果是多做一次完整同步，不會丟資料）。
    pub fn load(root: &Path) -> Self {
        std::fs::read_to_string(state_path(root))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let path = state_path(root);
        std::fs::create_dir_all(path.parent().expect("has parent"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).expect("serializable"))?;
        std::fs::rename(&tmp, &path)
    }

    pub fn channel_mut(&mut self, team_id: &str, channel_id: &str) -> &mut ChannelState {
        self.channels.entry(format!("{team_id}/{channel_id}")).or_default()
    }
}
```

注意 `corrupt…` 與 `save_then_load…` 測試裡 `back.channel_mut` 需要 `back` 是 `mut`：把測試改成 `let mut back = …`。

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --lib teams::state`
Expected: 3 passed。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/teams/state.rs
git commit -m "feat(teams): 同步游標狀態檔（隱藏資料夾，不被知識庫索引）"
```

---

### Task 7: 單一頻道增量匯出

**Files:**
- Modify: `src-tauri/src/teams/export.rs`
- Create: `src-tauri/tests/teams_export.rs`

- [ ] **Step 1: 寫失敗測試** `src-tauri/tests/teams_export.rs`

```rust
use aiterm_lib::config::TeamsChannelSel;
use aiterm_lib::teams::export::{export_channel, ExportOptions};
use aiterm_lib::teams::graph::GraphClient;
use aiterm_lib::teams::state::ChannelState;
use serde_json::json;
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const T: &str = "t1";
const C: &str = "c1";

fn sel() -> TeamsChannelSel {
    TeamsChannelSel { team_id: T.into(), team_name: "研發".into(), channel_id: C.into(), channel_name: "一般".into() }
}

fn root_with_attachment() -> serde_json::Value {
    json!({
        "id": "100", "createdDateTime": "2026-11-20T10:00:00.000Z",
        "lastModifiedDateTime": "2026-11-20T10:00:00.000Z", "messageType": "message",
        "subject": null, "deletedDateTime": null,
        "from": {"user": {"displayName": "王小明"}},
        "body": {"contentType": "html", "content": "<p>部署流程？</p>"},
        "attachments": [{"id": "a1", "name": "spec.pdf", "contentUrl": "https://contoso.sharepoint.com/a.pdf"}],
        "webUrl": "https://teams/100"
    })
}

fn reply() -> serde_json::Value {
    json!({
        "id": "101", "createdDateTime": "2026-11-20T11:00:00.000Z",
        "lastModifiedDateTime": "2026-11-20T11:00:00.000Z", "messageType": "message",
        "deletedDateTime": null, "from": {"user": {"displayName": "李小華"}},
        "body": {"contentType": "html", "content": "<p>先跑 CI</p>"}, "attachments": []
    })
}

async fn mount_all(server: &MockServer, with_file: bool) {
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [root_with_attachment()]})))
        .mount(server).await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages/100/replies")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [reply()]})))
        .mount(server).await;
    let file = Mock::given(method("GET"))
        .and(path("/shares/u!aHR0cHM6Ly9jb250b3NvLnNoYXJlcG9pbnQuY29tL2EucGRm/driveItem/content"));
    if with_file {
        file.respond_with(ResponseTemplate::new(200).set_body_bytes(b"PDFDATA".to_vec())).mount(server).await;
    } else {
        file.respond_with(ResponseTemplate::new(403).set_body_string("no Files.Read.All")).mount(server).await;
    }
}

fn opts(att: bool, full: bool) -> ExportOptions {
    ExportOptions { include_attachments: att, full, rescan_days: 14 }
}

fn now() -> chrono::DateTime<chrono::Utc> {
    "2026-11-30T00:00:00Z".parse().unwrap()
}

#[tokio::test]
async fn first_sync_writes_thread_markdown_and_attachment() {
    let server = MockServer::start().await;
    mount_all(&server, true).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now()).await.unwrap();

    assert_eq!(rep.threads_written, 1);
    assert_eq!(rep.attachments_saved, 1);
    let ch = dir.path().join("teams").join("研發").join("一般");
    let md_file = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok())
        .map(|e| e.path()).find(|p| p.extension().map(|e| e == "md").unwrap_or(false)).unwrap();
    let md = std::fs::read_to_string(&md_file).unwrap();
    assert!(md.contains("部署流程？") && md.contains("先跑 CI"));
    assert!(md.contains("spec.pdf"));
    let stem = md_file.file_stem().unwrap().to_string_lossy().to_string();
    let att = ch.join(format!("{stem}.attachments")).join("spec.pdf");
    assert_eq!(std::fs::read(att).unwrap(), b"PDFDATA");
    assert_eq!(st.last_synced.as_deref(), Some("2026-11-20T10:00:00.000Z"));
    assert!(md_file.file_name().unwrap().to_string_lossy().ends_with("-100.md"));
}

#[tokio::test]
async fn second_sync_leaves_unchanged_file_untouched() {
    let server = MockServer::start().await;
    mount_all(&server, true).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now()).await.unwrap();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now()).await.unwrap();
    assert_eq!(rep.threads_written, 0);
    assert_eq!(rep.threads_unchanged, 1);
}

#[tokio::test]
async fn attachment_403_is_reported_and_text_still_written() {
    let server = MockServer::start().await;
    mount_all(&server, false).await;
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(true, false), now()).await.unwrap();
    assert_eq!(rep.threads_written, 1);
    assert_eq!(rep.attachments_failed, 1);
    assert!(rep.files_permission_missing);
    let ch = dir.path().join("teams").join("研發").join("一般");
    let md = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
        .find(|p| p.extension().map(|e| e == "md").unwrap_or(false)).unwrap();
    assert!(std::fs::read_to_string(md).unwrap().contains("spec.pdf（下載失敗）"));
}

#[tokio::test]
async fn attachments_off_skips_download_entirely() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [root_with_attachment()]})))
        .mount(&server).await;
    Mock::given(method("GET")).and(path(format!("/teams/{T}/channels/{C}/messages/100/replies")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .mount(&server).await;
    // 沒有掛 /shares：若實作去下載就會得到 404 並被算成 failed。
    let dir = tempdir().unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    let rep = export_channel(&g, dir.path(), &sel(), &mut st, &opts(false, false), now()).await.unwrap();
    assert_eq!(rep.attachments_saved + rep.attachments_failed, 0);
}

#[tokio::test]
async fn existing_file_name_is_reused_when_title_changes() {
    let server = MockServer::start().await;
    mount_all(&server, true).await;
    let dir = tempdir().unwrap();
    let ch = dir.path().join("teams").join("研發").join("一般");
    std::fs::create_dir_all(&ch).unwrap();
    std::fs::write(ch.join("2026-11-20-舊標題-100.md"), "old").unwrap();
    let g = GraphClient::new(&server.uri(), "tok");
    let mut st = ChannelState::default();
    export_channel(&g, dir.path(), &sel(), &mut st, &opts(false, false), now()).await.unwrap();
    let md_count = std::fs::read_dir(&ch).unwrap().filter_map(|e| e.ok())
        .filter(|e| e.path().extension().map(|x| x == "md").unwrap_or(false)).count();
    assert_eq!(md_count, 1, "不能因為標題變了就多出一份");
    assert!(std::fs::read_to_string(ch.join("2026-11-20-舊標題-100.md")).unwrap().contains("先跑 CI"));
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --test teams_export`
Expected: 編譯失敗（`export_channel` 不存在）。

- [ ] **Step 3: 實作** `src-tauri/src/teams/export.rs`

```rust
//! 單一頻道的增量匯出：抓訊息 → 抓回覆 → （選配）下載附件 → 渲染 → 內容有變才寫檔。
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, SecondsFormat, Utc};

use crate::config::TeamsChannelSel;
use crate::teams::graph::{GraphClient, GraphError, GraphMessage, MessageFilter};
use crate::teams::render::{render_thread, AttachmentOutcomes, ThreadCtx};
use crate::teams::sanitize::sanitize_component;
use crate::teams::state::ChannelState;

pub const RESCAN_DAYS: i64 = 14;

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub include_attachments: bool,
    /// true = 忽略游標，整個頻道重抓。
    pub full: bool,
    pub rescan_days: i64,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct ChannelReport {
    pub threads_written: usize,
    pub threads_unchanged: usize,
    pub attachments_saved: usize,
    pub attachments_failed: usize,
    /// 下載附件時被 403：多半是 Azure App 沒加 Files.Read.All 或沒同意。
    pub files_permission_missing: bool,
}

fn io_err(e: std::io::Error) -> GraphError {
    GraphError::Other(format!("寫檔失敗：{e}"))
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<bool> {
    if let Ok(old) = std::fs::read_to_string(path) {
        if old == content {
            return Ok(false);
        }
    }
    std::fs::write(path, content)?;
    Ok(true)
}

/// 同一個根訊息永遠寫同一個檔：標題改了也不要多出一份，所以先找結尾 `-{id}.md` 的既有檔。
fn md_path_for(dir: &Path, root: &GraphMessage, title: &str) -> PathBuf {
    let suffix = format!("-{}.md", root.id);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.filter_map(|e| e.ok()) {
            if e.file_name().to_string_lossy().ends_with(&suffix) {
                return e.path();
            }
        }
    }
    let date: String = root.created_date_time.chars().take(10).collect();
    let slug = sanitize_component(title, 40);
    dir.join(format!("{date}-{slug}-{}.md", sanitize_component(&root.id, 40)))
}

pub async fn export_channel(
    graph: &GraphClient,
    root_dir: &Path,
    sel: &TeamsChannelSel,
    state: &mut ChannelState,
    opts: &ExportOptions,
    now: DateTime<Utc>,
) -> Result<ChannelReport, GraphError> {
    let dir = root_dir
        .join("teams")
        .join(sanitize_component(&sel.team_name, 60))
        .join(sanitize_component(&sel.channel_name, 60));
    std::fs::create_dir_all(&dir).map_err(io_err)?;

    let since = if opts.full { None } else { state.last_synced.clone() };
    let mut roots = match since.as_deref() {
        Some(ts) => graph.list_root_messages(&sel.team_id, &sel.channel_id, MessageFilter::ModifiedSince(ts)).await?,
        None => graph.list_root_messages(&sel.team_id, &sel.channel_id, MessageFilter::All).await?,
    };
    if since.is_some() {
        // 回覆不一定會推進根訊息的 lastModifiedDateTime，所以近期建立的討論串一律重看。
        let start = (now - Duration::days(opts.rescan_days)).to_rfc3339_opts(SecondsFormat::Millis, true);
        for m in graph
            .list_root_messages(&sel.team_id, &sel.channel_id, MessageFilter::CreatedSince(&start))
            .await?
        {
            if !roots.iter().any(|r| r.id == m.id) {
                roots.push(m);
            }
        }
    }

    let ctx = ThreadCtx { team: &sel.team_name, channel: &sel.channel_name };
    let mut report = ChannelReport::default();
    let mut max_modified = state.last_synced.clone();

    for root in roots.iter().filter(|r| r.is_user_message()) {
        let modified = root.last_modified_date_time.clone().unwrap_or_else(|| root.created_date_time.clone());
        if max_modified.as_deref().map_or(true, |m| modified.as_str() > m) {
            max_modified = Some(modified);
        }

        let replies = graph.list_replies(&sel.team_id, &sel.channel_id, &root.id).await?;

        // 先用不含附件結果的渲染取得標題，決定檔名（含附件資料夾名稱）。
        let Some(probe) = render_thread(&ctx, root, &replies, &HashMap::new()) else { continue };
        let md_path = md_path_for(&dir, root, &probe.title);
        let stem = md_path.file_stem().unwrap_or_default().to_string_lossy().to_string();

        let mut outcomes: AttachmentOutcomes = HashMap::new();
        if opts.include_attachments {
            for msg in std::iter::once(root).chain(replies.iter()) {
                if msg.is_deleted() {
                    continue;
                }
                for a in &msg.attachments {
                    let (Some(name), Some(url)) = (a.name.as_deref(), a.content_url.as_deref()) else { continue };
                    let att_dir = dir.join(format!("{stem}.attachments"));
                    let file_name = sanitize_component(name, 80);
                    let target = att_dir.join(&file_name);
                    let rel = format!("{stem}.attachments/{file_name}");
                    if target.exists() {
                        outcomes.insert(a.id.clone(), Some(rel));
                        report.attachments_saved += 1;
                        continue;
                    }
                    match graph.download_shared_file(url).await {
                        Ok(bytes) => {
                            std::fs::create_dir_all(&att_dir).map_err(io_err)?;
                            std::fs::write(&target, bytes).map_err(io_err)?;
                            outcomes.insert(a.id.clone(), Some(rel));
                            report.attachments_saved += 1;
                        }
                        Err(e) => {
                            if matches!(e, GraphError::Forbidden(_)) {
                                report.files_permission_missing = true;
                            }
                            outcomes.insert(a.id.clone(), None);
                            report.attachments_failed += 1;
                        }
                    }
                }
            }
        }

        let Some(rendered) = render_thread(&ctx, root, &replies, &outcomes) else { continue };
        if write_if_changed(&md_path, &rendered.markdown).map_err(io_err)? {
            report.threads_written += 1;
        } else {
            report.threads_unchanged += 1;
        }
    }

    state.last_synced = max_modified;
    Ok(report)
}
```

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --test teams_export`
Expected: 5 passed。

- [ ] **Step 5: 證明測試會紅（突變）**

把 `md_path_for` 的「找既有檔」迴圈暫時拿掉，跑 `existing_file_name_is_reused_when_title_changes`，確認它**失敗**，再還原。

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/teams/export.rs src-tauri/tests/teams_export.rs
git commit -m "feat(teams): 單一頻道增量匯出（回覆重掃視窗／附件／內容不變不寫檔）"
```

---

### Task 8: 登入（PKCE＋loopback 回呼＋token 交換）

**Files:**
- Modify: `src-tauri/src/teams/auth.rs`
- Create: `src-tauri/tests/teams_auth.rs`

- [ ] **Step 1: 寫失敗測試** `src-tauri/tests/teams_auth.rs`

```rust
use std::time::Duration;

use aiterm_lib::teams::auth::{auth_url, exchange, refresh, scopes, wait_for_callback, Endpoints};
use aiterm_ai_oauth::Pkce;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn scopes_add_files_only_when_requested() {
    assert!(!scopes(false).contains("Files.Read.All"));
    assert!(scopes(true).contains("Files.Read.All"));
    assert!(scopes(false).contains("ChannelMessage.Read.All"));
    assert!(scopes(false).contains("offline_access"));
}

#[test]
fn auth_url_carries_pkce_and_redirect() {
    let ep = Endpoints { authority: "https://login.microsoftonline.com".into() };
    let p = Pkce::new();
    let url = auth_url(&ep, "tenant-1", "client-1", "http://localhost:5555", &p, &scopes(false));
    assert!(url.starts_with("https://login.microsoftonline.com/tenant-1/oauth2/v2.0/authorize?"));
    assert!(url.contains("client_id=client-1"));
    assert!(url.contains("response_type=code"));
    assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A5555"));
    assert!(url.contains(&format!("code_challenge={}", p.challenge)));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains(&format!("state={}", p.state)));
}

async fn hit(port: u16, request_line: &str) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(format!("{request_line}\r\nHost: localhost\r\n\r\n").as_bytes()).await.unwrap();
    let _ = s.shutdown().await;
}

#[tokio::test]
async fn callback_returns_code_when_state_matches() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { hit(port, "GET /?code=abc123&state=S1 HTTP/1.1").await });
    let code = wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap();
    assert_eq!(code, "abc123");
}

#[tokio::test]
async fn callback_rejects_state_mismatch() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { hit(port, "GET /?code=abc&state=EVIL HTTP/1.1").await });
    let err = wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap_err();
    assert!(err.contains("state"), "{err}");
}

#[tokio::test]
async fn callback_surfaces_azure_error() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        hit(port, "GET /?error=access_denied&error_description=AADSTS65001%3A+admin+consent&state=S1 HTTP/1.1").await
    });
    let err = wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap_err();
    assert!(err.contains("AADSTS65001"), "{err}");
}

#[tokio::test]
async fn callback_ignores_favicon_then_accepts_real_redirect() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        hit(port, "GET /favicon.ico HTTP/1.1").await;
        hit(port, "GET /?code=ok&state=S1 HTTP/1.1").await;
    });
    assert_eq!(wait_for_callback(l, "S1", Duration::from_secs(5)).await.unwrap(), "ok");
}

#[tokio::test]
async fn callback_times_out() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err = wait_for_callback(l, "S1", Duration::from_millis(100)).await.unwrap_err();
    assert!(err.contains("逾時"), "{err}");
}

#[tokio::test]
async fn exchange_posts_code_and_verifier() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=thecode"))
        .and(body_string_contains("code_verifier=ver"))
        .and(body_string_contains("client_id=cid"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"access_token": "AT", "refresh_token": "RT", "expires_in": 3600})))
        .mount(&server).await;
    let ep = Endpoints { authority: server.uri() };
    let t = exchange(&ep, "ten", "cid", "thecode", "ver", "http://localhost:1", &scopes(false)).await.unwrap();
    assert_eq!(t.access, "AT");
    assert_eq!(t.refresh.as_deref(), Some("RT"));
}

#[tokio::test]
async fn refresh_returns_new_tokens_and_error_text_on_failure() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token")).and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT2", "refresh_token": "RT2"})))
        .up_to_n_times(1).mount(&server).await;
    Mock::given(method("POST")).and(path("/ten/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({"error": "invalid_grant", "error_description": "AADSTS70008: expired"})))
        .mount(&server).await;
    let ep = Endpoints { authority: server.uri() };
    let ok = refresh(&ep, "ten", "cid", "RT", &scopes(false)).await.unwrap();
    assert_eq!(ok.refresh.as_deref(), Some("RT2"));
    let err = refresh(&ep, "ten", "cid", "RT2", &scopes(false)).await.unwrap_err();
    assert!(err.contains("AADSTS70008"), "{err}");
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cd src-tauri && cargo test -p app --test teams_auth`
Expected: 編譯失敗。

- [ ] **Step 3: 實作** `src-tauri/src/teams/auth.rs`

```rust
//! Microsoft identity platform 的授權碼＋PKCE 流程（公用用戶端，無 client secret）。
//! 回呼走 loopback `http://localhost:{port}`：Azure 對 localhost 的公用用戶端重新導向 URI 會忽略埠號。
use std::collections::HashMap;
use std::time::Duration;

use aiterm_ai_oauth::{Pkce, Tokens};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub struct Endpoints {
    /// 例如 `https://login.microsoftonline.com`；測試時指到 wiremock。
    pub authority: String,
}

impl Endpoints {
    pub fn production() -> Self {
        Self { authority: "https://login.microsoftonline.com".into() }
    }
}

const BASE_SCOPES: &str =
    "ChannelMessage.Read.All Team.ReadBasic.All Channel.ReadBasic.All User.Read offline_access";

pub fn scopes(include_files: bool) -> String {
    if include_files {
        format!("{BASE_SCOPES} Files.Read.All")
    } else {
        BASE_SCOPES.to_string()
    }
}

pub fn auth_url(ep: &Endpoints, tenant: &str, client_id: &str, redirect_uri: &str, p: &Pkce, scope: &str) -> String {
    let mut u = url::Url::parse(&format!("{}/{tenant}/oauth2/v2.0/authorize", ep.authority))
        .expect("authority + tenant form a valid url");
    u.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_mode", "query")
        .append_pair("scope", scope)
        .append_pair("code_challenge", &p.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &p.state)
        .append_pair("prompt", "select_account");
    u.to_string()
}

const DONE_PAGE: &str = concat!(
    "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>AITerm</title></head>",
    "<body style=\"font-family:sans-serif;text-align:center;padding:60px 20px\">",
    "<h2>登入完成</h2><p>可以關閉這個視窗回到 AITerm。</p></body></html>"
);

async fn respond(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
}

/// 等瀏覽器導回 loopback，回傳授權碼。比對 state；Azure 回 error 時帶出原因；逾時回錯誤。
/// 瀏覽器順手要的 /favicon.ico 之類（沒有 code 也沒有 error）直接略過，繼續等。
pub async fn wait_for_callback(listener: TcpListener, expected_state: &str, timeout: Duration) -> Result<String, String> {
    let work = async {
        loop {
            let (mut stream, _) = listener.accept().await.map_err(|e| format!("本機回呼伺服器錯誤：{e}"))?;
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let target = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
            let parsed = url::Url::parse(&format!("http://localhost{target}")).map_err(|e| e.to_string())?;
            let q: HashMap<String, String> = parsed.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();

            if let Some(err) = q.get("error") {
                respond(&mut stream, "400 Bad Request", "登入失敗，請回到 AITerm 查看原因。").await;
                let desc = q.get("error_description").cloned().unwrap_or_default();
                return Err(format!("登入被拒絕（{err}）：{desc}"));
            }
            let Some(code) = q.get("code") else {
                respond(&mut stream, "404 Not Found", "").await;
                continue;
            };
            if q.get("state").map(String::as_str) != Some(expected_state) {
                respond(&mut stream, "400 Bad Request", "state 不符，已拒絕。").await;
                return Err("state 不符：授權回應可能被竄改或已過期".to_string());
            }
            respond(&mut stream, "200 OK", DONE_PAGE).await;
            return Ok(code.clone());
        }
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| "登入逾時，請重試".to_string())?
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())
}

fn token_error(status: u16, body: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let desc = v["error_description"].as_str().or_else(|| v["error"].as_str()).unwrap_or(body);
    format!("Microsoft 登入失敗（HTTP {status}）：{}", desc.chars().take(300).collect::<String>())
}

async fn post_token(ep: &Endpoints, tenant: &str, form: &[(&str, &str)]) -> Result<Tokens, String> {
    let resp = http()?
        .post(format!("{}/{tenant}/oauth2/v2.0/token", ep.authority))
        .form(form)
        .send()
        .await
        .map_err(|e| format!("無法連線到 Microsoft：{e}"))?;
    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(token_error(status.as_u16(), &body));
    }
    serde_json::from_str(&body).map_err(|e| format!("token 回應格式錯誤：{e}"))
}

pub async fn exchange(
    ep: &Endpoints, tenant: &str, client_id: &str, code: &str, verifier: &str, redirect_uri: &str, scope: &str,
) -> Result<Tokens, String> {
    post_token(ep, tenant, &[
        ("grant_type", "authorization_code"), ("client_id", client_id), ("code", code),
        ("redirect_uri", redirect_uri), ("code_verifier", verifier), ("scope", scope),
    ]).await
}

pub async fn refresh(ep: &Endpoints, tenant: &str, client_id: &str, refresh_token: &str, scope: &str) -> Result<Tokens, String> {
    post_token(ep, tenant, &[
        ("grant_type", "refresh_token"), ("client_id", client_id),
        ("refresh_token", refresh_token), ("scope", scope),
    ]).await
}
```

- [ ] **Step 4: 跑測試確認通過**

Run: `cd src-tauri && cargo test -p app --test teams_auth`
Expected: 9 passed。

- [ ] **Step 5: 證明 state 檢查會紅（突變）**

暫時把 `state` 比對拿掉，跑 `callback_rejects_state_mismatch`，確認**失敗**，再還原。

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/teams/auth.rs src-tauri/tests/teams_auth.rs
git commit -m "feat(teams): Microsoft PKCE 登入（loopback 回呼／state 驗證／token 交換與續期）"
```

---

### Task 9: Tauri commands

**Files:**
- Create: `src-tauri/src/commands/teams.rs`
- Modify: `src-tauri/src/commands/mod.rs`（加 `pub mod teams;`）
- Modify: `src-tauri/src/lib.rs`（`use` 清單與 `invoke_handler`，約第 60–70 行與第 684–694 行）

這層是 Tauri 膠水，邏輯都已在前面 Task 以測試覆蓋；這裡以 `cargo check` 與後面的實機驗收把關。

- [ ] **Step 1: 實作** `src-tauri/src/commands/teams.rs`

```rust
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::config::{ConfigStore, TeamsConfig};
use crate::db::knowledge_base as kb_db;
use crate::secret::SecretStore;
use crate::teams::auth::{self, Endpoints};
use crate::teams::export::{export_channel, ChannelReport, ExportOptions, RESCAN_DAYS};
use crate::teams::graph::{GraphClient, GraphError, GRAPH_BASE};
use crate::teams::state::SyncState;

const REFRESH_KEY: &str = "teams:refresh_token";

#[derive(Debug, Serialize)]
pub struct NamedItem {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default, Serialize)]
pub struct TeamsSyncSummary {
    pub channels_ok: usize,
    pub channels_failed: usize,
    pub threads_written: usize,
    pub threads_unchanged: usize,
    pub attachments_saved: usize,
    pub attachments_failed: usize,
    pub files_permission_missing: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TeamsSyncEvent {
    Progress { index: usize, total: usize, channel_name: String },
}

pub const TEAMS_SYNC_EVENT: &str = "teams-sync-event";

fn require_ids(cfg: &TeamsConfig) -> Result<(), String> {
    if cfg.client_id.trim().is_empty() || cfg.tenant_id.trim().is_empty() {
        return Err("請先填寫並儲存用戶端 ID 與租用戶 ID".to_string());
    }
    Ok(())
}

#[tauri::command]
pub fn teams_get_config(config: State<'_, Arc<ConfigStore>>) -> TeamsConfig {
    config.get().teams
}

#[tauri::command]
pub fn teams_save_config(new_cfg: TeamsConfig, config: State<'_, Arc<ConfigStore>>) -> Result<(), String> {
    config.update(|c| c.teams = new_cfg).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn teams_status(secrets: State<'_, Arc<SecretStore>>) -> bool {
    secrets.has(REFRESH_KEY)
}

#[tauri::command]
pub fn teams_logout(secrets: State<'_, Arc<SecretStore>>) -> Result<(), String> {
    secrets.delete(REFRESH_KEY).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn teams_login(
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<(), String> {
    let cfg = config.get().teams;
    require_ids(&cfg)?;
    let scope = auth::scopes(cfg.include_attachments);
    let ep = Endpoints::production();
    let pkce = aiterm_ai_oauth::Pkce::new();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("無法啟動本機回呼伺服器：{e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://localhost:{port}");

    let url = auth::auth_url(&ep, cfg.tenant_id.trim(), cfg.client_id.trim(), &redirect, &pkce, &scope);
    crate::commands::provider::open_browser(&url);

    let code = auth::wait_for_callback(listener, &pkce.state, std::time::Duration::from_secs(180)).await?;
    let tokens = auth::exchange(
        &ep, cfg.tenant_id.trim(), cfg.client_id.trim(), &code, &pkce.verifier, &redirect, &scope,
    ).await?;
    let refresh = tokens.refresh.ok_or("Microsoft 沒有回傳 refresh token（請確認已授權 offline_access）")?;
    secrets.set(REFRESH_KEY, &refresh).map_err(|e| e.to_string())
}

/// 用 refresh token 換一把新的 access token，並把輪替後的 refresh token 存回 keyring。
async fn fresh_access_token(config: &ConfigStore, secrets: &SecretStore) -> Result<String, String> {
    let cfg = config.get().teams;
    require_ids(&cfg)?;
    let rt = secrets
        .get(REFRESH_KEY)
        .map_err(|e| e.to_string())?
        .ok_or("尚未登入 Microsoft，請先登入")?;
    let tokens = auth::refresh(
        &Endpoints::production(), cfg.tenant_id.trim(), cfg.client_id.trim(), &rt,
        &auth::scopes(cfg.include_attachments),
    ).await.map_err(|e| {
        if cfg.include_attachments {
            format!("{e}\n（若剛開啟「附件」，需先登出再重新登入，才會要求檔案權限）")
        } else {
            e
        }
    })?;
    if let Some(new_rt) = tokens.refresh.as_deref() {
        secrets.set(REFRESH_KEY, new_rt).map_err(|e| e.to_string())?;
    }
    Ok(tokens.access)
}

#[tauri::command]
pub async fn teams_list_teams(
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<Vec<NamedItem>, String> {
    let token = fresh_access_token(&config, &secrets).await?;
    let g = GraphClient::new(GRAPH_BASE, &token);
    let teams = g.list_teams().await.map_err(|e| e.to_string())?;
    Ok(teams.into_iter().map(|t| NamedItem { id: t.id, name: t.display_name }).collect())
}

#[tauri::command]
pub async fn teams_list_channels(
    team_id: String,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
) -> Result<Vec<NamedItem>, String> {
    let token = fresh_access_token(&config, &secrets).await?;
    let g = GraphClient::new(GRAPH_BASE, &token);
    let chans = g.list_channels(&team_id).await.map_err(|e| e.to_string())?;
    Ok(chans.into_iter().map(|c| NamedItem { id: c.id, name: c.display_name }).collect())
}

#[tauri::command]
pub async fn teams_sync(
    full: bool,
    app: AppHandle,
    config: State<'_, Arc<ConfigStore>>,
    secrets: State<'_, Arc<SecretStore>>,
    kb: State<'_, kb_db::KnowledgeBaseDb>,
) -> Result<TeamsSyncSummary, String> {
    let cfg = config.get().teams;
    let notebook_id = cfg.notebook_id.clone().ok_or("請先選擇要寫入的筆記本")?;
    if cfg.channels.is_empty() {
        return Err("請先勾選至少一個頻道".to_string());
    }
    let notebook = kb_db::get_notebook(&kb.pool, &notebook_id)
        .await
        .map_err(|_| format!("找不到筆記本: {notebook_id}"))?;
    let root = std::path::PathBuf::from(&notebook.folder_path);

    let token = fresh_access_token(&config, &secrets).await?;
    let graph = GraphClient::new(GRAPH_BASE, &token);
    let opts = ExportOptions { include_attachments: cfg.include_attachments, full, rescan_days: RESCAN_DAYS };

    let mut state = SyncState::load(&root);
    let mut sum = TeamsSyncSummary::default();
    let total = cfg.channels.len();

    for (i, sel) in cfg.channels.iter().enumerate() {
        let _ = app.emit(TEAMS_SYNC_EVENT, TeamsSyncEvent::Progress {
            index: i + 1, total, channel_name: sel.channel_name.clone(),
        });
        let ch_state = state.channel_mut(&sel.team_id, &sel.channel_id);
        match export_channel(&graph, &root, sel, ch_state, &opts, chrono::Utc::now()).await {
            Ok(ChannelReport {
                threads_written, threads_unchanged, attachments_saved, attachments_failed, files_permission_missing,
            }) => {
                sum.channels_ok += 1;
                sum.threads_written += threads_written;
                sum.threads_unchanged += threads_unchanged;
                sum.attachments_saved += attachments_saved;
                sum.attachments_failed += attachments_failed;
                sum.files_permission_missing |= files_permission_missing;
            }
            Err(GraphError::Unauthorized) => return Err(GraphError::Unauthorized.to_string()),
            Err(e) => {
                sum.channels_failed += 1;
                sum.errors.push(format!("{}／{}：{e}", sel.team_name, sel.channel_name));
            }
        }
        // 每個頻道做完就存游標：後面頻道失敗不會害前面白做。
        state.save(&root).map_err(|e| format!("無法寫入同步狀態：{e}"))?;
    }
    Ok(sum)
}
```

在 `commands/mod.rs` 加 `pub mod teams;`。在 `lib.rs` 的 `use … commands::{…}` 清單加：

```rust
    teams::{
        teams_get_config, teams_save_config, teams_status, teams_login, teams_logout,
        teams_list_teams, teams_list_channels, teams_sync,
    },
```

並在 `invoke_handler` 的 `kb_list_embedding_models` 附近補上這八個名字。

若 `crate::commands::provider::open_browser` 因可見性編譯失敗（它是 `pub(crate)`，同 crate 應可用），照編譯器訊息處理，不要複製一份。

- [ ] **Step 2: 編譯檢查**

Run: `cd src-tauri && cargo check -p app --tests`
Expected: 無錯誤。若 `secrets.has` 簽名不同（回傳 bool 以外），依 `src/secret/mod.rs:121` 調整。

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/commands/teams.rs src-tauri/src/commands/mod.rs src-tauri/src/lib.rs
git commit -m "feat(teams): Tauri commands（登入／頻道清單／同步）"
```

---

### Task 10: 前端 IPC 包裝

**Files:**
- Create: `src/ipc/teams.ts`
- Create: `src/ipc/teams.test.ts`

- [ ] **Step 1: 寫失敗測試** `src/ipc/teams.test.ts`

```ts
import { describe, it, expect, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  teamsGetConfig, teamsSaveConfig, teamsStatus, teamsLogin, teamsLogout,
  teamsListTeams, teamsListChannels, teamsSync, type TeamsConfig,
} from "./teams";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const CFG: TeamsConfig = {
  client_id: "c", tenant_id: "t", notebook_id: "nb", include_attachments: true,
  channels: [{ team_id: "t1", team_name: "T", channel_id: "c1", channel_name: "C" }],
};

describe("teams ipc", () => {
  it("get/save config", async () => {
    vi.mocked(invoke).mockResolvedValue(CFG);
    await teamsGetConfig();
    expect(invoke).toHaveBeenCalledWith("teams_get_config");
    await teamsSaveConfig(CFG);
    expect(invoke).toHaveBeenCalledWith("teams_save_config", { newCfg: CFG });
  });

  it("status/login/logout", async () => {
    vi.mocked(invoke).mockResolvedValue(true);
    await teamsStatus();
    expect(invoke).toHaveBeenCalledWith("teams_status");
    await teamsLogin();
    expect(invoke).toHaveBeenCalledWith("teams_login");
    await teamsLogout();
    expect(invoke).toHaveBeenCalledWith("teams_logout");
  });

  it("lists teams and channels", async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    await teamsListTeams();
    expect(invoke).toHaveBeenCalledWith("teams_list_teams");
    await teamsListChannels("t1");
    expect(invoke).toHaveBeenCalledWith("teams_list_channels", { teamId: "t1" });
  });

  it("sync passes the full flag", async () => {
    vi.mocked(invoke).mockResolvedValue({});
    await teamsSync(true);
    expect(invoke).toHaveBeenCalledWith("teams_sync", { full: true });
  });
});
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `npx vitest run src/ipc/teams.test.ts`
Expected: 失敗，找不到 `./teams`。

- [ ] **Step 3: 實作** `src/ipc/teams.ts`

```ts
import { invoke } from "@tauri-apps/api/core";

export interface TeamsChannelSel {
  team_id: string;
  team_name: string;
  channel_id: string;
  channel_name: string;
}

export interface TeamsConfig {
  client_id: string;
  tenant_id: string;
  notebook_id: string | null;
  include_attachments: boolean;
  channels: TeamsChannelSel[];
}

export interface NamedItem {
  id: string;
  name: string;
}

export interface TeamsSyncSummary {
  channels_ok: number;
  channels_failed: number;
  threads_written: number;
  threads_unchanged: number;
  attachments_saved: number;
  attachments_failed: number;
  files_permission_missing: boolean;
  errors: string[];
}

export type TeamsSyncEvent = { kind: "progress"; index: number; total: number; channel_name: string };
export const TEAMS_SYNC_EVENT = "teams-sync-event";

export const teamsGetConfig = () => invoke<TeamsConfig>("teams_get_config");
export const teamsSaveConfig = (newCfg: TeamsConfig) => invoke<void>("teams_save_config", { newCfg });
export const teamsStatus = () => invoke<boolean>("teams_status");
export const teamsLogin = () => invoke<void>("teams_login");
export const teamsLogout = () => invoke<void>("teams_logout");
export const teamsListTeams = () => invoke<NamedItem[]>("teams_list_teams");
export const teamsListChannels = (teamId: string) => invoke<NamedItem[]>("teams_list_channels", { teamId });
export const teamsSync = (full: boolean) => invoke<TeamsSyncSummary>("teams_sync", { full });
```

- [ ] **Step 4: 跑測試確認通過**

Run: `npx vitest run src/ipc/teams.test.ts`
Expected: 4 passed。

- [ ] **Step 5: Commit**

```bash
git add src/ipc/teams.ts src/ipc/teams.test.ts
git commit -m "feat(teams): 前端 IPC 包裝"
```

---

### Task 11: i18n 字串（兩個語系都補）

**Files:**
- Modify: `src/lib/i18n.ts`（zhTW 在 `kb_unsynced_prompt` 之後；enRaw 在對應英文 `kb_unsynced_prompt` 之後）

- [ ] **Step 1: 在 zhTW 物件補**

在 zhTW 的 `kb_sync_summary` / `kb_unsynced_prompt` 附近加入：

```ts
    teams_button: "Teams",
    teams_dialog_title: "從 Teams 匯入",
    teams_intro: "把 Teams 頻道的訊息匯出成 Markdown 放進這個筆記本，再一併索引。需要先在 Azure 註冊 App。",
    teams_client_id: "應用程式（用戶端）識別碼",
    teams_tenant_id: "目錄（租用戶）識別碼",
    teams_save: "儲存",
    teams_login: "登入 Microsoft",
    teams_logout: "登出",
    teams_logged_in: "已登入",
    teams_not_logged_in: "尚未登入",
    teams_load_teams: "載入團隊",
    teams_pick_team: "選擇團隊",
    teams_channels: "頻道",
    teams_include_attachments: "同時下載附件與 SharePoint 檔案",
    teams_attachments_hint: "需要 Azure App 有 Files.Read.All 權限；剛開啟時請先登出再重新登入。",
    teams_full_resync: "完整重新同步（忽略上次進度）",
    teams_sync: "同步並索引",
    teams_syncing: (index: number, total: number, name: string) => `匯出中 ${index}/${total}：${name}`,
    teams_indexing: "匯出完成，正在建立索引…",
    teams_done: (written: number, unchanged: number, failed: number) => `已更新 ${written} 個討論串、${unchanged} 個沒有變動、${failed} 個頻道失敗`,
    teams_files_permission_missing: "附件下載被拒絕：請在 Azure 為此 App 加上 Files.Read.All 並授與管理員同意，再重新登入。",
    teams_need_ids: "請先填寫並儲存兩個識別碼",
    teams_no_channels: "請至少勾選一個頻道",
    teams_close: "關閉",
```

- [ ] **Step 2: 在 enRaw 物件補相同的鍵**

```ts
    teams_button: "Teams",
    teams_dialog_title: "Import from Teams",
    teams_intro: "Export Teams channel messages as Markdown into this notebook and index them. You need to register an app in Azure first.",
    teams_client_id: "Application (client) ID",
    teams_tenant_id: "Directory (tenant) ID",
    teams_save: "Save",
    teams_login: "Sign in to Microsoft",
    teams_logout: "Sign out",
    teams_logged_in: "Signed in",
    teams_not_logged_in: "Not signed in",
    teams_load_teams: "Load teams",
    teams_pick_team: "Select a team",
    teams_channels: "Channels",
    teams_include_attachments: "Also download attachments and SharePoint files",
    teams_attachments_hint: "Requires the Files.Read.All permission on the Azure app; sign out and back in after enabling.",
    teams_full_resync: "Full resync (ignore previous progress)",
    teams_sync: "Sync and index",
    teams_syncing: (index: number, total: number, name: string) => `Exporting ${index}/${total}: ${name}`,
    teams_indexing: "Export done, indexing…",
    teams_done: (written: number, unchanged: number, failed: number) => `${written} threads updated, ${unchanged} unchanged, ${failed} channels failed`,
    teams_files_permission_missing: "Attachment download was denied: add Files.Read.All to the Azure app, grant admin consent, then sign in again.",
    teams_need_ids: "Fill in and save both IDs first",
    teams_no_channels: "Select at least one channel",
    teams_close: "Close",
```

- [ ] **Step 3: 型別檢查與語系測試**

Run: `npx tsc -b && npx vitest run src/lib`
Expected: 通過，包含既有的語系漂移測試（它比對 `localeSources`，漏補其中一邊會紅）。

- [ ] **Step 4: Commit**

```bash
git add src/lib/i18n.ts
git commit -m "feat(teams): i18n 字串（zh-TW／en）"
```

---

### Task 12: Teams 同步對話框與側欄入口

**Files:**
- Create: `src/components/KnowledgeBaseView/TeamsSyncDialog.tsx`
- Create: `src/components/KnowledgeBaseView/TeamsSyncDialog.test.tsx`
- Modify: `src/components/KnowledgeBaseView/NotebookSidebar.tsx`（加 `onTeams` prop 與按鈕）
- Modify: `src/components/KnowledgeBaseView/index.tsx`（掛載對話框）

- [ ] **Step 1: 寫失敗測試** `TeamsSyncDialog.test.tsx`

```tsx
import { render, screen, waitFor, fireEvent } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { TeamsSyncDialog } from "./TeamsSyncDialog";
import { LocaleProvider } from "../../contexts/LocaleContext";
import type { Notebook } from "../../ipc/knowledgeBase";

vi.mock("../../ipc/teams", () => ({
  teamsGetConfig: vi.fn(), teamsSaveConfig: vi.fn(), teamsStatus: vi.fn(), teamsLogin: vi.fn(),
  teamsLogout: vi.fn(), teamsListTeams: vi.fn(), teamsListChannels: vi.fn(), teamsSync: vi.fn(),
  TEAMS_SYNC_EVENT: "teams-sync-event",
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));

import * as ipc from "../../ipc/teams";

const NB: Notebook = {
  id: "nb-1", name: "公司知識", folder_path: "/tmp/kb", embed_provider_id: "p", embed_model: "m",
  embed_dim: 3, last_synced_at: null, created_at: "",
};

const BASE_CFG = {
  client_id: "cid", tenant_id: "tid", notebook_id: null, include_attachments: false, channels: [],
};

function renderDialog(onSyncNotebook = vi.fn().mockResolvedValue(undefined)) {
  render(
    <LocaleProvider>
      <TeamsSyncDialog notebook={NB} onClose={vi.fn()} onSyncNotebook={onSyncNotebook} />
    </LocaleProvider>,
  );
  return onSyncNotebook;
}

describe("TeamsSyncDialog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(ipc.teamsGetConfig).mockResolvedValue(BASE_CFG);
    vi.mocked(ipc.teamsSaveConfig).mockResolvedValue(undefined);
  });

  it("shows the login button when not signed in and hides the sync button", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(false);
    renderDialog();
    expect(await screen.findByRole("button", { name: "登入 Microsoft" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "同步並索引" })).toBeNull();
  });

  it("after login lists channels, syncs, then triggers the notebook index sync", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsListTeams).mockResolvedValue([{ id: "t1", name: "研發" }]);
    vi.mocked(ipc.teamsListChannels).mockResolvedValue([{ id: "c1", name: "一般" }]);
    vi.mocked(ipc.teamsSync).mockResolvedValue({
      channels_ok: 1, channels_failed: 0, threads_written: 3, threads_unchanged: 0,
      attachments_saved: 0, attachments_failed: 0, files_permission_missing: false, errors: [],
    });
    const onSyncNotebook = renderDialog();

    fireEvent.click(await screen.findByRole("button", { name: "載入團隊" }));
    fireEvent.change(await screen.findByRole("combobox"), { target: { value: "t1" } });
    fireEvent.click(await screen.findByLabelText("一般"));
    fireEvent.click(screen.getByRole("button", { name: "同步並索引" }));

    await waitFor(() => expect(ipc.teamsSync).toHaveBeenCalledWith(false));
    await waitFor(() => expect(onSyncNotebook).toHaveBeenCalledWith("nb-1"));
    // 勾選結果與筆記本綁定要先存起來，後端才讀得到。
    const saved = vi.mocked(ipc.teamsSaveConfig).mock.calls.at(-1)![0];
    expect(saved.notebook_id).toBe("nb-1");
    expect(saved.channels).toEqual([
      { team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般" },
    ]);
  });

  it("shows the Files.Read.All hint when the backend reports missing permission", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    vi.mocked(ipc.teamsGetConfig).mockResolvedValue({
      ...BASE_CFG, include_attachments: true, notebook_id: "nb-1",
      channels: [{ team_id: "t1", team_name: "研發", channel_id: "c1", channel_name: "一般" }],
    });
    vi.mocked(ipc.teamsSync).mockResolvedValue({
      channels_ok: 1, channels_failed: 0, threads_written: 1, threads_unchanged: 0,
      attachments_saved: 0, attachments_failed: 2, files_permission_missing: true, errors: [],
    });
    renderDialog();
    fireEvent.click(await screen.findByRole("button", { name: "同步並索引" }));
    expect(await screen.findByText(/Files\.Read\.All/)).toBeTruthy();
  });

  it("refuses to sync with no channel selected", async () => {
    vi.mocked(ipc.teamsStatus).mockResolvedValue(true);
    renderDialog();
    fireEvent.click(await screen.findByRole("button", { name: "同步並索引" }));
    expect(await screen.findByText("請至少勾選一個頻道")).toBeTruthy();
    expect(ipc.teamsSync).not.toHaveBeenCalled();
  });
});
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `npx vitest run src/components/KnowledgeBaseView/TeamsSyncDialog.test.tsx`
Expected: 失敗，找不到 `./TeamsSyncDialog`。

- [ ] **Step 3: 實作** `TeamsSyncDialog.tsx`

先 `grep -n "dialog\|modal" src/components/KnowledgeBaseView/NotebookCreateDialog.tsx` 取得它使用的外層 className，下面沿用相同的 className（不要新造樣式）。

```tsx
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useLocale } from "../../contexts/LocaleContext";
import type { Notebook } from "../../ipc/knowledgeBase";
import {
  teamsGetConfig, teamsSaveConfig, teamsStatus, teamsLogin, teamsLogout,
  teamsListTeams, teamsListChannels, teamsSync, TEAMS_SYNC_EVENT,
  type TeamsConfig, type TeamsChannelSel, type NamedItem, type TeamsSyncEvent,
} from "../../ipc/teams";

interface Props {
  notebook: Notebook;
  onClose: () => void;
  /** 匯出完成後接著做既有的筆記本索引同步（與側欄「同步」同一條路）。 */
  onSyncNotebook: (id: string) => Promise<void> | void;
}

const EMPTY: TeamsConfig = {
  client_id: "", tenant_id: "", notebook_id: null, include_attachments: false, channels: [],
};

export function TeamsSyncDialog({ notebook, onClose, onSyncNotebook }: Props) {
  const { t } = useLocale();
  const mounted = useRef(true);
  const [cfg, setCfg] = useState<TeamsConfig>(EMPTY);
  const [loggedIn, setLoggedIn] = useState(false);
  const [teams, setTeams] = useState<NamedItem[]>([]);
  const [teamId, setTeamId] = useState("");
  const [channels, setChannels] = useState<NamedItem[]>([]);
  const [full, setFull] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  useEffect(() => {
    void (async () => {
      const [c, s] = await Promise.all([teamsGetConfig(), teamsStatus()]);
      if (!mounted.current) return;
      setCfg(c);
      setLoggedIn(s);
    })();
  }, []);

  // 後端逐頻道回報進度。unlisten 要在卸載時呼叫，否則同一事件會被處理兩次（見 memory：listener 沒 unlisten）。
  useEffect(() => {
    let un: (() => void) | undefined;
    let cancelled = false;
    void listen<TeamsSyncEvent>(TEAMS_SYNC_EVENT, (e) => {
      if (e.payload.kind === "progress" && mounted.current) {
        setMessage(t.teams_syncing(e.payload.index, e.payload.total, e.payload.channel_name));
      }
    }).then((fn) => { if (cancelled) fn(); else un = fn; });
    return () => { cancelled = true; un?.(); };
  }, [t]);

  const run = useCallback(async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try { await fn(); } catch (e) { if (mounted.current) setError(typeof e === "string" ? e : String((e as Error)?.message ?? e)); }
    finally { if (mounted.current) setBusy(false); }
  }, []);

  const save = (next: TeamsConfig) => teamsSaveConfig(next);

  const onSaveIds = () => run(async () => { await save(cfg); setMessage(null); });

  const onLogin = () => run(async () => {
    if (!cfg.client_id.trim() || !cfg.tenant_id.trim()) throw t.teams_need_ids;
    await save(cfg);
    await teamsLogin();
    if (mounted.current) setLoggedIn(true);
  });

  const onLogout = () => run(async () => { await teamsLogout(); if (mounted.current) setLoggedIn(false); });

  const onLoadTeams = () => run(async () => { const list = await teamsListTeams(); if (mounted.current) setTeams(list); });

  const onPickTeam = (id: string) => {
    setTeamId(id);
    setChannels([]);
    if (!id) return;
    void run(async () => { const list = await teamsListChannels(id); if (mounted.current) setChannels(list); });
  };

  const isSelected = (channelId: string) => cfg.channels.some((c) => c.channel_id === channelId);

  const toggleChannel = (ch: NamedItem) => {
    const team = teams.find((x) => x.id === teamId);
    if (!team) return;
    setCfg((prev) => {
      const exists = prev.channels.some((c) => c.channel_id === ch.id);
      const sel: TeamsChannelSel = { team_id: team.id, team_name: team.name, channel_id: ch.id, channel_name: ch.name };
      return { ...prev, channels: exists ? prev.channels.filter((c) => c.channel_id !== ch.id) : [...prev.channels, sel] };
    });
  };

  const onSync = () => run(async () => {
    if (cfg.channels.length === 0) throw t.teams_no_channels;
    const next = { ...cfg, notebook_id: notebook.id };
    await save(next);
    setCfg(next);
    const sum = await teamsSync(full);
    if (!mounted.current) return;
    setMessage(t.teams_indexing);
    await onSyncNotebook(notebook.id);
    if (!mounted.current) return;
    const lines = [t.teams_done(sum.threads_written, sum.threads_unchanged, sum.channels_failed)];
    if (sum.files_permission_missing) lines.push(t.teams_files_permission_missing);
    lines.push(...sum.errors);
    setMessage(lines.join("\n"));
  });

  return (
    <div className="kb-dialog-backdrop" role="dialog" aria-label={t.teams_dialog_title}>
      <div className="kb-dialog">
        <h3>{t.teams_dialog_title} — {notebook.name}</h3>
        <p>{t.teams_intro}</p>

        <label>{t.teams_client_id}
          <input value={cfg.client_id} onChange={(e) => setCfg({ ...cfg, client_id: e.target.value })} />
        </label>
        <label>{t.teams_tenant_id}
          <input value={cfg.tenant_id} onChange={(e) => setCfg({ ...cfg, tenant_id: e.target.value })} />
        </label>
        <label>
          <input type="checkbox" checked={cfg.include_attachments}
            onChange={(e) => setCfg({ ...cfg, include_attachments: e.target.checked })} />
          {t.teams_include_attachments}
        </label>
        <small>{t.teams_attachments_hint}</small>
        <div>
          <button className="aiterm-btn aiterm-btn--sm" onClick={onSaveIds} disabled={busy}>{t.teams_save}</button>
          {loggedIn
            ? <>
                <span> {t.teams_logged_in} </span>
                <button className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={onLogout} disabled={busy}>{t.teams_logout}</button>
              </>
            : <>
                <span> {t.teams_not_logged_in} </span>
                <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={onLogin} disabled={busy}>{t.teams_login}</button>
              </>}
        </div>

        {loggedIn && (
          <>
            <div>
              <button className="aiterm-btn aiterm-btn--sm" onClick={onLoadTeams} disabled={busy}>{t.teams_load_teams}</button>
              {teams.length > 0 && (
                <select value={teamId} onChange={(e) => onPickTeam(e.target.value)} aria-label={t.teams_pick_team}>
                  <option value="">{t.teams_pick_team}</option>
                  {teams.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
                </select>
              )}
            </div>
            {channels.length > 0 && (
              <fieldset>
                <legend>{t.teams_channels}</legend>
                {channels.map((ch) => (
                  <label key={ch.id}>
                    <input type="checkbox" checked={isSelected(ch.id)} onChange={() => toggleChannel(ch)} />
                    {ch.name}
                  </label>
                ))}
              </fieldset>
            )}
            {cfg.channels.length > 0 && (
              <small>{cfg.channels.map((c) => `${c.team_name}／${c.channel_name}`).join("、")}</small>
            )}
            <label>
              <input type="checkbox" checked={full} onChange={(e) => setFull(e.target.checked)} />
              {t.teams_full_resync}
            </label>
            <button className="aiterm-btn aiterm-btn--primary aiterm-btn--sm" onClick={onSync} disabled={busy}>
              {t.teams_sync}
            </button>
          </>
        )}

        {message && <pre style={{ whiteSpace: "pre-wrap" }}>{message}</pre>}
        {error && <pre role="alert" style={{ whiteSpace: "pre-wrap" }}>{error}</pre>}
        <button className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm" onClick={onClose}>{t.teams_close}</button>
      </div>
    </div>
  );
}
```

注意：`teams_no_channels` 測試預期的是頁面上找得到該字串；`run` 的 catch 在遇到 `throw t.teams_no_channels`（字串）時會把它設為 `error`，測試用 `findByText` 即可抓到。

- [ ] **Step 4: 側欄入口與掛載**

`NotebookSidebar.tsx`：`Props` 加 `onTeams: (id: string) => void;`，解構加入，並在「同步」按鈕之後加：

```tsx
                <button
                  className="aiterm-btn aiterm-btn--ghost aiterm-btn--sm"
                  onClick={() => onTeams(nb.id)}
                  disabled={isSyncing}
                >
                  {t.teams_button}
                </button>
```

`index.tsx`：先 `grep -n "onSync\|useNotebooks\|NotebookSidebar" src/components/KnowledgeBaseView/index.tsx` 找出目前傳給 `NotebookSidebar` 的 `onSync` 實際引用的函式（來自 `useNotebooks`）。新增：

```tsx
const [teamsNotebookId, setTeamsNotebookId] = useState<string | null>(null);
```

`<NotebookSidebar … onTeams={setTeamsNotebookId} />`，並在回傳的 JSX 內（與 `NotebookCreateDialog` 同層）：

```tsx
{teamsNotebookId && (() => {
  const nb = notebooks.find((n) => n.id === teamsNotebookId);
  return nb ? (
    <TeamsSyncDialog
      notebook={nb}
      onClose={() => setTeamsNotebookId(null)}
      onSyncNotebook={syncNotebookFn /* 換成上一步 grep 到的、側欄 onSync 用的同一個函式 */}
    />
  ) : null;
})()}
```

並補 `import { TeamsSyncDialog } from "./TeamsSyncDialog";`。`NotebookSidebar.test.tsx` 既有測試若因必填 `onTeams` 而編譯失敗，在它們的 props 補 `onTeams={vi.fn()}`。

- [ ] **Step 5: 跑測試與型別檢查**

Run: `npx vitest run src/components/KnowledgeBaseView && npx tsc -b && npm run lint`
Expected: 全綠，無型別／lint 錯誤。

- [ ] **Step 6: 證明對話框測試會紅（突變）**

暫時把 `onSync` 裡的 `await onSyncNotebook(notebook.id)` 註解掉，跑第二個測試，確認它**失敗**，再還原。

- [ ] **Step 7: Commit**

```bash
git add src/components/KnowledgeBaseView src/lib/i18n.ts
git commit -m "feat(teams): 筆記本側欄 Teams 匯入對話框"
```

---

### Task 13: 全量驗證與實機驗收

**Files:** 無新增。

- [ ] **Step 1: 全量自動化驗證**

Run（逐一，看每一行 `test result:`）：
```bash
cd src-tauri && cargo test --workspace --no-fail-fast 2>&1 | grep -E "test result:|FAILED|failed|error"
cd .. && npm run test && npx tsc -b && npm run lint
```
Expected: 無失敗。已知環境性 flaky（aiterm-core 的 pty openpty 競爭、MailView 記憶體吃緊）若出現，單獨重跑確認與本功能無關，並如實回報。

- [ ] **Step 2: 前置（使用者在 Azure 操作）**

Azure App「API 權限」加 `Files.Read.All`（委派）並再按一次「授與管理員同意」。

- [ ] **Step 3: 實機驗收（Mac，真實租用戶）**

啟動 `npm run tauri:dev`（要先確認是乾淨重起並跑的是新二進位）：

1. 知識庫 → 某筆記本 → 按「Teams」→ 貼兩個 ID → 儲存 → 登入 Microsoft。**預期：** 瀏覽器開啟、登入後顯示「登入完成」頁，對話框變「已登入」。
2. 載入團隊 → 選團隊 → 勾一個頻道（先挑訊息少的）→ 按「同步並索引」。**預期：** 進度文字更新；筆記本資料夾出現 `teams/<團隊>/<頻道>/*.md`；側欄顯示索引同步。
3. 打開一個 `.md`：frontmatter、回覆順序、@提及、程式碼區塊、連結是否正確。
4. 在知識庫問答問一個只有該頻道才知道的問題。**預期：** 回答引用 Teams 檔案。
5. 立刻再同步一次。**預期：** 「已更新 0 個、N 個沒有變動」，且不重新向量化（索引進度很快結束）。
6. 在 Teams 對舊討論串加一則回覆，再同步。**預期：** 該檔更新（14 天內的討論串）。對超過 14 天的串加回覆再同步，**預期抓不到**；勾「完整重新同步」後抓得到（驗證已知限制與補救）。
7. 勾「附件」→ 登出 → 重新登入（應出現檔案權限同意）→ 同步一個有附件的頻道。**預期：** `<檔名>.attachments/` 出現檔案並被索引；未授權時顯示 Files.Read.All 提示。
8. 登出後再按同步。**預期：** 顯示「尚未登入」類錯誤，不崩潰。

- [ ] **Step 4: 回報**

把驗收結果（哪幾項通過、哪幾項沒驗）如實告訴使用者；Windows／Linux 未實機驗收要明說。不要未經同意打 tag 或 push。

---

## 自我檢查（對照規格）

- 登入（PKCE／loopback／keyring）→ Task 8、9。refresh token 只在 keyring：Task 9 `REFRESH_KEY`。
- Graph 讀取（分頁／429／403／404）→ Task 4。
- Markdown 輸出（frontmatter、回覆排序、HTML 轉文字、已刪除略過、附件）→ Task 3、5。
- 檔名跨平台 → Task 2。
- 增量＋「完整重新同步」→ Task 7、9、12。
- 附件含 SharePoint → Task 4（`download_shared_file`）、7；權限缺失提示 → Task 7、9、12。
- 設定頁（ID／選頻道／附件開關／選筆記本）→ Task 11、12（筆記本由開啟對話框時所在的筆記本決定，等同「選擇目標筆記本」）。
- 錯誤處理：403 指出缺權限（Task 4、9）、token 過期自動續期（Task 9）、單頻道失敗不中斷（Task 9）、429（Task 4）、附件失敗註記（Task 5、7）。
- 安全：回呼只綁 127.0.0.1、驗 state（Task 8）；token 不經 IPC 給前端（Task 9：`teams_login` 回傳 `()`）。
- 測試：wiremock／單元／PKCE／實機（Task 4–8、13）。
- 平台：僅 HTTP 與 localhost；檔名清理處理 Windows 保留字（Task 2）。

**型別一致性：** `ExportOptions{include_attachments, full, rescan_days}`、`ChannelReport`（含 `files_permission_missing`）、`MessageFilter::{All, ModifiedSince, CreatedSince}`、`ThreadCtx`、`AttachmentOutcomes`、`TeamsConfig`／`TeamsChannelSel`（Rust 與 TS 欄位同為 snake_case）在各 Task 一致。
