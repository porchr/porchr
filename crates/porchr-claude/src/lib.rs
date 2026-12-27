//! Claude Code 어댑터. 설치된 `claude` CLI를 stream-json으로 띄운다.
//!
//! - 실행 명령: `claude -p --input-format stream-json --output-format stream-json --verbose
//!   --include-partial-messages --permission-prompt-tool stdio [--permission-mode M] [--model M] [--effort E] (--session-id ID | --resume ID)`
//! - 권한 모드는 사용자가 켰을 때만 넘긴다. 아니면 Claude settings.json이 정한다
//! - 모델·effort(세션 agent spec)도 정했을 때만 넘긴다 (세션에서 고른 값 → 설정 파일 `[claude] default_model`·`default_effort`). 실행
//!   인자라 Claude settings.json의 `model`·`effortLevel`보다 이긴다. 이어 갈 때도 넘긴다: 넘기지 않으면 Claude Code는 그 대화가 마지막으로
//!   쓴 모델로 뜬다. 떠 있는 동안 바꾸면 제어 요청 `set_model`·`apply_flag_settings {effortLevel}`을 보내고 `get_settings`로 맞댄다
//!   (턴이 도는 중이면 그 턴이 끝난 뒤, 다음 질문보다 먼저: 모델은 턴 중에 보내면 그 턴의 다음 API 호출부터 바뀐다)
//! - `--prompt-suggestions true` (설정 `[claude] prompt_suggestions`, 기본 켬): 턴 끝에 `prompt_suggestion`(다음 질문 짐작)이 온다
//! - 띄우자마자 제어 요청 `initialize`를 보내 슬래시 명령의 설명·인자 힌트·별칭을 받는다 (`init`에는 이름만 온다)
//! - porchr MCP 서버(세션 조율·흐름): `--mcp-config <인라인 JSON>`으로 붙이고 읽기만 하는 도구는 `--allowedTools`로 묻지 않게 한다.
//!   로컬 stdio 서버라 claude가 첫 턴 전에 기다려 붙인다 (실제 claude로 확인했다)
//! - 띄운 뒤 1·3·8초에 제어 요청 `mcp_status`를 보내 MCP 연결 상태를 고친다 (`init`은 턴을 시작할 때만 와서 첫 턴의 pending이 남는다)
//! - 띄우자마자, 그리고 `/effort`·`/model` 질문 뒤 턴 끝 둘(먼저 끝나는 것이 Claude Code가 스스로 연 턴일 수 있다)과 `init`의 모델이 바뀌면 제어 요청 `get_settings`를 보내
//!   다음 메시지가 쓸 effort(`applied.effort`)를 받는다. `init`에는 effort가 없다
//! - 같은 때 제어 요청 `get_context_usage {detail: "summary"}`도 보내 문맥 창 크기(`rawMaxTokens`)를 먼저 안다: 머리줄 ctx가 첫 답부터 보인다
//!   (porchr#13. 전에는 턴 끝 `result.modelUsage[].contextWindow`에서만 배워 첫 턴이 끝나야 보였다)
//! - 띄울 때마다 porchr가 더한 것(인자 갈래, 뺀 환경 변수 이름, MCP 서버·안내 글)을 `agent_launch`로 남긴다
//! - 턴 끝(`result`)마다 그 턴의 `session_id`를 코어에 알린다 (`conversation`). `/clear`(별칭 `/reset`·`/new`) 뒤에는 Claude가 같은
//!   프로세스에서 새 id로 새 대화를 열어 그 턴의 `result`부터 새 id가 온다: 코어가 그 턴 끝에서 새 세션으로 가른다.
//!   그 턴의 `conversation_reset.trigger`도 같이 알린다
//! - 턴 끝(`result`)마다 그 턴의 토큰을 `turn_ended.tokens`로 낸다 (porchr#28, `tokens.rs`): `model_usage_since_last_result`(모델마다,
//!   서브에이전트 몫도), 그 칸이 없는 옛 판은 `usage`(본 고리만). 토큰 합을 모르던 코어가 쓴 세션은 코어가 원본으로 같은 셈을 다시 한다
//! - 코어가 묻고 답을 기다리는 제어 요청 (`AgentProcess::control`): `file_suggestions`(입력창 `@` 후보, 사용자가 칠 때),
//!   `set_permission_mode`(Shift+Tab, 사용자가 누를 때), `generate_session_title`(첫 질문을 보낼 때 한 번, persist), `rename_session`
//!   (사용자가 이름을 바꿀 때, 프로세스가 없었으면 띄운 뒤). 요청 id마다 기다리고 읽는 쪽이 그 답을 넘긴다 (원본에는 그대로 남는다).
//!   `initialize` 답의 `current_permission_mode`는 첫 턴 전의 머리줄 권한 모드, `system/session_title_changed`는 코어에 알린다
//! - 표준 에러 줄은 `agent_output`(stderr)으로 낸다
//! - 멈춘 턴 되감기 (porchr#27): 코어가 되감기로 정한 턴이면 그 턴의 사용자 글의 되돌림 uuid로 `rewind_conversation`을 보낸다 (그 uuid는
//!   마지막으로 보낸 글의 되돌림을 볼 때 기억한다, `normalize::Sent`). 되돌림을 아직 못 봤거나 그 뒤 다른 글을 보냈으면 보내지 않는다
//! - fork: `--resume <앞 대화> --fork-session --session-id <새 대화 = porchr 세션 id>`. 이어받은 세션은 띄우자마자 제어 요청
//!   `export_conversation`으로 앞 대화를 받는다 (코어가 묻는다)
//! - Claude Code 자기 기록(`projects/`·`sessions/`)은 읽기만 한다 (`history.rs`): 이어받기 목록, 이어 가기 전의 문
//! - 확인 (`check.rs`, 에이전트 상태): `claude --version`, `claude auth status --json`, 세션 없이 모델 목록 (`initialize`만 보내고 끈다).
//!   코어가 뜰 때 뒤에서, `agents.check`로
//! - 쓰지 않는 것: `--bare` (OAuth를 안 읽는다)

