//! 에이전트 경계. 에이전트 CLI마다 [`AgentAdapter`]를 하나 구현한다 (`porchr-claude`).
//!
//! 흐름:
//! - 코어가 [`AgentAdapter::spawn`]으로 프로세스를 띄우고 [`AgentProcess`]를 받는다 (보내기, 권한 답, 중단, 강제 종료)
//! - 어댑터는 CLI 출력을 공통 이벤트로 바꿔 [`AgentSink`]에 넘긴다. 세션이 sink를 구현한다
//! - 끝낼 때는 [`AgentProcess::close_input`]으로 표준 입력을 닫는다. CLI가 스스로 끝나면 sink에 `exited`가 온다.
//!   안 끝나면 [`AgentProcess::kill`]
//!
//! 어댑터는 세션 상태(idle/running…)를 직접 바꾸지 않는다. 세션이 이벤트를 보고 바꾼다.
//!
//! sink는 세션이 아니라 그 프로세스의 중계([`crate::route::ProcessSink`])다: 에이전트가 새 대화를 열면(`/clear`) 코어가
//! 세션을 가르고 중계가 새 세션을 가리킨다. 어댑터는 턴 끝마다 그 턴의 대화 id를 [`AgentSink::conversation`]으로 알린다
//!
//! 제어 요청: 코어가 CLI에 묻고 답을 기다리는 것 ([`ControlRequest`]: 파일 후보, 권한 모드 바꾸기, 세션 제목, 이름 알리기,
//! 앞 대화 내보내기, 구독 사용률, 멈춘 턴 되감기).
//! [`AgentProcess::control`]은 보내기만 하고 기다릴 것([`ControlAnswer`])을 돌려준다. 어댑터는 출력을 읽는 쪽에서 그 요청의 답을 받으면
//! 채우고, 프로세스가 끝나면 기다리던 것을 모두 "답 없음"으로 채운다. 할 수 없는 어댑터는 기본 구현 그대로 ("못 한다")
//!
//! 에이전트 기록 (이어받기·fork): 그 CLI 자기 기록을 읽기만 한다 ([`AgentAdapter::history_list`]·[`AgentAdapter::history_find`]·
//! [`AgentAdapter::history_presence`]·[`AgentAdapter::open_sessions`]). 자리는 띄우는 CLI가 보는 곳과 같다 ([`HistoryScope`]: 넘기는 환경 변수가
//! 바꾼다). 블로킹 파일 읽기다: 코어는 런타임 스레드를 오래 막지 않게 부른다. 할 수 없는 어댑터는 기본 구현 그대로 ("모름")
//!
//! 에이전트 CLI 확인 (판·로그인·세션 없이 모델 목록, 에이전트 상태 `agents.get`): [`AgentAdapter::check`]. 할 수 없는 어댑터는 기본 구현
//! 그대로 ("하지 않음")

use anyhow::Result;
use porchr_proto::store::InputBy;
use porchr_proto::{ElicitationAction, ElicitationRequest, ElicitationValue, EventBody, PendingPermission, PermissionOption, PermissionRequest};
use std::collections::BTreeMap;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

pub trait AgentAdapter: Send + Sync {
    /// 세션을 만들 때 쓰는 이름 (예: "claude")
    fn name(&self) -> &'static str;

    /// 어댑터 버전 (원본의 실행 머리줄 `adapterVersion`)
    fn version(&self) -> &'static str;

    /// 띄우는 실행 파일: 코어가 쓰는 이름이나 경로 그대로 (에이전트 상태 `command`). 기본은 에이전트 이름
    fn command(&self) -> String {
        self.name().to_string()
    }

