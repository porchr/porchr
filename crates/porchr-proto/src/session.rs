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
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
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
    /// 지금 답하는 모델: 본 에이전트의 마지막 답이 쓴 모델, 아직 답이 없으면 CLI가 정한 모델.
    /// init 모델이 바뀌면(`/model`) 그것
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 지금 모델의 표시 이름 (머리줄 `[Opus 5.5]`): 에이전트 CLI가 준 이름 그대로 (Claude: `initialize` 답 `models[]`에서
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
    /// 지금 도는 백그라운드 작업 전부. 바뀔 때마다 통째로 온다. 빈 목록이면 없다.
    /// 프로세스가 끝나면(`state: exited`) 받는 쪽은 빈 목록으로 본다 (코어가 다시 뜬 때처럼 빈 목록이 오지 않을 수 있다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_tasks: Option<Vec<BackgroundTask>>,
    /// 다음 메시지가 쓸 effort. 에이전트가 알려 준 값만 싣는다 (짐작하지 않는다)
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
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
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
    /// 한도 창마다: `five_hour`, `seven_day`, 나머지 이름순 (정해진 차례. Claude: `unifiedWindows`).
    /// 옛 기록에는 없다: 받는 쪽은 `fiveHour`·`sevenDay`를 쓴다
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

/// 한도 창 하나. 값은 에이전트가 준 그대로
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

/// 한 모델의 토큰 (porchr#28): 에이전트 CLI가 턴 끝에 알린 값이다 (Claude: `result.model_usage_since_last_result[모델]`). 세션의 합은
/// 턴마다 이것을 모델마다 더한 것이다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelTokens {
    /// 모델 id. 에이전트 CLI가 준 그대로 (Claude: `claude-opus-5-5`)
    pub model: String,
    /// 캐시를 거치지 않은 입력 토큰 (Claude `inputTokens`)
    pub input_tokens: u64,
    /// 출력 토큰, 생각 토큰도 든다 (Claude `outputTokens`)
    pub output_tokens: u64,
    /// 캐시에서 읽은 입력 토큰 (Claude `cacheReadInputTokens`)
    pub cache_read_tokens: u64,
    /// 캐시에 쓴 입력 토큰 (Claude `cacheCreationInputTokens`)
    pub cache_write_tokens: u64,
    /// 정가로 어림한 비용 (USD). 에이전트 CLI가 셈한 값이다 (Claude `costUSD`, `costBasis: "list"`): 구독 로그인이어도 청구액이 아니다.
    /// 비용을 알린 턴이 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// 한 턴의 토큰 (`TurnEnded.tokens`, porchr#28): 에이전트 CLI가 그 턴 끝에 알린 그 턴의 몫이다. Claude는 앞 `result` 뒤 늘어난 몫
/// (`result.model_usage_since_last_result`: 모델마다, 서브에이전트·다른 모델의 몫도 든다)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnTokens {
    /// 모델마다 (에이전트 CLI가 준 차례)
    pub models: Vec<ModelTokens>,
    /// 에이전트 CLI가 모델마다의 몫을 알리지 않아 본 고리의 몫만 셌다 (그 칸이 없는 옛 Claude Code: `result.usage`를 그 턴에 답한 모델에).
    /// 서브에이전트·다른 모델의 몫과 비용이 빠졌다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main_loop_only: bool,
}

/// 세션의 토큰 (`SessionInfo.tokens`·`session.json` `tokens`, porchr#28): porchr에서 돈 이 세션의 턴마다 [`TurnTokens`]를 모델마다
/// 더한 것이다. 이어받은 앞 대화·fork한 앞 대화의 몫은 들지 않는다. `/clear`로 갈린 세션은 따로 센다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTokens {
    /// 더한 턴 수 (토큰을 알린 턴 끝)
    pub turns: u64,
    /// 모델마다 (처음 쓴 차례). 비용은 그 모델의 비용을 알린 턴만 더한다
    pub models: Vec<ModelTokens>,
    /// 본 고리의 몫만 센 턴이 하나라도 있다 ([`TurnTokens::main_loop_only`]): 그 턴의 서브에이전트·다른 모델의 몫과 비용이 빠졌다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main_loop_only: bool,
}

