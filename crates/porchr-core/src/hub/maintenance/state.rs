//! 정리 서브시스템: 원본 정리의 멈춤·깨우기와 검색 색인을 따라잡는 중 표시. Hub의 정리 코드(`hub/maintenance.rs`)와 검색 결과가 이 struct의
//! 메서드로만 본다·바꾼다

use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::futures::Notified;
use tokio::sync::Notify;

#[derive(Default)]
pub(crate) struct Maintenance {
    /// 원본 정리를 멈췄다 (코어를 끌 때. 그 뒤로는 정리하지 않는다)
    raw_stop: AtomicBool,
    raw_wake: Notify,
    /// 코어가 시작하며 검색 색인을 따라잡는 중
    search_catching_up: AtomicBool,
}

impl Maintenance {
    /// 원본 정리를 멈춘다 (도는 정리를 깨운다)
    pub(crate) fn stop_raw(&self) {
        self.raw_stop.store(true, Ordering::SeqCst);
        self.raw_wake.notify_one();
    }

    pub(crate) fn raw_stopped(&self) -> bool {
        self.raw_stop.load(Ordering::SeqCst)
    }

    /// 다음 깨우기 ([`Self::stop_raw`])
    pub(crate) fn raw_woken(&self) -> Notified<'_> {
        self.raw_wake.notified()
    }

    pub(crate) fn set_catching_up(&self, on: bool) {
        self.search_catching_up.store(on, Ordering::SeqCst);
    }

    pub(crate) fn catching_up(&self) -> bool {
        self.search_catching_up.load(Ordering::SeqCst)
    }
}
