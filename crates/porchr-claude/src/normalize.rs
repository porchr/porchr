//! Claude stream-json 출력 → 공통 이벤트. 프로토타입 때 짠 변환 표를 ACP 모양으로 옮겼다.
//!
//! 이 모듈은 상태가 거의 없는 변환만 한다. 제어 요청에 답하는 것은 `process.rs`가 한다.
//!
//! **빠짐없이:** 받은 줄은 이벤트가 되거나, [`is_listed`]의 목록(상태 신호·같은 내용·제어)에 든다.
//! 목록에 없는데 이벤트가 되지 않은 줄은 `agent_output`(unlisted)으로 낸다. 자르지 않는다.
//! 서브에이전트 안쪽 출력(`parent_tool_use_id`)도 같은 길로 내고 `_meta.porchr.parentToolCallId`를 붙인다.

use crate::{questions, tools};
use porchr_core::adapter::UsageLimitHit;
use porchr_proto::{
    AgentOutput, AgentOutputKind, AppliedEffort, AvailableCommand, AvailableCommandsUpdate, BackgroundTask, ContentBlock, ContentChunk, Cost,
    ElicitationRequest, EventBody, ImageContent, McpServerStatus, PermissionOption, PermissionOptionKind, PermissionRequest, RateLimit, RateWindow,
    SessionStatePatch, TaskProgress, ToolCall, ToolCallContent, ToolCallStatus, ToolCallUpdate, TurnEnded, UsageUpdate,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// porchr가 표준 입력에 보낸 user 메시지 ([`Sent`]). `process.rs`와 이 모듈이 같이 쥔다
pub type SentPrompts = Arc<Mutex<Sent>>;

/// porchr가 표준 입력에 보낸 user 메시지 (`message.content`: 글이면 문자열, 그림을 붙였으면 [글 블록, 그림 블록 …] 배열)
#[derive(Debug, Default)]
pub struct Sent {
    /// 되돌림을 아직 보지 못한 내용의 열쇠 (보낸 차례, [`EchoKey`]). `--replay-user-messages`의 되돌림과 맞대어 같은 내용을 가른다.
    /// `process.rs`가 보낼 때 넣고 이 모듈이 맞는 되돌림을 보면 뺀다
    pub queue: VecDeque<EchoKey>,
    /// 마지막으로 보낸 글과 그 되돌림의 uuid (porchr#27: `rewind_conversation`의 대상, 그 uuid가 Claude Code 대화의 그 사용자 글이다).
    /// 그 글의 되돌림을 보았을 때만 있다. 다른 글을 보내면 지운다 (그 글의 되돌림을 아직 못 봤는데 앞 글을 되감지 않게)
    pub last_echo: Option<(String, String)>,
    /// 마지막으로 보낸 글을 Claude Code가 아직 처리하기 시작하지 않았다: 보낼 때 켜고, 그 글의 되돌림이나 그 글의 차례일 수 있는 턴 끝
    /// (스스로 연 턴이 그 글보다 먼저 끝난 것이 아닌 `result`. 되돌림이 없는 로컬 명령은 이것)을 보면 끈다 (porchr#80)
    pub awaiting_echo: bool,
}

/// 기억하는 보낸 글 수 (되돌림이 없는 로컬 명령의 글은 뒤 글의 되돌림이 올 때 같이 빠진다)
const SENT_KEEP: usize = 64;

/// 보낸 user 메시지와 그 되돌림을 맞대는 열쇠. 글만 보낸 질문(문자열)은 글 그대로. 그림을 붙인 질문(배열)은 글 블록을 이은 글과 그림 블록
/// 수만 본다: Claude Code는 큰 그림을 줄여 다른 형식으로 다시 인코딩해 되돌린다 [실제 claude 2.1.332: 7.2 MB PNG를 0.6 MB JPEG로]. 그래서
/// 그림 바이트·형식은 맞대지 않는다 (큰 base64를 붙들지도 않는다). 되돌린 줄은 원본(`out`)에 그대로 남는다
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EchoKey {
    Text(String),
    WithImages { text: String, images: usize },
}

impl EchoKey {
    /// 내용(`message.content`)의 열쇠. 문자열·배열이 아니면 없다
    pub fn of(content: &Value) -> Option<Self> {
        match content {
            Value::String(s) => Some(Self::Text(s.clone())),
            Value::Array(blocks) => Some(Self::WithImages {
                text: blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect(),
                images: blocks.iter().filter(|b| b["type"] == "image").count(),
            }),
            _ => None,
        }
    }

    /// 되감기 열쇠 ([`Sent::last_echo`]): 그 글
    fn text(&self) -> &str {
        match self {
            Self::Text(t) | Self::WithImages { text: t, .. } => t,
        }
    }
}

/// 보낸 글 하나를 기억한다 ([`note_sent_content`]의 글만 판, 시험이 쓴다)
#[cfg(test)]
pub fn note_sent(sent: &SentPrompts, text: &str) {
    note_sent_content(sent, &Value::String(text.to_string()));
}

/// 보낸 user 메시지의 내용(`message.content`: 글이면 문자열, 그림을 붙였으면 배열) 하나를 기억한다 (보내기 전에: 되돌림이 먼저 읽힐 수 있다).
/// 문자열·배열이 아니면 기억하지 않는다
pub fn note_sent_content(sent: &SentPrompts, content: &Value) {
    let Some(key) = EchoKey::of(content) else { return };
    let mut s = sent.lock().unwrap();
    s.last_echo = None;
    s.awaiting_echo = true;
    s.queue.push_back(key);
    while s.queue.len() > SENT_KEEP {
        s.queue.pop_front();
    }
}

/// 마지막으로 보낸 글이 `text`이고 그 되돌림을 보았으면 그 uuid를 꺼낸다 (되감기는 한 번만: 꺼내면 지운다)
pub fn take_rewind_target(sent: &SentPrompts, text: &str) -> Option<String> {
    let mut s = sent.lock().unwrap();
    match &s.last_echo {
        Some((t, _)) if t == text => s.last_echo.take().map(|(_, uuid)| uuid),
        _ => None,
    }
}

/// 상태 신호인 `system` 줄 (예외 목록 "상태"). 글로 보이지 않고 화면 상태로만 쓴다
const STATUS_SYSTEM: &[&str] = &[
    "status",
    "init",
    "thinking_tokens",
    "permission_check_status",
    "task_started",
    "task_updated",
    // 2.1.318: 서브에이전트 진행 (도구 수·토큰). 안쪽 도구 호출은 따로 온다 (2026-11-06 더함)
    "task_progress",
    "background_tasks_changed",
    "commands_changed",
    "hook_started",
    // 2.1.319: git 상태가 바뀌었다 (`kind`: push·rebase …, `cwd`). 글이 없는 신호 (2026-11-10 더함)
    "vcs_state_changed",
    // 2.1.323: 세션 이름이 바뀌었다 (`title`: `rename_session`·`/rename`의 이름, `--resume`하면 붙인 이름). 글이 없는 신호이고
    // 코어에 알린다 (`Out::TitleChanged`, 2026-11-14 더함)
    "session_title_changed",
];

/// 상태 신호인 줄 종류 (`type`). `command_lifecycle`: 2.1.322, 줄 서 있던 글(다른 세션이 보낸 글 등)을 꺼내고(`started`) 끝냈다(`completed`).
/// 글이 없는 신호 (2026-11-14 더함). 받은 글은 되돌림(`peer_message`)으로 보인다
const STATUS_TYPES: &[&str] = &["tool_progress", "rate_limit_event", "conversation_reset", "command_lifecycle"];

/// 같은 내용인 스트리밍 줄 (예외 목록 "같은 내용"): 글·생각 조각 말고는 메시지 틀이고, 도구 입력은 마지막 `tool_use`에 전부 온다.
/// 도구 입력·서명 조각과 메시지 틀(`message_start`·`content_block_start`·`message_delta`의 출력 토큰)은 이벤트로 넘기지 않고 이번 턴의
/// 응답 길이로만 센다 ([`TurnChars`], 이벤트가 아닌 알림)
const STREAM_FRAMES: &[&str] = &["message_start", "message_delta", "message_stop", "content_block_start", "content_block_stop"];
const STREAM_DELTAS: &[&str] = &["text_delta", "thinking_delta", "signature_delta", "input_json_delta"];

/// Claude Code가 넣는 중단 글의 앞 (`[Request interrupted by user]`, `… for tool use]`)
const INTERRUPT_TEXT: &str = "[Request interrupted by user";

/// 변환 결과
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Event(EventBody),
    /// 권한 요청. 두 번째 값은 답할 때 돌려받는 어댑터 자료 (원래 입력, 제안)
    PermissionRequested(PermissionRequest, Value),
    /// 질문 (`AskUserQuestion`). 두 번째 값은 답할 때 돌려받는 어댑터 자료 (원래 입력, 속성 이름 → 질문 글)
    ElicitationRequested(ElicitationRequest, Value),
    /// 권한 요청이나 질문을 거뒀다
    Withdrawn(String),
    /// 모르는 제어 요청: 오류로 답한다 ([`unsupported_reply`]). 같이 `agent_output`이 나간다
    Unsupported { request_id: Value, subtype: String },
    /// porchr가 묻는 제어 요청 (이 subtype, [`porchr_request`]): 표준 입력에 보낸다. 답은 다시 이 모듈이 받는다
    Request(&'static str),
    /// 턴 끝의 대화 id (`result.session_id`)와 그 턴의 `conversation_reset.trigger`. 그 턴의 `turn_ended` 바로 앞에 온다
    Conversation { agent_session_id: String, trigger: Option<String> },
    /// 이번 턴이 사용량 한도로 끝났다. 그 턴의 `turn_ended` 바로 앞에 온다
    UsageLimited(UsageLimitHit),
    /// CLI가 세션 이름이 바뀌었다고 알렸다 (`system/session_title_changed`의 `title`)
    TitleChanged(String),
    /// 이번 턴의 응답 길이가 바뀌었다 ([`TurnChars`], 코어의 알림 `session.turn_progress`). 이벤트가 아니다 (기록에 남지 않는다)
    TurnProgress(u64),
    /// CLI가 지금 모델·effort를 알렸다 (`get_settings` 답의 `applied`, 코어가 세션 agent spec과 맞댄다). `effort`: 그 칸이 없으면 None,
    /// null이면(그 모델은 effort를 받지 않는다) Some(None)
    SettingsReported { model: Option<String>, effort: Option<Option<String>> },
}

/// Claude Code 터미널이 사용량 한도가 풀린 뒤 이어 갈 때 보내는 글 (2.1.322 실행 파일과 Claude Code 세션 기록에서 같은 글, porchr#1).
/// porchr는 `-p`라 Claude Code가 하지 않는 이것을 같은 글로 한다
pub const USAGE_LIMIT_CONTINUE: &str =
    "Your claude.ai usage limit has reset. Continue the task you were working on when the limit was reached; do not repeat work that is already complete.";

/// effort를 묻는 제어 요청. 답의 `applied.effort`가 다음 메시지가 쓸 값이다
pub const GET_SETTINGS: &str = "get_settings";

/// 문맥 창 크기를 묻는 제어 요청 (porchr#13). `detail: "summary"`만 쓴다: 마지막 답의 사용량과 로컬 짐작으로 답하고 토큰 세기
/// API를 부르지 않는다 (`full`은 부른다, Claude Code 2.1.327 설명). 첫 질문 전에도 1초 안에 답한다 (실제 claude). 답의 `model`·`rawMaxTokens`만 쓴다
pub const GET_CONTEXT_USAGE: &str = "get_context_usage";

/// porchr가 묻는 제어 요청 한 줄. 요청 id는 `porchr-<subtype>-<uuid>`. 칸은 [`request_fields`]
pub fn porchr_request(subtype: &str) -> Value {
    porchr_request_with(subtype, request_fields(subtype)).1
}

/// porchr가 스스로 묻는 제어 요청의 칸 (`get_context_usage`는 `summary`만)
fn request_fields(subtype: &str) -> Value {
    match subtype {
        GET_CONTEXT_USAGE => json!({"detail": "summary"}),
        _ => json!({}),
    }
}

/// 칸이 있는 제어 요청 한 줄과 그 요청 id (`fields`는 `request`에 `subtype`과 같이 든다)
pub fn porchr_request_with(subtype: &str, fields: Value) -> (String, Value) {
    let rid = format!("porchr-{}-{}", subtype.replace('_', "-"), uuid::Uuid::new_v4().simple());
    let mut req = serde_json::Map::new();
    req.insert("subtype".into(), json!(subtype));
    if let Value::Object(f) = fields {
        req.extend(f);
    }
    (rid.clone(), json!({"type": "control_request", "request_id": rid, "request": req}))
}

/// 모델 id 끝의 `[…]`를 뗀 이름 (`claude-opus-5-5[1m]` → `claude-opus-5-5`). 없으면 그대로
fn base_model(m: &str) -> &str {
    match m.rfind('[') {
        Some(i) if i > 0 && m.ends_with(']') => &m[..i],
        _ => m,
    }
}

/// porchr가 보낸 `get_context_usage`의 요청 id 앞부분 ([`porchr_request_with`]의 모양)
const CONTEXT_USAGE_RID: &str = "porchr-get-context-usage-";

/// 코어가 묻고 답을 기다리는 제어 요청 (Claude Code 2.1.323으로 모양을 봤다 2026-11-14). 답은 `process.rs`가 받는다
pub const FILE_SUGGESTIONS: &str = "file_suggestions";
pub const SET_PERMISSION_MODE: &str = "set_permission_mode";
pub const GENERATE_SESSION_TITLE: &str = "generate_session_title";
pub const RENAME_SESSION: &str = "rename_session";
/// 구독 사용률 (Claude Code 2.1.327, 실험 기능이라 CLI가 "답 모양이 바뀔 수 있다"고 적었다). 첫 질문 전에도·턴 도중에도 1초 안에
/// 답한다 (실제 claude). 답 → [`usage_answer`]
pub const GET_USAGE: &str = "get_usage";
/// 앞 대화를 터미널 `/export`와 같은 글로 (Claude Code 2.1.325: `-p`에서도 첫 글 전에 된다, 모델 호출 없음, 마지막 압축 뒤만)
pub const EXPORT_CONVERSATION: &str = "export_conversation";
/// 대화를 사용자 글 하나 앞으로 되감는다 (porchr#27, Claude Code 2.1.330: 문서에 없는 요청, `-p`에서도 된다, 모델 호출 없음).
/// `{target_message_uuid}` = 그 글의 되돌림 uuid. 답 `{rewound, targetMessageUuid, prefillText, precedingAssistantUuid}`, 되감지 못하면
/// 성공 답에 `rewound: false`와 `error`·`reason` (`target_not_found`). 기록 jsonl의 그 줄은 지우지 않고 죽은 갈래로 남긴다
pub const REWIND_CONVERSATION: &str = "rewind_conversation";
/// 모델을 바꾼다 (세션 agent spec, Claude Code 2.1.334). `{model}`: 모델 목록의 `value` 그대로. 답 `{model: <푼 id>}`, 모르는 모델이면
/// 오류 답 `Model '…' not found` (`error_code: not_found`). 첫 턴이 지난 뒤면 CLI가 `/model` 로컬 명령 기록을 남기고(되돌림 줄
/// `local_command_run`도 낸다) 그 글을 다음 사용자 글 앞에 붙여 모델에게 보낸다. 턴 중에 보내면 그 턴의 다음 API 호출부터 바뀐다
pub const SET_MODEL: &str = "set_model";
/// 세션의 flag 설정 층에 더한다 (Claude Code 2.1.334). porchr는 `{settings: {effortLevel}}`만 보낸다 (세션 agent spec의 effort). 설정
/// 파일은 쓰지 않는다. 답은 성공뿐이다 (모르는 단계도 조용히 버린다): 정말 바뀌었는지는 `get_settings`로 본다. 턴 중에 보내면 다음 턴부터
pub const APPLY_FLAG_SETTINGS: &str = "apply_flag_settings";

/// `/effort`·`/model` 질문 뒤 effort를 다시 묻는 턴 끝 수. 둘이다: 백그라운드 작업이 끝나 Claude Code가 스스로 연 턴의
/// `result`가 그 질문의 `result`보다 먼저 올 수 있다. 둘째는 다음 턴 끝에 한 번 더 묻는다
pub const SETTINGS_ASKS: u8 = 2;

/// effort가 바뀔 수 있는 슬래시 명령 (`/effort`, `/model`)인가. 이 질문 뒤 턴이 끝나면 effort를 다시 묻는다
pub fn changes_effort(text: &str) -> bool {
    matches!(text.split_whitespace().next(), Some("/effort" | "/model"))
}

/// 백그라운드 작업 목록. `background_tasks_changed`가 지금 목록 전부를 주고, 띄운 도구 호출은 `task_started`,
/// 진행은 `task_progress`에서 붙인다. 바뀔 때만 세션 상태로 낸다
#[derive(Debug, Default)]
struct Tasks {
    /// 마지막 `background_tasks_changed`의 목록 (받은 차례, 받은 값 그대로)
    listed: Vec<BackgroundTask>,
    /// 작업 id → 띄운 도구 호출 (`task_started`·`task_progress`의 `tool_use_id`). 작업이 끝나면(`task_notification`) 지운다
    tool_of: HashMap<String, String>,
    /// 목록에 든 작업의 마지막 진행
    progress: HashMap<String, TaskProgress>,
    /// 마지막으로 낸 목록. 프로세스는 빈 목록부터다 (Claude Code도 띄우면 빈 목록부터 낸다)
    shown: Vec<BackgroundTask>,
}

impl Tasks {
    fn listed(&self, id: &str) -> bool {
        self.listed.iter().any(|t| t.task_id == id)
    }

    /// 지금 목록이 낸 것과 다르면 낸다
    fn changed(&mut self) -> Option<SessionStatePatch> {
        let now: Vec<BackgroundTask> = self
            .listed
            .iter()
            .map(|t| BackgroundTask {
                tool_call_id: t.tool_call_id.clone().or_else(|| self.tool_of.get(&t.task_id).cloned()),
                progress: self.progress.get(&t.task_id).cloned(),
                ..t.clone()
            })
            .collect();
        if now == self.shown {
            return None;
        }
        self.shown = now.clone();
        Some(SessionStatePatch { background_tasks: Some(now), ..Default::default() })
    }

    /// `background_tasks_changed`: 목록을 통째로 바꾼다
    fn set(&mut self, tasks: &Value) -> Option<SessionStatePatch> {
        self.listed = tasks
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                Some(BackgroundTask {
                    task_id: str_of(t, "task_id")?.to_string(),
                    task_type: str_of(t, "task_type").unwrap_or("?").to_string(),
                    description: str_of(t, "description").map(String::from),
                    subagent_type: str_of(t, "subagent_type").map(String::from),
                    parent_task_id: str_of(t, "parent_task_id").map(String::from),
                    tool_call_id: str_of(t, "tool_use_id").map(String::from),
                    progress: None,
                })
            })
            .collect();
        let ids: HashSet<&str> = self.listed.iter().map(|t| t.task_id.as_str()).collect();
        self.progress.retain(|id, _| ids.contains(id.as_str()));
        self.changed()
    }

    /// `task_started`·`task_progress`: 띄운 도구 호출을 기억하고, 목록에 든 작업이면 진행을 붙인다
    fn note(&mut self, v: &Value, progress: bool) -> Option<SessionStatePatch> {
        let id = str_of(v, "task_id")?;
        if let Some(tool) = str_of(v, "tool_use_id") {
            self.tool_of.insert(id.to_string(), tool.to_string());
        }
        if progress && self.listed(id) {
            let u = &v["usage"];
            self.progress.insert(
                id.to_string(),
                TaskProgress {
                    description: str_of(v, "description").map(String::from),
                    tool_uses: u["tool_uses"].as_u64(),
                    total_tokens: u["total_tokens"].as_u64(),
                    duration_ms: u["duration_ms"].as_u64(),
                    last_tool_name: str_of(v, "last_tool_name").map(String::from),
                },
            );
        }
        self.listed(id).then(|| self.changed()).flatten()
    }

    /// 작업이 끝났다 (`task_notification`). 목록에서 빼는 것은 `background_tasks_changed`가 한다
    fn ended(&mut self, v: &Value) {
        if let Some(id) = str_of(v, "task_id") {
            self.tool_of.remove(id);
        }
    }
}

/// 이번 턴의 응답 길이를 묶어 내는 간격 ([`TurnChars`])
const TURN_CHARS_EVERY: Duration = Duration::from_millis(500);

/// 이번 턴의 응답 길이 (porchr#8, 코어의 알림 `session.turn_progress`): Claude Code 터미널이 진행 줄 `↓ 1.2k tokens`에 세는 값과 같은 셈이다
/// (Claude Code 2.1.327의 셈을 옮겼다). 글자 단위이고 porchr-ui가 4로 나눠 토큰으로 보인다. 본 에이전트의 흘려 받은 줄만 센다:
/// - 글·도구 입력 조각(`text_delta`·`input_json_delta`): 글자 수를 더한다 (UTF-16 단위, Claude Code는 JS 글의 `length`로 센다)
/// - 생각 조각(`thinking_delta`): 짐작 토큰 `estimated_tokens`(가려진 생각은 글이 비어 이것만 온다), 없으면 생각 글의 `ceil(글자 수 / 4)`를
///   블록마다 모아 "블록이 시작할 때 값 + 짐작 × 4"까지 올린다
/// - 서명 조각(`signature_delta`): 짐작이 없던 블록이면 `round(서명 길이 × 0.75)`를 더하고, 있던 블록이면 짐작을 그 ÷ 4까지 올린다
/// - `message_delta.usage.output_tokens`: "그 메시지(API 호출)가 시작할 때 값 + 출력 토큰 × 4"까지 올린다. 그 뒤 그 메시지의 생각·서명으로는 올리지 않는다
///
/// 줄어들지 않는다. 메시지가 시작하기 전(`message_start` 전)의 생각·서명·출력 토큰은 세지 않는다 (Claude Code도 같다).
/// 조각마다 내지 않고 묶어 낸다 (알림이 잦지 않게). 시각은 부르는 쪽이 준다 (시험)
#[derive(Debug, Default)]
struct TurnChars {
    /// 이번 턴의 응답 길이 (Claude Code의 `responseLength`)
    count: u64,
    /// 흘려 받는 중인 메시지의 셈 (`message_start`부터)
    message: Option<MessageChars>,
    /// 마지막으로 낸 값과 그 시각 (이번 턴에 낸 적이 없으면 0, None)
    sent: u64,
    sent_at: Option<Instant>,
}

/// 메시지 하나(API 호출 하나)의 셈 ([`TurnChars`])
#[derive(Debug, Default)]
struct MessageChars {
    /// 메시지가 시작할 때의 응답 길이
    base: u64,
    /// 지금 블록이 시작할 때의 응답 길이 (블록 전에는 `base`)
    block_base: u64,
    /// 지금 블록의 생각 짐작 (토큰)과 짐작 조각을 봤나
    estimate: u64,
    estimated: bool,
    /// `message_delta`가 알린 출력 토큰
    output_tokens: Option<u64>,
}