// 글 두 언어: locales/*.yml, 고르는 것은 porchr_core::lang (코어와 같은 프로세스의 값)
rust_i18n::i18n!("locales", fallback = "en");

#[macro_use]
extern crate rust_i18n;

mod check;
mod history;
mod normalize;
mod process;
mod questions;
mod tokens;
mod tools;

pub use normalize::{ClaudeNormalizer, Out};

use anyhow::{Context, Result};
use porchr_core::adapter::{AgentAdapter, AgentProcess, AgentSink, HistoryFind, HistoryList, HistoryScope, McpServerSpec, Presence, RawIo, SpawnSpec};
use porchr_proto::{AgentLaunch, AgentOutput, AgentOutputKind, AgentWarning, EventBody, LaunchArgs, LaunchMcpServer, PermissionChoice};
use process::ClaudeProcess;
use std::ffi::OsString;
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Notify};

/// `claude --permission-mode`가 받는 값 (Claude Code 2.1.316 `--help`). settings.json의 "default"는 여기 없다
pub const PERMISSION_MODES: &[&str] = &["acceptEdits", "auto", "bypassPermissions", "manual", "dontAsk", "plan"];

/// `claude --effort`·`apply_flag_settings {effortLevel}`이 받는 effort (Claude Code 2.1.334 `--help`, 낮은 것부터). 이 밖의 값은 보내지
/// 않는다: `apply_flag_settings`는 모르는 값도 성공으로 답하고 조용히 버리고, `ultracode`는 다른 모드를 켠다
pub const EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Claude Code 터미널의 Shift+Tab 차례 (2.1.323). bypass는 그렇게 띄운 프로세스만, auto는 계정에서 켜졌을 때만 되고
/// 그것은 CLI가 정한다 (안 되면 `set_permission_mode`를 거절한다 → 코어가 건너뛴다). 차례 밖(`dontAsk`)이면 다음은 `default`
pub const PERMISSION_MODE_CYCLE: &[&str] = &["default", "acceptEdits", "plan", "bypassPermissions", "auto"];

/// bypass 경고: Claude Code가 대화형으로 bypass를 켤 때 띄우는 창의 글 그대로. `-p`에서는 이 창이 뜨지 않아
/// porchr의 처음 실행 창이 대신 전한다. Claude Code 2.1.319 실행 파일의 `BypassPermissionsModeDialog`에서 옮겼다
/// (2026-11-07). 버전이 바뀌면 다시 본다
const BYPASS_WARNING_FROM: &str = "Claude Code 2.1.319";
const BYPASS_WARNING_TITLE: &str = "WARNING: Claude Code running in Bypass Permissions mode";
const BYPASS_WARNING: [&str; 3] = [
    "In Bypass Permissions mode, Claude Code will not ask for your approval before running potentially dangerous commands.",
    "This mode should only be used in a sandboxed container/VM that has restricted internet access and can easily be restored if damaged.",
    "By proceeding, you accept all responsibility for actions taken while running in Bypass Permissions mode.",
];
const BYPASS_WARNING_URL: &str = "https://code.claude.com/docs/en/security";

/// 처음 실행 창의 셋 → `claude --permission-mode` 값과 하는 일 한 줄 (Claude Code 문서 permission-modes의 뜻을 짧게)
fn setup_choices() -> Vec<PermissionChoice> {
    let choice = |choice: &str, mode: &str, description: &str| PermissionChoice {
        choice: choice.into(),
        mode: mode.into(),
        description: description.into(),
        agent_warning: None,
    };
    vec![
        choice("manual", "manual", &t!("claude.choice_manual")),
        choice("auto", "auto", &t!("claude.choice_auto")),
        PermissionChoice {
            agent_warning: Some(AgentWarning {
                source: t!("claude.bypass_warning_source", from = BYPASS_WARNING_FROM).into(),
                title: BYPASS_WARNING_TITLE.into(),
                lines: BYPASS_WARNING.iter().map(|l| l.to_string()).collect(),
                url: Some(BYPASS_WARNING_URL.into()),
            }),
            ..choice("bypass", "bypassPermissions", &t!("claude.choice_bypass"))
        },
    ]
}

pub struct ClaudeAdapter {
    bin: String,
    /// 띄운 살아 있는 claude (porchr 밖에서 열린 대화를 볼 때 뺀다: 그 claude도 `sessions/<pid>.json`을 쓴다)
    children: process::Children,
}

impl ClaudeAdapter {
    /// `PORCHR_CLAUDE_BIN`이 있으면 그것 (시험에서 가짜 claude를 쓴다), 없으면 PATH의 `claude`
    pub fn from_env() -> Self {
        Self { bin: std::env::var("PORCHR_CLAUDE_BIN").unwrap_or_else(|_| "claude".into()), children: Default::default() }
    }

    pub fn bin(&self) -> &str {
        &self.bin
    }

    /// 띄우는 claude가 보는 기록 자리 (자식에게 줄 환경 그대로: `CLAUDE_CONFIG_DIR`는 `pass_env`로 넘길 때만 남는다)
    fn store(&self, scope: &HistoryScope) -> Option<history::Store> {
        history::Store::for_child(&child_env(std::env::vars_os(), &scope.pass_env).vars)
    }

    /// 로그인 명령 (`porchr login`): `<claude> auth login <인자…>`. 로그인은 사용자가 보는 터미널에서 돌아야 해서(브라우저를 열고
    /// 기다리고, 코드를 붙여 넣게 할 때도 있다) 띄우는 쪽은 터미널을 가진 CLI다. 환경은 코어가 띄우는 claude와 같은 규칙
    /// ([`is_blocked_env`]를 빼고 `pass_env`는 넘긴다): 그래야 porchr의 claude가 읽는 로그인 자리(`CLAUDE_CONFIG_DIR`가 빠지면
    /// HOME의 것)에 쓴다. 표준 입출력과 폴더는 그대로 물려준다
    pub fn login_command(&self, pass_env: &[String], args: &[String]) -> LoginCommand {
        login_command(&self.bin, std::env::vars_os(), pass_env, args)
    }
}

