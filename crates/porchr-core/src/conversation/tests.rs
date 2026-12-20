use super::*;
use porchr_proto::{ReadPieceKind as K, ToolCallStatus};
use serde_json::{json, Value};

fn body(kind: &str, payload: Value) -> EventBody {
    serde_json::from_value(json!({"kind": kind, "payload": payload})).unwrap_or_else(|e| panic!("{kind}: {e}"))
}
fn events(bodies: Vec<EventBody>) -> Vec<Event> {
    bodies.into_iter().enumerate().map(|(i, body)| Event { seq: i as u64 + 1, session_id: "s".into(), ts: 0, body }).collect()
}
fn text(kind: &str, t: &str, id: Option<&str>) -> EventBody {
    let mut p = json!({"content": {"type": "text", "text": t}});
    if let Some(id) = id {
        p["messageId"] = json!(id);
    }
    body(kind, p)
}
fn user(t: &str) -> EventBody {
    text("user_message_chunk", t, None)
}
fn agent(t: &str, id: &str) -> EventBody {
    text("agent_message_chunk", t, Some(id))
}
fn thought(t: &str) -> EventBody {
    text("agent_thought_chunk", t, Some("th"))
}
fn tool(id: &str, title: &str) -> EventBody {
    body("tool_call", json!({"toolCallId": id, "title": title, "status": "pending"}))
}
fn end(stop: &str) -> EventBody {
    body("turn_ended", json!({"stopReason": stop, "isError": false}))
}
fn texts(t: &ReadTurn) -> Vec<(K, &str, bool)> {
    t.pieces.iter().map(|p| (p.kind, p.text.as_str(), p.work)).collect()
}

#[test]
fn default_reading_leaves_out_the_work_and_counts_it() {
    let evs = events(vec![
        body("session_state", json!({"state": "running"})),
        user("질문"),
        thought("생각"),
        agent("먼저 ", "m1"),
        agent("본다", "m1"),
        tool("t1", "Bash ls"),
        body("tool_call_update", json!({"toolCallId": "t1", "status": "completed"})),
        body("plan", json!({"entries": [{"content": "하나", "priority": "low", "status": "completed"}]})),
        agent("답 첫 줄\n", "m2"),
        agent("둘째 줄", "m2"),
        end("end_turn"),
    ]);
    let r = read(&evs, READ_TURNS, None, false, None);
    assert_eq!((r.total, r.turns.len(), r.prior_conversation), (1, 1, false));
    let t = &r.turns[0];
    assert_eq!(texts(t), vec![(K::User, "질문", false), (K::Agent, "답 첫 줄\n둘째 줄", false)]);
    assert_eq!(t.left_out, WorkCount { thoughts: 1, tools: 1, messages: 1, others: 1 });
    assert_eq!((t.turn, t.turn_start_seq, t.seq, t.end, t.stop_reason.as_deref()), (1, 2, Some(11), Some(TurnEnd::Normal), Some("end_turn")));
    // 작업 과정도: 도구는 제목과 상태만
    let w = &read(&evs, READ_TURNS, None, true, None).turns[0];
    assert_eq!(
        texts(w),
        vec![(K::User, "질문", false), (K::Thought, "생각", true), (K::Agent, "먼저 본다", true), (K::Tool, "Bash ls", true), (K::Plan, "- [x] 하나", true), (K::Agent, "답 첫 줄\n둘째 줄", false)]
    );
    assert_eq!(w.pieces[3].status, Some(ToolCallStatus::Completed));
    assert!(w.left_out.is_empty());
}

