//! 한 에이전트 대화는 porchr 세션 하나에만 (ADR-0038 결정 3).
//!
//! 목록의 porchr 세션(휴지통의 세션은 넣지 않는다)이 가리키는 대화의 스냅숏([`Holder`])을 받는다. 둘이 같은 대화를 가리키면(손으로 되살린
//! 세션 등) **나중에 만든** 세션이 가진다 (만든 때가 같으면 id가 큰 쪽). 다른 쪽은 띄우지 않는다

/// 목록의 porchr 세션 하나: 그 세션이 가진 대화 ([`super::pair::Pair::conversation`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Holder<'a> {
    pub session_id: &'a str,
    pub created_ts: u64,
    pub conversation: &'a str,
}

/// 그 대화를 가진 porchr 세션. 아무도 가리키지 않으면 없다
pub(crate) fn owner<'a>(holders: &[Holder<'a>], conversation: &str) -> Option<&'a str> {
    holders.iter().filter(|h| h.conversation == conversation).max_by_key(|h| (h.created_ts, h.session_id)).map(|h| h.session_id)
}

/// 이어받기 (`session.adopt`)
#[allow(dead_code)] // session.adopt가 쓴다 (다음 조각)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Adopt<'a> {
    /// 아무도 갖지 않았다: 이어받는다
    Free,
    /// 이 porchr 세션이 가졌다: 이어받지 않고 그 세션으로 간다
    Taken(&'a str),
}

#[allow(dead_code)] // session.adopt가 쓴다 (다음 조각)
pub(crate) fn adopt<'a>(holders: &[Holder<'a>], conversation: &str) -> Adopt<'a> {
    match owner(holders, conversation) {
        Some(s) => Adopt::Taken(s),
        None => Adopt::Free,
    }
}

/// 띄우기 (이어 가기): `me`도 `holders`에 든다
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Launch<'a> {
    /// 이 세션이 가졌다 (아무도 갖지 않았어도)
    Mine,
    /// 다른 세션(나중에 만든 것)이 가졌다: 띄우지 않는다
    Taken(&'a str),
}

pub(crate) fn launch<'a>(holders: &[Holder<'a>], me: &str, conversation: &str) -> Launch<'a> {
    match owner(holders, conversation) {
        Some(s) if s != me => Launch::Taken(s),
        _ => Launch::Mine,
    }
}

/// 같은 대화를 가리키는 세션이 둘 넘게 있다 (코어가 뜰 때 기록에 남긴다)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Overlap<'a> {
    pub conversation: &'a str,
    /// 가진 세션 (나중에 만든 것)
    pub owner: &'a str,
    /// 띄우지 않을 세션들 (만든 차례)
    pub others: Vec<&'a str>,
}

/// 겹친 짝 (대화 id 차례)
pub(crate) fn overlaps<'a>(holders: &[Holder<'a>]) -> Vec<Overlap<'a>> {
    let mut by: std::collections::BTreeMap<&str, Vec<&Holder<'a>>> = Default::default();
    for h in holders {
        by.entry(h.conversation).or_default().push(h);
    }
    by.into_iter()
        .filter(|(_, hs)| hs.len() > 1)
        .map(|(conversation, mut hs)| {
            hs.sort_by_key(|h| (h.created_ts, h.session_id));
            let owner = hs.pop().map(|h| h.session_id).unwrap_or_default();
            Overlap { conversation, owner, others: hs.into_iter().map(|h| h.session_id).collect() }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h<'a>(session_id: &'a str, created_ts: u64, conversation: &'a str) -> Holder<'a> {
        Holder { session_id, created_ts, conversation }
    }

    #[test]
    fn adopting_a_conversation_someone_has_goes_to_that_session() {
        let hs = [h("p1", 1, "A"), h("p2", 2, "B")];
        assert_eq!(adopt(&hs, "A"), Adopt::Taken("p1"));
        assert_eq!(adopt(&hs, "Z"), Adopt::Free);
        assert_eq!(adopt(&[], "A"), Adopt::Free);
    }

    #[test]
    fn two_sessions_on_one_conversation_the_later_one_has_it() {
        let hs = [h("old", 1, "A"), h("new", 5, "A"), h("x", 3, "B")];
        assert_eq!(launch(&hs, "new", "A"), Launch::Mine);
        assert_eq!(launch(&hs, "old", "A"), Launch::Taken("new"), "먼저 만든 쪽은 띄우지 않는다");
        assert_eq!(launch(&hs, "x", "B"), Launch::Mine);
        assert_eq!(launch(&[h("me", 1, "Z")], "me", "Z"), Launch::Mine);
        assert_eq!(launch(&[h("b", 7, "A"), h("a", 7, "A")], "a", "A"), Launch::Taken("b"), "같은 때면 id로 가른다");
    }

    #[test]
    fn overlaps_list_the_owner_and_the_others() {
        let hs = [h("p3", 3, "A"), h("p1", 1, "A"), h("p2", 2, "B"), h("p9", 9, "A"), h("p4", 4, "C"), h("p5", 5, "C")];
        assert_eq!(
            overlaps(&hs),
            [Overlap { conversation: "A", owner: "p9", others: vec!["p1", "p3"] }, Overlap { conversation: "C", owner: "p5", others: vec!["p4"] }]
        );
        assert!(overlaps(&[h("p1", 1, "A"), h("p2", 2, "B")]).is_empty());
    }
}
