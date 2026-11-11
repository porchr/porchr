//! 코어 로그. 데몬은 표준 에러를 로그 파일(`~/.local/state/porchr/logs/core.log`)로 보낸다 (손으로 `porchr daemon`을 띄우면 그 터미널).
//!
//! 데몬은 [`use_background_writer`]로 줄을 뒤 스레드에 넘긴다 (로드맵 9c): 표준 에러가 터미널이면 그 터미널이 받지 않을 때
//! (tmux 패인에서 Ctrl+S, 멈춘 터미널 등) `eprintln!`이 막히고, 기록을 남기던 스레드가 쥔 잠금째 코어가 멈춘다.
//! 뒤 스레드가 막혀 줄이 쌓이면 새 줄은 버리고 센다. 버린 수는 그다음에 넘기는 줄과 같이, 버린 자리에 한 줄로 남긴다 (끝낼 때
//! 남은 수도). panic 글도 같은 길로 간다 (기본 hook은 그 자리에서 써서 잠금을 쥔 채 막힐 수 있다, 검토 R1)

use std::io::Write;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[macro_export]
macro_rules! plog {
    ($($arg:tt)*) => {
        $crate::log::emit(format!("[porchr {}] {}", $crate::log::now_ms(), format!($($arg)*)))
    };
}

/// 뒤 스레드가 쓰는 기록. 쓰는 곳이 막혀도 [`Logger::line`]은 막히지 않는다
pub struct Logger {
    /// (줄, 그 줄 앞에서 버린 수). 줄이 없으면 버린 수만 알린다 (끝낼 때)
    tx: SyncSender<(Option<String>, u64)>,
    /// 넘겼지만 아직 쓰지 않은 것
    queued: Arc<AtomicUsize>,
    /// 쌓여서 버렸고 아직 알리지 않은 수
    dropped: AtomicU64,
}

