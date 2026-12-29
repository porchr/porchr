use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// 받은 것을 온 차례대로 모은다
#[derive(Default)]
struct Rec {
    events: Mutex<Vec<EventBody>>,
    raw: Mutex<Vec<String>>,
    asked: Mutex<Vec<PermissionRequest>>,
    log: Mutex<Vec<String>>,
    /// 코어에 턴이 열려 있다
    in_turn: Mutex<bool>,
}

impl Rec {
    fn log(&self, s: impl Into<String>) {
        self.log.lock().unwrap().push(s.into());
    }
}

impl AgentSink for Rec {
    fn raw(&self, io: RawIo<'_>) {
        if let RawIo::Out(b) = io {
            self.raw.lock().unwrap().push(String::from_utf8_lossy(b).into_owned());
        }
    }
    fn event(&self, e: EventBody) {
        if matches!(e, EventBody::TurnEnded(_)) {
            assert!(std::mem::take(&mut *self.in_turn.lock().unwrap()), "열리지 않은 턴을 끝냈다");
        }
        self.log(match &e {
            EventBody::AgentMessageChunk(c) | EventBody::AgentThoughtChunk(c) => format!("{}{}", c.parent_tool_call_id().map(|p| format!("({p}) ")).unwrap_or_default(), c.as_text().unwrap()),
            EventBody::ToolCall(t) => format!("tool {} {:?}", t.title, t.status.unwrap()),
            EventBody::ToolCallUpdate(t) => format!("update {:?}", t.status),
            EventBody::TurnEnded(t) => format!("end {}", t.stop_reason),
            EventBody::SessionState(SessionStatePatch { background_tasks: Some(b), .. }) => format!("tasks {:?}", b.iter().map(|t| t.description.clone().unwrap()).collect::<Vec<_>>()),
            other => other.kind().into(),
        });
        self.events.lock().unwrap().push(e);
    }
    fn permission_requested(&self, r: PermissionRequest, _: Value) {
        self.log(format!("ask {}", r.tool_call.title.clone().unwrap()));
        self.asked.lock().unwrap().push(r);
    }
    fn elicitation_requested(&self, r: ElicitationRequest, _: Value) {
        self.log(format!("question {}", r.message));
    }
    fn request_withdrawn(&self, _: &str) {
        self.log("withdrawn");
    }
    fn exited(&self, _: Option<i32>) {}
    fn opened(&self, id: &str) {
        self.log(format!("opened {id}"));
    }
    fn turn_opened(&self) -> bool {
        let mut open = self.in_turn.lock().unwrap();
        !std::mem::replace(&mut *open, true)
    }
    fn logged_out(&self) {
        self.log("logged out");
    }
}

struct T {
    conn: Conn,
    rec: Arc<Rec>,
    out: mpsc::UnboundedReceiver<Outgoing>,
}

fn ko() {
    porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
}

fn me() -> Author {
    Author::user(Some("porchr-ui".into()))
}

fn open(mode: Option<&str>) -> Open {
    Open { cwd: "/w".into(), resume: None, mcp: None, add_dirs: vec![], permission_mode: mode.map(Into::into), model: None, effort: None, request_prefix: "L1".into() }
}

fn thread(approval: &str, reviewer: &str, sandbox: &str) -> Value {
    json!({"thread": {"id": "main"}, "model": "m", "reasoningEffort": "low", "approvalPolicy": approval, "approvalsReviewer": reviewer, "sandbox": {"type": sandbox}})
}

impl T {
    fn new(open: Open) -> Self {
        let rec = Arc::new(Rec::default());
        let (tx, out) = mpsc::unbounded_channel();
        Self { conn: Conn::new(open, tx, rec.clone()), rec, out }
    }

    /// 대화를 연 연결
    fn ready(mode: Option<&str>) -> Self {
        Self::opened(open(mode))
    }

