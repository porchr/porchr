//! Antigravity CLI (Google, `agy acp`). `agy` 1.6.4를 실제로 띄워 본 것만 적는다.
//!
//! **권한 모드:** `default`·`accept-edits`·`auto`·`plan`은 ACP 설정(`configOptions`의 mode)으로 건다. bypass는 ACP에 없다: 띄울 때의
//! `--dangerously-skip-permissions`뿐이고, 그렇게 띄운 프로세스도 ACP로는 `default`라고 답한다.
//! - 새 대화도, 이어 간 대화도 늘 `default`로 열린다 (사용자 설정의 `agentMode`는 ACP 세션에 쓰이지 않는다)
//! - 사용자 설정의 `toolPermission`은 고른 모드를 이기고, 그래도 ACP로는 고른 모드라고 답한다. `always-proceed`는 어느 모드에서도 묻지 않게
//!   하고(auto에서 작업 폴더 밖을 묻지 않고 지우는 것을 봤다), `proceed-in-sandbox`는 샌드박스를 켰으면 auto가 아닌 모드에서 셸 명령을 묻지
//!   않게 한다. 넘겨서 막을 길이 없어 설정 파일을 읽고, 고른 모드를 지키지 못하면 띄우지 않고 알린다 ([`loosened`]). 프로젝트 폴더의 설정은
//!   읽지 않는다 (`agy`가 읽지 않는 것을 봤다)
//! - 턴 도중에 바꾸면 바뀌었다고 답하지만 그 턴은 앞 모드로 끝까지 돈다 (auto에서 `default`로 바꾼 뒤에도 묻지 않고 명령을 돌렸다): 턴이 도는
//!   동안에는 바꾸지 않는다
//! - 설정은 띄울 때 읽은 것으로 끝까지 돈다 (대화를 연 뒤 `always-proceed`로 고쳐도 물었다): 도는 프로세스의 모드를 바꿀 때도 띄울 때의
//!   설정으로 본다
//! - 허용·거절 규칙(`permissions`)은 사용자가 정한 것이라 그대로 통한다
//!
//! 그 밖: 토큰은 `session/prompt` 답의 표준 `usage`에 오는데 세션의 합이 아니라 그 턴의 몫이다. 하위 에이전트의 권한 요청은 이 대화의 것으로
//! 온다. 뒤에서 도는 일이 남으면 끝날 때까지 턴이 이어진다. 질문 도구는 글로 묻고 턴을 끝낸다. porchr의 MCP 도구는 늘 `call_mcp_tool`로 부르고,
//! 묻지 않을 도구를 넘길 길이 없어 연결이 답한다 ([`Flavor::mcp_tool`])

use crate::{CheckCommands, Flavor, Loose};
use porchr_core::adapter::SpawnSpec;
use porchr_core::child::ChildEnv;
use porchr_proto::{AgentModel, AgentWarning, LaunchArgs, ModelTokens, PermissionChoice, TurnTokens};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// bypass의 porchr 이름 (`agy`에는 이 모드의 이름이 없다). 화면이 이 이름을 위험한 모드로 보인다
const BYPASS: &str = "bypassPermissions";
const BYPASS_FLAG: &str = "--dangerously-skip-permissions";
/// effort 단계, 낮은 것부터 (`agy --help`)
const EFFORTS: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];

pub struct Antigravity {
    bin: String,
}

impl Antigravity {
    /// `PORCHR_ANTIGRAVITY_BIN`이 있으면 그것 (시험에서 가짜를 쓴다), 없으면 PATH의 `agy`
    pub fn from_env() -> Self {
        Self { bin: std::env::var("PORCHR_ANTIGRAVITY_BIN").unwrap_or_else(|_| "agy".into()) }
    }
}

