//! Teams 機器人收到的 Activity → 問題收集要的資料。純函式，不碰網路與資料庫。
//! 規格：docs/superpowers/specs/2026-12-02-teams-bot-and-server-sync-design.md（子專案 A 核心）
//! 協定事實與未確認處：docs/superpowers/specs/teams-bot-protocol-notes.md
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 訊息從哪裡來：頻道（被 @ 才會收到）或私訊。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamsKind {
    Channel,
    Personal,
}

/// 之後要回覆（可能延後數分鐘）所需的位址。要整份存起來，不可只存 conversation id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvRef {
    /// 入站 activity 的 `serviceUrl`，原樣保存（出站時才正規化結尾斜線）。不可寫死。
    pub service_url: String,
    pub conversation_id: String,
    /// `channelData.channel.id`，只有頻道才有。
    #[serde(default)]
    pub channel_id: Option<String>,
    /// `channelData.replyChain.id`（官方標為 preview），只有頻道且 Teams 有送才有。
    #[serde(default)]
    pub reply_chain_id: Option<String>,
    /// 入站 activity 的 `id`，用來回覆到那一則。
    pub activity_id: String,
    pub tenant: String,
    /// Team 的 Entra 群組 id（`channelData.team.aadGroupId`）；上傳檔案到頻道要用。舊資料沒有。
    #[serde(default)]
    pub team_group_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsInbound {
    pub activity_id: String,
    pub kind: TeamsKind,
    /// `from.aadObjectId`；沒有時退回 `from.id`。
    pub sender_aad: String,
    pub sender_name: String,
    /// 去掉「@Bot」之後的內文（其他人的 mention 保留），HTML 實體已還原。
    pub text: String,
    pub tenant: String,
    pub conv: ConvRef,
    /// 訊息附的圖片與檔案（只記位置，內容要另外下載）。
    #[serde(default)]
    pub attachments: Vec<TeamsAttachment>,
    /// 這則訊息是哪個 Bot 收到的（`teams_bots` 的 id）；空字串視為 default。由入站流程依 audience 設定。
    #[serde(default)]
    pub bot: String,
    /// 頻道訊息附了檔案：Bot 收到的 activity 不含檔案本身（檔案存在 SharePoint），要靠這組位置用 Graph 讀訊息再下載。
    #[serde(default)]
    pub channel_msg: Option<ChannelMsg>,
    /// 這題之前、同一討論串裡的一般發言（專案選「整個討論串」時，入站流程用 Graph 讀來的快照）。
    #[serde(default)]
    pub thread: Vec<ThreadMsg>,
}

/// 用 Microsoft Graph 找回一則頻道訊息所需的位置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelMsg {
    /// Team 的 Entra 群組 id（`channelData.team.aadGroupId`，GUID；不是 `19:…@thread.tacv2`）。
    pub group_id: String,
    /// `channelData.channel.id`。
    pub channel_id: String,
    /// 討論串根訊息 id。
    pub root_id: String,
    /// 這則是回覆時的回覆 id；根貼文為 `None`。
    pub reply_id: Option<String>,
    /// activity 本身有檔案訊號（`reference` 附件或本文的 `<attachment`）。沒有訊號也會問 Graph（實機看到 activity 可能什麼都不帶），
    /// 但這時讀不到只記 log，不在題目上寫「下載失敗」。
    #[serde(default)]
    pub hinted: bool,
    /// activity 附件的 contentType（只供診斷 log，不含內容）。
    #[serde(default)]
    pub seen_types: Vec<String>,
}

/// 討論串裡一則一般發言（不是機器人、不是系統訊息）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMsg {
    /// 訊息 id（毫秒時間戳，與 activity id 相同）。
    pub id: String,
    /// 發言時間（Unix 秒）。
    pub at: i64,
    pub author: String,
    /// `teams:<Entra object id>`，與白名單的寫法相同；取不到就是空字串。
    pub address: String,
    pub text: String,
    /// 根貼文。
    #[serde(default)]
    pub root: bool,
}

/// 附件怎麼下載：`downloadUrl` 本身已含授權（私訊上傳的檔案）；其餘的圖片要帶 Bot 的 token。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachAuth {
    PreAuthorized,
    BotToken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsAttachment {
    pub name: String,
    pub url: String,
    pub auth: AttachAuth,
    pub is_image: bool,
}

