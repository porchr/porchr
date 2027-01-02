//! ACP(Agent Client Protocol, <https://agentclientprotocol.com>)로 말하는 에이전트의 공통 어댑터. 에이전트를 자식 프로세스로 띄우고 표준
//! 입출력으로 줄마다 JSON-RPC를 주고받는다.
//!
//! - 공통 연결은 [`conn`]: 대화를 열고, 질문을 보내고, 권한을 묻고, 멈추고, 이어 간다
//! - 에이전트마다 다른 것은 [`Flavor`]에: 실행 줄, 권한 모드 이름, 빼는 환경 변수. 기본 구현만으로도 표준 ACP 에이전트는 돈다
//! - 대화 id는 에이전트가 정한다 (`session/new`의 답)
//! - 고른 권한 모드·모델·effort를 걸지 못하면 질문을 보내지 않는다
//! - 못 하는 것: fork, 되감기, 대화 내보내기, 제목 묻기, 구독 사용률, 에이전트 자기 기록 읽기 (ACP에 없거나 아직 표준이 아니다)
//! - 묻지 않는 도구(`McpServerSpec::allowed_tools`)는 ACP에 길이 없다: 층이 인자로 넘기거나, 층이 알아본 요청([`Flavor::mcp_tool`])에 연결이
//!   "이번만 허용"으로 답한다. 둘 다 아니면 에이전트의 권한 모드대로 묻는다
//! - 받은 줄은 원본에 그대로 남긴다. MCP 서버의 비밀 값만 가린다 ([`mask`])

// 글 두 언어: locales/*.yml, 고르는 것은 porchr_core::lang (코어와 같은 프로세스의 값)
rust_i18n::i18n!("locales", fallback = "en");

#[macro_use]
extern crate rust_i18n;

mod antigravity;
mod check;
mod conn;
mod convert;
mod grok;
mod mask;

pub use antigravity::Antigravity;
pub use grok::Grok;

use anyhow::{Context, Result};
use conn::{Command, Conn, Open};
use porchr_core::adapter::{
    answered, AgentAdapter, AgentCheck, AgentProcess, AgentSink, Answer, Author, ControlAnswer, ControlError, ControlRequest, ElicitationAnswer, Pending, SpawnSpec,
};
use porchr_core::child::{self, ChildEnv, LoginCommand};
use porchr_proto::rpc::PromptImage;
use porchr_proto::{AgentLaunch, AgentModel, BackgroundTask, EventBody, LaunchArgs, LaunchMcpServer, PermissionChoice, PermissionOption, TurnEnded, TurnTokens, UsageUpdate};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdout};
use tokio::sync::{mpsc, Notify};

/// 에이전트가 띄운 하위 에이전트의 대화 ([`Flavor::child_session`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubAgent {
    /// 그 글이 오는 `sessionId`
    pub session: String,
    /// 그것을 띄운 도구 호출의 제목
    pub title: Option<String>,
}

