//! 멈춘 턴 되감기 (porchr#27): 사용자가 멈춘 턴이 생각만 했으면 에이전트의 대화를 그 글 앞으로 되감고, 그 글을 사용자에게 돌려준다
//! (`turn_rewound`). Claude Code 터미널이 멈춘 글을 입력창에 되돌리는 것과 같은 조건이다.
//!
//! - 조건 (턴 끝, 그 턴의 `turn_ended`를 남기기 전에 본다): 사용자가 `session.cancel`에 `allowRewind`를 실어 멈췄다 (그 클라이언트의
//!   입력창이 비었다. 세션 지우기 등 porchr가 멈춘 것은 아니다) · 그 턴을 사용자가 `session.prompt`로 열었다 (우편함 글: 다른 세션이 보낸 글·
//!   `porchr send`·흐름 넘기기, 자동 이어 가기, 에이전트가 스스로 연 턴은 아니다) · 그 글 뒤 에이전트의 비지 않은 글·도구 호출이 없다
//!   (생각과 멈춤 줄·훅·표준 에러는 괜찮다. 대화에 든 다른 글(다른 세션이 보낸 글, 백그라운드 작업 알림)이 있으면 되감지 않는다: 그 글도
//!   같이 사라진다) · 턴이 cancelled로 끝났다 · 쌓인 글(우편함)이 없다 · 세션을 지우거나 닫는 중이 아니다
//! - 차례: 조건이 맞으면 그 턴의 `turn_ended`를 남기되 세션을 쉼으로 두지 않고(다음 턴이 열리지 않는다: 질문은 답을 기다렸다가 받고,
//!   우편함 글·자동 이어 가기는 쉼이 된 뒤에) 에이전트에 되감기를 묻는다. 되감았다고 답하면 `turn_rewound {promptSeq, text}`, 그다음 쉼.
//!   되감지 못했으면(그 요청을 모르는 판, 되감지 못했다는 답, 답이 [`REWIND_WAIT`] 안에 없다, 프로세스가 끝났다) 코어 기록에만 남기고 쉼:
//!   화면은 지금 그대로 (에이전트가 그 글을 기억하는데 화면에서만 빼면 틀린 화면이 된다)
//! - 이벤트·원본 기록은 지우지 않는다: 그 턴의 사용자 글·생각·멈춤도, 보낸 되감기 요청과 그 답도 남는다 (보낸 글 목록에도 그 글이 남는다)

use super::Hub;
use crate::adapter::{Author, ControlError, ControlReply, ControlRequest, ControlResult};
use crate::session::{RewindEnd, RewindLate, Session};
use porchr_proto::{EventBody, TurnEnded, TurnRewound};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// 되감기 답을 기다리는 동안 (넘으면 되감지 못한 것으로 본다). 그동안 세션은 다음 턴을 열지 않는다. 실제 claude는 곧 답한다 (모델 호출 없음)
pub const REWIND_WAIT: Duration = Duration::from_secs(5);

/// 되감기로 정한 턴
pub(crate) struct RewindPlan {
    prompt_seq: u64,
    text: String,
    /// 되돌려도 된다며 멈춘 사용자 (되감기 요청을 보낸 주체로 원본에 남는다)
    by: Author,
    /// 이 턴의 잡아 두기 세대: 답은 그 잡아 두기에만 (그사이 풀리고 다른 턴이 잡아 두었으면 그것을 건드리지 않는다)
    gen: u64,
}

impl Hub {
    /// 턴 끝 (그 턴의 `turn_ended`를 남기기 전, [`crate::route::ProcessSink`]): 되감을 턴이면 세션이 그 턴 끝에 쉼이 되지 않게 잡아 둔다.
    /// 이 턴의 되감을 수 있는 질문은 늘 꺼낸다 (다음 턴에 남지 않게)
    pub(crate) fn rewind_plan(&self, s: &Arc<Session>, ended: &TurnEnded) -> Option<RewindPlan> {
        let c = s.take_rewind()?;
        let by = c.allowed_by?;
        if ended.stop_reason != "cancelled" || c.spoiled {
            return None;
        }
        let queued = s.info().queued_messages;
        if queued > 0 {
            plog!("{}", t!("rewind.queued", id = s.id, n = queued));
            return None;
        }
        if self.stopping.load(Ordering::SeqCst) || !self.listed(s) || s.deleting() || s.closing.load(Ordering::SeqCst) || !s.has_process() {
            return None;
        }
        let gen = s.hold_for_rewind();
        Some(RewindPlan { prompt_seq: c.prompt_seq, text: c.text, by, gen })
    }

