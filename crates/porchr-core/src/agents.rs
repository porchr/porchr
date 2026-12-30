//! 에이전트 CLI의 상태: 찾음·판·로그인·고를 수 있는 모델 (`agents.get`, 알림 `agents.changed`).
//!
//! 코어가 에이전트마다 하나 갖고, 바뀌면 모든 연결에 알린다 (UI가 붙을 때 `agents.get`으로 받고, 바뀌면 알림으로). 채우는 곳:
//! - 코어가 뜰 때 뒤에서 하는 확인과 `agents.check` (`hub/agent_check.rs`: 판, 로그인, 세션 없이 모델 목록 받기)
//! - 세션의 CLI가 알린 모델 목록과 같이 온 로그인 ([`AgentStatuses::session_models`])
//! - 세션의 CLI를 띄웠다·찾지 못했다
//!
//! 로그인은 모델 목록 기억(`models.json`)에도 둔다: 코어가 다시 뜨면 확인이 끝날 때까지 그 값이다 (`login_checked`가 false: UI는 그 값만으로
//! 주의 알림을 띄우지 않는다). 로그인하지 않은 CLI가 알린 줄어든 목록은 기억한 목록을 덮지 않고 로그인만 바꾼다.

use crate::session::SessionChange;
use crate::spec::ModelCache;
use porchr_proto::rpc::{AgentStatus, AgentsResult};
use porchr_proto::AgentModel;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// 아직 확인하지 않은 에이전트의 상태
pub fn status_of(a: &dyn crate::adapter::AgentAdapter) -> AgentStatus {
    AgentStatus {
        agent: a.name().into(),
        command: a.command(),
        found: None,
        version: None,
        login: None,
        login_checked: false,
        display_name: Some(a.display_name().into()),
        permission_modes: a.shown_permission_modes(),
        models: vec![],
    }
}

pub struct AgentStatuses {
    /// 에이전트 이름 → 상태 (코어가 띄울 수 있는 에이전트만)
    map: Mutex<BTreeMap<String, AgentStatus>>,
    models: Arc<ModelCache>,
    changes: broadcast::Sender<SessionChange>,
}

impl AgentStatuses {
    /// `agents`: 코어가 띄울 수 있는 것 ([`status_of`]). 로그인과 모델 목록은 기억의 지난 값, 나머지는 모른다
    pub fn new(agents: Vec<AgentStatus>, models: Arc<ModelCache>, changes: broadcast::Sender<SessionChange>) -> Self {
        let known = |s: AgentStatus| AgentStatus { login: models.login(&s.agent), models: models.get(&s.agent).unwrap_or_default(), ..s };
        let map = agents.into_iter().map(|s| (s.agent.clone(), known(s))).collect();
        Self { map: Mutex::new(map), models, changes }
    }

    /// 에이전트 없이 (시험)
    pub fn memory(models: Arc<ModelCache>) -> Self {
        Self::new(vec![], models, broadcast::channel(16).0)
    }

    /// 모델 목록 기억 (세션이 같이 쓴다)
    pub fn models(&self) -> &Arc<ModelCache> {
        &self.models
    }

    /// 지금 값, 에이전트 이름순. 기본 에이전트는 부르는 쪽이 채운다 (설정 파일)
    pub fn get(&self) -> AgentsResult {
        AgentsResult { agents: self.map.lock().unwrap().values().cloned().collect(), default_agent: None }
    }

    pub fn one(&self, agent: &str) -> Option<AgentStatus> {
        self.map.lock().unwrap().get(agent).cloned()
    }

    /// 한 에이전트를 고친다. 바뀌었으면 모든 연결에 알린다 (잠금 안에서: 알림 차례가 바뀐 차례와 같다). 모르는 에이전트면 하지 않는다
    fn update(&self, agent: &str, f: impl FnOnce(&mut AgentStatus)) {
        let mut g = self.map.lock().unwrap();
        let Some(s) = g.get_mut(agent) else { return };
        let before = s.clone();
        f(s);
        if *s != before {
            let _ = self.changes.send(SessionChange::Agents(Box::new(s.clone())));
        }
    }

