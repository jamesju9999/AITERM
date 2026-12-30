//! 共享連線的 axum router 與 ws handler。
//!
//! 每條 ws 連線對應一位觀看者。連線後的握手順序是固定的：
//! `Join` → `SasCommit`（主控端先承諾自己的 nonce）→ `SasNonce`（觀看端送出
//! 自己的 nonce）→ `AwaitingApproval`（主控端揭曉 nonce）→ （主控端裁決）→
//! `Granted` ＋ 重播 ＋ 串流，或 `Ended`。承諾必須先於揭曉——這是防中間人
//! 保證的關鍵（見 `share::tls` 的說明）。在 `Granted` 之前，觀看端拿不到任何
//! 一個 PTY 位元組。

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::routing::{any, get};
use axum::Router;
use tokio::sync::broadcast::error::RecvError;

use crate::claude_log::ClaudeLogs;
use crate::pty::PtyManager;

use super::backoff::AuthBackoff;
use super::events::ShareEvents;
use super::history::HistoryAnswerer;
use super::protocol::{
    AuthExporter, ClientMessage, ConnectionExporter, EndReason, PeerAddr, PendingRequestEvent,
    ServerMessage, WireAccessMode, PROTOCOL_VERSION,
};
use super::registry::{AccessMode, ShareRegistry};
use super::terminal_reply::is_terminal_reply;
use super::tls;
use super::upload::{UploadReceiver, MAX_UPLOAD_BYTES};

/// 重播給新連線觀看者的位元組上限。
///
/// 直接取 PTY ring buffer 的容量，不另外寫一個數字：重播的意義就是「把 ring
/// 裡有的全部給他」，兩邊各寫一份 `256 * 1024` 遲早會漂掉——改了 ring 卻忘了
/// 改這裡，症狀會是觀看端悄悄少拿到一段歷史，而且沒有任何東西會報錯。
const REPLAY_MAX_BYTES: usize = crate::pty::session::OUTPUT_RING_CAP;

/// 輪詢主控端裁決與分享是否被停掉的間隔。裁決由人操作，秒級足夠；用輪詢而
/// 不是再開一條通知管道，是因為狀態機刻意不依賴任何非同步執行期。
const DECISION_POLL: Duration = Duration::from_millis(200);

/// 連線多久沒反應就放棄。
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// 還沒通過驗證的每一步最多等多久。
    pub handshake: Duration,
    /// 多久問一次對方還在不在。舊版的觀看端也會自動回應。
    pub ping: Duration,
    /// 這麼久沒有收到任何東西就當成斷線——電腦睡著、換網路時不會有斷線通知。
    pub silence: Duration,
    /// 一次傳送最多等多久。對方不收資料時會卡在這裡。
    pub send: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(10),
            ping: Duration::from_secs(10),
            silence: Duration::from_secs(30),
            send: Duration::from_secs(20),
        }
    }
}

/// 還沒通過驗證的連線占的名額，見 `serve_tls`。驗證通過就放掉。
#[derive(Clone)]
pub struct HandshakePermit(pub Arc<tokio::sync::OwnedSemaphorePermit>);

/// 觀看端送來的單則訊息上限。最大的是傳檔的一塊（48 KB，base64 後 64 KB）。
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// 對方自報的名字最多留幾個字——會顯示在畫面、通知與記錄檔。
const MAX_NAME_CHARS: usize = 100;

/// CLI host 模式的認證設定。`ShareAppState::auth` 是 `None` 時走既有的短碼 +
/// 人工 SAS 核對，一行行為都不變。
pub struct HostAuth {
    /// 預共享金鑰。
    pub key: Vec<u8>,
    /// 這台 CLI host 的合成短碼——由 `ShareRegistry::start_share` 產生，
    /// **不印給使用者、不由觀看端提供**。存在的理由純粹是 registry 以短碼
    /// 為索引；認證通過後拿它去 `request_join`，registry 的觀看者與控制權
    /// 邏輯就完全不用改。
    pub code: String,
    /// 認證通過後自動核准的存取層級（`--read-only` 決定）。
    pub mode: AccessMode,
}

/// 一把金鑰開得了什麼。
#[derive(Clone, PartialEq, Eq)]
pub struct KeyGrant {
    pub id: String,
    pub key: Vec<u8>,
    pub mode: AccessMode,
    /// 終端機大小由對方決定（有控制權時）。
    pub viewer_size: bool,
    /// AITerm 自己的永久分享：別人正在操作時排隊接手，shell 結束就中斷。
    /// CLI host 不用這些，維持原本的行為。
    pub in_app: bool,
}