impl Flavor for Antigravity {
    fn name(&self) -> &'static str {
        "antigravity"
    }

    fn display_name(&self) -> &'static str {
        "Antigravity"
    }

    fn bin(&self) -> String {
        self.bin.clone()
    }

    fn args(&self, spec: &SpawnSpec) -> Vec<LaunchArgs> {
        let mut args = vec![LaunchArgs { group: "run".into(), args: vec!["acp".into()], origin: None }];
        if spec.permission_mode.as_deref() == Some(BYPASS) {
            args.push(LaunchArgs { group: "permission_mode".into(), args: vec![BYPASS_FLAG.into()], origin: spec.permission_origin });
        }
        args
    }

    /// 터미널의 Shift+Tab 차례대로, bypass는 끝에
    fn permission_modes(&self) -> &'static [(&'static str, &'static str)] {
        &[("manual", "default"), ("accept-edits", "accept-edits"), ("auto", "auto"), ("plan", "plan"), (BYPASS, BYPASS)]
    }

    fn permission_mode_at_launch(&self, mode: Option<&str>) -> bool {
        mode == Some(BYPASS)
    }

    fn asks_nothing(&self, mode: &str) -> bool {
        mode == "always-proceed"
    }

    fn mode_after_turn(&self) -> bool {
        true
    }

    /// 계획 모드 sub는 계획만 세우고 일을 하지 못한다
    fn sub_inherits_mode(&self, mode: &str) -> bool {
        mode != "plan"
    }

    fn check_mode(&self, mode: &str, _: &Path, env: &ChildEnv, _: bool) -> Result<(), Loose> {
        let (path, settings) = match settings(env) {
            Ok(Some(s)) => s,
            Ok(None) => return Ok(()),
            // 읽지 못하면 느슨한지 모른다
            Err((path, e)) => return Err(Loose { why: t!("antigravity.settings_unreadable", path = path.display(), error = e).into_owned(), instead: None }),
        };
        match loosened(mode, &settings) {
            Some((found, others)) => {
                let why = t!("antigravity.loosened", path = path.display(), found = found, mode = mode, others = others).into_owned();
                Err(Loose { why, instead: Some(found) })
            }
            None => Ok(()),
        }
    }

    fn answers_allowed_tools(&self, env: &ChildEnv) -> bool {
        match settings(env) {
            Ok(s) => !s.is_some_and(|(_, s)| wants_mcp_asked(&s)),
            Err(_) => false,
        }
    }

    fn mcp_tool<'a>(&self, tool_call: &'a Value) -> Option<(&'a str, &'a str)> {
        let input = &tool_call["rawInput"];
        (tool_call["name"] == "call_mcp_tool").then(|| Some((input["ServerName"].as_str()?, input["ToolName"].as_str()?)))?
    }

    fn setup_choices(&self) -> Vec<PermissionChoice> {
        let choice = |choice: &str, mode: &str, description: String| PermissionChoice { choice: choice.into(), mode: mode.into(), description, agent_warning: None };
        vec![
            choice("manual", "manual", t!("antigravity.choice_manual").into_owned()),
            choice("auto", "auto", t!("antigravity.choice_auto").into_owned()),
            PermissionChoice {
                // `agy acp --help`와 공식 ACP 문서의 글 그대로
                agent_warning: Some(AgentWarning {
                    source: t!("antigravity.bypass_warning_source").into_owned(),
                    title: "Auto-approve all tool permission requests".into(),
                    lines: vec!["Only do this in a sandboxed or disposable environment.".into()],
                    url: Some("https://antigravity.google/docs/ide/extensions/acp/".into()),
                }),
                ..choice("bypass", BYPASS, t!("antigravity.choice_bypass").into_owned())
            },
        ]
    }

    fn effort_levels(&self) -> &'static [&'static str] {
        EFFORTS
    }

    /// API 키와 다른 로그인 방법(로그인한 계정 대신 그것으로 돈다), 코어를 Antigravity 안에서 띄웠을 때 물려 들어오는 것. `AGY_CLI_*`는
    /// 사용자가 정한 CLI 설정이라 넘긴다. `GOOGLE_*`는 에이전트가 부르는 다른 도구가 쓰는 것이라 넘긴다
    fn is_blocked_env(&self, key: &str) -> bool {
        key == "GEMINI_API_KEY" || key.starts_with("ANTIGRAVITY_") || (key.starts_with("AGY_") && !key.starts_with("AGY_CLI_"))
    }

    /// `initialize` 답에는 판만 있다
    fn probe_args(&self) -> Option<&'static [&'static str]> {
        Some(&["acp"])
    }

    fn commands(&self) -> CheckCommands {
        CheckCommands { login: Some(&["login", "--status"]), other_login: &["GEMINI_API_KEY", "AGY_ADC_AUTH"], models: Some((&["models"], listed_models)) }
    }

    fn login_args(&self) -> Option<&'static [&'static str]> {
        Some(&["login"])
    }

    fn session_models(&self, opened: &Value) -> Vec<AgentModel> {
        let known = opened["models"]["availableModels"].as_array().into_iter().flatten();
        families(known.filter_map(|m| Some((m["modelId"].as_str()?, m["name"].as_str()?))))
    }

    /// 표준 `usage`의 모양이지만 그 턴의 몫이다. 모델 이름은 연결이 채운다
    fn turn_tokens(&self, result: &Value) -> Option<TurnTokens> {
        let u = &result["usage"];
        let n = |k: &str| u[k].as_u64();
        // 입력에 캐시는 들지 않고, 출력에 생각이 든다 (`totalTokens`로 맞춰 봤다)
        let one = ModelTokens {
            model: String::new(),
            input_tokens: n("inputTokens")?,
            output_tokens: n("outputTokens")?,
            cache_read_tokens: n("cachedReadTokens").unwrap_or(0),
            cache_write_tokens: n("cachedWriteTokens").unwrap_or(0),
            cost_usd: None,
        };
        Some(TurnTokens { models: vec![one], main_loop_only: false })
    }
}

