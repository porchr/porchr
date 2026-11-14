//! 에이전트 CLI에 제어 요청을 묻는 일 (로드맵 U-b, 어댑터 경계는 [`crate::adapter::AgentProcess::control`]).
//!
//! - `session.file_suggestions`: 입력창 `@` 후보. 프로세스가 있으면 CLI에 묻고, 없거나 답이 비면 코어가 세션 폴더에서 찾는다 ([`crate::files`])
//! - `session.permission_mode.set`: 세션 안에서 권한 모드 바꾸기 (그 CLI 터미널의 Shift+Tab). 프로세스가 없으면 띄운 뒤 바꾼다
//! - 세션 이름 = CLI 제목: 첫 질문의 턴이 끝나면 한 번 CLI에 제목을 묻는다 (`[claude] session_title`, 기본 켬). 사용자 이름이 늘 이긴다
//! - 이름 알리기: 사용자가 이름을 바꾸면 CLI에도 (프로세스가 없으면 다음에 띄운 뒤). CLI 쪽에서 바꾼 이름은 세션이 받는다
//!   ([`Session`]의 `agent_title_changed`)

use super::{rpc_err, Hub};
use crate::adapter::{wait_answer, Author, ControlAnswer, ControlError, ControlReply, ControlRequest, ControlResult};
use crate::session::Session;
use porchr_proto::rpc::{code, FileSuggestion, FileSuggestionSource, FileSuggestionsResult, PermissionModeSetResult, RpcError, SkippedMode};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 파일 후보: CLI의 답을 기다리는 동안 (넘으면 폴더에서 찾는다)
pub const SUGGEST_WAIT: Duration = Duration::from_secs(2);
/// 그 프로세스가 아직 색인을 만드는 중일 때(비지 않은 답을 받은 적이 없는데 답이 비었다) 다시 묻는 수와 사이
pub const SUGGEST_RETRIES: u32 = 4;
pub const SUGGEST_RETRY_GAP: Duration = Duration::from_millis(100);

/// 권한 모드 바꾸기: 띄우기를 넣어 CLI의 답을 기다리는 동안 (넘으면 `AGENT_NO_ANSWER`)
pub const MODE_WAIT: Duration = Duration::from_secs(15);
/// 띄울 때 모드를 넘기지 않아(CLI 자기 설정) 지금 모드를 모를 때 CLI가 알릴 때까지(`initialize` 답) 기다리는 동안. 넘으면 차례 맨 앞으로 본다
pub const MODE_KNOWN_WAIT: Duration = Duration::from_secs(3);

/// 세션 제목: CLI의 답을 기다리는 동안 (작은 모델 호출 하나: 조사로 0.9~2.3초)
pub const TITLE_WAIT: Duration = Duration::from_secs(60);
/// 이름 알리기: CLI의 답을 기다리는 동안 (받지 못하면 알린 이름을 되돌려 다음에 띄울 때 다시 알린다)
pub const RENAME_WAIT: Duration = Duration::from_secs(10);

/// 답을 받으면 `then`. 이미 답이 있으면(못 한다, 못 보냈다) 바로, 아니면 따로 도는 작업에서 기다린다 (턴 끝·이름 바꾸기를 막지 않게).
/// tokio 밖이면(동기 시험) 기다리지 않는다
fn when_answered(mut answer: ControlAnswer, limit: Duration, then: impl FnOnce(ControlResult) + Send + 'static) {
    match answer.try_recv() {
        Ok(r) => then(r),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => then(Err(ControlError::NoAnswer)),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move { then(wait_answer(answer, limit).await) });
            }
        }
    }
}

fn result(paths: Vec<String>, source: FileSuggestionSource) -> FileSuggestionsResult {
    FileSuggestionsResult { suggestions: paths.into_iter().map(|path| FileSuggestion { path }).collect(), source }
}

