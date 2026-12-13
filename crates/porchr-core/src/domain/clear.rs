//! `/clear`(에이전트가 새 대화를 열었다)로 세션을 가르는 규칙. 그 턴 끝에서 같은 폴더의 새 세션으로 가르고, 도는 프로세스가 넘어간다
//!
//! - 새 세션의 id는 에이전트의 새 대화 id다. 세션 id로 쓸 수 없는 글이거나 이미 있는 id면 가르지 않는다 ([`check_split`]): 앞 세션에
//!   그 대화 id만 적는다 (다음에 띄우면 그것으로 이어 간다)
//! - 새 세션이 앞 세션에서 잇는 것: 폴더·에이전트·권한 모드(바꾼 모드도)·agent spec, main·sub 자리 (앞 세션이 sub면 같은 main의 sub,
//!   에이전트가 띄운 sub면 끝 보고할 곳도). 잇지 않는 것: 이름, 트리 차례, 이어받은 출처 (새 대화다)
//! - 그 main을 그사이 지웠거나 지우는 중이면 새 세션은 main이다 ([`new_parent`])
//! - 앞 세션의 상태는 상태 표의 `ProcessHandedOver` ([`super::state`])

/// 세션 id로 쓸 수 있는 글 (uuid 모양: 영문·숫자·`-`, 64자까지)
pub(crate) fn is_session_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// 가르지 않는 까닭
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    /// 새 대화 id가 세션 id로 쓸 수 없는 글이다
    BadId,
    /// 그 id의 세션이 이미 있다 (목록에, 또는 세션 폴더가)
    Exists,
}

/// 새 대화 `new_id`로 가를 수 있나. `taken`: 그 id의 세션이 목록에 있거나 세션 폴더가 있다 (id 모양이 맞을 때만 묻는다: 경로로 쓴다)
pub(crate) fn check_split(new_id: &str, taken: impl FnOnce() -> bool) -> Result<(), Kept> {
    if !is_session_id(new_id) {
        return Err(Kept::BadId);
    }
    if taken() {
        return Err(Kept::Exists);
    }
    Ok(())
}

/// 가른 새 세션의 main. `main_live`: 앞 세션의 main이 목록에 있고 지우는 중이 아니다 (새 세션을 목록에 넣는 잠금 안에서 본다)
pub(crate) fn new_parent(old_parent: Option<&str>, main_live: bool) -> Option<&str> {
    old_parent.filter(|_| main_live)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids() {
        assert!(is_session_id("0f0e2a4c-1b2d-4c3e-9f8a-7b6c5d4e3f21"));
        assert!(!is_session_id(""));
        assert!(!is_session_id("../x"));
        assert!(!is_session_id("a b"));
        assert!(!is_session_id(&"a".repeat(65)));
        assert!(is_session_id(&"a".repeat(64)));
    }

    #[test]
    fn split_or_keep() {
        assert_eq!(check_split("abc-1", || false), Ok(()));
        assert_eq!(check_split("abc-1", || true), Err(Kept::Exists));
        assert_eq!(check_split("a/b", || false), Err(Kept::BadId));
        assert_eq!(check_split("a/b", || panic!("id 모양이 틀리면 경로를 보지 않는다")), Err(Kept::BadId));
    }

    #[test]
    fn a_sub_stays_under_its_main_while_the_main_lives() {
        assert_eq!(new_parent(Some("m"), true), Some("m"));
        assert_eq!(new_parent(Some("m"), false), None);
        assert_eq!(new_parent(None, true), None);
    }
}
