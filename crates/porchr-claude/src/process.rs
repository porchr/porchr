//! 띄운 claude 프로세스 하나: 보내기, 권한 답, 중단, 끝내기. 읽는 쪽은 출력을 [`AgentSink`]로 넘긴다.

use crate::normalize::{ClaudeNormalizer, Out};
use anyhow::{Context, Result};
use porchr_core::adapter::{
    answered, AgentProcess, AgentSink, Answer, Author, ControlAnswer, ControlError, ControlReply, ControlRequest, ControlResult, ElicitationAnswer, Pending,
    RawIo,
};
use porchr_proto::{ElicitationAction, EventBody, PermissionOptionKind};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout};
use tokio::sync::{mpsc, Notify};

/// 사용자가 이유를 쓰지 않고 거절했을 때 claude에 보내는 글. 모델이 읽으므로 `permission_resolved.sentMessage`에 남긴다
pub const DEFAULT_DENY_MESSAGE: &str = "The user declined (porchr)";
/// 질문에 답하지 않았을 때 claude에 보내는 글 (`elicitation_resolved.sentMessage`)
pub const DECLINE_MESSAGE: &str = "The user did not answer the question (porchr)";

/// 표준 입력에 쓸 줄과 그 입력을 보낸 주체. 원본에는 쓰는 쪽([`writer_loop`])이 쓸 때 남긴다
pub type Outgoing = (String, Author);

/// 답을 기다리는 제어 요청: 요청 id → 무슨 요청이었나와 채울 곳. 읽는 쪽이 그 id의 `control_response`를 받으면 채우고,
/// 프로세스가 끝나면 남은 것을 모두 "답 없음"으로 채운다
pub type Waiters = Arc<Mutex<HashMap<String, Waiter>>>;

