//! 코어 수명 (porchr#58·#59): porchr-ui 연결 세기, 마지막 porchr-ui가 닫힐 때(`[core] on_ui_quit`), drain, 턴이 도는 동안 잠자기 막기.
//! 상태는 수명 서브시스템 [`Lifecycle`]
//!
//! - porchr-ui가 띄운 코어(`porchr daemon --started-by porchr-ui`)에서만 `on_ui_quit`을 따른다. 사용자가 띄운 코어는 그대로 둔다
//! - drain: 마지막 porchr-ui 연결이 닫히면 시작한다 (`stop`이어도: porchr-ui가 `core.shutdown`을 부르기 전에 끊겼다). 하던 일 = 사용자의
//!   답을 기다리지 않는 도는 턴, 에이전트가 남긴 백그라운드 작업(코어가 꺼지면 같이 끝난다: 끝나지 않는 작업이면 코어가 남는다), 다음 단계를
//!   띄우는 중인 흐름 넘기기. 우편함 글·승인한 흐름 넘기기는 턴 끝에서 바로 전하고 띄우므로 그 사이를
//!   [`DRAIN_QUIET`]만큼 조용한지로 본다 (전하지 못해 남은 글·넘기기는 다음 코어가 뜰 때 마저 한다). 사용자의 답을 기다리는 턴과 사용량
//!   한도가 풀리길 기다리는 세션은 기다리지 않는다 (코어가 꺼지며 멈춘다). 그사이 porchr-ui가 붙으면 그만둔다
//! - 잠자기 막기: 턴이 도는 세션(사용자의 답을 기다리는 턴도: 같은 턴의 다른 하위 에이전트는 돈다)이 하나라도 있으면 쥔다 ([`crate::awake`])

use super::Hub;
use crate::awake::Awake;
use crate::config;
use porchr_proto::rpc::{OnUiQuitResult, UiQuitAction};
use porchr_proto::SessionState;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;

mod state;
pub(crate) use state::Lifecycle;

/// drain: 하던 일이 없는 채로 이만큼 지나면 코어를 끈다 (턴 끝 → 우편함 글·흐름의 다음 단계로 새 턴이 열리는 사이를 넘기지 않게)
pub const DRAIN_QUIET: Duration = Duration::from_secs(2);
/// 수명 감시가 깨어 보는 간격 (설정을 다시 읽는다)
const WATCH_EVERY: Duration = Duration::from_secs(1);

/// 지금 도는 일
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Work {
    /// 도는 턴 (사용자의 답을 기다리는 턴도)
    pub turns: u32,
    /// 그 가운데 사용자의 답을 기다리는 턴
    pub waiting: u32,
    /// 백그라운드 작업 (턴이 끝난 세션의 것도)
    pub background: u32,
    /// drain이 기다릴 일이 있다
    pub busy: bool,
}

/// porchr-ui 연결 하나 (그 연결이 `core.hello`를 porchr-ui 이름으로 했다). 버리면 떨어진 것으로 센다
pub struct UiConn(Arc<Hub>);

impl UiConn {
    pub fn new(hub: Arc<Hub>) -> Self {
        hub.ui_attached();
        Self(hub)
    }
}

impl Drop for UiConn {
    fn drop(&mut self) {
        self.0.ui_detached();
    }
}

impl Hub {
    /// porchr-ui가 띄운 코어다 (데몬이 뜰 때)
    pub fn set_started_by_ui(&self) {
        self.lifecycle.set_started_by_ui();
    }

    fn ui_attached(&self) {
        if self.lifecycle.attach() {
            plog!("{}", t!("hub.drain_cancelled"));
        }
    }

    /// porchr-ui 연결이 떨어졌다: 마지막이고 porchr-ui가 띄운 코어면 `[core] on_ui_quit`대로 (읽지 못하면 기본 drain)
    fn ui_detached(&self) {
        if !self.lifecycle.detach() || !self.lifecycle.started_by_ui() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        match config::load(&self.paths.config).unwrap_or_default().core.on_ui_quit() {
            config::OnUiQuit::Keep => plog!("{}", t!("hub.ui_quit_keep")),
            config::OnUiQuit::Drain | config::OnUiQuit::Stop => {
                if self.lifecycle.start_drain() {
                    let w = self.work();
                    plog!("{}", t!("hub.drain_started", turns = w.turns, background = w.background, waiting = w.waiting));
                }
            }
        }
    }

