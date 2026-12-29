//! 에이전트 프로세스 하나와의 ACP 대화 (상태 기계). 프로세스를 모른다: 받은 줄([`Conn::line`])과 porchr의 명령([`Conn::command`])을 받아
//! 보낼 줄은 쓰는 쪽에, 이벤트는 [`AgentSink`]에 넘긴다. 읽는 쪽 작업 하나만 부른다
//!
//! 여는 차례: `initialize` → `session/new`(이어 가기면 `session/resume`, 없으면 `session/load`) → 모델 → effort → 권한 모드 → 받아 둔 질문.
//! 하나라도 안 되면 질문을 보내지 않고 까닭을 남긴 뒤 프로세스를 끝낸다 ([`Conn::failed`]): 고른 권한 모드나 모델이 아닌 것으로 돌지 않게.
//! 다음 질문이 새 프로세스로 처음부터 다시 연다. 권한 모드는 맨 뒤에 걸고 정말 그 모드인지 다시 본다: 모델을 바꾸면 모드를 되돌리는
//! 에이전트가 있을 수 있다. 다 걸기 전의 모드(에이전트 자기 설정)는 코어에 알리지 않는다: 코어는 알린 모드를 세션 안에서 바꾼 것으로 보고
//! 다음에 띄울 때 넘긴다. 열다가 실패한 세션이 에이전트 설정의 "묻지 않음"으로 다시 뜨면 안 된다
//!
//! 도는 세션에서 바꾸는 것(모드 등)의 답을 기다리는 동안 온 질문은 답 뒤에 보낸다. 모드를 바꾸지 못했으면(거절, 바꿨다고 답하고 그대로, 답이
//! 없음) 그 질문은 보내지 않는다
//!
//! 띄울 때만 정하는 권한 모드([`Flavor::permission_mode_at_launch`])로 띄웠으면 걸지 않고 띄운 모드를 지금 모드로 본다. 에이전트가 그보다
//! 느슨한 모드로 돈다고 알리면 바로 끝낸다. 그 모드를 바꾸는 에이전트 자신의 명령은 보내지 않는다: 바뀐 것을 알려 주지 않아 화면의 모드가
//! 거짓이 된다
//!
//! 턴은 `session/prompt`의 답으로 끝난다. 답 뒤에 늦게 온 조각이나 에이전트가 스스로 낸 조각·권한 요청은 코어가 새 턴으로 여는데 ACP에는 그
//! 턴의 끝이 없다: 답을 기다리는 권한 요청이 없고 [`STRAY_QUIET`] 동안 조용하면 여기서 닫는다. 스스로 연 턴의 시작과 끝을 따로 알리는
//! 에이전트면([`Flavor::turn_running`]) 조용해도 닫지 않고 그 알림으로 닫는다

use crate::convert::{self, ConfigOption, Usage};
use crate::{mask, Flavor, Loose};
use porchr_core::adapter::{AgentSink, Author, ControlError, ControlReply, ControlRequest, ControlResult, RawIo, SpawnSpec};
use porchr_core::child::{Outgoing, Talk};
use porchr_proto::rpc::PromptImage;
use porchr_proto::{AgentModel, BackgroundTask, AgentOutput, AgentOutputKind, AppliedEffort, AvailableModels, EventBody, SessionStatePatch, TurnEnded};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// porchr가 말하는 ACP 판
pub const PROTOCOL: u64 = 1;
/// 턴 밖에서 온 조각으로 열린 턴을 닫기까지의 조용한 시간
pub const STRAY_QUIET: Duration = Duration::from_millis(1500);
/// ACP `auth_required`: 로그인하지 않아 대화를 열지 못한다
const AUTH_REQUIRED: i64 = -32000;
/// 바꾸기의 답을 기다리는 시간 (코어가 사용자에게 답하는 기한과 같다)
const SET_WAIT: Duration = Duration::from_secs(15);
/// 여는 동안에는 더 기다린다: 첫 답 전에 MCP 서버를 띄우는 에이전트가 있다 (그동안 사용자는 멈출 수 있다)
const OPENING_SET_WAIT: Duration = Duration::from_secs(120);
/// 응답 길이를 알리는 간격
const PROGRESS_GAP: Duration = Duration::from_millis(200);

/// 보내는 요청과 알림의 이름 (`agent_launch.controlRequests`에도 남긴다)
pub const METHODS: [&str; 7] =
    ["initialize", "session/new", "session/resume", "session/load", "session/set_mode", "session/set_config_option", "session/cancel"];

/// porchr의 명령
pub enum Command {
    Prompt { text: String, images: Vec<PromptImage>, by: Author },
    Cancel { by: Author },
    /// 권한 요청의 답: 고른 답의 id. 없으면 거둔 것으로 답한다
    Answer { request_id: String, option_id: Option<String>, by: Author },
    Control { request: ControlRequest, by: Author, tx: oneshot::Sender<ControlResult> },
}

/// `initialize`에 싣는 것
pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL,
        // 파일·터미널은 에이전트가 스스로 다룬다
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "porchr", "version": porchr_core::PORCHR_VERSION},
    })
}

/// 띄울 때 정해진 것
pub struct Open {
    pub cwd: PathBuf,
    /// 이어 갈 대화
    pub resume: Option<String>,
    pub mcp_servers: Value,
    pub add_dirs: Vec<PathBuf>,
    /// porchr의 권한 모드 이름
    pub permission_mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 이 프로세스가 지키지 못하는 권한 모드(porchr의 이름)와 그 까닭: 띄울 때의 설정으로 본 것 ([`Flavor::check_mode`])
    pub loose_modes: HashMap<String, Loose>,
    /// 묻지 않는 MCP 도구: 서버와 도구의 이름
    pub allowed_tools: Vec<(String, String)>,
    /// 권한 요청 id의 앞머리: JSON-RPC id는 프로세스마다 처음부터라 세션 안에서 겹친다
    pub request_prefix: String,
}