pub struct Waiter {
    kind: ControlKind,
    tx: tokio::sync::oneshot::Sender<ControlResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlKind {
    FileSuggestions,
    SetPermissionMode,
    GenerateTitle,
    RenameSession,
    ExportConversation,
    Usage,
    Rewind,
    SetModel,
    SetEffort,
    Settings,
}

/// 질문의 stream-json `message.content`: 그림이 없으면 글(문자열), 있으면 [글 블록, base64 `image` 블록 …] (빈 글이면 글 블록 없이)
fn user_content(text: &str, images: &[porchr_proto::rpc::PromptImage]) -> Value {
    if images.is_empty() {
        return Value::String(text.to_string());
    }
    let text_block = (!text.is_empty()).then(|| json!({"type": "text", "text": text}));
    let image_blocks = images.iter().map(|i| json!({"type": "image", "source": {"type": "base64", "media_type": i.mime_type, "data": i.data}}));
    Value::Array(text_block.into_iter().chain(image_blocks).collect())
}

/// 제어 요청 → Claude Code의 요청 (subtype, 칸). 되감기는 대상 uuid를 [`ClaudeProcess::control`]이 채운다
fn claude_request(req: &ControlRequest) -> (ControlKind, &'static str, Value) {
    use crate::normalize::{
        APPLY_FLAG_SETTINGS, EXPORT_CONVERSATION, FILE_SUGGESTIONS, GENERATE_SESSION_TITLE, GET_SETTINGS, GET_USAGE, RENAME_SESSION, REWIND_CONVERSATION,
        SET_MODEL, SET_PERMISSION_MODE,
    };
    match req {
        ControlRequest::FileSuggestions { query } => (ControlKind::FileSuggestions, FILE_SUGGESTIONS, json!({"query": query})),
        ControlRequest::SetPermissionMode { mode } => (ControlKind::SetPermissionMode, SET_PERMISSION_MODE, json!({"mode": mode})),
        // persist: Claude Code 기록(jsonl)에도 `ai-title`로 남긴다 (Claude Code 터미널이 스스로 제목을 만들 때처럼)
        ControlRequest::GenerateTitle { description } => (ControlKind::GenerateTitle, GENERATE_SESSION_TITLE, json!({"description": description, "persist": true})),
        ControlRequest::RenameSession { title } => (ControlKind::RenameSession, RENAME_SESSION, json!({"title": title})),
        // 인자 없음 (2.1.325)
        ControlRequest::ExportConversation => (ControlKind::ExportConversation, EXPORT_CONVERSATION, json!({})),
        // 한도 값만 (사용량 미터처럼 쓰는 쪽을 위한 갈래, 2.1.327 설명)
        ControlRequest::Usage => (ControlKind::Usage, GET_USAGE, json!({"skip_behaviors": true})),
        ControlRequest::RewindPrompt { .. } => (ControlKind::Rewind, REWIND_CONVERSATION, json!({})),
        ControlRequest::SetModel { model } => (ControlKind::SetModel, SET_MODEL, json!({"model": model})),
        // flag 층의 effort만 (다른 설정은 보내지 않는다)
        ControlRequest::SetEffort { effort } => (ControlKind::SetEffort, APPLY_FLAG_SETTINGS, json!({"settings": {"effortLevel": effort}})),
        ControlRequest::Settings => (ControlKind::Settings, GET_SETTINGS, json!({})),
    }
}

/// `control_response` 한 줄을 그 요청의 답으로. 성공이면 `response.response`, 오류면 `response.error`·`error_code`
fn control_reply(kind: ControlKind, v: &Value) -> ControlResult {
    let r = &v["response"];
    if r["subtype"].as_str() != Some("success") {
        let message = r["error"].as_str().map(String::from).unwrap_or_else(|| r.to_string());
        return Err(ControlError::Refused { message, code: r["error_code"].as_str().map(String::from) });
    }
    let body = &r["response"];
    Ok(match kind {
        ControlKind::FileSuggestions => ControlReply::FileSuggestions {
            paths: body["suggestions"].as_array().into_iter().flatten().filter_map(|s| s["path"].as_str()).map(String::from).collect(),
            // 후보의 기준 폴더: Claude Code는 에이전트 셸의 지금 폴더를 싣는다 (세션을 띄운 폴더와 다를 수 있다, 2.1.326 [조사])
            cwd: body["cwd"].as_str().filter(|c| !c.is_empty()).map(String::from),
        },
        ControlKind::SetPermissionMode => ControlReply::PermissionMode(body["mode"].as_str().unwrap_or_default().to_string()),
        ControlKind::GenerateTitle => ControlReply::Title(body["title"].as_str().map(String::from)),
        ControlKind::RenameSession => ControlReply::Renamed,
        ControlKind::ExportConversation => ControlReply::Conversation {
            text: body["text"].as_str().map(String::from),
            default_filename: body["default_filename"].as_str().map(String::from),
        },
        ControlKind::Usage => ControlReply::Usage(crate::normalize::usage_answer(body)),
        // 되감지 못했다는 답도 성공 답으로 온다 (`rewound: false`, `error`·`reason`): 거절로
        ControlKind::Rewind if body["rewound"].as_bool() != Some(true) => {
            let message = body["error"].as_str().or(body["reason"].as_str()).map(String::from).unwrap_or_else(|| body.to_string());
            return Err(ControlError::Refused { message, code: body["reason"].as_str().map(String::from) });
        }
        ControlKind::Rewind => ControlReply::Rewound { text: body["prefillText"].as_str().map(String::from) },
        // 답: 모델 목록의 값을 푼 id
        ControlKind::SetModel => ControlReply::Model(body["model"].as_str().map(String::from)),
        // 답에 칸이 없다 (모르는 단계도 성공으로 답한다)
        ControlKind::SetEffort => ControlReply::Effort,
        ControlKind::Settings => ControlReply::Settings {
            model: body["applied"]["model"].as_str().map(String::from),
            effort: crate::normalize::reported_effort(&body["applied"]),
        },
    })
}

/// 되감을 대상을 모른다: 그 글이 이 프로세스에 마지막으로 보낸 글이 아니거나 아직 되돌림을 보지 못했다 (로컬 명령은 되돌림이 없다)
pub const NO_REWIND_TARGET: &str = "porchr_no_rewind_target";

/// 이 줄이 기다리는 제어 요청의 답이면 그 요청을 꺼낸다
fn take_waiter(waiters: &Waiters, v: &Value) -> Option<Waiter> {
    if v["type"].as_str() != Some("control_response") {
        return None;
    }
    let rid = v["response"]["request_id"].as_str()?;
    waiters.lock().unwrap().remove(rid)
}

/// 프로세스가 끝났다: 기다리던 것을 모두 "답 없음"으로
pub fn fail_waiters(waiters: &Waiters) {
    for (_, w) in waiters.lock().unwrap().drain() {
        let _ = w.tx.send(Err(ControlError::NoAnswer));
    }
}

pub struct ClaudeProcess {
    /// close_input이 비운다. 비면 표준 입력이 닫힌다
    tx: Mutex<Option<mpsc::UnboundedSender<Outgoing>>>,
    interrupt_sent: Arc<AtomicBool>,
    kill: Arc<Notify>,
    /// `/effort`·`/model` 질문을 보냈다: 뒤의 턴 끝에서 normalize.rs가 effort를 다시 묻는다 ([`crate::normalize::SETTINGS_ASKS`])
    settings_asks: Arc<AtomicU8>,
    /// 보낸 글: normalize.rs가 되돌림과 맞댄다 ([`crate::normalize::SentPrompts`])
    sent: crate::normalize::SentPrompts,
    /// 답을 기다리는 제어 요청 (읽는 쪽과 같이 쥔다)
    waiters: Waiters,
}

impl ClaudeProcess {
    pub fn new(tx: mpsc::UnboundedSender<Outgoing>, interrupt_sent: Arc<AtomicBool>, kill: Arc<Notify>) -> Self {
        Self { tx: Mutex::new(Some(tx)), interrupt_sent, kill, settings_asks: Arc::new(AtomicU8::new(0)), sent: Default::default(), waiters: Default::default() }
    }

