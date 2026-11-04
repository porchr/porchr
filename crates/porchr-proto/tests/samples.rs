//! 시험에서 같이 쓰는 이벤트 견본. 종류마다 하나 이상, 선택 필드를 되도록 채운다.

use porchr_proto::*;
use serde_json::json;

pub fn bodies() -> Vec<EventBody> {
    vec![
        EventBody::UserMessageChunk(ContentChunk::text("README를 요약해줘", None)),
        EventBody::AgentMessageChunk(ContentChunk::text("안녕", Some("msg_1".into()))),
        EventBody::AgentThoughtChunk(ContentChunk::text("생각", Some("msg_1".into()))),
        EventBody::ToolCall(ToolCall {
            tool_call_id: "toolu_1".into(),
            title: "Edit src/main.rs".into(),
            name: Some("Edit".into()),
            kind: Some(ToolKind::Edit),
            status: Some(ToolCallStatus::Pending),
            content: vec![ToolCallContent::Diff(Diff { path: "/w/src/main.rs".into(), old_text: Some("a".into()), new_text: "b".into() })],
            locations: vec![ToolCallLocation { path: "/w/src/main.rs".into(), line: Some(3) }],
            raw_input: Some(json!({"file_path": "/w/src/main.rs", "old_string": "a", "new_string": "b"})),
            raw_output: None,
            meta: Some(json!({"claude": {"toolName": "Edit"}})),
        }),
        EventBody::ToolCallUpdate(ToolCallUpdate {
            tool_call_id: "toolu_1".into(),
            status: Some(ToolCallStatus::Completed),
            content: Some(vec![ToolCallContent::Content { content: ContentBlock::text("ok") }]),
            ..Default::default()
        }),
        EventBody::Plan(Plan {
            entries: vec![PlanEntry { content: "시험 쓰기".into(), priority: PlanEntryPriority::Medium, status: PlanEntryStatus::InProgress }],
        }),
        EventBody::AvailableCommandsUpdate(AvailableCommandsUpdate {
            available_commands: vec![
                AvailableCommand {
                    name: "compact".into(),
                    description: "Free up context".into(),
                    input: Some(AvailableCommandInput { hint: "<optional custom summarization instructions>".into() }),
                    meta: None,
                },
                AvailableCommand::named("clear").with_aliases(vec!["reset".into(), "new".into()]),
            ],
        }),
        EventBody::UsageUpdate(UsageUpdate { used: 24038, size: 1_000_000, cost: Some(Cost { amount: 0.08, currency: "USD".into() }) }),
        EventBody::SessionState(SessionStatePatch {
            state: Some(SessionState::Running),
            mcp_servers: Some(vec![McpServerStatus { name: "claude.ai Google Drive".into(), status: "pending".into() }]),
            ..Default::default()
        }),
        EventBody::PermissionRequest(PermissionRequest {
            request_id: "r1".into(),
            tool_call: ToolCallUpdate {
                tool_call_id: "toolu_2".into(),
                title: Some("Write target.txt".into()),
                name: Some("Write".into()),
                kind: Some(ToolKind::Edit),
                raw_input: Some(json!({"file_path": "/w/target.txt", "content": "allowed"})),
                ..Default::default()
            },
            options: vec![
                PermissionOption { option_id: "allow".into(), name: "허용".into(), kind: PermissionOptionKind::AllowOnce },
                PermissionOption { option_id: "allow_session".into(), name: "이번 세션 동안 허용".into(), kind: PermissionOptionKind::AllowAlways },
                PermissionOption { option_id: "reject".into(), name: "거절".into(), kind: PermissionOptionKind::RejectOnce },
            ],
            meta: Some(json!({"claude": {"permissionSuggestions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]}})),
        }),
        EventBody::PermissionResolved(PermissionResolved {
            request_id: "r1".into(),
            decision: Decision::Allow,
            option_id: Some("allow".into()),
            by: "porchr-ui".into(),
            message: None,
        }),
        EventBody::TurnEnded(TurnEnded { stop_reason: "end_turn".into(), is_error: false, num_turns: Some(1), cost_estimate_usd: Some(0.05) }),
        EventBody::PromptSuggestion(PromptSuggestion { suggestion: "시험도 돌려 줘".into() }),
        EventBody::RateLimit(RateLimit { status: Some("allowed".into()), five_hour: Some(0.04), seven_day: Some(0.09), resets_at: Some(1793457600) }),
        EventBody::error("에이전트를 띄우지 못했다"),
    ]
}

#[allow(dead_code)]
pub fn event(body: EventBody) -> Event {
    Event { seq: 1, session_id: "7bb9427d-d7a9-444c-a556-3013df2a249c".into(), ts: 1, body }
}