    /// 사람에게 보이는 CLI 이름 (Claude: `Claude Code`, 찾지 못한 글). 기본은 에이전트 이름
    fn display_name(&self) -> &'static str {
        self.name()
    }

    /// CLI에 넘길 수 있는 권한 모드. 모르는 값은 세션을 만들 때 거절한다
    fn permission_modes(&self) -> &'static [&'static str];

    /// 처음 실행 창의 셋(manual → auto → bypass)을 이 CLI의 모드로. 하는 일 한 줄과 에이전트 자신의 경고를 같이
    fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice>;

    /// CLI가 받는 effort 단계 (낮은 것부터, agent spec의 `effort`·설정 파일 `default_effort`). 모르는 값은 세션을 만들 때·spec을
    /// 바꿀 때 거절한다 (`BAD_SPEC`). 모델마다 받는 단계는 그 CLI가 정한다 (모델 목록의 `effortLevels`). 비면 effort를 넘길 수 없다
    fn effort_levels(&self) -> &'static [&'static str] {
        &[]
    }

    fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn AgentSink>) -> Result<Box<dyn AgentProcess>>;

    /// 새 대화의 id를 에이전트가 정하나 (ACP `session/new`). 그러면 어댑터는 [`SpawnSpec::agent_session_id`]로 새 대화를 열지 않고, 연 뒤
    /// [`AgentSink::opened`]로 그 id를 알린다. 기본은 porchr가 정한다 (Claude `--session-id`)
    fn names_conversations(&self) -> bool {
        false
    }

    /// 대화를 fork할 수 있나 ([`SpawnSpec::fork_from`]). 못 하면 코어는 fork하는 세션을 만들지 않는다. 기본은 못 한다
    fn can_fork(&self) -> bool {
        false
    }

    /// porchr 밖에서 연 대화를 이어받을 수 있나 ([`Self::history_list`]·[`Self::history_find`]). 기본은 못 한다
    fn can_adopt(&self) -> bool {
        false
    }

    /// 모든 권한 검사를 건너뛰는 모드 (Claude `bypassPermissions`): 처음 실행 창의 "bypass" 갈래. porchr의 "다음 권한 모드"는 이것을
    /// 건너뛴다 (세션에 정한 모드가 이것이면 남긴다). 없으면 건너뛸 모드가 없다
    fn bypass_permission_mode(&self) -> Option<String> {
        self.setup_choices().into_iter().find(|c| c.choice == "bypass").map(|c| c.mode)
    }

    /// 이 모드(CLI의 이름)로 돌면 아무것도 묻지 않나. 기본은 [`Self::bypass_permission_mode`]뿐이다. 고르는 이름은 아니지만 사용자의 그 CLI 설정이
    /// 그렇게 돌리는 것도 (Antigravity `always-proceed`)
    fn asks_nothing(&self, mode: &str) -> bool {
        self.bypass_permission_mode().is_some_and(|b| self.canonical_permission_mode(&b) == mode)
    }

    /// 그 CLI 터미널에서 권한 모드를 바꾸는 키(Claude Code Shift+Tab)의 차례. 비면 차례가 없다:
    /// `session.permission_mode.set`에 모드를 줘야 한다
    fn permission_mode_cycle(&self) -> &'static [&'static str] {
        &[]
    }

    /// 같은 모드의 다른 이름을 그 CLI가 쓰는 이름으로 (Claude: `manual` → `default`). 기본은 그대로
    fn canonical_permission_mode(&self, mode: &str) -> String {
        mode.to_string()
    }

    /// CLI가 알린 모드를 띄울 때 넘길 이름으로 (Claude: `default` → `manual`, `--permission-mode`는 `default`를 받지 않는다). 기본은 그대로
    fn launch_permission_mode(&self, mode: &str) -> String {
        mode.to_string()
    }

    /// 부모가 세션 안에서 바꾼 이 모드(CLI의 이름)를 sub가 이어받아도 되나. 안 되면 sub는 부모에게 정한 모드로 뜬다
    /// (Claude: 계획 모드면 안 된다: 계획 모드 sub는 일을 하지 못한다). 기본은 된다
    fn sub_inherits_permission_mode(&self, _mode: &str) -> bool {
        true
    }

    /// 권한 요청을 거절하는 답에 글(까닭, 대신 할 일)을 실어 보낼 수 있나 ([`AgentProcess::respond_permission`]). 못 하면 코어는 거절하며 쓴 말을
    /// 그 턴이 끝난 뒤 다음 글로 보낸다. 기본은 실을 수 있다
    fn takes_words_with_rejection(&self) -> bool {
        true
    }

    /// 이 권한 모드(없으면 모드를 넘기지 않은 것)는 띄울 때만 정할 수 있나: 도는 프로세스를 이 모드로 바꾸는 길도, 이 모드로 띄운 프로세스를
    /// 다른 모드로 바꾸는 길도 없다 (Grok은 모든 모드, Antigravity는 bypass만). 그러면 코어는 바꾸기를 CLI에 보내지 않는다: 고른 모드를 세션에
    /// 정하고 쉬는 프로세스를 닫아, 다음 질문이 그 모드로 이어 띄우게 한다. 턴이 도는 동안은 바꾸지 못한다. 기본은 도는 프로세스를 바꾼다
    fn permission_mode_at_launch(&self, mode: Option<&str>) -> bool {
        let _ = mode;
        false
    }

    /// 도는 턴은 앞 권한 모드로 끝까지 도나: 바꾸기를 받아들이고도 다음 턴부터 쓴다 (Antigravity). 그러면 코어는 턴이 도는 동안의 바꾸기를
    /// 거절한다: 화면은 묻는 모드인데 묻지 않고 도는 일이 없게. 기본은 도는 턴에도 바로 쓴다
    fn permission_mode_after_turn(&self) -> bool {
        false
    }

    /// 화면에서 고르는 권한 모드, 띄울 때 넘기는 이름으로 (에이전트 상태 `permissionModes`): 그 CLI의 차례, 차례가 없으면 받는 것 모두
    fn shown_permission_modes(&self) -> Vec<String> {
        match self.permission_mode_cycle() {
            [] => self.permission_modes().iter().map(|m| m.to_string()).collect(),
            cycle => cycle.iter().map(|m| self.launch_permission_mode(m)).collect(),
        }
    }

    /// 그 CLI 자신의 로그인 명령 (`porchr login`): 세션의 CLI와 같은 환경 규칙(`pass_env`)으로, `args`는 뒤에 그대로. porchr는 자격 증명을
    /// 다루지 않는다. 기본은 없다
    fn login_command(&self, pass_env: &[String], args: &[String]) -> Option<crate::child::LoginCommand> {
        let _ = (pass_env, args);
        None
    }

    /// 지금 모드에서 키를 누르면 가 볼 모드: 다음 모드부터 한 바퀴 (지금 모드는 빼고). CLI가 거절하면 그다음을 본다
    fn next_permission_modes(&self, current: &str) -> Vec<String> {
        next_in_cycle(self.permission_mode_cycle(), &self.canonical_permission_mode(current))
    }

    /// 그 CLI 자기 기록에 있는 세션 목록 (이어받기 고르는 곳). 되도록 다 보이지만 빠질 수 있다. 차례는 아무렇게나 (코어가 정렬한다).
    /// 기본은 "읽는 길이 없다"
    fn history_list(&self, scope: &HistoryScope) -> HistoryList {
        let _ = scope;
        HistoryList { entries: vec![], skipped: 0, unreadable: Some(t!("adapter.history_unsupported", agent = self.name()).into_owned()) }
    }

    /// 이어받을 에이전트 세션을 id나 그 CLI가 그 이름으로 여는 이름으로 찾는다 (그 CLI와 같은 규칙). 기본은 "읽는 길이 없다"
    fn history_find(&self, scope: &HistoryScope, key: &str) -> HistoryFind {
        let _ = (scope, key);
        HistoryFind::Unreadable(t!("adapter.history_unsupported", agent = self.name()).into_owned())
    }

    /// 그 CLI의 세션 id 모양인가 (Claude: uuid). 기록을 읽지 못할 때 id와 폴더로 이어받는다 (이름은 기록을 읽어야 맞댄다). 기본은 아니다
    fn is_agent_session_id(&self, key: &str) -> bool {
        let _ = key;
        false
    }

    /// 그 대화의 기록 파일이 있나 (이어 가거나 fork하기 전). `cwd`: 그 대화를 시작한 것으로 보이는 폴더 (먼저 볼 곳). 기본은 "모름"
    fn history_presence(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path) -> Presence {
        let _ = (scope, conversation, cwd);
        Presence::Unknown
    }

    /// 그 대화 기록의 지금 길이 (띄우기 바로 전에 적어 둔다). 기록이 아직 없으면 0, 읽지 못하면(못 하는 어댑터)
    /// 없다
    fn record_len(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path) -> Option<u64> {
        let _ = (scope, conversation, cwd);
        None
    }

    /// 기록의 `since` 바이트 뒤로 porchr가 띄우는 이 CLI의 프로세스가 아닌 곳(터미널 등)에서 대화 턴을 더했나와 지금 길이. 기록이 줄었으면
    /// (다시 쓰였다) 더한 것으로 본다. 읽지 못하면 없다 ("모름": 그대로 보낸다)
    fn outside_turns_since(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path, since: u64) -> Option<(bool, u64)> {
        let _ = (scope, conversation, cwd, since);
        None
    }

    /// 같은 대화를 이어 띄우기 전 (정한 모드가 있어도 없어도): 그 대화 기록의 마지막 글 질문 줄의 모드와, 기록의 `since` 바이트 뒤에 porchr 밖(터미널 등)에서
    /// 고른 모드 ([`RecordedMode`]). 기록이 없거나 읽지 못하면(못 하는 어댑터) 없다: "모름" (코어는 밖에서 바꾼 모드가 없는 것으로 본다)
    fn record_permission_mode(&self, scope: &HistoryScope, conversation: &str, cwd: &std::path::Path, since: u64) -> Option<RecordedMode> {
        let _ = (scope, conversation, cwd, since);
        None
    }

    /// 권한 모드 인자 없이 대화를 이어 띄우면 CLI가 기록의 마지막 글 질문 줄에서 이 모드(CLI의 이름)를 잇나 (Claude Code 2.1.335 `-p`:
    /// plan만). 그러면 코어는 그 모드를 넘기지 않는다. 기본은 아니다
    fn resume_keeps_permission_mode(&self, mode: &str) -> bool {
        let _ = mode;
        false
    }

    /// porchr 밖에서 그 CLI의 대화를 열고 있는 프로세스, 대화 id마다 (이 어댑터가 띄운 살아 있는 자식은 빼고). `only`면 그 대화만 본다
    /// (띄우기 전: 다른 대화의 프로세스를 살펴보지 않게). 읽지 못하면 없다 ("모름")
    fn open_sessions(&self, scope: &HistoryScope, only: Option<&str>) -> Option<BTreeMap<String, porchr_proto::rpc::AgentSessionOpen>> {
        let _ = (scope, only);
        None
    }

    /// 원본(`raw*`)에서 턴마다의 토큰을 다시 셀 것 (porchr#28): 토큰 합을 모르던 코어가 쓴 세션을 코어가 한 번 채울 때. 턴 끝에 내는
    /// `turn_ended.tokens`와 같은 셈이어야 한다. 기본은 "셀 길이가 없다" (그 세션은 채우지 않는다)
    fn raw_tokens(&self) -> Option<Box<dyn RawTokens>> {
        None
    }

    /// 에이전트 CLI 확인 (판, 로그인, 세션 없이 모델 목록 받기). 기본은 "하지 않음": 에이전트 상태는 세션의 CLI가 알린 것으로만 바뀐다
    fn check(&self) -> Option<&dyn AgentCheck> {
        None
    }
}

