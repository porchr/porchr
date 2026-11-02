//! 세션 상태와 목록 (porchr 확장).

use crate::acp::{PermissionOption, ToolCallUpdate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// 프로세스가 없거나, 있지만 턴을 기다리는 중
    Idle,
    /// 턴이 도는 중
    Running,
    /// 턴이 사용자의 답(권한 요청이나 에이전트의 질문)을 기다리는 중
    AwaitingPermission,
    /// 프로세스가 끝났다. 다음 질문 때 이어가기로 다시 띄운다
    Exited,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다 (ADR-0012)
    #[serde(other)]
    Unknown,
}

impl SessionState {
    /// 이벤트에 쓰는 이름과 같은 snake_case
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::AwaitingPermission => "awaiting_permission",
            Self::Exited => "exited",
            Self::Unknown => "unknown",
        }
    }

    /// 턴이 도는 중인가 (권한을 기다리는 것도 턴 안이다)
    pub fn in_turn(self) -> bool {
        matches!(self, Self::Running | Self::AwaitingPermission)
    }
}

/// 세션 상태 이벤트. 바뀐 필드만 담는다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatePatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<SessionState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// "subscription" 또는 "api_key:<출처>"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// 에이전트가 쓸 수 있는 도구 수
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<u32>,
    /// MCP 서버와 연결 상태. 첫 턴에는 `pending`일 수 있다 (post-p0-review 8-1)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Vec<McpServerStatus>>,
    /// 에이전트 CLI 버전 (예: Claude Code 2.1.316)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
}

impl SessionStatePatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn state(state: SessionState) -> Self {
        Self { state: Some(state), ..Default::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct McpServerStatus {
    pub name: String,
    /// 에이전트가 준 값 그대로 (Claude: pending, connected, needs-auth, failed 등)
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
    /// 답하기 전에 요청이 없어졌다 (에이전트가 거뒀거나 턴이 끝났다). 클라이언트가 보낼 수는 없다
    Cancelled,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다 (ADR-0012)
    #[serde(other)]
    Unknown,
}

impl Decision {
    pub fn name(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

/// 답을 기다리는 권한 요청
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingPermission {
    pub request_id: String,
    pub tool_call: ToolCallUpdate,
    pub options: Vec<PermissionOption>,
}

/// 구독 사용률. 값은 0~1 비율이다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<f64>,
    /// 유닉스 시각 (초)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
}

/// 세션 목록의 한 줄
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub session_id: String,
    pub agent: String,
    pub cwd: String,
    pub state: SessionState,
    pub last_seq: u64,
    pub created_ts: u64,
    /// 에이전트 프로세스를 한 번이라도 띄웠나 (그렇다면 다음엔 이어가기로 띄운다)
    pub started: bool,
    /// porchr가 CLI에 넘기는 권한 모드. 없으면 CLI 자기 설정(Claude settings.json)을 따른다 (ADR-0009)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_permissions: Vec<PendingPermission>,
    /// 답을 기다리는 에이전트의 질문
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_elicitations: Vec<PendingElicitation>,
    /// 사람이 알아보는 이름: 첫 질문의 앞부분 (없으면 아직 묻지 않은 세션)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 마지막 활동 시각 (유닉스 밀리초): 마지막 이벤트. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ts: Option<u64>,
}

impl SessionInfo {
    /// 사용자의 답을 기다리는 수 (권한 요청 + 질문)
    pub fn waiting(&self) -> usize {
        self.pending_permissions.len() + self.pending_elicitations.len()
    }
}

/// 답을 기다리는 질문 (세션 목록용 요약)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingElicitation {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub message: String,
}
