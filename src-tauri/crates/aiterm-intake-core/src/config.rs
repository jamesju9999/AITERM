//! 問題收集的使用者設定，以 JSON 存在 `intake_settings`。
use crate::rules::{MatchMode, Settings};
use super::store;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchMode {
    Auto,
    Manual,
}

/// Teams／LINE 回覆有附件時怎麼寄（每專案、兩個管道各自設定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamsAttachMode {
    /// 一律留成草稿，由人員確認後寄出。
    #[default]
    Confirm,
    /// 附件全部來自可信來源時，跟著「自動寄出回覆」一起寄（見 `reply_attach::auto_send_block`）。
    Auto,
}

/// Teams 頻道的題目要帶哪些前文（每專案，見 `thread_ctx`）。私訊不受影響。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamsThread {
    /// 同一提問者先前的往來，不分討論串。
    Asker,
    /// 這個討論串裡問過 AI 的問題與已寄出的回覆，不分誰問的。
    #[default]
    Asked,
    /// `Asked`，再加上這串裡沒有 @機器人的發言（收題時用 Graph 讀取）。
    All,
}

/// Teams 核准卡片送到哪裡（每專案，見 `approvals`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamsApproval {
    #[default]
    Off,
    /// 專案的審核頻道（`teams_approval_channel`）。
    Channel,
    /// 每位核准人的私訊。
    Personal,
}

/// 可以在 Teams 卡片上核准的人。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TeamsApprover {
    /// `teams:<aadObjectId>`（小寫）。
    pub address: String,
    pub name: String,
    /// 可核准高風險動作（合併、資料庫寫入、危險指令；第四階段才用到）。
    pub high_risk: bool,
}

/// 問題派送到哪裡處理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// 只給終端機分頁裡的 Claude Code。
    Terminal,
    /// 「要改程式」的問題建成工作看板卡片（需專案有程式庫路徑）；提問仍給終端機分頁。
    #[default]
    Board,
    /// 建成 Agent 協作桌布的卡：要改程式→bug 卡（審核者審查），提問→問答卡。沒有可用的工程師就退回看板。
    Canvas,
    /// 交給系統連線：用 Claude Code 無人模式讓 AI 在指定的外部網頁系統上完成，回報當回覆。
    System,
}

/// server 自己處理題目時的派送目標（只有 server 讀；桌面本機模式用 `Route`）。
/// 預設 `Direct`＝既有行為：server 領題目、用 Claude Code 直接處理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerRoute {
    #[default]
    Direct,
    /// 建成看板卡片（有 Coder 就指派給最閒的，沒有就留在共用看板給成員桌面認領）。
    Board,
    /// 建成 Agent 協作卡：要改程式→bug 卡走審查鏈，提問→唯讀問答卡；沒有 Coder 就退回看板。
    Canvas,
    /// 交給裝了 `server_system_id` 的 Agent，在 server 的系統連線上完成。
    System,
}

/// 一個管道收到的問題要怎麼處理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Handling {
    /// 只診斷與回答：一律視為提問，不做「要改程式」的初篩與修復驗證，並要求 AI 不修改檔案。
    Diagnose,
    /// 可改檔案：AI 初篩，要改程式的依派送目標處理並做修復驗證。
    Edit,
    /// 可用工具操作：和「只診斷」一樣不改專案檔案、不做初篩與修復驗證、內建工具照樣只讀；
    /// 差別只在提示詞：允許並鼓勵透過已提供的 MCP 工具（資料庫、第三方 MCP 伺服器…）執行對方要求的操作，
    /// 各工具能不能執行仍由工具本身的權限決定。外部提問者不適用（見 `note_for`）。
    Tools,
}

/// 提示詞要附哪一種「這個管道的限制」。`bool` 沿用舊呼叫：true＝只診斷、false＝不附。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    None,
    Diagnose,
    Tools,
}

impl From<bool> for Note {
    fn from(diagnose: bool) -> Self {
        if diagnose { Note::Diagnose } else { Note::None }
    }
}

impl Handling {
    /// 不改專案檔案（內建工具唯讀、不做「要改程式」初篩與修復驗證）。Edit 以外都是。
    pub fn read_only(self) -> bool {
        self != Handling::Edit
    }

    /// 這個處理方式對這位提問者要附的提示詞限制。
    /// `Tools` 只對內部提問者生效：外部提問者仍用原本的只診斷提示詞，不會被告知可以用工具操作。
    pub fn note_for(self, internal: bool) -> Note {
        match self {
            Handling::Edit => Note::None,
            Handling::Diagnose => Note::Diagnose,
            Handling::Tools if internal => Note::Tools,
            Handling::Tools => Note::Diagnose,
        }
    }

    /// server 直接執行時的提示詞限制：這一題實際是唯讀執行（`read_only_run`）就一定要附限制——
    /// 可改檔案的管道遇到提問也是只診斷；其餘依 `note_for`。不是唯讀執行就不附。
    pub fn run_note(self, internal: bool, read_only_run: bool) -> Note {
        match (read_only_run, self.note_for(internal)) {
            (false, _) => Note::None,
            (true, Note::None) => Note::Diagnose,
            (true, n) => n,
        }
    }
}

/// 每個管道各自的處理方式。信箱／Telegram／網頁表單維持原本行為（可改檔案），LINE 預設只診斷。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelHandling {
    pub email: Handling,
    pub telegram: Handling,
    pub line: Handling,
    pub web: Handling,
    /// Teams 機器人：與 LINE 一樣預設只診斷。
    pub teams: Handling,
}