impl Hub {
    /// `session.file_suggestions`. Claude Code는 그 프로세스의 첫 요청이 색인을 만들기 시작하고 답은 기다리지 않는다 (첫 답은 비고, 빈 글이면
    /// 맨 위 항목만): 그 프로세스에서 비지 않은 답(빈 글이 아닌 질문의)을 받은 적이 없는데 답이 비면 조금 뒤 다시 묻는다. 받은 적이 있으면 빈 답은
    /// 그대로다. 답이 없거나·거절이거나·못 하는 어댑터면 폴더에서
    pub async fn file_suggestions(&self, s: &Arc<Session>, query: &str, by: &Author) -> FileSuggestionsResult {
        for attempt in 0..=SUGGEST_RETRIES {
            let Some(answer) = s.with_process(|p| p.control(ControlRequest::FileSuggestions { query: query.to_string() }, by)) else { break };
            match wait_answer(answer, SUGGEST_WAIT).await {
                Ok(ControlReply::FileSuggestions(paths)) if !paths.is_empty() => {
                    if !query.is_empty() {
                        s.note_suggestions_ready();
                    }
                    return result(paths, FileSuggestionSource::Agent);
                }
                Ok(ControlReply::FileSuggestions(_)) if s.suggestions_ready() => return result(vec![], FileSuggestionSource::Agent),
                Ok(ControlReply::FileSuggestions(_)) if attempt < SUGGEST_RETRIES => tokio::time::sleep(SUGGEST_RETRY_GAP).await,
                _ => break,
            }
        }
        result(self.folders.suggest(&s.cwd, query).await, FileSuggestionSource::Folder)
    }

    /// `session.permission_mode.set`. `mode`가 있으면 그것만 (CLI가 거절하면 `AGENT_REFUSED`). 없으면 지금 모드의 다음부터 그 CLI의
    /// 차례대로 보내 보고 CLI가 거절한 것은 건너뛴다 (bypass는 그렇게 띄웠을 때만, auto는 계정에서 켜졌을 때만이라 CLI가 정한다).
    /// 세션마다 하나씩: 성공한 모드를 바로 지금 모드로 삼아 빨리 여러 번 눌러도 한 칸씩 간다. 프로세스가 없으면 띄운 뒤 바꾼다
    /// (질문 없이 띄운다: 첫 질문 전에 모드를 고르는 흐름). 다시 띄울 때 바꾼 모드를 잇지는 않는다 (세션에 정한 모드로 뜬다)
    pub async fn permission_mode_set(&self, s: &Arc<Session>, mode: Option<String>, by: &Author) -> Result<PermissionModeSetResult, RpcError> {
        let adapter = self.adapter(&s.agent)?.clone();
        let what = "permission mode";
        if mode.is_none() && adapter.permission_mode_cycle().is_empty() {
            return Err(rpc_err(code::AGENT_UNSUPPORTED, t!("hub.mode_no_cycle", agent = adapter.name())));
        }
        let _one = s.mode_lock.lock().await;
        let deadline = Instant::now() + MODE_WAIT;
        {
            let _prompt = s.prompt_lock.lock().unwrap();
            // 지웠거나 지우는 중인 세션에 claude를 띄우지 않는다 (띄우는 사이에 지웠으면 띄운 것을 닫는다, 우편함 전하기와 같다)
            let gone = || rpc_err(code::SESSION_NOT_FOUND, t!("hub.session_not_found", key = s.id));
            if !self.listed(s) {
                return Err(gone());
            }
            self.ensure_process(s)?;
            if !self.listed(s) {
                s.with_process(|p| p.close_input());
                return Err(gone());
            }
            // 프로세스가 끝난 세션을 질문 없이 띄웠다: 프로세스가 있으니 쉬는 상태다 (질문으로 띄우면 턴이 열며 바뀐다)
            if s.state() == porchr_proto::SessionState::Exited && s.has_process() {
                s.set_state(porchr_proto::SessionState::Idle);
            }
        }
        let tries = match &mode {
            Some(m) => vec![m.clone()],
            None => adapter.next_permission_modes(&self.current_mode(s, adapter.permission_mode_cycle()).await),
        };
        let mut skipped: Vec<SkippedMode> = vec![];
        for m in tries {
            let left = deadline.saturating_duration_since(Instant::now());
            let answer = s.with_process(|p| p.control(ControlRequest::SetPermissionMode { mode: m.clone() }, by));
            let Some(answer) = answer else { return Err(rpc_err(code::AGENT_NO_ANSWER, t!("hub.agent_no_answer", what = what))) };
            match wait_answer(answer, left).await {
                Ok(ControlReply::PermissionMode(got)) => {
                    let got = if got.is_empty() { m } else { got };
                    s.note_cli_mode(&got);
                    return Ok(PermissionModeSetResult { mode: got, skipped });
                }
                Err(ControlError::Refused { message, .. }) => skipped.push(SkippedMode { mode: m, error: message }),
                Err(ControlError::Unsupported) => return Err(rpc_err(code::AGENT_UNSUPPORTED, t!("hub.agent_unsupported", agent = adapter.name(), what = what))),
                Ok(_) | Err(ControlError::NoAnswer) => return Err(rpc_err(code::AGENT_NO_ANSWER, t!("hub.agent_no_answer", what = what))),
            }
        }
        // 오류에는 data 칸이 없어서 모드마다 거절 글을 글에 싣는다 (정한 모드 하나면 CLI의 글 그대로)
        let why = match skipped.as_slice() {
            [one] if mode.is_some() => one.error.clone(),
            all => all.iter().map(|x| format!("{}: {}", x.mode, x.error)).collect::<Vec<_>>().join("; "),
        };
        Err(rpc_err(code::AGENT_REFUSED, t!("hub.mode_refused", why = why)))
    }

