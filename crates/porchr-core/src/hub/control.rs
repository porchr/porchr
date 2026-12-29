//! 에이전트 CLI에 제어 요청을 묻는 일 (어댑터 경계는 [`crate::adapter::AgentProcess::control`]).
//!
//! - `session.file_suggestions`: 입력창 `@` 후보. 후보는 코어가 세션 폴더를 기준으로 만들고 ([`crate::files`]), CLI에는 사용자 글의 상대
//!   `@경로`를 푸는 폴더(에이전트 셸의 지금 폴더)만 묻는다: 넣을 글을 그 폴더에 맞춘다
//! - `session.permission_mode.set`: 세션 안에서 권한 모드 바꾸기 (그 CLI 터미널의 Shift+Tab). 프로세스가 없으면 띄운 뒤 바꾼다
//! - 세션 이름 = CLI 제목: 첫 질문을 보내면 한 번 CLI에 제목을 묻는다 (`[claude] session_title`, 기본 켬, 턴이 도는 동안). 첫 질문은 이름이
//!   되지 않는다: 제목을 받기 전·받지 못하면 이름 없음. 사용자 이름이 늘 이긴다
//! - 이름 알리기: 사용자가 이름을 바꾸면 CLI에도 (프로세스가 없으면 다음에 띄운 뒤). CLI 쪽에서 바꾼 이름은 세션이 받는다
//!   ([`Session`]의 `agent_title_changed`)
//! - 구독 사용률 새로 고침 (porchr#14): UI가 세션을 구독할 때·`usage.get` 때 떠 있는 CLI 하나에 묻는다 ([`Hub::refresh_usage`])

use super::Hub;
use crate::adapter::{wait_answer, Author, ControlAnswer, ControlError, ControlReply, ControlRequest, ControlResult};
use crate::fault::{Fault, Kind};
use crate::session::Session;
use porchr_proto::rpc::{FileSuggestion, FileSuggestionSource, FileSuggestionsResult, PermissionModeSetResult, SkippedMode};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
// 기한은 tokio 시계로 (시험이 시계를 멈추고 돌릴 수 있게)
use tokio::time::Instant;

/// 파일 후보: 셸 폴더를 묻고 CLI의 답을 기다리는 동안 (넘으면 모른다: 넣을 글은 절대 경로)
pub const SUGGEST_WAIT: Duration = Duration::from_secs(2);

/// 권한 모드 바꾸기: 누른 때부터(앞 바꾸기를 기다리는 것과 띄우기를 넣어) CLI의 답을 기다리는 동안 (넘으면 `AGENT_NO_ANSWER`)
pub const MODE_WAIT: Duration = Duration::from_secs(15);
/// 띄운 직후 CLI가 지금 모드를 알릴 때까지(`initialize` 답의 `current_permission_mode`) 기다리는 동안. 넘으면 띄울 때 넘긴 모드, 그것도 없으면
/// 차례 맨 앞으로 본다
pub const MODE_KNOWN_WAIT: Duration = Duration::from_secs(3);

/// 세션 제목: CLI의 답을 기다리는 동안 (작은 모델 호출 하나: 조사로 0.9~2.3초)
pub const TITLE_WAIT: Duration = Duration::from_secs(60);
/// 이름 알리기: CLI의 답을 기다리는 동안 (받지 못하면 알린 이름을 되돌려 다음에 띄울 때 다시 알린다)
pub const RENAME_WAIT: Duration = Duration::from_secs(10);
/// 이어가기로 띄운 뒤 CLI가 이어 온 이름(`session_title_changed`)을 알릴 때까지 기다리는 동안 (이름이 없는 대화면 알리지 않아서 다 기다린다)
pub const RESUME_NAME_WAIT: Duration = Duration::from_secs(3);

/// 구독 사용률: 에이전트마다 다시 묻기까지의 간격 (마지막으로 물은 때·받은 값에서). 시험은 `PORCHR_TEST_USAGE_REFRESH_MS`로 줄인다
pub const USAGE_REFRESH_GAP: Duration = Duration::from_secs(30);
/// 구독 사용률: CLI의 답을 기다리는 동안 (실제 claude는 1초 안: CLI가 사용량 엔드포인트를 부른다)
pub const USAGE_WAIT: Duration = Duration::from_secs(10);

fn usage_gap_ms() -> u64 {
    std::env::var("PORCHR_TEST_USAGE_REFRESH_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(USAGE_REFRESH_GAP.as_millis() as u64)
}

/// 답을 받으면 `then`. 이미 답이 있으면(못 한다, 못 보냈다) 바로, 아니면 따로 도는 작업에서 기다린다 (턴 끝·이름 바꾸기를 막지 않게).
/// tokio 밖이면 기다릴 수 없어 "답 없음"으로 본다 (기다리는 쪽의 상태를 남겨 두지 않게: 보낸 이름, 묻는 중)
fn when_answered(mut answer: ControlAnswer, limit: Duration, then: impl FnOnce(ControlResult) + Send + 'static) {
    match answer.try_recv() {
        Ok(r) => then(r),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => then(Err(ControlError::NoAnswer)),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(async move { then(wait_answer(answer, limit).await) });
            }
            Err(_) => then(Err(ControlError::NoAnswer)),
        },
    }
}

/// 두 폴더가 같은가: 경로 글로만 본다 (끝 `/`는 빼고. 파일을 보지 않는다: 둘 다 실제 경로라 링크로만 다른 경우는 다르다고 보고 절대 경로로
/// 넣는다, 그래도 맞다)
fn same_dir(a: &str, b: &Path) -> bool {
    Path::new(a.trim_end_matches('/')) == b
}

/// 폴더 경로 글: 폴더면 끝 `/`
fn path_text(p: &Path, dir: bool) -> String {
    let mut t = p.display().to_string();
    if dir && !t.ends_with('/') {
        t.push('/');
    }
    t
}

/// 보일 글이 넣을 글과 같으면 없다
fn suggestion(path: String, label: String) -> FileSuggestion {
    FileSuggestion { label: (label != path).then_some(label), path }
}

/// 사용자 이름(지웠으면 그때 보이는 자동 이름)을 CLI에도 알린다 ([`Session::send_cli_name`]: 고르기·적기·보내기는 한 덩어리). 받지 못하면
/// 알린 이름을 되돌린다
fn tell(s: &Arc<Session>, by: &Author) {
    let Some((name, previous, answer)) = s.send_cli_name(by) else { return };
    let s = s.clone();
    when_answered(answer, RENAME_WAIT, move |r| {
        if let Err(e) = &r {
            if *e != ControlError::Unsupported {
                plog!("{}", t!("session.cli_name_failed", id = s.id, title = name, error = format!("{e:?}")));
            }
        }
        s.cli_name_answered(&name, previous, r.is_ok());
    });
}

/// 이어 온 이름 기다리기를 끝내고 알릴 이름을 알린다
fn finish_resume_wait(s: &Arc<Session>) {
    if let Some(heard) = s.end_resume_wait() {
        plog!("{}", t!("session.resume_name_overridden", id = s.id, heard = heard, name = s.cli_name_to_tell().unwrap_or_default()));
    }
    tell(s, &Author::porchr());
}

impl Hub {
    /// `session.file_suggestions`. 후보는 세션 폴더 기준 ([`crate::files`]: 안은 퍼지, `../`·`/`·`~/`는 한 단계씩). 넣을 글: 셸 폴더
    /// ([`Self::shell_cwd`])가 세션 폴더면 안의 후보는 세션 폴더 기준 상대 경로, 아니거나 모르면 절대 경로 (claude는 상대 `@경로`를 셸
    /// 폴더 기준으로 푼다). 턴이 도는 중이면 셸이 보낼 때까지 옮겨 갈 수 있어 절대 경로. 밖의 후보는 늘 절대 경로 (`..`·`~`를 푼 것).
    /// 밖의 후보와 턴이 도는 동안은 넣을 글이 셸 폴더에 매이지 않아 CLI에 묻지 않는다 (알고 있는 것만 `cwd`로)
    pub async fn file_suggestions(&self, s: &Arc<Session>, query: &str, by: &Author) -> FileSuggestionsResult {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(std::path::PathBuf::from);
        let level = crate::files::level(query, &s.cwd, home.as_deref());
        let in_turn = s.state().in_turn();
        let (shell, inside, outside) = tokio::join!(
            self.shell_cwd(s, by, level.is_none() && !in_turn),
            async {
                match &level {
                    Some(_) => vec![],
                    None => self.folders.suggest(&s.cwd, query.strip_prefix("./").unwrap_or(query)).await,
                }
            },
            async {
                let Some(l) = level.clone() else { return vec![] };
                tokio::task::spawn_blocking(move || crate::files::list_level(&l.dir, &l.partial)).await.unwrap_or_default()
            }
        );
        let relative = shell.as_deref().is_some_and(|c| same_dir(c, &s.cwd)) && !in_turn;
        let suggestions = match &level {
            Some(l) => outside.into_iter().map(|(name, dir)| suggestion(path_text(&l.dir.join(&name), dir), format!("{}{name}{}", l.shown, if dir { "/" } else { "" }))).collect(),
            None if relative => inside.into_iter().map(|path| FileSuggestion { path, label: None }).collect(),
            None => inside.into_iter().map(|p| suggestion(path_text(&s.cwd.join(p.trim_end_matches('/')), p.ends_with('/')), p)).collect(),
        };
        FileSuggestionsResult { suggestions, source: FileSuggestionSource::Folder, cwd: shell }
    }

    /// 에이전트 CLI가 사용자 글의 상대 `@경로`를 푸는 폴더: 프로세스가 없으면 세션 폴더 (다음에 거기서 띄운다), 있으면 CLI에 빈 글로 물은
    /// 파일 후보 답의 지금 폴더 (Claude Code는 빈 글이면 그 폴더를 읽기만 한다: 빈 글이 아니면 답의 폴더가 파일 색인의 폴더일 수 있다).
    /// 셸 폴더는 에이전트가 일할 때만 바뀌니 기록이 그대로인 동안은 다시 묻지 않는다. CLI가 답하지 못했거나 싣지 않았으면 모른다 (모르는
    /// 동안은 매번 묻는다). `ask`가 false면 묻지 않고 아는 것만
    async fn shell_cwd(&self, s: &Arc<Session>, by: &Author, ask: bool) -> Option<String> {
        let seq = s.last_seq();
        if let Some(c) = s.known_shell_cwd(seq) {
            return Some(c);
        }
        if !s.has_process() {
            return Some(s.cwd.display().to_string());
        }
        if !ask {
            return None;
        }
        let Some(answer) = s.with_process(|p| p.control(ControlRequest::FileSuggestions { query: String::new() }, by)) else {
            return Some(s.cwd.display().to_string());
        };
        match wait_answer(answer, SUGGEST_WAIT).await {
            Ok(ControlReply::FileSuggestions { cwd: Some(c), .. }) => {
                s.note_shell_cwd(seq, &c);
                Some(c)
            }
            _ => None,
        }
    }

