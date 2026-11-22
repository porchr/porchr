//! 한 에이전트 대화는 porchr 세션 하나에만 (ADR-0038 결정 3).
//!
//! 스냅숏([`Holder`])은 목록의 porchr 세션(지우는 중인 세션도, porchr#25)과, 목록에 없지만 porchr가 띄운 프로세스가 아직 붙은 세션(그 claude가
//! 아직 그 대화에 쓴다)이다. 휴지통의 세션은 넣지 않는다.
//! - 가진 세션([`owner`]): 그 대화를 가리키는 목록의 세션 (지우는 중인 세션은 빼고). 둘이 가리키면(손으로 되살린 세션 등) **나중에 만든** 세션
//!   (만든 때가 같으면 id가 큰 쪽)
//! - 지우는 세션: 그 대화를 가리키는 지우는 중인 세션. 다 지울 때까지 그 대화를 이어받지 않는다 (가진 세션이 따로 있으면 그쪽으로)
//! - 쓰는 세션: porchr 프로세스가 지금 그 대화에 붙은 세션. 그 프로세스가 끝날 때까지 다른 세션은 그 대화를 띄우지도 이어받지도 않는다

/// porchr 세션 하나와 그 세션이 가진 대화 ([`super::pair::Pair::conversation`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Holder<'a> {
    pub session_id: &'a str,
    pub created_ts: u64,
    pub conversation: &'a str,
    /// 세션 목록에 있고 지우는 중이 아니다
    pub listed: bool,
    /// 세션 목록에 있고 지우는 중이다 (porchr#25)
    pub deleting: bool,
    /// porchr가 띄운 프로세스가 지금 붙어 있다
    pub live: bool,
}

/// 그 대화를 가진 목록의 세션 (나중에 만든 것). 아무도 가리키지 않으면 없다
pub(crate) fn owner<'a>(holders: &[Holder<'a>], conversation: &str) -> Option<&'a str> {
    holders.iter().filter(|h| h.listed && h.conversation == conversation).max_by_key(|h| (h.created_ts, h.session_id)).map(|h| h.session_id)
}

/// 지금 그 대화에 쓰는 porchr 프로세스가 붙은 세션 (`me`는 빼고)
fn writer<'a>(holders: &[Holder<'a>], conversation: &str, me: Option<&str>) -> Option<&'a str> {
    holders.iter().filter(|h| h.live && h.conversation == conversation && Some(h.session_id) != me).map(|h| h.session_id).min()
}

/// 그 대화를 가리키는 지우는 중인 세션 (나중에 만든 것)
fn deleting<'a>(holders: &[Holder<'a>], conversation: &str) -> Option<&'a str> {
    holders.iter().filter(|h| h.deleting && h.conversation == conversation).max_by_key(|h| (h.created_ts, h.session_id)).map(|h| h.session_id)
}

/// 목록의 "가진 porchr 세션": 가진 세션, 없으면 지우는 세션, 그것도 없으면 쓰는 세션
pub(crate) fn holder<'a>(holders: &[Holder<'a>], conversation: &str) -> Option<&'a str> {
    owner(holders, conversation).or_else(|| deleting(holders, conversation)).or_else(|| writer(holders, conversation, None))
}

/// 이어받기 (`session.adopt`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Adopt<'a> {
    /// 아무도 갖지 않았다: 이어받는다
    Free,
    /// 목록의 이 세션이 가졌다: 이어받지 않고 그 세션으로 간다
    Taken(&'a str),
    /// 지우는 중인 이 세션이 가졌다: 이어받지 않는다 (갈 세션이 없다: 다 지운 뒤 다시, porchr#25)
    Deleting(&'a str),
    /// 목록에 없는 이 세션의 프로세스가 아직 쓴다: 이어받지 않는다 (갈 세션이 없다: 끝난 뒤 다시)
    Leaving(&'a str),
}

pub(crate) fn adopt<'a>(holders: &[Holder<'a>], conversation: &str) -> Adopt<'a> {
    if let Some(s) = owner(holders, conversation) {
        return Adopt::Taken(s);
    }
    if let Some(s) = deleting(holders, conversation) {
        return Adopt::Deleting(s);
    }
    match writer(holders, conversation, None) {
        Some(s) => Adopt::Leaving(s),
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
    /// 다른 세션의 porchr 프로세스가 지금 그 대화에 쓴다 (지우는 중이거나 같은 대화를 가리키는 세션): 그 프로세스가 끝날 때까지 띄우지 않는다
    Busy(&'a str),
}

pub(crate) fn launch<'a>(holders: &[Holder<'a>], me: &str, conversation: &str) -> Launch<'a> {
    if let Some(w) = writer(holders, conversation, Some(me)) {
        return Launch::Busy(w);
    }
    match owner(holders, conversation) {
        Some(s) if s != me => Launch::Taken(s),
        _ => Launch::Mine,
    }
}

/// 목록의 세션 둘 넘게가 같은 대화를 가리킨다 (코어가 뜰 때 기록에 남긴다)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Overlap<'a> {
    pub conversation: &'a str,
    /// 가진 세션 (나중에 만든 것)
    pub owner: &'a str,
    /// 띄우지 않을 세션들 (만든 차례)
    pub others: Vec<&'a str>,
}

