//! 코어 전체 상태: 에이전트 어댑터, 세션 목록, 이벤트 버스.

use crate::adapter::{AgentAdapter, Answer, Author, ElicitationAnswer, HistoryScope, McpServerSpec, Presence, SpawnSpec};
use crate::domain::{claim, gate, pair};
use crate::board::{Op, OpError, SectionOp};
use crate::commands::CommandCache;
use crate::usage::UsageStore;
use crate::config;
use crate::index::Index;
use crate::session::{Channels, Session, SessionChange, Want};
use crate::store::{self, SessionMeta, SESSION_FORMAT};
use crate::log::now_ms;
use porchr_client::paths::Paths;
use porchr_proto::rpc::{
    code, BoardAddParams, BoardChanged, BoardRemoveParams, BoardSectionAddParams, BoardSectionRemoveParams, BoardSectionUpdateParams,
    BoardUpdateParams, ElicitationRespondParams, PermissionRespondParams, RpcError, SearchHit, SearchKind, SearchParams, SearchResult,
};
use crate::index::SearchQuery;
use porchr_proto::{
    Board, BoardItem, Decision, ElicitationAction, ElicitationProperty, ElicitationResolved, ElicitationSchema, ElicitationValue, Event,
    PermissionOption, PermissionOptionKind, PermissionResolved, SessionInfo, SessionState,
};
use porchr_proto::EventBody;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, Notify};

pub(crate) mod agent;
pub(crate) mod agent_check;
pub(crate) mod autocontinue;
mod control;
mod flow;
mod history;
mod mailbox;
mod rewind;
mod spec;
mod tree;
pub use tree::clean_title;
pub use control::USAGE_WAIT;
pub use rewind::REWIND_WAIT;
pub use spec::SPEC_WAIT;
pub use mailbox::{MAX_RUNNING_SUBS, RATE_MAX, RATE_WINDOW_MS};

pub struct Hub {
    pub paths: Paths,
    pub events_tx: broadcast::Sender<Event>,
    pub changes_tx: broadcast::Sender<SessionChange>,
    pub shutdown: Notify,
    adapters: BTreeMap<&'static str, Arc<dyn AgentAdapter>>,
    index: Arc<dyn Index>,
    commands: Arc<CommandCache>,
    /// 에이전트마다 가장 최근 구독 사용률 (`usage.get`)
    usage: Arc<UsageStore>,
    sessions: Mutex<BTreeMap<String, Arc<Session>>>,
    /// porchr 바이너리. 있으면 에이전트에 porchr MCP 서버(`porchr mcp`, 맥락 보드 도구)를 붙인다
    mcp_bin: OnceLock<PathBuf>,
    /// 설정 파일의 맥락 보드 칸. 보드 감시가 설정 파일이 바뀌면 고친다
    board_sections: crate::board::Sections,
    /// 설정 파일의 agent spec 기본값 (띄우기 전 세션의 `SessionInfo.spec`). 보드 감시가 설정 파일이 바뀌면 고친다
    spec_defaults: crate::spec::SpecDefaults,
    /// 아직 모드를 정하지 않은 세션을 지금 처음 띄우면 넘길 권한 모드 (설정 파일 → 처음 실행 답, 띄우기 전 세션의
    /// `SessionInfo.launchPermissionMode`). 보드 감시가 설정 파일·답 파일이 바뀌면, `setup.set`이 답을 남기면 고친다
    launch_modes: crate::setup::LaunchModes,
    /// 에이전트가 알린 모델 목록 (`<state>/models.json`)
    models: Arc<crate::spec::ModelCache>,
    /// 에이전트 CLI의 상태 (찾음·판·로그인, `agents.get`)
    statuses: Arc<crate::agents::AgentStatuses>,
    /// 세션 없이 모델 목록을 받는 중인 에이전트 (에이전트마다 한 번에 하나, hub/agent_check.rs)
    fetching: Mutex<std::collections::HashSet<String>>,
    /// 코어가 시작하며 검색 색인을 따라잡는 중 (`search.query` 결과의 `indexing`)
    search_catching_up: std::sync::atomic::AtomicBool,
    /// 원본 정리를 멈췄다 (코어를 끌 때. 그 뒤로는 정리하지 않는다)
    raw_stop: std::sync::atomic::AtomicBool,
    raw_wake: Notify,
    /// 자기 자신 (에이전트 프로세스의 중계가 세션을 가를 때 부른다)
    me: Weak<Hub>,
    /// 도는 에이전트 프로세스의 중계, 실행 id(`launchId`)마다. MCP 보드 요청을 그 프로세스가 지금 붙은 세션으로 보낸다
    routes: Mutex<HashMap<String, Weak<crate::route::ProcessSink>>>,
    /// 코어를 끄는 중 (우편함 글을 전하지 않는다: 끄며 끝나는 프로세스가 새 턴을 띄우지 않게)
    stopping: std::sync::atomic::AtomicBool,
    /// 보낸 세션마다 최근에 보낸 시각 (잦기 제한)
    sends: Mutex<HashMap<String, std::collections::VecDeque<u64>>>,
    /// sub 띄우기는 하나씩 (같이 도는 sub 상한을 세고 만들기까지)
    spawn_lock: tokio::sync::Mutex<()>,
    /// 이어받기는 하나씩 (찾기·"하나에만"·만들기까지: 같은 에이전트 세션을 둘이 같이 이어받지 않게)
    adopt_lock: tokio::sync::Mutex<()>,
    /// 흐름들 (`flows/<id>/flow.json`이 원본). 짧게 쥔다: 쥔 채 세션의 `prompt_lock`·우편함을 잡지 않는다
    flows: Mutex<crate::flow::Flows>,
    /// 넘기기가 바뀌었다 (`flow.wait`를 깨운다)
    flow_wake: Notify,
    /// 에이전트가 낸 넘기기 → 그때의 보고 (넘길 때 고쳤는지 맞대 본다)
    flow_proposed: Mutex<HashMap<String, String>>,
    /// 흐름 파일에 남지 않는 끝난 넘기기 (거절·닫힘)
    flow_settled: Mutex<HashMap<String, porchr_proto::rpc::FlowHandoffResult>>,
    /// 다음 단계를 띄우는 중인 넘기기 (턴 끝과 프로세스 끝이 같이 불러도 한 번만)
    flow_starting: Mutex<std::collections::HashSet<String>>,
    /// 띄울 때 사용자의 문이 켜져 있던 실행 id (그 프로세스는 `flow_handoff`를 묻지 않고 부른다: 그 뒤 문을 꺼도 사용자에게 묻는다)
    launch_gates: Mutex<std::collections::HashSet<String>>,
    /// 세션 트리의 차례 바꾸기는 하나씩 (`session.reorder`·`folder.reorder`가 읽고 맞바꾸고 적기까지)
    tree_lock: Mutex<()>,
    /// 세션 폴더의 파일 후보 (`session.file_suggestions`의 폴더 쪽)
    folders: crate::files::FolderCache,
    /// 지우는 세션의 에이전트 멈추기·닫기를 같이 하는 수 ([`DELETE_CLOSE_AT_ONCE`], porchr#25)
    delete_slots: tokio::sync::Semaphore,
}

/// 설정 파일을 (다시) 읽었을 때: 글 언어를 맞추고 맥락 보드 칸을 돌려준다 (읽지 못하면 없음). 알릴 것은 코어 기록에
fn load_board_sections(config: &std::path::Path) -> Vec<crate::board::SectionDef> {
    if let Some(w) = porchr_client::lang::apply(config) {
        plog!("{w}");
    }
    match config::load(config) {
        Ok(c) => {
            let (defs, warns) = crate::board::clean_defs(c.board.sections);
            for w in warns {
                plog!("{}", t!("board.config_warning", warning = w));
            }
            defs
        }
        Err(e) => {
            plog!("{}", t!("board.config_unreadable", error = format!("{e:#}")));
            vec![]
        }
    }
}

/// `Hub::delete`의 결과. 받은 때는 옮길 곳·같이 지울 sub, 다 지운 뒤([`Hub::delete_and_wait`])에는 옮긴 곳·같이 지운 sub
pub struct Deleted {
    /// 세션 폴더를 옮길 곳 (옮긴 곳)
    pub trash: PathBuf,
    /// 같이 지울 sub와 옮길 곳 (만든 차례)
    pub deleted_subs: Vec<(String, PathBuf)>,
    /// main으로 올린 sub (받을 때 바로 올린다)
    pub promoted: Vec<String>,
}

/// 받은 지우기 하나를 뒤 작업에 넘긴다 (porchr#25)
struct DeleteJob {
    main: Arc<Session>,
    /// main을 옮길 곳 (받을 때 정했다)
    dest: PathBuf,
    /// 같이 지울 sub와 옮길 곳 (만든 차례, `children: with`)
    subs: Vec<(Arc<Session>, PathBuf)>,
}

/// 지우는 세션의 에이전트 멈추기·닫기를 같이 하는 수 (porchr#25). 세션마다 claude가 끝나기를 몇 초(길면 약 10초) 기다리는데, 여럿을 지우면
/// 그 기다리기를 겹친다. 한꺼번에 수십 개를 끝내면 claude(node)가 같이 끝나며 CPU를 몰아 쓰니 이만큼씩
pub const DELETE_CLOSE_AT_ONCE: usize = 8;

/// 목록에 있고 지우는 중이 아닌가 (세션 목록 잠금을 쥔 채 본다: 지우는 중 표시는 그 잠금 안에서 켠다)
pub(crate) fn live_in(sessions: &BTreeMap<String, Arc<Session>>, s: &Arc<Session>) -> bool {
    sessions.get(&s.id).is_some_and(|x| Arc::ptr_eq(x, s)) && !s.deleting()
}

/// 지우는 중인 세션이라 받지 않는다 (`SESSION_DELETING`, porchr#25)
pub(crate) fn deleting_err(id: &str, lang: porchr_proto::Lang) -> RpcError {
    rpc_err(code::SESSION_DELETING, t!("hub.session_deleting", locale = lang.code(), id = id))
}

/// `search.query`의 결과 수: 기본과 가장 많이
pub const SEARCH_LIMIT: usize = 200;
pub const SEARCH_LIMIT_MAX: usize = 1000;

pub fn rpc_err(code: i64, message: impl Into<String>) -> RpcError {
    RpcError { code, message: message.into() }
}

/// [`Hub::holdings`]의 세션 하나
pub(crate) struct Held {
    pub session_id: String,
    pub created_ts: u64,
    pub conversation: String,
    pub listed: bool,
    pub deleting: bool,
    pub live: bool,
}

/// [`Hub::holdings`] → "하나에만" 규칙의 입력
pub(crate) fn holders(held: &[Held]) -> Vec<claim::Holder<'_>> {
    held.iter().map(|h| claim::Holder { session_id: &h.session_id, created_ts: h.created_ts, conversation: &h.conversation, listed: h.listed, deleting: h.deleting, live: h.live }).collect()
}

/// 띄우기 문이 막은 오류: 그 세션에 이미 까닭을 남겼다 (우편함·이어 가기가 같은 까닭을 또 남기지 않게)
pub(crate) fn launch_blocked(code: i64) -> bool {
    matches!(code, code::AGENT_SESSION_MISSING | code::AGENT_SESSION_OPEN | code::AGENT_SESSION_TAKEN | code::AGENT_SESSION_CHANGED)
}

/// 물린 프로세스가 표준 입력을 닫아도 끝나지 않으면 강제로 끝내기까지 (바깥에서 더한 턴을 잇게 다시 띄울 때)
const RETIRE_KILL_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// 에이전트를 띄우지 못한 글. 열린 파일 한도에 닿았으면(porchr#31) 할 일을 같이: 떠 있는 쉬는 claude 수와 그것을 닫는 `porchr close`
pub(crate) fn spawn_failed_text(e: &anyhow::Error, idle: usize, lang: porchr_proto::Lang) -> String {
    let (loc, error) = (lang.code(), format!("{e:#}"));
    if crate::limits::hit_open_files(e) {
        return t!("hub.spawn_failed_open_files", locale = loc, error = error, n = idle).into_owned();
    }
    t!("hub.spawn_failed", locale = loc, error = error).into_owned()
}

/// 그 폴더에 들어갈 수 있나 (실행 권한). 들어갈 수 없으면 자식의 chdir가 실행 파일의 권한 오류와 같은 PermissionDenied로 실패한다
fn enterable(dir: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: 널로 끝나는 경로를 읽기만 한다
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// 에이전트 CLI를 찾지 못한 글 (설치 안 됨, 코어의 PATH에 없음, 경로가 틀림, 실행 권한 없음): 무엇을 찾았나와 할 일
pub(crate) fn not_found_text(adapter: &dyn AgentAdapter, lang: porchr_proto::Lang) -> String {
    t!("hub.agent_not_found", locale = lang.code(), name = adapter.display_name(), command = adapter.command()).into_owned()
}

/// `AGENT_SESSION_OPEN`의 글: 어디서 열려 있나와 고를 것 (닫고 다시, fork)
pub(crate) fn open_text(conversation: &str, at: &porchr_proto::rpc::AgentSessionOpen) -> String {
    t!("hub.agent_session_open", id = conversation, pid = at.pid, kind = or_dash(&at.kind), entrypoint = or_dash(&at.entrypoint), cwd = or_dash(&at.cwd)).into_owned()
}

fn or_dash(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| "-".into())
}

/// `dir`가 `base`이거나 그 아래 폴더인가. 둘 다 실제 경로로 풀어서 본다 (`/tmp`와 `/private/tmp`처럼 같은 폴더의 다른 이름).
/// 풀지 못하면 적힌 그대로. 경로 조각 단위로 본다 (`/a/bc`는 `/a/b` 아래가 아니다)
pub(crate) fn is_same_or_under(dir: &std::path::Path, base: &std::path::Path) -> bool {
    let real = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    real(dir).starts_with(real(base))
}

/// 보드 요청의 글 언어: Claude(MCP 서버, `by = "agent"`)에게는 영어 하나, 그 밖에는 설정의 글 언어
pub(crate) fn board_lang(by: Option<&str>) -> porchr_proto::Lang {
    match by {
        Some("agent") => porchr_proto::Lang::En,
        _ => porchr_client::lang::current(),
    }
}

/// 보드 읽기·쓰기 오류의 안쪽 글. 안쪽 문맥(경로 등)은 글 언어로 만들어져 있어서, 다른 언어로 줄 때(Claude에게 영어)는
/// 맨 아래의 OS 오류만 싣는다 (OS 오류가 아니면 싣지 않는다)
fn board_cause(e: &anyhow::Error, lang: porchr_proto::Lang) -> String {
    if lang == porchr_client::lang::current() {
        return format!("{e:#}");
    }
    e.root_cause().downcast_ref::<std::io::Error>().map(|io| io.to_string()).unwrap_or_default()
}

/// 보드 고치기 오류 → RPC 오류
fn op_err(e: OpError, by: Option<&str>) -> RpcError {
    let code = match e {
        OpError::NotFound(_) => code::BOARD_ITEM_NOT_FOUND,
        OpError::SectionNotFound(_) => code::BOARD_SECTION_NOT_FOUND,
        _ => code::INVALID_PARAMS,
    };
    rpc_err(code, e.message(board_lang(by)))
}

impl Hub {
    /// 저장된 세션을 읽어 목록을 복원한다. 처음 프로토타입 형식 세션은 건너뛴다
    pub fn load(paths: Paths, adapters: Vec<Arc<dyn AgentAdapter>>, index: Arc<dyn Index>) -> anyhow::Result<Arc<Self>> {
        let (events_tx, _) = broadcast::channel(1024);
        // 세션을 여럿 같이 지우면 알림이 몰린다 (세션마다 지우는 중·상태·지움, porchr#25): 연결의 전달이 잠깐 밀려도 빠지지 않게 넉넉히
        let (changes_tx, _) = broadcast::channel(1024);
        let commands = Arc::new(CommandCache::open(paths.state.join("commands.json")));
        let usage = Arc::new(UsageStore::open(paths.state.join("usage.json")));
        let board_sections = crate::board::Sections::new(load_board_sections(&paths.config));
        let spec_defaults = crate::spec::SpecDefaults::default();
        spec_defaults.set(config::load(&paths.config).ok().as_ref(), &adapters.iter().map(|a| a.name()).collect::<Vec<_>>());
        let models = Arc::new(crate::spec::ModelCache::open(paths.state.join("models.json")));
        let named: Vec<(&str, String)> = adapters.iter().map(|a| (a.name(), a.command())).collect();
        let statuses = Arc::new(crate::agents::AgentStatuses::new(&named, models.clone(), changes_tx.clone()));
        // 띄울 때의 권한 모드는 코어를 만든 뒤에 채운다 (설정 파일·답 파일을 띄울 때와 같은 길로 읽는다)
        let launch_modes = crate::setup::LaunchModes::default();
        let ch = Channels {
            events: events_tx.clone(),
            changes: changes_tx.clone(),
            commands: commands.clone(),
            usage: usage.clone(),
            board_sections: board_sections.clone(),
            spec_defaults: spec_defaults.clone(),
            launch_modes: launch_modes.clone(),
            agents: statuses.clone(),
        };
        let mut sessions = BTreeMap::new();
        let mut skipped_old = 0;
        // 출처 칸이 생기기 전의 세션: 이벤트를 살펴 채운 수, 그 가운데 출처가 있던 수, 걸린 시간 (porchr#10)
        let (mut checked, mut with_origin, mut fill_time) = (0, 0, std::time::Duration::ZERO);
        // 토큰 합을 모르던 코어가 쓴 세션: 원본에서 센 수와 걸린 시간 (porchr#28)
        let (mut counted, mut count_time) = (0, std::time::Duration::ZERO);
        if let Ok(rd) = std::fs::read_dir(paths.sessions_dir()) {
            for ent in rd.flatten() {
                let dir = ent.path();
                if !dir.is_dir() {
                    continue;
                }
                // 형식부터 본다: 더 새 형식이면 나머지 모양이 달라도(칸을 지웠어도) 그렇다고 알린다
                if let Some(format) = store::meta_format(&dir).filter(|&f| f > SESSION_FORMAT) {
                    let id = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    plog!("{}", t!("hub.newer_format", id = id, format = format, max = SESSION_FORMAT));
                    continue;
                }
                let meta = match store::read_meta(&dir) {
                    Ok(m) => m,
                    Err(_) if store::is_p0_meta(&dir) => {
                        skipped_old += 1;
                        continue;
                    }
                    Err(e) => {
                        plog!("{}", t!("hub.meta_read_failed", path = dir.display(), error = format!("{e:#}")));
                        continue;
                    }
                };
                if meta.format != SESSION_FORMAT {
                    skipped_old += 1;
                    continue;
                }
                let mut meta = meta;
                if !meta.origins_filled {
                    let t0 = std::time::Instant::now();
                    match store::fill_origins(&dir, &mut meta) {
                        Ok(_) => {
                            checked += 1;
                            if meta.adopted_from.is_some() || !meta.forked_to.is_empty() {
                                with_origin += 1;
                            }
                        }
                        // 기록만 남기고 그대로 연다 (다음에 코어가 뜰 때 다시)
                        Err(e) => plog!("{}", t!("hub.origins_fill_failed", id = meta.session_id, error = format!("{e:#}"))),
                    }
                    fill_time += t0.elapsed();
                }
                if !meta.tokens_filled {
                    if let Some(a) = adapters.iter().find(|a| a.name() == meta.agent) {
                        let t0 = std::time::Instant::now();
                        match crate::tokens::fill(&dir, &mut meta, a.as_ref()) {
                            Ok(true) => counted += 1,
                            Ok(false) => {}
                            // 기록만 남기고 그대로 연다 (다음에 코어가 뜰 때 다시)
                            Err(e) => plog!("{}", t!("hub.tokens_fill_failed", id = meta.session_id, error = format!("{e:#}"))),
                        }
                        count_time += t0.elapsed();
                    }
                }
                match Session::open(meta, dir.clone(), &ch, index.clone()) {
                    Ok(s) => {
                        sessions.insert(s.id.clone(), s);
                    }
                    Err(e) => plog!("{}", t!("hub.restore_failed", path = dir.display(), error = format!("{e:#}"))),
                }
            }
        }
        if skipped_old > 0 {
            plog!("{}", t!("hub.skipped_p0", n = skipped_old));
        }
        if checked > 0 {
            plog!("{}", t!("hub.origins_checked", n = checked, found = with_origin, ms = fill_time.as_millis()));
        }
        if counted > 0 {
            plog!("{}", t!("hub.tokens_filled", n = counted, ms = count_time.as_millis()));
        }
        // 부모가 없거나 부모가 sub인 세션은 main으로 올린다 (휴지통에서 sub만 되돌렸을 때 등). 트리가 없는 부모를 그리지 않게
        let lost: Vec<(Arc<Session>, String)> = sessions
            .values()
            .filter_map(|s| s.parent_id().filter(|p| sessions.get(p).is_none_or(|ps| ps.parent_id().is_some())).map(|p| (s.clone(), p)))
            .collect();
        for (s, parent) in lost {
            plog!("{}", t!("hub.parent_lost", id = s.id, parent = parent));
            s.set_parent(None);
        }
        let flows = crate::flow::Flows::load(paths.state.join("flows"));
        let hub = Arc::new_cyclic(|me| Self {
            paths,
            events_tx,
            changes_tx,
            shutdown: Notify::new(),
            adapters: adapters.into_iter().map(|a| (a.name(), a)).collect(),
            index,
            commands,
            usage,
            sessions: Mutex::new(sessions),
            mcp_bin: OnceLock::new(),
            board_sections,
            spec_defaults,
            launch_modes,
            models,
            statuses,
            fetching: Mutex::new(std::collections::HashSet::new()),
            search_catching_up: std::sync::atomic::AtomicBool::new(false),
            raw_stop: std::sync::atomic::AtomicBool::new(false),
            raw_wake: Notify::new(),
            me: me.clone(),
            routes: Mutex::new(HashMap::new()),
            stopping: std::sync::atomic::AtomicBool::new(false),
            sends: Mutex::new(HashMap::new()),
            spawn_lock: tokio::sync::Mutex::new(()),
            adopt_lock: tokio::sync::Mutex::new(()),
            flows: Mutex::new(flows),
            flow_wake: Notify::new(),
            flow_proposed: Mutex::new(HashMap::new()),
            flow_settled: Mutex::new(HashMap::new()),
            flow_starting: Mutex::new(std::collections::HashSet::new()),
            launch_gates: Mutex::new(std::collections::HashSet::new()),
            tree_lock: Mutex::new(()),
            folders: Default::default(),
            delete_slots: tokio::sync::Semaphore::new(DELETE_CLOSE_AT_ONCE),
        });
        hub.tag_flow_sessions();
        let _ = hub.log_overlaps();
        hub.launch_modes.set(hub.launch_modes_now());
        for s in hub.live_sessions() {
            hub.note_parent_launch_mode(&s);
        }
        Ok(hub)
    }

    /// 에이전트를 띄울 때 porchr MCP 서버(`<bin> mcp`)를 붙인다. 데몬이 자기 바이너리로 부른다
    pub fn enable_mcp(&self, bin: PathBuf) {
        let _ = self.mcp_bin.set(bin);
    }

    fn mcp_spec(&self, s: &Session, launch_id: &str) -> Option<McpServerSpec> {
        let bin = self.mcp_bin.get()?;
        let socket = self.paths.socket.to_string_lossy().into_owned();
        // sub의 서버는 session_spawn을 내놓지 않는다 (깊이 한 단계)
        let sub = s.parent_id().is_some();
        // --launch: `/clear`로 프로세스가 새 세션에 넘어가도 보드·조율 요청이 지금 세션으로 가게
        let mut args = vec!["mcp".into(), "--session".into(), s.id.clone(), "--socket".into(), socket, "--launch".into(), launch_id.into()];
        if sub {
            args.push("--sub".into());
        }
        // 흐름 틀과 사용자의 문, 맥락 보드를 주나: 설정을 띄울 때마다 읽는다 (읽지 못하면 틀 없음·문 켬·보드 켬)
        let cfg = config::load(&self.paths.config).unwrap_or_default();
        let board = cfg.board.enabled();
        if !board {
            args.push("--no-board".into());
        }
        let cfg = cfg.flow;
        let template = crate::flow::template(&cfg);
        let flow = crate::mcp::FlowGuide { limit: crate::flow::limit_without_allow(&cfg, &template), template, gate: cfg.gate() };
        if !sub && flow.gate {
            self.launch_gates.lock().unwrap().insert(launch_id.to_string());
        }
        Some(McpServerSpec {
            name: crate::mcp::SERVER_NAME.into(),
            command: bin.clone(),
            args,
            // 보드 넷과 목록·기다리기만 묻지 않는다. 띄우기·보내기는 사용자의 권한 모드가 정한다.
            // 사용자의 문이 켜져 있으면 main의 흐름 넘기기도 (그 승인이 곧 사용자의 답이다)
            allowed_tools: crate::mcp::allowed_tools(sub, flow.gate, board).into_iter().map(String::from).collect(),
            // MCP 서버는 initialize 때 같은 방법으로 안내 글을 만든다 (그사이 칸·설정이 바뀌면 다를 수 있다)
            instructions: Some(crate::mcp::instructions(&board.then(|| s.board_get().map(|b| b.sections()).unwrap_or_default()).unwrap_or_default(), sub, &flow, board)),
            tools: crate::mcp::launch_tools(sub, board),
        })
    }

    pub fn agents(&self) -> Vec<String> {
        self.adapters.keys().map(|s| s.to_string()).collect()
    }

    pub fn session_count(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    fn adapter(&self, name: &str) -> Result<&Arc<dyn AgentAdapter>, RpcError> {
        self.adapters.get(name).ok_or_else(|| {
            rpc_err(code::UNSUPPORTED_AGENT, t!("hub.unknown_agent", name = name, agents = self.agents().join(", ")))
        })
    }

    /// 이 CLI가 받는 권한 모드인가
    fn check_mode(adapter: &dyn AgentAdapter, m: &str) -> Result<(), RpcError> {
        Self::check_mode_in(adapter, m, porchr_client::lang::current())
    }

    fn check_mode_in(adapter: &dyn AgentAdapter, m: &str, lang: porchr_proto::Lang) -> Result<(), RpcError> {
        let modes = adapter.permission_modes();
        if modes.contains(&m) {
            Ok(())
        } else {
            Err(rpc_err(code::BAD_PERMISSION_MODE, t!("hub.unknown_mode", locale = lang.code(), mode = m, modes = modes.join(", "))))
        }
    }

    fn config(&self) -> Result<config::Config, RpcError> {
        config::load(&self.paths.config).map_err(|e| rpc_err(code::BAD_CONFIG, format!("{e:#}")))
    }

    /// [`Self::config`], 오류 글은 그 언어로 (Claude에게는 영어: 설정 파일의 어디가 틀렸는지는 사용자 글 언어라 싣지 않는다)
    fn config_in(&self, lang: porchr_proto::Lang) -> Result<config::Config, RpcError> {
        if lang == porchr_client::lang::current() {
            return self.config();
        }
        config::load(&self.paths.config).map_err(|_| rpc_err(code::BAD_CONFIG, t!("hub.config_unreadable", locale = lang.code(), path = self.paths.config.display())))
    }

    fn setup_path(&self) -> PathBuf {
        self.paths.state.join(crate::setup::FILE_NAME)
    }

    /// 세션 옵션이 없을 때 넘길 모드: 설정 파일 → 처음 실행 답 → 없음. claude를 처음 띄울 때 부른다.
    /// 설정 파일 값이 있으면 답 파일은 읽지 않는다 (망가져 있어도 띄운다)
    fn default_permission_mode(&self, adapter: &dyn AgentAdapter) -> Result<Option<porchr_proto::EffectiveMode>, RpcError> {
        let cfg = self.config()?;
        if let Some(m) = crate::setup::config_value(&cfg, adapter.name()) {
            Self::check_mode(adapter, &m)?;
            return Ok(crate::setup::effective(adapter, Some(&m), None));
        }
        let answer = crate::setup::answer(&self.setup_path(), adapter.name())
            .map_err(|e| rpc_err(code::BAD_CONFIG, t!("hub.setup_answer_bad", error = format!("{e:#}"))))?;
        Ok(crate::setup::effective(adapter, None, answer.as_deref()))
    }

    /// 에이전트마다 아직 모드를 정하지 않은 세션을 지금 처음 띄우면 넘길 모드 ([`Self::default_permission_mode`] 그대로: 넘기지 않거나
    /// 띄울 때 거절될 에이전트는 뺀다)
    fn launch_modes_now(&self) -> BTreeMap<String, porchr_proto::EffectiveMode> {
        self.adapters
            .values()
            .filter_map(|a| Some((a.name().to_string(), self.default_permission_mode(a.as_ref()).ok().flatten()?)))
            .collect()
    }

    /// `setup.get`: 에이전트마다 처음 실행 창의 셋·답·설정 파일 값·새 세션에 넘길 모드, 그리고 조작 플러그인 답. 설정 파일이나
    /// 답 파일을 읽지 못해도 돈다 (까닭은 에이전트마다 `errors`에, 조작 플러그인 답은 없는 것으로): 그래야 창·`porchr setup`에서
    /// 다시 골라 고칠 수 있다
    pub fn setup_info(&self) -> porchr_proto::SetupResult {
        let (cfg, cfg_err) = match config::load(&self.paths.config) {
            Ok(c) => (Some(c), None),
            Err(e) => (None, Some(t!("hub.config_read_failed", error = format!("{e:#}")).into_owned())),
        };
        let mut agents = vec![];
        for name in self.agents() {
            let Ok(adapter) = self.adapter(&name) else { continue };
            let mut errors: Vec<String> = cfg_err.iter().cloned().collect();
            let answer = crate::setup::answer(&self.setup_path(), &name).unwrap_or_else(|e| {
                errors.push(t!("hub.setup_answer_retry", error = format!("{e:#}")).into_owned());
                None
            });
            let config_value = cfg.as_ref().and_then(|c| crate::setup::config_value(c, &name));
            let mut a = crate::setup::agent_setup(adapter.as_ref(), config_value, answer);
            a.errors = errors;
            agents.push(a);
        }
        // 읽지 못한 답 파일은 위 에이전트 `errors`가 이미 알린다 (같은 파일이다)
        let keymap = crate::setup::keymap(&self.setup_path()).unwrap_or(None);
        porchr_proto::SetupResult { agents, keymap }
    }

    /// `setup.set`: 처음 실행 창의 답을 남기고 모든 연결에 알린다 (`setup.changed`)
    pub fn setup_set(&self, p: porchr_proto::SetupSetParams) -> Result<porchr_proto::SetupResult, RpcError> {
        self.adapter(&p.agent)?;
        if !porchr_proto::SETUP_CHOICES.contains(&p.choice.as_str()) {
            return Err(rpc_err(code::BAD_SETUP_CHOICE, t!("hub.bad_setup_choice", choice = p.choice)));
        }
        crate::setup::save(&self.setup_path(), &p.agent, &p.choice, now_ms()).map_err(|e| rpc_err(code::INTERNAL, t!("hub.setup_write_failed", error = format!("{e:#}"))))?;
        plog!("{}", t!("hub.setup_saved", agent = p.agent, choice = p.choice));
        self.reload_spec_defaults();
        let info = self.setup_info();
        let _ = self.changes_tx.send(SessionChange::Setup(info.clone()));
        Ok(info)
    }

    /// `setup.keymap.set`: 처음 실행 창의 조작 플러그인 답을 남기고 모든 연결에 알린다 (`setup.changed`). 이름만 본다:
    /// 그 플러그인이 깔렸는지는 코어가 모른다 (UI가 본다)
    pub fn setup_keymap_set(&self, p: porchr_proto::SetupKeymapParams) -> Result<porchr_proto::SetupResult, RpcError> {
        if !porchr_proto::valid_keymap_name(&p.keymap) {
            let name = crate::setup::shown_name(&p.keymap);
            return Err(rpc_err(code::BAD_SETUP_KEYMAP, t!("hub.bad_setup_keymap", name = name, max = porchr_proto::SETUP_KEYMAP_MAX)));
        }
        crate::setup::save_keymap(&self.setup_path(), &p.keymap, now_ms())
            .map_err(|e| rpc_err(code::INTERNAL, t!("hub.setup_write_failed", error = format!("{e:#}"))))?;
        plog!("{}", t!("hub.setup_keymap_saved", name = p.keymap));
        let info = self.setup_info();
        let _ = self.changes_tx.send(SessionChange::Setup(info.clone()));
        Ok(info)
    }

    pub fn create(&self, agent: &str, cwd: &str, permission_mode: Option<String>) -> Result<Arc<Session>, RpcError> {
        self.create_in(agent, cwd, permission_mode, None)
    }

    /// `parent`(세션 id나 겹치지 않는 앞부분)가 있으면 그 세션의 sub로 만든다: 부모는 main이어야 하고,
    /// 폴더는 부모 폴더이거나 그 아래, 권한 모드는 부모 것 그대로 (다른 모드를 주면 거절한다)
    pub fn create_in(&self, agent: &str, cwd: &str, permission_mode: Option<String>, parent: Option<&str>) -> Result<Arc<Session>, RpcError> {
        self.create_session(agent, cwd, permission_mode, Default::default(), parent, false, porchr_client::lang::current())
    }

    /// `session.create`: [`Self::create_in`]에 세션에서 고른 모델·effort (`porchr new --model --effort`, 출처 `session`, 만들 때 세션에 남긴다)
    pub fn create_with_spec(
        &self,
        agent: &str,
        cwd: &str,
        permission_mode: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        parent: Option<&str>,
    ) -> Result<Arc<Session>, RpcError> {
        self.create_session(agent, cwd, permission_mode, (model, effort), parent, false, porchr_client::lang::current())
    }

    /// `spawned`: 에이전트가 조율 도구로 띄운 sub (`spawnedBy` = 부모)
    /// `lang`: 오류 글의 언어 (porchr MCP 서버가 부르면 영어)
    /// `chosen`: 세션에서 고른 모델·effort. sub는 고르지 않은 칸을 부모의 spec에서 물려받는다
    #[allow(clippy::too_many_arguments)]
    fn create_session(
        &self,
        agent: &str,
        cwd: &str,
        permission_mode: Option<String>,
        chosen: (Option<String>, Option<String>),
        parent: Option<&str>,
        spawned: bool,
        lang: porchr_proto::Lang,
    ) -> Result<Arc<Session>, RpcError> {
        let loc = lang.code();
        let adapter = self.adapter(agent)?.clone();
        let cwd = PathBuf::from(cwd);
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(rpc_err(code::BAD_CWD, t!("hub.cwd_not_dir", locale = loc, path = cwd.display())));
        }
        // 설정 파일이 망가졌으면 만들 때 알린다 (모드는 세션 옵션이 없으면 처음 띄울 때 정한다)
        let cfg = self.config_in(lang)?;
        Self::check_spec(adapter.as_ref(), chosen.0.as_deref(), chosen.1.as_deref(), lang)?;
        let parent = parent.map(|key| self.check_parent(key, &cwd, lang)).transpose()?;
        let (permission_mode, permission_origin) = match &parent {
            // sub는 부모의 모드를 이어받는다 (부모가 세션 안에서 바꿨으면 그 모드). 부모가 아직 정하지 않았으면 sub도 처음 띄울 때
            // 정한다 (그때 부모 것이 있으면 그것)
            Some(p) => {
                let (mode, origin) = Self::mode_for_sub(adapter.as_ref(), p);
                if permission_mode.as_ref().is_some_and(|m| Some(m) != mode.as_ref()) {
                    let shown = mode.clone().map(std::borrow::Cow::Owned).unwrap_or_else(|| t!("hub.mode_at_first_launch", locale = loc));
                    return Err(rpc_err(code::BAD_PERMISSION_MODE, t!("hub.sub_mode_fixed", locale = loc, mode = shown)));
                }
                if let Some(m) = &mode {
                    Self::check_mode_in(adapter.as_ref(), m, lang)?;
                }
                (mode, origin)
            }
            None => {
                if let Some(m) = &permission_mode {
                    Self::check_mode_in(adapter.as_ref(), m, lang)?;
                }
                let origin = permission_mode.as_ref().map(|_| porchr_proto::ValueOrigin::Session);
                (permission_mode, origin)
            }
        };
        // agent spec: 고른 칸은 그 값(출처 session). sub는 나머지를 부모의 spec에서 물려받고 만들 때 정한다: 부모가 아직 정하지 않았으면
        // 지금 설정 파일 값으로 정해 부모에게도 남긴다 (그 뒤 설정 파일을 고쳐도 둘이 같은 spec으로 뜬다). 새 main은 물려받지 않는다
        let chosen_effort = chosen.1.clone();
        let chosen = crate::spec::SpecFields::chosen(chosen.0, chosen.1);
        let (spec, spec_decided) = match &parent {
            Some(p) => {
                let defaults = crate::spec::config_default(&cfg, adapter.name());
                if !p.spec_decided() {
                    Self::check_spec(adapter.as_ref(), defaults.model.as_deref(), defaults.effort.as_deref(), lang)?;
                }
                let from = p.decide_spec_now(&defaults).map_err(|e| rpc_err(code::INTERNAL, t!("hub.create_failed", locale = loc, error = format!("{e:#}"))))?;
                (chosen.inherit(&from), true)
            }
            None => (chosen, false),
        };
        // 고른 effort는 그 세션이 뜰 모델이 받는 단계인가 (모델: 고른 것, sub는 물려받은 것, 아니면 설정 파일 값)
        let default_model = crate::spec::config_default(&cfg, adapter.name()).model;
        self.check_effort_for_model(adapter.name(), spec.model().or(default_model.as_deref()), chosen_effort.as_deref(), lang)?;
        let id = uuid::Uuid::new_v4().to_string();
        let dir = self.paths.sessions_dir().join(&id);
        let mut meta = SessionMeta {
            deleting: false,
            format: SESSION_FORMAT,
            session_id: id.clone(),
            agent: adapter.name().into(),
            cwd,
            created_ts: now_ms(),
            started: false,
            permission_mode,
            permission_origin,
            agent_permission_mode: None,
            agent_permission_changed: false,
            agent_record_seen: None,
            model: None,
            model_origin: None,
            effort: None,
            effort_origin: None,
            spec_decided: Some(false),
            turns: 0,
            turn_start_seq: 0,
            title: None,
            title_source: None,
            user_title: None,
            agent_title: None,
            title_asked: Some(false),
            order: None,
            // 처음 띄울 때 적는다 (세션 id)
            agent_session_id: None,
            fork_agent_session: None,
            forked_from: None,
            // 새 세션은 출처가 없다: 다 적었다 (porchr#10)
            adopted_from: None,
            forked_to: vec![],
            origins_filled: true,
            tokens: None,
            tokens_seq: 0,
            tokens_filled: true,
            cleared_from: None,
            cleared_to: vec![],
            parent_session_id: parent.as_ref().map(|p| p.id.clone()),
            spawned_by: parent.as_ref().filter(|_| spawned).map(|p| p.id.clone()),
        };
        spec.write(&mut meta);
        meta.spec_decided = Some(spec_decided);
        let s = store::write_meta(&dir, &meta)
            .and_then(|_| Session::open(meta, dir, &self.channels(), self.index.clone()))
            .map_err(|e| rpc_err(code::INTERNAL, t!("hub.create_failed", locale = loc, error = board_cause(&e, lang))))?;
        // 첫 질문 전에도 슬래시 명령을 고를 수 있게 기억한 목록을 낸다. 프로세스가 뜨면 에이전트가 새 목록을 낸다
        self.emit_remembered_lists(&s);
        {
            // 부모가 아직 목록에 있고 지우는 중이 아닐 때만 넣는다 (한 잠금 안에서). 그사이 부모를 지웠거나 지우기를 받았으면 만들지 않는다:
            // 지우기가 sub를 다 모은 뒤라 넣으면 없는 부모를 가리키는 sub가 남는다
            let mut sessions = self.sessions.lock().unwrap();
            if let Some(p) = &parent {
                if !live_in(&sessions, p) {
                    let deleting = sessions.get(&p.id).is_some_and(|x| Arc::ptr_eq(x, p));
                    drop(sessions);
                    s.mark_removed();
                    let _ = std::fs::remove_dir_all(s.dir());
                    let _ = self.index.remove_session(&s.id);
                    return Err(match deleting {
                        true => rpc_err(code::SESSION_DELETING, t!("hub.parent_deleting", locale = loc, id = p.id)),
                        false => rpc_err(code::BAD_PARENT, t!("hub.parent_gone", locale = loc, id = p.id)),
                    });
                }
            }
            sessions.insert(id, s.clone());
        }
        self.note_parent_launch_mode(&s);
        let _ = self.changes_tx.send(SessionChange::Updated(Box::new(s.info())));
        let mode = s.permission_mode().0.map(std::borrow::Cow::Owned).unwrap_or_else(|| t!("hub.mode_at_first_launch"));
        match &parent {
            Some(p) => plog!("{}", t!("hub.created_sub", id = s.id, agent = s.agent, cwd = s.cwd.display(), mode = mode, parent = p.id)),
            None => plog!("{}", t!("hub.created", id = s.id, agent = s.agent, cwd = s.cwd.display(), mode = mode)),
        }
        Ok(s)
    }

