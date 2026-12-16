//! 흐름 서브시스템: 흐름 파일들과 넘기기의 상태, 그 잠금. Hub의 흐름 코드(`hub/flow.rs`)는 이 struct의 메서드로만 본다·바꾼다.
//!
//! 잠금: 여기 잠금은 모두 짧게 쥔다. 흐름 파일은 닫힘 안에서만 본다·바꾼다 ([`FlowSystem::with`]: 잠금을 돌려주지 않으니 쥔 채 세션의
//! `prompt_lock`·우편함·세션 목록을 잡는 코드를 쓸 자리가 없다. 값을 돌려받아 잠금을 놓은 뒤에 알린다). 흐름 잠금 안에서 끝난 넘기기를
//! 적는다 ([`FlowSystem::settle`]: 흐름 → 끝난 넘기기 차례). 차례 전체는 `hub.rs` 머리 주석

use crate::flow::Flows;
use porchr_proto::rpc::FlowHandoffResult;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::futures::Notified;
use tokio::sync::Notify;

/// 흐름 파일에 남지 않는 끝난 넘기기(거절·닫힘)를 기억해 두는 수 (기다리는 도구가 읽는다)
const SETTLED_KEEP: usize = 256;

pub(crate) struct FlowSystem {
    /// 흐름들 (`flows/<id>/flow.json`이 원본)
    flows: Mutex<Flows>,
    /// 넘기기가 바뀌었다 (`flow.wait`를 깨운다)
    wake: Notify,
    /// 에이전트가 낸 넘기기 → 그때의 보고 (넘길 때 고쳤는지 맞대 본다)
    proposed: Mutex<HashMap<String, String>>,
    /// 흐름 파일에 남지 않는 끝난 넘기기 (거절·닫힘)
    settled: Mutex<HashMap<String, FlowHandoffResult>>,
    /// 다음 단계를 띄우는 중인 넘기기 (턴 끝과 프로세스 끝이 같이 불러도 한 번만)
    starting: Mutex<HashSet<String>>,
    /// 띄울 때 사용자의 문이 켜져 있던 실행 id (그 프로세스는 `flow_handoff`를 묻지 않고 부른다: 그 뒤 문을 꺼도 사용자에게 묻는다)
    launch_gates: Mutex<HashSet<String>>,
}

impl FlowSystem {
    /// 흐름 폴더(`<state>/flows`)의 흐름 파일들을 읽는다
    pub(crate) fn load(dir: PathBuf) -> Self {
        Self {
            flows: Mutex::new(Flows::load(dir)),
            wake: Notify::new(),
            proposed: Mutex::new(HashMap::new()),
            settled: Mutex::new(HashMap::new()),
            starting: Mutex::new(HashSet::new()),
            launch_gates: Mutex::new(HashSet::new()),
        }
    }

