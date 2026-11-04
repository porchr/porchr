//! Claude Code 어댑터 (ADR-0002, ADR-0014). 설치된 `claude` CLI를 stream-json으로 띄운다.
//!
//! - 실행 명령: `claude -p --input-format stream-json --output-format stream-json --verbose
//!   --include-partial-messages --permission-prompt-tool stdio [--permission-mode M] (--session-id ID | --resume ID)`
//! - 권한 모드는 사용자가 켰을 때만 넘긴다. 아니면 Claude settings.json이 정한다 (ADR-0009)
//! - `--prompt-suggestions true` (설정 `[claude] prompt_suggestions`, 기본 켬): 턴 끝에 `prompt_suggestion`(다음 질문 짐작)이 온다
//! - 띄우자마자 제어 요청 `initialize`를 보내 슬래시 명령의 설명·인자 힌트·별칭을 받는다 (`init`에는 이름만 온다)
//! - porchr MCP 서버(맥락 보드, ADR-0020): `--mcp-config <인라인 JSON>`으로 붙이고 그 도구는 `--allowedTools`로 묻지 않게 한다.
//!   로컬 stdio 서버라 claude가 첫 턴 전에 기다려 붙인다 (`context-board.md` 2장)
//! - 띄운 뒤 1·3·8초에 제어 요청 `mcp_status`를 보내 MCP 연결 상태를 고친다 (`init`은 턴을 시작할 때만 와서 첫 턴의 pending이 남는다)
//! - 쓰지 않는 것: `--bare` (OAuth를 안 읽는다)

mod normalize;
mod process;
mod questions;
mod tools;

pub use normalize::{ClaudeNormalizer, Out};

use anyhow::{Context, Result};
use porchr_core::adapter::{AgentAdapter, AgentProcess, AgentSink, McpServerSpec, RawDir, SpawnSpec};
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

pub struct ClaudeAdapter {
    bin: String,
}

impl ClaudeAdapter {
    /// `PORCHR_CLAUDE_BIN`이 있으면 그것 (시험에서 가짜 claude를 쓴다), 없으면 PATH의 `claude`
    pub fn from_env() -> Self {
        Self { bin: std::env::var("PORCHR_CLAUDE_BIN").unwrap_or_else(|_| "claude".into()) }
    }

    pub fn bin(&self) -> &str {
        &self.bin
    }
}

/// 자식에게 넘기지 않는 환경 변수 (P0 보고서 5장)
/// - CLAUDE*: 코어를 Claude Code 안에서 띄우면 세션 id, 메시징 토큰이 물려 들어온다
/// - ANTHROPIC*: API 키가 있으면 구독 대신 API 키로 돈다
/// - HERDR_*, ORCA_*: 코어를 띄운 패인의 것이다. 넘기면 porchr 세션이 그 패인의 에이전트로 잘못 보고된다
/// - TMUX, TMUX_PANE: 코어의 자식은 tmux 패인에 있지 않다
pub fn is_blocked_env(key: &str) -> bool {
    key.starts_with("CLAUDE") || key.starts_with("ANTHROPIC") || key.starts_with("HERDR_") || key.starts_with("ORCA_") || key == "TMUX" || key == "TMUX_PANE"
}

/// MCP 상태를 묻는 때 (띄운 뒤 초)
const MCP_STATUS_AT: [u64; 3] = [1, 3, 8];

/// `--mcp-config`와 `--allowedTools` 인자
fn mcp_args(m: &McpServerSpec) -> Vec<String> {
    let server = serde_json::json!({"type": "stdio", "command": m.command, "args": m.args});
    let mut servers = serde_json::Map::new();
    servers.insert(m.name.clone(), server);
    let mut args = vec!["--mcp-config".to_string(), serde_json::json!({ "mcpServers": servers }).to_string()];
    if !m.allowed_tools.is_empty() {
        let tools: Vec<String> = m.allowed_tools.iter().map(|t| format!("mcp__{}__{t}", m.name)).collect();
        args.push("--allowedTools".into());
        args.push(tools.join(","));
    }
    args
}

