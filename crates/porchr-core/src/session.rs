//! 세션 하나: 저장, 상태, 기다리는 권한 요청, 에이전트 프로세스. [`AgentSink`]를 구현한다.

use crate::adapter::{AgentProcess, AgentSink, Pending, PendingKind, RawIo};
use crate::commands::CommandCache;
use crate::conversation::TurnText;
use crate::domain::state::Happening;
use crate::usage::UsageStore;
use crate::index::{Index, SessionRow};
use crate::store::{self, EventLog, EventReader, JsonlEventLog, SessionMeta};
use anyhow::Result;
use porchr_proto::{
    AgentLaunch, ContentChunk, Decision, ElicitationAction, ElicitationRequest, ElicitationResolved, Event, EventBody, PermissionRequest,
    PermissionResolved, RateLimit, SessionInfo, SessionState, SessionStatePatch, TitleSource, TurnEnded, TurnOpener,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, watch};

/// 세션 목록의 변화. 모든 연결에 알린다 (`sessions.changed`, `sessions.removed`). 한 채널로 보내서 순서가 지켜진다
#[derive(Debug, Clone)]
pub enum SessionChange {
    Updated(Box<SessionInfo>),
    /// 세션이 목록에서 없어졌다. 지우기로 없어졌으면 세션 폴더를 옮긴 곳 (`SessionRemoved.trashPath`)
    Removed { session_id: String, trash: Option<String> },
    /// 지우는 중인 세션을 지우지 못했다 (`sessions.delete_failed`, porchr#25): 표시를 푼 알림(`Updated`) 뒤에 보낸다
    DeleteFailed(porchr_proto::rpc::SessionDeleteFailed),
    /// 처음 실행 창의 답이 바뀌었다 (`setup.changed`)
    Setup(porchr_proto::SetupResult),
    /// 에이전트가 캔버스를 썼다 (`canvas.written`)
    Canvas(porchr_proto::rpc::CanvasWritten),
    /// 흐름이 생기거나 바뀌었다 (`flows.changed`)
    Flow(Box<porchr_proto::FlowInfo>),
    /// 흐름이 없어졌다 (`flows.removed`)
    FlowRemoved(String),
    /// 세션 트리의 폴더 차례가 바뀌었다 (`folders.changed`)
    Folders(porchr_proto::rpc::FolderOrder),
    /// 한 에이전트의 가장 최근 구독 사용률이 바뀌었다 (`usage.changed`)
    Usage(Box<porchr_proto::rpc::AgentUsage>),
    /// 한 에이전트 CLI의 상태(찾음·판·로그인)가 바뀌었다 (`agents.changed`)
    Agents(Box<porchr_proto::rpc::AgentStatus>),
    /// 설정 파일 `[[pinned]]`가 바뀌었다 (`pinned.changed`)
    Pinned(porchr_proto::rpc::PinnedResult),
}

/// 아직 모드를 정하지 않은 sub가 부모 때문에 뜰 모드
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ParentMode {
    /// 부모와 같은 에이전트: 자기 폴더·종류의 설정 파일 값이 없으면 부모의 모드 (None = 넘기지 않는다)
    Follow(Option<porchr_proto::EffectiveMode>),
    /// 다른 에이전트(이거나 다른 에이전트의 세션에서 이어진 부모): 자기 설정까지 보고 더 엄한 쪽으로 맞춘 모드
    Across(porchr_proto::EffectiveMode),
}

pub struct Session {
    pub id: String,
    pub agent: String,
    pub cwd: PathBuf,
    /// `cwd`의 실제 경로 (설정 파일 `[[defaults]]`의 폴더와 맞댄다). 열 때 한 번 푼다
    real_cwd: PathBuf,
    pub created_ts: u64,
    dir: PathBuf,
    inner: Mutex<Inner>,
    reader: Arc<dyn EventReader>,
    /// 세션마다 에이전트 프로세스는 하나만
    process: Mutex<Option<Box<dyn AgentProcess>>>,
    /// 지금까지 둔 프로세스의 수: 닫은 쪽이 "내가 닫은 그 프로세스"를 가린다 (그사이 새 프로세스가 뜰 수 있다). `process`를 쥔 채 바꾼다
    process_no: std::sync::atomic::AtomicU64,
    /// 질문 하나씩 (`Hub::prompt`): 두 연결이 같이 보내도 CLI를 두 번 띄우지 않는다
    pub(crate) prompt_lock: Mutex<()>,
    events_tx: broadcast::Sender<Event>,
    changes_tx: broadcast::Sender<SessionChange>,
    index: Arc<dyn Index>,
    commands: Arc<CommandCache>,
    /// 에이전트마다 가장 최근 구독 사용률 (모든 세션이 같이 쓴다, usage.rs)
    usage: Arc<UsageStore>,
    /// 이 세션이 마지막으로 낸 슬래시 명령 목록 (같은 목록을 또 쓰지 않는다. 코어가 다시 뜨면 비어 있다)
    last_commands: Mutex<Option<Vec<porchr_proto::AvailableCommand>>>,
    /// 설정 파일의 agent spec·권한 모드 기본값 (모든 세션이 같이 본다, 띄우기 전 `SessionInfo.spec`·`launchPermissionMode`의 조건 있는 층)
    spec_defaults: crate::spec::SpecDefaults,
    /// 설정 파일의 조건 없는 값·처음 실행 답으로 정할 권한 모드 (모든 세션이 같이 본다, 띄우기 전 `SessionInfo.launchPermissionMode`)
    launch_modes: crate::setup::LaunchModes,
    /// 아직 모드를 정하지 않은 sub가 띄울 때 따를 부모의 모드 (코어가 맞춘다: `Hub::refresh_sub_launch_modes`, 부모도 아직이면 부모가 처음 뜨면
    /// 넘길 모드). None = 부모를 모른다: 설정 파일·처음 실행 답으로
    parent_launch_mode: Mutex<Option<ParentMode>>,
    /// 에이전트가 알린 모델 목록 기억 (모든 세션이 같이 쓴다, spec.rs)
    models: Arc<crate::spec::ModelCache>,
    /// 에이전트 CLI의 상태 (모든 세션이 같이 쓴다, agents.rs): 모델 목록과 같이 온 로그인
    agents: Arc<crate::agents::AgentStatuses>,
    /// 이 세션이 마지막으로 낸 모델 목록 (같은 목록을 또 쓰지 않는다)
    last_models: Mutex<Option<Vec<porchr_proto::AgentModel>>>,
    /// 지웠나 (`session.delete`). 이 잠금 안에서 목록 알림·메타 저장·휴지통 옮기기를 해서,
    /// 지운 뒤 늦게 오는 상태 변화(프로세스가 끝나는 이벤트 등)가 세션을 되살리지 않게 한다
    removed: Mutex<bool>,
    /// 지우는 중이다 (`session.delete`를 받았고 뒤에서 지운다, porchr#25. `SessionInfo.deleting`). 코어가 세션 목록 잠금 안에서 켜고 끈다:
    /// 그 잠금 안에서 "목록에 있고 지우는 중이 아니다"를 보는 쪽(sub 만들기·`/clear` 가르기·흐름 넘기기)과 엇갈리지 않게.
    /// 메타(`session.json` `deleting`)에는 그 뒤에 적는다 ([`Self::save_deleting`])
    deleting: std::sync::atomic::AtomicBool,
    /// 검색 색인에 넣는 일은 한 번에 하나 (턴 끝과 코어 시작 따라잡기가 겹치지 않게, 지우기와도)
    search_lock: Mutex<()>,
    /// 사용자가 보낸 글 가운데 검색 색인에 아직 넣지 않은 것 (도는 턴의 질문: 색인은 턴이 끝나야 넣는다). 보낸 글 목록이 색인과 같이 읽고
    /// ([`Self::unindexed_prompts`]), 색인에 넣으면 뺀다. 코어가 다시 뜨면 비어 있다 (뜰 때 따라잡기가 기록에서 넣는다)
    unindexed_prompts: Mutex<Vec<crate::search::SearchDoc>>,
    /// 세션 우편함 (`inbox.jsonl`). `prompt_lock` 안, 쥔 채 턴을 연다 (잠금 차례는 `hub.rs` 머리 주석)
    inbox: Mutex<crate::inbox::Inbox>,
    /// 우편함에서 전하기를 기다리는 글 수 (`info()`가 우편함 잠금 없이 읽는다)
    queued: AtomicU32,
    /// 이번 턴에 에이전트가 낸 마지막 글 (서브에이전트 안쪽은 빼고)
    turn_text: Mutex<TurnText>,
    /// 도는 턴의 응답 길이 (porchr#8, 알림 `session.turn_progress`). 기록에 남기지 않는다. 턴이 시작하거나 쉼·끝남이 되면 비운다
    progress: watch::Sender<Option<u64>>,
    /// 마지막으로 끝난 턴. 코어가 다시 뜨면 비어 있고, 처음 물을 때 기록에서 찾는다
    last_result: Mutex<Option<porchr_proto::rpc::TurnResult>>,
    /// 이 코어에서 끝난 최근 턴들과 끝난 시각 (유닉스 밀리초), 오래된 차례. 기록에 따로 남기지 않는다 (원본은 이벤트 기록)
    recent_results: Mutex<std::collections::VecDeque<(porchr_proto::rpc::TurnResult, u64)>>,
    /// 이번 턴을 연 부모(이 sub를 띄운 세션)의 글이 있었다: 턴이 끝나면 마지막 글을 그 세션 우편함에 넣는다.
    /// 코어가 다시 뜰 때 그런 턴이 도중에 끊겼으면 여기에 남겨 코어가 `core_restarted`로 보고한다
    report_to: Mutex<Option<String>>,
    /// 이번 턴을 멈추라고 했다 (`session.cancel`): 거절하며 쓴 말을 보내지 않는다. 새 턴을 열면 지운다
    stopped: std::sync::atomic::AtomicBool,
    /// 지난 코어가 한도가 풀리길 기다리던 중에 꺼졌고, 그 일을 맡긴 부모가 있다 ([`Self::take_lost_wait`])
    lost_wait: std::sync::atomic::AtomicBool,
    /// 사용자가 프로세스를 닫았다 (`session.close`): 그 프로세스가 끝날 때까지 우편함 글을 전하지 않고, 끝나도 다시 띄우지 않는다
    pub(crate) closing: std::sync::atomic::AtomicBool,
    /// 이 세션이 단계인 흐름 (흐름 id, 단계 번호, 단계 이름). 원본은 흐름 파일이고 코어가 붙인다
    flow: Mutex<Option<(String, u32, String)>>,
    /// 사용량 한도 자동 이어 가기: 기다리기와 잇달아 이어 간 수. 코어가 다시 뜨면 비어 있다
    pub(crate) auto: Mutex<crate::hub::autocontinue::AutoState>,
    /// 지금 프로세스가 알린 셸 폴더와 그때의 마지막 seq (`Hub::file_suggestions`: 기록이 그대로인 동안 다시 쓴다). 띄울 때마다 지운다
    shell_cwd: Mutex<Option<(u64, String)>>,
    /// 띄우기를 막은 마지막 까닭 (다른 세션이 가졌다·기록이 없다·다른 곳에서 열렸다). 같은 까닭은 세션에 한 번만 남긴다.
    /// 띄우면 지운다
    launch_block: Mutex<Option<String>>,
    /// 지금 프로세스가 아는 에이전트 기록의 길이: 띄우기 바로 전의 길이, 그 뒤 보낼 때 바깥에서 더한 턴이
    /// 없었으면 그때의 길이. 그 뒤로 porchr 밖에서 더한 대화 턴이 있으면 보내기 전에 다시 띄운다. 모르면 없다 (보지 않는다)
    record_mark: Mutex<Option<u64>>,
    /// 권한 모드 바꾸기는 세션마다 하나씩 (`session.permission_mode.set`): 빨리 여러 번 눌러도 한 칸씩 간다
    pub(crate) mode_lock: tokio::sync::Mutex<()>,
    /// 이번 턴을 연 글 (사용자 글, 우편함·흐름 글은 틀 없는 글). 에이전트가 스스로 연 턴·이어 가는 턴은 없다. 첫 질문이면 CLI에 제목을 묻는다
    turn_prompt: Mutex<Option<String>>,
    /// 지금 프로세스와 세션 이름 맞추기. 알릴 이름 고르기·적기·보내기도 이 잠금 안에서 한 덩어리로 한다
    names: Mutex<NameSync>,
    /// CLI에 세션 제목 묻기: 첫 질문의 글, 묻는 중, 답을 받지 못한 수
    title_ask: Mutex<TitleAsk>,
    /// 멈춘 턴 되감기 (porchr#27): 이번 턴을 연 사용자 질문(`session.prompt`)과 그 뒤에 본 것. 다른 글로 연 턴·에이전트가 연 턴은 없다
    rewind: Mutex<Option<RewindCandidate>>,
    /// 되감기 답을 기다리는 잡아 두기 ([`RewindHold`]): 그 턴의 `turn_ended`는 남겼지만 쉼으로 두지 않는다 (그사이 다음 턴이 열리지 않게:
    /// 질문·우편함 글·이어 가기). 답을 받거나 받지 못하면 그 세대일 때만 쉼으로 ([`Self::end_rewind`]). 에이전트가 스스로 턴을 열거나
    /// 프로세스가 끝나거나 시간이 지나면 풀리고 그 까닭이 남는다: 그 뒤 온 늦은 답은 다른 잡아 두기를 건드리지 않는다. 이 잠금 안에서
    /// `turn_rewound`·쉼을 남기고, 턴을 열 때([`Self::reset_turn`])도 이 잠금을 지난다 (엇갈리지 않게)
    rewind_hold: Mutex<RewindHold>,
    /// 다음 잡아 두기의 세대
    rewind_gen: std::sync::atomic::AtomicU64,
    /// 잡아 두기가 있나 (`session.prompt`가 답을 기다린다, [`Self::rewind_settled`])
    rewind_waiting: watch::Sender<bool>,
    /// agent spec 보내기의 잡아 두기 (그 세대): 바꾼 모델·effort를 보내고 답을 받을 때까지 다음 턴을 열지 않는다 (한 턴이 한 spec으로
    /// 돌게: CLI는 처음 보는 모델을 서버에서 확인하느라 답이 늦을 수 있고, 그 전에 온 질문은 앞 모델로 돈다). 턴 끝에 잡았으면 그 턴의
    /// `turn_ended`를 남겨도 쉼으로 두지 않는다 (되감기 잡아 두기와 같다). 에이전트가 스스로 턴을 열거나 프로세스가 끝나면 풀린다
    spec_hold: Mutex<Option<u64>>,
    spec_gen: std::sync::atomic::AtomicU64,
    /// spec 잡아 두기가 있나 (`session.prompt`가 기다린다, [`Self::spec_settled`])
    spec_waiting: watch::Sender<bool>,
}

/// 되감기 답을 기다리는 잡아 두기 (porchr#27)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum RewindHold {
    #[default]
    None,
    /// 이 세대의 답을 기다린다
    Held(u64),
    /// 답 전에 풀렸다: 그 세대와 까닭, 그 뒤 턴이 열렸나
    Released { gen: u64, why: RewindRelease, turn_opened: bool },
}

/// 되감기 답 전에 잡아 두기가 풀린 까닭
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RewindRelease {
    /// 에이전트가 스스로 턴을 열었다
    AgentTurn,
    /// 프로세스가 끝났다 (닫기·지우기: claude는 받아 둔 요청에 답한 뒤 끝날 수 있다)
    Exited,
    /// 답이 제때 오지 않았다
    TimedOut,
}

/// 되감기 답이 어디에 닿았나 ([`Session::end_rewind`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RewindEnd {
    /// 잡아 두기를 풀며 받았다 (되감았으면 `turn_rewound`를 남겼다, 쉼이 됐다)
    InTime,
    /// 프로세스가 끝나 풀린 뒤에 왔지만 그 뒤 턴이 열리지 않았다: 되감았으면 `turn_rewound`를 남겼다
    AfterExit,
    /// 늦었다: 남기지 않았다. 시간이 지나 풀렸고 그 뒤 턴이 열리지 않았으면 `TimedOut`, 아니면(다음 턴이 열렸다) `NextTurn`
    Late(RewindLate),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RewindLate {
    NextTurn,
    TimedOut,
}

/// 되감을 수 있는 턴 (porchr#27): 사용자가 `session.prompt`로 연 턴
#[derive(Debug, Clone)]
pub(crate) struct RewindCandidate {
    /// 그 글의 `user_message_chunk`의 seq
    pub prompt_seq: u64,
    /// porchr가 에이전트에 보낸 그 글
    pub text: String,
    /// 그 글 뒤 에이전트의 글·도구 호출(또는 대화에 든 다른 글)이 왔다: 되감지 않는다
    pub spoiled: bool,
    /// 사용자가 되돌려 받아도 된다며 멈췄다 (`session.cancel`의 `allowRewind`): 그 사용자. 마지막 멈추기의 값
    pub allowed_by: Option<crate::adapter::Author>,
}

/// 잠금 안에서 남긴 이벤트 하나와 잠금 밖에서 할 일 ([`Session::emit_all`])
struct Appended {
    ev: Option<Event>,
    state_changed: bool,
    mode_changed: bool,
    tokens_changed: bool,
    /// 세션 목록에 보이는 값이 바뀌었다 (백그라운드 작업 수, 압축 횟수): 상태가 바뀌지 않았어도 목록에 알린다
    listed_changed: bool,
    /// 압축 횟수가 늘었다: 메타에 쓴다
    compactions_changed: bool,
    /// 목록에 알릴 세션 정보: 바꾼 잠금 안에서 뜬 것
    listed: Option<Box<SessionInfo>>,
}

/// 지금 프로세스와 세션 이름 맞추기
#[derive(Debug, Default)]
struct NameSync {
    /// 보냈고 아직 답을 받지 못한 이름: CLI가 답 앞에 알리는(`session_title_changed`) 그 이름은 되돌림이다
    sent: Vec<String>,
    /// 이 프로세스를 띄울 때 CLI에 알려 둔 이름 (`agentTitle`). 질문 없이 끝난 새 대화면 그 뒤 알린 것은 남지 않아(Claude Code는 첫 턴이
    /// 돌 때 기록을 쓴다, 2.1.323으로 확인) 이것으로 되돌린다
    at_launch: Option<String>,
    /// 이어가기로 띄웠고 porchr에서 바꾼 이름이 아직 CLI에 가지 않았다: CLI가 이어 온 이름을 알릴 때까지(잠깐) 알리기를 미룬다
    awaiting_resume: bool,
    /// 미루는 동안 CLI가 알린 이름
    heard: Option<String>,
}

/// CLI에 세션 제목 묻기
#[derive(Debug, Default)]
struct TitleAsk {
    /// 첫 질문의 글 (앞 4000글자): 그 턴이 한도·오류로 끝났거나 답을 받지 못해 다음 턴 끝에 다시 물을 때 쓴다. 코어가 다시 뜨면 비어 있다
    /// (그때는 다음 질문의 글)
    description: Option<String>,
    /// 물었고 답을 기다린다
    asking: bool,
    /// 제목을 받지 못한 수: 답이 없었다·오류·제목 없음(null) ([`TITLE_TRIES`]가 되면 그만 묻는다)
    failures: u32,
    /// 마지막으로 물은 때의 턴 번호
    asked_turn: u64,
    /// 이 턴의 글에 CLI가 제목 없음(null)으로 답했다: 그 턴 끝에는 다시 묻지 않고 다음 질문의 글로 묻는다
    null_turn: Option<u64>,
}

/// CLI에 제목을 묻는 수: 제목을 받지 못하면(답이 없었다·오류는 같은 글로, 제목 없음은 다음 질문의 글로) 다시 묻는다
pub const TITLE_TRIES: u32 = 3;

/// CLI에 물을 제목 글의 길이 (글자, 넘으면 앞부분만)
const TITLE_DESCRIPTION_MAX: usize = 4000;

