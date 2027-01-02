//! 코어가 요청을 받지 않은 까닭 (타입 있는 오류).
//!
//! - domain·서브시스템·Hub는 까닭의 종류([`Kind`])와 RPC 오류 code만 돌려준다 ([`Fault`]). 글을 만들지 않는다
//! - 글은 가장자리(RPC 서버, `rpc.rs`)가 읽는 쪽의 언어로 만든다 ([`Fault::rpc`]): 사용자에게는 설정의 글 언어, porchr MCP 서버를 거쳐
//!   에이전트(Claude)에게 가는 것은 영어 하나. 그래서 코어 안쪽은 "이 글을 누가 읽나"를 넘겨받지 않는다
//! - RPC 오류의 `data`에 종류 이름(`{"kind": …}`)을 싣는다: 클라이언트는 글 대신 code와 종류로 가른다
//! - 세션 기록·알림에도 남기는 까닭(띄우기 문이 막았다 등)은 기록의 다른 글처럼 그때 설정의 글 언어로 만든 글을 싣는다
//!   ([`Kind::Recorded`]: 기록과 답이 같은 글이어야 한다)
//! - code와 글은 옛 코드(오류가 생긴 자리에서 글을 만들던 때)와 같다. 시험이 종류마다 두 언어의 글을 본다

use porchr_proto::rpc::{code, RpcError};
use porchr_proto::Lang;

/// 받지 않은 까닭 하나: RPC 오류 code와 종류
#[derive(Debug, Clone)]
pub struct Fault {
    pub code: i64,
    pub kind: Kind,
}

impl From<Kind> for Fault {
    fn from(kind: Kind) -> Self {
        Fault { code: kind.code(), kind }
    }
}

/// 안쪽 오류 (파일 쓰기·설정 읽기 등의 `anyhow` 사슬). 사슬의 문맥은 그때 설정의 글 언어로 만들어져 있다
#[derive(Debug, Clone)]
pub struct Cause {
    /// 사슬 전체 (`{e:#}`)
    full: String,
    /// 다른 언어로 줄 때 싣는 것: 맨 아래 OS 오류만 (OS 오류가 아니면 빈 글). None이면 늘 사슬 전체
    os: Option<String>,
}

impl Cause {
    /// 늘 사슬 전체를 싣는다
    pub fn any(e: &anyhow::Error) -> Self {
        Cause { full: format!("{e:#}"), os: None }
    }

    /// 파일 읽기·쓰기 오류: 설정의 글 언어로 줄 때는 사슬 전체, 다른 언어로 줄 때(에이전트에게 영어)는 맨 아래 OS 오류만
    pub fn io(e: &anyhow::Error) -> Self {
        let os = e.root_cause().downcast_ref::<std::io::Error>().map(|io| io.to_string()).unwrap_or_default();
        Cause { full: format!("{e:#}"), os: Some(os) }
    }

    fn text(&self, lang: Lang, own: Lang) -> &str {
        match &self.os {
            Some(os) if lang != own => os,
            _ => &self.full,
        }
    }
}

/// 까닭의 종류. 이름은 `data.kind`가 된다 ([`Kind::name`])
#[derive(Debug, Clone)]
pub enum Kind {
    // ── 세션 찾기·살아 있나
    SessionNotFound { key: String },
    /// 세션 id 앞부분이 너무 짧다
    SessionNotFoundShort { key: String },
    SessionAmbiguous { key: String },
    AlreadyDeleted { id: String },
    Deleting { id: String },
    Busy,
    NotInTurn { state: String },
    NoProcess,
    ExitedAtOnce,

    // ── 만들기·sub
    UnknownAgent { name: String, agents: String },
    UnknownMode { mode: String, modes: String },
    /// sub가 부모의 모드와 다른 모드를 받았다 (`mode`: 부모의 모드, 없으면 처음 띄울 때 정한다)
    SubModeFixed { mode: Option<String> },
    /// 다른 에이전트로 띄우려는데 그 에이전트의 권한 모드를 처음 실행 창의 셋에 맞출 수 없다
    CannotMix { agent: String, parent: String },
    /// 고른 에이전트의 CLI를 찾지 못했다
    PickedAgentMissing { name: String, command: String },
    CwdNotDir { path: String },
    CwdNotAbsolute { path: String },
    CreateFailed(Cause),
    ParentNotFound(Box<Fault>),
    ParentDeleting { id: String },
    ParentGone { id: String },
    ParentIsSub { id: String, main: String },
    SubCwdOutside { cwd: String, parent: String },