fn child_env() -> Vec<(OsString, OsString)> {
    std::env::vars_os().filter(|(k, _)| !is_blocked_env(&k.to_string_lossy())).collect()
}

impl AgentAdapter for ClaudeAdapter {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn permission_modes(&self) -> &'static [&'static str] {
        PERMISSION_MODES
    }

    fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> Result<Box<dyn AgentProcess>> {
        let mut cmd = Command::new(&self.bin);
        cmd.args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
        ]);
        if let Some(mode) = &spec.permission_mode {
            cmd.args(["--permission-mode", mode]);
        }
        if spec.prompt_suggestions {
            cmd.args(["--prompt-suggestions", "true"]);
        }
        if let Some(m) = &spec.mcp {
            cmd.args(mcp_args(m));
        }
        if spec.resume {
            cmd.args(["--resume", &spec.session_id]);
        } else {
            cmd.args(["--session-id", &spec.session_id]);
        }
        cmd.current_dir(&spec.cwd)
            .env_clear()
            .envs(child_env())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 코어를 띄운 터미널의 Ctrl+C가 자식에게 바로 가지 않게 따로 프로세스 그룹을 준다
            .process_group(0)
            .kill_on_drop(true);
        let mut child = cmd.spawn().with_context(|| format!("{} 를 실행하지 못했다", self.bin))?;
        let stdin = child.stdin.take().context("stdin 없음")?;
        let stdout = child.stdout.take().context("stdout 없음")?;
        let stderr = child.stderr.take().context("stderr 없음")?;
        porchr_core::plog!(
            "세션 {}: claude 시작 (pid {:?}, {}, 권한 모드 {})",
            spec.session_id,
            child.id(),
            if spec.resume { "이어가기" } else { "새로" },
            spec.permission_mode.as_deref().unwrap_or("settings.json")
        );

        let (tx, rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(process::writer_loop(stdin, rx));
        {
            let sink = sink.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    sink.raw(RawDir::Err, &serde_json::Value::String(line));
                }
            });
        }
        let interrupt_sent = Arc::new(AtomicBool::new(false));
        let kill = Arc::new(Notify::new());
        let normalizer = ClaudeNormalizer::new(spec.cwd.clone(), interrupt_sent.clone());
        // 읽는 쪽은 약한 핸들만 쥔다. 그래야 close_input으로 표준 입력이 닫힌다
        tokio::spawn(process::reader_loop(sink.clone(), child, stdout, tx.downgrade(), normalizer, kill.clone()));
        let process = ClaudeProcess::new(tx, sink, interrupt_sent, kill);
        if let Err(e) = process.request_initialize() {
            porchr_core::plog!("세션 {}: initialize를 보내지 못했다: {e:#}", spec.session_id);
        }
        process.spawn_mcp_status(&MCP_STATUS_AT);
        Ok(Box::new(process))
    }
}

#[cfg(test)]
mod tests {
    use super::{is_blocked_env, mcp_args};
    use porchr_core::adapter::McpServerSpec;

    #[test]
    fn mcp_args_are_inline_config_and_allowed_tools() {
        let m = McpServerSpec {
            name: "porchr".into(),
            command: "/bin/porchr".into(),
            args: vec!["mcp".into(), "--session".into(), "s1".into()],
            allowed_tools: vec!["board_read".into(), "board_add".into()],
        };
        let a = mcp_args(&m);
        assert_eq!(a[0], "--mcp-config");
        let cfg: serde_json::Value = serde_json::from_str(&a[1]).unwrap();
        assert_eq!(cfg, serde_json::json!({"mcpServers": {"porchr": {"type": "stdio", "command": "/bin/porchr", "args": ["mcp", "--session", "s1"]}}}));
        assert_eq!(a[2..], ["--allowedTools", "mcp__porchr__board_read,mcp__porchr__board_add"]);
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