/// 에이전트마다 다른 것
pub trait Flavor: Send + Sync + 'static {
    /// 세션을 만들 때 쓰는 이름
    fn name(&self) -> &'static str;

    /// 사람에게 보이는 CLI 이름
    fn display_name(&self) -> &'static str {
        self.name()
    }

    /// 띄우는 실행 파일 (이름이나 경로)
    fn bin(&self) -> String;

    /// 넘길 인자, 갈래마다. 권한 모드·모델·effort를 인자로 넘기지 않아도 된다: 연 뒤 지금 값이 다르면 ACP로 건다
    fn args(&self, spec: &SpawnSpec) -> Vec<LaunchArgs>;

    /// 고를 수 있는 권한 모드: porchr가 쓰는 이름과 에이전트의 이름
    fn permission_modes(&self) -> &'static [(&'static str, &'static str)];

    /// 이 권한 모드(porchr의 이름, 없으면 모드를 고르지 않은 것)는 띄울 때만 정한다 ([`Self::args`]·[`Self::env_set`]). 그렇게 띄운 연결은
    /// ACP로 모드를 걸지 않고, 에이전트가 알리는 모드 대신 띄운 모드를 지금 모드로 본다
    fn permission_mode_at_launch(&self, mode: Option<&str>) -> bool {
        let _ = mode;
        false
    }

    /// 고르는 이름은 아니지만 이 이름([`Loose::instead`])으로 돌면 아무것도 묻지 않나
    fn asks_nothing(&self, mode: &str) -> bool {
        let _ = mode;
        false
    }

    /// 도는 턴은 앞 권한 모드로 끝까지 도나 ([`AgentAdapter::permission_mode_after_turn`]). 연결도 턴이 도는 동안의 바꾸기를 거절한다: 코어가
    /// 턴이 없는 것을 본 뒤 질문이 먼저 갔을 수 있다
    fn mode_after_turn(&self) -> bool {
        false
    }

    /// 부모가 세션 안에서 바꾼 이 모드(에이전트의 이름)를 sub가 이어받아도 되나 ([`AgentAdapter::sub_inherits_permission_mode`])
    fn sub_inherits_mode(&self, mode: &str) -> bool {
        let _ = mode;
        true
    }

    /// 자식에게 더하는 환경 변수 (이름, 값). 띄운 기록에 값까지 남는다: 비밀 값을 두지 않는다
    fn env_set(&self, spec: &SpawnSpec) -> Vec<(&'static str, &'static str)> {
        let _ = spec;
        vec![]
    }

    /// 이 권한 모드(porchr의 이름)를 지킬 수 있나. 사용자의 그 CLI 설정 때문에 고른 모드보다 느슨하게 돌 줄 미리 알면 그 까닭: 띄우지 않고, 그렇게
    /// 띄운 프로세스는 뒤에도 그 모드로 바꾸지 않는다 (도는 프로세스는 띄울 때 읽은 설정 그대로다). `reopening`: 있던 대화를 다시 여나
    fn check_mode(&self, mode: &str, cwd: &Path, env: &ChildEnv, reopening: bool) -> Result<(), Loose> {
        let _ = (mode, cwd, env, reopening);
        Ok(())
    }

    /// [`Self::mcp_tool`]로 묻지 않는 도구의 요청에 답하나 (띄운 기록에 그 도구들을 적는다). 사용자가 그 CLI 설정에서 MCP 도구를 묻게 했으면
    /// 답하지 않는다
    fn answers_allowed_tools(&self, env: &ChildEnv) -> bool {
        let _ = env;
        false
    }

    /// 권한 요청의 `toolCall`이 MCP 도구면 서버와 도구의 이름. 묻지 않을 도구([`porchr_core::adapter::McpServerSpec::allowed_tools`])를 인자로
    /// 넘길 길이 없는 에이전트만: 연결이 그 도구의 요청에 "이번만 허용"으로 답한다
    fn mcp_tool<'a>(&self, tool_call: &'a Value) -> Option<(&'a str, &'a str)> {
        let _ = tool_call;
        None
    }

    /// 사용자의 글이 권한 모드를 바꾸는 그 CLI의 명령인데 바뀐 모드를 알려 주지 않으면 그 명령. 연결은 보내지 않고 porchr에서 바꾸라고 알린다
    fn mode_command<'a>(&self, text: &'a str) -> Option<&'a str> {
        let _ = text;
        None
    }

    /// 권한 요청의 이 답이 그 자리에서 권한 모드도 바꾸면 그 모드 (에이전트의 이름)
    fn option_sets_mode(&self, option_id: &str) -> Option<&'static str> {
        let _ = option_id;
        None
    }

    /// 자체 알림이 알린, 이 대화의 지금 권한 모드 (에이전트의 이름)
    fn reported_mode(&self, method: &str, params: &Value, session: &str) -> Option<&'static str> {
        let _ = (method, params, session);
        None
    }

    /// 자체 알림이 알린, 이 대화의 지금 도는 백그라운드 작업 전부
    fn background_tasks(&self, method: &str, params: &Value, session: &str) -> Option<Vec<BackgroundTask>> {
        let _ = (method, params, session);
        None
    }

    /// 자체 알림이 알린, 끝난 하위 에이전트의 대화
    fn child_ended(&self, method: &str, params: &Value) -> Option<String> {
        let _ = (method, params);
        None
    }

    /// 자체 알림이 알린 하위 에이전트의 대화
    fn child_session(&self, method: &str, params: &Value) -> Option<SubAgent> {
        let _ = (method, params);
        None
    }

    /// 대화 없이 `initialize`만 물을 때의 인자 (판·로그인·모델 목록 확인). 없으면 확인하지 않는다
    fn probe_args(&self) -> Option<&'static [&'static str]> {
        None
    }

    /// `initialize` 답이 알린 로그인. 모르면 없다
    fn login(&self, initialize: &Value) -> Option<bool> {
        let _ = initialize;
        None
    }

    /// `initialize` 답이 알린 모델 목록 (모델마다의 effort까지). `configOptions`에는 지금 모델의 effort만 있다
    fn models(&self, initialize: &Value) -> Vec<AgentModel> {
        let _ = initialize;
        vec![]
    }

    /// `session/new` 답이 알린 모델 목록 (모델마다의 effort까지). 비면 [`Self::models`]의 것
    fn session_models(&self, opened: &Value) -> Vec<AgentModel> {
        let _ = opened;
        vec![]
    }

    /// `initialize` 답이 로그인이나 모델 목록을 알리지 않는 CLI의 확인 명령
    fn commands(&self) -> CheckCommands {
        CheckCommands::default()
    }

    /// 그 CLI의 로그인 명령의 인자
    fn login_args(&self) -> Option<&'static [&'static str]> {
        None
    }

    /// `session/prompt` 답에 자기 모양으로 실은 그 턴의 토큰. 없으면 표준 `usage`(세션의 합)를 본다
    fn turn_tokens(&self, result: &Value) -> Option<TurnTokens> {
        let _ = result;
        None
    }

    /// `session/prompt` 답에 실은 지금 맥락 (표준 `usage_update`를 보내지 않는 에이전트)
    fn context(&self, result: &Value, initialize: &Value) -> Option<UsageUpdate> {
        let _ = (result, initialize);
        None
    }

    /// 처음 실행 창의 셋 ([`AgentAdapter::setup_choices`])
    fn setup_choices(&self) -> Vec<PermissionChoice> {
        vec![]
    }

    /// 고를 수 있는 effort 단계 (낮은 것부터)
    fn effort_levels(&self) -> &'static [&'static str] {
        &[]
    }

    /// 자식에게 넘기지 않는 환경 변수 (코어를 띄운 곳의 것은 늘 뺀다: [`is_blocked_env`])
    fn is_blocked_env(&self, key: &str) -> bool {
        let _ = key;
        false
    }

    /// 에이전트가 지금 도는 턴이 무엇인지 알렸다: 그 턴의 id, 도는 것이 없으면 안쪽 None. 끝도 같은 id로 알리는 에이전트만 ([`Self::turn_ended`]):
    /// 스스로 연 턴(뒤에서 돌던 일이 끝나 이어 말할 때)의 끝을 그 알림으로 안다. 이 알림이 없으면 한동안 조용한 것으로 닫는다
    fn turn_running(&self, method: &str, params: &Value, session: &str) -> Option<Option<String>> {
        let _ = (method, params, session);
        None
    }

    /// 에이전트가 턴이 끝났다고 알렸다: 그 턴의 id와 끝
    fn turn_ended(&self, method: &str, params: &Value, session: &str) -> Option<(String, TurnEnded)> {
        let _ = (method, params, session);
        None
    }

    /// 대화에 보일 것이 없는 자체 알림 (진행 신호 등). 나머지 모르는 알림은 `agent_output`으로 보인다. 원본에는 모두 남는다
    fn is_signal(&self, method: &str, params: &Value) -> bool {
        let _ = (method, params);
        false
    }

    /// porchr가 보내지 않은 요청의 답 가운데, 에이전트가 제 안에서 청한 일의 것이 새어 나온 것 (보일 것이 없다). 오류면 묻지 않고 보인다
    fn is_own_answer(&self, id: &Value) -> bool {
        let _ = id;
        false
    }

    /// `initialize` 답에서 CLI 판
    fn agent_version(&self, initialize: &Value) -> Option<String> {
        initialize["agentInfo"]["version"].as_str().map(String::from)
    }
}

