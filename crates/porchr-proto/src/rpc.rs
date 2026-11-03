//! JSON-RPC 2.0 봉투와 메서드 (ADR-0012). 전송: Unix 소켓, 한 줄에 메시지 하나.
//!
//! 이름은 메서드 `영역.동작`, 필드는 camelCase다.

use crate::acp::{ElicitationAction, ElicitationValue};
use crate::session::Decision;
use std::collections::BTreeMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const JSONRPC: &str = "2.0";

pub mod method {
    pub const HELLO: &str = "core.hello";
    pub const SHUTDOWN: &str = "core.shutdown";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_LIST: &str = "session.list";
    pub const SESSION_PROMPT: &str = "session.prompt";
    pub const SESSION_CLOSE: &str = "session.close";
    /// 세션을 지운다: 에이전트를 멈추고, 목록·색인에서 빼고, 세션 폴더를 휴지통으로 옮긴다. params: [`SessionRef`]
    pub const SESSION_DELETE: &str = "session.delete";
    pub const SESSION_PERMISSION_RESPOND: &str = "session.permission.respond";
    pub const SESSION_ELICITATION_RESPOND: &str = "session.elicitation.respond";
    pub const SESSION_CANCEL: &str = "session.cancel";
    pub const EVENTS_SUBSCRIBE: &str = "events.subscribe";
    pub const EVENTS_UNSUBSCRIBE: &str = "events.unsubscribe";
}

pub mod notify {
    /// 구독한 세션의 이벤트. params: [`crate::Event`]
    pub const EVENT: &str = "event";
    /// 세션이 생기거나 상태가 바뀜. params: [`crate::SessionInfo`]
    pub const SESSIONS_CHANGED: &str = "sessions.changed";
    /// 세션이 지워졌다. params: [`SessionRemoved`](crate::rpc::SessionRemoved)
    pub const SESSIONS_REMOVED: &str = "sessions.removed";
}

pub mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    pub const SESSION_NOT_FOUND: i64 = 1001;
    pub const SESSION_BUSY: i64 = 1002;
    pub const SESSION_AMBIGUOUS: i64 = 1003;
    pub const BAD_CWD: i64 = 1004;
    pub const UNSUPPORTED_AGENT: i64 = 1005;
    pub const PERMISSION_NOT_FOUND: i64 = 1006;
    pub const NOT_IN_TURN: i64 = 1007;
    pub const BAD_PERMISSION_MODE: i64 = 1008;
    pub const NO_PROCESS: i64 = 1009;
    pub const ELICITATION_NOT_FOUND: i64 = 1010;
    /// 세션 폴더를 휴지통으로 옮기지 못했다 (세션은 목록에 남는다)
    pub const TRASH_FAILED: i64 = 1011;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// 결과가 없는 성공은 null 대신 `{}`로 보낸다 (null이면 result가 없는 것과 구별이 안 된다)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// `core.hello`. 클라이언트는 붙자마자 보내고, 프로토콜 버전이 다르면 사용자에게 알린다 (ADR-0012)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HelloParams {
    /// 예: "porchr-ui", "porchr-cli"
    pub client: String,
    pub version: String,
    /// 클라이언트가 아는 프로토콜 버전
    pub protocol: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HelloResult {
    pub core_version: String,
    pub protocol: u32,
    /// 이 코어가 띄울 수 있는 에이전트
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateParams {
    pub agent: String,
    /// 절대 경로
    pub cwd: String,
    /// 없으면 porchr 설정의 기본값, 그것도 없으면 CLI 자기 설정을 따른다 (ADR-0009)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateResult {
    pub session_id: String,
}

/// 세션 id 하나만 받는 메서드용. 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionRef {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptParams {
    pub session_id: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptResult {
    pub turn_id: u64,
}

/// 권한 요청에 답한다. `optionId`를 주면 그 답을, 아니면 `decision`을 쓴다.
/// 여러 클라이언트가 붙어 있으면 먼저 답한 쪽이 이긴다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRespondParams {
    pub session_id: String,
    /// 없으면 기다리는 요청이 하나일 때 그것에 답한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// 권한 요청의 `options` 중 하나
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    /// `optionId`가 없을 때: allow(한 번 허용) 또는 deny(한 번 거절)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    /// 거절할 때 에이전트에게 보여 줄 말
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 누가 답했나 (이벤트에 남는다). 없으면 "client"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRespondResult {
    pub request_id: String,
}

/// 에이전트의 질문에 답한다. 여러 클라이언트가 붙어 있으면 먼저 답한 쪽이 이긴다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationRespondParams {
    pub session_id: String,
    /// 없으면 기다리는 질문이 하나일 때 그것에 답한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// accept(답한다) 또는 decline(답하지 않는다). cancel은 코어만 쓴다
    pub action: ElicitationAction,
    /// accept일 때의 답: 속성 이름 → 값. 건너뛴 질문은 빼면 된다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<BTreeMap<String, ElicitationValue>>,
    /// 누가 답했나 (이벤트에 남는다). 없으면 "client"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationRespondResult {
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeParams {
    pub session_id: String,
    /// 이 seq 다음부터 받는다. 없으면 "지금부터" (지난 이벤트 없이)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeResult {
    /// 줄여 쓴 id를 풀어 준 전체 id
    pub session_id: String,
    /// 구독한 시점의 마지막 seq
    pub last_seq: u64,
}

/// `session.delete`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResult {
    /// 줄여 쓴 id를 풀어 준 전체 id
    pub session_id: String,
    /// 세션 폴더를 옮긴 곳 (되살리려면 코어를 끄고 세션 폴더로 되돌린다)
    pub trash_path: String,
}

/// `sessions.removed` 알림
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionRemoved {
    pub session_id: String,
}
