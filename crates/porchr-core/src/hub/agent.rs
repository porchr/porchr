//! 에이전트 세션 이어받기와 fork (ADR-0038). 규칙은 [`crate::domain`]에 있고 여기는 그것을 묻고 결정대로 한다.
//!
//! - 띄우기 전의 문은 [`Hub::ensure_process`]의 [`Hub::launch_way`]: fork할 차례면 fork로, 이어 가기면 "하나에만"(다른 세션이 가진 대화)·
//!   기록이 없다·porchr 밖에서 열려 있다면 띄우지 않는다
//! - 턴 끝의 대화 id: fork한 대화가 생기면 `forkAgentSession`을 지우고 가르지 않는다 ([`crate::route`])

#[cfg(test)]
mod tests {
    use crate::adapter::{AgentSink, Author, ControlError, Presence};
    use crate::domain::pair::Pair;
    use crate::hub::control::tests::{hub_with, Scripted};
    use porchr_proto::rpc::{code, AgentSessionOpen};
    use porchr_proto::{EventBody, TurnEnded};

    fn turn_end(sink: &std::sync::Arc<dyn AgentSink>, conversation: &str) {
        sink.conversation(conversation, None);
        sink.event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
    }

    fn last_error(s: &crate::session::Session) -> Option<String> {
        s.read_after(0).unwrap().into_iter().rev().find_map(|e| if let EventBody::Error(x) = e.body { Some(x.message) } else { None })
    }

    fn setup() -> (std::sync::Arc<Scripted>, std::sync::Arc<crate::hub::Hub>, std::path::PathBuf) {
        let agent = Scripted::new(|_| Err(ControlError::Unsupported));
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        (agent, hub, root)
    }

    /// 결정 4·6: 이어 가기 전에 기록과 열린 곳을 본다. 기록이 없으면 MISSING, porchr 밖에서 열려 있으면 OPEN (띄우지 않고 세션에도 같은 글),
    /// 모르면 띄운다. 새 대화는 보지 않는다
    #[tokio::test]
    async fn resuming_is_gated_by_the_record_and_by_who_has_it_open() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        agent.history.lock().unwrap().presence.insert(s.id.clone(), Presence::Absent);
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        let spec = |i: usize| agent.specs.lock().unwrap().get(i).map(|x| (x.agent_session_id.clone(), x.resume, x.fork_from.clone()));
        assert_eq!(spec(0), Some((s.id.clone(), false, None)), "새 대화는 기록을 보지 않는다");
        s.exited(Some(0));