    // ── 설정·처음 실행
    /// 설정 파일을 읽지 못했다: 설정의 글 언어로 줄 때는 읽기 오류 그대로, 다른 언어로 줄 때(에이전트에게 영어)는 어느 파일인지만
    /// (어디가 틀렸는지는 설정의 글 언어라 싣지 않는다)
    BadConfig { error: String, path: String },
    SetupAnswerBad { error: String },
    BadSetupChoice { choice: String },
    BadSetupKeymap { name: String },
    SetupWriteFailed { error: String },

    // ── agent spec·권한 모드 (에이전트 CLI에 묻기)
    SpecNothing,
    SpecEmpty { field: String },
    SpecBadEffort { effort: String, agent: String, levels: String },
    SpecEffortNotForModel { model: String, effort: String, levels: String },
    /// 에이전트가 고른 effort: 그 모델은 effort를 받지 않는다
    SpecModelNoEffort { model: String, effort: String },
    /// 에이전트가 고른 모델이 모델 목록에 없다
    SpecUnknownModel { model: String, models: String },
    /// CLI가 spec 바꾸기를 거절했다 (`unsupported`: 그 어댑터가 하지 못한다)
    SpecRefused { unsupported: bool, why: String },
    AgentNoAnswer { what: String },
    AgentUnsupported { agent: String, what: String },
    ModeNoCycle { agent: String },
    /// CLI가 권한 모드를 거절했다: CLI의 글 그대로 (모드가 여럿이면 모드마다)
    ModeRefused { why: String },
    /// 권한 모드를 띄울 때만 정하는 에이전트인데 턴이 돈다
    ModeNeedsIdle { agent: String },
    /// 도는 턴은 앞 권한 모드로 끝까지 도는 에이전트의 모드를 턴 중에 바꾸려 했다
    ModeAfterTurn { agent: String },
    /// 권한 모드를 띄울 때만 정하는 에이전트인데 뒤에서 도는 일이 남았다 (다시 띄우면 끊긴다)
    ModeStopsWork { agent: String, tasks: u32 },

    // ── 권한 요청·질문 답
    PermissionNotPending { id: String },
    NoPermissionPending,
    ManyPending { ids: String },
    QuestionNotPending { id: String },
    NoQuestionPending,
    ManyQuestions { ids: String },
    BadAction,
    UnknownOption { id: String },
    NoOption,
    AnswerRequired { key: String },
    NoSuchQuestion { key: String },
    AnswerNotListed { key: String, value: String },
    NumberOutOfRange { key: String, value: String },
    CountOutOfRange { key: String, n: usize },
    AnswerShape { key: String },

    // ── 질문의 그림
    ImageUnsupportedType { n: usize, mime: String, types: String },
    ImageTooBig { n: usize, max_mb: usize },
    ImageNotBase64 { n: usize, error: String },
    ImageTypeMismatch { n: usize, mime: String, found: String },
    ImagesWriteFailed { error: String },

    // ── 검색·이어받기·fork
    EmptyQuery,
    SearchFailed { error: String },
    /// 그 CLI의 기록을 읽는 길이 없다 (`agent`: 보이는 이름)
    AdoptUnsupported { agent: String },
    AdoptNotFound { key: String },
    AdoptAmbiguous { key: String, list: String },
    AdoptUnreadable { key: String, why: String },
    AdoptDeleting { id: String, session: String },
    AdoptLeaving { id: String, session: String },
    AdoptCwdGone { id: String, cwd: String },
    ForkBusy { id: String },
    ForkNoConversation { id: String },
    ForkSourceMissing { id: String },

    // ── 트리·이름·지우기
    RenameFailed { error: String },
    ReorderSame { id: String },
    ReorderOtherGroup { a: String, b: String },
    OrderSaveFailed { error: String },
    FolderReorderSame { cwd: String },
    FolderNoMain { cwd: String },
    FolderOrderSaveFailed { error: String },
    TrashFailed { error: String },
    // ── 휴지통 (`trash.*`)
    TrashNotFound { key: String },
    TrashAmbiguous { key: String },
    TrashRestoreTaken { id: String },
    TrashRestoreFailed { error: String },
    /// `trash.empty`에 `entry`와 `all`이 둘 다 있거나 둘 다 없다
    TrashEmptyWhich,

    // ── 우편함·sub 띄우기
    MailEmpty,
    MailToSelf,
    InboundRefused,
    RateLimited,
    Duplicate,
    InboxFull,
    MailWriteFailed(Cause),
    SubCannotSpawn { id: String, main: String },
    SubLimit { n: usize, max: u32 },
    /// 받는 세션을 띄우지 못했다 (안쪽 까닭의 code·종류 이름 그대로). 안쪽 글은 설정의 글 언어로 만든 기록이라, 다른 언어로 줄 때는
    /// code만 싣는다
    LaunchFailed(Box<Fault>),