    /// 읽는 쪽([`reader_loop`])과 같이 쥘 기다리는 제어 요청
    pub fn with_waiters(mut self, waiters: Waiters) -> Self {
        self.waiters = waiters;
        self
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

    /// 다음 메시지가 쓸 effort를 묻는다 (`get_settings`). 답은 normalize.rs가 `session_state`로 낸다.
    /// 띄울 때 한 번, 그 뒤로는 effort가 바뀔 수 있을 때만 묻는다: 답에 병합된 설정 전부가 와서 크다(이 Mac 56KB)
    pub fn request_settings(&self) -> Result<()> {
        self.send(crate::normalize::porchr_request(crate::normalize::GET_SETTINGS), &Author::porchr())
    }

    /// 문맥 창 크기를 묻는다 (`get_context_usage` `summary`). 답은 normalize.rs가 받아 첫 답부터 문맥 사용량을 낸다
    pub fn request_context_usage(&self) -> Result<()> {
        self.send(crate::normalize::porchr_request(crate::normalize::GET_CONTEXT_USAGE), &Author::porchr())
    }

    /// 띄우자마자 `initialize`를 묻는다. 답의 슬래시 명령 목록(설명·인자 힌트·별칭)은 normalize.rs가 받는다.
    /// 첫 질문보다 먼저 표준 입력에 쓴다. claude는 질문 없이 답한다 (실제 claude로 확인했다)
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

    /// 표준 입력에 한 줄 보낸다. 원본에는 쓰는 쪽이 표준 입력에 쓸 때 글 그대로 남긴다 (닫혀서 못 보낸 것은 남지 않는다)
    fn send(&self, msg: Value, by: &Author) -> Result<()> {
        let g = self.tx.lock().unwrap();
        let tx = g.as_ref().with_context(|| t!("claude.stdin_already_closed"))?;
        tx.send((msg.to_string(), by.clone())).ok().with_context(|| t!("claude.stdin_closed"))
    }
}

impl AgentProcess for ClaudeProcess {
    fn prompt(&self, text: &str, by: &Author) -> Result<()> {
        self.prompt_with_images(text, &[], by)
    }

