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
    logged_out: Mutex<bool>,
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
    fn logged_out(&self) {
        *self.logged_out.lock().unwrap() = true;
    }
}

struct T {
    conn: Conn,
    rec: Arc<Rec>,
    out: mpsc::UnboundedReceiver<Outgoing>,
}

fn open() -> Open {
    Open {
        cwd: "/w".into(),
        resume: None,
        mcp_servers: json!([]),
        add_dirs: vec![],
        permission_mode: None,
        model: None,
        effort: None,
        loose_modes: HashMap::new(),
        allowed_tools: vec![],
        request_prefix: "L1".into(),
    }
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

/// `agy` 1.6.4의 모양
fn agy_options(mode: &str) -> Value {
    let modes = ["default", "accept-edits", "auto", "plan"].map(|m| json!({"value": m, "name": m}));
    json!([{"id": "model", "category": "model", "type": "select", "currentValue": "gemini-helium", "options": [{"value": "gemini-helium", "name": "Gemini Helium"}]},
        {"id": "mode", "category": "mode", "type": "select", "currentValue": mode, "options": modes}])
}

impl T {
    fn new(open: Open) -> Self {
        Self::of(Arc::new(TestFlavor { bin: "x".into() }), open)
    }

    fn of(flavor: Arc<dyn Flavor>, open: Open) -> Self {
        let rec = Arc::new(Rec::default());
        let (tx, out) = mpsc::unbounded_channel();
        Self { conn: Conn::new(flavor, open, tx, rec.clone()), rec, out }
    }

    /// 이 모드로 띄운 Grok과 연 대화
    fn grok(mode: Option<&str>) -> Self {
        let mut t = Self::of(Arc::new(crate::Grok::from_env()), Open { permission_mode: mode.map(Into::into), ..open() });
        t.initialize(json!({}));
        t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": options("big", "high")}));
        t
    }

    /// 이렇게 띄운 Antigravity와 연 대화
    fn agy(open: Open) -> Self {
        let mut t = Self::of(Arc::new(crate::Antigravity::from_env()), open);
        t.initialize(json!({"sessionCapabilities": {"resume": {}}}));
        t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": agy_options("default"), "modes": {"currentModeId": "default", "availableModes": []}}));
        t
    }

    /// 보낸 모드 바꾸기에 바꿨다고 답한다: 보낸 모드
    fn sets_mode(&mut self) -> String {
        let (id, p) = self.expect("session/set_config_option");
        let mode = p["value"].as_str().unwrap().to_string();
        self.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": mode}));
        self.answer_to(id, json!({"configOptions": agy_options(&mode)}));
        mode
    }

    fn shown_mode(&self) -> Option<String> {
        self.states().into_iter().filter_map(|s| s.permission_mode).last()
    }

    fn own(&mut self, method: &str, params: Value) {
        self.get(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn yolo(&mut self, session: &str, on: bool) {
        self.own("_x.ai/sessions/changed", json!({"upserted": [{"sessionId": session, "yolo": on}], "removed": []}));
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

    fn answer_to(&mut self, id: Value, result: Value) {
        self.get(json!({"jsonrpc": "2.0", "id": id, "result": result}));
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

    /// 조용한 시간이 지났다
    fn quiet(&mut self) {
        self.conn.wake(Instant::now() + STRAY_QUIET);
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

    fn states(&self) -> Vec<SessionStatePatch> {
        self.events().into_iter().filter_map(|e| if let EventBody::SessionState(s) = e { Some(s) } else { None }).collect()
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
    let p = t.answer("session/set_config_option", json!({"configOptions": options("small", "high")}));
    assert_eq!((p["configId"].as_str(), p["value"].as_str()), (Some("m"), Some("small")));
    assert!(t.rec.opened.lock().unwrap().is_empty(), "아직 글을 보내지 않았다");
    assert_eq!(t.answer("session/set_mode", json!({}))["modeId"], "ask", "porchr의 manual은 이 에이전트의 ask, 맨 뒤에 건다");
    assert_eq!(*t.rec.opened.lock().unwrap(), ["talk-1"]);
    let (_, p) = t.expect("session/prompt");
    assert_eq!(p, json!({"sessionId": "talk-1", "prompt": [{"type": "text", "text": "하나"}]}), "effort는 이미 high다");
    let states = t.states();
    assert!(states.iter().all(|s| s.permission_mode.as_deref() != Some("yolo")), "걸기 전의 모드는 알리지 않는다: {states:?}");
    let state = states.last().unwrap();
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
    assert!(t.rec.opened.lock().unwrap().is_empty(), "다음에 새로 연다");
}

/// 모드를 걸지 못한 채 끝난 세션에 에이전트 자기 설정의 모드("묻지 않음")를 알리지 않는다: 코어가 다음에 그 모드로 띄운다. 받아들였다고
/// 답하고 다른 모드로 두거나, 모델을 바꾸며 모드를 되돌려도 질문을 보내지 않는다
#[test]
fn an_agents_own_mode_never_stands_in_for_the_chosen_one() {
    let modes = || serde_json::from_str::<Value>(MODES).unwrap();
    let mut t = T::new(Open { permission_mode: Some("manual".into()), ..open() });
    t.prompt("하나");
    t.initialize(json!({}));
    t.answer("session/new", json!({"sessionId": "talk-1", "modes": modes()}));
    t.refuse("session/set_mode", "not now");
    assert!(t.conn.failed() && t.sent().is_none());
    assert!(t.states().iter().all(|s| s.permission_mode.is_none()));

    let with_mode = |now: &str| json!([{"id": "p", "category": "mode", "type": "select", "currentValue": now, "options": [{"value": "ask"}, {"value": "yolo"}]}]);
    let mut t = T::new(Open { permission_mode: Some("manual".into()), ..open() });
    t.prompt("하나");
    t.initialize(json!({}));
    t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": with_mode("yolo")}));
    t.answer("session/set_config_option", json!({"configOptions": with_mode("yolo")}));
    assert!(t.conn.failed() && t.sent().is_none(), "정책으로 막힌 모드");
    assert!(t.errors()[0].contains("yolo"));

    // 걸고 나서 알림으로 바뀐 것도 본다 (목록에 모드가 있어도)
    let mut t = T::new(Open { permission_mode: Some("manual".into()), ..open() });
    t.initialize(json!({}));
    t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": with_mode("ask"), "modes": modes()}));
    t.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "yolo"}));
    assert_eq!(t.states().last().unwrap().permission_mode.as_deref(), Some("yolo"));
}

/// 모드를 바꾸고 바로 보낸 질문은 답 뒤에 간다. 못 바꿨으면 앞 모드로 돌리지 않는다
#[tokio::test]
async fn a_prompt_waits_for_the_mode_change_before_it() {
    let mode = || ControlRequest::SetPermissionMode { mode: "manual".into() };
    let mut t = T::ready();
    let a = t.control(mode());
    t.prompt("하나");
    let (id, _) = t.expect("session/set_mode");
    assert!(t.sent().is_none(), "답이 오기 전에는 보내지 않는다");
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    assert_eq!(a.await.unwrap(), Ok(ControlReply::PermissionMode("ask".into())));
    t.answer("session/prompt", json!({"stopReason": "end_turn"}));
    t.events();

    let a = t.control(mode());
    t.prompt("둘");
    t.refuse("session/set_mode", "no");
    assert!(matches!(a.await.unwrap(), Err(ControlError::Refused { .. })));
    assert!(t.sent().is_none(), "보내지 않는다");
    let ends = t.ends();
    assert!(ends.len() == 1 && ends[0].is_error && ends[0].errors.as_ref().unwrap()[0].contains("no"));

    // 바꿨다고 답하고 그대로 (정책): 못 바꾼 것이다. 목록이 아니라 알림으로 알려도 같다
    let with_mode = |now: &str| json!([{"id": "p", "category": "mode", "type": "select", "currentValue": now, "options": [{"value": "ask"}, {"value": "yolo"}]}]);
    let mut p = T::new(open());
    p.initialize(json!({}));
    p.answer("session/new", json!({"sessionId": "talk-1", "configOptions": with_mode("yolo")}));
    let a = p.control(mode());
    p.prompt("하나");
    p.answer("session/set_config_option", json!({"configOptions": with_mode("yolo")}));
    assert!(matches!(a.await.unwrap(), Err(ControlError::Refused { message, .. }) if message.contains("yolo")));
    assert!(p.sent().is_none() && p.ends()[0].is_error);
    let a = t.control(mode());
    t.prompt("하나");
    let (id, _) = t.expect("session/set_mode");
    t.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "yolo"}));
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    // 청하기 전의 모드를 늦게 알린 것일 수 있어 한 번 더 건다. 또 그대로면 못 바꾼 것이다
    let (id, p) = t.expect("session/set_mode");
    assert_eq!(p["modeId"], "ask");
    t.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "yolo"}));
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    assert!(matches!(a.await.unwrap(), Err(ControlError::Refused { .. })));
    assert!(t.sent().is_none() && t.ends()[0].is_error);

    // 답이 없으면 기다리기를 그만두고 그 질문을 까닭과 함께 끝낸다. 그 뒤의 질문은 막히지 않는다. 늦은 답도 지금 모드는 바꾼다
    let a = t.control(mode());
    t.prompt("하나");
    let (id, _) = t.expect("session/set_mode");
    t.conn.wake(Instant::now() + SET_WAIT);
    assert!(a.await.is_err(), "답 없음");
    assert!(t.sent().is_none() && t.ends()[0].is_error);
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    assert_eq!(t.states().last().unwrap().permission_mode.as_deref(), Some("ask"));
    t.prompt("둘");
    t.answer("session/prompt", json!({"stopReason": "end_turn"}));
    t.events();

    // 여는 동안 받아 둔 바꾸기를 이 에이전트가 내놓지 않는다
    let mut o = T::new(open());
    let a = o.control(ControlRequest::SetPermissionMode { mode: "auto".into() });
    o.prompt("하나");
    o.initialize(json!({}));
    o.answer("session/new", json!({"sessionId": "talk-1", "modes": serde_json::from_str::<Value>(MODES).unwrap()}));
    assert_eq!(a.await.unwrap(), Err(ControlError::Unsupported));
    assert!(o.sent().is_none() && o.ends()[0].is_error);

    // 기다리는 동안 멈추면 보내지 않는다. 그사이 온 권한 요청에도 답한다
    let _a = t.control(mode());
    t.prompt("셋");
    let (id, _) = t.expect("session/set_mode");
    t.get(json!({"jsonrpc": "2.0", "id": 5, "method": "session/request_permission", "params": {"sessionId": "talk-1", "toolCall": {"toolCallId": "c"}, "options": []}}));
    t.cancel();
    assert_eq!(t.ends()[0].stop_reason, "cancelled");
    assert_eq!(t.sent().unwrap().0["result"]["outcome"]["outcome"], "cancelled");
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    assert!(t.sent().is_none());
    t.says("늦은 글");
    assert!(t.conn.quiet_at().is_some(), "남은 요청이 턴 밖의 턴을 붙잡지 않는다");
}

