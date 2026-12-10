//! 흐름: 단계를 새 맥락의 다음 main 세션으로 이어받는다. 흐름 = 단계들의 사슬, 단계 하나 = main 세션 하나.
//!
//! 원본은 코어 상태 폴더의 흐름 파일(`flows/<id>/flow.json`)과 단계마다 보고 Markdown(`NN-이름.md`)이다. 여기 타입은 그것을
//! 클라이언트에 보이는 모양이다 (`flow.get`·`flow.list`·`flows.changed`, 이벤트 `flow_handoff`)

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 흐름 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowInfo {
    pub flow_id: String,
    /// 단계 세션들의 폴더 (모든 단계가 같은 폴더다)
    pub cwd: String,
    pub created_ts: u64,
    /// 흐름 폴더 (흐름 파일과 보고 파일이 있다)
    pub path: String,
    /// 단계 차례대로 (1부터)
    pub steps: Vec<FlowStepInfo>,
    /// 사용자가 흐름을 끝낸 시각 (`flow.end`). 끝내지 않았으면(다시 열었으면) 없다. 끝난 흐름에서는 에이전트가 넘기지 못하고,
    /// 사용자가 넘기면 다시 열린다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ts: Option<u64>,
}

impl FlowInfo {
    /// 그 세션의 단계
    pub fn step_of(&self, session_id: &str) -> Option<&FlowStepInfo> {
        self.steps.iter().find(|s| s.session_id == session_id)
    }
}

/// 흐름의 단계 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowStepInfo {
    /// 단계 번호 (1부터)
    pub index: u32,
    /// 단계 이름 (넘길 때 붙인다: 넘기는 쪽이 준 이름, 없으면 설정 `[flow] steps`의 차례, 그것도 없으면 "Step N")
    pub name: String,
    /// 이 단계의 main 세션 (지웠으면 목록에 없다)
    pub session_id: String,
    /// 이 단계가 `/clear` 앞에 쓰던 세션들 (갈린 새 세션이 `sessionId`로 단계를 잇는다, 오래된 차례)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_session_ids: Vec<String>,
    /// 이 단계 세션을 흐름에 넣은 시각
    pub started_ts: u64,
    /// 이 단계의 보고 파일 (절대 경로). 넘기기를 청하면 생긴다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
    /// 이 단계의 넘기기 (청했으나 아직 다음 단계가 없거나, 넘긴 것). 거절하면 없어진다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<FlowHandoffInfo>,
}

/// 넘기기 하나의 상태
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowHandoffInfo {
    pub handoff_id: String,
    pub state: HandoffState,
    pub by: HandoffBy,
    pub requested_ts: u64,
    /// 승인한(사용자가 넘긴) 시각
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_ts: Option<u64>,
    /// 다음 단계 이름
    pub next_step: String,
    /// 사용자가 보고를 고쳐서 승인했다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
}

/// 넘기기의 상태
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HandoffState {
    /// 사용자의 승인을 기다린다 (그 세션의 권한 요청 `porchr-flow-<id>`)
    Awaiting,
    /// 승인했다 (또는 묻지 않았다). 그 단계의 턴이 끝나면 다음 단계를 띄운다
    Approved,
    /// 다음 단계 세션이 생겼다
    Done,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 누가 넘겼나
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HandoffBy {
    /// 단계 main의 에이전트가 `flow_handoff` 도구로
    Agent,
    /// 사용자가 직접 (`flow.handoff`, `porchr handoff`)
    User,
    /// 받는 쪽만 쓴다: 이 버전이 모르는 값
    #[serde(other)]
    Unknown,
}

/// 이벤트의 단계 가리킴
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowStepRef {
    pub index: u32,
    pub name: String,
    pub session_id: String,
}

/// 이벤트 `flow_handoff`: 앞 단계 세션 끝(넘긴 턴이 끝난 뒤)과 다음 단계 세션 맨 앞에 하나씩, 내용은 같다.
/// 어느 쪽인지는 이벤트가 든 세션이 `from`인지 `to`인지로 안다. UI는 서로를 가리키는 한 줄로 그린다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowHandoff {
    pub flow_id: String,
    pub from: FlowStepRef,
    pub to: FlowStepRef,
    pub by: HandoffBy,
    /// 사용자가 보고를 고쳐서 승인했다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// 앞 단계의 보고 파일 (절대 경로)
    pub report_path: String,
}

/// 흐름 틀의 단계 하나 (설정 `[flow] steps`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowTemplateStep {
    pub name: String,
    /// 이 단계가 할 일 (다음 단계 첫 글의 틀에 들어간다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
}

/// 문을 껐을 때 묻지 않고 넘기는 흐름의 단계 수 상한 (설정 `[flow] max_steps_without_allow`): 단계 수(그 번호의 단계부터 에이전트는
/// 묻지 않고 넘기지 못한다), 또는 `"unlimited"`(상한 없음: 단계가 사용자에게 보고할 때까지 묻지 않고 넘긴다). JSON·TOML 값은 수나 그 글
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum StepLimit {
    /// 단계 수 (1 이상으로 쓴다)
    Steps(u32),
    /// 상한 없음
    Unlimited(Unlimited),
}

/// [`StepLimit::Unlimited`]의 글 `"unlimited"`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Unlimited {
    Unlimited,
}

impl StepLimit {
    pub const UNLIMITED: Self = Self::Unlimited(Unlimited::Unlimited);

    /// 단계 수 (상한이 없으면 None)
    pub fn steps(self) -> Option<u32> {
        match self {
            Self::Steps(n) => Some(n),
            Self::Unlimited(_) => None,
        }
    }
}

impl<'de> Deserialize<'de> for StepLimit {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = StepLimit;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a number of steps or \"unlimited\"")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<StepLimit, E> {
                u32::try_from(v).map(StepLimit::Steps).map_err(|_| E::invalid_value(serde::de::Unexpected::Unsigned(v), &self))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<StepLimit, E> {
                u32::try_from(v).map(StepLimit::Steps).map_err(|_| E::invalid_value(serde::de::Unexpected::Signed(v), &self))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<StepLimit, E> {
                match v {
                    "unlimited" => Ok(StepLimit::UNLIMITED),
                    _ => Err(E::invalid_value(serde::de::Unexpected::Str(v), &self)),
                }
            }
        }
        d.deserialize_any(V)
    }
}

#[cfg(test)]
mod step_limit_tests {
    use super::*;

    #[test]
    fn a_number_or_unlimited() {
        assert_eq!(serde_json::from_str::<StepLimit>("6").unwrap(), StepLimit::Steps(6));
        assert_eq!(serde_json::from_str::<StepLimit>("\"unlimited\"").unwrap(), StepLimit::UNLIMITED);
        assert_eq!(serde_json::to_string(&StepLimit::UNLIMITED).unwrap(), "\"unlimited\"");
        assert_eq!(serde_json::to_string(&StepLimit::Steps(3)).unwrap(), "3");
        for bad in ["-1", "\"infinite\"", "true", "1.5"] {
            let e = serde_json::from_str::<StepLimit>(bad).unwrap_err().to_string();
            assert!(e.contains("a number of steps or \"unlimited\""), "{bad}: {e}");
        }
        assert_eq!(StepLimit::Steps(4).steps(), Some(4));
        assert_eq!(StepLimit::UNLIMITED.steps(), None);
    }
}
