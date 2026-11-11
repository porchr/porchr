//! 흐름 (ADR-0036): 단계를 새 맥락의 다음 main 세션으로 넘긴다.
//!
//! - 넘기기를 청하면 보고를 흐름 폴더의 보고 파일에 쓴다. 에이전트가 넘기고 사용자의 문이 켜져 있으면 그 세션에 권한 요청
//!   ([`flow::GATE_PREFIX`])을 내고 답을 기다린다 (승인 · 고쳐서 승인 · 거절). 사용자가 넘기거나 문이 꺼져 있으면 바로 승인이다
//! - 승인한 넘기기는 그 단계의 턴이 끝난 뒤(턴 밖이면 바로) 다음 단계를 띄운다: 같은 폴더에 새 main(권한 모드는 앞 단계 것),
//!   맨 앞에 `flow_handoff` 이벤트, 앞 단계 끝에도 하나, 첫 글은 보고 파일의 글 그대로를 우편함의 전달 길로 (보낸 세션은 앞 단계)
//! - 거절하면 넘기기와 보고 파일을 지우고(첫 단계였으면 흐름도), 답하기 전에 그 턴이 끝나면 닫힌 것으로 지운다
//! - 잠금: 흐름 잠금은 짧게 쥐고, 쥔 채 세션의 `prompt_lock`·우편함을 잡지 않는다

use super::{rpc_err, Hub};
use crate::adapter::{AgentSink, Pending};
use crate::flow::{self, Flow, HandoffRec, StepRec};
use crate::inbox::{HandoffNote, Letter};
use crate::session::{Session, SessionChange};
use crate::store::{self, SessionMeta, SESSION_FORMAT};
use porchr_proto::rpc::{code, FlowGetResult, FlowHandoffResult, FlowStepName, HandoffStatus, PermissionRespondParams, RpcError};
use porchr_proto::{Decision, EventBody, FlowHandoff, FlowInfo, FlowStepRef, HandoffBy, HandoffState, Lang, PermissionResolved, SessionMessageKind};
use std::sync::Arc;
use std::time::Duration;

/// 흐름 파일에 남지 않는 끝난 넘기기(거절·닫힘)를 기억해 두는 수 (기다리는 도구가 읽는다)
const SETTLED_KEEP: usize = 256;

/// 흐름 파일의 넘기기 → 결과
fn result_of(f: &Flow, st: &StepRec, h: &HandoffRec) -> FlowHandoffResult {
    let status = match h.state {
        HandoffState::Awaiting => HandoffStatus::Awaiting,
        HandoffState::Approved => HandoffStatus::Approved,
        HandoffState::Done => HandoffStatus::Done,
        HandoffState::Unknown => HandoffStatus::Unknown,
    };
    let next_session_id = (h.state == HandoffState::Done).then(|| f.file.steps.iter().find(|s| s.index == st.index + 1).map(|s| s.session_id.clone())).flatten();
    FlowHandoffResult {
        handoff_id: h.id.clone(),
        flow_id: f.id().to_string(),
        status,
        from: FlowStepRef { index: st.index, name: st.name.clone(), session_id: st.session_id.clone() },
        next: FlowStepName { index: st.index + 1, name: h.next_step.clone() },
        report_path: f.report_path(st).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        next_session_id,
        edited: h.edited,
        message: None,
    }
}

/// 보고를 고쳤나: 끝의 빈 줄은 보지 않는다 (편집기가 파일 끝에 줄바꿈을 더한다)
fn differs(a: &str, b: &str) -> bool {
    a.trim_end() != b.trim_end()
}

impl Hub {
    fn flow_config_in(&self, lang: Lang) -> Result<crate::config::FlowConfig, RpcError> {
        self.config_in(lang).map(|c| c.flow)
    }

    /// 흐름이 바뀌었다: 모든 연결에 알리고 기다리는 쪽을 깨운다
    fn flow_changed(&self, info: FlowInfo) {
        let _ = self.changes_tx.send(SessionChange::Flow(Box::new(info)));
        self.flow_wake.notify_waiters();
    }

    /// 코어가 뜰 때: 흐름 파일대로 세션에 단계를 붙인다
    pub(super) fn tag_flow_sessions(&self) {
        let tags: Vec<(String, (String, u32, String))> = {
            let flows = self.flows.lock().unwrap();
            flows.map.values().flat_map(|f| f.file.steps.iter().map(move |s| (s.session_id.clone(), (f.id().to_string(), s.index, s.name.clone())))).collect()
        };
        for (sid, tag) in tags {
            if let Some(s) = self.get_session(&sid) {
                s.set_flow(Some(tag));
            }
        }
    }

    fn get_session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    fn is_listed(&self, s: &Arc<Session>) -> bool {
        self.sessions.lock().unwrap().get(&s.id).is_some_and(|x| Arc::ptr_eq(x, s))
    }

    /// `flow.list`
    pub fn flow_list(&self) -> Vec<FlowInfo> {
        self.flows.lock().unwrap().infos()
    }

