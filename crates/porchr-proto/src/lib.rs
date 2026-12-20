//! porchr 코어와 클라이언트(porchr-ui, porchr CLI, 다른 UI)가 같이 쓰는 타입. **공개 계약이다.**
//!
//! - 통신: JSON-RPC (이 crate의 Rust 타입이 원본, JSON Schema는 `schema/`에 커밋)
//! - 이벤트: ACP v1 `session/update` 모양 + porchr 확장
//! - 저장 형식: [`store`] (`session.json`, 원본 줄. 형식 번호는 따로 있다)
//! - 작업 과정(Work)의 경계 규칙: [`work_spans`]·[`EventBody::work_role`] (화면과 대화를 읽는 쪽이 같이 쓴다. 주고받는 모양은 아니다)
//!
//! **버전 규칙:** 더하기만 한 변경(새 메서드, 새 선택 필드, 새 이벤트 종류, 열거형의 새 값)은
//! [`PROTOCOL_VERSION`]을 그대로 둔다. 받는 쪽은 모르는 필드와 종류를 무시하고, 모르는 열거형 값은
//! `Unknown`으로 받는다 (그래서 이벤트 하나를 통째로 버리지 않는다).
//! 지우거나 뜻을 바꾸면 버전을 올린다. `tests/schema.rs`가 스키마 변화를 잡는다.

pub mod acp;
mod event;
mod flow;
mod lang;
mod read;
pub mod rpc;
mod session;
mod setup;
pub mod store;
mod ui;
mod work;

pub use acp::*;
pub use event::*;
pub use flow::*;
pub use lang::Lang;
pub use read::*;
pub use session::*;
pub use setup::*;
pub use ui::*;
pub use work::*;

/// 프로토콜 버전. 처음 프로토타입은 0이었다. 2: 맥락 보드(`board.*` 메서드·`board.changed`·검색 종류 `board`)를 지웠다.
pub const PROTOCOL_VERSION: u32 = 2;

/// 공개 계약 전체의 JSON Schema. `schema/protocol.json`에 커밋하고 시험이 비교한다.
pub fn protocol_schema() -> serde_json::Value {
    use schemars::generate::SchemaSettings;
    let mut generator = SchemaSettings::draft2020_12().into_generator();
    let mut roots = serde_json::Map::new();
    macro_rules! root {
        ($($t:ty),* $(,)?) => {
            $( roots.insert(stringify!($t).rsplit("::").next().unwrap_or_default().trim().to_string(), generator.subschema_for::<$t>().to_value()); )*
        };
    }
    root!(
        Event,
        SessionInfo,
        rpc::RpcError,
        rpc::HelloParams,
        rpc::HelloResult,
        rpc::CreateParams,
        rpc::CreateResult,
        rpc::SessionRef,
        rpc::CancelParams,
        rpc::PromptParams,
        rpc::PromptResult,
        rpc::PermissionRespondParams,
        rpc::PermissionRespondResult,
        rpc::ElicitationRespondParams,
        rpc::ElicitationRespondResult,
        rpc::SubscribeParams,
        rpc::SubscribeResult,
        rpc::DeleteParams,
        rpc::DeleteResult,
        rpc::SessionRemoved,
        rpc::ChangesMissed,
        rpc::SessionDeleteFailed,
        rpc::TurnProgress,
        rpc::RenameParams,
        rpc::FileSuggestionsParams,
        rpc::FileSuggestionsResult,
        rpc::PermissionModeSetParams,
        rpc::PermissionModeSetResult,
        rpc::SpecSetParams,
        rpc::SpecSetResult,
        rpc::ReorderParams,
        rpc::ReorderResult,
        rpc::FolderReorderParams,
        rpc::FolderOrder,
        rpc::CanvasWritten,
        rpc::SearchParams,
        rpc::SearchResult,
        rpc::PromptHistoryParams,
        rpc::PromptHistoryResult,
        rpc::MessageSendParams,
        rpc::MessageSendResult,
        rpc::SpawnParams,
        rpc::SpawnResult,
        rpc::SessionResultParams,
        rpc::SessionResult,
        rpc::WaitParams,
        rpc::WaitResult,
        rpc::FlowRemoved,
        rpc::FlowListResult,
        rpc::FlowGetParams,
        rpc::FlowGetResult,
        rpc::FlowHandoffParams,
        rpc::FlowWaitParams,
        rpc::FlowHandoffResult,
        rpc::FlowEndParams,
        FlowInfo,
        SetupResult,
        SetupSetParams,
        SetupKeymapParams,
        rpc::UsageGetParams,
        rpc::UsageResult,
        rpc::AgentUsage,
        rpc::AgentsResult,
        rpc::AgentCheckParams,
        rpc::AgentStatus,
        rpc::PinnedResult,
        rpc::AgentSessionListParams,
        rpc::AgentSessionListResult,
        rpc::AdoptParams,
        rpc::AdoptResult,
        rpc::ForkResult,
        rpc::OnUiQuitResult,
        rpc::TrashListResult,
        rpc::TrashRef,
        rpc::TrashRestoreResult,
        rpc::TrashEmptyParams,
        rpc::TrashEmptyResult,
        SessionReadParams,
        SessionReadResult,
        UiRequestParams,
        UiRequestResult,
        UiRequested,
        UiRespondParams,
    );
    let defs: serde_json::Map<String, serde_json::Value> = generator.take_definitions(true).into_iter().collect();
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "porchr protocol",
        "protocolVersion": PROTOCOL_VERSION,
        "roots": roots,
        "$defs": defs,
    })
}