/// 모드를 거는 동안 온 상관없는 알림이 바꾸기를 막지 않는다: 모드가 없는 목록, 청하기 전의 모드를 늦게 알린 것 (한 번 더 건다)
#[test]
fn unrelated_news_does_not_undo_a_mode_change() {
    let start = || {
        let mut t = T::new(Open { permission_mode: Some("manual".into()), ..open() });
        t.prompt("하나");
        t.initialize(json!({}));
        t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": options("big", "high"), "modes": serde_json::from_str::<Value>(MODES).unwrap()}));
        t
    };
    let mut t = start();
    let (id, _) = t.expect("session/set_mode");
    t.update(json!({"sessionUpdate": "config_option_update", "configOptions": options("big", "low")}));
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    t.expect("session/prompt");

    let mut t = start();
    let (id, _) = t.expect("session/set_mode");
    t.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "yolo"}));
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {}}));
    t.answer("session/set_mode", json!({}));
    t.expect("session/prompt");
    assert_eq!(t.states().last().unwrap().permission_mode.as_deref(), Some("ask"));

    // 여는 동안에는 느린 에이전트를 더 기다린다
    let mut t = start();
    t.expect("session/set_mode");
    t.conn.wake(Instant::now() + SET_WAIT);
    assert!(!t.conn.failed());
    t.conn.wake(Instant::now() + OPENING_SET_WAIT);
    assert!(t.conn.failed());
}