/// 고른 권한 모드를 지키지 못한다 ([`Flavor::check_mode`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loose {
    /// 까닭과 할 일
    pub why: String,
    /// 실제로 돌게 되는 모드: 사용자의 설정이 정한 이름. 모드를 고르지 않은 세션은 에이전트가 알리는 모드 대신 이것을 보인다. 모르면 없다
    pub instead: Option<&'static str>,
}

/// 짧게 돌고 끝나는 확인 명령 ([`Flavor::commands`])
#[derive(Default)]
pub struct CheckCommands {
    /// 로그인했으면 0, 하지 않았으면 1로 끝나는 명령의 인자. 출력에는 계정이 있을 수 있어 읽지도 남기지도 않는다
    pub login: Option<&'static [&'static str]>,
    /// 이 환경 변수가 넘어가면 로그인하지 않고도 쓸 수 있다: 1이어도 로그인 안 됨으로 보지 않는다
    pub other_login: &'static [&'static str],
    /// 모델 목록을 표준 출력에 내는 명령의 인자와 그 읽기
    pub models: Option<(&'static [&'static str], fn(&str) -> Vec<AgentModel>)>,
}

/// 어느 ACP 에이전트에도 넘기지 않는 이름: 코어를 띄운 터미널 패인의 것과, 코어를 Claude Code 안에서 띄웠을 때 물려 들어오는 그 세션의 것
fn is_blocked_env(key: &str) -> bool {
    child::is_pane_env(key) || key == "CLAUDECODE" || key.starts_with("CLAUDE_CODE_")
}