impl Open {
    pub fn of(spec: &SpawnSpec) -> Self {
        let server = |m: &porchr_core::adapter::McpServerSpec| json!({"name": m.name, "command": m.command, "args": m.args, "env": []});
        Self {
            cwd: spec.cwd.clone(),
            resume: spec.resume.then(|| spec.agent_session_id.clone()),
            mcp_servers: spec.mcp.iter().map(server).collect(),
            add_dirs: spec.add_dirs.clone(),
            permission_mode: spec.permission_mode.clone(),
            model: spec.model.as_ref().map(|(m, _)| m.clone()),
            effort: spec.effort.as_ref().map(|(e, _)| e.clone()),
            loose_modes: HashMap::new(),
            allowed_tools: spec.mcp.iter().flat_map(|m| m.allowed_tools.iter().map(|t| (m.name.clone(), t.clone()))).collect(),
            request_prefix: spec.launch_id.chars().take(8).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Mode,
    Model,
    Effort,
}

impl Field {
    /// `configOptions`의 갈래
    fn category(self) -> &'static str {
        match self {
            Self::Mode => "mode",
            Self::Model => "model",
            Self::Effort => "thought_level",
        }
    }
}

/// 바꾸기를 청한 쪽: 여는 차례, 사용자(답을 기다린다)
enum Asker {
    Opening,
    Control(oneshot::Sender<ControlResult>),
    /// 기다리기를 그만뒀다 (늦은 답도 지금 값은 바꾼다)
    Nobody,
}

/// 답을 기다리는 요청
enum Call {
    Initialize,
    Open,
    /// `value`는 에이전트의 이름. `until`까지 기다린다 (지났으면 없다). `again`: 한 번 더 보낸 것이다
    Set { field: Field, value: String, asker: Asker, until: Option<Instant>, again: bool },
    Prompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Opening,
    Ready,
    Failed,
}

#[derive(Default)]
struct Caps {
    load: bool,
    resume: bool,
    images: bool,
    add_dirs: bool,
}

/// 도는 턴 (`session/prompt`의 답을 기다린다)
#[derive(Default)]
struct Turn {
    cancelled: bool,
    /// 시작할 때의 모델: 도는 동안 바꾼 것은 다음 턴의 것이다
    model: String,
    /// 보낸 글 가운데 에이전트가 아직 되돌리지 않은 것 (되돌림은 버린다)
    echo: String,
}

pub struct Conn {
    sink: Arc<dyn AgentSink>,
    /// 표준 입력에 쓰는 쪽. 비우면 표준 입력이 닫힌다
    out: Option<mpsc::UnboundedSender<Outgoing>>,
    flavor: Arc<dyn Flavor>,
    open: Open,
    phase: Phase,
    caps: Caps,
    agent_version: Option<String>,
    /// `initialize`의 답과 그것이 알린 모델 목록
    about: Value,
    known_models: Vec<AgentModel>,
    /// 권한 모드를 띄울 때 정했다 ([`Flavor::permission_mode_at_launch`]): ACP로 걸지 않고, ACP로 온 모드도 보지 않는다
    mode_at_launch: bool,
    /// 모드를 고르지 않고 띄웠는데 사용자의 그 CLI 설정이 에이전트가 알리는 모드보다 느슨하다: 실제로 도는 모드 ([`Loose::instead`]). 이것을 알린다
    /// (빼고 알리면 앞 프로세스가 알린 모드가 머리줄에 남는다)
    mode_in_effect: Option<&'static str>,
    session: String,
    /// 여는 동안 아직 걸지 않은 것
    setup: VecDeque<Field>,
    next_id: u64,
    calls: HashMap<u64, Call>,
    /// 여는 동안 온 명령 (열리면 온 차례대로)
    waiting: VecDeque<Command>,
    turn: Option<Turn>,
    /// 턴 밖에서 온 조각이나 권한 요청으로 코어가 연 턴: 마지막으로 무엇이 온 때
    stray: Option<Instant>,
    /// 에이전트가 시작했다고 알린, 스스로 연 턴의 id와 아직 도나 ([`Flavor::turn_running`]): 끝도 알려 준다
    own_turn: Option<(String, bool)>,
    /// `session/load`의 답을 기다린다: 지난 대화가 다시 온다
    replaying: bool,
    /// 답을 기다리는 권한 요청: porchr의 id → JSON-RPC id
    asks: BTreeMap<String, Value>,
    options: Vec<ConfigOption>,
    /// `modes`로 알린 지금 권한 모드와 고를 수 있는 것 (`configOptions`의 mode가 있으면 그것이 먼저)
    modes: Option<(String, Vec<String>)>,
    /// 모드 바꾸기를 보낸 뒤 에이전트가 지금 모드를 알렸다: 답에 값이 없으면 보낸 값이 아니라 그것이 맞다
    mode_news: bool,
    /// 다른 것을 걸자 모델이 바뀌었다
    model_moved: bool,
    /// 토큰의 앞 값. 이어 간 대화는 첫 답을 볼 때까지 모른다
    usage: Option<Usage>,
    /// 대화(하위 에이전트의 것도)마다 지금 메시지: 종류와 porchr가 붙인 번호
    message: HashMap<String, (&'static str, u64)>,
    messages: u64,
    /// 이 턴의 도구 호출과 알린 제목들 (온 차례대로)
    tools: Vec<(String, Vec<String>)>,
    /// 하위 에이전트의 대화 → 그것을 띄운 도구 호출
    children: HashMap<String, String>,
    /// 에이전트가 목록으로 알린 백그라운드 작업
    listed: Vec<BackgroundTask>,
    /// 도는 하위 에이전트
    running_children: Vec<BackgroundTask>,
    /// 코어에 알린 백그라운드 작업
    tasks: Vec<BackgroundTask>,
    chars: u64,
    chars_told: Option<Instant>,
    state_told: SessionStatePatch,
}

impl Conn {
    pub fn new(flavor: Arc<dyn Flavor>, open: Open, out: mpsc::UnboundedSender<Outgoing>, sink: Arc<dyn AgentSink>) -> Self {
        let mut c = Self {
            usage: open.resume.is_none().then(Usage::default),
            setup: [(Field::Model, open.model.is_some()), (Field::Effort, open.effort.is_some()), (Field::Mode, open.permission_mode.is_some())]
                .into_iter()
                .filter_map(|(f, on)| on.then_some(f))
                .collect(),
            sink,
            out: Some(out),
            mode_at_launch: flavor.permission_mode_at_launch(open.permission_mode.as_deref()),
            mode_in_effect: None,
            flavor,
            open,
            phase: Phase::Opening,
            caps: Caps::default(),
            agent_version: None,
            about: Value::Null,
            known_models: vec![],
            session: String::new(),
            next_id: 0,
            calls: HashMap::new(),
            waiting: VecDeque::new(),
            turn: None,
            stray: None,
            own_turn: None,
            replaying: false,
            asks: BTreeMap::new(),
            options: vec![],
            modes: None,
            mode_news: false,
            model_moved: false,
            message: HashMap::new(),
            messages: 0,
            tools: vec![],
            children: HashMap::new(),
            listed: vec![],
            running_children: vec![],
            tasks: vec![],
            chars: 0,
            chars_told: None,
            state_told: SessionStatePatch::default(),
        };
        c.call("initialize", initialize_params(), Call::Initialize, &Author::porchr());
        c
    }

