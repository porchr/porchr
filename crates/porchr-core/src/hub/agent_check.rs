//! 에이전트 CLI 확인을 언제 하나 (에이전트 상태 `agents.get`, 세션 없이 모델 목록 받기). 어떻게는 어댑터가 한다
//! ([`crate::adapter::AgentCheck`]).
//!
//! 코어가 뜰 때 뒤에서 (코어 시작·세션 만들기를 기다리게 하지 않는다), 확인을 하는 에이전트마다:
//! 1. 판. 찾지 못하면(실행하지 못하면) "찾지 못함"으로 두고 그만둔다 (다음 코어 시작 때 다시)
//! 2. 로그인. 로그인 안 됨이면 그렇게 적고 목록은 받지 않는다 (CLI를 띄우지 않는다)
//! 3. 로그인 안 됨이 아니면서(로그인을 모르면 여기로: 목록을 받는 실행의 답이 로그인을 알려 준다) 목록이 없거나, 판을 알고 그 판이 적어 둔
//!    판과 다르면 목록을 받는다 ([`fetch_reason`]). 판을 모르면 목록이 아예 없을 때만
//!
//! `agents.check`: 로그인을 다시 보고, 로그인 안 됨이 아니면 뒤에서 목록을 받는다 (모델 창을 열었는데 로그인 안 됨, `porchr login`이 끝난
//! 뒤). 목록 받기는 에이전트마다 한 번에 하나다 (받는 중이면 또 띄우지 않는다).
//!
//! 받은 목록이 기억한 목록과 다르면 이미 있는 세션 가운데 이 코어가 뜬 뒤 목록을 낸 세션이면서 지금 CLI 프로세스가 없고 낸 목록이 다른 것에
//! 새 목록을 낸다: 처음 설치·업데이트 직후 코어가 뜨자마자 만든 세션은 받기가 끝나기 전에 만들어진다. 손대지 않은 옛 세션의 기록에는 쓰지
//! 않는다. 실패해도 있는 목록은 그대로 두고 코어 기록에만 남긴다 (다음에 세션의 CLI가 뜨면 저절로 갱신된다). 코어가 떠 있는 동안 CLI가
//! 업데이트되거나 터미널에서 계정을 바꾼 것은 잡지 않는다 (다음에 세션의 CLI가 뜨면 갱신된다)

use super::Hub;
use crate::adapter::{AgentAdapter, CheckEnv, Checked};
use crate::fault::Fault;
use porchr_proto::rpc::AgentStatus;
use porchr_proto::EventBody;
use std::sync::Arc;

/// 코어가 뜰 때 목록을 받는 까닭 ([`fetch_reason`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FetchReason {
    /// 기억한 목록이 없다
    NoList,
    /// 적어 둔 판(목록을 받은 때의 판, 없으면 모른다)과 지금 판이 다르다
    VersionChanged { recorded: Option<String>, now: String },
}

/// 로그인 안 됨이 아닐 때 목록을 받나: 목록이 없거나, 지금 판을 알고 적어 둔 판과 다르면. 판을 모르면 목록이 없을 때만. 목록 없이 판만
/// 적혀 있으면 그 판의 CLI는 목록을 주지 않았다: 같은 판이면 또 띄우지 않는다 (판이 바뀌면 다시)
pub(crate) fn fetch_reason(have_list: bool, recorded: Option<&str>, now: Option<&str>) -> Option<FetchReason> {
    if !have_list {
        if now.is_some() && recorded == now {
            return None;
        }
        return Some(FetchReason::NoList);
    }
    match now {
        Some(v) if recorded != Some(v) => Some(FetchReason::VersionChanged { recorded: recorded.map(String::from), now: v.to_string() }),
        _ => None,
    }
}

fn or_dash(v: Option<&str>) -> &str {
    v.unwrap_or("-")
}

/// 받는 중 표시를 일이 끝나면(버려져도) 지운다
struct Fetching<'a>(&'a Hub, &'a str);

impl Drop for Fetching<'_> {
    fn drop(&mut self) {
        self.0.fetching.lock().unwrap().remove(self.1);
    }
}