    /// 새 세션에 기억한 슬래시 명령 목록과 모델 목록을 낸다 (첫 질문 전에도 고를 수 있게. 프로세스가 뜨면 에이전트가 새 목록을 낸다)
    pub(crate) fn emit_remembered_lists(&self, s: &Session) {
        if let Some(available_commands) = self.commands.get(&s.agent, &s.cwd) {
            s.note_commands(&available_commands);
            s.emit(EventBody::AvailableCommandsUpdate(porchr_proto::AvailableCommandsUpdate { available_commands }));
        }
        if let Some(models) = self.models.get(&s.agent) {
            s.note_models(&models);
            s.emit(EventBody::AvailableModels(porchr_proto::AvailableModels { models, login: None }));
        } else {
            // 목록이 없었다고 적어 둔다: 뒤에서 받은 목록을 이 세션에 낼 수 있게 (hub/agent_check.rs)
            s.note_models(&[]);
        }
    }

    /// sub의 부모로 쓸 수 있나: 있는 세션 · main(깊이 한 단계) · `cwd`가 그 폴더이거나 그 아래
    fn check_parent(&self, key: &str, cwd: &std::path::Path, lang: porchr_proto::Lang) -> Result<Arc<Session>, RpcError> {
        let loc = lang.code();
        let p = self.resolve_in(key, lang).map_err(|e| rpc_err(code::BAD_PARENT, t!("hub.parent_not_found", locale = loc, error = e.message)))?;
        // 지우는 중인 세션 아래에는 sub를 띄우지 않는다 (porchr#25)
        if p.deleting() {
            return Err(rpc_err(code::SESSION_DELETING, t!("hub.parent_deleting", locale = loc, id = p.id)));
        }
        if let Some(main) = p.parent_id() {
            return Err(rpc_err(code::BAD_PARENT, t!("hub.parent_is_sub", locale = loc, id = p.id, main = main)));
        }
        if !is_same_or_under(cwd, &p.cwd) {
            return Err(rpc_err(code::BAD_PARENT, t!("hub.sub_cwd_outside", locale = loc, cwd = cwd.display(), parent = p.cwd.display())));
        }
        Ok(p)
    }

    fn channels(&self) -> Channels {
        Channels {
            events: self.events_tx.clone(),
            changes: self.changes_tx.clone(),
            commands: self.commands.clone(),
            usage: self.usage.clone(),
            board_sections: self.board_sections.clone(),
            spec_defaults: self.spec_defaults.clone(),
            launch_modes: self.launch_modes.clone(),
            agents: self.statuses.clone(),
        }
    }

    /// 에이전트마다 가장 최근 구독 사용률 (`usage.get`)
    pub fn usage(&self) -> porchr_proto::rpc::UsageResult {
        self.usage.get()
    }

    /// 에이전트 CLI의 상태 (`agents.get`): 에이전트 이름순
    pub fn agent_statuses(&self) -> porchr_proto::rpc::AgentsResult {
        self.statuses.get()
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let mut v: Vec<SessionInfo> = self.sessions.lock().unwrap().values().map(|s| s.info()).collect();
        v.sort_by_key(|i| i.created_ts);
        v
    }

    /// 전체 id, 또는 겹치지 않는 앞부분(4글자 이상)으로 찾는다
    pub fn resolve(&self, key: &str) -> Result<Arc<Session>, RpcError> {
        self.resolve_in(key, porchr_client::lang::current())
    }

