//! 共享連線的線上格式。
//!
//! 分工：**文字 frame 走這裡的 JSON 控制訊息，二進位 frame 就是原始位元組**
//! ——server→viewer 的二進位是 PTY 輸出，viewer→server 的二進位是按鍵。
//! PTY 位元組不套 JSON/base64，因為那會讓每個 chunk 膨脹並多一次配置。
//!
//! 計畫②的前端要照這份契約實作，改動要同步兩邊。

use serde::{Deserialize, Serialize};

use super::registry::AccessMode;
use super::tls::SAS_MATERIAL_LEN;

/// `AccessMode` 的線上表示。刻意與內部型別分開：內部列舉改名不該悄悄變成
/// 破壞相容性的線上格式變更。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireAccessMode {
    ReadOnly,
    Control,
}

impl From<AccessMode> for WireAccessMode {
    fn from(m: AccessMode) -> Self {
        match m {
            AccessMode::ReadOnly => WireAccessMode::ReadOnly,
            AccessMode::Control => WireAccessMode::Control,
        }
    }
}

/// 連線結束的原因。前端靠這個決定顯示哪一句話，所以是機器可讀的列舉而不是
/// 自由文字。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// 主控端按了拒絕。
    Denied,
    /// 主控端停止分享。
    HostStoppedSharing,
    /// 被分享的終端機自己結束了（shell 退出）。
    SessionClosed,
    /// 主控端單獨踢掉這位觀看者。
    KickedByHost,
    /// 短碼不存在或已作廢。
    InvalidCode,
    /// 兩端的協定版本不相容。
    ///
    /// 同區網分享的真實情境就是「同事的 AITerm 跟你的版本不同」——其中一台
    /// 還沒更新是常態，不是邊角案例。沒有這個變體的話，新版主控端送出舊版
    /// 認不得的訊息時，舊版只會在 `serde_json::from_str` 硬性失敗（實測確認
    /// serde 對未知 tag 回 `Err` 而非忽略），使用者看到的是無法解釋的斷線。
    VersionMismatch,
    /// 觀看端驗出主控端揭曉的 nonce 跟先前的承諾對不上——中間人的跡象。
    SasCommitMismatch,
    /// 觀看端在承諾流程中送了非預期的訊息或格式錯誤的 nonce。
    SasHandshakeFailed,
}

/// 這份線上格式的版本。**新增或修改任何訊息的形狀時都要往上加。**
///
/// 之所以現在就加而不是等需要時再說：事後補版本欄位本身就是一次破壞相容性
/// 的線上格式變更，而且補的時候舊版早就裝在別人機器上了。現在的成本是一個
/// 欄位，之後的成本是沒有乾淨的升級路徑。
///
/// Task 7b 加入 SAS 承諾流程（`SasCommit`/`SasNonce`，`AwaitingApproval` 改
/// 形狀）——線上格式變了，所以升到 2。
pub const PROTOCOL_VERSION: u32 = 2;

/// 一條 TLS 連線匯出的金鑰 material。**永遠不會出現在線上格式裡**，只透過
/// axum 的 request extension 交給 ws handler；ws handler 拿它跟 host/viewer
/// 的 nonce 一起算出這條連線的 SAS（見 `share::tls::sas_from_parts`）。
///
/// **為什麼不直接送 SAS 給觀看端**：觀看端必須用自己那條 TLS 連線導出的
/// material、加上雙方各自的 nonce，獨立算出自己那一份。如果它顯示的是主控端
/// 送來的值，中間人只要原封轉發就能讓兩邊看起來一致，整個防冒充保證歸零。
///
/// 欄位是 `pub` 是為了讓整合測試（住在獨立的 `tests/` crate，只碰得到 `pub`
/// API）能注入佔位值。正式路徑只由 Task 8 的 TLS accept 迴圈建構，不要在
/// 業務邏輯裡自己 `ConnectionExporter(...)` 生一個出來。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionExporter(pub [u8; SAS_MATERIAL_LEN]);