/// 刻意不印金鑰：這個型別會出現在測試失敗訊息與記錄檔裡。
impl std::fmt::Debug for KeyGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyGrant").field("id", &self.id).field("mode", &self.mode).finish_non_exhaustive()
    }
}

/// 金鑰認證：有哪些金鑰，以及某一把對應到 registry 的哪個入口。
pub trait KeyAuth: Send + Sync + 'static {
    fn grants(&self) -> Vec<KeyGrant>;
    /// 可能要等（例如先開一個新的終端機）。`None`＝現在沒有東西可以連。
    fn code_for<'a>(&'a self, grant: &'a KeyGrant) -> futures_util::future::BoxFuture<'a, Option<String>>;
}

impl KeyAuth for HostAuth {
    fn grants(&self) -> Vec<KeyGrant> {
        vec![KeyGrant { id: String::new(), key: self.key.clone(), mode: self.mode, viewer_size: false, in_app: false }]
    }
    fn code_for<'a>(&'a self, _grant: &'a KeyGrant) -> futures_util::future::BoxFuture<'a, Option<String>> {
        Box::pin(std::future::ready(Some(self.code.clone())))
    }
}

/// 觀看端可以要求的尺寸範圍。超出的不理：太小會讓程式排版壞掉，太大會吃記憶體。
const VIEWER_COLS: std::ops::RangeInclusive<u16> = 20..=500;
const VIEWER_ROWS: std::ops::RangeInclusive<u16> = 5..=300;

#[derive(Clone)]
pub struct ShareAppState {
    pub pty: Arc<PtyManager>,
    pub registry: Arc<ShareRegistry>,
    /// 用來把「有人要連進來」推播給上層。整合測試與 headless 的 CLI host
    /// 傳 `SilentEvents`——所有事件發送都是 no-op，其餘行為完全一樣。
    pub events: Arc<dyn ShareEvents>,
    /// `Some` 時走 CLI host 的金鑰認證路徑；`None`（GUI 主控端）時行為跟
    /// 這個欄位存在之前完全一樣。
    pub auth: Option<Arc<dyn KeyAuth>>,
    /// 認證失敗的逐來源退避。GUI 路徑（`auth` 為 `None`）永遠不會走到
    /// `JoinDecision::Reject`（`decide_join` 在那條路上一律回
    /// `UseCode`），所以這個欄位對 GUI 主控端完全是死代碼。
    pub backoff: Arc<AuthBackoff>,
    /// `None` 代表不提供 Claude Code 提問紀錄。
    pub claude_logs: Option<Arc<ClaudeLogs>>,
    pub timing: Timing,
}

pub fn router(
    pty: Arc<PtyManager>,
    registry: Arc<ShareRegistry>,
    events: Arc<dyn ShareEvents>,
    auth: Option<Arc<dyn KeyAuth>>,
    claude_logs: Option<Arc<ClaudeLogs>>,
) -> Router {
    router_with_timing(pty, registry, events, auth, claude_logs, Timing::default())
}

pub fn router_with_timing(
    pty: Arc<PtyManager>,
    registry: Arc<ShareRegistry>,
    events: Arc<dyn ShareEvents>,
    auth: Option<Arc<dyn KeyAuth>>,
    claude_logs: Option<Arc<ClaudeLogs>>,
    timing: Timing,
) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/share", any(share_upgrade))
        .with_state(ShareAppState {
            pty,
            registry,
            events,
            auth,
            backoff: Arc::new(AuthBackoff::new()),
            claude_logs,
            timing,
        })
}

/// 一則 `Join` 該怎麼處理。
///
/// 抽成自由函式（而不是寫在 `handle_share` 裡）是為了能在不起 TLS、不起
/// server 的情況下測試每一條分支——這裡是整個 CLI host 唯一改變核准語意的
/// 地方，值得被單獨釘住。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinDecision {
    /// 走既有的短碼 + 人工核准流程。
    UseCode { code: String },
    /// 金鑰驗過了：不需要人工核准。
    AutoApprove(KeyGrant),
    /// 拒絕。
    Reject,
}

pub fn decide_join(
    key_auth: Option<&dyn KeyAuth>,
    proof: Option<&str>,
    client_code: &str,
    exporter: &[u8],
) -> JoinDecision {
    let Some(auth) = key_auth else {
        // GUI 主控端：一律走短碼。觀看端多送的 auth 欄位直接忽略。
        return JoinDecision::UseCode { code: client_code.to_string() };
    };
    let Some(proof) = proof else { return JoinDecision::Reject };
    auth.grants()
        .into_iter()
        .find(|g| crate::share::auth::verify_viewer_proof(&g.key, exporter, proof))
        .map_or(JoinDecision::Reject, JoinDecision::AutoApprove)
}