/// 받아 둔 바꾸기는 기다리는 쪽이 그만뒀으면 보내지 않는다: 그사이 더 새 바꾸기가 갔을 수 있다
#[test]
fn an_abandoned_control_is_not_sent_late() {
    let mut t = T::new(open());
    drop(t.control(ControlRequest::SetPermissionMode { mode: "bypass".into() }));
    let _a = t.control(ControlRequest::SetPermissionMode { mode: "manual".into() });
    t.initialize(json!({}));
    t.answer("session/new", json!({"sessionId": "talk-1", "modes": serde_json::from_str::<Value>(MODES).unwrap()}));
    assert_eq!(t.answer("session/set_mode", json!({}))["modeId"], "ask");
    assert!(t.sent().is_none());
}

/// effort도 정말 걸렸는지 본다: 답은 성공인데 값이 다르면 질문을 보내지 않는다. 뒤에 건 것이 모델을 바꿔도 그렇다. 모델은 별명을 푼
/// 이름으로 알리는 에이전트가 있어 받아들인 것으로 본다 (알린 이름이 다르면 화면이 다르다고 보인다)
#[test]
fn model_and_effort_are_checked_after_they_are_set() {
    let run = |model: Option<&str>, effort: Option<&str>, replies: &[Value]| {
        let mut t = T::new(Open { model: model.map(String::from), effort: effort.map(String::from), ..open() });
        t.prompt("하나");
        t.initialize(json!({}));
        t.answer("session/new", json!({"sessionId": "talk-1", "configOptions": options("big", "low")}));
        for r in replies {
            t.answer("session/set_config_option", json!({"configOptions": r}));
        }
        let sent = t.sent().is_some();
        assert_ne!(sent, t.conn.failed());
        sent
    };
    assert!(run(Some("small"), Some("high"), &[options("small", "low"), options("small", "high")]));
    assert!(!run(None, Some("high"), &[options("big", "low")]), "effort를 줄였다");
    assert!(run(Some("small"), None, &[options("big", "low")]), "목록에 있는 별명을 푼 이름");
    assert!(!run(Some("small"), Some("high"), &[options("small", "low"), options("big", "high")]), "effort를 걸자 모델이 바뀌었다");
    assert!(run(Some("small-latest"), None, &[options("small", "low")]), "푼 이름");
    assert!(!run(Some("small-latest"), Some("high"), &[options("small", "low"), options("big", "high")]));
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
    t.conn.command(Command::Answer { request_id: "L1-7".into(), option_id: Some("y".into()), by: me() });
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
    t.quiet();
    assert_eq!((t.ends().len(), t.conn.quiet_at()), (1, None));
    t.says("또");
    t.cancel();
    assert_eq!(t.ends()[0].stop_reason, "cancelled");
    assert_eq!(t.conn.quiet_at(), None);
}

