//! porchr 세션과 에이전트 대화의 짝 상태 표.
//!
//! 짝 상태는 session.json 칸 `started`·`agentSessionId`·`forkAgentSession`에서 읽는다 ([`Pair::of`]):
//!
//! | 칸 | 짝 상태 |
//! |---|---|
//! | `forkAgentSession` = A | [`Pair::Fork`] { A → 이 세션 id }: 다음에 띄울 때 A를 fork한다 |
//! | 그 밖, `started` | [`Pair::Continue`] (`agentSessionId`, 없으면 세션 id) |
//! | 그 밖 | [`Pair::Fresh`] (`agentSessionId`, 없으면 세션 id) |
//!
//! 상태 × 일어난 일 → 다음 상태와 할 일 ([`step`]):
//!
//! | 지금 | 일어난 일 | 다음 | 할 일 |
//! |---|---|---|---|
//! | Fresh(C) | 띄운다 | Fresh(C) | 새로 (`--session-id C`) |
//! | Continue(C) | 띄운다 | Continue(C) | 이어 가기 (`--resume C`) |
//! | Fork(A → B) | 띄운다 | Fork(A → B) | fork (`--resume A --fork-session --session-id B`): 첫 턴 끝까지 띄울 때마다 |
//! | Fork(A → B) | B 기록이 있다 (띄우기·fork 전에 본다) | Continue(B) | fork한 대화가 생겼다 (첫 턴 도중에 끝났다: B는 이미 있다) |
//! | Fresh(C)·Continue(C) | B 기록이 있다 | 그대로 | 없음 |
//! | Fresh(C)·Continue(C) | 턴 끝 C | 그대로 | 없음 |
//! | Fresh(C)·Continue(C) | 턴 끝 X ≠ C | 그대로 | X로 가르기 (`/clear`) |
//! | Fork(A → B) | 턴 끝 B | Continue(B) | fork한 대화가 생겼다: `forkAgentSession`을 지운다, 가르지 않는다 |
//! | Fork(A → B) | 턴 끝 X ≠ B | Fork(A → B) | X로 가르기 (첫 글이 `/clear`: B는 아직 없다) |
//! | Fresh(C)·Continue(C) | 에이전트가 X로 열었다 | Fresh(X)·Continue(X) | X를 적는다, 가르지 않는다 |
//! | Fork(A → B) | 에이전트가 X로 열었다 | Continue(X) | fork한 대화가 생겼다 |
//!
//! 대화 id를 에이전트가 주는 CLI (ACP `session/new`)는 "에이전트가 X로 열었다"가 첫 글보다 먼저 온다. 그 전에 프로세스가 끝나면(로그인 안
//! 됨 등) `started`여도 이어 갈 대화가 없다: 가진 id가 아직 porchr 세션 id면 새로 연다 ([`Pair::unopened`])
//!
//! 만들 때 ([`Pair::adopted`], [`Pair::adopted_fork`], [`Pair::forked`]): 이어받기 = Continue(A), fork로 이어받기·porchr 세션 fork =
//! Fork(A → 새 세션 id). 셋 다 `started`(이어 갈 대화가 있다)다

/// 짝 상태
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pair {
    /// 아직 대화가 없다: 띄우면 이 id로 새 대화를 연다
    Fresh(String),
    /// 이 대화를 잇는다
    Continue(String),
    /// 다음에 띄울 때 `from`을 fork해 `to`(이 porchr 세션 id)로 연다. `to`의 대화가 생기기 전까지 띄울 때마다 다시 fork한다
    Fork { from: String, to: String },
}

/// 짝 상태를 읽을 session.json 칸 (읽은 그대로)
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fields<'a> {
    pub session_id: &'a str,
    pub started: bool,
    /// `agentSessionId`. 없으면 세션 id
    pub agent_session_id: Option<&'a str>,
    pub fork_agent_session: Option<&'a str>,
}

/// session.json에 쓸 칸 ([`Pair::fields`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Written {
    pub started: bool,
    pub agent_session_id: Option<String>,
    pub fork_agent_session: Option<String>,
}

/// 띄우는 길
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Launch {
    /// 이 id로 새 대화 (Claude `--session-id`)
    New(String),
    /// 이 대화를 잇는다 (Claude `--resume`)
    Resume(String),
    /// `from`을 fork해 `to`로 (Claude `--resume from --fork-session --session-id to`)
    Fork { from: String, to: String },
}