fn utf16_len(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

impl TurnChars {
    fn message_start(&mut self) {
        self.message = Some(MessageChars { base: self.count, block_base: self.count, ..Default::default() });
    }

    fn block_start(&mut self) {
        if let Some(m) = &mut self.message {
            (m.block_base, m.estimate, m.estimated) = (self.count, 0, false);
        }
    }

    /// 글·도구 입력 조각
    fn text(&mut self, text: &str) {
        self.count += utf16_len(text);
    }

    /// 생각 조각: 짐작 토큰이 있으면 그것, 없으면 생각 글
    fn thinking(&mut self, estimated: Option<u64>, text: &str) {
        let tokens = match estimated {
            Some(n) => n,
            None if !text.is_empty() => utf16_len(text).div_ceil(4),
            None => return,
        };
        let Some(m) = &mut self.message else { return };
        m.estimated = true;
        m.estimate += tokens;
        if m.output_tokens.is_none() {
            self.count = self.count.max(m.block_base + m.estimate * 4);
        }
    }

    /// 서명 조각
    fn signature(&mut self, signature: &str) {
        let chars = (3 * utf16_len(signature) + 2) / 4;
        let Some(m) = self.message.as_mut().filter(|m| chars > 0 && m.output_tokens.is_none()) else { return };
        if m.estimated {
            m.estimate = m.estimate.max(chars.div_ceil(4));
            self.count = self.count.max(m.block_base + m.estimate * 4);
        } else {
            self.count += chars;
        }
    }

    /// 메시지 끝의 출력 토큰 (`message_delta.usage.output_tokens`)
    fn output_tokens(&mut self, n: u64) {
        let Some(m) = &mut self.message else { return };
        m.output_tokens = Some(n);
        self.count = self.count.max(m.base + n * 4);
    }

    /// 센 뒤에 낼 값: 이번 턴에 처음 내거나 앞으로 낸 때에서 [`TURN_CHARS_EVERY`]가 지났으면
    fn tick(&mut self, now: Instant) -> Option<u64> {
        if self.sent_at.is_some_and(|t| now.saturating_duration_since(t) < TURN_CHARS_EVERY) {
            return None;
        }
        self.send(now)
    }

    /// 블록·메시지가 끝났다: 앞으로 낸 값과 다르면 바로 낸다 (긴 도구 실행 동안 숫자가 덜 센 채로 멈추지 않게)
    fn send(&mut self, now: Instant) -> Option<u64> {
        if self.count == 0 || self.count == self.sent {
            return None;
        }
        (self.sent, self.sent_at) = (self.count, Some(now));
        Some(self.count)
    }
}

/// 이 프로세스에서 머리줄(`session_state`)로 낸 칸 (낸 적이 없으면 None). 같은 값은 다시 내지 않는다. 프로세스마다 새로 시작해서, 다시 띄운
/// 프로세스의 첫 `init`은 칸 전부를 낸다 (앞 실행의 도구 수·MCP 서버가 머리줄에 남지 않게, `initialize`·`mcp_status` 답이 먼저 왔어도)
#[derive(Debug, Clone, PartialEq, Default)]
struct InitSummary {
    permission_mode: Option<String>,
    login: Option<String>,
    tools: Option<u32>,
    mcp_servers: Option<Vec<McpServerStatus>>,
    agent_version: Option<String>,
}

/// 머리줄의 모델. 보이는 모델 = CLI가 알린 지금 답하는 모델. 차례: 본 에이전트의 답(`message.model`, 서브에이전트·
/// `<synthetic>`은 빼고)이 지금 모델과 다르면 그것, `init`의 모델이 그 프로세스의 앞 `init`과 달라지면(`/model`) 그것, 그 프로세스에서
/// 둘 다 아직 없으면 `get_settings` 답의 `applied.model`. 그 뒤에도 다시 물은 `applied.model`이 앞 답과 달라졌으면(`/model` 뒤 턴 끝에 다시
/// 묻는다) `init`의 모델이 바뀐 것처럼 그것으로. plan 모드의 별칭 규칙(haiku로 띄워도 plan에서는 sonnet이 답한다, Claude Code
/// 2.1.325로 확인)은 porchr가 따라 만들지 않는다: `-p`의 `init`은 그때도 haiku라 답이 오면 그 모델이 된다. 프로세스마다 새로
#[derive(Debug, Default)]
struct ModelNow {
    /// 낸 모델과 그 표시 이름
    shown: Option<String>,
    name: Option<String>,
    /// 이 프로세스의 마지막 `init` 모델 (`/model`로 바뀐 것을 본다. 모델이 바뀐 턴에 effort를 다시 묻는 것도 이것으로)
    init: Option<String>,
    /// 이 프로세스에서 `init`이나 본 에이전트의 답을 봤다: 그 뒤 `get_settings` 답의 `applied.model`은 바뀌었을 때만 머리줄을 바꾼다
    known: bool,
    /// 이 프로세스에서 마지막으로 받은 `get_settings` 답의 `applied.model`
    applied: Option<String>,
}

/// 문맥 사용량: Claude Code 터미널 상태줄의 `context_window.used_percentage`와 같은 셈. 쓴 토큰 = 본 에이전트의 마지막 답
/// usage의 `input + cache_creation + cache_read` (출력은 빼고, `iterations`가 있으면 마지막 것), 창 = 그 답을 한 모델의
/// `result.modelUsage[모델].contextWindow` (2.1.325로 맞대 보았다). 답마다 바뀐다. 프로세스마다 새로.
/// 창 크기는 띄울 때(그리고 effort를 다시 묻는 때) 묻는 `get_context_usage`의 답으로 먼저 안다 (porchr#13): 그래서 첫 답부터 낸다.
/// 나중에 안 값이 이긴다 (턴 끝 `contextWindow`가 오면 그것)
#[derive(Debug, Default)]
struct ContextUsage {
    /// 모델마다 이 프로세스에서 마지막으로 안 문맥 창 크기 (`get_context_usage` 답과 `result`에서 배운다)
    windows: HashMap<String, u64>,
    /// 모델 이름 없이 받은 `get_context_usage` 답의 창: 창을 모르는 모델의 답에 쓴다
    unnamed: Option<u64>,
    /// 본 에이전트의 마지막 답: (모델, 문맥에 든 토큰)
    last: Option<(String, u64)>,
    /// 마지막 `result`의 누적 비용. 답마다 내는 값에도 싣는다 (받는 쪽이 마지막 값만 보아도 비용이 비지 않게)
    cost: Option<Cost>,
    /// 마지막으로 낸 값 (같으면 다시 내지 않는다)
    sent: Option<UsageUpdate>,
}

pub struct ClaudeNormalizer {
    cwd: PathBuf,
    /// 머리줄의 모델
    model: ModelNow,
    /// 문맥 사용량
    context: ContextUsage,
    /// 마지막으로 낸 머리줄 칸 (`init`, `status`·`initialize`의 권한 모드, `mcp_status`)
    last_init: Option<InitSummary>,
    /// `initialize` 답의 슬래시 명령 (설명·인자 힌트·별칭). 없으면 `init`의 이름만 쓴다
    init_commands: Option<Vec<AvailableCommand>>,
    /// `initialize` 답의 모델 목록 (머리줄의 모델 표시 이름). 답을 받기 전에는 None
    models: Option<Vec<ModelChoice>>,
    /// 마지막 `init`의 슬래시 명령 이름과 스킬 이름. `init`을 보기 전에는 목록을 내지 않는다
    /// (띄우는 것은 질문을 보낼 때라 `init`이 곧 온다. 스킬 표시가 없는 목록을 한 번 더 쓰지 않게)
    init_names: Option<Vec<String>>,
    init_skills: Vec<String>,
    /// 마지막으로 낸 목록 (바뀔 때만 낸다)
    last_commands: Option<Vec<AvailableCommand>>,
    /// 코어가 interrupt를 보냈으면 true. 다음 result를 cancelled로 바꾸고 내린다
    interrupt_sent: Arc<AtomicBool>,
    /// 이번 턴에 조각으로 흘려 받은 `<메시지 id>/text`·`<메시지 id>/thinking`. 그 메시지의 같은 종류 블록은
    /// 조각을 이은 것과 같아서 다시 내지 않는다 (예외 목록). 흘려 받지 않은 블록(로컬 명령 출력, 서브에이전트)은 낸다
    streamed: HashSet<String>,
    /// 흘려 받는 중인 메시지 id (`message_start`). 조각에 `api_message_id`가 없을 때 쓴다
    streaming_id: Option<String>,
    /// 이번 턴의 응답 길이 (porchr#8). 턴 끝(`result`)에 0부터
    turn_chars: TurnChars,
    /// 백그라운드 작업 목록
    tasks: Tasks,
    /// 마지막으로 낸 effort (`get_settings` 답)
    effort: Option<AppliedEffort>,
    /// effort를 다시 물을 턴 끝 수: `/effort`·`/model` 질문을 보내면 `process.rs`가 [`SETTINGS_ASKS`]로 둔다. 턴 끝마다 하나씩 쓴다
    settings_asks: Arc<AtomicU8>,
    /// 이번 턴의 `conversation_reset.trigger` (`/clear` 등). 턴 끝에 대화 id와 같이 알리고 비운다
    reset_trigger: Option<String>,
    /// porchr가 보낸 글 (`process.rs`와 같이 쥔다, [`SentPrompts`])
    sent: SentPrompts,
    /// 이번 턴에 본 `rate_limit_event` `rejected`의 (풀리는 시각, 종류)
    rejected: Option<(u64, Option<String>)>,
    /// 이번 턴의 본 에이전트가 사용량 한도 오류(`error: "rate_limit"`)로 멈췄다: (풀리는 시각, 종류)
    limit_hit: Option<(u64, Option<String>)>,
    /// Claude Code 자기 설정 `autoContinueAtUsageLimit` (`get_settings` 답의 설정 파일들). 어디에도 없으면 None
    cli_auto_continue: Option<bool>,
    /// 턴마다의 토큰 (porchr#28): 그 턴의 본 고리 모델을 따라가다 턴 끝에 그 턴의 몫을 `turn_ended.tokens`로
    tokens: crate::tokens::TurnTokenCounter,
    /// 다음 턴 끝 줄의 `model_usage_since_last_result` 모델 차례 (`process.rs`가 받은 줄 그대로에서 읽어 [`Self::result_line`]으로 넣는다)
    since_order: Option<Vec<String>>,
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

impl ClaudeNormalizer {
    pub fn new(cwd: PathBuf, interrupt_sent: Arc<AtomicBool>) -> Self {
        Self {
            cwd,
            model: ModelNow::default(),
            context: ContextUsage::default(),
            last_init: None,
            init_commands: None,
            models: None,
            init_names: None,
            init_skills: vec![],
            last_commands: None,
            interrupt_sent,
            streamed: HashSet::new(),
            streaming_id: None,
            turn_chars: TurnChars::default(),
            tasks: Tasks::default(),
            effort: None,
            settings_asks: Arc::new(AtomicU8::new(0)),
            reset_trigger: None,
            sent: Arc::new(Mutex::new(Sent::default())),
            rejected: None,
            limit_hit: None,
            cli_auto_continue: None,
            tokens: Default::default(),
            since_order: None,
        }
    }

    /// 받은 턴 끝(`result`) 줄 그대로: 그 턴의 모델마다의 토큰을 CLI가 준 차례로 (읽은 `Value`는 이름 차례로 다시 늘어놓는다, porchr#28).
    /// 그 줄을 [`Self::on_out`]에 넘기기 바로 전에 부른다
    pub fn result_line(&mut self, line: &str) {
        self.since_order = crate::tokens::since_order(line);
    }

    /// porchr가 보낸 글 (`process.rs`와 같이 쥔다)
    pub fn with_sent_prompts(mut self, sent: SentPrompts) -> Self {
        self.sent = sent;
        self
    }

    /// porchr가 보낸 글의 되돌림인가: 되돌림이고, 다른 세션이 보낸 글이 아니고, 글이 porchr가 보낸 글 하나와 같다.
    /// 같으면 그 글과 그 앞의 것(되돌림이 없는 로컬 명령의 글)을 지운다. 로컬 명령 출력(`<local-command-stdout>…`)처럼 porchr가
    /// 보내지 않은 되돌림은 같은 글이 없어 그대로 보인다 (그 줄은 인자와 상관없이 되돌림 표시가 붙어 온다).
    /// 마지막으로 보낸 글의 되돌림이면 그 uuid를 둔다 (porchr#27, [`Sent::last_echo`])
    fn take_own_echo(&mut self, v: &Value) -> bool {
        if !is_replay(v) || str_of(&v["origin"], "kind") == Some("peer") {
            return false;
        }
        let Some(key) = EchoKey::of(&v["message"]["content"]) else { return false };
        let mut s = self.sent.lock().unwrap();
        match s.queue.iter().position(|q| *q == key) {
            Some(i) => {
                s.queue.drain(..=i);
                if s.queue.is_empty() {
                    // 되감기는 글로 찾는다: 그림을 붙인 질문도 그 글 블록
                    s.last_echo = str_of(v, "uuid").map(|u| (key.text().to_string(), u.to_string()));
                    s.awaiting_echo = false;
                }
                true
            }
            None => false,
        }
    }

    /// `/effort`·`/model` 질문을 보냈을 때 채우는 수 (`process.rs`와 같이 쥔다)
    pub fn with_settings_asks(mut self, asks: Arc<AtomicU8>) -> Self {
        self.settings_asks = asks;
        self
    }

    /// 프로세스가 끝났다: 도는 백그라운드 작업이 없어진다 (보인 목록이 있었으면 빈 목록을 낸다)
    pub fn on_exit(&mut self) -> Vec<Out> {
        self.tasks.listed.clear();
        self.tasks.changed().map(|p| Out::Event(EventBody::SessionState(p))).into_iter().collect()
    }

    pub fn on_out(&mut self, v: &Value) -> Vec<Out> {
        self.on_out_at(v, Instant::now())
    }

    /// 받은 줄 하나를 `now`에 받은 것으로 바꾼다 (이번 턴의 응답 길이를 묶는 시각, 시험은 시각을 넣는다)
    pub(crate) fn on_out_at(&mut self, v: &Value, now: Instant) -> Vec<Out> {
        // porchr가 보낸 글의 되돌림: 같은 내용. 보낸 글은 porchr가 이미 남겼다
        // (`user_message_chunk`·`session_message`, 원본 `in` 줄)
        if self.take_own_echo(v) {
            return vec![];
        }
        let parent = str_of(v, "parent_tool_use_id").map(String::from);
        let mut outs = self.dispatch(v, parent.is_some(), now);
        // 모르면 보인다 (출력은 버리지 않는다)
        if outs.is_empty() && !is_listed(v) {
            outs.push(Out::Event(agent_output(AgentOutputKind::Unlisted, source_of(v), None, v.clone())));
        }
        if let Some(p) = parent {
            for o in &mut outs {
                set_parent(o, &p);
            }
        }
        outs
    }

    fn dispatch(&mut self, v: &Value, sub: bool, now: Instant) -> Vec<Out> {
        let ev = |b: EventBody| vec![Out::Event(b)];
        // stdout의 JSON 아닌 줄 (process.rs가 `{"_raw": 줄}`로 넘긴다)
        if let Some(line) = str_of(v, "_raw") {
            return ev(agent_output(AgentOutputKind::Unlisted, "stdout".into(), Some(line.to_string()), Value::String(line.to_string())));
        }
        match (str_of(v, "type"), str_of(v, "subtype")) {
            (Some("control_request"), _) => self.control_request(v),
            (Some("control_cancel_request"), _) => match str_of(v, "request_id") {
                Some(r) => vec![Out::Withdrawn(r.to_string())],
                None => vec![],
            },
            (Some("system"), Some("init")) => {
                // 모델이 바뀌면 effort도 바뀔 수 있다 (모델마다 기본값·지원이 다르다). 바뀜은 `init`의 모델로 본다: 답한 모델이
                // 달라진 것(plan 모드)은 아니다
                let before = self.model.init.clone();
                self.tokens.init(str_of(v, "model"));
                let mut outs: Vec<Out> = self.init(v).into_iter().map(Out::Event).collect();
                if before.is_some() && before.as_deref() != str_of(v, "model") {
                    outs.push(Out::Request(GET_SETTINGS));
                    outs.push(Out::Request(GET_CONTEXT_USAGE));
                }
                outs
            }
            // 백그라운드 작업: 목록은 통째로, 띄운 도구 호출·진행은 붙인다
            (Some("system"), Some("background_tasks_changed")) => self.tasks.set(&v["tasks"]).map(|p| Out::Event(EventBody::SessionState(p))).into_iter().collect(),
            (Some("system"), Some(s @ ("task_started" | "task_progress"))) => {
                self.tasks.note(v, s == "task_progress").map(|p| Out::Event(EventBody::SessionState(p))).into_iter().collect()
            }
            // 스킬을 다시 읽는 등으로 명령 목록이 바뀌었다 (initialize 답과 같은 모양)
            (Some("system"), Some("commands_changed")) if v["commands"].is_array() => {
                self.init_commands = Some(initialize_commands(&v["commands"]));
                self.commands_event().map(Out::Event).into_iter().collect()
            }
            // 권한 모드가 바뀌었다 (세션 동안 허용, 계획 승인 뒤 등)
            // CLI가 스스로 바꾼 권한 모드는 모델을 바꿀 수 있다 (계획 모드의 모델 등): 모델·effort를 다시 묻는다 (코어가 agent spec과 맞댄다)
            (Some("system"), Some("status")) => match str_of(v, "permissionMode").and_then(|mode| self.mode_changed(mode)) {
                Some(p) => vec![Out::Event(EventBody::SessionState(p)), Out::Request(GET_SETTINGS)],
                None => vec![],
            },
            (Some("system"), Some("permission_denied")) => ev(EventBody::ToolCallUpdate(ToolCallUpdate {
                tool_call_id: str_of(v, "tool_use_id").unwrap_or_default().to_string(),
                status: Some(ToolCallStatus::Failed),
                content: str_of(v, "message").map(|m| vec![tools::text_content(m.to_string())]),
                ..Default::default()
            })),
            // 백그라운드 작업(명령·서브에이전트)이 끝났다. 글은 Claude Code가 쓴 요약 그대로
            (Some("system"), Some("task_notification")) => {
                self.tasks.ended(v);
                ev(agent_output(AgentOutputKind::TaskNotification, source_of(v), str_of(v, "summary").map(String::from), v.clone()))
            }
            (Some("system"), Some("hook_response")) if !hook_is_empty(v) => {
                ev(agent_output(AgentOutputKind::Hook, source_of(v), hook_text(v), v.clone()))
            }
            (Some("stream_event"), _) => self.stream_event(v, sub, now),
            (Some("assistant"), _) => {
                // 사용량 한도 오류로 멈춘 본 에이전트 (2.1.322: `model: "<synthetic>"`, 글은 Claude Code의 한도 안내 그대로 보인다).
                // 사용량 한도인 것만 (`api_error: usage_limit_reached` 또는 구독 한도 정보가 rejected): 다른 429는 아니다
                let info = &v["api_error_params"]["rate_limit_info"];
                let usage = str_of(v, "api_error") == Some("usage_limit_reached") || str_of(info, "status") == Some("rejected");
                if !sub && str_of(v, "error") == Some("rate_limit") && usage {
                    self.limit_hit = info["resetsAt"].as_u64().map(|t| (t, str_of(info, "rateLimitType").map(String::from))).or_else(|| self.rejected.clone());
                }
                // 본 에이전트의 답이 쓴 모델이 머리줄의 모델, 그 답의 usage가 문맥 사용량
                let model = if sub { None } else { self.answered_by(v) };
                let context = if sub { None } else { self.answer_context(v) };
                if !sub {
                    self.tokens.answer(str_of(&v["message"], "model"));
                }
                let mut outs: Vec<Out> = model.map(|p| Out::Event(EventBody::SessionState(p))).into_iter().collect();
                outs.extend(self.assistant(v, sub).into_iter().map(Out::Event));
                outs.extend(context.map(|u| Out::Event(EventBody::UsageUpdate(u))));
                outs
            }
            // 되돌림 (`--replay-user-messages`): porchr가 보낸 것은 on_out이 먼저 뺐다. 다른 세션·서브에이전트가 보낸 글이면 받은 글.
            // 그 밖의 되돌림(CLI가 스스로 넣은 글, 로컬 명령 출력)은 되돌림이 아닌 user 줄과 같이 다룬다
            (Some("user"), _) if is_replay(v) && str_of(&v["origin"], "kind") == Some("peer") => ev(peer_message(v)),
            (Some("user"), _) => user_message(v).into_iter().map(Out::Event).collect(),
            (Some("rate_limit_event"), _) => {
                let info = &v["rate_limit_info"];
                if str_of(info, "status") == Some("rejected") {
                    if let Some(t) = info["resetsAt"].as_u64() {
                        self.rejected = Some((t, str_of(info, "rateLimitType").map(String::from)));
                    }
                }
                ev(rate_limit(v))
            }
            // 다음 질문 짐작 (`--prompt-suggestions`). 턴이 끝난 뒤에 온다
            (Some("prompt_suggestion"), _) => match str_of(v, "suggestion").map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => ev(EventBody::PromptSuggestion(porchr_proto::PromptSuggestion { suggestion: s.to_string() })),
                None => vec![],
            },
            // 우리가 보낸 initialize의 답 (명령 목록이 든 답은 이것뿐이다). 지금 권한 모드(`current_permission_mode`, 2.1.323)도
            // 온다: 첫 턴 전에도 머리줄에 실제 모드
            // 모델 목록(`models[]`)도 이 답에만 온다: `init`이 먼저 왔으면 그 모델의 표시 이름을 여기서 낸다
            // 우리가 보낸 get_context_usage의 답: 문맥 창 크기. 오류 답(이 요청을 모르는 CLI)은 조용히 넘긴다 (제어 줄)
            (Some("control_response"), _) if str_of(&v["response"], "request_id").is_some_and(|r| r.starts_with(CONTEXT_USAGE_RID)) => {
                self.context_window_answer(&v["response"]).map(|u| Out::Event(EventBody::UsageUpdate(u))).into_iter().collect()
            }
            (Some("control_response"), _) if v["response"]["response"]["commands"].is_array() => {
                let r = &v["response"]["response"];
                self.init_commands = Some(initialize_commands(&r["commands"]));
                let mut p = str_of(r, "current_permission_mode").and_then(|m| self.mode_changed(m)).unwrap_or_default();
                p.model_name = self.models_listed(&r["models"]);
                let state = (!p.is_empty()).then(|| Out::Event(EventBody::SessionState(p)));
                // 고를 수 있는 모델: 그 CLI가 준 차례·값 그대로 (코어가 기억해 새 세션에도 낸다)
                let models = agent_models(&r["models"]);
                // 그 목록을 알린 CLI가 로그인했나 (로그인하지 않은 계정이 받은 줄어든 목록이면 코어가 기억한 목록을 덮지 않는다)
                let login = account_login(&r["account"]);
                let models = (!models.is_empty()).then(|| Out::Event(EventBody::AvailableModels(porchr_proto::AvailableModels { models, login })));
                state.into_iter().chain(self.commands_event().map(Out::Event)).chain(models).collect()
            }
            // 세션 이름이 바뀌었다: 글이 없는 상태 신호 (STATUS_SYSTEM). 코어에 알린다
            (Some("system"), Some("session_title_changed")) => match str_of(v, "title") {
                Some(t) => vec![Out::TitleChanged(t.to_string())],
                None => vec![],
            },
            // 우리가 보낸 mcp_status의 답
            (Some("control_response"), _) if v["response"]["response"]["mcpServers"].is_array() => {
                self.mcp_status(&v["response"]["response"]["mcpServers"]).map(|p| Out::Event(EventBody::SessionState(p))).into_iter().collect()
            }
            // 우리가 보낸 get_settings의 답: 다음 메시지가 쓸 effort. 그 프로세스에서 `init`도 답도 아직 없으면 머리줄의
            // 모델은 CLI가 정한 모델 `applied.model` (띄울 때 이미 `claude-opus-5-5` 같은 실제 id다. `effective.model`은 설정 파일의 별칭이라
            // 쓰지 않는다). 다시 물은 답(`/effort`·`/model` 뒤, 모델이 바뀐 턴)은 `applied.model`이 앞 답과 달라졌을 때만(`/model`) 머리줄을
            // 바꾼다: 같으면 `init`·답으로 정한 모델(plan 모드에서 답한 모델)을 덮지 않는다
            (Some("control_response"), _) if v["response"]["response"]["applied"].is_object() => {
                let applied = &v["response"]["response"]["applied"];
                self.cli_auto_continue = auto_continue_setting(&v["response"]["response"]["sources"]);
                let mut p = self.applied_effort(applied).unwrap_or_default();
                if let Some(m) = str_of(applied, "model") {
                    let before = self.model.applied.replace(m.to_string());
                    let changed = before.is_some_and(|b| b != m);
                    if let Some(shown) = (!self.model.known || changed).then(|| self.show_model(m)).flatten() {
                        (p.model, p.model_name) = (shown.model, shown.model_name);
                    }
                }
                let reported = Out::SettingsReported { model: str_of(applied, "model").map(String::from), effort: reported_effort(applied) };
                (!p.is_empty()).then(|| Out::Event(EventBody::SessionState(p))).into_iter().chain([reported]).collect()
            }
            // 새 대화를 열었다 (`/clear`). 글이 없는 상태 신호: 까닭만 기억해 턴 끝에 대화 id와 같이 알린다
            (Some("conversation_reset"), _) => {
                self.reset_trigger = str_of(v, "trigger").map(String::from);
                vec![]
            }
            // Claude Code가 보낸 글보다 먼저 처리한 스스로 연 턴의 빈 끝: 그 글의 턴 끝이 아니다 (상태로만, 원본에는 남는다)
            (Some("result"), _) if self.self_turn_before_prompt(v) => vec![],
            (Some("result"), _) => {
                // 보낸 글의 턴이 끝났거나(그 글의 차례), 되돌림이 없는 로컬 명령이 끝났다
                self.sent.lock().unwrap().awaiting_echo = false;
                let trigger = self.reset_trigger.take();
                // 사용량 한도로 끝난 턴: 본 에이전트가 한도 오류로 멈췄거나, 결과가 그렇다고 하면 그 턴에 본 rejected
                let rejected = self.rejected.take();
                let hit = self.limit_hit.take().or_else(|| rejected.filter(|_| str_of(v, "api_error") == Some("usage_limit_reached")));
                let mut outs: Vec<Out> = vec![];
                for e in self.result(v) {
                    if let EventBody::TurnEnded(t) = &e {
                        if let Some((resets_at, limit_type)) = hit.clone().filter(|_| t.is_error && t.stop_reason != "cancelled") {
                            outs.push(Out::UsageLimited(UsageLimitHit { resets_at, limit_type, cli_setting: self.cli_auto_continue, continue_text: USAGE_LIMIT_CONTINUE.into() }));
                        }
                    }
                    // 대화 id는 턴 끝 바로 앞에: 코어가 그 턴 끝을 앞 세션에 남기고 가른다
                    if let (EventBody::TurnEnded(_), Some(id)) = (&e, str_of(v, "session_id")) {
                        outs.push(Out::Conversation { agent_session_id: id.to_string(), trigger: trigger.clone() });
                    }
                    outs.push(Out::Event(e));
                }
                // `/effort`·`/model` 뒤의 턴이 끝났다: effort와 문맥 창 크기(`/model`이면 모델이 바뀌었다)를 다시 묻는다
                if self.settings_asks.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                    outs.push(Out::Request(GET_SETTINGS));
                    outs.push(Out::Request(GET_CONTEXT_USAGE));
                }
                outs
            }
            // 그 밖은 is_listed가 정한다 (목록에 없으면 on_out이 agent_output으로 낸다)
            _ => vec![],
        }
    }

    /// Claude Code가 스스로 연 턴(백그라운드 작업 알림·다른 Claude 세션의 글: `result.origin.kind`)이 모델을 부르지 않고(`num_turns` 0)
    /// 끝났는데, porchr가 마지막으로 보낸 글을 아직 처리하기 시작하지 않았나 (porchr#80). 백그라운드 작업 중에 닫은 세션을 이어 띄우면
    /// Claude Code(2.1.335)는 받은 글보다 먼저 멈춘 작업의 알림(`task_notification` stopped)을 처리하고 빈 `result`(`origin`
    /// `task-notification`)를 낸 뒤에야 그 글을 되돌리고 처리한다: 그 끝을 보낸 글의 턴 끝으로 받으면 그 턴이 답 없이 끝난다.
    /// 오류로 끝났거나 porchr가 턴을 멈췄으면 늘 턴 끝이다
    fn self_turn_before_prompt(&self, v: &Value) -> bool {
        matches!(str_of(&v["origin"], "kind"), Some("task-notification" | "peer"))
            && v["num_turns"].as_u64() == Some(0)
            && v["is_error"].as_bool() != Some(true)
            && !self.interrupt_sent.load(Ordering::SeqCst)
            && self.sent.lock().unwrap().awaiting_echo
    }

    fn control_request(&self, v: &Value) -> Vec<Out> {
        let rid = v["request_id"].clone();
        let req = &v["request"];
        let subtype = str_of(req, "subtype").unwrap_or("");
        if subtype != "can_use_tool" {
            // 무엇을 물었고 porchr가 무엇이라 답했는지 보이게 한다 (porchr가 에이전트에 보낸 것은 사용자가 확인할 수 있다)
            let mut shown = agent_output(AgentOutputKind::UnsupportedRequest, format!("control_request/{subtype}"), Some(subtype.to_string()), v.clone());
            if let EventBody::AgentOutput(a) = &mut shown {
                a.meta = Some(json!({"porchr": {"reply": unsupported_reply(&rid, subtype)}}));
            }
            return vec![Out::Unsupported { request_id: rid, subtype: subtype.to_string() }, Out::Event(shown)];
        }
        let name = str_of(req, "tool_name").unwrap_or_default();
        let input = req.get("input").cloned().unwrap_or(Value::Null);
        let request_id = rid.as_str().unwrap_or_default().to_string();
        let tool_call_id = str_of(req, "tool_use_id").map(String::from).unwrap_or_else(|| request_id.clone());
        if name == "AskUserQuestion" {
            if let Some((request, data)) = questions::elicitation(&request_id, &tool_call_id, &input) {
                return vec![Out::ElicitationRequested(request, data)];
            }
            // 모르는 모양이면 권한 요청으로 보여 준다 (거절하면 claude가 알아서 넘어간다)
        }
        let original = req.get("permission_suggestions").cloned().unwrap_or(Value::Null);
        let desc = tools::describe(name, &input, &self.cwd);
        // "이번 세션 동안" 답마다 claude에 돌려줄 제안 (답 id → updatedPermissions)
        let mut by_option = serde_json::Map::new();
        let options = if name == "ExitPlanMode" {
            // 계획 승인: 승인하면 claude가 default 모드로 돌아간다. "편집은 묻지 않기"는 acceptEdits로 바꾼다
            by_option.insert("allow_session".into(), json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]));
            vec![
                option("allow", &t!("claude.plan_allow"), PermissionOptionKind::AllowOnce),
                option("allow_session", &t!("claude.plan_allow_session"), PermissionOptionKind::AllowAlways),
                option("reject", &t!("claude.plan_reject"), PermissionOptionKind::RejectOnce),
            ]
        } else {
            let mut options = vec![option("allow", &t!("claude.option_allow"), PermissionOptionKind::AllowOnce)];
            for (id, label, suggestions) in session_options(&original) {
                options.push(option(id, &label, PermissionOptionKind::AllowAlways));
                by_option.insert(id.into(), suggestions);
            }
            options.push(option("reject", &t!("claude.option_reject"), PermissionOptionKind::RejectOnce));
            options
        };
        let request = PermissionRequest {
            request_id,
            tool_call: ToolCallUpdate {
                tool_call_id,
                title: Some(desc.title),
                name: Some(name.to_string()),
                kind: Some(desc.kind),
                content: (!desc.content.is_empty()).then_some(desc.content),
                locations: (!desc.locations.is_empty()).then_some(desc.locations),
                raw_input: Some(input.clone()),
                ..Default::default()
            },
            options,
            meta: Some(json!({"claude": {
                "description": req.get("description"),
                "displayName": req.get("display_name"),
                "permissionSuggestions": original,
            }})),
        };
        vec![Out::PermissionRequested(request, json!({"input": input, "suggestions": by_option}))]
    }

    /// `status`의 권한 모드 (`initialize` 답, `set_permission_mode` 답도). 바뀌었을 때만 낸다
    pub fn mode_changed(&mut self, mode: &str) -> Option<SessionStatePatch> {
        let init = self.last_init.get_or_insert_with(InitSummary::default);
        if init.permission_mode.as_deref() == Some(mode) {
            return None;
        }
        init.permission_mode = Some(mode.to_string());
        Some(SessionStatePatch { permission_mode: Some(mode.to_string()), ..Default::default() })
    }

    /// `initialize` 답의 모델 목록을 기억한다. 머리줄의 모델을 이미 냈으면 그 표시 이름 (앞에 낸 것과 다를 때만)
    fn models_listed(&mut self, models: &Value) -> Option<String> {
        let models = self.models.insert(model_choices(models));
        let name = display_name(models, self.model.shown.as_deref()?)?;
        if self.model.name.as_ref() == Some(&name) {
            return None;
        }
        self.model.name = Some(name.clone());
        Some(name)
    }

    /// 머리줄의 모델을 바꾼다. 바뀌었으면 모델과 표시 이름을 한 patch로: 이름이 없는 모델이면 이름 없이
    /// (받는 쪽은 `model`이 든 patch의 `model_name`으로 바꾼다)
    fn show_model(&mut self, model: &str) -> Option<SessionStatePatch> {
        if self.model.shown.as_deref() == Some(model) {
            return None;
        }
        let name = self.models.as_deref().and_then(|list| display_name(list, model));
        self.model.shown = Some(model.to_string());
        self.model.name.clone_from(&name);
        Some(SessionStatePatch { model: Some(model.to_string()), model_name: name, ..Default::default() })
    }

    /// 본 에이전트의 답(assistant `message.model`)이 쓴 모델. 사용량 한도 안내 같은 `<synthetic>` 답은 모델이 아니다
    fn answered_by(&mut self, v: &Value) -> Option<SessionStatePatch> {
        let m = str_of(&v["message"], "model").filter(|m| !m.is_empty() && *m != "<synthetic>")?;
        self.model.known = true;
        self.show_model(m)
    }

    /// `get_settings` 답의 effort. 바뀌었을 때만 낸다. `effort` 칸이 없으면(그 칸을 모르는 CLI) 모르는 것이라 내지 않는다
    fn applied_effort(&mut self, applied: &Value) -> Option<SessionStatePatch> {
        let level = match applied.get("effort")? {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return None,
        };
        let now = AppliedEffort { level };
        if self.effort.as_ref() == Some(&now) {
            return None;
        }
        self.effort = Some(now.clone());
        Some(SessionStatePatch { effort: Some(now), ..Default::default() })
    }

    /// MCP 연결 상태가 바뀌었으면 낸다 (`mcp_status` 답, init과 같은 모양 `{name, status}`)
    fn mcp_status(&mut self, servers: &Value) -> Option<SessionStatePatch> {
        let mut now: Vec<McpServerStatus> = servers
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| McpServerStatus { name: str_of(s, "name").unwrap_or("?").into(), status: str_of(s, "status").unwrap_or("?").into() })
            .collect();
        now.sort();
        let init = self.last_init.get_or_insert_with(InitSummary::default);
        if init.mcp_servers.as_ref() == Some(&now) {
            return None;
        }
        init.mcp_servers = Some(now.clone());
        Some(SessionStatePatch { mcp_servers: Some(now), ..Default::default() })
    }

    /// init은 턴마다 온다 (실제 claude가 그렇게 보낸다). 바뀐 필드만 낸다. 슬래시 명령 목록이 바뀌면 그것도 낸다
    fn init(&mut self, v: &Value) -> Vec<EventBody> {
        let mut mcp: Vec<McpServerStatus> = v["mcp_servers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| McpServerStatus { name: str_of(s, "name").unwrap_or("?").into(), status: str_of(s, "status").unwrap_or("?").into() })
            .collect();
        mcp.sort();
        let now = InitSummary {
            permission_mode: str_of(v, "permissionMode").map(String::from),
            login: str_of(v, "apiKeySource").map(|s| if s == "none" { "subscription".to_string() } else { format!("api_key:{s}") }),
            tools: Some(v["tools"].as_array().map(|a| a.len() as u32).unwrap_or(0)),
            mcp_servers: Some(mcp),
            agent_version: str_of(v, "claude_code_version").map(String::from),
        };
        let o = self.last_init.replace(now.clone()).unwrap_or_default();
        let mut p = SessionStatePatch::default();
        // 머리줄의 모델: 그 프로세스의 앞 `init`과 달라졌을 때만 (`/model`, 프로세스의 첫 `init`). 같으면 답한 모델(plan 모드)을 덮지 않는다
        if let Some(m) = str_of(v, "model") {
            let changed = self.model.init.as_deref() != Some(m);
            self.model.init = Some(m.to_string());
            self.model.known = true;
            if let Some(shown) = changed.then(|| self.show_model(m)).flatten() {
                (p.model, p.model_name) = (shown.model, shown.model_name);
            }
        }
        if o.permission_mode != now.permission_mode {
            p.permission_mode = now.permission_mode.clone();
        }
        if o.login != now.login {
            p.login = now.login.clone();
        }
        if o.tools != now.tools {
            p.tools = now.tools;
        }
        if o.mcp_servers != now.mcp_servers {
            p.mcp_servers = now.mcp_servers.clone();
        }
        if o.agent_version != now.agent_version {
            p.agent_version = now.agent_version.clone();
        }
        let mut out = vec![];
        if !p.is_empty() {
            out.push(EventBody::SessionState(p));
        }
        self.init_names = Some(v["slash_commands"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect());
        self.init_skills = v["skills"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        out.extend(self.commands_event());
        out
    }

    /// `initialize`의 목록에 `init`에만 있는 이름(그 뒤 생긴 스킬 등)을 더한다. 바뀌었을 때만 낸다
    fn commands_event(&mut self) -> Option<EventBody> {
        self.init_names.as_ref()?;
        let mut list: Vec<AvailableCommand> = self.init_commands.clone().unwrap_or_default();
        for name in self.init_names.iter().flatten() {
            if !list.iter().any(|c| &c.name == name || c.aliases().contains(&name.as_str())) {
                list.push(AvailableCommand::named(name.clone()));
            }
        }
        // `__remote-workflow` 같은 안쪽 명령은 사람이 고를 것이 아니다
        list.retain(|c| !c.name.starts_with("__"));
        // 스킬 표시: init의 skills에 이름이나 별칭이 있으면 (글 가운데 /이름은 스킬만 모델이 쓴다. 실제 claude로 확인 2026-11-04)
        let skills = &self.init_skills;
        list = list
            .into_iter()
            .map(|c| {
                let skill = skills.contains(&c.name) || c.aliases().iter().any(|a| skills.iter().any(|s| s == a));
                c.with_skill(skill)
            })
            .collect();
        if self.last_commands.as_ref() == Some(&list) {
            return None;
        }
        self.last_commands = Some(list.clone());
        Some(EventBody::AvailableCommandsUpdate(AvailableCommandsUpdate { available_commands: list }))
    }

    #[cfg(test)]
    fn clone_streamed_contains(&self, key: &str) -> bool {
        self.streamed.contains(key)
    }

    /// 글·생각 조각 (흘려 받은 메시지 id를 기억한다). 본 에이전트(`sub`가 아닌)의 줄은 이번 턴의 응답 길이로도 센다 ([`TurnChars`])
    fn stream_event(&mut self, v: &Value, sub: bool, now: Instant) -> Vec<Out> {
        let ev = &v["event"];
        let chars = |n: Option<u64>| n.map(Out::TurnProgress).into_iter().collect::<Vec<_>>();
        match str_of(ev, "type") {
            Some("message_start") => {
                self.streaming_id = str_of(&ev["message"], "id").map(String::from);
                if !sub {
                    self.turn_chars.message_start();
                }
                vec![]
            }
            Some("content_block_start") if !sub => {
                self.turn_chars.block_start();
                vec![]
            }
            Some("message_delta") if !sub => {
                if let Some(n) = ev["usage"]["output_tokens"].as_u64() {
                    self.turn_chars.output_tokens(n);
                }
                chars(self.turn_chars.tick(now))
            }
            Some("content_block_stop" | "message_stop") if !sub => chars(self.turn_chars.send(now)),
            Some("content_block_delta") => {
                let delta = &ev["delta"];
                let (kind, text) = match str_of(delta, "type") {
                    Some("text_delta") => ("text", str_of(delta, "text")),
                    Some("thinking_delta") => ("thinking", str_of(delta, "thinking")),
                    // 도구 입력·서명 조각은 이벤트로 넘기지 않는다 (입력은 마지막 `tool_use`에 전부 온다). 응답 길이로만 센다
                    Some("input_json_delta") => ("input", str_of(delta, "partial_json")),
                    Some("signature_delta") => ("signature", str_of(delta, "signature")),
                    _ => return vec![],
                };
                let mut out = vec![];
                if matches!(kind, "text" | "thinking") {
                    let message_id = str_of(v, "api_message_id").map(String::from).or_else(|| self.streaming_id.clone());
                    if let Some(id) = &message_id {
                        self.streamed.insert(format!("{id}/{kind}"));
                    }
                    match text.filter(|t| !t.is_empty()) {
                        Some(t) if kind == "text" => out.push(Out::Event(EventBody::AgentMessageChunk(ContentChunk::text(t, message_id)))),
                        Some(t) => out.push(Out::Event(EventBody::AgentThoughtChunk(ContentChunk::text(t, message_id)))),
                        None => {}
                    }
                }
                // 서브에이전트 안쪽(`parent_tool_use_id`가 있는 줄)은 세지 않는다
                if !sub {
                    let t = text.unwrap_or("");
                    match kind {
                        "thinking" => self.turn_chars.thinking(delta["estimated_tokens"].as_u64(), t),
                        "signature" => self.turn_chars.signature(t),
                        _ => self.turn_chars.text(t),
                    }
                    out.extend(chars(self.turn_chars.tick(now)));
                }
                out
            }
            _ => vec![],
        }
    }

    /// assistant 메시지: 도구 호출, 흘려 받지 않은 글·생각 (로컬 명령 출력 `<synthetic>`, 서브에이전트), 그 밖의 블록
    fn assistant(&self, v: &Value, sub: bool) -> Vec<EventBody> {
        let message_id = str_of(&v["message"], "id").map(String::from);
        let mut out = vec![];
        for b in content_blocks(v) {
            match str_of(b, "type") {
                Some(kind @ ("text" | "thinking")) => {
                    if message_id.as_ref().is_some_and(|id| self.streamed.contains(&format!("{id}/{kind}"))) {
                        continue;
                    }
                    let Some(t) = str_of(b, kind).filter(|t| !t.is_empty()) else { continue };
                    let chunk = ContentChunk::text(t, message_id.clone());
                    out.push(if kind == "text" { EventBody::AgentMessageChunk(chunk) } else { EventBody::AgentThoughtChunk(chunk) });
                }
                Some("tool_use") => out.extend(self.tool_use(b, sub)),
                other => out.push(agent_output(AgentOutputKind::Unlisted, format!("assistant/{}", other.unwrap_or("?")), None, b.clone())),
            }
        }
        out
    }

    fn tool_use(&self, b: &Value, sub: bool) -> Vec<EventBody> {
        let name = str_of(b, "name").unwrap_or_default();
        let input = b.get("input").cloned().unwrap_or(Value::Null);
        let d = tools::describe(name, &input, &self.cwd);
        let mut out = vec![EventBody::ToolCall(ToolCall {
            tool_call_id: str_of(b, "id").unwrap_or_default().to_string(),
            title: d.title,
            name: Some(name.to_string()),
            kind: Some(d.kind),
            status: Some(ToolCallStatus::Pending),
            content: d.content,
            locations: d.locations,
            raw_input: Some(input.clone()),
            raw_output: None,
            meta: None,
        })];
        // 서브에이전트의 할 일 목록은 본 에이전트 목록(plan)을 덮지 않는다. 도구 호출에 원래 입력이 남는다
        if name == "TodoWrite" && !sub {
            if let Some(plan) = tools::todo_plan(&input) {
                out.push(EventBody::Plan(plan));
            }
        }
        out
    }

    fn result(&mut self, v: &Value) -> Vec<EventBody> {
        let mut out = vec![];
        if let Some(u) = self.result_context(v) {
            out.push(EventBody::UsageUpdate(u));
        }
        let subtype = str_of(v, "subtype").unwrap_or("unknown");
        let interrupted = self.interrupt_sent.swap(false, Ordering::SeqCst);
        let stop_reason = if interrupted && subtype == "error_during_execution" {
            "cancelled"
        } else {
            match (str_of(v, "stop_reason"), subtype) {
                (Some(r @ ("end_turn" | "max_tokens" | "refusal")), _) => r,
                (_, "success") => "end_turn",
                (_, "error_max_turns") => "max_turn_requests",
                _ => "error",
            }
        };
        // 오류 글은 받은 그대로 (문자열이 아닌 것은 JSON 글로)
        let errors: Vec<String> =
            v["errors"].as_array().into_iter().flatten().map(|e| e.as_str().map(String::from).unwrap_or_else(|| e.to_string())).collect();
        out.push(EventBody::TurnEnded(TurnEnded {
            stop_reason: stop_reason.to_string(),
            is_error: v["is_error"].as_bool().unwrap_or(false) && stop_reason != "cancelled",
            num_turns: v["num_turns"].as_u64(),
            cost_estimate_usd: v["total_cost_usd"].as_f64(),
            errors: (!errors.is_empty()).then_some(errors),
            tokens: self.tokens.result(v, self.since_order.take().as_deref()),
            // 사용량 한도로 끝난 턴은 코어가 적는다 (어댑터는 턴 끝 앞에 따로 알린다)
            usage_limit: false,
        }));
        self.streamed.clear();
        self.streaming_id = None;
        // 다음 턴은 0부터 센다 (턴 끝에 0을 따로 내지 않는다: 받는 쪽은 턴 동안 온 값만 쓴다)
        self.turn_chars = TurnChars::default();
        out
    }

    /// 본 에이전트의 답(서브에이전트·`<synthetic>`은 빼고)의 문맥 사용량 ([`ContextUsage`]). 그 모델의 창을 아직 모르면
    /// (`get_context_usage` 답도 `result`도 받기 전) 기억만 하고 내지 않는다
    fn answer_context(&mut self, v: &Value) -> Option<UsageUpdate> {
        let m = &v["message"];
        let model = str_of(m, "model").filter(|m| !m.is_empty() && *m != "<synthetic>")?;
        let usage = &m["usage"];
        let last = usage["iterations"].as_array().and_then(|a| a.last()).unwrap_or(usage);
        let parts: Vec<u64> = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].iter().filter_map(|k| last[*k].as_u64()).collect();
        if parts.is_empty() {
            return None;
        }
        self.context.last = Some((model.to_string(), parts.iter().sum()));
        self.context_update()
    }

    /// 턴 끝: 모델마다의 창(`modelUsage[모델].contextWindow`, `canonicalModel` 이름으로도)과 누적 비용을 배우고 본 에이전트의 마지막 답으로 낸다
    fn result_context(&mut self, v: &Value) -> Option<UsageUpdate> {
        let models = v["modelUsage"].as_object();
        for (name, u) in models.into_iter().flatten() {
            if let Some(w) = u["contextWindow"].as_u64() {
                self.context.windows.insert(name.clone(), w);
                if let Some(c) = str_of(u, "canonicalModel") {
                    self.context.windows.insert(c.to_string(), w);
                }
            }
        }
        // 모델이 하나뿐이면 그 창이 본 에이전트의 것이다 (답의 모델 id와 칸 이름이 달라도)
        if let (Some((model, _)), Some([(_, u)])) = (&self.context.last, models.map(|m| m.iter().collect::<Vec<_>>()).as_deref()) {
            if let Some(w) = u["contextWindow"].as_u64() {
                self.context.windows.entry(model.clone()).or_insert(w);
            }
        }
        if let Some(amount) = v["total_cost_usd"].as_f64() {
            self.context.cost = Some(Cost { amount, currency: "USD".into() });
        }
        self.context_update()
    }

    /// `get_context_usage` 답: 그 모델의 창 크기 `rawMaxTokens`(없으면 `maxTokens`, `summary`에서는 둘이 같다)를 배우고, 본 에이전트의
    /// 답이 이미 있으면 그것으로 낸다. 쓴 토큰(`totalTokens`)은 쓰지 않는다: 쓴 토큰은 답의 usage (상태줄 셈법). 오류 답·모르는 모양은 없다
    fn context_window_answer(&mut self, r: &Value) -> Option<UsageUpdate> {
        if str_of(r, "subtype") != Some("success") {
            return None;
        }
        let body = &r["response"];
        let size = body["rawMaxTokens"].as_u64().or_else(|| body["maxTokens"].as_u64()).filter(|w| *w > 0)?;
        match str_of(body, "model").filter(|m| !m.is_empty()) {
            // 끝의 `[…]`(`[1m]` 같은 창 표시)를 뗀 이름으로도: 답의 `message.model`과 표기가 달라도 맞게
            Some(m) => {
                // 마지막 답이 지금 모델의 것이다: 뗀 이름도 덮는다 (`/model`로 `[1m]` 판에 바꾼 뒤)
                self.context.windows.insert(m.to_string(), size);
                self.context.windows.insert(base_model(m).to_string(), size);
            }
            None => self.context.unnamed = Some(size),
        }
        self.context_update()
    }

    /// 본 에이전트의 마지막 답과 그 모델의 창으로 낼 값. 창을 모르거나 앞에 낸 값과 같으면 없다
    fn context_update(&mut self) -> Option<UsageUpdate> {
        let (model, used) = self.context.last.clone()?;
        let windows = &self.context.windows;
        let size = windows.get(&model).or_else(|| windows.get(base_model(&model))).copied().or(self.context.unnamed)?;
        let now = UsageUpdate { used, size, cost: self.context.cost.clone() };
        if self.context.sent.as_ref() == Some(&now) {
            return None;
        }
        self.context.sent = Some(now.clone());
        Some(now)
    }
}

fn option(id: &str, name: &str, kind: PermissionOptionKind) -> PermissionOption {
    PermissionOption { option_id: id.into(), name: name.into(), kind }
}

/// claude가 준 제안(`permission_suggestions`)을 "이번 세션 동안" 답으로 나눈다: (답 id, 이름, claude에 돌려줄 제안).
///
/// - **세션 범위로 바꾼다.** 제안의 `destination`이 설정 파일(localSettings 등)이어도 porchr는 Claude 설정 파일에 쓰지 않는다
///   (E3: 이번 세션 동안 묻지 않기)
/// - **규칙과 모드를 나눈다.** Bash 하나를 허용하는 제안에 `setMode acceptEdits`가 같이 올 때가 있다 (2.1.316, `touch`).
///   하나로 묶으면 세션 전체가 편집 자동 허용으로 바뀐다. 그래서 "묻지 않기: Bash(...)"(규칙·폴더)와
///   "편집은 묻지 않기"(모드)를 다른 답으로 낸다 (Claude Code 화면과 같다)
fn session_options(suggestions: &Value) -> Vec<(&'static str, String, Value)> {
    let Some(items) = suggestions.as_array() else { return vec![] };
    let session = |s: &Value| {
        let mut s = s.clone();
        if let Some(o) = s.as_object_mut() {
            o.insert("destination".into(), json!("session"));
        }
        s
    };
    let (modes, rest): (Vec<&Value>, Vec<&Value>) = items.iter().partition(|s| str_of(s, "type") == Some("setMode"));
    let mut out = vec![];
    let rules: Vec<String> = rest
        .iter()
        .filter(|s| str_of(s, "type") == Some("addRules") && str_of(s, "behavior").is_none_or(|b| b == "allow"))
        .flat_map(|s| s["rules"].as_array().cloned().unwrap_or_default())
        .map(|r| match (str_of(&r, "toolName"), str_of(&r, "ruleContent")) {
            (Some(t), Some(c)) => format!("{t}({c})"),
            (Some(t), None) => t.to_string(),
            _ => "?".to_string(),
        })
        .collect();
    let dirs: Vec<String> = rest
        .iter()
        .filter(|s| str_of(s, "type") == Some("addDirectories"))
        .flat_map(|s| s["directories"].as_array().cloned().unwrap_or_default())
        .filter_map(|d| d.as_str().map(String::from))
        .collect();
    if !rest.is_empty() {
        let label = if !rules.is_empty() {
            t!("claude.session_rules", rules = rules.join(", ")).into_owned()
        } else if !dirs.is_empty() {
            t!("claude.session_dirs", dirs = dirs.join(", ")).into_owned()
        } else {
            t!("claude.session_allow").into_owned()
        };
        out.push(("allow_session", label, Value::Array(rest.into_iter().map(session).collect())));
    }
    if !modes.is_empty() {
        let what: Vec<String> = modes
            .iter()
            .filter_map(|s| str_of(s, "mode"))
            .map(|m| if m == "acceptEdits" { t!("claude.mode_accept_edits").into_owned() } else { t!("claude.mode_switch", mode = m).into_owned() })
            .collect();
        let id = if out.is_empty() { "allow_session" } else { "allow_session_mode" };
        out.push((id, t!("claude.session_modes", what = what.join(", ")).into_owned(), Value::Array(modes.into_iter().map(session).collect())));
    }
    out
}

/// `initialize` 답의 `commands[{name, description, argumentHint, aliases}]`
fn initialize_commands(v: &Value) -> Vec<AvailableCommand> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = str_of(c, "name").filter(|n| !n.is_empty())?;
            let aliases = c["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
            Some(
                AvailableCommand {
                    name: name.to_string(),
                    description: str_of(c, "description").unwrap_or_default().to_string(),
                    input: str_of(c, "argumentHint")
                        .map(str::trim)
                        .filter(|h| !h.is_empty())
                        .map(|h| porchr_proto::AvailableCommandInput { hint: h.to_string() }),
                    meta: None,
                }
                .with_aliases(aliases),
            )
        })
        .collect()
}