    /// `core.on_ui_quit`: 부른 연결이 porchr-ui(`caller_is_ui`)면 그것이 닫힐 때 할 일, 아니면(CLI `porchr status`) 마지막 porchr-ui가 닫힐 때 할 일
    pub fn on_ui_quit(&self, caller_is_ui: bool) -> OnUiQuitResult {
        let w = self.work();
        let ui = self.lifecycle.ui_clients();
        let others = if caller_is_ui { ui.saturating_sub(1) } else { 0 };
        let started_by_ui = self.lifecycle.started_by_ui();
        let action = if !started_by_ui || others > 0 {
            UiQuitAction::Unaffected
        } else {
            config::load(&self.paths.config).unwrap_or_default().core.on_ui_quit().action()
        };
        OnUiQuitResult { action, turns: w.turns, waiting: w.waiting, background: w.background, busy: w.busy, started_by_ui, ui_clients: ui, draining: self.lifecycle.draining() }
    }

    /// 지금 도는 일 (지우는 중인 세션은 빼고)
    pub(crate) fn work(&self) -> Work {
        let mut w = Work::default();
        let mut running = false;
        for s in self.live_sessions() {
            w.background += s.background_tasks();
            let st = s.state();
            if !st.in_turn() {
                continue;
            }
            w.turns += 1;
            // 되감기 답을 기다리는 세션은 턴이 이미 끝났다 (사용자의 답을 기다린다)
            if st == SessionState::AwaitingPermission || s.turn_end_held() {
                w.waiting += 1;
            } else {
                running = true;
            }
        }
        w.busy = running || w.background > 0 || self.flow.starting_any();
        w
    }

    /// 수명 감시: 1초마다·세션이 바뀔 때·drain을 시작할 때 깨어 잠자기 막기를 맞추고, drain 중이면 하던 일이 [`DRAIN_QUIET`]만큼 없을 때
    /// 코어를 끈다 (`shutdown`). 코어를 끄기 시작하면 잠자기 막기를 놓고 끝난다
    pub fn spawn_lifecycle_watch(self: &Arc<Self>) {
        let hub = Arc::downgrade(self);
        let mut changes = self.changes_tx.subscribe();
        tokio::spawn(async move {
            let mut awake = Awake::default();
            let mut tick = tokio::time::interval(WATCH_EVERY);
            let mut prevent = true;
            let mut quiet_since: Option<Instant> = None;
            loop {
                let mut read_config = false;
                {
                    let Some(h) = hub.upgrade() else { return };
                    tokio::select! {
                        _ = tick.tick() => read_config = true,
                        r = changes.recv() => if matches!(r, Err(RecvError::Closed)) { return },
                        _ = h.lifecycle.woken() => {}
                    }
                }
                let Some(h) = hub.upgrade() else { return };
                if h.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                if read_config {
                    prevent = config::load(&h.paths.config).map(|c| c.core.prevent_idle_sleep()).unwrap_or(true);
                }
                let w = h.work();
                match awake.set(prevent && w.turns > 0) {
                    Some(Ok(true)) => plog!("{}", t!("hub.awake_on", turns = w.turns)),
                    Some(Ok(false)) => plog!("{}", t!("hub.awake_off")),
                    Some(Err(e)) => plog!("{}", t!("hub.awake_failed", error = e)),
                    None => {}
                }
                if !h.lifecycle.draining() || w.busy {
                    quiet_since = None;
                    continue;
                }
                let since = *quiet_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= DRAIN_QUIET {
                    plog!("{}", t!("hub.drain_done", waiting = w.waiting));
                    h.shutdown.notify_one();
                    return;
                }
            }
        });
    }
}
