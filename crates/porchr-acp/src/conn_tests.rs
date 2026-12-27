use super::*;
use crate::TestFlavor;
use porchr_proto::{ElicitationRequest, PermissionRequest};
use std::sync::Mutex;

/// 받은 것을 모은다
#[derive(Default)]
struct Rec {
    events: Mutex<Vec<EventBody>>,
    raw: Mutex<Vec<String>>,
    asked: Mutex<Vec<PermissionRequest>>,
    opened: Mutex<Vec<String>>,
    titles: Mutex<Vec<String>>,
}

impl AgentSink for Rec {
    fn raw(&self, io: RawIo<'_>) {
        if let RawIo::Out(b) = io {
            self.raw.lock().unwrap().push(String::from_utf8_lossy(b).into_owned());
        }
    }
    fn event(&self, e: EventBody) {
        self.events.lock().unwrap().push(e);
    }
    fn permission_requested(&self, r: PermissionRequest, _: Value) {
        self.asked.lock().unwrap().push(r);
    }
    fn elicitation_requested(&self, _: ElicitationRequest, _: Value) {}
    fn request_withdrawn(&self, _: &str) {}
    fn exited(&self, _: Option<i32>) {}
    fn opened(&self, id: &str) {
        self.opened.lock().unwrap().push(id.into());
    }
    fn agent_titled(&self, t: &str) {
        self.titles.lock().unwrap().push(t.into());
    }
}

struct T {
    conn: Conn,
    rec: Arc<Rec>,
    out: mpsc::UnboundedReceiver<Outgoing>,
}

fn open() -> Open {
    Open { cwd: "/w".into(), resume: None, mcp_servers: json!([]), add_dirs: vec![], permission_mode: None, model: None, effort: None, request_prefix: "L1".into() }
}

fn me() -> Author {
    Author::user(Some("porchr-ui".into()))
}

const MODES: &str = r#"{"currentModeId":"yolo","availableModes":[{"id":"ask","name":"Ask"},{"id":"yolo","name":"Yolo"}]}"#;

fn options(model: &str, effort: &str) -> Value {
    json!([
        {"id": "m", "category": "model", "type": "select", "currentValue": model, "options": [{"value": "big", "name": "Big"}, {"value": "small", "name": "Small"}]},
        {"id": "t", "category": "thought_level", "type": "select", "currentValue": effort, "options": [{"value": "high", "name": "High"}, {"value": "low", "name": "Low"}]}])
}

impl T {
    fn new(open: Open) -> Self {
        let rec = Arc::new(Rec::default());
        let (tx, out) = mpsc::unbounded_channel();
        Self { conn: Conn::new(Arc::new(TestFlavor { bin: "x".into() }), open, tx, rec.clone()), rec, out }
    }

    /// 대화를 연 연결
    fn ready() -> Self {
        let mut t = Self::new(open());
        t.initialize(json!({"loadSession": true, "sessionCapabilities": {"resume": {}}}));
        t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": options("big", "high"), "modes": serde_json::from_str::<Value>(MODES).unwrap()}));
        t.events();
        t
    }

    fn sent(&mut self) -> Option<(Value, Author)> {
        self.out.try_recv().ok().map(|(l, by)| (serde_json::from_str(&l).unwrap(), by))
    }

    /// 다음에 보낸 것은 이 요청이다: 그 id와 칸
    fn expect(&mut self, method: &str) -> (Value, Value) {
        let (v, _) = self.sent().unwrap_or_else(|| panic!("{method}를 보내지 않았다"));
        assert_eq!(v["method"], method, "{v}");
        (v["id"].clone(), v["params"].clone())
    }

    fn get(&mut self, v: Value) {
        self.conn.line(v.to_string().as_bytes());
    }