/// 겹친 짝 (대화 id 차례, 목록의 세션만)
pub(crate) fn overlaps<'a>(holders: &[Holder<'a>]) -> Vec<Overlap<'a>> {
    let mut by: std::collections::BTreeMap<&str, Vec<&Holder<'a>>> = Default::default();
    for h in holders.iter().filter(|h| h.listed) {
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
        Holder { session_id, created_ts, conversation, listed: true, deleting: false, live: false }
    }

    fn leaving<'a>(session_id: &'a str, created_ts: u64, conversation: &'a str) -> Holder<'a> {
        Holder { listed: false, live: true, ..h(session_id, created_ts, conversation) }
    }

    fn being_deleted<'a>(session_id: &'a str, created_ts: u64, conversation: &'a str, live: bool) -> Holder<'a> {
        Holder { listed: false, deleting: true, live, ..h(session_id, created_ts, conversation) }
    }

    /// porchr#25: 지우는 중인 세션(목록에 남는다)이 가진 대화는 다 지울 때까지 이어받지 않는다 (claude를 이미 닫았어도). 목록에는 그 세션이
    /// 가진 것으로, 가진 세션이 따로 있으면 이어받기는 그쪽으로. 그 claude가 아직 쓰면 다른 세션은 띄우지 않고, 닫았으면 띄운다
    #[test]
    fn a_conversation_of_a_session_being_deleted_is_not_free_until_it_is_gone() {
        for live in [true, false] {
            let hs = [being_deleted("old", 1, "A", live)];
            assert_eq!(adopt(&hs, "A"), Adopt::Deleting("old"));
            assert_eq!(holder(&hs, "A"), Some("old"));
            assert_eq!(owner(&hs, "A"), None, "지우는 중인 세션은 가진 세션이 아니다");
            let hs = [being_deleted("old", 1, "A", live), h("new", 5, "A")];
            assert_eq!(adopt(&hs, "A"), Adopt::Taken("new"));
            assert_eq!(holder(&hs, "A"), Some("new"));
            let expected = if live { Launch::Busy("old") } else { Launch::Mine };
            assert_eq!(launch(&hs, "new", "A"), expected, "쓰는 동안만 막는다 (live = {live})");
            assert!(overlaps(&hs).is_empty());
        }
        assert_eq!(adopt(&[], "A"), Adopt::Free, "다 지우면 이어받는다");
    }

    #[test]
    fn adopting_a_conversation_someone_has_goes_to_that_session() {
        let hs = [h("p1", 1, "A"), h("p2", 2, "B")];
        assert_eq!(adopt(&hs, "A"), Adopt::Taken("p1"));
        assert_eq!(adopt(&hs, "Z"), Adopt::Free);
        assert_eq!(adopt(&[], "A"), Adopt::Free);
    }

    /// 검토 R1: 지우는 중인 세션의 프로세스가 아직 쓰는 대화는 이어받지 않고(갈 세션이 없다), 다른 세션도 띄우지 않는다.
    /// 목록의 가진 세션이 있으면 그쪽으로
    #[test]
    fn a_conversation_written_by_a_leaving_session_is_not_free() {
        let hs = [leaving("old", 1, "A")];
        assert_eq!(adopt(&hs, "A"), Adopt::Leaving("old"));
        assert_eq!(holder(&hs, "A"), Some("old"));
        assert_eq!(owner(&hs, "A"), None, "목록에 없는 세션은 가진 세션이 아니다");
        let hs = [leaving("old", 1, "A"), h("new", 5, "A")];
        assert_eq!(adopt(&hs, "A"), Adopt::Taken("new"));
        assert_eq!(launch(&hs, "new", "A"), Launch::Busy("old"), "나중에 만들었어도 다른 프로세스가 쓰는 동안은");
        assert!(overlaps(&hs).is_empty(), "겹친 짝은 목록의 세션끼리");
        assert_eq!(launch(&[h("new", 5, "A")], "new", "A"), Launch::Mine, "그 프로세스가 끝나면(휴지통) 된다");
    }

    #[test]
    fn two_sessions_on_one_conversation_the_later_one_has_it() {
        let hs = [h("old", 1, "A"), h("new", 5, "A"), h("x", 3, "B")];
        assert_eq!(launch(&hs, "new", "A"), Launch::Mine);
        assert_eq!(launch(&hs, "old", "A"), Launch::Taken("new"), "먼저 만든 쪽은 띄우지 않는다");
        assert_eq!(launch(&hs, "x", "B"), Launch::Mine);
        assert_eq!(launch(&[h("me", 1, "Z")], "me", "Z"), Launch::Mine);
        assert_eq!(launch(&[h("b", 7, "A"), h("a", 7, "A")], "a", "A"), Launch::Taken("b"), "같은 때면 id로 가른다");
        let running = [Holder { live: true, ..h("old", 1, "A") }, h("new", 5, "A")];
        assert_eq!(launch(&running, "new", "A"), Launch::Busy("old"), "먼저 만든 쪽의 프로세스가 돌고 있으면 기다린다");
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