    fn opened(open: Open) -> Self {
        let (mode, resume) = (open.permission_mode.clone(), open.resume.is_some());
        let mut t = Self::new(open);
        t.reply("initialize", json!({"userAgent": "porchr/0.180.0 (Mac OS) unknown (porchr; 1)"}));
        t.reply("account/read", json!({"account": {"type": "chatgpt", "email": "a@b.c", "planType": "plus"}, "requiresOpenaiAuth": true}));
        t.reply("config/read", json!({"config": {}}));
        let method = if resume { "thread/resume" } else { "thread/start" };
        assert!(mode.as_deref() != Some("auto") || !resume, "이 도우미는 읽기만으로 연 답을 준다");
        t.reply(method, thread("on-request", "user", "readOnly"));
        t.clear();
        t
    }

    fn clear(&mut self) {
        while self.out.try_recv().is_ok() {}
        self.rec.log.lock().unwrap().clear();
    }

    /// 보낸 줄을 차례로 꺼내 이 이름의 요청을 찾는다
    fn sent(&mut self, method: &str) -> Value {
        while let Ok((line, _)) = self.out.try_recv() {
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["method"] == method {
                return v;
            }
        }
        panic!("{method}를 보내지 않았다");
    }

    fn next(&mut self) -> Value {
        serde_json::from_str(&self.out.try_recv().expect("보냈다").0).unwrap()
    }

    fn nothing_sent(&mut self) {
        if let Ok((line, _)) = self.out.try_recv() {
            panic!("보냈다: {line}");
        }
    }

    fn line(&mut self, v: Value) {
        self.conn.line(v.to_string().as_bytes());
    }

    fn reply(&mut self, method: &str, result: Value) -> Value {
        // 여러 요청을 잇달아 보낸다: 찾는 것 앞의 것을 버리지 않는다
        let id = *self.conn.calls.iter().filter(|(_, c)| name(c) == method || (method.starts_with("thread/") && name(c) == "thread")).map(|(id, _)| id).max().expect(method);
        self.line(json!({"id": id, "result": result}));
        result
    }

    fn refuse_turn(&mut self) {
        let id = *self.conn.calls.iter().find(|(_, c)| matches!(c, Call::Turn)).expect("턴을 청했다").0;
        self.line(json!({"id": id, "error": {"code": -32600, "message": "안 된다"}}));
    }

    fn tell(&mut self, method: &str, thread: &str, mut p: Value) {
        p["threadId"] = json!(thread);
        self.line(json!({"method": method, "params": p}));
    }

    /// 코어가 사용자의 글로 턴을 열고 보낸다
    fn prompt(&mut self, text: &str) {
        *self.rec.in_turn.lock().unwrap() = true;
        self.conn.command(Command::Prompt { text: text.into(), images: vec![], by: me() });
    }

    /// 글을 보내고 그 턴이 시작한다
    fn turn(&mut self, id: &str) {
        self.prompt("해라");
        self.reply("turn", json!({"turn": {"id": id}}));
        self.tell("turn/started", "main", json!({"turn": {"id": id}}));
    }

    fn ends(&mut self, thread: &str, id: &str, status: &str) {
        self.tell("turn/completed", thread, json!({"turn": {"id": id, "status": status, "error": null}}));
    }

    fn item(&mut self, thread: &str, done: bool, item: Value) {
        self.tell(if done { "item/completed" } else { "item/started" }, thread, json!({"item": item, "turnId": "t"}));
    }

    fn log(&self) -> Vec<String> {
        std::mem::take(&mut *self.rec.log.lock().unwrap())
    }

    fn asked(&self) -> PermissionRequest {
        self.rec.asked.lock().unwrap().last().cloned().expect("물었다")
    }

    fn answer(&mut self, kind: PermissionOptionKind) {
        let request_id = self.asked().request_id;
        self.conn.command(Command::Answer { request_id, answer: Picked::Option(kind), by: me() });
    }

    fn outputs(&self) -> Vec<AgentOutput> {
        self.rec.events.lock().unwrap().iter().filter_map(|e| if let EventBody::AgentOutput(o) = e { Some(o.clone()) } else { None }).collect()
    }
}

fn name(c: &Call) -> &'static str {
    match c {
        Call::Initialize => "initialize",
        Call::Account => "account/read",
        Call::Config => "config/read",
        Call::Models => "model/list",
        Call::Thread => "thread",
        Call::Turn => "turn",
        Call::Interrupt => "turn/interrupt",
        Call::Rename(_) => "thread/name/set",
        Call::Usage(_) => "account/rateLimits/read",
    }
}

