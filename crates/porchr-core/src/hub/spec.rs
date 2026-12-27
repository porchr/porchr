//! 세션 agent spec(모델·effort) 바꾸기 (`session.spec.set`)와 에이전트에 보내기.
//!
//! - 바꾸면 세션의 spec이 바로 바뀌고(출처 `session`) `agent_spec requested`를 남긴다. 에이전트가 떠 있지 않으면(띄우기 전, 닫힘) 보내지
//!   않고 다음에 띄울 때 실행 인자로 (`next_launch`). 쉬면 바로 보낸다 (`now`). 턴이 도는 중이면 그 턴이 끝난 뒤 다음 질문보다 먼저
//!   (`turn_end`, `spec.pending`): 한 턴이 한 spec으로 돌게 (Claude Code는 턴 중에 받은 모델을 그 턴의 다음 API 호출부터 쓴다)
//! - 보내기: 모델을 바꿨으면 그 모델, effort를 바꿨거나 모델을 바꿨으면 spec의 effort (둘을 한 번에 쓴다). 두 답을 받은 뒤 지금 값을 물어
//!   맞댄다 (답 전에 물으면 CLI가 처음 보는 모델을 서버에서 확인하는 동안의 앞 모델을 알린다). 그동안 세션은 다음 턴을 열지 않는다
//!   (잡아 두기: 질문은 기다렸다가 받고, 우편함 글은 그 뒤에 전한다)
//! - 거절한 칸은 앞 값으로 되돌리고 `agent_spec rejected` (CLI의 글 그대로), 받아들였으면 `agent_spec applied` (알린 값과 맞대기). 답이 없던
//!   칸도 `rejected`(답 없음)로 그 줄을 닫는다: spec은 되돌리지 않는다 (다음에 띄울 때 넘긴다)
//! - 요청한 칸 가운데 일부만 됐으면 결과의 `failed`에 못 한 칸과 까닭 (오류가 아니다), 하나도 되지 않았으면 먼저 난 오류
//! - 권한 모드 칸은 `session.permission_mode.set`과 같은 길로 (모델·effort 뒤에, 그것들이 거절돼도). 모델·effort가 답 없이 기한을 다
//!   썼으면 보내지 않는다 (남은 기한이 없다: 늦게 받은 CLI와 기록이 어긋나거나 끝난 claude를 다시 띄우지 않게)
//! - 세션마다 하나씩 (`mode_lock`, 권한 모드 바꾸기와 같이): 두 클라이언트가 같이 불러도 보내기와 묻기가 섞이지 않는다

use super::Hub;
use crate::adapter::{answered, wait_answer, Author, ControlAnswer, ControlError, ControlReply, ControlRequest};
use crate::fault::{Fault, Kind};
use crate::session::Session;
use crate::spec::{Field, PendingSpec};
use porchr_proto::rpc::{code, SpecFailure, SpecSetParams, SpecSetResult};
use porchr_proto::{AgentSpecChanged, EventBody, SpecDelivery, SpecPhase, SpecValues};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// 바꾼 모델·effort의 답과 지금 값을 기다리는 동안 (넘으면 `AGENT_NO_ANSWER`, 그동안 세션은 다음 턴을 열지 않는다)
pub const SPEC_WAIT: Duration = Duration::from_secs(15);

/// 보낸 모델·effort의 결과 ([`Hub::spec_finish`]): 알린 값, 못 한 칸과 까닭, 못 한 칸이 있으면 그 오류 (답 없음이 먼저)
struct Finished {
    reported: Option<SpecValues>,
    failed: Vec<SpecFailure>,
    fault: Option<Fault>,
}

fn failure(field: &str, error: &str) -> SpecFailure {
    SpecFailure { field: field.into(), error: error.into() }
}

/// 보낸 제어 요청: 보낸 값과 그 답
struct Sent {
    model: Option<(String, ControlAnswer)>,
    effort: Option<(String, ControlAnswer)>,
}

fn spec_event(phase: SpecPhase, spec: SpecValues) -> AgentSpecChanged {
    AgentSpecChanged {
        phase,
        spec,
        previous: None,
        by: None,
        delivery: None,
        reported: None,
        model_differs: false,
        effort_differs: false,
        failed: vec![],
        error: None,
    }
}

impl Hub {
    /// `session.spec.set`
    pub async fn spec_set(&self, s: &Arc<Session>, p: SpecSetParams, by: &Author) -> Result<SpecSetResult, Fault> {
        let adapter = self.adapter(&s.agent)?.clone();
        if p.model.is_none() && p.effort.is_none() && p.permission_mode.is_none() {
            return Err(Kind::SpecNothing.into());
        }
        Self::check_spec(adapter.as_ref(), p.model.as_deref(), p.effort.as_deref())?;
        // 고른 effort는 그 모델(바꿀 모델, 아니면 지금 spec 모델, 그것도 없으면 CLI가 알린 모델)이 받는 단계인가
        let target = p.model.clone().or_else(|| s.shown_spec().model().map(String::from)).or_else(|| s.reported_spec().and_then(|r| r.model));
        self.check_effort_for_model(&s.agent, target.as_deref(), p.effort.as_deref())?;
        if p.permission_mode.as_deref().is_some_and(|m| m.trim().is_empty()) {
            return Err(Kind::SpecEmpty { field: "permissionMode".into() }.into());
        }
        let deadline = Instant::now() + SPEC_WAIT;
        let Ok(_one) = tokio::time::timeout_at(deadline, s.mode_lock.lock()).await else {
            return Err(Kind::AgentNoAnswer { what: "spec".into() }.into());
        };
        let by_name = by.client.clone().unwrap_or_else(|| "client".into());
        let mut result = SpecSetResult { spec: Default::default(), delivery: None, reported: None, permission_mode: None, failed: vec![] };
        let requested = SpecValues { model: p.model.clone(), effort: p.effort.clone(), permission_mode: p.permission_mode.clone() };
        let mode_before = || s.cli_mode().or_else(|| s.permission_mode().0);
        // 모델·effort가 거절돼도 권한 모드 칸은 보낸다 (requested에 든 칸은 모두 결과 이벤트가 있게). 요청한 칸이 다 안 됐으면 RPC는
        // 먼저 난 오류, 일부만 안 됐으면 결과의 `failed`
        let mut failed: Option<Fault> = None;
        let mut failures: Vec<SpecFailure> = vec![];
        let mut unanswered = false;
        if p.model.is_some() || p.effort.is_some() {
            let sending = {
                let _prompt = s.prompt_lock.lock().unwrap();
                self.check_live(s)?;
                let before = s.change_spec(p.model.as_deref(), p.effort.as_deref()).map_err(|e| Fault::internal(format!("{e:#}")))?;
                let change = PendingSpec {
                    model: p.model.as_ref().map(|_| before.kept.model.clone()),
                    effort: p.effort.as_ref().map(|_| before.kept.effort.clone()),
                    by: by.clone(),
                };
                // 턴이 도는 중이면 그 턴 끝에. 턴 끝의 보내기가 도는 중이면 그것이 이어 보낸다. 되감기 답만 기다리면(그 턴은 끝났다) 바로
                let delivery = if !s.has_process() || s.closing.load(Ordering::SeqCst) {
                    SpecDelivery::NextLaunch
                } else if s.spec_held() || (s.state().in_turn() && !s.rewind_held()) {
                    SpecDelivery::TurnEnd
                } else {
                    SpecDelivery::Now
                };
                let previous = SpecValues {
                    model: p.model.as_ref().and(before.shown.model().map(String::from)),
                    effort: p.effort.as_ref().and(before.shown.effort().map(String::from)),
                    permission_mode: p.permission_mode.as_ref().and_then(|_| mode_before()),
                };
                s.emit(EventBody::AgentSpec(AgentSpecChanged {
                    previous: (!previous.is_empty()).then_some(previous),
                    by: Some(by_name.clone()),
                    delivery: Some(delivery),
                    ..spec_event(SpecPhase::Requested, requested.clone())
                }));
                result.delivery = Some(delivery);
                match delivery {
                    SpecDelivery::TurnEnd => {
                        s.add_spec_pending(change);
                        None
                    }
                    SpecDelivery::Now => {
                        let gen = s.hold_for_spec();
                        let sent = self.spec_send(s, &change);
                        Some((gen, change, sent))
                    }
                    _ => None,
                }
            };
            s.changed();
            if let Some((gen, change, sent)) = sending {
                let outcome = self.spec_finish(s, change, sent, deadline).await;
                if s.end_spec_hold(gen) {
                    self.deliver_logged(s);
                }
                result.reported = outcome.reported;
                failures.extend(outcome.failed);
                if let Some(e) = outcome.fault {
                    unanswered = e.code == code::AGENT_NO_ANSWER;
                    failed = Some(e);
                }
            }
        } else {
            s.emit(EventBody::AgentSpec(AgentSpecChanged {
                previous: mode_before().map(|m| SpecValues { permission_mode: Some(m), ..Default::default() }),
                by: Some(by_name),
                ..spec_event(SpecPhase::Requested, requested)
            }));
        }
        let rejected_mode = |why: String| {
            s.emit(EventBody::AgentSpec(AgentSpecChanged {
                failed: vec!["permission_mode".into()],
                error: Some(why),
                ..spec_event(SpecPhase::Rejected, SpecValues { permission_mode: mode_before(), ..Default::default() })
            }));
        };
        if let (Some(_), true) = (&p.permission_mode, unanswered) {
            let why = t!("hub.spec_mode_not_sent").into_owned();
            failures.push(failure("permission_mode", &why));
            rejected_mode(why);
        } else if let Some(mode) = p.permission_mode.clone() {
            match self.permission_mode_set_locked(s, Some(mode.clone()), by, deadline).await {
                Ok(r) => {
                    s.emit(EventBody::AgentSpec(AgentSpecChanged {
                        reported: Some(SpecValues { permission_mode: Some(r.mode.clone()), ..Default::default() }),
                        ..spec_event(SpecPhase::Applied, SpecValues { permission_mode: Some(mode), ..Default::default() })
                    }));
                    result.permission_mode = Some(r);
                }
                Err(e) => {
                    // CLI가 거절했으면 그 글 그대로 (모델·effort 칸과 같게), 아니면 porchr의 글
                    let why = match &e.kind {
                        Kind::ModeRefused { why } => why.clone(),
                        _ => e.record_text(),
                    };
                    failures.push(failure("permission_mode", &why));
                    rejected_mode(e.record_text());
                    failed.get_or_insert(e);
                }
            }
        }
        if let Some(e) = failed {
            // 요청한 칸이 하나도 되지 않았으면 오류 (모델을 바꾸며 다시 보낸 effort처럼 요청하지 않은 칸은 세지 않는다)
            let asked = [("model", p.model.is_some()), ("effort", p.effort.is_some()), ("permission_mode", p.permission_mode.is_some())];
            let all_failed = asked.iter().filter(|(_, a)| *a).all(|(f, _)| failures.iter().any(|x| x.field == *f));
            if all_failed {
                return Err(e);
            }
        }
        result.failed = failures;
        result.spec = s.agent_spec();
        Ok(result)
    }

