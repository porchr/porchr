//! 처음 실행 창: 에이전트마다 어떤 권한 모드로 띄울지. 답은 코어가 state 폴더에 두고 RPC로 읽고 쓴다.
//! 어느 UI도 특별하지 않다 (모든 UI는 코어의 클라이언트다): porchr-ui의 창, porchr-nvim `<leader>ap`, `porchr setup`이 같은 RPC를 쓴다

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 창의 답 셋. 순서는 더 묻는 쪽부터. 에이전트 CLI의 값으로 바꾸는 것은 어댑터다
pub const SETUP_CHOICES: [&str; 3] = ["manual", "auto", "bypass"];

/// `setup.get`·`setup.set`의 결과, `setup.changed` 알림
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetupResult {
    /// 에이전트마다 (0.1.0은 claude 하나)
    pub agents: Vec<AgentSetup>,
    /// 처음 실행 창에서 고른 조작 플러그인 (UI의 키 조작을 맡는 플러그인)의 이름: 설치한 플러그인이면 그 이름(`porchr-nvim`), 화면 묶음 안의 것이면
    /// `<묶음>.<폴더>`(`porchr-code.keymap`). 없으면 아직 고르지 않았다. 코어는 이름만 남긴다: 어떤 조작 플러그인이 깔렸는지, 그 이름을 어떻게
    /// 찾는지는 UI(porchr-ui)가 안다. 설정 파일 `[ui] plugins`·UI의 `--plugin`이 이것보다 먼저다 (UI가 본다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keymap: Option<String>,
}

impl SetupResult {
    pub fn agent(&self, name: &str) -> Option<&AgentSetup> {
        self.agents.iter().find(|a| a.agent == name)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSetup {
    /// 에이전트 (예: "claude")
    pub agent: String,
    /// 고를 것 셋 (manual → auto → bypass)
    pub choices: Vec<PermissionChoice>,
    /// 처음 실행 창의 답 (`choice` 이름). 없으면 아직 고르지 않았다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// 설정 파일의 기본 모드 (`[claude] default_permission_mode`). 있으면 답보다 먼저다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_value: Option<String>,
    /// 새 세션에 넘길 모드와 그 출처. 없으면 넘기지 않는다 (CLI 자기 설정)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<EffectiveMode>,
    /// 처음 실행 창을 띄워야 하나 (설정 파일 값도 답도 없다)
    pub needs_choice: bool,
    /// 읽지 못한 것 (설정 파일, 답 파일). 답 파일은 다시 고르면 새로 쓴다. 이것이 있어도 고를 수는 있다
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// 고를 것 하나
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionChoice {
    /// `manual` | `auto` | `bypass` ([`SETUP_CHOICES`])
    pub choice: String,
    /// 에이전트 CLI에 넘기는 값 (claude: `manual`, `auto`, `bypassPermissions`)
    pub mode: String,
    /// 그 모드가 하는 일 한 줄 (porchr의 말)
    pub description: String,
    /// 에이전트 자신의 경고 (bypass. `-p`에서는 에이전트의 경고 창이 뜨지 않아 이 창이 전한다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_warning: Option<AgentWarning>,
}

/// 에이전트가 자기 화면에 띄우는 글 그대로 (영어 원문, 번역하지 않는다)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentWarning {
    /// 어디서 옮겼나 (예: "Claude Code 2.1.319 bypass 경고 창")
    pub source: String,
    pub title: String,
    /// 문단마다
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// 넘길 모드와 그 값을 정한 곳
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveMode {
    /// 에이전트 CLI에 넘기는 값
    pub mode: String,
    pub origin: ValueOrigin,
}

/// 값을 정한 곳
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ValueOrigin {
    /// 세션 옵션 (`porchr new --permission-mode`·`--model`·`--effort`, `session.create`의 `permissionMode`·`model`·`effort`, spec 창
    /// `session.spec.set`), 또는 sub·흐름 단계가 만들 때 물려받은 부모의 세션 옵션
    Session,
    /// 설정 파일 (`[claude] default_permission_mode`·`default_model`·`default_effort`)
    Config,
    /// 처음 실행 창의 답 (state 폴더)
    Setup,
    /// 세션 안에서 바꾼 모드: 이어가기로 다시 띄울 때 에이전트 CLI가 마지막으로 알린 모드를 넘겼다 (세션 메타 `agentPermissionMode`),
    /// 또는 sub가 부모가 세션 안에서 바꾼 지금 모드를 이어받았다
    Agent,
    /// 이 세션을 띄운 에이전트가 고른 모델·effort: main이 sub를 띄우며(`session.spawn`), 앞 흐름 단계가 넘기며(`flow.handoff`)
    AgentPick,
    /// 다른 에이전트의 세션이 띄운 sub·흐름 단계의 권한 모드: 부모(앞 단계)의 모드와 사용자가 이 에이전트에 정해 둔 모드 가운데 더 엄한 쪽으로
    /// 맞췄고 그것이 정해 둔 모드가 아니다 (부모가 더 엄하다, 정해 둔 것이 없어 manual)
    Stricter,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

impl ValueOrigin {
    pub fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Config => "config",
            Self::Setup => "setup",
            Self::Agent => "agent",
            Self::AgentPick => "agent_pick",
            Self::Stricter => "stricter",
            Self::Unknown => "unknown",
        }
    }
}

/// `setup.set`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetupSetParams {
    pub agent: String,
    /// `manual` | `auto` | `bypass`
    pub choice: String,
}

/// 조작 플러그인 이름의 가장 긴 길이 (바이트). 이름은 비지 않고, 제어 문자·앞뒤 공백이 없다 ([`valid_keymap_name`])
pub const SETUP_KEYMAP_MAX: usize = 200;

/// 처음 실행 창의 조작 플러그인 답으로 받을 수 있는 이름인가 (`setup.keymap.set`). 깔렸는지는 보지 않는다 (코어는 플러그인을 모른다)
pub fn valid_keymap_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= SETUP_KEYMAP_MAX && name.trim() == name && !name.chars().any(char::is_control)
}

/// `setup.keymap.set` (처음 실행 창의 조작 플러그인 답)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetupKeymapParams {
    /// 조작 플러그인 이름 ([`SetupResult::keymap`])
    pub keymap: String,
}
