//! ACP v1 `session/update`의 모양을 porchr 타입으로 옮긴 것.
//!
//! - ACP 스키마 v1(`agentclientprotocol.com`)의 필드 이름과 값을 그대로 쓴다 (camelCase).
//! - ACP SDK 타입을 공개 계약에 그대로 쓰지 않는다. SDK 버전이 바뀔 때마다 우리 프로토콜 버전이
//!   바뀌지 않게 하려는 것이다. 대신 시험(`tests/acp_shape.rs`)에서 ACP SDK로 모양이 맞는지 본다.
//! - 지금 쓰는 것만 옮겼다. 필요해지면 더한다 (더하기만 하면 프로토콜 버전은 그대로다).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 메시지 조각. `messageId`가 같은 조각은 한 메시지다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContentChunk {
    pub content: ContentBlock,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// ACP `_meta`. porchr 확장: `_meta.porchr.parentToolCallId` = 서브에이전트 안쪽 글이면 부모 도구 호출 id
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

impl ContentChunk {
    pub fn text(text: impl Into<String>, message_id: Option<String>) -> Self {
        Self { content: ContentBlock::text(text), message_id, meta: None }
    }

    /// 서브에이전트 안쪽에서 나왔으면 부모 도구 호출 id (`_meta.porchr.parentToolCallId`)
    pub fn parent_tool_call_id(&self) -> Option<&str> {
        parent_of(self.meta.as_ref())
    }