    /// 그림이 없으면 내용은 글 그대로(문자열). 있으면 [글 블록, base64 `image` 블록 …] 배열: 글 먼저, 그다음 붙인 차례대로 (Claude Code
    /// 터미널이 보내는 차례와 같다). 그림 data는 받은 base64 그대로, 글 안의 `[Image #1]`도 그대로. 빈 글이면 글 블록을 넣지 않는다
    /// (API가 빈 글 블록을 받지 않는다)
    fn prompt_with_images(&self, text: &str, images: &[porchr_proto::rpc::PromptImage], by: &Author) -> Result<()> {
        // 보내기 전에 둔다: 보낸 뒤에 두면 그 턴의 result를 먼저 읽을 수 있다
        if crate::normalize::changes_effort(text) {
            self.settings_asks.store(crate::normalize::SETTINGS_ASKS, Ordering::SeqCst);
        }
        let content = user_content(text, images);
        // 되돌림이 보내기보다 먼저 읽힐 수 있어서 보내기 전에 기억한다
        crate::normalize::note_sent_content(&self.sent, &content);
        self.send(json!({"type": "user", "message": {"role": "user", "content": content}}), by)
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

    fn control(&self, req: ControlRequest, by: &Author) -> ControlAnswer {
        let (kind, subtype, mut fields) = claude_request(&req);
        // 되감기 (porchr#27): 대상은 그 글의 되돌림 uuid. 모르면 보내지 않는다 (앞 글을 되감지 않게)
        if let ControlRequest::RewindPrompt { text } = &req {
            match crate::normalize::take_rewind_target(&self.sent, text) {
                Some(uuid) => fields = json!({"target_message_uuid": uuid}),
                None => return answered(Err(ControlError::Refused { message: t!("claude.rewind_no_target").into_owned(), code: Some(NO_REWIND_TARGET.into()) })),
            }
        }
        let (rid, line) = crate::normalize::porchr_request_with(subtype, fields);
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut w = self.waiters.lock().unwrap();
            // 기다리기를 그만둔 것(코어가 제때 받지 못하고 놓았다)은 답이 오기 전에 치운다
            w.retain(|_, x| !x.tx.is_closed());
            // 보내기 전에 둔다: 보낸 뒤에 두면 답을 먼저 읽을 수 있다
            w.insert(rid.clone(), Waiter { kind, tx });
        }
        if self.send(line, by).is_err() {
            self.waiters.lock().unwrap().remove(&rid);
            return answered(Err(ControlError::NoAnswer));
        }
        rx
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

/// 이 어댑터가 띄운 살아 있는 claude의 pid (porchr 밖에서 열린 대화를 볼 때 뺀다). 프로세스가 끝나면 읽는 쪽이 지운다
pub type Children = Arc<Mutex<std::collections::HashSet<u32>>>;

/// 읽는 쪽이 쥐는 것: 넘길 곳, 표준 입력(약한 핸들: 그래야 close_input으로 닫힌다), 변환, 답을 기다리는 제어 요청, 끝나면 지울 자식 pid
pub struct Reader {
    pub sink: Arc<dyn AgentSink>,
    pub weak: mpsc::WeakUnboundedSender<Outgoing>,
    pub norm: ClaudeNormalizer,
    pub waiters: Waiters,
    pub child: Option<(Children, u32)>,
}

impl Reader {
    /// 받은 줄 하나: 원본에는 받은 바이트 그대로, 이벤트는 읽은 값으로 (JSON이 아니면 `{"_raw": 줄}`, UTF-8이 아니면 고친 글).
    /// 빈 줄은 원본에만 남긴다
    fn line(&mut self, line: &[u8]) {
        self.sink.raw(RawIo::Out(line));
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let v: Value = match std::str::from_utf8(line) {
            Ok(t) => serde_json::from_str(t).unwrap_or_else(|_| json!({ "_raw": t })),
            Err(_) => json!({ "_raw": String::from_utf8_lossy(line) }),
        };
        // 턴 끝: 모델마다의 토큰을 CLI가 준 차례로 (porchr#28). 읽은 값은 그 차례를 잃는다
        if v.get("type").and_then(Value::as_str) == Some("result") {
            if let Ok(t) = std::str::from_utf8(line) {
                self.norm.result_line(t);
            }
        }
        // 코어가 기다리는 제어 요청의 답: 다른 줄과 같이 원본에 남기고 normalize에도 넘긴 뒤 채운다
        let waiting = take_waiter(&self.waiters, &v).map(|w| (control_reply(w.kind, &v), w.tx));
        // 권한 모드가 바뀌었다: CLI의 `status` 줄은 답 뒤에 온다. 답을 채우기 전에 머리줄을 고친다 (같은 모드의 `status`는 다시 내지 않는다)
        if let Some((Ok(ControlReply::PermissionMode(mode)), _)) = &waiting {
            if let Some(p) = self.norm.mode_changed(mode) {
                self.sink.event(EventBody::SessionState(p));
            }
        }
        self.value(&v);
        if let Some((result, tx)) = waiting {
            let _ = tx.send(result);
        }
    }

    fn value(&mut self, v: &Value) {
        let (sink, weak) = (&self.sink, &self.weak);
        for out in self.norm.on_out(v) {
            match out {
                Out::Event(body) => sink.event(body),
                Out::PermissionRequested(req, data) => sink.permission_requested(req, data),
                Out::ElicitationRequested(req, data) => sink.elicitation_requested(req, data),
                Out::Withdrawn(rid) => sink.request_withdrawn(&rid),
                Out::Conversation { agent_session_id, trigger } => sink.conversation(&agent_session_id, trigger.as_deref()),
                Out::UsageLimited(hit) => sink.usage_limited(hit),
                Out::TitleChanged(title) => sink.agent_title_changed(&title),
                Out::TurnProgress(chars) => sink.turn_progress(chars),
                Out::SettingsReported { model, effort } => sink.settings_reported(model.as_deref(), effort.as_ref().map(|e| e.as_deref())),
                // 모르는 제어 요청: 오류로 답한다. 무엇을 물었고 무엇이라 답했는지는 normalize가 agent_output으로 낸다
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
}

/// 표준 출력을 줄마다 읽는다. 바이트로 읽어서 UTF-8이 아닌 줄에도 멈추지 않는다 (멈추면 파이프가 차서 claude가 막힌다).
/// 끝나면 표준 에러를 다 읽을 때까지(2초까지) 기다린 뒤 `exited`: 늦은 표준 에러 줄이 다음 실행의 머리줄 뒤로 가지 않게
pub async fn reader_loop(mut child: Child, stdout: ChildStdout, kill: Arc<Notify>, stderr_done: tokio::task::JoinHandle<()>, mut r: Reader) {
    let mut rd = BufReader::new(stdout);
    // read_until은 select에서 끊겨도 읽은 것을 buf에 둔다: 줄을 다 다룬 뒤에만 비운다
    let mut buf = Vec::new();
    loop {
        let got = tokio::select! {
            got = rd.read_until(b'\n', &mut buf) => got,
            _ = kill.notified() => {
                let _ = child.start_kill();
                continue;
            }
        };
        match got {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                porchr_core::plog!("{}", t!("claude.stdout_read_error", error = e));
                break;
            }
        }
        r.line(buf.strip_suffix(b"\n").unwrap_or(&buf));
        buf.clear();
    }
    if !buf.is_empty() {
        r.line(&buf);
    }
    // 답이 더 오지 않는다
    fail_waiters(&r.waiters);
    let status = child.wait().await;
    if let Some((children, pid)) = &r.child {
        children.lock().unwrap().remove(pid);
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_done).await;
    // 도는 백그라운드 작업도 프로세스와 같이 없어진다
    for out in r.norm.on_exit() {
        if let Out::Event(body) = out {
            r.sink.event(body);
        }
    }
    r.sink.exited(status.ok().and_then(|s| s.code()));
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

    /// agent spec 제어 요청의 모양과 답 (Claude Code 2.1.334 실제 답 모양): set_model은 푼 id, apply_flag_settings는 칸 없는 성공,
    /// get_settings는 `applied`의 모델·effort (null이면 effort를 받지 않는 모델), 모르는 모델은 CLI의 글 그대로 거절
    #[test]
    fn spec_control_requests_and_replies() {
        let req = |r: ControlRequest| {
            let (kind, subtype, fields) = claude_request(&r);
            (kind, subtype, fields)
        };
        assert_eq!(req(ControlRequest::SetModel { model: "sonnet".into() }), (ControlKind::SetModel, "set_model", json!({"model": "sonnet"})));
        assert_eq!(req(ControlRequest::SetEffort { effort: "low".into() }), (ControlKind::SetEffort, "apply_flag_settings", json!({"settings": {"effortLevel": "low"}})));
        assert_eq!(req(ControlRequest::Settings), (ControlKind::Settings, "get_settings", json!({})));
        let ok = |body: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r", "response": body}});
        assert_eq!(control_reply(ControlKind::SetModel, &ok(json!({"model": "claude-sonnet-5-5"}))), Ok(ControlReply::Model(Some("claude-sonnet-5-5".into()))));
        let no_body = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r"}});
        assert_eq!(control_reply(ControlKind::SetEffort, &no_body), Ok(ControlReply::Effort));
        let applied = |a: Value| ok(json!({"effective": {}, "sources": [], "applied": a}));
        assert_eq!(
            control_reply(ControlKind::Settings, &applied(json!({"model": "claude-haiku-4-5-20251001", "effort": null}))),
            Ok(ControlReply::Settings { model: Some("claude-haiku-4-5-20251001".into()), effort: Some(None) })
        );
        assert_eq!(control_reply(ControlKind::Settings, &applied(json!({"model": "m"}))), Ok(ControlReply::Settings { model: Some("m".into()), effort: None }), "칸이 없으면 모른다");
        let refused = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "r", "error": "Model 'x' not found", "error_code": "not_found", "model": "claude-haiku-5-5"}});
        assert_eq!(control_reply(ControlKind::SetModel, &refused), Err(ControlError::Refused { message: "Model 'x' not found".into(), code: Some("not_found".into()) }));
    }

    /// `/effort`·`/model` 질문을 보내면 다시 물을 턴 끝 수를 채운다 (normalize.rs가 쓴다)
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

    /// 그림을 붙인 질문 (porchr#30): [글 블록, base64 image 블록 …], 글 먼저 그다음 붙인 차례, data는 받은 그대로. 그림이 없으면 글
    /// 그대로(문자열), 빈 글이면 글 블록 없이. 보낸 내용은 되돌림과 맞대려고 기억한다
    #[test]
    fn a_prompt_with_images_sends_the_text_then_base64_image_blocks() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let p = ClaudeProcess::new(tx, Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
        let img = |data: &str, mime: &str| porchr_proto::rpc::PromptImage { data: data.into(), mime_type: mime.into(), name: Some("이름은 보내지 않는다".into()) };
        let images = [img("iVBORw0KGgo=", "image/png"), img("R0lGODlh", "image/gif")];
        let sent = |rx: &mut mpsc::UnboundedReceiver<Outgoing>| serde_json::from_str::<Value>(&rx.try_recv().unwrap().0).unwrap();
        p.prompt_with_images("[Image #1] 이것과 [Image #2]", &images, &Author::user(None)).unwrap();
        let want = json!([
            {"type": "text", "text": "[Image #1] 이것과 [Image #2]"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
            {"type": "image", "source": {"type": "base64", "media_type": "image/gif", "data": "R0lGODlh"}},
        ]);
        assert_eq!(sent(&mut rx), json!({"type": "user", "message": {"role": "user", "content": want}}));
        assert_eq!(
            p.sent.lock().unwrap().queue.back(),
            Some(&crate::normalize::EchoKey::WithImages { text: "[Image #1] 이것과 [Image #2]".into(), images: 2 }),
            "되돌림과 맞댈 열쇠만 (base64는 붙들지 않는다)"
        );
        p.prompt_with_images("", &images[..1], &Author::user(None)).unwrap();
        assert_eq!(sent(&mut rx)["message"]["content"], json!([{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}}]));
        p.prompt_with_images("글만", &[], &Author::user(None)).unwrap();
        assert_eq!(sent(&mut rx)["message"]["content"], json!("글만"));
    }

    /// 입력 줄은 표준 입력에 쓸 때 원본에 남긴다. 표준 입력이 닫힌 뒤 보내려 한 것은 남기지 않는다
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

    /// 이벤트와 알린 이름을 모은다
    #[derive(Default)]
    struct Seen {
        events: Mutex<Vec<EventBody>>,
        titles: Mutex<Vec<String>>,
    }
    impl AgentSink for Seen {
        fn raw(&self, _: RawIo<'_>) {}
        fn event(&self, e: EventBody) {
            self.events.lock().unwrap().push(e);
        }
        fn permission_requested(&self, _: PermissionRequest, _: Value) {}
        fn elicitation_requested(&self, _: ElicitationRequest, _: Value) {}
        fn request_withdrawn(&self, _: &str) {}
        fn exited(&self, _: Option<i32>) {}
        fn agent_title_changed(&self, title: &str) {
            self.titles.lock().unwrap().push(title.to_string());
        }
    }

    fn sent_request(rx: &mut mpsc::UnboundedReceiver<Outgoing>) -> (String, Value, Author) {
        let (line, by) = rx.try_recv().expect("보낸 줄");
        let v: Value = serde_json::from_str(&line).unwrap();
        (v["request_id"].as_str().unwrap().to_string(), v["request"].clone(), by)
    }

    /// 제어 요청은 요청 id마다 기다린다. 늦게 보낸 것의 답이 먼저 와도 제 답을 받고, 오류는 CLI의 글·코드 그대로,
    /// 프로세스가 끝나면 남은 것은 "답 없음". 표준 입력에 쓰는 줄은 그 CLI의 요청 모양이고 보낸 주체가 같이 간다
    #[tokio::test]
    async fn control_requests_wait_for_their_own_answers() {
        let sink = Arc::new(Seen::default());
        let dyn_sink: Arc<dyn AgentSink> = sink.clone();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let waiters = Waiters::default();
        let p = ClaudeProcess::new(tx.clone(), Arc::new(AtomicBool::new(false)), Arc::new(Notify::new())).with_waiters(waiters.clone());
        let ui = Author::user(Some("porchr-ui".into()));
        let a = p.control(ControlRequest::FileSuggestions { query: "mod".into() }, &ui);
        let b = p.control(ControlRequest::SetPermissionMode { mode: "bypassPermissions".into() }, &ui);
        let c = p.control(ControlRequest::GenerateTitle { description: "로그인 고치기".into() }, &Author::porchr());
        let d = p.control(ControlRequest::RenameSession { title: "내 이름".into() }, &ui);
        let (ra, qa, by_a) = sent_request(&mut rx);
        let (rb, qb, _) = sent_request(&mut rx);
        let (rc, qc, by_c) = sent_request(&mut rx);
        let (rd, qd, _) = sent_request(&mut rx);
        assert_eq!((qa, by_a), (json!({"subtype": "file_suggestions", "query": "mod"}), ui.clone()), "사용자가 친 것은 그 사용자·클라이언트");
        assert_eq!(qb, json!({"subtype": "set_permission_mode", "mode": "bypassPermissions"}));
        assert_eq!((qc, by_c), (json!({"subtype": "generate_session_title", "description": "로그인 고치기", "persist": true}), Author::porchr()));
        assert_eq!(qd, json!({"subtype": "rename_session", "title": "내 이름"}));
        assert!(ra.starts_with("porchr-file-suggestions-") && rc.starts_with("porchr-generate-session-title-"), "{ra} {rc}");

        let mut r = Reader { sink: dyn_sink, weak: tx.downgrade(), norm: ClaudeNormalizer::new("/w".into(), Arc::new(AtomicBool::new(false))), waiters: waiters.clone(), child: None };
        let mut line = |v: Value| r.line(v.to_string().as_bytes());
        line(json!({"type": "control_response", "response": {"subtype": "error", "request_id": rb, "error": "Cannot set permission mode to bypassPermissions", "error_code": "bypass_not_launched"}}));
        line(json!({"type": "system", "subtype": "session_title_changed", "title": "내 이름", "uuid": "u1", "session_id": "s"}));
        line(json!({"type": "control_response", "response": {"subtype": "success", "request_id": rd}}));
        line(json!({"type": "control_response", "response": {"subtype": "success", "request_id": ra, "response": {"suggestions": [{"path": "src/core/mod1.rs"}, {"path": "src/"}], "cwd": "/w"}}}));
        assert_eq!(b.await.unwrap(), Err(ControlError::Refused { message: "Cannot set permission mode to bypassPermissions".into(), code: Some("bypass_not_launched".into()) }));
        assert_eq!(d.await.unwrap(), Ok(ControlReply::Renamed), "response 칸이 없는 성공");
        assert_eq!(a.await.unwrap(), Ok(ControlReply::FileSuggestions { paths: vec!["src/core/mod1.rs".into(), "src/".into()], cwd: Some("/w".into()) }), "기준 폴더도");
        assert_eq!(sink.titles.lock().unwrap().clone(), ["내 이름"], "session_title_changed는 코어에 알린다");
        assert!(sink.events.lock().unwrap().is_empty(), "답과 이름 신호는 이벤트가 아니다: {:?}", sink.events.lock().unwrap());
        // 끝났다: 남은 것은 답 없음. 표준 입력이 닫힌 뒤 보내려 한 것도 바로 답 없음
        fail_waiters(&waiters);
        assert_eq!(c.await.unwrap(), Err(ControlError::NoAnswer));
        p.close_input();
        assert_eq!(p.control(ControlRequest::FileSuggestions { query: String::new() }, &ui).await.unwrap(), Err(ControlError::NoAnswer));
        assert!(waiters.lock().unwrap().is_empty());
    }

    /// `export_conversation`은 인자 없이 묻고, 답의 글·파일 이름은 그대로 넘긴다. 거절은 CLI의 글 그대로
    #[tokio::test]
    async fn export_conversation_asks_without_fields_and_hands_the_text_over() {
        let sink: Arc<dyn AgentSink> = Arc::new(Seen::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let waiters = Waiters::default();
        let p = ClaudeProcess::new(tx.clone(), Arc::new(AtomicBool::new(false)), Arc::new(Notify::new())).with_waiters(waiters.clone());
        let a = p.control(ControlRequest::ExportConversation, &Author::porchr());
        let b = p.control(ControlRequest::ExportConversation, &Author::porchr());
        let (ra, qa, by) = sent_request(&mut rx);
        let (rb, _, _) = sent_request(&mut rx);
        assert_eq!((qa, by), (json!({"subtype": "export_conversation"}), Author::porchr()));
        assert!(ra.starts_with("porchr-export-conversation-"), "{ra}");
        let mut r = Reader { sink, weak: tx.downgrade(), norm: ClaudeNormalizer::new("/w".into(), Arc::new(AtomicBool::new(false))), waiters, child: None };
        let text = "\n❯ 질문\n\n⏺ 답\n";
        r.line(json!({"type": "control_response", "response": {"subtype": "success", "request_id": ra, "response": {"text": text, "default_filename": "2026-11-15-x.txt"}}}).to_string().as_bytes());
        r.line(json!({"type": "control_response", "response": {"subtype": "error", "request_id": rb, "error": "export_conversation is not available on this connection"}}).to_string().as_bytes());
        assert_eq!(a.await.unwrap(), Ok(ControlReply::Conversation { text: Some(text.into()), default_filename: Some("2026-11-15-x.txt".into()) }));
        assert_eq!(b.await.unwrap(), Err(ControlError::Refused { message: "export_conversation is not available on this connection".into(), code: None }));
    }

    /// `get_usage`는 `skip_behaviors: true`로 묻고, 답(2.1.327 녹화 `control_usage.jsonl`: 값은 바꿨다)의 창 둘만 사용률로 바꾼다
    /// (쓴 비율 ÷ 100, ISO → 초, 상태·추가 사용량은 비운다). 다른 칸(null 창·`extra_usage`·`limits[]`·`spend`)은 건너뛰고, 모르는 모양은 None,
    /// 거절은 CLI의 글 그대로. 답은 이벤트가 되지 않는다
    #[tokio::test]
    async fn get_usage_asks_for_plan_limits_and_turns_the_answer_into_a_rate_limit() {
        let sink = Arc::new(Seen::default());
        let dyn_sink: Arc<dyn AgentSink> = sink.clone();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let waiters = Waiters::default();
        let p = ClaudeProcess::new(tx.clone(), Arc::new(AtomicBool::new(false)), Arc::new(Notify::new())).with_waiters(waiters.clone());
        let asks: Vec<_> = (0..4).map(|_| p.control(ControlRequest::Usage, &Author::porchr())).collect();
        let rids: Vec<String> = (0..4)
            .map(|_| {
                let (rid, req, by) = sent_request(&mut rx);
                assert_eq!((req, by), (json!({"subtype": "get_usage", "skip_behaviors": true}), Author::porchr()));
                rid
            })
            .collect();
        let recorded = include_str!("../../../fixtures/claude/control_usage.jsonl")
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap()["msg"].clone())
            .find(|m| m["type"] == "control_response" && m["response"]["response"]["rate_limits"].is_object())
            .expect("녹화의 get_usage 답");
        let answer = |rid: &str, body: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": body}});
        let mut r = Reader { sink: dyn_sink, weak: tx.downgrade(), norm: ClaudeNormalizer::new("/w".into(), Arc::new(AtomicBool::new(false))), waiters, child: None };
        r.line(answer(&rids[0], recorded["response"]["response"].clone()).to_string().as_bytes());
        r.line(answer(&rids[1], json!({"rate_limits_available": false, "rate_limits": {}})).to_string().as_bytes());
        r.line(answer(&rids[2], json!({"rate_limits": {"five_hour": {"used": 3}, "limits": [], "extra_usage": {"utilization": 5}}})).to_string().as_bytes());
        r.line(json!({"type": "control_response", "response": {"subtype": "error", "request_id": rids[3], "error": "Unsupported control request subtype: get_usage"}}).to_string().as_bytes());
        let mut asks = asks.into_iter();
        let w = |name: &str, u: f64, t: u64| porchr_proto::RateWindow { name: name.into(), utilization: Some(u), resets_at: Some(t), status: None };
        let want = porchr_proto::RateLimit {
            five_hour: Some(0.09),
            seven_day: Some(0.22),
            windows: vec![w("five_hour", 0.09, 1794733800), w("seven_day", 0.22, 1795021200)],
            ..Default::default()
        };
        assert_eq!(asks.next().unwrap().await.unwrap(), Ok(ControlReply::Usage(Some(want))));
        assert_eq!(asks.next().unwrap().await.unwrap(), Ok(ControlReply::Usage(None)), "한도 값이 없는 계정");
        assert_eq!(asks.next().unwrap().await.unwrap(), Ok(ControlReply::Usage(None)), "모르는 모양");
        assert_eq!(asks.next().unwrap().await.unwrap(), Err(ControlError::Refused { message: "Unsupported control request subtype: get_usage".into(), code: None }));
        assert!(sink.events.lock().unwrap().is_empty(), "답은 이벤트가 아니다: {:?}", sink.events.lock().unwrap());
    }

    /// porchr#27: 되감기는 마지막으로 보낸 글의 되돌림 uuid로 묻는다 (Claude Code 2.1.330 모양). 되돌림을 아직 못 봤거나, 그 뒤 다른 글을
    /// 보냈거나, 이미 그 uuid로 물었으면 보내지 않고 거절. `rewound: false` 답(`target_not_found`)과 오류 답(모르는 CLI)은 거절,
    /// 끝나면 답 없음
    #[tokio::test]
    async fn rewind_asks_with_the_echo_uuid_of_the_last_prompt_only() {
        let sink: Arc<dyn AgentSink> = Arc::new(Seen::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let waiters = Waiters::default();
        let sent = crate::normalize::SentPrompts::default();
        let p = ClaudeProcess::new(tx.clone(), Arc::new(AtomicBool::new(false)), Arc::new(Notify::new())).with_waiters(waiters.clone()).with_sent_prompts(sent.clone());
        let norm = ClaudeNormalizer::new("/w".into(), Arc::new(AtomicBool::new(false))).with_sent_prompts(sent);
        let mut r = Reader { sink, weak: tx.downgrade(), norm, waiters: waiters.clone(), child: None };
        let echo = |text: &str, uuid: &str| json!({"type": "user", "message": {"role": "user", "content": text}, "session_id": "s", "parent_tool_use_id": null, "uuid": uuid, "isReplay": true});
        let ui = Author::user(Some("porchr-ui".into()));
        let rewind = |text: &str| ControlRequest::RewindPrompt { text: text.into() };
        let refused_here = |a: ControlAnswer| async move { matches!(a.await.unwrap(), Err(ControlError::Refused { code: Some(c), .. }) if c == NO_REWIND_TARGET) };

        p.prompt("하나", &ui).unwrap();
        let _ = rx.try_recv();
        assert!(refused_here(p.control(rewind("하나"), &ui)).await, "되돌림을 아직 못 봤다");
        r.line(echo("하나", "uuid-1").to_string().as_bytes());
        assert!(refused_here(p.control(rewind("다른 글"), &ui)).await, "마지막으로 보낸 글이 아니다");
        assert!(rx.try_recv().is_err(), "보내지 않았다");
        let a = p.control(rewind("하나"), &ui);
        let (rid, req, by) = sent_request(&mut rx);
        assert_eq!((req, by), (json!({"subtype": "rewind_conversation", "target_message_uuid": "uuid-1"}), ui.clone()));
        assert!(rid.starts_with("porchr-rewind-conversation-"), "{rid}");
        assert!(refused_here(p.control(rewind("하나"), &ui)).await, "한 번만 묻는다");
        r.line(json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {"rewound": true, "targetMessageUuid": "uuid-1", "prefillText": "하나", "precedingAssistantUuid": null}}}).to_string().as_bytes());
        assert_eq!(a.await.unwrap(), Ok(ControlReply::Rewound { text: Some("하나".into()) }));

        // 둘을 보냈고 둘의 되돌림만 봤다: 둘만. 셋을 보내면 둘은 대상이 아니다
        p.prompt("둘", &ui).unwrap();
        r.line(echo("둘", "uuid-2").to_string().as_bytes());
        p.prompt("셋", &ui).unwrap();
        while rx.try_recv().is_ok() {}
        assert!(refused_here(p.control(rewind("둘"), &ui)).await, "그 뒤 다른 글을 보냈다");
        r.line(echo("셋", "uuid-3").to_string().as_bytes());
        let a = p.control(rewind("셋"), &ui);
        let (rid, _, _) = sent_request(&mut rx);
        r.line(json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {"rewound": false, "prefillText": null, "precedingAssistantUuid": null, "error": "target not found", "reason": "target_not_found"}}}).to_string().as_bytes());
        assert_eq!(a.await.unwrap(), Err(ControlError::Refused { message: "target not found".into(), code: Some("target_not_found".into()) }));