    /// 턴 끝: 세션의 첫 질문의 턴이면 CLI에 제목을 묻는다 (porchr가 스스로, 한 번, [`Session::take_title_request`]). 받은 제목(다듬어
    /// 비지 않으면)은 자동 이름(출처 `agent`). 없거나(null)·오류·답 없음이면 그대로 (첫 질문 이름). 설정은 턴 끝마다 읽는다
    pub(crate) fn title_after_turn(&self, s: &Arc<Session>) {
        let enabled = || crate::config::load(&self.paths.config).map(|c| c.claude.session_title()).unwrap_or(true);
        let Some(description) = s.take_title_request(enabled) else { return };
        let Some(answer) = s.with_process(|p| p.control(ControlRequest::GenerateTitle { description }, &Author::porchr())) else { return };
        let s = s.clone();
        when_answered(answer, TITLE_WAIT, move |r| match r {
            Ok(ControlReply::Title(Some(t))) => {
                if let Some(t) = super::clean_title(Some(&t)) {
                    if let Err(e) = s.set_agent_title(t) {
                        plog!("{}", t!("session.meta_save_failed", id = s.id, error = format!("{e:#}")));
                    }
                }
            }
            Ok(_) => {}
            Err(e) => plog!("{}", t!("session.title_failed", id = s.id, error = format!("{e:?}"))),
        });
    }

    /// 사용자 이름(지웠으면 그때 보이는 자동 이름)을 CLI에도 알린다 (CLI 쪽 이름도 porchr와 같게). CLI에 마지막으로 알린 이름과 같거나,
    /// 사용자가 이름을 바꾼 적이 없거나, 프로세스가 없으면 보내지 않는다 (없으면 다음에 띄운 뒤 알린다: CLI에 알린 이름을 세션에 적어 둔다)
    pub(crate) fn tell_cli_name(&self, s: &Arc<Session>, by: &Author) {
        if !s.has_process() {
            return;
        }
        let Some(name) = s.cli_name_to_tell() else { return };
        // 보내기 전에 적는다: CLI가 답 앞에 알리는 그 이름(session_title_changed)을 되돌림으로 알아본다
        let previous = s.note_cli_name(&name);
        let Some(answer) = s.with_process(|p| p.control(ControlRequest::RenameSession { title: name.clone() }, by)) else {
            s.undo_cli_name(&name, previous);
            return;
        };
        let s = s.clone();
        when_answered(answer, RENAME_WAIT, move |r| {
            if let Err(e) = r {
                if e != ControlError::Unsupported {
                    plog!("{}", t!("session.cli_name_failed", id = s.id, title = name, error = format!("{e:?}")));
                }
                s.undo_cli_name(&name, previous);
            }
        });
    }

