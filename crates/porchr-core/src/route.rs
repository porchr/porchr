//! 에이전트 프로세스 하나의 sink (ADR-0033). 어댑터는 출력을 이것에 넘기고, 이것은 그 프로세스가 **지금 붙은** 세션에 넘긴다.
//!
//! 에이전트가 새 대화를 열면(Claude `/clear`: 턴 끝의 대화 id가 바뀐다) 코어가 그 턴 끝에서 세션을 가르고([`crate::hub::Hub::split`]),
//! 이것이 가리키는 세션을 새 세션으로 바꾼다. 그 뒤의 원본 줄·이벤트는 새 세션 폴더에 간다 (한 줄이 두 파일에 나뉘지 않는다).
//! porchr MCP 서버는 띄울 때의 세션 id를 들고 있으니, 코어는 MCP 보드 요청을 이 실행 id(`launchId`)로 찾아 지금 세션에 보낸다

use crate::adapter::{AgentSink, RawIo};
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
}

impl ProcessSink {
    pub fn new(hub: Weak<Hub>, launch_id: String, target: Arc<Session>) -> Self {
        Self { hub, launch_id, target: Mutex::new(target), pending: Mutex::new(None) }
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
        // 실행 id는 코어가 채운다 (어댑터마다 잊지 않게)
        if let EventBody::AgentLaunch(l) = &mut body {
            l.launch_id.get_or_insert_with(|| self.launch_id.clone());
        }
        let target = self.target();
        let change = if matches!(body, EventBody::TurnEnded(_)) { self.pending.lock().unwrap().take() } else { None };
        let Some((new_id, trigger)) = change.filter(|(id, _)| *id != target.agent_session_id()) else {
            target.event(body);
            return;
        };
        // 턴 끝을 앞 세션에 남기고 바로 가른다. 그사이 앞 세션에 온 질문은 가른 뒤에 받는다 (그때는 앞 세션에 프로세스가 없어 새로 띄운다)
        let _one = target.prompt_lock.lock().unwrap();
        target.event(body);
        match self.hub.upgrade() {
            Some(hub) => hub.split(self, &target, &new_id, trigger.as_deref()),
            None => target.set_agent_session_id(&new_id),
        }
    }

    fn permission_requested(&self, request: PermissionRequest, agent_data: Value) {
        self.target().permission_requested(request, agent_data);
    }

    fn elicitation_requested(&self, request: ElicitationRequest, agent_data: Value) {
        self.target().elicitation_requested(request, agent_data);
    }

    fn request_withdrawn(&self, request_id: &str) {
        self.target().request_withdrawn(request_id);
    }

    fn exited(&self, code: Option<i32>) {
        self.target().exited(code);
        if let Some(hub) = self.hub.upgrade() {
            hub.forget_route(&self.launch_id);
        }
    }

    fn conversation(&self, agent_session_id: &str, trigger: Option<&str>) {
        *self.pending.lock().unwrap() = Some((agent_session_id.to_string(), trigger.map(String::from)));
    }
}
