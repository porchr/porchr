//! main·sub 규칙. sub는 깊이 한 단계다: 부모는 main이고, sub의 폴더는 부모 폴더이거나 그 아래, 권한 모드는 부모 것을 그대로 따른다
//!
//! | 부모 | sub를 만든다 |
//! |---|---|
//! | 지우는 중 | 막는다 [`Refused::ParentDeleting`] |
//! | sub (main이 있다) | 막는다 [`Refused::ParentIsSub`] |
//! | main, sub 폴더가 부모 폴더 밖 | 막는다 [`Refused::CwdOutside`] |
//! | main, sub 폴더가 부모 폴더이거나 그 아래 | 만든다 |
//!
//! 권한 모드 ([`mode_for_sub`]): 부모가 세션 안에서 바꾼 모드(sub가 이어받을 수 있는 것만)가 있으면 그것 (출처 agent), 없으면 부모에게 정한
//! 모드와 그 출처. 만들 때 다른 모드를 주면 막는다 ([`check_asked_mode`])

use porchr_proto::ValueOrigin;

/// sub의 부모가 될 세션에 대해 Hub가 읽은 것
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Parent<'a> {
    /// 지우는 중이다
    pub deleting: bool,
    /// 그 세션의 main (있으면 그 세션은 sub다)
    pub main: Option<&'a str>,
    /// 만들 sub의 폴더가 부모 폴더이거나 그 아래다 (두 경로를 실제 경로로 풀어 본 것)
    pub cwd_under: bool,
}

/// sub를 만들지 않는 까닭
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refused {
    ParentDeleting,
    /// 부모가 sub다 (그 main)
    ParentIsSub { main: String },
    CwdOutside,
}

/// 그 세션 아래에 sub를 만들 수 있나
pub(crate) fn check_parent(p: Parent<'_>) -> Result<(), Refused> {
    if p.deleting {
        return Err(Refused::ParentDeleting);
    }
    if let Some(main) = p.main {
        return Err(Refused::ParentIsSub { main: main.to_string() });
    }
    if !p.cwd_under {
        return Err(Refused::CwdOutside);
    }
    Ok(())
}

/// sub가 따를 부모의 모드. `changed`: 부모가 세션 안에서 바꾼 모드 가운데 sub가 이어받을 수 있고 띄우는 인자가 받는 것 (Hub가 에이전트
/// 규칙으로 거른다). `decided`: 부모에게 정한 모드와 그 출처
pub(crate) fn mode_for_sub(changed: Option<String>, decided: (Option<String>, Option<ValueOrigin>)) -> (Option<String>, Option<ValueOrigin>) {
    match changed {
        Some(m) => (Some(m), Some(ValueOrigin::Agent)),
        None => decided,
    }
}

/// sub를 만들 때 준 모드가 따를 모드와 다르다 (따를 모드: 부모가 아직 정하지 않았으면 None)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModeFixed {
    pub mode: Option<String>,
}

/// 만들 때 준 모드(`asked`)가 따를 모드(`inherited`)와 같은가. 주지 않았으면 된다
pub(crate) fn check_asked_mode(asked: Option<&str>, inherited: Option<&str>) -> Result<(), ModeFixed> {
    match asked {
        Some(m) if Some(m) != inherited => Err(ModeFixed { mode: inherited.map(String::from) }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parent(deleting: bool, main: Option<&str>, cwd_under: bool) -> Parent<'_> {
        Parent { deleting, main, cwd_under }
    }

    #[test]
    fn parent_table() {
        assert_eq!(check_parent(parent(false, None, true)), Ok(()));
        assert_eq!(check_parent(parent(true, None, true)), Err(Refused::ParentDeleting));
        assert_eq!(check_parent(parent(false, Some("m"), true)), Err(Refused::ParentIsSub { main: "m".into() }));
        assert_eq!(check_parent(parent(false, None, false)), Err(Refused::CwdOutside));
        // 차례: 지우는 중 → sub → 폴더
        assert_eq!(check_parent(parent(true, Some("m"), false)), Err(Refused::ParentDeleting));
        assert_eq!(check_parent(parent(false, Some("m"), false)), Err(Refused::ParentIsSub { main: "m".into() }));
    }

    #[test]
    fn a_mode_changed_in_the_parent_wins() {
        let decided = (Some("default".to_string()), Some(ValueOrigin::Config));
        assert_eq!(mode_for_sub(Some("acceptEdits".into()), decided.clone()), (Some("acceptEdits".into()), Some(ValueOrigin::Agent)));
        assert_eq!(mode_for_sub(None, decided.clone()), decided);
        assert_eq!(mode_for_sub(None, (None, None)), (None, None));
    }

    #[test]
    fn an_asked_mode_must_be_the_inherited_one() {
        assert_eq!(check_asked_mode(None, Some("default")), Ok(()));
        assert_eq!(check_asked_mode(Some("default"), Some("default")), Ok(()));
        assert_eq!(check_asked_mode(Some("plan"), Some("default")), Err(ModeFixed { mode: Some("default".into()) }));
        assert_eq!(check_asked_mode(Some("plan"), None), Err(ModeFixed { mode: None }));
    }
}