    /// 바꾼 칸을 보낸다 (`prompt_lock`을 쥔 채: 뒤에 오는 질문보다 먼저 쓴다). 모델을 바꾸면 spec의 effort도 다시
    fn spec_send(&self, s: &Session, change: &PendingSpec) -> Sent {
        let (model, effort) = s.spec_to_send(change);
        let send = |req: ControlRequest| s.with_process(|p| p.control(req, &change.by)).unwrap_or_else(|| answered(Err(ControlError::NoAnswer)));
        Sent {
            model: model.map(|m| {
                let a = send(ControlRequest::SetModel { model: m.clone() });
                (m, a)
            }),
            effort: effort.map(|e| {
                let a = send(ControlRequest::SetEffort { effort: e.clone() });
                (e, a)
            }),
        }
    }

    /// 보낸 것의 답을 받는다: 거절한 칸은 되돌리고, 지금 값을 물어 맞댄 뒤 `applied`·`rejected`. 답이 없던 칸은 spec을 그대로 두고(다음에
    /// 띄울 때 넘긴다) `rejected`(답 없음)로 그 줄을 닫는다 (지금 값은 묻지 않는다). 못 한 칸이 있으면 오류: 답이 없으면 `AGENT_NO_ANSWER`,
    /// 거절했으면 `AGENT_REFUSED` (못 하는 에이전트면 `AGENT_UNSUPPORTED`)
    async fn spec_finish(&self, s: &Arc<Session>, change: PendingSpec, sent: Sent, deadline: Instant) -> Finished {
        let (mut applied, mut rejected) = (SpecValues::default(), SpecValues::default());
        let (mut failed, mut errors, mut silent): (Vec<String>, Vec<String>, Vec<&str>) = (vec![], vec![], vec![]);
        let mut failures: Vec<SpecFailure> = vec![];
        let mut unsupported = false;
        for (field, slot) in [(Field::Model, sent.model), (Field::Effort, sent.effort)] {
            let Some((value, answer)) = slot else { continue };
            let before = match field {
                Field::Model => change.model.clone(),
                Field::Effort => change.effort.clone(),
            };
            let error = match wait_answer(answer, deadline.saturating_duration_since(Instant::now())).await {
                Ok(_) => {
                    match field {
                        Field::Model => applied.model = Some(value),
                        Field::Effort => applied.effort = Some(value),
                    }
                    continue;
                }
                Err(ControlError::NoAnswer) => {
                    silent.push(field.name());
                    continue;
                }
                Err(ControlError::Refused { message, .. }) => message,
                Err(ControlError::Unsupported) => {
                    unsupported = true;
                    t!("hub.agent_unsupported", agent = s.agent, what = field.name()).into_owned()
                }
            };
            // 바꾼 칸만 되돌린다 (모델을 바꿔 다시 보낸 effort는 바꾸지 않은 값이다)
            if let Some(before) = before {
                let now = s.revert_spec(field, &value, before);
                match field {
                    Field::Model => rejected.model = now,
                    Field::Effort => rejected.effort = now,
                }
            }
            failures.push(failure(field.name(), &error));
            failed.push(field.name().into());
            errors.push(error);
        }
        // 맞대기: 지금 값을 묻는다 (답은 어댑터가 세션에도 알려 맞대기가 바뀐다). 답이 없던 칸이 있으면 묻지 않는다 (CLI가 답하지 않는다)
        let reported = match s.with_process(|p| p.control(ControlRequest::Settings, &change.by)).filter(|_| silent.is_empty()) {
            Some(a) => match wait_answer(a, deadline.saturating_duration_since(Instant::now())).await {
                Ok(ControlReply::Settings { .. }) => s.reported_spec(),
                _ => None,
            },
            None => None,
        };
        let changed_ok = (change.model.is_some() && applied.model.is_some()) || (change.effort.is_some() && applied.effort.is_some());
        if changed_ok {
            let (model_differs, effort_differs) = s.spec_differs();
            s.emit(EventBody::AgentSpec(AgentSpecChanged { reported: reported.clone(), model_differs, effort_differs, ..spec_event(SpecPhase::Applied, applied) }));
        }
        let mut fault: Option<Fault> = None;
        if !failed.is_empty() {
            let why = errors.join("; ");
            s.emit(EventBody::AgentSpec(AgentSpecChanged { failed, error: Some(why.clone()), ..spec_event(SpecPhase::Rejected, rejected) }));
            fault = Some(Kind::SpecRefused { unsupported, why }.into());
        }
        if !silent.is_empty() {
            // 답이 없던 칸: spec은 그대로 (다음에 띄울 때 넘긴다). 그 칸의 줄을 닫는다 (턴 끝에 보낸 것도)
            let msg = t!("hub.spec_no_answer", what = silent.join(", ")).into_owned();
            let now = s.spec_fields();
            let kept = SpecValues {
                model: silent.contains(&"model").then(|| now.model().map(String::from)).flatten(),
                effort: silent.contains(&"effort").then(|| now.effort().map(String::from)).flatten(),
                permission_mode: None,
            };
            s.emit(EventBody::AgentSpec(AgentSpecChanged {
                failed: silent.iter().map(|f| f.to_string()).collect(),
                error: Some(msg.clone()),
                // 거절이 아니다: 값은 남고 다음에 띄울 때 간다 (UI가 "앞 값으로 되돌림"이라 하지 않게)
                delivery: Some(SpecDelivery::NextLaunch),
                ..spec_event(SpecPhase::Rejected, kept)
            }));
            failures.extend(silent.iter().map(|f| failure(f, &msg)));
            fault = Some(Fault::recorded(code::AGENT_NO_ANSWER, "spec_no_answer", msg));
        }
        Finished { reported, failed: failures, fault }
    }