    /// 글 조각이면 그 글
    pub fn as_text(&self) -> Option<&str> {
        match &self.content {
            ContentBlock::Text(t) => Some(&t.text),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text(TextContent),
    Image(ImageContent),
    ResourceLink(ResourceLink),
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(TextContent { text: text.into() })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TextContent {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImageContent {
    /// base64
    pub data: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResourceLink {
    pub uri: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// 도구 호출의 시작. ACP `ToolCall`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub tool_call_id: String,
    /// 사람이 읽는 제목 (예: "Read src/main.rs")
    pub title: String,
    /// 도구 이름 (예: "Read"). ACP "Tool Call Names"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolCallContent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<ToolCallLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<Value>,
    /// 에이전트에만 있는 정보 (ACP `_meta`)
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// 도구 호출의 바뀐 부분. ACP `ToolCallUpdate`. `toolCallId` 말고는 모두 바뀐 것만 담는다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallUpdate {
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<ToolCallContent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<ToolCallLocation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<Value>,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// `_meta.porchr.deletes`: 이 도구 호출이 통째로 지우는 파일들 (diff로는 새 글이 빈 것이라 내용을 비우는 고치기와 가릴 수 없다)
pub fn deleted_files(meta: Option<&Value>) -> Vec<&str> {
    let list = meta.and_then(|m| m.pointer("/porchr/deletes")?.as_array());
    list.into_iter().flatten().filter_map(Value::as_str).collect()
}

/// `_meta.porchr.parentToolCallId` (서브에이전트 안쪽에서 나온 것의 부모 도구 호출 id)
pub fn parent_of(meta: Option<&Value>) -> Option<&str> {
    meta?.pointer("/porchr/parentToolCallId")?.as_str()
}

impl ToolCall {
    /// 서브에이전트 안쪽 도구 호출이면 부모 도구 호출 id
    pub fn parent_tool_call_id(&self) -> Option<&str> {
        parent_of(self.meta.as_ref())
    }
}

impl ToolCallUpdate {
    /// 서브에이전트 안쪽 도구 결과면 부모 도구 호출 id
    pub fn parent_tool_call_id(&self) -> Option<&str> {
        parent_of(self.meta.as_ref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallContent {
    Content { content: ContentBlock },
    Diff(Diff),
    Terminal {
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    /// 절대 경로
    pub path: String,
    /// 새 파일이면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToolCallLocation {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
}

/// 에이전트의 할 일 목록. 보낼 때마다 전체를 보낸다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    pub entries: Vec<PlanEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlanEntry {
    pub content: String,
    pub priority: PlanEntryPriority,
    pub status: PlanEntryStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanEntryPriority {
    High,
    Medium,
    Low,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanEntryStatus {
    Pending,
    InProgress,
    Completed,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

/// 쓸 수 있는 슬래시 명령 목록 (전체)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AvailableCommandsUpdate {
    pub available_commands: Vec<AvailableCommand>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AvailableCommand {
    pub name: String,
    pub description: String,
    /// 인자를 받는 명령이면 인자 힌트 (ACP v1 `input`, 모양 없는 입력 하나)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<AvailableCommandInput>,
    /// 에이전트·porchr에만 있는 정보 (ACP `_meta`). porchr 확장:
    /// - `_meta.porchr.aliases`: 같은 명령의 다른 이름 (`clear` → `reset`, `new`). 자동완성이 이 이름으로도 찾는다
    /// - `_meta.porchr.skill`: 스킬이다 (true). 스킬은 글 가운데 `/이름`으로 써도 모델이 쓴다. 다른 명령은 글 맨 앞에서만 돈다
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

impl AvailableCommand {
    /// 이름만 아는 명령 (설명 없음)
    pub fn named(name: impl Into<String>) -> Self {
        Self { name: name.into(), description: String::new(), input: None, meta: None }
    }

    /// 다른 이름을 `_meta.porchr.aliases`에 둔다 (빈 목록이면 두지 않는다)
    pub fn with_aliases(mut self, aliases: Vec<String>) -> Self {
        if !aliases.is_empty() {
            self.set_porchr("aliases", serde_json::json!(aliases));
        }
        self
    }

    /// 스킬 표시 (`_meta.porchr.skill`, false면 지운다)
    pub fn with_skill(mut self, skill: bool) -> Self {
        if skill {
            self.set_porchr("skill", Value::Bool(true));
        } else if let Some(p) = self.meta.as_mut().and_then(|m| m.get_mut("porchr")).and_then(Value::as_object_mut) {
            p.remove("skill");
        }
        self
    }

    pub fn is_skill(&self) -> bool {
        self.meta.as_ref().and_then(|m| m.pointer("/porchr/skill")).and_then(Value::as_bool).unwrap_or(false)
    }

    fn set_porchr(&mut self, key: &str, v: Value) {
        let meta = self.meta.get_or_insert_with(|| serde_json::json!({}));
        if let Some(m) = meta.as_object_mut() {
            let p = m.entry("porchr").or_insert_with(|| serde_json::json!({}));
            if let Some(p) = p.as_object_mut() {
                p.insert(key.to_string(), v);
            }
        }
    }

    pub fn hint(&self) -> Option<&str> {
        self.input.as_ref().map(|i| i.hint.as_str()).filter(|h| !h.is_empty())
    }

    pub fn aliases(&self) -> Vec<&str> {
        self.meta.as_ref().and_then(|m| m.pointer("/porchr/aliases")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
    }
}

/// 명령 인자 (ACP v1 `UnstructuredCommandInput`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AvailableCommandInput {
    /// 인자 자리에 흐리게 보이는 글 (`<optional custom summarization instructions>`)
    pub hint: String,
}

/// 문맥 창 사용량
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageUpdate {
    /// 지금 문맥에 든 토큰 수
    pub used: u64,
    /// 문맥 창 크기 (토큰)
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

/// 누적 비용. 구독이면 API 가격으로 환산한 참고값이고 청구액이 아니다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Cost {
    pub amount: f64,
    pub currency: String,
}

/// 권한 요청에서 고를 수 있는 답. ACP `PermissionOption`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    /// 사람이 읽는 이름 (예: "허용")
    pub name: String,
    pub kind: PermissionOptionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

impl PermissionOptionKind {
    pub fn is_allow(self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }
}

// ── 사용자에게 묻기: ACP v1 `elicitation/create` (form 모드) ─────────────────────
// ACP는 클라이언트 요청이지만, porchr는 권한 요청처럼 이벤트로 낸다 (붙어 있는 UI가 모두 보고 아무나 답한다).
// 이벤트 봉투와 답은 `event.rs`의 `ElicitationRequest`·`ElicitationResolved`

/// 묻는 양식. ACP `ElicitationSchema` (평평한 object, 속성마다 입력 칸 하나)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationSchema {
    #[serde(rename = "type", default)]
    pub type_: ElicitationSchemaType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 속성 이름 → 입력 칸. 이름 순서가 묻는 순서다 (porchr는 `q1`, `q2`…로 짓는다)
    pub properties: std::collections::BTreeMap<String, ElicitationProperty>,
    /// 꼭 답해야 하는 속성
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElicitationSchemaType {
    #[default]
    Object,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

/// 입력 칸 하나. ACP `ElicitationPropertySchema`. 지금 쓰는 것만 옮겼다 (string, number, array)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ElicitationProperty {
    /// 글. `oneOf`가 있으면 하나 고르기
    String(StringProperty),
    Number(NumberProperty),
    /// 여러 개 고르기
    Array(MultiSelectProperty),
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

impl ElicitationProperty {
    pub fn title(&self) -> Option<&str> {
        match self {
            Self::String(p) => p.title.as_deref(),
            Self::Number(p) => p.title.as_deref(),
            Self::Array(p) => p.title.as_deref(),
            Self::Unknown => None,
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::String(p) => p.description.as_deref(),
            Self::Number(p) => p.description.as_deref(),
            Self::Array(p) => p.description.as_deref(),
            Self::Unknown => None,
        }
    }

    pub fn meta(&self) -> Option<&Value> {
        match self {
            Self::String(p) => p.meta.as_ref(),
            Self::Number(p) => p.meta.as_ref(),
            Self::Array(p) => p.meta.as_ref(),
            Self::Unknown => None,
        }
    }

    /// 고를 수 있는 답 (하나 고르기·여러 개 고르기). 글·숫자 칸이면 비어 있다
    pub fn options(&self) -> &[EnumOption] {
        match self {
            Self::String(p) => p.one_of.as_deref().unwrap_or_default(),
            Self::Array(p) => &p.items.any_of,
            _ => &[],
        }
    }

    /// 고르기 칸에서 목록에 없는 답을 직접 써도 되나 (porchr 확장: `_meta.porchr.allowOther`)
    pub fn allows_other(&self) -> bool {
        self.meta().and_then(|m| m.pointer("/porchr/allowOther")).and_then(Value::as_bool).unwrap_or(false)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StringProperty {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 하나 고르기의 답 목록
    #[serde(rename = "oneOf", default, skip_serializing_if = "Option::is_none")]
    pub one_of: Option<Vec<EnumOption>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NumberProperty {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<f64>,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MultiSelectProperty {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub items: TitledMultiSelectItems,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<u64>,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// 여러 개 고르기의 답 목록. ACP의 "titled" 모양 (`type` 없이 `anyOf`)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TitledMultiSelectItems {
    #[serde(rename = "anyOf")]
    pub any_of: Vec<EnumOption>,
}

/// 고를 수 있는 답 하나. ACP `EnumOption`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EnumOption {
    /// 답으로 돌려보낼 값
    #[serde(rename = "const")]
    pub value: String,
    /// 사람이 읽는 이름
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 답한 방법. ACP `ElicitationAction`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElicitationAction {
    /// 답했다 (`content`에 답)
    Accept,
    /// 답하지 않기로 했다
    Decline,
    /// 닫혔다 (답하기 전에 턴이 끝났거나 에이전트가 거뒀다)
    Cancel,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값 (더 새 코어가 보낸 것). 보내는 쪽은 쓰지 않는다
    #[serde(other)]
    Unknown,
}

impl ElicitationAction {
    pub fn name(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Decline => "decline",
            Self::Cancel => "cancel",
            Self::Unknown => "unknown",
        }
    }
}

/// 답 하나. ACP `ElicitationContentValue`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ElicitationValue {
    String(String),
    Number(f64),
    StringArray(Vec<String>),
}

impl ElicitationValue {
    /// 사람이 읽는 글 (여러 개면 ", "로 잇는다)
    pub fn display(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Number(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Self::StringArray(a) => a.join(", "),
        }
    }
}
