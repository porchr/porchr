//! 수명 서브시스템의 상태: porchr-ui가 띄운 코어인가, 붙은 porchr-ui 연결 수, drain 중인가. 잠금은 끝 잠금 (쥔 채 아무것도 잡지 않는다,
//! 차례 전체는 `hub.rs` 머리 주석)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tokio::sync::futures::Notified;
use tokio::sync::Notify;

#[derive(Default)]
pub(crate) struct Lifecycle {
    /// porchr-ui가 띄운 코어 (`porchr daemon --started-by porchr-ui`). 사용자가 띄운 코어는 `[core] on_ui_quit`을 따르지 않는다
    started_by_ui: AtomicBool,
    inner: Mutex<Inner>,
    /// 수명 감시를 깨운다 (drain을 시작했다)
    wake: Notify,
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
}
