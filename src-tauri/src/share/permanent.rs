//! 永久分享：固定位址＋金鑰，不需要人工核准。
//!
//! 這裡不依賴 Tauri。前端只做兩件事：分頁的 PTY 建好時 `bind`，以及被通知時用
//! `take_opens` 領取「請開一個新終端機」的要求。
//!
//! 每條連線都綁在一個**分頁識別碼**上：連到分頁的用那個分頁的識別碼，另開新
//! 終端機的用 `new:{id}`。後者等於「識別碼固定、還沒有分頁」，兩種走同一條路。

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::events::ShareEvents;
use super::registry::{AccessMode, ShareRegistry, Viewer};
use super::server::{KeyAuth, KeyGrant};
use super::{tls, ShareServerState};
use crate::config::{ConfigStore, PermanentShare};
use crate::pty::PtyManager;
use crate::secret::SecretStore;

/// 剛啟動時，還原的分頁要一點時間才會就緒。
const TAB_WAIT: Duration = Duration::from_secs(3);
/// 等前端開好新的終端機。
const OPEN_WAIT: Duration = Duration::from_secs(20);

/// 金鑰放哪裡。正式環境是系統鑰匙圈，測試不能碰它。
pub trait KeyStore: Send + Sync {
    fn get(&self, name: &str) -> anyhow::Result<Option<String>>;
    fn set(&self, name: &str, value: &str) -> anyhow::Result<()>;
    fn delete(&self, name: &str) -> anyhow::Result<()>;
}

impl KeyStore for SecretStore {
    fn get(&self, name: &str) -> anyhow::Result<Option<String>> {
        SecretStore::get(self, name)
    }
    fn set(&self, name: &str, value: &str) -> anyhow::Result<()> {
        SecretStore::set(self, name, value)
    }
    fn delete(&self, name: &str) -> anyhow::Result<()> {
        SecretStore::delete(self, name)
    }
}

fn secret_name(id: &str) -> String {
    format!("share:{id}")
}

fn tab_key_of(item: &PermanentShare) -> String {
    item.tab_key.clone().unwrap_or_else(|| format!("new:{}", item.id))
}

/// 新增或修改。`id` 為 `None` 代表新增；`tab_key` 為 `None` 代表另開新終端機。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareInput {
    pub id: Option<String>,
    pub name: String,
    pub tab_key: Option<String>,
    pub control: bool,
    pub viewer_size: bool,
}

/// 請前端開一個終端機分頁。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRequest {
    pub tab_key: String,
    pub name: String,
}

/// 一條連線與正在用它的人。沒有金鑰欄位——金鑰只有 `key()` 會給。
#[derive(Debug, Clone)]
pub struct ShareState {
    pub item: PermanentShare,
    /// 這台電腦有沒有它的金鑰。設定檔搬到別台時會是 `false`。
    pub has_key: bool,
    /// 鑰匙圈打不開，不知道有沒有金鑰。這時不可以叫使用者換金鑰。
    pub key_error: Option<String>,
    /// 指定的分頁現在沒有開著的終端機，對方連不進來。另開新終端機的不算（連進來才開）。
    pub offline: bool,
    /// 目前連到哪個 PTY。
    pub session_id: Option<String>,
    pub viewers: Vec<Viewer>,
}

#[derive(Default)]
struct State {
    /// 連線 id → 金鑰。
    keys: HashMap<String, Vec<u8>>,
    /// 連線 id → 金鑰讀不出來的原因。
    key_errors: HashMap<String, String>,
    /// 分頁識別碼 → PTY session id。
    tabs: HashMap<String, String>,
    /// 連線 id → (PTY session id, registry 入口)。
    open: HashMap<String, (String, String)>,
    /// 等前端開的分頁（連線 id）。
    wanted: BTreeSet<String>,
    error: Option<String>,
}

