//! 띄운 claude 프로세스 하나: 보내기, 권한 답, 중단, 끝내기. 읽는 쪽은 출력을 [`AgentSink`]로 넘긴다.

use crate::normalize::{ClaudeNormalizer, Out};
use anyhow::{Context, Result};
use porchr_core::adapter::{AgentProcess, AgentSink, Answer, Author, ElicitationAnswer, Pending, RawIo};
use porchr_proto::{ElicitationAction, PermissionOptionKind};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout};
use tokio::sync::{mpsc, Notify};

/// 사용자가 이유를 쓰지 않고 거절했을 때 claude에 보내는 글. 모델이 읽으므로 `permission_resolved.sentMessage`에 남긴다 (ADR-0023)
pub const DEFAULT_DENY_MESSAGE: &str = "The user declined (porchr)";
/// 질문에 답하지 않았을 때 claude에 보내는 글 (`elicitation_resolved.sentMessage`)
pub const DECLINE_MESSAGE: &str = "The user did not answer the question (porchr)";

/// 표준 입력에 쓸 줄과 그 입력을 보낸 주체. 원본에는 쓰는 쪽([`writer_loop`])이 쓸 때 남긴다
pub type Outgoing = (String, Author);

pub struct ClaudeProcess {
    /// close_input이 비운다. 비면 표준 입력이 닫힌다
    tx: Mutex<Option<mpsc::UnboundedSender<Outgoing>>>,
    interrupt_sent: Arc<AtomicBool>,
    kill: Arc<Notify>,
    /// `/effort`·`/model` 질문을 보냈다: 뒤의 턴 끝에서 normalize.rs가 effort를 다시 묻는다 (로드맵 8b3, [`crate::normalize::SETTINGS_ASKS`])
    settings_asks: Arc<AtomicU8>,
    /// 보낸 글: normalize.rs가 되돌림과 맞댄다 (로드맵 P4-4, [`crate::normalize::SentPrompts`])
    sent: crate::normalize::SentPrompts,
}

impl ClaudeProcess {
    pub fn new(tx: mpsc::UnboundedSender<Outgoing>, interrupt_sent: Arc<AtomicBool>, kill: Arc<Notify>) -> Self {
        Self { tx: Mutex::new(Some(tx)), interrupt_sent, kill, settings_asks: Arc::new(AtomicU8::new(0)), sent: Default::default() }
    }

    /// normalize.rs와 같이 쥘 보낸 글 ([`crate::ClaudeNormalizer::with_sent_prompts`])
    pub fn with_sent_prompts(mut self, sent: crate::normalize::SentPrompts) -> Self {
        self.sent = sent;
        self
    }

    /// normalize.rs와 같이 쥘 수 ([`crate::ClaudeNormalizer::with_settings_asks`])
    pub fn with_settings_asks(mut self, asks: Arc<AtomicU8>) -> Self {
        self.settings_asks = asks;
        self
    }

    /// 다음 메시지가 쓸 effort를 묻는다 (`get_settings`, 로드맵 8b3). 답은 normalize.rs가 `session_state`로 낸다.
    /// 띄울 때 한 번, 그 뒤로는 effort가 바뀔 수 있을 때만 묻는다: 답에 병합된 설정 전부가 와서 크다(이 Mac 56KB)
    pub fn request_settings(&self) -> Result<()> {
        self.send(crate::normalize::porchr_request(crate::normalize::GET_SETTINGS), &Author::porchr())
    }

    /// 띄우자마자 `initialize`를 묻는다. 답의 슬래시 명령 목록(설명·인자 힌트·별칭)은 normalize.rs가 받는다.
    /// 첫 질문보다 먼저 표준 입력에 쓴다. claude는 질문 없이 답한다 (p1-plan 10장 ②)
    pub fn request_initialize(&self) -> Result<()> {
        let rid = format!("porchr-init-{}", uuid::Uuid::new_v4().simple());
        self.send(json!({"type": "control_request", "request_id": rid, "request": {"subtype": "initialize"}}), &Author::porchr())
    }

