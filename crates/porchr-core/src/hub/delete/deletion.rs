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
    /// 휴지통 일(되살리기·비우기)을 하나씩
    trash_lock: std::sync::Mutex<()>,
}

impl Deletion {
    pub(crate) fn new(trash: PathBuf) -> Self {
        Self { slots: Semaphore::new(DELETE_CLOSE_AT_ONCE), trash, trash_lock: std::sync::Mutex::new(()) }
    }

    /// 에이전트를 멈추고 닫는 자리 하나 (돌려받은 것을 쥔 동안). 자리가 날 때까지 기다린다
    pub(crate) async fn slot(&self) -> Option<SemaphorePermit<'_>> {
        self.slots.acquire().await.ok()
    }

    /// 휴지통 일(되살리기·비우기)은 하나씩 (잠금 차례는 `hub.rs` 머리 주석 1번: 쥔 채 세션 목록을 잡는다)
    pub(crate) fn trash_one(&self) -> std::sync::MutexGuard<'_, ()> {
        self.trash_lock.lock().unwrap_or_else(|e| e.into_inner())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_trash_name_gets_the_time() {
        let dirs = crate::testdir::TestDirs::new("porchr-deletion");
        let trash = dirs.dir();
        let d = Deletion::new(trash.clone());
        assert_eq!(d.trash_dest("s1"), trash.join("s1"));
        std::fs::create_dir_all(trash.join("s1")).unwrap();
        let other = d.trash_dest("s1");
        let name = other.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("s1-") && name["s1-".len()..].parse::<u64>().is_ok(), "{name}");
        assert_eq!(other.parent(), Some(trash.as_path()));
    }
}
