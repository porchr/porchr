//! 띄운 `codex app-server` 하나와의 대화 (상태 기계, [`Talk`]). 줄마다 JSON-RPC인데 `jsonrpc` 칸은 없다. codex 0.180.0을 가짜 모델 서버에 물려 실제로
//! 돌려 본 것만 적는다.
//!
//! 여는 차례: `initialize` → `initialized` → 로그인(`account/read`)과 사용자의 설정(`config/read`) → `thread/start`·`thread/resume` → 받아 둔 질문.
//! 하나라도 안 되면 질문을 보내지 않고 까닭을 남긴 뒤 프로세스를 끝낸다. 로그인을 먼저 본다: 로그인하지 않은 턴은 1분 가까이 다시 잇기만 한다
//!
//! 권한 모드·모델·effort는 `turn/start`마다 싣는다 ([`policy`]). 모델과 effort는 바꾸면 다음 턴부터 쓰인다. 권한 모드는 프로세스마다 하나다
//! ([`porchr_core::adapter::AgentAdapter::permission_mode_at_launch`])
//!
//! 턴은 `turn/completed`로 끝난다. 세 가지가 턴 밖에서 온다:
//! - 턴이 끝나도 도는 명령과 하위 에이전트: 백그라운드 작업으로 알린다. 그것이 낸 것은 모아 두었다가 다음 턴이 열리거나 그 일이 끝나면 낸다. 받는
//!   대로 내면 코어가 턴을 열어 그 일이 끝날 때까지 사용자가 말을 걸 수 없다
//! - 하위 에이전트의 물음: 턴을 열어 묻고, 답하면 닫는다
//! - Codex가 스스로 연 턴 (목표를 이어 갈 때 등): 시작하자마자 코어의 턴을 열고 그 턴의 `turn/completed`로 닫는다. 그 턴이 도는 사이에 보낸 질문은
//!   Codex가 그 턴에 합친다 (`turn/start`의 답이 그 턴의 id다)
//!
//! 코어의 턴을 여기서 열었으면([`AgentSink::turn_opened`]) 여기서 닫고, 아니면 닫지 않는다: 사용자의 질문이 막 오는 중일 수 있다
//!
//! 하위 에이전트의 글과 도구는 그것을 띄운 도구 호출 안쪽으로 낸다 (`_meta.porchr.parentToolCallId`)