    fn quiet_at(&self) -> Option<Instant> {
        // 권한 요청의 답은 사용자가 고를 때까지 기다린다
        // 끝을 알려 줄 턴이면 그 알림을 기다린다 (생각이 길면 오래 조용하다). 도는 것이 없다고 알렸는데 끝이 오지 않으면 조용한 것으로 닫는다
        let running = self.own_turn.as_ref().is_some_and(|(_, on)| *on);
        self.stray.filter(|_| self.asks.is_empty() && !running).map(|t| t + STRAY_QUIET)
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
        self.send(json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}), by);
    }

    fn reply(&self, id: &Value, outcome: Result<Value, Value>, by: &Author) {
        let (key, v) = match outcome {
            Ok(v) => ("result", v),
            Err(e) => ("error", e),
        };
        self.send(json!({"jsonrpc": "2.0", "id": id, key: v}), by);
    }

    // ── porchr의 명령 ──────────────────────────────────────

    /// 바꾸기의 답을 기다린다
    fn setting(&self) -> bool {
        self.calls.values().any(|c| matches!(c, Call::Set { until: Some(_), .. }))
    }

    /// 받아 둔 질문이 있다 (코어에서는 그 턴이 이미 돈다)
    fn prompt_waits(&self) -> bool {
        self.waiting.iter().any(|c| matches!(c, Command::Prompt { .. }))
    }

    /// 받아 둔 질문을 버린다. 있었으면 참
    fn drop_waiting_prompt(&mut self) -> bool {
        let before = self.waiting.len();
        self.waiting.retain(|c| !matches!(c, Command::Prompt { .. }));
        self.waiting.len() != before
    }

    /// 받아 둔 명령을 온 차례대로. 바꾸기를 보냈으면 그 답 뒤에 이어서
    fn flush(&mut self) {
        while self.phase == Phase::Ready && !self.setting() {
            let Some(c) = self.waiting.pop_front() else { return };
            self.command(c);
        }
    }

    /// 답을 기다리는 권한 요청에 거둔 것으로 답한다. 코어가 그 요청을 닫는 곳마다: 답이 없으면 에이전트가 끝없이 기다린다
    fn settle_asks(&mut self, by: &Author) {
        for id in std::mem::take(&mut self.asks).into_values() {
            self.reply(&id, Ok(json!({"outcome": {"outcome": "cancelled"}})), by);
        }
    }

    fn prompt(&mut self, text: String, images: Vec<PromptImage>, by: &Author) {
        if !images.is_empty() && !self.caps.images {
            let why = t!("acp.no_images", agent = self.flavor.display_name()).into_owned();
            self.sink.event(EventBody::error(why.clone()));
            return self.end_turn(TurnEnded { errors: Some(vec![why]), ..TurnEnded::new("error", true) });
        }
        if let Some(command) = self.flavor.mode_command(&text) {
            let why = t!("acp.mode_command", command = command, agent = self.flavor.display_name()).into_owned();
            self.sink.event(EventBody::error(why.clone()));
            return self.end_turn(TurnEnded { errors: Some(vec![why]), ..TurnEnded::new("error", true) });
        }
        self.stray = None;
        self.own_turn = None;
        // 이제야 이 세션의 대화다: 그 전에 끝나면 다음에 새로 연다 (질문이 없던 대화는 남기지 않는 에이전트가 있다)
        self.sink.opened(&self.session);
        let text_block = (!text.is_empty()).then(|| json!({"type": "text", "text": text}));
        let blocks: Vec<Value> = text_block.into_iter().chain(images.iter().map(|i| json!({"type": "image", "data": i.data, "mimeType": i.mime_type}))).collect();
        self.turn = Some(Turn { cancelled: false, model: self.current(Field::Model).unwrap_or_default(), echo: text });
        self.call("session/prompt", json!({"sessionId": self.session, "prompt": blocks}), Call::Prompt, by);
    }

