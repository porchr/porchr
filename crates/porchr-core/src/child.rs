//! 에이전트 CLI를 자식 프로세스로 띄우는 어댑터들이 같이 쓰는 것: 넘길 환경 변수 고르기, 표준 입력에 쓰기, 표준 에러 읽기.
//! 무엇을 빼는지는 어댑터가 정한다

use crate::adapter::{AgentSink, Author, RawIo};
use porchr_proto::{AgentOutput, AgentOutputKind, EventBody};
use std::ffi::OsString;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// 자식에게 줄 환경 변수, 뺀 이름, 빼는 이름이지만 `pass_env`로 넘긴 이름 (이름은 정렬)
pub struct ChildEnv {
    pub vars: Vec<(OsString, OsString)>,
    pub removed: Vec<String>,
    pub passed: Vec<String>,
}

/// 코어를 띄운 터미널 패인의 것이라 어느 에이전트에도 넘기지 않는 이름
/// - HERDR_*, ORCA_*: 넘기면 porchr 세션이 그 패인의 에이전트로 잘못 보고된다
/// - TMUX, TMUX_PANE: 코어의 자식은 tmux 패인에 있지 않다
pub fn is_pane_env(key: &str) -> bool {
    key.starts_with("HERDR_") || key.starts_with("ORCA_") || key == "TMUX" || key == "TMUX_PANE"
}

/// `from`에서 `blocked`인 이름을 뺀다. `pass_env`에 적은 이름은 빼지 않는다 (사용자 설정이 이긴다)
pub fn child_env(from: impl Iterator<Item = (OsString, OsString)>, blocked: impl Fn(&str) -> bool, pass_env: &[String]) -> ChildEnv {
    let (mut vars, mut removed, mut passed) = (vec![], vec![], vec![]);
    for (k, v) in from {
        let name = k.to_string_lossy().into_owned();
        if !blocked(&name) {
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

/// 에이전트 CLI 자신의 로그인 명령 ([`crate::adapter::AgentAdapter::login_command`])
pub struct LoginCommand {
    pub command: std::process::Command,
    /// 보이는 명령 줄 (인자를 띄어 이은 것)
    pub shown: String,
    /// 넘기지 않은 환경 변수 이름 (정렬)
    pub env_removed: Vec<String>,
}

impl LoginCommand {
    /// `bin sub… args…`를 `env`로
    pub fn new(bin: &str, sub: &[&str], args: &[String], env: ChildEnv) -> Self {
        let mut command = std::process::Command::new(bin);
        command.args(sub).args(args).env_clear().envs(env.vars);
        let shown = std::iter::once(bin).chain(sub.iter().copied()).chain(args.iter().map(String::as_str)).map(shell_word).collect::<Vec<_>>().join(" ");
        Self { command, shown, env_removed: env.removed }
    }
}

/// 셸에 그대로 붙여 넣어도 같은 낱말이 되게 (빈칸·따옴표가 든 낱말만 작은따옴표로 싼다)
pub fn shell_word(w: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./_-".contains(c);
    if !w.is_empty() && w.chars().all(plain) {
        return w.to_string();
    }
    format!("'{}'", w.replace('\'', "'\\''"))
}

/// 띄운 프로세스 그룹 (`process_group(0)`): 버려지면(시간이 지났다, 코어가 멈춰 이 일을 버렸다) 그룹째 끈다. 스스로 끝난 것을 본 뒤에는 끄지
/// 않는다
pub struct Group(Option<i32>);

impl Group {
    pub fn of(child: &tokio::process::Child) -> Self {
        Self(child.id().map(|p| p as i32))
    }

    pub fn ended(&mut self) {
        self.0 = None;
    }

    pub fn kill(&mut self) {
        if let Some(pgid) = self.0.take() {
            // SAFETY: 이 일이 process_group(0)으로 띄운 그룹 (그 id = 띄운 프로세스의 pid)에 신호만 보낸다
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// 표준 입력에 쓸 줄과 그 입력을 보낸 주체. 원본에는 쓰는 쪽([`writer_loop`])이 쓸 때 남긴다
pub type Outgoing = (String, Author);

/// 받은 줄을 표준 입력에 쓴다. 보내는 쪽이 모두 사라지면 끝나고, 표준 입력이 닫힌다 → CLI가 EOF를 보고 끝난다.
/// 원본에는 쓰기 바로 전에 남긴다 (CLI가 답하기 전이라 원본의 차례가 맞다)
pub async fn writer_loop<W: AsyncWrite + Unpin>(mut stdin: W, mut rx: mpsc::UnboundedReceiver<Outgoing>, sink: Arc<dyn AgentSink>) {
    while let Some((mut line, by)) = rx.recv().await {
        sink.raw(RawIo::In { line: &line, by: &by });
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
}

/// 표준 에러를 줄마다 원본과 `agent_output`(stderr)으로. 바이트로 읽는다 (UTF-8이 아니어도 멈추지 않는다): 원본에는 받은 그대로, 이벤트 글은
/// 고친 글에서 끝의 \r만 뺀다
pub async fn stderr_loop<R: AsyncRead + Unpin>(stderr: R, sink: Arc<dyn AgentSink>) {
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
}
