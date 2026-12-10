//! JSON-RPC 2.0 봉투와 메서드. 전송: Unix 소켓, 한 줄에 메시지 하나.
//!
//! 이름은 메서드 `영역.동작`, 필드는 camelCase다.

use crate::acp::{ElicitationAction, ElicitationValue};
use crate::board::{Board, BoardItem, BoardKind, BoardSection};
use crate::session::Decision;
use std::collections::BTreeMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const JSONRPC: &str = "2.0";

pub mod method {
    pub const HELLO: &str = "core.hello";
    pub const SHUTDOWN: &str = "core.shutdown";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_LIST: &str = "session.list";
    pub const SESSION_PROMPT: &str = "session.prompt";
    pub const SESSION_CLOSE: &str = "session.close";
    /// 세션을 지운다: 지우는 중(`SessionInfo.deleting`)으로 표시하고 바로 답한다 (답 = 받았다, porchr#25). 턴 멈추기·에이전트 프로세스 닫기·
    /// 세션 폴더를 휴지통으로 옮기기·색인에서 빼기는 코어가 뒤에서 한다 (여럿이면 프로세스 닫기를 같이 기다린다). 다 지우면 모든 연결에
    /// `sessions.removed`, 못 지우면 표시를 풀고 `sessions.delete_failed`. 지우는 중인 세션은 `SESSION_DELETING`.
    /// params: [`DeleteParams`], result: [`DeleteResult`]
    pub const SESSION_DELETE: &str = "session.delete";
    pub const SESSION_PERMISSION_RESPOND: &str = "session.permission.respond";
    pub const SESSION_ELICITATION_RESPOND: &str = "session.elicitation.respond";
    pub const SESSION_CANCEL: &str = "session.cancel";
    /// 다른 세션에 글을 보낸다 (세션 우편함). 받는 세션이 쉬면 그 글로 턴을 시작하고, 턴 중이면 그 턴 뒤에 전한다.
    /// params: [`MessageSendParams`], result: [`MessageSendResult`]
    pub const SESSION_MESSAGE_SEND: &str = "session.message.send";
    /// 에이전트가 sub를 띄운다 (`session_spawn`): main 아래 sub를 만들고 첫 글을 우편함으로 보낸다.
    /// params: [`SpawnParams`], result: [`SpawnResult`]
    pub const SESSION_SPAWN: &str = "session.spawn";
    /// 세션의 마지막 턴 결과 (끝 까닭과 마지막 글 그대로)와 지금 상태. params: [`SessionRef`], result: [`SessionResult`]
    pub const SESSION_RESULT: &str = "session.result";
    /// 세션들의 턴이 끝날 때까지 기다린다 (`session_wait`). 시간 제한까지 기다리고 그때의 결과를 준다.
    /// params: [`WaitParams`], result: [`WaitResult`]
    pub const SESSION_WAIT: &str = "session.wait";
    /// 세션 이름을 바꾼다 (사용자가 정한 이름은 자동 이름보다 늘 이긴다). 빈 이름이면 자동 이름으로 되돌린다.
    /// params: [`RenameParams`], result: [`crate::SessionInfo`]
    pub const SESSION_RENAME: &str = "session.rename";
    /// 입력창의 `@경로` 후보: 에이전트 CLI의 파일 후보(Claude Code `file_suggestions`, 그 터미널의 `@` 후보와 같다).
    /// 프로세스가 없거나 CLI의 답이 비면 코어가 세션 폴더에서 찾는다. 모델 호출은 없다.
    /// params: [`FileSuggestionsParams`], result: [`FileSuggestionsResult`]
    pub const SESSION_FILE_SUGGESTIONS: &str = "session.file_suggestions";
    /// 에이전트의 권한 모드를 세션 안에서 바꾼다 (Shift+Tab). `mode`가 없으면 그 CLI 터미널의 차례로 다음 모드
    /// (Claude Code: default → acceptEdits → plan → bypassPermissions → auto → default), CLI가 거절한 모드는 건너뛴다.
    /// 프로세스가 없으면 띄운 뒤 바꾼다. 바뀐 모드는 `session_state.permissionMode`로도 온다.
    /// params: [`PermissionModeSetParams`], result: [`PermissionModeSetResult`]
    pub const SESSION_PERMISSION_MODE_SET: &str = "session.permission_mode.set";
    /// 세션의 agent spec(모델·effort·권한 모드)을 바꾼다 (spec 창, 입력창 `/model`·`/effort`): 모든 UI·CLI가 같은 길이다. 바꿀 칸만 준다.
    /// 세션의 spec은 바로 바뀌고(`SessionInfo.spec`, 출처 `session`), 모델·effort는 그 에이전트의 상태에 따라 간다:
    /// 떠 있지 않으면(띄우기 전, 닫힘) 보내지 않고 다음에 띄울 때 실행 인자로, 쉬는 중이면 바로 보내고 답을 기다린다, 턴이 도는 중이면 그 턴이
    /// 끝난 뒤 다음 질문보다 먼저 보낸다 (`spec.pending`, 한 턴이 한 spec으로 돌게). Claude는 `set_model` → `apply_flag_settings
    /// {"effortLevel"}` → `get_settings` 한 번이고, 모델을 바꾸면 effort가 그 모델 기본값으로 바뀌거나 잘릴 수 있어 spec의 effort를 다시 보낸다.
    /// 권한 모드는 `session.permission_mode.set`과 같은 길로 바로 간다 (모델·effort 뒤에, 그것들이 거절돼도. 답 없이 기한을 다 썼으면
    /// 보내지 않고 `agent_spec rejected`의 `failed`에 `permission_mode`). 바로 보낸 것을 에이전트가 거절하면 spec을 앞 값으로 되돌리고
    /// `AGENT_REFUSED`(CLI의 글 그대로). 받아들였지만 알린 값이 다르면 spec은 그대로 두고 `spec.modelDiffers`·`effortDiffers`.
    /// 대화에는 `agent_spec` 이벤트가 남는다. 설정 파일은 고치지 않는다.
    /// params: [`SpecSetParams`], result: [`SpecSetResult`]
    pub const SESSION_SPEC_SET: &str = "session.spec.set";
    /// 세션 트리에서 세션 하나를 같은 묶음(같은 폴더의 main끼리, 같은 main의 sub끼리)의 다른 세션과 자리를 맞바꾼다 (순서 값을 맞바꾼다).
    /// 화면에서 이웃한 세션을 UI가 고른다. params: [`ReorderParams`], result: [`ReorderResult`]
    pub const SESSION_REORDER: &str = "session.reorder";
    /// 세션 트리의 폴더 차례. 인자 없음, result: [`FolderOrder`]
    pub const FOLDER_ORDER: &str = "folder.order";
    /// 에이전트 CLI 자기 기록에 있는 세션 목록 (이어받기 고르는 곳): Claude Code `~/.claude/projects/` 기록을 읽기만 한다.
    /// 되도록 다 보이지만 빠질 수 있다 (늘 되는 길은 id·이름으로 `session.adopt`). params: [`AgentSessionListParams`],
    /// result: [`AgentSessionListResult`]
    pub const AGENT_SESSION_LIST: &str = "agent_session.list";
    /// porchr 밖에서 만든 에이전트 세션을 새 porchr 세션(main)으로 이어받는다. 한 에이전트 세션은 porchr 세션 하나에만
    /// (휴지통의 세션은 세지 않는다), 다른 곳에서 열려 있으면 이어받지 않고 알린다 (`fork`로 다시 부르면 fork한다). 이어받으면 코어가
    /// 바로 띄워 앞 대화를 받아 `prior_conversation`으로 남긴다 (모델 호출 없음). params: [`AdoptParams`], result: [`AdoptResult`]
    pub const SESSION_ADOPT: &str = "session.adopt";
    /// porchr 세션을 fork한다: 같은 폴더에 새 porchr 세션(main)을 만들고, 그 에이전트 대화를 이어받은 새 대화로 간다 (앞 세션은
    /// 그대로). 앞 세션이 턴 도중이면 `SESSION_BUSY`. 새 세션은 다음 질문 때 fork로 뜬다. params: [`SessionRef`], result: [`ForkResult`]
    pub const SESSION_FORK: &str = "session.fork";
    /// 폴더 둘의 자리를 맞바꾼다. params: [`FolderReorderParams`], result: [`FolderOrder`]
    pub const FOLDER_REORDER: &str = "folder.reorder";
    /// 흐름 목록. 인자 없음, result: [`FlowListResult`]
    pub const FLOW_LIST: &str = "flow.list";
    /// 흐름 하나 (흐름 id나 그 단계 세션으로)와 흐름 틀·사용자의 문. params: [`FlowGetParams`], result: [`FlowGetResult`]
    pub const FLOW_GET: &str = "flow.get";
    /// 단계를 넘긴다: 보고를 흐름 폴더에 쓰고, 에이전트가 넘기면 사용자에게 묻는다(문이 켜져 있으면), 사용자가
    /// 넘기면 묻지 않는다. 승인하면 그 단계의 턴이 끝난 뒤 같은 폴더에 다음 main을 만들고 첫 글로 보고를 넣는다.
    /// params: [`FlowHandoffParams`], result: [`FlowHandoffResult`]
    pub const FLOW_HANDOFF: &str = "flow.handoff";
    /// 넘기기의 답을 기다린다 (`flow_handoff` 도구가 짧게 나눠 부른다). params: [`FlowWaitParams`], result: [`FlowHandoffResult`]
    pub const FLOW_WAIT: &str = "flow.wait";
    /// 사용자가 흐름을 끝낸다 (흐름 보기의 끝 표시), `reopen`이면 다시 연다. 답을 기다리거나 승인한 넘기기가 있으면
    /// `HANDOFF_NOT_ALLOWED`. params: [`FlowEndParams`], result: [`FlowInfo`](crate::FlowInfo)
    pub const FLOW_END: &str = "flow.end";
    pub const EVENTS_SUBSCRIBE: &str = "events.subscribe";
    pub const EVENTS_UNSUBSCRIBE: &str = "events.unsubscribe";
    /// 맥락 보드를 읽는다. params: [`BoardGetParams`](crate::rpc::BoardGetParams) ([`SessionRef`](crate::rpc::SessionRef)에
    /// 칸을 더한 것), result: [`BoardResult`](crate::rpc::BoardResult)
    pub const BOARD_GET: &str = "board.get";
    /// 다른 세션(`/clear` 앞 세션)의 보드 항목을 이 세션에 복사한다. params: [`BoardCopyParams`](crate::rpc::BoardCopyParams),
    /// result: [`BoardCopyResult`](crate::rpc::BoardCopyResult)
    pub const BOARD_COPY: &str = "board.copy";
    /// 항목을 더한다. params: [`BoardAddParams`](crate::rpc::BoardAddParams), result: [`BoardItemResult`](crate::rpc::BoardItemResult)
    pub const BOARD_ADD: &str = "board.add";
    /// 항목을 고친다. params: [`BoardUpdateParams`](crate::rpc::BoardUpdateParams), result: [`BoardItemResult`](crate::rpc::BoardItemResult)
    pub const BOARD_UPDATE: &str = "board.update";
    /// 항목을 지운다. params: [`BoardRemoveParams`](crate::rpc::BoardRemoveParams), result: [`BoardItemResult`](crate::rpc::BoardItemResult) (지운 항목)
    pub const BOARD_REMOVE: &str = "board.remove";
    /// 이 세션에 칸을 더한다. params: [`BoardSectionAddParams`](crate::rpc::BoardSectionAddParams), result: [`BoardSectionResult`](crate::rpc::BoardSectionResult)
    pub const BOARD_SECTION_ADD: &str = "board.section_add";
    /// 이 세션의 칸 이름·설명을 바꾼다 (세션 칸만). params: [`BoardSectionUpdateParams`](crate::rpc::BoardSectionUpdateParams), result: [`BoardSectionResult`](crate::rpc::BoardSectionResult)
    pub const BOARD_SECTION_UPDATE: &str = "board.section_update";
    /// 이 세션의 칸을 지운다 (세션 칸만, 항목은 메모로 옮긴다). params: [`BoardSectionRemoveParams`](crate::rpc::BoardSectionRemoveParams), result: [`BoardSectionResult`](crate::rpc::BoardSectionResult)
    pub const BOARD_SECTION_REMOVE: &str = "board.section_remove";
    /// 세션을 넘어 찾는다. params: [`SearchParams`](crate::rpc::SearchParams), result: [`SearchResult`](crate::rpc::SearchResult)
    pub const SEARCH_QUERY: &str = "search.query";
    /// 사용자가 보낸 글 (입력창에서 앞·뒤 보낸 글 불러오기, 보낸 글 찾기 창). 기준 세션의 글이 먼저 온다.
    /// params: [`PromptHistoryParams`](crate::rpc::PromptHistoryParams), result: [`PromptHistoryResult`](crate::rpc::PromptHistoryResult)
    pub const PROMPT_HISTORY_LIST: &str = "prompt_history.list";
    /// 에이전트마다 가장 최근의 구독 사용률: 코어가 모든 세션의 `rate_limit` 이벤트에서 모은다 (코어가 다시 떠도 남는다).
    /// 에이전트가 아직 한 번도 알리지 않았으면 그 에이전트는 없다. 부르면 코어가 떠 있는 에이전트 CLI에 새 값을 묻는다 (간격 안에는
    /// 묻지 않는다): 기본은 지금 값을 바로 돌려주고 새 값은 `usage.changed`로, `wait`면 물은 답을 몇 초까지 기다린 뒤 돌려준다.
    /// params: [`UsageGetParams`] (없어도 된다), result: [`UsageResult`]
    pub const USAGE_GET: &str = "usage.get";
    /// 에이전트 CLI의 상태 (찾음·판·로그인): 코어가 뜰 때 뒤에서 확인한다. 확인이 끝나기 전에는 지난번 로그인 값(없으면 모름)이고, 바뀌면
    /// `agents.changed`로 알린다. 인자 없음, result: [`AgentsResult`]
    pub const AGENTS_GET: &str = "agents.get";
    /// 한 에이전트의 로그인을 다시 본다 (모델 창을 열었는데 로그인 안 됨, `porchr login`이 끝난 뒤). 로그인했으면 세션 없이 모델 목록을 받아
    /// 둔다 (목록은 기다리지 않는다: 바뀌면 `agents.changed`). 확인을 하지 않는 에이전트면 지금 값을 그대로.
    /// params: [`AgentCheckParams`], result: [`AgentStatus`] (다시 본 로그인)
    pub const AGENTS_CHECK: &str = "agents.check";
    /// 처음 실행 창의 답과 새 세션에 넘길 권한 모드. 인자 없음, 결과 `SetupResult`
    pub const SETUP_GET: &str = "setup.get";
    /// 처음 실행 창의 답을 남긴다. 인자 `SetupSetParams`, 결과 `SetupResult`
    pub const SETUP_SET: &str = "setup.set";
    /// 처음 실행 창의 조작 플러그인 답을 남긴다. 인자 `SetupKeymapParams`, 결과 `SetupResult`. 받을 수 없는 이름이면 `BAD_SETUP_KEYMAP`
    pub const SETUP_KEYMAP_SET: &str = "setup.keymap.set";
}