/// 從 `attachments` 挑出能下載的圖片與檔案：
/// - `application/vnd.microsoft.teams.file.download.info`：`content.downloadUrl` 是預先授權的短效連結（私訊上傳檔案）；
/// - `image/*` 且有 `contentUrl`：貼上的圖片，要帶 Bot 的 token 下載。
/// 其他（text/html 本文、mention 卡片、頻道裡的 SharePoint 連結）一律略過；頻道檔案另由 [`channel_msg_of`] 判斷、走 Graph。
fn parse_attachments(v: &Value) -> Vec<TeamsAttachment> {
    let mut out = Vec::new();
    for a in v.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        let ct = a.get("contentType").and_then(Value::as_str).unwrap_or_default();
        let name = a.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_string();
        if ct == "application/vnd.microsoft.teams.file.download.info" {
            if let Some(url) = a.pointer("/content/downloadUrl").and_then(Value::as_str).filter(|u| !u.is_empty()) {
                let is_image = a.pointer("/content/fileType").and_then(Value::as_str).is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp"));
                out.push(TeamsAttachment { name, url: url.to_string(), auth: AttachAuth::PreAuthorized, is_image });
            }
        } else if ct.starts_with("image/") {
            if let Some(url) = a.get("contentUrl").and_then(Value::as_str).filter(|u| !u.is_empty()) {
                out.push(TeamsAttachment { name, url: url.to_string(), auth: AttachAuth::BotToken, is_image: true });
            }
        }
    }
    out
}

/// 頻道訊息是不是附了檔案：附件有 `reference`（SharePoint 連結），或 text/html 本文裡有 `<attachment` 標籤。
/// 官方文件沒有保證頻道 activity 會帶哪一種，所以兩種訊號都認；有訊號才多打一次 Graph。
fn has_file_hint(v: &Value) -> bool {
    v.get("attachments").and_then(Value::as_array).into_iter().flatten().any(|a| {
        let ct = a.get("contentType").and_then(Value::as_str).unwrap_or_default();
        ct == "reference" || (ct == "text/html" && a.get("content").and_then(Value::as_str).is_some_and(|c| c.contains("<attachment")))
    })
}

/// 頻道且有檔案訊號、且拿得到 Team 的 Entra 群組 id 時，回傳 Graph 定位。
fn channel_msg_of(v: &Value, activity_id: &str, conversation_id: &str, channel_id: Option<&str>) -> Option<ChannelMsg> {
    let group = v.pointer("/channelData/team/aadGroupId").and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty())?;
    let channel = channel_id?;
    let hinted = has_file_hint(v);
    let seen_types: Vec<String> = v.get("attachments").and_then(Value::as_array).into_iter().flatten().map(|a| a.get("contentType").and_then(Value::as_str).unwrap_or("?").to_string()).collect();
    let root = conversation_id.split(";messageid=").nth(1).map(|r| r.split(';').next().unwrap_or(r).trim()).filter(|r| !r.is_empty());
    let (root_id, reply_id) = match root {
        Some(r) if r != activity_id => (r.to_string(), Some(activity_id.to_string())),
        Some(r) => (r.to_string(), None),
        None => (activity_id.to_string(), None),
    };
    Some(ChannelMsg { group_id: group.to_string(), channel_id: channel.to_string(), root_id, reply_id, hinted, seen_types })
}

impl TeamsInbound {
    /// 白名單與未知寄件者用的位址：`teams:<aadObjectId>`（小寫，與其他管道一樣比對不分大小寫）。
    pub fn address(&self) -> String {
        address_for(&self.sender_aad)
    }
}

pub fn address_for(sender: &str) -> String {
    format!("teams:{}", sender.trim().to_lowercase())
}

/// 不開題的原因（不是錯誤：Teams 會送很多不是提問的 activity）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    /// `type` 不是 `message`（conversationUpdate、typing、messageReaction…）。
    NotMessage(String),
    /// 移除自己的 mention 後沒有文字。
    EmptyText,
    /// 不是頻道也不是私訊（例如群組聊天）；這次範圍不處理。
    UnsupportedConversation(String),
    /// 缺必要欄位。
    Malformed(&'static str),
}