/// [`ClaudeAdapter::login_command`]
pub struct LoginCommand {
    pub command: std::process::Command,
    /// 보이는 명령 줄 (인자를 띄어 이은 것)
    pub shown: String,
    /// 넘기지 않은 환경 변수 이름 (정렬)
    pub env_removed: Vec<String>,
}

fn login_command(bin: &str, vars: impl Iterator<Item = (OsString, OsString)>, pass_env: &[String], args: &[String]) -> LoginCommand {
    let env = child_env(vars, pass_env);
    let mut command = std::process::Command::new(bin);
    command.args(["auth", "login"]).args(args).env_clear().envs(env.vars);
    let shown = [bin, "auth", "login"].into_iter().chain(args.iter().map(String::as_str)).map(shell_word).collect::<Vec<_>>().join(" ");
    LoginCommand { command, shown, env_removed: env.removed }
}

/// 셸에 그대로 붙여 넣어도 같은 낱말이 되게 (빈칸·따옴표가 든 낱말만 작은따옴표로 싼다)
fn shell_word(w: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./_-".contains(c);
    if !w.is_empty() && w.chars().all(plain) {
        return w.to_string();
    }
    format!("'{}'", w.replace('\'', "'\\''"))
}

/// 자식에게 넘기지 않는 환경 변수 (프로토타입 때 실제 claude로 정했다)
/// - CLAUDE*: 코어를 Claude Code 안에서 띄우면 세션 id, 메시징 토큰이 물려 들어온다
/// - ANTHROPIC*: API 키가 있으면 구독 대신 API 키로 돈다
/// - HERDR_*, ORCA_*: 코어를 띄운 패인의 것이다. 넘기면 porchr 세션이 그 패인의 에이전트로 잘못 보고된다
/// - TMUX, TMUX_PANE: 코어의 자식은 tmux 패인에 있지 않다
pub fn is_blocked_env(key: &str) -> bool {
    key.starts_with("CLAUDE") || key.starts_with("ANTHROPIC") || key.starts_with("HERDR_") || key.starts_with("ORCA_") || key == "TMUX" || key == "TMUX_PANE"
}

/// MCP 상태를 묻는 때 (띄운 뒤 초)
const MCP_STATUS_AT: [u64; 3] = [1, 3, 8];

/// 돌리는 데 필요한 인자 (늘 넘긴다)
const RUN_ARGS: [&str; 9] =
    ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio"];

/// 표준 입력의 user 메시지를 표준 출력에 되돌리게 하는 인자 (늘 넘긴다). 다른 Claude 세션이 `SendMessage`로 보낸 글도
/// 이 되돌림(`origin.kind = "peer"`)으로만 출력에 실린다 [조사: Claude Code 2.1.322]. 없으면 받은 글이 보이지 않는다.
/// porchr가 보낸 것의 되돌림(질문·권한 답)은 normalize.rs가 같은 내용으로 본다
const REPLAY_ARGS: [&str; 1] = ["--replay-user-messages"];

/// `--mcp-config`와 `--allowedTools` 인자 (갈래 둘)
fn mcp_args(m: &McpServerSpec) -> Vec<LaunchArgs> {
    let server = serde_json::json!({"type": "stdio", "command": m.command, "args": m.args});
    let mut servers = serde_json::Map::new();
    servers.insert(m.name.clone(), server);
    let mut groups = vec![group("mcp_config", ["--mcp-config".to_string(), serde_json::json!({ "mcpServers": servers }).to_string()])];
    if !m.allowed_tools.is_empty() {
        let tools: Vec<String> = m.allowed_tools.iter().map(|t| format!("mcp__{}__{t}", m.name)).collect();
        groups.push(group("allowed_tools", ["--allowedTools".to_string(), tools.join(",")]));
    }
    groups
}

fn group<S: Into<String>>(name: &str, args: impl IntoIterator<Item = S>) -> LaunchArgs {
    LaunchArgs { group: name.into(), args: args.into_iter().map(Into::into).collect(), origin: None }
}

/// 넘길 인자 전부, 갈래마다 (넘기는 차례 그대로)
fn launch_args(spec: &SpawnSpec) -> Vec<LaunchArgs> {
    let mut groups = vec![group("run", RUN_ARGS), group("replay_user_messages", REPLAY_ARGS)];
    if let Some(mode) = &spec.permission_mode {
        groups.push(LaunchArgs { origin: spec.permission_origin, ..group("permission_mode", ["--permission-mode", mode]) });
    }
    // 늘: bypass를 켜지 않고 고를 수만 있게 한다 (그렇게 띄운 프로세스만 bypass로 바꿀 수 있다: 없으면 사용자가 모델 창·`porchr mode`에서
    // bypass를 골라도 CLI가 거절한다). 켜는 것은 사용자가 이름을 골라 바꿀 때만이다: porchr의 "다음 권한 모드"는 bypass를 건너뛴다.
    // Claude Code 설정으로 bypass를 막은 환경(`permissions.disableBypassPermissionsMode`)은 그래도 막힌다
    groups.push(group("allow_bypass", ["--allow-dangerously-skip-permissions"]));
    if let Some((model, origin)) = &spec.model {
        groups.push(LaunchArgs { origin: Some(*origin), ..group("model", ["--model", model]) });
    }
    if let Some((effort, origin)) = &spec.effort {
        groups.push(LaunchArgs { origin: Some(*origin), ..group("effort", ["--effort", effort]) });
    }
    if spec.prompt_suggestions {
        groups.push(group("prompt_suggestions", ["--prompt-suggestions", "true"]));
    }
    // 작업 폴더 밖에서 더 쓸 수 있는 폴더 (하위 폴더 sub의 main 캔버스 폴더)
    if !spec.add_dirs.is_empty() {
        let dirs = spec.add_dirs.iter().map(|d| d.to_string_lossy().into_owned());
        groups.push(group("add_dir", std::iter::once("--add-dir".to_string()).chain(dirs)));
    }
    if let Some(m) = &spec.mcp {
        groups.extend(mcp_args(m));
    }
    // 세션 id와 같다. 다른 것은 `/clear`가 섞인 옛 세션의 마지막 대화, 이어받은 세션(그 대화)뿐이다.
    // fork면 앞 대화를 이어받은 새 대화를 porchr 세션 id로 연다
    match &spec.fork_from {
        Some(from) => groups.push(group("session", ["--resume", from, "--fork-session", "--session-id", &spec.agent_session_id])),
        None => {
            let session = if spec.resume { "--resume" } else { "--session-id" };
            groups.push(group("session", [session, &spec.agent_session_id]));
        }
    }
    groups
}

