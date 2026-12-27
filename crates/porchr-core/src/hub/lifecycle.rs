//! 코어 수명 (porchr#58·#59): porchr-ui 연결 세기, 마지막 porchr-ui가 닫힐 때(`[core] on_ui_quit`), drain, 일하는 동안 잠자기 막기.
//! 상태는 수명 서브시스템 [`Lifecycle`]
//!
//! - porchr-ui가 띄운 코어(`porchr daemon --started-by porchr-ui`)에서만 `on_ui_quit`을 따른다. 사용자가 띄운 코어는 그대로 둔다
//! - drain: 마지막 porchr-ui 연결이 닫히면 시작한다 (`stop`이어도: porchr-ui가 `core.shutdown`을 부르기 전에 끊겼다). 하던 일 = 사용자의
//!   답을 기다리지 않는 도는 턴, 에이전트가 남긴 백그라운드 작업(코어가 꺼지면 같이 끝난다: 끝나지 않는 작업이면 코어가 남는다), 다음 단계를
//!   띄우는 중인 흐름 넘기기. 우편함 글·승인한 흐름 넘기기는 턴 끝에서 바로 전하고 띄우므로 그 사이를
//!   [`DRAIN_QUIET`]만큼 조용한지로 본다 (전하지 못해 남은 글·넘기기는 다음 코어가 뜰 때 마저 한다). 사용자의 답을 기다리는 턴과 사용량
//!   한도가 풀리길 기다리는 세션은 기다리지 않는다 (코어가 꺼지며 멈춘다). 그사이 porchr-ui가 붙으면 그만둔다
//! - 잠자기 막기: 턴이 도는 세션(사용자의 답을 기다리는 턴도: 같은 턴의 다른 하위 에이전트는 돈다)이 하나라도 있으면 쥔다. 에이전트가 남긴 백그라운드
//!   작업만 있으면 마지막 턴이 끝난 뒤 `[core] background_awake_hours`까지, 할 일이 없어진 뒤에도 잠깐 ([`crate::awake`])

use super::Hub;
use crate::awake::{self, Awake, Change, Need, Why};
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
/// porchr-ui가 띄운 코어에 이만큼 지나도록 porchr-ui가 한 번도 붙지 않으면(띄운 porchr-ui가 붙기 전에 끝났다) 마지막 porchr-ui가 닫힌 것처럼
/// 한다. 시험은 `PORCHR_TEST_NO_UI_WAIT_MS`
const NO_UI_WAIT: Duration = Duration::from_secs(30);
// 끝난 `session.wait`를 기다림으로 더 치는 때는 drain이 조용함을 보는 때보다 짧아야 한다: 기다림을 막 끝내고 일을 다시 하는 main을 그 사이에 끄지 않게
const _: () = assert!(state::WAIT_GRACE.as_millis() < DRAIN_QUIET.as_millis());

/// [`awake::LINGER`] (시험은 `PORCHR_TEST_AWAKE_LINGER_MS`)
fn awake_linger() -> Duration {
    std::env::var("PORCHR_TEST_AWAKE_LINGER_MS").ok().and_then(|v| v.parse().ok()).map_or(awake::LINGER, Duration::from_millis)
}

fn no_ui_wait() -> Duration {
    std::env::var("PORCHR_TEST_NO_UI_WAIT_MS").ok().and_then(|v| v.parse().ok()).map(Duration::from_millis).unwrap_or(NO_UI_WAIT)
}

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
pub struct UiConn {
    hub: Arc<Hub>,
    /// 화면 청을 보낼 연결 번호 (hub/screen/desk.rs)
    id: u64,
}

impl UiConn {
    /// `tx`: 이 연결에 보낼 줄 (에이전트의 화면 청 `ui.requested`를 이 연결에만 보낸다)
    pub fn new(hub: Arc<Hub>, tx: &tokio::sync::mpsc::Sender<String>) -> Self {
        hub.ui_attached();
        let id = hub.desk.attach(tx.downgrade());
        Self { hub, id }
    }