/// 일어난 일
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event<'a> {
    /// 띄운다
    Launch,
    /// fork할 차례인데 fork한 새 대화(`to`)의 기록이 이미 있다 (첫 턴 도중에 프로세스가 끝났다). 띄우거나 이 세션을 fork하기 전에 본다
    ForkTargetRecorded,
    /// 턴 끝에 에이전트가 알린 그 턴의 대화 id
    TurnEnded { conversation: &'a str },
    /// 대화 id를 주는 에이전트가 대화를 열고 그 id를 알렸다 (첫 글 전)
    Opened { conversation: &'a str },
}

/// 표가 정한 할 일
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// 이 길로 띄운다
    Launch(Launch),
    /// 할 일 없음
    Same,
    /// fork한 대화가 생겼다 (이 id): 그 뒤로는 그 대화를 잇는다. 가르지 않는다
    ForkTook(String),
    /// 에이전트가 새 대화(이 id)를 열었다: 그 턴 끝에서 그 id의 새 세션으로 가른다
    Split(String),
    /// 에이전트가 이 세션의 대화를 이 id로 열었다: 적는다. 가르지 않는다
    Opened(String),
}

impl Pair {
    pub fn of(f: Fields<'_>) -> Self {
        let own = || f.agent_session_id.unwrap_or(f.session_id).to_string();
        match f.fork_agent_session {
            Some(from) => Self::Fork { from: from.to_string(), to: f.session_id.to_string() },
            None if f.started => Self::Continue(own()),
            None => Self::Fresh(own()),
        }
    }

    /// porchr 밖의 에이전트 대화를 이어받은 세션
    pub fn adopted(conversation: &str) -> Self {
        Self::Continue(conversation.to_string())
    }

    /// porchr 밖의 에이전트 대화를 fork로 이어받은 세션 (`session_id` = 새 porchr 세션 = 새 대화 id)
    pub fn adopted_fork(conversation: &str, session_id: &str) -> Self {
        Self::Fork { from: conversation.to_string(), to: session_id.to_string() }
    }

    /// porchr 세션(`source`)을 fork한 새 세션 (`session_id`). 앞 세션에 이어받을 대화가 없으면(아직 띄운 적 없다) 없다.
    /// 앞 세션이 아직 fork할 차례면 같은 대화를 fork한다
    pub fn forked(source: &Pair, session_id: &str) -> Option<Self> {
        source.fork_source().map(|from| Self::Fork { from: from.to_string(), to: session_id.to_string() })
    }

    /// 이 세션이 가진 대화 ("하나에만"을 볼 때). fork할 차례면 아직 없는 새 대화 id다 (fork하는 대화는 읽기만 한다)
    pub fn conversation(&self) -> &str {
        match self {
            Self::Fresh(c) | Self::Continue(c) => c,
            Self::Fork { to, .. } => to,
        }
    }

    /// 이 세션을 fork하면 새 세션이 이어받을 대화. 아직 대화가 없으면 없다
    pub fn fork_source(&self) -> Option<&str> {
        match self {
            Self::Fresh(_) => None,
            Self::Continue(c) => Some(c),
            Self::Fork { from, .. } => Some(from),
        }
    }

    /// 대화 id를 에이전트가 주는 CLI를 띄우기 전: 이 porchr 세션 id의 대화는 없다 (그런 CLI의 대화 id는 porchr 세션 id가 아니다). 질문을
    /// 보냈어도(`started`) 대화가 열리기 전에 끝났으면 새로 연다
    pub fn unopened(self, session_id: &str) -> Self {
        match self {
            Self::Continue(c) if c == session_id => Self::Fresh(c),
            other => other,
        }
    }

    /// session.json에 쓸 칸. fork할 차례인 세션은 이어받을 대화가 있으니 `started`이고, `agentSessionId`는 fork한 대화를 받을 때까지 없다
    pub fn fields(&self) -> Written {
        match self {
            Self::Fresh(c) => Written { started: false, agent_session_id: Some(c.clone()), fork_agent_session: None },
            Self::Continue(c) => Written { started: true, agent_session_id: Some(c.clone()), fork_agent_session: None },
            Self::Fork { from, .. } => Written { started: true, agent_session_id: None, fork_agent_session: Some(from.clone()) },
        }
    }
}