pub mod notify {
    /// 구독한 세션의 이벤트. params: [`crate::Event`]
    pub const EVENT: &str = "event";
    /// 세션이 생기거나 상태가 바뀜. params: [`crate::SessionInfo`]
    pub const SESSIONS_CHANGED: &str = "sessions.changed";
    /// 세션이 지워졌다. params: [`SessionRemoved`](crate::rpc::SessionRemoved)
    pub const SESSIONS_REMOVED: &str = "sessions.removed";
    /// 지우는 중인 세션을 지우지 못했다 (porchr#25): 코어는 지우는 중 표시를 풀고(`sessions.changed`가 먼저 간다) 세션을 목록에 둔다.
    /// 지우는 중 표시가 풀린 세션은 모두 이 알림을 받는다: 지우는 중인 세션의 끝 알림은 `sessions.removed`나 이것 하나다. 같이 지우다 sub
    /// 하나를 못 지워 멈추면 그 sub, 아직 지우지 않은 남은 sub(만든 차례), main 차례로. 모든 연결에.
    /// params: [`SessionDeleteFailed`](crate::rpc::SessionDeleteFailed)
    pub const SESSIONS_DELETE_FAILED: &str = "sessions.delete_failed";
    /// 맥락 보드가 바뀌었다 (RPC로, 또는 누가 `board.md`를 직접 고쳐서). 모든 연결에 보낸다.
    /// params: [`BoardChanged`](crate::rpc::BoardChanged)
    pub const BOARD_CHANGED: &str = "board.changed";
    /// 폴더 차례가 바뀌었다 (`folder.reorder`). 모든 연결에. params: [`FolderOrder`](crate::rpc::FolderOrder)
    pub const FOLDERS_CHANGED: &str = "folders.changed";
    /// 처음 실행 창의 답이 바뀌었다 (모든 연결에, 인자 `SetupResult`). 다른 UI에 떠 있던 창을 닫는다
    pub const SETUP_CHANGED: &str = "setup.changed";
    /// 흐름이 생기거나 바뀌었다 (단계, 넘기기 상태). 모든 연결에. params: [`crate::FlowInfo`]
    pub const FLOWS_CHANGED: &str = "flows.changed";
    /// 흐름이 없어졌다 (첫 단계의 넘기기를 거절했다). params: [`FlowRemoved`](crate::rpc::FlowRemoved)
    pub const FLOWS_REMOVED: &str = "flows.removed";
    /// 한 에이전트의 가장 최근 구독 사용률이 바뀌었다 (어느 세션이든 값이 다른 `rate_limit` 이벤트). 모든 연결에.
    /// params: [`AgentUsage`](crate::rpc::AgentUsage)
    pub const USAGE_CHANGED: &str = "usage.changed";
    /// 한 에이전트 CLI의 상태(찾음·판·로그인)가 바뀌었다. 모든 연결에. params: [`AgentStatus`](crate::rpc::AgentStatus)
    pub const AGENTS_CHANGED: &str = "agents.changed";
    /// 도는 턴의 응답 길이 (porchr#8, porchr-ui 진행 줄의 `↓ 1.2k tokens`). 그 세션을 `events.subscribe`한 연결에만 보낸다.
    /// 이벤트가 아니다: seq가 없고 기록(`events.jsonl`)에 남지 않는다 (원본 `raw.jsonl`에는 흘려 받은 줄이 다 남는다).
    /// 조각마다 오지 않고 묶어서 온다 (0.5초에 한 번까지, 그리고 블록·메시지가 끝날 때). 턴 동안 늘어나기만 하고 다음 턴은 0부터 다시 센다.
    /// 구독하면 지난 이벤트를 다 보낸 뒤, 턴이 도는 중이고 값이 있으면 그 값을 한 번 보낸다 (긴 도구 실행 중에 붙어도 숫자가 보이게).
    /// 턴 끝에 0을 따로 보내지 않는다. 받는 쪽은 턴 동안 온 값만 쓴다: 이벤트와 차례가 섞일 수 있어 턴이 끝난 뒤에 온 값은 버린다.
    /// 에이전트가 조각을 흘려 보내지 않으면 오지 않는다. params: [`TurnProgress`](crate::rpc::TurnProgress)
    pub const TURN_PROGRESS: &str = "session.turn_progress";
}