fn command(id: &str, script: &str, status: &str) -> Value {
    json!({"type": "commandExecution", "id": id, "command": format!("/bin/zsh -lc '{script}'"), "cwd": "/w", "status": status, "commandActions": []})
}

const APPROVE: &str = "item/commandExecution/requestApproval";

#[test]
fn nothing_is_sent_before_the_login_and_the_mode_are_known() {
    ko();
    let mut t = T::new(open(Some("manual")));
    t.prompt("보내지 마라");
    t.reply("initialize", json!({"userAgent": "porchr/0.180.0 (x)"}));
    t.reply("config/read", json!({"config": {}}));
    t.reply("account/read", json!({"account": null, "requiresOpenaiAuth": true}));
    assert!(t.conn.failed() && t.log().contains(&"logged out".to_string()));
    // OpenAI 계정을 쓰지 않는 설정이면 로그인하지 않아도 된다. 자동 심사로 가는 대화는 manual이 아니다
    for opened in [thread("never", "user", "readOnly"), thread("on-request", "auto_review", "readOnly")] {
        let mut t = T::new(open(Some("manual")));
        t.prompt("보내지 마라");
        t.reply("initialize", json!({"userAgent": "porchr/0.180.0 (x)"}));
        t.reply("account/read", json!({"account": null, "requiresOpenaiAuth": false}));
        t.reply("config/read", json!({"config": {}}));
        t.reply("thread/start", opened);
        assert!(t.conn.failed() && !t.log().iter().any(|l| l.starts_with("opened")));
    }
}

#[test]
fn accounts_and_the_users_secrets_stay_out_of_the_raw_record() {
    let mut t = T::new(open(None));
    t.reply("initialize", json!({"userAgent": "porchr/0.180.0 (x)"}));
    t.reply("account/read", json!({"account": {"type": "chatgpt", "email": "a@b.c", "planType": "plus"}, "requiresOpenaiAuth": true}));
    t.reply("config/read", json!({"config": {"developer_instructions": "안내", "mcp_servers": {"x": {"env": {"TOKEN": "비밀값"}}}, "model_providers": {"y": {"experimental_bearer_token": "비밀값"}}}}));
    let raw = t.rec.raw.lock().unwrap().join("\n");
    assert!(!raw.contains("a@b.c") && raw.contains("[masked by porchr]") && raw.contains("plus"), "{raw}");
    assert!(!raw.contains("비밀값") && raw.contains("안내"), "{raw}");
}

/// codex는 `turn/started`를 내기 전에 온 멈추기를 거절한다
#[test]
fn a_stop_waits_until_the_turn_has_started() {
    let mut t = T::ready(Some("manual"));
    t.prompt("해라");
    t.conn.command(Command::Cancel { by: me() });
    t.reply("turn", json!({"turn": {"id": "t1"}}));
    t.sent("turn/start");
    t.nothing_sent();
    t.tell("turn/started", "main", json!({"turn": {"id": "t1"}}));
    assert_eq!(t.sent("turn/interrupt")["params"], json!({"threadId": "main", "turnId": "t1"}));
    // 멈춘 턴의 물음은 사용자에게 가지 않는다. 답이 없으면 codex가 끝없이 기다릴 수 있다
    t.line(json!({"id": 9, "method": APPROVE, "params": {"threadId": "main", "turnId": "t1", "itemId": "c", "command": "ls"}}));
    assert_eq!(t.next(), json!({"id": 9, "result": {"decision": "decline"}}));
    t.ends("main", "t1", "interrupted");
    assert_eq!(t.log(), ["opened main", "end cancelled"]);
}