    /// 턴 끝 (그 턴의 `turn_ended`를 남기기 전, [`crate::route::ProcessSink`]): 턴 중에 바꾼 spec이 있으면 보낸다. `hold`면 답을 받을 때까지
    /// 세션을 쉼으로 두지 않는다 (다음 턴이 앞 spec으로 열리지 않게). 사용량 한도로 끝난 턴은 잡아 두지 않는다 (이어 가기는 한도가 풀린
    /// 뒤라 답이 먼저 온다). 보낼 것이 없으면 None
    pub(crate) fn spec_plan(&self, s: &Arc<Session>, hold: bool) -> Option<Option<u64>> {
        if !s.has_spec_pending() || !s.has_process() || s.deleting() || s.closing.load(Ordering::SeqCst) || self.stopping.load(Ordering::SeqCst) {
            return None;
        }
        Some(hold.then(|| s.hold_for_spec()))
    }

    /// 그 턴의 `turn_ended`를 남긴 뒤: 보낸다. 답은 따로 도는 작업에서 기다린다 (답을 읽는 것은 턴 끝을 넘긴 그 읽는 쪽이다)
    pub(crate) fn spec_start(&self, s: &Arc<Session>, gen: Option<u64>) {
        let (Some(hub), Ok(rt)) = (self.me.upgrade(), tokio::runtime::Handle::try_current()) else {
            if gen.is_some_and(|g| s.end_spec_hold(g)) {
                self.deliver_logged(s);
            }
            return;
        };
        let s = s.clone();
        rt.spawn(async move { hub.spec_flush(&s, gen).await });
    }

    /// 턴 끝에 보낼 것을 다 보낸다: 그사이 또 바꾸면 그것도 이어서 (마지막으로 볼 때와 잡아 두기를 풀 때는 `prompt_lock` 안에서: 그 사이에
    /// 바꾼 것을 놓치지 않게. 풀린 뒤에 바꾸면 쉬는 세션이라 바로 간다). 다 보내면 쉼으로 두고 기다리던 우편함 글을 전한다
    async fn spec_flush(&self, s: &Arc<Session>, gen: Option<u64>) {
        loop {
            let next = {
                let _prompt = s.prompt_lock.lock().unwrap();
                match s.take_spec_pending() {
                    Some(change) => {
                        let sent = self.spec_send(s, &change);
                        Some((change, sent))
                    }
                    None => {
                        let ended = gen.is_some_and(|g| s.end_spec_hold(g));
                        if ended {
                            None
                        } else {
                            return;
                        }
                    }
                }
            };
            let Some((change, sent)) = next else { break };
            s.changed();
            if let Some(e) = self.spec_finish(s, change, sent, Instant::now() + SPEC_WAIT).await.fault {
                plog!("{}", t!("hub.spec_send_failed", id = s.id, error = e.record_text()));
            }
        }
        self.deliver_logged(s);
    }
}

#[cfg(test)]
mod tests {
    use super::super::control::tests::{hub_with, Scripted};
    use super::*;
    use crate::adapter::{AgentSink, ControlResult};
    use porchr_proto::{AgentModel, AvailableModels, SessionState, TurnEnded, ValueOrigin};
    use std::sync::Mutex;

    /// CLI가 쥔 지금 모델(푼 id)·effort
    type Now = Arc<Mutex<(Option<String>, Option<String>)>>;

    /// 이름을 푼 id로 (모델 목록의 `resolvedModel`과 같게)
    fn resolve(model: &str) -> String {
        match model {
            "opus" => "claude-opus-5-5".into(),
            "sonnet" => "claude-sonnet-5-5".into(),
            m => m.into(),
        }
    }