pub mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    pub const SESSION_NOT_FOUND: i64 = 1001;
    pub const SESSION_BUSY: i64 = 1002;
    pub const SESSION_AMBIGUOUS: i64 = 1003;
    pub const BAD_CWD: i64 = 1004;
    pub const UNSUPPORTED_AGENT: i64 = 1005;
    pub const PERMISSION_NOT_FOUND: i64 = 1006;
    pub const NOT_IN_TURN: i64 = 1007;
    pub const BAD_PERMISSION_MODE: i64 = 1008;
    pub const NO_PROCESS: i64 = 1009;
    pub const ELICITATION_NOT_FOUND: i64 = 1010;
    /// 세션 폴더를 휴지통으로 옮기지 못했다 (세션은 목록에 남는다)
    pub const TRASH_FAILED: i64 = 1011;
    /// 보드에 그 id의 항목이 없다
    pub const BOARD_ITEM_NOT_FOUND: i64 = 1012;
    /// 맥락 보드에 그 칸이 없다
    pub const BOARD_SECTION_NOT_FOUND: i64 = 1013;
    /// 처음 실행 창에 없는 답 (manual·auto·bypass만)
    pub const BAD_SETUP_CHOICE: i64 = 1014;
    /// 설정 파일을 읽지 못했다
    pub const BAD_CONFIG: i64 = 1015;
    /// sub 세션의 부모로 쓸 수 없다: 없는 세션 · 부모가 sub다(깊이 한 단계) · 폴더가 부모 폴더 밖이다
    pub const BAD_PARENT: i64 = 1016;
    /// 받는 세션이 다른 세션의 글을 받지 않는다 (설정 `[orchestration] inbound = "refuse"`)
    pub const INBOUND_REFUSED: i64 = 1017;
    /// 보낸 세션이 짧은 사이에 글을 너무 많이 보냈다 (고리 막기)
    pub const RATE_LIMITED: i64 = 1018;
    /// 아직 전하지 않은 같은 글이 받는 세션의 우편함에 있다 (같은 글 되풀이)
    pub const DUPLICATE_MESSAGE: i64 = 1019;
    /// 받는 세션의 우편함이 찼다
    pub const INBOX_FULL: i64 = 1020;
    /// main 하나에 같이 도는 sub가 상한만큼 있다 (설정 `[orchestration] max_running_subs`)
    pub const SUB_LIMIT: i64 = 1021;
    /// 넘길 수 없다: sub, 이미 넘긴 단계, 넘기기가 이미 걸려 있다, 빈 보고
    pub const HANDOFF_NOT_ALLOWED: i64 = 1022;
    /// 그런 흐름이나 넘기기가 없다
    pub const FLOW_NOT_FOUND: i64 = 1023;
    /// 에이전트 CLI가 그 요청을 거절했다 (권한 모드: 바꿀 수 있는 모드가 없다, `message`에 모드마다 거절 글, 정한 모드 하나면 CLI의 글 그대로)
    pub const AGENT_REFUSED: i64 = 1024;
    /// 에이전트 CLI가 제때 답하지 않았다 (제어 요청을 보냈는데 답이 오지 않았거나 프로세스가 끝났다)
    pub const AGENT_NO_ANSWER: i64 = 1025;
    /// 이 에이전트 어댑터는 그 요청을 하지 못한다
    pub const AGENT_UNSUPPORTED: i64 = 1026;
    /// 그런 에이전트 세션이 에이전트 기록에 없다 (`session.adopt`의 id·이름). 이름이 여럿에 맞으면 `SESSION_AMBIGUOUS`
    pub const AGENT_SESSION_NOT_FOUND: i64 = 1027;
    /// 이 porchr 세션의 에이전트 대화 기록이 없어 이어 가거나 fork하지 못한다 (Claude Code가 오래된 기록을 지웠다
    /// `cleanupPeriodDays` 등). 띄우기 전에 알린다. porchr 기록(대화·보드)은 그대로다
    pub const AGENT_SESSION_MISSING: i64 = 1028;
    /// 그 에이전트 세션을 다른 porchr 세션이 가지고 있다 (한 에이전트 세션은 porchr 세션 하나에만). 글에 그 세션 id
    pub const AGENT_SESSION_TAKEN: i64 = 1029;
    /// 그 에이전트 세션이 porchr 밖(터미널 등)에서 열려 있어 이어 가지 않는다 (같이 이으면 대화가 섞인다). 글에 어디서
    pub const AGENT_SESSION_OPEN: i64 = 1030;
    /// porchr의 에이전트가 떠 있는 동안 그 대화에 porchr 밖에서 턴을 더했는데, 그 에이전트가 백그라운드 작업을 돌리고 있어 다시 띄우지 않고
    /// 보내지 않았다 (다시 띄우면 바깥 턴까지 잇지만 그 작업이 끝난다). 작업이 끝난 뒤 다시 보내거나 닫고 보낸다
    pub const AGENT_SESSION_CHANGED: i64 = 1031;
    /// 처음 실행 창의 조작 플러그인 답으로 받을 수 없는 이름 (빈 이름, 제어 문자·앞뒤 공백, 너무 긴 이름: [`crate::valid_keymap_name`])
    pub const BAD_SETUP_KEYMAP: i64 = 1032;
    /// 지우는 중인 세션이다 (`SessionInfo.deleting`, porchr#25): 질문·보내기·이어받기·fork·권한 모드 바꾸기·sub 띄우기·다시 지우기를 받지 않는다.
    /// 다 지우면 그 세션은 없다 (`SESSION_NOT_FOUND`), 못 지우면 표시가 풀리고 다시 받는다
    pub const SESSION_DELETING: i64 = 1033;
    /// spec 값을 받을 수 없다 (`session.spec.set`·`session.create`: 빈 값, 그 에이전트가 모르는 effort, 바꿀 칸이 없다)
    pub const BAD_SPEC: i64 = 1034;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// 결과가 없는 성공은 null 대신 `{}`로 보낸다 (null이면 result가 없는 것과 구별이 안 된다)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// porchr CLI가 `core.hello`에 대는 이름. 코어는 이 이름의 연결이 세션을 구독할 때는 구독 사용률을 새로 고치지 않는다 (`porchr prompt
/// --wait`·`porchr events`는 사용량을 보는 화면이 아니다. `porchr usage`는 `usage.get`으로 묻는다)
pub const CLI_CLIENT: &str = "porchr-cli";

/// `core.hello`. 클라이언트는 붙자마자 보내고, 프로토콜 버전이 다르면 사용자에게 알린다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HelloParams {
    /// 예: "porchr-ui", [`CLI_CLIENT`]
    pub client: String,
    pub version: String,
    /// 클라이언트가 아는 프로토콜 버전
    pub protocol: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HelloResult {
    pub core_version: String,
    pub protocol: u32,
    /// 이 코어가 띄울 수 있는 에이전트
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateParams {
    pub agent: String,
    /// 절대 경로
    pub cwd: String,
    /// 없으면 porchr 설정의 기본값, 그것도 없으면 CLI 자기 설정을 따른다.
    /// sub는 부모의 권한 모드를 이어받는다: 주려면 부모와 같은 값이어야 한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// 이 세션을 부모로 sub를 만든다. 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다.
    /// 부모는 main이어야 하고, `cwd`는 부모의 폴더이거나 그 아래여야 한다 (아니면 `BAD_PARENT`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// agent spec의 모델 (`porchr new --model`). 없으면 sub는 부모의 것, 아니면 설정 파일의 기본값, 그것도 없으면 넘기지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// agent spec의 effort (`porchr new --effort`). 없으면 `model`과 같은 차례
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateResult {
    pub session_id: String,
}

/// 세션 id 하나만 받는 메서드용. 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionRef {
    pub session_id: String,
}

/// `session.cancel`: 지금 턴을 멈춘다. 옛 클라이언트의 `{sessionId}`(`SessionRef`)도 그대로 읽는다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CancelParams {
    pub session_id: String,
    /// 멈춘 턴의 사용자 글을 되돌려 받아도 된다 (멈춘 클라이언트의 입력창이 비었다). Claude Code 터미널이 멈춘 글을 입력창에 되돌리는 것과
    /// 같은 조건이 모두 맞으면 코어가 에이전트의 대화를 그 글 앞으로 되감고, 그 턴의 `turn_ended` 뒤에 `turn_rewound`를 낸다:
    /// 사용자가 `session.prompt`로 연 턴이다 (다른 세션이 보낸 글·자동 이어 가기로 연 턴은 아니다), 그 글 뒤 에이전트의 글·도구 호출이
    /// 없다 (생각만 있으면 없는 것으로 본다), 쌓인 글(우편함)이 없다. 에이전트가 되감지 못하면(그 요청을 모르는 판, 되감지 못했다는 답)
    /// 지금처럼 둔다: 에이전트가 그 글을 기억하는데 화면에서만 빼면 틀린 화면이 된다. 없으면 false (옛 클라이언트, CLI)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_rewind: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptParams {
    pub session_id: String,
    pub text: String,
    /// 질문에 붙인 그림 (붙인 차례). 없으면 글만 (옛 클라이언트). 코어는 그림마다 파일을 세션 폴더 `images/`에 두고, 기록에는 글
    /// `user_message_chunk` 뒤에 그림마다 `resource_link`(`uri` = 그 파일의 `file://` 주소, `name`, `mimeType`)인 `user_message_chunk`를
    /// 하나씩 남긴다 (그림 바이트는 이벤트에 넣지 않는다). 에이전트에는 글 뒤에 그림 블록으로 간다 (Claude: stream-json 사용자 글의 base64
    /// `image` 블록). 그림 하나라도 받을 수 없으면(형식·크기·base64) 질문 전체를 받지 않는다 (`INVALID_PARAMS`, 턴을 열지 않는다)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<PromptImage>,
}