    /// 그 턴의 `turn_ended`를 남긴 뒤: 에이전트에 되감기를 묻는다. 답은 따로 도는 작업에서 기다린다 (답을 읽는 것은 턴 끝을 넘긴 그 읽는 쪽이다)
    pub(crate) fn rewind_start(&self, s: &Arc<Session>, plan: RewindPlan) {
        plog!("{}", t!("rewind.asking", id = s.id));
        let answer = s.with_process(|p| p.control(ControlRequest::RewindPrompt { text: plan.text.clone() }, &plan.by));
        let Some(hub) = self.me.upgrade() else {
            s.end_rewind(plan.gen, None);
            return;
        };
        let Some(mut answer) = answer else {
            hub.rewind_answered(s, plan, Err(ControlError::NoAnswer));
            return;
        };
        // 이미 답이 있으면(보내지 않고 거절했다) 바로. 아니면 따로 도는 작업에서 기다린다: [`REWIND_WAIT`]가 지나면 잡아 두기를 풀고 쉼으로
        // 둔 뒤에도 답을 받는다 (프로세스가 끝날 때까지): 늦게 "되감았다"고 하면 알린다
        match answer.try_recv() {
            Ok(r) => hub.rewind_answered(s, plan, r),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => hub.rewind_answered(s, plan, Err(ControlError::NoAnswer)),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => match tokio::runtime::Handle::try_current() {
                Ok(rt) => {
                    let s = s.clone();
                    rt.spawn(async move {
                        let r = match tokio::time::timeout(REWIND_WAIT, &mut answer).await {
                            Ok(r) => r.unwrap_or(Err(ControlError::NoAnswer)),
                            Err(_) => {
                                if s.time_out_rewind(plan.gen) {
                                    plog!("{}", t!("rewind.failed", id = s.id, error = format!("{:?}", ControlError::NoAnswer)));
                                    hub.deliver_logged(&s);
                                }
                                answer.await.unwrap_or(Err(ControlError::NoAnswer))
                            }
                        };
                        hub.rewind_answered(&s, plan, r);
                    });
                }
                Err(_) => hub.rewind_answered(s, plan, Err(ControlError::NoAnswer)),
            },
        }
    }