    /// `session.permission_mode.set`. `mode`가 있으면 그것만 (CLI가 거절하면 `AGENT_REFUSED`). 없으면 지금 모드의 다음부터 그 CLI의
    /// 차례대로 보내 보고 CLI가 거절한 것은 건너뛴다 (auto는 계정에서 켜졌을 때만이라 CLI가 정한다). bypass는 차례에서 뺀다 (세션에 정한
    /// 모드가 bypass면 남긴다).
    /// 세션마다 하나씩: 지금 모드는 읽는 쪽이 고친다 (바꾸기 답을 넘기기 전에 머리줄을 고친다) → 빨리 여러 번 눌러도 한 칸씩 간다. 기한은 누른
    /// 때부터라 답 없는 CLI에 여러 번 눌러도 모두 [`MODE_WAIT`] 안에 끝난다. 프로세스가 없으면 띄운 뒤 바꾼다 (질문 없이 띄운다: 첫 질문 전에
    /// 모드를 고르는 흐름). 바꾼 모드는 CLI가 알리면 세션에 남고, 이어가기로 다시 띄울 때 그 모드로 뜬다 (`Session::changed_permission_mode`,
    /// 정한 모드가 없는 세션은 `Session::undecided_resume_mode`)
    pub async fn permission_mode_set(&self, s: &Arc<Session>, mode: Option<String>, by: &Author) -> Result<PermissionModeSetResult, Fault> {
        let deadline = Instant::now() + MODE_WAIT;
        let Ok(_one) = tokio::time::timeout_at(deadline, s.mode_lock.lock()).await else {
            return Err(Kind::AgentNoAnswer { what: "permission mode".into() }.into());
        };
        self.permission_mode_set_locked(s, mode, by, deadline).await
    }

    /// [`Self::permission_mode_set`]: 그 세션의 `mode_lock`을 쥔 채 (`session.spec.set`의 권한 모드 칸도 이것으로)
    pub(crate) async fn permission_mode_set_locked(&self, s: &Arc<Session>, mode: Option<String>, by: &Author, deadline: Instant) -> Result<PermissionModeSetResult, Fault> {
        let adapter = self.adapter(&s.agent)?.clone();
        let what = "permission mode";
        let no_answer = || Fault::from(Kind::AgentNoAnswer { what: what.into() });
        if mode.is_none() && adapter.permission_mode_cycle().is_empty() {
            return Err(Kind::ModeNoCycle { agent: adapter.name().into() }.into());
        }
        if Self::needs_relaunch(s, adapter.as_ref(), mode.as_deref()) {
            return self.relaunch_in_mode(s, mode, adapter.as_ref()).await;
        }
        {
            let _prompt = s.prompt_lock.lock().unwrap();
            // 지웠거나 지우는 중인 세션에 claude를 띄우지 않는다 (`SESSION_NOT_FOUND`·`SESSION_DELETING`, porchr#25). 지우기는 표시를 켠 뒤
            // 이 잠금을 기다리므로 잠금 안에서 본 뒤에 띄운 것은 지우기가 닫는다
            self.check_live(s)?;
            if adapter.permission_mode_after_turn() && s.state().in_turn() {
                return Err(Kind::ModeAfterTurn { agent: adapter.display_name().into() }.into());
            }
            self.ensure_process(s)?;
            // 프로세스가 끝난 세션을 질문 없이 띄웠다: 프로세스가 있으니 쉬는 상태다 (질문으로 띄우면 턴이 열며 바뀐다)
            if s.has_process() {
                s.on(crate::domain::state::Happening::LaunchedIdle);
            }
        }
        let tries = match &mode {
            Some(m) => vec![m.clone()],
            None => {
                let mut next = Self::next_modes(s, adapter.as_ref(), &self.current_mode(s, adapter.as_ref(), deadline).await);
                next.retain(|m| !adapter.permission_mode_at_launch(Some(m)));
                next
            }
        };
        let mut skipped: Vec<SkippedMode> = vec![];
        for m in tries {
            let answer = s.with_process(|p| p.control(ControlRequest::SetPermissionMode { mode: m.clone() }, by));
            let Some(answer) = answer else { return Err(no_answer()) };
            match wait_answer(answer, deadline.saturating_duration_since(Instant::now())).await {
                Ok(ControlReply::PermissionMode(got)) => {
                    // 이름을 골랐으면 이미 그 모드였어도 고른 것이다: 정한 모드가 없는 세션도 이어 띄울 때 넘긴다 (그사이 CLI 설정이 바뀌어도)
                    if mode.is_some() && s.permission_mode().0.is_none() {
                        s.note_permission_changed();
                    }
                    return Ok(PermissionModeSetResult { mode: if got.is_empty() { m } else { got }, skipped });
                }
                Err(ControlError::Refused { message, .. }) => skipped.push(SkippedMode { mode: m, error: message }),
                Err(ControlError::Unsupported) => return Err(Kind::AgentUnsupported { agent: adapter.name().into(), what: what.into() }.into()),
                Ok(_) | Err(ControlError::NoAnswer) => return Err(no_answer()),
            }
        }
        // 오류에는 data 칸이 없어서 모드마다 거절 글을 글에 싣는다 (정한 모드 하나면 CLI의 글 그대로)
        let why = match skipped.as_slice() {
            [one] if mode.is_some() => one.error.clone(),
            all => all.iter().map(|x| format!("{}: {}", x.mode, x.error)).collect::<Vec<_>>().join("; "),
        };
        Err(Kind::ModeRefused { why }.into())
    }

    /// 모드를 적지 않고 바꿀 때 가 볼 모드: 지금 모드의 다음부터. bypass는 이름을 골라 바꿀 때만이다: 차례로 지나가는 사이에도 CLI는 정말
    /// bypass다 (그 사이 부른 도구는 묻지 않고 돌고, 그 사이 처음 뜬 sub는 bypass로 남는다). 세션에 정한 모드가 bypass면 남긴다
    fn next_modes(s: &Session, adapter: &dyn crate::adapter::AgentAdapter, current: &str) -> Vec<String> {
        let mut next = adapter.next_permission_modes(current);
        if let Some(bypass) = adapter.bypass_permission_mode().map(|b| adapter.canonical_permission_mode(&b)) {
            let chosen = s.permission_mode().0.map(|m| adapter.canonical_permission_mode(&m));
            if chosen.as_deref() != Some(bypass.as_str()) {
                next.retain(|m| *m != bypass);
            }
        }
        next
    }

    /// 도는 프로세스에 보내지 않고 다시 띄워야 하는 바꾸기인가: 띄울 때만 정하는 모드로 가거나 그 모드에서 나올 때
    /// ([`crate::adapter::AgentAdapter::permission_mode_at_launch`]). 떠 있지 않은 세션은 그런 모드가 하나라도 있는 에이전트면 세션에 정하기만
    /// 한다: 먼저 띄우고 바꾸면 그 모드로 떠 버려 바꾸지 못한다
    fn needs_relaunch(s: &Session, adapter: &dyn crate::adapter::AgentAdapter, mode: Option<&str>) -> bool {
        let fixed = |m: Option<&str>| adapter.permission_mode_at_launch(m);
        match s.has_process() {
            true => fixed(s.launch_mode().as_deref()) || mode.is_some_and(|m| fixed(Some(m))),
            false => fixed(None) || adapter.permission_modes().iter().any(|m| fixed(Some(m))),
        }
    }

    /// 띄울 때만 정하는 모드의 바꾸기 ([`crate::adapter::AgentAdapter::permission_mode_at_launch`]): 고른 모드를 세션에 정하고, 떠
    /// 있는 프로세스는 닫는다 (다음 질문이 그 모드로 같은 대화를 잇는다). 정하기와 입력 닫기를 질문 잠금 안에서 한다: 그 뒤의 질문이 앞 모드의
    /// 프로세스에 가지 않게. 턴이 돌면 바꾸지 않는다
    async fn relaunch_in_mode(&self, s: &Arc<Session>, mode: Option<String>, adapter: &dyn crate::adapter::AgentAdapter) -> Result<PermissionModeSetResult, Fault> {
        let canonical = |m: &str| adapter.canonical_permission_mode(m);
        let (result, closing) = {
            let _prompt = s.prompt_lock.lock().unwrap();
            self.check_live(s)?;
            if s.state().in_turn() {
                return Err(Kind::ModeNeedsIdle { agent: adapter.display_name().into() }.into());
            }
            let tasks = s.info().background_task_count;
            if s.has_process() && tasks > 0 {
                return Err(Kind::ModeStopsWork { agent: adapter.display_name().into(), tasks }.into());
            }
            // 지금 모드: 떠 있으면 그 프로세스의 것, 아니면 이어 띄우면 넘길 것 (세션 안에서 바꾼 모드 → 세션에 정한 모드), 아직 정하지 않았으면
            // 지금 띄우면 넘길 것
            let now = s.has_process().then(|| s.cli_mode()).flatten().or_else(|| s.changed_permission_mode(canonical)).or_else(|| s.permission_mode().0);
            let now = match now {
                Some(m) => m,
                None => self.first_launch_mode(adapter, s)?.0.map(|m| m.mode).unwrap_or_default(),
            };
            let target = match mode {
                Some(m) => m,
                // 차례에 하나는 있다 (비었으면 앞에서 거절했다). 지금 모드 하나뿐이면 그대로
                None => Self::next_modes(s, adapter, &canonical(&now)).into_iter().next().unwrap_or_else(|| now.clone()),
            };
            let target = adapter.launch_permission_mode(&target);
            Self::check_mode(adapter, &target)?;
            let result = PermissionModeSetResult { mode: canonical(&target), skipped: vec![] };
            // 그 모드로 도는 것을 아는 프로세스만 그대로 둔다 (모드를 고르지 않고 띄운 프로세스는 어느 모드인지 모른다)
            if s.has_process() && s.cli_mode().as_ref() == Some(&result.mode) {
                return Ok(result);
            }
            s.choose_permission_mode(&target, &result.mode);
            (result, self.begin_close(s))
        };
        if let Some(no) = closing {
            Self::finish_close(s, no).await;
            // 닫는 동안 온 우편함 글: 사용자가 닫은 세션이 아니다. 고른 모드로 띄워 전한다
            self.deliver_logged(s);
        }
        self.refresh_sub_launch_modes();
        Ok(result)
    }