    /// `flow.get`: 흐름 id(앞부분)나 그 단계 세션으로. 둘 다 없으면 틀과 문만
    pub fn flow_get(&self, key: Option<&str>, session: Option<&Arc<Session>>, lang: Lang) -> Result<FlowGetResult, RpcError> {
        let flow = {
            let flows = self.flows.lock().unwrap();
            match (key, session) {
                (Some(k), _) => Some(flows.find(k).map(Flow::info).ok_or_else(|| rpc_err(code::FLOW_NOT_FOUND, t!("flow.not_found", locale = lang.code(), key = k)))?),
                (None, Some(s)) => flows.of_session(&s.id).map(Flow::info),
                (None, None) => None,
            }
        };
        let cfg = self.flow_config_in(lang)?;
        Ok(FlowGetResult { flow, template: flow::template(&cfg, porchr_client::lang::current()), gate: cfg.gate() })
    }

    /// 넘기기 id → 지금 결과 (흐름 파일에 있으면 그것, 없으면 끝난 거절·닫힘)
    fn handoff_result(&self, handoff_id: &str) -> Option<FlowHandoffResult> {
        if let Some((f, st)) = self.flows.lock().unwrap().of_handoff(handoff_id) {
            return st.handoff.as_ref().map(|h| result_of(f, st, h));
        }
        self.flow_settled.lock().unwrap().get(handoff_id).cloned()
    }

    /// `flow.handoff` (ADR-0036 결정 2~4): 이 단계(`s`, main)의 보고를 쓰고 넘기기를 건다. `agent`: 에이전트가 넘긴다 (문이 켜져 있으면
    /// 사용자에게 묻는다: 그 턴 안이어야 한다). 사용자가 넘기거나 문이 꺼져 있으면 바로 승인이고, 턴 밖이면 바로 다음 단계를 띄운다.
    /// `lang`: 오류 글의 언어 (porchr MCP 서버가 부르면 영어)
    #[allow(clippy::too_many_arguments)]
    pub fn flow_handoff(
        &self,
        s: &Arc<Session>,
        report: String,
        next: Option<&str>,
        step: Option<&str>,
        agent: bool,
        user: &crate::adapter::Author,
        lang: Lang,
    ) -> Result<FlowHandoffResult, RpcError> {
        let loc = lang.code();
        let not_allowed = |m: std::borrow::Cow<str>| rpc_err(code::HANDOFF_NOT_ALLOWED, m);
        if let Some(main) = s.parent_id() {
            return Err(not_allowed(t!("flow.sub_cannot", locale = loc, id = s.id, main = main)));
        }
        if report.trim().is_empty() {
            return Err(not_allowed(t!("flow.empty_report", locale = loc)));
        }
        let cfg = self.flow_config_in(lang)?;
        let gated = agent && cfg.gate();
        if gated && !s.state().in_turn() {
            return Err(not_allowed(t!("flow.not_in_turn", locale = loc)));
        }
        let names = porchr_client::lang::current();
        let template = flow::template(&cfg, names);
        let now = crate::now_ms();
        let handoff_id = format!("h{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let (info, result, request, new_tag) = {
            let mut flows = self.flows.lock().unwrap();
            let existing = flows.of_session(&s.id).map(|f| f.id().to_string());
            let mut f = match &existing {
                Some(id) => flows.map[id].clone(),
                None => {
                    let mut f = Flow::new(&flows.root, s.cwd.clone(), now);
                    f.file.steps.push(StepRec { index: 1, name: flow::first_name(&template, step, names), session_id: s.id.clone(), started_ts: now, report: None, handoff: None });
                    f
                }
            };
            let st = f.step_of(&s.id).cloned().expect("이 세션의 단계");
            if let Some(after) = f.file.steps.iter().find(|x| x.index == st.index + 1) {
                return Err(not_allowed(t!("flow.already_handed_off", locale = loc, index = after.index, name = after.name, id = after.session_id)));
            }
            if let Some(h) = &st.handoff {
                return Err(not_allowed(t!("flow.pending", locale = loc, id = h.id)));
            }
            let (next_step, next_desc) = flow::next_step(&template, &st.name, st.index, next, names);
            let file_name = flow::report_file_name(st.index, &st.name);
            let path = f.dir.join(&file_name);
            let discard = |f: &Flow| {
                if existing.is_none() {
                    let _ = std::fs::remove_dir_all(&f.dir);
                }
            };
            let write = std::fs::create_dir_all(&f.dir).and_then(|_| std::fs::write(&path, &report));
            if let Err(e) = write {
                discard(&f);
                return Err(rpc_err(code::INTERNAL, t!("flow.report_write_failed", locale = loc, path = path.display(), error = e)));
            }
            let h = HandoffRec {
                id: handoff_id.clone(),
                state: if gated { HandoffState::Awaiting } else { HandoffState::Approved },
                by: if agent { HandoffBy::Agent } else { HandoffBy::User },
                client: user.client.clone().filter(|_| !agent),
                gated,
                requested_ts: now,
                approved_ts: (!gated).then_some(now),
                next_step,
                next_desc,
                edited: false,
            };
            {
                let stm = f.step_of_mut(&s.id).expect("이 세션의 단계");
                stm.report = Some(file_name);
                stm.handoff = Some(h.clone());
            }
            if let Err(e) = f.save() {
                discard(&f);
                if existing.is_some() {
                    let _ = std::fs::remove_file(&path);
                }
                return Err(rpc_err(code::INTERNAL, t!("flow.save_failed", locale = loc, error = super::board_cause(&e, lang))));
            }
            let st = f.step_of(&s.id).cloned().expect("이 세션의 단계");
            let request = gated.then(|| flow::gate_request(&f, &st, &h, &report, st.index + 1));
            let result = result_of(&f, &st, &h);
            let new_tag = existing.is_none().then(|| (f.id().to_string(), st.index, st.name.clone()));
            let info = f.info();
            flows.map.insert(f.id().to_string(), f);
            (info, result, request, new_tag)
        };
        if new_tag.is_some() {
            s.set_flow(new_tag);
        }
        plog!("{}", t!("flow.requested", id = handoff_id, session = s.id, flow = info.flow_id, next = result.next.name, gated = gated));
        self.flow_changed(info);
        if let Some(r) = request {
            self.flow_gates.lock().unwrap().insert(handoff_id.clone(), report);
            s.permission_requested(r, serde_json::Value::Null);
            return Ok(result);
        }
        if !s.state().in_turn() {
            self.start_next(s);
        }
        Ok(self.handoff_result(&handoff_id).unwrap_or(result))
    }

