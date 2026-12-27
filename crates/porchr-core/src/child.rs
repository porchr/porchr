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