    pub(super) fn hub(&self) -> &Hub {
        &self.hub
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for UiConn {
    fn drop(&mut self) {
        self.hub.desk.detach(self.id);
        self.hub.ui_detached();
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
    /// `core.shutdown`을 받았다: 곧 꺼진다 (그 뒤 끊기는 porchr-ui로 drain을 시작하지 않는다)
    pub fn note_shutdown(&self) {
        self.lifecycle.note_shutdown();
    }

    /// `session.wait` 하나를 적어 둔다 (drain이 sub의 답 기다림만 기다리는 main을 하던 일로 보지 않게). 버리면 지운다
    pub(crate) fn note_wait(&self, waiter: &str, targets: &[Arc<crate::session::Session>]) -> state::WaitNote<'_> {
        self.lifecycle.note_wait(waiter, targets.iter().map(|t| t.id.clone()).collect())
    }

    fn ui_detached(&self) {
        if self.lifecycle.detach() {
            self.last_ui_gone();
        }
    }

    /// 마지막 porchr-ui가 닫혔다 (또는 porchr-ui가 띄운 코어에 끝내 붙지 않았다): porchr-ui가 띄운 코어면 `[core] on_ui_quit`대로
    fn last_ui_gone(&self) {
        let stopping = self.stopping.load(std::sync::atomic::Ordering::SeqCst) || self.lifecycle.shutdown_requested();
        if !self.lifecycle.started_by_ui() || stopping {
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

    /// 지금 도는 일 (지우는 중인 세션은 빼고). 사용자의 답을 기다리는 턴: 권한 요청·질문을 기다리는 턴, 그리고 `session_wait`로 그런
    /// 세션(이나 쉬는 세션)만 기다리는 턴 (main이 답을 기다리는 sub를 기다린다: 사용자가 답하기 전에는 끝나지 않는다). 되감기·spec 답을
    /// 기다리는 턴(`turn_end_held`)은 에이전트의 답을 몇 초까지 기다리는 것이라 도는 턴이다
    pub(crate) fn work(&self) -> Work {
        let mut w = Work::default();
        let mut running: Vec<String> = vec![];
        let mut bg: std::collections::HashSet<String> = Default::default();
        for s in self.live_sessions() {
            let tasks = s.background_tasks();
            if tasks > 0 {
                bg.insert(s.id.clone());
            }
            w.background += tasks;
            let st = s.state();
            if !st.in_turn() {
                continue;
            }
            w.turns += 1;
            if st == SessionState::AwaitingPermission {
                w.waiting += 1;
            } else {
                running.push(s.id.clone());
            }
        }
        // 막힌 턴: 기다리는 세션들이 모두 하는 일이 없다 (도는데 막히지 않은 턴도, 백그라운드 작업도 없다). 막힘은 막힘을 낳는다 (main이
        // 막힌 세션을 기다린다): 더 늘지 않을 때까지 되풀이한다
        let waits = self.lifecycle.waits();
        let mut blocked: std::collections::HashSet<String> = Default::default();
        loop {
            let doing = |id: &String| -> bool { bg.contains(id) || (running.contains(id) && !blocked.contains(id)) };
            let more: Vec<String> = running
                .iter()
                .filter(|id| !blocked.contains(*id) && waits.get(*id).is_some_and(|targets| !targets.iter().any(|t| t != *id && doing(t))))
                .cloned()
                .collect();
            if more.is_empty() {
                break;
            }
            blocked.extend(more);
        }
        w.waiting += blocked.len() as u32;
        let running_now = running.len() > blocked.len();
        w.busy = running_now || w.background > 0 || self.flow.starting_any();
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
            let mut core = config::CoreConfig::default();
            let mut need = Need::new(awake_linger());
            let mut quiet_since: Option<Instant> = None;
            let (born, mut no_ui_seen) = (Instant::now(), false);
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
                if h.stopping.load(std::sync::atomic::Ordering::SeqCst) || h.lifecycle.shutdown_requested() {
                    return;
                }
                if read_config {
                    // 고치는 중이라 읽지 못하면 마지막으로 읽은 값 그대로
                    if let Ok(c) = config::load(&h.paths.config) {
                        core = c.core;
                    }
                }
                if !no_ui_seen && h.lifecycle.started_by_ui() && !h.lifecycle.ever_attached() && born.elapsed() >= no_ui_wait() {
                    no_ui_seen = true;
                    plog!("{}", t!("hub.no_ui_attached", secs = no_ui_wait().as_secs()));
                    h.last_ui_gone();
                }
                let w = h.work();
                let why = need.check(Instant::now(), w.turns, w.background, core.background_awake());
                match awake.set(why.filter(|_| core.prevent_idle_sleep())) {
                    Some(Change::On { why, partial }) => {
                        match why {
                            Why::Turn => plog!("{}", t!("hub.awake_on", turns = w.turns)),
                            Why::Background => plog!("{}", t!("hub.awake_background", tasks = w.background)),
                        }
                        if let Some(e) = partial {
                            plog!("{}", t!("hub.awake_partial", error = e));
                        }
                    }
                    Some(Change::Off) if w.background > 0 && core.prevent_idle_sleep() => plog!("{}", t!("hub.awake_limit", tasks = w.background)),
                    Some(Change::Off) => plog!("{}", t!("hub.awake_off")),
                    Some(Change::Failed(e)) => plog!("{}", t!("hub.awake_failed", error = e)),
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