    /// `resolve`, 오류 글은 그 언어로 (Claude가 부른 보드 요청은 영어: `board_lang`)
    pub fn resolve_in(&self, key: &str, lang: porchr_proto::Lang) -> Result<Arc<Session>, RpcError> {
        let loc = lang.code();
        let sessions = self.sessions.lock().unwrap();
        if let Some(s) = sessions.get(key) {
            return Ok(s.clone());
        }
        if key.len() < 4 {
            return Err(rpc_err(code::SESSION_NOT_FOUND, t!("hub.session_not_found_short", locale = loc, key = key)));
        }
        let found: Vec<&Arc<Session>> = sessions.iter().filter(|(id, _)| id.starts_with(key)).map(|(_, s)| s).collect();
        match found.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(rpc_err(code::SESSION_NOT_FOUND, t!("hub.session_not_found", locale = loc, key = key))),
            _ => Err(rpc_err(code::SESSION_AMBIGUOUS, t!("hub.session_ambiguous", locale = loc, key = key))),
        }
    }

    /// 받을 수 있는 세션인가: 목록에 없으면 `SESSION_NOT_FOUND`, 지우는 중이면 `SESSION_DELETING` (porchr#25)
    pub(crate) fn check_live(&self, s: &Arc<Session>, lang: porchr_proto::Lang) -> Result<(), RpcError> {
        if !self.sessions.lock().unwrap().get(&s.id).is_some_and(|x| Arc::ptr_eq(x, s)) {
            return Err(rpc_err(code::SESSION_NOT_FOUND, t!("hub.already_deleted", locale = lang.code(), id = s.id)));
        }
        if s.deleting() {
            return Err(deleting_err(&s.id, lang));
        }
        Ok(())
    }

    /// 목록의 세션 가운데 지우는 중이 아닌 것 (색인 따라잡기·원본 정리·보드 감시·사용률 묻기: 지우는 세션의 폴더는 곧 휴지통으로 간다)
    fn live_sessions(&self) -> Vec<Arc<Session>> {
        self.sessions.lock().unwrap().values().filter(|s| !s.deleting()).cloned().collect()
    }

    /// 질문을 보낸다. 프로세스가 없으면 띄운다 (한 번 띄운 적이 있으면 이어가기로).
    pub fn prompt(&self, s: &Arc<Session>, text: String, by: &Author) -> Result<u64, RpcError> {
        self.prompt_with_images(s, text, &[], by)
    }

    /// 그림을 붙인 질문을 보낸다 ([`Self::prompt`], porchr#30). 그림 하나라도 받을 수 없으면 턴을 열지 않고 `INVALID_PARAMS`
    /// ([`crate::images::accept`]). 받으면 턴을 열기 전에 세션 폴더 `images/`에 쓰고 (못 쓰면 턴 없이 오류), 기록에는 글 조각 뒤에 그림마다
    /// `resource_link` 조각, 에이전트에는 글 뒤에 그림 ([`AgentProcess::prompt_with_images`])
    pub fn prompt_with_images(&self, s: &Arc<Session>, text: String, images: &[porchr_proto::rpc::PromptImage], by: &Author) -> Result<u64, RpcError> {
        self.prompt_unless_held(s, text, images, by, false).unwrap_or_else(|_| unreachable!("잡아 두기를 보지 않았다"))
    }

    /// [`Self::prompt_with_images`]. `wait_spec`이면 잠금 안에서 spec 보내기 답을 기다리는 중인지 보고, 그렇다면 보내지 않고 글을
    /// 돌려준다 (잠금을 놓고 기다렸다가 다시: [`Self::prompt_after_spec`])
    fn prompt_unless_held(&self, s: &Arc<Session>, text: String, images: &[porchr_proto::rpc::PromptImage], by: &Author, wait_spec: bool) -> Result<Result<u64, RpcError>, String> {
        let bytes = match crate::images::accept(images) {
            Ok(b) => b,
            Err(e) => return Ok(Err(e)),
        };
        // "턴이 도는 중인가 → 없으면 띄운다 → 턴을 연다"를 한 번에 (같이 오면 둘 다 띄우던 것)
        let _one_at_a_time = s.prompt_lock.lock().unwrap();
        if wait_spec && s.spec_held() {
            return Err(text);
        }
        Ok(self.prompt_locked(s, text, images, &bytes, by))
    }

    /// `prompt_lock`을 쥔 채 질문을 보낸다
    fn prompt_locked(&self, s: &Arc<Session>, text: String, images: &[porchr_proto::rpc::PromptImage], bytes: &[Vec<u8>], by: &Author) -> Result<u64, RpcError> {
        // 잠금 안에서 본다: 세션을 찾은 뒤 잠금을 잡기 전에 지우기를 받았으면 휴지통으로 가는 세션에 claude를 띄우지 않는다 (porchr#11).
        // 지우기는 표시를 켠 뒤 이 잠금을 기다리므로, 먼저 잠금을 잡은 질문은 그 턴을 지우기가 멈춘다
        self.check_live(s, porchr_client::lang::current())?;
        if s.state().in_turn() {
            return Err(rpc_err(code::SESSION_BUSY, t!("hub.busy")));
        }
        self.ensure_sendable(s)?;
        // 그림 파일은 보낼 수 있다고 본 뒤에 쓴다 (보내지 못할 질문의 파일을 남기지 않게). 번호는 이 잠금 안에서 정한다
        let links = if images.is_empty() {
            vec![]
        } else {
            crate::images::save(s.dir(), images, bytes).map_err(|e| rpc_err(code::INTERNAL, t!("hub.images_write_failed", error = e.to_string())))?
        };
        self.auto_continue_preempt(s, by);
        // 사용자의 질문으로 연 턴: 멈추면 되감을 수 있다 (porchr#27)
        let turn = s.begin_prompt_turn(&text, &links);
        self.send_prompt_with_images(s, &text, images, by).map(|()| turn)
    }

    /// `session.prompt`: 바꾼 모델·effort의 답을 기다리는 중이면 그 뒤에 받는다 (그 질문이 바꾼 spec으로 돌게)
    /// 기다린 뒤 잠금을 잡기 전에 다른 클라이언트의 spec 바꾸기가 먼저 잠금을 잡고 보냈으면 다시 기다린다 (쉬는 세션의 보내기는 상태가
    /// 쉼이라 턴 검사에 걸리지 않는다). 기한(답 기다리기 + 1초)이 지나면 그대로 보낸다
    pub async fn prompt_after_spec(&self, s: &Arc<Session>, text: String, images: &[porchr_proto::rpc::PromptImage], by: &Author) -> Result<u64, RpcError> {
        let deadline = tokio::time::Instant::now() + SPEC_WAIT + Duration::from_secs(1);
        let mut text = text;
        loop {
            s.spec_settled(deadline.saturating_duration_since(tokio::time::Instant::now())).await;
            let last = tokio::time::Instant::now() >= deadline;
            match self.prompt_unless_held(s, text, images, by, !last) {
                Ok(r) => return r,
                Err(back) => text = back,
            }
        }
    }

    /// 턴을 연 뒤 글을 보낸다. 못 보내면 턴을 닫는다 (보내지 못했으면 idle, 프로세스가 없으면 exited)
    fn send_prompt(&self, s: &Arc<Session>, text: &str, by: &Author) -> Result<(), RpcError> {
        self.send_prompt_with_images(s, text, &[], by)
    }

    /// [`Self::send_prompt`]에 그림을 붙여
    fn send_prompt_with_images(&self, s: &Arc<Session>, text: &str, images: &[porchr_proto::rpc::PromptImage], by: &Author) -> Result<(), RpcError> {
        match s.with_process(|p| p.prompt_with_images(text, images, by)) {
            Some(Ok(())) => {
                s.note_prompted();
                // 첫 질문이면 그 글로 CLI에 세션 제목을 묻는다 (턴 끝까지 기다리지 않는다)
                self.title_after_prompt(s);
                Ok(())
            }
            Some(Err(e)) => {
                s.set_state(SessionState::Idle);
                Err(rpc_err(code::INTERNAL, format!("{e:#}")))
            }
            None => {
                s.set_state(SessionState::Exited);
                Err(rpc_err(code::NO_PROCESS, t!("hub.exited_at_once")))
            }
        }
    }

    /// 질문·글을 보내기 전 (사용자 질문, 우편함 글, 한도 뒤 이어 가기. `prompt_lock`을 쥔 채): 프로세스가 없으면 띄우고 (문은
    /// [`Self::ensure_process`]), 이미 떠 있으면 그 대화를 porchr 밖에서 연 프로세스가 있나 본다: Claude Code는
    /// porchr의 claude가 떠 있는 동안 다른 곳에서 같은 대화를 `--resume`해도 막지 않아서, 그대로 보내면 한 대화에 두 프로세스가 같이 쓴다.
    /// 열려 있으면 보내지 않고 `AGENT_SESSION_OPEN` (세션에도 같은 글의 `error`, 띄울 때와 같다). 떠 있는 프로세스는 그대로 둔다
    fn ensure_sendable(&self, s: &Arc<Session>) -> Result<(), RpcError> {
        if !s.has_process() {
            return self.ensure_process(s);
        }
        let adapter = self.adapter(&s.agent)?;
        let c = s.held_pair().conversation().to_string();
        let open = match adapter.open_sessions(&self.history_scope(), Some(&c)) {
            None => gate::Elsewhere::Unknown,
            Some(mut by) => by.remove(&c).map_or(gate::Elsewhere::Closed, gate::Elsewhere::Open),
        };
        if let gate::Gate::Open(at) = gate::send(open) {
            return Err(Self::block(s, code::AGENT_SESSION_OPEN, t!("hub.agent_session_open_send", id = c, pid = at.pid, kind = or_dash(&at.kind), entrypoint = or_dash(&at.entrypoint), cwd = or_dash(&at.cwd)).into_owned()));
        }
        // 바깥에서 더한 턴: 떠 있는 claude는 기록 파일을 다시 읽지 않아 그 턴을 모른다. 그대로 보내면 기록이 두 갈래가 되고 그 뒤로는 양쪽이
        // 저마다 제 갈래를 잇는다 [조사, Claude Code 2.1.326]. 보내기 전에 다시 띄우면 이어 가기가 바깥 턴까지 잇는다
        let outside = s.record_mark().and_then(|since| adapter.outside_turns_since(&self.history_scope(), &c, &s.cwd, since));
        match outside {
            Some((false, len)) => s.set_record_mark(Some(len)),
            Some((true, _)) if s.has_background_tasks() => {
                return Err(Self::block(s, code::AGENT_SESSION_CHANGED, t!("hub.agent_session_changed_busy", id = c).into_owned()));
            }
            Some((true, _)) => {
                plog!("{}", t!("hub.agent_session_changed_relaunch", id = s.id, conversation = c));
                self.retire_process(s);
                // 다시 띄우지 못했으면 프로세스가 끝난 세션이다 (까닭은 띄우는 문·띄우기가 세션에 남겼다)
                return self.ensure_process(s).inspect_err(|_| s.set_state(porchr_proto::SessionState::Exited));
            }
            None => {}
        }
        s.clear_launch_block();
        Ok(())
    }

    /// 지금 프로세스가 아는 기록의 길이를 지금 길이로 적는다 (fork한 대화의 첫 턴 끝: 그 대화는 그 프로세스만 써 왔다)
    pub(crate) fn mark_record_now(&self, s: &Session) {
        let Ok(adapter) = self.adapter(&s.agent) else { return };
        s.set_record_mark(adapter.record_len(&self.history_scope(), s.held_pair().conversation(), &s.cwd));
    }

    /// 턴이 끝났다: 기록의 지금 길이를 porchr가 본 길이로 적는다 ([`Session::note_record_seen`]). 그 턴 동안 CLI가 기록 끝에 다시 붙인 옛 모드
    /// 줄을 다음에 이어 띄울 때 밖에서 바꾼 모드로 보지 않게 (프로세스 안에서 쓰는 [`Session::record_mark`]와 따로: 그것은 밖의 턴을 보고서야 옮긴다)
    pub(crate) fn note_record_seen_now(&self, s: &Session) {
        let Ok(adapter) = self.adapter(&s.agent) else { return };
        s.note_record_seen(adapter.record_len(&self.history_scope(), s.held_pair().conversation(), &s.cwd));
    }

    /// 쉬는 프로세스를 물린다 (바깥에서 더한 턴을 잇게 다시 띄우기 전): 그 중계가 세션에 끝남·이벤트를 넘기지 않게 하고, 떼어 내서 표준 입력을
    /// 닫는다. 곧 끝나지 않으면 조금 뒤 강제로 끝낸다 (기다리지 않는다: 보내는 길은 잠금을 쥐고 있다)
    fn retire_process(&self, s: &Arc<Session>) {
        let routes: Vec<Arc<crate::route::ProcessSink>> = self.routes.lock().unwrap().values().filter_map(Weak::upgrade).collect();
        for r in routes.iter().filter(|r| Arc::ptr_eq(&r.target(), s)) {
            r.retire();
        }
        let Some(p) = s.retire_process() else { return };
        p.close_input();
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(async move {
                    tokio::time::sleep(RETIRE_KILL_AFTER).await;
                    p.kill();
                });
            }
            Err(_) => p.kill(),
        }
    }

    /// 띄우기·보내기 문이 막았다: 앞에 막은 까닭과 다르면 세션에도 같은 글의 `error`를 남긴다 (우편함을 다시 전할 때마다 되풀이하지 않게)
    fn block(s: &Session, code: i64, msg: String) -> RpcError {
        if s.note_launch_block(&msg) {
            s.emit(EventBody::error(msg.clone()));
        }
        rpc_err(code, msg)
    }

    /// 프로세스가 없으면 띄운다 (한 번 띄운 적이 있으면 이어가기로, fork할 차례면 fork로). `prompt_lock`을 쥔 채 부른다.
    /// 띄우기 전에 짝 상태와 문을 본다 ([`Self::launch_way`]: 다른 세션이 가진 대화, 기록이 없다, 다른 곳에서 열려 있다면 띄우지 않는다)
    fn ensure_process(&self, s: &Arc<Session>) -> Result<(), RpcError> {
        if !s.has_process() {
            let adapter = self.adapter(&s.agent)?;
            // 설정은 띄울 때마다 읽는다 (고치면 다음에 띄우는 프로세스부터). 읽지 못하면 기본값
            let cfg = config::load(&self.paths.config);
            // 설정 파일의 agent spec 기본값 (아직 정하지 않은 세션만 쓴다). 읽지 못했으면 없다
            let spec_default = cfg.as_ref().ok().map(|c| crate::spec::config_default(c, adapter.name()));
            let claude = cfg.map(|c| c.claude).unwrap_or_default();
            let scope = HistoryScope { pass_env: claude.pass_env.clone() };
            let way = self.launch_way(s, adapter.as_ref(), &scope)?;
            // 처음 띄우는 세션은 여기서 모드를 정한다 (설정 파일 → 처음 실행 답 → 없음). 읽지 못하면 띄우지 않는다:
            // 사용자가 적은 모드를 모른 채 다른 모드로 띄우지 않게. 정한 것은 띄운 뒤에야 세션에 남긴다 (못 띄우면 다음에 다시 정한다)
            // sub는 부모가 정한 모드를 따른다. 부모도 아직 정하지 않았으면 같은 순서로 정하고, 띄운 뒤 부모에게도
            // 적는다: 그 사이 설정이 바뀌어도 부모가 다른 모드로 뜨지 않게
            let parent_decided = if s.permission_undecided() { self.parent_mode(s) } else { None };
            let share_with_parent = parent_decided.is_none() && s.permission_undecided() && s.parent_id().is_some();
            let decided = if let Some(m) = parent_decided {
                m
            } else if s.permission_undecided() {
                self.default_permission_mode(adapter.as_ref()).map_err(|e| {
                    let msg = t!("hub.mode_undecided", error = e.message).into_owned();
                    s.emit(EventBody::error(msg.clone()));
                    rpc_err(e.code, msg)
                })?
            } else {
                None
            };
            // 이어가기면 그 대화에서 사용자가 마지막으로 고른 모드를 잇는다 (출처 `agent`). 처음 띄우는 대화는 정한 모드로. 띄우는 인자가
            // 받지 않는 이름이면(CLI가 모르는 새 모드를 알렸다) 정한 모드로: 그 모드로는 띄우지 못하고, 못 뜬 프로세스는 모드를 다시 알리지 않는다.
            // 같은 대화를 이어 띄울 때는 닫은 사이 porchr 밖(터미널)에서 바꾼 모드가 기록에 있으면 그것을 넘기고 (porchr가 알던 모드는 낡았다:
            // 정한 모드가 있어도 없어도), 없으면 세션 안에서 바꾼 모드를 넘긴다 (Claude Code `-p`는 기록에서 plan만 잇는다: 정한 모드가 없는
            // 세션도). 밖에서 고른 bypass와 띄우는 인자가 받지 않는 모드는 밖에서 바꾼 것으로 보지 않는다 (bypass는 사용자가 porchr에서 정했을
            // 때만 넘긴다). fork는 앞 대화의 모드를 CLI가 잇는지 보지 않았고, 만들 때 찍어 둔 모드가 그 뒤 앞 세션에서 바뀌었을 수 있어 넘기지
            // 않는다. porchr가 띄운 CLI가 모드를 알린 적이 없으면 기록을 읽지 않는다
            let bypass = adapter.setup_choices().into_iter().find(|c| c.choice == "bypass").map(|c| c.mode);
            let launchable = |m: &str| adapter.permission_modes().contains(&adapter.launch_permission_mode(m).as_str());
            let canonical = |m: &str| adapter.canonical_permission_mode(m);
            let mut from_outside = false;
            let changed = match (&decided, s.permission_mode().0, &way) {
                (None, chosen, pair::Launch::Resume(c)) if s.agent_permission_mode().is_some() => {
                    let mut recorded = adapter.record_permission_mode(&scope, c, &s.cwd, s.record_seen());
                    if let Some(r) = recorded.as_mut() {
                        r.outside = r.outside.take().filter(|m| Some(m) != bypass.as_ref() && launchable(m));
                    }
                    if chosen.is_some() {
                        s.decided_resume_mode(recorded.as_ref(), canonical)
                    } else {
                        from_outside = recorded.as_ref().is_some_and(|r| r.outside.is_some());
                        s.undecided_resume_mode(recorded.as_ref(), |m| adapter.resume_keeps_permission_mode(m))
                    }
                }
                (None, None, _) => None,
                _ => s.changed_permission_mode(canonical),
            }
            .map(|m| adapter.launch_permission_mode(&m))
            .filter(|m| adapter.permission_modes().contains(&m.as_str()));
            let (permission_mode, permission_origin) = match (&decided, &changed) {
                (Some(m), _) => (Some(m.mode.clone()), Some(m.origin)),
                (None, Some(m)) => (Some(m.clone()), Some(porchr_proto::ValueOrigin::Agent)),
                (None, None) => s.permission_mode(),
            };
            // 바꾼 모드로 띄우면 정한 모드를 어댑터에 같이 준다 (bypass로 정한 세션은 bypass를 다시 고를 수 있게)
            let chosen_permission_mode = match (&decided, &changed, s.permission_mode()) {
                (None, Some(_), (Some(m), origin)) => Some((m, origin)),
                _ => None,
            };
            // agent spec (모델·effort): 정했으면 세션 값, 아직이면 세션에서 고른 값과 설정 파일 값 (띄운 뒤에야 세션에 남긴다)
            let (spec_fields, spec_record) = self.launch_spec(s, adapter.as_ref(), spec_default.as_ref())?;
            let launch_id = uuid::Uuid::new_v4().to_string();
            let (agent_session_id, resume, fork_from) = match way {
                pair::Launch::New(c) => (c, false, None),
                pair::Launch::Resume(c) => (c, true, None),
                pair::Launch::Fork { from, to } => (to, true, Some(from)),
            };
            // 이 프로세스가 아는 기록의 길이: 띄우기 바로 전 (그 뒤로 바깥에서 더한 턴을 보낼 때 본다). 새 대화는
            // 이 프로세스가 처음부터 쓴다 (기록 자리가 아직 없어도). fork한 대화는 첫 글 때 앞 대화의 줄을 그 entrypoint째 베껴 만들어서
            // 첫 턴 끝에 그때의 길이로 적는다 (그때까지는 보지 않는다)
            let record_mark = match (resume, &fork_from) {
                (false, _) => Some(0),
                (true, None) => adapter.record_len(&scope, &agent_session_id, &s.cwd),
                (true, Some(_)) => None,
            };
            let spec = SpawnSpec {
                session_id: s.id.clone(),
                agent_session_id,
                launch_id: launch_id.clone(),
                cwd: s.cwd.clone(),
                resume,
                fork_from,
                permission_mode,
                permission_origin,
                model: spec_fields.model.clone(),
                effort: spec_fields.effort.clone(),
                chosen_permission_mode,
                prompt_suggestions: claude.prompt_suggestions(),
                mcp: self.mcp_spec(s, &launch_id),
                pass_env: claude.pass_env,
            };
            s.begin_run(adapter.name(), adapter.version(), &launch_id, None);
            s.begin_process_mode(spec.permission_mode.clone());
            s.begin_process_names(spec.resume);
            // 어댑터는 세션이 아니라 이 프로세스의 중계에 넘긴다: `/clear`로 새 세션에 넘어갈 수 있다
            let sink = Arc::new(crate::route::ProcessSink::new(self.me.clone(), launch_id.clone(), s.clone()));
            self.routes.lock().unwrap().insert(launch_id.clone(), Arc::downgrade(&sink));
            let p = adapter.spawn(spec, sink).map_err(|e| {
                self.forget_route(&launch_id);
                // 실행 파일을 찾지 못했다·실행 권한이 없다: 모델 창 안내와 같은 글, 에이전트 상태는 찾지 못함. 세션 폴더가 없거나 들어갈 수
                // 없어도 같은 오류(NotFound·PermissionDenied: 자식의 chdir)가 나니 그때는 가르지 않는다
                let msg = if crate::adapter::is_not_found(&e) && s.cwd.is_dir() && enterable(&s.cwd) {
                    self.statuses.not_found(adapter.name());
                    not_found_text(adapter.as_ref(), porchr_client::lang::current())
                } else {
                    spawn_failed_text(&e, self.idle_processes(), porchr_client::lang::current())
                };
                s.emit(EventBody::error(msg.clone()));
                rpc_err(code::INTERNAL, msg)
            })?;
            self.statuses.found(adapter.name());
            let shared = decided.clone().filter(|_| share_with_parent);
            if let Err(e) = s.set_process(p, decided, spec_record.then_some(&spec_fields)) {
                plog!("{}", t!("session.meta_save_failed", id = s.id, error = format!("{e:#}")));
            }
            s.set_record_mark(record_mark);
            // porchr가 본 기록의 길이 (이어 띄울 때 그 뒤의 밖 모드 줄만 본다). 정한 모드가 없는 세션을 밖에서 바꾼 모드로 띄웠으면 그 뒤로는
            // 세션 안에서 바꾼 모드처럼 (정한 모드가 있는 세션은 CLI가 알린 그 모드가 정한 모드와 달라서 그대로 잇는다)
            s.note_record_seen(record_mark);
            if from_outside {
                s.note_permission_changed();
            }
            // 프로세스가 없을 때 바꾼 이름을 알린다 (이어가기면 CLI가 이어 온 이름을 본 뒤)
            self.tell_cli_name_after_launch(s);
            if let Some(m) = shared {
                if let Some(parent) = s.parent_id().and_then(|p| self.sessions.lock().unwrap().get(&p).cloned()) {
                    parent.decide_mode_if_undecided(&m);
                }
            }
            // 이 세션(이나 sub가 먼저 떠서 그 부모)이 모드를 정했다: 아직 정하지 않은 sub가 띄울 때 따를 모드
            self.refresh_sub_launch_modes();
        }
        Ok(())
    }

    /// 띄울 때 넘길 agent spec과 그것을 세션에 남길지: 정했으면 세션 값, 아직이면 세션에서 고른 값과 설정 파일 값 `defaults`(띄운 뒤 세션에
    /// 남긴다). 설정 파일을 읽지 못했으면(`defaults`가 없다) 다른 설정처럼 기본값으로 띄우되 남기지 않는다 (고친 뒤 다음에 띄울 때 설정 파일
    /// 값으로). 받을 수 없는 값이면 띄우지 않는다 (`BAD_SPEC`, 설정 파일의 모르는 effort 등): 세션에도 같은 글의 `error`
    fn launch_spec(&self, s: &Session, adapter: &dyn AgentAdapter, defaults: Option<&crate::spec::SpecDefault>) -> Result<(crate::spec::SpecFields, bool), RpcError> {
        let (f, record) = match (s.spec_decided(), defaults) {
            (true, _) => (s.spec_fields(), false),
            (false, Some(d)) => (s.launch_spec(d), true),
            (false, None) => {
                plog!("{}", t!("hub.spec_config_unreadable", id = s.id));
                (s.spec_fields(), false)
            }
        };
        Self::check_spec(adapter, f.model(), f.effort(), porchr_client::lang::current()).map_err(|e| {
            let msg = t!("hub.spec_launch_refused", error = e.message).into_owned();
            s.emit(EventBody::error(msg.clone()));
            rpc_err(e.code, msg)
        })?;
        Ok((f, record))
    }

    /// 받을 수 있는 spec 값인가: 빈 값이 아니고, effort는 그 에이전트가 받는 단계 ([`AgentAdapter::effort_levels`]). 모델 이름은 그 CLI가
    /// 정한다 (목록 밖의 실제 id도 받는다): 거절하면 그 글 그대로 보인다
    pub(crate) fn check_spec(adapter: &dyn AgentAdapter, model: Option<&str>, effort: Option<&str>, lang: porchr_proto::Lang) -> Result<(), RpcError> {
        let loc = lang.code();
        for (field, v) in [("model", model), ("effort", effort)] {
            if v.is_some_and(|v| v.trim().is_empty()) {
                return Err(rpc_err(code::BAD_SPEC, t!("hub.spec_empty", locale = loc, field = field)));
            }
        }
        if let Some(e) = effort {
            let levels = adapter.effort_levels();
            if !levels.contains(&e) {
                return Err(rpc_err(code::BAD_SPEC, t!("hub.spec_bad_effort", locale = loc, effort = e, agent = adapter.name(), levels = levels.join(", "))));
            }
        }
        Ok(())
    }

    /// 그 모델이 받는 effort인가: 모델 목록(에이전트가 알린 것, 기억한 것)에 그 모델의 단계가 있으면 그 단계로 (Claude는 모르는 단계도
    /// 성공으로 답하고 조용히 버린다). 모델을 모르거나 목록이 단계를 알리지 않으면 [`Self::check_spec`]의 어댑터 단계만
    pub(crate) fn check_effort_for_model(&self, agent: &str, model: Option<&str>, effort: Option<&str>, lang: porchr_proto::Lang) -> Result<(), RpcError> {
        let (Some(model), Some(effort)) = (model, effort) else { return Ok(()) };
        let models = self.models.get(agent).unwrap_or_default();
        match crate::spec::model_effort_levels(model, &models) {
            Some(levels) if !levels.iter().any(|l| l == effort) => {
                Err(rpc_err(code::BAD_SPEC, t!("hub.spec_effort_not_for_model", locale = lang.code(), model = model, effort = effort, levels = levels.join(", "))))
            }
            _ => Ok(()),
        }
    }

    /// 떠 있는 쉬는 에이전트 프로세스 수 (턴이 돌지 않는 세션의 것, 지우는 중인 세션은 빼고)
    fn idle_processes(&self) -> usize {
        self.live_sessions().iter().filter(|s| s.has_process() && !s.state().in_turn()).count()
    }

    /// 띄우는 길 ([`crate::domain`]): 짝 상태 표가 새로·이어 가기·fork를 정하고(fork할 차례인데 fork한 대화의 기록이 이미 있으면
    /// 그 대화를 잇는다), 이어 가기면 "하나에만"(다른 세션이 가진 대화 → `AGENT_SESSION_TAKEN`)과 문(기록이 없다 → `AGENT_SESSION_MISSING`,
    /// porchr 밖에서 열려 있다 → `AGENT_SESSION_OPEN`), fork면 fork할 대화의 기록을 본다. 모르면 띄운다. 막으면 세션에도 같은 글의 `error`
    fn launch_way(&self, s: &Arc<Session>, adapter: &dyn AgentAdapter, scope: &HistoryScope) -> Result<pair::Launch, RpcError> {
        let now = self.settle_fork(s, adapter, scope, s.launch_pair());
        let (_, step) = pair::step(&now, pair::Event::Launch);
        let way = match step {
            pair::Step::Launch(way) => way,
            // 띄우기에는 늘 띄우는 길이 온다 (표)
            _ => pair::Launch::New(s.id.clone()),
        };
        let blocked = |code: i64, msg: String| Err(Self::block(s, code, msg));
        let record = |c: &str| match adapter.history_presence(scope, c, &s.cwd) {
            Presence::Present => gate::Record::Present,
            Presence::Absent => gate::Record::Absent,
            Presence::Unknown => gate::Record::Unknown,
        };
        match &way {
            pair::Launch::New(_) => {}
            pair::Launch::Resume(c) => {
                let held = self.holdings();
                match claim::launch(&holders(&held), &s.id, c) {
                    claim::Launch::Mine => {}
                    claim::Launch::Taken(owner) => return blocked(code::AGENT_SESSION_TAKEN, t!("hub.agent_session_taken", id = c, owner = owner).into_owned()),
                    claim::Launch::Busy(writer) => return blocked(code::AGENT_SESSION_TAKEN, t!("hub.agent_session_in_use", id = c, session = writer).into_owned()),
                }
                let open = match adapter.open_sessions(scope, Some(c)) {
                    None => gate::Elsewhere::Unknown,
                    Some(mut by) => by.remove(c).map_or(gate::Elsewhere::Closed, gate::Elsewhere::Open),
                };
                match gate::resume(record(c), open) {
                    gate::Gate::Launch => {}
                    gate::Gate::Missing => return blocked(code::AGENT_SESSION_MISSING, t!("hub.agent_session_missing", id = c).into_owned()),
                    gate::Gate::Open(at) => return blocked(code::AGENT_SESSION_OPEN, open_text(c, &at)),
                }
            }
            pair::Launch::Fork { from, .. } => {
                if gate::fork::<()>(record(from)) == gate::Gate::Missing {
                    return blocked(code::AGENT_SESSION_MISSING, t!("hub.fork_source_missing", id = from).into_owned());
                }
            }
        }
        Ok(way)
    }

    /// fork할 차례인데 fork한 대화의 기록이 이미 있으면(첫 턴 도중에 끝났다) 그 대화가 생긴 것으로 적는다 (띄우기 전, 그 세션을 fork하기 전).
    /// 고친 짝 상태
    pub(crate) fn settle_fork(&self, s: &Session, adapter: &dyn AgentAdapter, scope: &HistoryScope, now: pair::Pair) -> pair::Pair {
        let pair::Pair::Fork { to, .. } = &now else { return now };
        if adapter.history_presence(scope, to, &s.cwd) != Presence::Present {
            return now;
        }
        let (next, _) = pair::step(&now, pair::Event::ForkTargetRecorded);
        plog!("{}", t!("hub.fork_took_at_launch", id = s.id));
        s.set_pair(&next);
        next
    }

    /// "하나에만"을 볼 스냅숏: 목록의 세션(지우는 중인 세션은 가진 세션이 아니라 지우는 중으로: 다 지울 때까지 그 대화를 놓지 않는다, porchr#25)과,
    /// 목록에 없지만 porchr가 띄운 프로세스가 아직 붙은 세션(그 claude가 아직 그 대화에 쓴다). 휴지통의 세션은 없다.
    /// 가진 대화는 옛 섞인 세션이면 원본의 마지막 대화
    pub(crate) fn holdings(&self) -> Vec<Held> {
        let live: Vec<Arc<Session>> = self.routes.lock().unwrap().values().filter_map(Weak::upgrade).map(|r| r.target()).collect();
        let listed: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        let is_live = |s: &Arc<Session>| live.iter().any(|l| Arc::ptr_eq(l, s));
        let held = |s: &Arc<Session>, listed: bool| Held {
            session_id: s.id.clone(),
            created_ts: s.created_ts,
            conversation: s.held_pair().conversation().to_string(),
            listed: listed && !s.deleting(),
            deleting: listed && s.deleting(),
            live: is_live(s),
        };
        let mut out: Vec<Held> = listed.iter().map(|s| held(s, true)).collect();
        for s in &live {
            if !listed.iter().any(|l| Arc::ptr_eq(l, s)) && !out.iter().any(|h| !h.listed && h.session_id == s.id) {
                out.push(held(s, false));
            }
        }
        out
    }

    /// 같은 에이전트 대화를 가리키는 세션들을 코어 기록에 (코어가 뜰 때, 나중에 만든 세션이 가지고 나머지는 띄우지 않는다).
    /// 남긴 줄
    fn log_overlaps(&self) -> Vec<String> {
        let held = self.holdings();
        let lines: Vec<String> = claim::overlaps(&holders(&held))
            .into_iter()
            .map(|o| t!("hub.pair_overlap", conversation = o.conversation, owner = o.owner, others = o.others.join(", ")).into_owned())
            .collect();
        for l in &lines {
            plog!("{l}");
        }
        lines
    }

    /// sub를 처음 띄울 때: 부모가 정한 권한 모드 (부모가 없거나 아직 정하지 않았으면 None).
    /// 안쪽 None = 부모는 모드 없이 떴다 (CLI 자기 설정): sub도 넘기지 않는다
    fn parent_mode(&self, s: &Session) -> Option<Option<porchr_proto::EffectiveMode>> {
        let parent = s.parent_id().and_then(|p| self.sessions.lock().unwrap().get(&p).cloned())?;
        if parent.permission_undecided() {
            return None;
        }
        let adapter = self.adapter(&s.agent).ok()?;
        let (mode, origin) = Self::mode_for_sub(adapter.as_ref(), &parent);
        Some(mode.map(|mode| porchr_proto::EffectiveMode { mode, origin: origin.unwrap_or(porchr_proto::ValueOrigin::Session) }))
    }

    /// 아직 모드를 정하지 않은 sub가 띄울 때 따를 부모의 모드를 그 sub에 적는다 ([`Self::parent_mode`]: `SessionInfo.launchPermissionMode`).
    /// 바뀌었나
    fn note_parent_launch_mode(&self, s: &Session) -> bool {
        if s.parent_id().is_none() || !s.permission_undecided() {
            return false;
        }
        s.set_parent_launch_mode(self.parent_mode(s))
    }

    /// 아직 모드를 정하지 않은 sub마다 [`Self::note_parent_launch_mode`], 바뀐 sub는 목록에 알린다. 부모가 모드를 정하거나(처음 띄웠다,
    /// 첫 질문을 보냈다) 세션 안에서 바꾸면(CLI가 알린 모드, 프로세스가 끝났다) sub가 띄울 때의 모드도 바뀐다: 띄운 뒤에 부르고, 보드 감시가
    /// 1초마다 부른다
    pub(crate) fn refresh_sub_launch_modes(&self) {
        for s in self.live_sessions() {
            if self.note_parent_launch_mode(&s) {
                s.changed();
            }
        }
    }

    /// sub가 이어받을 부모의 모드: 부모가 지금 도는(떠 있지 않으면 이어가면 뜰) 모드. 부모가 세션 안에서
    /// 바꿨으면 그 모드 (출처 `agent`, [`Session::current_changed_permission_mode`]: 부모 claude가 떠 있으면 질문 전이어도 CLI가 알린 지금
    /// 모드), 다만 sub가 이어받지 않는 모드(Claude 계획 모드)이거나 띄우는 인자가 받지 않는 이름이면 부모에게 정한 모드. 바꾼 적이 없으면
    /// 정한 모드와 그 출처
    fn mode_for_sub(adapter: &dyn AgentAdapter, parent: &Session) -> (Option<String>, Option<porchr_proto::ValueOrigin>) {
        let changed = parent
            .current_changed_permission_mode(|m| adapter.canonical_permission_mode(m))
            .filter(|m| adapter.sub_inherits_permission_mode(m))
            .map(|m| adapter.launch_permission_mode(&m))
            .filter(|m| adapter.permission_modes().contains(&m.as_str()));
        match changed {
            Some(m) => (Some(m), Some(porchr_proto::ValueOrigin::Agent)),
            None => parent.permission_mode(),
        }
    }

    /// 프로세스가 끝났다: 그 실행의 중계를 잊는다
    pub(crate) fn forget_route(&self, launch_id: &str) {
        self.routes.lock().unwrap().remove(launch_id);
        self.launch_gates.lock().unwrap().remove(launch_id);
    }

    /// 보드 요청이 갈 세션. porchr MCP 서버가 준 실행 id가 있으면 그 프로세스가 지금 붙은 세션, 아니면 `key`
    /// 그 프로세스가 지금 붙은 세션이 지워졌으면 없는 세션, 지우는 중이면 `SESSION_DELETING`이다: 띄울 때의 세션(`key`)으로 보내지 않는다
    /// (지운 세션의 claude가 아직 쓰고 있어도). 지우는 세션의 에이전트는 보내기·sub 띄우기·흐름 넘기기·보드 쓰기를 하지 못한다 (porchr#25)
    pub fn board_target(&self, key: &str, launch_id: Option<&str>, lang: porchr_proto::Lang) -> Result<Arc<Session>, RpcError> {
        if let Some(target) = launch_id.and_then(|l| self.routes.lock().unwrap().get(l).and_then(Weak::upgrade)).map(|r| r.target()) {
            if !self.sessions.lock().unwrap().get(&target.id).is_some_and(|s| Arc::ptr_eq(s, &target)) {
                return Err(rpc_err(code::SESSION_NOT_FOUND, t!("hub.session_not_found", locale = lang.code(), key = target.id)));
            }
            if target.deleting() {
                return Err(deleting_err(&target.id, lang));
            }
            return Ok(target);
        }
        self.resolve_in(key, lang)
    }

    /// 에이전트가 새 대화(`new_id`)를 열었다: 그 턴 끝에서 같은 폴더의 새 세션으로 가른다. `/clear` 턴은 통째로 앞 세션에
    /// 남았다. 새 세션의 id는 에이전트의 새 대화 id이고, 폴더·에이전트·권한 모드를 이어받고, 도는 프로세스가 넘어간다.
    /// 가를 수 없으면(이미 있는 id, 세션 id로 쓸 수 없는 글, 폴더를 못 만들었다) 앞 세션에 그 대화 id만 적는다 (다음에 띄우면 그것으로 이어간다).
    /// 그 턴에 바꾼 spec(턴 끝에 보낼 것)은 프로세스가 붙은 세션(가른 새 세션, 가르지 못했으면 앞 세션)에서 [`Self::spec_plan`]을
    /// 그 세션의 질문 잠금 안에서 정해 돌려준다 (`hold`면 잡아 둔다): 잠금을 놓은 뒤 온 질문이 앞 spec으로 턴을 열지 않게.
    /// 부르는 쪽(route)은 앞 세션의 질문 잠금을 쥐고 있다
    pub(crate) fn split(&self, sink: &crate::route::ProcessSink, old: &Arc<Session>, new_id: &str, trigger: Option<&str>, hold: bool) -> Option<Option<u64>> {
        let keep = |why: String| {
            plog!("{}", t!("hub.split_skipped", id = old.id, agent_id = new_id, why = why));
            old.set_agent_session_id(new_id);
            // 새 대화는 그 프로세스가 처음부터 쓴다 (기록 길이를 앞 대화의 것으로 두지 않는다)
            old.set_record_mark(Some(0));
            self.spec_plan(old, hold)
        };
        if !crate::board::is_session_id(new_id) {
            return keep(t!("hub.split_bad_id").into_owned());
        }
        let dir = self.paths.sessions_dir().join(new_id);
        if self.sessions.lock().unwrap().contains_key(new_id) || dir.exists() {
            return keep(t!("hub.split_exists").into_owned());
        }
        let (mode, origin) = old.permission_mode();
        let mut meta = SessionMeta {
            deleting: false,
            format: SESSION_FORMAT,
            session_id: new_id.to_string(),
            agent: old.agent.clone(),
            cwd: old.cwd.clone(),
            created_ts: now_ms(),
            started: true,
            permission_mode: mode,
            permission_origin: origin,
            // 프로세스는 그대로 넘어간다: 지금 모드도 같이 (바꾼 적이 있으면 그것도: 정한 모드가 없는 세션이 이어 띄울 때 그 모드를 넘기게)
            agent_permission_mode: old.agent_permission_mode(),
            agent_permission_changed: old.agent_permission_changed(),
            agent_record_seen: None,
            model: None,
            model_origin: None,
            effort: None,
            effort_origin: None,
            spec_decided: Some(false),
            turns: 0,
            turn_start_seq: 0,
            title: None,
            title_source: None,
            user_title: None,
            agent_title: None,
            title_asked: Some(false),
            order: None,
            agent_session_id: Some(new_id.to_string()),
            fork_agent_session: None,
            forked_from: None,
            // 새 대화다: 앞 세션이 이어받은 세션이어도 그 adoptedFrom은 잇지 않는다 (porchr#10)
            adopted_from: None,
            forked_to: vec![],
            origins_filled: true,
            tokens: None,
            tokens_seq: 0,
            tokens_filled: true,
            cleared_from: Some(old.id.clone()),
            cleared_to: vec![],
            // 앞 세션이 sub면 새 세션도 같은 main의 sub. 아래에서 그 main이 목록에 있는지 본다
            parent_session_id: old.parent_id(),
            // 에이전트가 띄운 sub면 끝 보고도 이어 간다 (부모 우편함으로)
            spawned_by: old.spawned_by(),
        };
        // 같은 프로세스가 이어 간다: 앞 세션의 agent spec을 물려받는다
        old.spec_fields().write(&mut meta);
        meta.spec_decided = Some(true);
        // 만들다 만 새 세션은 남기지 않는다 (다음 코어가 읽으면 같은 대화를 잇는 세션이 둘이 된다)
        let discard = |dir: &std::path::Path| {
            let _ = std::fs::remove_dir_all(dir);
            let _ = self.index.remove_session(new_id);
        };
        let new = match store::write_meta(&dir, &meta).and_then(|_| Session::open(meta, dir.clone(), &self.channels(), self.index.clone())) {
            Ok(s) => s,
            Err(e) => {
                discard(&dir);
                return keep(format!("{e:#}"));
            }
        };
        // 새 세션 맨 앞: 이어짐, 넘어온 프로세스의 실행 기록, 에이전트 상태(모델·권한 모드·effort·백그라운드 작업 …), 사용률, 명령 목록
        if let Ok(adapter) = self.adapter(&old.agent) {
            new.begin_run(adapter.name(), adapter.version(), &sink.launch_id, Some(&old.id));
        }
        let cleared = |from: Option<&str>, to: Option<&str>| {
            EventBody::SessionCleared(porchr_proto::SessionCleared { cleared_from: from.map(String::from), cleared_to: to.map(String::from), trigger: trigger.map(String::from) })
        };
        new.emit(cleared(Some(&old.id), None));
        let (agent_state, rate, launch) = old.agent_snapshot();
        if let Some(l) = launch {
            new.emit(EventBody::AgentLaunch(porchr_proto::AgentLaunch { cleared_from: Some(old.id.clone()), ..l }));
        }
        if !agent_state.is_empty() {
            new.emit(EventBody::SessionState(agent_state));
        }
        if let Some(r) = rate {
            new.emit(EventBody::RateLimit(r));
        }
        self.emit_remembered_lists(&new);
        // 프로세스와 그 턴에 바꾼 spec(턴 끝에 보낼 것)은 새 세션의 질문 잠금 안에서 넘긴다: 목록에 넣은 뒤 넘기기 전에 새 세션의 spec을
        // 바꾸면 프로세스가 없는 세션으로 보고 보내지 않게 되기 때문이다
        let _new_prompt = new.prompt_lock.lock().unwrap();
        // 앞 세션이 아직 목록에 있고 지우는 중이 아닐 때만 프로세스를 넘기고 새 세션을 목록에 넣는다 (한 잠금 안에서). 그사이 앞 세션을
        // 지웠거나 지우기를 받았으면 가르지 않는다: 프로세스는 앞 세션에 남아 지우기가 끝낸다
        let moved = {
            let mut sessions = self.sessions.lock().unwrap();
            if !live_in(&sessions, old) {
                None
            } else {
                // 목록에 먼저 넣는다: 앞 세션의 이어짐 이벤트를 본 UI가 바로 새 세션을 찾을 수 있게
                sessions.insert(new.id.clone(), new.clone());
                // 그 main을 그사이 지웠거나 지우는 중이면 새 세션은 main이다: 지우기는 sub를 이미 모았다
                let parent_gone = new.parent_id().is_some_and(|p| sessions.get(&p).is_none_or(|ps| ps.deleting()));
                Some((old.take_process(), parent_gone))
            }
        };
        let Some((process, parent_gone)) = moved else {
            new.mark_removed();
            discard(new.dir());
            return keep(t!("hub.split_old_gone").into_owned());
        };
        if parent_gone {
            new.set_parent(None);
        }
        // 턴 끝에 보낼 spec은 프로세스를 따라간다 (route가 가른 뒤 새 세션에 보낸다). 같은 프로세스가 알린 모델·effort도 넘긴다.
        // 앞 세션에는 남기지 않는다: 그 세션의 다음 프로세스는 spec으로 띄운다
        let pending = old.take_spec_pending();
        let spec = match process {
            Some(p) => {
                new.adopt_process(p);
                new.carry_reported_from(old);
                if let Some(pending) = pending {
                    new.add_spec_pending(pending);
                }
                self.spec_plan(&new, hold)
            }
            None => {
                new.set_state(SessionState::Exited);
                None
            }
        };
        drop(_new_prompt);
        sink.set_target(new.clone());
        let _ = self.changes_tx.send(SessionChange::Updated(Box::new(new.info())));
        old.note_cleared_to(&new.id);
        old.emit(cleared(None, Some(&new.id)));
        // 흐름의 단계면 새 세션이 그 단계를 잇는다
        self.flow_follow_clear(old, &new);
        // 첫 글이 `/clear`였으면 Claude는 앞 대화를 남기지 않았다 (이어가면 "No conversation found", 실제 claude 2.1.322):
        // 다음에 띄울 때 이어가지 않고 그 id로 새로 연다
        if old.forget_unsaved_conversation() {
            old.set_state(SessionState::Idle);
        } else {
            old.set_state(SessionState::Exited);
        }
        plog!("{}", t!("hub.split", old = old.id, new = new.id, trigger = trigger.unwrap_or("-")));
        spec
    }

    /// 권한 요청에 답한다. 여러 클라이언트가 붙어 있으면 먼저 답한 쪽이 이긴다
    pub fn respond_permission(&self, s: &Arc<Session>, p: PermissionRespondParams, by: &Author) -> Result<String, RpcError> {
        let pending = s.take_pending(p.request_id.as_deref(), Want::Permission).map_err(|ids| match (&p.request_id, ids.len()) {
            (Some(rid), _) => rpc_err(code::PERMISSION_NOT_FOUND, t!("hub.permission_not_pending", id = rid)),
            (None, 0) => rpc_err(code::PERMISSION_NOT_FOUND, t!("hub.no_permission_pending")),
            (None, _) => rpc_err(code::PERMISSION_NOT_FOUND, t!("hub.many_pending", ids = ids.join(", "))),
        })?;
        // 잡아 둔 우편함 글은 코어가 답한다 (에이전트 프로세스가 없어도 된다)
        if crate::inbox::hold_letter(&pending.request_id).is_some() {
            return self.answer_hold(s, pending, p);
        }
        // 흐름 넘기기의 사용자의 문도 코어가 답한다
        if crate::flow::gate_handoff(&pending.request_id).is_some() {
            return self.answer_flow_gate(s, pending, p);
        }
        if !s.has_process() {
            s.put_back_pending(pending);
            return Err(rpc_err(code::NO_PROCESS, t!("hub.no_process")));
        }
        let options = pending.permission().map(|x| x.options.clone()).unwrap_or_default();
        let option = match choose_option(&options, p.option_id.as_deref(), p.decision) {
            Ok(o) => o,
            Err(e) => {
                s.put_back_pending(pending);
                return Err(e);
            }
        };
        let answer = Answer { option: option.clone(), message: p.message.clone() };
        let sent_message = match s.with_process(|proc| proc.respond_permission(&pending, &answer, by)) {
            Some(Ok(sent)) => sent,
            Some(Err(e)) => {
                s.put_back_pending(pending);
                return Err(rpc_err(code::INTERNAL, format!("{e:#}")));
            }
            None => return Err(rpc_err(code::NO_PROCESS, t!("hub.no_process"))),
        };
        let request_id = pending.request_id.clone();
        s.emit(EventBody::PermissionResolved(PermissionResolved {
            request_id: request_id.clone(),
            decision: if option.kind.is_allow() { Decision::Allow } else { Decision::Deny },
            option_id: Some(option.option_id),
            by: p.by.unwrap_or_else(|| "client".into()),
            message: p.message,
            sent_message,
        }));
        s.resume_if_no_pending();
        Ok(request_id)
    }

    /// 에이전트의 질문에 답한다. 여러 클라이언트가 붙어 있으면 먼저 답한 쪽이 이긴다
    pub fn respond_elicitation(&self, s: &Arc<Session>, p: ElicitationRespondParams, by: &Author) -> Result<String, RpcError> {
        if !s.has_process() {
            return Err(rpc_err(code::NO_PROCESS, t!("hub.no_process")));
        }
        if !matches!(p.action, ElicitationAction::Accept | ElicitationAction::Decline) {
            return Err(rpc_err(code::INVALID_PARAMS, t!("hub.bad_action")));
        }
        let pending = s.take_pending(p.request_id.as_deref(), Want::Elicitation).map_err(|ids| match (&p.request_id, ids.len()) {
            (Some(rid), _) => rpc_err(code::ELICITATION_NOT_FOUND, t!("hub.question_not_pending", id = rid)),
            (None, 0) => rpc_err(code::ELICITATION_NOT_FOUND, t!("hub.no_question_pending")),
            (None, _) => rpc_err(code::ELICITATION_NOT_FOUND, t!("hub.many_questions", ids = ids.join(", "))),
        })?;
        let content = p.content.clone().unwrap_or_default();
        if p.action == ElicitationAction::Accept {
            let schema = &pending.elicitation().expect("질문이다").requested_schema;
            if let Err(e) = check_answers(schema, &content) {
                s.put_back_pending(pending);
                return Err(e);
            }
        }
        let answer = ElicitationAnswer { action: p.action, content: content.clone() };
        let sent_message = match s.with_process(|proc| proc.respond_elicitation(&pending, &answer, by)) {
            Some(Ok(sent)) => sent,
            Some(Err(e)) => {
                s.put_back_pending(pending);
                return Err(rpc_err(code::INTERNAL, format!("{e:#}")));
            }
            None => return Err(rpc_err(code::NO_PROCESS, t!("hub.no_process"))),
        };
        let request_id = pending.request_id.clone();
        s.emit(EventBody::ElicitationResolved(ElicitationResolved {
            request_id: request_id.clone(),
            action: p.action,
            content: (p.action == ElicitationAction::Accept).then_some(content),
            by: p.by.unwrap_or_else(|| "client".into()),
            message: None,
            sent_message,
        }));
        s.resume_if_no_pending();
        Ok(request_id)
    }

    /// 지금 턴을 멈춘다. 기다리던 권한 요청은 에이전트가 거두거나 턴이 끝날 때 닫힌다
    /// 지금 턴을 멈춘다. `allow_rewind`: 멈춘 사용자의 입력창이 비었다 (`session.cancel`의 `allowRewind`): 그 턴이 생각만 했으면 에이전트의
    /// 대화를 그 글 앞으로 되감는다 (porchr#27, [`rewind`])
    pub fn cancel(&self, s: &Arc<Session>, allow_rewind: bool, by: &Author) -> Result<(), RpcError> {
        // 되감기·바꾼 spec의 답을 기다리는 중: 그 턴은 이미 끝났다 (멈출 것이 없다. 쉬는 claude에 멈추기를 보내면 다음 턴이 멈춘 것으로 끝난다)
        if s.turn_end_held() {
            return Ok(());
        }
        // 한도가 풀리길 기다리는 중이면 그 기다리기를 취소한다. 턴 밖이면 질문 잠금 안에서 본다: 이어 가는 턴을 여는 중이면
        // 그 턴이 열린 뒤 멈춘다
        let idle = {
            let _one = s.prompt_lock.lock().unwrap();
            !s.state().in_turn()
        };
        let stopped_wait = self.auto_continue_stop(s, porchr_proto::AutoContinueStop::Cancelled);
        if idle && stopped_wait {
            return Ok(());
        }
        if !s.state().in_turn() {
            return Err(rpc_err(code::NOT_IN_TURN, t!("hub.not_in_turn", state = s.state().name())));
        }
        // 멈추기를 보내기 전에 적는다 (턴 끝이 먼저 읽힐 수 있다). 사용자가 멈췄을 때만: porchr가 멈추는 것(세션 지우기)은 되감지 않는다
        s.note_cancel((allow_rewind && by.by == porchr_proto::store::InputBy::User).then(|| by.clone()));
        match s.with_process(|p| p.interrupt(by)) {
            Some(r) => r.map_err(|e| rpc_err(code::INTERNAL, format!("{e:#}"))),
            None => Err(rpc_err(code::NO_PROCESS, t!("hub.no_process"))),
        }
    }

    /// 에이전트 프로세스를 끝낸다. 표준 입력을 닫고 기다렸다가, 안 끝나면 강제로 끝낸다
    pub async fn close(&self, s: &Arc<Session>) {
        // 사용자가 프로세스를 닫았다: 한도가 풀려도 다시 띄워 이어 가지 않는다. 코어를 끄는 중이면 그대로 둔다:
        // 다음 코어가 세션을 읽을 때 "코어가 다시 떴다"로 남긴다
        if !self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            self.auto_continue_stop(s, porchr_proto::AutoContinueStop::Cancelled);
        }
        // 그 프로세스가 끝날 때까지 우편함 글을 전하지 않고, 끝나도 다시 띄우지 않는다 (끝나면 표시를 지운다)
        s.closing.store(true, std::sync::atomic::Ordering::SeqCst);
        if s.with_process(|p| p.close_input()).is_none() {
            s.closing.store(false, std::sync::atomic::Ordering::SeqCst);
            return;
        }
        if wait_no_process(s, 100).await {
            return;
        }
        s.with_process(|p| p.kill());
        wait_no_process(s, 40).await;
    }

    /// 세션을 지운다 (porchr#25): 지우는 중으로 표시하고(`session.json`에 적고 목록에 알린다) 바로 돌아간다. 턴 멈추기·에이전트 프로세스 닫기·
    /// 휴지통으로 옮기기·색인에서 빼기는 뒤 작업이 한다: 다 지우면 `sessions.removed`(옮긴 곳), 못 지우면 표시를 풀고 `sessions.delete_failed`.
    /// Claude Code 자신의 기록(`~/.claude/projects`)은 건드리지 않는다.
    /// main이면 그 sub를 `children`대로: 같이 지운다(sub도 지우는 중, 뒤 작업이 sub 먼저) / main만 지우고 sub는 받을 때
    /// 바로 부모를 지워 main으로 올린다. 같이 지우다 sub 하나를 옮기지 못하면 거기서 멈추고 main과 남은 sub의 표시를 푼다 (남은 sub는 그 main
    /// 아래 그대로). 이미 지우는 중이면 `SESSION_DELETING`
    pub fn delete(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<Deleted, RpcError> {
        let (accepted, job) = self.accept_delete(s, children)?;
        // 허브가 없어지는 중이면(코어를 끈다) 띄우지 않는다: 지우는 중 표시가 남아 다음 코어가 마저 지운다
        if let Some(hub) = self.me.upgrade() {
            tokio::spawn(async move {
                let _ = hub.run_delete(job).await;
            });
        }
        Ok(accepted)
    }

    /// [`Self::delete`]를 하고 다 지울 때까지 기다린다 (띄우다 만 sub를 지울 때·시험). 결과는 옮긴 곳, 못 지웠으면 그 까닭 (그때 표시는 풀었다)
    pub(crate) async fn delete_and_wait(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<Deleted, RpcError> {
        let (accepted, job) = self.accept_delete(s, children)?;
        let done = self.run_delete(job).await?;
        Ok(Deleted { promoted: accepted.promoted, ..done })
    }

    /// 지우기를 받는다: 표시하고([`Self::mark_deleting`]), 옮길 곳을 정하고, 표시를 적고 알리고, main만 지우면 sub를 main으로 올린다
    fn accept_delete(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<(Deleted, DeleteJob), RpcError> {
        use porchr_proto::rpc::DeleteChildren;
        let subs = self.mark_deleting(s, children)?;
        let dest = self.trash_dest(&s.id);
        let job_subs: Vec<(Arc<Session>, PathBuf)> = match children {
            DeleteChildren::With => subs.iter().map(|c| (c.clone(), self.trash_dest(&c.id))).collect(),
            DeleteChildren::Orphan => vec![],
        };
        // 적지 못해도 지운다 (그 까닭은 기록에): 그때 다 지우기 전에 코어가 꺼지면 다음 코어가 보통 세션으로 연다
        for c in std::iter::once(s).chain(job_subs.iter().map(|(c, _)| c)) {
            if let Err(e) = c.save_deleting() {
                plog!("{}", t!("hub.deleting_save_failed", id = c.id, error = format!("{e:#}")));
            }
        }
        let mut promoted = vec![];
        if children == DeleteChildren::Orphan {
            for c in subs {
                c.set_parent(None);
                plog!("{}", t!("hub.promoted", id = c.id, parent = s.id));
                promoted.push(c.id.clone());
            }
        }
        plog!("{}", t!("hub.delete_started", id = s.id, path = dest.display()));
        let accepted = Deleted { trash: dest.clone(), deleted_subs: job_subs.iter().map(|(c, d)| (c.id.clone(), d.clone())).collect(), promoted };
        Ok((accepted, DeleteJob { main: s.clone(), dest, subs: job_subs }))
    }

    /// 지우기의 첫걸음 (세션 목록 잠금 하나 안에서): main을 지우는 중으로 표시하고 그 sub를 모은다 (만든 차례). 같이 지우면 sub도 표시한다:
    /// 차례를 기다리는 sub가 그사이 `/clear`로 갈려 새 main이 남거나 새 질문을 받지 않게. 그 뒤로는 이 세션 아래에 sub가 생기지
    /// 않는다 (`create_in`·`split`이 같은 잠금 안에서 부모가 지우는 중인지 본다). 이미 따로 지우는 중인 sub는 그 지우기에 맡긴다 (그 지우기가
    /// 실패해 표시가 풀렸는데 부모가 없어졌으면 main으로 올린다)
    fn mark_deleting(&self, s: &Arc<Session>, children: porchr_proto::rpc::DeleteChildren) -> Result<Vec<Arc<Session>>, RpcError> {
        let sessions = self.sessions.lock().unwrap();
        if !sessions.get(&s.id).is_some_and(|x| Arc::ptr_eq(x, s)) {
            return Err(rpc_err(code::SESSION_NOT_FOUND, t!("hub.already_deleted", id = s.id)));
        }
        if s.deleting() {
            return Err(deleting_err(&s.id, porchr_client::lang::current()));
        }
        let mut subs: Vec<Arc<Session>> = sessions.values().filter(|c| c.parent_id().as_deref() == Some(s.id.as_str()) && !c.deleting()).cloned().collect();
        subs.sort_by_key(|c| c.created_ts);
        s.set_deleting(true);
        if children == porchr_proto::rpc::DeleteChildren::With {
            for c in &subs {
                c.set_deleting(true);
            }
        }
        Ok(subs)
    }

    /// 세션 폴더를 옮길 곳: 휴지통의 `<id>`, 이미 있으면 `<id>-<밀리초>`
    fn trash_dest(&self, id: &str) -> PathBuf {
        let trash = self.paths.trash_dir();
        let dest = trash.join(id);
        if dest.exists() {
            return trash.join(format!("{id}-{}", now_ms()));
        }
        dest
    }

    /// 뒤 작업: sub 먼저 (에이전트 닫기는 같이 기다리고, 옮기기는 만든 차례로 하다 하나를 못 옮기면 멈춘다), 그다음 main.
    /// 멈추면 남은 sub와 main도 표시를 풀고 `sessions.delete_failed`
    async fn run_delete(&self, job: DeleteJob) -> Result<Deleted, RpcError> {
        let DeleteJob { main, dest, subs } = job;
        let all: Vec<Arc<Session>> = subs.iter().map(|(c, _)| c.clone()).collect();
        self.stop_all_for_delete(&all).await;
        let mut deleted_subs = vec![];
        for (n, (c, planned)) in subs.iter().enumerate() {
            match self.finish_delete(c, planned).await {
                Ok(d) => deleted_subs.push((c.id.clone(), d)),
                Err(e) => {
                    // 표시를 푼 세션은 모두 끝 알림(delete_failed)을 받는다: 못 지운 sub, 남은 sub(그 sub의 코드), main 차례로
                    self.fail_delete(c, e.code, e.message.clone());
                    for (rest, _) in &subs[n + 1..] {
                        self.fail_delete(rest, e.code, t!("hub.sub_delete_stopped", id = c.id).into_owned());
                    }
                    let msg = t!("hub.sub_delete_failed", id = c.id, error = e.message).into_owned();
                    self.fail_delete(&main, e.code, msg.clone());
                    return Err(rpc_err(e.code, msg));
                }
            }
        }
        self.stop_for_delete(&main).await;
        match self.finish_delete(&main, &dest).await {
            Ok(trash) => Ok(Deleted { trash, deleted_subs, promoted: vec![] }),
            Err(e) => {
                self.fail_delete(&main, e.code, e.message.clone());
                Err(e)
            }
        }
    }

    /// 지울 세션들의 에이전트를 같이 멈춘다 ([`Self::stop_for_delete`], 한 번에 [`DELETE_CLOSE_AT_ONCE`]까지)
    async fn stop_all_for_delete(&self, list: &[Arc<Session>]) {
        let Some(hub) = self.me.upgrade() else {
            for s in list {
                self.stop_for_delete(s).await;
            }
            return;
        };
        let mut set = tokio::task::JoinSet::new();
        for s in list {
            let (hub, s) = (hub.clone(), s.clone());
            set.spawn(async move { hub.stop_for_delete(&s).await });
        }
        while set.join_next().await.is_some() {}
    }

    /// 지울 세션의 에이전트를 멈춘다: 도는 fork·질문을 기다리고, 턴이 돌면 멈추고, 프로세스를 닫는다 (안 끝나면 강제로)
    async fn stop_for_delete(&self, s: &Arc<Session>) {
        let _slot = self.delete_slots.acquire().await;
        // 도는 fork·질문이 끝나기를 기다린다: fork는 질문 잠금 안에서 이 세션 끝에 session_forked를 쓰고 forkedTo에 더한다. 옮긴 뒤에 쓰면
        // 이벤트만 휴지통에 남고 session.json에는 빠진다 (porchr#10). 지우는 중 표시를 켠 뒤라 그 뒤의 fork·질문은 받지 않는다 (잠금 안에서
        // 본다, porchr#11). 이 잠금은 띄우기·보내기 동안만 쥔다. 기다리는 동안 async 스레드를 막지 않게
        let s2 = s.clone();
        let _ = tokio::task::spawn_blocking(move || drop(s2.prompt_lock.lock())).await;
        // 턴이 돌고 있으면 먼저 멈춘다. 입력만 닫으면 claude는 지금 턴을 끝까지 마친 뒤에야 끝난다
        // (실제 claude로 잼: 4초 넘게 걸리고 그동안 사용량도 쓴다, 2026-11-03)
        // 사용자는 지우라고 했고, 멈추는 것은 porchr가 정한 것이다 (원본 by: porchr)
        // 되감기 답을 기다리는 세션은 턴이 이미 끝났다: 멈추지 않고 닫는다 (답은 오지 않는다)
        if s.state().in_turn() && !s.turn_end_held() && s.with_process(|p| p.interrupt(&Author::porchr())).is_some_and(|r| r.is_ok()) {
            wait_turn_end(s, 60).await;
        }
        self.close(s).await;
    }

    /// 휴지통으로 옮기고, 색인에서 지우고(async 스레드 밖에서), 목록에서 빼고 알린다(`sessions.removed`, 옮긴 곳: 다 지웠다). 돌려주는 값:
    /// 옮긴 곳. 옮기지 못하면 그 까닭 (목록에 그대로, 표시는 부른 쪽이 푼다)
    async fn finish_delete(&self, s: &Arc<Session>, planned: &std::path::Path) -> Result<PathBuf, RpcError> {
        // 받은 뒤 그 이름이 생겼으면 (휴지통에서 되돌린 같은 세션을 또 지웠다 등) 다른 이름으로
        let dest = if planned.exists() { self.trash_dest(&s.id) } else { planned.to_path_buf() };
        s.move_to_trash(&dest).map_err(|e| rpc_err(code::TRASH_FAILED, t!("hub.trash_failed", error = format!("{e:#}"))))?;
        // 둘은 따로 한다 (하나가 실패해도 다른 하나는 뺀다). SQLite는 블로킹이라 async 스레드 밖에서: 그동안 다른 요청을 막지 않게
        let (index, s2) = (self.index.clone(), s.clone());
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = index.remove_session(&s2.id) {
                plog!("{}", t!("hub.index_remove_failed", id = s2.id, error = format!("{e:#}")));
            }
            if let Err(e) = s2.remove_search_docs() {
                plog!("{}", t!("hub.search_remove_failed", id = s2.id, error = format!("{e:#}")));
            }
        })
        .await;
        let left: Vec<Arc<Session>> = {
            let mut sessions = self.sessions.lock().unwrap();
            if sessions.get(&s.id).is_some_and(|x| Arc::ptr_eq(x, s)) {
                sessions.remove(&s.id);
            }
            // 따로 지우다 실패해 표시를 푼 sub: 부모가 없어졌으니 main으로
            sessions.values().filter(|c| c.parent_id().as_deref() == Some(s.id.as_str()) && !c.deleting()).cloned().collect()
        };
        let _ = self.changes_tx.send(SessionChange::Removed { session_id: s.id.clone(), trash: Some(dest.display().to_string()) });
        for c in left {
            c.set_parent(None);
            plog!("{}", t!("hub.promoted", id = c.id, parent = s.id));
        }
        plog!("{}", t!("hub.deleted", id = s.id, path = dest.display()));
        Ok(dest)
    }

    /// 지우지 못했다: 표시를 풀고(`sessions.changed`) `sessions.delete_failed`
    fn fail_delete(&self, s: &Arc<Session>, code: i64, message: String) {
        self.unmark_deleting(s);
        plog!("{}", t!("hub.delete_failed", id = s.id, error = message));
        let _ = self.changes_tx.send(SessionChange::DeleteFailed(porchr_proto::rpc::SessionDeleteFailed { session_id: s.id.clone(), code, message }));
    }

    /// 지우는 중 표시를 푼다 (적고 알린다). 부모가 그사이 없어졌으면 main으로 올린다
    fn unmark_deleting(&self, s: &Arc<Session>) {
        let orphan = {
            let sessions = self.sessions.lock().unwrap();
            s.set_deleting(false);
            s.parent_id().filter(|p| !sessions.contains_key(p))
        };
        if let Err(e) = s.save_deleting() {
            plog!("{}", t!("session.meta_save_failed", id = s.id, error = format!("{e:#}")));
        }
        if let Some(parent) = orphan {
            s.set_parent(None);
            plog!("{}", t!("hub.promoted", id = s.id, parent = parent));
        }
    }

    /// 지난 코어가 지우다 꺼진 세션(`session.json` `deleting`)을 마저 지운다 (코어가 뜰 때, porchr#25). 받을 때와 같은 차례로: 지우는 중인 main과
    /// 그 아래 지우는 중인 sub를 한 묶음으로 sub 먼저(만든 차례) 지우고, sub 하나를 못 지우면 거기서 멈춰 남은 sub와 main의 표시를 푼다
    /// ([`Self::run_delete`]). 부모가 지우는 중이 아닌 sub는 따로. 묶음은 하나씩 (프로세스가 없어 빠르다). 못 지우면 표시를 풀고 코어 기록과
    /// `sessions.delete_failed`로 알린다. 돌려주는 값: 마저 지울 세션 수
    pub fn resume_deletes(&self) -> usize {
        let left: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().filter(|s| s.deleting()).cloned().collect();
        let n = left.len();
        let Some(hub) = self.me.upgrade().filter(|_| n > 0) else { return n };
        // 코어가 뜰 때 부모는 늘 목록의 main이다 (없거나 sub인 부모는 [`Self::load`]가 지웠다)
        let deleting = |id: &str| left.iter().any(|x| x.id == id);
        let mut mains: Vec<Arc<Session>> = left.iter().filter(|s| s.parent_id().is_none_or(|p| !deleting(&p))).cloned().collect();
        mains.sort_by_key(|s| s.created_ts);
        let jobs: Vec<DeleteJob> = mains
            .into_iter()
            .map(|main| {
                let mut subs: Vec<Arc<Session>> = left.iter().filter(|c| c.parent_id().as_deref() == Some(main.id.as_str())).cloned().collect();
                subs.sort_by_key(|c| c.created_ts);
                let subs = subs.into_iter().map(|c| {
                    let dest = self.trash_dest(&c.id);
                    (c, dest)
                });
                DeleteJob { dest: self.trash_dest(&main.id), subs: subs.collect(), main }
            })
            .collect();
        tokio::spawn(async move {
            for job in jobs {
                for s in job.subs.iter().map(|(c, _)| c).chain(std::iter::once(&job.main)) {
                    plog!("{}", t!("hub.delete_resumed", id = s.id));
                }
                let _ = hub.run_delete(job).await;
            }
        });
        n
    }

    // ── 맥락 보드 ───────────────────────────────

    /// `lang`: 오류 글의 언어 (Claude가 부르면 영어, `board_lang`)
    pub fn board_get(&self, s: &Arc<Session>, lang: porchr_proto::Lang) -> Result<(PathBuf, Board), RpcError> {
        let board = s.board_get().map_err(|e| rpc_err(code::INTERNAL, t!("board.get_failed", locale = lang.code(), error = board_cause(&e, lang))))?;
        Ok((s.board_path(), board))
    }

    /// 항목을 더한다. 원래 메시지: `seq`를 주면 그것, 도구 호출에서 더하면 그 `tool_call` 이벤트
    /// (MCP 호출이 에이전트 출력보다 먼저 닿을 수 있어서 1초까지 기다린다), 그것도 없으면 지금 마지막 seq
    pub async fn board_add(&self, s: &Arc<Session>, p: BoardAddParams) -> Result<BoardItem, RpcError> {
        let seq = match (p.seq, p.tool_call_id.as_deref()) {
            (Some(seq), _) => Some(seq),
            (None, Some(id)) => Some(tool_seq_or_last(s, id).await),
            (None, None) => None,
        };
        self.board_op(s, Op::Add { kind: p.kind, text: p.text, detail: p.detail, seq }, p.by)
    }

    /// 고친다. 도구 호출에서 글을 바꾸거나 정할 것을 정하면(정할 것 → 다른 칸) 원래 메시지를 그 도구 호출로 옮긴다 (정한 자리).
    /// 칸만 옮기는 것(메모 → 사용자 칸 등)은 그 말을 한 자리가 그대로라 옮기지 않는다
    pub async fn board_update(&self, s: &Arc<Session>, p: BoardUpdateParams) -> Result<BoardItem, RpcError> {
        let was_question = s.board_get().ok().and_then(|b| b.get(&p.id).map(|i| i.kind == porchr_proto::BoardKind::Question)).unwrap_or(false);
        let resolves = was_question && p.kind.as_ref().is_some_and(|k| *k != porchr_proto::BoardKind::Question);
        let seq = match p.tool_call_id.as_deref() {
            Some(id) if p.text.is_some() || resolves => Some(tool_seq_or_last(s, id).await),
            _ => None,
        };
        self.board_op(s, Op::Update { id: p.id, kind: p.kind, text: p.text, detail: p.detail, done: p.done, seq }, p.by)
    }

    pub fn board_remove(&self, s: &Arc<Session>, p: BoardRemoveParams) -> Result<BoardItem, RpcError> {
        self.board_op(s, Op::Remove { id: p.id }, p.by)
    }

    /// 다른 세션(`/clear` 앞 세션)의 보드 항목을 `s`에 복사한다. 원래 메시지는 그 세션의 그 메시지 그대로 (`seqSession`).
    /// 이 세션에 없는 칸(앞 세션의 세션 칸)은 같은 이름·설명으로 만든다. 같은 글·같은 원래 메시지의 항목이 이미 있으면 건너뛴다
    pub fn board_copy(&self, s: &Arc<Session>, p: porchr_proto::rpc::BoardCopyParams) -> Result<porchr_proto::rpc::BoardCopyResult, RpcError> {
        let lang = board_lang(p.by.as_deref());
        let from = self.resolve(&p.from_session_id)?;
        if from.id == s.id {
            return Err(rpc_err(code::INVALID_PARAMS, t!("hub.copy_same_session")));
        }
        let read = |x: &Session| x.board_get().map_err(|e| rpc_err(code::INTERNAL, t!("board.get_failed", error = board_cause(&e, lang))));
        let src = read(&from)?;
        let picked: Vec<BoardItem> = p
            .ids
            .iter()
            .map(|id| src.get(id).cloned().ok_or_else(|| rpc_err(code::BOARD_ITEM_NOT_FOUND, OpError::NotFound(id.clone()).message(lang))))
            .collect::<Result<_, _>>()?;
        let mut board = read(s)?;
        let (mut items, mut skipped) = (vec![], vec![]);
        // 하다가 멈춰도 이미 고친 것(더한 항목·만든 칸)은 알린다
        let mut changed = false;
        let copy_all = || -> Result<(), RpcError> {
            for it in picked {
            let src_id = it.id.clone();
            // 원래 메시지가 있는 세션: 그 항목이 이미 다른 세션을 가리키면 그대로, 아니면 앞 세션. 이 세션이면 표시하지 않는다
            let origin = it.seq.map(|_| it.seq_session.clone().unwrap_or_else(|| from.id.clone())).filter(|o| *o != s.id);
            let it = BoardItem { seq_session: origin, ..it };
                if board.items.iter().any(|b| b.text == crate::board::one_line(&it.text) && b.seq == it.seq && b.seq_session == it.seq_session) {
                    skipped.push(src_id);
                    continue;
                }
                // 앞 세션의 세션 칸이 이 세션에 없으면 만든다 (사용자가 고른 것이다. Claude는 칸을 만들지 않는다)
                if it.kind.is_custom() && board.section(&it.kind).is_none() {
                    let desc = src.section(&it.kind).and_then(|sec| sec.desc);
                    match s.board_apply_section(SectionOp::Add { name: it.kind.name().to_string(), desc }) {
                        Ok(Ok((_, _, b))) => {
                            board = b;
                            changed = true;
                        }
                        Ok(Err(e)) => return Err(op_err(e, p.by.as_deref())),
                        Err(e) => return Err(rpc_err(code::INTERNAL, t!("board.apply_failed", error = board_cause(&e, lang)))),
                    }
                }
                match s.board_apply(Op::Copy(it)) {
                    Ok(Ok((item, b))) => {
                        items.push(item);
                        board = b;
                        changed = true;
                    }
                    Ok(Err(e)) => return Err(op_err(e, p.by.as_deref())),
                    Err(e) => return Err(rpc_err(code::INTERNAL, t!("board.apply_failed", error = board_cause(&e, lang)))),
                }
            }
            Ok(())
        };
        let done = copy_all();
        if changed {
            self.board_changed(s, board, p.by.as_deref().unwrap_or("client"));
        }
        done.map(|()| porchr_proto::rpc::BoardCopyResult { session_id: s.id.clone(), items, skipped })
    }

    /// 보드가 바뀌었다: 검색 색인의 보드 문서를 바꾸고 모든 연결에 알린다 (`board.changed`)
    pub fn board_changed(&self, s: &Arc<Session>, board: Board, by: &str) {
        // 색인은 알림에 실린 보드가 아니라 지금의 보드로 (늦게 닿은 옛 보드가 덮지 않게)
        if let Err(e) = s.index_board() {
            plog!("{}", t!("board.index_failed", id = s.id, error = format!("{e:#}")));
        }
        let _ = self.changes_tx.send(SessionChange::Board(BoardChanged { session_id: s.id.clone(), board, by: by.into() }));
    }

    fn board_op(&self, s: &Arc<Session>, op: Op, by: Option<String>) -> Result<BoardItem, RpcError> {
        let (item, board) = match s.board_apply(op) {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => return Err(op_err(e, by.as_deref())),
            Err(e) => {
                let lang = board_lang(by.as_deref());
                return Err(rpc_err(code::INTERNAL, t!("board.apply_failed", locale = lang.code(), error = board_cause(&e, lang))));
            }
        };
        self.board_changed(s, board, by.as_deref().unwrap_or("client"));
        Ok(item)
    }

    /// 이 세션의 칸을 더하거나 고치거나 지운다. 돌려주는 값: (칸, 지울 때 메모로 옮긴 수)
    pub fn board_section(&self, s: &Arc<Session>, op: SectionOp, by: Option<String>) -> Result<(porchr_proto::BoardSection, Option<usize>), RpcError> {
        let (sec, moved, board) = match s.board_apply_section(op) {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => return Err(op_err(e, by.as_deref())),
            Err(e) => {
                let lang = board_lang(by.as_deref());
                return Err(rpc_err(code::INTERNAL, t!("board.apply_failed", locale = lang.code(), error = board_cause(&e, lang))));
            }
        };
        self.board_changed(s, board, by.as_deref().unwrap_or("client"));
        Ok((sec, moved))
    }

    pub fn board_section_add(&self, s: &Arc<Session>, p: BoardSectionAddParams) -> Result<(porchr_proto::BoardSection, Option<usize>), RpcError> {
        self.board_section(s, SectionOp::Add { name: p.name, desc: p.desc }, p.by)
    }

    pub fn board_section_update(&self, s: &Arc<Session>, p: BoardSectionUpdateParams) -> Result<(porchr_proto::BoardSection, Option<usize>), RpcError> {
        self.board_section(s, SectionOp::Update { name: p.name, new_name: p.new_name, desc: p.desc }, p.by)
    }

    pub fn board_section_remove(&self, s: &Arc<Session>, p: BoardSectionRemoveParams) -> Result<(porchr_proto::BoardSection, Option<usize>), RpcError> {
        self.board_section(s, SectionOp::Remove { name: p.name }, p.by)
    }

    /// 1초마다 한 번이라도 읽은 보드 파일을 보고, 누가 고쳤으면(nvim 등) 다시 읽어 모든 연결에 알린다.
    /// 설정 파일도 본다: `[board] sections`가 바뀌면 열린 보드마다 칸을 다시 맞춰 알린다 (`by = "config"`). 설정 파일·처음 실행 답 파일이
    /// 바뀌면 띄우기 전 세션이 보일 값을 다시 읽고 ([`Self::reload_spec_defaults`]), 아직 모드를 정하지 않은 sub가 따를 부모의 모드를 맞춘다
    /// ([`Self::refresh_sub_launch_modes`])
    pub fn spawn_board_watch(self: &Arc<Self>) {
        let hub = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            let stamp = |p: &std::path::Path| std::fs::metadata(p).ok().map(|m| (m.modified().ok(), m.len()));
            let (mut config_stamp, mut setup_stamp) = (None, None);
            let mut first = true;
            loop {
                tick.tick().await;
                let Some(hub) = hub.upgrade() else { return };
                let now = stamp(&hub.paths.config);
                let setup_now = stamp(&hub.setup_path());
                let mut by = "file";
                if first || now != config_stamp {
                    config_stamp = now;
                    let was_first = std::mem::take(&mut first);
                    if hub.board_sections.set(load_board_sections(&hub.paths.config)) && !was_first {
                        plog!("{}", t!("board.config_changed"));
                        by = "config";
                    }
                    hub.reload_spec_defaults();
                } else if setup_now != setup_stamp {
                    // 처음 실행 답을 손으로 고쳤다 (`setup.set`은 남기며 바로 맞춘다)
                    hub.reload_spec_defaults();
                }
                setup_stamp = setup_now;
                hub.refresh_sub_launch_modes();
                hub.refresh_boards(by);
            }
        });
    }

    /// 설정 파일의 agent spec 기본값(읽지 못하면 없다)과 띄울 때의 권한 모드(설정 파일 → 처음 실행 답, [`Self::launch_modes_now`])를 다시
    /// 읽는다. 바뀌었으면 그것을 아직 정하지 않은 세션을 목록에 알린다 (띄울 때 쓸 값)
    fn reload_spec_defaults(&self) {
        let cfg = config::load(&self.paths.config).ok();
        let spec = self.spec_defaults.set(cfg.as_ref(), &self.adapters.keys().copied().collect::<Vec<_>>());
        let mode = self.launch_modes.set(self.launch_modes_now());
        if !spec && !mode {
            return;
        }
        for s in self.live_sessions().into_iter().filter(|s| (spec && !s.spec_decided()) || (mode && s.permission_undecided())) {
            let _ = self.changes_tx.send(SessionChange::Updated(Box::new(s.info())));
        }
    }

    /// 보드 감시가 1초마다 하는 일: 한 번이라도 읽은 보드는 파일이 바뀌었으면 다시 읽어 알린다.
    /// 아직 읽지 않은 보드는 `board.md`가 바뀌었으면 검색 색인만 맞춘다
    pub fn refresh_boards(&self, by: &str) {
        let all = self.live_sessions();
        for s in all {
            if let Some(board) = s.refresh_board_if_loaded() {
                plog!("{}", t!("board.reloaded", id = s.id, count = board.items.len(), by = by));
                self.board_changed(&s, board, by);
            } else if let Err(e) = s.index_board_if_file_changed() {
                // 아직 읽지 않은 보드는 알리지 않고(보는 UI가 없다) 검색 색인만 맞춘다
                plog!("{}", t!("board.index_failed", id = s.id, error = format!("{e:#}")));
            }
        }
    }

    // ── 검색 ────────────────────────────────────

    /// 세션마다 검색 색인에 넣은 마지막 seq 뒤를 넣는다 (코어가 시작할 때. 색인을 처음 만들거나 스키마가 바뀌었으면 전부).
    /// 돌려주는 값: (세션 수, 넣은 문서 수)
    pub fn catch_up_search(&self) -> (usize, usize) {
        let all = self.live_sessions();
        let mut docs = 0;
        for s in &all {
            match s.index_search() {
                Ok(n) => docs += n,
                Err(e) => plog!("{}", t!("hub.search_catch_up_failed", id = s.id, error = format!("{e:#}"))),
            }
            if let Err(e) = s.index_board() {
                plog!("{}", t!("board.index_failed", id = s.id, error = format!("{e:#}")));
            }
        }
        (all.len(), docs)
    }

    /// [`Self::catch_up_search`]를 뒤에서 돌린다 (코어를 막지 않게). 그동안 `search.query`는 `indexing`을 알린다
    /// 원본 정리: 하루 넘게 쓰지 않은 지금 조각을 닫고 압축하고, `[store] raw_keep_days`가 있으면 마지막으로 쓴 지 그보다
    /// 오래된 압축 조각을 지운다. 목록에 있는 세션만 (읽지 못하는 형식의 세션·지우는 중인 세션은 손대지 않는다)
    pub fn maintain_raw(&self, now: std::time::SystemTime) {
        let keep = match config::load(&self.paths.config) {
            Ok(c) => match c.store.raw_keep_days {
                Some(0) => {
                    plog!("{}", t!("hub.raw_keep_days_zero"));
                    None
                }
                d => d,
            },
            Err(e) => {
                plog!("{}", t!("hub.raw_config_failed", error = format!("{e:#}")));
                None
            }
        };
        let sessions = self.live_sessions();
        let name = |p: &std::path::Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for s in sessions {
            // 코어를 끄는 중이면 세션 사이에서 멈춘다 (도는 조각 하나는 마친다)
            if self.raw_stop.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            s.seal_raw_if_idle(now, crate::raw::SEAL_AFTER);
            let stopping = || self.raw_stop.load(std::sync::atomic::Ordering::SeqCst);
            let (done, errors) = crate::raw::compress_sealed(s.dir(), &stopping);
            for d in done {
                plog!("{}", t!("hub.raw_compressed", id = s.id, file = name(&d)));
            }
            if stopping() {
                if !errors.is_empty() {
                    plog!("{}", t!("hub.raw_compress_stopped", id = s.id));
                }
                return;
            }
            for e in errors {
                plog!("{}", t!("hub.raw_compress_failed", id = s.id, error = format!("{e:#}")));
            }
            if let Some(days) = keep {
                match crate::raw::prune(s.dir(), days, now) {
                    Ok(gone) => {
                        for g in gone {
                            plog!("{}", t!("hub.raw_pruned", id = s.id, days = days, file = name(&g)));
                        }
                    }
                    Err(e) => plog!("{}", t!("hub.raw_prune_failed", id = s.id, error = format!("{e:#}"))),
                }
            }
        }
    }

    /// 코어가 뜰 때와 그 뒤 한 시간마다 [`Self::maintain_raw`]. 코어를 끌 때는 [`Self::stop_raw_maintenance`]로 멈추고 기다린다
    pub fn spawn_raw_maintenance(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            loop {
                let h = hub.clone();
                let _ = tokio::task::spawn_blocking(move || h.maintain_raw(std::time::SystemTime::now())).await;
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => {}
                    _ = hub.raw_wake.notified() => {}
                }
                if hub.raw_stop.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
            }
        })
    }

    /// 원본 정리를 멈추고, 도는 정리(조각 하나)가 끝날 때까지 기다린다. 코어 잠금을 놓기 전에 부른다:
    /// 그래야 꺼진 코어의 정리가 새 코어와 같은 폴더를 같이 압축하지 않는다
    pub async fn stop_raw_maintenance(&self, task: tokio::task::JoinHandle<()>) {
        self.raw_stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.raw_wake.notify_one();
        let _ = task.await;
    }

    pub fn spawn_search_catch_up(self: &Arc<Self>) {
        use std::sync::atomic::Ordering;
        self.search_catching_up.store(true, Ordering::SeqCst);
        let hub = self.clone();
        tokio::task::spawn_blocking(move || {
            let t = std::time::Instant::now();
            let (sessions, docs) = hub.catch_up_search();
            hub.search_catching_up.store(false, Ordering::SeqCst);
            if docs > 0 {
                plog!("{}", t!("hub.search_caught_up", sessions = sessions, docs = docs, ms = t.elapsed().as_millis()));
            }
        });
    }

    /// `search.query`: 최신 순, 메시지 하나에 한 줄, 앞뒤 글과 칠할 자리
    pub fn search(&self, p: SearchParams) -> Result<SearchResult, RpcError> {
        let terms = crate::search::parse_query(&p.query);
        if terms.is_empty() {
            return Err(rpc_err(code::INVALID_PARAMS, t!("hub.empty_query")));
        }
        let cwd = match &p.cwd {
            Some(c) if !std::path::Path::new(c).is_absolute() => return Err(rpc_err(code::BAD_CWD, t!("hub.cwd_not_absolute", path = c))),
            Some(c) => Some(PathBuf::from(c)),
            None => None,
        };
        let only = match &p.session_id {
            Some(key) => Some(self.resolve(key)?.id.clone()),
            None => None,
        };
        // 세션 이름·폴더는 지금 목록에서 (목록에 없는 세션·지우는 중인 세션의 문서는 내지 않는다)
        let sessions: BTreeMap<String, (String, Option<String>)> = self
            .live_sessions()
            .iter()
            .filter(|s| cwd.as_ref().is_none_or(|c| s.cwd.starts_with(c)))
            .filter(|s| only.as_ref().is_none_or(|id| *id == s.id))
            .map(|s| (s.id.clone(), (s.cwd.to_string_lossy().into_owned(), s.info().title)))
            .collect();
        let kinds: Vec<SearchKind> = p.kinds.iter().copied().filter(|k| *k != SearchKind::Unknown).collect();
        if !p.kinds.is_empty() && kinds.is_empty() {
            return Ok(SearchResult { indexing: self.search_catching_up(), ..Default::default() });
        }
        let limit = p.limit.unwrap_or(SEARCH_LIMIT).clamp(1, SEARCH_LIMIT_MAX);
        // 늘 지금 목록의 세션으로 거른다: 색인에 남은 지운 세션의 문서가 limit을 먹지 않게
        let q = SearchQuery { terms, sessions: Some(sessions.keys().cloned().collect()), kinds, limit: limit + 1 };
        let mut docs = self.index.search().query(&q).map_err(|e| rpc_err(code::INTERNAL, t!("hub.search_failed", error = format!("{e:#}"))))?;
        let more = docs.len() > limit;
        docs.truncate(limit);
        let hits = docs
            .into_iter()
            .map(|d| {
                let (cwd, title) = sessions[&d.session_id].clone();
                let (snippet, matches) = crate::search::snippet(&d.text, &q.terms);
                SearchHit {
                    session_id: d.session_id,
                    seq: d.seq,
                    kind: d.kind,
                    ts: d.ts,
                    cwd,
                    title,
                    parent_tool_call_id: d.parent_tool_call_id,
                    board_item_id: d.board_item_id,
                    snippet,
                    matches,
                }
            })
            .collect();
        Ok(SearchResult { hits, more, indexing: self.search_catching_up() })
    }

    pub fn search_catching_up(&self) -> bool {
        self.search_catching_up.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn shutdown_all(&self) {
        // 끄며 끝나는 프로세스의 턴 끝이 우편함 글로 새 턴을 띄우지 않게 먼저
        self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
        let all: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        for s in all {
            self.close(&s).await;
        }
    }
}