/// 질문에 붙인 그림 하나 (`session.prompt`의 `images`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptImage {
    /// 그림 파일 바이트 그대로의 base64 (표준 알파벳, `=` 채움). 코어는 다시 인코딩하거나 줄이지 않는다
    pub data: String,
    /// [`PROMPT_IMAGE_TYPES`] 가운데 하나. 바이트의 형식(파일 머리)과 맞아야 한다
    pub mime_type: String,
    /// 글 안 자리 글의 이름 (글의 `[Image #1]`이면 `Image #1`). 기록의 `resource_link` `name`이 된다. 없으면 차례대로 `Image #1`, `Image #2` …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// 질문에 붙일 수 있는 그림 형식 (Claude가 받는 것과 같다)
pub const PROMPT_IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// 질문에 붙이는 그림 하나의 크기 한도 (base64를 푼 바이트). 넘으면 코어가 질문을 받지 않는다
pub const PROMPT_IMAGE_MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptResult {
    pub turn_id: u64,
}

/// `session.message.send`. 보낸 이: `fromSessionId`가 있으면 그 세션의 에이전트(porchr가 틀을 붙여 전한다), 없으면 이 연결의 사용자
/// (틀 없이 그대로, 받는 세션이 바쁘면 턴 뒤에)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageSendParams {
    /// 받는 세션 (앞 4글자 이상이 겹치지 않으면 줄여 써도 된다)
    pub session_id: String,
    pub text: String,
    /// 보낸 세션 (porchr MCP 서버가 준다. MCP를 붙이지 못하는 에이전트는 `porchr send --from`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session_id: Option<String>,
    /// porchr MCP 서버가 준다: 그 서버를 띄운 에이전트 프로세스의 실행 id. 코어는 보낸 세션을 그 프로세스가 지금 붙은 세션으로 본다
    /// (`/clear`로 넘어갔을 때)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// 보낸 글이 어떻게 됐나
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    /// 받는 세션이 쉬고 있어서 그 글로 턴을 시작했다
    Delivered,
    /// 받는 세션이 턴 중이라 우편함에서 기다린다 (그 턴이 끝나면 전한다)
    Queued,
    /// 받는 세션이 우회(bypass) 모드라 사용자의 허락을 기다린다 (받는 세션의 권한 요청)
    Held,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// `session.message.send`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageSendResult {
    /// 받는 세션 (전체 id)
    pub session_id: String,
    pub message_id: String,
    pub status: MessageStatus,
    /// `queued`일 때: 앞에서 기다리는 글 수
    #[serde(default)]
    pub ahead: u32,
}

/// `session.spawn`: `parentSessionId` 아래 sub를 만들고 `text`를 첫 글로 보낸다. 폴더는 부모 폴더이거나 그 아래(상대 경로는 부모 폴더에서),
/// 권한 모드는 부모 것 그대로. 부모가 sub면 `BAD_PARENT`, 같이 도는 sub가 상한이면 `SUB_LIMIT`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpawnParams {
    pub parent_session_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// porchr MCP 서버가 준다 ([`MessageSendParams::launch_id`]와 같다: 부모를 그 프로세스가 지금 붙은 세션으로 본다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `session.spawn`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpawnResult {
    /// 만든 sub
    pub session: crate::SessionInfo,
    /// 첫 글
    pub message: MessageSendResult,
}

/// 턴이 끝난 까닭 (porchr가 나눈 것)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// 보통 (`end_turn`, `max_tokens` 등 오류가 아닌 끝)
    #[default]
    Normal,
    /// 사용량 한도로 끝났다 (에이전트 CLI가 알렸다)
    UsageLimit,
    /// 멈췄다 (`cancelled`: 사용자가 멈췄거나 porchr가 멈췄다)
    Cancelled,
    /// 오류로 끝났다 (프로세스가 끝났다, 코어가 다시 떴다 등)
    Error,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

impl TurnEnd {
    /// 턴 끝 이벤트에서
    pub fn of(t: &crate::TurnEnded) -> Self {
        if t.usage_limit {
            Self::UsageLimit
        } else if t.stop_reason == "cancelled" {
            Self::Cancelled
        } else if t.is_error {
            Self::Error
        } else {
            Self::Normal
        }
    }
}

/// 끝난 턴 하나의 결과
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnResult {
    /// 그 턴이 시작된 seq
    pub turn_start_seq: u64,
    /// 그 턴의 `turn_ended` seq
    pub seq: u64,
    pub stop_reason: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
    /// 끝난 까닭을 porchr가 나눈 것 (`stopReason`·`isError`와 사용량 한도에서)
    #[serde(default)]
    pub end: TurnEnd,
    /// 에이전트가 그 턴에 낸 마지막 글 그대로 (서브에이전트 안쪽 글은 빼고). 글 없이 끝났으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// `session.result`의 결과 (`session.wait`의 세션마다)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionResult {
    pub session_id: String,
    pub state: crate::SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// 마지막으로 끝난 턴 (아직 끝난 턴이 없으면 없다). 지금 턴이 도는 중이면 그 앞 턴이다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<TurnResult>,
    /// `session.wait`만: 기다리는 동안(`sinceMs` 뒤) 끝난 턴과, 기다리는 세션의 우편함에 아직 있는 이 세션의 끝 보고의 턴. 끝난 차례대로.
    /// 비었으면 기다리는 동안 끝난 턴이 없다 (`lastTurn`이 그 앞 턴)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<TurnResult>,
    /// 우편함에서 전하기를 기다리는 글 수
    #[serde(default)]
    pub queued_messages: u32,
    /// 사용자의 답을 기다리는 수 (권한 요청 + 질문 + 잡아 둔 글)
    #[serde(default)]
    pub waiting: u32,
}

impl SessionResult {
    /// 기다리기가 끝난 세션인가: 턴 밖이고 우편함에 전할 글도 없다
    pub fn settled(&self) -> bool {
        !self.state.in_turn() && self.queued_messages == 0
    }
}

/// `session.wait`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaitParams {
    /// 기다릴 세션들 (앞 4글자 이상)
    pub session_ids: Vec<String>,
    /// 이만큼까지 기다린다 (밀리초). 없으면 기다리지 않고 지금 결과
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// 하나만 끝나도 돌아온다 (없으면 모두 끝날 때까지)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any: bool,
    /// 기다리는 세션 (porchr MCP 서버가 준다). 돌려준 sub의 끝 보고가 이 세션의 우편함에서 아직 기다리면 뺀다 (두 번 받지 않게).
    /// 빼는 것은 기다린 것이 끝났거나(`done`) `consume`일 때, 그리고 기다리는 세션이 기다리기를 시작한 그 턴 안일 때만이다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session_id: Option<String>,
    /// 이 결과를 에이전트에게 돌려준다 (나눠 묻는 기다리기의 마지막 조각): 끝나지 않았어도 끝난 세션의 보고를 뺀다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub consume: bool,
    /// 기다리기를 시작한 시각 (유닉스 밀리초, 나눠 물어도 처음 시각). 이 뒤에 끝난 턴을 결과의 `turns`에 모두 준다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `session.wait`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaitResult {
    /// 기다린 것이 끝났다 (`any`면 하나라도, 아니면 모두). false면 시간 제한
    pub done: bool,
    /// 준 차례대로
    pub results: Vec<SessionResult>,
}

/// 권한 요청에 답한다. `optionId`를 주면 그 답을, 아니면 `decision`을 쓴다.
/// 여러 클라이언트가 붙어 있으면 먼저 답한 쪽이 이긴다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRespondParams {
    pub session_id: String,
    /// 없으면 기다리는 요청이 하나일 때 그것에 답한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// 권한 요청의 `options` 중 하나
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    /// `optionId`가 없을 때: allow(한 번 허용) 또는 deny(한 번 거절)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    /// 거절할 때 에이전트에게 보여 줄 말
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 누가 답했나 (이벤트에 남는다). 없으면 "client"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRespondResult {
    pub request_id: String,
}

/// 에이전트의 질문에 답한다. 여러 클라이언트가 붙어 있으면 먼저 답한 쪽이 이긴다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationRespondParams {
    pub session_id: String,
    /// 없으면 기다리는 질문이 하나일 때 그것에 답한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// accept(답한다) 또는 decline(답하지 않는다). cancel은 코어만 쓴다
    pub action: ElicitationAction,
    /// accept일 때의 답: 속성 이름 → 값. 건너뛴 질문은 빼면 된다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<BTreeMap<String, ElicitationValue>>,
    /// 누가 답했나 (이벤트에 남는다). 없으면 "client"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationRespondResult {
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeParams {
    pub session_id: String,
    /// 이 seq 다음부터 받는다. 없으면 "지금부터" (지난 이벤트 없이)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeResult {
    /// 줄여 쓴 id를 풀어 준 전체 id
    pub session_id: String,
    /// 구독한 시점의 마지막 seq
    pub last_seq: u64,
}