impl Default for ChannelHandling {
    fn default() -> Self {
        Self { email: Handling::Edit, telegram: Handling::Edit, line: Handling::Diagnose, web: Handling::Edit, teams: Handling::Diagnose }
    }
}

/// 「參考資料夾」：派送給 AI 時，提示詞會要它回答前先到這些資料夾找資料。
/// 隱私的邊界是題目的等級（內部／外部），不是來自哪個管道：
/// `shared` 所有題目都帶（放可對外的資料）；`internal` 只有等級是「內部」的題目才另外帶（放內部排查筆記等）。
/// 允許絕對路徑、`~` 開頭與相對於專案資料夾的路徑。預設都是空（不加任何提示）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RefFolders {
    pub shared: Vec<String>,
    pub internal: Vec<String>,
}

/// 一個參考資料夾與它的分組。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefDir {
    pub path: String,
    /// 「共用」：內容會用來回答外部客戶。
    pub shared: bool,
}

/// 去頭尾空白、略過空白項、去重（保留第一次出現的順序）。
pub fn clean_paths(paths: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in paths {
        let p = p.trim();
        if !p.is_empty() && !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    }
    out
}

/// `db_mode` 允許的值。
pub const DB_MODES: [&str; 3] = ["read", "approve", "write"];
/// 一個專案最多選幾個資料庫連線。
pub const MAX_DB_CONNS: usize = 20;

/// 連線 id 清單：去空白、去重、最多 `MAX_DB_CONNS` 個。
pub fn clean_db_conns(ids: &[String]) -> Vec<String> {
    let mut v = clean_paths(ids);
    v.truncate(MAX_DB_CONNS);
    v
}

impl RefFolders {
    pub fn cleaned(&self) -> Self {
        Self { shared: clean_paths(&self.shared), internal: clean_paths(&self.internal) }
    }
}