#[test]
fn turns_are_numbered_and_picked_from_the_newest() {
    let mut v = vec![];
    for i in 1..=4 {
        v.extend([user(&format!("질문 {i}")), agent(&format!("답 {i}"), &format!("m{i}")), end("end_turn")]);
    }
    // 마지막 턴 뒤의 표준 에러·spec 바꿈만으로는 턴이 아니다
    v.push(body("agent_output", json!({"kind": "stderr", "source": "stderr", "text": "경고", "raw": "경고"})));
    let evs = events(v.clone());
    let nums = |r: &Read| r.turns.iter().map(|t| t.turn).collect::<Vec<_>>();
    let r = read(&evs, 2, None, false, None);
    assert_eq!((r.total, nums(&r)), (4, vec![3, 4]));
    assert_eq!(nums(&read(&evs, 2, Some(3), false, None)), vec![1, 2], "3번 턴 앞");
    assert_eq!(nums(&read(&evs, 2, Some(1), false, None)), Vec::<u32>::new());
    assert_eq!(nums(&read(&evs, 2, Some(99), false, None)), vec![3, 4]);
    // 글자 수: 오래된 턴부터 통째로, 가장 최근 것 하나는 넘어도 준다 ("질문 1"+"답 1" = 7글자)
    assert_eq!(nums(&read(&evs, 4, None, false, Some(14))), vec![3, 4]);
    assert_eq!(nums(&read(&evs, 4, None, false, Some(1))), vec![4]);
    // 도는 턴도 한 턴: 끝이 없다
    v.push(user("다섯째"));
    let r = read(&events(v), 1, None, false, None);
    assert_eq!((r.total, r.turns[0].turn, r.turns[0].end), (5, 5, None));
    assert_eq!(read(&[], 5, None, false, None).total, 0);
}

#[test]
fn questions_permissions_and_errors_stay_with_their_answers() {
    let evs = events(vec![
        user("해 줘"),
        tool("t1", "Bash rm"),
        body("permission_request", json!({"requestId": "p1", "toolCall": {"toolCallId": "t1", "title": "Bash rm"}, "options": []})),
        body("permission_resolved", json!({"requestId": "p1", "decision": "deny", "by": "porchr-ui", "message": "안 돼"})),
        body(
            "elicitation_request",
            json!({"requestId": "e1", "mode": "form", "message": "색은? (외 질문 1개)", "requestedSchema": {"type": "object", "properties": {
                "q1": {"type": "string", "title": "색", "description": "색은?", "oneOf": [{"const": "빨강", "title": "빨강"}, {"const": "파랑", "title": "파랑"}]},
                "q2": {"type": "string", "title": "이름", "description": "이름은?"}}}}),
        ),
        body("elicitation_resolved", json!({"requestId": "e1", "action": "accept", "by": "porchr-ui", "content": {"q1": "파랑", "q2": "바다"}})),
        body("elicitation_request", json!({"requestId": "e2", "mode": "form", "message": "더?", "requestedSchema": {"type": "object", "properties": {}}})),
        body("error", json!({"message": "끊겼다"})),
        end("error"),
    ]);
    let t = &read(&evs, 5, None, false, None).turns[0];
    assert_eq!(
        texts(t),
        vec![
            (K::User, "해 줘", false),
            (K::Permission, "Bash rm", false),
            (K::Question, "q1: 색은? (빨강 / 파랑)\nq2: 이름은?", false),
            (K::Question, "더?", false),
            (K::Error, "끊겼다", false)
        ]
    );
    let answers: Vec<_> = t.pieces.iter().map(|p| p.answer.as_deref()).collect();
    assert_eq!(answers, vec![None, Some("deny: 안 돼"), Some("q1: 파랑\nq2: 바다"), None, None]);
    assert!(t.pieces.iter().all(|p| !p.closed));
}

