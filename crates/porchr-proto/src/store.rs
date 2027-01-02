//! 저장 형식. 세션 폴더(`<state>/sessions/<id>/`) 파일의 모양. **사용자가 `jq`·`grep`으로 보는 계약이다.**
//!
//! - `session.json`: [`SessionMeta`]. 형식 [`SESSION_FORMAT`]
//! - 원본 `raw.jsonl`(지금 쓰는 조각)과 `raw.NNNN.jsonl.zst`(하루 넘게 쓰지 않아 압축한 조각): 줄마다 [`RawLine`].
//!   CLI를 띄울 때마다 실행 머리줄 [`RunHeader`]가 먼저 오고, 다음 머리줄까지(또는 조각 끝까지)의 줄은 그 실행의 것이다.
//!   머리줄 없는 줄은 형식 1이다 (2026-11-07 전 porchr. 쓴 porchr 버전은 모른다)
//! - `events.jsonl`: 줄마다 [`crate::Event`]. 형식은 [`crate::PROTOCOL_VERSION`]을 따른다
//! - `images/<n>.<확장자>`: 질문에 붙인 그림 (`session.prompt`의 `images`). 받은 바이트 그대로, `n`은 세션마다 1부터 (질문을 넘어 이어진다),
//!   확장자는 `png`·`jpg`·`gif`·`webp`. 기록의 그림 조각(`user_message_chunk`의 `resource_link`)이 이 파일을 가리킨다. 원본의 `in` 줄에는
//!   에이전트에 보낸 줄 그대로(그림 base64까지) 남는다
//!
//! **버전 규칙 (프로토콜과 같다):** 더하기만 한 변경(새 선택 필드, 열거형의 새 값)은 번호를 그대로 둔다. 읽는 쪽은
//! 모르는 필드를 무시한다. 지우거나 뜻을 바꾸면 번호를 올리고, 옛 파일은 다시 쓰지 않고 읽을 때 옮긴다.
//! `tests/schema.rs`가 `schema/raw.json`·`schema/session.json`으로 잡는다.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::path::PathBuf;

/// 원본(`raw.*`)의 형식. 1 = 실행 머리줄이 없고 `msg`를 읽었다가 다시 쓴 옛 형식, 2 = 실행 머리줄 + `msg`는 주고받은 줄 그대로
pub const RAW_FORMAT: u32 = 2;

/// `session.json`의 형식. 프로토타입 세션은 이 필드가 없다(0) → 코어가 건너뛴다
pub const SESSION_FORMAT: u32 = 1;

