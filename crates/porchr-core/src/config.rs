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
//! [store]
//! # 원본(CLI와 주고받은 줄, 세션 폴더의 raw.*)을 마지막으로 쓴 지 N일이 지나면 지운다. 기본은 지우지 않는다.
//! # 하루 넘게 쓰지 않은 원본은 늘 압축한다 (raw.NNNN.jsonl.zst). events.jsonl·session.json은 지우지 않는다
//! # raw_keep_days = 90
//!
//! [board]
//! # 모든 세션의 맥락 보드에 더하는 칸 (기본 넷 뒤에). desc는 Claude에게 언제 쓰는 칸인지 알려 준다.
//! # 고치면 코어를 다시 띄우지 않아도 1초쯤 뒤 열린 보드에 보인다
//! # sections = [{ name = "요구사항", desc = "사용자가 요구한 기능·조건" }, { name = "위험" }]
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

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// 글 언어. 값은 `porchr_client::lang`이 읽는다 (모르는 값이어도 다른 칸은 읽게 모양을 묻지 않는다)
    #[serde(default)]
    #[allow(dead_code)]
    pub lang: Option<toml::Value>,
    #[serde(default)]
    pub claude: ClaudeConfig,
    #[serde(default)]
    pub board: BoardConfig,
    #[serde(default)]
    pub store: StoreConfig,
    #[serde(default)]
    pub orchestration: OrchestrationConfig,
    #[serde(default)]
    pub flow: FlowConfig,
    /// porchr-ui의 설정 (플러그인 등). 코어는 읽지 않는다
    #[serde(default)]
    #[allow(dead_code)]
    pub ui: Option<toml::Value>,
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

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardConfig {
    /// 에이전트에 맥락 보드를 주나 (기본 켬). 끄면 claude를 띄울 때 보드 도구 넷과 보드 안내 글을 뺀다. 띄울 때마다 읽는다
    pub enabled: Option<bool>,
    #[serde(default)]
    pub sections: Vec<crate::board::SectionDef>,
}

impl BoardConfig {
    /// 에이전트에 맥락 보드를 주나 (기본 켬)
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreConfig {
    /// 마지막으로 쓴 지 이 날수가 지난 압축 원본 조각을 지운다. 없으면 지우지 않는다
    pub raw_keep_days: Option<u32>,
}

/// `[orchestration]`
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrchestrationConfig {
    pub inbound: Option<Inbound>,
    pub notify_parent: Option<bool>,
    pub max_running_subs: Option<u32>,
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
        Ok(s) => toml::from_str(&s).with_context(|| t!("config.read_failed", path = path.display()).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e).with_context(|| t!("config.open_failed", path = path.display()).into_owned()),
    }
}

#[cfg(test)]
mod tests {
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
        let c: Config = toml::from_str("[board]\nsections = [{ name = \"요구사항\", desc = \"요구한 것\" }, { name = \"위험\" }]\n").unwrap();
        assert_eq!(c.board.sections.len(), 2);
        assert_eq!(c.board.sections[0].desc.as_deref(), Some("요구한 것"));
        assert!(c.board.enabled() && toml::from_str::<Config>("").unwrap().board.enabled(), "맥락 보드는 기본 켬");
        assert!(!toml::from_str::<Config>("[board]\nenabled = false\n").unwrap().board.enabled());
        assert!(toml::from_str::<Config>("[board]\nenable = false\n").is_err());
        assert_eq!(toml::from_str::<Config>("").unwrap().store.raw_keep_days, None, "기본은 지우지 않는다");
        assert_eq!(toml::from_str::<Config>("[store]\nraw_keep_days = 90\n").unwrap().store.raw_keep_days, Some(90));
        assert!(toml::from_str::<Config>("[store]\nraw_keep_day = 90\n").is_err());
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