pub struct AcpAdapter {
    flavor: Arc<dyn Flavor>,
    /// 권한 모드의 두 이름 (어댑터 규약이 `'static` 조각을 받는다. 어댑터는 프로세스에 몇 개뿐이고 끝까지 산다)
    ours: &'static [&'static str],
    theirs: &'static [&'static str],
}

impl AcpAdapter {
    pub fn new(flavor: impl Flavor) -> Self {
        let (ours, theirs): (Vec<_>, Vec<_>) = flavor.permission_modes().iter().copied().unzip();
        Self { flavor: Arc::new(flavor), ours: Vec::leak(ours), theirs: Vec::leak(theirs) }
    }

    fn child_env(&self, pass_env: &[String]) -> ChildEnv {
        child::child_env(std::env::vars_os(), |k| is_blocked_env(k) || self.flavor.is_blocked_env(k), pass_env)
    }

    /// `agent_launch` 이벤트
    fn launch_record(&self, spec: &SpawnSpec, args: Vec<LaunchArgs>, env: &ChildEnv, set: &[(&str, &str)], answers: bool) -> AgentLaunch {
        let allows = args.iter().any(|g| g.group == "allowed_tools") || answers;
        let server = |m: &porchr_core::adapter::McpServerSpec| LaunchMcpServer {
            name: m.name.clone(),
            command: m.command.to_string_lossy().into_owned(),
            args: m.args.clone(),
            instructions: m.instructions.clone(),
            tools: m.tools.clone(),
            allowed_tools: if allows { m.allowed_tools.clone() } else { vec![] },
        };
        AgentLaunch {
            agent: self.flavor.name().into(),
            command: self.flavor.bin(),
            resume: spec.resume,
            args,
            env_removed: env.removed.clone(),
            env_passed: env.passed.clone(),
            env_set: set.iter().map(|(k, v)| format!("{k}={v}")).collect(),
            mcp_servers: spec.mcp.iter().map(server).collect(),
            control_requests: conn::METHODS.map(String::from).to_vec(),
            // 코어가 채운다 (session.rs)
            porchr_version: None,
            launch_id: Some(spec.launch_id.clone()),
            cleared_from: None,
        }
    }
}

impl AgentAdapter for AcpAdapter {
    fn name(&self) -> &'static str {
        self.flavor.name()
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn command(&self) -> String {
        self.flavor.bin()
    }