use crate::{items, policy};
use porchr_core::adapter::{AgentSink, Author, ControlError, ControlReply, ControlRequest, ControlResult, ElicitationAnswer, McpServerSpec, RawIo, SpawnSpec};
use porchr_core::child::{Outgoing, Talk};
use porchr_proto::rpc::PromptImage;
use porchr_proto::{
    AgentModel, AgentOutput, AgentOutputKind, AppliedEffort, AvailableCommand, AvailableCommandsUpdate, AvailableModels, BackgroundTask, ContentChunk, ElicitationAction,
    ElicitationRequest, EventBody, McpServerStatus, ModelTokens, PermissionOption, PermissionOptionKind, PermissionRequest, Plan, RateLimit, SessionStatePatch, ToolCallStatus, ToolCallUpdate,
    TurnEnded, TurnTokens, UsageUpdate,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// 응답 길이를 알리는 사이
const PROGRESS_GAP: Duration = Duration::from_millis(200);
/// porchr MCP 도구를 기다리는 때 (초). Codex의 기본값(1분)은 다른 세션을 기다리는 도구보다 짧다. 오래 걸리는 것은 porchr가 끊는다
const TOOL_TIMEOUT_SECS: u64 = 24 * 60 * 60;
/// 받지 않겠다고 알리는 알림: 대화와 상관없고 기기 이름이 실려 온다
const OPTED_OUT: &[&str] = &["remoteControl/status/changed"];
/// porchr가 맡는 Codex의 슬래시 명령 (app-server는 글로 온 명령을 모른다)
const COMPACT: &str = "compact";

/// 보내는 요청의 이름 (`agent_launch.controlRequests`에도 남긴다)
pub const METHODS: [&str; 11] = [
    "initialize",
    "account/read",
    "config/read",
    "model/list",
    "thread/start",
    "thread/resume",
    "thread/compact/start",
    "thread/name/set",
    "turn/start",
    "turn/interrupt",
    "account/rateLimits/read",
];

/// porchr의 명령
pub enum Command {
    Prompt { text: String, images: Vec<PromptImage>, by: Author },
    Cancel { by: Author },
    /// 물음의 답
    Answer { request_id: String, answer: Picked, by: Author },
    Control { request: ControlRequest, by: Author, tx: oneshot::Sender<ControlResult> },
}

pub enum Picked {
    /// 권한 요청에서 고른 답의 갈래
    Option(PermissionOptionKind),
    Form(ElicitationAnswer),
}

pub fn initialize_params() -> Value {
    json!({
        "clientInfo": {"name": "porchr", "title": "porchr", "version": porchr_core::PORCHR_VERSION},
        "capabilities": {"optOutNotificationMethods": OPTED_OUT},
    })
}

/// `initialize`의 답에서 CLI 판: `userAgent`가 `<클라이언트>/<판> (…)`이다
pub fn version(initialized: &Value) -> Option<String> {
    let (_, rest) = initialized["userAgent"].as_str()?.split_once('/')?;
    rest.split_whitespace().next().map(String::from)
}

/// `account/read`의 답이 말하는 로그인. OpenAI 계정을 쓰지 않는 설정(다른 모델 서버)이면 로그인하지 않아도 된다
pub fn logged_in(account: &Value) -> bool {
    !account["account"].is_null() || account["requiresOpenaiAuth"] == false
}

/// 띄울 때 정해진 것
pub struct Open {
    pub cwd: PathBuf,
    /// 이어 갈 대화
    pub resume: Option<String>,
    pub mcp: Option<McpServerSpec>,
    pub add_dirs: Vec<PathBuf>,
    pub permission_mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 물음 id의 앞머리: JSON-RPC id는 프로세스마다 처음부터라 세션 안에서 겹친다
    pub request_prefix: String,
}

impl Open {
    pub fn of(spec: &SpawnSpec) -> Self {
        Self {
            cwd: spec.cwd.clone(),
            resume: spec.resume.then(|| spec.agent_session_id.clone()),
            mcp: spec.mcp.clone(),
            add_dirs: spec.add_dirs.clone(),
            permission_mode: spec.permission_mode.clone(),
            model: spec.model.as_ref().map(|(m, _)| m.clone()),
            effort: spec.effort.as_ref().map(|(e, _)| e.clone()),
            request_prefix: spec.launch_id.chars().take(8).collect(),
        }
    }
}

/// 답을 기다리는 요청
enum Call {
    Initialize,
    Account,
    Config,
    Models,
    Thread,
    /// `turn/start`, `thread/compact/start`
    Turn,
    Interrupt,
    Rename(oneshot::Sender<ControlResult>),
    Usage(oneshot::Sender<ControlResult>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Opening,
    Ready,
    Failed,
}

/// 사용자의 글로 연 턴
#[derive(Default)]
struct Turn {
    /// 요청의 답이나 `turn/started`가 알린 id
    id: Option<String>,
    /// `turn/started`가 왔다: 그 전에 보낸 멈추기는 "도는 턴이 없다"고 거절된다
    started: bool,
    cancelled: bool,
}

/// 하위 에이전트의 대화
struct Child {
    /// 그것을 띄운 도구 호출
    parent: String,
    title: String,
    model: String,
    /// 도는 턴
    turn: Option<String>,
    /// 도구 호출이 이 하위 에이전트와 같이 끝난다 (`subAgentActivity`)
    ends_call: bool,
}

/// 끝나지 않은 항목
struct Running {
    /// 셸 명령: 턴이 끝나도 돈다. 나머지는 턴과 같이 끝난다
    command: bool,
    title: String,
    /// 하위 에이전트의 것이면 그 대화
    child: Option<String>,
}

#[derive(Clone)]
enum AskKind {
    /// `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`
    Approval,
    /// `item/permissions/requestApproval`: 청한 권한
    Permissions(Value),
    /// MCP 도구를 써도 되나 (`mcpServer/elicitation/request`의 한 갈래)
    McpTool,
    /// MCP 서버의 질문
    Form,
    /// 질문 도구: 질문의 id들
    Questions(Vec<String>),
}

#[derive(Clone)]
enum Asked {
    Permission(Box<PermissionRequest>),
    Form(Box<ElicitationRequest>),
}

/// 답을 기다리는 물음
#[derive(Clone)]
struct Ask {
    /// JSON-RPC id
    id: Value,
    kind: AskKind,
    asked: Asked,
    /// 하위 에이전트의 것이면 그 대화
    child: Option<String>,
}

pub struct Conn {
    sink: Arc<dyn AgentSink>,
    /// 표준 입력에 쓰는 쪽. 비우면 표준 입력이 닫힌다
    out: Option<mpsc::UnboundedSender<Outgoing>>,
    open: Open,
    phase: Phase,
    next_id: u64,
    calls: HashMap<u64, Call>,
    /// 여는 동안 온 명령 (열리면 온 차례대로)
    waiting: VecDeque<Command>,
    version: Option<String>,
    account: Option<Value>,
    /// 사용자의 Codex 설정 (`config/read`)
    config: Option<Value>,
    thread: String,

    /// 모드를 고르지 않은 대화가 도는 모드
    own_mode: Option<String>,
    /// 지금 모델과 effort: 고른 것, 없으면 Codex가 알린 것
    model: Option<String>,
    effort: Option<String>,
    models: Vec<AgentModel>,
    servers: BTreeMap<String, String>,

    turn: Option<Turn>,
    /// Codex가 스스로 연 턴
    own_turn: Option<String>,
    /// 사용자의 질문이 오는 사이에 끝난 그런 턴과 그 끝
    own_ended: Option<(String, TurnEnded)>,
    /// 코어의 턴을 여기서 열었다
    opened: bool,
    asks: BTreeMap<String, Ask>,
    asked: u64,
    /// 조각으로 온 글: 항목 → 지금까지
    streamed: HashMap<String, String>,
    running: BTreeMap<String, Running>,
    /// 끝나지 않은 파일 고치기의 항목: 묻는 요청에는 고칠 내용이 없다
    changes: HashMap<String, Value>,
    /// 알린 도구 호출
    told_tools: HashSet<String>,
    children: HashMap<String, Child>,
    /// 턴 밖에서 온, 턴을 여는 이벤트
    held: Vec<EventBody>,
    tasks: Vec<BackgroundTask>,
    tokens: Vec<ModelTokens>,
    /// 대화마다 마지막으로 센 토큰의 합 (이어 가면 앞 값이 다시 온다)
    counted: HashMap<String, u64>,
    /// 사용률 알림을 모은 것과, 알린 사용률
    usage: Value,
    usage_told: Option<RateLimit>,
    chars: u64,
    chars_told: Option<Instant>,
    state_told: SessionStatePatch,
}

impl Conn {
    pub fn new(open: Open, out: mpsc::UnboundedSender<Outgoing>, sink: Arc<dyn AgentSink>) -> Self {
        let mut c = Self {
            sink,
            out: Some(out),
            phase: Phase::Opening,
            next_id: 0,
            calls: HashMap::new(),
            waiting: VecDeque::new(),
            version: None,
            account: None,
            config: None,
            thread: String::new(),
            own_mode: None,
            model: open.model.clone(),
            effort: open.effort.clone(),
            open,
            models: vec![],
            servers: BTreeMap::new(),
            turn: None,
            own_turn: None,
            own_ended: None,
            opened: false,
            asks: BTreeMap::new(),
            asked: 0,
            streamed: HashMap::new(),
            running: BTreeMap::new(),
            changes: HashMap::new(),
            told_tools: HashSet::new(),
            children: HashMap::new(),
            held: vec![],
            tasks: vec![],
            tokens: vec![],
            counted: HashMap::new(),
            usage: Value::Null,
            usage_told: None,
            chars: 0,
            chars_told: None,
            state_told: SessionStatePatch::default(),
        };
        c.call("initialize", initialize_params(), Call::Initialize, &Author::porchr());
        c
    }

    // ── 보내기 ─────────────────────────────────────────────

    fn send(&self, message: Value, by: &Author) {
        if let Some(out) = &self.out {
            let _ = out.send((message.to_string(), by.clone()));
        }
    }

    fn call(&mut self, method: &str, params: Value, call: Call, by: &Author) {
        self.next_id += 1;
        self.calls.insert(self.next_id, call);
        self.send(json!({"id": self.next_id, "method": method, "params": params}), by);
    }

    fn output(&self, kind: AgentOutputKind, source: &str, text: Option<String>, raw: Value) {
        self.sink.event(EventBody::AgentOutput(AgentOutput { kind, source: source.into(), text, raw, meta: None }));
    }

    // ── 턴 ─────────────────────────────────────────────────

    /// 지금 내는 것이 들어갈 턴이 코어에 열려 있다
    fn in_turn(&self) -> bool {
        self.turn.is_some() || self.own_turn.is_some() || self.opened
    }

    /// 대화에 남는 이벤트. 턴 밖이면 모아 둔다 (모듈 머리)
    fn talk(&mut self, body: EventBody) {
        if self.in_turn() {
            self.sink.event(body);
        } else {
            self.held.push(body);
        }
    }

    fn release(&mut self) {
        for body in std::mem::take(&mut self.held) {
            self.sink.event(body);
        }
    }

    /// 사용자의 턴이 없으면 코어의 턴을 연다
    fn open_turn(&mut self) {
        if self.turn.is_none() && !self.opened {
            self.opened = self.sink.turn_opened();
        }
    }

    /// 여기서 연 턴에 남은 일이 없으면 닫는다
    fn close_turn(&mut self) {
        if self.opened && self.turn.is_none() && self.own_turn.is_none() && self.asks.is_empty() {
            self.end_turn(TurnEnded::new("end_turn", false));
        }
    }

    /// 뒤에서 돌던 일 하나가 끝났다: 턴 밖이면 모아 둔 것을 턴 하나로 낸다
    fn settle(&mut self) {
        if !self.in_turn() && !self.held.is_empty() {
            self.open_turn();
            self.release();
            self.close_turn();
        }
        self.told_tasks();
    }

    fn prompt(&mut self, text: String, images: Vec<PromptImage>, by: &Author) {
        self.release();
        self.turn = Some(Turn::default());
        self.opened = false;
        if images.is_empty() && text.trim().strip_prefix('/') == Some(COMPACT) {
            return self.call("thread/compact/start", json!({"threadId": self.thread}), Call::Turn, by);
        }
        let said = (!text.is_empty()).then(|| json!({"type": "text", "text": text}));
        let shown = images.iter().map(|i| json!({"type": "image", "url": format!("data:{};base64,{}", i.mime_type, i.data)}));
        let mut params = match &self.open.permission_mode {
            Some(m) => policy::turn_settings(m, &self.config.as_ref().unwrap_or(&Value::Null)["sandbox_workspace_write"], &self.open.add_dirs),
            None => json!({}),
        };
        params["threadId"] = json!(self.thread);
        params["input"] = said.into_iter().chain(shown).collect();
        for (key, value) in [("model", &self.open.model), ("effort", &self.open.effort)] {
            if let Some(v) = value {
                params[key] = json!(v);
            }
        }
        self.call("turn/start", params, Call::Turn, by);
    }

    /// 멈춘다: 도는 턴과 하위 에이전트까지 (porchr에는 하위 에이전트만 멈추는 길이 없다)
    fn cancel(&mut self, by: &Author) {
        let before = self.waiting.len();
        self.waiting.retain(|c| !matches!(c, Command::Prompt { .. }));
        if self.waiting.len() != before {
            return self.end_turn(TurnEnded::new("cancelled", false));
        }
        let mut running: Vec<(String, String)> = self.children.iter().filter_map(|(thread, c)| Some((thread.clone(), c.turn.clone()?))).collect();
        running.extend(self.own_turn.clone().map(|id| (self.thread.clone(), id)));
        if let Some(t) = &mut self.turn {
            t.cancelled = true;
            // 시작하지 않았으면 시작한 뒤에
            running.extend(t.id.clone().filter(|_| t.started).map(|id| (self.thread.clone(), id)));
        }
        for (thread, turn) in running {
            self.interrupt(&thread, &turn, by);
        }
        // 멈춘 턴의 물음은 Codex가 스스로 거둔다. 남은 것이 있어도 끝없이 기다리지 않게 답한다
        for ask in std::mem::take(&mut self.asks).into_values() {
            self.refuse(&ask.id, &ask.kind, by);
        }
        // 하위 에이전트의 물음만 있던 턴
        if self.opened && self.turn.is_none() && self.own_turn.is_none() {
            self.end_turn(TurnEnded::new("cancelled", false));
        }
    }

    fn interrupt(&mut self, thread: &str, turn: &str, by: &Author) {
        self.call("turn/interrupt", json!({"threadId": thread, "turnId": turn}), Call::Interrupt, by);
    }

    fn turn_started(&mut self, id: String) {
        if self.turn.as_ref().is_some_and(|t| t.id.as_ref().is_none_or(|own| *own == id)) {
            return self.turn_runs(id);
        }
        self.own_turn = Some(id);
        self.open_turn();
        self.release();
    }

    /// 사용자의 글로 연 턴이 이 id로 돈다. 그사이 멈췄으면 이제 멈추기를 보낸다
    fn turn_runs(&mut self, id: String) {
        let Some(t) = &mut self.turn else { return };
        t.started = true;
        t.id = Some(id.clone());
        if t.cancelled {
            self.interrupt(&self.thread.clone(), &id, &Author::porchr());
        }
    }

    /// 질문을 보낸 답: 새 턴의 id (`/compact`와 거절에는 없다). Codex가 스스로 연 턴이 돌고 있었으면 그 턴의 id다 (`turn/started`는 다시 오지
    /// 않는다)
    fn turn_answered(&mut self, id: Option<&str>) {
        match self.own_ended.take() {
            Some((own, end)) if Some(own.as_str()) == id => return self.end_turn(end),
            // 따로 끝난 턴이다: 까닭(한도 등)은 알린다
            Some((_, end)) => end.errors.into_iter().flatten().for_each(|e| self.sink.event(EventBody::error(e))),
            None => {}
        }
        let Some(id) = id else { return };
        if self.own_turn.as_deref() == Some(id) {
            self.own_turn = None;
            self.turn_runs(id.into());
        } else if let Some(t) = &mut self.turn {
            t.id.get_or_insert_with(|| id.into());
        }
    }

    fn turn_completed(&mut self, turn: &Value) {
        let id = turn["id"].as_str();
        let own = self.own_turn.as_deref() == id;
        if own {
            self.own_turn = None;
        } else if self.turn.as_ref().is_none_or(|t| t.id.as_deref() != id) {
            return;
        }
        let error = &turn["error"];
        let info = &error["codexErrorInfo"];
        let end = match turn["status"].as_str() {
            Some("interrupted") if error.is_null() => TurnEnded::new("cancelled", false),
            Some("completed") => TurnEnded::new("end_turn", false),
            _ => {
                let mut why = items::error_text(error);
                if info == "unauthorized" || info.as_object().is_some_and(|o| o.values().any(|v| v["httpStatusCode"] == 401)) {
                    self.sink.logged_out();
                    why = t!("codex.logged_out", error = why).into_owned();
                }
                TurnEnded { errors: Some(vec![why]), usage_limit: info == "usageLimitExceeded", ..TurnEnded::new("error", true) }
            }
        };
        if own && !self.opened {
            // 코어의 턴은 사용자의 것이다 (질문이 오는 중이거나 보냈다): 그 질문이 이 턴에 합쳐졌는지는 답을 보고 안다
            self.own_ended = id.map(|id| (id.into(), end));
            return;
        }
        self.end_turn(end);
    }

    /// 턴의 끝. 하위 에이전트가 답을 기다리면 다시 묻는다: 코어는 턴 끝에 남은 물음을 닫는데 Codex는 그 답을 끝없이 기다린다
    fn end_turn(&mut self, end: TurnEnded) {
        self.turn = None;
        self.opened = false;
        // 명령이 아닌 것은 턴과 같이 끝났다. 멈춘 턴은 도구의 끝을 알리지 않을 때가 있다
        let ended: Vec<String> = self.running.iter().filter(|(_, r)| !r.command && r.child.is_none()).map(|(id, _)| id.clone()).collect();
        for id in ended {
            self.running.remove(&id);
            self.sink.event(EventBody::ToolCallUpdate(ToolCallUpdate { status: Some(ToolCallStatus::Failed), ..update(id) }));
        }
        self.chars = 0;
        self.chars_told = None;
        let models = std::mem::take(&mut self.tokens);
        let tokens = (!models.is_empty()).then_some(TurnTokens { models, main_loop_only: false });
        // 턴 끝보다 먼저: 턴 끝을 받은 쪽이 남은 일이 있는지 본다
        self.told_tasks();
        self.sink.event(EventBody::TurnEnded(TurnEnded { tokens, ..end }));
        if self.own_turn.is_some() {
            self.open_turn();
        }
        for ask in std::mem::take(&mut self.asks).into_values().filter(|a| a.child.is_some()) {
            self.ask(ask);
        }
    }

    fn is_child_running(&self, child: Option<&String>) -> bool {
        child.and_then(|c| self.children.get(c)).is_some_and(|c| c.turn.is_some())
    }

    /// 뒤에서 도는 일이 바뀌었으면 알린다. 턴 안의 것은 그 턴의 일이다
    fn told_tasks(&mut self) {
        let task = |id: &str, kind: &str, title: &str, parent: Option<&String>, call: &str| BackgroundTask {
            task_id: id.into(),
            task_type: kind.into(),
            description: Some(title.into()),
            subagent_type: None,
            parent_task_id: parent.cloned(),
            tool_call_id: Some(call.into()),
            progress: None,
        };
        let mut now = vec![];
        if self.turn.is_none() && self.own_turn.is_none() {
            let children = self.children.iter().filter(|(_, c)| c.turn.is_some());
            now.extend(children.map(|(thread, c)| task(thread, "subagent", &c.title, None, &c.parent)));
            // 도는 하위 에이전트의 명령은 그 하위 에이전트의 일이다
            now.extend(self.running.iter().filter(|(_, r)| r.command && !self.is_child_running(r.child.as_ref())).map(|(id, r)| task(id, "command", &r.title, r.child.as_ref(), id)));
            now.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        } else if self.tasks.is_empty() {
            return;
        } else {
            // 앞 턴에서 남은 것만: 이 턴이 띄운 것은 턴이 끝나면 든다
            let alive = |t: &BackgroundTask| self.running.contains_key(&t.task_id) || self.is_child_running(Some(&t.task_id));
            now.extend(self.tasks.iter().filter(|t| alive(t)).cloned());
        }
        if now != self.tasks {
            self.tasks.clone_from(&now);
            self.sink.event(EventBody::SessionState(SessionStatePatch { background_tasks: Some(now), ..Default::default() }));
        }
    }

    // ── 물음 ───────────────────────────────────────────────

    fn request(&mut self, method: &str, id: &Value, v: &Value) {
        let p = &v["params"];
        let child = p["threadId"].as_str().filter(|t| *t != self.thread).map(String::from);
        self.asked += 1;
        let request_id = format!("{}-{}", self.open.request_prefix, self.asked);
        let Some((kind, asked)) = self.question(method, request_id, p) else {
            let error = json!({"code": -32601, "message": "Method not found"});
            self.send(json!({"id": id, "error": error}), &Author::porchr());
            return self.output(AgentOutputKind::UnsupportedRequest, method, None, v.clone());
        };
        // 멈춘 턴의 것은 묻지 않는다
        if child.is_none() && self.turn.as_ref().is_some_and(|t| t.cancelled) {
            return self.refuse(id, &kind, &Author::porchr());
        }
        if let Some(t) = &child {
            self.know(t);
        }
        let asked = match (asked, child.as_ref().and_then(|c| self.children.get(c))) {
            (Asked::Permission(mut p), Some(c)) => {
                put_inside(&mut p.tool_call.meta, &c.parent);
                Asked::Permission(p)
            }
            (asked, _) => asked,
        };
        self.ask(Ask { id: id.clone(), kind, asked, child });
    }

    /// 사용자에게 묻는다. 턴 밖이면 턴을 연다
    fn ask(&mut self, mut ask: Ask) {
        self.open_turn();
        self.release();
        // 다시 묻는 것이면 새 id로: 앞 id의 물음은 코어가 닫았다
        self.asked += 1;
        let key = format!("{}-{}", self.open.request_prefix, self.asked);
        match &mut ask.asked {
            Asked::Permission(p) => p.request_id.clone_from(&key),
            Asked::Form(f) => f.request_id.clone_from(&key),
        }
        self.asks.insert(key, ask.clone());
        match ask.asked {
            Asked::Permission(p) => self.sink.permission_requested(*p, Value::Null),
            Asked::Form(f) => self.sink.elicitation_requested(*f, Value::Null),
        }
    }

    fn question(&self, method: &str, request_id: String, p: &Value) -> Option<(AskKind, Asked)> {
        let item = p["itemId"].as_str().unwrap_or(&request_id).to_string();
        let reason = &p["reason"];
        // `again`: "다시 묻지 않기"가 무엇에 통하는지의 글. 내놓지 않으면 없다
        let ask = |kind: AskKind, call: ToolCallUpdate, again: Option<std::borrow::Cow<str>>| {
            let option = |id: &str, name: String, kind| PermissionOption { option_id: id.into(), name, kind };
            let mut options = vec![option("allow", t!("codex.option_allow").into_owned(), PermissionOptionKind::AllowOnce)];
            if let Some(what) = again {
                options.push(option("allow_session", t!("codex.option_allow_session", what = what).into_owned(), PermissionOptionKind::AllowAlways));
            }
            options.push(option("reject", t!("codex.option_reject").into_owned(), PermissionOptionKind::RejectOnce));
            Some((kind, Asked::Permission(Box::new(PermissionRequest { request_id: request_id.clone(), tool_call: call, options, meta: None }))))
        };
        match method {
            "item/commandExecution/requestApproval" => {
                let network = &p["networkApprovalContext"];
                let command = p["command"].as_str().map(items::shell_script).or_else(|| Some(self.running.get(&item)?.title.clone()));
                let title = match network["host"].as_str() {
                    Some(host) => t!("codex.network", host = host).into_owned(),
                    None => command.clone().unwrap_or_else(|| reason.as_str().unwrap_or("?").into()),
                };
                let mut input = json!({"command": command, "cwd": p["cwd"], "reason": reason, "network": network});
                input.as_object_mut()?.retain(|_, v| !v.is_null());
                let call = ToolCallUpdate { title: Some(title), kind: Some(porchr_proto::ToolKind::Execute), raw_input: Some(input), content: Some(items::note(reason)), ..update(item) };
                ask(AskKind::Approval, call, Some(if network["host"].is_string() { t!("codex.again_host") } else { t!("codex.again_command") }))
            }
            "item/fileChange/requestApproval" => {
                // 고칠 내용은 이 요청에 없다: 바로 앞에 알린 항목에 있다
                let known = self.changes.get(&item).and_then(|c| items::tool(c, false)).map(items::update_of);
                let mut call = known.unwrap_or_else(|| ToolCallUpdate { kind: Some(porchr_proto::ToolKind::Edit), title: p["grantRoot"].as_str().map(String::from), ..update(item) });
                call.status = None;
                let input = json!({"reason": reason, "grantRoot": p["grantRoot"]});
                call.raw_input = (!reason.is_null() || !p["grantRoot"].is_null()).then_some(input);
                call.content.get_or_insert_default().extend(items::note(reason));
                ask(AskKind::Approval, call, Some(t!("codex.again_files")))
            }
            "item/permissions/requestApproval" => {
                let call = ToolCallUpdate {
                    title: Some(reason.as_str().map_or_else(|| t!("codex.permissions").into_owned(), String::from)),
                    raw_input: Some(json!({"permissions": p["permissions"], "cwd": p["cwd"]})),
                    ..update(item)
                };
                ask(AskKind::Permissions(p["permissions"].clone()), call, Some(t!("codex.again_permissions")))
            }
            "mcpServer/elicitation/request" if p["_meta"]["codex_approval_kind"] == "mcp_tool_call" => {
                let (server, tool) = (p["serverName"].as_str()?, p["_meta"]["tool_name"].as_str()?);
                let name = items::mcp_name(server, tool);
                // 요청에는 도구 호출의 id가 없다: 같은 도구의 끝나지 않은 호출
                let title = format!("{server}: {tool}");
                let call = self.running.iter().find(|(_, r)| r.title == title).map(|(id, _)| id.clone()).unwrap_or(item);
                let call = ToolCallUpdate {
                    title: Some(title),
                    name: Some(name),
                    raw_input: Some(p["_meta"]["tool_params"].clone()).filter(|v| !v.is_null()),
                    content: Some(items::note(&p["message"])),
                    ..update(call)
                };
                let session = p["_meta"]["persist"].as_array().is_some_and(|a| a.iter().any(|x| x == "session"));
                ask(AskKind::McpTool, call, session.then(|| t!("codex.again_tool")))
            }
            "mcpServer/elicitation/request" => Some((AskKind::Form, Asked::Form(items::form(request_id, p)?.into()))),
            "item/tool/requestUserInput" => {
                let (form, ids) = items::questions(request_id, p)?;
                Some((AskKind::Questions(ids), Asked::Form(form.into())))
            }
            _ => None,
        }
    }

    fn answer(&mut self, request_id: &str, answer: Picked, by: &Author) {
        let Some(ask) = self.asks.remove(request_id) else { return };
        self.send(json!({"id": ask.id, "result": result_of(&ask.kind, &answer)}), by);
        self.close_turn();
    }

    fn refuse(&self, id: &Value, kind: &AskKind, by: &Author) {
        self.send(json!({"id": id, "result": result_of(kind, &Picked::Option(PermissionOptionKind::RejectOnce))}), by);
    }

    // ── 바꾸기와 묻기 ──────────────────────────────────────

    fn control(&mut self, request: ControlRequest, tx: oneshot::Sender<ControlResult>, by: &Author) {
        // 기다리기를 그만둔 것은 하지 않는다: 받아 둔 사이 더 새 바꾸기가 먼저 갔을 수 있다
        if tx.is_closed() {
            return;
        }
        let reply = match request {
            ControlRequest::SetModel { model } => {
                self.open.model = Some(model.clone());
                self.model = Some(model.clone());
                self.told_state();
                Ok(ControlReply::Model(Some(model)))
            }
            ControlRequest::SetEffort { effort } => {
                self.open.effort = Some(effort.clone());
                self.effort = Some(effort);
                self.told_state();
                Ok(ControlReply::Effort)
            }
            ControlRequest::Settings => Ok(ControlReply::Settings { model: self.model.clone(), effort: Some(self.effort.clone()) }),
            ControlRequest::RenameSession { title } => return self.call("thread/name/set", json!({"threadId": self.thread, "name": title}), Call::Rename(tx), by),
            ControlRequest::Usage => return self.call("account/rateLimits/read", json!({}), Call::Usage(tx), by),
            _ => Err(ControlError::Unsupported),
        };
        let _ = tx.send(reply);
    }

    // ── 답 ─────────────────────────────────────────────────

    fn answered(&mut self, call: Call, v: &Value) {
        let result = match v.get("error") {
            Some(e) => Err(items::error_text(e)),
            None => Ok(&v["result"]),
        };
        match (call, result) {
            (Call::Initialize, Ok(r)) => {
                self.version = version(r);
                self.send(json!({"method": "initialized"}), &Author::porchr());
                self.call("account/read", json!({}), Call::Account, &Author::porchr());
                self.call("config/read", json!({"cwd": self.open.cwd}), Call::Config, &Author::porchr());
            }
            (Call::Account, Ok(r)) => {
                if !logged_in(r) {
                    self.sink.logged_out();
                    return self.fail(t!("codex.logged_out", error = "account/read").into_owned());
                }
                self.account = Some(r.clone());
                self.open_thread();
            }
            (Call::Config, Ok(r)) => {
                self.config = Some(r["config"].clone());
                self.open_thread();
            }
            (Call::Thread, Ok(r)) => self.opened(r),
            (Call::Initialize | Call::Account | Call::Config | Call::Thread, Err(e)) => self.fail(t!("codex.open_failed", error = e).into_owned()),
            (Call::Models, Ok(r)) => {
                self.models = items::models(r);
                if !self.models.is_empty() {
                    self.sink.event(EventBody::AvailableModels(AvailableModels { models: self.models.clone(), login: None }));
                }
                self.told_state();
            }
            (Call::Turn, Ok(r)) => {
                // 이제야 이 세션의 대화다: 받아들인 질문이 없는 대화는 Codex가 남기지 않아 이어 갈 수 없다
                self.sink.opened(&self.thread);
                self.turn_answered(r["turn"]["id"].as_str());
            }
            (Call::Turn, Err(e)) => {
                self.turn_answered(None);
                if let Some(t) = &self.turn {
                    // 이 질문의 턴으로 본 것은 Codex가 스스로 연 턴이다
                    self.own_turn = self.own_turn.take().or(t.id.clone().filter(|_| t.started));
                    self.end_turn(TurnEnded { errors: Some(vec![e]), ..TurnEnded::new("error", true) });
                }
            }
            (Call::Rename(tx), r) => {
                let _ = tx.send(r.map(|_| ControlReply::Renamed).map_err(refused));
            }
            (Call::Usage(tx), r) => {
                let _ = tx.send(r.map(|r| ControlReply::Usage(items::rate_limit(&r["rateLimits"]))).map_err(refused));
            }
            // 그사이 턴이 끝났다. 모델 목록이 없어도 대화는 된다
            (Call::Interrupt, _) | (Call::Models, Err(_)) => {}
        }
    }

    /// 질문을 보내지 않고 그만둔다
    fn fail(&mut self, why: String) {
        if self.phase != Phase::Failed {
            self.phase = Phase::Failed;
            self.waiting.clear();
            self.out = None;
            self.sink.event(EventBody::error(why));
        }
    }

    /// 로그인과 설정을 다 알았으면 대화를 연다
    fn open_thread(&mut self) {
        let (Some(_), Some(config)) = (&self.account, &self.config) else { return };
        let mut p = self.open.permission_mode.as_deref().map_or_else(|| json!({}), |m| policy::open_settings(m, self.open.resume.is_some()));
        p["cwd"] = json!(self.open.cwd);
        if let Some(m) = &self.open.model {
            p["model"] = json!(m);
        }
        if let Some(mcp) = &self.open.mcp {
            let tools: Map<String, Value> = mcp.allowed_tools.iter().map(|t| (t.clone(), json!({"approval_mode": "approve"}))).collect();
            p["config"] = json!({"mcp_servers": {&mcp.name: {"command": mcp.command, "args": mcp.args, "tool_timeout_sec": TOOL_TIMEOUT_SECS, "tools": tools}}});
            // Codex는 MCP 서버의 안내 글을 앞의 50낱말쯤만 모델에 보인다: 개발자 안내로 다 싣는다. 이 칸은 사용자의 설정을 덮으니 그것을 앞에 둔다
            let user = items::text(&config["developer_instructions"]);
            let both: Vec<String> = user.into_iter().chain(mcp.instructions.clone()).collect();
            if mcp.instructions.is_some() {
                p["developerInstructions"] = json!(both.join("\n\n"));
            }
        }
        let method = match &self.open.resume {
            None => "thread/start",
            Some(id) => {
                p["threadId"] = json!(id);
                p["excludeTurns"] = json!(true);
                "thread/resume"
            }
        };
        self.call(method, p, Call::Thread, &Author::porchr());
        self.call("model/list", json!({}), Call::Models, &Author::porchr());
    }

    fn opened(&mut self, r: &Value) {
        let Some(id) = r["thread"]["id"].as_str() else {
            return self.fail(t!("codex.open_failed", error = "no thread id").into_owned());
        };
        self.thread = id.into();
        match &self.open.permission_mode {
            Some(m) => {
                if let Err(now) = policy::check_open(m, self.open.resume.is_some(), r) {
                    return self.fail(t!("codex.mode_not_applied", mode = m, now = now).into_owned());
                }
            }
            None => self.own_mode = Some(policy::reported(r)),
        }
        self.model = self.open.model.clone().or_else(|| items::text(&r["model"]));
        self.effort = self.open.effort.clone().or_else(|| items::text(&r["reasoningEffort"]));
        self.phase = Phase::Ready;
        let compact = AvailableCommand { description: "summarize conversation to prevent hitting the context limit".into(), ..AvailableCommand::named(COMPACT) };
        self.sink.event(EventBody::AvailableCommandsUpdate(AvailableCommandsUpdate { available_commands: vec![compact] }));
        self.told_state();
        while self.phase == Phase::Ready {
            let Some(c) = self.waiting.pop_front() else { return };
            self.command(c);
        }
    }

    /// 머리줄: 바뀐 칸이 있을 때만
    fn told_state(&mut self) {
        if self.phase != Phase::Ready {
            return;
        }
        let login = match self.account.as_ref().and_then(|a| a["account"]["type"].as_str()) {
            Some("chatgpt") => Some("subscription".into()),
            Some("apiKey") => Some("api_key:codex login".into()),
            _ => None,
        };
        let now = SessionStatePatch {
            model: self.model.clone(),
            model_name: self.models.iter().find(|m| Some(&m.value) == self.model.as_ref()).and_then(|m| m.display_name.clone()),
            permission_mode: self.open.permission_mode.clone().or_else(|| self.own_mode.clone()),
            login,
            mcp_servers: (!self.servers.is_empty()).then(|| self.servers.iter().map(|(name, status)| McpServerStatus { name: name.clone(), status: status.clone() }).collect()),
            agent_version: self.version.clone(),
            effort: self.effort.clone().map(|level| AppliedEffort { level: Some(level) }),
            ..Default::default()
        };
        if now != self.state_told {
            if (&now.model, &now.effort) != (&self.state_told.model, &self.state_told.effort) {
                self.sink.settings_reported(self.model.as_deref(), Some(self.effort.as_deref()));
            }
            self.state_told = now.clone();
            self.sink.event(EventBody::SessionState(now));
        }
    }

    // ── 알림 ───────────────────────────────────────────────

    fn notification(&mut self, method: &str, v: &Value) {
        let p = &v["params"];
        // 대화의 것이 아니거나, 그 대화의 이름이 없다
        let thread = p["threadId"].as_str().filter(|t| *t != self.thread && !self.thread.is_empty());
        let work = method.starts_with("item/") || method.starts_with("turn/") || method == "error";
        if let Some(t) = thread.filter(|_| work) {
            self.know(t);
        }
        let child = thread.map(String::from);
        match method {
            "turn/started" => {
                let Some(id) = p["turn"]["id"].as_str().map(String::from) else { return };
                match child.and_then(|t| self.children.get_mut(&t)) {
                    Some(c) => c.turn = Some(id),
                    None => self.turn_started(id),
                }
                self.told_tasks();
            }
            "turn/completed" => match child {
                Some(t) => self.child_completed(&t, &p["turn"]),
                None => self.turn_completed(&p["turn"]),
            },
            "item/started" => self.item(&p["item"], false, child, v),
            "item/completed" => self.item(&p["item"], true, child, v),
            "item/agentMessage/delta" | "item/plan/delta" => self.piece(p, None, child),
            "item/reasoning/summaryTextDelta" => self.piece(p, p["summaryIndex"].as_u64(), child),
            // 모델의 생각 원문: 사용자가 켰을 때만 온다. 요약과 다른 글이다
            "item/reasoning/textDelta" => self.piece(p, p["contentIndex"].as_u64().map(|i| i + 1000), child),
            "turn/plan/updated" if child.is_none() => self.talk(EventBody::Plan(Plan { entries: items::plan(&p["plan"]) })),
            "thread/tokenUsage/updated" => self.tokens(p, child),
            "account/rateLimits/updated" => {
                // 모델마다 따로 있는 한도는 머리줄의 것이 아니다
                if p["rateLimits"]["limitId"].as_str().is_none_or(|id| id == "codex") {
                    items::merge(&mut self.usage, &p["rateLimits"]);
                    // 답 하나마다 같은 값이 온다
                    let now = items::rate_limit(&self.usage);
                    if now != self.usage_told {
                        self.usage_told.clone_from(&now);
                        now.into_iter().for_each(|r| self.sink.event(EventBody::RateLimit(r)));
                    }
                }
            }
            "mcpServer/startupStatus/updated" if child.is_none() => {
                let (Some(name), Some(status)) = (p["name"].as_str(), p["status"].as_str()) else { return };
                self.servers.insert(name.into(), status.into());
                self.told_state();
                if let Some(e) = items::text(&p["error"]) {
                    self.output(AgentOutputKind::CliText, method, Some(e), v.clone());
                }
            }
            "thread/name/updated" if child.is_none() => {
                if let Some(name) = p["threadName"].as_str() {
                    self.sink.agent_title_changed(name);
                }
            }
            "serverRequest/resolved" => {
                // 우리가 답한 것은 이미 뺐다: 남아 있으면 Codex가 거뒀다
                let gone: Vec<String> = self.asks.iter().filter(|(_, a)| a.id == p["requestId"]).map(|(k, _)| k.clone()).collect();
                for key in gone {
                    self.asks.remove(&key);
                    self.sink.request_withdrawn(&key);
                }
                self.close_turn();
            }
            // 다시 하지 않는 오류는 턴 끝에 같은 글이 온다
            "error" if p["willRetry"] == true => self.output(AgentOutputKind::CliText, method, Some(items::error_text(&p["error"])), v.clone()),
            "error" => {}
            "warning" | "guardianWarning" => self.output(AgentOutputKind::CliText, method, items::text(&p["message"]), v.clone()),
            "configWarning" | "deprecationNotice" => {
                let parts: Vec<String> = [&p["summary"], &p["details"]].into_iter().filter_map(items::text).collect();
                self.output(AgentOutputKind::CliText, method, Some(parts.join(": ")), v.clone());
            }
            "hook/completed" => {
                let said: Vec<String> = p["run"]["entries"].as_array().into_iter().flatten().filter_map(|e| items::text(&e["text"])).collect();
                if !said.is_empty() || p["run"]["status"] != "completed" {
                    self.output(AgentOutputKind::Hook, method, Some(said.join("\n")).filter(|t| !t.is_empty()), v.clone());
                }
            }
            _ if is_signal(method) || child.is_some() => {}
            _ => self.output(AgentOutputKind::Unlisted, method, None, v.clone()),
        }
    }

    fn child_completed(&mut self, thread: &str, turn: &Value) {
        let Some(c) = self.children.get_mut(thread) else { return };
        c.turn = None;
        let (parent, ends_call) = (c.parent.clone(), c.ends_call);
        let failed = !turn["error"].is_null();
        if failed {
            self.output(AgentOutputKind::CliText, "turn/completed", Some(items::error_text(&turn["error"])), turn.clone());
        }
        if ends_call {
            let status = if turn["status"] == "completed" { ToolCallStatus::Completed } else { ToolCallStatus::Failed };
            self.talk(EventBody::ToolCallUpdate(ToolCallUpdate { status: Some(status), ..update(parent) }));
        }
        // 그 하위 에이전트의 명령이 아닌 도구는 같이 끝났다
        self.running.retain(|_, r| r.command || r.child.as_deref() != Some(thread));
        self.settle();
    }

    /// 글 한 조각. `part`는 생각의 문단 번호
    fn piece(&mut self, p: &Value, part: Option<u64>, child: Option<String>) {
        let (Some(id), Some(text)) = (p["itemId"].as_str(), p["delta"].as_str()) else { return };
        let key = part.map_or_else(|| id.to_string(), |n| format!("{id}:{n}"));
        self.streamed.entry(key.clone()).or_default().push_str(text);
        self.say(&key, text, part.is_some(), child.as_deref());
    }

    fn say(&mut self, message: &str, text: &str, thought: bool, child: Option<&str>) {
        if text.is_empty() {
            return;
        }
        let mut chunk = ContentChunk::text(text, Some(message.into()));
        chunk.meta = child.and_then(|c| self.children.get(c)).map(|c| inside(&c.parent));
        self.chars += text.chars().count() as u64;
        self.talk(if thought { EventBody::AgentThoughtChunk(chunk) } else { EventBody::AgentMessageChunk(chunk) });
        if self.in_turn() && self.chars_told.is_none_or(|t| t.elapsed() >= PROGRESS_GAP) {
            self.chars_told = Some(Instant::now());
            self.sink.turn_progress(self.chars);
        }
    }

    /// 끝난 글 전체: 조각으로 온 뒤의 나머지만 낸다. 조각과 다르면 다른 글이다
    fn whole(&mut self, key: &str, text: &str, thought: bool, child: Option<&str>) {
        let before = self.streamed.remove(key).unwrap_or_default();
        match text.strip_prefix(before.as_str()) {
            Some(rest) => self.say(key, rest, thought, child),
            None => self.say(&format!("{key}:whole"), text, thought, child),
        }
    }

    fn item(&mut self, item: &Value, done: bool, child: Option<String>, v: &Value) {
        let (Some(id), Some(kind)) = (item["id"].as_str(), item["type"].as_str()) else { return };
        match kind {
            // 보낸 글의 되돌림은 코어가 이미 남겼다. 하위 에이전트에 맡긴 글은 그것을 띄운 도구 호출에 있다
            "userMessage" if self.turn.is_some() || child.is_some() => return,
            "userMessage" | "enteredReviewMode" | "exitedReviewMode" | "contextCompaction" if !done => return,
            "agentMessage" | "plan" => {
                if done {
                    self.whole(id, item["text"].as_str().unwrap_or_default(), false, child.as_deref());
                }
                return;
            }
            "reasoning" => {
                for (field, base) in [("summary", 0), ("content", 1000)].into_iter().filter(|_| done) {
                    for (i, text) in item[field].as_array().into_iter().flatten().enumerate() {
                        self.whole(&format!("{id}:{}", base + i), text.as_str().unwrap_or_default(), true, child.as_deref());
                    }
                }
                return;
            }
            "contextCompaction" => return self.output(AgentOutputKind::Unlisted, kind, None, item.clone()),
            // 도구 호출의 끝은 그 하위 에이전트의 턴 끝으로 안다
            "subAgentActivity" if !["started", "interacted"].contains(&item["kind"].as_str().unwrap_or_default()) => return,
            _ => {}
        }
        let Some(mut t) = items::tool(item, done) else {
            if done {
                let text = [&item["review"], &item["text"], &item["content"][0]["text"]].into_iter().find_map(items::text);
                self.output(AgentOutputKind::Unlisted, &format!("item/{kind}"), text, v.clone());
            }
            return;
        };
        if let Some(c) = child.as_ref().and_then(|c| self.children.get(c)) {
            put_inside(&mut t.meta, &c.parent);
        }
        let background = kind == "commandExecution";
        let open = t.status == Some(ToolCallStatus::InProgress);
        if kind == "fileChange" {
            if open {
                self.changes.insert(id.into(), item.clone());
            } else {
                self.changes.remove(id);
            }
        }
        let was = self.running.remove(id);
        // 하위 에이전트를 띄운 것은 그 하위 에이전트와 같이 끝난다
        if open && kind != "subAgentActivity" {
            self.running.insert(id.into(), Running { command: background, title: t.title.clone(), child });
        }
        let spawned: Vec<&str> = match kind {
            // 나머지(`wait` 등)는 일을 맡기지 않는다
            "collabAgentToolCall" if ["spawnAgent", "sendInput", "resumeAgent", "followupTask", "sendMessage"].contains(&item["tool"].as_str().unwrap_or_default()) => {
                item["receiverThreadIds"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
            }
            // 하위 에이전트가 이 대화에 말을 건 것은 맡긴 것이 아니다
            "subAgentActivity" => item["agentThreadId"].as_str().into_iter().filter(|t| *t != self.thread).collect(),
            _ => vec![],
        };
        let title = t.title.clone();
        let first = self.told_tools.insert(id.into());
        self.talk(if first { EventBody::ToolCall(t) } else { EventBody::ToolCallUpdate(items::update_of(t)) });
        for thread in spawned {
            self.adopt(thread, id, &title, item);
        }
        // 뒤에서 돌던 명령이 끝났다. 도는 하위 에이전트의 것은 그 하위 에이전트의 턴과 같이 낸다
        if done && was.is_some_and(|r| r.command && !self.is_child_running(r.child.as_ref())) {
            self.settle();
        }
    }

    /// 이 도구 호출이 하위 에이전트에 일을 맡겼다: 그 하위 에이전트가 하는 일은 그 안쪽이다
    fn adopt(&mut self, thread: &str, parent: &str, title: &str, item: &Value) {
        // 아직 앞서 맡긴 일을 한다: 새로 맡긴 것과 가를 수 없어 앞의 자리에 둔다
        if self.children.get(thread).is_some_and(|c| c.turn.is_some() && c.parent != thread) {
            return;
        }
        let known = self.children.remove(thread);
        if let Some(c) = known.as_ref().filter(|c| c.parent == thread) {
            // 모르는 채로 먼저 알게 된 것: 그때 만든 도구 호출을 닫는다
            self.talk(EventBody::ToolCallUpdate(ToolCallUpdate { status: Some(ToolCallStatus::Completed), ..update(c.parent.clone()) }));
        }
        let model = items::text(&item["model"]).or_else(|| Some(known.as_ref()?.model.clone())).or_else(|| self.model.clone()).unwrap_or_default();
        let ends_call = item["type"] == "subAgentActivity" && item["kind"] == "started";
        self.children.insert(thread.into(), Child { parent: parent.into(), title: title.into(), model, turn: known.and_then(|c| c.turn), ends_call });
    }

    /// 모르는 대화가 일한다: 이어 간 대화에서 앞서 띄운 하위 에이전트가 다시 돌 때 등. 도구 호출 하나를 만들어 그 안쪽으로 낸다
    fn know(&mut self, thread: &str) {
        if self.children.contains_key(thread) {
            return;
        }
        let title = t!("codex.sub_agent").into_owned();
        let call = items::sub_agent(thread, &title);
        self.children.insert(thread.into(), Child { parent: thread.into(), title, model: self.model.clone().unwrap_or_default(), turn: None, ends_call: true });
        self.talk(EventBody::ToolCall(call));
    }

    fn tokens(&mut self, p: &Value, child: Option<String>) {
        let usage = &p["tokenUsage"];
        let thread = child.clone().unwrap_or_default();
        if child.is_none() {
            if let (Some(used), Some(size)) = (usage["last"]["totalTokens"].as_u64(), usage["modelContextWindow"].as_u64()) {
                self.sink.event(EventBody::UsageUpdate(UsageUpdate { used, size, cost: None }));
            }
        }
        // 대화를 이으면 앞 턴의 것이 다시 온다: 도는 턴의 것만 센다. 같은 값을 다시 알린 것도 세지 않는다
        let total = usage["total"]["totalTokens"].as_u64().unwrap_or(0);
        let again = self.counted.insert(thread, total) == Some(total);
        let running = match &child {
            Some(t) => vec![self.children.get(t).and_then(|c| c.turn.as_deref())],
            None => vec![self.turn.as_ref().and_then(|t| t.id.as_deref()), self.own_turn.as_deref()],
        };
        if again || !running.contains(&p["turnId"].as_str()) || p["turnId"].is_null() {
            return;
        }
        let model = child.and_then(|c| Some(self.children.get(&c)?.model.clone())).or_else(|| self.model.clone()).unwrap_or_default();
        let t = items::tokens(&usage["last"], &model);
        match self.tokens.iter_mut().find(|m| m.model == model) {
            Some(m) => {
                m.input_tokens += t.input_tokens;
                m.output_tokens += t.output_tokens;
                m.cache_read_tokens += t.cache_read_tokens;
                m.cache_write_tokens += t.cache_write_tokens;
            }
            None => self.tokens.push(t),
        }
    }
}

/// 고른 답을 그 요청의 답으로
fn result_of(kind: &AskKind, picked: &Picked) -> Value {
    use PermissionOptionKind::{AllowAlways, AllowOnce};
    match (kind, picked) {
        (AskKind::Approval, Picked::Option(o)) => json!({"decision": match o {
            AllowOnce => "accept",
            AllowAlways => "acceptForSession",
            _ => "decline",
        }}),
        (AskKind::Permissions(asked), Picked::Option(AllowOnce)) => json!({"permissions": asked, "scope": "turn"}),
        (AskKind::Permissions(asked), Picked::Option(AllowAlways)) => json!({"permissions": asked, "scope": "session"}),
        (AskKind::McpTool, Picked::Option(AllowOnce)) => json!({"action": "accept", "content": {}}),
        (AskKind::McpTool, Picked::Option(AllowAlways)) => json!({"action": "accept", "content": {}, "_meta": {"persist": "session"}}),
        (AskKind::Questions(ids), Picked::Form(a)) if a.action == ElicitationAction::Accept => items::answers(ids, &a.content),
        (AskKind::Form, Picked::Form(a)) if a.action == ElicitationAction::Accept => json!({"action": "accept", "content": a.content}),
        (AskKind::Form, Picked::Form(a)) if a.action == ElicitationAction::Cancel => json!({"action": "cancel", "content": null}),
        // 나머지는 거절이다
        (AskKind::Approval, _) => json!({"decision": "decline"}),
        (AskKind::Permissions(_), _) => json!({"permissions": {}}),
        (AskKind::Questions(_), _) => json!({"answers": {}}),
        (AskKind::McpTool | AskKind::Form, _) => json!({"action": "decline", "content": null}),
    }
}

fn refused(message: String) -> ControlError {
    ControlError::Refused { message, code: None }
}

/// 빈 새 값
fn update(tool_call_id: String) -> ToolCallUpdate {
    ToolCallUpdate { tool_call_id, kind: None, status: None, title: None, name: None, content: None, locations: None, raw_input: None, raw_output: None, meta: None }
}

/// 하위 에이전트의 것: 그것을 띄운 도구 호출
fn inside(parent: &str) -> Value {
    json!({"porchr": {"parentToolCallId": parent}})
}

/// [`inside`]를 이미 있는 것에 더한다
fn put_inside(meta: &mut Option<Value>, parent: &str) {
    meta.get_or_insert_with(|| json!({}))["porchr"]["parentToolCallId"] = json!(parent);
}

/// 대화에 보일 것이 없는 알림. 여기 없는 것은 `agent_output`으로 보인다. 원본에는 모두 남는다
fn is_signal(method: &str) -> bool {
    const METHODS: &[&str] = &[
        "thread/started",
        "thread/status/changed",
        "thread/settings/updated",
        "thread/closed",
        "thread/compacted",
        "thread/environment/connected",
        "thread/goal/updated",
        "thread/goal/cleared",
        "thread/readState/changed",
        "turn/diff/updated",
        "turn/plan/updated",
        "turn/moderationMetadata",
        // 명령의 출력은 끝날 때 다 온다
        "item/commandExecution/outputDelta",
        "item/commandExecution/terminalInteraction",
        "item/fileChange/outputDelta",
        "item/fileChange/patchUpdated",
        "item/mcpToolCall/progress",
        "item/reasoning/summaryPartAdded",
        "mcpServer/startupStatus/updated",
        "hook/started",
        "account/updated",
        "account/login/completed",
        "model/safetyBuffering/updated",
        "model/verification",
        "modelProvider/authRecoveryStarted",
        "modelProvider/authRecoveryCompleted",
        "skills/changed",
        "app/list/updated",
        "remoteControl/status/changed",
    ];
    METHODS.contains(&method)
}

/// `config/read`의 답에는 사용자의 설정이 통째로 온다: MCP 서버의 환경 변수와 머리줄, 모델 서버의 키까지. 원본에는 porchr가 쓰는 칸만 남긴다
fn without_secrets(v: &Value) -> Value {
    let used = |k: &str| (k.to_string(), v["result"]["config"][k].clone());
    let config: Map<String, Value> = ["developer_instructions", "sandbox_workspace_write"].into_iter().map(used).collect();
    match v.get("error") {
        Some(_) => v.clone(),
        None => json!({"id": v["id"], "result": {"config": config, "rest": "[left out by porchr]"}}),
    }
}

/// 원본에 남길 줄에서 계정을 가린다 (이메일, 회사 이름, 계정 번호). porchr는 쓰지 않는 값이고, 원본은 남에게 보낼 수도 있다
fn without_account(v: &Value) -> Value {
    match v {
        Value::Object(o) => o
            .iter()
            .map(|(k, x)| match k.as_str() {
                "email" | "workspaceName" | "userId" | "accountId" if !x.is_null() => (k.clone(), json!("[masked by porchr]")),
                _ => (k.clone(), without_account(x)),
            })
            .collect::<Map<_, _>>()
            .into(),
        Value::Array(a) => a.iter().map(without_account).collect(),
        other => other.clone(),
    }
}

impl Talk for Conn {
    type Command = Command;

    /// 원본에는 받은 바이트 그대로 (계정과 설정을 묻는 요청의 답만 가린다), 빈 줄은 원본에만
    fn line(&mut self, line: &[u8]) {
        let v = serde_json::from_slice::<Value>(line).ok();
        let call = v.as_ref().filter(|v| v.get("method").is_none()).and_then(|v| v["id"].as_u64()).and_then(|id| self.calls.remove(&id));
        match (&v, &call) {
            (Some(v), Some(Call::Account | Call::Usage(_))) => self.sink.raw(RawIo::Out(without_account(v).to_string().as_bytes())),
            (Some(v), Some(Call::Config)) => self.sink.raw(RawIo::Out(without_secrets(v).to_string().as_bytes())),
            _ => self.sink.raw(RawIo::Out(line)),
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let Some(v) = v else {
            let text = String::from_utf8_lossy(line).into_owned();
            return self.output(AgentOutputKind::Unlisted, "stdout", Some(text.clone()), json!({"_raw": text}));
        };
        match (v["method"].as_str(), v.get("id").filter(|id| !id.is_null()), call) {
            (_, _, Some(call)) => self.answered(call, &v),
            (Some(method), Some(id), _) => self.request(method, id, &v),
            (Some(method), None, _) => self.notification(method, &v),
            _ => self.output(AgentOutputKind::Unlisted, "message", None, v),
        }
    }

    fn command(&mut self, c: Command) {
        match (self.phase, c) {
            // 버리면 기다리는 쪽에는 "답 없음", 턴은 프로세스 끝으로 닫힌다
            (Phase::Failed, _) => {}
            (_, Command::Cancel { by }) => self.cancel(&by),
            (_, Command::Answer { request_id, answer, by }) => self.answer(&request_id, answer, &by),
            (Phase::Ready, Command::Prompt { text, images, by }) => self.prompt(text, images, &by),
            (Phase::Ready, Command::Control { request, by, tx }) => self.control(request, tx, &by),
            (Phase::Opening, c) => self.waiting.push_back(c),
        }
    }

    fn close(&mut self) {
        self.out = None;
    }

    fn failed(&self) -> bool {
        self.phase == Phase::Failed
    }

    /// 모아 둔 것을 잃지 않는다
    fn ended(&mut self) {
        self.settle();
    }
}

#[cfg(test)]
#[path = "conn_tests.rs"]
mod tests;
