//! 잠자기 막기 (porchr#59·#97): 턴이 도는 동안, 그리고 쉬는 세션에 백그라운드 작업이 남은 동안(정한 시간까지) macOS가 잠들지 않게 한다.
//! `caffeinate -is`와 같은 전원 단언 둘을 이 프로세스가 쥔다:
//! - `PreventUserIdleSystemSleep`: 쉬다가 잠드는 것(idle sleep)을 막는다. 배터리에서도 듣는다. 이미 한 번 잠들어 잠깐씩만 깨는
//!   상태(Dark Wake)에서는 듣지 않는다 (IOPMLib.h)
//! - `PreventSystemSleep`: 전원을 연결했을 때만 듣는다 (caffeinate(8) `-s`). 잠깐 깬 상태에서 턴이 다시 돌 때 도로 잠들지 않게 한다.
//!   헤더는 이것을 폐기한 종류로 적지만 macOS의 caffeinate가 지금도 쓴다. 만들지 못하면 앞의 것만 쥔다
//!
//! 화면 꺼짐은 막지 않는다. 배터리로 쓸 때 덮개를 닫으면 macOS는 그래도 잠든다. 전원을 연결했으면 뒤의 단언 때문에 덮개를 닫아도 화면만
//! 꺼지고 놓을 때까지 돌 수 있다 (macOS가 정한다: 문서에 적힌 것이 없다).
//! 단언은 프로세스가 끝나면(죽어도) macOS가 거둔다. `pmset -g assertions`에 [`Why::name`]으로 보인다.
//! 다른 OS에서는 아무것도 하지 않는다 (Linux `systemd-inhibit` 등은 나중에)

use std::time::{Duration, Instant};

/// 무엇 때문에 막나
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// 도는 턴이 있다
    Turn,
    /// 도는 턴은 없고 에이전트가 남긴 백그라운드 작업이 있다
    Background,
}

impl Why {
    /// 전원 단언에 붙이는 이름 (`pmset -g assertions`, 활동 모니터)
    pub fn name(self) -> &'static str {
        match self {
            Why::Turn => "porchr: an agent turn is running",
            Why::Background => "porchr: a background task is running",
        }
    }
}

/// 할 일이 없어진 뒤 이만큼은 더 막는다. 마지막 백그라운드 작업이 끝나면 에이전트가 그 알림을 받아 스스로 턴을 여는데, 첫 글이 올 때까지
/// (Claude Code에서 재니 대개 2~3초, 길게는 8초) 턴도 작업도 없다: 그때 놓으면 결과를 받는 참에 잠든다
pub const LINGER: Duration = Duration::from_secs(30);

/// 막을 까닭이 있나를 잰다: 도는 턴이 있으면 늘, 백그라운드 작업만 남았으면 마지막 턴이 끝난 뒤 정한 시간까지, 할 일이 없어진 뒤 잠깐
#[derive(Debug)]
pub struct Need {
    linger: Duration,
    /// 도는 턴이 없어진 때 (도는 턴이 있으면 없다). macOS의 [`Instant`]는 Mac이 잠든 동안 가지 않는다: 깨어 있던 시간만 센다
    idle_since: Option<Instant>,
    /// 마지막으로 막을 까닭이 있던 때와 그 까닭
    last: Option<(Why, Instant)>,
}

impl Need {
    /// `linger`: 할 일이 없어진 뒤 더 막는 시간 ([`LINGER`])
    pub fn new(linger: Duration) -> Self {
        Self { linger, idle_since: None, last: None }
    }

    /// `limit`: 백그라운드 작업만 남았을 때의 상한 (None이면 상한 없음, 0이면 막지 않는다). 상한이 지나 놓을 때는 더 막지 않고 바로 놓는다.
    /// 할 일이 없어져 잠깐 더 막는 동안의 까닭은 앞의 것 그대로다
    pub fn check(&mut self, now: Instant, turns: u32, background: u32, limit: Option<Duration>) -> Option<Why> {
        let why = if turns > 0 {
            self.idle_since = None;
            Why::Turn
        } else {
            let idle = now.duration_since(*self.idle_since.get_or_insert(now));
            if background == 0 {
                return self.last.filter(|(_, at)| now.duration_since(*at) < self.linger).map(|(w, _)| w);
            }
            if limit.is_some_and(|l| idle >= l) {
                self.last = None;
                return None;
            }
            Why::Background
        };
        self.last = Some((why, now));
        Some(why)
    }
}

/// [`Awake::set`]이 한 일
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    /// 이 까닭으로 막는다 (막지 않다가, 또는 까닭이 바뀌었다). `partial`: `PreventSystemSleep`을 만들지 못한 까닭
    On { why: Why, partial: Option<String> },
    /// 놓았다
    Off,
    /// 막지 못했다. 놓을 때까지 한 번만 알린다
    Failed(String),
}