/// `session.delete`. 옛 클라이언트의 `{sessionId}`(SessionRef)도 그대로 읽힌다 (`children`이 없으면 같이 지운다)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteParams {
    /// 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다
    pub session_id: String,
    /// main을 지울 때 그 sub를 어떻게 하나. 없으면 `with`. sub를 지울 때는 보지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<DeleteChildren>,
}

/// main을 지울 때 그 sub
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeleteChildren {
    /// 같이 지운다 (sub도 휴지통으로)
    #[default]
    With,
    /// main만 지운다: sub는 부모를 지워 main으로 올린다
    Orphan,
}

/// `session.delete`의 결과: 받았다 (porchr#25). 이 답이 올 때 세션(과 같이 지울 sub)은 지우는 중이고, 다 지운 것은 `sessions.removed`로 안다.
/// 옛 코어는 다 지운 뒤에 답했다 (그때는 `sessions.removed`가 답보다 먼저 온다)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResult {
    /// 줄여 쓴 id를 풀어 준 전체 id
    pub session_id: String,
    /// 세션 폴더를 옮길 곳 (되살리려면 코어를 끄고 세션 폴더로 되돌린다). 그사이 그 이름이 생기면 다른 이름으로 옮긴다: 옮긴 곳은
    /// `sessions.removed`의 `trashPath`
    pub trash_path: String,
    /// 같이 지울 sub (`children: with`): 모두 지우는 중이다
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_subs: Vec<DeleteResult>,
    /// main으로 올린 sub (`children: orphan`): 받을 때 바로 올린다 (main을 못 지워도 그대로)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promoted_subs: Vec<String>,
}

/// `session.rename`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenameParams {
    /// 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다
    pub session_id: String,
    /// 새 이름. 줄마다 앞뒤 공백을 떼고 공백 하나로 잇는다 (줄바꿈은 공백, 남은 제어 문자도 공백). 120글자를 넘으면 자르고 `…`를 붙인다.
    /// 없거나 비었으면 사용자가 바꾼 이름을 지우고 자동 이름으로 되돌린다. 보이는 이름이 그대로면 아무것도 바꾸지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// `session.file_suggestions`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileSuggestionsParams {
    /// 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다
    pub session_id: String,
    /// `@` 뒤의 글 그대로 (`@`는 빼고). 비어도 된다
    pub query: String,
}

/// `session.file_suggestions`의 결과
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileSuggestionsResult {
    /// 맞는 차례 그대로 (CLI가 준 차례, Claude Code는 15개까지). 없으면 빈 목록
    pub suggestions: Vec<FileSuggestion>,
    /// 후보를 낸 곳
    pub source: FileSuggestionSource,
    /// 후보 경로의 기준 폴더 (절대 경로). CLI 후보면 CLI가 답에 실은 그 프로세스의 지금 폴더다: Claude Code는 세션을 띄운 폴더가 아니라
    /// 에이전트 셸이 작업 폴더 안에서 마지막으로 `cd`한 폴더를 쓴다 (사용자 글의 `@경로`도 그 폴더로 붙인다). 코어가 폴더에서 찾았으면 세션
    /// 폴더. CLI가 싣지 않았으면 없다. 받는 쪽은 세션 폴더와 다를 때 그 폴더를 보일 수 있다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// 파일 후보 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileSuggestion {
    /// 입력창에 `@` 뒤로 넣을 경로: CLI가 준 그대로 (Claude Code: 결과의 `cwd` 기준 상대 경로, 사용자 스킬 파일은 절대 경로). 폴더면 `/`로 끝난다
    pub path: String,
}

/// 파일 후보를 낸 곳
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileSuggestionSource {
    /// 에이전트 CLI의 후보 (그 CLI 터미널의 `@` 후보와 같다)
    #[default]
    Agent,
    /// 코어가 세션 폴더에서 찾았다: 프로세스가 없거나 CLI의 답이 비었다 (`.gitignore`를 따르고 숨은 것은 뺀다)
    Folder,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// `session.permission_mode.set`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionModeSetParams {
    /// 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다
    pub session_id: String,
    /// 바꿀 모드 (그 CLI의 이름, Claude Code `default` `acceptEdits` `plan` `bypassPermissions` `auto` `dontAsk`). 없으면 다음 모드
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// `session.permission_mode.set`의 결과
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionModeSetResult {
    /// 바뀐 모드 (CLI가 답한 이름)
    pub mode: String,
    /// 다음 모드를 찾다가 CLI가 거절해 건너뛴 모드 (차례대로)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedMode>,
}

/// `session.spec.set`
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpecSetParams {
    /// 앞 4글자 이상이 겹치지 않으면 줄여 써도 된다
    pub session_id: String,
    /// 바꿀 모델 (그 CLI가 받는 이름: 모델 목록 `available_models`의 `value`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 바꿀 effort (그 모델의 `effortLevels` 가운데 하나)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 바꿀 권한 모드 (`session.permission_mode.set`의 `mode`와 같다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
}

/// `session.spec.set`의 결과
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpecSetResult {
    /// 바꾼 뒤 세션의 spec (바로 보냈으면 맞댄 뒤: `modelDiffers`·`effortDiffers`)
    pub spec: crate::AgentSpec,
    /// 모델·effort가 언제 에이전트에 가나 (모델·effort를 바꾸지 않았으면 없다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::SpecDelivery>,
    /// 바로 보냈으면 에이전트가 알린 값 (Claude `get_settings`의 `applied.model`·`applied.effort`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<crate::SpecValues>,
    /// 권한 모드를 바꿨으면 그 결과 (`session.permission_mode.set`과 같다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionModeSetResult>,
}

/// CLI가 거절한 모드 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkippedMode {
    pub mode: String,
    /// CLI의 거절 글 그대로
    pub error: String,
}

/// `session.reorder`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReorderParams {
    /// 옮길 세션 (줄여 써도 된다)
    pub session_id: String,
    /// 자리를 맞바꿀 세션: 같은 묶음이어야 한다 (아니면 `INVALID_PARAMS`)
    pub with: String,
}

/// `session.reorder`의 결과: 맞바꾼 두 세션의 새 순서 값. 값이 바뀐 세션마다 `sessions.changed`도 간다 (같은 값이 있으면 묶음의 다른
/// 세션 값도 올린다)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReorderResult {
    pub session_id: String,
    pub order: u64,
    pub with: String,
    pub with_order: u64,
}

/// `folder.reorder`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderReorderParams {
    /// 옮길 폴더 (main 세션의 `cwd` 그대로)
    pub cwd: String,
    /// 자리를 맞바꿀 폴더 (main 세션이 있는 폴더여야 한다)
    pub with: String,
}

/// 세션 트리의 폴더 차례 (`folder.order`의 결과, `folders.changed` 알림). 여기 있는 폴더가 이 차례로 위에, 없는 폴더는 그 뒤에 이름순.
/// 사용자가 폴더를 옮긴 적이 없으면 비었다 (모두 이름순)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderOrder {
    pub folders: Vec<String>,
}

/// `agent_session.list`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionListParams {
    /// 에이전트 이름 (`claude`)
    pub agent: String,
    /// 있으면 그 폴더나 그 아래에서 시작한 세션만 (절대 경로). 없으면 모두
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// `agent_session.list`의 결과
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionListResult {
    /// 고친 때가 늦은 것부터
    pub sessions: Vec<AgentSessionEntry>,
    /// 읽지 못해 건너뛴 기록 수 (형식이 바뀌었거나 쓰는 중이다)
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: u32,
    /// 기록 폴더를 읽지 못했다 (없거나 형식을 모른다): 목록은 비고, id와 시작 폴더로만 이어받는다 (`session.adopt`의 `cwd`). 까닭 글
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<String>,
}

/// 에이전트 기록의 세션 하나 (`agent_session.list`). 값은 그 CLI 기록에서 읽은 그대로
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionEntry {
    /// 에이전트 세션 id (Claude session id)
    pub agent_session_id: String,
    /// 그 세션을 시작한 폴더 (이어받으면 이 폴더의 porchr 세션)
    pub cwd: String,
    /// 그 CLI가 보이는 이름 (Claude: `/rename` 이름, 없으면 자동 제목). 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 첫 사용자 글 (CLI가 넣은 글·로컬 명령은 빼고, 앞부분만)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt: Option<String>,
    /// 기록에 적힌 git 브랜치
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    /// 만든 때 (유닉스 밀리초). 모르면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_ts: Option<u64>,
    /// 마지막으로 고친 때 (유닉스 밀리초)
    pub modified_ts: u64,
    /// 이미 이 에이전트 세션을 가진 porchr 세션 (휴지통의 세션은 세지 않는다). 있으면 이어받지 않고 그 세션으로 간다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub porchr_session_id: Option<String>,
    /// porchr 밖에서 열려 있다 (그 CLI의 도는 프로세스)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<AgentSessionOpen>,
}