/// 에이전트 CLI 확인 ([`AgentAdapter::check`]). 코어가 뜰 때 뒤에서(코어 시작·세션 만들기를 기다리게 하지 않는다), `agents.check`로 부른다.
/// 하는 일마다 그 CLI를 잠깐 띄운다: 띄운 인자와 결과(어느 계정인지 같은 원문은 빼고)는 어댑터가 코어 기록에 남긴다. 세션 프로세스와 같은 환경
/// 규칙으로 띄운다 ([`CheckEnv`]). 코어가 한 에이전트에 [`AgentCheck::models`]를 둘 같이 부르지 않는다
pub trait AgentCheck: Send + Sync {
    /// CLI 판. 늦거나 모양이 다른 답이면 `Ran(None)`
    fn version<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<String>>>;

    /// 로그인했나. `false`는 로그인하지 않은 계정일 때만이다 (API 키 같은 다른 길로 쓰는 사용자는 `false`가 아니다). 모르면 `Ran(None)`
    fn login<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<bool>>>;

    /// 세션 없이 고를 수 있는 모델 목록과 그 답의 로그인. 받지 못했으면 `Ran(None)` (그 까닭은 어댑터가 기록에 남긴다)
    fn models<'a>(&'a self, env: &'a CheckEnv) -> BoxFuture<'a, Checked<Option<FetchedModels>>>;
}

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// 확인으로 띄우는 CLI의 자리 ([`AgentCheck`])
#[derive(Debug, Clone)]
pub struct CheckEnv {
    /// 어댑터가 빼는 환경 변수라도 넘길 이름 (설정 `[claude] pass_env`, 에이전트마다): 세션의 CLI와 같은 환경
    pub pass_env: Vec<String>,
    /// 실행 폴더: porchr 상태 폴더 (프로젝트 설정·MCP 설정이 없는 곳)
    pub dir: PathBuf,
}