/// 同一條 TLS 連線、用 `tls::AUTH_EXPORTER_LABEL` 另外導出的一份 material，
/// 專供 CLI host 的金鑰互證使用。**刻意跟 `ConnectionExporter` 分開的型別**
/// （而不是重用它、多塞一個 label 參數）：兩者的用途暴露程度不同（見
/// `tls::AUTH_EXPORTER_LABEL` 的說明），型別分開能讓呼叫端不可能把 SAS 用的
/// material 誤傳進金鑰驗證，反之亦然——編譯期就擋掉。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthExporter(pub [u8; SAS_MATERIAL_LEN]);

/// 這條連線的來源位址，由 TLS accept 迴圈塞進 request extension——跟
/// `ConnectionExporter`／`AuthExporter` 同一招。用來對認證失敗做逐來源退避
/// （見 `share::backoff`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerAddr(pub std::net::SocketAddr);

/// 觀看端 → 主控端。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// 連上 ws 後的第一則訊息。在收到 `Granted` 之前，觀看端不會收到任何
    /// PTY 位元組。
    ///
    /// `protocol_version` 讓主控端能在握手第一步就發現版本落差，送出乾淨的
    /// `Ended { VersionMismatch }`，而不是讓後續訊息解析失敗變成無法解釋的
    /// 斷線。
    Join {
        protocol_version: u32,
        code: String,
        display_name: String,
        /// CLI host 的預共享金鑰證明（見 `share::auth`）。
        ///
        /// **可選的附加欄位，`PROTOCOL_VERSION` 刻意不動。** 升版本會讓
        /// `server.rs` 的嚴格相等檢查把所有跨版本的 GUI 分享一起擋掉，而
        /// 那在區網裡是常態情境。舊版主控端收到這個欄位會忽略它，照常走
        /// 短碼流程。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth: Option<String>,
    },
    /// 觀看端的 nonce，`hex`。收到 `SasCommit` 之後才送。
    SasNonce { nonce: String },
    /// 開始傳一個檔案。**只有在 `Granted.upload_max_bytes` 有值時才送。**
    UploadBegin { id: String, name: String, size: u64 },
    /// 一塊檔案內容，`data` 是 base64。
    ///
    /// 不走二進位 frame：viewer→server 的二進位一律是按鍵，舊版主控端會把
    /// 檔案內容直接打進 shell。
    UploadChunk { id: String, seq: u32, data: String },
    UploadEnd { id: String },
    UploadAbort { id: String },
    /// 目前這段 Claude Code 對話的問題清單。`known` 是手上那份的 revision。
    /// **這兩則只有在 `Granted.claude_history` 為真時才送。**
    HistoryList {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known: Option<String>,
    },
    /// 觀看端視窗容得下的尺寸，請主控端照這個排版。
    /// **只有在 `Granted.viewer_size` 為真、而且有控制權時才送。**
    Resize { cols: u16, rows: u16 },
    /// 某個問題那一輪的內容。
    HistoryTurn { id: String, log: String, question: String },
}

