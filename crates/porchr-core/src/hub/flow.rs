//! 흐름: 단계를 새 맥락의 다음 main 세션으로 넘긴다.
//!
//! - 넘기기를 청하면 보고를 흐름 폴더의 보고 파일에 쓴다. 에이전트가 넘기고 사용자의 문이 켜져 있으면 그 세션에 권한 요청
//!   ([`flow::GATE_PREFIX`])을 내고 답을 기다린다 (승인 · 고쳐서 승인 · 거절). 사용자가 넘기거나 문이 꺼져 있으면 바로 승인이다
//! - 승인한 넘기기는 그 단계의 턴이 끝난 뒤(턴 밖이면 바로) 다음 단계를 띄운다: 같은 폴더에 새 main(권한 모드는 앞 단계 것),
//!   맨 앞에 `flow_handoff` 이벤트, 앞 단계 끝에도 하나, 첫 글은 보고 파일의 글 그대로를 우편함의 전달 길로 (보낸 세션은 앞 단계)
//! - 다음 단계 세션 id는 띄우기 전에 흐름 파일에 먼저 적고, 첫 글을 우편함에 넣은 뒤에 넘김을 끝낸 것으로 적는다: 그 사이 코어가
//!   죽으면 다시 뜰 때 그 세션을 잇는다 (첫 글을 잃거나 다음 단계가 둘 생기지 않게)
//! - 거절하면 넘기기와 보고 파일을 지우고(첫 단계뿐이었으면 흐름도), 답하기 전에 그 턴이 끝나면 닫힌 것으로 지운다
//! - 흐름 끝: 사용자가 끝낸다(`flow.end`, 흐름 파일의 `endedTs`). 끝난 흐름에서는 에이전트가 넘기지 못하고, 사용자가 넘기면 다시 열린다
//! - 잠금: 흐름 잠금은 짧게 쥐고, 쥔 채 세션의 `prompt_lock`·우편함·세션 목록을 잡지 않는다

use super::Hub;
use crate::adapter::Pending;
use crate::domain::sub::Choice;
use crate::fault::{Cause, Fault, Kind};
use crate::flow::{self, Flow, HandoffRec, StepRec};
use crate::inbox::{HandoffNote, Letter};
use crate::session::{Session, SessionChange};
use crate::store::{self, SessionMeta, SESSION_FORMAT};
use porchr_proto::rpc::{code, FlowGetResult, FlowHandoffResult, FlowStepName, HandoffStatus, PermissionRespondParams};
use porchr_proto::{Decision, EventBody, FlowHandoff, FlowInfo, FlowStepRef, HandoffBy, HandoffState, PermissionResolved, SessionMessageKind};
use std::sync::Arc;
use std::time::Duration;

mod system;
pub(crate) use system::FlowSystem;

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

/// 다음 단계 띄우기의 끝
enum Start {
    /// 띄웠다 (첫 글을 전한다)
    Started(Arc<Session>),
    /// 할 것이 없다 (다른 쪽이 이미 띄웠거나 넘기기가 없어졌다)
    Nothing,
    /// 넘기지 않는다: 넘기기를 닫는다 (앞 단계에 남길 글)
    Drop(Option<String>),
    /// 이번에는 못 했다: 승인한 채로 두고 앞 단계에 오류를 남긴다 (다음 턴 끝이나 코어가 뜰 때 다시 한다)
    Retry(String),
}

impl Hub {
    /// 흐름 설정 (읽지 못하면 기본: 틀 없음·문 켬)
    fn flow_config(&self) -> crate::config::FlowConfig {
        self.config().map(|c| c.flow).unwrap_or_default()
    }

    /// 흐름이 바뀌었다: 모든 연결에 알리고 기다리는 쪽을 깨운다
    fn flow_changed(&self, info: FlowInfo) {
        let _ = self.changes_tx.send(SessionChange::Flow(Box::new(info)));
        self.flow.wake();
    }

    /// 코어가 뜰 때: 흐름 파일대로 세션에 단계를 붙인다 (`/clear` 앞에 쓰던 세션도 그 단계)
    pub(super) fn tag_flow_sessions(&self) {
        let tags: Vec<(String, (String, u32, String))> = self.flow.with(|flows| {
            flows
                .map
                .values()
                .flat_map(|f| f.file.steps.iter().flat_map(move |s| std::iter::once(&s.session_id).chain(s.earlier_sessions.iter()).map(move |id| (id.clone(), (f.id().to_string(), s.index, s.name.clone())))))
                .collect()
        });
        for (sid, tag) in tags {
            if let Some(s) = self.get_session(&sid) {
                s.set_flow(Some(tag));
            }
        }
    }

    fn get_session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    /// 목록에 있고 지우는 중이 아닌 세션인가 (porchr#25)
    fn is_listed(&self, s: &Arc<Session>) -> bool {
        super::live_in(&self.sessions.lock().unwrap(), s)
    }

    /// 이 실행을 띄울 때 사용자의 문이 켜져 있었나 (그 프로세스의 묻지 않는 도구에 `flow_handoff`가 있다)
    fn launched_with_gate(&self, launch_id: Option<&str>) -> bool {
        launch_id.is_some_and(|l| self.flow.launch_gated(l))
    }

    /// `flow.list`
    pub fn flow_list(&self) -> Vec<FlowInfo> {
        self.flow.with(|flows| flows.infos())
    }

    /// `flow.get`: 흐름 id(앞부분)나 그 단계 세션으로. 둘 다 없으면 틀과 문만
    pub fn flow_get(&self, key: Option<&str>, session: Option<&Arc<Session>>) -> Result<FlowGetResult, Fault> {
        let flow = self.flow.with(|flows| match (key, session) {
            (Some(k), _) => flows.find(k).map(Flow::info).map(Some).ok_or_else(|| Fault::from(Kind::FlowNotFound { key: k.into() })),
            (None, Some(s)) => Ok(flows.of_session(&s.id).map(Flow::info)),
            (None, None) => Ok(None),
        })?;
        let cfg = self.config()?.flow;
        let template = flow::template(&cfg);
        let limit = flow::limit_without_allow(&cfg, &template);
        let max_steps_without_allow = Some(limit.map_or(porchr_proto::StepLimit::UNLIMITED, porchr_proto::StepLimit::Steps));
        Ok(FlowGetResult { flow, max_steps_without_allow, max_steps: limit.unwrap_or(0), template, gate: cfg.gate() })
    }

    /// `flow.end`: 사용자가 흐름을 끝낸다 (`reopen`이면 다시 연다). 흐름 id(앞부분)나 그 단계 세션으로. 이미 그 상태면 그대로 답한다.
    /// 답을 기다리거나 승인한 넘기기가 있으면 끝내지 않는다 (먼저 답하거나 다음 단계가 뜨길 기다린다)
    pub fn flow_end(&self, key: Option<&str>, session: Option<&Arc<Session>>, reopen: bool) -> Result<FlowInfo, Fault> {
        // 이미 그 상태면 알리지 않는다 (`changed`)
        let (info, changed) = self.flow.with(|flows| -> Result<_, Fault> {
            let id = match (key, session) {
                (Some(k), _) => flows.find(k).map(|f| f.id().to_string()).ok_or_else(|| Fault::from(Kind::FlowNotFound { key: k.into() }))?,
                (None, Some(s)) => flows.of_session(&s.id).map(|f| f.id().to_string()).ok_or_else(|| Fault::from(Kind::SessionNotInFlow { id: s.id.clone() }))?,
                (None, None) => return Err(Kind::FlowEndWhich.into()),
            };
            let f = flows.map.get_mut(&id).expect("찾은 흐름");
            if !reopen {
                if let Some(st) = f.file.steps.iter().find(|s| s.handoff.as_ref().is_some_and(|h| matches!(h.state, HandoffState::Awaiting | HandoffState::Approved))) {
                    return Err(Kind::FlowEndPending { index: st.index, name: st.name.clone() }.into());
                }
            }
            if f.file.ended_ts.is_some() != reopen {
                return Ok((f.info(), false));
            }
            let before = f.clone();
            f.file.ended_ts = (!reopen).then(crate::now_ms);
            if let Err(e) = f.save() {
                *f = before;
                return Err(Kind::FlowSaveFailed(Cause::io(&e)).into());
            }
            match reopen {
                true => plog!("{}", t!("flow.reopened_log", flow = id, by = "flow.end")),
                false => plog!("{}", t!("flow.ended_log", flow = id)),
            }
            Ok((f.info(), true))
        })?;
        if changed {
            self.flow_changed(info.clone());
        }
        Ok(info)
    }

    /// 넘기기 id → 지금 결과 (흐름 파일에 있으면 그것, 없으면 끝난 거절·닫힘)
    fn handoff_result(&self, handoff_id: &str) -> Option<FlowHandoffResult> {
        let found = self.flow.with(|flows| flows.of_handoff(handoff_id).map(|(f, st)| st.handoff.as_ref().map(|h| result_of(f, st, h))));
        found.unwrap_or_else(|| self.flow.settled(handoff_id))
    }

    fn awaiting(&self, handoff_id: &str) -> bool {
        self.handoff_result(handoff_id).is_some_and(|r| r.status == HandoffStatus::Awaiting)
    }

