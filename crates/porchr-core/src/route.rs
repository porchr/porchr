//! 에이전트 프로세스 하나의 sink. 어댑터는 출력을 이것에 넘기고, 이것은 그 프로세스가 **지금 붙은** 세션에 넘긴다.
//!
//! 에이전트가 새 대화를 열면(Claude `/clear`: 턴 끝의 대화 id가 바뀐다) 코어가 그 턴 끝에서 세션을 가르고([`crate::hub::Hub::split`]),
//! 이것이 가리키는 세션을 새 세션으로 바꾼다. 그 뒤의 원본 줄·이벤트는 새 세션 폴더에 간다 (한 줄이 두 파일에 나뉘지 않는다).
//! porchr MCP 서버는 띄울 때의 세션 id를 들고 있으니, 코어는 MCP 요청을 이 실행 id(`launchId`)로 찾아 지금 세션에 보낸다.
//! 에이전트가 자기 도구로 캔버스를 다 쓰면 그 도구 호출 이벤트를 세션에 남긴 뒤 알린다 ([`crate::canvas::Watch`])

use crate::adapter::{AgentSink, RawIo, UsageLimitHit};
use crate::domain::pair;
use crate::hub::Hub;
use crate::session::Session;
use porchr_proto::{ElicitationRequest, EventBody, PermissionRequest};
use serde_json::Value;
use std::sync::{Arc, Mutex, Weak};

pub struct ProcessSink {
    hub: Weak<Hub>,
    /// 이 실행의 id (`agent_launch.launchId`, 원본 실행 머리줄)
    pub launch_id: String,
    target: Mutex<Arc<Session>>,
    /// 이번 턴 끝에 어댑터가 알린 대화 id와 까닭. `turn_ended`를 받을 때 쓴다
    pending: Mutex<Option<(String, Option<String>)>>,
    /// 이번 턴이 사용량 한도로 끝났다 (어댑터가 턴 끝 앞에 알린다)
    limit: Mutex<Option<UsageLimitHit>>,
    /// 코어가 이 프로세스를 물렸다 (바깥에서 더한 턴을 잇게 다시 띄웠다): 세션에는 새 프로세스가 붙었으니
    /// 이 프로세스의 원본 줄만 남기고 이벤트·요청·끝남은 세션에 넘기지 않는다 (끝나면 중계를 잊기만 한다)
    retired: std::sync::atomic::AtomicBool,
    /// 이 프로세스가 캔버스를 쓰나 본다 (캔버스 폴더는 띄울 때의 main 폴더: `/clear`로 넘어가도 같은 폴더다)
    canvas: Option<crate::canvas::Watch>,
}

impl ProcessSink {
    pub fn new(hub: Weak<Hub>, launch_id: String, target: Arc<Session>) -> Self {
        Self { hub, launch_id, target: Mutex::new(target), pending: Mutex::new(None), limit: Mutex::new(None), retired: Default::default(), canvas: None }
    }

    /// 이 프로세스가 캔버스 폴더 `dir`에 쓰는 것을 알린다 (상대 경로는 `cwd`에서 푼다)
    pub fn with_canvas(self, dir: std::path::PathBuf, cwd: std::path::PathBuf) -> Self {
        Self { canvas: Some(crate::canvas::Watch::new(dir, cwd)), ..self }
    }