/// 에이전트 세션을 열고 있는 porchr 밖의 프로세스 (그 CLI가 적은 그대로. Claude: `~/.claude/sessions/<pid>.json`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionOpen {
    pub pid: u32,
    /// 그 CLI가 적은 종류 그대로 (Claude `kind`: 대화형 터미널 등)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 그 CLI가 적은 띄운 곳 그대로 (Claude `entrypoint`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    /// 그 프로세스의 폴더
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// `session.adopt`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdoptParams {
    /// 에이전트 이름 (`claude`)
    pub agent: String,
    /// 에이전트 세션 id, 또는 그 CLI가 그 이름으로 여는 이름 (Claude Code `claude --resume <이름>`과 같게). 여럿에 맞으면 `SESSION_AMBIGUOUS`
    pub agent_session: String,
    /// 이어 가지 않고 fork한다: 원래 세션은 그대로 두고 그 대화를 이어받은 새 대화로 (다른 곳에서 열려 있을 때 고르는 것)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork: bool,
    /// 없으면 새 세션처럼 정한다 (설정 파일 → 처음 실행 답)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// 에이전트 기록을 읽지 못해 그 세션의 시작 폴더를 모를 때 쓸 폴더 (절대 경로). `agentSession`이 그 CLI의 id일 때만 쓴다 (이름은 기록을
    /// 읽어야 맞댄다). 기록에서 찾으면 쓰지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// 이어받은 세션의 모델 (`session.create`의 `model`과 같다: 세션에서 고른 값, 출처 `session`, 이어 띄울 때 넘긴다). 없으면 새 세션처럼
    /// 설정 파일 → 없음 (넘기지 않으면 그 CLI는 그 대화가 마지막으로 쓴 모델로 잇는다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 이어받은 세션의 effort (`session.create`의 `effort`와 같다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// `session.adopt`의 결과
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdoptResult {
    pub status: AdoptStatus,
    /// `adopted`·`forked`: 새 porchr 세션. `taken`: 그 에이전트 세션을 이미 가진 porchr 세션
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 찾은 에이전트 세션 id (이름으로 줬으면 그 id)
    pub agent_session_id: String,
    /// `open_elsewhere`: 열고 있는 프로세스
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<AgentSessionOpen>,
}

/// `session.adopt`가 한 일
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdoptStatus {
    /// 이어받았다
    Adopted,
    /// fork해서 이어받았다 (`fork`)
    Forked,
    /// 다른 porchr 세션이 이미 가지고 있다: 아무것도 만들지 않았다 (`sessionId`로 간다)
    Taken,
    /// porchr 밖에서 열려 있다: 아무것도 만들지 않았다. 그 프로세스를 닫고 다시 부르거나, `fork`로 다시 부른다
    OpenElsewhere,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `session.fork`의 결과
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForkResult {
    /// 새 porchr 세션
    pub session_id: String,
    /// fork한 앞 세션
    pub forked_from: String,
}

/// `usage.get`의 인자. 옛 클라이언트의 `{}`도 된다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsageGetParams {
    /// 떠 있는 에이전트 CLI에 물은 답을 기다렸다가 돌려준다 (CLI `porchr usage`: 한 번 찍고 끝나서). 묻지 않으면(간격 안, 떠 있는 CLI가 없다)
    /// 바로 돌려준다. 기본은 기다리지 않는다 (UI는 `usage.changed`를 받는다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait: bool,
}

/// `usage.get`의 결과
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsageResult {
    /// 에이전트마다 하나, 에이전트 이름순
    pub agents: Vec<AgentUsage>,
}

/// 한 에이전트의 가장 최근 구독 사용률 (`usage.get`, `usage.changed` 알림)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsage {
    /// 에이전트 이름 (`claude`)
    pub agent: String,
    pub rate_limit: crate::RateLimit,
    /// 그 값을 받은 때 (그 `rate_limit` 이벤트의 `ts`, 또는 코어가 물은 답을 받은 때, 밀리초). 코어가 다시 뜨면 그 값을 처음 받은 때
    /// (같은 값을 다시 받은 때는 남기지 않는다: `usage.json`은 값이 바뀔 때만 쓴다)
    pub ts: u64,
    /// 그 값을 알린 세션 (코어가 물었으면 답한 에이전트 프로세스의 세션)
    pub session_id: String,
    /// 그 값을 어디서 받았나. 옛 코어·옛 `usage.json`에는 없다: 그때는 모두 에이전트가 알린 이벤트였다
    #[serde(default)]
    pub source: UsageSource,
}

/// 구독 사용률을 받은 곳
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// 에이전트가 API 응답마다 알린 값 (`rate_limit` 이벤트. Claude: `rate_limit_event`, 응답 머리글의 계정 값이 바뀌었을 때만 온다)
    #[default]
    Event,
    /// 코어가 떠 있는 에이전트 CLI에 물은 값 (Claude: 제어 요청 `get_usage`, claude.ai 사용량 엔드포인트의 값). UI가 세션을 구독할 때·
    /// `usage.get` 때 묻는다. 답에 없는 칸(창마다 상태·추가 사용량)은 앞 값이다
    GetUsage,
}

/// `agents.get`의 결과
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentsResult {
    /// 코어가 띄울 수 있는 에이전트마다 하나, 에이전트 이름순
    pub agents: Vec<AgentStatus>,
}

/// `agents.check`의 인자
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentCheckParams {
    /// 에이전트 이름 (`claude`)
    pub agent: String,
}

/// 에이전트 CLI의 상태 (`agents.get`, `agents.check`, `agents.changed` 알림). 코어가 뜰 때 뒤에서 확인한다 (Claude: `claude --version`,
/// `claude auth status --json`, 목록이 없거나 판이 바뀌었을 때만 세션 없이 띄운 claude의 `initialize` 답). 세션의 CLI가 알린 것(모델 목록과 같이
/// 온 로그인, 띄우지 못함)으로도 바뀐다. 확인하지 않는 에이전트는 모두 모름
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    /// 에이전트 이름 (`claude`)
    pub agent: String,
    /// 띄우는 실행 파일, 코어가 쓰는 이름이나 경로 그대로 (Claude: `PORCHR_CLAUDE_BIN`이 없으면 `claude`, 코어의 PATH에서 찾는다)
    pub command: String,
    /// 그 실행 파일을 띄웠나. `false`면 찾지 못했거나 실행하지 못했다 (설치 안 됨, 코어의 PATH에 없음, 경로가 틀림, 실행 권한 없음). 없으면
    /// 아직 모른다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<bool>,
    /// CLI 판 (Claude: `2.1.335`). 없으면 모른다 (확인 전, 늦거나 모양이 다른 답)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// 로그인했나. `false`는 로그인하지 않은 계정일 때만이다 (Claude: Anthropic 계정, API 키·Bedrock·Vertex는 `false`가 아니다). 없으면
    /// 모른다 (확인한 적 없음). 코어가 다시 뜨면 확인이 끝날 때까지 지난번 값이다 (`loginChecked`가 false)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<bool>,
    /// `login`이 이 코어가 뜬 뒤 본 값인가 (Claude: `auth status`, 세션 없이 띄운 claude나 세션의 claude가 알린 `initialize` 답). false면
    /// `login`은 지난번 코어가 적어 둔 값이다: 그사이 다른 곳에서 로그인했을 수 있다 (UI는 이 값만으로 주의 알림을 띄우지 않는다)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login_checked: bool,
}

/// `sessions.removed` 알림
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionRemoved {
    pub session_id: String,
    /// 세션 폴더를 옮긴 곳 (지우기로 없어졌을 때, porchr#25). 옛 코어는 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trash_path: Option<String>,
}

/// `sessions.delete_failed` 알림 (porchr#25)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionDeleteFailed {
    pub session_id: String,
    /// 까닭의 오류 코드 ([`code`]: 휴지통으로 옮기지 못하면 `TRASH_FAILED`. 같이 지우던 sub를 못 지워 멈춘 main·남은 sub는 그 sub의 코드)
    pub code: i64,
    /// 까닭 (코어 설정 `lang`의 글)
    pub message: String,
}

/// `session.turn_progress` 알림 (porchr#8)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnProgress {
    pub session_id: String,
    /// 이번 턴의 응답 길이: Claude Code 터미널이 진행 줄에 세는 값과 같은 셈이고 글자 단위다 (4로 나누면 토큰).
    /// 셈 (Claude Code 2.1.327): 흘려 받은 글·도구 입력 조각은 글자 수(UTF-16 단위), 생각은 짐작 토큰(가려진 생각의 `estimated_tokens`, 없으면 생각 글 글자 수 ÷ 4) × 4.
    /// 짐작이 없던 생각 블록은 서명 길이 × 0.75를 더하고, 메시지 끝에 출력 토큰이 오면 그 메시지가 시작할 때 값 + 출력 토큰 × 4까지 올린다. 서브에이전트 안쪽은 세지 않는다.
    /// 알려진 차이: 턴 안에서 대화를 압축하면 Claude Code 터미널은 셈을 0으로 되돌리고 압축 요약 글자도 센다. porchr는 압축의 흘림 줄을 받지 못해 따르지 않는다
    pub turn_chars: u64,
}

/// `flows.removed` 알림
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowRemoved {
    pub flow_id: String,
}

/// `flow.list`의 결과 (만든 차례)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowListResult {
    pub flows: Vec<crate::FlowInfo>,
}