/// root(euid 0)로 돌면 Claude Code는 bypass를 고를 수 있게 하는 `--allow-dangerously-skip-permissions`를 받고 뜨지 않는다 (샌드박스 표시
/// `IS_SANDBOX=1`이나 `CLAUDE_CODE_BUBBLEWRAP`이 자식 환경에 있으면 받는다: 2.1.335 실행 파일). 그때는 그 갈래를 넘기지 않는다: 모든 띄우기가
/// 실패하지 않게 (bypass를 이름으로 고르면 CLI의 거절 글이 그대로 보인다)
fn root_refuses_bypass_flag(euid: u32, env: &[(OsString, OsString)]) -> bool {
    let value = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.to_string_lossy().into_owned());
    euid == 0 && value("IS_SANDBOX").as_deref() != Some("1") && value("CLAUDE_CODE_BUBBLEWRAP").is_none_or(|v| v.is_empty())
}

/// 자식에게 줄 환경 변수, 뺀 이름, 빼는 이름이지만 `pass_env`로 넘긴 이름 (이름은 정렬)
struct ChildEnv {
    vars: Vec<(OsString, OsString)>,
    removed: Vec<String>,
    passed: Vec<String>,
}

/// porchr의 claude가 대화 기록에 적는 entrypoint: 보통 `sdk-cli`, `[claude] pass_env`로 CLAUDE_CODE_ENTRYPOINT를 넘기면 그 값으로
/// `claude -p`가 적는 이름 ([`launched_entrypoint`])
fn own_entrypoint(scope: &HistoryScope) -> String {
    let env = child_env(std::env::vars_os(), &scope.pass_env).vars;
    launched_entrypoint(env.iter().find(|(k, _)| k == "CLAUDE_CODE_ENTRYPOINT").and_then(|(_, v)| v.to_str()))
}

/// 띄울 때의 CLAUDE_CODE_ENTRYPOINT 값으로 `claude -p`가 기록 줄에 적는 entrypoint. 없거나 비었으면 [`history::PORCHR_ENTRYPOINT`].
/// Claude Code 2.1.335는 `-p`(대화형이 아닐 때) `cli`를 `sdk-cli`로, `local_agent`를 `local-agent`로 바꾸고 다른 값은 그대로 둔다
fn launched_entrypoint(value: Option<&str>) -> String {
    match value {
        None | Some("") | Some("cli") => history::PORCHR_ENTRYPOINT,
        Some("local_agent") => "local-agent",
        Some(v) => v,
    }
    .to_string()
}

fn child_env(from: impl Iterator<Item = (OsString, OsString)>, pass_env: &[String]) -> ChildEnv {
    let (mut vars, mut removed, mut passed) = (vec![], vec![], vec![]);
    for (k, v) in from {
        let name = k.to_string_lossy().into_owned();
        if !is_blocked_env(&name) {
            vars.push((k, v));
        } else if pass_env.iter().any(|p| p == &name) {
            passed.push(name);
            vars.push((k, v));
        } else {
            removed.push(name);
        }
    }
    removed.sort();
    passed.sort();
    ChildEnv { vars, removed, passed }
}

/// `agent_launch` 이벤트
fn launch_record(bin: &str, spec: &SpawnSpec, args: Vec<LaunchArgs>, env: &ChildEnv) -> AgentLaunch {
    AgentLaunch {
        agent: "claude".into(),
        command: bin.into(),
        resume: spec.resume,
        args,
        env_removed: env.removed.clone(),
        env_passed: env.passed.clone(),
        mcp_servers: spec
            .mcp
            .iter()
            .map(|m| LaunchMcpServer {
                name: m.name.clone(),
                command: m.command.to_string_lossy().into_owned(),
                args: m.args.clone(),
                instructions: m.instructions.clone(),
                tools: m.tools.clone(),
                allowed_tools: m.allowed_tools.clone(),
            })
            .collect(),
        control_requests: [
            "initialize",
            "mcp_status",
            normalize::GET_SETTINGS,
            normalize::GET_CONTEXT_USAGE,
            "interrupt",
            normalize::FILE_SUGGESTIONS,
            normalize::SET_PERMISSION_MODE,
            normalize::GENERATE_SESSION_TITLE,
            normalize::RENAME_SESSION,
            normalize::EXPORT_CONVERSATION,
            normalize::GET_USAGE,
            normalize::REWIND_CONVERSATION,
            normalize::SET_MODEL,
            normalize::APPLY_FLAG_SETTINGS,
        ]
        .map(String::from)
        .to_vec(),
        // 코어가 채운다 (session.rs)
        porchr_version: None,
        launch_id: Some(spec.launch_id.clone()),
        cleared_from: None,
    }
}

impl AgentAdapter for ClaudeAdapter {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn command(&self) -> String {
        self.bin.clone()
    }