/// 확인의 결과
#[derive(Debug, Clone, PartialEq)]
pub enum Checked<T> {
    /// 그 실행 파일을 찾지 못했거나 실행하지 못했다 (설치 안 됨, 코어의 PATH에 없음, 경로가 틀림, 실행 권한 없음)
    NotFound,
    /// 띄웠다: 그 결과
    Ran(T),
}

/// 세션 없이 받은 모델 목록 ([`AgentCheck::models`])
#[derive(Debug, Clone, PartialEq)]
pub struct FetchedModels {
    /// 답한 CLI가 로그인했나 (`false`: 로그인하지 않은 계정이 받은 줄어든 목록이라 기억하지 않는다). 모르면 None
    pub login: Option<bool>,
    /// 그 CLI가 준 차례 그대로. 비면 목록을 주지 않는 판이다
    pub models: Vec<porchr_proto::AgentModel>,
}

/// 실행 파일을 찾지 못했거나 실행할 권한이 없어 띄우지 못한 오류인가 (`spawn`의 오류, 안쪽 원인까지 본다)
pub fn is_not_found(e: &anyhow::Error) -> bool {
    e.chain().filter_map(|c| c.downcast_ref::<std::io::Error>()).any(io_not_found)
}

/// 실행 파일을 찾지 못했거나 실행할 권한이 없다
pub fn io_not_found(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied)
}

/// 원본을 차례로 받아 턴마다의 토큰을 낸다 ([`AgentAdapter::raw_tokens`]). 코어가 원본 조각(압축 조각도)을 쓴 차례대로 넘긴다
pub trait RawTokens {
    /// 실행 머리줄 (CLI 프로세스 하나의 시작, `/clear`로 넘어온 실행은 `clearedFrom`)
    fn run(&mut self, header: &porchr_proto::store::RunHeader);
    /// CLI 표준 출력 한 줄 (원본 `msg` 그대로). 그 줄이 턴 끝이고 그 턴의 토큰을 알렸으면 그것
    fn out(&mut self, msg: &str) -> Option<porchr_proto::TurnTokens>;
}

/// 에이전트 기록을 읽을 곳을 정하는 것: 띄우는 CLI가 보는 곳과 같게 (넘기는 환경 변수, 설정 `[claude] pass_env`)
#[derive(Debug, Clone, Default)]
pub struct HistoryScope {
    pub pass_env: Vec<String>,
}

/// 그 대화의 기록 파일
/// 이어 띄울 모드를 정하려고 읽은 대화 기록의 모드 ([`AgentAdapter::record_permission_mode`], 이름은 그 CLI의 것)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedMode {
    /// 마지막 글 질문 줄의 모드: 모드 인자 없이 이어 띄울 때 CLI가 이 모드를 잇는지는 [`AgentAdapter::resume_keeps_permission_mode`].
    /// 모드가 적힌 질문 줄이 없으면 없다
    pub turn: Option<String>,
    /// 기록의 `since` 바이트 뒤에 porchr가 띄우는 이 CLI의 프로세스가 아닌 곳(터미널 등)에서 고른 모드: 그 뒤에 밖에서 쓴 마지막 질문
    /// 줄이나 모드만 바꾼 줄. 그 뒤의 마지막 질문 줄이 porchr의 것이면(그 턴 뒤에 끊겼다) 없다
    pub outside: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Present,
    /// 기록 폴더는 읽히는데 어느 폴더에도 그 id의 기록(대화 줄이 있는)이 없다
    Absent,
    /// 읽지 못했다 (폴더가 없다, 형식을 모른다)
    Unknown,
}

/// 에이전트 기록의 세션 하나 (값은 그 CLI 기록에서 읽은 그대로)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub agent_session_id: String,
    /// 그 세션을 시작한 폴더
    pub cwd: String,
    /// 그 CLI가 보이는 이름 (Claude: `/rename` 이름, 없으면 자동 제목)
    pub title: Option<String>,
    /// 그중 사용자가 붙인 이름 (Claude `custom-title`): 이어 가면 그 CLI가 이 이름을 알린다
    pub custom_title: Option<String>,
    pub first_prompt: Option<String>,
    pub git_branch: Option<String>,
    /// 유닉스 밀리초
    pub created_ts: Option<u64>,
    pub modified_ts: u64,
}

/// 기록 목록 ([`AgentAdapter::history_list`])
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryList {
    pub entries: Vec<HistoryEntry>,
    /// 읽지 못해 건너뛴 기록 수
    pub skipped: u32,
    /// 기록 폴더를 읽지 못했다: 그 까닭 글
    pub unreadable: Option<String>,
}

/// 이어받을 세션 찾기 ([`AgentAdapter::history_find`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryFind {
    Found(HistoryEntry),
    NotFound,
    /// 이름이 여럿에 맞았다
    Ambiguous(Vec<HistoryEntry>),
    /// 기록을 읽지 못했다: 그 까닭 글
    Unreadable(String),
}

/// 차례(`cycle`)에서 `current` 다음부터 한 바퀴 (`current`는 빼고). 차례 밖의 모드면 차례 맨 앞부터 전부
pub fn next_in_cycle(cycle: &[&str], current: &str) -> Vec<String> {
    match cycle.iter().position(|m| *m == current) {
        Some(i) => cycle[i + 1..].iter().chain(&cycle[..i]).map(|m| m.to_string()).collect(),
        None => cycle.iter().map(|m| m.to_string()).collect(),
    }
}