/// 답은 그 턴이 끝난 뒤에 올 수도 있다 (코어는 턴 끝을 남긴 뒤 남은 요청을 닫는다, 잡아 둔 우편함 글은 턴과 상관없이 기다린다): 물은 턴에
/// 적는다. 사용자가 아니라 코어·에이전트가 닫은 것은 그렇다고
#[test]
fn answers_that_come_after_the_turn_end_go_to_the_question() {
    let ask = |id: &str| body("permission_request", json!({"requestId": id, "toolCall": {"toolCallId": id, "title": id}, "options": []}));
    let resolved = |id: &str, decision: &str, by: &str| body("permission_resolved", json!({"requestId": id, "decision": decision, "by": by}));
    let mut v = vec![
        user("하나"),
        ask("p1"),
        ask("hold"),
        body("elicitation_request", json!({"requestId": "e1", "mode": "form", "message": "?", "requestedSchema": {"type": "object", "properties": {}}})),
        end("cancelled"),
        resolved("p1", "cancelled", "core"),
        body("elicitation_resolved", json!({"requestId": "e1", "action": "cancel", "by": "agent"})),
        user("둘"),
        agent("답", "m1"),
        end("end_turn"),
        resolved("hold", "allow", "porchr-ui"),
    ];
    let r = read(&events(v.clone()), 5, None, false, None);
    let got: Vec<_> = r.turns[0].pieces.iter().skip(1).map(|p| (p.answer.as_deref(), p.closed)).collect();
    assert_eq!(got, vec![(Some("cancelled"), true), (Some("allow"), false), (Some("cancel"), true)]);
    assert_eq!((r.total, r.turns[1].pieces.len(), r.after.len()), (2, 2, 0));
    assert_eq!((r.turns[0].turn_start_seq, r.turns[1].turn_start_seq), (1, 8), "턴을 연 글의 seq (앞에 온 답이 아니라)");
    // 마지막 턴 뒤 쉬는 동안 온 요청·오류는 턴이 아니지만 보인다 (가장 최근까지 읽을 때만). spec 바꿈·표준 에러는 아니다
    v.extend([body("agent_output", json!({"kind": "stderr", "source": "stderr", "text": "경고", "raw": "경고"})), ask("held"), body("error", json!({"message": "전하지 못했다"}))]);
    let r = read(&events(v.clone()), 5, None, false, None);
    assert_eq!((r.total, r.after.iter().map(|p| (p.kind, p.text.as_str())).collect::<Vec<_>>()), (2, vec![(K::Permission, "held"), (K::Error, "전하지 못했다")]));
    assert!(read(&events(v.clone()), 5, Some(2), false, None).after.is_empty());
    v.push(user("셋"));
    let r = read(&events(v), 1, None, false, None);
    assert_eq!((r.total, r.after.len(), r.turns[0].pieces.len(), r.turns[0].turn_start_seq), (3, 0, 4, 15), "다음 턴이 열리면 그 턴의 조각");
}

#[test]
fn messages_from_others_open_turns_with_their_sender() {
    let evs = events(vec![
        body("session_message", json!({"messageId": "m", "fromSessionId": "main-1", "kind": "message", "text": "맡아 줘", "sentTs": 1})),
        agent("했다", "m1"),
        end("end_turn"),
        body("agent_output", json!({"kind": "peer_message", "source": "peer", "text": "안녕", "raw": {}, "_meta": {"porchr": {"peer": {"cli": "Claude Code", "name": "옆", "from": "x"}}}})),
        agent("받았다", "m2"),
        end("end_turn"),
        body("auto_continue", json!({"state": "waiting", "resetsAt": 1, "maxAttempts": 3})),
        body("auto_continue", json!({"state": "continued", "resetsAt": 1, "maxAttempts": 3, "text": "이어서"})),
        agent("이었다", "m3"),
        end("end_turn"),
        // 백그라운드 작업이 끝나 에이전트가 스스로 연 턴: 그 알림이 연 것이라 남는다
        body("agent_output", json!({"kind": "task_notification", "source": "system/task_notification", "text": "작업 끝", "raw": {}})),
        agent("확인했다", "m4"),
    ]);
    let r = read(&evs, 5, None, false, None);
    assert_eq!(r.turns.iter().map(|t| t.pieces[0].kind).collect::<Vec<_>>(), vec![K::SessionMessage, K::PeerMessage, K::AutoContinue, K::Output]);
    assert_eq!(r.turns.iter().map(|t| t.pieces[0].from.as_deref()).collect::<Vec<_>>(), vec![Some("main-1"), Some("옆"), None, None]);
    assert!(r.turns.iter().all(|t| t.pieces.len() == 2), "{:?}", r.turns);
}