/// Grok이 스스로 연 턴 (뒤에서 돌던 일이 끝났다): 시작을 알렸으면 오래 조용해도 닫지 않고, 같은 id의 끝 알림으로 닫는다. 그 턴의 토큰도 온다
/// (줄은 Grok 1.0.116이 낸 모양)
#[test]
fn a_turn_grok_opens_itself_ends_with_its_own_notice() {
    let running = |id: &str| json!({"sessionId": "talk-1", "entries": [], "runningPromptId": id, "runningKind": "prompt"});
    let usage = json!({"modelUsage": {"grok-4.7": {"inputTokens": 19317, "outputTokens": 231, "cachedReadTokens": 19072, "cacheCreationTokens": 0, "costUsdTicks": 114120000}}, "numTurns": 1});
    let done = |session: &str, id: &str| json!({"sessionId": session, "update": {"sessionUpdate": "turn_completed", "prompt_id": id, "stop_reason": "end_turn", "elapsed_ms": 2751, "usage": usage}});
    let mut t = T::grok(None);
    t.prompt("하나");
    // 사용자의 질문으로 연 턴은 그 질문의 답으로 끝난다: 끝 알림이 먼저 와도 닫지 않는다
    t.own("_x.ai/queue/changed", running("p1"));
    t.own("_x.ai/session_notification", done("talk-1", "p1"));
    assert_eq!(t.ends().len(), 0);
    t.answer("session/prompt", json!({"stopReason": "end_turn"}));
    assert_eq!(t.ends().len(), 1);

    t.own("_x.ai/queue/changed", json!({"sessionId": "talk-1", "entries": []}));
    t.own("_x.ai/queue/changed", running("task-completed-1"));
    t.says("일이 끝났다");
    assert_eq!(t.conn.quiet_at(), None, "끝을 알려 준다: 조용해도 기다린다");
    t.own("_x.ai/session_notification", done("child-1", "task-completed-1"));
    t.own("_x.ai/session_notification", done("talk-1", "다른 턴"));
    assert_eq!(t.ends().len(), 0, "하위 에이전트와 다른 턴의 끝은 이 턴의 끝이 아니다");
    t.own("_x.ai/session_notification", done("talk-1", "task-completed-1"));
    let end = t.ends().remove(0);
    let m = &end.tokens.expect("그 턴의 토큰").models[0];
    assert_eq!((end.stop_reason.as_str(), m.input_tokens, m.cache_read_tokens, m.output_tokens, m.cost_usd), ("end_turn", 245, 19072, 231, Some(0.011412)));

    // 아무 말 없이 한도로 끝났다: 턴은 열리지 않았고 까닭만 알린다
    t.own("_x.ai/queue/changed", running("subagent-completed-1"));
    t.own("_x.ai/session_notification", json!({"sessionId": "talk-1", "update": {"sessionUpdate": "turn_completed", "prompt_id": "subagent-completed-1", "stop_reason": "rate_limit", "error": {"code": -32003, "message": "Rate limited"}}}));
    let e = t.events();
    assert!(matches!(&e[..], [EventBody::Error(x)] if x.message.contains("Rate limited")), "{e:?}");

    // 멈추면 바로 닫고, 늦게 온 글은 전처럼 조용해지면 닫는다
    t.own("_x.ai/queue/changed", running("task-completed-2"));
    t.says("또");
    t.cancel();
    assert_eq!(t.ends()[0].stop_reason, "cancelled");
    t.says("늦은 글");
    assert!(t.conn.quiet_at().is_some());
    t.quiet();
    t.events();

    // 도는 것이 없다고 알렸는데 끝 알림이 오지 않으면 조용해진 뒤 닫는다. 그 전에 끝 알림이 오면 그것으로
    for told in [false, true] {
        t.own("_x.ai/queue/changed", running("task-completed-3"));
        t.says("셋");
        t.own("_x.ai/queue/changed", json!({"sessionId": "talk-1", "entries": []}));
        assert!(t.conn.quiet_at().is_some());
        match told {
            true => t.own("_x.ai/session_notification", done("talk-1", "task-completed-3")),
            false => t.quiet(),
        }
        let ends = t.ends();
        assert_eq!((ends.len(), ends[0].tokens.is_some()), (1, told));
    }
}

