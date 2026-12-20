//! 작업 과정(Work)의 경계 규칙.
//!
//! 한 턴에서 그 턴을 연 글(사용자 글, 다른 세션이 보낸 글) 다음부터 그 턴의 마지막 에이전트 글 앞까지의 것(생각, 명령, 도구 호출, 중간
//! 글)을 한 묶음(Work)으로 본다. 화면은 이 묶음을 펼치거나 한 줄로 접거나 숨기고, 다른 세션의 대화를 읽는 쪽은 이 묶음을 빼고 읽을 수
//! 있다. 둘이 같은 규칙을 쓰도록 여기 한 곳에 둔다. 묶음은 보기일 뿐이다: 이벤트와 기록은 그대로 남는다.
//!
//! 규칙:
//! 1. 대화의 조각마다 [`WorkRole`]을 정한다 (이벤트는 [`EventBody::work_role`]).
//! 2. 턴은 `turn_ended`([`WorkRole::TurnEnd`])로 나뉜다. 끝나지 않은 마지막 턴(도는 턴)도 한 턴이다.
//! 3. 턴의 마지막 에이전트 글은 그 턴의 마지막 [`WorkRole::Work`] 조각 뒤의 글이다. 그 앞의 에이전트 글은 중간 글이라 Work에 든다.
//!    턴이 도는 동안은 지금까지의 마지막 글이 Work 밖에 보이다가, 그 뒤에 도구 호출이 오면 Work에 들어간다.
//! 4. Work 밖에 남는 것([`WorkRole::Outside`]: 사용자에게 묻는 것, 오류, 다른 세션에서 온 글 …)은 Work를 가른다. 그래서 한 턴에
//!    Work가 여럿일 수 있다 (권한 요청 앞과 뒤).
//! 5. 메시지가 아닌 CLI 출력([`WorkRole::Notice`])은 그 턴을 연 글([`WorkRole::Opener`])과 마지막 글 사이면 Work에 든다 (사용자 글 뒤
//!    훅 출력, 마지막 도구와 마지막 글 사이의 백그라운드 작업 알림). 도구 없이 답만 한 턴도 같다. 여는 글이나 에이전트 일 앞에 오면 그것이
//!    그 턴을 연 것이라(백그라운드 작업이 끝나 에이전트가 스스로 연 턴, 사용자 글 앞의 띄울 때 표준 에러) 밖이다. porchr 줄 같은 다른
//!    Outside는 턴을 열지 않는다. 마지막 글 뒤(멈춤 글 등)와 마지막 글이 없는 턴의 마지막 Work 뒤도 밖이다.
//!
//! [`work_spans`]가 조각 목록에서 Work 범위를 낸다.

use crate::acp::{parent_of, ContentChunk};
use crate::event::{AgentOutputKind, AutoContinueState, EventBody};
use serde_json::Value;
use std::ops::Range;

/// 대화 조각 하나가 Work 경계에서 하는 일 ([`work_spans`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkRole {
    /// 늘 Work 안: 생각, 도구 호출, 할 일 목록(`plan`), 서브에이전트 안쪽의 것 모두
    Work,
    /// 에이전트 글: 같은 턴에서 뒤에 [`WorkRole::Work`] 조각이 오면 중간 글이라 Work 안, 아니면 그 턴의 마지막 글이라 밖
    Text,
    /// 에이전트 CLI가 낸 것 가운데 메시지가 아닌 것 (백그라운드 작업 알림, 훅 출력, 표준 에러, CLI가 넣은 글, 같은 세션 서브에이전트가
    /// 보낸 글 …): 그 턴을 연 글(또는 에이전트 일) 뒤이고 그 턴의 마지막 글 앞이면 Work 안. 그 턴에서 여는 글·에이전트 일보다 앞이면 그것이
    /// 그 턴을 연 것이라 밖, 마지막 글 뒤도 밖이다. Text와 달리 앞의 글을 중간 글로 만들지 않는다
    Notice,
    /// 늘 Work 밖이고 Work를 가르며 턴을 여는 글: 사용자 글, 다른 porchr 세션이 보낸 글(우편함·sub 끝 보고·흐름 보고), 다른 CLI 세션에서
    /// 받은 글, 자동 이어 가기가 보낸 글(`continued`). 그 뒤의 Notice는 Work에 들 수 있다
    Opener,
    /// 늘 Work 밖이고 Work를 가르지만 턴을 열지 않는 것: 사용자에게 묻는 것(권한 요청, 질문, 계획 승인), 오류, porchr가 남긴 줄(`/clear`·
    /// fork·흐름 이어짐, 자동 이어 가기의 기다림·그만둠, agent spec 바꾸기, 이어받기, 앞 대화)
    Outside,
    /// 턴 끝 (`turn_ended`): 턴을 나눈다. 늘 Work 밖이다 (Work를 숨겨도 턴 끝 줄은 남는다)
    TurnEnd,
    /// 대화의 조각이 아닌 것 (상태, 사용량, 앞 도구 호출의 바뀐 부분, 앞 요청의 답, 목록 …): Work를 가르지 않고, 같은 Work의 조각
    /// 사이에 있으면 그 Work 안이다
    Skip,
}

