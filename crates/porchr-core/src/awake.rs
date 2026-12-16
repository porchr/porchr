//! 잠자기 막기 (porchr#59): 턴이 도는 동안 macOS idle sleep만 막는다. `caffeinate -i`와 같은 전원 단언(`PreventUserIdleSystemSleep`)을
//! 이 프로세스가 쥔다: 화면 꺼짐은 막지 않고, 덮개를 닫으면 macOS는 그래도 잠든다 (외부 모니터·전원을 연결한 clamshell 빼고).
//! 단언은 프로세스가 끝나면(죽어도) macOS가 거둔다. `pmset -g assertions`에 [`NAME`]으로 보인다.
//! 다른 OS에서는 아무것도 하지 않는다 (Linux `systemd-inhibit` 등은 나중에)

/// 전원 단언에 붙이는 이름 (`pmset -g assertions`, 활동 모니터)
pub const NAME: &str = "porchr: an agent turn is running";

/// 쥐고 있는 단언. 버리면 놓는다
#[derive(Default)]
pub struct Awake {
    id: Option<u32>,
    /// 켜려다 실패했다 (다시 끌 때까지 또 알리지 않는다: 1초마다 되풀이해 기록을 채우지 않게)
    failed: bool,
}

impl Awake {
    /// 켜고 끈다. 알릴 것이 있으면 그 결과 (켰다·껐다, 또는 켜지 못한 까닭: 끌 때까지 한 번만), 없으면 None (그대로, 이 OS는 막지 않는다)
    pub fn set(&mut self, on: bool) -> Option<Result<bool, String>> {
        match (on, self.id) {
            (true, None) => match sys::hold(NAME) {
                Ok(Some(id)) => {
                    self.id = Some(id);
                    self.failed = false;
                    Some(Ok(true))
                }
                Ok(None) => None,
                Err(e) if !self.failed => {
                    self.failed = true;
                    Some(Err(e))
                }
                Err(_) => None,
            },
            (false, Some(id)) => {
                sys::release(id);
                self.id = None;
                Some(Ok(false))
            }
            (false, None) => {
                self.failed = false;
                None
            }
            (true, Some(_)) => None,
        }
    }

    /// 단언을 쥐고 있나
    pub fn held(&self) -> bool {
        self.id.is_some()
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            sys::release(id);
        }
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
    /// `kIOPMAssertionTypePreventUserIdleSystemSleep`
    const TYPE: &str = "PreventUserIdleSystemSleep";

    /// 단언을 만든다. 돌려주는 값: 단언 id (이 OS는 늘 Some)
    pub fn hold(name: &str) -> Result<Option<u32>, String> {
        let (ty, name) = (CString::new(TYPE).map_err(|e| e.to_string())?, CString::new(name).map_err(|e| e.to_string())?);
        // SAFETY: NUL로 끝나는 글로 CFString을 만들고, 단언을 만든 뒤 둘 다 놓는다 (IOKit은 필요한 만큼 쥔다)
        unsafe {
            let t = CFStringCreateWithCString(std::ptr::null(), ty.as_ptr(), UTF8);
            let n = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
            let r = if t.is_null() || n.is_null() {
                Err("CFStringCreateWithCString".to_string())
            } else {
                let mut id = 0u32;
                match IOPMAssertionCreateWithName(t, LEVEL_ON, n, &mut id) {
                    0 => Ok(Some(id)),
                    code => Err(format!("IOPMAssertionCreateWithName {code:#x}")),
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
    /// 이 OS에서는 막지 않는다
    pub fn hold(_name: &str) -> Result<Option<u32>, String> {
        Ok(None)
    }

    pub fn release(_id: u32) {}
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// `pmset -g assertions`에 이 프로세스의 단언이 보이나
    fn listed() -> bool {
        let out = std::process::Command::new("pmset").args(["-g", "assertions"]).output().expect("pmset");
        let pid = format!("pid {}(", std::process::id());
        String::from_utf8_lossy(&out.stdout).lines().any(|l| l.contains(&pid) && l.contains("PreventUserIdleSystemSleep") && l.contains(NAME))
    }

    #[test]
    fn holds_and_releases_the_idle_sleep_assertion() {
        let mut a = Awake::default();
        assert_eq!(a.set(false), None, "쥐지 않았으면 끌 것이 없다");
        assert_eq!(a.set(true), Some(Ok(true)));
        assert!(a.held() && listed(), "단언이 보인다");
        assert_eq!(a.set(true), None, "그대로");
        assert_eq!(a.set(false), Some(Ok(false)));
        assert!(!a.held() && !listed(), "놓았다");
        a.set(true);
        drop(a);
        assert!(!listed(), "버리면 놓는다");
    }
}
