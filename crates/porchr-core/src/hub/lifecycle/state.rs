//! 수명 서브시스템의 상태: porchr-ui가 띄운 코어인가, 붙은 porchr-ui 연결 수, drain 중인가. 잠금은 끝 잠금 (쥔 채 아무것도 잡지 않는다,
//! 차례 전체는 `hub.rs` 머리 주석)

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 끝난 `session.wait`를 기다림으로 더 치는 때 ([`Lifecycle::waits`])
pub(crate) const WAIT_GRACE: Duration = Duration::from_secs(1);
use tokio::sync::futures::Notified;
use tokio::sync::Notify;

/// 도는 `session.wait` 하나: (기다리는 세션, 기다리는 세션들, 끝난 때)
type Wait = (String, Vec<String>, Option<Instant>);

#[derive(Default)]
pub(crate) struct Lifecycle {
    /// porchr-ui가 띄운 코어 (`porchr daemon --started-by porchr-ui`). 사용자가 띄운 코어는 `[core] on_ui_quit`을 따르지 않는다
    started_by_ui: AtomicBool,
    inner: Mutex<Inner>,
    /// 수명 감시를 깨운다 (drain을 시작했다)
    wake: Notify,
    /// porchr-ui가 한 번이라도 붙었다
    ever_attached: AtomicBool,
    /// 도는 `session.wait`: 번호 → (기다리는 세션, 기다리는 세션들, 끝난 때). drain이 "sub의 답 기다림만 기다리는 main"을 하던 일로 보지
    /// 않게. 끝난 것도 [`WAIT_GRACE`] 동안은 기다림으로 친다 (porchr MCP 서버는 길게 기다릴 때 짧게 나눠 부른다: 그 사이의 틈)
    waits: Mutex<HashMap<u64, Wait>>,
    next_wait: AtomicU64,
    /// `core.shutdown`을 받았다 (곧 꺼진다: 그 뒤 끊기는 porchr-ui로 drain을 시작하지 않는다)
    shutdown_requested: AtomicBool,
}

#[derive(Default)]
struct Inner {
    /// `core.hello`를 porchr-ui 이름으로 한 연결 수
    ui: u32,
    /// 마지막 porchr-ui가 닫혀 하던 일을 마치면 코어를 끄려는 중
    draining: bool,
}

impl Lifecycle {
    pub(crate) fn set_started_by_ui(&self) {
        self.started_by_ui.store(true, Ordering::SeqCst);
    }

    pub(crate) fn started_by_ui(&self) -> bool {
        self.started_by_ui.load(Ordering::SeqCst)
    }

    /// porchr-ui 연결 하나가 붙었다. drain 중이었으면 그만두고 true
    pub(crate) fn attach(&self) -> bool {
        self.ever_attached.store(true, Ordering::SeqCst);
        let mut i = self.inner.lock().unwrap();
        i.ui += 1;
        std::mem::take(&mut i.draining)
    }

    /// porchr-ui 연결 하나가 떨어졌다. 마지막이었으면 true
    pub(crate) fn detach(&self) -> bool {
        let mut i = self.inner.lock().unwrap();
        i.ui = i.ui.saturating_sub(1);
        i.ui == 0
    }

    /// drain을 시작한다: 붙은 porchr-ui가 없고 아직 drain 중이 아닐 때만 (그사이 다시 붙었으면 하지 않는다). 시작했으면 true
    pub(crate) fn start_drain(&self) -> bool {
        let started = {
            let mut i = self.inner.lock().unwrap();
            let start = i.ui == 0 && !i.draining;
            i.draining |= start;
            start
        };
        if started {
            self.wake.notify_one();
        }
        started
    }

    pub(crate) fn ever_attached(&self) -> bool {
        self.ever_attached.load(Ordering::SeqCst)
    }

    pub(crate) fn draining(&self) -> bool {
        self.inner.lock().unwrap().draining
    }

    pub(crate) fn ui_clients(&self) -> u32 {
        self.inner.lock().unwrap().ui
    }

    /// 다음 깨우기 ([`Self::start_drain`])
    pub(crate) fn woken(&self) -> Notified<'_> {
        self.wake.notified()
    }

    /// 세션 `waiter`가 `targets`를 기다리기 시작했다. 돌려준 것을 버리면 끝난 것으로 지운다
    pub(crate) fn note_wait(&self, waiter: &str, targets: Vec<String>) -> WaitNote<'_> {
        let id = self.next_wait.fetch_add(1, Ordering::SeqCst);
        self.waits.lock().unwrap().insert(id, (waiter.to_string(), targets, None));
        WaitNote { l: self, id }
    }

    /// 도는(끝난 지 [`WAIT_GRACE`]가 안 된) `session.wait`마다 기다리는 세션 → 기다리는 세션들 (합친 것)
    pub(crate) fn waits(&self) -> HashMap<String, HashSet<String>> {
        let mut g = self.waits.lock().unwrap();
        g.retain(|_, (_, _, ended)| ended.is_none_or(|t| t.elapsed() < WAIT_GRACE));
        let mut m: HashMap<String, HashSet<String>> = HashMap::new();
        for (waiter, targets, _) in g.values() {
            m.entry(waiter.clone()).or_default().extend(targets.iter().cloned());
        }
        m
    }

    pub(crate) fn note_shutdown(&self) {
        self.shutdown_requested.store(true, Ordering::SeqCst);
    }

    pub(crate) fn shutdown_requested(&self) -> bool {
        self.shutdown_requested.load(Ordering::SeqCst)
    }
}

/// 도는 `session.wait` 하나 ([`Lifecycle::note_wait`])
pub(crate) struct WaitNote<'a> {
    l: &'a Lifecycle,
    id: u64,
}

impl Drop for WaitNote<'_> {
    fn drop(&mut self) {
        if let Some(w) = self.l.waits.lock().unwrap().get_mut(&self.id) {
            w.2 = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_starts_only_without_a_ui_and_stops_when_one_attaches() {
        let l = Lifecycle::default();
        assert!(!l.attach(), "drain 중이 아니었다");
        assert!(!l.start_drain(), "붙은 porchr-ui가 있으면 시작하지 않는다");
        assert!(l.detach(), "마지막이 떨어졌다");
        assert!(l.start_drain() && l.draining());
        assert!(!l.start_drain(), "이미 drain 중");
        assert!(l.attach(), "다시 붙으면 drain을 그만둔다");
        assert!(!l.draining() && l.ui_clients() == 1);
        assert!(!l.attach() && !l.detach(), "둘 가운데 하나만 떨어졌다");
    }

    #[test]
    fn waits_are_listed_until_their_note_is_dropped() {
        let l = Lifecycle::default();
        let a = l.note_wait("m", vec!["s1".into()]);
        let b = l.note_wait("m", vec!["s2".into()]);
        assert_eq!(l.waits()["m"], HashSet::from(["s1".to_string(), "s2".to_string()]));
        drop(a);
        assert_eq!(l.waits()["m"].len(), 2, "끝난 것도 잠깐은 친다 (나눠 부르는 사이)");
        std::thread::sleep(WAIT_GRACE + Duration::from_millis(50));
        assert_eq!(l.waits()["m"], HashSet::from(["s2".to_string()]));
        drop(b);
        std::thread::sleep(WAIT_GRACE + Duration::from_millis(50));
        assert!(l.waits().is_empty());
    }
}