    fn answer(&mut self, method: &str, result: Value) -> Value {
        let (id, params) = self.expect(method);
        self.get(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        params
    }

    fn refuse(&mut self, method: &str, message: &str) {
        let (id, _) = self.expect(method);
        self.get(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": message}}));
    }

    fn initialize(&mut self, caps: Value) {
        self.answer("initialize", json!({"protocolVersion": 1, "agentCapabilities": caps}));
    }

    fn update(&mut self, u: Value) {
        self.get(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "talk-1", "update": u}}));
    }

    fn says(&mut self, text: &str) {
        self.update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}));
    }

    fn prompt(&mut self, text: &str) {
        self.conn.command(Command::Prompt { text: text.into(), images: vec![], by: me() });
    }

    fn cancel(&mut self) {
        self.conn.command(Command::Cancel { by: me() });
    }

    fn control(&mut self, request: ControlRequest) -> oneshot::Receiver<ControlResult> {
        let (tx, rx) = oneshot::channel();
        self.conn.command(Command::Control { request, by: me(), tx });
        rx
    }

    fn events(&self) -> Vec<EventBody> {
        std::mem::take(&mut self.rec.events.lock().unwrap())
    }

    fn ends(&self) -> Vec<TurnEnded> {
        self.events().into_iter().filter_map(|e| if let EventBody::TurnEnded(t) = e { Some(t) } else { None }).collect()
    }

    fn errors(&self) -> Vec<String> {
        self.events().into_iter().filter_map(|e| if let EventBody::Error(x) = e { Some(x.message) } else { None }).collect()
    }
}

/// 고른 모드·모델·effort를 첫 질문 앞에 차례로 건다. 이미 그 값이면 보내지 않는다. 그동안 받은 질문은 다 걸린 뒤에 간다
#[test]
fn the_first_prompt_waits_for_the_chosen_settings() {
    let mut t = T::new(Open { permission_mode: Some("manual".into()), model: Some("small".into()), effort: Some("high".into()), ..open() });
    t.prompt("하나");
    t.initialize(json!({}));
    let p = t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": options("big", "high"), "modes": serde_json::from_str::<Value>(MODES).unwrap()}));
    assert_eq!(p, json!({"cwd": "/w", "mcpServers": []}));
    assert_eq!(*t.rec.opened.lock().unwrap(), ["talk-1"], "첫 글 전에 알린다");
    assert_eq!(t.answer("session/set_mode", json!({}))["modeId"], "ask", "porchr의 manual은 이 에이전트의 ask");
    let p = t.answer("session/set_config_option", json!({"configOptions": options("small", "high")}));
    assert_eq!((p["configId"].as_str(), p["value"].as_str()), (Some("m"), Some("small")));
    let (_, p) = t.expect("session/prompt");
    assert_eq!(p, json!({"sessionId": "talk-1", "prompt": [{"type": "text", "text": "하나"}]}), "effort는 이미 high다");
    let state = t.events().into_iter().filter_map(|e| if let EventBody::SessionState(s) = e { Some(s) } else { None }).last().unwrap();
    assert_eq!((state.model.as_deref(), state.model_name.as_deref(), state.permission_mode.as_deref()), (Some("small"), Some("Small"), Some("ask")));
}

/// 고른 것을 걸지 못하면 질문을 보내지 않고 그만둔다: 다른 권한 모드나 모델로 돌지 않는다
#[test]
fn nothing_is_sent_when_a_choice_cannot_be_applied() {
    let result = |modes: Value| json!({"sessionId": "talk-1", "configOptions": options("big", "high"), "modes": modes});
    // 그 모드를 내놓지 않는다 (모드를 아예 알리지 않는 에이전트도)
    for modes in [json!({"currentModeId": "yolo", "availableModes": [{"id": "yolo", "name": "Yolo"}]}), Value::Null] {
        let mut t = T::new(Open { permission_mode: Some("manual".into()), ..open() });
        t.prompt("하나");
        t.initialize(json!({}));
        t.answer("session/new", result(modes));
        assert!(t.conn.failed() && t.sent().is_none());
        let e = t.errors();
        assert!(e.len() == 1 && e[0].contains("manual"), "{e:?}");
    }
    // 거절했다
    let mut t = T::new(Open { model: Some("없는모델".into()), ..open() });
    t.prompt("하나");
    t.initialize(json!({}));
    t.answer("session/new", result(Value::Null));
    t.refuse("session/set_config_option", "Unknown model");
    assert!(t.conn.failed() && t.sent().is_none());
    assert!(t.errors()[0].contains("Unknown model"), "에이전트의 글 그대로");
    // 뒤에 온 질문도 보내지 않는다 (프로세스가 끝나는 중이다)
    t.prompt("둘");
    assert!(t.sent().is_none());
}