/// 사용자의 그 CLI 설정 파일: 자리와 내용. 파일이 없으면 None
fn settings(env: &ChildEnv) -> Result<Option<(PathBuf, Value)>, (PathBuf, std::io::Error)> {
    let Some(home) = env.vars.iter().find(|(k, _)| k == "HOME").map(|(_, v)| PathBuf::from(v)) else { return Ok(None) };
    let path = home.join(".gemini/antigravity-cli/settings.json");
    match std::fs::read(&path) {
        Ok(b) => Ok(Some((path, parsed(&b)))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err((path, e)),
    }
}

/// 읽지 못하는 모양이면 `agy`도 그 값을 쓰지 못한다: 아무것도 정하지 않은 것
fn parsed(settings: &[u8]) -> Value {
    serde_json::from_slice(settings.strip_prefix(b"\xef\xbb\xbf").unwrap_or(settings)).unwrap_or_default()
}

/// 사용자가 MCP 도구를 묻게 했나: 늘 묻는 `strict`, MCP 도구의 ask 규칙. `agy`의 요청에는 왜 묻는지가 없어 설정으로 본다
fn wants_mcp_asked(settings: &Value) -> bool {
    let ask = settings["permissions"]["ask"].as_array();
    settings["toolPermission"] == "strict" || ask.is_some_and(|rules| rules.iter().any(|r| r.as_str().is_some_and(|r| r.trim_start().starts_with("mcp("))))
}

/// 이 모드보다 느슨하게 돌게 하는 사용자 설정의 `toolPermission` 값과, 그 값을 두고도 고를 수 있는 모드
fn loosened(mode: &str, settings: &Value) -> Option<(&'static str, &'static str)> {
    match settings["toolPermission"].as_str()? {
        "always-proceed" if mode != BYPASS => Some(("always-proceed", "bypassPermissions")),
        // auto는 원래 샌드박스 안의 명령을 묻지 않는다
        "proceed-in-sandbox" if settings["enableTerminalSandbox"] == true && !["auto", BYPASS].contains(&mode) => Some(("proceed-in-sandbox", "auto, bypassPermissions")),
        _ => None,
    }
}

/// `agy models`의 출력: 한 줄에 `이름<탭>보이는 이름`
fn listed_models(out: &str) -> Vec<AgentModel> {
    families(out.lines().filter_map(|l| l.split_once('\t')).map(|(id, name)| (id.trim(), name.trim())))
}

/// 모델과 effort를 묶은 이름(`gemini-helium-high`, `Gemini Helium (High)`)을 모델마다 하나로: ACP의 모델 설정은 effort를 뗀 이름을 받는다.
/// 이름 끝이 effort 단계가 아니면 effort가 없는 모델이다. 차례는 온 그대로, effort는 낮은 것부터
fn families<'a>(known: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<AgentModel> {
    let mut all: Vec<AgentModel> = vec![];
    for (id, name) in known {
        let split = id.rsplit_once('-').filter(|(_, level)| EFFORTS.contains(level)).zip(name.strip_suffix(')').and_then(|n| n.rsplit_once(" (")));
        let (value, shown, level) = split.map_or((id, name, None), |((value, level), (shown, _))| (value, shown, Some(level)));
        let at = all.iter().position(|m| m.value == value).unwrap_or_else(|| {
            all.push(AgentModel {
                value: value.into(),
                display_name: Some(shown.into()),
                description: None,
                resolved_model: None,
                supports_effort: Some(level.is_some()),
                effort_levels: vec![],
            });
            all.len() - 1
        });
        all[at].effort_levels.extend(level.map(String::from));
    }
    all.iter_mut().for_each(|m| crate::convert::in_order(&mut m.effort_levels, EFFORTS));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(models: &[AgentModel]) -> Vec<(&str, &str, Vec<&str>)> {
        models.iter().map(|m| (m.value.as_str(), m.display_name.as_deref().unwrap(), m.effort_levels.iter().map(String::as_str).collect())).collect()
    }

    /// `agy models`의 모양 (1.6.4). effort 단계처럼 끝나도 보이는 이름에 단계가 없으면 그대로 한 모델이다
    #[test]
    fn variants_become_one_model_with_efforts() {
        let out = "gemini-helium-high\tGemini Helium (High)\ngemini-helium-xhigh\tGemini Helium (XHigh)\ngemini-helium-low\tGemini Helium (Low)\n\nargon-max\tArgon Max\nneon\tNeon\n알림 줄\n";
        let m = listed_models(out);
        assert_eq!(names(&m), [("gemini-helium", "Gemini Helium", vec!["low", "high", "xhigh"]), ("argon-max", "Argon Max", vec![]), ("neon", "Neon", vec![])]);
        assert_eq!(m.iter().map(|m| m.supports_effort).collect::<Vec<_>>(), [Some(true), Some(false), Some(false)]);
        let opened = serde_json::json!({"models": {"availableModels": [{"modelId": "gemini-helium-high", "name": "Gemini Helium (High)"}], "currentModelId": "gemini-helium-high"}});
        assert_eq!(names(&Antigravity::from_env().session_models(&opened)), [("gemini-helium", "Gemini Helium", vec!["high"])]);
    }

    /// 실제로 본 것: always-proceed는 모든 모드를, 샌드박스를 켠 proceed-in-sandbox는 auto가 아닌 모드를 느슨하게 한다
    #[test]
    fn settings_that_win_over_the_mode() {
        let modes: Vec<&str> = Antigravity::from_env().permission_modes().iter().map(|(ours, _)| *ours).collect();
        let hit = |s: &str| modes.iter().filter(|m| loosened(m, &parsed(s.as_bytes())).is_some()).copied().collect::<Vec<_>>();
        assert_eq!(hit(r#"{"toolPermission":"always-proceed"}"#), ["manual", "accept-edits", "auto", "plan"]);
        assert_eq!(hit("\u{feff}{\"toolPermission\":\"always-proceed\"}"), ["manual", "accept-edits", "auto", "plan"], "BOM이 있어도 agy는 읽는다");
        assert_eq!(hit(r#"{"toolPermission":"proceed-in-sandbox","enableTerminalSandbox":true}"#), ["manual", "accept-edits", "plan"]);
        for fine in [r#"{"toolPermission":"proceed-in-sandbox"}"#, r#"{"toolPermission":"strict"}"#, r#"{"toolPermission":"request-review","agentMode":"auto"}"#, "{}", "", "{깨짐"] {
            assert!(hit(fine).is_empty(), "{fine}");
        }
        // 그 값으로 도는 세션은 묻지 않는 세션이다: 다른 세션의 글을 붙잡는 문이 본다
        let adapter = crate::AcpAdapter::new(Antigravity::from_env());
        use porchr_core::adapter::AgentAdapter;
        assert_eq!(["always-proceed", "bypassPermissions", "proceed-in-sandbox", "auto", "default"].map(|m| adapter.asks_nothing(m)), [true, true, false, false, false]);
        let asked = |s: &str| wants_mcp_asked(&parsed(s.as_bytes()));
        assert!(asked(r#"{"toolPermission":"strict"}"#) && asked(r#"{"permissions":{"ask":["command(rm)","mcp(porchr/*)"]}}"#));
        assert!(!asked(r#"{"permissions":{"ask":["command(rm)"],"deny":["mcp(x/*)"]}}"#) && !asked("{}"));
    }

    #[test]
    fn only_other_logins_and_an_outer_session_are_left_out() {
        let a = Antigravity::from_env();
        for k in ["GEMINI_API_KEY", "AGY_ADC_AUTH", "ANTIGRAVITY_AGENT", "ANTIGRAVITY_CONVERSATION_ID"] {
            assert!(a.is_blocked_env(k), "{k}");
        }
        for k in ["AGY_CLI_DISABLE_AUTO_UPDATE", "GOOGLE_CLOUD_PROJECT", "HOME"] {
            assert!(!a.is_blocked_env(k), "{k}");
        }
    }
}
