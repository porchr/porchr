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
    /// 지금 답하는 모델 (로드맵 U-c): 본 에이전트의 마지막 답이 쓴 모델, 아직 답이 없으면 CLI가 정한 모델.
    /// init 모델이 바뀌면(`/model`) 그것
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 지금 모델의 표시 이름 (로드맵 U-c, 머리줄 `[Opus 5.5]`): 에이전트 CLI가 준 이름 그대로 (Claude: `initialize` 답 `models[]`에서
    /// `model`과 같은 모델의 `displayName`). CLI가 이름을 주지 않는 모델이면 없다 (받는 쪽은 `model`을 보인다).
    /// `model`이 든 patch의 이름은 같은 patch의 `model_name`이다 (없으면 그 모델의 이름은 없다). `model_name`만 든 patch는 이름만 바꾼다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// "subscription" 또는 "api_key:<출처>"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// 에이전트가 쓸 수 있는 도구 수
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<u32>,
    /// MCP 서버와 연결 상태. 첫 턴에는 `pending`일 수 있다 (MCP 서버가 첫 턴 뒤에 붙을 수 있다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Vec<McpServerStatus>>,
    /// 에이전트 CLI 버전 (예: Claude Code 2.1.316)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    /// 지금 도는 백그라운드 작업 전부 (로드맵 8b3). 바뀔 때마다 통째로 온다. 빈 목록이면 없다.
    /// 프로세스가 끝나면(`state: exited`) 받는 쪽은 빈 목록으로 본다 (코어가 다시 뜬 때처럼 빈 목록이 오지 않을 수 있다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_tasks: Option<Vec<BackgroundTask>>,
    /// 다음 메시지가 쓸 effort (로드맵 8b3). 에이전트가 알려 준 값만 싣는다 (짐작하지 않는다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<AppliedEffort>,
}

/// 백그라운드 작업 하나. 값은 에이전트가 준 그대로 (Claude Code `system/background_tasks_changed`의 한 줄)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTask {
    pub task_id: String,
    /// 에이전트가 준 종류 그대로 (Claude: `local_agent` 서브에이전트, `local_bash` 백그라운드 명령 등)
    pub task_type: String,
    /// 에이전트가 준 설명 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 서브에이전트 종류 (Claude: `general-purpose`, `Explore` 등)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    /// 이 작업을 띄운 작업 (백그라운드 서브에이전트가 띄운 명령 등)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    /// 이 작업을 띄운 도구 호출. 대화의 그 블록으로 갈 때 쓴다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// 마지막 진행 (서브에이전트만 온다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<TaskProgress>,
}

/// 백그라운드 작업의 진행 (Claude Code `system/task_progress`). 값은 받은 그대로
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskProgress {
    /// 지금 하는 일 (Claude: "Running …" 등, 에이전트가 쓴 글 그대로)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_uses: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_name: Option<String>,
}

/// 다음 메시지가 쓸 effort. `level`이 없으면 effort를 보내지 않는다 (effort가 없는 모델 등).
/// Claude: 제어 요청 `get_settings`의 `applied.effort` (실행 인자·환경 변수·세션 안 `/effort`·모델 기본값을 다 따진 값)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppliedEffort {
    #[serde(default)]
    pub level: Option<String>,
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

/// 구독 사용률. 값은 0~1 비율이다. 에이전트 CLI가 준 값 그대로 옮긴다 (Claude: `rate_limit_event`의 `rate_limit_info`)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    /// 지금 가장 가까운 한도의 상태 (Claude: `allowed`, `allowed_warning`, `rejected`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<f64>,
    /// 지금 가장 가까운 한도가 풀리는 때. 유닉스 시각 (초)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    /// 한도 창마다 (로드맵 U-c): `five_hour`, `seven_day`, 나머지 이름순 (정해진 차례. Claude: `unifiedWindows`).
    /// 옛 기록(U-c 전)에는 없다: 받는 쪽은 `fiveHour`·`sevenDay`를 쓴다
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<RateWindow>,
    /// 지금 가장 가까운 한도의 창 이름 (Claude `rateLimitType`: `five_hour` 등)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_type: Option<String>,
    /// 한도를 넘은 뒤의 추가 사용량 상태 (Claude `overageStatus`: `allowed`, `rejected` 등), 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overage_status: Option<String>,
    /// 추가 사용량을 못 쓰는 까닭 (Claude `overageDisabledReason`), 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overage_disabled_reason: Option<String>,
    /// 지금 추가 사용량을 쓰는 중 (Claude `isUsingOverage`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub using_overage: Option<bool>,
}