/// 主控端 → 觀看端。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// 主控端對自己 nonce 的承諾，`hex(SHA256(host_nonce))`。
    ///
    /// **必須在收到觀看端的 nonce 之前送出**——這正是消掉後手優勢的關鍵。
    SasCommit { commit: String },
    /// 請求已送達，正在等主控端裁決，同時揭曉主控端的 nonce。
    ///
    /// **這是 nonce（協定公開值），不是 SAS。** 觀看端要先驗
    /// `SHA256(host_nonce)` 等於先前收到的 `SasCommit`，再自己算 SAS。
    /// 直接傳 SAS 的話中間人原封轉發就能讓兩邊看起來一致。
    AwaitingApproval { host_nonce: String },
    /// 已獲准。`cols`/`rows` 是主控端的終端機尺寸——觀看端必須照這個建立
    /// xterm，不能用自己的視窗大小。緊接著會來一個二進位 frame 作為重播。
    ///
    /// `host_os` 是主控端的 `std::env::consts::OS`（`"windows"`/`"macos"`/
    /// `"linux"`）。觀看端拿它取代 `navigator.platform` 判斷——這個值只有
    /// 觀看端的平台，不是主控端的，跨平台分享時原本的判斷會誤判或失效
    /// （見計畫③A 設計文件）。不含使用者名稱、路徑等敏感資訊。
    Granted {
        mode: WireAccessMode,
        cols: u16,
        rows: u16,
        host_os: String,
        /// CLI host 對觀看端的證明（見 `share::auth`）。
        ///
        /// 觀看端在金鑰模式下**必須驗過這個才渲染畫面、才送出按鍵**。沒有它
        /// 的話中間人可以直接扮演主控端：它偽造不出觀看端的證明，但它不需要
        /// ——它可以自己回 `Granted`、餵假畫面、收走每一個按鍵。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_auth: Option<String>,
        /// 主控端接受的單檔上限；有值代表支援傳檔。舊版主控端不會送。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_max_bytes: Option<u64>,
        /// 主控端能提供 Claude Code 的提問紀錄。舊版主控端不會送。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        claude_history: bool,
        /// 終端機的大小由有控制權的觀看端決定。舊版主控端不會送。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        viewer_size: bool,
    },
    /// 主控端 resize 了，觀看端重新 fit。
    Resize { cols: u16, rows: u16 },
    /// 控制權變動（被授予或被收回）。
    ///
    /// 由 Task 6 的 ws 迴圈在 `share_watch` 輪詢時偵測 mode 變化後送出——跟
    /// `KickedByHost` 同一個機制。主控端呼叫 `ShareRegistry` 的
    /// `grant_control`/`revoke_control` 之後，觀看端靠這則訊息才知道自己現在
    /// 能不能打字。
    ControlChanged { mode: WireAccessMode },
    /// 觀看端落後太多，接下來的二進位 frame 是全量重播；收到這個要先清空
    /// 畫面再套用。漏掉的位元組可能截斷 ANSI 逃脫序列，帶著壞掉的畫面繼續
    /// 是不會自己好的。
    Resync,
    /// 以下三則**只能回給主動傳檔的觀看端**，不可主動送出：舊版觀看端收到
    /// 看不懂的訊息會結束連線。
    UploadAck { id: String, received: u64 },
    UploadDone { id: String, path: String },
    /// `reason` 是字串而不是列舉，日後新增原因才不會弄斷舊版觀看端。
    UploadFailed { id: String, reason: String },
    /// `HistoryList`／`HistoryTurn` 的回答，**只能回給發問的觀看端**，理由同上。
    /// 成功時有 `data`（`claude_log` 的 `QuestionList` 或 `Turn`），失敗時有 `error`。
    HistoryReply {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// 連線結束。送出後 server 立即關閉這條 ws。
    Ended { reason: EndReason },
}