/// 網頁表單的開放範圍。外網沒有獨立模式：`Lan` 綁 0.0.0.0，要從外網進來請自備反向代理／Tunnel。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebMode {
    Off,
    Local,
    Lan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// 用哪個郵件帳號收／寄（`MailAccountConfig.id`）。
    pub account_id: String,
    pub mode: MatchMode,
    pub alias: String,
    pub tag: String,
    pub auth_server: String,
    pub internal_without_auth: bool,
    pub dispatch_internal: DispatchMode,
    pub dispatch_external: DispatchMode,
    /// 內部回覆自動寄出；外部預設存草稿。
    pub reply_internal_auto: bool,
    pub reply_external_auto: bool,
    /// 處理題目時，把同一提問者（或同一串）先前的往來帶進提示詞（見 `thread_ctx`）。
    pub thread_context: bool,
    /// 最多帶幾題。
    pub thread_context_items: u32,
    /// 前文總字數上限。
    pub thread_context_chars: u32,
    /// 外部提問者也帶（只會帶他自己的往來）。
    pub thread_context_external: bool,
    /// 一對一只看這幾天內的往來（0＝不限）。
    pub thread_context_days: u32,
    /// Telegram 群組沒有引用時，同一發言者往來的時間窗（小時；0＝不做這一層）。
    pub thread_context_group_hours: u32,
    pub rate_limit_per_hour: u32,
    /// 「要改程式」的問題完成後在終端機目錄執行的測試指令（空＝不跑）。
    pub verify_command: String,
    /// 測試指令的逾時秒數。
    pub verify_timeout_secs: u64,
    /// 連到 server 時：由 server 自己用 Claude Code 處理這個專案的題目（預設關）。桌面版本機派送不用這個。
    pub auto_process: bool,
    /// server 自己處理題目時，Claude 可以用的資料庫連線（server 上已分享的連線 id，可多個）。空＝不帶入。
    pub db_conns: Vec<String>,
    /// 這些連線的權限：`read`（只能查）、`approve`（寫入等管理員核准）、`write`（寫入直接放行）。
    /// 外部提問者的題目不管設什麼都當 `read`。
    pub db_mode: String,
    /// 是否接收 Telegram 來的問題（需先在設定裡設好機器人）。
    pub telegram_enabled: bool,
    /// 是否接收 LINE 來的問題（需先設好官方帳號的憑證，並讓 LINE 連得到本機 webhook）。
    pub line_enabled: bool,
    /// 這個專案接哪個 LINE 頻道（官方帳號）；空字串＝default（沿用既有憑證與路徑）。每專案欄位，不屬於全域設定。
    pub line_channel: String,
    /// LINE webhook 的本機埠號（所有專案共用）。
    pub line_port: u16,
    /// 白名單內的 LINE 群組：客戶沒 @ 時，新問題也自動開題（等客戶講完、判斷是新問題、且人員還沒回才開）。
    pub line_auto_open: bool,
    /// 測試模式：自動開題時，白名單裡「內部」的 LINE 使用者也當成客戶（平常他們被當成我方人員而略過），方便用自己的帳號測試。
    pub line_test_mode: bool,
    /// LINE 群組訊息在本機保存幾天（所有專案共用；0＝不保存，此時沒有前情也不能自動開題）。
    pub line_retention_days: u32,
    /// LINE 省費（全域）：答案等不到免費 reply 時，最多等幾秒才考慮 push（0＝不等待）。
    pub line_push_after_secs: u32,
    /// 群組（含多人聊天室）人數超過這個數就不 push，改請人員處理（0＝群組永不 push）。
    pub line_group_push_max_members: u32,
    /// 本月用量達到這個百分比時顯示警告。
    pub line_warn_pct: u32,
    /// 本月用量達到這個百分比時停止群組 push。
    pub line_stop_group_push_pct: u32,
    /// 單一聊天室每日我方訊息上限（0＝不限）。
    pub line_daily_cap_per_chat: u32,
    /// 收到訊息時先免費回「已收到」並附【查看回覆】按鈕（換取新的免費 token）。預設關閉：群組行為尚待實機驗證。
    pub line_ack_with_button: bool,
    /// 略過不需要回覆的閒聊。
    pub line_skip_chitchat: bool,
    /// 白名單外的 LINE／Teams 訊息先暫存，寄件者加入白名單時補開成項目（所有專案共用）。
    pub held_enabled: bool,
    /// 暫存保留幾天。
    pub held_days: u32,
    /// 每個寄件者最多暫存幾則（超過刪最舊）。
    pub held_max_per_sender: u32,
    /// 是否接收 Teams 機器人來的問題（每專案）。
    pub teams_enabled: bool,
    /// 這個專案接哪個 Teams Bot；空字串＝default（沿用既有憑證）。每專案欄位，不屬於全域設定。
    pub teams_bot: String,
    /// 回覆有附件時先確認還是自動寄出（每專案）。
    pub teams_attach_mode: TeamsAttachMode,
    /// LINE 回覆有圖片時先確認還是自動寄出（每專案）。
    pub line_attach_mode: TeamsAttachMode,
    /// 頻道題目帶哪些前文（每專案）。
    pub teams_thread: TeamsThread,
    /// 頻道回覆標註提問者（每專案）。
    pub teams_mention: bool,
    /// 處理中提示（見 `notices`）：Teams 發一則提示並隨狀態更新；LINE 一對一顯示載入動畫。每專案。
    pub teams_notice: bool,
    /// 待核准與待寄出的草稿在 Teams 出核准卡片（每專案）。
    pub teams_approval: TeamsApproval,
    /// 審核頻道的 `channelData.channel.id`（見 `teams_directory`）。
    pub teams_approval_channel: String,
    pub teams_approvers: Vec<TeamsApprover>,
    /// 卡片等這麼多分鐘沒人處理就提醒（之後每隔同樣時間再提醒，最多 3 次）；0＝不提醒。
    pub teams_approval_remind_mins: u32,
    /// 等這麼多分鐘就把卡片私訊給升級名單；0＝不升級。
    pub teams_approval_escalate_mins: u32,
    /// 升級名單：他們也能按這張卡片。
    pub teams_approval_escalate_to: Vec<TeamsApprover>,
    /// 每天幾點送「還在等的卡片」摘要（`HH:MM`，宿主電腦的時區）；空＝不送。
    pub teams_approval_digest: String,
    /// 高風險動作（合併、資料庫寫入）要兩位不同的高風險核准人都按了才生效。
    pub teams_approval_two_person: bool,
    pub line_notice: bool,
    /// Teams 提示的文字（收到／AI 處理中／等人員確認）；空白＝預設。
    pub notice_received: String,
    pub notice_working: String,
    pub notice_review: String,
    /// 以下 Teams 欄位是全域設定的鏡像（存在 `GlobalConfig`）。App ID／租戶 ID／公開網址是唯讀鏡像，只由
    /// `teams_server::set_credentials` 寫入；允許租戶與 issuer 由 `ops::set_config` 同步。client secret 不在這裡，在祕密庫。
    pub teams_app_id: String,
    pub teams_tenant_id: String,
    /// 使用者填的公開網址（畫面用它組出 messaging endpoint `…/teams/messages`）。
    pub teams_public_url: String,
    /// 允許的租戶；空＝只允許 `teams_tenant_id`。
    pub teams_allowed_tenants: Vec<String>,
    /// 允許的入站 JWT `iss`。單租戶 Bot 的真實 issuer 官方未列，需實機確認後可在此加入。
    pub teams_issuers: Vec<String>,
    pub web_mode: WebMode,
    pub web_port: u16,
    /// 各管道的處理方式（只診斷／可改檔案）。
    pub channel_handling: ChannelHandling,
    /// 參考資料夾（共用＋僅內部另加）。
    pub reference_folders: RefFolders,
    /// 問題派送到哪裡處理。
    pub route: Route,
    /// 派送目標是系統連線時，要用哪個系統（`SystemConnection.id`）。
    pub system_id: String,
    /// 連到 server 時：server 自動處理這個專案的題目要派到哪裡（預設直接處理）。
    pub server_route: ServerRoute,
    /// `server_route` 是系統連線時，要用哪個 server 系統（server 上的系統 id）。
    pub server_system_id: String,
    /// 這個專案選用的第三方 MCP 伺服器 id（`mcp_servers::McpServerDef.id`）。
    pub mcp_servers: Vec<String>,
    /// 外部提問者的題目也附掛上面選的伺服器（只對 server 生效；預設關）。
    pub mcp_external: bool,
    /// 桌面版 `aiterm-tools` 對問題處理分頁開放的工具類別；空＝預設（資料庫＋知識庫）。
    pub mcp_tools_scope: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            account_id: String::new(),
            mode: MatchMode::AliasOrTag,
            alias: String::new(),
            tag: "[AITerm]".into(),
            auth_server: String::new(),
            internal_without_auth: false,
            dispatch_internal: DispatchMode::Auto,
            dispatch_external: DispatchMode::Manual,
            reply_internal_auto: true,
            reply_external_auto: false,
            thread_context: true,
            thread_context_items: 5,
            thread_context_chars: 4000,
            thread_context_external: true,
            thread_context_days: 30,
            thread_context_group_hours: 2,
            rate_limit_per_hour: 10,
            verify_command: String::new(),
            verify_timeout_secs: 600,
            auto_process: false,
            db_conns: Vec::new(),
            db_mode: "read".into(),
            telegram_enabled: false,
            line_enabled: false,
            line_channel: String::new(),
            line_port: 8321,
            line_auto_open: true,
            line_test_mode: false,
            line_retention_days: 30,
            line_push_after_secs: 600,
            line_group_push_max_members: 15,
            line_warn_pct: 80,
            line_stop_group_push_pct: 95,
            line_daily_cap_per_chat: 30,
            line_ack_with_button: false,
            line_skip_chitchat: true,
            held_enabled: true,
            held_days: 7,
            held_max_per_sender: 20,
            teams_enabled: false,
            teams_bot: String::new(),
            teams_attach_mode: TeamsAttachMode::Confirm,
            line_attach_mode: TeamsAttachMode::Confirm,
            teams_thread: TeamsThread::Asked,
            teams_mention: true,
            teams_notice: true,
            teams_approval: TeamsApproval::Off,
            teams_approval_channel: String::new(),
            teams_approvers: Vec::new(),
            teams_approval_remind_mins: 60,
            teams_approval_escalate_mins: 0,
            teams_approval_escalate_to: Vec::new(),
            teams_approval_digest: String::new(),
            teams_approval_two_person: false,
            line_notice: true,
            notice_received: String::new(),
            notice_working: String::new(),
            notice_review: String::new(),
            teams_app_id: String::new(),
            teams_tenant_id: String::new(),
            teams_public_url: String::new(),
            teams_allowed_tenants: Vec::new(),
            teams_issuers: default_teams_issuers(),
            web_mode: WebMode::Off,
            web_port: 8320,
            channel_handling: ChannelHandling::default(),
            reference_folders: RefFolders::default(),
            route: Route::Board,
            system_id: String::new(),
            server_route: ServerRoute::Direct,
            server_system_id: String::new(),
            mcp_servers: Vec::new(),
            mcp_external: false,
            mcp_tools_scope: Vec::new(),
        }
    }
}