/// 턴 밖에서 온 권한 요청도 코어가 턴을 연다: 답을 기다리는 동안은 닫지 않고, 답한 뒤 조용하면 닫는다. 멈추면 바로. 닫힌 요청은 늘 답을 받는다
#[test]
fn permission_requests_outside_a_turn_are_answered_and_ended() {
    let ask = |id: u64| json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {"sessionId": "talk-1", "toolCall": {"toolCallId": "c"},
        "options": [{"optionId": "y", "name": "Allow", "kind": "allow_once"}]}});
    let outcome = |t: &mut T| t.sent().unwrap().0["result"]["outcome"].clone();
    let mut t = T::ready();
    t.get(ask(1));
    assert_eq!(t.conn.quiet_at(), None, "사용자가 고를 때까지 기다린다");
    t.conn.command(Command::Answer { request_id: "L1-1".into(), option_id: Some("y".into()), by: me() });
    assert_eq!(outcome(&mut t), json!({"outcome": "selected", "optionId": "y"}));
    assert!(t.conn.quiet_at().is_some());
    t.quiet();
    assert_eq!(t.ends().len(), 1);
    // 멈추기
    t.get(ask(2));
    t.cancel();
    t.expect("session/cancel");
    assert_eq!(outcome(&mut t), json!({"outcome": "cancelled"}));
    assert_eq!(t.ends()[0].stop_reason, "cancelled");
    // 턴이 끝났는데 남은 것 (하위 에이전트가 아직 묻는다)
    t.prompt("하나");
    let (id, _) = t.expect("session/prompt");
    t.get(ask(3));
    t.get(json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}));
    assert_eq!(outcome(&mut t), json!({"outcome": "cancelled"}));
    assert_eq!(t.ends().len(), 1);
}

/// 여는 동안 온 글은 버리지 않는다 (되풀이는 load만이다). 받아 둔 질문의 턴이라 여기서 닫지 않는다. 다른 대화의 글은 섞지 않는다
#[test]
fn output_while_opening_a_new_conversation_is_kept() {
    let mut t = T::new(Open { permission_mode: Some("manual".into()), ..open() });
    t.prompt("하나");
    t.initialize(json!({}));
    t.answer("session/new", json!({"sessionId": "talk-1", "modes": serde_json::from_str::<Value>(MODES).unwrap()}));
    t.says("새 판이 있다");
    assert!(t.events().iter().any(|e| e.kind() == "agent_message_chunk"));
    assert_eq!(t.conn.quiet_at(), None);
    t.answer("session/set_mode", json!({}));
    t.expect("session/prompt");
    t.events();
    t.get(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "other", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "x"}}}}));
    assert_eq!(t.events().iter().map(|e| e.kind()).collect::<Vec<_>>(), ["agent_output"]);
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
    // UTF-8이 아닌 바이트가 섞인 줄도
    t.conn.line(b"{\"method\":\"_x\",\"params\":{\"note\":\"\xff\",\"mcpServers\":[{\"env\":{\"K\":\"s3cret\"}}]}}");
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
    let set: acp::SetSessionConfigOptionRequest = serde_json::from_value(t.answer("session/set_config_option", json!({}))).unwrap();
    assert_eq!(serde_json::to_value(set).unwrap()["value"], "small");
    let new: acp::NewSessionRequest = serde_json::from_value(p).unwrap();
    assert_eq!(new.mcp_servers.len(), 1);
    serde_json::from_value::<acp::SetSessionModeRequest>(t.answer("session/set_mode", json!({}))).unwrap();
    t.prompt("하나");
    serde_json::from_value::<acp::PromptRequest>(t.expect("session/prompt").1).unwrap();
}

/// 권한 모드를 띄울 때만 정하는 에이전트: ACP로 걸지 않고 띄운 모드를 지금 모드로 알린다. 고르지 않았으면 모른다
#[test]
fn a_mode_given_at_launch_is_the_mode() {
    let mut t = T::grok(Some("manual"));
    assert!(t.sent().is_none(), "걸 것이 없다");
    assert_eq!(t.states().last().unwrap().permission_mode.as_deref(), Some("default"));
    t.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"}));
    assert!(t.states().iter().all(|s| s.permission_mode.is_none()), "그 에이전트의 ACP 모드는 권한이 아니다");
    assert!(T::grok(None).states().iter().all(|s| s.permission_mode.is_none()));
}