        // 그 요청을 모르는 CLI, 끝난 프로세스
        p.prompt("넷", &ui).unwrap();
        r.line(echo("넷", "uuid-4").to_string().as_bytes());
        while rx.try_recv().is_ok() {}
        let a = p.control(rewind("넷"), &ui);
        let (rid, _, _) = sent_request(&mut rx);
        r.line(json!({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "Unsupported control request subtype: rewind_conversation"}}).to_string().as_bytes());
        assert_eq!(a.await.unwrap(), Err(ControlError::Refused { message: "Unsupported control request subtype: rewind_conversation".into(), code: None }));
        p.prompt("다섯", &ui).unwrap();
        r.line(echo("다섯", "uuid-5").to_string().as_bytes());
        let a = p.control(rewind("다섯"), &ui);
        fail_waiters(&waiters);
        assert_eq!(a.await.unwrap(), Err(ControlError::NoAnswer));
    }

    /// 권한 모드를 바꾼 답은 채우기 전에 머리줄을 고친다 (CLI의 `status` 줄은 답 뒤에 오고, 같은 모드면 다시 내지 않는다).
    /// 기다리기를 그만둔 요청은 다음 요청을 보낼 때 치운다
    #[tokio::test]
    async fn a_mode_answer_updates_the_header_before_it_is_handed_over() {
        let sink = Arc::new(Seen::default());
        let dyn_sink: Arc<dyn AgentSink> = sink.clone();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let waiters = Waiters::default();
        let p = ClaudeProcess::new(tx.clone(), Arc::new(AtomicBool::new(false)), Arc::new(Notify::new())).with_waiters(waiters.clone());
        let mut r = Reader { sink: dyn_sink, weak: tx.downgrade(), norm: ClaudeNormalizer::new("/w".into(), Arc::new(AtomicBool::new(false))), waiters: waiters.clone(), child: None };
        drop(p.control(ControlRequest::FileSuggestions { query: "x".into() }, &Author::user(None)));
        let _ = sent_request(&mut rx);
        let answer = p.control(ControlRequest::SetPermissionMode { mode: "plan".into() }, &Author::user(None));
        assert_eq!(waiters.lock().unwrap().len(), 1, "버린 기다리기는 치웠다");
        let (rid, _, _) = sent_request(&mut rx);
        let modes = |s: &Seen| s.events.lock().unwrap().iter().filter_map(|e| if let EventBody::SessionState(p) = e { p.permission_mode.clone() } else { None }).collect::<Vec<_>>();
        r.line(json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {"mode": "plan"}}}).to_string().as_bytes());
        assert_eq!(modes(&sink), ["plan"], "답을 받자마자");
        assert_eq!(answer.await.unwrap(), Ok(ControlReply::PermissionMode("plan".into())));
        r.line(json!({"type": "system", "subtype": "status", "status": null, "permissionMode": "plan"}).to_string().as_bytes());
        assert_eq!(modes(&sink), ["plan"], "뒤에 온 status는 같은 모드라 다시 내지 않는다");
    }
}