impl Config {
    /// 實際要帶給 AI 的參考資料夾：共用的，加上（題目等級是內部時）僅內部另加的；去重，共用的在前。
    pub fn refs_for(&self, internal: bool) -> Vec<String> {
        let r = &self.reference_folders;
        let extra: &[String] = if internal { &r.internal } else { &[] };
        clean_paths(&[r.shared.as_slice(), extra].concat())
    }

    /// 同 `refs_for`，另外標明是不是「共用」；兩邊都有設的以「共用」為準。
    pub fn ref_dirs_for(&self, internal: bool) -> Vec<RefDir> {
        let shared = clean_paths(&self.reference_folders.shared);
        self.refs_for(internal).into_iter().map(|path| RefDir { shared: shared.contains(&path), path }).collect()
    }

    /// 依題目來源（`email`／`telegram`／`line`／`web`）取處理方式；不認得的來源保守沿用原行為（可改檔案）。
    pub fn handling(&self, source: &str) -> Handling {
        let h = &self.channel_handling;
        match source {
            "email" => h.email,
            "telegram" => h.telegram,
            "line" => h.line,
            "web" => h.web,
            "teams" => h.teams,
            _ => Handling::Edit,
        }
    }

    pub fn rules(&self) -> Settings {
        Settings {
            mode: self.mode,
            alias: self.alias.clone(),
            tag: self.tag.clone(),
            auth_server: self.auth_server.clone(),
            internal_without_auth: self.internal_without_auth,
        }
    }
}

/// 專案設定的存放鍵。空字串＝未歸屬（升級前的舊設定，沿用原本的鍵）。
fn key_for(project_id: &str) -> String {
    if project_id.is_empty() { "config".to_string() } else { format!("config:{project_id}") }
}

pub async fn load(pool: &SqlitePool, project_id: &str) -> Config {
    match store::get_setting(pool, &key_for(project_id)).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => Config::default(),
    }
}

pub async fn save(pool: &SqlitePool, project_id: &str, c: &Config) -> Result<(), sqlx::Error> {
    store::set_setting(pool, &key_for(project_id), &serde_json::to_string(c).unwrap_or_default()).await
}

pub(crate) async fn save_in(c: &mut sqlx::SqliteConnection, project_id: &str, cfg: &Config) -> Result<(), sqlx::Error> {
    store::set_setting_in(c, &key_for(project_id), &serde_json::to_string(cfg).unwrap_or_default()).await
}