/// 받아들이지 않은 질문뿐인 대화는 codex에 기록이 없다: 이 세션의 대화로 적으면 다음에 이어 가지 못한다
#[test]
fn a_refused_first_prompt_does_not_name_the_conversation() {
    let mut t = T::ready(Some("manual"));
    t.prompt("너무 길다");
    t.refuse_turn();
    assert_eq!(t.log(), ["end error"]);
    t.turn("t1");
    assert_eq!(t.log(), ["opened main"]);
    // 거절한 질문의 턴으로 본 것은 codex가 스스로 연 턴이었다: 계속 따라간다
    t.ends("main", "t1", "completed");
    t.prompt("막힌다");
    t.tell("turn/started", "main", json!({"turn": {"id": "own"}}));
    t.clear();
    t.refuse_turn();
    t.tell("item/agentMessage/delta", "main", json!({"itemId": "m", "delta": "목표의 일"}));
    t.ends("main", "own", "completed");
    assert_eq!(t.log(), ["end error", "목표의 일", "end end_turn"]);
    // 질문이 가는 사이에 스스로 연 턴이 실패했고 그 질문은 거절됐다: 까닭이 다음 턴에 늦게 뜨지 않는다
    t.tell("turn/started", "main", json!({"turn": {"id": "own2"}}));
    t.prompt("막힌다");
    t.tell("turn/completed", "main", json!({"turn": {"id": "own2", "status": "failed", "error": {"message": "한도"}}}));
    t.clear();
    t.refuse_turn();
    t.turn("t2");
    assert_eq!(t.log(), ["error", "end error", "opened main"]);
}

/// 목표가 있으면 codex가 스스로 턴을 잇는다. 그 턴이 도는 사이에 보낸 질문은 그 턴에 합쳐진다: 답이 그 턴의 id이고 `turn/started`는 다시 오지 않는다
#[test]
fn a_prompt_joins_the_turn_codex_opened_itself() {
    let mut t = T::ready(Some("manual"));
    t.tell("turn/started", "main", json!({"turn": {"id": "own"}}));
    assert!(*t.rec.in_turn.lock().unwrap(), "낸 것이 없어도 도는 턴이 보인다");
    // 코어가 턴이 없는 것을 본 뒤에 질문이 왔다
    let joined = |t: &mut T| {
        t.prompt("같이 해라");
        t.reply("turn", json!({"turn": {"id": "own"}}));
        t.clear();
    };
    joined(&mut t);
    t.ends("main", "own", "completed");
    assert_eq!(t.log(), ["end end_turn"], "한 번만 끝난다");
    assert!(!t.conn.in_turn());
    // 합쳐진 턴도 멈춘다
    t.tell("turn/started", "main", json!({"turn": {"id": "own"}}));
    joined(&mut t);
    t.conn.command(Command::Cancel { by: me() });
    assert_eq!(t.sent("turn/interrupt")["params"]["turnId"], "own");
    t.ends("main", "own", "interrupted");
    assert_eq!(t.log(), ["end cancelled"]);
    // 답보다 먼저 끝났으면 답을 보고 닫는다. 답이 새 턴이면 그 턴을 기다린다
    t.tell("turn/started", "main", json!({"turn": {"id": "own"}}));
    t.prompt("늦었다");
    t.clear();
    t.ends("main", "own", "interrupted");
    assert_eq!(t.log(), Vec::<String>::new(), "사용자의 턴을 끝내지 않는다");
    t.reply("turn", json!({"turn": {"id": "own"}}));
    assert_eq!(t.log(), ["opened main", "end cancelled"], "그 턴이 끝난 대로");
}

/// 하위 에이전트의 물음이 턴을 연 사이에 다른 글이 턴을 열었다: 답해도 그 턴은 끝나지 않는다
#[test]
fn answering_a_sub_agent_does_not_end_the_users_turn() {
    ko();
    let mut t = T::ready(Some("manual"));
    t.tell("turn/started", "kid", json!({"turn": {"id": "k1"}}));
    t.line(json!({"id": 0, "method": APPROVE, "params": {"threadId": "kid", "turnId": "k1", "itemId": "c", "command": "touch a"}}));
    t.turn("t1");
    t.clear();
    t.answer(PermissionOptionKind::AllowOnce);
    assert_eq!((t.next()["result"].clone(), t.log()), (json!({"decision": "accept"}), vec![]));
    t.ends("main", "t1", "completed");
    assert_eq!(t.log(), ["end end_turn"]);
    assert_eq!(t.conn.tasks.len(), 1, "하위 에이전트는 아직 돈다");
}