    fn display_name(&self) -> &'static str {
        "Claude Code"
    }

    fn permission_modes(&self) -> &'static [&'static str] {
        PERMISSION_MODES
    }

    fn effort_levels(&self) -> &'static [&'static str] {
        EFFORT_LEVELS
    }

    fn setup_choices(&self) -> Vec<PermissionChoice> {
        setup_choices()
    }

    fn permission_mode_cycle(&self) -> &'static [&'static str] {
        PERMISSION_MODE_CYCLE
    }

    /// `--permission-mode manual`은 Claude Code 안에서 `default`다 (`set_permission_mode manual`의 답도 `default`)
    fn canonical_permission_mode(&self, mode: &str) -> String {
        if mode == "manual" { "default" } else { mode }.to_string()
    }

    /// `--permission-mode`의 고르기에 `default`가 없다 (2.1.325: acceptEdits·auto·bypassPermissions·manual·dontAsk·plan)
    fn launch_permission_mode(&self, mode: &str) -> String {
        if mode == "default" { "manual" } else { mode }.to_string()
    }

    /// 계획 모드 sub는 계획만 세우고 일을 하지 못한다
    fn sub_inherits_permission_mode(&self, mode: &str) -> bool {
        mode != "plan"
    }

    fn history_list(&self, scope: &HistoryScope) -> HistoryList {
        match self.store(scope) {
            Some(s) => s.list(),
            None => HistoryList { unreadable: Some(t!("claude.history_no_home").into_owned()), ..Default::default() },
        }
    }

    fn history_find(&self, scope: &HistoryScope, key: &str) -> HistoryFind {
        match self.store(scope) {
            Some(s) => s.find(key),
            None => HistoryFind::Unreadable(t!("claude.history_no_home").into_owned()),
        }
    }

    /// `--resume <앞 대화> --fork-session`
    fn can_fork(&self) -> bool {
        true
    }

    /// Claude Code 세션 id는 uuid다 (`--resume`도 uuid면 id, 아니면 이름으로 본다)
    fn is_agent_session_id(&self, key: &str) -> bool {
        history::is_uuid(key)
    }

    fn history_presence(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path) -> Presence {
        self.store(scope).map_or(Presence::Unknown, |s| s.presence(conversation, cwd))
    }

    fn record_len(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path) -> Option<u64> {
        self.store(scope)?.record_len(conversation, cwd)
    }

    fn outside_turns_since(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path, since: u64) -> Option<(bool, u64)> {
        self.store(scope)?.outside_turns_since(conversation, cwd, since, &own_entrypoint(scope))
    }

    fn record_permission_mode(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path, since: u64) -> Option<porchr_core::adapter::RecordedMode> {
        self.store(scope)?.recorded_permission_mode(conversation, cwd, &own_entrypoint(scope), since)
    }

    /// `-p --resume`은 기록의 마지막 질문 줄이 plan이면 plan으로 뜨고, 다른 모드는 잇지 않고 Claude 설정의 기본 모드로 뜬다 (2.1.335, 실제
    /// 맞대기 `tests/real_claude.sh mode`. 터미널의 claude는 `permission-mode` 줄로 다른 모드도 잇는다)
    fn resume_keeps_permission_mode(&self, mode: &str) -> bool {
        mode == "plan"
    }

    fn open_sessions(&self, scope: &HistoryScope, only: Option<&str>) -> Option<std::collections::BTreeMap<String, porchr_proto::rpc::AgentSessionOpen>> {
        let own = self.children.lock().unwrap().clone();
        self.store(scope)?.open_sessions(&own, only)
    }

    fn raw_tokens(&self) -> Option<Box<dyn porchr_core::adapter::RawTokens>> {
        Some(Box::new(tokens::RawTokenCounter::default()))
    }

    /// 판·로그인·세션 없이 모델 목록 (check.rs)
    fn check(&self) -> Option<&dyn porchr_core::adapter::AgentCheck> {
        Some(self)
    }

    fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> Result<Box<dyn AgentProcess>> {
        let mut args = launch_args(&spec);
        let env = child_env(std::env::vars_os(), &spec.pass_env);
        // SAFETY: geteuid는 실패하지 않고 아무것도 바꾸지 않는다
        if root_refuses_bypass_flag(unsafe { libc::geteuid() }, &env.vars) {
            args.retain(|g| g.group != "allow_bypass");
            porchr_core::plog!("{}", t!("claude.bypass_flag_root", id = spec.session_id));
        }
        let mut cmd = Command::new(&self.bin);
        cmd.args(args.iter().flat_map(|g| g.args.iter()));
        cmd.current_dir(&spec.cwd)
            .env_clear()
            .envs(env.vars.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 코어를 띄운 터미널의 Ctrl+C가 자식에게 바로 가지 않게 따로 프로세스 그룹을 준다
            .process_group(0)
            .kill_on_drop(true);
        let mut child = cmd.spawn().with_context(|| t!("claude.spawn_failed", bin = self.bin))?;
        let pid = child.id();
        if let Some(pid) = pid {
            self.children.lock().unwrap().insert(pid);
        }
        // 읽기를 시작하기 전에 남겨서 에이전트의 첫 출력보다 앞에 온다
        sink.event(EventBody::AgentLaunch(launch_record(&self.bin, &spec, args, &env)));
        let stdin = child.stdin.take().with_context(|| t!("claude.no_pipe", name = "stdin"))?;
        let stdout = child.stdout.take().with_context(|| t!("claude.no_pipe", name = "stdout"))?;
        let stderr = child.stderr.take().with_context(|| t!("claude.no_pipe", name = "stderr"))?;
        let how = match (&spec.fork_from, spec.resume) {
            (Some(from), _) => t!("claude.start_fork", from = from),
            (None, true) => t!("claude.start_resume"),
            (None, false) => t!("claude.start_new"),
        };
        let mode = spec.permission_mode.as_deref().unwrap_or("settings.json");
        porchr_core::plog!("{}", t!("claude.started", id = spec.session_id, pid = format!("{pid:?}"), how = how, mode = mode));

        let (tx, rx) = mpsc::unbounded_channel::<process::Outgoing>();
        tokio::spawn(process::writer_loop(stdin, rx, sink.clone()));
        // 표준 에러: 바이트로 읽는다 (UTF-8이 아니어도 멈추지 않는다). 원본에는 받은 그대로, 이벤트 글은 고친 글에서 끝의 \r만 뺀다
        let stderr_done = {
            let sink = sink.clone();
            tokio::spawn(async move {
                let mut rd = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match rd.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let bytes = buf.strip_suffix(b"\n").unwrap_or(&buf);
                    sink.raw(RawIo::Err(bytes));
                    let line = String::from_utf8_lossy(bytes.strip_suffix(b"\r").unwrap_or(bytes)).into_owned();
                    let raw = serde_json::Value::String(line.clone());
                    sink.event(EventBody::AgentOutput(AgentOutput { kind: AgentOutputKind::Stderr, source: "stderr".into(), text: Some(line), raw, meta: None }));
                }
            })
        };
        let interrupt_sent = Arc::new(AtomicBool::new(false));
        let kill = Arc::new(Notify::new());
        let settings_asks = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let sent = crate::normalize::SentPrompts::default();
        let normalizer =
            ClaudeNormalizer::new(spec.cwd.clone(), interrupt_sent.clone()).with_settings_asks(settings_asks.clone()).with_sent_prompts(sent.clone());
        let waiters = process::Waiters::default();
        // 읽는 쪽은 약한 핸들만 쥔다. 그래야 close_input으로 표준 입력이 닫힌다
        let reader = process::Reader { sink: sink.clone(), weak: tx.downgrade(), norm: normalizer, waiters: waiters.clone(), child: pid.map(|p| (self.children.clone(), p)) };
        tokio::spawn(process::reader_loop(child, stdout, kill.clone(), stderr_done, reader));
        let process = ClaudeProcess::new(tx, interrupt_sent, kill).with_settings_asks(settings_asks).with_sent_prompts(sent).with_waiters(waiters);
        if let Err(e) = process.request_initialize() {
            porchr_core::plog!("{}", t!("claude.initialize_failed", id = spec.session_id, error = format!("{e:#}")));
        }
        // effort와 문맥 창 크기. 못 보냈으면 initialize도 못 보낸 것이라 위에서 남겼다
        let _ = process.request_settings();
        let _ = process.request_context_usage();
        process.spawn_mcp_status(&MCP_STATUS_AT);
        Ok(Box::new(process))
    }
}

