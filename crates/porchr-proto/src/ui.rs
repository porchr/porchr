//! 에이전트가 porchr-ui 화면에 청하는 길 (porchr#53): MCP 도구 `ui_view`·`ui_open` → `ui.request` → 붙은 porchr-ui마다 알림
//! `ui.requested` → porchr-ui의 답 `ui.respond` → 모은 답이 `ui.request`의 결과.
//!
//! - 지금 탭에 청한 세션이 보이는 porchr-ui만 따른다 (`canvas.written`과 같은 규칙). 따르지 않는 porchr-ui도 `not_shown`으로 답한다
//! - 코어는 붙은 porchr-ui가 모두 답하거나 3초가 지나면 돌려준다. 붙은 porchr-ui가 없으면 바로
//! - 따르는 porchr-ui는 사용자의 포커스·지금 탭·지금 window의 buffer를 바꾸지 않는다 (입력창이 보내는 세션이 바뀌지 않게)
//! - 에이전트가 화면에 무언가를 내미는 다른 청도 같은 길을 쓰게 종류([`UiRequestKind`])를 칸으로 둔다: 모르는 종류면 `unsupported`로 답한다

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `ui.request`: 세션의 에이전트가 porchr-ui 화면에 청한다
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiRequestParams {
    /// 청하는 세션
    pub session_id: String,
    pub kind: UiRequestKind,
    /// `open`: 무엇을 어디에
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<UiOpen>,
    /// porchr MCP 서버가 준다 ([`crate::rpc::MessageSendParams::launch_id`]와 같다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiRequestKind {
    /// 지금 화면을 읽는다 (탭, window와 그 buffer)
    View,
    /// 캔버스나 세션을 연다
    Open,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 열 것과 자리. `canvas`와 `sessionId` 가운데 하나만
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiOpen {
    /// 캔버스. 청할 때(`ui.request`)는 청한 세션의 캔버스 이름(`f-1/계획`, 끝의 `.md`는 있어도 된다)이나 파일 경로, porchr-ui에 갈 때
    /// (`ui.requested`)는 코어가 푼 절대 경로
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<String>,
    /// 세션. 청할 때는 앞 4글자 이상, porchr-ui에 갈 때는 id 전부
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub place: UiPlace,
    /// `place`가 `window`일 때: 그 window 번호 (`view`가 준 [`UiWindow::window`])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiPlace {
    /// 청한 세션을 보이는 window를 나눠 그 오른쪽에
    Right,
    Below,
    Left,
    Above,
    /// 맨 끝 새 탭에 (그 탭으로 가지 않는다)
    Tab,
    /// 지금 탭의 그 번호의 window가 보이는 것을 바꾼다 (사용자의 지금 window는 바꾸지 않는다)
    Window,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// `ui.requested` 알림 (porchr-ui 연결에만)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiRequested {
    pub request_id: String,
    /// 청한 세션 (그 에이전트 프로세스가 지금 붙은 세션)
    pub session_id: String,
    pub kind: UiRequestKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<UiOpen>,
    /// 코어가 답을 기다리는 끝 (유닉스 밀리초). 이 뒤에 다루게 되면 따르지 않는다: 에이전트는 이미 답이 없었다고 들었다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ts: Option<u64>,
}

/// `ui.respond`: porchr-ui 하나의 답
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiRespondParams {
    pub request_id: String,
    pub answer: UiAnswer,
}

/// porchr-ui 하나의 답
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiAnswer {
    pub status: UiAnswerStatus,
    /// `refused`의 까닭
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<UiRefusal>,
    /// `open`: 그것을 보이는 window
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u32>,
    /// `open`: 그 window가 든 탭 (1부터)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<u32>,
    /// `open`: 그 window는 다른 window를 크게 보는 중이라 가려져 있다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// `view`: 지금 화면
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<UiScreen>,
}

impl UiAnswer {
    pub fn new(status: UiAnswerStatus) -> Self {
        Self { status, reason: None, window: None, tab: None, hidden: false, screen: None }
    }

    pub fn refused(reason: UiRefusal) -> Self {
        Self { reason: Some(reason), ..Self::new(UiAnswerStatus::Refused) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiAnswerStatus {
    /// 청한 대로 했다
    Done,
    /// `open`: 지금 탭에 이미 보여서 (새 탭에 여는 청이면 다른 탭에 보여도) 새로 열지 않았다 (`window`가 그것이다)
    AlreadyShown,
    /// 청한 세션이 이 porchr-ui의 지금 탭에 보이지 않는다 (따르지 않았다)
    NotShown,
    /// 따를 수 없는 청이다 (`reason`)
    Refused,
    /// 이 porchr-ui가 모르는 종류의 청이다
    Unsupported,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiRefusal {
    /// 그 번호의 window가 지금 탭에 없다
    NoSuchWindow,
    /// 사용자의 지금 window이거나 입력창이 보내는 세션의 window다 (바꾸지 않는다)
    CurrentWindow,
    /// 지금 탭에 대화를 보이는 window가 없어서, 그 세션을 열면 입력창이 그 세션으로 보내게 된다
    InputWouldMove,
    /// 캔버스가 아니다 (porchr가 아는 세션의 캔버스 폴더 안 `.md`가 아니다) 또는 파일이 없다
    NotACanvas,
    /// 이 porchr-ui가 모르는 세션이다 (지우는 중이거나 목록에 없다)
    NoSuchSession,
    /// 무엇을 어디에 열지 모른다 (빠진 칸, 모르는 자리)
    BadOpen,
    /// 코어가 기다리는 때가 지났다 (따르지 않았다)
    Expired,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// porchr-ui 하나의 화면: 탭 차례대로
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UiScreen {
    pub tabs: Vec<UiTab>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiTab {
    /// 탭 번호 (1부터)
    pub tab: u32,
    /// 사용자의 지금 탭
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
    pub windows: Vec<UiWindow>,
    /// window의 배치
    pub layout: UiLayout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiWindow {
    /// window 번호 (이 porchr-ui 안에서 탭을 통틀어 하나뿐, 다시 쓰지 않는다)
    pub window: u32,
    /// 그 탭의 지금 window
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
    /// 그 탭의 입력창이 이 window의 세션으로 보낸다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input: bool,
    /// 다른 window를 크게 보는 중이라 가려졌다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    pub shows: UiBufferKind,
    /// 세션이면 그 id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 세션이면 화면에 보이는 이름, 캔버스면 캔버스 이름
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 캔버스면 그 파일 (절대 경로)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// window가 보이는 것
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiBufferKind {
    Session,
    Canvas,
    /// 세션이 없는 빈 window
    Welcome,
    /// 시작 화면
    Start,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// window의 배치: window 하나(`window`)이거나, `split` 쪽으로 나란한 `parts`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiLayout {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<UiSplit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<UiLayout>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiSplit {
    /// 왼쪽에서 오른쪽으로
    Row,
    /// 위에서 아래로
    Column,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// `ui.request`의 결과
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UiRequestResult {
    /// 청할 때 붙어 있던 porchr-ui 수
    pub attached: u32,
    /// 답한 porchr-ui마다 (붙은 차례)
    pub answers: Vec<UiAnswer>,
    /// 시간 안에 답하지 않은 porchr-ui 수
    #[serde(default)]
    pub unanswered: u32,
    /// `open`: 코어가 푼 열 것 (캔버스면 절대 경로, 세션이면 id 전부)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<UiOpen>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_and_answers_leave_out_empty_fields_and_survive_unknown_values() {
        let r = UiRequested { request_id: "u1".into(), session_id: "s".into(), kind: UiRequestKind::View, open: None, expires_ts: None };
        assert_eq!(serde_json::to_value(&r).unwrap(), json!({"requestId": "u1", "sessionId": "s", "kind": "view"}));
        let later: UiRequested = serde_json::from_value(json!({"requestId": "u1", "sessionId": "s", "kind": "component", "component": {}})).unwrap();
        assert_eq!(later.kind, UiRequestKind::Unknown, "더 새 코어의 청: 받는 porchr-ui가 모르는 종류로 답할 수 있다");
        let o: UiOpen = serde_json::from_value(json!({"canvas": "f-1/계획", "place": "right"})).unwrap();
        assert_eq!(o, UiOpen { canvas: Some("f-1/계획".into()), session_id: None, place: UiPlace::Right, window: None });
        assert_eq!(serde_json::to_value(UiAnswer::new(UiAnswerStatus::NotShown)).unwrap(), json!({"status": "not_shown"}));
        assert_eq!(serde_json::to_value(UiAnswer::refused(UiRefusal::CurrentWindow)).unwrap(), json!({"status": "refused", "reason": "current_window"}));
        let a: UiAnswer = serde_json::from_value(json!({"status": "later", "reason": "later"})).unwrap();
        assert_eq!((a.status, a.reason), (UiAnswerStatus::Unknown, Some(UiRefusal::Unknown)));
    }
}