    /// 지금 모드: 그 프로세스에서 CLI가 알린 마지막 모드. 띄운 직후라 아직 알리지 않았으면 [`MODE_KNOWN_WAIT`]까지 기다리고(`initialize` 답),
    /// 그래도 모르면 띄울 때 넘긴 모드, 그것도 없으면(CLI 자기 설정으로 띄웠다) 차례 맨 앞(Claude `default`)으로 본다
    async fn current_mode(&self, s: &Session, adapter: &dyn crate::adapter::AgentAdapter, deadline: Instant) -> String {
        let until = (Instant::now() + MODE_KNOWN_WAIT).min(deadline);
        loop {
            if let Some(m) = s.cli_mode() {
                return m;
            }
            if Instant::now() >= until || !s.has_process() {
                return match s.launch_mode() {
                    Some(m) => adapter.canonical_permission_mode(&m),
                    None => adapter.permission_mode_cycle().first().map(|m| m.to_string()).unwrap_or_default(),
                };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// 질문을 보낸 뒤: 세션의 첫 질문이면 CLI에 제목을 묻는다 (porchr가 스스로, [`Session::take_title_request`]). 턴이 도는 동안 물어서
    /// 첫 턴이 길어도 곧 이름이 생긴다 (Claude Code 2.1.325는 턴 도중에도 1초쯤에 답하고 대화 기록에 남긴다). 받은 제목(다듬어
    /// 비지 않으면)은 자동 이름(출처 `agent`), 없으면(null) 다음 질문의 글로 다시 (그때까지 이름 없음: 세션 id). 답을 받지 못하면 그 턴 끝이나 다음 질문에 다시
    /// ([`crate::session::TITLE_TRIES`]번까지, 턴 끝에서도 이것을 부른다). 설정(`[claude] session_title`)은 물을 때 읽고, 읽지 못하면 묻지 않는다
    pub(crate) fn title_after_prompt(&self, s: &Arc<Session>) {
        let enabled = || crate::config::load(&self.paths.config).map(|c| c.agent(&s.agent).session_title).unwrap_or(false);
        let Some(description) = s.take_title_request(enabled) else { return };
        let Some(answer) = s.with_process(|p| p.control(ControlRequest::GenerateTitle { description }, &Author::porchr())) else {
            s.title_unanswered();
            return;
        };
        let s = s.clone();
        when_answered(answer, TITLE_WAIT, move |r| {
            match r {
                Ok(ControlReply::Title(t)) => match t.and_then(|t| super::clean_title(Some(&t))) {
                    Some(title) => {
                        if let Err(e) = s.title_answered(title) {
                            plog!("{}", t!("session.meta_save_failed", id = s.id, error = format!("{e:#}")));
                        }
                    }
                    // 제목 없음 (짧은 글 등): 다음 질문의 글로 다시
                    None => s.title_declined(),
                },
                // 못 하는 어댑터: 다시 묻지 않는다
                Err(ControlError::Unsupported) => s.title_unsupported(),
                Ok(_) => s.title_unanswered(),
                Err(e) => {
                    plog!("{}", t!("session.title_failed", id = s.id, error = format!("{e:?}")));
                    s.title_unanswered();
                }
            }
        });
    }

    /// 구독 사용률 새로 고침 (porchr#14). 에이전트가 알리는 값은 그 CLI가 API를 부를 때만 와서, porchr 세션이 쉬는 동안 바깥에서
    /// 쓴 몫이 안 보인다. 그래서 UI가 세션을 구독할 때(`subscribed`: 붙을 때·세션을 바꿀 때, 그 세션의 에이전트)·`usage.get` 때(None: 떠 있는
    /// 에이전트마다) 떠 있는 에이전트 프로세스에 묻는다: 구독한 세션의 프로세스가 먼저, 그다음 같은 에이전트의 떠 있는 다른 세션의 것 차례로
    /// (보내지 못했거나 거절·답이 없으면 다음 것에. 사용률이 없는 답이면 거기서 멈춘다: 같은 계정이다). 사용률만 위해 띄우지 않는다 (띄우면 사용자 훅이 돈다). 에이전트마다
    /// [`USAGE_REFRESH_GAP`] 안에는 다시 묻지 않는다 (마지막으로 물은 때·받은 값에서). 아무 프로세스에도 보내지 못했으면 그 차례를 되돌린다.
    /// 답은 따로 도는 작업에서 기다린다 (부른 쪽의 답을 늦추지 않는다: 기다릴 쪽은 돌려준 작업을 기다린다). 오면 앞 값과 합쳐 바뀌었으면
    /// `usage.changed`. 모르는 모양·실패는 알려 온 값 그대로 두고 코어 기록에 한 번만. 세션 이벤트로는 남기지 않는다 (그 대화의 일이 아니다.
    /// 원본에는 요청·답이 남는다). tokio 밖이면 묻지 않는다
    pub(crate) fn refresh_usage(&self, subscribed: Option<&Arc<Session>>) -> Vec<tokio::task::JoinHandle<()>> {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return vec![] };
        let running: Vec<Arc<Session>> = self.live_sessions().into_iter().filter(|s| s.has_process()).collect();
        let agents: std::collections::BTreeSet<String> = match subscribed {
            Some(s) => [s.agent.clone()].into(),
            None => running.iter().map(|s| s.agent.clone()).collect(),
        };
        let mut tasks = vec![];
        for agent in agents {
            let first = subscribed.filter(|s| s.agent == agent && s.has_process()).cloned();
            let first_id = first.as_ref().map(|f| f.id.clone());
            let rest = running.iter().filter(|s| s.agent == agent && first_id.as_deref() != Some(s.id.as_str())).cloned();
            let candidates: Vec<Arc<Session>> = first.into_iter().chain(rest).collect();
            if candidates.is_empty() {
                continue;
            }
            let asked_at = crate::log::now_ms();
            if !self.usage.claim_ask(&agent, asked_at, usage_gap_ms()) {
                continue;
            }
            let (usage, changes) = (self.usage.clone(), self.changes_tx.clone());
            tasks.push(rt.spawn(async move {
                let mut sent = false;
                for s in candidates {
                    let Some(answer) = s.with_process(|p| p.control(ControlRequest::Usage, &Author::porchr())) else { continue };
                    let r = wait_answer(answer, USAGE_WAIT).await;
                    let why = match &r {
                        Ok(ControlReply::Usage(Some(got))) => {
                            usage.note_asked(&agent, got, crate::log::now_ms(), asked_at, &s.id, |u| {
                                let _ = changes.send(crate::session::SessionChange::Usage(Box::new(u.clone())));
                            });
                            return;
                        }
                        // 못 하는 어댑터: 조용히 (보낸 것이 아니다)
                        Err(ControlError::Unsupported) => continue,
                        // 답은 왔는데 사용률이 없다 (모르는 모양, 구독 한도가 없는 로그인): 다른 프로세스도 같은 계정이라 묻지 않는다
                        Ok(ControlReply::Usage(None)) => {
                            if usage.first_failure(&agent) {
                                plog!("{}", t!("usage.ask_failed", agent = agent, id = s.id, error = t!("usage.ask_unknown_answer")));
                            }
                            return;
                        }
                        Err(ControlError::Refused { message, .. }) => message.clone(),
                        Err(ControlError::NoAnswer) => t!("usage.ask_no_answer").into_owned(),
                        Ok(other) => format!("{other:?}"),
                    };
                    sent = true;
                    if usage.first_failure(&agent) {
                        plog!("{}", t!("usage.ask_failed", agent = agent, id = s.id, error = why));
                    }
                }
                if !sent {
                    usage.release_ask(&agent, asked_at);
                }
            }));
        }
        tasks
    }

    /// 사용자 이름(지웠으면 그때 보이는 자동 이름)을 CLI에도 알린다 (CLI 쪽 이름도 porchr와 같게). CLI에 마지막으로 알린 이름과 같거나,
    /// 사용자가 이름을 바꾼 적이 없거나, 프로세스가 없으면 보내지 않는다 (없으면 다음에 띄운 뒤 알린다: CLI에 알린 이름을 세션에 적어 둔다)
    pub(crate) fn tell_cli_name(&self, s: &Arc<Session>, by: &Author) {
        tell(s, by);
    }

    /// 띄운 뒤 (`ensure_process`): 프로세스가 없을 때 바꾼 이름을 porchr가 알린다. 이어가기면 CLI가 이어 온 이름을 알릴 때까지
    /// ([`RESUME_NAME_WAIT`]까지) 기다린 뒤 정한다: porchr에서 바꾼 이름이 이긴다
    pub(crate) fn tell_cli_name_after_launch(&self, s: &Arc<Session>) {
        if s.resume_name_settled() {
            return finish_resume_wait(s);
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return finish_resume_wait(s) };
        let s = s.clone();
        rt.spawn(async move {
            let until = Instant::now() + RESUME_NAME_WAIT;
            while !s.resume_name_settled() && s.has_process() && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            finish_resume_wait(&s);
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use porchr_proto::rpc::code;
    use crate::adapter::{AgentAdapter, AgentProcess, AgentSink, Answer, ControlAnswer, ControlError, ControlResult, ElicitationAnswer, Pending, SpawnSpec};
    use porchr_client::paths::Paths;
    use std::sync::Mutex;

    pub(crate) type Script = Box<dyn Fn(&ControlRequest) -> ControlResult + Send + Sync>;

    /// 제어 요청에 각본대로 (조금 늦게) 답하는 claude 흉내. 받은 요청·보낸 글·띄운 실행 정보·sink를 시험이 쥔다.
    /// 읽는 쪽처럼: 띄우면 곧 지금 모드를 알리고(`initialize` 답, `report_mode`), 모드 바꾸기 답은 넘기기 전에 머리줄을 고친다.
    /// `hang`이면 답하지 않는다 (답 없는 CLI)
    pub(crate) struct Scripted {
        pub script: Mutex<Script>,
        pub delay: Mutex<Duration>,
        pub calls: Mutex<Vec<(ControlRequest, Author)>>,
        pub prompts: Mutex<Vec<String>>,
        pub specs: Mutex<Vec<SpawnSpec>>,
        pub sinks: Mutex<Vec<Arc<dyn AgentSink>>>,
        pub report_mode: std::sync::atomic::AtomicBool,
        pub hang: std::sync::atomic::AtomicBool,
        held: Mutex<Vec<tokio::sync::oneshot::Sender<ControlResult>>>,
        /// 에이전트 기록 흉내
        pub history: Mutex<FakeHistory>,
        /// 표준 입력을 닫은 수
        pub closed: std::sync::atomic::AtomicUsize,
        /// 권한 모드를 띄울 때만 정하는 에이전트처럼
        pub at_launch: std::sync::atomic::AtomicBool,
        /// bypass만 띄울 때 정하는 에이전트처럼
        pub bypass_at_launch: std::sync::atomic::AtomicBool,
        /// 도는 턴은 앞 모드로 끝까지 도는 에이전트처럼
        pub mode_after_turn: std::sync::atomic::AtomicBool,
        /// 강제로 끝낸 수
        pub killed: std::sync::atomic::AtomicUsize,
    }

    /// 시험이 정하는 에이전트 기록: 대화마다 기록이 있나(없으면 모름), 열린 곳(None이면 모름), 목록
    #[derive(Default)]
    pub(crate) struct FakeHistory {
        pub presence: std::collections::HashMap<String, crate::adapter::Presence>,
        pub open: Option<std::collections::BTreeMap<String, porchr_proto::rpc::AgentSessionOpen>>,
        pub entries: Vec<crate::adapter::HistoryEntry>,
        pub unreadable: Option<String>,
        /// `record_len`의 답 (None이면 모름)
        pub record_len: Option<u64>,
        /// `outside_turns_since`의 답 (None이면 모름)과 물은 `since`
        pub outside: Option<(bool, u64)>,
        pub outside_asked: Vec<u64>,
        /// `record_permission_mode`의 답 (None이면 모름)
        pub record_mode: Option<crate::adapter::RecordedMode>,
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
                report_mode: std::sync::atomic::AtomicBool::new(true),
                hang: Default::default(),
                held: Default::default(),
                history: Default::default(),
                closed: Default::default(),
                at_launch: Default::default(),
                bypass_at_launch: Default::default(),
                mode_after_turn: Default::default(),
                killed: Default::default(),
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
    struct Proc(Arc<Scripted>, Arc<dyn AgentSink>);

    fn mode_patch(mode: &str) -> porchr_proto::EventBody {
        porchr_proto::EventBody::SessionState(porchr_proto::SessionStatePatch { permission_mode: Some(mode.to_string()), ..Default::default() })
    }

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
        fn close_input(&self) {
            self.0.closed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // 진짜처럼 조금 뒤에 끝난다
            use std::sync::atomic::Ordering::SeqCst;
            if self.0.at_launch.load(SeqCst) || self.0.bypass_at_launch.load(SeqCst) {
                let sink = self.1.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    sink.exited(Some(0));
                });
            }
        }
        fn kill(&self) {
            self.0.killed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        fn control(&self, req: ControlRequest, by: &Author) -> ControlAnswer {
            self.0.calls.lock().unwrap().push((req.clone(), by.clone()));
            let (tx, rx) = tokio::sync::oneshot::channel();
            if self.0.hang.load(std::sync::atomic::Ordering::SeqCst) {
                self.0.held.lock().unwrap().push(tx);
                return rx;
            }
            let r = (self.0.script.lock().unwrap())(&req);
            let delay = *self.0.delay.lock().unwrap();
            let sink = self.1.clone();
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                if let Ok(ControlReply::PermissionMode(m)) = &r {
                    sink.event(mode_patch(m));
                }
                // 읽는 쪽처럼: 지금 값 답은 넘기기 전에 세션에 알린다
                if let Ok(ControlReply::Settings { model, effort }) = &r {
                    sink.settings_reported(model.as_deref(), effort.as_ref().map(|e| e.as_deref()));
                }
                let _ = tx.send(r);
            });
            rx
        }
    }

    impl AgentAdapter for ScriptedAdapter {
        fn can_fork(&self) -> bool {
            true
        }
        fn can_adopt(&self) -> bool {
            true
        }
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual", "auto", "acceptEdits", "plan", "bypassPermissions", "dontAsk"]
        }
        fn effort_levels(&self) -> &'static [&'static str] {
            &["low", "medium", "high", "xhigh", "max"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn bypass_permission_mode(&self) -> Option<String> {
            Some("bypassPermissions".into())
        }
        fn permission_mode_at_launch(&self, mode: Option<&str>) -> bool {
            use std::sync::atomic::Ordering::SeqCst;
            self.0.at_launch.load(SeqCst) || (self.0.bypass_at_launch.load(SeqCst) && mode == Some("bypassPermissions"))
        }
        fn permission_mode_after_turn(&self) -> bool {
            self.0.mode_after_turn.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> anyhow::Result<Box<dyn AgentProcess>> {
            // `initialize` 답의 지금 모드 (띄운 뒤 조금 있다가)
            if self.0.report_mode.load(std::sync::atomic::Ordering::SeqCst) {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let (sink, mode) = (sink.clone(), self.canonical_permission_mode(spec.permission_mode.as_deref().unwrap_or("default")));
                    rt.spawn(async move {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        sink.event(mode_patch(&mode));
                    });
                }
            }
            self.0.specs.lock().unwrap().push(spec);
            self.0.sinks.lock().unwrap().push(sink.clone());
            Ok(Box::new(Proc(self.0.clone(), sink)))
        }
        fn permission_mode_cycle(&self) -> &'static [&'static str] {
            &["default", "acceptEdits", "plan", "bypassPermissions", "auto"]
        }
        fn canonical_permission_mode(&self, mode: &str) -> String {
            if mode == "manual" { "default" } else { mode }.to_string()
        }
        fn launch_permission_mode(&self, mode: &str) -> String {
            if mode == "default" { "manual" } else { mode }.to_string()
        }
        fn sub_inherits_permission_mode(&self, mode: &str) -> bool {
            mode != "plan"
        }
        fn history_list(&self, _: &crate::adapter::HistoryScope) -> crate::adapter::HistoryList {
            let h = self.0.history.lock().unwrap();
            crate::adapter::HistoryList { entries: h.entries.clone(), skipped: 0, unreadable: h.unreadable.clone() }
        }
        /// id는 그대로, 아니면 이름 (대소문자·앞뒤 공백 무시)
        fn history_find(&self, _: &crate::adapter::HistoryScope, key: &str) -> crate::adapter::HistoryFind {
            use crate::adapter::HistoryFind;
            let h = self.0.history.lock().unwrap();
            if let Some(why) = &h.unreadable {
                return HistoryFind::Unreadable(why.clone());
            }
            if let Some(e) = h.entries.iter().find(|e| e.agent_session_id == key) {
                return HistoryFind::Found(e.clone());
            }
            let want = key.trim().to_lowercase();
            let hits: Vec<_> = h.entries.iter().filter(|e| e.title.as_deref().is_some_and(|t| t.trim().to_lowercase() == want)).cloned().collect();
            match hits.len() {
                0 => HistoryFind::NotFound,
                1 => HistoryFind::Found(hits.into_iter().next().unwrap()),
                _ => HistoryFind::Ambiguous(hits),
            }
        }
        fn is_agent_session_id(&self, key: &str) -> bool {
            uuid::Uuid::parse_str(key).is_ok()
        }
        fn history_presence(&self, _: &crate::adapter::HistoryScope, conversation: &str, _: &std::path::Path) -> crate::adapter::Presence {
            self.0.history.lock().unwrap().presence.get(conversation).copied().unwrap_or(crate::adapter::Presence::Unknown)
        }
        fn record_len(&self, _: &crate::adapter::HistoryScope, _: &str, _: &std::path::Path) -> Option<u64> {
            self.0.history.lock().unwrap().record_len
        }
        fn outside_turns_since(&self, _: &crate::adapter::HistoryScope, _: &str, _: &std::path::Path, since: u64) -> Option<(bool, u64)> {
            let mut h = self.0.history.lock().unwrap();
            h.outside_asked.push(since);
            h.outside
        }
        fn record_permission_mode(&self, _: &crate::adapter::HistoryScope, _: &str, _: &std::path::Path, _: u64) -> Option<crate::adapter::RecordedMode> {
            self.0.history.lock().unwrap().record_mode.clone()
        }
        fn open_sessions(&self, _: &crate::adapter::HistoryScope, only: Option<&str>) -> Option<std::collections::BTreeMap<String, porchr_proto::rpc::AgentSessionOpen>> {
            let mut open = self.0.history.lock().unwrap().open.clone()?;
            open.retain(|id, _| only.is_none_or(|o| o == id));
            Some(open)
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

    /// 턴을 열지 않고 기록만 늘린다 (셸 폴더는 기록이 늘면 다시 묻는다. 에이전트 글은 쉬는 세션에서 스스로 연 턴이 된다)
    fn grow(s: &Session) {
        AgentSink::event(s, porchr_proto::EventBody::SessionState(porchr_proto::SessionStatePatch { tools: Some(1), ..Default::default() }));
    }

    fn shown_of(r: &FileSuggestionsResult) -> Vec<(&str, Option<&str>)> {
        r.suggestions.iter().map(|s| (s.path.as_str(), s.label.as_deref())).collect()
    }

    /// bypass만 띄울 때 정하는 에이전트: 다른 모드끼리는 도는 프로세스를 바꾸고 (턴 중에도), bypass로 가거나 나올 때는 다시 띄운다
    #[tokio::test]
    async fn only_the_modes_fixed_at_launch_need_a_new_process() {
        use std::sync::atomic::Ordering::SeqCst;
        let agent = Scripted::new(|r| match r {
            ControlRequest::SetPermissionMode { mode } => Ok(ControlReply::PermissionMode(if mode == "manual" { "default".into() } else { mode.clone() })),
            _ => Err(ControlError::Unsupported),
        });
        agent.bypass_at_launch.store(true, SeqCst);
        agent.report_mode.store(true, SeqCst);
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let ui = Author::user(Some("porchr-ui".into()));
        let end = |n: usize| agent.sink(n).event(porchr_proto::EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        let asked = || agent.calls().iter().filter_map(|r| if let ControlRequest::SetPermissionMode { mode } = r { Some(mode.clone()) } else { None }).collect::<Vec<_>>();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("bypassPermissions".into())).unwrap();
        // 띄운 뒤 바꾸면 이미 bypass로 떠 있다: 떠 있지 않으면 세션에 정하기만 한다
        assert_eq!(hub.permission_mode_set(&s, Some("manual".into()), &ui).await.unwrap().mode, "default");
        assert!(agent.specs.lock().unwrap().is_empty() && s.permission_mode().0.as_deref() == Some("manual"));
        hub.prompt_after_spec(&s, "하나".into(), &[], &ui).await.unwrap();
        assert_eq!(hub.permission_mode_set(&s, Some("auto".into()), &ui).await.unwrap().mode, "auto", "턴 중에도 도는 프로세스를 바꾼다");
        let busy = hub.permission_mode_set(&s, Some("bypassPermissions".into()), &ui).await.unwrap_err();
        assert_eq!((busy.code, asked(), agent.closed.load(SeqCst)), (porchr_proto::rpc::code::SESSION_BUSY, vec!["auto".to_string()], 0), "bypass는 보내지 않는다");
        agent.mode_after_turn.store(true, SeqCst);
        let late = hub.permission_mode_set(&s, Some("manual".into()), &ui).await.unwrap_err();
        assert_eq!((late.code, asked().len()), (porchr_proto::rpc::code::SESSION_BUSY, 1), "도는 턴이 앞 모드로 끝나는 에이전트면 턴 중에는 거절한다");
        end(0);
        assert_eq!(hub.permission_mode_set(&s, None, &ui).await.unwrap().mode, "default", "차례는 도는 프로세스에서, bypass는 건너뛴다");
        assert_eq!(hub.permission_mode_set(&s, Some("bypassPermissions".into()), &ui).await.unwrap().mode, "bypassPermissions");
        assert_eq!(agent.closed.load(SeqCst), 1, "다시 띄운다");
        hub.prompt_after_spec(&s, "둘".into(), &[], &ui).await.unwrap();
        end(1);
        // bypass로 뜬 프로세스에 바꾸기를 보내면 받아들였다고 답하고도 묻지 않는다: 다시 띄운다
        assert_eq!(hub.permission_mode_set(&s, None, &ui).await.unwrap().mode, "auto", "bypass의 다음");
        hub.prompt_after_spec(&s, "셋".into(), &[], &ui).await.unwrap();
        let modes: Vec<_> = agent.specs.lock().unwrap().iter().map(|x| x.permission_mode.clone().unwrap()).collect();
        assert_eq!((modes, asked()), (vec!["manual".into(), "bypassPermissions".into(), "auto".to_string()], vec!["auto".into(), "default".to_string()]));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// 띄울 때만 권한 모드를 정하는 에이전트: 바꾸기를 CLI에 보내지 않고 프로세스를 닫는다. 바로 보낸 질문은 앞 모드의 프로세스에 가지 않고 끝나길
    /// 기다렸다가 고른 모드로 띄운 새 프로세스에 간다. 턴이 돌면 거절하고 아무것도 바꾸지 않는다
    #[tokio::test]
    async fn a_mode_set_at_launch_closes_the_process_and_the_next_prompt_uses_it() {
        use std::sync::atomic::Ordering::SeqCst;
        let agent = Scripted::new(|_| Err(ControlError::Unsupported));
        agent.at_launch.store(true, SeqCst);
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let ui = Author::user(Some("porchr-ui".into()));
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        // 떠 있지 않으면 세션에만 적는다 (띄우지 않는다)
        assert_eq!(hub.permission_mode_set(&s, Some("plan".into()), &ui).await.unwrap().mode, "plan");
        assert!(agent.specs.lock().unwrap().is_empty() && s.permission_mode().0.as_deref() == Some("plan"));
        hub.prompt_after_spec(&s, "하나".into(), &[], &ui).await.unwrap();
        let busy = hub.permission_mode_set(&s, Some("auto".into()), &ui).await.unwrap_err();
        assert_eq!((busy.code, s.permission_mode().0.as_deref(), agent.closed.load(SeqCst)), (porchr_proto::rpc::code::SESSION_BUSY, Some("plan"), 0));
        agent.sink(0).event(porchr_proto::EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        let t0 = Instant::now();
        let (mode, sent) = tokio::join!(hub.permission_mode_set(&s, None, &ui), hub.prompt_after_spec(&s, "둘".into(), &[], &ui));
        assert!(t0.elapsed() < Duration::from_secs(3), "질문이 띄운 새 프로세스가 끝나길 기다리지 않는다: {:?}", t0.elapsed());
        assert_eq!((mode.unwrap().mode.as_str(), sent.is_ok()), ("auto", true), "차례의 다음 (bypass는 건너뛴다)");
        let modes: Vec<_> = agent.specs.lock().unwrap().iter().map(|x| (x.permission_mode.clone().unwrap(), x.resume)).collect();
        assert_eq!(modes, [("plan".to_string(), false), ("auto".to_string(), true)]);
        assert_eq!((agent.closed.load(SeqCst), agent.calls().len()), (1, 0), "한 번 닫고, 바꾸기는 보내지 않는다");
        let meta = crate::store::read_meta(s.dir()).unwrap();
        assert_eq!((meta.permission_mode.as_deref(), meta.agent_permission_mode.as_deref()), (Some("plan"), Some("auto")), "정한 모드는 그대로: 흐름의 다음 단계가 잇지 않는다");
        // 닫는 동안 온 다른 세션의 글도 잃거나 남지 않고 고른 모드의 새 프로세스에 간다
        agent.sink(1).event(porchr_proto::EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        let other = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let send = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            hub.message_send(&s, "닫는 동안 온 글".into(), Some(&other), &ui).unwrap()
        };
        let (mode, sent) = tokio::join!(hub.permission_mode_set(&s, Some("plan".into()), &ui), send);
        assert_eq!((mode.is_ok(), sent.status), (true, porchr_proto::rpc::MessageStatus::Queued));
        let specs: Vec<_> = agent.specs.lock().unwrap().iter().map(|x| x.permission_mode.clone().unwrap()).collect();
        assert_eq!((specs.last().map(String::as_str), specs.len()), (Some("plan"), 3));
        assert!(agent.prompts.lock().unwrap().last().unwrap().contains("닫는 동안 온 글") && s.info().queued_messages == 0);
        // 뒤에서 도는 일이 있으면 바꾸지 않는다 (다시 띄우면 끊긴다)
        agent.sink(2).event(porchr_proto::EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        let task = porchr_proto::BackgroundTask { task_id: "b1".into(), task_type: "bash".into(), description: None, subagent_type: None, parent_task_id: None, tool_call_id: None, progress: None };
        let tasks = |list| porchr_proto::EventBody::SessionState(porchr_proto::SessionStatePatch { background_tasks: Some(list), ..Default::default() });
        agent.sink(2).event(tasks(vec![task]));
        assert_eq!(hub.permission_mode_set(&s, Some("auto".into()), &ui).await.unwrap_err().code, porchr_proto::rpc::code::SESSION_BUSY);
        assert_eq!((s.permission_mode().0.as_deref(), agent.closed.load(SeqCst)), (Some("plan"), 2));
        agent.sink(2).event(tasks(vec![]));
        assert_eq!(hub.permission_mode_set(&s, Some("auto".into()), &ui).await.unwrap().mode, "auto");
        assert_eq!(agent.killed.load(SeqCst), 0, "스스로 끝난 프로세스도, 그 뒤에 뜬 프로세스도 강제로 끝내지 않는다");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 후보는 늘 코어가 세션 폴더를 기준으로 만든다 (CLI의 후보는 쓰지 않는다). 넣을 글은 CLI가 `@경로`를 푸는 폴더(셸의 지금 폴더)에 맞춘다:
    /// 프로세스가 없으면 세션 폴더(다음에 거기서 띄운다)라 상대 경로, CLI가 세션 폴더라고 답하면 상대, 다른 폴더·모르면 절대 경로.
    /// 셸 폴더는 CLI에 빈 글로 묻고(빈 글이면 Claude Code는 그 폴더를 읽기만 한다), 기록이 그대로인 동안은 다시 묻지 않는다
    #[tokio::test]
    async fn suggestions_come_from_the_session_folder_and_fit_the_agent_shell() {
        let shell = Arc::new(Mutex::new(None::<String>));
        let sh = shell.clone();
        let agent = Scripted::new(move |_| Ok(ControlReply::FileSuggestions { paths: vec!["cli/후보.rs".into()], cwd: sh.lock().unwrap().clone() }));
        let (hub, root) = hub_with(&agent);
        let work = root.join("work");
        std::fs::create_dir_all(root.join("other/inner")).unwrap();
        let s = hub.create("claude", work.to_str().unwrap(), Some("manual".into())).unwrap();
        let wd = s.cwd.display().to_string();
        let ui = Author::user(Some("porchr-ui".into()));
        // 프로세스가 없다: 묻지 않고 띄우지 않는다, 기준은 세션 폴더
        let r = hub.file_suggestions(&s, "", &ui).await;
        assert_eq!((shown_of(&r), r.source, r.cwd.as_deref()), (vec![("README.md", None), ("src/", None)], FileSuggestionSource::Folder, Some(wd.as_str())));
        assert_eq!(shown_of(&hub.file_suggestions(&s, "./MAIN", &ui).await), vec![("src/main.rs", None)], "앞 ./는 뗀다");
        assert!(agent.specs.lock().unwrap().is_empty() && agent.calls().is_empty(), "프로세스가 없으면 묻지도 띄우지도 않는다");

        // 턴이 도는 동안은 셸이 보낼 때까지 옮겨 갈 수 있어 절대 경로, 셸 폴더도 묻지 않는다
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        *shell.lock().unwrap() = Some(wd.clone());
        let abs = format!("{wd}/src/main.rs");
        let r = hub.file_suggestions(&s, "main", &ui).await;
        assert_eq!((shown_of(&r), r.source, r.cwd.as_deref()), (vec![(abs.as_str(), Some("src/main.rs"))], FileSuggestionSource::Folder, None));
        assert!(agent.calls().is_empty(), "턴이 도는 동안은 묻지 않는다");
        // 쉬면: 셸이 세션 폴더에 있어 상대 경로, CLI의 후보가 아니라 폴더 후보. CLI에는 빈 글로 묻는다 (사용자가 친 것)
        AgentSink::event(&*s, porchr_proto::EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        // 띄운 뒤 알리는 것(지금 모드)이 기록에 든 뒤에 (기록이 늘면 셸 폴더를 다시 묻는다)
        for _ in 0..300 {
            if s.read_after(0).unwrap().iter().any(|e| matches!(&e.body, porchr_proto::EventBody::SessionState(p) if p.permission_mode.is_some())) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let r = hub.file_suggestions(&s, "main", &ui).await;
        assert_eq!((shown_of(&r), r.cwd.as_deref()), (vec![("src/main.rs", None)], Some(wd.as_str())));
        assert_eq!(agent.calls.lock().unwrap().clone(), vec![(ControlRequest::FileSuggestions { query: String::new() }, ui.clone())]);
        let n = agent.calls().len();
        hub.file_suggestions(&s, "read", &ui).await;
        assert_eq!(agent.calls().len(), n, "기록이 그대로면 셸 폴더를 다시 묻지 않는다");

        // 셸이 다른 폴더로 갔다 (기록이 늘었다): 세션 폴더 안 후보도 절대 경로로 넣고, 보일 글은 세션 폴더 기준 그대로
        *shell.lock().unwrap() = Some("/w/sub".into());
        grow(&s); // cd 했다
        let r = hub.file_suggestions(&s, "main", &ui).await;
        assert_eq!((shown_of(&r), r.cwd.as_deref()), (vec![(abs.as_str(), Some("src/main.rs"))], Some("/w/sub")));
        assert_eq!(agent.calls().len(), n + 1);
        // 밖의 후보는 셸 폴더를 묻지 않는다 (늘 절대 경로)
        grow(&s); // 기록이 늘었다
        let r = hub.file_suggestions(&s, "../", &ui).await;
        assert_eq!((agent.calls().len(), r.cwd.as_deref()), (n + 1, None), "모르는 셸 폴더는 없다");
        let r = hub.file_suggestions(&s, "", &ui).await;
        let src = format!("{wd}/src/");
        assert_eq!(shown_of(&r)[1], (src.as_str(), Some("src/")), "폴더도 끝 /");

        // 밖: ../는 세션 폴더 기준 한 단계, 넣을 글은 늘 절대 경로
        let up = crate::files::normalize(&s.cwd.join(".."));
        let other = format!("{}/other/", up.display());
        let r = hub.file_suggestions(&s, "../oth", &ui).await;
        assert_eq!(shown_of(&r), vec![(other.as_str(), Some("../other/"))]);
        *shell.lock().unwrap() = Some(wd.clone());
        grow(&s); // 돌아왔다
        let inner = format!("{}/other/inner/", up.display());
        assert_eq!(shown_of(&hub.file_suggestions(&s, "../other/", &ui).await), vec![(inner.as_str(), Some("../other/inner/"))], "셸이 세션 폴더여도 밖은 절대 경로");
        assert_eq!(shown_of(&hub.file_suggestions(&s, &other, &ui).await), vec![(inner.as_str(), None)], "/로 물으면 보일 글이 넣을 글과 같다");

        // CLI가 답하지 못하거나 폴더를 싣지 않으면 모른다: 절대 경로, cwd 없음. 모르는 동안은 매번 묻는다
        *shell.lock().unwrap() = None;
        grow(&s); // 또
        let r = hub.file_suggestions(&s, "main", &ui).await;
        assert_eq!((shown_of(&r), r.cwd.as_deref()), (vec![(abs.as_str(), Some("src/main.rs"))], None));
        let n = agent.calls().len();
        agent.set_script(|_| Err(ControlError::Unsupported));
        let r = hub.file_suggestions(&s, "main", &ui).await;
        assert_eq!((shown_of(&r), r.cwd.as_deref()), (vec![(abs.as_str(), Some("src/main.rs"))], None));
        assert_eq!(agent.calls().len(), n + 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Claude Code처럼 모드를 바꾸는 각본: bypass는 거절(그렇게 띄우지 않았다), `manual`은 `default`로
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

    /// porchr#14: 구독할 때·`usage.get` 때 떠 있는 CLI 하나에 묻는다. 구독한 세션에 프로세스가 없으면 다른 세션의 것, 하나도
    /// 없으면 묻지 않고 띄우지도 않는다. 간격 안에는 한 번. 답은 앞 값과 합쳐 바뀌었으면 `usage.changed` (출처 get_usage, 답한 세션).
    /// 모르는 모양이면 값을 바꾸지 않는다
    #[tokio::test]
    async fn usage_is_refreshed_from_a_running_cli_without_launching_one() {
        use porchr_proto::{RateLimit, RateWindow};
        let five = |u: f64| RateLimit {
            five_hour: Some(u),
            windows: vec![RateWindow { name: "five_hour".into(), utilization: Some(u), resets_at: Some(1794733800), status: None }],
            ..Default::default()
        };
        let agent = Scripted::new(move |req| match req {
            ControlRequest::Usage => Ok(ControlReply::Usage(Some(five(0.45)))),
            _ => Err(ControlError::Unsupported),
        });
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let cwd = root.join("work");
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        let asks = || agent.calls().iter().filter(|c| **c == ControlRequest::Usage).count();
        hub.refresh_usage(Some(&a));
        hub.refresh_usage(None);
        assert_eq!(asks(), 0, "떠 있는 CLI가 없으면 묻지 않는다");
        assert!(agent.specs.lock().unwrap().is_empty(), "사용률만 위해 띄우지 않는다");
        // A만 떠 있다: B를 구독해도 A의 CLI에 묻는다
        hub.prompt(&a, "질문".into(), &Author::user(None)).unwrap();
        hub.refresh_usage(Some(&b));
        let changed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(crate::session::SessionChange::Usage(u)) = changes.recv().await {
                    return *u;
                }
            }
        })
        .await
        .expect("usage.changed");
        assert_eq!((changed.session_id.as_str(), changed.source, changed.rate_limit.five_hour), (a.id.as_str(), porchr_proto::rpc::UsageSource::GetUsage, Some(0.45)));
        assert_eq!(hub.usage().agents, [changed]);
        assert_eq!(agent.calls.lock().unwrap().iter().filter(|(c, _)| *c == ControlRequest::Usage).map(|(_, by)| by.clone()).collect::<Vec<_>>(), [Author::porchr()], "porchr가 물었다");
        // 간격 안에는 다시 묻지 않는다 (구독이든 usage.get이든)
        hub.refresh_usage(Some(&a));
        hub.refresh_usage(Some(&b));
        hub.refresh_usage(None);
        assert_eq!(asks(), 1);
        std::fs::remove_dir_all(root).unwrap();

        // 모르는 모양: 값을 바꾸지 않는다 (알려 온 값 그대로). 같은 계정이라 떠 있는 다른 claude에는 묻지 않는다
        let agent = Scripted::new(|req| match req {
            ControlRequest::Usage => Ok(ControlReply::Usage(None)),
            _ => Err(ControlError::Unsupported),
        });
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let a = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let other = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&a, "질문".into(), &Author::user(None)).unwrap();
        hub.prompt(&other, "질문".into(), &Author::user(None)).unwrap();
        for t in hub.refresh_usage(None) {
            t.await.unwrap();
        }
        assert_eq!(agent.calls().iter().filter(|c| **c == ControlRequest::Usage).count(), 1, "usage.get이면 떠 있는 에이전트마다");
        assert!(hub.usage().agents.is_empty());
        std::fs::remove_dir_all(root).unwrap();

        // 구독한 세션의 CLI가 거절하면 떠 있는 다른 세션의 CLI에 (옛 판과 새 판 claude가 섞여 떠 있을 때)
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let k = n.clone();
        let agent = Scripted::new(move |req| match req {
            ControlRequest::Usage if k.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 => {
                Err(ControlError::Refused { message: "Unsupported control request subtype: get_usage".into(), code: None })
            }
            ControlRequest::Usage => Ok(ControlReply::Usage(Some(five(0.5)))),
            _ => Err(ControlError::Unsupported),
        });
        let (hub, root) = hub_with(&agent);
        std::fs::write(&hub.paths.config, "[claude]\nsession_title = false\n").unwrap();
        let a = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let c = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&a, "질문".into(), &Author::user(None)).unwrap();
        hub.prompt(&c, "질문".into(), &Author::user(None)).unwrap();
        for t in hub.refresh_usage(Some(&a)) {
            t.await.unwrap();
        }
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 2, "거절 뒤 다음 것에");
        assert_eq!(hub.usage().agents.iter().map(|u| (u.session_id.clone(), u.rate_limit.five_hour)).collect::<Vec<_>>(), [(c.id.clone(), Some(0.5))]);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 차례: 띄운 모드(manual = default)의 다음부터, CLI가 거절한 것은 건너뛰고 `skipped`에. bypass는 차례에 없다 (이름을 골라 바꿀 때만).
    /// 정한 모드는 그것만 (거절이면 AGENT_REFUSED), 다 거절이면 AGENT_REFUSED (모드마다 글), 답이 없으면 AGENT_NO_ANSWER. 프로세스가 없으면
    /// 띄운 뒤 바꾸고, 사용자가 누른 것이다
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
        assert_eq!(next().await.unwrap(), PermissionModeSetResult { mode: "auto".into(), skipped: vec![] }, "plan 다음 bypass는 건너뛴다 (보내지 않는다)");
        assert_eq!(next().await.unwrap().mode, "default", "auto 다음은 처음으로");
        assert_eq!(modes_sent(&agent), ["acceptEdits", "plan", "auto", "default"]);
        assert!(agent.calls.lock().unwrap().iter().all(|(_, by)| *by == ui), "사용자가 누른 것");

        let e = hub.permission_mode_set(&s, Some("bypassPermissions".into()), &ui).await.unwrap_err();
        assert_eq!(e.code, code::AGENT_REFUSED, "이름을 골라 바꾸면 보낸다 (이 각본은 거절)");
        assert!(e.message().ends_with("Cannot set permission mode to bypassPermissions"), "{}", e.message());
        assert_eq!(hub.permission_mode_set(&s, Some("manual".into()), &ui).await.unwrap().mode, "default", "CLI가 답한 이름");
        // CLI가 스스로 바꾼 모드(계획 승인 뒤 등)에서 다음으로
        s.emit(mode_patch("plan"));
        assert_eq!(next().await.unwrap().mode, "auto");
        // 다 거절 (지금 auto: bypass를 뺀 나머지 셋을 차례로 보고)
        agent.set_script(|_| Err(ControlError::Refused { message: "no".into(), code: None }));
        let e = next().await.unwrap_err();
        assert_eq!(e.code, code::AGENT_REFUSED);
        assert!(e.message().ends_with("default: no; acceptEdits: no; plan: no"), "모드마다 글: {}", e.message());
        agent.set_script(|_| Err(ControlError::NoAnswer));
        assert_eq!(next().await.unwrap_err().code, code::AGENT_NO_ANSWER);
        agent.set_script(|_| Err(ControlError::Unsupported));
        assert_eq!(next().await.unwrap_err().code, code::AGENT_UNSUPPORTED);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 정한 모드가 bypass인 세션은 다음 권한 모드 차례에 bypass를 남긴다 (그 세션은 사용자가 bypass로 정했다)
    #[tokio::test]
    async fn a_session_decided_as_bypass_keeps_bypass_in_the_cycle() {
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("bypassPermissions".into())).unwrap();
        let ui = Author::user(None);
        hub.permission_mode_set(&s, Some("plan".into()), &ui).await.unwrap();
        let r = hub.permission_mode_set(&s, None, &ui).await.unwrap();
        assert_eq!((r.mode.as_str(), r.skipped.iter().map(|x| x.mode.as_str()).collect::<Vec<_>>()), ("auto", vec!["bypassPermissions"]), "plan 다음 bypass를 보낸다 (이 각본은 거절)");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 빨리 여러 번 눌러도 (CLI의 답이 늦어도) 한 칸씩. 지금 모드는 읽는 쪽만 고친다 (바꾸기 답을 넘기기 전에 머리줄을 고친다).
    /// 그 사이 CLI가 스스로 알린 모드(계획 승인 뒤 `status`)는 덮지 않는다
    #[tokio::test]
    async fn quick_presses_go_one_step_each_and_the_cli_status_is_not_overwritten() {
        let agent = Scripted::new(mode_script(true));
        *agent.delay.lock().unwrap() = Duration::from_millis(40);
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("acceptEdits".into())).unwrap();
        let ui = Author::user(None);
        let (a, b, c) = tokio::join!(hub.permission_mode_set(&s, None, &ui), hub.permission_mode_set(&s, None, &ui), hub.permission_mode_set(&s, None, &ui));
        let mut got: Vec<String> = [a, b, c].into_iter().map(|r| r.unwrap().mode).collect();
        got.sort();
        // acceptEdits → plan → (bypass는 차례에 없고 auto 거절) default → acceptEdits
        assert_eq!(got, ["acceptEdits", "default", "plan"]);
        assert_eq!(modes_sent(&agent), ["plan", "auto", "default", "acceptEdits"], "앞 것이 끝난 뒤에 다음을 본다");
        assert_eq!(agent.specs.lock().unwrap().len(), 1, "한 번만 띄운다");
        assert_eq!(s.cli_mode().as_deref(), Some("acceptEdits"));
        // 답 뒤에 CLI가 스스로 default로 (계획 승인 등): 다음은 그 다음 칸
        s.emit(mode_patch("default"));
        assert_eq!(hub.permission_mode_set(&s, None, &ui).await.unwrap().mode, "acceptEdits");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 띄운 직후에는 CLI가 지금 모드를 알릴 때까지(`initialize` 답) 기다린다. 알리지 않으면 띄울 때 넘긴 모드로 본다
    #[tokio::test(start_paused = true)]
    async fn a_fresh_process_waits_for_the_cli_to_tell_its_mode() {
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("plan".into())).unwrap();
        let ui = Author::user(None);
        // CLI는 settings.json의 acceptEdits로 이어 왔다고 알린다 (넘긴 plan이 아니라 알린 것을 믿는다)
        agent.report_mode.store(false, std::sync::atomic::Ordering::SeqCst);
        let sink_later = {
            let agent = agent.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                agent.sink(0).event(mode_patch("acceptEdits"));
            })
        };
        assert_eq!(hub.permission_mode_set(&s, None, &ui).await.unwrap().mode, "plan", "알린 acceptEdits의 다음");
        sink_later.await.unwrap();
        // 알리지 않는 CLI: 3초 기다린 뒤 띄울 때 넘긴 모드로
        s.exited(Some(0));
        let t = Instant::now();
        assert_eq!(hub.permission_mode_set(&s, None, &ui).await.unwrap().mode, "auto", "넘긴 plan의 다음 (bypass는 건너뛴다)");
        assert!(t.elapsed() >= MODE_KNOWN_WAIT, "{:?}", t.elapsed());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 기한은 누른 때부터. 답 없는 CLI에 세 번 눌러도 모두 15초 안에 답 없음으로 끝난다 (줄 서 기다린 것까지 넣어)
    #[tokio::test(start_paused = true)]
    async fn queued_presses_to_a_silent_cli_all_end_within_the_deadline() {
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "띄우기".into(), &ui).unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        agent.hang.store(true, std::sync::atomic::Ordering::SeqCst);
        let t = Instant::now();
        let press = || async { (hub.permission_mode_set(&s, None, &ui).await.map(|r| r.mode).map_err(|e| e.code), t.elapsed()) };
        let (a, b, c) = tokio::join!(press(), press(), press());
        for (r, took) in [a, b, c] {
            assert_eq!(r, Err(code::AGENT_NO_ANSWER));
            assert!(took <= MODE_WAIT + Duration::from_millis(100), "누른 때부터 15초: {took:?}");
        }
        assert_eq!(modes_sent(&agent), ["acceptEdits"], "앞 것을 기다리던 것은 보내지 않았다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 실제 claude로 조사한 것: Claude Code는 첫 턴이 돌 때 대화 기록을 쓴다. 띄우기만 하고 질문 없이 끝난 프로세스 뒤에는 이어가지 않고 새로 연다.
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

    /// 이어가기로 다시 띄우면 세션 안에서 바꾼 모드(CLI가 마지막으로 알린 것, 세션 메타라 코어가 다시 떠도)를 넘긴다 (출처 `agent`,
    /// CLI가 알린 `default`는 띄울 이름 `manual`로). 질문 없이 끝난 프로세스 뒤(새 대화)와 정한 모드로 되돌린 뒤에는 정한 모드와 그 출처로
    #[tokio::test]
    async fn a_resumed_process_keeps_the_mode_changed_in_the_session() {
        use porchr_proto::ValueOrigin::{Agent, Session as Opt};
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let cwd = root.join("work");
        let ui = Author::user(None);
        let last = || agent.specs.lock().unwrap().last().map(|x| (x.resume, x.permission_mode.clone(), x.permission_origin)).unwrap();
        let s = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.permission_mode_set(&s, Some("plan".into()), &ui).await.unwrap();
        s.exited(Some(0));
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        assert_eq!(last(), (false, Some("manual".into()), Some(Opt)), "질문 없이 끝난 프로세스 뒤는 새 대화: 정한 모드");
        hub.permission_mode_set(&s, Some("acceptEdits".into()), &ui).await.unwrap();
        assert_eq!(crate::store::read_meta(s.dir()).unwrap().agent_permission_mode.as_deref(), Some("acceptEdits"), "세션 메타에 남는다");
        s.exited(Some(0));
        hub.prompt(&s, "둘째".into(), &ui).unwrap();
        assert_eq!(last(), (true, Some("acceptEdits".into()), Some(Agent)), "바꾼 모드를 잇는다");
        hub.permission_mode_set(&s, Some("default".into()), &ui).await.unwrap();
        s.exited(Some(0));
        hub.prompt(&s, "셋째".into(), &ui).unwrap();
        assert_eq!(last(), (true, Some("manual".into()), Some(Opt)), "정한 모드(manual = default)로 되돌렸다: 그 출처로");

        let t = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&t, "질문".into(), &ui).unwrap();
        hub.permission_mode_set(&t, Some("default".into()), &ui).await.unwrap();
        t.exited(Some(0));
        hub.prompt(&t, "다음".into(), &ui).unwrap();
        assert_eq!(last(), (true, Some("manual".into()), Some(Agent)), "CLI의 default는 띄울 이름 manual로");
        // 띄우는 인자가 받지 않는 모드(CLI가 모르는 새 모드를 알렸다)면 정한 모드로
        agent.sinks.lock().unwrap().last().unwrap().event(mode_patch("someNewMode"));
        assert_eq!(t.agent_permission_mode().as_deref(), Some("someNewMode"));
        t.exited(Some(0));
        hub.prompt(&t, "또".into(), &ui).unwrap();
        assert_eq!(last(), (true, Some("auto".into()), Some(Opt)), "받지 않는 이름은 넘기지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// bypass로 정한 세션도 바꾼 모드로 이어 간다 (bypass를 다시 고르는 길은 Claude 어댑터가 늘 연다: `--allow-dangerously-skip-permissions`)
    #[tokio::test]
    async fn a_bypass_session_resumes_in_the_changed_mode() {
        use porchr_proto::ValueOrigin::{Agent, Session as Opt};
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let ui = Author::user(None);
        let last = || agent.specs.lock().unwrap().last().map(|x| (x.permission_mode.clone(), x.permission_origin)).unwrap();
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("bypassPermissions".into())).unwrap();
        hub.prompt(&s, "질문".into(), &ui).unwrap();
        assert_eq!(last(), (Some("bypassPermissions".into()), Some(Opt)), "정한 모드로");
        hub.permission_mode_set(&s, Some("default".into()), &ui).await.unwrap();
        s.exited(Some(0));
        hub.prompt(&s, "다음".into(), &ui).unwrap();
        assert_eq!(last(), (Some("manual".into()), Some(Agent)), "세션 안에서 바꾼 모드로 이어 간다 (bypass를 다시 고르는 길은 어댑터가 늘 연다)");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// sub는 부모가 지금 도는(이어가면 뜰) 모드를 이어받는다 (출처 agent). 부모가 계획 모드면 부모에게 정한 모드, 바꾼 적이
    /// 없으면 정한 모드와 그 출처. 다른 모드를 주면 거절은 그대로 (견주는 것은 이어받을 모드). 질문 전의 부모도 claude가 떠 있으면 그 지금 모드
    #[tokio::test]
    async fn a_sub_inherits_the_parents_current_mode() {
        use porchr_proto::ValueOrigin::{Agent, Session as Opt};
        let agent = Scripted::new(mode_script(false));
        let (hub, root) = hub_with(&agent);
        let cwd = root.join("work");
        let ui = Author::user(None);
        let p = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        let sub = |mode: Option<&str>| hub.create_in("claude", cwd.to_str().unwrap(), mode.map(String::from), Some(&p.id));
        assert_eq!(sub(None).unwrap().permission_mode(), (Some("auto".into()), Some(Opt)), "바꾼 적이 없으면 정한 모드");
        hub.prompt(&p, "질문".into(), &ui).unwrap();
        hub.permission_mode_set(&p, Some("acceptEdits".into()), &ui).await.unwrap();
        assert_eq!(sub(None).unwrap().permission_mode(), (Some("acceptEdits".into()), Some(Agent)), "부모가 바꾼 모드");
        assert_eq!(sub(Some("auto")).err().map(|e| e.code), Some(code::BAD_PERMISSION_MODE), "다른 모드는 거절");
        assert!(sub(Some("acceptEdits")).is_ok(), "이어받을 모드와 같으면 된다");
        hub.permission_mode_set(&p, Some("plan".into()), &ui).await.unwrap();
        assert_eq!(sub(None).unwrap().permission_mode(), (Some("auto".into()), Some(Opt)), "계획 모드는 이어받지 않는다: 정한 모드");
        hub.permission_mode_set(&p, Some("default".into()), &ui).await.unwrap();
        assert_eq!(sub(None).unwrap().permission_mode(), (Some("manual".into()), Some(Agent)), "CLI의 default는 manual로");

        // 질문을 보내기 전의 main: claude가 떠 있으면 CLI가 알린 지금 모드, 떠 있지 않으면(다시 띄우면 새 대화) 정한 모드
        let fresh = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        let sub_of = |mode: Option<&str>| hub.create_in("claude", cwd.to_str().unwrap(), mode.map(String::from), Some(&fresh.id));
        hub.permission_mode_set(&fresh, Some("acceptEdits".into()), &ui).await.unwrap();
        assert!(!fresh.started() && fresh.has_process(), "질문 없이 띄웠다");
        assert_eq!(sub_of(None).unwrap().permission_mode(), (Some("acceptEdits".into()), Some(Agent)), "떠 있는 부모 claude의 지금 모드 (질문 전이어도)");
        assert!(sub_of(Some("acceptEdits")).is_ok() && sub_of(Some("auto")).is_err(), "견주는 것은 이어받을 모드");
        hub.permission_mode_set(&fresh, Some("plan".into()), &ui).await.unwrap();
        assert_eq!(sub_of(None).unwrap().permission_mode(), (Some("auto".into()), Some(Opt)), "계획 모드는 이어받지 않는다");
        hub.permission_mode_set(&fresh, Some("acceptEdits".into()), &ui).await.unwrap();
        fresh.exited(Some(0));
        assert_eq!(sub_of(None).unwrap().permission_mode(), (Some("auto".into()), Some(Opt)), "떠 있지 않은 질문 전 부모: 정한 모드 (다시 띄우면 정한 모드로 뜬다)");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Claude Code처럼 제목·이름에 답하는 각본 (제목은 `T: <글>`)
    fn name_script(req: &ControlRequest) -> ControlResult {
        match req {
            ControlRequest::GenerateTitle { description } => Ok(ControlReply::Title(Some(format!("T: {description}")))),
            ControlRequest::RenameSession { .. } => Ok(ControlReply::Renamed),
            ControlRequest::SetPermissionMode { mode } => Ok(ControlReply::PermissionMode(mode.clone())),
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

    fn agent_title(s: &Session) -> Option<String> {
        crate::store::read_meta(s.dir()).unwrap().agent_title
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    /// 세션 이름 = CLI 제목: 첫 질문을 보내면 턴 끝을 기다리지 않고 곧 묻는다 (porchr가 스스로, 글 그대로). 답을 받기 전에는
    /// 이름이 없다 (첫 질문은 이름이 되지 않는다). 받은 제목은 자동 이름(출처 agent)이고 session_renamed. 설정으로 끄면 묻지 않고 이름도 없다
    /// (고치면 다음 질문부터), 설정 파일을 읽지 못해도 묻지 않는다
    #[tokio::test]
    async fn the_first_prompt_asks_the_cli_for_a_title_once() {
        let agent = Scripted::new(name_script);
        *agent.delay.lock().unwrap() = Duration::from_millis(30);
        let (hub, root) = hub_with(&agent);
        let cwd = root.join("work");
        let s = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "로그인이 5분 뒤 풀린다".into(), &ui).unwrap();
        assert_eq!(titles(&agent), [("로그인이 5분 뒤 풀린다".to_string(), Author::porchr())], "질문을 보내자마자 (턴이 도는 동안)");
        assert_eq!(s.info().title, None, "답 전에는 이름이 없다: 첫 질문은 이름이 되지 않는다");
        settle().await;
        assert!(s.state().in_turn(), "턴 끝을 기다리지 않았다");
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("T: 로그인이 5분 뒤 풀린다"), Some(porchr_proto::TitleSource::Agent)));
        let renamed: Vec<porchr_proto::SessionRenamed> =
            s.read_after(0).unwrap().into_iter().filter_map(|e| if let porchr_proto::EventBody::SessionRenamed(r) = e.body { Some(r) } else { None }).collect();
        assert_eq!(renamed.len(), 1);
        assert_eq!((renamed[0].source, renamed[0].previous.as_deref()), (porchr_proto::TitleSource::Agent, None));
        turn_end(&agent.sink(0));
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
        assert_eq!(off.info().title, None, "이름 없음 (화면은 세션 id)");
        // 설정 파일을 읽지 못하면 묻지 않는다 (새 세션은 만들 수 없어서 미리 만들어 둔 세션)
        std::fs::write(&hub.paths.config, "").unwrap();
        let broken = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        std::fs::write(&hub.paths.config, "[claude]\nsession_titel = true\n").unwrap();
        hub.prompt(&broken, "설정이 깨졌다".into(), &ui).unwrap();
        turn_end(&agent.sink(2));
        settle().await;
        assert_eq!((titles(&agent).len(), broken.info().title), (1, None), "읽지 못하면 끔");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 답을 받지 못하면 그 턴 끝(턴이 끝날 때까지 답하지 않는 CLI 판)과 다음 질문을 보낼 때 첫 질문의 글로 다시 (첫 턴이 한도·오류로
    /// 끝났어도 같다), 물은 것은 답을 받았을 때 적는다. 그동안 이름은 없다. 묻는 중이거나 받은 뒤에는 턴 끝에 다시 묻지 않는다
    #[tokio::test]
    async fn a_missing_answer_asks_again_at_the_next_prompt() {
        let agent = Scripted::new(|req| match req {
            ControlRequest::GenerateTitle { .. } => Err(ControlError::NoAnswer),
            r => name_script(r),
        });
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        settle().await;
        assert_eq!(titles(&agent).iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["첫 질문"]);
        assert_eq!((s.info().title, crate::store::read_meta(s.dir()).unwrap().title_asked), (None, Some(false)), "답을 받지 못했다: 적지 않고 이름도 없다");
        agent.sink(0).event(porchr_proto::EventBody::TurnEnded(porchr_proto::TurnEnded::new("rate_limit", true)));
        settle().await;
        assert_eq!(titles(&agent).len(), 2, "그 턴 끝에 다시 (한도로 끝난 턴이어도)");
        agent.set_script(name_script);
        hub.prompt(&s, "이어서".into(), &ui).unwrap();
        settle().await;
        assert_eq!(titles(&agent).iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["첫 질문", "첫 질문", "첫 질문"], "다음 질문에 첫 질문의 글로");
        assert_eq!((s.info().title.as_deref(), crate::store::read_meta(s.dir()).unwrap().title_asked), (Some("T: 첫 질문"), Some(true)));
        turn_end(&agent.sink(0));
        settle().await;
        assert_eq!(titles(&agent).len(), 3, "받은 뒤에는 턴 끝에 묻지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// CLI가 제목 없음(null)으로 답하면 그 턴 끝에는 다시 묻지 않고 다음 질문을 보낼 때 그 질문의 글로 묻는다. 그동안 이름은 없다
    #[tokio::test]
    async fn a_null_title_asks_again_with_the_next_prompt() {
        let agent = Scripted::new(|req| match req {
            ControlRequest::GenerateTitle { description } if description.chars().count() < 10 => Ok(ControlReply::Title(None)),
            r => name_script(r),
        });
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "점검 시작해줘".into(), &ui).unwrap();
        settle().await;
        assert_eq!((s.info().title, crate::store::read_meta(s.dir()).unwrap().title_asked), (None, Some(false)), "제목 없음: 이름 없음, 아직 다 묻지 않았다");
        turn_end(&agent.sink(0));
        settle().await;
        assert_eq!(titles(&agent).len(), 1, "그 턴 끝에는 같은 글로 묻지 않는다");
        hub.prompt(&s, "로그인 화면의 비밀번호 칸 고치기".into(), &ui).unwrap();
        settle().await;
        assert_eq!(titles(&agent).iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["점검 시작해줘", "로그인 화면의 비밀번호 칸 고치기"], "다음 질문의 글로");
        assert_eq!((s.info().title.as_deref(), crate::store::read_meta(s.dir()).unwrap().title_asked), (Some("T: 로그인 화면의 비밀번호 칸 고치기"), Some(true)));
        turn_end(&agent.sink(0));
        hub.prompt(&s, "셋째 질문은 묻지 않는다".into(), &ui).unwrap();
        settle().await;
        assert_eq!(titles(&agent).len(), 2, "받은 뒤에는 묻지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 제목을 기다리는 동안 `/clear`로 갈려도 그 제목은 물은 세션의 것이다. 갈린 새 세션은 제 첫 질문으로 따로 묻는다
    #[tokio::test]
    async fn a_title_that_comes_after_a_clear_split_goes_to_the_session_that_asked() {
        let agent = Scripted::new(name_script);
        *agent.delay.lock().unwrap() = Duration::from_millis(80);
        let (hub, root) = hub_with(&agent);
        let a = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&a, "앞 세션 질문".into(), &ui).unwrap();
        let sink = agent.sink(0);
        turn_end(&sink);
        hub.prompt(&a, "/clear".into(), &ui).unwrap();
        let new_id = uuid::Uuid::new_v4().to_string();
        sink.conversation(&new_id, Some("clear"));
        turn_end(&sink);
        let b = hub.resolve(&new_id).expect("갈린 새 세션");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(a.info().title.as_deref(), Some("T: 앞 세션 질문"));
        assert_eq!(b.info().title, None);
        hub.prompt(&b, "새 세션 질문".into(), &ui).unwrap();
        turn_end(&sink);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(b.info().title.as_deref(), Some("T: 새 세션 질문"), "새 세션은 제 첫 질문으로");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 이름 알리기: 사용자가 바꾸면 CLI에도 (그 사용자가). 보냈고 답을 기다리는 이름의 되돌림은 그대로. CLI 쪽에서 바꾼 이름은 사용자 이름으로
    /// 받고 되돌려 보내지 않는다 (예전 이름으로 되돌린 것도). 사용자 이름을 지우면 그때 보이는 자동 이름으로. 받지 못하면 알린 것으로 적지 않는다.
    /// 두 곳에서 같이 바꾸면 마지막에 보낸 것이 적히고 앞의 되돌림은 그대로
    #[tokio::test]
    async fn names_go_to_the_cli_and_names_from_the_cli_become_the_users() {
        let agent = Scripted::new(name_script);
        *agent.delay.lock().unwrap() = Duration::from_millis(30);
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
        assert_eq!((s.info().title.as_deref(), agent_title(&s).as_deref()), (Some("내 이름"), Some("내 이름")), "CLI에 알린 이름을 적는다");

        sink.agent_title_changed("  CLI 쪽 이름 ");
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("CLI 쪽 이름"), Some(porchr_proto::TitleSource::User)), "다듬어 사용자 이름으로");
        sink.agent_title_changed("내 이름");
        assert_eq!(s.info().title.as_deref(), Some("내 이름"), "예전 이름으로 되돌린 것도 받는다 (답을 기다리는 이름이 아니다)");
        assert_eq!(renames(&agent).len(), 1, "CLI가 이미 그 이름이다: 되돌려 보내지 않는다");

        // 두 곳에서 같이: 둘 다 답을 기다리는 동안 되돌림이 와도 그대로, 마지막 것이 적힌다
        hub.rename(&s, Some("가".into()), &ui).unwrap();
        hub.rename(&s, Some("나".into()), &ui).unwrap();
        sink.agent_title_changed("가");
        sink.agent_title_changed("나");
        settle().await;
        assert_eq!((s.info().title.as_deref(), agent_title(&s).as_deref()), (Some("나"), Some("나")));

        hub.rename(&s, None, &ui).unwrap();
        assert_eq!(renames(&agent).last().cloned(), Some(("T: 첫 질문".to_string(), ui.clone())), "지우면 보이는 자동 이름(CLI 제목)으로");
        settle().await;
        agent.set_script(|_| Err(ControlError::Unsupported));
        hub.rename(&s, Some("못 받는 이름".into()), &ui).unwrap();
        settle().await;
        assert_eq!(agent_title(&s).as_deref(), Some("T: 첫 질문"), "받지 못한 이름은 알린 것이 아니다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 이어가기로 띄울 때 porchr에서 바꾼 이름(B)이 있으면 CLI가 이어 온 이름(Z)을 알릴 때까지 기다렸다가 B를 알린다 (porchr가
    /// 이긴다, 양쪽이 같아진다). porchr에서 바꾼 것이 없으면 Z를 사용자 이름으로 받는다
    #[tokio::test]
    async fn on_resume_the_name_is_decided_after_the_cli_tells_what_it_resumed() {
        let agent = Scripted::new(name_script);
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        hub.rename(&s, Some("A".into()), &ui).unwrap();
        settle().await;
        s.exited(Some(0));
        hub.rename(&s, Some("B".into()), &ui).unwrap();
        hub.prompt(&s, "다시".into(), &ui).unwrap();
        settle().await;
        assert_eq!(renames(&agent).len(), 1, "이어 온 이름을 기다린다");
        agent.sink(1).agent_title_changed("Z");
        settle().await;
        assert_eq!(renames(&agent).last().cloned(), Some(("B".to_string(), Author::porchr())), "porchr에서 바꾼 것이 이긴다");
        agent.sink(1).agent_title_changed("B");
        assert_eq!((s.info().title.as_deref(), agent_title(&s).as_deref()), (Some("B"), Some("B")));

        s.exited(Some(0));
        hub.prompt(&s, "또".into(), &ui).unwrap();
        agent.sink(2).agent_title_changed("Z");
        settle().await;
        assert_eq!((s.info().title.as_deref(), agent_title(&s).as_deref()), (Some("Z"), Some("Z")), "바꾼 것이 없으면 이어 온 이름을 받는다");
        assert_eq!(renames(&agent).len(), 2, "되돌려 보내지 않는다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 첫 질문 전에 알린 이름은 Claude Code가 그 턴이 돌 때 기록한다 (2.1.323으로 확인). 질문 없이 끝나면 남지 않아 다음에 띄울 때 다시
    /// 알린다. 질문을 보낸 뒤 끝나면 그대로다
    #[tokio::test]
    async fn a_name_told_to_a_process_that_got_no_prompt_is_told_again() {
        let agent = Scripted::new(name_script);
        let (hub, root) = hub_with(&agent);
        let s = hub.create("claude", root.join("work").to_str().unwrap(), Some("manual".into())).unwrap();
        let ui = Author::user(None);
        hub.rename(&s, Some("첫 턴 전 이름".into()), &ui).unwrap();
        hub.permission_mode_set(&s, Some("plan".into()), &ui).await.unwrap();
        settle().await;
        assert_eq!((renames(&agent).len(), agent_title(&s).as_deref()), (1, Some("첫 턴 전 이름")), "띄운 뒤 porchr가 알린다");
        s.exited(Some(0));
        assert_eq!(agent_title(&s), None, "질문 없이 끝났다: 알린 것이 남지 않았다");
        hub.prompt(&s, "첫 질문".into(), &ui).unwrap();
        settle().await;
        assert_eq!(renames(&agent).last().cloned(), Some(("첫 턴 전 이름".to_string(), Author::porchr())), "다시 알린다");
        s.exited(Some(0));
        assert_eq!(agent_title(&s).as_deref(), Some("첫 턴 전 이름"), "질문을 보냈다: 남았다");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// tokio 밖에서 답을 기다릴 수 없으면 답 없음으로 본다 (기다리던 쪽의 상태가 남지 않게)
    #[test]
    fn waiting_outside_tokio_is_no_answer() {
        let (tx, rx) = tokio::sync::oneshot::channel::<ControlResult>();
        let got = Arc::new(Mutex::new(None));
        let g = got.clone();
        when_answered(rx, RENAME_WAIT, move |r| *g.lock().unwrap() = Some(r));
        assert_eq!(*got.lock().unwrap(), Some(Err(ControlError::NoAnswer)));
        drop(tx);
        let g = got.clone();
        when_answered(crate::adapter::answered(Ok(ControlReply::Renamed)), RENAME_WAIT, move |r| *g.lock().unwrap() = Some(r));
        assert_eq!(*got.lock().unwrap(), Some(Ok(ControlReply::Renamed)), "이미 온 답은 그대로");
    }
}