#[test]
fn opening_failures_say_why() {
    let mut t = T::new(open());
    t.initialize(json!({}));
    t.refuse("session/new", "Authentication required");
    assert!(t.conn.failed() && t.errors()[0].contains("Authentication required"));

    let mut t = T::new(open());
    t.answer("initialize", json!({"protocolVersion": 2}));
    assert!(t.conn.failed() && t.sent().is_none() && t.errors().len() == 1);

    let mut t = T::new(Open { resume: Some("talk-1".into()), ..open() });
    t.initialize(json!({}));
    assert!(t.conn.failed() && t.sent().is_none() && t.errors().len() == 1, "이어 가지 못하는 에이전트");
}

/// load는 지난 대화를 다시 흘린다: 이벤트로 남기지 않는다 (원본에는 남는다). 제목·명령은 받는다
#[test]
fn a_replayed_conversation_is_not_shown_again() {
    let mut t = T::new(Open { resume: Some("talk-1".into()), ..open() });
    t.initialize(json!({"loadSession": true}));
    let (id, p) = t.expect("session/load");
    assert_eq!(p["sessionId"], "talk-1");
    t.update(json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "지난 질문"}}));
    t.says("지난 답");
    t.update(json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "Read"}));
    t.update(json!({"sessionUpdate": "session_info_update", "title": "제목"}));
    t.update(json!({"sessionUpdate": "available_commands_update", "availableCommands": []}));
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    let kinds: Vec<_> = t.events().iter().map(|e| e.kind()).collect();
    assert_eq!(kinds, ["available_commands_update"]);
    assert_eq!(*t.rec.titles.lock().unwrap(), ["제목"]);
    assert!(t.rec.raw.lock().unwrap().iter().any(|l| l.contains("지난 답")));
    // 이어 간 대화의 첫 토큰은 지난 턴까지의 합이라 그 턴의 몫을 모른다. 다음 턴부터 센다
    let usage = |i: u64| json!({"stopReason": "end_turn", "usage": {"totalTokens": i + 10, "inputTokens": i, "outputTokens": 10}});
    t.prompt("하나");
    t.answer("session/prompt", usage(500));
    t.prompt("둘");
    t.answer("session/prompt", usage(520));
    let ends = t.ends();
    assert_eq!(ends[0].tokens, None);
    assert_eq!(ends[1].tokens.as_ref().map(|k| (k.models[0].input_tokens, k.models[0].output_tokens)), Some((20, 0)));
}

/// 여는 동안 멈추면 받아 둔 질문을 보내지 않고 그 턴을 멈춘 것으로 끝낸다. 다음 질문은 간다
#[test]
fn cancelling_while_opening_drops_the_waiting_prompt() {
    let mut t = T::new(open());
    t.prompt("하나");
    t.cancel();
    assert_eq!(t.ends()[0].stop_reason, "cancelled");
    t.cancel();
    assert!(t.ends().is_empty(), "멈출 턴이 없다");
    t.prompt("둘");
    t.initialize(json!({}));
    t.answer("session/new", json!({"sessionId": "talk-1"}));
    assert_eq!(t.expect("session/prompt").1["prompt"][0]["text"], "둘");
    assert!(t.sent().is_none());
}

/// 멈추면 기다리던 권한 요청에 거둔 것으로 답하고, 그 뒤에 온 것은 묻지 않는다. 턴은 에이전트의 답으로 끝난다 (오류로 답해도 멈춘 것)
#[test]
fn cancelling_a_turn_settles_its_permission_requests() {
    let mut t = T::ready();
    let ask = |id: u64| json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {"sessionId": "talk-1", "toolCall": {"toolCallId": "c"},
        "options": [{"optionId": "y", "name": "Allow", "kind": "allow_once"}]}});
    t.prompt("하나");
    let (prompt, _) = t.expect("session/prompt");
    t.get(ask(7));
    assert_eq!(t.rec.asked.lock().unwrap()[0].request_id, "L1-7");
    t.cancel();
    assert!(t.expect("session/cancel").0.is_null(), "알림이다");
    let cancelled = |id: u64| json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}});
    assert_eq!(t.sent().unwrap().0, cancelled(7));
    t.get(ask(8));
    assert_eq!(t.sent().unwrap(), (cancelled(8), Author::porchr()));
    assert_eq!(t.rec.asked.lock().unwrap().len(), 1);
    assert!(t.ends().is_empty(), "아직 끝나지 않았다");
    t.get(json!({"jsonrpc": "2.0", "id": prompt, "error": {"code": -32603, "message": "aborted"}}));
    let ends = t.ends();
    assert_eq!((ends[0].stop_reason.as_str(), ends[0].is_error), ("cancelled", false));
    // 늦은 답은 보내지 않는다
    t.conn.command(Command::Answer { request_id: "L1-7".into(), option_id: "y".into(), by: me() });
    assert!(t.sent().is_none());
}

