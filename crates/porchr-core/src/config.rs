//! porchr 사용자 설정 (`~/.config/porchr/config.toml`). 파일이 없으면 기본값이다. 코어는 이 파일을 만들지 않는다.
//!
//! ```toml
//! # 글 언어: "ko" | "en". 없으면 영어 (로케일은 보지 않는다). 코어·CLI·porchr-ui가 같이 읽는다.
//! # 고치면 코어는 1초쯤 뒤 새 글부터 그 언어로 쓴다 (이미 기록에 남은 글은 그대로)
//! # lang = "ko"
//!
//! [claude]
//! # 새 세션의 권한 모드. 적으면 처음 실행 답(`porchr setup`, porchr-ui 처음 실행 창)보다 먼저다.
//! # 둘 다 없으면 넘기지 않는다 (claude 자기 설정)
//! # default_permission_mode = "auto"   # acceptEdits | auto | bypassPermissions | manual | dontAsk | plan
//! # 새 세션의 모델·effort (claude --model·--effort). 세션에서 고른 값(porchr new --model·--effort, spec 창)이 먼저고, 없으면 넘기지 않는다
//! # (claude 자기 설정과 모델 기본값). 넘기면 Claude Code 설정 model·effortLevel보다 이긴다 (실행 인자가 먼저).
//! # 그 세션의 claude를 처음 띄울 때 세션에 남는다: 고치면 아직 띄우지 않은 세션부터. 모르는 effort면 그 세션의 claude를 띄우지 않는다
//! # default_model = "sonnet"   # 모델 목록의 이름 (opus, sonnet, haiku, claude-opus-4-8 …: claude가 받는 이름 그대로)
//! # default_effort = "high"    # low | medium | high | xhigh | max
//! # 턴이 끝나면 다음 질문을 짐작해 입력창에 흐리게 보인다 (claude --prompt-suggestions). 같은 모델로 만들어 사용량이
//! # 조금 더 든다. 기본 true
//! # prompt_suggestions = false
//! # 세션의 첫 질문을 보내면 claude에 세션 제목을 한 번 물어 세션 이름으로 쓴다 (generate_session_title: 작은 모델 호출 하나,
//! # Claude Code 기록에도 ai-title로 남는다). 첫 질문은 이름이 되지 않는다: 끄면 이름이 없고 화면은 세션 id. 사용자가 정한 이름이
//! # 늘 이긴다. 기본 true. 고치면 다음 질문부터
//! # session_title = false
//! # 사용량 한도(5시간 등)로 멈춘 세션을 한도가 풀리면 porchr가 이어 간다: Claude Code 터미널의 자동 이어 가기와 같은 글을 보낸다
//! # (`claude -p`에는 그것이 없다). 잇달아 3번까지, 24시간 넘게 남은 한도는 기다리지 않는다, 기다리는 동안 턴 멈추기로 취소.
//! # 적지 않으면 Claude Code 설정 `autoContinueAtUsageLimit`를 따르고, 그것도 없으면 켬 (Claude Code 기본값). 고치면 다음 한도부터
//! # auto_continue_at_usage_limit = false
//! # porchr는 claude에 CLAUDE*·ANTHROPIC*·HERDR_*·ORCA_*·TMUX·TMUX_PANE을 넘기지 않는다 (코어를 띄운 곳의 것이 물려 들어가지
//! # 않게, API 키로 돌지 않게). 그래도 넘길 이름을 적는다. 뺀 이름과 넘긴 이름은 agent_launch 이벤트에 남는다 (`porchr events`, 대화 창에는 그리지 않는다)
//! # pass_env = ["ANTHROPIC_BASE_URL", "CLAUDE_CODE_MAX_OUTPUT_TOKENS"]
//!
//! [grok]
//! # Grok 세션의 같은 칸들. 없는 칸은 [claude]의 값이 아니라 Grok 자기 설정을 따른다
//! # default_permission_mode = "manual"   # manual | auto | bypassPermissions
//! # default_model = "grok-4.7"
//! # default_effort = "high"    # low | medium | high | xhigh
//! # porchr는 grok에 XAI_*·GROK_*(GROK_HOME 빼고)도 넘기지 않는다. 그래도 넘길 이름을 적는다
//! # pass_env = ["XAI_API_KEY"]
//!
//! [antigravity]
//! # Antigravity CLI(`agy`) 세션의 같은 칸들. 없는 칸은 Antigravity의 기본값이다
//! # default_permission_mode = "manual"   # manual | accept-edits | auto | plan | bypassPermissions
//! # default_model = "gemini-helium"
//! # default_effort = "high"    # none | low | medium | high | xhigh | max (모델마다 다르다)
//! # porchr는 agy에 GEMINI_API_KEY·ANTIGRAVITY_*·AGY_*(AGY_CLI_* 빼고)도 넘기지 않는다. 그래도 넘길 이름을 적는다
//! # pass_env = ["GEMINI_API_KEY"]
//!
//! [codex]
//! # Codex CLI(`codex`) 세션의 같은 칸들. 없는 칸은 Codex 자기 설정(`~/.codex/config.toml`)을 따른다
//! # default_permission_mode = "manual"   # manual | auto | bypassPermissions
//! # default_model = "gpt-6.2-sol"
//! # default_effort = "high"    # low | medium | high | xhigh | … (모델마다 다르다)
//! # porchr는 codex에 OPENAI_API_KEY·CODEX_*(CODEX_HOME 등 자리는 빼고)도 넘기지 않는다. 그래도 넘길 이름을 적는다
//! # pass_env = ["OPENAI_API_KEY"]
//!
//! # 폴더·세션 종류별 agent spec 기본값. 항목마다 조건 agent(꼭)·path(그 폴더와 그 아래, 없으면 모든 폴더)·kind(main | sub | flow,
//! # 없으면 모두)와 값 model·effort·permission_mode. 칸마다 따로 찾는다: 세션에서 고른 값 > path·kind가 다 맞는 항목 > kind만 맞는 항목 >
//! # path만 맞는 항목 > (sub·흐름 단계) 부모·앞 단계의 값 > agent만 적은 항목 > [claude] default_* (권한 모드는 그다음 처음 실행 답).
//! # path가 둘 다 맞으면 더 깊은 폴더가, 조건까지 같으면 뒤에 적은 항목이 이긴다. 세션에 정하는 때는 [claude] default_*와 같다
//! # (main은 처음 띄울 때, sub·흐름 단계는 만들 때). 예: main에서 모델을 opus로 바꿔도, path만 적은 항목(model = "sonnet")이 맞는 폴더에
//! # 띄운 sub는 sonnet이다 (폴더 값이 부모의 값보다 먼저)
//! # [[defaults]]
//! # agent = "claude"
//! # path = "~/dev/project-a"
//! # model = "opus"
//! # [[defaults]]
//! # agent = "claude"
//! # path = "~/dev/project-a"
//! # kind = "sub"
//! # model = "sonnet"
//! # effort = "medium"
//! # permission_mode = "auto"
//!
//! # 모델 창(porchr-ui) 맨 위 Pinned 영역: 자주 쓰는 spec에 이름을 붙인다. 고르면 적은 칸만 바꾼다 (그 agent의 세션에서만)
//! # [[pinned]]
//! # name = "코딩용"
//! # agent = "claude"
//! # model = "opus"
//! # effort = "xhigh"
//! # permission_mode = "auto"
//!
//! # 맨 위 칸: 에이전트를 고르지 않고 연 새 세션의 에이전트 (sub는 부모의 것). 없으면 claude
//! # default_agent = "grok"
//!
//! [core]
//! # porchr-ui가 띄운 코어에서 마지막 porchr-ui가 닫힐 때 (다른 porchr-ui가 붙어 있으면, 직접 띄운 `porchr daemon`이면 아무것도 하지 않는다):
//! # "drain"(기본) 하던 일(도는 턴·우편함 글·승인된 흐름의 다음 단계)을 마치면 코어가 스스로 꺼진다, 그사이 porchr-ui가 다시 붙으면 그만둔다.
//! #   사용자의 답을 기다리는 턴과 사용량 한도가 풀리길 기다리는 세션은 기다리지 않는다 (코어가 꺼지며 멈춘다)
//! # "stop" porchr-ui가 코어도 끈다 (도는 턴이 있으면 먼저 묻는다) | "keep" 코어를 남긴다. 닫을 때마다 읽는다
//! # on_ui_quit = "keep"
//! # 턴이 도는 동안(사용자의 답을 기다리는 턴도)과 에이전트가 남긴 백그라운드 작업이 있는 동안 macOS가 잠들지 않게 한다 (`caffeinate -is`와
//! # 같다. 화면 꺼짐은 막지 않는다. 배터리로 쓸 때 덮개를 닫으면 그래도 잠든다). 기본 true. 고치면 1초쯤 뒤부터
//! # prevent_idle_sleep = false
//! # 백그라운드 작업만 남았을 때 마지막 턴이 끝난 뒤 몇 시간까지 막나 (기본 3, 소수도 된다). 끝나지 않는 작업(개발 서버)이 있어도 그 뒤에는
//! # 잠들 수 있다. 0이면 턴이 도는 동안만, "unlimited"면 작업이 남은 동안 늘. 고치면 1초쯤 뒤부터
//! # background_awake_hours = 8
//!
//! [store]
//! # 원본(CLI와 주고받은 줄, 세션 폴더의 raw.*)을 마지막으로 쓴 지 N일이 지나면 지운다. 기본은 지우지 않는다.
//! # 하루 넘게 쓰지 않은 원본은 늘 압축한다 (raw.NNNN.jsonl.zst). events.jsonl·session.json은 지우지 않는다
//! # raw_keep_days = 90
//!
//! [canvas]
//! # 캔버스: 사용자가 시킨 글(이슈 목록, 작업 계획, 대화 정리 …)을 에이전트가 main 세션 폴더의 .porchr/canvas/ 아래 Markdown 파일로
//! # 쓴다 (에이전트 자기 Write·Edit, 사용자 권한 모드대로). porchr는 claude를 띄울 때 그 자리와 쓰는 때를 안내 글에 넣는다.
//! # 띄울 때마다 읽는다 (고치면 다음에 띄우는 claude부터)
//! # 캔버스 안내 글을 넣나. 끄면 안내 글도, 하위 폴더 sub에 넘기는 --add-dir도 없다. 기본 true
//! # enabled = false
//! # 늘 고쳐 둘 캔버스: name은 .porchr/canvas/ 아래 경로(.md 없이), desc는 무엇을 적을지 (사용자 글 그대로 안내 글에 들어간다).
//! # main 세션에만 준다. 비어 있으면(기본) 에이전트는 그 대화에서 시킬 때만 쓴다
//! # keep = [{ name = "결정", desc = "사용자와 정한 것" }, { name = "f-1/계획" }]
//!
//! [ui_tools]
//! # 에이전트가 porchr-ui 화면을 다루는 도구: ui_view(탭·window와 보이는 것 읽기), ui_open(캔버스나 세션을 열 자리 고르기). 사용자의
//! # 포커스·지금 탭·지금 window는 바꾸지 않는다. 끄면 두 도구와 설명을 에이전트에 주지 않는다. 기본 true. 띄울 때마다 읽는다
//! # enabled = false
//!
//! [orchestration]
//! # 세션 사이의 조율. 고치면 다음 요청부터 따른다 (코어를 다시 띄우지 않아도 된다)
//! # 다른 세션의 에이전트가 session_send로 보낸 글을 받나: "accept"(기본) | "refuse" (모든 세션). 사용자의 porchr send,
//! # sub를 띄울 때의 첫 글, sub의 끝 보고는 이것과 상관없다
//! # inbound = "refuse"
//! # 에이전트가 띄운 sub가 부모의 글로 시작한 턴을 끝내면 그 마지막 글을 부모 우편함에 넣는다 (부모가 쉬고 있으면 그 글로 턴을 시작한다). 기본 true
//! # notify_parent = false
//! # main 하나에 같이 도는 sub 수 (넘으면 session_spawn이 도구 오류로 답한다). 기본 4
//! # max_running_subs = 4
//!
//! [flow]
//! # 흐름: 단계를 새 맥락의 다음 main 세션으로 넘긴다. 고치면 다음 요청부터 따른다
//! # 에이전트가 flow_handoff로 넘기려 하면 사용자에게 묻는다 (승인 · 고쳐서 승인 · 거절). 기본 true.
//! # 끄면 묻지 않고 넘기고, flow_handoff는 사용자의 권한 모드를 따른다 (다음에 띄우는 claude부터)
//! # gate = false
//! # 문을 껐을 때 흐름이 묻지 않고 가는 단계 수 (기본: steps의 단계 수, 없으면 10). "unlimited"면 상한 없이 (단계가 사용자에게 보고할 때까지)
//! # max_steps_without_allow = 6
//! # 고정 흐름 틀: 단계 이름과 차례 (넘길 때 다음 단계 이름을 따로 주지 않으면 이 차례로 붙인다). desc는 그 단계 main의 첫 글에 들어간다.
//! # 적지 않으면 틀이 없다: 단계 이름은 넘길 때 준 이름, 없으면 "Step N"
//! # steps = [{ name = "조사", desc = "무엇이 있는지 찾아 정리한다" }, { name = "구현" }]
//! ```

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// 글 언어. 값은 `porchr_client::lang`이 읽는다 (모르는 값이어도 다른 칸은 읽게 모양을 묻지 않는다)
    #[serde(default)]
    #[allow(dead_code)]
    pub lang: Option<toml::Value>,
    /// 에이전트를 고르지 않고 연 새 세션의 에이전트 (sub는 부모의 것). 없으면 [`DEFAULT_AGENT`]
    #[serde(default)]
    pub default_agent: Option<String>,
    #[serde(default)]
    pub claude: ClaudeConfig,
    #[serde(default)]
    pub grok: AgentSection,
    #[serde(default)]
    pub antigravity: AgentSection,
    #[serde(default)]
    pub codex: AgentSection,
    /// 코어 수명: porchr-ui를 닫을 때, 잠자기 막기
    #[serde(default)]
    pub core: CoreConfig,
    #[serde(default)]
    pub store: StoreConfig,
    #[serde(default)]
    pub canvas: CanvasConfig,
    /// 에이전트가 porchr-ui 화면을 다루는 도구 (porchr-ui가 읽는 `[ui]`와 다른 절: 도구를 주는 것은 코어다)
    #[serde(default)]
    pub ui_tools: UiToolsConfig,
    #[serde(default)]
    pub orchestration: OrchestrationConfig,
    #[serde(default)]
    pub flow: FlowConfig,
    /// 폴더·세션 종류별 agent spec 기본값 (`[[defaults]]`, 적은 차례)
    #[serde(default)]
    pub defaults: Vec<SpecRule>,
    /// 이름 붙인 spec (`[[pinned]]`, 적은 차례)
    #[serde(default)]
    pub pinned: Vec<PinnedDef>,
    /// porchr-ui의 설정 (플러그인 등). 코어는 읽지 않는다
    #[serde(default)]
    #[allow(dead_code)]
    pub ui: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreConfig {
    /// porchr-ui가 띄운 코어에서 마지막 porchr-ui가 닫힐 때 (기본 drain)
    #[serde(default)]
    pub on_ui_quit: Option<OnUiQuit>,
    /// 턴이 도는 동안과 백그라운드 작업이 남은 동안 macOS가 잠들지 않게 한다 (기본 켬)
    #[serde(default)]
    pub prevent_idle_sleep: Option<bool>,
    /// 백그라운드 작업만 남았을 때 마지막 턴이 끝난 뒤 막는 시간 (기본 [`BACKGROUND_AWAKE`])
    #[serde(default)]
    pub background_awake_hours: Option<AwakeHours>,
}