    fn display_name(&self) -> &'static str {
        self.flavor.display_name()
    }

    fn permission_modes(&self) -> &'static [&'static str] {
        self.ours
    }

    fn setup_choices(&self) -> Vec<PermissionChoice> {
        self.flavor.setup_choices()
    }

    fn effort_levels(&self) -> &'static [&'static str] {
        self.flavor.effort_levels()
    }

    fn permission_mode_at_launch(&self, mode: Option<&str>) -> bool {
        self.flavor.permission_mode_at_launch(mode)
    }

    fn asks_nothing(&self, mode: &str) -> bool {
        self.flavor.asks_nothing(mode) || self.bypass_permission_mode().is_some_and(|b| self.canonical_permission_mode(&b) == mode)
    }

    fn permission_mode_after_turn(&self) -> bool {
        self.flavor.mode_after_turn()
    }

    fn sub_inherits_permission_mode(&self, mode: &str) -> bool {
        self.flavor.sub_inherits_mode(mode)
    }

    /// ACP의 답은 고른 것의 id뿐이다
    fn takes_words_with_rejection(&self) -> bool {
        false
    }

    fn login_command(&self, pass_env: &[String], args: &[String]) -> Option<LoginCommand> {
        Some(LoginCommand::new(&self.flavor.bin(), self.flavor.login_args()?, args, self.child_env(pass_env)))
    }

    fn check(&self) -> Option<&dyn AgentCheck> {
        self.flavor.probe_args().map(|_| self as &dyn AgentCheck)
    }

    fn names_conversations(&self) -> bool {
        true
    }

    fn permission_mode_cycle(&self) -> &'static [&'static str] {
        self.theirs
    }

    fn canonical_permission_mode(&self, mode: &str) -> String {
        self.flavor.permission_modes().iter().find(|(ours, _)| *ours == mode).map_or(mode, |(_, theirs)| theirs).to_string()
    }

    fn launch_permission_mode(&self, mode: &str) -> String {
        self.flavor.permission_modes().iter().find(|(_, theirs)| *theirs == mode).map_or(mode, |(ours, _)| ours).to_string()
    }

    fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> Result<Box<dyn AgentProcess>> {
        // 코어는 만들 때 거절한다 (`can_fork`)
        anyhow::ensure!(spec.fork_from.is_none(), t!("acp.no_fork", agent = self.display_name()).into_owned());
        let (args, env, bin) = (self.flavor.args(&spec), self.child_env(&spec.pass_env), self.flavor.bin());
        // 띄우기 바로 전의 설정으로 모드마다 본다: 이 프로세스는 끝까지 그 설정으로 돈다
        let loose: HashMap<String, Loose> = self.ours.iter().filter_map(|m| Some((m.to_string(), self.flavor.check_mode(m, &spec.cwd, &env, spec.resume).err()?))).collect();
        if let Some(l) = spec.permission_mode.as_ref().and_then(|m| loose.get(m)) {
            anyhow::bail!(t!("acp.nothing_sent", why = l.why).into_owned());
        }
        let answers = self.flavor.answers_allowed_tools(&env);
        let set = self.flavor.env_set(&spec);
        let mut child = tokio::process::Command::new(&bin)
            .args(args.iter().flat_map(|g| g.args.iter()))
            .current_dir(&spec.cwd)
            .env_clear()
            .envs(env.vars.iter().cloned())
            .envs(set.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 코어를 띄운 터미널의 Ctrl+C가 자식에게 바로 가지 않게 따로 프로세스 그룹을 준다
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .with_context(|| t!("acp.spawn_failed", bin = bin).into_owned())?;
        let pid = child.id();
        // 읽기를 시작하기 전에 남겨서 에이전트의 첫 출력보다 앞에 온다
        sink.event(EventBody::AgentLaunch(self.launch_record(&spec, args, &env, &set, answers)));
        let no_pipe = |name: &str| t!("acp.no_pipe", name = name).into_owned();
        let stdin = child.stdin.take().with_context(|| no_pipe("stdin"))?;
        let stdout = child.stdout.take().with_context(|| no_pipe("stdout"))?;
        let stderr = child.stderr.take().with_context(|| no_pipe("stderr"))?;
        let how = if spec.resume { t!("acp.start_resume") } else { t!("acp.start_new") };
        porchr_core::plog!("{}", t!("acp.started", id = spec.session_id, agent = self.name(), pid = format!("{pid:?}"), how = how));

        let (out, out_rx) = mpsc::unbounded_channel();
        tokio::spawn(child::writer_loop(stdin, out_rx, sink.clone()));
        let stderr_done = tokio::spawn(child::stderr_loop(stderr, sink.clone()));
        let (tx, commands) = mpsc::unbounded_channel();
        let kill = Arc::new(Notify::new());
        // `initialize`를 바로 보낸다. 대화가 열릴 때까지 온 명령은 연결이 받아 둔다
        let mut open = Open { loose_modes: loose, ..Open::of(&spec) };
        if !answers {
            open.allowed_tools.clear();
        }
        let conn = Conn::new(self.flavor.clone(), open, out, sink.clone());
        tokio::spawn(run(child, stdout, conn, commands, kill.clone(), stderr_done, sink));
        Ok(Box::new(AcpProcess { agent: self.display_name(), tx: Mutex::new(Some(tx)), kill }))
    }
}