/// 코어가 CLI에 묻는 제어 요청. CLI에 매이지 않은 모양이고 어댑터가 그 CLI의 요청으로 바꾼다
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlRequest {
    /// 입력창 `@` 뒤의 글로 파일 후보와 그 CLI가 사용자 글의 상대 `@경로`를 푸는 폴더 (답의 `cwd`). 코어는 빈 글로 물어 폴더만 쓴다
    /// (`Hub::file_suggestions`: 후보는 코어가 만든다). 모델 호출 없음
    FileSuggestions { query: String },
    /// 권한 모드를 바꾼다 (그 CLI의 이름)
    SetPermissionMode { mode: String },
    /// 사용자 글로 세션 제목을 만든다 (작은 모델 호출). 그 CLI 자신의 기록에도 남긴다
    GenerateTitle { description: String },
    /// 세션 이름을 CLI에 알린다 (그 CLI 쪽 이름도 porchr와 같게)
    RenameSession { title: String },
    /// 지금 대화(이어 온 앞 대화)를 그 CLI가 내보내는 글로 (Claude `export_conversation` = 터미널 `/export`). 모델 호출 없음
    ExportConversation,
    /// 모델을 바꾼다 (agent spec, 그 CLI가 받는 이름 그대로: 모델 목록의 `value`). 모델 호출 없음
    SetModel { model: String },
    /// effort를 바꾼다 (agent spec, [`AgentAdapter::effort_levels`]의 하나). 모델 호출 없음
    SetEffort { effort: String },
    /// 지금 모델·effort를 묻는다 (agent spec을 보낸 뒤 맞대기). 모델 호출 없음
    Settings,
    /// 구독 사용률 (Claude `get_usage {skip_behaviors: true}`: CLI가 그 회사의 사용량 엔드포인트를 부른다, 모델 호출 없음).
    /// porchr는 그 엔드포인트를 직접 부르지 않는다 (회사와 사용자 사이에 끼지 않는다)
    Usage,
    /// 에이전트의 대화를 사용자 글 `text`를 보내기 전으로 되감는다 (porchr#27, Claude `rewind_conversation`: 그 CLI 터미널이 멈춘 글을
    /// 입력창에 되돌릴 때 하는 것). 그 뒤로 에이전트는 그 글과 그 뒤를 모른다. 모델 호출 없음. `text`는 이 프로세스에 마지막으로 보낸
    /// 글이어야 하고, CLI가 그 글을 받았다고 알린 뒤에만 되감을 수 있다 (Claude: `--replay-user-messages` 되돌림의 uuid). 아니면 보내지 않고
    /// 거절(`Refused`). CLI가 되감지 못했다고 답해도 거절
    RewindPrompt { text: String },
}

/// 제어 요청의 답
#[derive(Debug, Clone, PartialEq)]
pub enum ControlReply {
    /// 파일 후보: CLI가 준 차례 그대로 (폴더는 끝 `/`, 없으면 빈 목록)와 그 경로의 기준 폴더 (CLI가 실었으면, 그 프로세스의 지금 폴더)
    FileSuggestions { paths: Vec<String>, cwd: Option<String> },
    /// 바뀐 모드 (CLI가 답한 이름)
    PermissionMode(String),
    /// 만든 제목. 만들지 못했으면 None
    Title(Option<String>),
    /// 이름을 받았다
    Renamed,
    /// 내보낸 대화: CLI가 준 글 그대로와 권하는 파일 이름 (답에 없으면 없다)
    Conversation { text: Option<String>, default_filename: Option<String> },
    /// 구독 사용률: 창마다 쓴 비율(0~1)·풀리는 때, `five_hour`·`seven_day`. CLI가 주지 않는 칸(창 상태, 맨 위 상태·가장 가까운 한도·추가
    /// 사용량)은 비어 있다. 답 모양을 모르면 None (CLI가 실험 기능이라 적은 모양이 바뀔 수 있다)
    Usage(Option<porchr_proto::RateLimit>),
    /// 되감았다: CLI가 돌려준 그 글 (Claude `prefillText`, 답에 없으면 없다)
    Rewound { text: Option<String> },
    /// 모델을 받았다: CLI가 알린 모델 (Claude는 푼 id, 답에 없으면 없다)
    Model(Option<String>),
    /// effort를 받았다 (CLI는 답만 한다: 모르는 단계를 조용히 넘기는 CLI도 있어 정말 바뀌었는지는 [`ControlReply::Settings`]로 본다)
    Effort,
    /// 지금 모델·effort (CLI가 알린 값). `effort`: 그 칸을 알리지 않았으면 None, effort가 없다고 알렸으면 Some(None)
    Settings { model: Option<String>, effort: Option<Option<String>> },
}

/// 제어 요청이 답을 받지 못했다
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    /// CLI가 거절했다: 그 글 그대로와, 있으면 CLI의 오류 코드 (Claude `error_code`)
    Refused { message: String, code: Option<String> },
    /// 답이 오지 않았다: 보내지 못했거나(표준 입력이 닫혔다) 답 전에 프로세스가 끝났다
    NoAnswer,
    /// 이 어댑터는 그 요청을 하지 못한다
    Unsupported,
}

pub type ControlResult = std::result::Result<ControlReply, ControlError>;

/// 제어 요청의 답을 기다리는 것. 어댑터가 답을 받거나 프로세스가 끝나면 채운다 (채우지 못하고 버리면 기다리는 쪽에는 "답 없음")
pub type ControlAnswer = tokio::sync::oneshot::Receiver<ControlResult>;

/// 이미 채운 답 (보내기 전에 정해진 것: 못 한다, 못 보냈다)
pub fn answered(r: ControlResult) -> ControlAnswer {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _ = tx.send(r);
    rx
}

/// 답을 기다린다. `limit` 안에 오지 않거나 채우지 못하고 버렸으면 "답 없음"
pub async fn wait_answer(answer: ControlAnswer, limit: std::time::Duration) -> ControlResult {
    match tokio::time::timeout(limit, answer).await {
        Ok(Ok(r)) => r,
        _ => Err(ControlError::NoAnswer),
    }
}

