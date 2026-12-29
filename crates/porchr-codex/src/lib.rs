//! OpenAI의 Codex CLI 어댑터. Codex 자신의 통로인 `codex app-server`를 자식 프로세스로 띄우고 표준 입출력으로 줄마다 JSON-RPC를 주고받는다.
//!
//! - 대화는 [`conn`], 권한 모드와 Codex 설정의 짝은 [`policy`], 항목을 공통 이벤트로 바꾸는 것은 [`items`], 판·로그인·모델 목록은 [`check`]
//! - app-server의 실험 기능(`experimentalApi`)은 켜지 않는다: 알리지 않고 바뀐다
//! - 자격 증명은 다루지 않는다. 사용자가 로그인한 `codex`를 띄우고, 로그인은 `codex login`이 한다
//! - 사용자의 `~/.codex`는 고치지 않는다 (Codex가 스스로 쓰는 것은 그대로다)
//! - 못 하는 것: fork, 되감기, 대화 내보내기, 제목 짓기, Codex 자기 기록 읽기

// 글 두 언어: locales/*.yml, 고르는 것은 porchr_core::lang (코어와 같은 프로세스의 값)
rust_i18n::i18n!("locales", fallback = "en");

#[macro_use]
extern crate rust_i18n;

mod check;
mod conn;
mod items;
mod policy;

use anyhow::Result;
use conn::{Command, Conn, Open, Picked};
use porchr_core::adapter::{
    answered, AgentAdapter, AgentCheck, AgentProcess, AgentSink, Answer, Author, ControlAnswer, ControlError, ControlRequest, ElicitationAnswer, Pending, SpawnSpec,
};
use porchr_core::child::{self, ChildEnv, LoginCommand};
use porchr_proto::rpc::PromptImage;
use porchr_proto::{AgentLaunch, AgentWarning, EventBody, LaunchArgs, LaunchMcpServer, PermissionChoice};
use std::sync::Arc;

const APP_SERVER: &str = "app-server";
/// 모델마다 받는 것이 다르다 (모델 목록의 `effortLevels`)
const EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "persistent"];

pub struct CodexAdapter {
    bin: String,
}

impl CodexAdapter {
    /// `PORCHR_CODEX_BIN`이 있으면 그것 (시험에서 가짜를 쓴다), 없으면 PATH의 `codex`
    pub fn from_env() -> Self {
        Self { bin: std::env::var("PORCHR_CODEX_BIN").unwrap_or_else(|_| "codex".into()) }
    }

    fn child_env(&self, pass_env: &[String]) -> ChildEnv {
        child::child_env(std::env::vars_os(), is_blocked_env, pass_env)
    }

    /// `agent_launch` 이벤트
    fn launch_record(&self, spec: &SpawnSpec, env: &ChildEnv) -> AgentLaunch {
        let server = |m: &porchr_core::adapter::McpServerSpec| LaunchMcpServer {
            name: m.name.clone(),
            command: m.command.to_string_lossy().into_owned(),
            args: m.args.clone(),
            instructions: m.instructions.clone(),
            tools: m.tools.clone(),
            allowed_tools: m.allowed_tools.clone(),
        };
        AgentLaunch {
            agent: self.name().into(),
            command: self.bin.clone(),
            resume: spec.resume,
            args: vec![LaunchArgs { group: "run".into(), args: vec![APP_SERVER.into()], origin: None }],
            env_removed: env.removed.clone(),
            env_passed: env.passed.clone(),
            env_set: vec![],
            mcp_servers: spec.mcp.iter().map(server).collect(),
            control_requests: conn::METHODS.map(String::from).to_vec(),
            // 코어가 채운다 (session.rs)
            porchr_version: None,
            launch_id: Some(spec.launch_id.clone()),
            cleared_from: None,
        }
    }
}