fn content_blocks(v: &Value) -> impl Iterator<Item = &Value> {
    v["message"]["content"].as_array().into_iter().flatten()
}

/// 이벤트가 되지 않아도 되는 줄인가: 예외 목록 (상태 신호·같은 내용·제어).
/// 여기 없는 줄이 이벤트가 되지 않으면 [`ClaudeNormalizer::on_out`]이 `agent_output`(unlisted)으로 낸다
pub fn is_listed(v: &Value) -> bool {
    match (str_of(v, "type"), str_of(v, "subtype")) {
        // 상태
        (Some("system"), Some(s)) if STATUS_SYSTEM.contains(&s) => true,
        (Some("system"), Some("hook_response")) => hook_is_empty(v),
        (Some(t), _) if STATUS_TYPES.contains(&t) => true,
        // 같은 내용: 메시지 틀과 도구 입력 조각, 빈 글 조각. 글·생각 블록만 든 assistant 메시지 (흘려 받은 조각을 이은 것과 같다)
        (Some("stream_event"), _) => {
            let e = &v["event"];
            match str_of(e, "type") {
                Some("content_block_delta") => str_of(&e["delta"], "type").is_some_and(|d| STREAM_DELTAS.contains(&d)),
                Some(t) => STREAM_FRAMES.contains(&t),
                None => false,
            }
        }
        (Some("assistant"), _) => content_blocks(v).all(|b| matches!(str_of(b, "type"), Some("text" | "thinking"))),
        // (같은 내용인 porchr가 보낸 글의 되돌림은 보낸 글과 맞대야 해서 여기 말고 on_out이 가른다)
        // 제어: 권한·질문 창, 명령 목록, MCP 상태, 턴 끝, 흐린 추천으로 쓴다
        (Some("control_request" | "control_response" | "control_cancel_request" | "result" | "prompt_suggestion"), _) => true,
        _ => false,
    }
}

/// `--replay-user-messages`로 되돌아온 user 줄인가
fn is_replay(v: &Value) -> bool {
    v["isReplay"].as_bool() == Some(true)
}

/// 다른 Claude 세션이 `SendMessage`로 보낸 글의 되돌림 (`origin.kind = "peer"`): 받은 글.
/// 글은 보낸 글 그대로(`origin.body`), 없으면 모델이 받은 글 전부. 모델이 받은 글 전부(Claude Code가 붙인 틀 포함)는 원래 줄(`raw`)에 있다.
/// 보낸 세션의 이름·주소는 보낸 쪽이 댄 것 그대로다 (Claude Code: "a label, not an identity proof").
/// 같은 세션 안 백그라운드 서브에이전트가 보낸 글도 같은 종류로 온다: 그때는 `task`(그 작업 id), 끝 보고면 `handback`
fn peer_message(v: &Value) -> EventBody {
    let o = &v["origin"];
    let text = str_of(o, "body").map(String::from).or_else(|| message_text(v));
    let mut peer = serde_json::Map::new();
    peer.insert("cli".into(), json!("Claude Code"));
    for (key, from) in [("name", "name"), ("from", "from"), ("task", "senderTaskId")] {
        if let Some(s) = str_of(o, from).filter(|s| !s.is_empty()) {
            peer.insert(key.into(), json!(s));
        }
    }
    if o["handback"].as_bool() == Some(true) {
        peer.insert("handback".into(), json!(true));
    }
    EventBody::AgentOutput(AgentOutput { kind: AgentOutputKind::PeerMessage, source: source_of(v), text, raw: v.clone(), meta: Some(json!({"porchr": {"peer": peer}})) })
}