/// `[core] background_awake_hours`의 기본: 3시간. Claude Code의 백그라운드 명령은 길어야 2시간이라 긴 시험·빌드는 다 들고, 켜 둔 개발 서버
/// 때문에 밤새 깨어 있지는 않는다
pub const BACKGROUND_AWAKE: Duration = Duration::from_secs(3 * 3600);

/// 시간 수(0 이상, 소수도) 또는 `"unlimited"`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwakeHours {
    Hours(Duration),
    Unlimited,
}

impl<'de> Deserialize<'de> for AwakeHours {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = AwakeHours;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a number of hours (0 or more) or \"unlimited\"")
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<AwakeHours, E> {
                Duration::try_from_secs_f64(v * 3600.0).map(AwakeHours::Hours).map_err(|_| E::invalid_value(serde::de::Unexpected::Float(v), &self))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<AwakeHours, E> {
                Duration::try_from_secs_f64(v as f64 * 3600.0).map(AwakeHours::Hours).map_err(|_| E::invalid_value(serde::de::Unexpected::Signed(v), &self))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<AwakeHours, E> {
                match v {
                    "unlimited" => Ok(AwakeHours::Unlimited),
                    _ => Err(E::invalid_value(serde::de::Unexpected::Str(v), &self)),
                }
            }
        }
        d.deserialize_any(V)
    }
}