/// 세션 이름의 출처
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    /// porchr가 첫 질문의 앞부분으로 정했다. 옛 판(2026-11-14 전)에서 이름이 붙은 세션만: 그 뒤로는 첫 질문이 이름이 되지 않는다
    Prompt,
    /// 에이전트 CLI가 만든 제목 (Claude Code의 세션 제목)
    Agent,
    /// 사용자가 바꿨다 (`session.rename`). 자동 이름보다 늘 이긴다
    User,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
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
    /// porchr가 CLI에 넘기는 권한 모드. 없으면 CLI 자기 설정(Claude settings.json)을 따른다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_permissions: Vec<PendingPermission>,
    /// 답을 기다리는 에이전트의 질문
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_elicitations: Vec<PendingElicitation>,
    /// 사람이 알아보는 이름: 사용자가 바꾼 이름, 없으면 자동 이름(에이전트 CLI가 만든 제목, 옛 판 세션은 첫 질문의 앞부분일 수 있다).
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
    /// 이 세션을 `/clear`로 연 앞 세션
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_from: Option<String>,
    /// 이 세션에서 `/clear`로 연 세션들 (연 차례)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared_to: Vec<String>,
    /// 에이전트가 이 세션에 쓰는 대화 id (Claude session id). 보통 세션 id와 같고, `/clear`가 섞인 옛 세션·이어받은 세션은
    /// 다를 수 있다. 아직 띄우지 않았으면 없다. fork한 세션은 fork한 대화 id를 받기 전까지 없다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// 이 세션을 fork로 연 앞 porchr 세션 (`session.fork`). porchr 밖의 에이전트 세션을 fork해 이어받았으면 없다
    /// (`adoptedFrom`에 있다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// 이 세션이 이어받은 에이전트 세션 (`session.adopt`, porchr#10): 이벤트 `agent_session_adopted`와 같은 값.
    /// 이어받지 않았으면 없다. `/clear`로 갈린 새 세션은 이어받지 않는다 (새 대화다). 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_from: Option<AdoptedFrom>,
    /// 이 세션을 fork해 간 porchr 세션들 (`session.fork`, 연 차례, porchr#10). 그 세션이 지워져도 남는다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forked_to: Vec<String>,
    /// 부모 세션. 있으면 sub, 없으면 main. 깊이는 한 단계라 부모는 늘 main이다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// 에이전트가 조율 도구로 띄운 sub면 띄운 세션
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_by: Option<String>,
    /// 우편함에서 전하기를 기다리는 글 수 (턴이 끝나면 전한다). 사용자의 허락을 기다리며 잡아 둔 글은 빼고 센다
    /// (그것은 `pendingPermissions`에 있다)
    #[serde(default, skip_serializing_if = "is_zero")]
    pub queued_messages: u32,
    /// 이 세션이 단계인 흐름. 원본은 흐름 파일이다 (`flow.get`)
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
    /// porchr에서 돈 이 세션의 턴의 토큰 (porchr#28). 아직 센 턴이 없으면 없다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<SessionTokens>,
    /// 이 세션의 agent spec (모델·effort). 정한 것이 없으면 없다 (에이전트 CLI 자기 설정과 모델 기본값을 따른다). 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<AgentSpec>,
    /// 아직 권한 모드를 정하지 않은 세션(띄운 적이 없고 `permissionMode`가 없다)을 지금 처음 띄우면 넘길 모드와 그 값을 정한 곳:
    /// 설정 파일(`[claude] default_permission_mode`) → 처음 실행 답, sub는 부모가 정한 모드가 있으면 그것. 화면이 대화 전에도 띄울 때의
    /// 모드를 보이게 한다. 정한 세션(`permissionMode`가 있다), 넘기지 않을 세션(CLI 자기 설정), 띄운 적이 있는 세션은 없다. 설정 파일이나
    /// 처음 실행 답이 바뀌면 다시 알린다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_permission_mode: Option<crate::EffectiveMode>,
    /// 띄운 적이 있는 세션에서 에이전트가 마지막으로 알린 권한 모드, 그 CLI의 이름 (Claude: `default`). 세션 안에서 바꿨으면 `permissionMode`
    /// (세션에 정한 모드)와 다르다: 지금 도는 모드를 보일 때는 이것이 먼저다. 알린 적이 없으면 없다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_permission_mode: Option<String>,
    /// 지금 턴(턴 중이면) 또는 이 코어에서 마지막으로 열린 턴: 누가 열었나와, 끝났으면 어떻게 끝났나. 화면은 턴이 끝난 때(턴 중 → 쉼·끝남)의
    /// 이 값으로 알릴지 가른다 (사용자가 보낸 글로 연 턴만 등). 턴이 끝나 쉼·끝남을 알리는 `sessions.changed`에는 그 턴의 끝이 이미 들어 있다.
    /// 이 코어에서 턴이 열린 적이 없으면 없다 (코어가 다시 뜬 뒤 아직 턴이 없다). 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnInfo>,
    /// 지금 도는 백그라운드 작업 수: 에이전트가 알린 목록(`session_state.backgroundTasks`, 백그라운드 명령·하위 에이전트)의 길이. 턴이 끝나도
    /// 남을 수 있다 (쉬지만 안에서 일이 남은 세션). 프로세스가 없으면(끝남) 0. 바뀌면 다시 알린다. 0이면 없다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "is_zero")]
    pub background_task_count: u32,
    /// 이 porchr 세션에서 대화 맥락이 압축된 횟수 (사용자의 `/compact`와 자동 압축 모두. Claude: `system/compact_boundary` 줄 수). 이어받은
    /// 앞 대화의 압축은 들지 않는다. 0이면 없다. 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compactions: u32,
}