/// TLS exporter material 由 request extension 帶進來——Task 8 的 TLS accept
/// 迴圈填真值，測試裡注入佔位值。**刻意用 `Extension<ConnectionExporter>`
/// 而不是 `Option<...>`**：沒有它時應該直接 500 而不是無聲降級成「沒有身分
/// 保證的連線」。
async fn share_upgrade(
    ws: WebSocketUpgrade,
    axum::Extension(exporter): axum::Extension<ConnectionExporter>,
    axum::Extension(auth_exporter): axum::Extension<AuthExporter>,
    axum::Extension(peer): axum::Extension<PeerAddr>,
    permit: Option<axum::Extension<HandshakePermit>>,
    State(state): State<ShareAppState>,
) -> Response {
    ws.max_message_size(MAX_MESSAGE_BYTES).on_upgrade(move |socket| {
        let ws = TimedSocket { ws: socket, send_limit: state.timing.send };
        handle_share(ws, state, exporter.0, auth_exporter.0, peer.0, permit.map(|p| p.0))
    })
}

/// 每次傳送都有時限的 WebSocket。
struct TimedSocket {
    ws: WebSocket,
    send_limit: Duration,
}

impl TimedSocket {
    /// `false`＝送不出去（斷線或對方太久不收），這條連線沒救了。
    async fn send(&mut self, msg: Message) -> bool {
        matches!(tokio::time::timeout(self.send_limit, self.ws.send(msg)).await, Ok(Ok(())))
    }
    async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
        self.ws.recv().await
    }
    /// 交握用：太久沒送來就當成斷線。
    async fn recv_within(&mut self, limit: Duration) -> Option<Result<Message, axum::Error>> {
        tokio::time::timeout(limit, self.ws.recv()).await.unwrap_or(None)
    }
}

async fn send_control(ws: &mut TimedSocket, msg: &ServerMessage) -> bool {
    let Ok(json) = serde_json::to_string(msg) else { return false };
    ws.send(Message::Text(json.into())).await
}

/// 尺寸若跟 `announced_size` 不同就更新它、送出 `Resize`，回傳是否成功
/// 送出（`ws` 斷了就回傳 `false`，呼叫端應該 `break` 迴圈）；沒有變化時
/// 什麼都不做，回傳 `true`。
///
/// **呼叫時機比「多久檢查一次」更重要**：這裡刻意讓兩個呼叫端都能用同一份
/// 邏輯——一個掛在 `share_watch` 的定期輪詢上（涵蓋「resize 當下畫面沒有
/// 任何輸出」這種輪詢才抓得到的情況，例如使用者在閒置的提示字元上調整
/// 視窗大小），另一個掛在**每一批 PTY 輸出送給觀看端之前**（見主迴圈裡
/// `rx.recv()` 那個分支）。後者才是修掉實機回報的文字重疊/錯位 bug 的
/// 關鍵：全螢幕、用絕對游標定位重繪畫面的程式（例如 Claude Code CLI）
/// 收到 SIGWINCH 後幾乎立刻就會用新尺寸重繪，那批輸出透過**即時、連續**
/// 在跑的 PTY 廣播幾乎必然搶在只有 200ms 一次的輪詢之前送到觀看端——如果
/// `Resize` 訊息只靠輪詢送，觀看端的 xterm 會用「舊」尺寸解讀一批「新」
/// 尺寸畫出來的內容，絕對座標對不上，疊到既有內容上就是實機看到的重疊。
/// 在轉發每一批輸出「之前」都重新檢查一次尺寸，才能保證 `Resize` 一定先
/// 於任何反映新尺寸的內容送達。
async fn send_resize_if_changed(
    ws: &mut TimedSocket,
    pty: &PtyManager,
    tab_id: &str,
    announced_size: &mut (u16, u16),
) -> bool {
    // `unwrap_or(*announced_size)`，不是 `unwrap_or((80, 24))`：session 若
    // 剛好在這個瞬間消失，維持原值不觸發誤報的 Resize，讓主迴圈其他分支
    // （`tab_for_code`／`rx` 關閉等）接手判斷連線是否該結束，這裡不重複
    // 處理。
    let current = pty.size(tab_id).unwrap_or(*announced_size);
    if current == *announced_size {
        return true;
    }
    *announced_size = current;
    send_control(ws, &ServerMessage::Resize { cols: current.0, rows: current.1 }).await
}