/// 쥐고 있는 단언. 버리면 놓는다
#[derive(Default)]
pub struct Awake {
    held: Option<(Why, Vec<u32>)>,
    /// 켜려다 실패했다 (다시 끌 때까지 또 알리지 않는다: 1초마다 되풀이해 기록을 채우지 않게)
    failed: bool,
}

impl Awake {
    /// 이 까닭으로 막는다 (None이면 놓는다). 바뀐 것이 없으면(이 OS가 막지 않는 것도) None
    pub fn set(&mut self, want: Option<Why>) -> Option<Change> {
        let Some(why) = want else {
            self.failed = false;
            return self.release().then_some(Change::Off);
        };
        if self.why() == Some(why) {
            return None;
        }
        match sys::hold(why.name()) {
            Ok((ids, _)) if ids.is_empty() => None,
            Ok((ids, partial)) => {
                // 까닭이 바뀌면 새것을 쥔 뒤에 앞의 것을 놓는다: 사이가 비면 그때 잠들 수 있다
                self.release();
                self.held = Some((why, ids));
                self.failed = false;
                Some(Change::On { why, partial })
            }
            Err(e) => (!std::mem::replace(&mut self.failed, true)).then_some(Change::Failed(e)),
        }
    }

    /// 지금 무엇 때문에 쥐고 있나
    pub fn why(&self) -> Option<Why> {
        self.held.as_ref().map(|(w, _)| *w)
    }