    /// 지금 모드: CLI가 알린 마지막 모드, 없으면 띄울 때 넘긴 모드. 둘 다 없으면(띄울 때 넘기지 않았다) CLI가 알릴 때까지 조금 기다리고,
    /// 그래도 모르면 차례 맨 앞(Claude `default`)으로 본다
    async fn current_mode(&self, s: &Session, cycle: &[&str]) -> String {
        let until = Instant::now() + MODE_KNOWN_WAIT;
        loop {
            if let Some(m) = s.cli_mode() {
                return m;
            }
            if Instant::now() >= until || !s.has_process() {
                return cycle.first().map(|m| m.to_string()).unwrap_or_default();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, Answer, ControlAnswer, ControlError, ControlResult, ElicitationAnswer, Pending, SpawnSpec};
    use porchr_client::paths::Paths;
    use std::sync::Mutex;

    pub(crate) type Script = Box<dyn Fn(&ControlRequest) -> ControlResult + Send + Sync>;

    /// 제어 요청에 각본대로 (조금 늦게) 답하는 claude 흉내. 받은 요청·보낸 글·띄운 실행 정보·sink를 시험이 쥔다
    pub(crate) struct Scripted {
        pub script: Mutex<Script>,
        pub delay: Mutex<Duration>,
        pub calls: Mutex<Vec<(ControlRequest, Author)>>,
        pub prompts: Mutex<Vec<String>>,
        pub specs: Mutex<Vec<SpawnSpec>>,
        pub sinks: Mutex<Vec<Arc<dyn AgentSink>>>,
    }

    impl Scripted {
        pub fn new(script: impl Fn(&ControlRequest) -> ControlResult + Send + Sync + 'static) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(Box::new(script)),
                delay: Mutex::new(Duration::from_millis(5)),
                calls: Default::default(),
                prompts: Default::default(),
                specs: Default::default(),
                sinks: Default::default(),
            })
        }

        pub fn set_script(&self, script: impl Fn(&ControlRequest) -> ControlResult + Send + Sync + 'static) {
            *self.script.lock().unwrap() = Box::new(script);
        }

        pub fn calls(&self) -> Vec<ControlRequest> {
            self.calls.lock().unwrap().iter().map(|(r, _)| r.clone()).collect()
        }

        pub fn sink(&self, i: usize) -> Arc<dyn AgentSink> {
            self.sinks.lock().unwrap()[i].clone()
        }
    }

    pub(crate) struct ScriptedAdapter(pub Arc<Scripted>);
    struct Proc(Arc<Scripted>);

    impl AgentProcess for Proc {
        fn prompt(&self, text: &str, _: &Author) -> anyhow::Result<()> {
            self.0.prompts.lock().unwrap().push(text.to_string());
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
        fn control(&self, req: ControlRequest, by: &Author) -> ControlAnswer {
            self.0.calls.lock().unwrap().push((req.clone(), by.clone()));
            let r = (self.0.script.lock().unwrap())(&req);
            let delay = *self.0.delay.lock().unwrap();
            let (tx, rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = tx.send(r);
            });
            rx
        }
    }