/// `flow.get`: 흐름 id나 그 단계 세션 (둘 다 없으면 흐름 틀과 문만)
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowGetParams {
    /// 흐름 id (앞 4글자 이상이 겹치지 않으면 줄여 써도 된다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
    /// 단계 세션 (앞 4글자 이상)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// porchr MCP 서버가 준다 ([`MessageSendParams::launch_id`]와 같다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `flow.get`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowGetResult {
    /// 찾은 흐름. 세션으로 물었는데 그 세션이 흐름에 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<crate::FlowInfo>,
    /// 흐름 틀 (설정 `[flow] steps`). 정하지 않았으면 비었다: 다음 단계 이름은 넘길 때 준 이름, 없으면 "Step N"
    pub template: Vec<crate::FlowTemplateStep>,
    /// 사용자의 문 (설정 `[flow] gate`, 기본 켬): 에이전트가 넘기면 사용자에게 묻는다
    pub gate: bool,
    /// 문을 껐을 때 묻지 않고 넘기는 흐름의 단계 수 상한 (설정 `[flow] max_steps_without_allow`, 없으면 `[flow] steps`의 단계 수, 그것도
    /// 없으면 10, `"unlimited"`면 상한 없음): 이 단계에 닿은 흐름에서는 에이전트가 넘기지 못한다 (사용자는 넘긴다). 없으면 옛 코어
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps_without_allow: Option<crate::StepLimit>,
    /// 옛 이름 (`maxStepsWithoutAllow`를 본다): 같은 상한의 수, 상한이 없으면 0
    #[serde(default)]
    pub max_steps: u32,
}

/// `flow.end`: 흐름 id나 그 단계 세션
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowEndParams {
    /// 흐름 id (앞 4글자 이상이 겹치지 않으면 줄여 써도 된다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
    /// 단계 세션 (앞 4글자 이상)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 끝낸 흐름을 다시 연다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reopen: bool,
}

/// `flow.handoff`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowHandoffParams {
    /// 넘기는 단계 main 세션 (앞 4글자 이상)
    pub session_id: String,
    /// 보고 (Markdown). 그대로 보고 파일이 되고 다음 main의 첫 글에 들어간다
    pub report: String,
    /// 다음 단계 이름. 없으면 흐름 틀(설정 `[flow] steps`)에서 이 단계 다음, 틀이 없거나 끝났으면 "Step N"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
    /// 이 세션이 아직 흐름에 없을 때 이 단계(1단계)의 이름. 없으면 흐름 틀의 첫 단계, 틀이 없으면 "단계 1"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// 에이전트가 넘긴다 (사용자의 문을 거친다). porchr MCP 서버가 부르면(`launchId`) 늘 에이전트다. MCP를 붙이지 못하는 에이전트는
    /// `porchr handoff --agent`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
    /// porchr MCP 서버가 준다 ([`MessageSendParams::launch_id`]와 같다: 세션을 그 프로세스가 지금 붙은 세션으로 본다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `flow.wait`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowWaitParams {
    /// 넘기는 단계 세션 (앞 4글자 이상)
    pub session_id: String,
    pub handoff_id: String,
    /// 이만큼까지 기다린다 (밀리초). 없으면 기다리지 않고 지금 상태
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// 넘기기가 어떻게 됐나
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStatus {
    /// 사용자의 승인을 기다린다
    Awaiting,
    /// 승인했다 (또는 묻지 않았다): 이 단계의 턴이 끝나면 다음 단계를 띄운다
    Approved,
    /// 다음 단계 세션이 생겼다
    Done,
    /// 사용자가 거절했다 (`message`에 까닭)
    Rejected,
    /// 답하기 전에 닫혔다 (그 턴이 끝났거나 코어가 다시 떴다, 세션을 지웠다)
    Withdrawn,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 다음 단계 (번호와 이름)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowStepName {
    pub index: u32,
    pub name: String,
}

/// `flow.handoff`·`flow.wait`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowHandoffResult {
    pub handoff_id: String,
    pub flow_id: String,
    pub status: HandoffStatus,
    /// 넘기는 단계
    pub from: crate::FlowStepRef,
    /// 다음 단계
    pub next: FlowStepName,
    /// 보고 파일 (절대 경로)
    pub report_path: String,
    /// 다음 단계 세션 (`done`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_session_id: Option<String>,
    /// 사용자가 보고를 고쳐서 승인했다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// 거절할 때 사용자가 쓴 말
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// `board.get`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardResult {
    /// 줄여 쓴 id를 풀어 준 전체 id
    pub session_id: String,
    /// 원본 파일 (`board.md`). 아직 없을 수 있다 (항목을 처음 더할 때 생긴다)
    pub path: String,
    pub board: Board,
}

/// `board.add`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardAddParams {
    pub session_id: String,
    pub kind: BoardKind,
    /// 한 줄 (줄바꿈은 빈칸으로 바꾼다)
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// 원래 메시지의 seq (대화 창에서 블록을 더할 때)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// 이 도구 호출에서 더한다 (porchr MCP 서버가 준다). 코어가 그 도구 호출 이벤트의 seq를 원래 메시지로 붙인다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// 누가 고쳤나 (예: "agent", "porchr-ui", "porchr-cli"). 없으면 "client"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// porchr MCP 서버가 준다: 그 서버를 띄운 에이전트 프로세스의 실행 id (`agent_launch.launchId`). 코어는 이 요청을 그 프로세스가
    /// 지금 붙은 세션으로 보낸다 (`/clear`로 프로세스가 새 세션으로 넘어갔을 때). 없으면 `sessionId` 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `board.update`. 준 필드만 바꾼다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardUpdateParams {
    pub session_id: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BoardKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 빈 글이면 자세히를 지운다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    /// 이 도구 호출에서 고친다 (porchr MCP 서버가 준다). 칸이나 글을 바꾸면 원래 메시지를 그 도구 호출 자리로 옮긴다
    /// (정할 것이 정해진 자리). 끝 표시만 바꾸면 그대로 둔다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// porchr MCP 서버가 준다: 그 서버를 띄운 에이전트 프로세스의 실행 id (`agent_launch.launchId`). 코어는 이 요청을 그 프로세스가
    /// 지금 붙은 세션으로 보낸다 (`/clear`로 프로세스가 새 세션으로 넘어갔을 때). 없으면 `sessionId` 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `board.remove`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardRemoveParams {
    pub session_id: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// porchr MCP 서버가 준다: 그 서버를 띄운 에이전트 프로세스의 실행 id (`agent_launch.launchId`). 코어는 이 요청을 그 프로세스가
    /// 지금 붙은 세션으로 보낸다 (`/clear`로 프로세스가 새 세션으로 넘어갔을 때). 없으면 `sessionId` 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `board.get`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardGetParams {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// porchr MCP 서버가 준다: 그 서버를 띄운 에이전트 프로세스의 실행 id (`agent_launch.launchId`). 코어는 이 요청을 그 프로세스가
    /// 지금 붙은 세션으로 보낸다 (`/clear`로 프로세스가 새 세션으로 넘어갔을 때). 없으면 `sessionId` 그대로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

/// `board.copy`: `fromSessionId` 보드의 항목을 `sessionId` 보드에 복사한다. 원래 메시지는 그 세션의 그 메시지 그대로다
/// (`seqSession`). 칸이 이 세션에 없으면(앞 세션의 세션 칸) 같은 이름·설명으로 만든다. 끝 표시도 옮긴다.
/// 이미 같은 항목(같은 글·같은 원래 메시지)이 있으면 건너뛴다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardCopyParams {
    pub session_id: String,
    pub from_session_id: String,
    /// 복사할 항목 id (`fromSessionId` 보드의). 준 차례대로 더한다
    pub ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// `board.copy`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardCopyResult {
    pub session_id: String,
    /// 더한 항목 (이 세션의 새 id)
    pub items: Vec<BoardItem>,
    /// 이미 있어서 건너뛴 항목 id (`fromSessionId` 보드의)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
}

/// `board.add`·`board.update`·`board.remove`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardItemResult {
    pub session_id: String,
    pub item: BoardItem,
}

/// `board.section_add`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardSectionAddParams {
    pub session_id: String,
    /// 칸 이름 (기본 넷의 이름·제목, 있는 칸과 겹치면 안 된다)
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// `board.section_update`. 준 필드만 바꾼다 (이 세션의 칸만)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardSectionUpdateParams {
    pub session_id: String,
    pub name: String,
    /// 새 이름 (그 칸의 항목도 따라간다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    /// 빈 글이면 설명을 지운다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// `board.section_remove` (이 세션의 칸만. 항목은 메모로 옮긴다)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardSectionRemoveParams {
    pub session_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// `board.section_*`의 결과
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardSectionResult {
    pub session_id: String,
    /// 더하거나 고치거나 지운 칸
    pub section: BoardSection,
    /// 지울 때 메모로 옮긴 항목 수
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<usize>,
}

/// `board.changed` 알림
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardChanged {
    pub session_id: String,
    pub board: Board,
    /// 누가 고쳤나: RPC의 `by`, 파일을 직접 고쳤으면 "file"
    pub by: String,
}

/// 검색 결과의 종류. `porchr search --kind`의 값도 이 이름이다
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    /// 사용자가 보낸 글
    User,
    /// 에이전트의 답
    Agent,
    /// 에이전트의 생각
    Thought,
    /// 도구 제목 (대화의 도구 카드 머리와 같은 글)
    Tool,
    /// 질문 창 (물음 + 고른 답)
    Ask,
    /// 맥락 보드 항목 (한 줄 + 자세히)
    Board,
    /// 에이전트 CLI의 출력(`agent_output`)과 턴 오류 글(`turn_ended.errors`)
    Output,
    /// 다른 세션이 보낸 글 (세션 우편함의 받은 글·끝 보고, `session_message`. CLI 자체의 세션끼리 메시지로 받은 글 `agent_output` `peer_message`도)
    Message,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