/// 넘기지 않는 이름: 코어를 띄운 터미널 패인의 것, 코어를 Claude Code나 Codex 안에서 띄웠을 때 물려 들어오는 그 세션의 것, API 키 (로그인한 계정
/// 대신 그것으로 돈다). 사용자가 정한 자리와 인증서는 넘긴다
fn is_blocked_env(key: &str) -> bool {
    const KEPT: [&str; 3] = ["CODEX_HOME", "CODEX_SQLITE_HOME", "CODEX_CA_CERTIFICATE"];
    child::is_pane_env(key) || key == "CLAUDECODE" || key.starts_with("CLAUDE_CODE_") || key == "OPENAI_API_KEY" || (key.starts_with("CODEX_") && !KEPT.contains(&key))
}

impl AgentAdapter for CodexAdapter {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn command(&self) -> String {
        self.bin.clone()
    }

    fn display_name(&self) -> &'static str {
        "Codex"
    }

    fn permission_modes(&self) -> &'static [&'static str] {
        policy::MODES
    }

    fn permission_mode_cycle(&self) -> &'static [&'static str] {
        policy::MODES
    }

    fn setup_choices(&self) -> Vec<PermissionChoice> {
        let choice = |choice: &str, mode: &str, description: String| PermissionChoice { choice: choice.into(), mode: mode.into(), description, agent_warning: None };
        vec![
            choice("manual", "manual", t!("codex.choice_manual").into_owned()),
            choice("auto", "auto", t!("codex.choice_auto").into_owned()),
            PermissionChoice {
                // 터미널의 `/permissions` 글 그대로
                agent_warning: Some(AgentWarning {
                    source: t!("codex.bypass_warning_source").into_owned(),
                    title: "Full Access".into(),
                    lines: vec!["Codex can edit files outside this workspace and access the internet without asking for approval. Exercise caution when using.".into()],
                    url: None,
                }),
                ..choice("bypass", policy::BYPASS, t!("codex.choice_bypass").into_owned())
            },
        ]
    }

    fn asks_nothing(&self, mode: &str) -> bool {
        policy::asks_nothing(mode)
    }

    /// 턴마다 실을 수는 있지만 이미 띄운 하위 에이전트와 뒤에 남은 스크립트는 띄울 때의 권한으로 계속 돈다: bypass에서 manual로 바꾼 뒤에도 묻지 않고
    /// 폴더 밖에 쓰는 것을 봤다. 다시 띄우면 모두 고른 모드로 돈다
    fn permission_mode_at_launch(&self, _: Option<&str>) -> bool {
        true
    }

    fn effort_levels(&self) -> &'static [&'static str] {
        EFFORTS
    }

    /// 거절의 답에는 갈래뿐이다
    fn takes_words_with_rejection(&self) -> bool {
        false
    }

    fn names_conversations(&self) -> bool {
        true
    }

    fn login_command(&self, pass_env: &[String], args: &[String]) -> Option<LoginCommand> {
        Some(LoginCommand::new(&self.bin, &["login"], args, self.child_env(pass_env)))
    }

    fn check(&self) -> Option<&dyn AgentCheck> {
        Some(self)
    }

    fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> Result<Box<dyn AgentProcess>> {
        // 코어는 만들 때 거절한다 (`can_fork`)
        anyhow::ensure!(spec.fork_from.is_none(), t!("codex.no_fork").into_owned());
        let env = self.child_env(&spec.pass_env);
        let mut command = tokio::process::Command::new(&self.bin);
        command.arg(APP_SERVER).current_dir(&spec.cwd).env_clear().envs(env.vars.iter().cloned());
        let launched = || sink.event(EventBody::AgentLaunch(self.launch_record(&spec, &env)));
        let (handle, pid) = child::start(command, sink.clone(), launched, |out| Conn::new(Open::of(&spec), out, sink.clone()))?;
        let how = if spec.resume { t!("codex.start_resume") } else { t!("codex.start_new") };
        porchr_core::plog!("{}", t!("codex.started", id = spec.session_id, pid = format!("{pid:?}"), how = how));
        Ok(Box::new(CodexProcess { handle }))
    }
}