/// server 上的資料庫連線被刪除時，把它從所有專案已勾選的清單裡拿掉（不留指向不存在連線的設定）。回傳改了幾個專案。
pub async fn forget_db_conn(pool: &SqlitePool, conn_id: &str) -> Result<usize, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM intake_settings WHERE key = 'config' OR key LIKE 'config:%'").fetch_all(pool).await?;
    let mut changed = 0;
    for (key, value) in rows {
        let Ok(mut c) = serde_json::from_str::<Config>(&value) else { continue };
        let before = c.db_conns.len();
        c.db_conns.retain(|x| x != conn_id);
        if c.db_conns.len() != before {
            store::set_setting(pool, &key, &serde_json::to_string(&c).unwrap_or_default()).await?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// 第三方 MCP 伺服器被刪除時，把它從所有專案已勾選的清單裡拿掉。回傳改了幾個專案。
pub async fn forget_mcp_server(pool: &SqlitePool, id: &str) -> Result<usize, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM intake_settings WHERE key = 'config' OR key LIKE 'config:%'").fetch_all(pool).await?;
    let mut changed = 0;
    for (key, value) in rows {
        let Ok(mut c) = serde_json::from_str::<Config>(&value) else { continue };
        let before = c.mcp_servers.len();
        c.mcp_servers.retain(|x| x != id);
        if c.mcp_servers.len() != before {
            store::set_setting(pool, &key, &serde_json::to_string(&c).unwrap_or_default()).await?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// `mcp_tools_scope` 認得的工具類別。
pub const MCP_TOOL_CATEGORIES: [&str; 5] = ["database", "knowledge", "coordination", "computer", "canvas"];

/// 實際生效的 `aiterm-tools` 類別：空（或全部不認得）→ 預設 `["database","knowledge"]`；過濾不認得的類別。
pub fn effective_tools_scope(cfg: &Config) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for c in &cfg.mcp_tools_scope {
        if MCP_TOOL_CATEGORIES.contains(&c.as_str()) && !v.contains(c) {
            v.push(c.clone());
        }
    }
    if v.is_empty() {
        v = vec!["database".into(), "knowledge".into()];
    }
    v
}

/// 這個專案是否已有自己的設定（還沒存過的專案畫面上要提示「從既有設定複製」）。
pub async fn exists(pool: &SqlitePool, project_id: &str) -> bool {
    matches!(store::get_setting(pool, &key_for(project_id)).await, Ok(Some(_)))
}

/// 所有專案共用的設定：網頁表單只有一個伺服器、Telegram 只有一個機器人。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalConfig {
    pub web_port: u16,
    pub line_port: u16,
    pub line_retention_days: u32,
    pub line_push_after_secs: u32,
    pub line_group_push_max_members: u32,
    pub line_warn_pct: u32,
    pub line_stop_group_push_pct: u32,
    pub line_daily_cap_per_chat: u32,
    pub line_ack_with_button: bool,
    pub line_skip_chitchat: bool,
    /// 白名單外的 LINE／Teams 訊息先暫存，寄件者加入白名單時補開成項目（所有專案共用）。
    pub held_enabled: bool,
    /// 暫存保留幾天。
    pub held_days: u32,
    /// 每個寄件者最多暫存幾則（超過刪最舊）。
    pub held_max_per_sender: u32,
    /// 主人用 `/ask 問題` 而沒指定專案時，問題進哪個專案（空＝只有一個已啟用 Telegram 的專案時用它）。
    pub telegram_default_project: String,
    /// Teams Bot 的 App ID、租戶 ID（client secret 在祕密庫，鍵 `teams_bot_secret`）。
    pub teams_app_id: String,
    pub teams_tenant_id: String,
    /// 使用者填的公開網址，用來顯示 messaging endpoint。
    pub teams_public_url: String,
    /// 允許的租戶；空＝只允許 `teams_tenant_id`。
    pub teams_allowed_tenants: Vec<String>,
    /// 允許的入站 JWT `iss`；預設只有 `https://api.botframework.com`。
    pub teams_issuers: Vec<String>,
}

pub fn default_teams_issuers() -> Vec<String> {
    vec![crate::teams_auth::DEFAULT_ISSUER.to_string()]
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            web_port: 8320,
            line_port: 8321,
            line_retention_days: 30,
            line_push_after_secs: 600,
            line_group_push_max_members: 15,
            line_warn_pct: 80,
            line_stop_group_push_pct: 95,
            line_daily_cap_per_chat: 30,
            line_ack_with_button: false,
            line_skip_chitchat: true,
            held_enabled: true,
            held_days: 7,
            held_max_per_sender: 20,
            telegram_default_project: String::new(),
            teams_app_id: String::new(),
            teams_tenant_id: String::new(),
            teams_public_url: String::new(),
            teams_allowed_tenants: Vec::new(),
            teams_issuers: default_teams_issuers(),
        }
    }
}

const GLOBAL_KEY: &str = "global";

pub async fn load_global(pool: &SqlitePool) -> GlobalConfig {
    match store::get_setting(pool, GLOBAL_KEY).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => {
            // 升級前埠號存在單一設定裡：第一次沿用它。
            let legacy = load(pool, "").await;
            GlobalConfig { web_port: legacy.web_port, ..GlobalConfig::default() }
        }
    }
}

pub async fn save_global(pool: &SqlitePool, g: &GlobalConfig) -> Result<(), sqlx::Error> {
    store::set_setting(pool, GLOBAL_KEY, &serde_json::to_string(g).unwrap_or_default()).await
}

