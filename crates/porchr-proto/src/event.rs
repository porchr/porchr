//! 이벤트 봉투와 종류.
//!
//! 봉투: `{seq, sessionId, ts, kind, payload}`. `kind`와 `payload`는 ACP v1 `session/update`를 따르고,
//! ACP에 없는 것은 porchr 확장이다. 받는 쪽은 모르는 `kind`를 무시한다 ([`RawEvent::typed`]).

use crate::acp::{
    AvailableCommandsUpdate, ContentChunk, ElicitationAction, ElicitationSchema, ElicitationValue, Plan, ToolCall, ToolCallUpdate,
    UsageUpdate,
};
use crate::session::{Decision, PendingElicitation, PendingPermission, RateLimit, SessionStatePatch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 이벤트 봉투. `seq`는 세션마다 1부터 늘어나는 정수이고 2^53을 넘지 않는다 (JavaScript 정밀도).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub seq: u64,
    pub session_id: String,
    /// 유닉스 시각 (밀리초)
    pub ts: u64,
    #[serde(flatten)]
    pub body: EventBody,
}

/// 종류를 아직 풀지 않은 이벤트. 클라이언트는 이것으로 받고 [`RawEvent::typed`]로 푼다.
/// 모르는 종류(더 새 코어가 보낸 것)는 `None`이라 무시하면 된다 (버전 규칙).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawEvent {
    pub seq: u64,
    pub session_id: String,
    pub ts: u64,
    pub kind: String,
    #[serde(default)]
    pub payload: Value,
}

impl RawEvent {
    pub fn typed(&self) -> Option<Event> {
        let body = serde_json::from_value::<EventBody>(serde_json::json!({ "kind": self.kind, "payload": self.payload })).ok()?;
        Some(Event { seq: self.seq, session_id: self.session_id.clone(), ts: self.ts, body })
    }
}