/// 슬래시 명령뿐인 질문인가 (`/effort low`, `/clear`): 첫 낱말이 `/이름`이다 (`/tmp/a.txt 봐줘` 같은 경로는 아니다)
fn is_slash_command(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or_default();
    first.strip_prefix('/').is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// 기억해 두는 최근 턴 결과 수 (`session.wait`가 기다리는 동안 끝난 턴을 모두 준다)
const RECENT_RESULTS_MAX: usize = 32;

/// 색인에 아직 넣지 않은 보낸 글을 이만큼까지 둔다 (보낸 글 목록이 한 번에 주는 가장 많은 수)
const UNINDEXED_PROMPTS_MAX: usize = 1000;
/// 보낸 글의 그림을 찾을 때 한 번에 읽는 이벤트 수 ([`Session::prompt_images`]: 그림이 더 이어지면 다음 쪽)
const PROMPT_IMAGES_PAGE: u64 = 32;

struct Inner {
    log: Box<dyn EventLog>,
    state: SessionState,
    meta: SessionMeta,
    pending: BTreeMap<String, Pending>,
    /// 마지막 이벤트 시각 (밀리초). 열 때는 이벤트 파일의 수정 시각
    updated_ts: u64,
    /// 이 코어에서 낸 에이전트 상태(`session_state`의 `state` 밖의 칸)를 합친 것, 마지막 사용률, 마지막 실행 기록.
    /// `/clear`로 가른 새 세션의 머리줄·에이전트 줄을 채운다. 코어가 다시 뜨면 비어 있다 (그때는 프로세스도 없다)
    agent_state: SessionStatePatch,
    rate: Option<RateLimit>,
    launch: Option<AgentLaunch>,
    /// 지금 프로세스의 권한 모드: CLI가 알린 마지막 모드(`session_state.permissionMode`: `initialize` 답, `status`, 바꾸기 답).
    /// 아직 알리지 않았으면 없다. 띄울 때마다 지운다
    cli_mode: Option<String>,
    /// 띄울 때만 모드를 정하는 에이전트에서 사용자가 막 고른 모드 (CLI의 이름, [`Session::choose_permission_mode`]). 그 모드로 새 프로세스를
    /// 띄울 때까지 있다: 그동안 앞 프로세스가 알린 다른 모드는 받지 않는다
    chosen_mode: Option<String>,
    /// 지금 프로세스를 띄울 때 넘긴 권한 모드 (CLI가 아직 알리지 않았을 때)
    launch_mode: Option<String>,
    /// 턴이 도는 동안 바꿔서 아직 보내지 않은 spec 칸 (`SessionInfo.spec.pending`)
    spec_pending: Option<crate::spec::PendingSpec>,
    /// 지금 프로세스가 마지막으로 알린 모델·effort ([`AgentSink::settings_reported`]). 띄울 때마다 지운다
    reported: Option<Reported>,
    /// 맞대기 결과 (`SessionInfo.spec.modelDiffers`·`effortDiffers`)
    model_differs: bool,
    effort_differs: bool,
    /// 지금 턴 또는 이 코어에서 마지막으로 열린 턴: 누가 열었나, 끝났으면 어떻게 (`SessionInfo.turn`). 상태와 같은 잠금에 둔다: 턴이 끝나
    /// 쉼을 알리는 목록에 그 턴의 끝이 들게
    turn: Option<porchr_proto::TurnInfo>,
    /// 쉬는 동안 마지막 백그라운드 작업이 끝난 때. 턴을 열면 지운다 ([`Session::tasks_just_ended`])
    tasks_ended: Option<std::time::Instant>,
}

/// 쉬는 세션의 마지막 백그라운드 작업이 끝난 뒤 이만큼은 에이전트가 스스로 턴을 열 수 있다고 본다: 작업 목록은 바로 비지만 턴은 첫 글이 올 때
/// 열린다 (Claude Code에서 73번 재니 가운데 값 2.4초, 가장 긴 것 7.8초)
const TASKS_ENDED_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// 에이전트가 알린 모델·effort (`effort`: 그 칸을 알리지 않았으면 None, effort가 없다고 알렸으면 Some(None))
#[derive(Debug, Clone, Default, PartialEq)]
struct Reported {
    model: Option<String>,
    effort: Option<Option<String>>,
}

pub struct Channels {
    pub events: broadcast::Sender<Event>,
    pub changes: broadcast::Sender<SessionChange>,
    /// 에이전트가 낸 슬래시 명령 목록을 기억한다 (commands.rs)
    pub commands: Arc<CommandCache>,
    /// 에이전트마다 가장 최근 구독 사용률을 모은다 (usage.rs)
    pub usage: Arc<UsageStore>,
    /// 설정 파일의 agent spec 기본값 (모든 세션)
    pub spec_defaults: crate::spec::SpecDefaults,
    /// 설정 파일·처음 실행 답으로 정할 권한 모드 (모든 세션)
    pub launch_modes: crate::setup::LaunchModes,
    /// 에이전트 CLI의 상태와 에이전트가 알린 모델 목록 기억 (agents.rs, spec.rs)
    pub agents: Arc<crate::agents::AgentStatuses>,
}

impl Session {
    pub fn open(mut meta: SessionMeta, dir: PathBuf, ch: &Channels, index: Arc<dyn Index>) -> Result<Arc<Self>> {
        // 더 새 코어가 적은 모르는 출처는 없는 것으로 (보내지도, `unknown`으로 다시 적지도 않는다)
        if meta.title_source == Some(TitleSource::Unknown) {
            meta.title_source = None;
        }
        let (log, reader) = JsonlEventLog::open(&dir, &meta.session_id, index.clone())?;
        let file_ts = std::fs::metadata(dir.join("events.jsonl"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64);
        // 코어가 다시 떴을 때 프로세스는 없다. 한 번이라도 띄웠으면 exited로 둔다
        let state = if meta.started { SessionState::Exited } else { SessionState::Idle };
        let started = meta.started;
        // 지난 코어가 턴 도중에 죽었는지는 마지막 턴만 읽어서 본다 (권한 요청은 턴을 넘어가지 않는다)
        let last_turn = if started { reader.read_after(meta.turn_start_seq.saturating_sub(1))? } else { vec![] };
        // 세션의 토큰 합 (porchr#28): 지난 코어가 턴 끝을 남긴 뒤 session.json을 쓰기 전에 꺼졌으면 그 턴 끝(`tokensSeq` 뒤)을 마저 더한다.
        // 보통은 마지막 턴 안이라 읽은 것으로 본다. 다 세지 않은 세션(`tokensFilled`가 없다)은 코어가 원본에서 채운 뒤에 연다 (`Hub::load`)
        if started && meta.tokens_filled {
            let tail_from = meta.turn_start_seq.saturating_sub(1);
            let after = if meta.tokens_seq >= tail_from {
                None
            } else {
                // 읽지 못하면 세션은 그대로 연다 (다음에 코어가 뜰 때 다시)
                reader.read_after(meta.tokens_seq).map_err(|e| plog!("{}", t!("session.tokens_catch_up_failed", id = meta.session_id, error = format!("{e:#}")))).ok()
            };
            let skipped = after.is_none() && meta.tokens_seq < tail_from;
            if !skipped && crate::tokens::catch_up(&mut meta, after.as_deref().unwrap_or(&last_turn)) {
                if let Err(e) = store::write_meta(&dir, &meta) {
                    plog!("{}", t!("session.meta_save_failed", id = meta.session_id, error = format!("{e:#}")));
                }
            }
        }
        // 압축 횟수: 센 뒤 session.json을 쓰기 전에 꺼졌으면 마지막 턴에서 그 뒤의 압축 줄을 마저 센다 (압축은 턴 안에서 난다).
        // 다 세지 않은 세션은 코어가 이벤트에서 채운 뒤에 연다 (`Hub::load`)
        if started && meta.compactions_filled && crate::compactions::catch_up(&mut meta, &last_turn) {
            if let Err(e) = store::write_meta(&dir, &meta) {
                plog!("{}", t!("session.meta_save_failed", id = meta.session_id, error = format!("{e:#}")));
            }
        }
        // 마지막 활동 시각: 마지막 턴부터 (띄운 적 없는 세션은 이벤트가 적어 다 읽는다). 이름 바꾸기는 빼고 본다
        let updated_ts = if started {
            last_activity(&last_turn, file_ts, meta.created_ts)
        } else {
            last_activity(&reader.read_after(0).unwrap_or_default(), file_ts, meta.created_ts)
        };
        let inbox_dir = dir.clone();
        let deleting = meta.deleting;
        let s = Arc::new(Self {
            id: meta.session_id.clone(),
            agent: meta.agent.clone(),
            cwd: meta.cwd.clone(),
            real_cwd: crate::spec::real_path(&meta.cwd),
            created_ts: meta.created_ts,
            dir,
            inner: Mutex::new(Inner {
                log: Box::new(log),
                state,
                meta,
                pending: BTreeMap::new(),
                updated_ts,
                agent_state: SessionStatePatch::default(),
                rate: None,
                launch: None,
                cli_mode: None,
                chosen_mode: None,
                launch_mode: None,
                spec_pending: None,
                reported: None,
                model_differs: false,
                effort_differs: false,
                turn: None,
                tasks_ended: None,
            }),
            reader,
            process: Mutex::new(None),
            process_no: Default::default(),
            prompt_lock: Mutex::new(()),
            events_tx: ch.events.clone(),
            changes_tx: ch.changes.clone(),
            index,
            commands: ch.commands.clone(),
            usage: ch.usage.clone(),
            last_commands: Mutex::new(None),
            spec_defaults: ch.spec_defaults.clone(),
            launch_modes: ch.launch_modes.clone(),
            parent_launch_mode: Mutex::new(None),
            models: ch.agents.models().clone(),
            agents: ch.agents.clone(),
            last_models: Mutex::new(None),
            removed: Mutex::new(false),
            deleting: std::sync::atomic::AtomicBool::new(deleting),
            search_lock: Mutex::new(()),
            unindexed_prompts: Mutex::new(Vec::new()),
            inbox: Mutex::new(crate::inbox::Inbox::load(&inbox_dir)),
            queued: AtomicU32::new(0),
            turn_text: Mutex::new(TurnText::default()),
            progress: watch::channel(None).0,
            last_result: Mutex::new(None),
            recent_results: Mutex::new(Default::default()),
            report_to: Mutex::new(None),
            stopped: Default::default(),
            lost_wait: Default::default(),
            closing: std::sync::atomic::AtomicBool::new(false),
            flow: Mutex::new(None),
            auto: Mutex::new(Default::default()),
            shell_cwd: Default::default(),
            launch_block: Default::default(),
            record_mark: Default::default(),
            mode_lock: Default::default(),
            turn_prompt: Default::default(),
            names: Default::default(),
            title_ask: Default::default(),
            rewind: Default::default(),
            rewind_hold: Mutex::new(RewindHold::None),
            rewind_gen: Default::default(),
            rewind_waiting: watch::channel(false).0,
            spec_hold: Mutex::new(None),
            spec_gen: Default::default(),
            spec_waiting: watch::channel(false).0,
        });
        s.restore_holds();
        s.queued.store(s.inbox.lock().unwrap().queued() as u32, Ordering::SeqCst);
        if started {
            let (last_state, open_requests) = scan_turn(&last_turn);
            if last_state.is_some_and(|x| x.in_turn()) {
                // 끊긴 턴: 그 턴의 마지막 글을 결과로, 부모의 글로 연 sub 턴이면 코어가 뜬 뒤 보고한다
                let mut text = TurnText::default();
                for e in &last_turn {
                    text.feed(&e.body);
                }
                *s.turn_text.lock().unwrap() = text;
                let parent = s.inner.lock().unwrap().meta.spawned_by.clone();
                let opened_by_parent = parent.as_ref().is_some_and(|p| {
                    last_turn.iter().any(|e| matches!(&e.body, EventBody::SessionMessage(m) if m.kind == porchr_proto::SessionMessageKind::Message && &m.from_session_id == p))
                });
                // 부모의 일을 이어 에이전트가 스스로 연 턴이나 한도 뒤 이어 간 턴도 (다른 세션의 글로 연 턴은 아니다)
                let by_letter = last_turn.iter().any(|e| matches!(&e.body, EventBody::SessionMessage(_)) || from_another_cli_session(&e.body));
                *s.report_to.lock().unwrap() = if opened_by_parent { parent } else { s.working_for().filter(|_| !by_letter) };
            }
            s.close_interrupted(last_state, open_requests);
            // 지난 코어가 한도가 풀리길 기다리던 중이었다: 기다리기는 되살리지 않는다 (Claude Code와 같다)
            let last_auto = last_turn.iter().rev().find_map(|e| if let EventBody::AutoContinue(a) = &e.body { Some(a.clone()) } else { None });
            if let Some(a) = last_auto.filter(|a| a.state == porchr_proto::AutoContinueState::Waiting) {
                s.lost_wait.store(s.working_for().is_some(), Ordering::SeqCst);
                s.emit(EventBody::AutoContinue(porchr_proto::AutoContinue {
                    state: porchr_proto::AutoContinueState::Stopped,
                    continue_at: None,
                    attempt: None,
                    reason: Some(porchr_proto::AutoContinueStop::CoreRestarted),
                    ..a
                }));
            }
        }
        s.put_index_row();
        Ok(s)
    }

    /// 지난 코어가 턴 도중에 죽었으면 그 턴을 닫는다. 붙어 있던 UI가 다시 붙으면 이 이벤트로 화면이 맞춰진다
    fn close_interrupted(&self, last_state: Option<SessionState>, open_requests: Vec<(String, bool)>) {
        for (request_id, is_elicitation) in open_requests {
            self.emit(closed_event(request_id, is_elicitation, "core", &t!("session.closed_core_restarted")));
        }
        if last_state.is_some_and(|s| s.in_turn()) {
            plog!("{}", t!("session.turn_interrupted", id = self.id));
            self.emit(EventBody::TurnEnded(TurnEnded::new("core_restarted", true)));
        }
        // 원본에 남은 마지막 상태에서 바꾼다 (메모리의 상태는 그 원본에서 읽은 것이다)
        if let Some(to) = last_state.and_then(|s| crate::domain::state::next(s, Happening::CoreRestarted)) {
            self.emit(EventBody::SessionState(SessionStatePatch::state(to)));
        }
    }

    fn put_index_row(&self) {
        if *self.removed.lock().unwrap() {
            return;
        }
        let row = {
            let g = self.inner.lock().unwrap();
            SessionRow {
                session_id: self.id.clone(),
                agent: self.agent.clone(),
                cwd: self.cwd.to_string_lossy().into_owned(),
                created_ts: self.created_ts,
                state: g.state.name().into(),
                last_seq: g.log.last_seq(),
            }
        };
        if let Err(e) = self.index.put_session(&row) {
            plog!("{}", t!("store.index_write_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    pub fn info(&self) -> SessionInfo {
        let flow = self.flow.lock().unwrap().clone();
        let g = self.inner.lock().unwrap();
        self.info_of(&g, flow)
    }

    /// [`Self::info`]: `inner`를 쥔 채 (흐름 칸은 그 전에 읽은 것)
    fn info_of(&self, g: &Inner, flow: Option<(String, u32, String)>) -> SessionInfo {
        let step = flow.as_ref().map(|f| f.1);
        let (title, title_source) = shown_title(&g.meta);
        SessionInfo {
            session_id: self.id.clone(),
            agent: self.agent.clone(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            state: g.state,
            last_seq: g.log.last_seq(),
            created_ts: self.created_ts,
            started: g.meta.started,
            permission_mode: g.meta.permission_mode.clone(),
            pending_permissions: g.pending.values().filter_map(|p| p.permission().cloned()).collect(),
            pending_elicitations: g.pending.values().filter_map(|p| p.elicitation().map(ElicitationRequest::pending)).collect(),
            title,
            title_source,
            order: Some(g.meta.order.unwrap_or(self.created_ts)),
            updated_ts: Some(g.updated_ts),
            cleared_from: g.meta.cleared_from.clone(),
            cleared_to: g.meta.cleared_to.clone(),
            agent_session_id: g.meta.agent_session_id.clone(),
            forked_from: g.meta.forked_from.clone(),
            adopted_from: g.meta.adopted_from.clone(),
            forked_to: g.meta.forked_to.clone(),
            parent_session_id: g.meta.parent_session_id.clone(),
            spawned_by: g.meta.spawned_by.clone(),
            queued_messages: self.queued.load(Ordering::SeqCst),
            flow_id: flow.as_ref().map(|f| f.0.clone()),
            flow_step: flow.as_ref().map(|f| f.1),
            flow_step_name: flow.map(|f| f.2),
            deleting: self.deleting(),
            tokens: g.meta.tokens.clone(),
            spec: self.agent_spec_of(&g, step),
            launch_permission_mode: self.launch_permission_mode_of(&g, step),
            // 아직 띄우지 않은 fork의 것은 앞 세션이 알린 모드다 (대화 id를 받기 전)
            agent_permission_mode: g.meta.agent_permission_mode.clone().filter(|_| {
                let forked = g.meta.forked_from.is_some() || g.meta.adopted_from.as_ref().is_some_and(|a| a.fork);
                g.meta.started && !(forked && g.meta.agent_session_id.is_none())
            }),
            turn: g.turn.clone(),
            background_task_count: background_task_count(&g),
            compactions: g.meta.compactions,
        }
    }

    /// 아직 모드를 정하지 않았으면 지금 처음 띄울 때 넘길 모드와 정한 곳 (코어가 띄울 때와 같은 길: 설정 파일의 조건 있는 항목, sub는
    /// 부모의 모드(부모도 아직이면 부모가 처음 뜨면 넘길 모드), 아니면 설정 파일의 조건 없는 값 → 처음 실행 답. 부모가 다른 에이전트면 더 엄한 쪽). 정했거나 넘기지 않거나 띄울 때
    /// 거절되면 없다
    fn launch_permission_mode_of(&self, g: &Inner, step: Option<u32>) -> Option<porchr_proto::EffectiveMode> {
        if !undecided(&g.meta) {
            return None;
        }
        let parent = self.parent_launch_mode.lock().unwrap().clone().filter(|_| g.meta.parent_session_id.is_some());
        if let Some(ParentMode::Across(m)) = parent {
            return Some(m);
        }
        let kind = kind_of(&g.meta, step);
        if let Some(mode) = self.spec_defaults.conditional(&self.agent, &self.real_cwd, kind).permission_mode {
            return Some(porchr_proto::EffectiveMode { mode, origin: porchr_proto::ValueOrigin::Config });
        }
        match parent {
            Some(ParentMode::Follow(m)) => m,
            _ => self.launch_modes.get(&self.agent),
        }
    }

    /// 아직 모드를 정하지 않았으면 지금 처음 띄울 때 넘길 모드 (`SessionInfo.launchPermissionMode`)
    pub fn launch_permission_mode(&self) -> Option<porchr_proto::EffectiveMode> {
        let step = self.flow_step();
        let g = self.inner.lock().unwrap();
        self.launch_permission_mode_of(&g, step)
    }

    /// 흐름의 단계 번호 (흐름 단계가 아니면 None). 잠금 차례 `flow → inner`대로 `inner`를 잡기 전에 읽는다
    fn flow_step(&self) -> Option<u32> {
        self.flow.lock().unwrap().as_ref().map(|f| f.1)
    }

    /// 아직 모드를 정하지 않은 sub가 띄울 때 따를 부모의 모드를 적는다 (`Hub::parent_mode`의 값). 바뀌었나
    pub(crate) fn set_parent_launch_mode(&self, m: Option<ParentMode>) -> bool {
        let mut g = self.parent_launch_mode.lock().unwrap();
        if *g == m {
            return false;
        }
        *g = m;
        true
    }

    /// 보이는 spec: 정했으면 세션에 남긴 값, 아직이면 세션에서 고른 값과 띄울 때 쓸 설정 파일 값. 비면 없다
    fn agent_spec_of(&self, g: &Inner, step: Option<u32>) -> Option<porchr_proto::AgentSpec> {
        let f = self.shown_spec_of(g, step);
        let pending = g.spec_pending.as_ref();
        let spec = porchr_proto::AgentSpec {
            model: f.model.as_ref().map(|(v, _)| v.clone()),
            model_origin: f.model.as_ref().map(|(_, o)| *o),
            effort: f.effort.as_ref().map(|(v, _)| v.clone()),
            effort_origin: f.effort.as_ref().map(|(_, o)| *o),
            pending: pending.is_some(),
            // 아직 보내지 않은 칸은 맞대지 않는다 (CLI는 아직 앞 값이다)
            model_differs: g.model_differs && pending.is_none_or(|p| p.model.is_none()),
            effort_differs: g.effort_differs && pending.is_none_or(|p| p.effort.is_none()),
        };
        (!spec.is_empty()).then_some(spec)
    }

    fn shown_spec_of(&self, g: &Inner, step: Option<u32>) -> crate::spec::SpecFields {
        let f = crate::spec::SpecFields::of(&g.meta);
        if crate::spec::decided(&g.meta) {
            f
        } else {
            f.with_defaults(&self.spec_defaults.own(&self.agent, &self.real_cwd, kind_of(&g.meta, step)))
        }
    }

    /// `cwd`의 실제 경로 (열 때 푼 것)
    pub fn real_cwd(&self) -> &std::path::Path {
        &self.real_cwd
    }

    /// 세션 종류 (`[[defaults]]`의 `kind`): 부모가 있으면 sub, 흐름이 넘겨 만든 단계(2단계부터)면 흐름 단계, 아니면 main
    pub fn kind(&self) -> crate::config::SessionKind {
        let step = self.flow_step();
        kind_of(&self.inner.lock().unwrap().meta, step)
    }

    /// 세션의 agent spec (`SessionInfo.spec`과 같다, 비면 빈 것)
    pub fn agent_spec(&self) -> porchr_proto::AgentSpec {
        let step = self.flow_step();
        let g = self.inner.lock().unwrap();
        self.agent_spec_of(&g, step).unwrap_or_default()
    }

    /// 지금 보이는 spec 칸 (정하지 않았으면 설정 파일 값까지)
    pub fn shown_spec(&self) -> crate::spec::SpecFields {
        let step = self.flow_step();
        let g = self.inner.lock().unwrap();
        self.shown_spec_of(&g, step)
    }

    /// 흐름의 다음 단계가 물려받을 spec ([`crate::spec::SpecFields::for_next_step`])
    pub fn next_step_spec(&self) -> crate::spec::SpecFields {
        let unpicked = self.unpicked_spec().map(|u| crate::spec::SpecFields::of_spec(&u));
        self.shown_spec().for_next_step(unpicked.as_ref())
    }

    /// 앞 단계의 에이전트가 고르지 않았으면 썼을 spec (세션 메타 `unpickedSpec`)
    pub fn unpicked_spec(&self) -> Option<porchr_proto::AgentSpec> {
        self.inner.lock().unwrap().meta.unpicked_spec.clone()
    }

    /// 세션에 남긴 spec 칸 (설정 파일 값은 정한 뒤에만)
    pub fn spec_fields(&self) -> crate::spec::SpecFields {
        crate::spec::SpecFields::of(&self.inner.lock().unwrap().meta)
    }

    /// spec을 정했나 (설정 파일 값을 세션에 남겼나, 띄운 적이 있나)
    pub fn spec_decided(&self) -> bool {
        crate::spec::decided(&self.inner.lock().unwrap().meta)
    }

    /// 띄울 때 넘길 spec: 정했으면 세션 값, 아직이면 세션에서 고른 값과 `defaults`(띄울 때 읽은 설정 파일 값)
    pub fn launch_spec(&self, defaults: &crate::spec::SpecDefault) -> crate::spec::SpecFields {
        let g = self.inner.lock().unwrap();
        let f = crate::spec::SpecFields::of(&g.meta);
        if crate::spec::decided(&g.meta) {
            f
        } else {
            f.with_defaults(defaults)
        }
    }

    /// 아직 정하지 않았으면 지금 정해 남긴다 (sub를 만들 때 부모: 설정 파일 값). 정한 spec
    pub fn decide_spec_now(&self, defaults: &crate::spec::SpecDefault) -> Result<crate::spec::SpecFields> {
        let (f, changed) = {
            let mut g = self.inner.lock().unwrap();
            if crate::spec::decided(&g.meta) {
                (crate::spec::SpecFields::of(&g.meta), false)
            } else {
                let f = crate::spec::SpecFields::of(&g.meta).with_defaults(defaults);
                f.write(&mut g.meta);
                g.meta.spec_decided = Some(true);
                (f, true)
            }
        };
        if changed {
            self.save_meta()?;
            self.notify_changed();
        }
        Ok(f)
    }

    /// 턴 끝에 보내려던 spec 칸(`p`)을 보낼 프로세스가 없다: 다음에 띄울 때 실행 인자로 간다고 대화에 남긴다 (`requested`·`next_launch`·
    /// by core: 열린 "턴 끝에 바뀜" 줄을 UI가 닫는다). 값은 지금 세션의 spec
    pub(crate) fn note_spec_next_launch(&self, p: &crate::spec::PendingSpec) {
        let f = self.spec_fields();
        self.emit(EventBody::AgentSpec(porchr_proto::AgentSpecChanged {
            phase: porchr_proto::SpecPhase::Requested,
            spec: porchr_proto::SpecValues {
                model: p.model.as_ref().and(f.model().map(String::from)),
                effort: p.effort.as_ref().and(f.effort().map(String::from)),
                permission_mode: None,
            },
            previous: None,
            by: Some("core".into()),
            delivery: Some(porchr_proto::SpecDelivery::NextLaunch),
            reported: None,
            model_differs: false,
            effort_differs: false,
            failed: vec![],
            error: None,
        }));
    }

    /// 흐름의 단계로 붙인다 (없으면 뗀다). 바뀌었으면 목록에 알린다
    pub fn set_flow(&self, tag: Option<(String, u32, String)>) {
        let changed = {
            let mut g = self.flow.lock().unwrap();
            let changed = *g != tag;
            *g = tag;
            changed
        };
        if changed {
            self.notify_changed();
        }
    }

    /// 목록에 알린다 (`sessions.changed`: spec을 바꿨다 등)
    pub(crate) fn changed(&self) {
        self.notify_changed();
    }

    pub(crate) fn notify_changed(&self) {
        // 보내는 잠금 안에서 뜬다: 어느 스레드가 늦게 보내든 마지막 알림이 지금 값이다
        let removed = self.removed.lock().unwrap();
        if !*removed {
            let _ = self.changes_tx.send(SessionChange::Updated(Box::new(self.info())));
        }
    }

    /// 바꾼 잠금 안에서 뜬 세션 정보(`snapshot`)를 목록에 알린다 (지운 세션이면 알리지 않는다). 그사이 다른 스레드가 값을 바꿨으면(다음
    /// 턴을 열었다 등) 지금 값을 한 번 더 보낸다: 바뀜(쉼 = 턴 끝)도 빠지지 않고, 마지막 알림은 지금 값이다 ([`Self::notify_changed`]와 같다)
    fn send_changed(&self, snapshot: Box<SessionInfo>) {
        let removed = self.removed.lock().unwrap();
        if *removed {
            return;
        }
        let now = self.info();
        let stale = now != *snapshot;
        let _ = self.changes_tx.send(SessionChange::Updated(snapshot));
        if stale {
            let _ = self.changes_tx.send(SessionChange::Updated(Box::new(now)));
        }
    }

    /// 메타를 저장한다: `removed` 잠금 안에서 `inner`의 지금 메타를 복사해 쓴다. 저장이 한 줄로 서서, 먼저 복사해 둔 낡은 메타가 나중에
    /// 써져 그사이 다른 쪽이 고친 칸을 되돌리는 일이 없다. `removed → inner`는 [`Self::notify_changed`]와 같다 (잠금 차례는 `hub.rs` 머리 주석):
    /// `inner`를 쥔 채 부르지 않는다. 지운 세션이면 저장하지 않는다 (옛 폴더를 다시 만들지 않게)
    fn save_meta(&self) -> Result<()> {
        self.save_meta_or(|_| {})
    }

    /// [`Self::save_meta`]. 쓰지 못하면 같은 잠금 안에서 `revert`로 메모리를 되돌린다 (되돌리기 전의 메타를 다른 저장이 쓰지 않게)
    fn save_meta_or(&self, revert: impl FnOnce(&mut SessionMeta)) -> Result<()> {
        let removed = self.removed.lock().unwrap();
        if *removed {
            return Ok(());
        }
        let meta = self.inner.lock().unwrap().meta.clone();
        let written = store::write_meta(&self.dir, &meta);
        if written.is_err() {
            revert(&mut self.inner.lock().unwrap().meta);
        }
        written
    }

    /// 세션 폴더를 `dest`로 옮기고 지운 세션으로 표시한다 (`sessions.removed`는 코어가 목록에서 뺀 뒤에 알린다).
    /// 옮긴 `session.json`에서는 지우는 중 표시를 지운다: 휴지통에서 되돌린 세션을 다음 코어가 다시 지우지 않게.
    /// 열린 파일은 옮긴 뒤에도 그 파일에 쓴다 (같은 파일 시스템 안의 rename)
    pub fn move_to_trash(&self, dest: &Path) -> Result<()> {
        let mut removed = self.removed.lock().unwrap();
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&self.dir, dest)?;
        *removed = true;
        let mut meta = self.inner.lock().unwrap().meta.clone();
        if meta.deleting {
            meta.deleting = false;
            if let Err(e) = store::write_meta(dest, &meta) {
                plog!("{}", t!("session.trash_meta_failed", id = self.id, error = format!("{e:#}")));
            }
        }
        let note = serde_json::json!({"sessionId": self.id, "deletedTs": crate::log::now_ms(), "from": self.dir});
        if let Err(e) = std::fs::write(dest.join("deleted.json"), note.to_string()) {
            plog!("{}", t!("session.deleted_json_failed", id = self.id, error = e));
        }
        Ok(())
    }

    /// 지우는 중인가 (`SessionInfo.deleting`, porchr#25)
    pub fn deleting(&self) -> bool {
        self.deleting.load(Ordering::SeqCst)
    }

    /// 지우는 중 표시를 켜고 끈다 (메모리만). 코어가 세션 목록 잠금 안에서 부른다. 적고 알리기는 [`Self::save_deleting`]
    pub(crate) fn set_deleting(&self, on: bool) {
        self.deleting.store(on, Ordering::SeqCst);
    }

    /// 지우는 중 표시를 `session.json`에 적고 목록에 알린다 (`sessions.changed`). 적지 못하면 그 까닭
    pub(crate) fn save_deleting(&self) -> Result<()> {
        let on = self.deleting();
        self.inner.lock().unwrap().meta.deleting = on;
        let saved = self.save_meta();
        self.notify_changed();
        saved
    }

    pub fn state(&self) -> SessionState {
        self.inner.lock().unwrap().state
    }

    pub fn started(&self) -> bool {
        self.inner.lock().unwrap().meta.started
    }

    /// CLI에 넘길 권한 모드와 그 값을 정한 곳. 없으면 넘기지 않는다
    pub fn permission_mode(&self) -> (Option<String>, Option<porchr_proto::ValueOrigin>) {
        let g = self.inner.lock().unwrap();
        (g.meta.permission_mode.clone(), g.meta.permission_origin)
    }

    /// 아직 띄우지 않았고 모드도 정하지 않은 세션인가 (claude를 처음 띄울 때 설정 파일·처음 실행 답으로 정한다)
    pub fn permission_undecided(&self) -> bool {
        undecided(&self.inner.lock().unwrap().meta)
    }


    pub fn last_seq(&self) -> u64 {
        self.inner.lock().unwrap().log.last_seq()
    }

    pub fn read_after(&self, after: u64) -> Result<Vec<Event>> {
        self.reader.read_after(after)
    }

    /// 사용자 글(`seq` = 그 글 조각의 seq, `text` = 그 글)에 붙여 보낸 그림: 기록에서 그 글 조각 바로 뒤에 이어진 그림 조각(`resource_link`)
    /// 그대로, 붙인 차례로 (`open_user_turn`이 글 조각과 한 번에 남긴다). `prompt_history.list`가 글마다 불러서, 그림을 붙였을 리 없는 글은
    /// 기록을 읽지 않는다: 세션 폴더에 `images/`가 없고(그림을 받은 적이 없다) 글에 자리 글(`[Image #`)도 없다. `images/`를 지웠어도
    /// 자리 글이 있으면 읽는다 (받는 쪽이 파일이 없다고 알리게)
    pub fn prompt_images(&self, seq: u64, text: &str) -> Result<Vec<porchr_proto::ResourceLink>> {
        if !self.dir.join(crate::images::DIR).is_dir() && !text.contains("[Image #") {
            return Ok(vec![]);
        }
        let mut out = vec![];
        let mut after = seq;
        loop {
            let evs = self.reader.read_between(after, after + PROMPT_IMAGES_PAGE)?;
            let read = evs.len() as u64;
            for ev in evs {
                // 이어진 seq만 (빠진 seq가 있으면 그 글의 그림이 아니다)
                if ev.seq != after + 1 {
                    return Ok(out);
                }
                match ev.body {
                    EventBody::UserMessageChunk(ContentChunk { content: porchr_proto::ContentBlock::ResourceLink(l), .. }) => out.push(l),
                    _ => return Ok(out),
                }
                after = ev.seq;
            }
            if read < PROMPT_IMAGES_PAGE {
                return Ok(out);
            }
        }
    }

    // ── 프로세스 ────────────────────────────────────────────

    pub fn has_process(&self) -> bool {
        self.process.lock().unwrap().is_some()
    }

    /// 프로세스를 둔다
    fn put_process(&self, p: Box<dyn AgentProcess>) {
        let mut g = self.process.lock().unwrap();
        self.process_no.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *g = Some(p);
    }

    /// 입력을 닫는다. 닫은 프로세스의 번호, 프로세스가 없으면 없다
    pub(crate) fn close_process_input(&self) -> Option<u64> {
        let g = self.process.lock().unwrap();
        g.as_deref()?.close_input();
        Some(self.process_no.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// 그 번호의 프로세스가 아직 이 세션에 있다
    pub(crate) fn holds_process(&self, no: u64) -> bool {
        let g = self.process.lock().unwrap();
        g.is_some() && self.process_no.load(std::sync::atomic::Ordering::SeqCst) == no
    }

    /// 그 번호의 프로세스만 강제로 끝낸다 (그사이 새로 뜬 것은 두고)
    pub(crate) fn kill_process(&self, no: u64) {
        let g = self.process.lock().unwrap();
        if self.process_no.load(std::sync::atomic::Ordering::SeqCst) == no {
            if let Some(p) = g.as_deref() {
                p.kill();
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 원본의 지금 조각을 `after`보다 오래 쓰지 않았으면 닫는다. CLI 프로세스가 있으면 닫지 않는다: 그래야 조각이 늘
    /// 실행 머리줄로 시작한다 (다음 쓰기는 다음에 띄울 때의 머리줄). 닫은 파일
    pub fn seal_raw_if_idle(&self, now: std::time::SystemTime, after: std::time::Duration) -> Option<PathBuf> {
        let process = self.process.lock().unwrap();
        if process.is_some() {
            return None;
        }
        let mut g = self.inner.lock().unwrap();
        let wrote = crate::raw::active_modified(&self.dir)?;
        if now.duration_since(wrote).map_or(true, |age| age <= after) {
            return None;
        }
        match g.log.seal_raw() {
            Ok(p) => p,
            Err(e) => {
                plog!("{}", t!("session.raw_seal_failed", id = self.id, error = format!("{e:#}")));
                None
            }
        }
    }

    /// 원본에 실행 머리줄을 쓴다. CLI를 띄우기 바로 전에 부른다: 띄우지 못해도 띄우려 한 사실이 남는다.
    /// `cleared_from`: 새로 띄운 것이 아니라 그 세션에서 `/clear`로 넘어온 실행
    pub fn begin_run(&self, adapter: &str, adapter_version: &str, launch_id: &str, cleared_from: Option<&str>) {
        let header = porchr_proto::store::RunHeader {
            launch_id: Some(launch_id.to_string()),
            cleared_from: cleared_from.map(String::from),
            ..porchr_proto::store::RunHeader::new(crate::now_ms(), crate::PORCHR_VERSION, adapter, adapter_version)
        };
        if let Err(e) = self.inner.lock().unwrap().log.append_run(&header) {
            plog!("{}", t!("session.run_header_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    /// 에이전트가 이 세션에 쓰는 대화 id. 적지 않았으면 세션 id
    pub fn agent_session_id(&self) -> String {
        self.inner.lock().unwrap().meta.agent_session_id.clone().unwrap_or_else(|| self.id.clone())
    }

    /// 띄울 때 넘길 대화 id. 처음 띄우는 세션은 세션 id. 이 칸이 없는 옛 세션은 원본에서 에이전트의 마지막 대화 id를
    /// 한 번 찾아 적는다 (`/clear`가 섞인 세션은 마지막 대화로 이어간다. 못 찾으면 세션 id)
    pub fn agent_session_for_launch(&self) -> String {
        let (known, started) = {
            let g = self.inner.lock().unwrap();
            (g.meta.agent_session_id.clone(), g.meta.started)
        };
        if let Some(id) = known {
            return id;
        }
        let id = if started {
            match crate::raw::last_agent_session_id(&self.dir) {
                Ok(Some(found)) => {
                    if found != self.id {
                        plog!("{}", t!("session.resume_last_conversation", id = self.id, agent_id = found));
                    }
                    found
                }
                Ok(None) => self.id.clone(),
                Err(e) => {
                    plog!("{}", t!("session.last_conversation_failed", id = self.id, error = format!("{e:#}")));
                    self.id.clone()
                }
            }
        } else {
            self.id.clone()
        };
        {
            let mut g = self.inner.lock().unwrap();
            g.meta.agent_session_id = Some(id.clone());
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        id
    }

    /// 짝 상태 ([`crate::domain::pair`]): session.json 칸 그대로 (적지 않은 대화 id는 세션 id). 턴 끝·"하나에만"을 볼 때
    pub(crate) fn pair(&self) -> crate::domain::pair::Pair {
        let g = self.inner.lock().unwrap();
        crate::domain::pair::Pair::of(crate::domain::pair::Fields {
            session_id: &self.id,
            started: g.meta.started,
            agent_session_id: g.meta.agent_session_id.as_deref(),
            fork_agent_session: g.meta.fork_agent_session.as_deref(),
        })
    }

    /// 띄울 때의 짝 상태: fork할 차례가 아니면 대화 id를 [`Self::agent_session_for_launch`]로 (칸이 없는 옛 세션은 원본에서 찾아 적는다)
    pub(crate) fn launch_pair(&self) -> crate::domain::pair::Pair {
        if let crate::domain::pair::Pair::Fork { from, to } = self.pair() {
            return crate::domain::pair::Pair::Fork { from, to };
        }
        let conversation = self.agent_session_for_launch();
        let started = self.started();
        crate::domain::pair::Pair::of(crate::domain::pair::Fields { session_id: &self.id, started, agent_session_id: Some(&conversation), fork_agent_session: None })
    }

    /// "하나에만"·fork에 쓰는 짝 상태: 칸 그대로, 다만 칸이 없는 옛 섞인 세션(`started`, `agentSessionId` 없음)은 원본의 마지막 대화를 한 번
    /// 찾아 적는다 ([`Self::agent_session_for_launch`]). 띄운 적 없는 세션에는 적지 않는다
    pub(crate) fn held_pair(&self) -> crate::domain::pair::Pair {
        let legacy = {
            let g = self.inner.lock().unwrap();
            g.meta.started && g.meta.agent_session_id.is_none() && g.meta.fork_agent_session.is_none()
        };
        if legacy {
            return self.launch_pair();
        }
        self.pair()
    }

    /// 띄우기를 막았다: 앞에 막은 까닭과 다르면 적고 true (세션에 남길 때). 같으면 false (우편함을 다시 전할 때마다 되풀이하지 않게)
    pub(crate) fn note_launch_block(&self, why: &str) -> bool {
        let mut b = self.launch_block.lock().unwrap();
        if b.as_deref() == Some(why) {
            return false;
        }
        *b = Some(why.to_string());
        true
    }

    /// 지금 프로세스가 아는 에이전트 기록의 길이 ([`Self::record_mark`] 칸)
    pub(crate) fn record_mark(&self) -> Option<u64> {
        *self.record_mark.lock().unwrap()
    }

    pub fn set_record_mark(&self, len: Option<u64>) {
        *self.record_mark.lock().unwrap() = len;
    }

    /// 지금 프로세스에 도는 백그라운드 작업이 있다 (에이전트가 알린 목록)
    pub(crate) fn has_background_tasks(&self) -> bool {
        self.inner.lock().unwrap().agent_state.background_tasks.as_ref().is_some_and(|t| !t.is_empty())
    }

    /// 쉬는 프로세스를 물린다 (바깥에서 더한 턴을 잇게 다시 띄우기 전): 떼어 내고 프로세스 동안의 이름 맞추기를
    /// 끝낸다. 상태는 그대로다 (곧 다시 띄운다). 떼어 낸 프로세스 (닫는 것은 부르는 쪽이)
    pub(crate) fn retire_process(&self) -> Option<Box<dyn AgentProcess>> {
        let p = self.process.lock().unwrap().take();
        if p.is_some() {
            self.end_process_names();
            self.close_pending(&t!("session.closed_process_restarted"));
            self.set_record_mark(None);
        }
        p
    }

    /// 막은 까닭을 잊는다 (띄웠거나 보냈다: 다음에 막히면 다시 남긴다)
    pub(crate) fn clear_launch_block(&self) {
        self.launch_block.lock().unwrap().take();
    }

    /// 짝 상태를 바꾼다 (fork한 대화가 생겼다): `started`·`agentSessionId`·`forkAgentSession`을 적고 목록에 알린다
    pub(crate) fn set_pair(&self, pair: &crate::domain::pair::Pair) {
        let w = pair.fields();
        {
            let mut g = self.inner.lock().unwrap();
            g.meta.started = w.started;
            g.meta.agent_session_id = w.agent_session_id;
            g.meta.fork_agent_session = w.fork_agent_session;
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        self.notify_changed();
    }

    /// 에이전트가 이 세션의 대화 id를 바꿨다 (새 세션으로 가르지 못할 때만). 다음에 띄우면 이것으로 이어간다
    pub fn set_agent_session_id(&self, id: &str) {
        {
            let mut g = self.inner.lock().unwrap();
            g.meta.agent_session_id = Some(id.to_string());
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    /// 아직 띄우지 않았고 모드도 정하지 않았으면 이 모드로 정해 둔다 (sub가 먼저 떠서 정한 것을 부모에게). 정했으면 true
    pub fn decide_mode_if_undecided(&self, m: &porchr_proto::EffectiveMode) -> bool {
        {
            let mut g = self.inner.lock().unwrap();
            if !undecided(&g.meta) {
                return false;
            }
            g.meta.permission_mode = Some(m.mode.clone());
            g.meta.permission_origin = Some(m.origin);
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        self.notify_changed();
        true
    }

    /// 사용자가 고른 권한 모드 (띄울 때만 모드를 정하는 에이전트: 다음에 띄울 때 넘긴다). `mode`: 띄울 때 넘길 이름, `canonical`: 그 CLI의 이름
    /// (머리줄이 바로 바뀌게 이벤트로도 낸다). 띄운 적이 없으면 세션에 정한다. 띄운 적이 있으면 도는 세션 안에서 바꾼 것과 같다
    /// ([`Self::changed_permission_mode`]): 정한 모드는 그대로 두어 흐름의 다음 단계가 이 단계에서 고른 bypass를 잇지 않는다. 닫는 프로세스가 늦게
    /// 알리는 앞 모드가 이것을 덮지 않게 한다 (`chosen_mode`)
    pub fn choose_permission_mode(&self, mode: &str, canonical: &str) {
        {
            let mut g = self.inner.lock().unwrap();
            if !g.meta.started {
                g.meta.permission_mode = Some(mode.to_string());
                g.meta.permission_origin = Some(porchr_proto::ValueOrigin::Session);
            } else if g.meta.permission_mode.is_none() {
                g.meta.agent_permission_changed = true;
            }
            g.chosen_mode = Some(canonical.to_string());
        }
        self.emit(EventBody::SessionState(SessionStatePatch { permission_mode: Some(canonical.to_string()), ..Default::default() }));
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        self.notify_changed();
    }

    /// 부모 세션. 있으면 sub
    pub fn parent_id(&self) -> Option<String> {
        self.inner.lock().unwrap().meta.parent_session_id.clone()
    }

    /// 부모를 바꾼다 (main만 지울 때 sub를 main으로 올린다: None). 저장하고 목록에 알린다
    pub fn set_parent(&self, parent: Option<String>) {
        {
            let mut g = self.inner.lock().unwrap();
            g.meta.parent_session_id = parent;
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        self.notify_changed();
    }

    /// `/clear`로 새 세션을 열었다: `cleared_to`에 더하고 목록에 알린다
    pub fn note_cleared_to(&self, id: &str) {
        {
            let mut g = self.inner.lock().unwrap();
            g.meta.cleared_to.push(id.to_string());
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        self.notify_changed();
    }

    /// 이 세션을 fork해 새 세션을 열었다: `forked_to`에 더하고 목록에 알린다 (`session.fork`, porchr#10). 그 세션을 지워도 빼지 않는다
    pub fn note_forked_to(&self, id: &str) {
        {
            let mut g = self.inner.lock().unwrap();
            g.meta.forked_to.push(id.to_string());
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        self.notify_changed();
    }

    /// 사용자가 정한 이름으로 바꾼다 (`session.rename`, None이면 지워 자동 이름으로. 다듬은 이름을 받는다). 보이는 이름이 그대로면
    /// 아무것도 하지 않는다: 이름 창을 고치지 않고 닫아도 자동 이름을 사용자 이름으로 굳히지 않게. 사용자 이름이 없는데 지우라는 것도 같다.
    /// 바꿨으면 저장하고 `session_renamed`를 남기고 목록에 알린다. 저장하지 못하면 되돌리고 오류
    pub fn rename(&self, user_title: Option<String>) -> Result<Option<porchr_proto::SessionRenamed>> {
        let (previous, old, (title, source)) = {
            let mut g = self.inner.lock().unwrap();
            let (previous, _) = shown_title(&g.meta);
            let same = match &user_title {
                Some(t) => previous.as_deref() == Some(t.as_str()),
                None => g.meta.user_title.is_none(),
            };
            if same {
                return Ok(None);
            }
            let old = std::mem::replace(&mut g.meta.user_title, user_title.clone());
            (previous, old, shown_title(&g.meta))
        };
        self.save_meta_or(|m| {
            if m.user_title == user_title {
                m.user_title = old;
            }
        })?;
        // 자동 이름이 없으면(CLI 제목을 받지 못했다) 출처는 자동 이름 자리인 agent (첫 질문은 이름이 되지 않는다)
        let renamed = porchr_proto::SessionRenamed { title, source: source.unwrap_or(TitleSource::Agent), previous };
        self.emit(EventBody::SessionRenamed(renamed.clone()));
        self.notify_changed();
        Ok(Some(renamed))
    }

    /// 세션 트리의 순서 값 (사용자가 옮긴 적이 없으면 만든 시각)
    pub fn order(&self) -> u64 {
        self.inner.lock().unwrap().meta.order.unwrap_or(self.created_ts)
    }

    /// 순서 값을 적는다 (`session.reorder`): 저장하고 목록에 알린다. 저장하지 못하면 되돌리고 오류
    pub fn set_order(&self, order: u64) -> Result<()> {
        let old = self.inner.lock().unwrap().meta.order.replace(order);
        self.save_meta_or(|m| {
            if m.order == Some(order) {
                m.order = old;
            }
        })?;
        self.notify_changed();
        Ok(())
    }

    /// 새 세션에 옮길 에이전트 상태: 합친 `session_state`(state 밖), 마지막 사용률, 마지막 실행 기록
    pub fn agent_snapshot(&self) -> (SessionStatePatch, Option<RateLimit>, Option<AgentLaunch>) {
        let g = self.inner.lock().unwrap();
        (g.agent_state.clone(), g.rate.clone(), g.launch.clone())
    }

    /// `/clear`로 가른 앞 세션: 그 `/clear`가 이 세션의 첫 글이었으면(앞 세션에서 연 세션도 아니고, 옛 섞인 대화도 아니다) 에이전트가
    /// 이 세션의 대화를 남기지 않았다 (Claude Code는 첫 글이 `/clear`면 그 대화 파일을 쓰지 않는다, 2.1.322로 확인). 띄운 적 없는 세션으로
    /// 되돌려 다음에는 이어가지 않고 그 id로 새로 연다. 되돌렸으면 true
    pub fn forget_unsaved_conversation(&self) -> bool {
        {
            let mut g = self.inner.lock().unwrap();
            let m = &g.meta;
            let first_prompt = m.turns <= 1 && m.cleared_from.is_none() && m.agent_session_id.as_deref().is_none_or(|a| a == self.id);
            if !first_prompt || !m.started {
                return false;
            }
            g.meta.started = false;
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        true
    }

    /// 목록에 넣지 못하고 버리는 세션 (`/clear`로 가르다 그만둔 새 세션): 뒤늦은 알림·저장을 하지 않는다
    pub fn mark_removed(&self) {
        *self.removed.lock().unwrap() = true;
    }

    /// 이 세션의 프로세스가 없어졌다 (끝났다, `/clear`로 새 세션에 넘겼다): 그 프로세스가 알린 백그라운드 작업 목록을 버린다
    /// (`SessionInfo.backgroundTaskCount`). 버린 작업이 있었으면 true (상태가 그대로면 부르는 쪽이 목록에 알린다)
    pub fn drop_background_tasks(&self) -> bool {
        self.inner.lock().unwrap().agent_state.background_tasks.take().is_some_and(|t| !t.is_empty())
    }

    /// 프로세스를 꺼낸다 (`/clear`로 새 세션에 넘길 때). 이 세션은 프로세스가 없는 세션이 된다
    pub fn take_process(&self) -> Option<Box<dyn AgentProcess>> {
        self.process.lock().unwrap().take()
    }

    /// 다른 세션에서 넘어온 프로세스를 둔다. 턴 밖이다
    pub fn adopt_process(&self, p: Box<dyn AgentProcess>) {
        self.put_process(p);
        // 새 대화다: 기록은 그 프로세스가 처음부터 썼다
        self.set_record_mark(Some(0));
        self.on(Happening::ProcessAdopted);
    }

    /// 띄운 프로세스를 둔다. `decided`: 처음 띄울 때 정한 권한 모드 (띄운 뒤에야 세션에 남긴다). `spec`: 세션에 남길 agent spec
    /// (아직 정하지 않은 세션을 설정 파일 값까지 넣어 띄웠다). 세션의 spec으로 띄웠으니 턴 끝에 보낼 것은 없다.
    /// `started`는 켜지 않는다: 첫 질문을 보냈을 때 켠다 ([`Self::note_prompted`]). Claude Code는 첫 턴이 돌 때 대화 기록을 쓰므로, 띄우기만
    /// 하고(권한 모드 바꾸기 등) 질문 없이 끝난 프로세스의 대화는 이어갈 수 없다
    pub fn set_process(&self, p: Box<dyn AgentProcess>, decided: Option<porchr_proto::EffectiveMode>, spec: Option<&crate::spec::SpecFields>) -> Result<()> {
        self.put_process(p);
        self.clear_launch_block();
        *self.shell_cwd.lock().unwrap() = None;
        {
            let mut g = self.inner.lock().unwrap();
            if let Some(m) = decided {
                g.meta.permission_mode = Some(m.mode);
                g.meta.permission_origin = Some(m.origin);
            }
            if let Some(spec) = spec.filter(|_| !crate::spec::decided(&g.meta)) {
                spec.write(&mut g.meta);
                g.meta.spec_decided = Some(true);
            }
            g.spec_pending = None;
        }
        self.save_meta()
    }

    /// 지금 프로세스에 질문(사용자 글·우편함 글·이어 가는 글)을 보냈다: 띄운 적 있는 세션으로 적는다 (다음에 띄우면 이어간다)
    pub fn note_prompted(&self) {
        {
            let mut g = self.inner.lock().unwrap();
            if g.meta.started {
                return;
            }
            g.meta.started = true;
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        self.notify_changed();
    }

    /// 프로세스를 띄우기 바로 전: 그 프로세스의 권한 모드는 아직 모른다 (CLI가 `initialize` 답으로 알린다). 넘기는 모드를 적어 둔다
    pub fn begin_process_mode(&self, launch_mode: Option<String>) {
        let mut g = self.inner.lock().unwrap();
        g.cli_mode = None;
        g.chosen_mode = None;
        g.launch_mode = launch_mode;
        // 새 프로세스는 아직 모델·effort를 알리지 않았다 (맞대기는 그 답부터)
        g.reported = None;
        g.model_differs = false;
        g.effort_differs = false;
    }

    /// 지금 프로세스에서 CLI가 알린 마지막 권한 모드. 읽는 쪽만 고친다: 바꾸기 답은 넘기기 전에 머리줄(`session_state`)을 고쳐서,
    /// 빨리 여러 번 눌러도 다음 바꾸기는 앞 답을 본다. 아직 알리지 않았으면 없다
    pub fn cli_mode(&self) -> Option<String> {
        self.inner.lock().unwrap().cli_mode.clone()
    }

    /// 지금 프로세스를 띄울 때 넘긴 권한 모드
    pub fn launch_mode(&self) -> Option<String> {
        self.inner.lock().unwrap().launch_mode.clone()
    }

    /// 에이전트 CLI가 마지막으로 알린 권한 모드 (세션 메타 `agentPermissionMode`)
    pub fn agent_permission_mode(&self) -> Option<String> {
        self.inner.lock().unwrap().meta.agent_permission_mode.clone()
    }

    /// 이어가기로 다시 띄울 때 넘길, 세션 안에서 바꾼 모드 (Claude Code `--resume`이 대화 기록의 마지막 모드를 잇는 것과 같게).
    /// 이어갈 대화가 있고(`started`), CLI가 마지막으로 알린 모드가 세션에 정한 모드와 다를 때만. 정한 모드가 없는 세션은 세션 안에서 바꾼 적이
    /// 있으면(`agentPermissionChanged`) 마지막 모드. `canonical`: 정한 모드를 CLI의 이름으로 (Claude `manual` → `default`).
    /// 같은 대화를 이어 띄울 때 porchr 밖에서 바꾼 모드까지 보는 것은 [`Self::decided_resume_mode`]
    pub fn changed_permission_mode(&self, canonical: impl Fn(&str) -> String) -> Option<String> {
        let g = self.inner.lock().unwrap();
        let last = g.meta.agent_permission_mode.as_deref()?;
        let changed = g.meta.permission_mode.as_deref().map_or(g.meta.agent_permission_changed, |chosen| canonical(chosen) != last);
        (g.meta.started && changed).then(|| last.to_string())
    }

    /// 지금 도는(떠 있지 않으면 이어 띄우면 뜰) 권한 모드, CLI의 이름: 세션 안에서 바꾼 모드 → 정한 모드 → CLI가 마지막으로 알린 모드. 모르면 없다
    pub fn permission_mode_now(&self, canonical: impl Fn(&str) -> String) -> Option<String> {
        let changed = self.current_changed_permission_mode(&canonical);
        changed.or_else(|| self.permission_mode().0.map(|m| canonical(&m))).or_else(|| self.agent_permission_mode())
    }

    /// 정한 모드가 있는 세션을 같은 대화로 이어 띄울 때 정한 모드 대신 넘길 모드 (CLI의 이름). porchr 밖(터미널 등)에서 닫은 사이 바꾼 모드가
    /// 있으면(`recorded.outside`: 이 대화에서 사용자가 마지막으로 고른 모드) 그것, 그것이 정한 모드와 같으면 없다 (정한 모드로 띄운다: 세션 안에서
    /// 바꾼 모드보다 뒤에 고른 것이다). 밖에서 바꾼 모드가 없으면 세션 안에서 바꾼 모드 ([`Self::changed_permission_mode`]). 정한 모드는
    /// 그대로 둔다: 넘긴 모드로 뜬 CLI가 그 모드를 알리면 그 뒤로는 세션 안에서 바꾼 모드처럼 잇는다. 정한 모드가 없는 세션은
    /// [`Self::undecided_resume_mode`]
    pub fn decided_resume_mode(&self, recorded: Option<&crate::adapter::RecordedMode>, canonical: impl Fn(&str) -> String) -> Option<String> {
        let Some(outside) = recorded.and_then(|r| r.outside.clone()) else {
            return self.changed_permission_mode(canonical);
        };
        let g = self.inner.lock().unwrap();
        let chosen = g.meta.permission_mode.as_deref()?;
        (canonical(chosen) != canonical(&outside)).then_some(outside)
    }

    /// 정한 모드가 없는 세션을 같은 대화로 이어 띄울 때 넘길 모드 (CLI의 이름). porchr 밖(터미널 등)에서 닫은 사이 바꾼 모드가 있으면
    /// 그것(`recorded.outside`: 이 대화에서 사용자가 마지막으로 고른 모드), 없으면 세션 안에서 모드를 바꾼 적이 있을 때(`agentPermissionChanged`)
    /// CLI가 마지막으로 알린 모드. 바꾼 적이 없으면 넘기지 않는다 (CLI가 자기 설정 모드로 뜬다). 넘길 모드가 기록의 마지막 질문 줄의 모드이고
    /// CLI가 그 모드를 스스로 잇는다면(`keeps`, Claude Code: plan) 넘기지 않는다. 정한 모드가 있는 세션은 [`Self::decided_resume_mode`]
    pub fn undecided_resume_mode(&self, recorded: Option<&crate::adapter::RecordedMode>, keeps: impl Fn(&str) -> bool) -> Option<String> {
        let g = self.inner.lock().unwrap();
        if g.meta.permission_mode.is_some() {
            return None;
        }
        let want = match recorded.and_then(|r| r.outside.clone()) {
            Some(m) => m,
            None if g.meta.agent_permission_changed => g.meta.agent_permission_mode.clone()?,
            None => return None,
        };
        let kept = recorded.and_then(|r| r.turn.as_deref()) == Some(want.as_str()) && keeps(&want);
        (!kept).then_some(want)
    }

    /// 띄운 CLI가 알린 권한 모드가 한 프로세스 안에서 바뀐 적이 있다 (세션 메타 `agentPermissionChanged`)
    pub fn agent_permission_changed(&self) -> bool {
        self.inner.lock().unwrap().meta.agent_permission_changed
    }

    /// 정한 모드가 없는 세션을 porchr 밖에서 바꾼 모드로 띄웠다: 그 뒤로는 세션 안에서 바꾼 모드처럼 잇는다 (`agentPermissionChanged`)
    pub fn note_permission_changed(&self) {
        {
            let mut g = self.inner.lock().unwrap();
            if g.meta.agent_permission_changed {
                return;
            }
            g.meta.agent_permission_changed = true;
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    /// porchr가 마지막으로 본 에이전트 대화 기록의 길이 (세션 메타 `agentRecordSeen`). 모르면 0 (처음부터 본다)
    pub fn record_seen(&self) -> u64 {
        self.inner.lock().unwrap().meta.agent_record_seen.unwrap_or(0)
    }

    /// 에이전트 대화 기록의 지금 길이를 porchr가 본 길이로 적는다 (띄울 때, 턴이 끝날 때). 모르면 그대로 둔다
    pub fn note_record_seen(&self, len: Option<u64>) {
        let Some(len) = len else { return };
        {
            let mut g = self.inner.lock().unwrap();
            if g.meta.agent_record_seen == Some(len) {
                return;
            }
            g.meta.agent_record_seen = Some(len);
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    /// sub가 이어받을, 세션 안에서 바꾼 지금 모드. 프로세스가 떠 있고 CLI가 그 프로세스의 모드를 알렸으면 그 모드:
    /// 질문 전이어도 (질문을 보내기 전의 main에서 모드를 바꾼 뒤 sub를 만들면 sub는 부모 머리줄의 모드로 떠야 한다). 떠 있지 않으면 이어가면
    /// 뜰 모드 ([`Self::changed_permission_mode`]: 질문 전 세션을 다시 띄우면 새 대화라 정한 모드). 정한 모드와 같거나 정한 모드가 없으면 없다
    pub fn current_changed_permission_mode(&self, canonical: impl Fn(&str) -> String) -> Option<String> {
        if self.has_process() {
            let g = self.inner.lock().unwrap();
            if let (Some(chosen), Some(now)) = (g.meta.permission_mode.as_deref(), g.cli_mode.as_deref()) {
                return (canonical(chosen) != now).then(|| now.to_string());
            }
        }
        self.changed_permission_mode(canonical)
    }

    // ── 세션 이름과 에이전트 CLI ───────────────

    /// 질문을 보낸 뒤 (턴이 도는 동안 묻는다): 세션의 첫 질문의 제목을 CLI에 물을 글 (그 턴을 연 글: 사용자 글, 우편함·흐름
    /// 턴은 틀 없는 글, 앞 4000글자). 슬래시 명령뿐인 질문·글로 열지 않은 턴은 건너뛰고 다음 질문에. 답을 받지 못했으면 다음 질문에 같은
    /// 글로 다시. CLI가 제목 없음(null)으로 답했으면 다음 질문의 글로 다시 (짧은 첫 질문 "점검 시작해줘"에 Claude Code 2.1.326이 null을
    /// 줬다). 모두 [`TITLE_TRIES`]번까지. 물은 것은 제목을 받았을 때 적는다 ([`Self::title_answered`]). 묻지 않고 지나가면(사용자 이름이 있다, `enabled`가 꺼졌다·
    /// 설정을 읽지 못했다, 자동 이름이 이미 CLI 제목이다) 그때 적는다. 이 칸이 생기기 전 세션은 이름이 없을 때만 묻는다 (그전 세션은 첫 질문이
    /// 이름이었다). 제목을 받지 못한 세션의 자동 이름은 없다: 화면은 세션 id를 보인다 (첫 질문은 이름이 되지 않는다)
    pub fn take_title_request(&self, enabled: impl FnOnce() -> bool) -> Option<String> {
        let prompt = self.turn_prompt.lock().unwrap().clone();
        let mut t = self.title_ask.lock().unwrap();
        let (open, turn) = {
            let g = self.inner.lock().unwrap();
            let open = match g.meta.title_asked {
                Some(asked) => !asked,
                None => g.meta.title.is_none() && g.meta.user_title.is_none(),
            };
            (open, g.meta.turns)
        };
        // 제목 없음으로 답한 그 턴(의 끝)에는 같은 글로 다시 묻지 않는다: 다음 질문을 기다린다
        if !open || t.asking || t.null_turn == Some(turn) {
            return None;
        }
        if t.description.is_none() {
            match prompt {
                Some(p) if !is_slash_command(&p) => t.description = Some(p.chars().take(TITLE_DESCRIPTION_MAX).collect()),
                _ => return None,
            }
        }
        let skip = {
            let g = self.inner.lock().unwrap();
            // fork한 세션의 자동 이름은 앞 대화의 것이다: 이 대화의 CLI 제목을 다시 묻는다
            let inherited = g.meta.forked_from.is_some() || g.meta.fork_agent_session.is_some();
            g.meta.user_title.is_some() || (g.meta.title_source == Some(TitleSource::Agent) && !inherited)
        };
        // 설정은 물을 만할 때만 읽는다 (턴 끝마다 파일을 읽지 않게)
        if skip || !enabled() {
            *t = TitleAsk::default();
            drop(t);
            self.mark_title_asked();
            return None;
        }
        t.asking = true;
        t.asked_turn = turn;
        t.description.clone()
    }

    /// CLI가 제목을 지었다: 물은 것으로 적고, 제목(다듬은 것)이 자동 이름이 된다
    pub fn title_answered(&self, title: String) -> Result<Option<porchr_proto::SessionRenamed>> {
        *self.title_ask.lock().unwrap() = TitleAsk::default();
        self.mark_title_asked();
        self.set_agent_title(title)
    }

    /// 제목을 묻지 못하는 어댑터: 다시 묻지 않는다 (이름 없음: 화면은 세션 id)
    pub fn title_unsupported(&self) {
        *self.title_ask.lock().unwrap() = TitleAsk::default();
        self.mark_title_asked();
    }

    /// CLI가 제목 없음(null)으로 답했다: 그 글로는 다시 묻지 않고 다음 질문을 보낼 때 그 질문의 글로 다시 묻는다. [`TITLE_TRIES`]번이면
    /// 그만 묻는다 (이름 없음)
    pub fn title_declined(&self) {
        self.title_missed(|t| {
            t.description = None;
            t.null_turn = Some(t.asked_turn);
        });
    }

    /// 제목 물음에 답을 받지 못했다 (답 없음, 오류): 다음 질문을 보낼 때(또는 그 턴 끝에) 같은 글로 다시 묻는다. [`TITLE_TRIES`]번이면 그만 묻는다
    pub fn title_unanswered(&self) {
        self.title_missed(|_| {});
    }

    fn title_missed(&self, then: impl FnOnce(&mut TitleAsk)) {
        let give_up = {
            let mut t = self.title_ask.lock().unwrap();
            t.asking = false;
            t.failures += 1;
            then(&mut t);
            t.failures >= TITLE_TRIES
        };
        if give_up {
            *self.title_ask.lock().unwrap() = TitleAsk::default();
            self.mark_title_asked();
        }
    }

    fn mark_title_asked(&self) {
        self.inner.lock().unwrap().meta.title_asked = Some(true);
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    /// CLI가 만든 제목(다듬은 것)을 자동 이름으로 (출처 `agent`). 사용자 이름이 있으면 보이는 이름은 그대로다. 보이는 이름이 바뀌었으면
    /// `session_renamed`를 남기고 목록에 알린다. 저장하지 못하면 되돌리고 오류
    pub fn set_agent_title(&self, title: String) -> Result<Option<porchr_proto::SessionRenamed>> {
        let (previous, old, (shown, source)) = {
            let mut g = self.inner.lock().unwrap();
            let (previous, _) = shown_title(&g.meta);
            let old = (g.meta.title.replace(title.clone()), g.meta.title_source.replace(TitleSource::Agent));
            (previous, old, shown_title(&g.meta))
        };
        self.save_meta_or(|m| {
            if m.title.as_deref() == Some(title.as_str()) {
                (m.title, m.title_source) = old;
            }
        })?;
        if shown == previous {
            return Ok(None);
        }
        let renamed = porchr_proto::SessionRenamed { title: shown, source: source.unwrap_or(TitleSource::Agent), previous };
        self.emit(EventBody::SessionRenamed(renamed.clone()));
        self.notify_changed();
        Ok(Some(renamed))
    }

    /// CLI에 마지막으로 알린 이름 (`agentTitle`)
    pub fn agent_title(&self) -> Option<String> {
        self.inner.lock().unwrap().meta.agent_title.clone()
    }

    /// CLI에 알릴 이름: 사용자 이름, 없으면 (CLI에 이름을 알린 적이 있으면: 사용자 이름을 지웠다) 보이는 자동 이름. CLI에 마지막으로 알린
    /// 이름과 같으면 없다 (사용자가 이름을 바꾼 적이 없는 세션은 알리지 않는다: CLI는 제 이름을 쓴다)
    pub fn cli_name_to_tell(&self) -> Option<String> {
        let g = self.inner.lock().unwrap();
        let want = match (&g.meta.user_title, &g.meta.agent_title) {
            (Some(u), _) => u.clone(),
            (None, Some(_)) => shown_title(&g.meta).0?,
            (None, None) => return None,
        };
        (g.meta.agent_title.as_ref() != Some(&want)).then_some(want)
    }

    /// CLI에 마지막으로 알린 이름을 적는다 (`agentTitle`). 앞의 값
    fn write_agent_title(&self, name: Option<String>) -> Option<String> {
        let previous = std::mem::replace(&mut self.inner.lock().unwrap().meta.agent_title, name);
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        previous
    }

    /// 알릴 이름을 골라 적고 보낸다 ([`Self::cli_name_to_tell`]). 한 덩어리로 해서 두 곳에서 같이 바꿔도 마지막에 보낸 것이 적힌다.
    /// 답 전에 적는다: 표준 입력에 차례대로 보내니 마지막에 보낸 것이 CLI의 이름이다. 프로세스가 없거나, 이어 온 이름을 기다리는 중이면
    /// 보내지 않는다 (그 뒤에 알린다). 보낸 이름·앞의 값·답을 기다릴 것
    pub fn send_cli_name(&self, by: &crate::adapter::Author) -> Option<(String, Option<String>, crate::adapter::ControlAnswer)> {
        let mut n = self.names.lock().unwrap();
        if n.awaiting_resume || !self.has_process() {
            return None;
        }
        let name = self.cli_name_to_tell()?;
        let previous = self.write_agent_title(Some(name.clone()));
        n.sent.push(name.clone());
        match self.with_process(|p| p.control(crate::adapter::ControlRequest::RenameSession { title: name.clone() }, by)) {
            Some(answer) => Some((name, previous, answer)),
            None => {
                n.sent.retain(|x| x != &name);
                self.write_agent_title(previous);
                None
            }
        }
    }

    /// 알린 이름의 답이 왔다 (받지 못했으면 `ok` 아님): 보낸 것에서 뺀다. 받지 못했으면 그사이 다른 이름을 알리지 않았을 때 되돌린다
    /// (다음에 띄우면 다시 알린다)
    pub fn cli_name_answered(&self, name: &str, previous: Option<String>, ok: bool) {
        let mut n = self.names.lock().unwrap();
        if let Some(i) = n.sent.iter().position(|x| x == name) {
            n.sent.remove(i);
        }
        if !ok && self.inner.lock().unwrap().meta.agent_title.as_deref() == Some(name) {
            self.write_agent_title(previous);
        }
    }

    /// 프로세스를 띄우기 바로 전: 그 프로세스와 이름 맞추기를 처음부터. 이어가기(`resume`)이고 porchr에서 바꾼 이름이 아직 CLI에 가지 않았으면
    /// CLI가 이어 온 이름을 알릴 때까지 알리기를 미룬다 ([`Self::end_resume_wait`])
    pub fn begin_process_names(&self, resume: bool) {
        let pending = self.cli_name_to_tell().is_some();
        let at_launch = self.inner.lock().unwrap().meta.agent_title.clone();
        *self.names.lock().unwrap() = NameSync { at_launch, awaiting_resume: resume && pending, ..Default::default() };
    }

    /// 이어 온 이름을 기다리는 중이 아니거나, CLI가 그 이름을 알렸다
    pub fn resume_name_settled(&self) -> bool {
        let n = self.names.lock().unwrap();
        !n.awaiting_resume || n.heard.is_some()
    }

    /// 이어 온 이름 기다리기를 끝낸다 (알렸거나 기다릴 만큼 기다렸다). porchr에서 바꾼 이름이 이긴다: 알릴 이름과 다른 이어 온 이름은 버리고
    /// 그것을 돌려준다 (기록용). 같으면 CLI가 이미 그 이름이니 적기만 한다
    pub fn end_resume_wait(&self) -> Option<String> {
        let heard = {
            let mut n = self.names.lock().unwrap();
            n.awaiting_resume = false;
            n.heard.take()
        }?;
        if self.cli_name_to_tell().as_deref() == Some(heard.as_str()) {
            self.write_agent_title(Some(heard));
            return None;
        }
        Some(heard)
    }

    /// 프로세스가 끝났다: 이름 맞추기를 비운다. 질문 없이 끝난 새 대화면(Claude Code가 기록을 쓰지 않았다) 그 프로세스에 알린 이름은 남지
    /// 않았으니 띄울 때의 값으로 되돌린다 (다음에 띄우면 다시 알린다)
    fn end_process_names(&self) {
        let at_launch = std::mem::take(&mut *self.names.lock().unwrap()).at_launch;
        let lost = {
            let g = self.inner.lock().unwrap();
            !g.meta.started && g.meta.agent_title != at_launch
        };
        if lost {
            self.write_agent_title(at_launch);
        }
    }

    /// CLI가 알린 이름 ([`AgentSink::agent_title_changed`]). porchr가 보냈고 답을 기다리는 이름이면 그 되돌림이다. 이어 온 이름을 기다리는
    /// 중이면 기억만 한다. CLI에 마지막으로 알린 이름과 같으면 그대로. 아니면 사용자가 CLI 쪽에서 바꾼 것(`/rename`, 다른 곳에서 바꾼 뒤
    /// 이어가기)이라 사용자 이름으로 받는다: CLI가 이미 그 이름이니 다시 알리지 않는다
    fn take_cli_name(&self, title: &str) {
        let Some(title) = crate::hub::clean_title(Some(title)) else { return };
        let mut n = self.names.lock().unwrap();
        if n.sent.contains(&title) {
            return;
        }
        if n.awaiting_resume {
            n.heard = Some(title);
            return;
        }
        if self.inner.lock().unwrap().meta.agent_title.as_ref() == Some(&title) {
            return;
        }
        plog!("{}", t!("session.cli_renamed", id = self.id, title = title));
        match self.rename(Some(title.clone())) {
            Ok(_) => {
                self.write_agent_title(Some(title));
            }
            Err(e) => plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}"))),
        }
    }

    /// 지금 프로세스가 알린 셸 폴더: 그 뒤 기록이 늘지 않았으면 (`seq`가 그때의 마지막 seq)
    pub fn known_shell_cwd(&self, seq: u64) -> Option<String> {
        self.shell_cwd.lock().unwrap().as_ref().filter(|(at, _)| *at == seq).map(|(_, c)| c.clone())
    }

    /// 지금 프로세스가 알린 셸 폴더를 둔다 (물을 때의 마지막 seq와)
    pub fn note_shell_cwd(&self, seq: u64, cwd: &str) {
        *self.shell_cwd.lock().unwrap() = Some((seq, cwd.to_string()));
    }

    /// 프로세스가 있으면 `f`를 부른다
    pub fn with_process<T>(&self, f: impl FnOnce(&dyn AgentProcess) -> T) -> Option<T> {
        self.process.lock().unwrap().as_deref().map(f)
    }

    // ── 턴 ─────────────────────────────────────────────────

    /// 사용자 글로 턴을 연다: 턴 번호를 올리고, 글을 이벤트로 남기고, running으로 둔다
    pub fn begin_turn(&self, text: &str) -> u64 {
        self.open_user_turn(text, &[], None).0
    }

    /// 사용자의 질문(`session.prompt`)으로 턴을 연다 ([`Self::begin_turn`]): 이 턴은 멈추면 되감을 수 있다 (porchr#27).
    /// 붙인 그림이 있으면 글 조각 뒤에 그림마다 `resource_link` 조각 (세션 폴더 `images/`의 파일을 가리킨다, porchr#30)
    pub fn begin_prompt_turn(&self, text: &str, images: &[porchr_proto::ResourceLink]) -> u64 {
        let (turn, seq) = self.open_user_turn(text, images, None);
        if let Some(prompt_seq) = seq {
            *self.rewind.lock().unwrap() = Some(RewindCandidate { prompt_seq, text: text.to_string(), spoiled: false, allowed_by: None });
        }
        turn
    }

    /// 사용자 글로 턴을 연다. 턴 번호와 그 글의 seq (남기지 못했으면 없다). 그림은 글 조각 뒤에 하나씩. `report_to`: 거절하며 쓴 말로 여는
    /// 턴이면 거절한 턴의 끝을 보고할 세션
    fn open_user_turn(&self, text: &str, images: &[porchr_proto::ResourceLink], report_to: Option<String>) -> (u64, Option<u64>) {
        // 사용자가 이어받았다 (거절하며 쓴 말이면 부모의 일 그대로). 턴 시작이 메타를 쓴다
        self.inner.lock().unwrap().meta.working_for.clone_from(&report_to);
        self.reset_turn(report_to);
        self.set_turn_opener(TurnOpener::User, None);
        *self.turn_prompt.lock().unwrap() = Some(text.to_string());
        // 그림 조각은 글 조각과 한 번에 남긴다: 사이에 쉬는 에이전트의 출력이 끼면 화면이 그림을 다른 블록에 붙인다
        let chunk = |content| EventBody::UserMessageChunk(ContentChunk { content, message_id: None, meta: None });
        let bodies = std::iter::once(chunk(porchr_proto::ContentBlock::text(text)))
            .chain(images.iter().map(|l| chunk(porchr_proto::ContentBlock::ResourceLink(l.clone()))))
            .collect();
        let ev = self.emit_all(bodies).into_iter().next().flatten();
        // 보낸 글 목록에는 바로 (색인은 이 턴이 끝나야 넣는다). 문서는 색인에 넣을 때와 같이 만든다 (빈 글은 없다)
        if let Some(ev) = &ev {
            let docs = crate::search::message_docs(std::slice::from_ref(ev));
            let mut held = self.unindexed_prompts.lock().unwrap();
            held.extend(docs.into_iter().filter(|d| d.kind == porchr_proto::rpc::SearchKind::User));
            // 색인에 넣지 못하는 동안(색인을 열지 못했다 등) 끝없이 쌓이지 않게: 오래된 것부터 버린다
            let over = held.len().saturating_sub(UNINDEXED_PROMPTS_MAX);
            held.drain(..over);
        }
        let seq = ev.map(|e| e.seq);
        let turn = self.mark_turn_start(seq, true);
        self.on(Happening::TurnOpened);
        (turn, seq)
    }

    /// 사용자가 보내지 않은 턴(에이전트가 스스로 시작한 턴. 백그라운드 작업이 끝났을 때 등)을 연다.
    /// 상태를 running으로 두어서 사용자 글이 턴 중간에 끼어들지 않게 한다 (프로토타입 때 실제 claude로 본 것).
    /// 부모가 맡긴 일을 잇는 턴(`goes_on`)이면 그 끝도 부모에게 보고한다 ([`Self::working_for`])
    fn begin_agent_turn(&self, goes_on: bool) {
        // 한도가 풀리길 기다리던 중이면 그 턴 끝까지 멈춰 둔다: 에이전트가 스스로 턴을 열었다. 그만둘지는 그 턴이 모델을 불렀나로 턴 끝에
        // 정한다 (porchr#45: 백그라운드 작업 알림만 받고 모델을 부르지 않은 턴은 일을 잇지 않았다)
        crate::hub::autocontinue::pause_waiting(&self.auto);
        let report_to = self.working_for().filter(|_| goes_on);
        self.reset_turn(report_to.clone());
        self.set_turn_opener(TurnOpener::Agent, report_to);
        let next_seq = self.last_seq() + 1;
        self.mark_turn_start(Some(next_seq), false);
        plog!("{}", t!("session.agent_started_turn", id = self.id));
        self.on(Happening::TurnOpened);
    }

    /// 사용량 한도가 풀려 porchr가 이어 가는 턴을 연다: 사용자 글 대신 `auto_continue`(보낸 글 그대로)를 남기고 running으로.
    /// `opener`: 한도로 멈춘 턴을 연 것 (이어 간 턴은 그 턴을 연 것 그대로다: 사용자가 맡긴 일이면 그 끝을 사용자에게 알린다)
    pub fn begin_auto_turn(&self, ev: porchr_proto::AutoContinue, report_to: Option<String>, opener: (TurnOpener, Option<String>)) -> u64 {
        self.note_working_for(&report_to);
        self.reset_turn(report_to);
        self.set_turn_opener(opener.0, opener.1);
        let first = self.emit(EventBody::AutoContinue(ev)).map(|e| e.seq);
        let turn = self.mark_turn_start(first, true);
        self.on(Happening::TurnOpened);
        turn
    }

    /// 우편함의 글로 턴을 연다: 글마다 `session_message`를 남기고 running으로 둔다.
    /// `report_to`: 이 턴이 끝나면 마지막 글을 보고할 세션 (이 sub를 띄운 세션의 글로 연 턴)
    pub fn begin_mail_turn(&self, letters: &[crate::inbox::Letter], report_to: Option<String>) -> u64 {
        self.note_working_for(&report_to);
        self.reset_turn(report_to);
        // 흐름의 앞 단계 보고가 들면 흐름 넘기기, 아니면 다른 세션의 글. 보낸 세션은 첫 글의 것
        let flow = letters.iter().any(|l| l.kind == porchr_proto::SessionMessageKind::Handoff);
        self.set_turn_opener(if flow { TurnOpener::Flow } else { TurnOpener::Session }, letters.first().and_then(|l| l.from.clone()));
        *self.turn_prompt.lock().unwrap() = Some(letters.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n\n"));
        let mut first = None;
        for l in letters {
            let ev = self.emit(EventBody::SessionMessage(l.event()));
            first = first.or(ev.map(|e| e.seq));
        }
        let turn = self.mark_turn_start(first, true);
        self.on(Happening::TurnOpened);
        turn
    }

    /// 새 턴을 연 것을 적는다 (`SessionInfo.turn`). 턴을 running으로 알리기 전에 부른다
    fn set_turn_opener(&self, opener: TurnOpener, from_session_id: Option<String>) {
        self.inner.lock().unwrap().turn = Some(porchr_proto::TurnInfo { opener, from_session_id, stop_reason: None, is_error: false });
    }

    /// 지금 턴 또는 마지막 턴을 연 것과 그 글을 보낸 세션 (이 코어에서 턴이 열린 적이 없으면 없다)
    pub fn turn_opener(&self) -> Option<(TurnOpener, Option<String>)> {
        self.inner.lock().unwrap().turn.as_ref().map(|t| (t.opener, t.from_session_id.clone()))
    }

    /// 새 턴: 마지막 글을 비우고 끝 보고할 곳을 둔다
    fn reset_turn(&self, report_to: Option<String>) {
        *self.turn_text.lock().unwrap() = TurnText::default();
        self.clear_progress();
        *self.turn_prompt.lock().unwrap() = None;
        *self.report_to.lock().unwrap() = report_to;
        self.inner.lock().unwrap().tasks_ended = None;
        self.stopped.store(false, Ordering::SeqCst);
        *self.rewind.lock().unwrap() = None;
        // 풀린 잡아 두기의 늦은 답은 이 턴 뒤에 오면 남기지 않는다
        if let RewindHold::Released { turn_opened, .. } = &mut *self.rewind_hold.lock().unwrap() {
            *turn_opened = true;
        }
    }

    // ── 멈춘 턴 되감기 (porchr#27) ─────────────────────────

    /// 사용자가 멈췄다 (`session.cancel`, 멈추기를 보내기 전): 되돌려 받아도 되면 그 사용자, 아니면 없다. 되감을 수 있는 턴일 때만 남는다
    pub(crate) fn note_cancel(&self, allowed_by: Option<crate::adapter::Author>) {
        if let Some(c) = self.rewind.lock().unwrap().as_mut() {
            c.allowed_by = allowed_by;
        }
    }

    /// 이번 턴의 되감을 수 있는 질문을 꺼낸다 (턴 끝마다: 그 뒤로는 없다)
    pub(crate) fn take_rewind(&self) -> Option<RewindCandidate> {
        self.rewind.lock().unwrap().take()
    }

    /// 되감기 답을 기다린다: 이 턴의 `turn_ended`를 남겨도 쉼으로 두지 않는다. `turn_ended`를 남기기 전에 부른다. 이 잡아 두기의 세대
    pub(crate) fn hold_for_rewind(&self) -> u64 {
        let gen = self.rewind_gen.fetch_add(1, Ordering::SeqCst) + 1;
        *self.rewind_hold.lock().unwrap() = RewindHold::Held(gen);
        self.rewind_waiting.send_replace(true);
        gen
    }

    /// 되감기 답을 기다리는 중인가 (그 턴은 끝났다)
    pub fn rewind_held(&self) -> bool {
        matches!(*self.rewind_hold.lock().unwrap(), RewindHold::Held(_))
    }

    /// 잡아 두기를 푼다 (에이전트가 스스로 턴을 열었다, 프로세스가 끝났다): 그 답은 늦은 답이 된다. 잡아 두고 있었나
    fn release_rewind(&self, why: RewindRelease) -> bool {
        let held = {
            let mut h = self.rewind_hold.lock().unwrap();
            match *h {
                RewindHold::Held(gen) => {
                    *h = RewindHold::Released { gen, why, turn_opened: false };
                    true
                }
                _ => false,
            }
        };
        if held {
            self.rewind_waiting.send_replace(false);
        }
        held
    }

    /// 세대 `gen`의 답이 제때 오지 않았다: 아직 그 잡아 두기면 풀고 쉼으로 (그 뒤 온 답은 늦은 답). 풀었나
    pub(crate) fn time_out_rewind(&self, gen: u64) -> bool {
        {
            let mut h = self.rewind_hold.lock().unwrap();
            if *h != RewindHold::Held(gen) {
                return false;
            }
            self.on(Happening::HoldReleased { other_held: self.spec_held() });
            *h = RewindHold::Released { gen, why: RewindRelease::TimedOut, turn_opened: false };
        }
        self.rewind_waiting.send_replace(false);
        true
    }

    /// 세대 `gen`의 되감기 답을 받았거나 받지 못했다 (`rewound`: 되감았으면 그 이벤트). 아직 그 잡아 두기면 `rewound`를 남기고 쉼으로 푼다.
    /// 프로세스가 끝나 풀렸고 그 뒤 턴이 열리지 않았으면 `rewound`만 남긴다 (에이전트는 되감은 갈래를 잇는다). 아니면 늦은 답: 아무것도
    /// 남기지 않는다 (다른 잡아 두기를 건드리지 않는다)
    pub(crate) fn end_rewind(&self, gen: u64, rewound: Option<EventBody>) -> RewindEnd {
        let mut h = self.rewind_hold.lock().unwrap();
        match *h {
            RewindHold::Held(g) if g == gen => {
                if let Some(ev) = rewound {
                    self.emit(ev);
                }
                self.on(Happening::HoldReleased { other_held: self.spec_held() });
                *h = RewindHold::None;
                drop(h);
                self.rewind_waiting.send_replace(false);
                RewindEnd::InTime
            }
            RewindHold::Released { gen: g, why, turn_opened } if g == gen => {
                *h = RewindHold::None;
                match (why, turn_opened) {
                    (RewindRelease::Exited, false) => {
                        if let Some(ev) = rewound {
                            self.emit(ev);
                        }
                        RewindEnd::AfterExit
                    }
                    (RewindRelease::TimedOut, false) => RewindEnd::Late(RewindLate::TimedOut),
                    _ => RewindEnd::Late(RewindLate::NextTurn),
                }
            }
            // 그 뒤 다른 턴이 잡아 두었다 (다음 턴이 열렸다)
            _ => RewindEnd::Late(RewindLate::NextTurn),
        }
    }

    /// 되감기 답을 기다리는 중이면 끝날 때까지 (`limit`까지) 기다린다: 그사이 온 질문은 답 뒤에 받는다
    pub async fn rewind_settled(&self, limit: std::time::Duration) {
        let mut rx = self.rewind_waiting.subscribe();
        let _ = tokio::time::timeout(limit, rx.wait_for(|held| !*held)).await;
    }

    /// 되감은 글로 세션 제목을 아직 묻지 않게 한다 (그 글을 보낼 때 물어 받지 못했으면 다음 질문 때 같은 글로 다시 묻는다: 에이전트가 모르는
    /// 글로 이름이 붙지 않게, 다음 질문의 글로). 묻는 중인 것과 이미 받은 이름은 그대로
    pub(crate) fn forget_title_text(&self, text: &str) {
        let mut t = self.title_ask.lock().unwrap();
        let rewound: String = text.chars().take(TITLE_DESCRIPTION_MAX).collect();
        if !t.asking && t.description.as_deref() == Some(rewound.as_str()) {
            t.description = None;
        }
    }

    /// 에이전트의 이 이벤트가 되감기를 막나: 비지 않은 글, 도구 호출, 대화에 든 다른 글(다른 세션이 보낸 글, 백그라운드 작업 알림).
    /// 생각, 멈춤 줄·훅·표준 에러 같은 출력은 막지 않는다 (Claude Code 터미널과 같다: 생각만 나왔으면 되감는다)
    fn note_for_rewind(&self, body: &EventBody) {
        let spoils = match body {
            EventBody::AgentMessageChunk(c) => c.as_text().is_none_or(|t| !t.trim().is_empty()),
            EventBody::ToolCall(_) | EventBody::ToolCallUpdate(_) | EventBody::Plan(_) => true,
            EventBody::AgentOutput(o) => matches!(o.kind, porchr_proto::AgentOutputKind::PeerMessage | porchr_proto::AgentOutputKind::TaskNotification),
            _ => false,
        };
        if spoils {
            if let Some(c) = self.rewind.lock().unwrap().as_mut() {
                c.spoiled = true;
            }
        }
    }

    /// 다른 에이전트의 세션에서 이어져 온 세션인가 (세션 메타 `permissionCapped`)
    pub(crate) fn permission_capped(&self) -> bool {
        self.inner.lock().unwrap().meta.permission_capped
    }

    /// 이번 턴을 멈추라고 했다
    pub(crate) fn note_stopped(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// 이번 턴을 연 부모의 글이 있었으면 그 세션 (그대로 둔다)
    pub(crate) fn report_to(&self) -> Option<String> {
        self.report_to.lock().unwrap().clone()
    }

    /// 이 세션이 하는 일을 맡긴 부모 (메타 `workingFor`: 사용자가 그 뒤 글을 보냈으면 없다). 다른 세션이 보낸 글은 그대로 둔다: 남은 작업은
    /// 여전히 부모가 맡긴 것이다
    pub(crate) fn working_for(&self) -> Option<String> {
        self.inner.lock().unwrap().meta.working_for.clone()
    }

    /// 부모의 글로 여는 턴이면 그 일을 맡긴 부모를 적는다 (턴 시작이 메타를 쓴다). 아니면 앞의 것을 그대로 둔다
    fn note_working_for(&self, report_to: &Option<String>) {
        if report_to.is_some() {
            self.inner.lock().unwrap().meta.working_for.clone_from(report_to);
        }
    }

    /// 부모가 흐름의 다음 단계로 넘겼다: 이 세션이 하던 일의 끝을 더는 보고하지 않는다 (앞 단계의 턴을 다시 열지 않게). 그 부모가 새로 맡기면
    /// 다시 보고한다
    pub(crate) fn forget_working_for(&self) {
        *self.report_to.lock().unwrap() = None;
        self.auto.lock().unwrap().forget_report();
        if self.inner.lock().unwrap().meta.working_for.take().is_none() {
            return;
        }
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    /// 지난 코어가 한도가 풀리길 기다리던 중에 꺼졌다 (한 번만 준다): 그 일을 맡긴 부모는 porchr가 이어 간다고 들었다
    pub(crate) fn take_lost_wait(&self) -> bool {
        self.lost_wait.swap(false, Ordering::SeqCst)
    }

    /// 이번 턴에 본 에이전트가 낸 것(글·생각·도구 호출)이 있나. 없으면 작업 알림만 받았거나 뒤에서 도는 하위 에이전트의 출력만 온 턴이다
    pub(crate) fn turn_has_own_output(&self) -> bool {
        self.turn_text.lock().unwrap().has_own_output()
    }

    /// 쉬는 세션의 마지막 백그라운드 작업이 막 끝났다: 곧 에이전트가 스스로 턴을 열 수 있다 ([`TASKS_ENDED_WINDOW`] 동안)
    pub(crate) fn tasks_just_ended(&self) -> bool {
        let g = self.inner.lock().unwrap();
        g.state == SessionState::Idle && g.tasks_ended.is_some_and(|t| t.elapsed() < TASKS_ENDED_WINDOW)
    }

    /// 이번 턴을 연 부모의 글이 있었으면 그 세션 (한 번만 준다)
    pub fn take_report_to(&self) -> Option<String> {
        self.report_to.lock().unwrap().take()
    }

    /// 도는 턴의 응답 길이 (porchr#8). 턴이 돌지 않거나 아직 값이 없으면 None
    pub fn turn_chars(&self) -> Option<u64> {
        *self.progress.borrow()
    }

    /// 응답 길이가 바뀌는 것을 본다 (구독한 연결에 알린다, `rpc.rs`)
    pub(crate) fn watch_progress(&self) -> watch::Receiver<Option<u64>> {
        self.progress.subscribe()
    }

    fn clear_progress(&self) {
        self.progress.send_if_modified(|v| v.take().is_some());
    }

    /// 이번 턴의 지금까지의 마지막 에이전트 글: 마지막 작업 과정 조각(생각·도구 호출) 뒤의 글 (없으면 None)
    pub fn turn_text(&self) -> Option<String> {
        self.turn_text.lock().unwrap().text()
    }

    /// 지금 턴이 시작된 seq
    pub fn turn_start_seq(&self) -> u64 {
        self.inner.lock().unwrap().meta.turn_start_seq
    }

    /// 에이전트가 조율 도구로 띄운 sub면 띄운 세션
    pub fn spawned_by(&self) -> Option<String> {
        self.inner.lock().unwrap().meta.spawned_by.clone()
    }

    /// 마지막으로 끝난 턴. 이 코어에서 끝난 턴이 없으면(코어가 다시 떴다) 기록의 마지막 턴에서 찾는다
    pub fn last_result(&self) -> Option<porchr_proto::rpc::TurnResult> {
        if let Some(r) = self.last_result.lock().unwrap().clone() {
            return Some(r);
        }
        // 지금 턴부터 보고, 없으면(코어가 다시 뜬 뒤 첫 턴이 도는 중) 기록 전부에서 (한 번만)
        let from = self.turn_start_seq().saturating_sub(1);
        let found = self.reader.read_after(from).ok().and_then(|evs| result_in(&evs)).or_else(|| self.reader.read_after(0).ok().and_then(|evs| result_in(&evs)));
        if found.is_some() {
            let mut g = self.last_result.lock().unwrap();
            if g.is_none() {
                g.clone_from(&found);
            }
        }
        found
    }

    /// 이 코어에서 `since_ms`(유닉스 밀리초) 뒤에 끝난 턴들 (끝난 차례)
    pub fn results_since(&self, since_ms: u64) -> Vec<porchr_proto::rpc::TurnResult> {
        self.recent_results.lock().unwrap().iter().filter(|(_, ts)| *ts >= since_ms).map(|(r, _)| r.clone()).collect()
    }

    /// 그 턴(시작 seq)의 결과: 이 코어에서 끝난 최근 턴이면 기억에서, 아니면 기록에서 (그 턴 시작부터 첫 턴 끝까지). 아직 끝나지 않았으면 None
    pub fn result_of_turn(&self, turn_start_seq: u64) -> Option<porchr_proto::rpc::TurnResult> {
        if let Some((r, _)) = self.recent_results.lock().unwrap().iter().find(|(r, _)| r.turn_start_seq == turn_start_seq) {
            return Some(r.clone());
        }
        let evs = self.reader.read_after(turn_start_seq.saturating_sub(1)).ok()?;
        let end = evs.iter().position(|e| matches!(e.body, EventBody::TurnEnded(_)))?;
        let mut r = result_in(&evs[..=end])?;
        r.turn_start_seq = turn_start_seq;
        Some(r)
    }

    // ── 우편함 ──────────────────────────────────

    /// 우편함을 다룬다. 다룬 뒤 기다리는 글 수를 맞추고, 바뀌었으면 목록에 알린다
    pub fn with_inbox<T>(&self, f: impl FnOnce(&mut crate::inbox::Inbox) -> T) -> T {
        let (out, changed) = {
            let mut ib = self.inbox.lock().unwrap();
            let out = f(&mut ib);
            let n = ib.queued() as u32;
            (out, self.queued.swap(n, Ordering::SeqCst) != n)
        };
        if changed {
            self.notify_changed();
        }
        out
    }

    /// 기다리기가 끝난 세션인가: 턴 밖이고 우편함에 전할 글이 없다. 우편함 잠금으로 본다: 전하는 쪽이 글을 꺼내고 턴을 열 때까지
    /// 그 잠금을 쥐어서, 그 사이(글은 없고 아직 턴 밖)를 끝난 것으로 보지 않는다. 백그라운드 작업이 남은 세션은 끝난 것이다(개발 서버처럼 끝나지
    /// 않는 작업이면 영영 막힌다). 마지막 작업이 막 끝났으면 에이전트가 그 결과로 턴을 열 때까지 잠깐 더 기다린다
    pub fn settled(&self) -> bool {
        let ib = self.inbox.lock().unwrap();
        !self.state().in_turn() && ib.queued() == 0 && !self.tasks_just_ended()
    }

    /// 우편함에서 글을 꺼내 그 글로 턴을 연다 (꺼내기와 턴 열기를 우편함 잠금 안에서, [`Self::settled`]). 꺼낸 글이 없으면 None
    pub fn open_mail_turn(&self, report_to: impl Fn(&[crate::inbox::Letter]) -> Option<String>) -> Result<Option<Vec<crate::inbox::Letter>>> {
        let mut ib = self.inbox.lock().unwrap();
        let batch = ib.take_batch()?;
        self.queued.store(ib.queued() as u32, Ordering::SeqCst);
        if batch.is_empty() {
            return Ok(None);
        }
        if batch[0].from.is_some() {
            self.begin_mail_turn(&batch, report_to(&batch));
        } else {
            let report_to = batch[0].rejection.as_ref().and_then(|r| r.report_to.clone());
            self.open_user_turn(&batch[0].text, &[], report_to);
        }
        Ok(Some(batch))
    }

    /// 잡아 둔 글의 권한 요청을 낸다 (턴과 상관없이: 상태를 바꾸지 않고, 턴이 끝나도 닫히지 않는다)
    pub fn add_hold(&self, request: PermissionRequest) {
        let pending = Pending { request_id: request.request_id.clone(), kind: PendingKind::Permission(request.pending()), agent_data: Value::Null };
        self.inner.lock().unwrap().pending.insert(pending.request_id.clone(), pending);
        self.emit(EventBody::PermissionRequest(request));
        self.notify_changed();
    }

    /// 코어가 다시 떴다: 우편함에 잡아 둔 글의 권한 요청을 되살린다. 이벤트는 다시 내지 않는다 (그 요청 이벤트는 기록에 답 없이 남아 있다)
    fn restore_holds(&self) {
        let held: Vec<crate::inbox::Letter> = self.inbox.lock().unwrap().letters().iter().filter(|l| l.held).cloned().collect();
        let mut g = self.inner.lock().unwrap();
        for l in held {
            let request = hold_request(&l, None);
            g.pending.insert(request.request_id.clone(), Pending { request_id: request.request_id.clone(), kind: PendingKind::Permission(request.pending()), agent_data: Value::Null });
        }
    }

    fn mark_turn_start(&self, seq: Option<u64>, count: bool) -> u64 {
        let turn = {
            let mut g = self.inner.lock().unwrap();
            if count {
                g.meta.turns += 1;
            }
            if let Some(seq) = seq {
                g.meta.turn_start_seq = seq;
            }
            g.meta.turns
        };
        if let Err(e) = self.save_meta() {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
        turn
    }

    // ── 권한 요청과 질문 ────────────────────────────────────

    /// 꺼낸다. `request_id`가 없으면 그 종류(`want`)로 기다리는 것이 하나뿐일 때 그것.
    /// 실패하면 그 종류로 기다리는 요청 id 목록
    pub fn take_pending(&self, request_id: Option<&str>, want: Want) -> Result<Pending, Vec<String>> {
        let p = {
            let mut g = self.inner.lock().unwrap();
            let ids: Vec<String> = g.pending.values().filter(|p| want.matches(p)).map(|p| p.request_id.clone()).collect();
            let key = match request_id {
                Some(r) => r.to_string(),
                None if ids.len() == 1 => ids[0].clone(),
                None => return Err(ids),
            };
            match g.pending.get(&key) {
                Some(p) if want.matches(p) => g.pending.remove(&key).expect("있다"),
                _ => return Err(ids),
            }
        };
        self.notify_changed();
        Ok(p)
    }

    /// 꺼냈다가 답하지 못했으면 되돌린다
    pub fn put_back_pending(&self, p: Pending) {
        self.inner.lock().unwrap().pending.insert(p.request_id.clone(), p);
        self.notify_changed();
    }

    fn add_pending(&self, pending: Pending, event: EventBody) {
        // 되감기·spec 보내기 답을 기다리는 동안(앞 턴은 끝났다) 에이전트가 물었다: 턴 밖의 출력처럼 에이전트가 스스로 턴을 연 것이다
        // ([`AgentSink::event`]와 같다: 앞 턴을 쉼으로 닫고 새 턴)
        if self.release_rewind(RewindRelease::AgentTurn) {
            plog!("{}", t!("session.rewind_superseded", id = self.id));
            self.on(Happening::TurnPreempted);
        }
        if self.release_spec() {
            self.on(Happening::HoldReleased { other_held: self.rewind_held() });
        }
        // 대기 목록에 먼저 넣고 나서 알린다. 빠른 UI가 이벤트를 보자마자 답해도 찾을 수 있게
        if !self.state().in_turn() {
            self.begin_agent_turn(true);
        }
        self.inner.lock().unwrap().pending.insert(pending.request_id.clone(), pending);
        self.emit(event);
        self.notify_changed();
        self.on(Happening::AgentAsked);
    }

    /// 코어가 이 턴에 내는 권한 요청 (흐름의 사용자의 문): 턴 안일 때만 넣고 답 대기로 둔다 (턴을 열지 않는다).
    /// 넣은 뒤 그 사이에 턴이 끝났으면(턴 끝이 대기 목록을 비웠다) false
    pub fn add_turn_request(&self, request: PermissionRequest) -> bool {
        let id = request.request_id.clone();
        {
            let mut g = self.inner.lock().unwrap();
            if !g.state.in_turn() {
                return false;
            }
            let pending = Pending { request_id: id.clone(), kind: PendingKind::Permission(request.pending()), agent_data: Value::Null };
            g.pending.insert(id.clone(), pending);
        }
        self.emit(EventBody::PermissionRequest(request));
        self.notify_changed();
        let still = {
            let g = self.inner.lock().unwrap();
            g.pending.contains_key(&id) && g.state.in_turn()
        };
        if still {
            self.on(Happening::AgentAsked);
        }
        still
    }

    /// 코어가 낸 권한 요청을 거둔다 (답하기 전에 그 일이 없어졌다): 닫힌 이벤트를 남기고 답 대기에서 돌린다. 있었으면 true
    pub fn withdraw_request(&self, request_id: &str, why: &str) -> bool {
        match self.take_pending(Some(request_id), Want::Permission) {
            Ok(p) => {
                self.emit(closed_event(p.request_id, false, "core", why));
                self.resume_if_no_pending();
                true
            }
            Err(_) => false,
        }
    }

    /// 에이전트가 낸 권한 요청·질문이 남았나 (잡아 둔 우편함 글은 턴과 상관없어 세지 않는다)
    pub fn has_pending(&self) -> bool {
        self.inner.lock().unwrap().pending.keys().any(|id| crate::inbox::hold_letter(id).is_none())
    }

    /// 답이 끝났으면 권한 대기에서 running으로 돌린다
    pub fn resume_if_no_pending(&self) {
        if !self.has_pending() {
            self.on(Happening::AllAnswered);
        }
    }

    fn close_pending(&self, why: &str) {
        // 잡아 둔 우편함 글의 요청은 턴이 끝나도, 프로세스가 끝나도 남는다
        let drained: Vec<Pending> = {
            let mut g = self.inner.lock().unwrap();
            let (holds, rest): (BTreeMap<_, _>, BTreeMap<_, _>) =
                std::mem::take(&mut g.pending).into_iter().partition(|(id, _)| crate::inbox::hold_letter(id).is_some());
            g.pending = holds;
            rest.into_values().collect()
        };
        if drained.is_empty() {
            return;
        }
        self.notify_changed();
        for p in drained {
            let is_elicitation = p.elicitation().is_some();
            self.emit(closed_event(p.request_id, is_elicitation, "core", why));
        }
    }

    // ── 이벤트 ──────────────────────────────────────────────

    /// 이벤트에 seq를 붙여 저장하고, 구독자에게 나눠 준다
    pub fn emit(&self, body: EventBody) -> Option<Event> {
        self.emit_all(vec![body]).pop().flatten()
    }

    /// 이벤트 여럿을 [`Self::emit`]처럼 남기되 한 잠금 안에서 잇달아 남긴다: seq가 이어져 다른 이벤트(에이전트 출력 등)가 사이에 끼지 않는다
    /// (구독자에게도 seq 차례로 간다). 질문의 글 조각과 그 뒤 그림 조각 (porchr#30)
    pub fn emit_all(&self, bodies: Vec<EventBody>) -> Vec<Option<Event>> {
        // 목록 알림의 흐름 칸 (`inner`를 쥐기 전에 읽는다: `info`와 같은 차례)
        let flow = self.flow.lock().unwrap().clone();
        let appended: Vec<Appended> = {
            let mut g = self.inner.lock().unwrap();
            bodies
                .into_iter()
                .map(|body| {
                    let mut a = self.append_locked(&mut g, body);
                    // 목록에 알릴 값은 바꾼 그 잠금 안에서 뜬다: 잠금을 놓은 뒤 뜨면 그사이 다른 스레드가 연 다음 턴(sub의 끝 보고로 연 턴
                    // 등)을 달고 가서 쉼으로 바뀐 것(턴 끝)이 목록 알림에서 빠진다
                    if a.state_changed || a.listed_changed {
                        a.listed = Some(Box::new(self.info_of(&g, flow.clone())));
                    }
                    a
                })
                .collect()
        };
        appended.into_iter().map(|a| self.after_append(a)).collect()
    }

    /// [`Self::emit_all`]의 잠금 안: 세션 상태에 반영하고 기록에 붙인다
    fn append_locked(&self, g: &mut Inner, mut body: EventBody) -> Appended {
        // 다시 띄우려고 닫는 프로세스가 늦게 알린 앞 모드: 고른 모드를 덮지 않게 뺀다
        if let (EventBody::SessionState(p), Some(chosen)) = (&mut body, &g.chosen_mode) {
            p.permission_mode.take_if(|m| m != chosen);
        }
        let tasks_before = background_task_count(g);
        let (ev, state_changed, mode_changed, tokens_changed, compactions_changed) = {
            let mut changed = false;
            let mut mode_changed = false;
            if let EventBody::SessionState(SessionStatePatch { state: Some(s), .. }) = &body {
                if g.state != *s {
                    g.state = *s;
                    changed = true;
                }
            }
            if let EventBody::SessionState(SessionStatePatch { permission_mode: Some(m), .. }) = &body {
                // 한 프로세스 안에서 바뀌었다 (띄운 뒤 처음 알린 것은 뜬 모드다): 정한 모드가 없는 세션도 이어 띄울 때 이 모드를 넘긴다
                if g.cli_mode.as_ref().is_some_and(|c| c != m) && !g.meta.agent_permission_changed {
                    g.meta.agent_permission_changed = true;
                    mode_changed = true;
                }
                g.cli_mode = Some(m.clone());
                // 다시 띄울 때 이을 모드: 바뀌었을 때만 적는다
                if g.meta.agent_permission_mode.as_ref() != Some(m) {
                    g.meta.agent_permission_mode = Some(m.clone());
                    mode_changed = true;
                }
            }
            match &body {
                EventBody::SessionState(p) => merge_agent_state(&mut g.agent_state, p),
                EventBody::RateLimit(r) => g.rate = Some(r.clone()),
                EventBody::AgentLaunch(l) => g.launch = Some(l.clone()),
                _ => {}
            }
            match g.log.append(body) {
                Ok(ev) => {
                    if is_activity(&ev.body) {
                        g.updated_ts = ev.ts;
                    }
                    // 턴 끝에 에이전트가 알린 그 턴의 토큰을 세션 합에 (porchr#28): 남긴 턴 끝의 seq와 같이 적는다
                    let tokens_changed = crate::tokens::note_turn_end(&mut g.meta, &ev);
                    // 턴 끝: 지금 턴에 끝 까닭을 적는다 (쉼을 알리기 전에: 그 목록을 본 화면이 끝난 턴을 안다). 열린 턴의 첫 끝만: 턴을 열지
                    // 않은 채 온 턴 끝(모델을 부르지 않은 CLI 안쪽 턴 등)이 끝난 턴의 까닭을 덮지 않게
                    let in_turn = g.state.in_turn();
                    if let (EventBody::TurnEnded(t), Some(turn)) = (&ev.body, g.turn.as_mut()) {
                        if in_turn && turn.stop_reason.is_none() {
                            turn.stop_reason = Some(t.stop_reason.clone());
                            turn.is_error = t.is_error;
                        }
                    }
                    let compactions_changed = crate::compactions::note(&mut g.meta, &ev);
                    (Some(ev), changed, mode_changed, tokens_changed, compactions_changed)
                }
                Err(e) => {
                    plog!("{}", t!("session.event_save_failed", id = self.id, error = format!("{e:#}")));
                    (None, changed, mode_changed, false, false)
                }
            }
        };
        let tasks_now = background_task_count(g);
        if tasks_now > 0 {
            g.tasks_ended = None;
        } else if tasks_before > 0 && g.state == SessionState::Idle {
            g.tasks_ended = Some(std::time::Instant::now());
        }
        let listed_changed = compactions_changed || tasks_now != tasks_before;
        Appended { ev, state_changed, mode_changed, tokens_changed, listed_changed, compactions_changed, listed: None }
    }

    /// [`Self::emit_all`]의 잠금 밖: 남긴 이벤트 하나의 뒷일 (메타 저장, 턴 글·결과, 색인, 구독자에게 보내기)
    fn after_append(&self, a: Appended) -> Option<Event> {
        let Appended { ev, state_changed, mode_changed, tokens_changed, listed_changed: _, compactions_changed, listed } = a;
        if mode_changed || tokens_changed || compactions_changed {
            if let Err(e) = self.save_meta() {
                plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
            }
        }
        // 턴이 쉼·끝남이 됐다: 응답 길이를 지운다. 쉼을 알리기 전에 (그 이벤트를 본 연결이 낡은 값을 받지 않게)
        if state_changed && matches!(self.state(), SessionState::Idle | SessionState::Exited) {
            self.clear_progress();
        }
        if let Some(ev) = &ev {
            match &ev.body {
                EventBody::TurnEnded(t) => {
                    let text = self.turn_text();
                    let turn_start_seq = self.turn_start_seq();
                    let r = porchr_proto::rpc::TurnResult { turn_start_seq, seq: ev.seq, stop_reason: t.stop_reason.clone(), is_error: t.is_error, end: porchr_proto::rpc::TurnEnd::of(t), text };
                    {
                        let mut recent = self.recent_results.lock().unwrap();
                        if recent.len() >= RECENT_RESULTS_MAX {
                            recent.pop_front();
                        }
                        recent.push_back((r.clone(), ev.ts));
                    }
                    *self.last_result.lock().unwrap() = Some(r);
                }
                body => self.turn_text.lock().unwrap().feed(body),
            }
            // 턴 끝을 알리기 전에 그 턴을 검색 색인에 넣는다: turn_ended를 본 클라이언트가 바로 찾아도 찾힌다
            if matches!(ev.body, EventBody::TurnEnded(_)) {
                self.index_search_or_log();
            }
            let _ = self.events_tx.send(ev.clone());
        }
        if let Some(info) = listed {
            self.send_changed(info);
        }
        if state_changed {
            self.put_index_row();
        }
        ev
    }

    // ── 검색 색인 ───────────────────────────────

    /// 검색 색인에 넣은 마지막 seq 뒤를 넣는다. 턴이 끝날 때, 코어가 시작할 때 부른다 (같은 함수).
    /// 턴이 도는 중이면 마지막으로 끝난 턴까지만 (도는 턴의 글은 그 턴이 끝나야 찾힌다). 돌려주는 값: 넣은 문서 수
    pub fn index_search(&self) -> Result<usize> {
        let _one = self.search_lock.lock().unwrap();
        if *self.removed.lock().unwrap() {
            return Ok(0);
        }
        let search = self.index.search();
        let from = search.indexed_seq(&self.id)?;
        // 상태와 마지막 seq를 한 번에 본다: 턴 밖이었다면 그 seq까지의 메시지는 다 닫혔다
        let (last, in_turn) = {
            let g = self.inner.lock().unwrap();
            (g.log.last_seq(), g.state.in_turn())
        };
        if from >= last {
            return Ok(0);
        }
        let mut events = self.reader.read_after(from)?;
        events.retain(|e| e.seq <= last);
        let upto = if in_turn {
            match events.iter().rposition(|e| matches!(e.body, EventBody::TurnEnded(_))) {
                Some(i) => {
                    events.truncate(i + 1);
                    events[i].seq
                }
                None => return Ok(0),
            }
        } else {
            last
        };
        let docs = crate::search::message_docs(&events);
        search.put_messages(&self.id, &docs, upto)?;
        // 넣은 뒤에 뺀다: 보낸 글 목록은 여기서 빠진 글을 그 뒤에 읽는 색인에서 찾는다
        self.unindexed_prompts.lock().unwrap().retain(|d| d.seq.is_some_and(|s| s > upto));
        Ok(docs.len())
    }

    /// 사용자가 보낸 글 가운데 검색 색인에 아직 들지 않은 것 (보낸 글 목록, porchr#26). 색인을 읽기 **전에** 부른다: 넣은 seq를 여기서 읽으니,
    /// 그 뒤에 색인에 들어 여기서 빠진 글은 그 뒤에 읽는 색인에 있다 (둘 다에 있으면 읽는 쪽이 하나로 친다)
    pub fn unindexed_prompts(&self) -> Result<Vec<crate::search::SearchDoc>> {
        let held = self.unindexed_prompts.lock().unwrap().clone();
        if held.is_empty() || *self.removed.lock().unwrap() {
            return Ok(vec![]);
        }
        let upto = self.index.search().indexed_seq(&self.id)?;
        Ok(held.into_iter().filter(|d| d.seq.is_some_and(|s| s > upto)).collect())
    }

    /// [`Self::index_search`]를 하고, 못 하면 코어 기록에 남긴다 (원본은 괜찮다)
    fn index_search_or_log(&self) {
        if let Err(e) = self.index_search() {
            plog!("{}", t!("session.search_index_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    /// 검색 색인에서 이 세션을 뺀다 (`session.delete`). 넣는 중이면 끝난 뒤에 뺀다
    pub fn remove_search_docs(&self) -> Result<()> {
        let _one = self.search_lock.lock().unwrap();
        self.index.search().remove_docs(&self.id)
    }

    /// 이 세션이 마지막으로 낸 슬래시 명령 목록을 바꾼다. 같으면 false
    pub fn note_commands(&self, commands: &[porchr_proto::AvailableCommand]) -> bool {
        let mut g = self.last_commands.lock().unwrap();
        if g.as_deref() == Some(commands) {
            return false;
        }
        *g = Some(commands.to_vec());
        true
    }

    /// 상태를 바꿀 수 있는 일이 일어났다: 상태 표([`crate::domain::state`])대로 바꾼다. 세션 상태는 이 길로만 바뀐다
    pub(crate) fn on(&self, h: Happening) {
        if let Some(to) = crate::domain::state::next(self.state(), h) {
            self.emit(EventBody::SessionState(SessionStatePatch::state(to)));
        }
    }

    /// 시험이 세션을 그 상태로 둔다 (코어 코드는 [`Self::on`]으로만 바꾼다)
    #[cfg(test)]
    pub(crate) fn set_state(&self, state: SessionState) {
        if self.state() != state {
            self.emit(EventBody::SessionState(SessionStatePatch::state(state)));
        }
    }
}

// ── agent spec: 바꾸기, 턴 끝에 보낼 것, 보내기 잡아 두기, 맞대기 ─────────

/// spec을 바꾸기 전 값 ([`Session::change_spec`])
#[derive(Debug, Clone)]
pub(crate) struct SpecBefore {
    /// 바꾸기 전에 보이던 값 (정하지 않은 세션이면 설정 파일 값까지: `agent_spec`의 `previous`)
    pub shown: crate::spec::SpecFields,
    /// 바꾸기 전 세션에 남긴 값 (거절하면 이것으로 되돌린다)
    pub kept: crate::spec::SpecFields,
}

impl Session {
    /// 모델·effort를 바꾼다 (`session.spec.set`, 출처 `session`): 세션에 남기고 바꾼 칸의 맞대기를 지운다 (다음 알림에서 다시 맞댄다).
    /// 남기지 못하면 메모리를 되돌리고 그 까닭
    pub(crate) fn change_spec(&self, model: Option<&str>, effort: Option<&str>) -> Result<SpecBefore> {
        let step = self.flow_step();
        let before = {
            let mut g = self.inner.lock().unwrap();
            let before = SpecBefore { shown: self.shown_spec_of(&g, step), kept: crate::spec::SpecFields::of(&g.meta) };
            let mut now = before.kept.clone();
            if let Some(m) = model {
                now.model = Some((m.to_string(), porchr_proto::ValueOrigin::Session));
                g.model_differs = false;
            }
            if let Some(e) = effort {
                now.effort = Some((e.to_string(), porchr_proto::ValueOrigin::Session));
                g.effort_differs = false;
            }
            now.write(&mut g.meta);
            before
        };
        let kept = before.kept.clone();
        self.save_meta_or(|m| kept.write(m))?;
        Ok(before)
    }

    /// 거절한 칸을 되돌린다: 그 칸이 아직 보낸 값이면 바꾸기 전 값으로 (그사이 다시 바꿨으면 그대로 둔다). 되돌린 뒤 그 칸의 값
    pub(crate) fn revert_spec(&self, field: crate::spec::Field, sent: &str, before: Option<(String, porchr_proto::ValueOrigin)>) -> Option<String> {
        let (now, changed) = {
            let mut g = self.inner.lock().unwrap();
            let mut f = crate::spec::SpecFields::of(&g.meta);
            let slot = match field {
                crate::spec::Field::Model => &mut f.model,
                crate::spec::Field::Effort => &mut f.effort,
            };
            let changed = slot.as_ref().is_some_and(|(v, _)| v == sent);
            if changed {
                *slot = before;
                f.write(&mut g.meta);
                self.compare_spec(&mut g);
            }
            let now = match field {
                crate::spec::Field::Model => f.model,
                crate::spec::Field::Effort => f.effort,
            };
            (now.map(|(v, _)| v), changed)
        };
        if changed {
            if let Err(e) = self.save_meta() {
                plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
            }
            self.notify_changed();
        }
        now
    }

    /// 턴이 도는 동안 바꾼 칸을 턴 끝에 보낼 것에 더한다 (`spec.pending`)
    pub(crate) fn add_spec_pending(&self, p: crate::spec::PendingSpec) {
        let mut g = self.inner.lock().unwrap();
        let merged = match g.spec_pending.take() {
            Some(old) => old.merge(p),
            None => p,
        };
        g.spec_pending = Some(merged);
    }

    /// 턴 끝에 보낼 것을 꺼낸다
    pub(crate) fn take_spec_pending(&self) -> Option<crate::spec::PendingSpec> {
        self.inner.lock().unwrap().spec_pending.take()
    }

    pub(crate) fn has_spec_pending(&self) -> bool {
        self.inner.lock().unwrap().spec_pending.is_some()
    }

    /// 보낼 값: 바꾼 칸의 지금 값. 모델을 바꾸면 spec의 effort도 다시 보낸다 (모델마다 받는 단계가 달라 CLI가 effort를 다시 정한다)
    pub(crate) fn spec_to_send(&self, change: &crate::spec::PendingSpec) -> (Option<String>, Option<String>) {
        let f = self.spec_fields();
        let model = change.model.as_ref().and(f.model().map(String::from));
        let effort = (change.effort.is_some() || model.is_some()).then(|| f.effort().map(String::from)).flatten();
        (model, effort)
    }

    /// 지금 프로세스가 마지막으로 알린 모델·effort (`agent_spec`의 `reported`: 알리지 않은 칸은 빠진다)
    pub(crate) fn reported_spec(&self) -> Option<porchr_proto::SpecValues> {
        let g = self.inner.lock().unwrap();
        let r = g.reported.as_ref()?;
        Some(porchr_proto::SpecValues { model: r.model.clone(), effort: r.effort.clone().flatten(), permission_mode: None })
    }

    /// 맞대기 결과 (모델, effort)
    pub(crate) fn spec_differs(&self) -> (bool, bool) {
        let g = self.inner.lock().unwrap();
        (g.model_differs, g.effort_differs)
    }

    /// 다시 맞댄다 (알린 값이 있을 때): spec 모델은 모델 목록으로 푼 id로, effort는 그대로. 바뀌었나
    fn compare_spec(&self, g: &mut Inner) -> bool {
        let Some(r) = g.reported.clone() else { return false };
        let f = crate::spec::SpecFields::of(&g.meta);
        let models = self.models.get(&self.agent).unwrap_or_default();
        let model = match (f.model(), r.model.as_deref()) {
            (Some(spec), Some(reported)) => crate::spec::model_differs(spec, reported, &models),
            _ => false,
        };
        let effort = crate::spec::effort_differs(f.effort(), r.effort.as_ref().map(|e| e.as_deref()));
        let changed = (model, effort) != (g.model_differs, g.effort_differs);
        (g.model_differs, g.effort_differs) = (model, effort);
        changed
    }

    /// 다른 세션이 받은 알린 값을 넘겨받아 맞댄다 (`/clear`로 가른 새 세션: 같은 프로세스다)
    pub(crate) fn carry_reported_from(&self, from: &Session) {
        let reported = from.inner.lock().unwrap().reported.clone();
        let changed = {
            let mut g = self.inner.lock().unwrap();
            g.reported = reported;
            self.compare_spec(&mut g)
        };
        if changed {
            self.notify_changed();
        }
    }

    /// 다시 맞대고 바뀌었으면 목록에 알린다 (모델 목록을 새로 받았을 때)
    fn recompare_spec(&self) {
        let changed = self.compare_spec(&mut self.inner.lock().unwrap());
        if changed {
            self.notify_changed();
        }
    }

    /// 보내기를 잡아 둔다 (턴 끝이면 그 `turn_ended`를 남기기 전에). 그 세대
    pub(crate) fn hold_for_spec(&self) -> u64 {
        let gen = self.spec_gen.fetch_add(1, Ordering::SeqCst) + 1;
        *self.spec_hold.lock().unwrap() = Some(gen);
        self.spec_waiting.send_replace(true);
        gen
    }

    /// spec 보내기 답을 기다리는 중인가
    pub fn spec_held(&self) -> bool {
        *self.spec_waiting.borrow()
    }

    /// 그 턴은 끝났는데 답을 기다리며 쉼으로 두지 않았다 (되감기, spec 보내기)
    pub fn turn_end_held(&self) -> bool {
        self.rewind_held() || self.spec_held()
    }

    /// 잡아 두기를 푼다 (에이전트가 스스로 턴을 열었다, 프로세스가 끝났다). 잡아 두고 있었나
    fn release_spec(&self) -> bool {
        let held = self.spec_hold.lock().unwrap().take().is_some();
        if held {
            self.spec_waiting.send_replace(false);
        }
        held
    }

    /// 세대 `gen`의 보내기가 끝났다: 아직 그 잡아 두기면 풀고, 턴 끝에 잡았으면(턴이 도는 상태로 남았다) 쉼으로 (되감기 답도 기다리면
    /// 그쪽이 쉼으로 둔다). 풀었나
    pub(crate) fn end_spec_hold(&self, gen: u64) -> bool {
        let mut h = self.spec_hold.lock().unwrap();
        if *h != Some(gen) {
            return false;
        }
        *h = None;
        self.spec_waiting.send_replace(false);
        // 값만 꺼낸다: watch 읽기 잠금을 쥔 채 이벤트를 남기지 않게
        let other_held = *self.rewind_waiting.borrow();
        self.on(Happening::HoldReleased { other_held });
        true
    }

    /// spec 보내기 답을 기다리는 중이면 끝날 때까지 (`limit`까지) 기다린다: 그사이 온 질문은 답 뒤에 받는다
    pub async fn spec_settled(&self, limit: std::time::Duration) {
        let mut rx = self.spec_waiting.subscribe();
        let _ = tokio::time::timeout(limit, rx.wait_for(|held| !*held)).await;
    }

    /// 코어가 세션 없이 받은 새 목록을 낼까 (hub/agent_check.rs): 이 코어가 뜬 뒤 목록을 낸 적이 있고(기억한 목록이 없었으면 빈 목록으로
    /// 적어 둔다) 낸 목록과 다르면 적고 true. 낸 적이 없는 세션(손대지 않은 옛 세션)은 false
    pub(crate) fn offer_models(&self, models: &[porchr_proto::AgentModel]) -> bool {
        let mut g = self.last_models.lock().unwrap();
        match g.as_deref() {
            Some(last) if last != models => {
                *g = Some(models.to_vec());
                true
            }
            _ => false,
        }
    }

    /// 에이전트가 알린 모델 목록을 낸다: 기억해 두고, 이 세션이 같은 목록을 이미 냈으면 쓰지 않는다. 냈나
    pub fn note_models(&self, models: &[porchr_proto::AgentModel]) -> bool {
        let mut g = self.last_models.lock().unwrap();
        if g.as_deref() == Some(models) {
            return false;
        }
        *g = Some(models.to_vec());
        true
    }
}

impl AgentSink for Session {
    fn settings_reported(&self, model: Option<&str>, effort: Option<Option<&str>>) {
        let changed = {
            let mut g = self.inner.lock().unwrap();
            let mut r = g.reported.clone().unwrap_or_default();
            if let Some(m) = model {
                r.model = Some(m.to_string());
            }
            if let Some(e) = effort {
                r.effort = Some(e.map(String::from));
            }
            g.reported = Some(r);
            self.compare_spec(&mut g)
        };
        if changed {
            self.notify_changed();
        }
    }

    fn raw(&self, io: RawIo<'_>) {
        if let Err(e) = self.inner.lock().unwrap().log.append_raw(io) {
            plog!("{}", t!("session.raw_save_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    fn event(&self, mut body: EventBody) {
        // porchr 버전은 코어가 채운다 (어댑터마다 잊지 않게)
        if let EventBody::AgentLaunch(l) = &mut body {
            l.porchr_version.get_or_insert_with(|| crate::PORCHR_VERSION.to_string());
        }
        let ended = matches!(body, EventBody::TurnEnded(_));
        let counted = matches!(&body, EventBody::TurnEnded(TurnEnded { tokens: Some(_), .. }));
        if let EventBody::AvailableCommandsUpdate(c) = &body {
            self.commands.put(&self.agent, &self.cwd, &c.available_commands);
            // 이 세션이 이미 같은 목록을 냈으면(새 세션에 낸 기억한 목록 등) 또 쓰지 않는다 (목록이 25KB쯤이다)
            if !self.note_commands(&c.available_commands) {
                return;
            }
        }
        // 모델 목록: 에이전트마다 기억하고(새 세션에 낸다), 같은 목록은 또 쓰지 않는다. 새 목록으로 spec 모델을 다시 맞댄다.
        // 로그인하지 않은 CLI가 알린 줄어든 목록(`login: false`)은 기억한 목록을 덮지 않고 에이전트 상태의 로그인만 바꾼다 (이 세션의
        // 이벤트는 그대로 남긴다)
        if let EventBody::AvailableModels(m) = &body {
            self.agents.session_models(&self.agent, &m.models, m.login);
            if !self.note_models(&m.models) {
                return;
            }
            self.recompare_spec();
        }
        // 턴 밖에서 에이전트의 출력이 오면 에이전트가 스스로 턴을 시작한 것이다. 되감기 답을 기다리는 동안(앞 턴은 끝났다)도 그렇다:
        // 앞 턴을 쉼으로 닫고 새 턴을 연다 (porchr#27, 그 답이 와도 되감음을 남기지 않는다)
        if opens_turn(&body) && self.release_rewind(RewindRelease::AgentTurn) {
            plog!("{}", t!("session.rewind_superseded", id = self.id));
            self.on(Happening::TurnPreempted);
        }
        // spec 보내기 답을 기다리는 동안도 같다 (보낸 것은 이미 CLI에 갔다)
        if opens_turn(&body) && self.release_spec() {
            self.on(Happening::HoldReleased { other_held: self.rewind_held() });
        }
        if opens_turn(&body) && self.state() == SessionState::Idle {
            self.begin_agent_turn(!from_another_cli_session(&body));
        }
        self.note_for_rewind(&body);
        let ev = self.emit(body);
        // 에이전트마다 가장 최근 구독 사용률: 어느 세션이든 에이전트가 알린 값만. 값이 바뀌었으면 모든 연결에.
        // 코어가 남기는 사용률(`/clear`로 가른 새 세션 머리줄에 다시 내는 앞 세션의 값)은 받은 값이 아니라 여기를 지나지 않는다
        // (그사이 다른 세션이 알린 새 값을 옛 값으로 되돌리지 않게)
        if let Some(Event { ts, body: EventBody::RateLimit(r), .. }) = &ev {
            self.usage.note(&self.agent, r, *ts, &self.id, |u| {
                let _ = self.changes_tx.send(SessionChange::Usage(Box::new(u.clone())));
            });
        }
        if ended {
            self.close_pending(&t!("session.closed_turn_ended"));
            // 되감기 답을 기다리면 쉼은 답 뒤에 (porchr#27, [`Self::end_rewind`])
            // spec 보내기 답을 기다리면 쉼은 답 뒤에 ([`Self::end_spec_hold`])
            let held = self.turn_end_held();
            let idle_now = !held && self.state() != SessionState::Idle;
            self.on(Happening::TurnEnded { held });
            // 세션의 토큰 합이 바뀌었다 (porchr#28): 쉼 알림에 이미 든다. 쉼으로 바뀌지 않았으면 따로 알린다
            if counted && !idle_now {
                self.notify_changed();
            }
            // 턴 끝 뒤의 상태 이벤트까지 넣은 것으로 친다 (다음에 다시 읽지 않게)
            self.index_search_or_log();
        }
    }

    fn permission_requested(&self, request: PermissionRequest, agent_data: Value) {
        let pending = Pending { request_id: request.request_id.clone(), kind: PendingKind::Permission(request.pending()), agent_data };
        self.add_pending(pending, EventBody::PermissionRequest(request));
    }

    fn elicitation_requested(&self, request: ElicitationRequest, agent_data: Value) {
        let pending = Pending { request_id: request.request_id.clone(), kind: PendingKind::Elicitation(request.clone()), agent_data };
        self.add_pending(pending, EventBody::ElicitationRequest(request));
    }

    fn request_withdrawn(&self, request_id: &str) {
        if let Ok(p) = self.take_pending(Some(request_id), Want::Any) {
            let is_elicitation = p.elicitation().is_some();
            self.emit(closed_event(p.request_id, is_elicitation, "agent", &t!("session.closed_withdrawn")));
            self.resume_if_no_pending();
        }
    }

    /// 도는 턴의 값만 쥔다. 턴 밖에서 온 값(에이전트가 스스로 연 턴의 첫 이벤트 앞)은 버린다: 쉬는 세션의 진행 줄은 보이지 않고,
    /// 값은 늘 이번 턴의 누적이라 턴이 열린 뒤의 값이 그때까지를 다 담는다. 상태는 값의 잠금 안에서 본다: 다른 스레드가 쉼으로 바꾸고
    /// 지우는 것(상태를 바꾼 뒤 이 잠금으로 지운다)과 엇갈려도 낡은 값이 남지 않게
    fn turn_progress(&self, chars: u64) {
        self.progress.send_if_modified(|v| {
            let in_turn = matches!(self.state(), SessionState::Running | SessionState::AwaitingPermission);
            in_turn && v.replace(chars) != Some(chars)
        });
    }

    fn agent_title_changed(&self, title: &str) {
        self.take_cli_name(title);
    }

    fn logged_out(&self) {
        self.agents.set_login(&self.agent, false);
    }

    fn agent_titled(&self, title: &str) {
        let Some(title) = crate::hub::clean_title(Some(title)) else { return };
        if let Err(e) = self.title_answered(title) {
            plog!("{}", t!("session.meta_save_failed", id = self.id, error = format!("{e:#}")));
        }
    }

    fn exited(&self, code: Option<i32>) {
        self.process.lock().unwrap().take();
        // 프로세스와 같이 백그라운드 작업도 끝났다: 다시 띄운 프로세스가 알리기 전까지 옛 목록을 세지 않는다 (상태 바뀜이 목록에 알린다)
        self.drop_background_tasks();
        self.set_record_mark(None);
        self.end_process_names();
        self.close_pending(&t!("session.closed_process_exited"));
        // 되감기 답을 기다리던 턴은 이미 끝났다 (porchr#27): 턴 끝을 또 남기지 않는다. 답은 오지 않는다 (어댑터가 "답 없음"으로 채운다)
        let rewind_held = self.release_rewind(RewindRelease::Exited);
        let spec_held = self.release_spec();
        // 턴 끝에 보낼 spec은 보낼 프로세스가 없다: 다음에 띄울 때 실행 인자로 간다 (목록에는 아래 상태 바꾸기로 알린다)
        let dropped = self.inner.lock().unwrap().spec_pending.take();
        if self.state().in_turn() && !rewind_held && !spec_held {
            self.emit(EventBody::TurnEnded(TurnEnded::new("process_exited", true)));
        }
        // 대화에도 남긴다: 그 칸들은 이제 다음에 띄울 때 간다 (턴 끝에 보낸다던 requested를 UI가 닫을 수 있게)
        if let Some(p) = &dropped {
            self.note_spec_next_launch(p);
        }
        let had_pending = dropped.is_some();
        let was = self.state();
        self.on(Happening::ProcessGone);
        if had_pending && was == SessionState::Exited {
            self.notify_changed();
        }
        self.index_search_or_log();
        plog!("{}", t!("session.agent_exited", id = self.id, code = format!("{code:?}")));
    }
}

/// `take_pending`이 찾는 종류
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Permission,
    Elicitation,
    Any,
}

impl Want {
    fn matches(self, p: &Pending) -> bool {
        match self {
            Want::Permission => p.permission().is_some(),
            Want::Elicitation => p.elicitation().is_some(),
            Want::Any => true,
        }
    }
}

impl Session {
    /// 에이전트가 남긴 백그라운드 작업 수 (`SessionInfo.backgroundTaskCount`)
    pub fn background_tasks(&self) -> u32 {
        background_task_count(&self.inner.lock().unwrap())
    }

    /// 에이전트가 남긴 백그라운드 작업들의 설명 (없으면 작업 id)
    pub(crate) fn background_task_names(&self) -> Vec<String> {
        let g = self.inner.lock().unwrap();
        if g.state == SessionState::Exited {
            return vec![];
        }
        g.agent_state.background_tasks.iter().flatten().map(|t| t.description.clone().unwrap_or_else(|| t.task_id.clone())).collect()
    }
}

/// 지금 도는 백그라운드 작업 수 (`SessionInfo.backgroundTaskCount`): 에이전트가 알린 마지막 목록의 길이. 프로세스가 없으면 0
fn background_task_count(g: &Inner) -> u32 {
    if g.state == SessionState::Exited {
        return 0;
    }
    g.agent_state.background_tasks.as_ref().map_or(0, |t| t.len() as u32)
}

/// `session_state`의 `state` 밖의 칸을 합친다 (온 칸만 바꾼다). 칸을 빠짐없이 풀어서, 칸이 늘면 여기서 컴파일이 멈춘다
fn merge_agent_state(into: &mut SessionStatePatch, p: &SessionStatePatch) {
    let SessionStatePatch { state: _, model, model_name, permission_mode, login, tools, mcp_servers, agent_version, background_tasks, effort } = p;
    fn take<T: Clone>(into: &mut Option<T>, from: &Option<T>) {
        if from.is_some() {
            into.clone_from(from);
        }
    }
    take(&mut into.model, model);
    // 모델 표시 이름은 그 모델의 것: 모델이 온 patch의 이름으로 바꾼다 (이름이 없는 모델이면 지운다). 이름만 오면 이름만
    if model.is_some() {
        into.model_name.clone_from(model_name);
    } else {
        take(&mut into.model_name, model_name);
    }
    take(&mut into.permission_mode, permission_mode);
    take(&mut into.login, login);
    take(&mut into.tools, tools);
    take(&mut into.mcp_servers, mcp_servers);
    take(&mut into.agent_version, agent_version);
    take(&mut into.background_tasks, background_tasks);
    take(&mut into.effort, effort);
}

/// 답을 받기 전에 닫힌 권한 요청이나 질문
fn closed_event(request_id: String, is_elicitation: bool, by: &str, why: &str) -> EventBody {
    if is_elicitation {
        EventBody::ElicitationResolved(ElicitationResolved {
            request_id,
            action: ElicitationAction::Cancel,
            content: None,
            by: by.into(),
            message: Some(why.into()),
            sent_message: None,
        })
    } else {
        EventBody::PermissionResolved(PermissionResolved {
            request_id,
            decision: Decision::Cancelled,
            option_id: None,
            by: by.into(),
            message: Some(why.into()),
            sent_message: None,
            sent_after_turn: false,
        })
    }
}

/// 턴 밖에서 오면 에이전트가 턴을 시작했다고 보는 이벤트 (상태·사용량 같은 것은 턴 밖에서도 온다).
/// CLI 자체의 세션끼리 메시지로 받은 글도 연다: 그 글이 그 턴의 맨 앞이 된다
fn opens_turn(body: &EventBody) -> bool {
    matches!(
        body,
        EventBody::AgentMessageChunk(_)
            | EventBody::AgentThoughtChunk(_)
            | EventBody::ToolCall(_)
            | EventBody::ToolCallUpdate(_)
            | EventBody::Plan(_)
    ) || matches!(body, EventBody::AgentOutput(o) if o.kind == porchr_proto::AgentOutputKind::PeerMessage)
}

/// CLI 자체의 길(Claude Code `SendMessage`)로 다른 CLI 세션이 보낸 글인가: 부모가 맡긴 일이 아니다. 같은 세션 안 하위 에이전트가 보낸
/// 글(`_meta.porchr.peer.task`)은 그 일이다
fn from_another_cli_session(body: &EventBody) -> bool {
    matches!(body, EventBody::AgentOutput(o) if o.kind == porchr_proto::AgentOutputKind::PeerMessage
        && o.meta.as_ref().is_none_or(|m| m.pointer("/porchr/peer/task").is_none()))
}

/// 마지막 활동 시각을 올리는 이벤트인가: 이름 바꾸기(`session_renamed`)는 기록일 뿐 활동이 아니다 (최근 순 목록에서 이름만 바꾼
/// 세션이 위로 가지 않게)
fn is_activity(body: &EventBody) -> bool {
    !matches!(body, EventBody::SessionRenamed(_))
}

/// 세션 종류: 부모가 있으면 sub, 흐름의 2단계부터(`step`, 흐름이 넘겨 만든 세션)면 흐름 단계, 아니면 main (흐름의 첫 단계는 main으로 만들었다)
fn kind_of(m: &SessionMeta, step: Option<u32>) -> crate::config::SessionKind {
    match (&m.parent_session_id, step) {
        (Some(_), _) => crate::config::SessionKind::Sub,
        (None, Some(n)) if n > 1 => crate::config::SessionKind::Flow,
        (None, _) => crate::config::SessionKind::Main,
    }
}

/// 아직 띄운 적 없고 권한 모드도 정하지 않았나 ([`Session::permission_undecided`])
fn undecided(m: &SessionMeta) -> bool {
    !m.started && m.permission_mode.is_none() && m.permission_origin.is_none()
}

/// 코어가 세션을 열 때의 마지막 활동 시각: 읽은 이벤트 중 활동인 마지막 것. 읽은 이벤트가 없으면 이벤트 파일의 수정 시각, 이름 바꾸기만
/// 있었으면 만든 시각
fn last_activity(events: &[Event], file_ts: Option<u64>, created_ts: u64) -> u64 {
    match events.iter().rev().find(|e| is_activity(&e.body)) {
        Some(e) => e.ts,
        None if events.is_empty() => file_ts.unwrap_or(created_ts),
        None => created_ts,
    }
}

/// 보이는 이름과 그 출처: 사용자가 바꾼 이름, 없으면 자동 이름 (출처가 적혀 있지 않으면 첫 질문: 출처 칸이 생기기 전 세션)
fn shown_title(m: &SessionMeta) -> (Option<String>, Option<TitleSource>) {
    match (&m.user_title, &m.title) {
        (Some(u), _) => (Some(u.clone()), Some(TitleSource::User)),
        (None, Some(t)) => (Some(t.clone()), Some(m.title_source.filter(|s| *s != TitleSource::Unknown).unwrap_or(TitleSource::Prompt))),
        (None, None) => (None, None),
    }
}

/// 기록에서 마지막으로 끝난 턴 (그 턴의 첫 이벤트부터 `turn_ended`까지). 앞이 잘린 턴은 그 안의 글만 본다
fn result_in(events: &[Event]) -> Option<porchr_proto::rpc::TurnResult> {
    let end = events.iter().rposition(|e| matches!(e.body, EventBody::TurnEnded(_)))?;
    let EventBody::TurnEnded(t) = &events[end].body else { return None };
    // 그 턴은 앞 턴 끝 다음부터 (없으면 처음부터)
    let start = events[..end].iter().rposition(|e| matches!(e.body, EventBody::TurnEnded(_))).map_or(0, |i| i + 1);
    let mut text = TurnText::default();
    for e in &events[start..end] {
        text.feed(&e.body);
    }
    Some(porchr_proto::rpc::TurnResult {
        turn_start_seq: events.get(start).map(|e| e.seq).unwrap_or(0),
        seq: events[end].seq,
        stop_reason: t.stop_reason.clone(),
        is_error: t.is_error,
        end: porchr_proto::rpc::TurnEnd::of(t),
        text: text.text(),
    })
}

/// 잡아 둔 우편함 글의 권한 요청 (받는 세션이 우회 모드). 제목·답 이름은 사용자 글 언어, 글은 보낸 그대로 보인다
pub fn hold_request(l: &crate::inbox::Letter, sender_title: Option<&str>) -> PermissionRequest {
    use porchr_proto::{ContentBlock, PermissionOption, PermissionOptionKind, ToolCallContent, ToolCallUpdate, ToolKind};
    let from = l.from.as_deref().unwrap_or("?");
    let short: String = from.chars().take(8).collect();
    let title = match sender_title {
        Some(t) => t!("session.hold_title_named", id = short, title = t).into_owned(),
        None => t!("session.hold_title", id = short).into_owned(),
    };
    PermissionRequest {
        request_id: l.hold_request_id(),
        tool_call: ToolCallUpdate {
            tool_call_id: l.hold_request_id(),
            kind: Some(ToolKind::Other),
            title: Some(title),
            content: Some(vec![ToolCallContent::Content { content: ContentBlock::text(l.text.clone()) }]),
            raw_input: Some(serde_json::json!({"fromSessionId": from, "messageId": l.id, "text": l.text})),
            ..Default::default()
        },
        options: vec![
            PermissionOption { option_id: "deliver".into(), name: t!("session.hold_deliver").into_owned(), kind: PermissionOptionKind::AllowOnce },
            PermissionOption { option_id: "drop".into(), name: t!("session.hold_drop").into_owned(), kind: PermissionOptionKind::RejectOnce },
        ],
        meta: Some(serde_json::json!({"porchr": {"held": {"messageId": l.id, "fromSessionId": from}}})),
    }
}

/// 마지막 턴의 이벤트에서 마지막 상태와, 답을 못 받은 권한 요청·질문(id, 질문인가)을 찾는다
fn scan_turn(events: &[Event]) -> (Option<SessionState>, Vec<(String, bool)>) {
    let mut last = None;
    let mut open: Vec<(String, bool)> = Vec::new();
    for ev in events {
        match &ev.body {
            EventBody::SessionState(SessionStatePatch { state: Some(s), .. }) => last = Some(*s),
            // 턴 끝 뒤 쉼을 남기기 전에 코어가 죽었다 (되감기 답을 기다리는 동안, porchr#27): 그 턴은 끝났다
            EventBody::TurnEnded(_) => last = Some(SessionState::Idle),
            // 잡아 둔 우편함 글의 요청은 턴과 상관없다 (코어가 다시 뜨면 우편함에서 되살린다)
            EventBody::PermissionRequest(p) if crate::inbox::hold_letter(&p.request_id).is_none() => open.push((p.request_id.clone(), false)),
            EventBody::ElicitationRequest(p) => open.push((p.request_id.clone(), true)),
            EventBody::PermissionResolved(p) => open.retain(|(r, _)| r != &p.request_id),
            EventBody::ElicitationResolved(p) => open.retain(|(r, _)| r != &p.request_id),
            _ => {}
        }
    }
    (last, open)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::index::NoIndex;
    use porchr_proto::{ElicitationMode, ElicitationSchema, ToolCallUpdate, PROTOCOL_VERSION};

    fn channels() -> Channels {
        Channels {
            events: broadcast::channel(64).0,
            changes: broadcast::channel(64).0,
            commands: Arc::new(CommandCache::memory()),
            usage: Arc::new(UsageStore::memory()),
            spec_defaults: Default::default(),
            launch_modes: Default::default(),
            agents: Arc::new(crate::agents::AgentStatuses::memory(Arc::new(crate::spec::ModelCache::memory()))),
        }
    }

    fn meta(started: bool) -> SessionMeta {
        SessionMeta {
            format: store::SESSION_FORMAT,
            session_id: "s".into(),
            agent: "claude".into(),
            cwd: "/".into(),
            created_ts: 0,
            started,
            permission_mode: None,
            permission_origin: None,
            agent_permission_mode: None,
            agent_permission_changed: false,
            agent_record_seen: None,
            model: None,
            model_origin: None,
            effort: None,
            effort_origin: None,
            spec_decided: Some(false),
            unpicked_spec: None,
            turns: 0,
            turn_start_seq: 0,
            title: None,
            title_source: None,
            user_title: None,
            agent_title: None,
            title_asked: None,
            order: None,
            agent_session_id: None,
            fork_agent_session: None,
            forked_from: None,
            adopted_from: None,
            forked_to: vec![],
            origins_filled: false,
            tokens: None,
            tokens_seq: 0,
            tokens_filled: false,
            compactions: 0,
            compactions_seq: 0,
            compactions_filled: false,
            cleared_from: None,
            cleared_to: vec![],
            parent_session_id: None,
            spawned_by: None,
            working_for: None,
            permission_capped: false,
            deleting: false,
        }
    }

    fn request(id: &str) -> PermissionRequest {
        PermissionRequest {
            request_id: id.into(),
            tool_call: ToolCallUpdate { tool_call_id: "t".into(), ..Default::default() },
            options: vec![],
            meta: None,
        }
    }

    fn question(id: &str) -> ElicitationRequest {
        ElicitationRequest {
            request_id: id.into(),
            mode: ElicitationMode::Form,
            tool_call_id: None,
            message: "?".into(),
            requested_schema: ElicitationSchema { type_: Default::default(), title: None, description: None, properties: Default::default(), required: vec![] },
            meta: None,
        }
    }

    /// 메타 저장은 저장하는 때의 메타를 쓴다. 두 쪽이 다른 칸을 같이 고쳐도, 먼저 복사해 둔 낡은 메타가 나중에 써져
    /// 다른 쪽이 고친 칸을 되돌리지 않는다 (이름 복사 → 순서 값 복사·쓰기 → 이름 쓰기가 순서 값을 되돌렸다)
    #[test]
    fn concurrent_meta_saves_do_not_lose_a_field() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        for round in 0..200u64 {
            let (s1, s2) = (s.clone(), s.clone());
            let names = std::thread::spawn(move || (0..20).for_each(|i| drop(s1.rename(Some(format!("이름 {round} {i}"))).unwrap())));
            let orders = std::thread::spawn(move || (0..20).for_each(|i| s2.set_order(round * 100 + i).unwrap()));
            names.join().unwrap();
            orders.join().unwrap();
            let m = store::read_meta(&dir).unwrap();
            let g = s.inner.lock().unwrap();
            assert_eq!((m.user_title.as_deref(), m.order), (g.meta.user_title.as_deref(), g.meta.order), "{round}번째: 파일이 메모리와 같다");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// porchr#8: 도는 턴의 응답 길이는 이벤트가 아니다 (seq가 늘지 않고, id 없는 글 조각 사이에 와도 이번 턴의 글이 끊기지 않는다).
    /// 도는 턴에만 쥐고 턴이 끝나면 지운다
    #[test]
    fn turn_progress_is_not_an_event_and_is_cleared_at_the_turn_end() {
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let s = Session::open(meta(true), dirs.dir(), &channels(), Arc::new(NoIndex)).unwrap();
        s.turn_progress(9);
        assert_eq!(s.turn_chars(), None, "턴이 돌지 않는 세션(프로세스 없음)에 온 값은 버린다");
        s.set_state(SessionState::Idle);
        s.turn_progress(9);
        assert_eq!(s.turn_chars(), None, "쉬는 세션에 온 값도");
        let chunk = |t: &str| EventBody::AgentMessageChunk(ContentChunk::text(t, None));
        s.event(chunk("바나"));
        assert_eq!(s.state(), SessionState::Running, "에이전트가 턴을 열었다");
        let seq = s.last_seq();
        s.turn_progress(8);
        s.turn_progress(16);
        assert_eq!((s.last_seq(), s.turn_chars()), (seq, Some(16)), "기록에 남지 않는다");
        s.event(chunk("나"));
        assert_eq!(s.turn_text().as_deref(), Some("바나나"), "글 조각 사이에 와도 이번 턴의 글이 이어진다");
        s.event(EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
        assert_eq!((s.state(), s.turn_chars()), (SessionState::Idle, None), "턴이 끝나면 지운다");
        s.event(chunk("다음 턴"));
        assert_eq!(s.turn_chars(), None, "다음 턴은 비어서 시작한다");
    }

    /// porchr#28: 턴 끝에 에이전트가 알린 그 턴의 몫을 세션 합에 더하고 `session.json`에 (더한 턴 끝의 seq와 같이) 쓴다. 쉼 알림의
    /// `SessionInfo`에 이미 든다. 몫이 없는 턴 끝은 세지 않는다. 코어가 턴 끝을 남긴 뒤 `session.json`을 쓰기 전에 꺼졌으면 다시 열 때
    /// 목록 알림 가운데 쉼이 된 것들의 턴 (차례대로)
    fn idle_turns(changes: &mut broadcast::Receiver<SessionChange>) -> Vec<Option<porchr_proto::TurnInfo>> {
        let mut out = vec![];
        while let Ok(c) = changes.try_recv() {
            if let SessionChange::Updated(i) = c {
                if i.state == SessionState::Idle {
                    out.push(i.turn.clone());
                }
            }
        }
        out
    }

    /// 턴을 연 것 (`SessionInfo.turn`): 사용자 글, 다른 세션의 글, 흐름 넘기기, 에이전트가 스스로, 이어 가기(멈춘 턴을 연 것 그대로).
    /// 턴이 끝나 쉼을 알리는 목록에 그 턴의 끝 까닭이 이미 든다
    #[test]
    fn the_turn_says_who_opened_it_and_how_it_ended() {
        use crate::inbox::Letter;
        use porchr_proto::{SessionMessageKind, TurnInfo};
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let ch = channels();
        let mut changes = ch.changes.subscribe();
        let s = Session::open(meta(false), dirs.dir(), &ch, Arc::new(NoIndex)).unwrap();
        assert_eq!(s.info().turn, None, "열린 턴이 없다");
        let open = |opener, from: Option<&str>| Some(TurnInfo { opener, from_session_id: from.map(String::from), stop_reason: None, is_error: false });
        let ended = |opener, from: Option<&str>, why: &str, is_error| Some(TurnInfo { opener, from_session_id: from.map(String::from), stop_reason: Some(why.into()), is_error });

        s.begin_turn("질문");
        assert_eq!(s.info().turn, open(TurnOpener::User, None));
        end_turn(&s);
        assert_eq!(idle_turns(&mut changes), vec![ended(TurnOpener::User, None, "end_turn", false)], "쉼 알림에 그 턴의 끝");

        // 턴 밖에서 에이전트의 출력: 에이전트가 스스로 연 턴
        AgentSink::event(&*s, agent("작업이 끝났다", "m1"));
        assert_eq!(s.info().turn, open(TurnOpener::Agent, None));
        AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("error", true)));
        assert_eq!(idle_turns(&mut changes), vec![ended(TurnOpener::Agent, None, "error", true)]);

        s.begin_mail_turn(&[Letter::new(Some("main1".into()), None, SessionMessageKind::Message, "해 줘".into()), Letter::new(Some("main2".into()), None, SessionMessageKind::Message, "또".into())], None);
        assert_eq!(s.info().turn, open(TurnOpener::Session, Some("main1")), "글이 여럿이면 첫 글을 보낸 세션");
        end_turn(&s);
        s.begin_mail_turn(&[Letter::new(Some("step1".into()), None, SessionMessageKind::Handoff, "보고".into())], None);
        assert_eq!(s.info().turn, open(TurnOpener::Flow, Some("step1")));
        end_turn(&s);
        let auto = porchr_proto::AutoContinue {
            state: porchr_proto::AutoContinueState::Continued,
            resets_at: 1,
            limit_type: None,
            continue_at: None,
            attempt: Some(1),
            max_attempts: 3,
            text: Some("이어 가기".into()),
            reason: None,
        };
        s.begin_auto_turn(auto, None, (TurnOpener::Session, Some("main1".into())));
        assert_eq!(s.info().turn, open(TurnOpener::Session, Some("main1")), "이어 간 턴은 멈춘 턴을 연 것 그대로");
        AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("cancelled", false)));
        let idle = idle_turns(&mut changes);
        assert_eq!(idle.last(), Some(&ended(TurnOpener::Session, Some("main1"), "cancelled", false)));
        assert_eq!(idle.len(), 3);

        // 턴을 열지 않은 채 온 턴 끝(모델을 부르지 않은 CLI 안쪽 턴)은 끝난 턴의 까닭을 덮지 않는다
        AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("error", true)));
        assert_eq!(s.info().turn, ended(TurnOpener::Session, Some("main1"), "cancelled", false));

        // 글을 보내지 못해 턴 끝 없이 쉼으로: 끝 까닭이 없다
        s.begin_turn("못 보낸 글");
        s.on(Happening::SendFailed);
        assert_eq!(idle_turns(&mut changes), vec![open(TurnOpener::User, None)]);
    }

    /// 바꾼 잠금 안에서 뜬 정보를 늦게 보낼 때: 그사이 값이 바뀌었으면 지금 값을 한 번 더 (마지막 알림은 지금 값), 같으면 하나만
    #[test]
    fn a_late_snapshot_is_followed_by_the_current_info() {
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let ch = channels();
        let mut changes = ch.changes.subscribe();
        let s = Session::open(meta(false), dirs.dir(), &ch, Arc::new(NoIndex)).unwrap();
        let states = |changes: &mut broadcast::Receiver<SessionChange>| {
            let mut out = vec![];
            while let Ok(c) = changes.try_recv() {
                if let SessionChange::Updated(i) = c {
                    out.push(i.state);
                }
            }
            out
        };
        s.begin_turn("질문");
        let running = Box::new(s.info());
        end_turn(&s);
        states(&mut changes);
        s.send_changed(running);
        assert_eq!(states(&mut changes), vec![SessionState::Running, SessionState::Idle], "늦은 정보 뒤에 지금 값");
        s.send_changed(Box::new(s.info()));
        assert_eq!(states(&mut changes), vec![SessionState::Idle], "같으면 하나만");
    }

    /// 백그라운드 작업 수 (`SessionInfo.backgroundTaskCount`): 목록이 바뀌면 상태가 그대로여도 목록에 알린다, 프로세스가 끝나면 0이고 다시
    /// 띄워도 옛 목록을 세지 않는다
    #[test]
    fn background_task_count_follows_the_list() {
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let ch = channels();
        let mut changes = ch.changes.subscribe();
        let s = Session::open(meta(false), dirs.dir(), &ch, Arc::new(NoIndex)).unwrap();
        let task = |id: &str| porchr_proto::BackgroundTask {
            task_id: id.into(),
            task_type: "local_bash".into(),
            description: None,
            subagent_type: None,
            parent_task_id: None,
            tool_call_id: None,
            progress: None,
        };
        let tasks = |list: Vec<porchr_proto::BackgroundTask>| EventBody::SessionState(SessionStatePatch { background_tasks: Some(list), ..Default::default() });
        let counts = |changes: &mut broadcast::Receiver<SessionChange>| {
            let mut out = vec![];
            while let Ok(c) = changes.try_recv() {
                if let SessionChange::Updated(i) = c {
                    out.push(i.background_task_count);
                }
            }
            out
        };
        s.begin_turn("백그라운드로 돌려 줘");
        AgentSink::event(&*s, tasks(vec![task("a"), task("b")]));
        end_turn(&s);
        assert_eq!(s.info().background_task_count, 2, "턴이 끝나도 남는다");
        assert_eq!(counts(&mut changes), vec![0, 2, 2], "턴 열림, 목록이 바뀜, 쉼");
        AgentSink::event(&*s, tasks(vec![task("a"), task("b")]));
        assert_eq!(counts(&mut changes), Vec::<u32>::new(), "수가 같으면 알리지 않는다");
        AgentSink::event(&*s, EventBody::SessionState(SessionStatePatch { tools: Some(3), ..Default::default() }));
        assert_eq!(counts(&mut changes), Vec::<u32>::new(), "목록이 없는 상태 이벤트는 그대로");
        AgentSink::event(&*s, tasks(vec![task("b")]));
        assert_eq!((s.state(), counts(&mut changes)), (SessionState::Idle, vec![1]), "쉬는 중에도 알린다");
        AgentSink::exited(&*s, Some(0));
        assert_eq!((s.info().background_task_count, counts(&mut changes)), (0, vec![0]), "끝나면 0");
        s.on(Happening::LaunchedIdle);
        assert_eq!(s.info().background_task_count, 0, "다시 띄워도 옛 목록을 세지 않는다");
    }

    /// 대화 압축 횟수 (`SessionInfo.compactions`): 압축 줄마다 더해 바로 session.json에, 목록에도 알린다. 다른 출력은 세지 않는다
    #[test]
    fn compactions_are_counted_and_kept() {
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let dir = dirs.dir();
        let ch = channels();
        let mut changes = ch.changes.subscribe();
        let s = Session::open(SessionMeta { compactions_filled: true, ..meta(false) }, dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        let output = |source: &str| {
            EventBody::AgentOutput(porchr_proto::AgentOutput { kind: porchr_proto::AgentOutputKind::Unlisted, source: source.into(), text: None, raw: serde_json::json!({"type": "system"}), meta: None })
        };
        s.begin_turn("/compact");
        while changes.try_recv().is_ok() {}
        AgentSink::event(&*s, output("system/compact_boundary"));
        assert!(matches!(changes.try_recv(), Ok(SessionChange::Updated(i)) if i.compactions == 1), "목록에 알린다");
        AgentSink::event(&*s, output("system/task_notification"));
        assert!(changes.try_recv().is_err(), "다른 출력은 알리지 않는다");
        end_turn(&s);
        AgentSink::event(&*s, output("system/compact_boundary"));
        end_turn(&s);
        assert_eq!(s.info().compactions, 2);
        let disk = store::read_meta(&dir).unwrap();
        assert_eq!((disk.compactions, disk.compactions_filled), (2, true), "session.json에 바로");
        drop(s);
        // 둘째 압축을 센 뒤 session.json을 쓰기 전에 꺼진 코어: 마지막 턴에서 마저 센다
        let seq2 = store::read_meta(&dir).unwrap().compactions_seq;
        store::write_meta(&dir, &SessionMeta { compactions: 1, compactions_seq: seq2 - 3, started: true, turn_start_seq: seq2 - 1, ..disk.clone() }).unwrap();
        let s = Session::open(store::read_meta(&dir).unwrap(), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        assert_eq!(s.info().compactions, 2);
        assert_eq!(store::read_meta(&dir).unwrap().compactions, 2, "마저 센 것을 쓴다");
    }

    /// `tokensSeq` 뒤의 턴 끝만 마저 더한다 (마지막 턴 안이든 그 앞이든). 다시 열어도 두 번 세지 않는다
    #[test]
    fn turn_tokens_add_up_and_survive_a_restart() {
        use porchr_proto::{ModelTokens, TurnTokens};
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let dir = dirs.dir();
        let ch = channels();
        let mut changes = ch.changes.subscribe();
        let s = Session::open(SessionMeta { tokens_filled: true, ..meta(true) }, dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        let tokens = |model: &str, n: u64, cost: Option<f64>| TurnTokens {
            models: vec![ModelTokens { model: model.into(), input_tokens: n, output_tokens: n, cache_read_tokens: n, cache_write_tokens: n, cost_usd: cost }],
            main_loop_only: false,
        };
        let turn = |s: &Session, t: Option<TurnTokens>| {
            s.event(EventBody::AgentMessageChunk(ContentChunk::text("글", None)));
            s.event(EventBody::TurnEnded(TurnEnded { tokens: t, ..TurnEnded::new("end_turn", false) }));
            // 턴 끝의 seq (그 뒤에 쉼 상태가 남는다)
            s.read_after(0).unwrap().iter().rev().find(|e| matches!(e.body, EventBody::TurnEnded(_))).unwrap().seq
        };
        let first = turn(&s, Some(tokens("opus", 1, Some(0.5))));
        let mut idle = None;
        while let Ok(c) = changes.try_recv() {
            if let SessionChange::Updated(i) = c {
                if i.state == SessionState::Idle {
                    idle = Some(i);
                }
            }
        }
        let t = idle.expect("쉼 알림").tokens.expect("쉼 알림에 합이 든다");
        assert_eq!((t.turns, t.models[0].input_tokens, t.models[0].cost_usd), (1, 1, Some(0.5)));
        let disk = store::read_meta(&dir).unwrap();
        assert_eq!((disk.tokens.as_ref().map(|t| t.turns), disk.tokens_seq), (Some(1), first), "session.json에 더한 턴 끝과 같이");
        turn(&s, None);
        assert_eq!(s.info().tokens.unwrap().turns, 1, "몫이 없는 턴 끝은 세지 않는다");
        let last = turn(&s, Some(tokens("haiku", 2, None)));
        let whole = s.info().tokens.unwrap();
        assert_eq!((whole.turns, whole.models.len()), (2, 2));
        drop(s);
        // 둘째 몫을 적은 뒤 session.json을 쓰기 전에 꺼진 코어: 마지막 턴이 그 턴일 때(읽은 마지막 턴으로), 그 뒤에 턴이 더 있을 때(그 뒤를 읽어)
        for turn_start in [first, last] {
            store::write_meta(&dir, &SessionMeta { turn_start_seq: turn_start, ..disk.clone() }).unwrap();
            for _ in 0..2 {
                let s = Session::open(store::read_meta(&dir).unwrap(), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
                assert_eq!(s.info().tokens.as_ref(), Some(&whole), "다시 열어도 같다 (턴 시작 {turn_start})");
                assert_eq!(store::read_meta(&dir).unwrap().tokens.as_ref(), Some(&whole), "마저 더한 것을 쓴다");
            }
        }
    }

    /// 옛 판이 칸을 되돌린 차례 그대로: 한쪽이 메타를 복사해 둔 사이 다른 쪽이 다른 칸을 고쳐 저장하고, 그 뒤에 앞쪽이 저장한다
    #[test]
    fn a_save_after_another_save_keeps_the_other_field() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        // 저장은 복사본을 받지 않는다: 저장하는 때의 메타를 쓴다. 앞쪽이 그전에 고친 칸(이름)도 같이 써진다
        s.inner.lock().unwrap().meta.user_title = Some("복사해 둔 쪽".into());
        s.set_order(5).unwrap();
        s.save_meta().unwrap();
        assert_eq!(store::read_meta(&dir).unwrap().user_title.as_deref(), Some("복사해 둔 쪽"));
        assert_eq!(store::read_meta(&dir).unwrap().order, Some(5), "늦게 쓴 저장이 먼저 고친 칸을 되돌리지 않는다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// CLI에 제목을 묻는 것은 세션의 첫 질문(슬래시 명령뿐인 질문·글로 열지 않은 턴은 빼고)의 글로. 그 턴이 한도·오류로 끝났으면
    /// 다음 턴 끝에 그 글로 묻는다. 물은 것은 답을 받았을 때 적고, 답을 받지 못하면 다음 턴 끝에 다시 (3번까지). 사용자 이름이 있거나 꺼져
    /// 있으면 묻지 않고 지나간다 (다시 보지 않는다). 이 칸이 생기기 전 세션은 묻지 않는다. 글은 앞 4000글자
    #[test]
    fn a_title_is_asked_with_the_first_prompt_until_an_answer_comes() {
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let open = |m: SessionMeta| Session::open(m, dirs.dir(), &channels(), Arc::new(crate::index::NoIndex)).unwrap();
        let asked = |s: &Session| store::read_meta(s.dir()).unwrap().title_asked;
        let new = || SessionMeta { title_asked: Some(false), ..meta(true) };
        let s = open(new());
        s.begin_turn("/effort low");
        assert_eq!(s.take_title_request(|| true), None, "슬래시 명령뿐인 질문");
        s.begin_agent_turn(true);
        assert_eq!(s.take_title_request(|| true), None, "에이전트가 스스로 연 턴");
        s.begin_turn("/tmp/a.txt 봐줘");
        assert_eq!((s.info().title, s.info().title_source), (None, None), "첫 질문은 이름이 되지 않는다");
        assert_eq!(s.take_title_request(|| true).as_deref(), Some("/tmp/a.txt 봐줘"), "질문을 보낼 때 그 글로 (경로로 시작하는 글은 슬래시 명령이 아니다)");
        s.begin_turn("둘째");
        assert_eq!(s.take_title_request(|| true), None, "묻는 중에는 또 묻지 않는다");
        assert_eq!(asked(&s), Some(false), "답 전에는 적지 않는다");
        s.title_unanswered();
        s.begin_turn("셋째");
        assert_eq!(s.take_title_request(|| true).as_deref(), Some("/tmp/a.txt 봐줘"), "답을 받지 못했으면 다음 질문에 같은 글로");
        s.title_answered("제목".into()).unwrap();
        assert_eq!(asked(&s), Some(true), "제목을 받으면 적는다 (코어가 다시 떠도)");
        assert_eq!((s.info().title.as_deref(), s.info().title_source), (Some("제목"), Some(TitleSource::Agent)));
        s.begin_turn("넷째");
        assert_eq!(s.take_title_request(|| true), None, "한 번만");
        let s = open(new());
        s.begin_turn("질문");
        s.take_title_request(|| true).unwrap();
        s.title_unsupported();
        s.begin_turn("다음");
        assert_eq!((s.take_title_request(|| true), asked(&s), s.info().title), (None, Some(true), None), "못 하는 어댑터: 다시 묻지 않는다, 이름 없음");

        let s = open(new());
        s.begin_turn("질문");
        for _ in 0..TITLE_TRIES {
            assert!(s.take_title_request(|| true).is_some());
            s.title_unanswered();
            s.begin_turn("다음");
        }
        assert_eq!((s.take_title_request(|| true), asked(&s), s.info().title), (None, Some(true), None), "답 없음은 3번까지, 그 뒤로도 이름은 없다");

        let s = open(new());
        let long = "가".repeat(5000);
        s.begin_turn(&long);
        assert_eq!(s.take_title_request(|| true).map(|t| t.chars().count()), Some(4000));
        let s = open(SessionMeta { user_title: Some("내 이름".into()), ..new() });
        s.begin_turn("질문");
        assert_eq!((s.take_title_request(|| true), asked(&s)), (None, Some(true)), "사용자 이름이 이긴다: 묻지 않고 지나간다");
        let s = open(new());
        s.begin_turn("질문");
        assert_eq!((s.take_title_request(|| false), asked(&s), s.info().title), (None, Some(true), None), "꺼져 있다: 첫 질문도 이름이 되지 않는다");
        let s = open(SessionMeta { title: Some("옛 첫 질문".into()), ..meta(true) });
        s.begin_turn("옛 세션의 질문");
        assert_eq!((s.take_title_request(|| true), s.info().title.as_deref()), (None, Some("옛 첫 질문")), "칸이 없는 옛 세션의 이름은 그대로");
        let s = open(meta(true));
        s.begin_turn("이름 없는 옛 세션");
        assert_eq!(s.take_title_request(|| true).as_deref(), Some("이름 없는 옛 세션"), "칸이 없는 옛 세션도 이름이 없으면 묻는다");
    }

    /// CLI가 제목 없음(null)으로 답하면(짧은 첫 질문에 Claude Code가 그랬다) 그 턴 끝에는 다시 묻지 않고 다음 질문의 글로 묻는다.
    /// 답 없음·제목 없음을 합쳐 3번까지. 그 사이 사용자 이름이 생기면 그만둔다. 답이 다음 턴이 열린 뒤에 오면 그 턴의 글로 (턴 끝에서)
    #[test]
    fn a_null_title_is_asked_again_with_the_next_prompt() {
        let dirs = crate::testdir::TestDirs::new("porchr-session-test");
        let open = |m: SessionMeta| Session::open(m, dirs.dir(), &channels(), Arc::new(crate::index::NoIndex)).unwrap();
        let asked = |s: &Session| store::read_meta(s.dir()).unwrap().title_asked;
        let new = || SessionMeta { title_asked: Some(false), ..meta(true) };
        let s = open(new());
        s.begin_turn("점검 시작해줘");
        assert_eq!(s.take_title_request(|| true).as_deref(), Some("점검 시작해줘"));
        s.title_declined();
        assert_eq!((asked(&s), s.info().title), (Some(false), None), "제목 없음은 아직 물은 것으로 적지 않는다 (이름 없음: 세션 id)");
        assert_eq!(s.take_title_request(|| true), None, "그 턴 끝에는 같은 글로 다시 묻지 않는다");
        s.begin_agent_turn(true);
        assert_eq!(s.take_title_request(|| true), None, "에이전트가 스스로 연 턴에는 글이 없다");
        s.begin_turn("로그인 화면에서 비밀번호 칸이 안 보이는 것 고쳐줘");
        assert_eq!(s.take_title_request(|| true).as_deref(), Some("로그인 화면에서 비밀번호 칸이 안 보이는 것 고쳐줘"), "다음 질문의 글로");
        s.title_unanswered();
        s.begin_turn("또");
        assert_eq!(s.take_title_request(|| true).as_deref(), Some("로그인 화면에서 비밀번호 칸이 안 보이는 것 고쳐줘"), "답이 없었으면 같은 글로");
        s.title_declined();
        s.begin_turn("마지막");
        assert_eq!((s.take_title_request(|| true), asked(&s), s.info().title), (None, Some(true), None), "답 없음·제목 없음을 합쳐 3번까지");

        let s = open(new());
        s.begin_turn("첫");
        s.take_title_request(|| true).unwrap();
        s.title_declined();
        s.rename(Some("내 이름".into())).unwrap();
        s.begin_turn("둘");
        assert_eq!((s.take_title_request(|| true), asked(&s)), (None, Some(true)), "사용자 이름이 생기면 그만둔다");

        // 제목 없음이 다음 턴이 열린 뒤에 왔다: 그 턴 끝에 그 턴의 글로
        let s = open(new());
        s.begin_turn("첫");
        s.take_title_request(|| true).unwrap();
        s.begin_turn("둘째 질문");
        assert_eq!(s.take_title_request(|| true), None, "묻는 중");
        s.title_declined();
        assert_eq!(s.take_title_request(|| true).as_deref(), Some("둘째 질문"));
    }

    /// 이름 바꾸기는 활동이 아니다. 마지막 활동 시각(`updatedTs`)을 올리지 않고(코어를 다시 띄워도), 턴 중간에 와도
    /// 글 조각 잇기를 끊지 않는다
    #[test]
    fn renaming_is_not_activity() {
        let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
        for started in [false, true] {
            let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
            let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
            s.begin_turn("질문");
            AgentSink::event(&*s, EventBody::AgentMessageChunk(ContentChunk::text("앞 ", None)));
            let before = s.info().updated_ts;
            pause();
            s.rename(Some("이름".into())).unwrap();
            assert_eq!(s.info().updated_ts, before, "마지막 활동 시각 그대로");
            AgentSink::event(&*s, EventBody::AgentMessageChunk(ContentChunk::text("뒤", None)));
            assert_eq!(s.turn_text().as_deref(), Some("앞 뒤"), "id 없는 조각은 이름 바꾸기를 건너 이어진다");
            AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
            if started {
                s.emit(EventBody::SessionState(SessionStatePatch::state(SessionState::Exited)));
            }
            let ended = s.info().updated_ts;
            pause();
            s.rename(Some("이름 둘".into())).unwrap();
            assert_eq!(s.info().updated_ts, ended);
            drop(s);
            let m = store::read_meta(&dir).unwrap();
            let s = Session::open(SessionMeta { started, ..m }, dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
            assert_eq!(s.info().updated_ts, ended, "다시 열어도 이름 바꾼 때가 아니다 (started={started})");
            assert_eq!(s.last_result().unwrap().text.as_deref(), Some("앞 뒤"), "기록에서 찾는 마지막 글도 이어진다");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// 끝난 턴의 결과: 최근 턴은 끝난 시각으로 고르고, 다시 연 세션(기억이 없다)도 턴 시작 seq로 기록에서 찾는다. 한도로 끝난 턴은 그 까닭
    #[test]
    fn turn_results_by_time_and_by_turn_start() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let s = Session::open(meta(true), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        let mut starts = vec![];
        for (text, limit) in [("하나", false), ("둘", true), ("셋", false)] {
            s.begin_turn("질문");
            starts.push(s.turn_start_seq());
            AgentSink::event(&*s, EventBody::AgentMessageChunk(ContentChunk::text(text, None)));
            AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded { usage_limit: limit, ..TurnEnded::new("end_turn", limit) }));
        }
        let texts = |v: Vec<porchr_proto::rpc::TurnResult>| v.into_iter().map(|r| (r.text.unwrap_or_default(), r.end)).collect::<Vec<_>>();
        use porchr_proto::rpc::TurnEnd::{Normal, UsageLimit};
        assert_eq!(texts(s.results_since(0)), [("하나".into(), Normal), ("둘".into(), UsageLimit), ("셋".into(), Normal)]);
        assert!(s.results_since(crate::now_ms() + 1000).is_empty());
        let mid = s.result_of_turn(starts[1]).unwrap();
        drop(s);
        let m = store::read_meta(&dir).unwrap();
        let s = Session::open(m, dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        assert!(s.results_since(0).is_empty(), "다시 연 세션은 기억이 없다");
        assert_eq!(s.result_of_turn(starts[1]), Some(mid), "기록에서 같은 결과");
        assert_eq!(s.result_of_turn(starts[0]).and_then(|r| r.text).as_deref(), Some("하나"));
        assert_eq!(s.result_of_turn(s.last_seq() + 5), None, "끝나지 않은(없는) 턴");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 더 새 코어가 적은 모르는 출처는 없는 것으로 다룬다 (`unknown`은 받는 쪽만 쓴다): 보내지도 다시 적지도 않는다
    #[test]
    fn an_unknown_title_source_is_treated_as_none() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let mut v = serde_json::to_value(SessionMeta { title: Some("새 코어가 지은 이름".into()), ..meta(false) }).unwrap();
        v["titleSource"] = "from_a_newer_core".into();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.json"), v.to_string()).unwrap();
        let s = Session::open(store::read_meta(&dir).unwrap(), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        let i = s.info();
        assert_eq!((i.title.as_deref(), i.title_source), (Some("새 코어가 지은 이름"), Some(TitleSource::Prompt)), "없으면 첫 질문");
        s.set_order(1).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert!(saved.get("titleSource").is_none(), "unknown으로 다시 적지 않는다: {saved}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn agent_started_turn_is_running_and_closes_on_restart() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let ch = channels();
        {
            let s = Session::open(meta(false), dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
            s.begin_turn("첫 질문");
            AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
            assert_eq!(s.state(), SessionState::Idle);
            // 백그라운드 작업이 끝나서 claude가 스스로 턴을 시작했다 (실제 claude가 그렇게 한다)
            AgentSink::event(&*s, EventBody::AgentMessageChunk(ContentChunk::text("작업이 끝났다", None)));
            assert_eq!(s.state(), SessionState::Running, "사용자가 보내지 않은 턴도 running");
            s.elicitation_requested(question("q1"), Value::Null);
            assert_eq!(s.state(), SessionState::AwaitingPermission);
            assert_eq!(s.info().pending_elicitations.len(), 1);
            assert_eq!(s.info().title, None, "첫 질문은 이름이 되지 않는다");
        }
        let m = store::read_meta(&dir).unwrap();
        assert_eq!(m.turns, 1, "스스로 시작한 턴은 턴 번호를 올리지 않는다");
        let s = Session::open(SessionMeta { started: true, ..m }, dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        let tail = s.read_after(s.last_seq() - 3).unwrap();
        let kinds: Vec<&str> = tail.iter().map(|e| e.body.kind()).collect();
        assert_eq!(kinds, vec!["elicitation_resolved", "turn_ended", "session_state"], "지난 코어가 남긴 질문과 턴을 닫는다");
        assert!(matches!(&tail[0].body, EventBody::ElicitationResolved(r) if r.action == ElicitationAction::Cancel && r.by == "core"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn questions_and_permissions_are_taken_by_kind() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        s.begin_turn("q");
        s.permission_requested(request("p1"), Value::Null);
        s.elicitation_requested(question("e1"), Value::Null);
        assert_eq!(s.take_pending(None, Want::Elicitation).unwrap().request_id, "e1", "종류마다 하나면 고를 수 있다");
        assert!(s.take_pending(Some("p1"), Want::Elicitation).is_err(), "권한 요청을 질문으로 꺼내지 않는다");
        assert_eq!(s.state(), SessionState::AwaitingPermission);
        assert_eq!(s.take_pending(None, Want::Permission).unwrap().request_id, "p1");
        s.resume_if_no_pending();
        assert_eq!(s.state(), SessionState::Running);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restart_closes_a_turn_the_old_core_left_open() {
        assert_eq!(PROTOCOL_VERSION, 2);
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let ch = channels();
        {
            // 지난 코어: 턴 도중 권한을 기다리다 죽었다
            store::write_meta(&dir, &meta(true)).unwrap();
            let s = Session::open(meta(false), dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
            s.begin_turn("q");
            s.permission_requested(request("r1"), Value::Null);
            assert_eq!(s.state(), SessionState::AwaitingPermission);
        }
        let m = store::read_meta(&dir).unwrap();
        assert_eq!((m.turns, m.turn_start_seq), (1, 1));
        let m = SessionMeta { started: true, ..m };
        let s = Session::open(m.clone(), dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        assert_eq!(s.state(), SessionState::Exited);
        let kinds: Vec<&str> = s.read_after(4).unwrap().iter().map(|e| e.body.kind()).collect();
        assert_eq!(kinds, vec!["permission_resolved", "turn_ended", "session_state"]);
        let last = s.last_seq();
        drop(s);
        // 한 번 더 다시 떠도 또 닫지 않는다
        let s = Session::open(m, dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        assert_eq!(s.last_seq(), last);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// porchr#30: 질문의 글 조각과 그림 조각은 seq가 이어진다. 쉬는 에이전트가 같은 때 출력을 내도 그 사이에 끼지 않는다
    #[test]
    fn a_prompts_image_chunks_follow_its_text_with_nothing_in_between() {
        let t = crate::testdir::TestDirs::new("porchr-session-test");
        let dir = t.dir();
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        let link = |n: u32| porchr_proto::ResourceLink { uri: format!("file:///s/images/{n}.png"), name: format!("Image #{n}"), mime_type: Some("image/png".into()) };
        let links = [link(1), link(2), link(3)];
        let want: Vec<porchr_proto::ContentBlock> = links.iter().cloned().map(porchr_proto::ContentBlock::ResourceLink).collect();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let agent = {
            let (s, stop) = (s.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    s.emit(EventBody::error("쉬는 에이전트의 출력"));
                }
            })
        };
        for i in 0..50 {
            s.begin_prompt_turn(&format!("질문 {i}"), &links);
            AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        }
        stop.store(true, Ordering::SeqCst);
        agent.join().unwrap();
        let evs = s.read_after(0).unwrap();
        let mut prompts = 0;
        for (i, e) in evs.iter().enumerate() {
            let EventBody::UserMessageChunk(c) = &e.body else { continue };
            let Some(_) = c.as_text() else { continue };
            prompts += 1;
            let next: Vec<porchr_proto::ContentBlock> =
                evs[i + 1..i + 4].iter().filter_map(|e| if let EventBody::UserMessageChunk(c) = &e.body { Some(c.content.clone()) } else { None }).collect();
            assert_eq!(next, want, "글 조각 바로 뒤 그림 조각 셋 (seq {})", e.seq);
            assert_eq!(evs[i + 3].seq, e.seq + 3);
        }
        assert_eq!(prompts, 50);
    }

    /// porchr#27: 되감기 답을 기다리는 동안(턴 끝은 남겼고 쉼은 아직) 코어가 죽었다: 다음 코어는 그 턴을 끊긴 턴으로 닫지 않는다
    #[test]
    fn restart_while_waiting_for_a_rewind_does_not_end_the_turn_again() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let ch = channels();
        {
            store::write_meta(&dir, &meta(true)).unwrap();
            let s = Session::open(meta(false), dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
            s.begin_prompt_turn("q", &[]);
            s.hold_for_rewind();
            AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("cancelled", false)));
            assert_eq!(s.state(), SessionState::Running, "답을 기다리는 동안은 쉼이 아니다");
        }
        let m = SessionMeta { started: true, ..store::read_meta(&dir).unwrap() };
        let s = Session::open(m, dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        assert_eq!(s.state(), SessionState::Exited);
        let ends = s.read_after(0).unwrap().iter().filter(|e| matches!(e.body, EventBody::TurnEnded(_))).count();
        assert_eq!(ends, 1, "턴 끝은 하나");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn moved_to_trash_stops_list_updates_and_meta_writes() {
        let root = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let dir = root.join("sessions/s");
        let ch = channels();
        let mut changes = ch.changes.subscribe();
        let s = Session::open(meta(false), dir.clone(), &ch, Arc::new(NoIndex)).unwrap();
        s.begin_turn("q");
        while changes.try_recv().is_ok() {}
        let dest = root.join("trash/s");
        s.set_deleting(true);
        s.save_deleting().unwrap();
        assert!(store::read_meta(&dir).unwrap().deleting, "지우는 중 표시는 session.json에");
        assert!(matches!(changes.try_recv(), Ok(SessionChange::Updated(i)) if i.deleting));
        s.move_to_trash(&dest).unwrap();
        assert!(!dir.exists() && dest.join("events.jsonl").exists() && dest.join("deleted.json").exists());
        assert!(!store::read_meta(&dest).unwrap().deleting, "휴지통의 session.json에는 표시가 없다 (되돌려도 다시 지우지 않게)");
        assert!(changes.try_recv().is_err(), "sessions.removed는 코어가 목록에서 뺀 뒤에 알린다");
        // 지운 뒤에 프로세스가 끝나는 이벤트가 늦게 와도: 목록 알림은 없고, 옛 폴더를 다시 만들지 않고, 옮긴 파일에 쓴다
        s.exited(Some(0));
        assert!(changes.try_recv().is_err(), "지운 세션의 상태 변화는 알리지 않는다");
        s.begin_turn("또");
        assert!(!dir.exists(), "메타 저장이 옛 폴더를 다시 만들지 않는다");
        let lines = std::fs::read_to_string(dest.join("events.jsonl")).unwrap().lines().count() as u64;
        assert_eq!(lines, s.last_seq());
        std::fs::remove_dir_all(&root).unwrap();
    }

    // ── 검색 색인 ──────────────────────────────────────────

    use crate::index::mem::MemIndex;
    use crate::index::{SearchIndex, SearchQuery};
    use porchr_proto::rpc::SearchKind;

    /// 찾은 것의 (종류, seq, 글)
    fn found(idx: &MemIndex, q: &str) -> Vec<(SearchKind, u64, String)> {
        let q = SearchQuery { terms: crate::search::parse_query(q), sessions: None, kinds: vec![], limit: 100 };
        idx.query(&q).unwrap().into_iter().map(|d| (d.kind, d.seq.unwrap_or(0), d.text)).collect()
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()))
    }

    fn agent(text: &str, id: &str) -> EventBody {
        EventBody::AgentMessageChunk(ContentChunk::text(text, Some(id.into())))
    }

    fn end_turn(s: &Session) {
        AgentSink::event(s, EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
    }

    /// 보낸 글은 색인에 넣을 때까지 세션이 들고 있다 (보낸 글 목록이 도는 턴의 질문도 바로 준다). 넣으면 빼고, 넣지 못하는 동안에도 끝없이 쌓이지 않는다
    #[test]
    fn sent_prompts_are_held_until_indexed() {
        let dir = temp_dir();
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(MemIndex::default())).unwrap();
        s.begin_turn("첫 질문");
        s.begin_turn("  \n");
        let held: Vec<String> = s.unindexed_prompts().unwrap().into_iter().map(|d| d.text).collect();
        assert_eq!(held, ["첫 질문"], "빈 글은 색인처럼 넣지 않는다");
        end_turn(&s);
        assert!(s.unindexed_prompts().unwrap().is_empty() && s.unindexed_prompts.lock().unwrap().is_empty(), "색인에 넣으면 뺀다");
        std::fs::remove_dir_all(&dir).unwrap();

        // 색인이 없으면(열지 못했다) 넣은 seq가 끝이라 주지 않고, 들고 있는 것도 끝이 있다
        let dir = temp_dir();
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(crate::index::NoIndex)).unwrap();
        for i in 0..UNINDEXED_PROMPTS_MAX + 3 {
            s.begin_turn(&format!("질문 {i}"));
        }
        assert!(s.unindexed_prompts().unwrap().is_empty());
        let held = s.unindexed_prompts.lock().unwrap().clone();
        assert_eq!((held.len(), held[0].text.as_str()), (UNINDEXED_PROMPTS_MAX, "질문 3"), "오래된 것부터 버린다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_turn_is_searchable_once_it_ends() {
        let dir = temp_dir();
        let idx = Arc::new(MemIndex::default());
        let s = Session::open(meta(false), dir.clone(), &channels(), idx.clone()).unwrap();
        s.begin_turn("맥락 보드를 만들어줘");
        AgentSink::event(&*s, agent("보드를 ", "m1"));
        AgentSink::event(&*s, agent("만들었다", "m1"));
        assert!(found(&idx, "보드").is_empty(), "도는 턴의 글은 그 턴이 끝나야 찾힌다");
        end_turn(&s);
        assert_eq!(
            found(&idx, "보드"),
            vec![(SearchKind::Agent, 3, "보드를 만들었다".into()), (SearchKind::User, 1, "맥락 보드를 만들어줘".into())]
        );
        assert_eq!(idx.indexed_seq("s").unwrap(), s.last_seq(), "끝난 턴 뒤의 상태 이벤트까지 넣은 것으로 친다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn catching_up_puts_what_was_left_and_nothing_twice() {
        let dir = temp_dir();
        {
            // 색인 없이 돈 코어 (색인을 지웠거나 스키마가 바뀌었다)
            let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
            for q in ["첫 질문", "둘째 질문"] {
                s.begin_turn(q);
                end_turn(&s);
            }
        }
        let idx = Arc::new(MemIndex::default());
        let s = Session::open(meta(false), dir.clone(), &channels(), idx.clone()).unwrap();
        assert_eq!(s.index_search().unwrap(), 2);
        assert_eq!(found(&idx, "질문").len(), 2);
        assert_eq!(s.index_search().unwrap(), 0, "넣은 것은 다시 읽지 않는다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn catching_up_during_a_turn_stops_at_the_last_turn_end() {
        let dir = temp_dir();
        let idx = Arc::new(MemIndex::default());
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        s.begin_turn("끝난 턴");
        end_turn(&s);
        s.begin_turn("도는 턴");
        AgentSink::event(&*s, agent("반쯤 ", "m2"));
        // 같은 세션 폴더를 색인이 있는 쪽에서 따라잡는다 (코어 시작 따라잡기가 도는 턴과 겹친 것과 같다)
        let s2 = Session::open(SessionMeta { started: false, ..store::read_meta(&dir).unwrap() }, dir.clone(), &channels(), idx.clone()).unwrap();
        s2.set_state(SessionState::Running);
        s2.index_search().unwrap();
        assert_eq!(found(&idx, "턴"), vec![(SearchKind::User, 1, "끝난 턴".into())], "도는 턴은 넣지 않는다");
        AgentSink::event(&*s2, agent("끝났다", "m2"));
        end_turn(&s2);
        assert_eq!(found(&idx, "반쯤"), vec![(SearchKind::Agent, 7, "반쯤 끝났다".into())], "메시지가 둘로 쪼개지지 않는다 (seq 6은 running 상태)");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 쉬는 세션에 다른 CLI 세션이 보낸 글이 오면 그 글로 턴이 열리고, 그 글이 턴의 맨 앞이다
    #[test]
    fn peer_message_opens_the_turn_it_starts() {
        let dir = temp_dir();
        let idx = Arc::new(MemIndex::default());
        let s = Session::open(meta(false), dir.clone(), &channels(), idx.clone()).unwrap();
        s.begin_turn("q");
        end_turn(&s);
        assert_eq!(s.state(), SessionState::Idle);
        let out = |kind| porchr_proto::AgentOutput { kind, source: "user".into(), text: Some("ping".into()), raw: serde_json::json!({}), meta: None };
        let before = s.last_seq();
        AgentSink::event(&*s, EventBody::AgentOutput(out(porchr_proto::AgentOutputKind::CliText)));
        assert_eq!(s.state(), SessionState::Idle, "다른 에이전트 출력은 턴을 열지 않는다");
        AgentSink::event(&*s, EventBody::AgentOutput(out(porchr_proto::AgentOutputKind::PeerMessage)));
        assert_eq!(s.state(), SessionState::Running, "받은 글이 턴을 연다");
        assert_eq!(s.turn_start_seq(), before + 2, "받은 글이 그 턴의 맨 앞");
        AgentSink::event(&*s, agent("pong", "m9"));
        assert_eq!(s.turn_start_seq(), before + 2, "도는 턴 안의 글은 턴을 다시 열지 않는다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exit_puts_output_that_came_after_the_last_turn() {
        let dir = temp_dir();
        let idx = Arc::new(MemIndex::default());
        let s = Session::open(meta(false), dir.clone(), &channels(), idx.clone()).unwrap();
        s.begin_turn("q");
        end_turn(&s);
        let out = porchr_proto::AgentOutput {
            kind: porchr_proto::AgentOutputKind::Stderr,
            source: "stderr".into(),
            text: Some("panic: 끝에 남긴 줄".into()),
            raw: serde_json::json!("panic: 끝에 남긴 줄"),
            meta: None,
        };
        AgentSink::event(&*s, EventBody::AgentOutput(out));
        assert!(found(&idx, "남긴").is_empty());
        s.exited(Some(1));
        assert_eq!(found(&idx, "남긴").len(), 1, "프로세스가 끝나면 남은 것을 넣는다");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn removed_session_leaves_the_search_index_for_good() {
        let root = temp_dir();
        let dir = root.join("sessions/s");
        let idx = Arc::new(MemIndex::default());
        let s = Session::open(meta(false), dir.clone(), &channels(), idx.clone()).unwrap();
        s.begin_turn("지울 세션의 글");
        end_turn(&s);
        assert_eq!(found(&idx, "지울").len(), 1);
        s.move_to_trash(&root.join("trash/s")).unwrap();
        s.remove_search_docs().unwrap();
        assert!(found(&idx, "지울").is_empty());
        // 지운 뒤에 늦게 오는 턴 끝도 다시 넣지 않는다
        s.begin_turn("늦은 글");
        end_turn(&s);
        assert_eq!(s.index_search().unwrap(), 0);
        assert!(found(&idx, "글").is_empty(), "{:?}", found(&idx, "글"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn turn_end_closes_pending_and_goes_idle() {
        let dir = std::env::temp_dir().join(format!("porchr-session-test-{}", uuid::Uuid::new_v4()));
        let s = Session::open(meta(false), dir.clone(), &channels(), Arc::new(NoIndex)).unwrap();
        s.begin_turn("q");
        s.permission_requested(request("r1"), Value::Null);
        s.permission_requested(request("r2"), Value::Null);
        assert_eq!(s.info().pending_permissions.len(), 2);
        assert!(s.take_pending(None, Want::Permission).is_err(), "둘이면 하나를 고를 수 없다");
        s.request_withdrawn("r1");
        assert_eq!(s.state(), SessionState::AwaitingPermission);
        AgentSink::event(&*s, EventBody::TurnEnded(TurnEnded::new("end_turn", false)));
        assert_eq!(s.state(), SessionState::Idle);
        assert!(s.info().pending_permissions.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