/// 색인을 지우고 세션 폴더(원본)에서 다시 만든다 (`porchr reindex`). 코어가 꺼져 있을 때 부른다.
/// 원본(JSONL)은 고치지 않는다. 돌려주는 값: 다시 넣은 세션 수
pub fn reindex(paths: &Paths, index: Arc<dyn Index>) -> anyhow::Result<usize> {
    index.clear()?;
    index.search().clear_docs()?;
    let mut n = 0;
    let Ok(rd) = std::fs::read_dir(paths.sessions_dir()) else { return Ok(0) };
    for ent in rd.flatten() {
        let dir = ent.path();
        let Ok(meta) = store::read_meta(&dir) else { continue };
        if meta.format != SESSION_FORMAT {
            continue;
        }
        let (log, reader) = store::JsonlEventLog::open(&dir, &meta.session_id, index.clone())?;
        use crate::store::{EventLog, EventReader};
        // 검색: 원본의 이벤트 전부 (코어가 꺼져 있으니 도는 턴이 없다). 세션 하나가 실패해도 다른 세션은 이어 간다
        let search = || -> anyhow::Result<()> {
            let events = reader.read_after(0)?;
            index.search().put_messages(&meta.session_id, &crate::search::message_docs(&events), log.last_seq())?;
            Ok(())
        };
        if let Err(e) = search() {
            plog!("{}", t!("hub.reindex_messages_failed", id = meta.session_id, error = format!("{e:#}")));
        }
        let board = || -> anyhow::Result<()> {
            let board_path = dir.join(crate::board::FILE_NAME);
            let board = crate::session::read_board_file(&board_path)?;
            let ts = crate::session::modified_ms(&board_path).unwrap_or_else(now_ms);
            index.search().put_board(&meta.session_id, &crate::search::board_docs(&meta.session_id, &board, ts))?;
            Ok(())
        };
        if let Err(e) = board() {
            plog!("{}", t!("hub.reindex_board_failed", id = meta.session_id, error = format!("{e:#}")));
        }
        index.put_session(&crate::index::SessionRow {
            session_id: meta.session_id.clone(),
            agent: meta.agent.clone(),
            cwd: meta.cwd.to_string_lossy().into_owned(),
            created_ts: meta.created_ts,
            state: if meta.started { "exited" } else { "idle" }.into(),
            last_seq: log.last_seq(),
        })?;
        n += 1;
    }
    Ok(n)
}

/// 답을 고른다: `optionId`가 있으면 그것, 없으면 `decision`에 맞는 "한 번" 답
fn choose_option(options: &[PermissionOption], option_id: Option<&str>, decision: Option<Decision>) -> Result<PermissionOption, RpcError> {
    if let Some(id) = option_id {
        return options
            .iter()
            .find(|o| o.option_id == id)
            .cloned()
            .ok_or_else(|| rpc_err(code::INVALID_PARAMS, t!("hub.unknown_option", id = id)));
    }
    let (kind, fallback_id, name) = match decision {
        Some(Decision::Allow) => (PermissionOptionKind::AllowOnce, "allow", t!("hub.option_allow")),
        Some(Decision::Deny) => (PermissionOptionKind::RejectOnce, "reject", t!("hub.option_reject")),
        _ => return Err(rpc_err(code::INVALID_PARAMS, t!("hub.no_option"))),
    };
    Ok(options
        .iter()
        .find(|o| o.kind == kind)
        .cloned()
        .unwrap_or_else(|| PermissionOption { option_id: fallback_id.into(), name: name.into(), kind }))
}

/// 답이 양식에 맞는지 본다: 있는 속성인가, 꼭 답할 것을 답했나, 고르기 칸이면 목록에 있는 값인가(직접 쓰기가 되면 아무 글이나)
fn check_answers(schema: &ElicitationSchema, content: &std::collections::BTreeMap<String, ElicitationValue>) -> Result<(), RpcError> {
    let bad = |m: String| Err(rpc_err(code::INVALID_PARAMS, m));
    for key in &schema.required {
        if !content.contains_key(key) {
            return bad(t!("hub.answer_required", key = key).into());
        }
    }
    for (key, value) in content {
        let Some(prop) = schema.properties.get(key) else { return bad(t!("hub.no_such_question", key = key).into()) };
        let known = |v: &str| prop.allows_other() || prop.options().iter().any(|o| o.value == v);
        match (prop, value) {
            (ElicitationProperty::String(p), ElicitationValue::String(v)) => {
                if p.one_of.is_some() && !known(v) {
                    return bad(t!("hub.answer_not_listed", key = key, value = v).into());
                }
            }
            (ElicitationProperty::Number(p), ElicitationValue::Number(n)) => {
                if p.minimum.is_some_and(|m| *n < m) || p.maximum.is_some_and(|m| *n > m) {
                    return bad(t!("hub.number_out_of_range", key = key, value = n).into());
                }
            }
            (ElicitationProperty::Array(p), ElicitationValue::StringArray(vs)) => {
                if let Some(v) = vs.iter().find(|v| !known(v)) {
                    return bad(t!("hub.answer_not_listed", key = key, value = v).into());
                }
                if p.min_items.is_some_and(|m| (vs.len() as u64) < m) || p.max_items.is_some_and(|m| (vs.len() as u64) > m) {
                    return bad(t!("hub.count_out_of_range", key = key, n = vs.len()).into());
                }
            }
            // 모르는 칸(더 새 에이전트)은 그대로 넘긴다
            (ElicitationProperty::Unknown, _) => {}
            _ => return bad(t!("hub.answer_shape", key = key).into()),
        }
    }
    Ok(())
}

/// 그 도구 호출의 seq. 1초 안에 안 오면 지금 마지막 seq
async fn tool_seq_or_last(s: &Session, tool_call_id: &str) -> u64 {
    match wait_tool_seq(s, tool_call_id).await {
        Some(seq) => seq,
        None => {
            plog!("{}", t!("hub.tool_call_not_found", id = s.id, tool = tool_call_id));
            s.last_seq()
        }
    }
}

