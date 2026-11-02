//! 코어 로그. 데몬은 표준 에러를 로그 파일(`~/.local/state/porchr/logs/core.log`)로 보낸다.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[macro_export]
macro_rules! plog {
    ($($arg:tt)*) => {
        eprintln!("[porchr {}] {}", $crate::log::now_ms(), format!($($arg)*))
    };
}