    impl AgentAdapter for ScriptedAdapter {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual", "auto", "acceptEdits", "plan", "bypassPermissions", "dontAsk"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
            self.0.specs.lock().unwrap().push(spec);
            self.0.sinks.lock().unwrap().push(sink);
            Ok(Box::new(Proc(self.0.clone())))
        }
        fn permission_mode_cycle(&self) -> &'static [&'static str] {
            &["default", "acceptEdits", "plan", "bypassPermissions", "auto"]
        }
        fn canonical_permission_mode(&self, mode: &str) -> String {
            if mode == "manual" { "default" } else { mode }.to_string()
        }
    }

    /// 시험용 코어 (임시 폴더)와 세션 폴더
    pub(crate) fn hub_with(agent: &Arc<Scripted>) -> (Arc<Hub>, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("porchr-control-test-{}", uuid::Uuid::new_v4()));
        let paths = Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") };
        let cwd = root.join("work");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::write(cwd.join("src/main.rs"), "x").unwrap();
        std::fs::write(cwd.join("README.md"), "x").unwrap();
        let hub = Hub::load(paths, vec![Arc::new(ScriptedAdapter(agent.clone()))], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        (hub, root)
    }

    fn paths_of(r: &FileSuggestionsResult) -> (Vec<&str>, FileSuggestionSource) {
        (r.suggestions.iter().map(|s| s.path.as_str()).collect(), r.source)
    }

    /// 프로세스가 없으면 폴더 (띄우지 않는다). 있으면 CLI에: 첫 빈 답들은 다시 묻고, 비지 않은 답을 받은 뒤의 빈 답은 그대로,
    /// 끝까지 비거나 답이 없으면 폴더. 다시 띄우면 처음부터
    #[tokio::test]
    async fn suggestions_ask_the_cli_retry_while_it_indexes_then_fall_back_to_the_folder() {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        let agent = Scripted::new(move |_| {
            let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ControlReply::FileSuggestions(if i < 2 { vec![] } else { vec!["src/main.rs".into()] }))
        });
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(Some("porchr-ui".into()));
        assert_eq!(paths_of(&hub.file_suggestions(&s, "", &ui).await), (vec!["README.md", "src/"], FileSuggestionSource::Folder));
        assert!(agent.specs.lock().unwrap().is_empty(), "폴더 후보는 띄우지 않는다");

        hub.prompt(&s, "질문".into(), &ui).unwrap();
        assert_eq!(paths_of(&hub.file_suggestions(&s, "main", &ui).await), (vec!["src/main.rs"], FileSuggestionSource::Agent));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3, "빈 답 둘 뒤에 다시 물어 받았다");
        assert_eq!(agent.calls.lock().unwrap()[0].1, ui, "사용자가 친 것");
        agent.set_script(|_| Ok(ControlReply::FileSuggestions(vec![])));
        assert_eq!(paths_of(&hub.file_suggestions(&s, "zz", &ui).await), (vec![], FileSuggestionSource::Agent), "색인이 있으면 빈 답은 그대로");
        assert_eq!(agent.calls().len(), 4, "다시 묻지 않는다");

        // 다시 띄운 프로세스: 끝까지 비면 (처음 한 번 + 네 번) 폴더
        s.exited(Some(0));
        hub.prompt(&s, "또".into(), &ui).unwrap();
        let t = std::time::Instant::now();
        assert_eq!(paths_of(&hub.file_suggestions(&s, "main", &ui).await), (vec!["src/main.rs"], FileSuggestionSource::Folder));
        assert_eq!(agent.calls().len(), 4 + 1 + SUGGEST_RETRIES as usize);
        assert!(t.elapsed() >= SUGGEST_RETRY_GAP * SUGGEST_RETRIES, "100ms마다");
        // 거절이나 못 하는 어댑터면 바로 폴더
        agent.set_script(|_| Err(ControlError::Unsupported));
        assert_eq!(paths_of(&hub.file_suggestions(&s, "read", &ui).await), (vec!["README.md"], FileSuggestionSource::Folder));
        assert_eq!(agent.calls().len(), 4 + 1 + SUGGEST_RETRIES as usize + 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Claude Code처럼 모드를 바꾸는 각본: bypass는 거절(그렇게 띄우지 않았다), `manual`은 `default`로, 받은 모드를 기억한다
    fn mode_script(no_auto: bool) -> impl Fn(&ControlRequest) -> ControlResult + Send + Sync + 'static {
        move |req| match req {
            ControlRequest::SetPermissionMode { mode } if mode == "bypassPermissions" => {
                Err(ControlError::Refused { message: "Cannot set permission mode to bypassPermissions".into(), code: Some("bypass_not_launched".into()) })
            }
            ControlRequest::SetPermissionMode { mode } if mode == "auto" && no_auto => Err(ControlError::Refused { message: "auto is off".into(), code: None }),
            ControlRequest::SetPermissionMode { mode } => Ok(ControlReply::PermissionMode(if mode == "manual" { "default".into() } else { mode.clone() })),
            _ => Err(ControlError::Unsupported),
        }
    }

    fn modes_sent(agent: &Scripted) -> Vec<String> {
        agent.calls().into_iter().filter_map(|r| if let ControlRequest::SetPermissionMode { mode } = r { Some(mode) } else { None }).collect()
    }

    /// 차례: 띄운 모드(manual = default)의 다음부터, CLI가 거절한 것은 건너뛰고 `skipped`에. 정한 모드는 그것만 (거절이면 AGENT_REFUSED),
    /// 다 거절이면 AGENT_REFUSED (모드마다 글), 답이 없으면 AGENT_NO_ANSWER. 프로세스가 없으면 띄운 뒤 바꾸고, 사용자가 누른 것이다
    #[tokio::test]
    async fn modes_go_one_step_in_the_cli_order_skipping_what_it_refuses() {
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(Some("porchr-ui".into()));
        let next = || hub.permission_mode_set(&s, None, &ui);
        assert_eq!(next().await.unwrap(), PermissionModeSetResult { mode: "acceptEdits".into(), skipped: vec![] });
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "프로세스가 없으면 띄운다 (질문 없이)");
        assert!(agent.prompts.lock().unwrap().is_empty());
        assert_eq!(next().await.unwrap().mode, "plan");
        let r = next().await.unwrap();
        assert_eq!((r.mode.as_str(), r.skipped.iter().map(|x| x.mode.as_str()).collect::<Vec<_>>()), ("auto", vec!["bypassPermissions"]));
        assert_eq!(r.skipped[0].error, "Cannot set permission mode to bypassPermissions", "CLI의 거절 글 그대로");
        assert_eq!(next().await.unwrap().mode, "default", "auto 다음은 처음으로");
        assert_eq!(modes_sent(&agent), ["acceptEdits", "plan", "bypassPermissions", "auto", "default"]);
        assert!(agent.calls.lock().unwrap().iter().all(|(_, by)| *by == ui), "사용자가 누른 것");

        let e = hub.permission_mode_set(&s, Some("bypassPermissions".into()), &ui).await.unwrap_err();
        assert_eq!(e.code, code::AGENT_REFUSED);
        assert!(e.message.ends_with("Cannot set permission mode to bypassPermissions"), "{}", e.message);
        assert_eq!(hub.permission_mode_set(&s, Some("manual".into()), &ui).await.unwrap().mode, "default", "CLI가 답한 이름");
        // CLI가 스스로 바꾼 모드(계획 승인 뒤 등)에서 다음으로
        s.emit(porchr_proto::EventBody::SessionState(porchr_proto::SessionStatePatch { permission_mode: Some("plan".into()), ..Default::default() }));
        assert_eq!(next().await.unwrap().mode, "auto");
        // 다 거절 (지금 auto: 나머지 넷을 차례로 보고)
        agent.set_script(|_| Err(ControlError::Refused { message: "no".into(), code: None }));
        let e = next().await.unwrap_err();
        assert_eq!(e.code, code::AGENT_REFUSED);
        assert!(e.message.contains("default: no; acceptEdits: no; plan: no; bypassPermissions: no"), "모드마다 글: {}", e.message);
        agent.set_script(|_| Err(ControlError::NoAnswer));
        assert_eq!(next().await.unwrap_err().code, code::AGENT_NO_ANSWER);
        agent.set_script(|_| Err(ControlError::Unsupported));
        assert_eq!(next().await.unwrap_err().code, code::AGENT_UNSUPPORTED);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 빨리 두 번 눌러도 (CLI의 답이 늦어도) 한 칸씩: 세션마다 하나씩 하고 성공한 모드를 바로 지금 모드로
    #[tokio::test]
    async fn quick_presses_go_one_step_each() {
        let agent = Scripted::new(mode_script(true));
        *agent.delay.lock().unwrap() = Duration::from_millis(40);
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("acceptEdits".into())).unwrap();
        let ui = Author::user(None);
        let (a, b, c) = tokio::join!(hub.permission_mode_set(&s, None, &ui), hub.permission_mode_set(&s, None, &ui), hub.permission_mode_set(&s, None, &ui));
        let mut got: Vec<String> = [a, b, c].into_iter().map(|r| r.unwrap().mode).collect();
        got.sort();
        // acceptEdits → plan → (bypass·auto 거절) default → acceptEdits
        assert_eq!(got, ["acceptEdits", "default", "plan"]);
        assert_eq!(modes_sent(&agent), ["plan", "bypassPermissions", "auto", "default", "acceptEdits"], "앞 것이 끝난 뒤에 다음을 본다");
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "한 번만 띄운다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 조사 5: Claude Code는 첫 턴이 돌 때 대화 기록을 쓴다. 띄우기만 하고 질문 없이 끝난 프로세스 뒤에는 이어가지 않고 새로 연다.
    /// 질문을 보낸 뒤로는 이어간다 (코어가 다시 떠도)
    #[tokio::test]
    async fn a_process_that_got_no_prompt_is_not_resumed() {
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.permission_mode_set(&s, Some("plan".into()), &ui).await.unwrap();
        assert!(!s.started() && !s.info().started, "띄우기만 했다");
        s.exited(Some(0));
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        let resumes: Vec<bool> = agent.specs.lock().unwrap().iter().map(|x| x.resume).collect();
        assert_eq!(resumes, [false, false], "질문 없이 끝난 프로세스 뒤에도 새로 연다");
        assert!(s.started() && crate::store::read_meta(s.dir()).unwrap().started, "질문을 보냈다: 적는다");
        s.exited(Some(0));
        hub.prompt(&s, "둘째".into(), &ui).unwrap();
        assert_eq!(agent.specs.lock().unwrap().last().map(|x| x.resume), Some(true));
        // 끝난 프로세스 뒤 모드 바꾸기로 다시 띄우면 (이어가기) 쉬는 상태
        s.exited(Some(0));
        assert_eq!(s.state(), porchr_proto::SessionState::Exited);
        hub.permission_mode_set(&s, None, &ui).await.unwrap();
        assert_eq!((s.state(), agent.specs.lock().unwrap().last().map(|x| x.resume)), (porchr_proto::SessionState::Idle, Some(true)));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Claude Code처럼 제목·이름에 답하는 각본 (제목은 `T: <글>`)
    fn name_script(req: &ControlRequest) -> ControlResult {
        match req {
            ControlRequest::GenerateTitle { description } => Ok(ControlReply::Title(Some(format!("T: {description}")))),
            ControlRequest::RenameSession { .. } => Ok(ControlReply::Renamed),
            _ => Err(ControlError::Unsupported),
        }
    }

    fn turn_end(sink: &Arc<dyn AgentSink>) {
        sink.event(porchr_proto::EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
    }

    fn titles(agent: &Scripted) -> Vec<(String, Author)> {
        agent.calls.lock().unwrap().iter().filter_map(|(r, by)| if let ControlRequest::GenerateTitle { description } = r { Some((description.clone(), by.clone())) } else { None }).collect()
    }

    fn renames(agent: &Scripted) -> Vec<(String, Author)> {
        agent.calls.lock().unwrap().iter().filter_map(|(r, by)| if let ControlRequest::RenameSession { title } = r { Some((title.clone(), by.clone())) } else { None }).collect()
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    /// 세션 이름 = CLI 제목: 첫 질문의 턴이 끝나면 한 번 (porchr가 스스로, 글 그대로). 받은 제목은 자동 이름(출처 agent)이고 보이는 이름이
    /// 바뀌면 session_renamed. 설정으로 끄면 묻지 않는다 (고치면 다음 턴 끝부터)
    #[tokio::test]
    async fn the_first_prompt_turn_asks_the_cli_for_a_title_once() {
        let agent = Scripted::new(name_script);
        let (hub, root) = hub_with(&agent);
        let cwd = root.join("work");
        let s = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "로그인이 5분 뒤 풀린다".into(), &ui).unwrap();
        assert_eq!(s.info().title.as_deref(), Some("로그인이 5분 뒤 풀린다"), "그전에는 첫 질문 이름");
        turn_end(&agent.sink(0));
        settle().await;
        assert_eq!(titles(&agent), [("로그인이 5분 뒤 풀린다".to_string(), Author::porchr())]);
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("T: 로그인이 5분 뒤 풀린다"), Some(porchr_proto::TitleSource::Agent)));
        let renamed: Vec<porchr_proto::SessionRenamed> =
            s.read_after(0).unwrap().into_iter().filter_map(|e| if let porchr_proto::EventBody::SessionRenamed(r) = e.body { Some(r) } else { None }).collect();
        assert_eq!(renamed.len(), 1);
        assert_eq!((renamed[0].source, renamed[0].previous.as_deref()), (porchr_proto::TitleSource::Agent, Some("로그인이 5분 뒤 풀린다")));
        hub.prompt(&s, "둘째".into(), &ui).unwrap();
        turn_end(&agent.sink(0));
        settle().await;
        assert_eq!(titles(&agent).len(), 1, "한 번만");

        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let off = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&off, "끈 세션".into(), &ui).unwrap();
        turn_end(&agent.sink(1));
        settle().await;
        assert_eq!(titles(&agent).len(), 1, "꺼져 있으면 묻지 않는다");
        assert_eq!(off.info().title.as_deref(), Some("끈 세션"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 이름 알리기: 사용자가 바꾸면 CLI에도 (그 사용자가). CLI가 그 이름을 되돌려 알려도 그대로. CLI 쪽에서 바꾼 이름은 사용자 이름으로 받고
    /// 되돌려 보내지 않는다. 프로세스가 없을 때 바꾼 이름은 띄운 뒤 porchr가 알리고, `--resume`이 알린 전 이름은 받지 않는다. 사용자 이름을
    /// 지우면 그때 보이는 자동 이름으로. CLI가 받지 못하면(못 하는 어댑터 등) 알린 것으로 적지 않는다
    #[tokio::test]
    async fn names_go_to_the_cli_and_names_from_the_cli_become_the_users() {
        let agent = Scripted::new(name_script);
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(Some("porchr-ui".into()));
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        assert!(renames(&agent).is_empty(), "사용자가 이름을 바꾼 적이 없으면 알리지 않는다");
        let sink = agent.sink(0);
        hub.rename(&s, Some("내 이름".into()), &ui).unwrap();
        assert_eq!(renames(&agent), [("내 이름".to_string(), ui.clone())]);
        sink.agent_title_changed("내 이름");
        settle().await;
        assert_eq!(s.info().title.as_deref(), Some("내 이름"));
        assert_eq!(crate::store::read_meta(s.dir()).unwrap().agent_title.as_deref(), Some("내 이름"), "CLI에 알린 이름을 적는다");

        sink.agent_title_changed("  CLI 쪽 이름 ");
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("CLI 쪽 이름"), Some(porchr_proto::TitleSource::User)), "다듬어 사용자 이름으로");
        assert_eq!(renames(&agent).len(), 1, "CLI가 이미 그 이름이다: 되돌려 보내지 않는다");

        s.exited(Some(0));
        hub.rename(&s, Some("닫힌 뒤 이름".into()), &ui).unwrap();
        assert_eq!(renames(&agent).len(), 1, "프로세스가 없으면 보내지 않는다");
        hub.prompt(&s, "다시".into(), &ui).unwrap();
        assert_eq!(renames(&agent).last().cloned(), Some(("닫힌 뒤 이름".to_string(), Author::porchr())), "띄운 뒤 porchr가 알린다");
        agent.sink(1).agent_title_changed("CLI 쪽 이름");
        settle().await;
        assert_eq!(s.info().title.as_deref(), Some("닫힌 뒤 이름"), "--resume이 알린 전 이름은 받지 않는다");

        hub.rename(&s, None, &ui).unwrap();
        assert_eq!(renames(&agent).last().cloned(), Some(("첫 질문".to_string(), ui.clone())), "지우면 보이는 자동 이름으로");
        settle().await;
        agent.set_script(|_| Err(ControlError::Unsupported));
        hub.rename(&s, Some("못 받는 이름".into()), &ui).unwrap();
        settle().await;
        assert_eq!(crate::store::read_meta(s.dir()).unwrap().agent_title.as_deref(), Some("첫 질문"), "받지 못한 이름은 알린 것이 아니다");
        std::fs::remove_dir_all(root).unwrap();
    }
}
