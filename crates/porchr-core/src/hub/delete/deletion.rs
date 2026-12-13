//! 지우기 서브시스템: 지우는 세션의 에이전트를 같이 닫는 수와 휴지통 자리. Hub의 지우기 코드(`hub/delete.rs`)는 이 struct의 메서드로만 쓴다

use super::DELETE_CLOSE_AT_ONCE;
use crate::log::now_ms;
use std::path::PathBuf;
use tokio::sync::{Semaphore, SemaphorePermit};

pub(crate) struct Deletion {
    /// 지우는 세션의 에이전트 멈추기·닫기를 같이 하는 수 ([`DELETE_CLOSE_AT_ONCE`])
    slots: Semaphore,
    /// 휴지통 폴더
    trash: PathBuf,
}

impl Deletion {
    pub(crate) fn new(trash: PathBuf) -> Self {
        Self { slots: Semaphore::new(DELETE_CLOSE_AT_ONCE), trash }
    }

    /// 에이전트를 멈추고 닫는 자리 하나 (돌려받은 것을 쥔 동안). 자리가 날 때까지 기다린다
    pub(crate) async fn slot(&self) -> Option<SemaphorePermit<'_>> {
        self.slots.acquire().await.ok()
    }

    /// 세션 폴더를 옮길 곳: 휴지통의 `<id>`, 이미 있으면 `<id>-<밀리초>`
    pub(crate) fn trash_dest(&self, id: &str) -> PathBuf {
        let dest = self.trash.join(id);
        if dest.exists() {
            return self.trash.join(format!("{id}-{}", now_ms()));
        }
        dest
    }
}