    /// `flow.wait`: 넘기기가 사용자의 답을 기다리는 동안 `timeout`까지 기다린다. 그때의 결과
    pub async fn flow_wait(&self, handoff_id: &str, timeout: Duration, lang: Lang) -> Result<FlowHandoffResult, RpcError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let wake = self.flow_wake.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            let r = self.handoff_result(handoff_id).ok_or_else(|| rpc_err(code::FLOW_NOT_FOUND, t!("flow.handoff_not_found", locale = lang.code(), id = handoff_id)))?;
            let now = tokio::time::Instant::now();
            if r.status != HandoffStatus::Awaiting || now >= deadline {
                return Ok(r);
            }
            tokio::select! {
                _ = &mut wake => {}
                _ = tokio::time::sleep_until(deadline.min(now + Duration::from_secs(2))) => {}
            }
        }
    }

    /// 사용자의 문에 답했다 (그 세션의 권한 요청 `porchr-flow-…`): 승인 · 고쳐서 승인(답의 글이 있으면 그것이 새 보고) · 거절(답의 글이 까닭)
    pub(super) fn answer_flow_gate(&self, s: &Arc<Session>, pending: Pending, p: PermissionRespondParams) -> Result<String, RpcError> {
        let handoff_id = flow::gate_handoff(&pending.request_id).unwrap_or_default().to_string();
        let options = pending.permission().map(|x| x.options.clone()).unwrap_or_default();
        let option = match super::choose_option(&options, p.option_id.as_deref(), p.decision) {
            Ok(o) => o,
            Err(e) => {
                s.put_back_pending(pending);
                return Err(e);
            }
        };
        let allow = option.kind.is_allow();
        if allow {
            let replace = (option.option_id == "edit").then(|| p.message.clone()).flatten().filter(|m| !m.trim().is_empty());
            if let Err(e) = self.approve_handoff(&handoff_id, replace) {
                s.put_back_pending(pending);
                return Err(e);
            }
        } else {
            self.drop_handoff(&handoff_id, HandoffStatus::Rejected, p.message.clone());
        }
        s.emit(EventBody::PermissionResolved(PermissionResolved {
            request_id: pending.request_id.clone(),
            decision: if allow { Decision::Allow } else { Decision::Deny },
            option_id: Some(option.option_id),
            by: p.by.unwrap_or_else(|| "client".into()),
            // 고쳐서 승인한 글은 보고 파일과 다음 단계의 첫 글에 남는다
            message: if allow { None } else { p.message },
            sent_message: None,
        }));
        s.resume_if_no_pending();
        if allow && !s.state().in_turn() {
            self.start_next(s);
        }
        Ok(pending.request_id)
    }

    /// 승인: 보고 파일을 (답의 글로 바꾸고) 다시 읽어 확인하고, 고쳤는지 적는다
    fn approve_handoff(&self, handoff_id: &str, replace: Option<String>) -> Result<(), RpcError> {
        let proposed = self.flow_gates.lock().unwrap().get(handoff_id).cloned();
        let info = {
            let mut flows = self.flows.lock().unwrap();
            let (fid, sid) = flows
                .of_handoff(handoff_id)
                .map(|(f, st)| (f.id().to_string(), st.session_id.clone()))
                .ok_or_else(|| rpc_err(code::FLOW_NOT_FOUND, t!("flow.handoff_not_found", id = handoff_id)))?;
            let f = flows.map.get_mut(&fid).expect("찾은 흐름");
            let st = f.step_of(&sid).cloned().expect("찾은 단계");
            let path = f.report_path(&st).unwrap_or_default();
            if let Some(text) = &replace {
                std::fs::write(&path, text).map_err(|e| rpc_err(code::INTERNAL, t!("flow.report_write_failed", path = path.display(), error = e)))?;
            }
            let text = std::fs::read_to_string(&path).map_err(|e| rpc_err(code::INTERNAL, t!("flow.report_read_failed", path = path.display(), error = e)))?;
            if text.trim().is_empty() {
                return Err(rpc_err(code::HANDOFF_NOT_ALLOWED, t!("flow.report_empty", path = path.display())));
            }
            let before = f.clone();
            let edited = proposed.as_deref().is_some_and(|p| differs(p, &text));
            let h = f.step_of_mut(&sid).and_then(|x| x.handoff.as_mut()).expect("찾은 넘기기");
            h.state = HandoffState::Approved;
            h.approved_ts = Some(crate::now_ms());
            h.edited = edited;
            if let Err(e) = f.save() {
                *f = before;
                return Err(rpc_err(code::INTERNAL, t!("flow.save_failed", error = format!("{e:#}"))));
            }
            plog!("{}", t!("flow.approved", id = handoff_id, edited = edited));
            f.info()
        };
        self.flow_gates.lock().unwrap().remove(handoff_id);
        self.flow_changed(info);
        Ok(())
    }

    /// 넘기기를 지운다 (거절, 답하기 전에 닫혔다): 보고 파일도 지우고, 첫 단계뿐인 흐름이면 흐름도 지운다. 기다리는 쪽에는 `status`로
    fn drop_handoff(&self, handoff_id: &str, status: HandoffStatus, message: Option<String>) {
        enum After {
            Changed(FlowInfo),
            Removed(String, String),
        }
        let done = {
            let mut flows = self.flows.lock().unwrap();
            let Some((fid, sid)) = flows.of_handoff(handoff_id).map(|(f, st)| (f.id().to_string(), st.session_id.clone())) else { return };
            let f = flows.map.get_mut(&fid).expect("찾은 흐름");
            let st = f.step_of(&sid).cloned().expect("찾은 단계");
            let mut settled = st.handoff.as_ref().map(|h| result_of(f, &st, h)).expect("찾은 넘기기");
            settled.status = status;
            settled.message = message;
            if let Some(path) = f.report_path(&st) {
                let _ = std::fs::remove_file(path);
            }
            let after = if f.file.steps.len() == 1 {
                let dir = f.dir.clone();
                flows.map.remove(&fid);
                let _ = std::fs::remove_dir_all(&dir);
                After::Removed(fid, sid)
            } else {
                let stm = f.step_of_mut(&sid).expect("찾은 단계");
                stm.handoff = None;
                stm.report = None;
                if let Err(e) = f.save() {
                    plog!("{}", t!("flow.save_failed", error = format!("{e:#}")));
                }
                After::Changed(f.info())
            };
            let mut keep = self.flow_settled.lock().unwrap();
            if keep.len() >= SETTLED_KEEP {
                keep.clear();
            }
            keep.insert(handoff_id.to_string(), settled);
            after
        };
        self.flow_gates.lock().unwrap().remove(handoff_id);
        plog!("{}", t!("flow.dropped", id = handoff_id, status = format!("{status:?}")));
        match done {
            After::Changed(info) => self.flow_changed(info),
            After::Removed(fid, sid) => {
                if let Some(s) = self.get_session(&sid) {
                    s.set_flow(None);
                }
                let _ = self.changes_tx.send(SessionChange::FlowRemoved(fid));
                self.flow_wake.notify_waiters();
            }
        }
    }

    /// 턴이 끝났다 (또는 턴 도중 프로세스가 끝났다): 답하기 전의 넘기기는 닫히고(문 요청은 턴 끝에 닫혔다), 승인한 넘기기는 다음 단계를 띄운다
    pub(crate) fn flow_after_turn(&self, s: &Arc<Session>) {
        let found = {
            let flows = self.flows.lock().unwrap();
            flows.of_session(&s.id).and_then(|f| f.step_of(&s.id)).and_then(|st| st.handoff.as_ref()).map(|h| (h.id.clone(), h.state))
        };
        match found {
            Some((id, HandoffState::Awaiting)) => self.drop_handoff(&id, HandoffStatus::Withdrawn, None),
            Some((_, HandoffState::Approved)) => self.start_next(s),
            _ => {}
        }
    }

    /// 코어가 떴다: 답을 기다리던 넘기기는 닫혔고(그 턴은 끊겼다), 승인한 넘기기는 다음 단계를 띄운다
    pub fn resume_flows(&self) {
        let todo: Vec<(String, HandoffState, String)> = {
            let flows = self.flows.lock().unwrap();
            flows
                .map
                .values()
                .flat_map(|f| f.file.steps.iter())
                .filter_map(|st| st.handoff.as_ref().map(|h| (h.id.clone(), h.state, st.session_id.clone())))
                .filter(|(_, state, _)| matches!(state, HandoffState::Awaiting | HandoffState::Approved))
                .collect()
        };
        for (id, state, sid) in todo {
            match (state, self.get_session(&sid)) {
                (HandoffState::Approved, Some(s)) => self.start_next(&s),
                _ => self.drop_handoff(&id, HandoffStatus::Withdrawn, None),
            }
        }
    }

    /// 승인한 넘기기의 다음 단계를 띄운다: 같은 폴더의 새 main (앞 단계의 권한 모드), 이어짐 이벤트 둘, 첫 글 = 보고 파일의 글 그대로.
    /// 보고를 읽지 못하거나 세션을 만들지 못하면 앞 단계에 오류를 남기고 그대로 둔다 (다음 턴 끝이나 코어가 뜰 때 다시 한다).
    /// 앞 단계를 지웠으면 넘기지 않는다
    fn start_next(&self, prev: &Arc<Session>) {
        let found = {
            let flows = self.flows.lock().unwrap();
            flows.of_session(&prev.id).and_then(|f| {
                let st = f.step_of(&prev.id)?.clone();
                let h = st.handoff.clone().filter(|h| h.state == HandoffState::Approved)?;
                Some((f.id().to_string(), f.report_path(&st).unwrap_or_default(), st, h))
            })
        };
        let Some((flow_id, report_path, st, h)) = found else { return };
        if !self.is_listed(prev) {
            return self.drop_handoff(&h.id, HandoffStatus::Withdrawn, None);
        }
        // 같이 불러도(턴 끝과 프로세스 끝) 한 번만
        if !self.flow_starting.lock().unwrap().insert(h.id.clone()) {
            return;
        }
        let failed = |why: String| {
            let msg = t!("flow.start_failed", id = h.id, error = why).into_owned();
            plog!("{}: {msg}", prev.id);
            prev.emit(EventBody::error(msg));
        };
        let started = (|| {
            let report = match std::fs::read_to_string(&report_path) {
                Ok(t) if !t.trim().is_empty() => t,
                Ok(_) => return Err(t!("flow.report_empty", path = report_path.display()).into_owned()),
                Err(e) => return Err(t!("flow.report_read_failed", path = report_path.display(), error = e).into_owned()),
            };
            let next = self.new_step_session(prev).map_err(|e| format!("{e:#}"))?;
            let to = FlowStepRef { index: st.index + 1, name: h.next_step.clone(), session_id: next.id.clone() };
            let ev = FlowHandoff {
                flow_id: flow_id.clone(),
                from: FlowStepRef { index: st.index, name: st.name.clone(), session_id: prev.id.clone() },
                to: to.clone(),
                by: h.by,
                edited: h.edited,
                report_path: report_path.to_string_lossy().into_owned(),
            };
            // 다음 단계 맨 앞: 이어짐. 그다음 명령 목록 (새 세션처럼)
            next.emit(EventBody::FlowHandoff(ev.clone()));
            if let Some(available_commands) = self.commands.get(&next.agent, &next.cwd) {
                next.note_commands(&available_commands);
                next.emit(EventBody::AvailableCommandsUpdate(porchr_proto::AvailableCommandsUpdate { available_commands }));
            }
            // 앞 단계가 아직 목록에 있을 때만 넣는다 (한 잠금 안에서)
            {
                let mut sessions = self.sessions.lock().unwrap();
                if !sessions.get(&prev.id).is_some_and(|x| Arc::ptr_eq(x, prev)) {
                    drop(sessions);
                    next.mark_removed();
                    let _ = std::fs::remove_dir_all(next.dir());
                    let _ = self.index.remove_session(&next.id);
                    return Ok(None);
                }
                sessions.insert(next.id.clone(), next.clone());
            }
            let info = {
                let mut flows = self.flows.lock().unwrap();
                flows.map.get_mut(&flow_id).map(|f| {
                    f.file.steps.push(StepRec { index: to.index, name: to.name.clone(), session_id: next.id.clone(), started_ts: crate::now_ms(), report: None, handoff: None });
                    if let Some(x) = f.step_of_mut(&prev.id).and_then(|x| x.handoff.as_mut()) {
                        x.state = HandoffState::Done;
                    }
                    if let Err(e) = f.save() {
                        plog!("{}", t!("flow.save_failed", error = format!("{e:#}")));
                    }
                    f.info()
                })
            };
            next.set_flow(Some((flow_id.clone(), to.index, to.name.clone())));
            let _ = self.changes_tx.send(SessionChange::Updated(Box::new(next.info())));
            if let Some(info) = info {
                self.flow_changed(info);
            }
            // 앞 단계 끝: 이어짐
            prev.emit(EventBody::FlowHandoff(ev.clone()));
            let note = HandoffNote {
                flow_id: flow_id.clone(),
                from_index: st.index,
                from_name: st.name.clone(),
                to_index: to.index,
                to_name: to.name.clone(),
                to_desc: h.next_desc.clone(),
                by: h.by,
                gated: h.gated,
                edited: h.edited,
                report_path: ev.report_path.clone(),
            };
            let client = h.client.clone().filter(|_| h.by == HandoffBy::User);
            let letter = Letter { handoff: Some(note), ..Letter::new(Some(prev.id.clone()), client, SessionMessageKind::Handoff, report) };
            if let Err(e) = next.with_inbox(|ib| ib.push(letter)) {
                next.emit(EventBody::error(t!("flow.letter_failed", error = format!("{e:#}")).into_owned()));
            }
            plog!("{}", t!("flow.started", prev = prev.id, next = next.id, flow = flow_id, step = to.index, name = to.name));
            Ok(Some(next))
        })();
        self.flow_starting.lock().unwrap().remove(&h.id);
        match started {
            Ok(Some(next)) => self.deliver_logged(&next),
            Ok(None) => self.drop_handoff(&h.id, HandoffStatus::Withdrawn, None),
            Err(why) => failed(why),
        }
    }

    /// 다음 단계 세션 (목록에는 아직 넣지 않는다): 같은 에이전트·폴더, 앞 단계의 권한 모드와 그 출처, 새 맥락 (부모 없음)
    fn new_step_session(&self, prev: &Arc<Session>) -> anyhow::Result<Arc<Session>> {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = self.paths.sessions_dir().join(&id);
        let (permission_mode, permission_origin) = prev.permission_mode();
        let meta = SessionMeta {
            format: SESSION_FORMAT,
            session_id: id.clone(),
            agent: prev.agent.clone(),
            cwd: prev.cwd.clone(),
            created_ts: crate::now_ms(),
            started: false,
            permission_mode,
            permission_origin,
            turns: 0,
            turn_start_seq: 0,
            title: None,
            agent_session_id: None,
            cleared_from: None,
            cleared_to: vec![],
            parent_session_id: None,
            spawned_by: None,
        };
        let opened = store::write_meta(&dir, &meta).and_then(|_| Session::open(meta, dir.clone(), &self.channels(), self.index.clone()));
        if opened.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = self.index.remove_session(&id);
        }
        opened
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, Answer, Author, ElicitationAnswer, SpawnSpec};
    use porchr_client::paths::Paths;
    use porchr_proto::{ContentChunk, SessionState, TurnEnded};
    use std::sync::Mutex;

    type Sent = Arc<Mutex<Vec<(String, String, Author)>>>;

    #[derive(Default)]
    struct Agent {
        sinks: Mutex<Vec<(String, Arc<dyn AgentSink>)>>,
        sent: Sent,
    }
    struct Proc {
        session: String,
        sent: Sent,
    }
    impl AgentProcess for Proc {
        fn prompt(&self, text: &str, by: &Author) -> anyhow::Result<()> {
            self.sent.lock().unwrap().push((self.session.clone(), text.to_string(), by.clone()));
            Ok(())
        }
        fn respond_permission(&self, _: &Pending, _: &Answer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn respond_elicitation(&self, _: &Pending, _: &ElicitationAnswer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn interrupt(&self, _: &Author) -> anyhow::Result<()> {
            Ok(())
        }
        fn close_input(&self) {}
        fn kill(&self) {}
    }
    impl AgentAdapter for Agent {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual", "auto", "bypassPermissions"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
            self.sinks.lock().unwrap().push((spec.session_id.clone(), sink));
            Ok(Box::new(Proc { session: spec.session_id, sent: self.sent.clone() }))
        }
    }
    impl Agent {
        fn sink(&self, session: &str) -> Arc<dyn AgentSink> {
            self.sinks.lock().unwrap().iter().rev().find(|(s, _)| s == session).map(|(_, k)| k.clone()).expect("띄운 세션")
        }
        fn sent_to(&self, session: &str) -> Vec<(String, Author)> {
            self.sent.lock().unwrap().iter().filter(|(s, _, _)| s == session).map(|(_, t, a)| (t.clone(), a.clone())).collect()
        }
        fn end_turn(&self, session: &str, text: &str) {
            let sink = self.sink(session);
            sink.event(EventBody::AgentMessageChunk(ContentChunk::text(text, Some(format!("m-{text}")))));
            sink.event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        }
    }

    fn setup(config: &str) -> (Paths, std::path::PathBuf, Arc<Agent>, Arc<Hub>) {
        let root = std::env::temp_dir().join(format!("porchr-flow-hub-test-{}", uuid::Uuid::new_v4()));
        let paths = Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") };
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&paths.config, format!("lang = \"ko\"\n{config}")).unwrap();
        porchr_client::lang::pin(Lang::Ko);
        let cwd = root.join("w");
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        let adapter = Arc::new(Agent::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        (paths, cwd, adapter, hub)
    }

    fn user() -> Author {
        Author::user(Some("porchr-cli".into()))
    }

    fn steps(hub: &Hub, s: &Session) -> Vec<(u32, String, String)> {
        hub.flows.lock().unwrap().of_session(&s.id).map(|f| f.file.steps.iter().map(|x| (x.index, x.name.clone(), x.session_id.clone())).collect()).unwrap_or_default()
    }

    fn gate_id(s: &Session) -> String {
        s.info().pending_permissions.iter().map(|p| p.request_id.clone()).find(|id| id.starts_with(flow::GATE_PREFIX)).expect("문 요청")
    }

    fn answer(hub: &Hub, s: &Arc<Session>, option: &str, message: Option<&str>) -> Result<String, RpcError> {
        let p = PermissionRespondParams { session_id: s.id.clone(), request_id: Some(gate_id(s)), option_id: Some(option.into()), decision: None, message: message.map(String::from), by: Some("porchr-ui".into()) };
        hub.respond_permission(s, p, &user())
    }

    #[tokio::test]
    async fn approved_handoff_starts_the_next_main_after_the_turn_with_the_report() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = hub.flow_handoff(&a, "# 보고\n그대로".into(), None, None, true, &user(), Lang::En).unwrap();
        assert_eq!((r.status, r.from.index, r.from.name.as_str(), r.next.index, r.next.name.as_str()), (HandoffStatus::Awaiting, 1, "요청 파악", 2, "분석"));
        assert_eq!(a.state(), SessionState::AwaitingPermission, "문은 그 세션의 답 대기");
        assert_eq!(std::fs::read_to_string(&r.report_path).unwrap(), "# 보고\n그대로", "보고 파일은 그대로");
        assert_eq!(a.info().flow_step, Some(1), "청하면 첫 단계가 된다");
        // 기다리는 쪽은 답이 오면 깬다
        let hub2 = hub.clone();
        let id = r.handoff_id.clone();
        let waiter = tokio::spawn(async move { hub2.flow_wait(&id, Duration::from_secs(10), Lang::En).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        answer(&hub, &a, "approve", None).unwrap();
        let w = waiter.await.unwrap().unwrap();
        assert_eq!((w.status, w.edited), (HandoffStatus::Approved, false));
        assert_eq!(a.state(), SessionState::Running, "답하면 그 턴이 이어진다");
        assert_eq!(steps(&hub, &a).len(), 1, "턴이 끝나기 전에는 다음 단계를 띄우지 않는다");
        ad.end_turn(&a.id, "넘겼다");
        let st = steps(&hub, &a);
        assert_eq!(st.iter().map(|(i, n, _)| (*i, n.as_str())).collect::<Vec<_>>(), [(1, "요청 파악"), (2, "분석")]);
        let b = hub.resolve(&st[1].2).unwrap();
        assert_eq!((b.cwd.clone(), b.parent_id(), b.permission_mode().0.as_deref()), (a.cwd.clone(), None, Some("auto")), "같은 폴더의 main, 앞 단계의 권한 모드");
        assert_eq!((b.info().flow_step, b.info().flow_step_name.as_deref()), (Some(2), Some("분석")));
        let sent = ad.sent_to(&b.id);
        assert_eq!(sent.len(), 1, "다음 main은 보고로 첫 턴을 연다");
        assert!(sent[0].0.starts_with("[porchr] Flow handoff") && sent[0].0.contains("\n# 보고\n그대로\n--- end ---"), "{}", sent[0].0);
        assert_eq!((sent[0].1.by, sent[0].1.session.as_deref()), (porchr_proto::store::InputBy::Agent, Some(a.id.as_str())));
        let kinds = |s: &Session| s.read_after(0).unwrap().iter().map(|e| e.body.kind()).collect::<Vec<_>>();
        assert_eq!(kinds(&b).first(), Some(&"flow_handoff"), "다음 세션 맨 앞");
        let ka = kinds(&a);
        let end = ka.iter().rposition(|k| *k == "turn_ended").unwrap();
        assert!(ka[end..].contains(&"flow_handoff"), "앞 세션은 턴 끝 뒤: {ka:?}");
        let r = hub.flow_wait(&w.handoff_id, Duration::ZERO, Lang::En).await.unwrap();
        assert_eq!((r.status, r.next_session_id.as_deref()), (HandoffStatus::Done, Some(b.id.as_str())));
        // 넘긴 단계는 또 넘기지 못한다, sub도 못 한다
        assert_eq!(hub.flow_handoff(&a, "또".into(), None, None, false, &user(), Lang::En).unwrap_err().code, code::HANDOFF_NOT_ALLOWED);
        let sub = hub.create_in("claude", cwd.join("sub").to_str().unwrap(), None, Some(&b.id)).unwrap();
        assert_eq!(hub.flow_handoff(&sub, "x".into(), None, None, false, &user(), Lang::En).unwrap_err().code, code::HANDOFF_NOT_ALLOWED);
        // 코어를 다시 띄워도 흐름이 남는다
        drop(hub);
        let hub = Hub::load(paths.clone(), vec![Arc::new(Agent::default())], Arc::new(crate::index::NoIndex)).unwrap();
        assert_eq!(hub.resolve(&b.id).unwrap().info().flow_step_name.as_deref(), Some("분석"));
        assert_eq!(hub.flow_list().len(), 1);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn rejecting_the_first_handoff_leaves_no_flow_and_the_turn_goes_on() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = hub.flow_handoff(&a, "보고".into(), Some("설계"), Some("조사"), true, &user(), Lang::En).unwrap();
        assert_eq!((r.from.name.as_str(), r.next.name.as_str()), ("조사", "설계"), "이름은 넘길 때 붙인다");
        let (path, dir) = (std::path::PathBuf::from(&r.report_path), hub.flow_list()[0].path.clone());
        answer(&hub, &a, "reject", Some("더 조사해")).unwrap();
        assert!(hub.flow_list().is_empty() && !std::path::Path::new(&dir).exists(), "첫 단계뿐인 흐름은 지운다");
        assert!(!path.exists() && a.info().flow_id.is_none());
        let settled = hub.handoff_result(&r.handoff_id).unwrap();
        assert_eq!((settled.status, settled.message.as_deref()), (HandoffStatus::Rejected, Some("더 조사해")));
        assert_eq!(a.state(), SessionState::Running, "그 턴이 이어진다");
        ad.end_turn(&a.id, "계속");
        assert_eq!(hub.list().len(), 1, "다음 단계는 없다");
        // 답하기 전에 턴이 끝나면 닫힌다
        hub.prompt(&a, "다시".into(), &user()).unwrap();
        let r = hub.flow_handoff(&a, "보고 2".into(), None, None, true, &user(), Lang::En).unwrap();
        ad.end_turn(&a.id, "멈춤");
        assert_eq!(hub.handoff_result(&r.handoff_id).unwrap().status, HandoffStatus::Withdrawn);
        assert!(a.info().pending_permissions.is_empty() && hub.flow_list().is_empty());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn edit_then_approve_takes_the_new_report_and_the_user_hands_off_at_once() {
        let (paths, cwd, ad, hub) = setup("[flow]\nsteps = [{ name = \"조사\" }, { name = \"구현\", desc = \"Build it.\" }]\n");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = hub.flow_handoff(&a, "초안".into(), None, None, true, &user(), Lang::En).unwrap();
        assert_eq!((r.from.name.as_str(), r.next.name.as_str()), ("조사", "구현"), "설정의 틀");
        answer(&hub, &a, "edit", Some("고친 보고")).unwrap();
        ad.end_turn(&a.id, "넘겼다");
        let b = hub.resolve(&steps(&hub, &a)[1].2).unwrap();
        let first = &ad.sent_to(&b.id)[0].0;
        assert!(first.contains("\n고친 보고\n--- end ---") && first.contains("edited by the user") && first.contains("- This step: Build it."), "{first}");
        assert_eq!(std::fs::read_to_string(&r.report_path).unwrap(), "고친 보고", "보고 파일도 고친 글");
        // 사용자가 직접 넘기면 묻지 않고, 쉬는 세션이면 바로
        ad.end_turn(&b.id, "끝");
        assert_eq!(b.state(), SessionState::Idle);
        let r = hub.flow_handoff(&b, "사용자 보고".into(), Some("마무리"), None, false, &user(), Lang::Ko).unwrap();
        assert_eq!((r.status, r.next.index, r.next.name.as_str()), (HandoffStatus::Done, 3, "마무리"));
        let c = hub.resolve(r.next_session_id.as_deref().unwrap()).unwrap();
        let (text, by) = ad.sent_to(&c.id)[0].clone();
        assert!(text.contains("handed off by the user") && text.contains("\n사용자 보고\n"), "{text}");
        assert_eq!((by.by, by.client.as_deref()), (porchr_proto::store::InputBy::User, Some("porchr-cli")));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn without_the_gate_an_agent_handoff_is_approved_at_once() {
        let (paths, cwd, ad, hub) = setup("[flow]\ngate = false\n");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = hub.flow_handoff(&a, "보고".into(), None, None, true, &user(), Lang::En).unwrap();
        assert_eq!(r.status, HandoffStatus::Approved);
        assert!(a.info().pending_permissions.is_empty(), "묻지 않는다");
        ad.end_turn(&a.id, "넘겼다");
        assert_eq!(steps(&hub, &a).len(), 2);
        let b = steps(&hub, &a)[1].2.clone();
        assert!(ad.sent_to(&b)[0].0.contains("without asking the user"));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_approved_handoff_survives_a_core_restart() {
        let (paths, cwd, _ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        hub.flow_handoff(&a, "보고".into(), None, None, true, &user(), Lang::En).unwrap();
        answer(&hub, &a, "approve", None).unwrap();
        // 턴이 끝나기 전에 코어가 죽었다
        drop(hub);
        let ad = Arc::new(Agent::default());
        let hub = Hub::load(paths.clone(), vec![ad.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        hub.resume_flows();
        let a = hub.resolve(&a.id).unwrap();
        let st = steps(&hub, &a);
        assert_eq!(st.len(), 2, "다시 뜨면 승인한 넘기기의 다음 단계를 띄운다");
        assert!(ad.sent_to(&st[1].2)[0].0.contains("\n보고\n"));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }
}
