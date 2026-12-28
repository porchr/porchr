//! 에이전트 CLI를 자식 프로세스로 띄우는 어댑터들이 같이 쓰는 것: 넘길 환경 변수 고르기, 표준 입력에 쓰기, 표준 에러 읽기.
//! 무엇을 빼는지는 어댑터가 정한다

use crate::adapter::{AgentSink, Author, RawIo};
use anyhow::{Context, Result};
use porchr_proto::{AgentOutput, AgentOutputKind, EventBody};
use std::ffi::OsString;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout};
use tokio::sync::{mpsc, Notify};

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
/// 표준 입출력으로 줄마다 주고받는 에이전트와의 대화 (상태 기계). 프로세스를 모른다: 받은 줄과 porchr의 명령을 읽는 쪽 작업 하나가 차례로 넘긴다.
/// 보낼 줄은 [`start`]가 준 쪽에 쓴다
pub trait Talk: Send + 'static {
    /// porchr의 명령 (질문, 답, 멈추기 …)
    type Command: Send + 'static;

    /// 받은 줄 하나 (끝의 `\n`은 뺐다, 빈 줄도 온다). 원본에 남기는 것도 여기서
    fn line(&mut self, line: &[u8]);

    fn command(&mut self, command: Self::Command);

    /// 표준 입력을 닫는다: 쓰는 쪽을 버린다
    fn close(&mut self);

    /// 그만둔다: 프로세스를 끝낸다
    fn failed(&self) -> bool;

    /// 다음에 [`Self::wake`]를 부를 때
    fn wake_at(&self) -> Option<Instant> {
        None
    }

    fn wake(&mut self, now: Instant) {
        let _ = now;
    }

    /// 출력이 끝났다 (프로세스가 끝나는 중이다)
    fn ended(&mut self) {}
}

/// 띄운 프로세스를 부리는 손잡이: 명령을 읽는 쪽에 넘긴다
pub struct Handle<C> {
    /// [`Self::close`]가 비운다
    tx: Mutex<Option<mpsc::UnboundedSender<C>>>,
    kill: Arc<Notify>,
}

impl<C> Handle<C> {
    /// 넘겼으면 참. 입력을 닫았거나 프로세스가 끝났으면 거짓
    pub fn send(&self, command: C) -> bool {
        self.tx.lock().unwrap().as_ref().is_some_and(|tx| tx.send(command).is_ok())
    }

    pub fn close(&self) {
        self.tx.lock().unwrap().take();
    }

    pub fn kill(&self) {
        self.kill.notify_one();
    }
}

/// `command`를 띄우고 대화를 시작한다: `launched`는 읽기를 시작하기 전에 부른다 (띄운 기록이 에이전트의 첫 출력보다 앞에 온다), `talk`는 보낼 줄을
/// 쓰는 쪽을 받아 대화를 만든다. 끝나면 sink에 `exited`. 띄운 프로세스의 pid도
pub fn start<T: Talk>(
    mut command: tokio::process::Command,
    sink: Arc<dyn AgentSink>,
    launched: impl FnOnce(),
    talk: impl FnOnce(mpsc::UnboundedSender<Outgoing>) -> T,
) -> Result<(Handle<T::Command>, Option<u32>)> {
    let bin = command.as_std().get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 코어를 띄운 터미널의 Ctrl+C가 자식에게 바로 가지 않게 따로 프로세스 그룹을 준다
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| t!("child.spawn_failed", bin = bin).into_owned())?;
    let pid = child.id();
    launched();
    let no_pipe = |name: &str| t!("child.no_pipe", name = name).into_owned();
    let stdin = child.stdin.take().with_context(|| no_pipe("stdin"))?;
    let stdout = child.stdout.take().with_context(|| no_pipe("stdout"))?;
    let stderr = child.stderr.take().with_context(|| no_pipe("stderr"))?;
    let (out, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(writer_loop(stdin, out_rx, sink.clone()));
    let stderr_done = tokio::spawn(stderr_loop(stderr, sink.clone()));
    let (tx, commands) = mpsc::unbounded_channel();
    let kill = Arc::new(Notify::new());
    tokio::spawn(run(child, stdout, talk(out), commands, kill.clone(), stderr_done, sink));
    Ok((Handle { tx: Mutex::new(Some(tx)), kill }, pid))
}

/// 읽는 쪽: 받은 줄과 porchr의 명령을 대화에 차례로 넘긴다. 바이트로 읽어서 UTF-8이 아닌 줄에도 멈추지 않는다.
/// 끝나면 표준 에러를 다 읽을 때까지(2초까지) 기다린 뒤 `exited`
async fn run<T: Talk>(
    mut child: Child,
    stdout: ChildStdout,
    mut talk: T,
    commands: mpsc::UnboundedReceiver<T::Command>,
    kill: Arc<Notify>,
    stderr_done: tokio::task::JoinHandle<()>,
    sink: Arc<dyn AgentSink>,
) {
    let mut rd = BufReader::new(stdout);
    // read_until은 select에서 끊겨도 읽은 것을 buf에 둔다: 줄을 다 다룬 뒤에만 비운다
    let mut buf = Vec::new();
    // 보내는 쪽이 사라지면(Handle::close) 비운다
    let mut commands = Some(commands);
    let mut stopped = false;
    loop {
        if talk.failed() && !stopped {
            stopped = true;
            kill_group(&mut child);
        }
        let wake_at = talk.wake_at();
        let got = tokio::select! {
            got = rd.read_until(b'\n', &mut buf) => got,
            c = async { commands.as_mut().unwrap().recv().await }, if commands.is_some() => {
                match c {
                    Some(c) => talk.command(c),
                    None => {
                        commands = None;
                        talk.close();
                    }
                }
                continue;
            }
            _ = async { tokio::time::sleep_until(wake_at.unwrap().into()).await }, if wake_at.is_some() => {
                talk.wake(Instant::now());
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
                crate::plog!("{}", t!("child.stdout_read_error", error = e));
                break;
            }
        }
        talk.line(buf.strip_suffix(b"\n").unwrap_or(&buf));
        buf.clear();
    }
    if !buf.is_empty() {
        talk.line(&buf);
    }
    talk.ended();
    // 기다리던 제어 요청은 대화와 같이 버린다: 기다리는 쪽에는 "답 없음"
    drop(talk);
    drop(commands);
    let status = child.wait().await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_done).await;
    sink.exited(status.ok().and_then(|s| s.code()));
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