/// 그 도구 호출의 `tool_call` 이벤트가 올 때까지 25ms 간격으로 1초까지 기다린다
async fn wait_tool_seq(s: &Session, tool_call_id: &str) -> Option<u64> {
    for _ in 0..40 {
        if let Some(seq) = s.tool_call_seq(tool_call_id) {
            return Some(seq);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    s.tool_call_seq(tool_call_id)
}

/// 턴이 끝나거나 프로세스가 없어질 때까지 50ms 간격으로 `tries`번 본다
async fn wait_turn_end(s: &Session, tries: u32) {
    for _ in 0..tries {
        if !s.state().in_turn() || !s.has_process() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 50ms 간격으로 `tries`번 본다
async fn wait_no_process(s: &Session, tries: u32) -> bool {
    for _ in 0..tries {
        if !s.has_process() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    !s.has_process()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt(id: &str, kind: PermissionOptionKind) -> PermissionOption {
        PermissionOption { option_id: id.into(), name: id.into(), kind }
    }

    #[test]
    fn answers_are_checked_against_the_form() {
        use porchr_proto::{EnumOption, MultiSelectProperty, NumberProperty, StringProperty, TitledMultiSelectItems};
        use std::collections::BTreeMap;
        let opt = |v: &str| EnumOption { value: v.into(), title: v.into(), description: None };
        let mut props = BTreeMap::new();
        props.insert("q1".into(), ElicitationProperty::String(StringProperty { one_of: Some(vec![opt("a"), opt("b")]), ..Default::default() }));
        props.insert("q2".into(), ElicitationProperty::Array(MultiSelectProperty { items: TitledMultiSelectItems { any_of: vec![opt("x")] }, ..Default::default() }));
        props.insert("q3".into(), ElicitationProperty::Number(NumberProperty { minimum: Some(1.0), maximum: Some(5.0), ..Default::default() }));
        let schema = ElicitationSchema { type_: Default::default(), title: None, description: None, properties: props, required: vec!["q1".into()] };
        let c = |pairs: Vec<(&str, ElicitationValue)>| pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<BTreeMap<_, _>>();
        let s = |v: &str| ElicitationValue::String(v.into());
        assert!(check_answers(&schema, &c(vec![("q1", s("a"))])).is_ok());
        assert!(check_answers(&schema, &c(vec![])).is_err(), "q1은 꼭 답한다");
        assert!(check_answers(&schema, &c(vec![("q1", s("z"))])).is_err(), "목록에 없는 답");
        assert!(check_answers(&schema, &c(vec![("q1", s("a")), ("q9", s("a"))])).is_err(), "없는 질문");
        assert!(check_answers(&schema, &c(vec![("q1", s("a")), ("q2", ElicitationValue::StringArray(vec!["y".into()]))])).is_err());
        assert!(check_answers(&schema, &c(vec![("q1", s("a")), ("q3", ElicitationValue::Number(9.0))])).is_err(), "범위 밖");
        assert!(check_answers(&schema, &c(vec![("q1", s("a")), ("q3", s("3"))])).is_err(), "모양이 다르다");
        // 직접 쓰기가 되는 칸은 아무 글이나 받는다
        let mut schema = schema;
        if let Some(ElicitationProperty::String(p)) = schema.properties.get_mut("q1") {
            p.meta = Some(serde_json::json!({"porchr": {"allowOther": true}}));
        }
        assert!(check_answers(&schema, &c(vec![("q1", s("내 답"))])).is_ok());
    }

    // ── 처음 실행 답 ─────────────────────────────

    /// 띄우지는 않는 claude 흉내 (처음 실행 셋과 모드만)
    struct ModesOnly;
    impl AgentAdapter for ModesOnly {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "9.9.9"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual", "auto", "bypassPermissions", "plan"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            [("manual", "manual"), ("auto", "auto"), ("bypass", "bypassPermissions")]
                .into_iter()
                .map(|(c, m)| porchr_proto::PermissionChoice { choice: c.into(), mode: m.into(), description: String::new(), agent_warning: None })
                .collect()
        }
        fn spawn(&self, _: SpawnSpec, _: Arc<dyn crate::adapter::AgentSink>) -> anyhow::Result<Box<dyn crate::adapter::AgentProcess>> {
            anyhow::bail!("띄우지 않는다")
        }
    }

    #[test]
    fn board_io_errors_for_claude_have_no_korean_inside() {
        // 전에는 바깥 글만 영어이고 안쪽 글(경로 문맥 등)은 글 언어로 만들어져 있었다
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let io = std::io::Error::new(std::io::ErrorKind::IsADirectory, "Is a directory (os error 21)");
        let e = anyhow::Error::new(io).context("/s/board.md 를 읽지 못했다");
        assert_eq!(board_cause(&e, porchr_proto::Lang::En), "Is a directory (os error 21)");
        assert_eq!(board_cause(&e, porchr_proto::Lang::Ko), "/s/board.md 를 읽지 못했다: Is a directory (os error 21)", "사람에게는 문맥까지");
        let e = anyhow::anyhow!("지운 세션이다");
        assert_eq!(board_cause(&e, porchr_proto::Lang::En), "", "OS 오류가 아니면 안쪽 글을 싣지 않는다");
    }

    #[test]
    fn claude_board_requests_get_english_lookup_errors() {
        // 글 언어가 ko여도 Claude(MCP, by = agent)가 부른 보드 요청의 오류는 영어 하나
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let hub = Hub::load(temp_paths(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let err = |r: Result<Arc<Session>, RpcError>| r.err().expect("없는 세션").message;
        assert_eq!(err(hub.resolve_in("zzzzzzzz", board_lang(Some("agent")))), "no such session: zzzzzzzz");
        assert_eq!(err(hub.resolve_in("zz", board_lang(Some("agent")))), "no such session: zz (use at least the first 4 characters)");
        assert_eq!(err(hub.resolve("zzzzzzzz")), "세션이 없다: zzzzzzzz", "사람(UI·CLI)에게는 글 언어");
        assert_eq!(err(hub.resolve_in("zzzzzzzz", board_lang(Some("ui")))), "세션이 없다: zzzzzzzz");
    }

    #[test]
    fn setup_answer_then_config_decide_the_mode_for_new_sessions() {
        use porchr_proto::{EffectiveMode, SetupSetParams, ValueOrigin};
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        let a = hub.setup_info().agents.remove(0);
        assert!(a.needs_choice && a.answer.is_none() && a.effective.is_none(), "답도 설정도 없으면 창을 띄우고, 넘기지 않는다: {a:?}");
        assert_eq!(a.choices.len(), 3);
        let set = |c: &str| hub.setup_set(SetupSetParams { agent: "claude".into(), choice: c.into() });
        assert_eq!(set("plan").unwrap_err().code, code::BAD_SETUP_CHOICE, "창에 없는 답");
        assert_eq!(hub.setup_set(SetupSetParams { agent: "codex".into(), choice: "auto".into() }).unwrap_err().code, code::UNSUPPORTED_AGENT);
        let a = set("bypass").unwrap().agents.remove(0);
        assert_eq!((a.answer.as_deref(), a.needs_choice), (Some("bypass"), false));
        assert_eq!(a.effective, Some(EffectiveMode { mode: "bypassPermissions".into(), origin: ValueOrigin::Setup }));
        assert!(matches!(changes.try_recv(), Ok(SessionChange::Setup(_))), "모든 연결에 알린다 (setup.changed)");
        std::fs::write(&paths.config, "[claude]\ndefault_permission_mode = \"plan\"\n").unwrap();
        let a = hub.setup_info().agents.remove(0);
        assert_eq!(a.effective, Some(EffectiveMode { mode: "plan".into(), origin: ValueOrigin::Config }), "설정 파일이 답보다 먼저다");
        assert_eq!(a.config_value.as_deref(), Some("plan"));
        assert_eq!(hub.default_permission_mode(&ModesOnly).unwrap().unwrap().origin, ValueOrigin::Config);
        std::fs::write(&paths.config, "[claude]\ndefault_permission_mode = \"yolo\"\n").unwrap();
        assert_eq!(hub.default_permission_mode(&ModesOnly).unwrap_err().code, code::BAD_PERMISSION_MODE, "설정 파일의 모르는 모드는 띄울 때 거절");
        std::fs::write(&paths.config, "[claude]\ndefault_permision_mode = \"plan\"\n").unwrap();
        assert!(hub.setup_info().agents[0].errors.iter().any(|e| e.contains("설정 파일")), "setup.get은 돌고 설정 파일 오류를 알린다");
        assert_eq!(hub.default_permission_mode(&ModesOnly).unwrap_err().code, code::BAD_CONFIG, "설정 파일을 읽지 못하면 띄우지 않는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 띄우면서 원본에 한 줄 쓰고 실패한다 (실행 머리줄이 그 줄보다 먼저인지 본다)
    struct WritesThenFails;
    impl AgentAdapter for WritesThenFails {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "7.7.7"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, _: SpawnSpec, sink: Arc<dyn crate::adapter::AgentSink>) -> anyhow::Result<Box<dyn crate::adapter::AgentProcess>> {
            sink.raw(crate::adapter::RawIo::Out(br#"{"type": "probe"}"#));
            anyhow::bail!("띄우지 않는다")
        }
    }

    /// CLI를 띄울 때마다 원본에 실행 머리줄 하나가 그 실행의 줄보다 먼저 (띄우지 못해도 띄우려 한 사실은 남는다)
    #[test]
    fn every_launch_writes_a_run_header_first() {
        use porchr_proto::store::{RawDir, RunHeader, RAW_FORMAT};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(WritesThenFails)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let s = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        assert!(hub.prompt(&s, "하나".into(), &Author::user(None)).is_err());
        assert!(hub.prompt(&s, "둘".into(), &Author::user(None)).is_err());
        let text = std::fs::read_to_string(paths.sessions_dir().join(&s.id).join("raw.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        for pair in lines.chunks(2) {
            let h: RunHeader = serde_json::from_str(pair[0]).unwrap();
            assert_eq!((h.dir, h.format, h.porchr.as_str(), h.adapter.as_str(), h.adapter_version.as_str()), (RawDir::Run, RAW_FORMAT, crate::PORCHR_VERSION, "claude", "7.7.7"));
            assert!(pair[1].ends_with(r#","msg":{"type": "probe"}}"#), "그 실행의 줄은 머리줄 뒤: {}", pair[1]);
        }
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 하루 넘게 쓰지 않은 원본은 닫고 압축한다. raw_keep_days는 고를 때만, 그보다 오래된 압축 조각만 지운다
    #[test]
    fn raw_maintenance_compresses_idle_segments_and_prunes_only_when_asked() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(WritesThenFails)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let s = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        assert!(hub.prompt(&s, "하나".into(), &Author::user(None)).is_err());
        let dir = s.dir().to_path_buf();
        let age = |p: &std::path::Path, days: u64| {
            let t = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86400);
            std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        hub.maintain_raw(std::time::SystemTime::now());
        assert!(dir.join("raw.jsonl").exists(), "방금 쓴 원본은 그대로");
        age(&dir.join("raw.jsonl"), 2);
        hub.maintain_raw(std::time::SystemTime::now());
        let z = dir.join("raw.0001.jsonl.zst");
        assert!(z.exists() && !dir.join("raw.jsonl").exists(), "하루 넘게 쓰지 않으면 압축");
        age(&z, 30);
        hub.maintain_raw(std::time::SystemTime::now());
        assert!(z.exists(), "raw_keep_days가 없으면 지우지 않는다");
        std::fs::write(&paths.config, "[store]\nraw_keep_days = 0\n").unwrap();
        hub.maintain_raw(std::time::SystemTime::now());
        assert!(z.exists(), "0은 받지 않는다 (지우지 않는다)");
        std::fs::write(&paths.config, "[store]\nraw_keep_days = 29\n").unwrap();
        hub.maintain_raw(std::time::SystemTime::now());
        assert!(!z.exists(), "29일보다 오래된 압축 조각은 지운다");
        assert!(dir.join("events.jsonl").exists() && dir.join("session.json").exists());
        // 다시 띄우면 새 지금 조각, 실행 머리줄부터
        assert!(hub.prompt(&s, "둘".into(), &Author::user(None)).is_err());
        assert!(std::fs::read_to_string(dir.join("raw.jsonl")).unwrap().starts_with(r#"{"ts":"#));
        assert!(std::fs::read_to_string(dir.join("raw.jsonl")).unwrap().lines().next().unwrap().contains(r#""dir":"run""#));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 원본 정리를 멈추면 도는 정리가 끝난 뒤에야 돌아오고, 그 뒤로는 돌지 않는다
    /// (코어가 잠금을 놓은 뒤 남은 정리가 새 코어와 같은 폴더를 압축하지 않게)
    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_raw_maintenance_waits_for_the_running_pass() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(WritesThenFails)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let age = |p: &std::path::Path| {
            let t = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86400);
            std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        let mut dirs = vec![];
        let count = |d: &std::path::Path| {
            let mut n = 0;
            crate::raw::for_each_line(d, |_| {
                n += 1;
                Ok(())
            })
            .unwrap();
            n
        };
        for _ in 0..2 {
            let s = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
            assert!(hub.prompt(&s, "하나".into(), &Author::user(None)).is_err());
            // 압축에 시간이 들게 크게 (서로 다른 글이라 잘 줄지 않는다)
            let mut big = String::new();
            for i in 0..60_000u32 {
                big.push_str(&format!("{{\"ts\":{i},\"dir\":\"out\",\"msg\":{{\"n\":\"{}\"}}}}\n", uuid::Uuid::new_v4()));
            }
            std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(s.dir().join("raw.jsonl")).unwrap(), big.as_bytes()).unwrap();
            age(&s.dir().join("raw.jsonl"));
            dirs.push(s.dir().to_path_buf());
        }
        let task = hub.spawn_raw_maintenance();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let t = std::time::Instant::now();
        hub.stop_raw_maintenance(task).await;
        // 압축 도중에도 멈춘다 (큰 원본이어도 porchr stop의 10초 안에 꺼지게)
        assert!(t.elapsed() < std::time::Duration::from_secs(3), "멈추는 데 {:?}", t.elapsed());
        let names = |d: &std::path::Path| std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        for d in &dirs {
            let n = names(d);
            assert!(!n.iter().any(|x| x.ends_with(".tmp")), "멈춘 뒤 임시 파일이 남지 않는다: {n:?}");
            // 압축을 마쳤거나, 닫았지만 압축 전(raw.0001.jsonl, 다음 코어가 마저 한다)이거나, 그대로다. 원본 줄은 그대로
            assert_eq!(count(d), 60_002, "{n:?}");
        }
        // 멈춘 뒤에는 정리하지 않는다
        let before: Vec<Vec<String>> = dirs.iter().map(|d| names(d)).collect();
        hub.maintain_raw(std::time::SystemTime::now());
        assert_eq!(before, dirs.iter().map(|d| names(d)).collect::<Vec<_>>());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 늦게 띄우고(띄우는 데 시간이 든다) 무엇이든 받는 에이전트
    #[derive(Default)]
    struct SlowSpawn {
        spawns: std::sync::atomic::AtomicUsize,
    }
    struct NullProcess;
    impl crate::adapter::AgentProcess for NullProcess {
        fn prompt(&self, _: &str, _: &Author) -> anyhow::Result<()> {
            Ok(())
        }
        fn respond_permission(&self, _: &crate::adapter::Pending, _: &Answer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn respond_elicitation(&self, _: &crate::adapter::Pending, _: &ElicitationAnswer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn interrupt(&self, _: &Author) -> anyhow::Result<()> {
            Ok(())
        }
        fn close_input(&self) {}
        fn kill(&self) {}
    }
    impl AgentAdapter for SlowSpawn {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, _: SpawnSpec, _: Arc<dyn crate::adapter::AgentSink>) -> anyhow::Result<Box<dyn crate::adapter::AgentProcess>> {
            std::thread::sleep(std::time::Duration::from_millis(100));
            self.spawns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Box::new(NullProcess))
        }
    }

    // ── `/clear` 새 세션 ────────────────────────

    /// 띄울 때 받은 실행 정보와 sink를 시험이 쥐는 에이전트. 출력은 시험이 sink로 흉내 낸다
    #[derive(Default)]
    struct Captured {
        sinks: Mutex<Vec<Arc<dyn crate::adapter::AgentSink>>>,
        specs: Mutex<Vec<SpawnSpec>>,
        /// 대화 기록의 모드 (`record_permission_mode`의 답, 없으면 모름)
        record_mode: Mutex<Option<crate::adapter::RecordedMode>>,
        /// `record_permission_mode`를 부른 수
        record_reads: std::sync::atomic::AtomicUsize,
        /// `record_permission_mode`에 받은 `since`들
        record_since: Mutex<Vec<u64>>,
        /// 대화 기록의 길이 (`record_len`의 답, 없으면 모름)
        record_len_now: Mutex<Option<u64>>,
    }
    impl Captured {
        fn sink(&self, i: usize) -> Arc<dyn crate::adapter::AgentSink> {
            self.sinks.lock().unwrap()[i].clone()
        }
        fn spec(&self, i: usize) -> SpawnSpec {
            self.specs.lock().unwrap()[i].clone()
        }
    }
    impl AgentAdapter for Captured {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual", "auto", "acceptEdits", "plan", "bypassPermissions"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            [("manual", "manual"), ("auto", "auto"), ("bypass", "bypassPermissions")]
                .into_iter()
                .map(|(c, m)| porchr_proto::PermissionChoice { choice: c.into(), mode: m.into(), description: String::new(), agent_warning: None })
                .collect()
        }
        fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn crate::adapter::AgentSink>) -> anyhow::Result<Box<dyn crate::adapter::AgentProcess>> {
            sink.event(EventBody::AgentLaunch(porchr_proto::AgentLaunch {
                agent: "claude".into(),
                command: "claude".into(),
                resume: spec.resume,
                args: vec![],
                env_removed: vec![],
                env_passed: vec![],
                mcp_servers: vec![],
                control_requests: vec![],
                porchr_version: None,
                launch_id: None,
                cleared_from: None,
            }));
            self.specs.lock().unwrap().push(spec);
            self.sinks.lock().unwrap().push(sink);
            Ok(Box::new(NullProcess))
        }
        fn record_permission_mode(&self, _: &HistoryScope, _: &str, _: &std::path::Path, since: u64) -> Option<crate::adapter::RecordedMode> {
            self.record_reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.record_since.lock().unwrap().push(since);
            self.record_mode.lock().unwrap().clone()
        }
        fn resume_keeps_permission_mode(&self, mode: &str) -> bool {
            mode == "plan"
        }
        fn record_len(&self, _: &HistoryScope, _: &str, _: &std::path::Path) -> Option<u64> {
            *self.record_len_now.lock().unwrap()
        }
    }

    fn kinds(s: &Session, after: u64) -> Vec<&'static str> {
        s.read_after(after).unwrap().iter().map(|e| e.body.kind()).collect()
    }

    fn turn_end(sink: &Arc<dyn crate::adapter::AgentSink>, agent_session_id: &str, trigger: Option<&str>) {
        sink.conversation(agent_session_id, trigger);
        sink.event(EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
    }

    /// 코어 기록이 끊긴 일 (2026-11-11 07:48): 에이전트 출력(원본 줄·도구 호출·도구 결과·턴 끝, 가운데 `/clear`
    /// 가르기 하나)과 MCP 보드 요청(실행 id로 세션 찾기 → 도구 호출 seq 기다리기)·보드 감시·목록·검색 색인이 한꺼번에 와도 잠금이
    /// 서로 막지 않는다. 30초 안에 모두 끝나지 않으면 교착이다. 스레드가 panic하면 그 panic을 그대로 올린다 (교착으로 가리지 않게),
    /// 서로 기다리는 곳도 30초면 그만둔다
    #[test]
    fn agent_output_and_board_requests_at_once_do_not_lock_up() {
        use std::time::Instant;
        const CALLS: usize = 300;
        let until = Instant::now() + Duration::from_secs(30);
        let waited = move |what: &str| assert!(Instant::now() < until, "{what}를 기다리다 30초가 지났다");
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(MemIndex::default())).unwrap();
        hub.enable_mcp("/bin/porchr".into());
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&a, "첫 질문".into(), &Author::user(None)).unwrap();
        let (sink, launch) = (adapter.sink(0), adapter.spec(0).launch_id);
        let new_id = uuid::Uuid::new_v4().to_string();
        let tool = |i: usize| format!("toolu_{i:04}");
        // 실제 claude처럼: MCP 요청은 그 도구 호출이 나온 뒤에 오고(`emitted`), 보드 도구의 결과는 MCP 답(`answered`) 뒤에 나온다.
        // 답을 기다리는 동안에도 원본 줄과 다른 도구의 결과는 계속 나온다 (07:48에 Bash 결과 둘과 보드 요청이 같이 왔다)
        let emitted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        // 에이전트 출력: 도구 호출마다 원본 줄 둘, tool_call, 결과. 30번마다 턴 끝과 다음 질문, 가운데에서 `/clear`로 가른다
        let mut threads = vec![];
        let (h, s0, k, nid, n, ans) = (hub.clone(), a.clone(), sink.clone(), new_id.clone(), emitted.clone(), answered.clone());
        threads.push(("agent", std::thread::spawn(move || {
            let mut cur = s0;
            for i in 0..CALLS {
                let id = tool(i);
                k.raw(crate::adapter::RawIo::Out(format!(r#"{{"type":"assistant","tool":"{id}"}}"#).as_bytes()));
                k.event(EventBody::ToolCall(porchr_proto::ToolCall {
                    tool_call_id: id.clone(),
                    title: "mcp__porchr__board_add".into(),
                    name: Some("mcp__porchr__board_add".into()),
                    kind: None,
                    status: None,
                    content: vec![],
                    locations: vec![],
                    raw_input: None,
                    raw_output: None,
                    meta: None,
                }));
                n.store(i + 1, std::sync::atomic::Ordering::SeqCst);
                while i % 5 == 0 && ans.load(std::sync::atomic::Ordering::SeqCst) <= i {
                    waited("MCP 답");
                    k.raw(crate::adapter::RawIo::Out(br#"{"type":"stream_event","event":{"type":"content_block_delta"}}"#));
                    k.event(EventBody::ToolCallUpdate(porchr_proto::ToolCallUpdate { tool_call_id: tool(i.saturating_sub(1)), ..Default::default() }));
                    std::thread::sleep(Duration::from_micros(200));
                }
                k.raw(crate::adapter::RawIo::Out(format!(r#"{{"type":"user","tool_result":"{id}"}}"#).as_bytes()));
                k.event(EventBody::ToolCallUpdate(porchr_proto::ToolCallUpdate {
                    tool_call_id: id,
                    status: Some(porchr_proto::ToolCallStatus::Completed),
                    ..Default::default()
                }));
                if i % 30 == 29 {
                    if i == CALLS / 2 - 1 {
                        turn_end(&k, &nid, Some("clear"));
                        cur = h.resolve(&nid).expect("가른 새 세션");
                    } else {
                        turn_end(&k, &cur.agent_session_id(), None);
                    }
                    h.prompt(&cur, format!("질문 {i}"), &Author::user(None)).unwrap();
                }
            }
        })));

        // MCP 보드 요청: rpc.rs와 같이 실행 id로 지금 세션을 찾고, 도구 호출 자리에 더한다
        let (h, key, ans) = (hub.clone(), a.id.clone(), answered);
        threads.push(("mcp", std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
            for i in (0..CALLS).step_by(5) {
                while emitted.load(std::sync::atomic::Ordering::SeqCst) <= i {
                    waited("도구 호출");
                    std::thread::yield_now();
                }
                let s = h.board_target(&key, Some(&launch), porchr_proto::Lang::En).unwrap();
                let add = BoardAddParams {
                    session_id: key.clone(),
                    kind: porchr_proto::BoardKind::Note,
                    text: format!("항목 {i}"),
                    detail: None,
                    seq: None,
                    tool_call_id: Some(tool(i)),
                    by: Some("agent".into()),
                    launch_id: Some(launch.clone()),
                };
                rt.block_on(h.board_add(&s, add)).unwrap();
                ans.store(i + 1, std::sync::atomic::Ordering::SeqCst);
            }
        })));

        // 보드 감시(1초마다 하는 일)와 UI 쪽 요청
        let (h, s0) = (hub.clone(), a.clone());
        threads.push(("watch", std::thread::spawn(move || {
            for _ in 0..CALLS {
                h.refresh_boards("file");
                let _ = h.list();
                let _ = s0.info();
                let _ = h.board_get(&s0, porchr_proto::Lang::En);
            }
        })));

        // 검색 색인과 찾기
        let (h, s0) = (hub.clone(), a.clone());
        threads.push(("search", std::thread::spawn(move || {
            for _ in 0..CALLS / 3 {
                let _ = s0.index_search();
                let _ = h.search(serde_json::from_value(serde_json::json!({"query": "질문"})).unwrap());
            }
        })));

        while threads.iter().any(|(_, t)| !t.is_finished()) {
            if Instant::now() > until + Duration::from_secs(1) {
                let stuck: Vec<&str> = threads.iter().filter(|(_, t)| !t.is_finished()).map(|(name, _)| *name).collect();
                panic!("교착: 30초 안에 끝나지 않았다 {stuck:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for (name, t) in threads {
            if let Err(e) = t.join() {
                eprintln!("{name} 스레드가 panic했다");
                std::panic::resume_unwind(e);
            }
        }
        // MCP 요청은 모두 들어갔다 (`/clear` 앞 세션과 새 세션의 보드에 나뉜다)
        let b = hub.resolve(&new_id).unwrap();
        let items = a.board_get().unwrap().items.len() + b.board_get().unwrap().items.len();
        assert_eq!(items, CALLS / 5);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// porchr#8: `/clear`로 가른 새 세션에 앞 턴의 응답 길이가 가지 않는다. 프로세스가 넘어간 뒤의 값은 새 세션에만
    #[test]
    fn turn_progress_does_not_cross_a_clear_split() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&a, "첫 질문".into(), &Author::user(None)).unwrap();
        let sink = adapter.sink(0);
        turn_end(&sink, &a.id, None);
        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        sink.turn_progress(120);
        assert_eq!(a.turn_chars(), Some(120));
        let new_id = uuid::Uuid::new_v4().to_string();
        turn_end(&sink, &new_id, Some("clear"));
        let b = hub.resolve(&new_id).expect("새 세션");
        assert_eq!((a.turn_chars(), b.turn_chars()), (None, None), "앞 턴의 값은 어디에도 남지 않는다");
        sink.turn_progress(5);
        assert_eq!(b.turn_chars(), None, "쉬는 새 세션에 온 값은 버린다");
        hub.prompt(&b, "다음 질문".into(), &Author::user(None)).unwrap();
        sink.turn_progress(7);
        assert_eq!((a.turn_chars(), b.turn_chars()), (None, Some(7)), "프로세스가 넘어간 새 세션에만");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 설정 `[board] enabled = false`: 띄울 때 MCP 서버에 `--no-board`, 묻지 않는 도구·도구 목록·안내 글에 보드가 없다 (세션 조율·흐름은
    /// 그대로). 설정은 띄울 때마다 읽는다: 코어를 다시 띄우지 않아도 다음에 띄우는 claude부터
    #[test]
    fn board_off_launches_without_board_tools() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        hub.enable_mcp("/bin/porchr".into());
        let on = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&on, "첫 질문".into(), &Author::user(None)).unwrap();
        let m = adapter.spec(0).mcp.expect("porchr MCP 서버");
        assert!(!m.args.iter().any(|a| a == "--no-board") && m.allowed_tools[0] == "board_read" && m.tools[0].name == "board_read");
        std::fs::write(&paths.config, "[board]\nenabled = false\n").unwrap();
        let off = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&off, "첫 질문".into(), &Author::user(None)).unwrap();
        let m = adapter.spec(1).mcp.expect("보드를 꺼도 세션 조율·흐름 도구는 붙인다");
        assert_eq!(m.args.last().map(String::as_str), Some("--no-board"), "{:?}", m.args);
        assert_eq!(m.allowed_tools, ["session_list", "session_wait", "flow_handoff"]);
        assert_eq!(m.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["session_list", "session_spawn", "session_send", "session_wait", "flow_handoff"]);
        let ins = m.instructions.unwrap();
        assert!(ins.starts_with("porchr sessions:") && ins.contains("porchr flow:") && !ins.contains("context board"), "{ins}");
        assert!(!paths.state.join("sessions").join(&off.id).join("board.md").exists());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn clear_splits_at_the_turn_end_into_a_new_session_that_gets_the_process() {
        use porchr_proto::{SessionStatePatch, ValueOrigin};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        hub.enable_mcp("/bin/porchr".into());
        let a = hub.create_with_spec("claude", cwd.to_str().unwrap(), Some("auto".into()), Some("opus".into()), None, None).unwrap();
        hub.prompt(&a, "첫 질문".into(), &Author::user(None)).unwrap();
        let spec = adapter.spec(0);
        assert_eq!((spec.agent_session_id.as_str(), spec.resume), (a.id.as_str(), false), "처음은 세션 id로 새 대화");
        let mcp_args = &spec.mcp.as_ref().expect("porchr MCP 서버").args;
        assert!(mcp_args.windows(2).any(|w| w[0] == "--launch" && w[1] == spec.launch_id), "MCP 서버에 실행 id: {mcp_args:?}");
        let sink = adapter.sink(0);
        sink.event(EventBody::SessionState(SessionStatePatch { model: Some("opus".into()), tools: Some(9), ..Default::default() }));
        turn_end(&sink, &a.id, None);
        assert_eq!(hub.list().len(), 1, "대화 id가 같으면 가르지 않는다");
        hub.rename(&a, Some("앞 세션 이름".into()), &Author::user(None)).unwrap();

        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        let before = a.last_seq();
        let new_id = uuid::Uuid::new_v4().to_string();
        sink.event(EventBody::SessionState(SessionStatePatch { model: Some("opus".into()), ..Default::default() }));
        turn_end(&sink, &new_id, Some("clear"));

        let b = hub.resolve(&new_id).expect("새 세션: id는 에이전트의 새 대화 id");
        assert!(b.has_process() && !a.has_process(), "도는 프로세스가 넘어갔다");
        assert_eq!((a.state(), b.state()), (SessionState::Exited, SessionState::Idle));
        let (ai, bi) = (a.info(), b.info());
        assert_eq!((ai.cleared_to.clone(), bi.cleared_from.as_deref()), (vec![new_id.clone()], Some(a.id.as_str())));
        assert_eq!((bi.cwd.as_str(), bi.agent.as_str(), bi.title.as_deref(), bi.started), (ai.cwd.as_str(), "claude", None, true));
        assert_eq!((bi.title_source, ai.title.as_deref()), (None, Some("앞 세션 이름")), "새 세션은 사용자가 바꾼 이름을 이어받지 않는다");
        assert_eq!(b.permission_mode(), (Some("auto".into()), Some(ValueOrigin::Session)), "권한 모드를 이어받는다");
        assert_eq!((bi.spec.as_ref().and_then(|x| x.model.as_deref()), bi.spec.as_ref().and_then(|x| x.model_origin)), (Some("opus"), Some(ValueOrigin::Session)), "agent spec도 (같은 프로세스)");
        // `/clear` 턴은 통째로 앞 세션에, 그 끝에 이어짐
        assert_eq!(kinds(&a, before), ["session_state", "turn_ended", "session_state", "session_cleared", "session_state"]);
        let ev = b.read_after(0).unwrap();
        assert_eq!(ev.iter().map(|e| e.body.kind()).collect::<Vec<_>>(), ["session_cleared", "agent_launch", "session_state", "session_state"]);
        assert!(matches!(&ev[0].body, EventBody::SessionCleared(c) if c.cleared_from.as_deref() == Some(a.id.as_str()) && c.trigger.as_deref() == Some("clear")));
        assert!(matches!(&ev[1].body, EventBody::AgentLaunch(l) if l.cleared_from.as_deref() == Some(a.id.as_str()) && l.launch_id.as_deref() == Some(spec.launch_id.as_str())));
        assert!(matches!(&ev[2].body, EventBody::SessionState(p) if p.model.as_deref() == Some("opus") && p.tools == Some(9) && p.state.is_none()), "머리줄을 채울 에이전트 상태");
        let a_tail = a.read_after(before).unwrap();
        assert!(a_tail.iter().any(|e| matches!(&e.body, EventBody::SessionCleared(c) if c.cleared_to.as_deref() == Some(new_id.as_str()))));
        // 목록 알림: 새 세션이 앞 세션의 이어짐보다 먼저
        let mut seen = vec![];
        while let Ok(c) = changes.try_recv() {
            if let SessionChange::Updated(i) = c {
                seen.push((i.session_id.clone(), i.cleared_to.len()));
            }
        }
        let first_b = seen.iter().position(|(id, _)| *id == new_id).unwrap();
        let a_cleared = seen.iter().position(|(id, n)| *id == a.id && *n == 1).unwrap();
        assert!(first_b < a_cleared, "{seen:?}");

        // 그 뒤의 원본·이벤트는 새 세션에. 새 세션 원본은 넘어온 실행의 머리줄부터
        sink.raw(crate::adapter::RawIo::Out(br#"{"type":"after_clear"}"#));
        let raw_b = std::fs::read_to_string(b.dir().join("raw.jsonl")).unwrap();
        let header: serde_json::Value = serde_json::from_str(raw_b.lines().next().unwrap()).unwrap();
        assert_eq!((header["dir"].as_str(), header["clearedFrom"].as_str(), header["launchId"].as_str()), (Some("run"), Some(a.id.as_str()), Some(spec.launch_id.as_str())));
        assert!(raw_b.contains("after_clear") && !std::fs::read_to_string(a.dir().join("raw.jsonl")).unwrap().contains("after_clear"));
        let raw_a = std::fs::read_to_string(a.dir().join("raw.jsonl")).unwrap();
        assert!(raw_a.lines().next().unwrap().contains(&spec.launch_id), "앞 세션 머리줄에도 실행 id");

        // MCP 보드 요청: 실행 id로 그 프로세스가 지금 붙은 세션에. UI 요청은 받은 id 그대로
        let en = porchr_proto::Lang::En;
        assert_eq!(hub.board_target(&a.id, Some(&spec.launch_id), en).unwrap().id, b.id);
        assert_eq!(hub.board_target(&a.id, None, en).unwrap().id, a.id);
        assert_eq!(hub.board_target(&a.id, Some("모르는 실행"), en).unwrap().id, a.id);
        // 그 프로세스의 세션을 지우는 중이면 없는 세션이다: 띄울 때의 세션(앞 세션)에 적지 않는다
        let listed = hub.sessions.lock().unwrap().remove(&b.id).unwrap();
        assert_eq!(hub.board_target(&a.id, Some(&spec.launch_id), en).err().map(|e| e.code), Some(code::SESSION_NOT_FOUND));
        hub.sessions.lock().unwrap().insert(b.id.clone(), listed);

        // 새 세션의 질문은 넘어온 프로세스로 (다시 띄우지 않는다)
        hub.prompt(&b, "새 대화의 첫 질문".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.specs.lock().unwrap().len(), 1);
        assert_eq!(b.info().title, None, "첫 글은 이름이 되지 않는다 (CLI 제목만)");
        turn_end(&sink, &new_id, None);
        assert_eq!(hub.list().len(), 2);
        // 앞 세션으로 돌아가 보내면 앞 대화를 잇는 새 프로세스
        hub.prompt(&a, "앞 대화로".into(), &Author::user(None)).unwrap();
        let again = adapter.spec(1);
        assert_eq!((again.agent_session_id.as_str(), again.resume), (a.id.as_str(), true));
        assert_eq!(hub.board_target(&a.id, Some(&again.launch_id), en).unwrap().id, a.id);
        // 프로세스가 끝나면 그 실행은 잊는다
        sink.exited(Some(0));
        assert!(!b.has_process());
        assert_eq!(hub.board_target(&a.id, Some(&spec.launch_id), en).unwrap().id, a.id);

        // 저장: 코어가 다시 떠도 같다
        drop(hub);
        let ma = store::read_meta(a.dir()).unwrap();
        let mb = store::read_meta(b.dir()).unwrap();
        assert_eq!((ma.cleared_to, ma.agent_session_id.as_deref()), (vec![new_id.clone()], Some(a.id.as_str())));
        assert_eq!((mb.cleared_from.as_deref(), mb.agent_session_id.as_deref(), mb.started), (Some(a.id.as_str()), Some(new_id.as_str()), true));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 어느 세션의 `rate_limit`이든 에이전트마다 가장 최근 값으로 모은다. 값이 다를 때만 `usage.changed`, `/clear`로 가른
    /// 새 세션에 다시 내는 앞 세션의 값은 받은 값이 아니라 모으지 않는다. 코어가 다시 떠도 남는다 (`usage.json`).
    /// 가른 새 세션의 머리줄: 모델 표시 이름은 그 모델의 것 (이름 없는 모델로 바뀌었으면 앞 이름을 넘기지 않는다)
    #[test]
    fn usage_is_collected_from_every_session_and_the_clear_copy_is_silent() {
        use porchr_proto::{RateLimit, SessionStatePatch};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        let usage_changes = |rx: &mut broadcast::Receiver<SessionChange>| -> Vec<porchr_proto::rpc::AgentUsage> {
            std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|c| if let SessionChange::Usage(u) = c { Some(*u) } else { None }).collect()
        };
        let rate = |five: f64| RateLimit { status: Some("allowed".into()), five_hour: Some(five), ..Default::default() };
        assert!(hub.usage().agents.is_empty());
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&a, "하나".into(), &Author::user(None)).unwrap();
        hub.prompt(&b, "둘".into(), &Author::user(None)).unwrap();
        let (sa, sb) = (adapter.sink(0), adapter.sink(1));
        sa.event(EventBody::RateLimit(rate(0.1)));
        let got = usage_changes(&mut changes);
        assert_eq!(got.iter().map(|u| (u.agent.as_str(), u.session_id.as_str(), u.rate_limit.five_hour)).collect::<Vec<_>>(), [("claude", a.id.as_str(), Some(0.1))]);
        let a_ts = a.read_after(0).unwrap().iter().rev().find(|e| e.body.kind() == "rate_limit").unwrap().ts;
        assert_eq!(got[0].ts, a_ts, "받은 때 = 그 이벤트의 ts");
        sb.event(EventBody::RateLimit(rate(0.1)));
        assert!(usage_changes(&mut changes).is_empty(), "같은 값이면 알리지 않는다");
        assert_eq!(hub.usage().agents[0].session_id, b.id, "받은 때·세션은 고친다");
        sb.event(EventBody::RateLimit(rate(0.2)));
        assert_eq!(usage_changes(&mut changes).len(), 1);
        // b에서 /clear: 새 세션에 사용률을 다시 내지만 알리지 않는다. 모델이 이름 없는 모델로 바뀌었으면 이름을 넘기지 않는다
        sb.event(EventBody::SessionState(SessionStatePatch { model: Some("claude-opus-5-5".into()), model_name: Some("Opus 5.5".into()), ..Default::default() }));
        sb.event(EventBody::SessionState(SessionStatePatch { model: Some("claude-x".into()), ..Default::default() }));
        turn_end(&sb, &b.id, None);
        hub.prompt(&b, "/clear".into(), &Author::user(None)).unwrap();
        let new_id = uuid::Uuid::new_v4().to_string();
        turn_end(&sb, &new_id, Some("clear"));
        let c = hub.resolve(&new_id).expect("가른 새 세션");
        let ev = c.read_after(0).unwrap();
        assert!(ev.iter().any(|e| matches!(&e.body, EventBody::RateLimit(r) if *r == rate(0.2))), "앞 세션의 사용률을 다시 낸다");
        let state = ev.iter().find_map(|e| if let EventBody::SessionState(p) = &e.body { Some(p.clone()) } else { None }).unwrap();
        assert_eq!((state.model.as_deref(), state.model_name.as_deref()), (Some("claude-x"), None), "이름 없는 모델로 바뀌면 앞 이름을 지운다");
        assert!(usage_changes(&mut changes).is_empty(), "/clear의 다시 내기는 같은 값");
        assert_eq!(hub.usage().agents[0].session_id, b.id, "다시 내기는 받은 값이 아니다: 받은 세션은 b 그대로");
        // 코어가 다시 떠도 남는다: 내용이 마지막으로 바뀐 때의 값·세션
        drop((sa, sb, c, a, b));
        drop(hub);
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let u = hub.usage();
        assert_eq!(u.agents.len(), 1);
        assert_eq!((u.agents[0].rate_limit.five_hour, u.agents[0].agent.as_str()), (Some(0.2), "claude"));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// `/clear` 가르기가 새 세션에 다시 내는 앞 세션의 사용률은 받은 값이 아니다. A가 옛 값, B가 새 값을 알린 뒤
    /// A에서 `/clear`(API 호출 없음)해도 `usage.get`·`usage.json`은 B의 새 값 그대로, 알림도 없다
    #[test]
    fn clear_copy_does_not_roll_back_newer_usage() {
        use porchr_proto::RateLimit;
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        let rate = |five: f64| RateLimit { status: Some("allowed".into()), five_hour: Some(five), ..Default::default() };
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&a, "하나".into(), &Author::user(None)).unwrap();
        hub.prompt(&b, "둘".into(), &Author::user(None)).unwrap();
        let (sa, sb) = (adapter.sink(0), adapter.sink(1));
        sa.event(EventBody::RateLimit(rate(0.1)));
        turn_end(&sa, &a.id, None);
        sb.event(EventBody::RateLimit(rate(0.4)));
        let before = hub.usage();
        assert_eq!((before.agents[0].rate_limit.five_hour, before.agents[0].session_id.as_str()), (Some(0.4), b.id.as_str()));
        while changes.try_recv().is_ok() {}
        // A에서 /clear: 가른 새 세션 맨 앞에 A의 옛 0.1을 다시 낸다 (머리줄을 채우려고)
        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        let new_id = uuid::Uuid::new_v4().to_string();
        turn_end(&sa, &new_id, Some("clear"));
        let c = hub.resolve(&new_id).expect("가른 새 세션");
        assert!(c.read_after(0).unwrap().iter().any(|e| matches!(&e.body, EventBody::RateLimit(r) if *r == rate(0.1))), "새 세션 머리줄에는 앞 세션의 값");
        let notes: Vec<Option<f64>> =
            std::iter::from_fn(|| changes.try_recv().ok()).filter_map(|c| if let SessionChange::Usage(u) = c { Some(u.rate_limit.five_hour) } else { None }).collect();
        assert!(notes.is_empty(), "다시 내기는 받은 값이 아니라 알리지 않는다: {notes:?}");
        assert_eq!(hub.usage(), before, "usage.get은 B의 새 값·때·세션 그대로");
        let saved: porchr_proto::rpc::UsageResult = serde_json::from_slice(&std::fs::read(paths.state.join("usage.json")).unwrap()).unwrap();
        assert_eq!(saved, before, "usage.json도");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 세션 정보 창이 보이는 에이전트 대화 id: 띄우기 전에는 없고, 처음 띄우면 세션 id, 에이전트가 대화 id를 바꿨으면(가르지 못했을 때) 그 id
    #[test]
    fn session_info_carries_the_agent_conversation_id() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let s = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        assert_eq!(s.info().agent_session_id, None, "아직 띄우지 않았다");
        assert!(serde_json::to_value(s.info()).unwrap().get("agentSessionId").is_none(), "없으면 보내지 않는다");
        hub.prompt(&s, "질문".into(), &Author::user(None)).unwrap();
        assert_eq!(s.info().agent_session_id.as_deref(), Some(s.id.as_str()), "처음 띄우면 세션 id");
        s.set_agent_session_id("other-conversation");
        assert_eq!(serde_json::to_value(s.info()).unwrap()["agentSessionId"], "other-conversation");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_new_conversation_id_that_is_taken_is_kept_without_a_split() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let other = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        turn_end(&adapter.sink(0), &other.id, Some("clear"));
        assert_eq!(hub.list().len(), 2, "이미 있는 세션 id면 가르지 않는다");
        assert!(a.has_process());
        assert_eq!(a.agent_session_id(), other.id, "다음에 띄우면 그 대화로 이어간다");
        turn_end(&adapter.sink(0), "../밖", None);
        assert_eq!(hub.list().len(), 2, "세션 id로 쓸 수 없는 글");
        assert!(!paths.sessions_dir().join("../밖").exists());
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 첫 글이 `/clear`면 Claude는 앞 대화를 남기지 않는다 (실제 claude 2.1.322): 앞 세션은 다음에 이어가지 않고 그 id로 새로 연다
    #[test]
    fn a_session_whose_first_prompt_was_clear_starts_fresh_next_time() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        let new_id = uuid::Uuid::new_v4().to_string();
        turn_end(&adapter.sink(0), &new_id, Some("clear"));
        let b = hub.resolve(&new_id).unwrap();
        assert!(b.started(), "새 세션의 대화는 Claude가 /clear 때 남긴다: 이어간다");
        assert!(!a.started() && a.state() == SessionState::Idle, "앞 세션은 띄운 적 없는 세션으로");
        assert_eq!(a.permission_mode().0.as_deref(), Some("manual"), "정한 모드는 그대로");
        hub.prompt(&a, "다시".into(), &Author::user(None)).unwrap();
        let again = adapter.spec(1);
        assert_eq!((again.agent_session_id.as_str(), again.resume), (a.id.as_str(), false), "그 id로 새로 연다 (--session-id)");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 가르는 사이 앞 세션을 지웠으면 가르지 않는다: 프로세스는 앞 세션에 남아 지우기가 끝낸다
    #[test]
    fn no_split_when_the_old_session_is_being_deleted() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.prompt(&a, "질문".into(), &Author::user(None)).unwrap();
        turn_end(&adapter.sink(0), &a.id, None);
        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        // 지우기는 먼저 지우는 중으로 표시한다 (Hub::delete, porchr#25)
        hub.mark_deleting(&a, porchr_proto::rpc::DeleteChildren::With).unwrap();
        let new_id = uuid::Uuid::new_v4().to_string();
        turn_end(&adapter.sink(0), &new_id, Some("clear"));
        assert!(hub.list().len() == 1 && hub.resolve(&new_id).is_err(), "새 세션이 목록에 없다");
        assert!(!paths.sessions_dir().join(&new_id).exists(), "만들다 만 폴더도 남기지 않는다");
        assert!(a.has_process(), "프로세스는 앞 세션에 남는다 (지우기가 끝낸다)");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// sub에서 `/clear`: 새 세션도 같은 main의 sub. 그 main을 지우는 중이면 새 세션은 main
    #[test]
    fn clear_in_a_sub_keeps_the_parent_unless_the_main_is_gone() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let cwd = cwd.to_str().unwrap();
        let main = hub.create("claude", cwd, None).unwrap();
        let new_session_of = |sub: &Arc<Session>, n: usize| {
            hub.prompt(sub, "/clear".into(), &Author::user(None)).unwrap();
            let new_id = uuid::Uuid::new_v4().to_string();
            turn_end(&adapter.sink(n), &new_id, Some("clear"));
            hub.resolve(&new_id).expect("새 세션")
        };
        let sub = hub.create_in("claude", cwd, None, Some(&main.id)).unwrap();
        let b = new_session_of(&sub, 0);
        assert_eq!(b.parent_id().as_deref(), Some(main.id.as_str()), "같은 main의 sub");
        assert_eq!(store::read_meta(b.dir()).unwrap().parent_session_id.as_deref(), Some(main.id.as_str()));
        let sub2 = hub.create_in("claude", cwd, None, Some(&main.id)).unwrap();
        // main만 지우기를 받았다 (porchr#25: main은 지우는 중으로 목록에 남고, sub는 곧 main으로 올린다)
        hub.mark_deleting(&main, porchr_proto::rpc::DeleteChildren::Orphan).unwrap();
        let c = new_session_of(&sub2, 1);
        assert_eq!(c.parent_id(), None, "main이 없으면 새 세션은 main");
        assert_eq!(store::read_meta(c.dir()).unwrap().parent_session_id, None);
        assert_eq!(hub.create("claude", cwd, None).unwrap().parent_id(), None, "/clear 밖의 새 세션은 main");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// porchr#25: 같이 지우기는 main과 sub를 한 잠금 안에서 지우는 중으로 표시한다 (목록에는 남는다). 차례를 기다리는 sub가
    /// 그사이 `/clear`로 갈려도 새 세션(새 main)이 생기지 않고, 지우는 중인 main 아래에는 sub를 만들지 못한다. main만 지우기는 sub를 둔다
    #[test]
    fn deleting_with_subs_marks_them_at_once_so_clear_cannot_split_one() {
        use porchr_proto::rpc::DeleteChildren;
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let cwd = cwd.to_str().unwrap();
        let main = hub.create("claude", cwd, None).unwrap();
        let a = hub.create_in("claude", cwd, None, Some(&main.id)).unwrap();
        // 만든 차례는 만든 시각(밀리초)으로 센다: 같은 밀리초에 만들면 차례가 없다
        std::thread::sleep(std::time::Duration::from_millis(3));
        let b = hub.create_in("claude", cwd, None, Some(&main.id)).unwrap();
        hub.prompt(&b, "/clear".into(), &Author::user(None)).unwrap();
        let subs = hub.mark_deleting(&main, DeleteChildren::With).unwrap();
        assert_eq!(subs.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), vec![a.id.clone(), b.id.clone()], "만든 차례");
        assert!(hub.list().iter().all(|i| i.deleting) && hub.list().len() == 3, "main과 sub 모두 지우는 중으로 목록에 남는다");
        let new_id = uuid::Uuid::new_v4().to_string();
        turn_end(&adapter.sink(0), &new_id, Some("clear"));
        assert!(hub.list().len() == 3 && hub.resolve(&new_id).is_err(), "지우는 중인 sub는 가르지 않는다");
        assert!(b.has_process(), "프로세스는 그 sub에 남는다 (지우기가 끝낸다)");
        let e = hub.create_in("claude", cwd, None, Some(&main.id)).err().expect("만들지 않는다");
        assert_eq!(e.code, code::SESSION_DELETING, "지우는 중인 main 아래에는 sub를 만들지 않는다: {}", e.message);
        assert_eq!(hub.list().len(), 3);
        // main만: sub는 지우는 중이 아니다
        let main2 = hub.create("claude", cwd, None).unwrap();
        let c = hub.create_in("claude", cwd, None, Some(&main2.id)).unwrap();
        assert_eq!(hub.mark_deleting(&main2, DeleteChildren::Orphan).unwrap().len(), 1);
        assert!(hub.list().iter().any(|i| i.session_id == c.id && !i.deleting));
        assert_eq!(hub.mark_deleting(&main2, DeleteChildren::With).err().map(|e| e.code), Some(code::SESSION_DELETING), "두 번 지우지 않는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 그 세션이 마지막으로 알린 `launchPermissionMode` (알린 것이 없으면 None)
    fn announced_launch_mode(changes: &mut broadcast::Receiver<SessionChange>, id: &str) -> Option<Option<porchr_proto::EffectiveMode>> {
        let mut last = None;
        while let Ok(c) = changes.try_recv() {
            if let SessionChange::Updated(i) = c {
                if i.session_id == id {
                    last = Some(i.launch_permission_mode);
                }
            }
        }
        last
    }

    /// 아직 권한 모드를 정하지 않은 세션은 지금 처음 띄우면 넘길 모드와 그 출처를 보인다 (`launchPermissionMode`, 띄울 때와 같은 길:
    /// 설정 파일 → 처음 실행 답, 모르는 모드·읽지 못하는 설정 파일은 띄우지 않으니 없다). 답·설정 파일이 바뀌면 다시 알린다.
    /// sub는 부모가 정했으면 부모의 모드. 정한 세션은 없다
    #[test]
    fn an_undecided_session_shows_the_mode_it_would_launch_with() {
        use porchr_proto::{EffectiveMode, SetupSetParams, ValueOrigin};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let cwd = cwd.to_str().unwrap();
        let mode = |m: &str, origin| Some(EffectiveMode { mode: m.into(), origin });
        let config = |mode: &str| {
            std::fs::write(&paths.config, format!("[claude]\ndefault_permission_mode = \"{mode}\"\n")).unwrap();
            hub.reload_spec_defaults();
        };
        let main = hub.create("claude", cwd, None).unwrap();
        assert_eq!(main.info().launch_permission_mode, None, "설정 값도 답도 없으면 넘기지 않는다 (CLI 자기 설정)");
        let mut changes = hub.changes_tx.subscribe();
        hub.setup_set(SetupSetParams { agent: "claude".into(), choice: "auto".into() }).unwrap();
        assert_eq!(main.info().launch_permission_mode, mode("auto", ValueOrigin::Setup), "처음 실행 답");
        assert_eq!(announced_launch_mode(&mut changes, &main.id), Some(mode("auto", ValueOrigin::Setup)), "답이 바뀌면 다시 알린다");
        config("manual");
        assert_eq!(main.info().launch_permission_mode, mode("manual", ValueOrigin::Config), "설정 파일이 답보다 먼저");
        assert_eq!(announced_launch_mode(&mut changes, &main.id), Some(mode("manual", ValueOrigin::Config)), "설정 파일이 바뀌면 다시 알린다");
        config("yolo");
        assert_eq!(main.info().launch_permission_mode, None, "모르는 모드는 띄울 때 거절한다");
        assert_eq!(announced_launch_mode(&mut changes, &main.id), Some(None));
        config("manual");
        std::fs::write(&paths.config, "[claude]\nnope = 1\n").unwrap();
        hub.reload_spec_defaults();
        assert_eq!(main.info().launch_permission_mode, None, "읽지 못하는 설정 파일도 띄우지 않는다");
        config("manual");
        // sub: 부모가 아직이면 같은 순서로, 부모가 정했으면 부모의 모드 (그 뒤 설정 파일이 바뀌어도)
        let sub = hub.create_in("claude", cwd, None, Some(&main.id)).unwrap();
        assert!(sub.permission_undecided());
        assert_eq!(sub.info().launch_permission_mode, mode("manual", ValueOrigin::Config));
        hub.prompt(&main, "먼저".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.spec(0).permission_mode.as_deref(), Some("manual"));
        assert_eq!(main.info().launch_permission_mode, None, "정한 세션은 없다");
        config("auto");
        assert_eq!(hub.create("claude", cwd, None).unwrap().info().launch_permission_mode, mode("auto", ValueOrigin::Config), "새 main은 지금 설정 파일");
        assert_eq!(sub.info().launch_permission_mode, mode("manual", ValueOrigin::Config), "sub는 부모가 정한 모드");
        assert!(hub.list().iter().any(|i| i.session_id == sub.id && i.launch_permission_mode == mode("manual", ValueOrigin::Config)), "목록에도");
        hub.prompt(&sub, "sub".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.spec(1).permission_mode.as_deref(), Some("manual"), "띄울 때도 그 모드");
        assert_eq!(sub.info().launch_permission_mode, None);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 부모가 세션 안에서 모드를 바꾸면 아직 정하지 않은 sub가 띄울 때의 모드도 그것 (출처 agent): 코어가 맞추고 바뀌었을 때만 다시 알린다
    #[test]
    fn an_undecided_sub_follows_the_mode_its_parent_changed_in_the_session() {
        use porchr_proto::{EffectiveMode, SessionStatePatch, ValueOrigin};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let cwd = cwd.to_str().unwrap();
        std::fs::write(&paths.config, "[claude]\ndefault_permission_mode = \"manual\"\n").unwrap();
        hub.reload_spec_defaults();
        let main = hub.create("claude", cwd, None).unwrap();
        let sub = hub.create_in("claude", cwd, None, Some(&main.id)).unwrap();
        hub.prompt(&main, "먼저".into(), &Author::user(None)).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        adapter.sink(0).event(EventBody::SessionState(SessionStatePatch { permission_mode: Some("auto".into()), ..Default::default() }));
        hub.refresh_sub_launch_modes();
        let changed = Some(EffectiveMode { mode: "auto".into(), origin: ValueOrigin::Agent });
        assert_eq!(sub.info().launch_permission_mode, changed);
        assert_eq!(announced_launch_mode(&mut changes, &sub.id), Some(changed.clone()), "바뀌면 다시 알린다");
        hub.refresh_sub_launch_modes();
        assert_eq!(announced_launch_mode(&mut changes, &sub.id), None, "그대로면 알리지 않는다");
        hub.prompt(&sub, "sub".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.spec(1).permission_mode.as_deref(), Some("auto"), "띄울 때도 그 모드");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 부모가 모드를 정하기 전에 sub가 먼저 뜨면, sub가 정한 모드를 부모에게도 적는다. 그 뒤 설정이 바뀌어도 부모는 같은 모드로
    #[test]
    fn a_sub_that_launches_first_decides_the_mode_for_its_parent_too() {
        use porchr_proto::ValueOrigin;
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let cwd = cwd.to_str().unwrap();
        let main = hub.create("claude", cwd, None).unwrap();
        let sub = hub.create_in("claude", cwd, None, Some(&main.id)).unwrap();
        let other = hub.create("claude", cwd, None).unwrap();
        std::fs::write(&paths.config, "[claude]\ndefault_permission_mode = \"auto\"\n").unwrap();
        hub.prompt(&sub, "먼저".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.spec(0).permission_mode.as_deref(), Some("auto"));
        assert_eq!(main.permission_mode(), (Some("auto".into()), Some(ValueOrigin::Config)), "부모에게도 적었다");
        assert!(!main.started() && !main.permission_undecided());
        assert_eq!(store::read_meta(main.dir()).unwrap().permission_mode.as_deref(), Some("auto"), "session.json에도");
        std::fs::write(&paths.config, "[claude]\ndefault_permission_mode = \"manual\"\n").unwrap();
        hub.prompt(&main, "나중".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.spec(1).permission_mode.as_deref(), Some("auto"), "설정이 바뀌어도 부모는 sub와 같은 모드로");
        hub.prompt(&other, "다른 main".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.spec(2).permission_mode.as_deref(), Some("manual"), "가족 밖의 main은 그때의 설정");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 정한 모드가 없는 세션: 처음에는 모드를 넘기지 않는다. 같은 대화를 이어 띄울 때 한 프로세스 안에서 모드를 바꾼 적이 있으면 CLI가
    /// 마지막으로 알린 모드를 넘긴다 (출처 agent, 정한 모드는 어댑터에 주지 않는다. 기록의 마지막 질문 줄과 같은 모드여도: CLI는 plan만 잇는다).
    /// 닫은 사이 porchr 밖에서 바꾼 모드가 기록에 있으면 그것을 넘기고 그 뒤로는 바꾼 모드처럼 잇는다 (bypass는 잇지 않는다). 기록은 porchr가
    /// 본 길이(띄울 때·턴 끝) 뒤만 읽는다. 넘긴 모드를 세션에 정한 모드로 남기지 않는다. 알린 모드가 없으면 기록을 읽지 않는다
    #[test]
    fn an_undecided_session_resumes_with_the_mode_changed_in_it_or_outside() {
        use porchr_proto::{SessionStatePatch, ValueOrigin};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let report = |i: usize, mode: &str| adapter.sink(i).event(EventBody::SessionState(SessionStatePatch { permission_mode: Some(mode.into()), ..Default::default() }));
        let record = |turn: Option<&str>, outside: Option<&str>| {
            *adapter.record_mode.lock().unwrap() = Some(crate::adapter::RecordedMode { turn: turn.map(String::from), outside: outside.map(String::from) })
        };
        let reads = || adapter.record_reads.load(std::sync::atomic::Ordering::SeqCst);
        let since = || adapter.record_since.lock().unwrap().last().copied();
        let len = |n: u64| *adapter.record_len_now.lock().unwrap() = Some(n);
        let launch = |s: &Arc<Session>, i: usize, text: &str| {
            hub.prompt(s, text.into(), &Author::user(None)).unwrap();
            let spec = adapter.spec(i);
            (spec.resume, spec.permission_mode, spec.permission_origin, spec.chosen_permission_mode)
        };
        let end = |s: &Arc<Session>, i: usize| {
            turn_end(&adapter.sink(i), &s.id, None);
            adapter.sink(i).exited(Some(0));
        };
        let passed = |m: &str| (true, Some(m.to_string()), Some(ValueOrigin::Agent), None);
        len(0);
        assert_eq!(launch(&a, 0, "첫"), (false, None, None, None), "정한 모드가 없으면 넘기지 않는다");
        len(100);
        end(&a, 0);
        assert_eq!(launch(&a, 1, "알린 모드 없음"), (true, None, None, None), "알린 모드가 없으면 기록을 읽지 않고 넘기지 않는다");
        assert_eq!((reads(), store::read_meta(a.dir()).unwrap().agent_record_seen), (0, Some(100)), "띄울 때 본 길이를 적는다");
        report(1, "auto");
        len(250);
        end(&a, 1);
        assert_eq!(store::read_meta(a.dir()).unwrap().agent_record_seen, Some(250), "턴이 끝날 때 본 길이를 적는다");
        record(Some("auto"), None);
        assert_eq!(launch(&a, 2, "둘"), (true, None, None, None), "바꾼 적이 없으면 넘기지 않는다 (CLI가 자기 설정 모드로 뜬다)");
        assert_eq!((reads(), since()), (1, Some(250)), "porchr가 본 길이 뒤만 읽는다");
        report(2, "auto");
        assert!(!store::read_meta(a.dir()).unwrap().agent_permission_changed, "띄운 뒤 처음 알린 것은 뜬 모드다");
        report(2, "manual");
        assert!(store::read_meta(a.dir()).unwrap().agent_permission_changed, "한 프로세스 안에서 바뀌었다");
        end(&a, 2);
        record(Some("manual"), None);
        assert_eq!(launch(&a, 3, "셋"), passed("manual"), "세션 안에서 바꾼 모드는 그 모드로 턴이 돌았어도 넘긴다 (CLI는 plan만 잇는다)");
        report(3, "manual");
        report(3, "plan");
        end(&a, 3);
        record(Some("plan"), None);
        assert_eq!(launch(&a, 4, "넷"), (true, None, None, None), "plan으로 턴이 돌았으면 CLI가 기록에서 잇는다");
        report(4, "plan");
        adapter.sink(4).exited(Some(0));
        record(Some("plan"), Some("acceptEdits"));
        let outside = launch(&a, 5, "다섯");
        assert_eq!(outside, passed("acceptEdits"), "닫은 사이 porchr 밖에서 바꾼 모드를 넘긴다 (porchr가 알던 plan은 낡았다)");
        report(5, "acceptEdits");
        adapter.sink(5).exited(Some(0));
        record(Some("plan"), Some("bypassPermissions"));
        assert_eq!(launch(&a, 6, "여섯"), passed("acceptEdits"), "밖에서 고른 bypass는 잇지 않는다: 세션에서 마지막으로 알린 모드");
        adapter.sink(6).exited(Some(0));
        record(None, None);
        assert_eq!(launch(&a, 7, "일곱"), passed("acceptEdits"), "기록을 몰라도 바꾼 모드는 넘긴다");
        assert_eq!(a.permission_mode(), (None, None), "정한 모드로 남기지 않는다");
        assert_eq!(store::read_meta(a.dir()).unwrap().permission_mode, None);
        // 바꾼 적이 없는 세션도 밖에서 바꾼 모드로 띄웠으면 그 뒤로는 세션 안에서 바꾼 모드처럼
        assert_eq!(launch(&b, 8, "b 첫"), (false, None, None, None));
        report(8, "auto");
        end(&b, 8);
        record(Some("auto"), Some("manual"));
        assert_eq!(launch(&b, 9, "b 둘"), passed("manual"), "밖에서 바꾼 모드");
        assert!(store::read_meta(b.dir()).unwrap().agent_permission_changed, "밖에서 바꾼 모드로 띄웠다");
        report(9, "manual");
        end(&b, 9);
        record(Some("manual"), None);
        assert_eq!(launch(&b, 10, "b 셋"), passed("manual"), "그 뒤로는 알린 모드");
        report(10, "manual");
        adapter.sink(10).exited(Some(0));
        record(Some("manual"), Some("someNewMode"));
        assert_eq!(launch(&b, 11, "b 넷"), passed("manual"), "띄우는 인자가 받지 않는 밖의 모드는 밖에서 바꾼 것으로 보지 않는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 정한 모드가 있는 세션도 같은 대화를 이어 띄울 때 닫은 사이 porchr 밖에서 바꾼 모드가 기록에 있으면 그것을 넘긴다 (출처 agent, 정한
    /// 모드는 어댑터에 같이 준다): 그 대화에서 사용자가 마지막으로 고른 모드가 이긴다. 밖의 모드가 정한 모드와 같으면 정한 모드로 (세션 안에서
    /// 바꾼 모드보다 뒤에 골랐다). 밖에서 고른 bypass와 띄우는 인자가 받지 않는 모드는 보지 않는다 (세션 안에서 바꾼 모드, 없으면 정한 모드).
    /// 기록은 porchr가 본 길이 뒤만 읽는다. 정한 모드는 그대로 둔다. 새 대화와 알린 모드가 없는 대화는 기록을 읽지 않는다
    #[test]
    fn a_decided_session_resumes_with_the_mode_changed_outside() {
        use porchr_proto::{SessionStatePatch, ValueOrigin};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let report = |i: usize, mode: &str| adapter.sink(i).event(EventBody::SessionState(SessionStatePatch { permission_mode: Some(mode.into()), ..Default::default() }));
        let record = |turn: Option<&str>, outside: Option<&str>| {
            *adapter.record_mode.lock().unwrap() = Some(crate::adapter::RecordedMode { turn: turn.map(String::from), outside: outside.map(String::from) })
        };
        let reads = || adapter.record_reads.load(std::sync::atomic::Ordering::SeqCst);
        let since = || adapter.record_since.lock().unwrap().last().copied();
        let len = |n: u64| *adapter.record_len_now.lock().unwrap() = Some(n);
        let launch = |s: &Arc<Session>, i: usize, text: &str| {
            hub.prompt(s, text.into(), &Author::user(None)).unwrap();
            let spec = adapter.spec(i);
            (spec.resume, spec.permission_mode, spec.permission_origin, spec.chosen_permission_mode)
        };
        let end = |s: &Arc<Session>, i: usize| {
            turn_end(&adapter.sink(i), &s.id, None);
            adapter.sink(i).exited(Some(0));
        };
        let decided = (true, Some("auto".to_string()), Some(ValueOrigin::Session), None);
        let passed = |m: &str| (true, Some(m.to_string()), Some(ValueOrigin::Agent), Some(("auto".to_string(), Some(ValueOrigin::Session))));
        len(0);
        record(None, Some("plan"));
        assert_eq!(launch(&a, 0, "첫"), (false, Some("auto".into()), Some(ValueOrigin::Session), None), "새 대화는 정한 모드");
        assert_eq!(reads(), 0, "새 대화는 기록을 읽지 않는다");
        report(0, "auto");
        len(100);
        end(&a, 0);
        record(Some("auto"), Some("acceptEdits"));
        assert_eq!(launch(&a, 1, "둘"), passed("acceptEdits"), "닫은 사이 porchr 밖에서 바꾼 모드 (정한 auto가 아니다)");
        assert_eq!((reads(), since()), (1, Some(100)), "porchr가 본 길이 뒤만 읽는다");
        assert_eq!(a.permission_mode(), (Some("auto".into()), Some(ValueOrigin::Session)), "정한 모드는 그대로");
        let meta = store::read_meta(a.dir()).unwrap();
        assert_eq!((meta.permission_mode.as_deref(), meta.agent_permission_changed), (Some("auto"), false), "정한 모드도 바꾼 적 없음도 그대로");
        report(1, "acceptEdits");
        len(200);
        end(&a, 1);
        record(Some("acceptEdits"), None);
        assert_eq!(launch(&a, 2, "셋"), passed("acceptEdits"), "그 뒤로는 CLI가 알린 모드 (세션 안에서 바꾼 모드처럼)");
        report(2, "acceptEdits");
        report(2, "plan");
        adapter.sink(2).exited(Some(0));
        record(Some("acceptEdits"), Some("bypassPermissions"));
        assert_eq!(launch(&a, 3, "넷"), passed("plan"), "밖에서 고른 bypass는 잇지 않는다: 세션 안에서 바꾼 모드");
        report(3, "plan");
        adapter.sink(3).exited(Some(0));
        record(Some("plan"), Some("someNewMode"));
        assert_eq!(launch(&a, 4, "다섯"), passed("plan"), "띄우는 인자가 받지 않는 밖의 모드도 보지 않는다");
        report(4, "plan");
        adapter.sink(4).exited(Some(0));
        record(Some("plan"), Some("auto"));
        assert_eq!(launch(&a, 5, "여섯"), decided, "밖에서 정한 모드로 되돌렸으면 정한 모드 (세션 안에서 바꾼 plan보다 뒤에 골랐다)");
        report(5, "auto");
        adapter.sink(5).exited(Some(0));
        record(Some("plan"), None);
        assert_eq!(launch(&a, 6, "일곱"), decided, "그 뒤로도 정한 모드");
        // 알린 모드가 없는 대화 (CLI가 모드를 알리기 전에 끝났다): 기록을 읽지 않는다
        record(Some("auto"), Some("acceptEdits"));
        assert!(!launch(&b, 7, "b 첫").0, "새 대화");
        end(&b, 7);
        let before = reads();
        assert_eq!(launch(&b, 8, "b 둘"), (true, Some("manual".into()), Some(ValueOrigin::Session), None), "알린 모드가 없으면 정한 모드");
        assert_eq!(reads(), before, "기록을 읽지 않는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 정한 모드가 없는 세션에서 모드를 바꾼 뒤 `/clear`로 갈렸다: 새 세션도 바꾼 적이 있는 것으로 이어받아 이어 띄울 때 그 모드를 넘긴다.
    /// 가른 턴 끝에는 앞 세션과 새 세션 둘 다 본 기록 길이를 적는다
    #[test]
    fn a_clear_split_keeps_the_changed_mode_of_an_undecided_session() {
        use porchr_proto::{SessionStatePatch, ValueOrigin};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let report = |mode: &str| adapter.sink(0).event(EventBody::SessionState(SessionStatePatch { permission_mode: Some(mode.into()), ..Default::default() }));
        *adapter.record_len_now.lock().unwrap() = Some(0);
        hub.prompt(&a, "첫".into(), &Author::user(None)).unwrap();
        report("auto");
        report("manual");
        turn_end(&adapter.sink(0), &a.id, None);
        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        *adapter.record_len_now.lock().unwrap() = Some(700);
        let new_id = uuid::Uuid::new_v4().to_string();
        turn_end(&adapter.sink(0), &new_id, Some("clear"));
        let b = hub.resolve(&new_id).expect("갈린 새 세션");
        assert!(b.agent_permission_changed(), "바꾼 적이 있다는 것도 넘어간다");
        assert_eq!(store::read_meta(a.dir()).unwrap().agent_record_seen, Some(700), "가른 턴 끝에 앞 세션의 본 길이도 적는다");
        assert_eq!(store::read_meta(b.dir()).unwrap().agent_record_seen, Some(700));
        adapter.sink(0).exited(Some(0));
        *adapter.record_mode.lock().unwrap() = Some(crate::adapter::RecordedMode { turn: Some("manual".into()), outside: None });
        hub.prompt(&b, "이어서".into(), &Author::user(None)).unwrap();
        let spec = adapter.spec(1);
        assert_eq!((spec.resume, spec.permission_mode.as_deref(), spec.permission_origin), (true, Some("manual"), Some(ValueOrigin::Agent)), "말없이 Claude 설정 모드로 뜨지 않는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 이 칸이 생기기 전에 `/clear`가 섞인 세션은 나누지 않고, 원본의 마지막 대화로 이어간다
    #[test]
    fn old_mixed_sessions_resume_their_last_conversation() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        for (id, raw) in [
            ("aaaa1111-0000-4000-8000-000000000001", vec![("init", "aaaa1111-0000-4000-8000-000000000001"), ("result", "aaaa1111-0000-4000-8000-000000000001"), ("init", "c2"), ("result", "c2"), ("init", "c3")]),
            ("bbbb2222-0000-4000-8000-000000000002", vec![]),
        ] {
            let dir = paths.sessions_dir().join(id);
            let meta = SessionMeta {
                deleting: false,
                format: SESSION_FORMAT,
                session_id: id.into(),
                agent: "claude".into(),
                cwd: cwd.clone(),
                created_ts: 0,
                started: true,
                permission_mode: Some("manual".into()),
                permission_origin: None,
                agent_permission_mode: None,
                agent_permission_changed: false,
                agent_record_seen: None,
                model: None,
                model_origin: None,
                effort: None,
                effort_origin: None,
                spec_decided: Some(false),
                turns: 3,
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
                cleared_from: None,
                cleared_to: vec![],
                parent_session_id: None,
                spawned_by: None,
            };
            store::write_meta(&dir, &meta).unwrap();
            let mut text = String::new();
            for (kind, sid) in raw {
                let msg = match kind {
                    "init" => serde_json::json!({"type": "system", "subtype": "init", "session_id": sid}),
                    _ => serde_json::json!({"type": "result", "subtype": "success", "session_id": sid}),
                };
                text += &serde_json::json!({"ts": 1, "dir": "out", "msg": msg}).to_string();
                text.push('\n');
            }
            std::fs::write(dir.join("raw.jsonl"), text).unwrap();
        }
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let mixed = hub.resolve("aaaa1111").unwrap();
        hub.prompt(&mixed, "이어서".into(), &Author::user(None)).unwrap();
        assert_eq!((adapter.spec(0).agent_session_id.as_str(), adapter.spec(0).resume), ("c2", true), "마지막 턴 끝의 대화");
        assert_eq!(store::read_meta(mixed.dir()).unwrap().agent_session_id.as_deref(), Some("c2"), "한 번 찾아 적는다");
        turn_end(&adapter.sink(0), "c2", None);
        assert_eq!(hub.list().len(), 2, "그 대화를 잇는 동안은 가르지 않는다");
        let plain = hub.resolve("bbbb2222").unwrap();
        hub.prompt(&plain, "이어서".into(), &Author::user(None)).unwrap();
        assert_eq!(adapter.spec(1).agent_session_id, plain.id, "원본에 대화 id가 없으면 세션 id");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// porchr#28: `/clear`로 갈린 세션은 토큰을 따로 센다. `/clear` 턴의 몫(Claude Code는 앞 턴 끝 뒤에 쓴 앞 대화 쪽 몫을 싣는다)은 그 턴 끝을
    /// 남긴 앞 세션에, 갈린 뒤의 턴은 새 세션에. 새 세션은 처음부터 다 센 세션이다
    #[test]
    fn tokens_are_counted_apart_across_a_clear_split() {
        use porchr_proto::{ModelTokens, TurnTokens};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let end = |sink: &Arc<dyn crate::adapter::AgentSink>, conversation: &str, trigger: Option<&str>, n: u64| {
            sink.conversation(conversation, trigger);
            let t = TurnTokens { models: vec![ModelTokens { model: "opus".into(), input_tokens: n, ..Default::default() }], main_loop_only: false };
            sink.event(EventBody::TurnEnded(porchr_proto::TurnEnded { tokens: Some(t), ..porchr_proto::TurnEnded::new("end_turn", false) }));
        };
        let sum = |s: &Session| s.info().tokens.map(|t| (t.turns, t.models[0].input_tokens));
        let a = hub.create("claude", cwd.to_str().unwrap(), Some("auto".into())).unwrap();
        hub.prompt(&a, "첫 질문".into(), &Author::user(None)).unwrap();
        let sink = adapter.sink(0);
        end(&sink, &a.id, None, 10);
        hub.prompt(&a, "/clear".into(), &Author::user(None)).unwrap();
        let new_id = uuid::Uuid::new_v4().to_string();
        end(&sink, &new_id, Some("clear"), 1);
        let b = hub.resolve(&new_id).unwrap();
        assert_eq!((sum(&a), sum(&b)), (Some((2, 11)), None), "/clear 턴의 몫은 앞 세션에");
        hub.prompt(&b, "새 대화".into(), &Author::user(None)).unwrap();
        end(&sink, &new_id, None, 5);
        assert_eq!((sum(&a), sum(&b)), (Some((2, 11)), Some((1, 5))), "갈린 뒤의 턴은 새 세션에만");
        let meta = store::read_meta(b.dir()).unwrap();
        assert!(meta.tokens_filled && meta.tokens.is_some_and(|t| t.turns == 1));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// porchr#28: 토큰 합을 모르던 코어가 쓴 세션(`tokensFilled`가 없다)은 코어가 뜰 때 원본(압축 조각도)에서 그 어댑터의 셈으로 한 번
    /// 세어 쓴다. 그때까지의 이벤트에 든 턴의 몫은 더하지 않는다 (원본으로 셌다). 다시 떠도 두 번 세지 않는다. 셀 길이가 없는 어댑터의 세션은
    /// 그대로, 원본을 읽지 못한 세션은 다음에 다시
    #[test]
    fn old_sessions_count_their_tokens_from_the_raw_records_once() {
        use crate::adapter::RawTokens;
        use porchr_proto::store::RunHeader;
        use porchr_proto::{Event, ModelTokens, TurnTokens};
        /// 시험용 셈: 원본 줄 `{"n": 수}`마다 그 수의 입력 토큰. 새 실행마다 실행 수를 모델 이름에
        #[derive(Default)]
        struct Counter {
            runs: u32,
        }
        impl RawTokens for Counter {
            fn run(&mut self, _: &RunHeader) {
                self.runs += 1;
            }
            fn out(&mut self, msg: &str) -> Option<TurnTokens> {
                let n = serde_json::from_str::<serde_json::Value>(msg).ok()?["n"].as_u64()?;
                Some(TurnTokens { models: vec![ModelTokens { model: format!("run{}", self.runs), input_tokens: n, ..Default::default() }], main_loop_only: false })
            }
        }
        #[derive(Default)]
        struct Counts(Captured);
        impl AgentAdapter for Counts {
            fn name(&self) -> &'static str {
                "claude"
            }
            fn version(&self) -> &'static str {
                "1"
            }
            fn permission_modes(&self) -> &'static [&'static str] {
                &["manual"]
            }
            fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
                vec![]
            }
            fn spawn(&self, spec: SpawnSpec, sink: Arc<dyn crate::adapter::AgentSink>) -> anyhow::Result<Box<dyn crate::adapter::AgentProcess>> {
                self.0.spawn(spec, sink)
            }
            fn raw_tokens(&self) -> Option<Box<dyn RawTokens>> {
                Some(Box::new(Counter::default()))
            }
        }
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let (a, other, bad) = ("aaaa1111-0000-4000-8000-000000000001", "bbbb2222-0000-4000-8000-000000000002", "cccc3333-0000-4000-8000-000000000003");
        for (id, agent) in [(a, "claude"), (other, "codex"), (bad, "claude")] {
            let dir = paths.sessions_dir().join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let old = serde_json::json!({"format": SESSION_FORMAT, "sessionId": id, "agent": agent, "cwd": cwd, "createdTs": 0, "started": true, "originsFilled": true});
            std::fs::write(dir.join("session.json"), old.to_string()).unwrap();
        }
        let dir = paths.sessions_dir().join(a);
        // 원본: 첫 실행은 압축 조각, 둘째 실행은 지금 조각. 턴 끝이 아닌 줄·들어간 줄은 세지 않는다
        let run = serde_json::to_string(&RunHeader::new(1, "0.1.0", "claude", "1")).unwrap() + "\n";
        let out = |n: u64| format!("{{\"ts\":1,\"dir\":\"out\",\"msg\":{{\"n\":{n}}}}}\n");
        let first = format!("{run}{}{{\"ts\":1,\"dir\":\"in\",\"msg\":{{\"n\":1000}}}}\n{}", out(1), out(2));
        std::fs::write(dir.join("raw.0001.jsonl.zst"), zstd::encode_all(first.as_bytes(), 3).unwrap()).unwrap();
        std::fs::write(dir.join("raw.jsonl"), format!("{run}{}{{\"ts\":1,\"dir\":\"out\",\"msg\":{{\"x\":1}}}}\n", out(4))).unwrap();
        // 그 세션의 이벤트에 턴의 몫이 있어도 (이 칸을 아는 코어가 돌린 뒤 옛 코어가 session.json을 다시 썼다) 원본으로만 센다
        let ended = |seq: u64| {
            let t = TurnTokens { models: vec![ModelTokens { model: "event".into(), input_tokens: 50, ..Default::default() }], main_loop_only: false };
            serde_json::to_string(&Event { seq, session_id: a.into(), ts: 1, body: EventBody::TurnEnded(porchr_proto::TurnEnded { tokens: Some(t), ..porchr_proto::TurnEnded::new("end_turn", false) }) }).unwrap() + "\n"
        };
        std::fs::write(dir.join("events.jsonl"), ended(1) + &ended(2)).unwrap();
        std::fs::create_dir(paths.sessions_dir().join(bad).join("raw.jsonl")).unwrap();

        let want = Some(porchr_proto::SessionTokens {
            turns: 3,
            models: vec![ModelTokens { model: "run1".into(), input_tokens: 3, ..Default::default() }, ModelTokens { model: "run2".into(), input_tokens: 4, ..Default::default() }],
            main_loop_only: false,
        });
        let meta = |id: &str| store::read_meta(&paths.sessions_dir().join(id)).unwrap();
        for round in 0..2 {
            let hub = Hub::load(paths.clone(), vec![Arc::new(Counts::default())], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
            assert_eq!(hub.resolve(a).unwrap().info().tokens, want, "{round}번째: 원본에서 센 합");
            assert_eq!((meta(a).tokens, meta(a).tokens_seq, meta(a).tokens_filled), (want.clone(), 2, true), "{round}번째: session.json에, 지금의 마지막 이벤트까지 셌다");
            assert!(!meta(other).tokens_filled, "어댑터가 없는 세션은 그대로");
            assert!(!meta(bad).tokens_filled, "원본을 읽지 못한 세션은 그대로 (다음에 다시)");
            drop(hub);
        }
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// porchr#10: 출처 칸이 없는 옛 session.json은 코어가 뜰 때 이벤트에서 한 번 채워 쓴다. 이벤트를 읽지 못하는 세션은 기록만 남기고
    /// 다른 세션은 이어 간다
    #[test]
    fn old_sessions_get_their_origins_from_their_events_at_start() {
        use porchr_proto::{AdoptedFrom, AgentSessionAdopted, Event, SessionForked};
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let (a, b, bad) = ("aaaa1111-0000-4000-8000-000000000001", "bbbb2222-0000-4000-8000-000000000002", "cccc3333-0000-4000-8000-000000000003");
        for id in [a, b, bad] {
            let dir = paths.sessions_dir().join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let old = serde_json::json!({"format": SESSION_FORMAT, "sessionId": id, "agent": "claude", "cwd": cwd, "createdTs": 0, "started": true, "agentSessionId": id});
            std::fs::write(dir.join("session.json"), old.to_string()).unwrap();
        }
        let line = |seq: u64, id: &str, body: EventBody| serde_json::to_string(&Event { seq, session_id: id.into(), ts: 1, body }).unwrap() + "\n";
        let adopted = EventBody::AgentSessionAdopted(AgentSessionAdopted { agent_session_id: "c1".into(), cwd: cwd.to_string_lossy().into_owned(), fork: false, title: Some("바깥".into()) });
        let forked = |to: &str| EventBody::SessionForked(SessionForked { forked_from: None, forked_to: Some(to.into()) });
        std::fs::write(paths.sessions_dir().join(a).join("events.jsonl"), line(1, a, adopted) + &line(2, a, forked(b)) + &line(3, a, forked("지운 세션"))).unwrap();
        std::fs::write(paths.sessions_dir().join(b).join("events.jsonl"), line(1, b, EventBody::SessionForked(SessionForked { forked_from: Some(a.into()), forked_to: None }))).unwrap();
        std::fs::create_dir(paths.sessions_dir().join(bad).join("events.jsonl")).unwrap();

        let hub = Hub::load(paths.clone(), vec![Arc::new(Captured::default())], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let ai = hub.resolve(a).unwrap().info();
        assert_eq!(ai.adopted_from, Some(AdoptedFrom { agent_session_id: "c1".into(), fork: false, title: Some("바깥".into()) }));
        assert_eq!(ai.forked_to, vec![b.to_string(), "지운 세션".into()], "지운 세션도 차례대로");
        let bi = hub.resolve(b).unwrap().info();
        assert_eq!((bi.adopted_from, bi.forked_to.len()), (None, 0));
        let meta = |id: &str| store::read_meta(&paths.sessions_dir().join(id)).unwrap();
        assert!(meta(a).origins_filled && meta(b).origins_filled && meta(a).forked_to.len() == 2, "session.json에 쓴다");
        assert!(!meta(bad).origins_filled, "읽지 못한 세션은 그대로 (다음에 다시)");
        drop(hub);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 코어가 뜰 때 겹친 짝(같은 대화를 가리키는 세션)을 코어 기록에 남기고, 먼저 만든 쪽은 띄우지 않는다.
    /// 옛 섞인 세션(`agentSessionId` 없음)의 대화는 원본의 마지막 대화로 맞대고, 그 세션을 fork하면 그 대화를 fork한다
    #[test]
    fn overlapping_pairs_are_logged_at_start_and_old_mixed_sessions_count_their_last_conversation() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let (old, newer) = ("aaaa1111-0000-4000-8000-000000000001", "bbbb2222-0000-4000-8000-000000000002");
        for (id, created_ts, agent_session_id, raw) in [(old, 1, None, vec!["c2"]), (newer, 2, Some("c2"), vec![])] {
            let dir = paths.sessions_dir().join(id);
            let meta = SessionMeta {
                deleting: false,
                format: SESSION_FORMAT,
                session_id: id.into(),
                agent: "claude".into(),
                cwd: cwd.clone(),
                created_ts,
                started: true,
                permission_mode: Some("manual".into()),
                permission_origin: None,
                agent_permission_mode: None,
                agent_permission_changed: false,
                agent_record_seen: None,
                model: None,
                model_origin: None,
                effort: None,
                effort_origin: None,
                spec_decided: Some(false),
                turns: 2,
                turn_start_seq: 0,
                title: None,
                title_source: None,
                user_title: None,
                agent_title: None,
                title_asked: None,
                order: None,
                agent_session_id: agent_session_id.map(String::from),
                fork_agent_session: None,
                forked_from: None,
                adopted_from: None,
                forked_to: vec![],
                origins_filled: false,
                tokens: None,
                tokens_seq: 0,
                tokens_filled: false,
                cleared_from: None,
                cleared_to: vec![],
                parent_session_id: None,
                spawned_by: None,
            };
            store::write_meta(&dir, &meta).unwrap();
            let text: String = raw.iter().map(|sid| serde_json::json!({"ts": 1, "dir": "out", "msg": {"type": "result", "subtype": "success", "session_id": sid}}).to_string() + "\n").collect();
            std::fs::write(dir.join("raw.jsonl"), text).unwrap();
        }
        let adapter = Arc::new(Captured::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let lines = hub.log_overlaps();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("c2") && lines[0].contains(old) && lines[0].contains(newer), "{}", lines[0]);
        let o = hub.resolve(old).unwrap();
        let e = hub.prompt(&o, "이어서".into(), &Author::user(None)).unwrap_err();
        assert_eq!(e.code, code::AGENT_SESSION_TAKEN);
        assert!(e.message.contains(newer), "{}", e.message);
        let f = hub.fork(&o).unwrap();
        assert_eq!(hub.resolve(&f.session_id).unwrap().pair(), crate::domain::pair::Pair::Fork { from: "c2".into(), to: f.session_id.clone() }, "옛 섞인 세션은 마지막 대화를 fork한다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn board_items_are_copied_from_the_session_before_clear() {
        use porchr_proto::rpc::BoardCopyParams;
        use porchr_proto::BoardKind;
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let a = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let b = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.board_section_add(&a, porchr_proto::rpc::BoardSectionAddParams { session_id: a.id.clone(), name: "위험".into(), desc: Some("깨질 것".into()), by: None }).unwrap();
        let op = |kind: BoardKind, text: &str, seq: Option<u64>| a.board_apply(Op::Add { kind, text: text.into(), detail: Some("까닭".into()), seq }).unwrap().unwrap().0;
        let d = op(BoardKind::Decision, "검색은 trigram", Some(12));
        let r = op(BoardKind::Custom("위험".into()), "느릴 수 있다", None);
        let t = op(BoardKind::Todo, "시험 더하기", Some(30));
        a.board_apply(Op::Update { id: t.id.clone(), kind: None, text: None, detail: None, done: Some(true), seq: None }).unwrap().unwrap();
        let copy = |ids: Vec<String>| hub.board_copy(&b, BoardCopyParams { session_id: b.id.clone(), from_session_id: a.id.clone(), ids, by: Some("porchr-ui".into()) });
        let res = copy(vec![d.id.clone(), r.id.clone(), t.id.clone()]).unwrap();
        assert_eq!(res.items.len(), 3);
        let got = b.board_get().unwrap();
        let find = |text: &str| got.items.iter().find(|i| i.text == text).cloned().unwrap();
        let dd = find("검색은 trigram");
        assert_eq!((dd.kind, dd.seq, dd.seq_session.as_deref(), dd.detail.as_deref()), (BoardKind::Decision, Some(12), Some(a.id.as_str()), Some("까닭")));
        let rr = find("느릴 수 있다");
        assert_eq!((rr.seq, rr.seq_session.clone()), (None, None), "원래 메시지가 없으면 세션도 없다");
        assert_eq!(got.section(&BoardKind::Custom("위험".into())).and_then(|s| s.desc).as_deref(), Some("깨질 것"), "앞 세션의 세션 칸을 만든다");
        assert!(find("시험 더하기").done, "끝 표시도 옮긴다");
        assert!(std::fs::read_to_string(b.board_path()).unwrap().contains(&format!("seq:12 session:{}", a.id)));
        // 다시 복사하면 건너뛴다
        let again = copy(vec![d.id.clone()]).unwrap();
        assert_eq!((again.items.len(), again.skipped), (0, vec![d.id.clone()]));
        // 이미 다른 세션을 가리키는 항목은 그 세션 그대로 (b → c)
        let c = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        let res = hub.board_copy(&c, BoardCopyParams { session_id: c.id.clone(), from_session_id: b.id.clone(), ids: vec![dd.id.clone()], by: None }).unwrap();
        assert_eq!(res.items[0].seq_session.as_deref(), Some(a.id.as_str()));
        // 되돌려 a로 복사하면 a 자신의 메시지다: 다른 세션 표시가 없다
        let res = hub.board_copy(&a, BoardCopyParams { session_id: a.id.clone(), from_session_id: c.id.clone(), ids: vec![res.items[0].id.clone()], by: None }).unwrap();
        assert_eq!(res.skipped.len(), 1, "a에 이미 같은 항목이 있다");
        assert_eq!(copy(vec!["b99".into()]).unwrap_err().code, code::BOARD_ITEM_NOT_FOUND);
        assert_eq!(hub.board_copy(&a, BoardCopyParams { session_id: a.id.clone(), from_session_id: a.id.clone(), ids: vec![], by: None }).unwrap_err().code, code::INVALID_PARAMS);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    /// 두 연결이 같은 세션에 동시에 질문해도 CLI는 한 번만 띄운다 (실행 머리줄도 하나, 나중 질문은 "턴이 도는 중")
    #[test]
    fn concurrent_prompts_spawn_once() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let adapter = Arc::new(SlowSpawn::default());
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let s = hub.create("claude", cwd.to_str().unwrap(), Some("manual".into())).unwrap();
        let threads: Vec<_> = (0..2)
            .map(|i| {
                let (hub, s) = (hub.clone(), s.clone());
                std::thread::spawn(move || hub.prompt(&s, format!("질문 {i}"), &Author::user(None)).map_err(|e| e.code))
            })
            .collect();
        let mut results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        results.sort_by_key(|r| r.is_err());
        assert!(results[0].is_ok() && results[1] == Err(code::SESSION_BUSY), "{results:?}");
        assert_eq!(adapter.spawns.load(std::sync::atomic::Ordering::SeqCst), 1);
        let raw = std::fs::read_to_string(s.dir().join("raw.jsonl")).unwrap();
        assert_eq!(raw.matches(r#""dir":"run""#).count(), 1);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_failed_launch_does_not_keep_the_decided_mode() {
        use porchr_proto::SetupSetParams;
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let s = hub.create("claude", cwd.to_str().unwrap(), None).unwrap();
        hub.setup_set(SetupSetParams { agent: "claude".into(), choice: "bypass".into() }).unwrap();
        assert!(hub.prompt(&s, "hi".into(), &Author::user(None)).is_err(), "ModesOnly는 띄우지 못한다");
        assert_eq!(s.permission_mode(), (None, None), "띄우지 못하면 정한 모드를 남기지 않는다");
        assert!(s.permission_undecided(), "다음에 띄울 때 다시 정한다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_broken_answer_file_does_not_block_the_config_or_the_repair() {
        use porchr_proto::{SetupSetParams, ValueOrigin};
        let paths = temp_paths();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        std::fs::create_dir_all(&paths.state).unwrap();
        let answer_file = paths.state.join(crate::setup::FILE_NAME);
        std::fs::write(&answer_file, r#"{"agents":{"claude":{"permissionMode":"auto"}}}"#).unwrap();
        assert_eq!(hub.setup_info().agents[0].answer.as_deref(), Some("auto"), "손으로 쓴 파일에 ts가 없어도 읽는다");
        std::fs::write(&answer_file, "{망가짐").unwrap();
        std::fs::write(&paths.config, "[claude]\ndefault_permission_mode = \"plan\"\n").unwrap();
        assert_eq!(hub.default_permission_mode(&ModesOnly).unwrap().unwrap().origin, ValueOrigin::Config, "설정 파일이 이기면 답 파일은 읽지 않는다");
        std::fs::remove_file(&paths.config).unwrap();
        assert_eq!(hub.default_permission_mode(&ModesOnly).unwrap_err().code, code::BAD_CONFIG, "설정 파일 값이 없으면 망가진 답으로 띄우지 않는다");
        let a = hub.setup_info().agents.remove(0);
        assert!(a.needs_choice && a.answer.is_none() && a.errors.iter().any(|e| e.contains(crate::setup::FILE_NAME)), "setup.get은 돌고 까닭을 알린다 (창에서 다시 고를 수 있게): {a:?}");
        hub.setup_set(SetupSetParams { agent: "claude".into(), choice: "manual".into() }).unwrap();
        assert!(hub.setup_info().agents[0].errors.is_empty(), "다시 고르면 새로 쓴다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_broken_config_still_lets_setup_set_save_report_and_broadcast() {
        use porchr_proto::SetupSetParams;
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        std::fs::create_dir_all(paths.config.parent().unwrap()).unwrap();
        std::fs::write(&paths.config, "[claude]\nnope = 1\n").unwrap();
        let r = hub.setup_set(SetupSetParams { agent: "claude".into(), choice: "auto".into() }).expect("답은 남았으니 성공이다");
        assert_eq!(r.agents[0].answer.as_deref(), Some("auto"));
        assert!(r.agents[0].errors.iter().any(|e| e.contains("설정 파일")), "설정 파일 오류는 알린다: {:?}", r.agents[0].errors);
        assert!(matches!(changes.try_recv(), Ok(SessionChange::Setup(_))), "다른 연결에도 알린다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn keymap_answer_is_saved_next_to_the_mode_answer_and_broadcast() {
        use porchr_proto::{SetupKeymapParams, SetupSetParams};
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        assert_eq!(hub.setup_info().keymap, None, "답이 없으면 아직 고르지 않았다");
        let set = |k: &str| hub.setup_keymap_set(SetupKeymapParams { keymap: k.into() });
        for bad in ["", " porchr-nvim", "porchr-nvim ", "a\tb", "a\nb"] {
            let e = set(bad).unwrap_err();
            assert_eq!(e.code, code::BAD_SETUP_KEYMAP, "{bad:?}");
            assert!(e.message.contains("조작 플러그인") && e.message.contains(&format!("{bad:?}")), "이름을 따옴표로 보인다: {}", e.message);
        }
        assert_eq!(set(&"x".repeat(porchr_proto::SETUP_KEYMAP_MAX + 1)).unwrap_err().code, code::BAD_SETUP_KEYMAP, "너무 긴 이름");
        assert!(changes.try_recv().is_err(), "거절하면 알리지 않는다");
        assert!(!paths.state.join(crate::setup::FILE_NAME).exists(), "거절하면 쓰지 않는다");
        let r = set("porchr-nvim").unwrap();
        assert_eq!(r.keymap.as_deref(), Some("porchr-nvim"));
        assert!(r.agents[0].needs_choice, "권한 모드 답은 아직 없다");
        match changes.try_recv() {
            Ok(SessionChange::Setup(info)) => assert_eq!(info.keymap.as_deref(), Some("porchr-nvim")),
            other => panic!("모든 연결에 알린다 (setup.changed): {other:?}"),
        }
        let r = hub.setup_set(SetupSetParams { agent: "claude".into(), choice: "auto".into() }).unwrap();
        assert_eq!((r.keymap.as_deref(), r.agents[0].answer.as_deref()), (Some("porchr-nvim"), Some("auto")), "권한 모드 답이 조작 플러그인 답을 지우지 않는다");
        let r = set("porchr-code.keymap").unwrap();
        assert_eq!((r.keymap.as_deref(), r.agents[0].answer.as_deref()), (Some("porchr-code.keymap"), Some("auto")), "조작 플러그인 답이 권한 모드 답을 지우지 않는다");
        assert_eq!(hub.setup_info().keymap.as_deref(), Some("porchr-code.keymap"), "다시 고르면 바꾼다");
        std::fs::write(paths.state.join(crate::setup::FILE_NAME), "{망가짐").unwrap();
        let r = hub.setup_info();
        assert_eq!(r.keymap, None, "읽지 못하면 없는 것으로");
        assert!(r.agents[0].errors.iter().any(|e| e.contains(crate::setup::FILE_NAME)), "까닭은 에이전트 errors에: {:?}", r.agents[0].errors);
        assert_eq!(set("porchr-nvim").unwrap().keymap.as_deref(), Some("porchr-nvim"), "망가진 파일도 다시 고르면 새로 쓴다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn session_option_is_decided_at_create_and_the_rest_at_first_launch() {
        let paths = temp_paths();
        let cwd = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(crate::index::mem::MemIndex::default())).unwrap();
        let cwd = cwd.to_str().unwrap();
        let s = hub.create("claude", cwd, Some("plan".into())).unwrap();
        assert_eq!(s.permission_mode(), (Some("plan".into()), Some(porchr_proto::ValueOrigin::Session)));
        assert!(!s.permission_undecided());
        let s = hub.create("claude", cwd, None).unwrap();
        assert_eq!(s.permission_mode(), (None, None), "세션 옵션이 없으면 만들 때는 정하지 않는다");
        assert!(s.permission_undecided());
        assert_eq!(hub.create("claude", cwd, Some("yolo".into())).err().map(|e| e.code), Some(code::BAD_PERMISSION_MODE));
        std::fs::write(&paths.config, "[claude]\nnope = 1\n").unwrap();
        assert_eq!(hub.create("claude", cwd, None).err().map(|e| e.code), Some(code::BAD_CONFIG), "설정 파일 오류는 만들 때 알린다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    // ── main·sub ─────────────────────

    #[test]
    fn sub_rules_parent_mode_and_reload() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let root = paths.state.parent().unwrap().to_path_buf();
        let (main_dir, under, outside) = (root.join("w"), root.join("w/a/b"), root.join("wx"));
        for d in [&under, &outside] {
            std::fs::create_dir_all(d).unwrap();
        }
        let load = || Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
        let hub = load();
        let p = |d: &PathBuf| d.to_str().unwrap().to_string();
        let main = hub.create("claude", &p(&main_dir), Some("plan".into())).unwrap();
        let sub = hub.create_in("claude", &p(&under), None, Some(&main.id[..8])).expect("부모 폴더 아래, 앞 8글자");
        assert_eq!(sub.parent_id().as_deref(), Some(main.id.as_str()));
        assert_eq!(sub.permission_mode(), (Some("plan".into()), Some(porchr_proto::ValueOrigin::Session)), "부모의 모드와 그 출처");
        assert_eq!(hub.list().iter().find(|i| i.session_id == sub.id).unwrap().parent_session_id.as_deref(), Some(main.id.as_str()));
        let code_of = |r: Result<Arc<Session>, RpcError>| r.err().map(|e| (e.code, e.message));
        let (c, m) = code_of(hub.create_in("claude", &p(&main_dir), None, Some("zzzzzzzz"))).unwrap();
        assert_eq!((c, m.as_str()), (code::BAD_PARENT, "부모 세션: 세션이 없다: zzzzzzzz"));
        let (c, m) = code_of(hub.create_in("claude", &p(&under), None, Some(&sub.id))).unwrap();
        assert!(c == code::BAD_PARENT && m.contains("한 단계"), "sub 아래 sub: {m}");
        let (c, m) = code_of(hub.create_in("claude", &p(&outside), None, Some(&main.id))).unwrap();
        assert!(c == code::BAD_PARENT && m.contains("부모 세션의 폴더"), "이름이 앞부분만 같은 옆 폴더(w → wx)는 밖이다: {m}");
        let (c, m) = code_of(hub.create_in("claude", &p(&main_dir), Some("auto".into()), Some(&main.id))).unwrap();
        assert_eq!((c, m.as_str()), (code::BAD_PERMISSION_MODE, "sub는 부모 세션의 권한 모드(plan)를 따른다"));
        hub.create_in("claude", &p(&main_dir), Some("plan".into()), Some(&main.id)).expect("부모와 같은 모드는 받는다");
        // 부모가 아직 정하지 않았으면 sub도 정하지 않는다 (처음 띄울 때 부모 것을 따른다)
        let undecided = hub.create("claude", &p(&main_dir), None).unwrap();
        let sub2 = hub.create_in("claude", &p(&main_dir), None, Some(&undecided.id)).unwrap();
        assert!(sub2.permission_undecided() && hub.parent_mode(&sub2).is_none(), "부모도 아직이면 정하는 순서대로");
        undecided.set_process(Box::new(NullProcess), Some(porchr_proto::EffectiveMode { mode: "auto".into(), origin: porchr_proto::ValueOrigin::Setup }), None).unwrap();
        assert_eq!(hub.parent_mode(&sub2), Some(Some(porchr_proto::EffectiveMode { mode: "auto".into(), origin: porchr_proto::ValueOrigin::Setup })), "부모가 정한 모드");
        assert_eq!(hub.parent_mode(&main), None, "main은 부모가 없다");
        // 다시 읽어도 그대로. 부모가 없어진 sub(휴지통에서 sub만 되돌린 것 등)는 main으로 올린다
        drop(hub);
        let gone = undecided.dir().to_path_buf();
        std::fs::remove_dir_all(&gone).unwrap();
        let hub = load();
        let info = |id: &str| hub.list().into_iter().find(|i| i.session_id == id).unwrap();
        assert_eq!(info(&sub.id).parent_session_id.as_deref(), Some(main.id.as_str()), "다시 읽어도 부모 그대로");
        assert_eq!(info(&sub2.id).parent_session_id, None, "부모가 없어진 sub는 main으로");
        assert_eq!(store::read_meta(&paths.sessions_dir().join(&sub2.id)).unwrap().parent_session_id, None, "session.json에도");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_main_takes_its_subs_or_promotes_them() {
        use porchr_proto::rpc::DeleteChildren;
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let paths = temp_paths();
        let root = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
        let cwd = root.to_str().unwrap();
        let mut changes = hub.changes_tx.subscribe();
        let ids = |hub: &Hub| hub.list().into_iter().map(|i| (i.session_id, i.parent_session_id)).collect::<Vec<_>>();
        // 같이 (기본): sub 먼저, 그다음 main. 다른 main의 sub는 그대로
        // 만든 차례는 만든 시각(밀리초)으로 센다: 같은 밀리초에 만들면 차례가 없다
        let tick = || std::thread::sleep(std::time::Duration::from_millis(3));
        let a = hub.create("claude", cwd, None).unwrap();
        tick();
        let a1 = hub.create_in("claude", cwd, None, Some(&a.id)).unwrap();
        tick();
        let a2 = hub.create_in("claude", cwd, None, Some(&a.id)).unwrap();
        tick();
        let b = hub.create("claude", cwd, None).unwrap();
        tick();
        let b1 = hub.create_in("claude", cwd, None, Some(&b.id)).unwrap();
        while changes.try_recv().is_ok() {}
        let d = hub.delete_and_wait(&a, DeleteChildren::With).await.unwrap();
        assert_eq!(d.deleted_subs.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), vec![a1.id.clone(), a2.id.clone()], "만든 차례");
        assert!(d.promoted.is_empty() && d.trash.ends_with(&a.id));
        for (id, t) in &d.deleted_subs {
            assert!(t.join("session.json").exists() && !paths.sessions_dir().join(id).exists(), "sub도 휴지통으로");
        }
        let mut removed = vec![];
        while let Ok(c) = changes.try_recv() {
            if let SessionChange::Removed { session_id: id, .. } = c {
                removed.push(id);
            }
        }
        assert_eq!(removed, vec![a1.id.clone(), a2.id.clone(), a.id.clone()], "지울 때마다 알린다");
        assert_eq!(ids(&hub), vec![(b.id.clone(), None), (b1.id.clone(), Some(b.id.clone()))]);
        // main만: sub는 부모를 지워 main으로 (session.json에도), 알림도
        let d = hub.delete_and_wait(&b, DeleteChildren::Orphan).await.unwrap();
        assert_eq!((d.deleted_subs.len(), d.promoted.clone()), (0, vec![b1.id.clone()]));
        assert_eq!(ids(&hub), vec![(b1.id.clone(), None)]);
        assert_eq!(store::read_meta(b1.dir()).unwrap().parent_session_id, None);
        assert!(std::iter::from_fn(|| changes.try_recv().ok()).any(|c| matches!(c, SessionChange::Updated(i) if i.session_id == b1.id && i.parent_session_id.is_none())));
        // 지운 main 아래에는 sub를 만들 수 없다
        assert_eq!(hub.create_in("claude", cwd, None, Some(&b.id)).err().map(|e| e.code), Some(code::BAD_PARENT));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// 입력을 닫으면 조금 뒤에 끝나는 에이전트 (진짜 claude도 닫는 데 몇 초 걸릴 수 있다, porchr#25)
    struct ClosesSlowly {
        after: std::time::Duration,
        spawns: std::sync::atomic::AtomicUsize,
        sinks: Mutex<Vec<Arc<dyn crate::adapter::AgentSink>>>,
    }
    impl ClosesSlowly {
        fn new(after: std::time::Duration) -> Self {
            Self { after, spawns: Default::default(), sinks: Default::default() }
        }
        fn spawns(&self) -> usize {
            self.spawns.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    struct ClosingProcess {
        sink: Arc<dyn crate::adapter::AgentSink>,
        after: std::time::Duration,
    }
    impl crate::adapter::AgentProcess for ClosingProcess {
        fn prompt(&self, _: &str, _: &Author) -> anyhow::Result<()> {
            Ok(())
        }
        fn respond_permission(&self, _: &crate::adapter::Pending, _: &Answer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn respond_elicitation(&self, _: &crate::adapter::Pending, _: &ElicitationAnswer, _: &Author) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        fn interrupt(&self, _: &Author) -> anyhow::Result<()> {
            Ok(())
        }
        fn close_input(&self) {
            let (sink, after) = (self.sink.clone(), self.after);
            std::thread::spawn(move || {
                std::thread::sleep(after);
                sink.exited(Some(0));
            });
        }
        fn kill(&self) {}
    }
    impl AgentAdapter for ClosesSlowly {
        fn name(&self) -> &'static str {
            "claude"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn permission_modes(&self) -> &'static [&'static str] {
            &["manual", "auto"]
        }
        fn setup_choices(&self) -> Vec<porchr_proto::PermissionChoice> {
            vec![]
        }
        fn spawn(&self, _: SpawnSpec, sink: Arc<dyn crate::adapter::AgentSink>) -> anyhow::Result<Box<dyn crate::adapter::AgentProcess>> {
            self.spawns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.sinks.lock().unwrap().push(sink.clone());
            Ok(Box::new(ClosingProcess { sink, after: self.after }))
        }
    }

    /// 알림을 `until`까지 모은다 (`secs`초 안에)
    async fn changes_until(rx: &mut broadcast::Receiver<SessionChange>, secs: u64, mut until: impl FnMut(&[SessionChange]) -> bool) -> Vec<SessionChange> {
        let mut got = vec![];
        let end = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
        while !until(&got) && tokio::time::Instant::now() < end {
            if let Ok(Ok(c)) = tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv()).await {
                got.push(c);
            }
        }
        got
    }

    /// porchr#25: 지우기는 지우는 중으로 표시하고(session.json·목록 알림) 바로 돌아간다. 지우는 동안 목록에 남고 질문·보내기·fork·권한 모드·
    /// 다시 지우기·sub 띄우기는 SESSION_DELETING. 뒤 작업이 프로세스 닫기를 같이 기다리고 휴지통으로 옮긴 뒤 sessions.removed(옮긴 곳)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_answers_at_once_and_finishes_in_the_background() {
        use porchr_proto::rpc::DeleteChildren;
        let paths = temp_paths();
        let root = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let adapter = Arc::new(ClosesSlowly::new(std::time::Duration::from_millis(400)));
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(MemIndex::default())).unwrap();
        let cwd = root.to_str().unwrap();
        let ui = Author::user(None);
        let ss: Vec<Arc<Session>> = (0..3)
            .map(|i| {
                let s = hub.create("claude", cwd, None).unwrap();
                hub.prompt(&s, "질문".into(), &ui).unwrap();
                turn_end(&adapter.sinks.lock().unwrap()[i].clone(), &s.id, None);
                s
            })
            .collect();
        let keep = hub.create("claude", cwd, None).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        let t0 = std::time::Instant::now();
        let ds: Vec<Deleted> = ss.iter().map(|s| hub.delete(s, DeleteChildren::With).unwrap()).collect();
        assert!(t0.elapsed() < std::time::Duration::from_millis(300), "받으면 바로 돌아간다: {:?}", t0.elapsed());
        for (s, d) in ss.iter().zip(&ds) {
            assert_eq!(d.trash, paths.trash_dir().join(&s.id), "옮길 곳");
            assert!(s.deleting() && s.has_process(), "아직 지우는 중이다");
            assert!(store::read_meta(s.dir()).unwrap().deleting, "session.json에 적었다 (코어가 꺼지면 다음 코어가 마저 지운다)");
        }
        let listed = hub.list();
        assert_eq!(listed.iter().filter(|i| i.deleting).count(), 3, "지우는 동안 목록에 남는다");
        assert!(!listed.iter().find(|i| i.session_id == keep.id).unwrap().deleting);
        // 지우는 중인 세션은 받지 않는다
        let s = &ss[0];
        let lang = porchr_proto::Lang::En;
        assert_eq!(hub.prompt(s, "또".into(), &ui).unwrap_err().code, code::SESSION_DELETING);
        assert_eq!(hub.message_send(&ss[1], "글".into(), None, &ui, lang).unwrap_err().code, code::SESSION_DELETING);
        assert_eq!(hub.message_send(&keep, "글".into(), Some(&ss[1]), &ui, lang).unwrap_err().code, code::SESSION_DELETING, "지우는 세션은 보내지도 않는다");
        assert_eq!(hub.fork(&ss[2]).unwrap_err().code, code::SESSION_DELETING);
        assert_eq!(hub.permission_mode_set(s, Some("auto".into()), &ui).await.unwrap_err().code, code::SESSION_DELETING);
        assert_eq!(hub.delete(s, DeleteChildren::With).err().map(|e| e.code), Some(code::SESSION_DELETING));
        assert_eq!(hub.create_in("claude", cwd, None, Some(&s.id)).err().map(|e| e.code), Some(code::SESSION_DELETING));
        assert_eq!(hub.spawn(s, None, "일".into(), lang).await.err().map(|e| e.code), Some(code::SESSION_DELETING));
        assert_eq!(adapter.spawns(), 3, "지우는 세션에 claude를 띄우지 않았다");
        // 다 지우면 sessions.removed: 프로세스 닫기를 같이 기다린다 (차례로면 3 × 400ms)
        let ids: Vec<String> = ss.iter().map(|s| s.id.clone()).collect();
        let removed = |got: &[SessionChange]| got.iter().filter(|c| matches!(c, SessionChange::Removed { session_id, .. } if ids.contains(session_id))).count();
        let got = changes_until(&mut changes, 5, |g| removed(g) == 3).await;
        assert_eq!(removed(&got), 3);
        assert!(t0.elapsed() < std::time::Duration::from_millis(1100), "프로세스 닫기를 같이 기다린다: {:?}", t0.elapsed());
        assert!(!got.iter().any(|c| matches!(c, SessionChange::DeleteFailed(_))));
        for s in &ss {
            let dest = paths.trash_dir().join(&s.id);
            assert!(got.iter().any(|c| matches!(c, SessionChange::Removed { session_id, trash } if *session_id == s.id && trash.as_deref() == Some(dest.display().to_string().as_str()))), "옮긴 곳과 함께");
            assert!(!s.dir().exists() && dest.join("deleted.json").exists());
            assert!(!store::read_meta(&dest).unwrap().deleting, "휴지통의 session.json에는 표시가 없다 (되돌려도 다시 지우지 않게)");
        }
        assert_eq!(hub.list().iter().map(|i| i.session_id.clone()).collect::<Vec<_>>(), vec![keep.id.clone()]);
        assert_eq!(hub.prompt(s, "지운 뒤".into(), &ui).unwrap_err().code, code::SESSION_NOT_FOUND);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// porchr#11: 질문이 세션을 찾은 뒤 질문 잠금을 잡기 전에 지우기를 받았으면, 그 뒤 잠금을 잡은 질문은 claude를 띄우지 않는다
    /// (SESSION_DELETING). 지우기도 그 잠금을 기다렸다가 마저 지운다 (porchr#10의 fork 재현 시험과 같은 꼴)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    // 질문 잠금을 일부러 쥔 채 기다려 질문(다른 스레드)을 잠금 앞에 세운다
    #[allow(clippy::await_holding_lock)]
    async fn a_prompt_waiting_for_the_lock_while_the_session_is_deleted_does_not_launch() {
        let paths = temp_paths();
        let root = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let adapter = Arc::new(ClosesSlowly::new(std::time::Duration::from_millis(10)));
        let hub = Hub::load(paths.clone(), vec![adapter.clone()], Arc::new(MemIndex::default())).unwrap();
        let s = hub.create("claude", root.to_str().unwrap(), None).unwrap();
        let lock = s.prompt_lock.lock().unwrap();
        let (h, s2) = (hub.clone(), s.clone());
        let prompt = std::thread::spawn(move || h.prompt(&s2, "지우는 사이에 온 질문".into(), &Author::user(None)));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let d = hub.delete(&s, porchr_proto::rpc::DeleteChildren::With).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(s.deleting() && s.dir().exists(), "지우기도 질문 잠금을 기다린다");
        drop(lock);
        let e = prompt.join().unwrap().unwrap_err();
        assert_eq!(e.code, code::SESSION_DELETING, "{}", e.message);
        for _ in 0..100 {
            if hub.list().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(hub.list().is_empty() && d.trash.join("session.json").exists(), "지우기는 마저 끝난다");
        assert_eq!(adapter.spawns(), 0, "휴지통으로 가는 세션에 claude를 띄우지 않았다");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// porchr#25: 못 지우면(휴지통으로 못 옮긴다) 표시를 풀고 알린다: sessions.changed 다음 sessions.delete_failed. 같이 지우다 sub를 못 옮기면
    /// 거기서 멈추고 남은 sub와 main도 표시를 푼다. 표시를 푼 세션은 모두 delete_failed를 받는다 (못 지운 sub, 남은 sub, main 차례로, 코드는
    /// 그 sub의 것). sub는 그 main 아래 그대로. 그 뒤 다시 지울 수 있다
    #[tokio::test]
    async fn a_delete_that_cannot_move_to_the_trash_unmarks_and_says_why() {
        use porchr_proto::rpc::DeleteChildren;
        let paths = temp_paths();
        let root = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
        let cwd = root.to_str().unwrap();
        let a = hub.create("claude", cwd, None).unwrap();
        let a1 = hub.create_in("claude", cwd, None, Some(&a.id)).unwrap();
        // 만든 차례는 만든 시각(밀리초)으로 센다
        std::thread::sleep(std::time::Duration::from_millis(3));
        let a2 = hub.create_in("claude", cwd, None, Some(&a.id)).unwrap();
        // 휴지통 자리에 파일이 있어 옮기지 못한다
        std::fs::write(paths.trash_dir(), "").unwrap();
        let mut changes = hub.changes_tx.subscribe();
        let e = hub.delete_and_wait(&a, DeleteChildren::With).await.err().expect("못 지운다");
        assert_eq!(e.code, code::TRASH_FAILED);
        assert!(e.message.contains(&a1.id), "{}", e.message);
        for x in [&a, &a1, &a2] {
            assert!(!x.deleting() && !store::read_meta(x.dir()).unwrap().deleting, "{}", x.id);
        }
        assert!([&a1, &a2].iter().all(|x| x.parent_id().as_deref() == Some(a.id.as_str())), "sub는 그 main 아래 그대로");
        assert_eq!(hub.list().len(), 3);
        let mut seen = vec![];
        while let Ok(c) = changes.try_recv() {
            match c {
                SessionChange::Updated(i) => seen.push(format!("changed {} {}", i.session_id, i.deleting)),
                SessionChange::DeleteFailed(f) => {
                    assert_eq!(f.code, code::TRASH_FAILED, "남은 sub·main도 멈추게 한 sub의 코드");
                    if f.session_id == a2.id {
                        assert!(f.message.contains(&a1.id), "남은 sub: 어느 sub 때문에 멈췄나: {}", f.message);
                    }
                    seen.push(format!("failed {}", f.session_id));
                }
                _ => {}
            }
        }
        let at = |x: String| seen.iter().position(|y| *y == x).unwrap_or_else(|| panic!("{x}: {seen:?}"));
        assert!(at(format!("changed {} true", a1.id)) < at(format!("changed {} false", a1.id)));
        assert!(at(format!("changed {} false", a1.id)) < at(format!("failed {}", a1.id)), "표시를 푼 알림이 먼저");
        assert!(at(format!("failed {}", a1.id)) < at(format!("changed {} false", a2.id)));
        assert!(at(format!("changed {} false", a2.id)) < at(format!("failed {}", a2.id)), "남은 sub도 끝 알림을 받는다");
        assert!(at(format!("failed {}", a2.id)) < at(format!("changed {} false", a.id)));
        assert!(at(format!("changed {} false", a.id)) < at(format!("failed {}", a.id)));
        assert_eq!(seen.iter().filter(|x| x.starts_with("failed")).count(), 3, "표시를 푼 세션마다 하나씩: {seen:?}");
        std::fs::remove_file(paths.trash_dir()).unwrap();
        let d = hub.delete_and_wait(&a, DeleteChildren::With).await.unwrap();
        assert_eq!(d.deleted_subs.len(), 2);
        assert!(hub.list().is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// porchr#25: 지우다 코어가 꺼지면(session.json에 deleting이 남았다) 다음 코어가 뜰 때 마저 지운다 (sub 먼저). 못 지우면 표시를 풀고 둔다
    #[tokio::test]
    async fn sessions_left_deleting_are_deleted_when_the_next_core_starts() {
        use porchr_proto::rpc::DeleteChildren;
        let paths = temp_paths();
        let root = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let cwd = root.to_str().unwrap();
        let (a, a1, b, keep) = {
            let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
            let a = hub.create("claude", cwd, None).unwrap();
            let a1 = hub.create_in("claude", cwd, None, Some(&a.id)).unwrap();
            let b = hub.create("claude", cwd, None).unwrap();
            let keep = hub.create("claude", cwd, None).unwrap();
            // 받고 뒤 작업이 돌기 전에 꺼졌다
            let _ = hub.accept_delete(&a, DeleteChildren::With).unwrap();
            let _ = hub.accept_delete(&b, DeleteChildren::With).unwrap();
            (a.id.clone(), a1.id.clone(), b.id.clone(), keep.id.clone())
        };
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
        let deleting = |hub: &Hub| hub.list().into_iter().filter(|i| i.deleting).map(|i| i.session_id).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(deleting(&hub), [a.clone(), a1.clone(), b.clone()].into_iter().collect(), "다음 코어도 지우는 중으로 연다");
        assert_eq!(hub.prompt(&hub.resolve(&a).unwrap(), "질문".into(), &Author::user(None)).unwrap_err().code, code::SESSION_DELETING);
        let mut changes = hub.changes_tx.subscribe();
        assert_eq!(hub.resume_deletes(), 3);
        let removed = |got: &[SessionChange]| got.iter().filter_map(|c| if let SessionChange::Removed { session_id, .. } = c { Some(session_id.clone()) } else { None }).collect::<Vec<_>>();
        let got = changes_until(&mut changes, 5, |g| removed(g).len() == 3).await;
        let order = removed(&got);
        assert_eq!(order.len(), 3, "{order:?}");
        assert!(order.iter().position(|x| *x == a1) < order.iter().position(|x| *x == a), "sub 먼저: {order:?}");
        for id in [&a, &a1, &b] {
            assert!(paths.trash_dir().join(id).join("deleted.json").exists() && !paths.sessions_dir().join(id).exists());
        }
        assert_eq!(hub.list().into_iter().map(|i| i.session_id).collect::<Vec<_>>(), vec![keep.clone()]);
        // 못 지우면 표시를 풀고 둔다
        let k = hub.resolve(&keep).unwrap();
        let _ = hub.accept_delete(&k, DeleteChildren::With).unwrap();
        drop((k, hub));
        std::fs::remove_dir_all(paths.trash_dir()).unwrap();
        std::fs::write(paths.trash_dir(), "").unwrap();
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        assert_eq!(hub.resume_deletes(), 1);
        let got = changes_until(&mut changes, 5, |g| g.iter().any(|c| matches!(c, SessionChange::DeleteFailed(_)))).await;
        assert!(got.iter().any(|c| matches!(c, SessionChange::DeleteFailed(f) if f.session_id == keep && f.code == code::TRASH_FAILED)));
        assert!(deleting(&hub).is_empty() && !store::read_meta(&paths.sessions_dir().join(&keep)).unwrap().deleting, "표시를 풀었다");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// porchr#31: 열린 파일 한도에 닿아 띄우지 못하면 할 일을 같이 알린다 (쉬는 claude 수, `porchr close`). 두 언어
    #[test]
    fn a_launch_that_hits_the_open_file_limit_says_what_to_do() {
        use anyhow::Context;
        let emfile = Err::<(), _>(std::io::Error::from_raw_os_error(libc::EMFILE)).context("claude").unwrap_err();
        for lang in [porchr_proto::Lang::En, porchr_proto::Lang::Ko] {
            let msg = spawn_failed_text(&emfile, 7, lang);
            assert!(msg.contains("porchr close") && msg.contains('7') && msg.contains("os error"), "{lang:?}: {msg}");
            let other = spawn_failed_text(&anyhow::anyhow!("no such file"), 7, lang);
            assert!(!other.contains("porchr close") && other.contains("no such file"), "{lang:?}: {other}");
        }
        assert!(spawn_failed_text(&emfile, 7, porchr_proto::Lang::Ko).contains("열린 파일"));
        assert!(spawn_failed_text(&emfile, 7, porchr_proto::Lang::En).contains("open file"));
    }

    /// porchr#25: 다음 코어가 마저 지울 때도 같이 지우던 차례로: 지우는 중인 main 아래 지우는 중인 sub 먼저, 하나를 못 지우면 거기서 멈추고
    /// 남은 sub와 main의 표시를 푼다 (모두 delete_failed). 부모가 지우는 중이 아닌 sub와 다른 묶음은 따로 지운다
    #[tokio::test]
    async fn resuming_deletes_keeps_the_order_of_deleting_with_subs() {
        use porchr_proto::rpc::DeleteChildren;
        let paths = temp_paths();
        let root = paths.state.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let cwd = root.to_str().unwrap();
        let tick = || std::thread::sleep(std::time::Duration::from_millis(3));
        let (m, m1, m2, x, x1, b) = {
            let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
            let m = hub.create("claude", cwd, None).unwrap();
            let m1 = hub.create_in("claude", cwd, None, Some(&m.id)).unwrap();
            tick();
            let m2 = hub.create_in("claude", cwd, None, Some(&m.id)).unwrap();
            let x = hub.create("claude", cwd, None).unwrap();
            let x1 = hub.create_in("claude", cwd, None, Some(&x.id)).unwrap();
            let b = hub.create("claude", cwd, None).unwrap();
            // 받고 뒤 작업이 돌기 전에 꺼졌다: main과 sub를 같이, sub 하나만, 다른 main
            for s in [&m, &x1, &b] {
                let _ = hub.accept_delete(s, DeleteChildren::With).unwrap();
            }
            (m.id.clone(), m1.id.clone(), m2.id.clone(), x.id.clone(), x1.id.clone(), b.id.clone())
        };
        let hub = Hub::load(paths.clone(), vec![Arc::new(ModesOnly)], Arc::new(MemIndex::default())).unwrap();
        // 첫 sub의 폴더가 없어 옮기지 못한다
        std::fs::remove_dir_all(paths.sessions_dir().join(&m1)).unwrap();
        let mut changes = hub.changes_tx.subscribe();
        assert_eq!(hub.resume_deletes(), 5);
        let ended = |got: &[SessionChange]| {
            got.iter()
                .filter_map(|c| match c {
                    SessionChange::Removed { session_id, .. } => Some(format!("removed {session_id}")),
                    SessionChange::DeleteFailed(f) => Some(format!("failed {}", f.session_id)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let got = changes_until(&mut changes, 5, |g| ended(g).len() == 5).await;
        let ends = ended(&got);
        assert_eq!(ends.len(), 5, "지우는 중이던 세션마다 끝 알림 하나: {ends:?}");
        let at = |x: String| ends.iter().position(|y| *y == x).unwrap_or_else(|| panic!("{x}: {ends:?}"));
        assert!(at(format!("failed {m1}")) < at(format!("failed {m2}")) && at(format!("failed {m2}")) < at(format!("failed {m}")), "sub 먼저, 멈추면 남은 sub·main: {ends:?}");
        at(format!("removed {x1}"));
        at(format!("removed {b}"));
        for f in got.iter().filter_map(|c| if let SessionChange::DeleteFailed(f) = c { Some(f) } else { None }) {
            assert_eq!(f.code, code::TRASH_FAILED);
        }
        for id in [&m, &m1, &m2] {
            let s = hub.resolve(id).unwrap();
            assert!(!s.deleting() && !store::read_meta(s.dir()).unwrap().deleting, "표시를 풀었다: {id}");
        }
        assert_eq!(hub.resolve(&m2).unwrap().parent_id().as_deref(), Some(m.as_str()), "남은 sub는 그 main 아래 그대로");
        assert_eq!(hub.resolve(&m1).unwrap().parent_id().as_deref(), Some(m.as_str()));
        assert!(hub.resolve(&x).is_ok() && hub.resolve(&x1).is_err() && hub.resolve(&b).is_err(), "다른 묶음은 지웠다");
        std::fs::remove_dir_all(&root).unwrap();
    }

    // ── 검색 색인 ──────────────────────────────────────────

    use crate::index::mem::MemIndex;
    use crate::index::{SearchIndex, SearchQuery};
    use crate::adapter::AgentSink;

    fn temp_paths() -> Paths {
        let root = std::env::temp_dir().join(format!("porchr-hub-test-{}", uuid::Uuid::new_v4()));
        Paths { socket: root.join("core.sock"), state: root.join("state"), config: root.join("config.toml"), data: root.join("data") }
    }

    /// 세션 폴더 하나에 끝난 턴 하나를 남긴다 (색인 없이)
    fn session_with_turn(paths: &Paths, id: &str, question: &str) {
        session_in(paths, id, "/", question, &[]);
    }

    /// 폴더 `cwd`에서 일한 세션: 질문 하나와 답들
    fn session_in(paths: &Paths, id: &str, cwd: &str, question: &str, answers: &[&str]) {
        let dir = paths.sessions_dir().join(id);
        let meta = SessionMeta {
            deleting: false,
            format: SESSION_FORMAT,
            session_id: id.into(),
            agent: "claude".into(),
            cwd: cwd.into(),
            created_ts: 0,
            started: false,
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
            turns: 0,
            turn_start_seq: 0,
            title: Some(question.into()),
            title_source: Some(porchr_proto::TitleSource::Agent),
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
            cleared_from: None,
            cleared_to: vec![],
            parent_session_id: None,
            spawned_by: None,
        };
        store::write_meta(&dir, &meta).unwrap();
        let ch = Channels {
            events: broadcast::channel(8).0,
            changes: broadcast::channel(8).0,
            commands: Arc::new(CommandCache::memory()),
            usage: Arc::new(UsageStore::memory()),
            board_sections: Default::default(),
            spec_defaults: Default::default(),
            launch_modes: Default::default(),
            agents: Arc::new(crate::agents::AgentStatuses::memory(Arc::new(crate::spec::ModelCache::memory()))),
        };
        let s = Session::open(meta, dir, &ch, Arc::new(crate::index::NoIndex)).unwrap();
        s.begin_turn(question);
        for (i, a) in answers.iter().enumerate() {
            AgentSink::event(&*s, EventBody::AgentMessageChunk(porchr_proto::ContentChunk::text(*a, Some(format!("m{i}")))));
        }
        AgentSink::event(&*s, EventBody::TurnEnded(porchr_proto::TurnEnded::new("end_turn", false)));
    }

    /// 찾기 시험용 코어: 폴더 둘에 세션 셋
    fn search_hub() -> (Paths, Arc<Hub>) {
        let paths = temp_paths();
        session_in(&paths, "aaaa1111", "/w", "맥락 보드를 만들어줘", &["보드를 오른쪽 창에\n두었다"]);
        session_in(&paths, "bbbb2222", "/w/sub", "검색 보드 질문", &[]);
        session_in(&paths, "cccc3333", "/wx", "다른 폴더의 보드", &[]);
        let hub = Hub::load(paths.clone(), vec![], Arc::new(MemIndex::default())).unwrap();
        hub.catch_up_search();
        (paths, hub)
    }

    fn query(q: &str) -> SearchParams {
        SearchParams { query: q.into(), ..Default::default() }
    }

    /// (세션 앞 4글자, 종류)
    fn hits(r: &SearchResult) -> Vec<(String, porchr_proto::rpc::SearchKind)> {
        let mut v: Vec<_> = r.hits.iter().map(|h| (h.session_id[..4].to_string(), h.kind)).collect();
        // 같은 밀리초에 만든 세션은 순서가 정해지지 않는다: 세션, 종류 이름 순으로 줄 세워 견준다
        v.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name().cmp(b.1.name())));
        v
    }

    #[test]
    fn search_hit_carries_the_session_and_the_snippet() {
        use porchr_proto::rpc::{SearchKind, SearchSpan};
        let (paths, hub) = search_hub();
        let r = hub.search(SearchParams { session_id: Some("aaaa".into()), ..query("오른쪽 창") }).unwrap();
        assert_eq!(r.hits.len(), 1);
        let h = &r.hits[0];
        assert_eq!((h.session_id.as_str(), h.kind, h.seq, h.cwd.as_str()), ("aaaa1111", SearchKind::Agent, Some(3), "/w"));
        assert_eq!(h.title.as_deref(), Some("맥락 보드를 만들어줘"), "세션 이름");
        assert_eq!(h.snippet, "보드를 오른쪽 창에 두었다", "줄바꿈은 빈칸");
        assert_eq!(h.matches, vec![SearchSpan { start: 4, end: 7 }, SearchSpan { start: 8, end: 9 }]);
        assert!(!r.more && !r.indexing);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn search_scope_is_all_sessions_or_a_folder_and_below() {
        use porchr_proto::rpc::SearchKind::{Agent, User};
        let (paths, hub) = search_hub();
        let all = hub.search(query("보드")).unwrap();
        assert_eq!(hits(&all), [("aaaa".into(), Agent), ("aaaa".into(), User), ("bbbb".into(), User), ("cccc".into(), User)]);
        let here = hub.search(SearchParams { cwd: Some("/w".into()), ..query("보드") }).unwrap();
        assert_eq!(hits(&here), [("aaaa".into(), Agent), ("aaaa".into(), User), ("bbbb".into(), User)], "/wx는 /w 아래가 아니다");
        let kinds = hub.search(SearchParams { kinds: vec![Agent], ..query("보드") }).unwrap();
        assert_eq!(hits(&kinds), [("aaaa".into(), Agent)]);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn search_says_when_there_is_more_than_the_limit() {
        let (paths, hub) = search_hub();
        let r = hub.search(SearchParams { limit: Some(3), ..query("보드") }).unwrap();
        assert_eq!((r.hits.len(), r.more), (3, true));
        let r = hub.search(SearchParams { limit: Some(4), ..query("보드") }).unwrap();
        assert_eq!((r.hits.len(), r.more), (4, false));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn search_rejects_what_it_cannot_search() {
        let (paths, hub) = search_hub();
        assert_eq!(hub.search(query("  \"\" ")).unwrap_err().code, code::INVALID_PARAMS, "찾을 말이 없다");
        assert_eq!(hub.search(SearchParams { cwd: Some("w".into()), ..query("보드") }).unwrap_err().code, code::BAD_CWD);
        assert_eq!(hub.search(SearchParams { session_id: Some("zzzz".into()), ..query("보드") }).unwrap_err().code, code::SESSION_NOT_FOUND);
        let unknown = hub.search(SearchParams { kinds: vec![porchr_proto::rpc::SearchKind::Unknown], ..query("보드") }).unwrap();
        assert!(unknown.hits.is_empty(), "모르는 종류만 골랐으면 아무것도 (모두가 아니다)");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn docs_of_sessions_not_in_the_list_do_not_eat_the_limit() {
        // 지운 세션의 문서가 남았다 (지울 때 색인 쓰기가 실패했거나, 코어가 꺼진 동안 세션 폴더를 지웠다)
        let paths = temp_paths();
        session_in(&paths, "aaaa1111", "/w", "살아 있는 보드", &[]);
        let idx = Arc::new(MemIndex::default());
        let hub = Hub::load(paths.clone(), vec![], idx.clone()).unwrap();
        hub.catch_up_search();
        let orphans: Vec<crate::search::SearchDoc> = (1..=5)
            .map(|i| crate::search::SearchDoc {
                session_id: "gone".into(),
                kind: SearchKind::Agent,
                seq: Some(i),
                board_item_id: None,
                ts: u64::MAX / 2,
                parent_tool_call_id: None,
                text: "지운 세션의 보드".into(),
            })
            .collect();
        idx.put_messages("gone", &orphans, 5).unwrap();
        let r = hub.search(SearchParams { limit: Some(2), ..query("보드") }).unwrap();
        assert_eq!((r.hits.iter().map(|h| h.session_id.as_str()).collect::<Vec<_>>(), r.more), (vec!["aaaa1111"], false));
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn search_tells_it_is_still_catching_up() {
        let (paths, hub) = search_hub();
        hub.search_catching_up.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(hub.search(query("보드")).unwrap().indexing);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    fn found(idx: &MemIndex, q: &str) -> Vec<String> {
        let q = SearchQuery { terms: crate::search::parse_query(q), sessions: None, kinds: vec![], limit: 100 };
        idx.query(&q).unwrap().into_iter().map(|d| d.session_id).collect()
    }

    #[test]
    fn core_start_catches_up_every_session() {
        let paths = temp_paths();
        session_with_turn(&paths, "aaaa1111", "첫 세션 질문");
        session_with_turn(&paths, "bbbb2222", "둘째 세션 질문");
        let idx = Arc::new(MemIndex::default());
        let hub = Hub::load(paths.clone(), vec![], idx.clone()).unwrap();
        assert!(found(&idx, "질문").is_empty());
        assert_eq!(hub.catch_up_search(), (2, 2));
        let mut sessions = found(&idx, "질문");
        sessions.sort(); // 순서는 최신 순이라 만든 시각(같은 밀리초일 수 있다)에 달렸다
        assert_eq!(sessions, ["aaaa1111", "bbbb2222"]);
        assert_eq!(hub.catch_up_search(), (2, 0), "다시 해도 넣을 것이 없다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn reindex_rebuilds_the_search_index_too() {
        let paths = temp_paths();
        session_with_turn(&paths, "aaaa1111", "다시 만들 글");
        let idx = Arc::new(MemIndex::default());
        let stale = crate::search::SearchDoc {
            session_id: "gone".into(),
            kind: porchr_proto::rpc::SearchKind::Agent,
            seq: Some(1),
            board_item_id: None,
            ts: 0,
            parent_tool_call_id: None,
            text: "다시 만들기 전의 글".into(),
        };
        idx.put_messages("gone", &[stale], 1).unwrap();
        assert_eq!(reindex(&paths, idx.clone()).unwrap(), 1);
        assert_eq!(found(&idx, "다시"), ["aaaa1111"], "옛 문서는 지우고 원본에서 다시 넣는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    const BOARD_MD: &str = "# 맥락 보드\n\n## 결정\n\n- 손으로 쓴 결정 <!-- b1 seq:1 -->\n  자세히 쓴 까닭\n";

    #[test]
    fn core_start_reads_boards_into_the_search_index() {
        let paths = temp_paths();
        session_with_turn(&paths, "aaaa1111", "질문");
        let board = paths.sessions_dir().join("aaaa1111").join(crate::board::FILE_NAME);
        std::fs::write(&board, BOARD_MD).unwrap();
        let idx = Arc::new(MemIndex::default());
        let hub = Hub::load(paths.clone(), vec![], idx.clone()).unwrap();
        hub.catch_up_search();
        assert_eq!(found(&idx, "까닭"), ["aaaa1111"]);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD_MD, "색인에 넣으려고 board.md를 고쳐 쓰지 않는다");
        // reindex도 보드를 넣는다
        idx.clear_docs().unwrap();
        reindex(&paths, idx.clone()).unwrap();
        assert_eq!(found(&idx, "손으로"), ["aaaa1111"]);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn board_changes_are_searchable_at_once() {
        let paths = temp_paths();
        session_with_turn(&paths, "aaaa1111", "질문");
        let idx = Arc::new(MemIndex::default());
        let hub = Hub::load(paths.clone(), vec![], idx.clone()).unwrap();
        let s = hub.resolve("aaaa1111").unwrap();
        let add = BoardAddParams {
            session_id: s.id.clone(),
            kind: porchr_proto::BoardKind::Decision,
            text: "검색은 trigram".into(),
            detail: None,
            seq: None,
            tool_call_id: None,
            by: None,
            launch_id: None,
        };
        let item = hub.board_add(&s, add).await.unwrap();
        assert_eq!(found(&idx, "trigram"), ["aaaa1111"]);
        hub.board_remove(&s, BoardRemoveParams { session_id: s.id.clone(), id: item.id, by: None, launch_id: None }).unwrap();
        assert!(found(&idx, "trigram").is_empty(), "지운 항목은 찾지 않는다");
        // 밖에서 board.md를 고치면 보드 감시가 다시 읽는다: 그 길도 같은 곳을 지난다
        std::fs::write(s.board_path(), BOARD_MD).unwrap();
        let board = s.refresh_board_if_loaded().expect("다시 읽었다");
        hub.board_changed(&s, board, "file");
        assert_eq!(found(&idx, "까닭"), ["aaaa1111"]);
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn board_index_follows_the_board_now_not_an_older_snapshot() {
        let paths = temp_paths();
        session_with_turn(&paths, "aaaa1111", "질문");
        let idx = Arc::new(MemIndex::default());
        let hub = Hub::load(paths.clone(), vec![], idx.clone()).unwrap();
        let s = hub.resolve("aaaa1111").unwrap();
        let add = |text: &str| BoardAddParams {
            session_id: s.id.clone(),
            kind: porchr_proto::BoardKind::Note,
            text: text.into(),
            detail: None,
            seq: None,
            tool_call_id: None,
            by: None,
            launch_id: None,
        };
        hub.board_add(&s, add("먼저 더한 항목")).await.unwrap();
        let older = s.board_get().unwrap();
        hub.board_add(&s, add("나중 더한 항목")).await.unwrap();
        // 두 보드 고치기가 고친 차례와 다르게 색인에 닿았다 (먼저 고친 쪽이 늦게 닿음)
        hub.board_changed(&s, older, "client");
        assert_eq!(found(&idx, "나중"), ["aaaa1111"], "늦게 닿은 옛 보드가 새 항목을 덮지 않는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn editing_a_board_that_was_never_opened_is_searchable() {
        let paths = temp_paths();
        session_with_turn(&paths, "aaaa1111", "질문");
        let idx = Arc::new(MemIndex::default());
        let hub = Hub::load(paths.clone(), vec![], idx.clone()).unwrap();
        hub.catch_up_search();
        // 코어가 뜬 뒤 아무도 열지 않은 보드를 nvim으로 고쳤다
        let board = paths.sessions_dir().join("aaaa1111").join(crate::board::FILE_NAME);
        std::fs::write(&board, BOARD_MD).unwrap();
        hub.refresh_boards("file");
        assert_eq!(found(&idx, "까닭"), ["aaaa1111"]);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD_MD, "읽기만 한다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn reindex_goes_on_when_one_board_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let paths = temp_paths();
        session_with_turn(&paths, "aaaa1111", "첫 세션 글");
        session_with_turn(&paths, "bbbb2222", "둘째 세션 글");
        let bad = paths.sessions_dir().join("aaaa1111").join(crate::board::FILE_NAME);
        std::fs::write(&bad, BOARD_MD).unwrap();
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).unwrap();
        let idx = Arc::new(MemIndex::default());
        let n = reindex(&paths, idx.clone());
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(n.unwrap(), 2, "읽지 못한 보드가 있어도 끝까지 간다");
        let mut sessions = found(&idx, "세션 글");
        sessions.sort();
        assert_eq!(sessions, ["aaaa1111", "bbbb2222"], "그 세션의 메시지도 넣는다");
        std::fs::remove_dir_all(paths.state.parent().unwrap()).unwrap();
    }

    #[test]
    fn choose_option_by_id_or_decision() {
        let opts = vec![opt("a1", PermissionOptionKind::AllowOnce), opt("a2", PermissionOptionKind::AllowAlways), opt("r1", PermissionOptionKind::RejectOnce)];
        assert_eq!(choose_option(&opts, Some("a2"), None).unwrap().option_id, "a2");
        assert!(choose_option(&opts, Some("zz"), None).is_err());
        assert_eq!(choose_option(&opts, None, Some(Decision::Allow)).unwrap().option_id, "a1");
        assert_eq!(choose_option(&opts, None, Some(Decision::Deny)).unwrap().option_id, "r1");
        assert!(choose_option(&opts, None, Some(Decision::Cancelled)).is_err());
        assert!(choose_option(&opts, None, None).is_err());
        // 답 목록이 비어도 allow/deny는 된다
        assert_eq!(choose_option(&[], None, Some(Decision::Allow)).unwrap().kind, PermissionOptionKind::AllowOnce);
    }
}