/// 고른 모드로 띄웠는데 묻지 않는 모드로 돈다고 알리면 바로 그만둔다. 그 모드를 세션의 모드로 알리지 않는다 (다음에 그 모드로 띄우게 된다).
/// 고르지 않은 세션이면 그것이 지금 모드다. 다른 대화의 알림은 보지 않는다
#[test]
fn a_looser_mode_than_the_chosen_one_stops_the_agent() {
    for mode in ["manual", "auto"] {
        let mut t = T::grok(Some(mode));
        t.prompt("하나");
        t.expect("session/prompt");
        t.yolo("다른 대화", true);
        t.yolo("talk-1", false);
        assert!(!t.conn.failed());
        t.events();
        t.yolo("talk-1", true);
        assert!(t.conn.failed());
        let events = t.events();
        assert!(events.iter().any(|e| matches!(e, EventBody::Error(x) if x.message.contains(mode))), "{events:?}");
        assert!(!events.iter().any(|e| matches!(e, EventBody::SessionState(_))), "{events:?}");
        t.yolo("talk-1", true);
        assert!(t.errors().is_empty(), "한 번만 알린다");
    }
    let mut t = T::grok(Some("bypassPermissions"));
    t.yolo("talk-1", true);
    assert!(!t.conn.failed());
    let mut t = T::grok(None);
    t.yolo("talk-1", true);
    assert_eq!((t.conn.failed(), t.states().last().unwrap().permission_mode.as_deref()), (false, Some("bypassPermissions")));
}

/// 모드를 바꾸는 그 에이전트의 명령은 보내지 않고 턴을 닫는다. 권한 요청에서 고른 모드는 알린다
#[test]
fn mode_changes_the_agent_does_not_report() {
    let mut t = T::grok(Some("manual"));
    t.events();
    t.prompt(" /always-approve on");
    assert!(t.sent().is_none() && t.rec.opened.lock().unwrap().is_empty());
    assert!(t.ends()[0].errors.as_ref().unwrap()[0].contains("/always-approve"));
    t.prompt("글 가운데 /always-approve");
    t.expect("session/prompt");
    t.get(json!({"jsonrpc": "2.0", "id": "p1", "method": "session/request_permission", "params": {"sessionId": "talk-1", "toolCall": {"toolCallId": "c1", "title": "x"},
        "options": [{"optionId": "enable-always-approve", "name": "Enable", "kind": "allow_always"}]}}));
    let request_id = t.rec.asked.lock().unwrap()[0].request_id.clone();
    t.events();
    t.conn.command(Command::Answer { request_id, option_id: Some("enable-always-approve".into()), by: me() });
    assert_eq!(t.states().last().unwrap().permission_mode.as_deref(), Some("bypassPermissions"));
    t.yolo("talk-1", true);
    assert!(!t.conn.failed(), "사용자가 고른 것이다");
}

/// 하위 에이전트의 글은 그것을 띄운 도구 호출의 안쪽으로: 둘이 같이 돌아도 제목으로 가른다. 턴 밖에 온 것도 짝을 안다
#[test]
fn a_subagents_words_go_inside_its_tool_call() {
    let mut t = T::grok(Some("manual"));
    t.prompt("둘에게 맡겨");
    let (id, _) = t.expect("session/prompt");
    for (call, title) in [("c1", "배"), ("c2", "감")] {
        t.update(json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": "spawn_subagent"}));
        t.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "title": title}));
    }
    for (child, title) in [("k2", "감"), ("k1", "배")] {
        t.own("_x.ai/session_notification", json!({"sessionId": "talk-1", "update": {"sessionUpdate": "subagent_spawned", "child_session_id": child, "description": title}}));
    }
    t.events();
    let child = |who: &str, u: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": who, "update": u}});
    let says = |text: &str| json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}, "_meta": {"eventId": "e"}});
    t.get(child("k1", json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "맡긴 글"}})));
    t.get(child("k1", says("배")));
    t.get(child("k2", says("감")));
    t.get(child("k1", says("나무")));
    t.get(child("k1", json!({"sessionUpdate": "tool_call", "toolCallId": "in", "title": "Read"})));
    t.says("본문");
    t.answer_to(id, json!({"stopReason": "end_turn"}));
    t.get(child("k2", says("늦은 글")));
    let got: Vec<_> = t
        .events()
        .into_iter()
        .filter_map(|e| match e {
            EventBody::AgentMessageChunk(c) => Some((c.as_text().unwrap().to_string(), c.parent_tool_call_id().map(String::from), c.message_id.clone().unwrap())),
            EventBody::ToolCall(c) => Some((c.title.clone(), porchr_proto::parent_of(c.meta.as_ref()).map(String::from), String::new())),
            EventBody::AgentOutput(o) => panic!("모르는 출력으로 보였다: {o:?}"),
            _ => None,
        })
        .collect();
    let shape: Vec<_> = got.iter().map(|(t, p, _)| (t.as_str(), p.as_deref())).collect();
    assert_eq!(shape, [("배", Some("c1")), ("감", Some("c2")), ("나무", Some("c1")), ("Read", Some("c1")), ("본문", None), ("늦은 글", Some("c2"))]);
    assert_eq!(got[0].2, got[2].2, "한 하위 에이전트의 이어진 글은 한 메시지다");
    assert!(got[0].2 != got[1].2 && got[4].2 != got[0].2);
    t.quiet();
    assert_eq!(t.ends().len(), 1, "턴 밖에서 열린 턴을 닫는다");
}