#[cfg(test)]
mod i18n_tests {
    // 번역 파일 검사: 두 언어·같은 %{이름}·쓰는 키가 다 있다·쓰지 않는 키 없음
    porchr_client::i18n_check_tests!();
}

#[cfg(test)]
mod tests {
    use super::{child_env, is_blocked_env, launch_args, launch_record, login_command, mcp_args};
    use porchr_core::adapter::{McpServerSpec, SpawnSpec};
    use std::ffi::OsString;

    fn mcp() -> McpServerSpec {
        McpServerSpec {
            name: "porchr".into(),
            command: "/bin/porchr".into(),
            args: vec!["mcp".into(), "--session".into(), "s1".into()],
            allowed_tools: vec!["session_list".into(), "session_wait".into()],
            instructions: Some("안내 글".into()),
            tools: vec![porchr_proto::LaunchMcpTool { name: "session_list".into(), description: "목록".into(), input_schema: None }],
        }
    }

    /// root에서는 bypass 플래그를 넘기지 않는다 (Claude Code가 뜨지 않는다), 샌드박스 표시가 있으면 넘긴다
    #[test]
    fn root_outside_a_sandbox_gets_no_bypass_flag() {
        let env = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect::<Vec<_>>();
        assert!(!super::root_refuses_bypass_flag(501, &env(&[])), "일반 사용자");
        assert!(super::root_refuses_bypass_flag(0, &env(&[])), "root");
        assert!(super::root_refuses_bypass_flag(0, &env(&[("IS_SANDBOX", "0")])));
        assert!(!super::root_refuses_bypass_flag(0, &env(&[("IS_SANDBOX", "1")])), "샌드박스 표시");
        assert!(!super::root_refuses_bypass_flag(0, &env(&[("CLAUDE_CODE_BUBBLEWRAP", "1")])), "bubblewrap");
        assert!(super::root_refuses_bypass_flag(0, &env(&[("CLAUDE_CODE_BUBBLEWRAP", "")])));
    }

    /// 늘 bypass를 고를 수만 있게 띄운다 (`--allow-dangerously-skip-permissions`, porchr가 더하는 인자라 출처 없음): 어떤 모드로 띄워도
    #[test]
    fn bypass_can_always_be_picked() {
        let spec = |mode: Option<&str>| SpawnSpec {
            session_id: "s1".into(),
            agent_session_id: "s1".into(),
            launch_id: "L1".into(),
            cwd: "/w".into(),
            resume: true,
            fork_from: None,
            permission_mode: mode.map(String::from),
            permission_origin: Some(porchr_proto::ValueOrigin::Agent),
            model: None,
            effort: None,
            prompt_suggestions: false,
            mcp: None,
            add_dirs: vec![],
            pass_env: vec![],
        };
        let allow = |s: &SpawnSpec| launch_args(s).into_iter().filter(|g| g.group == "allow_bypass").map(|g| (g.args, g.origin)).collect::<Vec<_>>();
        for mode in [Some("manual"), Some("auto"), Some("bypassPermissions"), None] {
            assert_eq!(allow(&spec(mode)), [(vec!["--allow-dangerously-skip-permissions".to_string()], None)], "{mode:?}");
        }
        use porchr_core::adapter::AgentAdapter;
        let a = super::ClaudeAdapter { bin: "claude".into(), children: Default::default() };
        assert!(!a.sub_inherits_permission_mode("plan") && a.sub_inherits_permission_mode("acceptEdits"), "계획 모드는 sub가 이어받지 않는다");
    }

    /// CLI가 알린 모드를 다시 띄울 때 넘기는 이름. `--permission-mode`는 `default`를 받지 않는다 (2.1.325 `claude --help`)
    #[test]
    fn modes_the_cli_reports_go_back_as_launch_names() {
        use porchr_core::adapter::AgentAdapter;
        let a = super::ClaudeAdapter { bin: "claude".into(), children: Default::default() };
        let back: Vec<String> = super::PERMISSION_MODE_CYCLE.iter().map(|m| a.launch_permission_mode(m)).collect();
        assert_eq!(back, ["manual", "acceptEdits", "plan", "bypassPermissions", "auto"]);
        assert!(back.iter().all(|m| super::PERMISSION_MODES.contains(&m.as_str())), "모두 --permission-mode가 받는 이름");
        assert_eq!(a.canonical_permission_mode(&a.launch_permission_mode("default")), "default", "오간다");
    }