impl Skip {
    /// 可寫入日誌的原因。
    pub fn reason(&self) -> String {
        match self {
            Skip::NotMessage(t) => format!("不是訊息（type={t}）"),
            Skip::EmptyText => "去掉 @Bot 後沒有文字".into(),
            Skip::UnsupportedConversation(t) => format!("不支援的對話類型（conversationType={t}）"),
            Skip::Malformed(f) => format!("activity 缺少欄位 {f}"),
        }
    }
}

/// 解析一個 Activity。`bot_app_id` 用來判斷哪個 mention 是自己。
///
/// 規則（協定筆記）：只處理 `type == "message"`；「是否頻道」看 `channelData.channel.id` 或 `channelData.team.id`
/// 是否存在（頻道的 conversationType 值官方未確認，不依賴它）；不是頻道時，`conversationType == "personal"`
/// 或根本沒有 channelData 才算私訊，其餘（例如 groupChat）不處理。
pub fn parse_activity(v: &Value, bot_app_id: &str) -> Result<TeamsInbound, Skip> {
    let s = |p: &str| v.pointer(p).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_string);
    let kind_str = s("/type").unwrap_or_default();
    if kind_str != "message" {
        return Err(Skip::NotMessage(kind_str));
    }
    let activity_id = s("/id").ok_or(Skip::Malformed("id"))?;
    let service_url = s("/serviceUrl").ok_or(Skip::Malformed("serviceUrl"))?;
    let conversation_id = s("/conversation/id").ok_or(Skip::Malformed("conversation.id"))?;
    let sender_aad = s("/from/aadObjectId").or_else(|| s("/from/id")).ok_or(Skip::Malformed("from"))?;
    let sender_name = s("/from/name").unwrap_or_default();
    let tenant = s("/channelData/tenant/id").or_else(|| s("/conversation/tenantId")).unwrap_or_default();

    let channel_id = s("/channelData/channel/id");
    let is_channel = channel_id.is_some() || s("/channelData/team/id").is_some();
    let conv_type = s("/conversation/conversationType");
    let kind = if is_channel {
        TeamsKind::Channel
    } else if conv_type.as_deref() == Some("personal") || v.get("channelData").is_none() {
        TeamsKind::Personal
    } else {
        return Err(Skip::UnsupportedConversation(conv_type.unwrap_or_default()));
    };

    let raw = v.get("text").and_then(Value::as_str).unwrap_or_default();
    let text = decode_entities(&remove_own_mentions(v, raw, bot_app_id)).trim().to_string();
    let attachments = parse_attachments(v);
    let channel_msg = if kind == TeamsKind::Channel { channel_msg_of(v, &activity_id, &conversation_id, channel_id.as_deref()) } else { None };
    // 只有圖片／檔案、沒有文字的訊息也要收（內文由呼叫端補一句說明）。
    if text.is_empty() && attachments.is_empty() && channel_msg.is_none() {
        return Err(Skip::EmptyText);
    }
    let reply_chain_id = if kind == TeamsKind::Channel { s("/channelData/replyChain/id") } else { None };
    Ok(TeamsInbound {
        activity_id: activity_id.clone(),
        kind,
        sender_aad,
        sender_name,
        text,
        tenant: tenant.clone(),
        conv: ConvRef { service_url, conversation_id, channel_id, reply_chain_id, activity_id, tenant, team_group_id: s("/channelData/team/aadGroupId") },
        attachments,
        bot: String::new(),
        channel_msg,
        thread: Vec::new(),
    })
}

/// 被提及者是不是自己：`mentioned.id` 等於 App ID、`28:<App ID>`，或等於 `recipient.id`。
fn is_self(mentioned_id: &str, bot_app_id: &str, recipient_id: &str) -> bool {
    let id = mentioned_id.trim();
    let app = bot_app_id.trim();
    if id.is_empty() {
        return false;
    }
    (!app.is_empty() && (id.eq_ignore_ascii_case(app) || id.eq_ignore_ascii_case(&format!("28:{app}"))))
        || (!recipient_id.trim().is_empty() && id == recipient_id.trim())
}