/// 원본 한 줄의 방향
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RawDir {
    /// 실행 머리줄 ([`RunHeader`])
    Run,
    /// porchr → CLI 표준 입력
    In,
    /// CLI 표준 출력 → porchr
    Out,
    /// CLI 표준 에러
    Err,
    /// 읽는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 입력 줄(`in`)을 보낸 주체
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputBy {
    /// 사용자가 한 것 (보낸 글, 권한·질문 답, 턴 멈추기). 어느 클라이언트로 했는지는 `client`
    User,
    /// porchr가 스스로 보낸 것 (`initialize`, `mcp_status`, 모르는 제어 요청의 답, 세션을 지울 때 턴 멈추기)
    Porchr,
    /// 다른 porchr 세션의 에이전트가 보낸 것 (세션 우편함: 받은 글, sub의 끝 보고). 보낸 세션은 `fromSession`
    Agent,
    /// 읽는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 원본의 `in`·`out`·`err` 한 줄
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RawLine {
    /// porchr가 주고받은 시각 (ms)
    pub ts: u64,
    pub dir: RawDir,
    /// `in` 줄만: 보낸 주체
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<InputBy>,
    /// `by: user`인 줄만: 그 일을 한 클라이언트가 `core.hello`에서 알린 이름 그대로 (예: `porchr-ui`, `porchr-cli`).
    /// hello를 하지 않은 연결이면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// `by: agent`인 줄만: 보낸 세션. 이 칸이 생기기 전(2026-11-11) 줄에는 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session: Option<String>,
    /// 주고받은 줄 그대로 (바이트까지 같다). stdout의 JSON 아닌 줄은 `{"_raw": 줄}`, stderr 줄은 JSON 문자열
    #[schemars(with = "serde_json::Value")]
    pub msg: Box<RawValue>,
}

/// 실행 머리줄 (`dir: "run"`). CLI를 띄울 때마다 그 실행의 줄보다 먼저 한 줄
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunHeader {
    pub ts: u64,
    /// 늘 [`RawDir::Run`]
    pub dir: RawDir,
    /// 이 실행의 줄의 형식 ([`RAW_FORMAT`])
    pub format: u32,
    /// 쓴 porchr의 버전
    pub porchr: String,
    /// 띄운 어댑터 이름 (`session.json`의 `agent`와 같다)
    pub adapter: String,
    /// 어댑터 버전
    pub adapter_version: String,
    /// 이 실행(띄운 CLI 프로세스 하나)의 id. 같은 프로세스의 `agent_launch` 이벤트(`launchId`)와 같다.
    /// 이 칸이 생기기 전(2026-11-10) 머리줄에는 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
    /// 새로 띄운 것이 아니라 이 세션에서 `/clear`로 넘어온 실행이다. 이 머리줄 뒤의 줄은 그 세션 원본의
    /// 같은 `launchId` 실행에 이어진다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_from: Option<String>,
}

impl RunHeader {
    pub fn new(ts: u64, porchr: &str, adapter: &str, adapter_version: &str) -> Self {
        Self {
            ts,
            dir: RawDir::Run,
            format: RAW_FORMAT,
            porchr: porchr.into(),
            adapter: adapter.into(),
            adapter_version: adapter_version.into(),
            launch_id: None,
            cleared_from: None,
        }
    }
}

/// `session.json`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionMeta {
    /// [`SESSION_FORMAT`]. 더 큰 값이면 더 새 porchr가 쓴 세션이라 건너뛴다
    #[serde(default)]
    pub format: u32,
    pub session_id: String,
    pub agent: String,
    pub cwd: PathBuf,
    pub created_ts: u64,
    pub started: bool,
    /// CLI에 넘길 권한 모드. 세션 옵션이면 만들 때, 아니면 claude를 처음 띄울 때 정한다.
    /// 이어가기로 다시 띄울 때는 `agentPermissionMode`가 이것과 다르면 그것을 넘긴다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// 그 값을 정한 곳. 이 칸이 생기기 전(2026-11-07) 세션은 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_origin: Option<crate::ValueOrigin>,
    /// 에이전트 CLI가 마지막으로 알린 권한 모드 (그 CLI의 이름: Claude `default`·`acceptEdits`·`plan`·…). 세션 안에서 바꾼 모드(Claude Code
    /// Shift+Tab, 계획 모드 끝)도 여기에 남는다. 이어가기로 다시 띄울 때 `permissionMode`와 다르면 이것을 넘긴다 (Claude Code 터미널의
    /// `--resume`이 마지막 모드를 잇는 것과 같게). `permissionMode`가 없는 세션은 모드를 바꾼 적이 있으면(`agentPermissionChanged`) 같은
    /// 대화를 이어 띄울 때 이것을 넘긴다 (CLI가 대화 기록에서 스스로 잇는 모드면 넘기지 않는다. 닫은 뒤 porchr 밖에서 바꾼 모드가 있으면
    /// 그것을, fork면 넘기지 않는다). 없으면 이 칸이 생기기 전(2026-11-14) 세션이거나 아직 알린 적이 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_permission_mode: Option<String>,
    /// 띄운 CLI가 알린 권한 모드가 한 프로세스 안에서 바뀐 적이 있다 (Shift+Tab·`session.permission_mode.set`·계획 모드 끝), 또는 porchr 밖에서
    /// 바꾼 모드로 이어 띄웠다. `permissionMode`가 없는 세션을 이어 띄울 때 `agentPermissionMode`를 넘길지 본다. 없으면 바꾼 적이 없다
    /// (이 칸이 생기기 전(2026-12-10) 세션도)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent_permission_changed: bool,
    /// porchr가 마지막으로 본 에이전트 대화 기록의 길이 (바이트): 띄울 때와 턴이 끝날 때 적는다. 이어 띄울 때 그 뒤에 porchr 밖(터미널 등)에서
    /// 적은 모드 줄을 닫은 사이 밖에서 바꾼 모드로 본다. 없으면 아직 띄우지 않았거나 길이를 몰랐다 (이 칸이 생기기 전(2026-12-10) 세션도)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_record_seen: Option<u64>,
    /// agent spec의 모델 ([`crate::AgentSpec`]): 세션에서 고른 값이면 고를 때(만들 때·`session.spec.set`), 설정 파일 값이면 에이전트를
    /// 처음 띄울 때 정한다. 에이전트가 스스로 바꾼 모델은 넣지 않는다. 없으면 넘기지 않는다 (이 칸이 생기기 전(2026-12-02) 세션도)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `model`을 정한 곳
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_origin: Option<crate::ValueOrigin>,
    /// agent spec의 effort. `model`과 같다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `effort`를 정한 곳
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_origin: Option<crate::ValueOrigin>,
    /// agent spec(모델·effort)을 정했나. `true`: 칸이 비어 있어도 그것으로 정했다 (설정 파일 값을 다시 보지 않는다): 에이전트를 처음 띄울 때,
    /// 또는 sub·흐름 단계·fork·`/clear`로 갈린 세션을 만들며 물려받을 때. `false`: 아직 (처음 띄울 때 설정 파일 값을 남긴다, 이어받은 대화도).
    /// 없으면 이 칸이 생기기 전(2026-12-02) 세션: 띄운 적이 있으면(`started`) 정한 것으로 본다 (그때는 넘기지 않고 띄웠다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_decided: Option<bool>,
    /// 앞 단계의 에이전트가 모델·effort를 고른 흐름 단계: 고르지 않았으면 썼을 spec. 고른 값은 이 단계에만 쓰고, 다음 단계는 이것을
    /// 물려받는다 (이 단계에서 사용자가 바꾼 칸은 바꾼 값). 없으면 고르지 않았다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpicked_spec: Option<crate::AgentSpec>,
    /// 보낸 질문 수 (턴 번호)
    #[serde(default)]
    pub turns: u64,
    /// 마지막 턴이 시작된 seq. 코어가 다시 뜰 때 이 턴만 읽어서 닫을지 본다
    #[serde(default)]
    pub turn_start_seq: u64,
    /// 사람이 알아보는 자동 이름: 에이전트 CLI가 만든 제목 (옛 판 세션은 첫 질문의 앞부분일 수 있다). 없으면 화면은 세션 id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 자동 이름(`title`)의 출처 (`prompt`·`agent`). 없으면 `prompt` (이 칸이 생기기 전(2026-11-14) 세션)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_source: Option<crate::TitleSource>,
    /// 사용자가 바꾼 이름 (`session.rename`). 있으면 자동 이름 대신 이것을 보인다. 지우면(빈 이름) 자동 이름으로 돌아간다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_title: Option<String>,
    /// 에이전트 CLI에 마지막으로 알린 세션 이름 (Claude `rename_session`, 또는 CLI가 알린 이름을 사용자 이름으로 받았을 때).
    /// 같으면 다시 보내지 않는다. 사용자가 이름을 바꾼 적이 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_title: Option<String>,
    /// 에이전트 CLI에 세션 제목을 물었나 (Claude `generate_session_title`, 첫 질문을 보낼 때 한 번). `false`면 아직,
    /// `true`면 물었거나 묻지 않고 지나갔다 (사용자 이름이 있었다, 꺼져 있었다). 없으면 이 칸이 생기기 전(2026-11-14) 세션이라 이름이 없을
    /// 때만 묻는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_asked: Option<bool>,
    /// 세션 트리의 순서 값 (세션 목록의 `order`와 같다). 없으면 `createdTs` (사용자가 옮긴 적이 없다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u64>,
    /// 에이전트가 이 세션에 쓰는 대화 id (Claude session id). 다시 띄울 때 이것으로 이어간다.
    /// 처음 띄울 때 적는다 (세션 id와 같다). 세션 id와 다른 것은 이 칸이 생기기 전(2026-11-10)에 `/clear`가 섞인 세션뿐이다
    /// (마지막 대화 id). 없으면(그전 세션) 다시 띄울 때 원본에서 찾아 적는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// 다음에 띄울 때 이 에이전트 대화를 fork한다 (`session.fork`나 fork로 이어받은 세션). fork한 대화 id를 받으면
    /// (`agentSessionId`) 지운다: 그 뒤로는 그 대화를 잇는다. 첫 턴 전에 프로세스가 끝나면 다음에도 다시 fork한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_agent_session: Option<String>,
    /// 이 세션을 fork로 연 앞 porchr 세션 (`session.fork`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// 이 세션이 이어받은 에이전트 세션 (`session.adopt`, porchr#10). 이벤트 `agent_session_adopted`와 같은 값 (폴더 빼고).
    /// fork로 이어받았으면 첫 턴 끝에 `forkAgentSession`이 지워져도 이것은 남는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_from: Option<crate::AdoptedFrom>,
    /// 이 세션을 fork해 간 porchr 세션들 (`session.fork`, 연 차례, porchr#10)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forked_to: Vec<String>,
    /// `adoptedFrom`·`forkedTo`를 다 적었다 (porchr#10). 이 칸이 생기기 전(2026-11-18) 세션은 없다(`false`): 코어가 열 때 그 세션의
    /// 이벤트(`agent_session_adopted`·`session_forked`)에서 한 번 채우고 `true`로 쓴다. 이 칸을 모르는 옛 코어가 다시 쓰면 빠지니
    /// 다음에 다시 채운다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub origins_filled: bool,
    /// 이 세션을 `/clear`로 연 앞 세션
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_from: Option<String>,
    /// 이 세션에서 `/clear`로 연 세션들 (연 차례). 앞 세션으로 돌아가 이어가다 또 `/clear`하면 늘어난다
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared_to: Vec<String>,
    /// 부모 세션. 있으면 sub. main을 "main만" 지우면 sub에서 이 칸을 지운다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// 에이전트가 조율 도구(`session_spawn`)로 띄운 sub면 띄운 세션. 부모가 보낸 글로 시작한 턴이 끝나면 그 마지막 글을
    /// 이 세션의 우편함에 넣는다. `/clear`로 갈린 새 세션도 이어받는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_by: Option<String>,
    /// 이 세션이 하는 일을 맡긴 부모 (`spawnedBy`): 그 부모가 보낸 글로 턴을 열 때 적는다. 그 뒤 에이전트가 스스로 연 턴(백그라운드 작업이 끝났을
    /// 때 등)은 그 일을 잇는 것이라 그 끝도 이 부모에게 보고한다. 사용자가 글을 보내거나 부모가 흐름의 다음 단계로 넘기면 지운다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_for: Option<String>,
    /// 다른 에이전트의 세션이 띄웠거나, 그렇게 뜬 세션에서 이어진 세션이다 (그 sub, 흐름의 뒤 단계, 가른 세션). 이 세션이 띄우는 세션은 설정 파일이 그
    /// 폴더·종류에 준 권한 모드도 이 세션의 모드보다 느슨해지지 않는다: 에이전트를 바꿀 때의 제한이 한 단계 뒤에 풀리지 않게
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub permission_capped: bool,
    /// 지우는 중이다 (`SessionInfo.deleting`, porchr#25). 코어가 지우기를 받으면 먼저 이 칸을 쓰고, 다 지우면 세션 폴더째 휴지통으로 간다.
    /// 이 칸이 있는 세션 폴더가 남아 있으면 지우다 코어가 꺼진 것이다: 다음 코어가 뜰 때 마저 지운다. 이 칸을 모르는 옛 코어는 보통 세션으로 읽는다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleting: bool,
    /// porchr에서 돈 이 세션의 턴의 토큰 합 (`SessionInfo.tokens`, porchr#28). 턴이 끝날 때마다 그 턴의 `turn_ended` `tokens`를 더한다.
    /// 아직 센 턴이 없으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<crate::SessionTokens>,
    /// `tokens`에 더한 마지막 `turn_ended`의 seq. 코어가 다시 뜰 때 이 뒤의 `turn_ended`(`tokens`를 적은 뒤 이 파일을 쓰기 전에 꺼졌다)를
    /// 마저 더한다. 0이면 아직 더한 턴이 없다
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub tokens_seq: u64,
    /// `tokens`를 다 셌다 (porchr#28). 이 칸이 생기기 전(2026-11-22) 세션은 없다(`false`): 코어가 열 때 그 세션의 원본(`raw*.jsonl`)에서
    /// 에이전트 CLI가 알린 턴의 몫을 한 번 세어 채우고 `true`로 쓴다. 새 세션은 처음부터 `true`다. 이 칸을 모르는 옛 코어가 다시 쓰면
    /// 빠지니 (그 코어가 돌린 턴은 `tokens`에 없다) 다음에 다시 센다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tokens_filled: bool,
    /// 이 세션에서 대화 맥락이 압축된 횟수 (`SessionInfo.compactions`): 에이전트 CLI의 압축 줄(Claude `system/compact_boundary`)을 남길 때마다
    /// 하나씩 더한다. 0이면 없다
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub compactions: u32,
    /// `compactions`에 센 마지막 압축 줄 이벤트의 seq. 코어가 다시 뜰 때 마지막 턴에서 이 뒤의 압축 줄(세고 이 파일을 쓰기 전에 꺼졌다)을
    /// 마저 센다. 0이면 아직 센 것이 없다
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub compactions_seq: u64,
    /// `compactions`를 다 셌다. 이 칸이 생기기 전(2026-12-16) 세션은 없다(`false`): 코어가 열 때 그 세션의 이벤트(`events.jsonl`)에서
    /// 압축 줄을 한 번 세어 채우고 `true`로 쓴다. 새 세션은 처음부터 `true`다. 이 칸을 모르는 옛 코어가 다시 쓰면 빠지니 다음에 다시 센다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compactions_filled: bool,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

fn schema_of(title: &str, version_key: &str, version: u32, roots: Vec<(&str, serde_json::Value)>, mut generator: schemars::SchemaGenerator) -> serde_json::Value {
    let defs: serde_json::Map<String, serde_json::Value> = generator.take_definitions(true).into_iter().collect();
    let roots: serde_json::Map<String, serde_json::Value> = roots.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": title,
        version_key: version,
        "roots": roots,
        "$defs": defs,
    })
}