    /// `flow.handoff`: 이 단계(`s`, main)의 보고를 쓰고 넘기기를 건다. `agent`: 에이전트가 넘긴다 (문이 켜져 있으면
    /// 사용자에게 묻는다: 그 턴 안이어야 한다). 사용자가 넘기거나 문이 꺼져 있으면 바로 승인이고, 턴 밖이면 바로 다음 단계를 띄운다.
    /// `pick`: 다음 단계의 에이전트(없으면 이 단계의 것)와 모델·effort (에이전트가 고른 모델·effort는 그 단계에만). `leave_background`: 에이전트가 남은
    /// 백그라운드 작업을 두고 넘긴다고 밝혔다. `launch_id`: porchr MCP 서버가 준 실행 id (띄울 때 문이 켜져 있었으면 지금 꺼져 있어도 묻는다)
    #[allow(clippy::too_many_arguments)]
    pub fn flow_handoff(
        &self,
        s: &Arc<Session>,
        report: String,
        next: Option<&str>,
        step: Option<&str>,
        mut pick: crate::spec::Pick,
        agent: bool,
        leave_background: bool,
        launch_id: Option<&str>,
        user: &crate::adapter::Author,
    ) -> Result<FlowHandoffResult, Fault> {
        // 지우는 중인 세션은 넘기지 않는다 (porchr#25). 에이전트 길은 실행 id로 찾을 때 막고, 사용자가 부르는 길(`porchr handoff`)은 여기서:
        // 흐름 폴더·보고 파일을 쓰지 않게
        if s.deleting() {
            return Err(Kind::Deleting { id: s.id.clone() }.into());
        }
        if let Some(main) = s.parent_id() {
            return Err(Kind::HandoffSubCannot { id: s.id.clone(), main }.into());
        }
        if report.trim().is_empty() {
            return Err(Kind::HandoffEmptyReport.into());
        }
        if !pick.is_empty() {
            // 띄울 때가 아니라 지금 본다: 넘기는 쪽이 고쳐서 다시 부를 수 있게
            let adapter = self.picked_agent(pick.agent.as_deref().unwrap_or(&s.agent), &s.agent)?;
            let name = adapter.name();
            pick.agent = pick.agent.map(|_| name.to_string());
            Self::check_spec(adapter.as_ref(), pick.model.as_deref(), pick.effort.as_deref())?;
            if agent {
                self.check_known_model(name, pick.model.as_deref())?;
            }
            // 모델을 고르지 않았으면 다음 단계가 쓸 모델로 (설정 파일의 흐름 단계 값까지)
            let model = pick.model.clone().or_else(|| self.step_defaults(s, name).1.model().map(String::from));
            match agent {
                true => self.check_pick_effort(name, model.as_deref(), pick.effort.as_deref())?,
                false => self.check_effort_for_model(name, model.as_deref(), pick.effort.as_deref())?,
            }
        }
        let cfg = self.config()?.flow;
        // 띄울 때 문이 켜져 있었으면 그 프로세스는 묻지 않고 부른다: 지금 꺼져 있어도 사용자에게 묻는다
        let gated = agent && (cfg.gate() || self.launched_with_gate(launch_id));
        if gated && !s.state().in_turn() {
            return Err(Kind::HandoffNotInTurn.into());
        }
        // 이 단계에 아직 도는 일이 있으면 넘기지 않는다: 넘긴 뒤 sub의 끝 보고나 쌓인 글이 앞 단계 main의 턴을 다시 열어 같은 폴더에서
        // 다음 단계와 같이 일하게 된다
        let mine = self.subs_of(s);
        // 마지막 백그라운드 작업이 막 끝난 sub도 도는 것으로 센다: 곧 스스로 턴을 열고 그 끝을 이 단계에 보고한다
        let strict = agent && !leave_background;
        let subs = mine.iter().filter(|c| c.state().in_turn() || c.info().queued_messages > 0 || (strict && c.tasks_just_ended())).count();
        let queued = s.info().queued_messages;
        if subs > 0 || queued > 0 {
            return Err(Kind::HandoffBusy { subs, queued: queued as usize }.into());
        }
        // 남은 백그라운드 작업도 같다: 끝나면 그 세션의 에이전트가 스스로 턴을 연다. 끝나지 않는 작업(개발 서버 등)이 있어 두고 넘긴다고 밝히면
        // 넘긴다. 사용자가 넘기면 묻지 않는다 (목록에 남은 작업이 보인다)
        let left: Vec<String> = std::iter::once(s)
            .chain(&mine)
            .map(|c| (c, c.background_task_names()))
            .filter(|(_, names)| agent && !names.is_empty())
            .map(|(c, names)| format!("{} ({})", c.id.get(..8).unwrap_or(&c.id), names.join(", ")))
            .collect();
        let left = (!left.is_empty()).then(|| left.join(", "));
        if let Some(tasks) = left.clone().filter(|_| strict) {
            return Err(Kind::HandoffBackground { tasks }.into());
        }
        let template = flow::template(&cfg);
        let limit = flow::limit_without_allow(&cfg, &template);
        let now = crate::now_ms();
        let handoff_id = format!("h{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let (info, result, request, new_tag) = self.flow.with(|flows| -> Result<_, Fault> {
            let existing = flows.of_session(&s.id).map(|f| f.id().to_string());
            let mut f = match &existing {
                Some(id) => flows.map[id].clone(),
                None => {
                    let mut f = Flow::new(&flows.root, s.cwd.clone(), now);
                    let name = flow::first_name(&template, step);
                    f.file.steps.push(StepRec { index: 1, name, session_id: s.id.clone(), started_ts: now, earlier_sessions: vec![], report: None, handoff: None });
                    f
                }
            };
            let st = f.step_of(&s.id).cloned().expect("이 세션의 단계");
            // `/clear` 앞의 세션: 이 단계는 갈린 새 세션이 잇는다
            if st.session_id != s.id {
                return Err(Kind::HandoffClearedAway { id: st.session_id.clone() }.into());
            }
            if let Some(after) = f.file.steps.iter().find(|x| x.index == st.index + 1) {
                return Err(Kind::HandoffAlreadyDone { index: after.index, name: after.name.clone(), id: after.session_id.clone() }.into());
            }
            if let Some(h) = &st.handoff {
                return Err(Kind::HandoffPending { id: h.id.clone() }.into());
            }
            // 사용자가 끝낸 흐름: 에이전트는 넘기지 못한다 (묻지도 않는다). 사용자가 넘기면 다시 열린다 (넘기기와 같이 적는다)
            if f.file.ended_ts.is_some() {
                if agent {
                    return Err(Kind::HandoffFlowEnded.into());
                }
                f.file.ended_ts = None;
                plog!("{}", t!("flow.reopened_log", flow = f.id(), by = "flow.handoff"));
            }
            // 묻지 않는 넘기기는 상한까지만: 넘기기가 끝없이 이어지지 않게 (틀만 정했으면 그 단계 수, 지금까지처럼)
            if let Some(n) = limit.filter(|n| agent && !gated && st.index >= *n) {
                // 어느 설정이 막았나: 틀의 단계 수가 상한이면 틀 (max_steps_without_allow가 더 커도)
                return Err(Fault::from(match !template.is_empty() && n as usize == template.len() {
                    true => Kind::HandoffPastTemplate { n },
                    false => Kind::HandoffPastLimit { index: st.index, n },
                }));
            }
            let (next_step, next_desc) = flow::next_step(&template, &st.name, st.index, next);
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
                return Err(Kind::ReportWriteFailed { path: path.display().to_string(), error: e.to_string() }.into());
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
                next_agent: pick.agent.clone(),
                next_model: pick.model.clone(),
                next_effort: pick.effort.clone(),
                edited: false,
                next_session_id: None,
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
                return Err(Kind::FlowSaveFailed(Cause::io(&e)).into());
            }
            let st = f.step_of(&s.id).cloned().expect("이 세션의 단계");
            let request = gated.then(|| flow::gate_request(&f, &st, &h, &report, st.index + 1, left.as_deref()));
            let result = result_of(&f, &st, &h);
            let new_tag = existing.is_none().then(|| (f.id().to_string(), st.index, st.name.clone()));
            let info = f.info();
            flows.map.insert(f.id().to_string(), f);
            Ok((info, result, request, new_tag))
        })?;
        if new_tag.is_some() {
            s.set_flow(new_tag);
        }
        plog!("{}", t!("flow.requested", id = handoff_id, session = s.id, flow = info.flow_id, next = result.next.name, gated = gated));
        self.flow_changed(info);
        // 에이전트가 낸 보고: 넘길 때 고쳤는지 맞대 본다
        if agent {
            self.flow.propose(&handoff_id, report);
        }
        if let Some(r) = request {
            // 턴을 열지 않는 길로 넣는다. 그 사이 턴이 끝났으면 넘기기도 닫는다
            if !s.add_turn_request(r) {
                self.drop_handoff(&handoff_id, HandoffStatus::Withdrawn, None);
                return Ok(self.handoff_result(&handoff_id).unwrap_or(result));
            }
            return Ok(result);
        }
        if !s.state().in_turn() {
            self.start_next(s);
        }
        Ok(self.handoff_result(&handoff_id).unwrap_or(result))
    }

    /// `flow.wait`: 넘기기가 사용자의 답을 기다리는 동안 `timeout`까지 기다린다. 그때의 결과
    pub async fn flow_wait(&self, handoff_id: &str, timeout: Duration) -> Result<FlowHandoffResult, Fault> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let wake = self.flow.woken();
            tokio::pin!(wake);
            wake.as_mut().enable();
            let r = self.handoff_result(handoff_id).ok_or_else(|| Fault::from(Kind::HandoffNotFound { id: handoff_id.into() }))?;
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

    /// `flow.wait`를 부른 쪽이 기다리는 도중에 연결을 닫았다 (도구 호출을 거뒀다, `porchr handoff --agent`가 끝났다): 아직 답을
    /// 기다리면 넘기기와 문을 거둔다. 에이전트가 모르는 사이에 나중의 승인으로 다음 단계가 생기지 않게
    pub fn flow_abandon(&self, handoff_id: &str) {
        if self.awaiting(handoff_id) {
            self.drop_handoff(handoff_id, HandoffStatus::Withdrawn, None);
        }
    }

    /// 사용자의 문에 답했다 (그 세션의 권한 요청 `porchr-flow-…`): 승인 · 고쳐서 승인(답의 글이 있으면 그것이 새 보고) · 거절(답의 글이 까닭)
    pub(super) fn answer_flow_gate(&self, s: &Arc<Session>, pending: Pending, p: PermissionRespondParams) -> Result<String, Fault> {
        let handoff_id = flow::gate_handoff(&pending.request_id).unwrap_or_default().to_string();
        let options = pending.permission().map(|x| x.options.clone()).unwrap_or_default();
        let option = match super::choose_option(&options, p.option_id.as_deref(), p.decision) {
            Ok(o) => o,
            Err(e) => {
                s.put_back_pending(pending);
                return Err(e);
            }
        };
        // 넘기기가 이미 없다 (그 사이 턴이 끝났다): 문을 되돌리지 않고 닫는다
        if !self.awaiting(&handoff_id) {
            return Err(self.gate_gone(s, pending));
        }
        let allow = option.kind.is_allow();
        if allow {
            let replace = (option.option_id == "edit").then(|| p.message.clone()).flatten().filter(|m| !m.trim().is_empty());
            match self.approve_handoff(&handoff_id, replace) {
                Ok(()) => {}
                Err(e) if e.code == code::FLOW_NOT_FOUND => return Err(self.gate_gone(s, pending)),
                Err(e) => {
                    s.put_back_pending(pending);
                    return Err(e);
                }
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
            sent_after_turn: false,
        }));
        s.resume_if_no_pending();
        if allow && !s.state().in_turn() {
            self.start_next(s);
        }
        Ok(pending.request_id)
    }

    /// 답했지만 넘기기가 이미 닫혔다: 문을 닫힌 것으로 남기고 그렇다고 답한다 (답도 기록과 같은 글)
    fn gate_gone(&self, s: &Arc<Session>, pending: Pending) -> Fault {
        let why = t!("flow.gate_closed").into_owned();
        s.emit(EventBody::PermissionResolved(PermissionResolved {
            request_id: pending.request_id,
            decision: Decision::Cancelled,
            option_id: None,
            by: "core".into(),
            message: Some(why.clone()),
            sent_message: None,
            sent_after_turn: false,
        }));
        s.resume_if_no_pending();
        Fault::recorded(code::FLOW_NOT_FOUND, "gate_closed", why)
    }

    /// 승인: 보고 파일을 (답의 글로 바꾸고) 다시 읽어 확인하고, 고쳤는지 적는다. 답을 기다리는 넘기기만
    fn approve_handoff(&self, handoff_id: &str, replace: Option<String>) -> Result<(), Fault> {
        let proposed = self.flow.proposed(handoff_id);
        let gone = || Fault::from(Kind::HandoffNotFound { id: handoff_id.into() });
        let info = self.flow.with(|flows| -> Result<_, Fault> {
            let (fid, sid) = flows
                .of_handoff(handoff_id)
                .filter(|(_, st)| st.handoff.as_ref().is_some_and(|h| h.state == HandoffState::Awaiting))
                .map(|(f, st)| (f.id().to_string(), st.session_id.clone()))
                .ok_or_else(gone)?;
            let f = flows.map.get_mut(&fid).expect("찾은 흐름");
            let st = f.step_of(&sid).cloned().expect("찾은 단계");
            let path = f.report_path(&st).unwrap_or_default();
            if let Some(text) = &replace {
                std::fs::write(&path, text).map_err(|e| Fault::from(Kind::ReportWriteFailed { path: path.display().to_string(), error: e.to_string() }))?;
            }
            let text = std::fs::read_to_string(&path).map_err(|e| Fault::from(Kind::ReportReadFailed { path: path.display().to_string(), error: e.to_string() }))?;
            if text.trim().is_empty() {
                return Err(Kind::ReportEmpty { path: path.display().to_string() }.into());
            }
            let before = f.clone();
            let edited = proposed.as_deref().is_some_and(|p| differs(p, &text));
            let h = f.step_of_mut(&sid).and_then(|x| x.handoff.as_mut()).expect("찾은 넘기기");
            h.state = HandoffState::Approved;
            h.approved_ts = Some(crate::now_ms());
            h.edited = edited;
            if let Err(e) = f.save() {
                *f = before;
                return Err(Kind::FlowSaveFailed(Cause::any(&e)).into());
            }
            plog!("{}", t!("flow.approved", id = handoff_id, edited = edited));
            Ok(f.info())
        })?;
        self.flow_changed(info);
        Ok(())
    }

    /// 넘기기를 지운다 (거절, 답하기 전에 닫혔다): 보고 파일도 지우고, 첫 단계뿐인 흐름이면 흐름도 지운다. 문이 아직 열려 있으면 닫는다.
    /// 기다리는 쪽에는 `status`로
    fn drop_handoff(&self, handoff_id: &str, status: HandoffStatus, message: Option<String>) {
        enum After {
            Changed(FlowInfo),
            Removed(String),
        }
        let Some((done, sid)) = self.flow.with(|flows| {
            let (fid, sid) = flows.of_handoff(handoff_id).map(|(f, st)| (f.id().to_string(), st.session_id.clone()))?;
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
                After::Removed(fid)
            } else {
                let stm = f.step_of_mut(&sid).expect("찾은 단계");
                stm.handoff = None;
                stm.report = None;
                if let Err(e) = f.save() {
                    plog!("{}", t!("flow.save_failed", error = format!("{e:#}")));
                }
                After::Changed(f.info())
            };
            self.flow.settle(handoff_id, settled);
            Some((after, sid))
        }) else {
            return;
        };
        self.flow.forget_proposed(handoff_id);
        plog!("{}", t!("flow.dropped", id = handoff_id, status = format!("{status:?}")));
        let s = self.get_session(&sid);
        if let Some(s) = &s {
            s.withdraw_request(&format!("{}{handoff_id}", flow::GATE_PREFIX), &t!("flow.gate_withdrawn"));
        }
        match done {
            After::Changed(info) => self.flow_changed(info),
            After::Removed(fid) => {
                if let Some(s) = &s {
                    s.set_flow(None);
                }
                let _ = self.changes_tx.send(SessionChange::FlowRemoved(fid));
                self.flow.wake();
            }
        }
    }

    /// 턴이 끝났다 (또는 턴 도중 프로세스가 끝났다): 답하기 전의 넘기기는 닫히고(문 요청은 턴 끝에 닫혔다), 승인한 넘기기는 다음 단계를 띄운다
    pub(crate) fn flow_after_turn(&self, s: &Arc<Session>) {
        let found = self.flow.with(|flows| {
            flows.of_session(&s.id).and_then(|f| f.step_of(&s.id)).and_then(|st| st.handoff.as_ref()).map(|h| (h.id.clone(), h.state))
        });
        match found {
            Some((id, HandoffState::Awaiting)) => self.drop_handoff(&id, HandoffStatus::Withdrawn, None),
            // 거절하며 쓴 말이 이 단계를 잇는다: 그 말로 연 턴이 끝난 뒤에 띄운다 (두 단계가 같은 폴더에서 같이 일하지 않게)
            Some((_, HandoffState::Approved)) if s.with_inbox(|ib| ib.rejection().is_some()) => {}
            Some((_, HandoffState::Approved)) => self.start_next(s),
            _ => {}
        }
    }

    /// 코어가 떴다: 답을 기다리던 넘기기는 닫혔고(그 턴은 끊겼다), 승인한 넘기기는 다음 단계를 띄운다 (띄우다 끊겼으면 그 세션을 잇는다)
    pub fn resume_flows(&self) {
        let todo: Vec<(String, HandoffState, String)> = self.flow.with(|flows| {
            flows
                .map
                .values()
                .flat_map(|f| f.file.steps.iter())
                .filter_map(|st| st.handoff.as_ref().map(|h| (h.id.clone(), h.state, st.session_id.clone())))
                .filter(|(_, state, _)| matches!(state, HandoffState::Awaiting | HandoffState::Approved))
                .collect()
        });
        for (id, state, sid) in todo {
            match (state, self.get_session(&sid)) {
                // 거절하며 쓴 말이 기다리면 곧 그 말로 턴이 열린다: 그 턴이 끝나면 띄운다
                (HandoffState::Approved, Some(s)) if s.with_inbox(|ib| ib.rejection().is_some()) => {}
                (HandoffState::Approved, Some(s)) => self.start_next(&s),
                _ => self.drop_handoff(&id, HandoffStatus::Withdrawn, None),
            }
        }
    }

    /// `/clear`로 갈린 세션이 흐름의 단계면 새 세션이 그 단계를 잇는다 (흐름 파일의 그 단계 세션을 바꾸고 앞 세션은 `earlierSessions`에)
    pub(super) fn flow_follow_clear(&self, old: &Session, new: &Arc<Session>) {
        let moved = self.flow.with(|flows| {
            flows.of_session_mut(&old.id).and_then(|f| {
                let flow_id = f.file.flow_id.clone();
                // 이미 넘긴 단계(다음 단계가 있다)는 끝났다: 그 세션의 `/clear`는 단계를 옮기지 않고 흐름 밖의 새 세션이 된다
                // (옮기면 흐름 보기가 빈 새 세션으로 간다)
                let index = f.step_of(&old.id).map(|st| st.index)?;
                if f.file.steps.iter().any(|x| x.index == index + 1) {
                    return None;
                }
                let st = f.step_of_mut(&old.id).filter(|st| st.session_id == old.id)?;
                st.earlier_sessions.push(old.id.clone());
                st.session_id = new.id.clone();
                let tag = (flow_id, st.index, st.name.clone());
                if let Err(e) = f.save() {
                    plog!("{}", t!("flow.save_failed", error = format!("{e:#}")));
                }
                Some((tag, f.info()))
            })
        });
        if let Some((tag, info)) = moved {
            new.set_flow(Some(tag));
            self.flow_changed(info);
        }
    }

    /// 승인한 넘기기의 다음 단계를 띄운다 (턴 끝, 프로세스 끝, 턴 밖의 승인·사용자 넘기기, 코어 시작에서). 같이 불러도 한 번만
    fn start_next(&self, prev: &Arc<Session>) {
        let id = self.flow.with(|flows| {
            flows.of_session(&prev.id).and_then(|f| f.step_of(&prev.id)).and_then(|st| st.handoff.as_ref()).filter(|h| h.state == HandoffState::Approved).map(|h| h.id.clone())
        });
        let Some(id) = id else { return };
        if !self.flow.begin_start(&id) {
            return;
        }
        let started = self.start_next_once(prev, &id);
        // 띄우는 중 표시는 첫 글을 전한 뒤에 푼다: 그 사이 코어 수명 감시(drain)가 하던 일이 없다고 보지 않게
        match started {
            Start::Started(next) => {
                self.let_subs_go(prev);
                self.deliver_logged(&next)
            }
            Start::Nothing => {}
            Start::Drop(why) => {
                if let Some(w) = why {
                    plog!("{}: {w}", prev.id);
                    prev.emit(EventBody::error(w));
                }
                self.drop_handoff(&id, HandoffStatus::Withdrawn, None);
            }
            Start::Retry(why) => {
                let msg = t!("flow.start_failed", id = id, error = why).into_owned();
                plog!("{}: {msg}", prev.id);
                prev.emit(EventBody::error(msg));
            }
        }
        self.flow.end_start(&id);
    }

    /// 이 세션이 main인 sub들. `/clear`로 갈린 앞 세션의 sub도 든다 (그 끝 보고는 이 세션으로 온다). 지우는 중인 sub는 뺀다: 보고하지도
    /// 글을 받지도 않는다 (porchr#25)
    fn subs_of(&self, s: &Arc<Session>) -> Vec<Arc<Session>> {
        let all: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().filter(|c| c.parent_id().is_some() && !c.deleting()).cloned().collect();
        let main_of = |c: &Session| c.parent_id().and_then(|p| self.get_session(&p)).map(|p| self.latest(p));
        all.into_iter().filter(|c| main_of(c).is_some_and(|m| Arc::ptr_eq(&m, s))).collect()
    }

    /// 단계를 넘겼다: 이 단계가 맡긴 일의 끝이 뒤늦게 와도 이 단계의 턴을 다시 열지 않는다 (남긴 백그라운드 작업이 끝난 sub, 한도가 풀린
    /// sub). 승인을 기다리는 동안 이미 우편함에 든 끝 보고도 뺀다: 그 글은 그 sub의 대화에 있다
    fn let_subs_go(&self, prev: &Arc<Session>) {
        self.subs_of(prev).iter().for_each(|c| c.forget_working_for());
        match prev.with_inbox(|ib| ib.take_results()) {
            Ok(gone) if gone.is_empty() => {}
            Ok(gone) => plog!("{}", t!("flow.late_reports_dropped", id = prev.id, n = gone.len())),
            Err(e) => plog!("{}: {e:#}", prev.id),
        }
    }

    /// [`Self::start_next`]의 몸통 (띄우는 중 표시를 쥔 채)
    fn start_next_once(&self, prev: &Arc<Session>, handoff_id: &str) -> Start {
        // 다시 본다: 표시를 쥐기 전에 다른 쪽이 이미 띄웠을 수 있다
        let found = self.flow.with(|flows| {
            flows.of_handoff(handoff_id).and_then(|(f, st)| {
                let h = st.handoff.clone().filter(|h| h.state == HandoffState::Approved)?;
                Some((f.id().to_string(), f.report_path(st).unwrap_or_default(), st.clone(), h))
            })
        });
        let Some((flow_id, report_path, st, h)) = found else { return Start::Nothing };
        if !self.is_listed(prev) {
            return Start::Drop(None);
        }
        // 보고가 없으면 되풀이해도 안 된다: 넘기기를 닫는다
        let report = match std::fs::read_to_string(&report_path) {
            Ok(t) if !t.trim().is_empty() => t,
            Ok(_) => return Start::Drop(Some(t!("flow.report_gone", path = report_path.display(), error = "empty").into_owned())),
            Err(e) => return Start::Drop(Some(t!("flow.report_gone", path = report_path.display(), error = e).into_owned())),
        };
        // 다음 단계 세션 id를 먼저 적는다: 띄우다 코어가 죽으면 다시 뜰 때 그 세션을 잇는다
        let next_id = match &h.next_session_id {
            Some(id) => id.clone(),
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                // 넘기기가 그새 닫혔으면 None
                let saved = self.flow.with(|flows| {
                    let f = flows.map.get_mut(&flow_id)?;
                    let before = f.clone();
                    let x = f.step_of_mut(&st.session_id).and_then(|x| x.handoff.as_mut()).filter(|x| x.id == handoff_id)?;
                    x.next_session_id = Some(id.clone());
                    Some(f.save().inspect_err(|_| *f = before))
                });
                let Some(saved) = saved else { return Start::Nothing };
                if let Err(e) = saved {
                    return Start::Retry(format!("{e:#}"));
                }
                id
            }
        };
        let edited = h.edited || (h.by == HandoffBy::Agent && self.flow.proposed(handoff_id).is_some_and(|p| differs(&p, &report)));
        let to = FlowStepRef { index: st.index + 1, name: h.next_step.clone(), session_id: next_id.clone() };
        let ev = FlowHandoff {
            flow_id: flow_id.clone(),
            from: FlowStepRef { index: st.index, name: st.name.clone(), session_id: prev.id.clone() },
            to: to.clone(),
            by: h.by,
            edited,
            report_path: report_path.to_string_lossy().into_owned(),
        };
        let discard = |n: &Arc<Session>| {
            n.mark_removed();
            let _ = std::fs::remove_dir_all(n.dir());
            let _ = self.index.remove_session(&n.id);
        };
        // 그 세션이 이미 있으면(띄우다 코어가 죽었다) 잇는다. 없으면 만든다: 맨 앞 이벤트는 이어짐, 그다음 명령 목록 (새 세션처럼)
        let (next, created) = match self.get_session(&next_id) {
            Some(n) => (n, false),
            None => {
                let n = match self.new_step_session(prev, &next_id, &h.pick(), h.by == HandoffBy::Agent) {
                    Ok(n) => n,
                    Err(e) => return Start::Retry(format!("{e:#}")),
                };
                n.emit(EventBody::FlowHandoff(ev.clone()));
                self.emit_remembered_lists(&n);
                (n, true)
            }
        };
        // 첫 글을 넘김을 끝낸 것으로 적기 전에 우편함에 넣는다 (아직 띄운 적 없고 기다리는 글이 없을 때만: 이은 세션에 두 번 넣지 않게)
        let ni = next.info();
        if !ni.started && ni.queued_messages == 0 {
            // 틀의 마지막이거나, 문을 껐을 때 묻지 않는 넘기기의 상한에 닿은 단계
            let cfg = self.flow_config();
            let template = flow::template(&cfg);
            let limit = flow::limit_without_allow(&cfg, &template);
            // 문을 끄고 상한이 없으면(사용자가 "unlimited"로 열었다) 틀의 마지막 단계 줄도 두지 않는다: 틀 뒤로도 이어 간다.
            // 문이 켜져 있으면 상한은 쓰이지 않는다 (그때는 늘 묻는다)
            let unlimited = limit.is_none() && !cfg.gate();
            let last = !unlimited && !template.is_empty() && to.index as usize >= template.len();
            let note = HandoffNote {
                flow_id: flow_id.clone(),
                from_index: st.index,
                from_name: st.name.clone(),
                to_index: to.index,
                to_name: to.name.clone(),
                to_desc: h.next_desc.clone(),
                by: h.by,
                gated: h.gated,
                edited,
                last,
                max_steps_without_allow: limit.filter(|n| !last && !cfg.gate() && to.index >= *n),
                unlimited,
                report_path: ev.report_path.clone(),
            };
            let client = h.client.clone().filter(|_| h.by == HandoffBy::User);
            let letter = Letter { handoff: Some(note), ..Letter::new(Some(prev.id.clone()), client, SessionMessageKind::Handoff, report) };
            if let Err(e) = next.with_inbox(|ib| ib.push(letter)) {
                if created {
                    discard(&next);
                }
                return Start::Retry(format!("{e:#}"));
            }
        }
        // 목록에 넣는다 (앞 단계가 아직 있고 지우는 중이 아닐 때만, 한 잠금 안에서)
        if created {
            let mut sessions = self.sessions.lock().unwrap();
            if !super::live_in(&sessions, prev) {
                drop(sessions);
                discard(&next);
                return Start::Drop(None);
            }
            sessions.insert(next.id.clone(), next.clone());
        }
        // 흐름 파일: 다음 단계와 넘김 끝. 적지 못하면 만든 세션을 되돌린다 (다음에 같은 id로 다시 한다)
        let saved = self.flow.with(|flows| {
            match flows.map.get_mut(&flow_id) {
                None => Err(t!("flow.not_found", key = flow_id).into_owned()),
                Some(f) => {
                    let before = f.clone();
                    if !f.file.steps.iter().any(|x| x.session_id == next.id) {
                        f.file.steps.push(StepRec { index: to.index, name: to.name.clone(), session_id: next.id.clone(), started_ts: crate::now_ms(), earlier_sessions: vec![], report: None, handoff: None });
                    }
                    if let Some(x) = f.step_of_mut(&st.session_id).and_then(|x| x.handoff.as_mut()) {
                        x.state = HandoffState::Done;
                        x.edited = edited;
                    }
                    match f.save() {
                        Ok(()) => Ok(f.info()),
                        Err(e) => {
                            *f = before;
                            Err(format!("{e:#}"))
                        }
                    }
                }
            }
        });
        let info = match saved {
            Ok(info) => info,
            Err(why) => {
                if created {
                    self.sessions.lock().unwrap().remove(&next.id);
                    discard(&next);
                    let _ = self.changes_tx.send(SessionChange::Removed { session_id: next.id.clone(), trash: None });
                }
                return Start::Retry(why);
            }
        };
        next.set_flow(Some((flow_id.clone(), to.index, to.name.clone())));
        let _ = self.changes_tx.send(SessionChange::Updated(Box::new(next.info())));
        self.flow_changed(info);
        // 앞 단계 끝: 이어짐
        prev.emit(EventBody::FlowHandoff(ev));
        self.flow.forget_proposed(handoff_id);
        plog!("{}", t!("flow.started", prev = prev.id, next = next.id, flow = flow_id, step = to.index, name = to.name));
        Start::Started(next)
    }

    /// 다음 단계가 설정 파일과 앞 단계에서 받을 것 (고른 값을 보기 전): 설정 파일이 주는 권한 모드, 모델·effort. 지금 설정 파일을 읽는다.
    /// `agent`: 다음 단계의 에이전트. 앞 단계와 다르면 앞 단계의 모델·effort는 물려받지 않는다
    fn step_defaults(&self, prev: &Session, agent: &str) -> (Option<String>, crate::spec::SpecFields) {
        let rules = match crate::config::load(&self.paths.config) {
            Ok(c) => crate::spec::Rules::of(&c),
            Err(e) => {
                plog!("{}", t!("flow.step_config_unreadable", error = format!("{e:#}")));
                Default::default()
            }
        };
        let inherited = if prev.agent == agent { prev.next_step_spec() } else { Default::default() };
        let mut step_rule = rules.conditional(agent, prev.real_cwd(), crate::config::SessionKind::Flow);
        // 쓸 수 없는 값(그 에이전트가 받지 않는 모드·effort, 빈 모델, 그 모델이 받지 않는 effort)은 버리고 앞 단계의 값으로: 단계는 만들 때 정해
        // 설정을 고쳐도 풀리지 않고, 그 값으로는 띄우지 못한다 (코어 기록에 남긴다)
        if let Ok(a) = self.adapter(agent) {
            let drop = |field: &str, value: &str, why: String| plog!("{}", t!("flow.step_value_dropped", field = field, value = value, why = why));
            if let Some(m) = step_rule.permission_mode.clone() {
                if let Err(e) = Self::check_mode(a.as_ref(), &m) {
                    drop("permission_mode", &m, e.record_text());
                    step_rule.permission_mode = None;
                }
            }
            if let Some(m) = step_rule.model.clone() {
                if let Err(e) = Self::check_spec(a.as_ref(), Some(&m), None) {
                    drop("model", &m, e.record_text());
                    step_rule.model = None;
                }
            }
            if let Some(effort) = step_rule.effort.clone() {
                let model = step_rule.model.clone().or_else(|| inherited.model().map(String::from));
                let checked = Self::check_spec(a.as_ref(), None, Some(&effort)).and_then(|_| self.check_effort_for_model(agent, model.as_deref(), Some(&effort)));
                if let Err(e) = checked {
                    drop("effort", &effort, e.record_text());
                    step_rule.effort = None;
                }
            }
        }
        let mut spec = crate::spec::SpecFields::default().with_defaults(&step_rule).inherit(&inherited).with_defaults(&rules.base(agent));
        // 앞 단계에만 고른 값을 칸마다 되돌렸다: 그 단계에서 사용자가 바꾼 모델이 되돌린 effort를 받지 않으면 넘기지 않는다
        if prev.unpicked_spec().is_some() && self.check_pick_effort(agent, spec.model(), spec.effort()).is_err() {
            spec.effort = None;
        }
        (step_rule.permission_mode, spec)
    }

    /// 앞 단계의 모드의 갈래: 정한 모드와 지금 도는 모드 가운데 더 엄한 쪽이다. 같은 에이전트의 다음 단계처럼 앞 단계에서 느슨하게 바꾼 것은 잇지
    /// 않고, 엄하게 바꾼 것보다 느슨해지지도 않는다. 읽지 못하면 manual
    fn step_starter_choice(&self, prev: &Session) -> Choice {
        let now = self.choice_in_effect(prev).unwrap_or(Choice::Manual);
        let chosen = prev.permission_mode().0.map(|m| self.adapter(&prev.agent).ok().and_then(|a| Self::choice_of(a.as_ref(), &m)).unwrap_or(Choice::Manual));
        now.min(chosen.unwrap_or(now))
    }

    /// 앞 단계와 다른 에이전트로 뜨는 단계의 권한 모드 ([`Hub::mode_across`]). 설정 파일·답을 읽지 못하면 manual (단계는 만들 때 정한다)
    fn step_mode_across(&self, prev: &Session, adapter: &dyn crate::adapter::AgentAdapter) -> anyhow::Result<porchr_proto::EffectiveMode> {
        let from = self.step_starter_choice(prev);
        let mode = self.config().and_then(|c| self.mode_across(adapter, &crate::spec::Rules::of(&c), prev.real_cwd(), crate::config::SessionKind::Flow, from));
        mode.or_else(|e| {
            plog!("{}", t!("flow.step_config_unreadable", error = e.record_text()));
            let manual = adapter.setup_choices().into_iter().find(|c| c.choice == Choice::Manual.name()).map(|c| c.mode);
            let mode = manual.ok_or_else(|| anyhow::anyhow!(e.record_text().to_string()))?;
            Ok(porchr_proto::EffectiveMode { mode, origin: porchr_proto::ValueOrigin::Stricter })
        })
    }

    /// 다음 단계 세션 (목록에는 아직 넣지 않는다): 고른 에이전트(없으면 앞 단계의 것), 같은 폴더, 새 맥락 (부모 없음). 권한 모드·agent spec은 칸마다 설정 파일의 흐름
    /// 단계·그 폴더 `[[defaults]]` → 앞 단계의 값과 그 출처 → 설정 파일의 조건 없는 값 (만들 때 정한다). 설정 파일을 읽지 못하면 앞 단계의 값
    /// `pick`: 넘기며 고른 모델·effort (다른 값보다 먼저). 에이전트가 골랐으면(`by_agent`) 이 단계에만: 고르지 않았으면 썼을 spec을 같이
    /// 남겨 다음 단계가 물려받게 한다
    fn new_step_session(&self, prev: &Arc<Session>, id: &str, pick: &crate::spec::Pick, by_agent: bool) -> anyhow::Result<Arc<Session>> {
        let dir = self.paths.sessions_dir().join(id);
        let adapter = self.adapter(pick.agent.as_deref().unwrap_or(&prev.agent)).map_err(|e| anyhow::anyhow!(e.record_text().to_string()))?;
        let agent = adapter.name();
        let (step_mode, unpicked) = self.step_defaults(prev, agent);
        let (permission_mode, permission_origin) = match &step_mode {
            _ if agent != prev.agent => {
                let m = self.step_mode_across(prev, adapter.as_ref())?;
                (Some(m.mode), Some(m.origin))
            }
            Some(m) => {
                let m = Self::rule_from(prev, adapter.as_ref(), m.clone(), || Ok(self.step_starter_choice(prev))).map_err(|e| anyhow::anyhow!(e.record_text().to_string()))?;
                (Some(m.mode), Some(m.origin))
            }
            // 모드를 정하지 않은 앞 단계에서 묻는 모드를 골랐으면 잇는다: 다음 단계가 CLI 자기 설정대로 더 느슨하게 뜨지 않게. 느슨하게 바꾼
            // 것은 잇지 않는다
            None if prev.permission_mode().0.is_none() => {
                let now = prev.current_changed_permission_mode(|m| adapter.canonical_permission_mode(m));
                match now.filter(|m| Self::choice_of(adapter.as_ref(), m) == Some(Choice::Manual)) {
                    Some(m) => (Some(adapter.launch_permission_mode(&m)), Some(porchr_proto::ValueOrigin::Agent)),
                    None => prev.permission_mode(),
                }
            }
            None => prev.permission_mode(),
        };
        let mut meta = SessionMeta {
            deleting: false,
            format: SESSION_FORMAT,
            session_id: id.to_string(),
            agent: agent.to_string(),
            cwd: prev.cwd.clone(),
            created_ts: crate::now_ms(),
            started: false,
            permission_mode,
            permission_origin,
            // 다음 단계는 새 대화: 앞 단계에서 바꾼 모드는 잇지 않는다
            agent_permission_mode: None,
            agent_permission_changed: false,
            agent_record_seen: None,
            model: None,
            model_origin: None,
            effort: None,
            effort_origin: None,
            spec_decided: Some(false),
            unpicked_spec: None,
            turns: 0,
            turn_start_seq: 0,
            title: None,
            title_source: None,
            user_title: None,
            agent_title: None,
            title_asked: Some(false),
            order: None,
            agent_session_id: None,
            fork_agent_session: None,
            forked_from: None,
            adopted_from: None,
            forked_to: vec![],
            origins_filled: true,
            tokens: None,
            tokens_seq: 0,
            tokens_filled: true,
            compactions: 0,
            compactions_seq: 0,
            compactions_filled: true,
            cleared_from: None,
            cleared_to: vec![],
            parent_session_id: None,
            spawned_by: None,
            working_for: None,
            permission_capped: agent != prev.agent || prev.permission_capped(),
        };
        // 앞 단계의 agent spec을 물려받는다 (만들 때 정한다: 그 뒤 앞 단계를 바꿔도 그대로). 설정 파일의 흐름 단계·그 폴더 값이 먼저
        let origin = if by_agent { porchr_proto::ValueOrigin::AgentPick } else { porchr_proto::ValueOrigin::Session };
        let mut spec = crate::spec::SpecFields::picked(pick, origin).inherit(&unpicked);
        self.fit_effort_to_pick(agent, pick, &mut spec);
        spec.write(&mut meta);
        meta.unpicked_spec = (by_agent && !pick.is_empty()).then(|| unpicked.to_spec());
        meta.spec_decided = Some(true);
        let opened = store::write_meta(&dir, &meta).and_then(|_| Session::open(meta, dir.clone(), &self.channels(), self.index.clone()));
        if opened.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = self.index.remove_session(id);
        }
        opened
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::Lang;

    /// 에이전트(porchr MCP 서버)에게 가는 글: 영어
    fn en(e: &Fault) -> String {
        e.rpc(Lang::En, porchr_client::lang::current()).message
    }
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
        hub.flow.with(|flows| flows.of_session(&s.id).map(|f| f.file.steps.iter().map(|x| (x.index, x.name.clone(), x.session_id.clone())).collect()).unwrap_or_default())
    }

    fn gate_id(s: &Session) -> String {
        s.info().pending_permissions.iter().map(|p| p.request_id.clone()).find(|id| id.starts_with(flow::GATE_PREFIX)).expect("문 요청")
    }

    fn answer(hub: &Hub, s: &Arc<Session>, option: &str, message: Option<&str>) -> Result<String, Fault> {
        let p = PermissionRespondParams { session_id: s.id.clone(), request_id: Some(gate_id(s)), option_id: Some(option.into()), decision: None, message: message.map(String::from), by: Some("porchr-ui".into()) };
        hub.respond_permission(s, p, &user())
    }

    /// 다음 단계의 권한 모드·spec은 칸마다 설정 파일의 흐름 단계(`kind = "flow"`)·그 폴더 값 → 앞 단계의 값 (만들 때 정한다). 그 에이전트가
    /// 받지 않는 모드는 쓰지 않는다
    #[test]
    fn a_flow_step_takes_flow_and_folder_defaults_before_the_previous_step() {
        let (paths, cwd, _, hub) = setup("");
        let rule = |extra: &str| format!("lang = \"ko\"\n[[defaults]]\nagent = \"claude\"\nkind = \"flow\"\n{extra}[[defaults]]\nagent = \"claude\"\nkind = \"sub\"\nmodel = \"haiku\"\n");
        // (이 시험 에이전트는 effort를 받지 않는다: 적은 effort는 버린다)
        let a = hub.create_with_spec("claude", cwd.to_str().unwrap(), Some("auto".into()), Some("opus".into()), None, None).unwrap();
        let step = || {
            let b = hub.new_step_session(&a, &uuid::Uuid::new_v4().to_string(), &Default::default(), true).unwrap();
            let m = store::read_meta(b.dir()).unwrap();
            (m.model, m.model_origin, m.permission_mode, m.permission_origin)
        };
        let (c, sess) = (Some(porchr_proto::ValueOrigin::Config), Some(porchr_proto::ValueOrigin::Session));
        std::fs::write(&paths.config, rule("model = \"sonnet\"\npermission_mode = \"manual\"\n")).unwrap();
        assert_eq!(step(), (Some("sonnet".into()), c, Some("manual".into()), c), "흐름 단계 값 (sub 항목은 맞지 않는다)");
        std::fs::write(&paths.config, rule("permission_mode = \"manual\"\n")).unwrap();
        assert_eq!(step(), (Some("opus".into()), sess, Some("manual".into()), c), "칸마다: 값이 없는 칸은 앞 단계의 값과 출처");
        std::fs::write(&paths.config, rule("permission_mode = \"nope\"\n")).unwrap();
        assert_eq!(step(), (Some("opus".into()), sess, Some("auto".into()), sess), "받지 않는 모드면 앞 단계의 모드");
        std::fs::write(&paths.config, rule("model = \" \"\neffort = \"high\"\n")).unwrap();
        let b = hub.new_step_session(&a, &uuid::Uuid::new_v4().to_string(), &Default::default(), true).unwrap();
        let m = store::read_meta(b.dir()).unwrap();
        assert_eq!((m.model.as_deref(), m.effort.as_deref()), (Some("opus"), None), "쓸 수 없는 모델(빈 이름)·effort(받지 않는 에이전트)는 버린다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 에이전트가 고른 모델은 설정 파일의 흐름 단계 값보다 먼저고 그 단계에만: 다음 단계는 고르지 않았으면 썼을 값. 그 단계에서 사용자가
    /// 바꾼 값과 사용자가 넘기며 고른 값은 이어진다. 목록에 없는 모델은 에이전트가 고르지 못한다
    #[test]
    fn a_picked_model_lasts_one_step() {
        use porchr_proto::ValueOrigin::{AgentPick, Config, Session as Opt};
        let (paths, cwd, _, hub) = setup("");
        let pick = |m: &str| crate::spec::Pick { model: Some(m.into()), ..Default::default() };
        let next = |prev: &Arc<Session>, p: &crate::spec::Pick, by_agent: bool| hub.new_step_session(prev, &uuid::Uuid::new_v4().to_string(), p, by_agent).unwrap();
        let model = |s: &Session| store::read_meta(s.dir()).map(|m| (m.model.unwrap_or_default(), m.model_origin)).unwrap();
        let a = hub.create_with_spec("claude", cwd.to_str().unwrap(), Some("auto".into()), Some("opus".into()), None, None).unwrap();
        let b = next(&a, &pick("haiku"), true);
        assert_eq!(model(&b), ("haiku".into(), Some(AgentPick)));
        assert_eq!(b.permission_mode().0.as_deref(), Some("auto"), "권한 모드는 그대로");
        assert_eq!(model(&next(&b, &Default::default(), true)), ("opus".into(), Some(Opt)), "그다음은 고르기 전의 값과 출처");
        let c = next(&b, &pick("sonnet"), true);
        assert_eq!(model(&c), ("sonnet".into(), Some(AgentPick)));
        assert_eq!(model(&next(&c, &Default::default(), true)).0, "opus", "잇달아 골라도 고른 값은 물려주지 않는다");
        b.change_spec(Some("fable"), None).unwrap();
        assert_eq!(model(&next(&b, &Default::default(), true)), ("fable".into(), Some(Opt)), "그 단계에서 사용자가 바꾼 값은 이어진다");
        let d = next(&a, &pick("haiku"), false);
        assert_eq!((model(&d), d.unpicked_spec()), (("haiku".into(), Some(Opt)), None));
        assert_eq!(model(&next(&d, &Default::default(), true)).0, "haiku", "사용자가 넘기며 고른 값은 이어진다");
        std::fs::write(&paths.config, "[[defaults]]\nagent = \"claude\"\nkind = \"flow\"\nmodel = \"sonnet\"\n").unwrap();
        let e = next(&a, &pick("haiku"), true);
        assert_eq!(model(&e), ("haiku".into(), Some(AgentPick)), "설정 파일의 흐름 단계 값보다 먼저");
        assert_eq!(model(&next(&e, &Default::default(), true)), ("sonnet".into(), Some(Config)));
        assert_eq!(hub.step_defaults(&a, "claude").1.model(), Some("sonnet"), "고른 effort는 다음 단계가 쓸 모델과 맞댄다");

        let known = porchr_proto::AgentModel { value: "opus".into(), display_name: None, description: None, resolved_model: None, supports_effort: None, effort_levels: vec![] };
        hub.models.put("claude", &[known]);
        let refused = hub.flow_handoff(&a, "보고".into(), None, None, pick("gpt"), false, false, None, &user());
        assert!(refused.is_ok(), "사용자가 고른 이름은 목록과 맞대지 않는다");
        let f = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&f, "일".into(), &user()).unwrap();
        let e = hub.flow_handoff(&f, "보고".into(), None, None, pick("gpt"), true, false, None, &user()).unwrap_err();
        assert!(e.code == code::BAD_SPEC && en(&e).contains("gpt") && en(&e).contains("opus"), "있는 이름을 알린다: {}", en(&e));
        assert!(steps(&hub, &f).is_empty(), "흐름을 만들지 않는다");
        let r = hub.flow_handoff(&f, "보고".into(), None, None, pick("opus"), true, false, None, &user()).unwrap();
        assert_eq!(r.status, HandoffStatus::Awaiting);
        let title = f.info().pending_permissions[0].tool_call.title.clone().unwrap_or_default();
        assert!(title.ends_with("(opus, 에이전트가 고름)"), "승인 창 제목: {title}");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 앞 단계가 모드 없이 떴으면 다음 단계도 모드를 정하지 않고 만든다: 처음 띄울 때 흐름 단계로 정한다 (kind = "main" 항목은 맞지 않고,
    /// 그 뒤에 적은 kind = "flow" 항목은 맞는다). 띄우기 전 보이는 모드도 같다
    #[tokio::test]
    async fn an_undecided_flow_step_is_decided_as_a_flow_step() {
        let (paths, cwd, _, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "첫".into(), &user()).unwrap();
        assert_eq!(a.permission_mode(), (None, None), "모드 없이 떴다");
        let b = hub.new_step_session(&a, &uuid::Uuid::new_v4().to_string(), &Default::default(), true).unwrap();
        b.set_flow(Some(("f".into(), 2, "Step 2".into())));
        hub.sessions.lock().unwrap().insert(b.id.clone(), b.clone());
        assert!(b.permission_undecided() && b.kind() == crate::config::SessionKind::Flow);
        let rule = |kind: &str, mode: &str| format!("lang = \"ko\"\n[[defaults]]\nagent = \"claude\"\nkind = \"{kind}\"\npermission_mode = \"{mode}\"\n");
        std::fs::write(&paths.config, rule("main", "auto")).unwrap();
        hub.reload_spec_defaults();
        assert_eq!(b.info().launch_permission_mode, None, "kind = main 항목은 흐름 단계에 맞지 않는다");
        std::fs::write(&paths.config, rule("flow", "manual")).unwrap();
        hub.reload_spec_defaults();
        let manual = Some(porchr_proto::EffectiveMode { mode: "manual".into(), origin: porchr_proto::ValueOrigin::Config });
        assert_eq!(b.info().launch_permission_mode, manual, "흐름 단계 항목");
        hub.prompt(&b, "다음".into(), &user()).unwrap();
        assert_eq!(b.permission_mode(), (Some("manual".into()), Some(porchr_proto::ValueOrigin::Config)), "띄울 때도 같다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn approved_handoff_starts_the_next_main_after_the_turn_with_the_report() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create_with_spec("claude", cwd.to_str().unwrap(), Some("auto".into()), Some("opus".into()), None, None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = hub.flow_handoff(&a, "# 보고\n그대로".into(), None, None, Default::default(), true, false, None, &user()).unwrap();
        assert_eq!((r.status, r.from.index, r.from.name.as_str(), r.next.index, r.next.name.as_str()), (HandoffStatus::Awaiting, 1, "Step 1", 2, "Step 2"));
        assert_eq!(a.state(), SessionState::AwaitingPermission, "문은 그 세션의 답 대기");
        assert_eq!(std::fs::read_to_string(&r.report_path).unwrap(), "# 보고\n그대로", "보고 파일은 그대로");
        assert_eq!(a.info().flow_step, Some(1), "청하면 첫 단계가 된다");
        // 기다리는 쪽은 답이 오면 깬다
        let hub2 = hub.clone();
        let id = r.handoff_id.clone();
        let waiter = tokio::spawn(async move { hub2.flow_wait(&id, Duration::from_secs(10)).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        answer(&hub, &a, "approve", None).unwrap();
        let w = waiter.await.unwrap().unwrap();
        assert_eq!((w.status, w.edited), (HandoffStatus::Approved, false));
        assert_eq!(a.state(), SessionState::Running, "답하면 그 턴이 이어진다");
        assert_eq!(steps(&hub, &a).len(), 1, "턴이 끝나기 전에는 다음 단계를 띄우지 않는다");
        ad.end_turn(&a.id, "넘겼다");
        let st = steps(&hub, &a);
        assert_eq!(st.iter().map(|(i, n, _)| (*i, n.as_str())).collect::<Vec<_>>(), [(1, "Step 1"), (2, "Step 2")]);
        let b = hub.resolve(&st[1].2).unwrap();
        assert_eq!((b.cwd.clone(), b.parent_id(), b.permission_mode().0.as_deref()), (a.cwd.clone(), None, Some("auto")), "같은 폴더의 main, 앞 단계의 권한 모드");
        let m = store::read_meta(b.dir()).unwrap();
        assert_eq!((m.title.as_deref(), m.title_source), (None, None), "보고의 첫 줄은 이름이 되지 않는다 (CLI 제목만)");
        assert!(m.origins_filled && m.adopted_from.is_none(), "새 대화: 출처가 없다는 것까지 적었다 (porchr#10)");
        assert_eq!((m.model.as_deref(), m.model_origin, m.spec_decided), (Some("opus"), Some(porchr_proto::ValueOrigin::Session), Some(true)), "앞 단계의 agent spec");
        assert_eq!((b.info().flow_step, b.info().flow_step_name.as_deref()), (Some(2), Some("Step 2")));
        let sent = ad.sent_to(&b.id);
        assert_eq!(sent.len(), 1, "다음 main은 보고로 첫 턴을 연다");
        assert!(sent[0].0.starts_with("[porchr] Flow handoff") && sent[0].0.contains("\n# 보고\n그대로\n--- end ---"), "{}", sent[0].0);
        assert_eq!((sent[0].1.by, sent[0].1.session.as_deref()), (porchr_proto::store::InputBy::Agent, Some(a.id.as_str())));
        let kinds = |s: &Session| s.read_after(0).unwrap().iter().map(|e| e.body.kind()).collect::<Vec<_>>();
        assert_eq!(kinds(&b).first(), Some(&"flow_handoff"), "다음 세션 맨 앞");
        let ka = kinds(&a);
        let end = ka.iter().rposition(|k| *k == "turn_ended").unwrap();
        assert!(ka[end..].contains(&"flow_handoff"), "앞 세션은 턴 끝 뒤: {ka:?}");
        let r = hub.flow_wait(&w.handoff_id, Duration::ZERO).await.unwrap();
        assert_eq!((r.status, r.next_session_id.as_deref()), (HandoffStatus::Done, Some(b.id.as_str())));
        // 넘긴 단계는 또 넘기지 못한다, sub도 못 한다
        assert_eq!(hub.flow_handoff(&a, "또".into(), None, None, Default::default(), false, false, None, &user()).unwrap_err().code, code::HANDOFF_NOT_ALLOWED);
        let sub = hub.create_in("claude", cwd.join("sub").to_str().unwrap(), None, Some(&b.id)).unwrap();
        assert_eq!(hub.flow_handoff(&sub, "x".into(), None, None, Default::default(), false, false, None, &user()).unwrap_err().code, code::HANDOFF_NOT_ALLOWED);
        // 지우는 중인 세션은 사용자가 넘겨도 SESSION_DELETING: 흐름도 보고 파일도 만들지 않는다 (porchr#25)
        let c = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        c.set_deleting(true);
        let flows_dir = paths.state.join("flows");
        let before = (hub.flow_list().len(), std::fs::read_dir(&flows_dir).map(|d| d.count()).unwrap_or(0));
        assert_eq!(hub.flow_handoff(&c, "지우는 중에 넘기기".into(), None, None, Default::default(), false, false, None, &user()).unwrap_err().code, code::SESSION_DELETING);
        assert_eq!((hub.flow_list().len(), std::fs::read_dir(&flows_dir).map(|d| d.count()).unwrap_or(0)), before);
        assert_eq!(c.info().flow_id, None);
        c.set_deleting(false);
        // 코어를 다시 띄워도 흐름이 남는다
        drop(hub);
        let hub = Hub::load(paths.clone(), vec![Arc::new(Agent::default())], Arc::new(crate::index::NoIndex)).unwrap();
        assert_eq!(hub.resolve(&b.id).unwrap().info().flow_step_name.as_deref(), Some("Step 2"));
        assert_eq!(hub.flow_list().len(), 1);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn rejecting_the_first_handoff_leaves_no_flow_and_the_turn_goes_on() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = hub.flow_handoff(&a, "보고".into(), Some("설계"), Some("조사"), Default::default(), true, false, None, &user()).unwrap();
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
        let r = hub.flow_handoff(&a, "보고 2".into(), None, None, Default::default(), true, false, None, &user()).unwrap();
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
        let r = hub.flow_handoff(&a, "초안".into(), None, None, Default::default(), true, false, None, &user()).unwrap();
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
        let r = hub.flow_handoff(&b, "사용자 보고".into(), Some("마무리"), None, Default::default(), false, false, None, &user()).unwrap();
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
        let r = hub.flow_handoff(&a, "보고".into(), None, None, Default::default(), true, false, None, &user()).unwrap();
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
        hub.flow_handoff(&a, "보고".into(), None, None, Default::default(), true, false, None, &user()).unwrap();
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

    fn handoff(hub: &Hub, s: &Arc<Session>, report: &str, agent: bool) -> Result<FlowHandoffResult, Fault> {
        hub.flow_handoff(s, report.into(), None, None, Default::default(), agent, false, None, &user())
    }

    /// 백그라운드 작업이 이 단계나 그 sub에 남았으면 에이전트는 넘기지 못하고 무엇이 남았는지 듣는다. 두고 넘긴다고 밝히거나 사용자가 넘기면
    /// 넘긴다 (porchr#106)
    #[test]
    fn background_tasks_left_running_stop_an_agents_handoff() {
        let (paths, cwd, ad, hub) = setup("");
        let w = cwd.to_str().unwrap();
        let tasks = |names: &[&str]| {
            let list = names.iter().map(|n| porchr_proto::BackgroundTask { task_id: format!("t-{n}"), task_type: "local_bash".into(), description: Some(n.to_string()), subagent_type: None, parent_task_id: None, tool_call_id: None, progress: None });
            EventBody::SessionState(porchr_proto::SessionStatePatch { background_tasks: Some(list.collect()), ..Default::default() })
        };
        let a = hub.create("claude", w, None).unwrap();
        let sub = hub.create_in("claude", w, None, Some(&a.id)).unwrap();
        hub.prompt(&sub, "서버".into(), &user()).unwrap();
        ad.sink(&sub.id).event(tasks(&["npm run dev"]));
        ad.end_turn(&sub.id, "돈다");
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        ad.sink(&a.id).event(tasks(&["cargo test", "cargo build"]));
        let e = handoff(&hub, &a, "보고", true).unwrap_err();
        let text = e.rpc(porchr_proto::Lang::En, porchr_proto::Lang::En).message;
        assert_eq!((e.code, e.kind.name()), (code::HANDOFF_NOT_ALLOWED, "handoff_background"));
        assert!(text.contains(&format!("{} (cargo test, cargo build), {} (npm run dev)", &a.id[..8], &sub.id[..8])) && text.contains("leave_background_tasks"), "{text}");
        assert!(steps(&hub, &a).is_empty(), "흐름을 만들지 않는다");
        // 두고 넘긴다: 승인 창이 무엇을 남기는지 말한다
        hub.flow_handoff(&a, "보고".into(), None, None, Default::default(), true, true, None, &user()).unwrap();
        let title = a.info().pending_permissions[0].tool_call.title.clone().unwrap();
        assert!(title.contains("npm run dev") && title.contains("cargo test"), "{title}");
        answer(&hub, &a, "reject", None).unwrap();
        // 이 단계의 작업은 끝났고, sub의 마지막 작업이 막 끝났다: 곧 스스로 턴을 연다
        ad.sink(&a.id).event(tasks(&[]));
        ad.sink(&sub.id).event(tasks(&[]));
        assert_eq!(handoff(&hub, &a, "보고", true).unwrap_err().kind.name(), "handoff_busy");
        // 사용자가 넘기면 묻지 않는다
        ad.sink(&a.id).event(tasks(&["cargo test"]));
        handoff(&hub, &a, "사용자 보고", false).unwrap();
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 넘긴 단계의 sub가 남긴 일이 뒤늦게 끝나도 앞 단계의 턴을 다시 열지 않는다. 그 단계가 새로 맡긴 일은 다시 보고한다 (porchr#106)
    #[tokio::test]
    async fn a_handed_off_step_is_not_reopened_by_work_it_had_given_out() {
        let (paths, cwd, ad, hub) = setup("");
        let tasks = |n: usize| {
            let list = (0..n).map(|i| porchr_proto::BackgroundTask { task_id: format!("t{i}"), task_type: "local_bash".into(), description: None, subagent_type: None, parent_task_id: None, tool_call_id: None, progress: None });
            EventBody::SessionState(porchr_proto::SessionStatePatch { background_tasks: Some(list.collect()), ..Default::default() })
        };
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let (sub, _) = hub.spawn(&a, None, "시험".into(), Default::default()).await.unwrap();
        ad.sink(&sub.id).event(tasks(1));
        ad.end_turn(&sub.id, "도는 중");
        ad.end_turn(&a.id, "받았다");
        handoff(&hub, &a, "사용자 보고", false).unwrap();
        assert_eq!(steps(&hub, &a).len(), 2);
        let n = ad.sent_to(&a.id).len();
        ad.sink(&sub.id).event(tasks(0));
        ad.end_turn(&sub.id, "3개 실패");
        assert_eq!((ad.sent_to(&a.id).len(), a.state()), (n, porchr_proto::SessionState::Idle), "앞 단계를 깨우지 않는다");
        hub.message_send(&sub, "하나 더".into(), Some(&a), &user()).unwrap();
        ad.end_turn(&sub.id, "새 결과");
        assert_eq!(ad.sent_to(&a.id).len(), n + 1);
        // 작업을 두고 넘기며 승인을 기다리는 동안 그 작업의 결과가 왔다: 넘긴 뒤 그 글로 앞 단계를 깨우지 않는다
        let b = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let (sub, _) = hub.spawn(&b, None, "시험".into(), Default::default()).await.unwrap();
        ad.sink(&sub.id).event(tasks(1));
        ad.end_turn(&sub.id, "도는 중");
        hub.flow_handoff(&b, "보고".into(), None, None, Default::default(), true, true, None, &user()).unwrap();
        ad.sink(&sub.id).event(tasks(0));
        ad.end_turn(&sub.id, "3개 실패");
        assert_eq!(b.info().queued_messages, 1, "승인 전에는 보통처럼 온다");
        answer(&hub, &b, "approve", None).unwrap();
        let n = ad.sent_to(&b.id).len();
        ad.end_turn(&b.id, "넘겼다");
        assert_eq!(steps(&hub, &b).len(), 2);
        assert_eq!((ad.sent_to(&b.id).len(), b.info().queued_messages, b.state()), (n, 0, porchr_proto::SessionState::Idle));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 턴 도중 프로세스가 끝나도 그 턴의 끝으로 본다: 승인한 넘기기는 다음 단계를, 답을 기다리던 넘기기는 닫는다
    #[test]
    fn a_process_exit_ends_the_turn_for_the_handoff() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        handoff(&hub, &a, "보고", true).unwrap();
        answer(&hub, &a, "approve", None).unwrap();
        ad.sink(&a.id).exited(Some(1));
        assert_eq!(steps(&hub, &a).len(), 2, "승인한 넘기기는 다음 단계");
        let b = hub.resolve(&steps(&hub, &a)[1].2).unwrap();
        ad.end_turn(&b.id, "받음");
        hub.prompt(&b, "다음".into(), &user()).unwrap();
        let r = handoff(&hub, &b, "보고 2", true).unwrap();
        ad.sink(&b.id).exited(None);
        assert_eq!(hub.handoff_result(&r.handoff_id).unwrap().status, HandoffStatus::Withdrawn, "답을 기다리던 넘기기는 닫힌다");
        assert!(b.info().pending_permissions.is_empty() && steps(&hub, &a).len() == 2);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 도는 sub나 쌓인 글이 있으면 넘기지 않는다, `/clear`로 갈린 새 세션이 단계를 잇는다
    #[test]
    fn busy_steps_do_not_hand_off_and_clear_carries_the_step() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let sub = hub.create_in("claude", cwd.join("sub").to_str().unwrap(), None, Some(&a.id)).unwrap();
        hub.prompt(&sub, "sub 일".into(), &user()).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let e = handoff(&hub, &a, "보고", true).unwrap_err();
        assert!(e.code == code::HANDOFF_NOT_ALLOWED && en(&e).contains("1 running sub session"), "{}", en(&e));
        ad.end_turn(&sub.id, "sub 끝");
        hub.message_send(&a, "끝나면 이것도".into(), None, &user()).unwrap();
        assert!(en(&handoff(&hub, &a, "보고", true).unwrap_err()).contains("1 message(s) waiting"), "쌓인 글도");
        ad.end_turn(&a.id, "끝");
        ad.end_turn(&a.id, "쌓인 글도 끝");
        // 단계가 된 뒤 /clear: 새 세션이 그 단계를 잇고, 앞 세션은 넘기지 못한다
        let r = handoff(&hub, &a, "보고", false).unwrap();
        let b = hub.resolve(r.next_session_id.as_deref().unwrap()).unwrap();
        ad.end_turn(&b.id, "받음");
        hub.prompt(&b, "/clear".into(), &user()).unwrap();
        let new_id = uuid::Uuid::new_v4().to_string();
        ad.sink(&b.id).conversation(&new_id, Some("clear"));
        ad.end_turn(&b.id, "");
        let c = hub.resolve(&new_id).unwrap();
        assert_eq!((c.info().flow_step, c.info().flow_step_name.as_deref()), (Some(2), Some("Step 2")), "갈린 새 세션이 단계를 잇는다");
        let f = hub.flow_list().remove(0);
        assert_eq!((f.steps[1].session_id.as_str(), f.steps[1].earlier_session_ids.clone()), (new_id.as_str(), vec![b.id.clone()]));
        assert!(handoff(&hub, &b, "옛 세션에서", false).unwrap_err().message().contains(&new_id), "앞 세션은 넘기지 못한다");
        let r = handoff(&hub, &c, "갈린 세션에서", false).unwrap();
        assert_eq!((r.flow_id.as_str(), r.from.index), (f.flow_id.as_str(), 2), "같은 흐름의 단계 2에서 넘긴다");
        // 넘긴 앞 단계 세션의 /clear: 단계는 그 세션에 남고, 갈린 새 세션은 흐름 밖이다
        hub.prompt(&a, "/clear".into(), &user()).unwrap();
        let after = uuid::Uuid::new_v4().to_string();
        ad.sink(&a.id).conversation(&after, Some("clear"));
        ad.end_turn(&a.id, "");
        let a2 = hub.resolve(&after).unwrap();
        assert_eq!(a2.info().flow_step, None, "넘긴 단계의 /clear 새 세션은 흐름 밖");
        let f = hub.flow_list().remove(0);
        assert_eq!((f.steps[0].session_id.as_str(), f.steps[0].earlier_session_ids.is_empty()), (a.id.as_str(), true), "단계 1은 그대로 앞 세션");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 넘기기가 이미 닫힌 뒤 온 답은 문을 되돌리지 않는다. 턴 밖이면 문을 넣지 않는다
    #[test]
    fn a_late_answer_does_not_bring_the_gate_back() {
        let (paths, cwd, _ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = handoff(&hub, &a, "보고", true).unwrap();
        let gate = gate_id(&a);
        // 답이 꺼낸 사이에 턴 끝이 넘기기를 지웠다
        let pending = a.take_pending(Some(&gate), crate::session::Want::Permission).unwrap();
        hub.drop_handoff(&r.handoff_id, HandoffStatus::Withdrawn, None);
        let p = PermissionRespondParams { session_id: a.id.clone(), request_id: Some(gate.clone()), option_id: Some("approve".into()), decision: None, message: None, by: None };
        assert_eq!(hub.answer_flow_gate(&a, pending, p).unwrap_err().code, code::FLOW_NOT_FOUND);
        assert!(a.info().pending_permissions.is_empty(), "되돌리지 않는다");
        assert!(a.read_after(0).unwrap().iter().any(|e| matches!(&e.body, EventBody::PermissionResolved(x) if x.request_id == gate && x.decision == Decision::Cancelled)));
        assert_eq!(a.state(), porchr_proto::SessionState::Running);
        // 턴 밖에서는 넣지 않는다
        let idle = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        assert!(!idle.add_turn_request(flow::gate_request(&Flow::new(&paths.state, cwd.clone(), 1), &StepRec { index: 1, name: "x".into(), session_id: idle.id.clone(), started_ts: 1, earlier_sessions: vec![], report: None, handoff: None }, &HandoffRec { id: "h".into(), state: HandoffState::Awaiting, by: HandoffBy::Agent, client: None, gated: true, requested_ts: 1, approved_ts: None, next_step: "y".into(), next_desc: None, next_agent: None, next_model: None, next_effort: None, edited: false, next_session_id: None }, "r", 2, None)));
        assert!(idle.info().pending_permissions.is_empty() && idle.state() == porchr_proto::SessionState::Idle);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 같이 불러도 다음 단계는 하나. 띄우다 코어가 죽으면 다시 뜰 때 적어 둔 세션을 잇는다
    #[test]
    fn the_next_step_is_started_once_even_across_a_crash() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        handoff(&hub, &a, "보고", true).unwrap();
        answer(&hub, &a, "approve", None).unwrap();
        ad.end_turn(&a.id, "넘겼다");
        hub.flow_after_turn(&a);
        hub.start_next(&a);
        assert_eq!(steps(&hub, &a).len(), 2, "한 번만");
        assert_eq!(hub.list().len(), 2);
        // 둘째 넘기기: 다음 세션 id를 적고 세션 폴더와 첫 글까지 넣은 뒤 코어가 죽었다고 친다
        let b = hub.resolve(&steps(&hub, &a)[1].2).unwrap();
        ad.end_turn(&b.id, "받음");
        hub.prompt(&b, "다음".into(), &user()).unwrap();
        let r = handoff(&hub, &b, "둘째 보고", true).unwrap();
        answer(&hub, &b, "approve", None).unwrap();
        let next_id = uuid::Uuid::new_v4().to_string();
        hub.flow.with(|flows| {
            let f = flows.map.values_mut().next().unwrap();
            f.step_of_mut(&b.id).unwrap().handoff.as_mut().unwrap().next_session_id = Some(next_id.clone());
            f.save().unwrap();
        });
        let half = hub.new_step_session(&b, &next_id, &Default::default(), true).unwrap();
        half.with_inbox(|ib| ib.push(Letter { handoff: None, ..Letter::new(Some(b.id.clone()), None, SessionMessageKind::Handoff, "둘째 보고".into()) })).unwrap();
        drop((half, hub));
        let ad = Arc::new(Agent::default());
        let hub = Hub::load(paths.clone(), vec![ad.clone()], Arc::new(crate::index::NoIndex)).unwrap();
        hub.resume_flows();
        hub.deliver_waiting();
        let b = hub.resolve(&b.id).unwrap();
        let st = steps(&hub, &b);
        assert_eq!(st.iter().map(|(i, _, id)| (*i, id.clone())).collect::<Vec<_>>()[2], (3, next_id.clone()), "적어 둔 세션을 잇는다");
        assert_eq!(st.len(), 3);
        assert_eq!(hub.list().len(), 3, "다음 단계가 둘 생기지 않는다");
        assert_eq!(ad.sent_to(&next_id).len(), 1, "첫 글은 한 번");
        assert_eq!(hub.handoff_result(&r.handoff_id).unwrap().status, HandoffStatus::Done);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 보고 파일이 없어지면 넘기기를 닫는다. 기다리던 쪽이 연결을 닫으면 거둔다. 지운 단계는 넘기지 않는다
    #[tokio::test]
    async fn lost_reports_abandoned_waits_and_deleted_steps_close_the_handoff() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = handoff(&hub, &a, "보고", true).unwrap();
        answer(&hub, &a, "approve", None).unwrap();
        std::fs::remove_file(&r.report_path).unwrap();
        ad.end_turn(&a.id, "넘겼다");
        assert_eq!(hub.handoff_result(&r.handoff_id).unwrap().status, HandoffStatus::Withdrawn);
        assert!(a.read_after(0).unwrap().iter().any(|e| matches!(&e.body, EventBody::Error(x) if x.message.contains("cannot be read") || x.message.contains("읽을 수 없다"))));
        assert_eq!(hub.list().len(), 1);
        // 기다리던 도구가 끊겼다: 문을 거두고 턴은 그대로
        hub.prompt(&a, "다시".into(), &user()).unwrap();
        let r = handoff(&hub, &a, "보고 2", true).unwrap();
        hub.flow_abandon(&r.handoff_id);
        assert_eq!(hub.handoff_result(&r.handoff_id).unwrap().status, HandoffStatus::Withdrawn);
        assert!(a.info().pending_permissions.is_empty() && a.state() == porchr_proto::SessionState::Running);
        // 승인한 뒤 그 단계를 지웠다 (목록에서 뺐다)
        let r = handoff(&hub, &a, "보고 3", true).unwrap();
        answer(&hub, &a, "approve", None).unwrap();
        hub.sessions.lock().unwrap().remove(&a.id);
        hub.flow_after_turn(&a);
        assert_eq!(hub.handoff_result(&r.handoff_id).unwrap().status, HandoffStatus::Withdrawn, "지운 단계는 넘기지 않는다");
        assert!(hub.list().is_empty());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 문 없이는 틀 안에서만 넘긴다. 띄울 때 문이 켜져 있던 프로세스는 문을 꺼도 묻는다
    #[test]
    fn gate_off_stays_inside_the_template_and_launch_time_gate_still_asks() {
        let (paths, cwd, ad, hub) = setup("[flow]\ngate = false\nsteps = [{ name = \"하나\" }, { name = \"둘\" }]\n");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        assert_eq!(handoff(&hub, &a, "보고", true).unwrap().status, HandoffStatus::Approved);
        ad.end_turn(&a.id, "넘겼다");
        let b = hub.resolve(&steps(&hub, &a)[1].2).unwrap();
        assert!(ad.sent_to(&b.id)[0].0.contains("the last of the user's flow steps"), "틀의 마지막 단계");
        ad.end_turn(&b.id, "받음");
        hub.prompt(&b, "더".into(), &user()).unwrap();
        assert!(en(&handoff(&hub, &b, "더 보고", true).unwrap_err()).contains("flow steps ([flow] steps) are 2"), "틀 밖으로는 묻지 않고 넘기지 않는다");
        // 띄울 때 문이 켜져 있던 실행이면 지금 꺼져 있어도 묻는다
        hub.flow.gate_launch("L1");
        let r = hub.flow_handoff(&b, "더 보고".into(), None, None, Default::default(), true, false, Some("L1"), &user()).unwrap();
        assert_eq!(r.status, HandoffStatus::Awaiting);
        // 사용자는 틀 밖으로도 넘긴다
        answer(&hub, &b, "reject", None).unwrap();
        ad.end_turn(&b.id, "끝");
        assert_eq!(handoff(&hub, &b, "사용자 보고", false).unwrap().status, HandoffStatus::Done);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 흐름 끝: 답을 기다리는 넘기기가 있으면 끝내지 않는다, 끝내면 흐름 파일·알림에 끝난 시각, 에이전트는 묻지 않고 거절, 사용자가 넘기거나
    /// reopen이면 다시 열린다
    #[test]
    fn the_user_ends_and_reopens_a_flow() {
        let (paths, cwd, ad, hub) = setup("");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = handoff(&hub, &a, "보고", true).unwrap();
        assert_eq!(r.status, HandoffStatus::Awaiting);
        let e = hub.flow_end(None, Some(&a), false).unwrap_err();
        assert!(e.code == code::HANDOFF_NOT_ALLOWED && en(&e).contains("step 1"), "답을 기다리는 넘기기가 있으면 끝내지 않는다: {}", en(&e));
        answer(&hub, &a, "approve", None).unwrap();
        ad.end_turn(&a.id, "넘겼다");
        let b = hub.resolve(&steps(&hub, &a)[1].2).unwrap();
        ad.end_turn(&b.id, "받음");
        assert!(hub.flow_end(None, None, false).is_err(), "흐름도 세션도 없으면");
        assert_eq!(hub.flow_end(Some("없는흐름"), None, false).unwrap_err().code, code::FLOW_NOT_FOUND);
        let f = hub.flow_end(None, Some(&b), false).unwrap();
        let ended = f.ended_ts.expect("끝난 시각");
        assert_eq!(hub.flow_end(Some(&f.flow_id[..8]), None, false).unwrap().ended_ts, Some(ended), "이미 끝났으면 그대로");
        assert_eq!(hub.flow_list()[0].ended_ts, Some(ended));
        let file: crate::flow::FlowFile = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(&f.path).join(crate::flow::FILE_NAME)).unwrap()).unwrap();
        assert_eq!(file.ended_ts, Some(ended), "흐름 파일이 원본");
        // 끝난 흐름: 에이전트는 묻지 않고 거절 (문 요청이 생기지 않는다)
        hub.prompt(&b, "넘겨".into(), &user()).unwrap();
        let e = handoff(&hub, &b, "더", true).unwrap_err();
        assert!(e.code == code::HANDOFF_NOT_ALLOWED && en(&e).contains("the user ended this flow"), "{}", en(&e));
        assert!(b.info().pending_permissions.is_empty(), "묻지 않는다");
        ad.end_turn(&b.id, "못 넘겼다");
        // reopen, 다시 끝내고 사용자가 넘기면 다시 열린다
        assert_eq!(hub.flow_end(None, Some(&b), true).unwrap().ended_ts, None);
        assert!(hub.flow_end(None, Some(&b), false).unwrap().ended_ts.is_some());
        let r = handoff(&hub, &b, "사용자 보고", false).unwrap();
        assert_eq!(r.status, HandoffStatus::Done);
        assert_eq!(hub.flow_list()[0].ended_ts, None, "사용자가 넘기면 다시 열린다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 상한 없음 (`max_steps_without_allow = "unlimited"`): 문을 끄면 틀을 정해도 단계 수와 상관없이 에이전트가 묻지 않고 넘기고, 첫 글에
    /// 멈추라는 줄이 없다
    #[test]
    fn gate_off_and_unlimited_never_stops_handing_off() {
        let (paths, cwd, ad, hub) = setup("[flow]\ngate = false\nmax_steps_without_allow = \"unlimited\"\nsteps = [{ name = \"하나\" }]\n");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let mut cur = a.clone();
        for i in 1..=3u32 {
            hub.prompt(&cur, "일".into(), &user()).unwrap();
            let r = handoff(&hub, &cur, "보고", true).unwrap();
            assert_eq!(r.status, HandoffStatus::Approved, "단계 {i}도 묻지 않고 넘긴다");
            ad.end_turn(&cur.id, "넘겼다");
            let next = hub.resolve(&steps(&hub, &a)[i as usize].2).unwrap();
            let first = ad.sent_to(&next.id)[0].0.clone();
            assert!(!first.contains("only up to step") && !first.contains("last of the user's flow steps"), "멈추라는 줄이 없다: {first}");
            assert!(first.contains("if work the user asked for is left") && first.contains("when all of it is done, report to the user instead"), "남은 일이 있을 때만 넘긴다: {first}");
            ad.end_turn(&next.id, "받음");
            cur = next;
        }
        assert_eq!(steps(&hub, &a).iter().map(|s| s.1.as_str()).collect::<Vec<_>>(), ["하나", "Step 2", "Step 3", "Step 4"]);
        let g = hub.flow_get(None, None).unwrap();
        assert_eq!((g.max_steps_without_allow, g.max_steps), (Some(porchr_proto::StepLimit::UNLIMITED), 0));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 문이 켜져 있으면 "unlimited"는 쓰이지 않는다: 틀의 마지막 단계 줄이 그대로 있다
    #[test]
    fn unlimited_does_nothing_while_the_gate_is_on() {
        let (paths, cwd, ad, hub) = setup("[flow]\nmax_steps_without_allow = \"unlimited\"\nsteps = [{ name = \"하나\" }, { name = \"둘\" }]\n");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "일".into(), &user()).unwrap();
        handoff(&hub, &a, "보고", false).unwrap();
        ad.end_turn(&a.id, "넘겼다");
        let b = hub.resolve(&steps(&hub, &a)[1].2).unwrap();
        let first = ad.sent_to(&b.id)[0].0.clone();
        assert!(first.contains("the last of the user's flow steps") && !first.contains("if work the user asked for is left"), "{first}");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 틀 없이 문을 끄면 묻지 않는 넘기기는 [flow] max_steps_without_allow 단계까지: 그 단계의 첫 글에 넘기지 말라는 줄, 그 단계의 에이전트는 넘기지 못한다
    #[test]
    fn gate_off_without_a_template_stops_at_the_limit() {
        let (paths, cwd, ad, hub) = setup("[flow]\ngate = false\nmax_steps_without_allow = 2\n");
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "요청".into(), &user()).unwrap();
        let r = handoff(&hub, &a, "보고", true).unwrap();
        assert_eq!((r.status, r.from.name.as_str(), r.next.name.as_str()), (HandoffStatus::Approved, "Step 1", "Step 2"));
        ad.end_turn(&a.id, "넘겼다");
        let b = hub.resolve(&steps(&hub, &a)[1].2).unwrap();
        let first = ad.sent_to(&b.id)[0].0.clone();
        assert!(first.contains("- This is step 2, and porchr hands off without asking the user only up to step 2 ([flow] max_steps_without_allow)"), "{first}");
        assert!(!first.contains("This step:"), "틀이 없으면 할 일 줄이 없다: {first}");
        ad.end_turn(&b.id, "받음");
        hub.prompt(&b, "더".into(), &user()).unwrap();
        let e = handoff(&hub, &b, "더 보고", true).unwrap_err();
        assert!(en(&e).contains("step 2 of the flow") && en(&e).contains("[flow] max_steps_without_allow"), "{}", en(&e));
        ad.end_turn(&b.id, "끝");
        // 사용자는 상한 뒤로도 넘긴다, 이름은 Step N
        let r = handoff(&hub, &b, "사용자 보고", false).unwrap();
        assert_eq!((r.status, r.next.name.as_str()), (HandoffStatus::Done, "Step 3"));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }
}