    // ── 흐름
    FlowNotFound { key: String },
    HandoffNotFound { id: String },
    SessionNotInFlow { id: String },
    FlowEndWhich,
    FlowEndPending { index: u32, name: String },
    FlowSaveFailed(Cause),
    ReportWriteFailed { path: String, error: String },
    ReportReadFailed { path: String, error: String },
    ReportEmpty { path: String },
    HandoffSubCannot { id: String, main: String },
    HandoffEmptyReport,
    HandoffNotInTurn,
    HandoffBusy { subs: usize, queued: usize },
    /// 백그라운드 작업이 남았다: 세션마다 그 작업들 (`1a2b3c4d (npm run dev)`)
    HandoffBackground { tasks: String },
    HandoffClearedAway { id: String },
    HandoffAlreadyDone { index: u32, name: String, id: String },
    HandoffPending { id: String },
    HandoffFlowEnded,
    /// 묻지 않는 넘기기의 상한: 흐름 틀의 단계 수
    HandoffPastTemplate { n: u32 },
    /// 묻지 않는 넘기기의 상한: `[flow] max_steps_without_allow`
    HandoffPastLimit { index: u32, n: u32 },

    // ── RPC 요청 자체
    BadParams { error: String },
    UnknownMethod { method: String },
    WaitNothing,
    WaitSelf,

    // ── 에이전트의 화면 청
    /// 그런 캔버스가 없다 (`list`: 그 세션의 캔버스 폴더에 있는 이름)
    CanvasNotFound { name: String, dir: String, list: String },
    UiRequestNotFound { id: String },

    /// 안쪽 오류 그대로 (직렬화·작업 스레드·어댑터의 오류 글: porchr가 만든 글이 아니다)
    Internal { error: String },
    /// 세션 기록·알림에도 남긴 글: 그때 설정의 글 언어로 만들었고, 답도 같은 글이다 (`name`은 종류 이름)
    Recorded { code: i64, name: &'static str, text: String },
}

impl Kind {
    /// RPC 오류 code
    pub fn code(&self) -> i64 {
        self.id().0
    }

    /// 종류 이름 (`data.kind`)
    pub fn name(&self) -> &'static str {
        self.id().1
    }