    /// 그 CLI를 찾지 못했거나 실행하지 못했다 (`found: false`)
    pub fn not_found(&self, agent: &str) {
        self.update(agent, |s| s.found = Some(false));
    }

    /// 그 CLI를 띄웠다 (`found: true`)
    pub fn found(&self, agent: &str) {
        self.update(agent, |s| s.found = Some(true));
    }

    /// 판을 봤다 (그 CLI를 띄웠다). 판을 모르면(늦거나 모양이 다른 답) None
    pub fn ran_version(&self, agent: &str, version: Option<String>) {
        self.update(agent, |s| {
            s.found = Some(true);
            s.version = version;
        });
    }

    /// 로그인을 알았다: 모델 목록 기억에도 남긴다 (목록은 그대로)
    pub fn set_login(&self, agent: &str, login: bool) {
        self.models.set_login(agent, login);
        self.update(agent, |s| {
            s.login = Some(login);
            s.login_checked = true;
        });
    }

    /// 세션의 CLI가 알린 모델 목록과 그 로그인. 로그인하지 않은 CLI가 알린 줄어든 목록(`login: false`)이면 기억한 목록은 그대로 두고 로그인만
    /// false로, 그 밖(로그인했다, 모른다)이면 목록을 기억하고 로그인을 true로. 기억한 목록이 바뀌었나
    pub fn session_models(&self, agent: &str, models: &[AgentModel], login: Option<bool>) -> bool {
        if login == Some(false) {
            self.set_login(agent, false);
            return false;
        }
        if models.is_empty() {
            return false;
        }
        let changed = self.models.put(agent, models);
        self.update(agent, |s| {
            s.models = self.models.get(agent).unwrap_or_default();
            s.login = Some(true);
            s.login_checked = true;
        });
        changed
    }

    /// 세션 없이 받은 모델 목록 (로그인한 CLI가 답했다): 목록(비었으면 그대로)과 로그인 true, 그때의 판을 기억한다. 기억한 목록이 바뀌었나
    pub fn fetched(&self, agent: &str, models: &[AgentModel], version: Option<&str>) -> bool {
        let changed = self.models.put_fetched(agent, models, version);
        self.update(agent, |s| {
            s.models = self.models.get(agent).unwrap_or_default();
            s.found = Some(true);
            s.login = Some(true);
            s.login_checked = true;
        });
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Vec<AgentStatus> {
        let one = |agent: &str, command: &str| AgentStatus {
            agent: agent.into(),
            command: command.into(),
            found: None,
            version: None,
            login: None,
            login_checked: false,
            display_name: None,
            permission_modes: vec![],
            models: vec![],
        };
        vec![one("claude", "claude"), one("aaa", "/bin/aaa")]
    }

    fn model(value: &str) -> AgentModel {
        AgentModel { value: value.into(), display_name: None, description: None, resolved_model: None, supports_effort: None, effort_levels: vec![] }
    }

    fn statuses() -> (AgentStatuses, Arc<ModelCache>, broadcast::Receiver<SessionChange>) {
        let models = Arc::new(ModelCache::memory());
        let (tx, rx) = broadcast::channel(16);
        (AgentStatuses::new(two(), models.clone(), tx), models, rx)
    }

    fn sent(rx: &mut broadcast::Receiver<SessionChange>) -> Vec<AgentStatus> {
        std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|c| if let SessionChange::Agents(s) = c { Some(*s) } else { None }).collect()
    }