    /// 멈춘다: 기다리던 권한 요청에는 거둔 것으로 답한다 (ACP가 정한 차례). 턴은 에이전트의 답으로 끝난다. 아직 보내지 않은 질문이면 보내지
    /// 않고 바로 끝낸다
    fn cancel(&mut self, by: &Author) {
        if self.drop_waiting_prompt() {
            return self.end_turn(TurnEnded::new("cancelled", false));
        }
        if self.phase == Phase::Ready {
            self.send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.session}}), by);
        }
        self.settle_asks(by);
        if let Some(t) = &mut self.turn {
            t.cancelled = true;
        } else if self.stray.is_some() {
            self.end_turn(TurnEnded::new("cancelled", false));
        }
    }

    fn control(&mut self, request: ControlRequest, tx: oneshot::Sender<ControlResult>, by: &Author) {
        // 기다리기를 그만둔 것은 보내지 않는다: 받아 둔 사이 더 새 바꾸기가 먼저 갔을 수 있다
        if tx.is_closed() {
            return;
        }
        let (field, value) = match request {
            ControlRequest::SetModel { model } => (Field::Model, model),
            ControlRequest::SetEffort { effort } => (Field::Effort, effort),
            ControlRequest::SetPermissionMode { mode } => (Field::Mode, self.agent_mode(&mode)),
            ControlRequest::Settings => {
                let _ = tx.send(Ok(ControlReply::Settings { model: self.current(Field::Model), effort: self.current(Field::Effort).map(Some) }));
                return;
            }
            _ => {
                let _ = tx.send(Err(ControlError::Unsupported));
                return;
            }
        };
        // 도는 턴이 앞 모드로 끝나는 에이전트, 사용자의 그 CLI 설정 때문에 지키지 못할 모드: 바꿨다고 보이면 거짓이 된다
        let in_turn = self.turn.is_some() || self.stray.is_some();
        let refused = match field {
            Field::Mode if in_turn && self.flavor.mode_after_turn() => Some(t!("acp.mode_after_turn").into_owned()),
            Field::Mode => self.open.loose_modes.get(&self.porchr_mode(&value)).map(|l| t!("acp.mode_loose_since_start", why = l.why).into_owned()),
            _ => None,
        };
        if let Some(why) = refused {
            self.mode_change_failed(&value, &why);
            let _ = tx.send(Err(ControlError::Refused { message: why, code: None }));
            return;
        }
        if let Err((asker, why)) = self.set(field, value.clone(), Asker::Control(tx), by) {
            if field == Field::Mode {
                self.mode_change_failed(&value, &why);
            }
            if let Asker::Control(tx) = asker {
                let _ = tx.send(Err(ControlError::Unsupported));
            }
        }
    }

    /// porchr의 권한 모드 이름을 에이전트의 이름으로 (이미 에이전트의 이름이면 그대로)
    fn agent_mode(&self, mode: &str) -> String {
        self.flavor.permission_modes().iter().find(|(ours, _)| *ours == mode).map_or(mode, |(_, theirs)| theirs).to_string()
    }

    /// 에이전트의 권한 모드 이름을 porchr의 이름으로
    fn porchr_mode(&self, mode: &str) -> String {
        self.flavor.permission_modes().iter().find(|(_, theirs)| *theirs == mode).map_or(mode, |(ours, _)| ours).to_string()
    }

    /// 에이전트가 알린 `configOptions`. 모드를 띄울 때 정했으면 거기의 모드는 두지 않는다: 띄운 모드와 상관없는 값이다
    fn take_options(&mut self, v: &Value) {
        self.options = convert::config_options(v);
        if self.mode_at_launch {
            self.options.retain(|o| o.category != Field::Mode.category());
        }
    }

    fn option(&self, field: Field) -> Option<&ConfigOption> {
        self.options.iter().find(|o| o.category == field.category())
    }

    /// 에이전트가 알린 지금 값
    fn current(&self, field: Field) -> Option<String> {
        let option = self.option(field).map(|o| o.current.clone());
        match field {
            Field::Mode => option.or_else(|| self.modes.as_ref().map(|(m, _)| m.clone())),
            _ => option,
        }
    }

    /// 바꾸기를 보낸다. 바꿀 길이 없으면 청한 쪽을 돌려준다
    fn set(&mut self, field: Field, value: String, asker: Asker, by: &Author) -> Result<(), (Asker, String)> {
        let (method, params) = match (self.option(field), field, &self.modes) {
            (Some(o), _, _) => ("session/set_config_option", json!({"sessionId": self.session, "configId": o.id, "value": value})),
            (None, Field::Mode, Some((_, known))) if known.contains(&value) => ("session/set_mode", json!({"sessionId": self.session, "modeId": value})),
            (None, Field::Mode, _) => return Err((asker, t!("acp.mode_unavailable").into_owned())),
            _ => return Err((asker, t!("acp.option_unavailable").into_owned())),
        };
        let wait = if matches!(asker, Asker::Opening) { OPENING_SET_WAIT } else { SET_WAIT };
        self.send_set(method, params, Call::Set { field, value, asker, until: Some(Instant::now() + wait), again: false }, by);
        Ok(())
    }

    fn send_set(&mut self, method: &str, params: Value, call: Call, by: &Author) {
        if matches!(call, Call::Set { field: Field::Mode, .. }) {
            self.mode_news = false;
        }
        self.call(method, params, call, by);
    }

    // ── 에이전트의 줄 ──────────────────────────────────────

    fn output(&self, kind: AgentOutputKind, source: &str, text: Option<String>, raw: Value, meta: Option<Value>) {
        self.sink.event(EventBody::AgentOutput(AgentOutput { kind, source: source.into(), text, raw, meta }));
    }

    fn request(&mut self, method: &str, id: &Value, v: &Value) {
        if method == "session/request_permission" {
            // 멈춘 뒤에 온 것은 묻지 않는다
            if self.turn.as_ref().is_some_and(|t| t.cancelled) {
                return self.reply(id, Ok(json!({"outcome": {"outcome": "cancelled"}})), &Author::porchr());
            }
            if let Some(option) = self.answers_itself(&v["params"]) {
                return self.reply(id, Ok(json!({"outcome": {"outcome": "selected", "optionId": option}})), &Author::porchr());
            }
            let request_id = format!("{}-{}", self.open.request_prefix, id.as_str().map_or_else(|| id.to_string(), String::from));
            if let Some(p) = convert::permission(request_id.clone(), &v["params"]) {
                self.asks.insert(request_id, id.clone());
                // 턴 밖의 요청이면 코어가 턴을 연다
                self.note_outside();
                return self.sink.permission_requested(p, Value::Null);
            }
        }
        let (code, message) = match method {
            "session/request_permission" => (-32602, "Invalid params"),
            _ => (-32601, "Method not found"),
        };
        let error = json!({"code": code, "message": message});
        self.reply(id, Err(error.clone()), &Author::porchr());
        self.output(AgentOutputKind::UnsupportedRequest, method, None, v.clone(), Some(json!({"porchr": {"reply": error}})));
    }

    /// 묻지 않는 porchr 도구의 요청이면 "이번만 허용"의 id. "늘 허용"은 고르지 않는다: 에이전트의 설정에 남는다
    fn answers_itself(&self, params: &Value) -> Option<String> {
        let (server, tool) = self.flavor.mcp_tool(&params["toolCall"])?;
        self.open.allowed_tools.iter().find(|(s, t)| s == server && t == tool)?;
        params["options"].as_array()?.iter().find(|o| o["kind"] == "allow_once")?["optionId"].as_str().map(String::from)
    }

    fn notification(&mut self, method: &str, v: &Value) {
        if method != "session/update" {
            return self.own_notification(method, v);
        }
        let u = &v["params"]["update"];
        let kind = u["sessionUpdate"].as_str().unwrap_or_default();
        // 이어 갈 때(`session/load`)는 지난 대화가 다시 온다: porchr가 이미 가진 것이다. 대화가 아닌 것만 받는다
        let talk = !matches!(kind, "available_commands_update" | "config_option_update" | "current_mode_update" | "session_info_update" | "usage_update");
        if talk && self.replaying {
            return;
        }
        // 다른 대화(그 CLI의 하위 에이전트 등)의 것은 이 대화에 섞지 않고 그대로 보인다
        let whose = v["params"]["sessionId"].as_str();
        if !self.session.is_empty() && whose.is_some_and(|w| w != self.session) {
            if let Some((who, parent)) = whose.and_then(|w| Some((w.to_string(), self.children.get(w)?.clone()))) {
                return self.child_said(&who, &parent, kind, v);
            }
            return self.output(AgentOutputKind::Unlisted, &format!("session/update {kind}"), None, v.clone(), None);
        }
        match kind {
            "config_option_update" => {
                self.take_options(&u["configOptions"]);
                // 모드가 없는 목록(모델 목록이 다 왔다 등)은 모드 소식이 아니다
                self.mode_news |= self.option(Field::Mode).is_some();
                self.told_options();
            }
            // 권한 모드를 띄울 때 정했으면 이 모드는 그 권한이 아니다 (계획을 세우는 중 등): 권한 모드로 적지 않는다
            "current_mode_update" if self.mode_at_launch => {}
            "current_mode_update" => {
                if let Some(now) = u["currentModeId"].as_str() {
                    self.note_mode(now);
                    self.mode_news = true;
                }
                self.told_state();
            }
            "session_info_update" => {
                if let Some(title) = u["title"].as_str() {
                    self.sink.agent_titled(title);
                }
            }
            "user_message_chunk" => self.echoed(v, u),
            _ => match convert::update(u) {
                Some((body, dropped)) => {
                    self.said(kind, body);
                    if dropped {
                        self.output(AgentOutputKind::Unlisted, method, None, v.clone(), None);
                    }
                }
                None => self.output(AgentOutputKind::Unlisted, &format!("session/update {kind}"), None, v.clone(), None),
            },
        }
    }

    /// 에이전트 자기 알림
    fn own_notification(&mut self, method: &str, v: &Value) {
        let params = &v["params"];
        if let Some(c) = self.flavor.child_session(method, params) {
            // 제목이 같은 도구 호출 가운데 아직 짝이 없는 것, 없으면 마지막 도구 호출
            let free = |id: &String| !self.children.values().any(|p| p == id);
            let named = self.tools.iter().find(|(id, titles)| free(id) && c.title.as_ref().is_some_and(|t| titles.contains(t)));
            if let Some((id, _)) = named.or_else(|| self.tools.iter().rev().find(|(id, _)| free(id))) {
                let id = id.clone();
                self.children.insert(c.session.clone(), id);
            }
            self.running_children.push(BackgroundTask {
                tool_call_id: self.children.get(&c.session).cloned(),
                task_id: c.session,
                task_type: "subagent".into(),
                description: c.title,
                subagent_type: None,
                parent_task_id: None,
                progress: None,
            });
        }
        if let Some(done) = self.flavor.child_ended(method, params) {
            self.running_children.retain(|t| t.task_id != done);
            self.told_tasks();
        }
        if let Some(tasks) = self.flavor.background_tasks(method, params, &self.session) {
            self.listed = tasks;
            self.told_tasks();
        }
        if let Some(now) = self.flavor.reported_mode(method, params, &self.session) {
            self.mode_reported(now);
        }
        // 사용자의 질문으로 연 턴은 그 질문의 답(`session/prompt`)으로 끝난다: 스스로 연 턴만 본다
        if self.turn.is_none() && !self.prompt_waits() {
            match self.flavor.turn_running(method, params, &self.session) {
                Some(Some(id)) => self.own_turn = Some((id, true)),
                Some(None) => {
                    if let Some((_, on)) = &mut self.own_turn {
                        *on = false;
                        self.stray = self.stray.map(|_| Instant::now());
                    }
                }
                None => {}
            }
            if let Some((_, end)) = self.flavor.turn_ended(method, params, &self.session).filter(|(id, _)| self.own_turn.as_ref().is_some_and(|(own, _)| own == id)) {
                self.own_turn = None;
                match self.stray {
                    Some(_) => self.end_turn(end),
                    // 아무 말도 하지 않고 끝났다: 턴이 열리지 않았다. 까닭(한도 등)은 알린다
                    None => end.errors.into_iter().flatten().for_each(|e| self.sink.event(EventBody::error(e))),
                }
            }
        }
        if !self.flavor.is_signal(method, params) {
            self.output(AgentOutputKind::Unlisted, method, None, v.clone(), None);
        }
    }

    /// 뒤에서 도는 일이 바뀌었으면 알린다: 에이전트의 목록과, 턴이 끝난 뒤에도 도는 하위 에이전트 (턴 안의 것은 그 턴의 일이다)
    fn told_tasks(&mut self) {
        let children = self.running_children.iter().filter(|_| self.turn.is_none());
        let now: Vec<BackgroundTask> = self.listed.iter().chain(children).cloned().collect();
        if now != self.tasks {
            self.tasks.clone_from(&now);
            self.sink.event(EventBody::SessionState(SessionStatePatch { background_tasks: Some(now), ..Default::default() }));
        }
    }

    /// 에이전트가 이 모드로 돈다고 알렸다. 고른 모드로 띄웠는데 다르면 넘긴 것이 듣지 않은 것이다: 도구가 돌기 전에 끝낸다. 그 모드는 세션의
    /// 모드로 알리지 않는다 (다음에 띄울 때 그 모드를 넘기게 된다)
    fn mode_reported(&mut self, now: &str) {
        if self.phase == Phase::Failed || self.current(Field::Mode).as_deref() == Some(now) {
            return;
        }
        match self.open.permission_mode.clone() {
            Some(want) => self.fail(t!("acp.mode_ignored", mode = want, agent = self.flavor.display_name(), now = now).into_owned()),
            None => {
                self.modes = Some((now.into(), vec![]));
                self.told_state();
            }
        }
    }

    /// 하위 에이전트의 글과 도구: 그것을 띄운 도구 호출의 안쪽으로. 맡긴 글의 되돌림은 그 도구 호출의 인자에 있다
    fn child_said(&mut self, who: &str, parent: &str, kind: &str, v: &Value) {
        let u = &v["params"]["update"];
        if matches!(kind, "user_message_chunk" | "plan" | "available_commands_update" | "usage_update" | "config_option_update" | "current_mode_update" | "session_info_update") {
            return;
        }
        match convert::update(u).and_then(|(body, _)| convert::inside(body, parent)) {
            Some(mut body) => {
                self.note_tool(&body);
                self.name_message(who, &mut body);
                self.sink.event(body);
                self.note_outside();
            }
            None => self.output(AgentOutputKind::Unlisted, &format!("session/update {kind}"), None, v.clone(), None),
        }
    }

    /// 도구 호출의 제목을 적어 둔다 (하위 에이전트의 짝을 찾을 때)
    fn note_tool(&mut self, body: &EventBody) {
        let (id, title) = match body {
            EventBody::ToolCall(t) => (&t.tool_call_id, Some(t.title.clone())),
            EventBody::ToolCallUpdate(t) => (&t.tool_call_id, t.title.clone()),
            _ => return,
        };
        match self.tools.iter_mut().find(|(i, _)| i == id) {
            Some((_, titles)) => titles.extend(title),
            None => self.tools.push((id.clone(), title.into_iter().collect())),
        }
    }

    /// 글·생각 조각에 메시지 번호가 없으면 붙인다: 한 대화에서 같은 종류가 이어지는 동안 한 메시지다. 그 조각의 종류
    fn name_message(&mut self, who: &str, body: &mut EventBody) -> Option<&'static str> {
        let (stream, chunk) = match body {
            EventBody::AgentMessageChunk(c) => ("text", c),
            EventBody::AgentThoughtChunk(c) => ("thought", c),
            _ => {
                self.message.remove(who);
                return None;
            }
        };
        let n = match self.message.get(who) {
            Some((s, n)) if *s == stream => *n,
            _ => {
                self.messages += 1;
                self.message.insert(who.into(), (stream, self.messages));
                self.messages
            }
        };
        chunk.message_id.get_or_insert(format!("{}-{n}", self.open.request_prefix));
        Some(stream)
    }

    /// 사용자 글의 되돌림은 버린다 (코어가 이미 남겼다). 보내지 않은 글이면 에이전트가 넣은 것이라 보인다
    fn echoed(&mut self, v: &Value, u: &Value) {
        let text = u["content"]["text"].as_str();
        if let (Some(t), Some(turn)) = (text, self.turn.as_mut()) {
            if let Some(rest) = turn.echo.strip_prefix(t) {
                turn.echo = rest.to_string();
                return;
            }
        }
        // 그림의 되돌림
        if text.is_none() && self.turn.is_some() {
            return;
        }
        self.output(AgentOutputKind::CliText, "session/update user_message_chunk", text.map(String::from), v.clone(), None);
    }

    /// 대화의 이벤트
    fn said(&mut self, kind: &str, mut body: EventBody) {
        let in_talk = !matches!(kind, "available_commands_update" | "usage_update");
        if in_talk {
            self.name_message("", &mut body);
            self.note_tool(&body);
        }
        if let EventBody::AgentMessageChunk(c) | EventBody::AgentThoughtChunk(c) = &body {
            self.chars += c.as_text().map_or(0, |t| t.chars().count() as u64);
        }
        self.sink.event(body);
        if !in_talk {
            return;
        }
        self.note_outside();
        if self.chars > 0 && self.chars_told.is_none_or(|t| t.elapsed() >= PROGRESS_GAP) {
            self.chars_told = Some(Instant::now());
            self.sink.turn_progress(self.chars);
        }
    }

    /// 사용자의 턴이 없는데 턴을 여는 것이 왔다: 코어가 연 그 턴을 여기서 닫아야 한다
    fn note_outside(&mut self) {
        if self.turn.is_none() && !self.prompt_waits() {
            self.stray = Some(Instant::now());
        }
    }

    fn note_mode(&mut self, now: &str) {
        if let Some((m, _)) = self.modes.as_mut() {
            *m = now.into();
        }
        if let Some(o) = self.options.iter_mut().find(|o| o.category == Field::Mode.category()) {
            o.current = now.into();
        }
    }

    /// 턴의 끝. 코어는 남은 권한 요청을 닫으니 거기에도 답한다
    fn end_turn(&mut self, end: TurnEnded) {
        self.settle_asks(&Author::porchr());
        self.turn = None;
        self.stray = None;
        self.own_turn = None;
        self.message.clear();
        // 뒤에서 도는 하위 에이전트의 글은 다음 턴에도 온다: 짝은 남기고 도구 호출만 비운다
        self.tools.clear();
        self.chars = 0;
        self.chars_told = None;
        // 턴 끝보다 먼저: 턴 끝을 받은 쪽이 남은 일이 있는지 본다
        self.told_tasks();
        self.sink.event(EventBody::TurnEnded(end));
    }

    // ── 답 ─────────────────────────────────────────────────

    fn answer(&mut self, call: Call, v: &Value) {
        let result = match v.get("error") {
            Some(e) => Err(convert::error_text(e)),
            None => Ok(&v["result"]),
        };
        let logged_out = v["error"]["code"] == AUTH_REQUIRED;
        match call {
            Call::Initialize => match result {
                Ok(r) => self.initialized(r),
                Err(e) => self.open_failed(&e, logged_out),
            },
            Call::Open => {
                self.replaying = false;
                match result {
                    Ok(r) => self.opened(r),
                    Err(e) => self.open_failed(&e, logged_out),
                }
            }
            Call::Set { field, value, asker, until, again } => {
                let mut result = result;
                if let Ok(r) = result {
                    self.applied(field, &value, r);
                    // 바꾸기는 지킬 수 있는 모드로만 보낸다: 정말 바뀌었으면 이제 알린다
                    if self.mode_in_effect.is_some() && field == Field::Mode && self.current(field).as_ref() == Some(&value) {
                        self.mode_in_effect = None;
                        self.told_state();
                    }
                    if field == Field::Mode && self.current(field).as_ref() != Some(&value) {
                        // 답에 지금 모드가 없으면, 청하기 전에 보낸 옛 모드의 알림이 늦게 온 것일 수 있다: 한 번 더 건다
                        let unclear = !r["configOptions"].is_array();
                        if unclear && !again && !matches!(asker, Asker::Nobody) && self.option(field).is_none() {
                            let params = json!({"sessionId": self.session, "modeId": value});
                            return self.send_set("session/set_mode", params, Call::Set { field, value, asker, until, again: true }, &Author::porchr());
                        }
                        // 바꿨다고 답하고 그대로면 못 바꾼 것이다
                        result = Err(self.stays(field));
                    }
                }
                let result = result.map(|_| ());
                match asker {
                    Asker::Opening => match result {
                        Ok(()) => self.next_setup(),
                        Err(e) => self.setup_failed(field, &e),
                    },
                    Asker::Control(tx) => {
                        if let (Field::Mode, Err(e)) = (field, &result) {
                            self.mode_change_failed(&value, e);
                        }
                        let _ = tx.send(match result {
                            Err(message) => Err(ControlError::Refused { message, code: None }),
                            Ok(()) => Ok(match field {
                                Field::Mode => ControlReply::PermissionMode(value),
                                Field::Model => ControlReply::Model(self.current(field)),
                                Field::Effort => ControlReply::Effort,
                            }),
                        });
                        self.flush();
                    }
                    Asker::Nobody => {}
                }
            }
            Call::Prompt => self.prompted(result),
        }
    }

    /// 질문을 보내지 않고 그만둔다. 표준 입력도 닫는다
    fn fail(&mut self, why: String) {
        self.phase = Phase::Failed;
        self.waiting.clear();
        self.close();
        self.sink.event(EventBody::error(why));
    }

    fn open_failed(&mut self, error: &str, logged_out: bool) {
        let agent = self.flavor.display_name();
        if logged_out && self.flavor.login_args().is_some() {
            self.sink.logged_out();
            return self.fail(t!("acp.logged_out", agent = agent, name = self.flavor.name(), error = error).into_owned());
        }
        self.fail(t!("acp.open_failed", agent = agent, error = error).into_owned());
    }

    fn initialized(&mut self, r: &Value) {
        let agent = self.flavor.display_name();
        if r["protocolVersion"].as_u64() != Some(PROTOCOL) {
            return self.fail(t!("acp.wrong_protocol", agent = agent, got = r["protocolVersion"], want = PROTOCOL).into_owned());
        }
        let caps = &r["agentCapabilities"];
        // 있다는 표시는 빈 객체다
        let has = |v: &Value| v.is_object();
        self.caps = Caps {
            load: caps["loadSession"].as_bool() == Some(true),
            resume: has(&caps["sessionCapabilities"]["resume"]),
            images: caps["promptCapabilities"]["image"].as_bool() == Some(true),
            add_dirs: has(&caps["sessionCapabilities"]["additionalDirectories"]),
        };
        self.agent_version = self.flavor.agent_version(r);
        self.known_models = self.flavor.models(r);
        self.about = r.clone();
        let mut params = json!({"cwd": self.open.cwd, "mcpServers": self.open.mcp_servers});
        if self.caps.add_dirs && !self.open.add_dirs.is_empty() {
            params["additionalDirectories"] = json!(self.open.add_dirs);
        }
        let method = match &self.open.resume {
            None => "session/new",
            Some(id) => {
                params["sessionId"] = json!(id);
                match (self.caps.resume, self.caps.load) {
                    (true, _) => "session/resume",
                    (_, true) => "session/load",
                    _ => return self.fail(t!("acp.cannot_resume", agent = agent).into_owned()),
                }
            }
        };
        self.replaying = method == "session/load";
        self.call(method, params, Call::Open, &Author::porchr());
    }

    fn opened(&mut self, r: &Value) {
        match self.open.resume.clone().or_else(|| r["sessionId"].as_str().map(String::from)) {
            Some(id) => self.session = id,
            None => return self.fail(t!("acp.no_session_id", agent = self.flavor.display_name()).into_owned()),
        }
        let models = self.flavor.session_models(r);
        if !models.is_empty() {
            self.known_models = models;
        }
        self.take_options(&r["configOptions"]);
        self.modes = r["modes"]["currentModeId"].as_str().map(|now| {
            let known = r["modes"]["availableModes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str());
            (now.to_string(), known.map(String::from).collect())
        });
        if self.mode_at_launch {
            // 인자로 넘겼다. 바꿀 수 있는 것은 없다
            self.modes = self.wanted(Field::Mode).map(|m| (m, vec![]));
        }
        self.mode_in_effect = match (&self.open.permission_mode, self.current(Field::Mode)) {
            (None, Some(now)) => self.open.loose_modes.get(&self.porchr_mode(&now)).and_then(|l| l.instead),
            _ => None,
        };
        self.told_options();
        self.next_setup();
    }

    /// 여는 차례의 다음 것을 건다. 이미 그 값이면 보내지 않는다. 다 걸었으면 받아 둔 명령을 보낸다
    fn next_setup(&mut self) {
        while let Some(field) = self.setup.pop_front() {
            let Some(want) = self.wanted(field).filter(|w| self.current(field).as_ref() != Some(w)) else { continue };
            return match self.set(field, want, Asker::Opening, &Author::porchr()) {
                Ok(()) => {}
                Err((_, why)) => self.setup_failed(field, &why),
            };
        }
        // 정말 고른 값인가: 받아들였다고 답하고 다른 값으로 두는 에이전트, 하나를 걸면 다른 것을 되돌리는 에이전트
        for field in [Field::Mode, Field::Model, Field::Effort] {
            if !self.kept(field) {
                return self.setup_failed(field, &self.stays(field));
            }
        }
        self.phase = Phase::Ready;
        self.told_state();
        self.flush();
    }

    fn mode_not_applied(&self, mode: &str, error: &str) -> String {
        t!("acp.mode_not_applied", mode = mode, agent = self.flavor.display_name(), error = error).into_owned()
    }

    fn setup_failed(&mut self, field: Field, error: &str) {
        let agent = self.flavor.display_name();
        let value = |v: &Option<String>| v.clone().unwrap_or_default();
        let why = match field {
            Field::Mode => self.mode_not_applied(&value(&self.open.permission_mode), error),
            Field::Model => t!("acp.spec_not_applied", what = "model", value = value(&self.open.model), agent = agent, error = error).into_owned(),
            Field::Effort => t!("acp.spec_not_applied", what = "effort", value = value(&self.open.effort), agent = agent, error = error).into_owned(),
        };
        self.fail(why);
    }

    /// 에이전트가 받아들였다: 답에 새 목록이 있으면 그것, 없으면 보낸 값
    fn applied(&mut self, field: Field, value: &str, r: &Value) {
        let model = self.current(Field::Model);
        if r["configOptions"].is_array() {
            self.take_options(&r["configOptions"]);
        } else if field == Field::Mode {
            if !self.mode_news {
                self.note_mode(value);
            }
        } else if let Some(o) = self.options.iter_mut().find(|o| o.category == field.category()) {
            o.current = value.into();
        }
        self.model_moved |= field != Field::Model && self.current(Field::Model) != model;
        self.told_options();
    }

    /// 여는 차례에서 걸 값 (에이전트의 이름)
    fn wanted(&self, field: Field) -> Option<String> {
        match field {
            Field::Mode => self.open.permission_mode.as_deref().map(|m| self.agent_mode(m)),
            Field::Model => self.open.model.clone(),
            Field::Effort => self.open.effort.clone(),
        }
    }

    /// 고른 값이 걸린 채인가. 권한 모드와 effort는 지금 값이 고른 값이어야 한다. 모델은 별명(`default` 등)을 푼 이름으로 알리는 에이전트가
    /// 있어 이름으로 가리지 못한다: 받아들인 뒤 다른 것을 걸며 바뀌지 않았으면 된다 (알린 이름이 다르면 머리줄이 다르다고 보인다)
    fn kept(&self, field: Field) -> bool {
        match (field, self.wanted(field)) {
            (_, None) => true,
            (Field::Model, Some(_)) => !self.model_moved,
            (_, want) => want == self.current(field),
        }
    }

    fn stays(&self, field: Field) -> String {
        t!("acp.stays", now = self.current(field).unwrap_or_else(|| "?".into())).into_owned()
    }

    /// 바꾸기를 그만 기다린다
    fn set_late(&mut self, id: u64) {
        let Some(Call::Set { field, value, asker, until, .. }) = self.calls.get_mut(&id) else { return };
        *until = None;
        let (field, value, asker) = (*field, value.clone(), std::mem::replace(asker, Asker::Nobody));
        let why = t!("acp.no_answer").into_owned();
        match asker {
            Asker::Opening => self.setup_failed(field, &why),
            // 보낸 쪽은 버리면 "답 없음"을 받는다
            Asker::Control(_) => {
                if field == Field::Mode {
                    self.mode_change_failed(&value, &why);
                }
                self.flush();
            }
            Asker::Nobody => {}
        }
    }

    /// 도는 세션의 모드를 바꾸지 못했다: 바꾼 뒤에 보내려던 질문은 앞 모드로 돌리지 않는다
    fn mode_change_failed(&mut self, value: &str, error: &str) {
        if self.drop_waiting_prompt() {
            let why = self.mode_not_applied(value, error);
            self.sink.event(EventBody::error(why.clone()));
            self.end_turn(TurnEnded { errors: Some(vec![why]), ..TurnEnded::new("error", true) });
        }
    }

    fn told_options(&mut self) {
        let models = convert::models(&self.options, &self.known_models, self.flavor.effort_levels());
        if !models.is_empty() {
            self.sink.event(EventBody::AvailableModels(AvailableModels { models, login: None }));
        }
        let (model, effort) = (self.current(Field::Model), self.current(Field::Effort));
        if model.is_some() || effort.is_some() {
            self.sink.settings_reported(model.as_deref(), effort.as_deref().map(Some));
        }
        self.told_state();
    }

    /// 머리줄: 바뀐 칸이 있을 때만
    fn told_state(&mut self) {
        let model = self.current(Field::Model);
        let name = self.option(Field::Model).and_then(|o| o.choices.iter().find(|(v, _, _)| *v == o.current)).and_then(|(_, n, _)| n.clone());
        let now = SessionStatePatch {
            model,
            model_name: name,
            // 고른 모드를 걸기 전의 모드는 알리지 않는다 (모듈 머리)
            permission_mode: self.mode_in_effect.map(String::from).or_else(|| self.current(Field::Mode)).filter(|_| self.phase == Phase::Ready),
            effort: self.current(Field::Effort).map(|level| AppliedEffort { level: Some(level) }),
            agent_version: self.agent_version.clone(),
            ..Default::default()
        };
        if now != self.state_told {
            self.state_told = now.clone();
            self.sink.event(EventBody::SessionState(now));
        }
    }

    fn prompted(&mut self, result: Result<&Value, String>) {
        let cancelled = self.turn.as_ref().is_some_and(|t| t.cancelled);
        let end = match result {
            // 멈춘 턴을 오류로 끝내는 에이전트가 있다
            Err(_) if cancelled => TurnEnded::new("cancelled", false),
            Err(e) => TurnEnded { errors: Some(vec![e]), ..TurnEnded::new("error", true) },
            Ok(r) => {
                let model = self.turn.as_ref().map(|t| t.model.clone()).unwrap_or_default();
                let mut tokens = self.flavor.turn_tokens(r).or_else(|| {
                    let now = Usage::of(&r["usage"])?;
                    let before = self.usage.replace(now)?;
                    Some(now.since(before).tokens(&model))
                });
                // 모델 이름 없이 준 토큰은 이 턴의 모델의 것이다
                tokens.iter_mut().flat_map(|t| &mut t.models).filter(|m| m.model.is_empty()).for_each(|m| m.model.clone_from(&model));
                if let Some(c) = self.flavor.context(r, &self.about) {
                    self.sink.event(EventBody::UsageUpdate(c));
                }
                TurnEnded { tokens, ..TurnEnded::new(r["stopReason"].as_str().unwrap_or("end_turn"), false) }
            }
        };
        self.end_turn(end);
    }
}