    fn id(&self) -> (i64, &'static str) {
        use Kind::*;
        match self {
            SessionNotFound { .. } => (code::SESSION_NOT_FOUND, "session_not_found"),
            SessionNotFoundShort { .. } => (code::SESSION_NOT_FOUND, "session_key_too_short"),
            SessionAmbiguous { .. } => (code::SESSION_AMBIGUOUS, "session_ambiguous"),
            AlreadyDeleted { .. } => (code::SESSION_NOT_FOUND, "already_deleted"),
            Deleting { .. } => (code::SESSION_DELETING, "session_deleting"),
            Busy => (code::SESSION_BUSY, "busy"),
            NotInTurn { .. } => (code::NOT_IN_TURN, "not_in_turn"),
            NoProcess => (code::NO_PROCESS, "no_process"),
            ExitedAtOnce => (code::NO_PROCESS, "exited_at_once"),
            UnknownAgent { .. } => (code::UNSUPPORTED_AGENT, "unknown_agent"),
            UnknownMode { .. } => (code::BAD_PERMISSION_MODE, "unknown_mode"),
            SubModeFixed { .. } => (code::BAD_PERMISSION_MODE, "sub_mode_fixed"),
            CwdNotDir { .. } => (code::BAD_CWD, "cwd_not_dir"),
            CwdNotAbsolute { .. } => (code::BAD_CWD, "cwd_not_absolute"),
            CreateFailed(_) => (code::INTERNAL, "create_failed"),
            ParentNotFound(_) => (code::BAD_PARENT, "parent_not_found"),
            CannotMix { .. } => (code::UNSUPPORTED_AGENT, "cannot_mix_agents"),
            PickedAgentMissing { .. } => (code::UNSUPPORTED_AGENT, "picked_agent_missing"),
            ParentDeleting { .. } => (code::SESSION_DELETING, "parent_deleting"),
            ParentGone { .. } => (code::BAD_PARENT, "parent_gone"),
            ParentIsSub { .. } => (code::BAD_PARENT, "parent_is_sub"),
            SubCwdOutside { .. } => (code::BAD_PARENT, "sub_cwd_outside"),
            BadConfig { .. } => (code::BAD_CONFIG, "bad_config"),
            SetupAnswerBad { .. } => (code::BAD_CONFIG, "setup_answer_bad"),
            BadSetupChoice { .. } => (code::BAD_SETUP_CHOICE, "bad_setup_choice"),
            BadSetupKeymap { .. } => (code::BAD_SETUP_KEYMAP, "bad_setup_keymap"),
            SetupWriteFailed { .. } => (code::INTERNAL, "setup_write_failed"),
            SpecNothing => (code::BAD_SPEC, "spec_nothing"),
            SpecEmpty { .. } => (code::BAD_SPEC, "spec_empty"),
            SpecBadEffort { .. } => (code::BAD_SPEC, "spec_bad_effort"),
            SpecEffortNotForModel { .. } => (code::BAD_SPEC, "spec_effort_not_for_model"),
            SpecModelNoEffort { .. } => (code::BAD_SPEC, "spec_model_no_effort"),
            SpecUnknownModel { .. } => (code::BAD_SPEC, "spec_unknown_model"),
            SpecRefused { unsupported: true, .. } => (code::AGENT_UNSUPPORTED, "spec_refused"),
            SpecRefused { unsupported: false, .. } => (code::AGENT_REFUSED, "spec_refused"),
            AgentNoAnswer { .. } => (code::AGENT_NO_ANSWER, "agent_no_answer"),
            AgentUnsupported { .. } => (code::AGENT_UNSUPPORTED, "agent_unsupported"),
            AdoptUnsupported { .. } => (code::AGENT_UNSUPPORTED, "adopt_unsupported"),
            ModeNoCycle { .. } => (code::AGENT_UNSUPPORTED, "mode_no_cycle"),
            ModeRefused { .. } => (code::AGENT_REFUSED, "mode_refused"),
            ModeNeedsIdle { .. } => (code::SESSION_BUSY, "mode_needs_idle"),
            ModeAfterTurn { .. } => (code::SESSION_BUSY, "mode_after_turn"),
            ModeStopsWork { .. } => (code::SESSION_BUSY, "mode_stops_work"),
            PermissionNotPending { .. } => (code::PERMISSION_NOT_FOUND, "permission_not_pending"),
            NoPermissionPending => (code::PERMISSION_NOT_FOUND, "no_permission_pending"),
            ManyPending { .. } => (code::PERMISSION_NOT_FOUND, "many_pending"),
            QuestionNotPending { .. } => (code::ELICITATION_NOT_FOUND, "question_not_pending"),
            NoQuestionPending => (code::ELICITATION_NOT_FOUND, "no_question_pending"),
            ManyQuestions { .. } => (code::ELICITATION_NOT_FOUND, "many_questions"),
            BadAction => (code::INVALID_PARAMS, "bad_action"),
            UnknownOption { .. } => (code::INVALID_PARAMS, "unknown_option"),
            NoOption => (code::INVALID_PARAMS, "no_option"),
            AnswerRequired { .. } => (code::INVALID_PARAMS, "answer_required"),
            NoSuchQuestion { .. } => (code::INVALID_PARAMS, "no_such_question"),
            AnswerNotListed { .. } => (code::INVALID_PARAMS, "answer_not_listed"),
            NumberOutOfRange { .. } => (code::INVALID_PARAMS, "number_out_of_range"),
            CountOutOfRange { .. } => (code::INVALID_PARAMS, "count_out_of_range"),
            AnswerShape { .. } => (code::INVALID_PARAMS, "answer_shape"),
            ImageUnsupportedType { .. } => (code::INVALID_PARAMS, "image_unsupported_type"),
            ImageTooBig { .. } => (code::INVALID_PARAMS, "image_too_big"),
            ImageNotBase64 { .. } => (code::INVALID_PARAMS, "image_not_base64"),
            ImageTypeMismatch { .. } => (code::INVALID_PARAMS, "image_type_mismatch"),
            ImagesWriteFailed { .. } => (code::INTERNAL, "images_write_failed"),
            EmptyQuery => (code::INVALID_PARAMS, "empty_query"),
            SearchFailed { .. } => (code::INTERNAL, "search_failed"),
            AdoptNotFound { .. } => (code::AGENT_SESSION_NOT_FOUND, "adopt_not_found"),
            AdoptAmbiguous { .. } => (code::SESSION_AMBIGUOUS, "adopt_ambiguous"),
            AdoptUnreadable { .. } => (code::AGENT_SESSION_NOT_FOUND, "adopt_unreadable"),
            AdoptDeleting { .. } => (code::SESSION_DELETING, "adopt_deleting"),
            AdoptLeaving { .. } => (code::AGENT_SESSION_TAKEN, "adopt_leaving"),
            AdoptCwdGone { .. } => (code::BAD_CWD, "adopt_cwd_gone"),
            ForkBusy { .. } => (code::SESSION_BUSY, "fork_busy"),
            ForkNoConversation { .. } => (code::INVALID_PARAMS, "fork_no_conversation"),
            ForkSourceMissing { .. } => (code::AGENT_SESSION_MISSING, "fork_source_missing"),
            RenameFailed { .. } => (code::INTERNAL, "rename_failed"),
            ReorderSame { .. } => (code::INVALID_PARAMS, "reorder_same"),
            ReorderOtherGroup { .. } => (code::INVALID_PARAMS, "reorder_other_group"),
            OrderSaveFailed { .. } => (code::INTERNAL, "order_save_failed"),
            FolderReorderSame { .. } => (code::INVALID_PARAMS, "folder_reorder_same"),
            FolderNoMain { .. } => (code::INVALID_PARAMS, "folder_no_main"),
            FolderOrderSaveFailed { .. } => (code::INTERNAL, "folder_order_save_failed"),
            TrashFailed { .. } => (code::TRASH_FAILED, "trash_failed"),
            TrashNotFound { .. } => (code::TRASH_NOT_FOUND, "trash_not_found"),
            TrashAmbiguous { .. } => (code::SESSION_AMBIGUOUS, "trash_ambiguous"),
            TrashRestoreTaken { .. } => (code::TRASH_RESTORE_TAKEN, "trash_restore_taken"),
            TrashRestoreFailed { .. } => (code::INTERNAL, "trash_restore_failed"),
            TrashEmptyWhich => (code::INVALID_PARAMS, "trash_empty_which"),
            MailEmpty => (code::INVALID_PARAMS, "message_empty"),
            MailToSelf => (code::INVALID_PARAMS, "message_to_self"),
            InboundRefused => (code::INBOUND_REFUSED, "inbound_refused"),
            RateLimited => (code::RATE_LIMITED, "rate_limited"),
            Duplicate => (code::DUPLICATE_MESSAGE, "duplicate_message"),
            InboxFull => (code::INBOX_FULL, "inbox_full"),
            MailWriteFailed(_) => (code::INTERNAL, "inbox_write_failed"),
            SubCannotSpawn { .. } => (code::BAD_PARENT, "sub_cannot_spawn"),
            SubLimit { .. } => (code::SUB_LIMIT, "sub_limit"),
            LaunchFailed(inner) => (inner.code, inner.kind.name()),
            FlowNotFound { .. } => (code::FLOW_NOT_FOUND, "flow_not_found"),
            HandoffNotFound { .. } => (code::FLOW_NOT_FOUND, "handoff_not_found"),
            SessionNotInFlow { .. } => (code::FLOW_NOT_FOUND, "session_not_in_flow"),
            FlowEndWhich => (code::INVALID_PARAMS, "flow_end_which"),
            FlowEndPending { .. } => (code::HANDOFF_NOT_ALLOWED, "flow_end_pending"),
            FlowSaveFailed(_) => (code::INTERNAL, "flow_save_failed"),
            ReportWriteFailed { .. } => (code::INTERNAL, "report_write_failed"),
            ReportReadFailed { .. } => (code::INTERNAL, "report_read_failed"),
            ReportEmpty { .. } => (code::HANDOFF_NOT_ALLOWED, "report_empty"),
            HandoffSubCannot { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_from_sub"),
            HandoffEmptyReport => (code::HANDOFF_NOT_ALLOWED, "handoff_empty_report"),
            HandoffNotInTurn => (code::HANDOFF_NOT_ALLOWED, "handoff_not_in_turn"),
            HandoffBusy { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_busy"),
            HandoffBackground { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_background"),
            HandoffClearedAway { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_cleared_away"),
            HandoffAlreadyDone { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_already_done"),
            HandoffPending { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_pending"),
            HandoffFlowEnded => (code::HANDOFF_NOT_ALLOWED, "flow_ended"),
            HandoffPastTemplate { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_past_template"),
            HandoffPastLimit { .. } => (code::HANDOFF_NOT_ALLOWED, "handoff_past_limit"),
            BadParams { .. } => (code::INVALID_PARAMS, "bad_params"),
            UnknownMethod { .. } => (code::METHOD_NOT_FOUND, "unknown_method"),
            WaitNothing => (code::INVALID_PARAMS, "wait_nothing"),
            WaitSelf => (code::INVALID_PARAMS, "wait_self"),
            CanvasNotFound { .. } => (code::CANVAS_NOT_FOUND, "canvas_not_found"),
            UiRequestNotFound { .. } => (code::UI_REQUEST_NOT_FOUND, "ui_request_not_found"),
            Internal { .. } => (code::INTERNAL, "internal"),
            Recorded { code, name, .. } => (*code, name),
        }
    }
}

impl Fault {
    /// 세션 기록·알림에 남긴 글을 그대로 싣는 까닭 ([`Kind::Recorded`])
    pub fn recorded(code: i64, name: &'static str, text: String) -> Self {
        Kind::Recorded { code, name, text }.into()
    }

    /// 안쪽 오류 그대로 ([`Kind::Internal`])
    pub fn internal(error: impl ToString) -> Self {
        Kind::Internal { error: error.to_string() }.into()
    }

    /// RPC 오류 (가장자리에서): `lang`은 읽는 쪽의 언어, `own`은 설정의 글 언어 (안쪽 오류 사슬·기록 글의 언어)
    pub fn rpc(&self, lang: Lang, own: Lang) -> RpcError {
        RpcError { code: self.code, message: self.text(lang, own), data: Some(serde_json::json!({ "kind": self.kind.name() })) }
    }

    /// 세션 기록·알림에 남기는 글: 기록의 다른 글처럼 설정의 글 언어로
    pub fn record_text(&self) -> String {
        let own = porchr_client::lang::current();
        self.text(own, own)
    }

    /// 사람이 읽는 글. `lang`은 읽는 쪽의 언어, `own`은 설정의 글 언어
    pub fn text(&self, lang: Lang, own: Lang) -> String {
        let l = lang.code();
        use Kind::*;
        let s = match &self.kind {
            SessionNotFound { key } => t!("hub.session_not_found", locale = l, key = key),
            SessionNotFoundShort { key } => t!("hub.session_not_found_short", locale = l, key = key),
            SessionAmbiguous { key } => t!("hub.session_ambiguous", locale = l, key = key),
            AlreadyDeleted { id } => t!("hub.already_deleted", locale = l, id = id),
            Deleting { id } => t!("hub.session_deleting", locale = l, id = id),
            Busy => t!("hub.busy", locale = l),
            NotInTurn { state } => t!("hub.not_in_turn", locale = l, state = state),
            NoProcess => t!("hub.no_process", locale = l),
            CannotMix { agent, parent } => t!("hub.cannot_mix_agents", locale = l, agent = agent, parent = parent),
            PickedAgentMissing { name, command } => t!("hub.agent_not_found", locale = l, name = name, command = command),
            ExitedAtOnce => t!("hub.exited_at_once", locale = l),
            UnknownAgent { name, agents } => t!("hub.unknown_agent", locale = l, name = name, agents = agents),
            UnknownMode { mode, modes } => t!("hub.unknown_mode", locale = l, mode = mode, modes = modes),
            SubModeFixed { mode } => {
                let shown = mode.as_deref().map(std::borrow::Cow::Borrowed).unwrap_or_else(|| t!("hub.mode_at_first_launch", locale = l));
                t!("hub.sub_mode_fixed", locale = l, mode = shown)
            }
            CwdNotDir { path } => t!("hub.cwd_not_dir", locale = l, path = path),
            CwdNotAbsolute { path } => t!("hub.cwd_not_absolute", locale = l, path = path),
            CreateFailed(c) => t!("hub.create_failed", locale = l, error = c.text(lang, own)),
            ParentNotFound(inner) => t!("hub.parent_not_found", locale = l, error = inner.text(lang, own)),
            ParentDeleting { id } => t!("hub.parent_deleting", locale = l, id = id),
            ParentGone { id } => t!("hub.parent_gone", locale = l, id = id),
            ParentIsSub { id, main } => t!("hub.parent_is_sub", locale = l, id = id, main = main),
            SubCwdOutside { cwd, parent } => t!("hub.sub_cwd_outside", locale = l, cwd = cwd, parent = parent),
            BadConfig { error, .. } if lang == own => error.into(),
            BadConfig { path, .. } => t!("hub.config_unreadable", locale = l, path = path),
            SetupAnswerBad { error } => t!("hub.setup_answer_bad", locale = l, error = error),
            BadSetupChoice { choice } => t!("hub.bad_setup_choice", locale = l, choice = choice),
            BadSetupKeymap { name } => t!("hub.bad_setup_keymap", locale = l, name = name, max = porchr_proto::SETUP_KEYMAP_MAX),
            SetupWriteFailed { error } => t!("hub.setup_write_failed", locale = l, error = error),
            SpecNothing => t!("hub.spec_nothing", locale = l),
            SpecEmpty { field } => t!("hub.spec_empty", locale = l, field = field),
            SpecBadEffort { effort, agent, levels } => t!("hub.spec_bad_effort", locale = l, effort = effort, agent = agent, levels = levels),
            SpecEffortNotForModel { model, effort, levels } => t!("hub.spec_effort_not_for_model", locale = l, model = model, effort = effort, levels = levels),
            SpecModelNoEffort { model, effort } => t!("hub.spec_model_no_effort", locale = l, model = model, effort = effort),
            SpecUnknownModel { model, models } => t!("hub.spec_unknown_model", locale = l, model = model, models = models),
            SpecRefused { why, .. } => t!("hub.spec_refused", locale = l, why = why),
            AgentNoAnswer { what } => t!("hub.agent_no_answer", locale = l, what = what),
            AgentUnsupported { agent, what } => t!("hub.agent_unsupported", locale = l, agent = agent, what = what),
            ModeNoCycle { agent } => t!("hub.mode_no_cycle", locale = l, agent = agent),
            ModeRefused { why } => t!("hub.mode_refused", locale = l, why = why),
            ModeNeedsIdle { agent } => t!("hub.mode_needs_idle", locale = l, agent = agent),
            ModeAfterTurn { agent } => t!("hub.mode_after_turn", locale = l, agent = agent),
            ModeStopsWork { agent, tasks } => t!("hub.mode_stops_work", locale = l, agent = agent, n = tasks),
            PermissionNotPending { id } => t!("hub.permission_not_pending", locale = l, id = id),
            NoPermissionPending => t!("hub.no_permission_pending", locale = l),
            ManyPending { ids } => t!("hub.many_pending", locale = l, ids = ids),
            QuestionNotPending { id } => t!("hub.question_not_pending", locale = l, id = id),
            NoQuestionPending => t!("hub.no_question_pending", locale = l),
            ManyQuestions { ids } => t!("hub.many_questions", locale = l, ids = ids),
            BadAction => t!("hub.bad_action", locale = l),
            UnknownOption { id } => t!("hub.unknown_option", locale = l, id = id),
            NoOption => t!("hub.no_option", locale = l),
            AnswerRequired { key } => t!("hub.answer_required", locale = l, key = key),
            NoSuchQuestion { key } => t!("hub.no_such_question", locale = l, key = key),
            AnswerNotListed { key, value } => t!("hub.answer_not_listed", locale = l, key = key, value = value),
            NumberOutOfRange { key, value } => t!("hub.number_out_of_range", locale = l, key = key, value = value),
            CountOutOfRange { key, n } => t!("hub.count_out_of_range", locale = l, key = key, n = n),
            AnswerShape { key } => t!("hub.answer_shape", locale = l, key = key),
            ImageUnsupportedType { n, mime, types } => t!("images.unsupported_type", locale = l, n = n, mime = mime, types = types),
            ImageTooBig { n, max_mb } => t!("images.too_big", locale = l, n = n, max = max_mb),
            ImageNotBase64 { n, error } => t!("images.not_base64", locale = l, n = n, error = error),
            ImageTypeMismatch { n, mime, found } => t!("images.type_mismatch", locale = l, n = n, mime = mime, found = found),
            ImagesWriteFailed { error } => t!("hub.images_write_failed", locale = l, error = error),
            EmptyQuery => t!("hub.empty_query", locale = l),
            SearchFailed { error } => t!("hub.search_failed", locale = l, error = error),
            AdoptNotFound { key } => t!("hub.adopt_not_found", locale = l, key = key),
            AdoptAmbiguous { key, list } => t!("hub.adopt_ambiguous", locale = l, key = key, list = list),
            AdoptUnsupported { agent } => t!("hub.adopt_unsupported", locale = l, agent = agent),
            AdoptUnreadable { key, why } => t!("hub.adopt_unreadable", locale = l, key = key, why = why),
            AdoptDeleting { id, session } => t!("hub.adopt_deleting", locale = l, id = id, session = session),
            AdoptLeaving { id, session } => t!("hub.adopt_leaving", locale = l, id = id, session = session),
            AdoptCwdGone { id, cwd } => t!("hub.adopt_cwd_gone", locale = l, id = id, cwd = cwd),
            ForkBusy { id } => t!("hub.fork_busy", locale = l, id = id),
            ForkNoConversation { id } => t!("hub.fork_no_conversation", locale = l, id = id),
            ForkSourceMissing { id } => t!("hub.fork_source_missing", locale = l, id = id),
            RenameFailed { error } => t!("hub.rename_failed", locale = l, error = error),
            ReorderSame { id } => t!("hub.reorder_same", locale = l, id = id),
            ReorderOtherGroup { a, b } => t!("hub.reorder_other_group", locale = l, a = a, b = b),
            OrderSaveFailed { error } => t!("hub.order_save_failed", locale = l, error = error),
            FolderReorderSame { cwd } => t!("hub.folder_reorder_same", locale = l, cwd = cwd),
            FolderNoMain { cwd } => t!("hub.folder_no_main", locale = l, cwd = cwd),
            FolderOrderSaveFailed { error } => t!("hub.folder_order_save_failed", locale = l, error = error),
            TrashFailed { error } => t!("hub.trash_failed", locale = l, error = error),
            TrashNotFound { key } => t!("hub.trash_not_found", locale = l, key = key),
            TrashAmbiguous { key } => t!("hub.trash_ambiguous", locale = l, key = key),
            TrashRestoreTaken { id } => t!("hub.trash_restore_taken", locale = l, id = id),
            TrashRestoreFailed { error } => t!("hub.trash_restore_failed", locale = l, error = error),
            TrashEmptyWhich => t!("hub.trash_empty_which", locale = l),
            MailEmpty => t!("mail.empty", locale = l),
            MailToSelf => t!("mail.to_self", locale = l),
            InboundRefused => t!("mail.inbound_refused", locale = l),
            RateLimited => t!("mail.rate_limited", locale = l, n = crate::hub::RATE_MAX, minutes = crate::hub::RATE_WINDOW_MS / 60_000),
            Duplicate => t!("mail.duplicate", locale = l),
            InboxFull => t!("mail.inbox_full", locale = l, n = crate::inbox::MAX_QUEUED),
            MailWriteFailed(c) => t!("mail.write_failed", locale = l, error = c.text(lang, own)),
            SubCannotSpawn { id, main } => t!("mail.sub_cannot_spawn", locale = l, id = id, main = main),
            SubLimit { n, max } => t!("mail.sub_limit", locale = l, n = n, max = max),
            LaunchFailed(inner) if lang == own => inner.text(lang, own).into(),
            LaunchFailed(inner) => t!("mail.launch_failed", locale = l, code = inner.code),
            FlowNotFound { key } => t!("flow.not_found", locale = l, key = key),
            HandoffNotFound { id } => t!("flow.handoff_not_found", locale = l, id = id),
            SessionNotInFlow { id } => t!("flow.session_not_in_flow", locale = l, id = id),
            FlowEndWhich => t!("flow.end_which", locale = l),
            FlowEndPending { index, name } => t!("flow.end_pending", locale = l, index = index, name = name),
            FlowSaveFailed(c) => t!("flow.save_failed", locale = l, error = c.text(lang, own)),
            ReportWriteFailed { path, error } => t!("flow.report_write_failed", locale = l, path = path, error = error),
            ReportReadFailed { path, error } => t!("flow.report_read_failed", locale = l, path = path, error = error),
            ReportEmpty { path } => t!("flow.report_empty", locale = l, path = path),
            HandoffSubCannot { id, main } => t!("flow.sub_cannot", locale = l, id = id, main = main),
            HandoffEmptyReport => t!("flow.empty_report", locale = l),
            HandoffNotInTurn => t!("flow.not_in_turn", locale = l),
            HandoffBusy { subs, queued } => t!("flow.busy", locale = l, subs = subs, queued = queued),
            HandoffBackground { tasks } => t!("flow.background", locale = l, tasks = tasks),
            HandoffClearedAway { id } => t!("flow.cleared_away", locale = l, id = id),
            HandoffAlreadyDone { index, name, id } => t!("flow.already_handed_off", locale = l, index = index, name = name, id = id),
            HandoffPending { id } => t!("flow.pending", locale = l, id = id),
            HandoffFlowEnded => t!("flow.ended", locale = l),
            HandoffPastTemplate { n } => t!("flow.past_template", locale = l, n = n),
            HandoffPastLimit { index, n } => t!("flow.past_limit", locale = l, index = index, n = n),
            BadParams { error } => t!("rpc.bad_params", locale = l, error = error),
            UnknownMethod { method } => t!("rpc.unknown_method", locale = l, method = method),
            WaitNothing => t!("rpc.wait_nothing", locale = l),
            WaitSelf => t!("rpc.wait_self", locale = l),
            CanvasNotFound { name, dir, list } => t!("rpc.canvas_not_found", locale = l, name = name, dir = dir, list = list),
            UiRequestNotFound { id } => t!("rpc.ui_request_not_found", locale = l, id = id),
            Internal { error } => error.into(),
            Recorded { text, .. } => text.into(),
        };
        s.into_owned()
    }
}

#[cfg(test)]
impl Fault {
    /// 시험: 설정의 글 언어로 만든 글 (옛 `RpcError.message`)
    pub(crate) fn message(&self) -> String {
        self.record_text()
    }
}

#[cfg(test)]
mod tests;