    /// fork면 `--resume <앞 대화> --fork-session --session-id <새 대화>` (갈래 session 하나), 이어가기·새로는 그대로
    #[test]
    fn a_fork_resumes_the_old_conversation_into_the_new_id() {
        let spec = SpawnSpec {
            session_id: "B".into(),
            agent_session_id: "B".into(),
            launch_id: "L1".into(),
            cwd: "/w".into(),
            resume: true,
            fork_from: Some("A".into()),
            permission_mode: None,
            permission_origin: None,
            model: None,
            effort: None,
            prompt_suggestions: false,
            mcp: None,
            add_dirs: vec![],
            pass_env: vec![],
        };
        let session = |s: &SpawnSpec| launch_args(s).into_iter().find(|g| g.group == "session").unwrap().args;
        assert_eq!(session(&spec), ["--resume", "A", "--fork-session", "--session-id", "B"]);
        assert_eq!(session(&SpawnSpec { fork_from: None, ..spec.clone() }), ["--resume", "B"]);
        assert_eq!(session(&SpawnSpec { fork_from: None, resume: false, ..spec.clone() }), ["--session-id", "B"]);
        let env = child_env(std::iter::empty(), &[]);
        let asks = launch_record("claude", &spec, launch_args(&spec), &env).control_requests;
        assert!(asks.contains(&"export_conversation".to_string()));
        // 문맥 창 크기(띄울 때 늘)와 구독 사용률(코어가 물을 때)도 적는다
        assert!(asks.contains(&"get_context_usage".to_string()) && asks.contains(&"get_usage".to_string()), "{asks:?}");
    }

    /// 기록 자리는 띄우는 claude가 보는 곳: `CLAUDE_CONFIG_DIR`는 `CLAUDE*`라 빼므로 `pass_env`로 넘길 때만 그것, 아니면 자식 HOME의 .claude
    #[test]
    fn the_config_dir_is_passed_only_by_pass_env() {
        let vars = || [("HOME", "/h"), ("CLAUDE_CONFIG_DIR", "/c")].into_iter().map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let removed = child_env(vars(), &[]);
        assert_eq!(removed.removed, ["CLAUDE_CONFIG_DIR"]);
        assert!(crate::history::Store::for_child(&removed.vars).is_some());
        let passed = child_env(vars(), &["CLAUDE_CONFIG_DIR".into()]);
        assert_eq!(passed.passed, ["CLAUDE_CONFIG_DIR"]);
    }

    /// 로그인(`porchr login`)은 `auth login` 뒤에 사용자 인자 그대로, 환경은 띄우는 claude와 같은 규칙 (같은 로그인 자리에 쓰게)
    #[test]
    fn login_runs_auth_login_with_the_child_env() {
        let vars = || {
            [("HOME", "/h"), ("PATH", "/bin"), ("CLAUDE_CONFIG_DIR", "/c"), ("ANTHROPIC_API_KEY", "k"), ("TMUX", "t")]
                .into_iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        };
        let l = login_command("/x/claude", vars(), &[], &["--email".into(), "a@b.c".into()]);
        assert_eq!(l.command.get_program(), "/x/claude");
        assert_eq!(l.command.get_args().collect::<Vec<_>>(), ["auth", "login", "--email", "a@b.c"]);
        assert_eq!(l.shown, "/x/claude auth login --email a@b.c");
        assert_eq!(l.env_removed, ["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR", "TMUX"]);
        let env: Vec<_> = l.command.get_envs().map(|(k, v)| (k.to_os_string(), v.map(|v| v.to_os_string()))).collect();
        assert!(env.contains(&("HOME".into(), Some("/h".into()))) && env.contains(&("PATH".into(), Some("/bin".into()))), "{env:?}");
        assert!(!env.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY" || k == "CLAUDE_CONFIG_DIR" || k == "TMUX"), "{env:?}");
        let l = login_command("claude", vars(), &["CLAUDE_CONFIG_DIR".into()], &[]);
        assert_eq!(l.shown, "claude auth login");
        assert_eq!(l.env_removed, ["ANTHROPIC_API_KEY", "TMUX"]);
        assert!(l.command.get_envs().any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v == Some("/c".as_ref())));
        // 보이는 명령은 셸에 붙여 넣어도 같은 낱말로 (빈칸·따옴표·빈 인자)
        let l = login_command("/my apps/claude", vars(), &[], &["--email".into(), "a b".into(), "it's".into(), "".into()]);
        assert_eq!(l.shown, r"'/my apps/claude' auth login --email 'a b' 'it'\''s' ''");
    }

    #[test]
    fn mcp_args_are_inline_config_and_allowed_tools() {
        let g = mcp_args(&mcp());
        assert_eq!((g[0].group.as_str(), g[0].args[0].as_str()), ("mcp_config", "--mcp-config"));
        let cfg: serde_json::Value = serde_json::from_str(&g[0].args[1]).unwrap();
        assert_eq!(cfg, serde_json::json!({"mcpServers": {"porchr": {"type": "stdio", "command": "/bin/porchr", "args": ["mcp", "--session", "s1"]}}}));
        assert_eq!(g[1].group, "allowed_tools");
        assert_eq!(g[1].args, ["--allowedTools", "mcp__porchr__session_list,mcp__porchr__session_wait"]);
    }