impl Talk for Conn {
    type Command = Command;

    /// 받은 줄 하나. 원본에는 받은 바이트 그대로 (비밀 값만 가린다), 빈 줄은 원본에만
    fn line(&mut self, line: &[u8]) {
        // UTF-8이 아닌 바이트가 섞여도 가린다 (가릴 것이 있을 때만 고친 글을 쓴다)
        let masked = mask::mask(&String::from_utf8_lossy(line));
        let line = masked.as_ref().map_or(line, |m| m.as_bytes());
        self.sink.raw(RawIo::Out(line));
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            let text = String::from_utf8_lossy(line).into_owned();
            return self.output(AgentOutputKind::Unlisted, "stdout", Some(text.clone()), json!({"_raw": text}), None);
        };
        match (v["method"].as_str(), v.get("id").filter(|id| !id.is_null())) {
            (Some(method), Some(id)) => self.request(method, id, &v),
            (Some(method), None) => self.notification(method, &v),
            (None, Some(id)) => match id.as_u64().and_then(|id| self.calls.remove(&id)) {
                Some(call) => self.answer(call, &v),
                None if v.get("error").is_none() && self.flavor.is_own_answer(id) => {}
                None => self.output(AgentOutputKind::Unlisted, "response", None, v, None),
            },
            (None, None) => self.output(AgentOutputKind::Unlisted, "message", None, v, None),
        }
    }

    fn command(&mut self, c: Command) {
        match (self.phase, c) {
            // 버리면 기다리는 쪽에는 "답 없음", 턴은 프로세스 끝으로 닫힌다
            (Phase::Failed, _) => {}
            (_, Command::Cancel { by }) => self.cancel(&by),
            (_, Command::Answer { request_id, option_id, by }) => {
                if let Some(id) = self.asks.remove(&request_id) {
                    let mode = option_id.as_deref().and_then(|o| self.flavor.option_sets_mode(o));
                    let outcome = match option_id {
                        Some(o) => json!({"outcome": "selected", "optionId": o}),
                        None => json!({"outcome": "cancelled"}),
                    };
                    self.reply(&id, Ok(json!({"outcome": outcome})), &by);
                    // 사용자가 그 자리에서 고른 모드다
                    if let Some(m) = mode {
                        // 모드를 고르지 않고 띄운 세션은 아직 지금 모드를 모른다
                        self.modes.get_or_insert_with(|| (m.into(), vec![]));
                        self.note_mode(m);
                        self.told_state();
                    }
                    self.stray = self.stray.map(|_| Instant::now());
                }
            }
            (Phase::Ready, Command::Prompt { text, images, by }) if !self.setting() => self.prompt(text, images, &by),
            (Phase::Ready, Command::Control { request, by, tx }) => self.control(request, tx, &by),
            (_, c) => {
                // 사용자의 턴이다
                if matches!(c, Command::Prompt { .. }) {
                    self.stray = None;
                }
                self.waiting.push_back(c);
            }
        }
    }

    /// 표준 입력을 닫는다
    fn close(&mut self) {
        self.out = None;
    }

    /// 대화를 열지 못했다: 읽는 쪽이 프로세스를 끝낸다 (아직 아무 일도 하지 않았다). 그 턴은 코어가 프로세스 끝으로 닫는다: 여기서 턴 끝을 먼저
    /// 알리면 끝나는 중인 프로세스에 다음 질문이 갈 수 있다
    fn failed(&self) -> bool {
        self.phase == Phase::Failed
    }

    /// 다음에 [`Self::wake`]를 부를 때
    fn wake_at(&self) -> Option<Instant> {
        let sets = self.calls.values().filter_map(|c| if let Call::Set { until, .. } = c { *until } else { None });
        sets.chain(self.quiet_at()).min()
    }

    /// 때가 된 것을 한다: 답이 없는 바꾸기를 그만 기다리고, 조용해진 턴 밖의 턴을 닫는다
    fn wake(&mut self, now: Instant) {
        let late: Vec<u64> = self.calls.iter().filter(|(_, c)| matches!(c, Call::Set { until: Some(t), .. } if *t <= now)).map(|(id, _)| *id).collect();
        for id in late {
            self.set_late(id);
        }
        if self.quiet_at().is_some_and(|t| t <= now) {
            self.end_turn(TurnEnded::new("end_turn", false));
        }
    }
}

#[cfg(test)]
#[path = "conn_tests.rs"]
mod tests;