    /// 띄운 뒤 `at`초마다 MCP 연결 상태를 묻는다 (답은 normalize.rs가 `session_state`로 낸다). 프로세스가 끝나면 그만둔다
    pub fn spawn_mcp_status(&self, at: &[u64]) {
        let Some(weak) = self.tx.lock().unwrap().as_ref().map(|t| t.downgrade()) else { return };
        let at = at.to_vec();
        tokio::spawn(async move {
            let mut waited = 0;
            for secs in at {
                tokio::time::sleep(std::time::Duration::from_secs(secs.saturating_sub(waited))).await;
                waited = secs;
                let Some(tx) = weak.upgrade() else { return };
                let rid = format!("porchr-mcp-{}", uuid::Uuid::new_v4().simple());
                let line = json!({"type": "control_request", "request_id": rid, "request": {"subtype": "mcp_status"}}).to_string();
                if tx.send((line, Author::porchr())).is_err() {
                    return;
                }
            }
        });
    }

    /// 표준 입력에 한 줄 보낸다. 원본에는 쓰는 쪽이 표준 입력에 쓸 때 글 그대로 남긴다 (닫혀서 못 보낸 것은 남지 않는다, 검토 R8b)
    fn send(&self, msg: Value, by: &Author) -> Result<()> {
        let g = self.tx.lock().unwrap();
        let tx = g.as_ref().with_context(|| t!("claude.stdin_already_closed"))?;
        tx.send((msg.to_string(), by.clone())).ok().with_context(|| t!("claude.stdin_closed"))
    }
}

impl AgentProcess for ClaudeProcess {
    fn prompt(&self, text: &str, by: &Author) -> Result<()> {
        // 보내기 전에 둔다: 보낸 뒤에 두면 그 턴의 result를 먼저 읽을 수 있다 (검토 R1)
        if crate::normalize::changes_effort(text) {
            self.settings_asks.store(crate::normalize::SETTINGS_ASKS, Ordering::SeqCst);
        }
        // 되돌림이 보내기보다 먼저 읽힐 수 있어서 보내기 전에 기억한다
        crate::normalize::note_sent(&self.sent, text);
        self.send(json!({"type": "user", "message": {"role": "user", "content": text}}), by)
    }

    fn respond_permission(&self, pending: &Pending, answer: &Answer, by: &Author) -> Result<Option<String>> {
        let input = pending.agent_data.get("input").cloned().unwrap_or(Value::Null);
        let mut sent = None;
        let resp = match answer.option.kind {
            PermissionOptionKind::AllowOnce => json!({"behavior": "allow", "updatedInput": input}),
            // 이번 세션 동안 허용: claude가 준 제안을 세션 범위로 바꿔 돌려준다 (normalize.rs `session_only`).
            // setMode acceptEdits는 실제로 먹는 것을 확인했다 (fixtures/claude/allow_session.jsonl)
            PermissionOptionKind::AllowAlways => {
                let suggestions = pending.agent_data["suggestions"].get(&answer.option.option_id).cloned().unwrap_or(Value::Null);
                json!({"behavior": "allow", "updatedInput": input, "updatedPermissions": suggestions})
            }
            // 모르는 답 종류는 안전한 쪽(거절)으로 다룬다
            PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways | PermissionOptionKind::Unknown => {
                let message = answer.message.as_deref().unwrap_or(DEFAULT_DENY_MESSAGE);
                sent = Some(message.to_string());
                json!({"behavior": "deny", "message": message})
            }
        };
        self.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": pending.request_id, "response": resp}}), by)?;
        Ok(sent)
    }

    fn respond_elicitation(&self, pending: &Pending, answer: &ElicitationAnswer, by: &Author) -> Result<Option<String>> {
        let (resp, sent) = match answer.action {
            ElicitationAction::Accept => (crate::questions::allow_with_answers(&pending.agent_data, &answer.content), None),
            _ => (json!({"behavior": "deny", "message": DECLINE_MESSAGE}), Some(DECLINE_MESSAGE.to_string())),
        };
        self.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": pending.request_id, "response": resp}}), by)?;
        Ok(sent)
    }