/// 짝 상태 표 (모듈 머리의 표): 다음 짝 상태와 할 일
pub(crate) fn step(pair: &Pair, event: Event<'_>) -> (Pair, Step) {
    use Pair::*;
    match (pair, event) {
        (Fresh(c), Event::Launch) => (pair.clone(), Step::Launch(Launch::New(c.clone()))),
        (Continue(c), Event::Launch) => (pair.clone(), Step::Launch(Launch::Resume(c.clone()))),
        (Fork { from, to }, Event::Launch) => (pair.clone(), Step::Launch(Launch::Fork { from: from.clone(), to: to.clone() })),
        (Fork { to, .. }, Event::ForkTargetRecorded) => (Continue(to.clone()), Step::ForkTook(to.clone())),
        (Fresh(_) | Continue(_), Event::ForkTargetRecorded) => (pair.clone(), Step::Same),
        (Fresh(c) | Continue(c), Event::TurnEnded { conversation }) if conversation == c => (pair.clone(), Step::Same),
        (Fork { to, .. }, Event::TurnEnded { conversation }) if conversation == to => (Continue(to.clone()), Step::ForkTook(to.clone())),
        (_, Event::TurnEnded { conversation }) => (pair.clone(), Step::Split(conversation.to_string())),
        (Fresh(c) | Continue(c), Event::Opened { conversation }) if conversation == c => (pair.clone(), Step::Same),
        (Fresh(_), Event::Opened { conversation }) => (Fresh(conversation.to_string()), Step::Opened(conversation.to_string())),
        (Continue(_), Event::Opened { conversation }) => (Continue(conversation.to_string()), Step::Opened(conversation.to_string())),
        (Fork { .. }, Event::Opened { conversation }) => (Continue(conversation.to_string()), Step::ForkTook(conversation.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields<'a>(started: bool, agent: Option<&'a str>, fork: Option<&'a str>) -> Fields<'a> {
        Fields { session_id: "S", started, agent_session_id: agent, fork_agent_session: fork }
    }

    #[test]
    fn the_pair_is_read_from_the_session_fields() {
        assert_eq!(Pair::of(fields(false, None, None)), Pair::Fresh("S".into()), "처음: 세션 id로 새 대화");
        assert_eq!(Pair::of(fields(false, Some("S"), None)), Pair::Fresh("S".into()), "띄웠지만 질문 없이 끝났다");
        assert_eq!(Pair::of(fields(true, None, None)), Pair::Continue("S".into()));
        assert_eq!(Pair::of(fields(true, Some("C"), None)), Pair::Continue("C".into()), "이어받은 세션·섞인 옛 세션");
        assert_eq!(Pair::of(fields(true, None, Some("A"))), Pair::Fork { from: "A".into(), to: "S".into() });
        assert_eq!(Pair::of(fields(false, Some("S"), Some("A"))), Pair::Fork { from: "A".into(), to: "S".into() }, "fork할 차례가 이긴다");
    }

    #[test]
    fn written_fields_read_back_as_the_same_pair() {
        for p in [Pair::Fresh("S".into()), Pair::Continue("C".into()), Pair::Fork { from: "A".into(), to: "S".into() }] {
            let w = p.fields();
            let back = Pair::of(Fields { session_id: "S", started: w.started, agent_session_id: w.agent_session_id.as_deref(), fork_agent_session: w.fork_agent_session.as_deref() });
            assert_eq!(back, p);
        }
        let w = Pair::forked(&Pair::Continue("A".into()), "B").unwrap().fields();
        assert_eq!(w, Written { started: true, agent_session_id: None, fork_agent_session: Some("A".into()) }, "fork한 대화를 받기 전에는 agentSessionId가 없다");
    }

    #[test]
    fn launching_picks_new_resume_or_fork() {
        let launch = |p: &Pair| step(p, Event::Launch);
        let fresh = Pair::Fresh("S".into());
        assert_eq!(launch(&fresh), (fresh.clone(), Step::Launch(Launch::New("S".into()))));
        let cont = Pair::Continue("C".into());
        assert_eq!(launch(&cont), (cont.clone(), Step::Launch(Launch::Resume("C".into()))));
        let fork = Pair::Fork { from: "A".into(), to: "B".into() };
        assert_eq!(launch(&fork), (fork.clone(), Step::Launch(Launch::Fork { from: "A".into(), to: "B".into() })), "첫 턴 끝까지는 띄울 때마다 fork");
    }

    /// 첫 턴 도중에 끊긴 fork: B 기록이 있으면 fork한 대화가 생긴 것이다 (다시 fork하지 않고 B를 잇는다, 이 세션의 fork는 B를 fork한다)
    #[test]
    fn a_recorded_fork_target_takes_the_fork() {
        let fork = Pair::Fork { from: "A".into(), to: "B".into() };
        let (next, s) = step(&fork, Event::ForkTargetRecorded);
        assert_eq!((next.clone(), s), (Pair::Continue("B".into()), Step::ForkTook("B".into())));
        assert_eq!(step(&next, Event::Launch).1, Step::Launch(Launch::Resume("B".into())));
        assert_eq!(next.fork_source(), Some("B"));
        let cont = Pair::Continue("C".into());
        assert_eq!(step(&cont, Event::ForkTargetRecorded), (cont.clone(), Step::Same), "fork가 아니면 아무것도");
    }

    #[test]
    fn a_turn_end_keeps_the_pair_takes_the_fork_or_splits() {
        let end = |p: &Pair, c| step(p, Event::TurnEnded { conversation: c });
        let cont = Pair::Continue("C".into());
        assert_eq!(end(&cont, "C"), (cont.clone(), Step::Same));
        assert_eq!(end(&cont, "X"), (cont.clone(), Step::Split("X".into())), "/clear");
        assert_eq!(end(&Pair::Fresh("S".into()), "X").1, Step::Split("X".into()));
        let fork = Pair::Fork { from: "A".into(), to: "B".into() };
        assert_eq!(end(&fork, "B"), (Pair::Continue("B".into()), Step::ForkTook("B".into())), "fork한 대화가 생겼다: 가르지 않는다");
        assert_eq!(end(&fork, "X"), (fork.clone(), Step::Split("X".into())), "첫 글이 /clear: fork는 다음에도");
        assert_eq!(end(&fork, "A").1, Step::Split("A".into()), "fork한 앞 대화로는 돌아가지 않는다");
    }

    /// 대화 id를 주는 에이전트 (ACP): 연 id를 적고 가르지 않는다. 그 뒤의 턴 끝은 그 id다. 열기 전에 끝난 세션은 다음에도 새로 연다
    #[test]
    fn an_agent_that_names_the_conversation_does_not_split() {
        let open = |p: &Pair, c| step(p, Event::Opened { conversation: c });
        assert_eq!(open(&Pair::Fresh("S".into()), "X"), (Pair::Fresh("X".into()), Step::Opened("X".into())));
        assert_eq!(open(&Pair::Continue("S".into()), "X"), (Pair::Continue("X".into()), Step::Opened("X".into())), "질문을 먼저 받아 두었다");
        assert_eq!(open(&Pair::Continue("X".into()), "X"), (Pair::Continue("X".into()), Step::Same), "이어 갔다");
        assert_eq!(open(&Pair::Fork { from: "A".into(), to: "S".into() }, "X"), (Pair::Continue("X".into()), Step::ForkTook("X".into())));
        assert_eq!(step(&Pair::Continue("X".into()), Event::TurnEnded { conversation: "X" }).1, Step::Same);

        assert_eq!(Pair::Continue("S".into()).unopened("S"), Pair::Fresh("S".into()), "질문을 보냈지만 대화가 열리지 않았다");
        assert_eq!(Pair::Continue("X".into()).unopened("S"), Pair::Continue("X".into()));
        assert_eq!(Pair::Fresh("S".into()).unopened("S"), Pair::Fresh("S".into()));
    }

    #[test]
    fn adopting_and_forking_make_pairs() {
        assert_eq!(Pair::adopted("A"), Pair::Continue("A".into()));
        assert_eq!(Pair::adopted_fork("A", "B"), Pair::Fork { from: "A".into(), to: "B".into() });
        assert_eq!(Pair::forked(&Pair::Continue("A".into()), "B"), Some(Pair::Fork { from: "A".into(), to: "B".into() }));
        assert_eq!(Pair::forked(&Pair::Fork { from: "A".into(), to: "B".into() }, "C"), Some(Pair::Fork { from: "A".into(), to: "C".into() }), "아직 fork할 차례인 세션의 fork는 같은 대화를 fork한다");
        assert_eq!(Pair::forked(&Pair::Fresh("S".into()), "B"), None, "대화가 없으면 fork하지 못한다");
        assert_eq!(Pair::Fork { from: "A".into(), to: "B".into() }.conversation(), "B", "fork하는 대화는 읽기만: 가진 것은 새 대화");
    }
}