impl WorkRole {
    /// 에이전트 CLI 출력(`agent_output`)의 역할: 서브에이전트 안쪽이면 Work, 다른 세션에서 받은 글이면 [`WorkRole::Opener`], 나머지는
    /// [`WorkRole::Notice`]. 같은 세션의 서브에이전트가 보낸 글(`_meta.porchr.peer.task`가 있는 `peer_message`)은 다른 세션의 글이 아니다
    pub fn of_output(kind: AgentOutputKind, meta: Option<&Value>) -> Self {
        if parent_of(meta).is_some() {
            return Self::Work;
        }
        let subagent = meta.and_then(|m| m.pointer("/porchr/peer/task")).and_then(Value::as_str).is_some_and(|t| !t.is_empty());
        match kind {
            AgentOutputKind::PeerMessage if !subagent => Self::Opener,
            _ => Self::Notice,
        }
    }

    /// 자동 이어 가기 줄(`auto_continue`)의 역할: 이어 갔다(`continued`, 그 글로 턴이 열린다)면 [`WorkRole::Opener`], 기다림·그만둠은 밖
    pub fn of_auto_continue(state: AutoContinueState) -> Self {
        match state {
            AutoContinueState::Continued => Self::Opener,
            _ => Self::Outside,
        }
    }

    /// 사용자 글·에이전트 글·생각 조각의 역할 (서브에이전트 안쪽이면 Work)
    fn of_chunk(c: &ContentChunk, own: Self) -> Self {
        if c.parent_tool_call_id().is_some() {
            Self::Work
        } else {
            own
        }
    }
}

impl EventBody {
    /// 서브에이전트 안쪽에서 나온 이벤트면 부모 도구 호출 id. 화면과 대화를 읽는 쪽은 이것을 부모 도구 호출 안의 것으로 본다: 부모가 있으면
    /// 대화의 조각이 아니라서, 백그라운드 서브에이전트의 것이 마지막 글 뒤에 와도 그 글은 마지막 글이다
    pub fn parent_tool_call_id(&self) -> Option<&str> {
        match self {
            Self::UserMessageChunk(c) | Self::AgentMessageChunk(c) | Self::AgentThoughtChunk(c) => c.parent_tool_call_id(),
            Self::ToolCall(t) => t.parent_tool_call_id(),
            Self::AgentOutput(o) => parent_of(o.meta.as_ref()),
            _ => None,
        }
    }

    /// 이 이벤트가 Work 경계에서 하는 일 ([`WorkRole`], 규칙은 이 모듈 머리)
    pub fn work_role(&self) -> WorkRole {
        use WorkRole::*;
        match self {
            Self::UserMessageChunk(c) => WorkRole::of_chunk(c, Opener),
            Self::SessionMessage(_) => Opener,
            Self::AutoContinue(a) => WorkRole::of_auto_continue(a.state),
            Self::AgentMessageChunk(c) => WorkRole::of_chunk(c, Text),
            Self::AgentThoughtChunk(_) | Self::ToolCall(_) | Self::Plan(_) => Work,
            Self::AgentOutput(o) => WorkRole::of_output(o.kind, o.meta.as_ref()),
            Self::TurnEnded(_) => TurnEnd,
            Self::PermissionRequest(_)
            | Self::ElicitationRequest(_)
            | Self::Error(_)
            | Self::SessionCleared(_)
            | Self::FlowHandoff(_)
            | Self::AgentSessionAdopted(_)
            | Self::PriorConversation(_)
            | Self::SessionForked(_)
            | Self::AgentSpec(_) => Outside,
            Self::ToolCallUpdate(_)
            | Self::PermissionResolved(_)
            | Self::ElicitationResolved(_)
            | Self::AvailableCommandsUpdate(_)
            | Self::UsageUpdate(_)
            | Self::SessionState(_)
            | Self::RateLimit(_)
            | Self::PromptSuggestion(_)
            | Self::AgentLaunch(_)
            | Self::SessionRenamed(_)
            | Self::TurnRewound(_)
            | Self::AvailableModels(_) => Skip,
        }
    }
}