/// 턴 하나를 누가 열었나와 어떻게 끝났나 ([`SessionInfo::turn`])
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnInfo {
    /// 이 턴을 연 것. 사용량 한도로 멈춘 턴을 porchr가 한도가 풀린 뒤 이어 간 턴(`auto_continue`)은 멈춘 턴을 연 것 그대로다
    pub opener: TurnOpener,
    /// 턴을 연 글을 보낸 porchr 세션 (`opener`가 `session`·`flow`일 때. 글 여럿을 한 턴에 묶었으면 첫 글을 보낸 세션).
    /// `opener`가 `agent`면 이 턴이 잇는 일을 맡긴 main: 그 main이 보낸 글로 시작한 일이라 이 턴의 끝도 그 main에 보고한다 (없으면 보고하지
    /// 않는 턴)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session_id: Option<String>,
    /// 끝난 턴이면 그 끝 까닭 (`turn_ended.stopReason`). 도는 중이면 없다. 턴 끝 없이 쉼·끝남이 됐으면(턴을 연 글을 에이전트에 보내지 못했다:
    /// 보낸 쪽은 오류를 받는다. porchr가 나중에 전한 글이면 세션 기록에 오류) 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// 끝난 턴이 오류로 끝났다 (`turn_ended.isError`)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

/// 턴을 연 것 ([`TurnInfo::opener`])
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnOpener {
    /// 사용자가 보낸 글 (`session.prompt`: porchr-ui·`porchr prompt`, 사용자가 우편함에 넣은 글: `porchr send`·턴 중에 쌓은 글)
    User,
    /// 다른 porchr 세션이 보낸 글 (세션 우편함: `session_send`, `session_spawn`의 첫 글, sub의 끝 보고)
    Session,
    /// 흐름의 앞 단계 보고 (흐름 넘기기: 다음 단계의 첫 글)
    Flow,
    /// 에이전트가 스스로 열었다 (백그라운드 작업이 끝났다는 알림을 받았을 때 등)
    Agent,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

impl TurnOpener {
    /// 이름 (snake_case, JSON과 같다)
    pub fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Session => "session",
            Self::Flow => "flow",
            Self::Agent => "agent",
            Self::Unknown => "unknown",
        }
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 세션의 agent spec: porchr가 이 세션의 에이전트 CLI에 넘기는 모델·effort (권한 모드는 [`SessionInfo::permission_mode`]).
///
/// - 무엇이 이기나: 세션에서 고른 값(`session.spec.set`, `session.create`의 `model`·`effort`) → 설정 파일(`[claude] default_model`·
///   `default_effort`) → 없음 (넘기지 않는다: 에이전트 CLI 자기 설정과 모델 기본값을 따른다)
/// - 설정 파일 값은 그 세션의 에이전트를 처음 띄울 때 세션에 남는다 (설정 파일을 고치면 아직 띄우지 않은 세션부터 맞는다). 띄우기 전에는
///   띄울 때 쓸 설정 파일 값을 출처 `config`로 보인다
/// - sub 세션·흐름 단계는 만들 때 부모의 spec을 물려받는다. 그 뒤 부모를 바꿔도 그대로다
/// - 에이전트가 스스로 바꾼 값(바쁠 때의 대체 모델, effort 상한으로 잘린 값)은 넣지 않는다: 이어 갈 때도 spec으로 띄운다
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpec {
    /// 넘기는 모델: 그 CLI가 받는 이름 그대로 (모델 목록의 `value`, Claude `--model`·`set_model`). 없으면 넘기지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `model`을 정한 곳
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_origin: Option<crate::ValueOrigin>,
    /// 넘기는 effort (Claude `--effort`·설정 `effortLevel`: `low`·`medium`·`high`·`xhigh`·`max`). 없으면 넘기지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `effort`를 정한 곳
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_origin: Option<crate::ValueOrigin>,
    /// 턴이 도는 동안 바꿔서 아직 에이전트에 보내지 않았다: 그 턴이 끝나면 다음 질문보다 먼저 보낸다 (화면 "턴 끝에 바뀜")
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    /// 맞대기: 에이전트가 받아들였지만 알린 모델이 spec과 다르다 (바쁠 때의 대체 모델 등). porchr가 다시 덮어쓰지 않는다: 화면은 두 값을 같이
    /// 보인다 (알린 값은 `session_state.model`). 코어가 맞대는 때: 띄울 때·이어 갈 때, spec을 보낸 뒤, 에이전트가 바꿨다는 신호
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub model_differs: bool,
    /// 맞대기: 에이전트가 받아들였지만 알린 effort가 spec과 다르다 (모델의 effort 상한, 조직 상한 등). 알린 값은 `session_state.effort`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub effort_differs: bool,
}

impl AgentSpec {
    /// 정한 것도, 보낼 것도, 다른 것도 없다 (세션 목록에서 뺀다)
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// spec 칸들의 값 (바꾼 칸만, `agent_spec` 이벤트)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpecValues {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
}

impl SpecValues {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// 바꾼 모델·effort가 에이전트에 언제 가나
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpecDelivery {
    /// 에이전트가 쉬고 있어 바로 보냈다 (그 결과가 `agent_spec`의 `applied`·`rejected`로 뒤따른다)
    Now,
    /// 턴이 도는 중이라 그 턴이 끝나면 다음 질문보다 먼저 보낸다 ([`AgentSpec::pending`]): 한 턴이 한 spec으로 돌게
    TurnEnd,
    /// 에이전트가 떠 있지 않다 (띄우기 전, 닫힘): 보내지 않고 다음에 띄울 때 실행 인자로 넘긴다
    NextLaunch,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 에이전트 CLI가 고를 수 있다고 알린 모델 하나 (값은 그 CLI가 준 그대로)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentModel {
    /// 고를 때 넘기는 값 (Claude `value`: `default`·`opus`·`claude-opus-4-8` …, `--model`·`set_model`에 그대로)
    pub value: String,
    /// 그 CLI가 보이는 이름 (Claude `displayName`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// 그 CLI가 보이는 설명 (Claude `description`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 이 값이 가리키는 모델 id (Claude `resolvedModel`). 없으면 모른다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<String>,
    /// effort를 받는가 (Claude `supportsEffort`). 없으면 모른다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_effort: Option<bool>,
    /// 이 모델이 받는 effort, 그 CLI의 차례 (Claude `supportedEffortLevels`). 여기 없는 effort는 고를 수 없다
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_levels: Vec<String>,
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