/// 턴 밖에서 온 조각으로 코어가 연 턴은 조용해지면 닫는다. 보내는 사용자는 그 턴을 멈출 수도 있다
#[test]
fn output_outside_a_turn_gets_an_end() {
    let mut t = T::ready();
    t.prompt("하나");
    t.answer("session/prompt", json!({"stopReason": "end_turn"}));
    assert_eq!((t.ends().len(), t.conn.quiet_at()), (1, None));
    t.update(json!({"sessionUpdate": "usage_update", "used": 1, "size": 2}));
    assert_eq!(t.conn.quiet_at(), None, "사용량은 턴을 열지 않는다");
    t.says("늦은 글");
    assert!(t.conn.quiet_at().is_some());
    t.conn.quiet();
    assert_eq!((t.ends().len(), t.conn.quiet_at()), (1, None));
    t.says("또");
    t.cancel();
    assert_eq!(t.ends()[0].stop_reason, "cancelled");
    assert_eq!(t.conn.quiet_at(), None);
}

/// 보낸 글의 되돌림은 버리고(조각으로 나뉘어도), 보내지 않은 사용자 쪽 글은 보인다
#[test]
fn echoes_of_the_prompt_are_dropped() {
    let mut t = T::ready();
    t.prompt("하나 둘");
    let echo = |s: &str| json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": s}});
    t.update(echo("하나"));
    t.update(echo(" 둘"));
    assert!(t.events().is_empty());
    t.update(echo("스킬 본문"));
    let EventBody::AgentOutput(o) = t.events().remove(0) else { panic!() };
    assert_eq!((o.kind, o.text.as_deref()), (AgentOutputKind::CliText, Some("스킬 본문")));
}

/// 이어지는 조각은 한 메시지, 도구나 다른 종류가 끼면 새 메시지. 에이전트가 준 번호는 그대로
#[test]
fn chunks_are_grouped_into_messages() {
    let mut t = T::ready();
    t.prompt("하나");
    t.says("a");
    t.update(json!({"sessionUpdate": "usage_update", "used": 1, "size": 2}));
    t.says("b");
    t.update(json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "Read"}));
    t.says("c");
    t.update(json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "d"}}));
    t.update(json!({"sessionUpdate": "agent_message_chunk", "messageId": "theirs", "content": {"type": "text", "text": "e"}}));
    let ids: Vec<_> = t
        .events()
        .into_iter()
        .filter_map(|e| match e {
            EventBody::AgentMessageChunk(c) | EventBody::AgentThoughtChunk(c) => c.message_id,
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["L1-1", "L1-1", "L1-2", "L1-3", "theirs"]);
}

/// 도는 세션의 spec: 답은 에이전트가 알린 값, 거절은 그 글 그대로, 없는 설정은 못 한다. 여는 동안 온 것은 열린 뒤에
#[tokio::test]
async fn controls_map_to_config_options_and_modes() {
    let mut t = T::ready();
    let a = t.control(ControlRequest::SetModel { model: "small".into() });
    t.answer("session/set_config_option", json!({"configOptions": options("small", "low")}));
    assert_eq!(a.await.unwrap(), Ok(ControlReply::Model(Some("small".into()))));
    let a = t.control(ControlRequest::Settings);
    assert_eq!(a.await.unwrap(), Ok(ControlReply::Settings { model: Some("small".into()), effort: Some(Some("low".into())) }));
    let a = t.control(ControlRequest::SetEffort { effort: "없음".into() });
    t.refuse("session/set_config_option", "Unknown value");
    assert_eq!(a.await.unwrap(), Err(ControlError::Refused { message: "Unknown value".into(), code: None }));
    // porchr의 이름으로도 에이전트의 이름으로도
    for name in ["manual", "ask"] {
        let a = t.control(ControlRequest::SetPermissionMode { mode: name.into() });
        assert_eq!(t.answer("session/set_mode", json!({}))["modeId"], "ask");
        assert_eq!(a.await.unwrap(), Ok(ControlReply::PermissionMode("ask".into())));
    }
    let a = t.control(ControlRequest::SetPermissionMode { mode: "auto".into() });
    assert_eq!(a.await.unwrap(), Err(ControlError::Unsupported), "이 에이전트가 내놓지 않는 모드");
    let a = t.control(ControlRequest::ExportConversation);
    assert_eq!(a.await.unwrap(), Err(ControlError::Unsupported));

    let mut t = T::new(open());
    let a = t.control(ControlRequest::Settings);
    t.initialize(json!({}));
    t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": options("big", "high")}));
    assert_eq!(a.await.unwrap(), Ok(ControlReply::Settings { model: Some("big".into()), effort: Some(Some("high".into())) }));
}