impl CoreConfig {
    pub fn on_ui_quit(&self) -> OnUiQuit {
        self.on_ui_quit.unwrap_or(OnUiQuit::Drain)
    }

    pub fn prevent_idle_sleep(&self) -> bool {
        self.prevent_idle_sleep.unwrap_or(true)
    }

    /// 백그라운드 작업만 남았을 때의 상한 (None이면 없다)
    pub fn background_awake(&self) -> Option<Duration> {
        match self.background_awake_hours {
            None => Some(BACKGROUND_AWAKE),
            Some(AwakeHours::Hours(d)) => Some(d),
            Some(AwakeHours::Unlimited) => None,
        }
    }
}

/// `[core] on_ui_quit`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnUiQuit {
    Drain,
    Stop,
    Keep,
}

impl OnUiQuit {
    pub fn action(self) -> porchr_proto::rpc::UiQuitAction {
        use porchr_proto::rpc::UiQuitAction;
        match self {
            Self::Drain => UiQuitAction::Drain,
            Self::Stop => UiQuitAction::Stop,
            Self::Keep => UiQuitAction::Keep,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeConfig {
    pub default_permission_mode: Option<String>,
    /// 새 세션의 모델 (세션에서 고른 값이 없을 때). 처음 띄울 때 세션에 남는다
    pub default_model: Option<String>,
    /// 새 세션의 effort (세션에서 고른 값이 없을 때). 처음 띄울 때 세션에 남는다
    pub default_effort: Option<String>,
    pub prompt_suggestions: Option<bool>,
    /// 첫 질문을 보내면 CLI에 세션 제목을 묻는다. 없으면 켬
    pub session_title: Option<bool>,
    /// 사용량 한도로 멈춘 세션을 한도가 풀리면 이어 간다. 없으면 Claude Code 자기 설정 `autoContinueAtUsageLimit`, 그것도 없으면 켬
    pub auto_continue_at_usage_limit: Option<bool>,
    /// 빼는 환경 변수라도 claude에 넘길 이름
    #[serde(default)]
    pub pass_env: Vec<String>,
}

/// `[grok]`·`[antigravity]`·`[codex]`: `[claude]`와 같은 이름의 칸 (그 에이전트가 하지 못하는 것의 칸은 없다)
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSection {
    pub default_permission_mode: Option<String>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    /// 빼는 환경 변수라도 그 에이전트에 넘길 이름
    #[serde(default)]
    pub pass_env: Vec<String>,
}

impl AgentSection {
    fn settings(&self) -> AgentSettings {
        AgentSettings {
            default_permission_mode: self.default_permission_mode.clone(),
            default_model: self.default_model.clone(),
            default_effort: self.default_effort.clone(),
            pass_env: self.pass_env.clone(),
            ..AgentSettings::default()
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreConfig {
    /// 마지막으로 쓴 지 이 날수가 지난 압축 원본 조각을 지운다. 없으면 지우지 않는다
    pub raw_keep_days: Option<u32>,
}

/// 세션 종류 (`[[defaults]]`의 `kind`): main, sub (부모가 있다), 흐름 단계 (흐름이 넘겨 만든 다음 단계 main)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionKind {
    Main,
    Sub,
    Flow,
}

/// `[[defaults]]` 하나
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecRule {
    /// 에이전트 이름 (꼭 적는다: 모델·권한 모드 이름이 에이전트마다 다르다)
    pub agent: String,
    /// 그 폴더와 그 아래 (`~/`로 시작하거나 절대 경로). 없으면 모든 폴더
    pub path: Option<String>,
    /// 세션 종류. 없으면 모두
    pub kind: Option<SessionKind>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

/// `[[pinned]]` 하나
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedDef {
    pub name: String,
    pub agent: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

impl PinnedDef {
    pub fn to_proto(&self) -> porchr_proto::rpc::PinnedSpec {
        porchr_proto::rpc::PinnedSpec {
            name: self.name.clone(),
            agent: self.agent.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            permission_mode: self.permission_mode.clone(),
        }
    }
}

/// `~`·`~/…`는 홈 폴더 아래로 (홈을 모르면 그대로)
pub fn expand_home(path: &str) -> std::path::PathBuf {
    let home = || std::env::var_os("HOME").filter(|h| !h.is_empty()).map(std::path::PathBuf::from);
    match path.strip_prefix('~') {
        Some("") => home().unwrap_or_else(|| path.into()),
        Some(rest) if rest.starts_with('/') => home().map(|h| h.join(rest.trim_start_matches('/'))).unwrap_or_else(|| path.into()),
        _ => path.into(),
    }
}

/// 설정 파일에 자기 절이 있는 에이전트
pub const AGENT_SECTIONS: &[&str] = &["claude", "grok", "antigravity", "codex"];

/// 설정에 `default_agent`가 없을 때의 기본 에이전트
pub const DEFAULT_AGENT: &str = "claude";

/// 에이전트 하나에 쓰는 설정 (그 에이전트의 절에서: `[claude]`, `[grok]`, `[antigravity]`, `[codex]`)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSettings {
    pub default_permission_mode: Option<String>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    /// 다음 질문 추천을 켜나
    pub prompt_suggestions: bool,
    /// 세션 이름을 CLI 제목으로 하나
    pub session_title: bool,
    /// 사용량 한도로 멈춘 세션을 이어 가나. 없으면 그 CLI 자기 설정
    pub auto_continue_at_usage_limit: Option<bool>,
    /// 빼는 환경 변수라도 넘길 이름
    pub pass_env: Vec<String>,
}

impl Config {
    /// 기본 에이전트 (빈 값은 적지 않은 것)
    pub fn default_agent(&self) -> &str {
        self.default_agent.as_deref().map(str::trim).filter(|a| !a.is_empty()).unwrap_or(DEFAULT_AGENT)
    }

    /// 이 에이전트의 설정. 절이 없는 에이전트는 아무것도 정하지 않은 것이다: 다른 에이전트의 절(`[claude]`)을 쓰지 않는다 (모델·권한 모드
    /// 이름이 다르고, `pass_env`로 넘긴 비밀 값이 다른 회사의 CLI에 가지 않게)
    pub fn agent(&self, name: &str) -> AgentSettings {
        match name {
            "claude" => AgentSettings {
                default_permission_mode: self.claude.default_permission_mode.clone(),
                default_model: self.claude.default_model.clone(),
                default_effort: self.claude.default_effort.clone(),
                prompt_suggestions: self.claude.prompt_suggestions(),
                session_title: self.claude.session_title(),
                auto_continue_at_usage_limit: self.claude.auto_continue_at_usage_limit,
                pass_env: self.claude.pass_env.clone(),
            },
            "grok" => self.grok.settings(),
            "antigravity" => self.antigravity.settings(),
            "codex" => self.codex.settings(),
            _ => AgentSettings::default(),
        }
    }

    /// 모양은 맞지만 쓸 수 없는 값 (serde가 보지 못하는 것): `[[defaults]]`·`[[pinned]]`의 빈 agent·이름, 절대 경로가 아닌 path
    pub fn validate(&self) -> Result<()> {
        for (i, r) in self.defaults.iter().enumerate() {
            if r.agent.trim().is_empty() {
                anyhow::bail!(t!("config.defaults_no_agent", n = i + 1).into_owned());
            }
            if let Some(p) = &r.path {
                if !expand_home(p).is_absolute() {
                    anyhow::bail!(t!("config.defaults_bad_path", n = i + 1, path = p).into_owned());
                }
            }
        }
        for (i, p) in self.pinned.iter().enumerate() {
            if p.name.trim().is_empty() || p.agent.trim().is_empty() {
                anyhow::bail!(t!("config.pinned_no_name", n = i + 1).into_owned());
            }
        }
        Ok(())
    }
}

/// `[orchestration]`
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrchestrationConfig {
    pub inbound: Option<Inbound>,
    pub notify_parent: Option<bool>,
    pub max_running_subs: Option<u32>,
}

/// `[canvas]`
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasConfig {
    /// 캔버스 안내 글을 에이전트에 주나 (기본 켬). 끄면 안내 글과 하위 폴더 sub의 `--add-dir`을 뺀다
    pub enabled: Option<bool>,
    /// 늘 고쳐 둘 캔버스 (main 세션에만)
    #[serde(default)]
    pub keep: Vec<KeepCanvas>,
}

/// `[ui_tools]`
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiToolsConfig {
    /// `ui_view`·`ui_open`을 에이전트에 주나 (기본 켬)
    pub enabled: Option<bool>,
}

impl UiToolsConfig {
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

/// 늘 고쳐 둘 캔버스 하나
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeepCanvas {
    /// 캔버스 이름: `.porchr/canvas/` 아래 경로, `.md` 없이 (`f-1/계획`)
    pub name: String,
    /// 무엇을 적을지 (사용자 글 그대로)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
}

impl CanvasConfig {
    /// 캔버스 안내 글을 주나 (기본 켬)
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    /// 쓸 수 있는 `keep`과 버린 이름 (코어 기록에). 이름은 앞뒤 빈칸과 끝의 `.md`를 떼고, 빈 이름·절대 경로·`.`·`..`·빈 마디가 든
    /// 이름은 버린다 (캔버스 폴더 밖을 가리키지 않게). `desc`는 앞뒤 빈칸만 떼고 비면 없다
    pub fn keep_cleaned(&self) -> (Vec<KeepCanvas>, Vec<String>) {
        let (mut ok, mut dropped) = (vec![], vec![]);
        for k in &self.keep {
            let name = k.name.trim();
            let name = name.strip_suffix(".md").unwrap_or(name);
            let bad = name.is_empty() || name.starts_with('/') || name.split('/').any(|p| p.is_empty() || p == "." || p == "..");
            if bad {
                dropped.push(k.name.clone());
                continue;
            }
            let desc = k.desc.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(String::from);
            ok.push(KeepCanvas { name: name.to_string(), desc });
        }
        (ok, dropped)
    }
}

/// `[flow]`
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowConfig {
    pub gate: Option<bool>,
    #[serde(default)]
    pub steps: Vec<FlowStepDef>,
    /// 문을 껐을 때(`gate = false`) 묻지 않고 넘기는 흐름의 단계 수 상한, 또는 `"unlimited"` (없으면 [`crate::flow::limit_without_allow`]의 기본)
    pub max_steps_without_allow: Option<porchr_proto::StepLimit>,
}

/// 흐름 틀의 단계 하나
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowStepDef {
    pub name: String,
    pub desc: Option<String>,
}

impl FlowConfig {
    /// 사용자의 문 (기본 켬)
    pub fn gate(&self) -> bool {
        self.gate.unwrap_or(true)
    }
}

/// 다른 세션의 에이전트가 보낸 글을 받나
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Inbound {
    #[default]
    Accept,
    Refuse,
}

impl OrchestrationConfig {
    pub fn refuses_inbound(&self) -> bool {
        self.inbound == Some(Inbound::Refuse)
    }

    pub fn notify_parent(&self) -> bool {
        self.notify_parent.unwrap_or(true)
    }

    pub fn max_running_subs(&self) -> u32 {
        self.max_running_subs.unwrap_or(crate::hub::MAX_RUNNING_SUBS)
    }
}

impl ClaudeConfig {
    /// 다음 질문 추천을 켜나 (기본 켬)
    pub fn prompt_suggestions(&self) -> bool {
        self.prompt_suggestions.unwrap_or(true)
    }

    /// 세션 이름을 CLI 제목으로 하나 (기본 켬)
    pub fn session_title(&self) -> bool {
        self.session_title.unwrap_or(true)
    }
}

pub fn load(path: &Path) -> Result<Config> {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            let c: Config = toml::from_str(&s).with_context(|| t!("config.read_failed", path = path.display()).into_owned())?;
            c.validate().with_context(|| t!("config.read_failed", path = path.display()).into_owned())?;
            Ok(c)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e).with_context(|| t!("config.open_failed", path = path.display()).into_owned()),
    }
}

#[cfg(test)]
mod tests {
    /// `[claude]`의 값은 claude에만 간다: 다른 에이전트는 아무것도 정하지 않은 것
    #[test]
    fn agent_settings_do_not_leak_to_other_agents() {
        let c: super::Config =
            toml::from_str("[claude]\ndefault_model = \"opus\"\ndefault_permission_mode = \"plan\"\npass_env = [\"ANTHROPIC_BASE_URL\"]\nauto_continue_at_usage_limit = false\n").unwrap();
        let claude = c.agent("claude");
        assert_eq!((claude.default_model.as_deref(), claude.pass_env.as_slice()), (Some("opus"), ["ANTHROPIC_BASE_URL".to_string()].as_slice()));
        assert!(claude.prompt_suggestions && claude.session_title, "적지 않은 칸은 기본 켬");
        assert_eq!(c.agent("grok"), super::AgentSettings::default());
        let c: super::Config = toml::from_str("[grok]\ndefault_model = \"grok-4.7\"\n[antigravity]\ndefault_effort = \"low\"\npass_env = [\"GEMINI_API_KEY\"]\n").unwrap();
        let (grok, agy) = (c.agent("grok"), c.agent("antigravity"));
        assert_eq!((grok.default_model.as_deref(), grok.default_effort, grok.pass_env.len()), (Some("grok-4.7"), None, 0));
        assert_eq!((agy.default_model, agy.default_effort.as_deref(), agy.pass_env), (None, Some("low"), vec!["GEMINI_API_KEY".to_string()]));
    }

    #[test]
    fn keep_canvases_stay_inside_the_canvas_folder() {
        use super::{CanvasConfig, KeepCanvas};
        let k = |name: &str, desc: Option<&str>| KeepCanvas { name: name.into(), desc: desc.map(String::from) };
        let c = CanvasConfig {
            enabled: None,
            keep: vec![k(" 결정.md ", Some(" 사용자와 정한 것 ")), k("f-1/계획", Some("  ")), k("", None), k("/etc/x", None), k("../밖", None), k("a//b", None), k("a/./b", None)],
        };
        let (ok, dropped) = c.keep_cleaned();
        assert_eq!(ok, [k("결정", Some("사용자와 정한 것")), k("f-1/계획", None)]);
        assert_eq!(dropped, ["", "/etc/x", "../밖", "a//b", "a/./b"]);
    }

    use super::*;

    #[test]
    fn missing_file_is_default() {
        let c = load(Path::new("/nonexistent/porchr/config.toml")).unwrap();
        assert!(c.claude.default_permission_mode.is_none());
        assert!(c.claude.prompt_suggestions(), "다음 질문 추천은 기본 켬");
        assert!(c.claude.session_title(), "세션 이름 = CLI 제목은 기본 켬");
        assert!(!toml::from_str::<Config>("[claude]\nsession_title = false\n").unwrap().claude.session_title());
        let c: Config = toml::from_str("[claude]\nprompt_suggestions = false\n").unwrap();
        assert!(!c.claude.prompt_suggestions());
        assert!(c.claude.pass_env.is_empty());
        let c: Config = toml::from_str("[claude]\npass_env = [\"ANTHROPIC_BASE_URL\"]\n").unwrap();
        assert_eq!(c.claude.pass_env, vec!["ANTHROPIC_BASE_URL"]);
        // 사용량 한도 자동 이어 가기: 적지 않으면 None (Claude Code 설정을 따른다)
        assert_eq!(c.claude.auto_continue_at_usage_limit, None);
        let c: Config = toml::from_str("[claude]\nauto_continue_at_usage_limit = false\n").unwrap();
        assert_eq!(c.claude.auto_continue_at_usage_limit, Some(false));
    }

    #[test]
    fn parses_permission_mode_and_rejects_typos() {
        let c: Config = toml::from_str("[claude]\ndefault_permission_mode = \"auto\"\n").unwrap();
        assert_eq!(c.claude.default_permission_mode.as_deref(), Some("auto"));
        assert!(toml::from_str::<Config>("[claude]\ndefault_permision_mode = \"auto\"\n").is_err());
        let c: Config = toml::from_str("[claude]\ndefault_model = \"sonnet\"\ndefault_effort = \"high\"\n").unwrap();
        assert_eq!((c.claude.default_model.as_deref(), c.claude.default_effort.as_deref()), (Some("sonnet"), Some("high")));
        assert!(toml::from_str::<Config>("[claude]\nmodel = \"sonnet\"\n").is_err(), "칸 이름이 틀리면 설정 전체를 읽지 않는다");
        // 맥락 보드는 없앴다: [board]는 받아들이지 않는다 (모르는 설정이라 설정 전체를 읽지 않는다)
        assert!(toml::from_str::<Config>("[board]\nenabled = false\n").is_err());
        let c: Config = toml::from_str("[canvas]\nkeep = [{ name = \"결정\", desc = \"사용자와 정한 것\" }, { name = \"f-1/계획\" }]\n").unwrap();
        assert!(c.canvas.enabled() && !toml::from_str::<Config>("[canvas]\nenabled = false\n").unwrap().canvas.enabled(), "캔버스 안내 글은 기본 켬");
        assert!(c.ui_tools.enabled() && !toml::from_str::<Config>("[ui_tools]\nenabled = false\n").unwrap().ui_tools.enabled(), "화면 도구는 기본 켬");
        assert_eq!(c.canvas.keep[1], KeepCanvas { name: "f-1/계획".into(), desc: None });
        assert!(toml::from_str::<Config>("[canvas]\nkeep = [{ name = \"x\", description = \"y\" }]\n").is_err());
        assert_eq!(toml::from_str::<Config>("").unwrap().store.raw_keep_days, None, "기본은 지우지 않는다");
        assert_eq!(toml::from_str::<Config>("[store]\nraw_keep_days = 90\n").unwrap().store.raw_keep_days, Some(90));
        assert!(toml::from_str::<Config>("[store]\nraw_keep_day = 90\n").is_err());
    }

    #[test]
    fn core_lifecycle_defaults_and_values() {
        let c: Config = toml::from_str("").unwrap();
        assert_eq!((c.core.on_ui_quit(), c.core.prevent_idle_sleep()), (OnUiQuit::Drain, true), "기본 drain, 잠자기 막기 켬");
        let c: Config = toml::from_str("[core]\non_ui_quit = \"keep\"\nprevent_idle_sleep = false\n").unwrap();
        assert_eq!((c.core.on_ui_quit(), c.core.prevent_idle_sleep()), (OnUiQuit::Keep, false));
        assert_eq!(toml::from_str::<Config>("[core]\non_ui_quit = \"stop\"\n").unwrap().core.on_ui_quit(), OnUiQuit::Stop);
        assert!(toml::from_str::<Config>("[core]\non_ui_quit = \"later\"\n").is_err(), "모르는 값은 설정 오류");
        assert!(toml::from_str::<Config>("[core]\non_quit = \"keep\"\n").is_err(), "모르는 칸");
        let awake = |v: &str| toml::from_str::<Config>(&format!("[core]\nbackground_awake_hours = {v}\n")).map(|c| c.core.background_awake()).map_err(|e| e.to_string());
        assert_eq!(toml::from_str::<Config>("").unwrap().core.background_awake(), Some(Duration::from_secs(3 * 3600)), "기본 3시간");
        assert_eq!(awake("8"), Ok(Some(Duration::from_secs(8 * 3600))));
        assert_eq!(awake("0.5"), Ok(Some(Duration::from_secs(1800))));
        assert_eq!(awake("0"), Ok(Some(Duration::ZERO)), "턴이 도는 동안만");
        assert_eq!(awake("\"unlimited\""), Ok(None));
        for bad in ["-1", "-0.5", "nan", "inf", "\"3\"", "\"always\"", "true"] {
            assert!(awake(bad).unwrap_err().contains("a number of hours (0 or more) or \"unlimited\""), "틀린 값은 무엇을 쓸지 알린다: {bad}");
        }
    }

    #[test]
    fn orchestration_defaults_and_values() {
        let c: Config = toml::from_str("").unwrap();
        assert!(!c.orchestration.refuses_inbound() && c.orchestration.notify_parent());
        assert_eq!(c.orchestration.max_running_subs(), 4);
        let c: Config = toml::from_str("[orchestration]\ninbound = \"refuse\"\nnotify_parent = false\nmax_running_subs = 2\n").unwrap();
        assert!(c.orchestration.refuses_inbound() && !c.orchestration.notify_parent());
        assert_eq!(c.orchestration.max_running_subs(), 2);
        assert!(toml::from_str::<Config>("[orchestration]\ninbound = \"maybe\"\n").is_err(), "모르는 값은 설정 오류");
        assert!(toml::from_str::<Config>("[orchestration]\nmax_subs = 2\n").is_err());
    }

    #[test]
    fn flow_defaults_and_values() {
        let c: Config = toml::from_str("").unwrap();
        assert!(c.flow.gate() && c.flow.steps.is_empty() && c.flow.max_steps_without_allow.is_none(), "문은 기본 켬, 틀은 없다, 상한은 정하지 않았다");
        let c: Config = toml::from_str("[flow]\ngate = false\nmax_steps_without_allow = 4\nsteps = [{ name = \"조사\", desc = \"찾아 정리\" }, { name = \"구현\" }]\n").unwrap();
        assert!(!c.flow.gate() && c.flow.max_steps_without_allow == Some(porchr_proto::StepLimit::Steps(4)));
        assert_eq!(c.flow.steps.iter().map(|s| (s.name.as_str(), s.desc.as_deref())).collect::<Vec<_>>(), [("조사", Some("찾아 정리")), ("구현", None)]);
        let c: Config = toml::from_str("[flow]\nmax_steps_without_allow = \"unlimited\"\n").unwrap();
        assert_eq!(c.flow.max_steps_without_allow, Some(porchr_proto::StepLimit::UNLIMITED));
        let e = toml::from_str::<Config>("[flow]\nmax_steps_without_allow = \"infinite\"\n").unwrap_err().to_string();
        assert!(e.contains("a number of steps or \"unlimited\""), "틀린 값은 무엇을 쓸지 알린다: {e}");
        assert!(toml::from_str::<Config>("[flow]\nmax_steps = 4\n").is_err(), "옛 이름은 없다");
        assert!(toml::from_str::<Config>("[flow]\ngates = false\n").is_err());
        assert!(toml::from_str::<Config>("[flow]\nsteps = [{ nme = \"x\" }]\n").is_err());
    }
}