    /// 되감기 답: 아직 이 턴의 잡아 두기면 되감았을 때 `turn_rewound`, 그다음 쉼으로 두고 기다리던 우편함 글을 전한다. 되감지 못했으면 기록에만.
    /// 프로세스가 끝나 잡아 두기가 풀렸고 그 뒤 턴이 열리지 않았으면 그래도 `turn_rewound` (에이전트는 되감은 갈래를 잇는다). 그 밖에 풀린
    /// 뒤 온 늦은 "되감았다" 답은 다른 잡아 두기를 건드리지 않고 세션에 알린다 (에이전트는 그 글을 모르는데 대화 창에는 남는다)
    fn rewind_answered(&self, s: &Arc<Session>, plan: RewindPlan, r: ControlResult) {
        let rewound = match &r {
            // 에이전트가 돌려준 글 그대로. 주지 않았으면 porchr가 보낸 글
            Ok(ControlReply::Rewound { text }) => {
                let text = text.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| plan.text.clone());
                Some(EventBody::TurnRewound(TurnRewound { prompt_seq: plan.prompt_seq, text }))
            }
            _ => None,
        };
        // 그 글로는 세션 제목을 묻지 않는다 (아직 받지 못했으면 다음 질문의 글로). 잡아 두기를 풀기 전에: 풀면 기다리던 질문이 먼저 받아져
        // 그 질문을 보낼 때 제목을 묻는다
        if rewound.is_some() {
            s.forget_title_text(&plan.text);
        }
        let end = s.end_rewind(plan.gen, rewound);
        match (r, end) {
            (Ok(ControlReply::Rewound { .. }), RewindEnd::InTime | RewindEnd::AfterExit) => plog!("{}", t!("rewind.done", id = s.id, seq = plan.prompt_seq)),
            (Ok(ControlReply::Rewound { .. }), RewindEnd::Late(why)) => {
                plog!("{}", t!("rewind.late", id = s.id));
                let notice = match why {
                    RewindLate::NextTurn => t!("rewind.late_notice", seq = plan.prompt_seq),
                    RewindLate::TimedOut => t!("rewind.late_timeout_notice", seq = plan.prompt_seq),
                };
                s.emit(EventBody::error(notice.into_owned()));
            }
            (Ok(other), _) => plog!("{}", t!("rewind.failed", id = s.id, error = format!("{other:?}"))),
            (Err(e), _) => plog!("{}", t!("rewind.failed", id = s.id, error = format!("{e:?}"))),
        }
        if end == RewindEnd::InTime {
            self.deliver_logged(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::control::tests::{hub_with, Scripted};
    use super::*;
    use porchr_proto::{ContentChunk, SessionState};

    fn cancelled() -> EventBody {
        EventBody::TurnEnded(TurnEnded::new("cancelled", false))
    }

    fn thought(t: &str) -> EventBody {
        EventBody::AgentThoughtChunk(ContentChunk::text(t, None))
    }

    fn kinds_after(s: &Session, seq: u64) -> Vec<&'static str> {
        s.read_after(seq).unwrap().iter().map(|e| e.body.kind()).filter(|k| *k != "session_state").collect()
    }

    async fn idle(s: &Session) {
        for _ in 0..2000 {
            if !s.state().in_turn() && !s.rewind_held() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("쉼이 되지 않았다: {:?}", s.state());
    }

    /// 늦게 온 되감음을 알리는 오류 이벤트 수
    fn late_notices(s: &Session) -> usize {
        notices(s, "rewind.late_notice")
    }

    /// 그 글 키(`seq` 하나를 받는)의 오류 이벤트 수
    fn notices(s: &Session, key: &str) -> usize {
        let want = t!(key, seq = 987654321).into_owned();
        let (head, tail) = want.split_once("987654321").unwrap();
        let is = |m: &str| m.starts_with(head) && m.ends_with(tail);
        s.read_after(0).unwrap().iter().filter(|e| matches!(&e.body, EventBody::Error(x) if is(&x.message))).count()
    }

    fn rewinds(agent: &Scripted) -> Vec<String> {
        agent.calls().into_iter().filter_map(|r| if let ControlRequest::RewindPrompt { text } = r { Some(text) } else { None }).collect()
    }

    /// 생각만 나온 턴을 사용자가 되돌려도 된다며 멈추면: 그 턴 끝 뒤에 되감기를 묻고, 답이 올 때까지 쉼이 아니다 (질문은 그 뒤에 받는다),
    /// 되감았으면 turn_rewound(그 글의 seq, 에이전트가 돌려준 글)·쉼. 이벤트는 그대로 남는다. 되감은 요청의 주체는 멈춘 사용자
    #[tokio::test]
    async fn a_stopped_turn_that_only_thought_is_rewound_after_its_turn_end() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { text } => Ok(ControlReply::Rewound { text: Some(format!("{text} (돌려준 글)")) }),
            _ => Err(ControlError::Unsupported),
        });
        *agent.delay.lock().unwrap() = Duration::from_millis(80);
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(Some("porchr-ui".into()));
        hub.prompt(&s, "기억할 낱말은 파인애플".into(), &ui).unwrap();
        let prompt_seq = s.turn_start_seq();
        let sink = agent.sink(0);
        sink.event(thought("생각"));
        sink.event(EventBody::AgentMessageChunk(ContentChunk::text("  \n", None)));
        hub.cancel(&s, true, &ui).unwrap();
        sink.event(EventBody::AgentOutput(porchr_proto::AgentOutput {
            kind: porchr_proto::AgentOutputKind::Interrupted,
            source: "user/text".into(),
            text: Some("[Request interrupted by user]".into()),
            raw: serde_json::Value::Null,
            meta: None,
        }));
        sink.event(cancelled());
        assert_eq!(rewinds(&agent), ["기억할 낱말은 파인애플"]);
        assert_eq!(agent.calls.lock().unwrap().last().unwrap().1, ui, "멈춘 사용자가 보낸 것");
        assert!(s.rewind_held() && s.state() == SessionState::Running, "답을 기다리는 동안은 쉼이 아니다");
        // 그사이 온 질문은 답 뒤에 받는다 (rpc의 session.prompt), 바로 부른 것은 바쁘다
        assert!(hub.prompt(&s, "너무 이른 질문".into(), &ui).is_err());
        hub.cancel(&s, true, &ui).expect("끝난 턴을 또 멈추면 할 일이 없다");
        s.rewind_settled(REWIND_WAIT).await;
        idle(&s).await;
        let evs = s.read_after(prompt_seq - 1).unwrap();
        let rw: Vec<_> = evs.iter().filter_map(|e| if let EventBody::TurnRewound(r) = &e.body { Some((e.seq, r.clone())) } else { None }).collect();
        assert_eq!(rw.len(), 1, "{:?}", kinds_after(&s, prompt_seq - 1));
        assert_eq!(rw[0].1, TurnRewound { prompt_seq, text: "기억할 낱말은 파인애플 (돌려준 글)".into() });
        let end = evs.iter().find(|e| matches!(e.body, EventBody::TurnEnded(_))).unwrap().seq;
        assert!(end < rw[0].0, "turn_rewound는 turn_ended 뒤");
        assert_eq!(kinds_after(&s, prompt_seq - 1)[..2], ["user_message_chunk", "agent_thought_chunk"], "이벤트는 지우지 않는다");
        let idle_at = evs.iter().rposition(|e| matches!(&e.body, EventBody::SessionState(p) if p.state == Some(SessionState::Idle))).unwrap();
        assert!(evs[idle_at].seq > rw[0].0, "쉼은 turn_rewound 뒤");
        // 다음 질문은 그대로
        hub.prompt(&s, "다음 질문".into(), &ui).unwrap();
        assert_eq!(agent.prompts.lock().unwrap().last().unwrap(), "다음 질문");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 되감지 않는 턴: 글이 나온 뒤, 도구 호출, 다른 세션이 보낸 글이 든 턴, allowRewind 없이(또는 마지막 멈추기에서 뺐다), porchr가 멈춘 것,
    /// cancelled가 아닌 끝, 우편함 글·자동 이어 가기로 연 턴. 되감기를 묻지도 않고 턴 끝에 바로 쉼
    #[tokio::test]
    async fn turns_that_are_not_rewound_end_as_before() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { .. } => Ok(ControlReply::Rewound { text: None }),
            _ => Err(ControlError::Unsupported),
        });
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(Some("porchr-ui".into()));
        let peer = EventBody::AgentOutput(porchr_proto::AgentOutput {
            kind: porchr_proto::AgentOutputKind::PeerMessage,
            source: "user/peer".into(),
            text: Some("ping".into()),
            raw: serde_json::Value::Null,
            meta: None,
        });
        let tool = EventBody::ToolCall(porchr_proto::ToolCall {
            tool_call_id: "t1".into(),
            title: "Read".into(),
            name: None,
            kind: None,
            status: None,
            content: vec![],
            locations: vec![],
            raw_input: None,
            raw_output: None,
            meta: None,
        });
        let cases: Vec<(&str, Option<EventBody>, bool, &str)> = vec![
            ("글이 나온 뒤", Some(EventBody::AgentMessageChunk(ContentChunk::text("답", None))), true, "cancelled"),
            ("도구 호출", Some(tool), true, "cancelled"),
            ("다른 세션이 보낸 글", Some(peer), true, "cancelled"),
            ("allowRewind 없이", None, false, "cancelled"),
            ("멈추지 않고 끝남", None, true, "end_turn"),
        ];
        for (what, ev, allow, stop) in cases {
            hub.prompt(&s, what.into(), &ui).unwrap();
            let sink = agent.sink(0);
            sink.event(thought("생각"));
            if let Some(ev) = ev {
                sink.event(ev);
            }
            hub.cancel(&s, allow, &ui).unwrap();
            sink.event(EventBody::TurnEnded(TurnEnded::new(stop, false)));
            assert!(!s.rewind_held() && s.state() == SessionState::Idle, "{what}: 바로 쉼");
        }
        // 되돌려도 된다고 멈춘 뒤 다시 되돌리지 말라며 멈췄다: 마지막 것
        hub.prompt(&s, "두 번 멈춤".into(), &ui).unwrap();
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        hub.cancel(&s, false, &ui).unwrap();
        agent.sink(0).event(cancelled());
        // porchr가 멈춘 것 (세션 지우기 등): 사용자가 아니다
        hub.prompt(&s, "porchr가 멈춤".into(), &ui).unwrap();
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &Author::porchr()).unwrap();
        agent.sink(0).event(cancelled());
        // 우편함의 사용자 글(`porchr send`)로 연 턴
        s.with_inbox(|ib| ib.push(crate::inbox::Letter::new(None, None, porchr_proto::SessionMessageKind::Message, "우편함 글".into()))).unwrap();
        hub.deliver(&s).unwrap();
        assert_eq!(agent.prompts.lock().unwrap().last().unwrap(), "우편함 글");
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        // 자동 이어 가기로 연 턴
        let auto = porchr_proto::AutoContinue {
            state: porchr_proto::AutoContinueState::Continued,
            resets_at: 1,
            limit_type: None,
            continue_at: None,
            attempt: Some(1),
            max_attempts: 3,
            text: Some("이어 가기".into()),
            reason: None,
        };
        s.begin_auto_turn(auto, None, (porchr_proto::TurnOpener::User, None));
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        assert!(rewinds(&agent).is_empty(), "묻지도 않는다: {:?}", agent.calls());
        assert!(!s.read_after(0).unwrap().iter().any(|e| matches!(e.body, EventBody::TurnRewound(_))));
        assert_eq!(s.state(), SessionState::Idle);
        let _ = std::fs::remove_dir_all(root);
    }

    /// 되감기를 물었지만 되감지 못했다 (모르는 CLI의 오류, 되감지 못했다는 답, 답이 없음): 기록에만, 그 뒤 쉼. 답 없는 CLI는
    /// [`REWIND_WAIT`]까지 기다린다
    #[tokio::test(start_paused = true)]
    async fn a_rewind_that_fails_leaves_the_turn_and_goes_idle() {
        let agent = Scripted::new(|_| Err(ControlError::Refused { message: "Unsupported control request subtype: rewind_conversation".into(), code: None }));
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        let stop = |s: &Arc<Session>, hub: &Arc<Hub>, agent: &Scripted, text: &str| {
            hub.prompt(s, text.into(), &ui).unwrap();
            agent.sink(0).event(thought("생각"));
            hub.cancel(s, true, &ui).unwrap();
            agent.sink(0).event(cancelled());
        };
        stop(&s, &hub, &agent, "모르는 CLI");
        idle(&s).await;
        agent.set_script(|_| Err(ControlError::Refused { message: "target not found".into(), code: Some("target_not_found".into()) }));
        stop(&s, &hub, &agent, "되감지 못했다는 답");
        idle(&s).await;
        agent.hang.store(true, Ordering::SeqCst);
        stop(&s, &hub, &agent, "답 없는 CLI");
        let t = tokio::time::Instant::now();
        assert!(s.rewind_held());
        idle(&s).await;
        assert!(t.elapsed() >= REWIND_WAIT, "{:?}", t.elapsed());
        assert_eq!(rewinds(&agent).len(), 3);
        assert!(!s.read_after(0).unwrap().iter().any(|e| matches!(e.body, EventBody::TurnRewound(_))));
        let _ = std::fs::remove_dir_all(root);
    }

    /// 답을 기다리는 동안 온 우편함 글은 쉼이 된 뒤에 전한다. 쌓인 글이 있으면 되감지 않고 그 글로 다음 턴
    #[tokio::test]
    async fn mail_waits_for_the_rewind_answer_and_queued_mail_keeps_the_turn() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { .. } => Ok(ControlReply::Rewound { text: None }),
            _ => Err(ControlError::Unsupported),
        });
        *agent.delay.lock().unwrap() = Duration::from_millis(80);
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        let letter = |t: &str| crate::inbox::Letter::new(None, None, porchr_proto::SessionMessageKind::Message, t.into());
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        assert!(s.rewind_held());
        // 답을 기다리는 사이 글이 왔다: 지금은 전하지 않는다
        s.with_inbox(|ib| ib.push(letter("기다리는 사이 온 글"))).unwrap();
        hub.deliver(&s).unwrap();
        assert_eq!(agent.prompts.lock().unwrap().len(), 1, "답 전에는 다음 턴을 열지 않는다");
        s.rewind_settled(REWIND_WAIT).await;
        for _ in 0..100 {
            if agent.prompts.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(agent.prompts.lock().unwrap().last().unwrap(), "기다리는 사이 온 글", "답 뒤에 전했다");
        let evs = s.read_after(0).unwrap();
        let rw = evs.iter().position(|e| matches!(&e.body, EventBody::TurnRewound(r) if r.text == "첫 질문")).expect("에이전트가 글을 주지 않으면 보낸 글");
        let mail = evs.iter().position(|e| matches!(e.body, EventBody::UserMessageChunk(_)) && e.seq > evs[rw].seq);
        assert!(mail.is_some(), "turn_rewound 뒤에 다음 턴");
        agent.sink(0).event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        // 쌓인 글이 있는 채 멈췄다: 되감지 않고 그 글로 다음 턴
        hub.prompt(&s, "쌓인 글이 있을 때".into(), &ui).unwrap();
        agent.sink(0).event(thought("생각"));
        s.with_inbox(|ib| ib.push(letter("쌓인 글"))).unwrap();
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        assert!(!s.rewind_held());
        assert_eq!(agent.prompts.lock().unwrap().last().unwrap(), "쌓인 글");
        assert_eq!(rewinds(&agent).len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    /// 답을 기다리는 동안: 에이전트가 스스로 턴을 열면 앞 턴은 쉼으로 닫고 새 턴 (늦게 온 되감음은 남기지 않고 세션에 알린다), 프로세스가 끝나면 턴 끝을
    /// 또 남기지 않는다. 코어가 그사이 죽었으면 다음 코어는 그 턴을 끊긴 턴으로 보지 않는다
    #[tokio::test]
    async fn an_agent_turn_or_an_exit_while_waiting_does_not_confuse_the_turns() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { .. } => Ok(ControlReply::Rewound { text: None }),
            _ => Err(ControlError::Unsupported),
        });
        *agent.delay.lock().unwrap() = Duration::from_millis(80);
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "하나".into(), &ui).unwrap();
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        let before = s.last_seq();
        agent.sink(0).event(EventBody::AgentMessageChunk(ContentChunk::text("에이전트가 스스로", None)));
        assert!(!s.rewind_held() && s.state() == SessionState::Running && s.turn_start_seq() > before, "새 턴");
        s.rewind_settled(REWIND_WAIT).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(s.state(), SessionState::Running, "새 턴은 그대로 돈다");
        assert!(!s.read_after(0).unwrap().iter().any(|e| matches!(e.body, EventBody::TurnRewound(_))), "늦게 온 되감음은 남기지 않는다");
        assert_eq!(late_notices(&s), 1, "에이전트는 그 글을 모르는데 대화 창에는 남는다고 알린다");
        agent.sink(0).event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        // 답을 기다리는 동안 프로세스가 끝났다 (닫기·지우기: claude는 받아 둔 요청에 답한 뒤 끝날 수 있다)
        hub.prompt(&s, "둘".into(), &ui).unwrap();
        let two = s.turn_start_seq();
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        assert!(s.rewind_held());
        let ends = |s: &Session| s.read_after(0).unwrap().iter().filter(|e| matches!(e.body, EventBody::TurnEnded(_))).count();
        let n = ends(&s);
        agent.sink(0).exited(Some(0));
        assert_eq!(ends(&s), n, "턴 끝을 또 남기지 않는다");
        assert_eq!(s.state(), SessionState::Exited);
        s.rewind_settled(REWIND_WAIT).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(s.state(), SessionState::Exited, "끝난 세션을 쉼으로 되돌리지 않는다");
        let rewound: Vec<u64> = s.read_after(0).unwrap().iter().filter_map(|e| if let EventBody::TurnRewound(r) = &e.body { Some(r.prompt_seq) } else { None }).collect();
        assert_eq!(rewound, [two], "끝난 뒤 온 답이라도 그 뒤 턴이 열리지 않았으면 되감음을 남긴다 (claude는 되감은 갈래를 잇는다)");
        assert_eq!(late_notices(&s), 1, "알림은 앞의 것 하나뿐");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 답을 기다리는 동안 에이전트가 권한을 물었다: 글 출력처럼 에이전트가 스스로 연 턴이다 (앞 턴은 쉼으로 닫고, 새 턴은 에이전트가 열었다)
    #[tokio::test]
    async fn a_permission_request_while_waiting_opens_an_agent_turn() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { .. } => Ok(ControlReply::Rewound { text: None }),
            _ => Err(ControlError::Unsupported),
        });
        *agent.delay.lock().unwrap() = Duration::from_millis(80);
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "하나".into(), &ui).unwrap();
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        assert!(s.rewind_held());
        let request = porchr_proto::PermissionRequest {
            request_id: "p1".into(),
            tool_call: porchr_proto::ToolCallUpdate { tool_call_id: "t".into(), ..Default::default() },
            options: vec![],
            meta: None,
        };
        agent.sink(0).permission_requested(request, serde_json::Value::Null);
        assert!(!s.rewind_held(), "잡아 두기를 푼다");
        assert_eq!(s.state(), SessionState::AwaitingPermission);
        let turn = s.info().turn.expect("턴");
        assert_eq!((turn.opener, turn.stop_reason), (porchr_proto::TurnOpener::Agent, None), "에이전트가 연 새 턴");
        s.rewind_settled(REWIND_WAIT).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(s.state(), SessionState::AwaitingPermission, "늦게 온 답이 새 턴을 쉼으로 되돌리지 않는다");
        assert!(!s.read_after(0).unwrap().iter().any(|e| matches!(e.body, EventBody::TurnRewound(_))), "늦게 온 되감음은 남기지 않는다");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 답이 [`REWIND_WAIT`]보다 늦게 왔다: 시간이 지나면 잡아 두기를 풀고 쉼으로, 그 뒤 "되감았다"고 하면 되감음을 남기지 않고 알린다
    #[tokio::test(start_paused = true)]
    async fn a_rewind_answer_after_the_wait_is_told() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { .. } => Ok(ControlReply::Rewound { text: None }),
            _ => Err(ControlError::Unsupported),
        });
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        *agent.delay.lock().unwrap() = REWIND_WAIT + Duration::from_secs(1);
        hub.prompt(&s, "늦은 답".into(), &ui).unwrap();
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        tokio::time::sleep(REWIND_WAIT + Duration::from_millis(100)).await;
        assert!(!s.rewind_held() && s.state() == SessionState::Idle, "시간이 지나면 쉼");
        assert_eq!(notices(&s, "rewind.late_timeout_notice"), 0);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!s.read_after(0).unwrap().iter().any(|e| matches!(e.body, EventBody::TurnRewound(_))), "늦게 온 되감음은 남기지 않는다");
        assert_eq!(notices(&s, "rewind.late_timeout_notice"), 1, "알린다");
        assert_eq!(late_notices(&s), 0, "다음 턴이 열린 것이 아니다");
        let _ = std::fs::remove_dir_all(root);
    }
    /// 잡아 두기마다 세대가 있다: A의 답을 기다리는 동안 에이전트가 턴을 열어 A가 풀리고, 그 턴이 끝난 뒤 B를 멈춰 잡아 두었는데 A의 늦은 답이
    /// 오면, A의 turn_rewound를 남기지 않고(알리기만) B의 잡아 두기를 풀지 않는다. B의 답이 B를 되감는다. A가 답 없이 시간이 다 되어도 같다
    #[tokio::test(start_paused = true)]
    async fn a_late_answer_does_not_touch_the_next_hold() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { .. } => Ok(ControlReply::Rewound { text: None }),
            _ => Err(ControlError::Unsupported),
        });
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        let stop = |text: &str| {
            hub.prompt(&s, text.into(), &ui).unwrap();
            let seq = s.turn_start_seq();
            agent.sink(0).event(thought("생각"));
            hub.cancel(&s, true, &ui).unwrap();
            agent.sink(0).event(cancelled());
            seq
        };
        let agent_turn = || {
            agent.sink(0).event(EventBody::AgentMessageChunk(ContentChunk::text("에이전트가 스스로", None)));
            agent.sink(0).event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        };
        let rewound = |s: &Session| s.read_after(0).unwrap().iter().filter_map(|e| if let EventBody::TurnRewound(r) = &e.body { Some(r.prompt_seq) } else { None }).collect::<Vec<_>>();
        // A는 400ms 뒤에 되감았다고 답한다, B는 1500ms 뒤에
        *agent.delay.lock().unwrap() = Duration::from_millis(400);
        let _a = stop("A");
        agent_turn();
        *agent.delay.lock().unwrap() = Duration::from_millis(1500);
        let b = stop("B");
        assert!(s.rewind_held());
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(rewound(&s).is_empty(), "A의 늦은 답은 turn_rewound를 남기지 않는다");
        assert_eq!(late_notices(&s), 1, "알리기만");
        assert!(s.rewind_held() && s.state() == SessionState::Running, "B는 아직 답을 기다린다");
        s.rewind_settled(REWIND_WAIT).await;
        idle(&s).await;
        assert_eq!(rewound(&s), [b], "B의 답은 B를 되감는다");
        // C는 답이 없다 (5초 뒤 시간이 다 된다). 3초 뒤 D를 멈추고 D는 2.5초 뒤(C의 시간이 다 된 뒤)에 답한다
        agent.hang.store(true, Ordering::SeqCst);
        let _c = stop("C");
        agent_turn();
        agent.hang.store(false, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(3)).await;
        *agent.delay.lock().unwrap() = Duration::from_millis(2500);
        let d = stop("D");
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert!(s.rewind_held() && s.state() == SessionState::Running, "C가 시간이 다 되어도 D의 잡아 두기는 그대로");
        idle(&s).await;
        assert_eq!(rewound(&s), [b, d]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// 되감을 턴의 끝에는 그 글로 세션 제목을 다시 묻지 않는다. 보낼 때 물어 답을 받지 못했으면 되감은 뒤 다음 질문의 글로 묻는다
    #[tokio::test]
    async fn the_rewound_prompt_is_not_asked_again_for_the_title() {
        let agent = Scripted::new(|r| match r {
            ControlRequest::RewindPrompt { .. } => Ok(ControlReply::Rewound { text: None }),
            ControlRequest::GenerateTitle { .. } => Err(ControlError::NoAnswer),
            _ => Err(ControlError::Unsupported),
        });
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        let titles = |agent: &Scripted| agent.calls().into_iter().filter_map(|r| if let ControlRequest::GenerateTitle { description } = r { Some(description) } else { None }).collect::<Vec<_>>();
        hub.prompt(&s, "되감을 첫 질문".into(), &ui).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(titles(&agent), ["되감을 첫 질문"], "보낼 때 묻는다 (답은 받지 못했다)");
        *agent.delay.lock().unwrap() = Duration::from_millis(60);
        agent.sink(0).event(thought("생각"));
        hub.cancel(&s, true, &ui).unwrap();
        agent.sink(0).event(cancelled());
        assert_eq!(titles(&agent), ["되감을 첫 질문"], "그 턴 끝에 다시 묻지 않는다");
        // 답을 기다리는 사이 온 질문 (rpc의 session.prompt처럼 답까지 기다렸다가 받는다): 그 질문을 보낼 때도 되감은 글로 묻지 않는다
        let next = {
            let (hub, s) = (hub.clone(), s.clone());
            tokio::spawn(async move {
                s.rewind_settled(REWIND_WAIT).await;
                hub.prompt(&s, "다음 질문".into(), &Author::user(None)).unwrap();
            })
        };
        next.await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(titles(&agent), ["되감을 첫 질문", "다음 질문"], "다음 질문의 글로");
        let _ = std::fs::remove_dir_all(root);
    }
}