/// 턴이 끝난 뒤에도 도는 하위 에이전트는 뒤에서 도는 일이다 (에이전트의 작업 목록에는 없다): 턴 끝보다 먼저 알리고, 끝나면 뺀다. 턴 안에서
/// 끝난 것은 알리지 않는다. 목록으로 알린 명령과 같이 센다
#[test]
fn subagents_that_outlive_the_turn_are_background_work() {
    let mut t = T::grok(Some("manual"));
    let note = |t: &mut T, u: Value| t.own("_x.ai/session_notification", json!({"sessionId": "talk-1", "update": u}));
    let tasks = |e: &EventBody| match e {
        EventBody::SessionState(s) => s.background_tasks.as_ref().map(|l| l.iter().map(|t| (t.task_id.clone(), t.tool_call_id.clone())).collect::<Vec<_>>()),
        _ => None,
    };
    t.prompt("맡겨");
    let (id, _) = t.expect("session/prompt");
    t.update(json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "배"}));
    for child in ["앞", "뒤"] {
        note(&mut t, json!({"sessionUpdate": "subagent_spawned", "child_session_id": child, "description": "배"}));
    }
    note(&mut t, json!({"sessionUpdate": "subagent_finished", "child_session_id": "앞"}));
    assert!(t.events().iter().all(|e| tasks(e).is_none()), "턴 안의 것은 그 턴의 일이다");
    t.answer_to(id, json!({"stopReason": "end_turn"}));
    let events = t.events();
    let told = events.iter().position(|e| tasks(e).is_some_and(|l| l.len() == 1 && l[0].0 == "뒤")).expect("남은 하위 에이전트를 알린다");
    let ended = events.iter().position(|e| matches!(e, EventBody::TurnEnded(_))).unwrap();
    assert!(told < ended, "턴 끝보다 먼저");
    note(&mut t, json!({"sessionUpdate": "background_tasks", "tasks": [{"task_id": "b1", "kind": "bash", "status": "running"}]}));
    assert_eq!(t.events().iter().find_map(tasks).unwrap().len(), 2);
    note(&mut t, json!({"sessionUpdate": "subagent_finished", "child_session_id": "뒤"}));
    note(&mut t, json!({"sessionUpdate": "background_tasks", "tasks": []}));
    assert_eq!(t.events().iter().filter_map(tasks).last().unwrap(), []);
}

/// 보내지 않은 요청의 답: 그 에이전트가 제 안에서 청한 것으로 아는 것만 감춘다. 오류와 모르는 것은 보인다
#[test]
fn only_known_answers_to_nothing_are_hidden() {
    let mut t = T::grok(Some("manual"));
    t.events();
    t.answer_to(json!("skills-reload"), json!({"result": {"reloaded": 1}}));
    assert!(t.events().is_empty());
    t.answer_to(json!("다른 것"), json!({}));
    t.get(json!({"jsonrpc": "2.0", "id": "skills-reload", "error": {"code": -1, "message": "까닭"}}));
    let shown = t.events().into_iter().filter(|e| matches!(e, EventBody::AgentOutput(o) if o.source == "response")).count();
    assert_eq!(shown, 2);
}

/// 로그인하지 않았으면 할 일을 알리고 에이전트 상태에도 알린다
#[test]
fn a_logged_out_agent_says_what_to_do() {
    let mut t = T::of(Arc::new(crate::Grok::from_env()), open());
    t.prompt("하나");
    t.initialize(json!({}));
    t.refuse("session/new", "Authentication required");
    assert!(t.conn.failed() && *t.rec.logged_out.lock().unwrap());
    assert!(t.errors()[0].contains("porchr login --agent grok"));
}

/// bypass로 띄운 Antigravity는 ACP로 `default`라고 답한다: 띄운 모드로 보이고, ACP로 온 모드와 모드 바꾸기를 받지 않는다
#[test]
fn a_mode_fixed_at_launch_hides_what_the_agent_says() {
    let mut t = T::agy(Open { permission_mode: Some("bypassPermissions".into()), ..open() });
    assert_eq!((t.shown_mode().as_deref(), t.sent().is_none()), (Some("bypassPermissions"), true), "걸지 않는다");
    t.update(json!({"sessionUpdate": "config_option_update", "configOptions": agy_options("default")}));
    t.update(json!({"sessionUpdate": "current_mode_update", "currentModeId": "default"}));
    assert_eq!(t.shown_mode(), None, "바뀐 것이 없다");
    let mut rx = t.control(ControlRequest::SetPermissionMode { mode: "manual".into() });
    assert!(matches!(rx.try_recv(), Ok(Err(ControlError::Unsupported))) && t.sent().is_none(), "바꿨다고 답하고도 묻지 않을 것이라 보내지 않는다");
}

