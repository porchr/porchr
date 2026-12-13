//! 조율 서브시스템: 보낸 세션마다의 잦기 제한 기록과 sub 띄우기 차례, 그 잠금. Hub의 우편함 코드(`hub/mailbox.rs`)는 이 struct의 메서드로만
//! 본다·바꾼다. 잠금: 잦기 기록은 짧게 쥐고 쥔 채 다른 잠금을 잡지 않는다. sub 띄우기 차례([`Coordination::one_spawn`])는 상한을 세고
//! 만들어 첫 글을 전하기까지(실패하면 지우기까지) 쥔다: 그동안 세션 목록·부모·새 sub의 잠금을 잡고, 다른 sub 띄우기는 기다린다.
//! 차례 전체는 `hub.rs` 머리 주석

use super::{RATE_MAX, RATE_WINDOW_MS};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

#[derive(Default)]
pub(crate) struct Coordination {
    /// 보낸 세션마다 최근에 보낸 시각 (잦기 제한)
    sends: Mutex<HashMap<String, VecDeque<u64>>>,
    /// sub 띄우기는 하나씩 (같이 도는 sub 상한을 세고 만들기까지)
    spawn_lock: tokio::sync::Mutex<()>,
}

impl Coordination {
    /// 잦기 제한: `from`이 지금(`now`, 밀리초) 더 보낼 수 있나. [`RATE_WINDOW_MS`] 안에 [`RATE_MAX`]개까지 (그보다 오래된 기록은 버린다)
    pub(crate) fn under_rate(&self, from: &str, now: u64) -> bool {
        let mut sends = self.sends.lock().unwrap();
        let q = sends.entry(from.to_string()).or_default();
        while q.front().is_some_and(|&t| now.saturating_sub(t) > RATE_WINDOW_MS) {
            q.pop_front();
        }
        q.len() < RATE_MAX
    }

    /// `from`이 보냈다 (잦기 제한에 센다)
    pub(crate) fn note_send(&self, from: &str, now: u64) {
        self.sends.lock().unwrap().entry(from.to_string()).or_default().push_back(now);
    }

    /// sub 띄우기 차례: 돌려받은 것을 쥔 동안 다른 sub 띄우기는 기다린다
    pub(crate) async fn one_spawn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.spawn_lock.lock().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_counts_sends_in_the_window() {
        let c = Coordination::default();
        for _ in 0..RATE_MAX {
            assert!(c.under_rate("a", 1_000));
            c.note_send("a", 1_000);
        }
        assert!(!c.under_rate("a", 1_000), "창 안에 {RATE_MAX}개");
        assert!(c.under_rate("b", 1_000), "보낸 세션마다 따로");
        assert!(c.under_rate("a", 1_000 + RATE_WINDOW_MS + 1), "창 밖의 기록은 버린다");
    }
}