/// 「有人要連進來」推播給前端的內容。
///
/// **刻意沒有 `sas` 欄位。** 主控端的 4 位驗證碼永遠不離開 Rust——同意視窗
/// 要使用者輸入對方唸的碼，比對在 `share_approve` 裡做。若這裡帶了 sas，
/// 前端就有機會顯示它，而使用者會照抄而不問對方，核對變成自欺。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRequestEvent {
    pub request_id: String,
    pub tab_id: String,
    /// 對方自報的名字，**未經驗證**。前端文案不能讓它看起來像身分保證。
    pub display_name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_round_trips_through_json() {
        let msg = ClientMessage::Join {
            protocol_version: PROTOCOL_VERSION,
            code: "384719".to_string(),
            display_name: "Alice".to_string(),
            auth: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"join\""), "got {json}");
        assert!(json.contains(&format!("\"protocol_version\":{PROTOCOL_VERSION}")), "got {json}");
        let back: ClientMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn an_unknown_server_message_fails_to_parse_rather_than_being_ignored() {
        // 這不是我們想要的行為，是我們必須知道的行為：serde 對未知 tag 回
        // `Err`，所以新版主控端送出舊版認不得的變體時，舊版觀看端會硬性解析
        // 失敗。這正是 `PROTOCOL_VERSION` 與 `EndReason::VersionMismatch`
        // 存在的理由——在握手第一步就擋掉，而不是讓它變成無法解釋的斷線。
        let unknown = r#"{"type":"some_future_variant","payload":1}"#;
        let parsed: Result<ServerMessage, _> = serde_json::from_str(unknown);
        assert!(
            parsed.is_err(),
            "serde silently accepted an unknown variant; the version-guard \
             reasoning in PROTOCOL_VERSION's doc comment is built on it erroring"
        );
    }

    #[test]
    fn wire_access_mode_does_not_invert_the_internal_one() {
        // 對調這兩個分支不會被任何序列化測試抓到，但會讓 `Granted.mode` 回報
        // 相反的存取層級：真正拿到控制權的人前端顯示唯讀而打不了字，唯讀的人
        // 以為自己能控制、白打一堆字進黑洞。
        assert_eq!(
            WireAccessMode::from(AccessMode::ReadOnly),
            WireAccessMode::ReadOnly
        );
        assert_eq!(
            WireAccessMode::from(AccessMode::Control),
            WireAccessMode::Control
        );
    }

    #[test]
    fn granted_carries_the_access_mode_and_the_host_screen_size() {
        let msg = ServerMessage::Granted {
            mode: WireAccessMode::ReadOnly,
            cols: 120,
            rows: 40,
            host_os: std::env::consts::OS.to_string(),
            host_auth: None,
            upload_max_bytes: None,
            claude_history: false,
            viewer_size: false,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"granted\""), "got {json}");
        assert!(json.contains("\"mode\":\"read_only\""), "got {json}");
        let back: ServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn ended_carries_a_machine_readable_reason() {
        let msg = ServerMessage::Ended { reason: EndReason::HostStoppedSharing };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"reason\":\"host_stopped_sharing\""), "got {json}");
        let back: ServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn awaiting_approval_carries_a_nonce_not_a_sas() {
        // 這則訊息是送給觀看端的，而觀看端絕不該從線上取得計算好的 SAS——它
        // 必須用這個 nonce（加上自己那條 TLS 連線的 exporter material 與自己
        // 的 nonce）自己算。若哪天有人「順手」把算好的 SAS 加回這則訊息，
        // 中間人原封轉發就能讓兩邊看起來一致，防冒充保證歸零。
        let msg = ServerMessage::AwaitingApproval { host_nonce: "ab".repeat(32) };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"awaiting_approval\""), "got {json}");
        assert!(
            !json.contains("\"sas\""),
            "AwaitingApproval must not carry a computed SAS onto the wire; got {json}"
        );
        let back: ServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn sas_commit_round_trips_through_json() {
        let msg = ServerMessage::SasCommit { commit: "ff".repeat(32) };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"sas_commit\""), "got {json}");
        let back: ServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn sas_nonce_round_trips_through_json() {
        let msg = ClientMessage::SasNonce { nonce: "12".repeat(32) };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"sas_nonce\""), "got {json}");
        let back: ClientMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn the_pending_request_event_never_carries_a_sas() {
        // 這是結構性的保證，不是 UI 慣例：前端拿不到主控端的驗證碼，所以
        // 不可能顯示它。若哪天有人「順手」把 sas 加進這個結構，同意視窗就
        // 能照抄而不問對方，整個人工核對變成自欺。
        let ev = PendingRequestEvent {
            request_id: "r1".to_string(),
            tab_id: "t1".to_string(),
            display_name: "Alice".to_string(),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"requestId\":\"r1\""), "got {json}");
        assert!(json.contains("\"displayName\":\"Alice\""), "got {json}");
        assert!(
            !json.contains("sas"),
            "the pending-request event must never carry a SAS; got {json}"
        );
    }

    #[test]
    fn every_end_reason_survives_a_round_trip() {
        // 前端要靠 reason 決定顯示哪一句話，漏掉任何一個都會變成「未知錯誤」。
        //
        // 用沒有 `_` 萬用分支的 match 而不是手寫陣列：陣列漏掉新變體時測試
        // 照樣綠燈（實測確認過），而這個 match 會讓**編譯失敗**，強迫新增
        // 變體的人回來這裡加一行。名字承諾了「every」，就要有東西撐住它。
        fn round_trip(reason: EndReason) {
            let msg = ServerMessage::Ended { reason };
            let json = serde_json::to_string(&msg).unwrap();
            let back: ServerMessage = serde_json::from_str(&json).unwrap();
            assert_eq!(back, msg, "round trip failed for {reason:?}");
        }

        let all = [
            EndReason::Denied,
            EndReason::HostStoppedSharing,
            EndReason::SessionClosed,
            EndReason::KickedByHost,
            EndReason::InvalidCode,
            EndReason::VersionMismatch,
            EndReason::SasCommitMismatch,
            EndReason::SasHandshakeFailed,
        ];
        for reason in all {
            round_trip(reason);
            // 這個 match 沒有 `_` 分支，所以新增 EndReason 變體時這裡會編譯
            // 失敗——那是提醒你把它加進上面的 `all` 陣列。
            match reason {
                EndReason::Denied
                | EndReason::HostStoppedSharing
                | EndReason::SessionClosed
                | EndReason::KickedByHost
                | EndReason::InvalidCode
                | EndReason::VersionMismatch
                | EndReason::SasCommitMismatch
                | EndReason::SasHandshakeFailed => {}
            }
        }
    }

    #[test]
    fn a_join_without_auth_serializes_exactly_as_before() {
        // 短碼模式送出的 JSON 必須跟加這個欄位之前逐位元組相同，否則舊版
        // 主控端收到的東西就變了——而它們早就裝在別人機器上。
        let msg = ClientMessage::Join {
            protocol_version: PROTOCOL_VERSION,
            code: "384719".to_string(),
            display_name: "Alice".to_string(),
            auth: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(!json.contains("auth"), "auth must be omitted when None; got {json}");
    }

    #[test]
    fn a_join_with_auth_round_trips() {
        let msg = ClientMessage::Join {
            protocol_version: PROTOCOL_VERSION,
            code: String::new(),
            display_name: "Alice".to_string(),
            auth: Some("ab".repeat(32)),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"auth\":"), "got {json}");
        let back: ClientMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn a_v2_join_without_the_auth_field_still_parses() {
        // 舊版觀看端送來的東西。`#[serde(default)]` 讓它落在 None。
        let old = r#"{"type":"join","protocol_version":2,"code":"384719","display_name":"Alice"}"#;
        let back: ClientMessage = serde_json::from_str(old).unwrap();
        assert_eq!(
            back,
            ClientMessage::Join {
                protocol_version: 2,
                code: "384719".to_string(),
                display_name: "Alice".to_string(),
                auth: None,
            }
        );
    }

    #[test]
    fn granted_omits_host_auth_when_absent() {
        let msg = ServerMessage::Granted {
            mode: WireAccessMode::Control,
            cols: 120,
            rows: 40,
            host_os: "linux".to_string(),
            host_auth: None,
            upload_max_bytes: None,
            claude_history: false,
            viewer_size: false,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(!json.contains("host_auth"), "got {json}");
    }

    #[test]
    fn granted_round_trips_with_host_auth() {
        let msg = ServerMessage::Granted {
            mode: WireAccessMode::Control,
            cols: 120,
            rows: 40,
            host_os: "linux".to_string(),
            host_auth: Some("cd".repeat(32)),
            upload_max_bytes: None,
            claude_history: false,
            viewer_size: false,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let back: ServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn the_protocol_version_stays_at_two() {
        // 升版本會讓 v1.24 的使用者連不上 v1.25 的同事——`server.rs` 的檢查
        // 是嚴格相等，而原始碼註解明講版本落差在區網分享裡是常態。CLI host
        // 的認證刻意設計成可選的附加欄位就是為了不動這個數字。
        assert_eq!(PROTOCOL_VERSION, 2);
    }

    #[test]
    fn an_unknown_field_on_join_is_ignored_rather_than_rejected() {
        // 整個「不升 PROTOCOL_VERSION、改用可選附加欄位」的相容性策略建立在
        // 這個行為上：舊版主控端收到新版觀看端多帶的欄位時，必須忽略它並照常
        // 走短碼流程，而不是硬性解析失敗變成無法解釋的斷線。
        //
        // 這跟 `an_unknown_server_message_fails_to_parse_rather_than_being_ignored`
        // 證明的是不同機制：那個講的是未知的 enum **tag**，這個講的是已知
        // variant 裡的未知**欄位**。兩者的 serde 預設行為不同，不能互相推論。
        //
        // **欄位名刻意選一個永遠不會被實作的。** 這條測試原本用 `auth`，而
        // `auth` 在加進 `Join` 之後就變成已知欄位——測試照樣綠，但它從那一刻
        // 起測的是「已知的可選欄位會 round-trip」，跟名字承諾的完全是兩回事，
        // 而真正的保證變成沒有任何東西在守。下次要加新欄位時，不要拿這裡的
        // 欄位名去用。
        let with_extra = r#"{"type":"join","protocol_version":2,"code":"384719","display_name":"Alice","field_from_a_future_version":"whatever"}"#;
        let parsed: Result<ClientMessage, _> = serde_json::from_str(with_extra);
        let msg = parsed.expect(
            "serde rejected an unknown field on Join; the whole \
             additive-optional-field compatibility strategy in the CLI host \
             spec depends on it being ignored — STOP and report this",
        );
        assert_eq!(
            msg,
            ClientMessage::Join {
                protocol_version: 2,
                code: "384719".to_string(),
                display_name: "Alice".to_string(),
                // 未知欄位被丟掉，不是被塞進某個地方。
                auth: None,
            }
        );
    }

    #[test]
    fn upload_messages_have_a_stable_wire_shape() {
        let begin = ClientMessage::UploadBegin { id: "u1".into(), name: "a.png".into(), size: 3 };
        assert_eq!(
            serde_json::to_value(&begin).unwrap(),
            serde_json::json!({"type": "upload_begin", "id": "u1", "name": "a.png", "size": 3})
        );
        let done = ServerMessage::UploadDone { id: "u1".into(), path: "/tmp/a.png".into() };
        assert_eq!(
            serde_json::to_value(&done).unwrap(),
            serde_json::json!({"type": "upload_done", "id": "u1", "path": "/tmp/a.png"})
        );
    }

    #[test]
    fn granted_from_an_old_host_means_upload_is_unsupported() {
        let json = r#"{"type":"granted","mode":"control","cols":80,"rows":24,"host_os":"linux"}"#;
        match serde_json::from_str::<ServerMessage>(json).unwrap() {
            ServerMessage::Granted { upload_max_bytes, .. } => assert_eq!(upload_max_bytes, None),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn granted_omits_upload_max_bytes_when_absent() {
        let msg = ServerMessage::Granted {
            mode: WireAccessMode::Control,
            cols: 80,
            rows: 24,
            host_os: "linux".to_string(),
            host_auth: None,
            upload_max_bytes: None,
            claude_history: false,
            viewer_size: false,
        };
        assert!(!serde_json::to_string(&msg).unwrap().contains("upload_max_bytes"));
    }

    #[test]
    fn an_old_hosts_granted_means_no_prompt_history() {
        let old = r#"{"type":"granted","mode":"control","cols":80,"rows":24,"host_os":"linux"}"#;
        let ServerMessage::Granted { claude_history, .. } = serde_json::from_str(old).unwrap() else { panic!() };
        assert!(!claude_history);
    }

    #[test]
    fn an_old_viewer_can_still_parse_the_new_granted() {
        // 舊版觀看端的 Granted 形狀，原樣複製。它不認得新欄位，必須忽略而
        // 不是解析失敗——解析失敗在舊版會直接斷線。
        #[derive(serde::Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum OldServerMessage {
            Granted {
                mode: WireAccessMode,
                cols: u16,
                rows: u16,
                host_os: String,
                #[serde(default)]
                host_auth: Option<String>,
            },
        }
        let json = serde_json::to_string(&ServerMessage::Granted {
            mode: WireAccessMode::Control,
            cols: 80,
            rows: 24,
            host_os: "linux".to_string(),
            host_auth: None,
            upload_max_bytes: Some(1),
            claude_history: true,
            viewer_size: true,
        })
        .unwrap();
        assert!(json.contains("upload_max_bytes") && json.contains("claude_history"));
        serde_json::from_str::<OldServerMessage>(&json).expect("old viewers must accept this");
    }
}
