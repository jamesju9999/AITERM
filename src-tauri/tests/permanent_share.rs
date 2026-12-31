//! 永久分享的端到端測試：真的 PTY、真的 TLS、真的金鑰認證。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use aiterm_lib::config::ConfigStore;
use aiterm_lib::pty::PtyManager;
use aiterm_lib::share::events::ShareEvents;
use aiterm_lib::share::permanent::{KeyStore, PermanentShares, ShareInput};
use aiterm_lib::share::protocol::PendingRequestEvent;
use aiterm_lib::share::registry::ShareRegistry;
use aiterm_lib::share::tls::decode_hex;
use aiterm_lib::share::viewer::{connect_and_handshake, run_viewer_stream, ViewerEvent};
use parking_lot::Mutex;
use portable_pty::PtySize;
use tokio::sync::{mpsc, watch};

const SIZE: PtySize = PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 };

#[derive(Default)]
struct MemoryKeys(Mutex<HashMap<String, String>>, std::sync::atomic::AtomicBool);
impl KeyStore for MemoryKeys {
    fn get(&self, n: &str) -> anyhow::Result<Option<String>> {
        anyhow::ensure!(!self.1.load(std::sync::atomic::Ordering::SeqCst), "locked");
        Ok(self.0.lock().get(n).cloned())
    }
    fn set(&self, n: &str, v: &str) -> anyhow::Result<()> {
        self.0.lock().insert(n.into(), v.into());
        Ok(())
    }
    fn delete(&self, n: &str) -> anyhow::Result<()> {
        self.0.lock().remove(n);
        Ok(())
    }
}

#[derive(Default)]
struct Seen {
    pending: Mutex<usize>,
    joined: Mutex<Vec<(String, String)>>,
    sizes: Mutex<Vec<Option<(u16, u16)>>>,
}
impl ShareEvents for Seen {
    fn answers_queries(&self) -> bool {
        true
    }
    fn pending_request(&self, _: &PendingRequestEvent) {
        *self.pending.lock() += 1;
    }
    fn viewers_changed(&self) {}
    fn key_viewer_joined(&self, id: &str, _: &str, who: &str) {
        self.joined.lock().push((id.into(), who.into()));
    }
    fn viewer_size(&self, _: &str, size: Option<(u16, u16)>) {
        self.sizes.lock().push(size);
    }
}

struct Host {
    _dir: tempfile::TempDir,
    config: Arc<ConfigStore>,
    keys: Arc<MemoryKeys>,
    pty: Arc<PtyManager>,
    registry: Arc<ShareRegistry>,
    seen: Arc<Seen>,
    nudges: mpsc::UnboundedReceiver<()>,
    shares: Arc<PermanentShares>,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn build(config: Arc<ConfigStore>, keys: Arc<MemoryKeys>, dir: tempfile::TempDir) -> Host {
    let pty = Arc::new(PtyManager::new());
    let registry = Arc::new(ShareRegistry::new());
    let seen = Arc::new(Seen::default());
    let (tx, nudges) = mpsc::unbounded_channel();
    let shares = Arc::new(PermanentShares::new(
        config.clone(),
        keys.clone(),
        pty.clone(),
        registry.clone(),
        seen.clone(),
        Box::new(move || {
            let _ = tx.send(());
        }),
    ));
    Host { _dir: dir, config, keys, pty, registry, seen, nudges, shares }
}

fn host() -> Host {
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(ConfigStore::new_at(dir.path().join("config.toml")));
    config.update(|c| c.permanent_shares.port = free_port()).unwrap();
    build(config, Arc::default(), dir)
}

impl Host {
    /// 開一個分頁，內容先印出一段記號。
    async fn tab(&self, key: &str, mark: &str) -> String {
        let id = self.pty.create_with_callback(SIZE, |_| {}).unwrap();
        // Windows 的 shell 就緒前輸入會被丟掉，所以重複送到看見為止。
        for _ in 0..50 {
            self.pty.write(&id, format!("echo {mark}\r").as_bytes()).unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            if self.pty.get_recent_output(&id, 100_000).unwrap_or_default().contains(mark) {
                break;
            }
        }
        self.shares.bind(key, &id);
        id
    }

    async fn share(&self, tab: Option<&str>, control: bool, viewer_size: bool) -> String {
        self.shares
            .save(ShareInput { id: None, name: "同事".into(), tab_key: tab.map(Into::into), control, viewer_size })
            .await
            .unwrap()
    }