/// 모르는 것은 버리지 않고 보인다: 알림, 답, JSON이 아닌 줄. 못 하는 청에는 답한다. 비밀 값은 원본에도 이벤트에도 없다
#[test]
fn unknown_output_is_shown_and_secrets_are_not_kept() {
    let mut t = T::ready();
    t.get(json!({"jsonrpc": "2.0", "method": "_x/servers", "params": {"mcpServers": [{"name": "a", "env": [{"name": "K", "value": "s3cret"}]}]}}));
    t.conn.line("not json".as_bytes());
    t.get(json!({"jsonrpc": "2.0", "id": 999, "result": {}}));
    t.get(json!({"jsonrpc": "2.0", "id": "a", "method": "terminal/create", "params": {}}));
    let (reply, by) = t.sent().unwrap();
    assert_eq!((reply["id"].as_str(), reply["error"]["code"].as_i64(), by), (Some("a"), Some(-32601), Author::porchr()));
    let seen: Vec<_> = t.events().into_iter().filter_map(|e| if let EventBody::AgentOutput(o) = e { Some(o) } else { None }).collect();
    assert_eq!(seen.iter().map(|o| o.source.as_str()).collect::<Vec<_>>(), ["_x/servers", "stdout", "response", "terminal/create"]);
    assert!(!seen[0].raw.to_string().contains("s3cret") && seen[0].raw.to_string().contains("masked by porchr"));
    assert!(!t.rec.raw.lock().unwrap().iter().any(|l| l.contains("s3cret")));
}

/// 그림을 받지 않는 에이전트에는 보내지 않고 그 턴을 까닭과 함께 끝낸다
#[test]
fn images_need_an_agent_that_takes_them() {
    let mut t = T::ready();
    let image = PromptImage { data: "aa".into(), mime_type: "image/png".into(), name: None };
    t.conn.command(Command::Prompt { text: "봐".into(), images: vec![image], by: me() });
    assert!(t.sent().is_none());
    let ends = t.ends();
    assert!(ends[0].is_error && ends[0].errors.is_some());
}

/// 우리가 보내는 요청이 ACP의 모양인가 (공식 스키마로 읽어 본다)
#[test]
fn our_requests_parse_as_acp_v1() {
    use agent_client_protocol_schema::v1 as acp;
    let mcp = json!([{"name": "porchr", "command": "/bin/porchr", "args": ["mcp"], "env": []}]);
    let mut t = T::new(Open { mcp_servers: mcp, permission_mode: Some("manual".into()), model: Some("small".into()), ..open() });
    let (id, p) = t.expect("initialize");
    serde_json::from_value::<acp::InitializeRequest>(p).unwrap();
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1, "agentCapabilities": {}}}));
    let p = t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": options("big", "high"), "modes": serde_json::from_str::<Value>(MODES).unwrap()}));
    let new: acp::NewSessionRequest = serde_json::from_value(p).unwrap();
    assert_eq!(new.mcp_servers.len(), 1);
    serde_json::from_value::<acp::SetSessionModeRequest>(t.answer("session/set_mode", json!({}))).unwrap();
    let set: acp::SetSessionConfigOptionRequest = serde_json::from_value(t.answer("session/set_config_option", json!({}))).unwrap();
    assert_eq!(serde_json::to_value(set).unwrap()["value"], "small");
    t.prompt("하나");
    serde_json::from_value::<acp::PromptRequest>(t.expect("session/prompt").1).unwrap();
}