/// 兩個專案的設定會不會讓同一封信有兩個歸屬。回傳衝突的欄位（`dedicated`／`alias`／`tag`）。
/// 只有「兩邊都啟用、用同一個信箱帳號」才可能衝突。
pub fn conflict(a: &Config, b: &Config) -> Option<&'static str> {
    use crate::rules::MatchMode::*;
    if !a.enabled || !b.enabled || a.account_id.is_empty() || a.account_id != b.account_id {
        return None;
    }
    if a.mode == Dedicated || b.mode == Dedicated {
        return Some("dedicated");
    }
    let uses_alias = |m| matches!(m, Alias | AliasOrTag);
    let uses_tag = |m| matches!(m, SubjectTag | AliasOrTag);
    let same = |x: &str, y: &str| !x.trim().is_empty() && x.trim().eq_ignore_ascii_case(y.trim());
    if uses_alias(a.mode) && uses_alias(b.mode) && same(&a.alias, &b.alias) {
        return Some("alias");
    }
    if uses_tag(a.mode) && uses_tag(b.mode) && same(&a.tag, &b.tag) {
        return Some("tag");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::MatchMode;

    fn c(mode: MatchMode, alias: &str, tag: &str) -> Config {
        Config { enabled: true, account_id: "acc".into(), mode, alias: alias.into(), tag: tag.into(), ..Config::default() }
    }

    #[tokio::test]
    async fn forgetting_a_deleted_db_connection_removes_it_from_every_project_selection() {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        for (proj, conns) in [("a", vec!["c1", "c2"]), ("b", vec!["c2"]), ("", vec!["c1"]), ("d", vec!["c3"])] {
            save(&p, proj, &Config { db_conns: conns.into_iter().map(String::from).collect(), ..Config::default() }).await.unwrap();
        }
        assert_eq!(forget_db_conn(&p, "c1").await.unwrap(), 2);
        assert_eq!(load(&p, "a").await.db_conns, vec!["c2".to_string()]);
        assert_eq!(load(&p, "").await.db_conns, Vec::<String>::new());
        assert_eq!(load(&p, "b").await.db_conns, vec!["c2".to_string()], "沒選它的專案不動");
        assert_eq!(load(&p, "d").await.db_conns, vec!["c3".to_string()]);
    }

    #[test]
    fn old_json_without_mcp_fields_loads_with_safe_defaults() {
        let c: Config = serde_json::from_str(r#"{"enabled":true,"db_conns":["x"]}"#).unwrap();
        assert!(c.mcp_servers.is_empty() && !c.mcp_external && c.mcp_tools_scope.is_empty());
        let d = Config::default();
        assert!(d.mcp_servers.is_empty() && !d.mcp_external && d.mcp_tools_scope.is_empty());
    }

    #[tokio::test]
    async fn forget_mcp_server_only_touches_projects_that_selected_it() {
        let p = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        store::init_schema(&p).await.unwrap();
        for (proj, ids) in [("a", vec!["m1", "m2"]), ("b", vec!["m2"]), ("", vec!["m1"]), ("d", vec!["m3"])] {
            save(&p, proj, &Config { mcp_servers: ids.into_iter().map(String::from).collect(), db_conns: vec!["m1".into()], ..Config::default() }).await.unwrap();
        }
        assert_eq!(forget_mcp_server(&p, "m1").await.unwrap(), 2);
        assert_eq!(load(&p, "a").await.mcp_servers, vec!["m2".to_string()]);
        assert!(load(&p, "").await.mcp_servers.is_empty());
        assert_eq!(load(&p, "b").await.mcp_servers, vec!["m2".to_string()], "沒選它的專案不動");
        assert_eq!(load(&p, "d").await.mcp_servers, vec!["m3".to_string()]);
        assert_eq!(load(&p, "a").await.db_conns, vec!["m1".to_string()], "不碰資料庫連線欄位");
    }

    #[test]
    fn effective_tools_scope_defaults_and_filters() {
        let with = |v: &[&str]| Config { mcp_tools_scope: v.iter().map(|s| s.to_string()).collect(), ..Config::default() };
        assert_eq!(effective_tools_scope(&Config::default()), ["database", "knowledge"]);
        assert_eq!(effective_tools_scope(&with(&["coordination", "bogus", "canvas"])), ["coordination", "canvas"]);
        assert_eq!(effective_tools_scope(&with(&["bogus"])), ["database", "knowledge"], "全不認得視為空");
        assert_eq!(effective_tools_scope(&with(&["computer", "computer"])), ["computer"], "去重");
        assert_eq!(effective_tools_scope(&with(&["database", "knowledge", "coordination", "computer", "canvas"])).len(), 5);
    }

    #[test]
    fn held_settings_default_when_missing_from_old_json() {
        let g: GlobalConfig = serde_json::from_str(r#"{"web_port":8320,"line_port":8321}"#).unwrap();
        assert_eq!((g.held_enabled, g.held_days, g.held_max_per_sender), (true, 7, 20));
        let c: Config = serde_json::from_str("{}").unwrap();
        assert_eq!((c.held_enabled, c.held_days, c.held_max_per_sender), (true, 7, 20));
    }

    #[test]
    fn db_defaults_are_off_and_read_only_and_old_configs_still_load() {
        let c = Config::default();
        assert!(c.db_conns.is_empty());
        assert_eq!(c.db_mode, "read");
        let old: Config = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(old.db_conns.is_empty() && old.db_mode == "read", "舊設定檔缺這兩個欄位時要用預設，不能變成別的值");
    }

    #[test]
    fn clean_db_conns_trims_dedupes_and_caps() {
        let ids: Vec<String> = [" a ", "b", "a", "", "  "].iter().map(|x| x.to_string()).collect();
        assert_eq!(clean_db_conns(&ids), ["a", "b"]);
        let many: Vec<String> = (0..50).map(|i| format!("c{i}")).collect();
        assert_eq!(clean_db_conns(&many).len(), MAX_DB_CONNS);
    }

    #[test]
    fn old_settings_without_line_cost_fields_load_with_defaults_and_round_trip() {
        let g: GlobalConfig = serde_json::from_str(r#"{"web_port":8320,"line_port":8321,"line_retention_days":30}"#).unwrap();
        let c: Config = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        for (a, b, c2, d, e, f, s) in [(
            g.line_push_after_secs,
            g.line_group_push_max_members,
            g.line_warn_pct,
            g.line_stop_group_push_pct,
            g.line_daily_cap_per_chat,
            g.line_ack_with_button,
            g.line_skip_chitchat,
        )] {
            assert_eq!((a, b, c2, d, e, f, s), (600, 15, 80, 95, 30, false, true), "按鈕預設關閉（群組行為尚待實機驗證）");
        }
        assert_eq!(
            (c.line_push_after_secs, c.line_group_push_max_members, c.line_warn_pct, c.line_stop_group_push_pct, c.line_daily_cap_per_chat, c.line_ack_with_button, c.line_skip_chitchat),
            (600, 15, 80, 95, 30, false, true)
        );
        let custom = GlobalConfig { line_push_after_secs: 0, line_group_push_max_members: 3, line_warn_pct: 50, line_stop_group_push_pct: 60, line_daily_cap_per_chat: 5, line_ack_with_button: true, line_skip_chitchat: false, ..GlobalConfig::default() };
        let back: GlobalConfig = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!((back.line_push_after_secs, back.line_group_push_max_members, back.line_warn_pct, back.line_stop_group_push_pct, back.line_daily_cap_per_chat, back.line_ack_with_button, back.line_skip_chitchat), (0, 3, 50, 60, 5, true, false));
        let cc = Config { line_push_after_secs: 1, line_ack_with_button: true, line_skip_chitchat: false, ..Config::default() };
        let back: Config = serde_json::from_str(&serde_json::to_string(&cc).unwrap()).unwrap();
        assert_eq!((back.line_push_after_secs, back.line_ack_with_button, back.line_skip_chitchat), (1, true, false));
    }

    #[test]
    fn config_bot_of_defaults_to_default() {
        assert_eq!(Config::default().teams_bot, "");
        let a: Config = serde_json::from_str(r#"{"teams_enabled":true}"#).unwrap();
        assert_eq!((a.teams_approval, a.teams_approval_channel.as_str(), a.teams_approvers.len()), (TeamsApproval::Off, "", 0), "舊設定沒有核准卡片");
        let b: Config = serde_json::from_str(r#"{"teams_approval":"personal","teams_approvers":[{"address":"teams:x","name":"張"}]}"#).unwrap();
        assert_eq!((b.teams_approval, b.teams_approvers[0].high_risk), (TeamsApproval::Personal, false));
        assert_eq!((b.teams_approval_remind_mins, b.teams_approval_escalate_mins, b.teams_approval_digest.as_str()), (60, 0, ""), "提醒預設 60 分鐘，升級與摘要預設關");
        let old: Config = serde_json::from_str(r#"{"enabled":true,"teams_enabled":true}"#).unwrap();
        assert_eq!(old.teams_bot, "");
        assert_eq!(crate::teams_bots::bot_of(&old), "default");
        let c = Config { teams_bot: "b2".into(), ..Config::default() };
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!((back.teams_bot.as_str(), crate::teams_bots::bot_of(&back)), ("b2", "b2"));
    }

    #[test]
    fn old_settings_without_teams_fields_load_with_defaults_and_round_trip() {
        let g: GlobalConfig = serde_json::from_str(r#"{"web_port":8320,"line_port":8321}"#).unwrap();
        assert_eq!((g.teams_app_id.as_str(), g.teams_tenant_id.as_str(), g.teams_public_url.as_str()), ("", "", ""));
        assert!(g.teams_allowed_tenants.is_empty());
        assert_eq!(g.teams_issuers, vec!["https://api.botframework.com".to_string()]);
        let c: Config = serde_json::from_str(r#"{"enabled":true,"line_enabled":true}"#).unwrap();
        assert!(!c.teams_enabled);
        assert_eq!(c.channel_handling.teams, Handling::Diagnose);
        assert_eq!(c.handling("teams"), Handling::Diagnose, "Teams 預設只診斷（與 LINE 相同）");
        let partial: Config = serde_json::from_str(r#"{"channel_handling":{"line":"edit"}}"#).unwrap();
        assert_eq!(partial.handling("teams"), Handling::Diagnose, "舊的 channel_handling 沒有 teams 欄位仍可讀");

        let custom = GlobalConfig {
            teams_app_id: "app".into(),
            teams_tenant_id: "tid".into(),
            teams_public_url: "https://x.ngrok.app".into(),
            teams_allowed_tenants: vec!["tid".into(), "tid2".into()],
            teams_issuers: vec!["https://sts.windows.net/tid/".into()],
            ..GlobalConfig::default()
        };
        let back: GlobalConfig = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(
            (back.teams_app_id, back.teams_tenant_id, back.teams_public_url, back.teams_allowed_tenants, back.teams_issuers),
            ("app".into(), "tid".into(), "https://x.ngrok.app".into(), vec!["tid".to_string(), "tid2".to_string()], vec!["https://sts.windows.net/tid/".to_string()])
        );
        let cc = Config { teams_enabled: true, channel_handling: ChannelHandling { teams: Handling::Edit, ..ChannelHandling::default() }, ..Config::default() };
        let back: Config = serde_json::from_str(&serde_json::to_string(&cc).unwrap()).unwrap();
        assert_eq!((back.teams_enabled, back.handling("teams")), (true, Handling::Edit));
    }

    #[test]
    fn reference_folders_split_by_level_are_cleaned_and_default_to_none() {
        let c = Config::default();
        assert!(c.refs_for(true).is_empty() && c.refs_for(false).is_empty());
        let old: Config = serde_json::from_str(r#"{"enabled":true,"channel_refs":{"email":["/x"]}}"#).unwrap();
        assert_eq!(old.reference_folders, RefFolders::default(), "舊設定缺欄位（或有不認得的欄位）仍可讀");
        let mut c = Config::default();
        c.reference_folders.shared = vec!["/docs/public".into(), "/docs/faq".into()];
        c.reference_folders.internal = vec!["/docs/faq".into(), "/docs/notes".into()];
        assert_eq!(c.refs_for(false), vec!["/docs/public", "/docs/faq"], "外部題目只拿到共用的");
        assert_eq!(c.refs_for(true), vec!["/docs/public", "/docs/faq", "/docs/notes"], "內部題目再加上僅內部的（去重）");
        // 兩邊都有設的以「共用」為準。
        let d: Vec<(String, bool)> = c.ref_dirs_for(true).into_iter().map(|r| (r.path, r.shared)).collect();
        assert_eq!(d, vec![("/docs/public".into(), true), ("/docs/faq".into(), true), ("/docs/notes".into(), false)]);
        assert!(c.ref_dirs_for(false).iter().all(|r| r.shared));
        let dirty = RefFolders { shared: vec!["  /a ".into(), "".into(), "/a".into(), "   ".into(), "b".into()], internal: vec![" /i ".into()] };
        assert_eq!((dirty.cleaned().shared, dirty.cleaned().internal), (vec!["/a".to_string(), "b".to_string()], vec!["/i".to_string()]));
    }

    #[test]
    fn handling_defaults_keep_old_channels_editable_and_make_line_diagnose_only() {
        let c = Config::default();
        assert_eq!(
            ["email", "telegram", "line", "web"].map(|s| c.handling(s)),
            [Handling::Edit, Handling::Edit, Handling::Diagnose, Handling::Edit]
        );
        assert_eq!(c.handling("something-new"), Handling::Edit, "不認得的來源沿用原行為");
    }

    #[test]
    fn tools_handling_loads_saves_and_is_read_only_for_files_but_not_a_diagnose_note_for_internal() {
        let c: Config = serde_json::from_str(r#"{"channel_handling":{"teams":"tools"}}"#).unwrap();
        assert_eq!(c.handling("teams"), Handling::Tools);
        assert_eq!(c.handling("line"), Handling::Diagnose, "其他管道不受影響");
        assert!(serde_json::to_string(&c).unwrap().contains(r#""teams":"tools""#));
        assert!(Handling::Diagnose.read_only() && Handling::Tools.read_only() && !Handling::Edit.read_only(), "Tools 與 Diagnose 一樣不改檔案");
        assert_eq!(Handling::Tools.note_for(true), Note::Tools);
        assert_eq!(Handling::Tools.note_for(false), Note::Diagnose, "外部提問者不會被告知可用工具操作，仍是原本的只診斷");
        assert_eq!(Handling::Diagnose.note_for(true), Note::Diagnose);
        assert_eq!(Handling::Edit.note_for(true), Note::None);
        assert_eq!((Note::from(true), Note::from(false)), (Note::Diagnose, Note::None));
        assert_eq!(Handling::Edit.run_note(true, true), Note::Diagnose, "可改檔案的管道遇到提問，唯讀執行仍附只診斷");
        assert_eq!(Handling::Edit.run_note(true, false), Note::None);
        assert_eq!(Handling::Tools.run_note(true, true), Note::Tools);
        assert_eq!(Handling::Tools.run_note(false, true), Note::Diagnose, "外部提問者即使管道設可用工具操作，仍是只診斷");
        assert_eq!(Handling::Diagnose.run_note(true, true), Note::Diagnose);
    }

    #[test]
    fn a_config_saved_before_this_field_existed_still_loads_with_defaults() {
        let old: Config = serde_json::from_str(r#"{"enabled":true,"telegram_enabled":true}"#).unwrap();
        assert_eq!(old.channel_handling, ChannelHandling::default());
        let partial: Config = serde_json::from_str(r#"{"channel_handling":{"line":"edit"}}"#).unwrap();
        assert_eq!((partial.handling("line"), partial.handling("email")), (Handling::Edit, Handling::Edit));
        let json = serde_json::to_string(&Config::default()).unwrap();
        assert!(json.contains(r#""line":"diagnose""#), "{json}");
    }

    #[test]
    fn same_tag_or_alias_on_one_account_conflicts_but_different_ones_do_not() {
        assert_eq!(conflict(&c(MatchMode::SubjectTag, "", "[A]"), &c(MatchMode::SubjectTag, "", "[a]")), Some("tag"));
        assert_eq!(conflict(&c(MatchMode::Alias, "me+x@g.com", ""), &c(MatchMode::AliasOrTag, "ME+X@g.com", "[B]")), Some("alias"));
        assert_eq!(conflict(&c(MatchMode::AliasOrTag, "me+a@g.com", "[A]"), &c(MatchMode::AliasOrTag, "me+b@g.com", "[B]")), None);
    }

    #[test]
    fn a_dedicated_mailbox_cannot_be_shared() {
        assert_eq!(conflict(&c(MatchMode::Dedicated, "", ""), &c(MatchMode::SubjectTag, "", "[B]")), Some("dedicated"));
    }

    #[test]
    fn no_conflict_across_accounts_or_when_disabled_or_when_empty() {
        let a = c(MatchMode::SubjectTag, "", "[A]");
        assert_eq!(conflict(&a, &Config { account_id: "other".into(), ..a.clone() }), None);
        assert_eq!(conflict(&a, &Config { enabled: false, ..a.clone() }), None);
        assert_eq!(conflict(&c(MatchMode::AliasOrTag, "", ""), &c(MatchMode::AliasOrTag, "", "")), None, "空白欄位不算相同");
    }
}
