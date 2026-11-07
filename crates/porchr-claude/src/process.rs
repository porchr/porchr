//! 띄운 claude 프로세스 하나: 보내기, 권한 답, 중단, 끝내기. 읽는 쪽은 출력을 [`AgentSink`]로 넘긴다.

use crate::normalize::{ClaudeNormalizer, Out};
use anyhow::{Context, Result};
use porchr_core::adapter::{AgentProcess, AgentSink, Answer, Author, ElicitationAnswer, Pending, RawIo};
use porchr_proto::{ElicitationAction, PermissionOptionKind};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, Notify};

/// 사용자가 이유를 쓰지 않고 거절했을 때 claude에 보내는 글. 모델이 읽으므로 `permission_resolved.sentMessage`에 남긴다 (ADR-0023)
pub const DEFAULT_DENY_MESSAGE: &str = "사용자가 거절했다 (porchr)";
/// 질문에 답하지 않았을 때 claude에 보내는 글 (`elicitation_resolved.sentMessage`)
pub const DECLINE_MESSAGE: &str = "사용자가 질문에 답하지 않았다 (porchr)";

pub struct ClaudeProcess {
    /// close_input이 비운다. 비면 표준 입력이 닫힌다
    tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
    sink: Arc<dyn AgentSink>,
    interrupt_sent: Arc<AtomicBool>,
    kill: Arc<Notify>,
}

impl ClaudeProcess {
    pub fn new(tx: mpsc::UnboundedSender<String>, sink: Arc<dyn AgentSink>, interrupt_sent: Arc<AtomicBool>, kill: Arc<Notify>) -> Self {
        Self { tx: Mutex::new(Some(tx)), sink, interrupt_sent, kill }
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
        let sink = self.sink.clone();
        let at = at.to_vec();
        tokio::spawn(async move {
            let mut waited = 0;
            for secs in at {
                tokio::time::sleep(std::time::Duration::from_secs(secs.saturating_sub(waited))).await;
                waited = secs;
                let Some(tx) = weak.upgrade() else { return };
                let rid = format!("porchr-mcp-{}", uuid::Uuid::new_v4().simple());
                let line = json!({"type": "control_request", "request_id": rid, "request": {"subtype": "mcp_status"}}).to_string();
                sink.raw(RawIo::In { line: &line, by: &Author::porchr() });
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
    }

    /// 표준 입력에 한 줄 쓴다. 원본에는 쓰는 글 그대로 남긴다
    fn send(&self, msg: Value, by: &Author) -> Result<()> {
        let line = msg.to_string();
        self.sink.raw(RawIo::In { line: &line, by });
        let g = self.tx.lock().unwrap();
        let tx = g.as_ref().context("표준 입력이 이미 닫혔다")?;
        tx.send(line).ok().context("에이전트 표준 입력이 닫혔다")
    }
}

impl AgentProcess for ClaudeProcess {
    fn prompt(&self, text: &str, by: &Author) -> Result<()> {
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

/// 받은 줄을 표준 입력에 쓴다. 보내는 쪽이 모두 사라지면 끝나고, 표준 입력이 닫힌다 → claude가 EOF를 보고 끝난다
pub async fn writer_loop(mut stdin: ChildStdin, mut rx: mpsc::UnboundedReceiver<String>) {
    while let Some(mut line) = rx.recv().await {
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
}

pub async fn reader_loop(
    sink: Arc<dyn AgentSink>,
    mut child: Child,
    stdout: ChildStdout,
    weak: mpsc::WeakUnboundedSender<String>,
    mut norm: ClaudeNormalizer,
    kill: Arc<Notify>,
) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        let line = tokio::select! {
            r = lines.next_line() => r,
            _ = kill.notified() => {
                let _ = child.start_kill();
                continue;
            }
        };
        let line = match line {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(e) => {
                porchr_core::plog!("claude stdout 읽기 오류: {e}");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        // 원본에는 받은 줄 그대로, 이벤트는 읽은 값으로 (JSON이 아니면 `{"_raw": 줄}`, 원본도 같은 모양)
        sink.raw(RawIo::Out(&line));
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|_| json!({ "_raw": line }));
        for out in norm.on_out(&v) {
            match out {
                Out::Event(body) => sink.event(body),
                Out::PermissionRequested(req, data) => sink.permission_requested(req, data),
                Out::ElicitationRequested(req, data) => sink.elicitation_requested(req, data),
                Out::Withdrawn(rid) => sink.request_withdrawn(&rid),
                // 모르는 제어 요청: 오류로 답한다. 무엇을 물었고 무엇이라 답했는지는 normalize가 agent_output으로 낸다 (ADR-0023)
                Out::Unsupported { request_id, subtype } => {
                    let line = crate::normalize::unsupported_reply(&request_id, &subtype).to_string();
                    sink.raw(RawIo::In { line: &line, by: &Author::porchr() });
                    if let Some(tx) = weak.upgrade() {
                        let _ = tx.send(line);
                    }
                }
            }
        }
    }
    let status = child.wait().await;
    sink.exited(status.ok().and_then(|s| s.code()));
}