pub struct PermanentShares {
    config: Arc<ConfigStore>,
    store: Arc<dyn KeyStore>,
    pty: Arc<PtyManager>,
    pub server: ShareServerState,
    events: Arc<dyn ShareEvents>,
    /// 通知前端來領 `take_opens`。只是提醒，漏掉也不會少開。
    nudge: Box<dyn Fn() + Send + Sync>,
    state: Mutex<State>,
    bound: tokio::sync::Notify,
    /// 啟動與停止監聽不可以交錯。
    listening: tokio::sync::Mutex<()>,
}

impl PermanentShares {
    pub fn new(
        config: Arc<ConfigStore>,
        store: Arc<dyn KeyStore>,
        pty: Arc<PtyManager>,
        registry: Arc<ShareRegistry>,
        events: Arc<dyn ShareEvents>,
        nudge: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            config,
            store,
            pty,
            server: ShareServerState::with_registry(registry),
            events,
            nudge,
            state: Mutex::default(),
            bound: tokio::sync::Notify::new(),
            listening: tokio::sync::Mutex::new(()),
        }
    }

    fn items(&self) -> Vec<PermanentShare> {
        self.config.get().permanent_shares.items
    }

    fn item(&self, id: &str) -> Option<PermanentShare> {
        self.items().into_iter().find(|i| i.id == id)
    }

    /// 讀還沒讀到的金鑰並開始監聽。啟動時呼叫，之前讀不到的話打開面板時再試。
    /// 讀鑰匙圈可能要等使用者，所以不在主執行緒做。
    pub async fn restore(self: &Arc<Self>) {
        let me = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || {
            for item in me.items() {
                if me.state.lock().keys.contains_key(&item.id) {
                    continue;
                }
                let loaded = me.load_key(&item.id);
                let mut state = me.state.lock();
                match loaded {
                    Ok(()) => state.key_errors.remove(&item.id),
                    Err(e) => {
                        log::warn!("永久分享的金鑰讀不到：{e:#}");
                        state.key_errors.insert(item.id, format!("{e:#}"))
                    }
                };
            }
        })
        .await;
        self.sync().await;
    }

    fn load_key(&self, id: &str) -> anyhow::Result<()> {
        if let Some(key) = self.store.get(&secret_name(id))?.and_then(|h| tls::decode_hex(&h)) {
            // 空的或太短的金鑰等於沒有金鑰，不可以拿來放行。
            if key.len() == 32 {
                // 讀的期間使用者可能剛好換了金鑰，不要用舊的蓋回去。
                self.state.lock().keys.entry(id.to_string()).or_insert(key);
            }
        }
        Ok(())
    }

    /// 讓監聽狀態跟設定一致：有可用的連線就聽，沒有就停。
    pub async fn sync(self: &Arc<Self>) {
        let _guard = self.listening.lock().await;
        let cfg = self.config.get().permanent_shares;
        let usable = cfg.items.iter().any(|i| self.state.lock().keys.contains_key(&i.id));
        if self.server.port().is_some_and(|p| !usable || p != cfg.port) {
            self.server.stop();
        }
        if !usable {
            self.state.lock().error = None;
            return;
        }
        // 剛停掉的監聽要一點時間才會放開埠。
        for attempt in 0.. {
            let auth: Arc<dyn KeyAuth> = Arc::clone(self) as _;
            let started = self
                .server
                .start_if_needed_on_with_auth(
                    Arc::clone(&self.pty),
                    std::net::Ipv4Addr::UNSPECIFIED,
                    cfg.port,
                    Arc::clone(&self.events),
                    Some(auth),
                )
                .await;
            match started {
                Ok(_) => {
                    self.state.lock().error = None;
                    return;
                }
                Err(e) if attempt >= 4 => {
                    self.state.lock().error = Some(format!("{e:#}"));
                    return;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    /// 有金鑰因為鑰匙圈打不開而沒讀到。
    pub fn keys_unread(&self) -> bool {
        !self.state.lock().key_errors.is_empty()
    }

    /// 監聽不起來的原因，例如埠被占用。
    pub fn error(&self) -> Option<String> {
        self.state.lock().error.clone()
    }

    pub fn port(&self) -> u16 {
        self.config.get().permanent_shares.port
    }

    pub async fn set_port(self: &Arc<Self>, port: u16) -> anyhow::Result<()> {
        anyhow::ensure!(port >= 1024, "bad_port");
        self.config.update(|c| c.permanent_shares.port = port)?;
        self.sync().await;
        Ok(())
    }

    pub fn list(&self) -> Vec<ShareState> {
        let items: Vec<_> = self
            .items()
            .into_iter()
            .map(|i| (i.tab_key.as_deref().is_some_and(|k| self.live_session(k).is_none()), i))
            .collect();
        let state = self.state.lock();
        items
            .into_iter()
            .map(|(offline, item)| {
                let open = state.open.get(&item.id);
                ShareState {
                    has_key: state.keys.contains_key(&item.id),
                    key_error: state.key_errors.get(&item.id).cloned(),
                    offline,
                    session_id: open.map(|(pty, _)| pty.clone()),
                    viewers: open
                        .map(|(pty, code)| {
                            let mut v = self.server.registry.viewers(pty);
                            v.retain(|v| &v.via == code);
                            v
                        })
                        .unwrap_or_default(),
                    item,
                }
            })
            .collect()
    }

    /// 新增或修改，回傳 id。修改會中斷正在用這條連線的人，重連才套用新設定。
    pub async fn save(self: &Arc<Self>, input: ShareInput) -> anyhow::Result<String> {
        let name = input.name.trim().to_string();
        anyhow::ensure!(!name.is_empty(), "name_required");
        let new_terminal = input.tab_key.is_none();
        let item = PermanentShare {
            id: input.id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            name,
            // 另開的終端機沒有別人在用，只能看就什麼都做不了。
            control: new_terminal || input.control,
            viewer_size: new_terminal || (input.control && input.viewer_size),
            tab_key: input.tab_key,
        };
        let id = item.id.clone();
        if input.id.is_none() {
            self.new_key(&id)?;
            self.config.update(|c| c.permanent_shares.items.push(item))?;
        } else {
            anyhow::ensure!(self.item(&id).is_some(), "not_found");
            let saved = self.config.update(|c| {
                if let Some(i) = c.permanent_shares.items.iter_mut().find(|i| i.id == item.id) {
                    *i = item;
                }
            });
            // 寫檔失敗時記憶體裡的設定也已經改了，所以一樣要中斷。
            self.close(&id);
            saved?;
        }
        self.sync().await;
        Ok(id)
    }

    fn new_key(&self, id: &str) -> anyhow::Result<()> {
        let key = aiterm_core::share::auth::generate_key().to_vec();
        self.store.set(&secret_name(id), &tls::hex_of(&key))?;
        let mut state = self.state.lock();
        state.key_errors.remove(id);
        state.keys.insert(id.to_string(), key);
        Ok(())
    }

    /// 換一把金鑰。舊的立刻失效，用舊金鑰連著的人會中斷。
    pub async fn rotate(self: &Arc<Self>, id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(self.item(id).is_some(), "not_found");
        self.new_key(id)?;
        self.close(id);
        self.sync().await;
        Ok(())
    }

    pub async fn remove(self: &Arc<Self>, id: &str) -> anyhow::Result<()> {
        let saved = self.config.update(|c| c.permanent_shares.items.retain(|i| i.id != id));
        {
            let mut state = self.state.lock();
            state.keys.remove(id);
            state.key_errors.remove(id);
        }
        self.close(id);
        // 設定已經沒有這條連線，金鑰留著也開不了門。
        if let Err(e) = self.store.delete(&secret_name(id)) {
            log::warn!("永久分享的金鑰刪不掉：{e:#}");
        }
        self.sync().await;
        // 寫檔失敗也要先中斷、收掉金鑰，再回報。
        saved
    }

    /// 金鑰（hex），給使用者複製。
    pub fn key(&self, id: &str) -> Option<String> {
        self.state.lock().keys.get(id).map(|k| tls::hex_of(k))
    }

    /// 中斷正在用這條連線的人。
    fn close(&self, id: &str) {
        let entrance = {
            let mut state = self.state.lock();
            state.wanted.remove(id);
            state.open.remove(id)
        };
        if let Some((_, code)) = entrance {
            self.server.registry.close_code(&code);
        }
        self.events.viewers_changed();
    }

    /// 前端：這個識別碼的分頁，PTY 是這一個。
    pub fn bind(&self, tab_key: &str, session_id: &str) {
        self.state.lock().tabs.insert(tab_key.to_string(), session_id.to_string());
        self.bound.notify_waiters();
    }

    /// 前端：領取要開的終端機。每個要求只會被領走一次。
    pub fn take_opens(&self) -> Vec<OpenRequest> {
        let wanted = std::mem::take(&mut self.state.lock().wanted);
        wanted
            .iter()
            .filter_map(|id| self.item(id))
            .map(|i| OpenRequest { tab_key: tab_key_of(&i), name: i.name })
            .collect()
    }

    /// 這個分頁識別碼現在可以連的 PTY。
    fn live_session(&self, tab_key: &str) -> Option<String> {
        let session = self.state.lock().tabs.get(tab_key).cloned()?;
        self.pty.is_alive(&session).then_some(session)
    }

    async fn session_for(&self, item: &PermanentShare) -> Option<String> {
        let tab_key = tab_key_of(item);
        let opens = item.tab_key.is_none();
        let deadline = Instant::now() + if opens { OPEN_WAIT } else { TAB_WAIT };
        // 先登記再檢查，才不會漏掉中間發生的 bind。
        let mut asked = false;
        loop {
            let notified = self.bound.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(s) = self.live_session(&tab_key) {
                return Some(s);
            }
            if opens && !asked {
                asked = true;
                self.state.lock().wanted.insert(item.id.clone());
                (self.nudge)();
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            if tokio::time::timeout(left, notified).await.is_err() {
                // 沒有人開，不要留到下次啟動才突然冒出一個分頁。
                self.state.lock().wanted.remove(&item.id);
                return None;
            }
        }
    }
}

impl KeyAuth for PermanentShares {
    fn grants(&self) -> Vec<KeyGrant> {
        let items = self.items();
        let state = self.state.lock();
        items
            .iter()
            .filter_map(|i| {
                Some(KeyGrant {
                    id: i.id.clone(),
                    key: state.keys.get(&i.id)?.clone(),
                    mode: if i.control { AccessMode::Control } else { AccessMode::ReadOnly },
                    viewer_size: i.viewer_size,
                    in_app: true,
                })
            })
            .collect()
    }

    fn code_for<'a>(&'a self, grant: &'a KeyGrant) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let item = self.item(&grant.id)?;
            let session = self.session_for(&item).await?;
            let mut state = self.state.lock();
            // 等待期間可能被刪除、換金鑰或改設定，那次驗證就不算數了。
            let unchanged = self.item(&grant.id).as_ref() == Some(&item)
                && (grant.mode == AccessMode::Control) == item.control
                && grant.viewer_size == item.viewer_size
                && state.keys.get(&grant.id) == Some(&grant.key);
            if !unchanged {
                return None;
            }
            let registry = &self.server.registry;
            if let Some((pty, code)) = state.open.get(&grant.id) {
                if *pty == session && registry.tab_for_code(code).is_some() {
                    return Some(code.clone());
                }
                // 分頁換了 PTY，舊的入口沒有用了。
                registry.close_code(code);
            }
            let code = registry.open_key(&session);
            state.open.insert(grant.id.clone(), (session, code.clone()));
            Some(code)
        })
    }
}