impl Hub {
    /// 코어가 뜰 때: 확인을 하는 에이전트마다 뒤에서 확인한다 (기다리지 않는다)
    pub fn spawn_agent_checks(self: &Arc<Self>) {
        for a in self.adapters.values().filter(|a| a.check().is_some()).cloned() {
            let hub = self.clone();
            tokio::spawn(async move { hub.startup_check(a).await });
        }
    }

    /// 확인으로 띄우는 CLI의 자리: 세션의 CLI와 같은 환경 규칙(설정은 그때 읽는다), 실행 폴더는 porchr 상태 폴더
    fn check_env(&self, agent: &str) -> CheckEnv {
        CheckEnv { pass_env: self.history_scope(agent).pass_env, dir: self.paths.state.clone() }
    }

    /// 코어가 뜰 때의 확인 하나 (판 → 로그인 → 목록이 없거나 판이 바뀌었으면 목록)
    pub(crate) async fn startup_check(&self, adapter: Arc<dyn AgentAdapter>) {
        let Some(check) = adapter.check() else { return };
        let (name, env) = (adapter.name(), self.check_env(adapter.name()));
        let version = match check.version(&env).await {
            Checked::NotFound => return self.statuses.not_found(name),
            Checked::Ran(v) => v,
        };
        self.statuses.ran_version(name, version.clone());
        let login = match check.login(&env).await {
            Checked::NotFound => return self.statuses.not_found(name),
            Checked::Ran(l) => l,
        };
        if let Some(l) = login {
            self.statuses.set_login(name, l);
        }
        if login == Some(false) {
            plog!("{}", t!("hub.check_logged_out", agent = name));
            return;
        }
        let recorded = self.models.version(name);
        match fetch_reason(self.models.get(name).is_some(), recorded.as_deref(), version.as_deref()) {
            Some(FetchReason::NoList) => plog!("{}", t!("hub.check_no_list", agent = name)),
            Some(FetchReason::VersionChanged { recorded, now }) => plog!("{}", t!("hub.check_new_version", agent = name, from = or_dash(recorded.as_deref()), to = now)),
            None if self.models.get(name).is_none() => {
                plog!("{}", t!("hub.check_no_list_same_version", agent = name, version = or_dash(version.as_deref())));
                return;
            }
            None => {
                plog!("{}", t!("hub.check_list_kept", agent = name, version = or_dash(version.as_deref())));
                return;
            }
        }
        self.fetch_models(adapter.clone(), version).await;
    }

    /// 세션 없이 모델 목록을 받는다. 에이전트마다 한 번에 하나: 받는 중이면 그만둔다. `version`: 지금 아는 CLI 판 (받은 목록과 같이 적는다)
    pub(crate) async fn fetch_models(&self, adapter: Arc<dyn AgentAdapter>, version: Option<String>) {
        let Some(check) = adapter.check() else { return };
        let name = adapter.name();
        if !self.fetching.lock().unwrap().insert(name.to_string()) {
            plog!("{}", t!("hub.check_fetching", agent = name));
            return;
        }
        let _fetching = Fetching(self, name);
        match check.models(&self.check_env(adapter.name())).await {
            Checked::NotFound => self.statuses.not_found(name),
            // 받지 못했다 (어댑터가 까닭을 기록에 남겼다): 있는 목록은 그대로
            Checked::Ran(None) => {}
            // 로그인하지 않은 CLI의 줄어든 목록은 기억하지 않는다
            Checked::Ran(Some(got)) if got.login == Some(false) => {
                self.statuses.found(name);
                self.statuses.set_login(name, false);
                plog!("{}", t!("hub.check_logged_out", agent = name));
            }
            // 기억한 목록이 바뀌지 않았어도 세션에 낸다: 로그인하지 않은 CLI가 알린 줄어든 목록을 가진 세션이 있다 (세션마다 낸 목록과 같으면
            // 내지 않는다)
            Checked::Ran(Some(got)) => {
                self.statuses.fetched(name, &got.models, version.as_deref());
                self.offer_models(name);
            }
        }
    }