impl Logger {
    /// `out`에 쓰는 스레드를 띄운다. 쓰지 못한 줄이 `capacity`개 쌓이면 그 뒤 줄은 버린다
    pub fn spawn<W: Write + Send + 'static>(mut out: W, capacity: usize) -> Self {
        let (tx, rx) = sync_channel::<(Option<String>, u64)>(capacity);
        let queued = Arc::new(AtomicUsize::new(0));
        let q = queued.clone();
        std::thread::Builder::new()
            .name("porchr-log".into())
            .spawn(move || {
                for (line, dropped) in rx {
                    if dropped > 0 {
                        let _ = writeln!(out, "[porchr {}] {}", now_ms(), t!("log.dropped", n = dropped));
                    }
                    if let Some(line) = line {
                        let _ = writeln!(out, "{line}");
                    }
                    let _ = out.flush();
                    q.fetch_sub(1, Ordering::SeqCst);
                }
            })
            .expect("기록 스레드를 띄우지 못했다");
        Self { tx, queued, dropped: AtomicU64::new(0) }
    }

    /// 넘긴다. 앞서 버린 수를 같이 실어서, 알림이 버린 자리에 온다. 쌓여 있으면 그것까지 버린 것으로 센다
    fn send(&self, line: Option<String>) -> bool {
        let dropped = self.dropped.swap(0, Ordering::SeqCst);
        self.queued.fetch_add(1, Ordering::SeqCst);
        if self.tx.try_send((line, dropped)).is_ok() {
            return true;
        }
        self.queued.fetch_sub(1, Ordering::SeqCst);
        self.dropped.fetch_add(dropped, Ordering::SeqCst);
        false
    }

    /// 한 줄을 넘긴다 (끝의 줄바꿈 없이). 쌓여 있으면 버리고 센다
    pub fn line(&self, line: String) {
        if !self.send(Some(line)) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// 넘긴 줄을 다 쓸 때까지 기다린다 (길어도 `timeout`). 버리고 알리지 않은 수가 남았으면 그것도 쓴다. 다 썼으면 true
    pub fn flush(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        while self.dropped.load(Ordering::SeqCst) > 0 && !self.send(None) {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        while self.queued.load(Ordering::SeqCst) > 0 {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}

static BACKGROUND: OnceLock<Logger> = OnceLock::new();

/// 쓰지 못한 줄을 이만큼까지 쌓는다 (코어 기록은 한 줄이 짧다)
const BACKGROUND_LINES: usize = 4096;

/// 이 프로세스의 기록과 panic 글을 뒤 스레드가 표준 에러에 쓰게 한다 (데몬이 시작할 때 한 번). 부르지 않으면 그 자리에서 쓴다 (CLI 명령)
pub fn use_background_writer() {
    BACKGROUND.get_or_init(|| {
        std::panic::set_hook(Box::new(panic_hook));
        Logger::spawn(std::io::stderr(), BACKGROUND_LINES)
    });
}

/// 기본 hook과 같은 글(스레드·자리·메시지, `RUST_BACKTRACE`면 스택)을 뒤 스레드로. main 스레드면 프로세스가 끝나니 잠깐 비운다
fn panic_hook(info: &std::panic::PanicHookInfo<'_>) {
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<unnamed>");
    let payload = info.payload();
    let msg = payload.downcast_ref::<&str>().copied().or_else(|| payload.downcast_ref::<String>().map(String::as_str)).unwrap_or("Box<dyn Any>");
    let at = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
    let mut text = format!("[porchr {}] thread '{name}' panicked at {at}:\n{msg}", now_ms());
    let trace = std::backtrace::Backtrace::capture();
    if trace.status() == std::backtrace::BacktraceStatus::Captured {
        text.push_str(&format!("\nstack backtrace:\n{trace}"));
    }
    emit(text);
    if name == "main" {
        flush(Duration::from_secs(1));
    }
}

/// 뒤 스레드가 쌓인 줄을 다 쓸 때까지 기다린다 (길어도 `timeout`). 데몬이 끝날 때
pub fn flush(timeout: Duration) -> bool {
    BACKGROUND.get().is_none_or(|l| l.flush(timeout))
}

/// `plog!`이 부른다
pub fn emit(line: String) {
    match BACKGROUND.get() {
        Some(l) => l.line(line),
        None => eprintln!("{line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Condvar, Mutex};

    /// 열기 전까지 쓰기가 막히는 곳 (받지 않는 터미널)
    #[derive(Clone, Default)]
    struct Gate {
        open: Arc<(Mutex<bool>, Condvar)>,
        got: Arc<Mutex<Vec<u8>>>,
    }
    impl Gate {
        fn open(&self) {
            *self.open.0.lock().unwrap() = true;
            self.open.1.notify_all();
        }
        fn lines(&self) -> Vec<String> {
            String::from_utf8(self.got.lock().unwrap().clone()).unwrap().lines().map(String::from).collect()
        }
    }
    impl Write for Gate {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let (m, cv) = &*self.open;
            let _open = cv.wait_while(m.lock().unwrap(), |open| !*open).unwrap();
            self.got.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_terminal_that_does_not_read_does_not_block_the_caller() {
        let gate = Gate::default();
        let log = Logger::spawn(gate.clone(), 8);
        let started = Instant::now();
        for i in 0..1000 {
            log.line(format!("{i}"));
        }
        assert!(started.elapsed() < Duration::from_secs(1), "막힌 터미널에 기다리지 않는다: {:?}", started.elapsed());
        assert!(!log.flush(Duration::from_millis(50)), "막혀 있는 동안은 다 쓰지 못한다");
        gate.open();
        assert!(log.flush(Duration::from_secs(5)));
        log.line("end".into());
        assert!(log.flush(Duration::from_secs(5)));
        // 남은 줄은 차례대로이고, 버린 자리마다 버린 수가 한 줄로 온다. 남은 줄과 버린 수를 합하면 1000
        let lines = gate.lines();
        assert_eq!(lines.last().map(String::as_str), Some("end"), "{lines:?}");
        let (mut next, mut notes) = (0, 0);
        for l in &lines[..lines.len() - 1] {
            match l.parse::<usize>() {
                Ok(v) => {
                    assert_eq!(v, next, "{lines:?}");
                    next = v + 1;
                }
                Err(_) => {
                    // 버린 수 줄 (언어는 못 박지 않는다: 같이 도는 시험이 언어를 바꾼다)
                    let msg = l.strip_prefix("[porchr ").and_then(|r| r.split_once("] ")).map(|(_, m)| m).unwrap_or_else(|| panic!("{l}"));
                    let digits: String = msg.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
                    next += digits.parse::<usize>().unwrap_or_else(|_| panic!("버린 수 줄이 아니다: {l}"));
                    notes += 1;
                }
            }
        }
        assert_eq!(next, 1000, "{lines:?}");
        assert!(notes > 0 && lines.len() < 30, "{lines:?}");
    }
}
