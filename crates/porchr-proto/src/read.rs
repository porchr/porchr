//! `session.read`: 세션의 대화를 턴마다 평문 조각으로 읽는다 (다른 세션의 대화를 읽는 porchr MCP 도구 `session_read`).
//!
//! 기본은 작업 과정(Work: 생각·도구 호출·중간 글)을 뺀 것이다: 턴을 연 글(사용자 글, 다른 세션이 보낸 글), 그 턴의 마지막 에이전트 글,
//! 사용자에게 묻는 것(권한 요청·질문)과 그 답, 오류. 경계는 화면이 작업 과정을 숨길 때와 같은 규칙이다 ([`crate::work_spans`]).
//! 글은 기록에 있는 그대로다 (줄이거나 고치지 않는다). 서브에이전트 안쪽의 것과 porchr가 남긴 줄(spec 바꿈, 이어받기 …)은 넣지 않는다.

use crate::rpc::TurnEnd;
use crate::{SessionState, ToolCallStatus};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `session.read`
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionReadParams {
    /// 읽을 세션 (앞 4글자 이상)
    pub session_id: String,
    /// 가장 최근 턴부터 몇 턴 (없으면 5, 가장 많이 50)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    /// 이 번호의 턴 앞까지만 읽는다 (더 앞으로 갈 때: 앞 결과의 첫 턴 번호). 없으면 가장 최근 턴까지
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_turn: Option<u32>,
    /// 작업 과정의 조각도 준다 (생각, 도구 호출의 제목과 상태, 할 일 목록, 중간 글, 메시지가 아닌 CLI 출력). 도구의 입력·출력은 넣지 않는다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work: bool,
    /// 준 턴들의 글이 이 글자 수를 넘지 않게 오래된 턴부터 통째로 뺀다 (턴을 자르지 않는다: 가장 최근 턴 하나는 넘어도 다 준다). 없으면 빼지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<u32>,
    /// porchr MCP 서버가 준다 (오류 글을 영어로)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `session.read`의 결과
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionReadResult {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    pub state: SessionState,
    /// 이 세션의 턴 수 (도는 턴도. 사용자가 되감은 턴은 빼고)
    pub total_turns: u32,
    /// 턴 차례대로
    pub turns: Vec<ReadTurn>,
    /// 마지막 턴이 끝난 뒤 아직 다음 턴이 열리지 않은 동안 온 것: 오류, 사용자의 답을 기다리는 권한 요청(잡아 둔 우편함 글)·질문.
    /// 가장 최근 턴까지 읽을 때만 (다음 턴이 열리면 그 턴의 조각이 된다)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<ReadPiece>,
    /// porchr 밖에서 만든 대화를 이어받은 세션이다: 이어받기 전의 대화는 여기에 없다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prior_conversation: bool,
    /// 이 세션은 다른 porchr 세션을 fork한 것이다: 그 앞의 대화는 여기에 없고 그 세션에 있다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
}

/// 턴 하나
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadTurn {
    /// 그 세션의 몇째 턴 (1부터)
    pub turn: u32,
    /// 그 턴을 연 글의 seq (여는 글이 없이 에이전트가 스스로 연 턴이면 그 턴의 첫 이벤트)
    pub turn_start_seq: u64,
    /// 그 턴의 `turn_ended` seq. 도는 턴이면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// 끝난 까닭 (porchr가 나눈 것). 도는 턴이면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<TurnEnd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// 대화 차례대로
    pub pieces: Vec<ReadPiece>,
    /// 넣지 않은 작업 과정의 조각 수 (`work`로 읽으면 모두 0)
    #[serde(default, skip_serializing_if = "WorkCount::is_empty")]
    pub left_out: WorkCount,
}

/// 작업 과정의 조각 수
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkCount {
    #[serde(default)]
    pub thoughts: u32,
    #[serde(default)]
    pub tools: u32,
    /// 중간 글
    #[serde(default)]
    pub messages: u32,
    /// 그 밖 (할 일 목록, 메시지가 아닌 CLI 출력)
    #[serde(default)]
    pub others: u32,
}

impl WorkCount {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// 대화 조각 하나
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadPiece {
    pub kind: ReadPieceKind,
    /// 그 조각을 만든 첫 이벤트의 seq
    pub seq: u64,
    /// 글 그대로. 도구 호출·권한 요청은 그 도구의 제목, 질문은 질문과 고를 것
    pub text: String,
    /// 작업 과정 안의 조각이다 (`work`로 읽을 때만 온다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work: bool,
    /// 보낸 이: 다른 porchr 세션이면 그 세션 id, 다른 CLI 세션이면 그 이름이나 주소
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// 권한 요청·질문의 답. 아직 답하지 않았으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// 권한 요청·질문을 사용자가 답한 것이 아니라 에이전트나 코어가 닫았다 (턴이 멈췄다 등)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    /// 도구 호출의 상태
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReadPieceKind {
    /// 사용자 글
    User,
    /// 다른 porchr 세션이 보낸 글 (우편함, sub의 끝 보고, 흐름의 앞 단계 보고)
    SessionMessage,
    /// 다른 CLI 세션에서 받은 글
    PeerMessage,
    /// 사용량 한도가 풀려 porchr가 이어 간 글
    AutoContinue,
    /// 에이전트 글
    Agent,
    Thought,
    Tool,
    /// 할 일 목록
    Plan,
    /// 메시지가 아닌 에이전트 CLI 출력
    Output,
    /// 에이전트가 사용자에게 물은 질문
    Question,
    /// 권한 요청
    Permission,
    Error,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_shapes_leave_out_empty_fields() {
        let p: SessionReadParams = serde_json::from_value(json!({"sessionId": "s"})).unwrap();
        assert_eq!((p.turns, p.before_turn, p.work, p.max_chars), (None, None, false, None));
        let piece = ReadPiece { kind: ReadPieceKind::User, seq: 3, text: "안녕".into(), work: false, from: None, answer: None, closed: false, status: None };
        let t = ReadTurn { turn: 1, turn_start_seq: 2, seq: None, end: None, stop_reason: None, pieces: vec![piece], left_out: WorkCount::default() };
        assert_eq!(serde_json::to_value(&t).unwrap(), json!({"turn": 1, "turnStartSeq": 2, "pieces": [{"kind": "user", "seq": 3, "text": "안녕"}]}));
        let p: ReadPiece = serde_json::from_value(json!({"kind": "later", "seq": 1, "text": ""})).unwrap();
        assert_eq!(p.kind, ReadPieceKind::Unknown);
    }
}
