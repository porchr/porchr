//! 세션 지우기 규칙. main을 지우면 그 sub를 사용자가 고른 대로 한다 (`DeleteChildren`)
//!
//! | 고른 것 | 그 sub (이미 따로 지우는 중인 sub는 빼고, 만든 차례) |
//! |---|---|
//! | `with` | 같이 지운다: 받을 때 sub도 지우는 중으로 표시하고, 뒤 작업이 sub 먼저 지운 뒤 main |
//! | `orphan` | main만 지운다: 받을 때 바로 부모를 지워 main으로 올린다 |
//!
//! 같이 지우다 sub 하나를 옮기지 못하면 거기서 멈춘다 (Hub `run_delete`): 못 지운 sub, 남은 sub, main 차례로 표시를 푼다 (남은 sub는 그 main
//! 아래 그대로). 지우는 중인 세션은 다시 지우지 않는다 (`SESSION_DELETING`), 그 아래에 sub를 만들거나 `/clear`로 가르지 않는다

use porchr_proto::rpc::DeleteChildren;

/// main의 sub 하나에 대해 Hub가 읽은 것
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sub<'a> {
    pub id: &'a str,
    pub created_ts: u64,
    /// 따로 지우는 중이다 (그 지우기에 맡긴다)
    pub deleting: bool,
}

/// 받은 지우기가 sub에 할 것 (만든 차례)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Plan<'a> {
    /// main과 같이 지운다
    pub delete: Vec<&'a str>,
    /// main으로 올린다
    pub promote: Vec<&'a str>,
}

/// main의 sub를 어떻게 하나
pub(crate) fn plan<'a>(children: DeleteChildren, subs: &[Sub<'a>]) -> Plan<'a> {
    let mut mine: Vec<&Sub<'a>> = subs.iter().filter(|s| !s.deleting).collect();
    mine.sort_by_key(|s| s.created_ts);
    let ids: Vec<&'a str> = mine.into_iter().map(|s| s.id).collect();
    match children {
        DeleteChildren::With => Plan { delete: ids, promote: vec![] },
        DeleteChildren::Orphan => Plan { delete: vec![], promote: ids },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(id: &str, created_ts: u64, deleting: bool) -> Sub<'_> {
        Sub { id, created_ts, deleting }
    }

    #[test]
    fn with_deletes_the_subs_in_creation_order() {
        let subs = [sub("b", 2, false), sub("a", 1, false), sub("c", 3, true)];
        assert_eq!(plan(DeleteChildren::With, &subs), Plan { delete: vec!["a", "b"], promote: vec![] });
    }

    #[test]
    fn orphan_promotes_the_subs() {
        let subs = [sub("b", 2, false), sub("a", 1, false), sub("c", 3, true)];
        assert_eq!(plan(DeleteChildren::Orphan, &subs), Plan { delete: vec![], promote: vec!["a", "b"] });
    }
}