/// user 줄의 글: 글 하나면 그것, 조각이면 글 조각을 줄바꿈으로 이은 것
fn message_text(v: &Value) -> Option<String> {
    match &v["message"]["content"] {
        Value::String(t) => Some(t.clone()),
        Value::Array(blocks) => {
            let parts: Vec<&str> = blocks.iter().filter(|b| str_of(b, "type") == Some("text")).filter_map(|b| str_of(b, "text")).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

/// 원래 종류 이름: `type/subtype` 또는 `type`
fn source_of(v: &Value) -> String {
    match (str_of(v, "type"), str_of(v, "subtype")) {
        (Some(t), Some(s)) => format!("{t}/{s}"),
        (Some(t), None) => t.to_string(),
        _ => "?".into(),
    }
}

fn agent_output(kind: AgentOutputKind, source: String, text: Option<String>, raw: Value) -> EventBody {
    EventBody::AgentOutput(AgentOutput { kind, source, text, raw, meta: None })
}

/// 모르는 제어 요청에 보내는 오류 답 (process.rs가 보낸다)
pub fn unsupported_reply(request_id: &Value, subtype: &str) -> Value {
    json!({"type": "control_response", "response": {"subtype": "error", "request_id": request_id, "error": format!("porchr: {subtype} is not supported")}})
}

/// 훅이 글을 내지 않았고 성공했다 (`{}`는 훅이 Claude Code에 주는 빈 JSON 답이다)
fn hook_is_empty(v: &Value) -> bool {
    let quiet = |k: &str| str_of(v, k).is_none_or(|s| matches!(s.trim(), "" | "{}"));
    quiet("stdout") && quiet("output") && str_of(v, "stderr").is_none_or(|s| s.trim().is_empty())
        && str_of(v, "outcome").is_none_or(|o| o == "success")
        && v["exit_code"].as_i64().is_none_or(|c| c == 0)
}

/// 훅의 글: Claude Code가 모은 `output`, 없으면 `stdout`, 그것도 비면 `stderr` (받은 그대로)
fn hook_text(v: &Value) -> Option<String> {
    ["output", "stdout", "stderr"].iter().filter_map(|k| str_of(v, k)).find(|s| !matches!(s.trim(), "" | "{}")).map(String::from)
}

/// 서브에이전트 안쪽에서 나온 것에 부모 도구 호출 id를 붙인다 (`_meta.porchr.parentToolCallId`)
fn set_parent(o: &mut Out, parent: &str) {
    let meta = match o {
        Out::Event(EventBody::AgentMessageChunk(c) | EventBody::AgentThoughtChunk(c)) => &mut c.meta,
        Out::Event(EventBody::ToolCall(t)) => &mut t.meta,
        Out::Event(EventBody::ToolCallUpdate(u)) => &mut u.meta,
        Out::Event(EventBody::AgentOutput(a)) => &mut a.meta,
        _ => return,
    };
    let m = meta.get_or_insert_with(|| json!({}));
    if let Some(m) = m.as_object_mut() {
        let p = m.entry("porchr").or_insert_with(|| json!({}));
        if let Some(p) = p.as_object_mut() {
            p.insert("parentToolCallId".into(), json!(parent));
        }
    }
}

/// user 메시지: 도구 결과, Claude Code가 넣은 글 (중단 글, 스킬 본문, 압축 요약), 그 밖의 블록
fn user_message(v: &Value) -> Vec<EventBody> {
    let cli_text = |t: &str, raw: Value| {
        let kind = if t.starts_with(INTERRUPT_TEXT) { AgentOutputKind::Interrupted } else { AgentOutputKind::CliText };
        agent_output(kind, "user/text".into(), Some(t.to_string()), raw)
    };
    match &v["message"]["content"] {
        Value::String(t) if !t.is_empty() => vec![cli_text(t, v.clone())],
        Value::Array(blocks) => {
            let meta = v.get("tool_result_meta").and_then(Value::as_array);
            blocks
                .iter()
                .filter_map(|b| match str_of(b, "type") {
                    Some("tool_result") => Some(tool_result(b, meta)),
                    Some("text") => str_of(b, "text").filter(|t| !t.is_empty()).map(|t| cli_text(t, b.clone())),
                    other => Some(agent_output(AgentOutputKind::Unlisted, format!("user/{}", other.unwrap_or("?")), None, b.clone())),
                })
                .collect()
        }
        _ => vec![],
    }
}

/// 도구 결과 하나. 자르지 않는다. 조각마다 내용 하나 (글, 그림). 그 밖의 조각이 있으면 원래 내용 전부를 `rawOutput`에 둔다
fn tool_result(b: &Value, meta: Option<&Vec<Value>>) -> EventBody {
    let id = str_of(b, "tool_use_id").unwrap_or_default().to_string();
    let decision = meta.and_then(|m| m.iter().find(|x| str_of(x, "id") == Some(id.as_str()))).and_then(|x| x.get("permission_decision").cloned());
    let failed = b["is_error"].as_bool().unwrap_or(false);
    let (content, raw_output) = result_content(&b["content"]);
    EventBody::ToolCallUpdate(ToolCallUpdate {
        tool_call_id: id,
        status: Some(if failed { ToolCallStatus::Failed } else { ToolCallStatus::Completed }),
        content: (!content.is_empty()).then_some(content),
        raw_output,
        meta: decision.map(|d| json!({"claude": {"permissionDecision": d}})),
        ..Default::default()
    })
}

fn result_content(content: &Value) -> (Vec<ToolCallContent>, Option<Value>) {
    match content {
        Value::Null => (vec![], None),
        Value::String(s) if s.is_empty() => (vec![], None),
        Value::String(s) => (vec![tools::text_content(s.clone())], None),
        Value::Array(items) => {
            let mut out = vec![];
            let mut other = false;
            for i in items {
                match (str_of(i, "type"), str_of(&i["source"], "type")) {
                    (Some("text"), _) => match str_of(i, "text") {
                        Some(t) if !t.is_empty() => out.push(tools::text_content(t.to_string())),
                        Some(_) => {}
                        None => other = true,
                    },
                    (Some("image"), Some("base64")) => match (str_of(&i["source"], "data"), str_of(&i["source"], "media_type")) {
                        (Some(data), Some(mime)) => out.push(ToolCallContent::Content {
                            content: ContentBlock::Image(ImageContent { data: data.into(), mime_type: mime.into(), uri: None }),
                        }),
                        _ => other = true,
                    },
                    _ => other = true,
                }
            }
            (out, other.then(|| content.clone()))
        }
        other => (vec![], Some(other.clone())),
    }
}

/// `get_settings` 답의 설정 파일들(`sources[].settings`)에서 Claude Code 자기 설정 `autoContinueAtUsageLimit`.
/// Claude Code처럼: 사용자(`userSettings`) < `--settings`(`flagSettings`) < 관리(`policySettings`) 차례로 덮어쓰고, 프로젝트·local
/// 파일은 끄기만 한다 (그 `false`가 이긴다, `true`는 보지 않는다). 어디에도 없으면 None (Claude Code 기본값은 켬). 모르는 곳은 보지 않는다
fn auto_continue_setting(sources: &Value) -> Option<bool> {
    let value = |name: &str| {
        sources.as_array().into_iter().flatten().filter(|s| str_of(s, "source") == Some(name)).find_map(|s| s["settings"]["autoContinueAtUsageLimit"].as_bool())
    };
    if ["projectSettings", "localSettings"].iter().any(|n| value(n) == Some(false)) {
        return Some(false);
    }
    ["policySettings", "flagSettings", "userSettings"].iter().find_map(|n| value(n))
}

/// 한도 창의 차례: `five_hour`, `seven_day`, 나머지는 이름순. serde_json이 객체 키를 이름순으로 두어
/// (`preserve_order`를 켜지 않는다: 켜면 porchr가 쓰는 JSON의 키 차례가 모두 바뀐다) CLI가 준 차례는 남지 않는다.
/// 시험 빌드는 dev 의존성이 `preserve_order`를 켤 수 있어 여기서 늘 다시 줄 세운다
fn window_rank(name: &str) -> (u8, &str) {
    match name {
        "five_hour" => (0, name),
        "seven_day" => (1, name),
        _ => (2, name),
    }
}

/// `rate_limit_event`의 `rate_limit_info` 그대로. 창(`unifiedWindows`)은 [`window_rank`] 차례
fn rate_limit(v: &Value) -> EventBody {
    let info = &v["rate_limit_info"];
    let windows = &info["unifiedWindows"];
    let mut list: Vec<RateWindow> = windows
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, w)| RateWindow {
            name: name.clone(),
            utilization: w["utilization"].as_f64(),
            resets_at: w["resetsAt"].as_u64(),
            status: str_of(w, "status").map(String::from),
        })
        .collect();
    list.sort_by(|a, b| window_rank(&a.name).cmp(&window_rank(&b.name)));
    EventBody::RateLimit(RateLimit {
        status: str_of(info, "status").map(String::from),
        five_hour: windows["five_hour"]["utilization"].as_f64(),
        seven_day: windows["seven_day"]["utilization"].as_f64(),
        resets_at: info["resetsAt"].as_u64(),
        windows: list,
        limit_type: str_of(info, "rateLimitType").map(String::from),
        overage_status: str_of(info, "overageStatus").map(String::from),
        overage_disabled_reason: str_of(info, "overageDisabledReason").map(String::from),
        using_overage: info["isUsingOverage"].as_bool(),
    })
}

/// `get_usage` 답 → 구독 사용률. `rate_limits`의 창마다(`{utilization: 0~100, resets_at: ISO}`, `resets_at` 칸이 있고 쓴 비율이
/// 수인 것만: null 창·`extra_usage`·`limits[]`는 건너뛴다) 쓴 비율 ÷ 100과 풀리는 때(초 아래는 버린다: `rate_limit_event`의 `resetsAt`과 같은 초).
/// 창 차례는 [`window_rank`]. CLI가 주지 않는 칸(창마다 상태, 맨 위 상태·가장 가까운 한도·추가 사용량)은 비운다: 코어가 앞 값과 합친다.
/// `rate_limits_available`이 false이거나 창이 하나도 없으면(모르는 모양) None
pub fn usage_answer(body: &Value) -> Option<RateLimit> {
    if body["rate_limits_available"].as_bool() == Some(false) {
        return None;
    }
    let mut windows: Vec<RateWindow> = body["rate_limits"]
        .as_object()?
        .iter()
        .filter_map(|(name, w)| {
            let w = w.as_object().filter(|w| w.contains_key("resets_at"))?;
            let utilization = w.get("utilization")?.as_f64()? / 100.0;
            let resets_at = w.get("resets_at").and_then(Value::as_str).and_then(crate::history::parse_iso_ms).map(|ms| ms / 1000);
            Some(RateWindow { name: name.clone(), utilization: Some(utilization), resets_at, status: None })
        })
        .collect();
    if windows.is_empty() {
        return None;
    }
    windows.sort_by(|a, b| window_rank(&a.name).cmp(&window_rank(&b.name)));
    let of = |name: &str| windows.iter().find(|w| w.name == name).and_then(|w| w.utilization);
    Some(RateLimit { five_hour: of("five_hour"), seven_day: of("seven_day"), windows: windows.clone(), ..Default::default() })
}

/// `initialize` 답 `models[]`의 한 줄
#[derive(Debug, Clone, PartialEq)]
struct ModelChoice {
    /// 고르는 이름 (`default`, `opus`, `claude-opus-4-8`)
    value: String,
    /// 실제 모델 id (`claude-opus-5-5`)
    resolved: Option<String>,
    display: String,
}

/// `initialize` 답의 `models[{value, resolvedModel, displayName}]`. 표시 이름이 없는 줄은 뺀다
fn model_choices(v: &Value) -> Vec<ModelChoice> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(ModelChoice {
                value: str_of(m, "value")?.to_string(),
                resolved: str_of(m, "resolvedModel").map(String::from),
                display: str_of(m, "displayName").filter(|d| !d.trim().is_empty())?.to_string(),
            })
        })
        .collect()
}

/// `initialize` 답의 `account`로 로그인했나. 로그인하지 않은 Anthropic 계정만 false다: `tokenSource`가 `"none"`이고 `apiProvider`가
/// `"firstParty"`이면서 `apiKeySource`가 없을 때 (Claude Code 2.1.335: 로그아웃이면 `{tokenSource: "none", apiProvider: "firstParty"}`,
/// API 키면 `{tokenSource: "none", apiKeySource: "ANTHROPIC_API_KEY", apiProvider: "firstParty"}`, Bedrock·Vertex는 `{apiProvider}`만,
/// claude.ai 로그인은 `tokenSource` 칸이 없다). 계정 칸이 있으면 그 밖은 true, 없으면(옛 판) 모른다
pub(crate) fn account_login(account: &Value) -> Option<bool> {
    let a = account.as_object()?;
    let logged_out = a.get("tokenSource").and_then(Value::as_str) == Some("none")
        && a.get("apiProvider").and_then(Value::as_str) == Some("firstParty")
        && a.get("apiKeySource").is_none_or(Value::is_null);
    Some(!logged_out)
}

/// `initialize` 답의 `models[]` → 고를 수 있는 모델 (`available_models`). 값은 그대로, `value`가 글이 아닌 줄은 뺀다
pub(crate) fn agent_models(v: &Value) -> Vec<porchr_proto::AgentModel> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(porchr_proto::AgentModel {
                value: str_of(m, "value")?.to_string(),
                display_name: str_of(m, "displayName").map(String::from),
                description: str_of(m, "description").map(String::from),
                resolved_model: str_of(m, "resolvedModel").map(String::from),
                supports_effort: m["supportsEffort"].as_bool(),
                effort_levels: m["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect(),
            })
        })
        .collect()
}

/// `get_settings` 답 `applied.effort`: 칸이 없으면 None(모른다), null이면 Some(None)(그 모델은 effort를 받지 않는다)
pub(crate) fn reported_effort(applied: &Value) -> Option<Option<String>> {
    match applied.get("effort")? {
        Value::Null => Some(None),
        Value::String(s) => Some(Some(s.clone())),
        _ => None,
    }
}