        let e = hub.prompt(&s, "다시".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_MISSING);
        assert!(e.message.contains(&s.id) && e.message.contains("30"), "{}", e.message);
        assert_eq!(last_error(&s).as_deref(), Some(e.message.as_str()), "세션에도 같은 글");
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "띄우지 않는다");

        let at = AgentSessionOpen { pid: 4242, kind: Some("interactive".into()), entrypoint: Some("cli".into()), cwd: Some("/w".into()) };
        {
            let mut h = agent.history.lock().unwrap();
            h.presence.insert(s.id.clone(), Presence::Present);
            h.open = Some([(s.id.clone(), at)].into_iter().collect());
        }
        let e = hub.prompt(&s, "다시".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_OPEN);
        assert!(["4242", "interactive", "cli", "/w", "fork"].iter().all(|w| e.message.contains(w)), "{}", e.message);
        assert_eq!(agent.specs.lock().unwrap().len(), 1);

        // 다른 대화만 열려 있다 / 모른다: 띄운다
        agent.history.lock().unwrap().open = Some(Default::default());
        hub.prompt(&s, "닫았다".into(), &ui).unwrap();
        assert_eq!(spec(1), Some((s.id.clone(), true, None)));
        s.exited(Some(0));
        *agent.history.lock().unwrap() = Default::default();
        hub.prompt(&s, "모른다".into(), &ui).unwrap();
        assert_eq!(spec(2), Some((s.id.clone(), true, None)), "기록·열림을 모르면 띄운다 (CLI가 알린다)");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 결정 3: 두 세션이 같은 대화를 가리키면 나중에 만든 세션이 가지고, 다른 쪽은 띄우지 않는다 (TAKEN, 가진 세션 id)
    #[tokio::test]
    async fn of_two_sessions_on_one_conversation_only_the_later_one_starts() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let cwd = root.join("work");
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        a.set_pair(&Pair::Continue("C".into()));
        b.set_pair(&Pair::Continue("C".into()));
        let (owner, other) = if (a.created_ts, &a.id) > (b.created_ts, &b.id) { (a, b) } else { (b, a) };
        let e = hub.prompt(&other, "질문".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_TAKEN);
        assert!(e.message.contains(&owner.id) && e.message.contains('C'), "{}", e.message);
        assert!(agent.specs.lock().unwrap().is_empty());
        hub.prompt(&owner, "질문".into(), &ui).unwrap();
        assert_eq!(agent.specs.lock().unwrap()[0].agent_session_id, "C");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 결정 5: fork할 차례면 fork로 띄운다 (fork할 대화의 기록이 없으면 MISSING). 첫 턴 끝까지는 띄울 때마다 다시 fork, 첫 턴 끝에
    /// fork한 대화(= 세션 id)가 오면 forkAgentSession을 지우고 가르지 않는다. fork한 대화의 기록이 이미 있으면(첫 턴 도중에 끝났다) 그것을 잇는다
    #[tokio::test]
    async fn a_fork_launches_as_fork_until_its_first_turn_ends() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let cwd = root.join("work");
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        b.set_pair(&Pair::Fork { from: "A".into(), to: b.id.clone() });
        let spec = |i: usize| agent.specs.lock().unwrap().get(i).map(|x| (x.agent_session_id.clone(), x.resume, x.fork_from.clone()));

        agent.history.lock().unwrap().presence.insert("A".into(), Presence::Absent);
        let e = hub.prompt(&b, "질문".into(), &ui).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_MISSING);
        assert!(e.message.contains('A'), "{}", e.message);

        // 다른 곳에서 열려 있어도 fork는 된다 (읽기만 한다)
        {
            let mut h = agent.history.lock().unwrap();
            h.presence.insert("A".into(), Presence::Present);
            h.open = Some([("A".to_string(), AgentSessionOpen { pid: 1, kind: None, entrypoint: None, cwd: None })].into_iter().collect());
        }
        hub.prompt(&b, "질문".into(), &ui).unwrap();
        assert_eq!(spec(0), Some((b.id.clone(), true, Some("A".into()))));
        // 첫 턴 전에 끝났다: 다음에도 fork
        b.exited(Some(0));
        hub.prompt(&b, "다시".into(), &ui).unwrap();
        assert_eq!(spec(1), Some((b.id.clone(), true, Some("A".into()))));
        let n = hub.list().len();
        turn_end(&agent.sink(1), &b.id);
        assert_eq!(b.pair(), Pair::Continue(b.id.clone()), "fork한 대화가 생겼다");
        assert_eq!((b.info().agent_session_id, hub.list().len()), (Some(b.id.clone()), n), "가르지 않는다");
        b.exited(Some(0));
        hub.prompt(&b, "그 뒤".into(), &ui).unwrap();
        assert_eq!(spec(2), Some((b.id.clone(), true, None)), "그 뒤로는 fork한 대화를 잇는다");

        // 첫 턴 도중 끝나 fork한 대화의 기록이 이미 있다: 다시 fork하지 않고 잇는다
        let c = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        c.set_pair(&Pair::Fork { from: "A".into(), to: c.id.clone() });
        agent.history.lock().unwrap().presence.insert(c.id.clone(), Presence::Present);
        hub.prompt(&c, "질문".into(), &ui).unwrap();
        assert_eq!(spec(3), Some((c.id.clone(), true, None)));
        assert_eq!(c.pair(), Pair::Continue(c.id.clone()));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// fork한 세션의 첫 글이 `/clear`: 그 새 대화로 가르고 앞 세션은 다음에도 fork한다
    #[tokio::test]
    async fn a_clear_as_the_first_prompt_of_a_fork_splits_and_keeps_the_fork() {
        let (agent, hub, root) = setup();
        let ui = Author::user(None);
        let b = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        b.set_pair(&Pair::Fork { from: "A".into(), to: b.id.clone() });
        hub.prompt(&b, "/clear".into(), &ui).unwrap();
        let x = uuid::Uuid::new_v4().to_string();
        turn_end(&agent.sink(0), &x);
        assert!(hub.list().iter().any(|i| i.session_id == x), "새 대화로 가른다");
        assert_eq!(b.pair(), Pair::Fork { from: "A".into(), to: b.id.clone() }, "fork는 다음에도");
        std::fs::remove_dir_all(root).unwrap();
    }
}