/// 이벤트 종류. 이름(`kind`)은 snake_case이고, ACP에 있는 것은 ACP 이름 그대로다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum EventBody {
    // ── ACP v1 session/update ──────────────────────────────
    /// 사용자가 보낸 글
    UserMessageChunk(ContentChunk),
    AgentMessageChunk(ContentChunk),
    AgentThoughtChunk(ContentChunk),
    ToolCall(ToolCall),
    ToolCallUpdate(ToolCallUpdate),
    Plan(Plan),
    AvailableCommandsUpdate(AvailableCommandsUpdate),
    UsageUpdate(UsageUpdate),

    // ── porchr 확장 ────────────────────────────────────────
    /// 세션 상태. 바뀐 필드만 담는다
    SessionState(SessionStatePatch),
    /// 권한 요청. 붙어 있는 UI가 모두 보고, 아무나 `session.permission.respond`로 답한다
    PermissionRequest(PermissionRequest),
    PermissionResolved(PermissionResolved),
    /// 에이전트가 사용자에게 묻는다 (ACP `elicitation/create` form 모드를 이벤트로). 권한 요청처럼 아무 UI나
    /// `session.elicitation.respond`로 답한다. 기다리는 동안 세션은 `awaiting_permission`이다
    ElicitationRequest(ElicitationRequest),
    ElicitationResolved(ElicitationResolved),
    TurnEnded(TurnEnded),
    /// 구독 사용률 (5시간·7일). ACP `usage_update`는 문맥 사용량이라 따로 둔다
    RateLimit(RateLimit),
    Error(ErrorEvent),
    /// 에이전트가 짐작한 사용자의 다음 질문 (Claude `--prompt-suggestions`). 턴이 끝난 뒤에 올 때가 있다.
    /// UI는 입력창이 비었을 때 흐리게 보인다. 다음 턴이 시작되면 낡은 것이다
    PromptSuggestion(PromptSuggestion),
    /// 에이전트 CLI가 낸 것 가운데 메시지 모양이 아닌 것. 백그라운드 작업 알림, 훅 출력, CLI가 넣은
    /// 사용자 쪽 글, 표준 에러, porchr가 모르는 출력 전부. UI는 흐린 한 줄로 그리고 펴면 전부 보인다
    AgentOutput(AgentOutput),
    /// porchr가 에이전트 CLI를 띄우며 더한 것: 인자, 뺀 환경 변수 이름, MCP 서버와 안내 글.
    /// 띄울 때마다 남긴다. porchr-ui는 대화에 그리지 않는다 (사용자는 기록과 코어 docs/guide.ko.md로 확인한다)
    AgentLaunch(AgentLaunch),
    /// 에이전트가 새 대화를 열어(Claude `/clear`) porchr 세션이 갈렸다. 앞 세션 끝(`clearedTo`)과 새 세션 맨 앞
    /// (`clearedFrom`)에 하나씩. UI는 서로를 가리키는 한 줄로 그린다
    SessionCleared(SessionCleared),
    /// 다른 porchr 세션이 보낸 글이 이 세션에 닿았다 (세션 우편함). 그 글로 턴을 시작할 때 턴 맨 앞에 글마다 하나
    /// (쌓인 글은 한 턴에 묶는다). 에이전트에는 porchr가 붙인 틀과 같이 간다 (틀은 docs/guide.ko.md "porchr가 claude에 더하는 것", 보낸 줄은 원본에)
    SessionMessage(SessionMessage),
    /// 흐름의 단계가 다음 단계로 넘어갔다. 앞 단계 세션 끝(넘긴 턴이 끝난 뒤)과 다음 단계 세션 맨 앞에 하나씩
    FlowHandoff(crate::FlowHandoff),
    /// 사용량 한도로 멈춘 턴을 한도가 풀리면 porchr가 이어 간다 (Claude Code 터미널의 자동 이어 가기를 따라간다):
    /// 기다리기 시작(`waiting`), 이어 갔다(`continued`, 보낸 글 그대로), 이어 가지 않는다(`stopped`, 까닭). UI는 대화의 한 줄로 그린다
    AutoContinue(AutoContinue),
    /// 세션 이름이 바뀌었다 (`session.rename`). 기록용이다: UI는 대화에 그리지 않아도 된다
    SessionRenamed(SessionRenamed),
    /// 이 세션이 porchr 밖에서 만든 에이전트 세션을 이어받았다 (`session.adopt`). 이어받은 세션 맨 앞에 하나
    AgentSessionAdopted(AgentSessionAdopted),
    /// 에이전트 CLI가 내보낸 앞 대화 (Claude 제어 요청 `export_conversation`): 이어받은 세션에서 porchr 밖의 대화를 보이려고.
    /// 글은 CLI가 준 그대로다 (에이전트 출력은 편집하지 않는다). UI는 블록 하나로 그린다 ("Claude Code가 내보낸 앞 대화")
    PriorConversation(PriorConversation),
    /// porchr 세션을 fork했다 (`session.fork`): 앞 세션 끝(`forkedTo`)과 새 세션 맨 앞(`forkedFrom`)에 하나씩.
    /// UI는 서로를 가리키는 한 줄로 그린다 (`session_cleared`와 같이)
    SessionForked(SessionForked),
    /// 사용자가 멈춘 턴을 에이전트의 대화에서 되감았다 (`session.cancel`의 `allowRewind`). 그 턴의 `turn_ended` 뒤, 다음 턴이 열리기 전에
    /// 온다. 에이전트는 그 글을 모른다. 이벤트·원본 기록은 지우지 않는다 (사용자 글·멈춤도 그대로 남는다). UI는 `promptSeq`의 이벤트부터
    /// 이 이벤트 앞까지에서 그 턴의 대화만(`promptSeq`의 사용자 글, 생각, 빈 글, 멈춤 줄, 턴 끝) 대화 창에서 뺀다. 그 사이에 온 에이전트 CLI의
    /// 다른 출력(표준 에러, 훅 출력 등: claude를 막 띄운 첫 질문이면 띄울 때의 출력이 사용자 글 뒤에 온다)과 porchr 줄은 남긴다. 멈춘
    /// 클라이언트의 입력창이 아직 비었으면 글을 넣는다 (지난 이벤트를 다시 받을 때는 넣지 않는다)
    TurnRewound(TurnRewound),
    /// 에이전트 CLI가 고를 수 있다고 알린 모델 (세션 spec 창의 모델·effort 목록). Claude: 제어 요청 `initialize` 답의 `models[]`.
    /// 코어는 에이전트마다 마지막 목록을 기억해 새 세션을 만들 때 낸다 (아직 띄우지 않은 세션도 고를 수 있게). 에이전트를 띄우면 새 목록이 온다.
    /// 받는 쪽은 그 세션의 마지막 것을 쓴다
    AvailableModels(AvailableModels),
    /// 세션의 agent spec(모델·effort·권한 모드)을 바꿨다 (`session.spec.set`)와 에이전트에 보낸 결과. 제어 요청은 에이전트의 대화 기록에
    /// 남지 않아, 이것으로 어느 턴이 어떤 spec으로 돌았는지 안다. UI는 대화의 한 줄로 그린다 (예: `모델 → opus · effort high (사용자)`)
    AgentSpec(AgentSpecChanged),
}