/// 用「自己的」mention entity 的 `text` 從內文移除（官方建議：Replace 後 trim）；其他人的 mention 原樣保留。
fn remove_own_mentions(v: &Value, text: &str, bot_app_id: &str) -> String {
    let recipient = v.pointer("/recipient/id").and_then(Value::as_str).unwrap_or_default();
    let mut out = text.to_string();
    for e in v.get("entities").and_then(Value::as_array).into_iter().flatten() {
        if e.get("type").and_then(Value::as_str) != Some("mention") {
            continue;
        }
        let mid = e.pointer("/mentioned/id").and_then(Value::as_str).unwrap_or_default();
        if !is_self(mid, bot_app_id, recipient) {
            continue;
        }
        if let Some(t) = e.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
            out = out.replace(t, "");
        }
    }
    out
}

/// 還原 Teams 內文常見的 HTML 實體（只還原一層，單次掃描，`&amp;lt;` → `&lt;`）。不認得的原樣保留。
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let decoded = rest.find(';').filter(|&j| j <= 10).and_then(|j| {
            let name = &rest[1..j];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| name.strip_prefix('#').and_then(|d| d.parse::<u32>().ok()))
                    .and_then(char::from_u32),
            };
            c.map(|c| (c, j))
        });
        match decoded {
            Some((c, j)) => {
                out.push(c);
                rest = &rest[j + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const APP: &str = "c9e8c047-2a74-40a2-b28a-b162d5f5327c";
    const SVC: &str = "https://smba.trafficmanager.net/amer/";

    /// 依官方文件「頻道 @Bot」格式自編。
    fn channel_at_bot() -> Value {
        json!({
            "type": "message",
            "id": "1481567603816",
            "timestamp": "2026-12-02T08:00:00.000Z",
            "serviceUrl": SVC,
            "channelId": "msteams",
            "from": { "id": "29:1I9Is_Sx0O-Iy2rQ7Xz1lcaPKlO9eqmBRTBuW6XzkFtcjqx", "name": "Larry Brown", "aadObjectId": "AAAA1111-2222-3333-4444-555566667777" },
            "conversation": { "isGroup": true, "conversationType": "channel", "id": "19:abc@thread.skype;messageid=1481567603816", "tenantId": "tid-1" },
            "recipient": { "id": format!("28:{APP}"), "name": "Help Bot" },
            "textFormat": "plain",
            "text": "<at>Help Bot</at> 系統登不進去，錯誤碼 500",
            "entities": [
                { "type": "mention", "mentioned": { "id": format!("28:{APP}"), "name": "Help Bot" }, "text": "<at>Help Bot</at>" },
                { "type": "clientInfo", "locale": "zh-TW", "country": "TW", "platform": "Web" }
            ],
            "channelData": {
                "teamsChannelId": "19:abc@thread.skype",
                "teamsTeamId": "19:team@thread.skype",
                "channel": { "id": "19:abc@thread.skype" },
                "team": { "id": "19:team@thread.skype" },
                "tenant": { "id": "tid-1" },
                "replyChain": { "id": "1481567603816" }
            }
        })
    }

    /// 依官方 1:1 範例格式自編（`conversation.id` 以 `a:` 開頭、channelData 只有 tenant）。
    fn personal() -> Value {
        json!({
            "type": "message",
            "id": "1485983408511",
            "serviceUrl": SVC,
            "channelId": "msteams",
            "from": { "id": "29:1XJKJMvc5GBtc2JwZq0oj8tHZmzrQgFmB39ATiQWA85gQ", "name": "Megan Bowen", "aadObjectId": "7faf080b-1111-2222-3333-444455556666" },
            "conversation": { "conversationType": "personal", "id": "a:17I0kl9EkpE1O9PH5TWrzrLNwnWWcfrU7QZjKR0WSfOpzbfcAg2IaydGElSo10tVr4C7Fc6GtieTJX663WuJCc1uA83n4CSrHSgGBj5XNYLcVlJAs2ZX8DbYBPck201w-", "tenantId": "tid-1" },
            "recipient": { "id": format!("28:{APP}"), "name": "Help Bot" },
            "textFormat": "plain",
            "text": "  請問報表怎麼匯出？  ",
            "channelData": { "tenant": { "id": "tid-1" } }
        })
    }

    #[test]
    fn a_channel_message_that_mentions_the_bot_is_parsed_with_the_mention_removed() {
        let got = parse_activity(&channel_at_bot(), APP).unwrap();
        assert_eq!(got.kind, TeamsKind::Channel);
        assert_eq!(got.text, "系統登不進去，錯誤碼 500");
        assert_eq!((got.sender_aad.as_str(), got.sender_name.as_str()), ("AAAA1111-2222-3333-4444-555566667777", "Larry Brown"));
        assert_eq!(got.address(), "teams:aaaa1111-2222-3333-4444-555566667777");
        assert_eq!(got.tenant, "tid-1");
        assert_eq!(
            got.conv,
            ConvRef {
                service_url: SVC.into(),
                conversation_id: "19:abc@thread.skype;messageid=1481567603816".into(),
                channel_id: Some("19:abc@thread.skype".into()),
                reply_chain_id: Some("1481567603816".into()),
                activity_id: "1481567603816".into(),
                tenant: "tid-1".into(),
                team_group_id: None,
            }
        );
        let back: ConvRef = serde_json::from_str(&serde_json::to_string(&got.conv).unwrap()).unwrap();
        assert_eq!(back, got.conv, "ConvRef 要能存進資料庫再讀回來");
    }

    #[test]
    fn other_peoples_mentions_are_kept_and_only_our_own_is_removed() {
        let mut v = channel_at_bot();
        v["text"] = json!("<at>Help Bot</at> 請幫 <at>Alice Wu</at> 看一下這個錯誤");
        v["entities"] = json!([
            { "type": "mention", "mentioned": { "id": "29:alice-id", "name": "Alice Wu" }, "text": "<at>Alice Wu</at>" },
            { "type": "mention", "mentioned": { "id": format!("28:{APP}"), "name": "Help Bot" }, "text": "<at>Help Bot</at>" }
        ]);
        assert_eq!(parse_activity(&v, APP).unwrap().text, "請幫 <at>Alice Wu</at> 看一下這個錯誤");
    }

    #[test]
    fn a_mention_is_ours_by_bare_app_id_or_by_recipient_id_but_not_otherwise() {
        // mentioned.id 是不帶 28: 的 App ID
        let mut v = channel_at_bot();
        v["entities"][0]["mentioned"]["id"] = json!(APP);
        assert_eq!(parse_activity(&v, APP).unwrap().text, "系統登不進去，錯誤碼 500");
        // mentioned.id 等於 recipient.id（即使設定的 App ID 不同）
        let mut v = channel_at_bot();
        v["recipient"]["id"] = json!("28:some-other-registration");
        v["entities"][0]["mentioned"]["id"] = json!("28:some-other-registration");
        assert_eq!(parse_activity(&v, APP).unwrap().text, "系統登不進去，錯誤碼 500");
        // 名稱一樣但 id 不是自己：不移除
        let mut v = channel_at_bot();
        v["entities"][0]["mentioned"]["id"] = json!("29:someone-named-help-bot");
        assert_eq!(parse_activity(&v, APP).unwrap().text, "<at>Help Bot</at> 系統登不進去，錯誤碼 500");
    }

    #[test]
    fn a_personal_chat_is_parsed_as_personal_with_no_channel_fields() {
        let got = parse_activity(&personal(), APP).unwrap();
        assert_eq!(got.kind, TeamsKind::Personal);
        assert_eq!(got.text, "請問報表怎麼匯出？");
        assert_eq!(got.sender_aad, "7faf080b-1111-2222-3333-444455556666");
        assert_eq!((got.conv.channel_id.clone(), got.conv.reply_chain_id.clone()), (None, None));
        assert!(got.conv.conversation_id.starts_with("a:"));
        assert_eq!(got.conv.activity_id, "1485983408511");
    }

    #[test]
    fn a_channel_is_recognised_by_channel_data_even_when_conversation_type_is_unknown() {
        let mut v = channel_at_bot();
        v["conversation"]["conversationType"] = json!("someNewValue");
        assert_eq!(parse_activity(&v, APP).unwrap().kind, TeamsKind::Channel);
        let mut v = channel_at_bot();
        v["conversation"].as_object_mut().unwrap().remove("conversationType");
        v["channelData"].as_object_mut().unwrap().remove("channel");
        let got = parse_activity(&v, APP).unwrap();
        assert_eq!(got.kind, TeamsKind::Channel, "只有 team.id 也算頻道");
        assert_eq!(got.conv.channel_id, None);
    }

    #[test]
    fn a_group_chat_is_not_handled_but_a_conversation_without_channel_data_is_personal() {
        let mut v = personal();
        v["conversation"]["conversationType"] = json!("groupChat");
        assert_eq!(parse_activity(&v, APP).unwrap_err(), Skip::UnsupportedConversation("groupChat".into()));
        let mut v = personal();
        v["conversation"].as_object_mut().unwrap().remove("conversationType");
        v.as_object_mut().unwrap().remove("channelData");
        let got = parse_activity(&v, APP).unwrap();
        assert_eq!((got.kind, got.tenant.as_str()), (TeamsKind::Personal, "tid-1"), "沒有 channelData 時租戶退回 conversation.tenantId");
    }

    #[test]
    fn without_aad_object_id_the_sender_falls_back_to_from_id() {
        let mut v = channel_at_bot();
        v["from"].as_object_mut().unwrap().remove("aadObjectId");
        let got = parse_activity(&v, APP).unwrap();
        assert_eq!(got.sender_aad, "29:1I9Is_Sx0O-Iy2rQ7Xz1lcaPKlO9eqmBRTBuW6XzkFtcjqx");
        assert_eq!(got.address(), "teams:29:1i9is_sx0o-iy2rq7xz1lcapklo9eqmbrtbuw6xzkftcjqx");
    }

    #[test]
    fn a_channel_post_with_a_file_hint_gets_a_graph_locator() {
        // 根貼文：本文 html 有 <attachment> 標籤（官方沒保證頻道 activity 帶哪種訊號，兩種都認）。
        let mut v = channel_at_bot();
        v["channelData"]["team"]["aadGroupId"] = json!("11111111-2222-3333-4444-555555555555");
        v["attachments"] = json!([{ "contentType": "text/html", "content": "<p>log</p><attachment id=\"abc\"></attachment>" }]);
        let m = parse_activity(&v, APP).unwrap().channel_msg.unwrap();
        assert_eq!(m.group_id, "11111111-2222-3333-4444-555555555555");
        assert_eq!(m.channel_id, "19:abc@thread.skype");
        assert_eq!((m.root_id.as_str(), m.reply_id), ("1481567603816", None), "activity id 等於 messageid 就是根貼文");
        // 回覆：conversation id 的 messageid 是根，activity id 是這則回覆。
        let mut r = v.clone();
        r["id"] = json!("1481567699999");
        r["attachments"] = json!([{ "contentType": "reference", "contentUrl": "https://c.sharepoint.com/x.txt", "name": "x.txt" }]);
        let m = parse_activity(&r, APP).unwrap().channel_msg.unwrap();
        assert_eq!((m.root_id.as_str(), m.reply_id.as_deref()), ("1481567603816", Some("1481567699999")));
    }

    #[test]
    fn graph_locator_needs_a_group_id_and_a_channel_but_not_a_hint() {
        let mut v = channel_at_bot();
        v["channelData"]["team"]["aadGroupId"] = json!("g");
        let m = parse_activity(&v, APP).unwrap().channel_msg.expect("沒有檔案訊號也要問 Graph：實機的 activity 可能什麼都不帶");
        assert!(!m.hinted && m.seen_types.is_empty());
        let mut v = channel_at_bot();
        v["attachments"] = json!([{ "contentType": "reference", "contentUrl": "https://c.sharepoint.com/x" }]);
        assert!(parse_activity(&v, APP).unwrap().channel_msg.is_none(), "沒有 aadGroupId 就無法呼叫 Graph");
        let mut v = personal();
        v["attachments"] = json!([{ "contentType": "text/html", "content": "<attachment id=\"1\">" }]);
        assert!(parse_activity(&v, APP).unwrap().channel_msg.is_none(), "私訊走原本的 file.download.info");
    }

    #[test]
    fn a_file_only_channel_post_is_not_dropped_as_empty() {
        let mut v = channel_at_bot();
        v["text"] = json!("<at>Help Bot</at>");
        v["channelData"]["team"]["aadGroupId"] = json!("g");
        v["attachments"] = json!([{ "contentType": "reference", "contentUrl": "https://c.sharepoint.com/x" }]);
        assert!(parse_activity(&v, APP).is_ok());
    }

    #[test]
    fn non_message_activities_are_skipped() {
        for t in ["conversationUpdate", "typing", "messageReaction", "invoke"] {
            let mut v = personal();
            v["type"] = json!(t);
            assert_eq!(parse_activity(&v, APP).unwrap_err(), Skip::NotMessage(t.into()));
        }
    }

    #[test]
    fn a_message_that_is_empty_after_removing_our_mention_is_skipped() {
        let mut v = channel_at_bot();
        v["text"] = json!("<at>Help Bot</at>&nbsp; \n");
        assert_eq!(parse_activity(&v, APP).unwrap_err(), Skip::EmptyText);
        let mut v = personal();
        v["text"] = json!("   ");
        assert_eq!(parse_activity(&v, APP).unwrap_err(), Skip::EmptyText);
        let mut v = personal();
        v.as_object_mut().unwrap().remove("text");
        assert_eq!(parse_activity(&v, APP).unwrap_err(), Skip::EmptyText, "附件訊息沒有 text 欄位");
    }

    #[test]
    fn html_entities_are_decoded_after_removing_the_mention() {
        let mut v = channel_at_bot();
        v["text"] = json!("<at>R&amp;D Bot</at> a &lt; b &amp;&amp; c &gt; d&nbsp;&quot;x&quot; &#39;y&#39; &amp;lt;");
        v["entities"][0]["text"] = json!("<at>R&amp;D Bot</at>");
        assert_eq!(parse_activity(&v, APP).unwrap().text, "a < b && c > d \"x\" 'y' &lt;", "&amp;lt; 只還原一層");
    }

    #[test]
    fn missing_required_fields_are_reported() {
        for (field, f) in [("id", "id"), ("serviceUrl", "serviceUrl"), ("conversation", "conversation.id"), ("from", "from")] {
            let mut v = personal();
            v.as_object_mut().unwrap().remove(field);
            assert_eq!(parse_activity(&v, APP).unwrap_err(), Skip::Malformed(f), "{field}");
        }
    }

    #[test]
    fn pictures_and_uploaded_files_are_picked_out_and_everything_else_is_ignored() {
        let mut v = personal();
        v["text"] = json!("");
        v["attachments"] = json!([
            { "contentType": "image/png", "contentUrl": "https://smba.trafficmanager.net/amer/v3/attachments/0-x/views/original", "name": "image.png" },
            { "contentType": "application/vnd.microsoft.teams.file.download.info", "name": "報表.xlsx", "contentUrl": "https://c.sharepoint.com/x", "content": { "downloadUrl": "https://c.sharepoint.com/dl?tempauth=1", "uniqueId": "u", "fileType": "xlsx" } },
            { "contentType": "text/html", "content": "<p>hi</p>" },
            { "contentType": "image/png" }
        ]);
        let m = parse_activity(&v, APP).expect("只有附件、沒有文字也要收");
        assert_eq!(m.text, "");
        assert_eq!(m.attachments.len(), 2, "text/html 與沒有網址的圖片不算：{:?}", m.attachments);
        assert_eq!((m.attachments[0].auth, m.attachments[0].is_image), (AttachAuth::BotToken, true));
        assert_eq!((m.attachments[1].auth, m.attachments[1].name.as_str(), m.attachments[1].is_image), (AttachAuth::PreAuthorized, "報表.xlsx", false));
    }

    #[test]
    fn a_message_with_no_text_and_no_usable_attachment_is_still_skipped() {
        let mut v = personal();
        v["text"] = json!("");
        v["attachments"] = json!([{ "contentType": "text/html", "content": "<p>x</p>" }]);
        assert_eq!(parse_activity(&v, APP), Err(Skip::EmptyText));
    }
}