    /// Claude Code처럼 모델·effort를 받는 각본: 모델은 푼 id로 쥐고 답한다 (모르는 이름 `nope`은 그 CLI의 글로 거절), effort는 답만,
    /// 지금 값 묻기는 쥔 값. 권한 모드는 bypass만 거절
    fn spec_script(now: Now) -> impl Fn(&ControlRequest) -> ControlResult + Send + Sync + 'static {
        move |req| match req {
            ControlRequest::SetModel { model } if model == "nope" => Err(ControlError::Refused { message: "Model 'nope' not found".into(), code: Some("not_found".into()) }),
            ControlRequest::SetModel { model } => {
                let id = resolve(model);
                now.lock().unwrap().0 = Some(id.clone());
                Ok(ControlReply::Model(Some(id)))
            }
            ControlRequest::SetEffort { effort } => {
                now.lock().unwrap().1 = Some(effort.clone());
                Ok(ControlReply::Effort)
            }
            ControlRequest::Settings => {
                let g = now.lock().unwrap();
                Ok(ControlReply::Settings { model: g.0.clone(), effort: Some(g.1.clone()) })
            }
            ControlRequest::SetPermissionMode { mode } if mode == "bypassPermissions" => {
                Err(ControlError::Refused { message: "Cannot set permission mode to bypassPermissions".into(), code: None })
            }
            ControlRequest::SetPermissionMode { mode } => Ok(ControlReply::PermissionMode(if mode == "manual" { "default".into() } else { mode.clone() })),
            _ => Err(ControlError::Unsupported),
        }
    }

    /// 시험용 코어와 세션 (제목 묻기는 끈다: 이 시험은 spec 요청만 센다). `config`는 `[claude]` 아래에 더할 줄
    fn setup(config: &str) -> (Arc<Scripted>, Now, Arc<Hub>, std::path::PathBuf) {
        let now: Now = Default::default();
        let agent = Scripted::new(spec_script(now.clone()));
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, format!("[claude]\nsession_title = false\n{config}")).unwrap();
        hub.reload_spec_defaults();
        (agent, now, hub, root)
    }

    fn new_session(hub: &Hub, root: &std::path::Path) -> Arc<Session> {
        hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap()
    }

    fn set(s: &Session, model: Option<&str>, effort: Option<&str>) -> SpecSetParams {
        SpecSetParams { session_id: s.id.clone(), model: model.map(String::from), effort: effort.map(String::from), permission_mode: None }
    }

    /// 보낸 spec 요청 (차례대로)
    fn sent(agent: &Scripted) -> Vec<String> {
        agent
            .calls()
            .into_iter()
            .filter_map(|r| match r {
                ControlRequest::SetModel { model } => Some(format!("model={model}")),
                ControlRequest::SetEffort { effort } => Some(format!("effort={effort}")),
                ControlRequest::Settings => Some("settings".into()),
                _ => None,
            })
            .collect()
    }

    fn spec_events(s: &Session) -> Vec<AgentSpecChanged> {
        s.read_after(0).unwrap().into_iter().filter_map(|e| if let EventBody::AgentSpec(a) = e.body { Some(a) } else { None }).collect()
    }

    fn phases(s: &Session) -> Vec<SpecPhase> {
        spec_events(s).into_iter().map(|e| e.phase).collect()
    }

    fn shown(s: &Session) -> (Option<String>, Option<ValueOrigin>, Option<String>, Option<ValueOrigin>) {
        let a = s.agent_spec();
        (a.model, a.model_origin, a.effort, a.effort_origin)
    }

    fn values(model: Option<&str>, effort: Option<&str>) -> SpecValues {
        SpecValues { model: model.map(String::from), effort: effort.map(String::from), permission_mode: None }
    }

    fn turn_end(agent: &Scripted, i: usize) {
        agent.sink(i).event(EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
    }

    fn models() -> EventBody {
        let m = |value: &str| AgentModel {
            value: value.into(),
            display_name: None,
            description: None,
            resolved_model: Some(resolve(value)),
            supports_effort: Some(true),
            effort_levels: vec!["low".into(), "high".into()],
        };
        EventBody::AvailableModels(AvailableModels { models: vec![m("opus"), m("sonnet")], login: None })
    }

    /// 띄우기 전에 바꾸면 보내지 않고 (띄우지도 않는다) 다음에 띄울 때 실행 인자로 (출처 session)
    #[tokio::test]
    async fn before_launch_a_change_goes_with_the_launch() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(Some("porchr-ui".into()));
        let r = hub.spec_set(&s, set(&s, Some("opus"), Some("high")), &ui).await.unwrap();
        assert_eq!(r.delivery, Some(SpecDelivery::NextLaunch));
        assert_eq!(r.reported, None);
        let ss = Some(ValueOrigin::Session);
        assert_eq!(shown(&s), (Some("opus".into()), ss, Some("high".into()), ss));
        assert!(agent.calls().is_empty() && agent.specs.lock().unwrap().is_empty(), "띄우지도 보내지도 않는다");
        let ev = spec_events(&s);
        assert_eq!(ev.len(), 1);
        assert_eq!((ev[0].phase, ev[0].delivery, ev[0].by.as_deref()), (SpecPhase::Requested, Some(SpecDelivery::NextLaunch), Some("porchr-ui")));
        assert_eq!(ev[0].spec, values(Some("opus"), Some("high")));
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        let launched = agent.specs.lock().unwrap().last().map(|x| (x.model.clone(), x.effort.clone())).unwrap();
        assert_eq!(launched, (Some(("opus".into(), ValueOrigin::Session)), Some(("high".into(), ValueOrigin::Session))));
        assert!(sent(&agent).is_empty(), "실행 인자로 갔다: 제어 요청은 없다");
        s.exited(Some(0));
        hub.prompt(&s, "다음".into(), &ui).unwrap();
        let resumed = agent.specs.lock().unwrap().last().map(|x| (x.resume, x.model.clone())).unwrap();
        assert_eq!(resumed, (true, Some(("opus".into(), ValueOrigin::Session))), "이어 가기도 spec으로 (CLI는 대화의 마지막 모델로 잇는다)");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 쉬는 세션은 바로: 모델과 spec의 effort를 보내고, 두 답을 받은 뒤에야 지금 값을 묻는다 (그동안 잡아 둔다). 받아들였으면 applied
    /// (알린 값, 모델은 목록으로 푼 id로 맞댄다). 모델만 바꿔도 effort를 다시 보낸다
    #[tokio::test]
    async fn an_idle_session_gets_the_change_now_and_settings_after_the_answers() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(Some("porchr-ui".into()));
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        agent.sink(0).event(models());
        turn_end(&agent, 0);
        assert_eq!(s.state(), SessionState::Idle);
        *agent.delay.lock().unwrap() = Duration::from_millis(80);
        let (h, s2, ui2) = (hub.clone(), s.clone(), ui.clone());
        let task = tokio::spawn(async move { h.spec_set(&s2, set(&s2, Some("opus"), Some("high")), &ui2).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(sent(&agent), ["model=opus", "effort=high"], "답 전에는 묻지 않는다");
        assert!(s.spec_held(), "답을 기다리는 동안 잡아 둔다");
        let r = task.await.unwrap().unwrap();
        assert_eq!(sent(&agent), ["model=opus", "effort=high", "settings"]);
        assert_eq!(r.delivery, Some(SpecDelivery::Now));
        assert_eq!(r.reported, Some(values(Some("claude-opus-5-5"), Some("high"))));
        assert!(!s.spec_held() && s.state() == SessionState::Idle);
        let ev = spec_events(&s);
        assert_eq!(ev.iter().map(|e| e.phase).collect::<Vec<_>>(), [SpecPhase::Requested, SpecPhase::Applied]);
        assert_eq!(ev[0].delivery, Some(SpecDelivery::Now));
        assert_eq!((&ev[1].spec, &ev[1].reported, ev[1].model_differs, ev[1].effort_differs), (&values(Some("opus"), Some("high")), &r.reported, false, false), "푼 id로 맞대면 같다");
        assert!(!s.agent_spec().model_differs);

        *agent.delay.lock().unwrap() = Duration::from_millis(5);
        let r = hub.spec_set(&s, set(&s, Some("sonnet"), None), &ui).await.unwrap();
        assert_eq!(sent(&agent)[3..], ["model=sonnet", "effort=high", "settings"], "모델을 바꾸면 spec의 effort도 다시");
        assert_eq!(r.reported, Some(values(Some("claude-sonnet-5-5"), Some("high"))));
        assert_eq!(spec_events(&s).last().map(|e| e.previous.clone()), Some(None), "applied에는 앞 값이 없다");
        assert_eq!(spec_events(&s)[2].previous, Some(values(Some("opus"), None)), "requested의 앞 값은 바꾼 칸만");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// CLI가 바뀌었다고 알리면 (터미널의 `/model` 등) 다시 맞대서 다르다고 보인다. porchr는 덮어쓰지 않는다
    #[tokio::test]
    async fn a_model_changed_in_the_cli_shows_as_differing() {
        let (agent, now, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        agent.sink(0).event(models());
        turn_end(&agent, 0);
        hub.spec_set(&s, set(&s, Some("opus"), Some("high")), &ui).await.unwrap();
        let n = agent.calls().len();
        agent.sink(0).settings_reported(Some("claude-haiku-5-5"), Some(Some("low")));
        let a = s.agent_spec();
        assert!(a.model_differs && a.effort_differs, "{a:?}");
        assert_eq!((a.model.as_deref(), a.effort.as_deref()), (Some("opus"), Some("high")), "spec은 그대로");
        assert_eq!(agent.calls().len(), n, "다시 보내지 않는다");
        // 사용자가 다시 고르면 맞는다
        *now.lock().unwrap() = (Some("claude-haiku-5-5".into()), Some("low".into()));
        hub.spec_set(&s, set(&s, Some("opus"), Some("high")), &ui).await.unwrap();
        assert!(!s.agent_spec().model_differs && !s.agent_spec().effort_differs);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 거절: 바꾼 칸만 앞 값으로 되돌리고 rejected (CLI의 글 그대로, 실패한 칸), RPC는 `AGENT_REFUSED`. 받아들인 칸이 없으면 applied는 없다
    #[tokio::test]
    async fn a_refused_model_is_reverted_and_rejected() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        hub.spec_set(&s, set(&s, Some("opus"), Some("high")), &ui).await.unwrap();
        let e = hub.spec_set(&s, set(&s, Some("nope"), None), &ui).await.unwrap_err();
        assert_eq!(e.code, code::AGENT_REFUSED);
        assert!(e.message().contains("Model 'nope' not found"), "{}", e.message());
        assert_eq!(sent(&agent)[3..], ["model=nope", "effort=high", "settings"]);
        let ss = Some(ValueOrigin::Session);
        assert_eq!(shown(&s), (Some("opus".into()), ss, Some("high".into()), ss), "앞 값으로");
        assert_eq!(crate::store::read_meta(s.dir()).unwrap().model.as_deref(), Some("opus"), "세션 메타도");
        let ev = spec_events(&s);
        assert_eq!(ev.iter().map(|e| e.phase).collect::<Vec<_>>(), [SpecPhase::Requested, SpecPhase::Applied, SpecPhase::Requested, SpecPhase::Rejected]);
        let rej = ev.last().unwrap();
        assert_eq!((rej.failed.clone(), rej.error.as_deref(), rej.spec.clone()), (vec!["model".to_string()], Some("Model 'nope' not found"), values(Some("opus"), None)));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 턴이 도는 중이면 그 턴 끝에 (pending, 앞뒤로 바꾼 것을 합친다). 그 턴 끝을 남긴 뒤 보내고, 답까지 쉼이 아니다: 그사이 온 질문은
    /// 답 뒤에, 쌓인 우편함 글도 답 뒤에 전한다
    #[tokio::test]
    async fn a_change_during_a_turn_is_sent_at_its_end_before_the_next_turn() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(Some("porchr-ui".into()));
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        assert!(s.state().in_turn());
        let r = hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap();
        assert_eq!((r.delivery, r.spec.pending), (Some(SpecDelivery::TurnEnd), true));
        hub.spec_set(&s, set(&s, None, Some("max")), &ui).await.unwrap();
        assert!(sent(&agent).is_empty(), "턴 중에는 보내지 않는다");
        assert!(!s.agent_spec().model_differs, "보내기 전 칸은 맞대지 않는다");
        hub.message_send(&s, "다음 글".into(), None, &ui).unwrap();
        *agent.delay.lock().unwrap() = Duration::from_millis(60);
        turn_end(&agent, 0);
        assert!(s.spec_held() && s.state().in_turn(), "답까지 쉼이 아니다");
        assert_eq!(agent.prompts.lock().unwrap().len(), 1, "우편함 글은 답 뒤에");
        s.spec_settled(SPEC_WAIT).await;
        assert_eq!(sent(&agent), ["model=opus", "effort=max", "settings"], "합쳐 한 번에");
        assert!(!s.agent_spec().pending);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(agent.prompts.lock().unwrap().len(), 2, "답 뒤에 우편함 글");
        let kinds: Vec<&str> = s.read_after(0).unwrap().iter().map(|e| e.body.kind()).filter(|k| ["agent_spec", "turn_ended"].contains(k)).collect();
        assert_eq!(kinds[..4], ["agent_spec", "agent_spec", "turn_ended", "agent_spec"]);
        assert_eq!(phases(&s)[..3], [SpecPhase::Requested, SpecPhase::Requested, SpecPhase::Applied]);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `/clear`로 가르는 턴 중에 바꾼 spec은 프로세스와 같이 새 세션으로 간다: 가른 뒤 새 세션에 보내고, 앞 세션에는 pending이 남지
    /// 않는다. 같은 프로세스가 알린 값도 새 세션으로 넘어가 맞댄다 (바꾼 것이 없어도)
    #[tokio::test]
    async fn a_change_during_a_clear_turn_follows_the_process_to_the_new_session() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        agent.sink(0).event(models());
        turn_end(&agent, 0);
        hub.spec_set(&s, set(&s, Some("sonnet"), None), &ui).await.unwrap();
        hub.prompt(&s, "/clear".into(), &ui).unwrap();
        let r = hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap();
        assert_eq!(r.delivery, Some(SpecDelivery::TurnEnd));
        let new_id = uuid::Uuid::new_v4().to_string();
        agent.sink(0).conversation(&new_id, Some("clear"));
        turn_end(&agent, 0);
        let b = hub.resolve(&new_id).expect("가른 새 세션");
        b.spec_settled(SPEC_WAIT).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(sent(&agent), ["model=sonnet", "settings", "model=opus", "settings"], "가른 뒤 새 세션의 claude에 보낸다");
        assert!(!s.agent_spec().pending, "앞 세션에 pending이 남지 않는다: {:?}", s.agent_spec());
        let a = b.agent_spec();
        assert_eq!((a.model.as_deref(), a.pending, a.model_differs), (Some("opus"), false, false), "{a:?}");
        assert_eq!(phases(&b), [SpecPhase::Applied]);
        assert_eq!(b.reported_spec(), Some(values(Some("claude-opus-5-5"), None)));
        assert_eq!(b.state(), SessionState::Idle);
        // 바꾼 것 없이 또 가르면: 알린 값은 같은 프로세스의 것이라 새 세션도 안다
        hub.prompt(&b, "/clear".into(), &ui).unwrap();
        let third = uuid::Uuid::new_v4().to_string();
        agent.sink(0).conversation(&third, Some("clear"));
        turn_end(&agent, 0);
        let c = hub.resolve(&third).expect("또 가른 세션");
        assert_eq!(c.reported_spec(), b.reported_spec());
        assert_eq!(sent(&agent).len(), 4, "보낼 것이 없다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `/clear`로 가를 때 프로세스가 이미 없으면 (끝났다는 알림보다 가르기가 먼저) 턴 끝에 보낼 spec을 버리지 않고 새 세션 대화에
    /// `requested`·`next_launch`·by core로 남긴다 (새 세션이 다음에 띄울 때 넘긴다)
    #[tokio::test]
    async fn a_clear_split_without_a_process_records_the_spec_for_the_next_launch() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "/clear".into(), &ui).unwrap();
        assert_eq!(hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap().delivery, Some(SpecDelivery::TurnEnd));
        drop(s.take_process());
        let new_id = uuid::Uuid::new_v4().to_string();
        agent.sink(0).conversation(&new_id, Some("clear"));
        turn_end(&agent, 0);
        let b = hub.resolve(&new_id).expect("가른 새 세션");
        let ev = spec_events(&b);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!((ev[0].phase, ev[0].delivery, ev[0].by.as_deref(), ev[0].spec.model.as_deref()), (SpecPhase::Requested, Some(SpecDelivery::NextLaunch), Some("core"), Some("opus")));
        assert_eq!(b.agent_spec().model.as_deref(), Some("opus"), "새 세션이 물려받아 다음에 띄울 때 넘긴다");
        assert!(sent(&agent).is_empty(), "보내지 않았다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `/clear`로 가른 새 세션은 목록에 나오는 그때 이미 보낼 spec을 잡아 둔다: 가르자마자 다른 클라이언트가 새 세션에 질문해도
    /// 그 턴은 spec 답 뒤에 열린다 (앞 모델로 턴을 열고 그 턴 중에 모델을 보내지 않게)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_prompt_right_after_the_split_waits_for_the_moved_spec() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        hub.prompt(&s, "/clear".into(), &ui).unwrap();
        hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap();
        *agent.delay.lock().unwrap() = Duration::from_millis(60);
        let new_id = uuid::Uuid::new_v4().to_string();
        // 다른 클라이언트: 새 세션이 목록에 나오자마자 질문한다
        let (h, id, ui2) = (hub.clone(), new_id.clone(), ui.clone());
        let asker = tokio::spawn(async move {
            let b = loop {
                if let Ok(b) = h.resolve(&id) {
                    break b;
                }
                std::hint::spin_loop();
            };
            h.prompt_after_spec(&b, "다음".into(), &[], &ui2).await
        });
        agent.sink(0).conversation(&new_id, Some("clear"));
        turn_end(&agent, 0);
        asker.await.unwrap().unwrap();
        let b = hub.resolve(&new_id).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(sent(&agent), ["model=opus", "settings"]);
        let kinds: Vec<&str> = b.read_after(0).unwrap().iter().map(|e| e.body.kind()).filter(|k| ["agent_spec", "user_message_chunk"].contains(k)).collect();
        assert_eq!(kinds, ["agent_spec", "user_message_chunk"], "spec 답(applied) 뒤에 질문");
        assert!(b.state().in_turn(), "그 질문의 턴은 돈다 (spec 답이 쉼으로 바꾸지 않는다): {:?}", b.state());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 턴 중에 바꾼 뒤 claude가 끝나면(죽거나 세션을 닫아) 턴 끝에 보낼 것은 지운다: 다음에 띄울 때 실행 인자로 간다
    #[tokio::test]
    async fn pending_is_dropped_when_the_process_exits() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        assert_eq!(hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap().delivery, Some(SpecDelivery::TurnEnd));
        assert!(s.agent_spec().pending);
        while changes.try_recv().is_ok() {}
        s.exited(Some(1));
        assert!(!s.agent_spec().pending, "{:?}", s.agent_spec());
        let mut seen = vec![];
        while let Ok(c) = changes.try_recv() {
            if let crate::session::SessionChange::Updated(i) = c {
                seen.push(i.spec.map(|x| x.pending));
            }
        }
        assert!(seen.contains(&Some(false)), "목록에 알린다: {seen:?}");
        hub.prompt(&s, "다시".into(), &ui).unwrap();
        let launched = agent.specs.lock().unwrap().last().map(|x| x.model.clone()).unwrap();
        assert_eq!(launched, Some(("opus".into(), ValueOrigin::Session)), "다음에 띄울 때 실행 인자로");
        assert!(sent(&agent).is_empty(), "보내지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 턴 끝에 보낼 것을 claude가 끝나 버리면 대화에 남긴다: 그 칸을 다음에 띄울 때 넘긴다는 requested (by core, next_launch).
    /// UI가 열어 둔 "턴 끝에" 줄을 닫을 수 있게
    #[tokio::test]
    async fn dropped_pending_is_recorded_as_going_with_the_next_launch() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap();
        hub.spec_set(&s, set(&s, None, Some("high")), &ui).await.unwrap();
        s.exited(Some(1));
        let kinds: Vec<&str> = s.read_after(0).unwrap().iter().map(|e| e.body.kind()).filter(|k| ["agent_spec", "turn_ended"].contains(k)).collect();
        assert_eq!(kinds, ["agent_spec", "agent_spec", "turn_ended", "agent_spec"]);
        let last = spec_events(&s).pop().unwrap();
        assert_eq!((last.phase, last.delivery, last.by.as_deref()), (SpecPhase::Requested, Some(SpecDelivery::NextLaunch), Some("core")));
        assert_eq!((last.spec, last.previous), (values(Some("opus"), Some("high")), None), "버린 칸들 (다음에 띄울 때 넘길 값)");
        // 버릴 것이 없으면 남기지 않는다
        hub.prompt(&s, "다시".into(), &ui).unwrap();
        s.exited(Some(1));
        assert_eq!(spec_events(&s).len(), 3);
        assert!(agent.calls().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 질문(`session.prompt`)이 잡아 두기가 풀린 것을 본 뒤 잠금을 잡기 전에 spec 바꾸기가 먼저 잠금을 잡고 보냈으면: 그 답 뒤에 보낸다
    /// (앞 모델로 턴을 열지 않게)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_prompt_that_lost_the_race_to_a_spec_change_waits_for_its_answer() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        // 질문은 잡아 두기가 없는 것을 보고 잠금을 기다린다. 그사이 spec 바꾸기가 잠금 안에서 잡아 둔다
        let (gen, next) = {
            let _spec_set = s.prompt_lock.lock().unwrap();
            let (h, s2, ui2) = (hub.clone(), s.clone(), ui.clone());
            let next = tokio::spawn(async move { h.prompt_after_spec(&s2, "다음".into(), &[], &ui2).await });
            std::thread::sleep(Duration::from_millis(50));
            (s.hold_for_spec(), next)
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(agent.prompts.lock().unwrap().len(), 1, "답 전에는 보내지 않는다");
        assert!(s.end_spec_hold(gen));
        // 보내기가 끝나기를 기다린다 (느린 컴퓨터에서는 정한 시간 안에 끝나지 않는다)
        let sent = tokio::time::timeout(Duration::from_secs(10), next).await.expect("답 뒤에도 보내지 않는다").unwrap();
        assert!(sent.is_ok());
        assert_eq!(agent.prompts.lock().unwrap().len(), 2, "답 뒤에 보낸다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 답이 없으면 spec은 그대로 (다음에 띄울 때 넘긴다), `rejected`(답 없음, 값은 그대로)로 그 줄을 닫는다, RPC는 `AGENT_NO_ANSWER`.
    /// 잡아 두기는 기한에 푼다
    #[tokio::test(start_paused = true)]
    async fn no_answer_keeps_the_spec_and_releases_the_hold() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        agent.hang.store(true, Ordering::SeqCst);
        let e = hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap_err();
        assert_eq!(e.code, code::AGENT_NO_ANSWER);
        assert!(!s.spec_held() && s.state() == SessionState::Idle);
        assert_eq!(s.agent_spec().model.as_deref(), Some("opus"));
        let ev = spec_events(&s);
        assert_eq!(ev.iter().map(|e| e.phase).collect::<Vec<_>>(), [SpecPhase::Requested, SpecPhase::Rejected]);
        assert_eq!((ev[1].failed.clone(), ev[1].spec.model.as_deref(), ev[1].delivery), (vec!["model".to_string()], Some("opus"), Some(SpecDelivery::NextLaunch)), "되돌리지 않은 값, 다음에 띄울 때");
        assert_eq!(ev[1].error.as_deref(), Some(e.message().as_str()), "답 없음 글");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 받을 수 없는 값은 `BAD_SPEC` (이벤트도 보내기도 없다): 빈 값, 그 에이전트가 받지 않는 effort, 바꿀 것이 없다. 만들 때도
    #[tokio::test]
    async fn bad_values_are_refused_before_anything_happens() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        for p in [set(&s, Some(" "), None), set(&s, None, Some("ultracode")), set(&s, None, None)] {
            assert_eq!(hub.spec_set(&s, p, &ui).await.unwrap_err().code, code::BAD_SPEC);
        }
        let cwd = root.join("work");
        let made = hub.create_with_spec("claude", cwd.to_str().unwrap(), None, None, Some("turbo".into()), None);
        assert_eq!(made.err().map(|e| e.code), Some(code::BAD_SPEC));
        assert!(spec_events(&s).is_empty() && agent.calls().is_empty());
        // 모델 목록이 그 모델의 단계를 알리면 그 단계로 (Claude는 모르는 단계도 성공으로 답하고 버린다): 바꿀 모델, 지금 spec 모델, 만들 때
        if let EventBody::AvailableModels(m) = models() {
            hub.models.put("claude", &m.models);
        }
        let e = hub.spec_set(&s, set(&s, Some("opus"), Some("max")), &ui).await.unwrap_err();
        assert_eq!(e.code, code::BAD_SPEC);
        assert!(e.message().contains("low, high"), "{}", e.message());
        assert!(hub.spec_set(&s, set(&s, Some("claude-sonnet-5-5"), Some("medium")), &ui).await.is_err(), "푼 id로도 찾는다");
        hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap();
        assert_eq!(hub.spec_set(&s, set(&s, None, Some("max")), &ui).await.unwrap_err().code, code::BAD_SPEC, "지금 spec 모델의 단계");
        assert_eq!(hub.spec_set(&s, set(&s, Some("my-model"), Some("max")), &ui).await.unwrap().delivery, Some(SpecDelivery::NextLaunch), "목록에 없는 모델은 어댑터의 단계로");
        let made = hub.create_with_spec("claude", cwd.to_str().unwrap(), None, Some("sonnet".into()), Some("xhigh".into()), None);
        assert_eq!(made.err().map(|e| e.code), Some(code::BAD_SPEC));
        assert!(hub.create_with_spec("claude", cwd.to_str().unwrap(), None, Some("sonnet".into()), Some("high".into()), None).is_ok());
        assert!(agent.calls().is_empty());
        // 설정 파일의 모르는 effort: 띄우지 않고 세션에 오류
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\ndefault_effort = \"turbo\"\n").unwrap();
        hub.reload_spec_defaults();
        let t = new_session(&hub, &root);
        assert_eq!(hub.prompt(&t, "질문".into(), &ui).err().map(|e| e.code), Some(code::BAD_SPEC));
        assert!(agent.specs.lock().unwrap().is_empty());
        assert!(t.read_after(0).unwrap().iter().any(|x| matches!(&x.body, EventBody::Error(m) if m.message.contains("turbo"))));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 설정 파일 값: 정하기 전에는 보이기만 (출처 config, 고치면 따라간다), 처음 띄울 때 세션에 남긴다 (그 뒤 고쳐도 그대로). sub는 만들 때
    /// 부모의 spec을 물려받고, 정하지 않은 부모는 그때 정해 둘 다 남긴다. 새 main은 물려받지 않는다
    #[tokio::test]
    async fn config_values_are_decided_at_launch_and_subs_inherit_at_creation() {
        let (agent, _, hub, root) = setup("default_model = \"sonnet\"\ndefault_effort = \"medium\"\n");
        let cwd = root.join("work");
        let cfg = Some(ValueOrigin::Config);
        let p = new_session(&hub, &root);
        assert_eq!(shown(&p), (Some("sonnet".into()), cfg, Some("medium".into()), cfg), "띄우기 전에도 보인다");
        let meta = crate::store::read_meta(p.dir()).unwrap();
        assert_eq!((meta.model, meta.spec_decided), (None, Some(false)), "보이기만, 남기지 않는다");
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\ndefault_model = \"opus\"\ndefault_effort = \"medium\"\n").unwrap();
        hub.reload_spec_defaults();
        assert_eq!(shown(&p).0.as_deref(), Some("opus"), "정하기 전에는 설정 파일을 따라간다");

        let sub = hub.create_with_spec("claude", cwd.to_str().unwrap(), None, None, Some("high".into()), Some(&p.id)).unwrap();
        assert_eq!(shown(&sub), (Some("opus".into()), cfg, Some("high".into()), Some(ValueOrigin::Session)), "고른 칸은 session, 나머지는 부모의 값과 출처");
        let pm = crate::store::read_meta(p.dir()).unwrap();
        assert_eq!((pm.model.as_deref(), pm.model_origin, pm.spec_decided), (Some("opus"), cfg, Some(true)), "정하지 않은 부모는 지금 정해 남긴다");
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\ndefault_model = \"haiku\"\n").unwrap();
        hub.reload_spec_defaults();
        assert_eq!((shown(&p).0, shown(&sub).0), (Some("opus".into()), Some("opus".into())), "정한 뒤에는 설정 파일을 고쳐도 그대로");

        let main2 = new_session(&hub, &root);
        assert_eq!(shown(&main2), (Some("haiku".into()), cfg, None, None), "새 main은 물려받지 않는다");
        let ui = Author::user(None);
        hub.prompt(&main2, "질문".into(), &ui).unwrap();
        let launched = agent.specs.lock().unwrap().last().map(|x| (x.model.clone(), x.effort.clone())).unwrap();
        assert_eq!(launched, (Some(("haiku".into(), ValueOrigin::Config)), None));
        let mm = crate::store::read_meta(main2.dir()).unwrap();
        assert_eq!((mm.model.as_deref(), mm.spec_decided), (Some("haiku"), Some(true)), "처음 띄울 때 남긴다");
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        hub.reload_spec_defaults();
        assert_eq!(shown(&main2).0.as_deref(), Some("haiku"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 에이전트가 sub를 띄우며 고른 모델·effort: 설정 파일의 sub 값·부모보다 먼저 (출처 `agent_pick`), 고르지 않은 칸은 지금까지처럼.
    /// 모델만 골랐는데 물려받을 effort를 그 모델이 받지 않으면 넘기지 않는다. 모르는 모델·받지 않는 effort면 sub를 만들지 않는다
    #[tokio::test]
    async fn an_agent_picks_the_spec_of_a_sub() {
        let (_, _, hub, root) = setup("[orchestration]\nmax_running_subs = 9\n[[defaults]]\nagent = \"claude\"\nkind = \"sub\"\nmodel = \"opus\"\neffort = \"medium\"\n");
        let (picked, cfg) = (Some(ValueOrigin::AgentPick), Some(ValueOrigin::Config));
        let main = new_session(&hub, &root);
        let pick = |m: Option<&str>, e: Option<&str>| crate::spec::Pick { model: m.map(String::from), effort: e.map(String::from), ..Default::default() };
        let (sub, _) = hub.spawn(&main, None, "하나".into(), pick(Some("anything"), Some("low"))).await.unwrap();
        assert_eq!(shown(&sub), (Some("anything".into()), picked, Some("low".into()), picked), "목록을 모르면 이름을 가리지 않는다");
        if let EventBody::AvailableModels(mut m) = models() {
            m.models.push(AgentModel { value: "plain".into(), display_name: None, description: None, resolved_model: None, supports_effort: None, effort_levels: vec![] });
            hub.models.put("claude", &m.models);
        }
        let (sub, _) = hub.spawn(&main, None, "둘".into(), pick(None, Some("high"))).await.unwrap();
        assert_eq!(shown(&sub), (Some("opus".into()), cfg, Some("high".into()), picked), "칸마다");
        let (sub, _) = hub.spawn(&main, None, "셋".into(), pick(Some("sonnet"), None)).await.unwrap();
        assert_eq!(shown(&sub), (Some("sonnet".into()), picked, None, None), "sonnet은 설정 파일의 medium을 받지 않는다");
        let (sub, _) = hub.spawn(&main, None, "넷".into(), pick(Some("plain"), None)).await.unwrap();
        assert_eq!(shown(&sub).2, None, "effort를 받지 않는 모델에는 넘기지 않는다");
        let n = hub.list().len();
        for bad in [pick(Some("plain"), Some("low")), pick(Some("gpt"), None), pick(Some("sonnet"), Some("medium")), pick(None, Some("turbo"))] {
            let Err(e) = hub.spawn(&main, None, "넷".into(), bad.clone()).await else { panic!("띄웠다: {bad:?}") };
            assert_eq!(e.code, code::BAD_SPEC, "{bad:?}");
        }
        assert_eq!(hub.list().len(), n, "만들지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 폴더·세션 종류별 기본값 (`[[defaults]]`): 칸마다 조건 있는 항목(kind > path) → 조건 없는 값. main은 띄우기 전에도 그 폴더의 값을 보이고
    /// (모드도) 처음 띄울 때 넘긴다. sub는 만들 때 정한다: kind 항목이 path 항목보다 먼저, 만들 때 다른 모드를 주면 거절
    #[tokio::test]
    async fn folder_and_kind_defaults_pick_per_field() {
        let (agent, _, hub, root) = setup("");
        let work = root.join("work");
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let cfg = format!(
            "[claude]\nsession_title = false\ndefault_model = \"haiku\"\ndefault_permission_mode = \"manual\"\n\
             [[defaults]]\nagent = \"claude\"\npath = \"{w}\"\nmodel = \"sonnet\"\npermission_mode = \"acceptEdits\"\n\
             [[defaults]]\nagent = \"claude\"\nkind = \"sub\"\nmodel = \"opus\"\neffort = \"low\"\n\
             [[defaults]]\nagent = \"other-agent\"\npath = \"{w}\"\nmodel = \"x\"\n",
            w = work.display()
        );
        std::fs::write(&hub.paths.config, cfg).unwrap();
        hub.reload_spec_defaults();
        let c = Some(ValueOrigin::Config);
        let em = |m: &str| Some(porchr_proto::EffectiveMode { mode: m.into(), origin: ValueOrigin::Config });
        let m = hub.create("claude", work.to_str().unwrap(), None).unwrap();
        assert_eq!(shown(&m), (Some("sonnet".into()), c, None, None), "그 폴더의 값 (다른 에이전트 항목은 맞지 않는다)");
        assert_eq!(m.info().launch_permission_mode, em("acceptEdits"), "띄우기 전에도 그 폴더의 모드");
        let elsewhere = hub.create("claude", other.to_str().unwrap(), None).unwrap();
        assert_eq!((shown(&elsewhere).0, elsewhere.info().launch_permission_mode), (Some("haiku".into()), em("manual")), "폴더 밖은 [claude] default_*");

        let sub = hub.create_in("claude", work.join("src").to_str().unwrap(), None, Some(&m.id)).unwrap();
        assert_eq!(shown(&sub), (Some("opus".into()), c, Some("low".into()), c), "sub는 kind 항목이 path 항목보다 먼저");
        assert_eq!(sub.permission_mode(), (Some("acceptEdits".into()), c), "모드는 kind 항목에 없어 path 항목 (부모보다 먼저, 만들 때 정한다)");
        let refused = hub.create_in("claude", work.to_str().unwrap(), Some("plan".into()), Some(&m.id)).err().unwrap();
        assert_eq!(refused.code, code::BAD_PERMISSION_MODE, "sub에 다른 모드를 주면 거절: {}", refused.message());

        let ui = Author::user(None);
        hub.prompt(&m, "질문".into(), &ui).unwrap();
        let launched = agent.specs.lock().unwrap().last().map(|x| (x.model.clone(), x.permission_mode.clone(), x.permission_origin)).unwrap();
        assert_eq!(launched, (Some(("sonnet".into(), ValueOrigin::Config)), Some("acceptEdits".into()), c), "처음 띄울 때 그 폴더의 값");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 부모 spec 물려받기는 폴더 값 뒤다: main에서 opus로 바꿔도 path만 적은 항목(sonnet)이 맞는 폴더의 sub는 sonnet. 폴더 값이 없는 칸은
    /// 부모의 값을 물려받는다
    #[tokio::test]
    async fn a_folder_value_comes_before_the_parent_spec() {
        let (_, _, hub, root) = setup("");
        let work = root.join("work");
        let sub_dir = work.join("src");
        std::fs::write(&hub.paths.config, format!("[claude]\nsession_title = false\n[[defaults]]\nagent = \"claude\"\npath = \"{}\"\nmodel = \"sonnet\"\n", sub_dir.display())).unwrap();
        hub.reload_spec_defaults();
        let m = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.spec_set(&m, set(&m, Some("opus"), Some("high")), &ui).await.unwrap();
        let sub = hub.create_in("claude", sub_dir.to_str().unwrap(), None, Some(&m.id)).unwrap();
        assert_eq!(shown(&sub), (Some("sonnet".into()), Some(ValueOrigin::Config), Some("high".into()), Some(ValueOrigin::Session)), "폴더 값 > 부모, 나머지는 부모");
        let same = hub.create_in("claude", work.to_str().unwrap(), None, Some(&m.id)).unwrap();
        assert_eq!(shown(&same).0.as_deref(), Some("opus"), "항목이 맞지 않는 폴더의 sub는 부모의 값");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 권한 모드 칸은 `session.permission_mode.set`과 같은 길로 (모델·effort 뒤에): 받아들이면 applied (CLI가 알린 모드), 거절하면
    /// rejected(`permission_mode`)와 그 오류
    #[tokio::test]
    async fn the_permission_mode_field_goes_the_permission_mode_way() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        let mut p = set(&s, None, None);
        p.permission_mode = Some("acceptEdits".into());
        let r = hub.spec_set(&s, p.clone(), &ui).await.unwrap();
        assert_eq!(r.permission_mode.map(|m| m.mode).as_deref(), Some("acceptEdits"));
        let ev = spec_events(&s);
        assert_eq!(ev.iter().map(|e| e.phase).collect::<Vec<_>>(), [SpecPhase::Requested, SpecPhase::Applied]);
        assert_eq!(ev[1].reported.as_ref().and_then(|r| r.permission_mode.as_deref()), Some("acceptEdits"));
        p.permission_mode = Some("bypassPermissions".into());
        assert!(hub.spec_set(&s, p, &ui).await.is_err());
        let last = spec_events(&s).pop().unwrap();
        assert_eq!((last.phase, last.failed), (SpecPhase::Rejected, vec!["permission_mode".to_string()]));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 모델이 거절돼도 같이 바꾼 권한 모드 칸은 보낸다 (requested에 든 칸은 모두 결과 이벤트가 있다). 일부만 됐으니 RPC는 결과, `failed`에
    /// 모델과 CLI의 글
    #[tokio::test]
    async fn a_refused_model_does_not_drop_the_permission_mode_field() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        let mut p = set(&s, Some("nope"), None);
        p.permission_mode = Some("acceptEdits".into());
        let r = hub.spec_set(&s, p, &ui).await.unwrap();
        assert_eq!(r.failed, [SpecFailure { field: "model".into(), error: "Model 'nope' not found".into() }]);
        assert_eq!(r.permission_mode.map(|m| m.mode).as_deref(), Some("acceptEdits"), "된 칸의 결과");
        assert!(agent.calls().contains(&ControlRequest::SetPermissionMode { mode: "acceptEdits".into() }), "권한 모드도 보냈다");
        let ev = spec_events(&s);
        assert_eq!(ev.iter().map(|e| e.phase).collect::<Vec<_>>(), [SpecPhase::Requested, SpecPhase::Rejected, SpecPhase::Applied]);
        assert_eq!(ev[1].failed, ["model"]);
        assert_eq!(ev[2].reported.as_ref().and_then(|r| r.permission_mode.as_deref()), Some("acceptEdits"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 모델·effort가 답 없이 기한을 다 썼으면 권한 모드 칸은 보내지 않는다 (기한이 없다: 늦게 받은 CLI와 기록이 어긋나거나 끝난
    /// claude를 다시 띄우지 않게). 그 칸은 보내지 않았다는 글로 rejected, 권한 모드는 그대로
    #[tokio::test(start_paused = true)]
    async fn no_answer_to_the_model_leaves_the_permission_mode_field_unsent() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        let mode = s.permission_mode().0;
        agent.hang.store(true, Ordering::SeqCst);
        let mut p = set(&s, Some("opus"), None);
        p.permission_mode = Some("acceptEdits".into());
        assert_eq!(hub.spec_set(&s, p, &ui).await.unwrap_err().code, code::AGENT_NO_ANSWER);
        assert!(!agent.calls().iter().any(|c| matches!(c, ControlRequest::SetPermissionMode { .. })), "권한 모드는 보내지 않는다: {:?}", agent.calls());
        let ev = spec_events(&s);
        assert_eq!(ev.iter().map(|e| e.phase).collect::<Vec<_>>(), [SpecPhase::Requested, SpecPhase::Rejected, SpecPhase::Rejected], "모델(답 없음)·권한 모드(보내지 않음)");
        assert_eq!(ev[1].failed, ["model"]);
        assert_eq!(ev[2].failed, ["permission_mode"]);
        assert!(ev[2].error.as_deref().is_some_and(|e| e.starts_with("not sent") || e.starts_with("보내지 않았다")), "{:?}", ev[2].error);
        assert_eq!(ev[2].spec.permission_mode, s.cli_mode(), "그 CLI의 지금 모드");
        assert_eq!((s.permission_mode().0, s.cli_mode().as_deref()), (mode, Some("default")), "권한 모드는 그대로");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 대화 전에 모델과 권한 모드를 같이 바꾸고 권한 모드만 거절되면: 모델은 다음에 띄울 때 가고(`next_launch`) RPC는 결과, `failed`에
    /// 권한 모드와 CLI의 글. 머리줄의 spec은 바꾼 모델
    #[tokio::test]
    async fn before_the_conversation_a_refused_mode_leaves_the_model_set() {
        let (_, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        let mut p = set(&s, Some("opus"), None);
        p.permission_mode = Some("bypassPermissions".into());
        let r = hub.spec_set(&s, p, &ui).await.unwrap();
        assert_eq!(r.delivery, Some(SpecDelivery::NextLaunch));
        assert_eq!(r.failed, [SpecFailure { field: "permission_mode".into(), error: "Cannot set permission mode to bypassPermissions".into() }]);
        assert_eq!((r.spec.model.as_deref(), r.permission_mode), (Some("opus"), None));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 턴 끝에 보낸 spec에 답이 없으면 (보낸 바로 뒤 claude가 끝남) `rejected`(답 없음)로 턴 끝에 바꾼다던 줄을 닫는다. spec은 그대로
    #[tokio::test(start_paused = true)]
    async fn no_answer_to_a_turn_end_send_closes_the_line() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        let r = hub.spec_set(&s, set(&s, Some("opus"), None), &ui).await.unwrap();
        assert_eq!(r.delivery, Some(SpecDelivery::TurnEnd));
        agent.hang.store(true, Ordering::SeqCst);
        turn_end(&agent, 0);
        s.spec_settled(SPEC_WAIT * 2).await;
        let ev = spec_events(&s);
        assert_eq!(ev.iter().map(|e| e.phase).collect::<Vec<_>>(), [SpecPhase::Requested, SpecPhase::Rejected]);
        assert_eq!((ev[1].failed.clone(), ev[1].spec.model.as_deref(), ev[1].delivery), (vec!["model".to_string()], Some("opus"), Some(SpecDelivery::NextLaunch)));
        assert_eq!(s.agent_spec().model.as_deref(), Some("opus"), "spec은 그대로 (다음에 띄울 때 넘긴다)");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 두 클라이언트가 같이 바꿔도 보내기와 묻기가 섞이지 않는다 (세션마다 하나씩)
    #[tokio::test]
    async fn concurrent_changes_do_not_interleave() {
        let (agent, _, hub, root) = setup("");
        let s = new_session(&hub, &root);
        let ui = Author::user(None);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        turn_end(&agent, 0);
        *agent.delay.lock().unwrap() = Duration::from_millis(30);
        let (a, b) = tokio::join!(hub.spec_set(&s, set(&s, Some("opus"), None), &ui), hub.spec_set(&s, set(&s, Some("sonnet"), None), &ui));
        assert!(a.is_ok() && b.is_ok());
        assert_eq!(sent(&agent), ["model=opus", "settings", "model=sonnet", "settings"]);
        assert_eq!(s.agent_spec().model.as_deref(), Some("sonnet"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 세션의 CLI가 로그인하지 않고 알린 줄어든 목록(`login: false`)은 기억한 목록(새 세션에 내는 것)을 덮지 않고 에이전트 상태의 로그인만
    /// 바꾼다 (`agents.changed`). 그 세션의 이벤트는 그대로 남는다. 로그인한 CLI가 알리면 목록과 로그인 true
    #[tokio::test]
    async fn a_list_from_a_logged_out_cli_keeps_the_remembered_one() {
        let (agent, _, hub, root) = setup("");
        let mut changes = hub.changes_tx.subscribe();
        let ui = Author::user(None);
        let s = new_session(&hub, &root);
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        agent.sink(0).event(models());
        assert_eq!(hub.models.get("claude").map(|m| m.len()), Some(2));
        let alias = |v: &str| AgentModel { value: v.into(), display_name: None, description: None, resolved_model: None, supports_effort: None, effort_levels: vec![] };
        let short = vec![alias("default"), alias("opus")];
        agent.sink(0).event(EventBody::AvailableModels(AvailableModels { models: short.clone(), login: Some(false) }));
        assert_eq!(hub.models.get("claude").map(|m| m.len()), Some(2), "기억한 목록은 그대로");
        let status = hub.agent_statuses().agents.into_iter().next().unwrap();
        assert_eq!((status.agent.as_str(), status.command.as_str(), status.login), ("claude", "claude", Some(false)));
        let last = s.read_after(0).unwrap().into_iter().rev().find_map(|e| if let EventBody::AvailableModels(m) = e.body { Some(m) } else { None });
        assert_eq!(last.map(|m| (m.models, m.login)), Some((short, Some(false))), "그 세션의 이벤트는 그대로");
        let t = new_session(&hub, &root);
        let first = t.read_after(0).unwrap().into_iter().find_map(|e| if let EventBody::AvailableModels(m) = e.body { Some(m) } else { None });
        assert_eq!(first.map(|m| m.models.len()), Some(2), "새 세션에는 기억한 목록");
        agent.sink(0).event(models());
        assert_eq!(hub.agent_statuses().agents[0].login, Some(true), "로그인한 CLI가 알리면 다시 true");
        let seen: Vec<(Option<bool>, Option<bool>)> = std::iter::from_fn(|| changes.try_recv().ok())
            .filter_map(|c| if let crate::session::SessionChange::Agents(a) = c { Some((a.found, a.login)) } else { None })
            .collect();
        let found = Some(true);
        assert_eq!(seen, [(found, None), (found, Some(true)), (found, Some(false)), (found, Some(true))], "띄우면 찾음, 그 뒤 로그인이 바뀔 때마다 알린다");
        let file: serde_json::Value = serde_json::from_slice(&std::fs::read(hub.paths.state.join("models.json")).unwrap()).unwrap();
        assert_eq!((file["agents"]["claude"]["login"].as_bool(), file["agents"]["claude"]["models"].as_array().map(|m| m.len())), (Some(true), Some(2)));
        std::fs::remove_dir_all(root).unwrap();
    }
}