/// 띄운 app-server 하나
struct CodexProcess {
    handle: child::Handle<Command>,
}

impl CodexProcess {
    fn send(&self, c: Command) -> Result<()> {
        anyhow::ensure!(self.handle.send(c), t!("codex.stdin_closed").into_owned());
        Ok(())
    }
}

impl AgentProcess for CodexProcess {
    fn prompt(&self, text: &str, by: &Author) -> Result<()> {
        self.prompt_with_images(text, &[], by)
    }

    fn prompt_with_images(&self, text: &str, images: &[PromptImage], by: &Author) -> Result<()> {
        self.send(Command::Prompt { text: text.into(), images: images.to_vec(), by: by.clone() })
    }

    /// 거절하며 쓴 말은 여기서 가지 않는다: 코어가 다음 글로 보낸다 ([`AgentAdapter::takes_words_with_rejection`])
    fn respond_permission(&self, pending: &Pending, answer: &Answer, by: &Author) -> Result<Option<String>> {
        let offered = pending.permission().map(|p| p.options.as_slice()).unwrap_or_default();
        let picked = &answer.option;
        // 내놓지 않은 허용으로 바꿔 보내지 않는다 (`porchr allow`는 아무 답이나 고를 수 있다). 거절은 늘 있다
        if picked.kind.is_allow() && !offered.iter().any(|o| o.option_id == picked.option_id) {
            let options = offered.iter().map(|o| o.name.as_str()).collect::<Vec<_>>().join(", ");
            anyhow::bail!(t!("codex.not_offered", options = options).into_owned());
        }
        self.send(Command::Answer { request_id: pending.request_id.clone(), answer: Picked::Option(picked.kind), by: by.clone() })?;
        Ok(None)
    }

    fn respond_elicitation(&self, pending: &Pending, answer: &ElicitationAnswer, by: &Author) -> Result<Option<String>> {
        self.send(Command::Answer { request_id: pending.request_id.clone(), answer: Picked::Form(answer.clone()), by: by.clone() })?;
        Ok(None)
    }

    fn interrupt(&self, by: &Author) -> Result<()> {
        self.send(Command::Cancel { by: by.clone() })
    }

    /// app-server는 표준 입력이 닫히면 바로 끝난다. 뒤에서 돌던 명령도 같이 끝낸다
    fn close_input(&self) {
        self.handle.close();
    }

    fn kill(&self) {
        self.handle.kill();
    }

    fn control(&self, request: ControlRequest, by: &Author) -> ControlAnswer {
        let (tx, rx) = tokio::sync::oneshot::channel();
        match self.send(Command::Control { request, by: by.clone(), tx }) {
            Ok(()) => rx,
            Err(_) => answered(Err(ControlError::NoAnswer)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_an_outer_session_are_left_out() {
        for k in ["OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN", "CODEX_THREAD_ID", "CODEX_SANDBOX", "CLAUDECODE", "TMUX"] {
            assert!(is_blocked_env(k), "{k}");
        }
        for k in ["CODEX_HOME", "CODEX_CA_CERTIFICATE", "OPENROUTER_API_KEY", "HOME"] {
            assert!(!is_blocked_env(k), "{k}");
        }
    }

    #[test]
    fn the_next_mode_skips_bypass_in_the_core_but_it_can_be_picked() {
        let a = CodexAdapter::from_env();
        assert_eq!(a.bypass_permission_mode().as_deref(), Some(policy::BYPASS));
        assert_eq!(a.next_permission_modes("manual"), ["auto", policy::BYPASS]);
        assert_eq!(a.setup_choices().iter().map(|c| c.mode.as_str()).collect::<Vec<_>>(), policy::MODES);
    }
}

#[cfg(test)]
mod i18n_tests {
    // 번역 파일 검사: 두 언어·같은 %{이름}·쓰는 키가 다 있다·쓰지 않는 키 없음
    porchr_client::i18n_check_tests!();
}
