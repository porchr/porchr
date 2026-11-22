//! 열린 파일 한도 (porchr#31). 코어는 claude 프로세스마다 파이프 셋·기록 파일·porchr MCP 서버의 연결을 쥔다. 터미널이 준 soft 한도
//! (macOS는 흔히 256)로는 claude 수십 개에 닿아 claude를 띄우지 못한다 ("Too many open files"). 그래서 코어가 뜰 때 soft를 hard까지
//! 올리고, 그래도 닿으면 할 일(쉬는 claude 닫기)을 같이 알린다.

/// macOS의 `OPEN_MAX` (`<sys/syslimits.h>`): macOS의 `setrlimit(RLIMIT_NOFILE)`는 soft를 이보다 크게 받지 않는다 (man setrlimit:
/// `rlim_cur = min(OPEN_MAX, rlim_max)`를 쓰라고 한다)
#[cfg(target_os = "macos")]
const MACOS_OPEN_MAX: u64 = 10240;

/// 올릴 soft 한도: hard까지, 운영 체제가 받는 가장 큰 값(`os_max`)이 있으면 그것과의 작은 값. 지금보다 크지 않으면 None (내리지 않는다)
pub fn target_soft(soft: u64, hard: u64, os_max: Option<u64>) -> Option<u64> {
    let target = os_max.map_or(hard, |m| m.min(hard));
    (target > soft).then_some(target)
}

/// 열린 파일 soft 한도를 올린다 ([`target_soft`]). 올렸으면 `Some((앞, 뒤))`, 올릴 것이 없으면 None, 못 올렸으면 그 까닭
// `rlim_t`는 플랫폼마다 다르다 (64비트 macOS·Linux는 u64, 32비트 Linux는 u32)
#[allow(clippy::unnecessary_cast)]
pub fn raise_open_files() -> std::io::Result<Option<(u64, u64)>> {
    let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit은 넘긴 구조체에만 쓴다
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let soft = lim.rlim_cur as u64;
    let Some(target) = target_soft(soft, lim.rlim_max as u64, os_max()) else { return Ok(None) };
    lim.rlim_cur = target as libc::rlim_t;
    // SAFETY: setrlimit은 넘긴 구조체를 읽기만 한다
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &lim) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Some((soft, target)))
}

/// 코어가 뜰 때 ([`raise_open_files`]): 올렸거나 못 올렸으면 코어 기록에 한 줄
pub fn raise_open_files_at_start() {
    match raise_open_files() {
        Ok(Some((from, to))) => crate::plog!("{}", t!("limits.open_files_raised", from = from, to = to)),
        Ok(None) => {}
        Err(e) => crate::plog!("{}", t!("limits.open_files_failed", error = e)),
    }
}

/// 운영 체제가 받는 가장 큰 soft 한도: macOS는 `OPEN_MAX`와 `kern.maxfilesperproc`의 작은 값. Linux는 없다 (hard까지)
#[cfg(target_os = "macos")]
fn os_max() -> Option<u64> {
    let per_proc = {
        let mut v: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>();
        // SAFETY: 이름은 NUL로 끝나는 글, 값은 c_int 하나 (`len`이 그 크기)
        let r = unsafe { libc::sysctlbyname(c"kern.maxfilesperproc".as_ptr(), (&mut v as *mut libc::c_int).cast(), &mut len, std::ptr::null_mut(), 0) };
        (r == 0 && v > 0).then_some(v as u64)
    };
    Some(per_proc.map_or(MACOS_OPEN_MAX, |p| p.min(MACOS_OPEN_MAX)))
}

#[cfg(not(target_os = "macos"))]
fn os_max() -> Option<u64> {
    None
}

/// 열린 파일 한도에 닿은 오류인가 (`EMFILE`: 이 프로세스, `ENFILE`: 시스템 전체)
pub fn hit_open_files(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<std::io::Error>().and_then(std::io::Error::raw_os_error).is_some_and(|n| n == libc::EMFILE || n == libc::ENFILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_goes_up_to_hard_and_the_os_cap_but_never_down() {
        assert_eq!(target_soft(256, 1_048_576, None), Some(1_048_576), "Linux: hard까지");
        assert_eq!(target_soft(256, u64::MAX, Some(10_240)), Some(10_240), "macOS: hard가 unlimited면 OPEN_MAX까지");
        assert_eq!(target_soft(256, 4096, Some(10_240)), Some(4096), "hard가 더 작으면 hard");
        assert_eq!(target_soft(10_240, u64::MAX, Some(10_240)), None, "이미 그만큼이면 그대로");
        assert_eq!(target_soft(65_536, 1_048_576, Some(10_240)), None, "더 크게 받았으면 내리지 않는다");
    }

    #[test]
    fn the_open_file_errors_are_found_inside_the_context() {
        use anyhow::Context;
        let wrapped = |n: i32| Err::<(), _>(std::io::Error::from_raw_os_error(n)).context("claude를 띄우지 못했다").unwrap_err();
        assert!(hit_open_files(&wrapped(libc::EMFILE)));
        assert!(hit_open_files(&wrapped(libc::ENFILE)));
        assert!(!hit_open_files(&wrapped(libc::ENOENT)));
        assert!(!hit_open_files(&anyhow::anyhow!("Too many open files")), "OS 오류만 본다");
    }

    /// 이 시험 프로세스의 한도를 실제로 올린다 (cargo test가 이미 올렸을 수 있다: 그때는 그대로)
    #[test]
    #[allow(clippy::unnecessary_cast)]
    fn raising_works_on_this_system() {
        let got = raise_open_files().expect("올린다");
        let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: getrlimit은 넘긴 구조체에만 쓴다
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) }, 0);
        if let Some((_, to)) = got {
            assert_eq!(lim.rlim_cur as u64, to);
        }
        assert_eq!(target_soft(lim.rlim_cur as u64, lim.rlim_max as u64, os_max()), None, "더 올릴 것이 없다");
    }
}