/// 조각 목록(대화 차례)에서 Work 범위들 (`roles`의 번호, 차례대로, 겹치지 않는다). 범위는 늘 Work·Text·Notice 조각에서 시작하고 끝난다
/// (사이의 [`WorkRole::Skip`]은 든다). 규칙은 이 모듈 머리
pub fn work_spans(roles: &[WorkRole]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < roles.len() {
        let to = roles[from..].iter().position(|r| *r == WorkRole::TurnEnd).map_or(roles.len(), |p| from + p);
        turn_spans(roles, from..to, &mut out);
        from = to + 1;
    }
    out
}

/// 턴 하나(`turn`: `turn_ended`는 빼고)의 Work 범위
fn turn_spans(roles: &[WorkRole], turn: Range<usize>, out: &mut Vec<Range<usize>>) {
    // 마지막 Work 조각 뒤의 글이 그 턴의 마지막 글이다 (Work가 없으면 턴의 글이 모두 마지막 글이다)
    let last = turn.clone().rev().find(|&i| roles[i] == WorkRole::Work);
    // Work가 될 수 있는 곳의 끝: 마지막 글의 처음 앞까지 (마지막 Work와 마지막 글 사이, Work가 없으면 여는 글과 마지막 글 사이의 Notice도
    // 든다). 마지막 글이 없으면 마지막 Work까지 (그 뒤의 Notice는 멈춤 글처럼 일 뒤에 온 것이다), Work도 없으면 없다
    let from = last.map_or(turn.start, |l| l + 1);
    let Some(end) = (from..turn.end).find(|&i| roles[i] == WorkRole::Text).or(last.map(|l| l + 1)) else { return };
    // 이 턴을 연 것(여는 글이나 에이전트 일)이 있었나: 그 앞의 Notice는 그것이 그 턴을 연 것이다 (porchr 줄 같은 Outside는 턴을 열지 않는다)
    let mut opened = false;
    // 지금 범위의 첫 조각과 마지막 조각 (Skip은 범위를 열거나 닫지 않는다)
    let mut span: Option<(usize, usize)> = None;
    for (i, role) in roles.iter().enumerate().take(end).skip(turn.start) {
        let inside = match role {
            WorkRole::Work | WorkRole::Text => true,
            WorkRole::Notice => opened,
            WorkRole::Skip => continue,
            WorkRole::Opener | WorkRole::Outside | WorkRole::TurnEnd => false,
        };
        opened |= matches!(role, WorkRole::Work | WorkRole::Text | WorkRole::Opener);
        if inside {
            span = Some(span.map_or((i, i), |(a, _)| (a, i)));
        } else if let Some((a, b)) = span.take() {
            out.push(a..b + 1);
        }
    }
    if let Some((a, b)) = span {
        out.push(a..b + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::WorkRole::{self, *};
    use super::*;
    use serde_json::json;

    fn spans(roles: &[WorkRole]) -> Vec<Range<usize>> {
        work_spans(roles)
    }

    #[test]
    fn work_is_between_the_opening_and_the_last_text() {
        // 사용자 글, 생각, 중간 글, 도구, 마지막 글, 턴 끝
        assert_eq!(spans(&[Opener, Work, Text, Work, Text, TurnEnd]), vec![1..4]);
        // 마지막 글이 여럿 조각이어도 모두 밖
        assert_eq!(spans(&[Opener, Work, Text, Text, TurnEnd]), vec![1..2]);
        // Work가 없으면 글은 모두 밖
        assert_eq!(spans(&[Opener, Text, Text, TurnEnd]), Vec::<Range<usize>>::new());
        // 마지막 글이 없는 턴(멈춤 등)은 끝까지 Work
        assert_eq!(spans(&[Opener, Text, Work, TurnEnd]), vec![1..3]);
    }

    #[test]
    fn running_turn_keeps_the_latest_text_until_a_tool_follows() {
        // 도는 턴: 지금까지의 마지막 글은 밖
        assert_eq!(spans(&[Opener, Work, Text]), vec![1..2]);
        // 그 뒤에 도구 호출이 오면 그 글도 Work에
        assert_eq!(spans(&[Opener, Work, Text, Work]), vec![1..4]);
    }

    #[test]
    fn turns_are_separate() {
        let r = [Opener, Work, Text, TurnEnd, Opener, Work, Work, Text, TurnEnd];
        assert_eq!(spans(&r), vec![1..2, 5..7]);
    }

    #[test]
    fn outside_pieces_split_the_work() {
        // 도구, 권한 요청, 중간 글, 도구, 마지막 글
        assert_eq!(spans(&[Opener, Work, Outside, Text, Work, Text, TurnEnd]), vec![1..2, 3..5]);
        // 묻는 것 앞의 중간 글도 Work (마지막 글이 아니다)
        assert_eq!(spans(&[Opener, Work, Text, Outside, Work, Text]), vec![1..3, 4..5]);
        // 답을 기다리는 동안(뒤에 Work가 아직 없다) 묻는 것 앞의 글은 밖
        assert_eq!(spans(&[Opener, Work, Text, Outside]), vec![1..2]);
    }

    #[test]
    fn notices_open_the_turn_or_sit_inside_the_work() {
        // 백그라운드 작업 알림으로 에이전트가 스스로 연 턴: 알림은 밖
        assert_eq!(spans(&[TurnEnd, Notice, Work, Text, TurnEnd]), vec![2..3]);
        // 첫 턴 맨 앞(사용자 글 앞)의 띄울 때 표준 에러도 그 턴을 연 것이라 밖
        assert_eq!(spans(&[Notice, Opener, Notice, Work, Text]), vec![2..4]);
        // 사용자 글 바로 뒤 훅 출력은 여는 글과 마지막 글 사이라 Work 안
        assert_eq!(spans(&[Opener, Notice, Work, Text]), vec![1..3]);
        // 마지막 도구와 마지막 글 사이의 알림도 Work 안
        assert_eq!(spans(&[Opener, Work, Notice, Text, TurnEnd]), vec![1..3]);
        assert_eq!(spans(&[Opener, Work, Notice, Skip, Notice, Text, Notice]), vec![1..5]);
        // 마지막 글이 없으면 마지막 도구 뒤 알림(멈춤 글 등)은 밖
        assert_eq!(spans(&[Opener, Work, Notice, TurnEnd]), vec![1..2]);
        // 도는 턴: 마지막 도구 뒤 알림은 아직 밖, 글이 오면 든다
        assert_eq!(spans(&[Opener, Work, Notice]), vec![1..2]);
        assert_eq!(spans(&[Opener, Work, Notice, Text]), vec![1..3]);
        // 에이전트 일 사이의 알림은 Work 안
        assert_eq!(spans(&[Opener, Work, Notice, Work, Text]), vec![1..4]);
        // 마지막 글 뒤의 알림(멈춤 글 등)은 앞의 글을 중간 글로 만들지 않는다
        assert_eq!(spans(&[Opener, Work, Text, Notice, TurnEnd]), vec![1..2]);
        // 묻는 것 뒤 에이전트 일 사이의 알림도 Work 안 (이 턴에 이미 에이전트 일이 있었다)
        assert_eq!(spans(&[Opener, Work, Outside, Notice, Work, Text]), vec![1..2, 3..5]);
    }

    #[test]
    fn notices_in_a_turn_without_work() {
        // 도구 없이 답만 한 턴도 여는 글과 마지막 글 사이의 알림(훅 출력, 스킬 본문)은 Work
        assert_eq!(spans(&[Opener, Notice, Text, TurnEnd]), vec![1..2]);
        // 마지막 글 사이·뒤의 알림은 밖, 글도 없으면 Work도 없다
        assert_eq!(spans(&[Opener, Text, Notice, Text, Notice, TurnEnd]), Vec::<Range<usize>>::new());
        assert_eq!(spans(&[Opener, Notice, TurnEnd]), Vec::<Range<usize>>::new());
        // 도는 턴: 글이 아직 없으면 밖
        assert_eq!(spans(&[Opener, Notice]), Vec::<Range<usize>>::new());
    }

    #[test]
    fn only_openers_open_the_turn() {
        // 쉬는 동안 남은 porchr 줄(spec 바꿈 등) 뒤에 에이전트가 스스로 연 턴: 그 턴을 연 알림은 밖
        let r = [Opener, Work, Text, TurnEnd, Outside, Notice, Work, Text, TurnEnd];
        assert_eq!(spans(&r), vec![1..2, 6..7]);
        // 이어받기 줄 뒤 사용자 글 앞의 표준 에러도 그 턴을 연 것이라 밖
        assert_eq!(spans(&[Outside, Notice, Opener, Work, Text, TurnEnd]), vec![3..4]);
        // 여는 글이 Work를 가른다
        assert_eq!(spans(&[Opener, Work, Opener, Work, Text]), vec![1..2, 3..4]);
    }

    #[test]
    fn skips_do_not_open_close_or_split() {
        // 범위 안의 Skip은 든다, 범위 끝 뒤의 Skip은 들지 않는다
        assert_eq!(spans(&[Opener, Skip, Work, Skip, Work, Skip, Text, Skip, TurnEnd]), vec![2..5]);
        // Skip은 턴을 열지 않는다
        assert_eq!(spans(&[Skip, Notice, Work, Text]), vec![2..3]);
        // Skip만 있는 턴
        assert_eq!(spans(&[Skip, Skip, TurnEnd, Skip]), Vec::<Range<usize>>::new());
        // 빈 목록
        assert_eq!(spans(&[]), Vec::<Range<usize>>::new());
    }

    #[test]
    fn event_roles() {
        let ev = |v: serde_json::Value| serde_json::from_value::<EventBody>(v).unwrap().work_role();
        let text = |kind: &str, meta: serde_json::Value| ev(json!({"kind": kind, "payload": {"content": {"type": "text", "text": "x"}, "_meta": meta}}));
        assert_eq!(text("user_message_chunk", json!(null)), Opener);
        assert_eq!(text("agent_message_chunk", json!(null)), Text);
        assert_eq!(text("agent_thought_chunk", json!(null)), Work);
        // 서브에이전트 안쪽은 모두 Work
        let inner = json!({"porchr": {"parentToolCallId": "t1"}});
        assert_eq!(text("agent_message_chunk", inner.clone()), Work);
        assert_eq!(text("user_message_chunk", inner.clone()), Work);
        assert_eq!(ev(json!({"kind": "tool_call", "payload": {"toolCallId": "t1", "title": "Read"}})), Work);
        assert_eq!(ev(json!({"kind": "tool_call_update", "payload": {"toolCallId": "t1", "status": "completed"}})), Skip);
        assert_eq!(ev(json!({"kind": "plan", "payload": {"entries": []}})), Work);
        assert_eq!(ev(json!({"kind": "turn_ended", "payload": {"stopReason": "end_turn", "isError": false}})), TurnEnd);
        assert_eq!(ev(json!({"kind": "error", "payload": {"message": "x"}})), Outside);
        let output = |kind: &str, meta: serde_json::Value| ev(json!({"kind": "agent_output", "payload": {"kind": kind, "source": "s", "raw": {}, "_meta": meta}}));
        assert_eq!(output("task_notification", json!(null)), Notice);
        assert_eq!(output("stderr", json!(null)), Notice);
        assert_eq!(output("hook", inner), Work);
        // 다른 세션에서 받은 글은 밖, 같은 세션 서브에이전트가 보낸 글은 알림
        assert_eq!(output("peer_message", json!({"porchr": {"peer": {"cli": "Claude Code", "from": "x"}}})), Opener);
        assert_eq!(output("peer_message", json!({"porchr": {"peer": {"cli": "Claude Code", "task": "a1"}}})), Notice);
        assert_eq!(output("future_kind", json!(null)), Notice);
        // 턴을 여는 글과 열지 않는 porchr 줄
        let msg = ev(json!({"kind": "session_message", "payload": {"messageId": "m", "fromSessionId": "s", "kind": "result", "text": "x", "sentTs": 1}}));
        assert_eq!(msg, Opener);
        let auto = |state: &str| ev(json!({"kind": "auto_continue", "payload": {"state": state, "resetsAt": 1, "maxAttempts": 3}}));
        assert_eq!(auto("continued"), Opener);
        assert_eq!(auto("waiting"), Outside);
        assert_eq!(auto("stopped"), Outside);
        assert_eq!(ev(json!({"kind": "session_forked", "payload": {"forkedTo": "s2"}})), Outside);
        assert_eq!(ev(json!({"kind": "permission_resolved", "payload": {"requestId": "r", "decision": "allow", "by": "core"}})), Skip);
    }

    #[test]
    fn of_output_matches_event_roles() {
        // 화면이 받은 출력 블록(종류·_meta)으로 정한 역할과 이벤트의 역할이 같다
        let meta = json!({"porchr": {"peer": {"cli": "Claude Code", "from": "x"}}});
        assert_eq!(WorkRole::of_output(AgentOutputKind::PeerMessage, Some(&meta)), Opener);
        assert_eq!(WorkRole::of_output(AgentOutputKind::Stderr, None), Notice);
    }
}