    /// 이 프로세스를 물린다 ([`Self::retired`])
    pub(crate) fn retire(&self) {
        self.retired.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn is_retired(&self) -> bool {
        self.retired.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 이 프로세스가 지금 붙은 세션
    pub fn target(&self) -> Arc<Session> {
        self.target.lock().unwrap().clone()
    }

    pub(crate) fn set_target(&self, s: Arc<Session>) {
        *self.target.lock().unwrap() = s;
    }
}

impl AgentSink for ProcessSink {
    fn raw(&self, io: RawIo<'_>) {
        self.target().raw(io);
    }

    fn event(&self, mut body: EventBody) {
        if self.is_retired() {
            return;
        }
        // 실행 id는 코어가 채운다 (어댑터마다 잊지 않게)
        if let EventBody::AgentLaunch(l) = &mut body {
            l.launch_id.get_or_insert_with(|| self.launch_id.clone());
        }
        let target = self.target();
        // 어댑터가 턴 끝 앞에 사용량 한도를 알렸다: 그 턴 끝에 적는다 (기록·끝 보고·session_wait가 끝난 까닭을 안다)
        if let EventBody::TurnEnded(t) = &mut body {
            t.usage_limit |= self.limit.lock().unwrap().is_some();
        }
        let EventBody::TurnEnded(ended) = &body else {
            // 캔버스를 다 썼다: 그 도구 호출의 끝을 남긴 뒤 알린다 (알림을 받은 UI가 대화에서 그 블록을 찾는다)
            let written = self.canvas.as_ref().and_then(|c| c.see(&body));
            target.event(body);
            if let (Some(w), Some(hub)) = (written, self.hub.upgrade()) {
                hub.canvas_written(&target, w);
            }
            return;
        };
        // 그 턴이 모델을 불렀나 (에이전트가 스스로 연 턴 동안 멈춰 둔 자동 이어 가기를 턴 끝에 정한다)
        let (model_calls, turn_error) = (ended.num_turns, ended.is_error);
        // 그 턴을 연 것 (턴 끝 뒤 우편함 글이 다음 턴을 열기 전에): 한도로 끝난 턴이면 이어 간 턴도 그것으로 연다. 모르면(이 코어에서 열린 턴이
        // 아니다) 사용자: 알리지 않는 것보다 알리는 쪽
        let opener = target.turn_opener().unwrap_or((porchr_proto::TurnOpener::User, None));
        let hub = self.hub.upgrade();
        // 사용자가 멈췄거나 닫는 중인 턴이면 거절하며 쓴 말을 보내지 않는다 (닫는 동안 턴을 마저 끝내는 에이전트가 있다)
        if let Some(h) = hub.as_ref().filter(|h| h.gave_up(&target)) {
            h.drop_rejection(&target);
        }
        // 한도로 끝난 턴이면 이어 갈 것인지를 보고보다 먼저 적어 둔다 (보고를 바로 받은 쪽이 일을 다시 보내지 않게)
        let hit = self.limit.lock().unwrap().clone();
        if let (Some(h), Some(p), Some(hit)) = (&hub, target.report_to(), hit) {
            h.auto_continue_announce(&target, &hit, &p);
        }
        // 턴 끝 앞: 부모의 글로 연 sub 턴이면 마지막 글을 부모 우편함에. 기다리는 쪽이 이 턴이 끝난 것을 볼 때는 이미 있다
        let parent = hub.as_ref().and_then(|h| h.report_turn_end(&target, ended));
        // 그 턴의 대화 id가 짝 상태를 바꾸나 ([`crate::domain::pair`]): 같다 / fork한 대화가 생겼다 / 새 대화(가르기)
        let change = self.pending.lock().unwrap().take();
        let step = change.map(|(id, trigger)| (pair::step(&target.pair(), pair::Event::TurnEnded { conversation: &id }), trigger));
        // 멈춘 턴 되감기 (porchr#27): 되감을 턴이면 턴 끝을 남겨도 쉼으로 두지 않는다. 턴 끝을 남기기 전에 정한다 (그사이 다음 턴이 열리지
        // 않게). 세션을 가르는 턴(새 대화)은 되감지 않는다
        let rewind = match (&hub, &step) {
            (Some(h), None | Some(((_, pair::Step::Same | pair::Step::Launch(_) | pair::Step::ForkTook(_)), _))) => h.rewind_plan(&target, ended),
            _ => {
                target.take_rewind();
                None
            }
        };
        // 턴 중에 바꾼 agent spec: 이 턴 끝에 보낸다. 답을 받을 때까지 쉼으로 두지 않는다 (다음 질문이 앞 spec으로 돌지 않게). 턴 끝을
        // 남기기 전에 정한다. 세션을 가르는 턴은 가르며 정한다 (보낼 것은 프로세스와 같이 새 세션으로 넘어간다: [`Hub::split`])
        let limited = self.limit.lock().unwrap().is_some();
        let mut spec = match (&hub, &step) {
            (Some(h), None | Some(((_, pair::Step::Same | pair::Step::Launch(_) | pair::Step::ForkTook(_)), _))) => h.spec_plan(&target, !limited),
            _ => None,
        };
        match step {
            // `Launch`·`Opened`는 턴 끝에 오지 않는다 (표)
            None | Some(((_, pair::Step::Same | pair::Step::Launch(_) | pair::Step::Opened(_)), _)) => target.event(body),
            // fork한 대화의 첫 턴 끝: 그 뒤로는 그 대화를 잇는다. 가르지 않는다 (턴 끝을 알리기 전에 적는다: 턴 끝을 본 UI가 대화 id를 안다)
            Some(((next, pair::Step::ForkTook(_)), _)) => {
                target.set_pair(&next);
                // 그 뒤로 바깥에서 더한 턴은 지금 길이 뒤부터 본다 (fork한 대화는 첫 글 때 앞 대화의 줄을 그 entrypoint째 베껴 만든다:
                // 바깥 턴으로 보지 않게)
                if let Some(h) = &hub {
                    h.mark_record_now(&target);
                }
                target.event(body);
            }
            Some(((_, pair::Step::Split(new_id)), trigger)) => {
                // 턴 끝을 앞 세션에 남기고 바로 가른다. 그사이 앞 세션에 온 질문은 가른 뒤에 받는다 (그때는 앞 세션에 프로세스가 없어 새로 띄운다)
                let _one = target.prompt_lock.lock().unwrap();
                target.event(body);
                match &hub {
                    Some(hub) => spec = hub.split(self, &target, &new_id, trigger.as_deref(), !limited),
                    None => {
                        target.set_agent_session_id(&new_id);
                        target.set_record_mark(Some(0));
                    }
                }
            }
        }
        // 그 턴 끝을 남긴 뒤 되감기를 묻는다. 답이 오면 turn_rewound·쉼·우편함 글
        let rewinding = rewind.is_some();
        if let (Some(h), Some(plan)) = (&hub, rewind) {
            h.rewind_start(&target, plan);
        }
        // 가른 턴: 프로세스가 붙은 세션(가른 새 세션, 가르지 못했으면 그대로)에 보낸다
        if let (Some(h), Some(gen)) = (&hub, spec) {
            h.spec_start(&self.target(), gen);
        }
        // 턴 끝 뒤 (잠금을 놓은 뒤): 세션 제목을 질문 때 묻지 못했거나 답을 받지 못했으면 이 턴의 글로 다시 (턴이 끝날
        // 때까지 제어 요청에 답하지 않는 CLI 판도 이름을 얻게, 묻는 중이거나 이미 받았으면 아무것도 하지 않는다), 흐름의 넘기기(승인했으면
        // 다음 단계를 띄운다), 이 세션의 우편함 글을 전하고, 끝 보고를 넣은 부모에게도
        if let Some(hub) = hub {
            // 되감을 턴의 끝에는 그 글로 세션 제목을 다시 묻지 않는다 (에이전트가 모르게 될 글로 이름이 붙지 않게. 되감지 못하면 다음 질문 때)
            if !rewinding {
                hub.title_after_prompt(&target);
            }
            // 이 턴까지 본 기록의 길이 (그 턴 동안 CLI가 다시 붙인 옛 모드 줄 뒤). 가른 턴이면 그 턴이 돈 앞 세션의 대화와 프로세스가 붙은
            // 새 세션의 대화 둘 다
            hub.note_record_seen_now(&target);
            if !Arc::ptr_eq(&self.target(), &target) {
                hub.note_record_seen_now(&self.target());
            }
            hub.flow_after_turn(&target);
            hub.deliver_logged(&target);
            let now = self.target();
            if !Arc::ptr_eq(&now, &target) {
                hub.deliver_logged(&now);
            }
            // 사용량 한도로 끝난 턴: 우편함 글로 다음 턴이 열리지 않았으면 한도가 풀리길 기다렸다가 이어 간다.
            // 끝 보고를 받은 부모는 이어 간 턴이 끝나면 다시 보고를 받는다. 한도가 아닌 턴 끝이면 잇달아 센 수를 다시 센다
            // 꺼낸 뒤 놓는다 (match 대상에 두면 match가 끝날 때까지 `limit`을 쥔 채 이어 가기를 정한다)
            let hit = self.limit.lock().unwrap().take();
            match hit {
                Some(hit) => hub.auto_continue_after_turn(&now, hit, parent.as_ref().map(|p| p.id.clone()), opener),
                None => hub.auto_continue_turn_ok(&now, model_calls, turn_error),
            }
            // 이어 가기를 정한 뒤에 전한다: 보고에 porchr가 이어 가는지를 적는다
            if let Some(p) = &parent {
                hub.deliver_logged(p);
            }
            // 가른 턴: 그 턴을 연 앞 세션에 멈춰 둔 기다리기가 남지 않게 닫는다 (대화는 새 세션으로 갔다)
            if !Arc::ptr_eq(&now, &target) {
                hub.auto_continue_agent_turn_end(&target, None, true);
            }
        }
    }

    fn permission_requested(&self, request: PermissionRequest, agent_data: Value) {
        if self.is_retired() {
            return;
        }
        self.target().permission_requested(request, agent_data);
    }

    fn turn_progress(&self, chars: u64) {
        if self.is_retired() {
            return;
        }
        self.target().turn_progress(chars);
    }

    fn elicitation_requested(&self, request: ElicitationRequest, agent_data: Value) {
        if self.is_retired() {
            return;
        }
        self.target().elicitation_requested(request, agent_data);
    }

    fn request_withdrawn(&self, request_id: &str) {
        if self.is_retired() {
            return;
        }
        self.target().request_withdrawn(request_id);
    }

    fn exited(&self, code: Option<i32>) {
        let target = self.target();
        let hub = self.hub.upgrade();
        if self.is_retired() {
            crate::plog!("{}", t!("hub.retired_exited", id = target.id, code = format!("{code:?}")));
            if let Some(hub) = hub {
                hub.forget_route(&self.launch_id);
            }
            return;
        }
        if let Some(h) = hub.as_ref().filter(|h| target.state().in_turn() && h.gave_up(&target)) {
            h.drop_rejection(&target);
        }
        // 턴 도중에 끝났으면 그 턴의 끝도 부모에게 보고한다 (process_exited)
        let parent = match &hub {
            Some(h) if target.state().in_turn() => h.report_turn_end(&target, &porchr_proto::TurnEnded::new("process_exited", true)),
            // 쉬는 동안 백그라운드 작업과 함께 끝났다 (사용자가 닫은 것이 아니다): 부모는 그 작업 뒤의 보고가 더 온다고 들었다
            Some(h) => h.report_lost_tasks(&target),
            _ => None,
        };
        target.exited(code);
        // 사용자가 닫은 프로세스면 다시 띄우지 않는다 (글은 우편함에 남는다)
        let closed_by_user = target.closing.swap(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(hub) = hub {
            hub.forget_route(&self.launch_id);
            // 턴 도중에 끝났어도 넘기기는 그 턴의 끝으로 본다
            hub.flow_after_turn(&target);
            // 에이전트가 스스로 연 턴 도중에 끝났으면 멈춰 둔 자동 이어 가기는 그만둔다 (오류로 끝난 턴)
            hub.auto_continue_agent_turn_end(&target, None, true);
            // 도는 턴에 쌓인 우편함 글은 그 턴이 끝난 것이니 전한다 (프로세스를 다시 띄운다)
            if !closed_by_user {
                hub.deliver_logged(&target);
            }
            if let Some(p) = parent {
                hub.deliver_logged(&p);
            }
        }
    }

    fn conversation(&self, agent_session_id: &str, trigger: Option<&str>) {
        *self.pending.lock().unwrap() = Some((agent_session_id.to_string(), trigger.map(String::from)));
    }

    fn opened(&self, agent_session_id: &str) {
        if self.is_retired() {
            return;
        }
        let target = self.target();
        match pair::step(&target.pair(), pair::Event::Opened { conversation: agent_session_id }) {
            // 대화 id만 적는다: `started`는 질문을 보낼 때 켜진다 (그것과 엇갈려도 되돌리지 않게)
            (_, pair::Step::Opened(id)) => {
                target.set_agent_session_id(&id);
                target.changed();
            }
            (next, pair::Step::ForkTook(_)) => target.set_pair(&next),
            _ => {}
        }
    }

    fn logged_out(&self) {
        self.target().logged_out();
    }

    fn agent_titled(&self, title: &str) {
        if self.is_retired() {
            return;
        }
        self.target().agent_titled(title);
    }

    fn usage_limited(&self, hit: UsageLimitHit) {
        *self.limit.lock().unwrap() = Some(hit);
    }

    fn agent_title_changed(&self, title: &str) {
        if self.is_retired() {
            return;
        }
        self.target().agent_title_changed(title);
    }

    fn settings_reported(&self, model: Option<&str>, effort: Option<Option<&str>>) {
        if self.is_retired() {
            return;
        }
        self.target().settings_reported(model, effort);
    }
}