impl SearchKind {
    /// 보내는 쪽이 쓰는 값 전부
    pub const ALL: [SearchKind; 8] = [
        SearchKind::User,
        SearchKind::Agent,
        SearchKind::Thought,
        SearchKind::Tool,
        SearchKind::Ask,
        SearchKind::Board,
        SearchKind::Output,
        SearchKind::Message,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::Thought => "thought",
            Self::Tool => "tool",
            Self::Ask => "ask",
            Self::Board => "board",
            Self::Output => "output",
            Self::Message => "message",
            Self::Unknown => "unknown",
        }
    }

    /// 이름으로 찾는다 (보내는 쪽이 쓰는 값만)
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == s)
    }
}

/// `search.query`
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchParams {
    /// 찾는 말. 글자 그대로 찾는다 (낱말 가운데도, 대소문자는 가리지 않는다). 띄어 쓴 말은 모두 들어 있는 것(AND),
    /// `"…"`로 묶으면 띄어쓰기까지 한 말이다. 정규식·OR는 없다
    pub query: String,
    /// 이 폴더와 그 아래에서 일한 세션만 (절대 경로). 없으면 모든 세션
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// 이 세션만 (앞 4글자 이상이 겹치지 않으면 줄여 써도 된다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 이 종류만. 비어 있으면 모두
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<SearchKind>,
    /// 최대 결과 수. 없으면 200
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// `search.query`의 결과
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    /// 최신 순 (메시지 하나에 한 줄)
    pub hits: Vec<SearchHit>,
    /// `limit`보다 더 있다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// 코어가 아직 색인을 따라잡는 중이라 덜 찾았을 수 있다 (색인을 처음 만들거나 다시 만들 때)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexing: bool,
}

/// 찾은 것 하나 (메시지 하나, 또는 보드 항목 하나)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub session_id: String,
    /// 그 메시지 블록의 첫 이벤트 seq (UI는 이 seq로 블록을 찾는다). 보드 항목은 원래 메시지의 seq이고, 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub kind: SearchKind,
    /// 그 메시지 첫 이벤트의 시각 (유닉스 밀리초). 보드 항목은 `board.md`를 고친 시각
    pub ts: u64,
    /// 그 세션이 일한 폴더
    pub cwd: String,
    /// 세션 이름 (세션 목록의 `title`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 서브에이전트 안쪽에서 나왔으면 부모 도구 호출 id. 결과 줄에 `↳`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tool_call_id: Option<String>,
    /// 보드 항목이면 그 id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_item_id: Option<String>,
    /// 찾은 곳 앞뒤 글. porchr가 자른 요약이다 (원문은 그 메시지로 가서 본다). 줄바꿈은 빈칸으로 바꾼다
    pub snippet: String,
    /// `snippet` 안에서 찾은 말의 자리 (칠할 곳)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<SearchSpan>,
}

/// 글 안의 자리: `[start, end)`. 글자(유니코드 스칼라 값) 단위다 (바이트가 아니다)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchSpan {
    pub start: usize,
    pub end: usize,
}

/// `prompt_history.list`의 범위
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PromptHistoryScope {
    /// 기준 세션에서 보낸 글만
    Session,
    /// 기준 세션과 폴더(`cwd`)가 같은 세션들에서 보낸 글 (그 아래 폴더는 넣지 않는다). 입력창의 앞·뒤 보낸 글이 쓴다
    #[default]
    Folder,
    /// 모든 세션
    All,
}

/// `prompt_history.list`: 사용자가 porchr로 보낸 글. 넣는 것은 사용자가 보내 코어가 받은 글 그대로다 (어느 클라이언트로 보냈든,
/// 슬래시 명령도). 다른 세션·에이전트가 보낸 글(세션 우편함·흐름 보고·CLI 자체의 세션끼리 메시지)과 사용량 한도 뒤 porchr가 이어 간 글은
/// 사용자가 보낸 글이 아니라 넣지 않는다. 에이전트 CLI가 따로 남기는 기록(Claude Code `~/.claude/history.jsonl`)은 읽지 않는다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptHistoryParams {
    /// 기준 세션 (앞 4글자 이상이 겹치지 않으면 줄여 써도 된다): 이 세션의 글이 먼저 오고, 범위 `folder`의 폴더는 이 세션의 폴더다
    pub session_id: String,
    /// 없으면 `folder`
    #[serde(default)]
    pub scope: PromptHistoryScope,
    /// 찾는 말 (`search.query`와 같은 뜻: 글자 그대로, 대소문자는 가리지 않는다, 띄어 쓴 말은 모두 든 것, `"…"`는 한 말).
    /// 없거나 비었으면 모두
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// 최대 수. 없으면 100, 많아야 1000
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// `prompt_history.list`의 결과
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptHistoryResult {
    /// 기준 세션의 글(새 것부터) 다음 범위 안 다른 세션들의 글(새 것부터, 같은 때면 세션 id 차례). 같은 글(글자 하나까지 같은)은 앞의 하나만.
    /// 코어가 받은 글은 그 `session.prompt`의 답 뒤 바로 든다 (턴이 도는 중이어도). 코어가 받아 기록에 사용자 글로 남긴 뒤 에이전트 CLI에
    /// 쓰지 못한 글(그 `session.prompt`가 오류로 끝났다)도 기록에 있으니 든다. 턴이 돌아 받지 않은 글은 없다. 지우는 중이거나 지운 세션의 글은 없다
    pub items: Vec<PromptHistoryItem>,
    /// `limit`보다 더 있다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// 코어가 아직 색인을 따라잡는 중이라 덜 찾았을 수 있다 (색인을 처음 만들거나 다시 만들 때)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexing: bool,
}

/// 사용자가 보낸 글 하나
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PromptHistoryItem {
    pub session_id: String,
    /// 그 글의 이벤트(`user_message_chunk`) seq
    pub seq: u64,
    /// 보낸 시각 (유닉스 밀리초)
    pub ts: u64,
    /// 보낸 글 그대로 (자르지 않는다, 줄바꿈도 그대로)
    pub text: String,
    /// 그 세션이 일한 폴더
    pub cwd: String,
    /// 세션 이름 (세션 목록의 `title`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn search_params_read_camel_case_and_unknown_kinds() {
        let p: SearchParams = serde_json::from_value(json!({
            "query": "보드 \"오른쪽 창\"",
            "cwd": "/w",
            "sessionId": "b4ca",
            "kinds": ["agent", "board", "새종류"],
            "limit": 10
        }))
        .unwrap();
        assert_eq!(p.kinds, vec![SearchKind::Agent, SearchKind::Board, SearchKind::Unknown], "모르는 종류는 Unknown으로 받는다");
        assert_eq!((p.cwd.as_deref(), p.session_id.as_deref(), p.limit), (Some("/w"), Some("b4ca"), Some(10)));
        let p: SearchParams = serde_json::from_value(json!({"query": "x"})).unwrap();
        assert!(p.kinds.is_empty() && p.limit.is_none());
    }

    #[test]
    fn prompt_history_params_default_to_the_folder_and_reject_unknown_scopes() {
        let p: PromptHistoryParams = serde_json::from_value(json!({"sessionId": "b4ca"})).unwrap();
        assert_eq!((p.session_id.as_str(), p.scope, p.query.as_deref(), p.limit), ("b4ca", PromptHistoryScope::Folder, None, None));
        let p: PromptHistoryParams = serde_json::from_value(json!({"sessionId": "b4ca", "scope": "all", "query": "보드", "limit": 5})).unwrap();
        assert_eq!((p.scope, p.query.as_deref(), p.limit), (PromptHistoryScope::All, Some("보드"), Some(5)));
        assert!(serde_json::from_value::<PromptHistoryParams>(json!({"sessionId": "b4ca", "scope": "everywhere"})).is_err(), "모르는 범위는 받지 않는다");
        let r = PromptHistoryResult {
            items: vec![PromptHistoryItem { session_id: "s".into(), seq: 3, ts: 1, text: "첫 줄\n둘째 줄".into(), cwd: "/w".into(), title: None }],
            more: false,
            indexing: false,
        };
        assert_eq!(serde_json::to_value(r).unwrap(), json!({"items": [{"sessionId": "s", "seq": 3, "ts": 1, "text": "첫 줄\n둘째 줄", "cwd": "/w"}]}));
    }

    #[test]
    fn search_kind_names_round_trip() {
        for k in SearchKind::ALL {
            assert_eq!(SearchKind::parse(k.name()), Some(k));
            assert_eq!(serde_json::to_value(k).unwrap(), json!(k.name()));
        }
        assert_eq!(SearchKind::parse("unknown"), None, "unknown은 보내지 않는다");
    }

    #[test]
    fn search_hit_leaves_out_empty_fields() {
        let hit = SearchHit {
            session_id: "s".into(),
            seq: None,
            kind: SearchKind::Board,
            ts: 1,
            cwd: "/w".into(),
            title: None,
            parent_tool_call_id: None,
            board_item_id: Some("b3".into()),
            snippet: "결정".into(),
            matches: vec![SearchSpan { start: 0, end: 2 }],
        };
        let v = serde_json::to_value(SearchResult { hits: vec![hit], more: false, indexing: false }).unwrap();
        assert_eq!(
            v,
            json!({"hits": [{"sessionId": "s", "kind": "board", "ts": 1, "cwd": "/w", "boardItemId": "b3", "snippet": "결정", "matches": [{"start": 0, "end": 2}]}]})
        );
    }
}