/// 부모의 턴이 끝날 때 하위 에이전트가 답을 기다리고 있었다: 코어가 닫은 물음을 다시 묻는다
#[test]
fn a_waiting_sub_agent_is_asked_about_again_after_the_turn() {
    let mut t = T::ready(Some("manual"));
    t.turn("t1");
    t.item("main", true, json!({"type": "collabAgentToolCall", "id": "s", "tool": "spawnAgent", "status": "completed", "prompt": "맡긴다", "receiverThreadIds": ["kid"]}));
    t.tell("turn/started", "kid", json!({"turn": {"id": "k1"}}));
    t.item("kid", false, command("c", "touch a", "inProgress"));
    t.line(json!({"id": 0, "method": APPROVE, "params": {"threadId": "kid", "turnId": "k1", "itemId": "c", "command": "/bin/zsh -lc 'touch a'"}}));
    let first = t.asked().request_id;
    t.clear();
    t.ends("main", "t1", "completed");
    assert_eq!(t.log(), ["tasks [\"맡긴다\"]", "end end_turn", "ask touch a"]);
    let again = t.asked();
    assert!(again.request_id != first && again.tool_call.parent_tool_call_id() == Some("s"));
    t.answer(PermissionOptionKind::AllowAlways);
    assert_eq!(t.next(), json!({"id": 0, "result": {"decision": "acceptForSession"}}));
    // 답하면 닫는다. 그 뒤의 일은 모아 두었다가 끝날 때 턴 하나로 낸다
    assert_eq!(t.log(), ["end end_turn"]);
    t.item("kid", true, command("c", "touch a", "completed"));
    t.tell("item/agentMessage/delta", "kid", json!({"itemId": "m", "delta": "했다"}));
    assert_eq!(t.log(), Vec::<String>::new(), "main이 쉬는 동안 턴을 열지 않는다");
    t.ends("kid", "k1", "completed");
    assert_eq!(t.log(), ["update Some(Completed)", "(s) 했다", "tasks []", "end end_turn"]);
}

/// 이어 간 대화에서 앞서 띄운 하위 에이전트가 다시 돈다. 누가 띄웠는지 몰라도 하는 일이 보이고, 뒤에서 도는 일이고, 멈출 수 있다
#[test]
fn a_sub_agent_from_before_the_resume_is_followed() {
    ko();
    let mut t = T::opened(Open { resume: Some("main".into()), ..open(Some("manual")) });
    t.turn("t1");
    t.clear();
    t.tell("turn/started", "kid", json!({"turn": {"id": "k1"}}));
    t.tell("item/agentMessage/delta", "kid", json!({"itemId": "m", "delta": "먼저"}));
    assert_eq!(t.log(), ["tool 앞서 띄운 하위 에이전트 InProgress", "(kid) 먼저"]);
    // 뒤에 그 하위 에이전트에 맡긴 도구 호출이 오면 그 안쪽으로 옮긴다
    t.item("main", true, json!({"type": "subAgentActivity", "id": "s", "kind": "interacted", "agentPath": "/root/one", "agentThreadId": "kid"}));
    t.tell("item/agentMessage/delta", "kid", json!({"itemId": "m", "delta": "뒤"}));
    assert_eq!(t.log(), ["tool /root/one Completed", "update Some(Completed)", "(s) 뒤"]);
    t.ends("main", "t1", "completed");
    assert_eq!(t.log(), ["tasks [\"/root/one\"]", "end end_turn"]);
    t.turn("t2");
    t.clear();
    t.conn.command(Command::Cancel { by: me() });
    assert_eq!(["", ""].map(|_| t.next()["params"]["threadId"].as_str().unwrap().to_string()), ["kid", "main"]);
    t.ends("kid", "k1", "interrupted");
    t.ends("main", "t2", "interrupted");
    assert_eq!(t.log(), ["tasks []", "end cancelled"]);
}