async fn end_with(ws: &mut TimedSocket, reason: EndReason) {
    send_control(ws, &ServerMessage::Ended { reason }).await;
    // axum 的 `WebSocket` 只有 `recv`/`send`——沒有 `close()`。要關閉就送一個
    // Close frame（`Sink::close` 也在 trait 上，但那需要額外 import
    // `futures_util::SinkExt`，送 frame 更直接）。
    let _ = ws.send(Message::Close(None)).await;
}

async fn handle_share(
    mut ws: TimedSocket,
    state: ShareAppState,
    exporter: [u8; tls::SAS_MATERIAL_LEN],
    auth_exporter: [u8; tls::SAS_MATERIAL_LEN],
    peer: std::net::SocketAddr,
    mut permit: Option<HandshakePermit>,
) {
    // 1. 第一則訊息必須是 Join。
    let join = match ws.recv_within(state.timing.handshake).await {
        Some(Ok(Message::Text(t))) => match serde_json::from_str::<ClientMessage>(&t) {
            Ok(ClientMessage::Join { protocol_version, code, display_name, auth }) => {
                (protocol_version, code, display_name, auth)
            }
            Ok(_) | Err(_) => return end_with(&mut ws, EndReason::InvalidCode).await,
        },
        _ => return end_with(&mut ws, EndReason::InvalidCode).await,
    };
    let (protocol_version, code, display_name, auth) = join;
    let display_name: String = display_name.chars().take(MAX_NAME_CHARS).collect();

    // 版本落差在握手第一步就擋掉。不這樣做的話，兩端版本不同時的症狀會是
    // 後續某則訊息解析失敗、連線莫名其妙斷掉——而「同事的 AITerm 沒更新」
    // 在區網分享裡是常態，不是邊角案例。
    if protocol_version != PROTOCOL_VERSION {
        return end_with(&mut ws, EndReason::VersionMismatch).await;
    }

    // CLI host 模式：金鑰驗過就自動核准，不需要人在旁邊唸碼。SAS 承諾流程
    // 照樣走完（訊息序列刻意一個字都不變），只是觀看端不會顯示那 4 位數。
    //
    // 用 `AUTH_EXPORTER_LABEL` 導出的 material，不是給 SAS 用的那份——兩者
    // 刻意分開導出（見 `tls::AUTH_EXPORTER_LABEL`）。
    let decision = decide_join(state.auth.as_deref(), auth.as_deref(), &code, &auth_exporter);
    let peer_ip = peer.ip();
    let (effective_code, grant) = match decision {
        JoinDecision::UseCode { code } => (code, None),
        JoinDecision::AutoApprove(grant) => {
            state.backoff.record_success(peer_ip);
            // 開新終端機可能要等一陣子，這時已經知道是自己人了。
            permit = None;
            let code = match &state.auth {
                Some(a) => a.code_for(&grant).await,
                None => None,
            };
            // 金鑰是對的，只是那個分頁現在沒有開。
            let Some(code) = code else {
                return end_with(&mut ws, EndReason::HostStoppedSharing).await;
            };
            (code, Some(grant))
        }
        // 刻意用既有的 `Denied` 而不是新增 EndReason 變體：新變體會讓舊版
        // 觀看端在 `serde_json::from_str` 硬性失敗，變成無法解釋的斷線。
        JoinDecision::Reject => {
            let now = std::time::Instant::now();
            let delay = state.backoff.delay_for(peer_ip, now);
            state.backoff.record_failure(peer_ip, now);
            log::warn!("認證失敗：來源 {peer_ip}，自報名稱 {display_name:?}");
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            return end_with(&mut ws, EndReason::Denied).await;
        }
    };

    // SAS 承諾流程。**這兩步的順序就是整個防中間人保證的全部價值，不可調換。**
    //
    // 主控端必須在知道觀看端的 nonce 之前就把自己的承諾送出去。否則中間人
    // （對觀看端扮演 TLS server，而 TLS 1.3 的 server 是後手）可以在看到觀看端
    // 的貢獻之後，才在本機反覆試算自己的 nonce，湊出跟另一條連線相同的 4 位數
    // ——搜尋空間只有 10⁴，約一秒就完成。承諾把它的 nonce 提前鎖死，這條路就
    // 斷了。結構取自 ZRTP／RFC 6189。
    //
    // 換更強的雜湊救不了這件事（輸出空間不變）；順序才是關鍵。
    let host_nonce = tls::fresh_nonce();
    if !send_control(
        &mut ws,
        &ServerMessage::SasCommit { commit: tls::commit_for(&host_nonce) },
    )
    .await
    {
        return;
    }

    let viewer_nonce = match ws.recv_within(state.timing.handshake).await {
        Some(Ok(Message::Text(t))) => match serde_json::from_str::<ClientMessage>(&t) {
            Ok(ClientMessage::SasNonce { nonce }) => match tls::decode_hex(&nonce) {
                Some(n) => n,
                None => return end_with(&mut ws, EndReason::SasHandshakeFailed).await,
            },
            _ => return end_with(&mut ws, EndReason::SasHandshakeFailed).await,
        },
        _ => return end_with(&mut ws, EndReason::SasHandshakeFailed).await,
    };

    // 這條連線的 SAS。主控端把它存進 PendingRequest 給同意視窗顯示；
    // 觀看端會用同樣三份材料自己算一份。
    let sas = tls::sas_from_parts(&host_nonce, &viewer_nonce, exporter.as_slice());

    // 2. 短碼換待審請求。短碼無效就到此為止——主控端不會看到任何東西，所以
    //    亂猜短碼連「打擾對方」都做不到。
    let display_name_for_event = display_name.clone();
    let Some(request_id) =
        state.registry.request_join(&effective_code, display_name, sas.clone())
    else {
        return end_with(&mut ws, EndReason::InvalidCode).await;
    };
    // 短碼有效，接下來要等人核准，不占名額。
    drop(permit);
    let Some(tab_id) = state.registry.tab_for_code(&effective_code) else {
        // `request_join` 成功了，但短碼在這兩行之間失效（主控端剛好停止分享）。
        // 必須把剛建立的待審請求收掉——`stop_share` 的清理早就跑過了，沒有人
        // 會再來清它，留著就是一筆永遠掛在 registry 裡的孤兒。
        state.registry.deny(&request_id);
        return end_with(&mut ws, EndReason::InvalidCode).await;
    };

    // 推播給上層，讓同意視窗跳出來。`SilentEvents` 時是 no-op。金鑰模式不需要
    // 人核准，跳出來只會一閃而過。
    if grant.is_none() {
        state.events.pending_request(&PendingRequestEvent {
            request_id: request_id.clone(),
            tab_id: tab_id.clone(),
            display_name: display_name_for_event.clone(),
        });
    }

    // 金鑰模式：立刻核准，等待迴圈下一輪就會看到 viewer 已建立。
    //
    // **一定要看 `approve` 的回傳值。** 以控制權核准而控制權已被別人持有時，
    // `approve` 會把請求放回待審，讓主控端「改用唯讀重新裁決」——那是給 GUI
    // 主控端的人按的。金鑰模式的主控端（aiterm-host）旁邊沒有人，不接住的話
    // 那筆請求就永遠掛著，觀看端永遠停在「等待對方同意」加 4 位數。
    // 自動做那個人本來會做的事：退一步以唯讀核准。
    if let Some(g) = &grant {
        if g.in_app && g.mode == AccessMode::Control {
            state.registry.approve_or_queue(&request_id);
        } else if state.registry.approve(&request_id, g.mode).is_none() && g.mode == AccessMode::Control {
            state.registry.approve(&request_id, AccessMode::ReadOnly);
        }
        state.events.viewers_changed();
        state.events.key_viewer_joined(&g.id, &tab_id, &display_name_for_event);
    }

    if !send_control(
        &mut ws,
        &ServerMessage::AwaitingApproval { host_nonce: tls::hex_of(&host_nonce) },
    )
    .await
    {
        state.registry.deny(&request_id);
        // 金鑰模式這時已經核准了，不收掉的話會留下一個占著控制權的幽靈。
        if let Some(v) = state.registry.viewer_for_request(&tab_id, &request_id) {
            state.registry.remove_viewer(&tab_id, &v);
            state.events.viewers_changed();
        }
        return;
    }

    // 3. 等主控端裁決。刻意不設自動拒絕的逾時——使用者可能只是走開了，自動
    //    拒絕會讓他回來時毫無線索（見 spec 的錯誤處理）。觀看端要放棄的話
    //    自己關掉連線，下面的 select 會偵測到並收掉那筆待審請求。
    let viewer_id = loop {
        // 分享在裁決前被停掉。
        if state.registry.tab_for_code(&effective_code).is_none() {
            state.registry.deny(&request_id);
            return end_with(&mut ws, EndReason::HostStoppedSharing).await;
        }
        // 已經不在待審名單裡：不是被核准（下面查得到 viewer）就是被拒絕。
        let still_pending = state
            .registry
            .pending(&tab_id)
            .iter()
            .any(|p| p.request_id == request_id);
        if !still_pending {
            break match state.registry.viewer_for_request(&tab_id, &request_id) {
                Some(id) => id,
                None => return end_with(&mut ws, EndReason::Denied).await,
            };
        }
        // 等一個輪詢間隔，但同時盯著 ws——觀看端可能等不下去自己關掉了。
        //
        // 沒有這個 select 的話（原本就沒有），放棄的連線會讓這個迴圈**永遠
        // 空轉**，而那筆待審請求會一直掛在主控端的同意視窗上，因為沒有任何
        // 人會來清掉它。刻意不設逾時是為了不讓「使用者走開」變成自動拒絕，
        // 不是為了對觀看端已經離線這件事視而不見。
        //
        // `ws.recv()` 是 cancel-safe 的（底層 tokio-tungstenite 把未完成的
        // frame 狀態存在 stream 裡而不是 future 裡），所以放進 select 不會
        // 因為被取消而漏掉半個訊息。
        tokio::select! {
            _ = tokio::time::sleep(DECISION_POLL) => {}
            incoming = ws.recv() => {
                match incoming {
                    // 串流結束、連線壞掉、或收到 Close frame——對方走了。
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => {
                        state.registry.deny(&request_id);
                        return;
                    }
                    // 協定規定觀看端在 `Granted` 之前不送任何東西。收到別的
                    // 訊息就忽略，繼續等裁決。
                    Some(Ok(_)) => {}
                }
            }
        }
    };

    // 4. 已獲准：先送尺寸與模式，再送重播，最後接即時串流。
    let mode: WireAccessMode = state
        .registry
        .viewers(&tab_id)
        .into_iter()
        .find(|v| v.viewer_id == viewer_id)
        .map(|v| v.mode.into())
        .unwrap_or(WireAccessMode::ReadOnly);
    let (cols, rows) = state.pty.size(&tab_id).unwrap_or((80, 24));

    // 記住最後一次告訴觀看端的存取層級，之後靠它偵測變化（見下方 watch tick）。
    let mut announced_mode = mode;
    // 同一招用在尺寸上：`Granted` 只在剛核准的當下送一次 cols/rows，之後
    // 主控端不管怎麼調整終端機視窗，觀看端原本完全不會被告知——
    // `ServerMessage::Resize` 這個訊息型別本身早就宣告好了（甚至連前端
    // 接收端 viewer.rs 都寫好了），但沒有任何地方真的建構並送出過它，是
    // 個死路徑。全螢幕、用絕對游標定位重繪畫面的程式（例如 Claude Code
    // CLI）一旦在觀看端連線之後遇到主控端 resize，接下來的重繪會依照
    // 主控端「當下」的實際尺寸算絕對座標，但觀看端的 xterm 緩衝區尺寸還
    // 停在連線當下的舊值——畫面卡在舊高度，且新內容的絕對座標對到觀看端
    // 緩衝區裡不存在或錯位的列，疊到既有內容上變成文字重疊。
    let mut announced_size = (cols, rows);
    let viewer_size = grant.as_ref().is_some_and(|g| g.viewer_size);

    if !send_control(
        &mut ws,
        &ServerMessage::Granted {
            mode,
            cols,
            rows,
            host_os: std::env::consts::OS.to_string(),
            host_auth: grant.as_ref().map(|g| crate::share::auth::host_proof(&g.key, &auth_exporter)),
            upload_max_bytes: Some(MAX_UPLOAD_BYTES),
            claude_history: state.claude_logs.is_some(),
            viewer_size,
        },
    )
    .await
    {
        state.registry.remove_viewer(&tab_id, &viewer_id);
        state.events.viewers_changed();
        return;
    }

    // **一定要用 `subscribe_with_history`，不要分開呼叫 `subscribe` 與
    // `get_recent_raw`。** 那兩支用的是不同的鎖，不論哪個順序都會留下窗口：
    // 先訂閱會讓中間的 chunk 重複，先取快照會讓它整段消失——而消失可能截斷
    // 一段 ANSI 逃脫序列，畫面從此錯亂且不會自己好。見 Task 3b。
    let Some((history, mut rx)) =
        state.pty.subscribe_with_history(&tab_id, REPLAY_MAX_BYTES)
    else {
        state.registry.remove_viewer(&tab_id, &viewer_id);
        state.events.viewers_changed();
        return end_with(&mut ws, EndReason::SessionClosed).await;
    };

    if let Some(history) = history {
        if !ws.send(Message::Binary(history.into())).await {
            state.registry.remove_viewer(&tab_id, &viewer_id);
            state.events.viewers_changed();
            return;
        }
    }

    // 5. 串流迴圈：PTY 輸出下行、按鍵上行、分享狀態監看，三者併行。
    let mut share_watch = tokio::time::interval(DECISION_POLL);
    // 離開迴圈時由 Drop 刪掉沒傳完的檔案。
    let mut uploads = UploadReceiver::default();
    let mut history = HistoryAnswerer::new(state.claude_logs.clone(), &tab_id);
    // 不再決定大小時還給主控端；已經換別人決定就不動。
    let release_size = || {
        state.registry.release_size(&tab_id, &viewer_id, || state.events.viewer_size(&tab_id, None));
    };
    let mut ping = tokio::time::interval(state.timing.ping);
    let mut last_heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Ok(chunk) => {
                    // 送這批輸出之前一定要先確認尺寸沒有偷偷變過——見
                    // `send_resize_if_changed` 的文件註解，這是修掉實機
                    // 回報之全螢幕程式文字重疊/錯位 bug 的關鍵順序。
                    if !send_resize_if_changed(&mut ws, &state.pty, &tab_id, &mut announced_size).await {
                        break;
                    }
                    if !ws.send(Message::Binary(chunk.into())).await {
                        break;
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    // 漏掉的位元組可能截斷 ANSI 逃脫序列——不能當沒事發生。
                    // 叫觀看端清空畫面，重新給他全量重播。
                    //
                    // 重新同步同樣要用 `subscribe_with_history`：這裡的窗口
                    // 跟首次連線時一模一樣，用 `get_recent_raw` 補快照而讓
                    // 舊的 rx 繼續收，中間的 chunk 一樣會重複或消失。取得
                    // 新的 receiver 後直接換掉舊的。
                    if !send_control(&mut ws, &ServerMessage::Resync).await {
                        break;
                    }
                    let Some((history, fresh_rx)) =
                        state.pty.subscribe_with_history(&tab_id, REPLAY_MAX_BYTES)
                    else {
                        end_with(&mut ws, EndReason::SessionClosed).await;
                        break;
                    };
                    rx = fresh_rx;
                    if let Some(history) = history {
                        if !ws.send(Message::Binary(history.into())).await {
                            break;
                        }
                    }
                }
                Err(RecvError::Closed) => {
                    end_with(&mut ws, EndReason::SessionClosed).await;
                    break;
                }
            },
            _ = ping.tick() => {
                if last_heard.elapsed() > state.timing.silence || !ws.send(Message::Ping(Default::default())).await {
                    break;
                }
            }
            incoming = ws.recv() => { last_heard = tokio::time::Instant::now(); match incoming {
                Some(Ok(Message::Binary(keys))) => {
                    // 伺服器端授權檢查。唯讀端理應根本不送，但那是對方程式的
                    // 自律，不是安全邊界。
                    let extra = state.events.answers_queries() && is_terminal_reply(&keys);
                    if !extra && state.registry.may_send_input(&tab_id, &viewer_id) {
                        let _ = state.pty.write(&tab_id, &keys);
                    }
                }
                Some(Ok(Message::Text(t))) => {
                    // 解析不了就忽略，跟加入傳檔之前的行為一樣。
                    if let Ok(msg) = serde_json::from_str::<ClientMessage>(&t) {
                        let allowed = state.registry.may_send_input(&tab_id, &viewer_id);
                        if let ClientMessage::Resize { cols, rows } = msg {
                            if viewer_size && allowed && VIEWER_COLS.contains(&cols) && VIEWER_ROWS.contains(&rows) {
                                state.registry.take_size(&tab_id, &viewer_id, || {
                                    state.events.viewer_size(&tab_id, Some((cols, rows)));
                                });
                            }
                            continue;
                        }
                        if let Some(reply) = history.ask(&msg, allowed).or_else(|| uploads.handle(&msg, allowed)) {
                            if !send_control(&mut ws, &reply).await {
                                break;
                            }
                        }
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break,
            } },
            reply = history.next() => {
                // 讀檔期間控制權可能被收回，送出前再確認一次。
                let allowed = state.registry.may_send_input(&tab_id, &viewer_id);
                if !send_control(&mut ws, &super::history::guard(reply, allowed)).await {
                    break;
                }
            }
            _ = share_watch.tick() => {
                if state.registry.tab_for_code(&effective_code).is_none() {
                    end_with(&mut ws, EndReason::HostStoppedSharing).await;
                    break;
                }
                let me = state
                    .registry
                    .viewers(&tab_id)
                    .into_iter()
                    .find(|v| v.viewer_id == viewer_id);
                let Some(me) = me else {
                    end_with(&mut ws, EndReason::KickedByHost).await;
                    break;
                };
                // 主控端可能在這期間收回或授予了控制權（`revoke_control` /
                // `grant_control`）。觀看端必須知道自己現在能不能打字——否則
                // 唯讀的人會白打一堆字進黑洞，剛拿到控制權的人則不知道可以動。
                // 用同一個輪詢偵測，跟上面的踢人偵測同一個機制。
                let current: WireAccessMode = me.mode.into();
                if current != announced_mode {
                    announced_mode = current;
                    if !send_control(
                        &mut ws,
                        &ServerMessage::ControlChanged { mode: current },
                    )
                    .await
                    {
                        break;
                    }
                }
                if current != WireAccessMode::Control {
                    release_size();
                }
                // shell 結束了但分頁還開著時，輸出的 channel 不會關閉。
                if grant.as_ref().is_some_and(|g| g.in_app) && !state.pty.is_alive(&tab_id) {
                    // 最後那幾行可能還在排隊。
                    while let Ok(chunk) = rx.try_recv() {
                        if !ws.send(Message::Binary(chunk.into())).await {
                            break;
                        }
                    }
                    end_with(&mut ws, EndReason::SessionClosed).await;
                    break;
                }
                let stopped = if current == WireAccessMode::Control {
                    uploads.expire(std::time::Instant::now())
                } else {
                    uploads.cancel("not_allowed")
                };
                if let Some(reply) = stopped {
                    if !send_control(&mut ws, &reply).await {
                        break;
                    }
                }

                // 同一個輪詢順便偵測尺寸變化——這是給「resize 當下畫面
                // 沒有任何輸出」這種輪詢才抓得到的情況兜底（例如使用者在
                // 閒置的提示字元上調整視窗大小）。真正常見、且順序敏感的
                // 情況（resize 後全螢幕程式立刻重繪）靠的是上面 `rx.recv()`
                // 分支裡的同一份檢查，見 `send_resize_if_changed` 的文件
                // 註解。
                if !send_resize_if_changed(&mut ws, &state.pty, &tab_id, &mut announced_size).await {
                    break;
                }
            }
        }
    }

    release_size();
    state.registry.remove_viewer(&tab_id, &viewer_id);

    // 觀看者清單變了，讓主控端的面板重新抓一次。這個事件不帶內容——前端
    // 收到就去 `share_viewers` 重讀，避免兩份資料對不上。
    state.events.viewers_changed();
}

