//! 自動設定的步驟清單：每個平台要做哪些事、允許去哪些網站、哪些網址是登入頁。純資料，方便測試。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Line,
    Teams,
}

impl Platform {
    /// 臨時系統連線的 id：各平台有自己的瀏覽器設定檔（登入狀態保留）。
    pub fn system_id(self) -> &'static str {
        match self {
            Platform::Line => "autosetup-line",
            Platform::Teams => "autosetup-teams",
        }
    }

    pub fn start_url(self) -> &'static str {
        match self {
            Platform::Line => "https://manager.line.biz/",
            Platform::Teams => "https://portal.azure.com/",
        }
    }

    /// 允許頂層導覽的網域（子網域也算）。登入頁也要在裡面，使用者才能在同一個視窗登入。
    pub fn allowed_hosts(self) -> Vec<String> {
        let hosts: &[&str] = match self {
            Platform::Line => &["line.biz", "line.me"],
            Platform::Teams => &[
                "azure.com",
                "microsoft.com",
                "microsoftonline.com",
                "live.com",
                "office.com",
                "cloud.microsoft",
                "microsoft365.com",
                "msauth.net",
                "msftauth.net",
            ],
        };
        hosts.iter().map(|h| h.to_string()).collect()
    }
}

/// LINE：建新官方帳號，或用現有的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LineMode {
    New { name: String, category: String },
    Existing { account: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineOptions {
    pub mode: LineMode,
    /// 使用者準備好的公開 HTTPS 網址（不含路徑）。
    pub public_url: String,
    /// AITerm 這邊的 LINE 頻道 id（`default` 或自訂）。
    pub channel: String,
    /// 啟用 Messaging API 時要綁的服務提供者（綁定後不能改）；空字串＝只有一個才自動選，否則問使用者。
    #[serde(default)]
    pub provider: String,
    /// 關掉 LINE 自己的自動回應與歡迎訊息。舊進度檔沒有這個欄位，當時一律會關。
    #[serde(default = "yes")]
    pub quiet: bool,
}

fn yes() -> bool {
    true
}

/// 這個 Bot 用到的 Teams 功能：決定要加哪些 Graph 權限。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsFeatures {
    /// 頻道看討論串（帶入前文）。
    #[serde(default)]
    pub thread_context: bool,
    /// 讀取提問附的檔案。
    #[serde(default)]
    pub read_files: bool,
    /// 回覆時把檔案上傳到頻道。
    #[serde(default)]
    pub upload_files: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsOptions {
    pub public_url: String,
    /// AITerm 這邊的 Bot id（`default` 或自訂）。
    pub bot: String,
    /// 訂閱名稱；空字串＝用入口網站預設的第一個。
    #[serde(default)]
    pub subscription: String,
    pub resource_group: String,
    /// 資源群組要新建（否則沿用既有的）。
    pub new_group: bool,
    pub bot_name: String,
    /// 在 Teams 顯示的名稱；空字串＝用 Bot 名稱。
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub features: TeamsFeatures,
    /// 要把 App 加入的團隊名稱；空字串＝只上傳不加入團隊。
    #[serde(default)]
    pub team: String,
}

impl TeamsOptions {
    pub fn shown_name(&self) -> &str {
        [&self.display_name, &self.bot_name].into_iter().map(|s| s.trim()).find(|s| !s.is_empty()).unwrap_or("AITerm")
    }
}

/// Graph 應用程式權限：只加用得到的（都需要管理員同意）。順序固定，方便比對。
pub fn graph_permissions(f: TeamsFeatures) -> Vec<&'static str> {
    let mut out = Vec::new();
    if f.thread_context || f.read_files {
        out.push("ChannelMessage.Read.All");
    }
    if f.read_files {
        out.push("Files.Read.All");
    }
    if f.upload_files {
        out.push("Files.ReadWrite.All");
    }
    out
}

/// 不交給 AI、由主程式直接做的步驟。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SinkAction {
    /// 把 secret／token 存進 AITerm（本機鑰匙圈或 server）。
    SaveLine,
    TestLine,
    /// 把 App ID／租戶／密碼／公開網址存進 AITerm。
    SaveTeams,
    TestTeams,
    /// 產生 Teams 安裝包，放進允許上傳的資料夾。
    TeamsPackage,
    /// 等使用者在 Teams 對 Bot 說一句話、AITerm 收到。
    WaitTeamsMessage,
    /// 等使用者用 LINE 傳一句話給官方帳號、AITerm 收到。
    WaitLineMessage,
}