#[test]
fn images_rewound_turns_and_taken_over_conversations() {
    let evs = events(vec![
        body("agent_session_adopted", json!({"agentSessionId": "a", "cwd": "/w"})),
        user("이 그림 [Image #1]"),
        body("user_message_chunk", json!({"content": {"type": "resource_link", "uri": "file:///1.png", "name": "Image #1"}})),
        agent("봤다", "m1"),
        end("end_turn"),
        // 멈추고 되감은 턴: 에이전트는 그 글을 모른다
        user("잘못 보낸 글"),
        thought("생각"),
        end("cancelled"),
        body("turn_rewound", json!({"promptSeq": 6, "text": "잘못 보낸 글"})),
        user("다시"),
        agent("답", "m2"),
        end("end_turn"),
    ]);
    let r = read(&evs, 5, None, true, None);
    assert!(r.prior_conversation);
    assert_eq!(r.total, 2, "되감은 턴은 세지 않는다");
    assert_eq!(texts(&r.turns[0])[0], (K::User, "이 그림 [Image #1]\n[Image #1]", false));
    assert_eq!(texts(&r.turns[1]), vec![(K::User, "다시", false), (K::Agent, "답", false)]);
}

#[test]
fn subagent_steps_are_inside_their_tool_call() {
    let inner = |kind: &str, t: &str| body(kind, json!({"content": {"type": "text", "text": t}, "messageId": "in", "_meta": {"porchr": {"parentToolCallId": "t1"}}}));
    let bodies = vec![
        user("맡겨"),
        tool("t1", "Agent 조사"),
        inner("agent_message_chunk", "안쪽 글"),
        agent("먼저 답한다", "m1"),
        // 백그라운드 서브에이전트: 마지막 글 뒤에 와도 그 글은 마지막 글이다
        inner("agent_thought_chunk", "안쪽 생각"),
        body("tool_call", json!({"toolCallId": "t2", "title": "Read", "_meta": {"porchr": {"parentToolCallId": "t1"}}})),
        agent(", 이어서", "m1"),
    ];
    let mut live = TurnText::default();
    bodies.iter().for_each(|b| live.feed(b));
    assert_eq!(live.text().as_deref(), Some("먼저 답한다, 이어서"));
    let r = read(&events(bodies), 5, None, true, None);
    assert_eq!(texts(&r.turns[0]), vec![(K::User, "맡겨", false), (K::Tool, "Agent 조사", true), (K::Agent, "먼저 답한다, 이어서", false)]);
}

/// 도는 턴의 마지막 글([`TurnText`], 이벤트마다)과 대화 읽기가 작업 과정을 뺀 에이전트 글(경계 규칙 `work_spans`)이 늘 같다:
/// 조각 종류를 다섯 자리까지 모두 늘어놓아 본다
#[test]
fn the_last_message_follows_the_same_boundary_as_reading() {
    // 같은 id의 생각·도구 호출이 또 오면 새 조각이 아니라 앞 조각을 잇거나 바꾼다 (한 메시지에서 글 뒤에 생각이 이어질 때). 새 것은 자리마다 다른 id
    let kinds: Vec<EventBody> = vec![
        tool("same", "Bash"),
        agent("가", "m1"),
        agent("나", "m2"),
        text("agent_message_chunk", "다", None),
        tool("t", "Bash"),
        thought("생각"),
        body("agent_output", json!({"kind": "hook", "source": "hook", "text": "훅", "raw": {}})),
        body("permission_request", json!({"requestId": "p", "toolCall": {"toolCallId": "t"}, "options": []})),
        body("usage_update", json!({"used": 1, "size": 2})),
    ];
    for len in 0..=5u32 {
        for mut n in 0..kinds.len().pow(len) {
            let mut seq = vec![user("질문")];
            for at in 0..len {
                seq.push(match kinds[n % kinds.len()].clone() {
                    EventBody::ToolCall(t) if t.tool_call_id != "same" => tool(&format!("t{at}"), "Bash"),
                    EventBody::AgentOutput(_) if at % 2 == 1 => text("agent_thought_chunk", "새 생각", Some(&format!("th{at}"))),
                    b => b,
                });
                n /= kinds.len();
            }
            let mut live = TurnText::default();
            seq.iter().for_each(|b| live.feed(b));
            let names: Vec<_> = seq.iter().map(|b| b.kind()).collect();
            let r = read(&events(seq), 1, None, false, None);
            let read = joined(r.turns[0].pieces.iter().filter(|p| p.kind == K::Agent).map(|p| p.text.as_str()));
            assert_eq!(live.text(), read, "{names:?}");
        }
    }
}