#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub session_id: String,
    /// 에이전트에 넘길 대화 id: 처음이면 이 id로 새 대화를 열고(id를 에이전트가 정하면 쓰지 않는다), 이어가기면 이 대화를 잇는다.
    /// 세션 id와 같다. 다른 것은 `/clear`가 섞인 옛 세션뿐이다 (그 마지막 대화)
    pub agent_session_id: String,
    /// 이 실행의 id (`agent_launch.launchId`, 원본 실행 머리줄). MCP 서버에도 넘긴다: 그 요청을 그 프로세스가 지금 붙은 세션으로
    pub launch_id: String,
    pub cwd: PathBuf,
    /// 전에 띄운 적이 있으면 이어가기로 띄운다
    pub resume: bool,
    /// 있으면 이 대화를 fork해 `agent_session_id`(새 대화 id = porchr 세션 id)로 연다 (Claude: `--resume <이것> --fork-session
    /// --session-id <agent_session_id>`). 그때 `resume`도 켠다
    pub fork_from: Option<String>,
    /// 없으면 CLI 자기 설정을 따른다. 세션 옵션 → 설정 파일 → 처음 실행 답 순서로 정한다
    pub permission_mode: Option<String>,
    /// agent spec의 모델과 정한 곳 (`agent_launch`의 `model` 갈래). 없으면 넘기지 않는다 (CLI 자기 설정과 모델 기본값)
    pub model: Option<(String, porchr_proto::ValueOrigin)>,
    /// agent spec의 effort와 정한 곳 (`agent_launch`의 `effort` 갈래). 없으면 넘기지 않는다
    pub effort: Option<(String, porchr_proto::ValueOrigin)>,
    /// 그 값을 정한 곳 (`agent_launch` 기록용). 옛 세션은 모른다
    pub permission_origin: Option<porchr_proto::ValueOrigin>,
    /// 턴이 끝나면 다음 질문을 짐작해 낸다 (`prompt_suggestion` 이벤트, 설정 `[claude] prompt_suggestions`)
    pub prompt_suggestions: bool,
    /// porchr MCP 서버 (세션 조율·흐름 도구). 있으면 띄울 때 붙이고, 읽기만 하는 도구는 권한을 묻지 않게 한다
    pub mcp: Option<McpServerSpec>,
    /// 작업 폴더 밖에서 에이전트가 더 쓸 수 있는 폴더 (Claude: `--add-dir`). 권한 모드는 바꾸지 않는다: 하위 폴더에서 도는 sub가 main
    /// 폴더의 캔버스 폴더를 쓰게
    pub add_dirs: Vec<PathBuf>,
    /// 어댑터가 빼는 환경 변수라도 넘길 이름 (설정 `[claude] pass_env`). 사용자 설정이 이긴다
    pub pass_env: Vec<String>,
}

/// 에이전트에 붙일 stdio MCP 서버
#[derive(Debug, Clone)]
pub struct McpServerSpec {
    /// 서버 이름 (Claude: 도구 이름이 `mcp__<이름>__<도구>`가 된다)
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    /// 권한을 묻지 않고 쓰게 할 도구 (서버 안의 이름)
    pub allowed_tools: Vec<String>,
    /// 기록용 (`agent_launch`): 서버가 에이전트에 줄 안내 글 전문 (띄울 때 코어가 만든 것)
    pub instructions: Option<String>,
    /// 기록용: 도구 이름·설명·입력 모양
    pub tools: Vec<porchr_proto::LaunchMcpTool>,
}

pub trait AgentProcess: Send + Sync {
    // `by`: 그 입력을 보낸 주체. 표준 입력에 쓴 줄과 같이 원본에 남긴다 (`RawIo::In`)

    /// 사용자 글을 보낸다. 턴이 끝나면 sink에 `turn_ended`가 온다
    fn prompt(&self, text: &str, by: &Author) -> Result<()>;

    /// 그림을 붙인 질문을 보낸다 (`session.prompt`의 `images`): 에이전트에는 글 뒤에 그림을 붙인 차례대로. 그림은 코어가 받아들인 것이다
    /// (형식이 [`porchr_proto::rpc::PROMPT_IMAGE_TYPES`] 가운데 하나, `data`는 받은 base64 그대로이고 푼 바이트의 머리가 그 형식,
    /// 한도 안). 줄이거나 다시 인코딩하지 않고 보낸다. 기본: 그림이 없으면 [`Self::prompt`], 있으면 "이 어댑터는 그림을 못 보낸다"
    fn prompt_with_images(&self, text: &str, images: &[porchr_proto::rpc::PromptImage], by: &Author) -> Result<()> {
        if images.is_empty() {
            return self.prompt(text, by);
        }
        anyhow::bail!("{}", t!("adapter.images_unsupported"))
    }

    /// 권한 요청에 답한다. 에이전트에 글(거절 이유 등)을 보냈으면 그 글을 돌려준다 (이벤트에 남는다)
    fn respond_permission(&self, pending: &Pending, answer: &Answer, by: &Author) -> Result<Option<String>>;

    /// 에이전트의 질문에 답한다. 에이전트에 글을 보냈으면 그 글을 돌려준다
    fn respond_elicitation(&self, pending: &Pending, answer: &ElicitationAnswer, by: &Author) -> Result<Option<String>>;

    /// 지금 턴을 멈춘다. 턴은 `stop_reason: cancelled`로 끝나야 한다
    fn interrupt(&self, by: &Author) -> Result<()>;

    /// 표준 입력을 닫는다. CLI는 스스로 끝나야 한다
    fn close_input(&self);

    /// 바로 끝낸다 (표준 입력을 닫아도 안 끝날 때)
    fn kill(&self);