    fn interrupt(&self, by: &Author) -> Result<()> {
        self.interrupt_sent.store(true, Ordering::SeqCst);
        let rid = format!("porchr-int-{}", uuid::Uuid::new_v4().simple());
        self.send(json!({"type": "control_request", "request_id": rid, "request": {"subtype": "interrupt"}}), by)
    }

    fn close_input(&self) {
        self.tx.lock().unwrap().take();
    }

    fn kill(&self) {
        self.kill.notify_one();
    }
}

/// 받은 줄을 표준 입력에 쓴다. 보내는 쪽이 모두 사라지면 끝나고, 표준 입력이 닫힌다 → claude가 EOF를 보고 끝난다.
/// 원본에는 쓰기 바로 전에 남긴다 (claude가 답하기 전이라 원본의 차례가 맞다)
pub async fn writer_loop<W: AsyncWrite + Unpin>(mut stdin: W, mut rx: mpsc::UnboundedReceiver<Outgoing>, sink: Arc<dyn AgentSink>) {
    while let Some((mut line, by)) = rx.recv().await {
        sink.raw(RawIo::In { line: &line, by: &by });
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
}

/// 받은 줄 하나: 원본에는 받은 바이트 그대로, 이벤트는 읽은 값으로 (JSON이 아니면 `{"_raw": 줄}`, UTF-8이 아니면 고친 글).
/// 빈 줄은 원본에만 남긴다
fn on_line(line: &[u8], sink: &Arc<dyn AgentSink>, weak: &mpsc::WeakUnboundedSender<Outgoing>, norm: &mut ClaudeNormalizer) {
    sink.raw(RawIo::Out(line));
    if line.iter().all(u8::is_ascii_whitespace) {
        return;
    }
    let v: Value = match std::str::from_utf8(line) {
        Ok(t) => serde_json::from_str(t).unwrap_or_else(|_| json!({ "_raw": t })),
        Err(_) => json!({ "_raw": String::from_utf8_lossy(line) }),
    };
    for out in norm.on_out(&v) {
            match out {
                Out::Event(body) => sink.event(body),
                Out::PermissionRequested(req, data) => sink.permission_requested(req, data),
                Out::ElicitationRequested(req, data) => sink.elicitation_requested(req, data),
                Out::Withdrawn(rid) => sink.request_withdrawn(&rid),
                Out::Conversation { agent_session_id, trigger } => sink.conversation(&agent_session_id, trigger.as_deref()),
                Out::UsageLimited(hit) => sink.usage_limited(hit),
                // 모르는 제어 요청: 오류로 답한다. 무엇을 물었고 무엇이라 답했는지는 normalize가 agent_output으로 낸다 (ADR-0023)
                Out::Unsupported { request_id, subtype } => {
                    let line = crate::normalize::unsupported_reply(&request_id, &subtype).to_string();
                    if let Some(tx) = weak.upgrade() {
                        let _ = tx.send((line, Author::porchr()));
                    }
                }
                Out::Request(subtype) => {
                    if let Some(tx) = weak.upgrade() {
                        let _ = tx.send((crate::normalize::porchr_request(subtype).to_string(), Author::porchr()));
                    }
                }
            }
        }
}

/// 표준 출력을 줄마다 읽는다. 바이트로 읽어서 UTF-8이 아닌 줄에도 멈추지 않는다 (멈추면 파이프가 차서 claude가 막힌다, 검토 R8).
/// 끝나면 표준 에러를 다 읽을 때까지(2초까지) 기다린 뒤 `exited`: 늦은 표준 에러 줄이 다음 실행의 머리줄 뒤로 가지 않게 (검토 R7a)
pub async fn reader_loop(
    sink: Arc<dyn AgentSink>,
    mut child: Child,
    stdout: ChildStdout,
    weak: mpsc::WeakUnboundedSender<Outgoing>,
    mut norm: ClaudeNormalizer,
    kill: Arc<Notify>,
    stderr_done: tokio::task::JoinHandle<()>,
) {
    let mut rd = BufReader::new(stdout);
    // read_until은 select에서 끊겨도 읽은 것을 buf에 둔다: 줄을 다 다룬 뒤에만 비운다
    let mut buf = Vec::new();
    loop {
        let r = tokio::select! {
            r = rd.read_until(b'\n', &mut buf) => r,
            _ = kill.notified() => {
                let _ = child.start_kill();
                continue;
            }
        };
        match r {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                porchr_core::plog!("{}", t!("claude.stdout_read_error", error = e));
                break;
            }
        }
        on_line(buf.strip_suffix(b"\n").unwrap_or(&buf), &sink, &weak, &mut norm);
        buf.clear();
    }
    if !buf.is_empty() {
        on_line(&buf, &sink, &weak, &mut norm);
    }
    let status = child.wait().await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_done).await;
    // 도는 백그라운드 작업도 프로세스와 같이 없어진다 (로드맵 8b3)
    for out in norm.on_exit() {
        if let Out::Event(body) = out {
            sink.event(body);
        }
    }
    sink.exited(status.ok().and_then(|s| s.code()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_core::adapter::RawIo;
    use porchr_proto::{ElicitationRequest, EventBody, PermissionRequest};
    use tokio::io::AsyncBufReadExt;

    /// 원본 입력 줄만 모은다
    #[derive(Default)]
    struct Rec(Mutex<Vec<String>>);
    impl Rec {
        fn lines(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }
    impl AgentSink for Rec {
        fn raw(&self, io: RawIo<'_>) {
            if let RawIo::In { line, by } = io {
                self.0.lock().unwrap().push(format!("{:?} {:?} {line}", by.by, by.client));
            }
        }
        fn event(&self, _: EventBody) {}
        fn permission_requested(&self, _: PermissionRequest, _: Value) {}
        fn elicitation_requested(&self, _: ElicitationRequest, _: Value) {}
        fn request_withdrawn(&self, _: &str) {}
        fn exited(&self, _: Option<i32>) {}
    }

    /// `/effort`·`/model` 질문을 보내면 다시 물을 턴 끝 수를 채운다 (normalize.rs가 쓴다, 로드맵 8b3)
    #[test]
    fn effort_commands_fill_the_settings_asks() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let asks = Arc::new(AtomicU8::new(0));
        let p = ClaudeProcess::new(tx, Arc::new(AtomicBool::new(false)), Arc::new(Notify::new())).with_settings_asks(asks.clone());
        p.prompt("README 요약해줘", &Author::user(None)).unwrap();
        assert_eq!(asks.load(Ordering::SeqCst), 0);
        p.prompt("/effort medium", &Author::user(None)).unwrap();
        assert_eq!(asks.load(Ordering::SeqCst), crate::normalize::SETTINGS_ASKS);
    }

    /// 검토 R8b: 입력 줄은 표준 입력에 쓸 때 원본에 남긴다. 표준 입력이 닫힌 뒤 보내려 한 것은 남기지 않는다
    #[tokio::test]
    async fn input_lines_are_recorded_when_written_to_stdin() {
        let sink = Arc::new(Rec::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let p = ClaudeProcess::new(tx, Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
        p.prompt("하나", &Author::user(Some("porchr-ui".into()))).unwrap();
        assert!(sink.lines().is_empty(), "아직 표준 입력에 쓰지 않았다");
        let (w, r) = tokio::io::duplex(1 << 16);
        let writer = tokio::spawn(writer_loop(w, rx, sink.clone()));
        let mut r = tokio::io::BufReader::new(r).lines();
        let sent = r.next_line().await.unwrap().unwrap();
        assert_eq!(sink.lines(), [format!("User Some(\"porchr-ui\") {sent}")], "쓴 줄 그대로, 보낸 주체와 같이");
        p.close_input();
        writer.await.unwrap();
        assert!(p.prompt("둘", &Author::user(None)).is_err());
        assert_eq!(sink.lines().len(), 1, "닫힌 뒤에는 남기지 않는다");
    }
}