    async fn connect(&self, id: &str) -> anyhow::Result<Viewer> {
        self.connect_with(&decode_hex(&self.shares.key(id).unwrap()).unwrap()).await
    }

    async fn connect_with(&self, key: &[u8]) -> anyhow::Result<Viewer> {
        let h = connect_and_handshake("127.0.0.1", self.shares.port(), "", "Alice", Some(key)).await?;
        let (tx, events) = mpsc::unbounded_channel();
        let (keys, keys_rx) = mpsc::unbounded_channel();
        let (size, size_rx) = watch::channel((0, 0));
        tokio::spawn(run_viewer_stream(
            h.ws, tx, keys_rx, mpsc::channel(1).1, mpsc::channel(1).1, size_rx, h.key, h.auth_exporter,
        ));
        let mut v = Viewer { events, keys, size, screen: Vec::new() };
        loop {
            match v.next().await {
                ViewerEvent::Granted { mode, viewer_size, .. } => {
                    v.screen = format!("[{mode} {viewer_size}]").into_bytes();
                    return Ok(v);
                }
                ViewerEvent::Ended { reason } => anyhow::bail!(reason),
                _ => {}
            }
        }
    }
}

struct Viewer {
    events: mpsc::UnboundedReceiver<ViewerEvent>,
    keys: mpsc::UnboundedSender<Vec<u8>>,
    size: watch::Sender<(u16, u16)>,
    screen: Vec<u8>,
}

impl Viewer {
    async fn next(&mut self) -> ViewerEvent {
        tokio::time::timeout(Duration::from_secs(10), self.events.recv())
            .await
            .expect("no event in 10s")
            .expect("stream ended without a reason")
    }
    async fn until(&mut self, mark: &str) {
        while !String::from_utf8_lossy(&self.screen).contains(mark) {
            match self.next().await {
                ViewerEvent::Data(d) => self.screen.extend(d),
                ViewerEvent::Ended { reason } => panic!("ended: {reason}"),
                _ => {}
            }
        }
    }
    async fn ended(&mut self) -> String {
        loop {
            if let ViewerEvent::Ended { reason } = self.next().await {
                return reason;
            }
        }
    }
}

async fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_opens_its_own_tab_without_approval_and_only_that_tab() {
    let h = host();
    let one = h.tab("t1", "TAB_ONE").await;
    h.tab("t2", "TAB_TWO").await;
    let a = h.share(Some("t1"), false, false).await;
    let b = h.share(Some("t2"), true, false).await;

    let mut va = h.connect(&a).await.unwrap();
    va.until("TAB_ONE").await;
    let mut vb = h.connect(&b).await.unwrap();
    vb.until("TAB_TWO").await;
    assert!(String::from_utf8_lossy(&va.screen).starts_with("[read_only false]"));
    assert!(!String::from_utf8_lossy(&va.screen).contains("TAB_TWO"));

    // 只能看的人打字沒有作用；可以操作的人打字有作用。
    va.keys.send(b"echo FROM_READONLY\r".to_vec()).unwrap();
    vb.keys.send(b"echo FROM_CONTROL\r".to_vec()).unwrap();
    vb.until("FROM_CONTROL").await;
    assert!(!h.pty.get_recent_output(&one, 100_000).unwrap().contains("FROM_READONLY"));

    assert_eq!(*h.seen.pending.lock(), 0, "不可以跳出核准視窗");
    assert_eq!(*h.seen.joined.lock(), [(a.clone(), "Alice".to_string()), (b.clone(), "Alice".to_string())]);
    assert_eq!(h.shares.list().iter().map(|s| s.viewers.len()).collect::<Vec<_>>(), [1, 1]);

    // 刪掉一條，只有那一條的人斷線。
    h.shares.remove(&a).await.unwrap();
    assert!(["host_stopped_sharing", "kicked_by_host"].contains(&va.ended().await.as_str()));
    vb.keys.send(b"echo STILL_HERE\r".to_vec()).unwrap();
    vb.until("STILL_HERE").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_keys_and_codes_are_refused_and_rotating_cuts_off_the_old_key() {
    let h = host();
    h.tab("t1", "READY").await;
    let id = h.share(Some("t1"), true, false).await;
    let old = decode_hex(&h.shares.key(&id).unwrap()).unwrap();
    let mut v = h.connect(&id).await.unwrap();

    h.shares.rotate(&id).await.unwrap();
    v.ended().await;
    assert!(h.connect_with(&old).await.is_err(), "舊金鑰不可以再用");
    // 短碼在這個埠沒有作用。
    let code = h.registry.start_share("anything".into());
    assert!(connect_and_handshake("127.0.0.1", h.shares.port(), &code, "Eve", None).await.is_err());
    // 新的可以用，而且拿得到剛才釋放的控制權。
    let v = h.connect(&id).await.unwrap();
    assert!(String::from_utf8_lossy(&v.screen).starts_with("[control"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tab_that_is_not_open_is_reported_and_works_again_once_it_is() {
    let h = host();
    let id = h.share(Some("t1"), false, false).await;
    let err = h.connect(&id).await.err().expect("no tab").to_string();
    assert!(err.contains("HostStoppedSharing"), "{err}");
    let new = h.share(None, true, false).await;
    let offline = |id: &str| h.shares.list().iter().find(|s| s.item.id == id).unwrap().offline;
    assert!(offline(&id) && !offline(&new), "分頁沒開要標示；另開新終端機的連進來才開，不算");
    // 重開後分頁的 PTY 不一樣了，金鑰不變。
    let first = h.tab("t1", "FIRST").await;
    let mut v = h.connect(&id).await.unwrap();
    assert!(!offline(&id));
    h.pty.close(&first).unwrap();
    assert_eq!(v.ended().await, "session_closed");
    assert!(offline(&id));
    h.tab("t1", "SECOND").await;
    h.connect(&id).await.unwrap().until("SECOND").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_terminal_is_opened_on_demand_and_reused_until_it_is_gone() {
    let mut h = host();
    let id = h.share(None, false, false).await;
    let item = &h.shares.list()[0].item;
    assert!(item.control && item.viewer_size, "另開新終端機固定可以操作、由對方決定大小");

    let key = decode_hex(&h.shares.key(&id).unwrap()).unwrap();
    let (viewer, session) = tokio::join!(h.connect_with(&key), async {
        eventually("asks the window to open a tab", || !h.nudges.is_empty()).await;
        let opens = h.shares.take_opens();
        assert_eq!(opens.len(), 1);
        assert_eq!(opens[0].name, "同事");
        assert!(h.shares.take_opens().is_empty(), "同一個要求只開一次");
        h.tab(&opens[0].tab_key, "FRESH").await
    });
    let mut v = viewer.unwrap();
    v.until("FRESH").await;
    drop(v);
    h.nudges.recv().await;

    h.connect(&id).await.unwrap().until("FRESH").await;
    assert!(h.nudges.is_empty(), "分頁還在就重用");

    // shell 自己結束了，分頁還開著：對方要知道，下次連線要開新的。
    let mut v = h.connect(&id).await.unwrap();
    h.pty.write(&session, b"exit\r").unwrap();
    assert_eq!(v.ended().await, "session_closed");
    let (viewer, _) = tokio::join!(h.connect_with(&key), async {
        eventually("asks again", || !h.nudges.is_empty()).await;
        h.tab(&h.shares.take_opens()[0].tab_key, "AGAIN").await
    });
    viewer.unwrap().until("AGAIN").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_controlling_viewer_decides_the_size_and_leaving_gives_it_back() {
    let h = host();
    let tab = h.tab("t1", "READY").await;
    let sized = h.share(Some("t1"), true, true).await;
    let fixed = h.share(Some("t1"), true, false).await;

    let v = h.connect(&sized).await.unwrap();
    // 同一條連線的第二個人只能看，也不能決定大小。
    let second = h.connect(&sized).await.unwrap();
    assert!(String::from_utf8_lossy(&second.screen).starts_with("[read_only true]"));
    second.size.send_replace((60, 20));
    v.size.send_replace((10, 2)); // 太小，不理
    v.size.send_replace((132, 40));
    eventually("size applied", || h.seen.sizes.lock().contains(&Some((132, 40)))).await;
    assert_eq!(*h.seen.sizes.lock(), [Some((132, 40))]);

    h.registry.revoke_control(&tab);
    eventually("size released", || h.seen.sizes.lock().last() == Some(&None)).await;
    drop((v, second));
    eventually("everyone left", || h.registry.viewers(&tab).is_empty()).await;

    h.seen.sizes.lock().clear();
    let v = h.connect(&fixed).await.unwrap();
    v.size.send_replace((132, 40));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(h.seen.sizes.lock().is_empty(), "沒有開這個選項就不能改大小");
}

#[tokio::test(flavor = "multi_thread")]
async fn short_code_sharing_and_permanent_sharing_do_not_disturb_each_other() {
    let h = host();
    let tab = h.tab("t1", "READY").await;
    let id = h.share(Some("t1"), false, false).await;
    let mut v = h.connect(&id).await.unwrap();
    h.registry.start_share(tab.clone());
    h.registry.stop_share(&tab);
    h.pty.write(&tab, b"echo AFTER_STOP\r").unwrap();
    v.until("AFTER_STOP").await;
    assert!(h.registry.viewers(&tab)[0].by_key());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_the_address_and_key_and_changing_settings_disconnects() {
    let h = host();
    let id = h.share(Some("t1"), false, false).await;
    let (key, port) = (h.shares.key(&id), h.shares.port());
    assert!(!std::fs::read_to_string(h._dir.path().join("config.toml")).unwrap().contains(key.as_deref().unwrap()));
    h.shares.server.stop();

    let config = Arc::new(ConfigStore::new_at(h._dir.path().join("config.toml")));
    let h2 = build(config, h.keys.clone(), h._dir);
    h2.shares.restore().await;
    assert_eq!((h2.shares.key(&id), h2.shares.server.port()), (key, Some(port)), "{:?}", h2.shares.error());
    h2.tab("t1", "BACK").await;
    let mut v = h2.connect(&id).await.unwrap();

    h2.shares
        .save(ShareInput { id: Some(id.clone()), name: " 改名 ".into(), tab_key: Some("t1".into()), control: true, viewer_size: false })
        .await
        .unwrap();
    v.ended().await;
    assert_eq!(h2.shares.list()[0].item.name, "改名");
    assert!(String::from_utf8_lossy(&h2.connect(&id).await.unwrap().screen).starts_with("[control"));

    h2.shares.remove(&id).await.unwrap();
    assert_eq!(h2.shares.server.port(), None, "沒有連線就不監聽");
    assert!(h2.keys.0.lock().is_empty() && h2.config.get().permanent_shares.items.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_in_use_is_reported_and_another_port_fixes_it() {
    let h = host();
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    h.shares.set_port(taken.local_addr().unwrap().port()).await.unwrap();
    h.share(Some("t1"), false, false).await;
    assert!(h.shares.error().is_some() && h.shares.server.port().is_none());
    let port = free_port();
    h.shares.set_port(port).await.unwrap();
    assert_eq!((h.shares.error(), h.shares.server.port()), (None, Some(port)));
    assert!(h.shares.set_port(80).await.is_err());
}

/// 設定檔搬到另一台電腦時沒有金鑰：不可以監聽，也不可以讓人用空金鑰進來。
#[tokio::test(flavor = "multi_thread")]
async fn a_share_without_its_key_on_this_computer_stays_closed() {
    let h = host();
    let id = h.share(Some("t1"), false, false).await;
    h.shares.server.stop();
    for bad in [None, Some(""), Some("00"), Some("zz")] {
        let keys = Arc::new(MemoryKeys::default());
        if let Some(b) = bad {
            keys.set(&format!("share:{id}"), b).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let h2 = build(h.config.clone(), keys, dir);
        h2.shares.restore().await;
        assert!(!h2.shares.list()[0].has_key && h2.shares.server.port().is_none(), "{bad:?}");
    }
}

/// 電腦睡著或換網路時不會有斷線通知。那個人重新連回來要能再操作，大小也要還回去。
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_that_vanished_gives_up_control_and_size() {
    let h = host();
    h.shares.server.timing.set(quick()).unwrap();
    h.tab("t1", "READY").await;
    let id = h.share(Some("t1"), true, true).await;
    let key = decode_hex(&h.shares.key(&id).unwrap()).unwrap();

    let mut ghost = connect_and_handshake("127.0.0.1", h.shares.port(), "", "Alice", Some(&key)).await.unwrap();
    use futures_util::{SinkExt, StreamExt};
    ghost.ws.next().await; // Granted
    ghost
        .ws
        .send(tokio_tungstenite::tungstenite::Message::Text(r#"{"type":"resize","cols":130,"rows":40}"#.into()))
        .await
        .unwrap();
    eventually("ghost took the size", || h.seen.sizes.lock().last() == Some(&Some((130, 40)))).await;
    // 從這裡開始完全不讀也不關，等於消失了。

    let mut back = h.connect(&id).await.unwrap();
    assert!(String::from_utf8_lossy(&back.screen).starts_with("[read_only"));
    loop {
        if let ViewerEvent::ControlChanged { mode } = back.next().await {
            assert_eq!(mode, "control");
            break;
        }
    }
    eventually("size given back", || h.seen.sizes.lock().last() == Some(&None)).await;
    // 有回應的人閒置再久也不會被斷線。
    tokio::time::sleep(Duration::from_millis(2500)).await;
    back.keys.send(b"echo STILL_HERE\r".to_vec()).unwrap();
    back.until("STILL_HERE").await;
    drop(ghost);
}

fn quick() -> aiterm_lib::share::server::Timing {
    aiterm_lib::share::server::Timing {
        handshake: Duration::from_secs(1),
        ping: Duration::from_millis(200),
        silence: Duration::from_secs(1),
        send: Duration::from_secs(1),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_connections_cannot_pile_up_or_lock_people_out() {
    let h = host();
    h.shares.server.timing.set(quick()).unwrap();
    h.tab("t1", "READY").await;
    let id = h.share(Some("t1"), false, false).await;
    let mut idle = Vec::new();
    for _ in 0..60 {
        idle.push(tokio::net::TcpStream::connect(("127.0.0.1", h.shares.port())).await.unwrap());
    }
    // 每一條都會被關掉，不會一直占著。
    use tokio::io::AsyncReadExt;
    for s in &mut idle {
        let closed = tokio::time::timeout(Duration::from_secs(5), s.read(&mut [0u8; 1])).await;
        assert!(matches!(closed, Ok(Ok(0) | Err(_))), "{closed:?}");
    }
    h.connect(&id).await.unwrap().until("READY").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_keychain_is_not_reported_as_a_missing_key_and_recovers() {
    let h = host();
    let id = h.share(Some("t1"), false, false).await;
    h.shares.server.stop();
    let key = h.shares.key(&id);
    h.keys.1.store(true, std::sync::atomic::Ordering::SeqCst);
    let h2 = build(h.config.clone(), h.keys.clone(), tempfile::tempdir().unwrap());
    h2.shares.restore().await;
    let s = &h2.shares.list()[0];
    assert!(!s.has_key && s.key_error.as_deref() == Some("locked") && h2.shares.keys_unread());
    h.keys.1.store(false, std::sync::atomic::Ordering::SeqCst);
    h2.shares.restore().await;
    assert!(!h2.shares.keys_unread() && h2.shares.list()[0].key_error.is_none());
    assert_eq!((h2.shares.key(&id), h2.shares.server.port()), (key, Some(h2.shares.port())));
}

/// 設定檔寫不進去時，被刪掉的那條連線不可以還有人連著。
#[tokio::test(flavor = "multi_thread")]
async fn deleting_disconnects_even_when_the_config_cannot_be_written() {
    let h = host();
    h.tab("t1", "READY").await;
    let id = h.share(Some("t1"), true, false).await;
    let mut v = h.connect(&id).await.unwrap();
    // 讓暫存檔寫不進去：同名的資料夾擋在那裡（各平台都有效）。
    std::fs::create_dir(h._dir.path().join("config.toml.tmp")).unwrap();
    assert!(h.shares.remove(&id).await.is_err());
    v.ended().await;
    assert!(h.shares.key(&id).is_none());
}

/// 兩端各有一個終端機，程式的詢問只能有一份回覆，多的會被 vi 當成按鍵。
#[tokio::test(flavor = "multi_thread")]
async fn automatic_terminal_replies_from_the_viewer_do_not_reach_the_shell() {
    let h = host();
    h.tab("t1", "READY").await;
    let id = h.share(Some("t1"), true, false).await;
    let mut v = h.connect(&id).await.unwrap();
    // 漏過去的話，「99;99R」之類的字會跟指令黏在一起。
    for part in ["echo SA", "\x1b[99;99R", "\x1b[?12;2$y", "\x1b]11;rgb:1/1/1\x1b\\", "FE_AND_SOUND\r"] {
        v.keys.send(part.as_bytes().to_vec()).unwrap();
    }
    v.until("SAFE_AND_SOUND").await;
}