    /// 제어 요청을 보낸다. 보내기만 하고 바로 돌아온다: 답은 돌려준 것으로 기다린다 ([`wait_answer`]).
    /// 턴 도중에도 보낼 수 있다. 기본은 "이 어댑터는 못 한다"
    fn control(&self, req: ControlRequest, by: &Author) -> ControlAnswer {
        let _ = (req, by);
        answered(Err(ControlError::Unsupported))
    }
}

/// 어댑터가 세션에 넘기는 것. 세션([`crate::session::Session`])이 구현한다.
///
/// **sink의 메서드를 [`AgentAdapter::spawn`]이나 [`AgentProcess`]의 메서드 안에서 (같은 호출 안에서 바로) 부르지 않는다.** 코어는 그 세션의
/// 질문 잠금을 쥔 채 띄우고 보내며, 턴 끝(`turn_ended`)을 받으면 그 잠금으로 우편함 글을 전한다: 같은 호출 안에서 알리면
/// 막힌다. 출력을 읽는 쪽(따로 도는 작업)에서 알린다
pub trait AgentSink: Send + Sync {
    /// CLI와 주고받은 줄 (원본). 주고받은 글 그대로 넘긴다
    fn raw(&self, io: RawIo<'_>);

    /// 공통 이벤트. `turn_ended`를 받으면 세션이 남은 권한 요청을 닫고 idle로 둔다
    fn event(&self, body: EventBody);

    /// 권한 요청. `agent_data`는 답할 때 어댑터에 그대로 돌려준다 (UI에는 보내지 않는다)
    fn permission_requested(&self, request: PermissionRequest, agent_data: Value);

    /// 에이전트의 질문. 권한 요청과 같이 다룬다 (`agent_data`는 답할 때 돌려준다)
    fn elicitation_requested(&self, request: ElicitationRequest, agent_data: Value);

    /// 에이전트가 권한 요청이나 질문을 거뒀다 (중단했을 때 등)
    fn request_withdrawn(&self, request_id: &str);

    /// 프로세스가 끝났다
    fn exited(&self, code: Option<i32>);

    /// 턴 끝: 에이전트가 그 턴에 쓴 대화 id (Claude `result.session_id`)와, 그 턴에 새 대화를 열었다면 그 까닭
    /// (Claude `conversation_reset.trigger`). 그 턴의 `turn_ended`보다 **먼저** 부른다. 지금 세션의 대화 id와 다르면 코어가
    /// 그 턴 끝에서 세션을 가른다. 대화 id를 모르면 부르지 않는다
    fn conversation(&self, agent_session_id: &str, trigger: Option<&str>) {
        let _ = (agent_session_id, trigger);
    }

    /// 대화 id를 정하는 에이전트([`AgentAdapter::names_conversations`])가 연 대화에 첫 글을 보낸다: 그 id (보내기 바로 전에 부른다). 코어는 이
    /// 세션의 대화 id로 적는다 (세션을 가르지 않는다). 글을 보내지 못한 대화는 알리지 않는다: 다음에 새로 연다
    fn opened(&self, agent_session_id: &str) {
        let _ = agent_session_id;
    }

    /// 에이전트가 이 대화에 제목을 지었다 (ACP `session_info_update`): 자동 이름이 된다. 사용자가 정한 이름은 그대로다. 사용자가 CLI 쪽에서
    /// 바꾼 이름은 [`Self::agent_title_changed`]
    fn agent_titled(&self, title: &str) {
        let _ = title;
    }

    /// 에이전트가 스스로 턴을 시작한다 (아직 낸 것이 없어도). 쉬고 있었으면 턴을 열고 참: 그 턴의 끝(`turn_ended`)은 부른 쪽이 알린다. 이미 턴이
    /// 열려 있으면(사용자의 질문이 막 오는 중일 수 있다) 거짓: 이어서 내는 것은 그 턴의 것이 되고, 그 턴을 끝내면 안 된다
    fn turn_opened(&self) -> bool {
        false
    }

    /// 로그인하지 않아 대화를 열지 못했다 (에이전트 상태의 로그인이 false가 된다)
    fn logged_out(&self) {}

    /// 이번 턴이 사용량 한도로 끝났다. 그 턴의 `turn_ended`보다 **먼저** 부른다. 코어는 그 턴 끝 뒤에 한도가 풀리길
    /// 기다렸다가 `continue_text`로 이어 간다 (설정과 규칙은 `porchr-core/src/hub/autocontinue.rs`)
    fn usage_limited(&self, hit: UsageLimitHit) {
        let _ = hit;
    }

    /// CLI가 세션 이름이 바뀌었다고 알렸다 (Claude `session_title_changed`): porchr가 알린 이름이든, 사용자가 CLI 쪽에서
    /// 바꾼 것이든(`/rename`, 다른 곳에서 바꾼 뒤 이어가기). 코어가 porchr가 알린 이름과 맞대 가른다
    fn agent_title_changed(&self, title: &str) {
        let _ = title;
    }

    /// 도는 턴의 응답 길이가 바뀌었다 (porchr#8, 알림 `session.turn_progress`의 `turnChars`). 기록에 남기지 않고, 그 세션을 구독한 연결에만
    /// 알린다. 어댑터가 묶어서 부른다 (조각마다 부르지 않는다). 턴 동안 늘어나기만 하고, 턴이 끝나면 코어가 쥔 값을 지운다
    fn turn_progress(&self, chars: u64) {
        let _ = chars;
    }

    /// CLI가 지금 모델·effort를 알렸다 (Claude `get_settings` 답의 `applied`: 띄울 때·이어 갈 때, spec을 보낸 뒤, 모델이나 권한 모드가
    /// 바뀐 신호 뒤). 코어가 세션 spec과 맞댄다 (`SessionInfo.spec.modelDiffers`·`effortDiffers`). `effort`: 그 칸을 알리지 않았으면 None
    fn settings_reported(&self, model: Option<&str>, effort: Option<Option<&str>>) {
        let _ = (model, effort);
    }
}

/// 사용량 한도로 끝난 턴 ([`AgentSink::usage_limited`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLimitHit {
    /// 한도가 풀리는 시각 (유닉스 초, CLI가 알린 값)
    pub resets_at: u64,
    /// 한도 종류 (Claude `rateLimitType`). 기록용
    pub limit_type: Option<String>,
    /// 그 CLI 자기 설정의 자동 이어 가기 (Claude `autoContinueAtUsageLimit`). 어느 설정 파일에도 없으면 None
    pub cli_setting: Option<bool>,
    /// 한도가 풀리면 보낼 글: 그 CLI가 자기 터미널에서 이어 갈 때 보내는 글 그대로
    pub continue_text: String,
}