#[cfg(test)]
mod auth_tests {
    use super::*;
    use crate::share::auth;

    fn host_auth(key: &[u8], code: &str) -> Arc<HostAuth> {
        Arc::new(HostAuth {
            key: key.to_vec(),
            code: code.to_string(),
            mode: AccessMode::Control,
        })
    }

    #[test]
    fn a_valid_proof_resolves_to_the_hosts_own_code() {
        let key = auth::generate_key();
        let exporter = [7u8; tls::SAS_MATERIAL_LEN];
        let ha = host_auth(&key, "999999");
        let proof = auth::viewer_proof(&key, &exporter);

        let decision = decide_join(Some(ha.as_ref()), Some(proof.as_str()), "", &exporter);
        // 觀看端送的 code 是空字串，但實際使用的必須是 host 自己的短碼。
        let JoinDecision::AutoApprove(grant) = decision else { panic!("{decision:?}") };
        assert_eq!(grant.mode, AccessMode::Control);
        assert_eq!(futures_util::FutureExt::now_or_never(ha.code_for(&grant)), Some(Some("999999".to_string())));
    }

    #[test]
    fn a_missing_proof_is_rejected_in_key_mode() {
        // 舊版觀看端（或短碼模式的觀看端）連上 CLI host 的情況。
        let key = auth::generate_key();
        let exporter = [7u8; tls::SAS_MATERIAL_LEN];
        let ha = host_auth(&key, "999999");
        assert_eq!(decide_join(Some(ha.as_ref()), None, "384719", &exporter), JoinDecision::Reject);
    }

    #[test]
    fn a_wrong_proof_is_rejected_in_key_mode() {
        let key = auth::generate_key();
        let other = auth::generate_key();
        let exporter = [7u8; tls::SAS_MATERIAL_LEN];
        let ha = host_auth(&key, "999999");
        let proof = auth::viewer_proof(&other, &exporter);
        assert_eq!(decide_join(Some(ha.as_ref()), Some(proof.as_str()), "", &exporter), JoinDecision::Reject);
    }

    #[test]
    fn without_host_auth_a_join_always_takes_the_code_path() {
        // GUI 主控端：即使觀看端多送了 auth 欄位也一律忽略，走短碼 + SAS。
        let exporter = [7u8; tls::SAS_MATERIAL_LEN];
        assert_eq!(
            decide_join(None, Some("deadbeef"), "384719", &exporter),
            JoinDecision::UseCode { code: "384719".to_string() }
        );
        assert_eq!(
            decide_join(None, None, "384719", &exporter),
            JoinDecision::UseCode { code: "384719".to_string() }
        );
    }
}