/// `init`의 모델 id(`claude-opus-5-5`)의 표시 이름: `resolvedModel`이나 `value`가 그 id인 줄의 `displayName`, 목록 차례로.
/// `value = "default"` 줄은 맨 나중에 본다 (`Default (recommended)`보다 `Opus 5.5`). 맞는 줄이 없으면 None
fn display_name(models: &[ModelChoice], model: &str) -> Option<String> {
    let hit = |c: &&ModelChoice| c.resolved.as_deref() == Some(model) || c.value == model;
    // default 아닌 줄에 없으면 맞는 줄은 default 줄뿐이다
    models.iter().filter(|c| c.value != "default").find(hit).or_else(|| models.iter().find(hit)).map(|c| c.display.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::EventBody as B;

    /// `fixtures/claude` 녹화를 그대로 흘려 넣는다. 녹화의 "in" interrupt는 코어가 보낸 것으로 친다.
    pub(crate) fn run(name: &str) -> Vec<Out> {
        let path = format!("{}/../../fixtures/claude/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), flag.clone());
        let mut out = vec![];
        for line in text.lines() {
            let r: Value = serde_json::from_str(line).unwrap();
            match r["dir"].as_str() {
                Some("out") => out.extend(n.on_out(&r["msg"])),
                Some("in") if r["msg"]["request"]["subtype"] == "interrupt" => flag.store(true, Ordering::SeqCst),
                // process.rs처럼 보낸 글을 기억한다 (되돌림과 맞댄다)
                Some("in") if r["msg"]["type"] == "user" => note_sent_content(&n.sent, &r["msg"]["message"]["content"]),
                _ => {}
            }
        }
        out
    }

    fn events(outs: &[Out]) -> Vec<&EventBody> {
        outs.iter().filter_map(|o| if let Out::Event(e) = o { Some(e) } else { None }).collect()
    }

    fn turn_texts(evs: &[&EventBody]) -> Vec<String> {
        let mut turns = vec![String::new()];
        for e in evs {
            match e {
                B::AgentMessageChunk(c) => turns.last_mut().unwrap().push_str(c.as_text().unwrap_or("")),
                B::TurnEnded(_) => turns.push(String::new()),
                _ => {}
            }
        }
        turns.pop();
        turns
    }

    fn stop_reasons(evs: &[&EventBody]) -> Vec<String> {
        evs.iter().filter_map(|e| if let B::TurnEnded(t) = e { Some(t.stop_reason.clone()) } else { None }).collect()
    }

    /// `/clear`: `conversation_reset`은 글 없는 신호, 턴 끝에 그 턴의 대화 id와 까닭을 `turn_ended` 바로 앞에 알린다
    #[test]
    fn turn_end_reports_the_conversation_id_with_the_reset_trigger() {
        let mut n = ClaudeNormalizer::new("/w".into(), Arc::new(AtomicBool::new(false)));
        let reset = json!({"type": "conversation_reset", "new_conversation_id": "u1", "uuid": "u1", "trigger": "clear", "session_id": "old"});
        assert!(n.on_out(&reset).is_empty(), "상태 신호: 이벤트도 agent_output도 아니다");
        let result = json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0, "session_id": "new"});
        let outs = n.on_out(&result);
        assert_eq!(outs.len(), 2, "{outs:?}");
        assert_eq!(outs[0], Out::Conversation { agent_session_id: "new".into(), trigger: Some("clear".into()) });
        assert!(matches!(&outs[1], Out::Event(EventBody::TurnEnded(_))));
        // 다음 턴: 까닭은 그 턴의 것만
        let outs = n.on_out(&json!({"type": "result", "subtype": "success", "session_id": "new"}));
        assert_eq!(outs[0], Out::Conversation { agent_session_id: "new".into(), trigger: None });
        // 대화 id가 없으면(가짜·옛 출력) 알리지 않는다
        let outs = n.on_out(&json!({"type": "result", "subtype": "success"}));
        assert!(outs.iter().all(|o| !matches!(o, Out::Conversation { .. })));
    }

    #[test]
    fn multiturn_text_message_ids_and_turn_ends() {
        let outs = run("multiturn");
        let evs = events(&outs);
        let texts = turn_texts(&evs);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].trim(), "ok");
        assert!(texts[1].contains("바나나"), "{texts:?}");
        assert_eq!(stop_reasons(&evs), vec!["end_turn", "end_turn"]);
        let ids: Vec<_> = evs.iter().filter_map(|e| if let B::AgentMessageChunk(c) = e { c.message_id.clone() } else { None }).collect();
        assert!(!ids.is_empty() && ids.iter().all(|i| i.starts_with("msg_")), "{ids:?}");
    }

    #[test]
    fn init_emits_full_state_then_only_changes_and_commands_once() {
        let outs = run("multiturn");
        let evs = events(&outs);
        let states: Vec<&SessionStatePatch> = evs.iter().filter_map(|e| if let B::SessionState(p) = e { Some(p) } else { None }).collect();
        assert_eq!(states.len(), 2, "{states:?}");
        assert_eq!(states[0].login.as_deref(), Some("subscription"));
        assert_eq!(states[0].permission_mode.as_deref(), Some("default"));
        assert_eq!(states[0].tools, Some(27));
        assert!(states[0].agent_version.is_some());
        // 턴 2: MCP가 늦게 붙어 tools와 mcp_servers만 바뀐다 (실제 claude가 그렇게 알린다)
        assert_eq!(states[1].model, None);
        assert_eq!(states[1].tools, Some(49));
        assert_eq!(states[1].mcp_servers.as_ref().map(Vec::len), Some(4));
        let cmds: Vec<_> = evs.iter().filter(|e| matches!(e, B::AvailableCommandsUpdate(_))).collect();
        assert_eq!(cmds.len(), 1, "슬래시 명령 목록은 바뀔 때만 낸다");
    }

    fn command_lists(outs: &[Out]) -> Vec<Vec<AvailableCommand>> {
        events(outs).into_iter().filter_map(|e| if let B::AvailableCommandsUpdate(c) = e { Some(c.available_commands.clone()) } else { None }).collect()
    }

    #[test]
    fn initialize_fills_descriptions_hints_and_aliases() {
        assert!(command_lists(&run("control_initialize")).is_empty(), "init을 보기 전에는 내지 않는다");
        // initialize 답 뒤에 multiturn 녹화의 init (스킬 52개)
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), flag);
        let mut outs = vec![];
        for name in ["control_initialize", "multiturn"] {
            let path = format!("{}/../../fixtures/claude/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let r: Value = serde_json::from_str(line).unwrap();
                if r["dir"] == "out" && (r["msg"]["type"] == "control_response" || r["msg"]["subtype"] == "init") {
                    outs.extend(n.on_out(&r["msg"]));
                }
            }
        }
        let lists = command_lists(&outs);
        assert_eq!(lists.len(), 1, "같은 목록은 한 번만");
        let l = &lists[0];
        let find = |n: &str| l.iter().find(|c| c.name == n).unwrap_or_else(|| panic!("{n}"));
        assert!(find("compact").description.starts_with("Free up context"));
        assert_eq!(find("compact").hint(), Some("<optional custom summarization instructions>"));
        assert_eq!(find("context").hint(), None, "빈 argumentHint는 힌트 없음");
        assert_eq!(find("clear").aliases(), vec!["reset", "new"]);
        assert!(!l.iter().any(|c| c.name.starts_with("__")), "안쪽 명령은 뺀다");
        assert_eq!(l.len(), 87);
        assert!(find("code-review").is_skill() && find("caveman").is_skill());
        assert!(find("pdf").is_skill(), "별칭(anthropic-skills:pdf)이 스킬이면 스킬");
        assert!(!find("compact").is_skill() && !find("context").is_skill(), "로컬 명령은 스킬이 아니다");
        assert_eq!(l.iter().filter(|c| c.is_skill()).count(), 52);
    }

    #[test]
    fn prompt_suggestion_becomes_event() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/w"), flag);
        let outs = n.on_out(&json!({"type": "prompt_suggestion", "suggestion": "/color blue", "uuid": "u", "session_id": "s"}));
        assert_eq!(events(&outs), vec![&B::PromptSuggestion(porchr_proto::PromptSuggestion { suggestion: "/color blue".into() })]);
        assert!(n.on_out(&json!({"type": "prompt_suggestion", "suggestion": "  "})).is_empty());
    }

    #[test]
    fn local_command_output_becomes_agent_text() {
        let evs_owned = run("slash_commands");
        let evs = events(&evs_owned);
        let texts = turn_texts(&evs);
        assert!(texts.iter().any(|t| t.starts_with("## Context Usage")), "{texts:?}");
        // 모델이 답한 턴(스트리밍)은 assistant 메시지로 한 번 더 내지 않는다
        assert!(texts.iter().any(|t| t.trim() == "ok"), "{texts:?}");
    }

    #[test]
    fn init_names_add_only_unknown_commands() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/w"), flag);
        let init = |names: &[&str]| json!({"type": "system", "subtype": "init", "slash_commands": names, "tools": []});
        // initialize보다 init이 먼저 와도 된다: 이름만 낸다
        let lists = command_lists(&n.on_out(&init(&["compact", "anthropic-skills:pdf"])));
        assert_eq!(lists, vec![vec![AvailableCommand::named("compact"), AvailableCommand::named("anthropic-skills:pdf")]]);
        let resp = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {"commands": [
            {"name": "compact", "description": "Free up context", "argumentHint": "<지시>"},
            {"name": "pdf", "description": "PDF", "argumentHint": "", "aliases": ["anthropic-skills:pdf"]},
        ]}}});
        let lists = command_lists(&n.on_out(&resp));
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0].iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["compact", "pdf"], "별칭으로 온 이름은 합친다");
        assert_eq!(lists[0][0].hint(), Some("<지시>"));
        assert!(command_lists(&n.on_out(&init(&["compact", "anthropic-skills:pdf"]))).is_empty(), "같으면 내지 않는다");
        let lists = command_lists(&n.on_out(&init(&["compact", "anthropic-skills:pdf", "new-skill", "__remote-workflow"])));
        assert_eq!(lists[0].last(), Some(&AvailableCommand::named("new-skill")), "init에만 있는 이름은 이름만");
        assert_eq!(lists[0].len(), 3);
        // commands_changed: 같은 모양의 새 목록
        let changed = json!({"type": "system", "subtype": "commands_changed", "commands": [{"name": "compact", "description": "새 설명"}]});
        let lists = command_lists(&n.on_out(&changed));
        assert_eq!(lists[0].iter().find(|c| c.name == "compact").map(|c| c.description.as_str()), Some("새 설명"));
        // 오류 답(명령 목록 없음)은 무시한다
        let err = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "porchr-init-2", "error": "x"}});
        assert!(n.on_out(&err).is_empty());
    }

    #[test]
    fn mcp_status_answers_update_mcp_servers() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/w"), flag);
        let status = |list: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-mcp-1", "response": {"mcpServers": list}}});
        let patch = |outs: Vec<Out>| match outs.as_slice() {
            [Out::Event(B::SessionState(p))] => p.mcp_servers.clone(),
            [] => None,
            other => panic!("{other:?}"),
        };
        let pending = json!([{"name": "porchr", "status": "connected", "config": {}}, {"name": "claude.ai Drive", "status": "pending"}]);
        let got = patch(n.on_out(&status(pending.clone()))).expect("처음 답은 낸다");
        assert_eq!(got.iter().map(|s| (s.name.as_str(), s.status.as_str())).collect::<Vec<_>>(), [("claude.ai Drive", "pending"), ("porchr", "connected")]);
        assert!(patch(n.on_out(&status(pending))).is_none(), "같으면 내지 않는다");
        let connected = json!([{"name": "porchr", "status": "connected"}, {"name": "claude.ai Drive", "status": "connected"}]);
        assert!(patch(n.on_out(&status(connected))).is_some(), "pending이 풀리면 낸다");
        // 첫 init: mcp_servers가 이미 같으면 그 필드는 다시 내지 않는다 (다른 필드는 낸다)
        let init = json!({"type": "system", "subtype": "init", "model": "m", "tools": [], "mcp_servers": [{"name": "porchr", "status": "connected"}, {"name": "claude.ai Drive", "status": "connected"}]});
        let outs = n.on_out(&init);
        let Some(Out::Event(B::SessionState(p))) = outs.first() else { panic!("{outs:?}") };
        assert_eq!(p.model.as_deref(), Some("m"));
        assert!(p.mcp_servers.is_none());
    }

    #[test]
    fn interrupted_turn_becomes_cancelled_and_not_an_error() {
        let outs = run("interrupt");
        let evs = events(&outs);
        assert_eq!(stop_reasons(&evs), vec!["cancelled", "end_turn"]);
        assert!(evs.iter().all(|e| !matches!(e, B::TurnEnded(t) if t.stop_reason == "cancelled" && t.is_error)));
    }

    /// 녹화(부분 메시지 모드): 문맥 사용량은 본 에이전트 답의 usage `input + cache_creation + cache_read` (출력은 빼고).
    /// 첫 턴은 창을 `result`에서 배워 그때 내고, 둘째 턴부터는 답마다 (같은 답이 둘로 와도 한 번), 턴 끝에는 그 턴의 누적 비용과
    #[test]
    fn usage_update_comes_before_turn_end() {
        let outs = run("multiturn");
        let evs = events(&outs);
        let i_usage = evs.iter().position(|e| matches!(e, B::UsageUpdate(_))).expect("usage_update가 있어야 한다");
        let i_end = evs.iter().position(|e| matches!(e, B::TurnEnded(_))).unwrap();
        assert!(i_usage < i_end);
        let usages: Vec<(u64, u64, Option<f64>)> =
            evs.iter().filter_map(|e| if let B::UsageUpdate(u) = e { Some((u.used, u.size, u.cost.as_ref().map(|c| c.amount))) } else { None }).collect();
        // 2 + 10620 + 13416 (출력 4는 빼고), 2 + 11143 + 15207
        assert_eq!(usages, [(24038, 1_000_000, Some(0.0877312)), (26352, 1_000_000, Some(0.0877312)), (26352, 1_000_000, Some(0.1806646))]);
        let B::UsageUpdate(u) = evs[i_usage] else { unreachable!() };
        assert_eq!(u.cost.as_ref().map(|c| c.currency.as_str()), Some("USD"));
    }

    /// 문맥 사용량 = Claude Code 터미널 상태줄의 셈 (2.1.325로 맞대 보았다). 본 에이전트의 답마다, 창은 그 답을 한 모델의 것
    #[test]
    fn context_usage_follows_the_terminal_status_line() {
        let mut n = norm();
        let answer = |m: &str, usage: Value, parent: Option<&str>| {
            json!({"type": "assistant", "message": {"id": "msg_1", "model": m, "role": "assistant", "content": [], "usage": usage}, "parent_tool_use_id": parent, "session_id": "s"})
        };
        let usage = |i: u64, cc: u64, cr: u64| json!({"input_tokens": i, "cache_creation_input_tokens": cc, "cache_read_input_tokens": cr, "output_tokens": 999});
        let result = |model_usage: Value, cost: f64| json!({"type": "result", "subtype": "success", "is_error": false, "total_cost_usd": cost, "usage": {"input_tokens": 1, "output_tokens": 5000}, "modelUsage": model_usage});
        let ctx = |outs: &[Out]| -> Vec<(u64, u64, Option<f64>)> {
            events(outs).into_iter().filter_map(|e| if let B::UsageUpdate(u) = e { Some((u.used, u.size, u.cost.as_ref().map(|c| c.amount))) } else { None }).collect()
        };
        assert!(ctx(&n.on_out(&result(json!({}), 0.0))).is_empty(), "답이 없으면 내지 않는다");
        // 창을 아직 모른다 (이 프로세스에서 result 전): 기억만 한다
        assert!(ctx(&n.on_out(&answer("claude-opus-5-5", usage(2, 100, 1000), None))).is_empty());
        let outs = n.on_out(&result(json!({"claude-opus-5-5": {"contextWindow": 1_000_000, "canonicalModel": "claude-opus-5-5"}}), 0.5));
        assert_eq!(ctx(&outs), [(1102, 1_000_000, Some(0.5))], "출력 토큰·result의 usage는 쓰지 않는다");
        // 그다음은 답마다, 비용은 마지막 result의 것을 싣는다
        assert_eq!(ctx(&n.on_out(&answer("claude-opus-5-5", usage(3, 0, 2000), None))), [(2003, 1_000_000, Some(0.5))]);
        assert!(ctx(&n.on_out(&answer("claude-opus-5-5", usage(3, 0, 2000), None))).is_empty(), "같은 값은 다시 내지 않는다");
        // 서브에이전트의 답, `<synthetic>`, usage 없는 답은 본 에이전트의 문맥이 아니다
        assert!(ctx(&n.on_out(&answer("claude-opus-5-5", usage(9, 9, 900_000), Some("toolu_1")))).is_empty());
        assert!(ctx(&n.on_out(&answer("<synthetic>", usage(0, 0, 0), None))).is_empty());
        assert!(ctx(&n.on_out(&answer("claude-opus-5-5", Value::Null, None))).is_empty());
        // iterations가 있으면 마지막 것
        let it = json!({"input_tokens": 1, "iterations": [{"input_tokens": 1, "cache_read_input_tokens": 10}, {"input_tokens": 4, "cache_creation_input_tokens": 6, "cache_read_input_tokens": 3000}]});
        assert_eq!(ctx(&n.on_out(&answer("claude-opus-5-5", it, None))), [(3010, 1_000_000, Some(0.5))]);
        // 창을 모르는 모델이 답했다 (plan 모드의 sonnet): 그 모델의 창을 배울 때까지 내지 않는다. 창은 그 모델의 것
        assert!(ctx(&n.on_out(&answer("claude-sonnet-5-5", usage(1, 1, 98), None))).is_empty());
        let both = json!({"claude-opus-5-5": {"contextWindow": 1_000_000}, "claude-sonnet-5-5": {"contextWindow": 200_000}});
        assert_eq!(ctx(&n.on_out(&result(both, 0.7))), [(100, 200_000, Some(0.7))]);
        assert_eq!(ctx(&n.on_out(&answer("claude-opus-5-5", usage(1, 1, 98), None))), [(100, 1_000_000, Some(0.7))], "창은 답마다 그 모델의 것");
        // 칸 이름이 답의 모델 id와 달라도 modelUsage가 한 모델뿐이면 그 창
        let mut n = norm();
        n.on_out(&answer("claude-opus-5-5[1m]", usage(1, 0, 9), None));
        assert_eq!(ctx(&n.on_out(&result(json!({"claude-opus-5-5": {"contextWindow": 1_000_000}}), 0.1))), [(10, 1_000_000, Some(0.1))]);
    }

    /// porchr#13: 띄울 때 묻는 `get_context_usage` 답의 창(`rawMaxTokens`, 없으면 `maxTokens`)으로 첫 답부터 낸다. 나중에 안 값이
    /// 이긴다 (턴 끝 `contextWindow`). 첫 답 전에는 내지 않는다. 오류 답·모르는 모양은 조용히 넘기고 배우지 않는다.
    /// 답 모양은 Claude Code 2.1.327 실제 답 (칸 몇을 뺐다: 진짜는 31KB쯤)
    #[test]
    fn context_window_from_get_context_usage_before_the_first_turn_end() {
        let answer = |m: &str, read: u64| {
            json!({"type": "assistant", "message": {"id": "msg_1", "model": m, "role": "assistant", "content": [],
                   "usage": {"input_tokens": 2, "cache_creation_input_tokens": 0, "cache_read_input_tokens": read, "output_tokens": 4}}, "parent_tool_use_id": null, "session_id": "s"})
        };
        let window = |body: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-get-context-usage-1", "response": body}});
        let ctx = |outs: &[Out]| -> Vec<(u64, u64, Option<f64>)> {
            events(outs).into_iter().filter_map(|e| if let B::UsageUpdate(u) = e { Some((u.used, u.size, u.cost.as_ref().map(|c| c.amount))) } else { None }).collect()
        };
        let mut n = norm();
        let real = json!({"categories": [{"id": "system_prompt", "name": "System prompt", "tokens": 2657, "color": "promptBorder", "kind": "used"}],
                          "totalTokens": 13308, "maxTokens": 200_000, "rawMaxTokens": 200_000, "autocompactSource": "model-default", "percentage": 7,
                          "gridRows": [], "model": "claude-opus-5-5", "memoryFiles": [], "mcpTools": [], "agents": [], "autoCompactThreshold": 167_000,
                          "isAutoCompactEnabled": true, "apiUsage": null});
        assert!(n.on_out(&window(real)).is_empty(), "첫 답 전에는 창만 배운다 (totalTokens는 쓰지 않는다)");
        assert_eq!(ctx(&n.on_out(&answer("claude-opus-5-5", 998))), [(1000, 200_000, None)], "첫 답부터");
        let result = json!({"type": "result", "subtype": "success", "is_error": false, "total_cost_usd": 0.5, "usage": {}, "modelUsage": {"claude-opus-5-5": {"contextWindow": 1_000_000}}});
        assert_eq!(ctx(&n.on_out(&result)), [(1000, 1_000_000, Some(0.5))], "턴 끝 contextWindow가 이긴다");
        // 답이 있은 뒤 온 답(`/model` 뒤 다시 물은 것)은 바로 낸다. rawMaxTokens가 먼저
        assert_eq!(ctx(&n.on_out(&window(json!({"model": "claude-opus-5-5", "maxTokens": 1, "rawMaxTokens": 400_000})))), [(1000, 400_000, Some(0.5))]);
        // 다른 모델의 창은 그 모델이 답할 때. rawMaxTokens가 없으면 maxTokens
        assert!(ctx(&n.on_out(&window(json!({"model": "claude-sonnet-5-5", "maxTokens": 200_000})))).is_empty());
        assert_eq!(ctx(&n.on_out(&answer("claude-sonnet-5-5", 98))), [(100, 200_000, Some(0.5))]);
        // 표기가 달라도 (`[1m]` 같은 창 표시): 뗀 이름으로 맞댄다
        let mut n = norm();
        assert!(n.on_out(&window(json!({"model": "claude-opus-5-5[1m]", "rawMaxTokens": 1_000_000}))).is_empty());
        assert_eq!(ctx(&n.on_out(&answer("claude-opus-5-5", 8))), [(10, 1_000_000, None)]);
        let mut n = norm();
        assert!(n.on_out(&window(json!({"model": "claude-opus-5-5", "rawMaxTokens": 1_000_000}))).is_empty());
        assert_eq!(ctx(&n.on_out(&answer("claude-opus-5-5[1m]", 8))), [(10, 1_000_000, None)]);
        assert_eq!((base_model("claude-opus-5-5[1m]"), base_model("opus"), base_model("[x]")), ("claude-opus-5-5", "opus", "[x]"));
        // `/model`로 `[1m]` 판에 바꾼 뒤 다시 물은 답: 뗀 이름의 창도 새 값
        let mut n = norm();
        n.on_out(&window(json!({"model": "claude-opus-5-5", "rawMaxTokens": 200_000})));
        assert_eq!(ctx(&n.on_out(&answer("claude-opus-5-5", 8))), [(10, 200_000, None)]);
        assert_eq!(ctx(&n.on_out(&window(json!({"model": "claude-opus-5-5[1m]", "rawMaxTokens": 1_000_000})))), [(10, 1_000_000, None)]);
        // 모델 이름이 없는 답: 창을 모르는 모델의 답에 쓴다
        let mut n = norm();
        assert!(n.on_out(&window(json!({"rawMaxTokens": 300_000}))).is_empty());
        assert_eq!(ctx(&n.on_out(&answer("claude-x", 8))), [(10, 300_000, None)]);
        // 오류 답(이 요청을 모르는 CLI)·모르는 모양: 조용하고 배우지 않는다
        let mut n = norm();
        let err = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "porchr-get-context-usage-2", "error": "Unsupported control request subtype: get_context_usage"}});
        assert!(n.on_out(&err).is_empty());
        assert!(n.on_out(&window(json!({"model": "claude-opus-5-5", "maxTokens": "big"}))).is_empty());
        assert!(n.on_out(&window(json!({"model": "claude-opus-5-5", "rawMaxTokens": 0}))).is_empty());
        assert!(ctx(&n.on_out(&answer("claude-opus-5-5", 8))).is_empty(), "창을 모르면 첫 답에도 내지 않는다");
    }

    #[test]
    fn permission_requests_have_options_and_diff() {
        let outs = run("permission_stdio");
        let reqs: Vec<&PermissionRequest> = outs.iter().filter_map(|o| if let Out::PermissionRequested(r, _) = o { Some(r) } else { None }).collect();
        assert_eq!(reqs.len(), 2);
        let r = reqs[0];
        assert_eq!(r.tool_call.name.as_deref(), Some("Write"));
        assert_eq!(r.tool_call.title.as_deref().map(|t| t.starts_with("Write ")), Some(true));
        assert!(matches!(r.tool_call.content.as_deref(), Some([porchr_proto::ToolCallContent::Diff(_)])));
        let kinds: Vec<PermissionOptionKind> = r.options.iter().map(|o| o.kind).collect();
        assert_eq!(kinds, vec![PermissionOptionKind::AllowOnce, PermissionOptionKind::AllowAlways, PermissionOptionKind::RejectOnce]);
        // 결정은 도구 결과의 _meta에 남는다
        let evs = events(&outs);
        let decisions: Vec<String> = evs
            .iter()
            .filter_map(|e| if let B::ToolCallUpdate(u) = e { u.meta.as_ref()?.pointer("/claude/permissionDecision/source")?.as_str().map(String::from) } else { None })
            .collect();
        assert!(decisions.contains(&"user_temporary".to_string()), "{decisions:?}");
        assert!(decisions.contains(&"user_reject".to_string()), "{decisions:?}");
    }

    #[test]
    fn config_denials_become_failed_tool_updates() {
        let outs = run("permission_host_only");
        let evs = events(&outs);
        let failed: Vec<String> = evs
            .iter()
            .filter_map(|e| match e {
                B::ToolCallUpdate(ToolCallUpdate { status: Some(ToolCallStatus::Failed), content: Some(c), .. }) => Some(format!("{c:?}")),
                _ => None,
            })
            .collect();
        assert!(failed.iter().any(|r| r.contains("haven't granted")), "{failed:?}");
    }

    #[test]
    fn rate_limit_event_becomes_rate_limit() {
        let outs = run("multiturn");
        let r = events(&outs).into_iter().find_map(|e| if let B::RateLimit(r) = e { Some(r.clone()) } else { None }).expect("rate_limit 이벤트");
        assert!(r.five_hour.is_some() && r.seven_day.is_some(), "{r:?}");
        assert_eq!(r.windows.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["five_hour", "seven_day"]);
    }

    fn rate_of(outs: &[Out]) -> RateLimit {
        match outs {
            [Out::Event(B::RateLimit(r))] => r.clone(),
            o => panic!("{o:?}"),
        }
    }

    /// `rate_limit_info`의 칸 그대로, 창은 `five_hour`·`seven_day`·나머지 이름순 (줄 모양은 Claude Code 2.1.32x 실제 기록)
    #[test]
    fn rate_limit_keeps_every_window_in_a_fixed_order() {
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1794733800,"rateLimitType":"five_hour","overageStatus":"rejected","overageDisabledReason":"org_level_disabled_until","isUsingOverage":false,"unifiedWindows":{"five_hour":{"utilization":0.09,"resetsAt":1794733800,"status":"allowed"},"seven_day":{"utilization":0.22,"resetsAt":1795021200,"status":"allowed"}}},"uuid":"u","session_id":"s"}"#;
        let r = rate_of(&norm().on_out(&serde_json::from_str(line).unwrap()));
        let w = |name: &str, u: f64, t: u64| RateWindow { name: name.into(), utilization: Some(u), resets_at: Some(t), status: Some("allowed".into()) };
        assert_eq!(
            r,
            RateLimit {
                status: Some("allowed".into()),
                five_hour: Some(0.09),
                seven_day: Some(0.22),
                resets_at: Some(1794733800),
                windows: vec![w("five_hour", 0.09, 1794733800), w("seven_day", 0.22, 1795021200)],
                limit_type: Some("five_hour".into()),
                overage_status: Some("rejected".into()),
                overage_disabled_reason: Some("org_level_disabled_until".into()),
                using_overage: Some(false),
            }
        );
        // CLI가 어떤 차례로 주든(줄의 차례는 serde_json이 남기지 않는다) five_hour·seven_day 다음 모르는 창은 이름순
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","unifiedWindows":{"seven_day_opus":{"utilization":0.8},"seven_day":{"utilization":0.5,"status":"allowed_warning"},"five_hour":{},"overage_x":{"utilization":0.1}}}}"#;
        let r = rate_of(&norm().on_out(&serde_json::from_str(line).unwrap()));
        assert_eq!(r.windows.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["five_hour", "seven_day", "overage_x", "seven_day_opus"]);
        assert_eq!((r.windows[3].utilization, r.windows[3].status.clone(), r.windows[0].utilization), (Some(0.8), None, None), "없는 칸은 없다");
        assert_eq!((r.five_hour, r.seven_day, r.limit_type.clone(), r.using_overage), (None, Some(0.5), None, None));
        // 창이 없는 줄 (옛 CLI)
        let r = rate_of(&norm().on_out(&json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed"}})));
        assert_eq!(r, RateLimit { status: Some("allowed".into()), ..Default::default() });
    }

    /// 고를 수 있는 모델 (`available_models`): `initialize` 답의 `models[]` 그대로의 차례·값 (명령 목록 다음), `value`가 글이 아닌 줄만 뺀다.
    /// 목록이 없거나 비면 내지 않는다
    #[test]
    fn available_models_from_initialize_answer() {
        let models = json!([
            {"value": "default", "displayName": "Default (recommended)", "description": "Opus 5.5", "resolvedModel": "claude-opus-5-5", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
            {"value": "claude-haiku-4-5-20251001", "displayName": "Haiku 4.5", "resolvedModel": "claude-haiku-4-5-20251001"},
            {"value": 7, "displayName": "값이 글이 아니다"},
            {"value": "odd", "displayName": " "},
        ]);
        let answer = |m: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {"commands": [], "models": m}}});
        let outs = norm().on_out(&answer(models));
        let kinds: Vec<&str> = outs.iter().filter_map(|o| if let Out::Event(e) = o { Some(e.kind()) } else { None }).collect();
        assert_eq!(kinds.last(), Some(&"available_models"), "명령 목록 다음: {kinds:?}");
        let Some(Out::Event(B::AvailableModels(list))) = outs.last() else { panic!("{outs:?}") };
        assert_eq!(list.models.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(), ["default", "claude-haiku-4-5-20251001", "odd"]);
        assert_eq!(list.models[0].effort_levels, ["low", "medium", "high", "xhigh", "max"]);
        assert_eq!((list.models[0].supports_effort, list.models[0].description.as_deref()), (Some(true), Some("Opus 5.5")));
        assert_eq!((list.models[1].supports_effort, list.models[1].effort_levels.len()), (None, 0), "없는 칸은 모른다");
        assert_eq!(list.models[2].display_name.as_deref(), Some(" "), "값은 그 CLI가 준 그대로");
        for empty in [json!([]), Value::Null] {
            assert!(!norm().on_out(&answer(empty)).iter().any(|o| matches!(o, Out::Event(B::AvailableModels(_)))));
        }
        assert_eq!(list.login, None, "계정 칸이 없으면(옛 판) 로그인을 모른다");
    }

    /// 목록과 같이 로그인: `initialize` 답의 `account` (Claude Code 2.1.335 실제 모양). 로그인하지 않은 Anthropic 계정만 false다. API 키는
    /// `tokenSource`가 `none`이어도 `apiKeySource`가 있어 false가 아니다
    #[test]
    fn the_models_login_comes_from_the_initialize_account() {
        let login_of = |account: Value| {
            let line = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {"commands": [], "models": [{"value": "default"}], "account": account}}});
            let outs = norm().on_out(&line);
            let Some(Out::Event(B::AvailableModels(list))) = outs.last() else { panic!("{outs:?}") };
            list.login
        };
        assert_eq!(login_of(json!({"tokenSource": "none", "apiProvider": "firstParty"})), Some(false), "로그아웃");
        assert_eq!(login_of(json!({"email": "a@b.c", "organization": "o", "subscriptionType": "Claude Max", "apiProvider": "firstParty"})), Some(true), "claude.ai 로그인");
        assert_eq!(login_of(json!({"tokenSource": "none", "apiKeySource": "ANTHROPIC_API_KEY", "apiProvider": "firstParty"})), Some(true), "API 키");
        assert_eq!(login_of(json!({"tokenSource": "ANTHROPIC_AUTH_TOKEN", "apiProvider": "firstParty"})), Some(true), "bearer 토큰");
        assert_eq!(login_of(json!({"apiProvider": "bedrock"})), Some(true), "Bedrock");
        assert_eq!(login_of(json!({"apiProvider": "vertex"})), Some(true), "Vertex");
        assert_eq!(login_of(json!({"tokenSource": "none", "apiProvider": "bedrock"})), Some(true), "Anthropic 계정이 아니면 false가 아니다");
        assert_eq!(login_of(Value::Null), None);
    }

    /// CLI가 스스로 권한 모드를 바꾸면(`system/status`) 모델·effort를 다시 묻는다 (agent spec 맞대기). 같은 모드면 묻지 않는다
    #[test]
    fn mode_change_asks_settings_again() {
        let mut n = norm();
        let status = |m: &str| json!({"type": "system", "subtype": "status", "status": null, "permissionMode": m});
        let asks = |outs: &[Out]| outs.iter().any(|o| matches!(o, Out::Request(GET_SETTINGS)));
        assert!(asks(&n.on_out(&status("default"))));
        assert!(!asks(&n.on_out(&status("default"))), "같은 모드");
        assert!(asks(&n.on_out(&status("plan"))));
    }

    fn model_names(outs: &[Out]) -> Vec<(Option<String>, Option<String>)> {
        patches(outs).into_iter().map(|p| (p.model, p.model_name)).filter(|(m, n)| m.is_some() || n.is_some()).collect()
    }

    /// 머리줄의 모델 표시 이름 = `initialize` 답 `models[]`에서 `init` 모델의 `displayName` (`resolvedModel`이나 `value`가
    /// 같은 줄, `default` 줄은 맨 나중에). 둘 중 어느 것이 먼저 와도, 모델이 바뀌면 다시, 이름이 없는 모델이면 이름 없이 모델만
    #[test]
    fn model_name_from_initialize_models() {
        let models = json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
            {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5"},
            {"value": "claude-opus-4-8", "resolvedModel": "claude-opus-4-8", "displayName": "Opus 4.8"},
            {"value": "sonnet[1m]", "displayName": "Sonnet (1M context)"},
            {"value": "default", "resolvedModel": "claude-only-default", "displayName": "Default (recommended)"},
        ]);
        let answer = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {"commands": [], "models": models}}});
        let init = |m: &str| json!({"type": "system", "subtype": "init", "model": m, "tools": [], "mcp_servers": [], "slash_commands": []});
        let s = |a: &str| Some(a.to_string());
        // initialize 답이 먼저: 첫 init이 모델과 이름을 같이
        let mut n = norm();
        assert!(model_names(&n.on_out(&answer)).is_empty(), "모델을 모르면 이름도 내지 않는다");
        assert_eq!(model_names(&n.on_out(&init("claude-opus-5-5"))), [(s("claude-opus-5-5"), s("Opus 5.5"))], "default 줄보다 opus 줄");
        assert!(model_names(&n.on_out(&init("claude-opus-5-5"))).is_empty(), "같으면 다시 내지 않는다");
        // `/model`로 바꾸면 다시. value가 같은 줄도, default 줄뿐이면 그 이름
        assert_eq!(model_names(&n.on_out(&init("claude-opus-4-8"))), [(s("claude-opus-4-8"), s("Opus 4.8"))]);
        assert_eq!(model_names(&n.on_out(&init("sonnet[1m]"))), [(s("sonnet[1m]"), s("Sonnet (1M context)"))], "resolvedModel이 없으면 value로");
        assert_eq!(model_names(&n.on_out(&init("claude-only-default"))), [(s("claude-only-default"), s("Default (recommended)"))]);
        // 목록에 없는 모델: 이름 없이 모델만 (받는 쪽은 그 모델의 이름이 없는 것으로)
        assert_eq!(model_names(&n.on_out(&init("claude-x-9"))), [(s("claude-x-9"), None)]);
        assert_eq!(model_names(&n.on_out(&init("claude-haiku-5-5"))), [(s("claude-haiku-5-5"), s("Haiku 5.5"))]);
        // init이 먼저: init은 모델만, initialize 답이 이름만
        let mut n = norm();
        assert_eq!(model_names(&n.on_out(&init("claude-opus-5-5"))), [(s("claude-opus-5-5"), None)]);
        assert_eq!(model_names(&n.on_out(&answer)), [(None, s("Opus 5.5"))]);
        assert!(model_names(&n.on_out(&init("claude-opus-5-5"))).is_empty(), "이미 낸 이름은 다시 내지 않는다");
        // 표시 이름이 없거나 빈 줄은 맞대지 않는다. 목록이 없는 답(옛 CLI)이면 이름 없음
        let mut n = norm();
        let odd = json!({"type": "control_response", "response": {"response": {"commands": [], "models": [{"value": "m1", "displayName": " "}, {"value": "m1"}]}}});
        n.on_out(&odd);
        assert_eq!(model_names(&n.on_out(&init("m1"))), [(s("m1"), None)]);
        let mut n = norm();
        n.on_out(&json!({"type": "control_response", "response": {"response": {"commands": []}}}));
        assert_eq!(model_names(&n.on_out(&init("claude-opus-5-5"))), [(s("claude-opus-5-5"), None)]);
    }

    /// 머리줄의 모델 = CLI가 알린 지금 답하는 모델. plan 모드에서 Claude Code는 별칭 규칙으로 답하는 모델을 바꾸는데
    /// (haiku로 띄워도 sonnet이 답한다) `-p`의 `init`은 그대로 haiku다 (2.1.325로 확인): 본 에이전트의 답이 쓴 모델이 이기고, `init`은
    /// 그 프로세스의 앞 `init`과 달라졌을 때만(`/model`), 둘 다 없으면 `get_settings` 답의 `applied.model`
    #[test]
    fn shown_model_is_the_model_that_answers() {
        let models = json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5"},
            {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5"},
        ]);
        let initialize = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {"commands": [], "models": models}}});
        let settings = |m: &str| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-get-settings-1", "response": {"effective": {"model": "haiku"}, "sources": [], "applied": {"model": m, "effort": "high"}}}});
        let init = |m: &str| json!({"type": "system", "subtype": "init", "model": m, "tools": [], "mcp_servers": [], "slash_commands": []});
        let answer = |m: &str, parent: Option<&str>| json!({"type": "assistant", "message": {"id": "msg_1", "model": m, "role": "assistant", "content": [{"type": "text", "text": "a"}]}, "parent_tool_use_id": parent, "session_id": "s"});
        let s = |a: &str| Some(a.to_string());
        let asks = |outs: &[Out]| outs.iter().any(|o| matches!(o, Out::Request(GET_SETTINGS)));
        let mut n = norm();
        n.on_out(&initialize);
        // 띄우자마자 get_settings 답만 있을 때: CLI가 정한 모델 (실제 id)
        assert_eq!(model_names(&n.on_out(&settings("claude-haiku-5-5"))), [(s("claude-haiku-5-5"), s("Haiku 5.5"))]);
        assert!(model_names(&n.on_out(&init("claude-haiku-5-5"))).is_empty(), "같은 모델");
        // plan 모드: sonnet이 답한다 → 머리줄은 sonnet. 답한 모델이 바뀐 것으로는 effort를 다시 묻지 않는다
        let outs = n.on_out(&answer("claude-sonnet-5-5", None));
        assert_eq!(model_names(&outs), [(s("claude-sonnet-5-5"), s("Sonnet 5.5"))]);
        assert!(matches!(&outs[0], Out::Event(B::SessionState(_))) && matches!(&outs[1], Out::Event(B::AgentMessageChunk(_))), "모델이 답의 글보다 먼저: {outs:?}");
        assert!(!asks(&outs));
        assert!(model_names(&n.on_out(&answer("claude-sonnet-5-5", None))).is_empty(), "같으면 다시 내지 않는다");
        // 다음 턴의 init은 haiku 그대로: sonnet을 덮지 않고 effort도 다시 묻지 않는다
        let outs = n.on_out(&init("claude-haiku-5-5"));
        assert!(model_names(&outs).is_empty() && !asks(&outs), "{outs:?}");
        // 다시 물은 get_settings(`/effort` 뒤 등)도 덮지 않는다
        assert!(model_names(&n.on_out(&settings("claude-haiku-5-5"))).is_empty());
        // 서브에이전트의 답, 사용량 한도 안내(`<synthetic>`)는 머리줄의 모델이 아니다
        assert!(model_names(&n.on_out(&answer("claude-haiku-5-5", Some("toolu_1")))).is_empty());
        assert!(model_names(&n.on_out(&answer("<synthetic>", None))).is_empty());
        assert!(model_names(&n.on_out(&json!({"type": "assistant", "message": {"id": "m", "content": []}}))).is_empty(), "모델 칸이 없는 답");
        // plan을 나오면 haiku가 답한다
        assert_eq!(model_names(&n.on_out(&answer("claude-haiku-5-5", None))), [(s("claude-haiku-5-5"), s("Haiku 5.5"))]);
        // `/model`: init의 모델이 앞 init과 달라지면 그것으로 (effort도 다시 묻는다), 이름이 없는 모델이면 이름 없이
        let outs = n.on_out(&init("claude-x-1"));
        assert_eq!(model_names(&outs), [(s("claude-x-1"), None)]);
        assert!(asks(&outs));
        // 답보다 init이 먼저인 새 프로세스: init의 모델, 그 뒤 get_settings 답은 덮지 않는다
        let mut n = norm();
        assert_eq!(model_names(&n.on_out(&init("claude-haiku-5-5"))), [(s("claude-haiku-5-5"), None)], "목록 전이라 이름 없음");
        assert_eq!(model_names(&n.on_out(&initialize)), [(None, s("Haiku 5.5"))], "목록이 오면 보인 모델의 이름만");
        assert!(model_names(&n.on_out(&settings("claude-opus-5-5"))).is_empty());
        // 답이 먼저인 프로세스(init 없는 출력): 답의 모델, 그 뒤 get_settings 답은 덮지 않는다
        let mut n = norm();
        assert_eq!(model_names(&n.on_out(&answer("claude-sonnet-5-5", None))), [(s("claude-sonnet-5-5"), None)]);
        assert!(model_names(&n.on_out(&settings("claude-opus-5-5"))).is_empty());
    }

    /// `/model` 뒤 다시 물은 `get_settings`의 `applied.model`이 앞 답과 달라졌으면 `init`의 모델이 바뀐 것처럼
    /// 그 모델로 (다음 질문의 `init`까지 옛 모델이 남지 않게). plan 모드에서 답한 모델은 그대로: 그때 `applied.model`은 바뀌지 않는다
    #[test]
    fn a_changed_applied_model_shows_at_once() {
        let models = json!([
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5"},
            {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5"},
        ]);
        let initialize = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {"commands": [], "models": models}}});
        let settings = |m: &str| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-get-settings-1", "response": {"effective": {}, "sources": [], "applied": {"model": m, "effort": "high"}}}});
        let init = |m: &str| json!({"type": "system", "subtype": "init", "model": m, "tools": [], "mcp_servers": [], "slash_commands": []});
        let answer = |m: &str| json!({"type": "assistant", "message": {"id": "msg_1", "model": m, "role": "assistant", "content": []}, "parent_tool_use_id": null, "session_id": "s"});
        let s = |a: &str| Some(a.to_string());
        let mut n = norm();
        n.on_out(&initialize);
        assert_eq!(model_names(&n.on_out(&settings("claude-haiku-5-5"))), [(s("claude-haiku-5-5"), s("Haiku 5.5"))]);
        n.on_out(&init("claude-haiku-5-5"));
        assert_eq!(model_names(&n.on_out(&answer("claude-sonnet-5-5"))), [(s("claude-sonnet-5-5"), s("Sonnet 5.5"))], "plan 모드");
        assert!(model_names(&n.on_out(&settings("claude-haiku-5-5"))).is_empty(), "`/effort` 뒤 다시 물은 답: applied가 그대로면 답한 모델 그대로");
        // `/model opus` 뒤 턴 끝에 다시 물은 답: 바뀐 applied.model을 곧바로
        assert_eq!(model_names(&n.on_out(&settings("claude-opus-5-5"))), [(s("claude-opus-5-5"), s("Opus 5.5"))]);
        assert!(model_names(&n.on_out(&init("claude-opus-5-5"))).is_empty(), "다음 질문의 init은 이미 보인 모델");
        assert!(model_names(&n.on_out(&answer("claude-opus-5-5"))).is_empty());
        // init 뒤에 처음 온 get_settings 답은 기억만, 그 뒤 바뀌면 그것으로
        let mut n = norm();
        n.on_out(&initialize);
        n.on_out(&init("claude-haiku-5-5"));
        assert!(model_names(&n.on_out(&settings("claude-haiku-5-5"))).is_empty());
        assert_eq!(model_names(&n.on_out(&settings("claude-sonnet-5-5"))), [(s("claude-sonnet-5-5"), s("Sonnet 5.5"))]);
    }

    /// 녹화한 initialize 답(Claude Code 2.1.32x의 models[]) 뒤 녹화의 init: 머리줄 첫 칸에 모델 표시 이름
    #[test]
    fn recorded_initialize_gives_the_model_display_name() {
        let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), Arc::new(AtomicBool::new(false)));
        let mut outs = vec![];
        for name in ["control_initialize", "multiturn"] {
            let path = format!("{}/../../fixtures/claude/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let r: Value = serde_json::from_str(line).unwrap();
                if r["dir"] == "out" && (r["msg"]["type"] == "control_response" || r["msg"]["subtype"] == "init") {
                    outs.extend(n.on_out(&r["msg"]));
                }
            }
        }
        assert_eq!(model_names(&outs), [(Some("claude-opus-5-5".into()), Some("Opus 5.5".into()))]);
    }

    #[test]
    fn recorded_bash_suggestions_split_into_rule_and_mode_answers() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let outs = run("allow_session_bash");
        let (r, data) = outs.iter().find_map(|o| if let Out::PermissionRequested(r, d) = o { Some((r, d)) } else { None }).unwrap();
        let ids: Vec<&str> = r.options.iter().map(|o| o.option_id.as_str()).collect();
        assert_eq!(ids, vec!["allow", "allow_session", "allow_session_mode", "reject"]);
        assert_eq!(r.options[1].name, "이번 세션 동안 묻지 않기: Bash(touch porchr-a.txt)");
        assert!(data["suggestions"]["allow_session"].as_array().unwrap().iter().all(|s| s["type"] != "setMode"));
        let reqs = outs.iter().filter(|o| matches!(o, Out::PermissionRequested(..))).count();
        assert_eq!(reqs, 1, "둘째 touch는 묻지 않았다");
    }

    #[test]
    fn recorded_two_questions_single_and_multi() {
        let outs = run("ask_two_questions");
        let q = outs.iter().find_map(|o| if let Out::ElicitationRequested(r, _) = o { Some(r) } else { None }).unwrap();
        let p = &q.requested_schema.properties;
        assert!(matches!(p["q1"], porchr_proto::ElicitationProperty::String(_)));
        assert!(matches!(p["q2"], porchr_proto::ElicitationProperty::Array(_)));
        assert_eq!(p["q2"].options().len(), 3);
    }

    #[test]
    fn ask_user_question_becomes_elicitation() {
        let outs = run("ask_user_question");
        let qs: Vec<&ElicitationRequest> = outs.iter().filter_map(|o| if let Out::ElicitationRequested(r, _) = o { Some(r) } else { None }).collect();
        assert_eq!(qs.len(), 1);
        let q = qs[0];
        assert_eq!(q.message, "좋아하는 색은 무엇인가요?");
        assert_eq!(q.tool_call_id.as_deref(), Some("toolu_01JnjzdK5fpsfuQv7oaRdtBe"));
        let p = &q.requested_schema.properties["q1"];
        assert_eq!(p.title(), Some("색상"));
        let labels: Vec<&str> = p.options().iter().map(|o| o.value.as_str()).collect();
        assert_eq!(labels, vec!["빨강", "파랑"]);
        assert!(!outs.iter().any(|o| matches!(o, Out::PermissionRequested(..))), "권한 요청으로 내지 않는다");
    }

    #[test]
    fn exit_plan_mode_is_plan_approval_and_mode_changes_are_state() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let outs = run("exit_plan_mode");
        let reqs: Vec<(&PermissionRequest, &Value)> = outs.iter().filter_map(|o| if let Out::PermissionRequested(r, d) = o { Some((r, d)) } else { None }).collect();
        let (plan, data) = reqs.iter().find(|(r, _)| r.tool_call.name.as_deref() == Some("ExitPlanMode")).expect("계획 승인 요청");
        assert_eq!(plan.tool_call.title.as_deref(), Some("계획 승인"));
        let text = match plan.tool_call.content.as_deref() {
            Some([porchr_proto::ToolCallContent::Content { content: porchr_proto::ContentBlock::Text(t) }]) => t.text.clone(),
            other => panic!("계획 글이 내용에 있어야 한다: {other:?}"),
        };
        assert!(text.starts_with("# Plan: hello.txt"), "{text}");
        let ids: Vec<&str> = plan.options.iter().map(|o| o.option_id.as_str()).collect();
        assert_eq!(ids, vec!["allow", "allow_session", "reject"]);
        assert_eq!(data["suggestions"]["allow_session"][0]["mode"], "acceptEdits");
        // 승인 뒤 claude가 default 모드로 돌아간 것이 상태로 온다
        let modes: Vec<String> = events(&outs).iter().filter_map(|e| if let B::SessionState(p) = e { p.permission_mode.clone() } else { None }).collect();
        assert_eq!(modes, vec!["plan", "default"], "init의 plan, 승인 뒤 status의 default");
    }

    #[test]
    fn session_option_names_what_is_skipped_and_stays_in_session() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let outs = run("allow_session");
        let (r, data) = outs.iter().find_map(|o| if let Out::PermissionRequested(r, d) = o { Some((r, d)) } else { None }).unwrap();
        assert_eq!(r.options[1].name, "이번 세션 동안 편집은 묻지 않기");
        assert_eq!(data["suggestions"]["allow_session"][0]["mode"], "acceptEdits");
        // 실제 claude 2.1.316이 `touch`에 준 제안 (2026-11-02): 규칙(localSettings) + 폴더 + 모드
        let bash = json!([
            {"behavior": "allow", "destination": "localSettings", "rules": [{"ruleContent": "touch a.txt", "toolName": "Bash"}], "type": "addRules"},
            {"destination": "session", "directories": ["/w"], "type": "addDirectories"},
            {"destination": "session", "mode": "acceptEdits", "type": "setMode"}
        ]);
        let opts = session_options(&bash);
        assert_eq!(opts.len(), 2, "규칙과 모드는 다른 답이다");
        assert_eq!((opts[0].0, opts[0].1.as_str()), ("allow_session", "이번 세션 동안 묻지 않기: Bash(touch a.txt)"));
        assert_eq!(opts[0].2.as_array().map(Vec::len), Some(2), "규칙과 폴더");
        assert!(opts[0].2.as_array().unwrap().iter().all(|s| s["destination"] == "session"), "설정 파일에 쓰지 않는다");
        assert_eq!((opts[1].0, opts[1].1.as_str()), ("allow_session_mode", "이번 세션 동안 편집은 묻지 않기"));
        assert!(session_options(&Value::Null).is_empty());
        let modes: Vec<String> = events(&outs).iter().filter_map(|e| if let B::SessionState(p) = e { p.permission_mode.clone() } else { None }).collect();
        assert!(modes.ends_with(&["acceptEdits".to_string()]), "세션 동안 허용 뒤 acceptEdits: {modes:?}");
    }

    fn fixture_paths() -> Vec<PathBuf> {
        let dir = PathBuf::from(format!("{}/../../fixtures/claude", env!("CARGO_MANIFEST_DIR")));
        let mut v: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
        v.sort();
        v
    }

    /// 사용자 기록도 돌릴 때: `PORCHR_TEST_SESSIONS_DIR=~/.local/state/porchr/sessions` (세션 폴더마다 원본 조각, 압축 조각도)
    fn user_raw_paths() -> Vec<PathBuf> {
        let Ok(dir) = std::env::var("PORCHR_TEST_SESSIONS_DIR") else { return vec![] };
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| porchr_core::raw::segments(p).is_ok_and(|s| !s.is_empty())).collect();
        v.sort();
        v
    }

    /// 녹음 파일의 줄, 또는 세션 폴더의 원본 조각 전부의 줄 (실행 머리줄 `dir: run`도 든다)
    fn recorded_lines(path: &std::path::Path) -> Vec<String> {
        if path.is_dir() {
            let mut v = vec![];
            porchr_core::raw::for_each_line(path, |l| {
                v.push(String::from_utf8(l.to_vec()).expect("녹음은 UTF-8"));
                Ok(())
            })
            .unwrap();
            v
        } else {
            std::fs::read_to_string(path).unwrap().lines().map(String::from).collect()
        }
    }

    /// 녹음해 둔 claude 출력 전부를 돌려, 모든 줄이 이벤트가 되거나 예외 목록(is_listed)에 드는지 본다.
    /// 흘려 받은 글·생각 조각을 이은 것이 최종 메시지의 블록과 같은지도 본다 (예외 목록 "같은 내용"의 근거)
    #[test]
    fn every_recorded_line_is_an_event_or_listed() {
        use std::collections::BTreeMap;
        let mut dropped = vec![];
        let mut unlisted: BTreeMap<String, usize> = BTreeMap::new();
        let (mut lines, mut same, mut differ) = (0, 0, vec![]);
        for path in fixture_paths().into_iter().chain(user_raw_paths()) {
            let flag = Arc::new(AtomicBool::new(false));
            let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), flag.clone());
            let mut chunks: BTreeMap<String, String> = BTreeMap::new();
            for (i, line) in recorded_lines(&path).iter().enumerate() {
                let r: Value = serde_json::from_str(line).unwrap();
                match r["dir"].as_str() {
                    Some("in") if r["msg"]["request"]["subtype"] == "interrupt" => flag.store(true, Ordering::SeqCst),
                    Some("in") if r["msg"]["type"] == "user" => {
                        note_sent_content(&n.sent, &r["msg"]["message"]["content"]);
                        continue;
                    }
                    Some("out") => {}
                    _ => continue,
                }
                let v = &r["msg"];
                lines += 1;
                // 최종 메시지의 글·생각 블록 == 그때까지 낸 조각을 이은 것 (본 에이전트만, 서브에이전트는 블록으로 낸다)
                if v["type"] == "assistant" && v["parent_tool_use_id"].is_null() {
                    let id = v["message"]["id"].as_str().unwrap_or("");
                    for b in content_blocks(v) {
                        for kind in ["text", "thinking"] {
                            if b["type"] == kind {
                                let key = format!("{id}/{kind}");
                                let before = chunks.get(&key).cloned().unwrap_or_default();
                                let outs = n.clone_streamed_contains(&key);
                                // 흘려 받은 메시지만 비교한다 (흘려 받지 않은 것은 on_out이 블록을 낸다)
                                if outs {
                                    if before == b[kind].as_str().unwrap_or("") { same += 1 } else { differ.push(format!("{}:{} {key}", path.display(), i + 1)) }
                                }
                            }
                        }
                    }
                }
                let outs = n.on_out(v);
                for o in &outs {
                    match o {
                        Out::Event(B::AgentMessageChunk(c)) if c.parent_tool_call_id().is_none() => {
                            chunks.entry(format!("{}/text", c.message_id.as_deref().unwrap_or(""))).or_default().push_str(c.as_text().unwrap_or(""))
                        }
                        Out::Event(B::AgentThoughtChunk(c)) if c.parent_tool_call_id().is_none() => {
                            chunks.entry(format!("{}/thinking", c.message_id.as_deref().unwrap_or(""))).or_default().push_str(c.as_text().unwrap_or(""))
                        }
                        Out::Event(B::AgentOutput(a)) if a.kind == porchr_proto::AgentOutputKind::Unlisted => *unlisted.entry(a.source.clone()).or_default() += 1,
                        _ => {}
                    }
                }
                // 되돌림이 이벤트가 되지 않았으면 porchr가 보낸 글의 되돌림이다 (보낸 글과 맞댔다, 같은 내용). 그 밖의 되돌림은 이벤트가 된다
                if outs.is_empty() && !is_listed(v) && !is_replay(v) {
                    dropped.push(format!("{}:{} {}", path.display(), i + 1, source_of(v)));
                }
            }
        }
        eprintln!("줄 {lines}, 같은 블록 {same}, 목록에 없어 agent_output으로 보인 것: {unlisted:?}");
        assert!(dropped.is_empty(), "이벤트도 아니고 목록에도 없는 줄: {dropped:#?}");
        assert!(differ.is_empty(), "조각을 이은 것과 최종 블록이 다르다: {differ:#?}");
        assert!(same > 30, "{same}");
    }

    #[test]
    fn subagent_output_has_parent_and_image_result_is_kept() {
        let outs = run("subagent_image");
        let evs = events(&outs);
        const PARENT: &str = "toolu_01J46hwhPFSSxzo1WuE2HVQF";
        // 서브에이전트(Explore) 안쪽 도구 호출 둘 (Bash, SubagentHandback)과 그 결과에 부모 표시
        let inner: Vec<&ToolCall> = evs.iter().filter_map(|e| if let B::ToolCall(t) = e { Some(t) } else { None }).filter(|t| t.parent_tool_call_id() == Some(PARENT)).collect();
        assert_eq!(inner.iter().map(|t| t.name.as_deref().unwrap()).collect::<Vec<_>>(), ["Bash", "SubagentHandback"]);
        let results: Vec<&ToolCallUpdate> =
            evs.iter().filter_map(|e| if let B::ToolCallUpdate(u) = e { Some(u) } else { None }).filter(|u| u.parent_tool_call_id() == Some(PARENT)).collect();
        assert_eq!(results.len(), 2);
        assert!(format!("{:?}", results[0].content).contains("alpha.txt: alpha line one"));
        // 부모(Agent)와 본 에이전트 도구는 부모 표시가 없다
        let top: Vec<&str> = evs.iter().filter_map(|e| if let B::ToolCall(t) = e { (t.parent_tool_call_id().is_none()).then(|| t.name.as_deref().unwrap()) } else { None }).collect();
        assert_eq!(top, ["Agent", "Read"]);
        // 서브에이전트 글은 섞이지 않는다: 본 에이전트 글에는 서브에이전트 보고가 없다
        let main_text: String = evs.iter().filter_map(|e| if let B::AgentMessageChunk(c) = e { (c.parent_tool_call_id().is_none()).then(|| c.as_text().unwrap_or("")) } else { None }).collect();
        assert!(main_text.starts_with("I opened dot.png"), "{main_text}");
        // 그림 결과: image 조각 그대로
        let img = evs.iter().find_map(|e| match e {
            B::ToolCallUpdate(ToolCallUpdate { content: Some(c), .. }) => c.iter().find_map(|x| match x {
                porchr_proto::ToolCallContent::Content { content: porchr_proto::ContentBlock::Image(i) } => Some(i.clone()),
                _ => None,
            }),
            _ => None,
        });
        let img = img.expect("그림 결과");
        assert_eq!(img.mime_type, "image/png");
        assert!(img.data.starts_with("iVBORw0KGgo"));
        // 백그라운드 서브에이전트가 끝났다는 알림
        let note = evs.iter().find_map(|e| if let B::AgentOutput(a) = e { (a.kind == porchr_proto::AgentOutputKind::TaskNotification).then_some(a) } else { None });
        assert!(note.expect("작업 알림").text.as_deref().unwrap().contains("SubagentHandback"));
        assert!(!evs.iter().any(|e| matches!(e, B::AgentOutput(a) if a.kind == porchr_proto::AgentOutputKind::Unlisted)), "2.1.318 녹음은 모두 아는 줄");
    }

    fn one(n: &mut ClaudeNormalizer, v: Value) -> Vec<EventBody> {
        n.on_out(&v).into_iter().filter_map(|o| if let Out::Event(e) = o { Some(e) } else { None }).collect()
    }

    fn norm() -> ClaudeNormalizer {
        ClaudeNormalizer::new(PathBuf::from("/w"), Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn tool_results_are_whole_and_keep_unknown_pieces() {
        let mut n = norm();
        let long = "가".repeat(26_053);
        let evs = one(&mut n, json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": long.clone()}]}}));
        let [B::ToolCallUpdate(u)] = evs.as_slice() else { panic!("{evs:?}") };
        assert_eq!(u.content.as_ref().unwrap()[0], tools::text_content(long), "자르지 않는다");
        assert!(u.raw_output.is_none());
        // ToolSearch: tool_reference 조각 → 원래 내용 전부를 rawOutput에 (전에는 빈 결과로 보였다)
        let content = json!([{"type": "tool_reference", "tool_name": "WebFetch"}, {"type": "text", "text": "불러왔다"}]);
        let evs = one(&mut n, json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t2", "content": content.clone()}]}}));
        let [B::ToolCallUpdate(u)] = evs.as_slice() else { panic!("{evs:?}") };
        assert_eq!(u.raw_output.as_ref(), Some(&content));
        assert_eq!(u.content.as_ref().unwrap().len(), 1, "글 조각은 내용으로");
    }

    /// `--replay-user-messages`의 되돌림. Claude Code 2.1.322 실제 녹화 (쉬던 세션이 다른 Claude 세션의 `SendMessage`로 턴을 연다)
    #[test]
    fn replayed_peer_message_is_shown_and_own_echo_is_not() {
        use porchr_proto::AgentOutputKind as K;
        let outs = run("peer_message");
        let evs = events(&outs);
        let outputs: Vec<&AgentOutput> = evs.iter().filter_map(|e| if let B::AgentOutput(a) = e { Some(a) } else { None }).collect();
        // porchr가 보낸 첫 질문의 되돌림은 이벤트가 되지 않는다 (같은 내용). 되돌림에서 나온 것은 받은 글 하나뿐 (이름표가 아니라 원래 줄로 본다)
        let replayed: Vec<_> = outputs.iter().filter(|a| a.raw["isReplay"] == true).collect();
        assert_eq!(replayed.len(), 1, "{outputs:?}");
        assert!(!outputs.iter().any(|a| a.text.as_deref().is_some_and(|t| t.contains("Reply with just the word: ready"))), "보낸 질문이 겹쳐 보인다");
        let p = replayed[0];
        assert_eq!(p.source, "user");
        assert_eq!(p.kind, K::PeerMessage);
        assert_eq!(p.text.as_deref(), Some("ping from alpha"), "보낸 글 그대로");
        assert_eq!(p.meta, Some(json!({"porchr": {"peer": {"cli": "Claude Code", "name": "p44alpha-proj-92", "from": "uds:/tmp/cc-socks/26979.sock"}}})));
        assert!(p.raw["message"]["content"].as_str().unwrap().contains("<cross-session-message"), "모델이 받은 글 전부는 원래 줄에");
        // 받은 글은 그 턴의 에이전트 글보다 먼저
        let at = |pred: &dyn Fn(&EventBody) -> bool| evs.iter().position(|e| pred(e)).unwrap();
        let peer_at = at(&|e| matches!(e, B::AgentOutput(a) if a.kind == K::PeerMessage));
        let ends: Vec<usize> = evs.iter().enumerate().filter(|(_, e)| matches!(e, B::TurnEnded(_))).map(|(i, _)| i).collect();
        assert_eq!(ends.len(), 2);
        assert!(ends[0] < peer_at && peer_at < ends[1]);
        assert!(evs[peer_at..].iter().any(|e| matches!(e, B::AgentMessageChunk(_))));
        // command_lifecycle(줄 서 있던 글을 꺼내고 끝낸 신호, 글 없음)는 상태 신호다: 이벤트가 되지 않는다
        assert!(!outputs.iter().any(|a| a.source == "command_lifecycle"), "{outputs:?}");
        assert_eq!(outputs.iter().filter(|a| a.kind == K::Unlisted).count(), 0, "{outputs:?}");
    }

    /// 그림을 붙인 질문의 되돌림 (porchr#30): 글 블록을 이은 글과 그림 블록 수가 같으면 같은 내용. Claude Code는 큰 그림을 줄여 다른 형식으로
    /// 되돌린다 (실제 claude 2.1.332: 7.2 MB PNG → 0.6 MB JPEG, 작은 그림은 보낸 그대로). 되감기 대상은 그 글로 찾는다. 그림 수가 다르면 보낸 것이 아니다
    #[test]
    fn echoes_of_prompts_with_images_are_hidden_and_rewound_by_their_text() {
        let mut n = norm();
        let content = json!([
            {"type": "text", "text": "[Image #1] 무슨 색?"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
        ]);
        let replay = |c: &Value, uuid: &str| json!({"type": "user", "message": {"role": "user", "content": c}, "session_id": "s", "parent_tool_use_id": null, "uuid": uuid, "isReplay": true});
        assert!(!one(&mut n, replay(&content, "u0")).is_empty(), "보내지 않은 배열 되돌림은 보인다");
        // 보낸 그대로 (키 차례가 달라도)
        note_sent_content(&n.sent, &content);
        let reordered: Value = serde_json::from_str(
            r#"[{"text":"[Image #1] 무슨 색?","type":"text"},{"source":{"data":"iVBORw0KGgo=","media_type":"image/png","type":"base64"},"type":"image"}]"#,
        )
        .unwrap();
        assert!(one(&mut n, replay(&reordered, "u1")).is_empty());
        assert!(n.sent.lock().unwrap().queue.is_empty());
        assert_eq!(take_rewind_target(&n.sent, "[Image #1] 무슨 색?").as_deref(), Some("u1"), "되감기는 글로");
        // 줄여 다른 형식·데이터로 다시 인코딩한 되돌림도 자기 되돌림이다
        note_sent_content(&n.sent, &content);
        let mut shrunk = content.clone();
        shrunk[1]["source"] = json!({"type": "base64", "media_type": "image/jpeg", "data": "/9j/4AAQ"});
        assert!(one(&mut n, replay(&shrunk, "u2")).is_empty(), "다시 인코딩한 그림");
        assert_eq!(take_rewind_target(&n.sent, "[Image #1] 무슨 색?").as_deref(), Some("u2"));
        // 그림 수가 다르면 보낸 것이 아니다 (글만 같은 되돌림, 그림이 하나 더)
        note_sent_content(&n.sent, &content);
        assert!(!one(&mut n, replay(&json!([content[0].clone()]), "u3")).is_empty());
        let mut more = content.clone();
        more.as_array_mut().unwrap().push(content[1].clone());
        assert!(!one(&mut n, replay(&more, "u4")).is_empty());
        assert!(!one(&mut n, replay(&json!("[Image #1] 무슨 색?"), "u5")).is_empty(), "글만 되돌린 줄도 그림 든 질문의 것이 아니다");
        assert!(take_rewind_target(&n.sent, "[Image #1] 무슨 색?").is_none());
        assert!(one(&mut n, replay(&content, "u6")).is_empty());
        // 글 없이 그림만 보낸 질문: 되감기 글은 빈 글
        let only = json!([content[1].clone()]);
        note_sent_content(&n.sent, &only);
        assert!(one(&mut n, replay(&only, "u7")).is_empty());
        assert_eq!(take_rewind_target(&n.sent, "").as_deref(), Some("u7"));
        // 열쇠: 큰 base64를 붙들지 않는다
        note_sent_content(&n.sent, &content);
        assert_eq!(n.sent.lock().unwrap().queue.back(), Some(&EchoKey::WithImages { text: "[Image #1] 무슨 색?".into(), images: 1 }));
    }

    #[test]
    fn only_echoes_of_what_porchr_sent_are_hidden() {
        use porchr_proto::AgentOutputKind as K;
        let mut n = norm();
        let replay = |text: &str, extra: Value| {
            let mut v = json!({"type": "user", "message": {"role": "user", "content": text}, "session_id": "s", "parent_tool_use_id": null, "uuid": "u", "isReplay": true});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        let shown = |evs: &[EventBody]| match evs {
            [B::AgentOutput(a)] => (a.kind, a.text.clone()),
            other => panic!("{other:?}"),
        };
        // porchr가 보내지 않은 되돌림은 보인다 (로컬 명령 출력은 인자와 상관없이 되돌림 표시가 붙어 온다)
        assert_eq!(shown(&one(&mut n, replay("글", json!({})))), (K::CliText, Some("글".into())));
        // 보낸 글의 되돌림은 같은 내용
        note_sent(&n.sent, "글");
        assert!(one(&mut n, replay("글", json!({}))).is_empty());
        assert_eq!(shown(&one(&mut n, replay("글", json!({})))).0, K::CliText, "한 번 보낸 글은 한 번만 뺀다");
        note_sent(&n.sent, "둘");
        assert!(one(&mut n, replay("둘", json!({"origin": {"kind": "human"}}))).is_empty(), "사람이 친 것으로 표시돼 와도 보낸 글이면");
        // 되돌림이 없는 로컬 명령(`/effort`)의 글은 뒤 글의 되돌림과 같이 빠진다
        note_sent(&n.sent, "/effort low");
        note_sent(&n.sent, "셋");
        let stdout = "<local-command-stdout>Compacted</local-command-stdout>";
        assert_eq!(shown(&one(&mut n, replay(stdout, json!({})))), (K::CliText, Some(stdout.into())), "보낸 글 사이에 온 로컬 명령 출력");
        assert!(one(&mut n, replay("셋", json!({}))).is_empty());
        assert!(n.sent.lock().unwrap().queue.is_empty(), "{:?}", n.sent.lock().unwrap());
        // CLI가 스스로 넣은 글(예약 작업 등)은 되돌림이 아닌 user 줄처럼 보인다
        let evs = one(&mut n, replay("글", json!({"isSynthetic": true, "origin": {"kind": "task-notification", "subkind": "scheduled-trigger"}})));
        assert_eq!(shown(&evs), (K::CliText, Some("글".into())));
        // 다른 세션이 보낸 글은 보낸 글과 같아도 받은 글이다
        note_sent(&n.sent, "ping");
        let evs = one(&mut n, replay("ping", json!({"isSynthetic": true, "origin": {"kind": "peer", "from": "uds:/x.sock", "body": "ping"}})));
        assert_eq!(shown(&evs), (K::PeerMessage, Some("ping".into())));
        // 받은 글에 body가 없으면 모델이 받은 글 전부, 이름이 없으면 주소만
        let mut v = replay("", json!({"isSynthetic": true, "origin": {"kind": "peer", "from": "uds:/x.sock"}}));
        v["message"]["content"] = json!([{"type": "text", "text": "틀"}, {"type": "text", "text": "글"}]);
        let evs = one(&mut n, v);
        let [B::AgentOutput(a)] = evs.as_slice() else { panic!("{evs:?}") };
        assert_eq!((a.kind, a.text.as_deref()), (K::PeerMessage, Some("틀\n글")));
        assert_eq!(a.meta.as_ref().unwrap()["porchr"]["peer"], json!({"cli": "Claude Code", "from": "uds:/x.sock"}));
        // 같은 세션 안 백그라운드 서브에이전트가 보낸 글·끝 보고
        let evs = one(&mut n, replay("보고", json!({"isSynthetic": true, "origin": {"kind": "peer", "from": "agent:a1", "name": "검토", "senderTaskId": "a1", "handback": true, "body": "보고"}})));
        let [B::AgentOutput(a)] = evs.as_slice() else { panic!("{evs:?}") };
        assert_eq!(a.meta.as_ref().unwrap()["porchr"]["peer"], json!({"cli": "Claude Code", "name": "검토", "from": "agent:a1", "task": "a1", "handback": true}));
        // 되돌림이 아닌 user 글은 그대로 (CLI가 넣은 글)
        let evs = one(&mut n, json!({"type": "user", "message": {"role": "user", "content": "압축 요약"}}));
        assert!(matches!(evs.as_slice(), [B::AgentOutput(a)] if a.kind == K::CliText));
        // 권한 답의 되돌림(control_response)은 이벤트가 되지 않는다
        let echo = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1", "response": {"behavior": "allow", "updatedInput": {"command": "ls"}}}});
        assert!(one(&mut n, echo).is_empty());
    }

    /// 첫 턴 뒤의 `set_model`(spec 바꾸기)은 Claude Code가 `/model` 로컬 명령으로 기록하고 그 출력을 되돌림 줄로 낸다 (실제 claude
    /// 2.1.334에서 받은 모양). 그 글은 다음 사용자 글 앞에 붙어 모델에게 가니 porchr가 보낸 글의 되돌림으로 먹지 않고 그대로 보인다
    #[test]
    fn the_model_record_set_model_leaves_stays_visible() {
        use porchr_proto::AgentOutputKind as K;
        let mut n = norm();
        note_sent(&n.sent, "Reply with just: done");
        let stdout = "<local-command-stdout>Set model to `sonnet (claude-sonnet-5-5)`</local-command-stdout>";
        let line = json!({"type": "user", "message": {"role": "user", "content": stdout}, "session_id": "s", "parent_tool_use_id": null, "uuid": "af4e2a59", "timestamp": "2026-12-02T12:19:11.248Z", "isReplay": true, "local_command_run": {"command": "model", "args": "sonnet"}});
        let evs = one(&mut n, line);
        let [B::AgentOutput(a)] = evs.as_slice() else { panic!("{evs:?}") };
        assert_eq!((a.kind, a.text.as_deref()), (K::CliText, Some(stdout)));
        assert_eq!(a.raw["local_command_run"]["args"], "sonnet", "원래 줄 그대로");
        let echo = json!({"type": "user", "message": {"role": "user", "content": "Reply with just: done"}, "session_id": "s", "parent_tool_use_id": null, "uuid": "u2", "isReplay": true});
        assert!(one(&mut n, echo).is_empty(), "porchr가 보낸 글의 되돌림은 그대로 뺀다");
        assert!(n.sent.lock().unwrap().queue.is_empty());
    }

    /// 전에(인자 없이) 녹음한 `/compact`의 로컬 명령 출력 줄은 되돌림 표시가 붙어 있다. 그래도 보인다
    #[test]
    fn local_command_output_marked_as_replay_stays_visible() {
        use porchr_proto::AgentOutputKind as K;
        let outs = run("slash_commands");
        let found = events(&outs).into_iter().any(|e| matches!(e, B::AgentOutput(a) if a.kind == K::CliText && a.raw["isReplay"] == true && a.text.as_deref().is_some_and(|t| t.contains("Compacted"))));
        assert!(found, "Compacted 줄");
    }

    #[test]
    fn non_message_outputs_become_agent_output() {
        use porchr_proto::AgentOutputKind as K;
        let mut n = norm();
        let kind = |evs: &[EventBody]| match evs {
            [B::AgentOutput(a)] => (a.kind, a.text.clone()),
            other => panic!("{other:?}"),
        };
        // 훅: 빈 글({})이고 성공이면 상태 신호, 글이 있거나 실패하면 보인다
        let hook = |out: &str, code: i64| json!({"type": "system", "subtype": "hook_response", "hook_name": "SessionStart:startup", "output": out, "stdout": out, "stderr": "", "exit_code": code, "outcome": if code == 0 { "success" } else { "error" }});
        assert!(one(&mut n, hook("{}\n", 0)).is_empty());
        assert_eq!(kind(&one(&mut n, hook("오늘의 할 일: 시험\n", 0))), (K::Hook, Some("오늘의 할 일: 시험\n".into())));
        assert_eq!(kind(&one(&mut n, hook("", 2))).0, K::Hook, "실패한 훅은 글이 없어도 보인다");
        // 백그라운드 명령 알림 (기록의 모양)
        let note = json!({"type": "system", "subtype": "task_notification", "task_id": "b1", "status": "completed", "summary": "Background command \"Wait 5 seconds\" completed (exit code 0)", "output_file": "/tmp/x.output"});
        assert_eq!(kind(&one(&mut n, note)), (K::TaskNotification, Some("Background command \"Wait 5 seconds\" completed (exit code 0)".into())));
        // Claude Code가 넣은 사용자 쪽 글: 중단 글, 스킬 본문, 압축 요약(문자열)
        let user_text = |t: &str| json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": t}]}});
        assert_eq!(kind(&one(&mut n, user_text("[Request interrupted by user for tool use]"))).0, K::Interrupted);
        assert_eq!(kind(&one(&mut n, user_text("Base directory for this skill: /x"))).0, K::CliText);
        let summary = json!({"type": "user", "message": {"role": "user", "content": "This session is being continued from a previous conversation"}});
        assert_eq!(kind(&one(&mut n, summary)).0, K::CliText);
        // 목록에 없는 것: compact_boundary, 새 system 종류, 새 스트리밍 조각, JSON 아닌 줄
        let compact = json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"trigger": "manual", "pre_tokens": 24514}});
        let evs = one(&mut n, compact.clone());
        let [B::AgentOutput(a)] = evs.as_slice() else { panic!("{evs:?}") };
        assert_eq!((a.kind, a.source.as_str(), &a.raw), (K::Unlisted, "system/compact_boundary", &compact));
        assert_eq!(kind(&one(&mut n, json!({"type": "system", "subtype": "api_retry", "attempt": 1}))).0, K::Unlisted);
        let citations = json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "citations_delta", "citation": {}}}});
        assert_eq!(kind(&one(&mut n, citations)).0, K::Unlisted);
        assert_eq!(kind(&one(&mut n, json!({"_raw": "Warning: 무엇"}))), (K::Unlisted, Some("Warning: 무엇".into())));
        // 모르는 assistant 블록
        let evs = one(&mut n, json!({"type": "assistant", "message": {"id": "m9", "content": [{"type": "server_tool_use", "id": "s1", "name": "web_search"}]}}));
        assert!(matches!(evs.as_slice(), [B::AgentOutput(a)] if a.source == "assistant/server_tool_use"));
        // 상태 신호는 그대로 조용하다. vcs_state_changed는 2.1.319 기록의 모양 (git push·rebase 뒤)
        let vcs = json!({"type": "system", "subtype": "vcs_state_changed", "kind": "push", "cwd": "/w", "uuid": "u", "session_id": "s"});
        for v in [json!({"type": "system", "subtype": "task_progress"}), json!({"type": "tool_progress"}), json!({"type": "stream_event", "event": {"type": "message_stop"}}), vcs] {
            assert!(one(&mut n, v).is_empty());
        }
    }

    #[test]
    fn unknown_control_request_is_answered_and_shown() {
        let mut n = norm();
        let req = json!({"type": "control_request", "request_id": "r9", "request": {"subtype": "hook_callback", "callback_id": "c"}});
        let outs = n.on_out(&req);
        assert!(matches!(&outs[0], Out::Unsupported { subtype, .. } if subtype == "hook_callback"));
        let Out::Event(B::AgentOutput(a)) = &outs[1] else { panic!("{outs:?}") };
        assert_eq!(a.kind, porchr_proto::AgentOutputKind::UnsupportedRequest);
        assert_eq!(a.meta.as_ref().unwrap()["porchr"]["reply"]["response"]["error"], "porchr: hook_callback is not supported", "porchr가 보낸 답도 보인다");
    }

    #[test]
    fn turn_errors_are_kept_as_received() {
        let mut n = norm();
        let evs = one(&mut n, json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": ["[ede_diagnostic] 무엇", {"code": 1}]}));
        let Some(B::TurnEnded(t)) = evs.last() else { panic!("{evs:?}") };
        assert_eq!(t.errors.as_deref(), Some(&["[ede_diagnostic] 무엇".to_string(), "{\"code\":1}".to_string()][..]));
        let evs = one(&mut n, json!({"type": "result", "subtype": "success", "errors": []}));
        assert!(matches!(evs.last(), Some(B::TurnEnded(t)) if t.errors.is_none()));
    }

    /// 녹화에서 나온 ACP 종류 이벤트를 모두 ACP SDK로 읽고 다시 써서 같은지 본다
    #[test]
    fn all_recorded_acp_events_match_acp_v1() {
        use agent_client_protocol_schema::v1 as acp;
        fn strip(v: Value) -> Value {
            match v {
                Value::Object(m) => Value::Object(
                    m.into_iter()
                        .filter(|(_, v)| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                        .map(|(k, v)| (k, strip(v)))
                        .collect(),
                ),
                Value::Array(a) => Value::Array(a.into_iter().map(strip).collect()),
                other => other,
            }
        }
        let mut checked = 0;
        for name in ["multiturn", "interrupt", "permission_stdio", "permission_host_only", "resume", "ask_user_question", "exit_plan_mode", "allow_session", "allow_session_bash", "ask_two_questions", "subagent_image"] {
            for out in run(name) {
                let body = match out {
                    Out::Event(b) if b.is_acp() => b,
                    Out::ElicitationRequested(q, _) => {
                        // 질문은 ACP `elicitation/create`(form 모드, 세션 범위)와 같은 모양이어야 한다. requestId는 porchr 것이라 뺀다
                        let mut mine = serde_json::to_value(&q).unwrap();
                        let o = mine.as_object_mut().unwrap();
                        o.remove("requestId");
                        o.insert("sessionId".into(), json!("s"));
                        let parsed: acp::CreateElicitationRequest = serde_json::from_value(mine.clone()).expect("ACP가 못 읽는 질문");
                        assert_eq!(strip(serde_json::to_value(&parsed).unwrap()), strip(mine));
                        checked += 1;
                        continue;
                    }
                    Out::PermissionRequested(r, _) => {
                        let mine = json!({"sessionId": "s", "toolCall": r.tool_call, "options": r.options});
                        let parsed: acp::RequestPermissionRequest = serde_json::from_value(mine.clone()).expect("ACP가 못 읽는 권한 요청");
                        assert_eq!(strip(serde_json::to_value(&parsed).unwrap()), strip(mine));
                        checked += 1;
                        continue;
                    }
                    _ => continue,
                };
                let ours = serde_json::to_value(&body).unwrap();
                let mut update = ours["payload"].as_object().unwrap().clone();
                update.insert("sessionUpdate".into(), ours["kind"].clone());
                // ACP SDK는 기본값(status pending, kind other)을 쓰지 않는다. 뜻은 같다
                if body.kind() == "tool_call" && update.get("status") == Some(&json!("pending")) {
                    update.remove("status");
                }
                if body.kind() == "tool_call" && update.get("kind") == Some(&json!("other")) {
                    update.remove("kind");
                }
                let n = json!({"sessionId": "s", "update": update});
                let parsed: acp::SessionNotification = serde_json::from_value(n.clone()).unwrap_or_else(|e| panic!("{name}: ACP가 못 읽는다: {e}\n{n}"));
                assert_eq!(strip(serde_json::to_value(&parsed).unwrap()), strip(n), "{name}: {}", body.kind());
                checked += 1;
            }
        }
        assert!(checked > 50, "{checked}");
    }

    /// 세션 상태 패치만 모은다
    fn patches(outs: &[Out]) -> Vec<SessionStatePatch> {
        outs.iter().filter_map(|o| if let Out::Event(B::SessionState(p)) = o { Some(p.clone()) } else { None }).collect()
    }

    /// 백그라운드 작업 목록. 줄 모양은 이 Mac 기록(Claude Code 2.1.319)에서 옮겼다
    #[test]
    fn background_tasks_follow_the_list_with_tool_and_progress() {
        let mut n = norm();
        let list = |v: &[Out]| patches(v).into_iter().map(|p| p.background_tasks.expect("목록")).collect::<Vec<_>>();
        // 띄우면 빈 목록부터 온다: 낸 것이 없으니 조용하다
        let changed = |tasks: Value| json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks, "uuid": "u", "session_id": "s"});
        assert!(n.on_out(&changed(json!([]))).is_empty());
        let started = json!({"type": "system", "subtype": "task_started", "task_id": "a0887", "run_id": "r", "tool_use_id": "toolu_A", "description": "Pre-merge review", "subagent_type": "general-purpose", "is_backgrounded": true, "spawn_depth": 1, "task_type": "local_agent", "prompt": "검토", "uuid": "u", "session_id": "s"});
        assert!(n.on_out(&started).is_empty(), "목록에 들기 전에는 기억만");
        let agent = json!({"task_id": "a0887", "run_id": "r", "task_type": "local_agent", "subagent_type": "general-purpose", "description": "Pre-merge review"});
        let l = list(&n.on_out(&changed(json!([agent]))));
        assert_eq!(l.len(), 1);
        assert_eq!(l[0][0].task_type, "local_agent");
        assert_eq!(l[0][0].subagent_type.as_deref(), Some("general-purpose"));
        assert_eq!(l[0][0].description.as_deref(), Some("Pre-merge review"), "받은 설명 그대로");
        assert_eq!(l[0][0].tool_call_id.as_deref(), Some("toolu_A"), "task_started의 도구 호출");
        // 진행: 목록에 든 작업만
        let progress = |id: &str, tools: u64| json!({"type": "system", "subtype": "task_progress", "task_id": id, "run_id": "r", "tool_use_id": "toolu_A", "description": "Running Show the previous commit", "subagent_type": "general-purpose", "usage": {"total_tokens": 44866, "tool_uses": tools, "duration_ms": 12158}, "last_tool_name": "Bash", "uuid": "u", "session_id": "s"});
        let l = list(&n.on_out(&progress("a0887", 2)));
        let p = l[0][0].progress.as_ref().unwrap();
        assert_eq!((p.tool_uses, p.total_tokens, p.duration_ms), (Some(2), Some(44866), Some(12158)));
        assert_eq!((p.description.as_deref(), p.last_tool_name.as_deref()), (Some("Running Show the previous commit"), Some("Bash")));
        assert!(n.on_out(&progress("a0887", 2)).is_empty(), "같으면 내지 않는다");
        assert!(n.on_out(&progress("foreground", 1)).is_empty(), "목록에 없는 작업(앞에서 도는 서브에이전트)은 조용하다");
        // 서브에이전트가 띄운 명령: 목록 통째로, 진행은 남는다
        let bash = json!({"task_id": "bi0af", "run_id": "r2", "task_type": "local_bash", "description": "Build core", "parent_task_id": "a0887"});
        let l = list(&n.on_out(&changed(json!([agent, bash]))));
        assert_eq!(l[0].iter().map(|t| t.task_id.as_str()).collect::<Vec<_>>(), ["a0887", "bi0af"]);
        assert_eq!(l[0][1].parent_task_id.as_deref(), Some("a0887"));
        assert!(l[0][0].progress.is_some() && l[0][1].progress.is_none());
        assert!(n.on_out(&changed(json!([agent, bash]))).is_empty(), "같은 목록은 내지 않는다");
        // 끝: 알림은 그대로 보이고, 목록에서 빠진다
        let note = json!({"type": "system", "subtype": "task_notification", "task_id": "bi0af", "status": "completed", "summary": "Background command \"Build core\" completed (exit code 0)"});
        assert!(matches!(n.on_out(&note).as_slice(), [Out::Event(B::AgentOutput(_))]));
        let l = list(&n.on_out(&changed(json!([agent]))));
        assert_eq!(l[0].len(), 1);
        // 프로세스가 끝나면 빈 목록 (한 번만)
        assert_eq!(list(&n.on_exit()), vec![vec![]]);
        assert!(n.on_exit().is_empty());
        assert!(n.on_out(&changed(json!([]))).is_empty());
    }

    /// 녹음에서 낸 백그라운드 작업 목록들: 작업마다 (id, 띄운 도구 호출, 진행이 있나)
    fn recorded_task_lists(name: &str) -> Vec<Vec<(String, Option<String>, bool)>> {
        let path = PathBuf::from(format!("{}/../../fixtures/claude/{name}.jsonl", env!("CARGO_MANIFEST_DIR")));
        let mut n = norm();
        let mut out = vec![];
        for line in recorded_lines(&path) {
            let r: Value = serde_json::from_str(&line).unwrap();
            if r["dir"] != "out" {
                continue;
            }
            for p in patches(&n.on_out(&r["msg"])) {
                if let Some(b) = p.background_tasks {
                    out.push(b.iter().map(|t| (t.task_id.clone(), t.tool_call_id.clone(), t.progress.is_some())).collect());
                }
            }
        }
        out
    }

    /// porchr#80 녹화 (Claude Code 2.1.335): 백그라운드 작업 중에 닫은 세션을 이어 띄우고 보낸 글. claude가 그 글보다 먼저 멈춘 작업
    /// 알림을 처리하고 낸 빈 `result`(`origin` task-notification, `num_turns` 0)는 그 글의 턴 끝이 아니다: 턴 끝은 그 글의 답 뒤 하나.
    /// 작업 알림은 그대로 보인다
    #[test]
    fn a_self_turn_ending_before_the_sent_prompt_is_not_its_turn_end() {
        let evs_owned = run("resume_stopped_task");
        let evs = events(&evs_owned);
        assert_eq!(stop_reasons(&evs), ["end_turn"], "턴 끝은 하나");
        assert_eq!(turn_texts(&evs), ["/work/sandbox/sub"], "그 턴에 보낸 글의 답");
        assert!(evs.iter().any(|e| matches!(e, B::AgentOutput(a) if a.kind == AgentOutputKind::TaskNotification)), "멈춘 작업 알림은 보인다");
        // 보낸 글이 없으면(쉬는 세션) 스스로 연 턴의 빈 끝도 턴 끝이다 (그 턴을 닫는다)
        let empty = json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0, "result": "", "stop_reason": null, "origin": {"kind": "task-notification"}});
        let mut n = norm();
        assert_eq!(stop_reasons(&one(&mut n, empty.clone()).iter().collect::<Vec<_>>()), ["end_turn"], "보낸 글이 없다");
        // 보낸 글의 되돌림을 본 뒤면 턴 끝이다
        let echo = |text: &str| json!({"type": "user", "message": {"role": "user", "content": text}, "session_id": "s", "parent_tool_use_id": null, "uuid": "e1", "isReplay": true});
        note_sent(&n.sent, "질문");
        assert!(one(&mut n, empty.clone()).is_empty(), "되돌림 전: 턴 끝이 아니다 (상태로만)");
        assert!(one(&mut n, echo("질문")).is_empty(), "porchr가 보낸 글의 되돌림");
        assert_eq!(stop_reasons(&one(&mut n, empty.clone()).iter().collect::<Vec<_>>()), ["end_turn"], "되돌림 뒤");
        // 되돌림이 없는 로컬 명령: 그 앞의 빈 끝은 건너뛰고, 명령의 끝(`origin` 없음)이 턴 끝이다. 그 뒤의 빈 끝은 턴 끝
        note_sent(&n.sent, "/context");
        assert!(one(&mut n, empty.clone()).is_empty());
        let local = json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0, "result": "## Context Usage"});
        assert_eq!(stop_reasons(&one(&mut n, local).iter().collect::<Vec<_>>()), ["end_turn"]);
        assert_eq!(stop_reasons(&one(&mut n, empty.clone()).iter().collect::<Vec<_>>()), ["end_turn"], "명령이 끝난 뒤");
        // 모델을 부른 스스로 연 턴, 오류, 사용자의 글로 연 턴(`origin` 없음), porchr가 멈춘 턴은 늘 턴 끝
        let mut called = empty.clone();
        called["num_turns"] = json!(1);
        let mut failed = empty.clone();
        failed["is_error"] = json!(true);
        let mut own = empty.clone();
        own.as_object_mut().unwrap().remove("origin");
        for v in [called, failed, own] {
            note_sent(&n.sent, "또 질문");
            assert_eq!(one(&mut n, v.clone()).iter().filter(|e| matches!(e, B::TurnEnded(_))).count(), 1, "{v}");
        }
        let flag = Arc::new(AtomicBool::new(false));
        let mut n = ClaudeNormalizer::new(PathBuf::from("/w"), flag.clone());
        note_sent(&n.sent, "질문");
        flag.store(true, Ordering::SeqCst);
        assert_eq!(one(&mut n, empty).iter().filter(|e| matches!(e, B::TurnEnded(_))).count(), 1, "멈춘 턴");
    }

    #[test]
    fn background_task_lists_from_recordings() {
        let task = |id: &str, tool: Option<&str>, progress: bool| (id.to_string(), tool.map(String::from), progress);
        // 실제 녹화 (2.1.319, 백그라운드 Explore): 목록이 task_started보다 먼저 와도 도구 호출을 뒤에 붙인다
        let explore = "aa73de32b39c39422";
        let tool = Some("toolu_01J46hwhPFSSxzo1WuE2HVQF");
        assert_eq!(
            recorded_task_lists("subagent_image"),
            vec![vec![task(explore, None, false)], vec![task(explore, tool, false)], vec![task(explore, tool, true)], vec![task(explore, tool, true)], vec![]]
        );
        // 화면 시험용 녹화: 첫 턴이 끝나도 둘이 남고, 둘째 턴에서 하나씩 빠진다
        let (b, a) = (task("bbuild01", Some("toolu_bg_bash"), false), task("a1review0", Some("toolu_bg_agent"), false));
        let a2 = task("a1review0", Some("toolu_bg_agent"), true);
        assert_eq!(recorded_task_lists("background_tasks"), vec![vec![b.clone()], vec![b.clone(), a], vec![b, a2.clone()], vec![a2], vec![]]);
    }

    /// 사용량 한도 (porchr#1): 2026-11-11 실제 porchr 세션(Claude Code 2.1.322)이 5시간 한도에 걸린 세 줄을 줄인 모양.
    /// rejected → 한도 오류의 합성 assistant 메시지 → 오류 결과. 그 턴의 `turn_ended` 바로 앞에 한도를 알린다
    #[test]
    fn usage_limit_turn_is_reported_before_turn_end() {
        let rejected = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": 1794397800u64, "rateLimitType": "five_hour", "overageStatus": "rejected", "unifiedWindows": {"five_hour": {"utilization": 1, "resetsAt": 1794397800u64, "status": "rejected"}, "seven_day": {"utilization": 0.6, "resetsAt": 1794416400u64, "status": "allowed"}}}, "uuid": "u1", "session_id": "s"});
        let limited = json!({"type": "assistant", "message": {"id": "599cb4c5", "model": "<synthetic>", "role": "assistant", "stop_reason": "stop_sequence", "type": "message", "content": [{"type": "text", "text": "You've hit your limit · your 5-hour limit resets 8:50pm (Asia/Seoul)"}]}, "parent_tool_use_id": null, "session_id": "s", "uuid": "u2", "error": "rate_limit", "is_api_error_message": true, "api_error_status": 429, "api_error": "usage_limit_reached", "api_error_params": {"rate_limit_info": {"status": "rejected", "resetsAt": 1794397800u64, "rateLimitType": "five_hour"}}});
        let result = json!({"type": "result", "subtype": "success", "is_error": true, "terminal_reason": "api_error", "stop_reason": "stop_sequence", "api_error": "usage_limit_reached", "result": "You've hit your limit · your 5-hour limit resets 8:50pm (Asia/Seoul)", "session_id": "s", "num_turns": 2});
        let mut n = norm();
        // Claude Code 자기 설정: 어느 곳에도 없다
        let settings = |sources: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-get-settings-1", "response": {"effective": {}, "sources": sources, "applied": {"model": "opus", "effort": "high"}}}});
        n.on_out(&settings(json!([{"source": "userSettings", "settings": {"theme": "dark"}}])));
        assert!(matches!(n.on_out(&rejected).as_slice(), [Out::Event(B::RateLimit(r))] if r.status.as_deref() == Some("rejected")));
        let outs = n.on_out(&limited);
        assert!(outs.iter().any(|o| matches!(o, Out::Event(B::AgentMessageChunk(_)))), "한도 안내 글은 그대로 보인다: {outs:?}");
        let outs = n.on_out(&result);
        let at = |f: &dyn Fn(&Out) -> bool| outs.iter().position(f);
        let hit = at(&|o| matches!(o, Out::UsageLimited(_))).expect("한도를 알린다");
        let end = at(&|o| matches!(o, Out::Event(B::TurnEnded(t)) if t.is_error)).unwrap();
        assert!(hit < end && at(&|o| matches!(o, Out::Conversation { .. })).unwrap() < end);
        let Out::UsageLimited(h) = &outs[hit] else { unreachable!() };
        assert_eq!(h, &UsageLimitHit { resets_at: 1794397800, limit_type: Some("five_hour".into()), cli_setting: None, continue_text: USAGE_LIMIT_CONTINUE.into() });
        // 다음 턴은 보통으로 끝난다: 알리지 않는다 (지난 턴의 것을 들고 있지 않다)
        let ok = json!({"type": "result", "subtype": "success", "is_error": false, "stop_reason": "end_turn", "result": "ok", "session_id": "s"});
        assert!(!n.on_out(&ok).iter().any(|o| matches!(o, Out::UsageLimited(_))));
        // rejected만 보고 다른 오류로 끝난 턴도 알리지 않는다 (서브에이전트의 한도 오류도 본 에이전트가 멈춘 것이 아니다)
        n.on_out(&rejected);
        let mut sub = limited.clone();
        sub["parent_tool_use_id"] = json!("toolu_1");
        n.on_out(&sub);
        let other = json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "session_id": "s"});
        assert!(!n.on_out(&other).iter().any(|o| matches!(o, Out::UsageLimited(_))));
        // 사용자가 멈춘 턴(cancelled)은 알리지 않는다
        let flag = Arc::new(AtomicBool::new(false));
        let mut m = ClaudeNormalizer::new(PathBuf::from("/w"), flag.clone());
        m.on_out(&rejected);
        m.on_out(&limited);
        flag.store(true, Ordering::SeqCst);
        let outs = m.on_out(&other);
        assert!(outs.iter().any(|o| matches!(o, Out::Event(B::TurnEnded(t)) if t.stop_reason == "cancelled")) && !outs.iter().any(|o| matches!(o, Out::UsageLimited(_))), "{outs:?}");
        // Claude Code 자기 설정: 프로젝트 파일의 false는 끈다 (어디든 false면 끔), true만 있으면 켬
        n.on_out(&settings(json!([{"source": "userSettings", "settings": {"autoContinueAtUsageLimit": true}}, {"source": "projectSettings", "settings": {"autoContinueAtUsageLimit": false}}])));
        n.on_out(&rejected);
        n.on_out(&limited);
        let outs = n.on_out(&result);
        assert!(outs.iter().any(|o| matches!(o, Out::UsageLimited(h) if h.cli_setting == Some(false))), "{outs:?}");
        n.on_out(&settings(json!([{"source": "userSettings", "settings": {"autoContinueAtUsageLimit": true}}])));
        n.on_out(&limited);
        assert!(n.on_out(&result).iter().any(|o| matches!(o, Out::UsageLimited(h) if h.cli_setting == Some(true))));
        // 사용자 false라도 관리 설정 true가 이긴다 (덮어쓰는 차례), 프로젝트의 true는 켜지 못한다
        assert_eq!(auto_continue_setting(&json!([{"source": "userSettings", "settings": {"autoContinueAtUsageLimit": false}}, {"source": "policySettings", "settings": {"autoContinueAtUsageLimit": true}}])), Some(true));
        assert_eq!(auto_continue_setting(&json!([{"source": "userSettings", "settings": {"autoContinueAtUsageLimit": false}}, {"source": "projectSettings", "settings": {"autoContinueAtUsageLimit": true}}])), Some(false));
        assert_eq!(auto_continue_setting(&json!([{"source": "localSettings", "settings": {"autoContinueAtUsageLimit": true}}])), None);
        // 사용량 한도가 아닌 429는 한도로 보지 않는다
        let mut other429 = limited.clone();
        other429["api_error"] = json!("rate_limit_error");
        other429["api_error_params"] = json!({});
        n.on_out(&rejected);
        n.on_out(&other429);
        let plain = json!({"type": "result", "subtype": "success", "is_error": true, "stop_reason": "stop_sequence", "result": "429", "session_id": "s"});
        assert!(!n.on_out(&plain).iter().any(|o| matches!(o, Out::UsageLimited(_))), "다른 429");
    }

    /// effort: `get_settings` 답의 `applied.effort`만 믿는다. 답 모양은 실제 claude 2.1.319로 확인했다 (2026-11-10)
    #[test]
    fn effort_comes_from_get_settings_answer() {
        let asks = Arc::new(AtomicU8::new(0));
        let mut n = norm().with_settings_asks(asks.clone());
        let effort = |v: &[Out]| patches(v).into_iter().map(|p| p.effort.expect("effort")).collect::<Vec<_>>();
        let answer = |applied: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-get-settings-1", "response": {"effective": {"model": "opus"}, "sources": [{"source": "userSettings", "settings": {}}], "applied": applied}}});
        let e = effort(&n.on_out(&answer(json!({"model": "claude-opus-5-5", "effort": "xhigh", "advisor": null}))));
        assert_eq!(e, vec![AppliedEffort { level: Some("xhigh".into()) }]);
        let same = n.on_out(&answer(json!({"model": "claude-opus-5-5", "effort": "xhigh"})));
        assert!(patches(&same).is_empty(), "같으면 머리줄은 내지 않는다");
        // 알린 값은 늘 코어에 (agent spec 맞대기): 모델, effort (null이면 effort를 받지 않는 모델, 칸이 없으면 모른다)
        let reported = |v: &[Out]| v.iter().find_map(|o| if let Out::SettingsReported { model, effort } = o { Some((model.clone(), effort.clone())) } else { None });
        assert_eq!(reported(&same), Some((Some("claude-opus-5-5".into()), Some(Some("xhigh".into())))));
        let null = n.on_out(&answer(json!({"model": "claude-haiku-4-5", "effort": null})));
        assert_eq!(effort(&null), vec![AppliedEffort { level: None }], "null = effort를 보내지 않는다");
        assert_eq!(reported(&null), Some((Some("claude-haiku-4-5".into()), Some(None))));
        let unknown = n.on_out(&answer(json!({"model": "m"})));
        assert!(patches(&unknown).iter().all(|p| p.effort.is_none()), "effort 칸을 모르는 CLI는 모르는 것");
        assert_eq!(reported(&unknown), Some((Some("m".into()), None)));
        // 이 CLI가 get_settings를 모르면 오류 답: 조용하다 (제어 줄)
        assert!(n.on_out(&json!({"type": "control_response", "response": {"subtype": "error", "request_id": "porchr-get-settings-2", "error": "get_settings is not available on this connection"}})).is_empty());
        // `/effort`·`/model` 질문 뒤 턴 끝 둘에서 다시 묻는다 (먼저 온 것이 Claude Code가 스스로 연 턴일 수 있다)
        let result = json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0, "result": "Set effort level to medium (this session only)"});
        assert!(!n.on_out(&result).iter().any(|o| matches!(o, Out::Request(_))));
        asks.store(SETTINGS_ASKS, Ordering::SeqCst);
        // 문맥 창 크기도 같이 다시 묻는다 (`/model`이면 모델이 바뀌었다)
        let requests = |outs: Vec<Out>| outs.into_iter().filter_map(|o| if let Out::Request(r) = o { Some(r) } else { None }).collect::<Vec<_>>();
        assert_eq!(requests(n.on_out(&result)), [GET_SETTINGS, GET_CONTEXT_USAGE]);
        assert_eq!(requests(n.on_out(&result)), [GET_SETTINGS, GET_CONTEXT_USAGE], "둘째 턴 끝에도");
        assert!(!n.on_out(&result).iter().any(|o| matches!(o, Out::Request(_))), "그다음은 묻지 않는다");
        // init의 모델이 바뀌면 묻는다. 처음 init은 띄울 때 이미 물었다
        let init = |m: &str| json!({"type": "system", "subtype": "init", "model": m, "tools": [], "mcp_servers": []});
        let mut n = norm();
        assert!(!n.on_out(&init("claude-opus-5-5")).iter().any(|o| matches!(o, Out::Request(_))));
        assert!(!n.on_out(&init("claude-opus-5-5")).iter().any(|o| matches!(o, Out::Request(_))));
        assert_eq!(requests(n.on_out(&init("claude-sonnet-5-5"))), [GET_SETTINGS, GET_CONTEXT_USAGE]);
    }

    #[test]
    fn effort_commands_and_request_line() {
        for t in ["/effort", "/effort medium", "  /model sonnet", "/model\n"] {
            assert!(changes_effort(t), "{t}");
        }
        for t in ["/effortless", "effort high", "/models", "글 /effort", ""] {
            assert!(!changes_effort(t), "{t}");
        }
        let r = porchr_request(GET_SETTINGS);
        assert_eq!(r["request"], json!({"subtype": "get_settings"}));
        assert!(r["request_id"].as_str().unwrap().starts_with("porchr-get-settings-"));
        // 문맥 창 크기는 summary만 (full은 토큰 세기 API를 부른다)
        let r = porchr_request(GET_CONTEXT_USAGE);
        assert_eq!(r["request"], json!({"subtype": "get_context_usage", "detail": "summary"}));
        assert!(r["request_id"].as_str().unwrap().starts_with(CONTEXT_USAGE_RID));
    }

    /// `initialize` 답의 `current_permission_mode`는 첫 턴 전의 머리줄 모드 (그 뒤 첫 `init`은 같은 모드를 다시 내지 않는다,
    /// `mcp_status` 답과 같은 식). `session_title_changed`는 글 없는 상태 신호이고 코어에 알린다
    #[test]
    fn initialize_mode_and_title_signal() {
        let mut n = norm();
        let init_answer = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "porchr-init-1", "response": {
            "commands": [{"name": "compact", "description": "d"}], "current_permission_mode": "acceptEdits"}}});
        let outs = n.on_out(&init_answer);
        assert_eq!(patches(&outs).iter().map(|p| p.permission_mode.clone()).collect::<Vec<_>>(), [Some("acceptEdits".to_string())]);
        let init = json!({"type": "system", "subtype": "init", "model": "opus", "permissionMode": "acceptEdits", "tools": [], "mcp_servers": [], "slash_commands": []});
        let first = patches(&n.on_out(&init));
        assert_eq!((first[0].model.as_deref(), first[0].permission_mode.as_deref()), (Some("opus"), None), "같은 모드는 다시 내지 않는다");
        assert_eq!((first[0].tools, first[0].mcp_servers.clone()), (Some(0), Some(vec![])), "다시 띄운 프로세스의 첫 init: 도구 0·MCP 없음도 낸다 (앞 실행 값이 남지 않게)");
        let plan = json!({"type": "system", "subtype": "init", "model": "opus", "permissionMode": "plan", "tools": [], "mcp_servers": [], "slash_commands": []});
        assert_eq!(patches(&n.on_out(&plan))[0].permission_mode.as_deref(), Some("plan"));
        let changed = json!({"type": "system", "subtype": "session_title_changed", "title": "Login fix", "uuid": "u", "session_id": "s"});
        assert!(is_listed(&changed), "상태 신호 목록 (흐린 줄이 아니다)");
        assert_eq!(n.on_out(&changed), [Out::TitleChanged("Login fix".into())]);
        assert!(n.on_out(&json!({"type": "system", "subtype": "session_title_changed"})).is_empty(), "이름이 없으면 알릴 것이 없다");
    }

    /// 이번 턴의 응답 길이만 모은다 (porchr#8)
    fn turn_chars(outs: &[Out]) -> Vec<u64> {
        outs.iter().filter_map(|o| if let Out::TurnProgress(n) = o { Some(*n) } else { None }).collect()
    }

    /// 본 에이전트의 조각 하나 (`kind`: text·thinking·input·signature)
    fn delta(kind: &str, text: &str) -> Value {
        let (ty, field) = match kind {
            "text" => ("text_delta", "text"),
            "thinking" => ("thinking_delta", "thinking"),
            "signature" => ("signature_delta", "signature"),
            _ => ("input_json_delta", "partial_json"),
        };
        let mut d = json!({"type": ty});
        d[field] = json!(text);
        stream(json!({"type": "content_block_delta", "index": 0, "delta": d}))
    }

    /// 가려진 생각 조각: 글은 비고 짐작 토큰만 (Claude Code 2.1.326 기록 모양)
    fn estimated(n: Option<u64>) -> Value {
        stream(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "", "estimated_tokens": n}}))
    }

    fn stream(event: Value) -> Value {
        json!({"type": "stream_event", "event": event, "parent_tool_use_id": null, "session_id": "s"})
    }

    fn frame(t: &str) -> Value {
        match t {
            "message_start" => stream(json!({"type": t, "message": {"id": "msg_1", "content": []}})),
            "content_block_start" => stream(json!({"type": t, "index": 0, "content_block": {"type": "text", "text": ""}})),
            _ => stream(json!({"type": t, "index": 0})),
        }
    }

    fn output_tokens(n: u64) -> Value {
        stream(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"input_tokens": 2, "output_tokens": n}}))
    }

    fn sub_of(mut v: Value) -> Value {
        v["parent_tool_use_id"] = json!("toolu_1");
        v
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// porchr#8: 글·도구 입력은 UTF-16 글자 수, 생각 글은 블록마다 `ceil(글자 수 / 4) × 4`. 처음 센 것은 바로, 그 뒤는 0.5초에 한 번까지
    #[test]
    fn turn_chars_count_text_tool_input_and_thinking_text() {
        let t0 = Instant::now();
        let mut n = norm();
        assert!(n.on_out_at(&frame("message_start"), t0).is_empty());
        assert!(n.on_out_at(&frame("content_block_start"), t0).is_empty());
        assert_eq!(turn_chars(&n.on_out_at(&delta("thinking", "생각해"), t0)), [4], "생각 글 3자 = 1토큰, 이번 턴에 처음 센 것은 바로 낸다");
        let outs = n.on_out_at(&delta("thinking", "보자"), t0 + ms(100));
        assert!(turn_chars(&outs).is_empty(), "0.5초 안은 묶는다");
        assert!(matches!(events(&outs)[..], [B::AgentThoughtChunk(_)]), "생각 조각은 그대로 낸다: {outs:?}");
        assert_eq!(turn_chars(&n.on_out_at(&frame("content_block_stop"), t0 + ms(200))), [8], "블록이 끝나면 바로 낸다 (생각 2토큰)");
        assert!(n.on_out_at(&frame("content_block_start"), t0 + ms(300)).is_empty());
        let outs = n.on_out_at(&delta("text", "a😀"), t0 + ms(400));
        assert!(turn_chars(&outs).is_empty() && matches!(events(&outs)[..], [B::AgentMessageChunk(_)]), "{outs:?}");
        assert!(n.on_out_at(&delta("input", "{\"a\":"), t0 + ms(500)).is_empty(), "도구 입력 조각은 이벤트가 되지 않고 세기만 한다");
        assert!(n.on_out_at(&delta("text", ""), t0 + ms(699)).is_empty());
        // 생각 8 + 글 3(😀는 UTF-16 둘) + 도구 입력 5 + 2
        assert_eq!(turn_chars(&n.on_out_at(&delta("input", "1}"), t0 + ms(700))), [18], "앞으로 낸 때에서 0.5초가 지났다");
        assert!(turn_chars(&n.on_out_at(&delta("text", "b"), t0 + ms(1100))).is_empty());
        assert_eq!(turn_chars(&n.on_out_at(&delta("text", "c"), t0 + ms(1200))), [20]);
    }

    /// 가려진 생각: 글이 빈 조각의 짐작 토큰 × 4. 짐작이 있던 블록의 서명은 짐작을 그 ÷ 4까지만 올린다. 짐작이 없던 블록은 서명 길이 × 0.75를 더한다
    #[test]
    fn turn_chars_redacted_thinking_estimate_and_signature() {
        let t0 = Instant::now();
        let mut n = norm();
        n.on_out_at(&frame("message_start"), t0);
        n.on_out_at(&frame("content_block_start"), t0);
        assert_eq!(turn_chars(&n.on_out_at(&estimated(Some(50)), t0)), [200], "짐작 50토큰");
        assert!(n.on_out_at(&estimated(None), t0 + ms(600)).is_empty(), "짐작도 글도 없으면 세지 않는다");
        assert_eq!(turn_chars(&n.on_out_at(&estimated(Some(189)), t0 + ms(700))), [956], "블록의 짐작을 모은다 (239토큰)");
        let thinking_with_estimate = stream(json!({"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "글이 있어도", "estimated_tokens": 1}}));
        n.on_out_at(&thinking_with_estimate, t0 + ms(800));
        assert_eq!(turn_chars(&n.on_out_at(&frame("content_block_stop"), t0 + ms(800))), [960], "짐작이 있으면 생각 글은 세지 않는다");
        // 짐작이 있던 블록: 서명 1600자 → 1200자 = 300토큰 > 짐작 10이라 블록 시작 값 960 + 300 × 4
        n.on_out_at(&frame("content_block_start"), t0 + ms(900));
        n.on_out_at(&estimated(Some(10)), t0 + ms(900));
        n.on_out_at(&delta("signature", &"s".repeat(1600)), t0 + ms(900));
        assert_eq!(turn_chars(&n.on_out_at(&frame("content_block_stop"), t0 + ms(900))), [2160], "짐작을 서명 ÷ 4까지 올린다 (서명을 더하지는 않는다)");
        // 짐작이 없던 블록 (빈 생각 글, 서명만): round(402 × 0.75) = 302 (301.5는 올린다)
        n.on_out_at(&frame("content_block_start"), t0 + ms(1000));
        assert!(n.on_out_at(&delta("thinking", ""), t0 + ms(1000)).iter().all(|o| !matches!(o, Out::Event(B::AgentThoughtChunk(_)))));
        n.on_out_at(&delta("signature", &"s".repeat(402)), t0 + ms(1000));
        assert_eq!(turn_chars(&n.on_out_at(&frame("content_block_stop"), t0 + ms(1000))), [2462], "서명만 있는 블록: 서명 길이 × 0.75를 더한다");
    }

    /// `message_delta.usage.output_tokens`: 메시지가 시작할 때 값 + 출력 토큰 × 4까지 올리고, 내리지는 않는다. 그 뒤 그 메시지의 생각은 올리지 않는다
    #[test]
    fn turn_chars_rise_to_output_tokens() {
        let t0 = Instant::now();
        let mut n = norm();
        n.on_out_at(&frame("message_start"), t0);
        assert_eq!(turn_chars(&n.on_out_at(&delta("text", "ok"), t0)), [2]);
        assert!(turn_chars(&n.on_out_at(&output_tokens(4), t0 + ms(10))).is_empty(), "0.5초 안은 묶는다");
        assert_eq!(turn_chars(&n.on_out_at(&frame("message_stop"), t0 + ms(20))), [16], "출력 4토큰까지 올린다");
        // 다음 메시지(같은 턴): 시작할 때 16
        n.on_out_at(&frame("message_start"), t0 + ms(30));
        n.on_out_at(&delta("text", "abc"), t0 + ms(40));
        n.on_out_at(&output_tokens(1), t0 + ms(50));
        assert_eq!(turn_chars(&n.on_out_at(&frame("message_stop"), t0 + ms(60))), [20], "16 + 1 × 4 > 19");
        n.on_out_at(&frame("message_start"), t0 + ms(70));
        n.on_out_at(&delta("text", &"x".repeat(40)), t0 + ms(80));
        n.on_out_at(&output_tokens(2), t0 + ms(90));
        n.on_out_at(&estimated(Some(100)), t0 + ms(95));
        n.on_out_at(&delta("signature", "abcd"), t0 + ms(95));
        assert_eq!(turn_chars(&n.on_out_at(&frame("message_stop"), t0 + ms(100))), [60], "내리지 않는다 (20 + 2 × 4 < 60), 출력 토큰 뒤의 생각·서명은 올리지 않는다");
        assert_eq!(turn_chars(&n.on_out_at(&output_tokens(30), t0 + ms(700))), [140], "0.5초가 지났으면 바로 (20 + 30 × 4)");
    }

    /// 서브에이전트 안쪽은 세지 않는다 (메시지 틀도). 블록·메시지가 끝나면 앞으로 낸 값과 다를 때 바로 낸다. 0은 내지 않는다. 메시지가 시작하기 전의 생각은 세지 않는다
    #[test]
    fn turn_chars_skip_subagent_and_flush_at_block_end() {
        let t0 = Instant::now();
        let mut n = norm();
        assert!(turn_chars(&n.on_out_at(&frame("content_block_stop"), t0)).is_empty(), "센 것이 없으면(0) 내지 않는다");
        assert!(turn_chars(&n.on_out_at(&estimated(Some(9)), t0)).is_empty(), "메시지가 시작하기 전의 생각은 세지 않는다 (Claude Code도 같다)");
        n.on_out_at(&frame("message_start"), t0);
        let outs = n.on_out_at(&sub_of(delta("text", "안쪽 글")), t0);
        assert!(turn_chars(&outs).is_empty(), "서브에이전트 안쪽 조각은 세지 않는다: {outs:?}");
        for v in [delta("input", "{}"), estimated(Some(9)), output_tokens(99), frame("content_block_stop"), frame("message_stop")] {
            assert!(turn_chars(&n.on_out_at(&sub_of(v), t0)).is_empty());
        }
        assert_eq!(turn_chars(&n.on_out_at(&delta("text", "abc"), t0 + ms(10))), [3]);
        assert!(turn_chars(&n.on_out_at(&delta("text", "de"), t0 + ms(20))).is_empty());
        n.on_out_at(&sub_of(frame("message_start")), t0 + ms(25));
        n.on_out_at(&sub_of(frame("content_block_start")), t0 + ms(25));
        assert_eq!(turn_chars(&n.on_out_at(&frame("content_block_stop"), t0 + ms(40))), [5], "블록이 끝나면 0.5초 안이어도 낸다");
        assert!(n.on_out_at(&frame("content_block_stop"), t0 + ms(50)).is_empty(), "앞으로 낸 값과 같으면 내지 않는다");
        assert!(n.on_out_at(&frame("message_stop"), t0 + ms(60)).is_empty());
        assert!(n.on_out_at(&delta("input", "{\"x\""), t0 + ms(70)).is_empty(), "블록 끝에 낸 때에서도 0.5초를 센다");
        assert_eq!(turn_chars(&n.on_out_at(&output_tokens(3), t0 + ms(75))), Vec::<u64>::new(), "서브에이전트의 메시지 틀은 본 메시지의 시작 값을 바꾸지 않았다");
        assert_eq!(turn_chars(&n.on_out_at(&frame("message_stop"), t0 + ms(80))), [12], "0 + 3 × 4 > 9, 메시지가 끝나도 낸다");
    }

    /// 서브에이전트의 메시지 틀은 본 메시지의 셈(메시지·블록 시작 값, 짐작)을 바꾸지 않고, 그 블록·메시지 끝에 밀린 값을 내지 않는다
    #[test]
    fn turn_chars_subagent_frames_do_not_touch_the_main_message() {
        let t0 = Instant::now();
        let mut n = norm();
        n.on_out_at(&frame("message_start"), t0);
        n.on_out_at(&frame("content_block_start"), t0);
        assert_eq!(turn_chars(&n.on_out_at(&estimated(Some(10)), t0)), [40]);
        // 서브에이전트 블록이 시작해도 본 블록은 짐작이 있던 블록이다: 서명은 짐작을 올리기만 한다 (블록을 갈랐다면 서명 6자를 더해 46)
        n.on_out_at(&sub_of(frame("content_block_start")), t0 + ms(10));
        n.on_out_at(&delta("signature", "abcdefgh"), t0 + ms(20));
        assert!(turn_chars(&n.on_out_at(&frame("content_block_stop"), t0 + ms(30))).is_empty(), "값이 그대로라 내지 않는다");
        // 서브에이전트 메시지가 시작해도 본 메시지의 시작 값은 0 그대로 (40으로 바꿨다면 끝 값이 40 + 15 × 4 = 100)
        n.on_out_at(&sub_of(frame("message_start")), t0 + ms(40));
        n.on_out_at(&frame("content_block_start"), t0 + ms(50));
        assert!(turn_chars(&n.on_out_at(&delta("text", "ab"), t0 + ms(60))).is_empty(), "42는 0.5초 안이라 밀려 있다");
        for f in ["content_block_stop", "message_stop"] {
            assert!(turn_chars(&n.on_out_at(&sub_of(frame(f)), t0 + ms(70))).is_empty(), "서브에이전트의 {f}는 밀린 값을 내지 않는다");
        }
        n.on_out_at(&sub_of(output_tokens(99)), t0 + ms(80));
        n.on_out_at(&output_tokens(15), t0 + ms(90));
        assert_eq!(turn_chars(&n.on_out_at(&frame("message_stop"), t0 + ms(100))), [60], "본 메시지의 출력 토큰만: 0 + 15 × 4");
    }

    /// 턴이 끝나면(`result`) 다음 턴은 0부터 센다. 턴 끝에 0을 따로 내지 않는다
    #[test]
    fn turn_chars_start_from_zero_each_turn() {
        let t0 = Instant::now();
        let mut n = norm();
        n.on_out_at(&frame("message_start"), t0);
        assert_eq!(turn_chars(&n.on_out_at(&delta("text", "첫 턴의 글"), t0)), [6]);
        assert!(turn_chars(&n.on_out_at(&delta("text", "더"), t0 + ms(100))).is_empty());
        let end = n.on_out_at(&json!({"type": "result", "subtype": "success", "session_id": "s"}), t0 + ms(200));
        assert!(turn_chars(&end).is_empty(), "턴 끝에는 내지 않는다 (남은 1글자도): {end:?}");
        assert!(turn_chars(&n.on_out_at(&estimated(Some(5)), t0 + ms(300))).is_empty(), "다음 턴은 메시지가 시작하기 전이다");
        assert_eq!(turn_chars(&n.on_out_at(&delta("text", "ab"), t0 + ms(300))), [2], "다음 턴은 0부터, 처음 센 조각은 바로");
    }

    /// 녹음마다 턴 끝의 응답 길이. Claude Code 2.1.327의 셈을 그대로 옮긴 따로 짠 셈(파이썬)으로 뽑았다
    const RECORDED_TURN_CHARS: &[(&str, &[u64])] = &[
        ("allow_session", &[2116]),
        ("allow_session_bash", &[756]),
        ("ask_two_questions", &[996]),
        ("ask_user_question", &[1194]),
        ("background_tasks", &[0, 0]),
        ("control_initialize", &[]),
        ("control_usage", &[]),
        ("exit_plan_mode", &[3303]),
        ("interrupt", &[863, 16]),
        ("markdown", &[1256]),
        ("multiturn", &[16, 663]),
        ("peer_message", &[0, 0]),
        ("permission_host_only", &[4153, 1948]),
        ("permission_stdio", &[2592, 1223]),
        ("resume", &[20]),
        // 흘려 받은 조각을 뺀 녹음. 이 셈은 보낸 글을 따라가지 않아 스스로 연 턴의 빈 끝도 턴 끝으로 센다
        ("resume_stopped_task", &[0, 0]),
        ("rewind", &[7731, 7731, 7731, 7731, 7731, 7731, 7731, 7731]),
        ("slash_commands", &[16, 0, 0]),
        ("subagent_image", &[5200]),
    ];

    /// 턴마다의 토큰 (porchr#28), 녹음 전부로 두 판: 그 턴의 몫을 알리는 판은 턴 끝마다 `turn_ended.tokens`가 그 result의
    /// `model_usage_since_last_result` 그대로 (모델마다·비용·준 차례), 그 칸을 뺀 판(옛 Claude Code)은 `usage`를 그 턴에 답한 본 에이전트의
    /// 모델에 비용 없이 `mainLoopOnly`. 원본으로 다시 세는 것(`RawTokenCounter`)도 같은 값을 낸다. 사용자 기록(`PORCHR_TEST_SESSIONS_DIR`)도
    #[test]
    fn turn_tokens_from_recordings() {
        use porchr_core::adapter::RawTokens;
        use porchr_proto::{ModelTokens, TurnTokens};
        #[derive(serde::Deserialize)]
        struct Line {
            dir: String,
            msg: Option<Box<serde_json::value::RawValue>>,
        }
        let (mut counted, mut with_since) = (0, 0);
        for strip in [false, true] {
            for path in fixture_paths().into_iter().chain(user_raw_paths()) {
                let name = path.file_stem().unwrap().to_string_lossy().to_string();
                let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), Arc::new(AtomicBool::new(false)));
                let mut raw = crate::tokens::RawTokenCounter::default();
                // 시험이 따로 따라가는 그 턴의 본 고리 모델 (옛 판의 기대값)
                let (mut turn_model, mut now_model): (Option<String>, Option<String>) = (None, None);
                for line in recorded_lines(&path) {
                    let l: Line = serde_json::from_str(&line).unwrap();
                    match l.dir.as_str() {
                        "run" => {
                            let h: porchr_proto::store::RunHeader = serde_json::from_str(&line).unwrap();
                            // 새로 띄운 실행은 새 프로세스 (`/clear`로 넘어온 실행은 같은 프로세스가 잇는다)
                            if h.cleared_from.is_none() {
                                (turn_model, now_model) = (None, None);
                                n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), Arc::new(AtomicBool::new(false)));
                            }
                            raw.run(&h);
                            continue;
                        }
                        "out" => {}
                        _ => continue,
                    }
                    let Some(msg) = l.msg else { continue };
                    let mut text = msg.get().to_string();
                    let Ok(mut v) = serde_json::from_str::<Value>(&text) else { continue };
                    let is_result = v["type"] == "result";
                    if strip && is_result && v.get("model_usage_since_last_result").is_some() {
                        v.as_object_mut().unwrap().remove("model_usage_since_last_result");
                        text = v.to_string();
                    }
                    let ours = raw.out(&text);
                    if is_result {
                        n.result_line(&text);
                    }
                    let live: Vec<Option<TurnTokens>> = n.on_out(&v).into_iter().filter_map(|o| match o {
                        Out::Event(B::TurnEnded(t)) => Some(t.tokens),
                        _ => None,
                    }).collect();
                    match (v["type"].as_str(), v["subtype"].as_str()) {
                        (Some("system"), Some("init")) => now_model = v["model"].as_str().map(String::from).or(now_model),
                        (Some("assistant"), _) if v["parent_tool_use_id"].is_null() => {
                            if let Some(m) = v["message"]["model"].as_str().filter(|m| !m.is_empty() && *m != "<synthetic>") {
                                (turn_model, now_model) = (Some(m.to_string()), Some(m.to_string()));
                            }
                        }
                        _ => {}
                    }
                    if !is_result {
                        assert_eq!(ours, None, "{name}: 턴 끝 줄만");
                        continue;
                    }
                    assert_eq!(live.len(), 1, "{name}: 턴 끝 하나");
                    let got = live[0].clone();
                    assert_eq!(ours, got, "{name}: 원본으로 다시 센 것이 실시간과 같다");
                    let model = turn_model.take().or(now_model.clone());
                    match (v.get("model_usage_since_last_result"), &got) {
                        (Some(since), _) => {
                            with_since += 1;
                            let since = since.as_object().unwrap();
                            let want: Vec<&String> = since.keys().filter(|k| {
                                let u = &since[*k];
                                ["inputTokens", "outputTokens", "cacheReadInputTokens", "cacheCreationInputTokens"].iter().any(|f| u[*f].as_u64().unwrap_or(0) > 0)
                                    || u["costUSD"].as_f64().is_some_and(|c| c > 0.0)
                            }).collect();
                            let Some(t) = got else {
                                assert!(want.is_empty(), "{name}: 몫이 있으면 tokens {since:?}");
                                continue;
                            };
                            assert!(!t.main_loop_only, "{name}");
                            // 준 차례: 받은 줄에서 그 칸 뒤의 이름 자리
                            let at = text.find("model_usage_since_last_result").unwrap();
                            let pos = |m: &str| text[at..].find(&format!("\"{m}\"")).unwrap();
                            assert!(t.models.windows(2).all(|w| pos(&w[0].model) < pos(&w[1].model)), "{name}: 준 차례 {t:?}");
                            assert_eq!(t.models.len(), want.len(), "{name}: 모두 0인 모델만 빠진다");
                            for m in &t.models {
                                let u = &since[&m.model];
                                assert_eq!(
                                    (m.input_tokens, m.output_tokens, m.cache_read_tokens, m.cache_write_tokens, m.cost_usd),
                                    (
                                        u["inputTokens"].as_u64().unwrap_or(0),
                                        u["outputTokens"].as_u64().unwrap_or(0),
                                        u["cacheReadInputTokens"].as_u64().unwrap_or(0),
                                        u["cacheCreationInputTokens"].as_u64().unwrap_or(0),
                                        u["costUSD"].as_f64()
                                    ),
                                    "{name}: {}",
                                    m.model
                                );
                            }
                            counted += 1;
                        }
                        (None, got) => {
                            let u = &v["usage"];
                            let f = |k: &str| u[k].as_u64().unwrap_or(0);
                            let want = ModelTokens {
                                model: model.unwrap_or_else(|| "?".into()),
                                input_tokens: f("input_tokens"),
                                output_tokens: f("output_tokens"),
                                cache_read_tokens: f("cache_read_input_tokens"),
                                cache_write_tokens: f("cache_creation_input_tokens"),
                                cost_usd: None,
                            };
                            let zero = want.input_tokens + want.output_tokens + want.cache_read_tokens + want.cache_write_tokens == 0;
                            let want = (!zero).then(|| TurnTokens { models: vec![want], main_loop_only: true });
                            assert_eq!(got, &want, "{name}: 옛 판은 본 고리의 usage를 그 턴의 모델에");
                            counted += usize::from(want.is_some());
                        }
                    }
                }
            }
        }
        eprintln!("센 턴 {counted}, 몫을 알린 턴 끝 {with_since}");
        assert!(counted > 30 && with_since > 20, "녹음에 턴이 있다: {counted} {with_since}");
    }

    /// 녹음 전부를 받은 시각대로 돌린다: 턴마다 값은 늘어나기만 하고, 턴의 마지막 값은 위 표와 같고, 조각보다 적게 낸다.
    /// 사용자 기록(`PORCHR_TEST_SESSIONS_DIR`)은 늘어나기만 하는지만 보고 턴 끝 값을 찍는다
    #[test]
    fn turn_chars_from_recordings() {
        let t0 = Instant::now();
        let (mut deltas, mut sent) = (0, 0);
        let user: HashSet<PathBuf> = user_raw_paths().into_iter().collect();
        for path in fixture_paths().into_iter().chain(user.iter().cloned()) {
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            let flag = Arc::new(AtomicBool::new(false));
            let mut n = ClaudeNormalizer::new(PathBuf::from("/work/sandbox"), flag.clone());
            let (mut ends, mut got): (Vec<u64>, Vec<u64>) = (vec![], vec![]);
            for line in recorded_lines(&path) {
                let r: Value = serde_json::from_str(&line).unwrap();
                match r["dir"].as_str() {
                    Some("out") => {}
                    Some("in") if r["msg"]["request"]["subtype"] == "interrupt" => {
                        flag.store(true, Ordering::SeqCst);
                        continue;
                    }
                    _ => continue,
                }
                let v = &r["msg"];
                if v["type"] == "stream_event" && v["event"]["type"] == "content_block_delta" && v["parent_tool_use_id"].is_null() {
                    deltas += 1;
                }
                // 녹음은 처음부터의 초(`t`), 원본 조각은 밀리초 시각(`ts`)
                let secs = r["t"].as_f64().or_else(|| r["ts"].as_f64().map(|t| t / 1000.0)).unwrap_or(0.0);
                got.extend(turn_chars(&n.on_out_at(v, t0 + Duration::from_secs_f64(secs))));
                if v["type"] == "result" {
                    assert!(got.windows(2).all(|w| w[0] < w[1]), "{name}: 턴 동안 늘어나기만 한다 {got:?}");
                    sent += got.len();
                    ends.push(got.last().copied().unwrap_or(0));
                    got.clear();
                }
            }
            if user.contains(&path) {
                eprintln!("{name} {ends:?}");
                continue;
            }
            let want = RECORDED_TURN_CHARS.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("{name}: 표에 없는 녹음 (턴 끝 값을 표에 더한다)")).1;
            assert_eq!(ends, want, "{name}: 턴 끝의 응답 길이");
        }
        eprintln!("조각 {deltas}, 낸 응답 길이 {sent}");
        assert!(sent > 15 && sent < deltas / 2, "묶어 낸다: 조각 {deltas}, 낸 것 {sent}");
    }
}