    /// `agents.check`: 로그인을 다시 본다. 로그인 안 됨이 아니면 뒤에서 목록을 받는다 (기다리지 않는다: 바뀌면 `agents.changed`). 확인을
    /// 하지 않는 에이전트면 지금 값 그대로. 다시 본 상태를 돌려준다
    pub async fn agent_check(self: &Arc<Self>, agent: &str) -> Result<AgentStatus, Fault> {
        let adapter = self.adapter(agent)?.clone();
        if let Some(check) = adapter.check() {
            match check.login(&self.check_env(adapter.name())).await {
                Checked::NotFound => self.statuses.not_found(agent),
                Checked::Ran(login) => {
                    self.statuses.found(agent);
                    if let Some(l) = login {
                        self.statuses.set_login(agent, l);
                    }
                    if login != Some(false) {
                        let version = self.statuses.one(agent).and_then(|s| s.version);
                        let hub = self.clone();
                        let a = adapter.clone();
                        tokio::spawn(async move { hub.fetch_models(a, version).await });
                    }
                }
            }
        }
        Ok(self.statuses.one(agent).unwrap_or_else(|| crate::agents::status_of(adapter.as_ref())))
    }

    /// 세션 없이 받은 새 목록을 이미 있는 세션에 낸다: 이 코어가 뜬 뒤 목록을 낸 세션 가운데 지금 CLI 프로세스가 없고 낸 목록이 다른 것만
    fn offer_models(&self, agent: &str) {
        let Some(models) = self.models.get(agent) else { return };
        let mut n = 0;
        for s in self.live_sessions().into_iter().filter(|s| s.agent == agent && !s.has_process()) {
            if s.offer_models(&models) {
                s.emit(EventBody::AvailableModels(porchr_proto::AvailableModels { models: models.clone(), login: None }));
                n += 1;
            }
        }
        if n > 0 {
            plog!("{}", t!("hub.check_offered", agent = agent, n = n));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::adapter::{AgentCheck, AgentProcess, AgentSink, BoxFuture, FetchedModels, SpawnSpec};
    use crate::hub::control::tests::{Scripted, ScriptedAdapter};
    use crate::session::{Session, SessionChange};
    use porchr_client::paths::Paths;
    use porchr_proto::AgentModel;
    use std::sync::Mutex;

    /// 시험이 정하는 확인 결과와 부른 차례. `hold`면 목록 받기가, `login_hold`면 로그인 확인이 풀어 줄 때까지 기다린다
    pub(crate) struct FakeCheck {
        version: Mutex<Checked<Option<String>>>,
        login: Mutex<Checked<Option<bool>>>,
        models: Mutex<Checked<Option<FetchedModels>>>,
        calls: Mutex<Vec<&'static str>>,
        hold: tokio::sync::Semaphore,
        pub(crate) login_hold: tokio::sync::Semaphore,
    }

    impl AgentCheck for FakeCheck {
        fn version<'a>(&'a self, _: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<String>>> {
            self.calls.lock().unwrap().push("version");
            let r = self.version.lock().unwrap().clone();
            Box::pin(async move { r })
        }
        fn login<'a>(&'a self, _: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<bool>>> {
            self.calls.lock().unwrap().push("login");
            let r = self.login.lock().unwrap().clone();
            Box::pin(async move {
                let _ = self.login_hold.acquire().await;
                r
            })
        }
        fn models<'a>(&'a self, _: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<FetchedModels>>> {
            self.calls.lock().unwrap().push("models");
            let r = self.models.lock().unwrap().clone();
            Box::pin(async move {
                let _ = self.hold.acquire().await;
                r
            })
        }
    }

    /// 세션은 각본대로 띄우고(Scripted) 확인은 FakeCheck로 하는 어댑터
    pub(crate) struct Checking(ScriptedAdapter, pub(crate) FakeCheck);

    impl AgentAdapter for Checking {
        fn name(&self) -> &'static str {
            self.0.name()
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn command(&self) -> String {
            "/opt/bin/claude".into()
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            self.0.permission_modes()
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
            self.0.spawn(spec, sink)
        }
        fn check(&self) -> Option<&dyn AgentCheck> {
            Some(&self.1)
        }
    }

    fn model(v: &str) -> AgentModel {
        AgentModel { value: v.into(), display_name: None, description: None, resolved_model: None, supports_effort: None, effort_levels: vec![] }
    }

    pub(crate) fn fetched(login: Option<bool>, values: &[&str]) -> Checked<Option<FetchedModels>> {
        Checked::Ran(Some(FetchedModels { login, models: values.iter().map(|v| model(v)).collect() }))
    }

    fn paths(root: &std::path::Path) -> Paths {
        Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") }
    }

    /// 시험용 코어 (같은 `root`면 같은 상태 폴더: 코어를 다시 띄운 것)
    pub(crate) fn hub_at(root: &std::path::Path, check: FakeCheck) -> (Arc<Hub>, Arc<Checking>) {
        // 코어처럼 상태 폴더가 있다 (models.json을 쓴다)
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::create_dir_all(root.join("state")).unwrap();
        let a = Arc::new(Checking(ScriptedAdapter(Scripted::new(|_| Err(crate::adapter::ControlError::Unsupported))), check));
        let hub = Hub::load(paths(root), vec![a.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        (hub, a)
    }

    pub(crate) fn checks(version: Option<&str>, login: Option<bool>, models: Checked<Option<FetchedModels>>) -> FakeCheck {
        FakeCheck {
            version: Mutex::new(Checked::Ran(version.map(String::from))),
            login: Mutex::new(Checked::Ran(login)),
            models: Mutex::new(models),
            calls: Default::default(),
            hold: tokio::sync::Semaphore::new(1000),
            login_hold: tokio::sync::Semaphore::new(1000),
        }
    }

    pub(crate) fn root() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("porchr-check-test-{}", uuid::Uuid::new_v4()))
    }

    fn calls(a: &Checking) -> Vec<&'static str> {
        std::mem::take(&mut *a.1.calls.lock().unwrap())
    }

    fn status(hub: &Hub) -> AgentStatus {
        hub.agent_statuses().agents.into_iter().next().unwrap()
    }

    fn model_events(s: &Session) -> Vec<Vec<String>> {
        s.read_after(0)
            .unwrap()
            .into_iter()
            .filter_map(|e| if let EventBody::AvailableModels(m) = e.body { Some(m.models.into_iter().map(|m| m.value).collect()) } else { None })
            .collect()
    }

    #[test]
    fn when_to_fetch() {
        assert_eq!(fetch_reason(false, None, None), Some(FetchReason::NoList), "목록이 없으면 판을 몰라도");
        assert_eq!(fetch_reason(false, Some("2.1.1"), Some("2.1.1")), None, "목록 없이 판만 적혀 있다: 그 판은 목록을 주지 않았다");
        assert_eq!(fetch_reason(false, Some("2.1.1"), Some("2.1.2")), Some(FetchReason::NoList), "판이 바뀌면 다시");
        assert_eq!(fetch_reason(false, Some("2.1.1"), None), Some(FetchReason::NoList), "판을 모르면 목록이 없을 때 받는다");
        assert_eq!(fetch_reason(true, Some("2.1.1"), Some("2.1.1")), None, "같은 판");
        assert_eq!(fetch_reason(true, Some("2.1.1"), Some("2.1.2")), Some(FetchReason::VersionChanged { recorded: Some("2.1.1".into()), now: "2.1.2".into() }));
        assert_eq!(fetch_reason(true, None, Some("2.1.2")), Some(FetchReason::VersionChanged { recorded: None, now: "2.1.2".into() }), "적어 둔 판이 없다 (옛 파일, 세션의 CLI가 알린 목록)");
        assert_eq!(fetch_reason(true, Some("2.1.1"), None), None, "판을 모르면 목록이 있으면 받지 않는다");
    }

    /// 판 → 로그인 → 목록이 없으니 받는다: 목록·로그인·판을 적고 상태를 알린다. 다시 뜬 코어는 같은 판이면 받지 않고, 판이 바뀌면 다시
    #[tokio::test]
    async fn the_startup_check_fetches_when_there_is_no_list_or_a_new_version() {
        let root = root();
        let (hub, a) = hub_at(&root, checks(Some("2.1.335"), Some(true), fetched(Some(true), &["default", "opus"])));
        let mut changes = hub.changes_tx.subscribe();
        let fresh = status(&hub);
        assert_eq!((fresh.agent.as_str(), fresh.command.as_str(), fresh.display_name.as_deref()), ("claude", "/opt/bin/claude", Some("claude")));
        assert_eq!(fresh, AgentStatus { found: None, version: None, login: None, login_checked: false, ..fresh.clone() });
        hub.startup_check(a.clone()).await;
        assert_eq!(calls(&a), ["version", "login", "models"]);
        assert_eq!(status(&hub), AgentStatus { found: Some(true), version: Some("2.1.335".into()), login: Some(true), login_checked: true, models: hub.models.get("claude").unwrap(), ..fresh.clone() });
        assert_eq!(hub.models.get("claude").unwrap().len(), 2);
        assert_eq!(hub.models.version("claude").as_deref(), Some("2.1.335"));
        let sent = std::iter::from_fn(|| changes.try_recv().ok()).filter(|c| matches!(c, SessionChange::Agents(_))).count();
        assert!(sent >= 1, "바뀌면 알린다");
        drop(hub);
        let (hub, a) = hub_at(&root, checks(Some("2.1.335"), Some(true), fetched(Some(true), &["default"])));
        assert_eq!(status(&hub).login, Some(true), "다시 뜬 코어는 확인 전에도 지난 로그인");
        hub.startup_check(a.clone()).await;
        assert_eq!(calls(&a), ["version", "login"], "같은 판이면 받지 않는다");
        drop(hub);
        let (hub, a) = hub_at(&root, checks(Some("2.1.336"), Some(true), fetched(Some(true), &["default", "opus", "sonnet"])));
        hub.startup_check(a.clone()).await;
        assert_eq!(calls(&a), ["version", "login", "models"], "판이 바뀌면 다시 받는다");
        assert_eq!((hub.models.get("claude").unwrap().len(), hub.models.version("claude").as_deref()), (3, Some("2.1.336")));
        drop(hub);
        let (hub, a) = hub_at(&root, checks(None, Some(true), fetched(Some(true), &["x"])));
        hub.startup_check(a.clone()).await;
        assert_eq!(calls(&a), ["version", "login"], "판을 모르면 목록이 있을 때 받지 않는다");
        assert_eq!(status(&hub).version, None);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 찾지 못하면 그만 ("찾지 못함"), 로그인 안 됨이면 적고 CLI를 띄우지 않는다 (있는 목록은 그대로). 로그인을 모르면 목록을 받고 그 답이 알려 준다
    #[tokio::test]
    async fn not_found_and_logged_out_stop_early_and_an_unknown_login_asks_the_list() {
        let root = root();
        let c = checks(None, None, fetched(Some(true), &["x"]));
        *c.version.lock().unwrap() = Checked::NotFound;
        let (hub, a) = hub_at(&root, c);
        hub.startup_check(a.clone()).await;
        assert_eq!(calls(&a), ["version"]);
        assert_eq!((status(&hub).found, status(&hub).login), (Some(false), None));
        drop(hub);
        let (hub, a) = hub_at(&root, checks(Some("2.1.335"), Some(true), fetched(Some(true), &["default", "opus"])));
        hub.startup_check(a.clone()).await;
        drop(hub);
        let (hub, a) = hub_at(&root, checks(Some("2.1.400"), Some(false), fetched(Some(true), &["x"])));
        hub.startup_check(a.clone()).await;
        assert_eq!(calls(&a), ["version", "login"], "로그인 안 됨이면 판이 바뀌어도 띄우지 않는다");
        assert_eq!((status(&hub).login, hub.models.login("claude")), (Some(false), Some(false)));
        assert_eq!(hub.models.get("claude").unwrap().len(), 2, "있는 목록은 그대로");
        drop(hub);
        // auth status가 로그인을 몰랐다: 목록을 받는 실행이 로그인 안 됨을 알려 주면 목록은 그대로, 로그인 false
        let (hub, a) = hub_at(&root, checks(Some("2.1.401"), None, fetched(Some(false), &["default"])));
        hub.startup_check(a.clone()).await;
        assert_eq!(calls(&a), ["version", "login", "models"]);
        assert_eq!((status(&hub).login, hub.models.get("claude").unwrap().len()), (Some(false), 2));
        assert_eq!(hub.models.version("claude").as_deref(), Some("2.1.335"), "로그인 안 됨의 답은 판도 적지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `agents.check`: 로그인을 다시 보고 로그인했으면 뒤에서 목록을 받는다 (기다리지 않는다). 받는 중이면 또 띄우지 않는다
    #[tokio::test]
    async fn agents_check_rechecks_the_login_and_fetches_one_at_a_time() {
        let root = root();
        let c = checks(Some("2.1.335"), Some(false), fetched(Some(true), &["default", "opus"]));
        let (hub, a) = hub_at(&root, c);
        hub.startup_check(a.clone()).await;
        calls(&a);
        let s = hub.agent_check("claude").await.unwrap();
        assert_eq!((s.login, s.found), (Some(false), Some(true)), "아직 로그인 안 됨: 목록을 받지 않는다");
        assert_eq!(calls(&a), ["login"]);
        *a.1.login.lock().unwrap() = Checked::Ran(Some(true));
        a.1.hold.forget_permits(1000);
        let s = hub.agent_check("claude").await.unwrap();
        assert_eq!(s.login, Some(true), "다시 본 로그인을 바로 돌려준다");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        hub.agent_check("claude").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(calls(&a), ["login", "models", "login"], "받는 중이면 또 띄우지 않는다");
        assert!(hub.models.get("claude").is_none(), "아직 받는 중");
        a.1.hold.add_permits(1000);
        for _ in 0..100 {
            if hub.models.get("claude").is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(hub.models.get("claude").map(|m| m.len()), Some(2));
        assert_eq!(hub.models.version("claude").as_deref(), Some("2.1.335"), "판은 코어가 아는 판");
        assert_eq!(hub.agent_check("nope").await.unwrap_err().code, porchr_proto::rpc::code::UNSUPPORTED_AGENT);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 받은 목록이 다르면 이 코어가 뜬 뒤 목록을 낸 세션 가운데 CLI 프로세스가 없고 낸 목록이 다른 것에만 낸다 (목록이 없던 세션도). 떠 있는
    /// 세션·코어가 뜨기 전부터 있던 손대지 않은 세션에는 내지 않는다
    #[tokio::test]
    async fn a_new_list_goes_to_sessions_made_since_the_core_started() {
        let root = root();
        let (hub, _) = hub_at(&root, checks(Some("2.1.335"), Some(true), fetched(Some(true), &["old"])));
        let cwd = root.join("work");
        let old = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap().id.clone();
        drop(hub);
        let (hub, a) = hub_at(&root, checks(Some("2.1.335"), Some(true), fetched(Some(true), &["default", "opus"])));
        let fresh = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let running = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&running, "질문".into(), &crate::adapter::Author::user(None)).unwrap();
        assert!(model_events(&fresh).is_empty(), "기억한 목록이 없었다");
        hub.startup_check(a.clone()).await;
        assert_eq!(model_events(&fresh), [vec!["default".to_string(), "opus".to_string()]], "새 목록을 낸다");
        assert!(model_events(&running).is_empty(), "CLI가 떠 있는 세션은 그 CLI가 낸다");
        assert!(model_events(&hub.resolve(&old).unwrap()).is_empty(), "손대지 않은 옛 세션에는 쓰지 않는다");
        let later = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.fetch_models(a.clone(), Some("2.1.335".into())).await;
        assert_eq!(model_events(&later).len(), 1, "같은 목록이면 또 내지 않는다");
        *a.1.models.lock().unwrap() = fetched(Some(true), &["default", "opus", "sonnet"]);
        hub.fetch_models(a.clone(), Some("2.1.336".into())).await;
        assert_eq!(model_events(&fresh).len(), 2, "다르면 다시");
        assert_eq!(model_events(&later).len(), 2);
        // 로그인하지 않은 CLI가 알린 줄어든 목록을 낸 세션 (그 CLI는 끝났다): 받은 목록이 기억한 목록과 같아도 낸다
        use crate::adapter::AgentSink;
        later.event(EventBody::AvailableModels(porchr_proto::AvailableModels { models: vec![model("haiku")], login: Some(false) }));
        assert_eq!(model_events(&later).len(), 3);
        hub.fetch_models(a.clone(), Some("2.1.336".into())).await;
        assert_eq!(model_events(&later).len(), 4, "기억한 목록이 그대로여도 줄어든 목록을 낸 세션에는 낸다");
        assert_eq!(model_events(&fresh).len(), 2, "같은 목록을 낸 세션에는 내지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 세션의 CLI를 띄우지 못한 까닭이 찾지 못함(실행 권한 없음도)이면 모델 창 안내와 같은 글이고 에이전트 상태는 찾지 못함. 세션 폴더가 없어
    /// 난 같은 오류(NotFound)는 가르지 않는다. 띄우면 찾음
    #[tokio::test]
    async fn a_cli_that_cannot_be_found_says_what_to_check() {
        struct Missing(std::sync::atomic::AtomicBool);
        impl AgentAdapter for Missing {
            fn name(&self) -> &'static str {
                "claude"
            }
            fn version(&self) -> &'static str {
                "1"
            }
            fn command(&self) -> String {
                "/nope/claude".into()
            }
            fn display_name(&self) -> &'static str {
                "Claude Code"
            }
            fn permission_modes(&self) -> &'static [&'static str] {
                &["manual"]
            }
            fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
                vec![]
            }
            fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
                if self.0.load(std::sync::atomic::Ordering::SeqCst) {
                    return ScriptedAdapter(Scripted::new(|_| Err(crate::adapter::ControlError::Unsupported))).spawn(spec, sink);
                }
                let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
                Err(anyhow::Error::new(denied).context("could not run /nope/claude"))
            }
        }
        let root = root();
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::create_dir_all(root.join("state")).unwrap();
        let a = Arc::new(Missing(Default::default()));
        let hub = Hub::load(paths(&root), vec![a.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let ui = crate::adapter::Author::user(None);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let e = hub.prompt(&s, "질문".into(), &ui).unwrap_err();
        assert_eq!(e.message(), crate::hub::not_found_text(a.as_ref()));
        assert!(e.message().contains("Claude Code") && e.message().contains("(/nope/claude)") && e.message().contains("PATH"), "{}", e.message());
        assert!(s.read_after(0).unwrap().iter().any(|x| matches!(&x.body, EventBody::Error(m) if m.message == e.message())), "세션에도 같은 글");
        assert_eq!(status(&hub).found, Some(false));
        let gone = root.join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        let t = hub.create("claude", gone.to_str().unwrap(), Some("manual".into())).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        let e = hub.prompt(&t, "질문".into(), &ui).unwrap_err();
        assert_ne!(e.message(), crate::hub::not_found_text(a.as_ref()), "세션 폴더가 없는 것은 CLI를 찾지 못한 것이 아니다");
        // 들어갈 수 없는 세션 폴더 (실행 권한 없음): chdir도 PermissionDenied라 CLI를 찾지 못한 것으로 보지 않는다
        use std::os::unix::fs::PermissionsExt;
        let shut = root.join("shut");
        std::fs::create_dir_all(&shut).unwrap();
        let u = hub.create("claude", shut.to_str().unwrap(), Some("manual".into())).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o600)).unwrap();
        let before = status(&hub).found;
        let e = hub.prompt(&u, "질문".into(), &ui).unwrap_err();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_ne!(e.message(), crate::hub::not_found_text(a.as_ref()), "들어갈 수 없는 폴더는 CLI를 찾지 못한 것이 아니다");
        assert_eq!(status(&hub).found, before, "에이전트 상태는 그대로");
        a.0.store(true, std::sync::atomic::Ordering::SeqCst);
        hub.prompt(&s, "다시".into(), &ui).unwrap();
        assert_eq!(status(&hub).found, Some(true), "띄우면 찾음");
        std::fs::remove_dir_all(root).unwrap();
    }
}