/// 읽는 쪽: 받은 줄과 porchr의 명령을 연결에 차례로 넘긴다. 바이트로 읽어서 UTF-8이 아닌 줄에도 멈추지 않는다.
/// 끝나면 표준 에러를 다 읽을 때까지(2초까지) 기다린 뒤 `exited`
async fn run(
    mut child: Child,
    stdout: ChildStdout,
    mut conn: Conn,
    commands: mpsc::UnboundedReceiver<Command>,
    kill: Arc<Notify>,
    stderr_done: tokio::task::JoinHandle<()>,
    sink: Arc<dyn AgentSink>,
) {
    let mut rd = BufReader::new(stdout);
    // read_until은 select에서 끊겨도 읽은 것을 buf에 둔다: 줄을 다 다룬 뒤에만 비운다
    let mut buf = Vec::new();
    // 보내는 쪽이 사라지면(close_input) 비운다
    let mut commands = Some(commands);
    let mut stopped = false;
    loop {
        if conn.failed() && !stopped {
            stopped = true;
            kill_group(&mut child);
        }
        let wake_at = conn.wake_at();
        let got = tokio::select! {
            got = rd.read_until(b'\n', &mut buf) => got,
            c = async { commands.as_mut().unwrap().recv().await }, if commands.is_some() => {
                match c {
                    Some(c) => conn.command(c),
                    None => {
                        commands = None;
                        conn.close();
                    }
                }
                continue;
            }
            _ = async { tokio::time::sleep_until(wake_at.unwrap().into()).await }, if wake_at.is_some() => {
                conn.wake(std::time::Instant::now());
                continue;
            }
            _ = kill.notified() => {
                kill_group(&mut child);
                continue;
            }
        };
        match got {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                porchr_core::plog!("{}", t!("acp.stdout_read_error", error = e));
                break;
            }
        }
        conn.line(buf.strip_suffix(b"\n").unwrap_or(&buf));
        buf.clear();
    }
    if !buf.is_empty() {
        conn.line(&buf);
    }
    // 기다리던 제어 요청은 연결과 같이 버린다: 기다리는 쪽에는 "답 없음"
    drop(conn);
    drop(commands);
    let status = child.wait().await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_done).await;
    sink.exited(status.ok().and_then(|s| s.code()));
}

/// 보낼 답의 id. 에이전트가 내놓은 답만 보낸다 (`porchr allow`·`deny`는 내놓지 않은 답을 고를 수 있다). 거절은 거둔 것(없음)으로 답할 수 있지만,
/// "이번만 허용"을 "늘 허용"으로 바꿔 보내지는 않는다: 고를 수 있는 것을 알린다
fn offered_answer(offered: &[PermissionOption], picked: &PermissionOption) -> Result<Option<String>, String> {
    if offered.iter().any(|o| o.option_id == picked.option_id) {
        return Ok(Some(picked.option_id.clone()));
    }
    match picked.kind.is_allow() {
        true => Err(offered.iter().map(|o| o.name.as_str()).collect::<Vec<_>>().join(", ")),
        false => Ok(None),
    }
}

/// 자식과 그 자식들까지 끝낸다 (자기 프로세스 그룹이다): 실행 파일이 진짜 에이전트를 자식으로 띄우는 껍데기면 껍데기만 끝나고 표준 출력이
/// 열린 채 남는다
fn kill_group(child: &mut Child) {
    if let Some(pid) = child.id() {
        // SAFETY: 거두지 않은 자식이라 pid(= 그룹 id, `process_group(0)`)가 다른 프로세스의 것이 될 수 없다
        unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
    }
    let _ = child.start_kill();
}

/// 띄운 에이전트 하나: 명령을 읽는 쪽에 넘긴다
struct AcpProcess {
    agent: &'static str,
    /// close_input이 비운다
    tx: Mutex<Option<mpsc::UnboundedSender<Command>>>,
    kill: Arc<Notify>,
}

