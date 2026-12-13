//! 세션 상태 바뀜 표: 지금 상태 × 일어난 일 → 다음 상태. 세션의 상태는 이 표로만 바뀐다 ([`crate::session::Session::on`]).
//! 상태가 무엇인가는 `porchr_proto::SessionState` (쉼·도는 중·답 대기·끝남)
//!
//! | 일어난 일 | 쉼 | 도는 중 | 답 대기 | 끝남 |
//! |---|---|---|---|---|
//! | 턴이 열렸다 [`Happening::TurnOpened`] | 도는 중 | 도는 중 | 도는 중 | 도는 중 |
//! | 물었다 [`Happening::AgentAsked`] | — | 답 대기 | 답 대기 | — |
//! | 다 답했다 [`Happening::AllAnswered`] | — | — | 도는 중 | — |
//! | 턴이 끝났다, 쉼을 미루지 않는다 [`Happening::TurnEnded`] | 쉼 | 쉼 | 쉼 | 쉼 |
//! | 턴이 끝났다, 되감기·spec 답을 기다린다 | — | — | — | — |
//! | 미룬 쉼의 기다림이 끝났다, 다른 기다림 없음 [`Happening::HoldReleased`] | — | 쉼 | 쉼 | — |
//! | 미룬 쉼의 기다림이 끝났다, 다른 기다림 남음 | — | — | — | — |
//! | 되감기 답을 기다리는데 에이전트가 턴을 열었다 [`Happening::TurnPreempted`] | 쉼 | 쉼 | 쉼 | 쉼 |
//! | 글을 보내지 못했다 [`Happening::SendFailed`] | 쉼 | 쉼 | 쉼 | 쉼 |
//! | 프로세스가 없다 (끝났다, 띄우지 못했다) [`Happening::ProcessGone`] | 끝남 | 끝남 | 끝남 | 끝남 |
//! | 글 없이 띄웠다 [`Happening::LaunchedIdle`] | — | — | — | 쉼 |
//! | `/clear`로 앞 세션의 프로세스를 받았다 [`Happening::ProcessAdopted`] | 쉼 | 쉼 | 쉼 | 쉼 |
//! | `/clear`로 프로세스를 넘겼다, 대화가 남았다 [`Happening::ProcessHandedOver`] | 끝남 | 끝남 | 끝남 | 끝남 |
//! | `/clear`로 프로세스를 넘겼다, 대화가 남지 않았다 | 쉼 | 쉼 | 쉼 | 쉼 |
//! | 코어가 다시 떴다 (원본의 마지막 상태) [`Happening::CoreRestarted`] | 끝남 | 끝남 | 끝남 | — |
//!
//! "—"는 그대로. 쉼과 끝남의 차이: 끝남은 프로세스가 없어 다음 글 때 이어 가기로 띄운다. 쉼은 프로세스가 기다리는 중이거나, `/clear`가
//! 대화를 남기지 않아 다음에 그 id로 새로 연다. 같은 상태로 바뀌면 이벤트를 남기지 않는다

use porchr_proto::SessionState;

/// 상태를 바꿀 수 있는 일
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Happening {
    /// 턴이 열렸다: 사용자 글, 우편함 글, 사용량 한도 뒤 이어 가기, 에이전트가 스스로 연 턴
    TurnOpened,
    /// 에이전트(또는 흐름의 사용자의 문으로 코어)가 권한·질문을 물었다. 턴 밖이면 그 전에 턴을 연다
    AgentAsked,
    /// 남은 물음이 없다 (답했거나 거뒀다)
    AllAnswered,
    /// 턴이 끝났다. `held`: 되감기 답·spec 보내기 답을 기다려 쉼을 그 답 뒤로 미룬다
    TurnEnded { held: bool },
    /// 미룬 쉼의 기다림 하나(되감기 답·spec 보내기 답)가 끝났다. `other_held`: 다른 기다림이 남았다 (쉼은 그쪽이 둔다)
    HoldReleased { other_held: bool },
    /// 되감기 답을 기다리는 동안 에이전트가 새 턴을 열었다: 앞 턴을 쉼으로 닫는다 (바로 뒤에 새 턴이 열린다)
    TurnPreempted,
    /// 떠 있는 프로세스에 글을 보내지 못했다
    SendFailed,
    /// 프로세스가 끝났거나 없다 (띄우지 못했다, 보낼 때 없었다, `/clear`로 가른 새 세션에 넘길 프로세스가 없었다)
    ProcessGone,
    /// 글 없이 띄웠다 (권한 모드 바꾸기, 이어받기의 앞 대화 받기): 프로세스가 있으니 쉼
    LaunchedIdle,
    /// `/clear`로 가른 새 세션이 앞 세션의 프로세스를 받았다 (턴 밖이다)
    ProcessAdopted,
    /// `/clear`로 프로세스를 새 세션에 넘겼다. `saved`: 앞 대화가 에이전트 기록에 남았다 (다음에 이어 간다). 남지 않았으면 다음에 그 id로 새로 연다
    ProcessHandedOver { saved: bool },
    /// 코어가 다시 떴다: 지난 코어가 남긴 마지막 상태에서 (프로세스는 지난 코어와 같이 끝났다)
    CoreRestarted,
}