/// CLI와 주고받은 줄 하나 (줄바꿈 없이, 주고받은 글 그대로)
#[derive(Debug, Clone, Copy)]
pub enum RawIo<'a> {
    /// porchr가 CLI 표준 입력에 쓴 줄과 그 입력을 보낸 주체
    In { line: &'a str, by: &'a Author },
    /// CLI 표준 출력 줄 (받은 바이트, 끝의 `\n`만 뺀다. UTF-8이 아니어도)
    Out(&'a [u8]),
    /// CLI 표준 에러 줄 (받은 바이트)
    Err(&'a [u8]),
}

/// 입력을 보낸 주체: 사용자(어느 클라이언트로), porchr 자신, 다른 세션의 에이전트(세션 우편함)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub by: InputBy,
    /// 사용자일 때: 그 클라이언트가 `core.hello`에서 알린 이름 그대로. hello를 하지 않은 연결이면 없다
    pub client: Option<String>,
    /// 다른 세션의 에이전트일 때: 보낸 세션 (여러 세션의 글을 한 턴에 묶었으면 맨 앞 글의 세션)
    pub session: Option<String>,
}

impl Author {
    pub fn user(client: Option<String>) -> Self {
        Self { by: InputBy::User, client, session: None }
    }

    /// porchr가 스스로 보낸 것 (`initialize`, `mcp_status`, 모르는 제어 요청의 답, 세션을 지울 때 턴 멈추기, 세션 제목 만들기,
    /// 띄운 뒤 이름 알리기)
    pub fn porchr() -> Self {
        Self { by: InputBy::Porchr, client: None, session: None }
    }

    /// 다른 세션의 에이전트가 보낸 것 (우편함의 글을 porchr가 전한다)
    pub fn agent(session: impl Into<String>) -> Self {
        Self { by: InputBy::Agent, client: None, session: Some(session.into()) }
    }
}

/// 답을 기다리는 권한 요청이나 질문 (코어 안쪽). 공개되는 부분과 어댑터만 쓰는 부분을 나눠 든다
#[derive(Debug, Clone)]
pub struct Pending {
    pub request_id: String,
    pub kind: PendingKind,
    pub agent_data: Value,
}

#[derive(Debug, Clone)]
pub enum PendingKind {
    Permission(PendingPermission),
    Elicitation(ElicitationRequest),
}

impl Pending {
    pub fn permission(&self) -> Option<&PendingPermission> {
        match &self.kind {
            PendingKind::Permission(p) => Some(p),
            PendingKind::Elicitation(_) => None,
        }
    }

    pub fn elicitation(&self) -> Option<&ElicitationRequest> {
        match &self.kind {
            PendingKind::Elicitation(e) => Some(e),
            PendingKind::Permission(_) => None,
        }
    }
}

/// 질문에 대한 답
#[derive(Debug, Clone)]
pub struct ElicitationAnswer {
    pub action: ElicitationAction,
    /// accept일 때: 속성 이름 → 값 (건너뛴 질문은 없다)
    pub content: BTreeMap<String, ElicitationValue>,
}

/// 권한 요청에 대한 답
#[derive(Debug, Clone)]
pub struct Answer {
    pub option: PermissionOption,
    /// 거절할 때 에이전트에게 보여 줄 말
    pub message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_modes_go_around_from_the_one_after_the_current() {
        let cycle = ["default", "acceptEdits", "plan", "bypassPermissions", "auto"];
        assert_eq!(next_in_cycle(&cycle, "default"), ["acceptEdits", "plan", "bypassPermissions", "auto"]);
        assert_eq!(next_in_cycle(&cycle, "plan"), ["bypassPermissions", "auto", "default", "acceptEdits"]);
        assert_eq!(next_in_cycle(&cycle, "auto"), ["default", "acceptEdits", "plan", "bypassPermissions"]);
        assert_eq!(next_in_cycle(&cycle, "dontAsk"), cycle, "차례 밖이면 다음은 맨 앞(default)");
        assert!(next_in_cycle(&[], "default").is_empty(), "차례가 없는 어댑터");
    }

    #[tokio::test]
    async fn an_answer_that_is_dropped_or_late_is_no_answer() {
        assert_eq!(wait_answer(answered(Ok(ControlReply::Renamed)), std::time::Duration::from_secs(1)).await, Ok(ControlReply::Renamed));
        let (tx, rx) = tokio::sync::oneshot::channel::<ControlResult>();
        drop(tx);
        assert_eq!(wait_answer(rx, std::time::Duration::from_secs(1)).await, Err(ControlError::NoAnswer), "채우지 못하고 버렸다");
        let (_tx, rx) = tokio::sync::oneshot::channel::<ControlResult>();
        assert_eq!(wait_answer(rx, std::time::Duration::from_millis(20)).await, Err(ControlError::NoAnswer), "제때 오지 않았다");
    }
}