impl EventBody {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UserMessageChunk(_) => "user_message_chunk",
            Self::AgentMessageChunk(_) => "agent_message_chunk",
            Self::AgentThoughtChunk(_) => "agent_thought_chunk",
            Self::ToolCall(_) => "tool_call",
            Self::ToolCallUpdate(_) => "tool_call_update",
            Self::Plan(_) => "plan",
            Self::AvailableCommandsUpdate(_) => "available_commands_update",
            Self::UsageUpdate(_) => "usage_update",
            Self::SessionState(_) => "session_state",
            Self::PermissionRequest(_) => "permission_request",
            Self::PermissionResolved(_) => "permission_resolved",
            Self::ElicitationRequest(_) => "elicitation_request",
            Self::ElicitationResolved(_) => "elicitation_resolved",
            Self::TurnEnded(_) => "turn_ended",
            Self::RateLimit(_) => "rate_limit",
            Self::Error(_) => "error",
            Self::PromptSuggestion(_) => "prompt_suggestion",
            Self::AgentOutput(_) => "agent_output",
            Self::AgentLaunch(_) => "agent_launch",
            Self::SessionCleared(_) => "session_cleared",
            Self::SessionMessage(_) => "session_message",
            Self::FlowHandoff(_) => "flow_handoff",
            Self::AutoContinue(_) => "auto_continue",
            Self::SessionRenamed(_) => "session_renamed",
            Self::AgentSessionAdopted(_) => "agent_session_adopted",
            Self::PriorConversation(_) => "prior_conversation",
            Self::SessionForked(_) => "session_forked",
            Self::TurnRewound(_) => "turn_rewound",
            Self::AvailableModels(_) => "available_models",
            Self::AgentSpec(_) => "agent_spec",
        }
    }

    /// ACP v1 `session/update`에 있는 종류인가 (아니면 porchr 확장)
    pub fn is_acp(&self) -> bool {
        matches!(
            self,
            Self::UserMessageChunk(_)
                | Self::AgentMessageChunk(_)
                | Self::AgentThoughtChunk(_)
                | Self::ToolCall(_)
                | Self::ToolCallUpdate(_)
                | Self::Plan(_)
                | Self::AvailableCommandsUpdate(_)
                | Self::UsageUpdate(_)
        )
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::Error(ErrorEvent { message: message.into() })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub request_id: String,
    /// 무엇을 하려는가 (ACP `RequestPermissionRequest.toolCall`)
    pub tool_call: ToolCallUpdate,
    /// 고를 수 있는 답
    pub options: Vec<crate::acp::PermissionOption>,
    /// 에이전트에만 있는 정보 (Claude: `permission_suggestions` 등)
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

impl PermissionRequest {
    pub fn pending(&self) -> PendingPermission {
        PendingPermission { request_id: self.request_id.clone(), tool_call: self.tool_call.clone(), options: self.options.clone() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionResolved {
    pub request_id: String,
    pub decision: Decision,
    /// 고른 답 (있을 때)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    /// 누가 답했나 (예: "porchr-ui", "porchr-cli", "core", "agent")
    pub by: String,
    /// 답한 쪽이 쓴 말 (거절 이유 등)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 에이전트에 실제로 보낸 글 (거절할 때). 답한 쪽이 말을 쓰지 않았으면 porchr 기본 글이다 (porchr가 더한 입력도 보이게)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_message: Option<String>,
    /// 거절에 글을 실을 길이 없는 에이전트(ACP)라, 답한 쪽이 쓴 말(`message`)은 이 턴이 끝난 뒤 다음 글로 간다. UI는 그 말을 여기 보이지
    /// 않는다 (보낸 글로 보인다. 사용자가 그 턴을 멈추면 보내지 않고 그 말이 든 `error`를 남긴다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sent_after_turn: bool,
}

/// 에이전트의 질문. 모양은 ACP `CreateElicitationRequest`(form 모드)에 porchr의 `requestId`를 더한 것이다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationRequest {
    pub request_id: String,
    pub mode: ElicitationMode,
    /// 질문을 낸 도구 호출 (Claude: `AskUserQuestion`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// 무엇을 묻는지 한 줄로
    pub message: String,
    pub requested_schema: ElicitationSchema,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

impl ElicitationRequest {
    pub fn pending(&self) -> PendingElicitation {
        PendingElicitation { request_id: self.request_id.clone(), tool_call_id: self.tool_call_id.clone(), message: self.message.clone() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElicitationMode {
    /// 양식 (`requestedSchema`)
    Form,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationResolved {
    pub request_id: String,
    pub action: ElicitationAction,
    /// 답 (`accept`일 때). 속성 이름 → 값. 건너뛴 질문은 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<std::collections::BTreeMap<String, ElicitationValue>>,
    /// 누가 답했나 (예: "porchr-ui", "porchr-cli", "core", "agent")
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 에이전트에 실제로 보낸 글 (답하지 않을 때). porchr 기본 글이다 (porchr가 더한 입력도 보이게)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnEnded {
    /// ACP `StopReason`(end_turn, max_tokens, max_turn_requests, refusal, cancelled)과
    /// porchr 값(process_exited, core_restarted, error)
    pub stop_reason: String,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_turns: Option<u64>,
    /// API 가격으로 환산한 참고값. 구독이면 청구액이 아니다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_estimate_usd: Option<f64>,
    /// 에이전트가 턴 끝에 낸 오류 글 (Claude `result.errors`). 받은 그대로다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<String>>,
    /// 이 턴의 토큰: 에이전트 CLI가 그 턴 끝에 알린 몫 (porchr#28). 알리지 않았으면 없다 (로컬 명령의 턴, 옛 기록). 세션의 합은
    /// `SessionInfo.tokens`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<crate::TurnTokens>,
    /// 이 턴은 구독 사용량 한도로 끝났다: 에이전트 CLI가 그 턴 끝 앞에 알렸다 (porchr가 적는다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub usage_limit: bool,
}

impl TurnEnded {
    pub fn new(stop_reason: impl Into<String>, is_error: bool) -> Self {
        Self { stop_reason: stop_reason.into(), is_error, num_turns: None, cost_estimate_usd: None, errors: None, tokens: None, usage_limit: false }
    }
}

/// 에이전트 CLI가 낸 것 가운데 메시지 모양이 아닌 것
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentOutput {
    pub kind: AgentOutputKind,
    /// 원래 종류 (예: `system/task_notification`, `stderr`). 화면의 이름표로 쓴다
    pub source: String,
    /// 사람이 읽는 글이 있으면 그 글. 받은 그대로다 (가공하지 않는다). 없으면 `raw`를 보인다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 원래 JSON (표준 에러는 그 줄)
    pub raw: Value,
    /// porchr 확장:
    /// - `_meta.porchr.parentToolCallId`: 서브에이전트 안쪽에서 나왔으면 부모 도구 호출 id
    /// - `_meta.porchr.reply`: porchr가 대신 보낸 답 (`unsupported_request`)
    /// - `_meta.porchr.peer`: 보낸 세션 (`peer_message`): `cli`(그 CLI 이름, 예 "Claude Code"), `name`(보낸 쪽이 붙인 세션 이름, 없을 수 있다), `from`(그 CLI의 주소)
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentOutputKind {
    /// 백그라운드 작업(명령·서브에이전트)이 끝났다는 알림
    TaskNotification,
    /// 글이 있거나 실패한 훅 출력
    Hook,
    /// 에이전트 CLI가 넣은 사용자 쪽 글 (스킬 본문, 압축 요약 등)
    CliText,
    /// 에이전트 CLI가 넣은 중단 글 (`[Request interrupted by user]`). 받은 그대로 보인다
    Interrupted,
    /// 에이전트 CLI의 표준 에러 한 줄
    Stderr,
    /// porchr가 답하지 못한 제어 요청. porchr가 보낸 답은 `_meta.porchr.reply`
    UnsupportedRequest,
    /// porchr 목록에 없는 출력 (새 종류 등). 상태 신호 목록에 올릴 때까지 이것으로 보인다
    Unlisted,
    /// 에이전트 CLI 자체의 세션끼리 메시지로 받은 글 (Claude Code의 `SendMessage`, porchr 우편함이 아니다).
    /// `text`는 보낸 글 그대로, CLI가 모델에 준 글 전부(그 CLI가 붙인 틀 포함)는 `raw`에. 보낸 세션은 `_meta.porchr.peer`
    PeerMessage,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

/// porchr가 에이전트 CLI를 띄우며 더한 것
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentLaunch {
    /// 에이전트 (예: "claude")
    pub agent: String,
    /// 띄운 명령 (예: "claude" 또는 그 경로)
    pub command: String,
    /// 이어가기로 띄웠나
    pub resume: bool,
    /// 넘긴 인자 전부를 갈래로 나눠 넘긴 차례대로
    pub args: Vec<LaunchArgs>,
    /// porchr가 뺀 환경 변수 이름 (값은 남기지 않는다)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_removed: Vec<String>,
    /// 빼는 이름이지만 사용자 설정(`[claude] pass_env`)으로 넘긴 이름
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_passed: Vec<String>,
    /// porchr가 더한 환경 변수, `이름=값` (Grok: 권한 모드를 지키게 하는 것)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_set: Vec<String>,
    /// 붙인 MCP 서버
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<LaunchMcpServer>,
    /// 띄운 뒤 porchr가 보내는 제어 요청 (모델이 읽는 글은 아니다. 예: `initialize`, `mcp_status`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub control_requests: Vec<String>,
    /// 띄운 porchr의 버전. 2026-11-07 전 기록에는 없다 (모름)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub porchr_version: Option<String>,
    /// 이 실행(띄운 프로세스 하나)의 id. 원본 실행 머리줄의 `launchId`와 같다. 2026-11-10 전 기록에는 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
    /// 새로 띄운 것이 아니라 이 세션에서 `/clear`로 넘어온 프로세스다. 그 세션에서 띄울 때의 기록을 그대로 옮긴 것
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_from: Option<String>,
}

/// `/clear`로 갈린 두 세션을 잇는다. 앞 세션 쪽에는 `clearedTo`, 새 세션 쪽에는 `clearedFrom`만 있다
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionCleared {
    /// 앞 세션 (새 세션 맨 앞의 이벤트)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_from: Option<String>,
    /// 새 세션 (앞 세션 끝의 이벤트)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_to: Option<String>,
    /// 에이전트가 알린 까닭 그대로 (Claude `conversation_reset.trigger`: `clear`). 알리지 않았으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
}

/// 세션 이름이 바뀌었다 (`session_renamed`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionRenamed {
    /// 바뀐 뒤 보이는 이름 (사용자가 지워 자동 이름으로 돌아갔는데 자동 이름이 아직 없으면 없다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 바뀐 뒤 이름의 출처
    pub source: crate::TitleSource,
    /// 바뀌기 전 보이던 이름
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
}

/// porchr 밖에서 만든 에이전트 세션을 이어받았다 (`agent_session_adopted`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionAdopted {
    /// 이어받은 에이전트 세션 (Claude session id). `fork`면 fork한 원래 세션이다: 그 세션은 그대로 두고 이 세션은 새 대화 id로 간다
    pub agent_session_id: String,
    /// 그 에이전트 세션의 폴더 (이 세션의 폴더)
    pub cwd: String,
    /// 이어 가지 않고 fork했다 (원래 세션은 다른 곳에서 그대로 쓸 수 있다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork: bool,
    /// 이어받을 때 그 에이전트 세션의 이름 (CLI가 보이는 이름 그대로). 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// 에이전트 CLI가 내보낸 앞 대화 (`prior_conversation`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PriorConversation {
    /// 내보낸 대화 (Claude session id): 이어받은 세션, fork면 fork한 원래 세션
    pub agent_session_id: String,
    /// 내보낸 글 그대로 (Claude Code `/export`와 같은 글). 받지 못했으면 없다 (`error`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// CLI가 권하는 저장 파일 이름 그대로 (Claude `default_filename`). 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_filename: Option<String>,
    /// 받지 못한 까닭 (CLI의 거절 글 그대로, 답이 없었다 등). 받았으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// porchr 세션 fork로 이어진 두 세션 (`session_forked`). 앞 세션 쪽에는 `forkedTo`, 새 세션 쪽에는 `forkedFrom`만 있다
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionForked {
    /// fork한 앞 세션 (새 세션 맨 앞의 이벤트)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// 새 세션 (앞 세션 끝의 이벤트)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_to: Option<String>,
}

/// 멈춘 턴을 에이전트의 대화에서 되감았다 (`turn_rewound`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnRewound {
    /// 되감은 사용자 글의 첫 이벤트(`user_message_chunk`)의 seq
    pub prompt_seq: u64,
    /// 되돌린 글: 에이전트가 돌려준 그대로 (Claude `rewind_conversation` 답의 `prefillText`). 에이전트가 글을 주지 않았으면 porchr가
    /// 에이전트에 보낸 사용자 글
    pub text: String,
}

/// 에이전트 CLI가 고를 수 있다고 알린 모델 (`available_models`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AvailableModels {
    /// 그 CLI가 준 차례 그대로
    pub models: Vec<crate::AgentModel>,
    /// 그 목록을 알린 CLI가 로그인했나 (어댑터가 가른다. Claude: `initialize` 답의 `account`). `false`는 로그인하지 않은 계정이 받은 줄어든
    /// 목록이다: 코어는 기억한 목록(새 세션에 내는 것)을 바꾸지 않고 에이전트 상태의 로그인만 바꾼다. 없으면 모른다 (코어가 기억한 목록을 낸 것도)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<bool>,
}

/// 세션의 agent spec을 바꿨다와 그 결과 (`agent_spec`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpecChanged {
    pub phase: SpecPhase,
    /// 바꾼 칸만: `requested`는 고른 값, `applied`는 에이전트에 보낸 값, `rejected`는 그 뒤의 spec 값 (거절한 칸은 되돌린 값, 답이 없던 칸은
    /// 그대로인 값. 그 칸에 값이 없으면 빠진다: `rejected`에서 빠진 칸은 `failed`로 안다)
    pub spec: crate::SpecValues,
    /// `requested`: 바꾸기 전 값 (바꾼 칸만, 값이 없던 칸은 빠진다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<crate::SpecValues>,
    /// `requested`: 누가 바꿨나 (`permission_resolved.by`와 같다: "porchr-ui", "porchr-cli" …). 코어가 남긴 것은 "core" ([`SpecPhase::Requested`])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// `requested`: 모델·effort가 에이전트에 언제 가나 (권한 모드만 바꿨으면 없다: 권한 모드는 바로 간다). `rejected`: 보낸 뒤 답이 없던
    /// 칸이면 `next_launch` (거절이 아니다: 되돌리지 않은 값이 다음에 띄울 때 간다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::SpecDelivery>,
    /// `applied`: 보낸 뒤 에이전트가 알린 값 (Claude `get_settings`의 `applied.model`·`applied.effort`, 권한 모드는 `set_permission_mode`의 답).
    /// 알리지 않은 칸은 빠진다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<crate::SpecValues>,
    /// `applied`: 받아들였지만 알린 모델이 spec과 다르다 ([`crate::AgentSpec::model_differs`])
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub model_differs: bool,
    /// `applied`: 받아들였지만 알린 effort가 spec과 다르다 ([`crate::AgentSpec::effort_differs`])
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort_differs: bool,
    /// `rejected`: 거절한 칸 (`model`·`effort`·`permission_mode`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    /// `rejected`: 에이전트 CLI의 거절 글 그대로 (보내지 않았거나 답이 없었으면 porchr의 글: 답이 없던 칸은 되돌리지 않는다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `agent_spec`의 단계
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpecPhase {
    /// 사용자가 바꿨다 (`session.spec.set`). 세션의 spec은 이때 바뀐다. 코어도 남긴다 (`by` "core"): 턴 끝에 보낼 칸(`turn_end`)을
    /// 보내기 전에 에이전트가 끝났으면 그 칸들을 `next_launch`로 (`spec`은 다음에 띄울 때 넘길 값, spec은 바뀌지 않는다)
    Requested,
    /// 에이전트에 보냈고 받아들였다 (바로, 또는 턴 끝에)
    Applied,
    /// 에이전트가 거절했다 (모르는 모델 등: spec을 앞 값으로 되돌렸다). 보낸 뒤 답이 없었던 것도 (spec은 그대로: 다음에 띄울 때 넘긴다)
    Rejected,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 사용량 한도 자동 이어 가기 (`auto_continue`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoContinue {
    pub state: AutoContinueState,
    /// 에이전트가 알린 한도가 풀리는 시각 (유닉스 초)
    pub resets_at: u64,
    /// 한도 종류 (Claude `rateLimitType`: `five_hour`·`seven_day` …). 받은 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_type: Option<String>,
    /// `waiting`: 이어 갈 시각 (유닉스 밀리초)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_at: Option<u64>,
    /// 몇 번째 이어 가기인가 (1부터, 사용자가 글을 보내면 다시 센다). `waiting`·`continued`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    /// 이어 가기 상한 (이만큼 이어 가면 멈춘다)
    pub max_attempts: u32,
    /// `continued`: porchr가 에이전트에 보낸 글 그대로 (그 CLI가 자기 터미널에서 보내는 글)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `stopped`의 까닭
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<AutoContinueStop>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutoContinueState {
    /// 한도가 풀릴 때까지 기다린다
    Waiting,
    /// 한도가 풀려 porchr가 이어 가는 글을 보냈다 (그 글로 턴이 열린다)
    Continued,
    /// 이어 가지 않는다 (기다리기를 그만두었거나 처음부터 기다리지 않는다)
    Stopped,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutoContinueStop {
    /// 상한만큼 이어 갔다 (사용자가 글을 보내면 다시 센다)
    MaxAttempts,
    /// 한도가 24시간 넘게 남았다 (주간 한도 등)
    TooFar,
    /// 사용자가 취소했다 (`session.cancel`, 프로세스 닫기 `session.close`, 세션 지우기)
    Cancelled,
    /// 다른 글(사용자 글, 우편함 글)이 먼저 가서 턴을 열었다
    Prompted,
    /// 에이전트가 스스로 턴을 열었다 (백그라운드 작업이 끝남, 다른 CLI 세션이 보낸 글 등)
    AgentStarted,
    /// 이 세션은 흐름의 다음 단계로 넘겼다 (다음 단계가 일을 잇는다)
    HandedOff,
    /// 컴퓨터가 잠들어 이어 갈 시각보다 30분 넘게 늦었다 (사용자가 글을 보내야 이어 간다)
    Slept,
    /// 코어가 다시 떴다 (기다리기는 되살리지 않는다)
    CoreRestarted,
    /// 보내지 못했다 (프로세스를 띄우지 못하는 등). 까닭은 이어지는 `error` 이벤트에
    Failed,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 세션 우편함에서 닿은 글 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessage {
    /// 우편함의 글 id (`inbox.jsonl`의 그 줄)
    pub message_id: String,
    /// 보낸 세션
    pub from_session_id: String,
    pub kind: SessionMessageKind,
    /// 보낸 글 그대로. 끝 보고면 sub가 그 턴에 낸 마지막 글 그대로 (줄이거나 고쳐 쓰지 않는다)
    pub text: String,
    /// 보낸 시각 (유닉스 밀리초). 받는 세션이 바빴으면 이 이벤트보다 앞이다
    pub sent_ts: u64,
    /// 끝 보고만: 그 sub 턴의 끝 까닭 (`turn_ended.stopReason`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// 끝 보고만: 그 sub 턴이 오류로 끝났다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

/// 우편함 글의 종류
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionMessageKind {
    /// 보낸 글 (`session_spawn`의 첫 글, `session_send`)
    Message,
    /// sub의 끝 보고: 부모가 보낸 글로 시작한 sub의 턴이 끝났고, 그 마지막 글이다
    Result,
    /// 흐름의 앞 단계 보고: 다음 단계 main의 첫 글. 보낸 세션은 앞 단계 세션
    Handoff,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

impl SessionMessageKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Result => "result",
            Self::Handoff => "handoff",
            Self::Unknown => "unknown",
        }
    }
}

/// 인자 한 갈래
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LaunchArgs {
    /// 갈래 이름: `run`(돌리는 데 필요한 것), `session`(세션 id·이어가기), `permission_mode`, `model`, `effort`, `prompt_suggestions`,
    /// `mcp_config`, `allowed_tools`. 에이전트마다 더할 수 있다
    pub group: String,
    pub args: Vec<String>,
    /// 이 갈래의 값을 정한 곳 (`permission_mode`: 세션 옵션·설정 파일·처음 실행 답, `model`·`effort`: 세션에서 고른 값·설정 파일)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::ValueOrigin>,
}

/// 붙인 MCP 서버 하나
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaunchMcpServer {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// 서버 안내 글 전문 (에이전트의 맥락에 들어간다). 띄울 때 코어가 만든 것이다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// 도구 이름과 설명 (에이전트의 맥락에 들어간다)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<LaunchMcpTool>,
    /// 권한을 묻지 않게 넘긴 도구 (서버 안의 이름)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaunchMcpTool {
    pub name: String,
    pub description: String,
    /// 입력 모양 (속성 설명도 에이전트의 맥락에 들어간다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorEvent {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PromptSuggestion {
    /// 다음 질문 글 (예: `/color blue`)
    pub suggestion: String,
}
