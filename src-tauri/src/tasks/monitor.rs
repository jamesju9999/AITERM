//! Watches one dispatched task's PTY session until it reaches a terminal
//! outcome. Signals, in priority order:
//!   1. control channel fires Cancel or MarkDone → Cancelled / Success
//!   2. fresh bell or done-marker observed (Auto mode only) → Success
//!   3. OSC133 non-zero exit code          → Failed("claude 以 exit code N 結束")
//!   4. OSC133 exit code 0                 → Success (claude exited cleanly)
//!   5. no output for `quiet_stuck_ms` (Auto mode only) → Failed("疑似卡住（N 分鐘無輸出）")
//!
//! Interactive mode (`WatchMode::Interactive`) skips signals ②⑤ — see that
//! variant's doc comment for why. Reuses `PtyManager`'s existing per-session
//! counters — no new protocol.

use std::time::Duration;

use tokio::sync::oneshot;

use crate::pty::PtyManager;

#[derive(Debug, Clone)]
pub enum TaskOutcome {
    Success,
    Failed(String),
    Cancelled,
}

impl TaskOutcome {
    /// The `outcome` string stored in `tasks.db`.
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskOutcome::Success => "success",
            TaskOutcome::Failed(_) => "failed",
            TaskOutcome::Cancelled => "cancelled",
        }
    }
    pub fn error_message(&self) -> Option<&str> {
        match self {
            TaskOutcome::Failed(m) => Some(m.as_str()),
            _ => None,
        }
    }
}

/// External control signal for a running `watch()`. Sent through the same
/// oneshot channel that used to only carry cancellation — `SchedulerHandle`
/// exposes `cancel()`/`mark_done()` as two thin wrappers over one `send`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchControl {
    Cancel,
    MarkDone,
}

/// Which soft completion signals `watch()` trusts. Both modes still trust
/// the hard signal — the Claude Code process actually exiting (③④) — since
/// that can't be a false positive from mid-conversation chatter the way
/// bell/marker/silence can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchMode {
    /// bell/marker → success, 120s silence → stuck-failed. Current
    /// behavior for tasks dispatched to run unattended.
    Auto,
    /// A human is expected to be chatting in this tab — bell fires on
    /// every reply, and thinking for well over 120s is normal, so both of
    /// those signals would misfire constantly. Completion is signalled
    /// externally instead (`WatchControl::MarkDone`).
    Interactive,
}

/// bell/marker counts as of the moment the prompt was sent (from
/// `dispatch::DispatchResult`). `Default` = all zero, for tests that don't
/// prime the session first.
#[derive(Debug, Clone, Copy, Default)]
pub struct Baselines {
    pub bell: u64,
    pub marker: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// No output for this long ⇒ stuck. Production: 120_000.
    pub quiet_stuck_ms: u64,
    /// Poll interval. Production: 250.
    pub poll_ms: u64,
    /// Don't declare "stuck" until at least this long after watch start, so a
    /// slow cold start isn't mistaken for a hang. Production: `quiet_stuck_ms`.
    pub min_run_ms: u64,
}

/// 卡住的訊息寫實際的判定時間（使用者可調，見 `stuck_timeout_secs`），不能寫死。
pub fn stuck_message(quiet_ms: u64) -> String {
    let secs = quiet_ms / 1000;
    if secs >= 60 && secs % 60 == 0 {
        format!("疑似卡住（{} 分鐘無輸出）", secs / 60)
    } else {
        format!("疑似卡住（{secs} 秒無輸出）")
    }
}

impl Default for Thresholds {
    fn default() -> Self {
        Self { quiet_stuck_ms: 120_000, poll_ms: 250, min_run_ms: 120_000 }
    }
}

/// 診斷用：監看程式每一輪判斷前看到的狀態。只在狀態變了才寫一行紀錄（見 `watch_with_quota`），
/// 之後遇到「Agent 明明做完卻沒結案」時，可以從紀錄看出完成標記有沒有數到、
/// 基準值被誰吸收掉、是不是被當成等額度／等決策／使用者接手。
#[derive(Debug, Clone, PartialEq, Eq)]
struct WatchSnapshot {
    marker: u64,
    base_marker: u64,
    bell: u64,
    base_bell: u64,
    waiting: bool,
    holding: bool,
    took_over: bool,
}