impl AcpProcess {
    fn send(&self, c: Command) -> Result<()> {
        let g = self.tx.lock().unwrap();
        let sent = g.as_ref().is_some_and(|tx| tx.send(c).is_ok());
        anyhow::ensure!(sent, t!("acp.stdin_closed").into_owned());
        Ok(())
    }
}

impl AgentProcess for AcpProcess {
    fn prompt(&self, text: &str, by: &Author) -> Result<()> {
        self.prompt_with_images(text, &[], by)
    }

    fn prompt_with_images(&self, text: &str, images: &[PromptImage], by: &Author) -> Result<()> {
        self.send(Command::Prompt { text: text.into(), images: images.to_vec(), by: by.clone() })
    }

    /// ACP의 답은 고른 것의 id뿐이다: 거절하며 쓴 말은 여기서 가지 않는다 (코어가 다음 글로 보낸다, [`AgentAdapter::takes_words_with_rejection`])
    fn respond_permission(&self, pending: &Pending, answer: &Answer, by: &Author) -> Result<Option<String>> {
        let offered = pending.permission().map(|p| p.options.as_slice()).unwrap_or_default();
        let option_id = offered_answer(offered, &answer.option).map_err(|options| anyhow::anyhow!(t!("acp.not_offered", agent = self.agent, options = options).into_owned()))?;
        self.send(Command::Answer { request_id: pending.request_id.clone(), option_id, by: by.clone() })?;
        Ok(None)
    }

    /// 질문(`elicitation/create`)은 받는다고 알리지 않아서 오지 않는다
    fn respond_elicitation(&self, _: &Pending, _: &ElicitationAnswer, _: &Author) -> Result<Option<String>> {
        Ok(None)
    }

    fn interrupt(&self, by: &Author) -> Result<()> {
        self.send(Command::Cancel { by: by.clone() })
    }

    fn close_input(&self) {
        self.tx.lock().unwrap().take();
    }

    fn kill(&self) {
        self.kill.notify_one();
    }

    fn control(&self, request: ControlRequest, by: &Author) -> ControlAnswer {
        let (tx, rx) = tokio::sync::oneshot::channel();
        match self.send(Command::Control { request, by: by.clone(), tx }) {
            Ok(()) => rx,
            Err(_) => answered(Err(ControlError::NoAnswer)),
        }
    }
}

/// 시험용 에이전트 `acp-test` (`tests/fake_acp.py`): 공통 연결만으로 도는 가장 얇은 층. 코어는 `PORCHR_TEST_ACP_BIN`이 있을 때만 넣는다
pub struct TestFlavor {
    pub bin: String,
}

impl Flavor for TestFlavor {
    fn name(&self) -> &'static str {
        "acp-test"
    }

    fn bin(&self) -> String {
        self.bin.clone()
    }

    fn args(&self, _: &SpawnSpec) -> Vec<LaunchArgs> {
        vec![]
    }

    fn permission_modes(&self) -> &'static [(&'static str, &'static str)] {
        &[("manual", "ask"), ("auto", "auto"), ("bypass", "yolo")]
    }

    fn effort_levels(&self) -> &'static [&'static str] {
        &["low", "medium", "high"]
    }

    fn is_blocked_env(&self, key: &str) -> bool {
        key == "FAKE_ACP_API_KEY"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::PermissionOptionKind::{self, *};

    #[test]
    fn only_offered_answers_are_sent() {
        let o = |id: &str, kind: PermissionOptionKind| PermissionOption { option_id: id.into(), name: id.to_uppercase(), kind };
        let offered = [o("always", AllowAlways), o("never", RejectAlways)];
        assert_eq!(offered_answer(&offered, &offered[0]), Ok(Some("always".into())));
        assert_eq!(offered_answer(&offered, &o("allow", AllowOnce)), Err("ALWAYS, NEVER".into()), "늘 허용으로 바꾸지 않는다");
        assert_eq!(offered_answer(&offered, &o("reject", RejectOnce)), Ok(None), "늘 거절로도 바꾸지 않고 거둔다");
    }
}

#[cfg(test)]
mod i18n_tests {
    // 번역 파일 검사: 두 언어·같은 %{이름}·쓰는 키가 다 있다·쓰지 않는 키 없음
    porchr_client::i18n_check_tests!();
}
