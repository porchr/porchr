//! 에이전트 CLI에 제어 요청을 묻는 일 (로드맵 U-b, 어댑터 경계는 [`crate::adapter::AgentProcess::control`]).
//!
//! - `session.file_suggestions`: 입력창 `@` 후보. 프로세스가 있으면 CLI에 묻고, 없거나 답이 비면 코어가 세션 폴더에서 찾는다 ([`crate::files`])

use super::Hub;
use crate::adapter::{wait_answer, Author, ControlReply, ControlRequest};
use crate::session::Session;
use porchr_proto::rpc::{FileSuggestion, FileSuggestionSource, FileSuggestionsResult};
use std::sync::Arc;
use std::time::Duration;

/// 파일 후보: CLI의 답을 기다리는 동안 (넘으면 폴더에서 찾는다)
pub const SUGGEST_WAIT: Duration = Duration::from_secs(2);
/// 그 프로세스가 아직 색인을 만드는 중일 때(비지 않은 답을 받은 적이 없는데 답이 비었다) 다시 묻는 수와 사이
pub const SUGGEST_RETRIES: u32 = 4;
pub const SUGGEST_RETRY_GAP: Duration = Duration::from_millis(100);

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
}