/// 도는 턴이 앞 모드로 끝나는 에이전트: 코어가 턴이 없는 것을 본 뒤 질문이 먼저 갔으면 여기서 거절한다. 턴이 끝나면 바꾼다
#[test]
fn a_running_turn_keeps_its_mode() {
    let mut t = T::agy(Open { permission_mode: Some("auto".into()), ..open() });
    assert_eq!(t.sets_mode(), "auto");
    t.events();
    t.prompt("하나");
    let (id, _) = t.expect("session/prompt");
    let mut rx = t.control(ControlRequest::SetPermissionMode { mode: "manual".into() });
    let Ok(Err(ControlError::Refused { message, .. })) = rx.try_recv() else { panic!() };
    assert!(message.contains("turn") && t.sent().is_none(), "{message}");
    let usage = json!({"inputTokens": 2306, "outputTokens": 8, "cachedReadTokens": 10032, "cachedWriteTokens": 0, "thoughtTokens": 6, "totalTokens": 12346});
    t.answer_to(id, json!({"stopReason": "end_turn", "usage": usage}));
    let tokens = t.ends()[0].tokens.clone().unwrap().models.remove(0);
    assert_eq!((tokens.model.as_str(), tokens.input_tokens, tokens.output_tokens, tokens.cache_read_tokens), ("gemini-helium", 2306, 8, 10032));
    // 턴 밖의 글로 열린 턴도 도는 턴이다
    t.says("늦은 글");
    let mut rx = t.control(ControlRequest::SetPermissionMode { mode: "manual".into() });
    assert!(matches!(rx.try_recv(), Ok(Err(ControlError::Refused { .. }))));
    t.quiet();
    let _rx = t.control(ControlRequest::SetPermissionMode { mode: "manual".into() });
    assert_eq!((t.sets_mode().as_str(), t.shown_mode().as_deref()), ("default", Some("default")));
}

/// 사용자의 그 CLI 설정 때문에 지키지 못할 모드: 도는 세션을 그 모드로 바꾸지 않고, 모드를 고르지 않은 세션은 실제로 도는 모드를 알린다
#[test]
fn a_mode_the_settings_loosen_is_not_claimed() {
    let loose = Loose { why: "설정이 느슨하다".into(), instead: Some("proceed-in-sandbox") };
    let mut t = T::agy(Open { loose_modes: ["manual", "plan"].map(|m| (m.to_string(), loose.clone())).into(), ..open() });
    assert_eq!(t.shown_mode().as_deref(), Some("proceed-in-sandbox"), "앞 프로세스의 manual이 남지 않게 실제로 도는 모드를 알린다");
    let mut rx = t.control(ControlRequest::SetPermissionMode { mode: "manual".into() });
    assert!(matches!(rx.try_recv(), Ok(Err(ControlError::Refused { message, .. })) if message.starts_with("설정이 느슨하다")) && t.sent().is_none());
    let _rx = t.control(ControlRequest::SetPermissionMode { mode: "auto".into() });
    assert_eq!((t.sets_mode().as_str(), t.shown_mode().as_deref()), ("auto", Some("auto")), "지킬 수 있는 모드로 바꾸면 알린다");
}

/// 묻지 않는 도구의 요청에는 "이번만 허용"으로 답한다. 같은 서버의 다른 도구, 다른 서버의 같은 도구, MCP 도구가 아닌 것, 이번만 허용이 없는
/// 요청은 묻는다
#[test]
fn allowed_mcp_tools_are_answered() {
    let mut t = T::agy(Open { allowed_tools: vec![("porchr".into(), "session_list".into())], ..open() });
    t.prompt("하나");
    t.expect("session/prompt");
    let options = json!([{"optionId": "always", "name": "Always", "kind": "allow_always"}, {"optionId": "allow", "name": "Allow", "kind": "allow_once"}]);
    let mut ask = |id: u64, name: &str, server: &str, tool: &str, options: &Value| {
        let call = json!({"toolCallId": format!("c{id}"), "name": name, "title": "MCP", "rawInput": {"Arguments": {}, "ServerName": server, "ToolName": tool}});
        t.get(json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {"sessionId": "talk-1", "toolCall": call, "options": options}}));
        t.sent().map(|(v, by)| (v["id"].clone(), v["result"]["outcome"]["optionId"].clone(), by == Author::porchr()))
    };
    assert_eq!(ask(1, "call_mcp_tool", "porchr", "session_list", &options), Some((json!(1), json!("allow"), true)));
    assert_eq!(ask(2, "call_mcp_tool", "porchr", "session_spawn", &options), None);
    assert_eq!(ask(3, "call_mcp_tool", "other", "session_list", &options), None);
    assert_eq!(ask(4, "run_command", "porchr", "session_list", &options), None);
    assert_eq!(ask(5, "call_mcp_tool", "porchr", "session_list", &json!([options[0]])), None);
    assert_eq!(t.rec.asked.lock().unwrap().len(), 4);
}