    fn release(&mut self) -> bool {
        let held = self.held.take();
        held.iter().flat_map(|(_, ids)| ids).for_each(|id| sys::release(*id));
        held.is_some()
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::{c_char, c_void, CString};

    type CFStringRef = *const c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(alloc: *const c_void, cstr: *const c_char, encoding: u32) -> CFStringRef;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(assertion_type: CFStringRef, level: u32, name: CFStringRef, id: *mut u32) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    /// `kCFStringEncodingUTF8`
    const UTF8: u32 = 0x0800_0100;
    /// `kIOPMAssertionLevelOn`
    const LEVEL_ON: u32 = 255;
    /// `kIOPMAssertPreventUserIdleSystemSleep`
    const IDLE: &str = "PreventUserIdleSystemSleep";
    /// `kIOPMAssertionTypePreventSystemSleep`
    const SYSTEM: &str = "PreventSystemSleep";

    /// 단언 둘을 만든다. 돌려주는 값: 단언 id들, `PreventSystemSleep`을 만들지 못한 까닭. 앞의 것도 만들지 못하면 오류
    pub fn hold(name: &str) -> Result<(Vec<u32>, Option<String>), String> {
        let idle = create(IDLE, name)?;
        Ok(match create(SYSTEM, name) {
            Ok(system) => (vec![idle, system], None),
            Err(e) => (vec![idle], Some(e)),
        })
    }

    fn create(kind: &str, name: &str) -> Result<u32, String> {
        let (ty, name) = (CString::new(kind).map_err(|e| e.to_string())?, CString::new(name).map_err(|e| e.to_string())?);
        // SAFETY: NUL로 끝나는 글로 CFString을 만들고, 단언을 만든 뒤 둘 다 놓는다 (IOKit은 필요한 만큼 쥔다)
        unsafe {
            let t = CFStringCreateWithCString(std::ptr::null(), ty.as_ptr(), UTF8);
            let n = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
            let r = if t.is_null() || n.is_null() {
                Err("CFStringCreateWithCString".to_string())
            } else {
                let mut id = 0u32;
                match IOPMAssertionCreateWithName(t, LEVEL_ON, n, &mut id) {
                    0 => Ok(id),
                    code => Err(format!("IOPMAssertionCreateWithName {kind} {code:#x}")),
                }
            };
            if !t.is_null() {
                CFRelease(t);
            }
            if !n.is_null() {
                CFRelease(n);
            }
            r
        }
    }

    pub fn release(id: u32) {
        // SAFETY: hold가 돌려준 id를 한 번만 놓는다
        unsafe {
            IOPMAssertionRelease(id);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    /// 이 OS에서는 막지 않는다 (쥔 것이 없다)
    pub fn hold(_name: &str) -> Result<(Vec<u32>, Option<String>), String> {
        Ok((vec![], None))
    }

    pub fn release(_id: u32) {}
}

#[cfg(test)]
mod need_tests {
    use super::*;

    #[test]
    fn background_tasks_count_from_the_last_turn_up_to_the_limit() {
        let (t0, h) = (Instant::now(), |n: u64| Duration::from_secs(n * 3600));
        let (at, limit) = (|n: u64| t0 + h(n), Some(h(3)));
        let mut n = Need::new(LINGER);
        assert_eq!(n.check(at(0), 0, 0, limit), None, "하는 일이 없다");
        assert_eq!(n.check(at(5), 1, 2, limit), Some(Why::Turn), "도는 턴이 먼저다");
        assert_eq!(n.check(at(20), 1, 0, limit), Some(Why::Turn), "턴에는 상한이 없다");
        assert_eq!(n.check(at(20), 0, 2, limit), Some(Why::Background), "턴이 끝난 때부터 센다");
        assert_eq!(n.check(at(22), 0, 1, limit), Some(Why::Background));
        assert_eq!(n.check(at(23), 0, 1, limit), None, "3시간이 지났다");
        assert_eq!(n.check(at(23), 0, 1, None), Some(Why::Background), "상한이 없으면 계속");
        assert_eq!(n.check(at(23), 0, 1, Some(Duration::ZERO)), None, "0이면 턴이 도는 동안만");
        assert_eq!(n.check(at(24), 1, 1, limit), Some(Why::Turn), "새 턴이 돌면");
        assert_eq!(n.check(at(25), 0, 1, limit), Some(Why::Background), "다시 센다");
        assert_eq!(n.check(at(26), 0, 0, limit), None, "작업이 다 끝났다");
        let mut n = Need::new(LINGER);
        n.check(at(0), 1, 1, limit);
        assert_eq!(n.check(at(0), 0, 1, Some(Duration::ZERO)), None, "0은 턴이 끝난 바로 그때도 막지 않는다");
    }

    #[test]
    fn holds_a_little_longer_until_the_agent_goes_on() {
        let (t0, limit) = (Instant::now(), Some(Duration::from_secs(3 * 3600)));
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut n = Need::new(Duration::from_secs(30));
        assert_eq!(n.check(at(0), 1, 1, limit), Some(Why::Turn));
        assert_eq!(n.check(at(10), 0, 1, limit), Some(Why::Background));
        assert_eq!(n.check(at(600), 0, 1, limit), Some(Why::Background));
        assert_eq!(n.check(at(600), 0, 0, limit), Some(Why::Background), "작업이 막 끝났다: 에이전트가 이어 말할 때까지");
        assert_eq!(n.check(at(608), 0, 0, limit), Some(Why::Background));
        assert_eq!(n.check(at(609), 1, 0, limit), Some(Why::Turn), "스스로 연 턴");
        assert_eq!(n.check(at(620), 0, 0, limit), Some(Why::Turn), "턴이 끝난 뒤에도 잠깐");
        assert_eq!(n.check(at(638), 0, 0, limit), Some(Why::Turn));
        assert_eq!(n.check(at(639), 0, 0, limit), None, "마지막으로 일하던 때부터 30초");
        assert_eq!(n.check(at(9000), 0, 0, limit), None);
        // 상한이 지나 놓은 뒤 작업이 끝나도 다시 쥐지 않는다
        n.check(at(10_000), 1, 1, limit);
        assert_eq!(n.check(at(10_001), 0, 1, limit), Some(Why::Background));
        assert_eq!(n.check(at(30_000), 0, 1, limit), None, "상한이 지나면 바로 놓는다");
        assert_eq!(n.check(at(30_001), 0, 0, limit), None);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// `pmset -g assertions`에 이 프로세스의 단언 둘이 이 까닭으로 보이나
    fn listed(why: Why) -> bool {
        let out = std::process::Command::new("pmset").args(["-g", "assertions"]).output().expect("pmset");
        let (out, pid, name) = (String::from_utf8_lossy(&out.stdout).into_owned(), format!("pid {}(", std::process::id()), format!("\"{}\"", why.name()));
        let has = |kind: &str| out.lines().any(|l| l.contains(&pid) && l.contains(kind) && l.contains(&name));
        let (idle, system) = (has(" PreventUserIdleSystemSleep "), has(" PreventSystemSleep "));
        assert_eq!(idle, system, "둘을 같이 쥐고 같이 놓는다: {out}");
        idle
    }

    #[test]
    fn holds_and_releases_both_assertions_with_the_reason() {
        let on = |why| Some(Change::On { why, partial: None });
        let mut a = Awake::default();
        assert_eq!(a.set(None), None, "쥐지 않았으면 끌 것이 없다");
        assert_eq!(a.set(Some(Why::Turn)), on(Why::Turn));
        assert!(a.why() == Some(Why::Turn) && listed(Why::Turn) && !listed(Why::Background), "단언이 보인다");
        assert_eq!(a.set(Some(Why::Turn)), None, "그대로");
        assert_eq!(a.set(Some(Why::Background)), on(Why::Background));
        assert!(listed(Why::Background) && !listed(Why::Turn), "까닭이 바뀌면 이름도, 앞의 것은 놓는다");
        assert_eq!(a.set(None), Some(Change::Off));
        assert!(a.why().is_none() && !listed(Why::Turn) && !listed(Why::Background), "놓았다");
        a.set(Some(Why::Turn));
        drop(a);
        assert!(!listed(Why::Turn), "버리면 놓는다");
    }
}