    /// 에이전트 이름순, 처음은 모른다 (로그인은 기억한 값). 바뀔 때만 알린다
    #[test]
    fn statuses_start_unknown_and_notify_only_changes() {
        let models = Arc::new(ModelCache::memory());
        models.set_login("claude", false);
        let (tx, mut rx) = broadcast::channel(16);
        let a = AgentStatuses::new(two(), models, tx);
        let all = a.get().agents;
        assert_eq!(all.iter().map(|s| s.agent.as_str()).collect::<Vec<_>>(), ["aaa", "claude"]);
        assert_eq!(all[1], AgentStatus { agent: "claude".into(), command: "claude".into(), found: None, version: None, login: Some(false), login_checked: false, display_name: None, permission_modes: vec![], models: vec![] }, "로그인은 지난 값 (이 코어에서 본 것이 아니다)");
        a.ran_version("claude", Some("2.1.335".into()));
        a.ran_version("claude", Some("2.1.335".into()));
        a.not_found("nope");
        let n = sent(&mut rx);
        assert_eq!(n.len(), 1, "같은 값은 알리지 않는다, 모르는 에이전트는 하지 않는다: {n:?}");
        assert_eq!((n[0].found, n[0].version.as_deref()), (Some(true), Some("2.1.335")));
        assert!(!n[0].login_checked, "판만 본 동안 로그인은 지난 값");
        a.set_login("claude", false);
        let n = sent(&mut rx);
        assert_eq!((n.len(), n[0].login, n[0].login_checked), (1, Some(false), true), "같은 값이어도 이 코어에서 봤으면 알린다");
    }

    /// 세션의 CLI가 알린 목록: 로그인하지 않은 CLI면 목록은 그대로 두고 로그인만 false, 아니면 목록과 로그인 true
    #[test]
    fn a_list_from_a_logged_out_cli_only_changes_the_login() {
        let (a, models, mut rx) = statuses();
        assert!(a.session_models("claude", &[model("opus"), model("sonnet")], Some(true)));
        assert_eq!(a.one("claude").unwrap().login, Some(true));
        assert!(!a.session_models("claude", &[model("default")], Some(false)), "줄어든 목록은 기억하지 않는다");
        assert_eq!(models.get("claude").unwrap().len(), 2, "기억한 목록은 그대로");
        assert_eq!((models.login("claude"), a.one("claude").unwrap().login), (Some(false), Some(false)));
        assert!(!a.session_models("claude", &[model("opus"), model("sonnet")], None), "같은 목록 (로그인을 모르면 로그인한 것으로)");
        assert_eq!(a.one("claude").unwrap().login, Some(true));
        let logins: Vec<Option<bool>> = sent(&mut rx).iter().map(|s| s.login).collect();
        assert_eq!(logins, [Some(true), Some(false), Some(true)]);
    }

    /// 고를 수 있는 모델은 상태에 같이 간다: 코어가 뜰 때는 기억한 목록, 바뀌면 알린다. 로그인하지 않은 CLI의 줄어든 목록·빈 목록은 바꾸지 않는다
    #[test]
    fn the_status_carries_the_remembered_models() {
        let models = Arc::new(ModelCache::memory());
        models.put("claude", &[model("opus")]);
        let (tx, mut rx) = broadcast::channel(16);
        let a = AgentStatuses::new(two(), models, tx);
        let names = |a: &AgentStatuses, agent: &str| a.one(agent).unwrap().models.into_iter().map(|m| m.value).collect::<Vec<_>>();
        assert_eq!((names(&a, "claude"), names(&a, "aaa")), (vec!["opus".to_string()], vec![]), "뜰 때는 기억한 목록");
        a.fetched("aaa", &[model("x"), model("y")], None);
        a.fetched("aaa", &[], None);
        a.session_models("claude", &[model("opus"), model("sonnet")], None);
        a.session_models("claude", &[model("default")], Some(false));
        assert_eq!((names(&a, "claude"), names(&a, "aaa")), (vec!["opus".to_string(), "sonnet".into()], vec!["x".into(), "y".into()]));
        let sent: Vec<(String, usize)> = sent(&mut rx).into_iter().map(|s| (s.agent, s.models.len())).collect();
        assert_eq!(sent, [("aaa".into(), 2), ("claude".into(), 2), ("claude".into(), 2)], "목록이나 로그인이 바뀔 때만 알린다");
    }

    #[test]
    fn a_fetched_list_records_found_login_and_version() {
        let (a, models, _rx) = statuses();
        a.set_login("claude", false);
        assert!(a.fetched("claude", &[model("opus")], Some("2.1.335")));
        let s = a.one("claude").unwrap();
        assert_eq!((s.found, s.login), (Some(true), Some(true)));
        assert_eq!((models.login("claude"), models.version("claude").as_deref()), (Some(true), Some("2.1.335")));
    }
}