/// 다음 상태. 그대로면 `None`
pub(crate) fn next(now: SessionState, h: Happening) -> Option<SessionState> {
    use Happening::*;
    use SessionState::*;
    let in_turn = now.in_turn();
    let to = match h {
        TurnOpened => Running,
        AgentAsked if in_turn => AwaitingPermission,
        AgentAsked => return None,
        AllAnswered if now == AwaitingPermission => Running,
        AllAnswered => return None,
        TurnEnded { held: false } => Idle,
        TurnEnded { held: true } => return None,
        HoldReleased { other_held: false } if in_turn => Idle,
        HoldReleased { .. } => return None,
        TurnPreempted | SendFailed | ProcessAdopted => Idle,
        ProcessGone => Exited,
        LaunchedIdle if now == Exited => Idle,
        LaunchedIdle => return None,
        ProcessHandedOver { saved: true } => Exited,
        ProcessHandedOver { saved: false } => Idle,
        CoreRestarted => Exited,
    };
    (to != now).then_some(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Happening::*;
    use SessionState::*;

    const STATES: [SessionState; 4] = [Idle, Running, AwaitingPermission, Exited];

    /// 표의 한 줄: 쉼·도는 중·답 대기·끝남에서의 다음 상태 (그대로면 지금 상태)
    fn row(h: Happening) -> [SessionState; 4] {
        STATES.map(|s| next(s, h).unwrap_or(s))
    }

    #[test]
    fn the_table() {
        assert_eq!(row(TurnOpened), [Running, Running, Running, Running]);
        assert_eq!(row(AgentAsked), [Idle, AwaitingPermission, AwaitingPermission, Exited]);
        assert_eq!(row(AllAnswered), [Idle, Running, Running, Exited]);
        assert_eq!(row(TurnEnded { held: false }), [Idle, Idle, Idle, Idle]);
        assert_eq!(row(TurnEnded { held: true }), STATES);
        assert_eq!(row(HoldReleased { other_held: false }), [Idle, Idle, Idle, Exited]);
        assert_eq!(row(HoldReleased { other_held: true }), STATES);
        assert_eq!(row(TurnPreempted), [Idle, Idle, Idle, Idle]);
        assert_eq!(row(SendFailed), [Idle, Idle, Idle, Idle]);
        assert_eq!(row(ProcessGone), [Exited, Exited, Exited, Exited]);
        assert_eq!(row(LaunchedIdle), [Idle, Running, AwaitingPermission, Idle]);
        assert_eq!(row(ProcessAdopted), [Idle, Idle, Idle, Idle]);
        assert_eq!(row(ProcessHandedOver { saved: true }), [Exited, Exited, Exited, Exited]);
        assert_eq!(row(ProcessHandedOver { saved: false }), [Idle, Idle, Idle, Idle]);
        assert_eq!(row(CoreRestarted), [Exited, Exited, Exited, Exited]);
    }

    #[test]
    fn same_state_is_no_change() {
        for s in STATES {
            for h in [TurnOpened, TurnEnded { held: false }, ProcessGone, SendFailed] {
                if let Some(to) = next(s, h) {
                    assert_ne!(to, s, "{h:?} {s:?}");
                }
            }
        }
    }

    /// 프로세스가 있는 세션의 한 턴: 연다 → 묻는다 → 답한다 → 끝난다
    #[test]
    fn a_turn() {
        let mut s = Idle;
        for (h, want) in [(TurnOpened, Running), (AgentAsked, AwaitingPermission), (AllAnswered, Running), (TurnEnded { held: false }, Idle)] {
            s = next(s, h).unwrap();
            assert_eq!(s, want, "{h:?}");
        }
        assert_eq!(next(s, ProcessGone), Some(Exited));
        assert_eq!(next(Exited, LaunchedIdle), Some(Idle));
    }

    /// 되감기 답을 기다리며 쉼을 미룬 턴: 턴 끝에는 그대로, 답이 오면 쉼
    #[test]
    fn held_turn_end() {
        assert_eq!(next(Running, TurnEnded { held: true }), None);
        assert_eq!(next(Running, HoldReleased { other_held: true }), None);
        assert_eq!(next(Running, HoldReleased { other_held: false }), Some(Idle));
    }
}