    #[test]
    fn launch_args_are_grouped_in_order_and_recorded() {
        let spec = SpawnSpec {
            session_id: "s1".into(),
            agent_session_id: "c2".into(),
            launch_id: "L1".into(),
            cwd: "/w".into(),
            resume: true,
            fork_from: None,
            permission_mode: Some("manual".into()),
            permission_origin: Some(porchr_proto::ValueOrigin::Setup),
            model: Some(("sonnet".into(), porchr_proto::ValueOrigin::Session)),
            effort: Some(("high".into(), porchr_proto::ValueOrigin::Config)),
            prompt_suggestions: true,
            mcp: Some(mcp()),
            add_dirs: vec![],
            pass_env: vec!["ANTHROPIC_BASE_URL".into()],
        };
        let groups = launch_args(&spec);
        let names: Vec<&str> = groups.iter().map(|g| g.group.as_str()).collect();
        assert_eq!(names, ["run", "replay_user_messages", "permission_mode", "allow_bypass", "model", "effort", "prompt_suggestions", "mcp_config", "allowed_tools", "session"]);
        assert_eq!(groups[0].args[0], "-p");
        assert_eq!(groups[1].args, ["--replay-user-messages"], "받은 세션끼리 메시지가 출력에 실리게");
        assert_eq!(groups[2].origin, Some(porchr_proto::ValueOrigin::Setup), "권한 모드 갈래에 정한 곳");
        assert_eq!(groups[3].args, ["--allow-dangerously-skip-permissions"], "늘 bypass를 고를 수만 있게");
        assert_eq!((groups[4].args.clone(), groups[4].origin), (vec!["--model".to_string(), "sonnet".into()], Some(porchr_proto::ValueOrigin::Session)), "모델 갈래와 정한 곳");
        assert_eq!((groups[5].args.clone(), groups[5].origin), (vec!["--effort".to_string(), "high".into()], Some(porchr_proto::ValueOrigin::Config)), "effort 갈래와 정한 곳");
        assert!(groups.iter().filter(|g| !["permission_mode", "model", "effort"].contains(&g.group.as_str())).all(|g| g.origin.is_none()));
        let no_spec = launch_args(&SpawnSpec { model: None, effort: None, ..spec.clone() });
        let sub = launch_args(&SpawnSpec { add_dirs: vec!["/w/.porchr/canvas".into()], ..spec.clone() });
        let names: Vec<&str> = sub.iter().map(|g| g.group.as_str()).collect();
        assert_eq!(names, ["run", "replay_user_messages", "permission_mode", "allow_bypass", "model", "effort", "prompt_suggestions", "add_dir", "mcp_config", "allowed_tools", "session"]);
        assert_eq!(sub[7].args, ["--add-dir", "/w/.porchr/canvas"], "하위 폴더 sub: main 폴더의 캔버스 폴더");
        assert!(no_spec.iter().all(|g| g.group != "model" && g.group != "effort"), "정하지 않았으면 넘기지 않는다 (Claude Code 설정을 따른다)");
        assert_eq!(groups.last().unwrap().args, ["--resume", "c2"], "이어갈 대화는 세션의 대화 id");
        let vars = [("PATH", "/bin"), ("ANTHROPIC_API_KEY", "비밀"), ("ANTHROPIC_BASE_URL", "http://proxy"), ("CLAUDECODE", "1")]
            .into_iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let env = child_env(vars, &spec.pass_env);
        let names: Vec<String> = env.vars.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["PATH", "ANTHROPIC_BASE_URL"], "사용자 설정으로 넘긴 이름은 넘긴다");
        assert_eq!(env.removed, ["ANTHROPIC_API_KEY", "CLAUDECODE"]);
        assert_eq!(env.passed, ["ANTHROPIC_BASE_URL"]);
        let rec = launch_record("claude", &spec, groups, &env);
        assert!(rec.resume);
        assert_eq!(rec.launch_id.as_deref(), Some("L1"));
        assert_eq!(rec.mcp_servers[0].instructions.as_deref(), Some("안내 글"));
        assert_eq!(rec.mcp_servers[0].tools.len(), 1);
        assert!(!serde_json::to_string(&rec).unwrap().contains("비밀"), "값은 남기지 않는다");
        assert!(["set_model", "apply_flag_settings"].iter().all(|r| rec.control_requests.iter().any(|c| c == r)), "spec을 바꾸는 제어 요청도 적는다");
    }

    #[test]
    fn setup_choices_are_manual_auto_bypass_and_known_modes() {
        let c = super::setup_choices();
        assert_eq!(c.iter().map(|c| c.choice.as_str()).collect::<Vec<_>>(), porchr_proto::SETUP_CHOICES, "manual → auto → bypass");
        assert!(c.iter().all(|c| super::PERMISSION_MODES.contains(&c.mode.as_str())), "claude가 받는 값");
        assert_eq!(c[2].mode, "bypassPermissions");
        let w = c[2].agent_warning.as_ref().expect("bypass 줄에 Claude Code의 경고");
        assert!(w.lines.iter().any(|l| l.contains("sandboxed container/VM")));
        assert!(c[..2].iter().all(|c| c.agent_warning.is_none()));
    }

    /// porchr의 claude 줄을 가르는 entrypoint는 `claude -p`가 실제로 적는 이름이다: 넘긴 `cli`는 `-p`에서 `sdk-cli`가 된다 (그대로 두면
    /// porchr 자기 줄을 porchr 밖의 줄로 본다)
    #[test]
    fn the_own_entrypoint_is_what_claude_p_writes() {
        use super::launched_entrypoint as e;
        assert_eq!([e(None), e(Some("")), e(Some("cli"))], ["sdk-cli"; 3]);
        assert_eq!(e(Some("local_agent")), "local-agent");
        assert_eq!(e(Some("claude-vscode")), "claude-vscode");
    }

    #[test]
    fn blocks_pane_and_credential_env() {
        for k in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "ANTHROPIC_API_KEY", "HERDR_PANE_ID", "ORCA_PANE_KEY", "TMUX", "TMUX_PANE"] {
            assert!(is_blocked_env(k), "{k}");
        }
        for k in ["PATH", "HOME", "TMUX_PLUGIN_MANAGER_PATH", "LANG", "PORCHR_FAKE_FIXTURE"] {
            assert!(!is_blocked_env(k), "{k}");
        }
    }
}