/// 새로 띄운 하위 에이전트의 도구 호출은 그 하위 에이전트와 같이 끝난다
#[test]
fn a_spawned_sub_agent_ends_its_tool_call() {
    let mut t = T::ready(Some("manual"));
    t.turn("t1");
    t.clear();
    t.item("main", false, json!({"type": "subAgentActivity", "id": "s", "kind": "started", "agentPath": "/root/one", "agentThreadId": "kid"}));
    t.tell("turn/started", "kid", json!({"turn": {"id": "k1"}}));
    // 도는 동안 더 맡겨도 앞의 자리에서 끝난다
    t.item("main", true, json!({"type": "subAgentActivity", "id": "s2", "kind": "interacted", "agentPath": "/root/one", "agentThreadId": "kid"}));
    t.ends("main", "t1", "completed");
    assert_eq!(t.log(), ["tool /root/one InProgress", "tool /root/one Completed", "tasks [\"/root/one\"]", "end end_turn"]);
    t.ends("kid", "k1", "completed");
    assert_eq!(t.log(), ["update Some(Completed)", "tasks []", "end end_turn"]);
}

#[test]
fn a_command_outlives_its_turn_but_other_tools_do_not() {
    let mut t = T::ready(Some("auto"));
    t.turn("t1");
    t.item("main", false, command("c", "serve", "inProgress"));
    t.item("main", false, json!({"type": "mcpToolCall", "id": "x", "server": "s", "tool": "t", "status": "inProgress", "arguments": {}}));
    t.clear();
    t.ends("main", "t1", "interrupted");
    assert_eq!(t.log(), ["update Some(Failed)", "tasks [\"serve\"]", "end cancelled"], "멈춘 턴은 MCP 도구의 끝을 알리지 않는다");
    // 다음 턴 안에서 끝나면 그 턴에 낸다
    t.turn("t2");
    t.clear();
    t.item("main", true, command("c", "serve", "completed"));
    t.ends("main", "t2", "completed");
    assert_eq!(t.log(), ["update Some(Completed)", "tasks []", "end end_turn"]);
}

#[test]
fn a_question_that_codex_takes_back_is_closed() {
    let mut t = T::ready(Some("manual"));
    t.turn("t1");
    t.line(json!({"id": 3, "method": APPROVE, "params": {"threadId": "main", "turnId": "t1", "itemId": "c", "command": "ls"}}));
    t.clear();
    t.tell("serverRequest/resolved", "main", json!({"requestId": 3}));
    assert_eq!(t.log(), ["withdrawn"]);
    t.answer(PermissionOptionKind::AllowOnce);
    t.nothing_sent();
    // 모르는 요청과 보일 수 없는 양식에는 못 한다고 답한다: 답이 없으면 끝없이 기다린다
    for (method, p) in [("item/tool/call", json!({})), ("mcpServer/elicitation/request", json!({"mode": "url", "url": "x", "serverName": "s"}))] {
        t.line(json!({"id": 4, "method": method, "params": p}));
        assert_eq!(t.next()["error"]["code"], -32601);
    }
}

#[test]
fn tokens_of_an_earlier_turn_are_not_counted_again() {
    let usage = |turn: &str, total: u64| json!({"turnId": turn, "tokenUsage": {"total": {"totalTokens": total}, "last": {"totalTokens": 120, "inputTokens": 100, "cachedInputTokens": 40, "outputTokens": 20}, "modelContextWindow": 1000}});
    let mut t = T::opened(Open { resume: Some("main".into()), ..open(Some("manual")) });
    // 이은 대화의 앞 턴의 것은 질문을 보낸 뒤에 온다
    t.prompt("해라");
    t.tell("thread/tokenUsage/updated", "main", usage("t0", 500));
    t.reply("turn", json!({"turn": {"id": "t1"}}));
    t.tell("thread/tokenUsage/updated", "main", usage("t0", 500));
    t.tell("turn/started", "main", json!({"turn": {"id": "t1"}}));
    t.tell("thread/tokenUsage/updated", "main", usage("t1", 620));
    t.tell("thread/tokenUsage/updated", "main", usage("t1", 620));
    t.tell("thread/tokenUsage/updated", "main", usage("t1", 740));
    t.ends("main", "t1", "completed");
    let events = t.rec.events.lock().unwrap();
    let Some(EventBody::TurnEnded(TurnEnded { tokens: Some(tokens), .. })) = events.last() else { panic!("{:?}", events.last()) };
    assert_eq!((tokens.models.len(), tokens.models[0].input_tokens, tokens.models[0].cache_read_tokens, tokens.models[0].output_tokens), (1, 120, 80, 40));
}