/// 한도 창 하나 (로드맵 U-c). 값은 에이전트가 준 그대로
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RateWindow {
    /// 창 이름 (Claude: `five_hour`, `seven_day`)
    pub name: String,
    /// 쓴 비율 0~1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utilization: Option<f64>,
    /// 이 창이 풀리는 때. 유닉스 시각 (초)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    /// 이 창의 상태 (Claude: `allowed`, `allowed_warning`, `rejected`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// 세션 이름의 출처
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    /// porchr가 첫 질문의 앞부분으로 정했다. 로드맵 U-b2(2026-11-14) 전에 이름이 붙은 세션만: 그 뒤로는 첫 질문이 이름이 되지 않는다
    Prompt,
    /// 에이전트 CLI가 만든 제목 (Claude Code의 세션 제목)
    Agent,
    /// 사용자가 바꿨다 (`session.rename`). 자동 이름보다 늘 이긴다
    User,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다 (ADR-0012)
    #[serde(other)]
    Unknown,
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
    /// 사람이 알아보는 이름: 사용자가 바꾼 이름, 없으면 자동 이름(에이전트 CLI가 만든 제목, 로드맵 U-b2 전 세션은 첫 질문의 앞부분일 수 있다).
    /// 없으면 이름이 없다 (아직 제목을 받지 못했다, 꺼져 있다): 화면은 세션 id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `title`의 출처. 옛 코어는 보내지 않는다 (그때는 늘 첫 질문)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_source: Option<TitleSource>,
    /// 세션 트리의 순서 값: 같은 묶음(같은 폴더의 main끼리, 같은 main의 sub끼리) 안에서 큰 것이 위다. 같으면 세션 id가 큰 것이 위.
    /// 처음엔 만든 시각(밀리초)이라 새 세션이 맨 위, 사용자가 옮기면(`session.reorder`) 이웃과 값을 맞바꾼다 (같은 값이 있으면 묶음의
    /// 차례를 지킨 채 값을 올려 서로 다르게 만든 뒤). 옛 코어는 보내지 않는다 (그때는 `createdTs`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u64>,
    /// 마지막 활동 시각 (유닉스 밀리초): 마지막 이벤트. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ts: Option<u64>,
    /// 이 세션을 `/clear`로 연 앞 세션 (ADR-0033)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_from: Option<String>,
    /// 이 세션에서 `/clear`로 연 세션들 (연 차례)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared_to: Vec<String>,
    /// 에이전트가 이 세션에 쓰는 대화 id (Claude session id, ADR-0033). 보통 세션 id와 같고, `/clear`가 섞인 옛 세션·이어받은 세션
    /// (ADR-0038)은 다를 수 있다. 아직 띄우지 않았으면 없다. fork한 세션은 fork한 대화 id를 받기 전까지 없다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// 이 세션을 fork로 연 앞 porchr 세션 (`session.fork`, ADR-0038). porchr 밖의 에이전트 세션을 fork해 이어받았으면 없다
    /// (`adoptedFrom`에 있다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// 이 세션이 이어받은 에이전트 세션 (`session.adopt`, ADR-0038, porchr#10): 이벤트 `agent_session_adopted`와 같은 값.
    /// 이어받지 않았으면 없다. `/clear`로 갈린 새 세션은 이어받지 않는다 (새 대화다). 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_from: Option<AdoptedFrom>,
    /// 이 세션을 fork해 간 porchr 세션들 (`session.fork`, 연 차례, porchr#10). 그 세션이 지워져도 남는다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forked_to: Vec<String>,
    /// 부모 세션 (ADR-0018·0035 결정 1). 있으면 sub, 없으면 main. 깊이는 한 단계라 부모는 늘 main이다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// 에이전트가 조율 도구로 띄운 sub면 띄운 세션 (ADR-0035 결정 4)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_by: Option<String>,
    /// 우편함에서 전하기를 기다리는 글 수 (턴이 끝나면 전한다, ADR-0035 결정 2). 사용자의 허락을 기다리며 잡아 둔 글은 빼고 센다
    /// (그것은 `pendingPermissions`에 있다)
    #[serde(default, skip_serializing_if = "is_zero")]
    pub queued_messages: u32,
    /// 이 세션이 단계인 흐름 (ADR-0036). 원본은 흐름 파일이다 (`flow.get`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
    /// 흐름 안의 단계 번호 (1부터)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_step: Option<u32>,
    /// 흐름 안의 단계 이름
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_step_name: Option<String>,
    /// 지우는 중이다 (`session.delete`를 받았다, porchr#25). 코어가 뒤에서 턴을 멈추고 에이전트 프로세스를 닫고 세션 폴더를 휴지통으로 옮긴다.
    /// 다 지우면 `sessions.removed`, 못 지우면 이 칸을 풀어 알리고(`sessions.changed`) `sessions.delete_failed`. 그동안 이 세션은 질문·보내기·
    /// 이어받기·fork·권한 모드 바꾸기·sub 띄우기·다시 지우기를 받지 않는다(`SESSION_DELETING`). 지우다 코어가 꺼지면 다음에 뜰 때 마저 지운다.
    /// 옛 코어는 보내지 않는다 (그때는 다 지운 뒤에 `session.delete`에 답했고, 그동안 목록에서 빠져 있었다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleting: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 이어받은 에이전트 세션 (`SessionInfo.adoptedFrom`·`session.json` `adoptedFrom`, porchr#10). 이벤트 `agent_session_adopted`의 값에서
/// 폴더를 뺀 것이다 (폴더는 그 세션의 `cwd`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdoptedFrom {
    /// 이어받은 에이전트 세션 (Claude session id). `fork`면 fork한 원래 세션이다 (이 세션의 대화는 새 id로 간다)
    pub agent_session_id: String,
    /// 이어 가지 않고 fork해서 이어받았다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork: bool,
    /// 이어받을 때 그 에이전트 세션의 이름 (CLI가 보이던 이름 그대로). 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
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