    /// 흐름 파일들을 잠금 안에서 본다·바꾼다. 닫힘이 돌려준 값만 밖으로 나온다 (닫힘 안에서 세션의 잠금·세션 목록을 잡지 않는다)
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Flows) -> R) -> R {
        f(&mut self.flows.lock().unwrap())
    }

    /// 넘기기를 기다리는 쪽을 깨운다
    pub(crate) fn wake(&self) {
        self.wake.notify_waiters();
    }

    /// 다음 깨우기 ([`Self::wake`])
    pub(crate) fn woken(&self) -> Notified<'_> {
        self.wake.notified()
    }

    /// 에이전트가 낸 넘기기의 보고를 기억한다
    pub(crate) fn propose(&self, handoff_id: &str, report: String) {
        self.proposed.lock().unwrap().insert(handoff_id.to_string(), report);
    }

    /// 에이전트가 낸 그때의 보고
    pub(crate) fn proposed(&self, handoff_id: &str) -> Option<String> {
        self.proposed.lock().unwrap().get(handoff_id).cloned()
    }

    /// 넘기기가 끝났다: 낸 보고를 잊는다
    pub(crate) fn forget_proposed(&self, handoff_id: &str) {
        self.proposed.lock().unwrap().remove(handoff_id);
    }

    /// 흐름 파일에 남지 않는 끝난 넘기기를 적는다 ([`SETTLED_KEEP`]이 차면 비우고)
    pub(crate) fn settle(&self, handoff_id: &str, result: FlowHandoffResult) {
        let mut keep = self.settled.lock().unwrap();
        if keep.len() >= SETTLED_KEEP {
            keep.clear();
        }
        keep.insert(handoff_id.to_string(), result);
    }

    /// 끝난 넘기기의 결과 ([`Self::settle`])
    pub(crate) fn settled(&self, handoff_id: &str) -> Option<FlowHandoffResult> {
        self.settled.lock().unwrap().get(handoff_id).cloned()
    }

    /// 그 넘기기의 다음 단계를 띄우기 시작한다. 이미 띄우는 중이면 false
    pub(crate) fn begin_start(&self, handoff_id: &str) -> bool {
        self.starting.lock().unwrap().insert(handoff_id.to_string())
    }

    /// 다음 단계 띄우기가 끝났다
    pub(crate) fn end_start(&self, handoff_id: &str) {
        self.starting.lock().unwrap().remove(handoff_id);
    }

    /// 다음 단계를 띄우는 중인 넘기기가 있다 (drain이 기다린다)
    pub(crate) fn starting_any(&self) -> bool {
        !self.starting.lock().unwrap().is_empty()
    }

    /// 이 실행을 띄울 때 사용자의 문이 켜져 있었다
    pub(crate) fn gate_launch(&self, launch_id: &str) {
        self.launch_gates.lock().unwrap().insert(launch_id.to_string());
    }

    /// 이 실행을 띄울 때 사용자의 문이 켜져 있었나
    pub(crate) fn launch_gated(&self, launch_id: &str) -> bool {
        self.launch_gates.lock().unwrap().contains(launch_id)
    }

    /// 프로세스가 끝났다: 그 실행을 잊는다
    pub(crate) fn forget_launch(&self, launch_id: &str) {
        self.launch_gates.lock().unwrap().remove(launch_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use porchr_proto::rpc::{FlowStepName, HandoffStatus};

    fn result(id: &str) -> FlowHandoffResult {
        FlowHandoffResult {
            handoff_id: id.into(),
            flow_id: "f".into(),
            status: HandoffStatus::Rejected,
            from: porchr_proto::FlowStepRef { index: 1, name: "a".into(), session_id: "s".into() },
            next: FlowStepName { index: 2, name: "b".into() },
            report_path: "/r".into(),
            next_session_id: None,
            edited: false,
            message: None,
        }
    }

    #[test]
    fn settled_handoffs_are_kept_up_to_a_limit() {
        let dirs = crate::testdir::TestDirs::new("porchr-flowsys");
        let f = FlowSystem::load(dirs.dir());
        for n in 0..SETTLED_KEEP {
            f.settle(&format!("h{n}"), result(&format!("h{n}")));
        }
        assert!(f.settled("h0").is_some() && f.settled(&format!("h{}", SETTLED_KEEP - 1)).is_some());
        f.settle("new", result("new"));
        assert!(f.settled("h0").is_none(), "차면 비우고 적는다");
        assert_eq!(f.settled("new").map(|r| r.handoff_id), Some("new".to_string()));
    }

    #[test]
    fn a_handoff_starts_once_at_a_time() {
        let dirs = crate::testdir::TestDirs::new("porchr-flowsys");
        let f = FlowSystem::load(dirs.dir());
        assert!(f.begin_start("h"));
        assert!(!f.begin_start("h"), "띄우는 중이면 다시 띄우지 않는다");
        f.end_start("h");
        assert!(f.begin_start("h"));
    }
}