#[test]
fn a_message_is_shown_once_even_without_pieces() {
    let mut t = T::ready(Some("manual"));
    t.turn("t1");
    t.clear();
    t.tell("item/agentMessage/delta", "main", json!({"itemId": "a", "delta": "앞"}));
    t.item("main", true, json!({"type": "agentMessage", "id": "a", "text": "앞뒤"}));
    t.item("main", true, json!({"type": "agentMessage", "id": "b", "text": "한꺼번에"}));
    t.item("main", true, json!({"type": "reasoning", "id": "r", "summary": ["첫째", "둘째"], "content": []}));
    assert_eq!(t.log(), ["앞", "뒤", "한꺼번에", "첫째", "둘째"]);
}

#[test]
fn an_expired_login_says_how_to_log_in() {
    ko();
    let mut t = T::ready(Some("manual"));
    t.turn("t1");
    let error = json!({"message": "unexpected status 401", "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 401}}, "additionalDetails": null});
    t.tell("turn/completed", "main", json!({"turn": {"id": "t1", "status": "failed", "error": error}}));
    assert!(t.log().contains(&"logged out".to_string()));
    let events = t.rec.events.lock().unwrap();
    let Some(EventBody::TurnEnded(end)) = events.last() else { panic!() };
    assert!(end.is_error && end.errors.as_ref().unwrap()[0].contains("porchr login --agent codex"));
}

/// 진짜 codex 0.180.0이 낸 줄을 그대로 흘린다: 모르는 것이 없고, 턴이 짝이 맞고, 끝나지 않은 일이 남지 않는다
#[test]
fn recorded_lines_are_all_understood() {
    let recorded = BTreeMap::from([
        ("late_subagent", include_str!("../../../fixtures/codex/late_subagent.jsonl")),
        ("code_mode", include_str!("../../../fixtures/codex/code_mode.jsonl")),
        ("patches", include_str!("../../../fixtures/codex/patches.jsonl")),
        ("late_command", include_str!("../../../fixtures/codex/late_command.jsonl")),
    ]);
    for (name, lines) in recorded {
        let mut t = T::ready(Some("manual"));
        let main = lines.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).find(|v| v["method"] == "thread/started").unwrap()["params"]["thread"]["id"].as_str().unwrap().to_string();
        t.conn.thread.clone_from(&main);
        t.clear();
        for line in lines.lines() {
            let v: Value = serde_json::from_str(line).unwrap();
            if v["method"] == "turn/started" && v["params"]["threadId"] == main.as_str() {
                t.prompt("해라");
            }
            t.conn.line(line.as_bytes());
            if v.get("id").is_some() {
                t.answer(PermissionOptionKind::AllowOnce);
            }
        }
        let unknown: Vec<_> = t.outputs().into_iter().filter(|o| o.kind != AgentOutputKind::CliText).map(|o| o.source).collect();
        assert!(unknown.is_empty(), "{name}: {unknown:?}");
        let log = t.log();
        assert!(!t.conn.in_turn() && t.conn.held.is_empty() && t.conn.tasks.is_empty() && t.conn.asks.is_empty(), "{name}: {log:?}");
        assert!(log.last().unwrap().starts_with("end "), "{name}: {log:?}");
        match name {
            "late_subagent" => assert!(log.contains(&"ask touch child.txt".to_string()) && log.iter().any(|l| l.ends_with(") 아이의 말")), "{log:?}"),
            "code_mode" => assert_eq!(log.iter().filter(|l| l.starts_with("ask ")).count(), 2, "{log:?}"),
            "patches" => assert_eq!(log.iter().filter(|l| l.starts_with("tool /work/")).count(), 3, "{log:?}"),
            _ => assert!(log.contains(&"tasks [\"sleep 4; echo 끝\"]".to_string()), "{log:?}"),
        }
    }
}