impl WatchSnapshot {
    fn line(&self, tab_id: &str) -> String {
        format!(
            "watch {tab_id}: marker={}/{} bell={}/{} waiting={} holding={} took_over={}",
            self.marker, self.base_marker, self.bell, self.base_bell, self.waiting, self.holding, self.took_over
        )
    }
}

pub async fn watch(
    pty: &PtyManager,
    tab_id: &str,
    control: oneshot::Receiver<WatchControl>,
    baselines: Baselines,
    thresholds: Thresholds,
    mode: WatchMode,
) -> TaskOutcome {
    watch_with_quota(pty, tab_id, control, baselines, thresholds, mode, &|| false, &|| false, &|| false).await
}

/// 同 `watch`，另外問 `waiting_for_quota`：派出去的 claude 撞到用量上限、
/// 正在等額度時（見 `tasks::quota`），bell 不算完成（而且等待期間的 bell
/// 會被吸收，解除等待後也不會被拿來當完成）、也不做卡住判定。完成標記與
/// 離開碼照常有效。
pub async fn watch_with_quota(
    pty: &PtyManager,
    tab_id: &str,
    mut control: oneshot::Receiver<WatchControl>,
    mut baselines: Baselines,
    thresholds: Thresholds,
    mode: WatchMode,
    waiting_for_quota: &(dyn Fn() -> bool + Send + Sync),
    // 等決策（`ask_human` 還沒回答）：這段期間印的完成標記不算結案。
    holding_marker: &(dyn Fn() -> bool + Send + Sync),
    // 使用者在分頁裡接手對話了（自動卡才會問；一旦為 true 就不會再變回 false）：之後比照互動卡，
    // bell／完成標記／安靜逾時都不算結案，只剩離開碼、取消與「標記完成」。
    user_took_over: &(dyn Fn() -> bool + Send + Sync),
) -> TaskOutcome {
    let start = tokio::time::Instant::now();
    let exit_baseline = pty.last_exit_code(tab_id);
    let mut last_snapshot: Option<WatchSnapshot> = None;
    log::info!("watch {tab_id}: 開始 mode={mode:?} 標記基準={} bell基準={}", baselines.marker, baselines.bell);
    loop {
        // 1. external control signal
        match control.try_recv() {
            Ok(WatchControl::Cancel) => {
                log::info!("watch {tab_id}: 結案 Cancelled（外部取消）");
                return TaskOutcome::Cancelled;
            }
            Ok(WatchControl::MarkDone) => {
                log::info!("watch {tab_id}: 結案 Success（使用者按標記完成）");
                return TaskOutcome::Success;
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                log::info!("watch {tab_id}: 結案 Cancelled（控制通道關閉）");
                return TaskOutcome::Cancelled;
            }
            Err(oneshot::error::TryRecvError::Empty) => {}
        }

        // Session gone (tab closed out from under us) — treat as cancelled.
        let Some(bell) = pty.bell_count(tab_id) else {
            log::info!("watch {tab_id}: 結案 Cancelled（分頁不見了）");
            return TaskOutcome::Cancelled;
        };
        let marker = pty.marker_count(tab_id).unwrap_or(0);
        let waiting = waiting_for_quota();
        if waiting {
            baselines.bell = bell;
        }
        if holding_marker() {
            baselines.marker = marker;
        }
        let took_over = mode == WatchMode::Auto && user_took_over();
        if took_over {
            // 接手前後的 bell／標記都吸收掉，之後也不能拿來當完成。
            baselines.bell = bell;
            baselines.marker = marker;
        }

        // 診斷：狀態變了才記一行（吸收基準之後的值，才看得出為什麼沒結案）。
        let snapshot = WatchSnapshot {
            marker,
            base_marker: baselines.marker,
            bell,
            base_bell: baselines.bell,
            waiting,
            holding: holding_marker(),
            took_over,
        };
        if last_snapshot.as_ref() != Some(&snapshot) {
            log::info!("{}", snapshot.line(tab_id));
            last_snapshot = Some(snapshot);
        }

        // 2. reply signal — Auto mode only (see WatchMode::Interactive's doc).
        if mode == WatchMode::Auto && (marker > baselines.marker || bell > baselines.bell) {
            log::info!(
                "watch {tab_id}: 結案 Success（{}）",
                if marker > baselines.marker { "完成標記" } else { "bell" }
            );
            return TaskOutcome::Success;
        }

        // 3/4. process exited *since we started watching* (a pre-existing exit
        // code — e.g. Windows' injected prompt emits OSC133 D;0 on the very
        // first draw — must not count as this task finishing). Both modes,
        // this is a hard signal either way.
        let current_exit = pty.last_exit_code(tab_id);
        if current_exit != exit_baseline {
            if let Some(code) = current_exit {
                if code != 0 {
                    log::info!("watch {tab_id}: 結案 Failed（離開碼 {code}）");
                    return TaskOutcome::Failed(format!("claude 以 exit code {code} 結束"));
                }
                log::info!("watch {tab_id}: 結案 Success（離開碼 0）");
                return TaskOutcome::Success;
            }
        }

        // 5. stuck — Auto mode only.
        let ran_ms = start.elapsed().as_millis() as u64;
        let quiet_ms = pty.ms_since_output(tab_id).unwrap_or(0);
        if mode == WatchMode::Auto && !waiting && !took_over && ran_ms >= thresholds.min_run_ms && quiet_ms >= thresholds.quiet_stuck_ms {
            log::info!("watch {tab_id}: 結案 Failed（疑似卡住，安靜 {quiet_ms} ms）");
            return TaskOutcome::Failed(stuck_message(thresholds.quiet_stuck_ms));
        }

        tokio::time::sleep(Duration::from_millis(thresholds.poll_ms)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 診斷紀錄要能一眼看出為什麼沒結案：標記數／基準、bell、三個旗標都在同一行。
    #[test]
    fn the_diagnostic_line_shows_counts_baselines_and_flags() {
        let snap = WatchSnapshot {
            marker: 2,
            base_marker: 1,
            bell: 0,
            base_bell: 0,
            waiting: true,
            holding: false,
            took_over: true,
        };
        assert_eq!(
            snap.line("tab-1"),
            "watch tab-1: marker=2/1 bell=0/0 waiting=true holding=false took_over=true"
        );
    }

    #[test]
    fn the_stuck_message_states_the_configured_timeout() {
        assert_eq!(stuck_message(1_200_000), "疑似卡住（20 分鐘無輸出）");
        assert_eq!(stuck_message(120_000), "疑似卡住（2 分鐘無輸出）");
        assert_eq!(stuck_message(90_000), "疑似卡住（90 秒無輸出）");
    }
    use crate::pty::PtyManager;
    use crate::pty::session::done_marker;
    use portable_pty::PtySize;
    use std::time::Duration;

    fn size() -> PtySize {
        PtySize { rows: 24, cols: 200, pixel_width: 0, pixel_height: 0 }
    }

    fn test_thresholds() -> Thresholds {
        Thresholds { quiet_stuck_ms: 60_000, poll_ms: 50, min_run_ms: 0 }
    }

    /// 跑一個無關痛癢的指令，等到 shell 回報 OSC133 的離開碼 0 為止。
    ///
    /// 為什麼需要這個：`watch()` 只把「離開碼跟開始監看那一刻**不同**」
    /// 當成任務結束的訊號。session 剛開起來時離開碼是 `None`，所以之後
    /// 任何一次 `D;0`（shell 啟動流程自己送的）都會變成 `None → Some(0)`
    /// 的變化，被當成「任務剛完成」而立刻回 Success。
    ///
    /// 這三個測試在 Linux 與 macOS 的 CI 上長期紅就是這樣來的，實際訊息
    /// 是 `expected Failed(stuck), got Success`；Interactive 模式忽略
    /// marker/bell/卡住逾時，唯一能回 Success 的路徑就只剩離開碼。本機
    /// 量過：macOS + zsh 在 4 秒內完全沒出現離開碼，所以本機看不到這個
    /// 問題——CI 的 shell 環境不同才會踩到。
    ///
    /// 先把離開碼推成 `Some(0)` 之後，後續任何 `D;0` 都是同一個值、不再
    /// 構成「變化」，這個賽跑就消失了。這不是猜的做法——
    /// `a_stale_exit_code_from_before_watch_does_not_count_as_completion`
    /// 本來就是這樣寫的，而它在 CI 上一直是綠的。
    ///
    /// 正式流程不受影響：`watch()` 只在 `dispatch::spawn_and_run` 的
    /// `wait_until_settled` 之後才被呼叫，那時 `claude` 早就跑起來了。
    async fn settle_exit_code(pty: &PtyManager, tab: &str) {
        pty.write(tab, b"true\n").unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while pty.last_exit_code(tab) != Some(0) {
            assert!(tokio::time::Instant::now() < deadline, "shell 一直沒有送出 OSC133 D;0");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        // 讓 `true` 的輸出安靜下來，後面依賴「安靜多久」的判斷才不會
        // 從一個剛有輸出的狀態起算。
        while pty.ms_since_output(tab).unwrap_or(0) < 300 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// CI 上那三個失敗的**可在本機重現**的版本。
    ///
    /// session 剛開起來時離開碼是 `None`，所以之後 shell 送出的任何
    /// `D;0` 都構成 `None → Some(0)` 的變化，被 `watch()` 當成任務完成。
    /// 本機的 zsh 不會在啟動時送 `D;0`（實際量過，4 秒內都是 None），
    /// 所以本機看不到——只能像這裡一樣手動製造：在 `watch()` 已經在跑
    /// 的時候讓 shell 完成一個指令。
    ///
    /// 先用 `settle_exit_code` 把離開碼推成 `Some(0)` 之後，後來這個
    /// `D;0` 是同一個值、不構成變化，`watch()` 必須繼續跑。
    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn a_repeated_exit_code_during_the_watch_is_not_completion() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;

        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let watch_fut = watch(
            &pty,
            &tab,
            rx,
            baselines_now(&pty, &tab),
            test_thresholds(),
            WatchMode::Interactive,
        );
        tokio::pin!(watch_fut);

        // watch 已經在跑了，現在讓 shell 再完成一個指令 → 又一次 D;0。
        // 這就是 CI 上那個「shell 啟動流程自己送出 D;0」的等價情境。
        pty.write(&tab, b"true\n").unwrap();

        let still_running =
            tokio::time::timeout(Duration::from_millis(1_500), &mut watch_fut).await.is_err();
        assert!(still_running, "重複出現的離開碼 0 被誤判成任務完成");

        tx.send(WatchControl::Cancel).unwrap();
        let outcome = watch_fut.await;
        assert!(matches!(outcome, TaskOutcome::Cancelled), "{outcome:?}");
    }

    /// shell 就緒當下的 bell/marker 計數。正式流程也是這樣做的
    /// （`dispatch` 在寫入提示詞之後才抓 baseline），用
    /// `Baselines::default()` 的零值等於把 shell 啟動時可能發出的
    /// bell 也算成「這次任務的回覆」。
    fn baselines_now(pty: &PtyManager, tab: &str) -> Baselines {
        Baselines {
            bell: pty.bell_count(tab).unwrap_or(0),
            marker: pty.marker_count(tab).unwrap_or(0),
        }
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn marker_in_output_yields_success() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        let (_tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let marker = done_marker(&tab);
        pty.write(&tab, format!("printf '%s\\n' '{marker}'\n").as_bytes()).unwrap();

        let outcome = watch(&pty, &tab, rx, Baselines::default(), test_thresholds(), WatchMode::Auto).await;
        assert!(matches!(outcome, TaskOutcome::Success), "{outcome:?}");
    }

    /// 等決策（`ask_human` 還沒回答）時印的完成標記不算結案；答完之後再印的才算。
    #[tokio::test]
    async fn a_marker_printed_while_held_does_not_finish_the_card() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;
        let (_tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let marker = done_marker(&tab);
        let base = baselines_now(&pty, &tab);
        let holding = std::sync::atomic::AtomicBool::new(true);
        let released_at = parking_lot::Mutex::new(None::<std::time::Instant>);
        let driver = async {
            pty.write(&tab, format!("printf '%s\\n' '{marker}'\n").as_bytes()).unwrap();
            // 等標記真的出現在輸出裡（被看到、但不該結案）。
            for _ in 0..100 {
                if pty.marker_count(&tab).unwrap_or(0) > base.marker {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(pty.marker_count(&tab).unwrap_or(0) > base.marker, "標記沒有出現，測試本身無效");
            tokio::time::sleep(Duration::from_millis(300)).await;
            *released_at.lock() = Some(std::time::Instant::now());
            holding.store(false, std::sync::atomic::Ordering::SeqCst);
            pty.write(&tab, format!("printf '%s\\n' '{marker}'\n").as_bytes()).unwrap();
        };
        let not_waiting = || false;
        let held = || holding.load(std::sync::atomic::Ordering::SeqCst);
        let watched = async {
            let o = watch_with_quota(&pty, &tab, rx, base, test_thresholds(), WatchMode::Auto, &not_waiting, &held, &|| false).await;
            (o, std::time::Instant::now())
        };
        let ((outcome, finished_at), _) = tokio::join!(watched, driver);
        assert!(matches!(outcome, TaskOutcome::Success), "{outcome:?}");
        let released = released_at.lock().expect("driver 沒跑完");
        assert!(finished_at >= released, "等決策時印的標記不能結案");
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn nonzero_exit_yields_failed() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        let (_tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        // 跟 interactive_mode_still_fails_on_nonzero_exit 同一個離開碼賽跑
        // （見那邊的註解）：Auto 模式一樣是靠離開碼判斷失敗，一樣會被 shell
        // 自己啟動時送的第一個 D;0 搶先誤判成 Success。
        settle_exit_code(&pty, &tab).await;
        pty.write(&tab, b"sh -c 'exit 3'\n").unwrap();

        let outcome =
            watch(&pty, &tab, rx, baselines_now(&pty, &tab), test_thresholds(), WatchMode::Auto).await;
        match outcome {
            TaskOutcome::Failed(msg) => assert!(msg.contains('3'), "{msg}"),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[tokio::test]
    #[cfg_attr(
        windows,
        ignore = "PowerShell shell-integration writes OSC133 D;0 on its very first \
                  prompt unconditionally (no __aiterm_cmd_running guard, unlike the \
                  zsh/bash hooks), so last_exit_code is Some(0) at startup and watch \
                  returns Success before the stuck threshold — real-ConPTY quirk, \
                  tracked separately"
    )]
    async fn silence_past_the_threshold_yields_failed_stuck() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;
        let (_tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let thresholds = Thresholds { quiet_stuck_ms: 300, poll_ms: 50, min_run_ms: 200 };
        let outcome =
            watch(&pty, &tab, rx, baselines_now(&pty, &tab), thresholds, WatchMode::Auto).await;
        match outcome {
            TaskOutcome::Failed(msg) => assert!(msg.contains("卡住"), "{msg}"),
            other => panic!("expected Failed(stuck), got {other:?}"),
        }
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn a_stale_exit_code_from_before_watch_does_not_count_as_completion() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        pty.write(&tab, b"true\n").unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if pty.last_exit_code(&tab) == Some(0) { break; }
            assert!(tokio::time::Instant::now() < deadline, "shell never emitted D;0");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (_tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let thresholds = Thresholds { quiet_stuck_ms: 300, poll_ms: 50, min_run_ms: 200 };
        let outcome = watch(&pty, &tab, rx, Baselines::default(), thresholds, WatchMode::Auto).await;
        match outcome {
            TaskOutcome::Failed(msg) => assert!(msg.contains("卡住"), "{msg}"),
            other => panic!("stale Some(0) must not yield {other:?}"),
        }
    }

    #[tokio::test]
    async fn cancel_signal_yields_cancelled() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        tx.send(WatchControl::Cancel).unwrap();
        let outcome = watch(&pty, &tab, rx, Baselines::default(), test_thresholds(), WatchMode::Auto).await;
        assert!(matches!(outcome, TaskOutcome::Cancelled), "{outcome:?}");
    }

    #[tokio::test]
    async fn mark_done_control_signal_yields_success() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        tx.send(WatchControl::MarkDone).unwrap();
        let outcome = watch(&pty, &tab, rx, Baselines::default(), test_thresholds(), WatchMode::Auto).await;
        assert!(matches!(outcome, TaskOutcome::Success), "{outcome:?}");
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn interactive_mode_still_fails_on_nonzero_exit() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        let (_tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        // 跟 3de8ea4b 修掉的另外三個測試同一個賽跑，這個測試當時漏改：
        // session 剛開起來離開碼是 None，shell 啟動流程自己送的第一個
        // D;0（None → Some(0)）會被 watch() 當成「任務剛完成」直接回
        // Success，`exit 3` 真正的 D;3 根本還沒送到就已經回傳了——CI 上
        // 的 shell 環境才會踩到，本機重現不出來。settle_exit_code 先把
        // 離開碼推成 Some(0)，讓後續的 D;3 變成真正的「變化」。
        settle_exit_code(&pty, &tab).await;
        pty.write(&tab, b"sh -c 'exit 3'\n").unwrap();
        let outcome =
            watch(&pty, &tab, rx, baselines_now(&pty, &tab), test_thresholds(), WatchMode::Interactive).await;
        match outcome {
            TaskOutcome::Failed(msg) => assert!(msg.contains('3'), "{msg}"),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    // Proves the marker/bell signal is genuinely ignored in Interactive
    // mode — not by waiting a fixed duration and assuming (a coincidence-
    // based test would pass just as well against broken code that merely
    // runs slowly), but by racing watch() against a real timeout: if it's
    // STILL RUNNING after a window well past what Auto mode would need to
    // return, that's a real, observed fact about the future's state, not a
    // guess. Then proves the loop is genuinely alive (not just slow) by
    // cancelling it and checking it reacts.
    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn interactive_mode_does_not_treat_a_marker_as_completion() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let marker = done_marker(&tab);
        // `&& sleep 2` keeps the shell mid-command (so OSC133 D — the hard
        // exit signal, intentionally still active in Interactive mode —
        // does not fire within this test's observation window and get
        // confused for what's actually being tested here: that the marker
        // itself is ignored). The Cancel sent below aborts watch() long
        // before the sleep would complete.
        // shell 就緒之後才寫，否則指令會在 shell 還沒接手時被丟掉，
        // 這個測試就變成在測一個空的 session。
        settle_exit_code(&pty, &tab).await;
        let baselines = baselines_now(&pty, &tab);
        pty.write(&tab, format!("printf '%s\\n' '{marker}' && sleep 2\n").as_bytes()).unwrap();

        let watch_fut = watch(&pty, &tab, rx, baselines, test_thresholds(), WatchMode::Interactive);
        tokio::pin!(watch_fut);

        let still_running = tokio::time::timeout(Duration::from_millis(500), &mut watch_fut).await.is_err();
        assert!(still_running, "watch() returned early in Interactive mode — marker signal was not ignored");

        tx.send(WatchControl::Cancel).unwrap();
        let outcome = watch_fut.await;
        assert!(matches!(outcome, TaskOutcome::Cancelled), "{outcome:?}");
    }

    // Same non-coincidental-timeout technique as the marker test above, for
    // the 120s-stuck signal.
    #[tokio::test]
    async fn interactive_mode_does_not_time_out_on_silence() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        // Never write anything — session silent from the start.
        settle_exit_code(&pty, &tab).await;
        let thresholds = Thresholds { quiet_stuck_ms: 200, poll_ms: 50, min_run_ms: 100 };

        let watch_fut =
            watch(&pty, &tab, rx, baselines_now(&pty, &tab), thresholds, WatchMode::Interactive);
        tokio::pin!(watch_fut);

        let still_running = tokio::time::timeout(Duration::from_millis(600), &mut watch_fut).await.is_err();
        assert!(still_running, "watch() returned early in Interactive mode — stuck-timeout signal was not ignored");

        tx.send(WatchControl::Cancel).unwrap();
        let outcome = watch_fut.await;
        assert!(matches!(outcome, TaskOutcome::Cancelled), "{outcome:?}");
    }

    /// 等待額度期間的 bell 不算完成，而且解除等待之後也不能拿它當完成——
    /// 否則續跑那一刻就被判成功、半成品被 commit。
    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn a_bell_while_waiting_for_quota_is_not_completion_even_after_the_wait_ends() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;
        let waiting = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let w = waiting.clone();
        let is_waiting = move || w.load(std::sync::atomic::Ordering::SeqCst);
        let base = baselines_now(&pty, &tab);

        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let watch_fut = watch_with_quota(&pty, &tab, rx, base, test_thresholds(), WatchMode::Auto, &is_waiting, &|| false, &|| false);
        tokio::pin!(watch_fut);

        pty.write(&tab, b"printf '\\a'\n").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(1_500), &mut watch_fut).await.is_err(),
            "等待額度時的 bell 被當成完成"
        );
        assert!(pty.bell_count(&tab).unwrap_or(0) > base.bell, "測試前提：bell 真的有送出");
        waiting.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(
            tokio::time::timeout(Duration::from_millis(800), &mut watch_fut).await.is_err(),
            "解除等待後，等待期間的舊 bell 被當成完成"
        );
        tx.send(WatchControl::Cancel).unwrap();
        assert!(matches!(watch_fut.await, TaskOutcome::Cancelled));
    }

    /// 等額度可能要好幾個小時，期間完全沒有輸出，不能被判「卡住」。
    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn silence_while_waiting_for_quota_is_not_stuck() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;
        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let thresholds = Thresholds { quiet_stuck_ms: 200, poll_ms: 50, min_run_ms: 100 };
        let watch_fut = watch_with_quota(&pty, &tab, rx, baselines_now(&pty, &tab), thresholds, WatchMode::Auto, &|| true, &|| false, &|| false);
        tokio::pin!(watch_fut);
        assert!(
            tokio::time::timeout(Duration::from_millis(1_000), &mut watch_fut).await.is_err(),
            "等待額度時的安靜被判成卡住"
        );
        tx.send(WatchControl::Cancel).unwrap();
        assert!(matches!(watch_fut.await, TaskOutcome::Cancelled));
    }

    /// 使用者在分頁裡接手對話：bell（每回完一輪就響）不再算完成，已經發生的也不能事後算數。
    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn once_the_user_takes_over_a_bell_is_not_completion() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;
        let took_over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let t = took_over.clone();
        let user_took_over = move || t.load(std::sync::atomic::Ordering::SeqCst);
        let base = baselines_now(&pty, &tab);

        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let watch_fut = watch_with_quota(&pty, &tab, rx, base, test_thresholds(), WatchMode::Auto, &|| false, &|| false, &user_took_over);
        tokio::pin!(watch_fut);

        // 使用者先接手，之後 Claude 回完一輪（bell）。
        took_over.store(true, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(150)).await;
        pty.write(&tab, b"printf '\\a'\n").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(1_500), &mut watch_fut).await.is_err(),
            "使用者接手後，bell 被當成完成"
        );
        assert!(pty.bell_count(&tab).unwrap_or(0) > base.bell, "測試前提：bell 真的有送出");
        tx.send(WatchControl::Cancel).unwrap();
        assert!(matches!(watch_fut.await, TaskOutcome::Cancelled));
    }

    /// 使用者接手後想一陣子沒動，不能被判「疑似卡住」。
    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn silence_after_the_user_took_over_is_not_stuck() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;
        let (tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let thresholds = Thresholds { quiet_stuck_ms: 200, poll_ms: 50, min_run_ms: 100 };
        let watch_fut = watch_with_quota(&pty, &tab, rx, baselines_now(&pty, &tab), thresholds, WatchMode::Auto, &|| false, &|| false, &|| true);
        tokio::pin!(watch_fut);
        assert!(
            tokio::time::timeout(Duration::from_millis(1_000), &mut watch_fut).await.is_err(),
            "使用者接手後的安靜被判成卡住"
        );
        tx.send(WatchControl::Cancel).unwrap();
        assert!(matches!(watch_fut.await, TaskOutcome::Cancelled));
    }

    /// 接手不影響硬訊號：Claude 行程以失敗離開，照常結案（用非 0 離開碼：0→0 本來就看不出變化）。
    #[tokio::test]
    #[cfg_attr(windows, ignore = "real-ConPTY test, broken on Windows CI — tracked separately")]
    async fn a_failing_exit_still_finishes_a_card_the_user_took_over() {
        let pty = PtyManager::new();
        let tab = pty.create_with_callback(size(), |_| {}).unwrap();
        settle_exit_code(&pty, &tab).await;
        let (_tx, rx) = tokio::sync::oneshot::channel::<WatchControl>();
        let base = baselines_now(&pty, &tab);
        let watch_fut = watch_with_quota(&pty, &tab, rx, base, test_thresholds(), WatchMode::Auto, &|| false, &|| false, &|| true);
        tokio::pin!(watch_fut);
        pty.write(&tab, b"false\n").unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), &mut watch_fut).await.expect("離開碼要結案");
        assert!(matches!(outcome, TaskOutcome::Failed(_)), "{outcome:?}");
    }
}