/// 원본 줄의 JSON Schema. `schema/raw.json`에 커밋하고 시험이 비교한다
pub fn raw_schema() -> serde_json::Value {
    let mut g = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    let roots = vec![("RunHeader", g.subschema_for::<RunHeader>().to_value()), ("RawLine", g.subschema_for::<RawLine>().to_value())];
    schema_of("porchr raw log line", "rawFormat", RAW_FORMAT, roots, g)
}

/// `session.json`의 JSON Schema. `schema/session.json`
pub fn session_schema() -> serde_json::Value {
    let mut g = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    let roots = vec![("SessionMeta", g.subschema_for::<SessionMeta>().to_value())];
    schema_of("porchr session.json", "sessionFormat", SESSION_FORMAT, roots, g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_header_keys_in_order() {
        let h = RunHeader::new(5, "0.1.0", "claude", "0.1.0");
        assert_eq!(serde_json::to_string(&h).unwrap(), r#"{"ts":5,"dir":"run","format":2,"porchr":"0.1.0","adapter":"claude","adapterVersion":"0.1.0"}"#);
    }

    #[test]
    fn raw_line_keeps_msg_bytes_and_reads_unknown_values() {
        let line = r#"{"ts":1,"dir":"out","msg":{"b": 1,  "a":"é", "n":1.0e3}}"#;
        let r: RawLine = serde_json::from_str(line).unwrap();
        assert_eq!(r.msg.get(), r#"{"b": 1,  "a":"é", "n":1.0e3}"#, "msg는 읽어도 글 그대로");
        let r: RawLine = serde_json::from_str(r#"{"ts":1,"dir":"later","by":"robot","msg":1,"extra":true}"#).unwrap();
        assert_eq!((r.dir, r.by), (RawDir::Unknown, Some(InputBy::Unknown)), "모르는 값·필드는 받는다");
    }
}