impl SinkAction {
    /// 等別人傳訊息進來：還沒收到不算失敗，可以先結束。
    pub fn waits(&self) -> bool {
        matches!(self, SinkAction::WaitTeamsMessage | SinkAction::WaitLineMessage)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepKind {
    /// 交給 AI 用瀏覽器完成；`goal` 是給 AI 的目標說明。
    Ai { goal: String },
    Sink(SinkAction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepDef {
    pub id: &'static str,
    pub title: String,
    pub kind: StepKind,
    /// 這一步結束時必須已經讀到的值（例如 `channel_secret`），沒讀到就不算完成。
    pub requires: Vec<&'static str>,
    /// 這一步會在畫面上傳檔案（只有這一步給 AI 上傳工具）。
    pub uploads: bool,
    /// 使用者沒有權限時可以交給管理員，流程先往下。
    pub hand_over: bool,
}

fn ai(id: &'static str, title: &str, goal: String, requires: &[&'static str]) -> StepDef {
    StepDef { id, title: title.into(), kind: StepKind::Ai { goal }, requires: requires.to_vec(), uploads: false, hand_over: false }
}

fn sink(id: &'static str, title: &str, a: SinkAction) -> StepDef {
    StepDef { id, title: title.into(), kind: StepKind::Sink(a), requires: vec![], uploads: false, hand_over: false }
}

/// 祕密類的值：讀到後直接存起來，AI 看不到內容。
pub const SECRET_KEYS: &[&str] = &["channel_secret", "access_token", "client_secret"];

pub fn is_secret_key(k: &str) -> bool {
    SECRET_KEYS.contains(&k)
}

/// 允許 AI 讀取的值（`autosetup_capture_*` 的 key）。
pub fn capture_keys(p: Platform) -> &'static [&'static str] {
    match p {
        Platform::Line => &["channel_secret", "access_token", "channel_id", "account_name", "basic_id"],
        Platform::Teams => &["client_secret", "app_id", "tenant_id"],
    }
}

pub fn line_webhook_url(o: &LineOptions) -> String {
    format!("{}{}", o.public_url.trim_end_matches('/'), aiterm_intake_core::line_channels::webhook_path(&o.channel))
}

pub fn teams_endpoint(o: &TeamsOptions) -> String {
    format!("{}{}", o.public_url.trim_end_matches('/'), aiterm_intake_core::teams_server::WEBHOOK_PATH)
}

pub fn line_steps(o: &LineOptions) -> Vec<StepDef> {
    let mut s = vec![ai(
        "open_manager",
        "開啟 LINE 官方帳號後台",
        "前往 https://manager.line.biz/ 。如果要求登入，系統會自動暫停讓使用者登入。看到帳號清單（或建立帳號的畫面）就完成。".into(),
        &[],
    )];
    let read_name = "用 autosetup_capture_value 讀取帳號名稱（key=account_name）；畫面上看得到 @ 開頭的 ID 也讀取（key=basic_id），看不到就略過。";
    match &o.mode {
        LineMode::New { name, category } => s.push(ai(
            "create_account",
            "建立新的官方帳號",
            format!(
                "建立一個新的 LINE 官方帳號：帳號名稱「{name}」，{}；其他必填欄位用合理的預設值，\
                 不確定的欄位就呼叫 autosetup_need_human 請使用者填。同意條款與送出申請由使用者按。帳號建立好、進入這個帳號的主頁後完成，\
                 並{read_name}",
                match category.trim() {
                    "" => "業種／類別呼叫 autosetup_need_human 請使用者選".to_string(),
                    c => format!("業種／類別選最接近「{c}」的選項"),
                }
            ),
            &["account_name"],
        )),
        LineMode::Existing { account } => s.push(ai(
            "select_account",
            "選擇現有的官方帳號",
            match account.trim() {
                "" => format!(
                    "決定要用哪個官方帳號：帳號清單裡只有一個就開啟它；有好幾個就呼叫 autosetup_need_human，請使用者在瀏覽器點開要用的那個帳號，不要自己選。\
                     使用者點開後（已經在某個帳號的主頁），{read_name}"
                ),
                a => format!("在帳號清單中開啟名稱為「{a}」的官方帳號（找不到就呼叫 autosetup_need_human 請使用者在瀏覽器點開要用的帳號）。進入它的主頁後，{read_name}"),
            },
            &["account_name"],
        )),
    }
    s.push(ai(
        "enable_api",
        "啟用 Messaging API",
        format!(
            "在這個官方帳號的「設定」→「Messaging API」啟用 Messaging API；要選服務提供者（Provider）時，{}（綁定後不能更改）。\
             啟用完成後畫面會顯示 Channel ID，用 autosetup_capture_value 讀取（key=channel_id）。如果早就啟用過，直接讀取 Channel ID 即可。",
            match o.provider.trim() {
                "" => "只有一個現成的就選它，沒有就建立一個叫「AITerm」的，有好幾個就呼叫 autosetup_need_human 請使用者選".to_string(),
                p => format!("選名稱完全等於「{p}」的；找不到就呼叫 autosetup_need_human 請使用者選，不要改選別的也不要自己建立"),
            }
        ),
        &["channel_id"],
    ));
    s.push(ai(
        "response_settings",
        "回應設定",
        if o.quiet {
            "在這個官方帳號的「設定」→「回應設定」：開啟「Webhook」，關閉「自動回應訊息」，關閉「加入好友的歡迎訊息」（聊天功能維持原狀）。每一項先看目前狀態，已經正確就不要按。三項都確認後完成。"
        } else {
            "在這個官方帳號的「設定」→「回應設定」：只開啟「Webhook」，先看目前狀態，已經開著就不要按。自動回應訊息、歡迎訊息、聊天功能都維持原狀，不要更改。確認 Webhook 開著就完成。"
        }
        .into(),
        &[],
    ));
    s.push(ai(
        "group_chats",
        "允許加入群組",
        "在這個官方帳號的「設定」→「帳號設定」的功能切換（Toggle features）區塊，找到「加入群組或多人聊天室」（Group and multi-person chats），\
         選擇允許加入（Allow account to join groups and multi-person chats）。先看目前狀態，已經是允許就不要按；有儲存或確認按鈕就按下去。\
         改完重新載入頁面，確認仍然是允許才完成。在這裡找不到的話，改到 https://developers.line.biz/console/ 開啟這個帳號的 Messaging API channel（Channel ID 見已知資訊），\
         在「Messaging API」分頁的「Allow bot to join group chats」確認或開啟。不要更改其他設定。"
            .into(),
        &[],
    ));
    s.push(ai(
        "channel_secret",
        "取得 Channel secret",
        "前往 https://developers.line.biz/console/ ，開啟這個官方帳號對應的 Messaging API channel（Channel ID 見已知資訊），在「Basic settings」找到 Channel secret，\
         用 autosetup_capture_secret（key=channel_secret）指定顯示它的元素來讀取。不要按「Issue」或「Reissue」重新產生 secret。"
            .into(),
        &["channel_secret"],
    ));
    s.push(ai(
        "access_token",
        "取得長期 access token",
        "在同一個 channel 的「Messaging API」分頁最下方找到 Channel access token（long-lived）。已經有值就直接用 autosetup_capture_secret（key=access_token）讀取；\
         還沒有才按「Issue」發行，再讀取。不要按「Reissue」。"
            .into(),
        &["access_token"],
    ));
    s.push(sink("save", "存進 AITerm", SinkAction::SaveLine));
    s.push(sink("test", "測試憑證", SinkAction::TestLine));
    s.push(ai(
        "webhook",
        "設定並驗證 Webhook",
        format!(
            "在同一個 channel 的「Messaging API」分頁，先看 Webhook URL 目前的值。已經有別的網址時不要直接改：呼叫 autosetup_confirm，問題寫「Webhook 網址目前是（現在的網址），\
             要換成 {url} 嗎？原本的系統會收不到訊息。」；使用者同意後才能取代，同意過就不要再問。\
             空白或已經是這個網址就不用問。接著把 Webhook URL 設為 {url}（編輯後按 Update），再按「Verify」，看到 Success 後確認「Use webhook」是開著的：\
             下方看得到「Webhook redelivery」這一列就是開著，不要再按；看不到才按一次打開，並確認那一列出現。\
             Verify 失敗時用 autosetup_step_failed 回報畫面上的錯誤訊息。",
            url = line_webhook_url(o)
        ),
        &[],
    ));
    s.push(sink("first_message", "確認收得到訊息", SinkAction::WaitLineMessage));
    s
}

pub fn teams_steps(o: &TeamsOptions) -> Vec<StepDef> {
    let sub = if o.subscription.trim().is_empty() { "入口網站預設（清單第一個）的訂閱".to_string() } else { format!("訂閱「{}」", o.subscription) };
    let mut s = vec![ai(
        "open_portal",
        "開啟 Azure 入口網站",
        "前往 https://portal.azure.com/ 。如果要求登入，系統會自動暫停讓使用者登入。看到入口網站首頁就完成。".into(),
        &[],
    )];
    if o.new_group {
        s.push(ai(
            "resource_group",
            "建立資源群組",
            format!("在{sub}中建立資源群組「{}」（區域選離台灣最近的，例如 East Asia）。已經存在就直接完成。", o.resource_group),
            &[],
        ));
    }
    s.push(ai(
        "create_bot",
        "建立 Azure Bot（F0 免費方案）",
        format!(
            "建立 Azure Bot 資源：Bot handle「{}」，{sub}，資源群組「{}」，定價層選 F0（免費），應用程式類型選「單一租用戶」（Single Tenant），\
             建立類型選「建立新的 Microsoft 應用程式識別碼」。按「檢閱 + 建立」→「建立」，等部署完成後完成。不要選付費方案。\
             名稱已被別人使用時，在後面加連字號與 4 位數字再試。",
            o.bot_name, o.resource_group
        ),
        &[],
    ));
    s.push(ai(
        "bot_config",
        "讀取 App ID 並設定訊息端點",
        format!(
            "開啟剛建立的 Bot 資源的「設定」（Configuration）：把「傳訊端點」（Messaging endpoint）設為 {} 並套用。\
             再用 autosetup_capture_value 讀取「Microsoft App ID」（key=app_id）與「應用程式租用戶識別碼」（key=tenant_id）。",
            teams_endpoint(o)
        ),
        &["app_id", "tenant_id"],
    ));
    s.push(ai(
        "teams_channel",
        "啟用 Microsoft Teams 頻道",
        "在這個 Bot 資源的「頻道」（Channels）加入 Microsoft Teams 頻道（服務條款由使用者同意），套用後清單中看到 Microsoft Teams 就完成。已經有了就直接完成。".into(),
        &[],
    ));
    s.push(ai(
        "client_secret",
        "建立用戶端密碼",
        "從 Bot 設定的「Microsoft App ID」旁的「管理密碼」（Manage Password）進到應用程式註冊的「憑證與祕密」，新增用戶端密碼：描述「AITerm」，到期選 24 個月。\
         建立後「值」只會顯示這一次，立刻用 autosetup_capture_secret（key=client_secret）指定顯示「值」（Value，不是祕密識別碼 Secret ID）的元素讀取。不要刪除既有的密碼。"
            .into(),
        &["client_secret"],
    ));
    // 先存檔再等管理員：密碼只在記憶體裡，等待時關掉 AITerm 就得重建一組。
    s.push(sink("save", "存進 AITerm", SinkAction::SaveTeams));
    s.push(sink("test", "測試連線", SinkAction::TestTeams));
    let perms = graph_permissions(o.features);
    if !perms.is_empty() {
        s.push(ai(
            "permissions",
            "加上 Graph 權限",
            format!(
                "在 Azure 入口網站開啟這個應用程式註冊（App ID 見已知資訊）的「API 權限」：新增權限 → Microsoft Graph →「應用程式權限」，加入 {}。\
                 清單中看得到這些權限就完成；這一步不用管狀態是不是「已授與」，也不要按「授與管理員同意」。不要移除其他權限。",
                perms.join("、")
            ),
            &[],
        ));
        let mut consent = ai(
            "admin_consent",
            "管理員同意權限",
            format!(
                "在同一個「API 權限」頁面看 {} 的狀態。都是「已授與」就完成；還沒有就按「授與管理員同意」（系統會暫停，交給使用者按）。\
                 按鈕是灰的、或畫面說需要系統管理員，就呼叫 autosetup_report_blocked 說明原因。",
                perms.join("、")
            ),
            &[],
        );
        consent.hand_over = true;
        s.push(consent);
    }
    s.push(sink("package", "產生 Teams 安裝包", SinkAction::TeamsPackage));
    let team = if o.team.trim().is_empty() { "（不用加入團隊，上傳完就完成）".to_string() } else { format!("再把它加入團隊「{}」", o.team) };
    let mut up = ai(
        "upload_app",
        "上傳到 Teams",
        format!(
            "前往 https://teams.microsoft.com/ ，在「應用程式」→「管理您的應用程式」→「上傳應用程式」。有「上傳自訂應用程式」就選它；\
             沒有、但有「將應用程式上傳到貴組織的應用程式目錄」時，代表使用者自己就是管理員：先用 autosetup_confirm 問使用者，說明 App 會進到公司的應用程式目錄、其他同事可能看得到，同意後才選它。\
             不要選「將應用程式提交給您的組織」。選好後用 sys_file_upload 上傳已知資訊中的安裝包檔案，{team}。\
             上面兩個選項都沒有、或畫面說公司政策不允許時，呼叫 autosetup_report_blocked 說明原因。上傳後出現錯誤就再試一次，還是失敗也呼叫 autosetup_report_blocked，照抄畫面上的錯誤文字。"
        ),
        &[],
    );
    up.uploads = true;
    up.hand_over = true;
    s.push(up);
    s.push(sink("first_message", "確認收得到訊息", SinkAction::WaitTeamsMessage));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(mode: LineMode) -> LineOptions {
        LineOptions { mode, public_url: "https://bot.example.com/".into(), channel: "acme".into(), provider: String::new(), quiet: true }
    }

    fn teams(features: TeamsFeatures, new_group: bool) -> TeamsOptions {
        TeamsOptions { public_url: "https://bot.example.com".into(), bot: "default".into(), subscription: String::new(), resource_group: "rg-aiterm".into(), new_group, bot_name: "aiterm-bot".into(), display_name: String::new(), features, team: "T1 Group".into() }
    }

    fn goal(s: &[StepDef], id: &str) -> String {
        match &s.iter().find(|x| x.id == id).unwrap().kind {
            StepKind::Ai { goal } => goal.clone(),
            k => panic!("{k:?}"),
        }
    }

    fn ids(s: &[StepDef]) -> Vec<&str> {
        s.iter().map(|x| x.id).collect()
    }

    #[test]
    fn line_new_and_existing_differ_only_in_how_the_account_is_chosen_and_save_comes_before_the_webhook_check() {
        let new = line_steps(&line(LineMode::New { name: "客服".into(), category: "資訊".into() }));
        let old = line_steps(&line(LineMode::Existing { account: "客服".into() }));
        assert_eq!(ids(&new), ["open_manager", "create_account", "enable_api", "response_settings", "group_chats", "channel_secret", "access_token", "save", "test", "webhook", "first_message"]);
        assert_eq!(ids(&old)[1], "select_account");
        assert_eq!(ids(&old)[2..], ids(&new)[2..]);
        // Verify 會打進 AITerm，AITerm 用 secret 驗簽：存進去之後才能 Verify。
        let pos = |id| ids(&new).iter().position(|x| *x == id).unwrap();
        assert!(pos("save") < pos("webhook"));
        let goal = goal(&new, "webhook");
        assert!(goal.contains("https://bot.example.com/line/webhook/acme"), "{goal}");
        assert!(goal.contains("已經有別的網址時不要直接改") && goal.contains("autosetup_confirm"), "{goal}");
        assert!(new.last().unwrap().kind == StepKind::Sink(SinkAction::WaitLineMessage));
        for s in [&new, &old] {
            let g = super::tests::goal(s, "group_chats");
            assert!(["帳號設定", "加入群組", "Allow account to join groups", "已經是允許就不要按"].iter().all(|w| g.contains(w)), "{g}");
        }
        assert_eq!(new.iter().find(|s| s.id == "channel_secret").unwrap().requires, ["channel_secret"]);
    }

    #[test]
    fn live_line_settings_are_only_changed_when_asked_and_a_blank_account_is_chosen_by_the_user() {
        let steps = |quiet, account: &str| line_steps(&LineOptions { quiet, ..line(LineMode::Existing { account: account.into() }) });
        assert!(goal(&steps(true, "客服"), "response_settings").contains("關閉「自動回應訊息」"));
        let keep = goal(&steps(false, "客服"), "response_settings");
        assert!(!keep.contains("關閉") && keep.contains("維持原狀") && keep.contains("Webhook"), "{keep}");
        let blank = goal(&steps(false, " "), "select_account");
        assert!(blank.contains("只有一個就開啟它") && blank.contains("autosetup_need_human") && !blank.contains("「」"), "{blank}");
        let new = goal(&line_steps(&line(LineMode::New { name: "客服".into(), category: String::new() })), "create_account");
        assert!(new.contains("類別呼叫 autosetup_need_human") && !new.contains("「」"), "{new}");
        // 舊進度檔沒有 quiet：當時一律會關。
        let old: LineOptions = serde_json::from_str(r#"{"mode":{"kind":"existing","account":"a"},"public_url":"https://x","channel":"default"}"#).unwrap();
        assert!(old.quiet);
    }

    #[test]
    fn the_line_provider_is_the_chosen_one_and_never_guessed_among_several() {
        let goal = |provider: &str| {
            let o = LineOptions { provider: provider.into(), ..line(LineMode::Existing { account: "客服".into() }) };
            let StepKind::Ai { goal } = line_steps(&o).into_iter().find(|s| s.id == "enable_api").unwrap().kind else { panic!() };
            goal
        };
        assert!(goal(" AITERM-TEST ").contains("「AITERM-TEST」"));
        assert!(goal("").contains("有好幾個就呼叫 autosetup_need_human") && !goal("").contains("第一個"));
    }

    #[test]
    fn teams_adds_only_the_graph_permissions_the_enabled_features_need() {
        assert!(graph_permissions(TeamsFeatures::default()).is_empty());
        assert_eq!(graph_permissions(TeamsFeatures { thread_context: true, ..Default::default() }), ["ChannelMessage.Read.All"]);
        assert_eq!(graph_permissions(TeamsFeatures { read_files: true, ..Default::default() }), ["ChannelMessage.Read.All", "Files.Read.All"]);
        assert_eq!(graph_permissions(TeamsFeatures { thread_context: true, read_files: true, upload_files: true }), ["ChannelMessage.Read.All", "Files.Read.All", "Files.ReadWrite.All"]);
        let none = teams_steps(&teams(TeamsFeatures::default(), false));
        assert!(!ids(&none).contains(&"permissions") && !ids(&none).contains(&"resource_group"));
        let all = teams_steps(&teams(TeamsFeatures { upload_files: true, ..Default::default() }, true));
        assert_eq!(ids(&all), ["open_portal", "resource_group", "create_bot", "bot_config", "teams_channel", "client_secret", "save", "test", "permissions", "admin_consent", "package", "upload_app", "first_message"]);
        let StepKind::Ai { goal } = &all.iter().find(|s| s.id == "create_bot").unwrap().kind else { panic!() };
        assert!(goal.contains("F0") && goal.contains("單一租用戶"), "{goal}");
        let StepKind::Ai { goal } = &all.iter().find(|s| s.id == "bot_config").unwrap().kind else { panic!() };
        assert!(goal.contains("https://bot.example.com/teams/messages"), "{goal}");
        assert!(all.iter().filter(|s| s.uploads).map(|s| s.id).eq(["upload_app"]), "只有上傳那一步能傳檔");
        let up = self::goal(&all, "upload_app");
        assert!(["貴組織的應用程式目錄", "autosetup_confirm", "不要選「將應用程式提交給您的組織」"].iter().all(|w| up.contains(w)), "{up}");
        assert!(all.iter().filter(|s| s.hand_over).map(|s| s.id).eq(["admin_consent", "upload_app"]), "只有這兩步可以交給管理員");
        assert!(!ids(&none).contains(&"admin_consent"));
    }

    #[test]
    fn the_name_shown_in_teams_falls_back_to_the_bot_name() {
        let o = teams(TeamsFeatures::default(), true);
        assert_eq!(o.shown_name(), "aiterm-bot");
        assert_eq!(TeamsOptions { display_name: " 客服 ".into(), ..o }.shown_name(), "客服");
    }

    #[test]
    fn each_platform_has_its_own_browser_profile_and_allows_its_login_pages() {
        assert_ne!(Platform::Line.system_id(), Platform::Teams.system_id());
        assert!(Platform::Line.allowed_hosts().contains(&"line.me".to_string()));
        assert!(Platform::Teams.allowed_hosts().contains(&"microsoftonline.com".to_string()));
        assert!(is_secret_key("client_secret") && !is_secret_key("app_id"));
    }
}
